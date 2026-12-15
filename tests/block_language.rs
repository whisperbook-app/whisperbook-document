//! Unconditional block-language and quoted-passage detection in Contracts v2.0.
use serde_json::{Map, Value, json};
use whisperbook_document::{ADAPTER_ID, ADAPTER_VERSION, execute};
use whisperbook_wire::{
    ArtifactRef, Event, ExecutionProfile, Invocation, OPERATION_VERSION, Request,
};

struct Case {
    text: &'static str,
    block: Option<&'static str>,
    ranges: &'static [(&'static str, &'static str)],
}

const fn plain(text: &'static str) -> Case {
    Case {
        text,
        block: None,
        ranges: &[],
    }
}
const fn whole(text: &'static str, language: &'static str) -> Case {
    Case {
        text,
        block: Some(language),
        ranges: &[],
    }
}
const fn quoted(text: &'static str, ranges: &'static [(&'static str, &'static str)]) -> Case {
    Case {
        text,
        block: None,
        ranges,
    }
}

const FRENCH_BOOK: &[Case] = &[
    plain(
        "Le train entra en gare à l’heure, et les voyageurs descendirent sur le quai sans dire un mot.",
    ),
    whole(
        "Is this the train to Calais, or have we been sent to the wrong platform again?",
        "en",
    ),
    quoted(
        "Elle s’approcha de lui et murmura : « Good evening, Madam, I hope you had a pleasant journey from the coast », puis elle se tut.",
        &[(
            "« Good evening, Madam, I hope you had a pleasant journey from the coast »",
            "en",
        )],
    ),
    quoted(
        "Il répéta d’abord “I will never go back to that house after what they did to us”, puis ajouta “Nous partirons demain matin, avant que le jour ne se lève”, sans sourire.",
        &[(
            "“I will never go back to that house after what they did to us”",
            "en",
        )],
    ),
    plain("Mr. Darcy!"),
    plain("Non."),
    plain("Table"),
    plain("Paris, 1998"),
    plain("Elle a visité New York, Los Angeles et San Francisco avec John Smith."),
    plain("Il a dit hello to the nice old man at the door."),
    plain("Buenos días, señor, ¿cómo está usted hoy por la mañana?"),
    plain("Der Mann und die Frau sind nicht hier, aber das Kind ist zu Hause."),
    plain("Il lut « Good evening, Madam, I hope you had a pleasant journey from the coast."),
];

const ENGLISH_BOOK: &[Case] = &[
    plain(
        "The train came into the station on time, and the passengers stepped down onto the platform without a word.",
    ),
    whole(
        "Je ne sais pas ce que vous voulez dire, monsieur, mais je vous prie de partir.",
        "fr",
    ),
    quoted(
        "She turned to him and whispered, “Je ne sais pas ce que vous voulez dire, monsieur, mais je vous prie de partir,” and then fell silent.",
        &[(
            "“Je ne sais pas ce que vous voulez dire, monsieur, mais je vous prie de partir,”",
            "fr",
        )],
    ),
    quoted(
        "He said \"Nous partirons demain matin, avant que le jour ne se lève\" and later \"We will leave tomorrow morning, before the sun comes up\" to them.",
        &[(
            "\"Nous partirons demain matin, avant que le jour ne se lève\"",
            "fr",
        )],
    ),
    plain("Mr. Darcy!"),
    plain("Madame Bovary"),
    plain("Café de Flore, Paris"),
    plain("She said bonjour to the very nice old man at the door."),
    plain("Il gatto è sul tavolo e il cane dorme nella cucina di casa."),
    plain("El hombre de la casa está en el jardín con los niños y las flores."),
];

fn run_prepare(cases: &[Case], language: &str) -> (String, Value) {
    let dir = tempfile::tempdir().unwrap();
    let mut refs: Vec<ArtifactRef> = Vec::new();
    let step = |refs: &mut Vec<ArtifactRef>, op: &str, payload: Value| -> ArtifactRef {
        let inv = Invocation {
            execution_id: "lang".into(),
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

    let body = cases
        .iter()
        .map(|c| c.text)
        .collect::<Vec<_>>()
        .join("\n\n");
    let snap = step(
        &mut refs,
        "document.capture",
        json!({
            "content_utf8": body,
            "media_type": "text/plain",
            "source_name": "corpus",
            "language": language
        }),
    );
    let raw = step(
        &mut refs,
        "document.extract",
        json!({"source_snapshot": snap}),
    );
    let reading = step(
        &mut refs,
        "document.prepare",
        json!({"raw_book": raw, "language": language}),
    );
    let bytes = std::fs::read(dir.path().join("objects").join(&reading.sha256)).unwrap();
    (reading.sha256, serde_json::from_slice(&bytes).unwrap())
}

fn verify_corpus(cases: &[Case], language: &str) {
    let (sha1, book) = run_prepare(cases, language);
    let (sha2, _) = run_prepare(cases, language);
    assert_eq!(sha1, sha2, "block language output must be deterministic");
    assert_eq!(book["schema_version"], 2);
    let blocks = book["blocks"].as_array().unwrap();
    assert_eq!(blocks.len(), cases.len());
    for (block, case) in blocks.iter().zip(cases) {
        let text = block["text"].as_str().unwrap();
        assert_eq!(text, case.text);
        assert_eq!(block["language"].as_str(), case.block, "text={text}");
        let actual_ranges: Vec<(&str, &str)> = block
            .get("language_ranges")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|r| {
                        let s = r["range"]["start"].as_u64().unwrap() as usize;
                        let e = r["range"]["end"].as_u64().unwrap() as usize;
                        (&text[s..e], r["language"].as_str().unwrap())
                    })
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(actual_ranges, case.ranges, "text={text}");
    }
}

#[test]
fn french_and_english_block_and_quoted_language_detection_in_v2() {
    verify_corpus(FRENCH_BOOK, "fr");
    verify_corpus(ENGLISH_BOOK, "en");
}
