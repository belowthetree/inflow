//! PPTX extraction, two ways: the `pptx` 0.1.0 crate and a hand-written
//! `zip` + `quick-xml` fallback.
//!
//! Both readers produce the same [`PptxReport`] shape so the tests can compare
//! them on identical inputs. The crate path reads text frames and speaker notes,
//! but a table graphic frame only carries `has_table: bool` — its cell text is
//! not exposed — which is why the report keeps `table_cells` (always empty on
//! the crate path) separate from `table_count`.

use std::collections::HashMap;

use pptx::{Presentation, Shape, ShapeTree};
use quick_xml::events::Event;
use quick_xml::Reader;

use crate::ooxml::{drawing_text, unescape_text, Package};
use crate::{ExtractError, Format};

/// Everything a PPTX reader recovered from one presentation.
#[derive(Debug, Default)]
pub struct PptxReport {
    /// Canonical searchable text with `# Slide N` markers.
    pub text: String,
    pub slide_count: usize,
    /// Title of each slide, when the reader can locate it.
    pub titles: Vec<String>,
    /// Table graphic frames seen.
    pub table_count: usize,
    /// Table cell texts in reading order; empty when the reader cannot see them.
    pub table_cells: Vec<String>,
    /// Speaker-note lines, all slides flattened.
    pub notes: Vec<String>,
    pub warnings: Vec<String>,
}

impl PptxReport {
    fn push_warning(&mut self, warning: impl Into<String>) {
        self.warnings.push(warning.into());
    }
}

/// Reads a presentation through the `pptx` crate (text frames + notes).
///
/// # Errors
///
/// Returns [`ExtractError::Container`] when the package cannot be opened and
/// [`ExtractError::Empty`] when no shape carried text.
pub fn extract_with_pptx_crate(bytes: &[u8]) -> Result<PptxReport, ExtractError> {
    let presentation = Presentation::from_bytes(bytes)
        .map_err(|err| ExtractError::container(Format::Pptx, err.to_string()))?;
    let slides = presentation.slides().map_err(|err| {
        ExtractError::malformed(Format::Pptx, "ppt/presentation.xml", err.to_string())
    })?;

    let mut report = PptxReport::default();
    let mut blocks: Vec<String> = Vec::new();

    for (index, slide) in slides.iter().enumerate() {
        report.slide_count += 1;
        let part = format!("slide {}", index + 1);
        let mut lines: Vec<String> = Vec::new();

        let xml = presentation
            .slide_xml(slide)
            .map_err(|err| ExtractError::malformed(Format::Pptx, part.clone(), err.to_string()))?;
        let tree = ShapeTree::from_slide_xml(xml)
            .map_err(|err| ExtractError::malformed(Format::Pptx, part.clone(), err.to_string()))?;

        for shape in &tree.shapes {
            if let Shape::AutoShape(auto) = shape {
                if let Some(text_frame) = auto.text_frame() {
                    for paragraph in text_frame.paragraphs() {
                        let text = paragraph.text();
                        let text = text.trim();
                        if !text.is_empty() {
                            lines.push(text.to_owned());
                        }
                    }
                }
            }
            if shape.has_table() {
                report.table_count += 1;
            }
        }

        let mut notes_lines: Vec<String> = Vec::new();
        if let Some(notes) = presentation.notes_slide_text(slide).map_err(|err| {
            ExtractError::malformed(Format::Pptx, format!("{part} notes"), err.to_string())
        })? {
            for line in notes.lines().map(str::trim).filter(|line| !line.is_empty()) {
                notes_lines.push(line.to_owned());
                report.notes.push(line.to_owned());
            }
        }

        report
            .titles
            .push(lines.first().cloned().unwrap_or_default());
        if !lines.is_empty() || !notes_lines.is_empty() {
            blocks.push(format!("# Slide {}", index + 1));
            blocks.extend(lines);
            if !notes_lines.is_empty() {
                blocks.push("Notes:".to_owned());
                blocks.extend(notes_lines);
            }
        }
    }

    if blocks.is_empty() {
        return Err(ExtractError::empty(
            Format::Pptx,
            "no text frame carried text",
        ));
    }

    report.text = blocks.join("\n");
    if report.table_count > 0 {
        report.push_warning(
            "pptx 0.1.0 reports a table graphic frame as a boolean; the cell text is not readable",
        );
    }
    report.push_warning(
        "titles come from the first text frame of each slide; placeholder types are not exposed",
    );
    Ok(report)
}

