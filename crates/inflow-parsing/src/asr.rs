//! Speech-to-text engines and the whisper.cpp `whisper-cli` subprocess contract.
//!
//! Only `whisper-cli` from whisper.cpp is supported: the OpenAI `whisper` CLI
//! and the `faster-whisper` Python package are deliberately not adapted. The
//! adapter owns everything up to model inference and is deterministic:
//!
//! * argv is the fixed array `-m <model> -f <audio> -l <lang> -otxt -of
//!   <scratch>/transcript`; the transcript is read back from
//!   `<scratch>/transcript.txt` as strict UTF-8 (a UTF-8 BOM is removed), CRLF
//!   is normalised to LF, every line is trimmed and blank lines are dropped;
//! * `whisper-cli` directly consumes only 16 kHz mono 16-bit PCM WAV. The WAV
//!   header is parsed before spawning anything; every other input (another
//!   sample-rate/channel layout, WAV with a float or compressed payload, MP3,
//!   MP4, MKV, ...) is first transcoded by an explicit `ffmpeg` child to a
//!   private 16 kHz mono PCM WAV, and the produced file is validated again.
//!   Nothing relies on whisper.cpp's optional internal ffmpeg fallback;
//! * stdout/stderr are drained on their own threads while the child runs, so a
//!   chatty engine can never deadlock on a full pipe. A timeout kills and reaps
//!   the child (no orphan process handle survives), and the per-run scratch
//!   directory is removed on success, failure and timeout;
//! * diagnostics derived from either child are bounded to
//!   [`ASR_DIAGNOSTIC_MAX_CHARS`] Unicode scalars and go through
//!   [`inflow_domain::redact_sensitive`], so an absolute path or credential-shaped
//!   token never reaches a job record. Absolute paths never enter an error
//!   message either.
//!
//! Stable error codes match the legacy Python adapter: `transcription_unavailable`
//! (no engine/model, or the binary cannot be started), `asr_failed` (the engine
//! ran but failed) and `asr_no_text` (the engine ran and produced no text). The
//! machine-readable `reason` detail is stable for logs and tests. One deliberate
//! difference from Python is registered in plan §2.3/A-S4: exit code 0 without an
//! output file is `asr_no_text/output_missing` instead of `asr_failed`.
//!
//! Configuration is explicit (the settings layer builds the engine): an optional
//! binary/model path, a language (default `zh`), a timeout (default 1800 s), an
//! optional ffmpeg path and an injectable scratch root. All executable paths are
//! argument arrays; no shell string is ever assembled.

use std::ffi::OsString;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub use inflow_domain::limits::{
    ASR_DIAGNOSTIC_MAX_CHARS, DEFAULT_ASR_TIMEOUT_SECONDS, DEFAULT_FFMPEG_TIMEOUT_SECONDS,
};
use inflow_domain::{limits, redact_sensitive, ErrorCode, IwError, Result};

use crate::engines::{TranscribeInput, Transcriber};

/// Engine name reported by [`NullTranscriber`].
pub const NULL_ASR_NAME: &str = "null";
/// Engine name reported by [`WhisperCliTranscriber`].
pub const WHISPER_CLI_NAME: &str = "whisper-cli";
/// Default transcription language (`src/infoworld/parsing/asr.py`).
pub const DEFAULT_ASR_LANGUAGE: &str = "zh";
/// Actionable hint used when whisper.cpp/model are missing.
pub const WHISPER_CLI_HINT: &str = "install whisper.cpp and download a ggml model, then set \
     INFOWORLD_WHISPER_CLI and INFOWORLD_WHISPER_MODEL";
/// Actionable hint used when no ASR engine is configured at all.
pub const ASR_INSTALL_HINT: &str =
    "install whisper.cpp and set INFOWORLD_WHISPER_CLI / INFOWORLD_WHISPER_MODEL, or disable ASR";
/// Actionable hint used when media needs transcoding but ffmpeg is missing.
pub const FFMPEG_HINT: &str = "install ffmpeg or set INFOWORLD_FFMPEG so non-16 kHz media can be \
     transcoded to 16 kHz mono PCM WAV";

/// Environment variable naming the `whisper-cli` executable.
pub const WHISPER_CLI_ENV: &str = "INFOWORLD_WHISPER_CLI";
/// Environment variable naming the ggml model file.
pub const WHISPER_MODEL_ENV: &str = "INFOWORLD_WHISPER_MODEL";
/// Environment variable overriding the transcription language.
pub const ASR_LANGUAGE_ENV: &str = "INFOWORLD_ASR_LANGUAGE";
/// Environment variable naming the ffmpeg executable.
pub const FFMPEG_ENV: &str = "INFOWORLD_FFMPEG";

