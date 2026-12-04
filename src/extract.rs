//! Bounded, offline extraction. EPUB reading order follows the package spine.
use crate::{
    Error, Result,
    control::{Control, Progress},
    store::MAX_BYTES,
};
use quick_xml::{Reader, events::Event};
use scraper::{Html, Selector};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    io::{Cursor, Read},
    path::{Component, Path},
    rc::Rc,
};
#[derive(Debug, Clone)]
pub struct Unit {
    pub source_id: String,
    pub text: String,
    pub page: Option<u32>,
    pub path: Option<String>,
    /// Roles reference exact UTF-8 byte ranges in this unit’s extracted text.
    pub roles: Vec<(std::ops::Range<usize>, String)>,
    /// PDF pages only: each printed line against the page's text margins, in text order.
    pub lines: Vec<LineLayout>,
}
/// Where one printed line of a PDF page stands against the page's text margins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineLayout {
    /// The line's exact UTF-8 byte range in its unit's text.
    pub range: std::ops::Range<usize>,
    /// [`STARTS_AT_LEFT_MARGIN`] and [`REACHES_RIGHT_MARGIN`] combined; `None` when the
    /// margins of the line's page are not known.
    pub layout: Option<u8>,
}
/// The line starts at the left text margin: within half an em of it, or left of it.
pub const STARTS_AT_LEFT_MARGIN: u8 = 1;
/// The line reaches the right text margin: it ends within one em of it, or beyond it.
pub const REACHES_RIGHT_MARGIN: u8 = 2;
/// A line starting more than this many ems right of the left margin is indented.
const INDENT_EM: f64 = 0.5;
/// A line ending more than this many ems short of the right margin stops short.
const SHORT_EM: f64 = 1.0;
pub fn extract(bytes: &[u8], media: &str) -> Result<Vec<Unit>> {
    extract_with_control(bytes, media, &Control::none())
}
pub fn extract_with_control(bytes: &[u8], media: &str, control: &Control<'_>) -> Result<Vec<Unit>> {
    control.check()?;
    if bytes.len() > MAX_BYTES {
        return Err(Error::limit("source exceeds 32 MiB"));
    }
    match media {
        "text/plain" => Ok(vec![Unit {
            source_id: "content".into(),
            text: std::str::from_utf8(bytes)
                .map_err(|_| Error::invalid("source is not UTF-8"))?
                .into(),
            page: None,
            path: None,
            roles: Vec::new(),
            lines: Vec::new(),
        }]),
        "text/html" | "application/xhtml+xml" => {
            let (text, roles) = html_blocks(
                std::str::from_utf8(bytes).map_err(|_| Error::invalid("HTML is not UTF-8"))?,
            )?;
            Ok(vec![Unit {
                source_id: "content".into(),
                text,
                page: None,
                path: None,
                roles,
                lines: Vec::new(),
            }])
        }
        "application/epub+zip" => epub(bytes, control),
        "application/pdf" => pdf(bytes, control),
        _ => Err(Error::new(
            "unsupported_format",
            "supported media: text/plain, text/html, application/xhtml+xml, application/epub+zip, application/pdf",
        )),
    }
}
/// Work batches do not change the single global source coordinate stream.
pub const PDF_BATCH_PAGES: usize = 32;
pub const PDF_BATCH_BYTES: usize = 1024 * 1024;

