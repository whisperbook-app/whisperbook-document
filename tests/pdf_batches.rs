use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    ffi::{CStr, CString, c_char, c_int, c_void},
};
use whisperbook_document::{control::Control, document::*, extract, protocol::*, store::Store};

// Entirely authored, generated in memory: never include downloaded/private books.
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
        objects.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox {media} /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>",5+2*i));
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
fn profile() -> Profile {
    Profile {
        profile_id: "default".into(),
        adapter_id: "whisperbook-document".into(),
        adapter_version: env!("CARGO_PKG_VERSION").into(),
        model_assets: vec![],
        settings: Default::default(),
    }
}
fn invocation(snapshot: ArtifactRef, refs: Vec<ArtifactRef>) -> Invocation {
    Invocation {
        execution_id: "batch-execution".into(),
        attempt_id: "batch-attempt".into(),
        request: Request {
            operation_id: "document.extract".into(),
            operation_version: 1,
            payload: json!({"source_snapshot":snapshot}),
            input_artifacts: refs,
            required_features: vec![],
            execution_profile: profile(),
        },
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
    let control = Control {
        cancelled: &|| false,
        progress: &|p| progress.borrow_mut().push(p),
    };
    let dir = tempfile::tempdir().unwrap();
    let mut refs = capture(
        &Store::new(dir.path(), &[]),
        &bytes,
        "application/pdf",
        "authored large fixture",
        "en",
    )
    .unwrap();
    let snapshot = refs.last().unwrap().clone();
    let extracted =
        extract_book_with_control(&Store::new(dir.path(), &refs), &snapshot, &control).unwrap();
    let raw_ref = extracted.last().unwrap().clone();
    refs.extend(extracted);
    let raw: RawBook = Store::new(dir.path(), &refs)
        .json(&raw_ref, "whisperbook.raw_book")
        .unwrap();
    assert_eq!(raw.source_units.len(), 2390);
    for i in [0, 31, 32, 1999, 2000, 2389] {
        assert_eq!(raw.source_units[i].page, Some((i + 1) as u32));
        assert_eq!(raw.source_units[i].source_id, format!("page-{}", i + 1));
    }
    assert!(
        raw.blocks
            .iter()
            .any(|b| b.text.contains("Authored page 2390."))
    );
    let reading_ref = prepare(&Store::new(dir.path(), &refs), &raw_ref, "en").unwrap();
    refs.push(reading_ref.clone());
    let reading: ReadingBook = Store::new(dir.path(), &refs)
        .json(&reading_ref, "whisperbook.reading_book")
        .unwrap();
    assert_eq!(reading.coverage.status, "partial");
    let joined = reading
        .blocks
        .iter()
        .find(|b| b.text == "An information source.")
        .unwrap();
    assert_eq!(joined.source_ranges.len(), 2);
    for m in &reading.source_map {
        let rb = raw
            .blocks
            .iter()
            .find(|b| b.block_id == m.raw_block_id)
            .unwrap();
        let b = reading
            .blocks
            .iter()
            .find(|b| b.block_id == m.block_id)
            .unwrap();
        assert_eq!(
            m.reading_range.slice(&b.text).unwrap(),
            m.raw_range.slice(&rb.text).unwrap()
        );
    }
    let progress = progress.borrow();
    assert_eq!(progress.first().unwrap().completed_pages, 0);
    assert_eq!(progress.last().unwrap().completed_pages, 2390);
    assert!(
        progress
            .iter()
            .all(|p| p.batch_pages <= 32 && p.batch_bytes <= 1024 * 1024)
    );
    assert!(
        progress
            .windows(2)
            .all(|w| w[0].completed_pages < w[1].completed_pages)
    );
}
#[test]
fn empty_pages_keep_exact_indices_and_separators() {
    let pages = vec![vec![], vec![], vec!["Authored third page.".into()], vec![]];
    let dir = tempfile::tempdir().unwrap();
    let mut refs = capture(
        &Store::new(dir.path(), &[]),
        &pdf(&pages, None),
        "application/pdf",
        "authored empty pages",
        "en",
    )
    .unwrap();
    let snapshot = refs.last().unwrap().clone();
    let extracted = extract_book(&Store::new(dir.path(), &refs), &snapshot).unwrap();
    let raw_ref = extracted.last().unwrap().clone();
    refs.extend(extracted);
    let raw: RawBook = Store::new(dir.path(), &refs)
        .json(&raw_ref, "whisperbook.raw_book")
        .unwrap();
    assert_eq!(raw.source_units.len(), 4);
    assert_eq!(raw.source_units[1].range.start, 1);
    assert_eq!(raw.source_units[2].page, Some(3));
    let source = Store::new(dir.path(), &refs)
        .read(&raw.source_text)
        .unwrap();
    assert!(source.starts_with(b"\x0c\x0c"));
    assert!(source.ends_with(b"\x0c"));
}
#[test]
fn malformed_middle_page_fails_instead_of_returning_prefix() {
    let pages = vec![
        vec!["First.".into()],
        vec!["Broken.".into()],
        vec!["Last.".into()],
    ];
    let error = extract::extract(&pdf(&pages, Some(1)), "application/pdf").unwrap_err();
    assert_eq!(error.code, "unsupported");
}
#[test]
fn oversized_page_and_cancellation_stop_during_output() {
    let pages = vec![vec!["x".repeat(1024 * 1024 + 1)]];
    let error = extract::extract(&pdf(&pages, None), "application/pdf").unwrap_err();
    assert_eq!(error.code, "resource_exhausted");
    assert!(error.message.contains("1048576"));
    let polls = Cell::new(0usize);
    let cancel = || {
        polls.set(polls.get() + 1);
        polls.get() > 100
    };
    let error = extract::extract_with_control(
        &pdf(&[vec!["x".repeat(10000)]], None),
        "application/pdf",
        &Control {
            cancelled: &cancel,
            progress: &|_| {},
        },
    )
    .unwrap_err();
    assert_eq!(error.code, "cancelled");
    assert!(polls.get() < 1000);
}
#[test]
fn raw_block_limit_and_json_preflight_have_typed_counted_errors() {
    let dir = tempfile::tempdir().unwrap();
    let mut refs = capture(
        &Store::new(dir.path(), &[]),
        "x\n".repeat(100001).as_bytes(),
        "text/plain",
        "authored block budget",
        "en",
    )
    .unwrap();
    let snapshot = refs.last().unwrap().clone();
    let error = extract_book(&Store::new(dir.path(), &refs), &snapshot).unwrap_err();
    assert_eq!(error.code, "resource_exhausted");
    assert!(error.message.contains("100001"));
    let store = Store::new(dir.path(), &[]);
    let error = store
        .write_json("whisperbook.raw_book", &"\\".repeat(16 * 1024 * 1024))
        .unwrap_err();
    assert_eq!(error.code, "resource_exhausted");
    assert!(error.message.contains("33554432"));
    refs.clear();
}
#[derive(Default)]
struct Callbacks {
    progress: Vec<Vec<u8>>,
    cancel: bool,
    cancel_at: Option<u64>,
    callback_thread: Option<std::thread::ThreadId>,
}
unsafe extern "C" fn on_event(user: *mut c_void, data: *const c_char, len: usize) {
    // SAFETY: the test passes its live state and callback's borrowed byte span.
    let state = unsafe { &mut *user.cast::<Callbacks>() };
    let bytes = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), len) };
    state.callback_thread = Some(std::thread::current().id());
    if let Ok(event) = serde_json::from_slice::<Value>(bytes)
        && state.cancel_at.is_some_and(|done| event["done"] == done)
    {
        state.cancel = true;
    }
    state.progress.push(bytes.to_vec());
}
unsafe extern "C" fn cancelled(user: *mut c_void) -> c_int {
    unsafe { i32::from((*user.cast::<Callbacks>()).cancel) }
}
#[test]
fn c_progress_is_live_sequenced_and_identical_to_returned_jsonl() {
    let pages = (1..=65)
        .map(|i| vec![format!("Authored page {i}.")])
        .collect::<Vec<_>>();
    let dir = tempfile::tempdir().unwrap();
    let refs = capture(
        &Store::new(dir.path(), &[]),
        &pdf(&pages, None),
        "application/pdf",
        "authored callback fixture",
        "en",
    )
    .unwrap();
    let request = invocation(refs.last().unwrap().clone(), refs);
    let path = CString::new(dir.path().to_str().unwrap()).unwrap();
    let request = CString::new(serde_json::to_string(&request).unwrap()).unwrap();
    let mut state = Callbacks::default();
    // SAFETY: all pointers/callbacks remain live for this synchronous call.
    let result = unsafe {
        whisperbook_document::wb_document_call_with_events(
            path.as_ptr(),
            request.as_ptr(),
            Some(on_event),
            Some(cancelled),
            (&mut state as *mut Callbacks).cast(),
        )
    };
    let output = unsafe { CStr::from_ptr(result) }
        .to_str()
        .unwrap()
        .to_owned();
    unsafe { whisperbook_document::wb_document_free(result) };
    let lines = output.lines().collect::<Vec<_>>();
    let events = lines
        .iter()
        .map(|s| serde_json::from_str::<Value>(s).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(state.progress.len(), 4);
    assert_eq!(state.callback_thread, Some(std::thread::current().id()));
    assert_eq!(events.last().unwrap()["type"], "completed");
    for (i, event) in events.iter().enumerate() {
        assert_eq!(event["sequence"], i);
        assert_eq!(event["attempt_id"], "batch-attempt");
    }
    for (callback, event) in state.progress.iter().zip(lines.iter()) {
        assert_eq!(callback, event.as_bytes());
    }
    assert_eq!(events[0]["done"], 0);
    assert_eq!(events[3]["done"], 65);
    let mut cancelling = Callbacks {
        cancel_at: Some(32),
        ..Default::default()
    };
    // SAFETY: same synchronous lifetime guarantees as above.
    let result = unsafe {
        whisperbook_document::wb_document_call_with_events(
            path.as_ptr(),
            request.as_ptr(),
            Some(on_event),
            Some(cancelled),
            (&mut cancelling as *mut Callbacks).cast(),
        )
    };
    let output = unsafe { CStr::from_ptr(result) }
        .to_str()
        .unwrap()
        .to_owned();
    unsafe { whisperbook_document::wb_document_free(result) };
    let events = output
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(events.last().unwrap()["type"], "cancelled");
    assert_eq!(events.last().unwrap()["error"]["code"], "cancelled");
    assert_eq!(cancelling.progress.len(), 2);
    assert!(
        events
            .iter()
            .all(|event| event["type"] != "artifact" && event["type"] != "completed")
    );
    for (i, event) in events.iter().enumerate() {
        assert_eq!(event["sequence"], i);
    }
    // Null callbacks are byte-for-byte equivalent to the original entrypoint.
    let old = unsafe { whisperbook_document::wb_document_call(path.as_ptr(), request.as_ptr()) };
    let new = unsafe {
        whisperbook_document::wb_document_call_with_events(
            path.as_ptr(),
            request.as_ptr(),
            None,
            None,
            std::ptr::null_mut(),
        )
    };
    assert_eq!(unsafe { CStr::from_ptr(old) }, unsafe {
        CStr::from_ptr(new)
    });
    unsafe {
        whisperbook_document::wb_document_free(old);
        whisperbook_document::wb_document_free(new);
    }
}
#[test]
fn batch_callback_can_cancel_before_terminal_adoption() {
    let pages = (1..=65)
        .map(|i| vec![format!("Authored page {i}.")])
        .collect::<Vec<_>>();
    let cancelled = Cell::new(false);
    let events = RefCell::new(Vec::new());
    let result = extract::extract_with_control(
        &pdf(&pages, None),
        "application/pdf",
        &Control {
            cancelled: &|| cancelled.get(),
            progress: &|p| {
                if p.completed_pages == 32 {
                    cancelled.set(true)
                }
                events.borrow_mut().push(p)
            },
        },
    );
    assert_eq!(result.unwrap_err().code, "cancelled");
    assert_eq!(events.borrow().last().unwrap().completed_pages, 32);
}
