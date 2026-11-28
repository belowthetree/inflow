//! DOCX extraction on top of `docx-rs` 0.4.22.
//!
//! The crate is advertised as a *writer*; `read_docx_with_options` is its
//! reader entry point. This module walks the parsed tree (body paragraphs,
//! tables, header/footer parts) and reports every construct it could and
//! could not read.

use docx_rs::{
    read_docx_with_options, DocumentChild, Docx, FooterChild, HeaderChild, Hyperlink,
    HyperlinkData, Paragraph, ParagraphChild, ReadDocxOptions, Run, RunChild, TableCellContent,
    TableChild, TableRowChild,
};

use crate::{ExtractError, Format, HyperlinkRef, TableGrid};

/// Everything the DOCX reader recovered from one package.
#[derive(Debug, Default)]
pub struct DocxReport {
    /// Canonical searchable text: body in document order, then header/footer.
    pub text: String,
    /// Body paragraphs that carried text (the image-only paragraph is excluded).
    pub paragraph_count: usize,
    /// Body paragraphs seen, including empty ones such as picture paragraphs.
    pub body_paragraph_count: usize,
    /// Non-empty body paragraph texts, in document order.
    pub paragraphs: Vec<String>,
    /// Paragraph style id per entry of [`DocxReport::paragraphs`]
    /// (`Heading1`, `ListBullet`, ...; empty when the paragraph has no style).
    pub paragraph_styles: Vec<String>,
    /// Paragraphs carrying a numbering property (bullet and numbered lists).
    pub numbering_count: usize,
    /// Runs that resolved to bold / italic character formatting.
    pub bold_runs: usize,
    pub italic_runs: usize,
    pub table_count: usize,
    pub cell_count: usize,
    /// Table cells, `table -> row -> cell`, all cells kept (including empty).
    pub tables: Vec<TableGrid>,
    pub headers: Vec<String>,
    pub footers: Vec<String>,
    pub hyperlinks: Vec<HyperlinkRef>,
    /// Embedded media parts; their *content* is not readable as text.
    pub image_count: usize,
    /// Core-property title. `docx-rs` does not parse `docProps/core.xml`, so
    /// this stays `None` for every input today; the field exists so the gap is
    /// visible in the report instead of being silently dropped.
    pub title: Option<String>,
    /// Paragraph/run children of a kind this walker does not translate.
    pub ignored_children: usize,
    pub warnings: Vec<String>,
}

impl DocxReport {
    fn push_warning(&mut self, warning: impl Into<String>) {
        self.warnings.push(warning.into());
    }
}

/// Reads a DOCX package from memory.
///
/// # Errors
///
/// Returns [`ExtractError::Container`] when the bytes are not a zip container
/// (truncated files land here), and [`ExtractError::Empty`] when the package
/// parses but contains no text.
pub fn extract(bytes: &[u8]) -> Result<DocxReport, ExtractError> {
    // Preview generation would decode every embedded image; the spike only
    // needs the part list, so it is switched off.
    let options = ReadDocxOptions::default().with_image_previews(false);
    let docx = read_docx_with_options(bytes, options)
        .map_err(|err| ExtractError::container(Format::Docx, err.to_string()))?;

    let mut report = DocxReport {
        image_count: docx.images.len(),
        ..DocxReport::default()
    };

    let mut parts: Vec<String> = Vec::new();
    for child in &docx.document.children {
        match child {
            DocumentChild::Paragraph(paragraph) => {
                report.body_paragraph_count += 1;
                if paragraph.property.numbering_property.is_some() {
                    report.numbering_count += 1;
                }
                let text = paragraph_text(paragraph, &mut report);
                if text.trim().is_empty() {
                    continue;
                }
                report.paragraph_count += 1;
                report.paragraph_styles.push(
                    paragraph
                        .property
                        .style
                        .as_ref()
                        .map(|style| style.val.clone())
                        .unwrap_or_default(),
                );
                report.paragraphs.push(text.clone());
                parts.push(text);
            }
            DocumentChild::Table(table) => {
                let grid = table_grid(table, &mut report);
                report.table_count += 1;
                report.cell_count += grid.iter().map(Vec::len).sum::<usize>();
                for row in &grid {
                    let line = join_cells(row);
                    if !line.is_empty() {
                        parts.push(line);
                    }
                }
                report.tables.push(grid);
            }
            _ => report.ignored_children += 1,
        }
    }

    read_header_footer(&docx, &mut report);
    resolve_hyperlinks(&docx, &mut report);

    if !report.headers.is_empty() {
        parts.push("# Header".to_owned());
        parts.extend(report.headers.iter().cloned());
    }
    if !report.footers.is_empty() {
        parts.push("# Footer".to_owned());
        parts.extend(report.footers.iter().cloned());
    }

    if report.paragraph_count == 0 && report.cell_count == 0 {
        return Err(ExtractError::empty(
            Format::Docx,
            "no body paragraph or table cell carried text",
        ));
    }

    report.text = parts.join("\n");
    report.title = None;
    report.push_warning(
        "docx-rs 0.4.22 does not parse docProps/core.xml, so title/author metadata is unavailable",
    );
    if report.image_count > 0 {
        report.push_warning("embedded images are counted but not OCR'd");
    }
    if report.ignored_children > 0 {
        report.push_warning(
            "tracked changes, fields and content controls were skipped; only runs and hyperlinks are read",
        );
    }
    Ok(report)
}

