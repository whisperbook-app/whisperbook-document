//! The title line of a plain-text book (adapter 1.3.0 and later).
//!
//! A text file usually opens with its title on a line of its own, above the first chapter
//! heading. Until 1.3.0 that line alone became a chapter named "Document". From 1.3.0 it is
//! front matter: it keeps its place and its text, and it opens no chapter.

use serde_json::{Value, json};
use whisperbook_document::{execute, protocol::*};

/// The adapter version released before the rule.
const RELEASED_BEFORE_THE_RULE: &str = "1.2.0";

struct Pipeline {
    dir: tempfile::TempDir,
    refs: Vec<ArtifactRef>,
    adapter_version: String,
}
impl Pipeline {
    fn current() -> Self {
        Self::pinned_to(env!("CARGO_PKG_VERSION"))
    }
    fn pinned_to(version: &str) -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            refs: vec![],
            adapter_version: version.into(),
        }
    }
    fn step(&mut self, operation: &str, payload: Value) -> ArtifactRef {
        self.step_requiring(operation, payload, &[])
    }
    fn step_requiring(
        &mut self,
        operation: &str,
        payload: Value,
        features: &[&str],
    ) -> ArtifactRef {
        let invocation = Invocation {
            execution_id: "e".into(),
            attempt_id: "a".into(),
            request: Request {
                operation_id: operation.into(),
                operation_version: 1,
                payload,
                input_artifacts: self.refs.clone(),
                required_features: features.iter().map(|f| f.to_string()).collect(),
                execution_profile: Profile {
                    profile_id: "default".into(),
                    adapter_id: "whisperbook-document".into(),
                    adapter_version: self.adapter_version.clone(),
                    model_assets: vec![],
                    settings: Default::default(),
                },
            },
        };
        let events = execute(&invocation, self.dir.path());
        assert_eq!(events.last().unwrap().event_type, "completed", "{events:?}");
        let refs: Vec<ArtifactRef> = events.iter().filter_map(|e| e.artifact.clone()).collect();
        self.refs.extend(refs.iter().cloned());
        refs.last().unwrap().clone()
    }
    /// Capture, extract and prepare; the bytes of the reading book.
    fn reading_bytes(
        &mut self,
        text: &str,
        media_type: &str,
        language: &str,
        features: &[&str],
    ) -> Vec<u8> {
        let snapshot = self.step(
            "document.capture",
            json!({"content_utf8": text, "media_type": media_type,
                   "source_name": "title-line", "language": language}),
        );
        let raw = self.step("document.extract", json!({"source_snapshot": snapshot}));
        let reading = self.step_requiring(
            "document.prepare",
            json!({"raw_book": raw, "language": language}),
            features,
        );
        std::fs::read(self.dir.path().join("objects").join(&reading.sha256)).unwrap()
    }
    /// The reading book of an English plain-text source.
    fn book(&mut self, text: &str) -> Value {
        serde_json::from_slice(&self.reading_bytes(text, "text/plain", "en", &[])).unwrap()
    }
    /// Capture, extract and prepare; the chapters as (title, [(role, text)]).
    fn chapters(&mut self, text: &str, media_type: &str, language: &str) -> Vec<Chapter> {
        let book: Value =
            serde_json::from_slice(&self.reading_bytes(text, media_type, language, &[])).unwrap();
        let block = |id: &Value| {
            let b = book["blocks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|b| &b["block_id"] == id)
                .unwrap();
            (
                b["role"].as_str().unwrap().to_owned(),
                b["text"].as_str().unwrap().to_owned(),
            )
        };
        let chapters: Vec<Chapter> = book["chapters"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| Chapter {
                title: c["title"].as_str().unwrap().to_owned(),
                blocks: c["block_ids"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(block)
                    .collect(),
            })
            .collect();
        // Whatever the rule decides, no block is lost and none changes place.
        assert_eq!(
            chapters.iter().flat_map(|c| &c.blocks).count(),
            book["blocks"].as_array().unwrap().len()
        );
        chapters
    }
    fn text(&mut self, text: &str) -> Vec<Chapter> {
        self.chapters(text, "text/plain", "en")
    }
}

#[derive(Debug, PartialEq)]
struct Chapter {
    title: String,
    blocks: Vec<(String, String)>,
}
fn titles(chapters: &[Chapter]) -> Vec<&str> {
    chapters.iter().map(|c| c.title.as_str()).collect()
}
fn block(role: &str, text: &str) -> (String, String) {
    (role.into(), text.into())
}

const LAMP_KEEPER: &str = "The Lamp Keeper\n\nChapter 1\nThe Harbour\n\nThe fog came in before supper.\n\nChapter 2\n\nThe letter arrived on a Tuesday.";

#[test]
fn a_title_line_above_the_first_heading_opens_no_chapter() {
    let chapters = Pipeline::current().text(LAMP_KEEPER);
    assert_eq!(titles(&chapters), ["Chapter 1", "Chapter 2"]);
}

#[test]
fn the_title_line_stays_in_the_book_as_front_matter_of_the_first_chapter() {
    let chapters = Pipeline::current().text(LAMP_KEEPER);
    assert_eq!(
        chapters[0].blocks[..2],
        [
            block("furniture", "The Lamp Keeper"),
            block("heading", "Chapter 1")
        ]
    );
}

#[test]
fn a_french_title_line_is_front_matter_too() {
    let chapters = Pipeline::current().chapters(
        "Le Gardien du phare\n\nChapitre 1\n\nLe brouillard vint avant le souper.",
        "text/plain",
        "fr",
    );
    assert_eq!(titles(&chapters), ["Chapitre 1"]);
    assert_eq!(
        chapters[0].blocks[0],
        block("furniture", "Le Gardien du phare")
    );
}

#[test]
fn a_title_line_directly_above_the_heading_is_front_matter() {
    let chapters = Pipeline::current().text("The Lamp Keeper\nChapter 1\n\nThe fog came in.");
    assert_eq!(titles(&chapters), ["Chapter 1"]);
}

#[test]
fn a_request_pinned_to_the_earlier_adapter_keeps_the_document_chapter() {
    let chapters = Pipeline::pinned_to(RELEASED_BEFORE_THE_RULE).text(LAMP_KEEPER);
    assert_eq!(titles(&chapters), ["Document", "Chapter 1", "Chapter 2"]);
    assert_eq!(chapters[0].blocks, [block("narration", "The Lamp Keeper")]);
}

#[test]
fn a_sentence_above_the_first_heading_is_content_and_keeps_its_chapter() {
    for closing in [".", "!", "?", ":", ";", ",", "…"] {
        let text = format!("It began in the fog{closing}\n\nChapter 1\n\nThe fog came in.");
        let chapters = Pipeline::current().text(&text);
        assert_eq!(titles(&chapters), ["Document", "Chapter 1"], "{closing}");
        assert_eq!(chapters[0].blocks[0].0, "narration", "{closing}");
    }
}

#[test]
fn a_spoken_line_above_the_first_heading_is_content() {
    let chapters = Pipeline::current().text("\"Light the lamp\"\n\nChapter 1\n\nThe fog came in.");
    assert_eq!(titles(&chapters), ["Document", "Chapter 1"]);
    assert_eq!(chapters[0].blocks[0].0, "dialogue");
}

#[test]
fn more_than_one_block_above_the_first_heading_is_left_as_a_chapter() {
    let chapters =
        Pipeline::current().text("The Lamp Keeper\n\nA Novel\n\nChapter 1\n\nThe fog came in.");
    assert_eq!(titles(&chapters), ["Document", "Chapter 1"]);
    assert_eq!(
        chapters[0].blocks,
        [
            block("narration", "The Lamp Keeper"),
            block("narration", "A Novel")
        ]
    );
}

#[test]
fn a_first_line_with_no_heading_after_it_is_content() {
    let chapters = Pipeline::current().text("The Lamp Keeper\n\nThe fog came in before supper.");
    assert_eq!(titles(&chapters), ["Document"]);
    assert_eq!(chapters[0].blocks[0], block("narration", "The Lamp Keeper"));
}

#[test]
fn a_line_too_long_for_a_title_is_content() {
    let long = "word ".repeat(21).trim_end().to_owned();
    assert!(long.chars().count() > 100);
    let chapters = Pipeline::current().text(&format!("{long}\n\nChapter 1\n\nThe fog came in."));
    assert_eq!(titles(&chapters), ["Document", "Chapter 1"]);
}

#[test]
fn only_plain_text_has_a_title_line() {
    let chapters = Pipeline::current().chapters(
        "<html><body><p>The Lamp Keeper</p><h1>Chapter 1</h1><p>The fog came in.</p></body></html>",
        "text/html",
        "en",
    );
    assert_eq!(chapters[0].blocks[0], block("narration", "The Lamp Keeper"));
    assert_eq!(chapters.len(), 2);
}

#[test]
fn every_released_adapter_version_is_still_accepted_newest_first() {
    let described = whisperbook_document::describe();
    for operation in described["operations"].as_array().unwrap() {
        let versions: Vec<&str> = operation["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["adapter_version"].as_str().unwrap())
            .collect();
        assert_eq!(
            versions,
            [
                env!("CARGO_PKG_VERSION"),
                "1.5.0",
                "1.4.0",
                "1.3.0",
                "1.2.0",
                "1.1.0"
            ],
            "{}",
            operation["operation_id"]
        );
    }
}

#[test]
fn two_joined_lines_above_the_first_heading_are_content() {
    let chapters = Pipeline::current()
        .text("The Lamp Keeper\nby a harbour clerk\n\nChapter 1\n\nThe fog came in.");
    assert_eq!(titles(&chapters), ["Document", "Chapter 1"]);
    assert_eq!(chapters[0].blocks.len(), 1, "{chapters:?}");
}

// The title on the wire: `reading_book.title` (contract 1.2.0 proposal, `conformance/book-title.json`).

#[test]
fn the_title_line_is_the_title_of_the_reading_book() {
    let book = Pipeline::current().book(LAMP_KEEPER);
    assert_eq!(book["title"], "The Lamp Keeper");
}

#[test]
fn a_version_2_reading_book_carries_the_title_too() {
    let bytes = Pipeline::current().reading_bytes(
        "Le Gardien du phare\n\nChapitre 1\n\nLe brouillard vint avant le souper.",
        "text/plain",
        "fr",
        &["reading.block_language.v1"],
    );
    let book: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(book["schema_version"], 2);
    assert_eq!(book["title"], "Le Gardien du phare");
}

#[test]
fn a_book_without_a_title_line_has_no_title_member() {
    for text in [
        "Chapter 1\n\nThe fog came in.",
        "It began in the fog.\n\nChapter 1\n\nThe fog came in.",
        "The Lamp Keeper\n\nThe fog came in before supper.",
    ] {
        let book = Pipeline::current().book(text);
        assert!(book.get("title").is_none(), "{text}: {}", book["title"]);
    }
}

#[test]
fn a_request_pinned_to_the_earlier_adapter_gets_no_title_member() {
    let book = Pipeline::pinned_to(RELEASED_BEFORE_THE_RULE).book(LAMP_KEEPER);
    assert!(book.get("title").is_none());
}

#[test]
fn the_module_reads_back_a_reading_book_that_has_a_title() {
    let bytes = Pipeline::current().reading_bytes(LAMP_KEEPER, "text/plain", "en", &[]);
    let book: whisperbook_document::document::ReadingBook = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(book.chapters.len(), 2);
    assert!(
        String::from_utf8(bytes)
            .unwrap()
            .contains(r#""title":"The Lamp Keeper""#)
    );
}
