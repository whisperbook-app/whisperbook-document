use serde_json::{Map, Value, json};
use std::{
    ffi::{CStr, CString},
    io::{Cursor, Write},
};
use whisperbook_document::{ADAPTER_ID, ADAPTER_VERSION, document::*, extract, reconcile};
use whisperbook_wire::{
    ARTIFACT_SCHEMA_VERSION, Accelerator, Anchor, ArtifactRef, ByteRange, CancellationToken,
    CoverageStatus, ErrorCode, Event, ExecutionProfile, Invocation, Limits, OPERATION_VERSION,
    Request, RuntimeHints, Store, StoreLimits, TextStyle, WIRE_VERSION,
};

struct Fixture {
    dir: tempfile::TempDir,
    refs: Vec<ArtifactRef>,
}

impl Fixture {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            refs: Vec::new(),
        }
    }

    fn store(&self) -> Store {
        Store::granted(self.dir.path(), &self.refs, StoreLimits::default())
    }

    fn pipeline(&mut self, text: &str, lang: &str) -> (ArtifactRef, ArtifactRef, ArtifactRef) {
        let captured = capture(
            &self.store(),
            text.as_bytes(),
            "text/plain",
            "authored fixture",
            lang,
        )
        .unwrap();
        let snapshot = captured.last().unwrap().clone();
        self.refs.extend(captured);
        let extracted = extract_book(&self.store(), &snapshot).unwrap();
        let raw = extracted.last().unwrap().clone();
        self.refs.extend(extracted);
        let reading = prepare(&self.store(), &raw, lang).unwrap();
        self.refs.push(reading.clone());
        (snapshot, raw, reading)
    }

    fn value<T: serde::de::DeserializeOwned>(&self, r: &ArtifactRef) -> T {
        serde_json::from_slice(&self.store().read_bytes(r).unwrap()).unwrap()
    }

    fn invoke(&mut self, operation: &str, payload: Value) -> ArtifactRef {
        self.invoke_with(operation, payload, None, None)
    }

    fn invoke_with(
        &mut self,
        operation: &str,
        payload: Value,
        hints: Option<RuntimeHints>,
        limits: Option<Limits>,
    ) -> ArtifactRef {
        let i = Invocation {
            execution_id: "document-fixture".into(),
            attempt_id: "1".into(),
            request: Request {
                operation_id: operation.into(),
                operation_version: OPERATION_VERSION,
                payload,
                input_artifacts: self.refs.clone(),
                required_features: vec![],
                execution_profile: profile_with_hints(hints),
            },
            limits,
        };
        let events = whisperbook_document::execute(&i, self.dir.path());
        assert!(
            matches!(events.last(), Some(Event::Completed { .. })),
            "{events:?}"
        );
        let outputs: Vec<ArtifactRef> = events
            .into_iter()
            .filter_map(|e| match e {
                Event::Artifact { artifact, .. } => Some(artifact),
                _ => None,
            })
            .collect();
        let output = outputs.last().unwrap().clone();
        self.refs.extend(outputs);
        output
    }

    fn binary_pipeline(
        &mut self,
        bytes: &[u8],
        media: &str,
        lang: &str,
    ) -> (ArtifactRef, ArtifactRef, ArtifactRef) {
        let content = self
            .store()
            .put_bytes(
                "whisperbook.source_bytes",
                ARTIFACT_SCHEMA_VERSION,
                media,
                bytes,
            )
            .unwrap();
        self.refs.push(content.clone());
        let snapshot = self.invoke(
            "document.capture",
            json!({
                "content_artifact": content,
                "media_type": media,
                "source_name": "authored ENFR fixture",
                "language": lang
            }),
        );
        let raw = self.invoke("document.extract", json!({"source_snapshot": snapshot}));
        let reading = self.invoke(
            "document.prepare",
            json!({"raw_book": raw, "language": lang}),
        );
        (snapshot, raw, reading)
    }

    fn reconcile_op(
        &mut self,
        reading: &ArtifactRef,
        corrections: &Corrections,
        previous: Option<&ArtifactRef>,
    ) -> Reconciliation {
        let c = self
            .store()
            .put_json("whisperbook.corrections", corrections)
            .unwrap();
        self.refs.push(c.clone());
        let mut payload = json!({"reading_book": reading, "corrections": c});
        if let Some(prev) = previous {
            payload["previous_reading_book"] = serde_json::to_value(prev).unwrap();
        }
        let r = self.invoke("document.reconcile", payload);
        self.value(&r)
    }
}

fn profile() -> ExecutionProfile {
    profile_with_hints(None)
}

fn profile_with_hints(runtime_hints: Option<RuntimeHints>) -> ExecutionProfile {
    ExecutionProfile {
        profile_id: "default".into(),
        adapter_id: ADAPTER_ID.into(),
        adapter_version: ADAPTER_VERSION.into(),
        model_assets: vec![],
        semantic_settings: Map::new(),
        runtime_hints,
    }
}

fn make_corrections(snapshot: ArtifactRef, text: &str, start: usize, end: usize) -> Corrections {
    Corrections {
        schema_id: "whisperbook.corrections".into(),
        schema_version: ARTIFACT_SCHEMA_VERSION,
        corrections: vec![Correction {
            correction_id: "c1".into(),
            logical_target_id: "accepted-host-id".into(),
            kind: "role".into(),
            value: "dialogue".into(),
            made_at: "2026-12-04T00:00:00Z".into(),
            anchor: Anchor {
                source_snapshot: snapshot,
                range: ByteRange {
                    start: start as u64,
                    end: end as u64,
                },
                quote: text[start..end].into(),
                prefix: String::new(),
                suffix: String::new(),
            },
        }],
    }
}

