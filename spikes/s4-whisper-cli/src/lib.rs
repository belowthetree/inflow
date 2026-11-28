//! Contract layer for the whisper.cpp `whisper-cli` sidecar (M0.5 spike S4).
//!
//! The question this module answers: can InfoWorld drive `whisper-cli` as a
//! child process behind a *stable* error contract, without an async runtime and
//! without a Python shim? Everything the adapter owns is exercised here; model
//! inference quality is the one thing a spike cannot check on this machine (see
//! `tests/contract.rs` and `README.md`).
//!
//! Deliberate choices, kept 1:1 with `src/infoworld/parsing/asr.py`:
//!
//! * `std::process::Child` + `try_wait` polling + `kill`; no tokio, because the
//!   core is synchronous and a transcription is a blocking job step anyway.
//! * stdout/stderr are drained on their own threads. Reading them only after
//!   `wait()` deadlocks as soon as the engine writes more than one pipe buffer
//!   (64 KiB) of warnings — and whisper.cpp is chatty on a bad model.
//! * Only a truncated excerpt (≤ [`EXCERPT_LIMIT`] bytes) of either stream is
//!   kept, as [`ProcessDiagnostics`] inside [`AsrError::process`] — never
//!   interpolated into [`AsrError::detail`], because error values end up in job
//!   records and logs.
//! * The transcript is read from the `-otxt` file as strict UTF-8. The console
//!   code page never enters the data path; a GBK-writing build fails loudly
//!   (`asr_failed` / `output_not_utf8`) instead of storing mojibake.
//! * `-otxt` rather than `--output-json`: the JSON field set drifts between
//!   whisper.cpp releases and the core only needs plain text today.
//!
//! The `-of` prefix lives in a private scratch directory so a crashed run
//! cannot leave a half-written transcript in the user's data directory,
//! matching the Python adapter's `TemporaryDirectory`. Where that directory
//! lives is configurable ([`set_scratch_root`]) because `%TEMP%` is not always
//! writable: the desktop app will pin it to `<data>/tmp`, and this spike's test
//! suite has to pin it inside `target/` (see README).

use std::ffi::OsString;
use std::fmt;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::OnceLock;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Bytes of stdout/stderr kept per stream. Anything beyond this is drained and
/// dropped so the child can never block on a full pipe.
pub const EXCERPT_LIMIT: usize = 1024;

/// Language hint used when [`AsrRequest::language`] is empty.
pub const DEFAULT_LANGUAGE: &str = "zh";

/// Default upper bound for one transcription (matches the Python adapter).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(1800);

/// No engine, model or audio at all: retrying cannot help.
pub const TRANSCRIPTION_UNAVAILABLE: &str = "transcription_unavailable";
/// The engine was started but did not deliver a transcript.
pub const ASR_FAILED: &str = "asr_failed";
/// The engine ran fine but recognised no speech.
pub const ASR_NO_TEXT: &str = "asr_no_text";

/// Machine-readable sub-reasons carried in [`AsrError::reason`]. The stable
/// contract is [`AsrError::code`]; reasons exist for logs and tests.
pub mod reason {
    /// [`super::AsrRequest::binary`] does not point at a file.
    pub const BINARY_MISSING: &str = "binary_missing";
    /// [`super::AsrRequest::model`] does not point at a file.
    pub const MODEL_MISSING: &str = "model_missing";
    /// [`super::AsrRequest::audio`] does not point at a file.
    pub const AUDIO_MISSING: &str = "audio_missing";
    /// The child process could not be created at all.
    pub const SPAWN_FAILED: &str = "spawn_failed";
    /// The scratch directory could not be created.
    pub const TEMP_DIR_FAILED: &str = "temp_dir_failed";
    /// The child outlived [`super::AsrRequest::timeout`] and was killed.
    pub const TIMEOUT: &str = "timeout";
    /// The child exited with a non-zero code.
    pub const EXIT_STATUS: &str = "exit_status";
    /// Exit code 0 but no `<prefix>.txt` was written.
    pub const OUTPUT_MISSING: &str = "output_missing";
    /// `<prefix>.txt` exists but cannot be read.
    pub const OUTPUT_UNREADABLE: &str = "output_unreadable";
    /// `<prefix>.txt` is not valid UTF-8 (a code-page-bound build).
    pub const OUTPUT_NOT_UTF8: &str = "output_not_utf8";
    /// `<prefix>.txt` holds only whitespace.
    pub const EMPTY_TEXT: &str = "empty_text";
}

