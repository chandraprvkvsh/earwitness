//! Finding the passages that may answer a question, and keeping the answers.

use crate::query::{quoted, words};
use crate::{Error, Lock, Result, Store, quote, roman};
use ew_types::clock;
use ew_types::notes::{Cite, Line};
use rusqlite::{OptionalExtension, params};
use std::collections::BTreeSet;

/// Lines of one meeting that belong together, in the order they were spoken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passage {
    pub meeting_id: String,
    pub title: Option<String>,
    /// Local date, `YYYY-MM-DD`.
    pub date: String,
    pub lines: Vec<Line>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Citation {
    pub meeting_id: String,
    pub title: Option<String>,
    /// Local date and time of the meeting.
    pub created: String,
    /// `None` if the transcript was replaced since.
    pub start_ms: Option<u64>,
    pub speaker: Option<String>,
    pub quote: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedAnswer {
    pub question: String,
    pub answer: String,
    /// Local date and time.
    pub asked: String,
    pub citations: Vec<Citation>,
}

impl Store {
    /// The segments that match any of the terms best, in any spelling, with the lines around them.
    pub fn passages(
        &self,
        terms: &[String],
        only: Option<&str>,
        limit: u32,
    ) -> Result<Vec<Passage>> {
        const AROUND: usize = 2;
        if let Some(id) = only {
            self.state_of(id)?.ok_or(Error::NotFound)?;
        }
        let mut any = BTreeSet::new();
        for term in terms {
            for word in words(&roman::normal(term)) {
                any.insert(format!("{{text text_roman}} : {}", quoted(word)));
                let key = roman::key(word);
                if !key.is_empty() {
                    any.insert(format!("text_key : {}", quoted(&key)));
                }
            }
        }
        if any.is_empty() {
            return Ok(Vec::new());
        }
        let query = any.into_iter().collect::<Vec<_>>().join(" OR ");
        let hits: Vec<(i64, String)> = self
            .conn
            .prepare(
                "SELECT s.id, s.meeting_id FROM segments_fts JOIN segments s ON s.id = segments_fts.rowid
                 WHERE segments_fts MATCH ?1 AND (?2 IS NULL OR s.meeting_id = ?2)
                   AND ',' || s.flags || ',' NOT LIKE '%,bleed,%'
                   AND NOT EXISTS (SELECT 1 FROM deletions d
                                   WHERE d.meeting_id = s.meeting_id AND d.scope = 'everything' AND d.completed_ms IS NULL)
                 ORDER BY segments_fts.rank, s.id LIMIT ?3",
            )?
            .query_map(params![query, only, limit], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<_, _>>()?;
        // Meetings in the order of their best hit.
        let mut meetings: Vec<&String> = Vec::new();
        for (_, meeting) in &hits {
            if !meetings.contains(&meeting) {
                meetings.push(meeting);
            }
        }
        let mut out = Vec::new();
        for meeting in meetings {
            let (title, date) = self.conn.query_row(
                "SELECT title, strftime('%Y-%m-%d', created_ms / 1000, 'unixepoch', 'localtime')
                 FROM meetings WHERE id = ?1",
                [meeting],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let lines = self.lines(meeting)?;
            let keep: BTreeSet<usize> = lines
                .iter()
                .enumerate()
                .filter(|(_, l)| hits.iter().any(|(id, _)| *id == l.segment))
                .flat_map(|(i, _)| i.saturating_sub(AROUND)..(i + AROUND + 1).min(lines.len()))
                .collect();
            out.push(Passage {
                meeting_id: meeting.clone(),
                title,
                date,
                lines: keep.into_iter().map(|i| lines[i].clone()).collect(),
            });
        }
        Ok(out)
    }

    /// Keep an answer with what it cites. `read` are the meetings the model saw: the answer goes when any of them is
    /// deleted, because it may hold words of a meeting that it does not cite. Fails if a source is gone or changed.
    pub fn save_answer(
        &mut self,
        _lock: &Lock,
        only: Option<&str>,
        question: &str,
        answer: &str,
        cites: &[Cite],
        read: &[String],
    ) -> Result<SavedAnswer> {
        if cites.is_empty() {
            return Err(Error::SourceGone);
        }
        let tx = self.conn.transaction()?;
        for id in read {
            let there: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM meetings WHERE id = ?1)
                    AND NOT EXISTS(SELECT 1 FROM deletions
                                   WHERE meeting_id = ?1 AND scope = 'everything' AND completed_ms IS NULL)",
                [id],
                |r| r.get(0),
            )?;
            if !there {
                return Err(Error::SourceGone);
            }
        }
        tx.execute(
            "INSERT INTO qa (meeting_id, question, answer, created_ms) VALUES (?1, ?2, ?3, ?4)",
            params![only, question, answer, clock::wall_ms() as i64],
        )?;
        let qa = tx.last_insert_rowid();
        for id in read {
            tx.execute(
                "INSERT INTO qa_citations (qa_id, meeting_id) VALUES (?1, ?2)",
                params![qa, id],
            )?;
        }
        for cite in cites {
            let (meeting, text): (String, String) = tx
                .query_row(
                    "SELECT meeting_id, text FROM segments WHERE id = ?1",
                    [cite.segment],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?
                .ok_or(Error::SourceGone)?;
            if !quote::is_in(&cite.quote, &text) || !read.contains(&meeting) {
                return Err(Error::SourceGone);
            }
            tx.execute(
                "INSERT INTO qa_citations (qa_id, meeting_id, segment_id, quote) VALUES (?1, ?2, ?3, ?4)",
                params![qa, meeting, cite.segment, cite.quote],
            )?;
        }
        tx.commit()?;
        self.answers_where("id = ?1", qa)?
            .pop()
            .ok_or(Error::SourceGone)
    }

    /// Answers that were kept, newest first.
    pub fn answers(&self) -> Result<Vec<SavedAnswer>> {
        self.answers_where("?1 = 0", 0)
    }

    fn answers_where(&self, which: &str, value: i64) -> Result<Vec<SavedAnswer>> {
        let rows: Vec<(i64, String, String, String)> = self
            .conn
            .prepare(&format!(
                "SELECT id, question, answer,
                        strftime('%Y-%m-%d %H:%M', created_ms / 1000, 'unixepoch', 'localtime')
                 FROM qa WHERE {which} ORDER BY created_ms DESC, id DESC"
            ))?
            .query_map([value], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .collect::<std::result::Result<_, _>>()?;
        let mut cited = self.conn.prepare(
            "SELECT m.id, m.title, strftime('%Y-%m-%d %H:%M', m.created_ms / 1000, 'unixepoch', 'localtime'),
                    s.start_ms, coalesce(p.name, p.label), c.quote
             FROM qa_citations c JOIN meetings m ON m.id = c.meeting_id
             LEFT JOIN segments s ON s.id = c.segment_id LEFT JOIN speakers p ON p.id = s.speaker_id
             WHERE c.qa_id = ?1 AND c.quote IS NOT NULL ORDER BY c.id",
        )?;
        rows.into_iter()
            .map(|(id, question, answer, asked)| {
                let citations = cited
                    .query_map([id], |r| {
                        Ok(Citation {
                            meeting_id: r.get(0)?,
                            title: r.get(1)?,
                            created: r.get(2)?,
                            start_ms: r.get::<_, Option<i64>>(3)?.map(|t| t.max(0) as u64),
                            speaker: r.get(4)?,
                            quote: r.get(5)?,
                        })
                    })?
                    .collect::<std::result::Result<_, _>>()?;
                Ok(SavedAnswer {
                    question,
                    answer,
                    asked,
                    citations,
                })
            })
            .collect()
    }
}
