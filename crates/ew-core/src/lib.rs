//! Orchestration shared by the app and command-line tools: the life of a meeting from start to deletion.
//!
//! Making playback files is passed in as a function, because it runs in the recorder's process.

pub mod clip;
pub mod health;
pub mod jobs;
pub mod markdown;
pub mod media;
pub mod recording;
pub mod settings;
pub mod supervisor;
mod text;
pub mod thermal;
mod units;
pub mod work;

use ew_store::{State, meeting_dir};
use ew_types::job::{Chunk, Language};
use ew_types::notes::{Notes, NotesInput, Template};
use ew_types::{Event, Journal, Source, journal, paths};
use std::io;
use std::path::{Path, PathBuf};

pub use ew_intel as intel;
pub use ew_models as models;
pub use ew_store::{
    Action, Artifact, Can, Category, Citation, Claim, DB_FILE, Details, Edit, Error, Filter, Hit,
    ItemRef, Job, KEEP_DAYS, KEEP_EVENTS, Level, Lock, LogEntry, Meeting, NewEvent, Overview,
    Passage, Progress, Quote, Report, Result, SavedAnswer, Scope, Segment, Store, Stored,
    StoredNotes, Text, Usage, Written, roman, valid_id,
};
pub use text::{clean, escaped, typed};

/// Makes the playback files of the meeting in a directory. An error leaves the recording as it is.
pub type Playback<'a> = &'a mut dyn FnMut(&Path) -> std::result::Result<(), String>;

const NO_PLAYBACK: &str =
    "there is no verified playback file; the recording is kept, `record recover` tries again";

/// A program that is installed next to this one.
pub fn program(name: &str) -> recording::Result<PathBuf> {
    let me = std::env::current_exe()?;
    // On macOS this can be the link that was used to start it.
    let path = me.canonicalize().unwrap_or(me).with_file_name(name);
    if !path.is_file() {
        return Err(format!("{} is missing", path.display()).into());
    }
    Ok(path)
}

/// Read the meetings without waiting for a process that is changing them, such as one that finishes a long recording.
/// `None` if there is no database yet.
pub fn read(root: &Path) -> Result<Option<Store>> {
    match Store::read(root) {
        // Made by an older version: opening it for writing brings it up to date.
        Err(Error::TooOld) => {
            drop(Library::open(root)?);
            Store::read(root)
        }
        done => done,
    }
}

/// Note something in the activity log, if that can be done at once. Never waits and never fails: the log must not
/// hold up or break what it is about.
pub fn note(root: &Path, category: Category, level: Level, message: &str, detail: Option<&str>) {
    // Nothing is made for someone who has never recorded.
    if !root.join(DB_FILE).exists() {
        return;
    }
    if let Ok(Some(mut library)) = Library::try_open(root) {
        let _ = library.log(&NewEvent {
            category,
            level,
            meeting: None,
            message,
            detail,
        });
    }
}

/// Create the directory and journal of a new meeting. Needs no database, so that nothing there can stop a
/// recording from starting.
pub fn prepare(root: &Path, title: Option<&str>, video: bool) -> io::Result<(String, PathBuf)> {
    let id = uuid::Uuid::new_v4().to_string();
    let dir = meeting_dir(root, &id).map_err(io::Error::other)?;
    paths::create_private_dir(&dir)?;
    Journal::open(&dir, Source::Cli)?.write(Event::MeetingStarted {
        id: id.clone(),
        title: title.map(str::to_owned),
        video,
    })?;
    // The names of the journal and of the new directories.
    paths::sync_dir(&dir)?;
    if let Some(meetings) = dir.parent() {
        paths::sync_dir(meetings)?;
    }
    paths::sync_dir(root)?;
    Ok((id, dir))
}

/// The meetings of one data directory, held for exclusive use until dropped.
pub struct Library {
    lock: Lock,
    store: Store,
}

impl Library {
    pub fn open(root: &Path) -> Result<Self> {
        let lock = Lock::acquire(root)?;
        let store = Store::open(&lock)?;
        Ok(Self { lock, store })
    }

