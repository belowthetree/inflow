//! M1.5 compatibility re-exports of the chunking and classification algorithms.
//!
//! Both algorithms moved to `iw-parsing` in M3 (`iw_parsing::chunking` /
//! `iw_parsing::classification`, algorithm version `1`). They are re-exported
//! here so the M1.5 regression tests keep asserting exactly the same semantics
//! while the production path (`IwCore` and the parse handler) imports
//! `iw-parsing` directly — this module is no longer a second implementation.
//!
//! The public names are kept for callers that used `iw_core::text` before the
//! migration; new code should depend on `iw_parsing` instead.

pub use iw_parsing::chunking::{chunk_text, TextChunker, CHUNKER_VERSION};
pub use iw_parsing::classification::{
    classify_text, Classification, CATEGORY_NOTE, MAX_TAGS, MAX_TAG_LENGTH, MAX_TEXT_SCAN_CHARS,
};
