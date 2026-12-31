//! Recording process. Started by systemd or our own supervisor for the command line tool or the app, one process for sound
//! and one for the screen. SIGTERM or SIGINT ends the recording properly.

mod server;

use clap::{Args, Parser, Subcommand, ValueEnum};
use ew_capture::disk;
use ew_capture::{
    AudioConfig, CaptureBackend, CaptureConfig, CaptureError, Encoder, EventSink, Flow, Mode,
    PlatformCapture, TestPicture, VideoConfig, VideoSource, recover_video,
};
use ew_types::control::{Reply, Request};
use ew_types::{Event, Journal, Source, clock, journal, paths};
use server::Call;
use signal_hook::consts::{SIGINT, SIGTERM};
use signal_hook::iterator::Signals;
use std::error::Error;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Exit codes after which the recorder must not be started again: the user refused to share the screen, or the
/// system does not let us record.
const EXIT_DECLINED: u8 = 3;
const EXIT_NO_PERMISSION: u8 = 4;
const TICK: Duration = Duration::from_millis(100);
const SLOW_TICK: Duration = Duration::from_secs(5);

#[derive(Parser)]
#[command(
    version,
    about = "Recording process; normally started by the app or the command line tool"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Record the microphone and the computer's sound
    Audio {
        #[command(flatten)]
        common: Common,
        /// Warn after this many seconds of silence
        #[arg(long, default_value_t = 60)]
        silence_secs: u64,
    },
    /// Record the screen
    Video {
        #[command(flatten)]
        common: Common,
        /// portal (on macOS the main display), on macOS display:NUMBER, or for tests: test-ball, test-flash,
        /// pipewire:NODE
        #[arg(long, default_value = "portal")]
        source: String,
        #[arg(long, value_enum, default_value_t = EncoderArg::X264)]
        encoder: EncoderArg,
    },
    /// Make missing playback files after a crash
    Recover {
        #[command(flatten)]
        common: Common,
    },
}

#[derive(Args)]
struct Common {
    /// Meeting directory
    #[arg(long)]
    meeting: PathBuf,
}

#[derive(Clone, Copy, ValueEnum)]
enum EncoderArg {
    X264,
    Nvenc,
}

/// Something for the main loop to do.
enum Message {
    Stop,
    Call(Call),
}

fn main() -> ExitCode {
    let result = match Cli::parse().command {
        Command::Audio {
            common,
            silence_secs,
        } => record_audio(&common.meeting, silence_secs),
        Command::Video {
            common,
            source,
            encoder,
        } => record_video(&common.meeting, &source, encoder),
        Command::Recover { common } => recover(&common.meeting),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            ew_types::log_line!("ew-recorder: {e}");
            match e.downcast_ref() {
                Some(CaptureError::ShareDeclined) => ExitCode::from(EXIT_DECLINED),
                Some(CaptureError::Permission(_)) => ExitCode::from(EXIT_NO_PERMISSION),
                _ => ExitCode::FAILURE,
            }
        }
    }
}

type Write = Box<dyn FnMut(Event) -> io::Result<()> + Send>;

/// Journals events. A failing journal must not stop the recording, but the failure is kept and shown.
struct Sink {
    write: Mutex<Write>,
    failure: Mutex<Option<String>>,
}

impl Sink {
    fn open(meeting: &Path, source: Source) -> io::Result<Arc<Self>> {
        let mut journal = Journal::open(meeting, source)?;
        Ok(Arc::new(Self::new(Box::new(move |event| {
            journal.write(event)
        }))))
    }

    fn new(write: Write) -> Self {
        Self {
            write: Mutex::new(write),
            failure: Mutex::new(None),
        }
    }

