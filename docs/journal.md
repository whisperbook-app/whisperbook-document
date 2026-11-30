# Journal

Dated notes and superseded documentation for this repository.

## 2026-11-30: 1.6.0, PDF paragraphs follow the page layout

The owner heard the narration stop at a period in the middle of a paragraph, and once in the
middle of a sentence ("...hold me up, though⏎I didn't know..."), on the Amber omnibus PDF.
A typeset PDF has no blank line between paragraphs; up to 1.5.0 a printed line joined the
paragraph above only when that line had no closing punctuation and this one began in
lowercase. Every printed line that ended a sentence, and every one followed by a capital
(a name, "I"), cut its paragraph, and each cut became its own take.

From adapter 1.6.0, extraction keeps pdf-extract's own plain-text output (the text bytes are
unchanged) and records where each printed line starts and ends. A page's text margins are
the smallest start and largest end two of its lines share; the margin most pages on the
same side of the spread show is used instead when one of the page's lines stands there (a
page of indented one-line replies would otherwise take its indent for its margin). The raw
book carries one character per block, `line_layout`: 1 when the line starts within half an
em of the left margin, plus 2 when it ends within one em of the right one, `-` when the
page's margins are unknown. Preparation joins a line that starts at the left margin to a
line above it that reaches the right margin, across a page break too, and the line takes
the paragraph's role. A line opening a quotation or a heading stays apart; so does a line
opening with a dash after a finished sentence (dialogue), while a dash after an unfinished
one continues it.

On the Amber omnibus (2,381 pages): a line under a full line that starts in lowercase (a
certain wrap) is flagged a wrap 99.9% of the time; a line opening a quotation 1.8%. 1.6.0
rejoins 4,560 cuts: 2,172 after a line that ended a sentence, 1,992 mid-sentence before a
capital, 86 before a dash, the rest across page breaks; 39,552 reading blocks become 34,992
and the 201 chapters stay. Requests pinned to 1.5.0 or earlier keep their output byte for
byte; the 1.5.0 pin reproduces the 39,561 blocks the app had prepared from that PDF. Known
limits: a wrapped line that opens a quotation stays apart (314 on that omnibus); a section
set without paragraph indents joins two paragraphs when the first one's last line happens
to fill the measure; a ragged-right PDF has few lines that reach its right margin, so it
keeps 1.5.0's cuts.

## 2026-11-27: former README

### whisperbook-document

Independent Rust document processor, version 1.5.0 (MIT). No sibling runtime,
SDK, database or path dependency. This repository owns its DTOs and storage code.

#### Run

```sh
cargo build --locked --release
cargo run -- describe
cargo run -- execute --store /tmp/document-store < invocation.json
```

`execute` consumes one v1 Invocation and emits NDJSON artifact and terminal events.
Diagnostics go to stderr. Store paths are host-local CLI arguments, never portable
payload fields. `src/protocol.rs` contains the library DTOs. `execute`,
`execute_json`, and `execute_with_context` provide the same processor behavior.
`ExecutionContext` offers a host input limit and cooperative cancellation during
PDF text writes, between PDF pages and at preparation block boundaries. An
in-progress third-party parse/decompression is not preempted.

The library also builds `staticlib` and `cdylib`. The stable initial C surface is
in `include/whisperbook_document.h`: `wb_document_call(store_path, invocation_json)`
returns an allocated UTF-8 JSONL string, released by `wb_document_free`.
The additive `wb_document_call_with_events` accepts optional synchronous progress
and cancellation callbacks plus host user data. Progress callbacks receive borrowed
UTF-8 bytes with explicit length, no newline or NUL guarantee, valid only during
the callback; only progress is streamed. Callbacks run serially on the calling
thread, must not throw/unwind, and are never retained. A nonzero cancellation
callback result requests cooperative cancellation. Returned JSONL includes the
identical progress events followed by ordinary artifact/terminal events in one
contiguous execution/attempt sequence. Progress uses normative top-level `done`,
`total` and `message`; PDF progress starts at zero and counts every page, including
empty pages. Extraction reaching 100% does not mean preparation or import is ready.
The original C entry point and free function are unchanged. Execution profiles
pin implementation version `1.5.0`, or `1.4.0`, `1.3.0`, `1.2.0` or `1.1.0` for the unchanged
output of those releases; `1.0.0` is not accepted. The v1 wire and artifact schemas are unchanged.