/// How long the poll loop sleeps between [`std::process::Child::try_wait`] calls.
const POLL_INTERVAL: Duration = Duration::from_millis(25);

/// Process-wide override for [`scratch_root`]; see [`set_scratch_root`].
static SCRATCH_ROOT: OnceLock<PathBuf> = OnceLock::new();

/// Pins where per-run scratch directories are created.
///
/// The first call wins; later calls are ignored (`false`). Without an override
/// the scratch root is [`std::env::temp_dir`]. Two reasons the override exists:
///
/// * `%TEMP%` is not universally writable — on a locked-down Windows host (and
///   inside this repo's sandboxed test runner) directory creation there is
///   denied, so the desktop app must be able to point the sidecar's scratch at
///   `<data>/tmp` instead;
/// * a transcript must survive a temp cleaner for as long as the job runs.
///
/// This is a spike-level knob: the real `iw-parsing` crate should take it from
/// configuration instead of a global.
pub fn set_scratch_root(root: impl Into<PathBuf>) -> bool {
    SCRATCH_ROOT.set(root.into()).is_ok()
}

/// The directory per-run scratch directories are created under.
#[must_use]
pub fn scratch_root() -> PathBuf {
    SCRATCH_ROOT
        .get()
        .cloned()
        .unwrap_or_else(std::env::temp_dir)
}

/// One transcription request. All paths are resolved by the caller (`iw-core`
/// resolves the sidecar next to the app and the model under
/// `<data>/models/whisper/`, plan §16.4), so this layer never guesses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsrRequest {
    /// Absolute path to `whisper-cli.exe` (or an equivalent build).
    pub binary: PathBuf,
    /// Absolute path to a `ggml-*.bin` weights file.
    pub model: PathBuf,
    /// Absolute path to the audio file (wav/mp3/m4a — whisper.cpp decodes via
    /// ffmpeg internally when built with it, plain 16 kHz PCM otherwise).
    pub audio: PathBuf,
    /// Language hint; empty falls back to [`DEFAULT_LANGUAGE`].
    pub language: String,
    /// Wall-clock budget for the child process.
    pub timeout: Duration,
}

impl AsrRequest {
    /// Builds a request with the production defaults (`zh`, 30 min).
    #[must_use]
    pub fn new(
        binary: impl Into<PathBuf>,
        model: impl Into<PathBuf>,
        audio: impl Into<PathBuf>,
    ) -> Self {
        Self {
            binary: binary.into(),
            model: model.into(),
            audio: audio.into(),
            language: DEFAULT_LANGUAGE.to_owned(),
            timeout: DEFAULT_TIMEOUT,
        }
    }

    /// The `-l` value: trimmed language, or [`DEFAULT_LANGUAGE`] when blank.
    #[must_use]
    pub fn language_code(&self) -> &str {
        let trimmed = self.language.trim();
        if trimmed.is_empty() {
            DEFAULT_LANGUAGE
        } else {
            trimmed
        }
    }
}

/// A successful transcription.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transcript {
    /// Cleaned transcript: `\r\n` normalised, per-line whitespace trimmed,
    /// blank lines dropped, BOM stripped.
    pub text: String,
    /// The argv tail actually handed to the child, for logs and drift checks.
    pub argv: Vec<String>,
    /// The `<prefix>.txt` file the text came from.
    pub output_path: PathBuf,
    /// Wall-clock time from spawn to child exit.
    pub elapsed: Duration,
    /// Captured stdout of the child (truncated).
    pub stdout: CapturedOutput,
    /// Captured stderr of the child (truncated).
    pub stderr: CapturedOutput,
}

