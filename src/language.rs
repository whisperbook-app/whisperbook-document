//! Deterministic English/French discriminator for `reading.block_language.v1`.
//!
//! Interface: [`tag_block`] takes a block's text and the book language and returns a
//! [`Tagging`]: an optional whole-block language and optional quoted-passage ranges.
//! Everything else (lexicons, tokenizer, quote scanner, evidence rule) is private.
//!
//! Rule: a text is judged to be in the *other* language only when it has enough
//! words, enough function-word evidence for that language, and no evidence at all for
//! the book language or for any third language. Everything short of that is untagged,
//! because an untagged block is read in the book language, which is usually right,
//! while a wrong tag mispronounces the whole block.
//!
//! The decisions of this module are part of the identity of every reading_book
//! version 2 it helps produce. Any change to a constant, lexicon or rule below changes
//! results and therefore requires a new adapter version (`CARGO_PKG_VERSION`): the
//! adapter version is the only identity this processor controls in `execution_profile`
//! (profile settings must be empty), and hosts fold `execution_profile` into every
//! derivation key. Two tests pin the crate version to the detector: the unit test below
//! fingerprints its constants and word lists, and `tests/block_language.rs` pins the
//! output digest of a fixed corpus. Editing either without bumping the version fails.
use std::{collections::HashMap, ops::Range, sync::OnceLock};

/// Alphabetic words required before any judgement is made. Below this, names, numbers,
/// interjections and headings ("Mr. Darcy!", "Non.") cannot flip a language.
const MIN_WORDS: usize = 6;
/// Function-word (or accented-word) hits required for the candidate language.
const MIN_MARKERS: usize = 3;
/// Share of words, in percent, that must be hits for the candidate language.
const MIN_MARKER_PERCENT: usize = 25;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lang {
    En,
    Fr,
}
impl Lang {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Fr => "fr",
        }
    }
    pub(crate) fn parse(code: &str) -> Option<Self> {
        if code.eq_ignore_ascii_case("en") {
            Some(Lang::En)
        } else if code.eq_ignore_ascii_case("fr") {
            Some(Lang::Fr)
        } else {
            None
        }
    }
    fn other(self) -> Self {
        match self {
            Lang::En => Lang::Fr,
            Lang::Fr => Lang::En,
        }
    }
}

/// Language decision for one block. `block` is `Some` only when it differs from the
/// book language; every range differs from the block's effective language, is a
/// nonempty half-open byte range on character boundaries, and ranges ascend without
/// overlap or touching.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Tagging {
    pub block: Option<Lang>,
    pub ranges: Vec<(Range<usize>, Lang)>,
}

pub(crate) fn tag_block(text: &str, book: Lang) -> Tagging {
    let block = is_clearly(text, book.other()).then_some(book.other());
    let effective = block.unwrap_or(book);
    let mut ranges: Vec<(Range<usize>, Lang)> = Vec::new();
    for span in quoted_spans(text) {
        let inner = &text[span.clone()];
        if !is_clearly(inner, effective.other()) {
            continue;
        }
        match ranges.last_mut() {
            Some((last, _)) if last.end == span.start => last.end = span.end,
            _ => ranges.push((span, effective.other())),
        }
    }
    // Merging touching spans keeps one representation per assignment; both neighbours
    // have the same language because only the single other language can be assigned.
    Tagging { block, ranges }
}

/// True when `text` is clearly written in `candidate` rather than in the other
/// supported language or any third language.
fn is_clearly(text: &str, candidate: Lang) -> bool {
    let e = Evidence::of(text);
    let (hits, rivals) = match candidate {
        Lang::En => (e.en, e.fr),
        Lang::Fr => (e.fr, e.en),
    };
    e.words >= MIN_WORDS
        && hits >= MIN_MARKERS
        && hits * 100 >= e.words * MIN_MARKER_PERCENT
        // No tolerance for contrary evidence: a single marker of the other supported
        // language, or of any third language, leaves the text untagged. This also keeps
        // a French sentence around an English quotation from being relabelled English.
        && rivals == 0
        && e.third == 0
}