fn assert_complete_chapter_order(book: &ReadingBook) {
    let assigned: Vec<&str> = book
        .chapters
        .iter()
        .flat_map(|c| c.block_ids.iter().map(String::as_str))
        .collect();
    let expected: Vec<&str> = book.blocks.iter().map(|b| b.block_id.as_str()).collect();
    assert_eq!(assigned, expected);
}

fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in entries {
        z.start_file(
            *name,
            zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Deflated),
        )
        .unwrap();
        z.write_all(bytes).unwrap();
    }
    z.finish().unwrap().into_inner()
}

fn pdf_fixture(lines: &[&str]) -> String {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>".into(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        {
            let stream = format!(
                "BT /F1 12 Tf 72 700 Td {} ET",
                lines
                    .iter()
                    .enumerate()
                    .map(|(i, line)| format!("{}({}) Tj", if i == 0 { "" } else { "0 -20 Td " }, line))
                    .collect::<Vec<_>>()
                    .join(" ")
            );
            format!(
                "<< /Length {} >>\nstream\n{}\nendstream",
                stream.len(),
                stream
            )
        },
    ];
    let mut pdf = String::from("%PDF-1.4\n");
    let mut offsets = vec![0];
    for (i, obj) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.push_str(&format!("{} 0 obj\n{}\nendobj\n", i + 1, obj));
    }
    let xref = pdf.len();
    pdf.push_str("xref\n0 6\n0000000000 65535 f \n");
    for offset in &offsets[1..] {
        pdf.push_str(&format!("{offset:010} 00000 n \n"));
    }
    pdf.push_str(&format!(
        "trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
    ));
    pdf
}

#[test]
fn utf8_french_dehyphenation_lexical_hyphens_and_cross_page() {
    let mut f = Fixture::new();
    let text = "Chapitre 1\n\nUne trans-\u{000c}formation étonnante.\n\n— Oui, dit-\nil, c’est très bien.\n\nLe bien-\nêtre demeure.\n\nUn dévelop-\npement utile.";
    let (_, raw, r) = f.pipeline(text, "fr");
    let b: ReadingBook = f.value(&r);
    assert_eq!(b.schema_version, ARTIFACT_SCHEMA_VERSION);
    let joined = b
        .blocks
        .iter()
        .map(|b| b.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(joined.contains("transformation étonnante."), "{joined}");
    assert!(joined.contains("dit-il"), "{joined}");
    assert!(joined.contains("bien-être"), "{joined}");
    assert!(joined.contains("développement utile."), "{joined}");
    let rb: RawBook = f.value(&raw);
    assert_eq!(
        f.store().read_bytes(&rb.source_text).unwrap().as_slice(),
        text.as_bytes()
    );
    for m in b.source_map {
        let read = b.blocks.iter().find(|b| b.block_id == m.block_id).unwrap();
        let raw = rb
            .blocks
            .iter()
            .find(|b| b.block_id == m.raw_block_id)
            .unwrap();
        assert_eq!(
            slice_range(&read.text, m.reading_range).unwrap(),
            slice_range(&raw.text, m.raw_range).unwrap()
        );
    }
    assert!(slice_range("é", ByteRange { start: 1, end: 2 }).is_err());
}

#[test]
fn english_in_book_vocab_dehyphenation_and_compound_preservation() {
    let mut f = Fixture::new();
    let (_, _, r) = f.pipeline(
        "Elizabeth walked past the garden.\n\nEliza-\nbeth paused.\n\nAn infor-\nmation source.\n\nA well-\nbeing project.\n\nA remark\u{00ad}\nable result.\n\nShe was com-\npletely sure.",
        "en",
    );
    let b: ReadingBook = f.value(&r);
    let s = b
        .blocks
        .iter()
        .map(|b| b.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(s.contains("Elizabeth paused."), "{s}");
    assert!(s.contains("information"), "{s}");
    assert!(s.contains("well-being"), "{s}");
    assert!(s.contains("remarkable"), "{s}");
    assert!(s.contains("completely sure."), "{s}");
}

#[test]
fn furniture_is_retained_and_restorable() {
    let mut f = Fixture::new();
    let (_, raw, r) = f.pipeline(
        "Header\nFirst paragraph.\n12\u{000c}Header\nSecond paragraph.\n13",
        "en",
    );
    let book: ReadingBook = f.value(&r);
    assert!(
        book.blocks
            .iter()
            .any(|b| b.text == "12" && b.role == "furniture")
    );
    assert_eq!(
        book.blocks
            .iter()
            .filter(|b| b.text == "Header" && b.role == "furniture")
            .count(),
        2
    );
    assert_complete_chapter_order(&book);
    let original: RawBook = f.value(&raw);
    assert!(original.blocks.iter().any(|b| b.text == "12"));
}

#[test]
fn reanchor_same_source_split_merge_and_changed_source_ambiguity() {
    let mut f = Fixture::new();
    let text = "Élodie waits.\n\nA second paragraph.";
    let (snapshot, _, reading) = f.pipeline(text, "fr");
    let c = make_corrections(snapshot, text, 0, text.len());
    let r = f.reconcile_op(&reading, &c, None);
    assert_eq!(r.schema_version, ARTIFACT_SCHEMA_VERSION);
    assert_eq!(r.placements[0].status, "attached");
    assert_eq!(r.placements[0].segments.as_ref().unwrap().len(), 2);

    let old = "A phrase.";
    let (snapshot, _, previous) = f.pipeline(old, "en");
    let c = make_corrections(snapshot, old, 0, old.len());
    let (_, _, current) = f.pipeline("A phrase.\n\nA phrase.", "en");
    let r = f.reconcile_op(&current, &c, Some(&previous));
    assert_eq!(r.placements[0].status, "ambiguous");
    assert!(r.placements[0].block_id.is_none());
    assert_eq!(r.placements[0].candidates.as_ref().unwrap().len(), 2);

    let r = f.reconcile_op(&current, &c, None);
    assert_eq!(r.placements[0].status, "unplaced");
}

#[test]
fn reconcile_accepts_host_projected_reading_book_with_unknown_top_level_fields() {
    let mut f = Fixture::new();
    let text = "Chapter 1\n\nZoë raised the lamp.";
    let (snapshot, _, reading_ref) = f.pipeline(text, "en");
    let mut reading_json: Value = f.value(&reading_ref);
    reading_json["projection_of"] = serde_json::to_value(&reading_ref).unwrap();
    reading_json["correction_ids"] = json!(["host-c0"]);
    reading_json["correction_map"] = json!([]);
    let projected_ref = f
        .store()
        .put_json("whisperbook.reading_book", &reading_json)
        .unwrap();
    f.refs.push(projected_ref.clone());

    let c = make_corrections(snapshot, text, 11, text.len());
    let rec = f.reconcile_op(&projected_ref, &c, None);
    assert_eq!(rec.placements[0].status, "attached");
}

#[test]
fn epub_metadata_cover_toc_styles_and_empty_cover_spine_item() {
    let fake_png: &[u8] = b"\x89PNG\r\n\x1a\nfake-cover-bytes";
    // Realistic incompressible 9 MiB non-spine illustration (> 8 MiB text member cap,
    // which previously crashed EPUB extraction before v2 separated media from text budget).
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let large_illustration: Vec<u8> = (0..(9 * 1024 * 1024))
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state & 0xFF) as u8
        })
        .collect();
    let opf = br#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" xmlns:dc="http://purl.org/dc/elements/1.1/">
  <metadata>
    <dc:title>  The Glass Lantern  </dc:title>
    <dc:creator>Clara Vance</dc:creator>
    <meta name="cover" content="cover-img"/>
  </metadata>
  <manifest>
    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
    <item id="cover-img" href="images/cover.png" media-type="image/png" properties="cover-image"/>
    <item id="plate" href="images/plate.jpg" media-type="image/jpeg"/>
    <item id="cover-page" href="cover.xhtml" media-type="application/xhtml+xml"/>
    <item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
    <item id="ch2" href="ch2.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine>
    <itemref idref="cover-page"/>
    <itemref idref="ch1"/>
    <itemref idref="ch2"/>
  </spine>
