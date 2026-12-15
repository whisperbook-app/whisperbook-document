//! Durable correction re-anchoring (`document.reconcile`, Contracts v2.0).
use crate::document::*;
use std::collections::{HashMap, HashSet};
use whisperbook_wire::{
    ARTIFACT_SCHEMA_VERSION, ArtifactRef, ByteRange, CancellationToken, Coverage, CoverageStatus,
    Result, Store, WireError,
};

pub fn validate_reading(store: &Store, reading: &ReadingBook) -> Result<(RawBook, String)> {
    validate_reading_with_cancel(store, reading, &CancellationToken::new())
}

fn validate_reading_with_cancel(
    store: &Store,
    reading: &ReadingBook,
    cancel: &CancellationToken,
) -> Result<(RawBook, String)> {
    cancel.check()?;
    let raw: RawBook = store.read_json(&reading.raw_book, "whisperbook.raw_book")?;
    let source = validate_raw_with_cancel(store, &raw, cancel)?;
    let raw_blocks: HashMap<_, _> = raw
        .blocks
        .iter()
        .map(|b| (b.block_id.as_str(), b))
        .collect();
    let mut ids = HashSet::with_capacity(reading.blocks.len());
    let mut blocks = HashMap::with_capacity(reading.blocks.len());
    for b in &reading.blocks {
        cancel.check()?;
        if !ids.insert(&b.block_id) {
            return Err(WireError::invalid_input("duplicate reading block ID"));
        }
        blocks.insert(b.block_id.as_str(), b);
        for r in &b.source_ranges {
            slice_range(&source, *r)?;
        }
        let mut prev_lang_end = 0u64;
        for lr in &b.language_ranges {
            slice_range(&b.text, lr.range)?;
            if lr.range.start < prev_lang_end || lr.range.start >= lr.range.end {
                return Err(WireError::invalid_input(
                    "language ranges must ascend and be nonempty",
                ));
            }
            prev_lang_end = lr.range.end;
        }
        for sr in &b.style_ranges {
            slice_range(&b.text, sr.range)?;
            if sr.range.start >= sr.range.end {
                return Err(WireError::invalid_input("style ranges must be nonempty"));
            }
        }
    }
    let mut ends: HashMap<&String, u64> = HashMap::new();
    for m in &reading.source_map {
        cancel.check()?;
        let b = blocks
            .get(m.block_id.as_str())
            .ok_or_else(|| WireError::invalid_input("source_map block is missing"))?;
        let r = raw_blocks
            .get(m.raw_block_id.as_str())
            .ok_or_else(|| WireError::invalid_input("source_map raw block is missing"))?;
        if slice_range(&b.text, m.reading_range)? != slice_range(&r.text, m.raw_range)? {
            return Err(WireError::invalid_input("source_map content differs"));
        }
        let absolute_start = r.source_range.start + m.raw_range.start;
        let absolute_end = r.source_range.start + m.raw_range.end;
        if !b
            .source_ranges
            .iter()
            .any(|range| range.start <= absolute_start && range.end >= absolute_end)
        {
            return Err(WireError::invalid_input(
                "source_map lies outside reading provenance ranges",
            ));
        }
        if m.reading_range.start < *ends.get(&m.block_id).unwrap_or(&0) {
            return Err(WireError::invalid_input("overlapping source map"));
        }
        ends.insert(&m.block_id, m.reading_range.end);
    }
    for c in &reading.chapters {
        for id in &c.block_ids {
            if !ids.contains(id) {
                return Err(WireError::invalid_input("chapter references missing block"));
            }
        }
    }
    Ok((raw, source))
}

pub fn reconcile(
    store: &Store,
    reading_ref: &ArtifactRef,
    corrections_ref: &ArtifactRef,
    previous_ref: Option<&ArtifactRef>,
) -> Result<ArtifactRef> {
    reconcile_detailed(
        store,
        reading_ref,
        corrections_ref,
        previous_ref,
        &CancellationToken::new(),
    )
    .map(|o| o.refs.into_iter().next().unwrap())
}