/// Machine-readable failure reasons carried in `details["reason"]`.
///
/// The stable contract is the error code; reasons exist for job records, logs
/// and tests. They never change an existing code.
pub mod reason {
    /// The `whisper-cli` binary does not point at a file.
    pub const BINARY_MISSING: &str = "binary_missing";
    /// The ggml model does not point at a file.
    pub const MODEL_MISSING: &str = "model_missing";
    /// No ASR engine is configured/available at all.
    pub const NO_ENGINE: &str = "no_engine";
    /// The child process could not be created.
    pub const SPAWN_FAILED: &str = "spawn_failed";
    /// The private scratch directory could not be created.
    pub const TEMP_DIR_FAILED: &str = "temp_dir_failed";
    /// The captured bytes could not be spooled into the scratch directory.
    pub const INPUT_WRITE_FAILED: &str = "input_write_failed";
    /// The child outlived the transcription timeout and was killed.
    pub const TIMEOUT: &str = "timeout";
    /// The child exited with a non-zero code.
    pub const EXIT_STATUS: &str = "exit_status";
    /// Exit code 0 but no `<prefix>.txt` was written.
    pub const OUTPUT_MISSING: &str = "output_missing";
    /// `<prefix>.txt` exists but cannot be read.
    pub const OUTPUT_UNREADABLE: &str = "output_unreadable";
    /// `<prefix>.txt` is not valid UTF-8.
    pub const OUTPUT_NOT_UTF8: &str = "output_not_utf8";
    /// The cleaned transcript is empty.
    pub const EMPTY_TEXT: &str = "empty_text";
    /// Transcoding is required but ffmpeg is not configured/resolvable.
    pub const FFMPEG_MISSING: &str = "ffmpeg_missing";
    /// The ffmpeg child process could not be created.
    pub const FFMPEG_SPAWN_FAILED: &str = "ffmpeg_spawn_failed";
    /// The ffmpeg child outlived its budget and was killed.
    pub const FFMPEG_TIMEOUT: &str = "ffmpeg_timeout";
    /// The ffmpeg child exited with a non-zero code.
    pub const FFMPEG_EXIT_STATUS: &str = "ffmpeg_exit_status";
    /// ffmpeg exited 0 without writing the converted file.
    pub const FFMPEG_OUTPUT_MISSING: &str = "ffmpeg_output_missing";
    /// The converted file exists but cannot be read.
    pub const FFMPEG_OUTPUT_UNREADABLE: &str = "ffmpeg_output_unreadable";
    /// The converted file is not a valid 16 kHz mono PCM WAV.
    pub const FFMPEG_INVALID_OUTPUT: &str = "ffmpeg_invalid_output";
}

/// Poll interval of the try-wait loop.
const POLL_INTERVAL: Duration = Duration::from_millis(20);
/// Bytes of an external stream kept as a lossy excerpt before redaction.
const STREAM_EXCERPT_BYTES: usize = limits::ASR_STREAM_EXCERPT_BYTES;
/// Prefix of every ffmpeg pre-transcode output file.
const CONVERTED_FILE_NAME: &str = "converted.wav";
/// Prefix of the transcript file, exactly what `whisper-cli -otxt` appends to.
const TRANSCRIPT_PREFIX: &str = "transcript";

/// The honest placeholder used when no ASR engine is configured.
///
/// It reports unavailability instead of pretending to transcribe; the media
/// parser turns that into `transcription_unavailable` plus an install hint.
#[derive(Debug, Clone, Copy, Default)]
pub struct NullTranscriber;

impl Transcriber for NullTranscriber {
    fn name(&self) -> &str {
        NULL_ASR_NAME
    }

    fn available(&self) -> bool {
        false
    }

    fn transcribe(&self, _input: TranscribeInput<'_>) -> Result<String> {
        Err(unavailable(
            reason::NO_ENGINE,
            "speech transcription is not available",
            ASR_INSTALL_HINT,
        ))
    }
}

/// Actionable installation hint for the media parser's dependency error.
#[must_use]
pub fn transcriber_hint(engine: &dyn Transcriber) -> &'static str {
    match engine.name() {
        WHISPER_CLI_NAME => WHISPER_CLI_HINT,
        _ => ASR_INSTALL_HINT,
    }
}

/// One bounded pipe excerpt plus the true byte count.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CapturedStream {
    /// Lossy UTF-8 prefix of the stream, bounded by an internal byte budget.
    pub excerpt: String,
    /// Bytes the child actually wrote to the stream.
    pub total_bytes: usize,
    /// Whether something was dropped to respect the excerpt budget.
    pub truncated: bool,
}

/// How one child process ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessOutcome {
    /// Exit status; set even when the child had to be killed.
    pub status: ExitStatus,
    /// Whether the child was killed for overrunning its budget.
    pub timed_out: bool,
    /// Captured stdout.
    pub stdout: CapturedStream,
    /// Captured stderr.
    pub stderr: CapturedStream,
    /// Time from spawn to exit (kill included), measured before joining readers.
    pub elapsed: Duration,
}

/// Runs `command` with piped output, draining both streams while it runs.
///
/// Returns [`io::Error`] only when the child cannot be spawned or waited for.
/// A timeout is a successful outcome with [`ProcessOutcome::timed_out`] set:
/// the child is killed and reaped with `wait()`, so no process handle is leaked.
///
/// # Errors
///
/// Propagates [`std::process::Command::spawn`] and
/// [`std::process::Child::try_wait`]/`wait` failures.
pub fn run_with_timeout(mut command: Command, timeout: Duration) -> io::Result<ProcessOutcome> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_child(&mut command);

    let started = Instant::now();
    let mut child = command.spawn()?;
    let mut stdout_thread = child
        .stdout
        .take()
        .map(|pipe| thread::spawn(move || read_stream(pipe)));
    let mut stderr_thread = child
        .stderr
        .take()
        .map(|pipe| thread::spawn(move || read_stream(pipe)));

    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                join_stream(stdout_thread.take());
                join_stream(stderr_thread.take());
                return Err(error);
            }
        }
        if started.elapsed() >= timeout {
            timed_out = true;
            // Best effort: the child may have exited between try_wait and kill;
            // wait() below then returns its real status instead of an error.
            let _ = child.kill();
            break child.wait()?;
        }
        thread::sleep(POLL_INTERVAL);
    };
    // Measured before joining the readers: a shell-shim grandchild that inherited
    // the pipe handles must not inflate the reported latency of the real child.
    let elapsed = started.elapsed();

    Ok(ProcessOutcome {
        status,
        timed_out,
        stdout: join_stream(stdout_thread.take()),
        stderr: join_stream(stderr_thread.take()),
        elapsed,
    })
}

