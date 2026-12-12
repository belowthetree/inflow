use std::collections::BTreeMap;

use inflow_domain::error::Result;
use serde_json::Value;

use crate::contracts::{ChatReply, ToolCall};

use super::{
    chat_label, ensure_tool_call_budget, parse_tool_arguments_text, provider_error,
    scrub_external_text, truncate_chars, MAX_CHAT_REPLY_CHARS, MAX_CHAT_TOOL_CALLS,
};

// ----------------------------------------------------------------------
// Streaming
// ----------------------------------------------------------------------

/// Incremental reply text with the same hard character cap as the buffered
/// reply, plus the accumulated tool-call fragments keyed by wire `index`.
#[derive(Default)]
pub(super) struct StreamState {
    text: String,
    text_chars: usize,
    calls: BTreeMap<usize, CallParts>,
}

#[derive(Default)]
struct CallParts {
    id: String,
    name: String,
    arguments: String,
}

impl StreamState {
    /// Append one content fragment and forward the accepted piece exactly once.
    fn add_text(
        &mut self,
        raw: Option<&Value>,
        provider: &str,
        on_text: &mut dyn FnMut(&str),
    ) -> Result<()> {
        let Some(raw) = raw.filter(|value| !value.is_null()) else {
            return Ok(());
        };
        let Value::String(text) = raw else {
            return Err(provider_error(
                provider,
                format!("{} returned non-text content", chat_label(provider)),
            ));
        };
        if text.is_empty() {
            return Ok(());
        }
        let remaining = MAX_CHAT_REPLY_CHARS.saturating_sub(self.text_chars);
        if remaining == 0 {
            return Ok(());
        }
        let piece = truncate_chars(text, remaining);
        self.text.push_str(piece);
        self.text_chars += piece.chars().count();
        on_text(piece);
        Ok(())
    }

    /// Accumulate one `tool_calls` fragment array by `index`.
    fn add_tool_fragments(&mut self, raw: Option<&Value>, provider: &str) -> Result<()> {
        let Some(raw) = raw.filter(|value| !value.is_null()) else {
            return Ok(());
        };
        let items = raw.as_array().ok_or_else(|| {
            provider_error(provider, "chat endpoint returned malformed tool calls")
        })?;
        for (position, item) in items.iter().enumerate() {
            let entry = item.as_object().ok_or_else(|| {
                provider_error(provider, "chat endpoint returned a malformed tool call")
            })?;
            let index = stream_call_index(entry.get("index"), position, provider)?;
            let parts = self.calls.entry(index).or_default();
            if let Some(Value::String(id)) = entry.get("id") {
                parts.id.push_str(id);
            }
            let Some(function) = entry.get("function") else {
                continue;
            };
            if function.is_null() {
                continue;
            }
            let function = function.as_object().ok_or_else(|| {
                provider_error(provider, "chat endpoint returned a malformed tool call")
            })?;
            if let Some(Value::String(name)) = function.get("name") {
                parts.name.push_str(name);
            }
            match function.get("arguments") {
                None | Some(Value::Null) => {}
                Some(Value::String(fragment)) => parts.arguments.push_str(fragment),
                Some(Value::Object(map)) => {
                    parts.arguments = Value::Object(map.clone()).to_string();
                }
                Some(_) => {
                    return Err(provider_error(provider, "tool arguments must be an object"))
                }
            }
        }
        Ok(())
    }

    /// Finish the stream into the frozen reply shape.
    pub(super) fn finish(self, provider: &str, require_id: bool) -> Result<ChatReply> {
        let Self {
            text,
            calls,
            text_chars: _,
        } = self;
        let reply_text = if text.is_empty() {
            None
        } else {
            Some(text.trim().to_owned())
        };
        let tool_calls = finish_stream_calls(calls, provider, require_id)?;
        Ok(ChatReply {
            text: reply_text,
            tool_calls,
        })
    }
}

