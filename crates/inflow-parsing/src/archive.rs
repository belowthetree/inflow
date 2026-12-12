//! OOXML package access and the shared ZIP expansion budget.
//!
//! DOCX, XLSX and PPTX are ZIP containers, so every Office parser runs the same
//! budget check *before* handing the bytes to a format library:
//!
//! * the member count must stay within [`limits::MAX_ARCHIVE_ENTRIES`];
//! * the declared and the actual uncompressed totals must stay within
//!   [`limits::MAX_ARCHIVE_UNCOMPRESSED_BYTES`].
//!
//! The actual total is measured by streaming every member through a fixed-size
//! buffer; a malicious archive cannot make the check allocate its expansion in
//! memory, and a lying central directory cannot slip a ZIP bomb past the
//! declared-size pass. A container that cannot be opened or decompressed is a
//! stable `invalid_office_package`, while an archive that exceeds either budget
//! reports `office_archive_too_complex` or `office_archive_too_large`.
//!
//! [`Package`] is the small read-only view the hand-written PPTX reader and the
//! DOCX metadata reader use after the budget passed. It never executes input.

use std::borrow::Cow;
use std::io::{Cursor, Read};

use inflow_domain::limits;
use inflow_domain::{ErrorCode, IwError, Result};
use zip::ZipArchive;

/// Check an OOXML package against the domain-wide ZIP budget.
///
/// # Errors
///
/// * `invalid_office_package` — the bytes are not a readable ZIP container or a
///   member cannot be decompressed;
/// * `office_archive_too_complex` — more than
///   [`limits::MAX_ARCHIVE_ENTRIES`] members;
/// * `office_archive_too_large` — the declared or the actual uncompressed total
///   exceeds [`limits::MAX_ARCHIVE_UNCOMPRESSED_BYTES`].
pub fn ensure_zip_budget(data: &[u8]) -> Result<()> {
    ensure_zip_budget_with_limits(
        data,
        limits::MAX_ARCHIVE_ENTRIES,
        limits::MAX_ARCHIVE_UNCOMPRESSED_BYTES,
    )
}

/// Check an OOXML package against explicit budgets.
///
/// The production parsers call [`ensure_zip_budget`]; tests use this entry point
/// to reach the same branches with small archives (the legacy
/// `ensure_zip_budget(..., max_uncompressed=...)` also made the budget
/// injectable). Both limits are interpreted as "must not exceed".
///
/// # Errors
///
/// Same stable codes as [`ensure_zip_budget`].
pub fn ensure_zip_budget_with_limits(
    data: &[u8],
    max_entries: usize,
    max_uncompressed: u64,
) -> Result<()> {
    let mut archive = ZipArchive::new(Cursor::new(data)).map_err(|_| invalid_package())?;
    let entries = archive.len();
    if entries > max_entries {
        return Err(IwError::new(
            ErrorCode::OfficeArchiveTooComplex,
            "Office package contains too many entries",
        )
        .with_detail("entries", entries)
        .with_detail("max_entries", max_entries));
    }

    // Declared sizes are cheap to inspect and match the Python guard; they stop
    // the common ZIP bomb before a single byte is decompressed.
    let mut declared = 0_u64;
    for index in 0..entries {
        let file = archive.by_index(index).map_err(|_| invalid_package())?;
        declared = declared.saturating_add(file.size());
        if declared > max_uncompressed {
            return Err(archive_too_large(declared, max_uncompressed, "declared"));
        }
    }

    // A malicious archive can declare small members and still expand far beyond
    // them. Stream every member through one fixed buffer and stop as soon as the
    // real total crosses the budget; the expansion is never held in memory.
    let mut actual = 0_u64;
    for index in 0..entries {
        let mut file = archive.by_index(index).map_err(|_| invalid_package())?;
        if file.is_dir() {
            continue;
        }
        actual = stream_member(&mut file, max_uncompressed, actual)?;
    }

    Ok(())
}

/// Stream one member, stopping with `office_archive_too_large` as soon as the
/// running total crosses `limit`.
///
/// `already` is the total of the previously streamed members; the returned value
/// includes it. The buffer is fixed-size, so the check never allocates the
/// expansion it is measuring.
fn stream_member(file: &mut impl Read, limit: u64, already: u64) -> Result<u64> {
    let mut buffer = [0_u8; 64 * 1024];
    let mut total = already;
    loop {
        let read = file.read(&mut buffer).map_err(|_| invalid_package())?;
        if read == 0 {
            return Ok(total);
        }
        total = total.saturating_add(read as u64);
        if total > limit {
            return Err(archive_too_large(total, limit, "actual"));
        }
    }
}