    /// The first event that could not be written, if any. It stays: the record is missing from then on.
    fn failure(&self) -> Option<String> {
        self.failure
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

impl EventSink for Sink {
    fn emit(&self, event: Event) {
        ew_types::log_line!("{event:?}");
        if let Event::TrackFailed { message, .. } = &event {
            notify::failed(message);
        }
        let mut write = self.write.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(e) = write(event) {
            ew_types::log_line!("cannot write the journal: {e}");
            let mut failure = self.failure.lock().unwrap_or_else(|e| e.into_inner());
            failure.get_or_insert_with(|| e.to_string());
        }
    }
}

/// Whether to start with the microphone muted: after a crash, stay muted if the user had muted it. If the journal
/// cannot be read, they may have.
fn start_muted(meeting: &Path) -> bool {
    match journal::read(meeting) {
        Ok(records) => journal::last_mute(&records),
        // Nothing was ever noted.
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => {
            ew_types::log_line!("cannot read the journal, so the microphone starts muted: {e}");
            true
        }
    }
}

fn record_audio(meeting: &Path, silence_s: u64) -> Result<(), Box<dyn Error>> {
    let muted = start_muted(meeting);
    let mode = Mode::Audio(AudioConfig { muted, silence_s });
    run(meeting, Source::Audio, mode)
}

fn record_video(meeting: &Path, source: &str, encoder: EncoderArg) -> Result<(), Box<dyn Error>> {
    let token_file = paths::runtime_dir()?.join("portal-token");
    let source = match source {
        "portal" => VideoSource::Portal {
            token_file: token_file.clone(),
        },
        "test-ball" => VideoSource::Test(TestPicture::Ball),
        "test-flash" => VideoSource::Test(TestPicture::Flash),
        other => match other.split_once(':') {
            Some(("pipewire", node)) => VideoSource::PipeWire { node: node.into() },
            Some(("display", number)) => VideoSource::Display(number.parse()?),
            _ => return Err(format!("unknown video source {other}").into()),
        },
    };
    let encoder = match encoder {
        EncoderArg::X264 => Encoder::X264,
        EncoderArg::Nvenc => Encoder::Nvenc,
    };
    run(
        meeting,
        Source::Video,
        Mode::Video(VideoConfig { source, encoder }),
    )?;
    // Only a crashed recorder may reuse the permission.
    let _ = std::fs::remove_file(token_file);
    Ok(())
}

fn recover(meeting: &Path) -> Result<(), Box<dyn Error>> {
    let sink = Sink::open(meeting, Source::Video)?;
    let failed = Arc::new(Mutex::new(Vec::new()));
    let (journal, list) = (sink.clone(), failed.clone());
    recover_video(meeting, &move |event: Event| {
        if let Event::TrackFailed { part, message, .. } = &event {
            let mut list = list.lock().unwrap_or_else(|e| e.into_inner());
            list.push(format!("screen part {part}: {message}"));
        }
        journal.emit(event);
    })?;
    let mut failed = failed.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(e) = sink.failure() {
        failed.push(format!("cannot write the journal: {e}"));
    }
    // The command that started this shows the last line.
    if !failed.is_empty() {
        return Err(failed.join("; ").into());
    }
    Ok(())
}

fn run(meeting: &Path, source: Source, mode: Mode) -> Result<(), Box<dyn Error>> {
    // Held until this process ends: it tells deletion and recovery that the meeting is in use.
    let _meeting = paths::hold_meeting(meeting)?;
    paths::create_private_dir(&paths::runtime_dir()?)?;
    let sink = Sink::open(meeting, source)?;
    sink.emit(Event::ProcessStarted {
        pid: std::process::id(),
        version: env!("CARGO_PKG_VERSION").into(),
        boot_id: clock::boot_id(),
    });

    let (messages, inbox) = mpsc::channel();
    let capturing = Arc::new(AtomicBool::new(false));
    let mut signals = Signals::new([SIGTERM, SIGINT])?;
    {
        let (messages, capturing) = (messages.clone(), capturing.clone());
        std::thread::spawn(move || {
            for _ in signals.forever() {
                // Nothing is recorded while the screen share dialog waits for an answer.
                if !capturing.load(Ordering::SeqCst) || messages.send(Message::Stop).is_err() {
                    std::process::exit(0);
                }
            }
        });
    }

    let mut capture = PlatformCapture::default();
    let config = CaptureConfig {
        meeting: meeting.to_owned(),
        mode,
    };
    let started = giving_signs(SLOW_TICK, notify::alive, || {
        capture.start(config, sink.clone() as Arc<dyn EventSink>)
    });
    if let Err(e) = started {
        if matches!(e, CaptureError::ShareDeclined) {
            sink.emit(Event::ShareDeclined);
        }
        return Err(e.into());
    }
    capturing.store(true, Ordering::SeqCst);
    let socket = paths::socket(source)?;
    if let Err(e) = server::listen(&socket, messages) {
        // Recording matters more than remote control.
        ew_types::log_line!("no control socket: {e}");
    }

    let result = record(&mut capture, &inbox, &sink, meeting);
    capture.stop();
    let _ = std::fs::remove_file(&socket);
    sink.emit(Event::ProcessStopped);
    result
}

/// Give signs of life while something takes its time: macOS may show a question first, and answers only then.
fn giving_signs<T>(every: Duration, sign: impl Fn() + Send, work: impl FnOnce() -> T) -> T {
    let (done, wait) = mpsc::channel::<()>();
    std::thread::scope(|s| {
        s.spawn(move || {
            while wait.recv_timeout(every) == Err(RecvTimeoutError::Timeout) {
                sign();
            }
        });
        let result = work();
        drop(done);
        result
    })
}

fn record(
    capture: &mut PlatformCapture,
    inbox: &mpsc::Receiver<Message>,
    sink: &Sink,
    meeting: &Path,
) -> Result<(), Box<dyn Error>> {
    let mut ready = false;
    let mut slow = Instant::now();
    let mut suspended = clock::suspended_ns();
    loop {
        match inbox.recv_timeout(TICK) {
            Ok(Message::Stop) => return Ok(()),
            Ok(Message::Call(call)) => {
                let free = disk::free_bytes(meeting).ok();
                let reply = answer(capture, &call.request, sink, free);
                let _ = call.reply.send(reply);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => std::thread::sleep(TICK),
        }
        if capture.poll()? == Flow::Ended {
            return Ok(());
        }
        if !ready && !capture.status().tracks.is_empty() {
            ready = true;
            notify::ready();
        }
        if slow.elapsed() >= SLOW_TICK {
            slow = Instant::now();
            // Before anything is recorded only the user may take long.
            if ready || capture.is_opening() {
                notify::alive();
            }
            let now = clock::suspended_ns();
            let ms = now.saturating_sub(suspended) / 1_000_000;
            if ms > 500 {
                sink.emit(Event::Suspended { ms });
            }
            suspended = now;
        }
    }
}

fn answer(
    capture: &mut dyn CaptureBackend,
    request: &Request,
    sink: &Sink,
    free: Option<u64>,
) -> Reply {
    if let Request::Mute { muted } = *request {
        // Journal first: if we crash in between, the restarted recorder must know the user's wish.
        sink.emit(Event::MicMuted { muted });
        if let Err(e) = capture.mute_mic(muted) {
            return Reply::Error {
                message: e.to_string(),
            };
        }
    }
    let mut status = capture.status();
    if let Some(e) = sink.failure() {
        status.warnings.push(format!(
            "the journal cannot be written ({e}): events are missing, and a restarted recorder may not know \
             that the microphone was muted"
        ));
    }
    // Sound goes on for as long as it can, so only say it. The screen ends at this point.
    if free.is_some_and(|free| free < disk::STOP_FREE) {
        status.warnings.push(
            "less than 2 GB of disk space left: make room, or the recording will have gaps".into(),
        );
    }
    Reply::Status(status)
}

/// Tells systemd or our own supervisor that recording has begun and that this process is not stuck.
mod notify {
    use std::io::Write;

    pub fn ready() {
        #[cfg(target_os = "linux")]
        let _ = sd_notify::notify(&[sd_notify::NotifyState::Ready]);
        say("ready");
    }

    pub fn alive() {
        #[cfg(target_os = "linux")]
        let _ = sd_notify::notify(&[sd_notify::NotifyState::Watchdog]);
        say("alive");
    }

    /// Only the supervisor needs this: systemd has its own start limit.
    pub fn failed(why: &str) {
        say(&format!(
            "{}{}",
            ew_types::control::FAILED,
            why.replace('\n', " ")
        ));
    }

    /// The supervisor may be gone. Recording goes on without it.
    fn say(what: &str) {
        if std::env::var_os(ew_types::brand::NOTIFY_ENV).is_some() {
            let mut out = std::io::stdout();
            let _ = writeln!(out, "{what}").and_then(|()| out.flush());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ew_capture::TrackSummary;
    use ew_types::control::Status;

    #[derive(Default)]
    struct Fake {
        muted: bool,
    }

    impl CaptureBackend for Fake {
        fn start(&mut self, _: CaptureConfig, _: Arc<dyn EventSink>) -> ew_capture::Result<()> {
            Ok(())
        }
        fn poll(&mut self) -> ew_capture::Result<Flow> {
            Ok(Flow::Running)
        }
        fn stop(&mut self) -> Vec<TrackSummary> {
            Vec::new()
        }
        fn mute_mic(&mut self, muted: bool) -> ew_capture::Result<()> {
            self.muted = muted;
            Ok(())
        }
        fn status(&self) -> Status {
            Status {
                mic_muted: self.muted,
                ..Status::default()
            }
        }
    }

    #[test]
    fn a_slow_start_gives_signs_until_it_is_done() {
        let signs = std::sync::atomic::AtomicUsize::new(0);
        let sign = || {
            signs.fetch_add(1, Ordering::SeqCst);
        };
        let tick = Duration::from_millis(20);
        assert_eq!(giving_signs(tick, sign, || 7), 7);
        giving_signs(tick, sign, || std::thread::sleep(tick * 20));
        let seen = signs.load(Ordering::SeqCst);
        assert!(seen >= 3, "{seen}");
        std::thread::sleep(tick * 5);
        assert_eq!(signs.load(Ordering::SeqCst), seen);
    }

    #[test]
    fn a_journal_that_cannot_be_read_keeps_the_microphone_muted() {
        let dir = tempfile::tempdir().unwrap();
        // A new meeting has made no wish.
        assert!(!start_muted(dir.path()));
        std::fs::create_dir(dir.path().join(journal::FILE)).unwrap();
        assert!(start_muted(dir.path()));
    }

    #[test]
    fn mute_and_track_events_that_cannot_be_journaled_are_shown() {
        let full = || Sink::new(Box::new(|_| Err(io::ErrorKind::StorageFull.into())));
        let warned = |reply| match reply {
            Reply::Status(s) => s.warnings.iter().any(|w| w.contains("journal")),
            Reply::Error { .. } => false,
        };
        let mut capture = Fake::default();
        let reply = answer(&mut capture, &Request::Mute { muted: true }, &full(), None);
        assert!(capture.muted, "muted all the same");
        assert!(warned(reply));
        // A track event, then somebody asks how it goes.
        let sink = full();
        sink.emit(Event::ShareEnded);
        assert!(warned(answer(&mut capture, &Request::Status, &sink, None)));
    }

    #[test]
    fn a_nearly_full_disk_is_told_while_sound_is_recorded() {
        let sink = Sink::new(Box::new(|_| Ok(())));
        let warnings = |free| match answer(&mut Fake::default(), &Request::Status, &sink, free) {
            Reply::Status(s) => s.warnings,
            Reply::Error { message } => panic!("{message}"),
        };
        assert!(warnings(Some(disk::STOP_FREE)).is_empty() && warnings(None).is_empty());
        let low = warnings(Some(disk::STOP_FREE - 1));
        assert!(low.len() == 1 && low[0].contains("disk space"), "{low:?}");
    }

    #[test]
    fn a_recovery_that_makes_no_playback_file_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("parts/001");
        paths::create_private_dir(&part).unwrap();
        std::fs::write(part.join("screen.mp4"), b"not a recording").unwrap();
        let error = recover(dir.path()).unwrap_err().to_string();
        assert!(error.contains("no complete fragment"), "{error}");
    }
}