#### Implemented operations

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
  version 2 instead (without the feature the output stays version 1). A block
  may carry `language`, and a quoted passage (`« … »`, `“ … ”`, `" … "`) inside a block
  may carry `language_ranges`; both are omitted when they equal the enclosing/book
  language. Document owns detection, scoped to `en`/`fr`, dependency-free and
  deterministic (`src/language.rs`): text is tagged only with at least six words,
  at least three function-word hits making up a quarter of the words, and no evidence
  at all for the book language or a third language; everything else stays untagged.
  Any change to that detector changes results, so it changes the adapter version, which
  is part of `execution_profile` and therefore of every derivation key; tests pin this.
  `document.reconcile` reads reading_book versions 1 and 2 (block text only; language
  tags do not affect placement). Requests pinned to adapter_version 1.1.0 still work and
  produce identical version-1 output; under that profile the feature is `unsupported`.
  Two preparation rules apply from adapter 1.2.0: a paragraph opening with an ASCII
  `--` or an en dash is dialogue, and a line break inside a hard-wrapped plain-text
  paragraph is not a block boundary.
  One rule applies from adapter 1.3.0, to plain text only: a title standing on a line of
  its own above the first heading is front matter. It becomes a `furniture` block (as an
  EPUB title page does), keeps its text and its place, and joins the first chapter instead
  of forming a chapter named "Document". Its text is also the reading book's optional
  top-level `title` (contract `reading_book.title`, both artifact versions); a book
  without such a line has no `title` member. The line must be the first block that is not
  furniture, one unbroken line of narration of at most 100 characters, not closed by
  `. ! ? : ; ,` or an ellipsis, and directly followed by a heading; anything else stays
  content. Requests pinned to 1.2.0 or 1.1.0 keep the earlier chapters byte for byte.
  Known limits: a title of several lines (title, then author) still forms a "Document"
  chapter and gives no title; only this plain-text line gives a title, the titles in EPUB
  and PDF metadata are not read yet; a chapter's name on the line below "Chapter 1" is narration, not part of the title.
  One rule applies from adapter 1.4.0, to paginated sources (PDF, text with form feeds):
  a heading line ("Chapter …", "Chapitre …", "# …") that comes back at page edges is a
  running header, and so `furniture`, only when two of its page-edge occurrences are at
  most two pages apart. An omnibus restarts its numbering in each of its books, so
  "Chapter 1" opens a page once per book; until 1.4.0 every such heading was furniture.
  On a ten-book omnibus PDF of 2,390 pages, 1.3.0 found 36 chapters, the first holding
  79% of the text; 1.4.0 finds 201, the largest holding 3.5%. Requests pinned to 1.3.0
  or earlier keep their output byte for byte. Known limit: a heading joined on one line
  with the book's title ("<title> Chapter 14") stays narration.
  One rule applies from adapter 1.5.0, to paginated sources: the nearby-pages test of
  1.4.0 applies to every line, not only to headings, and the pages must share the edge. A
  line that comes back at page edges is a running header or footer, and so `furniture`,
  only when it stands at the top of two pages, or at the bottom of two pages, at most two
  pages apart. One-word replies and short lines of narration come back at page edges too,
  on pages far apart; until 1.5.0 they were furniture and left out of the reading. On the
  same omnibus, 1.4.0 made 674 such lines furniture (one-word replies, short narration,
  the edge lines of a passage the PDF prints twice); 1.5.0 reads all 674, and 430 of them
  rejoin their paragraph across the page break. Its 9 bare page numbers stay furniture and
  it keeps its 201 chapters. Requests pinned to 1.4.0 or earlier keep their output byte for
  byte. Known limits: a short line that lands at the same edge of two pages at most two
  pages apart is still taken for a running header; a page number or footer that is not
  the page's first or last line (a footer above the page number) is not furniture, as before.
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

#### Integrity and bounds

Artifacts live at `STORE/objects/SHA256`. JSON uses RFC 8785 JCS; bytes use SHA-256.
Reads require complete explicit grants, recursively check JSON dependency grants,
lengths, hashes and canonical envelopes; owning operations validate UTF-8 ranges
and mapped content. Writes fsync a temporary file, atomically commit a complete
object into place (Linux/Android renameat2 NOREPLACE; macOS hard link), and never replace an existing digest. Interrupted temporary
files are ignored on restart. Symlink object files/directories are rejected.

Limits: 32 MiB input/output artifacts, 128 MiB cumulative artifact-read budget,
4096 artifact reads, 4096 ZIP entries, 8 MiB per ZIP member, 32 MiB total ZIP
expanded size, compression-ratio checks, 100000 text blocks, and bounded JSON/XML
traversal. PDFs are parsed once and extracted in work batches of at most 32 pages
and 1 MiB text. A single page exceeding the 1 MiB batch text bound returns a counted
`resource_exhausted` error. PDF page count has no arbitrary 2000-page cap. Each
UTF-8 text write checks the remaining byte budget before extending output; page
errors fail the operation rather than silently returning an extracted prefix.
Empty pages retain their original page numbers and form-feed positions. JSON
outputs receive a nonallocating size preflight before canonical serialization;
canonical raw and reading artifacts retain their individual 32 MiB limits. ZIP
members are read in memory; nothing is extracted onto the filesystem.

Extraction retains one bounded global source stream and whole-book raw/reading
artifacts. Whole-book preparation preserves running-furniture classification,
cross-page paragraphs/dehyphenation and exact UTF-8 source maps across work-batch
boundaries. This is internal work batching; reading/audio is available after
whole-book preparation, and no early-reading or resumable shard contract is claimed.

PDF parsing uses a third-party in-process decoder: input and resulting text are
bounded, but decompression memory and CPU inside that decoder are not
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
are not inferred; the exceptions are the plain-text title line of adapter 1.3.0, the
repeated chapter heading of adapter 1.4.0 and the nearby running line of adapter 1.5.0. HTML extraction is a heuristic snapshot extractor. Role and
hard-hyphen heuristics are deliberately
limited; they are not linguistic or layout proof.

#### Verification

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
cancellation/resource controls. Generated in-memory 2390-page regressions cover
first/last and 32/33/2000/2001 page locators, reversible cross-batch joins, empty
pages, malformed middle pages, counted byte/block bounds, and live C callback
progress/cancellation with contiguous sequence and JSONL replay. No narration
model, OCR or visual-layout quality claim is made.

Authored binary fixtures live in `tests/fixtures/`; regenerate with
`python3 tests/fixtures/generate.py`. They contain no downloaded/private book text.
All five PDF fixture pages have been rendered and visually checked. The
image-only fixture returns a typed `unsupported` result explaining that OCR is
not implemented, while its captured source bytes remain available.
