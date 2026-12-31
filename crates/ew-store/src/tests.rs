use super::*;
use ew_types::{Event, Journal, Source, Track};
use std::os::unix::fs::{PermissionsExt, symlink};

const ID: &str = "11111111-1111-4111-8111-111111111111";
const OTHER: &str = "22222222-2222-4222-8222-222222222222";
const ALL: [Scope; 4] = [
    Scope::Video,
    Scope::Audio,
    Scope::AudioVideo,
    Scope::Everything,
];
/// Lower case, because the search index folds case.
const MARKER: &str = "zqxvmarker7f3a9c";

const ALL_JOBS: Can = Can {
    speech: true,
    notes: true,
};

struct Env {
    tmp: tempfile::TempDir,
}

impl Env {
    fn new() -> Self {
        Self {
            tmp: tempfile::tempdir().unwrap(),
        }
    }
    fn root(&self) -> PathBuf {
        self.tmp.path().join("data")
    }
    fn open(&self) -> (Lock, Store) {
        let lock = Lock::acquire(&self.root()).unwrap();
        let store = Store::open(&lock).unwrap();
        (lock, store)
    }
    fn dir(&self, id: &str) -> PathBuf {
        meeting_dir(&self.root(), id).unwrap()
    }
}

const FILES: [&str; 9] = [
    "parts/001/mic.flac",
    "parts/001/remote.flac",
    "parts/001/screen.mp4",
    "parts/002/mic.flac",
    "derived/screen-001.mp4",
    "derived/screen-002.part",
    "derived/screen-002.cut",
    "derived/poster.jpg",
    "derived/mix.ogg",
];

/// A finished meeting as the recorder leaves it, holding `secret` in the journal and every file.
fn record(env: &Env, id: &str, secret: &str) {
    let dir = env.dir(id);
    ew_types::paths::create_private_dir(&dir).unwrap();
    let mut j = Journal::open(&dir, Source::Cli).unwrap();
    j.write(Event::MeetingStarted {
        id: id.into(),
        title: Some(format!("{secret} title")),
        video: true,
    })
    .unwrap();
    j.write(Event::TrackStarted {
        track: Track::Mic,
        part: 1,
        file: "parts/001/mic.flac".into(),
        codec: "flac".into(),
        start_mono_ns: 5,
    })
    .unwrap();
    j.write(Event::MeetingStopped).unwrap();
    for file in FILES {
        let path = dir.join(file);
        ew_types::paths::create_private_dir(path.parent().unwrap()).unwrap();
        fs::write(path, format!("{secret} {file}")).unwrap();
    }
}

/// Fill every table that holds meeting content.
fn fill(store: &Store, id: &str, secret: &str) {
    let c = &store.conn;
    let text = |what: &str| format!("{secret} {what}");
    c.execute(
        "INSERT INTO speakers (meeting_id, label, name) VALUES (?1, 'A', ?2)",
        params![id, text("speaker")],
    )
    .unwrap();
    let mut first = 0;
    // Enough rows to spread over several pages.
    for i in 0..200 {
        c.execute(
            "INSERT INTO segments (meeting_id, track, start_ms, end_ms, text, text_roman)
             VALUES (?1, 'mic', ?2, ?2 + 1, ?3, ?4)",
            params![id, i, text(&"word ".repeat(30)), text("roman")],
        )
        .unwrap();
        if i == 0 {
            first = c.last_insert_rowid();
        }
    }
    c.execute(
        "INSERT INTO notes (meeting_id, kind, body) VALUES (?1, 'summary', ?2)",
        params![id, text("note")],
    )
    .unwrap();
    c.execute(
        "INSERT INTO chapters (meeting_id, start_ms, end_ms, title) VALUES (?1, 0, 1, ?2)",
        params![id, text("chapter")],
    )
    .unwrap();
    c.execute(
        "INSERT INTO action_items (meeting_id, text, owner) VALUES (?1, ?2, ?2)",
        params![id, text("action")],
    )
    .unwrap();
    c.execute(
        "INSERT INTO highlights (meeting_id, start_ms, end_ms, text) VALUES (?1, 0, 1, ?2)",
        params![id, text("highlight")],
    )
    .unwrap();
    c.execute(
        "INSERT INTO item_evidence (meeting_id, item_kind, item_id, segment_id, quote) VALUES (?1, 'note', 1, ?2, ?3)",
        params![id, first, text("quote")],
    )
    .unwrap();
    c.execute(
        "INSERT INTO settled_items (meeting_id, kind, words) VALUES (?1, 'action', ?2)",
        params![id, text("settled")],
    )
    .unwrap();
    // One answer about this meeting, and one across meetings that cites it.
    for meeting in [Some(id), None] {
        c.execute(
            "INSERT INTO qa (meeting_id, question, answer, created_ms) VALUES (?1, ?2, ?2, 0)",
            params![meeting, text("answer")],
        )
        .unwrap();
        c.execute(
            "INSERT INTO qa_citations (qa_id, meeting_id, segment_id) VALUES (?1, ?2, ?3)",
            params![c.last_insert_rowid(), id, first],
        )
        .unwrap();
    }
    c.execute(
        "INSERT INTO jobs (meeting_id, stage, state, checkpoint) VALUES (?1, 'asr', 'queued', ?2)",
        params![id, text("checkpoint")],
    )
    .unwrap();
}

