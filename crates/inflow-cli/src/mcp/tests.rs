use std::collections::BTreeSet;

use inflow_core::{CloudPolicy, IwCore, SecurityLevel};
use inflow_testkit::TempDataDir;
use serde_json::{json, Value};

use super::{
    budget::{fit, json_size, truncate_field_to_fit, truncate_nested_text_to_fit},
    inputs::{
        InfoAskInput, InfoCaptureInput, InfoEntitySearchInput, InfoFolderEntriesInput,
        InfoGetInput, InfoItemInput, InfoJobDetailsInput, InfoJobStatusInput,
        InfoNarrativesListInput, InfoPipelineSettingsUpdateInput, InfoSearchInput, InfoUpdateInput,
        InfoViewImageInput, MemoryFindInput, MemoryOverviewInput, MemoryReadInput,
    },
    policy::{
        policy_from_flags, McpFlags, McpPolicy, MemoryScope, INFO_TOOL_NAMES, MEMORY_ENTRY_KEYS,
        MEMORY_READ_SCOPE, MIN_OUTPUT_CHARS,
    },
    tools::McpTools,
    wire::strip_job_error_messages,
};

struct Fixture {
    _dir: TempDataDir,
    core: IwCore,
}

fn fixture() -> Fixture {
    let dir = TempDataDir::new();
    let core = IwCore::open(Some(dir.path())).expect("open the core");
    Fixture { _dir: dir, core }
}

fn error_code(payload: &Value) -> &str {
    payload["error"]["code"]
        .as_str()
        .unwrap_or_else(|| panic!("structured error code missing: {payload}"))
}

fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let pairs: Vec<(String, String)> = pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect();
    move |name| {
        pairs
            .iter()
            .find(|(key, _value)| key == name)
            .map(|(_key, value)| value.clone())
    }
}

// ------------------------------------------------------------------
// Policy
// ------------------------------------------------------------------

#[test]
fn policy_defaults_match_the_python_contract() {
    let policy = McpPolicy::default();
    assert!(policy.allow_read);
    assert!(!policy.allow_write);
    assert!(!policy.allow_ask);
    assert!(!policy.allow_llm);
    assert_eq!(policy.max_output_chars, 16_000);
    assert_eq!(policy.max_text_chars, 8_000);
    assert_eq!(policy.max_search_limit, 20);
    assert!(policy.memory_scopes.is_empty());
    assert!(!policy.allows_memory_read());
    assert!(!policy.allows_memory_write());
    policy.validate().expect("defaults validate");
}

#[test]
fn policy_validation_rejects_out_of_range_budgets() {
    let mut policy = McpPolicy {
        max_output_chars: MIN_OUTPUT_CHARS - 1,
        ..McpPolicy::default()
    };
    let error = policy.validate().expect_err("budget below the floor");
    assert_eq!(error.code().as_str(), "validation_error");
    assert_eq!(error.details()["field"], "max_output_chars");

    policy.max_output_chars = MIN_OUTPUT_CHARS;
    policy.max_search_limit = 0;
    let error = policy.validate().expect_err("zero search limit");
    assert_eq!(error.details()["field"], "max_search_limit");

    policy.max_search_limit = 101;
    assert!(policy.validate().is_err());
    policy.max_search_limit = 100;
    assert!(policy.validate().is_ok());
}

#[test]
fn memory_scopes_are_explicit_and_independent() {
    assert_eq!(
        MemoryScope::parse(" memory:read ").expect("read scope"),
        MemoryScope::Read
    );
    assert_eq!(
        MemoryScope::parse("memory:write").expect("write scope"),
        MemoryScope::Write
    );
    assert!(MemoryScope::parse("memory:admin").is_err());
    assert!(MemoryScope::parse("info:read").is_err());

    let default = McpPolicy::default();
    assert!(!default.allows_memory_read());
    assert!(!default.allows_memory_write());

    let read = default.clone().with_memory_scope(MemoryScope::Read);
    assert!(read.allows_memory_read());
    assert!(!read.allows_memory_write());

    let write = default.with_memory_scope(MemoryScope::Write);
    assert!(!write.allows_memory_read());
    assert!(write.allows_memory_write());
}

#[test]
fn cli_flags_and_environment_merge_into_the_policy() {
    let defaults = McpFlags::default();
    let policy = policy_from_flags(&defaults, env(&[])).expect("default policy");
    assert!(policy.allow_read);
    assert!(!policy.allow_write);
    assert!(!policy.allow_ask);
    assert!(!policy.allow_llm);
    assert!(!policy.allows_memory_read());

    let enabled = policy_from_flags(
        &defaults,
        env(&[
            ("INFOWORLD_MCP_ALLOW_WRITE", " TRUE "),
            ("INFOWORLD_MCP_ALLOW_ASK", "yes"),
            ("INFOWORLD_MCP_ALLOW_LLM", "On"),
            ("INFOWORLD_MCP_ALLOW_MEMORY_READ", "1"),
        ]),
    )
    .expect("environment grants");
    assert!(enabled.allow_write);
    assert!(enabled.allow_ask);
    assert!(enabled.allow_llm);
    assert!(enabled.allows_memory_read());
    assert!(!enabled.allows_memory_write());

    let disabled = policy_from_flags(
        &defaults,
        env(&[
            ("INFOWORLD_MCP_ALLOW_WRITE", "0"),
            ("INFOWORLD_MCP_ALLOW_ASK", "false"),
            ("INFOWORLD_MCP_ALLOW_LLM", ""),
        ]),
    )
    .expect("non-truthy environment");
    assert!(!disabled.allow_write);
    assert!(!disabled.allow_ask);
    assert!(!disabled.allow_llm);

    let flags = McpFlags {
        allow_read: false,
        allow_write: true,
        ..McpFlags::default()
    };
    let no_read_writer = policy_from_flags(&flags, env(&[])).expect("write without read");
    assert!(!no_read_writer.allow_read);
    assert!(no_read_writer.allow_write);

    let write_scope = policy_from_flags(
        &defaults,
        env(&[("INFOWORLD_MCP_ALLOW_MEMORY_WRITE", "true")]),
    )
    .expect("write scope");
    assert!(write_scope.allows_memory_write());
    assert!(!write_scope.allows_memory_read());

    let flags = McpFlags {
        allow_read: false,
        allow_memory_read: true,
        ..McpFlags::default()
    };
    let memory_only = policy_from_flags(&flags, env(&[])).expect("memory scope");
    assert!(!memory_only.allow_read);
    assert!(memory_only.allows_memory_read());

    let flags = McpFlags {
        max_output_chars: 100,
        ..McpFlags::default()
    };
    let error = policy_from_flags(&flags, env(&[])).expect_err("invalid budget");
    assert_eq!(error.code().as_str(), "validation_error");
    assert_eq!(error.details()["field"], "max_output_chars");
}

// ------------------------------------------------------------------
// Default deny / structured refusals
// ------------------------------------------------------------------

#[test]
fn tools_are_deny_by_default_and_writes_do_not_land() {
    let fixture = fixture();
    let tools = McpTools::new(&fixture.core, McpPolicy::default());

    let capture = tools.info_capture(InfoCaptureInput {
        text: Some("must not be written".to_owned()),
        ..InfoCaptureInput::default()
    });
    assert_eq!(error_code(&capture), "write_not_allowed");
    assert_eq!(capture["error"]["details"]["operation"], "info_capture");
    assert_eq!(capture["error"]["details"]["scope"], "write");

    let update = tools.info_update(InfoUpdateInput {
        item_id: "00000000-0000-0000-0000-000000000000".to_owned(),
        expected_revision: 1,
        ..InfoUpdateInput::default()
    });
    assert_eq!(error_code(&update), "write_not_allowed");
    assert_eq!(fixture.core.list(10, 0).expect("list items").len(), 0);

    let ask = tools.info_ask(InfoAskInput {
        question: "anything".to_owned(),
        ..InfoAskInput::default()
    });
    assert_eq!(error_code(&ask), "ask_not_allowed");

    let status = tools.memory_status();
    assert_eq!(error_code(&status), "memory_scope_not_allowed");
    assert_eq!(status["error"]["details"]["scope"], MEMORY_READ_SCOPE);
    for payload in [
        tools.memory_overview(MemoryOverviewInput::default()),
        tools.memory_find(MemoryFindInput::default()),
        tools.memory_read(MemoryReadInput {
            reference: "iwmem1.unknown".to_owned(),
            ..MemoryReadInput::default()
        }),
    ] {
        assert_eq!(error_code(&payload), "memory_scope_not_allowed");
    }

    // Info reads stay available with the default policy.
    let search = tools.info_search(InfoSearchInput {
        query: "alpha".to_owned(),
        ..InfoSearchInput::default()
    });
    assert_eq!(search["ok"], true);
    let get = tools.info_get(InfoGetInput {
        item_id: "00000000-0000-0000-0000-000000000000".to_owned(),
        ..InfoGetInput::default()
    });
    assert_eq!(error_code(&get), "item_not_found");
    assert!(!get
        .to_string()
        .contains(fixture._dir.path().to_string_lossy().as_ref()));
}