/// Whisper.cpp `whisper-cli` adapter with an explicit ffmpeg pre-transcode step.
///
/// Construction is data-only: no executable runs and no path is probed beyond
/// existence checks at call time. [`Transcriber::available`] reports whether a
/// usable binary and model exist; a missing ffmpeg only matters when the input
/// is not already a 16 kHz mono PCM WAV.
#[derive(Debug, Clone)]
pub struct WhisperCliTranscriber {
    binary: Option<PathBuf>,
    model: Option<PathBuf>,
    language: String,
    timeout: Duration,
    ffmpeg: Ffmpeg,
    ffmpeg_timeout: Duration,
    scratch_root: Option<PathBuf>,
}

/// How the ffmpeg fallback executable is resolved.
#[derive(Debug, Clone)]
enum Ffmpeg {
    /// `INFOWORLD_FFMPEG` first, then `ffmpeg` on PATH.
    Auto,
    /// An explicitly configured executable; a missing file means unavailable.
    Explicit(PathBuf),
    /// Transcoding is deliberately disabled (settings `asr_engine = off` tests).
    Disabled,
}

impl WhisperCliTranscriber {
    /// Build the engine from explicit paths and a language.
    ///
    /// `binary: None` resolves `whisper-cli` from PATH; `model: None` keeps the
    /// engine unavailable until a model is configured. A blank language falls
    /// back to [`DEFAULT_ASR_LANGUAGE`]. ffmpeg resolves from the environment on
    /// use; call [`Self::with_ffmpeg`] or [`Self::without_ffmpeg`] to pin it.
    ///
    /// # Errors
    ///
    /// `validation_error` when a path or the language contains a NUL byte.
    pub fn try_new(binary: Option<&Path>, model: Option<&Path>, language: &str) -> Result<Self> {
        let binary = normalize_path(binary, "binary")?;
        let model = normalize_path(model, "model")?;
        Ok(Self {
            binary,
            model,
            language: normalize_language(language)?,
            timeout: Duration::from_secs(DEFAULT_ASR_TIMEOUT_SECONDS),
            ffmpeg: Ffmpeg::Auto,
            ffmpeg_timeout: Duration::from_secs(DEFAULT_FFMPEG_TIMEOUT_SECONDS),
            scratch_root: None,
        })
    }

    /// Build the engine from the `INFOWORLD_*` environment variables.
    ///
    /// # Errors
    ///
    /// Same validation errors as [`Self::try_new`].
    pub fn from_environment() -> Result<Self> {
        let binary = std::env::var_os(WHISPER_CLI_ENV).map(PathBuf::from);
        let model = std::env::var_os(WHISPER_MODEL_ENV).map(PathBuf::from);
        let language = std::env::var(ASR_LANGUAGE_ENV).unwrap_or_default();
        let mut engine = Self::try_new(binary.as_deref(), model.as_deref(), &language)?;
        if let Some(ffmpeg) = std::env::var_os(FFMPEG_ENV)
            .map(PathBuf::from)
            .filter(|path| !path.as_os_str().is_empty())
        {
            engine = engine.with_ffmpeg(ffmpeg);
        }
        Ok(engine)
    }

    /// Override the transcription timeout (production default: 1800 s).
    ///
    /// # Errors
    ///
    /// `validation_error` when the timeout is zero.
    pub fn with_timeout(mut self, timeout: Duration) -> Result<Self> {
        self.timeout = positive_timeout(timeout, "timeout")?;
        Ok(self)
    }

    /// Override the ffmpeg pre-transcode timeout (production default: 600 s).
    ///
    /// # Errors
    ///
    /// `validation_error` when the timeout is zero.
    pub fn with_ffmpeg_timeout(mut self, timeout: Duration) -> Result<Self> {
        self.ffmpeg_timeout = positive_timeout(timeout, "ffmpeg_timeout")?;
        Ok(self)
    }

    /// Pin the ffmpeg executable used for the pre-transcode step.
    #[must_use]
    pub fn with_ffmpeg(mut self, ffmpeg: impl Into<PathBuf>) -> Self {
        self.ffmpeg = Ffmpeg::Explicit(ffmpeg.into());
        self
    }

    /// Disable the ffmpeg fallback: non-conforming media then fails with
    /// `transcription_unavailable/ffmpeg_missing` instead of transcoding.
    #[must_use]
    pub fn without_ffmpeg(mut self) -> Self {
        self.ffmpeg = Ffmpeg::Disabled;
        self
    }

    /// Pin the directory per-run scratch directories are created under.
    ///
    /// The production settings layer passes `<data>/tmp`; tests pin it inside
    /// `target/` because the system temp directory is not universally writable.
    #[must_use]
    pub fn with_scratch_root(mut self, directory: impl Into<PathBuf>) -> Self {
        self.scratch_root = Some(directory.into());
        self
    }