fn two_meetings(env: &Env) -> (Lock, Store) {
    let (lock, mut store) = env.open();
    record(env, ID, MARKER);
    record(env, OTHER, "keepme");
    store.recover(&lock, None).unwrap();
    fill(&store, ID, MARKER);
    fill(&store, OTHER, "keepme");
    (lock, store)
}

/// Every file and link below a directory, without following links.
fn tree(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return out;
    };
    for e in entries.map(|e| e.unwrap()) {
        if e.file_type().unwrap().is_dir() {
            out.extend(tree(&e.path()));
        } else {
            out.push(e.path());
        }
    }
    out.sort();
    out
}

fn files_in(env: &Env, id: &str) -> Vec<String> {
    let dir = env.dir(id);
    tree(&dir)
        .iter()
        .map(|p| p.strip_prefix(&dir).unwrap().to_string_lossy().into_owned())
        .collect()
}

fn holds(root: &Path, needle: &str) -> Vec<PathBuf> {
    tree(root)
        .into_iter()
        .filter(|p| {
            p.to_string_lossy().contains(needle)
                || fs::read(p)
                    .unwrap()
                    .windows(needle.len())
                    .any(|w| w == needle.as_bytes())
        })
        .collect()
}

/// What must be left of the first meeting after a scope.
fn expected(scope: Scope) -> Vec<String> {
    let video = [
        "parts/001/screen.mp4",
        "derived/screen-001.mp4",
        "derived/screen-002.part",
        "derived/screen-002.cut",
        "derived/poster.jpg",
    ];
    let mut left: Vec<String> = FILES
        .iter()
        .chain([&"journal.jsonl"])
        .filter(|f| match scope {
            Scope::Video => !video.contains(f),
            Scope::Audio => video.contains(f) || **f == "journal.jsonl",
            Scope::AudioVideo => **f == "journal.jsonl",
            Scope::Everything => false,
        })
        .map(|f| (*f).to_owned())
        .collect();
    left.sort();
    left
}

