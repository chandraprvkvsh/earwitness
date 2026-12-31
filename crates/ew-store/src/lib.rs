//! SQLite store, recovery and deletion.
//!
//! Every change to the database or to a finished meeting's files is made while holding the [`Lock`] of the data
//! directory, so that recovery, finalising and deletion of several processes cannot interleave.

mod backup;
mod delete;
mod edit;
mod fsx;
mod jobs;
mod log;
#[cfg(test)]
mod log_tests;
mod notes;
#[cfg(test)]
mod notes_tests;
mod qa;
mod query;
pub mod quote;
mod recover;
mod redact;
pub mod roman;
mod schema;
#[cfg(test)]
mod tests;

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use rustix::fs::FlockOperation;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

pub use backup::BACKUP_FILE;
pub use delete::{Scope, Step};
pub use jobs::{Can, Claim, Job, Progress, Segment, Text};
pub use log::{Category, Filter, KEEP_DAYS, KEEP_EVENTS, Level, LogEntry, NewEvent};
pub use notes::{Action, Edit, ItemRef, Quote, Stored, StoredNotes, Written};
pub use qa::{Citation, Passage, SavedAnswer};
pub use query::{Artifact, Details, Hit, Meeting, Overview, Usage};
pub use recover::Report;

pub const DB_FILE: &str = "earwitness.db";
const LOCK_FILE: &str = "lock";
const MEETINGS: &str = "meetings";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("no such meeting")]
    NotFound,
    #[error("this meeting is still being recorded; stop it first")]
    Recording,
    #[error("not a meeting id")]
    InvalidId,
    #[error("refusing to touch {0}: it is a link or not what was expected")]
    Unsafe(String),
    #[error("a deletion of this meeting has not finished")]
    DeletionPending,
    #[error("deletion is not complete: {0}")]
    Incomplete(String),
    #[error("the deletion has begun and will be finished by a later command; so far: {0}")]
    Pending(Box<Error>),
    #[error("the text of this meeting is being made and did not stop; try again")]
    Busy,
    #[error("this meeting has no sound to transcribe")]
    NoSound,
    #[error("this meeting already has a transcript; use --again to replace it")]
    HasTranscript,
    #[error("the transcript has changes made by you, so it is not replaced")]
    Edited,
    #[error("this meeting has no finished transcript yet")]
    NoTranscript,
    #[error("there is no such item; `notes show` lists them")]
    NoItem,
    #[error("what the answer cites was deleted meanwhile")]
    SourceGone,
    #[error("job: {0}")]
    Job(String),
    #[error("the database was made by a newer version")]
    TooNew,
    #[error("the database was made by an older version")]
    TooOld,
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Db(#[from] rusqlite::Error),
}

impl Error {
    /// The database file itself is damaged or is not a database.
    pub fn is_corrupt(&self) -> bool {
        use rusqlite::ErrorCode::{DatabaseCorrupt, NotADatabase};
        matches!(self, Self::Db(e) if matches!(e.sqlite_error_code(), Some(DatabaseCorrupt | NotADatabase)))
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Where a meeting is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Recording,
    Finalizing,
    Queued,
    Processing,
    Ready,
    Reviewed,
    Interrupted,
    Failed,
}

impl State {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Recording => "recording",
            Self::Finalizing => "finalizing",
            Self::Queued => "queued",
            Self::Processing => "processing",
            Self::Ready => "ready",
            Self::Reviewed => "reviewed",
            Self::Interrupted => "interrupted",
            Self::Failed => "failed",
        }
    }
}

/// Meeting ids are lower-case hyphenated UUIDs. Nothing else is ever used to build a path.
pub fn valid_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
        })
}

/// Exclusive use of a data directory. Released when dropped, or when the process dies.
#[derive(Debug)]
pub struct Lock {
    _file: File,
    root: PathBuf,
}

impl Lock {
    /// Create the data directory if needed and wait for exclusive use of it.
    pub fn acquire(root: &Path) -> Result<Self> {
        let lock = Self::take(root, FlockOperation::LockExclusive)?;
        Ok(lock.expect("waiting gives a lock or an error"))
    }

