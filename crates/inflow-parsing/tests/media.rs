//! Media ASR: `builtin.media_asr/1`, the whisper.cpp adapter and the explicit
//! ffmpeg pre-transcode contract.
//!
//! What this file proves:
//!
//! * the media parser is selected by audio/video MIME or a known extension,
//!   keeps the transcript as canonical text, records `asr`/`asr_engine`/MIME/
//!   size metadata, emits recognition-risk warnings, rejects empty text with
//!   `asr_no_text` and reports a missing engine as `transcription_unavailable`
//!   with an install hint;
//! * the registry applies the separate 200 MiB media budget before parsing;
//! * the whisper adapter hands `whisper-cli` exactly
//!   `-m <model> -f <audio> -l <lang> -otxt -of <scratch>/transcript`, reads
//!   `<scratch>/transcript.txt` back strictly as UTF-8, and maps every failure
//!   to a stable code + `reason` with bounded, redacted diagnostics;
//! * a 16 kHz mono 16-bit PCM WAV goes straight to `whisper-cli`, while every
//!   other input (other WAV layouts, MP3, MP4, malformed media) is first
//!   transcoded by an explicit `ffmpeg` child into `converted.wav`, whose actual
//!   header is validated before whisper sees it. No internal whisper.cpp ffmpeg
//!   fallback is assumed;
//! * scratch directories are removed on success, failure and timeout, both
//!   child streams are drained while the child runs, and a timeout kills and
//!   reaps the child.
//!
//! Deterministic subprocess tests drive **fake `whisper-cli` / `ffmpeg` batch
//! programs** through the real `std::process` path (as M0.5 spike S4 did): the
//! scripts record the argv the child really received, copy the `-f` audio aside
//! so the test can inspect what whisper would have consumed, and copy a UTF-8
//! payload to the `-of` transcript just like `-otxt`. The batch scripts are
//! ASCII-only (cmd.exe reads them in the console code page), all paths baked into
//! a script are ASCII and absolute, and the scripts never start a grandchild
//! process, so a killed shim cannot keep the inherited pipes open and hang the
//! reader threads (the S4 pitfall). Their fixtures and scratch directories live
//! under `target/`, never in the system temp directory.
//!
//! The `real_ffmpeg_*` tests run the ffmpeg installed on this machine (resolved
//! from `INFOWORLD_FFMPEG` or PATH) against the real media fixtures; they fail
//! with an explicit message when ffmpeg is missing instead of silently passing.
//! Real whisper.cpp transcription is **not covered here** because this machine
//! has neither `whisper-cli.exe` nor a ggml model; that gap is reported instead
//! of being hidden behind a conditional test or `#[ignore]`.

use std::sync::{Arc, Mutex};

use inflow_domain::limits;
use inflow_domain::{ErrorCode, IwError, Result};
use inflow_parsing::{
    transcriber_hint, MediaTranscriberParser, NullTranscriber, ParseInput, Parser, ParserRegistry,
    TranscribeInput, Transcriber, WhisperCliTranscriber, DEFAULT_ASR_LANGUAGE,
    DEFAULT_ASR_TIMEOUT_SECONDS, MEDIA_ASR_PARSER_ID, MEDIA_ASR_PARSER_VERSION,
};

const ITEM_ID: &str = "00000000-0000-0000-0000-000000000001";

// Real media fixtures under `tests/fixtures/media/` (generated with a real
// ffmpeg; `speech_zh.wav` is the no-privacy TTS sample from spike S4).
const SPEECH_ZH_WAV: &[u8] = include_bytes!("fixtures/media/speech_zh.wav");
const TONE_16K_WAV: &[u8] = include_bytes!("fixtures/media/tone_16k_mono.wav");
const TONE_44K_WAV: &[u8] = include_bytes!("fixtures/media/tone_44k_stereo.wav");
const NOTE_MP3: &[u8] = include_bytes!("fixtures/media/note.mp3");
const CLIP_MP4: &[u8] = include_bytes!("fixtures/media/clip.mp4");
const CLIP_MKV: &[u8] = include_bytes!("fixtures/media/clip.mkv");
const BROKEN_MP3: &[u8] = include_bytes!("fixtures/media/broken.mp3");
const TRUNCATED_WAV: &[u8] = include_bytes!("fixtures/media/truncated.wav");

const TRANSCRIPT: &str = "会议记录转写。\n第二行。";

/// One observed `TranscribeInput`, captured by the fake transcriber.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SeenInput {
    size: usize,
    mime_type: String,
    original_name: String,
}

struct FakeTranscriber {
    name: &'static str,
    available: bool,
    reply: Result<String>,
    seen: Mutex<Vec<SeenInput>>,
}

impl FakeTranscriber {
    fn new(name: &'static str, available: bool, reply: Result<String>) -> Self {
        Self {
            name,
            available,
            reply,
            seen: Mutex::new(Vec::new()),
        }
    }

    fn seen(&self) -> Vec<SeenInput> {
        self.seen
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }
}

impl Transcriber for FakeTranscriber {
    fn name(&self) -> &str {
        self.name
    }

    fn available(&self) -> bool {
        self.available
    }

    fn transcribe(&self, input: TranscribeInput<'_>) -> Result<String> {
        if let Ok(mut guard) = self.seen.lock() {
            guard.push(SeenInput {
                size: input.data.len(),
                mime_type: input.mime_type.to_owned(),
                original_name: input.original_name.to_owned(),
            });
        }
        match &self.reply {
            Ok(text) => Ok(text.clone()),
            Err(error) => Err(error.clone()),
        }
    }
}

fn parser_with(transcriber: Arc<dyn Transcriber>) -> MediaTranscriberParser {
    MediaTranscriberParser::try_new(transcriber).expect("valid media parser")
}

fn registry_with(transcriber: Arc<dyn Transcriber>) -> ParserRegistry {
    let mut registry = ParserRegistry::new();
    registry
        .register(Arc::new(parser_with(transcriber)))
        .expect("register media parser");
    registry
}

fn media_input(data: &[u8], mime_type: &str, name: &str) -> ParseInput {
    ParseInput::new(ITEM_ID, data.to_vec(), mime_type, name).expect("valid parse input")
}

fn warning_contains(document: &inflow_parsing::ParsedDocument, needle: &str) -> bool {
    document
        .warnings()
        .iter()
        .any(|warning| warning.contains(needle))
}

// ---------------------------------------------------------------------------
// MediaTranscriberParser with injected engines
// ---------------------------------------------------------------------------

#[test]
fn media_parser_uses_the_injected_transcriber_and_reports_metadata() {
    let concrete = Arc::new(FakeTranscriber::new(
        "fake-asr",
        true,
        Ok(TRANSCRIPT.to_owned()),
    ));
    let parser = parser_with(concrete.clone() as Arc<dyn Transcriber>);
    let document = parser
        .parse(&media_input(NOTE_MP3, "audio/mpeg", "meeting.mp3"))
        .expect("media parse");

    assert_eq!(document.parser_id(), MEDIA_ASR_PARSER_ID);
    assert_eq!(document.parser_version(), MEDIA_ASR_PARSER_VERSION);
    assert_eq!(document.text(), TRANSCRIPT);
    assert_eq!(document.metadata()["asr"], true);
    assert_eq!(document.metadata()["asr_engine"], "fake-asr");
    assert_eq!(document.metadata()["mime_type"], "audio/mpeg");
    assert_eq!(document.metadata()["size_bytes"], NOTE_MP3.len() as u64);
    assert!(warning_contains(
        &document,
        "text generated by fake-asr speech recognition"
    ));
    assert!(warning_contains(&document, "recognition errors"));
    assert_eq!(
        concrete.seen(),
        vec![SeenInput {
            size: NOTE_MP3.len(),
            mime_type: "audio/mpeg".to_owned(),
            original_name: "meeting.mp3".to_owned(),
        }]
    );
}

