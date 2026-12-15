//! OCR engines and the shared OCR diagnostics.
//!
//! Two engines are built in: a Tesseract CLI adapter with an explicit command
//! prefix/PATH resolution and a process timeout, and the honest [`NullOcrEngine`]
//! used when no engine is configured. Windows.Media.Ocr lives in
//! [`crate::windows_ocr`] behind `cfg(windows)`.
//!
//! Both real adapters return the same stable codes the Python implementation
//! used: `ocr_unavailable`, `ocr_failed` and `ocr_no_text`. Diagnostics never
//! contain absolute paths, command secrets or untrusted stderr verbatim.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use inflow_domain::{redact_sensitive, ErrorCode, IwError, Result};

use crate::engines::OcrEngine;

/// Engine name reported by [`NullOcrEngine`].
pub const NULL_OCR_NAME: &str = "null";
/// Engine name reported by [`TesseractOcrEngine`].
pub const TESSERACT_OCR_NAME: &str = "tesseract";
/// Default Tesseract languages, matching `src/infoworld/parsing/ocr.py`.
pub const DEFAULT_TESSERACT_LANGUAGES: &str = "chi_sim+eng";
/// Default Tesseract timeout, matching `src/infoworld/parsing/ocr.py`.
pub const DEFAULT_TESSERACT_TIMEOUT_SECONDS: u64 = 120;
/// Actionable hint when Tesseract is missing.
pub const TESSERACT_OCR_HINT: &str = "install Tesseract or set INFOWORLD_TESSERACT";
/// Actionable hint when the Windows OCR language pack is missing.
pub const WINDOWS_OCR_HINT: &str =
    "Windows OCR is unavailable: add the required language pack under \
Settings > Time & language > Language & region > <language> > Optional features > \
Optical character recognition";

const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";
const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// An empty engine that reports unavailability instead of pretending to work.
#[derive(Debug, Clone, Default)]
pub struct NullOcrEngine;

impl OcrEngine for NullOcrEngine {
    fn name(&self) -> &str {
        NULL_OCR_NAME
    }

    fn available(&self) -> bool {
        false
    }

    fn recognize(&self, _image_bytes: &[u8], _mime_type: &str) -> Result<String> {
        Err(
            IwError::new(ErrorCode::OcrUnavailable, "OCR engine is not available")
                .with_detail("engine", NULL_OCR_NAME)
                .with_detail("hint", engine_hint(self)),
        )
    }
}

/// Tesseract CLI adapter with explicit command-prefix/PATH resolution.
///
/// The command is always an argument array: `<cmd...> <image> stdout -l <lang>
/// --psm 6`. Images are spooled to a private temporary file because the CLI
/// takes a path; that file is removed on success, failure and timeout.
#[derive(Debug, Clone)]
pub struct TesseractOcrEngine {
    command: Option<Vec<String>>,
    languages: String,
    timeout: Duration,
    temp_dir: Option<PathBuf>,
    #[cfg(test)]
    fallback_dirs: Option<Vec<PathBuf>>,
}

impl TesseractOcrEngine {
    /// Build an engine from an optional command prefix and a language list.
    ///
    /// A missing/blank command means "resolve `tesseract` from PATH"; a blank
    /// language list falls back to [`DEFAULT_TESSERACT_LANGUAGES`].
    ///
    /// # Errors
    ///
    /// `validation_error` when the command or languages contain a NUL byte.
    pub fn try_new(command: Option<Vec<String>>, languages: &str) -> Result<Self> {
        let command = command
            .map(|parts| {
                parts
                    .into_iter()
                    .filter(|part| !part.trim().is_empty())
                    .collect::<Vec<_>>()
            })
            .filter(|parts| !parts.is_empty());
        if let Some(parts) = &command {
            if parts.iter().any(|part| part.contains('\0')) {
                return Err(IwError::validation(
                    "command",
                    "OCR command parts must not contain NUL",
                ));
            }
        }
        let languages = languages.trim();
        if languages.contains('\0') {
            return Err(IwError::validation(
                "languages",
                "OCR languages must not contain NUL",
            ));
        }
        Ok(Self {
            command,
            languages: if languages.is_empty() {
                DEFAULT_TESSERACT_LANGUAGES.to_owned()
            } else {
                languages.to_owned()
            },
            timeout: Duration::from_secs(DEFAULT_TESSERACT_TIMEOUT_SECONDS),
            temp_dir: None,
            #[cfg(test)]
            fallback_dirs: None,
        })
    }

