use super::*;
use ew_types::Track;
use ew_types::job::{Chunk, Stage, Who};
use ew_types::notes::{Cite, Item, ItemKind, Notes, Template};
use ew_types::{Event, Journal, Source};

const ID: &str = "11111111-1111-4111-8111-111111111111";
const OTHER: &str = "22222222-2222-4222-8222-222222222222";
const NOTES: Can = Can {
    speech: false,
    notes: true,
};
const SPEECH: Can = Can {
    speech: true,
    notes: false,
};
const SAID: [&str; 3] = [
    "I will send the budget by Friday",
    "मैं report कल तक भेज दूँगी",
    "We agreed on ninety rupees",
];

struct Env {
    _tmp: tempfile::TempDir,
    lock: Lock,
    store: Store,
}

/// A meeting as it is after its transcript was made.
fn transcribed(env: &mut Env, id: &str, title: Option<&str>) {
    let dir = env.store.meeting_dir(id).unwrap();
    ew_types::paths::create_private_dir(&dir.join("parts/001")).unwrap();
    fs::write(dir.join("parts/001/mic.flac"), b"sound").unwrap();
    let mut j = Journal::open(&dir, Source::Cli).unwrap();
    j.write(Event::MeetingStarted {
        id: id.into(),
        title: title.map(str::to_owned),
        video: false,
    })
    .unwrap();
    j.write(Event::MeetingStopped).unwrap();
    env.store
        .sync_meeting(&env.lock, id, State::Queued)
        .unwrap();
    env.store.enqueue_new(&env.lock).unwrap();
    text(env, id);
}

fn text(env: &mut Env, id: &str) {
    let plan = env
        .store
        .next_job(&env.lock, Some(id), SPEECH)
        .unwrap()
        .unwrap();
    let chunks: Vec<_> = (0..SAID.len() as u64)
        .map(|i| Chunk {
            track: Track::Mic,
            part: 1,
            part_start_ms: 0,
            who: Who::You,
            start_ms: i * 1000,
            end_ms: i * 1000 + 900,
        })
        .collect();
    env.store.save_plan(&env.lock, &plan, &chunks).unwrap();
    let job = env
        .store
        .next_job(&env.lock, Some(id), SPEECH)
        .unwrap()
        .unwrap();
    for (i, said) in SAID.iter().enumerate() {
        let t = Text {
            text: (*said).into(),
            flags: Vec::new(),
            avg_logprob: -0.1,
        };
        env.store.save_text(&env.lock, &job, i, &t).unwrap();
    }
    env.store.finish_job(&env.lock, &job).unwrap();
}

fn env() -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let lock = Lock::acquire(&tmp.path().join("data")).unwrap();
    let store = Store::open(&lock).unwrap();
    let mut env = Env {
        _tmp: tmp,
        lock,
        store,
    };
    transcribed(&mut env, ID, None);
    env
}

fn item(kind: ItemKind, text: &str, supported: bool, cites: &[(i64, &str)]) -> Item {
    Item {
        kind,
        text: text.into(),
        supported,
        cites: cites
            .iter()
            .map(|(segment, quote)| Cite {
                segment: *segment,
                quote: (*quote).into(),
            })
            .collect(),
        owner: Some("You".into()),
        due: None,
        due_date: None,
        done: false,
        start_ms: 0,
        end_ms: 900,
    }
}

fn some_notes(env: &Env, id: &str) -> Notes {
    let s: Vec<i64> = env
        .store
        .lines(id)
        .unwrap()
        .iter()
        .map(|l| l.segment)
        .collect();
    Notes {
        title: Some("Budget and price".into()),
        summary: "All is well".into(),
        follow_up: "Hi all".into(),
        keywords: vec!["budget".into(), "price".into()],
        items: vec![
            item(
                ItemKind::Action,
                "Send the budget",
                true,
                &[(s[0], "will send the budget")],
            ),
            item(
                ItemKind::Action,
                "Send the report",
                true,
                &[(s[1], "report कल तक")],
            ),
            item(
                ItemKind::Decision,
                "The price is ninety",
                true,
                &[(s[2], "agreed on ninety rupees")],
            ),
            // The worker says that these are supported, but they are not.
            item(
                ItemKind::Risk,
                "Wrong segment",
                true,
                &[(s[0], "agreed on ninety rupees")],
            ),
            item(ItemKind::Risk, "No evidence", true, &[]),
            item(
                ItemKind::Risk,
                "Doubted",
                false,
                &[(s[0], "will send the budget")],
            ),
            item(
                ItemKind::Highlight,
                "The price",
                true,
                &[(s[2], "ninety rupees")],
            ),
            item(ItemKind::Chapter, "Money", false, &[]),
        ],
    }
}

