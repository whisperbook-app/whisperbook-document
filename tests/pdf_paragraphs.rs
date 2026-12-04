//! PDF margin-aware paragraph joining, including flipped-Y (Chrome/Skia) transforms.
use serde_json::{Map, Value, json};
use whisperbook_document::{ADAPTER_ID, ADAPTER_VERSION, execute};
use whisperbook_wire::{
    ArtifactRef, Event, ExecutionProfile, Invocation, OPERATION_VERSION, Request,
};

const CHAR: f64 = 7.2;
const LEFT: f64 = 72.0;
const WIDTH: usize = 48;
const INDENT: usize = 3;

type Line = (bool, &'static str);

fn novel() -> Vec<Vec<Line>> {
    vec![
        vec![
            (true, "The rain kept on through the night and though"),
            (false, "I knew the roof would hold. I lay awake, anyway."),
            (false, "Toward morning the wind dropped and I slept."),
            (true, "The house was quiet when I came down."),
            (true, "“Did you sleep at all?” Helen asked, and then"),
            (false, "Thomas came in with the cups."),
            (true, "I took a cup and thanked her; we stood at the"),
            (false, "window for a time and watched the rain thin out."),
            (true, "It cleared by noon."),
            (true, "The corner shop had closed at noon, it seemed"),
            (false, "—so somebody had a key to it. But who?"),
            (true, "None of our neighbours kept such early hours."),
            (false, "— Personne, dit-elle."),
            (true, "Then she turned to me and said, softly, as if"),
            (false, "“You should go before they come back for you.”"),
            (true, "The road to the coast was long, and that left"),
        ],
        vec![(false, "Pepper to carry the two of us, so we took turns.")],
    ]
}

fn expected_heard() -> Vec<&'static str> {
    vec![
        "The rain kept on through the night and though I knew the roof would hold. I lay awake, anyway. Toward morning the wind dropped and I slept.",
        "The house was quiet when I came down.",
        "“Did you sleep at all?” Helen asked, and then Thomas came in with the cups.",
        "I took a cup and thanked her; we stood at the window for a time and watched the rain thin out.",
        "It cleared by noon.",
        "The corner shop had closed at noon, it seemed —so somebody had a key to it. But who?",
        "None of our neighbours kept such early hours.",
        "— Personne, dit-elle.",
        "Then she turned to me and said, softly, as if",
        "“You should go before they come back for you.”",
        "The road to the coast was long, and that left Pepper to carry the two of us, so we took turns.",
    ]
}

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

fn build_pdf(pages: &[Vec<Line>], flip_y: bool) -> String {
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
    let d_sign = if flip_y { "-1" } else { "1" };
    for (n, lines) in pages.iter().enumerate() {
        let mut stream = String::new();
        for (i, (indented, text)) in lines.iter().enumerate() {
            let width = text.chars().count();
            let measure = WIDTH - if *indented { INDENT } else { 0 };
            assert!(width <= measure, "{text:?} is wider than the measure");
            let x = LEFT + if *indented { INDENT as f64 * CHAR } else { 0.0 };
            let y = 740.0 - 14.0 * i as f64;
            stream.push_str(&format!(
                "BT /F1 12 Tf 1 0 0 {d_sign} {x:.1} {y:.1} Tm <{}> Tj ET\n",
                hex(text)
            ));
        }
        stream.push_str(&format!(
            "BT /F1 12 Tf 1 0 0 {d_sign} 300 40 Tm <{}> Tj ET",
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

fn prepare_pdf(pdf_bytes: &[u8]) -> (Value, Value) {
    let dir = tempfile::tempdir().unwrap();
    let mut refs: Vec<ArtifactRef> = Vec::new();
    let content = whisperbook_wire::Store::granted(dir.path(), &[], Default::default())
        .put_bytes("whisperbook.source_bytes", 2, "application/pdf", pdf_bytes)
        .unwrap();
    refs.push(content.clone());

    let mut step = |op: &str, payload: Value| -> ArtifactRef {
        let inv = Invocation {
            execution_id: "pdf-para".into(),
            attempt_id: "1".into(),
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
        json!({"content_artifact": content, "media_type": "application/pdf", "source_name": "novel.pdf", "language": "en"}),
    );
    let raw_ref = step("document.extract", json!({"source_snapshot": snap}));
    let reading_ref = step(
        "document.prepare",
        json!({"raw_book": raw_ref, "language": "en"}),
    );
    let raw: Value = serde_json::from_slice(
        &std::fs::read(dir.path().join("objects").join(&raw_ref.sha256)).unwrap(),
    )
    .unwrap();
    let reading: Value = serde_json::from_slice(
        &std::fs::read(dir.path().join("objects").join(&reading_ref.sha256)).unwrap(),
    )
    .unwrap();
    (raw, reading)
}

#[test]
fn pdf_paragraphs_follow_page_margins_for_standard_and_flipped_y_matrices() {
    for flip_y in [false, true] {
        let pdf_src = build_pdf(&novel(), flip_y);
        let (raw, reading) = prepare_pdf(pdf_src.as_bytes());
        let layout = raw["line_layout"]
            .as_str()
            .expect("line_layout must be populated even with flipped-Y");
        assert!(
            layout.contains('3'),
            "flip_y={flip_y} produced degraded line_layout: {layout}"
        );
        let heard: Vec<&str> = reading["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|b| b["role"] != "furniture")
            .map(|b| b["text"].as_str().unwrap())
            .collect();
        assert_eq!(heard, expected_heard(), "flip_y={flip_y}");
    }
}
