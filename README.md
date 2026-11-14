# whisperbook-document

Independent Rust document processor, version 1.1.0 (MIT). No sibling runtime,
SDK, database or path dependency. This repository owns its DTOs and storage code.

## Run

```sh
cargo build --locked --release
cargo run -- describe
cargo run -- execute --store /tmp/document-store < invocation.json
```

`execute` consumes one v1 Invocation and emits NDJSON artifact and terminal events.
Diagnostics go to stderr. Store paths are host-local CLI arguments, never portable
payload fields. `src/protocol.rs` contains the library DTOs. `execute`,
`execute_json`, and `execute_with_context` provide the same processor behavior.
`ExecutionContext` offers a host input limit and cooperative cancellation at
operation boundaries; an in-progress third-party parser is not preempted.

The library also builds `staticlib` and `cdylib`. The stable initial C surface is
in `include/whisperbook_document.h`: `wb_document_call(store_path, invocation_json)`
returns an allocated UTF-8 JSONL string, released by `wb_document_free`.

## Implemented operations

- `document.capture`: exact inline UTF-8 or explicitly granted `content_artifact`
  bytes; payload also requires `media_type`, `source_name`, `language` (`en`/`fr`).
  The host can import a local file as a `whisperbook.source_bytes` artifact, then
  grant its full reference. No URL fetching or ambient file-path input exists.
- `document.extract`: plain UTF-8, offline HTML/XHTML snapshots, EPUB ZIP container
  and package spine in declared reading order, and real PDF text extraction via
  `pdf-extract`. Exact original bytes remain in `source_snapshot`. A separately
  hashed `source_text` stores normalized UTF-8 extraction coordinates. EPUB source
  units retain archive member paths; PDF units retain page numbers. Non-plain
  extraction reports partial coverage because images, visual layout and HTML
  boilerplate are not represented in the text.
- `document.prepare`: retains all raw data and assigns every retained block,
  including furniture, exactly once in ordered chapter membership so hosts can
  address inclusion corrections. Leading furniture belongs to the first content
  chapter; furniture alone has one `Document` chapter. Narration inclusion remains
  a host decision. Preparation preserves explicit HTML headings and notes, proposes plain-text
  dialogue/heading roles, splits a flat chapter list at retained headings, joins
  wrapped lines and
  cross-page continuations, removes explicit soft hyphens, and removes hard line
  hyphens only for a small conservative EN/FR lexicon. Lexical `dit-il`,
  `bien-être`, `well-being` survive. Every copied span maps reading UTF-8 bytes to
  exact raw block UTF-8 bytes; inserted spaces and removed hyphens are represented
  by gaps in the map. Roles and excluded text remain reversible through `raw_book`.
  With the required feature `reading.block_language.v1` it emits `reading_book`
  version 2 instead (without the feature, output is byte-identical to 1.0.0). A block
  may carry `language`, and a quoted passage (`« … »`, `“ … ”`, `" … "`) inside a block
  may carry `language_ranges`; both are omitted when they equal the enclosing/book
  language. Document owns detection, scoped to `en`/`fr`, dependency-free and
  deterministic (`src/language.rs`): text is tagged only with at least six words,
  at least three function-word hits making up a quarter of the words, and no evidence
  at all for the book language or a third language; everything else stays untagged.
  Any change to that detector changes results, so it changes the adapter version, which
  is part of `execution_profile` and therefore of every derivation key; tests pin this.
  `document.reconcile` reads reading_book versions 1 and 2 (block text only; language
  tags do not affect placement). Requests pinned to adapter_version 1.0.0 still work and
  produce identical version-1 output; under that profile the feature is `unsupported`.
- `document.reconcile`: validates source anchors and context, maps stable source
  ranges through split/merged reading blocks, and returns multiple placement
  segments when needed. With explicitly granted `previous_reading_book`, changed
  source quotes can reanchor by normalised comparison (NFC, collapsed whitespace
  including non-breaking spaces, folded typographic quotes, line-end hyphen
  splits); repeated matches remain ambiguous. A quote or context that does not
  match its own in-bounds range yields a per-correction `unplaced` placement;
  out-of-bounds or non-boundary ranges and an empty quote remain `invalid_input`.
  Known limits: Hangul jamo that compose across cluster boundaries are not
  normalised, and a hyphen split present only in the new reading text is not
  rejoined. Corrections are placement proposals and are never applied to text or host logical IDs.

## Integrity and bounds

Artifacts live at `STORE/objects/SHA256`. JSON uses RFC 8785 JCS; bytes use SHA-256.
Reads require complete explicit grants, recursively check JSON dependency grants,
lengths, hashes and canonical envelopes; owning operations validate UTF-8 ranges
and mapped content. Writes fsync a temporary file, atomically commit a complete
object into place (Linux/Android renameat2 NOREPLACE; macOS hard link), and never replace an existing digest. Interrupted temporary
files are ignored on restart. Symlink object files/directories are rejected.

Limits: 32 MiB input/output artifacts, 128 MiB cumulative artifact-read budget,
4096 artifact reads, 4096 ZIP entries, 8 MiB per ZIP member, 32 MiB total ZIP
expanded size, compression-ratio checks, 2000 PDF pages, 100000 text blocks, and
bounded JSON/XML traversal. ZIP members are read in memory; nothing is extracted
onto the filesystem.

PDF parsing uses a third-party in-process decoder: input, page count and resulting
text are bounded, but decompression memory and CPU inside that decoder are not
hard-isolated. Hosts processing hostile PDFs should run the CLI under OS resource
limits. Scanned/image-only, encrypted and unsupported PDFs return typed errors;
OCR and exact visual reading order are not implemented. EPUB path traversal,
external spine resources, non-XHTML spine members and DTDs are rejected.
Package-relative parent paths and percent-encoded UTF-8 URI references resolve
inside the archive. Duplicate manifest/spine IDs and incomplete XML are rejected.
HTML extraction prefers article/main content, excludes scripts/styles/hidden text,
and retains selected content with exact extracted-text role spans. Explicit
front matter/TOC/page markers, table rows, navigation and running furniture are
retained as reversible `furniture`; explicit footnotes are `note`. Tables have no
reconstructed cell-layout semantics, and chapters are flat (h1–h6 in reading order),
not an inferred hierarchy. Generic visual front matter and PDF table/note roles
are not inferred. HTML extraction is a heuristic snapshot extractor. Role and
hard-hyphen heuristics are deliberately
limited; they are not linguistic or layout proof.

## Verification

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --locked
cargo build --locked --release
```

Tests cover authored EN/FR Unicode, exact source fidelity, map ranges, cross-page
and lexical hyphens, reversible page furniture, EPUB spine ordering and malformed
archives, actual PDF text, EN/FR binary EPUB/PDF full Invocation pipelines, inline
word and punctuation
fidelity, hidden text, semantic roles, safe archive URI resolution, malformed XML,
inline soft-hyphen maps, reanchoring uncertainty and split placement, explicit
transitive access, tamper detection, restart behavior, protocol events and host
cancellation/resource controls. No narration model, OCR or visual-layout quality
claim is made.

Authored binary fixtures live in `tests/fixtures/`; regenerate with
`python3 tests/fixtures/generate.py`. They contain no downloaded/private book text.
All five PDF fixture pages have been rendered and visually checked. The
image-only fixture returns a typed `unsupported` result explaining that OCR is
not implemented, while its captured source bytes remain available.