    /// The explicitly configured binary, if any (`None` means PATH lookup).
    #[must_use]
    pub fn binary(&self) -> Option<&Path> {
        self.binary.as_deref()
    }

    /// The explicitly configured ggml model path, if any.
    #[must_use]
    pub fn model(&self) -> Option<&Path> {
        self.model.as_deref()
    }

    /// The configured language (always non-blank).
    #[must_use]
    pub fn language(&self) -> &str {
        &self.language
    }

    /// The configured transcription timeout.
    #[must_use]
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// The configured ffmpeg pre-transcode timeout.
    #[must_use]
    pub fn ffmpeg_timeout(&self) -> Duration {
        self.ffmpeg_timeout
    }

    /// Actionable installation hint used by the media parser.
    #[must_use]
    pub fn install_hint(&self) -> &'static str {
        WHISPER_CLI_HINT
    }

    /// The executable that will be used for ffmpeg transcoding, if resolvable.
    #[must_use]
    pub fn resolved_ffmpeg(&self) -> Option<PathBuf> {
        match &self.ffmpeg {
            Ffmpeg::Auto => {
                let configured = std::env::var_os(FFMPEG_ENV).map(PathBuf::from);
                match configured.filter(|path| !path.as_os_str().is_empty()) {
                    Some(path) => Some(path).filter(|path| path.is_file()),
                    None => resolve_executable("ffmpeg"),
                }
            }
            Ffmpeg::Explicit(path) => path.is_file().then(|| path.clone()),
            Ffmpeg::Disabled => None,
        }
    }

    /// The scratch root used when no explicit directory was injected.
    fn scratch_root(&self) -> PathBuf {
        self.scratch_root.clone().unwrap_or_else(std::env::temp_dir)
    }

    /// Resolve the whisper-cli binary on every call so a later install is seen.
    fn resolved_binary(&self) -> Option<PathBuf> {
        match &self.binary {
            Some(path) => path.is_file().then(|| path.clone()),
            None => resolve_executable(WHISPER_CLI_NAME),
        }
    }

    /// Resolve the ggml model on every call.
    fn resolved_model(&self) -> Option<PathBuf> {
        self.model.as_ref().filter(|path| path.is_file()).cloned()
    }

    /// Package media bytes into a private scratch directory.
    ///
    /// Returns the directory guard (removed on drop) and the audio path handed to
    /// `-f`; non-conforming media is transcoded first.
    fn prepare_audio(&self, input: &TranscribeInput<'_>) -> Result<(tempfile::TempDir, PathBuf)> {
        let root = self.scratch_root();
        std::fs::create_dir_all(&root).map_err(|_| {
            failed(
                reason::TEMP_DIR_FAILED,
                "cannot prepare the ASR scratch directory",
            )
        })?;
        let workspace = tempfile::Builder::new()
            .prefix("infoworld-asr-")
            .tempdir_in(&root)
            .map_err(|_| {
                failed(
                    reason::TEMP_DIR_FAILED,
                    "cannot create the ASR scratch directory",
                )
            })?;

        if is_whisper_compatible_wav(input.data) {
            let audio = workspace.path().join("input.wav");
            spool(&audio, input.data)?;
            return Ok((workspace, audio));
        }

        let source = workspace
            .path()
            .join(format!("source{}", safe_suffix(input.original_name)));
        spool(&source, input.data)?;
        let converted = workspace.path().join(CONVERTED_FILE_NAME);
        self.transcode(&source, &converted)?;
        Ok((workspace, converted))
    }

    /// Run the explicit ffmpeg pre-transcode and validate its output header.
    fn transcode(&self, source: &Path, converted: &Path) -> Result<()> {
        let Some(ffmpeg) = self.resolved_ffmpeg() else {
            return Err(unavailable(
                reason::FFMPEG_MISSING,
                "audio/video transcription needs ffmpeg to produce 16 kHz mono PCM WAV",
                FFMPEG_HINT,
            ));
        };
        let mut command = Command::new(&ffmpeg);
        command
            .arg("-hide_banner")
            .arg("-loglevel")
            .arg("error")
            .arg("-y")
            .arg("-i")
            .arg(source)
            .arg("-vn")
            .arg("-ac")
            .arg("1")
            .arg("-ar")
            .arg("16000")
            .arg("-c:a")
            .arg("pcm_s16le")
            .arg(converted);
        let outcome = run_with_timeout(command, self.ffmpeg_timeout).map_err(|error| {
            failed(reason::FFMPEG_SPAWN_FAILED, "ffmpeg could not be started")
                .with_detail("stderr", diagnostic_text(&error.to_string()))
        })?;
        if outcome.timed_out {
            return Err(failed(
                reason::FFMPEG_TIMEOUT,
                "ffmpeg did not finish within its transcode timeout",
            )
            .with_detail("timeout_ms", self.ffmpeg_timeout.as_millis() as u64)
            .with_detail("elapsed_ms", outcome.elapsed.as_millis() as u64)
            .with_detail("stderr", stream_diagnostic(&outcome.stderr)));
        }
        if !outcome.status.success() {
            return Err(failed(
                reason::FFMPEG_EXIT_STATUS,
                "ffmpeg could not transcode the media",
            )
            .with_detail("returncode", outcome.status.code().unwrap_or(-1))
            .with_detail("stderr", stream_diagnostic(&outcome.stderr)));
        }
        // Validate the actual output: an ffmpeg build that ignores the filters,
        // or a wrapper that exits 0 without producing a file, must not reach
        // whisper-cli as-is.
        let prefix = match read_prefix(converted, 64 * 1024) {
            Ok(prefix) => prefix,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(failed(
                    reason::FFMPEG_OUTPUT_MISSING,
                    "ffmpeg exited successfully but wrote no converted audio file",
                ));
            }
            Err(_) => {
                return Err(failed(
                    reason::FFMPEG_OUTPUT_UNREADABLE,
                    "cannot read the ffmpeg converted audio file",
                ));
            }
        };
        if !is_whisper_compatible_wav(&prefix) {
            return Err(failed(
                reason::FFMPEG_INVALID_OUTPUT,
                "ffmpeg did not produce 16 kHz mono 16-bit PCM WAV",
            ));
        }
        Ok(())
    }
}

