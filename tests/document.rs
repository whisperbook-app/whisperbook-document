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
        adapter_version: "0.1.0".into(),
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
    assert!(!book.chapters[0].block_ids.iter().any(|id| {
        book.blocks
            .iter()
            .any(|b| &b.block_id == id && b.role == "furniture")
    }));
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
            book.blocks
                .iter()
                .filter(|b| b.role != "furniture")
                .map(|b| &b.block_id)
                .collect::<Vec<_>>()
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
