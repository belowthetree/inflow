//! DOCX parsing with `docx-rs`.
//!
//! The reader walks the parsed body in document order (paragraphs and tables
//! interleaved exactly as they appear), then appends the page header/footer
//! texts that `docx-rs` exposes. The core-property title is read directly from
//! `docProps/core.xml` because `docx-rs` does not parse that part.
//!
//! Images are only counted: OCR is a separate adapter in M3 and the capture
//! layer always keeps the original file. Macros are never executed, external
//! relationships are never followed, and hyperlink anchor text is treated as
//! ordinary paragraph text.
//!
//! `docx-rs` contains internal `expect` calls, so malformed input may panic.
//! This plugin is always called through [`crate::registry::ParserRegistry`],
//! which wraps plugin code in `catch_unwind`; a panic there becomes a retryable
//! `parse_failed` instead of taking the process down.

use docx_rs::{
    read_docx_with_options, DocumentChild, Docx, FooterChild, HeaderChild, Paragraph,
    ParagraphChild, ReadDocxOptions, Run, RunChild, TableCellContent, TableChild, TableRowChild,
};
use inflow_domain::limits;
use inflow_domain::models::JsonMap;
use inflow_domain::{ErrorCode, IwError, Result};
use quick_xml::events::Event;
use quick_xml::Reader;
use serde_json::Value;

use crate::archive::{ensure_zip_budget, push_reference, push_text, Package};
use crate::contracts::{ParseInput, ParsedDocument, Parser, ParserCapabilities};
use crate::text::clamp_text;

/// Stable parser id of the DOCX plugin.
pub const DOCX_PARSER_ID: &str = "builtin.docx";
/// Stable parser version of the DOCX plugin.
pub const DOCX_PARSER_VERSION: &str = "1";

const DOCX_MIME_TYPES: [&str; 1] =
    ["application/vnd.openxmlformats-officedocument.wordprocessingml.document"];
const DOCX_EXTENSIONS: [&str; 1] = [".docx"];
const DOCX_PRIORITY: i32 = 30;
const CORE_PART: &str = "docProps/core.xml";

/// Word document parser (`builtin.docx`).
#[derive(Debug, Clone)]
pub struct DocxParser {
    capabilities: ParserCapabilities,
}

impl DocxParser {
    /// Build the parser with its frozen id, version and capabilities.
    ///
    /// # Errors
    ///
    /// `validation_error` only if a compiled-in capability rule is malformed.
    pub fn try_new() -> Result<Self> {
        Ok(Self {
            capabilities: ParserCapabilities::new(DOCX_PRIORITY)
                .with_mime_types(DOCX_MIME_TYPES)?
                .with_extensions(DOCX_EXTENSIONS)?,
        })
    }
}

impl Parser for DocxParser {
    fn id(&self) -> &str {
        DOCX_PARSER_ID
    }

    fn version(&self) -> &str {
        DOCX_PARSER_VERSION
    }

    fn capabilities(&self) -> &ParserCapabilities {
        &self.capabilities
    }