fn read_header_footer(docx: &Docx, report: &mut DocxReport) {
    let section = &docx.document.section_property;

    let header = |header: &docx_rs::Header, report: &mut DocxReport| {
        for child in &header.children {
            if let HeaderChild::Paragraph(paragraph) = child {
                collect_special_paragraph(paragraph, report, true);
            } else if let HeaderChild::Table(_) = child {
                report.push_warning("a table inside the page header was not read");
            }
        }
    };
    for slot in [
        section.header.as_ref(),
        section.first_header.as_ref(),
        section.even_header.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        header(&slot.1, report);
    }

    let footer = |footer: &docx_rs::Footer, report: &mut DocxReport| {
        for child in &footer.children {
            if let FooterChild::Paragraph(paragraph) = child {
                collect_special_paragraph(paragraph, report, false);
            } else if let FooterChild::Table(_) = child {
                report.push_warning("a table inside the page footer was not read");
            }
        }
    };
    for slot in [
        section.footer.as_ref(),
        section.first_footer.as_ref(),
        section.even_footer.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        footer(&slot.1, report);
    }
}

fn collect_special_paragraph(paragraph: &Paragraph, report: &mut DocxReport, header: bool) {
    let text = paragraph_text(paragraph, report);
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    let target = if header {
        &mut report.headers
    } else {
        &mut report.footers
    };
    if !target.iter().any(|seen| seen == text) {
        target.push(text.to_owned());
    }
}

/// Replaces the relationship id collected from `<w:hyperlink r:id>` with the
/// real target from the document relationships.
fn resolve_hyperlinks(docx: &Docx, report: &mut DocxReport) {
    for link in &mut report.hyperlinks {
        if let Some((_, target, _)) = docx
            .hyperlinks
            .iter()
            .find(|(rid, _, _)| rid == &link.target)
        {
            link.target.clone_from(target);
        }
    }
}

fn paragraph_text(paragraph: &Paragraph, report: &mut DocxReport) -> String {
    let mut out = String::new();
    for child in &paragraph.children {
        match child {
            ParagraphChild::Run(run) => out.push_str(&run_text(run, report)),
            ParagraphChild::Hyperlink(link) => out.push_str(&hyperlink_text(link, report)),
            _ => report.ignored_children += 1,
        }
    }
    out
}

fn hyperlink_text(link: &Hyperlink, report: &mut DocxReport) -> String {
    let mut text = String::new();
    for child in &link.children {
        match child {
            ParagraphChild::Run(run) => text.push_str(&run_text(run, report)),
            ParagraphChild::Hyperlink(inner) => text.push_str(&hyperlink_text(inner, report)),
            _ => report.ignored_children += 1,
        }
    }
    let target = match &link.link {
        HyperlinkData::External { rid, path } => {
            if path.is_empty() {
                rid.clone()
            } else {
                path.clone()
            }
        }
        HyperlinkData::Anchor { anchor } => format!("#{anchor}"),
    };
    report.hyperlinks.push(HyperlinkRef {
        text: text.clone(),
        target,
    });
    text
}

fn run_text(run: &Run, report: &mut DocxReport) -> String {
    if run.run_property.bold.is_some() {
        report.bold_runs += 1;
    }
    if run.run_property.italic.is_some() {
        report.italic_runs += 1;
    }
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

fn table_grid(table: &docx_rs::Table, report: &mut DocxReport) -> TableGrid {
    let mut grid = TableGrid::new();
    for child in &table.rows {
        let TableChild::TableRow(row) = child;
        let mut cells = Vec::new();
        for cell in &row.cells {
            let TableRowChild::TableCell(cell) = cell;
            let mut text = String::new();
            for content in &cell.children {
                match content {
                    TableCellContent::Paragraph(paragraph) => {
                        if !text.is_empty() {
                            text.push(' ');
                        }
                        text.push_str(paragraph_text(paragraph, report).trim());
                    }
                    _ => report.ignored_children += 1,
                }
            }
            cells.push(text);
        }
        grid.push(cells);
    }
    grid
}

fn join_cells(cells: &[String]) -> String {
    cells
        .iter()
        .map(|cell| cell.trim())
        .filter(|cell| !cell.is_empty())
        .collect::<Vec<_>>()
        .join(" | ")
}
