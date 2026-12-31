//! What systemd does for the recorders on Linux, for systems without it: one process for each recorder, which starts
//! it again after a crash. Locks say who runs, because process numbers are used again.
//!
//! Two files for each recorder in the runtime directory:
//! - `audio.supervisor`: locked by the supervisor alone. Holds its process number.
//! - `audio.recorder`: locked by the supervisor and, through its standard input, by the recorder. So the lock is held
//!   until both are gone, also if the supervisor is killed. Holds the recorder's process number and the meeting.

use crate::program;
use crate::recording::{self, NotAllowed, Result};
use crate::units::RECORDER;
use crate::work::RUNNER;
use ew_types::control::{self, NOT_ALLOWED};
use ew_types::{Source, brand, paths};
use rustix::fs::{FlockOperation, flock};
use rustix::process::{Pid, Signal, kill_process};
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

/// Hidden command of the command line program that runs [`run`].
pub const COMMAND: &str = "supervise";

struct Limits {
    /// Without a sign from a recorder that does not record yet.
    start: Duration,
    /// Until it records, with signs. It waits for the user then, who looks at a question of the system.
    answer: Duration,
    /// Without a sign from one that records.
    watchdog: Duration,
}

/// The first and the last are the same as in the systemd units.
const LIMITS: Limits = Limits {
    start: Duration::from_secs(20),
    answer: Duration::from_secs(300),
    watchdog: Duration::from_secs(60),
};
const STOP_LIMIT: Duration = Duration::from_secs(60);
/// The pause before a recorder is started again doubles with each failure in a row, up to the longest one. While the
/// display of a Mac sleeps the screen cannot be recorded, so giving up after a few seconds would lose the rest.
const RESTART_PAUSE: Duration = Duration::from_millis(200);
const RESTART_PAUSE_MAX: Duration = Duration::from_secs(30);
/// Failures in a row after which it is given up: about 12 minutes of trying.
const GIVE_UP: u32 = 30;
/// A recorder that ran this long worked: what ends it then is a new failure.
const WORKED: Duration = Duration::from_secs(60);
/// The same for a run that was ready: it recorded.
const RECORDED: Duration = Duration::from_secs(10);
/// Debug builds take the longest pause from this, in milliseconds, so that giving up can be tested.
const PAUSE_ENV: &str = "EARWITNESS_RESTART_PAUSE_MS";
/// The user declined to share the screen, or the system did not allow it. Trying again cannot help.
const NO_RESTART: [i32; 2] = [3, 4];

const TICK: Duration = Duration::from_millis(50);
/// A log file is moved away at the next start when it is larger.
const LOG_LIMIT: u64 = 5 << 20;

fn file(source: Source, kind: &str) -> Result<PathBuf> {
    Ok(paths::runtime_dir()?.join(format!("{}.{kind}", source.as_str())))
}

fn open(source: Source, kind: &str) -> Result<File> {
    paths::create_private_dir(&paths::runtime_dir()?)?;
    Ok(OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(file(source, kind)?)?)
}

/// What the holder of a lock wrote, or `None` if nobody holds it.
fn held(source: Source, kind: &str) -> Result<Option<String>> {
    let mut file = open(source, kind)?;
    // Shared, so that two who only look do not see each other.
    match flock(&file, FlockOperation::NonBlockingLockShared) {
        Ok(()) => Ok(None),
        Err(rustix::io::Errno::WOULDBLOCK) => {
            let mut text = String::new();
            (&mut file).take(1000).read_to_string(&mut text)?;
            Ok(Some(text))
        }
        Err(e) => Err(std::io::Error::from(e).into()),
    }
}

/// Lock for as long as the file is open. Somebody may be looking just now, so try for a moment.
fn hold(source: Source, kind: &str) -> Result<File> {
    let file = open(source, kind)?;
    let begun = Instant::now();
    loop {
        match flock(&file, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => return Ok(file),
            Err(rustix::io::Errno::WOULDBLOCK) if begun.elapsed() < Duration::from_secs(1) => {
                std::thread::sleep(TICK);
            }
            Err(rustix::io::Errno::WOULDBLOCK) => {
                return Err(format!("another {} recorder is running", source.as_str()).into());
            }
            Err(e) => return Err(std::io::Error::from(e).into()),
        }
    }
}

