//! Screen track: 10 frames per second, H.264, fragmented MP4 so that a crash keeps everything already written.

use super::{describe, element, finish, parse, play, portal};
use crate::disk::{STOP_FREE, Syncer, WARN_FREE, file_size, free_bytes};
use crate::{
    CaptureError, Encoder, EventSink, Flow, Result, TestPicture, TrackSummary, VideoConfig,
    VideoSource, pipeline_error,
};
use ew_types::control::{Status, TrackStatus};
use ew_types::{Event, Track, paths};
use gstreamer as gst;
use gstreamer::prelude::*;
use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const DISK_EVERY: Duration = Duration::from_secs(5);
/// PipeWire repeats the last frame every second, so a longer gap means that capture is broken.
const STALLED: Duration = Duration::from_secs(15);
/// Larger screens are scaled down.
const MAX_SIZE: (i32, i32) = (2560, 1440);

pub struct VideoCapture {
    pipeline: gst::Pipeline,
    size: gst::Element,
    size_fixed: bool,
    share: Option<portal::Share>,
    sink: Arc<dyn EventSink>,
    part: u32,
    path: PathBuf,
    start_mono_ns: u64,
    /// End of the newest encoded frame, in nanoseconds from the start of the file.
    encoded: Arc<AtomicU64>,
    seen: (u64, Instant),
    announced: bool,
    encoder: Encoder,
    disk_checked: Option<Instant>,
    low_disk: bool,
    _syncer: Syncer,
    /// Tells recovery that this file is still being written.
    _lock: File,
}

/// PipeWire repeats the last frame of a still screen. Nodes that do not state their pixel shape would otherwise
/// be given an absurd one, which breaks scaling.
const PIPEWIRE_REST: &str =
    "keepalive-time=1000 ! video/x-raw ! capssetter caps=video/x-raw,pixel-aspect-ratio=1/1";

fn encoder_description(encoder: Encoder) -> &'static str {
    match encoder {
        // Constant quality: a still screen costs almost nothing. A key frame every 2 s keeps seeking quick.
        // No B-frames: they shift the first picture to 0.2 s and mp4mux drops some at fragment borders.
        Encoder::X264 => {
            "x264enc speed-preset=superfast threads=2 key-int-max=20 bframes=0 pass=qual quantizer=24 bitrate=6000"
        }
        Encoder::Nvenc => {
            "nvh264enc gop-size=20 bframes=0 rc-mode=vbr const-quality=26 max-bitrate=6000"
        }
    }
}

fn build(source: &str, encoder: Encoder, path: &Path) -> Result<gst::Pipeline> {
    let (w, h) = MAX_SIZE;
    let pipeline = parse(&format!(
        "{source} ! videorate ! video/x-raw,framerate=10/1 ! videoconvertscale \
         ! capsfilter name=size caps=video/x-raw,format=NV12,width=[16,{w},2],height=[16,{h},2],pixel-aspect-ratio=1/1 \
         ! queue max-size-buffers=30 max-size-bytes=0 max-size-time=0 \
         ! {} ! h264parse name=parsed ! mp4mux fragment-duration=2000 \
         ! filesink name=file buffer-mode=unbuffered",
        encoder_description(encoder)
    ))?;
    element(&pipeline, "file")?.set_property("location", path.to_string_lossy().as_ref());
    Ok(pipeline)
}

/// Whether the encoder can really open its device, not only whether the plugin is installed.
fn encoder_works(encoder: Encoder) -> bool {
    let name = match encoder {
        Encoder::X264 => "x264enc",
        Encoder::Nvenc => "nvh264enc",
    };
    let Ok(e) = gst::ElementFactory::make(name).build() else {
        return false;
    };
    let works = e.set_state(gst::State::Paused).is_ok();
    let _ = e.set_state(gst::State::Null);
    works
}