#[test]
fn media_parser_reports_a_missing_engine_with_an_actionable_hint() {
    let parser = parser_with(Arc::new(NullTranscriber));
    let error = parser
        .parse(&media_input(NOTE_MP3, "audio/mpeg", "meeting.mp3"))
        .expect_err("no engine");
    assert_eq!(error.code(), ErrorCode::TranscriptionUnavailable);
    assert_eq!(error.details()["engine"], "null");
    assert_eq!(error.details()["reason"], "engine_unavailable");
    assert!(error.details()["hint"]
        .as_str()
        .is_some_and(|hint| !hint.is_empty()));
    assert!(!transcriber_hint(&NullTranscriber).is_empty());
}

#[test]
fn media_parser_maps_engine_unavailable_and_passes_other_codes_through() {
    let unavailable = Arc::new(FakeTranscriber::new(
        "fake-asr",
        true,
        Err(
            IwError::new(ErrorCode::TranscriptionUnavailable, "no model")
                .with_detail("hint", "download a model")
                .with_detail("reason", "model_missing"),
        ),
    ));
    let error = parser_with(unavailable as Arc<dyn Transcriber>)
        .parse(&media_input(NOTE_MP3, "audio/mpeg", "meeting.mp3"))
        .expect_err("mapped");
    assert_eq!(error.code(), ErrorCode::TranscriptionUnavailable);
    assert_eq!(error.details()["engine"], "fake-asr");
    assert_eq!(error.details()["hint"], "download a model");
    assert_eq!(error.details()["reason"], "model_missing");

    for code in [ErrorCode::AsrFailed, ErrorCode::AsrNoText] {
        let failing = Arc::new(FakeTranscriber::new(
            "fake-asr",
            true,
            Err(IwError::new(code, "engine reply")),
        ));
        let error = parser_with(failing as Arc<dyn Transcriber>)
            .parse(&media_input(NOTE_MP3, "audio/mpeg", "meeting.mp3"))
            .expect_err("passes through");
        assert_eq!(error.code(), code);
    }
}

#[test]
fn media_parser_rejects_empty_engine_text() {
    for reply in ["".to_owned(), "  \r\n\t".to_owned()] {
        let parser = parser_with(Arc::new(FakeTranscriber::new("fake-asr", true, Ok(reply))));
        let error = parser
            .parse(&media_input(NOTE_MP3, "audio/mpeg", "meeting.mp3"))
            .expect_err("empty text");
        assert_eq!(error.code(), ErrorCode::AsrNoText);
        assert_eq!(error.details()["engine"], "fake-asr");
    }
}

#[test]
fn media_parser_clamps_oversized_transcript_with_a_warning() {
    let oversized = "字".repeat(limits::MAX_TEXT_CHARS + 10);
    let parser = parser_with(Arc::new(FakeTranscriber::new(
        "fake-asr",
        true,
        Ok(oversized),
    )));
    let document = parser
        .parse(&media_input(NOTE_MP3, "audio/mpeg", "meeting.mp3"))
        .expect("oversized text is clamped");
    assert_eq!(document.text_length(), limits::MAX_TEXT_CHARS);
    assert!(warning_contains(
        &document,
        "canonical text truncated to 1000000 characters"
    ));
}

#[test]
fn media_parser_is_selected_by_mime_and_extension_through_the_registry() {
    let concrete = Arc::new(FakeTranscriber::new(
        "fake-asr",
        true,
        Ok(TRANSCRIPT.to_owned()),
    ));
    let registry = registry_with(concrete as Arc<dyn Transcriber>);

    for (mime, name) in [
        ("audio/mpeg", "blob.bin"),
        ("audio/wav", "blob.bin"),
        ("video/mp4", "blob.bin"),
        ("application/octet-stream", "voice.MP3"),
        ("application/octet-stream", "clip.mp4"),
    ] {
        let document = registry
            .parse(&media_input(TONE_16K_WAV, mime, name))
            .expect("media must be selected");
        assert_eq!(document.parser_id(), MEDIA_ASR_PARSER_ID, "{mime} / {name}");
        assert_eq!(document.text(), TRANSCRIPT);
    }

    let error = registry
        .parse(&media_input(b"plain", "text/plain", "notes.txt"))
        .expect_err("text is not media");
    assert_eq!(error.code(), ErrorCode::UnsupportedFormat);
}

#[test]
fn media_inputs_use_the_200_mib_budget_before_parsing() {
    assert_eq!(limits::MAX_INPUT_BYTES, 5 * 1024 * 1024);
    assert_eq!(limits::MAX_MEDIA_INPUT_BYTES, 200 * 1024 * 1024);

    // 5 MiB + 1 exceeds the document budget but fits the media budget; the
    // registry must choose the media limit before selecting a parser.
    let registry = registry_with(Arc::new(FakeTranscriber::new(
        "fake-asr",
        true,
        Ok("text".to_owned()),
    )));
    assert_eq!(
        registry.max_media_input_bytes(),
        limits::MAX_MEDIA_INPUT_BYTES
    );
    let oversized_for_documents = vec![0_u8; limits::MAX_INPUT_BYTES + 1];
    let document = registry
        .parse(&media_input(
            &oversized_for_documents,
            "audio/mpeg",
            "long.mp3",
        ))
        .expect("media input uses the separate budget");
    assert_eq!(document.parser_id(), MEDIA_ASR_PARSER_ID);

    // An explicit small media budget is still enforced before the plugin runs.
    let mut compact = ParserRegistry::with_limits(4, 8, limits::MAX_TEXT_CHARS).expect("limits");
    let concrete = Arc::new(FakeTranscriber::new(
        "fake-asr",
        true,
        Ok("text".to_owned()),
    ));
    compact
        .register(Arc::new(parser_with(concrete.clone())))
        .expect("register media parser");
    assert!(compact
        .parse(&media_input(b"01234567", "audio/mpeg", "voice.mp3"))
        .is_ok());
    let error = compact
        .parse(&media_input(b"012345678", "audio/mpeg", "voice.mp3"))
        .expect_err("media too large");
    assert_eq!(error.code(), ErrorCode::InputTooLarge);
    assert_eq!(error.details()["max_input_bytes"], 8);
    assert_eq!(
        concrete.seen().len(),
        1,
        "the oversized input was not parsed"
    );
}

