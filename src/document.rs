use crate::{
    Error, Result,
    control::Control,
    extract,
    language::{Lang, tag_block},
    protocol::{ArtifactRef, ByteRange, Coverage},
    store::{Store, digest},
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceSnapshot {
    pub schema_id: String,
    pub schema_version: u32,
    pub source_name: String,
    pub media_type: String,
    pub language: String,
    pub content: ArtifactRef,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawBlock {
    pub block_id: String,
    pub text: String,
    pub source_range: ByteRange,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceUnit {
    pub source_id: String,
    pub range: ByteRange,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawBook {
    pub schema_id: String,
    pub schema_version: u32,
    pub source_snapshot: ArtifactRef,
    pub source_text: ArtifactRef,
    #[serde(default)]
    pub source_units: Vec<SourceUnit>,
    pub blocks: Vec<RawBlock>,
    pub language: String,
    pub coverage: Coverage,
    /// Adapter 1.6.0 and later, PDF sources: one character per block, where its printed
    /// line stands against its page's text margins: `0` to `3`, 1 when it starts at the left
    /// margin plus 2 when it reaches the right margin, `-` when the page's margins are not
    /// known. Absent for other sources and from earlier adapters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_layout: Option<String>,
}
/// Request-derived switches for `extract_book_with`, each decided by the pinned adapter
/// version so that a pinned request keeps its output bytes.
#[derive(Clone, Copy, Debug, Default)]
pub struct ExtractOptions {
    /// Adapter 1.6.0 and later: a PDF raw book carries its `line_layout`.
    pub line_layout: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadingBlock {
    pub block_id: String,
    pub text: String,
    pub role: String,
    pub source_ranges: Vec<ByteRange>,
    /// Version 2 only: set when the block is not in the book language.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Version 2 only: byte ranges of `text` whose language differs from the block's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub language_ranges: Vec<LanguageRange>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LanguageRange {
    pub range: ByteRange,
    pub language: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Chapter {
    pub chapter_id: String,
    pub title: String,
    pub block_ids: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MapSegment {
    pub block_id: String,
    pub reading_range: ByteRange,
    pub raw_block_id: String,
    pub raw_range: ByteRange,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadingBook {
    pub schema_id: String,
    pub schema_version: u32,
    pub raw_book: ArtifactRef,
    pub language: String,
    /// The book's title as the source gives it; absent when the source gives none
    /// (contract: `reading_book.title`). Adapter 1.3.0 and later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub chapters: Vec<Chapter>,
    pub blocks: Vec<ReadingBlock>,
    pub source_map: Vec<MapSegment>,
    pub coverage: Coverage,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Anchor {
    pub source_snapshot: ArtifactRef,
    pub range: ByteRange,
    pub quote: String,
    pub prefix: String,
    pub suffix: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Correction {
    pub correction_id: String,
    pub logical_target_id: String,
    pub kind: String,
    pub value: String,
    pub anchor: Anchor,
    pub made_at: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Corrections {
    pub schema_id: String,
    pub schema_version: u32,
    pub corrections: Vec<Correction>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    pub correction_id: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range: Option<ByteRange>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub segments: Option<Vec<PlacementSegment>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidates: Option<Vec<PlacementSegment>>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlacementSegment {
    pub block_id: String,
    pub range: ByteRange,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reconciliation {
    pub schema_id: String,
    pub schema_version: u32,
    pub reading_book: ArtifactRef,
    pub corrections: ArtifactRef,
    pub placements: Vec<Placement>,
}
pub fn capture(
    store: &Store,
    bytes: &[u8],
    media: &str,
    name: &str,
    language: &str,
) -> Result<Vec<ArtifactRef>> {
    let language = normalize_language(language)?;
    if !matches!(
        media,
        "text/plain"
            | "text/html"
            | "application/xhtml+xml"
            | "application/epub+zip"
            | "application/pdf"
    ) {
        return Err(Error::new(
            "unsupported_format",
            "capture media type is unsupported",
        ));
    }
    if name.len() > 4096 {
        return Err(Error::limit("source_name exceeds 4096 bytes"));
    }
    if matches!(media, "text/plain" | "text/html" | "application/xhtml+xml") {
        std::str::from_utf8(bytes).map_err(|_| Error::invalid("text capture must be UTF-8"))?;
    }
    let content = store.write("whisperbook.source_bytes", media, bytes)?;
    let source = SourceSnapshot {
        schema_id: "whisperbook.source_snapshot".into(),
        schema_version: 1,
        source_name: name.into(),
        media_type: media.into(),
        language: language.into(),
        content: content.clone(),
    };
    Ok(vec![
        content,
        store.write_json("whisperbook.source_snapshot", &source)?,
    ])
}
pub fn extract_book(store: &Store, source_ref: &ArtifactRef) -> Result<Vec<ArtifactRef>> {
    extract_book_with_control(store, source_ref, &Control::none())
}
pub fn extract_book_with_control(
    store: &Store,
    source_ref: &ArtifactRef,
    control: &Control<'_>,
) -> Result<Vec<ArtifactRef>> {
    extract_book_with(store, source_ref, ExtractOptions::default(), control)
}
/// Extraction with request-derived options under host-local cancellation.
pub fn extract_book_with(
    store: &Store,
    source_ref: &ArtifactRef,
    options: ExtractOptions,
    control: &Control<'_>,
) -> Result<Vec<ArtifactRef>> {
    control.check()?;
    let source: SourceSnapshot = store.json(source_ref, "whisperbook.source_snapshot")?;
    let language = normalize_language(&source.language)?;
    if source.content.media_type != source.media_type {
        return Err(Error::invalid("snapshot media differs from content"));
    }
    let bytes = store.read(&source.content)?;
    let units = extract::extract_with_control(&bytes, &source.media_type, control)?;
    if units.iter().all(|u| u.text.trim().is_empty()) {
        return Err(Error::new(
            "unsupported_document",
            "source has no extractable readable text",
        ));
    }
    let mut text = String::new();
    let mut source_units = Vec::new();
    let mut roles = Vec::new();
    // Each printed line's layout, at its place in the whole source text.
    let mut line_places: Vec<(std::ops::Range<usize>, Option<u8>)> = Vec::new();
    let has_layout = units.iter().any(|u| !u.lines.is_empty());
    for (unit_index, unit) in units.into_iter().enumerate() {
        control.check()?;
        let needed = text
            .len()
            .saturating_add(unit.text.len())
            .saturating_add(usize::from(unit_index > 0));
        if needed > crate::store::MAX_BYTES {
            return Err(Error::limit(&format!(
                "extracted source text requires {} bytes; limit {}",
                needed,
                crate::store::MAX_BYTES
            )));
        }
        if unit_index > 0 {
            text.push('\u{000c}');
        }
        let start = text.len();
        text.push_str(&unit.text);
        line_places.extend(
            unit.lines
                .into_iter()
                .map(|l| ((l.range.start + start)..(l.range.end + start), l.layout)),
        );
        roles.extend(
            unit.roles
                .into_iter()
                .map(|(r, role)| ((r.start + start)..(r.end + start), role)),
        );
        source_units.push(SourceUnit {
            source_id: unit.source_id,
            range: ByteRange {
                start,
                end: text.len(),
            },
            page: unit.page,
            path: unit.path,
        });
    }
    let mut blocks = Vec::new();
    let mut start = 0;
    for (index, c) in text.char_indices() {
        if c == '\n' || c == '\u{000c}' {
            if index > start {
                control.check()?;
                if blocks.len() == 100000 {
                    return Err(Error::limit(
                        "extracted block count requires at least 100001; limit 100000",
                    ));
                }
                blocks.push(raw_block(&text, start, index));
            }
            start = index + c.len_utf8();
        }
    }
    if start < text.len() {
        if blocks.len() == 100000 {
            return Err(Error::limit(
                "extracted block count requires at least 100001; limit 100000",
            ));
        }
        blocks.push(raw_block(&text, start, text.len()));
    }
    let mut role_spans = roles.iter().peekable();
    let mut units = source_units.iter().peekable();
    for b in &mut blocks {
        while role_spans
            .peek()
            .is_some_and(|(r, _)| r.end <= b.source_range.start)
        {
            role_spans.next();
        }
        b.role = role_spans
            .peek()
            .filter(|(r, _)| b.source_range.start >= r.start && b.source_range.end <= r.end)
            .map(|(_, role)| role.clone());
        while units
            .peek()
            .is_some_and(|u| u.range.end <= b.source_range.start)
        {
            units.next();
        }
        b.source_id = units
            .peek()
            .filter(|u| b.source_range.start >= u.range.start && b.source_range.end <= u.range.end)
            .map(|u| u.source_id.clone());
    }
    if blocks.len() > 100000 {
        return Err(Error::limit("extracted block count exceeds 100000"));
    }
    let source_text = store.write("whisperbook.source_bytes", "text/plain", text.as_bytes())?;
    let coverage = if source.media_type == "text/plain" {
        Coverage::complete()
    } else {
        Coverage::partial()
    };
    let line_layout = (options.line_layout && has_layout).then(|| {
        blocks
            .iter()
            .map(|b| {
                let at = line_places.partition_point(|(r, _)| r.start <= b.source_range.start);
                at.checked_sub(1)
                    .map(|i| &line_places[i])
                    .filter(|(r, _)| b.source_range.start < r.end)
                    .and_then(|(_, layout)| *layout)
                    .map_or('-', |flags| char::from(b'0' + flags))
            })
            .collect::<String>()
    });
    let raw = RawBook {
        schema_id: "whisperbook.raw_book".into(),
        schema_version: 1,
        source_snapshot: source_ref.clone(),
        source_text: source_text.clone(),
        source_units,
        blocks,
        language: language.into(),
        coverage,
        line_layout,
    };
    Ok(vec![
        source_text,
        store.write_json("whisperbook.raw_book", &raw)?,
    ])
}
fn raw_block(text: &str, start: usize, end: usize) -> RawBlock {
    RawBlock {
        block_id: format!(
            "raw-{}-{}",
            start,
            &digest(&text.as_bytes()[start..end])[..12]
        ),
        text: text[start..end].into(),
        source_range: ByteRange { start, end },
        source_id: None,
        role: None,
    }
}
pub fn validate_raw(store: &Store, raw: &RawBook) -> Result<String> {
    validate_raw_with_control(store, raw, &Control::none())
}
fn validate_raw_with_control(
    store: &Store,
    raw: &RawBook,
    control: &Control<'_>,
) -> Result<String> {
    control.check()?;
    if raw.source_text.schema_id != "whisperbook.source_bytes"
        || raw.source_text.media_type != "text/plain"
    {
        return Err(Error::invalid(
            "raw source_text must be source_bytes text/plain",
        ));
    }
    let snapshot: SourceSnapshot =
        store.json(&raw.source_snapshot, "whisperbook.source_snapshot")?;
    if !snapshot.language.eq_ignore_ascii_case(&raw.language) {
        return Err(Error::invalid("raw language differs from snapshot"));
    }
    let bytes = store.read(&raw.source_text)?;
    let text = String::from_utf8(bytes).map_err(|_| Error::invalid("source_text is not UTF-8"))?;
    let mut ids = HashSet::new();
    let mut end = 0;
    for b in &raw.blocks {
        control.check()?;
        if !ids.insert(&b.block_id)
            || b.source_range.start < end
            || b.source_range.slice(&text)? != b.text
        {
            return Err(Error::invalid(
                "invalid raw block range, content or identity",
            ));
        }
        end = b.source_range.end;
    }
    if let Some(layout) = &raw.line_layout
        && (layout.len() != raw.blocks.len() || !layout.bytes().all(|c| b"0123-".contains(&c)))
    {
        return Err(Error::invalid(
            "raw line_layout must hold one of 0-3 or - per block",
        ));
    }
    let mut units: HashMap<&str, &SourceUnit> = HashMap::with_capacity(raw.source_units.len());
    let mut unit_end = 0;
    for u in &raw.source_units {
        control.check()?;
        u.range.slice(&text)?;
        if units.insert(u.source_id.as_str(), u).is_some() || u.range.start < unit_end {
            return Err(Error::invalid(
                "invalid source unit identity or overlapping range",
            ));
        }
        unit_end = u.range.end;
    }
    for b in &raw.blocks {
        control.check()?;
        if let Some(id) = &b.source_id {
            let unit = units
                .get(id.as_str())
                .ok_or_else(|| Error::invalid("raw block source unit missing"))?;
            if b.source_range.start < unit.range.start || b.source_range.end > unit.range.end {
                return Err(Error::invalid("raw block outside its source unit"));
            }
        }
    }
    if snapshot.media_type == "text/plain" && store.read(&snapshot.content)? != text.as_bytes() {
        return Err(Error::invalid(
            "plain source_text differs from exact snapshot",
        ));
    }
    Ok(text)
}
/// Version-1 preparation: one book language, byte-identical to releases before block language.
pub fn prepare(store: &Store, raw_ref: &ArtifactRef, language: &str) -> Result<ArtifactRef> {
    prepare_with(store, raw_ref, language, PrepareOptions::default())
}
/// Request-derived switches for `prepare_with`. Each one changes output bytes, so each is
/// decided by the request (feature or pinned adapter version), never by global state.
#[derive(Clone, Copy, Debug, Default)]
pub struct PrepareOptions {
    /// Feature `reading.block_language.v1`: the output is reading_book version 2 whose
    /// blocks may carry a language and quoted-passage language ranges.
    pub block_language: bool,
    /// Adapter 1.2.0 and later: a block opening with an ASCII `--` dialogue dash (as in
    /// Project Gutenberg French texts) or an en dash is a dialogue block. The text is
    /// untouched; only the role differs. Earlier adapters never had this rule.
    pub ascii_dash_dialogue: bool,
    /// Adapter 1.2.0 and later: in a hard-wrapped plain-text source, a line break inside a
    /// paragraph (no blank line) is a wrap, not a block boundary: the next line joins the
    /// block and takes its role, whatever the punctuation before it or the case after it.
    /// Earlier adapters joined only a lowercase line after one without terminal punctuation.
    pub join_wrapped_lines: bool,
    /// Adapter 1.3.0 and later, plain text only: a title standing on a line of its own above
    /// the first heading is front matter (furniture, as an EPUB title page is), so it joins
    /// the first chapter instead of forming a chapter named "Document". Its text and place
    /// are untouched; only the role differs, and its text is the reading book's `title`.
    /// See `title_line`.
    pub title_line: bool,
    /// Adapter 1.4.0 and later, paginated sources: a chapter heading that opens a page is
    /// not taken for a running header merely because its text comes back. An omnibus
    /// restarts its numbering in each book, so "Chapter 1" opens a page once per book; a
    /// running header comes back on nearby pages. Such a heading is a running header only
    /// when two of its page-edge occurrences are at most `RUNNING_HEADER_PAGES` pages apart.
    /// Earlier adapters made every repeated page-edge line furniture.
    pub repeated_chapter_headings: bool,
    /// Adapter 1.5.0 and later, paginated sources: the nearby-pages test of 1.4.0 applies to
    /// every repeated page-edge line, not only to chapter headings, and the pages must share
    /// the edge. A line is a running header or footer only when it stands at the top of two
    /// pages, or at the bottom of two pages, at most `RUNNING_HEADER_PAGES` pages apart.
    /// One-word replies and short lines of narration come back at page edges too, on pages
    /// far apart; earlier adapters left them out of the reading as furniture.
    pub nearby_running_lines: bool,
    /// Adapter 1.6.0 and later, PDF sources with a `line_layout`: a line that starts at the
    /// left text margin under a line that reaches the right one continues that line's
    /// paragraph, whatever that line ends with or this one starts with, unless this one
    /// opens a quotation or a heading. Typeset books mark paragraphs by indenting their
    /// first line and stopping their last one short, not by blank lines, so earlier adapters,
    /// which joined only a lowercase line after one without closing punctuation, cut a
    /// paragraph wherever a printed line ended a sentence or the next started with a capital.
    pub layout_lines: bool,
}
/// A repeated page-edge line comes back within this many pages when it is a running header.
const RUNNING_HEADER_PAGES: usize = 2;
/// The opening of a block that makes it a heading.
fn heading_form(trimmed: &str) -> bool {
    trimmed.starts_with("# ") || trimmed.starts_with("Chapter ") || trimmed.starts_with("Chapitre ")
}
/// True when two of these pages (in reading order) are at most `RUNNING_HEADER_PAGES` apart.
fn on_nearby_pages(pages: &[usize]) -> bool {
    pages
        .windows(2)
        .any(|pair| pair[1] - pair[0] <= RUNNING_HEADER_PAGES)
}
/// A title line is at most this many characters.
const TITLE_LINE_MAX_CHARS: usize = 100;
/// The index of the book's title line, when it has one: the first block that is not
/// furniture, if it is one unbroken line of narration, no longer than a title, not closed
/// like a sentence, and the block after it is a heading. Anything less certain stays content:
/// a line wrongly taken for a title would silently leave the narration.
fn title_line(blocks: &[ReadingBlock]) -> Option<usize> {
    let mut content = blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| b.role != "furniture");
    let (index, first) = content.next()?;
    let (_, next) = content.next()?;
    (first.role == "narration"
        && next.role == "heading"
        && first.source_ranges.len() == 1
        && first.text.chars().count() <= TITLE_LINE_MAX_CHARS
        && !first.text.ends_with(['.', '!', '?', ':', ';', ',', '…']))
    .then_some(index)
}
/// A line followed by another with no blank line between is a wrapped line when it reaches
/// this share of the wrap width.
const WRAPPED_LINE_PERCENT: usize = 70;
/// A source is hard-wrapped when at least `HARD_WRAPPED_SHARE` percent of its lines that are
/// followed by another line reach `HARD_WRAPPED_FILL` percent of the wrap width. Wrapped
/// prose fills its lines almost to the edge (about 99 percent do in the two corpus books);
/// verse, lists, letters and one-line paragraphs do not.
const HARD_WRAPPED_FILL: usize = 85;
const HARD_WRAPPED_SHARE: usize = 80;
/// Fewest lines followed by another line needed to call a source hard-wrapped.
const MIN_WRAPPED_EVIDENCE: usize = 4;
/// Plausible hard-wrap widths, in characters. Beyond them lines are paragraphs, not wraps.
const WRAP_WIDTHS: std::ops::RangeInclusive<usize> = 40..=120;
/// For a hard-wrapped plain-text source, the length in characters from which a line that is
/// followed by another one with no blank line between is a wrapped line. The width is the
/// 95th percentile of the line lengths; `None` when the source is not hard-wrapped.
fn wrapped_line_threshold(source: &str) -> Option<usize> {
    let lines: Vec<usize> = source
        .split('\n')
        .map(|l| l.trim_end().chars().count())
        .collect();
    let mut lengths: Vec<usize> = lines.iter().copied().filter(|n| *n > 0).collect();
    lengths.sort_unstable();
    let width = *lengths.get(lengths.len().saturating_sub(1) * 95 / 100)?;
    if !WRAP_WIDTHS.contains(&width) {
        return None;
    }
    let followed: Vec<usize> = lines
        .windows(2)
        .filter(|w| w[0] > 0 && w[1] > 0)
        .map(|w| w[0])
        .collect();
    let filled = followed
        .iter()
        .filter(|n| **n * 100 >= width * HARD_WRAPPED_FILL)
        .count();
    (followed.len() >= MIN_WRAPPED_EVIDENCE && filled * 100 >= followed.len() * HARD_WRAPPED_SHARE)
        .then_some(width * WRAPPED_LINE_PERCENT / 100)
}
/// True when the trimmed block text opens with a dialogue dash written as two ASCII
/// hyphens (not a `---` rule or separator) or an en dash.
fn opens_with_dash_dialogue(trimmed: &str) -> bool {
    trimmed.starts_with('–')
        || trimmed
            .strip_prefix("--")
            .is_some_and(|rest| !rest.starts_with('-'))
}
/// Preparation with request-derived options; `prepare` is the all-off default.
pub fn prepare_with(
    store: &Store,
    raw_ref: &ArtifactRef,
    language: &str,
    options: PrepareOptions,
) -> Result<ArtifactRef> {
    prepare_with_control(store, raw_ref, language, options, &Control::none())
}
/// `prepare_with` under host-local cancellation.
pub fn prepare_with_control(
    store: &Store,
    raw_ref: &ArtifactRef,
    language: &str,
    options: PrepareOptions,
    control: &Control<'_>,
) -> Result<ArtifactRef> {
    control.check()?;
    let PrepareOptions {
        block_language,
        ascii_dash_dialogue,
        join_wrapped_lines,
        title_line: title_line_rule,
        repeated_chapter_headings,
        nearby_running_lines,
        layout_lines,
    } = options;
    let language = normalize_language(language)?;
    let raw: RawBook = store.json(raw_ref, "whisperbook.raw_book")?;
    let source = validate_raw_with_control(store, &raw, control)?;
    if !language.eq_ignore_ascii_case(&raw.language) {
        return Err(Error::invalid("prepare language differs from raw language"));
    }
    let paginated =
        source.contains('\u{000c}') || raw.source_units.iter().any(|u| u.page.is_some());
    // Only plain text carries its paragraphs as blank lines and its title as a bare line;
    // HTML, EPUB and PDF text does not.
    let plain_text = (join_wrapped_lines || title_line_rule) && !paginated && {
        let snapshot: SourceSnapshot =
            store.json(&raw.source_snapshot, "whisperbook.source_snapshot")?;
        snapshot.media_type == "text/plain"
    };
    let wrapped_threshold = (join_wrapped_lines && plain_text)
        .then(|| wrapped_line_threshold(&source))
        .flatten();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    // The pages on which a line stands at a page edge, in reading order: per line and edge
    // (true for the top) from 1.5.0, per heading-form line (edge false) in 1.4.0.
    let mut edge_pages: HashMap<(&str, bool), Vec<usize>> = HashMap::new();
    if paginated {
        let page_breaks: Vec<usize> = source.match_indices('\u{000c}').map(|(i, _)| i).collect();
        for b in &raw.blocks {
            control.check()?;
            let (first, last) = page_edges(&source, b);
            // A repeated whole-page paragraph is content, not a running header/footer.
            if first != last {
                let trimmed = b.text.trim();
                *counts.entry(trimmed).or_default() += 1;
                if nearby_running_lines || (repeated_chapter_headings && heading_form(trimmed)) {
                    let page = page_breaks.partition_point(|at| *at < b.source_range.start);
                    let edge = nearby_running_lines && first;
                    edge_pages.entry((trimmed, edge)).or_default().push(page);
                }
            }
        }
    }
    let mut blocks: Vec<ReadingBlock> = Vec::new();
    let mut source_map = Vec::new();
    let line_layout = layout_lines
        .then_some(raw.line_layout.as_deref())
        .flatten()
        .map(str::as_bytes);
    // The layout of the last printed line in each reading block, as `blocks`.
    let mut last_lines: Vec<Option<u8>> = Vec::new();
    for (raw_index, b) in raw.blocks.iter().enumerate() {
        control.check()?;
        let line = line_layout
            .and_then(|layout| layout.get(raw_index))
            .and_then(|c| c.checked_sub(b'0'))
            .filter(|flags| *flags <= 3);
        let trimmed = b.text.trim();
        if trimmed.is_empty() {
            continue;
        }
        let leading = b.text.len() - b.text.trim_start().len();
        let range = ByteRange {
            start: b.source_range.start + leading,
            end: b.source_range.start + leading + trimmed.len(),
        };
        let (first, last) = if paginated {
            page_edges(&source, b)
        } else {
            (false, false)
        };
        let page_edge = first || last;
        let running_header = if nearby_running_lines {
            edge_pages
                .get(&(trimmed, first))
                .is_some_and(|pages| on_nearby_pages(pages))
        } else {
            !repeated_chapter_headings
                || edge_pages
                    .get(&(trimmed, false))
                    .is_none_or(|pages| on_nearby_pages(pages))
        };
        let furniture =
            (page_edge && trimmed.chars().all(|c| c.is_ascii_digit()) && trimmed.len() < 8)
                || (page_edge
                    && first != last
                    && trimmed.len() < 100
                    && counts.get(trimmed).copied().unwrap_or(0) > 1
                    && running_header);
        let mut role = if let Some(role) = b.role.as_deref() {
            if !matches!(
                role,
                "narration" | "dialogue" | "heading" | "note" | "furniture" | "unknown"
            ) {
                return Err(Error::invalid("invalid raw role"));
            }
            role
        } else if furniture {
            "furniture"
        } else if trimmed.starts_with(['—', '«', '“', '"'])
            || (ascii_dash_dialogue && opens_with_dash_dialogue(trimmed))
        {
            "dialogue"
        } else if heading_form(trimmed) {
            "heading"
        } else {
            "narration"
        };
        let previous_index = blocks.iter().rposition(|b| b.role != "furniture");
        // The previous line is filled to the wrap width and no blank line follows it: this
        // line continues its paragraph, whatever it starts with.
        let wraps = previous_index.is_some_and(|index| {
            let prev = &blocks[index];
            let prev_end = prev.source_ranges.last().unwrap().end;
            let gap = clean_gap(&source, prev_end, range.start, &blocks);
            let line_start = source[..prev_end].rfind('\n').map_or(0, |i| i + 1);
            b.role.is_none()
                && role != "heading"
                && matches!(prev.role.as_str(), "narration" | "dialogue")
                && wrapped_threshold
                    .is_some_and(|min| source[line_start..prev_end].chars().count() >= min)
                && gap.chars().all(char::is_whitespace)
                && gap.matches('\n').count() == 1
                && !gap.contains('\u{000c}')
        });
        if wraps {
            role = if blocks[previous_index.unwrap()].role == "dialogue" {
                "dialogue"
            } else {
                "narration"
            };
        }
        // The line above reaches the right margin and this one starts at the left margin:
        // the line above was wrapped. A line opening a quotation (another speaker's, maybe)
        // or a heading stays apart, as before, and so does a line opening with a dash after
        // a finished sentence (a line of dialogue); after an unfinished one, the dash is the
        // sentence's own.
        let layout_wraps = previous_index.is_some_and(|index| {
            let prev = &blocks[index];
            let gap = clean_gap(
                &source,
                prev.source_ranges.last().unwrap().end,
                range.start,
                &blocks,
            );
            let mid_sentence_dash = trimmed.starts_with(['—', '–', '-'])
                && !prev.text.ends_with(['.', '!', '?', ':', ';', '»', '”']);
            b.role.is_none()
                && (role == "narration" || mid_sentence_dash)
                && matches!(prev.role.as_str(), "narration" | "dialogue")
                && last_lines[index].is_some_and(|f| f & extract::REACHES_RIGHT_MARGIN != 0)
                && line.is_some_and(|f| f & extract::STARTS_AT_LEFT_MARGIN != 0)
                && gap.chars().all(char::is_whitespace)
                && (gap.matches('\n').count() == 1 || gap.contains('\u{000c}'))
        });
        if layout_wraps {
            role = if blocks[previous_index.unwrap()].role == "dialogue" {
                "dialogue"
            } else {
                "narration"
            };
        }
        if role == "narration"
            && let Some(index) = previous_index
        {
            let prev = &blocks[index];
            let gap = clean_gap(
                &source,
                prev.source_ranges.last().unwrap().end,
                range.start,
                &blocks,
            );
            if prev.role == "dialogue"
                && trimmed.chars().next().is_some_and(char::is_lowercase)
                && gap.chars().all(char::is_whitespace)
                && gap.matches('\n').count() <= 1
            {
                role = "dialogue";
            }
        }
        // Explicit soft hyphens and a small lexicon permit deletion; lexical hyphens survive.
        let join = previous_index
            .and_then(|index| blocks.get(index))
            .filter(|prev| prev.role == role && matches!(role, "narration" | "dialogue"))
            .and_then(|prev| {
                let gap = clean_gap(
                    &source,
                    prev.source_ranges.last().unwrap().end,
                    range.start,
                    &blocks,
                );
                let soft = prev.text.ends_with('\u{00ad}');
                let last_word = prev.text.split_whitespace().last().unwrap_or("");
                let next_word = trimmed.split_whitespace().next().unwrap_or("");
                let lower = trimmed.chars().next().is_some_and(char::is_lowercase);
                let lexical = matches!(
                    next_word.trim_matches(|c: char| !c.is_alphabetic()),
                    "il" | "elle"
                        | "ils"
                        | "elles"
                        | "on"
                        | "je"
                        | "tu"
                        | "nous"
                        | "vous"
                        | "ce"
                        | "ci"
                        | "là"
                ) || last_word
                    .strip_suffix('-')
                    .unwrap_or(last_word)
                    .contains('-');
                let joined = format!(
                    "{}{}",
                    last_word.trim_end_matches('-'),
                    next_word.trim_matches(|c: char| !c.is_alphabetic())
                )
                .to_lowercase();
                let known = matches!(
                    joined.as_str(),
                    "transformation"
                        | "international"
                        | "internationalisation"
                        | "internationalization"
                        | "information"
                        | "document"
                        | "documentation"
                        | "development"
                        | "développement"
                        | "environnement"
                        | "environment"
                        | "préparation"
                        | "preparation"
                        | "extraordinary"
                );
                let hard = known
                    && prev.text.ends_with('-')
                    && last_word.trim_end_matches('-').chars().count() >= 4
                    && lower
                    && !lexical;
                let continuation =
                    !prev.text.ends_with(['.', '!', '?', ':', ';', '»', '”']) && lower;
                if gap.chars().all(char::is_whitespace)
                    && (gap.matches('\n').count() <= 1 || gap.contains('\u{000c}'))
                    && (soft || hard || continuation || wraps || layout_wraps)
                {
                    Some(if soft || hard {
                        1
                    } else if prev.text.ends_with('-')
                        && (continuation || !prev.text.ends_with("--"))
                    {
                        2
                    } else {
                        0
                    })
                } else {
                    None
                }
            });
        if let Some(join_kind) = join {
            let prev = &mut blocks[previous_index.unwrap()];
            if join_kind == 1 {
                let removed = prev.text.pop().unwrap();
                let n = removed.len_utf8();
                let map: &mut MapSegment = source_map
                    .iter_mut()
                    .rev()
                    .find(|m: &&mut MapSegment| m.block_id == prev.block_id)
                    .unwrap();
                map.reading_range.end -= n;
                map.raw_range.end -= n;
            } else if join_kind == 0 {
                prev.text.push(' ');
            }
            let start = prev.text.len();
            prev.text.push_str(trimmed);
            prev.source_ranges.push(range.clone());
            last_lines[previous_index.unwrap()] = line;
            source_map.push(MapSegment {
                block_id: prev.block_id.clone(),
                reading_range: ByteRange {
                    start,
                    end: prev.text.len(),
                },
                raw_block_id: b.block_id.clone(),
                raw_range: ByteRange {
                    start: leading,
                    end: leading + trimmed.len(),
                },
            });
        } else {
            let id = format!("reading-{}", b.block_id);
            source_map.push(MapSegment {
                block_id: id.clone(),
                reading_range: ByteRange {
                    start: 0,
                    end: trimmed.len(),
                },
                raw_block_id: b.block_id.clone(),
                raw_range: ByteRange {
                    start: leading,
                    end: leading + trimmed.len(),
                },
            });
            blocks.push(ReadingBlock {
                block_id: id,
                text: trimmed.into(),
                role: role.into(),
                source_ranges: vec![range],
                language: None,
                language_ranges: Vec::new(),
            });
            last_lines.push(line);
        }
    }
    control.check()?;
    remove_soft_hyphens(&mut blocks, &mut source_map);
    let mut title = None;
    if title_line_rule
        && plain_text
        && let Some(index) = title_line(&blocks)
    {
        blocks[index].role = "furniture".into();
        title = Some(blocks[index].text.clone());
    }
    if block_language {
        tag_languages(&mut blocks, language);
    }
    let chapters = chapter_structure(&blocks);
    let version = if block_language { 2 } else { 1 };
    let book = ReadingBook {
        schema_id: "whisperbook.reading_book".into(),
        schema_version: version,
        raw_book: raw_ref.clone(),
        language: language.into(),
        title,
        chapters,
        blocks,
        source_map,
        coverage: raw.coverage,
    };
    control.check()?;
    store.write_json_versioned("whisperbook.reading_book", version, &book)
}
/// Apply the language discriminator to final block text. Furniture is never read aloud,
/// so it is left untagged.
fn tag_languages(blocks: &mut [ReadingBlock], book_language: &str) {
    let book = Lang::parse(book_language).expect("book language was validated");
    for block in blocks.iter_mut().filter(|b| b.role != "furniture") {
        let tagging = tag_block(&block.text, book);
        block.language = tagging.block.map(|l| l.code().into());
        block.language_ranges = tagging
            .ranges
            .into_iter()
            .map(|(r, l)| LanguageRange {
                range: ByteRange {
                    start: r.start,
                    end: r.end,
                },
                language: l.code().into(),
            })
            .collect();
    }
}
/// Remove invisible discretionary hyphens while retaining exact copied-span maps.
fn remove_soft_hyphens(blocks: &mut [ReadingBlock], maps: &mut Vec<MapSegment>) {
    let mut by_block: HashMap<String, Vec<MapSegment>> = HashMap::new();
    for map in maps.drain(..) {
        by_block.entry(map.block_id.clone()).or_default().push(map);
    }
    for block in blocks {
        let entries = by_block.remove(&block.block_id).unwrap_or_default();
        if !block.text.contains('\u{00ad}') {
            maps.extend(entries);
            continue;
        }
        let old = std::mem::take(&mut block.text);
        block.text = old.replace('\u{00ad}', "");
        let mut removed = 0;
        let mut cursor = 0;
        for map in entries {
            removed += old[cursor..map.reading_range.start]
                .matches('\u{00ad}')
                .count()
                * '\u{00ad}'.len_utf8();
            let text = &old[map.reading_range.start..map.reading_range.end];
            let mut start = 0;
            let boundaries = text
                .char_indices()
                .filter(|(_, c)| *c == '\u{00ad}')
                .map(|(i, c)| (i, c.len_utf8()))
                .chain(std::iter::once((text.len(), 0)));
            for (end, skip) in boundaries {
                if start < end {
                    maps.push(MapSegment {
                        block_id: map.block_id.clone(),
                        raw_block_id: map.raw_block_id.clone(),
                        reading_range: ByteRange {
                            start: map.reading_range.start + start - removed,
                            end: map.reading_range.start + end - removed,
                        },
                        raw_range: ByteRange {
                            start: map.raw_range.start + start,
                            end: map.raw_range.start + end,
                        },
                    });
                }
                removed += skip;
                start = end + skip;
            }
            cursor = map.reading_range.end;
        }
    }
}
/// Every retained block is addressable in chapter order, including furniture.
/// Leading furniture joins the first content chapter without creating an extra
/// chapter; narration inclusion is a host decision, separate from membership.
fn chapter_structure(blocks: &[ReadingBlock]) -> Vec<Chapter> {
    let mut chapters: Vec<Chapter> = Vec::new();
    let mut leading_furniture = Vec::new();
    for block in blocks {
        if chapters.is_empty() && block.role == "furniture" {
            leading_furniture.push(block.block_id.clone());
            continue;
        }
        if chapters.is_empty() || block.role == "heading" {
            chapters.push(Chapter {
                chapter_id: format!("chapter-{}", chapters.len() + 1),
                title: if block.role == "heading" {
                    block
                        .text
                        .strip_prefix("# ")
                        .unwrap_or(&block.text)
                        .to_owned()
                } else {
                    "Document".into()
                },
                block_ids: std::mem::take(&mut leading_furniture),
            });
        }
        chapters
            .last_mut()
            .unwrap()
            .block_ids
            .push(block.block_id.clone());
    }
    if chapters.is_empty() {
        chapters.push(Chapter {
            chapter_id: "chapter-1".into(),
            title: "Document".into(),
            block_ids: leading_furniture,
        });
    }
    chapters
}
fn normalize_language(language: &str) -> Result<&'static str> {
    if language.eq_ignore_ascii_case("en") {
        Ok("en")
    } else if language.eq_ignore_ascii_case("fr") {
        Ok("fr")
    } else {
        Err(Error::new(
            "unsupported_language",
            "supported languages are en and fr",
        ))
    }
}
pub fn validate_language(language: &str) -> Result<()> {
    normalize_language(language).map(|_| ())
}

fn page_edges(source: &str, block: &RawBlock) -> (bool, bool) {
    (
        source[..block.source_range.start]
            .rsplit('\u{000c}')
            .next()
            .unwrap_or("")
            .trim()
            .is_empty(),
        source[block.source_range.end..]
            .split('\u{000c}')
            .next()
            .unwrap_or("")
            .trim()
            .is_empty(),
    )
}

fn clean_gap(source: &str, start: usize, end: usize, blocks: &[ReadingBlock]) -> String {
    let mut cursor = start;
    let mut gap = String::new();
    for b in blocks.iter().filter(|b| b.role == "furniture") {
        for r in &b.source_ranges {
            if r.start >= cursor && r.end <= end {
                gap.push_str(&source[cursor..r.start]);
                cursor = r.end;
            }
        }
    }
    gap.push_str(&source[cursor..end]);
    gap
}