#[derive(Default)]
struct Evidence {
    words: usize,
    en: usize,
    fr: usize,
    third: usize,
}
impl Evidence {
    fn of(text: &str) -> Self {
        use unicode_normalization::UnicodeNormalization;
        let lexicon = lexicon();
        let mut e = Evidence::default();
        let normalised: String = text.nfc().collect();
        for word in raw_words(&normalised) {
            let lower = word.to_lowercase();
            let pieces: Vec<&str> = lower.split(is_apostrophe).collect();
            for (i, piece) in pieces.iter().enumerate() {
                let after_apostrophe = i > 0;
                let before_apostrophe = i + 1 < pieces.len();
                if after_apostrophe && EN_CLITIC_TAILS.contains(piece) {
                    // English clitic tail: not a word of its own; "'ll/'re/'ve" are evidence.
                    if EN_CLITIC_EVIDENCE.contains(piece) {
                        e.en += 1;
                    }
                    continue;
                }
                e.words += 1;
                if before_apostrophe
                    && pieces[i + 1] == "t"
                    && piece.len() >= 2
                    && piece.ends_with('n')
                {
                    e.en += 1; // don't, isn't, can't
                    continue;
                }
                if before_apostrophe && ELISIONS.contains(piece) {
                    e.fr += 1; // l'homme, c'est, qu'il
                    continue;
                }
                match lexicon.get(*piece) {
                    Some(Mark::En) => e.en += 1,
                    Some(Mark::Fr) => e.fr += 1,
                    Some(Mark::Third) => e.third += 1,
                    None if piece.chars().any(|c| THIRD_ACCENTS.contains(c)) => e.third += 1,
                    None if piece.chars().any(|c| FRENCH_ACCENTS.contains(c)) => e.fr += 1,
                    None => {}
                }
            }
        }
        e
    }
}

fn is_apostrophe(c: char) -> bool {
    matches!(c, '\'' | '’' | 'ʼ')
}

