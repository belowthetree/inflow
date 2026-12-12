//! PPTX parsing with `zip` + `quick-xml`.
//!
//! The `pptx` crate only exposes `has_table: bool` for a table graphic frame,
//! so it cannot read the cell text the legacy `python-pptx` parser reads. This
//! parser therefore reads the OOXML package directly:
//!
//! * slide parts are ordered by `p:sldIdLst` in `ppt/presentation.xml`, never by
//!   file name;
//! * text frames, table rows and speaker notes are extracted in document order;
//! * `a:fld` fields (the slide-number placeholder) are skipped in notes;
//! * images and chart references are counted and reported as warnings, because
//!   OCR and chart-data extraction belong to other adapters.
//!
//! Macros are never executed, external relationships are never followed and the
//! canonical text is clamped with an explicit warning.

use std::collections::HashMap;

use inflow_domain::limits;
use inflow_domain::models::JsonMap;
use inflow_domain::{ErrorCode, IwError, Result};
use quick_xml::events::Event;
use quick_xml::Reader;
use serde_json::Value;

use crate::archive::{ensure_zip_budget, push_reference, push_text, Package};
use crate::contracts::{ParseInput, ParsedDocument, Parser, ParserCapabilities};
use crate::text::{clamp_text, split_lines};

/// Stable parser id of the PPTX plugin.
pub const PPTX_PARSER_ID: &str = "builtin.pptx";
/// Stable parser version of the PPTX plugin.
pub const PPTX_PARSER_VERSION: &str = "1";

const PPTX_MIME_TYPES: [&str; 2] = [
    "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    "application/vnd.ms-powerpoint.presentation.macroenabled.12",
];
const PPTX_EXTENSIONS: [&str; 2] = [".pptx", ".pptm"];
const PPTX_PRIORITY: i32 = 30;
const PRESENTATION_PART: &str = "ppt/presentation.xml";
const PRESENTATION_RELS_PART: &str = "ppt/_rels/presentation.xml.rels";

/// Presentation parser (`builtin.pptx`).
#[derive(Debug, Clone)]
pub struct PptxParser {
    capabilities: ParserCapabilities,
}

impl PptxParser {
    /// Build the parser with its frozen id, version and capabilities.
    ///
    /// # Errors
    ///
    /// `validation_error` only if a compiled-in capability rule is malformed.
    pub fn try_new() -> Result<Self> {
        Ok(Self {
            capabilities: ParserCapabilities::new(PPTX_PRIORITY)
                .with_mime_types(PPTX_MIME_TYPES)?
                .with_extensions(PPTX_EXTENSIONS)?,
        })
    }
}

impl Parser for PptxParser {
    fn id(&self) -> &str {
        PPTX_PARSER_ID
    }

    fn version(&self) -> &str {
        PPTX_PARSER_VERSION
    }

    fn capabilities(&self) -> &ParserCapabilities {
        &self.capabilities
    }

