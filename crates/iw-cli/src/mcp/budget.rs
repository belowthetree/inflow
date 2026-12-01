use serde_json::{json, Value};

// ----------------------------------------------------------------------
// Output budget (Python `_fit` equivalent)
// ----------------------------------------------------------------------

/// Guarantee the payload fits `limit` characters of pretty JSON.
pub(super) fn fit(payload: Value, limit: usize) -> Value {
    if json_size(&payload) <= limit {
        return payload;
    }
    let item_id = payload
        .get("item_id")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let mut fitted = payload;
    if let Value::Object(fields) = &mut fitted {
        fields.insert("output_truncated".to_owned(), Value::Bool(true));
    }
    shrink_strings(&mut fitted, 64);
    drop_tail_until_it_fits(&mut fitted, limit);
    if fitted.get("content").and_then(Value::as_str).is_some() && json_size(&fitted) > limit {
        truncate_field_to_fit(&mut fitted, "content", limit);
    }
    if fitted
        .get("document")
        .and_then(|document| document.get("text"))
        .and_then(Value::as_str)
        .is_some()
        && json_size(&fitted) > limit
    {
        truncate_nested_text_to_fit(&mut fitted, "document", "text", limit);
    }
    if json_size(&fitted) > limit {
        shrink_strings(&mut fitted, 128);
    }
    for key in ["assets", "revisions", "sources", "item", "document"] {
        if json_size(&fitted) <= limit {
            break;
        }
        if let Value::Object(fields) = &mut fitted {
            fields.remove(key);
        }
    }
    if json_size(&fitted) <= limit {
        return fitted;
    }
    shrink_strings(&mut fitted, 32);
    if json_size(&fitted) <= limit {
        return fitted;
    }
    let mut minimal = json!({
        "ok": true,
        "output_truncated": true,
        "message": "response truncated to output limit",
    });
    if let Some(item_id) = item_id {
        if let Value::Object(fields) = &mut minimal {
            fields.insert("item_id".to_owned(), Value::String(item_id));
        }
    }
    if json_size(&minimal) <= limit {
        return minimal;
    }
    json!({"ok": true, "output_truncated": true})
}

/// The serialized size of one pretty JSON value (Unicode code points).
pub(super) fn json_size(value: &Value) -> usize {
    serde_json::to_string_pretty(value).map_or(usize::MAX, |text| text.chars().count())
}

/// Drop entries from the end of the result arrays until the payload fits.
pub(super) fn drop_tail_until_it_fits(fitted: &mut Value, limit: usize) {
    for key in ["results", "items", "entries"] {
        if fitted.get(key).and_then(Value::as_array).is_none() {
            continue;
        }
        while json_size(fitted) > limit {
            let length = fitted
                .get(key)
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            if length == 0 {
                break;
            }
            if key == "results" && length == 1 {
                shrink_strings(fitted, 32);
                if json_size(fitted) <= limit {
                    break;
                }
            }
            if let Some(Value::Array(items)) = fitted.get_mut(key) {
                items.pop();
            }
        }
        let length = fitted
            .get(key)
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        if let Some(count) = fitted.get_mut("count") {
            if count.is_number() {
                *count = json!(length);
            }
        }
    }
}

const PRESERVED_STRING_KEYS: [&str; 9] = [
    "ok",
    "id",
    "item_id",
    "document_id",
    "revision",
    "code",
    "output_truncated",
    "text_truncated",
    "snippet_truncated",
];

/// Shrink long strings in place, preserving identity/flag keys.
pub(super) fn shrink_strings(value: &mut Value, max_length: usize) {
    fn walk(value: &mut Value, max_length: usize, key: Option<&str>) {
        match value {
            Value::String(text) => {
                let preserved = key.is_some_and(|name| PRESERVED_STRING_KEYS.contains(&name));
                if preserved || text.chars().count() <= max_length {
                    return;
                }
                let truncated: String = text.chars().take(max_length).collect();
                *text = format!("{truncated}…");
            }
            Value::Array(items) => {
                for item in items {
                    walk(item, max_length, None);
                }
            }
            Value::Object(fields) => {
                for (name, item) in fields.iter_mut() {
                    walk(item, max_length, Some(name.as_str()));
                }
            }
            _ => {}
        }
    }
    walk(value, max_length, None);
}

pub(super) fn set_string_at(
    container: &mut Value,
    parent: Option<&str>,
    key: &str,
    value: String,
) -> bool {
    let target = match parent {
        Some(parent) => match container.get_mut(parent) {
            Some(target) => target,
            None => return false,
        },
        None => container,
    };
    match target {
        Value::Object(fields) => {
            fields.insert(key.to_owned(), Value::String(value));
            true
        }
        _ => false,
    }
}

/// Binary-search the largest prefix of a top-level string field that fits.
pub(super) fn truncate_field_to_fit(container: &mut Value, key: &str, limit: usize) {
    let Some(original) = container.get(key).and_then(Value::as_str) else {
        return;
    };
    let chars: Vec<char> = original.chars().collect();
    binary_search_prefix(chars.len(), |length| {
        let prefix: String = chars[..length].iter().collect();
        set_string_at(container, None, key, prefix);
        let flag = format!("{key}_truncated");
        if let Value::Object(fields) = &mut *container {
            fields.insert(flag, Value::Bool(true));
        }
        json_size(container) <= limit
    });
}

/// Binary-search the largest prefix of `container[parent][key]` that fits.
pub(super) fn truncate_nested_text_to_fit(
    container: &mut Value,
    parent: &str,
    key: &str,
    limit: usize,
) {
    let Some(original) = container
        .get(parent)
        .and_then(|inner| inner.get(key))
        .and_then(Value::as_str)
    else {
        return;
    };
    let chars: Vec<char> = original.chars().collect();
    binary_search_prefix(chars.len(), |length| {
        let prefix: String = chars[..length].iter().collect();
        set_string_at(container, Some(parent), key, prefix);
        let flag = format!("{key}_truncated");
        if let Some(Value::Object(fields)) = container.get_mut(parent) {
            fields.insert(flag, Value::Bool(true));
        }
        json_size(container) <= limit
    });
}

/// Find the largest fitting prefix length and leave the final prefix in place.
///
/// `apply` stores a candidate prefix and returns whether the container fits.
pub(super) fn binary_search_prefix(total: usize, mut apply: impl FnMut(usize) -> bool) {
    let mut low = 0usize;
    let mut high = total;
    while low < high {
        let midpoint = low + (high - low).div_ceil(2);
        if apply(midpoint) {
            low = midpoint;
        } else {
            high = midpoint - 1;
        }
    }
    let _ = apply(low);
}
