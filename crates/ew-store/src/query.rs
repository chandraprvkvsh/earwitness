//! Listing, showing and searching.

use crate::{Error, Result, Store};
use rusqlite::{OptionalExtension, Row, params};

#[derive(Debug, Clone)]
pub struct Meeting {
    pub id: String,
    pub title: Option<String>,
    pub state: String,
    pub video: bool,
    /// Local date and time.
    pub created: String,
    pub duration_s: Option<u64>,
    /// Size of the media files.
    pub bytes: u64,
}

#[derive(Debug, Clone)]
pub struct Artifact {
    pub id: i64,
    pub path: String,
    pub kind: String,
    pub bytes: u64,
}

#[derive(Debug, Clone)]
pub struct Details {
    pub meeting: Meeting,
    pub files: Vec<Artifact>,
    pub segments: u64,
    pub notes: u64,
}

#[derive(Debug, Clone)]
pub struct Hit {
    pub meeting_id: String,
    pub title: Option<String>,
    /// "title", "transcript", "note", or "unsupported note" for one that the transcript does not bear out.
    pub source: String,
    pub text: String,
    /// When it was said, for a transcript.
    pub start_ms: Option<u64>,
}

/// A meeting with what a list shows of it.
#[derive(Debug, Clone)]
pub struct Overview {
    pub meeting: Meeting,
    pub language: String,
    /// The title was made by the language model.
    pub title_auto: bool,
    pub summary: Option<String>,
    /// Names or labels of who spoke.
    pub speakers: Vec<String>,
    pub segments: u64,
    pub actions_open: u64,
    pub actions_done: u64,
    pub audio_bytes: u64,
    pub video_bytes: u64,
    /// A deletion has begun and is not finished.
    pub deleting: bool,
    pub transcript: Option<crate::Progress>,
    pub notes: Option<crate::Progress>,
}

/// Size of the media of all meetings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Usage {
    pub audio: u64,
    pub video: u64,
    pub other: u64,
}

const MEETING: &str = "SELECT m.id, m.title, m.state, m.video,
    strftime('%Y-%m-%d %H:%M', m.created_ms / 1000, 'unixepoch', 'localtime'),
    (m.ended_ms - m.created_ms) / 1000,
    (SELECT coalesce(sum(bytes), 0) FROM artifacts a WHERE a.meeting_id = m.id)
    FROM meetings m";

fn meeting(r: &Row<'_>) -> rusqlite::Result<Meeting> {
    Ok(Meeting {
        id: r.get(0)?,
        title: r.get(1)?,
        state: r.get(2)?,
        video: r.get(3)?,
        created: r.get(4)?,
        duration_s: r.get::<_, Option<i64>>(5)?.map(|s| s.max(0) as u64),
        bytes: r.get::<_, i64>(6)?.max(0) as u64,
    })
}

/// The words of what the user typed that the search index can hold. A word of punctuation alone would match
/// nothing and so empty the whole search.
pub(crate) fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split_whitespace().filter(|word| {
        word.chars()
            .any(|c| c.is_alphanumeric() || matches!(c, '\u{e000}'..='\u{f8ff}'))
    })
}

pub(crate) fn quoted(word: &str) -> String {
    format!("\"{}\"", word.replace(['"', '\0'], " "))
}

/// Turn what the user typed into an FTS5 query that needs every word, with no operators.
fn fts_query(text: &str) -> String {
    words(text).map(quoted).collect::<Vec<_>>().join(" ")
}

/// As [`fts_query`] for transcripts, where a word also matches other spellings of it, in either script.
fn transcript_query(text: &str) -> String {
    words(text)
        .map(|word| {
            let exact = format!("{{text text_roman}} : {}", quoted(word));
            match crate::roman::key(word) {
                key if key.is_empty() => exact,
                key => format!("({exact} OR text_key : {})", quoted(&key)),
            }
        })
        .collect::<Vec<_>>()
        .join(" AND ")
}

/// Whether every word is in the text in some spelling. Notes have no column of keys in the index.
fn spelled_in(text: &str, query: &str) -> bool {
    let have = format!(" {} ", crate::roman::key(text));
    words(query).all(|word| {
        let key = crate::roman::key(word);
        !key.is_empty() && have.contains(&format!(" {key} "))
    })
}