#[test]
fn no_read_blocks_reads_but_not_writes() {
    let fixture = fixture();
    let policy = McpPolicy {
        allow_read: false,
        allow_write: true,
        ..McpPolicy::default()
    };
    let tools = McpTools::new(&fixture.core, policy);

    let capture = tools.info_capture(InfoCaptureInput {
        text: Some("write despite no read".to_owned()),
        ..InfoCaptureInput::default()
    });
    assert_eq!(capture["ok"], true);

    let search = tools.info_search(InfoSearchInput {
        query: "alpha".to_owned(),
        ..InfoSearchInput::default()
    });
    assert_eq!(error_code(&search), "read_not_allowed");
    let get = tools.info_get(InfoGetInput {
        item_id: "00000000-0000-0000-0000-000000000000".to_owned(),
        ..InfoGetInput::default()
    });
    assert_eq!(error_code(&get), "read_not_allowed");
    let jobs = tools.info_job_status(InfoJobStatusInput::default());
    assert_eq!(error_code(&jobs), "read_not_allowed");
    let ask = tools.info_ask(InfoAskInput {
        question: "anything".to_owned(),
        ..InfoAskInput::default()
    });
    assert_eq!(error_code(&ask), "read_not_allowed");
}

// ------------------------------------------------------------------
// Info tool round trips
// ------------------------------------------------------------------

#[test]
fn info_capture_search_get_and_update_round_trip() {
    let fixture = fixture();
    let policy = McpPolicy {
        allow_write: true,
        allow_ask: true,
        ..McpPolicy::default()
    };
    let tools = McpTools::new(&fixture.core, policy);

    let captured = tools.info_capture(InfoCaptureInput {
        text: Some("readable alpha body".to_owned()),
        title: Some("Read Alpha".to_owned()),
        ..InfoCaptureInput::default()
    });
    assert_eq!(captured["ok"], true);
    assert_eq!(captured["captured"], "text");
    assert_eq!(captured["item"]["title"], "Read Alpha");
    assert_eq!(captured["item"]["security_level"], "normal");
    assert_eq!(captured["sources"][0]["kind"], "text");
    assert!(captured["sources"][0]["uri"]
        .as_str()
        .unwrap_or_default()
        .starts_with("inline:"));
    let item_id = captured["item_id"]
        .as_str()
        .expect("captured item id")
        .to_owned();

    let found = tools.info_search(InfoSearchInput {
        query: "alpha".to_owned(),
        ..InfoSearchInput::default()
    });
    assert_eq!(found["ok"], true);
    assert_eq!(found["count"], 1);
    assert_eq!(found["results"][0]["item_id"], item_id.as_str());
    assert_eq!(found["results"][0]["title"], "Read Alpha");
    assert_eq!(found["results"][0]["kind"], "note");
    assert!(found["results"][0]["snippet"].is_string());
    assert!(found["results"][0]["match"].is_object());
    assert!(found["results"][0].get("document_id").is_none());
    assert!(found["results"][0].get("chunk_id").is_none());
    assert!(found["results"][0].get("sources").is_none());
    assert!(found["results"][0].get("source_locator").is_none());

    let detail = tools.info_get(InfoGetInput {
        item_id: item_id.clone(),
        ..InfoGetInput::default()
    });
    assert_eq!(detail["ok"], true);
    assert_eq!(detail["item"]["title"], "Read Alpha");
    assert_eq!(detail["item"]["format"], "text");
    assert_eq!(detail["document"]["text"], "readable alpha body");
    assert_eq!(detail["document"]["text_truncated"], false);
    assert_eq!(
        detail["document"]["total_chars"],
        "readable alpha body".chars().count()
    );
    assert_eq!(detail["document"]["offset"], 0);
    assert!(detail["document"].get("next_offset").is_none());
    assert_eq!(detail["revision"], 1);
    assert_eq!(detail["sources"][0]["kind"], "text");

    let metadata_only = tools.info_get(InfoGetInput {
        item_id: item_id.clone(),
        include_text: Some(false),
        ..InfoGetInput::default()
    });
    assert_eq!(metadata_only["document"]["text"], "");
    assert_eq!(metadata_only["document"]["text_truncated"], false);

    let short_policy = McpPolicy {
        max_text_chars: 8,
        ..McpPolicy::default()
    };
    let short_tools = McpTools::new(&fixture.core, short_policy);
    let short = short_tools.info_get(InfoGetInput {
        item_id: item_id.clone(),
        max_text_chars: Some(100),
        ..InfoGetInput::default()
    });
    assert_eq!(short["document"]["text"], "readable");
    assert_eq!(short["document"]["text_truncated"], true);
    assert_eq!(short["document"]["next_offset"], 8);
    let page2 = short_tools.info_get(InfoGetInput {
        item_id: item_id.clone(),
        offset: Some(8),
        max_text_chars: Some(100),
        ..InfoGetInput::default()
    });
    assert_eq!(page2["document"]["text"], " alpha b");
    assert_eq!(page2["document"]["offset"], 8);
    assert_eq!(page2["document"]["next_offset"], 16);
    let bad_offset = short_tools.info_get(InfoGetInput {
        item_id: item_id.clone(),
        offset: Some(-1),
        ..InfoGetInput::default()
    });
    assert_eq!(error_code(&bad_offset), "validation_error");
    assert_eq!(bad_offset["error"]["details"]["field"], "offset");
    let negative = short_tools.info_get(InfoGetInput {
        item_id: item_id.clone(),
        max_text_chars: Some(-1),
        ..InfoGetInput::default()
    });
    assert_eq!(error_code(&negative), "validation_error");
    assert_eq!(negative["error"]["details"]["field"], "max_text_chars");

    let updated = tools.info_update(InfoUpdateInput {
        item_id: item_id.clone(),
        expected_revision: 1,
        title: Some("Read Alpha 2".to_owned()),
        ..InfoUpdateInput::default()
    });
    assert_eq!(updated["ok"], true);
    assert_eq!(updated["revision"], 2);
    assert_eq!(updated["item"]["title"], "Read Alpha 2");

    let stale = tools.info_update(InfoUpdateInput {
        item_id: item_id.clone(),
        expected_revision: 1,
        title: Some("stale".to_owned()),
        ..InfoUpdateInput::default()
    });
    assert_eq!(error_code(&stale), "revision_conflict");

    let no_fields = tools.info_update(InfoUpdateInput {
        item_id: item_id.clone(),
        expected_revision: 2,
        ..InfoUpdateInput::default()
    });
    assert_eq!(error_code(&no_fields), "validation_error");
    assert_eq!(no_fields["error"]["details"]["field"], "title");

    let jobs = fixture
        .core
        .list_jobs(None, Some(&item_id), 10, 0)
        .expect("list jobs");
    let job_id = jobs["jobs"][0]["id"]
        .as_str()
        .expect("capture job id")
        .to_owned();
    let by_job = tools.info_job_status(InfoJobStatusInput {
        job_id: Some(job_id.clone()),
        ..InfoJobStatusInput::default()
    });
    assert_eq!(by_job["ok"], true);
    assert_eq!(by_job["count"], 1);
    assert_eq!(by_job["jobs"][0]["id"], job_id.as_str());
    let by_item = tools.info_job_status(InfoJobStatusInput {
        item_id: Some(item_id.clone()),
        ..InfoJobStatusInput::default()
    });
    assert_eq!(by_item["ok"], true);
    assert!(by_item["jobs"]
        .as_array()
        .expect("jobs array")
        .iter()
        .any(|job| job["id"] == job_id.as_str()));
    let both = tools.info_job_status(InfoJobStatusInput {
        job_id: Some(job_id),
        item_id: Some(item_id),
        ..InfoJobStatusInput::default()
    });
    assert_eq!(error_code(&both), "validation_error");
    assert_eq!(both["error"]["details"]["field"], "job_id");
    let missing_job = tools.info_job_status(InfoJobStatusInput {
        job_id: Some("00000000-0000-0000-0000-000000000000".to_owned()),
        ..InfoJobStatusInput::default()
    });
    assert_eq!(error_code(&missing_job), "job_not_found");
}

