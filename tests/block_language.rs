//! `reading.block_language.v1` for `document.prepare`, exercised only through the public
//! `execute` interface and the CLI binary.
use serde_json::{Value, json};
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};
use whisperbook_document::{execute, protocol::*};

const FEATURE: &str = "reading.block_language.v1";

/// Digest of the version-1 reading_book that the corpus below produced before this
/// feature existed (computed with the 1.0.0 code base; release 1.1.0 produces the same
/// bytes, which the prior-version test below holds it to). Without the feature the output
/// must stay byte-for-byte identical.
const V1_CORPUS_DIGEST_FR: &str =
    "147eb610ebd5a6db3f23cfe686f04eef10d7c69ed74e4f1e9067440be5233979";
const V1_CORPUS_DIGEST_EN: &str =
    "48383d4df02de58e311d422d8fd70a168544f37448016bbb62fb33c26c754036";
/// Detector identity: the crate version that these version-2 digests belong to. If you
/// change the detector (or anything else that changes version-2 bytes) the digests
/// change; results of the old detector must not be reused, so the crate version has to
/// change with them. Update all three together.
const PINNED_VERSION: &str = "1.6.0";
const V2_CORPUS_DIGEST_FR: &str =
    "fcb68c2910f192960be8fd58464d82ab280c8ad06ffc984e20d9b3e805494e9f";
const V2_CORPUS_DIGEST_EN: &str =
    "7697f6157a47c0ac40588c1910a8ffa16e281032aa7622e33265e1c069b1bdd3";

struct Case {
    text: &'static str,
    /// Language of the whole block when it is not the book language.
    block: Option<&'static str>,
    /// Exact substrings that must be tagged, in order, with their language.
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

/// French book: what must be tagged and what must not.
const FRENCH_BOOK: &[Case] = &[
    // Book language: never tagged, even when long and unambiguous.
    plain(
        "Le train entra en gare à l’heure, et les voyageurs descendirent sur le quai sans dire un mot.",
    ),
    // A block wholly in English.
    whole(
        "Is this the train to Calais, or have we been sent to the wrong platform again?",
        "en",
    ),
    // An English quoted passage inside a French paragraph.
    quoted(
        "Elle s’approcha de lui et murmura : « Good evening, Madam, I hope you had a pleasant journey from the coast », puis elle se tut.",
        &[(
            "« Good evening, Madam, I hope you had a pleasant journey from the coast »",
            "en",
        )],
    ),
    // Two quotes: only the English one is tagged, the French one is the block language.
    quoted(
        "Il répéta d’abord “I will never go back to that house after what they did to us”, puis ajouta “Nous partirons demain matin, avant que le jour ne se lève”, sans sourire.",
        &[(
            "“I will never go back to that house after what they did to us”",
            "en",
        )],
    ),
    // Hard negatives: short lines, names, numbers, headings, cognates, mixed punctuation.
    plain("Mr. Darcy!"),
    plain("Non."),
    plain("Table"),
    plain("Solution"),
    plain("Description"),
    plain("Chapter 12"),
    plain("Paris, 1998"),
    plain("The Mill on the Floss"),
    plain("Dr. Jekyll and Mr. Hyde"),
    plain("Table of contents"),
    plain("Napoleon Bonaparte Louis Bonaparte Joseph Bonaparte Lucien Bonaparte"),
    plain("Information, description, solution, table, version, position, condition, question."),
    plain("3,14159 × 2,71828 = 8,5397 ; 12/04/1998 ; 42 ; 1 000 000"),
    plain("Oui... non ? Peut-être !!"),
    plain("Elle a visité New York, Los Angeles et San Francisco avec John Smith."),
    // Mixed English and French in one sentence: no clear evidence, so untagged.
    plain("Il a dit hello to the nice old man at the door."),
    // A short quotation is not judged: too few words.
    plain("Elle dit : « Hello, Mr. Darcy! » et partit."),
    plain("Il murmura : « Good evening, Madam » avant de sortir."),
    // Other languages are never mistaken for English or French.
    plain("Buenos días, señor, ¿cómo está usted hoy por la mañana?"),
    plain("Der Mann und die Frau sind nicht hier, aber das Kind ist zu Hause."),
    // An unclosed quotation mark creates no range.
    plain("Il lut « Good evening, Madam, I hope you had a pleasant journey from the coast."),
];

/// English book: the mirror image.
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
    plain("Non."),
    plain("Table"),
    plain("Solution"),
    plain("Description"),
    plain("Chapitre 12"),
    plain("Paris, 1998"),
    plain("Madame Bovary"),
    plain("Le Monde"),
    plain("Oui, monsieur."),
    plain("Table des matières"),
    plain("Café de Flore, Paris"),
    plain("Pierre et Marie Curie"),
    plain("Gustave Flaubert Victor Hugo Alexandre Dumas Honoré de Balzac"),
    plain("3.14159 x 2.71828 = 8.5397; 04/12/1998; 42; 1,000,000"),
    plain("Well... no? Maybe!!"),
    plain("She visited Paris, Lyon and Marseille with Pierre Dubois."),
    plain("She said bonjour to the very nice old man at the door."),
    plain("She said, “Bonjour, madame,” and left."),
    plain("He murmured, “Merci beaucoup” before he left."),
    plain("Il gatto è sul tavolo e il cane dorme nella cucina di casa."),
    plain("El hombre de la casa está en el jardín con los niños y las flores."),
];

/// The released adapter version before block language; hosts pinned to it must keep
/// working. 1.0.0 is no longer accepted: release 1.1.0 stopped accepting it.
const PRIOR_VERSION: &str = "1.1.0";

