//! macOS capture with ScreenCaptureKit, for macOS 15 and newer.
//!
//! Written without a Mac and little used on one yet. What is assumed about the system is marked UNVERIFIED, and
//! docs/MACOS.md says how to check it.

mod audio;
mod video;

use crate::{
    CaptureBackend, CaptureConfig, CaptureError, EventSink, Flow, Mode, Result, TrackSummary, mp4,
    pipeline_error, recover,
};
use apple_cf::cg::Display;
use ew_types::clock;
use ew_types::control::Status;
use screencapturekit::cm::CMClock;
use screencapturekit::error::SCStreamErrorCode;
use screencapturekit::prelude::*;
use std::path::Path;
use std::sync::Arc;

#[derive(Default)]
pub struct MacCapture {
    active: Option<Active>,
}

enum Active {
    Audio(Box<audio::AudioCapture>),
    Video(Box<video::VideoCapture>),
}

impl CaptureBackend for MacCapture {
    fn start(&mut self, config: CaptureConfig, sink: Arc<dyn EventSink>) -> Result<()> {
        if self.active.is_some() {
            return Err(pipeline_error("already started"));
        }
        // A program without windows is not connected to the window server yet, and ScreenCaptureKit then ends the
        // process with CGS_REQUIRE_INIT. Asking for the main display connects it.
        let _ = Display::main().id();
        self.active = Some(match config.mode {
            Mode::Audio(c) => Active::Audio(Box::new(audio::AudioCapture::start(
                config.meeting,
                c,
                sink,
            )?)),
            Mode::Video(c) => Active::Video(Box::new(video::VideoCapture::start(
                config.meeting,
                c,
                sink,
            )?)),
        });
        Ok(())
    }

    fn poll(&mut self) -> Result<Flow> {
        match &mut self.active {
            Some(Active::Audio(a)) => Ok(a.poll()),
            Some(Active::Video(v)) => v.poll(),
            None => Ok(Flow::Ended),
        }
    }

    fn stop(&mut self) -> Vec<TrackSummary> {
        match self.active.take() {
            Some(Active::Audio(a)) => a.stop(),
            Some(Active::Video(v)) => v.stop(),
            None => Vec::new(),
        }
    }

    fn mute_mic(&mut self, muted: bool) -> Result<()> {
        match &mut self.active {
            Some(Active::Audio(a)) => {
                a.mute(muted);
                Ok(())
            }
            _ => Err(pipeline_error("this recorder has no microphone")),
        }
    }

    fn is_opening(&self) -> bool {
        matches!(&self.active, Some(Active::Audio(a)) if a.is_opening())
    }

    fn status(&self) -> Status {
        match &self.active {
            Some(Active::Audio(a)) => a.status(),
            Some(Active::Video(v)) => v.status(),
            None => Status::default(),
        }
    }
}

/// Make the playback files of a meeting and remove the recordings that they fully replace. Safe to repeat.
pub fn recover_video(meeting: &Path, sink: &dyn EventSink) -> Result<usize> {
    recover::recover(meeting, sink, mp4::remux, mp4::same)
}

/// Not implemented here: it never tells of any app, so the question whether to record does not come.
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

/// Tell a missing permission from other failures, because trying again does not help with it. Errors at the start
/// come as text. UNVERIFIED: the wording, from other people's reports; the text of the system may be translated.
fn failure(e: SCError) -> CaptureError {
    let text = e.to_string();
    let declined = matches!(e.stream_error_code(), Some(SCStreamErrorCode::UserDeclined))
        || matches!(e, SCError::PermissionDenied(_))
        || ["TCC", "-3801", "declined"]
            .iter()
            .any(|w| text.contains(w));
    if declined {
        CaptureError::Permission(text)
    } else {
        pipeline_error(text)
    }
}

/// The display to record from: the one with this number, or the main one, whose corner is the origin. Sound needs
/// one as well, although it does not depend on it.
fn display(id: Option<u32>) -> Result<SCDisplay> {
    // Needs the permission for the screen. UNVERIFIED: without it, this shows the question of the system and fails.
    let displays = SCShareableContent::get().map_err(failure)?.displays();
    let found = match id {
        Some(id) => displays.into_iter().find(|d| d.display_id() == id),
        None => {
            let main = displays
                .iter()
                .position(|d| d.frame().origin.x == 0.0 && d.frame().origin.y == 0.0);
            displays.into_iter().nth(main.unwrap_or(0))
        }
    };
    found.ok_or_else(|| {
        pipeline_error(match id {
            Some(_) => "no such display",
            // What the system gives while the screen is locked or asleep: an empty list.
            None => "no display: the screen is locked or asleep; unlock it and try again",
        })
    })
}

/// The time of a sample on our clock. ScreenCaptureKit uses the host clock, which stands still while the computer
/// sleeps, and ours does not. So only the age of the sample is taken from it.
fn mono_at(pts: CMTime) -> u64 {
    let now = clock::mono_ns();
    let host = CMClock::host_time_clock().time().as_seconds();
    let age = match (host, pts.as_seconds()) {
        (Some(host), Some(pts)) => host - pts,
        _ => 0.0,
    };
    // Anything else would not be a time on the host clock.
    let age = if (-1.0..60.0).contains(&age) {
        age
    } else {
        0.0
    };
    now.saturating_add_signed((-age * 1e9) as i64)
}
