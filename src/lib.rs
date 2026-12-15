//! Independent Whisperbook document processor (Contracts v2.1, ADR 0022/0023/0029).
//!
//! Portable requests never carry filesystem paths. All wire DTOs, RFC 8785 JCS canonicalization,
//! strict JSON parsing, CAS storage, cooperative cancellation, and C ABI / CLI framing come
//! from `whisperbook-wire`.
pub mod document;
pub mod extract;
mod language;
pub mod reconcile;

use serde::Deserialize;
use serde_json::Map;
use std::collections::BTreeMap;
use std::ffi::{c_char, c_void};
use std::path::Path;
pub use whisperbook_wire as wire;
use whisperbook_wire::{
    ARTIFACT_SCHEMA_VERSION, ArtifactRef, Capabilities, CollectingSink, CommercialUse,
    DEFAULT_MAX_JSON_BYTES, Event, EventEmitter, ExecutionResult, Invocation, LicenceAppliesTo,
    LicenceInfo, OPERATION_VERSION, OperationCapability, PackDefinition, ProfileEntry, Provenance,
    Result, SchemaVersions, Store, StoreLimits, TransportKind, WIRE_VERSION, WireError,
    cabi::{
        self, ExecutionContext, WbCancelCallback, WbEventCallback, free_c_string, into_c_string,
        run_cabi_call, run_cabi_call_with_events,
    },
    canonical_bytes, from_str_strict,
};

pub const ADAPTER_ID: &str = "whisperbook-document";
pub const ADAPTER_VERSION: &str = env!("CARGO_PKG_VERSION");

