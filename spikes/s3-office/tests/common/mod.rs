//! Shared helpers for the S3 fixture tests.

#![allow(dead_code)]

use std::panic::{catch_unwind, AssertUnwindSafe};

use s3_office::{ExtractError, Format};

/// Raw bytes of one generated fixture.
pub fn fixture(name: &str) -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|err| {
        panic!(
            "fixture {} is unreadable ({err}); run tools/gen_fixtures.py",
            path.display()
        )
    })
}

/// Runs a reader and fails the test if it panics.
///
/// Malformed input is expected to be reported through [`ExtractError`]; a panic
/// would take the desktop process down, so it is a test failure here.
pub fn without_panic<T>(label: &str, read: impl FnOnce() -> T) -> T {
    match catch_unwind(AssertUnwindSafe(read)) {
        Ok(value) => value,
        Err(_) => panic!("{label}: the reader panicked; malformed input must return an error"),
    }
}

/// Asserts that a reader returned an error (and did not panic).
pub fn expect_broken<T: std::fmt::Debug>(
    label: &str,
    read: impl FnOnce() -> Result<T, ExtractError>,
) -> ExtractError {
    match without_panic(label, read) {
        Ok(value) => panic!("{label}: expected an error, got a report: {value:?}"),
        Err(error) => error,
    }
}

/// Common assertions for a truncated fixture: the right code, the right format,
/// and a message a log reader can act on.
pub fn assert_container_error(label: &str, error: &ExtractError, format: Format) {
    assert_eq!(error.code(), "invalid_package", "{label}: {error}");
    assert_eq!(error.format(), format, "{label}: {error}");
    assert!(
        !error.detail().is_empty(),
        "{label}: an error without a detail is not actionable"
    );
    let rendered = error.to_string();
    assert!(
        rendered.contains(format.as_str()),
        "{label}: the message should name the format, got {rendered:?}"
    );
}
