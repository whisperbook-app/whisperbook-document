//! Bounded, offline document extraction (Contracts v2.0).
//!
//! - Character encoding fallback (`encoding_rs`: UTF-8 -> UTF-16 BOM -> HTML charset / Windows-1252).
//! - EPUB reading order follows the package spine, separating non-spine binary assets from the
//!   32 MiB text decompression budget, extracting OPF metadata (`dc:title`, `dc:creator`, cover
//!   image), EPUB 3 NAV / EPUB 2 NCX TOC titles, inline `<i>`/`<em>`/`<b>`/`<strong>` styles, and
//!   skipping image-only cover spine items with a `QualityObservation`.
//! - PDF extraction fixes flipped-Y/rotated matrix `NaN`s in layout geometry, extracts Info
//!   `/Title`/`/Author` and `/Outlines` chapter titles via `lopdf`, and emits live batch progress.
use quick_xml::{Reader, events::Event};
use scraper::{Html, Selector};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    io::{Cursor, Read},
    path::{Component, Path},
    rc::Rc,
};
use whisperbook_wire::{
    ByteRange, CancellationToken, DEFAULT_MAX_OBJECT_BYTES, QualityObservation, QualitySeverity,
    Result, StyleRange, TextStyle, WireError,
};

pub const MAX_TEXT_BYTES: usize = DEFAULT_MAX_OBJECT_BYTES;
pub const MAX_COVER_BYTES: usize = 8 * 1024 * 1024;
const MAX_ZIP_MEMBER_BYTES: usize = 8 * 1024 * 1024;
const MAX_ZIP_ENTRIES: usize = 4096;

/// Live batch progress reported during multi-page extraction (e.g. PDF).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    pub phase: &'static str,
    pub completed_pages: usize,
    pub total_pages: usize,
    pub extracted_bytes: usize,
    pub batch_pages: usize,
    pub batch_bytes: usize,
}

/// Extracted binary cover image (EPUB).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedCover {
    pub media_type: String,
    pub bytes: Vec<u8>,
}

/// Chapter title hint derived from EPUB TOC (NAV/NCX) or PDF `/Outlines`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TocEntry {
    pub source_id: String,
    pub title: String,
    /// Optional UTF-8 byte offset within the unit's extracted text (e.g. EPUB `#fragment` anchor).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub byte_offset: Option<u64>,
}

/// Complete result of extracting one source document.
#[derive(Debug, Clone)]
pub struct ExtractedDocument {
    pub units: Vec<Unit>,
    pub title: Option<String>,
    pub author: Option<String>,
    pub cover: Option<ExtractedCover>,
    pub toc: Vec<TocEntry>,
    pub observations: Vec<QualityObservation>,
}

#[derive(Debug, Clone)]
pub struct Unit {
    pub source_id: String,
    pub text: String,
    pub page: Option<u32>,
    pub path: Option<String>,
    /// Roles reference exact UTF-8 byte ranges in this unit's extracted text.
    pub roles: Vec<(std::ops::Range<usize>, String)>,
    /// Inline typographic style ranges (`italic` / `bold`) in this unit's extracted text.
    pub style_ranges: Vec<StyleRange>,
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

/// Work batches do not change the single global source coordinate stream.
pub const PDF_BATCH_PAGES: usize = 32;
pub const PDF_BATCH_BYTES: usize = 1024 * 1024;

/// Normalize an extracted book title or author to single-line trimmed UTF-8 (<= 300 chars).
pub fn sanitize_metadata_field(raw: &str) -> Option<String> {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    let truncated: String = collapsed.chars().take(300).collect();
    let trimmed = truncated.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// Decode text bytes with UTF-8 fast path and `encoding_rs` fallback:
/// UTF-8 -> UTF-16LE/BE BOM -> HTML/XML declared charset -> Windows-1252.
///
/// Exact UTF-8 input without a BOM is returned unchanged so `text/plain` exact-byte identity holds.
pub fn decode_text_bytes(bytes: &[u8], is_markup: bool) -> (String, Option<QualityObservation>) {
    if let Ok(utf8) = std::str::from_utf8(bytes) {
        if let Some(stripped) = utf8.strip_prefix('\u{feff}')
            && is_markup
        {
            return (stripped.to_owned(), None);
        }
        return (utf8.to_owned(), None);
    }

    if let Some((enc, bom_len)) = encoding_rs::Encoding::for_bom(bytes) {
        let (decoded, _, had_errors) = enc.decode(&bytes[bom_len..]);
        let obs = QualityObservation {
            code: "encoding_fallback".into(),
            message: format!(
                "decoded {} text via BOM ({}){}",
                if is_markup { "markup" } else { "plain" },
                enc.name(),
                if had_errors { " with replacements" } else { "" }
            ),
            severity: QualitySeverity::Info,
        };
        return (decoded.into_owned(), Some(obs));
    }

    let declared = if is_markup {
        sniff_markup_charset(bytes)
    } else {
        None
    };
    let enc = declared.unwrap_or(encoding_rs::WINDOWS_1252);
    let (decoded, _, had_errors) = enc.decode(bytes);
    let obs = QualityObservation {
        code: "encoding_fallback".into(),
        message: format!(
            "decoded non-UTF-8 input using {}{}",
            enc.name(),
            if had_errors { " with replacements" } else { "" }
        ),
        severity: QualitySeverity::Info,
    };
    (decoded.into_owned(), Some(obs))
}

fn sniff_markup_charset(bytes: &[u8]) -> Option<&'static encoding_rs::Encoding> {
    let head = &bytes[..bytes.len().min(2048)];
    let lower = String::from_utf8_lossy(head).to_ascii_lowercase();
    for needle in ["charset=", "encoding="] {
        if let Some(pos) = lower.find(needle) {
            let rest = &lower[pos + needle.len()..];
            let rest = rest.trim_start_matches([' ', '"', '\'']);
            let label: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
                .collect();
            if let Some(enc) = encoding_rs::Encoding::for_label(label.as_bytes()) {
                return Some(enc);
            }
        }
    }
    None
}

pub fn extract(bytes: &[u8], media: &str) -> Result<Vec<Unit>> {
    extract_document(bytes, media, &CancellationToken::new(), &mut |_| {}).map(|doc| doc.units)
}

pub fn extract_document(
    bytes: &[u8],
    media: &str,
    cancel: &CancellationToken,
    on_progress: &mut dyn FnMut(Progress),
) -> Result<ExtractedDocument> {
    cancel.check()?;
    if bytes.len() > MAX_TEXT_BYTES {
        return Err(WireError::resource_exhausted("source exceeds 32 MiB"));
    }
    match media {
        "text/plain" => {
            let (text, obs) = decode_text_bytes(bytes, false);
            let mut observations = Vec::new();
            if let Some(o) = obs {
                observations.push(o);
            }
            Ok(ExtractedDocument {
                units: vec![Unit {
                    source_id: "content".into(),
                    text,
                    page: None,
                    path: None,
                    roles: Vec::new(),
                    style_ranges: Vec::new(),
                    lines: Vec::new(),
                }],
                title: None,
                author: None,
                cover: None,
                toc: Vec::new(),
                observations,
            })
        }
        "text/html" | "application/xhtml+xml" => {
            let (decoded, obs) = decode_text_bytes(bytes, true);
            let parsed = html_blocks(&decoded)?;
            let mut observations = Vec::new();
            if let Some(o) = obs {
                observations.push(o);
            }
            Ok(ExtractedDocument {
                units: vec![Unit {
                    source_id: "content".into(),
                    text: parsed.text,
                    page: None,
                    path: None,
                    roles: parsed.roles,
                    style_ranges: parsed.style_ranges,
                    lines: Vec::new(),
                }],
                title: parsed.title,
                author: parsed.author,
                cover: None,
                toc: Vec::new(),
                observations,
            })
        }
        "application/epub+zip" => epub(bytes, cancel),
        "application/pdf" => pdf(bytes, cancel, on_progress),
        _ => Err(WireError::unsupported(
            "supported media: text/plain, text/html, application/xhtml+xml, application/epub+zip, application/pdf",
        )),
    }
}

fn pdf(
    bytes: &[u8],
    cancel: &CancellationToken,
    on_progress: &mut dyn FnMut(Progress),
) -> Result<ExtractedDocument> {
    // Convert any unchecked malformed-PDF panics in upstream pdf-extract into a typed failure.
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pdf_inner(bytes, cancel, on_progress)
    }))
    .unwrap_or_else(|_| {
        Err(WireError::unsupported(
            "PDF parser rejected malformed page data",
        ))
    })
}

