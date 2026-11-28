//! Contract tests for the `whisper-cli` sidecar adapter (M0.5 S4).
//!
//! `whisper-cli` is not installed on this machine and the ggml weights are far
//! too large to fetch during a spike, so every must-pass test drives a
//! **batch-file stub** through the real `std::process::Command` path. That covers
//! everything the adapter owns: argv construction, argument forwarding (including
//! paths with spaces and CJK characters), stdout/stderr draining and truncation,
//! the timeout/kill/reap path, and the transcript-file read-back. What a stub
//! cannot cover is model inference; that is the conditional test at the bottom.
//!
//! Stub protocol (generated per test, never committed):
//!
//! * the test seeds `payload.txt` next to the script; the stub copies it to
//!   `<the -of value>.txt`, exactly like `whisper-cli -otxt`;
//! * the stub appends every argv item to `argv.txt` next to itself, so the test
//!   can assert what the child really received (argument forwarding and quoting);
//! * `started.txt` / `finished.txt` bracket the slow stub's sleep, so "did the
//!   timeout really kill it?" stays observable after the child is gone.
//!
//! Three details found while building this, which is why the stub looks the way
//! it does:
//!
//! * the payload, argv and marker paths are **baked into the script** as
//!   absolute paths instead of using `%~dp0`. With `cmd.exe /c` launching the
//!   script, `%~dp0` resolved to the empty string at least once (the report
//!   landed in the process working directory), so the stub read a relative
//!   `payload.txt` that was not there and the adapter saw no transcript;
//! * the script is normalised to CRLF (defensive): `cmd.exe` locates `goto`
//!   labels by byte offset, so one line-ending convention is the sane default
//!   even though a deliberately mixed script still parsed in a side experiment;
//! * everything inside the `.cmd` is ASCII on purpose: `cmd.exe` parses batch
//!   files in the console code page (GBK here), so a Chinese literal in the
//!   script would become GBK bytes and corrupt the transcript. The Chinese
//!   payload is written by the Rust test as UTF-8 and copied byte-for-byte
//!   (`copy /b`), which is also how the real engine delivers Chinese text.

#![cfg(windows)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use s4_whisper_cli::{
    reason, run_with_timeout, transcribe, AsrError, AsrRequest, ProcessDiagnostics, Transcript,
    ASR_FAILED, ASR_NO_TEXT, EXCERPT_LIMIT, TRANSCRIPTION_UNAVAILABLE,
};

/// Batch skeleton. `${...}` placeholders are replaced with absolute paths, so no
/// path ever depends on how `cmd.exe` was invoked (see the module docs).
///
/// `shift`-based parsing: the adapter always passes exactly
/// `-m <model> -f <audio> -l <lang> -otxt -of <prefix>`, so nine arguments; the
/// stub records all of them and takes the token after `-of` as the output base.
const SCRIPT_TEMPLATE: &str = r#"@echo off
setlocal enableextensions enabledelayedexpansion
set "PAYLOAD=${PAYLOAD}"
set "ARGV=${ARGV}"
set "DIR=${DIR}"
set "OUT="
set "PREV="
:argv_loop
if "%~1"=="" goto argv_done
>>"%ARGV%" echo(%~1
if /i "%~1"=="-of" (
  set "PREV=-of"
) else (
  if /i "!PREV!"=="-of" set "OUT=%~1"
  set "PREV="
)
shift
goto argv_loop
:argv_done
if not defined OUT (
  >&2 echo stub: missing -of
  exit /b 3
)
${BODY}
exit /b 0
"#;

/// Copies `payload.txt` to the `-of` target, like `-otxt` does.
const COPY_BODY: &str = "copy /b /y \"%PAYLOAD%\" \"%OUT%.txt\" >nul\n>&2 echo stub: transcribed\n";

fn sandbox() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("s4-asr-")
        .tempdir_in(scratch_root())
        .expect("create sandbox")
}

