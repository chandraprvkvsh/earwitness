//! The activity log: what happened, when, and to which meeting. It never holds anything that was said, a title or a
//! key. Error texts pass through [`redact`]. Entries of a meeting go when the meeting is deleted, and all entries go
//! after [`KEEP_DAYS`] days or when there are more than [`KEEP_EVENTS`].

use crate::redact::redact;
use crate::{Lock, Result, Store, fsx};
use ew_types::journal::{self, Record, RouteReason};
use ew_types::{Event, Source, Track, clock};
use rusqlite::{Connection, OptionalExtension, params};

pub const KEEP_DAYS: u64 = 90;
pub const KEEP_EVENTS: u32 = 5000;
const DAY_MS: u64 = 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    Recording,
    /// Devices and what else happens to the sound and picture while they are recorded.
    Capture,
    Transcription,
    Notes,
    Deletion,
    App,
}

impl Category {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Recording => "recording",
            Self::Capture => "capture",
            Self::Transcription => "transcription",
            Self::Notes => "notes",
            Self::Deletion => "deletion",
            Self::App => "app",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warning,
    Error,
}

impl Level {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }
}

/// Something to note. `message` is our own words; `detail` is usually an error text.
#[derive(Debug, Clone, Copy)]
pub struct NewEvent<'a> {
    pub category: Category,
    pub level: Level,
    pub meeting: Option<&'a str>,
    pub message: &'a str,
    pub detail: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    pub id: i64,
    /// Local date and time, `YYYY-MM-DD HH:MM:SS`.
    pub at: String,
    pub category: String,
    pub level: String,
    pub meeting_id: Option<String>,
    /// The meeting's title of today; `None` also if the meeting is gone.
    pub title: Option<String>,
    pub message: String,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Filter {
    /// A category, "problems" for warnings and errors, or empty for all.
    pub kind: String,
    pub meeting: Option<String>,
    /// Looked for in the message, the detail and the meeting's title.
    pub text: String,
    pub limit: u32,
}

pub(crate) fn add(conn: &Connection, event: &NewEvent<'_>) -> Result<()> {
    let now = clock::wall_ms();
    insert(conn, now, event)?;
    prune(conn, now)
}

/// As [`add`], but not if the last entry about this meeting says the same, as when something is tried again and
/// again.
pub(crate) fn add_once(conn: &Connection, event: &NewEvent<'_>) -> Result<()> {
    let last: Option<(String, Option<String>)> = conn
        .query_row(
            "SELECT message, detail FROM events WHERE meeting_id IS ?1 ORDER BY id DESC LIMIT 1",
            [event.meeting],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if last.is_some_and(|(message, detail)| {
        message == redact(event.message) && detail == event.detail.map(redact)
    }) {
        return Ok(());
    }
    add(conn, event)
}

fn insert(conn: &Connection, at_ms: u64, e: &NewEvent<'_>) -> Result<()> {
    conn.execute(
        "INSERT INTO events (at_ms, category, level, meeting_id, message, detail)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            at_ms as i64,
            e.category.as_str(),
            e.level.as_str(),
            e.meeting,
            redact(e.message),
            e.detail.map(redact),
        ],
    )?;
    Ok(())
}

fn prune(conn: &Connection, now_ms: u64) -> Result<()> {
    conn.execute(
        "DELETE FROM events WHERE at_ms < ?1",
        [now_ms.saturating_sub(KEEP_DAYS * DAY_MS) as i64],
    )?;
    conn.execute(
        "DELETE FROM events WHERE id IN
           (SELECT id FROM events ORDER BY at_ms DESC, id DESC LIMIT -1 OFFSET ?1)",
        [KEEP_EVENTS],
    )?;
    Ok(())
}

const fn track_name(track: Track) -> &'static str {
    match track {
        Track::Mic => "your microphone",
        Track::Remote => "the other side's sound",
        Track::Screen => "the screen",
    }
}