impl Transcriber for WhisperCliTranscriber {
    fn name(&self) -> &str {
        WHISPER_CLI_NAME
    }

    fn available(&self) -> bool {
        self.resolved_binary().is_some() && self.resolved_model().is_some()
    }

    fn transcribe(&self, input: TranscribeInput<'_>) -> Result<String> {
        let Some(binary) = self.resolved_binary() else {
            return Err(unavailable(
                reason::BINARY_MISSING,
                "whisper-cli binary is missing",
                WHISPER_CLI_HINT,
            ));
        };
        let Some(model) = self.resolved_model() else {
            return Err(unavailable(
                reason::MODEL_MISSING,
                "whisper.cpp model is missing",
                WHISPER_CLI_HINT,
            ));
        };

        let (workspace, audio) = self.prepare_audio(&input)?;
        let output_prefix = workspace.path().join(TRANSCRIPT_PREFIX);
        let output = output_prefix.with_extension("txt");

        let arguments = build_arguments(&model, &audio, self.language(), &output_prefix);
        let mut command = Command::new(&binary);
        command.args(&arguments);
        let outcome = run_with_timeout(command, self.timeout).map_err(|error| {
            unavailable(
                reason::SPAWN_FAILED,
                "whisper-cli could not be started",
                WHISPER_CLI_HINT,
            )
            .with_detail("stderr", diagnostic_text(&error.to_string()))
        })?;

        if outcome.timed_out {
            return Err(failed(
                reason::TIMEOUT,
                "whisper-cli did not finish within the transcription timeout",
            )
            .with_detail("timeout_ms", self.timeout.as_millis() as u64)
            .with_detail("elapsed_ms", outcome.elapsed.as_millis() as u64)
            .with_detail("stderr", stream_diagnostic(&outcome.stderr)));
        }
        if !outcome.status.success() {
            return Err(failed(
                reason::EXIT_STATUS,
                "whisper-cli exited with a non-zero status",
            )
            .with_detail("returncode", outcome.status.code().unwrap_or(-1))
            .with_detail("stderr", stream_diagnostic(&outcome.stderr)));
        }

        // Read the file ourselves instead of trusting the exit code: whisper.cpp
        // reports 0 for "nothing recognised" in some builds.
        let bytes = match std::fs::read(&output) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(no_text(
                    reason::OUTPUT_MISSING,
                    "whisper-cli exited successfully but wrote no transcript file",
                ));
            }
            Err(_) => {
                return Err(failed(
                    reason::OUTPUT_UNREADABLE,
                    "cannot read the whisper-cli transcript file",
                ));
            }
        };
        let Some(raw) = decode_transcript(&bytes) else {
            return Err(failed(
                reason::OUTPUT_NOT_UTF8,
                "the whisper-cli transcript file is not valid UTF-8",
            ));
        };
        let text = clean_text(&raw);
        if text.is_empty() {
            return Err(no_text(
                reason::EMPTY_TEXT,
                "whisper-cli returned an empty transcript",
            ));
        }
        Ok(text)
    }
}

/// The argv tail handed to `whisper-cli`, in its documented order.
fn build_arguments(
    model: &Path,
    audio: &Path,
    language: &str,
    output_prefix: &Path,
) -> Vec<OsString> {
    vec![
        OsString::from("-m"),
        model.as_os_str().to_owned(),
        OsString::from("-f"),
        audio.as_os_str().to_owned(),
        OsString::from("-l"),
        OsString::from(language),
        OsString::from("-otxt"),
        OsString::from("-of"),
        output_prefix.as_os_str().to_owned(),
    ]
}

/// Strips a UTF-8 BOM, normalises CRLF, trims every line and drops blank lines.
fn clean_text(raw: &str) -> String {
    raw.trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_owned()
}

/// Strict transcript decoding: UTF-8 only, with an optional leading BOM.
fn decode_transcript(bytes: &[u8]) -> Option<String> {
    let payload = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    std::str::from_utf8(payload).ok().map(str::to_owned)
}

/// Whether `bytes` is exactly the 16 kHz mono 16-bit PCM WAV whisper.cpp wants.
///
/// The header is parsed instead of trusting the extension: a 44.1 kHz WAV or a
/// float/compressed WAV still needs the ffmpeg pre-transcode step.
fn is_whisper_compatible_wav(bytes: &[u8]) -> bool {
    let Some(format) = parse_wav_format(bytes) else {
        return false;
    };
    format.has_data
        && format.pcm
        && format.channels == 1
        && format.sample_rate == 16_000
        && format.bits_per_sample == 16
        && format.block_align == 2
        && format.byte_rate == 32_000
}

