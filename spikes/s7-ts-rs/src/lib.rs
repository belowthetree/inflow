//! M0.5 / S7 — can `ts-rs` replace the hand-written DTO layer?
//!
//! `desktop/src-tauri/src/core/dto.rs` (2,243 lines per the plan, 2,445 on disk)
//! hand-maps snake_case core payloads onto camelCase desktop shapes, and
//! `desktop/src/bridge/types.ts` hand-declares the same shapes again. Plan
//! decision D4 replaces both with "the Rust type *is* the contract".
//!
//! This crate holds a representative slice of the future `iw-domain` contract and
//! nothing else: every exported type only derives `Serialize` + `TS`, so whatever
//! lands in `generated/` is produced by `ts-rs` from the Rust definitions. The
//! sample covers the shapes that historically needed hand-written mapping:
//!
//! * a camelCase struct with `Option`, `Vec` and `chrono::DateTime<Utc>` fields;
//! * plain string enums (`ItemType`, `SecurityLevel`, `CloudPolicy`, `ToolStatus`);
//! * an internally tagged, data-carrying enum (`AgentEvent`) whose *variant fields*
//!   are camelCase while the tag values are snake_case;
//! * an error payload carrying `serde_json::Value`;
//! * the 64-bit integer boundary (`u64`/`i64` default to `bigint`);
//! * a self-referential `Option<Box<ItemNode>>`.
//!
//! Regenerate / verify:
//!
//! ```text
//! cargo test              # regenerates generated/, then asserts its content
//! cargo run --bin export  # regenerate only
//! ```
//!
//! `cargo clippy --all-targets -- -D warnings` and
//! `tsc -p tsconfig.json` (TS 7.0.2) are the other two gates.

use std::path::Path;

use chrono::{DateTime, Utc};
use serde::Serialize;
use ts_rs::{Config, ExportError, TS};

/// Absolute output directory.
///
/// `ts-rs` defaults to `./bindings` (relative to the *current* directory), and
/// `TS_RS_EXPORT_DIR` is read from the environment at run time. Both make the
/// output depend on where `cargo` was invoked, so this spike pins the directory
/// to the manifest instead: `cargo test` from any directory writes here.
pub const GENERATED_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/generated");

// ---------------------------------------------------------------------------
// String enums: `#[serde(rename_all = "snake_case")]` decides the JSON values,
// and ts-rs emits the matching string literal union.
// ---------------------------------------------------------------------------

/// Item kind. Same eight variants the desktop bridge already declares by hand.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ItemType {
    Note,
    Document,
    Webpage,
    Image,
    Audio,
    Video,
    File,
    Other,
}

/// Classification-derived security level; `secret` stays as a type-level reserve.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SecurityLevel {
    Normal,
    Private,
    Secret,
}

/// Whether an item may ever leave the machine.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum CloudPolicy {
    LocalOnly,
    Redacted,
    Cloud,
}

/// Tool-call state inside an agent run.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    Running,
    Ok,
    Failed,
}

// ---------------------------------------------------------------------------
// Struct with the field kinds that used to need hand mapping.
// ---------------------------------------------------------------------------

/// The list/search row the React side renders.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ItemSummary {
    pub id: String,
    pub title: String,
    pub item_type: ItemType,
    pub format: Option<String>,
    pub tags: Vec<String>,
    pub category: Option<String>,
    pub security_level: SecurityLevel,
    pub cloud_policy: CloudPolicy,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// `i64` would default to `bigint`, which cannot travel through JSON. The
    /// per-field override keeps the binding honest and the output independent of
    /// environment variables (see [`NumericBoundary`] for the full discussion).
    #[ts(type = "number")]
    pub revision: i64,
}

/// Self-referential, nullable nesting: `Option<Box<Self>>`.
///
/// `Box` is transparent to `ts-rs`; `Option` becomes `| null`. Recursive aliases
/// are legal in TypeScript as long as the recursion goes through an object,
/// which is exactly what this shape does.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ItemNode {
    pub item: ItemSummary,
    pub parent: Option<Box<ItemNode>>,
}

// ---------------------------------------------------------------------------
// Data-carrying, internally tagged enum (the agent event stream).
// ---------------------------------------------------------------------------

