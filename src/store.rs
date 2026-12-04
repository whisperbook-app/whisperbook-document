use crate::{Error, Result, protocol::ArtifactRef};
use serde::{Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
static SERIAL: AtomicU64 = AtomicU64::new(0);
pub const MAX_BYTES: usize = 32 * 1024 * 1024;
pub fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
pub struct Store {
    root: PathBuf,
    grants: HashSet<ArtifactRef>,
    reads: std::sync::atomic::AtomicUsize,
    read_bytes: std::sync::atomic::AtomicUsize,
    verified: Mutex<HashSet<ArtifactRef>>,
}
impl Store {
    pub fn new(path: impl AsRef<Path>, grants: &[ArtifactRef]) -> Self {
        Self {
            root: path.as_ref().into(),
            grants: grants.iter().cloned().collect(),
            reads: std::sync::atomic::AtomicUsize::new(0),
            read_bytes: std::sync::atomic::AtomicUsize::new(0),
            verified: Mutex::new(HashSet::new()),
        }
    }
    pub fn read(&self, r: &ArtifactRef) -> Result<Vec<u8>> {
        if !self.grants.contains(r) {
            return Err(Error::new(
                "artifact_access_denied",
                "artifact is not explicitly declared",
            ));
        }
        validate_ref(r)?;
        if self.reads.fetch_add(1, Ordering::Relaxed) >= 4096
            || self
                .read_bytes
                .fetch_add(r.byte_length as usize, Ordering::Relaxed)
                .saturating_add(r.byte_length as usize)
                > 128 * 1024 * 1024
        {
            return Err(Error::limit("artifact read budget exceeded"));
        }
        let objects = self.root.join("objects");
        if fs::symlink_metadata(&objects)?.file_type().is_symlink() {
            return Err(Error::invalid("objects directory cannot be a symlink"));
        }
        let path = objects.join(&r.sha256);
        let mut bytes = Vec::new();
        open_regular_nofollow(&path)?
            .take((MAX_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_BYTES {
            return Err(Error::limit("artifact exceeds 32 MiB"));
        }
        if bytes.len() as u64 != r.byte_length || digest(&bytes) != r.sha256 {
            return Err(Error::new(
                "invalid_artifact",
                "artifact hash or length mismatch",
            ));
        }
        Ok(bytes)
    }
    /// Read a JSON artifact this operation understands at version 1 only.
    pub fn json<T: DeserializeOwned>(&self, r: &ArtifactRef, schema: &str) -> Result<T> {
        self.json_versions(r, schema, &[1])
    }
    /// Read a JSON artifact whose version is one of `accepted`. Each reader names the
    /// versions it understands; nothing widens by default.
    pub fn json_versions<T: DeserializeOwned>(
        &self,
        r: &ArtifactRef,
        schema: &str,
        accepted: &[u32],
    ) -> Result<T> {
        if r.schema_id != schema || r.media_type != "application/json" {
            return Err(Error::invalid("unexpected artifact type"));
        }
        if !accepted.contains(&r.schema_version) {
            // Newer artifact versions (e.g. a version-2 reading_book) are well formed but not
            // understood by this reader; the contract requires a typed unsupported error.
            return Err(Error::new(
                "unsupported_version",
                "artifact schema version is not supported by this operation",
            ));
        }
        let bytes = self.read(r)?;
        let v: serde_json::Value = serde_json::from_slice(&bytes)?;
        if serde_jcs::to_vec(&v)? != bytes {
            return Err(Error::new(
                "invalid_artifact",
                "JSON artifact must use RFC8785 canonical bytes",
            ));
        }
        if v["schema_id"] != schema || v["schema_version"] != r.schema_version {
            return Err(Error::new(
                "invalid_artifact",
                "JSON schema envelope mismatch",
            ));
        }
        let mut visited = HashSet::new();
        visited.insert(r.clone());
        self.verify_dependencies(&v, 0, &mut visited)?;
        self.verified
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(r.clone());
        Ok(serde_json::from_value(v)?)
    }
    fn verify_dependencies(
        &self,
        v: &serde_json::Value,
        depth: usize,
        visited: &mut HashSet<ArtifactRef>,
    ) -> Result<()> {
        if depth > 64 {
            return Err(Error::limit("JSON nesting exceeds limit"));
        }
        match v {
            serde_json::Value::Object(m)
                if m.contains_key("sha256") && m.contains_key("byte_length") =>
            {
                let r: ArtifactRef = serde_json::from_value(v.clone())?;
                if visited.contains(&r)
                    || self
                        .verified
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .contains(&r)
                {
                    return Ok(());
                }
                let bytes = self.read(&r)?;
                if r.media_type == "application/json" {
                    let child: serde_json::Value = serde_json::from_slice(&bytes)?;
                    if serde_jcs::to_vec(&child)? != bytes
                        || child["schema_id"] != r.schema_id
                        || child["schema_version"] != r.schema_version
                    {
                        return Err(Error::new(
                            "invalid_artifact",
                            "transitive JSON envelope or canonical bytes invalid",
                        ));
                    }
                    visited.insert(r.clone());
                    self.verify_dependencies(&child, depth + 1, visited)?;
                } else {
                    visited.insert(r.clone());
                }
                self.verified
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(r);
            }
            serde_json::Value::Object(m) => {
                for x in m.values() {
                    self.verify_dependencies(x, depth + 1, visited)?
                }
            }
            serde_json::Value::Array(a) => {
                for x in a {
                    self.verify_dependencies(x, depth + 1, visited)?
                }
            }
            _ => {}
        }
        Ok(())
    }
    pub fn write(&self, schema: &str, media: &str, bytes: &[u8]) -> Result<ArtifactRef> {
        self.write_versioned(schema, 1, media, bytes)
    }
    pub fn write_versioned(
        &self,
        schema: &str,
        version: u32,
        media: &str,
        bytes: &[u8],
    ) -> Result<ArtifactRef> {
        if bytes.len() > MAX_BYTES {
            return Err(Error::limit("output exceeds 32 MiB"));
        }
        let r = ArtifactRef {
            schema_id: schema.into(),
            schema_version: version,
            sha256: digest(bytes),
            media_type: media.into(),
            byte_length: bytes.len() as u64,
        };
        let objects = self.root.join("objects");
        fs::create_dir_all(&objects)?;
        if !fs::symlink_metadata(&objects)?.file_type().is_dir() {
            return Err(Error::invalid("objects directory must be a directory"));
        }
        let dest = objects.join(&r.sha256);
        match fs::symlink_metadata(&dest) {
            Ok(_) => {
                if !existing_matches(&dest, bytes)? {
                    return Err(Error::new("digest_collision", "existing digest differs"));
                }
                return Ok(r);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let tmp = objects.join(format!(
            ".tmp-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        let result = (|| -> Result<()> {
            let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
            f.write_all(bytes)?;
            f.sync_all()?;
            match commit_no_replace(&tmp, &dest) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    if !existing_matches(&dest, bytes)? {
                        return Err(Error::new("digest_collision", "existing digest differs"));
                    }
                }
                Err(e) => return Err(e.into()),
            };
            open_dir_nofollow(&objects)?.sync_all()?;
            Ok(())
        })();
        let _ = fs::remove_file(tmp);
        result?;
        Ok(r)
    }
    pub fn write_json<T: Serialize>(&self, schema: &str, value: &T) -> Result<ArtifactRef> {
        self.write_json_versioned(schema, 1, value)
    }
    pub fn write_json_versioned<T: Serialize>(
        &self,
        schema: &str,
        version: u32,
        value: &T,
    ) -> Result<ArtifactRef> {
        // JCS buffers sorted object values internally. Reject oversized JSON via
        // a nonallocating serialization pass before asking JCS to allocate it.
        let mut counter = JsonBudget {
            length: 0,
            attempted: 0,
        };
        if let Err(error) = serde_json::to_writer(&mut counter, value) {
            if counter.attempted > MAX_BYTES {
                return Err(Error::limit(&format!(
                    "{} JSON requires at least {} bytes; limit {}",
                    schema, counter.attempted, MAX_BYTES
                )));
            }
            return Err(error.into());
        }
        let mut output = JsonOutput {
            bytes: Vec::new(),
            attempted: 0,
        };
        if let Err(error) = serde_jcs::to_writer(&mut output, value) {
            if output.attempted > MAX_BYTES {
                return Err(Error::limit(&format!(
                    "{} canonical JSON requires at least {} bytes; limit {}",
                    schema, output.attempted, MAX_BYTES
                )));
            }
            return Err(error.into());
        }
        self.write_versioned(schema, version, "application/json", &output.bytes)
    }
}
pub fn validate_ref(r: &ArtifactRef) -> Result<()> {
    // Structural check first. Which versions an operation understands is decided by the
    // operation's advertised inputs and by `Store::json`; a version no reader here knows
    // (anything but 1, or 2 for the block-language reading_book) is unsupported, not malformed.
    if r.sha256.len() != 64
        || !r
            .sha256
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(Error::invalid("invalid artifact reference"));
    }
    let known_version = r.schema_version == 1
        || (r.schema_version == 2 && r.schema_id == "whisperbook.reading_book");
    if !known_version {
        return Err(Error::new(
            "unsupported_version",
            "artifact schema version is not supported",
        ));
    }
    if r.byte_length > MAX_BYTES as u64 {
        return Err(Error::limit("artifact exceeds 32 MiB"));
    }
    Ok(())
}

#[cfg(not(any(target_os = "android", target_os = "linux")))]
fn commit_no_replace(tmp: &Path, dest: &Path) -> std::io::Result<()> {
    fs::hard_link(tmp, dest)
}
#[cfg(any(target_os = "android", target_os = "linux"))]
fn commit_no_replace(tmp: &Path, dest: &Path) -> std::io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let tmp = CString::new(tmp.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "NUL in store path"))?;
    let dest = CString::new(dest.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "NUL in store path"))?;
    // SAFETY: both path buffers are valid NUL-terminated strings. The kernel
    // atomically renames only when destination is absent; no overwrite fallback.
    let status = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            tmp.as_ptr(),
            libc::AT_FDCWD,
            dest.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

