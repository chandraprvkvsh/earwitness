//! What the app reads and changes: a meeting built the way the recorder and the job runner build it.

use ew_core::markdown::{self, Include};
use ew_core::{Can, Claim, Edit, Error, Library, Lock, Scope, Store, Text, media, read};
use ew_types::job::{Chunk, Language, Stage, Who};
use ew_types::notes::{Cite, Item, ItemKind, Notes};
use ew_types::{Event, Journal, Source, Track};
use std::fs;
use std::path::Path;

fn recorded(root: &Path) -> String {
    let (id, dir) = ew_core::prepare(root, None, true).unwrap();
    Library::open(root).unwrap().register(&id).unwrap();
    let mut journal = Journal::open(&dir, Source::Audio).unwrap();
    journal
        .write(Event::ProcessStarted {
            pid: 1,
            version: "0".into(),
            boot_id: Some("b".into()),
        })
        .unwrap();
    for (track, start) in [(Track::Mic, 0), (Track::Remote, 250), (Track::Screen, 900)] {
        let file = dir.join("parts/001").join(track.file_name());
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, b"0123456789").unwrap();
        journal
            .write(Event::TrackStarted {
                track,
                part: 1,
                file: track.file_name().into(),
                codec: "flac".into(),
                start_mono_ns: start * 1_000_000,
            })
            .unwrap();
    }
    journal
        .write(Event::TrackStopped {
            track: Track::Mic,
            part: 1,
            duration_ms: 7000,
            bytes: 10,
        })
        .unwrap();
    let mut library = Library::open(root).unwrap();
    library
        .finalise(&id, &mut |dir| {
            fs::create_dir(dir.join("derived")).unwrap();
            fs::rename(
                dir.join("parts/001/screen.mp4"),
                dir.join("derived/screen-001.mp4"),
            )
            .unwrap();
            Ok(())
        })
        .unwrap()
        .unwrap();
    id
}

fn transcribed(root: &Path, id: &str) {
    let lock = Lock::acquire(root).unwrap();
    let mut store = Store::open(&lock).unwrap();
    store.enqueue_new(&lock).unwrap();
    let all = Can {
        speech: true,
        notes: true,
    };
    let job = store.next_job(&lock, Some(id), all).unwrap().unwrap();
    let chunk = |who, start_ms| Chunk {
        track: if who == Who::You {
            Track::Mic
        } else {
            Track::Remote
        },
        part: 1,
        part_start_ms: 0,
        who,
        start_ms,
        end_ms: start_ms + 900,
    };
    let chunks = [chunk(Who::Remote(1), 0), chunk(Who::You, 1000)];
    store.save_plan(&lock, &job, &chunks).unwrap();
    let job = store.next_job(&lock, Some(id), all).unwrap().unwrap();
    for (i, text) in ["कल budget भेज दो", "Yes *today*"].iter().enumerate() {
        let text = Text {
            text: (*text).into(),
            flags: Vec::new(),
            avg_logprob: -0.1,
        };
        store.save_text(&lock, &job, i, &text).unwrap();
    }
    store.finish_job(&lock, &job).unwrap();
    let job = store.next_job(&lock, Some(id), all).unwrap().unwrap();
    assert_eq!(job.stage, Stage::Notes);
    let item = |kind, text: &str, quote: &str| Item {
        kind,
        text: text.into(),
        supported: true,
        cites: vec![Cite {
            segment: 1,
            quote: quote.into(),
        }],
        owner: Some("You".into()),
        due: Some("tomorrow".into()),
        due_date: Some("2026-01-02".into()),
        done: false,
        start_ms: 0,
        end_ms: 0,
    };
    let notes = Notes {
        title: Some("Budget".into()),
        summary: "About <b>money</b>".into(),
        items: vec![
            item(ItemKind::Action, "Send the budget", "budget भेज दो"),
            item(ItemKind::Risk, "Invented", "never said"),
        ],
        ..Notes::default()
    };
    assert_eq!(store.save_notes(&lock, &job, &notes).unwrap(), Claim::Ours);
}

