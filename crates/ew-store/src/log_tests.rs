use crate::log::{self, Category, Filter, KEEP_EVENTS, Level, NewEvent};
use crate::{Lock, Scope, State, Store};
use ew_types::{Event, Journal, Source, Track, paths};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, SystemTime};

const ID: &str = "0f8b1c2d-1111-4222-8333-944455556666";

fn store() -> (tempfile::TempDir, Lock, Store) {
    let root = tempfile::tempdir().unwrap();
    let lock = Lock::acquire(root.path()).unwrap();
    let store = Store::open(&lock).unwrap();
    (root, lock, store)
}

/// A meeting with a recording, taken into the list.
fn meeting(lock: &Lock, store: &mut Store) -> Journal {
    let dir = store.meeting_dir(ID).unwrap();
    paths::create_private_dir(&dir.join("parts/001")).unwrap();
    fs::write(dir.join("parts/001/mic.flac"), b"sound").unwrap();
    let mut journal = Journal::open(&dir, Source::Audio).unwrap();
    journal
        .write(Event::MeetingStarted {
            id: ID.into(),
            title: Some("Secret plans".into()),
            video: false,
        })
        .unwrap();
    store.sync_meeting(lock, ID, State::Queued).unwrap();
    journal
}

fn all(store: &Store) -> Vec<String> {
    let filter = Filter {
        limit: KEEP_EVENTS,
        ..Filter::default()
    };
    store
        .events(&filter)
        .unwrap()
        .into_iter()
        .map(|e| e.message)
        .collect()
}

fn note<'a>(message: &'a str, detail: Option<&'a str>) -> NewEvent<'a> {
    NewEvent {
        category: Category::App,
        level: Level::Error,
        meeting: None,
        message,
        detail,
    }
}

#[test]
fn the_journal_is_taken_over_once_with_restarts_and_no_title() {
    let (_root, lock, mut store) = store();
    let mut journal = meeting(&lock, &mut store);
    assert_eq!(all(&store), ["Recording started"]);
    let process = || Event::ProcessStarted {
        pid: 1,
        version: "1".into(),
        boot_id: None,
    };
    journal.write(process()).unwrap();
    journal
        .write(Event::TrackFailed {
            track: Track::Mic,
            part: 1,
            message: "device gone, token=hunter2".into(),
        })
        .unwrap();
    journal.write(process()).unwrap();
    store.log_journal(&lock, ID).unwrap();
    store.log_journal(&lock, ID).unwrap();
    store.sync_meeting(&lock, ID, State::Queued).unwrap();
    assert_eq!(
        all(&store),
        [
            "The recorder had ended unexpectedly and was started again",
            "Recording your microphone failed",
            "Recording started",
        ]
    );
    let problems = store
        .events(&Filter {
            kind: "problems".into(),
            text: "device".into(),
            meeting: Some(ID.into()),
            limit: 10,
        })
        .unwrap();
    assert_eq!(problems.len(), 1);
    assert_eq!(
        problems[0].detail.as_deref(),
        Some("device gone, token=[hidden]")
    );
    assert_eq!(problems[0].title.as_deref(), Some("Secret plans"));
}

#[test]
fn a_search_takes_wildcards_as_they_are() {
    let (_root, lock, mut store) = store();
    store.log(&lock, &note("100 % done", None)).unwrap();
    store.log(&lock, &note("nothing", None)).unwrap();
    let find = |text: &str| {
        let filter = Filter {
            text: text.into(),
            limit: 10,
            ..Filter::default()
        };
        store.events(&filter).unwrap().len()
    };
    assert_eq!((find("%"), find("_"), find("NOTH")), (1, 0, 1));
}

#[test]
fn old_and_surplus_entries_go() {
    let (_root, lock, mut store) = store();
    store
        .conn
        .execute(
            "INSERT INTO events (at_ms, category, level, message) VALUES (1, 'app', 'info', 'ancient')",
            [],
        )
        .unwrap();
    let tx = store.conn.transaction().unwrap();
    for _ in 0..KEEP_EVENTS + 3 {
        log::add(&tx, &note("x", None)).unwrap();
    }
    tx.commit().unwrap();
    store.log(&lock, &note("newest", None)).unwrap();
    let kept = all(&store);
    assert_eq!(kept.len(), KEEP_EVENTS as usize);
    assert_eq!(kept[0], "newest");
    assert!(!kept.contains(&"ancient".to_owned()));
}

#[test]
fn a_deleted_meeting_leaves_only_the_fact() {
    let (_root, lock, mut store) = store();
    meeting(&lock, &mut store);
    store
        .log(
            &lock,
            &NewEvent {
                meeting: Some(ID),
                ..note("it broke", Some("why"))
            },
        )
        .unwrap();
    store.delete(&lock, ID, Scope::Everything, None).unwrap();
    assert_eq!(all(&store), ["Deleted the whole meeting"]);
}

