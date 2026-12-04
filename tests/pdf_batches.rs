use serde_json::{Map, Value, json};
use std::{
    cell::{Cell, RefCell},
    ffi::{CStr, CString, c_char, c_void},
};
use whisperbook_document::{ADAPTER_ID, ADAPTER_VERSION, document::*};
use whisperbook_wire::{
    ArtifactRef, CancellationToken, CoverageStatus, ErrorCode, Event, ExecutionProfile, Invocation,
    OPERATION_VERSION, Request, Store, StoreLimits,
};

fn pdf(pages: &[Vec<String>], malformed: Option<usize>) -> Vec<u8> {
    let kids = (0..pages.len())
        .map(|i| format!("{} 0 R", 4 + 2 * i))
        .collect::<Vec<_>>()
        .join(" ");
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", pages.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
    ];
    for (i, lines) in pages.iter().enumerate() {
        let media = if malformed == Some(i) {
            "[0]"
        } else {
            "[0 0 612 792]"
        };
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox {media} /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>",
            5 + 2 * i
        ));
        let stream = lines
            .iter()
            .enumerate()
            .map(|(j, s)| format!("BT /F1 12 Tf 72 {} Td ({s}) Tj ET", 700 - j * 20))
            .collect::<Vec<_>>()
            .join("\n");
        objects.push(format!(
            "<< /Length {} >>\nstream\n{stream}\nendstream",
            stream.len()
        ));
    }
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut offsets = vec![0];
    for (i, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", i + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for offset in &offsets[1..] {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    bytes
}

fn invocation(snapshot: ArtifactRef, refs: Vec<ArtifactRef>) -> Invocation {
    Invocation {
        execution_id: "batch-execution".into(),
        attempt_id: "batch-attempt".into(),
        request: Request {
            operation_id: "document.extract".into(),
            operation_version: OPERATION_VERSION,
            payload: json!({"source_snapshot": snapshot}),
            input_artifacts: refs,
            required_features: vec![],
            execution_profile: ExecutionProfile {
                profile_id: "default".into(),
                adapter_id: ADAPTER_ID.into(),
                adapter_version: ADAPTER_VERSION.into(),
                model_assets: vec![],
                semantic_settings: Map::new(),
                runtime_hints: None,
            },
        },
        limits: None,
    }
}

#[test]
fn all_2390_pages_boundary_joins_locators_and_maps_are_retained() {
    let mut pages = (1..=2390)
        .map(|i| vec![format!("Authored page {i}.")])
        .collect::<Vec<_>>();
    pages[31] = vec!["An infor-".into()];
    pages[32] = vec!["mation source.".into()];
    let bytes = pdf(&pages, None);
    let progress = RefCell::new(Vec::new());
    let dir = tempfile::tempdir().unwrap();
    let store0 = Store::granted(dir.path(), &[], StoreLimits::default());
    let mut refs = capture(
        &store0,
        &bytes,
        "application/pdf",
        "authored large fixture",
        "en",
    )
    .unwrap();
    let snapshot = refs.last().unwrap().clone();
    let store1 = Store::granted(dir.path(), &refs, StoreLimits::default());
    let extracted =
        extract_book_detailed(&store1, &snapshot, &CancellationToken::new(), &mut |p| {
            progress.borrow_mut().push(p)
        })
        .unwrap();
    let raw_ref = extracted.refs.last().unwrap().clone();
    refs.extend(extracted.refs);

    let store2 = Store::granted(dir.path(), &refs, StoreLimits::default());
    let raw: RawBook = store2.read_json(&raw_ref, "whisperbook.raw_book").unwrap();
    assert_eq!(raw.source_units.len(), 2390);
    for i in [0, 31, 32, 1999, 2000, 2389] {
        assert_eq!(raw.source_units[i].page, Some((i + 1) as u32));
        assert_eq!(raw.source_units[i].source_id, format!("page-{}", i + 1));
    }
    let reading_ref = prepare(&store2, &raw_ref, "en").unwrap();
    refs.push(reading_ref.clone());
    let store3 = Store::granted(dir.path(), &refs, StoreLimits::default());
    let reading: ReadingBook = store3
        .read_json(&reading_ref, "whisperbook.reading_book")
        .unwrap();
    assert_eq!(reading.coverage.status, CoverageStatus::Partial);
    let joined = reading
        .blocks
        .iter()
        .find(|b| b.text == "An information source.")
        .unwrap();
    assert_eq!(joined.source_ranges.len(), 2);

    let progress = progress.borrow();
    assert_eq!(progress.first().unwrap().completed_pages, 0);
    assert_eq!(progress.last().unwrap().completed_pages, 2390);
    assert!(
        progress
            .iter()
            .all(|p| p.batch_pages <= 32 && p.batch_bytes <= 1024 * 1024)
    );
}

