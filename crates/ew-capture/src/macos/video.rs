//! Screen track: one display, up to 10 pictures per second, H.264 from the hardware encoder, in fragments so that a
//! crash keeps everything already written.

use super::{display, failure, mono_at};
use crate::disk::{STOP_FREE, Syncer, WARN_FREE, file_size, free_bytes};
use crate::mp4::{Format, TIMESCALE};
use crate::screen::ScreenWriter;
use crate::{
    CaptureError, EventSink, Flow, Result, TrackSummary, VideoConfig, VideoSource, pipeline_error,
};
use ew_types::control::{Status, TrackStatus};
use ew_types::{Event, Track, clock, paths};
use screencapturekit::error::SCStreamErrorCode;
use screencapturekit::prelude::*;
use screencapturekit::shareable_content::SCShareableContentInfo;
use std::fs::File;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use videotoolbox::Codec;
use videotoolbox::compression::{CompressionSession, FrameProperties, ProfileLevel};

const DISK_EVERY: Duration = Duration::from_secs(5);
/// No picture for this long at the start, or none that could be encoded later, means that capture is broken.
const STALLED: Duration = Duration::from_secs(15);
/// Larger screens are scaled down.
const MAX_SIZE: (f64, f64) = (2560.0, 1440.0);
/// The system sends no picture while nothing changes. The last one is encoded again then, so that the file grows.
const REPEAT: Duration = Duration::from_secs(1);
/// Pictures that wait for the encoder, which needs a few milliseconds for each.
const QUEUE: usize = 3;
/// Pictures the system keeps in memory: those that wait, the one that is held, and some to draw on.
const POOL: u32 = 8;

pub struct VideoCapture {
    stream: SCStream,
    encoder: JoinHandle<()>,
    shared: Arc<Mutex<Shared>>,
    sink: Arc<dyn EventSink>,
    part: u32,
    path: PathBuf,
    seen: (u64, Instant),
    announced: bool,
    disk_checked: Option<Instant>,
    low_disk: bool,
    _syncer: Syncer,
    /// Tells recovery that this file is still being written.
    _lock: File,
}

#[derive(Default)]
struct Shared {
    /// When the first picture was shown.
    start_ns: Option<u64>,
    /// End of the newest encoded picture, from the start of the file.
    encoded_ns: u64,
    error: Option<String>,
    /// The user ended it from the menu bar.
    share_ended: bool,
    closing: bool,
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(|e| e.into_inner())
}

/// Fit into the largest size and make both sides even, as the encoder needs it.
fn fit(width: f64, height: f64) -> (u32, u32) {
    let scale = (MAX_SIZE.0 / width).min(MAX_SIZE.1 / height).min(1.0);
    let even = |x: f64| ((x * scale / 2.0).round() as u32 * 2).max(16);
    (even(width), even(height))
}

fn session(width: u32, height: u32) -> Result<CompressionSession> {
    let builder = || {
        CompressionSession::builder(width as i32, height as i32, Codec::H264)
            .with_real_time(true)
            // Pictures come out in the order they went in; the file format relies on it.
            .with_allow_frame_reordering(false)
            .with_expected_frame_rate(10.0)
            .with_max_keyframe_interval(20)
            .with_profile_level(ProfileLevel::H264HighAutoLevel)
    };
    // Constant quality: a still screen costs almost nothing. UNVERIFIED: which value looks like x264's 24, and that
    // the encoder takes it. A fixed rate is the way out.
    builder()
        .with_quality(0.6)
        .build()
        .or_else(|e| {
            ew_types::log_line!("the encoder does not take a quality ({e}), using a bit rate");
            builder().with_average_bit_rate(3_000_000).build()
        })
        .map_err(|e| pipeline_error(format!("no H.264 encoder: {e}")))
}

