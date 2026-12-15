//! Document domain models and capture / extract / prepare operations (Contracts v2.0).
use crate::{
    extract::{self, Progress, TocEntry},
    language::{Lang, tag_block},
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use whisperbook_wire::{
    ARTIFACT_SCHEMA_VERSION, ArtifactRef, ByteRange, CancellationToken, Coverage, CoverageStatus,
    LanguageRange, QualityObservation, Result, Store, StyleRange, WireError, sha256_hex,
};

/// Safe UTF-8 byte-range slicing over a Rust `&str`.
pub fn slice_range(text: &str, range: ByteRange) -> Result<&str> {
    let start = usize::try_from(range.start)
        .map_err(|_| WireError::invalid_input("byte range start overflows usize"))?;
    let end = usize::try_from(range.end)
        .map_err(|_| WireError::invalid_input("byte range end overflows usize"))?;
    if start > end
        || end > text.len()
        || !text.is_char_boundary(start)
        || !text.is_char_boundary(end)
    {
        return Err(WireError::invalid_input(format!(
            "byte range {start}..{end} is out of bounds or not on UTF-8 char boundaries"
        )));
    }
    Ok(&text[start..end])
}

/// Top-level `whisperbook.source_snapshot` (schema_version 2, open top-level per ADR 0022).
#[derive(Debug, Clone, Serialize, Deserialize)]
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub style_ranges: Vec<StyleRange>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceUnit {
    pub source_id: String,
    pub range: ByteRange,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// Top-level `whisperbook.raw_book` (schema_version 2, open top-level per ADR 0022).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawBook {
    pub schema_id: String,
    pub schema_version: u32,
    pub source_snapshot: ArtifactRef,
    pub source_text: ArtifactRef,
    #[serde(default)]
    pub source_units: Vec<SourceUnit>,
    pub blocks: Vec<RawBlock>,
    pub language: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<ArtifactRef>,
    pub coverage: Coverage,
    /// PDF sources: one character per block (`0`-`3` or `-`), recording margin flags.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_layout: Option<String>,
    /// Optional chapter title hints from EPUB NAV/NCX or PDF `/Outlines`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub toc: Vec<TocEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadingBlock {
    pub block_id: String,
    pub text: String,
    pub role: String,
    pub source_ranges: Vec<ByteRange>,
    /// Set when the block's effective language differs from the book language.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Byte ranges of `text` whose language differs from the block's effective language.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub language_ranges: Vec<LanguageRange>,
    /// Inline typographic emphasis ranges (`italic` / `bold`) on UTF-8 byte boundaries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub style_ranges: Vec<StyleRange>,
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

/// Top-level `whisperbook.reading_book` (schema_version 2, open top-level per ADR 0022).
///
/// Accepts host-projected fields such as `projection_of`, `correction_ids`, and `correction_map`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReadingBook {
    pub schema_id: String,
    pub schema_version: u32,
    pub raw_book: ArtifactRef,
    pub language: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<ArtifactRef>,
    pub chapters: Vec<Chapter>,
    pub blocks: Vec<ReadingBlock>,
    pub source_map: Vec<MapSegment>,
    pub coverage: Coverage,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Correction {
    pub correction_id: String,
    pub logical_target_id: String,
    pub kind: String,
    pub value: String,
    pub anchor: whisperbook_wire::Anchor,
    pub made_at: String,
}

/// Top-level `whisperbook.corrections` (schema_version 2, open top-level per ADR 0022).
#[derive(Debug, Clone, Serialize, Deserialize)]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<ByteRange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub segments: Option<Vec<PlacementSegment>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidates: Option<Vec<PlacementSegment>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlacementSegment {
    pub block_id: String,
    pub range: ByteRange,
}

/// Top-level `whisperbook.reconciliation` (schema_version 2, open top-level per ADR 0022).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reconciliation {
    pub schema_id: String,
    pub schema_version: u32,
    pub reading_book: ArtifactRef,
    pub corrections: ArtifactRef,
    pub placements: Vec<Placement>,
}

/// Structured output from a domain operation (eliminating post-write disk re-reads).
pub struct OperationOutput {
    pub refs: Vec<ArtifactRef>,
    pub coverage: Coverage,
    pub observations: Vec<QualityObservation>,
}

pub fn capture(
    store: &Store,
    bytes: &[u8],
    media: &str,
    name: &str,
    language: &str,
) -> Result<Vec<ArtifactRef>> {
    capture_detailed(store, bytes, media, name, language).map(|o| o.refs)
}

pub fn capture_detailed(
    store: &Store,
    bytes: &[u8],
    media: &str,
    name: &str,
    language: &str,
) -> Result<OperationOutput> {
    let language = normalize_language(language)?;
    if !matches!(
        media,
        "text/plain"
            | "text/html"
            | "application/xhtml+xml"
            | "application/epub+zip"
            | "application/pdf"
    ) {
        return Err(WireError::unsupported("capture media type is unsupported"));
    }
    if name.len() > 4096 {
        return Err(WireError::resource_exhausted(
            "source_name exceeds 4096 bytes",
        ));
    }
    let content = store.put_bytes(
        "whisperbook.source_bytes",
        ARTIFACT_SCHEMA_VERSION,
        media,
        bytes,
    )?;
    let source = SourceSnapshot {
        schema_id: "whisperbook.source_snapshot".into(),
        schema_version: ARTIFACT_SCHEMA_VERSION,
        source_name: name.into(),
        media_type: media.into(),
        language: language.into(),
        content: content.clone(),
    };
    let snapshot_ref = store.put_json("whisperbook.source_snapshot", &source)?;
    Ok(OperationOutput {
        refs: vec![content, snapshot_ref],
        coverage: Coverage {
            status: CoverageStatus::Complete,
            source_ranges: None,
            missing_ranges: None,
        },
        observations: Vec::new(),
    })
}