struct Pipeline {
    dir: tempfile::TempDir,
    refs: Vec<ArtifactRef>,
    adapter_version: String,
}
impl Pipeline {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            refs: vec![],
            adapter_version: env!("CARGO_PKG_VERSION").into(),
        }
    }
    fn pinned_to(version: &str) -> Self {
        Self {
            adapter_version: version.into(),
            ..Self::new()
        }
    }
    fn invocation(&self, operation: &str, payload: Value, features: &[&str]) -> Invocation {
        Invocation {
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
        }
    }
    /// Run one operation; the last output ref on success, the typed error code otherwise.
    fn step(
        &mut self,
        operation: &str,
        payload: Value,
        features: &[&str],
    ) -> Result<ArtifactRef, String> {
        let events = execute(
            &self.invocation(operation, payload, features),
            self.dir.path(),
        );
        let last = events.last().unwrap();
        if last.event_type != "completed" {
            return Err(last.error.as_ref().unwrap().code.clone());
        }
        let refs: Vec<ArtifactRef> = events.iter().filter_map(|e| e.artifact.clone()).collect();
        self.refs.extend(refs.iter().cloned());
        Ok(refs.last().unwrap().clone())
    }
    fn raw_book(&mut self, text: &str, language: &str) -> ArtifactRef {
        let snapshot = self
            .step(
                "document.capture",
                json!({"content_utf8": text, "media_type": "text/plain",
                       "source_name": "block-language", "language": language}),
                &[],
            )
            .unwrap();
        self.step(
            "document.extract",
            json!({"source_snapshot": snapshot}),
            &[],
        )
        .unwrap()
    }
    fn prepare(&mut self, raw: &ArtifactRef, language: &str, features: &[&str]) -> Prepared {
        let reference = self
            .step(
                "document.prepare",
                json!({"raw_book": raw, "language": language}),
                features,
            )
            .unwrap();
        let bytes = std::fs::read(self.dir.path().join("objects").join(&reference.sha256)).unwrap();
        Prepared {
            value: serde_json::from_slice(&bytes).unwrap(),
            bytes,
            reference,
        }
    }
    fn book(&mut self, cases: &[Case], language: &str, features: &[&str]) -> Prepared {
        let text = cases
            .iter()
            .map(|c| c.text)
            .collect::<Vec<_>>()
            .join("\n\n");
        let raw = self.raw_book(&text, language);
        self.prepare(&raw, language, features)
    }
}
struct Prepared {
    reference: ArtifactRef,
    bytes: Vec<u8>,
    value: Value,
}

