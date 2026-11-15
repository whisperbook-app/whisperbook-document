//! Bounded, offline extraction. EPUB reading order follows the package spine.
use crate::{
    Error, Result,
    control::{Control, Progress},
    store::MAX_BYTES,
};
use quick_xml::{Reader, events::Event};
use scraper::{Html, Selector};
use std::{
    collections::{HashMap, HashSet},
    io::{Cursor, Read},
    path::{Component, Path},
};
#[derive(Debug, Clone)]
pub struct Unit {
    pub source_id: String,
    pub text: String,
    pub page: Option<u32>,
    pub path: Option<String>,
    /// Roles reference exact UTF-8 byte ranges in this unit’s extracted text.
    pub roles: Vec<(std::ops::Range<usize>, String)>,
}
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
            }])
        }
        "application/epub+zip" => epub(bytes),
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
        let mut writer = PdfTextWriter {
            text: Vec::new(),
            limit: remaining.min(PDF_BATCH_BYTES),
            cancelled: control.cancelled,
            failure: None,
        };
        let result = {
            let mut output =
                pdf_extract::PlainTextOutput::new(&mut writer as &mut dyn std::io::Write);
            pdf_extract::output_doc_page(&doc, &mut output, page)
        };
        if let Some(error) = writer.failure {
            return Err(error);
        }
        result.map_err(|_| {
            Error::new(
                "unsupported_document",
                &format!("PDF extraction failed on page {} of {}", page, total_pages),
            )
        })?;
        let text = String::from_utf8(writer.text)
            .map_err(|_| Error::invalid("PDF extractor returned invalid UTF-8"))?;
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
    Ok(units)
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
fn epub(bytes: &[u8]) -> Result<Vec<Unit>> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|_| Error::invalid("malformed EPUB ZIP"))?;
    if zip.len() > 4096 {
        return Err(Error::limit("EPUB exceeds 4096 entries"));
    }
    let mut names = HashSet::new();
    let mut total = 0u64;
    for i in 0..zip.len() {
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
        if total > MAX_BYTES as u64 || file.size() > 8 * 1024 * 1024 {
            return Err(Error::limit("EPUB expanded size exceeds bounds"));
        }
        if file.size() > 1024 * 1024 && file.size() / file.compressed_size().max(1) > 200 {
            return Err(Error::limit("ZIP compression ratio exceeds 200"));
        }
    }
    let container = zip_text(&mut zip, "META-INF/container.xml")?;
    let mut package = None;
    for (name, attrs) in xml_tags(&container)? {
        if name == "rootfile" {
            package = attrs.get("full-path").cloned();
            break;
        }
    }
    let package = package.ok_or_else(|| Error::invalid("EPUB container has no rootfile"))?;
    safe_path(&package)?;
    let opf = zip_text(&mut zip, &package)?;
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
        let source = zip_text(&mut zip, &path)?;
        let (text, roles) = html_blocks(&source)?;
        units.push(Unit {
            source_id: format!("spine:{}", id),
            text,
            page: None,
            path: Some(path),
            roles,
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
fn zip_text(zip: &mut zip::ZipArchive<Cursor<&[u8]>>, path: &str) -> Result<String> {
    let f = zip
        .by_name(path)
        .map_err(|_| Error::invalid("missing EPUB ZIP member"))?;
    let mut bytes = Vec::new();
    f.take(8 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > 8 * 1024 * 1024 {
        return Err(Error::limit("ZIP member exceeds 8 MiB"));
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
