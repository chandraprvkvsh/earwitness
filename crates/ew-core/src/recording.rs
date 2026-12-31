//! The life of a recording: start, stop, status, mute, and finishing what a crash left. Shared by the app and the
//! command line. The recorders run on their own (see `units`), so they survive this process and the app, and one
//! crashing does not touch the other.

use crate::units::{self, RECORDER, any_active};
use crate::{Artifact, Category, Level, Library, Lock, NewEvent, program};
use ew_types::control::{self, Current, Reply, Request, Status};
use ew_types::{Event, Journal, Source, clock, journal, paths};
use rustix::fs::{FlockOperation, flock};
use rustix::io::Errno;
use std::error::Error;
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process;
use std::time::Duration;

pub type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

/// macOS does not let us record. Holds what the recorder said.
#[derive(Debug)]
pub struct NotAllowed(pub String);

impl std::fmt::Display for NotAllowed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the recorder did not start: {}", self.0)
    }
}

impl Error for NotAllowed {}

/// Somebody stopped the recording before anything was recorded.
#[derive(Debug)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the start was cancelled, nothing is recorded")
    }
}

impl Error for Cancelled {}

const RECORDERS: [Source; 2] = [Source::Audio, Source::Video];

/// Something the user should hear about while a longer action goes on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    Info(String),
    Warning(String),
}

pub type Say<'a> = &'a mut dyn FnMut(Said);

fn warn(say: Say<'_>, what: impl Into<String>) {
    say(Said::Warning(what.into()));
}

/// Whether this build can record at all.
pub const fn supported() -> bool {
    cfg!(any(target_os = "linux", target_os = "macos"))
}

#[derive(Debug, Clone)]
pub struct Start {
    /// Also record a screen or window; the desktop asks which one. On macOS the main display.
    pub video: bool,
    pub title: Option<String>,
    /// Test video instead of the screen.
    pub video_source: Option<String>,
    pub encoder: Option<String>,
    /// Warn after this many seconds of silence.
    pub silence_secs: u64,
}

impl Default for Start {
    fn default() -> Self {
        Self {
            video: false,
            title: None,
            video_source: None,
            encoder: None,
            silence_secs: 60,
        }
    }
}

/// A recording that has ended and is in the list.
#[derive(Debug)]
pub struct Stopped {
    pub id: String,
    pub root: PathBuf,
    pub dir: PathBuf,
    pub files: Vec<Artifact>,
}

/// The recording that runs, or that was cut off and not finished yet.
#[derive(Debug, Clone)]
pub struct Live {
    /// False if the recorders are gone although nobody stopped them.
    pub recording: bool,
    /// The recorder does not record yet. It may wait for the user, whom macOS asks for permission.
    pub starting: bool,
    /// It was stopped, and its files are being finished.
    pub finishing: bool,
    pub meeting: Current,
    pub status: Status,
}

