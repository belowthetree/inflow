//! The single controlled submission tool of the narrative stage.
//!
//! `narrative_update` no longer accepts a JSON object in `ChatReply.text`: the
//! model submits its proposals by calling [`SUBMIT_NARRATIVES_TOOL`] exactly
//! once, and only that call's `arguments` object reaches the strict validation
//! in [`super::parse`].

use inflow_domain::models::JsonMap;
use inflow_domain::{ErrorCode, IwError, Result};
use inflow_rag::ChatReply;
use serde_json::Value;

use super::{MAX_PURPOSE_KEY_CHARS, MAX_SUMMARY_CHARS, MAX_TITLE_CHARS};

/// The only local submission tool exposed by this stage.
pub(super) const SUBMIT_NARRATIVES_TOOL: &str = "submit_narratives";

/// Fixed, model-text-free message for a reply without a submission tool call.
pub(super) const INVALID_TOOL_REPLY_MESSAGE: &str =
    "model output is not a submit_narratives tool call";

/// Build the sole submission tool for one component.
///
/// A normal component allows up to `max_narratives` proposals and lets the model
/// submit an empty array (no plausible purpose was found), each referencing
/// 2..=max_items members. A standalone component asks for exactly one proposal
/// that references exactly its single target.
pub(super) fn submit_narratives_tool(
    max_narratives: usize,
    max_items: usize,
    max_purpose_chars: usize,
    standalone: bool,
) -> JsonMap {
    let (min_narratives, narrative_cap) = if standalone {
        (Some(1), 1)
    } else {
        // No `minItems`: an empty array is a legitimate "no purpose" answer.
        (None, max_narratives)
    };
    let (min_items, item_cap) = if standalone { (1, 1) } else { (2, max_items) };

    let mut narrative = JsonMap::new();
    narrative.insert("type".to_owned(), Value::String("object".to_owned()));
    narrative.insert(
        "properties".to_owned(),
        Value::Object(narrative_properties(min_items, item_cap, max_purpose_chars)),
    );
    narrative.insert(
        "required".to_owned(),
        string_array(["purpose_key", "title", "purpose", "summary", "item_ids"]),
    );
    narrative.insert("additionalProperties".to_owned(), Value::Bool(false));

    let mut narratives = JsonMap::new();
    narratives.insert("type".to_owned(), Value::String("array".to_owned()));
    narratives.insert("items".to_owned(), Value::Object(narrative));
    narratives.insert("maxItems".to_owned(), Value::from(narrative_cap));
    if let Some(minimum) = min_narratives {
        narratives.insert("minItems".to_owned(), Value::from(minimum));
    }

    let mut properties = JsonMap::new();
    properties.insert("narratives".to_owned(), Value::Object(narratives));

    let mut parameters = JsonMap::new();
    parameters.insert("type".to_owned(), Value::String("object".to_owned()));
    parameters.insert("properties".to_owned(), Value::Object(properties));
    parameters.insert("required".to_owned(), string_array(["narratives"]));
    parameters.insert("additionalProperties".to_owned(), Value::Bool(false));

    let mut function = JsonMap::new();
    function.insert(
        "name".to_owned(),
        Value::String(SUBMIT_NARRATIVES_TOOL.to_owned()),
    );
    function.insert(
        "description".to_owned(),
        Value::String(
            "Submit all narrative proposals for the current inflow component in exactly one tool call. Reference only item IDs present in the input. Do not return narrative JSON as chat text.".to_owned(),
        ),
    );
    function.insert("parameters".to_owned(), Value::Object(parameters));

    let mut tool = JsonMap::new();
    tool.insert("type".to_owned(), Value::String("function".to_owned()));
    tool.insert("function".to_owned(), Value::Object(function));
    tool
}

/// The five declared narrative properties.
///
/// `purpose_key` intentionally has no `pattern`: the core keeps normalising
/// (trim, lowercase, Unicode whitespace runs to underscores) and stays the
/// authority, so the schema must not reject values the core accepts.
fn narrative_properties(min_items: usize, max_items: usize, max_purpose_chars: usize) -> JsonMap {
    let mut properties = JsonMap::new();
    properties.insert(
        "purpose_key".to_owned(),
        bounded_string(Some(1), MAX_PURPOSE_KEY_CHARS),
    );
    properties.insert("title".to_owned(), bounded_string(Some(1), MAX_TITLE_CHARS));
    properties.insert(
        "purpose".to_owned(),
        bounded_string(Some(1), max_purpose_chars),
    );
    // The field is required but may be an empty string.
    properties.insert(
        "summary".to_owned(),
        bounded_string(None, MAX_SUMMARY_CHARS),
    );

    let mut item = JsonMap::new();
    item.insert("type".to_owned(), Value::String("string".to_owned()));
    item.insert("format".to_owned(), Value::String("uuid".to_owned()));
    let mut item_ids = JsonMap::new();
    item_ids.insert("type".to_owned(), Value::String("array".to_owned()));
    item_ids.insert("items".to_owned(), Value::Object(item));
    item_ids.insert("uniqueItems".to_owned(), Value::Bool(true));
    item_ids.insert("minItems".to_owned(), Value::from(min_items));
    item_ids.insert("maxItems".to_owned(), Value::from(max_items));
    properties.insert("item_ids".to_owned(), Value::Object(item_ids));
    properties
}