fn count(store: &Store, sql: &str) -> i64 {
    store.conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

fn check_deleted(env: &Env, store: &Store, scope: Scope) {
    assert_eq!(files_in(env, ID), expected(scope), "{scope:?}");
    assert_eq!(files_in(env, OTHER).len(), FILES.len() + 1);
    let mine = |table: &str| {
        count(
            store,
            &format!("SELECT count(*) FROM {table} WHERE meeting_id = '{ID}'"),
        )
    };
    let segments = if scope == Scope::Everything { 0 } else { 200 };
    assert_eq!(mine("segments"), segments);
    assert_eq!(
        count(
            store,
            "SELECT count(*) FROM deletions WHERE completed_ms IS NULL"
        ),
        0
    );
    assert_eq!(
        count(
            store,
            &format!(
                "SELECT count(*) FROM jobs WHERE state != 'cancelled' AND meeting_id = '{ID}'"
            )
        ),
        i64::from(scope == Scope::Video),
        "jobs that need the sound are cancelled"
    );
    for table in ["meetings_fts", "segments_fts", "notes_fts"] {
        store
            .conn
            .execute_batch(&format!(
                "INSERT INTO {table}({table}, rank) VALUES ('integrity-check', 1)"
            ))
            .unwrap();
    }
    if scope == Scope::Everything {
        assert!(!env.dir(ID).exists());
        for table in [
            "parts",
            "artifacts",
            "speakers",
            "notes",
            "chapters",
            "action_items",
            "highlights",
            "item_evidence",
            "qa",
            "qa_citations",
            "jobs",
        ] {
            assert_eq!(mine(table), 0, "{table}");
        }
        assert_eq!(
            count(store, "SELECT count(*) FROM qa"),
            2,
            "the other meeting's answers stay"
        );
        assert_eq!(holds(&env.root(), MARKER), Vec::<PathBuf>::new());
        assert!(!holds(&env.root(), "keepme").is_empty());
    } else {
        assert_eq!(count(store, "SELECT count(*) FROM qa"), 4);
        let kinds: Vec<String> = store
            .show(ID)
            .unwrap()
            .files
            .into_iter()
            .map(|a| a.kind)
            .collect();
        assert!(!scope.video() || !kinds.contains(&"video".into()));
        assert!(!scope.audio() || !kinds.contains(&"audio".into()));
    }
}

#[test]
fn each_scope_removes_exactly_its_files() {
    for scope in ALL {
        let env = Env::new();
        let (lock, mut store) = two_meetings(&env);
        assert!(!holds(&env.root(), MARKER).is_empty());
        store.delete(&lock, ID, scope, None).unwrap();
        check_deleted(&env, &store, scope);
        // Recovery must not bring anything back.
        store.recover(&lock, None).unwrap();
        check_deleted(&env, &store, scope);
    }
}

#[test]
fn the_marker_is_gone_from_every_byte() {
    let env = Env::new();
    let (lock, mut store) = two_meetings(&env);
    let wal = env.root().join(format!("{DB_FILE}-wal"));
    assert!(
        holds(&env.root(), MARKER).contains(&wal),
        "the check must be able to see the WAL"
    );
    // Also after the content has reached the main file.
    store
        .conn
        .execute_batch("PRAGMA wal_checkpoint(FULL)")
        .unwrap();
    assert!(holds(&env.root(), MARKER).contains(&env.root().join(DB_FILE)));
    store.delete(&lock, ID, Scope::Everything, None).unwrap();
    assert_eq!(holds(&env.root(), MARKER), Vec::<PathBuf>::new());
    assert_eq!(fs::metadata(&wal).map_or(0, |m| m.len()), 0);
    drop(store);
    assert_eq!(holds(&env.root(), MARKER), Vec::<PathBuf>::new());
}

#[test]
fn a_crash_after_any_step_is_finished_by_recovery() {
    for scope in ALL {
        let mut crashes = 0;
        let mut seen = Vec::new();
        // Crash after the first step, then after the second, until none is left.
        loop {
            let env = Env::new();
            let (lock, mut store) = two_meetings(&env);
            let mut steps = 0;
            let result = store.delete_with(&lock, ID, scope, None, &mut |step| {
                steps += 1;
                if steps > crashes {
                    seen.push(step);
                    return Err(Error::Io(io::Error::other("crash")));
                }
                Ok(())
            });
            drop(store);
            drop(lock);
            let (lock, mut store) = env.open();
            let report = store.recover(&lock, None).unwrap();
            assert_eq!(report.errors, [], "{scope:?} {crashes}");
            check_deleted(&env, &store, scope);
            if result.is_ok() {
                break;
            }
            crashes += 1;
        }
        for step in [
            Step::Intent,
            Step::Unlinked,
            Step::FilesSynced,
            Step::Rows,
            Step::Optimized,
            Step::Vacuumed,
            Step::Truncated,
            Step::Verified,
            Step::Receipt,
        ] {
            assert!(
                seen.contains(&step),
                "{scope:?} never crashed after {step:?}"
            );
        }
    }
}

#[test]
fn deletion_is_not_reported_while_the_log_cannot_be_cleared() {
    let env = Env::new();
    let (lock, mut store) = two_meetings(&env);
    let reader = Connection::open(env.root().join(DB_FILE)).unwrap();
    reader
        .execute_batch("BEGIN; SELECT count(*) FROM segments;")
        .unwrap();
    store
        .conn
        .busy_timeout(std::time::Duration::from_millis(100))
        .unwrap();
    assert!(store.delete(&lock, ID, Scope::Everything, None).is_err());
    assert!(store.deletion_pending(ID).unwrap());
    assert!(matches!(
        store.sync_meeting(&lock, ID, State::Queued),
        Err(Error::DeletionPending)
    ));
    drop(reader);
    assert_eq!(store.recover(&lock, None).unwrap().deletions_finished, 1);
    check_deleted(&env, &store, Scope::Everything);
}

#[test]
fn refuses_while_recording() {
    let env = Env::new();
    let (lock, mut store) = two_meetings(&env);
    for scope in ALL {
        assert!(matches!(
            store.delete(&lock, ID, scope, Some(ID)),
            Err(Error::Recording)
        ));
        for state in [State::Recording, State::Finalizing] {
            store.set_state(&lock, ID, state).unwrap();
            assert!(matches!(
                store.delete(&lock, ID, scope, None),
                Err(Error::Recording)
            ));
        }
        store.set_state(&lock, ID, State::Queued).unwrap();
    }
    assert_eq!(files_in(&env, ID).len(), FILES.len() + 1);
    assert_eq!(count(&store, "SELECT count(*) FROM deletions"), 0);
}

#[test]
fn ids_cannot_leave_the_data_directory() {
    let env = Env::new();
    let (lock, mut store) = two_meetings(&env);
    fs::write(env.tmp.path().join("outside"), b"keep").unwrap();
    for id in [
        "..",
        "../..",
        ".",
        "",
        "/tmp",
        "11111111-1111-4111-8111-11111111111/",
        "../../../../../../../../../etc/passwd",
        "11111111-1111-4111-8111-1111111111AA",
    ] {
        assert!(matches!(
            store.delete(&lock, id, Scope::Everything, None),
            Err(Error::InvalidId)
        ));
        assert!(store.meeting_dir(id).is_err());
    }
    assert_eq!(files_in(&env, ID).len(), FILES.len() + 1);
    assert!(env.tmp.path().join("outside").exists());
}

/// A directory outside the data directory, full of names that deletion would match.
fn bait(env: &Env) -> (PathBuf, Vec<PathBuf>) {
    let out = env.tmp.path().join("outside");
    for file in FILES
        .iter()
        .chain([&"mic.flac", &"screen.mp4", &"001/mic.flac"])
    {
        let path = out.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"precious").unwrap();
    }
    let files = tree(&out);
    (out, files)
}

#[test]
fn a_linked_directory_is_refused_and_its_target_kept() {
    for link in ["", "parts", "derived", "parts/001"] {
        for scope in ALL {
            let env = Env::new();
            let (lock, mut store) = two_meetings(&env);
            let (out, before) = bait(&env);
            let at = if link.is_empty() {
                env.dir(ID)
            } else {
                env.dir(ID).join(link)
            };
            fs::remove_dir_all(&at).unwrap();
            symlink(&out, &at).unwrap();
            let result = store.delete(&lock, ID, scope, None);
            // Removing everything removes the link itself; anything less cannot honestly be done.
            if scope == Scope::Everything && !link.is_empty() {
                result.unwrap();
                assert!(!env.dir(ID).exists());
            } else {
                assert!(matches!(result, Err(Error::Unsafe(_))), "{link} {scope:?}");
            }
            assert_eq!(tree(&out), before, "{link} {scope:?}");
            store.recover(&lock, None).unwrap();
            assert_eq!(tree(&out), before, "{link} {scope:?} after recovery");
        }
    }
}