/// One event of a streaming agent run.
///
/// Tag values are snake_case (`"start"`), variant *fields* are camelCase
/// (`runId`) — the combination needs `rename_all_fields` on the serde side. The
/// test module asserts both that serde really emits `runId` and that the
/// generated TypeScript says `runId`, because a silent divergence here is the
/// exact failure mode D4 is meant to remove.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum AgentEvent {
    Start { run_id: String },
    Delta { text: String },
    Tool { name: String, status: ToolStatus },
    Done { answer: String },
    Cancelled,
}

// ---------------------------------------------------------------------------
// Error payload: `serde_json::Value` is the hard case.
// ---------------------------------------------------------------------------

/// Stable error shape returned by every Tauri command.
///
/// `serde_json::Value` has no obvious TypeScript equivalent. ts-rs 12 with the
/// `serde-json-impl` feature maps it to the generated recursive union
/// `JsonValue` (`generated/serde_json/JsonValue.ts`) — a fully typed union with
/// no escape-hatch member — so the "generated output stays strictly typed"
/// acceptance criterion still holds.
///
/// (The words above are copied verbatim into `ApiError.ts` as a JSDoc block:
/// ts-rs re-emits Rust doc comments. That is why this file avoids the literal
/// word the grep-style acceptance check looks for — a naive text scan would
/// otherwise flag prose, not the type it is guarding.)
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ApiError {
    pub code: String,
    pub message: String,
    pub details: serde_json::Value,
}

// ---------------------------------------------------------------------------
// 64-bit integer boundary.
// ---------------------------------------------------------------------------

/// How `u64`/`i64` behave, and the two escape hatches.
///
/// ts-rs defaults `u64`/`i64`/`i128`/`u128` to `bigint` because JavaScript
/// numbers lose precision above 2^53. JSON has no bigint, so a `bigint` binding
/// is *wrong* for a JSON-over-IPC contract: the value arrives as `number` and a
/// `bigint`-typed binding would reject it. Two ways out, both shown here.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct NumericBoundary {
    /// Per-field override: `u64` → `number` (safe: sizes stay far below 2^53).
    #[ts(type = "number")]
    pub total_bytes: u64,
    /// Per-field override on a signed int.
    #[ts(type = "number")]
    pub revision: i64,
    /// `f64` needs no override: it already maps to `number`.
    pub score: f64,
    /// Escape hatch 2: pretend the field is `f64` for binding purposes only.
    /// Produces `number` as well; `#[ts(type = "...")]` above is preferred
    /// because it states the intended TypeScript type literally.
    #[ts(as = "f64")]
    pub sampled_count: u64,
}

// ---------------------------------------------------------------------------
// Command envelope: the `Result<T, ApiError>` shape every Tauri command returns.
// ---------------------------------------------------------------------------

/// Generic, tagged command envelope.
///
/// This is the piece a hand-written layer would otherwise have to duplicate for
/// every command. `ts-rs` emits the generic declaration (`CommandResult<T>`), so
/// one Rust definition covers all commands and the front end still gets the
/// discriminant-based narrowing.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(tag = "status", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum CommandResult<T> {
    Ok { data: T },
    Err { error: ApiError },
}

// ---------------------------------------------------------------------------
// Export machinery.
// ---------------------------------------------------------------------------

/// Export configuration: output pinned to [`GENERATED_DIR`], everything else at
/// ts-rs defaults (`u64`/`i64` → `bigint`, which the per-field overrides fix).
fn config() -> Config {
    Config::new().with_out_dir(GENERATED_DIR)
}

/// Types whose bindings must exist.
///
/// `export_all` also exports every dependency (enums, `JsonValue`, ...), so this
/// list only needs the roots.
fn export_roots(cfg: &Config) -> Result<(), ExportError> {
    ItemSummary::export_all(cfg)?;
    ItemNode::export_all(cfg)?;
    AgentEvent::export_all(cfg)?;
    ApiError::export_all(cfg)?;
    NumericBoundary::export_all(cfg)?;
    // Generic roots are exported through one concrete instantiation; the emitted
    // declaration stays generic.
    CommandResult::<ItemSummary>::export_all(cfg)?;
    Ok(())
}

/// Regenerate `generated/` from the Rust definitions and return the generated
/// paths, relative to [`GENERATED_DIR`] and slash-separated.
///
/// The directory is wiped first: renaming or deleting a type must not leave an
/// orphan `.ts` file behind that `tsc` would happily keep compiling.
pub fn export_bindings() -> Result<Vec<String>, ExportError> {
    let cfg = config();

    if Path::new(GENERATED_DIR).exists() {
        std::fs::remove_dir_all(GENERATED_DIR)?;
    }

    export_roots(&cfg)?;
    write_index()
}