/// The subset of a WAV `fmt ` chunk the adapter cares about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WavFormat {
    pcm: bool,
    channels: u16,
    sample_rate: u32,
    byte_rate: u32,
    block_align: u16,
    bits_per_sample: u16,
    has_data: bool,
}

/// Parses a RIFF/WAVE header prefix, tolerating unknown chunks and padding.
fn parse_wav_format(bytes: &[u8]) -> Option<WavFormat> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut format: Option<WavFormat> = None;
    let mut has_data = false;
    let mut offset = 12_usize;
    while offset + 8 <= bytes.len() {
        let chunk_id = &bytes[offset..offset + 4];
        let chunk_size =
            u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().ok()?) as usize;
        let payload = offset + 8;
        if chunk_id == b"fmt " && chunk_size >= 16 && payload + 16 <= bytes.len() {
            let format_tag = u16::from_le_bytes(bytes[payload..payload + 2].try_into().ok()?);
            let channels = u16::from_le_bytes(bytes[payload + 2..payload + 4].try_into().ok()?);
            let sample_rate = u32::from_le_bytes(bytes[payload + 4..payload + 8].try_into().ok()?);
            let byte_rate = u32::from_le_bytes(bytes[payload + 8..payload + 12].try_into().ok()?);
            let block_align =
                u16::from_le_bytes(bytes[payload + 12..payload + 14].try_into().ok()?);
            let bits_per_sample =
                u16::from_le_bytes(bytes[payload + 14..payload + 16].try_into().ok()?);
            // 0xFFFE is WAVE_FORMAT_EXTENSIBLE; its first sub-format word is the
            // real format tag. Only PCM (1) is accepted either way.
            let pcm = match format_tag {
                1 => true,
                0xFFFE if chunk_size >= 40 && payload + 26 <= bytes.len() => {
                    u16::from_le_bytes(bytes[payload + 24..payload + 26].try_into().ok()?) == 1
                }
                _ => false,
            };
            format = Some(WavFormat {
                pcm,
                channels,
                sample_rate,
                byte_rate,
                block_align,
                bits_per_sample,
                has_data: false,
            });
        } else if chunk_id == b"data" {
            has_data = true;
        }
        // Chunks are word aligned: an odd payload is followed by one pad byte.
        let padded = chunk_size.checked_add(chunk_size & 1)?;
        offset = payload.checked_add(padded)?;
    }
    format.map(|mut format| {
        format.has_data = has_data;
        format
    })
}

/// Extensions handed to the source spool file; argv is never a shell string.
fn safe_suffix(original_name: &str) -> String {
    let name = original_name
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(original_name);
    let Some(dot) = name.rfind('.') else {
        return ".bin".to_owned();
    };
    let extension = &name[dot + 1..];
    if !extension.is_empty()
        && extension.len() <= 16
        && extension
            .chars()
            .all(|character| character.is_ascii_alphanumeric())
    {
        format!(".{}", extension.to_ascii_lowercase())
    } else {
        ".bin".to_owned()
    }
}

fn spool(path: &Path, data: &[u8]) -> Result<()> {
    std::fs::write(path, data).map_err(|_| {
        failed(
            reason::INPUT_WRITE_FAILED,
            "cannot spool the captured media into the scratch directory",
        )
    })
}

/// Read a bounded file prefix so validating a huge converted WAV stays cheap.
fn read_prefix(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let file = std::fs::File::open(path)?;
    let mut prefix = Vec::new();
    file.take(limit).read_to_end(&mut prefix)?;
    Ok(prefix)
}

/// Resolve a configured executable without invoking a shell.
fn resolve_executable(name: &str) -> Option<PathBuf> {
    let path = Path::new(name);
    if path.is_absolute() || name.contains('/') || name.contains('\\') {
        return path.is_file().then(|| path.to_path_buf());
    }
    let paths = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&paths) {
        let candidate = directory.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            let executable = directory.join(format!("{name}.exe"));
            if executable.is_file() {
                return Some(executable);
            }
        }
    }
    None
}

fn normalize_path(path: Option<&Path>, field: &str) -> Result<Option<PathBuf>> {
    let Some(path) = path.filter(|path| !path.as_os_str().is_empty()) else {
        return Ok(None);
    };
    if path.to_string_lossy().contains('\0') {
        return Err(IwError::validation(
            field,
            format!("{field} path must not contain NUL"),
        ));
    }
    Ok(Some(path.to_path_buf()))
}

fn normalize_language(language: &str) -> Result<String> {
    let language = language.trim();
    if language.contains('\0') {
        return Err(IwError::validation(
            "language",
            "ASR language must not contain NUL",
        ));
    }
    if language.is_empty() {
        Ok(DEFAULT_ASR_LANGUAGE.to_owned())
    } else {
        Ok(language.to_owned())
    }
}

fn positive_timeout(timeout: Duration, field: &str) -> Result<Duration> {
    if timeout.is_zero() {
        return Err(IwError::validation(
            field,
            format!("{field} must be greater than zero"),
        ));
    }
    Ok(timeout)
}