    /// As [`Lock::acquire`], but `None` at once if another process is using the directory.
    pub fn try_acquire(root: &Path) -> Result<Option<Self>> {
        Self::take(root, FlockOperation::NonBlockingLockExclusive)
    }

    fn take(root: &Path, operation: FlockOperation) -> Result<Option<Self>> {
        ew_types::paths::create_private_dir(root)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(root.join(LOCK_FILE))?;
        match rustix::fs::flock(&file, operation) {
            Ok(()) => Ok(Some(Self {
                _file: file,
                root: root.to_owned(),
            })),
            Err(rustix::io::Errno::WOULDBLOCK) => Ok(None),
            Err(e) => Err(io::Error::from(e).into()),
        }
    }
}

#[derive(Debug)]
pub struct Store {
    conn: Connection,
    root: PathBuf,
}

impl Store {
    /// Open or create the database in the locked data directory and bring its schema up to date.
    pub fn open(lock: &Lock) -> Result<Self> {
        let root = lock.root.clone();
        let path = root.join(DB_FILE);
        // SQLite gives its WAL files the permissions of the database.
        match ew_types::paths::create_private_file(&path) {
            Ok(_) => File::open(&root)?.sync_all()?,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
        ew_types::paths::create_private_dir(&root.join(MEETINGS))?;
        let mut conn = Connection::open(&path)?;
        schema::configure(&conn)?;
        backup::expire(&root);
        backup::before_upgrade(&conn, &root)?;
        schema::migrate(&mut conn)?;
        Ok(Self { conn, root })
    }

    /// Open the database for reading only, without the lock, so that a view of the meetings does not wait for a long
    /// change. `None` if there is none yet. Keep it only for one look: a deletion needs the readers gone.
    pub fn read(root: &Path) -> Result<Option<Self>> {
        // Also for someone who only looks, so that the copy does not outstay its time.
        backup::expire(root);
        let path = root.join(DB_FILE);
        if !path.try_exists()? {
            return Ok(None);
        }
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(&path, flags)?;
        schema::check(&conn)?;
        Ok(Some(Self {
            conn,
            root: root.to_owned(),
        }))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where a meeting's files are. The directory need not exist.
    pub fn meeting_dir(&self, id: &str) -> Result<PathBuf> {
        meeting_dir(&self.root, id)
    }

    pub fn set_state(&mut self, _lock: &Lock, id: &str, state: State) -> Result<()> {
        let n = self.conn.execute(
            "UPDATE meetings SET state = ?2 WHERE id = ?1",
            params![id, state.as_str()],
        )?;
        if n == 0 {
            return Err(Error::NotFound);
        }
        Ok(())
    }

    fn state_of(&self, id: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT state FROM meetings WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .optional()?)
    }

    /// Remember whether a playback file is still missing after an attempt to make it. Returns that.
    pub fn note_playback(&mut self, _lock: &Lock, id: &str) -> Result<bool> {
        let missing = self.has_screen_original(id)?;
        self.conn.execute(
            "UPDATE meetings SET playback_failed = ?2 WHERE id = ?1",
            params![id, missing],
        )?;
        Ok(missing)
    }

    fn playback_failed(&self, id: &str) -> Result<bool> {
        Ok(self
            .conn
            .query_row(
                "SELECT playback_failed FROM meetings WHERE id = ?1",
                [id],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(false))
    }

    pub fn deletion_pending(&self, id: &str) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM deletions WHERE meeting_id = ?1 AND completed_ms IS NULL)",
            [id],
            |r| r.get(0),
        )?)
    }
}

/// The directory of a meeting in a data directory.
pub fn meeting_dir(root: &Path, id: &str) -> Result<PathBuf> {
    if !valid_id(id) {
        return Err(Error::InvalidId);
    }
    Ok(root.join(MEETINGS).join(id))
}

/// Ids of the meeting directories on disk. Links and other names are left alone.
fn meeting_ids_on_disk(root: &Path) -> Result<Vec<String>> {
    let mut ids = Vec::new();
    for entry in fs::read_dir(root.join(MEETINGS))? {
        let entry = entry?;
        if entry.file_type()?.is_dir()
            && let Some(name) = entry.file_name().to_str()
            && valid_id(name)
        {
            ids.push(name.to_owned());
        }
    }
    ids.sort();
    Ok(ids)
}