#[test]
fn deleting_what_a_meeting_does_not_have_is_not_noted_as_done() {
    let (_root, lock, mut store) = store();
    meeting(&lock, &mut store);
    assert!(!store.delete(&lock, ID, Scope::Video, None).unwrap());
    assert_eq!(all(&store), ["Recording started"]);
    assert!(store.delete(&lock, ID, Scope::Audio, None).unwrap());
    assert!(all(&store).contains(&"Deleted the sound".to_owned()));
    assert!(!store.delete(&lock, ID, Scope::AudioVideo, None).unwrap());
}

/// A database of the released version keeps what it holds, also in the tables that are built anew.
#[test]
fn a_database_of_the_version_before_is_brought_up_to_date() {
    let root = tempfile::tempdir().unwrap();
    let conn = rusqlite::Connection::open(root.path().join(crate::DB_FILE)).unwrap();
    for sql in &crate::schema::MIGRATIONS[..3] {
        conn.execute_batch(sql).unwrap();
    }
    conn.execute_batch(&format!(
        "PRAGMA user_version = 3;
         INSERT INTO meetings (id, state, created_ms) VALUES ('{ID}', 'ready', 1);
         INSERT INTO notes (id, meeting_id, kind, body, supported) VALUES (7, '{ID}', 'point', 'budget', 1);
         INSERT INTO action_items (id, meeting_id, text, due_date) VALUES (9, '{ID}', 'send', '2026-01-01');"
    ))
    .unwrap();
    drop(conn);
    let lock = Lock::acquire(root.path()).unwrap();
    let store = Store::open(&lock).unwrap();
    let one = |sql: &str| {
        store
            .conn
            .query_row(sql, [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    let backup = root.path().join(crate::BACKUP_FILE);
    let mode = fs::metadata(&backup).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let old = rusqlite::Connection::open(&backup).unwrap();
    let version = |c: &rusqlite::Connection| {
        c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    assert_eq!(version(&old), 3);
    let kept: String = old
        .query_row("SELECT body FROM notes", [], |r| r.get(0))
        .unwrap();
    assert_eq!(kept, "budget");
    assert_eq!(one("SELECT id FROM notes WHERE supported"), 7);
    assert_eq!(
        one("SELECT id FROM action_items WHERE due_date = '2026-01-01'"),
        9
    );
    assert_eq!(
        one("SELECT rowid FROM notes_fts WHERE notes_fts MATCH 'budget'"),
        7
    );
    store
        .conn
        .execute_batch(
            "DELETE FROM notes; INSERT INTO notes_fts(notes_fts) VALUES ('integrity-check');",
        )
        .unwrap();
    assert!(all(&store).is_empty());
}

fn backup_in(root: &std::path::Path) -> std::path::PathBuf {
    let path = root.join(crate::BACKUP_FILE);
    fs::write(&path, b"old text").unwrap();
    path
}

#[test]
fn the_copy_from_before_an_upgrade_goes_with_any_deletion() {
    let (root, lock, mut store) = store();
    assert!(
        !root.path().join(crate::BACKUP_FILE).exists(),
        "nothing was upgraded"
    );
    meeting(&lock, &mut store);
    for scope in [Scope::Audio, Scope::Everything] {
        let copy = backup_in(root.path());
        store.delete(&lock, ID, scope, None).unwrap();
        assert!(!copy.exists(), "{scope:?}");
    }
    // Also a single note or task.
    meeting(&lock, &mut store);
    store
        .conn
        .execute(
            "INSERT INTO action_items (id, meeting_id, text) VALUES (1, ?1, 'x')",
            [ID],
        )
        .unwrap();
    let copy = backup_in(root.path());
    store
        .remove_item(&lock, crate::ItemRef::parse("a1").unwrap())
        .unwrap();
    assert!(!copy.exists());
}

#[test]
fn the_copy_from_before_an_upgrade_goes_after_two_weeks() {
    let (root, lock, store) = store();
    drop(store);
    for (days, stays) in [(13, true), (15, false)] {
        for read_only in [false, true] {
            let copy = backup_in(root.path());
            let made = SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60);
            fs::File::options()
                .write(true)
                .open(&copy)
                .unwrap()
                .set_modified(made)
                .unwrap();
            if read_only {
                Store::read(root.path()).unwrap().unwrap();
            } else {
                Store::open(&lock).unwrap();
            }
            assert_eq!(copy.exists(), stays, "{days} days");
        }
    }
}

#[test]
fn a_journal_is_pending_only_while_it_has_news() {
    let (_root, lock, mut store) = store();
    let mut journal = meeting(&lock, &mut store);
    assert!(!store.journal_pending(ID).unwrap());
    journal.write(Event::ShareEnded).unwrap();
    assert!(store.journal_pending(ID).unwrap());
    store.log_journal(&lock, ID).unwrap();
    assert!(!store.journal_pending(ID).unwrap());
}