/// A failed transcription. [`Self::code`] is the stable contract; the rest is
/// diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsrError {
    /// One of [`TRANSCRIPTION_UNAVAILABLE`], [`ASR_FAILED`], [`ASR_NO_TEXT`].
    pub code: &'static str,
    /// One of the [`reason`] constants.
    pub reason: &'static str,
    /// Short human-readable message. Never contains the child's whole output.
    pub detail: String,
    /// Diagnostics of the child process, when one was actually started. `None`
    /// means the failure was detected before spawning (missing binary/model/
    /// audio, or an unusable scratch directory).
    pub process: Option<Box<ProcessDiagnostics>>,
}

impl AsrError {
    fn new(code: &'static str, reason: &'static str, detail: impl Into<String>) -> Self {
        Self {
            code,
            reason,
            detail: detail.into(),
            process: None,
        }
    }

    /// Failure of a child that did start, carrying its bounded diagnostics.
    fn started(
        code: &'static str,
        reason: &'static str,
        detail: impl Into<String>,
        argv: Vec<String>,
        outcome: ProcessOutcome,
    ) -> Self {
        Self {
            code,
            reason,
            detail: detail.into(),
            process: Some(Box::new(ProcessDiagnostics {
                argv,
                stdout: outcome.stdout,
                stderr: outcome.stderr,
                elapsed: outcome.elapsed,
                timed_out: outcome.timed_out,
            })),
        }
    }

    /// The child's diagnostics, if the adapter got as far as spawning it.
    #[must_use]
    pub fn diagnostics(&self) -> Option<&ProcessDiagnostics> {
        self.process.as_deref()
    }
}

/// What the child did, kept small enough that [`AsrError`] stays cheap to return.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessDiagnostics {
    /// argv handed to the child.
    pub argv: Vec<String>,
    /// Captured stdout (truncated).
    pub stdout: CapturedOutput,
    /// Captured stderr (truncated).
    pub stderr: CapturedOutput,
    /// Time from spawn to exit (kill included).
    pub elapsed: Duration,
    /// Whether the child had to be killed for overrunning its budget.
    pub timed_out: bool,
}

impl fmt::Display for AsrError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Deliberately short: `stderr` lives in `process`, never formatted in.
        write!(
            formatter,
            "{} ({}): {}",
            self.code, self.reason, self.detail
        )
    }
}

impl std::error::Error for AsrError {}

/// What one pipe produced: a bounded excerpt plus the true byte count.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CapturedOutput {
    /// Decoded (lossy UTF-8) prefix of the stream, at most [`EXCERPT_LIMIT`] bytes.
    pub excerpt: String,
    /// Bytes the child actually wrote to the stream.
    pub total_bytes: usize,
    /// Whether something was dropped (or cut) to respect [`EXCERPT_LIMIT`].
    pub truncated: bool,
}

/// Result of running a child with a timeout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessOutcome {
    /// How the child ended. Set even when it had to be killed.
    pub status: ExitStatus,
    /// Whether [`run_with_timeout`] killed it for overrunning the budget.
    pub timed_out: bool,
    /// Captured stdout (truncated).
    pub stdout: CapturedOutput,
    /// Captured stderr (truncated).
    pub stderr: CapturedOutput,
    /// Time from spawn to exit (kill included).
    pub elapsed: Duration,
}