/// The contract's invariants for a version-2 reading_book, as the schema and
/// `tooling/validate.py` state them.
fn assert_valid_v2(book: &Value) {
    assert_eq!(book["schema_version"], 2);
    let book_language = book["language"].as_str().unwrap();
    for block in book["blocks"].as_array().unwrap() {
        let allowed = [
            "block_id",
            "text",
            "role",
            "source_ranges",
            "language",
            "language_ranges",
        ];
        for key in block.as_object().unwrap().keys() {
            assert!(allowed.contains(&key.as_str()), "unexpected key {key}");
        }
        let text = block["text"].as_str().unwrap();
        let block_language = match block.get("language") {
            Some(l) => {
                let l = l.as_str().unwrap();
                assert!(matches!(l, "en" | "fr"));
                assert_ne!(l, book_language, "redundant block language: {text}");
                l
            }
            None => book_language,
        };
        let Some(ranges) = block.get("language_ranges") else {
            continue;
        };
        let ranges = ranges.as_array().unwrap();
        assert!(!ranges.is_empty(), "empty language_ranges must be omitted");
        let mut previous_end = 0;
        for item in ranges {
            let start = item["range"]["start"].as_u64().unwrap() as usize;
            let end = item["range"]["end"].as_u64().unwrap() as usize;
            assert!(previous_end <= start && start < end && end <= text.len());
            assert!(
                text.get(start..end).is_some(),
                "range splits a UTF-8 character in {text}"
            );
            let language = item["language"].as_str().unwrap();
            assert!(matches!(language, "en" | "fr"));
            assert_ne!(language, block_language, "redundant range in {text}");
            previous_end = end;
        }
    }
    let assigned: Vec<&str> = book["chapters"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|c| c["block_ids"].as_array().unwrap())
        .map(|id| id.as_str().unwrap())
        .collect();
    let blocks: Vec<&str> = book["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["block_id"].as_str().unwrap())
        .collect();
    assert_eq!(assigned, blocks);
}

fn assert_cases(cases: &[Case], language: &str) {
    let mut pipeline = Pipeline::new();
    let book = pipeline.book(cases, language, &[FEATURE]);
    assert_valid_v2(&book.value);
    let blocks = book.value["blocks"].as_array().unwrap();
    assert_eq!(blocks.len(), cases.len(), "one block per paragraph");
    for (case, block) in cases.iter().zip(blocks) {
        let text = block["text"].as_str().unwrap();
        assert_eq!(text, case.text);
        assert_eq!(
            block.get("language").and_then(Value::as_str),
            case.block,
            "block language of {text:?}"
        );
        let tagged: Vec<(&str, &str)> = block
            .get("language_ranges")
            .map(|r| r.as_array().unwrap().as_slice())
            .unwrap_or_default()
            .iter()
            .map(|item| {
                let start = item["range"]["start"].as_u64().unwrap() as usize;
                let end = item["range"]["end"].as_u64().unwrap() as usize;
                (&text[start..end], item["language"].as_str().unwrap())
            })
            .collect();
        assert_eq!(tagged, case.ranges, "language ranges of {text:?}");
    }
}

#[test]
fn french_book_tags_english_blocks_and_english_quotations_only() {
    assert_cases(FRENCH_BOOK, "fr");
}

#[test]
fn english_book_tags_french_blocks_and_french_quotations_only() {
    assert_cases(ENGLISH_BOOK, "en");
}

#[test]
fn detector_table_has_at_least_twelve_hard_negatives_per_book() {
    for cases in [FRENCH_BOOK, ENGLISH_BOOK] {
        let negatives = cases
            .iter()
            .filter(|c| c.block.is_none() && c.ranges.is_empty())
            .count();
        assert!(negatives >= 12, "{negatives} hard negatives");
    }
}

#[test]
fn quoted_range_covers_multibyte_text_on_character_boundaries() {
    let mut pipeline = Pipeline::new();
    let cases = [quoted(
        "Élodie répondit : « I haven’t seen the old house on the corner since they closed it for good », très émue.",
        &[(
            "« I haven’t seen the old house on the corner since they closed it for good »",
            "en",
        )],
    )];
    let book = pipeline.book(&cases, "fr", &[FEATURE]);
    assert_valid_v2(&book.value);
    let range = &book.value["blocks"][0]["language_ranges"][0]["range"];
    assert_eq!(range["start"], "Élodie répondit : ".len());
}

#[test]
fn without_the_feature_output_is_version_one_and_unchanged() {
    for (cases, language, digest) in [
        (FRENCH_BOOK, "fr", V1_CORPUS_DIGEST_FR),
        (ENGLISH_BOOK, "en", V1_CORPUS_DIGEST_EN),
    ] {
        let mut pipeline = Pipeline::new();
        let book = pipeline.book(cases, language, &[]);
        assert_eq!(book.reference.schema_version, 1);
        assert_eq!(book.value["schema_version"], 1);
        for block in book.value["blocks"].as_array().unwrap() {
            assert!(block.get("language").is_none());
            assert!(block.get("language_ranges").is_none());
        }
        assert_eq!(book.reference.sha256, digest, "version-1 bytes changed");
    }
}

#[test]
fn feature_only_changes_the_output_by_the_language_fields() {
    let mut pipeline = Pipeline::new();
    let text = FRENCH_BOOK
        .iter()
        .map(|c| c.text)
        .collect::<Vec<_>>()
        .join("\n\n");
    let raw = pipeline.raw_book(&text, "fr");
    let v1 = pipeline.prepare(&raw, "fr", &[]);
    let v2 = pipeline.prepare(&raw, "fr", &[FEATURE]);
    let strip = |mut book: Value| {
        book["schema_version"] = json!(1);
        for block in book["blocks"].as_array_mut().unwrap() {
            let block = block.as_object_mut().unwrap();
            block.remove("language");
            block.remove("language_ranges");
        }
        book
    };
    assert_eq!(strip(v2.value), v1.value);
    assert_eq!(v2.reference.schema_version, 2);
}

#[test]
fn same_input_gives_identical_bytes() {
    let run = || {
        let mut pipeline = Pipeline::new();
        let book = pipeline.book(FRENCH_BOOK, "fr", &[FEATURE]);
        (book.bytes, book.reference)
    };
    let (first_bytes, first_ref) = run();
    let (second_bytes, second_ref) = run();
    assert_eq!(first_bytes, second_bytes);
    assert_eq!(first_ref, second_ref);
}

#[test]
fn detector_results_are_pinned_to_the_adapter_version() {
    let mut digests = vec![];
    for (cases, language) in [(FRENCH_BOOK, "fr"), (ENGLISH_BOOK, "en")] {
        let mut pipeline = Pipeline::new();
        digests.push(pipeline.book(cases, language, &[FEATURE]).reference.sha256);
    }
    assert_eq!(
        (PINNED_VERSION, digests[0].as_str(), digests[1].as_str()),
        (
            env!("CARGO_PKG_VERSION"),
            V2_CORPUS_DIGEST_FR,
            V2_CORPUS_DIGEST_EN
        ),
        "the version-2 output changed: bump the crate version (it is the detector's identity in \
         every derivation key) and update the pinned values together"
    );
}

#[test]
fn feature_is_valid_for_prepare_only() {
    let mut pipeline = Pipeline::new();
    let raw = pipeline.raw_book("Un texte simple.", "fr");
    for operation in ["document.capture", "document.extract", "document.reconcile"] {
        assert_eq!(
            pipeline.step(operation, json!({}), &[FEATURE]).unwrap_err(),
            "unsupported",
            "{operation}"
        );
    }
    assert_eq!(
        pipeline
            .step(
                "document.prepare",
                json!({"raw_book": raw, "language": "fr"}),
                &["reading.block_language.v2"]
            )
            .unwrap_err(),
        "unsupported"
    );
}

/// A correction anchored on `quote`, located in the plain-text source.
fn correction(pipeline: &Pipeline, text: &str, quote: &str, id: &str) -> Value {
    let snapshot = pipeline
        .refs
        .iter()
        .find(|r| r.schema_id == "whisperbook.source_snapshot")
        .unwrap();
    let start = text.find(quote).unwrap();
    json!({"correction_id": id, "logical_target_id": "host-id", "kind": "role",
           "value": "dialogue", "made_at": "2026-11-14T00:00:00Z",
           "anchor": {"source_snapshot": snapshot, "range": {"start": start, "end": start + quote.len()},
                      "quote": quote, "prefix": "", "suffix": ""}})
}
fn corrections_ref(pipeline: &mut Pipeline, list: Vec<Value>) -> ArtifactRef {
    let store = whisperbook_document::store::Store::new(pipeline.dir.path(), &pipeline.refs);
    let reference = store
        .write_json(
            "whisperbook.corrections",
            &json!({"schema_id": "whisperbook.corrections", "schema_version": 1, "corrections": list}),
        )
        .unwrap();
    pipeline.refs.push(reference.clone());
    reference
}
fn reconcile(
    pipeline: &mut Pipeline,
    reading: &ArtifactRef,
    corrections: &ArtifactRef,
    previous: Option<&ArtifactRef>,
) -> Result<Value, String> {
    let reference = pipeline.step(
        "document.reconcile",
        json!({"reading_book": reading, "corrections": corrections, "previous_reading_book": previous}),
        &[],
    )?;
    let bytes = std::fs::read(pipeline.dir.path().join("objects").join(&reference.sha256)).unwrap();
    Ok(serde_json::from_slice(&bytes).unwrap())
}

#[test]
fn reconcile_reads_version_two_and_places_exactly_as_for_version_one() {
    let mut pipeline = Pipeline::new();
    let text = FRENCH_BOOK
        .iter()
        .map(|c| c.text)
        .collect::<Vec<_>>()
        .join("\n\n");
    let raw = pipeline.raw_book(&text, "fr");
    let v1 = pipeline.prepare(&raw, "fr", &[]);
    let v2 = pipeline.prepare(&raw, "fr", &[FEATURE]);
    assert_eq!(v2.reference.schema_version, 2);
    let quotes = [
        // Inside an in-block language range.
        "Good evening, Madam, I hope you had a pleasant journey",
        // Straddling the boundary of a language range.
        "murmura : « Good evening",
        // Inside a block tagged as English.
        "have we been sent to the wrong platform",
        // Untagged text.
        "les voyageurs descendirent sur le quai",
    ];
    let list: Vec<Value> = quotes
        .iter()
        .enumerate()
        .map(|(i, q)| correction(&pipeline, &text, q, &format!("c{i}")))
        .collect();
    let corrections = corrections_ref(&mut pipeline, list);
    let mut expected = reconcile(&mut pipeline, &v1.reference, &corrections, None).unwrap();
    let placements = expected["placements"].as_array().unwrap();
    assert!(
        placements.iter().all(|p| p["status"] == "attached"),
        "{placements:?}"
    );
    let mut actual = reconcile(&mut pipeline, &v2.reference, &corrections, None).unwrap();
    let with_previous = reconcile(
        &mut pipeline,
        &v2.reference,
        &corrections,
        Some(&v2.reference),
    )
    .unwrap();
    let mixed_previous = reconcile(
        &mut pipeline,
        &v2.reference,
        &corrections,
        Some(&v1.reference),
    )
    .unwrap();
    assert_eq!(actual["reading_book"]["schema_version"], 2);
    assert_eq!(expected["reading_book"]["schema_version"], 1);
    // Only the reading_book reference differs.
    for value in [&mut expected, &mut actual] {
        value.as_object_mut().unwrap().remove("reading_book");
    }
    assert_eq!(actual, expected);
    for other in [with_previous, mixed_previous] {
        let mut other = other;
        other.as_object_mut().unwrap().remove("reading_book");
        assert_eq!(other, expected);
    }
}

#[test]
fn reconcile_rejects_malformed_language_tags_and_tags_in_version_one() {
    let mut pipeline = Pipeline::new();
    let text = FRENCH_BOOK
        .iter()
        .map(|c| c.text)
        .collect::<Vec<_>>()
        .join("\n\n");
    let raw = pipeline.raw_book(&text, "fr");
    let v2 = pipeline.prepare(&raw, "fr", &[FEATURE]);
    let list = vec![correction(
        &pipeline,
        &text,
        "les voyageurs descendirent",
        "c",
    )];
    let corrections = corrections_ref(&mut pipeline, list);
    let publish = |pipeline: &mut Pipeline, book: &Value, version: u32| {
        let store = whisperbook_document::store::Store::new(pipeline.dir.path(), &pipeline.refs);
        let reference = store
            .write_json_versioned("whisperbook.reading_book", version, book)
            .unwrap();
        pipeline.refs.push(reference.clone());
        reference
    };
    // Version 1 forbids language tags.
    let mut tagged_v1 = v2.value.clone();
    tagged_v1["schema_version"] = json!(1);
    let reference = publish(&mut pipeline, &tagged_v1, 1);
    assert_eq!(
        reconcile(&mut pipeline, &reference, &corrections, None).unwrap_err(),
        "invalid_input"
    );
    // A language range outside its block text is invalid.
    let mut broken = v2.value.clone();
    let block = broken["blocks"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|b| b.get("language_ranges").is_some())
        .unwrap();
    block["language_ranges"][0]["range"]["end"] = json!(100_000);
    let reference = publish(&mut pipeline, &broken, 2);
    assert_eq!(
        reconcile(&mut pipeline, &reference, &corrections, None).unwrap_err(),
        "invalid_input"
    );
}

#[test]
fn prior_adapter_version_keeps_working_and_matches_the_pinned_version_one_bytes() {
    for (cases, language, digest) in [
        (FRENCH_BOOK, "fr", V1_CORPUS_DIGEST_FR),
        (ENGLISH_BOOK, "en", V1_CORPUS_DIGEST_EN),
    ] {
        let mut pipeline = Pipeline::pinned_to(PRIOR_VERSION);
        let text = cases
            .iter()
            .map(|c| c.text)
            .collect::<Vec<_>>()
            .join("\n\n");
        let raw = pipeline.raw_book(&text, language);
        let book = pipeline.prepare(&raw, language, &[]);
        assert_eq!(book.reference.sha256, digest);
        assert_eq!(book.reference.schema_version, 1);
        let list = vec![correction(&pipeline, &text, &cases[0].text[..12], "c")];
        let corrections = corrections_ref(&mut pipeline, list);
        reconcile(&mut pipeline, &book.reference, &corrections, None).unwrap();
        // Provenance names the identity the request ran under.
        let invocation = pipeline.invocation(
            "document.prepare",
            json!({"raw_book": raw, "language": language}),
            &[],
        );
        let events = execute(&invocation, pipeline.dir.path());
        assert_eq!(
            events.last().unwrap().result.as_ref().unwrap()["implementation_provenance"]["adapter_version"],
            PRIOR_VERSION
        );
    }
}

#[test]
fn prior_adapter_version_cannot_produce_tagged_output() {
    let mut pipeline = Pipeline::pinned_to(PRIOR_VERSION);
    let raw = pipeline.raw_book("Un texte simple.", "fr");
    assert_eq!(
        pipeline
            .step(
                "document.prepare",
                json!({"raw_book": raw, "language": "fr"}),
                &[FEATURE]
            )
            .unwrap_err(),
        "unsupported"
    );
    // Neither an unknown version nor the retired 1.0.0 is accepted.
    for version in ["0.9.0", "1.0.0"] {
        let mut unknown = Pipeline::pinned_to(version);
        assert_eq!(
            unknown
                .step("document.capture", json!({}), &[])
                .unwrap_err(),
            "unsupported",
            "{version}"
        );
    }
}

#[test]
fn language_must_be_a_supported_book_language_with_the_feature_too() {
    let mut pipeline = Pipeline::new();
    let raw = pipeline.raw_book("Un texte simple.", "fr");
    assert_eq!(
        pipeline
            .step(
                "document.prepare",
                json!({"raw_book": raw, "language": "de"}),
                &[FEATURE]
            )
            .unwrap_err(),
        "unsupported"
    );
}

fn cli(args: &[&str], stdin: &[u8]) -> Vec<u8> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_whisperbook-document"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stdin).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    output.stdout
}

