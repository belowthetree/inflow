//! Windows built-in OCR (`Windows.Media.Ocr` via WinRT).
//!
//! # Threading model
//!
//! WinRT OCR state is apartment-affine and its `IAsyncOperation::join()` blocks
//! the calling thread without pumping a message loop. Two failure modes were
//! observed when the adapter called WinRT directly on caller threads:
//!
//! * a call made from a short-lived apartment (integration tests run each case
//!   on its own thread) left process-wide OCR state pointing at a dead
//!   apartment; the next OCR call crashed with
//!   `0xc0000005 STATUS_ACCESS_VIOLATION`, and
//! * recognizing from an STA call site blocked forever because the async
//!   completion needs an apartment that pumps messages.
//!
//! This adapter therefore owns one process-wide MTA thread, started on first
//! use. Language enumeration, engine creation, recognition and release all run
//! on that thread; callers send a [`Command`] and block for the reply. The
//! thread lives for the rest of the process, so no OCR object is ever created
//! in an apartment that dies, and serial execution keeps the `Send + Sync`
//! [`OcrEngine`] seam honest without changing its synchronous signature.
//!
//! Images are decoded from an `InMemoryRandomAccessStream`, never through
//! `StorageFile` (that API is rejected in this process; see the S2 spike), and
//! `OcrResult::Lines()` preserves the recognizer's line structure.
//!
//! Off Windows the public type exists but honestly reports `ocr_unavailable`.

use std::sync::mpsc::{self, Sender};
use std::sync::OnceLock;
use std::thread;
use std::time::Duration;

use inflow_domain::{redact_sensitive, ErrorCode, IwError, Result};

use crate::engines::OcrEngine;
use crate::ocr::WINDOWS_OCR_HINT;

/// Engine name reported by [`WindowsOcrEngine`].
pub const WINDOWS_OCR_NAME: &str = "windows-ocr";

/// Reason used when the runtime thread disappeared after start-up.
const RUNTIME_STOPPED: &str = "Windows OCR runtime thread is not running";

/// Upper bound on the release handshake performed by [`WindowsOcrEngine`]'s
/// `Drop`.
///
/// `Drop` waits until the runtime thread has actually destroyed the WinRT
/// recognizer, so process teardown cannot race a native object release on
/// another thread (that race terminated test processes with
/// `0xc0000005`). A release normally completes in microseconds; the timeout only
/// guarantees `Drop` never blocks forever behind a stale long-running command or
/// a stopped runtime thread.
const RELEASE_ACK_TIMEOUT: Duration = Duration::from_secs(5);

/// Why an engine/runtime operation could not be performed.
enum CreateError {
    Unavailable(String),
    Failed(String),
}

/// Resolved recognizer identity, created on the runtime thread.
struct EngineInfo {
    language_tag: Option<String>,
    language_name: Option<String>,
}

/// One request for the process-wide Windows OCR runtime thread.
#[cfg_attr(not(windows), allow(dead_code))]
enum Command {
    /// The installed recognizer language tags.
    LanguageTags(Sender<std::result::Result<Vec<String>, CreateError>>),
    /// Build one recognizer for an explicit tag or the user profile.
    CreateEngine {
        requested: Option<String>,
        reply: Sender<std::result::Result<(u64, EngineInfo), CreateError>>,
    },
    /// Recognise an encoded image with a previously created engine.
    Recognize {
        engine_id: u64,
        image_bytes: Vec<u8>,
        mime_type: String,
        reply: Sender<Result<String>>,
    },
    /// Drop one runtime engine after its handle was released by the caller.
    ///
    /// The runtime acknowledges the release only after the WinRT recognizer has
    /// been destroyed; `Drop` waits for that acknowledgement instead of letting
    /// the process exit race the native object teardown.
    Release { engine_id: u64, reply: Sender<()> },
}

/// State of the lazily started runtime thread.
enum RuntimeState {
    Ready(Sender<Command>),
    Failed(String),
}

static RUNTIME: OnceLock<RuntimeState> = OnceLock::new();

