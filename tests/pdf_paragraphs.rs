//! PDF paragraphs follow the page layout (adapter 1.6.0 and later).
//!
//! A PDF's extracted text breaks every printed line, with no blank line between paragraphs
//! in most typeset books. Up to 1.5.0 a line joined the paragraph above only when that line
//! had no closing punctuation and this one started in lowercase, so a paragraph was cut
//! wherever a printed line happened to end a sentence ("...broken.⏎So I sat up") or happened
//! to start with a capital ("...though⏎I didn't know"). Each cut became its own take, and
//! the narration stopped there. From 1.6.0 extraction records where each printed line starts
//! and ends against the page's text margins, and preparation joins a line that starts at the
//! left margin to a line above it that reaches the right margin: the line above was wrapped,
//! whatever its last character or this line's first. An indented line, or one under a line
//! that stops short, still opens a paragraph. All text here is synthetic.

use serde_json::{Value, json};
use whisperbook_document::{execute, protocol::*};

/// The adapter version released before the rule.
const RELEASED_BEFORE_THE_RULE: &str = "1.5.0";
/// Courier glyphs are 600/1000 em wide: 7.2 pt at 12 pt.
const CHAR: f64 = 7.2;
const LEFT: f64 = 72.0;
/// Characters in a full printed line; a paragraph's first line is indented by `INDENT`.
const WIDTH: usize = 48;
const INDENT: usize = 3;

/// One printed line: indented or not, and its text, set in Courier 12 pt.
type Line = (bool, &'static str);

/// Two pages typeset like a novel: indented first lines, full lines in between, no blank
/// line between paragraphs, a page number at the foot of each page.
fn novel() -> Vec<Vec<Line>> {
    vec![
        vec![
            // A line that ends mid-sentence, then one that opens with a capital.
            (true, "The rain kept on through the night and though"),
            // A full line that ends a sentence, then one that opens another.
            (false, "I knew the roof would hold. I lay awake, anyway."),
            (false, "Toward morning the wind dropped and I slept."),
            (true, "The house was quiet when I came down."),
            // A quoted paragraph wrapped before a name.
            (true, "“Did you sleep at all?” Flora asked, and then"),
            (false, "Random came in with the cups."),
            // A paragraph whose last line reaches the margin, then an indented one.
            (true, "I took a cup and thanked her; we stood at the"),
            (false, "window for a time and watched the rain thin out."),
            (true, "It cleared by noon."),
            // A line that opens with a dash mid-sentence continues its paragraph; after a
            // sentence's end, a dash opens a line of dialogue.
            (true, "I was in some sort of private room, it seemed"),
            (false, "—so somebody was paying the bill. But who?"),
            (true, "No one I knew had that kind of money to burn."),
            (false, "— Personne, dit-elle."),
            // A line that opens a quotation at the margin stays its own block: it may be
            // another speaker's line.
            (true, "Then she turned to me and said, softly, as if"),
            (false, "“You should go before they come back for you.”"),
            // A paragraph that runs over the page break.
            (true, "The road to Amber was long and that left only"),
        ],
        vec![(false, "Star to carry us both, so we took turns walking.")],
    ]
}

/// The text a listener hears from `novel()` from 1.6.0 on.
fn heard_from_1_6_0() -> Vec<&'static str> {
    vec![
        "The rain kept on through the night and though I knew the roof would hold. I lay awake, anyway. Toward morning the wind dropped and I slept.",
        "The house was quiet when I came down.",
        "“Did you sleep at all?” Flora asked, and then Random came in with the cups.",
        "I took a cup and thanked her; we stood at the window for a time and watched the rain thin out.",
        "It cleared by noon.",
        "I was in some sort of private room, it seemed —so somebody was paying the bill. But who?",
        "No one I knew had that kind of money to burn.",
        "— Personne, dit-elle.",
        "Then she turned to me and said, softly, as if",
        "“You should go before they come back for you.”",
        "The road to Amber was long and that left only Star to carry us both, so we took turns walking.",
    ]
}

/// WinAnsi bytes of a line, as a PDF hex string.
fn hex(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '“' => 0x93,
            '”' => 0x94,
            '’' => 0x92,
            '—' => 0x97,
            c if c.is_ascii() => c as u8,
            c => panic!("no WinAnsi byte for {c:?}"),
        })
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A PDF of `pages`: each line placed on its own baseline, 14 pt apart, page numbers at the
/// foot. Full lines are checked to fill the measure exactly.
fn pdf(pages: &[Vec<Line>]) -> String {
    let count = pages.len();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!(
            "<< /Type /Pages /Kids [{}] /Count {count} >>",
            (0..count)
                .map(|i| format!("{} 0 R", 4 + 2 * i))
                .collect::<Vec<_>>()
                .join(" ")
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Courier /Encoding /WinAnsiEncoding >>".into(),
    ];
    for (n, lines) in pages.iter().enumerate() {
        let mut stream = String::new();
        for (i, (indented, text)) in lines.iter().enumerate() {
            let width = text.chars().count();
            let measure = WIDTH - if *indented { INDENT } else { 0 };
            assert!(width <= measure, "{text:?} is wider than the measure");
            let x = LEFT + if *indented { INDENT as f64 * CHAR } else { 0.0 };
            let y = 740.0 - 14.0 * i as f64;
            stream.push_str(&format!(
                "BT /F1 12 Tf 1 0 0 1 {x:.1} {y:.1} Tm <{}> Tj ET\n",
                hex(text)
            ));
        }
        stream.push_str(&format!(
            "BT /F1 12 Tf 1 0 0 1 300 40 Tm <{}> Tj ET",
            hex(&(n + 1).to_string())
        ));
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>",
            5 + 2 * n
        ));
        objects.push(format!(
            "<< /Length {} >>\nstream\n{stream}\nendstream",
            stream.len()
        ));
    }
    let mut pdf = String::from("%PDF-1.4\n");
    let mut offsets = vec![];
    for (i, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.push_str(&format!("{} 0 obj\n{object}\nendobj\n", i + 1));
    }
    let xref = pdf.len();
    pdf.push_str(&format!(
        "xref\n0 {}\n0000000000 65535 f \n",
        objects.len() + 1
    ));
    for offset in offsets {
        pdf.push_str(&format!("{offset:010} 00000 n \n"));
    }
    pdf.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    ));
    pdf
}