</package>"#;
    let nav = br#"<html xmlns="http://www.w3.org/1999/xhtml"><body><nav><ol>
      <li><a href="ch1.xhtml">The Arrival</a></li>
      <li><a href="ch2.xhtml">The Storm</a></li>
    </ol></nav></body></html>"#;
    let bytes = build_zip(&[
        (
            "META-INF/container.xml",
            br#"<container><rootfiles><rootfile full-path="OPS/book.opf"/></rootfiles></container>"#,
        ),
        ("OPS/book.opf", opf),
        ("OPS/nav.xhtml", nav),
        ("OPS/images/cover.png", fake_png),
        ("OPS/images/plate.jpg", &large_illustration),
        (
            "OPS/cover.xhtml",
            br#"<html><body><img src="images/cover.png" alt="Cover"/></body></html>"#,
        ),
        (
            "OPS/ch1.xhtml",
            br#"<html><body><p>She thought <em>not again</em> and stepped <strong>forward</strong>.</p></body></html>"#,
        ),
        (
            "OPS/ch2.xhtml",
            br#"<html><body><p>Rain hammered the slate roof.</p></body></html>"#,
        ),
    ]);

    let mut f = Fixture::new();
    let (_, raw_ref, reading_ref) = f.binary_pipeline(&bytes, "application/epub+zip", "en");
    let raw: RawBook = f.value(&raw_ref);
    let reading: ReadingBook = f.value(&reading_ref);

    assert_eq!(raw.title.as_deref(), Some("The Glass Lantern"));
    assert_eq!(raw.author.as_deref(), Some("Clara Vance"));
    assert_eq!(reading.title.as_deref(), Some("The Glass Lantern"));
    assert_eq!(reading.author.as_deref(), Some("Clara Vance"));
    let cover = reading.cover.as_ref().expect("cover image ref");
    assert_eq!(cover.schema_id, "whisperbook.cover_image");
    assert_eq!(cover.media_type, "image/png");
    assert_eq!(f.store().read_bytes(cover).unwrap().as_slice(), fake_png);

    // Chapters derived from EPUB 3 NAV TOC because ch1/ch2 have no <h1> tags!
    let titles: Vec<&str> = reading.chapters.iter().map(|c| c.title.as_str()).collect();
    assert_eq!(titles, ["The Arrival", "The Storm"]);

    // Inline style_ranges extracted accurately on UTF-8 byte boundaries.
    let b0 = &reading.blocks[0];
    assert_eq!(b0.text, "She thought not again and stepped forward.");
    assert_eq!(b0.style_ranges.len(), 2);
    assert_eq!(
        slice_range(&b0.text, b0.style_ranges[0].range).unwrap(),
        "not again"
    );
    assert_eq!(b0.style_ranges[0].style, TextStyle::Italic);
    assert_eq!(
        slice_range(&b0.text, b0.style_ranges[1].range).unwrap(),
        "forward"
    );
    assert_eq!(b0.style_ranges[1].style, TextStyle::Bold);
}