    fn parse(&self, input: &ParseInput) -> Result<ParsedDocument> {
        // The unified ZIP budget runs before docx-rs sees the bytes: a non-ZIP
        // or broken container is `invalid_office_package`, never `invalid_docx`.
        ensure_zip_budget(input.data())?;

        let options = ReadDocxOptions::default().with_image_previews(false);
        let docx = read_docx_with_options(input.data(), options).map_err(|_| {
            IwError::new(ErrorCode::InvalidDocx, "DOCX cannot be parsed")
                .with_detail("reason", "the wordprocessingml package could not be read")
        })?;

        let mut parts: Vec<String> = Vec::new();
        let mut paragraph_count = 0_usize;
        let mut table_count = 0_usize;
        let mut ignored_children = 0_usize;

        for child in &docx.document.children {
            match child {
                DocumentChild::Paragraph(paragraph) => {
                    paragraph_count += 1;
                    push_paragraph(&mut parts, paragraph);
                }
                DocumentChild::Table(table) => {
                    table_count += 1;
                    push_table(&mut parts, table, &mut ignored_children);
                }
                _ => ignored_children += 1,
            }
        }

        let mut warnings: Vec<String> = Vec::new();
        let (headers, header_tables) = header_texts(&docx, &mut ignored_children);
        let (footers, footer_tables) = footer_texts(&docx, &mut ignored_children);
        if header_tables > 0 {
            warnings.push("a table inside the page header was not read".to_owned());
        }
        if footer_tables > 0 {
            warnings.push("a table inside the page footer was not read".to_owned());
        }
        if !headers.is_empty() {
            parts.push("# Header".to_owned());
            parts.extend(headers);
        }
        if !footers.is_empty() {
            parts.push("# Footer".to_owned());
            parts.extend(footers);
        }

        let canonical = parts.join("\n");
        if canonical.trim().is_empty() {
            return Err(IwError::new(
                ErrorCode::DocxNoText,
                "DOCX contains no readable text",
            ));
        }

        let image_count = docx.images.len();
        if image_count > 0 {
            warnings.push(format!(
                "{image_count} embedded image(s) were not OCR'd in this milestone"
            ));
        }
        if ignored_children > 0 {
            warnings.push(
                "tracked changes, fields and content controls were skipped; only runs and hyperlinks are read"
                    .to_owned(),
            );
        }

        let (canonical, warnings) = clamp_text(&canonical, warnings);
        let title = read_core_title(input.data());
        let mut metadata = JsonMap::new();
        metadata.insert("size_bytes".to_owned(), Value::from(input.size_bytes()));
        metadata.insert("paragraph_count".to_owned(), Value::from(paragraph_count));
        metadata.insert("table_count".to_owned(), Value::from(table_count));
        metadata.insert("image_count".to_owned(), Value::from(image_count));

        Ok(
            ParsedDocument::new(canonical, DOCX_PARSER_ID, DOCX_PARSER_VERSION)?
                .with_title(title.as_deref())
                .with_metadata(metadata)
                .with_warnings(warnings)
                .with_source_locator(input.source_locator()),
        )
    }
}

/// Push one body paragraph when it carries visible text.
fn push_paragraph(parts: &mut Vec<String>, paragraph: &Paragraph) {
    let text = paragraph_text(paragraph);
    let text = text.trim();
    if !text.is_empty() {
        parts.push(text.to_owned());
    }
}

/// Push one table row by row, matching the legacy `" | "` cell separator.
fn push_table(parts: &mut Vec<String>, table: &docx_rs::Table, ignored: &mut usize) {
    for child in &table.rows {
        let TableChild::TableRow(row) = child;
        let mut cells: Vec<String> = Vec::new();
        for cell in &row.cells {
            let TableRowChild::TableCell(cell) = cell;
            let mut text = String::new();
            for content in &cell.children {
                match content {
                    TableCellContent::Paragraph(paragraph) => {
                        let part = paragraph_text(paragraph);
                        let part = part.trim();
                        if !part.is_empty() {
                            if !text.is_empty() {
                                text.push(' ');
                            }
                            text.push_str(part);
                        }
                    }
                    _ => *ignored += 1,
                }
            }
            cells.push(text.split_whitespace().collect::<Vec<_>>().join(" "));
        }
        let line = cells
            .iter()
            .map(|cell| cell.trim())
            .filter(|cell| !cell.is_empty())
            .collect::<Vec<_>>()
            .join(" | ");
        if !line.is_empty() {
            parts.push(line);
        }
    }
}

/// Visible text of one paragraph, including hyperlink anchor text.
///
/// Hyperlinks are followed with an explicit stack instead of recursion so a
/// deeply nested document cannot overflow the parser stack.
fn paragraph_text(paragraph: &Paragraph) -> String {
    let mut out = String::new();
    let mut stack: Vec<&ParagraphChild> = paragraph.children.iter().rev().collect();
    while let Some(child) = stack.pop() {
        match child {
            ParagraphChild::Run(run) => out.push_str(&run_text(run)),
            ParagraphChild::Hyperlink(link) => {
                for child in link.children.iter().rev() {
                    stack.push(child);
                }
            }
            _ => {}
        }
    }
    out
}