fn note(mut file: &File, text: &str) -> std::io::Result<()> {
    file.set_len(0)?;
    file.seek(SeekFrom::Start(0))?;
    file.write_all(text.as_bytes())
}

pub(crate) fn is_running(source: Source) -> Result<bool> {
    Ok(held(source, "recorder")?.is_some())
}

pub(crate) fn ours(source: Source, id: &str) -> bool {
    held(source, "recorder").is_ok_and(|text| text.is_some_and(|t| t.contains(id)))
}

/// Where the recorder writes what happens.
pub(crate) fn log_file(of: &str) -> Result<PathBuf> {
    let name = format!("{of}.log");
    let home = std::env::var_os("HOME").filter(|_| cfg!(target_os = "macos"));
    Ok(match home {
        Some(home) => PathBuf::from(home)
            .join("Library/Logs")
            .join(brand::NAME)
            .join(name),
        None => paths::runtime_dir()?.join(name),
    })
}

pub(crate) fn open_log(of: &str) -> Result<(PathBuf, File)> {
    let path = log_file(of)?;
    if let Some(dir) = path.parent() {
        paths::create_private_dir(dir)?;
    }
    if path.metadata().is_ok_and(|m| m.len() > LOG_LIMIT) {
        fs::rename(&path, path.with_extension("old.log"))?;
    }
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&path)?;
    Ok((path, log))
}