#[test]
fn a_linked_meetings_directory_is_refused() {
    let env = Env::new();
    let (lock, mut store) = two_meetings(&env);
    let moved = env.tmp.path().join("moved");
    fs::rename(env.root().join("meetings"), &moved).unwrap();
    symlink(&moved, env.root().join("meetings")).unwrap();
    let before = tree(&moved);
    assert!(store.delete(&lock, ID, Scope::Everything, None).is_err());
    assert_eq!(tree(&moved), before);
}

#[test]
fn links_to_files_are_removed_but_never_followed() {
    for scope in ALL {
        let env = Env::new();
        let (lock, mut store) = two_meetings(&env);
        let (out, before) = bait(&env);
        for (link, target) in [
            ("parts/001/mic.flac", "mic.flac"),
            ("derived/screen-001.mp4", "screen.mp4"),
            ("derived/mix.ogg", "001"),
            ("derived/other", ""),
        ] {
            let at = env.dir(ID).join(link);
            let _ = fs::remove_file(&at);
            symlink(out.join(target), at).unwrap();
        }
        store.delete(&lock, ID, scope, None).unwrap();
        assert_eq!(tree(&out), before, "{scope:?}");
        assert!(before.iter().all(|f| fs::read(f).unwrap() == b"precious"));
    }
}

#[test]
fn hindi_words_match_whole() {
    let env = Env::new();
    let (_lock, store) = two_meetings(&env);
    store
        .conn
        .execute(
            "INSERT INTO segments (meeting_id, track, start_ms, end_ms, text, text_roman)
             VALUES (?1, 'mic', 0, 1, 'मुझे हिंदी पसंद है, और क्षमा भी।', 'mujhe hindi pasand hai')",
            [ID],
        )
        .unwrap();
    for word in [
        "हिंदी",
        "मुझे",
        "पसंद",
        "क्षमा",
        "है",
        "hindi",
        "HINDI",
        "हिंदी पसंद",
    ] {
        let hits = store.search(word, 10).unwrap();
        assert_eq!(hits.len(), 1, "{word}");
        assert_eq!(hits[0].meeting_id, ID);
    }
    // Pieces of a word, as a tokenizer that splits at vowel signs would index them.
    for piece in ["ह", "हि", "हिं", "द", "पस", "क", "hind", "हिन्दी"]
    {
        assert_eq!(store.search(piece, 10).unwrap().len(), 0, "{piece}");
    }
    assert!(store.search("हिंदी", 10).unwrap()[0].text.contains("[हिंदी]"));
}

#[test]
fn search_takes_any_input_as_words() {
    let env = Env::new();
    let (_lock, store) = two_meetings(&env);
    for text in [
        "\"", "a OR", "NEAR(", "title:x", "*", "-", "(", "^a", "\0", "  ",
    ] {
        store.search(text, 10).unwrap();
    }
    let hits = store.search("keepme title", 10).unwrap();
    assert!(
        hits.iter()
            .any(|h| h.source == "title" && h.meeting_id == OTHER)
    );
}

#[test]
fn files_are_private() {
    let env = Env::new();
    let (_lock, store) = two_meetings(&env);
    let mode = |p: PathBuf| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(env.root()), 0o700);
    for name in [
        "earwitness.db",
        "earwitness.db-wal",
        "earwitness.db-shm",
        "lock",
    ] {
        assert_eq!(mode(store.root().join(name)), 0o600, "{name}");
    }
}

#[test]
fn a_newer_database_is_refused() {
    let env = Env::new();
    let (lock, store) = env.open();
    store.conn.pragma_update(None, "user_version", 99).unwrap();
    drop(store);
    assert!(matches!(Store::open(&lock), Err(Error::TooNew)));
}

#[test]
fn recovery_copes_with_a_journal_cut_at_any_byte_of_its_last_line() {
    // The last line is the only one, then the end of a longer journal.
    for events in [1, 2, 3] {
        let env = Env::new();
        let dir = env.dir(ID);
        ew_types::paths::create_private_dir(&dir.join("parts/001")).unwrap();
        fs::write(dir.join("parts/001/mic.flac"), b"sound").unwrap();
        let mut j = Journal::open(&dir, Source::Cli).unwrap();
        let all = [
            Event::MeetingStarted {
                id: ID.into(),
                title: Some("बैठक".into()),
                video: false,
            },
            Event::TrackStarted {
                track: Track::Mic,
                part: 1,
                file: "parts/001/mic.flac".into(),
                codec: "flac".into(),
                start_mono_ns: 7,
            },
            Event::MeetingStopped,
        ];
        for event in all.into_iter().take(events) {
            j.write(event).unwrap();
        }
        let whole = fs::read(dir.join(ew_types::journal::FILE)).unwrap();
        let body = &whole[..whole.len() - 1];
        let start = body.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        for cut in start..=whole.len() {
            let kept = &whole[..cut];
            fs::write(dir.join(ew_types::journal::FILE), kept).unwrap();
            let (lock, mut store) = env.open();
            store.conn.execute("DELETE FROM meetings", []).unwrap();
            let report = store.recover(&lock, None).unwrap();
            assert_eq!(report.errors, [], "cut {cut}");
            assert_eq!(report.recovered, [ID]);
            let found = store.show(ID).unwrap();
            // A line without its newline is still complete.
            let complete = cut + 1 >= whole.len();
            let stopped = events == 3 && complete;
            let state = if stopped { "queued" } else { "interrupted" };
            assert_eq!(found.meeting.state, state, "cut {cut}");
            assert_eq!(found.meeting.title.is_some(), events > 1 || complete);
            assert_eq!(found.files.len(), 1);
            assert_eq!(count(&store, "SELECT count(*) FROM parts"), 1);
            assert_eq!(
                fs::read(dir.join(ew_types::journal::FILE)).unwrap(),
                kept,
                "the journal must not change"
            );
            assert_eq!(store.recover(&lock, None).unwrap().recovered.len(), 0);
        }
    }
}