/// The part of a transcript around the first word that was looked for, with such words in brackets.
fn excerpt(text: &str, query: &str) -> String {
    const BEFORE: usize = 5;
    const LENGTH: usize = 12;
    let wanted: Vec<String> = query.split_whitespace().map(crate::roman::key).collect();
    let words: Vec<&str> = text.split_whitespace().collect();
    let hit = |word: &str| {
        let key = crate::roman::key(word);
        !key.is_empty() && wanted.contains(&key)
    };
    let first = words.iter().position(|w| hit(w)).unwrap_or(0);
    let start = first.saturating_sub(BEFORE);
    let end = words.len().min(start + LENGTH);
    let mut out: Vec<String> = Vec::new();
    for w in &words[start..end] {
        if hit(w) {
            // Punctuation stays outside. Vowel signs belong to the word.
            let inside =
                |c: char| c.is_alphanumeric() || crate::roman::has_devanagari(&c.to_string());
            let core = w.trim_matches(|c| !inside(c));
            out.push(w.replacen(core, &format!("[{core}]"), 1));
        } else {
            out.push((*w).to_owned());
        }
    }
    format!(
        "{}{}{}",
        if start > 0 { "... " } else { "" },
        out.join(" "),
        if end < words.len() { " ..." } else { "" }
    )
}

fn note_source(r: &Row<'_>) -> rusqlite::Result<String> {
    let unsupported = r.get::<_, Option<bool>>(4)?.unwrap_or(false);
    Ok(if unsupported {
        "unsupported note"
    } else {
        "note"
    }
    .to_owned())
}

impl Store {
    /// All meetings, newest first.
    pub fn list(&self) -> Result<Vec<Meeting>> {
        let mut stmt = self
            .conn
            .prepare(&format!("{MEETING} ORDER BY m.created_ms DESC, m.id"))?;
        let rows = stmt.query_map([], meeting)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// What a list shows of one meeting.
    pub fn overview(&self, id: &str) -> Result<Overview> {
        let meeting = self
            .conn
            .query_row(&format!("{MEETING} WHERE m.id = ?1"), [id], meeting)
            .optional()?
            .ok_or(Error::NotFound)?;
        self.overview_of(meeting)
    }

    /// All meetings as a list shows them, newest first.
    pub fn overviews(&self) -> Result<Vec<Overview>> {
        self.list()?
            .into_iter()
            .map(|m| self.overview_of(m))
            .collect()
    }

    fn overview_of(&self, meeting: Meeting) -> Result<Overview> {
        let id = meeting.id.clone();
        let size = |r: &Row<'_>, i: usize| -> rusqlite::Result<u64> {
            Ok(r.get::<_, i64>(i)?.max(0) as u64)
        };
        let mut out = self
            .conn
            .prepare_cached(
                "SELECT m.language, m.title_auto,
                        (SELECT body FROM notes WHERE meeting_id = m.id AND kind = 'summary' LIMIT 1),
                        (SELECT count(*) FROM segments WHERE meeting_id = m.id),
                        (SELECT count(*) FROM action_items WHERE meeting_id = m.id AND status <> 'done'),
                        (SELECT count(*) FROM action_items WHERE meeting_id = m.id AND status = 'done'),
                        (SELECT coalesce(sum(bytes), 0) FROM artifacts WHERE meeting_id = m.id AND kind = 'audio'),
                        (SELECT coalesce(sum(bytes), 0) FROM artifacts WHERE meeting_id = m.id AND kind = 'video')
                 FROM meetings m WHERE m.id = ?1",
            )?
            .query_row([&id], |r| {
                Ok(Overview {
                    meeting,
                    language: r.get(0)?,
                    title_auto: r.get(1)?,
                    summary: r.get(2)?,
                    speakers: Vec::new(),
                    segments: size(r, 3)?,
                    actions_open: size(r, 4)?,
                    actions_done: size(r, 5)?,
                    audio_bytes: size(r, 6)?,
                    video_bytes: size(r, 7)?,
                    deleting: false,
                    transcript: None,
                    notes: None,
                })
            })?;
        out.speakers = self
            .conn
            .prepare_cached(
                "SELECT coalesce(name, label) FROM speakers p WHERE meeting_id = ?1
                   AND EXISTS (SELECT 1 FROM segments WHERE speaker_id = p.id) ORDER BY id",
            )?
            .query_map([&id], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?;
        out.deleting = self.deletion_pending(&id)?;
        out.transcript = self.progress(&id)?;
        out.notes = self.notes_progress(&id)?;
        Ok(out)
    }

    pub fn usage(&self) -> Result<Usage> {
        let mut out = Usage::default();
        let mut stmt = self
            .conn
            .prepare("SELECT kind, sum(bytes) FROM artifacts GROUP BY kind")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let bytes = r.get::<_, i64>(1)?.max(0) as u64;
            match r.get::<_, String>(0)?.as_str() {
                "audio" => out.audio = bytes,
                "video" => out.video = bytes,
                _ => out.other += bytes,
            }
        }
        Ok(out)
    }

