//! Minimal OOXML package access used by the hand-written PPTX fallback.
//!
//! The helpers are intentionally small: open a zip from memory, read one part,
//! and pull the `<a:t>` text runs out of a DrawingML part in document order.
//! Everything here is format-agnostic enough to be reused for DOCX
//! (`<w:t>`) should the docx-rs path ever need a fallback.

use std::io::{Cursor, Read};

use quick_xml::events::Event;
use quick_xml::Reader;
use zip::ZipArchive;

use crate::{ExtractError, Format};

/// A zip package opened from memory.
pub struct Package {
    archive: ZipArchive<Cursor<Vec<u8>>>,
}

impl Package {
    /// Opens an OOXML package.
    ///
    /// # Errors
    ///
    /// Returns [`ExtractError::Container`] when the bytes are not a zip
    /// container, which is what a truncated file looks like.
    pub fn open(bytes: &[u8]) -> Result<Self, ExtractError> {
        let archive = ZipArchive::new(Cursor::new(bytes.to_vec()))
            .map_err(|err| ExtractError::container(Format::Pptx, err.to_string()))?;
        Ok(Self { archive })
    }

    /// Every part name in the package.
    pub fn part_names(&mut self) -> Vec<String> {
        self.archive
            .file_names()
            .filter_map(|name| name.ok().map(|name| name.into_owned()))
            .collect()
    }

    /// Reads one part by its full name (for example `ppt/slides/slide1.xml`).
    ///
    /// # Errors
    ///
    /// Returns [`ExtractError::Malformed`] when the part is missing or cannot
    /// be decompressed.
    pub fn read_part(&mut self, name: &str) -> Result<Vec<u8>, ExtractError> {
        let mut file = self.archive.by_name(name).map_err(|err| {
            ExtractError::malformed(Format::Pptx, name.to_owned(), err.to_string())
        })?;
        let mut data = Vec::new();
        file.read_to_end(&mut data).map_err(|err| {
            ExtractError::malformed(Format::Pptx, name.to_owned(), err.to_string())
        })?;
        Ok(data)
    }

    /// Reads a part and returns `None` when it does not exist.
    pub fn try_read_part(&mut self, name: &str) -> Option<Vec<u8>> {
        self.read_part(name).ok()
    }
}

/// Resolves the five predefined entities in an already-decoded text run.
///
/// Unparseable escapes are kept verbatim rather than dropped.
#[must_use]
pub fn unescape_text(raw: &str) -> std::borrow::Cow<'_, str> {
    quick_xml::escape::unescape(raw).unwrap_or(std::borrow::Cow::Borrowed(raw))
}

/// Text of a DrawingML part, one entry per paragraph (`<a:p>`).
///
/// Only `<a:t>` runs are read. When `skip_fields` is set, text inside
/// `<a:fld>` (the slide-number placeholder, for example) is dropped so notes
/// do not gain a stray page number.
///
/// # Errors
///
/// Returns [`ExtractError::Malformed`] when the XML cannot be parsed.
pub fn drawing_text(
    part: &str,
    xml: &[u8],
    skip_fields: bool,
) -> Result<Vec<String>, ExtractError> {
    let mut reader = Reader::from_reader(xml);
    reader.config_mut().check_end_names = false;
    let mut buffer = Vec::new();
    let mut paragraphs: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut in_text = false;
    let mut field_depth = 0usize;

    loop {
        let event = reader.read_event_into(&mut buffer).map_err(|err| {
            ExtractError::malformed(Format::Pptx, part.to_owned(), err.to_string())
        })?;
        match event {
            Event::Start(ref element) => match element.name().local_name().as_ref() {
                "t" => in_text = true,
                "fld" if skip_fields => field_depth += 1,
                _ => {}
            },
            Event::Empty(_) => {}
            Event::End(ref element) => match element.name().local_name().as_ref() {
                "t" => in_text = false,
                "p" => {
                    let line = current.trim();
                    if !line.is_empty() {
                        paragraphs.push(line.to_owned());
                    }
                    current.clear();
                }
                "fld" if skip_fields => field_depth = field_depth.saturating_sub(1),
                _ => {}
            },
            Event::Text(ref text) if in_text && field_depth == 0 => {
                let raw = text.xml10_content();
                current.push_str(&unescape_text(&raw));
            }
            Event::GeneralRef(ref reference) if in_text && field_depth == 0 => {
                push_reference(&mut current, &reference.xml10_content());
            }
            Event::Eof => break,
            _ => {}
        }
        buffer.clear();
    }

    Ok(paragraphs)
}

/// Resolves the five XML entity names plus numeric character references.
///
/// Unknown references are kept verbatim so nothing silently disappears from
/// the searchable text.
fn push_reference(out: &mut String, name: &str) {
    match name {
        "amp" => out.push('&'),
        "lt" => out.push('<'),
        "gt" => out.push('>'),
        "quot" => out.push('"'),
        "apos" => out.push('\''),
        _ => {
            let code = name
                .strip_prefix("#x")
                .or_else(|| name.strip_prefix("#X"))
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| {
                    name.strip_prefix('#')
                        .and_then(|dec| dec.parse::<u32>().ok())
                });
            match code.and_then(char::from_u32) {
                Some(character) => out.push(character),
                None => {
                    out.push('&');
                    out.push_str(name);
                    out.push(';');
                }
            }
        }
    }
}
