<img src="docs/assets/repository-icon.png" width="112" height="112" alt="" align="right">

# Whisperbook Document

A Rust processor that turns plain text, HTML/XHTML, EPUB and PDF into a source-mapped reading book for Whisperbook. It preserves where passages came from so later stages can link narration and corrections back to the text.

## From source file to reading book

![Document workflow from source capture, extraction and reading preparation to a source-mapped book and optional placement reconciliation.](docs/assets/workflow.webp)

<details>
<summary>Workflow in text</summary>

1. **Receive a document.** Accept plain text, HTML, EPUB or a text-based PDF.
2. **Capture the source.** Record a snapshot of the input bytes.
3. **Extract the text.** Read HTML, the EPUB spine or PDF page batches.
4. **Prepare reading blocks.** Group chapters and keep original source ranges.
5. **Return the reading book.** Hand source-mapped text to the next processor.
6. **Reconcile placements.** With a previous reading, reattach saved positions.

</details>

Extraction and preparation exchange content-addressed artifacts through `STORE/objects/SHA256`. PDF extraction handles embedded text and uses bounded batches. Scanned PDFs require OCR upstream. See [integrity and bounds](docs/journal.md#integrity-and-bounds) for artifact limits and [the journal](docs/journal.md) for version-pinned preparation rules.

## Run and verify

```sh
cargo build --locked --release
cargo run -- describe
cargo run -- execute --store /tmp/document-store < invocation.json
cargo test --locked
```

The CLI reads a JSON invocation and emits newline-delimited events. Native hosts can use [the C header](include/whisperbook_document.h), including the event-streaming call. Regenerate the authored fixtures with `python3 tests/fixtures/generate.py`.

Document is part of the experimental Whisperbook project, built with help from Claude Code and Codex. Source is [MIT licensed](LICENSE).
