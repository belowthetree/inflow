//! Behavioural tests for the policy-gated tool registry.
//!
//! Every test calls the public `ToolRegistry` API only. Handlers are explicit
//! counting fakes, so "the handler was not called" is a real assertion rather
//! than a side effect. Covered contract points (review-round-14 §2.2 / T1):
//! registration order and duplicate rejection, all decision branches in their
//! fixed order, scope/write/confirmation policy, the JSON-Schema subset
//! (required/type/unknown/maxLength/maxItems/nested/depth), the controlled
//! error envelope with stable tool codes, output limiting and exempt keys, and
//! the `ToolCallRecord` projection.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use inflow_agent::{
    outcome_error_code, parameters_schema, AgentPolicy, Risk, ToolContext, ToolOutcome,
    ToolRegistry, ToolSpec, CODE_CONFIRMATION_REQUIRED, CODE_INTERNAL_ERROR,
    CODE_INVALID_ARGUMENTS, CODE_SCOPE_NOT_ALLOWED, CODE_TOOL_NOT_FOUND, CODE_WRITE_NOT_ALLOWED,
};
use inflow_domain::models::JsonMap;
use inflow_domain::{ErrorCode, IwError, Result};
use serde_json::{json, Value};

const ITEM_ID: &str = "123e4567-e89b-42d3-a456-426614174099";

// ----------------------------------------------------------------------
// helpers
// ----------------------------------------------------------------------

fn object(value: Value) -> JsonMap {
    match value {
        Value::Object(mapping) => mapping,
        _other => panic!("expected a JSON object"),
    }
}

fn spec(name: &str, risk: Risk, scopes: &[&str], parameters: Value) -> ToolSpec {
    ToolSpec::new(
        name,
        format!("the {name} tool"),
        risk,
        scopes.iter().copied(),
        object(parameters),
    )
    .expect("valid tool spec")
}

fn search_spec() -> ToolSpec {
    spec(
        "search",
        Risk::Read,
        &["info:read"],
        json!({
            "type": "object",
            "properties": {"query": {"type": "string"}},
            "required": ["query"],
        }),
    )
}

fn context() -> ToolContext {
    ToolContext::new("session-1").expect("valid context")
}

fn arguments(value: Value) -> JsonMap {
    object(value)
}

fn invoke(
    registry: &ToolRegistry,
    name: &str,
    arguments: Value,
    context: &ToolContext,
    policy: &AgentPolicy,
) -> ToolOutcome {
    registry.invoke(name, &object(arguments), context, policy, None)
}

fn invoke_default(registry: &ToolRegistry, name: &str, arguments: Value) -> ToolOutcome {
    invoke(
        registry,
        name,
        arguments,
        &context(),
        &AgentPolicy::default(),
    )
}

fn controlled_error(outcome: &ToolOutcome) -> &IwError {
    outcome.error.as_ref().expect("a controlled domain error")
}

fn error_code(outcome: &ToolOutcome) -> &str {
    outcome_error_code(outcome).expect("a stable outcome code")
}

// ----------------------------------------------------------------------
// registration and lookup
// ----------------------------------------------------------------------

#[test]
fn registration_lookup_and_stable_order() {
    let mut registry = ToolRegistry::new();
    assert!(registry.is_empty());
    registry
        .register(search_spec(), |_arguments, _context| {
            Ok(json!({"ok": true}))
        })
        .expect("register search");
    registry
        .register(
            spec(
                "after_search",
                Risk::Read,
                &["info:read"],
                json!({"type": "object", "properties": {}}),
            ),
            |_arguments, _context| Ok(json!({"ok": true})),
        )
        .expect("register second tool");

    assert_eq!(registry.names(), vec!["search", "after_search"]);
    assert_eq!(
        registry
            .specs()
            .into_iter()
            .map(|spec| spec.name.as_str())
            .collect::<Vec<_>>(),
        vec!["search", "after_search"]
    );
    assert_eq!(registry.len(), 2);
    assert!(!registry.is_empty());
    assert!(registry.get("search").is_some());
    assert!(registry.get("missing").is_none());
    assert!(registry.get("").is_none());
    assert_eq!(registry.parameters_schemas().len(), 2);
}