fn make(env: &mut Env, id: &str, notes: &Notes) -> Claim {
    let job = env
        .store
        .next_job(&env.lock, Some(id), NOTES)
        .unwrap()
        .unwrap();
    assert_eq!(job.stage, Stage::Notes);
    env.store.save_notes(&env.lock, &job, notes).unwrap()
}

fn again(env: &mut Env) {
    env.store.enqueue_notes(&env.lock, ID, None).unwrap();
    let notes = some_notes(env, ID);
    make(env, ID, &notes);
}

fn find<'a>(notes: &'a StoredNotes, text: &str) -> Option<&'a Stored> {
    notes.items.iter().find(|i| i.text == text)
}

fn title(env: &Env) -> Option<String> {
    env.store.show(ID).unwrap().meeting.title
}

#[test]
fn notes_follow_the_transcript_and_only_proven_items_are_supported() {
    let mut env = env();
    assert_eq!(env.store.show(ID).unwrap().meeting.state, "ready");
    assert!(
        env.store
            .next_job(&env.lock, None, SPEECH)
            .unwrap()
            .is_none()
    );
    let notes = some_notes(&env, ID);
    assert_eq!(make(&mut env, ID, &notes), Claim::Ours);
    let got = env.store.notes(ID).unwrap();
    let marks: Vec<_> = got
        .items
        .iter()
        .map(|i| (i.text.as_str(), i.supported))
        .collect();
    assert_eq!(
        marks,
        [
            ("The price is ninety", Some(true)),
            ("Wrong segment", Some(false)),
            ("No evidence", Some(false)),
            ("Doubted", Some(false)),
            ("Send the budget", Some(true)),
            ("Send the report", Some(true)),
            ("The price", Some(true)),
            ("Money", None),
        ]
    );
    let report = find(&got, "Send the report").unwrap();
    assert_eq!(
        (
            report.quotes[0].start_ms,
            report.quotes[0].speaker.as_deref()
        ),
        (1000, Some("You"))
    );
    assert_eq!(got.summary.unwrap().text, "All is well");
    assert_eq!(title(&env).as_deref(), Some("Budget and price"));
    assert_eq!(env.store.show(ID).unwrap().meeting.state, "ready");
    // A search says so too.
    let source = |env: &Env, q: &str| env.store.search(q, 9).unwrap()[0].source.clone();
    assert_eq!(source(&env, "doubted"), "unsupported note");
    assert_eq!(source(&env, "well"), "note");
    // If the words of a segment are changed, what they proved is proven no more.
    env.store
        .conn
        .execute(
            "UPDATE segments SET text = 'nothing' WHERE start_ms = 0",
            [],
        )
        .unwrap();
    let got = env.store.notes(ID).unwrap();
    assert_eq!(
        find(&got, "Send the budget").unwrap().supported,
        Some(false)
    );
}