#[test]
fn describe_advertises_the_feature_and_exact_versions_for_prepare_only() {
    let described: Value = serde_json::from_slice(&cli(&["describe"], b"")).unwrap();
    assert_eq!(described["adapter_version"], env!("CARGO_PKG_VERSION"));
    for operation in described["operations"].as_array().unwrap() {
        let id = operation["operation_id"].as_str().unwrap();
        let features: Vec<&str> = operation["features"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f.as_str().unwrap())
            .collect();
        assert_eq!(
            features.contains(&FEATURE),
            id == "document.prepare",
            "{id}"
        );
        let outputs: Vec<(&str, Vec<u64>)> = operation["output_schema_versions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| {
                (
                    o["schema_id"].as_str().unwrap(),
                    o["versions"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|v| v.as_u64().unwrap())
                        .collect(),
                )
            })
            .collect();
        let reading_book = outputs
            .iter()
            .find(|(schema, _)| *schema == "whisperbook.reading_book");
        match id {
            "document.prepare" => assert_eq!(reading_book.unwrap().1, vec![1, 2]),
            _ => assert!(reading_book.is_none_or(|(_, v)| v == &vec![1])),
        }
        // Only reconcile reads a version-2 reading_book (it needs block text only).
        for input in operation["input_schema_versions"].as_array().unwrap() {
            let expected =
                if id == "document.reconcile" && input["schema_id"] == "whisperbook.reading_book" {
                    json!([1, 2])
                } else {
                    json!([1])
                };
            assert_eq!(input["versions"], expected, "{id}");
        }
    }
}

