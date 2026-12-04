//! Repeated chapter headings across omnibus books vs nearby running headers.
use serde_json::{Map, Value, json};
use whisperbook_document::{ADAPTER_ID, ADAPTER_VERSION, execute};
use whisperbook_wire::{
    ArtifactRef, Event, ExecutionProfile, Invocation, OPERATION_VERSION, Request,
};

fn prepare_text(text: &str) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let mut refs: Vec<ArtifactRef> = vec![];
    let mut step = |op: &str, payload: Value| -> ArtifactRef {
        let inv = Invocation {
            execution_id: "e".into(),
            attempt_id: "a".into(),
            request: Request {
                operation_id: op.into(),
                operation_version: OPERATION_VERSION,
                payload,
                input_artifacts: refs.clone(),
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
        };
        let events = execute(&inv, dir.path());
        assert!(
            matches!(events.last(), Some(Event::Completed { .. })),
            "{events:?}"
        );
        let out: Vec<ArtifactRef> = events
            .into_iter()
            .filter_map(|e| match e {
                Event::Artifact { artifact, .. } => Some(artifact),
                _ => None,
            })
            .collect();
        refs.extend(out.iter().cloned());
        out.last().unwrap().clone()
    };
    let snap = step(
        "document.capture",
        json!({"content_utf8": text, "media_type": "text/plain", "source_name": "omnibus", "language": "en"}),
    );
    let raw = step("document.extract", json!({"source_snapshot": snap}));
    let reading = step(
        "document.prepare",
        json!({"raw_book": raw, "language": "en"}),
    );
    serde_json::from_slice(
        &std::fs::read(dir.path().join("objects").join(&reading.sha256)).unwrap(),
    )
    .unwrap()
}

fn page(lines: &[&str]) -> String {
    lines.join("\n\n")
}

fn omnibus() -> String {
    let mut pages = vec![page(&["The First Book", "A title page line."])];
    for book in ["first", "second"] {
        for chapter in 1..=3 {
            pages.push(page(&[
                &format!("Chapter {chapter}"),
                &format!("The {book} book, chapter {chapter}, opens here."),
                "It goes on for a while.",
            ]));
            pages.push(page(&[
                &format!("The {book} book, chapter {chapter}, goes on."),
                "Then it ends.",
            ]));
        }
        if book == "first" {
            pages.push(page(&["The Second Book", "Another title page line."]));
        }
    }
    pages.join("\u{000c}")
}

#[test]
fn omnibus_restarting_numbering_keeps_every_chapter() {
    let book = prepare_text(&omnibus());
    let titles: Vec<&str> = book["chapters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["title"].as_str().unwrap())
        .collect();
    assert_eq!(
        titles,
        [
            "Document",
            "Chapter 1",
            "Chapter 2",
            "Chapter 3",
            "Chapter 1",
            "Chapter 2",
            "Chapter 3"
        ]
    );
}

#[test]
fn heading_form_running_header_on_nearby_pages_is_furniture() {
    let mut pages = vec![];
    for n in 1..=4 {
        pages.push(page(&[
            "Chapter 7",
            &format!("Page {n} of the seventh chapter."),
        ]));
    }
    let book = prepare_text(&pages.join("\u{000c}"));
    let roles: Vec<&str> = book["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["text"] == "Chapter 7")
        .map(|b| b["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, ["furniture"; 4]);
}