/// Visible run text. Field instructions and drawings are deliberately skipped.
fn run_text(run: &Run) -> String {
    let mut out = String::new();
    for child in &run.children {
        match child {
            RunChild::Text(text) => out.push_str(&text.text),
            RunChild::Tab(_) | RunChild::PTab(_) => out.push('\t'),
            RunChild::Break(_) | RunChild::CarriageReturn(_) => out.push('\n'),
            _ => {}
        }
    }
    out
}

fn header_texts(docx: &Docx, ignored: &mut usize) -> (Vec<String>, usize) {
    let section = &docx.document.section_property;
    let mut texts: Vec<String> = Vec::new();
    let mut tables = 0_usize;
    for slot in [
        section.header.as_ref(),
        section.first_header.as_ref(),
        section.even_header.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        for child in &slot.1.children {
            match child {
                HeaderChild::Paragraph(paragraph) => collect_special(paragraph, &mut texts),
                HeaderChild::Table(_) => tables += 1,
                _ => *ignored += 1,
            }
        }
    }
    (texts, tables)
}

fn footer_texts(docx: &Docx, ignored: &mut usize) -> (Vec<String>, usize) {
    let section = &docx.document.section_property;
    let mut texts: Vec<String> = Vec::new();
    let mut tables = 0_usize;
    for slot in [
        section.footer.as_ref(),
        section.first_footer.as_ref(),
        section.even_footer.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        for child in &slot.1.children {
            match child {
                FooterChild::Paragraph(paragraph) => collect_special(paragraph, &mut texts),
                FooterChild::Table(_) => tables += 1,
                _ => *ignored += 1,
            }
        }
    }
    (texts, tables)
}

fn collect_special(paragraph: &Paragraph, texts: &mut Vec<String>) {
    let text = paragraph_text(paragraph);
    let text = text.trim();
    if text.is_empty() || texts.iter().any(|seen| seen == text) {
        return;
    }
    texts.push(text.to_owned());
}

/// Read `<dc:title>` from `docProps/core.xml`.
///
/// The part is optional metadata: a missing or unreadable part simply means the
/// document has no title, matching the legacy `core_properties.title` fallback.
fn read_core_title(data: &[u8]) -> Option<String> {
    let mut package = Package::open(data).ok()?;
    let xml = package.read(CORE_PART)?;
    let mut reader = Reader::from_reader(&xml[..]);
    reader.config_mut().check_end_names = false;
    let mut buffer = Vec::new();
    let mut in_title = false;
    let mut title = String::new();
    loop {
        match reader.read_event_into(&mut buffer) {
            Ok(Event::Start(element)) if element.name().local_name().as_ref() == "title" => {
                in_title = true;
                title.clear();
            }
            Ok(Event::End(element)) if element.name().local_name().as_ref() == "title" => {
                in_title = false;
            }
            Ok(Event::Text(text)) if in_title => {
                push_text(&mut title, text.xml10_content());
            }
            Ok(Event::CData(text)) if in_title => {
                title.push_str(&text.xml10_content());
            }
            Ok(Event::GeneralRef(reference)) if in_title => {
                push_reference(&mut title, &reference.xml10_content());
            }
            Ok(Event::Eof) => break,
            Err(_) => return None,
            _ => {}
        }
        buffer.clear();
    }
    let cleaned = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() {
        return None;
    }
    Some(cleaned.chars().take(limits::MAX_TITLE_LENGTH).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ITEM: &str = "018f7e5c-8e6f-7b6c-b9f4-3fd6d8c19a11";

    #[test]
    fn parser_has_the_frozen_identity_and_capabilities() {
        let parser = DocxParser::try_new().expect("static parser");
        assert_eq!(parser.id(), "builtin.docx");
        assert_eq!(parser.version(), "1");
        assert_eq!(parser.capabilities().priority(), 30);
        let input = ParseInput::new(ITEM, Vec::new(), "application/octet-stream", "sample.DOCX")
            .expect("valid input");
        assert!(parser.capabilities().matches(&input));
    }

    #[test]
    fn missing_core_title_is_not_an_error() {
        assert!(read_core_title(b"not a zip").is_none());
    }
}