/// The runtime command channel, starting the thread at most once.
fn command_sender() -> std::result::Result<&'static Sender<Command>, String> {
    match RUNTIME.get_or_init(start_runtime) {
        RuntimeState::Ready(sender) => Ok(sender),
        RuntimeState::Failed(reason) => Err(reason.clone()),
    }
}

/// Start the process-wide MTA runtime thread and wait until it is ready.
fn start_runtime() -> RuntimeState {
    let (command_sender, command_receiver) = mpsc::channel();
    let (ready_sender, ready_receiver) = mpsc::channel();
    let spawned = thread::Builder::new()
        .name("iw-windows-ocr".to_owned())
        .spawn(move || imp::run(command_receiver, ready_sender));
    if spawned.is_err() {
        return RuntimeState::Failed("could not start the Windows OCR runtime thread".to_owned());
    }
    match ready_receiver.recv() {
        Ok(Ok(())) => RuntimeState::Ready(command_sender),
        Ok(Err(reason)) => RuntimeState::Failed(reason),
        Err(_) => RuntimeState::Failed(
            "Windows OCR runtime thread stopped before it was ready".to_owned(),
        ),
    }
}

/// Ask the runtime to create an engine; returns its id and resolved language.
fn create_engine(requested: Option<&str>) -> std::result::Result<(u64, EngineInfo), CreateError> {
    let sender = command_sender().map_err(CreateError::Unavailable)?;
    let (reply_sender, reply_receiver) = mpsc::channel();
    sender
        .send(Command::CreateEngine {
            requested: requested.map(str::to_owned),
            reply: reply_sender,
        })
        .map_err(|_| CreateError::Failed(RUNTIME_STOPPED.to_owned()))?;
    reply_receiver
        .recv()
        .map_err(|_| CreateError::Failed(RUNTIME_STOPPED.to_owned()))?
}

/// Drop one runtime engine and wait until the runtime thread confirms that the
/// WinRT recognizer is gone.
///
/// The wait makes process teardown deterministic: the caller's `Drop` returns
/// only after the native object was destroyed on its owning (runtime) thread, so
/// there is no engine left for the process exit path to race. If the runtime is
/// absent or its channel is disconnected this returns immediately, and a stuck
/// runtime cannot block `Drop` for longer than [`RELEASE_ACK_TIMEOUT`].
fn release_engine(engine_id: u64) {
    let Some(RuntimeState::Ready(sender)) = RUNTIME.get() else {
        return;
    };
    request_release(sender, engine_id);
}

/// Send one release request and wait for the runtime acknowledgement.
///
/// Split out from [`release_engine`] so the channel-disconnect and
/// wait-for-acknowledgement behaviour can be unit-tested without WinRT.
fn request_release(sender: &Sender<Command>, engine_id: u64) {
    let (reply_sender, reply_receiver) = mpsc::channel();
    if sender
        .send(Command::Release {
            engine_id,
            reply: reply_sender,
        })
        .is_err()
    {
        return;
    }
    let _ = reply_receiver.recv_timeout(RELEASE_ACK_TIMEOUT);
}

/// Recognise encoded image bytes through the runtime thread.
fn recognize_engine(engine_id: u64, image_bytes: &[u8], mime_type: &str) -> Result<String> {
    let sender = command_sender().map_err(|reason| failed(&reason))?;
    let (reply_sender, reply_receiver) = mpsc::channel();
    sender
        .send(Command::Recognize {
            engine_id,
            image_bytes: image_bytes.to_vec(),
            mime_type: mime_type.to_owned(),
            reply: reply_sender,
        })
        .map_err(|_| failed(RUNTIME_STOPPED))?;
    reply_receiver.recv().map_err(|_| failed(RUNTIME_STOPPED))?
}

/// Windows.Media.Ocr engine handle bound to one recognizer language.
///
/// The WinRT engine itself lives on the process-wide runtime thread; this value
/// is a plain handle so it stays `Send + Sync` and cheap to drop from any
/// thread. An explicit language that cannot be used falls back to the
/// user-profile language, matching `WindowsOcrEngine._create_engine` in the
/// Python adapter.
pub struct WindowsOcrEngine {
    state: State,
    requested_language: Option<String>,
}