#[test]
fn pdf_info_metadata_and_outlines_supply_title_author_and_chapters() {
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R /Outlines 8 0 R >>".to_string(),
        "<< /Type /Pages /Kids [4 0 R 6 0 R] /Count 2 >>".into(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R >>".into(),
        {
            let s = "BT /F1 12 Tf 72 700 Td (Opening page text.) Tj ET";
            format!("<< /Length {} >>\nstream\n{s}\nendstream", s.len())
        },
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents 7 0 R >>".into(),
        {
            let s = "BT /F1 12 Tf 72 700 Td (Second section text.) Tj ET";
            format!("<< /Length {} >>\nstream\n{s}\nendstream", s.len())
        },
        "<< /Type /Outlines /First 9 0 R /Last 10 0 R /Count 2 >>".into(),
        "<< /Title (Part One: Dawn) /Parent 8 0 R /Next 10 0 R /Dest [4 0 R /Fit] >>".into(),
        "<< /Title (Part Two: Dusk) /Parent 8 0 R /Prev 9 0 R /Dest [6 0 R /Fit] >>".into(),
        "<< /Title (PDF Outline Novel) /Author (M. Author) >>".into(),
    ];
    let _ = &mut objects;
    let mut pdf = String::from("%PDF-1.4\n");
    let mut offsets = vec![0];
    for (i, obj) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.push_str(&format!("{} 0 obj\n{obj}\nendobj\n", i + 1));
    }
    let xref = pdf.len();
    pdf.push_str(&format!(
        "xref\n0 {}\n0000000000 65535 f \n",
        objects.len() + 1
    ));
    for offset in &offsets[1..] {
        pdf.push_str(&format!("{offset:010} 00000 n \n"));
    }
    pdf.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R /Info 11 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    ));

    let mut f = Fixture::new();
    let (_, _, reading_ref) = f.binary_pipeline(pdf.as_bytes(), "application/pdf", "en");
    let reading: ReadingBook = f.value(&reading_ref);
    assert_eq!(reading.title.as_deref(), Some("PDF Outline Novel"));
    assert_eq!(reading.author.as_deref(), Some("M. Author"));
    let titles: Vec<&str> = reading.chapters.iter().map(|c| c.title.as_str()).collect();
    assert_eq!(titles, ["Part One: Dawn", "Part Two: Dusk"]);
}

#[test]
fn windows_1252_plain_text_captures_and_prepares_cleanly() {
    let mut f = Fixture::new();
    let raw_bytes = b"Chapitre 1\n\n\xc9lodie entra au caf\xe9 \x97 elle sourit.";
    let (_, _, reading_ref) = f.binary_pipeline(raw_bytes, "text/plain", "fr");
    let reading: ReadingBook = f.value(&reading_ref);
    assert!(
        reading
            .blocks
            .iter()
            .any(|b| b.text == "Élodie entra au café — elle sourit.")
    );
}

#[test]
fn runtime_hints_are_excluded_from_derivation_key_and_outputs() {
    let mut f1 = Fixture::new();
    let mut f2 = Fixture::new();
    let payload = json!({
        "content_utf8": "Chapter 1\n\nA calm evening by the harbour.",
        "media_type": "text/plain",
        "source_name": "hints-test",
        "language": "en"
    });
    let r1 = f1.invoke_with(
        "document.capture",
        payload.clone(),
        Some(RuntimeHints {
            num_threads: Some(2),
            accelerator: Some(Accelerator::Cpu),
            batch_size: None,
            extra: Default::default(),
        }),
        None,
    );
    let r2 = f2.invoke_with(
        "document.capture",
        payload.clone(),
        Some(RuntimeHints {
            num_threads: Some(8),
            accelerator: Some(Accelerator::Gpu),
            batch_size: Some(16),
            extra: Default::default(),
        }),
        None,
    );
    assert_eq!(r1, r2);

    let req1 = Request {
        operation_id: "document.capture".into(),
        operation_version: OPERATION_VERSION,
        payload: payload.clone(),
        input_artifacts: vec![],
        required_features: vec![],
        execution_profile: profile_with_hints(Some(RuntimeHints {
            num_threads: Some(1),
            ..Default::default()
        })),
    };
    let req2 = Request {
        operation_id: "document.capture".into(),
        operation_version: OPERATION_VERSION,
        payload,
        input_artifacts: vec![],
        required_features: vec![],
        execution_profile: profile_with_hints(Some(RuntimeHints {
            num_threads: Some(16),
            ..Default::default()
        })),
    };
    assert_eq!(
        req1.derivation_key().unwrap(),
        req2.derivation_key().unwrap()
    );
}