#[test]
fn recovery_leaves_the_live_recording_and_closes_the_others() {
    let env = Env::new();
    let (lock, mut store) = two_meetings(&env);
    for id in [ID, OTHER] {
        store.set_state(&lock, id, State::Recording).unwrap();
    }
    store
        .conn
        .execute("UPDATE jobs SET state = 'running'", [])
        .unwrap();
    let report = store.recover(&lock, Some(ID)).unwrap();
    assert_eq!(report.recovered, [OTHER]);
    assert_eq!(store.show(ID).unwrap().meeting.state, "recording");
    // Its journal says that it was stopped.
    assert_eq!(store.show(OTHER).unwrap().meeting.state, "queued");
    assert_eq!(
        count(&store, "SELECT count(*) FROM jobs WHERE state = 'queued'"),
        2
    );
    assert_eq!(store.with_screen_originals(Some(ID)).unwrap(), [OTHER]);

    fs::remove_dir_all(env.dir(ID)).unwrap();
    store.recover(&lock, None).unwrap();
    assert_eq!(store.show(ID).unwrap().meeting.state, "failed");
}

#[test]
fn a_meeting_held_by_a_recorder_is_neither_deleted_nor_recovered() {
    let env = Env::new();
    let (lock, mut store) = two_meetings(&env);
    store.set_state(&lock, ID, State::Recording).unwrap();
    let held = ew_types::paths::hold_meeting(&env.dir(ID)).unwrap();
    // No pointer says that it is being recorded.
    assert_eq!(store.recover(&lock, None).unwrap().recovered.len(), 0);
    assert_eq!(store.show(ID).unwrap().meeting.state, "recording");
    assert_eq!(store.with_screen_originals(None).unwrap(), [OTHER]);
    store.set_state(&lock, ID, State::Interrupted).unwrap();
    assert!(matches!(
        store.delete(&lock, ID, Scope::Everything, None),
        Err(Error::Recording)
    ));
    assert_eq!(files_in(&env, ID).len(), FILES.len() + 1);
    drop(held);
    store.delete(&lock, ID, Scope::Everything, None).unwrap();
}

#[test]
fn replacing_the_transcript_keeps_answers_tied_to_the_meeting() {
    let env = Env::new();
    let (lock, mut store) = two_meetings(&env);
    store
        .conn
        .execute("DELETE FROM segments WHERE meeting_id = ?1", [ID])
        .unwrap();
    assert_eq!(count(&store, "SELECT count(*) FROM qa_citations"), 4);
    assert_eq!(count(&store, "SELECT count(*) FROM item_evidence"), 2);
    store.delete(&lock, ID, Scope::Everything, None).unwrap();
    assert_eq!(count(&store, "SELECT count(*) FROM qa"), 2);
    assert_eq!(holds(&env.root(), MARKER), Vec::<PathBuf>::new());
}

#[test]
fn a_refused_deletion_is_not_queued() {
    for link in ["derived", "parts", "parts/001"] {
        let env = Env::new();
        let (lock, mut store) = two_meetings(&env);
        let at = env.dir(ID).join(link);
        fs::rename(&at, env.tmp.path().join("aside")).unwrap();
        symlink(env.tmp.path().join("aside"), &at).unwrap();
        assert!(store.delete(&lock, ID, Scope::Video, None).is_err());
        assert!(!store.deletion_pending(ID).unwrap(), "{link}");
    }
}

