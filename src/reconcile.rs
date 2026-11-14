use crate::{
    Error, Result,
    document::*,
    protocol::{ArtifactRef, ByteRange},
    store::Store,
};
use std::collections::{HashMap, HashSet};
pub fn validate_reading(store: &Store, reading: &ReadingBook) -> Result<(RawBook, String)> {
    let raw: RawBook = store.json(&reading.raw_book, "whisperbook.raw_book")?;
    let source = validate_raw(store, &raw)?;
    let raw_blocks: HashMap<_, _> = raw
        .blocks
        .iter()
        .map(|b| (b.block_id.as_str(), b))
        .collect();
    let mut ids = HashSet::new();
    let mut blocks = HashMap::new();
    for b in &reading.blocks {
        if !ids.insert(&b.block_id) {
            return Err(Error::invalid("duplicate reading block ID"));
        }
        blocks.insert(b.block_id.as_str(), b);
        for r in &b.source_ranges {
            r.slice(&source)?;
        }
    }
    let mut ends = HashMap::new();
    for m in &reading.source_map {
        let b = blocks
            .get(m.block_id.as_str())
            .ok_or_else(|| Error::invalid("source_map block is missing"))?;
        let r = raw_blocks
            .get(m.raw_block_id.as_str())
            .ok_or_else(|| Error::invalid("source_map raw block is missing"))?;
        if m.reading_range.slice(&b.text)? != m.raw_range.slice(&r.text)? {
            return Err(Error::invalid("source_map content differs"));
        }
        let absolute_start = r.source_range.start + m.raw_range.start;
        let absolute_end = r.source_range.start + m.raw_range.end;
        if !b
            .source_ranges
            .iter()
            .any(|range| range.start <= absolute_start && range.end >= absolute_end)
        {
            return Err(Error::invalid(
                "source_map lies outside reading provenance ranges",
            ));
        }
        if m.reading_range.start < *ends.get(&m.block_id).unwrap_or(&0) {
            return Err(Error::invalid("overlapping source map"));
        }
        ends.insert(&m.block_id, m.reading_range.end);
    }
    for c in &reading.chapters {
        for id in &c.block_ids {
            if !ids.contains(id) {
                return Err(Error::invalid("chapter references missing block"));
            }
        }
    }
    Ok((raw, source))
}
/// Reconcile reads block text only to anchor corrections, so it accepts a reading_book of
/// version 1 or 2; language tags play no part in placement. Version 1 forbids them and
/// version 2 ranges must be valid, as in the schema.
fn read_reading_book(store: &Store, r: &ArtifactRef) -> Result<ReadingBook> {
    let book: ReadingBook = store.json_versions(r, "whisperbook.reading_book", &[1, 2])?;
    for block in &book.blocks {
        if r.schema_version == 1 && (block.language.is_some() || !block.language_ranges.is_empty())
        {
            return Err(Error::invalid(
                "reading_book version 1 forbids language tags",
            ));
        }
        let mut previous_end = 0;
        for item in &block.language_ranges {
            item.range.slice(&block.text)?;
            if item.range.start < previous_end || item.range.start >= item.range.end {
                return Err(Error::invalid(
                    "language ranges must ascend and be nonempty",
                ));
            }
            previous_end = item.range.end;
        }
    }
    Ok(book)
}
pub fn reconcile(
    store: &Store,
    reading_ref: &ArtifactRef,
    corrections_ref: &ArtifactRef,
    previous_ref: Option<&ArtifactRef>,
) -> Result<ArtifactRef> {
    let reading = read_reading_book(store, reading_ref)?;
    let (raw, source) = validate_reading(store, &reading)?;
    let previous = if let Some(r) = previous_ref {
        let b = read_reading_book(store, r)?;
        let (rb, text) = validate_reading(store, &b)?;
        Some((rb, text))
    } else {
        None
    };
    let corrections: Corrections = store.json(corrections_ref, "whisperbook.corrections")?;
    let mut placements = Vec::new();
    let mut ids = HashSet::new();
    for correction in corrections.corrections {
        if !ids.insert(correction.correction_id.clone()) {
            return Err(Error::invalid("duplicate correction identity"));
        }
        if !matches!(
            correction.kind.as_str(),
            "speaker" | "role" | "text" | "inclusion" | "voice" | "regenerate"
        ) {
            return Err(Error::invalid("unknown correction kind"));
        }
        let anchor = &correction.anchor;
        let same = anchor.source_snapshot == raw.source_snapshot;
        let anchor_text = if same {
            Some(source.as_str())
        } else {
            previous
                .as_ref()
                .filter(|(r, _)| r.source_snapshot == anchor.source_snapshot)
                .map(|(_, text)| text.as_str())
        };
        let mut placement = Placement {
            correction_id: correction.correction_id,
            status: "unplaced".into(),
            block_id: None,
            range: None,
            segments: None,
            candidates: None,
        };
        let Some(anchor_text) = anchor_text else {
            placements.push(placement);
            continue;
        };
        let quoted = anchor.range.slice(anchor_text)?;
        if anchor.quote.is_empty() {
            return Err(Error::invalid("anchor quote is empty"));
        }
        // Evidence that disagrees with its own source leaves this correction unplaced.
        if quoted != anchor.quote
            || !anchor_text[..anchor.range.start].ends_with(&anchor.prefix)
            || !anchor_text[anchor.range.end..].starts_with(&anchor.suffix)
        {
            placements.push(placement);
            continue;
        }
        if same {
            let raw_blocks: HashMap<_, _> = raw.blocks.iter().map(|b| (&b.block_id, b)).collect();
            let mut segments = Vec::new();
            for m in &reading.source_map {
                let rb = raw_blocks[&m.raw_block_id];
                let start = rb.source_range.start + m.raw_range.start;
                let end = rb.source_range.start + m.raw_range.end;
                let a = start.max(anchor.range.start);
                let z = end.min(anchor.range.end);
                if a < z {
                    segments.push(PlacementSegment {
                        block_id: m.block_id.clone(),
                        range: ByteRange {
                            start: m.reading_range.start + a - start,
                            end: m.reading_range.start + z - start,
                        },
                    });
                }
            }
            attach(&mut placement, coalesce(segments));
        } else {
            // A changed source requires normalised quote evidence. Repeated evidence stays ambiguous.
            let quotes = quote_variants(&anchor.quote);
            let prefixes = quote_variants(&anchor.prefix);
            let suffixes = quote_variants(&anchor.suffix);
            let mut candidates: Vec<(PlacementSegment, bool)> = Vec::new();
            for b in &reading.blocks {
                let (norm, map) = normalise(&b.text);
                let mut found: Vec<(usize, usize, usize, usize)> = Vec::new();
                for q in &quotes {
                    let q = normalise(q).0;
                    let q = q.trim();
                    if q.is_empty() {
                        continue;
                    }
                    for (start, _) in norm.match_indices(q) {
                        let end = start + q.len();
                        let i = map.partition_point(|m| m.0 < start);
                        let j = map.partition_point(|m| m.0 < end);
                        if i < j {
                            found.push((map[i].1, map[j - 1].2, start, end));
                        }
                    }
                }
                found.sort_unstable();
                found.dedup_by_key(|f| (f.0, f.1));
                for (os, oe, ns, ne) in found {
                    let before = norm[..ns].trim_end();
                    let after = norm[ne..].trim_start();
                    let context = prefixes
                        .iter()
                        .any(|p| before.ends_with(normalise(p).0.trim()))
                        && suffixes
                            .iter()
                            .any(|p| after.starts_with(normalise(p).0.trim()));
                    candidates.push((
                        PlacementSegment {
                            block_id: b.block_id.clone(),
                            range: ByteRange { start: os, end: oe },
                        },
                        context,
                    ));
                }
            }
            let contextual: Vec<_> = candidates
                .iter()
                .filter(|(_, c)| *c)
                .map(|(s, _)| s.clone())
                .collect();
            let chosen = if contextual.is_empty() {
                candidates.into_iter().map(|(s, _)| s).collect()
            } else {
                contextual
            };
            if chosen.len() == 1 {
                attach(&mut placement, chosen)
            } else if !chosen.is_empty() {
                placement.status = "ambiguous".into();
                placement.candidates = Some(chosen);
            }
        }
        placements.push(placement);
    }
    store.write_json(
        "whisperbook.reconciliation",
        &Reconciliation {
            schema_id: "whisperbook.reconciliation".into(),
            schema_version: 1,
            reading_book: reading_ref.clone(),
            corrections: corrections_ref.clone(),
            placements,
        },
    )
}
fn attach(p: &mut Placement, segments: Vec<PlacementSegment>) {
    if segments.is_empty() {
        return;
    }
    p.status = "attached".into();
    if segments.len() == 1 {
        p.block_id = Some(segments[0].block_id.clone());
        p.range = Some(segments[0].range.clone());
    } else {
        p.segments = Some(segments);
    }
}
fn coalesce(segments: Vec<PlacementSegment>) -> Vec<PlacementSegment> {
    let mut out: Vec<PlacementSegment> = Vec::new();
    for s in segments {
        if let Some(last) = out.last_mut()
            && last.block_id == s.block_id
            && last.range.end == s.range.start
        {
            last.range.end = s.range.end;
            continue;
        }
        out.push(s);
    }
    out
}
/// Normalise for comparison: NFC per starter cluster, whitespace runs to one
/// space, typographic quotes folded, soft hyphens dropped. The map holds
/// `(normalised_start, original_start, original_end)` per normalised char so
/// matches convert back to exact original byte ranges on cluster boundaries.
fn normalise(s: &str) -> (String, Vec<(usize, usize, usize)>) {
    use unicode_normalization::{UnicodeNormalization, char::canonical_combining_class};
    fn flush(
        chunk: &mut String,
        span: (usize, usize),
        out: &mut String,
        map: &mut Vec<(usize, usize, usize)>,
    ) {
        for c in chunk.nfc() {
            map.push((out.len(), span.0, span.1));
            out.push(c);
        }
        chunk.clear();
    }
    let mut out = String::new();
    let mut map: Vec<(usize, usize, usize)> = Vec::new();
    let mut chunk = String::new();
    let mut span = (0, 0);
    let mut in_ws = false;
    for (i, c) in s.char_indices() {
        let end = i + c.len_utf8();
        if c == '\u{00ad}' {
            continue;
        }
        if c.is_whitespace() {
            flush(&mut chunk, span, &mut out, &mut map);
            if in_ws {
                map.last_mut().unwrap().2 = end;
            } else {
                map.push((out.len(), i, end));
                out.push(' ');
                in_ws = true;
            }
            continue;
        }
        in_ws = false;
        let c = match c {
            '\u{2018}' | '\u{2019}' | '\u{201b}' | '\u{02bc}' | '\u{2032}' => '\'',
            '\u{201c}' | '\u{201d}' | '\u{201e}' | '\u{00ab}' | '\u{00bb}' => '"',
            c => c,
        };
        if chunk.is_empty() {
            span.0 = i;
        } else if canonical_combining_class(c) == 0 {
            flush(&mut chunk, span, &mut out, &mut map);
            span.0 = i;
        }
        chunk.push(c);
        span.1 = end;
    }
    flush(&mut chunk, span, &mut out, &mut map);
    (out, map)
}
/// A line-end hyphen between letters is repaired by this module either by
/// dropping the hyphen or by keeping it without the break. Try both, plus the
/// plain whitespace-collapsed form.
fn quote_variants(q: &str) -> Vec<String> {
    let chars: Vec<char> = q.chars().collect();
    let mut sites = Vec::new();
    for (i, c) in chars.iter().enumerate() {
        if matches!(c, '-' | '\u{2010}' | '\u{2011}') && i > 0 && chars[i - 1].is_alphabetic() {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            if j > i + 1
                && j < chars.len()
                && chars[j].is_alphabetic()
                && chars[i + 1..j]
                    .iter()
                    .any(|c| matches!(c, '\n' | '\u{000c}'))
            {
                sites.push((i, j));
            }
        }
    }
    let mut out = vec![q.to_string()];
    if sites.is_empty() {
        return out;
    }
    // 0 = collapse only, 1 = drop hyphen and break, 2 = keep hyphen, drop break.
    let rebuild = |choices: &dyn Fn(usize) -> u8| {
        let mut s = String::new();
        let mut i = 0;
        let mut k = 0;
        while i < chars.len() {
            if k < sites.len() && sites[k].0 == i {
                match choices(k) {
                    1 => {}
                    2 => s.push(chars[i]),
                    _ => s.extend(&chars[i..sites[k].1]),
                }
                i = sites[k].1;
                k += 1;
            } else {
                s.push(chars[i]);
                i += 1;
            }
        }
        s
    };
    if sites.len() <= 3 {
        for n in 1..3usize.pow(sites.len() as u32) {
            let v = rebuild(&|k| ((n / 3usize.pow(k as u32)) % 3) as u8);
            out.push(v);
        }
    } else {
        out.push(rebuild(&|_| 1));
        out.push(rebuild(&|_| 2));
    }
    out
}