#[test]
fn cli_execute_matches_the_library_byte_for_byte() {
    let mut pipeline = Pipeline::new();
    let raw = pipeline.raw_book(
        &FRENCH_BOOK
            .iter()
            .map(|c| c.text)
            .collect::<Vec<_>>()
            .join("\n\n"),
        "fr",
    );
    let library = pipeline.prepare(&raw, "fr", &[FEATURE]);
    let invocation = pipeline.invocation(
        "document.prepare",
        json!({"raw_book": raw, "language": "fr"}),
        &[FEATURE],
    );
    // The CLI uses its own store, seeded with the same objects.
    let store = tempfile::tempdir().unwrap();
    copy_objects(
        &pipeline.dir.path().join("objects"),
        &store.path().join("objects"),
    );
    let output = cli(
        &["execute", "--store", store.path().to_str().unwrap()],
        &serde_json::to_vec(&invocation).unwrap(),
    );
    let events: Vec<Value> = String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(events.last().unwrap()["type"], "completed");
    let artifact = &events[0]["artifact"];
    assert_eq!(artifact["schema_version"], 2);
    assert_eq!(artifact["sha256"], library.reference.sha256);
}

fn copy_objects(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
    }
}

fn profile_of(entry: &Value) -> Profile {
    Profile {
        profile_id: entry["profile_id"].as_str().unwrap().into(),
        adapter_id: entry["adapter_id"].as_str().unwrap().into(),
        adapter_version: entry["adapter_version"].as_str().unwrap().into(),
        model_assets: vec![],
        settings: Default::default(),
    }
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect()
}

