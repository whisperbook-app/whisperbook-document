//! Independent Whisperbook document processor. Portable requests never carry filesystem paths.
pub mod control;
pub mod document;
pub mod extract;
mod language;
pub mod protocol;
mod reconcile;
pub mod store;
mod strict_json;
use protocol::{ArtifactRef, ErrorBody, Event, Invocation};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;
pub type Result<T> = std::result::Result<T, Error>;
#[derive(Debug, thiserror::Error)]
#[error("{code}: {message}")]
pub struct Error {
    pub code: String,
    pub message: String,
}
impl Error {
    pub fn new(code: &str, message: &str) -> Self {
        Self {
            code: match code {
                c if c.starts_with("unsupported") => "unsupported",
                "resource_limit" => "resource_exhausted",
                "invalid_artifact" | "digest_collision" => "integrity_failure",
                "io_error" => "unavailable",
                "artifact_access_denied" => "invalid_input",
                c => c,
            }
            .into(),
            message: message.into(),
        }
    }
    pub fn invalid(message: &str) -> Self {
        Self::new("invalid_input", message)
    }
    pub fn limit(message: &str) -> Self {
        Self::new("resource_limit", message)
    }
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::new("io_error", &e.to_string())
    }
}
impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::invalid(&e.to_string())
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Capture {
    content_utf8: Option<String>,
    content_artifact: Option<ArtifactRef>,
    media_type: String,
    source_name: String,
    language: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Extract {
    source_snapshot: ArtifactRef,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Prepare {
    raw_book: ArtifactRef,
    language: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reconcile {
    reading_book: ArtifactRef,
    corrections: ArtifactRef,
    previous_reading_book: Option<ArtifactRef>,
}
/// Feature token for per-block language (reading_book version 2); advertised by and valid
/// for `document.prepare` only.
pub const BLOCK_LANGUAGE_FEATURE: &str = "reading.block_language.v1";
const BASE_FEATURES: &[&str] = &[
    "document.capture.artifact",
    "document.epub.spine",
    "document.pdf.text",
    "document.html.snapshot",
    "document.source_map",
];
/// Languages every operation and every profile entry handles.
const LANGUAGES: &[&str] = &["en", "fr"];
/// The released adapter version before block language and the 1.2.0 preparation rules
/// (1.1.0, PDF batches). Requests pinned to it keep working and keep its version-1 output;
/// it never had the detector, so it cannot carry the block-language feature. 1.0.0 is not
/// accepted: release 1.1.0 already stopped accepting it.
pub const PRIOR_ADAPTER_VERSION: &str = "1.1.0";
/// The release before the title-line rule (1.2.0: block language, wrapped lines, ASCII
/// dialogue dashes). Requests pinned to it keep working and keep its output byte for byte.
pub const BLOCK_LANGUAGE_ADAPTER_VERSION: &str = "1.2.0";
/// The release before the repeated-chapter-heading rule (1.3.0: the plain-text title
/// line). Requests pinned to it keep working and keep its output byte for byte.
pub const TITLE_LINE_ADAPTER_VERSION: &str = "1.3.0";
/// The release before the nearby-running-line rule (1.4.0: a chapter heading that comes
/// back far apart is a heading). Requests pinned to it keep working and keep its output
/// byte for byte.
pub const REPEATED_HEADINGS_ADAPTER_VERSION: &str = "1.4.0";
/// The release before the PDF line-layout rule (1.5.0: a short line that comes back at
/// page edges far apart is not a running header). Requests pinned to it keep working and
/// keep its output byte for byte.
pub const NEARBY_RUNNING_LINES_ADAPTER_VERSION: &str = "1.5.0";
const CURRENT_ADAPTER_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Profile entries: the current release first, then the earlier ones, newest first.
const ENTRY_VERSIONS: [&str; 6] = [
    CURRENT_ADAPTER_VERSION,
    NEARBY_RUNNING_LINES_ADAPTER_VERSION,
    REPEATED_HEADINGS_ADAPTER_VERSION,
    TITLE_LINE_ADAPTER_VERSION,
    BLOCK_LANGUAGE_ADAPTER_VERSION,
    PRIOR_ADAPTER_VERSION,
];
/// Releases that never had the title-line rule of 1.3.0.
const BEFORE_TITLE_LINE: [&str; 2] = [BLOCK_LANGUAGE_ADAPTER_VERSION, PRIOR_ADAPTER_VERSION];
/// Releases that never had the repeated-chapter-heading rule of 1.4.0.
const BEFORE_REPEATED_HEADINGS: [&str; 3] = [
    TITLE_LINE_ADAPTER_VERSION,
    BLOCK_LANGUAGE_ADAPTER_VERSION,
    PRIOR_ADAPTER_VERSION,
];
/// Releases that never had the nearby-running-line rule of 1.5.0.
const BEFORE_NEARBY_RUNNING_LINES: [&str; 4] = [
    REPEATED_HEADINGS_ADAPTER_VERSION,
    TITLE_LINE_ADAPTER_VERSION,
    BLOCK_LANGUAGE_ADAPTER_VERSION,
    PRIOR_ADAPTER_VERSION,
];
/// Releases that never had the PDF line-layout rule of 1.6.0.
const BEFORE_LINE_LAYOUT: [&str; 5] = [
    NEARBY_RUNNING_LINES_ADAPTER_VERSION,
    REPEATED_HEADINGS_ADAPTER_VERSION,
    TITLE_LINE_ADAPTER_VERSION,
    BLOCK_LANGUAGE_ADAPTER_VERSION,
    PRIOR_ADAPTER_VERSION,
];
/// The one source of truth for features: what a profile entry honours. `describe` advertises
/// it and `run` enforces it. The operation-level list is the current entry's list.
fn entry_features(operation_id: &str, adapter_version: &str) -> Vec<&'static str> {
    let mut features = BASE_FEATURES.to_vec();
    if operation_id == "document.prepare" && adapter_version != PRIOR_ADAPTER_VERSION {
        features.push(BLOCK_LANGUAGE_FEATURE);
    }
    features
}
/// Payload reference fields each operation dereferences, with their artifact schema.
fn input_fields(operation_id: &str) -> &'static [(&'static str, &'static str)] {
    match operation_id {
        "document.extract" => &[("source_snapshot", "source_snapshot")],
        "document.prepare" => &[("raw_book", "raw_book")],
        "document.reconcile" => &[
            ("reading_book", "reading_book"),
            ("corrections", "corrections"),
            ("previous_reading_book", "reading_book"),
        ],
        _ => &[],
    }
}
/// Artifact versions an operation reads for an input schema. Reconcile reads block text
/// only, so it reads either reading_book version.
fn input_versions(operation_id: &str, schema: &str) -> &'static [u32] {
    if operation_id == "document.reconcile" && schema == "reading_book" {
        &[1, 2]
    } else {
        &[1]
    }
}
fn profile_for(operation_id: &str, adapter_version: &str) -> Value {
    json!({"profile_id":"default","adapter_id":"whisperbook-document","adapter_version":adapter_version,"model_assets":[],"settings":{},"languages":LANGUAGES,"features":entry_features(operation_id, adapter_version)})
}
pub fn describe() -> Value {
    let schema = |name: &str, versions: &[u32]| json!({"schema_id":format!("whisperbook.{name}"),"versions":versions});
    let operations = [
        ("document.capture", "source_snapshot"),
        ("document.extract", "raw_book"),
        ("document.prepare", "reading_book"),
        ("document.reconcile", "reconciliation"),
    ]
    .into_iter()
    .map(|(id, output)| {
        let mut outputs = Vec::new();
        if matches!(id, "document.capture" | "document.extract") {
            outputs.push(schema("source_bytes", &[1]));
        }
        // Version 2 is produced only for a request that requires the block-language feature.
        outputs.push(schema(
            output,
            if id == "document.prepare" { &[1, 2] } else { &[1] },
        ));
        let mut inputs: Vec<&str> = Vec::new();
        for (_, name) in input_fields(id) {
            if !inputs.contains(name) {
                inputs.push(name);
            }
        }
        json!({
            "operation_id": id,
            "operation_versions": [1],
            "input_schema_versions": inputs
                .into_iter()
                .map(|name| schema(name, input_versions(id, name)))
                .collect::<Vec<_>>(),
            "output_schema_versions": outputs,
            "features": entry_features(id, CURRENT_ADAPTER_VERSION),
            "languages": LANGUAGES,
            "media_types": ["text/plain", "text/html", "application/xhtml+xml", "application/epub+zip", "application/pdf"],
            // Current profile first, earlier ones after it; each lists only what it honours.
            "profiles": ENTRY_VERSIONS.map(|v| profile_for(id, v)),
        })
    })
    .collect::<Vec<_>>();
    json!({"wire_version":"1.2.0","adapter_id":"whisperbook-document","adapter_version":CURRENT_ADAPTER_VERSION,"operations":operations,"diagnostic":false})
}
/// Host-local controls. PDF output/pages and preparation blocks check cancellation.
pub struct ExecutionContext {
    pub store_path: std::path::PathBuf,
    pub cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub max_input_bytes: usize,
}
impl ExecutionContext {
    pub fn new(path: impl AsRef<Path>) -> Self {
        Self {
            store_path: path.as_ref().into(),
            cancelled: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            max_input_bytes: store::MAX_BYTES,
        }
    }
}
pub fn execute(invocation: &Invocation, store_path: impl AsRef<Path>) -> Vec<Event> {
    execute_with_context(invocation, &ExecutionContext::new(store_path))
}
pub fn execute_with_context(invocation: &Invocation, context: &ExecutionContext) -> Vec<Event> {
    execute_with_callbacks(invocation, context, &|| false, &|_| {})
}
/// Progress is delivered while work runs; the returned stream includes the same events.
pub fn execute_with_callbacks(
    invocation: &Invocation,
    context: &ExecutionContext,
    is_cancelled: &dyn Fn() -> bool,
    on_progress: &dyn Fn(&Event),
) -> Vec<Event> {
    let events = std::cell::RefCell::new(Vec::new());
    let cancelled =
        || context.cancelled.load(std::sync::atomic::Ordering::Relaxed) || is_cancelled();
    let progress = |p: control::Progress| {
        let event = Event {
            execution_id: invocation.execution_id.clone(),
            attempt_id: invocation.attempt_id.clone(),
            sequence: events.borrow().len() as u64,
            event_type: "progress".into(),
            done: Some(p.completed_pages as u64),
            total: Some(p.total_pages as u64),
            message: Some(format!(
                "PDF text extraction: {} / {} pages; {} UTF-8 bytes; batch {} pages / {} bytes",
                p.completed_pages, p.total_pages, p.extracted_bytes, p.batch_pages, p.batch_bytes
            )),
            artifact: None,
            result: None,
            error: None,
        };
        on_progress(&event);
        events.borrow_mut().push(event);
    };
    let result = if cancelled() {
        Err(Error::new("cancelled", "execution cancelled before work"))
    } else if invocation
        .request
        .input_artifacts
        .iter()
        .any(|r| r.byte_length > context.max_input_bytes as u64)
        || serde_json::to_vec(&invocation.request.payload)
            .map(|v| v.len() > context.max_input_bytes)
            .unwrap_or(true)
    {
        Err(Error::limit("host input limit exceeded"))
    } else {
        run(
            invocation,
            &context.store_path,
            &control::Control {
                cancelled: &cancelled,
                progress: &progress,
            },
        )
    };
    let result = if cancelled() {
        Err(Error::new(
            "cancelled",
            "execution cancelled at operation boundary",
        ))
    } else {
        result
    };
    let mut events = events.into_inner();
    let mut event = |kind: &str,
                     artifact: Option<ArtifactRef>,
                     result: Option<Value>,
                     error: Option<ErrorBody>| {
        events.push(Event {
            execution_id: invocation.execution_id.clone(),
            attempt_id: invocation.attempt_id.clone(),
            sequence: events.len() as u64,
            event_type: kind.into(),
            done: None,
            total: None,
            message: None,
            artifact,
            result,
            error,
        })
    };
    match result {
        Ok((refs, coverage)) => {
            for r in &refs {
                event("artifact", Some(r.clone()), None, None);
            }
            event(
                "completed",
                None,
                Some(
                    json!({"input_dependencies":invocation.request.input_artifacts,"output_refs":refs,"coverage":{"status":coverage},"implementation_provenance":{"adapter_id":"whisperbook-document","adapter_version":invocation.request.execution_profile.adapter_version,"execution_profile":invocation.request.execution_profile,"diagnostic":false},"quality_observations":[]}),
                ),
                None,
            )
        }
        Err(e) => event(
            if e.code == "cancelled" {
                "cancelled"
            } else {
                "failed"
            },
            None,
            None,
            Some(ErrorBody {
                code: e.code,
                message: e.message,
                retryable: false,
            }),
        ),
    }
    events
}
fn run(
    i: &Invocation,
    path: &Path,
    control: &control::Control<'_>,
) -> Result<(Vec<ArtifactRef>, String)> {
    let r = &i.request;
    if i.execution_id.is_empty() || i.attempt_id.is_empty() {
        return Err(Error::invalid(
            "execution and attempt identities must be nonempty",
        ));
    }
    if r.operation_version != 1 {
        return Err(Error::new(
            "unsupported_version",
            "operation version must be 1",
        ));
    }
    let p = &r.execution_profile;
    if p.profile_id != "default"
        || p.adapter_id != "whisperbook-document"
        || !ENTRY_VERSIONS.contains(&p.adapter_version.as_str())
        || !p.settings.is_empty()
        || !p.model_assets.is_empty()
    {
        return Err(Error::new(
            "unsupported_profile",
            "profile id/adapter/version/settings/model assets unsupported",
        ));
    }
    let honoured = entry_features(&r.operation_id, &p.adapter_version);
    if r.required_features
        .iter()
        .any(|f| !honoured.contains(&f.as_str()))
    {
        return Err(Error::new(
            "unsupported_feature",
            "required feature unsupported by the pinned profile entry",
        ));
    }
    // An artifact version the reader does not advertise is unsupported, decided from the
    // reference alone before any bytes are read.
    for (field, schema) in input_fields(&r.operation_id) {
        if let Some(reference) = r
            .payload
            .get(field)
            .and_then(|v| serde_json::from_value::<ArtifactRef>(v.clone()).ok())
            && !input_versions(&r.operation_id, schema).contains(&reference.schema_version)
        {
            return Err(Error::new(
                "unsupported_version",
                "artifact schema version is not advertised for this input",
            ));
        }
    }
    let store = store::Store::new(path, &r.input_artifacts);
    // Validate every grant, including unused and transitive declared bytes, before execution.
    for grant in &r.input_artifacts {
        store.read(grant)?;
    }
    let refs = match r.operation_id.as_str() {
        "document.capture" => {
            let p: Capture = serde_json::from_value(r.payload.clone())?;
            let bytes = match (p.content_utf8, p.content_artifact) {
                (Some(s), None) => s.into_bytes(),
                (None, Some(a)) => {
                    if a.schema_id != "whisperbook.source_bytes" {
                        return Err(Error::invalid(
                            "capture artifact must be whisperbook.source_bytes",
                        ));
                    }
                    if a.media_type != p.media_type {
                        return Err(Error::invalid("capture media type mismatch"));
                    }
                    store.read(&a)?
                }
                _ => {
                    return Err(Error::invalid(
                        "capture requires exactly one of content_utf8/content_artifact",
                    ));
                }
            };
            document::capture(&store, &bytes, &p.media_type, &p.source_name, &p.language)?
        }
        "document.extract" => {
            let p: Extract = serde_json::from_value(r.payload.clone())?;
            let options = document::ExtractOptions {
                line_layout: !BEFORE_LINE_LAYOUT
                    .contains(&r.execution_profile.adapter_version.as_str()),
            };
            document::extract_book_with(&store, &p.source_snapshot, options, control)?
        }
        "document.prepare" => {
            let p: Prepare = serde_json::from_value(r.payload.clone())?;
            let block_language = r
                .required_features
                .iter()
                .any(|f| f == BLOCK_LANGUAGE_FEATURE);
            let options = document::PrepareOptions {
                block_language,
                ascii_dash_dialogue: r.execution_profile.adapter_version != PRIOR_ADAPTER_VERSION,
                join_wrapped_lines: r.execution_profile.adapter_version != PRIOR_ADAPTER_VERSION,
                title_line: !BEFORE_TITLE_LINE
                    .contains(&r.execution_profile.adapter_version.as_str()),
                repeated_chapter_headings: !BEFORE_REPEATED_HEADINGS
                    .contains(&r.execution_profile.adapter_version.as_str()),
                nearby_running_lines: !BEFORE_NEARBY_RUNNING_LINES
                    .contains(&r.execution_profile.adapter_version.as_str()),
                layout_lines: !BEFORE_LINE_LAYOUT
                    .contains(&r.execution_profile.adapter_version.as_str()),
            };
            vec![document::prepare_with_control(
                &store,
                &p.raw_book,
                &p.language,
                options,
                control,
            )?]
        }
        "document.reconcile" => {
            let p: Reconcile = serde_json::from_value(r.payload.clone())?;
            vec![reconcile::reconcile(
                &store,
                &p.reading_book,
                &p.corrections,
                p.previous_reading_book.as_ref(),
            )?]
        }
        _ => {
            return Err(Error::new(
                "unsupported_operation",
                "operation is not implemented",
            ));
        }
    };
    let primary = refs.last().unwrap();
    let coverage = if matches!(
        r.operation_id.as_str(),
        "document.extract" | "document.prepare"
    ) {
        // Output is newly authored, so access it through an explicit temporary output grant.
        let output_store = store::Store::new(path, &refs);
        let v: Value = serde_json::from_slice(&output_store.read(primary)?)?;
        v["coverage"]["status"]
            .as_str()
            .unwrap_or("partial")
            .to_owned()
    } else {
        "complete".into()
    };
    Ok((refs, coverage))
}
pub fn execute_json(input: &str, path: impl AsRef<Path>) -> Result<String> {
    if input.len() > store::MAX_BYTES {
        return Err(Error::limit("invocation exceeds limit"));
    }
    let i: Invocation = serde_json::from_value(strict_json::parse(input)?)?;
    let mut output = String::new();
    for e in execute(&i, path) {
        output.push_str(&serde_json::to_string(&e)?);
        output.push('\n');
    }
    Ok(output)
}
fn into_ffi_cstring(result: std::thread::Result<Result<String>>) -> *mut std::ffi::c_char {
    const PANIC_JSON: &std::ffi::CStr = c"{\"error\":{\"code\":\"unavailable\",\"message\":\"processor panic\",\"retryable\":false}}\n";
    const NUL_JSON: &std::ffi::CStr = c"{\"error\":{\"code\":\"unavailable\",\"message\":\"response contains interior NUL\",\"retryable\":false}}\n";
    let cstring = match result {
        Ok(Ok(output)) => {
            std::ffi::CString::new(output).unwrap_or_else(|_| std::ffi::CString::from(NUL_JSON))
        }
        Ok(Err(error)) => std::panic::catch_unwind(|| {
            let output = format!(
                "{}\n",
                json!({"error":{"code":error.code,"message":error.message,"retryable":false}})
            );
            std::ffi::CString::new(output).unwrap_or_else(|_| std::ffi::CString::from(NUL_JSON))
        })
        .unwrap_or_else(|_| std::ffi::CString::from(PANIC_JSON)),
        Err(_) => std::ffi::CString::from(PANIC_JSON),
    };
    cstring.into_raw()
}
/// C adapter. Both arguments must be valid, NUL-terminated UTF-8 strings.
/// Returned memory belongs to this library and must be released with `wb_document_free`.
/// # Safety
/// Callers must supply valid pointers for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wb_document_call(
    store_path: *const std::ffi::c_char,
    invocation_json: *const std::ffi::c_char,
) -> *mut std::ffi::c_char {
    let result = std::panic::catch_unwind(|| {
        if store_path.is_null() || invocation_json.is_null() {
            return Err(Error::invalid("null C argument"));
        }
        // SAFETY: the caller promises valid NUL-terminated argument strings.
        let path = unsafe { std::ffi::CStr::from_ptr(store_path) }
            .to_str()
            .map_err(|_| Error::invalid("path is not UTF-8"))?;
        // SAFETY: same precondition as above.
        let input = unsafe { std::ffi::CStr::from_ptr(invocation_json) }
            .to_str()
            .map_err(|_| Error::invalid("invocation is not UTF-8"))?;
        execute_json(input, path)
    });
    into_ffi_cstring(result)
}
/// Optional synchronous host callbacks. Event bytes are borrowed without a trailing
/// newline; only progress is delivered. Returning nonzero from cancellation stops
/// cooperatively. Callbacks must not unwind and pointers are never retained.
pub type DocumentEventCallback =
    unsafe extern "C" fn(*mut std::ffi::c_void, *const std::ffi::c_char, usize);