fn pdf_inner(
    bytes: &[u8],
    cancel: &CancellationToken,
    on_progress: &mut dyn FnMut(Progress),
) -> Result<ExtractedDocument> {
    cancel.check()?;
    let mut doc = pdf_extract::Document::load_mem(bytes)
        .map_err(|_| WireError::unsupported("PDF parsing failed"))?;
    if doc.is_encrypted() {
        doc.decrypt("")
            .map_err(|_| WireError::unsupported("PDF requires a password"))?;
    }
    cancel.check()?;

    let (title, author, toc) = extract_pdf_metadata_and_outlines(bytes);

    let pages = doc.get_pages();
    let total_pages = pages.len();
    let mut units = Vec::new();
    let mut extracted_bytes = 0usize;
    let mut batch_pages = 0usize;
    let mut batch_bytes = 0usize;
    let mut any_text = false;
    let mut page_lines = Vec::new();
    on_progress(Progress {
        phase: "pdf_extract",
        completed_pages: 0,
        total_pages,
        extracted_bytes: 0,
        batch_pages: 0,
        batch_bytes: 0,
    });
    for page in pages.keys().copied() {
        cancel.check()?;
        let separator = usize::from(!units.is_empty());
        let remaining = MAX_TEXT_BYTES
            .checked_sub(extracted_bytes + separator)
            .ok_or_else(|| {
                WireError::resource_exhausted(format!(
                    "PDF source text requires at least {} bytes; limit {}",
                    extracted_bytes + separator,
                    MAX_TEXT_BYTES
                ))
            })?;
        let writer = Rc::new(RefCell::new(PdfTextWriter {
            text: Vec::new(),
            limit: remaining.min(PDF_BATCH_BYTES),
            cancel: cancel.clone(),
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
            WireError::unsupported(format!(
                "PDF extraction failed on page {page} of {total_pages}"
            ))
        })?;
        let text = String::from_utf8(std::mem::take(&mut writer.text))
            .map_err(|_| WireError::invalid_input("PDF extractor returned invalid UTF-8"))?;
        drop(writer);
        page_lines.push(lines);
        if batch_pages > 0
            && (batch_pages == PDF_BATCH_PAGES || batch_bytes + text.len() > PDF_BATCH_BYTES)
        {
            on_progress(Progress {
                phase: "pdf_extract",
                completed_pages: units.len(),
                total_pages,
                extracted_bytes,
                batch_pages,
                batch_bytes,
            });
            batch_pages = 0;
            batch_bytes = 0;
            cancel.check()?;
        }
        any_text |= !text.trim().is_empty();
        extracted_bytes += separator + text.len();
        batch_pages += 1;
        batch_bytes += text.len();
        units.push(Unit {
            source_id: format!("page-{page}"),
            text,
            page: Some(page),
            path: None,
            roles: Vec::new(),
            style_ranges: Vec::new(),
            lines: Vec::new(),
        });
        if batch_pages == PDF_BATCH_PAGES || batch_bytes == PDF_BATCH_BYTES {
            on_progress(Progress {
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
        on_progress(Progress {
            phase: "pdf_extract",
            completed_pages: units.len(),
            total_pages,
            extracted_bytes,
            batch_pages,
            batch_bytes,
        });
    }
    cancel.check()?;
    if !any_text {
        return Err(WireError::unsupported(
            "PDF has no extractable text; OCR is not implemented",
        ));
    }
    let layouts = line_layouts(&page_lines, &units);
    for (unit, lines) in units.iter_mut().zip(layouts) {
        unit.lines = lines;
    }
    Ok(ExtractedDocument {
        units,
        title,
        author,
        cover: None,
        toc,
        observations: Vec::new(),
    })
}

/// Extract optional `/Title`, `/Author`, and top-level `/Outlines` from a PDF using `lopdf`.
fn extract_pdf_metadata_and_outlines(
    bytes: &[u8],
) -> (Option<String>, Option<String>, Vec<TocEntry>) {
    let Ok(mut doc) = lopdf::Document::load_mem(bytes) else {
        return (None, None, Vec::new());
    };
    if doc.is_encrypted() && doc.decrypt("").is_err() {
        return (None, None, Vec::new());
    }

    let mut title = None;
    let mut author = None;
    if let Ok(info_obj) = doc.trailer.get(b"Info")
        && let Ok(info_dict) = deref_dict(&doc, info_obj)
    {
        if let Ok(val) = info_dict.get(b"Title") {
            title = pdf_string(&doc, val).and_then(|s| sanitize_metadata_field(&s));
        }
        if let Ok(val) = info_dict.get(b"Author") {
            author = pdf_string(&doc, val).and_then(|s| sanitize_metadata_field(&s));
        }
    }

    let page_id_to_num: HashMap<lopdf::ObjectId, u32> = doc
        .get_pages()
        .into_iter()
        .map(|(num, id)| (id, num))
        .collect();
    let named_dests = collect_pdf_named_dests(&doc);

    let mut toc = Vec::new();
    let mut seen_pages = HashSet::new();
    if let Ok(catalog) = doc.catalog()
        && let Ok(outlines_obj) = catalog.get(b"Outlines")
        && let Ok(outlines_dict) = deref_dict(&doc, outlines_obj)
        && let Ok(first_obj) = outlines_dict.get(b"First").cloned()
    {
        let mut visited_ids = HashSet::new();
        let mut budget = 4096usize;
        walk_pdf_outline_level(
            &doc,
            first_obj,
            0,
            &page_id_to_num,
            &named_dests,
            &mut visited_ids,
            &mut seen_pages,
            &mut toc,
            &mut budget,
        );
    }

    (title, author, toc)
}

#[allow(clippy::too_many_arguments)]
fn walk_pdf_outline_level(
    doc: &lopdf::Document,
    mut curr_obj: lopdf::Object,
    depth: usize,
    page_id_to_num: &HashMap<lopdf::ObjectId, u32>,
    named_dests: &HashMap<Vec<u8>, lopdf::Object>,
    visited_ids: &mut HashSet<lopdf::ObjectId>,
    seen_pages: &mut HashSet<u32>,
    toc: &mut Vec<TocEntry>,
    budget: &mut usize,
) {
    if depth > 64 {
        return;
    }
    while *budget > 0 {
        *budget -= 1;
        if let Ok(oid) = curr_obj.as_reference()
            && !visited_ids.insert(oid)
        {
            break;
        }
        let Ok(item) = deref_dict(doc, &curr_obj) else {
            break;
        };
        if let Ok(title_obj) = item.get(b"Title")
            && let Some(item_title) =
                pdf_string(doc, title_obj).and_then(|s| sanitize_metadata_field(&s))
            && let Some(page_num) = resolve_outline_page(doc, item, page_id_to_num, named_dests)
            && seen_pages.insert(page_num)
        {
            toc.push(TocEntry {
                source_id: format!("page-{page_num}"),
                title: item_title,
                byte_offset: None,
            });
        }
        // Always descend into nested child outlines (omnibus books / part -> chapter trees).
        if let Ok(child_first) = item.get(b"First").cloned() {
            walk_pdf_outline_level(
                doc,
                child_first,
                depth + 1,
                page_id_to_num,
                named_dests,
                visited_ids,
                seen_pages,
                toc,
                budget,
            );
        }
        match item.get(b"Next") {
            Ok(next) => curr_obj = next.clone(),
            Err(_) => break,
        }
    }
}

fn deref_dict<'a>(
    doc: &'a lopdf::Document,
    obj: &'a lopdf::Object,
) -> std::result::Result<&'a lopdf::Dictionary, ()> {
    match obj {
        lopdf::Object::Dictionary(d) => Ok(d),
        lopdf::Object::Reference(id) => doc
            .get_object(*id)
            .ok()
            .and_then(|o| o.as_dict().ok())
            .ok_or(()),
        _ => Err(()),
    }
}

fn pdf_string(doc: &lopdf::Document, obj: &lopdf::Object) -> Option<String> {
    let resolved = match obj {
        lopdf::Object::Reference(id) => doc.get_object(*id).ok()?,
        other => other,
    };
    let bytes = resolved.as_str().ok()?;
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let u16s: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_be_bytes(*c))
            .collect();
        String::from_utf16(&u16s).ok()
    } else if bytes.starts_with(&[0xFF, 0xFE]) {
        let u16s: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        String::from_utf16(&u16s).ok()
    } else if let Ok(s) = std::str::from_utf8(bytes) {
        Some(s.to_owned())
    } else {
        let (decoded, _, _) = encoding_rs::WINDOWS_1252.decode(bytes);
        Some(decoded.into_owned())
    }
}

