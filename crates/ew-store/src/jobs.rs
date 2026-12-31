//! The queue of processing jobs and the transcripts they make. Each result is stored together with the progress of
//! its job, so that a crash can neither lose nor repeat a segment.

use crate::log::{self, Category, Level, NewEvent};
use crate::roman;
use crate::{Error, Lock, Result, State, Store};
use ew_types::Track;
use ew_types::job::{Chunk, Flag, Language, Stage, Who};
use ew_types::plural;
use rusqlite::{OptionalExtension, Transaction, params};

/// A job that keeps failing without getting further is given up.
const MAX_ATTEMPTS: i64 = 3;

/// A job that has been taken from the queue.
#[derive(Debug, Clone)]
pub struct Job {
    pub id: i64,
    pub meeting_id: String,
    pub stage: Stage,
    pub language: Language,
    /// For [`Stage::Text`]: all chunks, and how many of them are done.
    pub chunks: Vec<Chunk>,
    pub done: usize,
}

/// Which jobs can be done now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Can {
    pub speech: bool,
    pub notes: bool,
}

/// The text of one chunk.
#[derive(Debug, Clone)]
pub struct Text {
    pub text: String,
    pub flags: Vec<Flag>,
    pub avg_logprob: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub id: i64,
    pub track: String,
    /// `None` for bleed.
    pub speaker: Option<String>,
    pub speaker_id: Option<i64>,
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    pub text_roman: Option<String>,
    pub flags: Vec<Flag>,
    pub edited: bool,
}

/// Whether a job may still be worked on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Claim {
    Ours,
    /// Cancelled, or its meeting was deleted. The result was not stored.
    Lost,
}

fn flags_text(flags: &[Flag]) -> String {
    let names: Vec<_> = flags.iter().map(|f| f.as_str()).collect();
    names.join(",")
}

fn parse_flags(text: &str) -> Vec<Flag> {
    Flag::ALL
        .into_iter()
        .filter(|f| text.split(',').any(|t| t == f.as_str()))
        .collect()
}

pub(crate) fn still_ours(tx: &Transaction<'_>, job: &Job) -> Result<bool> {
    Ok(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM jobs WHERE id = ?1 AND meeting_id = ?2 AND state = 'running')",
        params![job.id, job.meeting_id],
        |r| r.get(0),
    )?)
}

fn speaker_id(tx: &Transaction<'_>, meeting: &str, who: Who) -> Result<Option<i64>> {
    let label = match who {
        Who::You => "You".to_owned(),
        Who::Remote(n) => format!("Speaker {n}"),
        Who::Unknown => "Unknown".to_owned(),
        Who::Bleed => return Ok(None),
    };
    tx.execute(
        "INSERT INTO speakers (meeting_id, label) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
        params![meeting, label],
    )?;
    Ok(Some(tx.query_row(
        "SELECT id FROM speakers WHERE meeting_id = ?1 AND label = ?2",
        params![meeting, label],
        |r| r.get(0),
    )?))
}

impl Store {
    /// Queue every finished meeting that has sound and was never queued. Returns how many.
    pub fn enqueue_new(&mut self, _lock: &Lock) -> Result<usize> {
        Ok(self.conn.execute(
            "INSERT INTO jobs (meeting_id, stage)
             SELECT m.id, 'plan' FROM meetings m
             WHERE m.state IN ('queued','interrupted')
               AND NOT EXISTS (SELECT 1 FROM jobs j WHERE j.meeting_id = m.id)
               AND NOT EXISTS (SELECT 1 FROM segments s WHERE s.meeting_id = m.id)
               AND NOT EXISTS (SELECT 1 FROM deletions d WHERE d.meeting_id = m.id AND d.completed_ms IS NULL)
               AND EXISTS (SELECT 1 FROM artifacts a WHERE a.meeting_id = m.id AND a.path GLOB 'parts/*.flac')
             ORDER BY m.created_ms",
            [],
        )?)
    }

