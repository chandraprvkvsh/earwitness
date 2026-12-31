//! Bringing the database in line with what is on disk: after a recording stops, and after a crash.

use crate::delete::{kind_of, media_dirs};
use crate::fsx::{self, Dir, cstring};
use crate::log::{self, Category, Level, NewEvent};
use crate::{Error, Lock, Result, State, Store, meeting_ids_on_disk};
use ew_types::journal::{self, Record};
use ew_types::{Event, Track, paths};
use rusqlite::params;
use std::collections::BTreeMap;
use std::fs;

/// What recovery did. A failure with one meeting does not stop work on the others.
#[derive(Debug, Default)]
pub struct Report {
    pub deletions_finished: usize,
    /// Meetings that were added or whose unfinished recording was closed off.
    pub recovered: Vec<String>,
    /// Meeting id and what went wrong.
    pub errors: Vec<(String, String)>,
}

#[derive(Default)]
struct PartInfo {
    start_mono_ns: Option<u64>,
    duration_ms: Option<u64>,
}

impl Store {
    /// Finish deletions, then close off meetings that were cut off. `live` is the meeting being recorded, if
    /// any. Journals and recordings are only read.
    pub fn recover(&mut self, lock: &Lock, live: Option<&str>) -> Result<Report> {
        let mut report = Report::default();
        (report.deletions_finished, report.errors) = self.resume_deletions()?;
        for id in meeting_ids_on_disk(self.root())? {
            if self.deletion_pending(&id)? {
                continue;
            }
            // A recorder holds its meeting, whatever the pointer says.
            let recording = paths::meeting_held(&self.meeting_dir(&id)?);
            let recording = live == Some(id.as_str()) || recording?;
            match self.recover_one(lock, &id, recording) {
                Ok(true) => report.recovered.push(id),
                Ok(false) => {}
                Err(e) => report.errors.push((id, e.to_string())),
            }
        }
        // Rows left in an unfinished state without any files.
        let open: Vec<String> = self
            .conn
            .prepare("SELECT id FROM meetings WHERE state IN ('recording','finalizing')")?
            .query_map([], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?;
        for id in open {
            let gone = self.meeting_dir(&id).is_ok_and(|dir| !dir.exists());
            if gone && live != Some(id.as_str()) {
                self.set_state(lock, &id, State::Failed)?;
            }
        }
        // A running job without a runner is a crashed one. A runner that is alive keeps its job.
        if let Some(_no_runner) = paths::try_lock(&self.root().join(paths::RUNNER_LOCK))? {
            self.requeue_running(lock)?;
        }
        Ok(report)
    }

    fn recover_one(&mut self, lock: &Lock, id: &str, live: bool) -> Result<bool> {
        let state = self.state_of(id)?;
        if live {
            if state.is_none() {
                self.sync_meeting(lock, id, State::Recording)?;
            }
            return Ok(false);
        }
        let unfinished = matches!(state.as_deref(), None | Some("recording" | "finalizing"));
        if !unfinished {
            return Ok(false);
        }
        let stopped = self
            .journal_of(id)?
            .iter()
            .any(|r| r.event == Event::MeetingStopped);
        let next = if stopped {
            State::Queued
        } else {
            State::Interrupted
        };
        self.sync_meeting(lock, id, next)?;
        self.set_state(lock, id, next)?;
        if next == State::Interrupted {
            log::add(
                &self.conn,
                &NewEvent {
                    category: Category::Recording,
                    level: Level::Warning,
                    meeting: Some(id),
                    message: "A recording had been cut off; what was written is kept",
                    detail: None,
                },
            )?;
        }
        Ok(true)
    }

    fn journal_of(&self, id: &str) -> Result<Vec<Record>> {
        let (_, meeting) = fsx::open_meeting(self.root(), id)?;
        let meeting = meeting.ok_or(Error::NotFound)?;
        let bytes = meeting.read(&cstring(journal::FILE))?.unwrap_or_default();
        Ok(journal::parse(&bytes))
    }

    /// Create or refresh the rows of a meeting from its journal and files. `state` is used only for a new row,
    /// and a title that is already stored is never replaced.
    pub fn sync_meeting(&mut self, _lock: &Lock, id: &str, state: State) -> Result<()> {
        if self.deletion_pending(id)? {
            return Err(Error::DeletionPending);
        }
        let records = self.journal_of(id)?;
        let dir = self.meeting_dir(id)?;
        let (_, meeting) = fsx::open_meeting(self.root(), id)?;
        let meeting = meeting.ok_or(Error::NotFound)?;
        let files = files_of(&meeting)?;

        let mut title = None;
        let mut parts: BTreeMap<(u32, &'static str), PartInfo> = BTreeMap::new();
        for record in &records {
            match &record.event {
                Event::MeetingStarted { title: t, .. } => title.clone_from(t),
                Event::TrackStarted {
                    track,
                    part,
                    start_mono_ns,
                    ..
                } => {
                    parts
                        .entry((*part, track.as_str()))
                        .or_default()
                        .start_mono_ns = Some(*start_mono_ns);
                }
                Event::TrackStopped {
                    track,
                    part,
                    duration_ms,
                    ..
                } => {
                    parts
                        .entry((*part, track.as_str()))
                        .or_default()
                        .duration_ms = Some(*duration_ms);
                }
                _ => {}
            }
        }
        // Files that the journal does not mention, because a crash came first.
        for (path, _) in &files {
            if let Some((part, track)) = part_of(path) {
                parts.entry((part, track.as_str())).or_default();
            }
        }
        // Only what still has a file: media that was deleted must not come back from the journal.
        parts.retain(|(part, track), _| {
            files
                .iter()
                .any(|(p, _)| part_of(p).is_some_and(|(n, t)| n == *part && t.as_str() == *track))
        });

        let created = match records.first() {
            Some(r) => r.wall_ms,
            None => fs::metadata(&dir)?
                .modified()?
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
        };
        // Later records, such as those of recovery, do not make the meeting longer. Unknown after a crash.
        let last = |wanted: fn(&Event) -> bool| {
            records
                .iter()
                .rev()
                .find(|r| wanted(&r.event))
                .map(|r| r.wall_ms)
        };
        let ended = last(|e| *e == Event::MeetingStopped)
            .or_else(|| last(|e| matches!(e, Event::TrackStopped { .. })));
        let video = parts
            .keys()
            .any(|(_, track)| *track == Track::Screen.as_str());

        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO meetings (id, title, state, video, created_ms, ended_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (id) DO UPDATE SET video = excluded.video, ended_ms = excluded.ended_ms",
            params![
                id,
                title,
                state.as_str(),
                video,
                created as i64,
                ended.map(|e| e as i64)
            ],
        )?;
        tx.execute("DELETE FROM parts WHERE meeting_id = ?1", [id])?;
        for ((part, track), info) in &parts {
            tx.execute(
                "INSERT INTO parts (meeting_id, part, track, start_mono_ns, duration_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    id,
                    part,
                    track,
                    info.start_mono_ns.map(|v| v as i64),
                    info.duration_ms.map(|v| v as i64)
                ],
            )?;
        }
        tx.execute("DELETE FROM artifacts WHERE meeting_id = ?1", [id])?;
        for (path, bytes) in &files {
            let name = path.rsplit('/').next().unwrap_or(path);
            tx.execute(
                "INSERT INTO artifacts (meeting_id, path, kind, bytes) VALUES (?1, ?2, ?3, ?4)",
                params![id, path, kind_of(name.as_bytes()), *bytes as i64],
            )?;
        }
        log::import(&tx, id, &records)?;
        tx.commit()?;
        Ok(())
    }

    /// Meetings that still have a fragmented screen recording, which needs a playback file.
    pub fn with_screen_originals(&self, live: Option<&str>) -> Result<Vec<String>> {
        let mut out = Vec::new();
        for id in meeting_ids_on_disk(self.root())? {
            if live == Some(id.as_str())
                || self.deletion_pending(&id)?
                || paths::meeting_held(&self.meeting_dir(&id)?)?
            {
                continue;
            }
            // One that cannot be looked into, such as one with a link, is left alone. Its flag stays as it is.
            if matches!(self.has_screen_original(&id), Ok(true)) {
                out.push(id);
            }
        }
        Ok(out)
    }

    /// Whether the fragmented screen recording is still there. A meeting that is gone has none; one that cannot be
    /// looked into is an error, not a "no".
    pub(crate) fn has_screen_original(&self, id: &str) -> Result<bool> {
        let (_, meeting) = fsx::open_meeting(self.root(), id)?;
        let Some(meeting) = meeting else {
            return Ok(false);
        };
        Ok(files_of(&meeting)?.iter().any(|(path, _)| {
            path.starts_with("parts/") && path.ends_with(Track::Screen.file_name())
        }))
    }

    /// As [`Store::with_screen_originals`], but only those that no earlier attempt has failed on.
    pub fn without_playback_attempt(&self, live: Option<&str>) -> Result<Vec<String>> {
        let mut out = Vec::new();
        for id in self.with_screen_originals(live)? {
            if !self.playback_failed(&id)? {
                out.push(id);
            }
        }
        Ok(out)
    }
}

/// Regular files in `parts/NNN` and `derived`, as paths relative to the meeting, with their sizes.
fn files_of(meeting: &Dir) -> Result<Vec<(String, u64)>> {
    // Refuses a linked directory.
    media_dirs(meeting)?;
    let mut out = Vec::new();
    let mut add = |prefix: &str, dir: &Dir| -> Result<()> {
        for e in dir.entries()? {
            if let (true, Ok(name)) = (e.is_file, e.name.to_str()) {
                out.push((format!("{prefix}/{name}"), e.bytes));
            }
        }
        Ok(())
    };
    if let Some(derived) = meeting.child(c"derived")? {
        add("derived", &derived)?;
    }
    if let Some(parts) = meeting.child(c"parts")? {
        for entry in parts.entries()? {
            if let (true, Ok(name)) = (entry.is_dir, entry.name.to_str())
                && let Some(dir) = parts.child(&entry.name)?
            {
                add(&format!("parts/{name}"), &dir)?;
            }
        }
    }
    Ok(out)
}

/// The part and track of an original recording, or of the playback file made from a screen recording.
fn part_of(path: &str) -> Option<(u32, Track)> {
    if let Some(rest) = path.strip_prefix("derived/screen-") {
        let number = rest.strip_suffix(".mp4")?.parse().ok()?;
        return Some((number, Track::Screen));
    }
    let (number, name) = path.strip_prefix("parts/")?.split_once('/')?;
    let track = [Track::Mic, Track::Remote, Track::Screen]
        .into_iter()
        .find(|t| t.file_name() == name)?;
    Some((number.parse().ok()?, track))
}