fn collect_pdf_named_dests(doc: &lopdf::Document) -> HashMap<Vec<u8>, lopdf::Object> {
    let mut map = HashMap::new();
    let Ok(catalog) = doc.catalog() else {
        return map;
    };
    // PDF 1.1: direct `/Dests` dictionary on catalog.
    if let Ok(dests_obj) = catalog.get(b"Dests")
        && let Ok(dests_dict) = deref_dict(doc, dests_obj)
    {
        for (k, v) in dests_dict.iter() {
            map.insert(k.clone(), v.clone());
        }
    }
    // PDF 1.2+: `/Names` -> `/Dests` name tree (`/Kids` and `/Names`).
    if let Ok(names_obj) = catalog.get(b"Names")
        && let Ok(names_dict) = deref_dict(doc, names_obj)
        && let Ok(dests_tree) = names_dict.get(b"Dests")
    {
        let mut visited = HashSet::new();
        let mut budget = 8192usize;
        collect_pdf_name_tree(doc, dests_tree, 0, &mut map, &mut visited, &mut budget);
    }
    map
}

fn collect_pdf_name_tree(
    doc: &lopdf::Document,
    node_obj: &lopdf::Object,
    depth: usize,
    out: &mut HashMap<Vec<u8>, lopdf::Object>,
    visited: &mut HashSet<lopdf::ObjectId>,
    budget: &mut usize,
) {
    if depth > 64 || *budget == 0 {
        return;
    }
    if let Ok(oid) = node_obj.as_reference()
        && !visited.insert(oid)
    {
        return;
    }
    let Ok(node) = deref_dict(doc, node_obj) else {
        return;
    };
    if let Ok(names_val) = node.get(b"Names") {
        let resolved = match names_val {
            lopdf::Object::Reference(id) => doc.get_object(*id).ok(),
            other => Some(other),
        };
        if let Some(lopdf::Object::Array(arr)) = resolved {
            for pair in arr.chunks_exact(2) {
                if *budget == 0 {
                    return;
                }
                *budget -= 1;
                let key = match &pair[0] {
                    lopdf::Object::Reference(id) => doc.get_object(*id).ok(),
                    other => Some(other),
                };
                if let Some(k) = key.and_then(|o| o.as_str().ok()) {
                    out.entry(k.to_vec()).or_insert_with(|| pair[1].clone());
                }
            }
        }
    }
    if let Ok(kids_val) = node.get(b"Kids") {
        let resolved = match kids_val {
            lopdf::Object::Reference(id) => doc.get_object(*id).ok(),
            other => Some(other),
        };
        if let Some(lopdf::Object::Array(kids)) = resolved {
            for kid in kids {
                if *budget == 0 {
                    return;
                }
                collect_pdf_name_tree(doc, kid, depth + 1, out, visited, budget);
            }
        }
    }
}

fn resolve_outline_page(
    doc: &lopdf::Document,
    item: &lopdf::Dictionary,
    pages: &HashMap<lopdf::ObjectId, u32>,
    named_dests: &HashMap<Vec<u8>, lopdf::Object>,
) -> Option<u32> {
    if let Ok(dest) = item.get(b"Dest") {
        return resolve_dest_page(doc, dest, pages, named_dests);
    }
    if let Ok(action_obj) = item.get(b"A")
        && let Ok(action) = deref_dict(doc, action_obj)
        && let Ok(d) = action.get(b"D")
    {
        return resolve_dest_page(doc, d, pages, named_dests);
    }
    None
}

fn resolve_dest_page(
    doc: &lopdf::Document,
    dest: &lopdf::Object,
    pages: &HashMap<lopdf::ObjectId, u32>,
    named_dests: &HashMap<Vec<u8>, lopdf::Object>,
) -> Option<u32> {
    let resolved = match dest {
        lopdf::Object::Reference(id) => doc.get_object(*id).ok()?,
        other => other,
    };
    match resolved {
        lopdf::Object::Array(arr) => {
            let first = arr.first()?;
            if let Ok(page_id) = first.as_reference() {
                pages.get(&page_id).copied()
            } else if let Ok(idx) = first.as_i64()
                && idx >= 0
            {
                Some((idx as u32) + 1)
            } else {
                None
            }
        }
        lopdf::Object::Name(name) => {
            let target = named_dests.get(name)?;
            resolve_dest_page(doc, target, pages, named_dests)
        }
        lopdf::Object::String(name, _) => {
            let target = named_dests.get(name)?;
            resolve_dest_page(doc, target, pages, named_dests)
        }
        lopdf::Object::Dictionary(d) => {
            let target = d.get(b"D").ok()?;
            resolve_dest_page(doc, target, pages, named_dests)
        }
        _ => None,
    }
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

/// Compute sign-invariant effective font size and horizontal glyph advance from a PDF text
/// rendering matrix, avoiding `NaN` on flipped-Y (`m22 < 0`) or rotated matrices.
pub(crate) fn effective_glyph_metrics(
    m11: f64,
    m12: f64,
    m21: f64,
    m22: f64,
    font_size: f64,
    width: f64,
) -> Option<(f64, f64)> {
    let fs = font_size.abs();
    if !fs.is_finite() || fs == 0.0 || !width.is_finite() {
        return None;
    }
    let det = (m11 * m22 - m12 * m21).abs();
    let scale = if det.is_finite() && det > 0.0 {
        det.sqrt()
    } else {
        m11.hypot(m12).max(m21.hypot(m22))
    };
    let size = fs * scale;
    let horiz = m11.hypot(m12);
    let advance = if horiz.is_finite() && horiz > 0.0 {
        width * fs * horiz
    } else {
        width * size
    };
    if size.is_finite() && size > 0.0 && advance.is_finite() {
        Some((size, advance))
    } else {
        None
    }
}

struct SharedWriter(Rc<RefCell<PdfTextWriter>>);
impl std::io::Write for SharedWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().write(bytes)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct LineRecorder<'w> {
    inner: pdf_extract::PlainTextOutput<&'w mut dyn std::io::Write>,
    text: Rc<RefCell<PdfTextWriter>>,
    lines: Vec<LineGeometry>,
    open: Option<LineGeometry>,
}