#[test]
fn every_media_disk_fixture_is_parsed_and_handed_to_the_engine() {
    let cases: [(&[u8], &str, &str); 8] = [
        (SPEECH_ZH_WAV, "audio/wav", "speech_zh.wav"),
        (TONE_16K_WAV, "audio/wav", "tone_16k_mono.wav"),
        (TONE_44K_WAV, "audio/wav", "tone_44k_stereo.wav"),
        (NOTE_MP3, "audio/mpeg", "note.mp3"),
        (CLIP_MP4, "video/mp4", "clip.mp4"),
        (CLIP_MKV, "video/x-matroska", "clip.mkv"),
        (BROKEN_MP3, "audio/mpeg", "broken.mp3"),
        (TRUNCATED_WAV, "audio/wav", "truncated.wav"),
    ];
    // The fixture bytes are non-empty and distinct, so a mis-wired include would
    // show up as a duplicate size below.
    let mut sizes: Vec<usize> = cases.iter().map(|(data, _, _)| data.len()).collect();
    sizes.sort_unstable();
    sizes.dedup();
    assert_eq!(sizes.len(), cases.len(), "media fixtures must be distinct");

    let concrete = Arc::new(FakeTranscriber::new(
        "fake-asr",
        true,
        Ok(TRANSCRIPT.to_owned()),
    ));
    let parser = parser_with(concrete.clone());
    for (data, mime_type, name) in cases {
        assert!(!data.is_empty(), "{name} fixture is empty");
        let document = parser
            .parse(&media_input(data, mime_type, name))
            .expect("fixture media parse");
        assert_eq!(document.parser_id(), MEDIA_ASR_PARSER_ID);
        assert_eq!(document.text(), TRANSCRIPT);
    }
    let seen = concrete.seen();
    assert_eq!(seen.len(), cases.len());
    for ((data, mime_type, name), observation) in cases.iter().zip(seen.iter()) {
        assert_eq!(observation.size, data.len(), "{name}");
        assert_eq!(observation.mime_type, *mime_type, "{name}");
        assert_eq!(observation.original_name, *name, "{name}");
    }
}

#[test]
fn whisper_engine_defaults_and_install_hint_are_stable() {
    let engine = WhisperCliTranscriber::try_new(None, None, " ").expect("valid engine");
    assert_eq!(engine.language(), DEFAULT_ASR_LANGUAGE);
    assert_eq!(
        engine.timeout(),
        std::time::Duration::from_secs(DEFAULT_ASR_TIMEOUT_SECONDS)
    );
    assert_eq!(engine.install_hint(), inflow_parsing::WHISPER_CLI_HINT);
    assert!(!engine.available());
    let environment = WhisperCliTranscriber::from_environment().expect("valid environment");
    println!(
        "whisper-cli available={} binary={:?} model={:?} language={}",
        environment.available(),
        environment.binary(),
        environment.model(),
        environment.language()
    );
}

#[test]
fn run_with_timeout_reports_spawn_failure_without_a_child() {
    let command = std::process::Command::new("definitely-not-a-real-iw-asr-binary");
    let error = inflow_parsing::asr::run_with_timeout(command, std::time::Duration::from_secs(1))
        .expect_err("spawning a missing program must fail");
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
}