/// Directory the OS temp dir cannot be used from: this repo's Windows sandbox
/// denies directory creation outside the workspace (`%TEMP%` and `Documents`
/// both returned ACCESS_DENIED), so both the stub sandbox and the adapter's
/// scratch root are pinned under `target/`. On an unrestricted machine the
/// adapter's default (`%TEMP%`) is what production will use.
fn scratch_root() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("test-scratch");
    fs::create_dir_all(&root).expect("create test scratch root");
    // Every test pins the same root; the first writer wins and later calls are
    // ignored, so the return value is deliberately not asserted.
    let _ = s4_whisper_cli::set_scratch_root(&root);
    root
}

fn write(path: &Path, bytes: impl AsRef<[u8]>) -> PathBuf {
    fs::write(path, bytes).expect("write fixture");
    path.to_path_buf()
}

/// Renders and writes `name.cmd` for `dir` (CRLF-normalised, ASCII only).
fn stub_with_args(dir: &Path, name: &str, body: &str) -> PathBuf {
    let script = SCRIPT_TEMPLATE
        .replace("${PAYLOAD}", &dir.join("payload.txt").display().to_string())
        .replace("${ARGV}", &dir.join("argv.txt").display().to_string())
        .replace("${DIR}", &dir.display().to_string())
        .replace("${BODY}", body);
    let script = script.replace("\r\n", "\n").replace('\n', "\r\n");
    assert!(
        script.is_ascii(),
        "stub scripts must stay ASCII (console code page)"
    );
    write(&dir.join(format!("{name}.cmd")), script.as_bytes())
}

/// Writes `name.cmd` without the argv prologue (used for raw process tests).
fn stub(dir: &Path, name: &str, body: &str) -> PathBuf {
    let script = format!("@echo off\r\nsetlocal enableextensions\r\n{}", body);
    write(&dir.join(format!("{name}.cmd")), script.as_bytes())
}

/// Builds a request against `stub` with the audio/model files the preflight
/// insists on. The stub never reads them; their contents are irrelevant.
fn inputs(dir: &Path, stub: &Path) -> AsrRequest {
    let audio = write(&dir.join("audio.wav"), b"RIFF-not-really-a-wav");
    let model = write(&dir.join("ggml-tiny.bin"), b"");
    let mut request = AsrRequest::new(stub.to_path_buf(), model, audio);
    request.timeout = Duration::from_secs(30);
    request
}

fn run_with_body(dir: &Path, body: &str) -> Result<Transcript, AsrError> {
    let stub = stub_with_args(dir, "stub", body);
    transcribe(&inputs(dir, &stub))
}

/// Runs the shared copy stub with `sentence` as the transcript it produces.
fn run_copy_stub(dir: &Path, sentence: &[u8]) -> Result<Transcript, AsrError> {
    write(&dir.join("payload.txt"), sentence);
    run_with_body(dir, COPY_BODY)
}

/// The diagnostics of a failure that did spawn a child.
fn diagnostics(error: &AsrError) -> &ProcessDiagnostics {
    error
        .diagnostics()
        .expect("the child process should have been started")
}

#[test]
fn reads_back_the_utf8_transcript() {
    let dir = sandbox();
    let sentence = "这是已知的中文测试句子。\n第二行用于验证多行合并。";
    let transcript =
        run_copy_stub(dir.path(), sentence.as_bytes()).expect("stub should transcribe");

    assert_eq!(transcript.text, sentence);
    assert_eq!(transcript.argv.len(), 9);
    assert_eq!(transcript.output_path.extension().unwrap(), "txt");
    assert!(transcript.stderr.excerpt.contains("stub: transcribed"));
    assert!(!transcript.stderr.truncated);
    assert!(transcript.stdout.excerpt.is_empty());
    assert!(transcript.elapsed > Duration::ZERO);
}