impl<'w> LineRecorder<'w> {
    fn new(
        inner: pdf_extract::PlainTextOutput<&'w mut dyn std::io::Write>,
        text: Rc<RefCell<PdfTextWriter>>,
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

impl pdf_extract::OutputDev for LineRecorder<'_> {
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
        // Guard upstream `pdf-extract::PlainTextOutput`, which computes `sqrt(vx * vy)` and
        // produces `NaN` (dropping all line breaks/spaces) on flipped-Y (`m22 < 0`) or rotated PDFs.
        let raw_area = (font_size * trm.m11 + font_size * trm.m21)
            * (font_size * trm.m12 + font_size * trm.m22);
        let metrics = effective_glyph_metrics(trm.m11, trm.m12, trm.m21, trm.m22, font_size, width);
        if (!raw_area.is_finite() || raw_area <= 0.0)
            && let Some((size, _)) = metrics
        {
            let fs = font_size.abs();
            let scale = size / fs;
            let mut safe_trm = *trm;
            safe_trm.m11 = scale;
            safe_trm.m12 = 0.0;
            safe_trm.m21 = 0.0;
            safe_trm.m22 = scale;
            self.inner
                .output_character(&safe_trm, width, spacing, fs, char)?;
        } else {
            self.inner
                .output_character(trm, width, spacing, font_size, char)?;
        }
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
        if let Some(at) = first_break {
            self.close(before + at);
        }
        let line = self.open.get_or_insert(LineGeometry {
            range: line_start..after,
            left: f64::NAN,
            right: f64::NAN,
            size: f64::NAN,
        });
        if !char.trim().is_empty()
            && let Some((size, advance)) = metrics
        {
            let start = trm.m31;
            let end = start + advance;
            if start.is_finite() && end.is_finite() {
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

type PageMargins = (Option<i64>, Option<i64>);
type MarginPicker = fn(&PageMargins) -> Option<i64>;

fn line_layouts(pages: &[Vec<LineGeometry>], units: &[Unit]) -> Vec<Vec<LineLayout>> {
    let margins: Vec<PageMargins> = pages.iter().map(|lines| page_margins(lines)).collect();
    let parity = |unit: &Unit| unit.page.unwrap_or(0) % 2;
    let typical = |side: Option<u32>, pick: MarginPicker| {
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
    let sides = |pick: MarginPicker| {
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

struct PdfTextWriter {
    text: Vec<u8>,
    limit: usize,
    cancel: CancellationToken,
    failure: Option<WireError>,
}

impl std::io::Write for PdfTextWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let attempted = self.text.len().saturating_add(bytes.len());
        let error = match self.cancel.check() {
            Err(e) => Some(e),
            Ok(()) if attempted > self.limit => Some(WireError::resource_exhausted(format!(
                "PDF page/batch text requires at least {attempted} bytes; remaining page/batch limit {} bytes (document limit {MAX_TEXT_BYTES})",
                self.limit
            ))),
            Ok(()) => None,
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
    html_blocks(input).map(|p| p.text)
}

type RoleSpans = Vec<(std::ops::Range<usize>, String)>;

struct HtmlParsed {
    text: String,
    roles: RoleSpans,
    style_ranges: Vec<StyleRange>,
    anchors: HashMap<String, usize>,
    title: Option<String>,
    author: Option<String>,
}

fn html_blocks(input: &str) -> Result<HtmlParsed> {
    let parsed = html_blocks_allow_empty(input, false)?;
    if parsed.text.trim().is_empty() {
        return Err(WireError::unsupported(
            "HTML has no readable text; scripts and images are not extracted",
        ));
    }
    Ok(parsed)
}

fn html_blocks_allow_empty(input: &str, epub_spine: bool) -> Result<HtmlParsed> {
    let doc = Html::parse_document(input);
    let title_sel = Selector::parse("head > title").unwrap();
    let title = doc
        .select(&title_sel)
        .next()
        .and_then(|e| sanitize_metadata_field(&e.text().collect::<String>()));
    let meta_sel = Selector::parse("meta[name=author], meta[name=Author]").unwrap();
    let author = doc
        .select(&meta_sel)
        .next()
        .and_then(|e| e.value().attr("content"))
        .and_then(sanitize_metadata_field);

    let fallback = Selector::parse("body").unwrap();
    let root = if epub_spine {
        // EPUB spine files hold book chapters directly under <body>; never drop sibling
        // <article> chapters inside a multi-chapter spine file.
        doc.select(&fallback)
            .next()
            .unwrap_or_else(|| doc.root_element())
    } else {
        let main_sel = Selector::parse("main, [role=main]").unwrap();
        let article_sel = Selector::parse("article").unwrap();
        let main_root = doc
            .select(&main_sel)
            .max_by_key(|e| e.text().map(str::len).sum::<usize>());
        let articles: Vec<_> = doc.select(&article_sel).collect();
        main_root
            .or_else(|| (articles.len() == 1).then(|| articles[0]))
            .or_else(|| doc.select(&fallback).next())
            .unwrap_or_else(|| doc.root_element())
    };
    let mut output = HtmlOutput::default();
    walk_html(root, HtmlScope::None, 0, &mut output)?;
    output.flush();
    Ok(HtmlParsed {
        text: output.text,
        roles: output.roles,
        style_ranges: coalesce_styles(output.style_ranges),
        anchors: output.anchors,
        title,
        author,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HtmlScope {
    None,
    Note,
    Header,
    Furniture,
    Heading,
}

impl HtmlScope {
    fn as_role(self) -> Option<&'static str> {
        match self {
            HtmlScope::None => None,
            HtmlScope::Note => Some("note"),
            HtmlScope::Header | HtmlScope::Furniture => Some("furniture"),
            HtmlScope::Heading => Some("heading"),
        }
    }
}

#[derive(Debug, Clone)]
struct OpenStyle {
    style: TextStyle,
    start: Option<usize>,
    end: usize,
}

#[derive(Default)]
struct HtmlOutput {
    text: String,
    pending: String,
    pending_space: bool,
    role: Option<String>,
    roles: RoleSpans,
    pending_styles: Vec<StyleRange>,
    active_styles: Vec<OpenStyle>,
    style_ranges: Vec<StyleRange>,
    pending_anchors: Vec<(String, usize)>,
    anchors: HashMap<String, usize>,
}

impl HtmlOutput {
    fn push_text(&mut self, s: &str) {
        for c in s.chars() {
            if c.is_whitespace() {
                if !self.pending.is_empty() {
                    self.pending_space = true;
                }
            } else {
                if self.pending_space {
                    self.pending.push(' ');
                    self.pending_space = false;
                }
                let start = self.pending.len();
                self.pending.push(c);
                let end = self.pending.len();
                for st in &mut self.active_styles {
                    if st.start.is_none() {
                        st.start = Some(start);
                    }
                    st.end = end;
                }
            }
        }
    }

    fn push_space(&mut self) {
        if !self.pending.is_empty() {
            self.pending_space = true;
        }
    }

    fn open_style(&mut self, style: TextStyle) {
        self.active_styles.push(OpenStyle {
            style,
            start: None,
            end: 0,
        });
    }

    fn close_style(&mut self) {
        if let Some(st) = self.active_styles.pop()
            && let Some(start) = st.start
            && start < st.end
        {
            self.pending_styles.push(StyleRange {
                range: ByteRange {
                    start: start as u64,
                    end: st.end as u64,
                },
                style: st.style,
            });
        }
    }

    fn flush(&mut self) {
        self.pending_space = false;
        if self.pending.is_empty() {
            self.pending_styles.clear();
            for st in &mut self.active_styles {
                st.start = None;
                st.end = 0;
            }
            return;
        }
        // Snapshot any still-open styles spanning this block boundary, then reset for next block.
        for st in &mut self.active_styles {
            if let Some(start) = st.start
                && start < st.end
            {
                self.pending_styles.push(StyleRange {
                    range: ByteRange {
                        start: start as u64,
                        end: st.end as u64,
                    },
                    style: st.style,
                });
            }
            st.start = None;
            st.end = 0;
        }

        if !self.text.is_empty() {
            self.text.push_str("\n\n");
        }
        let block_start = self.text.len();
        for (anchor_id, inline_off) in self.pending_anchors.drain(..) {
            self.anchors
                .entry(anchor_id)
                .or_insert(block_start + inline_off);
        }
        self.text.push_str(&self.pending);
        let block_end = self.text.len();
        self.pending.clear();

        if let Some(role) = &self.role {
            self.roles.push((block_start..block_end, role.clone()));
        }
        for mut sr in self.pending_styles.drain(..) {
            sr.range.start += block_start as u64;
            sr.range.end += block_start as u64;
            self.style_ranges.push(sr);
        }
    }
}

pub(crate) fn coalesce_styles(mut styles: Vec<StyleRange>) -> Vec<StyleRange> {
    styles.retain(|s| s.range.start < s.range.end);
    styles.sort_by_key(|s| (s.range.start, s.range.end, style_rank(s.style)));
    let mut out: Vec<StyleRange> = Vec::with_capacity(styles.len());
    for s in styles {
        if let Some(last) = out.last_mut()
            && last.style == s.style
            && s.range.start <= last.range.end
        {
            last.range.end = last.range.end.max(s.range.end);
            continue;
        }
        out.push(s);
    }
    out
}

fn style_rank(style: TextStyle) -> u8 {
    match style {
        TextStyle::Italic => 0,
        TextStyle::Bold => 1,
    }
}

fn walk_html(
    el: scraper::ElementRef<'_>,
    inherited: HtmlScope,
    depth: usize,
    out: &mut HtmlOutput,
) -> Result<()> {
    if depth > 256 {
        return Err(WireError::resource_exhausted("HTML nesting exceeds 256"));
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
    let is_heading_tag = matches!(name, "h1" | "h2" | "h3" | "h4" | "h5" | "h6");
    let is_hard_furniture = kinds.iter().any(|k| {
        matches!(
            *k,
            "frontmatter" | "toc" | "titlepage" | "copyright-page" | "pagebreak"
        )
    }) || matches!(aria, "doc-toc" | "doc-pagebreak")
        || matches!(name, "nav" | "footer" | "table" | "aside");
    let scope = if inherited == HtmlScope::Furniture {
        HtmlScope::Furniture
    } else if kinds
        .iter()
        .any(|k| matches!(*k, "footnote" | "endnote" | "rearnote"))
        || matches!(aria, "doc-footnote" | "doc-endnote")
    {
        HtmlScope::Note
    } else if is_hard_furniture {
        HtmlScope::Furniture
    } else if is_heading_tag {
        // Headings inside <header> (standard EPUB 3 / HTML5 chapter headers) remain headings,
        // while headings inside frontmatter/toc/nav/footer/aside stay furniture above.
        HtmlScope::Heading
    } else if name == "header" {
        HtmlScope::Header
    } else {
        inherited
    };
    let role = scope.as_role();
    let inline_style = match name {
        "em" | "i" | "cite" => Some(TextStyle::Italic),
        "strong" | "b" => Some(TextStyle::Bold),
        _ => None,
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
    if let Some(id) = el.value().attr("id").filter(|s| !s.is_empty())
        && !out.anchors.contains_key(id)
    {
        out.pending_anchors.push((id.to_owned(), out.pending.len()));
    }
    if name == "a"
        && let Some(anchor_name) = el.value().attr("name").filter(|s| !s.is_empty())
        && !out.anchors.contains_key(anchor_name)
    {
        out.pending_anchors
            .push((anchor_name.to_owned(), out.pending.len()));
    }
    out.role = role.map(str::to_owned);
    if let Some(st) = inline_style {
        out.open_style(st);
    }
    if name == "br" {
        out.push_space();
    }
    if matches!(name, "td" | "th") {
        out.push_space();
    }
    for child in el.children() {
        if let Some(text) = child.value().as_text() {
            out.push_text(text);
        } else if let Some(child) = scraper::ElementRef::wrap(child) {
            walk_html(child, scope, depth + 1, out)?;
        }
        if out.text.len() + out.pending.len() > MAX_TEXT_BYTES {
            return Err(WireError::resource_exhausted("HTML output exceeds limit"));
        }
    }
    if inline_style.is_some() {
        out.close_style();
    }
    if block || changed {
        out.flush();
    }
    out.role = inherited.as_role().map(str::to_owned);
    Ok(())
}

#[derive(Debug, Clone)]
struct ManifestItem {
    href: String,
    media_type: String,
    properties: Vec<String>,
}

fn epub(bytes: &[u8], cancel: &CancellationToken) -> Result<ExtractedDocument> {
    cancel.check()?;
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|_| WireError::invalid_input("malformed EPUB ZIP"))?;
    if zip.len() > MAX_ZIP_ENTRIES {
        return Err(WireError::resource_exhausted("EPUB exceeds 4096 entries"));
    }
    // Validate archive paths, uniqueness, and zip-bomb ratios without charging non-spine
    // binary assets (cover art, illustrations, fonts) against the 32 MiB text budget!
    let mut names = HashSet::new();
    for i in 0..zip.len() {
        cancel.check()?;
        let file = zip
            .by_index(i)
            .map_err(|_| WireError::invalid_input("malformed ZIP entry"))?;
        safe_path(file.name())?;
        if !names.insert(file.name().to_owned()) {
            return Err(WireError::invalid_input("duplicate ZIP entry"));
        }
        if file.size() > 1024 * 1024 && file.size() / file.compressed_size().max(1) > 200 {
            return Err(WireError::resource_exhausted(
                "ZIP compression ratio exceeds 200",
            ));
        }
    }

    let mut decompressed_text_bytes = 0usize;
    let mut observations = Vec::new();
    let container = zip_text(
        &mut zip,
        "META-INF/container.xml",
        &mut decompressed_text_bytes,
        &mut observations,
    )?;
    let mut package = None;
    for (name, attrs) in xml_tags(&container)? {
        if name == "rootfile" {
            package = attrs.get("full-path").cloned();
            break;
        }
    }
    let package =
        package.ok_or_else(|| WireError::invalid_input("EPUB container has no rootfile"))?;
    safe_path(&package)?;
    let opf = zip_text(
        &mut zip,
        &package,
        &mut decompressed_text_bytes,
        &mut observations,
    )?;
    let (title, author, cover_meta_id) = parse_opf_metadata(&opf);

    let mut manifest: HashMap<String, ManifestItem> = HashMap::new();
    let mut spine = Vec::new();
    let mut spine_toc_id: Option<String> = None;
    for (name, attrs) in xml_tags(&opf)? {
        if name == "item" {
            if let (Some(id), Some(href), Some(media)) =
                (attrs.get("id"), attrs.get("href"), attrs.get("media-type"))
            {
                let props = attrs
                    .get("properties")
                    .map(|p| p.split_whitespace().map(str::to_owned).collect())
                    .unwrap_or_default();
                if manifest
                    .insert(
                        id.clone(),
                        ManifestItem {
                            href: href.clone(),
                            media_type: media.clone(),
                            properties: props,
                        },
                    )
                    .is_some()
                {
                    return Err(WireError::invalid_input("duplicate EPUB manifest id"));
                }
            }
        } else if name == "spine" {
            if let Some(toc_id) = attrs.get("toc") {
                spine_toc_id = Some(toc_id.clone());
            }
        } else if name == "itemref"
            && attrs.get("linear").map(String::as_str) != Some("no")
            && let Some(id) = attrs.get("idref")
        {
            spine.push(id.clone());
        }
    }
    if spine.is_empty() {
        return Err(WireError::invalid_input("EPUB has no linear spine"));
    }

    let base = Path::new(&package).parent().unwrap_or(Path::new(""));

    // Extract optional cover image (does not count toward text budget, bounded by MAX_COVER_BYTES).
    let cover = extract_epub_cover(&mut zip, base, &manifest, cover_meta_id.as_deref());

    // Extract optional ordered TOC entries preserving `#fragment` anchors (EPUB 3 nav preferred, else EPUB 2 NCX).
    let toc_items = extract_epub_toc(
        &mut zip,
        base,
        &manifest,
        spine_toc_id.as_deref(),
        &mut decompressed_text_bytes,
        &mut observations,
    );
    let mut toc_by_path: HashMap<&str, Vec<&EpubTocItem>> = HashMap::new();
    for item in &toc_items {
        toc_by_path
            .entry(item.path.as_str())
            .or_default()
            .push(item);
    }

    let mut units = Vec::new();
    let mut toc = Vec::new();
    let mut seen_spine = HashSet::new();
    for id in spine {
        cancel.check()?;
        if !seen_spine.insert(id.clone()) {
            return Err(WireError::invalid_input("duplicate EPUB spine id"));
        }
        let item = manifest.get(&id).ok_or_else(|| {
            WireError::invalid_input("EPUB spine references missing manifest item")
        })?;
        if !matches!(
            item.media_type.as_str(),
            "application/xhtml+xml" | "text/html"
        ) {
            return Err(WireError::unsupported("EPUB spine contains non-XHTML item"));
        }
        let path = archive_href(base, &item.href)?;
        let source = zip_text(
            &mut zip,
            &path,
            &mut decompressed_text_bytes,
            &mut observations,
        )?;
        let parsed = html_blocks_allow_empty(&source, true)?;
        if parsed.text.trim().is_empty() {
            observations.push(QualityObservation {
                code: "epub_empty_spine_item".into(),
                message: format!("skipped non-text spine item {path}"),
                severity: QualitySeverity::Info,
            });
            continue;
        }
        let source_id = format!("spine:{id}");
        if let Some(entries) = toc_by_path.get(path.as_str()) {
            let mut seen_offsets: HashSet<u64> = HashSet::new();
            for entry in entries {
                let resolved_offset = match entry.fragment.as_deref() {
                    Some(frag) => match parsed.anchors.get(frag) {
                        Some(&off) => Some(off as u64),
                        None if seen_offsets.is_empty() => None,
                        None => continue,
                    },
                    None => None,
                };
                let dedup_key = resolved_offset.unwrap_or(0);
                if seen_offsets.insert(dedup_key) {
                    toc.push(TocEntry {
                        source_id: source_id.clone(),
                        title: entry.title.clone(),
                        byte_offset: resolved_offset.filter(|&off| off > 0),
                    });
                }
            }
        }
        units.push(Unit {
            source_id,
            text: parsed.text,
            page: None,
            path: Some(path),
            roles: parsed.roles,
            style_ranges: parsed.style_ranges,
            lines: Vec::new(),
        });
    }
    if units.is_empty() {
        return Err(WireError::unsupported(
            "EPUB has no extractable readable text",
        ));
    }
    Ok(ExtractedDocument {
        units,
        title,
        author,
        cover,
        toc,
        observations,
    })
}

fn parse_opf_metadata(opf: &str) -> (Option<String>, Option<String>, Option<String>) {
    let mut reader = Reader::from_str(opf);
    let mut in_metadata = false;
    let mut active_field: Option<&'static str> = None;
    let mut buf = String::new();
    let mut title: Option<String> = None;
    let mut author: Option<String> = None;
    let mut cover_id: Option<String> = None;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let local = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if local == "metadata" {
                    in_metadata = true;
                } else if in_metadata {
                    match local.as_str() {
                        "title" if title.is_none() => {
                            active_field = Some("title");
                            buf.clear();
                        }
                        "creator" if author.is_none() => {
                            active_field = Some("creator");
                            buf.clear();
                        }
                        "meta" if cover_id.is_none() => {
                            let mut is_cover = false;
                            let mut content = None;
                            for a in e.attributes().flatten() {
                                let k = String::from_utf8_lossy(a.key.as_ref());
                                if let Ok(v) = a.decode_and_unescape_value(reader.decoder()) {
                                    if k == "name" && v.eq_ignore_ascii_case("cover") {
                                        is_cover = true;
                                    } else if k == "content" {
                                        content = Some(v.into_owned());
                                    }
                                }
                            }
                            if is_cover {
                                cover_id = content;
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::Empty(e)) if in_metadata => {
                let local = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if local == "meta" && cover_id.is_none() {
                    let mut is_cover = false;
                    let mut content = None;
                    for a in e.attributes().flatten() {
                        let k = String::from_utf8_lossy(a.key.as_ref());
                        if let Ok(v) = a.decode_and_unescape_value(reader.decoder()) {
                            if k == "name" && v.eq_ignore_ascii_case("cover") {
                                is_cover = true;
                            } else if k == "content" {
                                content = Some(v.into_owned());
                            }
                        }
                    }
                    if is_cover {
                        cover_id = content;
                    }
                }
            }
            Ok(Event::Text(t)) if active_field.is_some() => {
                if let Ok(text) = t.decode() {
                    buf.push_str(&text);
                }
            }
            Ok(Event::CData(t)) if active_field.is_some() => {
                if let Ok(text) = std::str::from_utf8(t.as_ref()) {
                    buf.push_str(text);
                }
            }
            Ok(Event::End(e)) => {
                let local = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if local == "metadata" {
                    in_metadata = false;
                    active_field = None;
                } else if active_field == Some("title") && local == "title" {
                    title = sanitize_metadata_field(&buf);
                    active_field = None;
                } else if active_field == Some("creator") && local == "creator" {
                    author = sanitize_metadata_field(&buf);
                    active_field = None;
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    (title, author, cover_id)
}

fn extract_epub_cover(
    zip: &mut zip::ZipArchive<Cursor<&[u8]>>,
    base: &Path,
    manifest: &HashMap<String, ManifestItem>,
    cover_meta_id: Option<&str>,
) -> Option<ExtractedCover> {
    let cover_item = manifest
        .values()
        .find(|item| item.properties.iter().any(|p| p == "cover-image"))
        .or_else(|| cover_meta_id.and_then(|id| manifest.get(id)))?;

    if !matches!(
        cover_item.media_type.as_str(),
        "image/jpeg" | "image/png" | "image/webp" | "image/gif"
    ) {
        return None;
    }
    let path = archive_href(base, &cover_item.href).ok()?;
    let file = zip.by_name(&path).ok()?;
    let mut bytes = Vec::new();
    file.take((MAX_COVER_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.is_empty() || bytes.len() > MAX_COVER_BYTES {
        return None;
    }
    Some(ExtractedCover {
        media_type: cover_item.media_type.clone(),
        bytes,
    })
}

#[derive(Debug, Clone)]
struct EpubTocItem {
    path: String,
    fragment: Option<String>,
    title: String,
}

fn extract_epub_toc(
    zip: &mut zip::ZipArchive<Cursor<&[u8]>>,
    base: &Path,
    manifest: &HashMap<String, ManifestItem>,
    spine_toc_id: Option<&str>,
    total_decompressed: &mut usize,
    observations: &mut Vec<QualityObservation>,
) -> Vec<EpubTocItem> {
    // 1. Prefer EPUB 3 navigation document (`properties="nav"`).
    if let Some(nav_item) = manifest
        .values()
        .find(|item| item.properties.iter().any(|p| p == "nav"))
        && let Ok(nav_path) = archive_href(base, &nav_item.href)
        && let Ok(nav_html) = zip_text(zip, &nav_path, total_decompressed, observations)
    {
        let nav_base = Path::new(&nav_path).parent().unwrap_or(Path::new(""));
        let items = parse_epub3_nav(&nav_html, nav_base);
        if !items.is_empty() {
            return items;
        }
    }

    // 2. Fallback to EPUB 2 NCX (`toc` attribute on `<spine>` or `application/x-dtbncx+xml`).
    let ncx_item = spine_toc_id.and_then(|id| manifest.get(id)).or_else(|| {
        manifest
            .values()
            .find(|item| item.media_type == "application/x-dtbncx+xml")
    });
    if let Some(ncx) = ncx_item
        && let Ok(ncx_path) = archive_href(base, &ncx.href)
        && let Ok(ncx_xml) = zip_text(zip, &ncx_path, total_decompressed, observations)
    {
        let ncx_base = Path::new(&ncx_path).parent().unwrap_or(Path::new(""));
        return parse_epub2_ncx(&ncx_xml, ncx_base);
    }

    Vec::new()
}

fn parse_epub3_nav(html: &str, nav_base: &Path) -> Vec<EpubTocItem> {
    let doc = Html::parse_document(html);
    let nav_sel = Selector::parse("nav").unwrap();
    let link_sel = Selector::parse("a[href]").unwrap();

    // Prioritize `<nav epub:type="... toc ...">` or `<nav role="doc-toc">` over landmarks/page-list.
    let navs: Vec<_> = doc.select(&nav_sel).collect();
    let target_nav = navs
        .iter()
        .copied()
        .find(|nav| {
            nav.value()
                .attr("epub:type")
                .is_some_and(|t| t.split_whitespace().any(|tok| tok == "toc"))
                || nav.value().attr("role") == Some("doc-toc")
        })
        .or_else(|| navs.first().copied());

    let Some(nav) = target_nav else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen: HashSet<(String, Option<String>)> = HashSet::new();
    for a in nav.select(&link_sel) {
        if let Some(href) = a.value().attr("href")
            && let Ok((path, fragment)) = archive_href_with_fragment(nav_base, href)
            && let Some(title) = sanitize_metadata_field(&a.text().collect::<String>())
            && seen.insert((path.clone(), fragment.clone()))
        {
            out.push(EpubTocItem {
                path,
                fragment,
                title,
            });
        }
    }
    out
}

#[derive(Default)]
struct NcxFrame {
    in_nav_label: bool,
    in_text: bool,
    text_buf: String,
    label: Option<String>,
}

fn parse_epub2_ncx(xml: &str, ncx_base: &Path) -> Vec<EpubTocItem> {
    let mut out = Vec::new();
    let mut seen: HashSet<(String, Option<String>)> = HashSet::new();
    let mut reader = Reader::from_str(xml);
    let mut in_nav_map = false;
    let mut stack: Vec<NcxFrame> = Vec::new();

    let emit_content = |attrs: quick_xml::events::attributes::Attributes<'_>,
                        decoder: quick_xml::Decoder,
                        stack: &mut [NcxFrame],
                        out: &mut Vec<EpubTocItem>,
                        seen: &mut HashSet<(String, Option<String>)>| {
        let Some(frame) = stack.last_mut() else {
            return;
        };
        let Some(title) = frame.label.take() else {
            return;
        };
        for a in attrs.flatten() {
            if a.key.as_ref() == b"src"
                && let Ok(src) = a.decode_and_unescape_value(decoder)
                && let Ok((path, fragment)) = archive_href_with_fragment(ncx_base, &src)
                && seen.insert((path.clone(), fragment.clone()))
            {
                out.push(EpubTocItem {
                    path,
                    fragment,
                    title: title.clone(),
                });
            }
        }
    };

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let local = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if local == "navMap" {
                    in_nav_map = true;
                } else if in_nav_map {
                    match local.as_str() {
                        "navPoint" => stack.push(NcxFrame::default()),
                        "navLabel" => {
                            if let Some(frame) = stack.last_mut() {
                                frame.in_nav_label = true;
                            }
                        }
                        "text" => {
                            if let Some(frame) = stack.last_mut()
                                && frame.in_nav_label
                            {
                                frame.in_text = true;
                                frame.text_buf.clear();
                            }
                        }
                        "content" => emit_content(
                            e.attributes(),
                            reader.decoder(),
                            &mut stack,
                            &mut out,
                            &mut seen,
                        ),
                        _ => {}
                    }
                }
            }
            Ok(Event::Empty(e)) if in_nav_map => {
                let local = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if local == "content" {
                    emit_content(
                        e.attributes(),
                        reader.decoder(),
                        &mut stack,
                        &mut out,
                        &mut seen,
                    );
                }
            }
            Ok(Event::Text(t)) if in_nav_map => {
                if let Some(frame) = stack.last_mut()
                    && frame.in_text
                    && let Ok(text) = t.decode()
                {
                    frame.text_buf.push_str(&text);
                }
            }
            Ok(Event::CData(t)) if in_nav_map => {
                if let Some(frame) = stack.last_mut()
                    && frame.in_text
                    && let Ok(text) = std::str::from_utf8(t.as_ref())
                {
                    frame.text_buf.push_str(text);
                }
            }
            Ok(Event::End(e)) => {
                let local = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if local == "navMap" {
                    in_nav_map = false;
                    stack.clear();
                } else if in_nav_map {
                    match local.as_str() {
                        "text" => {
                            if let Some(frame) = stack.last_mut()
                                && frame.in_text
                            {
                                frame.in_text = false;
                                frame.label = sanitize_metadata_field(&frame.text_buf);
                            }
                        }
                        "navLabel" => {
                            if let Some(frame) = stack.last_mut() {
                                frame.in_nav_label = false;
                                frame.in_text = false;
                            }
                        }
                        "navPoint" => {
                            stack.pop();
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

fn percent_decode(raw: &str) -> Result<String> {
    let mut decoded = Vec::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let pair = bytes
                .get(i + 1..i + 3)
                .ok_or_else(|| WireError::invalid_input("invalid EPUB URI escape"))?;
            let hex = std::str::from_utf8(pair)
                .map_err(|_| WireError::invalid_input("invalid EPUB URI escape"))?;
            decoded.push(
                u8::from_str_radix(hex, 16)
                    .map_err(|_| WireError::invalid_input("invalid EPUB URI escape"))?,
            );
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(decoded).map_err(|_| WireError::invalid_input("EPUB URI is not UTF-8"))
}

/// Resolve an EPUB URI against its package directory while preserving optional `#fragment`.
fn archive_href_with_fragment(base: &Path, href: &str) -> Result<(String, Option<String>)> {
    let (path_part, frag_part) = match href.split_once('#') {
        Some((p, f)) => (p, (!f.is_empty()).then_some(f)),
        None => (href, None),
    };
    let decoded = percent_decode(path_part)?;
    if decoded.starts_with('/') || decoded.contains([':', '\\', '\0', '?']) {
        return Err(WireError::invalid_input("external or unsafe EPUB URI"));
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
                    return Err(WireError::invalid_input("EPUB URI escapes archive root"));
                }
            }
            part => parts.push(part.to_owned()),
        }
    }
    let path = parts.join("/");
    safe_path(&path)?;
    let fragment = frag_part.map(|f| percent_decode(f).unwrap_or_else(|_| f.to_owned()));
    Ok((path, fragment))
}

/// Resolve an EPUB URI against its package directory, never the host filesystem.
fn archive_href(base: &Path, href: &str) -> Result<String> {
    archive_href_with_fragment(base, href).map(|(path, _)| path)
}

fn safe_path(path: &str) -> Result<()> {
    if path.is_empty()
        || path.contains('\\')
        || path.contains([':', '\0'])
        || Path::new(path)
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(WireError::invalid_input("unsafe archive path"));
    }
    Ok(())
}

fn zip_text(
    zip: &mut zip::ZipArchive<Cursor<&[u8]>>,
    path: &str,
    total_decompressed: &mut usize,
    observations: &mut Vec<QualityObservation>,
) -> Result<String> {
    let f = zip
        .by_name(path)
        .map_err(|_| WireError::invalid_input("missing EPUB ZIP member"))?;
    let remaining = MAX_TEXT_BYTES.saturating_sub(*total_decompressed);
    let cap = remaining.min(MAX_ZIP_MEMBER_BYTES);
    let mut bytes = Vec::new();
    f.take((cap + 1) as u64).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_ZIP_MEMBER_BYTES {
        return Err(WireError::resource_exhausted("ZIP member exceeds 8 MiB"));
    }
    *total_decompressed = total_decompressed
        .checked_add(bytes.len())
        .ok_or_else(|| WireError::resource_exhausted("EPUB expanded size exceeds bounds"))?;
    if *total_decompressed > MAX_TEXT_BYTES {
        return Err(WireError::resource_exhausted(
            "EPUB expanded text exceeds bounds",
        ));
    }
    let (text, obs) = decode_text_bytes(&bytes, true);
    if let Some(o) = obs {
        observations.push(o);
    }
    Ok(text)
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
                        return Err(WireError::invalid_input("EPUB XML has multiple roots"));
                    }
                }
                if opens {
                    depth += 1;
                    if depth > 256 {
                        return Err(WireError::resource_exhausted(
                            "EPUB XML nesting exceeds 256",
                        ));
                    }
                }
                if matches!(e.name().as_ref(), b"!DOCTYPE") {
                    return Err(WireError::invalid_input("DTD is unsupported"));
                }
                let name = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                let mut attrs = HashMap::new();
                for a in e.attributes() {
                    let a = a.map_err(|_| WireError::invalid_input("malformed XML attribute"))?;
                    attrs.insert(
                        String::from_utf8_lossy(a.key.as_ref()).into_owned(),
                        a.decode_and_unescape_value(reader.decoder())
                            .map_err(|_| WireError::invalid_input("invalid XML attribute"))?
                            .into_owned(),
                    );
                }
                tags.push((name, attrs));
                tag_count += 1;
                if tag_count > 20000 {
                    return Err(WireError::resource_exhausted("XML tag limit exceeded"));
                }
            }
            Ok(Event::DocType(_)) => return Err(WireError::invalid_input("DTD is unsupported")),
            Ok(Event::End(_)) => {
                depth = depth
                    .checked_sub(1)
                    .ok_or_else(|| WireError::invalid_input("unmatched EPUB XML end tag"))?;
            }
            Ok(Event::Eof) => {
                if depth != 0 || roots != 1 {
                    return Err(WireError::invalid_input("incomplete EPUB XML"));
                }
                break;
            }
            Ok(Event::Text(t)) if depth == 0 && !t.as_ref().iter().all(u8::is_ascii_whitespace) => {
                return Err(WireError::invalid_input("text outside EPUB XML root"));
            }
            Err(_) => return Err(WireError::invalid_input("malformed EPUB XML")),
            _ => {}
        }
    }
    Ok(tags)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use whisperbook_wire::ErrorCode;

    #[test]
    fn byte_budget_rejects_before_extending_retained_output() {
        let mut writer = PdfTextWriter {
            text: Vec::new(),
            limit: 5,
            cancel: CancellationToken::new(),
            failure: None,
        };
        writer.write_all("éé".as_bytes()).unwrap();
        assert!(writer.write_all("é".as_bytes()).is_err());
        assert_eq!(writer.text, "éé".as_bytes());
        let error = writer.failure.unwrap();
        assert_eq!(error.code, ErrorCode::ResourceExhausted);
        assert!(error.message.contains("6 bytes"));
        assert!(error.message.contains("limit 5"));
    }

    #[test]
    fn flipped_y_and_rotated_pdf_matrices_never_produce_nan() {
        let (size_normal, adv_normal) =
            effective_glyph_metrics(1.0, 0.0, 0.0, 1.0, 12.0, 0.6).unwrap();
        let (size_flipped, adv_flipped) =
            effective_glyph_metrics(1.0, 0.0, 0.0, -1.0, 12.0, 0.6).unwrap();
        let (size_rot, adv_rot) = effective_glyph_metrics(0.0, 1.0, -1.0, 0.0, 12.0, 0.6).unwrap();
        assert!((size_normal - 12.0).abs() < 1e-9);
        assert!((size_flipped - 12.0).abs() < 1e-9);
        assert!((size_rot - 12.0).abs() < 1e-9);
        assert!((adv_normal - 7.2).abs() < 1e-9);
        assert!((adv_flipped - 7.2).abs() < 1e-9);
        assert!((adv_rot - 7.2).abs() < 1e-9);
        assert!(effective_glyph_metrics(0.0, 0.0, 0.0, 0.0, 12.0, 0.6).is_none());
    }

    #[test]
    fn windows_1252_and_utf16_bom_decode_cleanly() {
        // "café — naïve" in Windows-1252
        let win1252 = b"caf\xe9 \x97 na\xefve";
        let (decoded, obs) = decode_text_bytes(win1252, false);
        assert_eq!(decoded, "café — naïve");
        assert!(obs.is_some());

        // UTF-16LE with BOM for "Hi!"
        let utf16 = [0xFF, 0xFE, b'H', 0, b'i', 0, b'!', 0];
        let (decoded, obs) = decode_text_bytes(&utf16, false);
        assert_eq!(decoded, "Hi!");
        assert!(obs.is_some());
    }
}