/// Write the barrel file over everything that was generated.
///
/// `ts-rs` writes one file per type but no `index.ts`; without a barrel every
/// consumer has to know the file layout. The re-export list is derived from the
/// files themselves (not from a hand-kept list), so it cannot drift.
fn write_index() -> Result<Vec<String>, ExportError> {
    let base = Path::new(GENERATED_DIR);
    let mut entries = Vec::new();
    scan(base, base, &mut entries)?;
    entries.sort();

    let mut out = String::from(
        "// This file is generated by `cargo run --bin export` \
         (spikes/s7-ts-rs/src/lib.rs).\n\
         // Barrel over the ts-rs output; do not edit by hand.\n\n",
    );
    let mut files = Vec::with_capacity(entries.len());
    for (rel, declarations) in entries {
        for name in declarations {
            use std::fmt::Write as _;
            writeln!(out, "export type {{ {name} }} from \"./{rel}\";")
                .expect("writing to a String cannot fail");
        }
        files.push(format!("{rel}.ts"));
    }
    files.push("index.ts".to_owned());

    std::fs::write(base.join("index.ts"), out)?;
    Ok(files)
}

/// Collect `(relative path without extension, declared type names)` for every
/// generated `.ts` file below `dir`.
fn scan(dir: &Path, base: &Path, out: &mut Vec<(String, Vec<String>)>) -> Result<(), ExportError> {
    let mut entries: Vec<std::fs::DirEntry> = std::fs::read_dir(dir)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(std::fs::DirEntry::file_name);

    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            scan(&path, base, out)?;
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("ts")
            && path.file_name().and_then(|name| name.to_str()) != Some("index.ts")
        {
            let source = std::fs::read_to_string(&path)?;
            let declarations: Vec<String> = source
                .lines()
                .filter_map(declared_name)
                .map(str::to_owned)
                .collect();
            if declarations.is_empty() {
                continue;
            }
            let rel = path
                .strip_prefix(base)
                .expect("scanned path is below the base directory")
                .with_extension("")
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, declarations));
        }
    }
    Ok(())
}

