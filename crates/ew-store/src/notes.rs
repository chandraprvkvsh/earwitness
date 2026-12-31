//! Notes, tasks, chapters and highlights: storing what the notes worker made without touching what the user changed,
//! and reading it back together with its evidence.

use crate::jobs::note_job;
use crate::jobs::still_ours;
use crate::log::Level;
use crate::{Claim, Error, Job, Lock, Result, State, Store, quote};
use ew_types::job::Flag;
use ew_types::job::Stage;
use ew_types::notes::{Item, ItemKind, Line, Notes, NotesInput, Template};
use rusqlite::{OptionalExtension, Transaction, params};
use std::collections::HashMap;
use std::fmt;

/// Share of common words from which a new item is taken for one that the user has dealt with.
const SAME: f64 = 0.6;

/// Kinds of rows in `notes` of which a meeting has one at most.
const SUMMARY: &str = "summary";
const FOLLOW_UP: &str = "follow_up";
const KEYWORDS: &str = "keywords";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Table {
    Notes,
    Actions,
    Highlights,
    Chapters,
}

impl Table {
    const ALL: [Self; 4] = [Self::Notes, Self::Actions, Self::Highlights, Self::Chapters];

    const fn letter(self) -> char {
        match self {
            Self::Notes => 'n',
            Self::Actions => 'a',
            Self::Highlights => 'h',
            Self::Chapters => 'c',
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Notes => "notes",
            Self::Actions => "action_items",
            Self::Highlights => "highlights",
            Self::Chapters => "chapters",
        }
    }

    /// The column with the text.
    const fn text(self) -> &'static str {
        match self {
            Self::Notes => "body",
            Self::Actions | Self::Highlights => "text",
            Self::Chapters => "title",
        }
    }

    /// The name in `item_evidence`.
    const fn evidence(self) -> &'static str {
        match self {
            Self::Notes => "note",
            Self::Actions => "action_item",
            Self::Highlights => "highlight",
            Self::Chapters => "chapter",
        }
    }

    const fn of(kind: ItemKind) -> Self {
        match kind {
            ItemKind::Point | ItemKind::Decision | ItemKind::Question | ItemKind::Risk => {
                Self::Notes
            }
            ItemKind::Action => Self::Actions,
            ItemKind::Highlight => Self::Highlights,
            ItemKind::Chapter => Self::Chapters,
        }
    }
}

/// Names one item for the user: a letter for its kind and a number, as in "a12".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ItemRef {
    table: Table,
    id: i64,
}

impl ItemRef {
    pub fn parse(s: &str) -> Option<Self> {
        let mut chars = s.chars();
        let letter = chars.next()?.to_ascii_lowercase();
        let table = Table::ALL.into_iter().find(|t| t.letter() == letter)?;
        let digits = chars.as_str();
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        Some(Self {
            table,
            id: digits.parse().ok()?,
        })
    }

    pub const fn is_action(self) -> bool {
        matches!(self.table, Table::Actions)
    }
}

impl fmt::Display for ItemRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.table.letter(), self.id)
    }
}

/// What was said for an item, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quote {
    pub quote: String,
    /// `None` if the transcript was replaced since.
    pub segment: Option<i64>,
    pub start_ms: u64,
    pub speaker: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    pub item: ItemRef,
    pub kind: ItemKind,
    pub text: String,
    /// Changed or ticked off by the user, so it is never replaced.
    pub edited: bool,
    /// `None` where nothing is checked. True only if a cited quote is still in its segment now.
    pub supported: Option<bool>,
    pub quotes: Vec<Quote>,
    pub owner: Option<String>,
    pub due: Option<String>,
    pub due_date: Option<String>,
    pub done: bool,
    pub start_ms: u64,
    pub end_ms: u64,
}

/// A text of which a meeting has one: written by the model from checked items, or by the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    pub item: ItemRef,
    pub text: String,
    pub edited: bool,
}

#[derive(Debug, Clone, Default)]
pub struct StoredNotes {
    pub template: Template,
    pub summary: Option<Written>,
    pub follow_up: Option<Written>,
    pub keywords: Option<Written>,
    pub items: Vec<Stored>,
}

/// An action item in the list over all meetings.
#[derive(Debug, Clone)]
pub struct Action {
    pub meeting_id: String,
    pub title: Option<String>,
    /// Local date and time of the meeting.
    pub created: String,
    pub item: Stored,
}