fn stream_call_index(raw: Option<&Value>, position: usize, provider: &str) -> Result<usize> {
    let index = match raw {
        None => Some(position),
        Some(Value::Number(number)) => number
            .as_u64()
            .and_then(|value| usize::try_from(value).ok()),
        Some(_) => None,
    }
    .ok_or_else(|| provider_error(provider, "chat endpoint returned a malformed tool call"))?;
    if index >= MAX_CHAT_TOOL_CALLS {
        return Err(provider_error(
            provider,
            "chat endpoint requested too many tool calls",
        ));
    }
    Ok(index)
}

fn finish_stream_calls(
    calls: BTreeMap<usize, CallParts>,
    provider: &str,
    require_id: bool,
) -> Result<Vec<ToolCall>> {
    ensure_tool_call_budget(calls.len(), provider)?;
    let mut result = Vec::with_capacity(calls.len());
    for (index, parts) in calls {
        let name = parts.name.trim();
        if name.is_empty() {
            return Err(provider_error(provider, "tool call has no name"));
        }
        let id = if parts.id.trim().is_empty() {
            if require_id {
                return Err(provider_error(provider, "tool call has no id"));
            }
            format!("call_{index}")
        } else {
            parts.id.trim().to_owned()
        };
        let arguments = parse_tool_arguments_text(&parts.arguments, provider)?;
        result.push(ToolCall {
            id,
            name: name.to_owned(),
            arguments,
        });
    }
    Ok(result)
}

/// Consume one SSE line; `true` means the `[DONE]` marker ended the stream.
pub(super) fn consume_openai_sse_line(
    line: &str,
    provider: &str,
    state: &mut StreamState,
    on_text: &mut dyn FnMut(&str),
) -> Result<bool> {
    let stripped = line.trim();
    if stripped.is_empty() || stripped.starts_with(':') {
        return Ok(false);
    }
    let Some(data) = stripped.strip_prefix("data:") else {
        return Ok(false);
    };
    let data = data.trim();
    if data.is_empty() {
        return Ok(false);
    }
    if data == "[DONE]" {
        return Ok(true);
    }
    let chunk: Value = serde_json::from_str(data)
        .map_err(|_| provider_error(provider, "chat endpoint returned invalid JSON stream"))?;
    let Value::Object(chunk) = chunk else {
        return Err(provider_error(
            provider,
            "chat endpoint returned unexpected stream data",
        ));
    };
    let Some(Value::Array(choices)) = chunk.get("choices") else {
        return Ok(false);
    };
    let Some(Value::Object(first)) = choices.first() else {
        return Ok(false);
    };
    let Some(Value::Object(delta)) = first.get("delta") else {
        return Ok(false);
    };
    state.add_text(delta.get("content"), provider, on_text)?;
    state.add_tool_fragments(delta.get("tool_calls"), provider)?;
    Ok(false)
}

/// Consume one Ollama NDJSON line; `true` means `done` ended the stream.
pub(super) fn consume_ollama_ndjson_line(
    line: &str,
    provider: &str,
    credential: Option<&str>,
    state: &mut StreamState,
    on_text: &mut dyn FnMut(&str),
) -> Result<bool> {
    let stripped = line.trim();
    if stripped.is_empty() {
        return Ok(false);
    }
    let chunk: Value = serde_json::from_str(stripped)
        .map_err(|_| provider_error(provider, "Ollama chat returned invalid JSON stream"))?;
    let Value::Object(chunk) = chunk else {
        return Err(provider_error(
            provider,
            "Ollama chat returned unexpected stream data",
        ));
    };
    if let Some(Value::String(error)) = chunk.get("error") {
        let error = error.trim();
        if !error.is_empty() {
            let message = scrub_stream_error(error, credential);
            return Err(provider_error(
                provider,
                format!("Ollama chat stream reported an error: {message}"),
            ));
        }
    }
    if let Some(Value::Object(message)) = chunk.get("message") {
        state.add_text(message.get("content"), provider, on_text)?;
        state.add_tool_fragments(message.get("tool_calls"), provider)?;
    }
    Ok(matches!(chunk.get("done"), Some(Value::Bool(true))))
}

fn scrub_stream_error(raw: &str, credential: Option<&str>) -> String {
    let message = scrub_external_text(raw, credential);
    if message.is_empty() {
        "upstream error".to_owned()
    } else {
        message
    }
}