#[test]
fn forwards_exactly_the_documented_arguments() {
    let dir = sandbox();
    write(&dir.path().join("payload.txt"), "参数测试。".as_bytes());
    let stub = stub_with_args(dir.path(), "stub", COPY_BODY);
    let request = inputs(dir.path(), &stub);
    let model = request.model.to_string_lossy().into_owned();
    let audio = request.audio.to_string_lossy().into_owned();

    let transcript = transcribe(&request).expect("stub should transcribe");

    let recorded = fs::read_to_string(dir.path().join("argv.txt")).expect("argv report");
    let recorded: Vec<&str> = recorded.lines().collect();
    assert_eq!(recorded.len(), 9, "recorded argv: {recorded:?}");
    assert_eq!(recorded[0], "-m");
    assert_eq!(recorded[1], model);
    assert_eq!(recorded[2], "-f");
    assert_eq!(recorded[3], audio);
    assert_eq!(recorded[4], "-l");
    assert_eq!(recorded[5], "zh");
    assert_eq!(recorded[6], "-otxt");
    assert_eq!(recorded[7], "-of");
    assert_eq!(
        Path::new(recorded[8]).file_name().unwrap(),
        "transcript",
        "the -of prefix must point at a file named `transcript`"
    );
    // The adapter's own view of argv must not drift from what the child saw,
    // and the file it read must be exactly `<prefix>.txt`.
    assert_eq!(transcript.argv, recorded);
    assert_eq!(
        transcript.output_path,
        Path::new(recorded[8]).with_extension("txt")
    );
    assert_eq!(transcript.text, "参数测试。");
}

#[test]
fn exit_code_three_maps_to_asr_failed() {
    let dir = sandbox();
    let noise = "E".repeat(2000);
    let stub = stub_with_args(
        dir.path(),
        "stub",
        &format!(">&2 echo stub: model load failed {noise}\nexit /b 3\n"),
    );
    let error = transcribe(&inputs(dir.path(), &stub)).expect_err("exit code 3 must fail");

    assert_eq!(error.code, ASR_FAILED);
    assert_eq!(error.reason, reason::EXIT_STATUS);
    assert!(error.detail.contains('3'), "detail: {}", error.detail);
    let process = diagnostics(&error);
    assert!(process.stderr.excerpt.contains("model load failed"));
    assert!(
        process.stderr.excerpt.len() <= EXCERPT_LIMIT,
        "stderr excerpt must stay bounded, got {}",
        process.stderr.excerpt.len()
    );
    assert!(process.stderr.truncated);
    assert!(process.stderr.total_bytes > EXCERPT_LIMIT);
    // The message must not carry the child's whole output.
    assert!(error.detail.len() < 200, "detail: {}", error.detail);
    assert!(!error.detail.contains(&noise[..100]));
    assert!(process.elapsed > Duration::ZERO);
    assert!(!process.stdout.truncated);
}

#[test]
fn missing_transcript_file_maps_to_asr_no_text() {
    let dir = sandbox();
    let error = run_with_body(dir.path(), "exit /b 0\n").expect_err("no output file must fail");

    assert_eq!(error.code, ASR_NO_TEXT);
    assert_eq!(error.reason, reason::OUTPUT_MISSING);
    assert!(
        error.detail.contains("transcript.txt"),
        "detail: {}",
        error.detail
    );
}

#[test]
fn empty_transcript_maps_to_asr_no_text() {
    let dir = sandbox();
    let error = run_with_body(dir.path(), "type nul > \"%OUT%.txt\"\nexit /b 0\n")
        .expect_err("blank transcript must fail");

    assert_eq!(error.code, ASR_NO_TEXT);
    assert_eq!(error.reason, reason::EMPTY_TEXT);
}

#[test]
fn whitespace_only_transcript_maps_to_asr_no_text() {
    let dir = sandbox();
    let error = run_copy_stub(dir.path(), "\r\n   \r\n\t\r\n".as_bytes())
        .expect_err("whitespace-only transcript must fail");

    assert_eq!(error.code, ASR_NO_TEXT);
    assert_eq!(error.reason, reason::EMPTY_TEXT);
}

#[test]
fn missing_binary_maps_to_transcription_unavailable() {
    let dir = sandbox();
    let mut request = inputs(dir.path(), &dir.path().join("nope.cmd"));
    request.binary = dir.path().join("no-such-whisper-cli.exe");

    let error = transcribe(&request).expect_err("missing binary must fail");

    assert_eq!(error.code, TRANSCRIPTION_UNAVAILABLE);
    assert_eq!(error.reason, reason::BINARY_MISSING);
    assert!(
        error.process.is_none(),
        "nothing may be spawned without a binary"
    );
}