/// `describe` and `run` share one source: for every operation, both entries, and every
/// feature, a request is refused as unsupported exactly when the entry does not list it.
#[test]
fn describe_and_run_agree_on_features_for_every_operation_and_entry() {
    let described = whisperbook_document::describe();
    let dir = tempfile::tempdir().unwrap();
    let candidates = [
        "document.capture.artifact",
        "document.epub.spine",
        "document.pdf.text",
        "document.html.snapshot",
        "document.source_map",
        FEATURE,
        "grants.dereferenced.v1",
        "reading.block_language.v2",
        "future.semantic_transform",
    ];
    for operation in described["operations"].as_array().unwrap() {
        let id = operation["operation_id"].as_str().unwrap();
        let operation_features = strings(&operation["features"]);
        let entries = operation["profiles"].as_array().unwrap();
        assert_eq!(entries.len(), 6, "{id}");
        assert_eq!(
            entries[0]["adapter_version"],
            env!("CARGO_PKG_VERSION"),
            "{id}: current entry first"
        );
        assert_eq!(
            entries[1]["adapter_version"], "1.5.0",
            "{id}: then the earlier releases, newest first"
        );
        assert_eq!(entries[2]["adapter_version"], "1.4.0", "{id}");
        assert_eq!(entries[3]["adapter_version"], "1.3.0", "{id}");
        assert_eq!(entries[4]["adapter_version"], "1.2.0", "{id}");
        assert_eq!(entries[5]["adapter_version"], PRIOR_VERSION, "{id}");
        assert_eq!(
            strings(&entries[0]["features"]),
            operation_features,
            "{id}: current entry honours the operation features"
        );
        for entry in entries {
            let listed = strings(&entry["features"]);
            assert!(
                listed.iter().all(|f| operation_features.contains(f)),
                "{id}"
            );
            assert_eq!(strings(&entry["languages"]), ["en", "fr"], "{id}");
            let prior = entry["adapter_version"] == PRIOR_VERSION;
            for feature in candidates {
                if feature == FEATURE {
                    assert_eq!(
                        listed.iter().any(|f| f == feature),
                        id == "document.prepare" && !prior,
                        "{id} {entry}"
                    );
                }
                let invocation = Invocation {
                    execution_id: "e".into(),
                    attempt_id: "a".into(),
                    request: Request {
                        operation_id: id.into(),
                        operation_version: 1,
                        payload: json!({}),
                        input_artifacts: vec![],
                        required_features: vec![feature.into()],
                        execution_profile: profile_of(entry),
                    },
                };
                let events = execute(&invocation, dir.path());
                let code = &events.last().unwrap().error.as_ref().unwrap().code;
                // An honoured feature gets past negotiation and fails later on the empty
                // payload; an unlisted one is refused as unsupported.
                assert_eq!(
                    code == "unsupported",
                    !listed.iter().any(|f| f == feature),
                    "{id} {} {feature}: {code}",
                    entry["adapter_version"]
                );
            }
        }
    }
}

#[test]
fn artifact_version_the_reader_does_not_advertise_is_unsupported_before_bytes_are_read() {
    let absent = |schema: &str, version: u32| ArtifactRef {
        schema_id: format!("whisperbook.{schema}"),
        schema_version: version,
        sha256: "0".repeat(64),
        media_type: "application/json".into(),
        byte_length: 1,
    };
    for version in [PRIOR_VERSION, env!("CARGO_PKG_VERSION")] {
        let mut pipeline = Pipeline::pinned_to(version);
        let cases = [
            (
                "document.extract",
                json!({"source_snapshot": absent("source_snapshot", 2)}),
            ),
            (
                "document.prepare",
                json!({"raw_book": absent("raw_book", 2), "language": "fr"}),
            ),
            (
                "document.prepare",
                json!({"raw_book": absent("raw_book", 3), "language": "fr"}),
            ),
            (
                "document.reconcile",
                json!({"reading_book": absent("reading_book", 3), "corrections": absent("corrections", 1)}),
            ),
            (
                "document.reconcile",
                json!({"reading_book": absent("reading_book", 1), "corrections": absent("corrections", 2)}),
            ),
            (
                "document.reconcile",
                json!({"reading_book": absent("reading_book", 1), "corrections": absent("corrections", 1),
                       "previous_reading_book": absent("reading_book", 4)}),
            ),
        ];
        for (operation, payload) in cases {
            assert_eq!(
                pipeline.step(operation, payload.clone(), &[]).unwrap_err(),
                "unsupported",
                "{operation} {payload}"
            );
        }
    }
}

/// Project Gutenberg French dialogue: the dash is two ASCII hyphens. Rules (`---`, `----`)
/// and a single hyphen are not dialogue.
const ASCII_DASH_TEXT: &str = "Chapitre I\n\n--Bonjour, dit Dantès.\n\n\u{2013}Salut, répondit-il.\n\n---\n\n----\n\n-Un tiret simple.\n\nLe soir tombait sur Marseille.\n\n-- Eh bien, reprit-il.";
/// Digest of the version-1 reading_book of `ASCII_DASH_TEXT` under the prior adapter (1.0.0 code base), taken
/// before the ASCII-dash rule existed. It must never change.
const ASCII_DASH_V1_DIGEST_PRIOR: &str =
    "035d8f6c0db7f67c3ffe87e7b030867cf96131f588c4c61694b7a120c6ffea7c";

