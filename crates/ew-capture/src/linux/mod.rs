//! Linux capture with GStreamer: PulseAudio protocol for sound, desktop portal and PipeWire for the screen.

mod audio;
mod portal;
mod pulse;
pub use pulse::MicWatcher;
mod remux;
mod video;

use crate::{
    CaptureBackend, CaptureConfig, CaptureError, EventSink, Flow, Mode, Result, TrackSummary,
    pipeline_error,
};
use ew_types::control::Status;
use gstreamer as gst;
use gstreamer::prelude::*;
use std::sync::Arc;

pub use remux::recover_video;

#[derive(Default)]
pub struct LinuxCapture {
    active: Option<Active>,
}

enum Active {
    Audio(Box<audio::AudioCapture>),
    Video(Box<video::VideoCapture>),
}

impl CaptureBackend for LinuxCapture {
    fn start(&mut self, config: CaptureConfig, sink: Arc<dyn EventSink>) -> Result<()> {
        if self.active.is_some() {
            return Err(CaptureError::Pipeline("already started".into()));
        }
        gst::init().map_err(|e| CaptureError::Pipeline(e.to_string()))?;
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
            Some(Active::Audio(a)) => {
                a.poll();
                Ok(Flow::Running)
            }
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
            _ => Err(CaptureError::Pipeline(
                "this recorder has no microphone".into(),
            )),
        }
    }

    fn status(&self) -> Status {
        match &self.active {
            Some(Active::Audio(a)) => a.status(),
            Some(Active::Video(v)) => v.status(),
            None => Status::default(),
        }
    }
}

fn parse(description: &str) -> Result<gst::Pipeline> {
    gst::parse::launch(description)
        .map_err(pipeline_error)?
        .downcast()
        .map_err(|_| pipeline_error("not a pipeline"))
}

fn element(pipeline: &gst::Pipeline, name: &str) -> Result<gst::Element> {
    pipeline
        .by_name(name)
        .ok_or_else(|| pipeline_error(format!("no element {name}")))
}

/// Start on the monotonic clock and return the time that will be zero in the file.
fn play(pipeline: &gst::Pipeline) -> Result<u64> {
    let clock = gst::SystemClock::obtain();
    pipeline.use_clock(Some(&clock));
    let base = clock.time();
    pipeline.set_start_time(gst::ClockTime::NONE);
    pipeline.set_base_time(base);
    if pipeline.set_state(gst::State::Playing).is_err() {
        let message = next_error(pipeline).unwrap_or_else(|| "could not start".into());
        let _ = pipeline.set_state(gst::State::Null);
        return Err(CaptureError::Pipeline(message));
    }
    Ok(base.nseconds())
}

fn describe(err: &gst::message::Error) -> String {
    let element = err.src().map(|s| s.name().to_string()).unwrap_or_default();
    format!("{element}: {}", err.error())
}

fn next_error(pipeline: &gst::Pipeline) -> Option<String> {
    let msg = pipeline.bus()?.pop_filtered(&[gst::MessageType::Error])?;
    match msg.view() {
        gst::MessageView::Error(e) => Some(describe(e)),
        _ => None,
    }
}

/// End the stream so that the muxer or encoder can finish the file, then shut down.
fn finish(pipeline: &gst::Pipeline) {
    pipeline.send_event(gst::event::Eos::new());
    if let Some(bus) = pipeline.bus() {
        bus.timed_pop_filtered(
            gst::ClockTime::from_seconds(10),
            &[gst::MessageType::Eos, gst::MessageType::Error],
        );
    }
    let _ = pipeline.set_state(gst::State::Null);
}