pub fn extract_book(store: &Store, source_ref: &ArtifactRef) -> Result<Vec<ArtifactRef>> {
    extract_book_detailed(store, source_ref, &CancellationToken::new(), &mut |_| {}).map(|o| o.refs)
}

pub fn extract_book_detailed(
    store: &Store,
    source_ref: &ArtifactRef,
    cancel: &CancellationToken,
    on_progress: &mut dyn FnMut(Progress),
) -> Result<OperationOutput> {
    cancel.check()?;
    let source: SourceSnapshot = store.read_json(source_ref, "whisperbook.source_snapshot")?;
    let language = normalize_language(&source.language)?;
    if source.content.media_type != source.media_type {
        return Err(WireError::invalid_input(
            "snapshot media differs from content",
        ));
    }
    let bytes = store.read_bytes(&source.content)?;
    let extracted = extract::extract_document(&bytes, &source.media_type, cancel, on_progress)?;
    if extracted.units.iter().all(|u| u.text.trim().is_empty()) {
        return Err(WireError::unsupported(
            "source has no extractable readable text",
        ));
    }
    let mut text = String::new();
    let mut source_units = Vec::new();
    let mut roles = Vec::new();
    let mut all_styles: Vec<StyleRange> = Vec::new();
    let mut line_places: Vec<(std::ops::Range<usize>, Option<u8>)> = Vec::new();
    let has_layout = extracted.units.iter().any(|u| !u.lines.is_empty());

    for (unit_index, unit) in extracted.units.into_iter().enumerate() {
        cancel.check()?;
        let needed = text
            .len()
            .saturating_add(unit.text.len())
            .saturating_add(usize::from(unit_index > 0));
        if needed > extract::MAX_TEXT_BYTES {
            return Err(WireError::resource_exhausted(format!(
                "extracted source text requires {needed} bytes; limit {}",
                extract::MAX_TEXT_BYTES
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
        all_styles.extend(unit.style_ranges.into_iter().map(|mut s| {
            s.range.start += start as u64;
            s.range.end += start as u64;
            s
        }));
        source_units.push(SourceUnit {
            source_id: unit.source_id,
            range: ByteRange {
                start: start as u64,
                end: text.len() as u64,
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
                cancel.check()?;
                if blocks.len() == 100_000 {
                    return Err(WireError::resource_exhausted(
                        "extracted block count requires at least 100001; limit 100000",
                    ));
                }
                blocks.push(raw_block(&text, start, index));
            }
            start = index + c.len_utf8();
        }
    }
    if start < text.len() {
        if blocks.len() == 100_000 {
            return Err(WireError::resource_exhausted(
                "extracted block count requires at least 100001; limit 100000",
            ));
        }
        blocks.push(raw_block(&text, start, text.len()));
    }

    let mut role_spans = roles.iter().peekable();
    let mut units_iter = source_units.iter().peekable();
    let mut style_cursor = 0usize;
    for b in &mut blocks {
        let b_start = b.source_range.start as usize;
        let b_end = b.source_range.end as usize;
        while role_spans.peek().is_some_and(|(r, _)| r.end <= b_start) {
            role_spans.next();
        }
        b.role = role_spans
            .peek()
            .filter(|(r, _)| b_start >= r.start && b_end <= r.end)
            .map(|(_, role)| role.clone());
        while units_iter
            .peek()
            .is_some_and(|u| u.range.end <= b.source_range.start)
        {
            units_iter.next();
        }
        b.source_id = units_iter
            .peek()
            .filter(|u| b.source_range.start >= u.range.start && b.source_range.end <= u.range.end)
            .map(|u| u.source_id.clone());

        while style_cursor < all_styles.len()
            && all_styles[style_cursor].range.end <= b.source_range.start
        {
            style_cursor += 1;
        }
        let mut idx = style_cursor;
        let mut block_styles = Vec::new();
        while idx < all_styles.len() && all_styles[idx].range.start < b.source_range.end {
            let s = &all_styles[idx];
            let s_start = s.range.start.max(b.source_range.start) - b.source_range.start;
            let s_end = s.range.end.min(b.source_range.end) - b.source_range.start;
            if s_start < s_end
                && b.text.is_char_boundary(s_start as usize)
                && b.text.is_char_boundary(s_end as usize)
            {
                block_styles.push(StyleRange {
                    range: ByteRange {
                        start: s_start,
                        end: s_end,
                    },
                    style: s.style,
                });
            }
            idx += 1;
        }
        b.style_ranges = extract::coalesce_styles(block_styles);
    }

    let mut out_refs = Vec::new();
    let cover_ref = if let Some(cover) = extracted.cover {
        let r = store.put_bytes(
            "whisperbook.cover_image",
            ARTIFACT_SCHEMA_VERSION,
            &cover.media_type,
            &cover.bytes,
        )?;
        out_refs.push(r.clone());
        Some(r)
    } else {
        None
    };

    let source_text = store.put_bytes(
        "whisperbook.source_bytes",
        ARTIFACT_SCHEMA_VERSION,
        "text/plain",
        text.as_bytes(),
    )?;
    out_refs.push(source_text.clone());

    let coverage = Coverage {
        status: if source.media_type == "text/plain" {
            CoverageStatus::Complete
        } else {
            CoverageStatus::Partial
        },
        source_ranges: None,
        missing_ranges: None,
    };

    let line_layout = has_layout.then(|| {
        blocks
            .iter()
            .map(|b| {
                let b_start = b.source_range.start as usize;
                let at = line_places.partition_point(|(r, _)| r.start <= b_start);
                at.checked_sub(1)
                    .map(|i| &line_places[i])
                    .filter(|(r, _)| b_start < r.end)
                    .and_then(|(_, layout)| *layout)
                    .map_or('-', |flags| char::from(b'0' + flags))
            })
            .collect::<String>()
    });

    let raw = RawBook {
        schema_id: "whisperbook.raw_book".into(),
        schema_version: ARTIFACT_SCHEMA_VERSION,
        source_snapshot: source_ref.clone(),
        source_text,
        source_units,
        blocks,
        language: language.into(),
        title: extracted.title,
        author: extracted.author,
        cover: cover_ref,
        coverage: coverage.clone(),
        line_layout,
        toc: extracted.toc,
    };
    let raw_ref = store.put_json("whisperbook.raw_book", &raw)?;
    out_refs.push(raw_ref);

    Ok(OperationOutput {
        refs: out_refs,
        coverage,
        observations: extracted.observations,
    })
}

fn raw_block(text: &str, start: usize, end: usize) -> RawBlock {
    RawBlock {
        block_id: format!(
            "raw-{}-{}",
            start,
            &sha256_hex(&text.as_bytes()[start..end])[..12]
        ),
        text: text[start..end].into(),
        source_range: ByteRange {
            start: start as u64,
            end: end as u64,
        },
        source_id: None,
        role: None,
        style_ranges: Vec::new(),
    }
}

pub fn validate_raw(store: &Store, raw: &RawBook) -> Result<String> {
    validate_raw_with_cancel(store, raw, &CancellationToken::new())
}

pub(crate) fn validate_raw_with_cancel(
    store: &Store,
    raw: &RawBook,
    cancel: &CancellationToken,
) -> Result<String> {
    cancel.check()?;
    if raw.source_text.schema_id != "whisperbook.source_bytes"
        || raw.source_text.media_type != "text/plain"
    {
        return Err(WireError::invalid_input(
            "raw source_text must be source_bytes text/plain",
        ));
    }
    let snapshot: SourceSnapshot =
        store.read_json(&raw.source_snapshot, "whisperbook.source_snapshot")?;
    if !snapshot.language.eq_ignore_ascii_case(&raw.language) {
        return Err(WireError::invalid_input(
            "raw language differs from snapshot",
        ));
    }
    let bytes = store.read_bytes(&raw.source_text)?;
    let text = String::from_utf8(bytes.as_ref().clone())
        .map_err(|_| WireError::invalid_input("source_text is not UTF-8"))?;
    let mut ids = HashSet::with_capacity(raw.blocks.len());
    let mut end = 0u64;
    for b in &raw.blocks {
        cancel.check()?;
        if !ids.insert(&b.block_id)
            || b.source_range.start < end
            || slice_range(&text, b.source_range)? != b.text
        {
            return Err(WireError::invalid_input(
                "invalid raw block range, content or identity",
            ));
        }
        for s in &b.style_ranges {
            slice_range(&b.text, s.range)?;
            if s.range.start >= s.range.end {
                return Err(WireError::invalid_input("style_range must be non-empty"));
            }
        }
        end = b.source_range.end;
    }
    if let Some(layout) = &raw.line_layout
        && (layout.len() != raw.blocks.len() || !layout.bytes().all(|c| b"0123-".contains(&c)))
    {
        return Err(WireError::invalid_input(
            "raw line_layout must hold one of 0-3 or - per block",
        ));
    }
    let mut units: HashMap<&str, &SourceUnit> = HashMap::with_capacity(raw.source_units.len());
    let mut unit_end = 0u64;
    for u in &raw.source_units {
        cancel.check()?;
        slice_range(&text, u.range)?;
        if units.insert(u.source_id.as_str(), u).is_some() || u.range.start < unit_end {
            return Err(WireError::invalid_input(
                "invalid source unit identity or overlapping range",
            ));
        }
        unit_end = u.range.end;
    }
    for b in &raw.blocks {
        cancel.check()?;
        if let Some(id) = &b.source_id {
            let unit = units
                .get(id.as_str())
                .ok_or_else(|| WireError::invalid_input("raw block source unit missing"))?;
            if b.source_range.start < unit.range.start || b.source_range.end > unit.range.end {
                return Err(WireError::invalid_input(
                    "raw block outside its source unit",
                ));
            }
        }
    }
    if snapshot.media_type == "text/plain" {
        let snap_bytes = store.read_bytes(&snapshot.content)?;
        if snap_bytes.as_ref() != text.as_bytes() {
            let (decoded, _) = extract::decode_text_bytes(&snap_bytes, false);
            if decoded != text {
                return Err(WireError::invalid_input(
                    "plain source_text differs from snapshot",
                ));
            }
        }
    }
    Ok(text)
}

/// A repeated page-edge line comes back within this many pages when it is a running header.
const RUNNING_HEADER_PAGES: usize = 2;

/// Detect heading-form lines (case-insensitive chapters, books, parts, acts, sections,
/// prologue/epilogue/interlude, standalone uppercase Roman numerals, and markdown `#`/`##`/`###`).
fn heading_form(trimmed: &str) -> bool {
    if trimmed.starts_with("# ") || trimmed.starts_with("## ") || trimmed.starts_with("### ") {
        return true;
    }
    if trimmed.chars().count() > 120 || trimmed.ends_with([',', ';']) {
        return false;
    }
    // Normalize non-breaking / Unicode whitespace (common in French/Calibre EPUBs) to ASCII spaces.
    let normalized = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.is_empty() {
        return false;
    }
    let lower = normalized.to_lowercase();
    const NUMBERED_PREFIXES: &[&str] = &[
        "chapter ",
        "chapitre ",
        "part ",
        "partie ",
        "book ",
        "livre ",
        "act ",
        "acte ",
        "volume ",
        "tome ",
        "section ",
        "canto ",
        "chant ",
    ];
    if NUMBERED_PREFIXES.iter().any(|p| lower.starts_with(p)) {
        return true;
    }
    const STANDALONE_HEADINGS: &[&str] = &[
        "prologue",
        "epilogue",
        "épilogue",
        "preface",
        "préface",
        "foreword",
        "avant-propos",
        "interlude",
        "afterword",
        "postface",
        "introduction",
        "conclusion",
    ];
    for word in STANDALONE_HEADINGS {
        if let Some(rest) = lower.strip_prefix(word)
            && (rest.is_empty()
                || rest.starts_with(':')
                || rest.starts_with(" —")
                || rest.starts_with(" –")
                || rest.starts_with(" -")
                || rest.starts_with('—')
                || rest.starts_with('–'))
        {
            return true;
        }
    }
    is_chapter_roman_numeral(&normalized)
}

/// Standalone uppercase Roman numeral chapter markers (`II`..`L` or `I.`..`L.`).
/// Bare `"I"` without a trailing dot is excluded so English pronoun fragments are never matched.
fn is_chapter_roman_numeral(s: &str) -> bool {
    let (core, has_dot) = match s.strip_suffix('.') {
        Some(rest) => (rest, true),
        None => (s, false),
    };
    if core.is_empty()
        || core.len() > 7
        || !core.bytes().all(|b| matches!(b, b'I' | b'V' | b'X' | b'L'))
    {
        return false;
    }
    if core == "I" && !has_dot {
        return false;
    }
    parse_roman_up_to_50(core).is_some()
}

fn parse_roman_up_to_50(s: &str) -> Option<u32> {
    let mut total = 0u32;
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let val = |b: u8| match b {
            b'I' => 1,
            b'V' => 5,
            b'X' => 10,
            b'L' => 50,
            _ => 0,
        };
        let cur = val(bytes[i]);
        let next = bytes.get(i + 1).copied().map(val).unwrap_or(0);
        if cur < next {
            total += next - cur;
            i += 2;
        } else {
            total += cur;
            i += 1;
        }
    }
    if !(1..=50).contains(&total) {
        return None;
    }
    // Verify canonical Roman spelling so random strings like "IIV" or "VX" are rejected.
    let mut rem = total;
    let mut canonical = String::new();
    for &(v, sym) in &[
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ] {
        while rem >= v {
            canonical.push_str(sym);
            rem -= v;
        }
    }
    (canonical == s).then_some(total)
}

fn on_nearby_pages(pages: &[usize]) -> bool {
    pages
        .windows(2)
        .any(|pair| pair[1] - pair[0] <= RUNNING_HEADER_PAGES)
}

const TITLE_LINE_MAX_CHARS: usize = 100;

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

const WRAPPED_LINE_PERCENT: usize = 70;
const HARD_WRAPPED_FILL: usize = 85;
const HARD_WRAPPED_SHARE: usize = 80;
const MIN_WRAPPED_EVIDENCE: usize = 4;
const WRAP_WIDTHS: std::ops::RangeInclusive<usize> = 40..=120;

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

fn opens_with_dash_dialogue(trimmed: &str) -> bool {
    trimmed.starts_with('–')
        || trimmed
            .strip_prefix("--")
            .is_some_and(|rest| !rest.starts_with('-'))
}

/// Build an in-book vocabulary of unhyphenated alphabetic words (length >= 5) to guide accurate
/// line-break dehyphenation without mangling lexical hyphenated compounds like `well-being`.
fn collect_unhyphenated_vocab(raw: &RawBook) -> HashSet<String> {
    let mut vocab = HashSet::new();
    for b in &raw.blocks {
        for token in b.text.split_whitespace() {
            if token.contains('-') || token.contains('\u{00ad}') {
                continue;
            }
            let clean = token.trim_matches(|c: char| !c.is_alphabetic());
            if clean.chars().count() >= 5 && clean.chars().all(char::is_alphabetic) {
                vocab.insert(clean.to_lowercase());
            }
        }
    }
    vocab
}

fn is_lexical_compound_break(last_word: &str, next_word: &str) -> bool {
    let clean_next = next_word
        .trim_matches(|c: char| !c.is_alphabetic())
        .to_lowercase();
    if matches!(
        clean_next.as_str(),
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
            | "t"
            | "même"
            | "mêmes"
            | "être"
            | "being"
    ) {
        return true;
    }
    let stem = last_word.strip_suffix('-').unwrap_or(last_word);
    if stem.contains('-') {
        return true;
    }
    let clean_stem = stem
        .trim_matches(|c: char| !c.is_alphabetic())
        .to_lowercase();
    matches!(
        clean_stem.as_str(),
        "well"
            | "self"
            | "half"
            | "non"
            | "anti"
            | "bien"
            | "grand"
            | "avant"
            | "après"
            | "sous"
            | "haut"
            | "mi"
            | "semi"
            | "peut"
            | "au"
            | "vis"
            | "rendez"
            | "tête"
            | "chef"
    )
}

fn is_known_dehyphenated_word(word: &str) -> bool {
    matches!(
        word,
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
            | "completely"
            | "immediately"
            | "understanding"
            | "conversation"
            | "gentleman"
            | "everything"
            | "something"
            | "different"
            | "important"
            | "beautiful"
            | "character"
            | "remembered"
            | "continued"
            | "wonderful"
            | "yesterday"
            | "expression"
            | "experience"
            | "government"
            | "particular"
            | "appearance"
            | "impossible"
            | "cependant"
            | "maintenant"
            | "seulement"
            | "vraiment"
            | "différent"
            | "magnifique"
            | "personnage"
            | "longtemps"
            | "beaucoup"
            | "quelquefois"
            | "toujours"
            | "tranquille"
            | "étonnante"
            | "étonnant"
            | "monsieur"
            | "madame"
            | "mademoiselle"
            | "compagnie"
            | "mouvement"
            | "sentiment"
            | "événement"
            | "connaissance"
            | "silencieux"
            | "silencieuse"
    )
}

pub fn prepare(store: &Store, raw_ref: &ArtifactRef, language: &str) -> Result<ArtifactRef> {
    prepare_detailed(store, raw_ref, language, &CancellationToken::new())
        .map(|o| o.refs.into_iter().next().unwrap())
}

pub fn prepare_detailed(
    store: &Store,
    raw_ref: &ArtifactRef,
    language: &str,
    cancel: &CancellationToken,
) -> Result<OperationOutput> {
    cancel.check()?;
    let language = normalize_language(language)?;
    let raw: RawBook = store.read_json(raw_ref, "whisperbook.raw_book")?;
    let source = validate_raw_with_cancel(store, &raw, cancel)?;
    if !language.eq_ignore_ascii_case(&raw.language) {
        return Err(WireError::invalid_input(
            "prepare language differs from raw language",
        ));
    }
    let paginated =
        source.contains('\u{000c}') || raw.source_units.iter().any(|u| u.page.is_some());
    let plain_text = !paginated && {
        let snapshot: SourceSnapshot =
            store.read_json(&raw.source_snapshot, "whisperbook.source_snapshot")?;
        snapshot.media_type == "text/plain"
    };
    let wrapped_threshold = plain_text
        .then(|| wrapped_line_threshold(&source))
        .flatten();
    let in_book_vocab = collect_unhyphenated_vocab(&raw);

    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut edge_pages: HashMap<(&str, bool), Vec<usize>> = HashMap::new();
    if paginated {
        let page_breaks: Vec<usize> = source.match_indices('\u{000c}').map(|(i, _)| i).collect();
        for b in &raw.blocks {
            cancel.check()?;
            let (first, last) = page_edges(&source, b);
            if first != last {
                let trimmed = b.text.trim();
                *counts.entry(trimmed).or_default() += 1;
                let page = page_breaks.partition_point(|at| *at < b.source_range.start as usize);
                edge_pages.entry((trimmed, first)).or_default().push(page);
            }
        }
    }

    let mut blocks: Vec<ReadingBlock> = Vec::new();
    let mut block_source_ids: Vec<Option<String>> = Vec::new();
    let mut source_map = Vec::new();
    let line_layout = raw.line_layout.as_deref().map(str::as_bytes);
    let mut last_lines: Vec<Option<u8>> = Vec::new();
    // Track index of the last non-furniture reading block in O(1) instead of scanning backward!
    let mut last_content_index: Option<usize> = None;

    for (raw_index, b) in raw.blocks.iter().enumerate() {
        cancel.check()?;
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
            start: b.source_range.start + leading as u64,
            end: b.source_range.start + (leading + trimmed.len()) as u64,
        };
        let trimmed_styles = shift_block_styles(&b.style_ranges, leading, trimmed.len());

        let (first, last) = if paginated {
            page_edges(&source, b)
        } else {
            (false, false)
        };
        let page_edge = first || last;
        let running_header = edge_pages
            .get(&(trimmed, first))
            .is_some_and(|pages| on_nearby_pages(pages));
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
                "narration"
                    | "dialogue"
                    | "heading"
                    | "note"
                    | "furniture"
                    | "verse"
                    | "blockquote"
                    | "table"
                    | "unknown"
            ) {
                return Err(WireError::invalid_input("invalid raw role"));
            }
            role
        } else if furniture {
            "furniture"
        } else if trimmed.starts_with(['—', '«', '“', '"']) || opens_with_dash_dialogue(trimmed)
        {
            "dialogue"
        } else if heading_form(trimmed) {
            "heading"
        } else {
            "narration"
        };

        let previous_index = last_content_index;
        // O(1) amortized gap check: any intervening furniture MUST live in `blocks[previous_index + 1..]`.
        let gap_opt = previous_index.map(|index| {
            let prev_end = blocks[index].source_ranges.last().unwrap().end as usize;
            clean_gap(
                &source,
                prev_end,
                range.start as usize,
                &blocks[index + 1..],
            )
        });

        let wraps = previous_index.is_some_and(|index| {
            let prev = &blocks[index];
            let prev_end = prev.source_ranges.last().unwrap().end as usize;
            let gap = gap_opt.as_deref().unwrap();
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

        let layout_wraps = previous_index.is_some_and(|index| {
            let prev = &blocks[index];
            let gap = gap_opt.as_deref().unwrap();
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
            let gap = gap_opt.as_deref().unwrap();
            if prev.role == "dialogue"
                && trimmed.chars().next().is_some_and(char::is_lowercase)
                && gap.chars().all(char::is_whitespace)
                && gap.matches('\n').count() <= 1
            {
                role = "dialogue";
            }
        }

        let join = previous_index
            .and_then(|index| blocks.get(index))
            .filter(|prev| prev.role == role && matches!(role, "narration" | "dialogue"))
            .and_then(|prev| {
                let gap = gap_opt.as_deref().unwrap();
                let soft = prev.text.ends_with('\u{00ad}');
                let last_word = prev.text.split_whitespace().last().unwrap_or("");
                let next_word = trimmed.split_whitespace().next().unwrap_or("");
                let lower = trimmed.chars().next().is_some_and(char::is_lowercase);
                let lexical = is_lexical_compound_break(last_word, next_word);
                let stem_clean = last_word
                    .trim_end_matches('-')
                    .trim_start_matches(|c: char| !c.is_alphabetic());
                let next_clean = next_word.trim_matches(|c: char| !c.is_alphabetic());
                let joined = format!("{stem_clean}{next_clean}").to_lowercase();
                let known = is_known_dehyphenated_word(&joined) || in_book_vocab.contains(&joined);
                let hard = known
                    && prev.text.ends_with('-')
                    && !prev.text.ends_with("--")
                    && stem_clean.chars().count() >= 3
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
            let prev_idx = previous_index.unwrap();
            let prev = &mut blocks[prev_idx];
            if join_kind == 1 {
                let removed = prev.text.pop().unwrap();
                let n = removed.len_utf8() as u64;
                let map: &mut MapSegment = source_map
                    .iter_mut()
                    .rev()
                    .find(|m: &&mut MapSegment| m.block_id == prev.block_id)
                    .unwrap();
                map.reading_range.end -= n;
                map.raw_range.end -= n;
                let new_len = prev.text.len() as u64;
                for sr in &mut prev.style_ranges {
                    sr.range.end = sr.range.end.min(new_len);
                }
                prev.style_ranges.retain(|sr| sr.range.start < sr.range.end);
            } else if join_kind == 0 {
                prev.text.push(' ');
            }
            let start = prev.text.len();
            prev.text.push_str(trimmed);
            prev.source_ranges.push(range);
            for mut sr in trimmed_styles {
                sr.range.start += start as u64;
                sr.range.end += start as u64;
                prev.style_ranges.push(sr);
            }
            prev.style_ranges = extract::coalesce_styles(std::mem::take(&mut prev.style_ranges));
            last_lines[prev_idx] = line;
            source_map.push(MapSegment {
                block_id: prev.block_id.clone(),
                reading_range: ByteRange {
                    start: start as u64,
                    end: prev.text.len() as u64,
                },
                raw_block_id: b.block_id.clone(),
                raw_range: ByteRange {
                    start: leading as u64,
                    end: (leading + trimmed.len()) as u64,
                },
            });
        } else {
            let id = format!("reading-{}", b.block_id);
            source_map.push(MapSegment {
                block_id: id.clone(),
                reading_range: ByteRange {
                    start: 0,
                    end: trimmed.len() as u64,
                },
                raw_block_id: b.block_id.clone(),
                raw_range: ByteRange {
                    start: leading as u64,
                    end: (leading + trimmed.len()) as u64,
                },
            });
            let block_idx = blocks.len();
            blocks.push(ReadingBlock {
                block_id: id,
                text: trimmed.into(),
                role: role.into(),
                source_ranges: vec![range],
                language: None,
                language_ranges: Vec::new(),
                style_ranges: trimmed_styles,
            });
            block_source_ids.push(b.source_id.clone());
            last_lines.push(line);
            if role != "furniture" {
                last_content_index = Some(block_idx);
            }
        }
    }

    cancel.check()?;
    remove_soft_hyphens(&mut blocks, &mut source_map);

    let mut title = raw
        .title
        .as_deref()
        .and_then(extract::sanitize_metadata_field);
    if plain_text
        && title.is_none()
        && let Some(index) = title_line(&blocks)
    {
        blocks[index].role = "furniture".into();
        title = extract::sanitize_metadata_field(&blocks[index].text);
    }

    // Block language detection is unconditionally active in v2.0.
    tag_languages(&mut blocks, language);

    let chapters = chapter_structure(&blocks, &block_source_ids, &raw.source_units, &raw.toc);
    let author = raw
        .author
        .as_deref()
        .and_then(extract::sanitize_metadata_field);

    let book = ReadingBook {
        schema_id: "whisperbook.reading_book".into(),
        schema_version: ARTIFACT_SCHEMA_VERSION,
        raw_book: raw_ref.clone(),
        language: language.into(),
        title,
        author,
        cover: raw.cover.clone(),
        chapters,
        blocks,
        source_map,
        coverage: raw.coverage.clone(),
    };
    cancel.check()?;
    let reading_ref = store.put_json("whisperbook.reading_book", &book)?;
    Ok(OperationOutput {
        refs: vec![reading_ref],
        coverage: raw.coverage,
        observations: Vec::new(),
    })
}

fn shift_block_styles(
    styles: &[StyleRange],
    leading: usize,
    trimmed_len: usize,
) -> Vec<StyleRange> {
    if styles.is_empty() || trimmed_len == 0 {
        return Vec::new();
    }
    let lead = leading as u64;
    let end_limit = (leading + trimmed_len) as u64;
    let mut out = Vec::new();
    for s in styles {
        let a = s.range.start.max(lead);
        let z = s.range.end.min(end_limit);
        if a < z {
            out.push(StyleRange {
                range: ByteRange {
                    start: a - lead,
                    end: z - lead,
                },
                style: s.style,
            });
        }
    }
    extract::coalesce_styles(out)
}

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
                    start: r.start as u64,
                    end: r.end as u64,
                },
                language: l.code().into(),
            })
            .collect();
    }
}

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

        // Remap style_ranges across deleted soft hyphens.
        if !block.style_ranges.is_empty() {
            let mut offset_map = vec![0usize; old.len() + 1];
            let mut out_pos = 0usize;
            for (i, c) in old.char_indices() {
                offset_map[i] = out_pos;
                if c != '\u{00ad}' {
                    out_pos += c.len_utf8();
                }
            }
            offset_map[old.len()] = out_pos;
            let remapped = block
                .style_ranges
                .iter()
                .filter_map(|s| {
                    let a = offset_map.get(s.range.start as usize).copied()?;
                    let z = offset_map.get(s.range.end as usize).copied()?;
                    (a < z).then_some(StyleRange {
                        range: ByteRange {
                            start: a as u64,
                            end: z as u64,
                        },
                        style: s.style,
                    })
                })
                .collect();
            block.style_ranges = extract::coalesce_styles(remapped);
        }

        let mut removed = 0usize;
        let mut cursor = 0usize;
        for map in entries {
            let r_start = map.reading_range.start as usize;
            let r_end = map.reading_range.end as usize;
            removed += old[cursor..r_start].matches('\u{00ad}').count() * '\u{00ad}'.len_utf8();
            let text = &old[r_start..r_end];
            let mut start = 0usize;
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
                            start: (r_start + start - removed) as u64,
                            end: (r_start + end - removed) as u64,
                        },
                        raw_range: ByteRange {
                            start: map.raw_range.start + start as u64,
                            end: map.raw_range.start + end as u64,
                        },
                    });
                }
                removed += skip;
                start = end + skip;
            }
            cursor = r_end;
        }
    }
}