/// Reads a presentation with `zip` + `quick-xml`: every `<a:t>` run in slide
/// order, plus table cells (which the crate path cannot see).
///
/// # Errors
///
/// Returns [`ExtractError::Container`] when the package cannot be opened,
/// [`ExtractError::Malformed`] when a part is unreadable, and
/// [`ExtractError::Empty`] when nothing carries text.
pub fn extract_with_fallback(bytes: &[u8]) -> Result<PptxReport, ExtractError> {
    let mut package = Package::open(bytes)?;
    let slide_parts = slide_parts(&mut package)?;
    if slide_parts.is_empty() {
        return Err(ExtractError::malformed(
            Format::Pptx,
            "ppt/presentation.xml",
            "no slide part could be resolved",
        ));
    }

    let mut report = PptxReport {
        slide_count: slide_parts.len(),
        ..PptxReport::default()
    };
    let mut blocks: Vec<String> = Vec::new();

    for (index, part) in slide_parts.iter().enumerate() {
        let xml = package.read_part(part)?;
        let paragraphs = drawing_text(part, &xml, false)?;

        report.table_count += count_elements(&xml, "tbl");
        report.table_cells.extend(
            table_cell_texts(part, &xml)?
                .into_iter()
                .filter(|cell| !cell.is_empty()),
        );

        report
            .titles
            .push(paragraphs.first().cloned().unwrap_or_default());
        if paragraphs.is_empty() {
            continue;
        }
        blocks.push(format!("# Slide {}", index + 1));
        blocks.extend(paragraphs);

        if let Some(notes_part) = notes_part(&mut package, part) {
            if let Some(notes_xml) = package.try_read_part(&notes_part) {
                let notes = drawing_text(&notes_part, &notes_xml, true)?;
                if !notes.is_empty() {
                    blocks.push("Notes:".to_owned());
                    for line in &notes {
                        blocks.push(line.clone());
                        report.notes.push(line.clone());
                    }
                }
            }
        }
    }

    if blocks.is_empty() {
        return Err(ExtractError::empty(
            Format::Pptx,
            "no <a:t> run carried text",
        ));
    }

    report.text = blocks.join("\n");
    report.push_warning(
        "slide titles come from the first text run of each slide part, not from the title placeholder",
    );
    report.push_warning("charts, SmartArt and images are skipped; only <a:t> runs are read");
    Ok(report)
}

/// Slide part names in presentation order.
///
/// The order comes from `p:sldIdLst` in `ppt/presentation.xml` resolved
/// through `ppt/_rels/presentation.xml.rels`; when that fails the parts are
/// sorted by numeric suffix, which is the order PowerPoint writes anyway.
fn slide_parts(package: &mut Package) -> Result<Vec<String>, ExtractError> {
    let presentation = package.try_read_part("ppt/presentation.xml");
    let rels = package.try_read_part("ppt/_rels/presentation.xml.rels");

    if let (Some(presentation), Some(rels)) = (presentation, rels) {
        let targets = relationship_targets(&rels);
        let mut ordered = Vec::new();
        let mut reader = Reader::from_reader(&presentation[..]);
        reader.config_mut().check_end_names = false;
        let mut buffer = Vec::new();
        let mut in_list = false;
        loop {
            let event = reader.read_event_into(&mut buffer).map_err(|err| {
                ExtractError::malformed(Format::Pptx, "ppt/presentation.xml", err.to_string())
            })?;
            match &event {
                Event::Start(element) | Event::Empty(element) => {
                    if element.name().local_name().as_ref() == "sldIdLst" {
                        in_list = true;
                    } else if in_list && element.name().local_name().as_ref() == "sldId" {
                        for attribute in element.attributes().flatten() {
                            if attribute.key.local_name().as_ref() != "id" {
                                continue;
                            }
                            if let Some(target) = targets.get(attribute.value.as_ref()) {
                                ordered.push(normalise_part("ppt/", target));
                            }
                        }
                    }
                }
                Event::End(element) => {
                    if element.name().local_name().as_ref() == "sldIdLst" {
                        in_list = false;
                    }
                }
                Event::Eof => break,
                _ => {}
            }
            buffer.clear();
        }
        if !ordered.is_empty() {
            return Ok(ordered);
        }
    }

    let mut numeric: Vec<(u32, String)> = package
        .part_names()
        .into_iter()
        .filter_map(|name| {
            let rest = name.strip_prefix("ppt/slides/slide")?;
            let number = rest.strip_suffix(".xml")?.parse::<u32>().ok()?;
            Some((number, name))
        })
        .collect();
    numeric.sort_by_key(|(number, _)| *number);
    Ok(numeric.into_iter().map(|(_, name)| name).collect())
}