    fn parse(&self, input: &ParseInput) -> Result<ParsedDocument> {
        // The unified ZIP budget runs before the package is inspected.
        ensure_zip_budget(input.data())?;

        let mut package = Package::open(input.data())
            .map_err(|_| invalid_pptx("the presentation package could not be reopened"))?;
        let presentation = package
            .read(PRESENTATION_PART)
            .ok_or_else(|| invalid_pptx("ppt/presentation.xml is missing"))?;
        let slide_ids = slide_id_list(&presentation)?;
        let total_slides = slide_ids.len();
        if total_slides == 0 {
            return Err(no_text("presentation contains no slides"));
        }
        let slide_parts = resolve_slide_parts(&mut package, &slide_ids)?;
        let slides_to_read = total_slides.min(limits::MAX_SLIDES);

        let mut parts: Vec<String> = Vec::new();
        let mut titles: Vec<String> = Vec::new();
        let mut table_count = 0_usize;
        let mut image_count = 0_usize;
        let mut chart_count = 0_usize;
        let mut truncated_tables = 0_usize;
        let mut smart_art_count = 0_usize;
        let mut warnings: Vec<String> = Vec::new();

        for (index, part) in slide_parts.iter().take(slides_to_read).enumerate() {
            let xml = package
                .read(part)
                .ok_or_else(|| invalid_pptx("a slide part is missing"))?;
            let scan = scan_slide(&xml)?;
            let title = slide_title(&xml)?;
            let mut lines = scan.lines;
            if let Some(title) = title {
                titles.push(title);
            }
            let notes = read_notes(&mut package, part, &mut warnings);
            if !notes.is_empty() {
                lines.push("Notes:".to_owned());
                lines.extend(notes);
            }
            if !lines.is_empty() {
                parts.push(format!("# Slide {}", index + 1));
                parts.extend(lines);
            }
            table_count += scan.table_count;
            image_count += scan.image_count;
            chart_count += scan.chart_count;
            smart_art_count += scan.smart_art_count;
            truncated_tables += scan.truncated_tables;
        }

        if parts.is_empty() {
            return Err(no_text("presentation contains no readable text"));
        }

        if total_slides > limits::MAX_SLIDES {
            warnings.push(format!(
                "only the first {} of {total_slides} slides were read",
                limits::MAX_SLIDES
            ));
        }
        if truncated_tables > 0 {
            warnings.push(format!(
                "{truncated_tables} table(s) were truncated at {} rows",
                limits::MAX_TABLE_ROWS
            ));
        }
        if image_count > 0 {
            warnings.push(format!(
                "{image_count} image(s) were not OCR'd in this milestone"
            ));
        }
        if chart_count > 0 {
            warnings.push(format!(
                "{chart_count} chart(s) were not converted to data text"
            ));
        }
        if smart_art_count > 0 {
            warnings.push(format!(
                "{smart_art_count} SmartArt graphic(s) were skipped; only DrawingML text is read"
            ));
        }

        let canonical = parts.join("\n");
        let (canonical, warnings) = clamp_text(&canonical, warnings);

        let mut metadata = JsonMap::new();
        metadata.insert("size_bytes".to_owned(), Value::from(input.size_bytes()));
        metadata.insert("slide_count".to_owned(), Value::from(total_slides));
        metadata.insert("slides_read".to_owned(), Value::from(slides_to_read));
        metadata.insert(
            "titles".to_owned(),
            Value::from(titles.iter().take(20).cloned().collect::<Vec<_>>()),
        );
        metadata.insert("table_count".to_owned(), Value::from(table_count));
        metadata.insert("image_count".to_owned(), Value::from(image_count));
        metadata.insert("chart_count".to_owned(), Value::from(chart_count));

        Ok(
            ParsedDocument::new(canonical, PPTX_PARSER_ID, PPTX_PARSER_VERSION)?
                .with_title(titles.first().map(String::as_str))
                .with_metadata(metadata)
                .with_warnings(warnings)
                .with_source_locator(input.source_locator()),
        )
    }
}

fn no_text(message: &str) -> IwError {
    IwError::new(ErrorCode::PptxNoText, message)
}

fn invalid_pptx(reason: &str) -> IwError {
    IwError::new(ErrorCode::InvalidPptx, "PPTX cannot be parsed").with_detail("reason", reason)
}

/// Everything one slide part contributed to the document.
#[derive(Debug, Default)]
struct SlideScan {
    lines: Vec<String>,
    table_count: usize,
    truncated_tables: usize,
    image_count: usize,
    chart_count: usize,
    smart_art_count: usize,
}

