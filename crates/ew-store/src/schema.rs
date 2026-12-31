//! Schema and migrations. A released migration is never edited; add a new one.

use crate::{Error, Result};
use rusqlite::{Connection, TransactionBehavior};
use std::time::Duration;

pub(crate) const MIGRATIONS: &[&str] = &[V1, V2, V3, V4, V5];

/// `meetings.n` is an explicit integer key because VACUUM may renumber implicit rowids, which the search index
/// refers to.
pub(crate) const V1: &str = "
CREATE TABLE meetings (
  n INTEGER PRIMARY KEY,
  id TEXT NOT NULL UNIQUE,
  title TEXT,
  title_edited INTEGER NOT NULL DEFAULT 0,
  state TEXT NOT NULL CHECK (state IN ('recording','finalizing','queued','processing','ready','reviewed',
                                       'interrupted','failed')),
  video INTEGER NOT NULL DEFAULT 0,
  language TEXT NOT NULL DEFAULT 'hinglish',
  created_ms INTEGER NOT NULL,
  ended_ms INTEGER,
  -- A playback file could not be made; only an explicit recovery tries again.
  playback_failed INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE parts (
  id INTEGER PRIMARY KEY,
  meeting_id TEXT NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
  part INTEGER NOT NULL,
  track TEXT NOT NULL CHECK (track IN ('mic','remote','screen')),
  start_mono_ns INTEGER,
  duration_ms INTEGER,
  UNIQUE (meeting_id, part, track)
);
CREATE TABLE artifacts (
  id INTEGER PRIMARY KEY,
  meeting_id TEXT NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
  path TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('audio','video','other')),
  bytes INTEGER NOT NULL,
  UNIQUE (meeting_id, path)
);
CREATE TABLE speakers (
  id INTEGER PRIMARY KEY,
  meeting_id TEXT NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
  label TEXT NOT NULL,
  name TEXT
);
CREATE TABLE segments (
  id INTEGER PRIMARY KEY,
  meeting_id TEXT NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
  speaker_id INTEGER REFERENCES speakers(id) ON DELETE SET NULL,
  track TEXT NOT NULL,
  start_ms INTEGER NOT NULL,
  end_ms INTEGER NOT NULL,
  text TEXT NOT NULL,
  text_roman TEXT,
  edited INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE notes (
  id INTEGER PRIMARY KEY,
  meeting_id TEXT NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
  kind TEXT NOT NULL,
  body TEXT NOT NULL,
  edited INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE chapters (
  id INTEGER PRIMARY KEY,
  meeting_id TEXT NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
  start_ms INTEGER NOT NULL,
  end_ms INTEGER NOT NULL,
  title TEXT NOT NULL,
  edited INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE action_items (
  id INTEGER PRIMARY KEY,
  meeting_id TEXT NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
  text TEXT NOT NULL,
  owner TEXT,
  due TEXT,
  status TEXT NOT NULL DEFAULT 'open',
  edited INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE highlights (
  id INTEGER PRIMARY KEY,
  meeting_id TEXT NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
  start_ms INTEGER NOT NULL,
  end_ms INTEGER NOT NULL,
  text TEXT NOT NULL,
  edited INTEGER NOT NULL DEFAULT 0
);
-- A question about one meeting, or about all of them when meeting_id is null.
CREATE TABLE qa (
  id INTEGER PRIMARY KEY,
  meeting_id TEXT REFERENCES meetings(id) ON DELETE CASCADE,
  question TEXT NOT NULL,
  answer TEXT NOT NULL,
  created_ms INTEGER NOT NULL
);
CREATE TABLE item_evidence (
  id INTEGER PRIMARY KEY,
  meeting_id TEXT NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
  item_kind TEXT NOT NULL CHECK (item_kind IN ('note','chapter','action_item','highlight')),
  item_id INTEGER NOT NULL,
  -- The link to the meeting outlives a transcript that is replaced.
  segment_id INTEGER REFERENCES segments(id) ON DELETE SET NULL
);
CREATE TABLE qa_citations (
  id INTEGER PRIMARY KEY,
  qa_id INTEGER NOT NULL REFERENCES qa(id) ON DELETE CASCADE,
  meeting_id TEXT NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
  segment_id INTEGER REFERENCES segments(id) ON DELETE SET NULL
);
CREATE TABLE jobs (
  id INTEGER PRIMARY KEY,
  meeting_id TEXT NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
  stage TEXT NOT NULL,
  state TEXT NOT NULL DEFAULT 'queued' CHECK (state IN ('queued','running','done','failed','cancelled')),
  checkpoint TEXT,
  error TEXT
);
-- Receipts without content. A row without completed_ms is an intent that must still be carried out.
CREATE TABLE deletions (
  id INTEGER PRIMARY KEY,
  meeting_id TEXT NOT NULL,
  scope TEXT NOT NULL CHECK (scope IN ('video','audio','audio-video','everything')),
  requested_ms INTEGER NOT NULL,
  completed_ms INTEGER
);
CREATE INDEX segments_meeting ON segments(meeting_id, start_ms);
CREATE INDEX notes_meeting ON notes(meeting_id);
CREATE INDEX qa_citations_meeting ON qa_citations(meeting_id);
CREATE INDEX qa_citations_segment ON qa_citations(segment_id);
CREATE INDEX item_evidence_segment ON item_evidence(segment_id);

CREATE VIRTUAL TABLE meetings_fts USING fts5(title, content='meetings', content_rowid='n',
  tokenize=\"unicode61 remove_diacritics 0 categories 'L* N* Co Mn Mc'\");
CREATE VIRTUAL TABLE segments_fts USING fts5(text, text_roman, content='segments', content_rowid='id',
  tokenize=\"unicode61 remove_diacritics 0 categories 'L* N* Co Mn Mc'\");
CREATE VIRTUAL TABLE notes_fts USING fts5(body, content='notes', content_rowid='id',
  tokenize=\"unicode61 remove_diacritics 0 categories 'L* N* Co Mn Mc'\");
INSERT INTO meetings_fts(meetings_fts, rank) VALUES ('secure-delete', 1);
INSERT INTO segments_fts(segments_fts, rank) VALUES ('secure-delete', 1);
INSERT INTO notes_fts(notes_fts, rank) VALUES ('secure-delete', 1);

CREATE TRIGGER meetings_ai AFTER INSERT ON meetings BEGIN
  INSERT INTO meetings_fts(rowid, title) VALUES (new.n, new.title);
END;
CREATE TRIGGER meetings_ad AFTER DELETE ON meetings BEGIN
  INSERT INTO meetings_fts(meetings_fts, rowid, title) VALUES ('delete', old.n, old.title);
END;
CREATE TRIGGER meetings_au AFTER UPDATE OF title ON meetings BEGIN
  INSERT INTO meetings_fts(meetings_fts, rowid, title) VALUES ('delete', old.n, old.title);
  INSERT INTO meetings_fts(rowid, title) VALUES (new.n, new.title);
END;
CREATE TRIGGER segments_ai AFTER INSERT ON segments BEGIN
  INSERT INTO segments_fts(rowid, text, text_roman) VALUES (new.id, new.text, new.text_roman);
END;
CREATE TRIGGER segments_ad AFTER DELETE ON segments BEGIN
  INSERT INTO segments_fts(segments_fts, rowid, text, text_roman)
    VALUES ('delete', old.id, old.text, old.text_roman);
END;
CREATE TRIGGER segments_au AFTER UPDATE OF text, text_roman ON segments BEGIN
  INSERT INTO segments_fts(segments_fts, rowid, text, text_roman)
    VALUES ('delete', old.id, old.text, old.text_roman);
  INSERT INTO segments_fts(rowid, text, text_roman) VALUES (new.id, new.text, new.text_roman);
END;
CREATE TRIGGER notes_ai AFTER INSERT ON notes BEGIN
  INSERT INTO notes_fts(rowid, body) VALUES (new.id, new.body);
END;
CREATE TRIGGER notes_ad AFTER DELETE ON notes BEGIN
  INSERT INTO notes_fts(notes_fts, rowid, body) VALUES ('delete', old.id, old.body);
END;
CREATE TRIGGER notes_au AFTER UPDATE OF body ON notes BEGIN
  INSERT INTO notes_fts(notes_fts, rowid, body) VALUES ('delete', old.id, old.body);
  INSERT INTO notes_fts(rowid, body) VALUES (new.id, new.body);
END;
";

/// Transcripts made by jobs. `chunk` is the number of the piece of sound a segment was made from, unique so that
/// repeated work cannot store it twice. `text_key` holds the words in a spelling-independent form.
const V2: &str = "
ALTER TABLE segments ADD COLUMN text_key TEXT;
ALTER TABLE segments ADD COLUMN chunk INTEGER;
ALTER TABLE segments ADD COLUMN flags TEXT NOT NULL DEFAULT '';
ALTER TABLE segments ADD COLUMN avg_logprob REAL;
CREATE UNIQUE INDEX segments_chunk ON segments(meeting_id, chunk);
ALTER TABLE jobs ADD COLUMN done INTEGER NOT NULL DEFAULT 0;
ALTER TABLE jobs ADD COLUMN attempts INTEGER NOT NULL DEFAULT 0;
CREATE UNIQUE INDEX jobs_stage ON jobs(meeting_id, stage);
CREATE UNIQUE INDEX speakers_label ON speakers(meeting_id, label);

DROP TRIGGER segments_ai;
DROP TRIGGER segments_ad;
DROP TRIGGER segments_au;
DROP TABLE segments_fts;
CREATE VIRTUAL TABLE segments_fts USING fts5(text, text_roman, text_key, content='segments', content_rowid='id',
  tokenize=\"unicode61 remove_diacritics 0 categories 'L* N* Co Mn Mc'\");
INSERT INTO segments_fts(segments_fts, rank) VALUES ('secure-delete', 1);
INSERT INTO segments_fts(segments_fts) VALUES ('rebuild');
CREATE TRIGGER segments_ai AFTER INSERT ON segments BEGIN
  INSERT INTO segments_fts(rowid, text, text_roman, text_key)
    VALUES (new.id, new.text, new.text_roman, new.text_key);
END;
CREATE TRIGGER segments_ad AFTER DELETE ON segments BEGIN
  INSERT INTO segments_fts(segments_fts, rowid, text, text_roman, text_key)
    VALUES ('delete', old.id, old.text, old.text_roman, old.text_key);
END;
CREATE TRIGGER segments_au AFTER UPDATE OF text, text_roman, text_key ON segments BEGIN
  INSERT INTO segments_fts(segments_fts, rowid, text, text_roman, text_key)
    VALUES ('delete', old.id, old.text, old.text_roman, old.text_key);
  INSERT INTO segments_fts(rowid, text, text_roman, text_key)
    VALUES (new.id, new.text, new.text_roman, new.text_key);
END;
";

/// Notes. `supported` is null where nothing was checked. `settled_items` holds the words of items that the user
/// changed or removed, so that making the notes again does not bring them back.
const V3: &str = "
ALTER TABLE meetings ADD COLUMN template TEXT NOT NULL DEFAULT 'general';
ALTER TABLE meetings ADD COLUMN title_auto INTEGER NOT NULL DEFAULT 0;
ALTER TABLE notes ADD COLUMN supported INTEGER;
ALTER TABLE action_items ADD COLUMN supported INTEGER;
ALTER TABLE action_items ADD COLUMN due_date TEXT;
ALTER TABLE highlights ADD COLUMN supported INTEGER;
ALTER TABLE item_evidence ADD COLUMN quote TEXT;
-- Null: the segment was read for the answer but is not cited.
ALTER TABLE qa_citations ADD COLUMN quote TEXT;
CREATE TABLE settled_items (
  id INTEGER PRIMARY KEY,
  meeting_id TEXT NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
  kind TEXT NOT NULL,
  words TEXT NOT NULL
);
CREATE INDEX settled_items_meeting ON settled_items(meeting_id);
CREATE INDEX item_evidence_item ON item_evidence(item_kind, item_id);
CREATE INDEX action_items_meeting ON action_items(meeting_id);
";

/// The activity log. It outlives a meeting only in saying that it was deleted, so it does not refer to `meetings`.
const V4: &str = "
CREATE TABLE events (
  id INTEGER PRIMARY KEY,
  at_ms INTEGER NOT NULL,
  category TEXT NOT NULL,
  level TEXT NOT NULL CHECK (level IN ('info','warning','error')),
  meeting_id TEXT,
  message TEXT NOT NULL,
  detail TEXT
);
CREATE INDEX events_time ON events(at_ms);
CREATE INDEX events_meeting ON events(meeting_id);
-- How many lines of the meeting's journal are in the log already.
ALTER TABLE meetings ADD COLUMN journal_logged INTEGER NOT NULL DEFAULT 0;
";

/// Items are named by their number, such as "a12", also in a field that is open while the notes are written again.
/// So the number of a removed item is never given to another one.
const V5: &str = "
CREATE TABLE notes_new (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  meeting_id TEXT NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
  kind TEXT NOT NULL,
  body TEXT NOT NULL,
  edited INTEGER NOT NULL DEFAULT 0,
  supported INTEGER
);
INSERT INTO notes_new (id, meeting_id, kind, body, edited, supported)
  SELECT id, meeting_id, kind, body, edited, supported FROM notes;
DROP TABLE notes;
ALTER TABLE notes_new RENAME TO notes;
CREATE TABLE chapters_new (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  meeting_id TEXT NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
  start_ms INTEGER NOT NULL,
  end_ms INTEGER NOT NULL,
  title TEXT NOT NULL,
  edited INTEGER NOT NULL DEFAULT 0
);
INSERT INTO chapters_new (id, meeting_id, start_ms, end_ms, title, edited)
  SELECT id, meeting_id, start_ms, end_ms, title, edited FROM chapters;
DROP TABLE chapters;
ALTER TABLE chapters_new RENAME TO chapters;
CREATE TABLE action_items_new (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  meeting_id TEXT NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
  text TEXT NOT NULL,
  owner TEXT,
  due TEXT,
  status TEXT NOT NULL DEFAULT 'open',
  edited INTEGER NOT NULL DEFAULT 0,
  supported INTEGER,
  due_date TEXT
);
INSERT INTO action_items_new (id, meeting_id, text, owner, due, status, edited, supported, due_date)
  SELECT id, meeting_id, text, owner, due, status, edited, supported, due_date FROM action_items;
DROP TABLE action_items;
ALTER TABLE action_items_new RENAME TO action_items;
CREATE TABLE highlights_new (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  meeting_id TEXT NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
  start_ms INTEGER NOT NULL,
  end_ms INTEGER NOT NULL,
  text TEXT NOT NULL,
  edited INTEGER NOT NULL DEFAULT 0,
  supported INTEGER
);
INSERT INTO highlights_new (id, meeting_id, start_ms, end_ms, text, edited, supported)
  SELECT id, meeting_id, start_ms, end_ms, text, edited, supported FROM highlights;
DROP TABLE highlights;
ALTER TABLE highlights_new RENAME TO highlights;
CREATE INDEX notes_meeting ON notes(meeting_id);
CREATE INDEX action_items_meeting ON action_items(meeting_id);
CREATE TRIGGER notes_ai AFTER INSERT ON notes BEGIN
  INSERT INTO notes_fts(rowid, body) VALUES (new.id, new.body);
END;
CREATE TRIGGER notes_ad AFTER DELETE ON notes BEGIN
  INSERT INTO notes_fts(notes_fts, rowid, body) VALUES ('delete', old.id, old.body);
END;
CREATE TRIGGER notes_au AFTER UPDATE OF body ON notes BEGIN
  INSERT INTO notes_fts(notes_fts, rowid, body) VALUES ('delete', old.id, old.body);
  INSERT INTO notes_fts(rowid, body) VALUES (new.id, new.body);
END;
";

pub fn configure(conn: &Connection) -> Result<()> {
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.pragma_update(None, "secure_delete", "ON")?;
    // Temporary copies, such as the one VACUUM makes, must not leave the data directory.
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "FULL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    Ok(())
}

pub fn migrate(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let have: u32 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
    let have = have as usize;
    if have > MIGRATIONS.len() {
        return Err(Error::TooNew);
    }
    for sql in &MIGRATIONS[have..] {
        tx.execute_batch(sql)?;
    }
    tx.pragma_update(None, "user_version", MIGRATIONS.len() as u32)?;
    tx.commit()?;
    Ok(())
}

/// For a connection that only reads: wait for a writer, and see that the schema is this one.
pub fn check(conn: &Connection) -> Result<()> {
    conn.busy_timeout(Duration::from_secs(5))?;
    let have: u32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    match (have as usize).cmp(&MIGRATIONS.len()) {
        std::cmp::Ordering::Less => Err(Error::TooOld),
        std::cmp::Ordering::Equal => Ok(()),
        std::cmp::Ordering::Greater => Err(Error::TooNew),
    }
}