#[test]
fn what_the_user_did_survives_new_notes() {
    let mut env = env();
    let notes = some_notes(&env, ID);
    make(&mut env, ID, &notes);
    let got = env.store.notes(ID).unwrap();
    let at = |text: &str| find(&got, text).unwrap().item;
    let edit = |text: Option<&str>, done| Edit {
        text: text.map(str::to_owned),
        done,
        ..Edit::default()
    };
    let (budget, report, price) = (
        at("Send the budget"),
        at("Send the report"),
        at("The price is ninety"),
    );
    let summary = got.summary.as_ref().unwrap().item;
    let store = &mut env.store;
    store
        .edit_item(&env.lock, budget, &edit(None, Some(true)))
        .unwrap();
    store
        .edit_item(
            &env.lock,
            price,
            &edit(Some("Ninety rupees for each"), None),
        )
        .unwrap();
    store
        .edit_item(&env.lock, summary, &edit(Some("Mine"), None))
        .unwrap();
    store.remove_item(&env.lock, report).unwrap();
    store.set_title(&env.lock, ID, "My title").unwrap();
    assert!(matches!(
        store.remove_item(&env.lock, report),
        Err(Error::NoItem)
    ));

    again(&mut env);
    let got = env.store.notes(ID).unwrap();
    let kept = find(&got, "Send the budget").unwrap();
    assert!(kept.done && kept.edited && kept.item == budget);
    assert_eq!(
        got.items
            .iter()
            .filter(|i| i.text == "Send the budget")
            .count(),
        1
    );
    assert!(find(&got, "Ninety rupees for each").is_some());
    assert!(
        find(&got, "The price is ninety").is_none(),
        "not next to the changed one"
    );
    assert!(
        find(&got, "Send the report").is_none(),
        "removed is removed"
    );
    assert_eq!(got.summary.unwrap().text, "Mine");
    assert_eq!(title(&env).as_deref(), Some("My title"));
}

#[test]
fn only_an_automatic_title_is_replaced() {
    let mut env = env();
    let mut notes = some_notes(&env, ID);
    make(&mut env, ID, &notes);
    notes.title = Some("Better".into());
    env.store
        .enqueue_notes(&env.lock, ID, Some(Template::Sales))
        .unwrap();
    assert_eq!(env.store.notes_input(ID).unwrap().template, Template::Sales);
    make(&mut env, ID, &notes);
    assert_eq!(title(&env).as_deref(), Some("Better"));
    // Given when the recording started.
    transcribed(&mut env, OTHER, Some("Standup"));
    let notes = some_notes(&env, OTHER);
    make(&mut env, OTHER, &notes);
    let title = env.store.show(OTHER).unwrap().meeting.title;
    assert_eq!(title.as_deref(), Some("Standup"));
}

#[test]
fn a_new_transcript_takes_the_proof_away_until_the_notes_are_made_again() {
    let mut env = env();
    let notes = some_notes(&env, ID);
    make(&mut env, ID, &notes);
    env.store.enqueue(&env.lock, ID, None, true).unwrap();
    assert!(matches!(
        env.store.enqueue_notes(&env.lock, ID, None),
        Err(Error::NoTranscript)
    ));
    let supported = |env: &Env| {
        let notes = env.store.notes(ID).unwrap();
        notes
            .items
            .iter()
            .filter(|i| i.supported == Some(true))
            .count()
    };
    assert_eq!(supported(&env), 0);
    text(&mut env, ID);
    assert_eq!(supported(&env), 0);
    let notes = some_notes(&env, ID);
    make(&mut env, ID, &notes);
    assert_eq!(supported(&env), 4);
}

#[test]
fn a_job_that_waits_is_not_used_up_and_a_lost_one_stores_nothing() {
    let mut env = env();
    for _ in 0..5 {
        let job = env.store.next_job(&env.lock, None, NOTES).unwrap().unwrap();
        env.store
            .postpone_job(&env.lock, &job, "server down")
            .unwrap();
    }
    let p = env.store.notes_progress(ID).unwrap().unwrap();
    assert_eq!(
        (p.state.as_str(), p.error.as_deref()),
        ("queued", Some("server down"))
    );
    assert_eq!(env.store.progress(ID).unwrap().unwrap().stage, "text");
    assert_eq!(env.store.waiting(NOTES).unwrap(), 1);
    assert_eq!(env.store.waiting(SPEECH).unwrap(), 0);
    // Failures are counted, and do not touch the transcript.
    for n in 1..=3 {
        let job = env.store.next_job(&env.lock, None, NOTES).unwrap().unwrap();
        assert_eq!(env.store.fail_job(&env.lock, &job, "bad").unwrap(), n == 3);
    }
    assert_eq!(env.store.show(ID).unwrap().meeting.state, "ready");
    env.store.enqueue_notes(&env.lock, ID, None).unwrap();
    // Sound is not needed for notes.
    env.store
        .delete(&env.lock, ID, Scope::AudioVideo, None)
        .unwrap();
    let notes = some_notes(&env, ID);
    let job = env.store.next_job(&env.lock, None, NOTES).unwrap().unwrap();
    env.store
        .delete(&env.lock, ID, Scope::Everything, None)
        .unwrap();
    assert_eq!(
        env.store.save_notes(&env.lock, &job, &notes).unwrap(),
        Claim::Lost
    );
}