/// Builds the argv tail (everything after the program name) for one run.
///
/// Shape: `-m <model> -f <audio> -l <lang> -otxt -of <prefix>`; whisper.cpp
/// writes `<prefix>.txt`. The model comes first because a missing model is the
/// most common misconfiguration and the engine fails on it before touching the
/// audio; `-otxt -of` stay adjacent so the pair is easy to grep in logs.
#[must_use]
pub fn build_arguments(request: &AsrRequest, output_prefix: &Path) -> Vec<OsString> {
    vec![
        OsString::from("-m"),
        request.model.as_os_str().to_owned(),
        OsString::from("-f"),
        request.audio.as_os_str().to_owned(),
        OsString::from("-l"),
        OsString::from(request.language_code()),
        OsString::from("-otxt"),
        OsString::from("-of"),
        output_prefix.as_os_str().to_owned(),
    ]
}

/// `<prefix>` → `<prefix>.txt`, exactly what `whisper-cli -otxt` appends.
#[must_use]
pub fn output_path(output_prefix: &Path) -> PathBuf {
    let mut path = output_prefix.as_os_str().to_owned();
    path.push(".txt");
    PathBuf::from(path)
}

/// Renders argv for logs/tests without panicking on non-UTF-8 paths.
#[must_use]
pub fn display_argv(arguments: &[OsString]) -> Vec<String> {
    arguments
        .iter()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect()
}

/// Normalises a `-otxt` transcript: strips a UTF-8 BOM, unifies newlines, trims
/// each line, drops blank lines. Chinese output has no spaces to collapse, so
/// nothing else is rewritten.
#[must_use]
pub fn clean_text(raw: &str) -> String {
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

/// Runs `command` with stdout/stderr captured, killing it after `timeout`.
///
/// Returns [`io::Error`] only when the process cannot be spawned (missing
/// executable, access denied). A timeout is a *successful* outcome with
/// [`ProcessOutcome::timed_out`] set and a real [`ExitStatus`]: after killing,
/// the child is reaped with `wait()`, so no handle and no zombie survives.
pub fn run_with_timeout(mut command: Command, timeout: Duration) -> io::Result<ProcessOutcome> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let started = Instant::now();
    let mut child = command.spawn()?;
    let stdout_thread = child
        .stdout
        .take()
        .map(|pipe| thread::spawn(move || read_pipe(pipe)));
    let stderr_thread = child
        .stderr
        .take()
        .map(|pipe| thread::spawn(move || read_pipe(pipe)));

    let mut timed_out = false;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() >= timeout {
            timed_out = true;
            // kill() is best effort: the child may have exited in between, and
            // wait() below then returns its real status instead of an error.
            let _ = child.kill();
            break child.wait()?;
        }
        thread::sleep(POLL_INTERVAL);
    };

    // Measured before joining the reader threads: a grandchild that inherited
    // the pipe handles (only possible with a batch/script shim, never with the
    // real `whisper-cli.exe`) would otherwise inflate the reported latency.
    let elapsed = started.elapsed();

    Ok(ProcessOutcome {
        status,
        timed_out,
        stdout: join_capture(stdout_thread),
        stderr: join_capture(stderr_thread),
        elapsed,
    })
}