    /// Queue one meeting because the user asked. Continues where an earlier attempt ended, unless `again`, which
    /// replaces the transcript.
    pub fn enqueue(
        &mut self,
        _lock: &Lock,
        id: &str,
        language: Option<Language>,
        again: bool,
    ) -> Result<()> {
        let state = self.state_of(id)?.ok_or(Error::NotFound)?;
        if state == State::Recording.as_str() || state == State::Finalizing.as_str() {
            return Err(Error::Recording);
        }
        if self.deletion_pending(id)? {
            return Err(Error::DeletionPending);
        }
        let tx = self.conn.transaction()?;
        let sound: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM artifacts WHERE meeting_id = ?1 AND path GLOB 'parts/*.flac')",
            [id],
            |r| r.get(0),
        )?;
        if !sound {
            return Err(Error::NoSound);
        }
        let before: String =
            tx.query_row("SELECT language FROM meetings WHERE id = ?1", [id], |r| {
                r.get(0)
            })?;
        let started: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM segments WHERE meeting_id = ?1)",
            [id],
            |r| r.get(0),
        )?;
        let changed = language.is_some_and(|l| l.as_str() != before);
        if changed && started && !again {
            return Err(Error::HasTranscript);
        }
        if let Some(language) = language {
            tx.execute(
                "UPDATE meetings SET language = ?2 WHERE id = ?1",
                params![id, language.as_str()],
            )?;
        }
        if again {
            clear_transcript(&tx, id)?;
            tx.execute("DELETE FROM jobs WHERE meeting_id = ?1", [id])?;
        } else {
            let open = tx.execute(
                "UPDATE jobs SET state = 'queued', attempts = 0, error = NULL
                 WHERE meeting_id = ?1 AND state IN ('queued','running','failed') AND stage <> 'notes'",
                [id],
            )?;
            if open > 0 {
                set_state(&tx, id, State::Queued)?;
                queued(&tx, id)?;
                tx.commit()?;
                return Ok(());
            }
            if started || state == State::Ready.as_str() || state == State::Reviewed.as_str() {
                return Err(Error::HasTranscript);
            }
            tx.execute("DELETE FROM jobs WHERE meeting_id = ?1", [id])?;
        }
        tx.execute(
            "INSERT INTO jobs (meeting_id, stage) VALUES (?1, 'plan')",
            [id],
        )?;
        set_state(&tx, id, State::Queued)?;
        queued(&tx, id)?;
        tx.commit()?;
        Ok(())
    }

    /// Take the oldest queued job, of one meeting or of any, for which there is a program.
    pub fn next_job(&mut self, _lock: &Lock, only: Option<&str>, can: Can) -> Result<Option<Job>> {
        let tx = self.conn.transaction()?;
        let row = tx
            .query_row(
                "SELECT j.id, j.meeting_id, j.stage, m.language, j.checkpoint, j.done
                 FROM jobs j JOIN meetings m ON m.id = j.meeting_id
                 WHERE j.state = 'queued' AND (?1 IS NULL OR j.meeting_id = ?1)
                   AND CASE j.stage WHEN 'notes' THEN ?2 ELSE ?3 END
                   AND NOT EXISTS (SELECT 1 FROM deletions d
                                   WHERE d.meeting_id = j.meeting_id AND d.completed_ms IS NULL)
                 -- A transcript that was begun is finished first. Notes come last.
                 ORDER BY CASE j.stage WHEN 'text' THEN 0 WHEN 'plan' THEN 1 ELSE 2 END, m.created_ms, j.id LIMIT 1",
                params![only, can.notes, can.speech],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, i64>(5)?,
                    ))
                },
            )
            .optional()?;
        let Some((id, meeting_id, stage, language, checkpoint, done)) = row else {
            return Ok(None);
        };
        let stage = match stage.as_str() {
            "plan" => Stage::Plan,
            "text" => Stage::Text,
            "notes" => Stage::Notes,
            other => return Err(Error::Job(format!("unknown stage {other:?}"))),
        };
        let chunks = match checkpoint {
            Some(json) if stage == Stage::Text => {
                serde_json::from_str(&json).map_err(|e| Error::Job(e.to_string()))?
            }
            _ => Vec::new(),
        };
        tx.execute(
            "UPDATE jobs SET state = 'running', attempts = attempts + 1, error = NULL WHERE id = ?1",
            [id],
        )?;
        // The transcript can be read while the notes are made.
        if stage != Stage::Notes {
            set_state(&tx, &meeting_id, State::Processing)?;
            let what = if stage == Stage::Plan {
                "Transcription: looking for speech and speakers"
            } else {
                "Transcription: writing down what was said"
            };
            note_job(&tx, &meeting_id, stage, Level::Info, what, None)?;
        }
        tx.commit()?;
        Ok(Some(Job {
            id,
            meeting_id,
            stage,
            language: Language::parse(&language)
                .ok_or_else(|| Error::Job(format!("unknown language {language:?}")))?,
            chunks,
            done: done.max(0) as usize,
        }))
    }

    /// Store the chunks of a meeting and queue the next stage. Without any speech the meeting is ready.
    pub fn save_plan(&mut self, _lock: &Lock, job: &Job, chunks: &[Chunk]) -> Result<Claim> {
        let tx = self.conn.transaction()?;
        if !still_ours(&tx, job)? {
            return Ok(Claim::Lost);
        }
        clear_transcript(&tx, &job.meeting_id)?;
        tx.execute("DELETE FROM jobs WHERE meeting_id = ?1", [&job.meeting_id])?;
        let json = serde_json::to_string(chunks).map_err(|e| Error::Job(e.to_string()))?;
        let (state, checkpoint) = if chunks.is_empty() {
            ("done", None)
        } else {
            ("queued", Some(json))
        };
        tx.execute(
            "INSERT INTO jobs (meeting_id, stage, state, checkpoint) VALUES (?1, 'text', ?2, ?3)",
            params![job.meeting_id, state, checkpoint],
        )?;
        if chunks.is_empty() {
            set_state(&tx, &job.meeting_id, State::Ready)?;
            let what = "Transcription finished: no speech was found";
            note_job(
                &tx,
                &job.meeting_id,
                Stage::Text,
                Level::Warning,
                what,
                None,
            )?;
        }
        tx.commit()?;
        Ok(Claim::Ours)
    }

    /// Store the text of chunk `index`. Storing the same chunk twice changes nothing.
    pub fn save_text(&mut self, _lock: &Lock, job: &Job, index: usize, t: &Text) -> Result<Claim> {
        let chunk = job
            .chunks
            .get(index)
            .ok_or_else(|| Error::Job(format!("there is no chunk {index}")))?;
        let tx = self.conn.transaction()?;
        if !still_ours(&tx, job)? {
            return Ok(Claim::Lost);
        }
        let done: i64 = tx.query_row("SELECT done FROM jobs WHERE id = ?1", [job.id], |r| {
            r.get(0)
        })?;
        if (index as i64) < done {
            return Ok(Claim::Ours);
        }
        if index as i64 > done {
            return Err(Error::Job(format!(
                "chunk {index} came before chunk {done}"
            )));
        }
        let text = roman::latin_stops(&roman::normal(t.text.trim()));
        if !text.is_empty() {
            let mut flags = t.flags.clone();
            if chunk.who == Who::Bleed && !flags.contains(&Flag::Bleed) {
                flags.push(Flag::Bleed);
            }
            // Also for a sentence of digits that ends in a Hindi full stop.
            let latin = Some(roman::roman(&text)).filter(|l| *l != text);
            tx.execute(
                "INSERT INTO segments
                   (meeting_id, speaker_id, track, start_ms, end_ms, text, text_roman, text_key, chunk, flags,
                    avg_logprob)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    job.meeting_id,
                    speaker_id(&tx, &job.meeting_id, chunk.who)?,
                    chunk.track.as_str(),
                    chunk.start_ms as i64,
                    chunk.end_ms as i64,
                    text,
                    latin,
                    roman::key(&text),
                    index as i64,
                    flags_text(&flags),
                    f64::from(t.avg_logprob),
                ],
            )?;
        }
        tx.execute(
            "UPDATE jobs SET done = ?2, attempts = 0 WHERE id = ?1",
            params![job.id, index as i64 + 1],
        )?;
        tx.commit()?;
        Ok(Claim::Ours)
    }

    /// All chunks are done: compare the tracks and mark the meeting ready.
    pub fn finish_job(&mut self, _lock: &Lock, job: &Job) -> Result<Claim> {
        let tx = self.conn.transaction()?;
        if !still_ours(&tx, job)? {
            return Ok(Claim::Lost);
        }
        let done: i64 = tx.query_row("SELECT done FROM jobs WHERE id = ?1", [job.id], |r| {
            r.get(0)
        })?;
        if done != job.chunks.len() as i64 {
            return Err(Error::Job(format!(
                "{done} of {} are done",
                plural(job.chunks.len(), "chunk")
            )));
        }
        settle_bleed(&tx, &job.meeting_id)?;
        tx.execute(
            "UPDATE jobs SET state = 'done', checkpoint = NULL WHERE id = ?1",
            [job.id],
        )?;
        set_state(&tx, &job.meeting_id, State::Ready)?;
        let what = "Transcript ready";
        note_job(&tx, &job.meeting_id, Stage::Text, Level::Info, what, None)?;
        // Nothing was said that notes could be made from if all of it is empty.
        tx.execute(
            "INSERT INTO jobs (meeting_id, stage)
             SELECT ?1, 'notes' WHERE EXISTS (SELECT 1 FROM segments WHERE meeting_id = ?1)
             ON CONFLICT (meeting_id, stage) DO UPDATE SET state = 'queued', attempts = 0, error = NULL",
            [&job.meeting_id],
        )?;
        tx.commit()?;
        Ok(Claim::Ours)
    }

    /// Put a job back that was interrupted for a reason of ours. This does not count as an attempt.
    pub fn release_job(&mut self, _lock: &Lock, job: &Job) -> Result<()> {
        let tx = self.conn.transaction()?;
        if put_back(&tx, job)? {
            let what = match job.stage {
                Stage::Notes => "Summary paused; it goes on later",
                _ => "Transcription paused; it goes on later",
            };
            note_job(&tx, &job.meeting_id, job.stage, Level::Info, what, None)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Put a job back that waits for something outside, and say for what. This does not count as an attempt.
    pub fn postpone_job(&mut self, _lock: &Lock, job: &Job, why: &str) -> Result<()> {
        let tx = self.conn.transaction()?;
        if put_back(&tx, job)? {
            tx.execute(
                "UPDATE jobs SET error = ?2 WHERE id = ?1",
                params![job.id, why],
            )?;
            // Tried again every quarter of an hour, so say it once.
            log::add_once(
                &tx,
                &NewEvent {
                    category: category(job.stage),
                    level: Level::Warning,
                    meeting: Some(&job.meeting_id),
                    message: "Summary is waiting for the language model server",
                    detail: Some(why),
                },
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Note a failure. The job is tried again a few times. Returns whether it was given up.
    pub fn fail_job(&mut self, _lock: &Lock, job: &Job, error: &str) -> Result<bool> {
        let tx = self.conn.transaction()?;
        if !still_ours(&tx, job)? {
            return Ok(true);
        }
        let attempts: i64 =
            tx.query_row("SELECT attempts FROM jobs WHERE id = ?1", [job.id], |r| {
                r.get(0)
            })?;
        let given_up = attempts >= MAX_ATTEMPTS;
        let (job_state, meeting) = if given_up {
            ("failed", State::Failed)
        } else {
            ("queued", State::Queued)
        };
        tx.execute(
            "UPDATE jobs SET state = ?2, error = ?3 WHERE id = ?1",
            params![job.id, job_state, error],
        )?;
        if job.stage != Stage::Notes {
            set_state(&tx, &job.meeting_id, meeting)?;
        }
        let what = match (job.stage, given_up) {
            (Stage::Notes, true) => "Summary failed",
            (Stage::Notes, false) => "Summary failed once; it is tried again",
            (_, true) => "Transcription failed",
            (_, false) => "Transcription failed once; it is tried again",
        };
        let level = if given_up {
            Level::Error
        } else {
            Level::Warning
        };
        note_job(&tx, &job.meeting_id, job.stage, level, what, Some(error))?;
        tx.commit()?;
        Ok(given_up)
    }

    /// Queue the jobs again that a crashed runner left. Only for a caller that knows that no runner is alive.
    pub fn requeue_running(&mut self, _lock: &Lock) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE meetings SET state = 'queued' WHERE state = 'processing'
               AND id IN (SELECT meeting_id FROM jobs WHERE state IN ('running','queued'))",
            [],
        )?;
        tx.execute(
            "UPDATE jobs SET state = 'queued' WHERE state = 'running'",
            [],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Whether any job is left to do, waiting or taken by a runner.
    pub fn unfinished(&self) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM jobs WHERE state IN ('queued', 'running'))",
            [],
            |r| r.get(0),
        )?)
    }

    /// Meetings that wait for a job.
    pub fn waiting(&self, can: Can) -> Result<usize> {
        let n: i64 = self.conn.query_row(
            "SELECT count(DISTINCT meeting_id) FROM jobs
             WHERE state = 'queued' AND CASE stage WHEN 'notes' THEN ?1 ELSE ?2 END",
            params![can.notes, can.speech],
            |r| r.get(0),
        )?;
        Ok(n.max(0) as usize)
    }

    /// Progress of a meeting's transcript and the last error, if it has a job.
    pub fn progress(&self, id: &str) -> Result<Option<Progress>> {
        self.progress_of(id, "stage <> 'notes'")
    }

    /// As [`Store::progress`] for the notes.
    pub fn notes_progress(&self, id: &str) -> Result<Option<Progress>> {
        self.progress_of(id, "stage = 'notes'")
    }

    fn progress_of(&self, id: &str, which: &str) -> Result<Option<Progress>> {
        Ok(self
            .conn
            .query_row(
                &format!(
                    "SELECT stage, state, done, json_array_length(coalesce(checkpoint, '[]')), error
                     FROM jobs WHERE meeting_id = ?1 AND {which} ORDER BY id DESC LIMIT 1"
                ),
                [id],
                |r| {
                    Ok(Progress {
                        stage: r.get(0)?,
                        state: r.get(1)?,
                        done: r.get::<_, i64>(2)?.max(0) as usize,
                        chunks: r.get::<_, i64>(3)?.max(0) as usize,
                        error: r.get(4)?,
                    })
                },
            )
            .optional()?)
    }

    /// The transcript in the order it was spoken.
    pub fn transcript(&self, id: &str) -> Result<Vec<Segment>> {
        let mut stmt = self.conn.prepare(
            "SELECT s.id, s.track, coalesce(p.name, p.label), s.start_ms, s.end_ms, s.text, s.text_roman, s.flags,
                    s.edited, s.speaker_id
             FROM segments s LEFT JOIN speakers p ON p.id = s.speaker_id
             WHERE s.meeting_id = ?1 ORDER BY s.start_ms, s.track DESC, s.id",
        )?;
        let rows = stmt.query_map([id], |r| {
            Ok(Segment {
                id: r.get(0)?,
                track: r.get(1)?,
                speaker: r.get(2)?,
                start_ms: r.get::<_, i64>(3)?.max(0) as u64,
                end_ms: r.get::<_, i64>(4)?.max(0) as u64,
                text: r.get(5)?,
                text_roman: r.get(6)?,
                flags: parse_flags(&r.get::<_, String>(7)?),
                edited: r.get(8)?,
                speaker_id: r.get(9)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
}

/// How far the processing of a meeting is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    pub stage: String,
    pub state: String,
    pub done: usize,
    pub chunks: usize,
    pub error: Option<String>,
}

const fn category(stage: Stage) -> Category {
    match stage {
        Stage::Notes => Category::Notes,
        Stage::Plan | Stage::Text => Category::Transcription,
    }
}

pub(crate) fn note_job(
    tx: &Transaction<'_>,
    meeting: &str,
    stage: Stage,
    level: Level,
    message: &str,
    detail: Option<&str>,
) -> Result<()> {
    log::add(
        tx,
        &NewEvent {
            category: category(stage),
            level,
            meeting: Some(meeting),
            message,
            detail,
        },
    )
}

fn queued(tx: &Transaction<'_>, id: &str) -> Result<()> {
    let what = "Transcription asked for";
    note_job(tx, id, Stage::Plan, Level::Info, what, None)
}

/// Queue a running job again. Whether it was still ours.
fn put_back(tx: &Transaction<'_>, job: &Job) -> Result<bool> {
    if !still_ours(tx, job)? {
        return Ok(false);
    }
    tx.execute(
        "UPDATE jobs SET state = 'queued', attempts = max(attempts - 1, 0) WHERE id = ?1",
        [job.id],
    )?;
    if job.stage != Stage::Notes {
        set_state(tx, &job.meeting_id, State::Queued)?;
    }
    Ok(true)
}

fn set_state(tx: &Transaction<'_>, id: &str, state: State) -> Result<()> {
    tx.execute(
        "UPDATE meetings SET state = ?2 WHERE id = ?1",
        params![id, state.as_str()],
    )?;
    Ok(())
}

/// Remove what the machine wrote. Refuses if the user changed any of it.
fn clear_transcript(tx: &Transaction<'_>, id: &str) -> Result<()> {
    let edited: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM segments WHERE meeting_id = ?1 AND edited)
             OR EXISTS(SELECT 1 FROM speakers WHERE meeting_id = ?1 AND name IS NOT NULL)",
        [id],
        |r| r.get(0),
    )?;
    if edited {
        return Err(Error::Edited);
    }
    tx.execute("DELETE FROM segments WHERE meeting_id = ?1", [id])?;
    tx.execute("DELETE FROM speakers WHERE meeting_id = ?1", [id])?;
    // The notes stay until new ones replace them, but what they cite is gone.
    for table in ["notes", "action_items", "highlights"] {
        tx.execute(
            &format!("UPDATE {table} SET supported = 0 WHERE meeting_id = ?1 AND supported"),
            [id],
        )?;
    }
    Ok(())
}

/// The share of `a`'s words that `b` has in the same order.
fn shared(a: &[&str], b: &[&str]) -> f64 {
    if a.is_empty() {
        return 0.0;
    }
    let mut row = vec![0_usize; b.len() + 1];
    for x in a {
        let mut diagonal = 0;
        for (j, y) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = if x == y {
                diagonal + 1
            } else {
                above.max(row[j])
            };
            diagonal = above;
        }
    }
    row[b.len()] as f64 / a.len() as f64
}

/// Decide which microphone segments are the remote side heard again, now that both have words.
///
/// The sound alone already suggested some. They stay flagged if enough words agree. A segment that sounded like the
/// user's own voice is flagged only if nearly all of several words agree. Nothing is removed.
fn settle_bleed(tx: &Transaction<'_>, id: &str) -> Result<()> {
    struct Row {
        id: i64,
        start: i64,
        end: i64,
        key: String,
        flags: Vec<Flag>,
    }
    let rows = |track: Track| -> Result<Vec<Row>> {
        Ok(tx
            .prepare(
                "SELECT id, start_ms, end_ms, coalesce(text_key, ''), flags FROM segments
                 WHERE meeting_id = ?1 AND track = ?2 AND NOT edited ORDER BY start_ms",
            )?
            .query_map(params![id, track.as_str()], |r| {
                Ok(Row {
                    id: r.get(0)?,
                    start: r.get(1)?,
                    end: r.get(2)?,
                    key: r.get(3)?,
                    flags: parse_flags(&r.get::<_, String>(4)?),
                })
            })?
            .collect::<std::result::Result<_, _>>()?)
    };
    let remote = rows(Track::Remote)?;
    for mic in rows(Track::Mic)? {
        const SLACK_MS: i64 = 1500;
        let near: Vec<&str> = remote
            .iter()
            .filter(|r| r.start < mic.end + SLACK_MS && r.end > mic.start - SLACK_MS)
            .flat_map(|r| r.key.split(' '))
            .collect();
        let words: Vec<&str> = mic.key.split(' ').filter(|w| !w.is_empty()).collect();
        let share = shared(&words, &near);
        let heard = mic.flags.contains(&Flag::Bleed);
        let is_bleed = if heard {
            share >= 0.5
        } else {
            words.len() >= 4 && share >= 0.8
        };
        if is_bleed == heard {
            continue;
        }
        let mut flags = mic.flags;
        flags.retain(|f| *f != Flag::Bleed);
        let speaker = if is_bleed {
            flags.push(Flag::Bleed);
            None
        } else {
            flags.push(Flag::PossibleBleed);
            speaker_id(tx, id, Who::You)?
        };
        tx.execute(
            "UPDATE segments SET flags = ?2, speaker_id = ?3 WHERE id = ?1",
            params![mic.id, flags_text(&flags), speaker],
        )?;
    }
    Ok(())
}