fn pdf(bytes: &[u8], control: &Control<'_>) -> Result<Vec<Unit>> {
    // The dependency has unchecked malformed-PDF paths. Convert unwinding into
    // an operation failure instead of returning a successfully extracted prefix.
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| pdf_inner(bytes, control)))
        .unwrap_or_else(|_| {
            Err(Error::new(
                "unsupported_document",
                "PDF parser rejected malformed page data",
            ))
        })
}
fn pdf_inner(bytes: &[u8], control: &Control<'_>) -> Result<Vec<Unit>> {
    control.check()?;
    let mut doc = pdf_extract::Document::load_mem(bytes)
        .map_err(|_| Error::new("unsupported_document", "PDF parsing failed"))?;
    if doc.is_encrypted() {
        doc.decrypt("")
            .map_err(|_| Error::new("unsupported_document", "PDF requires a password"))?;
    }
    control.check()?;
    let pages = doc.get_pages();
    let total_pages = pages.len();
    let mut units = Vec::new();
    let mut extracted_bytes = 0usize;
    let mut batch_pages = 0usize;
    let mut batch_bytes = 0usize;
    let mut any_text = false;
    let mut page_lines = Vec::new();
    (control.progress)(Progress {
        phase: "pdf_extract",
        completed_pages: 0,
        total_pages,
        extracted_bytes: 0,
        batch_pages: 0,
        batch_bytes: 0,
    });
    for page in pages.keys().copied() {
        control.check()?;
        let separator = usize::from(!units.is_empty());
        let remaining = MAX_BYTES
            .checked_sub(extracted_bytes + separator)
            .ok_or_else(|| {
                Error::limit(&format!(
                    "PDF source text requires at least {} bytes; limit {}",
                    extracted_bytes + separator,
                    MAX_BYTES
                ))
            })?;
        let writer = Rc::new(RefCell::new(PdfTextWriter {
            text: Vec::new(),
            limit: remaining.min(PDF_BATCH_BYTES),
            cancelled: control.cancelled,
            failure: None,
        }));
        let (result, lines) = {
            let mut sink = SharedWriter(writer.clone());
            let mut output = LineRecorder::new(
                pdf_extract::PlainTextOutput::new(&mut sink as &mut dyn std::io::Write),
                writer.clone(),
            );
            let result = pdf_extract::output_doc_page(&doc, &mut output, page);
            (result, output.finish())
        };
        let mut writer = writer.borrow_mut();
        if let Some(error) = writer.failure.take() {
            return Err(error);
        }
        result.map_err(|_| {
            Error::new(
                "unsupported_document",
                &format!("PDF extraction failed on page {} of {}", page, total_pages),
            )
        })?;
        let text = String::from_utf8(std::mem::take(&mut writer.text))
            .map_err(|_| Error::invalid("PDF extractor returned invalid UTF-8"))?;
        drop(writer);
        page_lines.push(lines);
        if batch_pages > 0
            && (batch_pages == PDF_BATCH_PAGES || batch_bytes + text.len() > PDF_BATCH_BYTES)
        {
            (control.progress)(Progress {
                phase: "pdf_extract",
                completed_pages: units.len(),
                total_pages,
                extracted_bytes,
                batch_pages,
                batch_bytes,
            });
            batch_pages = 0;
            batch_bytes = 0;
            control.check()?;
        }
        any_text |= !text.trim().is_empty();
        extracted_bytes += separator + text.len();
        batch_pages += 1;
        batch_bytes += text.len();
        units.push(Unit {
            source_id: format!("page-{}", page),
            text,
            page: Some(page),
            path: None,
            roles: Vec::new(),
            lines: Vec::new(),
        });
        if batch_pages == PDF_BATCH_PAGES || batch_bytes == PDF_BATCH_BYTES {
            (control.progress)(Progress {
                phase: "pdf_extract",
                completed_pages: units.len(),
                total_pages,
                extracted_bytes,
                batch_pages,
                batch_bytes,
            });
            batch_pages = 0;
            batch_bytes = 0;
        }
    }
    if batch_pages > 0 {
        (control.progress)(Progress {
            phase: "pdf_extract",
            completed_pages: units.len(),
            total_pages,
            extracted_bytes,
            batch_pages,
            batch_bytes,
        });
    }
    control.check()?;
    if !any_text {
        return Err(Error::new(
            "unsupported_document",
            "PDF has no extractable text; OCR is not implemented",
        ));
    }
    let layouts = line_layouts(&page_lines, &units);
    for (unit, lines) in units.iter_mut().zip(layouts) {
        unit.lines = lines;
    }
    Ok(units)
}
/// One printed line as the PDF placed it: its text range, where its first glyph starts and
/// its last ends, and its font size, all in points (NaN until a visible glyph is seen).
#[derive(Debug, Clone)]
struct LineGeometry {
    range: std::ops::Range<usize>,
    left: f64,
    right: f64,
    size: f64,
}
/// The page text writer, shared by the plain-text output that writes it and the recorder
/// that watches where that output breaks lines.
struct SharedWriter<'a>(Rc<RefCell<PdfTextWriter<'a>>>);
impl std::io::Write for SharedWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().write(bytes)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
/// pdf-extract's own plain-text output, unchanged, so the text is byte for byte what earlier
/// releases extracted; beside it, the place of each line it writes.
struct LineRecorder<'w, 'a> {
    inner: pdf_extract::PlainTextOutput<&'w mut dyn std::io::Write>,
    text: Rc<RefCell<PdfTextWriter<'a>>>,
    lines: Vec<LineGeometry>,
    open: Option<LineGeometry>,
}
impl<'w, 'a> LineRecorder<'w, 'a> {
    fn new(
        inner: pdf_extract::PlainTextOutput<&'w mut dyn std::io::Write>,
        text: Rc<RefCell<PdfTextWriter<'a>>>,
    ) -> Self {
        Self {
            inner,
            text,
            lines: Vec::new(),
            open: None,
        }
    }
    fn written(&self) -> usize {
        self.text.borrow().text.len()
    }
    fn close(&mut self, end: usize) {
        if let Some(mut line) = self.open.take() {
            line.range.end = end;
            if line.range.start < line.range.end {
                self.lines.push(line);
            }
        }
    }
    fn finish(mut self) -> Vec<LineGeometry> {
        let end = self.written();
        self.close(end);
        self.lines
    }
}
impl pdf_extract::OutputDev for LineRecorder<'_, '_> {
    fn begin_page(
        &mut self,
        page: u32,
        media_box: &pdf_extract::MediaBox,
        art_box: Option<(f64, f64, f64, f64)>,
    ) -> std::result::Result<(), pdf_extract::OutputError> {
        self.inner.begin_page(page, media_box, art_box)
    }
    fn end_page(&mut self) -> std::result::Result<(), pdf_extract::OutputError> {
        self.inner.end_page()?;
        let end = self.written();
        self.close(end);
        Ok(())
    }
    fn output_character(
        &mut self,
        trm: &pdf_extract::Transform,
        width: f64,
        spacing: f64,
        font_size: f64,
        char: &str,
    ) -> std::result::Result<(), pdf_extract::OutputError> {
        let before = self.written();
        self.inner
            .output_character(trm, width, spacing, font_size, char)?;
        let (first_break, line_start, after) = {
            let text = self.text.borrow();
            let written = &text.text[before.min(text.text.len())..];
            (
                written.iter().position(|b| *b == b'\n'),
                before
                    + written
                        .iter()
                        .rposition(|b| *b == b'\n')
                        .map_or(0, |i| i + 1),
                text.text.len(),
            )
        };
        // A line break written before this glyph ends the open line where it was written.
        if let Some(at) = first_break {
            self.close(before + at);
        }
        let line = self.open.get_or_insert(LineGeometry {
            range: line_start..after,
            left: f64::NAN,
            right: f64::NAN,
            size: f64::NAN,
        });
        if !char.trim().is_empty() {
            // The plain-text output's own measure: a glyph advance in ems times the font
            // size the text matrix gives it.
            let size = ((font_size * trm.m11 + font_size * trm.m21)
                * (font_size * trm.m12 + font_size * trm.m22))
                .sqrt();
            let start = trm.m31;
            let end = start + width * size;
            if size.is_finite() && size > 0.0 && start.is_finite() && end.is_finite() {
                if line.left.is_nan() {
                    line.left = start;
                    line.size = size;
                }
                line.right = if line.right.is_nan() {
                    end
                } else {
                    line.right.max(end)
                };
            }
        }
        Ok(())
    }
    fn begin_word(&mut self) -> std::result::Result<(), pdf_extract::OutputError> {
        self.inner.begin_word()
    }
    fn end_word(&mut self) -> std::result::Result<(), pdf_extract::OutputError> {
        self.inner.end_word()
    }
    fn end_line(&mut self) -> std::result::Result<(), pdf_extract::OutputError> {
        self.inner.end_line()
    }
}
/// The smallest start and the largest end that at least two lines of a page share, to the
/// nearest point: the page's text margins as its own lines show them.
fn page_margins(lines: &[LineGeometry]) -> (Option<i64>, Option<i64>) {
    let shared = |values: Vec<i64>| -> Vec<i64> {
        let mut counts: HashMap<i64, usize> = HashMap::new();
        for v in values {
            *counts.entry(v).or_default() += 1;
        }
        counts
            .into_iter()
            .filter(|(_, n)| *n >= 2)
            .map(|(v, _)| v)
            .collect()
    };
    let visible = || {
        lines
            .iter()
            .filter(|l| l.left.is_finite() && l.right.is_finite())
    };
    let starts = shared(visible().map(|l| l.left.round() as i64).collect());
    let ends = shared(visible().map(|l| l.right.round() as i64).collect());
    (starts.into_iter().min(), ends.into_iter().max())
}
/// Each line of each page against its page's text margins. A page's own margins are the
/// smallest start and largest end two of its lines share; a page with few full lines (a
/// page of one-line replies, all indented) would take its indent for its margin, so the
/// margin most pages on the same side of the spread (odd or even) show is used instead
/// whenever one of the page's lines starts, or ends, there.
fn line_layouts(pages: &[Vec<LineGeometry>], units: &[Unit]) -> Vec<Vec<LineLayout>> {
    let margins: Vec<_> = pages.iter().map(|lines| page_margins(lines)).collect();
    let parity = |unit: &Unit| unit.page.unwrap_or(0) % 2;
    // The most common page margin on one side of the spread (`Some(side)`) or in the book.
    let typical = |side: Option<u32>, pick: fn(&(Option<i64>, Option<i64>)) -> Option<i64>| {
        let mut counts: HashMap<i64, usize> = HashMap::new();
        for (m, unit) in margins.iter().zip(units) {
            if side.is_none_or(|side| parity(unit) == side)
                && let Some(v) = pick(m)
            {
                *counts.entry(v).or_default() += 1;
            }
        }
        counts
            .into_iter()
            .max_by_key(|(v, n)| (*n, -*v))
            .map(|(v, _)| v)
    };
    // A side of the spread with no page that shows its margins takes the book's.
    let sides = |pick: fn(&(Option<i64>, Option<i64>)) -> Option<i64>| {
        let book = typical(None, pick);
        [
            typical(Some(0), pick).or(book),
            typical(Some(1), pick).or(book),
        ]
    };
    let typical_left = sides(|m| m.0);
    let typical_right = sides(|m| m.1);
    pages
        .iter()
        .zip(&margins)
        .zip(units)
        .map(|((lines, (own_left, own_right)), unit)| {
            let side = parity(unit) as usize;
            let visible = || {
                lines
                    .iter()
                    .filter(|l| l.left.is_finite() && l.size.is_finite())
            };
            let left = match typical_left[side] {
                Some(t) if visible().any(|l| (l.left - t as f64).abs() <= INDENT_EM * l.size) => {
                    Some(own_left.map_or(t, |own| own.min(t)))
                }
                _ => *own_left,
            };
            let right = match typical_right[side] {
                Some(t) if visible().any(|l| (l.right - t as f64).abs() <= SHORT_EM * l.size) => {
                    Some(own_right.map_or(t, |own| own.max(t)))
                }
                _ => *own_right,
            };
            lines
                .iter()
                .map(|line| LineLayout {
                    range: line.range.clone(),
                    layout: match (left, right) {
                        (Some(left), Some(right))
                            if line.left.is_finite() && line.size.is_finite() =>
                        {
                            let mut flags = 0;
                            if line.left - left as f64 <= INDENT_EM * line.size {
                                flags |= STARTS_AT_LEFT_MARGIN;
                            }
                            if right as f64 - line.right <= SHORT_EM * line.size {
                                flags |= REACHES_RIGHT_MARGIN;
                            }
                            Some(flags)
                        }
                        _ => None,
                    },
                })
                .collect()
        })
        .collect()
}
struct PdfTextWriter<'a> {
    text: Vec<u8>,
    limit: usize,
    cancelled: &'a dyn Fn() -> bool,
    failure: Option<Error>,
}
impl std::io::Write for PdfTextWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let attempted = self.text.len().saturating_add(bytes.len());
        let error = if (self.cancelled)() {
            Some(Error::new(
                "cancelled",
                "PDF extraction cancelled during text output",
            ))
        } else if attempted > self.limit {
            Some(Error::limit(&format!(
                "PDF page/batch text requires at least {} bytes; remaining page/batch limit {} bytes (document limit {})",
                attempted, self.limit, MAX_BYTES
            )))
        } else {
            None
        };
        if let Some(error) = error {
            self.failure = Some(error);
            return Err(std::io::Error::other("PDF output stopped"));
        }
        self.text.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub fn html_text(input: &str) -> Result<String> {
    html_blocks(input).map(|(text, _)| text)
}
type RoleSpans = Vec<(std::ops::Range<usize>, String)>;
fn html_blocks(input: &str) -> Result<(String, RoleSpans)> {
    let doc = Html::parse_document(input);
    let content = Selector::parse("article, main, [role=main]").unwrap();
    let fallback = Selector::parse("body").unwrap();
    let root = doc
        .select(&content)
        .max_by_key(|e| e.text().map(str::len).sum::<usize>())
        .or_else(|| doc.select(&fallback).next())
        .unwrap_or_else(|| doc.root_element());
    let mut output = HtmlOutput::default();
    walk_html(root, None, 0, &mut output)?;
    output.flush();
    if output.text.trim().is_empty() {
        return Err(Error::new(
            "unsupported_document",
            "HTML has no readable text; scripts and images are not extracted",
        ));
    }
    Ok((output.text, output.roles))
}
#[derive(Default)]
struct HtmlOutput {
    text: String,
    pending: String,
    role: Option<String>,
    roles: RoleSpans,
}
impl HtmlOutput {
    fn flush(&mut self) {
        let text = self
            .pending
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        self.pending.clear();
        if text.is_empty() {
            return;
        }
        if !self.text.is_empty() {
            self.text.push_str("\n\n");
        }
        let start = self.text.len();
        self.text.push_str(&text);
        if let Some(role) = &self.role {
            self.roles.push((start..self.text.len(), role.clone()));
        }
    }
}
fn walk_html(
    el: scraper::ElementRef<'_>,
    inherited: Option<&str>,
    depth: usize,
    out: &mut HtmlOutput,
) -> Result<()> {
    if depth > 256 {
        return Err(Error::limit("HTML nesting exceeds 256"));
    }
    let name = el.value().name();
    if matches!(name, "script" | "style" | "template" | "noscript")
        || el.value().attr("hidden").is_some()
        || el.value().attr("aria-hidden") == Some("true")
    {
        return Ok(());
    }
    let kinds = el
        .value()
        .attr("epub:type")
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>();
    let aria = el.value().attr("role").unwrap_or("");
    let role = if inherited == Some("furniture") {
        inherited
    } else if kinds
        .iter()
        .any(|k| matches!(*k, "footnote" | "endnote" | "rearnote"))
        || matches!(aria, "doc-footnote" | "doc-endnote")
    {
        Some("note")
    } else if kinds.iter().any(|k| {
        matches!(
            *k,
            "frontmatter" | "toc" | "titlepage" | "copyright-page" | "pagebreak"
        )
    }) || matches!(aria, "doc-toc" | "doc-pagebreak")
        || matches!(name, "nav" | "header" | "footer" | "table" | "aside")
    {
        Some("furniture")
    } else if matches!(name, "h1" | "h2" | "h3" | "h4" | "h5" | "h6") {
        Some("heading")
    } else {
        inherited
    };
    let block = matches!(
        name,
        "p" | "div"
            | "section"
            | "article"
            | "main"
            | "nav"
            | "header"
            | "footer"
            | "aside"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "li"
            | "blockquote"
            | "pre"
            | "table"
            | "tr"
    );
    let changed = out.role.as_deref() != role;
    if block || changed {
        out.flush();
    }
    out.role = role.map(str::to_owned);
    if name == "br" {
        out.pending.push(' ');
    }
    if matches!(name, "td" | "th") && !out.pending.is_empty() {
        out.pending.push(' ');
    }
    for child in el.children() {
        if let Some(text) = child.value().as_text() {
            out.pending.push_str(text);
        } else if let Some(child) = scraper::ElementRef::wrap(child) {
            walk_html(child, role, depth + 1, out)?;
        }
        if out.text.len() + out.pending.len() > MAX_BYTES {
            return Err(Error::limit("HTML output exceeds limit"));
        }
    }
    if block || changed {
        out.flush();
    }
    out.role = inherited.map(str::to_owned);
    Ok(())
}
const MAX_ZIP_MEMBER_BYTES: usize = 8 * 1024 * 1024;

