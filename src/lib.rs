//! Independent Whisperbook document processor. Portable requests never carry filesystem paths.
pub mod document;
pub mod extract;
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
pub fn describe() -> Value {
    let profile = json!({"profile_id":"default","adapter_id":"whisperbook-document","adapter_version":env!("CARGO_PKG_VERSION"),"model_assets":[],"settings":{}});
    let operations=[("document.capture",vec![],"source_snapshot"),("document.extract",vec!["source_snapshot"],"raw_book"),("document.prepare",vec!["raw_book"],"reading_book"),("document.reconcile",vec!["reading_book","corrections"],"reconciliation")].into_iter().map(|(id,inputs,output)|json!({"operation_id":id,"operation_versions":[1],"input_schema_versions":inputs.into_iter().map(|name|json!({"schema_id":format!("whisperbook.{name}"),"versions":[1]})).collect::<Vec<_>>(),"output_schema_versions":if matches!(id,"document.capture"|"document.extract"){vec![json!({"schema_id":"whisperbook.source_bytes","versions":[1]}),json!({"schema_id":format!("whisperbook.{output}"),"versions":[1]})]}else{vec![json!({"schema_id":format!("whisperbook.{output}"),"versions":[1]})]},"features":["document.capture.artifact","document.epub.spine","document.pdf.text","document.html.snapshot","document.source_map"],"languages":["en","fr"],"media_types":["text/plain","text/html","application/xhtml+xml","application/epub+zip","application/pdf"],"profiles":[profile]})).collect::<Vec<_>>();
    json!({"wire_version":"1.0.0","adapter_id":"whisperbook-document","adapter_version":env!("CARGO_PKG_VERSION"),"operations":operations,"diagnostic":false})
}
/// Host-local execution controls. Cancellation is checked at operation boundaries.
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
    let mut events = Vec::new();
    let cancelled = || context.cancelled.load(std::sync::atomic::Ordering::Relaxed);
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
        run(invocation, &context.store_path)
    };
    let result = if cancelled() {
        Err(Error::new(
            "cancelled",
            "execution cancelled at operation boundary",
        ))
    } else {
        result
    };
    let mut event = |kind: &str,
                     artifact: Option<ArtifactRef>,
                     result: Option<Value>,
                     error: Option<ErrorBody>| {
        events.push(Event {
            execution_id: invocation.execution_id.clone(),
            attempt_id: invocation.attempt_id.clone(),
            sequence: events.len() as u64,
            event_type: kind.into(),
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
                    json!({"input_dependencies":invocation.request.input_artifacts,"output_refs":refs,"coverage":{"status":coverage},"implementation_provenance":{"adapter_id":"whisperbook-document","adapter_version":env!("CARGO_PKG_VERSION"),"execution_profile":invocation.request.execution_profile,"diagnostic":false},"quality_observations":[]}),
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
fn run(i: &Invocation, path: &Path) -> Result<(Vec<ArtifactRef>, String)> {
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
    if p.adapter_id != "whisperbook-document"
        || p.adapter_version != env!("CARGO_PKG_VERSION")
        || !p.settings.is_empty()
        || !p.model_assets.is_empty()
    {
        return Err(Error::new(
            "unsupported_profile",
            "profile adapter/version/settings/model assets unsupported",
        ));
    }
    const FEATURES: &[&str] = &[
        "document.capture.artifact",
        "document.epub.spine",
        "document.pdf.text",
        "document.html.snapshot",
        "document.source_map",
    ];
    if r.required_features
        .iter()
        .any(|f| !FEATURES.contains(&f.as_str()))
    {
        return Err(Error::new(
            "unsupported_feature",
            "required feature unsupported",
        ));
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
            document::extract_book(&store, &p.source_snapshot)?
        }
        "document.prepare" => {
            let p: Prepare = serde_json::from_value(r.payload.clone())?;
            vec![document::prepare(&store, &p.raw_book, &p.language)?]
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
    let output=match result{Ok(Ok(s))=>s,Ok(Err(e))=>format!("{}\n",json!({"error":{"code":e.code,"message":e.message,"retryable":false}})),Err(_)=>"{\"error\":{\"code\":\"internal_error\",\"message\":\"processor panic\",\"retryable\":false}}\n".into()};
    std::ffi::CString::new(output).unwrap().into_raw()
}
/// Release exactly one pointer returned by `wb_document_call`.
/// # Safety
/// Pointer must be null or an unreleased library-owned return pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wb_document_free(ptr: *mut std::ffi::c_char) {
    if !ptr.is_null() {
        // SAFETY: caller promises this allocation originated from `into_raw` above.
        drop(unsafe { std::ffi::CString::from_raw(ptr) });
    }
}