/// Colour each test frame by its own time on the monotonic clock.
fn flash(test: &gst::Element) -> Result<()> {
    let pad = test
        .static_pad("src")
        .ok_or_else(|| pipeline_error("no test output"))?;
    pad.add_probe(gst::PadProbeType::BUFFER, |pad, info| {
        let element = pad.parent_element();
        let base = element.as_ref().and_then(|e| e.base_time());
        let buffer = info.buffer();
        if let (Some(element), Some(base), Some(pts), Some(step)) = (
            element,
            base,
            buffer.and_then(|b| b.pts()),
            buffer.and_then(|b| b.duration()),
        ) {
            // The property takes effect on the next frame.
            let white = (base + pts + step).mseconds() % 2000 < 500;
            let color: u32 = if white { 0xffff_ffff } else { 0xff00_0000 };
            element.set_property("foreground-color", color);
        }
        gst::PadProbeReturn::Ok
    })
    .ok_or_else(|| pipeline_error("no probe"))?;
    Ok(())
}

impl VideoCapture {
    pub fn start(meeting: PathBuf, config: VideoConfig, sink: Arc<dyn EventSink>) -> Result<Self> {
        if free_bytes(&meeting)? < STOP_FREE {
            return Err(CaptureError::Io(std::io::ErrorKind::StorageFull.into()));
        }
        let encoder = match config.encoder {
            Encoder::Nvenc if !encoder_works(Encoder::Nvenc) => {
                ew_types::log_line!("nvh264enc does not work here, using x264enc");
                Encoder::X264
            }
            e => e,
        };
        let mut share = None;
        let source = match &config.source {
            VideoSource::Portal { token_file } => {
                let s = portal::open(token_file.clone())?;
                let source = format!(
                    "pipewiresrc fd={} path={} {PIPEWIRE_REST}",
                    s.fd.as_raw_fd(),
                    s.node
                );
                share = Some(s);
                source
            }
            VideoSource::Display(_) => {
                return Err(pipeline_error("this video source exists only on macOS"));
            }
            VideoSource::PipeWire { node } => {
                if !node
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
                {
                    return Err(pipeline_error("invalid node name"));
                }
                format!("pipewiresrc target-object={node} {PIPEWIRE_REST}")
            }
            VideoSource::Test(picture) => {
                let pattern = match picture {
                    TestPicture::Ball => "ball",
                    TestPicture::Flash => "solid-color foreground-color=0xff000000",
                };
                format!(
                    "videotestsrc name=test is-live=true pattern={pattern} \
                     ! video/x-raw,format=BGRx,width=1920,height=1080,framerate=30/1"
                )
            }
        };
        let track = Track::Screen;
        let (part, path) = paths::reserve_part(&meeting, track.file_name())?;
        let lock = File::open(&path)?;
        rustix::fs::flock(&lock, rustix::fs::FlockOperation::LockExclusive)
            .map_err(std::io::Error::from)?;
        let pipeline = build(&source, encoder, &path)?;
        let encoded = Arc::new(AtomicU64::new(0));
        {
            let encoded = encoded.clone();
            let pad = element(&pipeline, "parsed")?
                .static_pad("src")
                .ok_or_else(|| pipeline_error("no parser output"))?;
            pad.add_probe(gst::PadProbeType::BUFFER, move |pad, info| {
                // x264enc shifts its timestamps by 1000 hours and corrects for it in the segment.
                let segment = pad.sticky_event::<gst::event::Segment>(0);
                let time = info.buffer().and_then(|b| b.pts()).and_then(|pts| {
                    let segment = segment.as_ref()?.segment();
                    segment
                        .downcast_ref::<gst::ClockTime>()?
                        .to_running_time(pts)
                });
                if let Some(t) = time {
                    encoded.fetch_max(t.nseconds() + 100_000_000, Ordering::Relaxed);
                }
                gst::PadProbeReturn::Ok
            });
        }
        if matches!(config.source, VideoSource::Test(TestPicture::Flash)) {
            flash(&element(&pipeline, "test")?)?;
        }
        let start_mono_ns = play(&pipeline)?;
        Ok(Self {
            size: element(&pipeline, "size")?,
            size_fixed: false,
            share,
            sink,
            part,
            start_mono_ns,
            encoded,
            seen: (0, Instant::now()),
            announced: false,
            encoder,
            disk_checked: None,
            low_disk: false,
            _syncer: Syncer::new(&path)?,
            _lock: lock,
            path,
            pipeline,
        })
    }

