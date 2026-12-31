//! Deleting a meeting or some of its media. The intent is committed first, so that a crash at any point is
//! finished by the next recovery. Success is reported only after the result has been checked.

use crate::backup;
use crate::fsx::{self, Dir, cstring};
use crate::log::{self, Category, Level, NewEvent};
use crate::{DB_FILE, Error, Lock, Result, State, Store};
use ew_types::{clock, paths};
use rusqlite::params;
use std::ffi::CStr;
use std::fs::{self, File};
use std::io;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Screen recordings and poster; sound and text are kept.
    Video,
    /// Sound; picture and text are kept.
    Audio,
    /// All media; text is kept.
    AudioVideo,
    /// The whole meeting, its text and the saved answers that cite it.
    Everything,
}

impl Scope {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Video => "video",
            Self::Audio => "audio",
            Self::AudioVideo => "audio-video",
            Self::Everything => "everything",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        [Self::Video, Self::Audio, Self::AudioVideo, Self::Everything]
            .into_iter()
            .find(|scope| scope.as_str() == s)
    }

    pub(crate) const fn video(self) -> bool {
        matches!(self, Self::Video | Self::AudioVideo | Self::Everything)
    }

    pub(crate) const fn audio(self) -> bool {
        matches!(self, Self::Audio | Self::AudioVideo | Self::Everything)
    }

    /// Whether a file in `parts/NNN` or `derived` belongs to this scope.
    pub(crate) fn covers(self, name: &[u8]) -> bool {
        match kind_of(name) {
            "video" => self.video(),
            "audio" => self.audio(),
            _ => self == Self::Everything,
        }
    }
}

/// What a file in `parts/NNN` or `derived` holds, judged by the names this program writes, including the
/// work files of an unfinished conversion.
pub(crate) fn kind_of(name: &[u8]) -> &'static str {
    let is = |stem: &str| {
        name.strip_prefix(stem.as_bytes())
            .is_some_and(|rest| matches!(rest.first(), Some(b'.' | b'-')))
    };
    if is("screen") || is("poster") {
        "video"
    } else if is("mic") || is("remote") || is("mix") {
        "audio"
    } else {
        "other"
    }
}

/// The tables with a `meeting_id` that are emptied when a whole meeting goes, after `qa`, in this order.
const MEETING_ROWS: [&str; 12] = [
    "events",
    "settled_items",
    "item_evidence",
    "chapters",
    "action_items",
    "highlights",
    "notes",
    "segments",
    "speakers",
    "jobs",
    "parts",
    "artifacts",
];

/// What goes from `artifacts` and `parts` when only some media does.
const VIDEO_ROWS: [(&str, &str); 2] = [
    ("artifacts", "kind = 'video'"),
    ("parts", "track = 'screen'"),
];
const AUDIO_ROWS: [(&str, &str); 2] = [
    ("artifacts", "kind = 'audio'"),
    ("parts", "track IN ('mic','remote')"),
];

fn media_rows(scope: Scope) -> impl Iterator<Item = (&'static str, &'static str)> {
    let video = scope.video().then_some(VIDEO_ROWS);
    let audio = scope.audio().then_some(AUDIO_ROWS);
    video.into_iter().chain(audio).flatten()
}

/// Points after which a deletion may be interrupted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Intent,
    /// One file, link or directory removed.
    Unlinked,
    FilesSynced,
    Rows,
    Optimized,
    Vacuumed,
    Truncated,
    Verified,
    Receipt,
}

pub(crate) type Hook<'a> = &'a mut dyn FnMut(Step) -> Result<()>;

impl Store {
    /// Delete, and return only once it is done and checked. `live` is the meeting being recorded, if any.
    /// `false`: the meeting has nothing of this kind, so nothing was deleted or noted.
    pub fn delete(
        &mut self,
        lock: &Lock,
        id: &str,
        scope: Scope,
        live: Option<&str>,
    ) -> Result<bool> {
        self.delete_with(lock, id, scope, live, &mut |_| Ok(()))
    }