#[test]
fn info_capture_validation_and_secret_rejection() {
    let fixture = fixture();
    let policy = McpPolicy {
        allow_write: true,
        ..McpPolicy::default()
    };
    let tools = McpTools::new(&fixture.core, policy);

    let both = tools.info_capture(InfoCaptureInput {
        text: Some("x".to_owned()),
        url: Some("https://example.com".to_owned()),
        ..InfoCaptureInput::default()
    });
    assert_eq!(error_code(&both), "validation_error");
    assert_eq!(both["error"]["details"]["field"], "text");

    let neither = tools.info_capture(InfoCaptureInput::default());
    assert_eq!(error_code(&neither), "validation_error");
    assert_eq!(neither["error"]["details"]["field"], "text");

    let ftp = tools.info_capture(InfoCaptureInput {
        url: Some("ftp://example.com/file".to_owned()),
        ..InfoCaptureInput::default()
    });
    assert_eq!(error_code(&ftp), "invalid_url");

    let empty_url = tools.info_capture(InfoCaptureInput {
        url: Some(String::new()),
        ..InfoCaptureInput::default()
    });
    assert_eq!(error_code(&empty_url), "invalid_url");

    let empty_text = tools.info_capture(InfoCaptureInput {
        text: Some("   ".to_owned()),
        ..InfoCaptureInput::default()
    });
    assert_eq!(error_code(&empty_text), "validation_error");

    let secret = tools.info_capture(InfoCaptureInput {
        text: Some("password".to_owned()),
        security_level: Some("secret".to_owned()),
        ..InfoCaptureInput::default()
    });
    assert_eq!(error_code(&secret), "secret_not_supported");
    assert_eq!(secret["error"]["details"]["field"], "security_level");
    assert_eq!(fixture.core.list(10, 0).expect("list items").len(), 0);

    let private = tools.info_capture(InfoCaptureInput {
        text: Some("private note".to_owned()),
        security_level: Some("private".to_owned()),
        ..InfoCaptureInput::default()
    });
    assert_eq!(private["ok"], true);
    assert_eq!(private["item"]["security_level"], "private");

    let url = tools.info_capture(InfoCaptureInput {
        url: Some("https://example.com/page".to_owned()),
        ..InfoCaptureInput::default()
    });
    assert_eq!(url["ok"], true);
    assert_eq!(url["captured"], "url");
    assert_eq!(url["sources"][0]["kind"], "url");
}

#[test]
fn info_ask_requires_ask_and_llm_capabilities() {
    let fixture = fixture();
    let default_tools = McpTools::new(&fixture.core, McpPolicy::default());
    let denied = default_tools.info_ask(InfoAskInput {
        question: "anything".to_owned(),
        ..InfoAskInput::default()
    });
    assert_eq!(error_code(&denied), "ask_not_allowed");

    let policy = McpPolicy {
        allow_ask: true,
        ..McpPolicy::default()
    };
    let tools = McpTools::new(&fixture.core, policy);
    let auto = tools.info_ask(InfoAskInput {
        question: "anything".to_owned(),
        ..InfoAskInput::default()
    });
    assert_eq!(auto["ok"], true);
    assert_eq!(auto["mode"], "extractive");

    let llm = tools.info_ask(InfoAskInput {
        question: "anything".to_owned(),
        mode: Some("llm".to_owned()),
        ..InfoAskInput::default()
    });
    assert_eq!(error_code(&llm), "llm_not_allowed");
    assert_eq!(llm["error"]["details"]["scope"], "llm");

    // With the llm capability granted but no provider configured, the core
    // reports the stable llm_unavailable code instead of fabricating text.
    let llm_policy = McpPolicy {
        allow_ask: true,
        allow_llm: true,
        ..McpPolicy::default()
    };
    let llm_tools = McpTools::new(&fixture.core, llm_policy);
    let unavailable = llm_tools.info_ask(InfoAskInput {
        question: "anything".to_owned(),
        mode: Some("llm".to_owned()),
        ..InfoAskInput::default()
    });
    assert_eq!(error_code(&unavailable), "llm_unavailable");

    let bad_mode = tools.info_ask(InfoAskInput {
        question: "anything".to_owned(),
        mode: Some("bogus".to_owned()),
        ..InfoAskInput::default()
    });
    assert_eq!(error_code(&bad_mode), "validation_error");
    assert_eq!(bad_mode["error"]["details"]["field"], "mode");

    let bad_limit = tools.info_ask(InfoAskInput {
        question: "anything".to_owned(),
        limit: Some(0),
        ..InfoAskInput::default()
    });
    assert_eq!(error_code(&bad_limit), "validation_error");
    assert_eq!(bad_limit["error"]["details"]["field"], "limit");
}

// ------------------------------------------------------------------
// Persistent-memory tools
// ------------------------------------------------------------------

