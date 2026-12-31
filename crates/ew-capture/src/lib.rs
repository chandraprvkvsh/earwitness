//! Audio and screen capture behind one trait. Linux and macOS are implemented; other systems compile and
//! report so.

use ew_types::control::Status;
use ew_types::{Event, Track};
use std::path::PathBuf;
use std::sync::Arc;

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod disk;
// No system calls in these, so they are tested on every system.
#[cfg(any(test, target_os = "macos"))]
mod flac;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(test, target_os = "macos"))]
mod mp4;
#[cfg(any(test, target_os = "macos"))]
mod pcm;
#[cfg(any(test, target_os = "linux", target_os = "macos"))]
mod recent;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod recover;
pub mod route;
#[cfg(any(test, target_os = "macos"))]
mod screen;
#[cfg(any(test, target_os = "macos"))]
mod track;
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod unsupported;

#[cfg(target_os = "linux")]
pub use linux::{LinuxCapture as PlatformCapture, MicWatcher, recover_video};
#[cfg(target_os = "macos")]
pub use macos::{MacCapture as PlatformCapture, MicWatcher, recover_video};
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub use unsupported::{MicWatcher, UnsupportedCapture as PlatformCapture, recover_video};

#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error("capture is not supported on this system yet")]
    Unsupported,
    #[error("the screen share request was declined")]
    ShareDeclined,
    /// macOS did not let us record. The user must allow it in the settings.
    #[error(
        "macOS does not allow recording ({0}). Allow it in System Settings, Privacy & Security, under Screen & System \
         Audio Recording and under Microphone, for the app that this was started from. Then quit that app and open \
         it again"
    )]
    Permission(String),
    #[error("screen share portal: {0}")]
    Portal(String),
    #[error("media pipeline: {0}")]
    Pipeline(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

#[allow(dead_code, reason = "not used where capture is not supported")]
fn pipeline_error(e: impl std::fmt::Display) -> CaptureError {
    CaptureError::Pipeline(e.to_string())
}

pub type Result<T> = std::result::Result<T, CaptureError>;

/// Receives events in the order they happen. Called from capture threads.
pub trait EventSink: Send + Sync {
    fn emit(&self, event: Event);
}

impl<F: Fn(Event) + Send + Sync> EventSink for F {
    fn emit(&self, event: Event) {
        self(event);
    }
}

/// Another program that uses a microphone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MicApp {
    /// The same for all streams of a program.
    pub key: String,
    pub name: String,
    /// It also plays sound now, as a call does and a dictation tool does not.
    pub plays: bool,
}

#[derive(Debug, Clone)]
pub struct CaptureConfig {
    /// Meeting directory. Files go to new `parts/NNN` entries below it.
    pub meeting: PathBuf,
    pub mode: Mode,
}

#[derive(Debug, Clone)]
pub enum Mode {
    Audio(AudioConfig),
    Video(VideoConfig),
}

#[derive(Debug, Clone)]
pub struct AudioConfig {
    /// Start with the microphone muted.
    pub muted: bool,
    /// Warn when a track has been silent for this long.
    pub silence_s: u64,
}

#[derive(Debug, Clone)]
pub struct VideoConfig {
    pub source: VideoSource,
    pub encoder: Encoder,
}

#[derive(Debug, Clone)]
pub enum VideoSource {
    /// Ask the user through the desktop portal. The token file lets a restarted recorder skip the dialog. On macOS,
    /// which has no such dialog, the main display.
    Portal { token_file: PathBuf },
    /// A display by its number, on macOS.
    Display(u32),
    /// An existing PipeWire video node, without the portal. For tests.
    PipeWire { node: String },
    /// A generated picture, for tests.
    Test(TestPicture),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestPicture {
    /// A moving ball.
    Ball,
    /// White during the first half of every even second on the monotonic clock, otherwise black.
    Flash,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoder {
    X264,
    /// NVIDIA hardware encoder. Falls back to x264 if it cannot start.
    Nvenc,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackSummary {
    pub track: Track,
    pub part: u32,
    pub path: PathBuf,
    pub duration_ms: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Running,
    /// Capture ended by itself (share stopped by the user, or disk almost full). Call `stop`.
    Ended,
}

pub trait CaptureBackend {
    fn start(&mut self, config: CaptureConfig, sink: Arc<dyn EventSink>) -> Result<()>;
    /// Handle pending work. Call several times per second.
    fn poll(&mut self) -> Result<Flow>;
    /// Close all files properly and report the tracks that were open.
    fn stop(&mut self) -> Vec<TrackSummary>;
    fn mute_mic(&mut self, muted: bool) -> Result<()>;
    /// Whether a track is being opened that may wait for the user, who looks at a question of the system.
    fn is_opening(&self) -> bool {
        false
    }
    fn status(&self) -> Status;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_permission_is_recognised_by_its_words() {
        let said = CaptureError::Permission("declined".into()).to_string();
        assert!(said.starts_with(ew_types::control::NOT_ALLOWED), "{said}");
    }
}