    /// Build the engine from `INFOWORLD_TESSERACT` / `INFOWORLD_OCR_LANGUAGES`.
    ///
    /// # Errors
    ///
    /// Same validation errors as [`Self::try_new`].
    pub fn from_environment() -> Result<Self> {
        let command = std::env::var("INFOWORLD_TESSERACT")
            .ok()
            .map(|value| split_command_prefix(&value))
            .filter(|parts| !parts.is_empty());
        let languages = std::env::var("INFOWORLD_OCR_LANGUAGES").unwrap_or_default();
        Self::try_new(command, &languages)
    }

    /// Override the process timeout (the production default is 120 s).
    ///
    /// # Errors
    ///
    /// `validation_error` when the timeout is zero.
    pub fn with_timeout(mut self, timeout: Duration) -> Result<Self> {
        if timeout.is_zero() {
            return Err(IwError::validation(
                "timeout",
                "OCR timeout must be greater than zero",
            ));
        }
        self.timeout = timeout;
        Ok(self)
    }

    /// Use a specific directory for the temporary image (tests use this).
    #[must_use]
    pub fn with_temp_dir(mut self, directory: impl Into<PathBuf>) -> Self {
        self.temp_dir = Some(directory.into());
        self
    }

    #[cfg(test)]
    fn with_fallback_dirs(mut self, dirs: Vec<PathBuf>) -> Self {
        self.fallback_dirs = Some(dirs);
        self
    }

    /// The configured command prefix, if any.
    #[must_use]
    pub fn command_prefix(&self) -> Option<&[String]> {
        self.command.as_deref()
    }

    /// The configured language list.
    #[must_use]
    pub fn languages(&self) -> &str {
        &self.languages
    }

    /// The configured timeout.
    #[must_use]
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Actionable installation hint used by the image parser.
    #[must_use]
    pub fn install_hint(&self) -> &'static str {
        TESSERACT_OCR_HINT
    }

    fn resolve_program(&self, name: &str) -> Option<PathBuf> {
        #[cfg(test)]
        if let Some(dirs) = &self.fallback_dirs {
            return crate::resolve_executable_with_fallbacks(name, dirs);
        }
        crate::resolve_executable(name)
    }

    fn command_line(&self) -> Option<(PathBuf, Vec<String>)> {
        let (program, args) = match &self.command {
            Some(parts) if !parts.is_empty() => (parts[0].as_str(), parts[1..].to_vec()),
            _ => (TESSERACT_OCR_NAME, Vec::new()),
        };
        let resolved = self.resolve_program(program)?;
        Some((resolved, args))
    }
}

impl OcrEngine for TesseractOcrEngine {
    fn name(&self) -> &str {
        TESSERACT_OCR_NAME
    }

    fn available(&self) -> bool {
        self.command_line().is_some()
    }

    fn recognize(&self, image_bytes: &[u8], mime_type: &str) -> Result<String> {
        let Some((program, args)) = self.command_line() else {
            return Err(IwError::new(
                ErrorCode::OcrUnavailable,
                "OCR requires Tesseract; install it or set INFOWORLD_TESSERACT",
            )
            .with_detail("engine", TESSERACT_OCR_NAME)
            .with_detail("hint", TESSERACT_OCR_HINT));
        };
        if image_bytes.is_empty() {
            return Err(no_text(TESSERACT_OCR_NAME, "image is empty"));
        }

        let suffix = if image_bytes.starts_with(PNG_MAGIC) || mime_type == "image/png" {
            ".png"
        } else {
            ".jpg"
        };
        let mut builder = tempfile::Builder::new();
        builder.prefix("infoworld-ocr-").suffix(suffix);
        let mut temporary = match &self.temp_dir {
            Some(directory) => builder.tempfile_in(directory),
            None => builder.tempfile(),
        }
        .map_err(|_| {
            failed(
                TESSERACT_OCR_NAME,
                "could not create the temporary OCR image",
            )
        })?;
        temporary
            .write_all(image_bytes)
            .and_then(|()| temporary.flush())
            .map_err(|_| {
                failed(
                    TESSERACT_OCR_NAME,
                    "could not write the temporary OCR image",
                )
            })?;
        let image_path = temporary.path().to_path_buf();

        let mut process = Command::new(&program);
        process.args(&args);
        process
            .arg(&image_path)
            .arg("stdout")
            .arg("-l")
            .arg(&self.languages)
            .arg("--psm")
            .arg("6");
        process
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        configure_command(&mut process);

        let mut child = process.spawn().map_err(|_| {
            IwError::new(ErrorCode::OcrUnavailable, "OCR engine could not be started")
                .with_detail("engine", TESSERACT_OCR_NAME)
                .with_detail("hint", TESSERACT_OCR_HINT)
        })?;
        let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(failed(
                TESSERACT_OCR_NAME,
                "OCR engine output pipes are unavailable",
            ));
        };
        let stdout_thread = std::thread::spawn(move || read_stream(stdout));
        let stderr_thread = std::thread::spawn(move || read_stream(stderr));