fn duration(ms: u64) -> String {
    let s = ms / 1000;
    if s < 60 {
        format!("{s} s")
    } else {
        format!("{} min {} s", s / 60, s % 60)
    }
}

/// What the activity log says about one line of a meeting's journal. `restart`: this process has started before.
fn describe(event: &Event, restart: bool) -> Option<(Category, Level, String, Option<&str>)> {
    use Category::{Capture, Recording};
    use Level::{Error, Info, Warning};
    let (category, level, message) = match event {
        Event::MeetingStarted { video, .. } => (
            Recording,
            Info,
            if *video {
                "Recording started, with the screen".into()
            } else {
                "Recording started".into()
            },
        ),
        Event::MeetingStopped => (Recording, Info, "Recording stopped".into()),
        Event::ProcessStarted { .. } if restart => (
            Recording,
            Warning,
            "The recorder had ended unexpectedly and was started again".into(),
        ),
        Event::TrackStarted { track, part, .. } => (
            Capture,
            Info,
            format!("Began to record {} (part {part})", track_name(*track)),
        ),
        Event::TrackStopped {
            track, duration_ms, ..
        } => (
            Capture,
            Info,
            format!(
                "Stopped recording {} after {}",
                track_name(*track),
                duration(*duration_ms)
            ),
        ),
        Event::TrackFailed { track, message, .. } => {
            return Some((
                Capture,
                Error,
                format!("Recording {} failed", track_name(*track)),
                Some(message),
            ));
        }
        Event::DeviceChanged {
            track,
            device,
            reason,
        } => {
            let why = match reason {
                RouteReason::Default => "the system's default",
                RouteReason::CallApp => "the call app uses it",
                RouteReason::Search => "the one before was silent",
            };
            (
                Capture,
                Info,
                format!(
                    "Device for {} changed to {device} ({why})",
                    track_name(*track)
                ),
            )
        }
        Event::MicMuted { muted } => (
            Capture,
            Info,
            if *muted {
                "You muted your microphone".into()
            } else {
                "You unmuted your microphone".into()
            },
        ),
        Event::SilenceStarted { track, after_s } => (
            Capture,
            Warning,
            format!("No sound from {} for {after_s} s", track_name(*track)),
        ),
        Event::SilenceEnded { track } => (
            Capture,
            Info,
            format!("Sound from {} again", track_name(*track)),
        ),
        Event::Suspended { ms } => (
            Capture,
            Warning,
            format!("The computer slept for {}", duration(*ms)),
        ),
        Event::LowDisk { video_stopped, .. } => (
            Capture,
            Warning,
            if *video_stopped {
                "The disk is nearly full: the screen is no longer recorded".into()
            } else {
                "The disk is getting full".into()
            },
        ),
        Event::ShareDeclined => (Capture, Warning, "Screen sharing was declined".into()),
        Event::ShareEnded => (Capture, Warning, "Screen sharing was ended".into()),
        Event::ProcessStarted { .. }
        | Event::ProcessStopped
        | Event::PlaybackFileReady { .. }
        | Event::OriginalRemoved { .. }
        | Event::Unknown => return None,
    };
    Some((category, level, message, None))
}

/// Take the lines of a journal that are new since the last time. Returns how many entries were made.
pub(crate) fn import(conn: &Connection, meeting: &str, records: &[Record]) -> Result<usize> {
    let done: i64 = conn.query_row(
        "SELECT journal_logged FROM meetings WHERE id = ?1",
        [meeting],
        |r| r.get(0),
    )?;
    let done = done.max(0) as usize;
    if records.len() <= done {
        return Ok(0);
    }
    let mut made = 0;
    let mut started: Vec<Source> = Vec::new();
    for (i, record) in records.iter().enumerate() {
        let process = matches!(record.event, Event::ProcessStarted { .. });
        // Recovery runs the recorder again after the meeting has stopped, which is no restart.
        let restart = process && started.contains(&record.source);
        if process {
            started.push(record.source);
        }
        if matches!(record.event, Event::MeetingStopped) {
            started.clear();
        }
        if i < done {
            continue;
        }
        if let Some((category, level, message, detail)) = describe(&record.event, restart) {
            let event = NewEvent {
                category,
                level,
                meeting: Some(meeting),
                message: &message,
                detail,
            };
            insert(conn, record.wall_ms, &event)?;
            made += 1;
        }
    }
    conn.execute(
        "UPDATE meetings SET journal_logged = ?2 WHERE id = ?1",
        params![meeting, records.len() as i64],
    )?;
    prune(conn, clock::wall_ms())?;
    Ok(made)
}

