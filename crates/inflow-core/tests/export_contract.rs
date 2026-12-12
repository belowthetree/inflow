//! Gate: every `TS`-derived DTO in `dto.rs` reaches the checked-in bindings.
//!
//! `export.rs` lists the export roots by hand. A new DTO that is not exported
//! still compiles and passes every Rust test; the desktop then fails at runtime
//! with `internal_error` the first time it decodes the payload. This test reads
//! the generated index (the artefact the desktop actually imports) and requires
//! every wire DTO to be present there.
//!
//! The existing export test compares the generated files with a fresh export;
//! it cannot catch a type that was never listed in `export.rs`, because the
//! fresh export omits it too. This test closes that gap from the DTO side.

use std::collections::BTreeSet;

const DTO_SOURCE: &str = include_str!("../src/dto.rs");
const GENERATED_INDEX: &str = include_str!("../../../desktop/src/bridge/generated/index.ts");

/// Names of the `pub struct` / `pub enum` items in `dto.rs` that derive `TS`.
///
/// `dto.rs` keeps every derive on one line (`#[derive(Debug, Clone, Serialize,
/// TS)]`), so a line scan is sufficient and does not need a parser dependency.
fn ts_derived_dto_names(source: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut ts_pending = false;
    for line in source.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") {
            continue;
        }
        if trimmed.starts_with("#[") {
            // Attributes such as `#[serde(...)]` and `#[ts(optional)]` sit
            // between the derive and the item; they must not clear the flag.
            if let Some(list) = trimmed
                .strip_prefix("#[derive(")
                .and_then(|rest| rest.strip_suffix(")]"))
            {
                ts_pending = list.split(',').any(|entry| entry.trim() == "TS");
            }
            continue;
        }
        if ts_pending {
            let rest = trimmed
                .strip_prefix("pub struct ")
                .or_else(|| trimmed.strip_prefix("pub enum "));
            if let Some(rest) = rest {
                let name: String = rest
                    .chars()
                    .take_while(|character| character.is_alphanumeric() || *character == '_')
                    .collect();
                if !name.is_empty() {
                    names.insert(name);
                }
            }
            ts_pending = false;
        }
    }
    names
}

/// Type names re-exported by the generated TypeScript index.
fn generated_type_names(index: &str) -> BTreeSet<String> {
    index
        .lines()
        .filter_map(|line| {
            line.trim()
                .strip_prefix("export type { ")
                .and_then(|rest| rest.split('}').next())
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
        })
        .collect()
}

#[test]
fn every_ts_derived_dto_reaches_the_generated_bindings() {
    let expected = ts_derived_dto_names(DTO_SOURCE);
    assert!(
        expected.len() >= 40,
        "dto.rs should define the desktop wire DTOs, found {}",
        expected.len()
    );

    let generated = generated_type_names(GENERATED_INDEX);
    assert!(
        generated.len() >= expected.len(),
        "generated/index.ts has {} types for {} DTOs",
        generated.len(),
        expected.len()
    );

    let missing: Vec<&String> = expected.difference(&generated).collect();
    assert!(
        missing.is_empty(),
        "DTOs deriving TS but missing from desktop/src/bridge/generated/index.ts: {missing:?}; \
         add them to crates/inflow-core/src/export.rs and regenerate"
    );
}