#[test]
fn cabi_streaming_progress_and_cancellation_work_end_to_end() {
    let pages: Vec<Vec<String>> = (1..=80)
        .map(|i| vec![format!("Streaming PDF page {i}.")])
        .collect();
    let bytes = pdf(&pages, None);
    let dir = tempfile::tempdir().unwrap();
    let store0 = Store::granted(dir.path(), &[], StoreLimits::default());
    let refs = capture(&store0, &bytes, "application/pdf", "stream-test", "en").unwrap();
    let snapshot = refs.last().unwrap().clone();
    let inv = invocation(snapshot, refs);

    struct State {
        streamed: RefCell<Vec<Value>>,
        cancel_after: Option<usize>,
        seen: Cell<usize>,
    }
    unsafe extern "C" fn on_event(json_ptr: *const c_char, user: *mut c_void) {
        let state = unsafe { &*(user as *const State) };
        let line = unsafe { CStr::from_ptr(json_ptr) }.to_str().unwrap();
        let val: Value = serde_json::from_str(line).unwrap();
        if val["type"] == "progress" {
            state.seen.set(state.seen.get() + 1);
        }
        state.streamed.borrow_mut().push(val);
    }
    unsafe extern "C" fn is_cancelled(user: *mut c_void) -> bool {
        let state = unsafe { &*(user as *const State) };
        state
            .cancel_after
            .is_some_and(|limit| state.seen.get() >= limit)
    }

    let path_c = CString::new(dir.path().to_str().unwrap()).unwrap();
    let inv_c = CString::new(serde_json::to_string(&inv).unwrap()).unwrap();

    // 1. Full streaming call matches non-streaming call.
    let state = State {
        streamed: RefCell::new(Vec::new()),
        cancel_after: None,
        seen: Cell::new(0),
    };
    let streamed_raw = unsafe {
        let ptr = whisperbook_document::wb_document_call_with_events(
            inv_c.as_ptr(),
            path_c.as_ptr(),
            Some(on_event),
            Some(is_cancelled),
            (&state as *const State) as *mut c_void,
        );
        let text = CStr::from_ptr(ptr).to_str().unwrap().to_owned();
        whisperbook_document::wb_document_free(ptr);
        text
    };
    let returned: Vec<Value> = serde_json::from_str(&streamed_raw).unwrap();
    assert_eq!(returned, *state.streamed.borrow());
    assert!(
        returned.iter().any(|e| e["type"] == "progress"),
        "expected streamed progress events"
    );
    assert_eq!(returned.last().unwrap()["type"], "completed");

    let plain_raw = unsafe {
        let ptr = whisperbook_document::wb_document_call(inv_c.as_ptr(), path_c.as_ptr());
        let text = CStr::from_ptr(ptr).to_str().unwrap().to_owned();
        whisperbook_document::wb_document_free(ptr);
        text
    };
    assert_eq!(plain_raw, streamed_raw);

    // 2. Cooperative cancellation stops after the first progress callback.
    let cancel_state = State {
        streamed: RefCell::new(Vec::new()),
        cancel_after: Some(1),
        seen: Cell::new(0),
    };
    let cancelled_raw = unsafe {
        let ptr = whisperbook_document::wb_document_call_with_events(
            inv_c.as_ptr(),
            path_c.as_ptr(),
            Some(on_event),
            Some(is_cancelled),
            (&cancel_state as *const State) as *mut c_void,
        );
        let text = CStr::from_ptr(ptr).to_str().unwrap().to_owned();
        whisperbook_document::wb_document_free(ptr);
        text
    };
    let cancelled_events: Vec<Value> = serde_json::from_str(&cancelled_raw).unwrap();
    assert_eq!(cancelled_events.last().unwrap()["type"], "cancelled");
}

#[test]
fn malformed_pdf_page_fails_without_returning_partial_artifact() {
    let pages = vec![vec!["Page 1".into()], vec!["Page 2".into()]];
    let bytes = pdf(&pages, Some(1));
    let dir = tempfile::tempdir().unwrap();
    let store0 = Store::granted(dir.path(), &[], StoreLimits::default());
    let refs = capture(&store0, &bytes, "application/pdf", "bad-pdf", "en").unwrap();
    let snapshot = refs.last().unwrap().clone();
    let events = whisperbook_document::execute(&invocation(snapshot, refs), dir.path());
    assert!(!events.iter().any(|e| matches!(e, Event::Artifact { .. })));
    match events.last().unwrap() {
        Event::Failed { error, .. } => assert_eq!(error.code, ErrorCode::Unsupported),
        other => panic!("expected Failed, got {other:?}"),
    }
}