enum State {
    Ready {
        engine_id: u64,
        language_tag: Option<String>,
        language_name: Option<String>,
    },
    Unavailable(String),
    Failed(String),
}

impl WindowsOcrEngine {
    /// Create an engine for `language_tag`, or for the user profile when `None`.
    ///
    /// An unsupported/invalid explicit tag degrades to the profile instead of
    /// failing outright; `available()` then reports whether a real engine exists.
    #[must_use]
    pub fn new(language_tag: Option<&str>) -> Self {
        let requested_language = language_tag
            .map(str::trim)
            .filter(|tag| !tag.is_empty())
            .map(str::to_owned);
        let state = match create_engine(requested_language.as_deref()) {
            Ok((engine_id, info)) => State::Ready {
                engine_id,
                language_tag: info.language_tag,
                language_name: info.language_name,
            },
            Err(CreateError::Unavailable(reason)) => State::Unavailable(reason),
            Err(CreateError::Failed(reason)) => State::Failed(reason),
        };
        Self {
            state,
            requested_language,
        }
    }

    /// Actionable language-pack hint used by the image parser.
    #[must_use]
    pub fn install_hint(&self) -> &'static str {
        WINDOWS_OCR_HINT
    }

    /// The explicit tag that was requested, if any.
    #[must_use]
    pub fn requested_language_tag(&self) -> Option<&str> {
        self.requested_language.as_deref()
    }

    /// The recognizer tag the engine actually resolved to.
    #[must_use]
    pub fn resolved_language_tag(&self) -> Option<&str> {
        match &self.state {
            State::Ready { language_tag, .. } => language_tag.as_deref(),
            State::Unavailable(_) | State::Failed(_) => None,
        }
    }

    /// Human-readable recognizer language name.
    #[must_use]
    pub fn resolved_language_name(&self) -> Option<&str> {
        match &self.state {
            State::Ready { language_name, .. } => language_name.as_deref(),
            State::Unavailable(_) | State::Failed(_) => None,
        }
    }
}

impl Drop for WindowsOcrEngine {
    fn drop(&mut self) {
        if let State::Ready { engine_id, .. } = &self.state {
            release_engine(*engine_id);
        }
    }
}

impl OcrEngine for WindowsOcrEngine {
    fn name(&self) -> &str {
        WINDOWS_OCR_NAME
    }

    fn available(&self) -> bool {
        matches!(self.state, State::Ready { .. })
    }

    fn recognize(&self, image_bytes: &[u8], mime_type: &str) -> Result<String> {
        match &self.state {
            State::Ready { engine_id, .. } => {
                if image_bytes.is_empty() {
                    return Err(no_text("image is empty"));
                }
                recognize_engine(*engine_id, image_bytes, mime_type)
            }
            State::Unavailable(reason) => Err(unavailable(reason)),
            State::Failed(reason) => Err(failed(reason)),
        }
    }
}

/// Recognizer language tags installed on this machine.
///
/// # Errors
///
/// `ocr_unavailable` off Windows; `ocr_failed` when the WinRT enumeration fails.
pub fn available_language_tags() -> Result<Vec<String>> {
    let sender = command_sender().map_err(|reason| unavailable(&reason))?;
    let (reply_sender, reply_receiver) = mpsc::channel();
    sender
        .send(Command::LanguageTags(reply_sender))
        .map_err(|_| failed(RUNTIME_STOPPED))?;
    let tags = reply_receiver.recv().map_err(|_| failed(RUNTIME_STOPPED))?;
    tags.map_err(|error| match error {
        CreateError::Unavailable(reason) => unavailable(&reason),
        CreateError::Failed(reason) => failed(&reason),
    })
}

