//! Tolerant extraction of one model-produced JSON object.
//!
//! Real chat providers occasionally wrap the contract reply in a Markdown fence
//! or add a sentence of explanation before/after the object. The classification
//! compatibility path accepts that wrapping, but the reply still has to yield
//! exactly one JSON object; the caller keeps all structural and semantic
//! validation of the extracted object.
//!
//! Every failure is the same [`ErrorCode::InvalidJson`] error with a fixed
//! message. The model's text is never echoed into a message, a detail or a log
//! line.

use inflow_domain::models::JsonMap;
use inflow_domain::{ErrorCode, IwError};
use inflow_rag::ToolCall;
use serde_json::Value;

/// Fixed, model-text-free message for every unparseable reply.
const INVALID_MESSAGE: &str = "model output is not a JSON object";

/// One Markdown code fence delimiter.
const FENCE: &str = "```";

/// Extract one JSON object from a raw model reply.
///
/// `None`, blank text, malformed JSON, non-object JSON and an unterminated
/// object are all `invalid_json`; a leading Markdown fence and surrounding
/// explanation text are tolerated.
pub(crate) fn parse_object(raw: Option<&str>) -> crate::Result<Value> {
    let Some(text) = raw.map(str::trim).filter(|text| !text.is_empty()) else {
        return Err(invalid_json());
    };
    let candidate = strip_fence(text);
    if let Ok(value) = serde_json::from_str::<Value>(candidate) {
        if value.is_object() {
            return Ok(value);
        }
        // A well-formed answer of the wrong JSON type is still invalid: never
        // mine an object out of an array, string or number reply.
        return Err(invalid_json());
    }
    if let Some(object) = first_outer_object(candidate) {
        if let Ok(value) = serde_json::from_str::<Value>(object) {
            if value.is_object() {
                return Ok(value);
            }
        }
    }
    Err(invalid_json())
}

/// Drop a leading Markdown fence line and its matching trailing fence line.
///
/// Only a reply whose first line starts with a fence is unwrapped; a bare
/// object (or any other text) is returned unchanged.
fn strip_fence(text: &str) -> &str {
    let Some(first_line_end) = text.find('\n') else {
        return text;
    };
    if !text[..first_line_end].trim().starts_with(FENCE) {
        return text;
    }
    let body = text[first_line_end + 1..].trim_end();
    match body.rfind('\n') {
        Some(last_line_start) if body[last_line_start + 1..].trim() == FENCE => {
            &body[..last_line_start]
        }
        _ => body,
    }
}

/// Return the first balanced `{...}` substring.
///
/// Braces inside JSON strings and backslash-escaped quotes never change the
/// nesting depth, so an object containing `{`/`}` in a string value is returned
/// whole.
fn first_outer_object(text: &str) -> Option<&str> {
    let start = text.find('{')?;
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (offset, ch) in text[start..].char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => {
                // The scan starts on a `{`, so depth is at least one here.
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    let end = start + offset + ch.len_utf8();
                    return text.get(start..end);
                }
            }
            _ => {}
        }
    }
    None
}

fn invalid_json() -> inflow_domain::IwError {
    inflow_domain::IwError::new(ErrorCode::InvalidJson, INVALID_MESSAGE)
}

/// Append an assistant tool-call message followed by tool error feedback messages
/// so the chat provider can self-correct structural or schema validation errors.
pub(crate) fn append_tool_feedback(
    messages: &mut Vec<JsonMap>,
    text: Option<&str>,
    calls: &[ToolCall],
    error: &IwError,
    instruction: &str,
) {
    messages.push(assistant_tool_calls_message(text, calls));
    let output = serde_json::json!({
        "ok": false,
        "error": {
            "code": error.code().as_str(),
            "message": error.message(),
        },
        "instruction": instruction,
    });
    for call in calls {
        messages.push(tool_result_message(call, &output));
    }
}

fn assistant_tool_calls_message(text: Option<&str>, calls: &[ToolCall]) -> JsonMap {
    let mut message = JsonMap::new();
    message.insert("role".to_owned(), Value::String("assistant".to_owned()));
    message.insert(
        "content".to_owned(),
        Value::String(text.unwrap_or_default().to_owned()),
    );
    message.insert(
        "tool_calls".to_owned(),
        Value::Array(calls.iter().map(tool_call_message).collect()),
    );
    message
}

