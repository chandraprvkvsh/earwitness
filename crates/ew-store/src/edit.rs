//! Corrections by the user to a transcript. What the user wrote is never replaced by a machine: a new transcript is
//! refused while such corrections are there.

use crate::{Error, Lock, Result, State, Store, roman};
use ew_types::job::Language;
use rusqlite::{OptionalExtension, params};

impl Store {
    /// Replace the words of a segment. Notes that quote it are checked against the new words when they are shown.
    pub fn set_text(&mut self, _lock: &Lock, segment: i64, text: &str) -> Result<()> {
        let text = roman::normal(text.trim());
        let latin = Some(roman::roman(&text)).filter(|l| *l != text);
        let n = self.conn.execute(
            "UPDATE segments SET text = ?2, text_roman = ?3, text_key = ?4, edited = 1 WHERE id = ?1",
            params![segment, text, latin, roman::key(&text)],
        )?;
        if n == 0 {
            return Err(Error::NoItem);
        }
        Ok(())
    }

    /// Name a speaker of a meeting. An empty name brings the label back, such as "Speaker 1".
    pub fn name_speaker(
        &mut self,
        _lock: &Lock,
        meeting: &str,
        speaker: i64,
        name: &str,
    ) -> Result<()> {
        let name = Some(name.trim()).filter(|n| !n.is_empty());
        let n = self.conn.execute(
            "UPDATE speakers SET name = ?3 WHERE id = ?2 AND meeting_id = ?1",
            params![meeting, speaker, name],
        )?;
        if n == 0 {
            return Err(Error::NoItem);
        }
        Ok(())
    }

    /// Set what a meeting is in. Only before there is text; afterwards see [`Store::enqueue`].
    pub fn set_language(&mut self, _lock: &Lock, id: &str, language: Language) -> Result<()> {
        let state: Option<String> = self
            .conn
            .query_row(
                "SELECT state FROM meetings WHERE id = ?1
                   AND NOT EXISTS (SELECT 1 FROM segments WHERE meeting_id = ?1)",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        match state.as_deref() {
            None if self.state_of(id)?.is_none() => return Err(Error::NotFound),
            None => return Err(Error::HasTranscript),
            Some(s) if s == State::Processing.as_str() => return Err(Error::Busy),
            Some(_) => {}
        }
        self.conn.execute(
            "UPDATE meetings SET language = ?2 WHERE id = ?1",
            params![id, language.as_str()],
        )?;
        Ok(())
    }
}