    pub fn poll(&mut self) -> Result<Flow> {
        // Ask first: the pipeline also fails when the share ends.
        if self.share.as_ref().is_some_and(portal::Share::ended) {
            self.sink.emit(Event::ShareEnded);
            return Ok(Flow::Ended);
        }
        if let Some(bus) = self.pipeline.bus() {
            while let Some(msg) = bus.pop() {
                match msg.view() {
                    gst::MessageView::Error(e) => return Err(self.failed(describe(e))),
                    gst::MessageView::Eos(_) => {
                        self.sink.emit(Event::ShareEnded);
                        return Ok(Flow::Ended);
                    }
                    _ => {}
                }
            }
        }
        self.fix_size();
        let encoded = self.encoded.load(Ordering::Relaxed);
        if encoded != self.seen.0 {
            self.seen = (encoded, Instant::now());
            if !self.announced {
                self.announced = true;
                self.sink.emit(Event::TrackStarted {
                    track: Track::Screen,
                    part: self.part,
                    file: format!("parts/{:03}/{}", self.part, Track::Screen.file_name()),
                    codec: match self.encoder {
                        Encoder::X264 => "h264 (x264enc)".into(),
                        Encoder::Nvenc => "h264 (nvh264enc)".into(),
                    },
                    start_mono_ns: self.start_mono_ns,
                });
            }
        } else if self.seen.1.elapsed() > STALLED {
            return Err(self.failed("no pictures from the screen".into()));
        }
        self.check_disk()
    }

    fn failed(&self, message: String) -> CaptureError {
        self.sink.emit(Event::TrackFailed {
            track: Track::Screen,
            part: self.part,
            message: message.clone(),
        });
        CaptureError::Pipeline(message)
    }

    /// Keep the first picture size, because an MP4 track cannot change it. A resized window is scaled to fit.
    fn fix_size(&mut self) {
        if self.size_fixed {
            return;
        }
        let caps = self.size.static_pad("src").and_then(|p| p.current_caps());
        let size = caps
            .as_ref()
            .and_then(|c| c.structure(0))
            .and_then(|s| Some((s.get::<i32>("width").ok()?, s.get::<i32>("height").ok()?)));
        if let Some((width, height)) = size {
            // Leave out colour details, which PipeWire may still change.
            let fixed = gst::Caps::builder("video/x-raw")
                .field("format", "NV12")
                .field("width", width)
                .field("height", height)
                .field("pixel-aspect-ratio", gst::Fraction::new(1, 1))
                .build();
            self.size.set_property("caps", &fixed);
            self.size_fixed = true;
        }
    }

    fn check_disk(&mut self) -> Result<Flow> {
        if self.disk_checked.is_some_and(|t| t.elapsed() < DISK_EVERY) {
            return Ok(Flow::Running);
        }
        self.disk_checked = Some(Instant::now());
        let free_bytes = free_bytes(&self.path)?;
        let stop = free_bytes < STOP_FREE;
        if stop || (free_bytes < WARN_FREE && !self.low_disk) {
            self.low_disk = true;
            self.sink.emit(Event::LowDisk {
                free_bytes,
                video_stopped: stop,
            });
        }
        Ok(if stop { Flow::Ended } else { Flow::Running })
    }

    pub fn status(&self) -> Status {
        let mut status = Status::default();
        let encoded = self.encoded.load(Ordering::Relaxed);
        if encoded > 0 {
            status.tracks.push(TrackStatus {
                track: Track::Screen,
                part: self.part,
                recorded_ms: encoded / 1_000_000,
                bytes: file_size(&self.path),
                peak_db: None,
                recent_db: None,
                device: None,
                samples_added: 0,
                samples_dropped: 0,
            });
        }
        if self.low_disk {
            status
                .warnings
                .push("less than 10 GB of disk space left".into());
        }
        status
    }

    pub fn stop(self) -> Vec<TrackSummary> {
        finish(&self.pipeline);
        let summary = TrackSummary {
            track: Track::Screen,
            part: self.part,
            duration_ms: self.encoded.load(Ordering::Relaxed) / 1_000_000,
            bytes: file_size(&self.path),
            path: self.path,
        };
        self.sink.emit(Event::TrackStopped {
            track: summary.track,
            part: summary.part,
            duration_ms: summary.duration_ms,
            bytes: summary.bytes,
        });
        vec![summary]
    }
}