fn bounded_string(min_length: Option<usize>, max_length: usize) -> Value {
    let mut schema = JsonMap::new();
    schema.insert("type".to_owned(), Value::String("string".to_owned()));
    if let Some(minimum) = min_length {
        schema.insert("minLength".to_owned(), Value::from(minimum));
    }
    schema.insert("maxLength".to_owned(), Value::from(max_length));
    Value::Object(schema)
}

fn string_array<const N: usize>(names: [&str; N]) -> Value {
    Value::Array(
        names
            .iter()
            .map(|name| Value::String((*name).to_owned()))
            .collect(),
    )
}

/// Extract the arguments of the single expected submission tool call.
///
/// No tool call (whatever the text says) is the retryable `invalid_json`
/// protocol failure; a different number of calls or a wrong name is the
/// documented `validation_error` with `details.field = "tool_calls"`. Neither
/// path echoes the model text or the arguments.
pub(super) fn submission_arguments(reply: &ChatReply) -> Result<JsonMap> {
    if reply.tool_calls.is_empty() {
        return Err(IwError::new(
            ErrorCode::InvalidJson,
            INVALID_TOOL_REPLY_MESSAGE,
        ));
    }
    if reply.tool_calls.len() != 1 {
        return Err(IwError::validation(
            "tool_calls",
            "exactly one submit_narratives tool call is required",
        ));
    }
    let call = &reply.tool_calls[0];
    if call.name != SUBMIT_NARRATIVES_TOOL {
        return Err(IwError::validation(
            "tool_calls",
            "the only supported tool is submit_narratives",
        ));
    }
    Ok(call.arguments.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use inflow_rag::ToolCall;
    use serde_json::json;

    fn tool_call(id: &str, name: &str, arguments: Value) -> ToolCall {
        ToolCall {
            id: id.to_owned(),
            name: name.to_owned(),
            arguments: arguments
                .as_object()
                .expect("tool arguments are an object")
                .clone(),
        }
    }

    fn reply(calls: Vec<ToolCall>) -> ChatReply {
        ChatReply {
            text: Some("{\"narratives\":[]}".to_owned()),
            tool_calls: calls,
        }
    }

    fn parameters(tool: &JsonMap) -> &JsonMap {
        tool.get("function")
            .and_then(Value::as_object)
            .and_then(|function| function.get("parameters"))
            .and_then(Value::as_object)
            .expect("parameters object")
    }

    fn narrative_schema(tool: &JsonMap) -> &JsonMap {
        parameters(tool)
            .get("properties")
            .and_then(Value::as_object)
            .and_then(|properties| properties.get("narratives"))
            .and_then(Value::as_object)
            .expect("narratives schema")
    }

    fn item_schema(tool: &JsonMap) -> &JsonMap {
        narrative_schema(tool)
            .get("items")
            .and_then(Value::as_object)
            .expect("narrative item schema")
    }

    #[test]
    fn the_default_component_schema_is_closed_and_bounded() {
        let tool =
            submit_narratives_tool(4, 12, crate::narrative::DEFAULT_MAX_PURPOSE_CHARS, false);
        assert_eq!(tool["type"], "function");
        let function = tool
            .get("function")
            .and_then(Value::as_object)
            .expect("function object");
        assert_eq!(function["name"], SUBMIT_NARRATIVES_TOOL);

        let parameters = parameters(&tool);
        assert_eq!(parameters["type"], "object");
        assert_eq!(parameters["additionalProperties"], false);
        assert_eq!(parameters["required"], json!(["narratives"]));
        assert_eq!(
            parameters["properties"]
                .as_object()
                .map(|map| map.keys().cloned().collect::<Vec<_>>()),
            Some(vec!["narratives".to_owned()])
        );

        let narratives = narrative_schema(&tool);
        assert_eq!(narratives["type"], "array");
        assert_eq!(narratives["maxItems"], json!(4));
        assert!(
            narratives.get("minItems").is_none(),
            "a normal component must allow an empty narratives array: {narratives:?}"
        );

        let item = item_schema(&tool);
        assert_eq!(item["type"], "object");
        assert_eq!(item["additionalProperties"], false);
        assert_eq!(
            item["required"],
            json!(["purpose_key", "title", "purpose", "summary", "item_ids"])
        );
        let properties = item
            .get("properties")
            .and_then(Value::as_object)
            .expect("properties");
        let mut names: Vec<&str> = properties.keys().map(String::as_str).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            ["item_ids", "purpose", "purpose_key", "summary", "title"]
        );

        // `purpose_key` has no pattern: the core keeps normalising it.
        assert_eq!(properties["purpose_key"]["type"], "string");
        assert_eq!(properties["purpose_key"]["minLength"], json!(1));
        assert_eq!(properties["purpose_key"]["maxLength"], json!(100));
        assert!(properties["purpose_key"].get("pattern").is_none());
        assert_eq!(properties["title"]["minLength"], json!(1));
        assert_eq!(properties["title"]["maxLength"], json!(200));
        assert_eq!(properties["purpose"]["minLength"], json!(1));
        assert_eq!(properties["purpose"]["maxLength"], json!(2000));
        // `summary` is required but may be empty: there is no minLength.
        assert_eq!(properties["summary"]["type"], "string");
        assert_eq!(properties["summary"]["maxLength"], json!(2000));
        assert!(properties["summary"].get("minLength").is_none());

        let item_ids = properties["item_ids"].as_object().expect("item_ids schema");
        assert_eq!(item_ids["type"], "array");
        assert_eq!(item_ids["uniqueItems"], true);
        assert_eq!(item_ids["minItems"], json!(2));
        assert_eq!(item_ids["maxItems"], json!(12));
        assert_eq!(item_ids["items"]["type"], "string");
        assert_eq!(item_ids["items"]["format"], "uuid");
    }

    #[test]
    fn custom_limits_and_the_standalone_component_change_the_schema() {
        let custom = submit_narratives_tool(7, 3, 3500, false);
        assert_eq!(narrative_schema(&custom)["maxItems"], json!(7));
        assert!(narrative_schema(&custom).get("minItems").is_none());
        let custom_props = &item_schema(&custom)["properties"];
        assert_eq!(custom_props["purpose"]["maxLength"], json!(3500));
        let item_ids = &custom_props["item_ids"];
        assert_eq!(item_ids["minItems"], json!(2));
        assert_eq!(item_ids["maxItems"], json!(3));

        // A standalone component asks for exactly one single-member narrative.
        let standalone = submit_narratives_tool(1, 12, 1500, true);
        let narratives = narrative_schema(&standalone);
        assert_eq!(narratives["minItems"], json!(1));
        assert_eq!(narratives["maxItems"], json!(1));
        let standalone_props = &item_schema(&standalone)["properties"];
        assert_eq!(standalone_props["purpose"]["maxLength"], json!(1500));
        let item_ids = &standalone_props["item_ids"];
        assert_eq!(item_ids["minItems"], json!(1));
        assert_eq!(item_ids["maxItems"], json!(1));
    }

    #[test]
    fn only_one_correctly_named_tool_call_is_accepted() {
        let no_call = ChatReply {
            text: Some("{\"narratives\":[]}".to_owned()),
            tool_calls: Vec::new(),
        };
        let error = submission_arguments(&no_call).expect_err("text is never parsed");
        assert_eq!(error.code(), ErrorCode::InvalidJson);
        assert_eq!(error.message(), INVALID_TOOL_REPLY_MESSAGE);

        let two_calls = reply(vec![
            tool_call("a", SUBMIT_NARRATIVES_TOOL, json!({"narratives": []})),
            tool_call("b", SUBMIT_NARRATIVES_TOOL, json!({"narratives": []})),
        ]);
        let error = submission_arguments(&two_calls).expect_err("two calls are rejected");
        assert_eq!(error.code(), ErrorCode::ValidationError);
        assert_eq!(error.details()["field"], "tool_calls");

        let wrong_name = reply(vec![tool_call(
            "a",
            "submit_classification",
            json!({"narratives": []}),
        )]);
        let error = submission_arguments(&wrong_name).expect_err("a wrong name is rejected");
        assert_eq!(error.code(), ErrorCode::ValidationError);
        assert_eq!(error.details()["field"], "tool_calls");

        let accepted = reply(vec![tool_call(
            "a",
            SUBMIT_NARRATIVES_TOOL,
            json!({"narratives": [{"title": "标题"}]}),
        )]);
        let arguments = submission_arguments(&accepted).expect("the expected call is accepted");
        assert_eq!(arguments["narratives"][0]["title"], "标题");
    }
}
