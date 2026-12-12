//! M1.5 compatibility re-exports of the chunking and classification algorithms.
//!
//! Both algorithms moved to `inflow-parsing` in M3 (`inflow_parsing::chunking` /
//! `inflow_parsing::classification`, algorithm version `1`). They are re-exported
//! here so the M1.5 regression tests keep asserting exactly the same semantics
//! while the production path (`IwCore` and the parse handler) imports
//! `inflow-parsing` directly — this module is no longer a second implementation.
//!
//! The public names are kept for callers that used `inflow_core::text` before the
//! migration; new code should depend on `inflow_parsing` instead.

pub use inflow_parsing::chunking::{chunk_text, TextChunker, CHUNKER_VERSION};
pub use inflow_parsing::classification::{
    classify_text, Classification, CATEGORY_NOTE, MAX_TAGS, MAX_TAG_LENGTH, MAX_TEXT_SCAN_CHARS,
};
