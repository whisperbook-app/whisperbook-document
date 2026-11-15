//! Host-local cooperative controls; never serialized into portable profiles.
use crate::{Error, Result};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct Progress {
    pub phase: &'static str,
    pub completed_pages: usize,
    pub total_pages: usize,
    pub extracted_bytes: usize,
    pub batch_pages: usize,
    pub batch_bytes: usize,
}
pub struct Control<'a> {
    pub cancelled: &'a dyn Fn() -> bool,
    pub progress: &'a dyn Fn(Progress),
}
impl Control<'_> {
    pub fn none() -> Self {
        Self {
            cancelled: &never_cancelled,
            progress: &ignore_progress,
        }
    }
    pub fn check(&self) -> Result<()> {
        if (self.cancelled)() {
            Err(Error::new("cancelled", "document execution cancelled"))
        } else {
            Ok(())
        }
    }
}
fn never_cancelled() -> bool {
    false
}
fn ignore_progress(_: Progress) {}
