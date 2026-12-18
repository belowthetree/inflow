//! Safe offline HTML-to-Markdown conversion and bounded text normalization
//! for feed summaries, descriptions, and inline article payloads.
//!
//! Never downloads remote assets, strips executable/hidden HTML (`script`,
//! `style`, `iframe`, `form`, `svg`, event attributes, CSS-hidden tracking
//! elements), rejects unsafe link schemes (`javascript:`, `data:`, `file:`),
//! and drops obvious 1x1/2x2 tracking pixel `<img>` tags.

use inflow_domain::limits;
use scraper::{ElementRef, Html, Node, Selector};

use crate::url::resolve_relative_url;

const SKIP_TAGS: &[&str] = &[
    "script", "style", "noscript", "template", "svg", "iframe", "object", "embed", "canvas",
    "form", "button", "input", "select", "textarea", "dialog", "head",
];

/// Controls sanitization strictness between web/feed HTML and untrusted email HTML.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarkdownSanitizeOptions {
    /// When `false` (email bodies), image tags NEVER emit Markdown `![alt](url)` syntax
    /// so WebView cannot trigger remote tracking-pixel or `cid:` requests.
    pub allow_remote_images: bool,
}

impl Default for MarkdownSanitizeOptions {
    fn default() -> Self {
        Self {
            allow_remote_images: true,
        }
    }
}

/// Convert raw or fragment HTML (or plain text if no markup is present) into
/// clean, bounded Markdown safe for local indexing and WebView rendering.
#[must_use]
pub fn html_to_safe_markdown(raw: &str, base_url: Option<&str>) -> String {
    html_to_safe_markdown_with_options(raw, base_url, MarkdownSanitizeOptions::default())
}

/// Convert raw email HTML into clean, bounded Markdown while stripping ALL remote,
/// `cid:`, and `data:` image URLs so WebView never triggers tracking requests.
#[must_use]
pub fn html_to_safe_email_markdown(raw: &str) -> String {
    html_to_safe_markdown_with_options(
        raw,
        None,
        MarkdownSanitizeOptions {
            allow_remote_images: false,
        },
    )
}

/// Convert raw or fragment HTML into bounded Markdown under explicit sanitizer options.
#[must_use]
pub fn html_to_safe_markdown_with_options(
    raw: &str,
    base_url: Option<&str>,
    options: MarkdownSanitizeOptions,
) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let fragment = Html::parse_fragment(trimmed);
    let root = fragment.root_element();
    html_elements_to_safe_markdown(&[root], &[], false, base_url, options)
}

/// Render one or more parsed DOM elements into bounded, sanitized Markdown while
/// skipping navigation chrome (when `skip_nav`) and any element matching
/// `excluded_selectors`.
#[must_use]
pub fn html_elements_to_safe_markdown(
    roots: &[ElementRef<'_>],
    excluded_selectors: &[Selector],
    skip_nav: bool,
    base_url: Option<&str>,
    options: MarkdownSanitizeOptions,
) -> String {
    if roots.is_empty() {
        return String::new();
    }
    let mut renderer = MarkdownRenderer {
        base_url,
        options,
        excluded_selectors,
        skip_nav,
        out: String::new(),
    };
    for (idx, root) in roots.iter().enumerate() {
        if renderer.out.chars().count() >= limits::MAX_TEXT_CHARS {
            break;
        }
        if idx > 0 {
            renderer.ensure_blank_line();
        }
        if !renderer.is_excluded(*root) {
            renderer.render_children(*root, 0);
        }
    }
    clamp_text(&normalize_blank_lines(&renderer.out))
}

/// Collapse plain text whitespace cleanly and clamp to [`limits::MAX_TEXT_CHARS`].
#[must_use]
pub fn clean_plain_text(raw: &str) -> String {
    let collapsed = raw
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .trim()
        .to_owned();
    clamp_text(&collapsed)
}

struct MarkdownRenderer<'a> {
    base_url: Option<&'a str>,
    options: MarkdownSanitizeOptions,
    excluded_selectors: &'a [Selector],
    skip_nav: bool,
    out: String,
}

impl<'a> MarkdownRenderer<'a> {
    fn is_excluded(&self, elem: ElementRef<'_>) -> bool {
        let tag = elem.value().name();
        if SKIP_TAGS.iter().any(|skip| skip.eq_ignore_ascii_case(tag)) || is_hidden_element(elem) {
            return true;
        }
        if self.skip_nav && tag.eq_ignore_ascii_case("nav") {
            return true;
        }
        self.excluded_selectors.iter().any(|sel| sel.matches(&elem))
    }