#[test]
fn duplicate_registration_keeps_the_original_handler() {
    let mut registry = ToolRegistry::new();
    registry
        .register(search_spec(), |_arguments, _context| {
            Ok(json!({"ok": true, "winner": "first"}))
        })
        .expect("register search");

    let duplicate = registry.register(search_spec(), |_arguments, _context| {
        Ok(json!({"ok": true, "winner": "second"}))
    });
    let error = duplicate.expect_err("duplicate names are rejected");
    assert_eq!(error.code(), ErrorCode::DuplicateTool);
    assert!(error.message().contains("already registered"));
    assert_eq!(error.details()["tool"], "search");
    assert_eq!(registry.names(), vec!["search"]);

    let outcome = invoke_default(&registry, "search", json!({"query": "q"}));
    assert!(outcome.ok);
    assert_eq!(outcome.output["winner"], "first");
}

#[test]
fn invalid_specs_are_revalidated_at_registration() {
    let base = search_spec();
    let mut bad_name = base.clone();
    bad_name.name = "Bad".to_owned();
    let mut bad_description = base.clone();
    bad_description.description = "   ".to_owned();
    let mut bad_scope = base.clone();
    bad_scope.scopes = BTreeSet::from(["info_read".to_owned()]);
    let mut empty_scopes = base.clone();
    empty_scopes.scopes = BTreeSet::new();
    let mut bad_parameters = base.clone();
    bad_parameters.parameters = object(json!({"type": "array"}));
    let mut bad_properties = base.clone();
    bad_properties.parameters = object(json!({"type": "object", "properties": []}));
    let mut bad_required = base.clone();
    bad_required.parameters = object(json!({"type": "object", "required": "query"}));
    let mut bad_additional = base.clone();
    bad_additional.parameters = object(json!({"type": "object", "additionalProperties": 7}));
    let mut bad_audit_arguments = base.clone();
    bad_audit_arguments.audit_arguments = Some(BTreeSet::from([" ".to_owned()]));

    for broken in [
        bad_name,
        bad_description,
        bad_scope,
        empty_scopes,
        bad_parameters,
        bad_properties,
        bad_required,
        bad_additional,
        bad_audit_arguments,
    ] {
        let mut registry = ToolRegistry::new();
        let result = registry.register(broken, |_arguments, _context| Ok(json!({"ok": true})));
        let error = result.expect_err("invalid spec rejected");
        assert_eq!(error.code(), ErrorCode::ValidationError);
        assert!(registry.is_empty());
    }
}

#[test]
fn parameters_schema_is_openai_shaped_and_deep_copied() {
    let spec = search_spec();
    let schema = parameters_schema(&spec);
    assert_eq!(schema["type"], "function");
    assert_eq!(schema["function"]["name"], "search");
    assert_eq!(schema["function"]["description"], "the search tool");
    assert_eq!(schema["function"]["parameters"]["type"], "object");
    assert_eq!(
        schema["function"]["parameters"]["properties"]["query"]["type"],
        "string"
    );

    let mut mutated = schema;
    mutated["function"]["parameters"]["properties"]["query"]["type"] =
        Value::String("integer".to_owned());
    assert_eq!(
        spec.parameters["properties"]["query"]["type"],
        Value::String("string".to_owned())
    );
}

#[test]
fn json_map_and_value_handlers_are_both_supported() {
    let mut registry = ToolRegistry::new();
    registry
        .register(search_spec(), |_arguments, _context| {
            let mut output = JsonMap::new();
            output.insert("ok".to_owned(), Value::Bool(true));
            output.insert("kind".to_owned(), Value::String("map".to_owned()));
            Ok(output)
        })
        .expect("map handler");
    registry
        .register(
            spec(
                "value_tool",
                Risk::Read,
                &["info:read"],
                json!({"type": "object", "properties": {}}),
            ),
            |_arguments, _context| Ok(json!({"ok": true, "kind": "value"})),
        )
        .expect("value handler");

    assert_eq!(
        invoke_default(&registry, "search", json!({"query": "q"})).output["kind"],
        "map"
    );
    assert_eq!(
        invoke_default(&registry, "value_tool", json!({})).output["kind"],
        "value"
    );
}

// ----------------------------------------------------------------------
// policy: order, scopes, writes, confirmation
// ----------------------------------------------------------------------

