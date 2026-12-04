//! Nearby running-header detection keeps far-apart short replies as spoken content.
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
        json!({"content_utf8": text, "media_type": "text/plain", "source_name": "paged book", "language": "en"}),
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

fn pages_with(top: &[(usize, &str)], bottom: &[(usize, &str)]) -> String {
    (0..30)
        .map(|n| {
            let first = format!("Page {n} opens with a sentence of its own.");
            let last = format!("Page {n} closes with a sentence of its own.");
            let first = top
                .iter()
                .find(|(p, _)| *p == n)
                .map_or(first.as_str(), |(_, line)| line);
            let last = bottom
                .iter()
                .find(|(p, _)| *p == n)
                .map_or(last.as_str(), |(_, line)| line);
            page(&[first, "Some words fill the middle of the page.", last])
        })
        .collect::<Vec<_>>()
        .join("\u{000c}")
}

#[test]
fn short_lines_far_apart_at_page_edges_stay_readable_while_nearby_headers_are_furniture() {
    let text = pages_with(
        &[(5, "Tess blinked."), (26, "Tess blinked.")],
        &[(3, "“Quibble.”"), (9, "“Quibble.”"), (17, "“Quibble.”")],
    );
    let book = prepare_text(&text);
    let blocks = book["blocks"].as_array().unwrap();
    let quibbles: Vec<&str> = blocks
        .iter()
        .filter(|b| b["text"] == "“Quibble.”")
        .map(|b| b["role"].as_str().unwrap())
        .collect();
    assert_eq!(quibbles, ["dialogue"; 3]);
    assert!(blocks.iter().all(|b| b["role"] != "furniture"));

    let running = pages_with(&[(1, "THE HARBOUR"), (3, "THE HARBOUR")], &[]);
    let book2 = prepare_text(&running);
    let headers: Vec<&str> = book2["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["text"] == "THE HARBOUR")
        .map(|b| b["role"].as_str().unwrap())
        .collect();
    assert_eq!(headers, ["furniture"; 2]);
}