impl VideoCapture {
    pub fn start(meeting: PathBuf, config: VideoConfig, sink: Arc<dyn EventSink>) -> Result<Self> {
        if free_bytes(&meeting)? < STOP_FREE {
            return Err(CaptureError::Io(std::io::ErrorKind::StorageFull.into()));
        }
        let id = match config.source {
            VideoSource::Portal { .. } => None,
            VideoSource::Display(id) => Some(id),
            VideoSource::PipeWire { .. } | VideoSource::Test(_) => {
                return Err(pipeline_error("this video source exists only on Linux"));
            }
        };
        let display = display(id)?;
        let filter = SCContentFilter::create()
            .with_display(&display)
            .with_excluding_windows(&[])
            .build()
            .map_err(failure)?;
        // Displays are measured in points, which are several pixels each on a fine screen.
        let scale = SCShareableContentInfo::for_filter(&filter)
            .map_or(1.0, |i| f64::from(i.point_pixel_scale()))
            .max(1.0);
        let (width, height) = fit(
            f64::from(display.width()) * scale,
            f64::from(display.height()) * scale,
        );
        let config = SCStreamConfiguration::new()
            .with_width(width)
            .with_height(height)
            .with_scales_to_fit(true)
            .with_fps(10)
            .with_queue_depth(POOL)
            .with_shows_cursor(true)
            .with_pixel_format(PixelFormat::YCbCr_420v);
        let session = session(width, height)?;

        let shared = Arc::new(Mutex::new(Shared::default()));
        let on_error = {
            let shared = shared.clone();
            ErrorHandler::new(move |e: SCError| {
                let mut s = lock(&shared);
                // UNVERIFIED: "Stop sharing" in the menu bar comes as this code.
                if e.stream_error_code() == Some(SCStreamErrorCode::UserStopped) {
                    s.share_ended = true;
                } else {
                    s.error.get_or_insert(failure(e).to_string());
                }
            })
        };
        let mut stream =
            SCStream::new_with_delegate(&filter, &config, on_error).map_err(failure)?;
        let (send, pictures) = mpsc::sync_channel(QUEUE);
        stream
            .add_output_handler(
                move |buffer: CMSampleBuffer, _| {
                    if buffer.frame_status().is_some_and(|s| s.has_content()) {
                        let at_ns = mono_at(buffer.presentation_timestamp());
                        // When the encoder cannot keep up, a picture is left out.
                        let _ = send.try_send((at_ns, buffer));
                    }
                },
                SCStreamOutputType::Screen,
            )
            .map_err(failure)?;
        stream.start_capture().map_err(failure)?;

        // From here on the file must be closed properly.
        let opened = open_file(&meeting);
        let (part, path, held, syncer) = match opened {
            Ok(o) => o,
            Err(e) => {
                let _ = stream.stop_capture();
                return Err(e);
            }
        };
        let file = File::options().write(true).open(&path)?;
        let encoder = {
            let shared = shared.clone();
            std::thread::spawn(move || {
                let mut encoder = Encode {
                    session,
                    size: (width as u16, height as u16),
                    writer: ScreenWriter::new(file),
                    last: 0,
                    shared,
                };
                let result = encoder.receive(&pictures);
                let shared = encoder.shared.clone();
                let result =
                    result.and_then(|()| encoder.writer.finish(clock::mono_ns()).map(|_| ()));
                if let Err(e) = result {
                    lock(&shared).error.get_or_insert(e.to_string());
                }
            })
        };
        Ok(Self {
            stream,
            encoder,
            shared,
            sink,
            part,
            path,
            seen: (0, Instant::now()),
            announced: false,
            disk_checked: None,
            low_disk: false,
            _syncer: syncer,
            _lock: held,
        })
    }