    fn render_children(&mut self, root: scraper::ElementRef<'_>, list_depth: usize) {
        for child in root.children() {
            if self.out.chars().count() >= limits::MAX_TEXT_CHARS {
                break;
            }
            match child.value() {
                Node::Text(text) => {
                    let s = collapse_inline_whitespace(&text.text);
                    if s.is_empty() {
                        continue;
                    }
                    if s == " " && (self.out.is_empty() || self.out.ends_with([' ', '\n'])) {
                        continue;
                    }
                    self.out.push_str(&s);
                }
                Node::Element(el) => {
                    let Some(elem) = ElementRef::wrap(child) else {
                        continue;
                    };
                    let tag = el.name().to_ascii_lowercase();
                    if self.is_excluded(elem) {
                        continue;
                    }
                    self.render_element(elem, &tag, list_depth);
                }
                _ => {}
            }
        }
    }

    fn render_element(&mut self, elem: ElementRef<'_>, tag: &str, list_depth: usize) {
        match tag {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let level = tag[1..].parse::<usize>().unwrap_or(2).clamp(1, 6);
                let inner = self.collect_inline(elem);
                if !inner.is_empty() {
                    self.ensure_blank_line();
                    for _ in 0..level {
                        self.out.push('#');
                    }
                    self.out.push(' ');
                    self.out.push_str(&inner);
                    self.ensure_blank_line();
                }
            }
            "br" => self.out.push('\n'),
            "hr" => {
                self.ensure_blank_line();
                self.out.push_str("---");
                self.ensure_blank_line();
            }
            "p" | "div" | "section" | "article" | "header" | "footer" | "main" | "aside"
            | "figure" | "figcaption" | "tr" => {
                self.ensure_newline();
                self.render_children(elem, list_depth);
                self.ensure_blank_line();
            }
            "blockquote" => {
                let mut sub = MarkdownRenderer {
                    base_url: self.base_url,
                    options: self.options,
                    excluded_selectors: self.excluded_selectors,
                    skip_nav: self.skip_nav,
                    out: String::new(),
                };
                sub.render_children(elem, list_depth);
                let cleaned = normalize_blank_lines(&sub.out);
                if !cleaned.is_empty() {
                    self.ensure_blank_line();
                    for line in cleaned.lines() {
                        self.out.push_str("> ");
                        self.out.push_str(line);
                        self.out.push('\n');
                    }
                    self.ensure_blank_line();
                }
            }
            "pre" => {
                let mut raw = String::new();
                self.collect_filtered_raw_text(elem, &mut raw);
                let body = raw.trim_matches(['\r', '\n']);
                if !body.trim().is_empty() {
                    self.ensure_blank_line();
                    self.out.push_str("```\n");
                    self.out.push_str(body);
                    self.out.push_str("\n```\n\n");
                }
            }
            "code" => {
                let in_pre = elem
                    .parent()
                    .and_then(|p| p.value().as_element())
                    .is_some_and(|p| p.name().eq_ignore_ascii_case("pre"));
                let mut raw = String::new();
                self.collect_filtered_raw_text(elem, &mut raw);
                let text = collapse_inline_whitespace(&raw);
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    return;
                }
                if in_pre {
                    self.out.push_str(trimmed);
                } else {
                    self.out.push('`');
                    self.out.push_str(&trimmed.replace('`', "'"));
                    self.out.push('`');
                }
            }
            "ul" | "ol" => {
                self.ensure_blank_line();
                let ordered = tag == "ol";
                let mut index = 1usize;
                for child in elem.children() {
                    if let Some(li) = ElementRef::wrap(child) {
                        if self.is_excluded(li) {
                            continue;
                        }
                        if li.value().name().eq_ignore_ascii_case("li") {
                            let indent = "  ".repeat(list_depth);
                            let mut sub = MarkdownRenderer {
                                base_url: self.base_url,
                                options: self.options,
                                excluded_selectors: self.excluded_selectors,
                                skip_nav: self.skip_nav,
                                out: String::new(),
                            };
                            sub.render_children(li, list_depth + 1);
                            let body = normalize_blank_lines(&sub.out);
                            if !body.is_empty() {
                                self.ensure_newline();
                                if ordered {
                                    self.out.push_str(&format!("{indent}{index}. {body}"));
                                    index += 1;
                                } else {
                                    self.out.push_str(&format!("{indent}- {body}"));
                                }
                                self.out.push('\n');
                            }
                        }
                    }
                }
                self.ensure_blank_line();
            }
            "strong" | "b" => {
                let inner = self.collect_inline(elem);
                if !inner.is_empty() {
                    self.out.push_str(&format!("**{inner}**"));
                }
            }
            "em" | "i" => {
                let inner = self.collect_inline(elem);
                if !inner.is_empty() {
                    self.out.push_str(&format!("*{inner}*"));
                }
            }
            "a" => {
                let inner = self.collect_inline(elem);
                let safe_href = elem
                    .value()
                    .attr("href")
                    .and_then(|href| resolve_href(self.base_url, href));
                match (inner.is_empty(), safe_href) {
                    (false, Some(url)) if url != inner => {
                        let safe_label = inner.replace(['[', ']'], "");
                        self.out.push_str(&format!("[{safe_label}]({url})"));
                    }
                    (false, _) => self.out.push_str(&inner),
                    (true, Some(url)) => self.out.push_str(&url),
                    (true, None) => {}
                }
            }
            "img" => {
                if is_tracking_pixel(elem) {
                    return;
                }
                let alt = elem
                    .value()
                    .attr("alt")
                    .map(|a| collapse_inline_whitespace(a).trim().replace(['[', ']'], ""))
                    .unwrap_or_default();
                if !self.options.allow_remote_images {
                    if !alt.is_empty() {
                        if !self.out.is_empty() && !self.out.ends_with([' ', '\n']) {
                            self.out.push(' ');
                        }
                        self.out.push_str(&format!("[Image: {alt}]"));
                    }
                    return;
                }
                let src = elem
                    .value()
                    .attr("src")
                    .and_then(|raw| resolve_href(self.base_url, raw));
                if let Some(url) = src {
                    self.ensure_newline();
                    self.out.push_str(&format!("![{alt}]({url})"));
                    self.ensure_newline();
                }
            }
            "td" | "th" => {
                let inner = self.collect_inline(elem);
                if !inner.is_empty() {
                    if !self.out.is_empty() && !self.out.ends_with([' ', '\n']) {
                        self.out.push_str(" | ");
                    }
                    self.out.push_str(&inner);
                }
            }
            _ => self.render_children(elem, list_depth),
        }
    }

    fn collect_filtered_raw_text(&self, root: ElementRef<'_>, out: &mut String) {
        for child in root.children() {
            match child.value() {
                Node::Text(text) => out.push_str(&text.text),
                Node::Element(_) => {
                    if let Some(elem) = ElementRef::wrap(child) {
                        if !self.is_excluded(elem) {
                            self.collect_filtered_raw_text(elem, out);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn collect_inline(&self, elem: ElementRef<'_>) -> String {
        let mut sub = MarkdownRenderer {
            base_url: self.base_url,
            options: self.options,
            excluded_selectors: self.excluded_selectors,
            skip_nav: self.skip_nav,
            out: String::new(),
        };
        sub.render_children(elem, 0);
        sub.out
            .replace('\n', " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn ensure_newline(&mut self) {
        if !self.out.is_empty() && !self.out.ends_with('\n') {
            self.out.push('\n');
        }
    }

    fn ensure_blank_line(&mut self) {
        if self.out.is_empty() {
            return;
        }
        if !self.out.ends_with('\n') {
            self.out.push_str("\n\n");
        } else if !self.out.ends_with("\n\n") {
            self.out.push('\n');
        }
    }
}

fn resolve_href(base_url: Option<&str>, href: &str) -> Option<String> {
    if let Some(base) = base_url {
        resolve_relative_url(base, href)
    } else {
        inflow_domain::validate::normalize_http_url(href).ok()
    }
}

fn is_hidden_element(elem: ElementRef<'_>) -> bool {
    if elem.value().attr("hidden").is_some()
        || elem
            .value()
            .attr("aria-hidden")
            .is_some_and(|v| v.eq_ignore_ascii_case("true"))
    {
        return true;
    }
    if let Some(style) = elem.value().attr("style") {
        let compacted: String = style
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_ascii_lowercase();
        if compacted.contains("display:none") || compacted.contains("visibility:hidden") {
            return true;
        }
    }
    false
}

fn is_tracking_pixel(elem: ElementRef<'_>) -> bool {
    let tiny = |attr: &str| {
        elem.value()
            .attr(attr)
            .and_then(|v| v.trim().trim_end_matches("px").parse::<u32>().ok())
            .is_some_and(|px| px <= 2)
    };
    tiny("width") || tiny("height")
}

fn collapse_inline_whitespace(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut pending_space = false;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            pending_space = true;
        } else {
            if pending_space {
                out.push(' ');
                pending_space = false;
            }
            out.push(ch);
        }
    }
    if pending_space {
        out.push(' ');
    }
    out
}

fn normalize_blank_lines(raw: &str) -> String {
    let mut lines: Vec<&str> = Vec::new();
    let mut blank_run = 0usize;
    let normalized = raw.replace("\r\n", "\n");
    for line in normalized.lines() {
        let trimmed_end = line.trim_end();
        if trimmed_end.trim().is_empty() {
            blank_run += 1;
            if blank_run <= 1 && !lines.is_empty() {
                lines.push("");
            }
        } else {
            blank_run = 0;
            lines.push(trimmed_end);
        }
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

fn clamp_text(text: &str) -> String {
    if text.chars().count() <= limits::MAX_TEXT_CHARS {
        return text.to_owned();
    }
    let truncated: String = text.chars().take(limits::MAX_TEXT_CHARS).collect();
    truncated
}
