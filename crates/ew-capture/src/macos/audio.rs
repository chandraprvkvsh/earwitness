//! Two independent tracks: the microphone and what the computer plays. Each has its own stream, so that a missing
//! microphone cannot stop the other track. The system records what apps play whatever the output device is, so no
//! device has to be followed for it.

use super::{display, failure, mono_at};
use crate::disk::file_size;
use crate::pcm::{Layout, to_mono};
use crate::track::{Packet, RATE, Shared, Writer, lock};
use crate::{AudioConfig, CaptureError, EventSink, Flow, Result, TrackSummary};
use ew_types::control::{NOT_ALLOWED, Status, TRACK_NOT_ALLOWED, TrackStatus};
use ew_types::journal::RouteReason;
use ew_types::{Event, Track, clock};
use screencapturekit::audio_devices::AudioInputDevice;
use screencapturekit::error::SCStreamErrorCode;
use screencapturekit::prelude::*;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// A microphone without any data for this long is started again.
const STALLED: Duration = Duration::from_secs(5);
/// The system may send nothing while no app plays anything, so this is not a failure by itself. UNVERIFIED whether
/// it does. The time doubles each time, so that a long silence does not become many files.
const REMOTE_STALLED: Duration = Duration::from_secs(60);
const REMOTE_STALLED_MAX: Duration = Duration::from_secs(600);
const RETRY_MIN: Duration = Duration::from_millis(500);
const RETRY_MAX: Duration = Duration::from_secs(5);
/// How often to look whether the default microphone changed.
const DEVICE_EVERY: Duration = Duration::from_secs(2);
/// Packets that may wait for a slow disk: several seconds. What does not fit becomes silence.
const QUEUE: usize = 512;
/// An opening that takes this long is held up, by a question of the system for one. A locked screen fails at once.
const HELD_UP: Duration = Duration::from_secs(1);
pub struct AudioCapture {
    tracks: [TrackState; 2],
    muted: Arc<AtomicBool>,
    silence: Duration,
    /// The user clicked "Stop sharing": nothing may be started again.
    share_ended: Arc<AtomicBool>,
    sink: Arc<dyn EventSink>,
}

struct TrackState {
    track: Track,
    meeting: PathBuf,
    sink: Arc<dyn EventSink>,
    muted: Arc<AtomicBool>,
    stage: Stage,
    retry_wait: Duration,
    patience: Duration,
    /// The failure was reported; stay quiet until the track works again.
    failed: bool,
    /// The last failure was a missing permission.
    denied: bool,
    loud_at: Instant,
    silent: bool,
    device: Option<AudioInputDevice>,
    device_checked: Instant,
    share_ended: Arc<AtomicBool>,
}

enum Stage {
    Waiting(Instant),
    /// On its own thread: it can take as long as the user looks at the question of the system.
    /// Since when it is being opened.
    Opening(Receiver<Result<Running>>, Instant),
    Running(Running),
}

struct Running {
    stream: SCStream,
    writer: Option<JoinHandle<()>>,
    shared: Arc<Mutex<Shared>>,
}

impl AudioCapture {
    pub fn start(meeting: PathBuf, config: AudioConfig, sink: Arc<dyn EventSink>) -> Result<Self> {
        let now = Instant::now();
        let muted = Arc::new(AtomicBool::new(config.muted));
        let share_ended = Arc::new(AtomicBool::new(false));
        let track = |track| TrackState {
            track,
            meeting: meeting.clone(),
            sink: sink.clone(),
            muted: muted.clone(),
            stage: Stage::Waiting(now),
            retry_wait: RETRY_MIN,
            patience: REMOTE_STALLED,
            failed: false,
            denied: false,
            loud_at: now,
            silent: false,
            device: None,
            device_checked: now,
            share_ended: share_ended.clone(),
        };
        let mut capture = Self {
            tracks: [track(Track::Mic), track(Track::Remote)],
            muted: muted.clone(),
            silence: Duration::from_secs(config.silence_s),
            share_ended,
            sink: sink.clone(),
        };
        // Both need the permission for the screen. Without it, trying again is useless.
        let remote = &mut capture.tracks[1];
        match remote.job()() {
            Err(e @ CaptureError::Permission(_)) => {
                sink.emit(Event::TrackFailed {
                    track: Track::Remote,
                    part: 0,
                    message: e.to_string(),
                });
                return Err(e);
            }
            result => remote.opened(result),
        }
        capture.tracks[0].open();
        Ok(capture)
    }

