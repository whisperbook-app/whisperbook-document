//! Plain-text title line handling in Contracts v2.0.
use serde_json::{Map, Value, json};
use whisperbook_document::{ADAPTER_ID, ADAPTER_VERSION, execute};
use whisperbook_wire::{
    ArtifactRef, Event, ExecutionProfile, Invocation, OPERATION_VERSION, Request,
};

struct Pipeline {
    dir: tempfile::TempDir,
    refs: Vec<ArtifactRef>,
}

impl Pipeline {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            refs: vec![],
        }
    }

    fn step(&mut self, operation: &str, payload: Value) -> ArtifactRef {
        let invocation = Invocation {
            execution_id: "e".into(),
            attempt_id: "a".into(),
            request: Request {
                operation_id: operation.into(),
                operation_version: OPERATION_VERSION,
                payload,
                input_artifacts: self.refs.clone(),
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
        let events = execute(&invocation, self.dir.path());
        assert!(
            matches!(events.last(), Some(Event::Completed { .. })),
            "{events:?}"
        );
        let refs: Vec<ArtifactRef> = events
            .into_iter()
            .filter_map(|e| match e {
                Event::Artifact { artifact, .. } => Some(artifact),
                _ => None,
            })
            .collect();
        self.refs.extend(refs.iter().cloned());
        refs.last().unwrap().clone()
    }

    fn book(&mut self, text: &str) -> Value {
        let snapshot = self.step(
            "document.capture",
            json!({"content_utf8": text, "media_type": "text/plain",
                   "source_name": "title-line", "language": "en"}),
        );
        let raw = self.step("document.extract", json!({"source_snapshot": snapshot}));
        let reading = self.step(
            "document.prepare",
            json!({"raw_book": raw, "language": "en"}),
        );
        serde_json::from_slice(
            &std::fs::read(self.dir.path().join("objects").join(&reading.sha256)).unwrap(),
        )
        .unwrap()
    }
}

const LAMP_KEEPER: &str = "The Lamp Keeper\n\nChapter 1\nThe Harbour\n\nThe fog came in before supper.\n\nChapter 2\n\nThe letter arrived on a Tuesday.";

#[test]
fn a_title_line_above_the_first_heading_is_front_matter_and_sets_title() {
    let book = Pipeline::new().book(LAMP_KEEPER);
    assert_eq!(book["title"], "The Lamp Keeper");
    let titles: Vec<&str> = book["chapters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["Chapter 1", "Chapter 2"]);
    let blocks = book["blocks"].as_array().unwrap();
    assert_eq!(blocks[0]["role"], "furniture");
    assert_eq!(blocks[0]["text"], "The Lamp Keeper");
    assert_eq!(blocks[1]["role"], "heading");
    assert_eq!(blocks[1]["text"], "Chapter 1");
}

#[test]
fn sentence_before_first_heading_is_not_treated_as_title_line() {
    let book = Pipeline::new().book("Introductory sentence.\n\nChapter 1\n\nBody text.");
    assert!(book.get("title").is_none());
    let titles: Vec<&str> = book["chapters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["Document", "Chapter 1"]);
}