pub type DocumentCancelCallback = unsafe extern "C" fn(*mut std::ffi::c_void) -> std::ffi::c_int;
/// # Safety
/// Arguments have the same requirements as `wb_document_call`. User data and
/// callbacks must remain valid until return; callbacks must not unwind.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wb_document_call_with_events(
    store_path: *const std::ffi::c_char,
    invocation_json: *const std::ffi::c_char,
    on_event: Option<DocumentEventCallback>,
    is_cancelled: Option<DocumentCancelCallback>,
    user: *mut std::ffi::c_void,
) -> *mut std::ffi::c_char {
    let result = std::panic::catch_unwind(|| -> Result<String> {
        if store_path.is_null() || invocation_json.is_null() {
            return Err(Error::invalid("null C argument"));
        }
        // SAFETY: caller supplies valid NUL-terminated buffers for this call.
        let path = unsafe { std::ffi::CStr::from_ptr(store_path) }
            .to_str()
            .map_err(|_| Error::invalid("path is not UTF-8"))?;
        // SAFETY: same caller guarantee as store_path.
        let input = unsafe { std::ffi::CStr::from_ptr(invocation_json) }
            .to_str()
            .map_err(|_| Error::invalid("invocation is not UTF-8"))?;
        if input.len() > store::MAX_BYTES {
            return Err(Error::limit("invocation exceeds limit"));
        }
        let invocation: Invocation = serde_json::from_value(strict_json::parse(input)?)?;
        let cancelled = || {
            is_cancelled.is_some_and(|callback| {
                // SAFETY: callback/user validity and no-unwind are caller requirements.
                unsafe { callback(user) != 0 }
            })
        };
        let progress = |event: &Event| {
            if let Some(callback) = on_event
                && let Ok(bytes) = serde_json::to_vec(event)
            {
                // SAFETY: bytes live for this synchronous callback only.
                unsafe { callback(user, bytes.as_ptr().cast(), bytes.len()) };
            }
        };
        let events = execute_with_callbacks(
            &invocation,
            &ExecutionContext::new(path),
            &cancelled,
            &progress,
        );
        let mut output = String::new();
        for event in events {
            output.push_str(&serde_json::to_string(&event)?);
            output.push('\n');
        }
        Ok(output)
    });
    into_ffi_cstring(result)
}
/// Release exactly one pointer returned by either document C entry point.
/// # Safety
/// Pointer must be null or an unreleased library-owned return pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wb_document_free(ptr: *mut std::ffi::c_char) {
    if !ptr.is_null() {
        // SAFETY: caller promises this allocation originated from `into_raw` above.
        drop(unsafe { std::ffi::CString::from_raw(ptr) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Profile, Request};

    #[test]
    fn rejects_unknown_execution_profile_id() {
        let dir = tempfile::tempdir().unwrap();
        for bad_id in ["", "custom", "DEFAULT"] {
            let invocation = Invocation {
                execution_id: "e".into(),
                attempt_id: "a".into(),
                request: Request {
                    operation_id: "document.capture".into(),
                    operation_version: 1,
                    payload: json!({
                        "content_utf8": "Hello.",
                        "media_type": "text/plain",
                        "source_name": "fixture",
                        "language": "en"
                    }),
                    input_artifacts: vec![],
                    required_features: vec![],
                    execution_profile: Profile {
                        profile_id: bad_id.into(),
                        adapter_id: "whisperbook-document".into(),
                        adapter_version: CURRENT_ADAPTER_VERSION.into(),
                        model_assets: vec![],
                        settings: Default::default(),
                    },
                },
            };
            let events = execute(&invocation, dir.path());
            let terminal = events.last().unwrap();
            assert_eq!(terminal.event_type, "failed", "profile_id={bad_id:?}");
            assert_eq!(
                terminal.error.as_ref().unwrap().code,
                "unsupported",
                "profile_id={bad_id:?}"
            );
        }
    }

    #[test]
    fn ffi_response_maps_panic_and_interior_nul_to_unavailable_without_unwinding() {
        let panic_err = std::panic::catch_unwind(|| -> Result<String> { panic!("boom") });
        let ptr = into_ffi_cstring(panic_err);
        assert!(!ptr.is_null());
        // SAFETY: `into_ffi_cstring` returned a valid NUL-terminated library allocation.
        let text = unsafe { std::ffi::CStr::from_ptr(ptr) }
            .to_str()
            .unwrap()
            .to_owned();
        // SAFETY: releasing library allocation exactly once.
        unsafe { wb_document_free(ptr) };
        let parsed: Value = serde_json::from_str(text.trim()).unwrap();
        assert_eq!(parsed["error"]["code"], "unavailable");
        assert_eq!(parsed["error"]["retryable"], false);

        let ptr = into_ffi_cstring(Ok(Ok("bad\0output".into())));
        assert!(!ptr.is_null());
        // SAFETY: `into_ffi_cstring` returned a valid NUL-terminated library allocation.
        let text = unsafe { std::ffi::CStr::from_ptr(ptr) }
            .to_str()
            .unwrap()
            .to_owned();
        // SAFETY: releasing library allocation exactly once.
        unsafe { wb_document_free(ptr) };
        let parsed: Value = serde_json::from_str(text.trim()).unwrap();
        assert_eq!(parsed["error"]["code"], "unavailable");
        assert_eq!(parsed["error"]["retryable"], false);
    }
}