/// Transcribes `request.audio` and returns the cleaned transcript.
///
/// Error contract (codes are fixed, see README):
///
/// | condition | code | reason |
/// | --- | --- | --- |
/// | binary / model / audio path missing | `transcription_unavailable` | `*_missing` |
/// | spawn failed, temp dir failed | `transcription_unavailable` / `asr_failed` | `spawn_failed` / `temp_dir_failed` |
/// | timeout (child killed + reaped) | `asr_failed` | `timeout` |
/// | non-zero exit | `asr_failed` | `exit_status` |
/// | unusable / non-UTF-8 output file | `asr_failed` | `output_*` |
/// | exit 0, no file or blank text | `asr_no_text` | `output_missing` / `empty_text` |
pub fn transcribe(request: &AsrRequest) -> Result<Transcript, AsrError> {
    if !request.binary.is_file() {
        return Err(AsrError::new(
            TRANSCRIPTION_UNAVAILABLE,
            reason::BINARY_MISSING,
            format!(
                "whisper-cli binary is missing: {} (install whisper.cpp and point the sidecar at it)",
                request.binary.display()
            ),
        ));
    }
    if !request.model.is_file() {
        return Err(AsrError::new(
            TRANSCRIPTION_UNAVAILABLE,
            reason::MODEL_MISSING,
            format!(
                "whisper.cpp model is missing: {} (download a ggml-*.bin and point the setting at it)",
                request.model.display()
            ),
        ));
    }
    if !request.audio.is_file() {
        return Err(AsrError::new(
            ASR_FAILED,
            reason::AUDIO_MISSING,
            format!("audio file is missing: {}", request.audio.display()),
        ));
    }

    let scratch = scratch_root();
    std::fs::create_dir_all(&scratch).map_err(|error| {
        AsrError::new(
            ASR_FAILED,
            reason::TEMP_DIR_FAILED,
            format!(
                "cannot prepare the ASR scratch root {}: {error}",
                scratch.display()
            ),
        )
    })?;
    let workspace = tempfile::Builder::new()
        .prefix("infoworld-asr-")
        .tempdir_in(&scratch)
        .map_err(|error| {
            AsrError::new(
                ASR_FAILED,
                reason::TEMP_DIR_FAILED,
                format!(
                    "cannot create an ASR scratch directory under {}: {error}",
                    scratch.display()
                ),
            )
        })?;
    let output_prefix = workspace.path().join("transcript");
    let output = output_path(&output_prefix);

    let arguments = build_arguments(request, &output_prefix);
    let argv = display_argv(&arguments);
    let mut command = Command::new(&request.binary);
    command.args(&arguments);
    hide_window(&mut command);

    let outcome = run_with_timeout(command, request.timeout).map_err(|error| {
        AsrError::new(
            TRANSCRIPTION_UNAVAILABLE,
            reason::SPAWN_FAILED,
            format!(
                "cannot start whisper-cli ({}): {error}",
                request.binary.display()
            ),
        )
    })?;

    if outcome.timed_out {
        let detail = format!(
            "whisper-cli did not finish within {:?} (waited {:?}); the child was killed and \
             reaped (exit code {:?})",
            request.timeout,
            outcome.elapsed,
            outcome.status.code()
        );
        return Err(AsrError::started(
            ASR_FAILED,
            reason::TIMEOUT,
            detail,
            argv,
            outcome,
        ));
    }

    if !outcome.status.success() {
        let detail = format!(
            "whisper-cli exited with code {:?}",
            outcome.status.code().unwrap_or(-1)
        );
        return Err(AsrError::started(
            ASR_FAILED,
            reason::EXIT_STATUS,
            detail,
            argv,
            outcome,
        ));
    }

    // Read the file ourselves instead of trusting the exit code: whisper.cpp
    // reports 0 for "nothing recognised" in some builds.
    let bytes = match std::fs::read(&output) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let detail = format!(
                "whisper-cli exited 0 but wrote no transcript file: {}",
                output.display()
            );
            return Err(AsrError::started(
                ASR_NO_TEXT,
                reason::OUTPUT_MISSING,
                detail,
                argv,
                outcome,
            ));
        }
        Err(error) => {
            let detail = format!(
                "cannot read the transcript file {}: {error}",
                output.display()
            );
            return Err(AsrError::started(
                ASR_FAILED,
                reason::OUTPUT_UNREADABLE,
                detail,
                argv,
                outcome,
            ));
        }
    };

    let raw = match String::from_utf8(bytes) {
        Ok(raw) => raw,
        Err(_) => {
            let detail = format!(
                "transcript file is not valid UTF-8 (a code-page-bound whisper-cli build?): {}",
                output.display()
            );
            return Err(AsrError::started(
                ASR_FAILED,
                reason::OUTPUT_NOT_UTF8,
                detail,
                argv,
                outcome,
            ));
        }
    };

    let text = clean_text(&raw);
    if text.is_empty() {
        return Err(AsrError::started(
            ASR_NO_TEXT,
            reason::EMPTY_TEXT,
            "whisper-cli returned an empty transcript",
            argv,
            outcome,
        ));
    }

    Ok(Transcript {
        text,
        argv,
        output_path: output,
        elapsed: outcome.elapsed,
        stdout: outcome.stdout,
        stderr: outcome.stderr,
    })
}