fn unavailable(reason: &str) -> IwError {
    IwError::new(ErrorCode::OcrUnavailable, "Windows OCR is unavailable")
        .with_detail("engine", WINDOWS_OCR_NAME)
        .with_detail("hint", WINDOWS_OCR_HINT)
        .with_detail("reason", redact_sensitive(reason, 300))
}

fn failed(reason: &str) -> IwError {
    IwError::new(ErrorCode::OcrFailed, "Windows OCR failed")
        .with_detail("engine", WINDOWS_OCR_NAME)
        .with_detail("reason", redact_sensitive(reason, 300))
}

fn no_text(reason: &str) -> IwError {
    IwError::new(ErrorCode::OcrNoText, "Windows OCR found no readable text")
        .with_detail("engine", WINDOWS_OCR_NAME)
        .with_detail("reason", reason)
}

/// Collapse layout whitespace and drop inter-CJK spaces from each OCR line.
///
/// Windows OCR returns each CJK glyph as its own run, so this is the Rust port
/// of `_clean_ocr_text` in `src/infoworld/parsing/windows_ocr.py`.
#[must_use]
pub fn clean_ocr_text(raw: &str) -> String {
    let mut lines = Vec::new();
    for raw_line in raw.replace("\r\n", "\n").split('\n') {
        let collapsed = raw_line.split_whitespace().collect::<Vec<_>>().join(" ");
        if collapsed.is_empty() {
            continue;
        }
        let line = strip_cjk_spaces(&collapsed);
        if !line.is_empty() {
            lines.push(line);
        }
    }
    lines.join("\n")
}

fn strip_cjk_spaces(line: &str) -> String {
    let chars = line.chars().collect::<Vec<_>>();
    let mut out = String::with_capacity(line.len());
    let mut index = 0;
    while index < chars.len() {
        let current = chars[index];
        if current != ' ' {
            out.push(current);
            index += 1;
            continue;
        }
        let mut next_index = index;
        while next_index < chars.len() && chars[next_index] == ' ' {
            next_index += 1;
        }
        let previous = out.chars().next_back();
        let next = chars.get(next_index).copied();
        let drop_space = match (previous, next) {
            (Some(previous), Some(next)) => {
                (is_cjk(previous) && (is_cjk(next) || is_cjk_punct(next)))
                    || (is_cjk_punct(previous) && is_cjk(next))
            }
            _ => false,
        };
        if !drop_space {
            out.push(' ');
        }
        index = next_index;
    }
    out.trim().to_owned()
}

fn is_cjk(character: char) -> bool {
    matches!(
        character as u32,
        0x3040..=0x30ff
            | 0x3400..=0x4dbf
            | 0x4e00..=0x9fff
            | 0xac00..=0xd7af
            | 0xf900..=0xfaff
            | 0x20000..=0x2fa1f
    )
}

fn is_cjk_punct(character: char) -> bool {
    matches!(
        character,
        '\u{ff0c}'
            | '\u{3002}'
            | '\u{ff01}'
            | '\u{ff1f}'
            | '\u{ff1b}'
            | '\u{ff1a}'
            | '\u{3001}'
            | ','
            | '.'
            | '!'
            | '?'
            | ';'
            | ':'
    )
}

#[cfg(windows)]
mod imp {
    use std::collections::HashMap;
    use std::sync::mpsc::{Receiver, Sender};