/// Changes to an item. `None` leaves a field as it is; an empty owner or due date removes it.
#[derive(Debug, Clone, Default)]
pub struct Edit {
    pub text: Option<String>,
    pub owner: Option<String>,
    pub due: Option<String>,
    pub done: Option<bool>,
}

fn status(done: bool) -> &'static str {
    if done { "done" } else { "open" }
}

fn delete_item(tx: &Transaction<'_>, table: Table, id: i64) -> Result<()> {
    tx.execute(
        "DELETE FROM item_evidence WHERE item_kind = ?1 AND item_id = ?2",
        params![table.evidence(), id],
    )?;
    tx.execute(&format!("DELETE FROM {} WHERE id = ?1", table.name()), [id])?;
    Ok(())
}

/// Texts of a kind that must not come back: what the user kept, changed or removed.
fn settled(tx: &Transaction<'_>, meeting: &str) -> Result<HashMap<String, Vec<String>>> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    let mut stmt = tx.prepare(
        "SELECT kind, words FROM settled_items WHERE meeting_id = ?1
         UNION ALL SELECT kind, body FROM notes WHERE meeting_id = ?1 AND edited
         UNION ALL SELECT 'action', text FROM action_items WHERE meeting_id = ?1 AND edited
         UNION ALL SELECT 'highlight', text FROM highlights WHERE meeting_id = ?1 AND edited
         UNION ALL SELECT 'chapter', title FROM chapters WHERE meeting_id = ?1 AND edited",
    )?;
    let mut rows = stmt.query([meeting])?;
    while let Some(r) = rows.next()? {
        out.entry(r.get(0)?).or_default().push(r.get(1)?);
    }
    Ok(out)
}

/// The kind of an item and its text, as `settled_items` keeps them.
fn kind_and_text(tx: &Transaction<'_>, item: ItemRef) -> Result<(String, String, String)> {
    let kind = match item.table {
        Table::Notes => "kind",
        Table::Actions => "'action'",
        Table::Highlights => "'highlight'",
        Table::Chapters => "'chapter'",
    };
    tx.query_row(
        &format!(
            "SELECT meeting_id, {kind}, {} FROM {} WHERE id = ?1",
            item.table.text(),
            item.table.name()
        ),
        [item.id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .optional()?
    .ok_or(Error::NoItem)
}

fn settle(tx: &Transaction<'_>, (meeting, kind, text): &(String, String, String)) -> Result<()> {
    tx.execute(
        "INSERT INTO settled_items (meeting_id, kind, words) VALUES (?1, ?2, ?3)",
        params![meeting, kind, text],
    )?;
    Ok(())
}

fn insert_item(tx: &Transaction<'_>, meeting: &str, item: &Item, supported: bool) -> Result<i64> {
    match Table::of(item.kind) {
        Table::Notes => tx.execute(
            "INSERT INTO notes (meeting_id, kind, body, supported) VALUES (?1, ?2, ?3, ?4)",
            params![meeting, item.kind.as_str(), item.text, supported],
        )?,
        Table::Actions => tx.execute(
            "INSERT INTO action_items (meeting_id, text, owner, due, due_date, status, supported)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                meeting,
                item.text,
                item.owner,
                item.due,
                item.due_date,
                status(item.done),
                supported
            ],
        )?,
        Table::Highlights => tx.execute(
            "INSERT INTO highlights (meeting_id, start_ms, end_ms, text, supported)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                meeting,
                item.start_ms as i64,
                item.end_ms as i64,
                item.text,
                supported
            ],
        )?,
        Table::Chapters => tx.execute(
            "INSERT INTO chapters (meeting_id, start_ms, end_ms, title) VALUES (?1, ?2, ?3, ?4)",
            params![meeting, item.start_ms as i64, item.end_ms as i64, item.text],
        )?,
    };
    Ok(tx.last_insert_rowid())
}