/// Start a supervisor and with it the recorder. Returns when sound is recorded, or when the recorder for the screen
/// has started.
pub(crate) fn launch(id: &str, source: Source, args: &[&OsStr]) -> Result<()> {
    let (path, log) = open_log(source.as_str())?;
    let before = log.metadata()?.len();
    let mut child = Command::new(program(RUNNER)?)
        .args([COMMAND, source.as_str(), id, "--"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(log)
        .spawn()?;
    // Closed when this function returns or this process ends. A supervisor that is not ready then gives up.
    let _alive = child.stdin.take();
    let mut answer = String::new();
    if let Some(out) = child.stdout.take() {
        // Ends in any case: the supervisor has a time limit, and its end closes the pipe.
        BufReader::new(out).read_line(&mut answer)?;
    }
    // The app must not collect dead processes. The command line ends soon anyway.
    std::thread::spawn(move || child.wait());
    if answer.trim() == READY {
        return Ok(());
    }
    let mut said = String::new();
    let mut log = File::open(&path)?;
    log.seek(SeekFrom::Start(before))?;
    log.take(1 << 20).read_to_string(&mut said)?;
    let last = |prefix: &str| said.lines().rev().find_map(|l| l.strip_prefix(prefix));
    // The recorder's own reason, or else that of the supervisor, which ends as every command does.
    let why = last(&format!("{RECORDER}: ")).or_else(|| last("error: "));
    if let Some(why) = why.filter(|w| w.starts_with(NOT_ALLOWED)) {
        return Err(NotAllowed(why.to_owned()).into());
    }
    Err(format!(
        "the recorder did not start: {}; see {}",
        why.unwrap_or("it gave no reason"),
        path.display()
    )
    .into())
}

fn pid(text: &str) -> Option<Pid> {
    Pid::from_raw(text.lines().next()?.parse().ok()?)
}

/// Ask the supervisor to stop, or the recorder itself if its supervisor is gone. A number is only used while the
/// process that wrote it holds its lock.
fn signal(source: Source, signal: Signal) {
    let find = |kind| held(source, kind).ok().flatten().and_then(|t| pid(&t));
    if let Some(pid) = find("supervisor").or_else(|| find("recorder")) {
        let _ = kill_process(pid, signal);
    }
}

pub(crate) fn stop(sources: &[Source]) {
    for s in sources {
        signal(*s, Signal::TERM);
    }
    let running = |s: &Source| is_running(*s).unwrap_or(false);
    let begun = Instant::now();
    // Longer than the supervisor waits before it uses force.
    while sources.iter().any(running) && begun.elapsed() < STOP_LIMIT + Duration::from_secs(5) {
        std::thread::sleep(TICK);
    }
    for s in sources.iter().filter(|s| running(s)) {
        signal(*s, Signal::KILL);
        std::thread::sleep(Duration::from_millis(500));
        // Its recorder, if that was the supervisor.
        if running(s) {
            signal(*s, Signal::KILL);
        }
    }
    let begun = Instant::now();
    while sources.iter().any(running) && begun.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(TICK);
    }
}

const READY: &str = "ready";

enum Message {
    Stop,
    /// The recorder of this start is ready or still alive.
    Line(usize, String),
}

/// How one start of the recorder ended.
enum End {
    /// Also if it was asked to stop.
    Good,
    /// It must not be started again.
    Final,
    Bad(String),
}

/// Holds off idle sleep of a Mac for as long as the process `pid` lives. `caffeinate` watches that process itself, so
/// this also ends after a crash or a kill.
fn caffeinate(pid: u32) -> std::io::Result<Child> {
    Command::new("/usr/bin/caffeinate")
        .args(["-i", "-w", &pid.to_string()])
        // The pipe of the launcher must not stay open with it.
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}

/// Keeps a Mac from idle sleep while this value lives, for work that must not stop half way. Other systems do not go to
/// sleep in the middle of work of their own accord, so it does nothing there.
pub(crate) struct Awake(Option<Child>);

impl Awake {
    pub(crate) fn hold() -> Self {
        if !cfg!(target_os = "macos") {
            return Self(None);
        }
        let child = caffeinate(std::process::id());
        if let Err(e) = &child {
            ew_types::log_line!("the Mac may go to sleep during this work: {e}");
        }
        Self(child.ok())
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        if let Some(child) = &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn keep_awake(pid: u32) {
    if !cfg!(target_os = "macos") {
        return;
    }
    match caffeinate(pid) {
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(e) => ew_types::log_line!("supervisor: the Mac may go to sleep while recording: {e}"),
    }
}

/// Start the recorder and keep it running until it ends by itself or this process gets SIGTERM.
pub fn run(source: Source, id: &str, args: &[std::ffi::OsString]) -> Result<()> {
    // Away from the terminal and the app that started this, which may end.
    let _ = rustix::process::setsid();
    rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o077));
    let own = hold(source, "supervisor")?;
    note(&own, &format!("{}\n", std::process::id()))?;
    let lock = hold(source, "recorder")?;
    note(&lock, &format!("\n{id}\n"))?;
    // This one covers the pauses between two starts of the recorder.
    keep_awake(std::process::id());

    let (send, messages) = mpsc::channel();
    let mut signals = signal_hook::iterator::Signals::new([
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGINT,
    ])?;
    let stop = send.clone();
    std::thread::spawn(move || {
        for _ in signals.forever() {
            let _ = stop.send(Message::Stop);
        }
    });

    // Whether it was ready once. Until then somebody waits for it, and is gone when standard input closes.
    let told = Arc::new(AtomicBool::new(false));
    let left = Arc::new(AtomicBool::new(false));
    let (stop, begun, gone) = (send.clone(), told.clone(), left.clone());
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
        if !begun.load(Ordering::SeqCst) {
            gone.store(true, Ordering::SeqCst);
            let _ = stop.send(Message::Stop);
        }
    });

    let longest = tested(PAUSE_ENV).unwrap_or(RESTART_PAUSE_MAX);
    let mut failures = 0;
    for start in 0.. {
        let begun = Instant::now();
        let mut child = Command::new(program(RECORDER)?)
            .args(args)
            .env(brand::NOTIFY_ENV, "1")
            // Keeps the lock while the recorder lives.
            .stdin(lock.try_clone()?)
            .stdout(Stdio::piped())
            .spawn()?;
        // And this one a recorder that goes on although this process was killed.
        keep_awake(child.id());
        let noted = note(&lock, &format!("{}\n{id}\n", child.id()));
        if let Err(e) = noted {
            // It could not be stopped later if this process were killed, but it can record.
            ew_types::log_line!("supervisor: cannot note the recorder: {e}");
        }
        listen(&mut child, start, send.clone());
        let mut ready = false;
        let end = watch(source, &mut child, start, &messages, &LIMITS, &mut || {
            ready = true;
            if !told.swap(true, Ordering::SeqCst) {
                // Whoever started this may have given up.
                let mut out = std::io::stdout();
                let _ = writeln!(out, "{READY}").and_then(|()| out.flush());
            }
        })?;
        let told = told.load(Ordering::SeqCst);
        if !told && left.load(Ordering::SeqCst) {
            // Nobody else is there to do it.
            recording::forget(id)?;
            return Err("the program that started this has ended".into());
        }
        match end {
            End::Good | End::Final => return Ok(()),
            // Nobody waits for a recorder that never got ready: a failed start is told, not repeated.
            End::Bad(why) if !told => return Err(why.into()),
            End::Bad(why) => ew_types::log_line!("supervisor: {why}; starting the recorder again"),
        }
        // A run that recorded for a while was no failed start, however often it happens.
        let recorded = ready && begun.elapsed() >= RECORDED;
        if recorded || begun.elapsed() >= WORKED {
            failures = 0;
        }
        failures += 1;
        if gives_up(failures, begun.elapsed()) {
            return Err(format!("the recorder failed {GIVE_UP} times in a row").into());
        }
        // A stop during the pause counts too.
        if stopped_during(&messages, pause_after(failures, longest)) {
            return Ok(());
        }
    }
    Ok(())
}

