//! # inflow-domain
//!
//! The root of the dependency graph: enumerated domain values, typed ids,
//! stable error codes, boundary limits and pure validation helpers.
//!
//! Design rules (see `docs/modules/rust-workspace.md`):
//!
//! * **zero I/O** — no `rusqlite`, no `reqwest`, no `windows`, no filesystem;
//!   everything here is a value or a pure function, so it can be used from any
//!   crate and from any thread;
//! * every wire-facing type serialises to the exact strings the legacy Python
//!   core persisted, so existing databases and CLI/MCP clients keep working;
//! * the stable error-code set only grows (§9 invariant 19), and
//!   [`limits::MEMORY_REF_PREFIX`] never changes (§9 invariant 20).

pub mod enums;
pub mod error;
pub mod ids;
pub mod limits;
pub mod locale;
pub mod models;
pub mod redact;
pub mod retrieval;
pub mod validate;

pub use error::{ErrorCode, IwError, Result};
pub use locale::{
    ai_language_instruction, detect_text_locale, effective_ai_locale, language_checkpoint_key,
    match_locale_tag, resolve_locale, AiOutputLanguage, AiPromptTarget, Locale, LocalePreference,
};
pub use redact::redact_sensitive;