#[test]
fn unknown_tool_returns_a_stable_envelope_without_calling_a_handler() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut registry = ToolRegistry::new();
    let counter = Arc::clone(&calls);
    registry
        .register(search_spec(), move |_arguments, _context| {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(json!({"ok": true}))
        })
        .expect("register search");

    let outcome = invoke_default(&registry, "missing_tool", json!({"query": "q"}));
    assert!(!outcome.ok);
    assert_eq!(outcome.output["ok"], false);
    assert_eq!(outcome.output["error"]["code"], CODE_TOOL_NOT_FOUND);
    assert_eq!(outcome.output["error"]["operation"], "missing_tool");
    assert_eq!(error_code(&outcome), CODE_TOOL_NOT_FOUND);
    assert_eq!(controlled_error(&outcome).code(), ErrorCode::ToolError);
    assert_eq!(controlled_error(&outcome).details()["tool"], "missing_tool");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn scope_denial_reports_required_and_missing_scopes() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut registry = ToolRegistry::new();
    let counter = Arc::clone(&calls);
    registry
        .register(
            spec(
                "remember",
                Risk::Read,
                &["info:read", "info:write"],
                json!({"type": "object", "properties": {}}),
            ),
            move |_arguments, _context| {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok(json!({"ok": true}))
            },
        )
        .expect("register");
    let policy = AgentPolicy {
        allowed_scopes: BTreeSet::from(["info:read".to_owned()]),
        ..AgentPolicy::default()
    };
    let outcome = invoke(&registry, "remember", json!({}), &context(), &policy);

    assert!(!outcome.ok);
    assert_eq!(error_code(&outcome), CODE_SCOPE_NOT_ALLOWED);
    assert_eq!(
        outcome.output["error"]["details"]["required_scopes"],
        json!(["info:read", "info:write"])
    );
    assert_eq!(
        outcome.output["error"]["details"]["missing_scopes"],
        json!(["info:write"])
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn permission_checks_run_in_the_fixed_order() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut registry = ToolRegistry::new();
    let counter = Arc::clone(&calls);
    registry
        .register(
            spec(
                "update",
                Risk::HighWrite,
                &["info:write"],
                json!({"type": "object", "properties": {}}),
            ),
            move |_arguments, _context| {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok(json!({"ok": true}))
            },
        )
        .expect("register");

    // Scope is checked before the write switch and confirmation.
    let denied_scope = invoke(
        &registry,
        "update",
        json!({}),
        &context(),
        &AgentPolicy::default(),
    );
    assert_eq!(error_code(&denied_scope), CODE_SCOPE_NOT_ALLOWED);

    // Allow the scope, but keep writes disabled.
    let write_scope = AgentPolicy {
        allowed_scopes: BTreeSet::from(["info:write".to_owned()]),
        ..AgentPolicy::default()
    };
    let denied_write = invoke(&registry, "update", json!({}), &context(), &write_scope);
    assert_eq!(error_code(&denied_write), CODE_WRITE_NOT_ALLOWED);

    // Allow writes; the default policy still demands confirmation for high_write.
    let writes = AgentPolicy {
        allowed_scopes: BTreeSet::from(["info:write".to_owned()]),
        allow_writes: true,
        ..AgentPolicy::default()
    };
    let denied_confirmation = invoke(&registry, "update", json!({}), &context(), &writes);
    assert_eq!(error_code(&denied_confirmation), CODE_CONFIRMATION_REQUIRED);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn default_high_write_confirmation_accepts_context_or_policy() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut registry = ToolRegistry::new();
    let counter = Arc::clone(&calls);
    registry
        .register(
            spec(
                "update",
                Risk::HighWrite,
                &["info:write"],
                json!({"type": "object", "properties": {}}),
            ),
            move |_arguments, _context| {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok(json!({"ok": true}))
            },
        )
        .expect("register");
    let policy = AgentPolicy {
        allowed_scopes: BTreeSet::from(["info:write".to_owned()]),
        allow_writes: true,
        ..AgentPolicy::default()
    };

    let confirmed_context = ToolContext {
        session_id: "session-1".to_owned(),
        actor: "agent".to_owned(),
        confirmed_tools: BTreeSet::from(["update".to_owned()]),
        provider_is_remote: true,
        vision_enabled: true,
    };
    let by_context = invoke(&registry, "update", json!({}), &confirmed_context, &policy);
    assert!(by_context.ok);

    let confirmed_policy = AgentPolicy {
        confirmed_tools: BTreeSet::from(["update".to_owned()]),
        ..policy
    };
    let by_policy = invoke(
        &registry,
        "update",
        json!({}),
        &context(),
        &confirmed_policy,
    );
    assert!(by_policy.ok);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[test]
fn custom_confirmation_sets_and_explicit_spec_flags_are_honoured() {
    let mut registry = ToolRegistry::new();
    registry
        .register(
            spec(
                "remember",
                Risk::LowWrite,
                &["info:read"],
                json!({"type": "object", "properties": {}}),
            ),
            |_arguments, _context| Ok(json!({"ok": true})),
        )
        .expect("register low write");
    let custom = AgentPolicy {
        allow_writes: true,
        require_confirmation: BTreeSet::from([Risk::LowWrite]),
        ..AgentPolicy::default()
    };
    let denied = invoke(&registry, "remember", json!({}), &context(), &custom);
    assert_eq!(error_code(&denied), CODE_CONFIRMATION_REQUIRED);
    let confirmed_context = ToolContext {
        session_id: "session-1".to_owned(),
        actor: "agent".to_owned(),
        confirmed_tools: BTreeSet::from(["remember".to_owned()]),
        provider_is_remote: true,
        vision_enabled: true,
    };
    assert!(
        invoke(
            &registry,
            "remember",
            json!({}),
            &confirmed_context,
            &custom
        )
        .ok
    );

    // A read tool with an explicit spec confirmation cannot run unconfirmed...
    let mut explicit = search_spec();
    explicit.require_confirmation = true;
    let mut registry = ToolRegistry::new();
    registry
        .register(explicit, |_arguments, _context| Ok(json!({"ok": true})))
        .expect("register explicit");
    let unconfirmed = invoke_default(&registry, "search", json!({"query": "q"}));
    assert_eq!(error_code(&unconfirmed), CODE_CONFIRMATION_REQUIRED);
    let confirmed_context = ToolContext {
        session_id: "session-1".to_owned(),
        actor: "agent".to_owned(),
        confirmed_tools: BTreeSet::from(["search".to_owned()]),
        provider_is_remote: true,
        vision_enabled: true,
    };
    assert!(invoke_default_with_context(&registry, &confirmed_context));

    // ...and an empty policy requirement set lets unconfirmed high_write run.
    let mut registry = ToolRegistry::new();
    registry
        .register(
            spec(
                "update",
                Risk::HighWrite,
                &["info:read"],
                json!({"type": "object", "properties": {}}),
            ),
            |_arguments, _context| Ok(json!({"ok": true})),
        )
        .expect("register high write");
    let no_confirmation = AgentPolicy {
        allow_writes: true,
        require_confirmation: BTreeSet::new(),
        ..AgentPolicy::default()
    };
    assert!(
        invoke(&registry, "update", json!({}), &context(), &no_confirmation).ok,
        "custom policy overrides the default high_write confirmation set"
    );
}

fn invoke_default_with_context(registry: &ToolRegistry, context: &ToolContext) -> bool {
    registry
        .invoke(
            "search",
            &arguments(json!({"query": "q"})),
            context,
            &AgentPolicy::default(),
            None,
        )
        .ok
}

// ----------------------------------------------------------------------
// argument validation
// ----------------------------------------------------------------------

fn validation_spec() -> ToolSpec {
    spec(
        "search",
        Risk::Read,
        &["info:read"],
        json!({
            "type": "object",
            "properties": {
                "query": {"type": "string", "maxLength": 10},
                "limit": {"type": "integer"},
                "ratio": {"type": "number"},
                "flag": {"type": "boolean"},
                "tags": {"type": "array", "maxItems": 2},
                "options": {"type": "object"},
            },
            "required": ["query"],
        }),
    )
}

#[test]
fn invalid_arguments_are_rejected_before_the_handler() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut registry = ToolRegistry::new();
    let counter = Arc::clone(&calls);
    registry
        .register(validation_spec(), move |_arguments, _context| {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(json!({"ok": true}))
        })
        .expect("register");

    let cases: [(Value, &str); 9] = [
        (json!({}), "query"),
        (json!({"query": "ok", "extra": 1}), "extra"),
        (json!({"query": 5}), "query"),
        (json!({"query": "x".repeat(11)}), "query"),
        (json!({"query": "ok", "limit": true}), "limit"),
        (json!({"query": "ok", "limit": "3"}), "limit"),
        (json!({"query": "ok", "ratio": "1.5"}), "ratio"),
        (json!({"query": "ok", "flag": "yes"}), "flag"),
        (json!({"query": "ok", "tags": [1, 2, 3]}), "tags"),
    ];
    for (case, field) in cases {
        let outcome = invoke_default(&registry, "search", case);
        assert!(!outcome.ok, "case with field {field} must fail");
        assert_eq!(error_code(&outcome), CODE_INVALID_ARGUMENTS);
        assert_eq!(outcome.output["error"]["details"]["field"], field);
        assert_eq!(
            controlled_error(&outcome).code(),
            ErrorCode::ValidationError
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn valid_arguments_of_every_supported_type_are_accepted() {
    let mut registry = ToolRegistry::new();
    registry
        .register(validation_spec(), |_arguments, _context| {
            Ok(json!({"ok": true}))
        })
        .expect("register");
    let outcome = invoke_default(
        &registry,
        "search",
        json!({
            "query": "ok",
            "limit": 3,
            "ratio": 1.5,
            "flag": false,
            "tags": ["a", "b"],
            "options": {"nested": true},
        }),
    );
    assert!(outcome.ok);
    assert_eq!(outcome.output["ok"], true);
}

#[test]
fn additional_properties_true_allows_unknown_keys() {
    let parameters = json!({
        "type": "object",
        "properties": {"query": {"type": "string"}},
        "required": ["query"],
        "additionalProperties": true,
    });
    let mut registry = ToolRegistry::new();
    registry
        .register(
            spec("search", Risk::Read, &["info:read"], parameters),
            |_arguments, _context| Ok(json!({"ok": true})),
        )
        .expect("register");
    let outcome = invoke_default(
        &registry,
        "search",
        json!({"query": "ok", "anything": [1, 2, 3]}),
    );
    assert!(outcome.ok);
}

#[test]
fn nested_objects_and_arrays_are_validated_recursively() {
    let parameters = json!({
        "type": "object",
        "properties": {
            "options": {
                "type": "object",
                "properties": {"nested": {"type": "string", "maxLength": 3}},
                "required": ["nested"],
            },
            "tags": {
                "type": "array",
                "maxItems": 2,
                "items": {"type": "string", "maxLength": 4},
            },
        },
    });
    let calls = Arc::new(AtomicUsize::new(0));
    let mut registry = ToolRegistry::new();
    let counter = Arc::clone(&calls);
    registry
        .register(
            spec("search", Risk::Read, &["info:read"], parameters),
            move |_arguments, _context| {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok(json!({"ok": true}))
            },
        )
        .expect("register");

    let cases: [(Value, &str); 4] = [
        (json!({"options": {}}), "options.nested"),
        (json!({"options": {"nested": "too-long"}}), "options.nested"),
        (json!({"tags": ["ok", "toolong"]}), "tags[1]"),
        (json!({"tags": "not-an-array"}), "tags"),
    ];
    for (case, field) in cases {
        let outcome = invoke_default(&registry, "search", case);
        assert!(!outcome.ok, "nested case for {field} must fail");
        assert_eq!(error_code(&outcome), CODE_INVALID_ARGUMENTS);
        assert_eq!(outcome.output["error"]["details"]["field"], field);
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let valid = invoke_default(
        &registry,
        "search",
        json!({"options": {"nested": "abc"}, "tags": ["ok"]}),
    );
    assert!(valid.ok);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn argument_nesting_depth_is_bounded() {
    let mut nested_schema = json!({"type": "string"});
    let mut nested_value = json!("leaf");
    for _ in 0..20 {
        nested_schema = json!({"type": "object", "properties": {"n": nested_schema}});
        nested_value = json!({"n": nested_value});
    }
    let parameters = json!({"type": "object", "properties": {"n": nested_schema}});
    let calls = Arc::new(AtomicUsize::new(0));
    let mut registry = ToolRegistry::new();
    let counter = Arc::clone(&calls);
    registry
        .register(
            spec("search", Risk::Read, &["info:read"], parameters),
            move |_arguments, _context| {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok(json!({"ok": true}))
            },
        )
        .expect("register");

    let outcome = invoke_default(&registry, "search", nested_value);
    assert!(!outcome.ok);
    assert_eq!(error_code(&outcome), CODE_INVALID_ARGUMENTS);
    assert_eq!(outcome.output["error"]["details"]["reason"], "too_deep");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn handlers_receive_read_only_arguments_and_cannot_rewrite_the_callers_map() {
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut registry = ToolRegistry::new();
    let slot = Arc::clone(&seen);
    registry
        .register(search_spec(), move |arguments, _context| {
            slot.lock().expect("lock").push(arguments["query"].clone());
            let mut local = arguments.clone();
            local.insert("query".to_owned(), Value::String("changed".to_owned()));
            Ok(json!({"ok": true, "query": local["query"]}))
        })
        .expect("register");

    let mut caller = arguments(json!({"query": "original"}));
    let outcome = registry.invoke("search", &caller, &context(), &AgentPolicy::default(), None);
    assert!(outcome.ok);
    assert_eq!(outcome.output["query"], "changed");
    assert_eq!(caller["query"], "original");
    caller.insert("query".to_owned(), Value::String("second".to_owned()));
    let second = registry.invoke("search", &caller, &context(), &AgentPolicy::default(), None);
    assert!(second.ok);
    let captured = seen.lock().expect("lock");
    assert_eq!(
        captured.as_slice(),
        &[
            Value::String("original".to_owned()),
            Value::String("second".to_owned())
        ]
    );
}

// ----------------------------------------------------------------------
// handler failures
// ----------------------------------------------------------------------

#[test]
fn success_envelope_adds_ok_when_the_handler_omits_it() {
    let mut registry = ToolRegistry::new();
    registry
        .register(search_spec(), |_arguments, _context| {
            Ok(json!({"value": 42}))
        })
        .expect("register");
    let outcome = invoke_default(&registry, "search", json!({"query": "q"}));
    assert!(outcome.ok);
    assert_eq!(outcome.output["ok"], true);
    assert_eq!(outcome.output["value"], 42);
}

#[test]
fn handler_domain_errors_become_a_sanitised_envelope() {
    let mut registry = ToolRegistry::new();
    registry
        .register(search_spec(), |_arguments, _context| -> Result<Value> {
            Err(IwError::new(
                ErrorCode::ItemNotFound,
                r"failed at C:\Users\private\scan.png",
            )
            .with_detail("item_id", ITEM_ID)
            .with_detail("reason", r"C:\private\db.sqlite")
            .with_detail("secret", "hunter2"))
        })
        .expect("register");

    let outcome = invoke_default(&registry, "search", json!({"query": "q"}));
    assert!(!outcome.ok);
    assert_eq!(error_code(&outcome), "item_not_found");
    assert_eq!(outcome.output["error"]["operation"], "search");
    assert_eq!(outcome.output["error"]["message"], "<path>");
    let details = &outcome.output["error"]["details"];
    assert_eq!(details["item_id"], ITEM_ID);
    assert_eq!(details["reason"], "<path>");
    assert_eq!(details["secret"], "***");
    assert_eq!(controlled_error(&outcome).code(), ErrorCode::ItemNotFound);
    let serialized = serde_json::to_string(&outcome.output).expect("json");
    assert!(!serialized.contains("private"));
    assert!(!serialized.contains("hunter2"));
}

#[test]
fn handler_panics_are_contained_as_internal_errors() {
    let secret = r"C:\Users\private\secret.db";
    let mut registry = ToolRegistry::new();
    registry
        .register(
            search_spec(),
            move |_arguments, _context| -> Result<Value> {
                panic!("database at {secret} exploded");
            },
        )
        .expect("register");

    let outcome = invoke_default(&registry, "search", json!({"query": "q"}));
    assert!(!outcome.ok);
    assert_eq!(error_code(&outcome), CODE_INTERNAL_ERROR);
    assert_eq!(outcome.output["error"]["code"], CODE_INTERNAL_ERROR);
    assert_eq!(outcome.output["error"]["message"], "internal error");
    assert_eq!(outcome.output["error"]["details"], json!({}));
    assert_eq!(controlled_error(&outcome).code(), ErrorCode::InternalError);
    let serialized = serde_json::to_string(&outcome.output).expect("json");
    assert!(!serialized.contains("private"));
    assert!(!serialized.contains("exploded"));
    assert!(!serialized.contains("database at"));
}

#[test]
fn handler_non_object_results_are_internal_errors() {
    let mut registry = ToolRegistry::new();
    registry
        .register(search_spec(), |_arguments, _context| {
            Ok(json!(["not", "an", "object"]))
        })
        .expect("register");
    let outcome = invoke_default(&registry, "search", json!({"query": "q"}));
    assert!(!outcome.ok);
    assert_eq!(error_code(&outcome), CODE_INTERNAL_ERROR);
    assert_eq!(controlled_error(&outcome).code(), ErrorCode::InternalError);
}

#[test]
fn handler_ok_false_is_not_swallowed_into_success() {
    let mut registry = ToolRegistry::new();
    registry
        .register(search_spec(), |_arguments, _context| {
            Ok(json!({
                "ok": false,
                "error": {"code": "budget_exceeded", "message": "too big"},
            }))
        })
        .expect("register");
    let outcome = invoke_default(&registry, "search", json!({"query": "q"}));
    assert!(!outcome.ok);
    assert_eq!(outcome.output["ok"], false);
    assert_eq!(error_code(&outcome), "budget_exceeded");
    assert!(outcome.error.is_some());
}

// ----------------------------------------------------------------------
// output limiting
// ----------------------------------------------------------------------

#[test]
fn small_output_is_not_flagged() {
    let mut registry = ToolRegistry::new();
    registry
        .register(search_spec(), |_arguments, _context| {
            Ok(json!({"ok": true, "count": 1}))
        })
        .expect("register");
    let outcome = invoke_default(&registry, "search", json!({"query": "q"}));
    assert!(outcome.ok);
    assert!(outcome.output.get("output_truncated").is_none());
}

#[test]
fn large_output_is_truncated_but_stable_identifier_keys_survive() {
    let mut registry = ToolRegistry::new();
    registry
        .register(search_spec(), |_arguments, _context| {
            let rows = (0..100)
                .map(|index| json!({"id": format!("row-{index}"), "body": "y".repeat(500)}))
                .collect::<Vec<_>>();
            Ok(json!({
                "ok": true,
                "code": "hit",
                "id": ITEM_ID,
                "text": "x".repeat(50_000),
                "rows": rows,
            }))
        })
        .expect("register");
    let policy = AgentPolicy {
        max_tool_output_chars: 1_000,
        ..AgentPolicy::default()
    };
    let outcome = invoke(
        &registry,
        "search",
        json!({"query": "q"}),
        &context(),
        &policy,
    );
    assert!(outcome.ok);
    assert_eq!(outcome.output["ok"], true);
    assert_eq!(outcome.output["id"], ITEM_ID);
    assert_eq!(outcome.output["code"], "hit");
    assert_eq!(outcome.output["output_truncated"], true);
    assert!(outcome.output["text"].as_str().expect("text").len() < 50_000);
    assert!(outcome.output["rows"].as_array().expect("rows").len() < 100);
    let encoded = serde_json::to_string_pretty(&outcome.output).expect("json");
    assert!(encoded.chars().count() <= 1_000);
}

#[test]
fn large_exempt_strings_are_not_shortened() {
    let long_id = "i".repeat(150);
    let mut registry = ToolRegistry::new();
    registry
        .register(search_spec(), move |_arguments, _context| {
            Ok(json!({
                "ok": true,
                "id": long_id,
                "text": "x".repeat(5_000),
            }))
        })
        .expect("register");
    let policy = AgentPolicy {
        max_tool_output_chars: 1_000,
        ..AgentPolicy::default()
    };
    let outcome = invoke(
        &registry,
        "search",
        json!({"query": "q"}),
        &context(),
        &policy,
    );
    assert!(outcome.ok);
    assert_eq!(outcome.output["id"].as_str().expect("id").len(), 150);
    assert!(outcome.output["text"].as_str().expect("text").len() < 5_000);
}

#[test]
fn output_falls_back_to_stable_keys_when_nothing_else_fits() {
    let mut registry = ToolRegistry::new();
    registry
        .register(search_spec(), |_arguments, _context| {
            let mut output = JsonMap::new();
            output.insert("ok".to_owned(), Value::Bool(true));
            output.insert("code".to_owned(), Value::String("hit".to_owned()));
            output.insert("id".to_owned(), Value::String(ITEM_ID.to_owned()));
            output.insert("item_id".to_owned(), Value::String(ITEM_ID.to_owned()));
            for index in 0..100 {
                output.insert(format!("filler_{index}"), Value::String("v".repeat(20)));
            }
            Ok(Value::Object(output))
        })
        .expect("register");
    let policy = AgentPolicy {
        max_tool_output_chars: 256,
        ..AgentPolicy::default()
    };
    let outcome = invoke(
        &registry,
        "search",
        json!({"query": "q"}),
        &context(),
        &policy,
    );
    assert!(outcome.ok);
    assert_eq!(outcome.output["output_truncated"], true);
    assert_eq!(outcome.output["ok"], true);
    assert_eq!(outcome.output["id"], ITEM_ID);
    assert_eq!(outcome.output["item_id"], ITEM_ID);
    assert_eq!(outcome.output["code"], "hit");
    assert!(outcome.output.get("filler_0").is_none());
    let encoded = serde_json::to_string_pretty(&outcome.output).expect("json");
    assert!(encoded.chars().count() <= 256);
}

// ----------------------------------------------------------------------
// caller-contract errors and the trace projection
// ----------------------------------------------------------------------

#[test]
fn invalid_policy_or_context_is_rejected_without_calling_the_handler() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut registry = ToolRegistry::new();
    let counter = Arc::clone(&calls);
    registry
        .register(search_spec(), move |_arguments, _context| {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(json!({"ok": true}))
        })
        .expect("register");

    let bad_policy = AgentPolicy {
        max_tool_output_chars: 100,
        ..AgentPolicy::default()
    };
    let outcome = invoke(
        &registry,
        "search",
        json!({"query": "q"}),
        &context(),
        &bad_policy,
    );
    assert!(!outcome.ok);
    assert_eq!(
        controlled_error(&outcome).code(),
        ErrorCode::ValidationError
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let bad_context = ToolContext {
        session_id: "  ".to_owned(),
        actor: "agent".to_owned(),
        confirmed_tools: BTreeSet::new(),
        provider_is_remote: true,
        vision_enabled: true,
    };
    let outcome = registry.invoke(
        "search",
        &arguments(json!({"query": "q"})),
        &bad_context,
        &AgentPolicy::default(),
        None,
    );
    assert!(!outcome.ok);
    assert_eq!(
        controlled_error(&outcome).code(),
        ErrorCode::ValidationError
    );

    let bad_actor = ToolContext {
        session_id: "session-1".to_owned(),
        actor: String::new(),
        confirmed_tools: BTreeSet::new(),
        provider_is_remote: true,
        vision_enabled: true,
    };
    let outcome = registry.invoke(
        "search",
        &arguments(json!({"query": "q"})),
        &bad_actor,
        &AgentPolicy::default(),
        None,
    );
    assert!(!outcome.ok);
    assert_eq!(
        controlled_error(&outcome).code(),
        ErrorCode::ValidationError
    );

    let bad_confirmation = AgentPolicy {
        confirmed_tools: BTreeSet::from(["  ".to_owned()]),
        ..AgentPolicy::default()
    };
    let outcome = invoke(
        &registry,
        "search",
        json!({"query": "q"}),
        &context(),
        &bad_confirmation,
    );
    assert!(!outcome.ok);
    assert_eq!(
        controlled_error(&outcome).code(),
        ErrorCode::ValidationError
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn trace_record_projects_the_stable_fields() {
    let mut registry = ToolRegistry::new();
    registry
        .register(
            spec(
                "update",
                Risk::HighWrite,
                &["info:write"],
                json!({"type": "object", "properties": {"api_key": {"type": "string"}}}),
            ),
            |_arguments, _context| Ok(json!({"ok": true})),
        )
        .expect("register update");
    let policy = AgentPolicy {
        allowed_scopes: BTreeSet::from(["info:write".to_owned()]),
        allow_writes: true,
        confirmed_tools: BTreeSet::from(["update".to_owned()]),
        ..AgentPolicy::default()
    };
    let args = arguments(json!({"api_key": "sk-live"}));
    let outcome = registry.invoke("update", &args, &context(), &policy, None);
    let record = registry.trace_record("update", &args, &context(), &policy, &outcome);
    assert_eq!(record.name, "update");
    assert!(record.ok);
    assert!(record.error_code.is_none());
    assert!(record.confirmed);
    assert_eq!(record.risk, Risk::HighWrite);
    assert_eq!(record.arguments["api_key"], "***");

    let missing = invoke_default(&registry, "missing_tool", json!({"query": "q"}));
    let record = registry.trace_record(
        "missing_tool",
        &arguments(json!({"query": "q"})),
        &context(),
        &AgentPolicy::default(),
        &missing,
    );
    assert_eq!(record.name, "missing_tool");
    assert!(!record.ok);
    assert_eq!(record.error_code.as_deref(), Some(CODE_TOOL_NOT_FOUND));
    assert!(!record.confirmed);
    assert_eq!(record.risk, Risk::Read);
}

#[test]
fn all_stable_tool_codes_are_distinct() {
    let codes = [
        CODE_TOOL_NOT_FOUND,
        CODE_SCOPE_NOT_ALLOWED,
        CODE_WRITE_NOT_ALLOWED,
        CODE_CONFIRMATION_REQUIRED,
        CODE_INVALID_ARGUMENTS,
        CODE_INTERNAL_ERROR,
    ];
    let unique: BTreeSet<&str> = codes.into_iter().collect();
    assert_eq!(unique.len(), codes.len());
    assert_eq!(inflow_agent::MAX_ARGUMENT_SCHEMA_DEPTH, 12);
}
