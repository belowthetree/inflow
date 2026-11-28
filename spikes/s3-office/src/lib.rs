//! M0.5 / S3: read-coverage spike for the Office parsers.
//!
//! Three candidate readers are exercised against fixtures that are generated
//! locally by `tools/gen_fixtures.py`:
//!
//! * DOCX — [`docx`] wraps `docx-rs` 0.4.22 (`read_docx_with_options`).
//! * XLSX — [`xlsx`] wraps `calamine` 0.38.0.
//! * PPTX — [`slides`] contains two independent readers: one built on the
//!   `pptx` 0.1.0 crate and one hand-written `zip` + `quick-xml` fallback.
//!
//! Every reader returns a report struct (text plus per-construct counters) or
//! an [`ExtractError`]; none of them is allowed to panic on malformed input.
//! The coverage question this crate answers is "which constructs survive the
//! round trip", so the reports deliberately expose the constructs that came
//! back empty instead of hiding them.

pub mod docx;
pub mod ooxml;
pub mod slides;
pub mod xlsx;

use std::fmt;

/// A table rendered as rows of cell texts (`table -> row -> cell`).
pub type TableGrid = Vec<Vec<String>>;

/// The source format a report or error belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Docx,
    Xlsx,
    Pptx,
}

impl Format {
    /// Short, stable name used in human-readable messages.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Docx => "docx",
            Self::Xlsx => "xlsx",
            Self::Pptx => "pptx",
        }
    }
}

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Why a document could not be turned into text.
///
/// The variants map onto the stable error codes InfoWorld reports to callers
/// (`invalid_package`, `malformed_part`, `no_text`), which is why the reader
/// never returns a bare string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtractError {
    /// The bytes are not a readable OOXML/zip container (truncated, not a zip).
    Container { format: Format, detail: String },
    /// The container opened but one part could not be read or decoded.
    Malformed {
        format: Format,
        part: String,
        detail: String,
    },
    /// The container is valid but holds no extractable text.
    Empty { format: Format, detail: String },
}

impl ExtractError {
    /// Stable error code, mirroring the existing Python parser codes.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Container { .. } => "invalid_package",
            Self::Malformed { .. } => "malformed_part",
            Self::Empty { .. } => "no_text",
        }
    }

    /// The format the failure came from.
    #[must_use]
    pub const fn format(&self) -> Format {
        match self {
            Self::Container { format, .. }
            | Self::Malformed { format, .. }
            | Self::Empty { format, .. } => *format,
        }
    }

    /// The underlying detail, used for logs and warnings.
    #[must_use]
    pub fn detail(&self) -> &str {
        match self {
            Self::Container { detail, .. }
            | Self::Malformed { detail, .. }
            | Self::Empty { detail, .. } => detail,
        }
    }

    pub(crate) fn container(format: Format, detail: impl Into<String>) -> Self {
        Self::Container {
            format,
            detail: detail.into(),
        }
    }

    pub(crate) fn malformed(
        format: Format,
        part: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        Self::Malformed {
            format,
            part: part.into(),
            detail: detail.into(),
        }
    }

    pub(crate) fn empty(format: Format, detail: impl Into<String>) -> Self {
        Self::Empty {
            format,
            detail: detail.into(),
        }
    }
}

impl fmt::Display for ExtractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Container { format, detail } => {
                write!(f, "{format} is not a readable package: {detail}")
            }
            Self::Malformed {
                format,
                part,
                detail,
            } => write!(f, "{format} part {part:?} could not be read: {detail}"),
            Self::Empty { format, detail } => {
                write!(f, "{format} has no extractable text: {detail}")
            }
        }
    }
}

impl std::error::Error for ExtractError {}

/// A hyperlink as found in a document body: anchor text plus best-effort target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HyperlinkRef {
    pub text: String,
    pub target: String,
}
