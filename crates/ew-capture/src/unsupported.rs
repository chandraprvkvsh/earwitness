use crate::{CaptureBackend, CaptureConfig, CaptureError, EventSink, Flow, Result, TrackSummary};
use ew_types::control::Status;
use std::path::Path;
use std::sync::Arc;

/// Placeholder for systems without a capture backend.
#[derive(Debug, Default)]
pub struct UnsupportedCapture;

impl CaptureBackend for UnsupportedCapture {
    fn start(&mut self, _: CaptureConfig, _: Arc<dyn EventSink>) -> Result<()> {
        Err(CaptureError::Unsupported)
    }
    fn poll(&mut self) -> Result<Flow> {
        Err(CaptureError::Unsupported)
    }
    fn stop(&mut self) -> Vec<TrackSummary> {
        Vec::new()
    }
    fn mute_mic(&mut self, _: bool) -> Result<()> {
        Err(CaptureError::Unsupported)
    }
    fn status(&self) -> Status {
        Status::default()
    }
}

pub fn recover_video(_: &Path, _: &dyn EventSink) -> Result<usize> {
    Err(CaptureError::Unsupported)
}

/// Not implemented here: it never tells of any app.
pub struct MicWatcher;

impl MicWatcher {
    pub fn available() -> bool {
        false
    }

    pub fn start(_changed: impl FnMut(Vec<crate::MicApp>) + Send + 'static) -> Self {
        Self
    }

    pub fn stop(&self) {}
}