#[test]
fn a_deletion_that_fails_after_it_began_says_that_it_is_pending() {
    let env = Env::new();
    let (lock, mut store) = two_meetings(&env);
    let part = env.dir(ID).join("parts/001");
    fs::set_permissions(&part, fs::Permissions::from_mode(0o500)).unwrap();
    let error = store.delete(&lock, ID, Scope::Audio, None).unwrap_err();
    fs::set_permissions(&part, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(store.deletion_pending(ID).unwrap());
    assert!(error.to_string().contains("will be finished"), "{error}");
    assert_eq!(store.recover(&lock, None).unwrap().deletions_finished, 1);
}

mod jobs {
    use super::*;
    use crate::{Claim, Job, Text};
    use ew_types::job::{Chunk, Flag, Language, Stage, Who};
    use ew_types::paths;
    use std::time::Duration;

    fn chunk(track: Track, who: Who, start_ms: u64, end_ms: u64) -> Chunk {
        Chunk {
            track,
            part: 1,
            part_start_ms: 0,
            who,
            start_ms,
            end_ms,
        }
    }

    fn text(t: &str) -> Text {
        Text {
            text: t.into(),
            flags: vec![],
            avg_logprob: -0.1,
        }
    }

    /// One queued meeting with a plan of three chunks, taken by a runner.
    fn planned(env: &Env) -> (Lock, Store, Job) {
        let (lock, mut store) = env.open();
        record(env, ID, "x");
        store.recover(&lock, None).unwrap();
        assert_eq!(store.enqueue_new(&lock).unwrap(), 1);
        assert_eq!(store.enqueue_new(&lock).unwrap(), 0, "only once");
        let plan = store.next_job(&lock, None, ALL_JOBS).unwrap().unwrap();
        assert_eq!(
            (plan.stage, plan.language),
            (Stage::Plan, Language::Hinglish)
        );
        assert!(store.next_job(&lock, None, ALL_JOBS).unwrap().is_none());
        let chunks = [
            chunk(Track::Remote, Who::Remote(1), 0, 4000),
            chunk(Track::Mic, Who::Bleed, 100, 4100),
            chunk(Track::Mic, Who::You, 6000, 8000),
        ];
        assert_eq!(store.save_plan(&lock, &plan, &chunks).unwrap(), Claim::Ours);
        let job = store.next_job(&lock, None, ALL_JOBS).unwrap().unwrap();
        assert_eq!((job.stage, job.chunks.len()), (Stage::Text, 3));
        (lock, store, job)
    }

    fn state(store: &Store) -> String {
        store.show(ID).unwrap().meeting.state
    }

    #[test]
    fn a_transcript_is_built_once_and_found_in_both_scripts() {
        let env = Env::new();
        let (lock, mut store, job) = planned(&env);
        let words = "हम कल की मीटिंग में deployment करेंगे।";
        assert!(store.finish_job(&lock, &job).is_err(), "not all is done");
        assert!(store.save_text(&lock, &job, 1, &text("early")).is_err());
        for _ in 0..2 {
            // The second time stands for a repeat after a crash.
            store.save_text(&lock, &job, 0, &text(words)).unwrap();
        }
        // The runner dies here. Recovery puts the job back and it goes on with the next chunk.
        store.recover(&lock, None).unwrap();
        assert_eq!(state(&store), "queued");
        let job = store.next_job(&lock, None, ALL_JOBS).unwrap().unwrap();
        assert_eq!((job.done, state(&store).as_str()), (1, "processing"));
        store.save_text(&lock, &job, 1, &text(words)).unwrap();
        store.save_text(&lock, &job, 2, &text("ठीक है")).unwrap();
        assert_eq!(store.finish_job(&lock, &job).unwrap(), Claim::Ours);
        assert_eq!(state(&store), "ready");

        let all = store.transcript(ID).unwrap();
        let who: Vec<_> = all.iter().map(|s| s.speaker.as_deref()).collect();
        assert_eq!(who, [Some("Speaker 1"), None, Some("You")]);
        assert_eq!(all[1].flags, [Flag::Bleed]);
        assert_eq!(
            all[0].text_roman.as_deref(),
            Some("ham kal ki meeting mein deployment karenge.")
        );
        for query in [
            "मीटिंग",
            "meeting",
            "miting",
            "DEPLOYMENT",
            "karenge",
            "kal meeting",
        ] {
            assert_eq!(store.search(query, 10).unwrap().len(), 2, "{query}");
        }
        assert_eq!(store.search("theek", 10).unwrap()[0].text, "[ठीक] है");
        assert_eq!(store.search("kal cricket", 10).unwrap().len(), 0);

        // A finished transcript is replaced only on request, and never when the user has changed it.
        assert!(matches!(
            store.enqueue(&lock, ID, None, false),
            Err(Error::HasTranscript)
        ));
        store
            .conn
            .execute("UPDATE segments SET edited = 1 WHERE chunk = 2", [])
            .unwrap();
        assert!(matches!(
            store.enqueue(&lock, ID, None, true),
            Err(Error::Edited)
        ));
        store
            .conn
            .execute("UPDATE segments SET edited = 0", [])
            .unwrap();
        store
            .enqueue(&lock, ID, Some(Language::Hindi), true)
            .unwrap();
        assert_eq!(store.transcript(ID).unwrap().len(), 0);
        let job = store.next_job(&lock, None, ALL_JOBS).unwrap().unwrap();
        assert_eq!((job.stage, job.language), (Stage::Plan, Language::Hindi));
    }

    #[test]
    fn bleed_is_settled_by_the_words() {
        let env = Env::new();
        let (lock, mut store, job) = planned(&env);
        store
            .save_text(&lock, &job, 0, &text("we ship the new build on friday"))
            .unwrap();
        // It sounded like bleed, but it is the user talking at the same time.
        store
            .save_text(&lock, &job, 1, &text("sorry I cannot hear anything now"))
            .unwrap();
        store.save_text(&lock, &job, 2, &text("we ship")).unwrap();
        store.finish_job(&lock, &job).unwrap();
        let all = store.transcript(ID).unwrap();
        assert_eq!(all[1].flags, [Flag::PossibleBleed]);
        assert_eq!(all[1].speaker.as_deref(), Some("You"));
        assert_eq!(all[2].flags, [], "too few words to tell");
    }

    #[test]
    fn a_cancelled_or_deleted_job_stores_nothing() {
        for scope in [Scope::Audio, Scope::Everything] {
            let env = Env::new();
            let (lock, mut store, job) = planned(&env);
            store.save_text(&lock, &job, 0, &text("kept")).unwrap();
            store.delete(&lock, ID, scope, None).unwrap();
            assert_eq!(
                store.save_text(&lock, &job, 1, &text("late")).unwrap(),
                Claim::Lost
            );
            assert_eq!(store.finish_job(&lock, &job).unwrap(), Claim::Lost);
            store.release_job(&lock, &job).unwrap();
            assert!(store.fail_job(&lock, &job, "late").unwrap());
            assert!(store.next_job(&lock, None, ALL_JOBS).unwrap().is_none());
            assert_eq!(store.enqueue_new(&lock).unwrap(), 0);
            if scope == Scope::Audio {
                assert_eq!(state(&store), "ready");
                assert_eq!(store.transcript(ID).unwrap().len(), 1);
                assert!(matches!(
                    store.enqueue(&lock, ID, None, true),
                    Err(Error::NoSound)
                ));
            } else {
                assert_eq!(count(&store, "SELECT count(*) FROM segments"), 0);
                assert!(!env.dir(ID).exists());
            }
        }
    }

    #[test]
    fn a_failing_job_is_given_up_and_can_be_asked_for_again() {
        let env = Env::new();
        let (lock, mut store, mut job) = planned(&env);
        for attempt in 1..=3 {
            assert_eq!(store.fail_job(&lock, &job, "boom").unwrap(), attempt == 3);
            if attempt < 3 {
                job = store.next_job(&lock, None, ALL_JOBS).unwrap().unwrap();
            }
        }
        assert_eq!(state(&store), "failed");
        assert!(store.next_job(&lock, None, ALL_JOBS).unwrap().is_none());
        assert_eq!(
            store.progress(ID).unwrap().unwrap().error.as_deref(),
            Some("boom")
        );
        store.enqueue(&lock, ID, None, false).unwrap();
        assert_eq!(
            store
                .next_job(&lock, None, ALL_JOBS)
                .unwrap()
                .unwrap()
                .stage,
            Stage::Text
        );
        // Interruptions by a recording or heat never use up the attempts.
        for _ in 0..10 {
            store.release_job(&lock, &job).unwrap();
            job = store.next_job(&lock, None, ALL_JOBS).unwrap().unwrap();
        }
        assert!(!store.fail_job(&lock, &job, "boom").unwrap());
    }

    #[test]
    fn recovery_leaves_the_job_of_a_living_runner() {
        let env = Env::new();
        let (lock, mut store, _job) = planned(&env);
        let running = "SELECT count(*) FROM jobs WHERE state = 'running'";
        let runner = paths::try_lock(&env.root().join(paths::RUNNER_LOCK))
            .unwrap()
            .unwrap();
        store.recover(&lock, None).unwrap();
        assert_eq!(count(&store, running), 1);
        drop(runner);
        store.recover(&lock, None).unwrap();
        assert_eq!(count(&store, running), 0);
    }

    #[test]
    fn deletion_asks_a_worker_to_stop_and_waits_for_it() {
        let env = Env::new();
        let (lock, mut store, _job) = planned(&env);
        let root = env.root();
        let worker = paths::try_lock(&root.join(paths::WORKER_LOCK))
            .unwrap()
            .unwrap();
        let meeting = paths::hold_meeting(&env.dir(ID)).unwrap();
        let stopped = std::thread::spawn(move || {
            // What a runner does: end the worker once the lock says so.
            while paths::try_lock(&root.join(paths::STOP_LOCK))
                .unwrap()
                .is_some()
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(
                root.join("meetings")
                    .join(ID)
                    .join("parts/001/mic.flac")
                    .exists()
            );
            drop((worker, meeting));
        });
        store.delete(&lock, ID, Scope::Everything, None).unwrap();
        stopped.join().unwrap();
        assert!(!env.dir(ID).exists());
        assert!(
            paths::try_lock(&env.root().join(paths::STOP_LOCK))
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn an_older_database_is_brought_up_to_date() {
        let env = Env::new();
        paths::create_private_dir(&env.root()).unwrap();
        let old = Connection::open(env.root().join(DB_FILE)).unwrap();
        old.execute_batch(crate::schema::V1).unwrap();
        old.pragma_update(None, "user_version", 1).unwrap();
        old.execute_batch(&format!(
            "INSERT INTO meetings (id, state, created_ms) VALUES ('{ID}', 'ready', 1);
             INSERT INTO segments (meeting_id, track, start_ms, end_ms, text) VALUES ('{ID}', 'mic', 0, 1, 'older words')"
        ))
        .unwrap();
        drop(old);
        let (_lock, store) = env.open();
        assert_eq!(store.search("older", 10).unwrap().len(), 1);
    }
}

/// A common word in many titles must not push the transcript and note hits out of the results.
#[test]
fn every_source_of_a_search_has_its_own_limit() {
    let env = Env::new();
    let (_lock, store) = two_meetings(&env);
    store
        .conn
        .execute("UPDATE meetings SET title = 'keepme budget'", [])
        .unwrap();
    for i in 0..5 {
        store
            .conn
            .execute(
                "INSERT INTO meetings (id, title, state, created_ms) VALUES (?1, 'budget', 'ready', ?2)",
                params![format!("title-{i}"), i],
            )
            .unwrap();
    }
    store
        .conn
        .execute(
            "INSERT INTO segments (meeting_id, track, start_ms, end_ms, text) VALUES (?1, 'mic', 999, 1000, 'the budget')",
            [ID],
        )
        .unwrap();
    store
        .conn
        .execute(
            "INSERT INTO notes (meeting_id, kind, body) VALUES (?1, 'summary', 'a budget note')",
            [ID],
        )
        .unwrap();
    let hits = store.search("budget", 3).unwrap();
    let of = |source: &str| hits.iter().filter(|h| h.source == source).count();
    assert_eq!(
        (of("title"), of("transcript"), of("note")),
        (3, 1, 1),
        "{hits:?}"
    );
    // Newest first among equally good titles, so that the same search gives the same answer.
    let titles: Vec<_> = hits.iter().filter(|h| h.source == "title").collect();
    let again = store.search("budget", 3).unwrap();
    assert!(
        titles
            .iter()
            .zip(&again)
            .all(|(a, b)| a.meeting_id == b.meeting_id)
    );
}

#[test]
fn notes_are_found_in_either_script() {
    let env = Env::new();
    let (_lock, store) = two_meetings(&env);
    store
        .conn
        .execute(
            "INSERT INTO notes (meeting_id, kind, body) VALUES (?1, 'summary', 'दिवाली की मीटिंग follow-up')",
            [ID],
        )
        .unwrap();
    for query in [
        "दिवाली",
        "diwali",
        "divaali",
        "meeting",
        "diwali meeting",
        "follow-up",
    ] {
        let hits = store.search(query, 10).unwrap();
        assert_eq!(hits.len(), 1, "{query}: {hits:?}");
        assert_eq!(hits[0].source, "note", "{query}");
        assert!(hits[0].text.contains('['), "{query}: {hits:?}");
    }
    assert!(store.search("diwali absent", 10).unwrap().is_empty());
}

#[test]
fn punctuation_alone_does_not_empty_a_search() {
    let env = Env::new();
    let (_lock, store) = two_meetings(&env);
    let plain = store.search("keepme title", 10).unwrap().len();
    assert_ne!(plain, 0);
    for query in [
        "keepme - title",
        "keepme title ?",
        "… keepme title !!",
        "keepme \" title",
    ] {
        assert_eq!(store.search(query, 10).unwrap().len(), plain, "{query}");
    }
    for query in [
        "word - roman",
        "speaker",
        "word … ?!",
        "keepme - note",
        "keepme | roman 🙂",
    ] {
        let plain: String = query
            .chars()
            .filter(|c| c.is_alphanumeric() || *c == ' ')
            .collect();
        let want = store.search(&plain, 1000).unwrap().len();
        assert_eq!(store.search(query, 1000).unwrap().len(), want, "{query}");
    }
    assert!(!store.search("word - roman", 10).unwrap().is_empty());
    assert!(!store.search("keepme - note", 10).unwrap().is_empty());
    for query in ["-", "… ?!", "\""] {
        assert!(store.search(query, 10).unwrap().is_empty(), "{query}");
    }
}

/// Whatever removing rows leaves behind, in any table it empties, must fail the deletion.
#[test]
fn deletion_checks_every_table_it_empties() {
    let left = [
        (
            "item_evidence",
            "(meeting_id, item_kind, item_id) VALUES (?1, 'note', 1)",
        ),
        (
            "chapters",
            "(meeting_id, start_ms, end_ms, title) VALUES (?1, 0, 1, 't')",
        ),
        ("action_items", "(meeting_id, text) VALUES (?1, 't')"),
        (
            "highlights",
            "(meeting_id, start_ms, end_ms, text) VALUES (?1, 0, 1, 't')",
        ),
        ("speakers", "(meeting_id, label) VALUES (?1, 'Z')"),
        ("jobs", "(meeting_id, stage) VALUES (?1, 'plan')"),
        ("parts", "(meeting_id, part, track) VALUES (?1, 7, 'mic')"),
        (
            "artifacts",
            "(meeting_id, path, kind, bytes) VALUES (?1, 'x', 'other', 0)",
        ),
    ];
    let partial = [
        (
            Scope::Video,
            "parts",
            "(meeting_id, part, track) VALUES (?1, 7, 'screen')",
        ),
        (
            Scope::Audio,
            "parts",
            "(meeting_id, part, track) VALUES (?1, 7, 'remote')",
        ),
        (
            Scope::Video,
            "artifacts",
            "(meeting_id, path, kind, bytes) VALUES (?1, 'x', 'video', 0)",
        ),
        (
            Scope::Audio,
            "artifacts",
            "(meeting_id, path, kind, bytes) VALUES (?1, 'x', 'audio', 0)",
        ),
    ];
    let cases = left
        .iter()
        .map(|&(table, row)| (Scope::Everything, table, row))
        .chain(partial);
    for (scope, table, row) in cases {
        let env = Env::new();
        let (lock, mut store) = two_meetings(&env);
        let db = env.root().join(DB_FILE);
        let result = store.delete_with(&lock, ID, scope, None, &mut |step| {
            if step == Step::Rows {
                let other = rusqlite::Connection::open(&db).unwrap();
                other.execute_batch("PRAGMA foreign_keys = OFF").unwrap();
                other
                    .execute(&format!("INSERT INTO {table} {row}"), [ID])
                    .unwrap();
            }
            Ok(())
        });
        assert!(result.is_err(), "{scope:?} {table}");
    }
}

/// An error while looking for the recording must not read as "there is none", which forgets the failure.
#[test]
fn a_failed_look_does_not_forget_a_failed_playback_file() {
    let env = Env::new();
    let (lock, mut store) = two_meetings(&env);
    assert!(store.note_playback(&lock, ID).unwrap());
    symlink(env.tmp.path(), env.dir(ID).join("parts/009")).unwrap();
    assert!(store.note_playback(&lock, ID).is_err());
    assert_eq!(
        count(
            &store,
            &format!("SELECT playback_failed FROM meetings WHERE id = '{ID}'")
        ),
        1
    );
}