#[test]
fn invocation_limits_and_cancellation_are_typed() {
    let f = Fixture::new();
    let inv = Invocation {
        execution_id: "e".into(),
        attempt_id: "a".into(),
        request: Request {
            operation_id: "document.capture".into(),
            operation_version: OPERATION_VERSION,
            payload: json!({
                "content_utf8": "Hello world.",
                "media_type": "text/plain",
                "source_name": "fixture",
                "language": "en"
            }),
            input_artifacts: vec![],
            required_features: vec![],
            execution_profile: profile(),
        },
        limits: Some(Limits {
            max_input_bytes: Some(10),
            max_output_bytes: None,
            max_wall_ms: None,
            max_memory_bytes: None,
        }),
    };
    let events = whisperbook_document::execute(&inv, f.dir.path());
    match events.last().unwrap() {
        Event::Failed { error, .. } => assert_eq!(error.code, ErrorCode::ResourceExhausted),
        other => panic!("expected ResourceExhausted, got {other:?}"),
    }

    let cancel = CancellationToken::new();
    cancel.cancel();
    let mut inv2 = inv;
    inv2.limits = None;
    let events = whisperbook_document::execute_with_cancel(&inv2, f.dir.path(), cancel);
    match events.last().unwrap() {
        Event::Cancelled { error, .. } => assert_eq!(error.code, ErrorCode::Cancelled),
        other => panic!("expected Cancelled, got {other:?}"),
    }
}

#[test]
fn clean_gap_scales_linearly_on_thousands_of_paginated_blocks() {
    let mut pages = Vec::with_capacity(500);
    for p in 1..=500 {
        pages.push(format!(
            "Running Header\nLine A on page {p} continues\nto the next line cleanly.\n{p}"
        ));
    }
    let text = pages.join("\u{000c}");
    let mut f = Fixture::new();
    let start = std::time::Instant::now();
    let (_, _, reading_ref) = f.pipeline(&text, "en");
    let elapsed = start.elapsed();
    let book: ReadingBook = f.value(&reading_ref);
    assert!(book.blocks.len() >= 1000);
    assert!(
        elapsed.as_secs_f64() < 5.0,
        "prepare took unexpectedly long: {elapsed:?}"
    );
}

#[test]
fn authored_binary_epubs_keep_semantic_chapters_notes_tables_and_styles() {
    for (lang, bytes, first, second) in [
        (
            "en",
            include_bytes!("fixtures/authored-en.epub").as_slice(),
            "The garden",
            "The return",
        ),
        (
            "fr",
            include_bytes!("fixtures/authored-fr.epub").as_slice(),
            "Le jardin",
            "Le retour",
        ),
    ] {
        let mut f = Fixture::new();
        let (source_ref, raw_ref, reading_ref) =
            f.binary_pipeline(bytes, "application/epub+zip", lang);
        let snapshot: SourceSnapshot = f.value(&source_ref);
        assert_eq!(
            f.store().read_bytes(&snapshot.content).unwrap().as_slice(),
            bytes
        );
        let raw: RawBook = f.value(&raw_ref);
        let reading: ReadingBook = f.value(&reading_ref);
        assert_eq!(
            reading
                .chapters
                .iter()
                .map(|c| c.title.as_str())
                .collect::<Vec<_>>(),
            [first, second]
        );
        let elodie = reading
            .blocks
            .iter()
            .find(|b| b.text == "Élodie said: Oui!")
            .expect("Élodie block");
        assert_eq!(elodie.style_ranges.len(), 1);
        assert_eq!(
            slice_range(&elodie.text, elodie.style_ranges[0].range).unwrap(),
            "die"
        );
        assert_eq!(elodie.style_ranges[0].style, TextStyle::Italic);
        assert!(
            reading
                .blocks
                .iter()
                .any(|b| b.role == "note" && b.text == "Une note française.")
        );
        assert!(
            reading
                .blocks
                .iter()
                .any(|b| b.role == "furniture" && b.text == "Year Total")
        );
        assert!(
            raw.blocks
                .iter()
                .any(|b| b.role.as_deref() == Some("furniture") && b.text == "2026 2")
        );
        assert_complete_chapter_order(&reading);
        assert_eq!(reading.coverage.status, CoverageStatus::Partial);
    }
}

#[test]
fn authored_binary_pdfs_join_across_furniture_with_reversible_utf8_maps() {
    for (lang, bytes, expected) in [
        (
            "en",
            include_bytes!("fixtures/authored-en.pdf").as_slice(),
            "An information source.",
        ),
        (
            "fr",
            include_bytes!("fixtures/authored-fr.pdf").as_slice(),
            "Une transformation étonnante.",
        ),
    ] {
        let mut f = Fixture::new();
        let (_, raw_ref, reading_ref) = f.binary_pipeline(bytes, "application/pdf", lang);
        let raw: RawBook = f.value(&raw_ref);
        let reading: ReadingBook = f.value(&reading_ref);
        assert_eq!(raw.source_units.len(), 2);
        assert_eq!(reading.chapters.len(), 2, "{:?}", reading.blocks);
        assert_complete_chapter_order(&reading);
        assert!(reading.blocks.iter().any(|b| b.text.contains(expected)));
        assert_eq!(reading.coverage.status, CoverageStatus::Partial);
    }
}