#[test]
fn memory_find_read_and_status_round_trip() {
    let fixture = fixture();
    let created = fixture
        .core
        .memory_upsert(
            "note",
            "Mcp memory note",
            "Persistent memory body for MCP",
            None,
            None,
            None,
            None,
        )
        .expect("upsert memory entry");
    let entry_id = created["entry_id"].as_str().expect("entry id").to_owned();

    let policy = McpPolicy::default().with_memory_scope(MemoryScope::Read);
    let tools = McpTools::new(&fixture.core, policy);

    let found = tools.memory_find(MemoryFindInput {
        query: Some("Mcp memory note".to_owned()),
        ..MemoryFindInput::default()
    });
    assert_eq!(found["ok"], true);
    assert_eq!(found["count"], 1);
    assert_eq!(found["audience"], "local");
    let entry = &found["entries"][0];
    let keys: BTreeSet<&str> = entry
        .as_object()
        .expect("entry object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, MEMORY_ENTRY_KEYS.into_iter().collect());
    assert_eq!(entry["entry_id"], entry_id.as_str());
    assert_eq!(entry["status"], "active");
    assert_eq!(entry["kind"], "note");
    assert_eq!(entry["title"], "Mcp memory note");
    assert!(entry.get("content").is_none());
    let reference = entry["ref"].as_str().expect("opaque ref").to_owned();

    let empty = tools.memory_find(MemoryFindInput {
        kind: Some("preference".to_owned()),
        ..MemoryFindInput::default()
    });
    assert_eq!(empty["count"], 0);
    let bad_limit = tools.memory_find(MemoryFindInput {
        limit: Some(0),
        ..MemoryFindInput::default()
    });
    assert_eq!(error_code(&bad_limit), "validation_error");
    assert_eq!(bad_limit["error"]["details"]["field"], "limit");

    let read = tools.memory_read(MemoryReadInput {
        reference: reference.clone(),
        ..MemoryReadInput::default()
    });
    assert_eq!(read["ok"], true);
    assert_eq!(read["ref"], reference.as_str());
    assert_eq!(read["current"], true);
    assert_eq!(read["revision"], 1);
    assert_eq!(read["offset"], 0);
    assert_eq!(read["next_offset"], Value::Null);
    assert_eq!(read["content"], "Persistent memory body for MCP");
    assert_eq!(read["entry"]["content_length"], 30);
    assert!(read["entry"].get("content").is_none());

    let page = tools.memory_read(MemoryReadInput {
        reference: reference.clone(),
        offset: Some(11),
        limit: Some(6),
    });
    assert_eq!(page["content"], "memory");
    assert_eq!(page["next_offset"], 17);

    let invalid = tools.memory_read(MemoryReadInput {
        reference: "iwmem1.unknown".to_owned(),
        ..MemoryReadInput::default()
    });
    assert_eq!(error_code(&invalid), "memory_invalid_ref");

    let blank = tools.memory_read(MemoryReadInput {
        reference: "   ".to_owned(),
        ..MemoryReadInput::default()
    });
    assert_eq!(error_code(&blank), "validation_error");
    assert_eq!(blank["error"]["details"]["field"], "ref");

    let bad_offset = tools.memory_read(MemoryReadInput {
        reference,
        offset: Some(-1),
        ..MemoryReadInput::default()
    });
    assert_eq!(error_code(&bad_offset), "validation_error");
    assert_eq!(bad_offset["error"]["details"]["field"], "offset");

    let status = tools.memory_status();
    assert_eq!(status["ok"], true);
    assert!(status["schema_version"].is_number());
    assert!(status["jobs"].is_object());
    let rendered = status.to_string();
    assert!(!rendered.contains("error_message"));
    assert!(!rendered.contains(fixture._dir.path().to_string_lossy().as_ref()));

    let overview = tools.memory_overview(MemoryOverviewInput::default());
    assert_eq!(overview["ok"], true);
    assert_eq!(overview["read_mode"], "snapshot");
    assert_eq!(overview["state"], "bootstrap");
    let live = tools.memory_overview(MemoryOverviewInput {
        read_mode: Some("live".to_owned()),
        ..MemoryOverviewInput::default()
    });
    assert_eq!(live["ok"], true);
    assert_eq!(live["read_mode"], "live");
    let bad_mode = tools.memory_overview(MemoryOverviewInput {
        read_mode: Some("cloud".to_owned()),
        ..MemoryOverviewInput::default()
    });
    assert_eq!(error_code(&bad_mode), "validation_error");
    assert_eq!(bad_mode["error"]["details"]["field"], "read_mode");

    let write_only = McpTools::new(
        &fixture.core,
        McpPolicy::default().with_memory_scope(MemoryScope::Write),
    );
    assert_eq!(
        error_code(&write_only.memory_status()),
        "memory_scope_not_allowed"
    );
}

#[test]
fn memory_status_payload_drops_free_text_job_errors() {
    let mut payload = json!({
        "counts": {"entries": 0},
        "jobs": {
            "memory_rebuild": {
                "queued": 0,
                "failed": 1,
                "latest": {
                    "error_code": "memory_invalid_query",
                    "error_message": "boom C:\\Users\\someone\\data",
                },
            },
        },
    });
    strip_job_error_messages(&mut payload);
    assert_eq!(
        payload["jobs"]["memory_rebuild"]["latest"],
        json!({"error_code": "memory_invalid_query"})
    );
}

// ------------------------------------------------------------------
// Output budget
// ------------------------------------------------------------------

#[test]
fn output_budget_truncates_a_long_item_detail() {
    let fixture = fixture();
    let policy = McpPolicy {
        allow_write: true,
        max_output_chars: 700,
        ..McpPolicy::default()
    };
    let tools = McpTools::new(&fixture.core, policy);
    let captured = tools.info_capture(InfoCaptureInput {
        text: Some("x".repeat(5_000)),
        ..InfoCaptureInput::default()
    });
    let item_id = captured["item_id"]
        .as_str()
        .expect("captured item id")
        .to_owned();
    let result = tools.info_get(InfoGetInput {
        item_id,
        ..InfoGetInput::default()
    });
    assert_eq!(result["ok"], true);
    assert!(json_size(&result) <= 700, "{}", json_size(&result));
    assert_eq!(result["output_truncated"], true);
    let text = result["document"]["text"].as_str().unwrap_or_default();
    assert!(text.chars().count() < 5_000);
}

#[test]
fn output_budget_truncates_a_long_memory_read() {
    let fixture = fixture();
    fixture
        .core
        .memory_upsert(
            "note",
            "Long memory",
            &"x".repeat(4_000),
            None,
            None,
            None,
            None,
        )
        .expect("upsert long memory");
    let found = fixture
        .core
        .memory_find(&json!({"query": "Long memory"}))
        .expect("find long memory");
    let reference = found["entries"][0]["ref"]
        .as_str()
        .expect("opaque ref")
        .to_owned();
    let policy = McpPolicy {
        max_output_chars: 800,
        ..McpPolicy::default().with_memory_scope(MemoryScope::Read)
    };
    let tools = McpTools::new(&fixture.core, policy);
    let result = tools.memory_read(MemoryReadInput {
        reference,
        ..MemoryReadInput::default()
    });
    assert_eq!(result["ok"], true);
    assert!(json_size(&result) <= 800, "{}", json_size(&result));
    assert_eq!(result["output_truncated"], true);
    let content = result["content"].as_str().unwrap_or_default();
    assert!(content.chars().count() < 4_000);
}

#[test]
fn output_budget_drops_search_tail_and_updates_count() {
    let payload = json!({
        "ok": true,
        "query": "needle",
        "mode": "hybrid",
        "count": 20,
        "results": (0..20)
            .map(|index| json!({
                "item_id": format!("0190a5c0-7a3b-7c1d-8e2f-0123456789{index:02}"),
                "document_id": "0190a5c0-7a3b-7c1d-8e2f-0123456789ab",
                "chunk_id": "0190a5c0-7a3b-7c1d-8e2f-0123456789ac",
                "title": "title",
                "snippet": "y".repeat(200),
            }))
            .collect::<Vec<Value>>(),
        "degraded": false,
    });
    let fitted = fit(payload, 400);
    assert!(json_size(&fitted) <= 400);
    assert_eq!(fitted["output_truncated"], true);
    let results = fitted["results"].as_array().expect("results array");
    assert!(results.len() < 20);
    assert_eq!(fitted["count"], results.len());
}

#[test]
fn content_and_document_truncation_set_their_flags() {
    let mut container = json!({
        "ok": true,
        "ref": "iwmem1.example",
        "content": "z".repeat(2_000),
        "entry": {"entry_id": "0190a5c0-7a3b-7c1d-8e2f-0123456789ab"},
    });
    truncate_field_to_fit(&mut container, "content", 300);
    assert!(json_size(&container) <= 300);
    assert_eq!(container["content_truncated"], true);

    let mut detail = json!({
        "ok": true,
        "item_id": "0190a5c0-7a3b-7c1d-8e2f-0123456789ab",
        "document": {
            "document_id": "0190a5c0-7a3b-7c1d-8e2f-0123456789ac",
            "text": "w".repeat(2_000),
            "text_truncated": false,
        },
    });
    truncate_nested_text_to_fit(&mut detail, "document", "text", 300);
    assert!(json_size(&detail) <= 300);
    assert_eq!(detail["document"]["text_truncated"], true);
    assert!(
        detail["document"]["text"]
            .as_str()
            .unwrap_or_default()
            .chars()
            .count()
            < 2_000
    );

    // The smallest fallback still returns a valid JSON envelope.
    let huge = json!({
        "ok": true,
        "item_id": "0190a5c0-7a3b-7c1d-8e2f-0123456789ab",
        "payload": "q".repeat(10_000),
    });
    let minimal = fit(huge, MIN_OUTPUT_CHARS);
    assert!(json_size(&minimal) <= MIN_OUTPUT_CHARS);
    assert_eq!(minimal["output_truncated"], true);
}

// ------------------------------------------------------------------
// Job details, pipeline settings, narratives and relations
// ------------------------------------------------------------------

const UNKNOWN_ID: &str = "00000000-0000-0000-0000-000000000000";

#[test]
fn new_read_tools_are_registered_and_deny_reads_when_disabled() {
    assert_eq!(INFO_TOOL_NAMES.len(), 16);
    for name in [
        "info_job_details",
        "info_pipeline_settings_get",
        "info_pipeline_settings_update",
        "info_narratives_list",
        "info_narratives_for_item",
        "info_relations_for_item",
        "info_entity_search",
        "info_folder_entries",
        "info_view_image",
        "info_subscriptions_list",
    ] {
        assert!(INFO_TOOL_NAMES.contains(&name), "missing {name}");
    }

    let fixture = fixture();
    let no_read = McpTools::new(
        &fixture.core,
        McpPolicy {
            allow_read: false,
            allow_write: true,
            ..McpPolicy::default()
        },
    );
    for payload in [
        no_read.info_job_details(InfoJobDetailsInput {
            job_id: UNKNOWN_ID.to_owned(),
        }),
        no_read.info_pipeline_settings_get(),
        no_read.info_narratives_list(InfoNarrativesListInput::default()),
        no_read.info_narratives_for_item(InfoItemInput {
            item_id: UNKNOWN_ID.to_owned(),
        }),
        no_read.info_relations_for_item(InfoItemInput {
            item_id: UNKNOWN_ID.to_owned(),
        }),
        no_read.info_entity_search(InfoEntitySearchInput {
            query: "预算".to_owned(),
            kind: "category".to_owned(),
            limit: None,
        }),
        no_read.info_folder_entries(InfoFolderEntriesInput {
            item_id: UNKNOWN_ID.to_owned(),
            ..InfoFolderEntriesInput::default()
        }),
        no_read
            .info_view_image(InfoViewImageInput {
                item_id: UNKNOWN_ID.to_owned(),
                ..InfoViewImageInput::default()
            })
            .structured,
        no_read.info_subscriptions_list(),
    ] {
        assert_eq!(error_code(&payload), "read_not_allowed");
    }

    let write_denied = McpTools::new(&fixture.core, McpPolicy::default());
    let update = write_denied.info_pipeline_settings_update(InfoPipelineSettingsUpdateInput {
        settings: Value::Null,
    });
    assert_eq!(error_code(&update), "write_not_allowed");
    assert_eq!(
        update["error"]["details"]["operation"],
        "info_pipeline_settings_update"
    );
    assert_eq!(update["error"]["details"]["scope"], "write");
}

#[test]
fn job_details_cover_pipeline_and_non_pipeline_jobs() {
    let fixture = fixture();
    let tools = McpTools::new(
        &fixture.core,
        McpPolicy {
            allow_write: true,
            ..McpPolicy::default()
        },
    );
    let captured = tools.info_capture(InfoCaptureInput {
        text: Some("任务详情的虚构正文。".to_owned()),
        title: Some("任务详情".to_owned()),
        ..InfoCaptureInput::default()
    });
    assert_eq!(captured["ok"], true);
    let item_id = captured["item_id"]
        .as_str()
        .expect("captured item id")
        .to_owned();

    let jobs = fixture
        .core
        .list_jobs(None, Some(&item_id), 10, 0)
        .expect("list jobs");
    let jobs = jobs["jobs"].as_array().expect("jobs array");
    let job_id_of = |job_type: &str| -> String {
        jobs.iter()
            .find(|job| job["type"] == job_type)
            .and_then(|job| job["id"].as_str())
            .unwrap_or_else(|| panic!("a {job_type} job: {jobs:?}"))
            .to_owned()
    };
    let embed_id = job_id_of("embed_document");
    let pipeline_id = job_id_of("process_pipeline");

    // A non-pipeline job still returns the full task-center row, with no
    // pipeline projection.
    let embed = tools.info_job_details(InfoJobDetailsInput {
        job_id: embed_id.clone(),
    });
    assert_eq!(embed["ok"], true);
    assert!(embed["pipeline"].is_null(), "no projection: {embed}");
    let job = &embed["job"];
    let keys: BTreeSet<&str> = job
        .as_object()
        .expect("job object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        [
            "id",
            "itemId",
            "itemTitle",
            "type",
            "status",
            "progress",
            "attempts",
            "maxAttempts",
            "errorCode",
            "errorMessage",
            "createdAt",
            "updatedAt",
            "startedAt",
            "finishedAt",
            "nextAttemptAt",
        ]
        .into_iter()
        .collect()
    );
    assert_eq!(job["id"], embed_id.as_str());
    assert_eq!(job["itemId"], item_id.as_str());
    assert_eq!(job["type"], "embed_document");
    assert_eq!(job["status"], "queued");
    assert!(job["createdAt"]
        .as_str()
        .is_some_and(|value| chrono::DateTime::parse_from_rfc3339(value).is_ok()));

    // The pipeline projection only exists once a worker claimed the job;
    // the in-process pass records five stage attempts and durable logs.
    fixture.core.process_jobs(usize::MAX).expect("worker pass");
    let details = tools.info_job_details(InfoJobDetailsInput {
        job_id: pipeline_id.clone(),
    });
    assert_eq!(details["ok"], true, "pipeline details: {details}");
    let pipeline = &details["pipeline"];
    assert!(pipeline.is_object(), "pipeline projection: {details}");
    assert_eq!(pipeline["jobId"], pipeline_id.as_str());
    assert_eq!(pipeline["itemId"], item_id.as_str());
    assert_eq!(pipeline["status"], "succeeded");
    assert_eq!(pipeline["stages"].as_array().map(Vec::len), Some(5));
    assert!(pipeline["stages"][0]["stageId"].is_string());
    assert!(pipeline["stages"][0]["attempt"].is_number());
    assert!(!pipeline["logs"].as_array().expect("logs").is_empty());
    assert!(pipeline["logs"][0]["event"].is_string());

    let invalid = tools.info_job_details(InfoJobDetailsInput {
        job_id: "not-an-id".to_owned(),
    });
    assert_eq!(error_code(&invalid), "validation_error");
    assert_eq!(invalid["error"]["details"]["field"], "job_id");
    let unknown = tools.info_job_details(InfoJobDetailsInput {
        job_id: UNKNOWN_ID.to_owned(),
    });
    assert_eq!(error_code(&unknown), "job_not_found");
}