fn unavailable(failure: &'static str, message: &str, hint: &'static str) -> IwError {
    IwError::new(ErrorCode::TranscriptionUnavailable, message)
        .with_detail("engine", WHISPER_CLI_NAME)
        .with_detail("reason", failure)
        .with_detail("hint", hint)
}

fn failed(failure: &'static str, message: &str) -> IwError {
    IwError::new(ErrorCode::AsrFailed, message)
        .with_detail("engine", WHISPER_CLI_NAME)
        .with_detail("reason", failure)
}

fn no_text(failure: &'static str, message: &str) -> IwError {
    IwError::new(ErrorCode::AsrNoText, message)
        .with_detail("engine", WHISPER_CLI_NAME)
        .with_detail("reason", failure)
}

/// Render an external stream excerpt for an error detail, redacted and bounded.
fn stream_diagnostic(stream: &CapturedStream) -> String {
    diagnostic_text(&stream.excerpt)
}

fn diagnostic_text(value: &str) -> String {
    redact_sensitive(value, ASR_DIAGNOSTIC_MAX_CHARS)
}

/// Drain one pipe to EOF while keeping a bounded, lossy excerpt.
fn read_stream<R: Read>(mut pipe: R) -> CapturedStream {
    let mut buffer = [0_u8; 4096];
    let mut captured = CapturedStream::default();
    loop {
        match pipe.read(&mut buffer) {
            Ok(0) => break,
            Ok(written) => {
                captured.total_bytes += written;
                if captured.truncated {
                    // Keep draining: a full pipe would block the child.
                    continue;
                }
                captured
                    .excerpt
                    .push_str(&String::from_utf8_lossy(&buffer[..written]));
                if captured.excerpt.len() > STREAM_EXCERPT_BYTES {
                    truncate_at_char_boundary(&mut captured.excerpt, STREAM_EXCERPT_BYTES);
                    captured.truncated = true;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    captured
}

fn truncate_at_char_boundary(text: &mut String, limit: usize) {
    if text.len() <= limit {
        return;
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
}

fn join_stream(handle: Option<JoinHandle<CapturedStream>>) -> CapturedStream {
    handle.map_or_else(CapturedStream::default, |handle| {
        handle.join().unwrap_or_default()
    })
}

#[cfg(windows)]
fn configure_child(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn configure_child(_command: &mut Command) {}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a minimal RIFF/WAVE header with the given format fields.
    fn wav(tag: u16, channels: u16, sample_rate: u32, bits: u16, include_data: bool) -> Vec<u8> {
        let block_align = channels * bits / 8;
        let byte_rate = sample_rate * u32::from(block_align);
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&0_u32.to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16_u32.to_le_bytes());
        bytes.extend_from_slice(&tag.to_le_bytes());
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&byte_rate.to_le_bytes());
        bytes.extend_from_slice(&block_align.to_le_bytes());
        bytes.extend_from_slice(&bits.to_le_bytes());
        if include_data {
            bytes.extend_from_slice(b"data");
            bytes.extend_from_slice(&4_u32.to_le_bytes());
            bytes.extend_from_slice(&[0, 0, 0, 0]);
        }
        bytes
    }

    #[test]
    fn wav_detection_accepts_only_16k_mono_sixteen_bit_pcm() {
        assert!(is_whisper_compatible_wav(&wav(1, 1, 16_000, 16, true)));
        // Wrong sample rate, channels, bit depth, format or missing data needs
        // the explicit ffmpeg pre-transcode step.
        assert!(!is_whisper_compatible_wav(&wav(1, 1, 44_100, 16, true)));
        assert!(!is_whisper_compatible_wav(&wav(1, 2, 16_000, 16, true)));
        assert!(!is_whisper_compatible_wav(&wav(1, 1, 16_000, 8, true)));
        assert!(!is_whisper_compatible_wav(&wav(3, 1, 16_000, 32, true)));
        assert!(!is_whisper_compatible_wav(&wav(1, 1, 16_000, 16, false)));
    }

    #[test]
    fn wav_detection_rejects_non_wav_and_truncated_headers() {
        assert!(!is_whisper_compatible_wav(b""));
        assert!(!is_whisper_compatible_wav(b"ID3\x03\x00\x00\x00something"));
        assert!(!is_whisper_compatible_wav(b"RIFF\x04\x00\x00\x00WAVE"));
        let mut valid = wav(1, 1, 16_000, 16, true);
        valid.truncate(30);
        assert!(!is_whisper_compatible_wav(&valid));
    }

    #[test]
    fn wav_detection_accepts_extensible_pcm_and_tolerates_unknown_chunks() {
        // WAVE_FORMAT_EXTENSIBLE with a PCM sub-format: 40-byte fmt chunk.
        let mut extensible = Vec::new();
        extensible.extend_from_slice(b"RIFF");
        extensible.extend_from_slice(&0_u32.to_le_bytes());
        extensible.extend_from_slice(b"WAVE");
        extensible.extend_from_slice(b"LIST");
        extensible.extend_from_slice(&3_u32.to_le_bytes());
        extensible.extend_from_slice(&[1, 2, 3, 9]);
        extensible.extend_from_slice(b"fmt ");
        extensible.extend_from_slice(&40_u32.to_le_bytes());
        extensible.extend_from_slice(&0xFFFE_u16.to_le_bytes());
        extensible.extend_from_slice(&1_u16.to_le_bytes());
        extensible.extend_from_slice(&16_000_u32.to_le_bytes());
        extensible.extend_from_slice(&32_000_u32.to_le_bytes());
        extensible.extend_from_slice(&2_u16.to_le_bytes());
        extensible.extend_from_slice(&16_u16.to_le_bytes());
        extensible.extend_from_slice(&22_u16.to_le_bytes());
        extensible.extend_from_slice(&16_u16.to_le_bytes());
        extensible.extend_from_slice(&[0_u8; 4]);
        extensible.extend_from_slice(&1_u16.to_le_bytes());
        extensible.extend_from_slice(&[0_u8; 14]);
        extensible.extend_from_slice(b"data");
        extensible.extend_from_slice(&2_u32.to_le_bytes());
        extensible.extend_from_slice(&[0, 0]);
        assert!(is_whisper_compatible_wav(&extensible));
    }

    #[test]
    fn transcript_cleanup_matches_the_documented_shape() {
        assert_eq!(clean_text("  你好  \r\n\r\n  世界 \r\n"), "你好\n世界");
        assert_eq!(clean_text("\u{feff}带 BOM 的一行\n"), "带 BOM 的一行");
        assert_eq!(clean_text(" \r\n\t\r\n "), "");
        assert_eq!(clean_text("first\r\nsecond"), "first\nsecond");
    }

    #[test]
    fn transcript_decoding_is_strict_utf8_with_optional_bom() {
        assert_eq!(
            decode_transcript("中文".as_bytes()).as_deref(),
            Some("中文")
        );
        assert_eq!(
            decode_transcript(b"\xef\xbb\xbf\xe4\xb8\xad").as_deref(),
            Some("中")
        );
        // GBK bytes must fail loudly instead of being stored as mojibake.
        assert_eq!(decode_transcript(&[0xB2, 0xE2, 0xCA, 0xD4]), None);
    }

    #[test]
    fn arguments_keep_the_documented_shape() {
        let arguments = build_arguments(
            Path::new(r"D:\models\ggml-small.bin"),
            Path::new(r"C:\scratch\input.wav"),
            "zh",
            Path::new(r"C:\scratch\transcript"),
        );
        assert_eq!(
            arguments,
            vec![
                OsString::from("-m"),
                OsString::from(r"D:\models\ggml-small.bin"),
                OsString::from("-f"),
                OsString::from(r"C:\scratch\input.wav"),
                OsString::from("-l"),
                OsString::from("zh"),
                OsString::from("-otxt"),
                OsString::from("-of"),
                OsString::from(r"C:\scratch\transcript"),
            ]
        );
    }

    #[test]
    fn defaults_and_validation_match_the_python_adapter() {
        let engine = WhisperCliTranscriber::try_new(None, None, "  ").expect("valid engine");
        assert_eq!(engine.language(), DEFAULT_ASR_LANGUAGE);
        assert_eq!(
            engine.timeout(),
            Duration::from_secs(DEFAULT_ASR_TIMEOUT_SECONDS)
        );
        assert_eq!(
            engine.ffmpeg_timeout(),
            Duration::from_secs(DEFAULT_FFMPEG_TIMEOUT_SECONDS)
        );
        assert!(!engine.available());
        assert!(
            WhisperCliTranscriber::try_new(None, None, "zh\0")
                .expect_err("NUL language")
                .code()
                == ErrorCode::ValidationError
        );
        let base = WhisperCliTranscriber::try_new(None, None, "zh").expect("valid engine");
        assert!(base.clone().with_timeout(Duration::ZERO).is_err());
        assert!(base.with_ffmpeg_timeout(Duration::ZERO).is_err());
    }

    #[test]
    fn missing_binary_and_model_are_transcription_unavailable() {
        let engine = WhisperCliTranscriber::try_new(
            Some(Path::new(r"C:\definitely\missing\whisper-cli.exe")),
            Some(Path::new(r"C:\definitely\missing\ggml.bin")),
            "zh",
        )
        .expect("valid engine");
        assert!(!engine.available());
        let input = TranscribeInput {
            data: b"audio",
            mime_type: "audio/mpeg",
            original_name: "voice.mp3",
        };

        let error = engine.transcribe(input).expect_err("missing binary");
        assert_eq!(error.code(), ErrorCode::TranscriptionUnavailable);
        assert_eq!(error.details()["reason"], reason::BINARY_MISSING);
        assert!(error.details()["hint"]
            .as_str()
            .is_some_and(|hint| !hint.is_empty()));
        assert!(!error.to_string().contains("definitely"));
    }

    #[test]
    fn suffix_for_the_spool_file_is_sanitised() {
        assert_eq!(safe_suffix("voice.MP3"), ".mp3");
        assert_eq!(safe_suffix(r"C:\private\audio.wav"), ".wav");
        assert_eq!(safe_suffix("no-extension"), ".bin");
        assert_eq!(safe_suffix("weird.中文"), ".bin");
        assert_eq!(safe_suffix("weird.a b"), ".bin");
        assert_eq!(safe_suffix(""), ".bin");
    }

    #[test]
    fn truncated_streams_are_bounded_on_char_boundaries() {
        let mut text = "中".repeat(400);
        truncate_at_char_boundary(&mut text, STREAM_EXCERPT_BYTES);
        assert!(text.len() <= STREAM_EXCERPT_BYTES);
        assert!(text.chars().all(|character| character == '中'));
    }
}