/// `CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT`, the same suppression the
/// Python adapter passes so the desktop app does not flash a console.
#[cfg(windows)]
fn hide_window(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_UNICODE_ENVIRONMENT: u32 = 0x0000_0400;
    command.creation_flags(CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT);
}

#[cfg(not(windows))]
fn hide_window(_command: &mut Command) {}

/// Drains one pipe to EOF, keeping at most [`EXCERPT_LIMIT`] bytes of excerpt.
fn read_pipe<R: Read>(mut pipe: R) -> CapturedOutput {
    let mut buffer = [0_u8; 4096];
    let mut captured = CapturedOutput::default();
    loop {
        match pipe.read(&mut buffer) {
            Ok(0) => break,
            Ok(written) => {
                captured.total_bytes += written;
                if captured.truncated {
                    // Keep draining: the child must never block on a full pipe.
                    continue;
                }
                captured
                    .excerpt
                    .push_str(&String::from_utf8_lossy(&buffer[..written]));
                if captured.excerpt.len() > EXCERPT_LIMIT {
                    truncate_at_char_boundary(&mut captured.excerpt, EXCERPT_LIMIT);
                    captured.truncated = true;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    captured
}

fn join_capture(handle: Option<JoinHandle<CapturedOutput>>) -> CapturedOutput {
    handle.map_or_else(CapturedOutput::default, |handle| {
        handle.join().unwrap_or_default()
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_request() -> AsrRequest {
        AsrRequest::new(
            r"C:\app\whisper-cli.exe",
            r"D:\models\ggml-small.bin",
            r"C:\app\audio.wav",
        )
    }

    #[test]
    fn default_request_mirrors_the_python_defaults() {
        let request = sample_request();
        assert_eq!(request.language, DEFAULT_LANGUAGE);
        assert_eq!(request.timeout, DEFAULT_TIMEOUT);
        assert_eq!(request.language_code(), "zh");
    }

    #[test]
    fn blank_language_falls_back_to_zh() {
        let mut request = sample_request();
        request.language = "   ".to_owned();
        assert_eq!(request.language_code(), "zh");
    }

    #[test]
    fn arguments_keep_the_documented_shape() {
        let request = sample_request();
        let prefix = Path::new(r"C:\temp\infoworld-asr-1\transcript");
        let argv = display_argv(&build_arguments(&request, prefix));
        assert_eq!(
            argv,
            vec![
                "-m",
                r"D:\models\ggml-small.bin",
                "-f",
                r"C:\app\audio.wav",
                "-l",
                "zh",
                "-otxt",
                "-of",
                r"C:\temp\infoworld-asr-1\transcript",
            ]
        );
        assert_eq!(
            output_path(prefix),
            PathBuf::from(r"C:\temp\infoworld-asr-1\transcript.txt")
        );
    }

    #[test]
    fn clean_text_normalises_whisper_output() {
        assert_eq!(clean_text("  你好  \r\n\r\n  世界 \r\n"), "你好\n世界");
        assert_eq!(clean_text("\u{feff}带 BOM 的一行\n"), "带 BOM 的一行");
        assert_eq!(clean_text(" \r\n\t\r\n "), "");
    }

    #[test]
    fn truncation_respects_char_boundaries() {
        let mut text = "中".repeat(400); // 1200 bytes
        truncate_at_char_boundary(&mut text, EXCERPT_LIMIT);
        assert!(text.len() <= EXCERPT_LIMIT);
        assert!(text.chars().all(|character| character == '中'));
    }
}