#[test]
fn pipeline_settings_round_trip_and_strict_validation() {
    let fixture = fixture();
    let tools = McpTools::new(
        &fixture.core,
        McpPolicy {
            allow_write: true,
            ..McpPolicy::default()
        },
    );

    let initial = tools.info_pipeline_settings_get();
    assert_eq!(initial["ok"], true);
    assert_eq!(initial["settings"]["version"], 1);
    assert_eq!(initial["settings"]["enabled"], true);
    assert_eq!(
        initial["settings"]["stages"].as_array().map(Vec::len),
        Some(5)
    );
    assert_eq!(initial["definitions"].as_array().map(Vec::len), Some(5));
    assert_eq!(initial["definitions"][0]["id"], "semantic_classification");
    assert_eq!(initial["definitions"][1]["ordinal"], 20);
    assert_eq!(
        initial["definitions"][4]["id"], "folder_synthesis",
        "the fifth built-in stage is folder synthesis"
    );

    let before = initial["settings"].clone();
    let mut updated = before.clone();
    updated["enabled"] = json!(false);
    updated["stages"][1]["enabled"] = json!(false);
    updated["stages"][0]["options"]["max_tags"] = json!(5);
    let applied =
        tools.info_pipeline_settings_update(InfoPipelineSettingsUpdateInput { settings: updated });
    assert_eq!(applied["ok"], true, "settings update: {applied}");
    assert_eq!(applied["settings"]["enabled"], false);
    assert_eq!(applied["settings"]["stages"][1]["enabled"], false);
    assert_eq!(
        applied["settings"]["stages"][0]["options"]["max_tags"].as_f64(),
        Some(5.0)
    );
    let persisted = tools.info_pipeline_settings_get();
    assert_eq!(persisted["settings"], applied["settings"]);

    // Unknown stage, unknown option, wrong kind and out-of-range values are
    // rejected by the core, and every rejection writes nothing.
    let mut unknown_stage = persisted["settings"].clone();
    unknown_stage["stages"]
        .as_array_mut()
        .expect("stages array")
        .push(json!({"id": "unknown_stage", "enabled": true, "options": {}}));
    let rejected = tools.info_pipeline_settings_update(InfoPipelineSettingsUpdateInput {
        settings: unknown_stage,
    });
    assert_eq!(error_code(&rejected), "validation_error");

    let mut unknown_option = persisted["settings"].clone();
    unknown_option["stages"][0]["options"]["bogus_option"] = json!(true);
    let rejected = tools.info_pipeline_settings_update(InfoPipelineSettingsUpdateInput {
        settings: unknown_option,
    });
    assert_eq!(error_code(&rejected), "validation_error");

    let mut wrong_kind = persisted["settings"].clone();
    wrong_kind["stages"][0]["options"]["max_tags"] = json!(true);
    let rejected = tools.info_pipeline_settings_update(InfoPipelineSettingsUpdateInput {
        settings: wrong_kind,
    });
    assert_eq!(error_code(&rejected), "validation_error");

    let mut out_of_range = persisted["settings"].clone();
    out_of_range["stages"][0]["options"]["max_tags"] = json!(99);
    let rejected = tools.info_pipeline_settings_update(InfoPipelineSettingsUpdateInput {
        settings: out_of_range,
    });
    assert_eq!(error_code(&rejected), "validation_error");

    // A structural type error returns a fixed message and never echoes the
    // supplied value.
    let mut wrong_type = persisted["settings"].clone();
    wrong_type["enabled"] = json!("leak-marker");
    let rejected = tools.info_pipeline_settings_update(InfoPipelineSettingsUpdateInput {
        settings: wrong_type,
    });
    assert_eq!(error_code(&rejected), "validation_error");
    assert_eq!(rejected["error"]["details"]["field"], "settings");
    assert_eq!(
        rejected["error"]["message"],
        "settings must match the pipeline settings contract"
    );
    assert!(!rejected.to_string().contains("leak-marker"), "{rejected}");

    assert_eq!(
        tools.info_pipeline_settings_get()["settings"],
        persisted["settings"]
    );
}