#[test]
fn answers_need_their_sources_and_go_with_them() {
    let mut env = env();
    transcribed(&mut env, OTHER, None);
    let find = |env: &Env, words: &[&str], only| {
        let words: Vec<String> = words.iter().map(|w| (*w).to_owned()).collect();
        env.store.passages(&words, only, 10).unwrap()
    };
    // Any word is enough, in any spelling, and the neighbours come along.
    assert_eq!(find(&env, &["zebra", "bhej"], None).len(), 2);
    let got = find(&env, &["rupees"], Some(ID));
    assert_eq!(
        (got.len(), got[0].lines.len(), got[0].meeting_id.as_str()),
        (1, 3, ID)
    );
    assert!(find(&env, &["zebra"], None).is_empty());
    assert!(find(&env, &["\"", "*", "(", "NOT"], None).is_empty());

    let cite = |quote: &str| Cite {
        segment: got[0].lines[2].segment,
        quote: quote.into(),
    };
    let read = [ID.to_owned(), OTHER.to_owned()];
    let good = [cite("agreed on ninety rupees")];
    let save = |env: &mut Env, cites: &[Cite], read: &[String]| {
        env.store
            .save_answer(&env.lock, None, "Price?", "Ninety", cites, read)
    };
    for (cites, read) in [
        (&[][..], &read[..]),
        (&[cite("agreed on eighty rupees")], &read),
        (&good, &read[1..]),
    ] {
        assert!(matches!(
            save(&mut env, cites, read),
            Err(Error::SourceGone)
        ));
    }
    assert!(
        env.store.answers().unwrap().is_empty(),
        "nothing was kept half"
    );
    let saved = save(&mut env, &good, &read).unwrap();
    assert_eq!(
        (saved.citations.len(), saved.citations[0].start_ms),
        (1, Some(2000))
    );
    assert_eq!(env.store.answers().unwrap(), [saved]);
    // The other meeting was only read, but its words may be in the answer.
    env.store
        .delete(&env.lock, OTHER, Scope::Everything, None)
        .unwrap();
    assert!(env.store.answers().unwrap().is_empty());
    assert!(matches!(
        save(&mut env, &good, &read),
        Err(Error::SourceGone)
    ));
}

/// An item that is being edited while the notes are written again must not become another item.
#[test]
fn the_names_of_removed_items_are_not_used_again() {
    let env = env();
    let conn = &env.store.conn;
    for table in ["notes", "action_items", "highlights", "chapters"] {
        let add = match table {
            "notes" => "INSERT INTO notes (meeting_id, kind, body) VALUES (?1, 'point', 'x')",
            "action_items" => "INSERT INTO action_items (meeting_id, text) VALUES (?1, 'x')",
            "highlights" => {
                "INSERT INTO highlights (meeting_id, start_ms, end_ms, text) VALUES (?1, 0, 1, 'x')"
            }
            _ => {
                "INSERT INTO chapters (meeting_id, start_ms, end_ms, title) VALUES (?1, 0, 1, 'x')"
            }
        };
        conn.execute(add, [ID]).unwrap();
        let first = conn.last_insert_rowid();
        conn.execute(&format!("DELETE FROM {table} WHERE id = ?1"), [first])
            .unwrap();
        conn.execute(add, [ID]).unwrap();
        assert!(conn.last_insert_rowid() > first, "{table}");
    }
}