/// `%` and `_` as they are.
fn pattern(text: &str) -> String {
    let escaped = text
        .trim()
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

impl Store {
    /// Note something in the activity log.
    pub fn log(&mut self, _lock: &Lock, event: &NewEvent<'_>) -> Result<()> {
        let tx = self.conn.transaction()?;
        add(&tx, event)?;
        tx.commit()?;
        Ok(())
    }

    /// The lines of a meeting's journal, if some of them are not in the log yet. Only reads, so it can be asked
    /// without holding the data directory.
    fn unlogged(&self, id: &str) -> Result<Option<Vec<Record>>> {
        let done: Option<i64> = self
            .conn
            .query_row(
                "SELECT journal_logged FROM meetings WHERE id = ?1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(done) = done else { return Ok(None) };
        if self.deletion_pending(id)? {
            return Ok(None);
        }
        let (_, meeting) = fsx::open_meeting(self.root(), id)?;
        let Some(meeting) = meeting else {
            return Ok(None);
        };
        let bytes = meeting
            .read(&fsx::cstring(journal::FILE))?
            .unwrap_or_default();
        let records = journal::parse(&bytes);
        Ok((records.len() as i64 > done).then_some(records))
    }

    /// Whether [`Store::log_journal`] has something to do.
    pub fn journal_pending(&self, id: &str) -> Result<bool> {
        Ok(self.unlogged(id)?.is_some())
    }

    /// Bring the log up to date with what a recorder has written so far.
    pub fn log_journal(&mut self, _lock: &Lock, id: &str) -> Result<()> {
        if let Some(records) = self.unlogged(id)? {
            let tx = self.conn.transaction()?;
            import(&tx, id, &records)?;
            tx.commit()?;
        }
        Ok(())
    }

    /// The newest entries first.
    pub fn events(&self, filter: &Filter) -> Result<Vec<LogEntry>> {
        let since = clock::wall_ms().saturating_sub(KEEP_DAYS * DAY_MS);
        let mut stmt = self.conn.prepare(
            "SELECT e.id, strftime('%Y-%m-%d %H:%M:%S', e.at_ms / 1000, 'unixepoch', 'localtime'),
                    e.category, e.level, e.meeting_id, m.title, e.message, e.detail
             FROM events e LEFT JOIN meetings m ON m.id = e.meeting_id
             WHERE e.at_ms >= ?1
               AND (?2 = '' OR e.category = ?2 OR (?2 = 'problems' AND e.level <> 'info'))
               AND (?3 IS NULL OR e.meeting_id = ?3)
               AND (e.message LIKE ?4 ESCAPE '\\' OR coalesce(e.detail, '') LIKE ?4 ESCAPE '\\'
                    OR coalesce(m.title, '') LIKE ?4 ESCAPE '\\')
             ORDER BY e.at_ms DESC, e.id DESC LIMIT ?5",
        )?;
        let rows = stmt.query_map(
            params![
                since as i64,
                filter.kind,
                filter.meeting,
                pattern(&filter.text),
                filter.limit.min(KEEP_EVENTS),
            ],
            |r| {
                Ok(LogEntry {
                    id: r.get(0)?,
                    at: r.get(1)?,
                    category: r.get(2)?,
                    level: r.get(3)?,
                    meeting_id: r.get(4)?,
                    title: r.get(5)?,
                    message: r.get(6)?,
                    detail: r.get(7)?,
                })
            },
        )?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
}