        let started = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {}
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_thread.join();
                    let _ = stderr_thread.join();
                    return Err(failed(
                        TESSERACT_OCR_NAME,
                        "could not wait for the OCR engine",
                    ));
                }
            }
            if started.elapsed() >= self.timeout {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_thread.join();
                let _ = stderr_thread.join();
                return Err(IwError::new(ErrorCode::OcrFailed, "OCR engine timed out")
                    .with_detail("engine", TESSERACT_OCR_NAME)
                    .with_detail("reason", "timeout")
                    .with_detail("timeout_ms", self.timeout.as_millis() as u64));
            }
            std::thread::sleep(POLL_INTERVAL);
        };

        let stdout = join_reader(stdout_thread)?;
        let stderr = join_reader(stderr_thread)?;
        if !status.success() {
            return Err(IwError::new(ErrorCode::OcrFailed, "OCR engine failed")
                .with_detail("engine", TESSERACT_OCR_NAME)
                .with_detail("returncode", status.code().unwrap_or(-1))
                .with_detail("stderr", short_stderr(&stderr)));
        }

        let text = clean_text(&String::from_utf8_lossy(&stdout));
        if text.is_empty() {
            return Err(no_text(
                TESSERACT_OCR_NAME,
                "OCR found no readable text in the image",
            ));
        }
        Ok(text)
    }
}

/// Actionable hint for the image parser's dependency error.
#[must_use]
pub fn engine_hint(engine: &dyn OcrEngine) -> &'static str {
    match engine.name() {
        "windows-ocr" => WINDOWS_OCR_HINT,
        "apple-vision" => crate::macos_ocr::APPLE_VISION_OCR_HINT,
        "tesseract" => TESSERACT_OCR_HINT,
        _ => TESSERACT_OCR_HINT,
    }
}

fn no_text(engine: &str, message: &str) -> IwError {
    IwError::new(ErrorCode::OcrNoText, message).with_detail("engine", engine)
}

fn failed(engine: &str, message: &str) -> IwError {
    IwError::new(ErrorCode::OcrFailed, message).with_detail("engine", engine)
}

fn read_stream(mut reader: impl Read) -> std::io::Result<Vec<u8>> {
    let mut data = Vec::new();
    reader.read_to_end(&mut data)?;
    Ok(data)
}

fn join_reader(handle: JoinHandle<std::io::Result<Vec<u8>>>) -> Result<Vec<u8>> {
    match handle.join() {
        Ok(Ok(data)) => Ok(data),
        _ => Err(failed(
            TESSERACT_OCR_NAME,
            "could not read the OCR engine output",
        )),
    }
}

/// Resolve a configured executable without invoking a shell.
/// Split an environment command prefix without invoking a shell.
///
/// A value that names an existing file is a single executable path; otherwise
/// whitespace separates arguments and single/double quotes group a path.
fn split_command_prefix(value: &str) -> Vec<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let unquoted = trimmed.trim_matches(|character| character == '"' || character == '\'');
    if Path::new(unquoted).is_file() {
        return vec![unquoted.to_owned()];
    }
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quote = None;
    for character in trimmed.chars() {
        match (quote, character) {
            (Some(expected), found) if found == expected => quote = None,
            (Some(_), found) => current.push(found),
            (None, found @ ('"' | '\'')) => quote = Some(found),
            (None, found) if found.is_whitespace() => {
                if !current.is_empty() {
                    parts.push(std::mem::take(&mut current));
                }
            }
            (None, found) => current.push(found),
        }
    }
    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

/// Python `_clean_text`: normalise CRLF, rstrip lines and collapse blank runs.
fn clean_text(value: &str) -> String {
    let normalized = value.replace("\r\n", "\n");
    let lines = normalized
        .split('\n')
        .map(str::trim_end)
        .collect::<Vec<_>>();
    let mut text = lines.join("\n").trim().to_owned();
    while text.contains("\n\n\n") {
        text = text.replace("\n\n\n", "\n\n");
    }
    text
}