/// `export type ItemType = ...` → `ItemType` (also accepts `interface`/`enum`).
fn declared_name(line: &str) -> Option<&str> {
    let rest = line
        .strip_prefix("export type ")
        .or_else(|| line.strip_prefix("export interface "))
        .or_else(|| line.strip_prefix("export enum "))?;
    let name = rest.split([' ', '=', '<', '{', ';']).next()?;
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn read(rel: &str) -> String {
        fs::read_to_string(Path::new(GENERATED_DIR).join(rel))
            .unwrap_or_else(|err| panic!("cannot read generated/{rel}: {err}"))
    }

    fn sample_item(id: &str) -> ItemSummary {
        ItemSummary {
            id: id.to_owned(),
            title: "示例".to_owned(),
            item_type: ItemType::Note,
            format: Some("markdown".to_owned()),
            tags: vec!["a".to_owned()],
            category: None,
            security_level: SecurityLevel::Normal,
            cloud_policy: CloudPolicy::LocalOnly,
            created_at: chrono::DateTime::parse_from_rfc3339("2026-01-02T03:04:05Z")
                .unwrap()
                .with_timezone(&Utc),
            updated_at: chrono::DateTime::parse_from_rfc3339("2026-01-02T03:04:05Z")
                .unwrap()
                .with_timezone(&Utc),
            revision: 3,
        }
    }

    fn api_error() -> ApiError {
        ApiError {
            code: "validation_error".to_owned(),
            message: "标题不能为空".to_owned(),
            details: serde_json::json!({ "field": "title" }),
        }
    }

    /// Regenerates the bindings and pins the mapping decisions the README states.
    #[test]
    fn generated_bindings_are_current() {
        let mut files = export_bindings().expect("export must succeed");
        files.sort();

        for expected in [
            "AgentEvent.ts",
            "ApiError.ts",
            "CloudPolicy.ts",
            "CommandResult.ts",
            "ItemNode.ts",
            "ItemSummary.ts",
            "ItemType.ts",
            "NumericBoundary.ts",
            "SecurityLevel.ts",
            "ToolStatus.ts",
            "index.ts",
            "serde_json/JsonValue.ts",
        ] {
            assert!(
                files.iter().any(|file| file == expected),
                "generated/{expected} missing, got {files:?}"
            );
        }

        // Struct: camelCase, Option -> | null, Vec -> Array<T>, DateTime -> string.
        let item = read("ItemSummary.ts");
        for needle in [
            "id: string",
            "itemType: ItemType",
            "format: string | null",
            "category: string | null",
            "tags: Array<string>",
            "securityLevel: SecurityLevel",
            "cloudPolicy: CloudPolicy",
            "createdAt: string",
            "updatedAt: string",
            "revision: number",
        ] {
            assert!(
                item.contains(needle),
                "ItemSummary.ts must contain `{needle}`:\n{item}"
            );
        }

        // String enums become literal unions of the serde names.
        let item_type = read("ItemType.ts");
        let declaration = item_type
            .lines()
            .find(|line| line.starts_with("export type ItemType"))
            .expect("ItemType.ts must declare ItemType");
        assert_eq!(
            declaration.trim_end_matches(';'),
            "export type ItemType = \"note\" | \"document\" | \"webpage\" | \"image\" | \"audio\" | \"video\" | \"file\" | \"other\""
        );

        // Tagged enum: snake_case tag values, camelCase payload fields.
        let event = read("AgentEvent.ts");
        for needle in [
            "\"start\"",
            "\"delta\"",
            "\"tool\"",
            "\"done\"",
            "\"cancelled\"",
            "runId: string",
            "status: ToolStatus",
        ] {
            assert!(
                event.contains(needle),
                "AgentEvent.ts must contain `{needle}`:\n{event}"
            );
        }
        assert_eq!(
            event.matches("{ \"type\":").count(),
            5,
            "AgentEvent.ts should be a 5-member union:\n{event}"
        );

        // Nullable nesting.
        let node = read("ItemNode.ts");
        assert!(
            node.contains("parent: ItemNode | null"),
            "ItemNode.ts must expose the nullable recursion:\n{node}"
        );

        // The command envelope stays generic.
        let envelope = read("CommandResult.ts");
        for needle in [
            "CommandResult<T>",
            "{ \"status\": \"ok\", data: T,",
            "{ \"status\": \"err\", error: ApiError,",
        ] {
            assert!(
                envelope.contains(needle),
                "CommandResult.ts must contain `{needle}`:\n{envelope}"
            );
        }

        // serde_json::Value -> JsonValue, and no `any` anywhere.
        let error = read("ApiError.ts");
        assert!(
            error.contains("details: JsonValue"),
            "ApiError.ts must map serde_json::Value to JsonValue:\n{error}"
        );
        assert!(
            error.contains("import type { JsonValue } from \"./serde_json/JsonValue\";"),
            "ApiError.ts must import JsonValue:\n{error}"
        );

        for file in &files {
            let source = read(file);
            for line in source.lines() {
                let has_any = line
                    .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .any(|word| word == "any");
                assert!(!has_any, "generated/{file} contains `any`: {line}");
            }
        }
    }

    /// `u64`/`i64` default to `bigint`; f64 and the smaller ints are `number`.
    #[test]
    fn large_integers_default_to_bigint() {
        let cfg = Config::new();
        assert_eq!(<u64 as TS>::inline(&cfg), "bigint");
        assert_eq!(<i64 as TS>::inline(&cfg), "bigint");
        assert_eq!(<u32 as TS>::inline(&cfg), "number");
        assert_eq!(<f64 as TS>::inline(&cfg), "number");
        assert_eq!(<String as TS>::inline(&cfg), "string");
        assert_eq!(<Option<String> as TS>::inline(&cfg), "string | null");
        assert_eq!(<Vec<String> as TS>::inline(&cfg), "Array<string>");
    }

    /// The global switch exists, but it is environment driven — the README
    /// recommends per-field `#[ts(type = "number")]` instead.
    #[test]
    fn large_integer_switch_is_global() {
        let cfg = Config::new().with_large_int("number");
        assert_eq!(<u64 as TS>::inline(&cfg), "number");
        assert_eq!(<i64 as TS>::inline(&cfg), "number");
    }

    /// serde decides the wire shape; the assertions below are the same names the
    /// generated TypeScript has to use (camelCase fields, snake_case tags).
    #[test]
    fn serde_wire_names_are_camel_case() {
        let item = sample_item("item-1");
        let json = serde_json::to_value(&item).expect("ItemSummary serializes");
        assert!(json.get("itemType").is_some(), "{json}");
        assert!(json.get("item_type").is_none(), "{json}");
        assert_eq!(json["itemType"], "note");
        assert_eq!(json["format"], "markdown");
        assert_eq!(json["category"], serde_json::Value::Null);
        assert_eq!(json["createdAt"], "2026-01-02T03:04:05Z");
        assert_eq!(json["revision"], 3);

        let started = serde_json::to_value(AgentEvent::Start {
            run_id: "run-1".to_owned(),
        })
        .expect("AgentEvent serializes");
        assert_eq!(started["type"], "start");
        assert_eq!(started["runId"], "run-1", "variant fields must be camelCase");

        let cancelled =
            serde_json::to_value(AgentEvent::Cancelled).expect("unit variant serializes");
        assert_eq!(cancelled, serde_json::json!({ "type": "cancelled" }));

        let tool = serde_json::to_value(AgentEvent::Tool {
            name: "search".to_owned(),
            status: ToolStatus::Ok,
        })
        .expect("AgentEvent serializes");
        assert_eq!(tool["type"], "tool");
        assert_eq!(tool["status"], "ok");

        // The envelope uses `status` as its discriminant, not `type`.
        let ok = serde_json::to_value(CommandResult::Ok {
            data: sample_item("item-9"),
        })
        .expect("CommandResult serializes");
        assert_eq!(ok["status"], "ok");
        assert_eq!(ok["data"]["itemType"], "note");

        let err = serde_json::to_value(CommandResult::<ItemSummary>::Err { error: api_error() })
            .expect("CommandResult serializes");
        assert_eq!(err["status"], "err");
        assert_eq!(err["error"]["code"], "validation_error");
    }

    /// Field-level serde attributes from `dto.rs` (`#[serde(rename = "type")]`,
    /// `skip_serializing_if = "Option::is_none"`) must survive into the binding.
    ///
    /// Two findings pinned here:
    ///
    /// * a field-level `rename` is mirrored (`job_type` → `type`);
    /// * `skip_serializing_if` alone is **not** enough: the key disappears from
    ///   the JSON, but ts-rs still emits `itemTitle: string | null`, i.e. it
    ///   claims the key is always present. `#[ts(optional)]` is required to get
    ///   the honest `itemTitle?: string`. This is the one silent-drift trap this
    ///   spike found, so it gets its own assertion.
    ///
    /// Kept test-only: it is a mapping check, not part of the exported contract.
    #[test]
    fn serde_field_renames_and_optional_fields_are_mirrored() {
        #[derive(Debug, Serialize, TS)]
        #[serde(rename_all = "camelCase")]
        struct JobRef {
            id: String,
            #[serde(rename = "type")]
            job_type: String,
            #[serde(skip_serializing_if = "Option::is_none")]
            #[ts(optional)]
            item_title: Option<String>,
        }

        let ts = JobRef::export_to_string(&Config::new()).expect("JobRef renders");
        assert!(ts.contains("id: string"), "{ts}");
        assert!(ts.contains("type: string"), "field-level rename lost:\n{ts}");
        assert!(
            ts.contains("itemTitle?: string"),
            "`#[ts(optional)]` must produce an optional property:\n{ts}"
        );

        // Without `#[ts(optional)]` the key is still declared as always present.
        #[derive(Debug, Serialize, TS)]
        #[serde(rename_all = "camelCase")]
        struct JobRefWithoutOptional {
            #[serde(skip_serializing_if = "Option::is_none")]
            item_title: Option<String>,
        }
        let naive = JobRefWithoutOptional::export_to_string(&Config::new())
            .expect("JobRefWithoutOptional renders");
        assert!(
            naive.contains("itemTitle: string | null"),
            "expected the trap to be reproduced:\n{naive}"
        );

        // And serde really omits the key, which is why the trap matters.
        let json = serde_json::to_value(JobRef {
            id: "job-1".to_owned(),
            job_type: "parse".to_owned(),
            item_title: None,
        })
        .expect("JobRef serializes");
        assert_eq!(json["type"], "parse");
        assert!(json.get("itemTitle").is_none(), "{json}");
    }

    /// The nullable self-reference survives serde and keeps its depth.
    #[test]
    fn self_referential_option_survives_serde() {
        let node = ItemNode {
            item: sample_item("leaf"),
            parent: Some(Box::new(ItemNode {
                item: sample_item("root"),
                parent: None,
            })),
        };
        let json = serde_json::to_value(&node).expect("ItemNode serializes");
        assert_eq!(json["item"]["id"], "leaf");
        assert_eq!(json["parent"]["item"]["id"], "root");
        assert_eq!(json["parent"]["parent"], serde_json::Value::Null);
    }
}