#[test]
fn missing_model_maps_to_transcription_unavailable() {
    let dir = sandbox();
    let stub = stub_with_args(dir.path(), "stub", COPY_BODY);
    let mut request = inputs(dir.path(), &stub);
    request.model = dir.path().join("no-such-ggml-model.bin");

    let error = transcribe(&request).expect_err("missing model must fail");

    assert_eq!(error.code, TRANSCRIPTION_UNAVAILABLE);
    assert_eq!(error.reason, reason::MODEL_MISSING);
    assert!(
        error.process.is_none(),
        "nothing may be spawned without a model"
    );
}

#[test]
fn missing_audio_maps_to_asr_failed() {
    let dir = sandbox();
    let stub = stub_with_args(dir.path(), "stub", COPY_BODY);
    let mut request = inputs(dir.path(), &stub);
    request.audio = dir.path().join("no-such-audio.wav");

    let error = transcribe(&request).expect_err("missing audio must fail");

    assert_eq!(error.code, ASR_FAILED);
    assert_eq!(error.reason, reason::AUDIO_MISSING);
}

#[test]
fn timeout_kills_the_child_and_reports_asr_failed() {
    let dir = sandbox();
    write(
        &dir.path().join("payload.txt"),
        "不该出现的文本。".as_bytes(),
    );
    let body = ">\"%DIR%\\started.txt\" echo started\n\
                ping -n 6 127.0.0.1 >nul 2>&1\n\
                >\"%DIR%\\finished.txt\" echo finished\n\
                copy /b /y \"%PAYLOAD%\" \"%OUT%.txt\" >nul\n";
    let stub = stub_with_args(dir.path(), "stub_slow", body);
    let mut request = inputs(dir.path(), &stub);
    request.timeout = Duration::from_millis(300);

    let started = Instant::now();
    let error = transcribe(&request).expect_err("must time out");
    let handled = started.elapsed();

    assert_eq!(error.code, ASR_FAILED);
    assert_eq!(error.reason, reason::TIMEOUT);
    assert!(
        error.detail.contains("killed and reaped"),
        "detail: {}",
        error.detail
    );
    // `elapsed` is measured at the child's exit, so it proves the kill landed
    // ~300 ms in rather than after the stub's 5 s sleep.
    let process = diagnostics(&error);
    assert!(
        process.elapsed < Duration::from_secs(2),
        "adapter waited {:?} despite a 300 ms budget",
        process.elapsed
    );
    assert!(process.timed_out);
    // The stub proves it started; the missing finish marker proves the kill
    // landed before the copy step ran.
    assert!(dir.path().join("started.txt").exists());
    assert!(
        !dir.path().join("finished.txt").exists(),
        "the child completed despite the timeout"
    );
    assert!(process.stdout.excerpt.is_empty());
    // A grandchild (`ping`) inherits the pipe handles, so the reader threads may
    // outlive the killed `cmd.exe` by up to the sleep length; the call must still
    // return well before the 30 s request budget.
    assert!(handled < Duration::from_secs(15), "handled in {handled:?}");
}

#[test]
fn run_with_timeout_kills_and_reaps() {
    let dir = sandbox();
    let stub = stub(
        dir.path(),
        "stub_sleep",
        "ping -n 6 127.0.0.1 >nul 2>&1\r\nexit /b 0\r\n",
    );
    let outcome =
        run_with_timeout(Command::new(&stub), Duration::from_millis(300)).expect("spawn the stub");

    assert!(outcome.timed_out);
    // A real status can only exist because `wait()` reaped the killed child.
    assert!(
        !outcome.status.success(),
        "killed child must not report success"
    );
    assert!(
        outcome.elapsed < Duration::from_secs(2),
        "kill took {:?}",
        outcome.elapsed
    );
}

