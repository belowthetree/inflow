//! Conservative redaction for diagnostics derived from untrusted external tools.
//!
//! Absolute paths and credential-shaped text are not clipped token by token:
//! doing so leaks the remainder of paths containing spaces. When either shape
//! is present the complete diagnostic is replaced by a fixed placeholder.

/// Replace sensitive diagnostic text and bound the result by Unicode scalars.
///
/// A diagnostic containing an absolute path becomes `"<path>"`; one containing
/// a credential/token shape becomes `"<secret>"`. Other text is flattened to
/// one line and truncated to `max_chars`. This helper deliberately favours
/// losing an external diagnostic over leaking local or secret data.
#[must_use]
pub fn redact_sensitive(value: &str, max_chars: usize) -> String {
    let cleaned = if contains_absolute_path(value) {
        "<path>".to_owned()
    } else if contains_secret_shape(value) {
        "<secret>".to_owned()
    } else {
        value.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    cleaned.chars().take(max_chars).collect()
}

fn contains_absolute_path(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    if lower.contains("file://") || value.contains("\\\\") {
        return true;
    }
    let bytes = value.as_bytes();
    if bytes.windows(3).any(|window| {
        window[0].is_ascii_alphabetic()
            && window[1] == b':'
            && (window[2] == b'\\' || window[2] == b'/')
    }) {
        return true;
    }
    value.split_whitespace().any(|token| {
        let token = token.trim_start_matches(['(', '[', '{', '\'', '"']);
        token.len() > 1 && token.starts_with('/')
    })
}

fn contains_secret_shape(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    const MARKERS: &[&str] = &[
        "authorization",
        "api_key",
        "api-key",
        "apikey",
        "bearer ",
        "cookie",
        "credential",
        "password",
        "passwd",
        "private_key",
        "private-key",
        "secret",
        "token",
    ];
    MARKERS.iter().any(|marker| lower.contains(marker))
}

#[cfg(test)]
mod tests {
    use super::redact_sensitive;

    #[test]
    fn paths_are_redacted_whole_even_with_prefixes_spaces_or_unicode() {
        for value in [
            "failed at C:\\Users\\Alice Smith\\scan.png with details",
            "open /home/alice/My Documents/scan.png failed",
            "share \\\\server\\private\\scan.png failed",
            "share //server/private/scan.png failed",
            "uri file:///C:/private/scan.png failed",
            "前缀 /tmp/扫描 图.png 后缀",
        ] {
            assert_eq!(redact_sensitive(value, 300), "<path>", "{value:?}");
        }
    }

    #[test]
    fn credential_shaped_output_never_leaks_the_original_value() {
        for value in [
            "Authorization: Bearer abc.def.ghi",
            "api_key=super-secret-value",
            "password = hunter2",
            "token: opaque-user-data",
        ] {
            assert_eq!(redact_sensitive(value, 300), "<secret>", "{value:?}");
        }
    }

    #[test]
    fn ordinary_diagnostics_are_flattened_and_bounded_without_splitting_unicode() {
        assert_eq!(
            redact_sensitive("bad\r\nimage\tdata", 300),
            "bad image data"
        );
        assert_eq!(redact_sensitive("一 二三四", 4), "一 二三");
        assert_eq!(redact_sensitive("ordinary", 0), "");
        assert_eq!(redact_sensitive("C:\\private\\scan.png", 0), "");
        assert_eq!(redact_sensitive("token=abc", 3), "<se");
    }
}