// ---------------------------------------------------------------------------
// Deterministic whisper-cli / ffmpeg subprocess contract (Windows batch shims)
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod subprocess {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use inflow_domain::ErrorCode;
    use inflow_parsing::asr::{reason, run_with_timeout};
    use inflow_parsing::{
        MediaTranscriberParser, Parser, ParserRegistry, Transcriber, WhisperCliTranscriber,
        MEDIA_ASR_PARSER_ID, WHISPER_CLI_NAME,
    };

    use super::{media_input, NOTE_MP3, TONE_16K_WAV, TONE_44K_WAV, TRANSCRIPT};

    /// Fake `whisper-cli` skeleton. `%~1`-style argv scraping records the exact
    /// argv the child received; `-of`/`-f` values are captured from the previous
    /// token. `${...}` placeholders are baked in as absolute ASCII paths.
    const WHISPER_TEMPLATE: &str = r#"@echo off
setlocal enableextensions enabledelayedexpansion
set "PAYLOAD=${PAYLOAD}"
set "ARGV=${ARGV}"
set "RECEIVED=${RECEIVED}"
set "PREV="
set "OUT="
set "AUDIO="
:argv_loop
if "%~1"=="" goto argv_done
>>"%ARGV%" echo(%~1
if /i "%~1"=="-of" goto arg_of
if /i "%~1"=="-f" goto arg_f
if /i "!PREV!"=="-of" set "OUT=%~1"
if /i "!PREV!"=="-f" set "AUDIO=%~1"
set "PREV="
goto after_arg
:arg_of
set "PREV=-of"
goto after_arg
:arg_f
set "PREV=-f"
:after_arg
shift
goto argv_loop
:argv_done
if not defined OUT (
  echo stub: missing -of >&2
  exit /b 3
)
if defined AUDIO copy /b /y "%AUDIO%" "%RECEIVED%" >nul 2>nul
${BODY}
exit /b 0
"#;

    /// Fake `ffmpeg` skeleton: records every argument and remembers the last one
    /// (the output path), exactly like the real tool's trailing output operand.
    const FFMPEG_TEMPLATE: &str = r#"@echo off
setlocal enableextensions enabledelayedexpansion
set "ARGV=${ARGV}"
set "PAYLOAD=${PAYLOAD}"
set "LAST="
:argv_loop
if "%~1"=="" goto argv_done
>>"%ARGV%" echo(%~1
set "LAST=%~1"
shift
goto argv_loop
:argv_done
${BODY}
exit /b 0
"#;

    struct FakeWhisper {
        command: PathBuf,
        argv: PathBuf,
        received: PathBuf,
        payload: PathBuf,
    }

    struct FakeFfmpeg {
        command: PathBuf,
        argv: PathBuf,
        payload: PathBuf,
    }

    fn target_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target")
    }

    fn workspace() -> tempfile::TempDir {
        // The system temp directory is not reliably writable in this repo's
        // sandbox, so every fake program and scratch directory lives in target/.
        tempfile::Builder::new()
            .prefix("iw-media-asr-")
            .tempdir_in(target_dir())
            .expect("temporary media workspace")
    }

    fn write(path: &Path, bytes: impl AsRef<[u8]>) -> PathBuf {
        fs::write(path, bytes).expect("write fixture");
        path.to_path_buf()
    }

    fn write_script(path: &Path, content: &str) -> PathBuf {
        let content = content.replace("\r\n", "\n").replace('\n', "\r\n");
        assert!(
            content.is_ascii(),
            "fake process scripts must stay ASCII (cmd.exe reads the console code page)"
        );
        write(path, content.as_bytes())
    }

    fn template(path: &Path, content: &str, replacements: &[(&str, &str)]) -> PathBuf {
        let mut script = content.to_owned();
        for (placeholder, value) in replacements {
            script = script.replace(placeholder, value);
        }
        write_script(path, &script)
    }

    fn fake_whisper(directory: &Path, name: &str, body: &str) -> FakeWhisper {
        let argv = directory.join(format!("whisper-argv-{name}.txt"));
        let received = directory.join(format!("whisper-received-{name}.wav"));
        let payload = directory.join(format!("whisper-payload-{name}.txt"));
        let command = directory.join(format!("whisper-{name}.cmd"));
        template(
            &command,
            WHISPER_TEMPLATE,
            &[
                ("${PAYLOAD}", &payload.display().to_string()),
                ("${ARGV}", &argv.display().to_string()),
                ("${RECEIVED}", &received.display().to_string()),
                ("${BODY}", body),
            ],
        );
        FakeWhisper {
            command,
            argv,
            received,
            payload,
        }
    }

    fn fake_ffmpeg(directory: &Path, name: &str, body: &str) -> FakeFfmpeg {
        let argv = directory.join(format!("ffmpeg-argv-{name}.txt"));
        let payload = directory.join(format!("ffmpeg-payload-{name}.wav"));
        let command = directory.join(format!("ffmpeg-{name}.cmd"));
        template(
            &command,
            FFMPEG_TEMPLATE,
            &[
                ("${ARGV}", &argv.display().to_string()),
                ("${PAYLOAD}", &payload.display().to_string()),
                ("${BODY}", body),
            ],
        );
        FakeFfmpeg {
            command,
            argv,
            payload,
        }
    }

    /// Body copying a fixture payload to the `-of` transcript (like `-otxt`).
    fn copies_payload_transcript() -> &'static str {
        "copy /b /y \"%PAYLOAD%\" \"%OUT%.txt\" >nul"
    }

    /// Body copying the 16 kHz WAV payload to the trailing ffmpeg output operand.
    fn copies_payload_wav() -> &'static str {
        "copy /b /y \"%PAYLOAD%\" \"%LAST%\" >nul"
    }

    fn model_file(directory: &Path) -> PathBuf {
        write(&directory.join("ggml-tiny.bin"), b"ggml model fixture")
    }

    fn build_engine(
        binary: &Path,
        model: &Path,
        scratch: &Path,
        ffmpeg: Option<&Path>,
        timeout: Duration,
    ) -> WhisperCliTranscriber {
        let engine = WhisperCliTranscriber::try_new(Some(binary), Some(model), "zh")
            .expect("valid whisper engine")
            .with_scratch_root(scratch)
            .with_timeout(timeout)
            .expect("positive timeout")
            .with_ffmpeg_timeout(Duration::from_secs(30))
            .expect("positive ffmpeg timeout");
        match ffmpeg {
            Some(ffmpeg) => engine.with_ffmpeg(ffmpeg),
            // Without an ffmpeg the direct-WAV path must still work, and a
            // non-conforming input must fail before spawning whisper.
            None => engine.without_ffmpeg(),
        }
    }

    fn transcribe_input<'a>(
        data: &'a [u8],
        mime_type: &'a str,
        name: &'a str,
    ) -> inflow_parsing::TranscribeInput<'a> {
        inflow_parsing::TranscribeInput {
            data,
            mime_type,
            original_name: name,
        }
    }

    fn argv_lines(path: &Path) -> Vec<String> {
        fs::read_to_string(path)
            .expect("argv capture")
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn assert_same_bytes(actual: &[u8], expected: &[u8]) {
        assert_eq!(actual, expected);
    }

    fn assert_scratch_clean(root: &Path) {
        if !root.exists() {
            return;
        }
        let leftovers: Vec<String> = fs::read_dir(root)
            .expect("read scratch root")
            .map(|entry| {
                entry
                    .expect("scratch entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert!(
            leftovers.is_empty(),
            "scratch directory was not cleaned up: {leftovers:?}"
        );
    }

    /// `(format_tag, channels, sample_rate, bits_per_sample, data_bytes)`.
    fn pcm_wav_format(bytes: &[u8]) -> Option<(u16, u16, u32, u16, u32)> {
        if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
            return None;
        }
        let mut format = None;
        let mut data_bytes = None;
        let mut offset = 12_usize;
        while offset + 8 <= bytes.len() {
            let id = &bytes[offset..offset + 4];
            let size = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().ok()?);
            let payload = offset + 8;
            if id == b"fmt " && size >= 16 && payload + 16 <= bytes.len() {
                let tag = u16::from_le_bytes(bytes[payload..payload + 2].try_into().ok()?);
                let channels = u16::from_le_bytes(bytes[payload + 2..payload + 4].try_into().ok()?);
                let sample_rate =
                    u32::from_le_bytes(bytes[payload + 4..payload + 8].try_into().ok()?);
                let bits = u16::from_le_bytes(bytes[payload + 14..payload + 16].try_into().ok()?);
                format = Some((tag, channels, sample_rate, bits));
            } else if id == b"data" {
                data_bytes = Some(size);
            }
            let size = size as usize;
            offset = payload.checked_add(size + (size & 1))?;
        }
        let (tag, channels, sample_rate, bits) = format?;
        Some((tag, channels, sample_rate, bits, data_bytes?))
    }

    fn assert_wav_is_16k_mono_pcm16(bytes: &[u8]) {
        let (tag, channels, sample_rate, bits, data_bytes) =
            pcm_wav_format(bytes).expect("whisper must receive a valid WAV file");
        assert_eq!(
            (tag, channels, sample_rate, bits),
            (1, 1, 16_000, 16),
            "expected 16 kHz mono 16-bit PCM, got {bytes_len} bytes",
            bytes_len = bytes.len()
        );
        assert!(data_bytes > 0, "the PCM payload is empty");
    }

    fn real_ffmpeg() -> PathBuf {
        if let Some(configured) = std::env::var_os("INFOWORLD_FFMPEG").map(PathBuf::from) {
            assert!(
                configured.is_file(),
                "INFOWORLD_FFMPEG does not point at a file"
            );
            return configured;
        }
        if let Some(paths) = std::env::var_os("PATH") {
            for directory in std::env::split_paths(&paths) {
                for candidate in [directory.join("ffmpeg.exe"), directory.join("ffmpeg")] {
                    if candidate.is_file() {
                        return candidate;
                    }
                }
            }
        }
        panic!(
            "the real_ffmpeg_* tests need a real ffmpeg executable; install ffmpeg or set \
             INFOWORLD_FFMPEG. This is reported as a missing local tool, not skipped."
        );
    }

    #[test]
    fn sixteen_khz_mono_wav_bypasses_ffmpeg_with_the_documented_whisper_argv() {
        let workspace = workspace();
        let directory = workspace.path();
        let fake = fake_whisper(directory, "direct", copies_payload_transcript());
        write(&fake.payload, TRANSCRIPT.as_bytes());
        let model = model_file(directory);
        let scratch = directory.join("scratch");

        let engine = build_engine(
            &fake.command,
            &model,
            &scratch,
            None,
            Duration::from_secs(30),
        );
        let text = engine
            .transcribe(transcribe_input(
                TONE_16K_WAV,
                "audio/wav",
                "tone_16k_mono.wav",
            ))
            .expect("a conforming WAV must be handed to whisper directly");
        assert_eq!(text, TRANSCRIPT);

        let argv = argv_lines(&fake.argv);
        assert_eq!(argv.len(), 9, "whisper must receive exactly nine arguments");
        assert_eq!(argv[0], "-m");
        assert_eq!(Path::new(&argv[1]), model.as_path());
        assert_eq!(argv[2], "-f");
        assert_eq!(argv[4], "-l");
        assert_eq!(argv[5], "zh");
        assert_eq!(argv[6], "-otxt");
        assert_eq!(argv[7], "-of");
        let audio = Path::new(&argv[3]);
        let prefix = Path::new(&argv[8]);
        assert_eq!(
            audio.file_name().and_then(|name| name.to_str()),
            Some("input.wav")
        );
        assert_eq!(
            prefix.file_name().and_then(|name| name.to_str()),
            Some("transcript")
        );
        assert_eq!(
            audio.parent(),
            prefix.parent(),
            "audio and -of share the scratch dir"
        );
        assert!(
            audio.starts_with(&scratch),
            "the audio spool must live under the injected scratch root"
        );
        // The direct path means whisper consumed the original bytes unchanged.
        let received = fs::read(&fake.received).expect("received audio");
        assert_same_bytes(&received, TONE_16K_WAV);
        assert_scratch_clean(&scratch);
    }

    #[test]
    fn non_16k_wav_is_transcoded_with_the_expected_ffmpeg_argv() {
        let workspace = workspace();
        let directory = workspace.path();
        let ffmpeg = fake_ffmpeg(directory, "transcode", copies_payload_wav());
        write(&ffmpeg.payload, TONE_16K_WAV);
        let whisper = fake_whisper(directory, "transcode", copies_payload_transcript());
        write(&whisper.payload, TRANSCRIPT.as_bytes());
        let model = model_file(directory);
        // Spaces in the scratch root exercise argv quoting end to end: the paths
        // travel through cmd.exe as real arguments, never through a concatenated
        // shell string. (CJK paths are covered separately without reading the
        // batch argv capture, because cmd.exe echoes batch output in the console
        // code page, not UTF-8.)
        let scratch = directory.join("scratch with spaces");

        let engine = build_engine(
            &whisper.command,
            &model,
            &scratch,
            Some(&ffmpeg.command),
            Duration::from_secs(30),
        );
        let text = engine
            .transcribe(transcribe_input(
                TONE_44K_WAV,
                "audio/wav",
                "tone_44k_stereo.wav",
            ))
            .expect("a 44.1 kHz stereo WAV must be transcoded first");
        assert_eq!(text, TRANSCRIPT);

        let ffmpeg_argv = argv_lines(&ffmpeg.argv);
        assert_eq!(
            ffmpeg_argv.len(),
            14,
            "unexpected ffmpeg argv: {ffmpeg_argv:?}"
        );
        for (index, expected) in ["-hide_banner", "-loglevel", "error", "-y", "-i"]
            .into_iter()
            .enumerate()
        {
            assert_eq!(ffmpeg_argv[index], expected, "ffmpeg argv {ffmpeg_argv:?}");
        }
        for (index, expected) in ["-vn", "-ac", "1", "-ar", "16000", "-c:a", "pcm_s16le"]
            .into_iter()
            .enumerate()
        {
            assert_eq!(
                ffmpeg_argv[6 + index],
                expected,
                "ffmpeg argv {ffmpeg_argv:?}"
            );
        }
        let source = Path::new(&ffmpeg_argv[5]);
        let converted = Path::new(&ffmpeg_argv[13]);
        assert_eq!(
            source.file_name().and_then(|name| name.to_str()),
            Some("source.wav")
        );
        assert_eq!(
            converted.file_name().and_then(|name| name.to_str()),
            Some("converted.wav")
        );
        assert!(source.starts_with(&scratch));
        assert!(converted.starts_with(&scratch));

        let whisper_argv = argv_lines(&whisper.argv);
        assert_eq!(whisper_argv.len(), 9);
        assert_eq!(Path::new(&whisper_argv[3]), converted);
        assert_ne!(Path::new(&whisper_argv[3]), source);
        let received = fs::read(&whisper.received).expect("received audio");
        assert_wav_is_16k_mono_pcm16(&received);
        assert_same_bytes(&received, TONE_16K_WAV);
        assert_scratch_clean(&scratch);
    }

    #[test]
    fn cjk_scratch_paths_work_end_to_end() {
        let workspace = workspace();
        let directory = workspace.path();
        let ffmpeg = fake_ffmpeg(directory, "cjk", copies_payload_wav());
        write(&ffmpeg.payload, TONE_16K_WAV);
        let whisper = fake_whisper(directory, "cjk", copies_payload_transcript());
        write(&whisper.payload, TRANSCRIPT.as_bytes());
        let model = model_file(directory);
        // Unicode scratch/media paths must survive argument passing and the
        // scratch file names; only the fake programs' argv *captures* are
        // unreadable here because cmd.exe writes batch redirects in the console
        // code page (a known S4 shim limitation, not a production path).
        let scratch = directory.join("scratch 含 空格 的目录");
        let engine = build_engine(
            &whisper.command,
            &model,
            &scratch,
            Some(&ffmpeg.command),
            Duration::from_secs(30),
        );

        let text = engine
            .transcribe(transcribe_input(
                TONE_44K_WAV,
                "audio/wav",
                "tone_44k_stereo.wav",
            ))
            .expect("Unicode scratch paths must work");
        assert_eq!(text, TRANSCRIPT);
        let received = fs::read(&whisper.received).expect("received audio");
        assert_wav_is_16k_mono_pcm16(&received);
        assert_same_bytes(&received, TONE_16K_WAV);
        assert_scratch_clean(&scratch);
    }

    #[test]
    fn non_wav_media_is_transcoded_before_whisper() {
        let workspace = workspace();
        let directory = workspace.path();
        let cases: [(&[u8], &str, &str, &str); 3] = [
            (NOTE_MP3, "audio/mpeg", "note.mp3", ".mp3"),
            (super::CLIP_MP4, "video/mp4", "clip.mp4", ".mp4"),
            (super::CLIP_MKV, "video/x-matroska", "clip.mkv", ".mkv"),
        ];
        for (index, (data, mime_type, name, suffix)) in cases.into_iter().enumerate() {
            let tag = format!("nonwav{index}");
            let ffmpeg = fake_ffmpeg(directory, &tag, copies_payload_wav());
            write(&ffmpeg.payload, TONE_16K_WAV);
            let whisper = fake_whisper(directory, &tag, copies_payload_transcript());
            write(&whisper.payload, TRANSCRIPT.as_bytes());
            let model = model_file(directory);
            let scratch = directory.join(format!("scratch-{tag}"));

            let engine = build_engine(
                &whisper.command,
                &model,
                &scratch,
                Some(&ffmpeg.command),
                Duration::from_secs(30),
            );
            let text = engine
                .transcribe(transcribe_input(data, mime_type, name))
                .expect("non-WAV media must be transcoded");
            assert_eq!(text, TRANSCRIPT);

            let ffmpeg_argv = argv_lines(&ffmpeg.argv);
            let expected_source = format!("source{suffix}");
            assert_eq!(
                Path::new(&ffmpeg_argv[5])
                    .file_name()
                    .and_then(|value| value.to_str()),
                Some(expected_source.as_str())
            );
            let whisper_argv = argv_lines(&whisper.argv);
            let received = fs::read(&whisper.received).expect("received audio");
            assert_wav_is_16k_mono_pcm16(&received);
            assert_same_bytes(&received, TONE_16K_WAV);
            assert_eq!(
                Path::new(&whisper_argv[3])
                    .file_name()
                    .and_then(|value| value.to_str()),
                Some("converted.wav")
            );
            assert_scratch_clean(&scratch);
        }
    }

    #[test]
    fn end_to_end_registry_parse_returns_the_asr_document() {
        let workspace = workspace();
        let directory = workspace.path();
        let fake = fake_whisper(directory, "registry", copies_payload_transcript());
        write(&fake.payload, TRANSCRIPT.as_bytes());
        let model = model_file(directory);
        let scratch = directory.join("scratch");
        let engine = build_engine(
            &fake.command,
            &model,
            &scratch,
            None,
            Duration::from_secs(30),
        );

        let mut registry = ParserRegistry::new();
        registry
            .register(Arc::new(
                MediaTranscriberParser::try_new(Arc::new(engine)).expect("valid media parser"),
            ))
            .expect("register media parser");
        let document = registry
            .parse(&media_input(TONE_16K_WAV, "audio/wav", "meeting.wav"))
            .expect("registry media parse");
        assert_eq!(document.parser_id(), MEDIA_ASR_PARSER_ID);
        assert_eq!(document.text(), TRANSCRIPT);
        assert_eq!(document.metadata()["asr"], true);
        assert_eq!(document.metadata()["asr_engine"], WHISPER_CLI_NAME);
        assert_eq!(document.metadata()["mime_type"], "audio/wav");
        assert_eq!(document.metadata()["size_bytes"], TONE_16K_WAV.len() as u64);
        assert_eq!(document.warnings().len(), 2);
        assert_scratch_clean(&scratch);
    }

    #[test]
    fn exit_zero_without_a_transcript_file_is_asr_no_text() {
        let workspace = workspace();
        let directory = workspace.path();
        let fake = fake_whisper(directory, "missing", "");
        let model = model_file(directory);
        let scratch = directory.join("scratch");
        let engine = build_engine(
            &fake.command,
            &model,
            &scratch,
            None,
            Duration::from_secs(30),
        );

        let error = engine
            .transcribe(transcribe_input(TONE_16K_WAV, "audio/wav", "tone.wav"))
            .expect_err("exit 0 without a transcript is not a success");
        assert_eq!(error.code(), ErrorCode::AsrNoText);
        assert_eq!(error.details()["reason"], reason::OUTPUT_MISSING);
        assert_scratch_clean(&scratch);
    }

    #[test]
    fn empty_and_whitespace_transcripts_are_asr_no_text() {
        let workspace = workspace();
        let directory = workspace.path();
        for (index, payload) in ["", " \r\n\t\r\n "].into_iter().enumerate() {
            let tag = format!("empty{index}");
            let fake = fake_whisper(directory, &tag, copies_payload_transcript());
            write(&fake.payload, payload.as_bytes());
            let model = model_file(directory);
            let scratch = directory.join(format!("scratch-{tag}"));
            let engine = build_engine(
                &fake.command,
                &model,
                &scratch,
                None,
                Duration::from_secs(30),
            );

            let error = engine
                .transcribe(transcribe_input(TONE_16K_WAV, "audio/wav", "tone.wav"))
                .expect_err("blank transcript must fail");
            assert_eq!(error.code(), ErrorCode::AsrNoText);
            assert_eq!(error.details()["reason"], reason::EMPTY_TEXT);
            assert_scratch_clean(&scratch);
        }
    }

    #[test]
    fn non_utf8_transcript_is_asr_failed_instead_of_stored_mojibake() {
        let workspace = workspace();
        let directory = workspace.path();
        let fake = fake_whisper(directory, "gbk", copies_payload_transcript());
        // GBK-encoded "测试" — what a code-page-bound whisper build could write.
        write(&fake.payload, [0xB2_u8, 0xE2, 0xCA, 0xD4]);
        let model = model_file(directory);
        let scratch = directory.join("scratch");
        let engine = build_engine(
            &fake.command,
            &model,
            &scratch,
            None,
            Duration::from_secs(30),
        );

        let error = engine
            .transcribe(transcribe_input(TONE_16K_WAV, "audio/wav", "tone.wav"))
            .expect_err("non-UTF-8 transcript must fail");
        assert_eq!(error.code(), ErrorCode::AsrFailed);
        assert_eq!(error.details()["reason"], reason::OUTPUT_NOT_UTF8);
        assert_scratch_clean(&scratch);
    }

    #[test]
    fn non_zero_exit_is_asr_failed_with_redacted_stderr() {
        let workspace = workspace();
        let directory = workspace.path();
        let noise = "E".repeat(2_000);
        let body = format!(
            "echo model load failed at C:\\secret\\customer\\voice.mp3 >&2\n\
             echo {noise} >&2\n\
             exit /b 3\n"
        );
        let fake = fake_whisper(directory, "nonzero", &body);
        let model = model_file(directory);
        let scratch = directory.join("scratch");
        let engine = build_engine(
            &fake.command,
            &model,
            &scratch,
            None,
            Duration::from_secs(30),
        );

        let error = engine
            .transcribe(transcribe_input(TONE_16K_WAV, "audio/wav", "tone.wav"))
            .expect_err("non-zero exit must fail");
        assert_eq!(error.code(), ErrorCode::AsrFailed);
        assert_eq!(error.details()["reason"], reason::EXIT_STATUS);
        assert_eq!(error.details()["returncode"], 3);
        let stderr = error.details()["stderr"].as_str().expect("stderr detail");
        // inflow_domain::redact_sensitive replaces the whole diagnostic when it
        // contains an absolute path, so no `secret`/`customer` fragment survives.
        assert_eq!(stderr, "<path>");
        assert!(stderr.chars().count() <= inflow_parsing::ASR_DIAGNOSTIC_MAX_CHARS);
        assert!(!error.to_string().contains("customer"));
        assert_scratch_clean(&scratch);
    }

    #[test]
    fn long_stderr_is_bounded_to_the_documented_character_limit() {
        let workspace = workspace();
        let directory = workspace.path();
        let noise = "E".repeat(5_000);
        let body = format!("echo {noise} >&2\nexit /b 2\n");
        let fake = fake_whisper(directory, "stderr", &body);
        let model = model_file(directory);
        let scratch = directory.join("scratch");
        let engine = build_engine(
            &fake.command,
            &model,
            &scratch,
            None,
            Duration::from_secs(30),
        );

        let error = engine
            .transcribe(transcribe_input(TONE_16K_WAV, "audio/wav", "tone.wav"))
            .expect_err("non-zero exit must fail");
        let stderr = error.details()["stderr"].as_str().expect("stderr detail");
        assert_eq!(
            stderr.chars().count(),
            inflow_parsing::ASR_DIAGNOSTIC_MAX_CHARS,
            "stderr must be truncated to the documented limit"
        );
        assert!(!stderr.contains(&noise[..2_000]));
        assert_scratch_clean(&scratch);
    }

    #[test]
    fn whisper_timeout_kills_the_child_and_cleans_up() {
        let workspace = workspace();
        let directory = workspace.path();
        // The shim starts an endless internal loop. There is no marker file: a
        // 300 ms budget can fire before cmd.exe has executed a marker write, so
        // "did the child start?" is proven by the error contract instead.
        let fake = fake_whisper(directory, "timeout", ":spin\ngoto spin\n");
        let model = model_file(directory);
        let scratch = directory.join("scratch");
        let budget = Duration::from_millis(300);
        let engine = build_engine(&fake.command, &model, &scratch, None, budget);

        let started = Instant::now();
        let error = engine
            .transcribe(transcribe_input(TONE_16K_WAV, "audio/wav", "tone.wav"))
            .expect_err("a hung engine must time out");
        let handled = started.elapsed();

        // `timeout` can only be produced by `run_with_timeout` after the child
        // was spawned and the budget expired, so this proves the kill path ran
        // without depending on anything the shim managed to write first.
        assert_eq!(error.code(), ErrorCode::AsrFailed);
        assert_eq!(error.details()["reason"], reason::TIMEOUT);
        let timeout_ms = error.details()["timeout_ms"].as_u64().expect("timeout_ms");
        assert_eq!(timeout_ms, budget.as_millis() as u64);
        let elapsed_ms = error.details()["elapsed_ms"].as_u64().expect("elapsed_ms");
        assert!(
            elapsed_ms >= timeout_ms,
            "timeout fired after {elapsed_ms} ms, before the {timeout_ms} ms budget elapsed"
        );
        assert!(
            elapsed_ms < 2_000,
            "the adapter waited {elapsed_ms} ms despite a {timeout_ms} ms budget"
        );
        assert!(
            handled < Duration::from_secs(15),
            "the killed child's pipes stayed open for {handled:?}"
        );
        assert_scratch_clean(&scratch);
    }

    #[test]
    fn chatty_whisper_does_not_deadlock_the_pipes() {
        let workspace = workspace();
        let directory = workspace.path();
        let line = "0123456789".repeat(10);
        let body = format!(
            "copy /b /y \"%PAYLOAD%\" \"%OUT%.txt\" >nul\n\
             for /l %%i in (1,1,1000) do @echo {line}\n\
             for /l %%i in (1,1,1000) do @echo {line} >&2\n"
        );
        let fake = fake_whisper(directory, "chatty", &body);
        write(&fake.payload, TRANSCRIPT.as_bytes());
        let model = model_file(directory);
        let scratch = directory.join("scratch");
        let engine = build_engine(
            &fake.command,
            &model,
            &scratch,
            None,
            Duration::from_secs(60),
        );

        let started = Instant::now();
        let text = engine
            .transcribe(transcribe_input(TONE_16K_WAV, "audio/wav", "tone.wav"))
            .expect("a chatty child must still finish");
        assert_eq!(text, TRANSCRIPT);
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "draining both pipes took {:?}",
            started.elapsed()
        );
        assert_scratch_clean(&scratch);
    }

    #[test]
    fn process_runner_drains_well_over_a_pipe_buffer() {
        let workspace = workspace();
        let directory = workspace.path();
        let line = "0123456789".repeat(10);
        let script = format!(
            "@echo off\r\n\
             for /l %%i in (1,1,1000) do @echo {line}\r\n\
             for /l %%i in (1,1,1000) do @echo {line} >&2\r\n\
             exit /b 0\r\n"
        );
        let command = write_script(&directory.join("chatty-runner.cmd"), &script);
        let outcome = run_with_timeout(Command::new(command), Duration::from_secs(30))
            .expect("spawn chatty runner");

        assert!(!outcome.timed_out);
        assert!(outcome.status.success());
        for stream in [&outcome.stdout, &outcome.stderr] {
            assert!(
                stream.total_bytes > 64 * 1024,
                "expected > 64 KiB per stream, got {} bytes",
                stream.total_bytes
            );
            assert!(stream.truncated, "the excerpt must be bounded");
            assert!(
                stream.excerpt.len() < stream.total_bytes,
                "the excerpt must be shorter than the stream"
            );
            assert!(!stream.excerpt.is_empty());
        }
        // The bounded excerpt stays far below a full pipe buffer even though both
        // streams carried > 100 KiB, which is only possible with live draining.
        assert!(outcome.stdout.excerpt.len() <= 128 * 1024);
        assert!(outcome.stderr.excerpt.len() <= 128 * 1024);
    }

    #[test]
    fn missing_binary_and_model_are_transcription_unavailable() {
        let workspace = workspace();
        let directory = workspace.path();
        let model = model_file(directory);
        let scratch = directory.join("scratch");
        let missing_binary = directory.join("does-not-exist-whisper-cli.exe");
        let engine = build_engine(
            &missing_binary,
            &model,
            &scratch,
            None,
            Duration::from_secs(30),
        );
        assert!(!engine.available());
        let error = engine
            .transcribe(transcribe_input(TONE_16K_WAV, "audio/wav", "tone.wav"))
            .expect_err("missing binary");
        assert_eq!(error.code(), ErrorCode::TranscriptionUnavailable);
        assert_eq!(error.details()["reason"], reason::BINARY_MISSING);
        assert!(!error.to_string().contains("does-not-exist"));
        assert_scratch_clean(&scratch);

        let fake = fake_whisper(directory, "nomodel", copies_payload_transcript());
        let missing_model = directory.join("does-not-exist-ggml.bin");
        let engine = build_engine(
            &fake.command,
            &missing_model,
            &scratch,
            None,
            Duration::from_secs(30),
        );
        assert!(!engine.available());
        let error = engine
            .transcribe(transcribe_input(TONE_16K_WAV, "audio/wav", "tone.wav"))
            .expect_err("missing model");
        assert_eq!(error.code(), ErrorCode::TranscriptionUnavailable);
        assert_eq!(error.details()["reason"], reason::MODEL_MISSING);

        // Through the media parser the missing engine is still
        // transcription_unavailable with a safe install hint.
        let parser = MediaTranscriberParser::try_new(Arc::new(engine)).expect("valid media parser");
        let error = parser
            .parse(&media_input(TONE_16K_WAV, "audio/wav", "tone.wav"))
            .expect_err("unavailable engine");
        assert_eq!(error.code(), ErrorCode::TranscriptionUnavailable);
        assert_eq!(error.details()["reason"], "engine_unavailable");
        assert!(error.details()["hint"]
            .as_str()
            .is_some_and(|hint| !hint.is_empty()));
        assert_scratch_clean(&scratch);
    }

    #[test]
    fn spawn_failure_of_an_existing_file_is_transcription_unavailable() {
        let workspace = workspace();
        let directory = workspace.path();
        let broken = write(
            &directory.join("broken.exe"),
            b"not a real executable image",
        );
        let model = model_file(directory);
        let scratch = directory.join("scratch");
        let engine = build_engine(&broken, &model, &scratch, None, Duration::from_secs(30));
        assert!(
            engine.available(),
            "existence is what available() can check"
        );

        let error = engine
            .transcribe(transcribe_input(TONE_16K_WAV, "audio/wav", "tone.wav"))
            .expect_err("a broken executable must not be reported as a transcription");
        assert_eq!(error.code(), ErrorCode::TranscriptionUnavailable);
        assert_eq!(error.details()["reason"], reason::SPAWN_FAILED);
        assert_scratch_clean(&scratch);
    }

    #[test]
    fn missing_ffmpeg_is_unavailable_but_direct_wav_still_works() {
        let workspace = workspace();
        let directory = workspace.path();
        let fake = fake_whisper(directory, "noffmpeg", copies_payload_transcript());
        write(&fake.payload, TRANSCRIPT.as_bytes());
        let model = model_file(directory);
        let scratch = directory.join("scratch");
        let missing_ffmpeg = directory.join("does-not-exist-ffmpeg.exe");
        let engine = build_engine(
            &fake.command,
            &model,
            &scratch,
            Some(&missing_ffmpeg),
            Duration::from_secs(30),
        );

        // A conforming 16 kHz mono WAV needs no ffmpeg at all.
        assert_eq!(
            engine
                .transcribe(transcribe_input(TONE_16K_WAV, "audio/wav", "tone.wav"))
                .expect("direct WAV never needs ffmpeg"),
            TRANSCRIPT
        );
        assert_scratch_clean(&scratch);
        // Clear the first call's evidence so the second call can prove whisper
        // was never started for the non-conforming WAV.
        fs::remove_file(&fake.argv).expect("remove direct-call argv capture");

        // A 44.1 kHz WAV does need it, and the error never leaks the path.
        let error = engine
            .transcribe(transcribe_input(TONE_44K_WAV, "audio/wav", "tone.wav"))
            .expect_err("transcoding needs ffmpeg");
        assert_eq!(error.code(), ErrorCode::TranscriptionUnavailable);
        assert_eq!(error.details()["reason"], reason::FFMPEG_MISSING);
        assert!(error.details()["hint"]
            .as_str()
            .is_some_and(|hint| !hint.is_empty()));
        assert!(!error.to_string().contains("does-not-exist"));
        assert!(
            !fake.argv.exists(),
            "whisper must not run when the WAV was never transcoded"
        );
        assert_scratch_clean(&scratch);
    }

    #[test]
    fn ffmpeg_failures_are_asr_failed_with_stable_reasons() {
        let workspace = workspace();
        let directory = workspace.path();
        let whisper = fake_whisper(directory, "ffmpeg-fail", copies_payload_transcript());
        let model = model_file(directory);
        let cases = [
            (
                "nonzero",
                "echo invalid data found at C:\\secret\\customer\\clip.mp4 >&2\nexit /b 5\n",
                reason::FFMPEG_EXIT_STATUS,
            ),
            ("nooutput", "", reason::FFMPEG_OUTPUT_MISSING),
            (
                "invalid",
                "echo not-a-wav > \"%LAST%\"\n",
                reason::FFMPEG_INVALID_OUTPUT,
            ),
        ];
        for (tag, body, expected) in cases {
            let ffmpeg = fake_ffmpeg(directory, tag, body);
            let scratch = directory.join(format!("scratch-{tag}"));
            let engine = build_engine(
                &whisper.command,
                &model,
                &scratch,
                Some(&ffmpeg.command),
                Duration::from_secs(30),
            );
            let error = engine
                .transcribe(transcribe_input(TONE_44K_WAV, "audio/wav", "tone.wav"))
                .expect_err("ffmpeg failure must map to asr_failed");
            assert_eq!(error.code(), ErrorCode::AsrFailed, "{tag}");
            assert_eq!(error.details()["reason"], expected, "{tag}");
            assert!(
                !whisper.argv.exists(),
                "{tag}: whisper must not run on a failed transcode"
            );
            assert_scratch_clean(&scratch);
        }
    }

    #[test]
    fn ffmpeg_timeout_is_asr_failed_and_cleans_up() {
        let workspace = workspace();
        let directory = workspace.path();
        let whisper = fake_whisper(directory, "ffmpeg-timeout", copies_payload_transcript());
        let model = model_file(directory);
        // 30 s whisper budget, 300 ms ffmpeg budget. No marker file is used: the
        // shim may be killed before cmd.exe executes its first command, so the
        // spawn evidence is the error contract below.
        let ffmpeg = fake_ffmpeg(directory, "timeout", ":spin\ngoto spin\n");
        let scratch = directory.join("scratch");
        let whisper_budget = Duration::from_secs(30);
        let ffmpeg_budget = Duration::from_millis(300);
        let engine = WhisperCliTranscriber::try_new(Some(&whisper.command), Some(&model), "zh")
            .expect("valid engine")
            .with_scratch_root(&scratch)
            .with_timeout(whisper_budget)
            .expect("positive timeout")
            .with_ffmpeg(&ffmpeg.command)
            .with_ffmpeg_timeout(ffmpeg_budget)
            .expect("positive ffmpeg timeout");

        let started = Instant::now();
        let error = engine
            .transcribe(transcribe_input(TONE_44K_WAV, "audio/wav", "tone.wav"))
            .expect_err("a hung ffmpeg must time out");
        // `ffmpeg_timeout` can only be produced by `run_with_timeout` after the
        // ffmpeg child was spawned and its budget expired.
        assert_eq!(error.code(), ErrorCode::AsrFailed);
        assert_eq!(error.details()["reason"], reason::FFMPEG_TIMEOUT);
        let timeout_ms = error.details()["timeout_ms"].as_u64().expect("timeout_ms");
        assert_eq!(timeout_ms, ffmpeg_budget.as_millis() as u64);
        let elapsed_ms = error.details()["elapsed_ms"].as_u64().expect("elapsed_ms");
        assert!(
            elapsed_ms >= timeout_ms,
            "the ffmpeg timeout fired after {elapsed_ms} ms, before its {timeout_ms} ms budget"
        );
        assert!(
            elapsed_ms < 2_000,
            "the ffmpeg budget was not enforced: {elapsed_ms} ms"
        );
        assert!(started.elapsed() < Duration::from_secs(15));
        assert!(
            !whisper.argv.exists(),
            "whisper must not run after a hung ffmpeg"
        );
        assert_scratch_clean(&scratch);
    }

    // -----------------------------------------------------------------------
    // Real ffmpeg directional tests (fail loudly when the tool is missing)
    // -----------------------------------------------------------------------

    #[test]
    fn real_ffmpeg_transcodes_non_16k_wav_and_non_wav_media() {
        let workspace = workspace();
        let directory = workspace.path();
        let whisper = fake_whisper(directory, "real", copies_payload_transcript());
        write(&whisper.payload, TRANSCRIPT.as_bytes());
        let model = model_file(directory);
        let scratch = directory.join("scratch");
        let ffmpeg = real_ffmpeg();
        let engine = WhisperCliTranscriber::try_new(Some(&whisper.command), Some(&model), "zh")
            .expect("valid engine")
            .with_scratch_root(&scratch)
            .with_ffmpeg(&ffmpeg)
            .with_timeout(Duration::from_secs(60))
            .expect("positive timeout")
            .with_ffmpeg_timeout(Duration::from_secs(120))
            .expect("positive ffmpeg timeout");

        let cases: [(&[u8], &str, &str); 5] = [
            (TONE_44K_WAV, "audio/wav", "tone_44k_stereo.wav"),
            (super::SPEECH_ZH_WAV, "audio/wav", "speech_zh.wav"),
            (NOTE_MP3, "audio/mpeg", "note.mp3"),
            (super::CLIP_MP4, "video/mp4", "clip.mp4"),
            (super::CLIP_MKV, "video/x-matroska", "clip.mkv"),
        ];
        for (data, mime_type, name) in cases {
            let text = engine
                .transcribe(transcribe_input(data, mime_type, name))
                .unwrap_or_else(|error| panic!("real ffmpeg failed on {name}: {error:?}"));
            assert_eq!(text, TRANSCRIPT, "{name}");
            let received = fs::read(&whisper.received)
                .unwrap_or_else(|error| panic!("{name}: no audio reached whisper: {error}"));
            assert_wav_is_16k_mono_pcm16(&received);
            assert!(
                received.len() > 44,
                "{name}: real ffmpeg produced an empty PCM payload"
            );
            assert_scratch_clean(&scratch);
        }
    }

    #[test]
    fn real_ffmpeg_reports_malformed_media_as_asr_failed() {
        let workspace = workspace();
        let directory = workspace.path();
        let whisper = fake_whisper(directory, "real-broken", copies_payload_transcript());
        let model = model_file(directory);
        let scratch = directory.join("scratch");
        let engine = WhisperCliTranscriber::try_new(Some(&whisper.command), Some(&model), "zh")
            .expect("valid engine")
            .with_scratch_root(&scratch)
            .with_ffmpeg(real_ffmpeg())
            .with_timeout(Duration::from_secs(60))
            .expect("positive timeout")
            .with_ffmpeg_timeout(Duration::from_secs(120))
            .expect("positive ffmpeg timeout");

        let cases: [(&[u8], &str); 2] = [
            (super::BROKEN_MP3, "broken.mp3"),
            (super::TRUNCATED_WAV, "truncated.wav"),
        ];
        for (data, name) in cases {
            let error = engine
                .transcribe(transcribe_input(data, "audio/mpeg", name))
                .expect_err("malformed media must fail in real ffmpeg");
            assert_eq!(error.code(), ErrorCode::AsrFailed, "{name}");
            assert_eq!(
                error.details()["reason"],
                reason::FFMPEG_EXIT_STATUS,
                "{name}"
            );
            if let Some(stderr) = error.details()["stderr"].as_str() {
                assert!(stderr.chars().count() <= inflow_parsing::ASR_DIAGNOSTIC_MAX_CHARS);
            }
            assert!(
                !whisper.argv.exists(),
                "{name}: whisper must not run when transcoding failed"
            );
            assert_scratch_clean(&scratch);
        }
    }
}
