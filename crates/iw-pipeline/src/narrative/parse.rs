//! Strict validation of one model reply against the ids the model was given.

use std::collections::BTreeSet;

use serde_json::Value;

use iw_domain::ids::ItemId;
use iw_domain::{IwError, Result};

use crate::contracts::bounded_text;

use super::plan::minimum_members;
use super::{MAX_PURPOSE_CHARS, MAX_PURPOSE_KEY_CHARS, MAX_SUMMARY_CHARS, MAX_TITLE_CHARS};

/// One validated model proposal. Member ids are canonical strings, sorted.
pub(super) struct Proposal {
    pub(super) purpose_key: String,
    pub(super) title: String,
    pub(super) purpose: String,
    pub(super) summary: String,
    pub(super) item_ids: Vec<String>,
}

/// Parse and strictly validate one model reply against the ids the model was
/// actually given.
///
/// The reply is unwrapped from an optional Markdown fence or surrounding
/// explanation text by [`crate::model_json::parse_object`]; an empty,
/// unparseable or non-object reply is `invalid_json`, every structural or
/// semantic violation is `validation_error`.
pub(super) fn parse_reply(
    raw: Option<&str>,
    prompt_item_ids: &BTreeSet<ItemId>,
    max_narratives: usize,
    max_items: usize,
) -> Result<Vec<Proposal>> {
    let value = crate::model_json::parse_object(raw)?;
    let object = value
        .as_object()
        .ok_or_else(|| IwError::validation("reply", "the model reply must be a JSON object"))?;
    for key in object.keys() {
        if key != "narratives" {
            return Err(IwError::validation(
                "reply",
                "the model reply contains an unknown field",
            ));
        }
    }
    let narratives = object
        .get("narratives")
        .ok_or_else(|| {
            IwError::validation("narratives", "the model reply is missing 'narratives'")
        })?
        .as_array()
        .ok_or_else(|| IwError::validation("narratives", "narratives must be an array"))?;
    if narratives.len() > max_narratives {
        return Err(IwError::validation(
            "narratives",
            format!("narratives must contain at most {max_narratives} entries"),
        ));
    }
    let mut proposals = Vec::with_capacity(narratives.len());
    for entry in narratives {
        proposals.push(parse_proposal(entry, prompt_item_ids, max_items)?);
    }
    Ok(proposals)
}

fn parse_proposal(
    entry: &Value,
    prompt_item_ids: &BTreeSet<ItemId>,
    max_items: usize,
) -> Result<Proposal> {
    let object = entry
        .as_object()
        .ok_or_else(|| IwError::validation("narratives", "each narrative must be a JSON object"))?;
    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "purpose_key" | "title" | "purpose" | "summary" | "item_ids"
        ) {
            return Err(IwError::validation(
                "narratives",
                "a narrative contains an unknown field",
            ));
        }
    }

    let purpose_key_text = text_field(object, "purpose_key")?;
    let purpose_key = normalize_purpose_key(purpose_key_text)?;
    let title = bounded_text(text_field(object, "title")?, "title", MAX_TITLE_CHARS)?;
    let purpose = bounded_text(text_field(object, "purpose")?, "purpose", MAX_PURPOSE_CHARS)?;
    let summary = bounded_summary(text_field(object, "summary")?)?;

    let ids_value = object
        .get("item_ids")
        .ok_or_else(|| IwError::validation("item_ids", "the model reply is missing 'item_ids'"))?;
    let ids = ids_value
        .as_array()
        .ok_or_else(|| IwError::validation("item_ids", "item_ids must be an array of strings"))?;
    let mut unique: BTreeSet<ItemId> = BTreeSet::new();
    for value in ids {
        let Some(text) = value.as_str() else {
            return Err(IwError::validation(
                "item_ids",
                "item_ids must be an array of strings",
            ));
        };
        let item_id = ItemId::parse(text, "item_ids").map_err(|_| {
            IwError::validation("item_ids", "item_ids must contain canonical item ids")
        })?;
        if !prompt_item_ids.contains(&item_id) {
            return Err(IwError::validation(
                "item_ids",
                "the model reply referenced an item id that was not provided",
            ));
        }
        if !unique.insert(item_id) {
            return Err(IwError::validation(
                "item_ids",
                "item_ids must not contain duplicates",
            ));
        }
    }
    // A prompt that contains exactly one item id is a standalone prompt: its
    // narrative must reference exactly that one id. Every other prompt keeps
    // the historical "at least two members" rule.
    let minimum = minimum_members(prompt_item_ids);
    if unique.len() < minimum {
        return Err(IwError::validation(
            "item_ids",
            if minimum == 1 {
                "a standalone narrative must reference exactly one item"
            } else {
                "a narrative must reference at least two items"
            },
        ));
    }
    if unique.len() > max_items {
        return Err(IwError::validation(
            "item_ids",
            format!("a narrative must reference at most {max_items} items"),
        ));
    }
    let item_ids: Vec<String> = unique
        .into_iter()
        .map(|item_id| item_id.to_string())
        .collect();

    Ok(Proposal {
        purpose_key,
        title,
        purpose,
        summary,
        item_ids,
    })
}

fn text_field<'a>(object: &'a serde_json::Map<String, Value>, field: &str) -> Result<&'a str> {
    let value = object.get(field).ok_or_else(|| {
        IwError::validation(field, format!("the model reply is missing '{field}'"))
    })?;
    let text = value
        .as_str()
        .ok_or_else(|| IwError::validation(field, format!("{field} must be a string")))?;
    if text.contains('\u{0}') {
        return Err(IwError::validation(
            field,
            format!("{field} must not contain NUL"),
        ));
    }
    Ok(text)
}

/// Trim, lowercase and turn Unicode whitespace runs into single underscores.
fn normalize_purpose_key(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(IwError::validation(
            "purpose_key",
            "purpose_key must not be empty",
        ));
    }
    let mut normalized = String::with_capacity(trimmed.len());
    let mut in_whitespace = false;
    for ch in trimmed.chars() {
        if ch.is_whitespace() {
            if !in_whitespace {
                normalized.push('_');
                in_whitespace = true;
            }
        } else {
            normalized.push(ch);
            in_whitespace = false;
        }
    }
    let normalized = normalized.to_lowercase();
    if normalized.chars().count() > MAX_PURPOSE_KEY_CHARS {
        return Err(IwError::validation(
            "purpose_key",
            format!("purpose_key must be at most {MAX_PURPOSE_KEY_CHARS} characters"),
        ));
    }
    Ok(normalized)
}

/// Trim an optional-but-required summary field and bound it.
fn bounded_summary(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.chars().count() > MAX_SUMMARY_CHARS {
        return Err(IwError::validation(
            "summary",
            format!("summary must be at most {MAX_SUMMARY_CHARS} characters"),
        ));
    }
    Ok(trimmed.to_owned())
}