fn roles_and_texts(book: &Value) -> Vec<(String, String)> {
    book["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| {
            (
                b["role"].as_str().unwrap().to_string(),
                b["text"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

#[test]
fn ascii_dash_opens_dialogue_from_adapter_1_1_0_only_and_never_changes_text() {
    let expected_texts: Vec<&str> = ASCII_DASH_TEXT.split("\n\n").collect();
    let mut prior = Pipeline::pinned_to(PRIOR_VERSION);
    let raw = prior.raw_book(ASCII_DASH_TEXT, "fr");
    let old = prior.prepare(&raw, "fr", &[]);
    let mut current = Pipeline::new();
    let raw = current.raw_book(ASCII_DASH_TEXT, "fr");
    let new = current.prepare(&raw, "fr", &[]);
    let new_tagged = current.prepare(&raw, "fr", &[FEATURE]);

    let old_blocks = roles_and_texts(&old.value);
    let new_blocks = roles_and_texts(&new.value);
    // The text is identical under both versions and equals the source paragraphs.
    let texts =
        |blocks: &[(String, String)]| blocks.iter().map(|b| b.1.clone()).collect::<Vec<_>>();
    assert_eq!(texts(&old_blocks), expected_texts);
    assert_eq!(texts(&new_blocks), expected_texts);
    assert_eq!(texts(&roles_and_texts(&new_tagged.value)), expected_texts);
    // Prior version: the old roles, only the heading is special.
    let old_roles: Vec<&str> = old_blocks.iter().map(|b| b.0.as_str()).collect();
    assert_eq!(
        old_roles,
        [
            "heading",
            "narration",
            "narration",
            "narration",
            "narration",
            "narration",
            "narration",
            "narration"
        ]
    );
    // Current version: `--` and the en dash open dialogue; `---`, `----`, `-x` do not.
    let new_roles: Vec<&str> = new_blocks.iter().map(|b| b.0.as_str()).collect();
    assert_eq!(
        new_roles,
        [
            "heading",
            "dialogue",
            "dialogue",
            "narration",
            "narration",
            "narration",
            "narration",
            "dialogue"
        ]
    );
    // The roles of the tagged book are the same as the untagged one's.
    assert_eq!(roles_and_texts(&new_tagged.value), new_blocks);
    // The prior bytes are pinned, so the rule cannot leak into the prior version.
    assert_eq!(old.reference.sha256, ASCII_DASH_V1_DIGEST_PRIOR);
    assert_ne!(old.reference.sha256, new.reference.sha256);
}

/// Hard-wrapped Project Gutenberg prose: lines filled to about 72 columns, a blank line
/// between paragraphs. The wrap falls right after `Mrs.`, `Miss`, `Mr.` and `M.`.
const WRAPPED_EN: &str = "# CHAPTER I.\n\n\
The astonishment of the ladies was just what he wished--that of Mrs.\n\
Bennet perhaps surpassing the rest; though when the first tumult of joy\n\
was over, she began to declare that it was what she had expected all the\n\
while.\n\n\
They had walked a great way before anybody spoke, and the youngest Miss\n\
Bennet declared that she could go no further without some rest and tea.\n\n\
\u{201c}What a pity it is that you should say so,\u{201d} cried the lady to Mr.\n\
Bennet, \u{201c}when I have been at such pains to see all the girls well\n\
provided for in the neighbourhood.\u{201d}\n\n\
Nothing more was said of the matter until the letter arrived from Mr.\n\n\
Bennet looked up from his book and smiled at the whole company.";
const WRAPPED_FR: &str = "Chapitre I\n\n\
--Oui, il \u{e9}tait question de cela lors de notre d\u{e9}part de Paris, dit M.\n\
de Saint-M\u{e9}ran, et j'ai appris depuis que Mlle Mercedes avait quitt\u{e9}\n\
Marseille.\n\n\
Il faut que je vous le dise, reprit le vieillard en regardant autour, Mme\n\
Danglars avait \u{e9}t\u{e9} la premi\u{e8}re \u{e0} le savoir et \u{e0} s'en r\u{e9}jouir, comme elle\n\
l'avait toujours fait.";

fn blocks_of(book: &Value) -> Vec<(String, String)> {
    roles_and_texts(book)
}

/// Every block's text is its source lines joined by one space; the source map lists each
/// line at the right reading offset; ranges are exact slices of the source.
fn assert_blocks_are_exact_slices_of(source: &str, book: &Value) {
    let maps = book["source_map"].as_array().unwrap();
    for block in book["blocks"].as_array().unwrap() {
        let id = block["block_id"].as_str().unwrap();
        let text = block["text"].as_str().unwrap();
        let ranges = block["source_ranges"].as_array().unwrap();
        let lines: Vec<&str> = ranges
            .iter()
            .map(|r| {
                &source[r["start"].as_u64().unwrap() as usize..r["end"].as_u64().unwrap() as usize]
            })
            .collect();
        assert_eq!(text, lines.join(" "), "{id}");
        let segments: Vec<&Value> = maps.iter().filter(|m| m["block_id"] == id).collect();
        assert_eq!(segments.len(), lines.len(), "{id}");
        for (segment, line) in segments.iter().zip(&lines) {
            let reading = &segment["reading_range"];
            let (start, end) = (
                reading["start"].as_u64().unwrap() as usize,
                reading["end"].as_u64().unwrap() as usize,
            );
            assert_eq!(&text[start..end], *line, "{id}");
            let raw = &segment["raw_range"];
            assert_eq!(
                raw["end"].as_u64().unwrap() - raw["start"].as_u64().unwrap(),
                line.len() as u64,
                "{id}"
            );
        }
    }
}

#[test]
fn hard_wrapped_paragraph_is_one_block_from_adapter_1_1_0_even_after_a_title() {
    let mut current = Pipeline::new();
    let raw = current.raw_book(WRAPPED_EN, "en");
    for features in [&[][..], &[FEATURE][..]] {
        let book = current.prepare(&raw, "en", features).value;
        let blocks = blocks_of(&book);
        let roles: Vec<&str> = blocks.iter().map(|b| b.0.as_str()).collect();
        assert_eq!(
            roles,
            [
                "heading",
                "narration",
                "narration",
                "dialogue",
                "narration",
                "narration"
            ]
        );
        // One block per source paragraph; a title at the end of a line is not a boundary.
        assert_eq!(
            blocks[1].1,
            "The astonishment of the ladies was just what he wished--that of Mrs. Bennet \
             perhaps surpassing the rest; though when the first tumult of joy was over, she \
             began to declare that it was what she had expected all the while."
        );
        assert!(blocks[2].1.contains("youngest Miss Bennet declared"));
        // A dialogue paragraph stays dialogue on its capitalised continuation lines.
        assert!(
            blocks[3].1.starts_with("\u{201c}What a pity")
                && blocks[3].1.contains("to Mr. Bennet, ")
        );
        // A real paragraph break (blank line) after `Mr.` still splits.
        assert!(blocks[4].1.ends_with("from Mr."), "{:?}", blocks[4].1);
        assert!(blocks[5].1.starts_with("Bennet looked up"));
        assert_blocks_are_exact_slices_of(WRAPPED_EN, &book);
    }

    let mut current = Pipeline::new();
    let raw = current.raw_book(WRAPPED_FR, "fr");
    let book = current.prepare(&raw, "fr", &[FEATURE]).value;
    let blocks = blocks_of(&book);
    let roles: Vec<&str> = blocks.iter().map(|b| b.0.as_str()).collect();
    assert_eq!(roles, ["heading", "dialogue", "narration"]);
    assert!(blocks[1].1.contains("dit M. de Saint-M\u{e9}ran, et"));
    assert!(blocks[2].1.contains("autour, Mme Danglars"));
    assert_blocks_are_exact_slices_of(WRAPPED_FR, &book);
}

/// Digests of the prior output of the wrapped fixtures, taken with the 1.0.0 code base
/// before the wrap rule existed.
const WRAPPED_EN_V1_DIGEST_PRIOR: &str =
    "613fc23f39aa07e413b5d83a28d9e516f83d80cdcb01671e5141341f95bdd30c";
const WRAPPED_FR_V1_DIGEST_PRIOR: &str =
    "ef50c7e59018a97269a4d53d861578d81d3729be32b5df0bcdd99ae3059f7370";

#[test]
fn hard_wrapped_paragraph_stays_split_under_adapter_1_0_0() {
    let mut prior = Pipeline::pinned_to(PRIOR_VERSION);
    let raw = prior.raw_book(WRAPPED_EN, "en");
    let old = prior.prepare(&raw, "en", &[]);
    let texts: Vec<String> = blocks_of(&old.value).into_iter().map(|b| b.1).collect();
    assert!(texts.iter().any(|t| t.ends_with("of Mrs.")), "{texts:?}");
    assert!(
        texts.iter().any(|t| t.ends_with("youngest Miss")),
        "{texts:?}"
    );
    assert_eq!(old.reference.sha256, WRAPPED_EN_V1_DIGEST_PRIOR);
    let mut current = Pipeline::new();
    let raw = current.raw_book(WRAPPED_EN, "en");
    assert_ne!(
        current.prepare(&raw, "en", &[]).reference.sha256,
        old.reference.sha256
    );

    let mut prior = Pipeline::pinned_to(PRIOR_VERSION);
    let raw = prior.raw_book(WRAPPED_FR, "fr");
    let old = prior.prepare(&raw, "fr", &[]);
    assert_eq!(old.reference.sha256, WRAPPED_FR_V1_DIGEST_PRIOR);
}

/// Line breaks that are not wraps are left alone: verse, lists and lines that do not
/// reach the width of the rest of the text.
#[test]
fn lines_that_are_not_hard_wrapped_are_never_joined() {
    let wrapped = "The astonishment of the ladies was just what he wished--that of Mrs.\n\
Bennet perhaps surpassing the rest; though when the first tumult of joy\n\
was over, she began to declare that it was what she had expected all the\n\
while.\n\n";
    let verse = "Roses are red\nViolets are blue\nSugar is sweet\nAnd so are you\n\n";
    let contents = "I. The Beginning\nII. The Middle\nIII. The End\n\n";
    let letter = "My dear Sir,\nI write to say that I shall come.\nYours truly,\nJohn Smith\n\n";
    let text = format!("{}{verse}{contents}{letter}", wrapped.repeat(12));
    let mut current = Pipeline::new();
    let raw = current.raw_book(&text, "en");
    let book = current.prepare(&raw, "en", &[]).value;
    let texts: Vec<String> = blocks_of(&book).into_iter().map(|b| b.1).collect();
    for line in verse.lines().chain(contents.lines()).chain(letter.lines()) {
        if !line.is_empty() {
            assert!(
                texts.iter().any(|t| t == line || t.starts_with(line)),
                "{line}"
            );
        }
    }
    assert!(texts.contains(&"Roses are red".to_string()));
    assert!(texts.contains(&"II. The Middle".to_string()));
    assert!(texts.contains(&"John Smith".to_string()));
    // The wrapped paragraphs were still joined.
    assert!(texts.iter().any(|t| t.contains("of Mrs. Bennet perhaps")));

    // A text with one line per paragraph and no blank lines is not hard-wrapped at all:
    // the current version reads it exactly as the prior one does.
    let single = "Il entra.\n\"Bonjour\", dit-il.\nElle ne r\u{e9}pondit pas et regarda la fen\u{ea}tre un long moment.\nPuis il sortit.\nM.\nDupont arriva.\n";
    let text = single.repeat(4);
    let raw = current.raw_book(&text, "fr");
    let new = blocks_of(&current.prepare(&raw, "fr", &[]).value);
    let mut prior = Pipeline::pinned_to(PRIOR_VERSION);
    let raw = prior.raw_book(&text, "fr");
    let old = blocks_of(&prior.prepare(&raw, "fr", &[]).value);
    assert_eq!(new, old);
    assert!(old.iter().any(|b| b.1 == "M."));
}

/// A heading is never swallowed by the paragraph before it, blank line or not.
#[test]
fn a_heading_line_directly_after_a_wrapped_paragraph_stays_a_heading() {
    let paragraph = "The astonishment of the ladies was just what he wished--that of Mrs.\n\
Bennet perhaps surpassing the rest; though when the first tumult of joy\n\
was over, she began to declare that it was what she had expected all the\n\
while, and the whole family said so.\n\n";
    let filled = "The astonishment of the ladies was just what he wished--that of Mrs.\n\
Bennet perhaps surpassing the rest; though when the first tumult of joy\n";
    let text = format!(
        "{}{filled}Chapter II\n\nA new day began.",
        paragraph.repeat(4)
    );
    let mut current = Pipeline::new();
    let raw = current.raw_book(&text, "en");
    let book = current.prepare(&raw, "en", &[]).value;
    let blocks = blocks_of(&book);
    let roles: Vec<&str> = blocks.iter().map(|b| b.0.as_str()).collect();
    assert_eq!(
        roles,
        [
            "narration",
            "narration",
            "narration",
            "narration",
            "narration",
            "heading",
            "narration"
        ],
        "{blocks:?}"
    );
}