#[test]
fn a_view_needs_no_lock_and_shows_what_is_there() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    assert!(read(root).unwrap().is_none());
    let id = recorded(root);
    transcribed(root, &id);
    // Another process is busy with a long change.
    let busy = Library::open(root).unwrap();
    let store = read(root).unwrap().unwrap();
    let all = store.overviews().unwrap();
    assert_eq!(all.len(), 1);
    let o = &all[0];
    assert_eq!(o.speakers, ["Speaker 1", "You"]);
    assert_eq!((o.actions_open, o.actions_done, o.segments), (1, 0, 2));
    assert_eq!((o.audio_bytes, o.video_bytes), (20, 10));
    assert!(o.title_auto && !o.deleting && o.summary.is_some());
    assert_eq!(o.notes.as_ref().unwrap().state, "done");
    assert_eq!(store.usage().unwrap().audio, 20);
    let hit = store.search("budget", 10).unwrap();
    assert!(hit.iter().any(|h| h.start_ms == Some(0)), "{hit:?}");
    drop(busy);

    let pieces = media::pieces(&store, &id).unwrap();
    let short: Vec<_> = pieces
        .iter()
        .map(|p| (p.track, p.start_ms, p.duration_ms))
        .collect();
    assert_eq!(
        short,
        [
            (Track::Mic, 0, Some(7000)),
            (Track::Remote, 250, None),
            (Track::Screen, 900, None)
        ]
    );
    let (meeting, path, kind) = media::file(&store, pieces[2].artifact).unwrap().unwrap();
    assert!(meeting == id && path.ends_with("derived/screen-001.mp4") && kind == "video/mp4");
    assert!(media::file(&store, 999).unwrap().is_none());
    drop(store);

    // With readers gone, a deletion can finish.
    Library::open(root)
        .unwrap()
        .delete(&id, Scope::Everything, None)
        .unwrap();
    assert!(read(root).unwrap().unwrap().overviews().unwrap().is_empty());
}

#[test]
fn corrections_are_kept_and_checked_against_the_notes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let id = recorded(root);
    let mut library = Library::open(root).unwrap();
    library.set_language(&id, Language::English).unwrap();
    assert_eq!(library.store().overview(&id).unwrap().language, "english");
    drop(library);
    transcribed(root, &id);
    let mut library = Library::open(root).unwrap();
    assert!(matches!(
        library.set_language(&id, Language::Hindi),
        Err(Error::HasTranscript)
    ));
    let first = library.store().transcript(&id).unwrap().remove(0);
    let speaker = first.speaker_id.unwrap();
    library.name_speaker(&id, speaker, " Asha ").unwrap();
    assert!(library.name_speaker("other", speaker, "x").is_err());
    let supported = |l: &Library| {
        let notes = l.store().notes(&id).unwrap();
        let action = notes.items.iter().find(|i| i.kind == ItemKind::Action);
        action.unwrap().supported
    };
    assert_eq!(supported(&library), Some(true));
    library.set_text(first.id, "परसों पैसे भेजो").unwrap();
    let now = library.store().transcript(&id).unwrap().remove(0);
    assert!(now.edited && now.speaker.as_deref() == Some("Asha"));
    assert!(now.text_roman.is_some());
    // The search index follows, in both scripts.
    assert_eq!(library.store().search("paise", 9).unwrap().len(), 1);
    assert!(library.store().search("कल", 9).unwrap().is_empty());
    assert_eq!(supported(&library), Some(false));
    assert!(matches!(
        library.enqueue(&id, None, true),
        Err(Error::Edited)
    ));
    library.name_speaker(&id, speaker, "").unwrap();
    let back = library.store().transcript(&id).unwrap().remove(0);
    assert_eq!(back.speaker.as_deref(), Some("Speaker 1"));
    assert!(matches!(library.set_text(999, "x"), Err(Error::NoItem)));
}

#[test]
fn markdown_has_the_notes_and_nothing_active() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let id = recorded(root);
    transcribed(root, &id);
    let mut library = Library::open(root).unwrap();
    let action = library.store().actions().unwrap().remove(0).item.item;
    let done = Edit {
        done: Some(true),
        ..Edit::default()
    };
    library.edit_item(action, &done).unwrap();
    let make = |transcript, roman| {
        markdown::export(library.store(), &id, Include { transcript, roman }).unwrap()
    };
    let short = make(false, false);
    assert!(short.starts_with("# Budget\n\n"), "{short}");
    assert!(short.contains("About \\<b\\>money\\</b\\>"), "{short}");
    assert!(
        short.contains("- [x] Send the budget (You), due 2026-01-02 [0:00:00]"),
        "{short}"
    );
    assert!(
        short.contains("- Invented *(not supported by the transcript)*"),
        "{short}"
    );
    assert!(!short.contains("## Transcript"));
    let long = make(true, false);
    assert!(
        long.contains("**Speaker 1** 0:00:00\n\nकल budget भेज दो"),
        "{long}"
    );
    assert!(long.contains("Yes \\*today\\*"), "{long}");
    assert!(!make(true, true).contains("कल"));
}