    pub fn poll(&mut self) -> Flow {
        // Ask first: a stream that the user stopped must not be taken for one that failed.
        if self.share_ended.load(Ordering::SeqCst) {
            self.sink.emit(Event::ShareEnded);
            return Flow::Ended;
        }
        for t in &mut self.tracks {
            t.poll(self.silence);
        }
        Flow::Running
    }

    pub fn mute(&mut self, muted: bool) {
        self.muted.store(muted, Ordering::SeqCst);
        // Silence while muted is intended, so start counting again.
        self.tracks[0].loud_at = Instant::now();
    }

    pub fn is_opening(&self) -> bool {
        self.tracks
            .iter()
            .any(|t| matches!(&t.stage, Stage::Opening(_, since) if since.elapsed() >= HELD_UP))
    }

    pub fn status(&self) -> Status {
        let mut status = Status {
            mic_muted: self.muted.load(Ordering::SeqCst),
            ..Status::default()
        };
        for t in &self.tracks {
            let name = t.track.as_str();
            let mut recording = false;
            if let Stage::Running(r) = &t.stage {
                let s = lock(&r.shared);
                if let Some((part, path)) = &s.file {
                    recording = true;
                    status.tracks.push(TrackStatus {
                        track: t.track,
                        part: *part,
                        recorded_ms: s.recorded_ms,
                        bytes: file_size(path),
                        peak_db: s.peak_db,
                        recent_db: Some(s.recent.peak_db(Instant::now())),
                        device: match t.track {
                            Track::Mic => Some(device_name(t.device.as_ref())),
                            _ => Some("all apps".into()),
                        },
                        samples_added: s.added,
                        samples_dropped: s.dropped,
                    });
                }
            }
            if !recording && t.failed {
                let what = if t.denied {
                    TRACK_NOT_ALLOWED
                } else {
                    "not recording, retrying"
                };
                status.warnings.push(format!("{name}: {what}"));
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

impl TrackState {
    /// Everything that opening needs, so that it can happen on another thread.
    fn job(&mut self) -> impl FnOnce() -> Result<Running> + Send + 'static {
        self.device_checked = Instant::now();
        if self.track == Track::Mic {
            self.device = AudioInputDevice::default_device();
        }
        let device = self.device.as_ref().map(|d| d.id.clone());
        let (track, meeting) = (self.track, self.meeting.clone());
        let (sink, muted) = (self.sink.clone(), self.muted.clone());
        let share_ended = self.share_ended.clone();
        move || open(track, device.as_deref(), meeting, sink, muted, share_ended)
    }

    fn open(&mut self) {
        let job = self.job();
        let (send, result) = mpsc::channel();
        std::thread::spawn(move || {
            // Nobody waits any more after a stop: the file must be closed here then.
            if let Err(mpsc::SendError(Ok(r))) = send.send(job()) {
                r.close();
            }
        });
        self.stage = Stage::Opening(result, Instant::now());
    }

    fn opened(&mut self, result: Result<Running>) {
        match result {
            Ok(r) => self.stage = Stage::Running(r),
            Err(e) => self.fail(0, e.to_string()),
        }
    }

    fn fail(&mut self, part: u32, message: String) {
        self.denied = message.starts_with(NOT_ALLOWED);
        if !self.failed {
            self.failed = true;
            self.sink.emit(Event::TrackFailed {
                track: self.track,
                part,
                message,
            });
        }
        self.stage = Stage::Waiting(Instant::now() + self.retry_wait);
        self.retry_wait = (self.retry_wait * 2).min(RETRY_MAX);
    }

    fn poll(&mut self, silence: Duration) {
        match &self.stage {
            Stage::Waiting(at) => {
                if Instant::now() >= *at {
                    self.open();
                }
                return;
            }
            Stage::Opening(result, _) => {
                match result.try_recv() {
                    Ok(result) => self.opened(result),
                    Err(mpsc::TryRecvError::Empty) => {}
                    Err(mpsc::TryRecvError::Disconnected) => {
                        self.fail(0, "opening the track failed".into());
                    }
                }
                return;
            }
            Stage::Running(r) => {
                let s = lock(&r.shared);
                let part = s.file.as_ref().map_or(0, |f| f.0);
                let stalled = s.data_at.elapsed();
                let (error, got_data) = (s.error.clone(), s.got_data);
                if let Some(at) = s.loud_at {
                    self.loud_at = self.loud_at.max(at);
                }
                drop(s);
                if got_data {
                    self.failed = false;
                    self.retry_wait = RETRY_MIN;
                    if stalled < STALLED {
                        self.patience = REMOTE_STALLED;
                    }
                }
                if let Some(error) = error {
                    self.close();
                    self.fail(part, error);
                    return;
                }
                if self.track == Track::Mic {
                    if stalled > STALLED {
                        self.close();
                        self.fail(part, "no data from the microphone".into());
                        return;
                    }
                    if self.moved() {
                        return;
                    }
                } else if stalled > self.patience {
                    self.patience = (self.patience * 2).min(REMOTE_STALLED_MAX);
                    self.close();
                    self.open();
                    return;
                }
            }
        }
        self.check_silence(silence);
    }

    /// Also for a track that gets nothing at all, such as a computer sound of which the system sends nothing.
    fn check_silence(&mut self, silence: Duration) {
        if self.track == Track::Mic && self.muted.load(Ordering::SeqCst) {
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

    /// Start again with the new default microphone, if there is one. UNVERIFIED: that this process sees the change
    /// without a run loop on its main thread.
    fn moved(&mut self) -> bool {
        if self.device_checked.elapsed() < DEVICE_EVERY {
            return false;
        }
        self.device_checked = Instant::now();
        let new = AudioInputDevice::default_device();
        if self.device.as_ref().map(|d| &d.id) == new.as_ref().map(|d| &d.id) {
            return false;
        }
        self.sink.emit(Event::DeviceChanged {
            track: self.track,
            device: device_name(new.as_ref()),
            reason: RouteReason::Default,
        });
        self.close();
        self.open();
        true
    }

    fn close(&mut self) -> Vec<TrackSummary> {
        match std::mem::replace(&mut self.stage, Stage::Waiting(Instant::now())) {
            Stage::Running(r) => r.close(),
            Stage::Opening(..) | Stage::Waiting(_) => Vec::new(),
        }
    }
}

impl Running {
    /// Stop the stream, then let the writer finish what it has.
    fn close(self) -> Vec<TrackSummary> {
        let _ = self.stream.stop_capture();
        // Drops the callbacks and with them the way into the queue, which ends the writer.
        drop(self.stream);
        // UNVERIFIED that the callbacks are gone at once, so say it as well.
        lock(&self.shared).error.get_or_insert_default();
        if let Some(t) = self.writer {
            let _ = t.join();
        }
        std::mem::take(&mut lock(&self.shared).done)
    }
}

fn open(
    track: Track,
    device: Option<&str>,
    meeting: PathBuf,
    sink: Arc<dyn EventSink>,
    muted: Arc<AtomicBool>,
    share_ended: Arc<AtomicBool>,
) -> Result<Running> {
    let display = display(None)?;
    let filter = SCContentFilter::create()
        .with_display(&display)
        .with_excluding_windows(&[])
        .build()
        .map_err(failure)?;
    // There is no stream without pictures, so ask for as little as possible. UNVERIFIED: 2x2 is accepted.
    let config = SCStreamConfiguration::new()
        .with_width(2)
        .with_height(2)
        .with_fps(1);
    let (config, kind) = if track == Track::Mic {
        // UNVERIFIED: a stream with the microphone and without the sound of the computer.
        (microphone(config, device)?, SCStreamOutputType::Microphone)
    } else {
        let config = config
            .with_captures_audio(true)
            .with_sample_rate(RATE as i32)
            .with_channel_count(2)
            .with_excludes_current_process_audio(true);
        (config, SCStreamOutputType::Audio)
    };

    let shared = Arc::new(Mutex::new(Shared::new()));
    let (send, packets) = mpsc::sync_channel(QUEUE);
    let on_error = {
        let shared = shared.clone();
        ErrorHandler::new(move |e: SCError| stopped(e, &share_ended, &shared))
    };
    let mut stream = SCStream::new_with_delegate(&filter, &config, on_error).map_err(failure)?;
    // Without a receiver for the pictures the system complains in its log about each one.
    stream
        .add_output_handler(|_: CMSampleBuffer, _| {}, SCStreamOutputType::Screen)
        .map_err(failure)?;
    let mute = (track == Track::Mic).then_some(muted);
    let receive = receiver(send, shared.clone(), mute);
    stream.add_output_handler(receive, kind).map_err(failure)?;
    stream.start_capture().map_err(failure)?;
    let started = clock::mono_ns();
    // The user may have looked at a question for a while.
    lock(&shared).data_at = Instant::now();
    let writer = Writer::new(
        track,
        meeting,
        sink,
        shared.clone(),
        started,
        clock::mono_ns,
    );
    let writer = std::thread::spawn(move || writer.run(&packets));
    Ok(Running {
        stream,
        writer: Some(writer),
        shared,
    })
}

/// The settings for the microphone. Without a device the system takes its default one, which it can do also for
/// devices that are not in the list of `AudioInputDevice`, such as an aggregate one. UNVERIFIED on such a device.
fn microphone(
    config: SCStreamConfiguration,
    device: Option<&str>,
) -> Result<SCStreamConfiguration> {
    let config = config
        .with_captures_audio(false)
        .with_captures_microphone(true)
        .map_err(failure)?;
    match device {
        Some(id) => config
            .with_microphone_capture_device_id(id)
            .map_err(failure),
        None => Ok(config),
    }
}

fn device_name(device: Option<&AudioInputDevice>) -> String {
    device.map_or_else(|| "system default".into(), |d| d.name.clone())
}

/// A stream was ended by the system. UNVERIFIED: "Stop sharing" in the menu bar comes as `UserStopped`.
fn stopped(e: SCError, share_ended: &AtomicBool, shared: &Mutex<Shared>) {
    if e.stream_error_code() == Some(SCStreamErrorCode::UserStopped) {
        share_ended.store(true, Ordering::SeqCst);
    } else {
        lock(shared).error.get_or_insert(failure(e).to_string());
    }
}

/// Runs on a queue of the system. It only converts and hands over, so that a slow disk does not hold it up.
fn receiver(
    send: SyncSender<Packet>,
    shared: Arc<Mutex<Shared>>,
    muted: Option<Arc<AtomicBool>>,
) -> impl Fn(CMSampleBuffer, SCStreamOutputType) + Send + Sync + 'static {
    move |buffer, _| {
        let at_ns = mono_at(buffer.presentation_timestamp());
        match samples(&buffer) {
            Ok((rate, mut samples)) => {
                if muted.as_ref().is_some_and(|m| m.load(Ordering::SeqCst)) {
                    samples.fill(0);
                }
                // A full queue leaves a gap, which the writer fills.
                let _ = send.try_send(Packet {
                    at_ns,
                    rate,
                    samples,
                });
            }
            Err(e) => {
                lock(&shared).error.get_or_insert(e);
            }
        }
    }
}

fn samples(buffer: &CMSampleBuffer) -> std::result::Result<(u32, Vec<i16>), String> {
    let format = buffer
        .format_description()
        .ok_or("sound without a description")?;
    let rate = format.audio_sample_rate().ok_or("sound without a rate")?;
    // FLAC takes up to 655350 Hz.
    if !(8_000.0..=384_000.0).contains(&rate) {
        return Err(format!("the rate {rate} Hz is not supported"));
    }
    let layout = Layout {
        bits: format.audio_bits_per_channel().unwrap_or(0),
        float: format.audio_is_float(),
        big_endian: format.audio_is_big_endian(),
    };
    let list = buffer
        .audio_buffer_list()
        .map_err(|e| format!("cannot read the sound: {e}"))?;
    let buffers: Vec<(u32, &[u8])> = list.iter().map(|b| (b.number_channels, b.data())).collect();
    let samples = to_mono(layout, &buffers)
        .ok_or_else(|| format!("cannot read this kind of sound: {layout:?}"))?;
    Ok((rate as u32, samples))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Events(Mutex<Vec<Event>>);

    impl EventSink for Events {
        fn emit(&self, event: Event) {
            self.0.lock().unwrap().push(event);
        }
    }

    fn error(code: SCStreamErrorCode) -> SCError {
        SCError::SCStreamError {
            code,
            message: Some("stopped".into()),
        }
    }

    /// No tracks are opened: nothing here records.
    fn idle(sink: &Arc<Events>, share_ended: &Arc<AtomicBool>) -> AudioCapture {
        let later = Instant::now() + Duration::from_secs(3600);
        let track = |track| TrackState {
            track,
            meeting: PathBuf::new(),
            sink: sink.clone(),
            muted: Arc::default(),
            stage: Stage::Waiting(later),
            retry_wait: RETRY_MIN,
            patience: REMOTE_STALLED,
            failed: false,
            denied: false,
            loud_at: Instant::now(),
            silent: false,
            device: None,
            device_checked: Instant::now(),
            share_ended: share_ended.clone(),
        };
        AudioCapture {
            tracks: [track(Track::Mic), track(Track::Remote)],
            muted: Arc::default(),
            silence: Duration::from_secs(3600),
            share_ended: share_ended.clone(),
            sink: sink.clone(),
        }
    }

    /// A locked screen fails each try at once. Only a try that is held up may wait for the user.
    #[test]
    fn only_a_held_up_opening_counts_as_waiting_for_the_user() {
        let mut capture = idle(&Arc::default(), &Arc::default());
        assert!(!capture.is_opening());
        let (_send, result) = mpsc::channel();
        capture.tracks[0].stage = Stage::Opening(result, Instant::now());
        assert!(!capture.is_opening(), "a try that may fail at once");
        let (_send, result) = mpsc::channel();
        capture.tracks[0].stage = Stage::Opening(result, Instant::now() - HELD_UP);
        assert!(capture.is_opening());
    }

    #[test]
    fn stop_sharing_ends_the_recording_and_starts_nothing_again() {
        let sink = Arc::new(Events::default());
        let share_ended = Arc::new(AtomicBool::new(false));
        let shared = Mutex::new(Shared::new());
        let mut capture = idle(&sink, &share_ended);
        stopped(
            error(SCStreamErrorCode::FailedToStart),
            &share_ended,
            &shared,
        );
        assert!(lock(&shared).error.is_some(), "another error is retried");
        assert_eq!(capture.poll(), Flow::Running);

        let shared = Mutex::new(Shared::new());
        stopped(error(SCStreamErrorCode::UserStopped), &share_ended, &shared);
        assert!(lock(&shared).error.is_none());
        assert_eq!(capture.poll(), Flow::Ended);
        assert_eq!(*sink.0.lock().unwrap(), [Event::ShareEnded]);
    }

    #[test]
    fn a_computer_sound_that_stays_silent_is_warned_about() {
        let sink = Arc::new(Events::default());
        let mut capture = idle(&sink, &Arc::default());
        let minute = Duration::from_secs(60);
        capture.tracks[1].check_silence(minute);
        assert!(capture.status().warnings.is_empty());
        capture.tracks[1].loud_at = Instant::now() - minute;
        capture.tracks[1].check_silence(minute);
        assert_eq!(capture.status().warnings, ["remote: silent for 60 s"]);
        let started = Event::SilenceStarted {
            track: Track::Remote,
            after_s: 60,
        };
        assert_eq!(*sink.0.lock().unwrap(), [started]);
    }

    #[test]
    fn an_unlisted_default_microphone_is_left_to_the_system() {
        let _ = apple_cf::cg::Display::main().id();
        let unset = microphone(SCStreamConfiguration::new(), None).unwrap();
        assert!(unset.captures_microphone());
        assert_eq!(unset.microphone_capture_device_id(), None);
        let set = microphone(SCStreamConfiguration::new(), Some("abc")).unwrap();
        assert_eq!(set.microphone_capture_device_id().as_deref(), Some("abc"));
    }
}
