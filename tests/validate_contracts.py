"""Black-box Contracts v2.0 schema check.

Usage: <python> tests/validate_contracts.py CONTRACTS_DIR

Reads released v2.0 schemas as test inputs only; no sibling implementation is imported.
"""
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile

from jsonschema import Draft202012Validator
from referencing import Registry, Resource

base = Path(sys.argv[1]) / "schemas"
schemas = {p.relative_to(base).as_posix(): json.loads(p.read_text()) for p in base.rglob("*.schema.json")}
registry = Registry().with_resources((v["$id"], Resource.from_contents(v)) for v in schemas.values())


def check(name, value):
    Draft202012Validator(schemas[name], registry=registry).validate(value)


def check_reading_invariants(book, ref):
    assert ref["schema_version"] == book["schema_version"] == 2
    for block in book["blocks"]:
        data = block["text"].encode("utf-8")
        language = block.get("language", book["language"])
        assert language != book["language"] or "language" not in block
        previous_end = 0
        for item in block.get("language_ranges", []):
            start, end = item["range"]["start"], item["range"]["end"]
            assert previous_end <= start < end <= len(data)
            data[start:end].decode("utf-8")
            assert item["language"] != language
            previous_end = end
        for sr in block.get("style_ranges", []):
            start, end = sr["range"]["start"], sr["range"]["end"]
            assert 0 <= start < end <= len(data)
            data[start:end].decode("utf-8")


binary = str(Path(__file__).resolve().parents[1] / "target/release/whisperbook-document")
described = json.loads(subprocess.check_output([binary, "describe"]))
check("capabilities.schema.json", described)
assert described["wire_version"] == "2.1.0"
assert described["adapter_version"] == "2.1.0"
adapter_version = described["adapter_version"]
refs = []
with tempfile.TemporaryDirectory() as store:
    (Path(store) / "objects").mkdir(parents=True, exist_ok=True)

    def run(operation, payload, features=(), hints=None):
        profile = {
            "profile_id": "default",
            "adapter_id": "whisperbook-document",
            "adapter_version": adapter_version,
            "model_assets": [],
            "semantic_settings": {},
        }
        if hints is not None:
            profile["runtime_hints"] = hints
        invocation = {
            "execution_id": "schema-test",
            "attempt_id": "1",
            "request": {
                "operation_id": operation,
                "operation_version": 2,
                "payload": payload,
                "input_artifacts": refs.copy(),
                "required_features": list(features),
                "execution_profile": profile,
            },
            "limits": {"max_input_bytes": 67108864, "max_output_bytes": 67108864},
        }
        check("invocation.schema.json", invocation)
        output = subprocess.check_output(
            [binary, "execute", "--store", store], input=json.dumps(invocation).encode()
        )
        events = [json.loads(line) for line in output.splitlines()]
        for event in events:
            check("event.schema.json", event)
            if event["type"] == "artifact":
                ref = event["artifact"]
                refs.append(ref)
                if ref["media_type"] == "application/json":
                    value = json.loads((Path(store) / "objects" / ref["sha256"]).read_bytes())
                    check("artifacts/" + ref["schema_id"].split(".")[-1] + ".schema.json", value)
                    if ref["schema_id"] == "whisperbook.reading_book":
                        check_reading_invariants(value, ref)
                        assigned = [
                            block_id
                            for chapter in value["chapters"]
                            for block_id in chapter["block_ids"]
                        ]
                        assert assigned == [block["block_id"] for block in value["blocks"]]
                        assert len(set(assigned)) == len(assigned)
        assert events[-1]["type"] == "completed", events
        return events[-1]["result"]["output_refs"][-1]

    source = run(
        "document.capture",
        {
            "content_utf8": "Chapitre 1\n\nUne trans-\nformation utile.",
            "media_type": "text/plain",
            "source_name": "authored",
            "language": "fr",
        },
        hints={"num_threads": 2, "accelerator": "cpu"},
    )
    raw = run("document.extract", {"source_snapshot": source})
    reading = run("document.prepare", {"raw_book": raw, "language": "fr"})
    mixed = run(
        "document.extract",
        {
            "source_snapshot": run(
                "document.capture",
                {
                    "content_utf8": (
                        "Le train entra en gare à l’heure.\n\n"
                        "Is this the train to Calais, or have we been sent to the wrong platform?\n\n"
                        "Elle murmura : « Good evening, Madam, I hope you had a pleasant journey from the coast », puis se tut."
                    ),
                    "media_type": "text/plain",
                    "source_name": "mixed",
                    "language": "fr",
                },
            )
        },
    )
    tagged = json.loads(
        (Path(store) / "objects" / run("document.prepare", {"raw_book": mixed, "language": "fr"})["sha256"]).read_bytes()
    )
    assert tagged["schema_version"] == 2
    assert (
        tagged["blocks"][1]["language"] == "en"
        and tagged["blocks"][2]["language_ranges"][0]["language"] == "en"
    )

    corrections = {
        "schema_id": "whisperbook.corrections",
        "schema_version": 2,
        "corrections": [
            {
                "correction_id": "c1",
                "logical_target_id": "host-accepted-id",
                "kind": "role",
                "value": "heading",
                "made_at": "2026-12-04T00:00:00Z",
                "anchor": {
                    "source_snapshot": source,
                    "range": {"start": 0, "end": 10},
                    "quote": "Chapitre 1",
                    "prefix": "",
                    "suffix": "",
                },
            }
        ],
    }
    check("artifacts/corrections.schema.json", corrections)
    data = json.dumps(corrections, ensure_ascii=False, sort_keys=True, separators=(",", ":")).encode()
    digest = hashlib.sha256(data).hexdigest()
    (Path(store) / "objects" / digest).write_bytes(data)
    correction_ref = {
        "schema_id": "whisperbook.corrections",
        "schema_version": 2,
        "sha256": digest,
        "media_type": "application/json",
        "byte_length": len(data),
    }
    refs.append(correction_ref)
    run("document.reconcile", {"reading_book": reading, "corrections": correction_ref})

    fixture_dir = Path(__file__).parent / "fixtures"
    for language in ("en", "fr"):
        for suffix, media in (("pdf", "application/pdf"), ("epub", "application/epub+zip")):
            data = (fixture_dir / f"authored-{language}.{suffix}").read_bytes()
            digest = hashlib.sha256(data).hexdigest()
            (Path(store) / "objects" / digest).write_bytes(data)
            content = {
                "schema_id": "whisperbook.source_bytes",
                "schema_version": 2,
                "sha256": digest,
                "media_type": media,
                "byte_length": len(data),
            }
            refs.append(content)
            source = run(
                "document.capture",
                {
                    "content_artifact": content,
                    "media_type": media,
                    "source_name": f"authored-{language}.{suffix}",
                    "language": language,
                },
            )
            raw = run("document.extract", {"source_snapshot": source})
            run("document.prepare", {"raw_book": raw, "language": language})

print("Contracts v2.0 capabilities, invocations, events, and EN/FR PDF/EPUB artifacts validated.")