pub fn current() -> Result<Option<Current>> {
    match fs::read(paths::current_file()?) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// The meeting that is being recorded. If it cannot be found out whether a recorder runs, the pointer is believed. A recorder that runs
/// without a pointer could be writing any meeting, so nothing may be deleted or recovered then. Recorders also
/// hold their meeting's directory, which the store checks.
pub fn live() -> Result<Option<String>> {
    match current()? {
        Some(c) => Ok(any_active().unwrap_or(true).then_some(c.id)),
        None if any_active().unwrap_or(false) => Err(
            "a recorder is running but it is not known for which meeting; run `record stop`".into(),
        ),
        None => Ok(None),
    }
}

/// A small lock in the runtime directory. `None` if another process has it and `wait` is false.
fn runtime_lock(name: &str, wait: bool) -> Result<Option<File>> {
    let runtime = paths::runtime_dir()?;
    paths::create_private_dir(&runtime)?;
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(runtime.join(name))?;
    let operation = if wait {
        FlockOperation::LockExclusive
    } else {
        FlockOperation::NonBlockingLockExclusive
    };
    match flock(&file, operation) {
        Ok(()) => Ok(Some(file)),
        Err(Errno::WOULDBLOCK) => Ok(None),
        Err(e) => Err(std::io::Error::from(e).into()),
    }
}

/// Held by `start` until its recorders run and by `stop` while it stops them.
const START_LOCK: &str = "start.lock";
/// Held while the pointer to the current recording is changed.
const POINTER_LOCK: &str = "current.lock";
/// Held while the microphone is switched to the other state.
const MUTE_LOCK: &str = "mute.lock";
/// Held while the files of a stopped recording are finished. The pointer is still there then. One for each meeting,
/// so that the next recording can be stopped meanwhile.
fn finish_lock(id: &str) -> String {
    format!("finish-{id}.lock")
}

/// Whether a stop is finishing the files of this meeting. Only looks, so that two who look do not see each other.
fn finishing(id: &str) -> Result<bool> {
    let runtime = paths::runtime_dir()?;
    Ok(match File::open(runtime.join(finish_lock(id))) {
        Ok(file) => match flock(&file, FlockOperation::NonBlockingLockShared) {
            Ok(()) => false,
            Err(Errno::WOULDBLOCK) => true,
            Err(e) => return Err(std::io::Error::from(e).into()),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(e.into()),
    })
}

fn point_to(now: &Current) -> Result<()> {
    let _lock = runtime_lock(POINTER_LOCK, true)?;
    paths::write_private(&paths::current_file()?, &serde_json::to_vec(now)?)?;
    Ok(())
}

/// Drop the pointer, but only if it still names this meeting.
pub fn forget(id: &str) -> Result<()> {
    let _lock = runtime_lock(POINTER_LOCK, true)?;
    if current()?.is_some_and(|c| c.id == id) {
        fs::remove_file(paths::current_file()?)?;
    }
    Ok(())
}

/// The recorder is ready: from now on a stop saves the recording. Fails if the start was cancelled.
fn begun(id: &str, say: Say<'_>) -> Result<()> {
    let _lock = runtime_lock(POINTER_LOCK, true)?;
    let Some(mut now) = current()?.filter(|c| c.id == id) else {
        return Err(Cancelled.into());
    };
    now.starting = false;
    // It records, which matters more. `status` looks at the recorder too.
    if let Err(e) = paths::write_private(&paths::current_file()?, &serde_json::to_vec(&now)?) {
        warn(say, format!("the recording is not marked as begun: {e}"));
    }
    Ok(())
}

/// Cancel a start that is not ready. Returns its meeting, whose recorder may still have to be stopped.
fn cancel_start() -> Result<Option<String>> {
    let _lock = runtime_lock(POINTER_LOCK, true)?;
    let Some(now) = current()?.filter(|c| c.starting) else {
        return Ok(None);
    };
    fs::remove_file(paths::current_file()?)?;
    Ok(Some(now.id))
}

/// Start recording. Returns the id of the new meeting once sound is really being recorded.
pub fn start(args: &Start, say: Say<'_>) -> Result<String> {
    // Only one start at a time, so that none acts on the units of another.
    let starting = runtime_lock(START_LOCK, false)?
        .ok_or("another `record start` or `record stop` is running")?;
    if any_active()? {
        return Err("a recording is already running".into());
    }
    program(RECORDER)?;
    let old = current()?;
    let runtime = paths::runtime_dir()?;
    // A screen permission belongs to one meeting only.
    let _ = fs::remove_file(runtime.join("portal-token"));

    // The database is left alone until the recorders run: it must not delay or prevent a recording.
    let root = paths::data_dir()?;
    let (id, dir) = crate::prepare(&root, args.title.as_deref(), args.video)?;
    point_to(&Current {
        id: id.clone(),
        dir: dir.clone(),
        video: args.video,
        started_wall_ms: clock::wall_ms(),
        starting: true,
    })?;

    let silence = args.silence_secs.to_string();
    let audio = [
        OsStr::new("audio"),
        "--meeting".as_ref(),
        dir.as_ref(),
        "--silence-secs".as_ref(),
        silence.as_ref(),
    ];
    // Waits until sound is really being recorded.
    let started = units::launch(&id, Source::Audio, &audio).and_then(|()| begun(&id, say));
    if let Err(e) = started {
        let cancelled = current()?.is_none_or(|c| c.id != id);
        // A unit of this name that someone else made must be left running.
        if units::ours(Source::Audio, &id) {
            units::stop(&[Source::Audio]);
        }
        forget(&id)?;
        if let Some(mut library) = open_if_free(&root, say) {
            if let Err(e) = library.register(&id).and_then(|()| library.failed(&id)) {
                warn(say, e.to_string());
            }
            let (level, message, detail) = if cancelled {
                (
                    Level::Info,
                    "The start was cancelled, nothing was recorded",
                    None,
                )
            } else {
                (
                    Level::Error,
                    "The recording did not start",
                    Some(e.to_string()),
                )
            };
            note_on(&mut library, &id, level, message, detail.as_deref());
        }
        return Err(if cancelled { Cancelled.into() } else { e });
    }
    say(Said::Info(format!("Recording to {}", dir.display())));

    let mut video_failed = None;
    if args.video {
        let mut video = vec![OsStr::new("video"), "--meeting".as_ref(), dir.as_ref()];
        if let Some(source) = &args.video_source {
            video.extend([OsStr::new("--source"), source.as_ref()]);
        }
        if let Some(encoder) = &args.encoder {
            video.extend([OsStr::new("--encoder"), encoder.as_ref()]);
        }
        // Sound keeps recording if the screen cannot.
        match units::launch(&id, Source::Video, &video) {
            Ok(()) if args.video_source.is_none() && cfg!(target_os = "linux") => say(Said::Info(
                "Choose a screen or window in the dialog.".into(),
            )),
            Ok(()) => {}
            Err(e) => {
                video_failed = Some(e.to_string());
                warn(say, format!("recording sound only: {e}"));
            }
        }
    }
    // A busy database is left alone: `record stop` adds the meeting.
    let mut library = open_if_free(&root, say);
    if let Some(Err(e)) = library.as_mut().map(|l| l.register(&id)) {
        warn(say, format!("the meeting list is not updated: {e}"));
    }
    if let (Some(library), Some(why)) = (library.as_mut(), &video_failed) {
        let message = "The screen could not be recorded; sound only";
        note_on(library, &id, Level::Warning, message, Some(why));
    }
    drop(starting);
    // Only now that the new recording runs, finish earlier ones that were cut off.
    // One that is being finished just now was not cut off.
    if let Some(old) = old.filter(|old| !finishing(&old.id).unwrap_or(false)) {
        warn(
            say,
            format!("the last recording was cut off: {}", old.dir.display()),
        );
        if !old.dir.starts_with(&root)
            && let Err(e) = make_playback(&old.dir)
        {
            warn(say, e.to_string());
        }
    }
    if let Some(mut library) = library {
        match catch_up(&mut library, None, Some(&id), false) {
            Ok(errors) => tell(&errors, say),
            Err(e) => warn(say, e.to_string()),
        }
    }
    Ok(id)
}

/// Best effort, as all of the activity log.
fn note_on(library: &mut Library, id: &str, level: Level, message: &str, detail: Option<&str>) {
    let _ = library.log(&NewEvent {
        category: Category::Recording,
        level,
        meeting: Some(id),
        message,
        detail,
    });
}

fn open_if_free(root: &Path, say: Say<'_>) -> Option<Library> {
    Library::try_open(root).unwrap_or_else(|e| {
        let why = advice(root, &e);
        warn(say, format!("the meeting list is not updated: {why}"));
        None
    })
}

/// What the user can do about an error of the meeting list.
pub fn advice(root: &Path, error: &crate::Error) -> String {
    if !error.is_corrupt() {
        return error.to_string();
    }
    format!(
        "{error}. The database {} is damaged: move it away, with its -wal and -shm files, then run \
         `record recover`. The list is rebuilt from the recordings; text that only the database held is lost, \
         and an unfinished deletion must be repeated.",
        root.join(crate::DB_FILE).display()
    )
}

/// Stop both recorders. Stopping a unit that has already gone reports an error, so look at the result instead.
fn stop_units() -> Result<()> {
    units::stop(&RECORDERS);
    if any_active()? {
        return Err("the recorder did not stop".into());
    }
    Ok(())
}

/// The recorder may appear only after its start was cancelled.
fn end_cancelled(id: Option<&str>) {
    if id.is_some_and(|id| units::ours(Source::Audio, id)) {
        units::stop(&[Source::Audio]);
    }
}

/// Stop recording and finish the files. A start that is not ready is cancelled. `None` if that happened, or if the
/// recorders ran without saying for which meeting; everything that was cut off is finished then.
pub fn stop(say: Say<'_>) -> Result<Option<Stopped>> {
    // "Nothing is being recorded" is no fault of ours.
    let had = current().is_ok_and(|c| c.is_some());
    let done = stop_recording(say);
    if let Err(e) = &done
        && had
        && let Ok(root) = paths::data_dir()
    {
        let message = "Stopping the recording failed";
        crate::note(
            &root,
            Category::Recording,
            Level::Error,
            message,
            Some(&e.to_string()),
        );
    }
    done
}

fn stop_recording(say: Say<'_>) -> Result<Option<Stopped>> {
    // While this is held no new recording can begin, so the units are those of the pointer.
    let mut cancelled = None;
    let stopping = loop {
        if let Some(lock) = runtime_lock(START_LOCK, false)? {
            break lock;
        }
        // A start can hold the lock for minutes, while the user is asked for permission.
        if let Some(id) = cancel_start()? {
            cancelled = Some(id);
        }
        end_cancelled(cancelled.as_deref());
        std::thread::sleep(Duration::from_millis(50));
    };
    if cancelled.is_some() {
        // Also if the start was killed meanwhile.
        end_cancelled(cancelled.as_deref());
        say(Said::Info(
            "The start was cancelled. Nothing was recorded.".into(),
        ));
        return Ok(None);
    }
    let Some(now) = current()? else {
        if any_active()? {
            stop_units()?;
            drop(stopping);
            recover(None, say)?;
            return Ok(None);
        }
        return Err("nothing is being recorded".into());
    };
    // Nobody else can take it while the start lock is held.
    if finishing(&now.id)? {
        return Err("the recording is already being finished".into());
    }
    stop_units()?;
    let _finishing = runtime_lock(&finish_lock(&now.id), true)?;
    drop(stopping);
    // The data directory of this recording, even if the setting has changed since.
    let root = now
        .dir
        .parent()
        .and_then(Path::parent)
        .ok_or("the pointer to the recording is damaged")?;
    if !now.dir.exists() {
        forget(&now.id)?;
        return Err("the recording is no longer there".into());
    }
    let finished = Library::open(root).and_then(|mut library| {
        let made = library.finalise(&now.id, &mut make_playback)?;
        Ok((made, library.store().show(&now.id)?))
    });
    let (made, saved) = match finished {
        Ok(done) => done,
        Err(e) => {
            // Note the stop and make the playback file all the same, then let go of the pointer.
            let _lock = Lock::acquire(root)?;
            if !journal::read(&now.dir)?
                .iter()
                .any(|r| r.event == Event::MeetingStopped)
            {
                Journal::open(&now.dir, Source::Cli)?.write(Event::MeetingStopped)?;
            }
            if let Err(e) = make_playback(&now.dir) {
                warn(say, e.to_string());
            }
            forget(&now.id)?;
            let what = if e.is_corrupt() {
                advice(root, &e)
            } else {
                format!("{e}; run `record recover`")
            };
            return Err(format!(
                "the recording is kept in {}, but the meeting list was not updated: {what}",
                now.dir.display()
            )
            .into());
        }
    };
    forget(&now.id)?;
    if let Err(e) = made {
        warn(say, e.to_string());
    }
    Ok(Some(Stopped {
        id: now.id,
        root: root.to_owned(),
        dir: now.dir.clone(),
        files: saved.files,
    }))
}

fn tell(errors: &[(String, String)], say: Say<'_>) {
    for (id, error) in errors {
        warn(say, format!("meeting {id}: {error}"));
    }
}

/// Run the recorder's recovery on one meeting.
fn make_playback(meeting: &Path) -> std::result::Result<(), String> {
    if !meeting.join("parts").is_dir() {
        return Ok(());
    }
    let done = program(RECORDER)
        .map_err(|e| e.to_string())
        .and_then(|recorder| {
            process::Command::new(recorder)
                .args([
                    OsStr::new("recover"),
                    "--meeting".as_ref(),
                    meeting.as_ref(),
                ])
                .output()
                .map_err(|e| e.to_string())
        })?;
    if !done.status.success() {
        return Err(format!(
            "could not make the playback file; the recording itself is kept: {}",
            reason(&done)
        ));
    }
    Ok(())
}

/// Why the recorder failed: its own last word, or else the end of what it wrote.
fn reason(done: &process::Output) -> String {
    let text = String::from_utf8_lossy(&done.stderr);
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    if let Some(said) = lines
        .iter()
        .rev()
        .find_map(|l| l.strip_prefix("ew-recorder: "))
    {
        return said.to_owned();
    }
    if lines.is_empty() {
        return done.status.to_string();
    }
    lines[lines.len().saturating_sub(5)..].join("\n")
}

/// Finish deletions, close off cut-off meetings and make missing playback files. Returns what failed.
pub fn catch_up(
    library: &mut Library,
    only: Option<&str>,
    live: Option<&str>,
    retry: bool,
) -> Result<Vec<(String, String)>> {
    let report = library.recover(live)?;
    let mut errors = report.errors;
    errors.extend(library.finish_playback(only, live, retry, &mut make_playback)?);
    Ok(errors)
}

/// Finish the files of recordings that were cut off, and interrupted deletions.
pub fn recover(meeting: Option<&Path>, say: Say<'_>) -> Result<()> {
    let root = paths::data_dir()?;
    let mut library = Library::open(&root).map_err(|e| advice(&root, &e))?;
    let live = live()?;
    let only = match meeting {
        Some(path) => {
            // Compare the real directories, however the path was spelled.
            let path = fs::canonicalize(path)?;
            let id = path
                .file_name()
                .and_then(OsStr::to_str)
                .filter(|id| crate::valid_id(id))
                .ok_or("not a meeting directory")?;
            if fs::canonicalize(root.join("meetings").join(id))? != path {
                return Err("not a meeting of this data directory".into());
            }
            if live.as_deref() == Some(id) {
                return Err("this meeting is still being recorded".into());
            }
            Some(id.to_owned())
        }
        None => None,
    };
    tell(
        &catch_up(&mut library, only.as_deref(), live.as_deref(), true)?,
        say,
    );
    Ok(())
}

fn ask(source: Source, request: &Request) -> Result<Status> {
    match control::call(source, request)? {
        Reply::Status(s) => Ok(s),
        Reply::Error { message } => Err(message.into()),
    }
}

/// Record silence instead of the microphone, or stop doing so. Fails if it is not certain that this happened.
pub fn mute(muted: bool) -> Result<Status> {
    if current()?.is_none() {
        return Err("nothing is being recorded".into());
    }
    let status = ask(Source::Audio, &Request::Mute { muted }).map_err(|e| {
        format!(
            "the microphone was NOT {}: {e}",
            if muted { "muted" } else { "unmuted" }
        )
    })?;
    if status.mic_muted != muted {
        return Err(format!(
            "the microphone was NOT {}",
            if muted { "muted" } else { "unmuted" }
        )
        .into());
    }
    Ok(status)
}

/// Mute the microphone, or unmute it if it is muted. One at a time, so that two quick presses of a key are two steps.
pub fn toggle_mute() -> Result<Status> {
    if current()?.is_none() {
        return Err("nothing is being recorded".into());
    }
    let _turn = runtime_lock(MUTE_LOCK, true)?;
    let now = ask(Source::Audio, &Request::Status)
        .map_err(|e| format!("the microphone was NOT switched: {e}"))?;
    mute(!now.mic_muted)
}

const NOT_YET: &str = if cfg!(target_os = "macos") {
    "video: not recording yet"
} else {
    "video: not recording yet (waiting for the share dialog?)"
};

/// What is being recorded. `None` if nothing is.
pub fn status() -> Result<Option<Live>> {
    let Some(now) = current()? else {
        return Ok(None);
    };
    let mut all = Status::default();
    let mut recording = false;
    let mut starting = now.starting;
    for source in RECORDERS {
        if source == Source::Video && (!now.video || starting) {
            continue;
        }
        let name = source.as_str();
        // While the recorder answers there is no need to ask systemd, which costs a process each time.
        let answer = ask(source, &Request::Status);
        if answer.is_err() && !units::is_running(source)? {
            all.warnings
                .push(format!("{name}: the recorder is not running"));
            continue;
        }
        recording = true;
        match answer {
            Ok(s) => {
                starting &= s.tracks.is_empty();
                all.mic_muted |= s.mic_muted;
                all.tracks.extend(s.tracks);
                all.warnings.extend(s.warnings);
            }
            Err(_) if source == Source::Video => {
                all.warnings.push(NOT_YET.into());
            }
            Err(_) if starting => {}
            Err(e) => all.warnings.push(format!("{name}: no answer: {e}")),
        }
    }
    let finishing = finishing(&now.id)?;
    // The recorders are meant to be gone then.
    if finishing {
        all.warnings.clear();
    }
    Ok(Some(Live {
        recording,
        starting: starting && recording,
        finishing,
        meeting: now,
        status: all,
    }))
}