const LANGUAGES: &[&str] = &["en", "fr"];
const MEDIA_TYPES: &[&str] = &[
    "text/plain",
    "text/html",
    "application/xhtml+xml",
    "application/epub+zip",
    "application/pdf",
];
const FEATURES: &[&str] = &[
    "document.capture.artifact",
    "document.epub.spine",
    "document.epub.metadata",
    "document.pdf.text",
    "document.pdf.outlines",
    "document.html.snapshot",
    "document.source_map",
    "reading.block_language",
    "reading.style_ranges",
    "grants.dereferenced",
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CapturePayload {
    content_utf8: Option<String>,
    content_artifact: Option<ArtifactRef>,
    media_type: String,
    source_name: String,
    language: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExtractPayload {
    source_snapshot: ArtifactRef,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PreparePayload {
    raw_book: ArtifactRef,
    language: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReconcilePayload {
    reading_book: ArtifactRef,
    corrections: ArtifactRef,
    previous_reading_book: Option<ArtifactRef>,
}

fn schema_v2(name: &str) -> SchemaVersions {
    SchemaVersions {
        schema_id: format!("whisperbook.{name}"),
        versions: vec![ARTIFACT_SCHEMA_VERSION],
    }
}

fn default_profile() -> ProfileEntry {
    let mut labels = BTreeMap::new();
    labels.insert("en".into(), "Built-in Document Processor".into());
    labels.insert("fr".into(), "Processeur de documents intégré".into());

    ProfileEntry {
        profile_id: "default".into(),
        adapter_id: ADAPTER_ID.into(),
        adapter_version: ADAPTER_VERSION.into(),
        model_assets: Vec::new(),
        semantic_settings: Map::new(),
        default_runtime_hints: None,
        languages: Some(LANGUAGES.iter().map(|s| (*s).to_owned()).collect()),
        features: Some(FEATURES.iter().map(|s| (*s).to_owned()).collect()),
        pack: Some(PackDefinition {
            pack_id: "document-builtin".into(),
            labels,
            axes: Vec::new(),
        }),
        option_values: Some(BTreeMap::new()),
        licences: Some(vec![LicenceInfo {
            name: "MIT License".into(),
            spdx: Some("MIT".into()),
            applies_to: LicenceAppliesTo::Runtime,
            commercial_use: CommercialUse::Allowed,
            acceptance_required: false,
            text: None,
            permissive_fallback: None,
        }]),
    }
}

/// Advertise Contracts v2.0 capabilities with a single clean `default` profile.
pub fn describe() -> Capabilities {
    let ops = [
        (
            "document.capture",
            vec![schema_v2("source_bytes")],
            vec![schema_v2("source_bytes"), schema_v2("source_snapshot")],
        ),
        (
            "document.extract",
            vec![schema_v2("source_snapshot"), schema_v2("source_bytes")],
            vec![
                schema_v2("cover_image"),
                schema_v2("source_bytes"),
                schema_v2("raw_book"),
            ],
        ),
        (
            "document.prepare",
            vec![
                schema_v2("raw_book"),
                schema_v2("source_snapshot"),
                schema_v2("source_bytes"),
            ],
            vec![schema_v2("reading_book")],
        ),
        (
            "document.reconcile",
            vec![
                schema_v2("reading_book"),
                schema_v2("raw_book"),
                schema_v2("source_snapshot"),
                schema_v2("source_bytes"),
                schema_v2("corrections"),
            ],
            vec![schema_v2("reconciliation")],
        ),
    ];

    let profile = default_profile();
    let operations = ops
        .into_iter()
        .map(|(op_id, inputs, outputs)| OperationCapability {
            operation_id: op_id.into(),
            operation_versions: vec![OPERATION_VERSION],
            input_schema_versions: inputs,
            output_schema_versions: outputs,
            features: FEATURES.iter().map(|s| (*s).to_owned()).collect(),
            languages: LANGUAGES.iter().map(|s| (*s).to_owned()).collect(),
            media_types: MEDIA_TYPES.iter().map(|s| (*s).to_owned()).collect(),
            profiles: vec![profile.clone()],
        })
        .collect();

    Capabilities {
        wire_version: WIRE_VERSION.into(),
        adapter_id: ADAPTER_ID.into(),
        adapter_version: ADAPTER_VERSION.into(),
        transport: Some(TransportKind::InProcess),
        operations,
        diagnostic: false,
    }
}

/// Core Contracts v2.0 execution handler shared by Rust API, CLI, and C ABI.
pub fn handle_execution(ctx: &mut ExecutionContext<'_>) -> Result<()> {
    ctx.cancel.check()?;
    let req = &ctx.invocation.request;
    if ctx.invocation.execution_id.is_empty() || ctx.invocation.attempt_id.is_empty() {
        return Err(WireError::invalid_input(
            "execution_id and attempt_id must be non-empty",
        ));
    }
    if req.operation_version != OPERATION_VERSION {
        return Err(WireError::unsupported(format!(
            "operation_version must be {OPERATION_VERSION}"
        )));
    }
    let profile = &req.execution_profile;
    if profile.profile_id != "default"
        || profile.adapter_id != ADAPTER_ID
        || profile.adapter_version != ADAPTER_VERSION
        || !profile.semantic_settings.is_empty()
        || !profile.model_assets.is_empty()
    {
        return Err(WireError::unsupported(
            "profile_id, adapter_id, adapter_version, semantic_settings, or model_assets unsupported",
        ));
    }
    if req
        .required_features
        .iter()
        .any(|f| !FEATURES.contains(&f.as_str()))
    {
        return Err(WireError::unsupported(format!(
            "required feature is not supported by {ADAPTER_ID} {ADAPTER_VERSION}"
        )));
    }

    // Enforce optional Invocation.limits on payload size & declared input sizes upfront.
    if let Some(max_in) = ctx
        .invocation
        .limits
        .as_ref()
        .and_then(|l| l.max_input_bytes)
    {
        let payload_len = serde_json::to_vec(&req.payload)
            .map(|v| v.len() as u64)
            .unwrap_or(u64::MAX);
        if payload_len > max_in || req.input_artifacts.iter().any(|r| r.byte_length > max_in) {
            return Err(WireError::resource_exhausted(
                "invocation exceeds limits.max_input_bytes",
            ));
        }
    }

    // Validate structural format of declared input grants without unnecessary disk reads.
    for grant in &req.input_artifacts {
        grant.validate_format()?;
    }

    let output = match req.operation_id.as_str() {
        "document.capture" => {
            let p: CapturePayload = serde_json::from_value(req.payload.clone())?;
            let bytes = match (p.content_utf8, p.content_artifact) {
                (Some(s), None) => s.into_bytes(),
                (None, Some(a)) => {
                    if a.schema_id != "whisperbook.source_bytes" {
                        return Err(WireError::invalid_input(
                            "capture artifact must be whisperbook.source_bytes",
                        ));
                    }
                    if a.schema_version != ARTIFACT_SCHEMA_VERSION {
                        return Err(WireError::unsupported(
                            "capture content_artifact schema_version must be 2",
                        ));
                    }
                    if a.media_type != p.media_type {
                        return Err(WireError::invalid_input("capture media_type mismatch"));
                    }
                    ctx.store.read_bytes(&a)?.as_ref().clone()
                }
                _ => {
                    return Err(WireError::invalid_input(
                        "capture requires exactly one of content_utf8 or content_artifact",
                    ));
                }
            };
            document::capture_detailed(
                &ctx.store,
                &bytes,
                &p.media_type,
                &p.source_name,
                &p.language,
            )?
        }
        "document.extract" => {
            let p: ExtractPayload = serde_json::from_value(req.payload.clone())?;
            let emitter = &mut ctx.emitter;
            let mut progress_cb = |prog: extract::Progress| {
                let msg = format!(
                    "PDF text extraction: {} / {} pages; {} UTF-8 bytes; batch {} pages / {} bytes",
                    prog.completed_pages,
                    prog.total_pages,
                    prog.extracted_bytes,
                    prog.batch_pages,
                    prog.batch_bytes
                );
                let _ = emitter.progress(
                    prog.completed_pages as u64,
                    prog.total_pages as u64,
                    Some(msg),
                );
            };
            document::extract_book_detailed(
                &ctx.store,
                &p.source_snapshot,
                &ctx.cancel,
                &mut progress_cb,
            )?
        }
        "document.prepare" => {
            let p: PreparePayload = serde_json::from_value(req.payload.clone())?;
            document::prepare_detailed(&ctx.store, &p.raw_book, &p.language, &ctx.cancel)?
        }
        "document.reconcile" => {
            let p: ReconcilePayload = serde_json::from_value(req.payload.clone())?;
            reconcile::reconcile_detailed(
                &ctx.store,
                &p.reading_book,
                &p.corrections,
                p.previous_reading_book.as_ref(),
                &ctx.cancel,
            )?
        }
        _ => {
            return Err(WireError::unsupported("operation is not implemented"));
        }
    };

    ctx.cancel.check()?;
    for r in &output.refs {
        ctx.emitter.artifact(r.clone())?;
    }
    ctx.emitter.completed(ExecutionResult {
        input_dependencies: req.input_artifacts.clone(),
        output_refs: output.refs,
        coverage: output.coverage,
        implementation_provenance: Provenance {
            adapter_id: ADAPTER_ID.into(),
            adapter_version: ADAPTER_VERSION.into(),
            execution_profile: profile.to_semantic(),
            diagnostic: false,
        },
        quality_observations: output.observations,
    })?;
    Ok(())
}

/// Execute one Contracts v2.0 [`Invocation`] synchronously in Rust and return all emitted events.
pub fn execute(invocation: &Invocation, store_path: impl AsRef<Path>) -> Vec<Event> {
    let cancel = whisperbook_wire::CancellationToken::from_limits(invocation.limits.as_ref());
    execute_with_cancel(invocation, store_path, cancel)
}

/// Execute one Contracts v2.0 [`Invocation`] with an explicit [`whisperbook_wire::CancellationToken`].
pub fn execute_with_cancel(
    invocation: &Invocation,
    store_path: impl AsRef<Path>,
    cancel: whisperbook_wire::CancellationToken,
) -> Vec<Event> {
    let mut sink = CollectingSink::new();
    let limits = StoreLimits::from_invocation_limits(invocation.limits.as_ref());
    let store = Store::granted(store_path, &invocation.request.input_artifacts, limits);
    let exec_id = invocation.execution_id.clone();
    let attempt_id = invocation.attempt_id.clone();
    let mut ctx = ExecutionContext {
        invocation: invocation.clone(),
        store,
        cancel,
        emitter: EventEmitter::new(&mut sink, exec_id, attempt_id),
    };
    let res = match ctx.cancel.check() {
        Ok(()) => handle_execution(&mut ctx),
        Err(err) => Err(err),
    };
    match res {
        Ok(()) => {
            if !ctx.emitter.has_terminal() {
                let err = WireError::unavailable("handler returned without terminal event");
                let _ = ctx.emitter.failed(&err);
            }
        }
        Err(err) => {
            if !ctx.emitter.has_terminal() {
                let _ = ctx.emitter.terminal_error(&err);
            }
        }
    }
    sink.into_events()
}

/// Parse an invocation strictly from JSON and execute it, returning NDJSON events.
pub fn execute_json(input: &str, path: impl AsRef<Path>) -> Result<String> {
    if input.len() > DEFAULT_MAX_JSON_BYTES {
        return Err(WireError::resource_exhausted("invocation exceeds limit"));
    }
    let invocation: Invocation = from_str_strict(input)?;
    let mut output = String::new();
    for e in execute(&invocation, path) {
        output.push_str(&serde_json::to_string(&e)?);
        output.push('\n');
    }
    Ok(output)
}

/// Uniform Contracts v2.0 C ABI: return canonical Capabilities JSON. Free with `wb_document_free`.
#[unsafe(no_mangle)]
pub extern "C" fn wb_document_describe() -> *mut c_char {
    let json = std::panic::catch_unwind(|| {
        canonical_bytes(&describe(), DEFAULT_MAX_JSON_BYTES)
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .unwrap_or_else(|| "{}".into())
    })
    .unwrap_or_else(|_| "{}".into());
    into_c_string(json)
}

/// Uniform Contracts v2.0 C ABI: execute synchronously, returning a JSON array of Events.
///
/// # Safety
/// `invocation_json` and `store_path` must be valid NUL-terminated UTF-8 strings (or NULL).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wb_document_call(
    invocation_json: *const c_char,
    store_path: *const c_char,
) -> *mut c_char {
    // SAFETY: Delegated to `whisperbook_wire::cabi::run_cabi_call` with identical preconditions.
    unsafe { run_cabi_call(invocation_json, store_path, handle_execution) }
}

/// Uniform Contracts v2.0 C ABI: stream events live via `event_cb` and poll `cancel_cb`.
///
/// # Safety
/// Pointers and callbacks must remain valid for the duration of the synchronous call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wb_document_call_with_events(
    invocation_json: *const c_char,
    store_path: *const c_char,
    event_cb: Option<WbEventCallback>,
    cancel_cb: Option<WbCancelCallback>,
    user_data: *mut c_void,
) -> *mut c_char {
    // SAFETY: Delegated to `whisperbook_wire::cabi::run_cabi_call_with_events`.
    unsafe {
        run_cabi_call_with_events(
            invocation_json,
            store_path,
            event_cb,
            cancel_cb,
            user_data,
            handle_execution,
        )
    }
}

/// Release a string previously returned by any `wb_document_*` C ABI function.
///
/// # Safety
/// `ptr` must be null or a pointer previously returned by this library and not yet freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wb_document_free(ptr: *mut c_char) {
    // SAFETY: Delegated to `whisperbook_wire::cabi::free_c_string`.
    unsafe { free_c_string(ptr) }
}

pub use cabi::ExecutionContext as WireExecutionContext;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use whisperbook_wire::{ErrorCode, ExecutionProfile, Request};

    #[test]
    fn rejects_unknown_execution_profile_id() {
        let dir = tempfile::tempdir().unwrap();
        for bad_id in ["", "custom", "DEFAULT"] {
            let invocation = Invocation {
                execution_id: "e".into(),
                attempt_id: "a".into(),
                request: Request {
                    operation_id: "document.capture".into(),
                    operation_version: OPERATION_VERSION,
                    payload: json!({
                        "content_utf8": "Hello.",
                        "media_type": "text/plain",
                        "source_name": "fixture",
                        "language": "en"
                    }),
                    input_artifacts: vec![],
                    required_features: vec![],
                    execution_profile: ExecutionProfile {
                        profile_id: bad_id.into(),
                        adapter_id: ADAPTER_ID.into(),
                        adapter_version: ADAPTER_VERSION.into(),
                        model_assets: vec![],
                        semantic_settings: Map::new(),
                        runtime_hints: None,
                    },
                },
                limits: None,
            };
            let events = execute(&invocation, dir.path());
            match events.last().unwrap() {
                Event::Failed { error, .. } => {
                    assert_eq!(error.code, ErrorCode::Unsupported, "profile_id={bad_id:?}");
                }
                other => panic!("expected Failed for {bad_id:?}, got {other:?}"),
            }
        }
    }

    #[test]
    fn cabi_describe_returns_valid_v2_capabilities() {
        let ptr = wb_document_describe();
        assert!(!ptr.is_null());
        // SAFETY: `wb_document_describe` returns a valid NUL-terminated UTF-8 string.
        let text = unsafe { std::ffi::CStr::from_ptr(ptr) }
            .to_str()
            .unwrap()
            .to_owned();
        // SAFETY: Freeing library allocation once.
        unsafe { wb_document_free(ptr) };
        let caps: Capabilities = serde_json::from_str(&text).unwrap();
        assert_eq!(caps.wire_version, WIRE_VERSION);
        assert_eq!(caps.adapter_id, ADAPTER_ID);
        assert_eq!(caps.adapter_version, ADAPTER_VERSION);
        assert_eq!(caps.operations.len(), 4);
    }
}