fn invalid_package() -> IwError {
    IwError::new(
        ErrorCode::InvalidOfficePackage,
        "file is not a valid Office package",
    )
    .with_detail("reason", "the ZIP container is not readable")
}

fn archive_too_large(measured: u64, limit: u64, source: &str) -> IwError {
    IwError::new(
        ErrorCode::OfficeArchiveTooLarge,
        "Office package expands beyond the size limit",
    )
    .with_detail("uncompressed_bytes", measured)
    .with_detail("max_uncompressed_bytes", limit)
    .with_detail("reason", source)
}

/// A ZIP package opened from memory after the budget check.
///
/// Only the members a parser explicitly asks for are read, so an archive with
/// large unrelated parts cannot force them all into memory at once.
pub(crate) struct Package<'a> {
    archive: ZipArchive<Cursor<&'a [u8]>>,
}

impl<'a> Package<'a> {
    /// Open a package. The caller has already validated the ZIP budget.
    pub(crate) fn open(data: &'a [u8]) -> Result<Self> {
        let archive = ZipArchive::new(Cursor::new(data)).map_err(|_| invalid_package())?;
        Ok(Self { archive })
    }

    /// Read one part, returning `None` when it is missing or unreadable.
    pub(crate) fn read(&mut self, name: &str) -> Option<Vec<u8>> {
        let mut file = self.archive.by_name(name).ok()?;
        let mut data = Vec::new();
        file.read_to_end(&mut data).ok()?;
        Some(data)
    }
}

/// Resolve the five predefined XML entities in an already-decoded text run.
///
/// Unknown escapes are kept verbatim so nothing silently disappears from the
/// searchable text.
pub(crate) fn unescape_text(raw: &str) -> Cow<'_, str> {
    quick_xml::escape::unescape(raw).unwrap_or(Cow::Borrowed(raw))
}

/// Append an XML text event after resolving its predefined entities.
pub(crate) fn push_text(out: &mut String, raw: Cow<'_, str>) {
    out.push_str(&unescape_text(&raw));
}

/// Resolve a `&name;` or `&#N;` reference that quick-xml surfaced separately.
pub(crate) fn push_reference(out: &mut String, name: &str) {
    match name {
        "amp" => out.push('&'),
        "lt" => out.push('<'),
        "gt" => out.push('>'),
        "quot" => out.push('"'),
        "apos" => out.push('\''),
        _ => {
            let code = name
                .strip_prefix("#x")
                .or_else(|| name.strip_prefix("#X"))
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| {
                    name.strip_prefix('#')
                        .and_then(|decimal| decimal.parse::<u32>().ok())
                });
            match code.and_then(char::from_u32) {
                Some(character) => out.push(character),
                None => {
                    out.push('&');
                    out.push_str(name);
                    out.push(';');
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unescapes_predefined_and_numeric_references() {
        assert_eq!(unescape_text("a &amp; b"), "a & b");
        let mut out = String::new();
        push_reference(&mut out, "lt");
        push_reference(&mut out, "#x4e2d");
        push_reference(&mut out, "#25991");
        push_reference(&mut out, "unknown");
        assert_eq!(out, "<中文&unknown;");
    }

    #[test]
    fn non_zip_bytes_are_an_invalid_office_package() {
        let error = ensure_zip_budget(b"not a zip container").expect_err("must reject");
        assert_eq!(error.code(), ErrorCode::InvalidOfficePackage);
        assert!(!error.details().contains_key("path"));
    }

    #[test]
    fn actual_expansion_is_stopped_without_buffering_the_member() {
        let mut reader = Cursor::new(vec![0_u8; 100_000]);
        let error = stream_member(&mut reader, 1024, 0).expect_err("actual cap must trigger");
        assert_eq!(error.code(), ErrorCode::OfficeArchiveTooLarge);
        assert_eq!(error.details()["reason"], "actual");
        assert!(error.details()["uncompressed_bytes"].as_u64().unwrap_or(0) > 1024);
        // One fixed 64 KiB buffer was read; the 100 KiB member was never held.
        assert_eq!(reader.position(), 64 * 1024);
    }

    #[test]
    fn streaming_counts_members_after_the_first_one() {
        let mut reader = Cursor::new(vec![0_u8; 100]);
        let total = stream_member(&mut reader, 1024, 900).expect("under the limit");
        assert_eq!(total, 1000);
    }
}