    use inflow_domain::Result;
    use windows::core::HSTRING;
    use windows::Globalization::Language;
    use windows::Graphics::Imaging::BitmapDecoder;
    use windows::Media::Ocr::OcrEngine as WinRtOcrEngine;
    use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};
    use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

    use super::{clean_ocr_text, failed, no_text, Command, CreateError, EngineInfo};

    /// `RPC_E_CHANGED_MODE`: this thread already lives in another apartment.
    const RPC_E_CHANGED_MODE: i32 = 0x8001_0106_u32 as i32;

    /// Entry point of the process-wide OCR runtime thread.
    pub(super) fn run(receiver: Receiver<Command>, ready: Sender<std::result::Result<(), String>>) {
        if let Err(reason) = initialize_apartment() {
            let _ = ready.send(Err(reason));
            return;
        }
        if ready.send(Ok(())).is_err() {
            // The starting thread gave up waiting; nothing is left to serve.
            return;
        }
        let mut runtime = Runtime::default();
        while let Ok(command) = receiver.recv() {
            runtime.handle(command);
        }
    }

    /// `RoUninitialize` is deliberately never called: the runtime thread lives
    /// for the rest of the process, which is exactly what keeps the OCR
    /// activation state (and `IAsyncOperation::join`) valid.
    fn initialize_apartment() -> std::result::Result<(), String> {
        match unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
            Ok(()) => Ok(()),
            Err(error) if error.code().0 == RPC_E_CHANGED_MODE => Ok(()),
            Err(error) => Err(format!("RoInitialize(RO_INIT_MULTITHREADED): {error}")),
        }
    }

    /// Engines owned by the runtime thread, keyed by the handle given out to
    /// callers.
    #[derive(Default)]
    struct Runtime {
        engines: HashMap<u64, Backend>,
        next_engine_id: u64,
    }

    impl Runtime {
        fn handle(&mut self, command: Command) {
            match command {
                Command::LanguageTags(reply) => {
                    let _ = reply.send(language_tags());
                }
                Command::CreateEngine { requested, reply } => {
                    let _ = reply.send(self.create_engine(requested.as_deref()));
                }
                Command::Recognize {
                    engine_id,
                    image_bytes,
                    mime_type,
                    reply,
                } => {
                    let result = match self.engines.get(&engine_id) {
                        Some(backend) => backend.recognize(&image_bytes, &mime_type),
                        None => Err(failed("Windows OCR engine handle is no longer valid")),
                    };
                    let _ = reply.send(result);
                }
                Command::Release { engine_id, reply } => {
                    // Destroy the WinRT recognizer on its owning thread *before*
                    // acknowledging the release, so the caller's `Drop` cannot
                    // return while native teardown is still in flight.
                    drop(self.engines.remove(&engine_id));
                    let _ = reply.send(());
                }
            }
        }

        fn create_engine(
            &mut self,
            requested: Option<&str>,
        ) -> std::result::Result<(u64, EngineInfo), CreateError> {
            let backend = create(requested)?;
            let info = EngineInfo {
                language_tag: backend.language_tag().map(str::to_owned),
                language_name: backend.language_name().map(str::to_owned),
            };
            let engine_id = self.next_engine_id;
            self.next_engine_id = match engine_id.checked_add(1) {
                Some(next) => next,
                None => {
                    return Err(CreateError::Failed(
                        "Windows OCR runtime engine handle space is exhausted".to_owned(),
                    ))
                }
            };
            self.engines.insert(engine_id, backend);
            Ok((engine_id, info))
        }
    }

    struct Backend {
        engine: WinRtOcrEngine,
        language_tag: Option<String>,
        language_name: Option<String>,
    }

    impl Backend {
        fn language_tag(&self) -> Option<&str> {
            self.language_tag.as_deref()
        }

        fn language_name(&self) -> Option<&str> {
            self.language_name.as_deref()
        }

        fn recognize(&self, image_bytes: &[u8], _mime_type: &str) -> Result<String> {
            let stream = InMemoryRandomAccessStream::new()
                .map_err(|error| failed(&format!("InMemoryRandomAccessStream: {error}")))?;
            let writer =
                DataWriter::new().map_err(|error| failed(&format!("DataWriter::new: {error}")))?;
            writer
                .WriteBytes(image_bytes)
                .map_err(|error| failed(&format!("DataWriter::WriteBytes: {error}")))?;
            let buffer = writer
                .DetachBuffer()
                .map_err(|error| failed(&format!("DataWriter::DetachBuffer: {error}")))?;
            stream
                .WriteAsync(&buffer)
                .and_then(|operation| operation.join())
                .map_err(|error| {
                    failed(&format!("InMemoryRandomAccessStream::WriteAsync: {error}"))
                })?;
            stream
                .Seek(0)
                .map_err(|error| failed(&format!("InMemoryRandomAccessStream::Seek: {error}")))?;
            let decoder = BitmapDecoder::CreateAsync(&stream)
                .and_then(|operation| operation.join())
                .map_err(|error| failed(&format!("BitmapDecoder::CreateAsync: {error}")))?;
            let bitmap = decoder
                .GetSoftwareBitmapAsync()
                .and_then(|operation| operation.join())
                .map_err(|error| failed(&format!("GetSoftwareBitmapAsync: {error}")))?;
            let result = self
                .engine
                .RecognizeAsync(&bitmap)
                .and_then(|operation| operation.join())
                .map_err(|error| failed(&format!("RecognizeAsync: {error}")))?;
            let lines = result
                .Lines()
                .map_err(|error| failed(&format!("OcrResult::Lines: {error}")))?;
            let size = lines
                .Size()
                .map_err(|error| failed(&format!("Lines::Size: {error}")))?;
            let mut output = Vec::with_capacity(size as usize);
            for index in 0..size {
                let line = lines
                    .GetAt(index)
                    .map_err(|error| failed(&format!("Lines::GetAt: {error}")))?;
                let text = line
                    .Text()
                    .map_err(|error| failed(&format!("OcrLine::Text: {error}")))?;
                let cleaned = clean_ocr_text(&text.to_string());
                if !cleaned.is_empty() {
                    output.push(cleaned);
                }
            }
            if output.is_empty() {
                return Err(no_text("no line carried readable text"));
            }
            Ok(output.join("\n"))
        }
    }

    fn create(requested: Option<&str>) -> std::result::Result<Backend, CreateError> {
        if let Some(tag) = requested {
            if let Ok(backend) = create_for_language(tag) {
                return Ok(backend);
            }
        }
        create_from_profile()
    }

    fn create_for_language(tag: &str) -> std::result::Result<Backend, CreateError> {
        let language = Language::CreateLanguage(&HSTRING::from(tag))
            .map_err(|error| CreateError::Unavailable(format!("invalid language tag: {error}")))?;
        let supported = WinRtOcrEngine::IsLanguageSupported(&language)
            .map_err(|error| CreateError::Unavailable(format!("IsLanguageSupported: {error}")))?;
        if !supported {
            return Err(CreateError::Unavailable(
                "no Windows OCR language pack for the requested tag".to_owned(),
            ));
        }
        let engine = WinRtOcrEngine::TryCreateFromLanguage(&language)
            .map_err(|error| CreateError::Unavailable(format!("TryCreateFromLanguage: {error}")))?;
        Ok(wrap(engine, Some(tag)))
    }

    fn create_from_profile() -> std::result::Result<Backend, CreateError> {
        let engine = WinRtOcrEngine::TryCreateFromUserProfileLanguages().map_err(|error| {
            CreateError::Unavailable(format!("no OCR engine for the user profile: {error}"))
        })?;
        Ok(wrap(engine, None))
    }

    fn wrap(engine: WinRtOcrEngine, requested: Option<&str>) -> Backend {
        let (language_tag, language_name) = match engine.RecognizerLanguage() {
            Ok(language) => (
                language
                    .LanguageTag()
                    .ok()
                    .map(|tag| tag.to_string())
                    .or_else(|| requested.map(str::to_owned)),
                language.DisplayName().ok().map(|name| name.to_string()),
            ),
            Err(_) => (requested.map(str::to_owned), None),
        };
        Backend {
            engine,
            language_tag,
            language_name,
        }
    }

    fn language_tags() -> std::result::Result<Vec<String>, CreateError> {
        let languages = WinRtOcrEngine::AvailableRecognizerLanguages().map_err(|error| {
            CreateError::Failed(format!("AvailableRecognizerLanguages: {error}"))
        })?;
        let size = languages
            .Size()
            .map_err(|error| CreateError::Failed(format!("Languages::Size: {error}")))?;
        let mut tags = Vec::with_capacity(size as usize);
        for index in 0..size {
            let language = languages
                .GetAt(index)
                .map_err(|error| CreateError::Failed(format!("Languages::GetAt: {error}")))?;
            let tag = language
                .LanguageTag()
                .map_err(|error| CreateError::Failed(format!("Language::LanguageTag: {error}")))?;
            tags.push(tag.to_string());
        }
        Ok(tags)
    }
}