#[test]
fn chatty_child_does_not_deadlock_the_pipes() {
    let dir = sandbox();
    let line = "0123456789".repeat(10);
    write(&dir.path().join("payload.txt"), line.as_bytes());
    let body = format!(
        "{COPY_BODY}\
         for /l %%i in (1,1,1000) do @echo {line}\n\
         for /l %%i in (1,1,1000) do @echo {line} >&2\n"
    );
    let stub = stub_with_args(dir.path(), "stub_chatty", &body);
    let request = inputs(dir.path(), &stub);

    let transcript = transcribe(&request).expect("a chatty child must still finish");

    // >64 KiB on each stream: reading only after wait() would have deadlocked.
    assert!(transcript.stdout.total_bytes > 64 * 1024);
    assert!(transcript.stderr.total_bytes > 64 * 1024);
    assert!(transcript.stdout.truncated && transcript.stderr.truncated);
    assert!(transcript.stdout.excerpt.len() <= EXCERPT_LIMIT);
    assert!(transcript.stderr.excerpt.len() <= EXCERPT_LIMIT);
    assert_eq!(transcript.text, line);
}

#[test]
fn supports_paths_with_spaces_and_cjk_characters() {
    let dir = sandbox();
    let nested = dir.path().join("含 空格 的 目录");
    fs::create_dir_all(&nested).expect("create nested dir");
    write(&dir.path().join("payload.txt"), "路径测试通过。".as_bytes());
    let stub = stub_with_args(dir.path(), "stub", COPY_BODY);
    let audio = write(&nested.join("音频 样张.wav"), b"RIFF");
    let model = write(&nested.join("模型 档位.bin"), b"");
    let mut request = AsrRequest::new(stub, model, audio);
    request.timeout = Duration::from_secs(30);

    let transcript = transcribe(&request).expect("paths with spaces and CJK must work");

    assert_eq!(transcript.text, "路径测试通过。");
    assert!(transcript.argv[1].contains("模型 档位.bin"));
    assert!(transcript.argv[3].contains("音频 样张.wav"));
    assert!(dir.path().join("argv.txt").exists());
}

#[test]
fn gbk_transcript_fails_loudly_instead_of_storing_mojibake() {
    let dir = sandbox();
    // "测试" in GBK: what a console-code-page-bound build would write. It is not
    // valid UTF-8, and mojibake in an item body is worse than a clean failure.
    let error = run_copy_stub(dir.path(), &[0xB2_u8, 0xE2, 0xCA, 0xD4])
        .expect_err("non-UTF-8 transcript must fail");

    assert_eq!(error.code, ASR_FAILED);
    assert_eq!(error.reason, reason::OUTPUT_NOT_UTF8);
}

/// Real end-to-end transcription, run only when the engine and the weights are
/// both present. This test is *not* `#[ignore]`: it is visible in the normal
/// `cargo test` run, either as a pass or as an explicit skip message.
///
///   $env:IW_WHISPER_CLI   = "E:\tools\whisper.cpp\whisper-cli.exe"
///   $env:IW_WHISPER_MODEL = "E:\models\ggml-small.bin"
///   cargo test real_transcription -- --nocapture
#[test]
fn real_transcription_when_configured() {
    let binary = std::env::var_os("IW_WHISPER_CLI").map(PathBuf::from);
    let model = std::env::var_os("IW_WHISPER_MODEL").map(PathBuf::from);

    let (Some(binary), Some(model)) = (binary, model) else {
        eprintln!(
            "S4 real transcription: 未验证（环境缺 whisper-cli.exe 与 ggml 模型）。\
             设置 IW_WHISPER_CLI 与 IW_WHISPER_MODEL 指向真实文件后复跑：\
             cargo test real_transcription -- --nocapture"
        );
        return;
    };
    if !binary.is_file() || !model.is_file() {
        eprintln!(
            "S4 real transcription: 未验证（IW_WHISPER_CLI={} / IW_WHISPER_MODEL={} 不是文件）",
            binary.display(),
            model.display()
        );
        return;
    }

    let audio = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/speech_zh.wav");
    assert!(
        audio.is_file(),
        "fixture missing: run fixtures/make_speech.ps1 (see README)"
    );
    let mut request = AsrRequest::new(binary, model, audio);
    request.timeout = Duration::from_secs(600);

    let transcript = transcribe(&request).expect("real whisper-cli transcription failed");

    assert!(
        !transcript.text.trim().is_empty(),
        "real engine returned blank text"
    );
    eprintln!(
        "S4 real transcription: 已验证，{} 个字符（{:?}）：{}",
        transcript.text.chars().count(),
        transcript.elapsed,
        transcript.text
    );
}