#[test]
fn cabi_roundtrip_and_strict_json_rejection() {
    let f = Fixture::new();
    let path = CString::new(f.dir.path().to_str().unwrap()).unwrap();
    let input = CString::new(
        json!({
            "execution_id": "ffi",
            "attempt_id": "1",
            "request": {
                "operation_id": "document.capture",
                "operation_version": OPERATION_VERSION,
                "payload": {
                    "content_utf8": "Authored.",
                    "media_type": "text/plain",
                    "source_name": "ffi fixture",
                    "language": "en"
                },
                "input_artifacts": [],
                "required_features": [],
                "execution_profile": profile()
            }
        })
        .to_string(),
    )
    .unwrap();
    // SAFETY: valid CString arguments and single free via `wb_document_free`.
    unsafe {
        let ptr = whisperbook_document::wb_document_call(input.as_ptr(), path.as_ptr());
        let output = CStr::from_ptr(ptr).to_str().unwrap().to_owned();
        whisperbook_document::wb_document_free(ptr);
        let events: Vec<Value> = serde_json::from_str(&output).unwrap();
        assert_eq!(events.last().unwrap()["type"], "completed");
        assert_eq!(events.last().unwrap()["execution_id"], "ffi");
    }

    // Strict JSON rejects duplicate nested keys.
    let err = whisperbook_document::execute_json(
        "{\"request\":{\"payload\":{\"content_utf8\":\"first\",\"content_utf8\":\"second\"}}}",
        f.dir.path(),
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message.contains("duplicate"));

    // Verify describe() advertises wire 2.1.0 and single default profile.
    let caps = whisperbook_document::describe();
    assert_eq!(caps.wire_version, WIRE_VERSION);
    assert!(caps.operations.iter().all(|op| op.profiles.len() == 1));
    assert!(
        caps.operations
            .iter()
            .all(|op| op.operation_versions == [OPERATION_VERSION])
    );

    // Also test direct PDF fixture extraction.
    let pdf = pdf_fixture(&["Authored PDF text."]);
    let units = extract::extract(pdf.as_bytes(), "application/pdf").unwrap();
    assert!(units[0].text.contains("Authored PDF text."));

    // Confirm reconcile module is accessible directly.
    let mut f2 = Fixture::new();
    let (snap, _, r) = f2.pipeline("Hello world.", "en");
    let corr_ref = f2
        .store()
        .put_json(
            "whisperbook.corrections",
            &make_corrections(snap, "Hello world.", 0, 5),
        )
        .unwrap();
    f2.refs.push(corr_ref.clone());
    let rec_ref = reconcile::reconcile(&f2.store(), &r, &corr_ref, None).unwrap();
    f2.refs.push(rec_ref.clone());
    let rec: Reconciliation = f2.value(&rec_ref);
    assert_eq!(rec.placements[0].status, "attached");
}

#[test]
fn epub_zip_bomb_and_path_traversal_are_rejected() {
    let bomb = "a".repeat(2 * 1024 * 1024);
    assert_eq!(
        extract::extract(
            &build_zip(&[("bomb.txt", bomb.as_bytes())]),
            "application/epub+zip"
        )
        .unwrap_err()
        .code,
        ErrorCode::ResourceExhausted
    );
    assert!(
        extract::extract(&build_zip(&[("../escape", b"bad")]), "application/epub+zip").is_err()
    );
    let html = "<html><body><nav>navigation</nav><main><h1>Title</h1><p>Hello <b>world</b>.</p><script>secret()</script></main><footer>footer</footer></body></html>";
    let text = extract::html_text(html).unwrap();
    assert!(text.contains("Title"));
    assert!(text.contains("Hello world."));
    assert!(!text.contains("secret"));
    assert!(!text.contains("navigation"));
    assert!(!text.contains("footer"));
}

