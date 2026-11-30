# whisperbook-document

Independent Rust document processor (version 1.6.0) that turns plain text, HTML/XHTML, EPUB and PDF sources into a source-mapped reading book. It has no sibling runtime, SDK, database or path dependency.

```mermaid
flowchart LR
  In["Inline UTF-8 or granted content_artifact"] --> Cap["document.capture"]
  Cap -->|source_snapshot| Ext["document.extract: text, HTML, EPUB spine, PDF via pdf-extract"]
  Ext -->|"raw_book + source_text"| Prep["document.prepare: chapters, roles, joins, dehyphenation"]
  Prep -->|"reading_book v1, or v2 with reading.block_language.v1"| Out["Host / Conductor"]
  Prev["previous_reading_book (granted)"] --> Rec["document.reconcile"]
  Prep --> Rec
  Rec -->|"placements: attached, unplaced, ambiguous"| Out
```

Every operation reads and writes content-addressed artifacts at `STORE/objects/SHA256` (RFC 8785 JSON, SHA-256, explicit grants, atomic no-replace writes).

## Run and verify

```sh
cargo build --locked --release
cargo run -- describe
cargo run -- execute --store /tmp/document-store < invocation.json
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test --locked
```

`execute` reads one v1 Invocation and emits NDJSON artifact and terminal events. C surface: `include/whisperbook_document.h` (`wb_document_call`, `wb_document_call_with_events`, `wb_document_free`). Regenerate fixtures with `python3 tests/fixtures/generate.py`.

## Preparation rules by pinned adapter version

| Adapter | Rule added | Effect on the 2,390-page omnibus PDF |
|---|---|---|
| 1.1.0 | Baseline; `reading.block_language.v1` unsupported | |
| 1.2.0 | `--` / en-dash paragraphs are dialogue; hard wraps are not block breaks | |
| 1.3.0 | Plain-text title line above the first heading is front matter and `title` | |
| 1.4.0 | Page-edge headings are furniture only if repeated within two pages | 36 chapters (largest 79% of text) -> 201 (largest 3.5%) |
| 1.5.0 | Same test for every line, same edge required | 674 lines read again, 430 rejoin their paragraph; 201 chapters kept |
| 1.6.0 | PDF: a line at the left margin under one that reaches the right margin continues its paragraph (raw book `line_layout`) | 4,560 cut paragraphs rejoined (39,552 blocks -> 34,992); text bytes unchanged |

Requests pinned to an earlier adapter keep that release's output byte for byte; `1.0.0` is not accepted.

## Limits

| Bound | Value |
|---|---|
| Input/output artifact | 32 MiB |
| Cumulative artifact reads | 128 MiB, 4096 reads |
| ZIP | 4096 entries, 8 MiB per member, 32 MiB expanded |
| Text blocks | 100000 |
| PDF work batch | 32 pages and 1 MiB text (no page-count cap) |

Not implemented: OCR, visual reading order, PDF/EPUB metadata titles. PDF decompression inside the third-party decoder is not hard-isolated; run hostile PDFs under OS resource limits.

License: MIT ([LICENSE](LICENSE)).

History and detailed notes: [docs/journal.md](docs/journal.md)