    pub fn poll(&mut self) -> Result<Flow> {
        let (start, encoded, error, ended) = {
            let s = lock(&self.shared);
            (s.start_ns, s.encoded_ns, s.error.clone(), s.share_ended)
        };
        // Ask first: other things fail too when the share ends.
        if ended {
            self.sink.emit(Event::ShareEnded);
            return Ok(Flow::Ended);
        }
        if let Some(e) = error {
            return Err(self.failed(e));
        }
        if let Some(start_mono_ns) = start
            && !self.announced
        {
            self.announced = true;
            self.sink.emit(Event::TrackStarted {
                track: Track::Screen,
                part: self.part,
                file: format!("parts/{:03}/{}", self.part, Track::Screen.file_name()),
                codec: "h264 (videotoolbox)".into(),
                start_mono_ns,
            });
        }
        if encoded != self.seen.0 {
            self.seen = (encoded, Instant::now());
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
        let encoded = lock(&self.shared).encoded_ns;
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
        let _ = self.stream.stop_capture();
        lock(&self.shared).closing = true;
        drop(self.stream);
        let _ = self.encoder.join();
        let summary = TrackSummary {
            track: Track::Screen,
            part: self.part,
            duration_ms: lock(&self.shared).encoded_ns / 1_000_000,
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

fn open_file(meeting: &std::path::Path) -> Result<(u32, PathBuf, File, Syncer)> {
    let (part, path) = paths::reserve_part(meeting, Track::Screen.file_name())?;
    let held = File::open(&path)?;
    rustix::fs::flock(&held, rustix::fs::FlockOperation::LockExclusive)
        .map_err(std::io::Error::from)?;
    let syncer = Syncer::new(&path)?;
    Ok((part, path, held, syncer))
}

struct Encode {
    session: CompressionSession,
    size: (u16, u16),
    writer: ScreenWriter<File>,
    /// Time of the newest picture.
    last: u64,
    shared: Arc<Mutex<Shared>>,
}

impl Encode {
    fn receive(&mut self, pictures: &Receiver<(u64, CMSampleBuffer)>) -> Result<()> {
        // Held, so that the system does not draw into it before it is encoded again.
        let mut held: Option<CMSampleBuffer> = None;
        loop {
            let (at_ns, buffer) = match pictures.recv_timeout(REPEAT) {
                Ok(next) => next,
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
                Err(RecvTimeoutError::Timeout) => {
                    let s = lock(&self.shared);
                    if s.closing || s.share_ended || s.error.is_some() {
                        return Ok(());
                    }
                    match held.take() {
                        Some(buffer) => (clock::mono_ns(), buffer),
                        None => continue,
                    }
                }
            };
            self.encode(at_ns, &buffer)?;
            held = Some(buffer);
        }
    }

    fn encode(&mut self, at_ns: u64, buffer: &CMSampleBuffer) -> Result<()> {
        // A picture that is older than a repeated one is still the newer picture.
        let at_ns = at_ns.max(self.last + 1_000_000);
        let surface = buffer
            .pixel_buffer()
            .and_then(|p| p.io_surface())
            .ok_or_else(|| pipeline_error("a picture without memory"))?;
        let key = self.writer.wants_key(at_ns);
        let ticks = u128::from(at_ns) * u128::from(TIMESCALE) / 1_000_000_000;
        let frame = self
            .session
            .encode_with_properties(
                &surface,
                CMTime::new(ticks as i64, TIMESCALE as i32),
                FrameProperties::new().with_force_key_frame(key),
            )
            .map_err(|e| pipeline_error(format!("cannot encode: {e}")))?;
        // The encoder may leave out a picture. If it does so with all, the main loop notices.
        let Some(sample) = frame.cm_sample_buffer() else {
            return Ok(());
        };
        let description = sample
            .format_description()
            .ok_or_else(|| pipeline_error("an encoded picture without a description"))?;
        let sets = description
            .video_parameter_sets()
            .map_err(|e| pipeline_error(format!("no parameter sets: {e}")))?;
        if sets.nal_unit_header_length != 4 {
            return Err(pipeline_error("unexpected length of unit headers"));
        }
        let format = Format::new(self.size.0, self.size.1, sets.parameter_sets)
            .ok_or_else(|| pipeline_error("the encoder does not make H.264"))?;
        self.writer
            .picture(at_ns, sample.is_sync_sample(), frame.data, &format)?;
        self.last = at_ns;
        let start = self.writer.start_ns();
        let mut s = lock(&self.shared);
        s.start_ns = start;
        s.encoded_ns = at_ns - start.unwrap_or(at_ns) + 100_000_000;
        Ok(())
    }
}