#[test]
fn pdf_nested_outlines_and_names_dests_tree_split_omnibus_chapters() {
    // Omnibus PDF with:
    // - Container outline node ("The Chronicles") having NO /Dest and 2 child books
    // - Book 1 ("Book I: Dawn") using PDF 1.2 /Names -> /Dests name tree ("bk1_ch1", "bk1_ch2")
    // - Book 2 ("Book II: Dusk") using nested child outline on page 3.
    let objects = vec![
        "<< /Type /Catalog /Pages 2 0 R /Outlines 10 0 R /Names 15 0 R >>".to_string(),
        "<< /Type /Pages /Kids [4 0 R 6 0 R 8 0 R] /Count 3 >>".into(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R >>".into(),
        {
            let s = "BT /F1 12 Tf 72 700 Td (First chapter opening text.) Tj ET";
            format!("<< /Length {} >>\nstream\n{s}\nendstream", s.len())
        },
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents 7 0 R >>".into(),
        {
            let s = "BT /F1 12 Tf 72 700 Td (Second chapter opening text.) Tj ET";
            format!("<< /Length {} >>\nstream\n{s}\nendstream", s.len())
        },
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents 9 0 R >>".into(),
        {
            let s = "BT /F1 12 Tf 72 700 Td (Third chapter opening text.) Tj ET";
            format!("<< /Length {} >>\nstream\n{s}\nendstream", s.len())
        },
        // 10: Outlines root -> First 11 (container with NO dest, children 12..14)
        "<< /Type /Outlines /First 11 0 R /Last 11 0 R /Count 4 >>".into(),
        // 11: Container node without /Dest, has nested /First 12
        "<< /Title (The Chronicles) /Parent 10 0 R /First 12 0 R /Last 14 0 R >>".into(),
        // 12: Book 1 via /Names -> /Dests string key, has child 13
        "<< /Title (Book I: Dawn) /Parent 11 0 R /First 13 0 R /Last 13 0 R /Next 14 0 R /Dest (bk1_ch1) >>".into(),
        // 13: Nested child chapter on page 2 via /Names -> /Dests
        "<< /Title (Chapter 2: Shadows) /Parent 12 0 R /Dest (bk1_ch2) >>".into(),
        // 14: Sibling Book 2 on page 3 via direct array /Dest
        "<< /Title (Book II: Dusk) /Parent 11 0 R /Prev 12 0 R /Dest [8 0 R /Fit] >>".into(),
        // 15: /Names dictionary -> /Dests name tree root 16
        "<< /Dests 16 0 R >>".into(),
        // 16: /Dests intermediate node with /Kids [17 0 R]
        "<< /Kids [17 0 R] >>".into(),
        // 17: /Dests leaf node mapping string names to page dests
        "<< /Names [(bk1_ch1) [4 0 R /Fit] (bk1_ch2) << /D [6 0 R /Fit] >>] >>".into(),
    ];
    let mut pdf = String::from("%PDF-1.4\n");
    let mut offsets = vec![0];
    for (i, obj) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.push_str(&format!("{} 0 obj\n{obj}\nendobj\n", i + 1));
    }
    let xref = pdf.len();
    pdf.push_str(&format!(
        "xref\n0 {}\n0000000000 65535 f \n",
        objects.len() + 1
    ));
    for offset in &offsets[1..] {
        pdf.push_str(&format!("{offset:010} 00000 n \n"));
    }
    pdf.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    ));

    let mut f = Fixture::new();
    let (_, _, reading_ref) = f.binary_pipeline(pdf.as_bytes(), "application/pdf", "en");
    let reading: ReadingBook = f.value(&reading_ref);
    let titles: Vec<&str> = reading.chapters.iter().map(|c| c.title.as_str()).collect();
    assert_eq!(
        titles,
        ["Book I: Dawn", "Chapter 2: Shadows", "Book II: Dusk"]
    );
    assert_complete_chapter_order(&reading);
}

#[test]
fn epub3_toc_priority_fragment_splits_header_h1_and_multi_article_spine() {
    let opf = br#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf">
  <manifest>
    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
    <item id="omnibus" href="omnibus.xhtml" media-type="application/xhtml+xml"/>
    <item id="hdr" href="hdr.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine>
    <itemref idref="omnibus"/>
    <itemref idref="hdr"/>
  </spine>
</package>"#;
    // Landmarks appears BEFORE toc; toc uses #fragment anchors into a single multi-<article> XHTML!
    let nav = br#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops"><body>
      <nav epub:type="landmarks"><ol>
        <li><a href="omnibus.xhtml">Start of Content</a></li>
      </ol></nav>
      <nav epub:type="toc"><ol>
        <li><a href="omnibus.xhtml#sec1">Nine Princes</a></li>
        <li><a href="omnibus.xhtml#sec2">The Guns of Avalon</a></li>
        <li><a href="hdr.xhtml">Sign of the Unicorn</a></li>
      </ol></nav>
    </body></html>"#;
    let omnibus = br#"<html><body>
      <article id="sec1"><p>I awoke in a hospital room with no memory.</p></article>
      <article id="sec2"><p>The road to Avalon stretched across shadow.</p></article>
    </body></html>"#;
    // <header><h1> inside chapter must keep <h1> as heading, not furniture!
    let hdr = br#"<html><body>
      <section epub:type="chapter">
        <header><h1>Sign of the Unicorn</h1><p>Subtitle metadata</p></header>
        <p>The unicorn appeared at dawn.</p>
      </section>
    </body></html>"#;

    let bytes = build_zip(&[
        (
            "META-INF/container.xml",
            br#"<container><rootfiles><rootfile full-path="OPS/book.opf"/></rootfiles></container>"#,
        ),
        ("OPS/book.opf", opf),
        ("OPS/nav.xhtml", nav),
        ("OPS/omnibus.xhtml", omnibus),
        ("OPS/hdr.xhtml", hdr),
    ]);

    let mut f = Fixture::new();
    let (_, _, reading_ref) = f.binary_pipeline(&bytes, "application/epub+zip", "en");
    let reading: ReadingBook = f.value(&reading_ref);
    let titles: Vec<&str> = reading.chapters.iter().map(|c| c.title.as_str()).collect();
    assert_eq!(
        titles,
        ["Nine Princes", "The Guns of Avalon", "Sign of the Unicorn"]
    );
    assert!(
        reading
            .blocks
            .iter()
            .any(|b| b.role == "heading" && b.text == "Sign of the Unicorn")
    );
    assert_complete_chapter_order(&reading);
}