    pub(crate) fn delete_with(
        &mut self,
        _lock: &Lock,
        id: &str,
        scope: Scope,
        live: Option<&str>,
        hook: Hook<'_>,
    ) -> Result<bool> {
        // Fails on a bad id or a linked directory, before anything is committed.
        let (_, meeting) = fsx::open_meeting(self.root(), id)?;
        let state = self.state_of(id)?.ok_or(Error::NotFound)?;
        if live == Some(id)
            || state == State::Recording.as_str()
            || state == State::Finalizing.as_str()
        {
            return Err(Error::Recording);
        }
        // Held until the end, so that no recorder can begin to write meanwhile.
        let _claim = self.claim(id)?;
        // A deletion that could never be carried out must not be queued.
        if let (Some(meeting), false) = (&meeting, scope == Scope::Everything) {
            media_dirs(meeting)?;
        }
        if scope != Scope::Everything && !self.has_media(id, meeting.as_ref(), scope)? {
            return Ok(false);
        }
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO deletions (meeting_id, scope, requested_ms) VALUES (?1, ?2, ?3)",
            params![id, scope.as_str(), clock::wall_ms() as i64],
        )?;
        let receipt = tx.last_insert_rowid();
        // Without its sound a meeting cannot be transcribed. Its picture is not needed for that, and notes are made
        // from the text, which stays.
        if scope.audio() {
            tx.execute(
                "UPDATE jobs SET state = 'cancelled', checkpoint = NULL
                 WHERE meeting_id = ?1 AND state IN ('queued','running','failed')
                   AND (stage <> 'notes' OR ?2)",
                params![id, scope == Scope::Everything],
            )?;
        }
        tx.commit()?;
        let done = hook(Step::Intent).and_then(|()| self.carry_out(receipt, id, scope, hook));
        done.map_err(|e| {
            self.log_unfinished(id, &e);
            Error::Pending(Box::new(e))
        })?;
        Ok(true)
    }

    /// Whether there is a file or a row that this scope of some media would remove.
    fn has_media(&self, id: &str, meeting: Option<&Dir>, scope: Scope) -> Result<bool> {
        if let Some(meeting) = meeting {
            for dir in media_dirs(meeting)? {
                if dir
                    .entries()?
                    .iter()
                    .any(|e| scope.covers(e.name.to_bytes()))
                {
                    return Ok(true);
                }
            }
        }
        for (table, which) in media_rows(scope) {
            let found: bool = self.conn.query_row(
                &format!("SELECT EXISTS(SELECT 1 FROM {table} WHERE meeting_id = ?1 AND {which})"),
                [id],
                |r| r.get(0),
            )?;
            if found {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Best effort: the failure is reported whether or not it can be noted.
    fn log_unfinished(&self, id: &str, error: &Error) {
        let _ = log::add_once(
            &self.conn,
            &NewEvent {
                category: Category::Deletion,
                level: Level::Error,
                meeting: Some(id),
                message: "A deletion did not finish; it is tried again",
                detail: Some(&error.to_string()),
            },
        );
    }

    /// Exclusive use of a meeting's files. A worker that reads them is asked to stop, and is gone when this
    /// returns. A recorder is not disturbed.
    fn claim(&self, id: &str) -> Result<Option<File>> {
        const PATIENCE: Duration = Duration::from_secs(15);
        let dir = self.meeting_dir(id)?;
        let begun = Instant::now();
        let mut stop = None;
        loop {
            match paths::claim_meeting(&dir) {
                Ok(Some(claim)) => return Ok(Some(claim)),
                Ok(None) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(e.into()),
            }
            // Worker processes hold this as well, recorders do not.
            let worker = self.root().join(paths::WORKER_LOCK);
            if paths::try_lock(&worker)?.is_some() && stop.is_none() {
                // The worker may have ended between the two looks.
                return match paths::claim_meeting(&dir)? {
                    Some(claim) => Ok(Some(claim)),
                    None => Err(Error::Recording),
                };
            }
            if stop.is_none() {
                stop = paths::try_lock(&self.root().join(paths::STOP_LOCK))?;
            }
            if begun.elapsed() > PATIENCE {
                return Err(Error::Busy);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Finish deletions that a crash or an error interrupted. Returns how many were finished, and what failed.
    pub(crate) fn resume_deletions(&mut self) -> Result<(usize, Vec<(String, String)>)> {
        let pending: Vec<(i64, String, String)> = self
            .conn
            .prepare(
                "SELECT id, meeting_id, scope FROM deletions WHERE completed_ms IS NULL ORDER BY id",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<std::result::Result<_, _>>()?;
        let (mut done, mut errors) = (0, Vec::new());
        for (receipt, id, scope) in pending {
            let Some(scope) = Scope::parse(&scope) else {
                errors.push((id, "unknown deletion scope".into()));
                continue;
            };
            let finished = self
                .claim(&id)
                .and_then(|_claim| self.carry_out(receipt, &id, scope, &mut |_| Ok(())));
            match finished {
                Ok(()) => done += 1,
                Err(e) => {
                    self.log_unfinished(&id, &e);
                    errors.push((id, e.to_string()));
                }
            }
        }
        Ok((done, errors))
    }

    /// Every step may be repeated.
    fn carry_out(&mut self, receipt: i64, id: &str, scope: Scope, hook: Hook<'_>) -> Result<()> {
        // The copy from before an upgrade holds what is to be deleted.
        backup::remove(self.root())?;
        self.remove_files(id, scope, hook)?;
        hook(Step::FilesSynced)?;
        self.remove_rows(id, scope)?;
        hook(Step::Rows)?;
        self.conn.execute_batch(
            "INSERT INTO meetings_fts(meetings_fts) VALUES ('optimize');
             INSERT INTO segments_fts(segments_fts) VALUES ('optimize');
             INSERT INTO notes_fts(notes_fts) VALUES ('optimize');",
        )?;
        hook(Step::Optimized)?;
        // Rebuild the file, so that nothing is left in the unused space of its pages.
        self.conn.execute_batch("VACUUM")?;
        hook(Step::Vacuumed)?;
        self.truncate_wal()?;
        hook(Step::Truncated)?;
        self.verify(id, scope)?;
        hook(Step::Verified)?;
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE deletions SET completed_ms = ?2 WHERE id = ?1",
            params![receipt, clock::wall_ms() as i64],
        )?;
        let message = match scope {
            Scope::Video => "Deleted the screen recording",
            Scope::Audio => "Deleted the sound",
            Scope::AudioVideo => "Deleted the sound and the screen recording",
            Scope::Everything => "Deleted the whole meeting",
        };
        log::add(
            &tx,
            &NewEvent {
                category: Category::Deletion,
                level: Level::Info,
                meeting: Some(id),
                message,
                detail: None,
            },
        )?;
        tx.commit()?;
        // The receipt holds no content; clearing the log again only keeps it small.
        let _ = self.truncate_wal();
        hook(Step::Receipt)?;
        Ok(())
    }

    fn remove_files(&self, id: &str, scope: Scope, hook: Hook<'_>) -> Result<()> {
        let (meetings, meeting) = fsx::open_meeting(self.root(), id)?;
        if scope == Scope::Everything {
            if let Some(meeting) = meeting {
                remove_contents(&meeting, hook)?;
                meetings.rmdir(&cstring(id))?;
                hook(Step::Unlinked)?;
            }
            // Also when already gone: the removal may not have reached the disk yet.
            return meetings.sync();
        }
        let Some(meeting) = meeting else {
            return Ok(());
        };
        for dir in media_dirs(&meeting)? {
            for entry in dir.entries()? {
                if !scope.covers(entry.name.to_bytes()) {
                    continue;
                }
                remove(&dir, &entry.name, entry.is_dir, hook)?;
            }
            dir.sync()?;
        }
        Ok(())
    }

    fn remove_rows(&mut self, id: &str, scope: Scope) -> Result<()> {
        let tx = self.conn.transaction()?;
        if scope == Scope::Everything {
            // Saved answers that cite the meeting quote it, wherever they were asked.
            tx.execute(
                "DELETE FROM qa WHERE meeting_id = ?1
                   OR id IN (SELECT qa_id FROM qa_citations WHERE meeting_id = ?1)",
                [id],
            )?;
            for table in MEETING_ROWS {
                tx.execute(&format!("DELETE FROM {table} WHERE meeting_id = ?1"), [id])?;
            }
            tx.execute("DELETE FROM meetings WHERE id = ?1", [id])?;
        } else {
            for (table, which) in media_rows(scope) {
                tx.execute(
                    &format!("DELETE FROM {table} WHERE meeting_id = ?1 AND {which}"),
                    [id],
                )?;
            }
            if scope.video() {
                tx.execute("UPDATE meetings SET video = 0 WHERE id = ?1", [id])?;
            }
            if scope.audio() {
                // Nothing more will happen to it. What was transcribed so far is kept.
                tx.execute(
                    "UPDATE meetings SET state = 'ready' WHERE id = ?1 AND state IN ('queued','processing')",
                    [id],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn truncate_wal(&self) -> Result<()> {
        let busy: i64 = self
            .conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
        if busy != 0 {
            return Err(Error::Incomplete(
                "another program is reading the database; close it and try again".into(),
            ));
        }
        Ok(())
    }

    fn verify(&self, id: &str, scope: Scope) -> Result<()> {
        let left = |what: &str| Err(Error::Incomplete(format!("{what} is still there")));
        let (_, meeting) = fsx::open_meeting(self.root(), id)?;
        match meeting {
            Some(_) if scope == Scope::Everything => return left("the meeting directory"),
            Some(meeting) => {
                for dir in media_dirs(&meeting)? {
                    if dir
                        .entries()?
                        .iter()
                        .any(|e| scope.covers(e.name.to_bytes()))
                    {
                        return left("a media file");
                    }
                }
            }
            None => {}
        }
        let rows = |table: &str, condition: &str| -> Result<()> {
            let found: bool = self.conn.query_row(
                &format!("SELECT EXISTS(SELECT 1 FROM {table} WHERE {condition})"),
                [id],
                |r| r.get(0),
            )?;
            if found {
                return left(&format!("a row in {table}"));
            }
            Ok(())
        };
        if scope == Scope::Everything {
            rows("meetings", "id = ?1")?;
            for table in MEETING_ROWS.into_iter().chain(["qa", "qa_citations"]) {
                rows(table, "meeting_id = ?1")?;
            }
        } else {
            for (table, which) in media_rows(scope) {
                rows(table, &format!("meeting_id = ?1 AND {which}"))?;
            }
        }
        match fs::metadata(self.root().join(format!("{DB_FILE}-wal"))) {
            Ok(m) if m.len() > 0 => left("the write-ahead log"),
            Ok(_) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}

/// The directories of a meeting that hold media: `parts/NNN` and `derived`. A link in their place is an error,
/// because the files behind it could not be removed.
pub(crate) fn media_dirs(meeting: &Dir) -> Result<Vec<Dir>> {
    let mut dirs = Vec::new();
    dirs.extend(meeting.child(c"derived")?);
    if let Some(parts) = meeting.child(c"parts")? {
        for entry in parts.entries()? {
            if !entry.is_file {
                dirs.extend(parts.child(&entry.name)?);
            }
        }
    }
    Ok(dirs)
}

fn remove(parent: &Dir, name: &CStr, is_dir: bool, hook: Hook<'_>) -> Result<()> {
    if is_dir {
        if let Some(dir) = parent.child(name)? {
            remove_contents(&dir, hook)?;
        }
        parent.rmdir(name)?;
    } else {
        parent.unlink(name)?;
    }
    hook(Step::Unlinked)
}

fn remove_contents(dir: &Dir, hook: Hook<'_>) -> Result<()> {
    for entry in dir.entries()? {
        remove(dir, &entry.name, entry.is_dir, hook)?;
    }
    dir.sync()
}