/// The relationship ids inside `p:sldIdLst`, in presentation order.
fn slide_id_list(xml: &[u8]) -> Result<Vec<String>> {
    let mut reader = Reader::from_reader(xml);
    reader.config_mut().check_end_names = false;
    let mut buffer = Vec::new();
    let mut in_list = false;
    let mut ids = Vec::new();
    loop {
        match reader.read_event_into(&mut buffer) {
            Ok(Event::Start(element)) => match element.name().local_name().as_ref() {
                "sldIdLst" => in_list = true,
                "sldId" if in_list => {
                    if let Some(id) = slide_relationship_id(&element) {
                        ids.push(id);
                    }
                }
                _ => {}
            },
            Ok(Event::Empty(element)) => {
                if element.name().local_name().as_ref() == "sldId" && in_list {
                    if let Some(id) = slide_relationship_id(&element) {
                        ids.push(id);
                    }
                }
            }
            Ok(Event::End(element)) => {
                if element.name().local_name().as_ref() == "sldIdLst" {
                    in_list = false;
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(_) => {
                return Err(invalid_pptx(
                    "ppt/presentation.xml could not be parsed as XML",
                ))
            }
        }
        buffer.clear();
    }
    Ok(ids)
}

/// `p:sldId` carries both the numeric `id` and the namespaced `r:id`.
fn slide_relationship_id(element: &quick_xml::events::BytesStart<'_>) -> Option<String> {
    let mut prefixed = None;
    let mut any = None;
    for attribute in element.attributes().flatten() {
        if attribute.key.local_name().as_ref() != "id" {
            continue;
        }
        let value = attribute.value.as_ref().to_owned();
        if attribute.key.prefix().is_some() {
            prefixed = Some(value.clone());
        }
        any = Some(value);
    }
    prefixed.or(any)
}

fn resolve_slide_parts(package: &mut Package<'_>, ids: &[String]) -> Result<Vec<String>> {
    let rels = package
        .read(PRESENTATION_RELS_PART)
        .ok_or_else(|| invalid_pptx("ppt/_rels/presentation.xml.rels is missing"))?;
    let targets = relationship_targets(&rels)?;
    let mut parts = Vec::with_capacity(ids.len());
    for id in ids {
        let target = targets
            .get(id)
            .ok_or_else(|| invalid_pptx("a slide relationship target is missing"))?;
        parts.push(normalize_part("ppt/", target));
    }
    Ok(parts)
}

fn relationship_targets(xml: &[u8]) -> Result<HashMap<String, String>> {
    let mut reader = Reader::from_reader(xml);
    reader.config_mut().check_end_names = false;
    let mut buffer = Vec::new();
    let mut targets = HashMap::new();
    loop {
        match reader.read_event_into(&mut buffer) {
            Ok(Event::Start(element)) | Ok(Event::Empty(element)) => {
                if element.name().local_name().as_ref() == "Relationship" {
                    let mut id = None;
                    let mut target = None;
                    for attribute in element.attributes().flatten() {
                        let value = attribute.value.as_ref().to_owned();
                        match attribute.key.local_name().as_ref() {
                            "Id" => id = Some(value),
                            "Target" => target = Some(value),
                            _ => {}
                        }
                    }
                    if let (Some(id), Some(target)) = (id, target) {
                        targets.insert(id, target);
                    }
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(_) => {
                return Err(invalid_pptx(
                    "a relationship part could not be parsed as XML",
                ))
            }
        }
        buffer.clear();
    }
    Ok(targets)
}

/// Turn a relationship target into an absolute part name under `base`.
fn normalize_part(base: &str, target: &str) -> String {
    let target = target.trim_start_matches('/');
    if target.starts_with("ppt/") {
        return target.to_owned();
    }
    let mut segments: Vec<&str> = base.trim_end_matches('/').split('/').collect();
    for segment in target.split('/') {
        match segment {
            "." | "" => {}
            ".." => {
                segments.pop();
            }
            other => segments.push(other),
        }
    }
    segments.join("/")
}

fn read_notes(
    package: &mut Package<'_>,
    slide_part: &str,
    warnings: &mut Vec<String>,
) -> Vec<String> {
    let Some(notes_part) = notes_part(package, slide_part, warnings) else {
        return Vec::new();
    };
    let Some(xml) = package.read(&notes_part) else {
        warnings.push("a notes part could not be read".to_owned());
        return Vec::new();
    };
    match notes_text(&xml) {
        Ok(lines) => lines,
        Err(_) => {
            warnings.push("a notes part could not be parsed".to_owned());
            Vec::new()
        }
    }
}

fn notes_part(
    package: &mut Package<'_>,
    slide_part: &str,
    warnings: &mut Vec<String>,
) -> Option<String> {
    let (directory, file) = slide_part.rsplit_once('/')?;
    let rels_part = format!("{directory}/_rels/{file}.rels");
    let rels = package.read(&rels_part)?;
    let target = match notes_relationship_target(&rels) {
        Ok(target) => target,
        Err(_) => {
            warnings.push("a slide relationship part could not be parsed".to_owned());
            return None;
        }
    };
    target.map(|target| normalize_part(&format!("{directory}/"), &target))
}

/// Find the first relationship whose Type is the `notesSlide` relationship.
///
/// The target name is not used as the discriminator: a producer is free to put
/// the notes part anywhere in the package.
fn notes_relationship_target(xml: &[u8]) -> Result<Option<String>> {
    let mut reader = Reader::from_reader(xml);
    reader.config_mut().check_end_names = false;
    let mut buffer = Vec::new();
    let mut found = None;
    loop {
        match reader.read_event_into(&mut buffer) {
            Ok(Event::Start(element)) | Ok(Event::Empty(element)) => {
                if element.name().local_name().as_ref() != "Relationship" {
                    buffer.clear();
                    continue;
                }
                let mut target = None;
                let mut is_notes = false;
                for attribute in element.attributes().flatten() {
                    let value = attribute.value.as_ref();
                    match attribute.key.local_name().as_ref() {
                        "Type" => is_notes = value.contains("notesSlide"),
                        "Target" => target = Some(value.to_owned()),
                        _ => {}
                    }
                }
                if is_notes {
                    if let Some(target) = target {
                        found = Some(target);
                        break;
                    }
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(_) => {
                return Err(invalid_pptx(
                    "a notes relationship part could not be parsed as XML",
                ))
            }
        }
        buffer.clear();
    }
    Ok(found)
}

/// Read one slide part: text frames, table rows, image/chart counts.
fn scan_slide(xml: &[u8]) -> Result<SlideScan> {
    let mut reader = Reader::from_reader(xml);
    reader.config_mut().check_end_names = false;
    let mut buffer = Vec::new();
    let mut scan = SlideScan::default();
    let mut current = String::new();
    let mut in_text = false;
    let mut field_depth = 0_usize;

    loop {
        match reader.read_event_into(&mut buffer) {
            Ok(Event::Start(element)) => {
                if element.name().local_name().as_ref() == "tbl" {
                    buffer.clear();
                    let table = read_table(&mut reader, &mut buffer)?;
                    scan.table_count += 1;
                    if table.truncated {
                        scan.truncated_tables += 1;
                    }
                    scan.lines.extend(table.lines);
                    buffer.clear();
                    continue;
                }
                match element.name().local_name().as_ref() {
                    "t" => in_text = true,
                    "fld" => field_depth += 1,
                    "pic" => scan.image_count += 1,
                    "chart" => scan.chart_count += 1,
                    "relIds" => scan.smart_art_count += 1,
                    "br" if field_depth == 0 => current.push('\n'),
                    "tab" if field_depth == 0 => current.push('\t'),
                    _ => {}
                }
            }
            Ok(Event::Empty(element)) => match element.name().local_name().as_ref() {
                "pic" => scan.image_count += 1,
                "chart" => scan.chart_count += 1,
                "relIds" => scan.smart_art_count += 1,
                "tbl" => scan.table_count += 1,
                "br" if field_depth == 0 => current.push('\n'),
                "tab" if field_depth == 0 => current.push('\t'),
                _ => {}
            },
            Ok(Event::End(element)) => match element.name().local_name().as_ref() {
                "t" => in_text = false,
                "fld" => field_depth = field_depth.saturating_sub(1),
                "p" => push_paragraph_lines(&mut scan.lines, &mut current),
                _ => {}
            },
            Ok(Event::Text(text)) if in_text && field_depth == 0 => {
                push_text(&mut current, text.xml10_content());
            }
            Ok(Event::CData(text)) if in_text && field_depth == 0 => {
                current.push_str(&text.xml10_content());
            }
            Ok(Event::GeneralRef(reference)) if in_text && field_depth == 0 => {
                push_reference(&mut current, &reference.xml10_content());
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(_) => return Err(invalid_pptx("a slide part could not be parsed as XML")),
        }
        buffer.clear();
    }
    push_paragraph_lines(&mut scan.lines, &mut current);
    Ok(scan)
}

/// Split a paragraph accumulator on Python line boundaries and keep non-empty lines.
fn push_paragraph_lines(lines: &mut Vec<String>, current: &mut String) {
    for line in split_lines(current) {
        let line = line.trim();
        if !line.is_empty() {
            lines.push(line.to_owned());
        }
    }
    current.clear();
}

/// One shape while looking for the title placeholder.
#[derive(Debug, Default)]
struct ShapeState {
    is_title: bool,
    in_tx_body: bool,
    in_text: bool,
    field_depth: usize,
    text: String,
}

/// Text of the first `p:ph type="title"` / `type="ctrTitle"` shape.
///
/// Python's `slide.shapes.title` finds the title placeholder by its placeholder
/// type, not by shape order. A body shape may precede the title in the XML and
/// must not become the title; when no title placeholder exists the result is
/// `None` instead of the first line of the slide.
fn slide_title(xml: &[u8]) -> Result<Option<String>> {
    let mut reader = Reader::from_reader(xml);
    reader.config_mut().check_end_names = false;
    let mut buffer = Vec::new();
    let mut shapes: Vec<ShapeState> = Vec::new();
    let mut title_seen = false;
    let mut title = None;
    loop {
        match reader.read_event_into(&mut buffer) {
            Ok(Event::Start(element)) => {
                let local = element.name().local_name();
                match local.as_ref() {
                    "sp" => shapes.push(ShapeState::default()),
                    "ph" => {
                        if let Some(shape) = shapes.last_mut() {
                            if is_title_placeholder(&element) {
                                shape.is_title = true;
                            }
                        }
                    }
                    "txBody" => {
                        if let Some(shape) = shapes.last_mut() {
                            shape.in_tx_body = true;
                        }
                    }
                    "p" => {
                        if let Some(shape) = shapes.last_mut() {
                            if shape.is_title && shape.in_tx_body && shape.field_depth == 0 {
                                shape.text.push('\n');
                            }
                        }
                    }
                    "t" => {
                        if let Some(shape) = shapes.last_mut() {
                            if shape.is_title && shape.in_tx_body {
                                shape.in_text = true;
                            }
                        }
                    }
                    "fld" => {
                        if let Some(shape) = shapes.last_mut() {
                            shape.field_depth += 1;
                        }
                    }
                    "br" => {
                        if let Some(shape) = shapes.last_mut() {
                            if shape.is_title && shape.in_tx_body && shape.field_depth == 0 {
                                shape.text.push('\n');
                            }
                        }
                    }
                    "tab" => {
                        if let Some(shape) = shapes.last_mut() {
                            if shape.is_title && shape.in_tx_body && shape.field_depth == 0 {
                                shape.text.push('\t');
                            }
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(element)) => match element.name().local_name().as_ref() {
                "ph" => {
                    if let Some(shape) = shapes.last_mut() {
                        if is_title_placeholder(&element) {
                            shape.is_title = true;
                        }
                    }
                }
                "br" => {
                    if let Some(shape) = shapes.last_mut() {
                        if shape.is_title && shape.in_tx_body && shape.field_depth == 0 {
                            shape.text.push('\n');
                        }
                    }
                }
                "tab" => {
                    if let Some(shape) = shapes.last_mut() {
                        if shape.is_title && shape.in_tx_body && shape.field_depth == 0 {
                            shape.text.push('\t');
                        }
                    }
                }
                _ => {}
            },
            Ok(Event::End(element)) => {
                let local = element.name().local_name();
                match local.as_ref() {
                    "t" => {
                        if let Some(shape) = shapes.last_mut() {
                            shape.in_text = false;
                        }
                    }
                    "fld" => {
                        if let Some(shape) = shapes.last_mut() {
                            shape.field_depth = shape.field_depth.saturating_sub(1);
                        }
                    }
                    "txBody" => {
                        if let Some(shape) = shapes.last_mut() {
                            shape.in_tx_body = false;
                        }
                    }
                    "sp" => {
                        if let Some(shape) = shapes.pop() {
                            if shape.is_title && !title_seen {
                                title_seen = true;
                                title = normalize_title(&shape.text);
                            }
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Text(text)) => {
                if let Some(shape) = shapes.last_mut() {
                    if shape.is_title && shape.in_tx_body && shape.in_text && shape.field_depth == 0
                    {
                        push_text(&mut shape.text, text.xml10_content());
                    }
                }
            }
            Ok(Event::CData(text)) => {
                if let Some(shape) = shapes.last_mut() {
                    if shape.is_title && shape.in_tx_body && shape.in_text && shape.field_depth == 0
                    {
                        shape.text.push_str(&text.xml10_content());
                    }
                }
            }
            Ok(Event::GeneralRef(reference)) => {
                if let Some(shape) = shapes.last_mut() {
                    if shape.is_title && shape.in_tx_body && shape.in_text && shape.field_depth == 0
                    {
                        push_reference(&mut shape.text, &reference.xml10_content());
                    }
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(_) => return Err(invalid_pptx("a slide part could not be parsed as XML")),
        }
        buffer.clear();
    }
    Ok(title)
}

fn is_title_placeholder(element: &quick_xml::events::BytesStart<'_>) -> bool {
    element.attributes().flatten().any(|attribute| {
        attribute.key.local_name().as_ref() == "type"
            && matches!(attribute.value.as_ref(), "title" | "ctrTitle")
    })
}

/// Python `_slide_title`: collapse every whitespace run and cap at 500 chars.
fn normalize_title(text: &str) -> Option<String> {
    let cleaned = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() {
        return None;
    }
    Some(cleaned.chars().take(limits::MAX_TITLE_LENGTH).collect())
}

/// One table's rendered rows and whether the row cap clipped it.
#[derive(Debug, Default)]
struct TableData {
    lines: Vec<String>,
    truncated: bool,
}

/// Consume a table after its `<a:tbl>` start tag.
fn read_table(reader: &mut Reader<&[u8]>, buffer: &mut Vec<u8>) -> Result<TableData> {
    let mut depth = 1_usize;
    let mut row_count = 0_usize;
    let mut data = TableData::default();
    let mut current_row: Vec<String> = Vec::new();
    let mut current_cell = String::new();
    let mut cell_paragraph = String::new();
    let mut in_cell = false;
    let mut in_text = false;
    let mut field_depth = 0_usize;
    let mut row_skipped = false;

    loop {
        match reader.read_event_into(buffer) {
            Ok(Event::Start(element)) => match element.name().local_name().as_ref() {
                "tbl" => depth += 1,
                "tr" => {
                    current_row.clear();
                    row_skipped = row_count >= limits::MAX_TABLE_ROWS;
                    if row_skipped {
                        data.truncated = true;
                    } else {
                        row_count += 1;
                    }
                }
                "tc" => {
                    current_cell.clear();
                    cell_paragraph.clear();
                    in_cell = true;
                }
                "t" => in_text = true,
                "fld" => field_depth += 1,
                "br" if in_cell && field_depth == 0 => cell_paragraph.push('\n'),
                "tab" if in_cell && field_depth == 0 => cell_paragraph.push('\t'),
                _ => {}
            },
            Ok(Event::Empty(element)) => match element.name().local_name().as_ref() {
                "tr" => {
                    if row_count >= limits::MAX_TABLE_ROWS {
                        data.truncated = true;
                    } else {
                        row_count += 1;
                    }
                }
                "tc" => {
                    if !row_skipped {
                        current_row.push(String::new());
                    }
                }
                "br" if in_cell && field_depth == 0 => cell_paragraph.push('\n'),
                "tab" if in_cell && field_depth == 0 => cell_paragraph.push('\t'),
                _ => {}
            },
            Ok(Event::End(element)) => match element.name().local_name().as_ref() {
                "tbl" => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        flush_row(&mut data.lines, &mut current_row, row_skipped);
                        break;
                    }
                }
                "tr" => flush_row(&mut data.lines, &mut current_row, row_skipped),
                "tc" => {
                    if !row_skipped {
                        let cell = current_cell
                            .split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" ");
                        current_row.push(cell);
                    }
                    current_cell.clear();
                    cell_paragraph.clear();
                    in_cell = false;
                }
                "t" => in_text = false,
                "fld" => field_depth = field_depth.saturating_sub(1),
                "p" if in_cell && !row_skipped => {
                    let part = cell_paragraph.trim();
                    if !part.is_empty() {
                        if !current_cell.is_empty() {
                            current_cell.push(' ');
                        }
                        current_cell.push_str(part);
                    }
                    cell_paragraph.clear();
                }
                _ => {}
            },
            Ok(Event::Text(text)) if in_text && field_depth == 0 && in_cell && !row_skipped => {
                push_text(&mut cell_paragraph, text.xml10_content());
            }
            Ok(Event::CData(text)) if in_text && field_depth == 0 && in_cell && !row_skipped => {
                cell_paragraph.push_str(&text.xml10_content());
            }
            Ok(Event::GeneralRef(reference))
                if in_text && field_depth == 0 && in_cell && !row_skipped =>
            {
                push_reference(&mut cell_paragraph, &reference.xml10_content());
            }
            Ok(Event::Eof) => return Err(invalid_pptx("a table ended unexpectedly")),
            Ok(_) => {}
            Err(_) => return Err(invalid_pptx("a table could not be parsed as XML")),
        }
        buffer.clear();
    }
    Ok(data)
}

fn flush_row(lines: &mut Vec<String>, row: &mut Vec<String>, skipped: bool) {
    if !skipped {
        let line = row
            .iter()
            .map(|cell| cell.trim())
            .filter(|cell| !cell.is_empty())
            .collect::<Vec<_>>()
            .join(" | ");
        if !line.is_empty() {
            lines.push(line);
        }
    }
    row.clear();
}

/// Speaker-note lines, skipping the `a:fld` slide-number field.
fn notes_text(xml: &[u8]) -> Result<Vec<String>> {
    let mut reader = Reader::from_reader(xml);
    reader.config_mut().check_end_names = false;
    let mut buffer = Vec::new();
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut in_text = false;
    let mut field_depth = 0_usize;
    loop {
        match reader.read_event_into(&mut buffer) {
            Ok(Event::Start(element)) => match element.name().local_name().as_ref() {
                "t" => in_text = true,
                "fld" => field_depth += 1,
                "br" if field_depth == 0 => current.push('\n'),
                "tab" if field_depth == 0 => current.push('\t'),
                _ => {}
            },
            Ok(Event::Empty(element)) => match element.name().local_name().as_ref() {
                "br" if field_depth == 0 => current.push('\n'),
                "tab" if field_depth == 0 => current.push('\t'),
                _ => {}
            },
            Ok(Event::End(element)) => match element.name().local_name().as_ref() {
                "t" => in_text = false,
                "fld" => field_depth = field_depth.saturating_sub(1),
                "p" => push_paragraph_lines(&mut lines, &mut current),
                _ => {}
            },
            Ok(Event::Text(text)) if in_text && field_depth == 0 => {
                push_text(&mut current, text.xml10_content());
            }
            Ok(Event::CData(text)) if in_text && field_depth == 0 => {
                current.push_str(&text.xml10_content());
            }
            Ok(Event::GeneralRef(reference)) if in_text && field_depth == 0 => {
                push_reference(&mut current, &reference.xml10_content());
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(_) => return Err(invalid_pptx("a notes part could not be parsed as XML")),
        }
        buffer.clear();
    }
    push_paragraph_lines(&mut lines, &mut current);
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ITEM: &str = "018f7e5c-8e6f-7b6c-b9f4-3fd6d8c19a11";

    #[test]
    fn parser_has_the_frozen_identity_and_capabilities() {
        let parser = PptxParser::try_new().expect("static parser");
        assert_eq!(parser.id(), "builtin.pptx");
        assert_eq!(parser.version(), "1");
        assert_eq!(parser.capabilities().priority(), 30);
        let input = ParseInput::new(ITEM, Vec::new(), "application/octet-stream", "slides.PPTM")
            .expect("valid input");
        assert!(parser.capabilities().matches(&input));
    }

    #[test]
    fn part_targets_are_normalised_against_their_base() {
        assert_eq!(
            normalize_part("ppt/", "slides/slide1.xml"),
            "ppt/slides/slide1.xml"
        );
        assert_eq!(
            normalize_part("ppt/slides/", "../notesSlides/notesSlide1.xml"),
            "ppt/notesSlides/notesSlide1.xml"
        );
        assert_eq!(
            normalize_part("ppt/", "/ppt/slides/slide2.xml"),
            "ppt/slides/slide2.xml"
        );
    }

    #[test]
    fn notes_fields_are_skipped_but_plain_and_cdata_text_is_kept() {
        let xml = br#"<p:notes xmlns:a="a" xmlns:p="p"><a:p><a:r><a:t>keep</a:t></a:r><a:fld><a:t>999</a:t></a:fld></a:p><a:p><a:t><![CDATA[<cdata & raw>]]></a:t></a:p></p:notes>"#;
        let lines = notes_text(xml).expect("well-formed notes");
        assert_eq!(lines, vec!["keep", "<cdata & raw>"]);
    }

    #[test]
    fn notes_relationship_is_selected_by_type_not_by_target_name() {
        let xml = br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide" Target="../notes/notes1.xml"/></Relationships>"#;
        assert_eq!(
            notes_relationship_target(xml).expect("well-formed relationships"),
            Some("../notes/notes1.xml".to_owned())
        );
    }

    #[test]
    fn scan_reports_smartart_without_silently_inventing_text() {
        let xml = br#"<p:sld xmlns:p="p" xmlns:a="a" xmlns:dgm="d"><p:cSld><p:spTree><p:graphicFrame><a:graphic><a:graphicData><dgm:relIds/></a:graphicData></a:graphic></p:graphicFrame></p:spTree></p:cSld></p:sld>"#;
        let scan = scan_slide(xml).expect("well-formed slide");
        assert_eq!(scan.smart_art_count, 1);
        assert!(scan.lines.is_empty());
    }

    #[test]
    fn title_is_taken_from_the_placeholder_even_when_body_precedes_it() {
        let xml = r#"<p:sld xmlns:p="p" xmlns:a="a"><p:cSld><p:spTree><p:sp><p:nvSpPr><p:nvPr><p:ph idx="1"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>正文段落一</a:t></a:r></a:p></p:txBody></p:sp><p:sp><p:nvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>真实标题</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#;
        assert_eq!(
            slide_title(xml.as_bytes())
                .expect("well-formed slide")
                .as_deref(),
            Some("真实标题")
        );
        // Body extraction keeps the XML order; only the title selection is
        // independent of it.
        assert_eq!(
            scan_slide(xml.as_bytes()).expect("well-formed slide").lines,
            vec!["正文段落一", "真实标题"]
        );
    }

    #[test]
    fn missing_title_placeholder_is_not_replaced_by_the_first_line() {
        let xml = r#"<p:sld xmlns:p="p" xmlns:a="a"><p:cSld><p:spTree><p:sp><p:nvSpPr><p:nvPr/></p:nvSpPr><p:txBody><a:p><a:r><a:t>正文</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#;
        assert_eq!(
            slide_title(xml.as_bytes()).expect("well-formed slide"),
            None
        );
    }

    #[test]
    fn title_whitespace_is_collapsed_and_capped_at_five_hundred_chars() {
        let xml = r#"<p:sld xmlns:p="p" xmlns:a="a"><p:cSld><p:spTree><p:sp><p:nvSpPr><p:nvPr><p:ph type="ctrTitle"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>  真实   标题  </a:t></a:r></a:p><a:p><a:r><a:t>第二行</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#;
        assert_eq!(
            slide_title(xml.as_bytes())
                .expect("well-formed slide")
                .as_deref(),
            Some("真实 标题 第二行")
        );

        let long = "字".repeat(520);
        let xml = format!(
            r#"<p:sld xmlns:p="p" xmlns:a="a"><p:cSld><p:spTree><p:sp><p:nvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>{long}</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#
        );
        let title = slide_title(xml.as_bytes())
            .expect("well-formed slide")
            .expect("title");
        assert_eq!(title.chars().count(), 500);
    }
}