struct Pipeline {
    dir: tempfile::TempDir,
    refs: Vec<ArtifactRef>,
    adapter_version: String,
}
impl Pipeline {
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
    fn object(&self, artifact: &ArtifactRef) -> Value {
        serde_json::from_slice(
            &std::fs::read(self.dir.path().join("objects").join(&artifact.sha256)).unwrap(),
        )
        .unwrap()
    }
    /// Capture and extract an English PDF; the raw book.
    fn raw(&mut self, pdf: &str) -> ArtifactRef {
        let snapshot = self.step(
            "document.capture",
            json!({"content_utf8": pdf, "media_type": "application/pdf",
                   "source_name": "typeset book", "language": "en"}),
        );
        self.step("document.extract", json!({"source_snapshot": snapshot}))
    }
    fn reading(&mut self, raw: &ArtifactRef) -> Value {
        let reading = self.step(
            "document.prepare",
            json!({"raw_book": raw, "language": "en"}),
        );
        self.object(&reading)
    }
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
fn role_of(book: &Value, start: &str) -> String {
    book["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["text"].as_str().unwrap().starts_with(start))
        .unwrap()["role"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn the_fixture_fills_its_full_lines_to_the_measure() {
    let pages = novel();
    let full = |page: usize, line: usize| {
        let (indented, text) = pages[page][line];
        text.chars().count() == WIDTH - if indented { INDENT } else { 0 }
    };
    for (page, line) in [
        (0, 0),
        (0, 1),
        (0, 4),
        (0, 6),
        (0, 7),
        (0, 9),
        (0, 11),
        (0, 13),
        (0, 15),
        (1, 0),
    ] {
        assert!(
            full(page, line),
            "{:?} must fill the measure",
            pages[page][line].1
        );
    }
    for (page, line) in [(0, 2), (0, 3), (0, 5), (0, 8), (0, 10), (0, 12), (0, 14)] {
        assert!(
            !full(page, line),
            "{:?} must stop short",
            pages[page][line].1
        );
    }
}

#[test]
fn a_wrapped_line_joins_its_paragraph_whatever_it_starts_or_ends_with() {
    let mut current = Pipeline::pinned_to(env!("CARGO_PKG_VERSION"));
    let raw = current.raw(&pdf(&novel()));
    let book = current.reading(&raw);
    assert_eq!(heard(&book), heard_from_1_6_0());
    assert_eq!(role_of(&book, "“Did you sleep"), "dialogue");
    assert_eq!(role_of(&book, "The road to Amber"), "narration");
    assert_eq!(role_of(&book, "I was in some sort"), "narration");
    assert_eq!(role_of(&book, "— Personne"), "dialogue");
}

#[test]
fn extraction_records_each_line_against_the_page_margins() {
    let mut current = Pipeline::pinned_to(env!("CARGO_PKG_VERSION"));
    let raw = current.raw(&pdf(&novel()));
    let raw = current.object(&raw);
    // One character per raw block: 1 when the line starts at the left margin, plus 2 when
    // it reaches the right margin. Page 1's sixteen lines, its folio, then page 2's full line
    // and folio; a folio starts and stops far from both margins. Page 2 has too few lines to
    // show its margins, so it is measured against page 1's.
    assert_eq!(raw["line_layout"], "2310212302121212030");
}

#[test]
fn a_request_pinned_to_1_5_0_keeps_its_cuts_and_its_raw_book() {
    let mut released = Pipeline::pinned_to(RELEASED_BEFORE_THE_RULE);
    let raw_ref = released.raw(&pdf(&novel()));
    let raw = released.object(&raw_ref);
    assert!(
        raw.get("line_layout").is_none(),
        "1.5.0 raw books carry no layout"
    );
    let book = released.reading(&raw_ref);
    assert_eq!(
        heard(&book),
        vec![
            "The rain kept on through the night and though",
            "I knew the roof would hold. I lay awake, anyway.",
            "Toward morning the wind dropped and I slept.",
            "The house was quiet when I came down.",
            "“Did you sleep at all?” Flora asked, and then",
            "Random came in with the cups.",
            "I took a cup and thanked her; we stood at the window for a time and watched the rain thin out.",
            "It cleared by noon.",
            "I was in some sort of private room, it seemed",
            "—so somebody was paying the bill. But who?",
            "No one I knew had that kind of money to burn.",
            "— Personne, dit-elle.",
            "Then she turned to me and said, softly, as if",
            "“You should go before they come back for you.”",
            "The road to Amber was long and that left only",
            "Star to carry us both, so we took turns walking.",
        ]
    );
    // The extracted text itself is the same bytes in both releases.
    let mut current = Pipeline::pinned_to(env!("CARGO_PKG_VERSION"));
    let current_raw = current.raw(&pdf(&novel()));
    assert_eq!(
        current.object(&current_raw)["source_text"],
        raw["source_text"]
    );
}