#[test]
fn narratives_and_relations_are_readable_and_validate_items() {
    let fixture = fixture();
    let tools = McpTools::new(
        &fixture.core,
        McpPolicy {
            allow_write: true,
            ..McpPolicy::default()
        },
    );

    let empty = tools.info_narratives_list(InfoNarrativesListInput::default());
    assert_eq!(empty["ok"], true);
    assert_eq!(empty["count"], 0);
    assert_eq!(empty["limit"], 20);
    assert_eq!(empty["offset"], 0);
    assert_eq!(empty["narratives"], json!([]));

    let first = tools.info_capture(InfoCaptureInput {
        text: Some("叙事与关联的虚构正文甲。".to_owned()),
        title: Some("叙事关联甲".to_owned()),
        ..InfoCaptureInput::default()
    });
    let second = tools.info_capture(InfoCaptureInput {
        text: Some("叙事与关联的虚构正文乙。".to_owned()),
        title: Some("叙事关联乙".to_owned()),
        ..InfoCaptureInput::default()
    });
    assert_eq!(first["ok"], true);
    assert_eq!(second["ok"], true);
    let first_id = first["item_id"].as_str().expect("first item id").to_owned();
    let second_id = second["item_id"]
        .as_str()
        .expect("second item id")
        .to_owned();

    // Both notes are processed locally (no model): the rule-based relation
    // stage links them by their shared category, while no narrative is
    // fabricated.
    fixture.core.process_jobs(usize::MAX).expect("worker pass");

    let narratives = tools.info_narratives_for_item(InfoItemInput {
        item_id: first_id.clone(),
    });
    assert_eq!(narratives["ok"], true);
    assert_eq!(narratives["item_id"], first_id.as_str());
    assert_eq!(narratives["count"], 0);
    assert_eq!(narratives["narratives"], json!([]));

    let relations = tools.info_relations_for_item(InfoItemInput {
        item_id: first_id.clone(),
    });
    assert_eq!(relations["ok"], true, "relations: {relations}");
    assert_eq!(relations["item_id"], first_id.as_str());
    assert_eq!(relations["count"], 1);
    let relation = &relations["relations"][0];
    let mut endpoints = [first_id.clone(), second_id.clone()];
    endpoints.sort();
    assert_eq!(relation["from_item_id"], endpoints[0].as_str());
    assert_eq!(relation["to_item_id"], endpoints[1].as_str());
    assert_eq!(relation["kind"], "related_to");
    assert_eq!(relation["origin"], "pipeline");
    assert!(relation["score"]
        .as_f64()
        .is_some_and(|score| (score - 0.4).abs() < 1e-9));
    assert!(relation["created_at"].is_string());

    // The other endpoint sees the same edge.
    let mirrored = tools.info_relations_for_item(InfoItemInput {
        item_id: second_id.clone(),
    });
    assert_eq!(mirrored["count"], 1);
    assert_eq!(mirrored["relations"][0]["id"], relation["id"]);

    let bad_limit = tools.info_narratives_list(InfoNarrativesListInput {
        limit: Some(0),
        offset: None,
    });
    assert_eq!(error_code(&bad_limit), "validation_error");
    assert_eq!(bad_limit["error"]["details"]["field"], "limit");
    let too_many = tools.info_narratives_list(InfoNarrativesListInput {
        limit: Some(201),
        offset: None,
    });
    assert_eq!(error_code(&too_many), "validation_error");
    let bad_offset = tools.info_narratives_list(InfoNarrativesListInput {
        limit: None,
        offset: Some(-1),
    });
    assert_eq!(error_code(&bad_offset), "validation_error");
    assert_eq!(bad_offset["error"]["details"]["field"], "offset");
    let too_far = tools.info_narratives_list(InfoNarrativesListInput {
        limit: None,
        offset: Some(1_000_001),
    });
    assert_eq!(error_code(&too_far), "validation_error");
    let far = tools.info_narratives_list(InfoNarrativesListInput {
        limit: Some(1),
        offset: Some(1_000_000),
    });
    assert_eq!(far["ok"], true);
    assert_eq!(far["count"], 0);

    let invalid = tools.info_narratives_for_item(InfoItemInput {
        item_id: "not-an-id".to_owned(),
    });
    assert_eq!(error_code(&invalid), "validation_error");
    assert_eq!(invalid["error"]["details"]["field"], "item_id");
    let invalid_relation = tools.info_relations_for_item(InfoItemInput {
        item_id: "not-an-id".to_owned(),
    });
    assert_eq!(error_code(&invalid_relation), "validation_error");
    assert_eq!(invalid_relation["error"]["details"]["field"], "item_id");
    let unknown_narrative = tools.info_narratives_for_item(InfoItemInput {
        item_id: UNKNOWN_ID.to_owned(),
    });
    assert_eq!(error_code(&unknown_narrative), "item_not_found");
    let unknown_relation = tools.info_relations_for_item(InfoItemInput {
        item_id: UNKNOWN_ID.to_owned(),
    });
    assert_eq!(error_code(&unknown_relation), "item_not_found");
}

#[test]
fn entity_search_ranks_entities_and_keeps_the_trimmed_shape() {
    let fixture = fixture();
    let tools = McpTools::new(&fixture.core, McpPolicy::default());

    // An empty corpus still answers: no hits, no provider identity leaked.
    let empty = tools.info_entity_search(InfoEntitySearchInput {
        query: "预算".to_owned(),
        kind: "category".to_owned(),
        limit: None,
    });
    assert_eq!(empty["ok"], true, "empty entity search: {empty}");
    assert_eq!(empty["query"], "预算");
    assert_eq!(empty["kind"], "category");
    assert_eq!(empty["total"], 0);
    assert_eq!(empty["hits"], json!([]));
    for hidden in ["provider_id", "model", "dimensions", "degraded"] {
        assert!(empty.get(hidden).is_none(), "{hidden} must stay hidden");
    }

    // Real pipeline output: give one note a category and a tag, let the
    // pipeline write the entity vectors, then search them back.
    let captured = fixture
        .core
        .capture_text(inflow_core::dto::CaptureTextInput {
            text: "预算复盘与成本控制的虚构正文。".to_owned(),
            title: Some("预算复盘".to_owned()),
            item_type: None,
            security_level: None,
            cloud_policy: None,
            source_app: None,
            metadata: None,
        })
        .expect("capture the entity fixture");
    let item_id = captured.item.id.clone();
    let mut patch = serde_json::Map::new();
    patch.insert("category".to_owned(), json!("预算管理"));
    patch.insert("tags".to_owned(), json!(["成本控制"]));
    fixture
        .core
        .update_item(&item_id, 1, &patch)
        .expect("categorize the fixture");
    fixture.core.process_jobs(usize::MAX).expect("worker pass");

    let found = tools.info_entity_search(InfoEntitySearchInput {
        query: "预算".to_owned(),
        kind: "category".to_owned(),
        limit: None,
    });
    assert_eq!(found["ok"], true, "category search: {found}");
    assert_eq!(found["kind"], "category");
    assert_eq!(found["total"], 1);
    let hits = found["hits"].as_array().expect("hits");
    assert_eq!(hits.len(), 1, "one live category: {hits:?}");
    let hit = &hits[0];
    let mut keys: Vec<&str> = hit
        .as_object()
        .expect("hit object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        ["item_count", "key", "kind", "score", "summary", "title"]
    );
    assert_eq!(hit["kind"], "category");
    assert_eq!(hit["key"], "预算管理");
    assert_eq!(hit["title"], "预算管理");
    assert!(hit["summary"].is_null());
    assert_eq!(hit["item_count"], 1);
    let score = hit["score"].as_f64().expect("score");
    assert!(score.is_finite());
    assert_eq!(
        score,
        (score * 1000.0).round() / 1000.0,
        "the score keeps three decimal places"
    );

    // The kind is case-insensitive and the tag vectors are ranked too.
    let tag = tools.info_entity_search(InfoEntitySearchInput {
        query: "成本".to_owned(),
        kind: "TAG".to_owned(),
        limit: Some(20),
    });
    assert_eq!(tag["ok"], true, "tag search: {tag}");
    assert_eq!(tag["kind"], "tag");
    assert_eq!(tag["hits"][0]["key"], "成本控制");

    // No narrative exists yet: an empty page is a success, not an error.
    let narrative = tools.info_entity_search(InfoEntitySearchInput {
        query: "预算".to_owned(),
        kind: "narrative".to_owned(),
        limit: Some(1),
    });
    assert_eq!(narrative["ok"], true);
    assert_eq!(narrative["kind"], "narrative");
    assert_eq!(narrative["hits"], json!([]));

    // Validation: unknown kind, out-of-range limit and blank query.
    let bad_kind = tools.info_entity_search(InfoEntitySearchInput {
        query: "预算".to_owned(),
        kind: "item".to_owned(),
        limit: None,
    });
    assert_eq!(error_code(&bad_kind), "validation_error");
    assert_eq!(bad_kind["error"]["details"]["field"], "kind");
    assert_eq!(bad_kind["error"]["operation"], "info_entity_search");
    for limit in [-1, 0, 21] {
        let bad_limit = tools.info_entity_search(InfoEntitySearchInput {
            query: "预算".to_owned(),
            kind: "category".to_owned(),
            limit: Some(limit),
        });
        assert_eq!(error_code(&bad_limit), "validation_error");
        assert_eq!(bad_limit["error"]["details"]["field"], "limit");
        assert_eq!(bad_limit["error"]["details"]["max"], 20);
    }
    let blank = tools.info_entity_search(InfoEntitySearchInput {
        query: "   ".to_owned(),
        kind: "category".to_owned(),
        limit: None,
    });
    assert_eq!(error_code(&blank), "invalid_query");
}