    /// As [`Library::open`], but `None` at once if another process is using the data directory.
    pub fn try_open(root: &Path) -> Result<Option<Self>> {
        let Some(lock) = Lock::try_acquire(root)? else {
            return Ok(None);
        };
        let store = Store::open(&lock)?;
        Ok(Some(Self { lock, store }))
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Enter a prepared meeting that is about to be recorded.
    pub fn register(&mut self, id: &str) -> Result<()> {
        self.store.sync_meeting(&self.lock, id, State::Recording)?;
        // A stop may have been quicker.
        if journal::read(&self.store.meeting_dir(id)?)?
            .iter()
            .any(|r| r.event == Event::MeetingStopped)
        {
            return Ok(());
        }
        // A recovery may have taken it in as cut off before its recorder had started.
        self.store.set_state(&self.lock, id, State::Recording)
    }

    /// Note that a meeting could not be recorded.
    pub fn failed(&mut self, id: &str) -> Result<()> {
        self.store.set_state(&self.lock, id, State::Failed)
    }

    /// Close off a meeting whose recorders have stopped. The inner error says why there is no verified playback
    /// file; the recording is kept then.
    pub fn finalise(
        &mut self,
        id: &str,
        playback: Playback<'_>,
    ) -> Result<std::result::Result<(), String>> {
        let dir = self.store.meeting_dir(id)?;
        self.store.sync_meeting(&self.lock, id, State::Finalizing)?;
        self.store.set_state(&self.lock, id, State::Finalizing)?;
        if !journal::read(&dir)?
            .iter()
            .any(|r| r.event == Event::MeetingStopped)
        {
            Journal::open(&dir, Source::Cli)?.write(Event::MeetingStopped)?;
        }
        let made = playback(&dir);
        self.store.sync_meeting(&self.lock, id, State::Queued)?;
        self.store.set_state(&self.lock, id, State::Queued)?;
        let missing = self.store.note_playback(&self.lock, id)?;
        Ok(made.and_then(|()| {
            if missing {
                Err(NO_PLAYBACK.to_owned())
            } else {
                Ok(())
            }
        }))
    }

    /// Finish deletions and close off meetings that were cut off. `live` is the meeting being recorded.
    pub fn recover(&mut self, live: Option<&str>) -> Result<Report> {
        self.store.recover(&self.lock, live)
    }

    /// Make the playback files that are missing, of one meeting or all. An attempt that failed before is
    /// repeated only with `retry`. Returns what failed.
    pub fn finish_playback(
        &mut self,
        only: Option<&str>,
        live: Option<&str>,
        retry: bool,
        playback: Playback<'_>,
    ) -> Result<Vec<(String, String)>> {
        let mut errors = Vec::new();
        let ids = if retry {
            self.store.with_screen_originals(live)?
        } else {
            self.store.without_playback_attempt(live)?
        };
        for id in ids {
            if only.is_some_and(|o| o != id) {
                continue;
            }
            let made = playback(&self.store.meeting_dir(&id)?);
            let synced = self
                .store
                .sync_meeting(&self.lock, &id, State::Interrupted)
                .and_then(|()| self.store.note_playback(&self.lock, &id));
            match (made, synced) {
                (Err(e), _) => errors.push((id, e)),
                (_, Err(e)) => errors.push((id, e.to_string())),
                (_, Ok(true)) => errors.push((id, NO_PLAYBACK.to_owned())),
                _ => {}
            }
        }
        Ok(errors)
    }

    /// Queue finished recordings that have not been transcribed.
    pub fn enqueue_new(&mut self) -> Result<usize> {
        self.store.enqueue_new(&self.lock)
    }

    /// Queue one meeting. See [`Store::enqueue`].
    pub fn enqueue(&mut self, id: &str, language: Option<Language>, again: bool) -> Result<()> {
        self.store.enqueue(&self.lock, id, language, again)
    }

    /// Queue the notes of one meeting. See [`Store::enqueue_notes`].
    pub fn enqueue_notes(&mut self, id: &str, template: Option<Template>) -> Result<()> {
        self.store.enqueue_notes(&self.lock, id, template)
    }

    pub fn set_title(&mut self, id: &str, title: &str) -> Result<()> {
        self.store.set_title(&self.lock, id, title)
    }

    /// Say what a meeting is in, before it is transcribed.
    pub fn set_language(&mut self, id: &str, language: Language) -> Result<()> {
        self.store.set_language(&self.lock, id, language)
    }

    /// Correct what was said. See [`Store::set_text`].
    pub fn set_text(&mut self, segment: i64, text: &str) -> Result<()> {
        self.store.set_text(&self.lock, segment, text)
    }

    /// Give a speaker a name; an empty one takes it back.
    pub fn name_speaker(&mut self, id: &str, speaker: i64, name: &str) -> Result<()> {
        self.store.name_speaker(&self.lock, id, speaker, name)
    }

    pub fn edit_item(&mut self, item: ItemRef, edit: &Edit) -> Result<()> {
        self.store.edit_item(&self.lock, item, edit)
    }

    pub fn remove_item(&mut self, item: ItemRef) -> Result<()> {
        self.store.remove_item(&self.lock, item)
    }

    fn next_job(&mut self, only: Option<&str>, can: Can) -> Result<Option<Job>> {
        self.store.next_job(&self.lock, only, can)
    }

    fn notes_input(&self, id: &str) -> Result<NotesInput> {
        self.store.notes_input(id)
    }

    fn save_notes(&mut self, job: &Job, notes: &Notes) -> Result<Claim> {
        self.store.save_notes(&self.lock, job, notes)
    }

    fn postpone_job(&mut self, job: &Job, why: &str) -> Result<()> {
        self.store.postpone_job(&self.lock, job, why)
    }

    fn save_plan(&mut self, job: &Job, chunks: &[Chunk]) -> Result<Claim> {
        self.store.save_plan(&self.lock, job, chunks)
    }

    fn save_text(&mut self, job: &Job, index: usize, text: &Text) -> Result<Claim> {
        self.store.save_text(&self.lock, job, index, text)
    }

    fn finish_job(&mut self, job: &Job) -> Result<Claim> {
        self.store.finish_job(&self.lock, job)
    }

    fn release_job(&mut self, job: &Job) -> Result<()> {
        self.store.release_job(&self.lock, job)
    }

    fn fail_job(&mut self, job: &Job, error: &str) -> Result<bool> {
        self.store.fail_job(&self.lock, job, error)
    }

    fn requeue_running(&mut self) -> Result<()> {
        self.store.requeue_running(&self.lock)
    }

    /// Note something in the activity log. See [`note`] where the data directory is not held already.
    pub fn log(&mut self, event: &NewEvent<'_>) -> Result<()> {
        self.store.log(&self.lock, event)
    }

    /// See [`Store::log_journal`].
    pub fn log_journal(&mut self, id: &str) -> Result<()> {
        self.store.log_journal(&self.lock, id)
    }

    /// See [`Store::delete`].
    pub fn delete(&mut self, id: &str, scope: Scope, live: Option<&str>) -> Result<bool> {
        self.store.delete(&self.lock, id, scope, live)
    }
}

/// Why there is no answer.
#[derive(Debug)]
pub enum AskError {
    Store(Error),
    Model(ew_intel::Fault),
}

impl std::fmt::Display for AskError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Store(e) => e.fmt(f),
            Self::Model(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for AskError {}

impl From<Error> for AskError {
    fn from(e: Error) -> Self {
        Self::Store(e)
    }
}

impl From<ew_intel::Fault> for AskError {
    fn from(e: ew_intel::Fault) -> Self {
        Self::Model(e)
    }
}

/// Answer a question from one meeting or from all, and keep the answer. `None` if it was not found. The data
/// directory is not held while the model thinks.
pub fn ask(
    root: &Path,
    model: &dyn ew_intel::Model,
    question: &str,
    only: Option<&str>,
) -> std::result::Result<Option<SavedAnswer>, AskError> {
    const HITS: u32 = 24;
    // Fails at once for a meeting that is not there.
    if let Some(id) = only {
        Library::open(root)?.store.show(id)?;
    }
    let terms = ew_intel::ask::terms(model, question)?;
    let passages = Library::open(root)?.store.passages(&terms, only, HITS)?;
    let Some(answer) = ew_intel::ask::answer(model, question, &passages)? else {
        return Ok(None);
    };
    let mut library = Library::open(root)?;
    let Library { lock, store } = &mut library;
    Ok(Some(store.save_answer(
        lock,
        only,
        question,
        &answer.text,
        &answer.cites,
        &answer.read,
    )?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// What the recorder would have written.
    fn recorded(dir: &Path) {
        let part = dir.join("parts/001");
        paths::create_private_dir(&part).unwrap();
        fs::write(part.join("mic.flac"), b"sound").unwrap();
        fs::write(part.join("screen.mp4"), b"picture").unwrap();
    }

    #[test]
    fn start_and_stop_create_and_finalise_a_meeting() {
        let root = tempfile::tempdir().unwrap();
        let (id, dir) = prepare(root.path(), Some("standup"), true).unwrap();
        let mut library = Library::open(root.path()).unwrap();
        library.register(&id).unwrap();
        assert_eq!(
            library.store().show(&id).unwrap().meeting.state,
            "recording"
        );
        assert!(matches!(
            library.delete(&id, Scope::Everything, None),
            Err(Error::Recording)
        ));
        recorded(&dir);
        let made = library
            .finalise(&id, &mut |dir| {
                // Stands for a verified remux.
                fs::create_dir(dir.join("derived")).unwrap();
                fs::rename(
                    dir.join("parts/001/screen.mp4"),
                    dir.join("derived/screen-001.mp4"),
                )
                .unwrap();
                Ok(())
            })
            .unwrap();
        assert_eq!(made, Ok(()));
        let found = library.store().show(&id).unwrap();
        assert_eq!(found.meeting.state, "queued");
        assert_eq!(found.meeting.title.as_deref(), Some("standup"));
        assert!(found.meeting.video && found.meeting.duration_s.is_some());
        let files: Vec<_> = found.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(files, ["derived/screen-001.mp4", "parts/001/mic.flac"]);
    }

    /// The app registers a meeting after its start, which a quick stop may have overtaken.
    #[test]
    fn a_meeting_that_was_stopped_is_not_marked_as_recording_again() {
        let root = tempfile::tempdir().unwrap();
        let (id, dir) = prepare(root.path(), None, false).unwrap();
        recorded(&dir);
        let mut library = Library::open(root.path()).unwrap();
        library.finalise(&id, &mut |_| Ok(())).unwrap().unwrap_err();
        library.register(&id).unwrap();
        assert_eq!(library.store().show(&id).unwrap().meeting.state, "queued");
    }

    #[test]
    fn a_failed_playback_file_keeps_the_recording_and_is_tried_again() {
        let root = tempfile::tempdir().unwrap();
        let (id, dir) = prepare(root.path(), None, true).unwrap();
        recorded(&dir);
        let mut library = Library::open(root.path()).unwrap();
        let made = library
            .finalise(&id, &mut |_| Err("cannot".into()))
            .unwrap();
        assert_eq!(made, Err("cannot".into()));
        assert!(dir.join("parts/001/screen.mp4").exists());
        assert_eq!(library.store().show(&id).unwrap().meeting.state, "queued");
        let mut tried = Vec::new();
        let again = library
            .finish_playback(None, None, false, &mut |_| panic!("failed before"))
            .unwrap();
        assert!(again.is_empty());
        library
            .finish_playback(None, None, true, &mut |d| {
                tried.push(d.to_owned());
                Ok(())
            })
            .unwrap();
        assert_eq!(tried, std::slice::from_ref(&dir));
        // Never for the meeting being recorded.
        let errors = library
            .finish_playback(None, Some(&id), true, &mut |_| panic!("live"))
            .unwrap();
        assert!(errors.is_empty());
        // Starting a recording does not wait for another command.
        assert!(Library::try_open(root.path()).unwrap().is_none());
        drop(library);
        assert!(Library::try_open(root.path()).unwrap().is_some());
    }
}