pub fn reconcile_detailed(
    store: &Store,
    reading_ref: &ArtifactRef,
    corrections_ref: &ArtifactRef,
    previous_ref: Option<&ArtifactRef>,
    cancel: &CancellationToken,
) -> Result<OperationOutput> {
    cancel.check()?;
    let reading: ReadingBook = store.read_json(reading_ref, "whisperbook.reading_book")?;
    let (raw, source) = validate_reading_with_cancel(store, &reading, cancel)?;
    let previous = if let Some(r) = previous_ref {
        let b: ReadingBook = store.read_json(r, "whisperbook.reading_book")?;
        let (rb, text) = validate_reading_with_cancel(store, &b, cancel)?;
        Some((rb, text))
    } else {
        None
    };
    let corrections: Corrections = store.read_json(corrections_ref, "whisperbook.corrections")?;
    let raw_blocks: HashMap<_, _> = raw.blocks.iter().map(|b| (&b.block_id, b)).collect();

    // Lazily pre-normalize reading blocks at most ONCE across all changed-source corrections.
    type NormalizedBlock<'a> = (&'a str, String, Vec<(usize, usize, usize)>);
    let mut normalized_blocks: Option<Vec<NormalizedBlock<'_>>> = None;

    let mut placements = Vec::with_capacity(corrections.corrections.len());
    let mut ids = HashSet::with_capacity(corrections.corrections.len());
    for correction in corrections.corrections {
        cancel.check()?;
        if !ids.insert(correction.correction_id.clone()) {
            return Err(WireError::invalid_input("duplicate correction identity"));
        }
        if !matches!(
            correction.kind.as_str(),
            "speaker" | "role" | "text" | "inclusion" | "voice" | "regenerate"
        ) {
            return Err(WireError::invalid_input("unknown correction kind"));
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
        let quoted = slice_range(anchor_text, anchor.range)?;
        if anchor.quote.is_empty() {
            return Err(WireError::invalid_input("anchor quote is empty"));
        }
        let a_start = anchor.range.start as usize;
        let a_end = anchor.range.end as usize;
        if quoted != anchor.quote
            || !anchor_text[..a_start].ends_with(&anchor.prefix)
            || !anchor_text[a_end..].starts_with(&anchor.suffix)
        {
            placements.push(placement);
            continue;
        }
        if same {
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
            let norm_blocks = normalized_blocks.get_or_insert_with(|| {
                reading
                    .blocks
                    .iter()
                    .map(|b| {
                        let (norm, map) = normalise(&b.text);
                        (b.block_id.as_str(), norm, map)
                    })
                    .collect()
            });
            let quotes: Vec<String> = quote_variants(&anchor.quote)
                .into_iter()
                .map(|q| normalise(&q).0.trim().to_owned())
                .filter(|q| !q.is_empty())
                .collect();
            let prefixes: Vec<String> = quote_variants(&anchor.prefix)
                .into_iter()
                .map(|p| normalise(&p).0.trim().to_owned())
                .collect();
            let suffixes: Vec<String> = quote_variants(&anchor.suffix)
                .into_iter()
                .map(|p| normalise(&p).0.trim().to_owned())
                .collect();
            let mut candidates: Vec<(PlacementSegment, bool)> = Vec::new();
            for (block_id, norm, map) in norm_blocks.iter() {
                let mut found: Vec<(usize, usize, usize, usize)> = Vec::new();
                for q in &quotes {
                    for (start, _) in norm.match_indices(q.as_str()) {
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
                    let context = prefixes.iter().any(|p| before.ends_with(p.as_str()))
                        && suffixes.iter().any(|p| after.starts_with(p.as_str()));
                    candidates.push((
                        PlacementSegment {
                            block_id: (*block_id).to_owned(),
                            range: ByteRange {
                                start: os as u64,
                                end: oe as u64,
                            },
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
                attach(&mut placement, chosen);
            } else if !chosen.is_empty() {
                placement.status = "ambiguous".into();
                placement.candidates = Some(chosen);
            }
        }
        placements.push(placement);
    }

    let rec_ref = store.put_json(
        "whisperbook.reconciliation",
        &Reconciliation {
            schema_id: "whisperbook.reconciliation".into(),
            schema_version: ARTIFACT_SCHEMA_VERSION,
            reading_book: reading_ref.clone(),
            corrections: corrections_ref.clone(),
            placements,
        },
    )?;

    Ok(OperationOutput {
        refs: vec![rec_ref],
        coverage: Coverage {
            status: CoverageStatus::Complete,
            source_ranges: None,
            missing_ranges: None,
        },
        observations: Vec::new(),
    })
}

fn attach(p: &mut Placement, segments: Vec<PlacementSegment>) {
    if segments.is_empty() {
        return;
    }
    p.status = "attached".into();
    if segments.len() == 1 {
        p.block_id = Some(segments[0].block_id.clone());
        p.range = Some(segments[0].range);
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
