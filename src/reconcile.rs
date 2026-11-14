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
pub fn reconcile(
    store: &Store,
    reading_ref: &ArtifactRef,
    corrections_ref: &ArtifactRef,
    previous_ref: Option<&ArtifactRef>,
) -> Result<ArtifactRef> {
    let reading: ReadingBook = store.json(reading_ref, "whisperbook.reading_book")?;
    let (raw, source) = validate_reading(store, &reading)?;
    let previous = if let Some(r) = previous_ref {
        let b: ReadingBook = store.json(r, "whisperbook.reading_book")?;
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
        if anchor.range.slice(anchor_text)? != anchor.quote || anchor.quote.is_empty() {
            return Err(Error::invalid(
                "anchor quote does not match its source range",
            ));
        }
        if !anchor_text[..anchor.range.start].ends_with(&anchor.prefix)
            || !anchor_text[anchor.range.end..].starts_with(&anchor.suffix)
        {
            return Err(Error::invalid("anchor context does not match its source"));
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
            // A changed source requires exact quote evidence. Repeated evidence stays ambiguous.
            let mut candidates = Vec::new();
            for b in &reading.blocks {
                for (start, _) in b.text.match_indices(&anchor.quote) {
                    let end = start + anchor.quote.len();
                    let context = b.text[..start].ends_with(&anchor.prefix)
                        && b.text[end..].starts_with(&anchor.suffix);
                    candidates.push((
                        PlacementSegment {
                            block_id: b.block_id.clone(),
                            range: ByteRange { start, end },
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
