//! M0.5 / S6 spike: FTS5 `trigram` vs `unicode61` for Chinese retrieval.
//!
//! The binary prints the full reproducible report; the integration tests assert
//! the facts that drive the M1 decision (see `tests/s6_fts5.rs` and README.md).
//! The corpus is extracted from this checkout's `docs/*.md` at run time, never
//! committed, and every scratch database lives under `target/scratch`.

#![forbid(unsafe_code)]

pub mod bench;
pub mod corpus;
pub mod queries;
pub mod report;

use std::path::{Path, PathBuf};

/// Repository root, derived from the crate location (`spikes/s6-fts5`).
#[must_use]
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("spikes/s6-fts5 always has two ancestors")
        .to_path_buf()
}

/// Directory that holds the scratch databases (`target/` is gitignored).
#[must_use]
pub fn scratch_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("target/scratch")
}

/// Create a unique scratch directory under [`scratch_root`].
///
/// `%TEMP%` is not writable for the CI account used to develop this spike, so
/// `tempfile::tempdir()` cannot be used directly.
pub fn scratch_dir() -> std::io::Result<tempfile::TempDir> {
    let root = scratch_root();
    std::fs::create_dir_all(&root)?;
    tempfile::tempdir_in(root)
}