#[test]
fn search_enriches_folders_respects_5500_cap_and_lists_folder_entries() {
    let fixture = fixture();
    let workspace = TempDataDir::new();
    let folder = workspace.path().join("DesignVault");
    std::fs::create_dir_all(folder.join("docs")).expect("mkdir docs");
    std::fs::create_dir_all(folder.join("assets")).expect("mkdir assets");
    std::fs::write(
        folder.join("docs/architecture.md"),
        "# Visual Architecture\nSystem overview with keyword mcpvaultmarker.\n",
    )
    .expect("write doc");
    let png = include_bytes!("../../../inflow-parsing/tests/fixtures/images/zh_text.png");
    std::fs::write(folder.join("assets/blueprint.png"), png).expect("write png");

    let captured_folder = fixture
        .core
        .capture_path(folder.to_string_lossy().as_ref(), None)
        .expect("capture folder");
    fixture.core.process_jobs(16).expect("scan folder");

    // Seed several verbose notes so info_search stays strictly under the 5500-char MCP cap.
    let tools = McpTools::new(&fixture.core, McpPolicy::default());
    for i in 0..10 {
        fixture
            .core
            .capture_text(inflow_core::dto::CaptureTextInput {
                text: format!("mcpvaultmarker note {i} {}", "detail ".repeat(120)),
                title: Some(format!("Vault Note {i}")),
                item_type: None,
                security_level: None,
                cloud_policy: None,
                source_app: None,
                metadata: None,
            })
            .expect("capture note");
    }

    let search = tools.info_search(InfoSearchInput {
        query: "mcpvaultmarker".to_owned(),
        limit: Some(20),
        ..InfoSearchInput::default()
    });
    assert_eq!(search["ok"], true, "search failed: {search}");
    assert!(
        json_size(&search) <= 5_500,
        "mcp search must fit 5500 chars"
    );

    let folder_search = tools.info_search(InfoSearchInput {
        query: "DesignVault".to_owned(),
        limit: Some(5),
        ..InfoSearchInput::default()
    });
    assert_eq!(folder_search["ok"], true);
    let folder_hit = folder_search["results"]
        .as_array()
        .expect("results array")
        .iter()
        .find(|hit| hit["item_id"] == captured_folder.item.id)
        .expect("folder hit present");
    assert_eq!(folder_hit["kind"], "folder");
    assert!(folder_hit["source"]
        .as_str()
        .unwrap_or_default()
        .starts_with("folder:"));
    assert!(folder_hit["folder"]["total_files"].as_u64().unwrap_or(0) >= 2);
    assert!(folder_hit["previews"].is_array());
    assert!(folder_hit.get("document_id").is_none());
    assert!(folder_hit.get("chunk_id").is_none());

    let listed = tools.info_folder_entries(InfoFolderEntriesInput {
        item_id: captured_folder.item.id.clone(),
        query: Some("blueprint".to_owned()),
        ..InfoFolderEntriesInput::default()
    });
    assert_eq!(listed["ok"], true, "folder entries failed: {listed}");
    assert_eq!(listed["total"], 1);
    assert_eq!(listed["entries"][0]["name"], "blueprint.png");
    assert_eq!(listed["entries"][0]["has_preview"], true);
}

#[test]
fn info_view_image_serves_bounded_jpeg_and_blocks_local_only_and_secret() {
    let fixture = fixture();
    let workspace = TempDataDir::new();
    let png = include_bytes!("../../../inflow-parsing/tests/fixtures/images/zh_text.png");

    let cloud_path = workspace.path().join("public_chart.png");
    std::fs::write(&cloud_path, png).expect("write public png");
    let cloud_item = fixture
        .core
        .capture_file(inflow_core::dto::CaptureFileInput {
            cloud_policy: Some(inflow_core::CloudPolicy::CloudAllowed),
            ..inflow_core::dto::CaptureFileInput::new(cloud_path.to_string_lossy().to_string())
        })
        .expect("capture cloud image");

    let local_path = workspace.path().join("private_receipt.png");
    std::fs::write(&local_path, png).expect("write local png");
    let local_item = fixture
        .core
        .capture_file(inflow_core::dto::CaptureFileInput {
            cloud_policy: Some(inflow_core::CloudPolicy::LocalOnly),
            ..inflow_core::dto::CaptureFileInput::new(local_path.to_string_lossy().to_string())
        })
        .expect("capture local image");

    let secret_item = fixture
        .core
        .capture_secret(inflow_core::dto::CaptureSecretInput {
            description: "secret photo token".to_owned(),
            secret: "sk-mcp-secret".to_owned(),
            title: Some("Secret Vault".to_owned()),
            security_level: None,
            cloud_policy: None,
        })
        .expect("capture secret");

    let tools = McpTools::new(&fixture.core, McpPolicy::default());

    let outcome = tools.info_view_image(InfoViewImageInput {
        item_id: cloud_item.item.id.clone(),
        entry_id: None,
        detail: Some("low".to_owned()),
    });
    assert_eq!(
        outcome.structured["ok"], true,
        "view failed: {}",
        outcome.structured
    );
    assert!(outcome.structured.get("base64_data").is_none());
    let img = outcome.image.expect("binary image attachment");
    assert_eq!(img.media_type, "image/jpeg");
    assert!(img.byte_len > 0 && img.byte_len <= 80 * 1024);
    assert!(!img.base64_data.is_empty());

    // info_get masks local_only previews in MCP (allow_local_only = false).
    let local_detail = tools.info_get(InfoGetInput {
        item_id: local_item.item.id.clone(),
        ..InfoGetInput::default()
    });
    assert_eq!(local_detail["ok"], true);
    assert!(local_detail.get("previews").is_none());
    assert_eq!(local_detail["preview_unavailable_reason"], "local_only");

    // info_view_image refuses local_only and secret items.
    let denied_local = tools.info_view_image(InfoViewImageInput {
        item_id: local_item.item.id,
        entry_id: None,
        detail: None,
    });
    assert!(denied_local.image.is_none());
    assert_eq!(error_code(&denied_local.structured), "security_violation");

    let denied_secret = tools.info_view_image(InfoViewImageInput {
        item_id: secret_item.item.id,
        entry_id: None,
        detail: None,
    });
    assert!(denied_secret.image.is_none());
    assert_eq!(error_code(&denied_secret.structured), "security_violation");
}

