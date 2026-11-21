//! Short lines that come back at page edges (adapter 1.5.0 and later).
//!
//! In a paginated source a line that comes back at page edges was furniture, taken for a
//! running header or footer, however far apart its pages were. A book's one-word replies
//! and short lines of narration come back too, and some land at a page edge more than once,
//! so they were silently left out of the reading. From 1.5.0 a repeated page-edge line is a
//! running header or footer only when it stands at the same edge, top or bottom, of two
//! pages at most two pages apart; 1.4.0 applied that test to chapter headings only.
//! All text here is synthetic.

use serde_json::{Value, json};
use whisperbook_document::{execute, protocol::*};

/// The adapter version released before the rule.
const RELEASED_BEFORE_THE_RULE: &str = "1.4.0";
/// SHA-256 of the reading_book that release 1.4.0 (commit 102b0e2, then current) prepares
/// from `far_apart()`. A request pinned to 1.4.0 must keep these bytes.
const RELEASE_1_4_0_FAR_APART: &str =
    "265f0064e02bee0fa8c6e582df36d3d8acd611054eb9bb5c4f2487cc1516a54c";

struct Pipeline {
    dir: tempfile::TempDir,
    refs: Vec<ArtifactRef>,
    adapter_version: String,
    reading_sha256: String,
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
            reading_sha256: String::new(),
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
                   "source_name": "paged book", "language": "en"}),
        );
        let raw = self.step("document.extract", json!({"source_snapshot": snapshot}));
        let reading = self.step(
            "document.prepare",
            json!({"raw_book": raw, "language": "en"}),
        );
        self.reading_sha256 = reading.sha256.clone();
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
/// The reading text, furniture left out, as a listener hears it.
fn heard(book: &Value) -> Vec<String> {
    book["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["role"] != "furniture")
        .map(|b| b["text"].as_str().unwrap().to_owned())
        .collect()
}
/// One page: its lines, as paragraphs.
fn page(lines: &[&str]) -> String {
    lines.join("\n\n")
}
/// Thirty pages of prose; `top` and `bottom` replace the first or last line of some pages.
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

/// A one-word reply that ends three pages and a short line of narration that opens two,
/// never within two pages of each other.
fn far_apart() -> String {
    pages_with(
        &[(5, "Tess blinked."), (26, "Tess blinked.")],
        &[(3, "“Quibble.”"), (9, "“Quibble.”"), (17, "“Quibble.”")],
    )
}

#[test]
fn short_lines_that_come_back_far_apart_at_page_edges_are_read() {
    let book = Pipeline::current().book(&far_apart());
    assert_eq!(roles_of(&book, "“Quibble.”"), ["dialogue"; 3]);
    assert_eq!(roles_of(&book, "Tess blinked."), ["narration"; 2]);
    assert!(
        book["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|b| b["role"] != "furniture")
    );
}

#[test]
fn a_request_pinned_to_the_earlier_adapter_keeps_its_output() {
    let mut pinned = Pipeline::pinned_to(RELEASED_BEFORE_THE_RULE);
    let book = pinned.book(&far_apart());
    assert_eq!(roles_of(&book, "“Quibble.”"), ["furniture"; 3]);
    assert_eq!(roles_of(&book, "Tess blinked."), ["furniture"; 2]);
    assert_eq!(pinned.reading_sha256, RELEASE_1_4_0_FAR_APART);
}

#[test]
fn a_passage_printed_twice_is_read_twice() {
    // The same three pages bound in twice, far apart: their edge lines come back exactly
    // once each, like a running header's would, but at distant pages.
    let passage = [
        page(&[
            "Short reply.",
            "A line inside the passage.",
            "Its first page ends.",
        ]),
        page(&[
            "Its second page opens.",
            "Another line inside.",
            "Tess waited again.",
        ]),
        page(&["And then it rained.", "The passage closes here."]),
    ];
    let filler = (0..12).map(|n| {
        page(&[
            &format!("Filler page {n} opens."),
            &format!("Filler page {n} ends."),
        ])
    });
    let mut pages: Vec<String> = passage.to_vec();
    pages.extend(filler);
    pages.extend(passage.iter().cloned());
    let book = Pipeline::current().book(&pages.join("\u{000c}"));
    for line in [
        "Short reply.",
        "Its first page ends.",
        "Its second page opens.",
        "Tess waited again.",
        "And then it rained.",
    ] {
        assert_eq!(roles_of(&book, line), ["narration"; 2], "{line}");
    }
    let earlier = Pipeline::pinned_to(RELEASED_BEFORE_THE_RULE).book(&pages.join("\u{000c}"));
    assert_eq!(roles_of(&earlier, "Tess waited again."), ["furniture"; 2]);
}

#[test]
fn running_headers_and_page_numbers_are_still_furniture() {
    // The book's title at the top of every left-hand page, the chapter's title at the top
    // of every right-hand page, and a page number at the bottom of every page.
    let mut pages = vec![page(&[
        "Chapter 1",
        "The chapter opens on a page without a running header.",
        "1",
    ])];
    for n in 2..=9 {
        let header = if n % 2 == 0 {
            "The Book Title"
        } else {
            "The Chapter Title"
        };
        let number = n.to_string();
        pages.push(page(&[
            header,
            &format!("Text of page {n}, all of it content."),
            &number,
        ]));
    }
    let book = Pipeline::current().book(&pages.join("\u{000c}"));
    assert_eq!(roles_of(&book, "The Book Title"), ["furniture"; 4]);
    assert_eq!(roles_of(&book, "The Chapter Title"), ["furniture"; 4]);
    for n in 1..=9 {
        assert_eq!(
            roles_of(&book, &n.to_string()),
            ["furniture"],
            "page number {n}"
        );
    }
    assert_eq!(titles(&book), ["Chapter 1"]);
    assert_eq!(
        heard(&book).len(),
        1 + 9,
        "the heading and one line per page"
    );
}

#[test]
fn a_running_footer_is_still_furniture() {
    let mut pages = vec![page(&[
        "Chapter 1",
        "Opening line of the book.",
        "A Repeated Footer",
    ])];
    pages.extend((0..6).map(|n| page(&[&format!("Line {n} of the middle."), "A Repeated Footer"])));
    pages.push(page(&[
        "Chapter 2",
        "Closing line of the book.",
        "A Repeated Footer",
    ]));
    let book = Pipeline::current().book(&pages.join("\u{000c}"));
    assert_eq!(roles_of(&book, "A Repeated Footer"), ["furniture"; 8]);
    assert_eq!(titles(&book), ["Chapter 1", "Chapter 2"]);
}

#[test]
fn a_line_at_the_bottom_of_one_page_and_the_top_of_the_next_is_read() {
    // Nearby, but not at the same edge: no running header or footer moves between them.
    let text = pages_with(&[(11, "“Nope, said Tess.”")], &[(10, "“Nope, said Tess.”")]);
    let book = Pipeline::current().book(&text);
    assert_eq!(roles_of(&book, "“Nope, said Tess.”"), ["dialogue"; 2]);
    let earlier = Pipeline::pinned_to(RELEASED_BEFORE_THE_RULE).book(&text);
    assert_eq!(roles_of(&earlier, "“Nope, said Tess.”"), ["furniture"; 2]);
}

#[test]
fn an_omnibus_restarting_its_numbering_keeps_every_chapter() {
    // The 1.4.0 rule for chapter headings still holds under the general one.
    let mut pages = vec![];
    for book in ["first", "second"] {
        for chapter in 1..=3 {
            pages.push(page(&[
                &format!("Chapter {chapter}"),
                &format!("The {book} book, chapter {chapter}, opens here."),
            ]));
            pages.push(page(&[&format!(
                "The {book} book, chapter {chapter}, goes on."
            )]));
        }
    }
    let book = Pipeline::current().book(&pages.join("\u{000c}"));
    assert_eq!(
        titles(&book),
        [
            "Chapter 1",
            "Chapter 2",
            "Chapter 3",
            "Chapter 1",
            "Chapter 2",
            "Chapter 3"
        ]
    );
}