/// Sanitise Tesseract stderr through the domain-wide conservative redactor.
fn short_stderr(value: &[u8]) -> String {
    redact_sensitive(&String::from_utf8_lossy(value), 300)
}

#[cfg(windows)]
fn configure_command(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn configure_command(_command: &mut Command) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_text_matches_the_python_shape() {
        assert_eq!(clean_text("line  \r\n\r\n\r\nnext\t\r\n"), "line\n\nnext");
        assert_eq!(clean_text("   "), "");
        assert_eq!(clean_text("a\n\n\n\nb"), "a\n\nb");
    }

    #[test]
    fn stderr_is_bounded_and_redacts_paths() {
        let long = "x".repeat(400);
        let raw = format!("failed at C:\\secret\\customer files\\scan.png {long}");
        let short = short_stderr(raw.as_bytes());
        assert_eq!(short, "<path>");
        assert!(!short.contains("secret"));
        assert!(!short.contains("customer"));
        assert!(!short.contains("files"));
        assert!(short.chars().count() <= 300);
        assert!(!short.contains('\n'));
    }

    #[test]
    fn command_prefix_split_keeps_quoted_paths() {
        assert_eq!(
            split_command_prefix("python -c script.py"),
            vec!["python", "-c", "script.py"]
        );
        assert_eq!(
            split_command_prefix("\"C:\\Program Files\\Tesseract\\tesseract.exe\""),
            vec!["C:\\Program Files\\Tesseract\\tesseract.exe"]
        );
    }

    #[test]
    fn blank_languages_and_zero_timeout_are_validated() {
        let engine = TesseractOcrEngine::try_new(None, "  ").expect("valid engine");
        assert_eq!(engine.languages(), DEFAULT_TESSERACT_LANGUAGES);
        assert_eq!(
            engine.timeout(),
            Duration::from_secs(DEFAULT_TESSERACT_TIMEOUT_SECONDS)
        );
        assert!(engine.with_timeout(Duration::ZERO).is_err());
    }

    #[test]
    fn null_engine_is_honestly_unavailable() {
        let engine = NullOcrEngine;
        assert!(!engine.available());
        let error = engine.recognize(b"image", "image/png").expect_err("null");
        assert_eq!(error.code(), ErrorCode::OcrUnavailable);
        assert_eq!(error.details()["engine"], NULL_OCR_NAME);
    }

    #[test]
    fn tesseract_spawns_resolved_executable_from_fallback_dir_outside_path() {
        let root = inflow_testkit::TempDataDir::new();
        let fallback_dir = root.join("fallback-bin");
        let temp_dir = root.join("ocr-tmp");
        std::fs::create_dir_all(&fallback_dir).expect("create fallback dir");
        std::fs::create_dir_all(&temp_dir).expect("create ocr temp dir");

        let path_contains_fallback = std::env::var_os("PATH")
            .map(|paths| std::env::split_paths(&paths).any(|dir| dir == fallback_dir))
            .unwrap_or(false);
        assert!(
            !path_contains_fallback,
            "fallback dir must not already appear in PATH"
        );

        #[cfg(windows)]
        let (program_name, script_body) = (
            "inflow-fallback-tesseract.cmd",
            "@echo off\r\necho fallback ocr text\r\n",
        );
        #[cfg(not(windows))]
        let (program_name, script_body) = (
            "inflow-fallback-tesseract",
            "#!/bin/sh\nprintf 'fallback ocr text\\n'\n",
        );

        let script_path = fallback_dir.join(program_name);
        std::fs::write(&script_path, script_body).expect("write fallback executable");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755))
                .expect("chmod fallback executable");
        }

        let base = TesseractOcrEngine::try_new(Some(vec![program_name.to_owned()]), "eng")
            .expect("valid engine")
            .with_temp_dir(&temp_dir);
        assert!(
            !base.clone().with_fallback_dirs(Vec::new()).available(),
            "bare command name must not resolve from PATH"
        );

        let engine = base.with_fallback_dirs(vec![fallback_dir]);
        assert!(engine.available());
        assert_eq!(engine.command_line(), Some((script_path, Vec::new())));
        assert_eq!(
            engine
                .recognize(b"\x89PNG\r\n\x1a\nfake", "image/png")
                .expect("spawn from fallback dir"),
            "fallback ocr text"
        );
        assert!(
            std::fs::read_dir(&temp_dir)
                .expect("read ocr temp dir")
                .next()
                .is_none(),
            "temporary OCR image must be cleaned up"
        );
    }
}