impl Store {
    /// Queue the notes of a meeting because the user asked. Those that are there are replaced once the new ones are
    /// made, except what the user changed.
    pub fn enqueue_notes(
        &mut self,
        _lock: &Lock,
        id: &str,
        template: Option<Template>,
    ) -> Result<()> {
        let state = self.state_of(id)?.ok_or(Error::NotFound)?;
        if self.deletion_pending(id)? {
            return Err(Error::DeletionPending);
        }
        let tx = self.conn.transaction()?;
        let ready: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM segments WHERE meeting_id = ?1)
                AND NOT EXISTS (SELECT 1 FROM jobs WHERE meeting_id = ?1 AND stage <> 'notes'
                                  AND state IN ('queued','running','failed'))",
            [id],
            |r| r.get(0),
        )?;
        if !ready || (state != State::Ready.as_str() && state != State::Reviewed.as_str()) {
            return Err(Error::NoTranscript);
        }
        if let Some(template) = template {
            tx.execute(
                "UPDATE meetings SET template = ?2 WHERE id = ?1",
                params![id, template.as_str()],
            )?;
        }
        tx.execute(
            "INSERT INTO jobs (meeting_id, stage) VALUES (?1, 'notes')
             ON CONFLICT (meeting_id, stage) DO UPDATE SET state = 'queued', attempts = 0, error = NULL",
            [id],
        )?;
        note_job(
            &tx,
            id,
            Stage::Notes,
            Level::Info,
            "Summary and notes asked for",
            None,
        )?;
        tx.commit()?;
        Ok(())
    }

    /// What the notes worker needs to know. What the microphone heard from the loudspeakers is left out.
    pub fn notes_input(&self, id: &str) -> Result<NotesInput> {
        let (date, template): (String, String) = self
            .conn
            .query_row(
                "SELECT strftime('%Y-%m-%d', created_ms / 1000, 'unixepoch', 'localtime'), template
                 FROM meetings WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        Ok(NotesInput {
            date,
            template: Template::parse(&template).unwrap_or_default(),
            lines: self.lines(id)?,
            env_file: None,
        })
    }

    pub(crate) fn lines(&self, id: &str) -> Result<Vec<Line>> {
        Ok(self
            .transcript(id)?
            .into_iter()
            .filter(|s| !s.flags.contains(&Flag::Bleed))
            .map(|s| Line {
                segment: s.id,
                start_ms: s.start_ms,
                end_ms: s.end_ms,
                speaker: s.speaker.unwrap_or_else(|| "Unknown".into()),
                text: s.text,
                unclear: s.flags.iter().any(|f| *f != Flag::PossibleBleed),
            })
            .collect())
    }

    /// Replace the notes of a meeting. Whatever the user wrote, changed, ticked off or removed stays that way. The
    /// evidence is checked once more against the transcript as it is now.
    pub fn save_notes(&mut self, _lock: &Lock, job: &Job, notes: &Notes) -> Result<Claim> {
        let tx = self.conn.transaction()?;
        if !still_ours(&tx, job)? {
            return Ok(Claim::Lost);
        }
        let id = &job.meeting_id;
        for table in Table::ALL {
            let old: Vec<i64> = tx
                .prepare(&format!(
                    "SELECT id FROM {} WHERE meeting_id = ?1 AND NOT edited",
                    table.name()
                ))?
                .query_map([id], |r| r.get(0))?
                .collect::<std::result::Result<_, _>>()?;
            for row in old {
                delete_item(&tx, table, row)?;
            }
        }
        let settled = settled(&tx, id)?;
        for item in &notes.items {
            let same = |text: &String| quote::alike(text, &item.text, SAME);
            if settled
                .get(item.kind.as_str())
                .is_some_and(|all| all.iter().any(same))
            {
                continue;
            }
            let mut found = Vec::new();
            for cite in &item.cites {
                let text: Option<String> = tx
                    .query_row(
                        "SELECT text FROM segments WHERE id = ?1 AND meeting_id = ?2",
                        params![cite.segment, id],
                        |r| r.get(0),
                    )
                    .optional()?;
                if text.is_some_and(|t| quote::is_in(&cite.quote, &t)) {
                    found.push(cite);
                }
            }
            let row = insert_item(&tx, id, item, item.supported && !found.is_empty())?;
            for cite in found {
                tx.execute(
                    "INSERT INTO item_evidence (meeting_id, item_kind, item_id, segment_id, quote)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        id,
                        Table::of(item.kind).evidence(),
                        row,
                        cite.segment,
                        cite.quote
                    ],
                )?;
            }
        }
        let keywords = notes.keywords.join(", ");
        for (kind, body) in [
            (SUMMARY, &notes.summary),
            (FOLLOW_UP, &notes.follow_up),
            (KEYWORDS, &keywords),
        ] {
            if !body.is_empty() && !settled.contains_key(kind) {
                tx.execute(
                    "INSERT INTO notes (meeting_id, kind, body) VALUES (?1, ?2, ?3)",
                    params![id, kind, body],
                )?;
            }
        }
        if let Some(title) = &notes.title {
            // A title that was given when the recording started is the user's as well.
            tx.execute(
                "UPDATE meetings SET title = ?2, title_auto = 1
                 WHERE id = ?1 AND NOT title_edited AND (title IS NULL OR title_auto)",
                params![id, title],
            )?;
        }
        tx.execute(
            "UPDATE jobs SET state = 'done', error = NULL WHERE id = ?1",
            [job.id],
        )?;
        note_job(
            &tx,
            id,
            Stage::Notes,
            Level::Info,
            "Summary and notes ready",
            None,
        )?;
        tx.commit()?;
        Ok(Claim::Ours)
    }

    /// Give a meeting a title that is never replaced by itself.
    pub fn set_title(&mut self, _lock: &Lock, id: &str, title: &str) -> Result<()> {
        let n = self.conn.execute(
            "UPDATE meetings SET title = ?2, title_edited = 1, title_auto = 0 WHERE id = ?1",
            params![id, title],
        )?;
        if n == 0 {
            return Err(Error::NotFound);
        }
        Ok(())
    }

    /// Change an item. From then on it is the user's and stays when the notes are made again.
    pub fn edit_item(&mut self, _lock: &Lock, item: ItemRef, edit: &Edit) -> Result<()> {
        let tx = self.conn.transaction()?;
        let before = kind_and_text(&tx, item)?;
        if let Some(text) = &edit.text
            && *text != before.2
        {
            settle(&tx, &before)?;
            tx.execute(
                &format!(
                    "UPDATE {} SET {} = ?2 WHERE id = ?1",
                    item.table.name(),
                    item.table.text()
                ),
                params![item.id, text],
            )?;
        }
        if item.is_action() {
            let set = |text: &Option<String>| text.clone().filter(|t| !t.is_empty());
            if edit.owner.is_some() {
                tx.execute(
                    "UPDATE action_items SET owner = ?2 WHERE id = ?1",
                    params![item.id, set(&edit.owner)],
                )?;
            }
            if edit.due.is_some() {
                // The day that was worked out belongs to the old words.
                tx.execute(
                    "UPDATE action_items SET due = ?2, due_date = NULL WHERE id = ?1",
                    params![item.id, set(&edit.due)],
                )?;
            }
            if let Some(done) = edit.done {
                tx.execute(
                    "UPDATE action_items SET status = ?2 WHERE id = ?1",
                    params![item.id, status(done)],
                )?;
            }
        }
        tx.execute(
            &format!("UPDATE {} SET edited = 1 WHERE id = ?1", item.table.name()),
            [item.id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Remove an item. It does not come back when the notes are made again.
    pub fn remove_item(&mut self, _lock: &Lock, item: ItemRef) -> Result<()> {
        crate::backup::remove(self.root())?;
        let tx = self.conn.transaction()?;
        let before = kind_and_text(&tx, item)?;
        settle(&tx, &before)?;
        delete_item(&tx, item.table, item.id)?;
        tx.commit()?;
        Ok(())
    }

    /// The notes of a meeting.
    pub fn notes(&self, id: &str) -> Result<StoredNotes> {
        let template: String = self
            .conn
            .query_row("SELECT template FROM meetings WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .optional()?
            .ok_or(Error::NotFound)?;
        let mut out = StoredNotes {
            template: Template::parse(&template).unwrap_or_default(),
            ..StoredNotes::default()
        };
        let mut stmt = self.conn.prepare(
            "SELECT id, kind, body, edited, supported FROM notes WHERE meeting_id = ?1 ORDER BY id",
        )?;
        let mut rows = stmt.query([id])?;
        while let Some(r) = rows.next()? {
            let item = ItemRef {
                table: Table::Notes,
                id: r.get(0)?,
            };
            let (kind, text, edited): (String, String, bool) = (r.get(1)?, r.get(2)?, r.get(3)?);
            let written = Some(Written {
                item,
                text: text.clone(),
                edited,
            });
            match kind.as_str() {
                SUMMARY => out.summary = written,
                FOLLOW_UP => out.follow_up = written,
                KEYWORDS => out.keywords = written,
                other => {
                    if let Some(kind) = ItemKind::parse(other) {
                        let supported = r.get(4)?;
                        out.items
                            .push(self.stored(item, kind, text, edited, supported)?);
                    }
                }
            }
        }
        for a in self.actions_where("a.meeting_id = ?1", id)? {
            out.items.push(a.item);
        }
        for (table, kind, supported) in [
            (Table::Highlights, ItemKind::Highlight, "supported"),
            (Table::Chapters, ItemKind::Chapter, "NULL"),
        ] {
            let mut stmt = self.conn.prepare(&format!(
                "SELECT id, {}, edited, {supported}, start_ms, end_ms FROM {}
                 WHERE meeting_id = ?1 ORDER BY start_ms, id",
                table.text(),
                table.name()
            ))?;
            let mut rows = stmt.query([id])?;
            while let Some(r) = rows.next()? {
                let item = ItemRef {
                    table,
                    id: r.get(0)?,
                };
                let mut stored = self.stored(item, kind, r.get(1)?, r.get(2)?, r.get(3)?)?;
                stored.start_ms = r.get::<_, i64>(4)?.max(0) as u64;
                stored.end_ms = r.get::<_, i64>(5)?.max(0) as u64;
                out.items.push(stored);
            }
        }
        Ok(out)
    }

    /// Action items of all meetings, newest meeting first; within one in the order they came up.
    pub fn actions(&self) -> Result<Vec<Action>> {
        self.actions_where("?1 = ''", "")
    }

    fn actions_where(&self, which: &str, value: &str) -> Result<Vec<Action>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT a.id, a.text, a.edited, a.supported, a.owner, a.due, a.due_date, a.status = 'done',
                    m.id, m.title, strftime('%Y-%m-%d %H:%M', m.created_ms / 1000, 'unixepoch', 'localtime')
             FROM action_items a JOIN meetings m ON m.id = a.meeting_id
             WHERE {which} ORDER BY m.created_ms DESC, m.id, a.id"
        ))?;
        let mut rows = stmt.query([value])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let item = ItemRef {
                table: Table::Actions,
                id: r.get(0)?,
            };
            let stored = self.stored(item, ItemKind::Action, r.get(1)?, r.get(2)?, r.get(3)?)?;
            out.push(Action {
                meeting_id: r.get(8)?,
                title: r.get(9)?,
                created: r.get(10)?,
                item: Stored {
                    owner: r.get(4)?,
                    due: r.get(5)?,
                    due_date: r.get(6)?,
                    done: r.get(7)?,
                    ..stored
                },
            });
        }
        Ok(out)
    }

    /// An item with its evidence, which is checked against the transcript as it is now.
    fn stored(
        &self,
        item: ItemRef,
        kind: ItemKind,
        text: String,
        edited: bool,
        supported: Option<bool>,
    ) -> Result<Stored> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT e.quote, s.id, s.start_ms, coalesce(p.name, p.label), s.text
             FROM item_evidence e LEFT JOIN segments s ON s.id = e.segment_id
             LEFT JOIN speakers p ON p.id = s.speaker_id
             WHERE e.item_kind = ?1 AND e.item_id = ?2 ORDER BY e.id",
        )?;
        let mut rows = stmt.query(params![item.table.evidence(), item.id])?;
        let (mut quotes, mut holds) = (Vec::new(), false);
        while let Some(r) = rows.next()? {
            let quote: String = r.get::<_, Option<String>>(0)?.unwrap_or_default();
            let said: Option<String> = r.get(4)?;
            holds |= said.is_some_and(|said| quote::is_in(&quote, &said));
            quotes.push(Quote {
                quote,
                segment: r.get(1)?,
                start_ms: r.get::<_, Option<i64>>(2)?.unwrap_or(0).max(0) as u64,
                speaker: r.get(3)?,
            });
        }
        Ok(Stored {
            item,
            kind,
            text,
            edited,
            supported: supported.map(|s| s && holds),
            quotes,
            owner: None,
            due: None,
            due_date: None,
            done: false,
            start_ms: 0,
            end_ms: 0,
        })
    }
}