fn tool_call_message(call: &ToolCall) -> Value {
    let mut function = JsonMap::new();
    function.insert("name".to_owned(), Value::String(call.name.clone()));
    function.insert(
        "arguments".to_owned(),
        Value::String(encoded_value(&Value::Object(call.arguments.clone()))),
    );
    let mut payload = JsonMap::new();
    payload.insert("id".to_owned(), Value::String(call.id.clone()));
    payload.insert("type".to_owned(), Value::String("function".to_owned()));
    payload.insert("function".to_owned(), Value::Object(function));
    Value::Object(payload)
}

fn tool_result_message(call: &ToolCall, output: &Value) -> JsonMap {
    let mut message = JsonMap::new();
    message.insert("role".to_owned(), Value::String("tool".to_owned()));
    message.insert("tool_call_id".to_owned(), Value::String(call.id.clone()));
    message.insert("name".to_owned(), Value::String(call.name.clone()));
    message.insert("content".to_owned(), Value::String(encoded_value(output)));
    message
}

fn encoded_value(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_error| "{}".to_owned())
}

#[cfg(test)]
mod tests {
    use super::parse_object;
    use inflow_domain::ErrorCode;

    fn object(raw: &str) -> serde_json::Value {
        parse_object(Some(raw)).expect("a JSON object is extracted")
    }

    #[test]
    fn parses_a_bare_object() {
        let value = object(r#"{"category":"技术","tags":["SQLite"]}"#);
        assert_eq!(value["category"], "技术");
        assert_eq!(value["tags"][0], "SQLite");
    }

    #[test]
    fn parses_fenced_objects() {
        for raw in [
            "```json\n{\"category\":\"技术\"}\n```",
            "```JSON\n{\"category\":\"技术\"}\n```",
            "```\n{\"category\":\"技术\"}\n```",
            "```Json\n{\"category\":\"技术\"}\n``` \n",
            "```json\n{\"category\":\"技术\"}",
        ] {
            assert_eq!(object(raw)["category"], "技术", "{raw}");
        }
    }

    #[test]
    fn parses_an_object_surrounded_by_text() {
        for raw in [
            "Here is the JSON: {\"category\":\"技术\"}",
            "{\"category\":\"技术\"} and that is all",
            "Sure!\n```json\n{\"category\":\"技术\"}\n```\nHope this helps.",
            "prefix [not json] {\"category\":\"技术\"} suffix",
        ] {
            assert_eq!(object(raw)["category"], "技术", "{raw}");
        }
    }

    #[test]
    fn extracts_a_nested_object_with_braces_inside_strings() {
        let value = object(
            "Answer: {\"outer\":{\"inner\":1},\"text\":\"a {brace} and a \\\"quote\\\"\"} tail",
        );
        assert_eq!(value["outer"]["inner"], 1);
        assert_eq!(value["text"], "a {brace} and a \"quote\"");
    }

    #[test]
    fn rejects_non_object_json_values() {
        for raw in [
            "[{\"category\":\"技术\"}]",
            "\"a string {with braces}\"",
            "42",
            "true",
            "null",
            "[1,2,3]",
        ] {
            let error = parse_object(Some(raw)).expect_err("a non-object answer is invalid");
            assert_eq!(error.code(), ErrorCode::InvalidJson, "{raw}");
        }
    }

    #[test]
    fn rejects_empty_input() {
        for raw in [None, Some(""), Some("   \n\t ")] {
            let error = parse_object(raw).expect_err("an empty answer is invalid");
            assert_eq!(error.code(), ErrorCode::InvalidJson);
        }
    }

    #[test]
    fn unparseable_input_never_echoes_the_model_text() {
        let marker = "RAW-MODEL-OUTPUT-c7e";
        let raw = format!("{marker} {{\"category\":");
        let error = parse_object(Some(&raw)).expect_err("truncated JSON is invalid");
        assert_eq!(error.code(), ErrorCode::InvalidJson);
        assert_eq!(error.message(), "model output is not a JSON object");
        assert!(!error.message().contains(marker));
        assert!(!format!("{error:?}").contains(marker));
    }
}