fn epub(bytes: &[u8], control: &Control<'_>) -> Result<Vec<Unit>> {
    control.check()?;
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|_| Error::invalid("malformed EPUB ZIP"))?;
    if zip.len() > 4096 {
        return Err(Error::limit("EPUB exceeds 4096 entries"));
    }
    let mut names = HashSet::new();
    let mut total = 0u64;
    for i in 0..zip.len() {
        control.check()?;
        let file = zip
            .by_index(i)
            .map_err(|_| Error::invalid("malformed ZIP entry"))?;
        safe_path(file.name())?;
        if !names.insert(file.name().to_owned()) {
            return Err(Error::invalid("duplicate ZIP entry"));
        }
        total = total
            .checked_add(file.size())
            .ok_or_else(|| Error::limit("ZIP expanded size overflow"))?;
        if total > MAX_BYTES as u64 || file.size() > MAX_ZIP_MEMBER_BYTES as u64 {
            return Err(Error::limit("EPUB expanded size exceeds bounds"));
        }
        if file.size() > 1024 * 1024 && file.size() / file.compressed_size().max(1) > 200 {
            return Err(Error::limit("ZIP compression ratio exceeds 200"));
        }
    }
    let mut decompressed_bytes = 0usize;
    let container = zip_text(&mut zip, "META-INF/container.xml", &mut decompressed_bytes)?;
    let mut package = None;
    for (name, attrs) in xml_tags(&container)? {
        if name == "rootfile" {
            package = attrs.get("full-path").cloned();
            break;
        }
    }
    let package = package.ok_or_else(|| Error::invalid("EPUB container has no rootfile"))?;
    safe_path(&package)?;
    let opf = zip_text(&mut zip, &package, &mut decompressed_bytes)?;
    let mut manifest = HashMap::new();
    let mut spine = Vec::new();
    for (name, attrs) in xml_tags(&opf)? {
        if name == "item" {
            if let (Some(id), Some(href), Some(media)) =
                (attrs.get("id"), attrs.get("href"), attrs.get("media-type"))
                && manifest
                    .insert(id.clone(), (href.clone(), media.clone()))
                    .is_some()
            {
                return Err(Error::invalid("duplicate EPUB manifest id"));
            }
        } else if name == "itemref"
            && attrs.get("linear").map(String::as_str) != Some("no")
            && let Some(id) = attrs.get("idref")
        {
            spine.push(id.clone());
        }
    }
    if spine.is_empty() {
        return Err(Error::invalid("EPUB has no linear spine"));
    }
    let base = Path::new(&package).parent().unwrap_or(Path::new(""));
    let mut units = Vec::new();
    let mut seen_spine = HashSet::new();
    for id in spine {
        control.check()?;
        if !seen_spine.insert(id.clone()) {
            return Err(Error::invalid("duplicate EPUB spine id"));
        }
        let (href, media) = manifest
            .get(&id)
            .ok_or_else(|| Error::invalid("EPUB spine references missing manifest item"))?;
        if !matches!(media.as_str(), "application/xhtml+xml" | "text/html") {
            return Err(Error::new(
                "unsupported_format",
                "EPUB spine contains non-XHTML item",
            ));
        }
        let path = archive_href(base, href)?;
        let source = zip_text(&mut zip, &path, &mut decompressed_bytes)?;
        let (text, roles) = html_blocks(&source)?;
        units.push(Unit {
            source_id: format!("spine:{}", id),
            text,
            page: None,
            path: Some(path),
            roles,
            lines: Vec::new(),
        });
    }
    Ok(units)
}
/// Resolve an EPUB URI against its package directory, never the host filesystem.
fn archive_href(base: &Path, href: &str) -> Result<String> {
    let href = href.split('#').next().unwrap_or(href);
    let mut decoded = Vec::new();
    let bytes = href.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let pair = bytes
                .get(i + 1..i + 3)
                .ok_or_else(|| Error::invalid("invalid EPUB URI escape"))?;
            let hex =
                std::str::from_utf8(pair).map_err(|_| Error::invalid("invalid EPUB URI escape"))?;
            decoded.push(
                u8::from_str_radix(hex, 16)
                    .map_err(|_| Error::invalid("invalid EPUB URI escape"))?,
            );
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    let decoded =
        String::from_utf8(decoded).map_err(|_| Error::invalid("EPUB URI is not UTF-8"))?;
    if decoded.starts_with('/') || decoded.contains([':', '\\', '\0', '?']) {
        return Err(Error::invalid("external or unsafe EPUB URI"));
    }
    let mut parts = base
        .components()
        .map(|p| p.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    for part in decoded.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Err(Error::invalid("EPUB URI escapes archive root"));
                }
            }
            part => parts.push(part.to_owned()),
        }
    }
    let path = parts.join("/");
    safe_path(&path)?;
    Ok(path)
}
fn safe_path(path: &str) -> Result<()> {
    if path.is_empty()
        || path.contains('\\')
        || path.contains([':', '\0'])
        || Path::new(path)
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(Error::invalid("unsafe archive path"));
    }
    Ok(())
}
fn zip_text(
    zip: &mut zip::ZipArchive<Cursor<&[u8]>>,
    path: &str,
    total_decompressed: &mut usize,
) -> Result<String> {
    let f = zip
        .by_name(path)
        .map_err(|_| Error::invalid("missing EPUB ZIP member"))?;
    let remaining = MAX_BYTES.saturating_sub(*total_decompressed);
    let cap = remaining.min(MAX_ZIP_MEMBER_BYTES);
    let mut bytes = Vec::new();
    f.take((cap + 1) as u64).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_ZIP_MEMBER_BYTES {
        return Err(Error::limit("ZIP member exceeds 8 MiB"));
    }
    *total_decompressed = total_decompressed
        .checked_add(bytes.len())
        .ok_or_else(|| Error::limit("EPUB expanded size exceeds bounds"))?;
    if *total_decompressed > MAX_BYTES {
        return Err(Error::limit("EPUB expanded size exceeds bounds"));
    }
    String::from_utf8(bytes).map_err(|_| Error::invalid("EPUB XML is not UTF-8"))
}
type Tag = (String, HashMap<String, String>);
fn xml_tags(text: &str) -> Result<Vec<Tag>> {
    let mut reader = Reader::from_str(text);
    let mut tags = Vec::new();
    let mut tag_count = 0usize;
    let mut depth = 0usize;
    let mut roots = 0usize;
    loop {
        match reader.read_event() {
            Ok(event @ (Event::Start(_) | Event::Empty(_))) => {
                let (e, opens) = match &event {
                    Event::Start(e) => (e, true),
                    Event::Empty(e) => (e, false),
                    _ => unreachable!(),
                };
                if depth == 0 {
                    roots += 1;
                    if roots > 1 {
                        return Err(Error::invalid("EPUB XML has multiple roots"));
                    }
                }
                if opens {
                    depth += 1;
                    if depth > 256 {
                        return Err(Error::limit("EPUB XML nesting exceeds 256"));
                    }
                }
                if matches!(e.name().as_ref(), b"!DOCTYPE") {
                    return Err(Error::invalid("DTD is unsupported"));
                }
                let name = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                let mut attrs = HashMap::new();
                for a in e.attributes() {
                    let a = a.map_err(|_| Error::invalid("malformed XML attribute"))?;
                    attrs.insert(
                        String::from_utf8_lossy(a.key.as_ref()).into_owned(),
                        a.decode_and_unescape_value(reader.decoder())
                            .map_err(|_| Error::invalid("invalid XML attribute"))?
                            .into_owned(),
                    );
                }
                tags.push((name, attrs));
                tag_count += 1;
                if tag_count > 20000 {
                    return Err(Error::limit("XML tag limit exceeded"));
                }
            }
            Ok(Event::DocType(_)) => return Err(Error::invalid("DTD is unsupported")),
            Ok(Event::End(_)) => {
                depth = depth
                    .checked_sub(1)
                    .ok_or_else(|| Error::invalid("unmatched EPUB XML end tag"))?;
            }
            Ok(Event::Eof) => {
                if depth != 0 || roots != 1 {
                    return Err(Error::invalid("incomplete EPUB XML"));
                }
                break;
            }
            Ok(Event::Text(t)) if depth == 0 && !t.as_ref().iter().all(u8::is_ascii_whitespace) => {
                return Err(Error::invalid("text outside EPUB XML root"));
            }
            Err(_) => return Err(Error::invalid("malformed EPUB XML")),
            _ => {}
        }
    }
    Ok(tags)
}

#[cfg(test)]
mod pdf_writer_tests {
    use super::*;
    use std::io::Write;
    #[test]
    fn byte_budget_rejects_before_extending_retained_output() {
        let mut writer = PdfTextWriter {
            text: Vec::new(),
            limit: 5,
            cancelled: &|| false,
            failure: None,
        };
        writer.write_all("éé".as_bytes()).unwrap();
        assert!(writer.write_all("é".as_bytes()).is_err());
        assert_eq!(writer.text, "éé".as_bytes());
        let error = writer.failure.unwrap();
        assert_eq!(error.code, "resource_exhausted");
        assert!(error.message.contains("6 bytes"));
        assert!(error.message.contains("limit 5"));
    }
}
