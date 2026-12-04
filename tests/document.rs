use serde_json::json;
use std::io::{Cursor, Write};
use whisperbook_document::{document::*, extract, protocol::*, store::Store};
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
        Store::new(self.dir.path(), &self.refs)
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
        serde_json::from_slice(&self.store().read(r).unwrap()).unwrap()
    }
    fn reconcile(
        &mut self,
        reading: &ArtifactRef,
        corrections: &Corrections,
        previous: Option<&ArtifactRef>,
    ) -> Reconciliation {
        let c = self
            .store()
            .write_json("whisperbook.corrections", corrections)
            .unwrap();
        self.refs.push(c.clone());
        let i = Invocation {
            execution_id: "e".into(),
            attempt_id: "a".into(),
            request: Request {
                operation_id: "document.reconcile".into(),
                operation_version: 1,
                payload: json!({"reading_book":reading,"corrections":c,"previous_reading_book":previous}),
                input_artifacts: self.refs.clone(),
                required_features: vec![],
                execution_profile: profile(),
            },
        };
        let events = whisperbook_document::execute(&i, self.dir.path());
        assert_eq!(events.last().unwrap().event_type, "completed", "{events:?}");
        let r = events.iter().find_map(|e| e.artifact.clone()).unwrap();
        self.refs.push(r.clone());
        self.value(&r)
    }
}
fn profile() -> Profile {
    Profile {
        profile_id: "default".into(),
        adapter_id: "whisperbook-document".into(),
        adapter_version: env!("CARGO_PKG_VERSION").into(),
        model_assets: vec![],
        settings: Default::default(),
    }
}
fn corrections(snapshot: ArtifactRef, text: &str, start: usize, end: usize) -> Corrections {
    Corrections {
        schema_id: "whisperbook.corrections".into(),
        schema_version: 1,
        corrections: vec![Correction {
            correction_id: "c1".into(),
            logical_target_id: "accepted-host-id".into(),
            kind: "role".into(),
            value: "dialogue".into(),
            made_at: "2026-11-14T00:00:00Z".into(),
            anchor: Anchor {
                source_snapshot: snapshot,
                range: ByteRange { start, end },
                quote: text[start..end].into(),
                prefix: String::new(),
                suffix: String::new(),
            },
        }],
    }
}
#[test]
fn utf8_french_dehyphenation_lexical_hyphens_and_cross_page() {
    let mut f = Fixture::new();
    let text = "Chapitre 1\n\nUne trans-\u{000c}formation étonnante.\n\n— Oui, dit-\nil, c’est très bien.\n\nLe bien-\nêtre demeure.\n\nUn dévelop-\npement utile.";
    let (_, raw, r) = f.pipeline(text, "fr");
    let b: ReadingBook = f.value(&r);
    let joined = b
        .blocks
        .iter()
        .map(|b| b.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(joined.contains("transformation étonnante."), "{joined}");
    assert!(joined.contains("dit-il"), "{joined}");
    assert!(joined.contains("bien-être"), "{joined}");
    let rb: RawBook = f.value(&raw);
    assert_eq!(f.store().read(&rb.source_text).unwrap(), text.as_bytes());
    for m in b.source_map {
        let read = b.blocks.iter().find(|b| b.block_id == m.block_id).unwrap();
        let raw = rb
            .blocks
            .iter()
            .find(|b| b.block_id == m.raw_block_id)
            .unwrap();
        assert_eq!(
            m.reading_range.slice(&read.text).unwrap(),
            m.raw_range.slice(&raw.text).unwrap()
        );
    }
    assert!(ByteRange { start: 1, end: 2 }.slice("é").is_err());
}
#[test]
fn english_soft_and_known_hard_hyphens_and_compound_preservation() {
    let mut f = Fixture::new();
    let (_, _, r) = f.pipeline(
        "An infor-\nmation source.\n\nA well-\nbeing project.\n\nA remark\u{00ad}\nable result.",
        "en",
    );
    let b: ReadingBook = f.value(&r);
    let s = b
        .blocks
        .iter()
        .map(|b| b.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(s.contains("information"), "{s}");
    assert!(s.contains("well-being"), "{s}");
    assert!(s.contains("remarkable"), "{s}");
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
    let c = corrections(snapshot, text, 0, text.len());
    let r = f.reconcile(&reading, &c, None);
    assert_eq!(r.placements[0].status, "attached");
    assert_eq!(r.placements[0].segments.as_ref().unwrap().len(), 2);
    let old = "A phrase.";
    let (snapshot, _, previous) = f.pipeline(old, "en");
    let c = corrections(snapshot, old, 0, old.len());
    let (_, _, current) = f.pipeline("A phrase.\n\nA phrase.", "en");
    let r = f.reconcile(&current, &c, Some(&previous));
    assert_eq!(r.placements[0].status, "ambiguous");
    assert!(r.placements[0].block_id.is_none());
    assert_eq!(r.placements[0].candidates.as_ref().unwrap().len(), 2);
    let r = f.reconcile(&current, &c, None);
    assert_eq!(r.placements[0].status, "unplaced");
}
#[test]
fn store_grants_tamper_canonical_restart_and_no_overwrite() {
    let f = Fixture::new();
    let r = f
        .store()
        .write("whisperbook.source_bytes", "text/plain", b"caf\xc3\xa9")
        .unwrap();
    assert!(f.store().read(&r).is_err());
    let s = Store::new(f.dir.path(), std::slice::from_ref(&r));
    assert_eq!(s.read(&r).unwrap(), b"caf\xc3\xa9");
    std::fs::write(f.dir.path().join("objects/.tmp-interrupted"), b"partial").unwrap();
    assert_eq!(
        s.write("whisperbook.source_bytes", "text/plain", b"caf\xc3\xa9")
            .unwrap(),
        r
    );
    std::fs::write(f.dir.path().join("objects").join(&r.sha256), b"wrong").unwrap();
    assert!(s.read(&r).is_err());
    assert!(
        s.write("whisperbook.source_bytes", "text/plain", b"caf\xc3\xa9")
            .is_err()
    );
}
#[test]
fn prepare_rejects_missing_transitive_grant() {
    let mut f = Fixture::new();
    let (_, raw, _) = f.pipeline("Hello.", "en");
    let rb: RawBook = f.value(&raw);
    f.refs.retain(|r| r.sha256 != rb.source_snapshot.sha256);
    assert!(prepare(&f.store(), &raw, "en").is_err());
}
fn epub(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in entries {
        z.start_file(
            *name,
            zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Deflated),
        )
        .unwrap();
        z.write_all(text.as_bytes()).unwrap();
    }
    z.finish().unwrap().into_inner()
}
#[test]
fn epub_spine_order_html_readability_and_zip_rejections() {
    let bytes = epub(&[
        (
            "META-INF/container.xml",
            "<container><rootfiles><rootfile full-path=\"OPS/book.opf\"/></rootfiles></container>",
        ),
        (
            "OPS/book.opf",
            "<package><manifest><item id=\"a\" href=\"a.xhtml\" media-type=\"application/xhtml+xml\"/><item id=\"b\" href=\"b.xhtml\" media-type=\"application/xhtml+xml\"/></manifest><spine><itemref idref=\"b\"/><itemref idref=\"a\"/></spine></package>",
        ),
        (
            "OPS/a.xhtml",
            "<html><body><p>First in ZIP.</p></body></html>",
        ),
        (
            "OPS/b.xhtml",
            "<html><body><p>First in spine: é.</p></body></html>",
        ),
    ]);
    let units = extract::extract(&bytes, "application/epub+zip").unwrap();
    assert_eq!(units[0].text, "First in spine: é.");
    assert_eq!(units[1].text, "First in ZIP.");
    assert!(extract::extract(b"not a zip", "application/epub+zip").is_err());
    let bomb = "a".repeat(2 * 1024 * 1024);
    assert_eq!(
        extract::extract(&epub(&[("bomb.txt", &bomb)]), "application/epub+zip")
            .unwrap_err()
            .code,
        "resource_exhausted"
    );
    assert!(extract::extract(&epub(&[("../escape", "bad")]), "application/epub+zip").is_err());
    let html = "<html><body><nav>navigation</nav><main><h1>Title</h1><p>Hello <b>world</b>.</p><script>secret()</script></main><footer>footer</footer></body></html>";
    let text = extract::html_text(html).unwrap();
    assert!(text.contains("Title"));
    assert!(text.contains("Hello"));
    assert!(!text.contains("secret"));
    assert!(!text.contains("navigation"));
    assert!(!text.contains("footer"));
}
#[test]
fn protocol_strict_profile_features_and_monotonic_events() {
    let f = Fixture::new();
    let mut i = Invocation {
        execution_id: "e".into(),
        attempt_id: "a".into(),
        request: Request {
            operation_id: "document.capture".into(),
            operation_version: 1,
            payload: json!({"content_utf8":"Bonjour.","media_type":"text/plain","source_name":"fixture","language":"fr"}),
            input_artifacts: vec![],
            required_features: vec![],
            execution_profile: profile(),
        },
    };
    let events = whisperbook_document::execute(&i, f.dir.path());
    assert_eq!(events.last().unwrap().event_type, "completed");
    for (n, e) in events.iter().enumerate() {
        assert_eq!(e.sequence, n as u64);
    }
    i.request.required_features.push("magic".into());
    assert_eq!(
        whisperbook_document::execute(&i, f.dir.path())[0]
            .error
            .as_ref()
            .unwrap()
            .code,
        "unsupported"
    );
    i.request.required_features.clear();
    i.request.payload["path"] = json!("/etc/passwd");
    assert_eq!(
        whisperbook_document::execute(&i, f.dir.path())[0].event_type,
        "failed"
    );
}
#[test]
fn actual_pdf_text_extraction_and_scan_rejection() {
    let pdf = pdf_fixture(&["Authored PDF text."]);
    let units = extract::extract(pdf.as_bytes(), "application/pdf").unwrap();
    assert!(units[0].text.contains("Authored PDF text."));
    assert_eq!(units[0].page, Some(1));
    assert!(extract::extract(b"%PDF-nope", "application/pdf").is_err());
}

#[test]
fn cancellation_and_host_resource_limit_are_typed() {
    let f = Fixture::new();
    let i = Invocation {
        execution_id: "e".into(),
        attempt_id: "a".into(),
        request: Request {
            operation_id: "document.capture".into(),
            operation_version: 1,
            payload: json!({"content_utf8":"Hello.","media_type":"text/plain","source_name":"fixture","language":"en"}),
            input_artifacts: vec![],
            required_features: vec![],
            execution_profile: profile(),
        },
    };
    let mut context = whisperbook_document::ExecutionContext::new(f.dir.path());
    context
        .cancelled
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let events = whisperbook_document::execute_with_context(&i, &context);
    assert_eq!(events[0].event_type, "cancelled");
    assert_eq!(events[0].error.as_ref().unwrap().code, "cancelled");
    context
        .cancelled
        .store(false, std::sync::atomic::Ordering::Relaxed);
    context.max_input_bytes = 1;
    assert_eq!(
        whisperbook_document::execute_with_context(&i, &context)[0]
            .error
            .as_ref()
            .unwrap()
            .code,
        "resource_exhausted"
    );
}

#[test]
fn c_abi_roundtrip_owns_return_and_matches_jsonl() {
    let f = Fixture::new();
    let path = std::ffi::CString::new(f.dir.path().to_str().unwrap()).unwrap();
    let input=std::ffi::CString::new(json!({"execution_id":"ffi","attempt_id":"1","request":{"operation_id":"document.capture","operation_version":1,"payload":{"content_utf8":"Authored.","media_type":"text/plain","source_name":"ffi fixture","language":"en"},"input_artifacts":[],"required_features":[],"execution_profile":profile()}}).to_string()).unwrap();
    // SAFETY: valid CString arguments and exactly one free of the library allocation.
    unsafe {
        let ptr = whisperbook_document::wb_document_call(path.as_ptr(), input.as_ptr());
        let output = std::ffi::CStr::from_ptr(ptr).to_str().unwrap().to_owned();
        whisperbook_document::wb_document_free(ptr);
        let events: Vec<serde_json::Value> = output
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        assert_eq!(events.last().unwrap()["type"], "completed");
        assert_eq!(events.last().unwrap()["execution_id"], "ffi");
    }
}

#[test]
fn invocation_rejects_duplicate_keys_in_nested_payload() {
    assert!(
        whisperbook_document::execute_json(
            "{\"request\":{\"payload\":{\"content_utf8\":\"first\",\"content_utf8\":\"second\"}}}",
            "unused"
        )
        .unwrap_err()
        .message
        .contains("duplicate")
    );
}

fn pdf_fixture(lines: &[&str]) -> String {
    let objects=["<< /Type /Catalog /Pages 2 0 R >>".to_string(),"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>".into(),"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),{let stream=format!("BT /F1 12 Tf 72 700 Td {} ET",lines.iter().enumerate().map(|(i,line)|format!("{}({}) Tj",if i==0{""}else{"0 -20 Td "},line)).collect::<Vec<_>>().join(" "));format!("<< /Length {} >>\nstream\n{}\nendstream",stream.len(),stream)}];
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
fn english_and_french_text_chapters_preserve_order_roles_and_maps() {
    for (language, first, second) in [
        ("en", "Chapter 1", "Chapter 2"),
        ("fr", "Chapitre 1", "Chapitre 2"),
    ] {
        let mut f = Fixture::new();
        let text = format!(
            "{first}\n\nFirst authored paragraph.\n\n{second}\n\nSecond authored paragraph."
        );
        let (_, raw, reading) = f.pipeline(&text, language);
        let book: ReadingBook = f.value(&reading);
        let original: RawBook = f.value(&raw);
        assert_eq!(book.chapters.len(), 2);
        assert_eq!(book.chapters[0].chapter_id, "chapter-1");
        assert_eq!(book.chapters[1].chapter_id, "chapter-2");
        assert_eq!(book.chapters[0].title, first);
        assert_eq!(book.chapters[1].title, second);
        for (i, chapter) in book.chapters.iter().enumerate() {
            assert_eq!(chapter.block_ids.len(), 2);
            let heading = book
                .blocks
                .iter()
                .find(|b| b.block_id == chapter.block_ids[0])
                .unwrap();
            assert_eq!(heading.role, "heading");
            assert_eq!(heading.text, if i == 0 { first } else { second });
        }
        assert_eq!(
            book.chapters
                .iter()
                .flat_map(|c| &c.block_ids)
                .collect::<Vec<_>>(),
            book.blocks.iter().map(|b| &b.block_id).collect::<Vec<_>>()
        );
        for map in &book.source_map {
            let b = book
                .blocks
                .iter()
                .find(|b| b.block_id == map.block_id)
                .unwrap();
            let raw = original
                .blocks
                .iter()
                .find(|b| b.block_id == map.raw_block_id)
                .unwrap();
            assert_eq!(
                map.reading_range.slice(&b.text).unwrap(),
                map.raw_range.slice(&raw.text).unwrap()
            );
        }
        assert_eq!(
            f.store().read(&original.source_text).unwrap(),
            text.as_bytes()
        );
    }
    let mut f = Fixture::new();
    let (_, _, r) = f.pipeline("Introductory text.\n\nChapter 1\n\nBody.", "en");
    let book: ReadingBook = f.value(&r);
    assert_eq!(book.chapters.len(), 2);
    assert_eq!(book.chapters[0].title, "Document");
    assert_eq!(book.chapters[1].title, "Chapter 1");
}
#[test]
fn pdf_chapter_headings_split_english_and_french() {
    for (language, first, second) in [
        ("en", "Chapter 1", "Chapter 2"),
        ("fr", "Chapitre 1", "Chapitre 2"),
    ] {
        let mut f = Fixture::new();
        let pdf = pdf_fixture(&[
            first,
            "First authored paragraph.",
            second,
            "Second authored paragraph.",
        ]);
        let refs = capture(
            &f.store(),
            pdf.as_bytes(),
            "application/pdf",
            "authored chapters",
            language,
        )
        .unwrap();
        let source = refs.last().unwrap().clone();
        f.refs.extend(refs);
        let refs = extract_book(&f.store(), &source).unwrap();
        let raw = refs.last().unwrap().clone();
        f.refs.extend(refs);
        let reading = prepare(&f.store(), &raw, language).unwrap();
        f.refs.push(reading.clone());
        let book: ReadingBook = f.value(&reading);
        assert_eq!(book.chapters.len(), 2, "{:?}", book.blocks);
        assert_eq!(book.chapters[0].title, first);
        assert_eq!(book.chapters[1].title, second);
        assert_eq!(book.chapters[0].block_ids.len(), 2);
        assert_eq!(book.chapters[1].block_ids.len(), 2);
        assert_eq!(book.coverage.status, "partial");
    }
}

impl Fixture {
    fn invoke(&mut self, operation: &str, payload: serde_json::Value) -> ArtifactRef {
        let i = Invocation {
            execution_id: "document-fixture".into(),
            attempt_id: "1".into(),
            request: Request {
                operation_id: operation.into(),
                operation_version: 1,
                payload,
                input_artifacts: self.refs.clone(),
                required_features: vec![],
                execution_profile: profile(),
            },
        };
        let events = whisperbook_document::execute(&i, self.dir.path());
        assert_eq!(events.last().unwrap().event_type, "completed", "{events:?}");
        let outputs = events
            .into_iter()
            .filter_map(|e| e.artifact)
            .collect::<Vec<_>>();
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
            .write("whisperbook.source_bytes", media, bytes)
            .unwrap();
        self.refs.push(content.clone());
        let snapshot = self.invoke("document.capture", json!({"content_artifact": content, "media_type": media, "source_name": "authored ENFR fixture", "language": lang}));
        let raw = self.invoke("document.extract", json!({"source_snapshot": snapshot}));
        let reading = self.invoke(
            "document.prepare",
            json!({"raw_book": raw, "language": lang}),
        );
        (snapshot, raw, reading)
    }
}

#[test]
fn authored_binary_epubs_keep_semantic_chapters_notes_tables_and_exact_source() {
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
        assert_eq!(f.store().read(&snapshot.content).unwrap(), bytes);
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
        assert!(reading.blocks.iter().any(|b| b.text == "Élodie said: Oui!"));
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
        assert_eq!(
            raw.source_units[1].path.as_deref(),
            Some("OPS/text/chapter one.xhtml")
        );
        for m in &reading.source_map {
            let b = reading
                .blocks
                .iter()
                .find(|b| b.block_id == m.block_id)
                .unwrap();
            let r = raw
                .blocks
                .iter()
                .find(|b| b.block_id == m.raw_block_id)
                .unwrap();
            assert_eq!(
                m.reading_range.slice(&b.text).unwrap(),
                m.raw_range.slice(&r.text).unwrap()
            );
        }
        assert_eq!(reading.coverage.status, "partial");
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
        let expected_titles = if lang == "fr" {
            ["Chapitre 1", "Chapitre 2"]
        } else {
            ["Chapter 1", "Chapter 2"]
        };
        assert_eq!(
            reading
                .chapters
                .iter()
                .map(|c| c.title.as_str())
                .collect::<Vec<_>>(),
            expected_titles
        );
        let b = reading.blocks.iter().find(|b| b.text == expected).unwrap();
        assert_eq!(b.source_ranges.len(), 2);
        assert_eq!(
            reading
                .blocks
                .iter()
                .filter(|b| b.role == "furniture")
                .count(),
            4
        );
        for m in reading
            .source_map
            .iter()
            .filter(|m| m.block_id == b.block_id)
        {
            let r = raw
                .blocks
                .iter()
                .find(|r| r.block_id == m.raw_block_id)
                .unwrap();
            assert_eq!(
                m.reading_range.slice(&b.text).unwrap(),
                m.raw_range.slice(&r.text).unwrap()
            );
        }
    }
}

#[test]
fn whole_page_repetition_and_plain_numeric_titles_are_retained() {
    let mut f = Fixture::new();
    let (_, _, r) = f.pipeline("Repeated prose.\u{000c}Repeated prose.", "en");
    let b: ReadingBook = f.value(&r);
    assert!(b.blocks.iter().all(|b| b.role != "furniture"));
    let (_, _, r) = f.pipeline("1984", "en");
    let b: ReadingBook = f.value(&r);
    assert_ne!(b.blocks[0].role, "furniture");
}

#[test]
fn html_keeps_inline_spelling_punctuation_mixed_content_and_rejects_empty() {
    assert_eq!(
        extract::html_text("<p>Élo<em>die</em>, a <b>friend</b>.</p>").unwrap(),
        "Élodie, a friend."
    );
    assert_eq!(
        extract::html_text("<ul><li>Before<p>Inside.</p>After</li></ul>").unwrap(),
        "Before\n\nInside.\n\nAfter"
    );
    assert_eq!(
        extract::html_text(
            "<p>Readable<script>bad()</script> prose<span hidden>secret</span>.</p>"
        )
        .unwrap(),
        "Readable prose."
    );
    assert_eq!(
        extract::html_text("<script>only script()</script>")
            .unwrap_err()
            .code,
        "unsupported"
    );
}

#[test]
fn inline_soft_hyphens_are_removed_with_exact_copy_spans() {
    let mut f = Fixture::new();
    let (_, raw_ref, reading_ref) = f.pipeline("Un déve\u{00ad}loppe\u{00ad}ment étonnant.", "fr");
    let raw: RawBook = f.value(&raw_ref);
    let b: ReadingBook = f.value(&reading_ref);
    assert_eq!(b.blocks[0].text, "Un développement étonnant.");
    assert_eq!(b.source_map.len(), 3);
    for m in &b.source_map {
        let r = raw
            .blocks
            .iter()
            .find(|r| r.block_id == m.raw_block_id)
            .unwrap();
        assert_eq!(
            m.reading_range.slice(&b.blocks[0].text).unwrap(),
            m.raw_range.slice(&r.text).unwrap()
        );
    }
}

#[test]
fn epub_rejects_unsafe_uris_duplicate_ids_and_incomplete_xml() {
    let container = "<container><rootfile full-path=\"OPS/book.opf\"/></container>";
    for href in [
        "../../escape.xhtml",
        "https://example.org/book.xhtml",
        "%2e%2e/%2e%2e/out.xhtml",
        "bad%xx.xhtml",
    ] {
        let package = format!(
            "<package><manifest><item id=\"a\" href=\"{href}\" media-type=\"application/xhtml+xml\"/></manifest><spine><itemref idref=\"a\"/></spine></package>"
        );
        assert_eq!(
            extract::extract(
                &epub(&[
                    ("META-INF/container.xml", container),
                    ("OPS/book.opf", &package)
                ]),
                "application/epub+zip"
            )
            .unwrap_err()
            .code,
            "invalid_input"
        );
    }
    for package in [
        "<package><manifest><item id=\"a\" href=\"a.xhtml\" media-type=\"text/html\"/><item id=\"a\" href=\"a.xhtml\" media-type=\"text/html\"/></manifest><spine><itemref idref=\"a\"/></spine></package>",
        "<package><manifest><item id=\"a\" href=\"a.xhtml\" media-type=\"text/html\"/></manifest><spine><itemref idref=\"a\"/><itemref idref=\"a\"/></spine></package>",
        "<package><spine><itemref idref=\"a\"/>",
    ] {
        assert_eq!(
            extract::extract(
                &epub(&[
                    ("META-INF/container.xml", container),
                    ("OPS/book.opf", package),
                    ("OPS/a.xhtml", "<p>Text.</p>")
                ]),
                "application/epub+zip"
            )
            .unwrap_err()
            .code,
            "invalid_input"
        );
    }
    let empty = pdf_fixture(&[]);
    let error = extract::extract(empty.as_bytes(), "application/pdf").unwrap_err();
    assert_eq!(error.code, "unsupported");
    assert!(error.message.contains("OCR"));
}

#[test]
fn html_snapshot_links_and_image_only_pdf_have_explicit_interface_results() {
    let mut f = Fixture::new();
    let html = b"<main><h1>A linked story</h1><p>An <a href=\"https://example.invalid/story\">offline link</a>.</p><p>Read locally.</p></main>";
    let (_, _, reading) = f.binary_pipeline(html, "text/html", "en");
    let book: ReadingBook = f.value(&reading);
    assert_eq!(book.chapters[0].title, "A linked story");
    assert!(book.blocks.iter().any(|b| b.text == "An offline link."));
    let bytes = include_bytes!("fixtures/authored-image-only.pdf");
    let error = extract::extract(bytes, "application/pdf").unwrap_err();
    assert_eq!(error.code, "unsupported");
    assert!(error.message.contains("OCR"));
    let content = f
        .store()
        .write("whisperbook.source_bytes", "application/pdf", bytes)
        .unwrap();
    f.refs.push(content.clone());
    let source = f.invoke("document.capture", json!({"content_artifact":content,"media_type":"application/pdf","source_name":"image-only authored fixture","language":"en"}));
    let i = Invocation {
        execution_id: "scan".into(),
        attempt_id: "1".into(),
        request: Request {
            operation_id: "document.extract".into(),
            operation_version: 1,
            payload: json!({"source_snapshot": source}),
            input_artifacts: f.refs.clone(),
            required_features: vec![],
            execution_profile: profile(),
        },
    };
    let events = whisperbook_document::execute(&i, f.dir.path());
    let failed = events.last().unwrap();
    assert_eq!(failed.event_type, "failed");
    assert_eq!(failed.error.as_ref().unwrap().code, "unsupported");
    assert!(failed.error.as_ref().unwrap().message.contains("OCR"));
    let snapshot: SourceSnapshot = f.value(&source);
    assert_eq!(f.store().read(&snapshot.content).unwrap(), bytes);
}

fn assert_complete_chapter_order(book: &ReadingBook) {
    let assigned = book
        .chapters
        .iter()
        .flat_map(|c| &c.block_ids)
        .collect::<Vec<_>>();
    assert_eq!(
        assigned,
        book.blocks.iter().map(|b| &b.block_id).collect::<Vec<_>>()
    );
    assert_eq!(
        assigned
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len(),
        book.blocks.len()
    );
}

#[test]
fn furniture_only_document_keeps_all_retained_blocks_addressable() {
    let mut f = Fixture::new();
    let (_, _, reading) = f.binary_pipeline(
        b"<nav><p>Table of contents</p><p>Chapter one</p></nav>",
        "text/html",
        "en",
    );
    let book: ReadingBook = f.value(&reading);
    assert_eq!(book.chapters.len(), 1);
    assert_eq!(book.chapters[0].title, "Document");
    assert!(book.blocks.iter().all(|b| b.role == "furniture"));
    assert_complete_chapter_order(&book);
}
fn quoted(
    snapshot: &ArtifactRef,
    id: &str,
    text: &str,
    quote: &str,
    prefix: &str,
    suffix: &str,
) -> Correction {
    let start = text.find(quote).unwrap();
    Correction {
        correction_id: id.into(),
        logical_target_id: "accepted-host-id".into(),
        kind: "role".into(),
        value: "dialogue".into(),
        made_at: "2026-11-14T00:00:00Z".into(),
        anchor: Anchor {
            source_snapshot: snapshot.clone(),
            range: ByteRange {
                start,
                end: start + quote.len(),
            },
            quote: quote.into(),
            prefix: prefix.into(),
            suffix: suffix.into(),
        },
    }
}
fn batch(cs: Vec<Correction>) -> Corrections {
    Corrections {
        schema_id: "whisperbook.corrections".into(),
        schema_version: 1,
        corrections: cs,
    }
}
/// Old extraction `old` holds the quote; the new extraction `new` must re-attach it
/// to exactly `expected` in some reading block.
fn reattach(old: &str, new: &str, quote: &str, expected: &str, lang: &str) {
    let mut f = Fixture::new();
    let (s, _, prev) = f.pipeline(old, lang);
    let (_, _, cur) = f.pipeline(new, lang);
    let c = batch(vec![quoted(&s, "c1", old, quote, "", "")]);
    let r = f.reconcile(&cur, &c, Some(&prev));
    let p = &r.placements[0];
    assert_eq!(p.status, "attached", "{p:?}");
    let book: ReadingBook = f.value(&cur);
    let b = book
        .blocks
        .iter()
        .find(|b| Some(&b.block_id) == p.block_id.as_ref())
        .unwrap();
    assert_eq!(p.range.as_ref().unwrap().slice(&b.text).unwrap(), expected);
}
#[test]
fn changed_source_quotes_match_across_unicode_form_space_apostrophe_and_hyphen() {
    // NFC versus NFD, French and English.
    reattach(
        "Le caf\u{e9} ferme.",
        "Le cafe\u{301} ferme.",
        "caf\u{e9}",
        "cafe\u{301}",
        "fr",
    );
    reattach(
        "Le cafe\u{301} ferme.",
        "Le caf\u{e9} ferme.",
        "cafe\u{301}",
        "caf\u{e9}",
        "fr",
    );
    reattach(
        "The na\u{ef}ve r\u{e9}sum\u{e9} arrived.",
        "The nai\u{308}ve re\u{301}sume\u{301} arrived.",
        "r\u{e9}sum\u{e9}",
        "re\u{301}sume\u{301}",
        "en",
    );
    // Non-breaking space before French punctuation.
    reattach(
        "Vraiment ? Oui.",
        "Vraiment\u{a0}? Oui.",
        "Vraiment ?",
        "Vraiment\u{a0}?",
        "fr",
    );
    reattach(
        "Vraiment\u{202f}! Oui.",
        "Vraiment ! Oui.",
        "Vraiment\u{202f}!",
        "Vraiment !",
        "fr",
    );
    // Typographic apostrophe.
    reattach(
        "C\u{2019}est l\u{2019}h\u{f4}tel.",
        "C'est l'h\u{f4}tel.",
        "C\u{2019}est",
        "C'est",
        "fr",
    );
    reattach(
        "It's done.",
        "It\u{2019}s done.",
        "It's done",
        "It\u{2019}s done",
        "en",
    );
    // Line-end hyphen in the old extraction, dropped and kept forms.
    reattach(
        "Un dévelop-\npement utile.",
        "Un développement utile.",
        "dévelop-\npement",
        "développement",
        "fr",
    );
    reattach(
        "The inter-\nnational fair opens.",
        "The international fair opens.",
        "inter-\nnational",
        "international",
        "en",
    );
    reattach(
        "A bien-\nêtre rule.\n\nZ.",
        "A bien-être rule.\n\nZ.",
        "bien-\nêtre",
        "bien-être",
        "fr",
    );
}
#[test]
fn changed_source_normalised_ambiguity_and_unplaced_are_preserved() {
    let mut f = Fixture::new();
    let old = "Il dit : voil\u{e0}.";
    let (s, _, prev) = f.pipeline(old, "fr");
    let (_, _, cur) = f.pipeline(
        "Il dit\u{a0}: voila.\n\nIl dit :\u{a0}voil\u{e0}.\n\nIl dit : voil\u{e0}.",
        "fr",
    );
    let c = batch(vec![quoted(&s, "amb", old, "dit : voil\u{e0}", "", "")]);
    let r = f.reconcile(&cur, &c, Some(&prev));
    assert_eq!(r.placements[0].status, "ambiguous");
    assert!(r.placements[0].range.is_none());
    assert_eq!(r.placements[0].candidates.as_ref().unwrap().len(), 2);
    // Different word: normalisation must not invent a match.
    let c = batch(vec![quoted(&s, "un", old, "voil\u{e0}", "", "")]);
    let (_, _, other) = f.pipeline("Il dit : voila.", "fr");
    let r = f.reconcile(&other, &c, Some(&prev));
    assert_eq!(r.placements[0].status, "unplaced");
}
#[test]
fn parser_swap_reattaches_several_corrections_to_exact_byte_ranges() {
    let mut f = Fixture::new();
    let old = "Chapitre 1\n\nElle dit\u{a0}: « C\u{2019}est l\u{2019}\u{e9}t\u{e9} ! »\n\nLe caf\u{e9} ouvre.\n\nUn dévelop-\npement utile.";
    let new = "Chapitre 1\n\nElle   dit : \"C'est l'e\u{301}te\u{301} !\"   Le cafe\u{301}\nouvre.\n\n\nUn développement   utile.";
    let (s, _, prev) = f.pipeline(old, "fr");
    let (_, _, cur) = f.pipeline(new, "fr");
    let c = batch(vec![
        quoted(&s, "a", old, "C\u{2019}est l\u{2019}\u{e9}t\u{e9}", "", ""),
        quoted(&s, "b", old, "Le caf\u{e9} ouvre", "", ""),
        quoted(&s, "c", old, "dévelop-\npement utile", "Un ", ""),
    ]);
    let r = f.reconcile(&cur, &c, Some(&prev));
    let book: ReadingBook = f.value(&cur);
    let want = [
        "C'est l'e\u{301}te\u{301}",
        "Le cafe\u{301}\nouvre",
        "développement   utile",
    ];
    for (p, w) in r.placements.iter().zip(want) {
        assert_eq!(p.status, "attached", "{p:?}");
        let b = book
            .blocks
            .iter()
            .find(|b| Some(&b.block_id) == p.block_id.as_ref())
            .unwrap();
        let got = p.range.as_ref().unwrap().slice(&b.text).unwrap();
        assert_eq!(
            got.split_whitespace().collect::<Vec<_>>(),
            w.split_whitespace().collect::<Vec<_>>()
        );
    }
}
#[test]
fn same_source_mismatch_is_unplaced_without_aborting_other_corrections() {
    let mut f = Fixture::new();
    let text = "Alpha beta.\n\nGamma delta.";
    let (s, _, reading) = f.pipeline(text, "en");
    let good = quoted(&s, "good", text, "Gamma", "", "");
    let mut bad_quote = quoted(&s, "badq", text, "Alpha", "", "");
    bad_quote.anchor.quote = "Alphx".into();
    let mut bad_ctx = quoted(&s, "badc", text, "beta", "", "");
    bad_ctx.anchor.prefix = "zzz".into();
    let r = f.reconcile(&reading, &batch(vec![bad_quote, good, bad_ctx]), None);
    let st: Vec<_> = r.placements.iter().map(|p| p.status.as_str()).collect();
    assert_eq!(st, ["unplaced", "attached", "unplaced"]);
    assert!(r.placements[0].range.is_none() && r.placements[0].block_id.is_none());
    // Impossible ranges and empty quotes stay call-level errors.
    let mut oob = quoted(&s, "oob", text, "Alpha", "", "");
    oob.anchor.range.end = text.len() + 5;
    let mut empty = quoted(&s, "emp", text, "Alpha", "", "");
    empty.anchor.quote.clear();
    empty.anchor.range.end = empty.anchor.range.start;
    for c in [oob, empty] {
        let cref = f
            .store()
            .write_json("whisperbook.corrections", &batch(vec![c]))
            .unwrap();
        f.refs.push(cref.clone());
        let i = Invocation {
            execution_id: "e".into(),
            attempt_id: "a".into(),
            request: Request {
                operation_id: "document.reconcile".into(),
                operation_version: 1,
                payload: json!({"reading_book":reading,"corrections":cref}),
                input_artifacts: f.refs.clone(),
                required_features: vec![],
                execution_profile: profile(),
            },
        };
        let events = whisperbook_document::execute(&i, f.dir.path());
        assert_eq!(events.last().unwrap().event_type, "failed", "{events:?}");
    }
}

#[test]
fn reconcile_memoizes_shared_dependency_verification_across_many_corrections() {
    let mut f = Fixture::new();
    let mut text = String::from("Alpha beta gamma.\n\n");
    text.push_str(&"x".repeat(3 * 1024 * 1024));
    let (snapshot, _, reading) = f.pipeline(&text, "en");
    let list = (0..50)
        .map(|i| quoted(&snapshot, &format!("c{i}"), &text, "Alpha", "", " beta"))
        .collect();
    // 50 * 3 MiB = 150 MiB > 128 MiB cumulative read budget without memoization.
    let reconciled = f.reconcile(&reading, &batch(list), None);
    assert_eq!(reconciled.placements.len(), 50);
    assert!(reconciled.placements.iter().all(|p| p.status == "attached"));
}

#[test]
fn epub_checks_cooperative_cancellation_per_spine_entry() {
    let bytes = epub(&[
        (
            "META-INF/container.xml",
            "<container><rootfiles><rootfile full-path=\"OPS/book.opf\"/></rootfiles></container>",
        ),
        (
            "OPS/book.opf",
            "<package><manifest><item id=\"a\" href=\"a.xhtml\" media-type=\"application/xhtml+xml\"/><item id=\"b\" href=\"b.xhtml\" media-type=\"application/xhtml+xml\"/></manifest><spine><itemref idref=\"a\"/><itemref idref=\"b\"/></spine></package>",
        ),
        ("OPS/a.xhtml", "<html><body><p>First.</p></body></html>"),
        ("OPS/b.xhtml", "<html><body><p>Second.</p></body></html>"),
    ]);
    let checks = std::cell::Cell::new(0usize);
    // Cancel after initial check + 4 entry header checks + 1st spine entry check -> before 2nd spine entry.
    let cancelled = || {
        let count = checks.get() + 1;
        checks.set(count);
        count >= 7
    };
    let control = whisperbook_document::control::Control {
        cancelled: &cancelled,
        progress: &|_| {},
    };
    let error =
        extract::extract_with_control(&bytes, "application/epub+zip", &control).unwrap_err();
    assert_eq!(error.code, "cancelled");
}

#[test]
fn epub_enforces_actual_decompressed_byte_cap_despite_forged_zip_headers() {
    // 5 spine entries * 7 MiB = 35 MiB actual decompressed (> 32 MiB MAX_BYTES),
    // each below the 8 MiB per-member cap, with forged small uncompressed sizes.
    let big = format!("<p>{}</p>", "a".repeat(7 * 1024 * 1024));
    let mut bytes = epub(&[
        (
            "META-INF/container.xml",
            "<container><rootfiles><rootfile full-path=\"OPS/book.opf\"/></rootfiles></container>",
        ),
        (
            "OPS/book.opf",
            "<package><manifest>\
             <item id=\"s1\" href=\"s1.xhtml\" media-type=\"application/xhtml+xml\"/>\
             <item id=\"s2\" href=\"s2.xhtml\" media-type=\"application/xhtml+xml\"/>\
             <item id=\"s3\" href=\"s3.xhtml\" media-type=\"application/xhtml+xml\"/>\
             <item id=\"s4\" href=\"s4.xhtml\" media-type=\"application/xhtml+xml\"/>\
             <item id=\"s5\" href=\"s5.xhtml\" media-type=\"application/xhtml+xml\"/>\
             </manifest><spine>\
             <itemref idref=\"s1\"/><itemref idref=\"s2\"/><itemref idref=\"s3\"/>\
             <itemref idref=\"s4\"/><itemref idref=\"s5\"/>\
             </spine></package>",
        ),
        ("OPS/s1.xhtml", &big),
        ("OPS/s2.xhtml", &big),
        ("OPS/s3.xhtml", &big),
        ("OPS/s4.xhtml", &big),
        ("OPS/s5.xhtml", &big),
    ]);
    let forged = 100u32.to_le_bytes();
    let mut i = 0;
    while i + 4 <= bytes.len() {
        if &bytes[i..i + 4] == b"PK\x03\x04" && i + 26 <= bytes.len() {
            bytes[i + 22..i + 26].copy_from_slice(&forged);
        } else if &bytes[i..i + 4] == b"PK\x01\x02" && i + 28 <= bytes.len() {
            bytes[i + 24..i + 28].copy_from_slice(&forged);
        }
        i += 1;
    }
    let error = extract::extract(&bytes, "application/epub+zip").unwrap_err();
    assert_eq!(error.code, "resource_exhausted");
}

#[cfg(unix)]
#[test]
fn store_rejects_symlink_objects_on_read_and_write() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    let objects = f.dir.path().join("objects");
    std::fs::create_dir_all(&objects).unwrap();

    // Symlink pointing to an existing regular file outside objects/.
    let payload = b"outside target";
    let target = f.dir.path().join("outside.txt");
    std::fs::write(&target, payload).unwrap();
    let sha = whisperbook_document::store::digest(payload);
    let link_path = objects.join(&sha);
    symlink(&target, &link_path).unwrap();
    let reference = ArtifactRef {
        schema_id: "whisperbook.source_bytes".into(),
        schema_version: 1,
        sha256: sha,
        media_type: "text/plain".into(),
        byte_length: payload.len() as u64,
    };
    let store = Store::new(f.dir.path(), std::slice::from_ref(&reference));
    assert_eq!(store.read(&reference).unwrap_err().code, "invalid_input");
    assert_eq!(
        store
            .write("whisperbook.source_bytes", "text/plain", payload)
            .unwrap_err()
            .code,
        "invalid_input"
    );

    // Dangling symlink at destination path.
    let dangling_payload = b"dangling target";
    let dangling_sha = whisperbook_document::store::digest(dangling_payload);
    symlink(
        f.dir.path().join("missing.txt"),
        objects.join(&dangling_sha),
    )
    .unwrap();
    assert_eq!(
        store
            .write("whisperbook.source_bytes", "text/plain", dangling_payload)
            .unwrap_err()
            .code,
        "invalid_input"
    );
}

#[test]
fn language_validation_is_ascii_case_insensitive_and_normalizes() {
    let mut f = Fixture::new();
    let (snapshot_ref, raw_ref, reading_ref) = f.pipeline("Hello world.", "EN");
    let snapshot: SourceSnapshot = f.value(&snapshot_ref);
    let raw: RawBook = f.value(&raw_ref);
    let reading: ReadingBook = f.value(&reading_ref);
    assert_eq!(snapshot.language, "en");
    assert_eq!(raw.language, "en");
    assert_eq!(reading.language, "en");

    // Prepare accepts mixed-case language with block_language enabled too.
    let reading_v2 = prepare_with(
        &f.store(),
        &raw_ref,
        "En",
        PrepareOptions {
            block_language: true,
            ..PrepareOptions::default()
        },
    )
    .unwrap();
    f.refs.push(reading_v2.clone());
    let book: ReadingBook = f.value(&reading_v2);
    assert_eq!(book.language, "en");

    assert!(validate_language("FR").is_ok());
    assert!(validate_language("Fr").is_ok());
    assert_eq!(validate_language("DE").unwrap_err().code, "unsupported");
}