fn tested(name: &str) -> Option<Duration> {
    std::env::var(name)
        .ok()
        .filter(|_| cfg!(debug_assertions))
        .and_then(|ms| ms.parse().ok())
        .map(Duration::from_millis)
}

/// Only quick failures end the trying. A run that reached a time limit took long enough to be tried again, as under
/// systemd: a recorder started while the Mac is locked is ended for giving no sign, for as long as that lasts.
fn gives_up(failures: u32, ran: Duration) -> bool {
    failures >= GIVE_UP && ran < LIMITS.start
}

fn pause_after(failures: u32, longest: Duration) -> Duration {
    (RESTART_PAUSE * 2_u32.saturating_pow(failures.saturating_sub(1))).min(longest)
}

/// Wait, unless asked to stop. Lines that the last recorder left behind do not end the wait.
fn stopped_during(messages: &Receiver<Message>, pause: Duration) -> bool {
    let end = Instant::now() + pause;
    loop {
        match messages.recv_timeout(end.saturating_duration_since(Instant::now())) {
            Ok(Message::Stop) => return true,
            Ok(Message::Line(..)) => {}
            Err(RecvTimeoutError::Timeout) => return false,
            Err(RecvTimeoutError::Disconnected) => {
                std::thread::sleep(end.saturating_duration_since(Instant::now()));
                return false;
            }
        }
    }
}

/// Pass on what the recorder writes.
fn listen(child: &mut Child, start: usize, send: Sender<Message>) {
    if let Some(out) = child.stdout.take() {
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(|l| l.ok()) {
                if send.send(Message::Line(start, line)).is_err() {
                    break;
                }
            }
        });
    }
}

fn watch(
    source: Source,
    child: &mut Child,
    start: usize,
    messages: &Receiver<Message>,
    limits: &Limits,
    ready: &mut dyn FnMut(),
) -> Result<End> {
    // The screen has no sign of being ready: the user may have to answer a question first.
    let notifies = source == Source::Audio;
    if !notifies {
        ready();
    }
    let begun = Instant::now();
    let (mut is_ready, mut heard) = (!notifies, begun);
    let mut failure = None;
    loop {
        match messages.recv_timeout(TICK) {
            Ok(Message::Stop) => {
                finish(child)?;
                return Ok(End::Good);
            }
            Ok(Message::Line(from, line)) if from == start => {
                heard = Instant::now();
                if line == READY && !is_ready {
                    is_ready = true;
                    ready();
                } else if let Some(why) = line.strip_prefix(control::FAILED) {
                    failure = Some(why.to_owned());
                }
            }
            Ok(Message::Line(..)) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => std::thread::sleep(TICK),
        }
        if let Some(status) = child.try_wait()? {
            return Ok(ended(status));
        }
        if !notifies {
            continue;
        }
        let limit = if is_ready {
            limits.watchdog
        } else {
            limits.start
        };
        let why = if heard.elapsed() > limit {
            format!("the recorder gave no sign for {} s", limit.as_secs())
        } else if !is_ready && begun.elapsed() > limits.answer {
            let s = limits.answer.as_secs();
            format!("nothing was recorded within {s} s; was a question of the system left open?")
        } else {
            continue;
        };
        child.kill()?;
        child.wait()?;
        // What the recorder said it could not do says more than that it did not begin.
        return Ok(End::Bad(match failure {
            Some(f) if !is_ready && f.starts_with(NOT_ALLOWED) => f,
            Some(f) if !is_ready => format!("{why}: {f}"),
            _ => why,
        }));
    }
}