#[test]
fn epub2_nested_ncx_fragment_toc_and_multi_spine_unheaded_fallback() {
    // 1. EPUB 2 nested <navPoint> NCX with #fragment links and ignored <pageList>.
    let opf = br#"<package><manifest>
      <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
      <item id="part1" href="part1.xhtml" media-type="application/xhtml+xml"/>
    </manifest><spine toc="ncx"><itemref idref="part1"/></spine></package>"#;
    let ncx = br#"<ncx>
      <docTitle><text>Ignored Doc Title</text></docTitle>
      <navMap>
        <navPoint id="n1"><navLabel><text>Book One</text></navLabel><content src="part1.xhtml#b1"/>
          <navPoint id="n2"><navLabel><text>Nested Chapter Two</text></navLabel><content src="part1.xhtml#c2"/></navPoint>
        </navPoint>
      </navMap>
      <pageList><pageTarget><navLabel><text>Page 1</text></navLabel><content src="part1.xhtml"/></pageTarget></pageList>
    </ncx>"#;
    let part1 = br#"<html><body>
      <div id="b1"><p>Opening of book one.</p></div>
      <a name="c2"></a><p>Opening of nested chapter two.</p>
    </body></html>"#;
    let epub2_bytes = build_zip(&[
        (
            "META-INF/container.xml",
            br#"<container><rootfiles><rootfile full-path="book.opf"/></rootfiles></container>"#,
        ),
        ("book.opf", opf),
        ("toc.ncx", ncx),
        ("part1.xhtml", part1),
    ]);
    let mut f = Fixture::new();
    let (_, _, r1) = f.binary_pipeline(&epub2_bytes, "application/epub+zip", "en");
    let reading1: ReadingBook = f.value(&r1);
    let titles1: Vec<&str> = reading1.chapters.iter().map(|c| c.title.as_str()).collect();
    assert_eq!(titles1, ["Book One", "Nested Chapter Two"]);
    assert_complete_chapter_order(&reading1);

    // 2. Multi-spine EPUB with zero headings and zero TOC splits at spine boundaries.
    let opf2 = br#"<package><manifest>
      <item id="s1" href="s1.xhtml" media-type="application/xhtml+xml"/>
      <item id="s2" href="s2.xhtml" media-type="application/xhtml+xml"/>
      <item id="s3" href="s3.xhtml" media-type="application/xhtml+xml"/>
    </manifest><spine><itemref idref="s1"/><itemref idref="s2"/><itemref idref="s3"/></spine></package>"#;
    let multi_spine = build_zip(&[
        (
            "META-INF/container.xml",
            br#"<container><rootfiles><rootfile full-path="book.opf"/></rootfiles></container>"#,
        ),
        ("book.opf", opf2),
        (
            "s1.xhtml",
            b"<html><body><p>First spine prose.</p></body></html>",
        ),
        (
            "s2.xhtml",
            b"<html><body><p>Second spine prose.</p></body></html>",
        ),
        (
            "s3.xhtml",
            b"<html><body><p>Third spine prose.</p></body></html>",
        ),
    ]);
    let mut f2 = Fixture::new();
    let (_, _, r2) = f2.binary_pipeline(&multi_spine, "application/epub+zip", "en");
    let reading2: ReadingBook = f2.value(&r2);
    let titles2: Vec<&str> = reading2.chapters.iter().map(|c| c.title.as_str()).collect();
    assert_eq!(titles2, ["Chapter 1", "Chapter 2", "Chapter 3"]);
    assert_complete_chapter_order(&reading2);
}

#[test]
fn heading_form_nbsp_books_roman_numerals_and_oversized_auto_split() {
    let text = concat!(
        "Prologue: Before the Fall\n\n",
        "The sky was dark.\n\n",
        "Book\u{00a0}1: The Road\n\n",
        "He walked north.\n\n",
        "II\n\n",
        "The gates opened.\n\n",
        "Interlude\n\n",
        "A quiet pause.\n\n",
        "### Final Reckoning\n\n",
        "The storm broke."
    );
    let mut f = Fixture::new();
    let (_, _, r) = f.pipeline(text, "en");
    let reading: ReadingBook = f.value(&r);
    let titles: Vec<&str> = reading.chapters.iter().map(|c| c.title.as_str()).collect();
    assert_eq!(
        titles,
        [
            "Prologue: Before the Fall",
            "Book\u{00a0}1: The Road",
            "II",
            "Interlude",
            "Final Reckoning"
        ]
    );
    assert_complete_chapter_order(&reading);

    // Oversized unheaded text (> 64 KiB) deterministically auto-splits on scene break / paragraph boundaries.
    let mut big_paragraphs = Vec::new();
    for i in 0..220 {
        if i == 80 || i == 160 {
            big_paragraphs.push("* * *".to_string());
        }
        big_paragraphs.push(format!(
            "Paragraph {i} tells a long continuous narrative without explicit chapter headings, filling roughly four hundred bytes of spoken prose so that an unheaded omnibus or scanned transcript exceeds the sixty-four kilobyte auto-split safety threshold and breaks deterministically into bounded chapter parts for downstream narration."
        ));
    }
    let big_text = big_paragraphs.join("\n\n");
    assert!(big_text.len() > 70 * 1024);

    let mut f_big = Fixture::new();
    let (_, _, r_big) = f_big.pipeline(&big_text, "en");
    let big_book: ReadingBook = f_big.value(&r_big);
    assert!(
        big_book.chapters.len() >= 2,
        "expected oversized unheaded document to auto-split, got {:?}",
        big_book
            .chapters
            .iter()
            .map(|c| &c.title)
            .collect::<Vec<_>>()
    );
    assert_eq!(big_book.chapters[0].title, "Document (Part 1)");
    assert_eq!(big_book.chapters[1].title, "Document (Part 2)");
    assert_complete_chapter_order(&big_book);
}