/// Soft ceiling above which an unheaded/oversized chapter is deterministically split on
/// scene-break or paragraph boundaries so downstream cast/conductor/voice windows stay bounded.
const MAX_AUTO_CHAPTER_BYTES: usize = 64 * 1024;
const TARGET_AUTO_CHAPTER_BYTES: usize = 48 * 1024;
const MIN_SCENE_BREAK_SPLIT_BYTES: usize = 24 * 1024;
const MIN_TRAILING_PART_BYTES: usize = 8 * 1024;

fn is_scene_break(trimmed: &str) -> bool {
    let symbols: Vec<char> = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    (3..=16).contains(&symbols.len())
        && symbols.iter().all(|c| {
            matches!(
                *c,
                '*' | '-' | '—' | '–' | '~' | '#' | '•' | '·' | '=' | '_' | '§' | '❦' | '✦' | '✧'
            )
        })
}

/// Every retained block is addressable in chapter order, including furniture.
/// Explicit headings open chapters; EPUB TOC (including `#fragment` offsets) and PDF `/Outlines`
/// supply chapter breaks and titles at their exact target block; multi-spine EPUBs without
/// headings or TOC split by spine unit; and genuinely oversized (> 64 KiB) chapters auto-split
/// deterministically on scene-break or paragraph boundaries.
fn chapter_structure(
    blocks: &[ReadingBlock],
    block_source_ids: &[Option<String>],
    source_units: &[SourceUnit],
    toc: &[TocEntry],
) -> Vec<Chapter> {
    let unit_starts: HashMap<&str, u64> = source_units
        .iter()
        .map(|u| (u.source_id.as_str(), u.range.start))
        .collect();

    let mut unit_content_blocks: HashMap<&str, Vec<usize>> = HashMap::new();
    for (idx, (block, sid)) in blocks.iter().zip(block_source_ids).enumerate() {
        if block.role != "furniture"
            && let Some(id) = sid.as_deref()
        {
            unit_content_blocks.entry(id).or_default().push(idx);
        }
    }

    // Resolve each TOC entry (unit-level or `#fragment` byte offset) to its exact target block.
    // Only skip a TOC entry when that exact target block is already a `heading` block — never let
    // a later subheading inside the same unit suppress a unit-start TOC break.
    let mut toc_breaks: HashMap<usize, &str> = HashMap::new();
    for entry in toc {
        let Some(indices) = unit_content_blocks.get(entry.source_id.as_str()) else {
            continue;
        };
        let target_idx = match entry.byte_offset {
            Some(rel_offset) => {
                let target_global = unit_starts
                    .get(entry.source_id.as_str())
                    .copied()
                    .unwrap_or(0)
                    .saturating_add(rel_offset);
                indices.iter().copied().find(|&idx| {
                    blocks[idx]
                        .source_ranges
                        .last()
                        .is_some_and(|r| r.end > target_global)
                })
            }
            None => indices.first().copied(),
        };
        if let Some(idx) = target_idx
            && blocks[idx].role != "heading"
        {
            toc_breaks.entry(idx).or_insert(entry.title.as_str());
        }
    }

    let mut chapters: Vec<Chapter> = Vec::new();
    let mut leading_furniture = Vec::new();

    for (idx, block) in blocks.iter().enumerate() {
        if chapters.is_empty() && block.role == "furniture" {
            leading_furniture.push(block.block_id.clone());
            continue;
        }
        if block.role == "heading" {
            let title = block
                .text
                .strip_prefix("### ")
                .or_else(|| block.text.strip_prefix("## "))
                .or_else(|| block.text.strip_prefix("# "))
                .unwrap_or(&block.text)
                .to_owned();
            chapters.push(Chapter {
                chapter_id: format!("chapter-{}", chapters.len() + 1),
                title,
                block_ids: std::mem::take(&mut leading_furniture),
            });
        } else if let Some(&title) = toc_breaks.get(&idx) {
            chapters.push(Chapter {
                chapter_id: format!("chapter-{}", chapters.len() + 1),
                title: title.to_owned(),
                block_ids: std::mem::take(&mut leading_furniture),
            });
        } else if chapters.is_empty() {
            chapters.push(Chapter {
                chapter_id: "chapter-1".into(),
                title: "Document".into(),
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

    // Multi-spine EPUB fallback: if a multi-file EPUB had zero headings and zero TOC matches,
    // split at spine unit boundaries instead of collapsing the entire book into one "Document".
    let spine_units_with_content: HashSet<&str> = source_units
        .iter()
        .filter(|u| u.path.is_some() && unit_content_blocks.contains_key(u.source_id.as_str()))
        .map(|u| u.source_id.as_str())
        .collect();
    if chapters.len() == 1 && chapters[0].title == "Document" && spine_units_with_content.len() >= 2
    {
        let mut spine_chapters: Vec<Chapter> = Vec::new();
        let mut lead = Vec::new();
        let mut current_unit: Option<&str> = None;
        for (block, sid) in blocks.iter().zip(block_source_ids) {
            if spine_chapters.is_empty() && block.role == "furniture" {
                lead.push(block.block_id.clone());
                continue;
            }
            if block.role != "furniture"
                && let Some(id) = sid.as_deref()
                && current_unit != Some(id)
            {
                current_unit = Some(id);
                let idx = spine_chapters.len() + 1;
                spine_chapters.push(Chapter {
                    chapter_id: format!("chapter-{idx}"),
                    title: format!("Chapter {idx}"),
                    block_ids: std::mem::take(&mut lead),
                });
            }
            if spine_chapters.is_empty() {
                spine_chapters.push(Chapter {
                    chapter_id: "chapter-1".into(),
                    title: "Chapter 1".into(),
                    block_ids: std::mem::take(&mut lead),
                });
            }
            spine_chapters
                .last_mut()
                .unwrap()
                .block_ids
                .push(block.block_id.clone());
        }
        if spine_chapters.len() >= 2 {
            chapters = spine_chapters;
        }
    }

    split_oversized_chapters(chapters, blocks)
}

fn split_oversized_chapters(chapters: Vec<Chapter>, blocks: &[ReadingBlock]) -> Vec<Chapter> {
    let block_map: HashMap<&str, &ReadingBlock> =
        blocks.iter().map(|b| (b.block_id.as_str(), b)).collect();

    let mut out: Vec<Chapter> = Vec::with_capacity(chapters.len());
    for chapter in chapters {
        let mut total_spoken_bytes = 0usize;
        let mut spoken_blocks = 0usize;
        for id in &chapter.block_ids {
            if let Some(b) = block_map.get(id.as_str())
                && b.role != "furniture"
            {
                total_spoken_bytes += b.text.len();
                spoken_blocks += 1;
            }
        }
        if total_spoken_bytes <= MAX_AUTO_CHAPTER_BYTES || spoken_blocks <= 1 {
            out.push(chapter);
            continue;
        }

        let mut parts: Vec<Vec<String>> = Vec::new();
        let mut current: Vec<String> = Vec::new();
        let mut current_bytes = 0usize;
        let mut current_spoken = 0usize;
        let mut remaining_bytes = total_spoken_bytes;

        for id in chapter.block_ids {
            let block = block_map.get(id.as_str()).copied();
            let is_spoken = block.is_some_and(|b| b.role != "furniture");
            let b_len = if is_spoken {
                block.map_or(0, |b| b.text.len())
            } else {
                0
            };
            let scene_break =
                block.is_some_and(|b| b.role != "furniture" && is_scene_break(&b.text));

            if scene_break
                && current_spoken > 0
                && current_bytes >= MIN_SCENE_BREAK_SPLIT_BYTES
                && remaining_bytes.saturating_sub(b_len) >= MIN_TRAILING_PART_BYTES
            {
                current.push(id);
                parts.push(std::mem::take(&mut current));
                current_bytes = 0;
                current_spoken = 0;
                remaining_bytes = remaining_bytes.saturating_sub(b_len);
                continue;
            }

            if is_spoken
                && current_spoken > 0
                && current_bytes + b_len > TARGET_AUTO_CHAPTER_BYTES
                && remaining_bytes >= MIN_TRAILING_PART_BYTES
            {
                parts.push(std::mem::take(&mut current));
                current_bytes = 0;
                current_spoken = 0;
            }

            current.push(id);
            if is_spoken {
                current_bytes += b_len;
                current_spoken += 1;
                remaining_bytes = remaining_bytes.saturating_sub(b_len);
            }
        }
        if !current.is_empty() {
            parts.push(current);
        }

        if parts.len() <= 1 {
            out.push(Chapter {
                chapter_id: chapter.chapter_id,
                title: chapter.title,
                block_ids: parts.into_iter().next().unwrap_or_default(),
            });
        } else {
            for (i, part_ids) in parts.into_iter().enumerate() {
                out.push(Chapter {
                    chapter_id: String::new(),
                    title: format!("{} (Part {})", chapter.title, i + 1),
                    block_ids: part_ids,
                });
            }
        }
    }

    for (i, ch) in out.iter_mut().enumerate() {
        ch.chapter_id = format!("chapter-{}", i + 1);
    }
    out
}

pub(crate) fn normalize_language(language: &str) -> Result<&'static str> {
    if language.eq_ignore_ascii_case("en") {
        Ok("en")
    } else if language.eq_ignore_ascii_case("fr") {
        Ok("fr")
    } else {
        Err(WireError::unsupported("supported languages are en and fr"))
    }
}

pub fn validate_language(language: &str) -> Result<()> {
    normalize_language(language).map(|_| ())
}

fn page_edges(source: &str, block: &RawBlock) -> (bool, bool) {
    (
        source[..block.source_range.start as usize]
            .rsplit('\u{000c}')
            .next()
            .unwrap_or("")
            .trim()
            .is_empty(),
        source[block.source_range.end as usize..]
            .split('\u{000c}')
            .next()
            .unwrap_or("")
            .trim()
            .is_empty(),
    )
}

/// O(1)-amortized gap extractor: callers pass ONLY the intervening slice `blocks[prev_idx + 1..]`,
/// eliminating the v1 `O(N^2)` full-prefix scan on large books.
fn clean_gap(source: &str, start: usize, end: usize, intervening: &[ReadingBlock]) -> String {
    let mut cursor = start;
    let mut gap = String::new();
    for b in intervening.iter().filter(|b| b.role == "furniture") {
        for r in &b.source_ranges {
            let rs = r.start as usize;
            let re = r.end as usize;
            if rs >= cursor && re <= end {
                gap.push_str(&source[cursor..rs]);
                cursor = re;
            }
        }
    }
    gap.push_str(&source[cursor..end]);
    gap
}
