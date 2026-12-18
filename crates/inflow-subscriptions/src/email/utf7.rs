//! IMAP Modified UTF-7 encoder/decoder (RFC 3501 §5.1.3) for non-ASCII mailbox names.

use base64::engine::general_purpose::STANDARD_NO_PAD;
use base64::Engine as _;

/// Encode a UTF-8 mailbox name into IMAP Modified UTF-7 (e.g. `邮件 & 通知` -> `&kQ594Q- &- &kBp3pA-`).
#[must_use]
pub fn encode_mailbox_name(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut non_ascii_buf: Vec<u16> = Vec::new();

    let flush_non_ascii = |buf: &mut Vec<u16>, target: &mut String| {
        if buf.is_empty() {
            return;
        }
        let mut bytes = Vec::with_capacity(buf.len() * 2);
        for &unit in buf.iter() {
            bytes.extend_from_slice(&unit.to_be_bytes());
        }
        let b64 = STANDARD_NO_PAD.encode(&bytes).replace('/', ",");
        target.push('&');
        target.push_str(&b64);
        target.push('-');
        buf.clear();
    };

    for ch in input.chars() {
        let code = ch as u32;
        if (0x20..=0x7e).contains(&code) {
            flush_non_ascii(&mut non_ascii_buf, &mut out);
            if ch == '&' {
                out.push_str("&-");
            } else {
                out.push(ch);
            }
        } else {
            let mut u16_pair = [0u16; 2];
            for unit in ch.encode_utf16(&mut u16_pair) {
                non_ascii_buf.push(*unit);
            }
        }
    }
    flush_non_ascii(&mut non_ascii_buf, &mut out);
    out
}

/// Decode an IMAP Modified UTF-7 mailbox name back to UTF-8, falling back gracefully on malformed runs.
#[must_use]
pub fn decode_mailbox_name(encoded: &str) -> String {
    let mut out = String::with_capacity(encoded.len());
    let bytes = encoded.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            if let Some(rel_end) = bytes[i + 1..].iter().position(|&b| b == b'-') {
                if rel_end == 0 {
                    out.push('&');
                    i += 2;
                    continue;
                }
                let raw_chunk = &encoded[i + 1..i + 1 + rel_end];
                if let Some(decoded) = decode_modified_b64_utf16(raw_chunk) {
                    out.push_str(&decoded);
                    i += 1 + rel_end + 1;
                    continue;
                }
            }
            out.push('&');
            i += 1;
        } else {
            let rest = &encoded[i..];
            if let Some(ch) = rest.chars().next() {
                out.push(ch);
                i += ch.len_utf8();
            } else {
                break;
            }
        }
    }
    out
}

fn decode_modified_b64_utf16(chunk: &str) -> Option<String> {
    if !chunk.is_ascii() {
        return None;
    }
    let normalized = chunk.replace(',', "/");
    let raw = STANDARD_NO_PAD.decode(normalized.as_bytes()).ok()?;
    if raw.len() % 2 != 0 {
        return None;
    }
    let mut units = Vec::with_capacity(raw.len() / 2);
    for pair in raw.as_chunks::<2>().0 {
        units.push(u16::from_be_bytes(*pair));
    }
    String::from_utf16(&units).ok()
}
