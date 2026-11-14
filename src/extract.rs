//! Bounded, offline extraction. EPUB reading order follows the package spine.
use crate::{Error, Result, store::MAX_BYTES};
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
}
pub fn extract(bytes: &[u8], media: &str) -> Result<Vec<Unit>> {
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
        }]),
        "text/html" | "application/xhtml+xml" => Ok(vec![Unit {
            source_id: "content".into(),
            text: html_text(
                std::str::from_utf8(bytes).map_err(|_| Error::invalid("HTML is not UTF-8"))?,
            )?,
            page: None,
            path: None,
        }]),
        "application/epub+zip" => epub(bytes),
        "application/pdf" => {
            let pages = pdf_extract::extract_text_from_mem_by_pages(bytes).map_err(|_| {
                Error::new(
                    "unsupported_document",
                    "PDF text extraction failed; encrypted/scanned PDFs require another adapter",
                )
            })?;
            if pages.len() > 2000 || pages.iter().map(String::len).sum::<usize>() > MAX_BYTES {
                return Err(Error::limit("PDF text or page limit exceeded"));
            }
            if pages.iter().all(|s| s.trim().is_empty()) {
                return Err(Error::new(
                    "unsupported_document",
                    "PDF has no extractable text; OCR is not implemented",
                ));
            }
            Ok(pages
                .into_iter()
                .enumerate()
                .map(|(i, text)| Unit {
                    source_id: format!("page-{}", i + 1),
                    text,
                    page: Some((i + 1) as u32),
                    path: None,
                })
                .collect())
        }
        _ => Err(Error::new(
            "unsupported_format",
            "supported media: text/plain, text/html, application/xhtml+xml, application/epub+zip, application/pdf",
        )),
    }
}
pub fn html_text(input: &str) -> Result<String> {
    let doc = Html::parse_document(input);
    let content = Selector::parse("article, main, [role=main]").unwrap();
    let fallback = Selector::parse("body").unwrap();
    let root = doc
        .select(&content)
        .max_by_key(|e| e.text().map(str::len).sum::<usize>())
        .or_else(|| doc.select(&fallback).next())
        .unwrap_or_else(|| doc.root_element());
    let blocks = Selector::parse("h1,h2,h3,h4,h5,h6,p,li,blockquote,pre").unwrap();
    let mut out = Vec::new();
    for el in root.select(&blocks) {
        if el
            .ancestors()
            .filter_map(scraper::ElementRef::wrap)
            .any(|a| {
                matches!(
                    a.value().name(),
                    "script" | "style" | "nav" | "header" | "footer" | "aside"
                )
            })
        {
            continue;
        }
        if el
            .descendants()
            .filter_map(scraper::ElementRef::wrap)
            .skip(1)
            .any(|d| matches!(d.value().name(), "p" | "li" | "blockquote" | "pre"))
        {
            continue;
        }
        let text = el
            .text()
            .collect::<Vec<_>>()
            .join(" ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if !text.is_empty() {
            out.push(text);
        }
    }
    if out.is_empty() {
        let mut text = String::new();
        for node in root.descendants() {
            if let Some(t) = node.value().as_text() {
                if node
                    .ancestors()
                    .filter_map(scraper::ElementRef::wrap)
                    .any(|a| {
                        matches!(
                            a.value().name(),
                            "script" | "style" | "nav" | "header" | "footer" | "aside"
                        )
                    })
                {
                    continue;
                }
                text.push_str(t);
                text.push(' ');
            }
        }
        out.push(text.split_whitespace().collect::<Vec<_>>().join(" "));
    }
    let out = out.join("\n\n");
    if out.len() > MAX_BYTES {
        return Err(Error::limit("HTML output exceeds limit"));
    }
    Ok(out)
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
            {
                manifest.insert(id.clone(), (href.clone(), media.clone()));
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
    for id in spine {
        let (href, media) = manifest
            .get(&id)
            .ok_or_else(|| Error::invalid("EPUB spine references missing manifest item"))?;
        if !matches!(media.as_str(), "application/xhtml+xml" | "text/html") {
            return Err(Error::new(
                "unsupported_format",
                "EPUB spine contains non-XHTML item",
            ));
        }
        let href = href.split('#').next().unwrap_or(href);
        safe_path(href)?;
        let path = base.join(href).to_string_lossy().replace('\\', "/");
        safe_path(&path)?;
        let source = zip_text(&mut zip, &path)?;
        let text = html_text(&source)?;
        units.push(Unit {
            source_id: format!("spine:{}", id),
            text,
            page: None,
            path: Some(path),
        });
    }
    Ok(units)
}
fn safe_path(path: &str) -> Result<()> {
    if path.is_empty()
        || path.contains('\\')
        || path.contains(':')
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
    let mut depth = 0usize;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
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
                depth += 1;
                if depth > 20000 {
                    return Err(Error::limit("XML tag limit exceeded"));
                }
            }
            Ok(Event::DocType(_)) => return Err(Error::invalid("DTD is unsupported")),
            Ok(Event::Eof) => break,
            Err(_) => return Err(Error::invalid("malformed EPUB XML")),
            _ => {}
        }
    }
    Ok(tags)
}
