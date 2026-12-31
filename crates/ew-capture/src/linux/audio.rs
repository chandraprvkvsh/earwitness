//! Two independent tracks: the microphone and what the computer plays. Each is its own pipeline, so that a
//! missing microphone cannot stop the other track.

use super::{describe, element, finish, parse, play, pulse::DeviceWatcher};
use crate::disk::{Syncer, file_size};
use crate::recent::Recent;
use crate::{AudioConfig, EventSink, Result, TrackSummary};
use ew_types::control::{Status, TrackStatus};
use ew_types::{Event, Track, paths};
use gstreamer as gst;
use gstreamer::prelude::*;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Peaks below this count as silence. A dead device gives exact zeros; a quiet room is louder than this.
const SILENCE_DB: f64 = -70.0;
/// A track without any data for this long is restarted.
const STALLED: Duration = Duration::from_secs(5);
const RETRY_MAX: Duration = Duration::from_secs(5);

pub struct AudioCapture {
    tracks: [TrackState; 2],
    devices: DeviceWatcher,
    muted: bool,
    silence: Duration,
}

struct TrackState {
    track: Track,
    meeting: PathBuf,
    sink: Arc<dyn EventSink>,
    running: Option<Running>,
    retry_at: Instant,
    retry_wait: Duration,
    /// The failure was reported; stay quiet until the track works again.
    failed: bool,
    loud_at: Instant,
    silent: bool,
}

struct Running {
    pipeline: gst::Pipeline,
    volume: gst::Element,
    rate: gst::Element,
    part: u32,
    path: PathBuf,
    start_mono_ns: u64,
    data_at: Instant,
    recorded_ms: u64,
    peak_db: Option<f64>,
    recent: Recent,
    _syncer: Syncer,
}

impl AudioCapture {
    pub fn start(meeting: PathBuf, config: AudioConfig, sink: Arc<dyn EventSink>) -> Result<Self> {
        let now = Instant::now();
        let track = |track| TrackState {
            track,
            meeting: meeting.clone(),
            sink: sink.clone(),
            running: None,
            retry_at: now,
            retry_wait: Duration::from_millis(500),
            failed: false,
            loud_at: now,
            silent: false,
        };
        let mut capture = Self {
            tracks: [track(Track::Mic), track(Track::Remote)],
            devices: DeviceWatcher::start(sink.clone()),
            muted: config.muted,
            silence: Duration::from_secs(config.silence_s),
        };
        for t in &mut capture.tracks {
            t.open(capture.muted);
        }
        Ok(capture)
    }

    pub fn poll(&mut self) {
        for t in &mut self.tracks {
            t.poll(self.muted, self.silence);
        }
        self.devices
            .set_remote_silence(self.tracks[1].loud_at.elapsed());
    }

    pub fn mute(&mut self, muted: bool) {
        self.muted = muted;
        let mic = &mut self.tracks[0];
        if let Some(r) = &mic.running {
            r.volume.set_property("mute", muted);
        }
        // Silence while muted is intended, so start counting again.
        mic.loud_at = Instant::now();
    }

    pub fn status(&self) -> Status {
        let mut status = Status {
            mic_muted: self.muted,
            ..Status::default()
        };
        for t in &self.tracks {
            let name = t.track.as_str();
            match &t.running {
                Some(r) if r.recorded_ms > 0 => status.tracks.push(TrackStatus {
                    track: t.track,
                    part: r.part,
                    recorded_ms: r.recorded_ms,
                    bytes: file_size(&r.path),
                    peak_db: r.peak_db,
                    recent_db: Some(r.recent.peak_db(Instant::now())),
                    device: self.devices.device(t.track),
                    samples_added: r.rate.property("add"),
                    samples_dropped: r.rate.property("drop"),
                }),
                _ if t.failed => status
                    .warnings
                    .push(format!("{name}: not recording, retrying")),
                _ => {}
            }
            if t.silent {
                let s = t.loud_at.elapsed().as_secs();
                status.warnings.push(format!("{name}: silent for {s} s"));
            }
        }
        status
    }

    pub fn stop(self) -> Vec<TrackSummary> {
        let mut out = Vec::new();
        for mut t in self.tracks {
            out.extend(t.close());
        }
        out
    }
}

/// `device` is left out for the microphone: the server then uses and follows the default source.
fn build(track: Track, path: &Path, muted: bool) -> Result<gst::Pipeline> {
    let device = match track {
        Track::Remote => "device=@DEFAULT_MONITOR@",
        _ => "",
    };
    // slave-method=re-timestamp follows the system clock smoothly. re-timestamp was measured to be 20 to 45 ms early.
    // The queue rides out slow disk writes. The file must stay unbuffered: silence compresses to almost nothing
    // and would sit in a buffer for minutes.
    let pipeline = parse(&format!(
        "pulsesrc name=src {device} provide-clock=false slave-method=re-timestamp \
           buffer-time=200000 latency-time=20000 \
         ! audio/x-raw,rate=48000,channels=1,format=S16LE \
         ! volume name=volume \
         ! queue max-size-time=10000000000 max-size-bytes=0 max-size-buffers=0 \
         ! audiorate name=rate tolerance=20000000 ! level name=level interval=200000000 \
         ! flacenc ! filesink name=file buffer-mode=unbuffered"
    ))?;
    // Only the microphone is ever muted, never the other people.
    element(&pipeline, "volume")?.set_property("mute", muted && track == Track::Mic);
    element(&pipeline, "file")?.set_property("location", path.to_string_lossy().as_ref());
    // Do not let the session manager restore an old device or volume for this stream.
    let properties = gst::Structure::builder("properties")
        .field("application.name", ew_types::brand::NAME)
        .field("media.name", track.as_str())
        .field(ew_types::brand::TRACK_PROPERTY, track.as_str())
        .field("state.restore-target", "false")
        .field("state.restore-props", "false")
        .build();
    element(&pipeline, "src")?.set_property("stream-properties", properties);
    Ok(pipeline)
}