fn open_regular_nofollow(path: &Path) -> Result<fs::File> {
    if !fs::symlink_metadata(path)?.file_type().is_file() {
        return Err(Error::invalid("artifact must be a regular file"));
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let file = opts.open(path).map_err(|e| {
        #[cfg(unix)]
        if e.raw_os_error() == Some(libc::ELOOP) {
            return Error::invalid("artifact must be a regular file");
        }
        Error::from(e)
    })?;
    if !file.metadata()?.file_type().is_file() {
        return Err(Error::invalid("artifact must be a regular file"));
    }
    Ok(file)
}

fn open_dir_nofollow(path: &Path) -> Result<fs::File> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let file = opts.open(path).map_err(|e| {
        #[cfg(unix)]
        if e.raw_os_error() == Some(libc::ELOOP) {
            return Error::invalid("objects directory must be a directory");
        }
        Error::from(e)
    })?;
    if !file.metadata()?.file_type().is_dir() {
        return Err(Error::invalid("objects directory must be a directory"));
    }
    Ok(file)
}

fn existing_matches(path: &Path, expected: &[u8]) -> Result<bool> {
    let file = open_regular_nofollow(path)?;
    if file.metadata()?.len() != expected.len() as u64 {
        return Ok(false);
    }
    let mut actual = Vec::new();
    file.take(expected.len() as u64 + 1)
        .read_to_end(&mut actual)?;
    Ok(actual == expected)
}

struct JsonBudget {
    length: usize,
    attempted: usize,
}
impl Write for JsonBudget {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.attempted = self.length.saturating_add(bytes.len());
        if self.attempted > MAX_BYTES {
            return Err(std::io::Error::other("JSON byte budget exceeded"));
        }
        self.length = self.attempted;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
struct JsonOutput {
    bytes: Vec<u8>,
    attempted: usize,
}
impl Write for JsonOutput {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.attempted = self.bytes.len().saturating_add(bytes.len());
        if self.attempted > MAX_BYTES {
            return Err(std::io::Error::other("canonical JSON byte budget exceeded"));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