/// Resolves the notes part belonging to one slide part, if any.
fn notes_part(package: &mut Package, slide_part: &str) -> Option<String> {
    let (directory, file) = slide_part.rsplit_once('/')?;
    let rels = package.try_read_part(&format!("{directory}/_rels/{file}.rels"))?;
    relationship_targets(&rels)
        .values()
        .find(|target| target.contains("notesSlide"))
        .map(|target| normalise_part(&format!("{directory}/"), target))
}

fn relationship_targets(xml: &[u8]) -> HashMap<String, String> {
    let mut targets = HashMap::new();
    let mut reader = Reader::from_reader(xml);
    reader.config_mut().check_end_names = false;
    let mut buffer = Vec::new();
    while let Ok(event) = reader.read_event_into(&mut buffer) {
        match &event {
            Event::Start(element) | Event::Empty(element) => {
                if element.name().local_name().as_ref() == "Relationship" {
                    let mut id = None;
                    let mut target = None;
                    for attribute in element.attributes().flatten() {
                        let value = attribute.value.as_ref();
                        match attribute.key.local_name().as_ref() {
                            "Id" => id = Some(value.to_owned()),
                            "Target" => target = Some(value.to_owned()),
                            _ => {}
                        }
                    }
                    if let (Some(id), Some(target)) = (id, target) {
                        targets.insert(id, target);
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buffer.clear();
    }
    targets
}

/// Turns a relationship target into an absolute part name.
fn normalise_part(base: &str, target: &str) -> String {
    let target = target.trim_start_matches('/');
    if target.starts_with("ppt/") {
        return target.to_owned();
    }
    let mut segments: Vec<&str> = base.trim_end_matches('/').split('/').collect();
    for segment in target.split('/') {
        match segment {
            "." => {}
            ".." => {
                segments.pop();
            }
            other => segments.push(other),
        }
    }
    segments.join("/")
}

/// Cell texts of every `a:tbl` in one slide part, row-major.
fn table_cell_texts(part: &str, xml: &[u8]) -> Result<Vec<String>, ExtractError> {
    let mut reader = Reader::from_reader(xml);
    reader.config_mut().check_end_names = false;
    let mut buffer = Vec::new();
    let mut cells: Vec<String> = Vec::new();
    let mut cell = String::new();
    let mut in_table = 0usize;
    let mut in_text = false;
    loop {
        let event = reader.read_event_into(&mut buffer).map_err(|err| {
            ExtractError::malformed(Format::Pptx, part.to_owned(), err.to_string())
        })?;
        match &event {
            Event::Start(element) => match element.name().local_name().as_ref() {
                "tbl" => in_table += 1,
                "tc" if in_table > 0 => cell.clear(),
                "t" if in_table > 0 => in_text = true,
                _ => {}
            },
            Event::End(element) => match element.name().local_name().as_ref() {
                "t" => in_text = false,
                "tc" if in_table > 0 => {
                    cells.push(cell.trim().to_owned());
                    cell.clear();
                }
                "tbl" => in_table = in_table.saturating_sub(1),
                _ => {}
            },
            Event::Text(text) if in_text => {
                let raw = text.xml10_content();
                cell.push_str(&unescape_text(&raw));
            }
            Event::Eof => break,
            _ => {}
        }
        buffer.clear();
    }
    Ok(cells)
}

fn count_elements(xml: &[u8], local_name: &str) -> usize {
    let mut reader = Reader::from_reader(xml);
    reader.config_mut().check_end_names = false;
    let mut buffer = Vec::new();
    let mut count = 0;
    while let Ok(event) = reader.read_event_into(&mut buffer) {
        match &event {
            Event::Start(element) | Event::Empty(element) => {
                if element.name().local_name().as_ref() == local_name {
                    count += 1;
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buffer.clear();
    }
    count
}