    /// The meeting and path of a media file. `None` if it is gone or its meeting is being deleted.
    pub fn artifact(&self, id: i64) -> Result<Option<(String, String)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT meeting_id, path FROM artifacts a WHERE id = ?1 AND NOT EXISTS
                   (SELECT 1 FROM deletions d WHERE d.meeting_id = a.meeting_id AND d.completed_ms IS NULL)",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    pub fn show(&self, id: &str) -> Result<Details> {
        let meeting = self
            .conn
            .query_row(&format!("{MEETING} WHERE m.id = ?1"), [id], meeting)
            .optional()?
            .ok_or(Error::NotFound)?;
        let files = self
            .conn
            .prepare(
                "SELECT path, kind, bytes, id FROM artifacts WHERE meeting_id = ?1 ORDER BY path",
            )?
            .query_map([id], |r| {
                Ok(Artifact {
                    id: r.get(3)?,
                    path: r.get(0)?,
                    kind: r.get(1)?,
                    bytes: r.get::<_, i64>(2)?.max(0) as u64,
                })
            })?
            .collect::<std::result::Result<_, _>>()?;
        let count = |table: &str| -> Result<u64> {
            let n: i64 = self.conn.query_row(
                &format!("SELECT count(*) FROM {table} WHERE meeting_id = ?1"),
                [id],
                |r| r.get(0),
            )?;
            Ok(n.max(0) as u64)
        };
        Ok(Details {
            meeting,
            files,
            segments: count("segments")?,
            notes: count("notes")?,
        })
    }

    /// Search titles, transcripts and notes (both scripts) for whole words. `limit` is for each of the three, so
    /// that a common word in many titles does not hide what was said.
    pub fn search(&self, text: &str, limit: u32) -> Result<Vec<Hit>> {
        let text = &crate::roman::normal(text);
        let query = fts_query(text);
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let hit = |source: &str, r: &Row<'_>| -> rusqlite::Result<Hit> {
            Ok(Hit {
                meeting_id: r.get(0)?,
                title: r.get(1)?,
                source: source.to_owned(),
                text: r.get(2)?,
                start_ms: None,
            })
        };
        // Best first; among equals the newest meeting, and within it the order of the text.
        let mut hits = self
            .conn
            .prepare(
                "SELECT m.id, m.title, m.title
                   FROM meetings_fts JOIN meetings m ON m.n = meetings_fts.rowid
                   WHERE meetings_fts MATCH ?1
                   ORDER BY meetings_fts.rank, m.created_ms DESC, m.id LIMIT ?2",
            )?
            .query_map(params![query, limit], |r| hit("title", r))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let said = self
            .conn
            .prepare(
                "SELECT m.id, m.title, s.text, s.start_ms
                   FROM segments_fts JOIN segments s ON s.id = segments_fts.rowid
                   JOIN meetings m ON m.id = s.meeting_id
                   WHERE segments_fts MATCH ?1
                   ORDER BY segments_fts.rank, m.created_ms DESC, m.id, s.start_ms, s.id LIMIT ?2",
            )?
            .query_map(params![transcript_query(text), limit], |r| {
                let mut found = hit("transcript", r)?;
                found.text = excerpt(&found.text, text);
                found.start_ms = Some(r.get::<_, i64>(3)?.max(0) as u64);
                Ok(found)
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        hits.extend(said);
        hits.extend(self.search_notes(text, &query, limit)?);
        Ok(hits)
    }

    /// Notes with the words as written, then those with them in another spelling. Every note is read for the
    /// second; there are a few to a meeting.
    fn search_notes(&self, text: &str, query: &str, limit: u32) -> Result<Vec<Hit>> {
        let limit = limit as usize;
        let mut ids = Vec::new();
        let mut hits = Vec::new();
        let mut exact = self.conn.prepare(
            "SELECT m.id, m.title, snippet(notes_fts, -1, '[', ']', '...', 12), n.id, n.supported = 0 AND NOT n.edited
               FROM notes_fts JOIN notes n ON n.id = notes_fts.rowid
               JOIN meetings m ON m.id = n.meeting_id
               WHERE notes_fts MATCH ?1
               ORDER BY notes_fts.rank, m.created_ms DESC, m.id, n.id LIMIT ?2",
        )?;
        let mut rows = exact.query(params![query, limit as i64])?;
        while let Some(r) = rows.next()? {
            ids.push(r.get::<_, i64>(3)?);
            hits.push(Hit {
                meeting_id: r.get(0)?,
                title: r.get(1)?,
                source: note_source(r)?,
                text: r.get(2)?,
                start_ms: None,
            });
        }
        let mut all = self.conn.prepare(
            "SELECT m.id, m.title, n.body, n.id, n.supported = 0 AND NOT n.edited FROM notes n JOIN meetings m ON m.id = n.meeting_id
               ORDER BY m.created_ms DESC, m.id, n.id",
        )?;
        let mut rows = all.query([])?;
        while hits.len() < limit
            && let Some(r) = rows.next()?
        {
            let body: String = r.get(2)?;
            if !ids.contains(&r.get(3)?) && spelled_in(&body, text) {
                hits.push(Hit {
                    meeting_id: r.get(0)?,
                    title: r.get(1)?,
                    source: note_source(r)?,
                    text: excerpt(&body, text),
                    start_ms: None,
                });
            }
        }
        Ok(hits)
    }
}