/// Maximal alphabetic runs; an apostrophe between letters stays inside the run.
fn raw_words(text: &str) -> impl Iterator<Item = &str> {
    let mut start: Option<usize> = None;
    let mut chars = text.char_indices().peekable();
    let mut words = Vec::new();
    while let Some((i, c)) = chars.next() {
        let inside = c.is_alphabetic()
            || (is_apostrophe(c)
                && start.is_some()
                && chars.peek().is_some_and(|(_, n)| n.is_alphabetic()));
        match (inside, start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                words.push(&text[s..i]);
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        words.push(&text[s..]);
    }
    words.into_iter()
}

/// Outermost quoted passages, delimiters included: `« … »`, `“ … ”`, `" … "`. While a
/// quote is open, only its own closer matters, so nesting and stray marks cannot create
/// overlapping spans. An unclosed quote yields nothing. Single quotes and dialogue dashes
/// are deliberately not recognised (apostrophes and typography make them unreliable).
fn quoted_spans(text: &str) -> Vec<Range<usize>> {
    let mut spans = Vec::new();
    let mut open: Option<(usize, char)> = None;
    for (i, c) in text.char_indices() {
        match open {
            None => {
                if QUOTE_PAIRS.iter().any(|(opener, _)| *opener == c) {
                    open = Some((i, c));
                }
            }
            Some((start, opener)) => {
                let closer = QUOTE_PAIRS
                    .iter()
                    .find(|(o, _)| *o == opener)
                    .map_or(opener, |(_, closer)| *closer);
                if c == closer {
                    spans.push(start..i + c.len_utf8());
                    open = None;
                }
            }
        }
    }
    spans
}

/// Opening and closing quotation marks recognised for in-block ranges.
const QUOTE_PAIRS: &[(char, char)] = &[('«', '»'), ('“', '”'), ('"', '"')];
/// English contraction tails that are not words of their own: it's, don't, I'm, I'd.
const EN_CLITIC_TAILS: &[&str] = &["s", "t", "ll", "re", "ve", "d", "m"];
/// The tails among them that are evidence for English: you'll, they're, we've.
const EN_CLITIC_EVIDENCE: &[&str] = &["ll", "re", "ve"];

#[derive(Clone, Copy)]
enum Mark {
    En,
    Fr,
    Third,
}

/// Function words that are not ordinary words of the other language. Ambiguous forms
/// are left out on purpose: a, an, as, me, on, or, no, but, one, son, ma, plus, par, ai, y.
const EN_WORDS: &[&str] = &[
    "the", "and", "of", "to", "is", "are", "was", "were", "be", "been", "am", "you", "your", "he",
    "she", "it", "its", "we", "they", "i", "my", "his", "her", "him", "them", "their", "our", "us",
    "this", "that", "these", "those", "with", "for", "from", "have", "has", "had", "not", "will",
    "would", "could", "should", "can", "what", "which", "who", "when", "where", "how", "there",
    "here", "then", "than", "if", "so", "at", "by", "in", "do", "does", "did", "all", "into",
    "about", "just", "now", "out", "up", "very", "because", "never",
];
const FR_WORDS: &[&str] = &[
    "le", "la", "les", "un", "une", "des", "du", "de", "et", "est", "en", "que", "qui", "quoi",
    "pas", "ne", "je", "tu", "il", "elle", "nous", "vous", "ils", "elles", "dans", "pour", "sur",
    "avec", "mais", "où", "ou", "ce", "cet", "cette", "ces", "au", "aux", "sa", "ses", "mon",
    "mes", "ton", "ta", "tes", "notre", "votre", "leur", "leurs", "se", "très", "comme", "était",
    "sont", "été", "être", "oui", "là", "bien", "tout", "tous", "rien", "sans", "sous", "chez",
    "aussi", "alors", "puis", "dit", "suis", "peut", "à", "ça", "jamais", "toujours", "encore",
];
/// Common Spanish, Italian, German and Portuguese words: their presence blocks a tag,
/// so that such a passage is never mistaken for French (shared "de", "la", "en").
const THIRD_WORDS: &[&str] = &[
    "el", "los", "las", "del", "una", "por", "está", "qué", "che", "di", "della", "sono", "è",
    "gli", "nel", "und", "der", "das", "ist", "nicht", "ich", "ein", "eine", "mit", "auf", "não",
    "você", "uma",
];
/// Heads of French elisions: l'homme, d'un, j'ai, n'est, s'il, c'est, m'a, t'as, qu'il...
const ELISIONS: &[&str] = &[
    "l", "d", "j", "n", "s", "c", "m", "t", "qu", "jusqu", "lorsqu", "puisqu", "quoiqu",
];
/// Letters used by French and not by English; an unlisted word that has one is French
/// evidence (répondit, étonnante).
const FRENCH_ACCENTS: &str = "àâçéèêëîïôùûœÿ";
/// Letters used by other languages but not by French.
const THIRD_ACCENTS: &str = "áíóúñãõäöüåøß";

fn lexicon() -> &'static HashMap<&'static str, Mark> {
    static LEXICON: OnceLock<HashMap<&'static str, Mark>> = OnceLock::new();
    LEXICON.get_or_init(|| {
        let mut map = HashMap::new();
        for (words, mark) in [
            (EN_WORDS, Mark::En),
            (FR_WORDS, Mark::Fr),
            (THIRD_WORDS, Mark::Third),
        ] {
            for word in words {
                let previous = map.insert(*word, mark);
                debug_assert!(previous.is_none(), "lexicon word listed twice: {word}");
            }
        }
        map
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    /// Crate version that the fingerprint below belongs to.
    const FINGERPRINT_VERSION: &str = "1.6.0";
    const FINGERPRINT: &str = "8eead0dfbc6e4f306f95122e2cd4d29df341350b6eac67b7fb692ec6f63c48b6";

    /// Everything the detector decides with, except its control flow (that is covered by
    /// the output digests in `tests/block_language.rs`). Changing any of it changes
    /// results, so the adapter version must change with it.
    #[test]
    fn detector_data_is_pinned_to_the_adapter_version() {
        let description = format!(
            "{MIN_WORDS}|{MIN_MARKERS}|{MIN_MARKER_PERCENT}|{EN_WORDS:?}|{FR_WORDS:?}|{THIRD_WORDS:?}|\
             {ELISIONS:?}|{FRENCH_ACCENTS}|{THIRD_ACCENTS}|{QUOTE_PAIRS:?}|{EN_CLITIC_TAILS:?}|\
             {EN_CLITIC_EVIDENCE:?}"
        );
        let fingerprint = format!("{:x}", Sha256::digest(description.as_bytes()));
        assert_eq!(
            (FINGERPRINT_VERSION, fingerprint.as_str()),
            (env!("CARGO_PKG_VERSION"), FINGERPRINT),
            "detector data changed: bump the crate version (it is the detector's identity in \
             every derivation key) and update the pinned values together"
        );
    }
}