#[test]
fn info_subscriptions_list_returns_metadata_and_redacts_secrets_and_privacy_config() {
    let fixture = fixture();
    let token = "super-secret-sub-token-xyz";
    let secret_url = "https://private-intranet.example.com/secret-weekly.xml";
    let include_kw = "classified-project";
    let exclude_kw = "internal-noise";
    let category = "SensitiveCategory";
    let tag = "sensitive-tag";

    let config: inflow_core::dto::SubscriptionFeedConfigDto = serde_json::from_value(json!({
        "url": secret_url,
        "allowPrivateNetwork": true,
        "filters": {
            "includeKeywords": [include_kw],
            "excludeKeywords": [exclude_kw],
        }
    }))
    .expect("feed config");
    let created = fixture
        .core
        .create_subscription(inflow_core::dto::CreateSubscriptionInput {
            kind: inflow_core::dto::SubscriptionKind::RssAtom,
            name: "Weekly Dispatch".to_owned(),
            config: Some(config),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: Some(inflow_core::dto::SubscriptionCredentialInput::HttpBearer {
                header_name: None,
                token: token.to_owned(),
            }),
            poll_interval_sec: Some(900),
            security_level: Some(SecurityLevel::Private),
            cloud_policy: Some(CloudPolicy::LocalOnly),
            default_category: Some(category.to_owned()),
            default_tags: vec![tag.to_owned()],
            auto_pipeline_mode: Some(inflow_core::dto::SubscriptionAutoPipelineMode::LocalOnly),
            max_items_per_sync: Some(25),
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .expect("create subscription");

    let tools = McpTools::new(&fixture.core, McpPolicy::default());
    let payload = tools.info_subscriptions_list();
    assert_eq!(payload["ok"], true, "{payload}");
    assert_eq!(payload["count"], 1);
    assert_eq!(payload["runtime"]["total_subscriptions"], 1);
    let sub_obj = payload["subscriptions"][0]
        .as_object()
        .expect("subscription summary object");
    assert_eq!(sub_obj["id"], created.id);
    assert_eq!(sub_obj["name"], "Weekly Dispatch");
    assert_eq!(sub_obj["kind"], "rss_atom");
    assert_eq!(sub_obj["enabled"], true);
    assert_eq!(sub_obj["status"], "active");
    assert_eq!(sub_obj["ingested_count"], 0);
    assert_eq!(sub_obj["consecutive_failures"], 0);

    for forbidden_key in [
        "config",
        "url",
        "filters",
        "includeKeywords",
        "excludeKeywords",
        "securityLevel",
        "security_level",
        "cloudPolicy",
        "cloud_policy",
        "defaultCategory",
        "default_category",
        "defaultTags",
        "default_tags",
        "autoPipelineMode",
        "auto_pipeline_mode",
        "pollIntervalSec",
        "poll_interval_sec",
        "maxItemsPerSync",
        "max_items_per_sync",
        "credentialConfigured",
        "credential_configured",
        "lastErrorMessage",
        "last_error_message",
        "latestRun",
        "latest_run",
    ] {
        assert!(
            !sub_obj.contains_key(forbidden_key),
            "MCP subscription summary must not expose `{forbidden_key}`: {sub_obj:?}"
        );
    }

    let encoded = serde_json::to_string(&payload).expect("serialize");
    for sensitive in [
        token,
        secret_url,
        include_kw,
        exclude_kw,
        category,
        tag,
        "local_only",
        "private",
    ] {
        assert!(
            !encoded.contains(sensitive),
            "MCP subscription output must never expose `{sensitive}`: {encoded}"
        );
    }
}

#[test]
fn info_subscriptions_list_redacts_email_imap_host_mailboxes_credentials_and_filters() {
    let fixture = fixture();
    let app_pass = "imap-app-password-super-secret";
    let imap_user = "private-reader@internal.example";
    let imap_host = "mail.internal-secret.example";
    let mailbox_name = "Board-Minutes";
    let allow_sender = "boss@internal-secret.example";
    let block_sender = "spammer@noise.example";
    let include_kw = "merge-brief";
    let exclude_kw = "off-topic-chatter";

    let email_config: inflow_core::dto::SubscriptionEmailConfigDto =
        serde_json::from_value(json!({
            "host": imap_host,
            "port": 993,
            "security": "tls",
            "mailboxes": [mailbox_name],
            "allowPrivateNetwork": true,
            "filters": {
                "includeKeywords": [include_kw],
                "excludeKeywords": [exclude_kw],
                "allowedSenders": [allow_sender],
                "blockedSenders": [block_sender],
                "requireListUnsubscribe": true,
            },
            "presetId": "qq",
        }))
        .expect("email config");

    let created = fixture
        .core
        .create_subscription(inflow_core::dto::CreateSubscriptionInput {
            kind: inflow_core::dto::SubscriptionKind::EmailImap,
            name: "Board Mailbox".to_owned(),
            config: None,
            email_config: Some(email_config),
            web_page_config: None,
            local_maildir_config: None,
            credential: Some(
                inflow_core::dto::SubscriptionCredentialInput::ImapPassword {
                    username: imap_user.to_owned(),
                    password: app_pass.to_owned(),
                },
            ),
            poll_interval_sec: Some(600),
            security_level: Some(SecurityLevel::Private),
            cloud_policy: Some(CloudPolicy::LocalOnly),
            default_category: Some("ConfidentialMail".to_owned()),
            default_tags: vec!["board-secret-tag".to_owned()],
            auto_pipeline_mode: Some(inflow_core::dto::SubscriptionAutoPipelineMode::LocalOnly),
            max_items_per_sync: Some(20),
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .expect("create email subscription");

    let tools = McpTools::new(&fixture.core, McpPolicy::default());
    let payload = tools.info_subscriptions_list();
    assert_eq!(payload["ok"], true, "{payload}");
    assert_eq!(payload["count"], 1);
    let sub_obj = payload["subscriptions"][0]
        .as_object()
        .expect("subscription summary object");
    assert_eq!(sub_obj["id"], created.id);
    assert_eq!(sub_obj["name"], "Board Mailbox");
    assert_eq!(sub_obj["kind"], "email_imap");

    for forbidden_key in [
        "emailConfig",
        "email_config",
        "host",
        "port",
        "mailboxes",
        "filters",
        "allowedSenders",
        "blockedSenders",
        "credential",
        "username",
        "password",
        "securityLevel",
        "cloudPolicy",
        "lastErrorMessage",
    ] {
        assert!(
            !sub_obj.contains_key(forbidden_key),
            "MCP email subscription summary must not expose `{forbidden_key}`: {sub_obj:?}"
        );
    }

    let encoded = serde_json::to_string(&payload).expect("serialize");
    for sensitive in [
        app_pass,
        imap_user,
        imap_host,
        mailbox_name,
        allow_sender,
        block_sender,
        include_kw,
        exclude_kw,
        "ConfidentialMail",
        "board-secret-tag",
    ] {
        assert!(
            !encoded.contains(sensitive),
            "MCP subscription output must never leak `{sensitive}`: {encoded}"
        );
    }
}

#[test]
fn info_subscriptions_list_redacts_webpage_and_local_maildir_details() {
    let fixture = fixture();
    let web_url = "https://private-changelog.internal.example/v2/releases";
    let web_selector = "#secret-release-notes";
    let web_exclude = ".internal-ad-rail";
    let web_kw = "super-confidential-web-kw";

    let maildir_dir = TempDataDir::new();
    let maildir_path = maildir_dir.path().to_string_lossy().to_string();
    let maildir_sender = "ceo-brief@internal.example";
    let maildir_kw = "maildir-restricted-kw";

    let web_cfg: inflow_core::dto::SubscriptionWebPageConfigDto = serde_json::from_value(json!({
        "url": web_url,
        "cssSelector": web_selector,
        "excludeSelectors": [web_exclude],
        "allowPrivateNetwork": true,
        "filters": { "includeKeywords": [web_kw] },
    }))
    .expect("webpage config");

    let maildir_cfg: inflow_core::dto::SubscriptionLocalMaildirConfigDto =
        serde_json::from_value(json!({
            "rootPath": maildir_path,
            "lookbackDays": 14,
            "filters": {
                "allowedSenders": [maildir_sender],
                "includeKeywords": [maildir_kw],
            },
        }))
        .expect("maildir config");

    let created_web = fixture
        .core
        .create_subscription(inflow_core::dto::CreateSubscriptionInput {
            kind: inflow_core::dto::SubscriptionKind::WebPage,
            name: "Internal Release Watch".to_owned(),
            config: None,
            email_config: None,
            web_page_config: Some(web_cfg),
            local_maildir_config: None,
            credential: Some(inflow_core::dto::SubscriptionCredentialInput::HttpBearer {
                header_name: None,
                token: "web-watch-secret-bearer".to_owned(),
            }),
            poll_interval_sec: Some(3600),
            security_level: Some(SecurityLevel::Private),
            cloud_policy: Some(CloudPolicy::LocalOnly),
            default_category: Some("ConfidentialWeb".to_owned()),
            default_tags: vec!["web-secret-tag".to_owned()],
            auto_pipeline_mode: Some(inflow_core::dto::SubscriptionAutoPipelineMode::LocalOnly),
            max_items_per_sync: None,
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .expect("create webpage subscription");

    let created_maildir = fixture
        .core
        .create_subscription(inflow_core::dto::CreateSubscriptionInput {
            kind: inflow_core::dto::SubscriptionKind::LocalMaildir,
            name: "Local Mail Archive".to_owned(),
            config: None,
            email_config: None,
            web_page_config: None,
            local_maildir_config: Some(maildir_cfg),
            credential: None,
            poll_interval_sec: Some(600),
            security_level: Some(SecurityLevel::Private),
            cloud_policy: Some(CloudPolicy::LocalOnly),
            default_category: Some("ConfidentialLocalMail".to_owned()),
            default_tags: vec!["maildir-secret-tag".to_owned()],
            auto_pipeline_mode: Some(inflow_core::dto::SubscriptionAutoPipelineMode::LocalOnly),
            max_items_per_sync: None,
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .expect("create maildir subscription");

    let tools = McpTools::new(&fixture.core, McpPolicy::default());
    let payload = tools.info_subscriptions_list();
    assert_eq!(payload["ok"], true, "{payload}");
    assert_eq!(payload["count"], 2);
    let subs = payload["subscriptions"].as_array().expect("subs array");
    assert!(subs
        .iter()
        .any(|s| s["id"] == created_web.id && s["kind"] == "web_page"));
    assert!(subs
        .iter()
        .any(|s| s["id"] == created_maildir.id && s["kind"] == "local_maildir"));

    for obj in subs {
        let map = obj.as_object().expect("sub obj");
        for forbidden_key in [
            "webPageConfig",
            "web_page_config",
            "localMaildirConfig",
            "local_maildir_config",
            "rootPath",
            "cssSelector",
            "excludeSelectors",
            "url",
            "filters",
            "securityLevel",
            "cloudPolicy",
        ] {
            assert!(
                !map.contains_key(forbidden_key),
                "MCP summary must not expose `{forbidden_key}`: {map:?}"
            );
        }
    }

    let encoded = serde_json::to_string(&payload).expect("serialize");
    for sensitive in [
        web_url,
        web_selector,
        web_exclude,
        web_kw,
        "web-watch-secret-bearer",
        "ConfidentialWeb",
        "web-secret-tag",
        maildir_path.as_str(),
        maildir_sender,
        maildir_kw,
        "ConfidentialLocalMail",
        "maildir-secret-tag",
    ] {
        assert!(
            !encoded.contains(sensitive),
            "MCP subscription output must never leak `{sensitive}`: {encoded}"
        );
    }
}