#[cfg(not(windows))]
mod imp {
    use std::sync::mpsc::{Receiver, Sender};

    use super::{unavailable, Command, CreateError};

    /// Reason reported by every non-Windows OCR request.
    const NON_WINDOWS: &str = "Windows.Media.Ocr is only available on Windows";

    /// Non-Windows runtime: every OCR request reports honest unavailability.
    pub(super) fn run(receiver: Receiver<Command>, ready: Sender<std::result::Result<(), String>>) {
        if ready.send(Ok(())).is_err() {
            return;
        }
        while let Ok(command) = receiver.recv() {
            match command {
                Command::LanguageTags(reply) => {
                    let _ = reply.send(Err(unavailable_error()));
                }
                Command::CreateEngine { reply, .. } => {
                    let _ = reply.send(Err(unavailable_error()));
                }
                Command::Recognize { reply, .. } => {
                    let _ = reply.send(Err(unavailable(NON_WINDOWS)));
                }
                Command::Release { reply, .. } => {
                    let _ = reply.send(());
                }
            }
        }
    }

    fn unavailable_error() -> CreateError {
        CreateError::Unavailable(NON_WINDOWS.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{clean_ocr_text, is_cjk, is_cjk_punct, WindowsOcrEngine};

    #[test]
    fn clean_ocr_text_removes_inter_cjk_spaces_and_keeps_latin_spacing() {
        assert_eq!(clean_ocr_text("信 息 管 家"), "信息管家");
        assert_eq!(
            clean_ocr_text("信 息 管 家 ： 本地 优先"),
            "信息管家：本地优先"
        );
        assert_eq!(clean_ocr_text("OCR 验证 2026"), "OCR 验证 2026");
        assert_eq!(clean_ocr_text("第一行\r\n\r\n第二 行"), "第一行\n第二行");
        assert_eq!(clean_ocr_text("   "), "");
    }

    #[test]
    fn cjk_ranges_and_punctuation_cover_the_python_adapter() {
        for character in ['中', 'あ', '한', '，', '。', '、', '\u{ff01}'] {
            assert!(is_cjk(character) || is_cjk_punct(character), "{character}");
        }
        assert!(!is_cjk('A'));
        assert!(!is_cjk_punct('A'));
    }

    #[test]
    fn engine_handle_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<WindowsOcrEngine>();
    }

    #[test]
    fn release_waits_for_the_runtime_acknowledgement() {
        let (sender, receiver) = std::sync::mpsc::channel::<super::Command>();
        let responder = std::thread::spawn(move || {
            if let Ok(super::Command::Release { reply, .. }) = receiver.recv() {
                // The real runtime acknowledges only after the WinRT recognizer
                // is destroyed; emulate that ordering with a small delay.
                std::thread::sleep(Duration::from_millis(120));
                let _ = reply.send(());
            }
        });

        let started = Instant::now();
        super::request_release(&sender, 7);
        assert!(
            started.elapsed() >= Duration::from_millis(80),
            "Drop must wait for the runtime to acknowledge the release"
        );
        responder.join().expect("release responder");
    }

    #[test]
    fn release_returns_immediately_when_the_runtime_channel_is_closed() {
        let (sender, receiver) = std::sync::mpsc::channel::<super::Command>();
        drop(receiver);

        let started = Instant::now();
        super::request_release(&sender, 7);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "a disconnected runtime must not block Drop"
        );
    }

    #[test]
    fn release_of_an_unknown_handle_does_not_block() {
        // If no runtime was started in this binary this is a no-op; if another
        // test started one, the runtime still acknowledges unknown handles.
        let started = Instant::now();
        super::release_engine(u64::MAX);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "releasing an unknown handle must not block Drop"
        );
    }
}