fn ended(status: ExitStatus) -> End {
    match status.code() {
        Some(0) => End::Good,
        Some(code) if NO_RESTART.contains(&code) => End::Final,
        _ => End::Bad(format!("the recorder ended with {status}")),
    }
}

/// Let the recorder finish its files, but not for ever.
fn finish(child: &mut Child) -> Result<()> {
    if let Some(pid) = i32::try_from(child.id()).ok().and_then(Pid::from_raw) {
        let _ = kill_process(pid, Signal::TERM);
    }
    let begun = Instant::now();
    while child.try_wait()?.is_none() {
        if begun.elapsed() > STOP_LIMIT {
            child.kill()?;
            child.wait()?;
            break;
        }
        std::thread::sleep(TICK);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHORT: Limits = Limits {
        start: Duration::from_millis(400),
        answer: Duration::from_millis(1500),
        watchdog: Duration::from_secs(60),
    };

    /// Watch a stand-in for the recorder. Whether it was ready, and why it was ended.
    fn watched(script: &str) -> (bool, String) {
        let mut child = Command::new("sh")
            .args(["-c", script])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (send, messages) = mpsc::channel();
        listen(&mut child, 0, send);
        let mut ready = false;
        let end = watch(Source::Audio, &mut child, 0, &messages, &SHORT, &mut || {
            ready = true;
        });
        let why = match end.unwrap() {
            End::Bad(why) => why,
            End::Good | End::Final => String::new(),
        };
        (ready, why)
    }

    #[test]
    fn a_start_may_wait_for_the_user_but_not_for_ever() {
        let signs = |n| format!("for i in $(seq {n}); do echo alive; sleep 0.1; done;");
        // Longer than a silent start may take.
        let (ready, why) = watched(&format!("{} echo ready", signs(8)));
        assert!(ready && why.is_empty(), "{why}");
        let (ready, why) = watched(&format!("{} exec sleep 9", signs(80)));
        assert!(!ready && why.contains("nothing was recorded"), "{why}");
        let (ready, why) = watched("exec sleep 9");
        assert!(!ready && why.contains("no sign"), "{why}");
        // The reason that the recorder gave is told.
        let (_, why) = watched("echo failed no display; exec sleep 9");
        assert!(
            why.contains("no sign") && why.ends_with("no display"),
            "{why}"
        );
        let (_, why) = watched(&format!("echo 'failed {NOT_ALLOWED}: x'; exec sleep 9"));
        assert!(why.starts_with(NOT_ALLOWED), "{why}");
    }

    #[test]
    fn the_pause_grows_and_trying_lasts_minutes() {
        let pause = |n| pause_after(n, RESTART_PAUSE_MAX);
        assert_eq!(pause(1), Duration::from_millis(200));
        assert_eq!(pause(2), Duration::from_millis(400));
        assert_eq!(pause(GIVE_UP), RESTART_PAUSE_MAX);
        assert_eq!(pause(u32::MAX), RESTART_PAUSE_MAX);
        let all: Duration = (1..GIVE_UP).map(pause).sum();
        assert!(all > Duration::from_secs(10 * 60), "{all:?}");
        assert!(!gives_up(GIVE_UP - 1, Duration::ZERO));
        assert!(gives_up(GIVE_UP, Duration::ZERO));
        assert!(!gives_up(GIVE_UP + 9, LIMITS.start));
    }

    #[test]
    fn a_stop_ends_the_pause_and_a_line_does_not() {
        let (send, messages) = mpsc::channel();
        send.send(Message::Line(0, "alive".into())).unwrap();
        let begun = Instant::now();
        assert!(!stopped_during(&messages, Duration::from_millis(100)));
        assert!(begun.elapsed() >= Duration::from_millis(100));
        send.send(Message::Line(0, "alive".into())).unwrap();
        send.send(Message::Stop).unwrap();
        assert!(stopped_during(&messages, Duration::from_secs(60)));
    }
}