impl TrackState {
    fn open(&mut self, muted: bool) {
        match self.try_open(muted) {
            Ok(r) => self.running = Some(r),
            Err(e) => self.fail(0, e.to_string()),
        }
    }

    fn try_open(&self, muted: bool) -> Result<Running> {
        let (part, path) = paths::reserve_part(&self.meeting, self.track.file_name())?;
        let started = build(self.track, &path, muted).and_then(|p| Ok((play(&p)?, p)));
        let (start_mono_ns, pipeline) = match started {
            Ok(s) => s,
            Err(e) => {
                remove_if_empty(&path);
                return Err(e);
            }
        };
        Ok(Running {
            volume: element(&pipeline, "volume")?,
            rate: element(&pipeline, "rate")?,
            pipeline,
            part,
            start_mono_ns,
            data_at: Instant::now(),
            recorded_ms: 0,
            peak_db: None,
            recent: Recent::default(),
            _syncer: Syncer::new(&path)?,
            path,
        })
    }

    fn fail(&mut self, part: u32, message: String) {
        if !self.failed {
            self.failed = true;
            self.sink.emit(Event::TrackFailed {
                track: self.track,
                part,
                message,
            });
        }
        self.retry_at = Instant::now() + self.retry_wait;
        self.retry_wait = (self.retry_wait * 2).min(RETRY_MAX);
    }

    fn poll(&mut self, muted: bool, silence: Duration) {
        if self.running.is_none() {
            if Instant::now() >= self.retry_at {
                self.open(muted);
            }
            return;
        }
        if let Some(error) = self.read_bus() {
            let part = self.running.as_ref().map_or(0, |r| r.part);
            self.close();
            self.fail(part, error);
            return;
        }
        if muted && self.track == Track::Mic {
            self.loud_at = Instant::now();
        }
        let quiet = self.loud_at.elapsed();
        if !self.silent && quiet >= silence {
            self.silent = true;
            self.sink.emit(Event::SilenceStarted {
                track: self.track,
                after_s: quiet.as_secs(),
            });
        } else if self.silent && quiet < silence {
            self.silent = false;
            self.sink.emit(Event::SilenceEnded { track: self.track });
        }
    }

    /// Handle level and error messages. Returns the reason if the track must be restarted.
    fn read_bus(&mut self) -> Option<String> {
        let r = self.running.as_mut()?;
        let bus = r.pipeline.bus()?;
        while let Some(msg) = bus.pop() {
            match msg.view() {
                gst::MessageView::Error(e) => return Some(describe(e)),
                gst::MessageView::Eos(_) => return Some("stream ended".into()),
                gst::MessageView::Element(e) => {
                    let Some(s) = e.structure().filter(|s| s.name() == "level") else {
                        continue;
                    };
                    let peak = s
                        .get::<gst::glib::ValueArray>("peak")
                        .ok()
                        .and_then(|v| v.first().and_then(|p| p.get::<f64>().ok()));
                    let end = s.get::<gst::ClockTime>("endtime").ok();
                    if r.recorded_ms == 0 {
                        self.failed = false;
                        self.retry_wait = Duration::from_millis(500);
                        self.sink.emit(Event::TrackStarted {
                            track: self.track,
                            part: r.part,
                            file: format!("parts/{:03}/{}", r.part, self.track.file_name()),
                            codec: "flac".into(),
                            start_mono_ns: r.start_mono_ns,
                        });
                    }
                    r.data_at = Instant::now();
                    r.recorded_ms = end.map_or(r.recorded_ms, |t| t.mseconds());
                    // Digital silence is minus infinity, which JSON cannot hold.
                    r.peak_db = peak.map(|p| p.max(-200.0));
                    if let Some(db) = r.peak_db {
                        r.recent.push(r.data_at, db);
                    }
                    if peak.is_some_and(|p| p > SILENCE_DB) {
                        self.loud_at = Instant::now();
                    }
                }
                _ => {}
            }
        }
        (r.data_at.elapsed() > STALLED).then(|| "no data from the sound server".into())
    }

    fn close(&mut self) -> Option<TrackSummary> {
        let r = self.running.take()?;
        finish(&r.pipeline);
        if r.recorded_ms == 0 {
            remove_if_empty(&r.path);
            return None;
        }
        let summary = TrackSummary {
            track: self.track,
            part: r.part,
            duration_ms: r.recorded_ms,
            bytes: file_size(&r.path),
            path: r.path,
        };
        self.sink.emit(Event::TrackStopped {
            track: summary.track,
            part: summary.part,
            duration_ms: summary.duration_ms,
            bytes: summary.bytes,
        });
        Some(summary)
    }
}

/// Drop a file that this process created but never wrote to.
fn remove_if_empty(path: &Path) {
    if file_size(path) == 0 {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mute_applies_to_the_microphone_only() {
        gst::init().unwrap();
        for (track, muted, expected) in [
            (Track::Mic, true, true),
            (Track::Mic, false, false),
            (Track::Remote, true, false),
        ] {
            let pipeline = build(track, Path::new("/dev/null"), muted).unwrap();
            let volume = element(&pipeline, "volume").unwrap();
            assert_eq!(
                volume.property::<bool>("mute"),
                expected,
                "{track:?} {muted}"
            );
        }
    }
}
