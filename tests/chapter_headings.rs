//! Chapter headings that come back at page edges (adapter 1.4.0 and later).
//!
//! In a paginated source a line that comes back at page edges is a running header, and
//! until 1.4.0 any such line was furniture. An omnibus restarts its numbering in each of
//! its books, so "Chapter 1" opens a page once per book: every chapter heading after the
//! first book became furniture, and most of the omnibus fell into one chapter. From 1.4.0 a
//! heading-form line is a running header only when it comes back within two pages.
//! All text here is synthetic.

use serde_json::{Value, json};
use whisperbook_document::{execute, protocol::*};

/// The adapter version released before the rule.
const RELEASED_BEFORE_THE_RULE: &str = "1.3.0";
/// The release that brought the rule, before 1.5.0 extended it to every line.
const WITH_THE_RULE: &str = "1.4.0";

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
        let invocation = Invocation {
            execution_id: "e".into(),
            attempt_id: "a".into(),
            request: Request {
                operation_id: operation.into(),
                operation_version: 1,
                payload,
                input_artifacts: self.refs.clone(),
                required_features: vec![],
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
    /// Capture, extract and prepare an English plain-text source; the reading book.
    fn book(&mut self, text: &str) -> Value {
        let snapshot = self.step(
            "document.capture",
            json!({"content_utf8": text, "media_type": "text/plain",
                   "source_name": "omnibus", "language": "en"}),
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
fn titles(book: &Value) -> Vec<String> {
    book["chapters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["title"].as_str().unwrap().to_owned())
        .collect()
}
fn roles_of(book: &Value, text: &str) -> Vec<String> {
    book["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["text"] == text)
        .map(|b| b["role"].as_str().unwrap().to_owned())
        .collect()
}
/// One page: its lines, as paragraphs.
fn page(lines: &[&str]) -> String {
    lines.join("\n\n")
}
/// Two books bound together, each with three chapters numbered from one; each chapter
/// opens a page and runs onto the next.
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
fn an_omnibus_restarting_its_numbering_keeps_every_chapter() {
    let book = Pipeline::current().book(&omnibus());
    assert_eq!(
        titles(&book),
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
    assert_eq!(roles_of(&book, "Chapter 1"), ["heading", "heading"]);
}

#[test]
fn a_request_pinned_to_the_earlier_adapter_keeps_its_output() {
    let book = Pipeline::pinned_to(RELEASED_BEFORE_THE_RULE).book(&omnibus());
    // Every heading comes back once, at a page edge: all were taken for running headers.
    assert_eq!(titles(&book), ["Document"]);
    assert_eq!(roles_of(&book, "Chapter 2"), ["furniture", "furniture"]);
}

#[test]
fn a_heading_form_running_header_on_nearby_pages_is_still_furniture() {
    // A running header repeating the chapter's name at the top of each of its pages,
    // and a running header on every other page.
    let mut pages = vec![];
    for n in 1..=4 {
        pages.push(page(&[
            "Chapter 7",
            &format!("Page {n} of the seventh chapter."),
        ]));
    }
    for n in 1..=4 {
        let header = if n % 2 == 0 {
            "Chapter 8"
        } else {
            "A Running Title"
        };
        pages.push(page(&[header, &format!("Page {n} of the eighth chapter.")]));
    }
    let book = Pipeline::current().book(&pages.join("\u{000c}"));
    assert_eq!(roles_of(&book, "Chapter 7"), ["furniture"; 4]);
    assert_eq!(roles_of(&book, "Chapter 8"), ["furniture"; 2]);
    assert_eq!(roles_of(&book, "A Running Title"), ["furniture"; 2]);
    assert_eq!(titles(&book), ["Document"]);
}

#[test]
fn other_repeated_page_edge_lines_are_unchanged() {
    // In 1.4.0 the rule is about heading-form lines only: any other line that comes back at
    // a page edge is furniture as before, however far apart. From 1.5.0 every line gets the
    // nearby-pages test: see tests/short_lines.rs.
    let mut pages = vec![page(&["Chapter 1", "Opening line of the book."])];
    pages.extend((0..6).map(|n| page(&[&format!("Line {n} of the middle."), "More."])));
    pages.push(page(&["Chapter 2", "Closing line of the book."]));
    let text = pages.join("\u{000c}");
    let rule = Pipeline::pinned_to(WITH_THE_RULE).book(&text);
    let earlier = Pipeline::pinned_to(RELEASED_BEFORE_THE_RULE).book(&text);
    assert_eq!(roles_of(&rule, "More."), ["furniture"; 6]);
    assert_eq!(roles_of(&earlier, "More."), ["furniture"; 6]);
    assert_eq!(titles(&rule), ["Chapter 1", "Chapter 2"]);
}
