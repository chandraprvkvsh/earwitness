//! Made-up meetings for tests and pictures. Nobody in them exists.

use ew_core::{Can, Library, Lock, Store, Text};
use ew_types::job::{Chunk, Flag, Who};
use ew_types::notes::{Cite, Item, ItemKind, Notes};
use ew_types::{Track, clock};
use std::fs::{self, File};
use std::path::Path;

/// 2026-03-12, a Thursday, 10:30 UTC.
#[cfg(test)]
pub const FIXED_MS: u64 = 1_773_311_400_000;

const MINUTE: u64 = 60_000;
const DAY: u64 = 24 * 60 * MINUTE;

pub fn id(n: u32) -> String {
    format!("00000000-0000-4000-8000-{n:012}")
}

struct Meeting {
    n: u32,
    /// Before now.
    ago_ms: u64,
    minutes: u64,
    video_mb: u64,
    audio_mb: u64,
    /// Speaker and text. Speaker 0 is the user.
    lines: &'static [(u32, &'static str)],
    names: &'static [&'static str],
    end: End,
}

enum End {
    CutOff,
    Queued,
    /// So many of the lines are done.
    Working(usize),
    Failed,
    /// The text is there; the notes wait.
    NoNotes,
    /// From the number of the first segment and what gives the date some days after now.
    Ready(fn(i64, &dyn Fn(i64) -> String) -> Notes),
}

const PRICING: &[(u32, &str)] = &[
    (
        0,
        "Thanks for joining. The main thing today is the pricing for the beta, and then the launch date.",
    ),
    (
        1,
        "Haan, मैंने तीन plans का draft बनाया है: free, team और business.",
    ),
    (
        2,
        "I looked at the draft. My worry is that the free plan gives away too much.",
    ),
    (
        1,
        "Free plan में सिर्फ पाँच recordings per month रखते हैं. उससे ज़्यादा नहीं.",
    ),
    (
        0,
        "Okay, five recordings a month on the free plan. Let us go with that.",
    ),
    (2, "Agreed. And the team plan at twelve dollars per seat?"),
    (
        1,
        "Twelve ठीक है, but yearly billing पर दो महीने free देने चाहिए.",
    ),
    (0, "I like that. Two months free on yearly billing."),
    (2, "I can update the pricing page by Friday."),
    (
        1,
        "और मैं पाँच beta customers से बात करके feedback लाऊँगी, next Wednesday तक.",
    ),
    (0, "Good. I will write the launch email, draft by Monday."),
    (
        2,
        "One risk: the payment provider has not approved our account yet.",
    ),
    (
        1,
        "हाँ, अगर approval इस हफ़्ते नहीं आया तो launch date आगे जाएगी.",
    ),
    (0, "Do we know when they will answer?"),
    (
        2,
        "They said three to five working days, but nobody has confirmed it.",
    ),
    (
        0,
        "Then let us keep the launch on the twenty sixth and look at it again on Tuesday.",
    ),
    (
        1,
        "Sounds good. एक और बात: business plan की price अभी final नहीं है.",
    ),
    (
        2,
        "Let us ask the first customers what they pay today for something similar.",
    ),
    (0, "Yes. Leave the business plan as contact us for now."),
    (1, "Perfect, thank you both."),
];

const STANDUP: &[(u32, &str)] = &[
    (
        1,
        "Yesterday I finished the import screen. Today I start with the tests for it.",
    ),
    (
        2,
        "I am still on the search index. It is slower than we want with long meetings.",
    ),
    (0, "How slow is it?"),
    (
        2,
        "About two seconds for a year of meetings. I want to get it under half a second.",
    ),
    (1, "I can review your change this afternoon."),
    (
        0,
        "Great. I will prepare the demo for the customer call tomorrow.",
    ),
];

const INTERVIEW: &[(u32, &str)] = &[
    (
        0,
        "Tell me about a system you ran in production that went wrong.",
    ),
    (
        1,
        "We had a queue that filled up over a weekend because one consumer was stuck.",
    ),
    (0, "What did you change afterwards?"),
    (
        1,
        "An alert on the age of the oldest message, not on the length of the queue.",
    ),
    (0, "Any questions for me?"),
    (1, "How do you decide what to build next?"),
];

/// `YYYY-MM-DD`, some days after a time. (Howard Hinnant's algorithm for the Gregorian calendar.)
fn date(ms: u64, days: i64) -> String {
    let z = (ms / DAY) as i64 + days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, (mp + 2) % 12 + 1);
    format!("{:04}-{m:02}-{d:02}", yoe + era * 400 + i64::from(m <= 2))
}

fn at(i: usize, of: usize, minutes: u64) -> (u64, u64) {
    let slot = minutes * MINUTE / of as u64;
    // Turns of different lengths, with pauses.
    let start = slot * i as u64 + slot * (i as u64 * 7 % 5) / 40;
    (start, start + slot * (55 + (i as u64 * 13) % 35) / 100)
}

fn item(kind: ItemKind, text: &str, cites: &[(i64, &str)]) -> Item {
    Item {
        kind,
        text: text.into(),
        supported: !cites.is_empty() && kind != ItemKind::Chapter,
        cites: cites
            .iter()
            .map(|(segment, quote)| Cite {
                segment: *segment,
                quote: (*quote).into(),
            })
            .collect(),
        owner: None,
        due: None,
        due_date: None,
        done: false,
        start_ms: 0,
        end_ms: 0,
    }
}

fn action(text: &str, owner: &str, due: &str, date: Option<String>, cite: (i64, &str)) -> Item {
    Item {
        owner: Some(owner.into()),
        due: Some(due.into()).filter(|d: &String| !d.is_empty()),
        due_date: date,
        ..item(ItemKind::Action, text, &[cite])
    }
}

fn span(kind: ItemKind, text: &str, minutes: (u64, u64), cites: &[(i64, &str)]) -> Item {
    Item {
        start_ms: minutes.0 * MINUTE,
        end_ms: minutes.1 * MINUTE,
        ..item(kind, text, cites)
    }
}

fn pricing(f: i64, day: &dyn Fn(i64) -> String) -> Notes {
    use ItemKind::{Chapter, Decision, Highlight, Point, Question, Risk};
    Notes {
        title: Some("Beta pricing and launch date".into()),
        summary: "The team settled the free and team plans for the beta and kept the launch on the 26th. The free \
                  plan is limited to five recordings a month, and yearly billing gets two months free.\n\nThe open \
                  points are the price of the business plan and the payment provider, which has not approved the \
                  account yet. The launch date is looked at again on Tuesday."
            .into(),
        follow_up: "Hi both,\n\nthanks for today. We agreed on five recordings a month for the free plan, twelve \
                    dollars per seat for the team plan and two months free on yearly billing. The launch stays on \
                    the 26th for now; we check again on Tuesday.\n\nBest"
            .into(),
        keywords: ["pricing", "beta", "launch", "free plan", "payment provider"]
            .map(String::from)
            .to_vec(),
        items: vec![
            action(
                "Update the pricing page",
                "Dev",
                "by Friday",
                Some(day(1)),
                (f + 8, "I can update the pricing page by Friday"),
            ),
            action(
                "Collect feedback from five beta customers",
                "Asha",
                "next Wednesday",
                Some(day(6)),
                (f + 9, "पाँच beta customers से बात करके feedback लाऊँगी"),
            ),
            action(
                "Write the launch email",
                "You",
                "draft by Monday",
                Some(day(4)),
                (f + 10, "I will write the launch email, draft by Monday"),
            ),
            item(
                Decision,
                "The free plan includes five recordings a month",
                &[
                    (f + 3, "सिर्फ पाँच recordings per month रखते हैं"),
                    (f + 4, "five recordings a month on the free plan"),
                ],
            ),
            item(
                Decision,
                "Yearly billing gets two months free",
                &[(f + 7, "Two months free on yearly billing")],
            ),
            item(
                Decision,
                "The launch stays on the 26th and is reviewed on Tuesday",
                &[(f + 15, "keep the launch on the twenty sixth")],
            ),
            item(
                Question,
                "What should the business plan cost?",
                &[(f + 16, "business plan की price अभी final नहीं है")],
            ),
            item(
                Risk,
                "The payment provider has not approved the account, which could move the launch",
                &[
                    (f + 11, "the payment provider has not approved our account yet"),
                    (f + 12, "launch date आगे जाएगी"),
                ],
            ),
            item(Risk, "Competitors may copy the free plan", &[]),
            item(
                Point,
                "Dev worries that the free plan gives away too much",
                &[(f + 2, "the free plan gives away too much")],
            ),
            item(
                Point,
                "The business plan is shown as \"contact us\" for now",
                &[(f + 18, "Leave the business plan as contact us for now")],
            ),
            span(
                Highlight,
                "Agreement on the limits of the free plan",
                (5, 8),
                &[(f + 4, "Let us go with that")],
            ),
            span(
                Highlight,
                "Why the launch date may move",
                (17, 21),
                &[(f + 12, "launch date आगे जाएगी")],
            ),
            span(Chapter, "The three plans", (0, 8), &[]),
            span(Chapter, "Team plan and yearly billing", (8, 13), &[]),
            span(Chapter, "Who does what", (13, 18), &[]),
            span(Chapter, "Launch date and risks", (18, 32), &[]),
        ],
    }
}

fn standup(f: i64, _: &dyn Fn(i64) -> String) -> Notes {
    use ItemKind::{Chapter, Point, Risk};
    Notes {
        title: Some("Standup: import tests and search speed".into()),
        summary: "The import screen is done and gets its tests today. Search takes about two seconds for a year \
                  of meetings and should get below half a second."
            .into(),
        keywords: ["search", "import", "demo"].map(String::from).to_vec(),
        items: vec![
            action(
                "Review the search change",
                "Speaker 1",
                "this afternoon",
                None,
                (f + 4, "I can review your change this afternoon"),
            ),
            action(
                "Prepare the demo for the customer call",
                "You",
                "",
                None,
                (f + 5, "I will prepare the demo for the customer call"),
            ),
            item(
                Risk,
                "Search is too slow with long meetings",
                &[(f + 1, "It is slower than we want with long meetings")],
            ),
            item(
                Point,
                "The import screen is finished",
                &[(f, "I finished the import screen")],
            ),
            span(Chapter, "Updates", (0, 12), &[]),
        ],
        ..Notes::default()
    }
}

fn interview(f: i64, _: &dyn Fn(i64) -> String) -> Notes {
    Notes {
        title: Some("Interview: backend engineer".into()),
        summary:
            "The candidate described a stuck queue consumer and the alert that came out of it."
                .into(),
        items: vec![item(
            ItemKind::Point,
            "Alerts on the age of the oldest message instead of the length of the queue",
            &[(f + 3, "An alert on the age of the oldest message")],
        )],
        ..Notes::default()
    }
}

const ALL: &[Meeting] = &[
    Meeting {
        n: 1,
        ago_ms: 20 * MINUTE + 32 * MINUTE,
        minutes: 32,
        video_mb: 214,
        audio_mb: 41,
        lines: PRICING,
        names: &["Asha", "Dev"],
        end: End::Ready(pricing),
    },
    Meeting {
        n: 2,
        ago_ms: DAY,
        minutes: 12,
        video_mb: 88,
        audio_mb: 16,
        lines: STANDUP,
        names: &[],
        end: End::Ready(standup),
    },
    Meeting {
        n: 3,
        ago_ms: 5 * DAY,
        minutes: 47,
        video_mb: 0,
        audio_mb: 58,
        lines: INTERVIEW,
        names: &[],
        end: End::Ready(interview),
    },
    Meeting {
        n: 4,
        ago_ms: 14 * MINUTE,
        minutes: 9,
        video_mb: 0,
        audio_mb: 11,
        lines: PRICING,
        names: &[],
        end: End::Working(9),
    },
    Meeting {
        n: 5,
        ago_ms: DAY + 190 * MINUTE,
        minutes: 26,
        video_mb: 0,
        audio_mb: 33,
        lines: STANDUP,
        names: &[],
        end: End::NoNotes,
    },
    Meeting {
        n: 6,
        ago_ms: 9 * DAY,
        minutes: 38,
        video_mb: 402,
        audio_mb: 47,
        lines: &[],
        names: &[],
        end: End::CutOff,
    },
    Meeting {
        n: 7,
        ago_ms: 41 * DAY,
        minutes: 64,
        video_mb: 731,
        audio_mb: 84,
        lines: INTERVIEW,
        names: &[],
        end: End::Failed,
    },
    Meeting {
        n: 8,
        ago_ms: 5 * MINUTE,
        minutes: 4,
        video_mb: 0,
        audio_mb: 5,
        lines: &[],
        names: &[],
        end: End::Queued,
    },
];

/// Fill an empty data directory with meetings of the last weeks.
pub fn make(root: &Path) {
    make_at(root, clock::wall_ms());
}

pub fn make_at(root: &Path, now_ms: u64) {
    for m in ALL {
        record(root, m, now_ms - m.ago_ms);
    }
    let mut library = Library::open(root).expect("a new directory");
    let report = library.recover(None).expect("the meetings are good");
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    drop(library);
    for m in ALL {
        process(root, m, now_ms);
    }
    let lock = Lock::acquire(root).expect("nobody else is here");
    let mut store = Store::open(&lock).expect("it was made above");
    let lines = store.transcript(&id(1)).expect("there is one");
    let cite = |i: usize, quote: &str| Cite {
        segment: lines[i].id,
        quote: quote.into(),
    };
    store
        .save_answer(
            &lock,
            None,
            "What did we decide about the free plan?",
            "The free plan is limited to five recordings a month. The reason was the worry that it gives away too \
             much.",
            &[
                cite(4, "five recordings a month on the free plan"),
                cite(2, "the free plan gives away too much"),
            ],
            &[id(1), id(2)],
        )
        .expect("the quotes are there");
}

/// What the recorder would have left: a journal and files. The files only have the right size.
fn record(root: &Path, m: &Meeting, start_ms: u64) {
    let dir = root.join("meetings").join(id(m.n));
    fs::create_dir_all(dir.join("parts/001")).expect("a new directory");
    let mut journal = String::new();
    let mut write = |source: &str, at_ms: u64, event: serde_json::Value| {
        let mut line = serde_json::json!({
            "v": 1, "wall_ms": start_ms + at_ms, "mono_ns": at_ms * 1_000_000, "source": source,
        });
        let all = line.as_object_mut().expect("it is one");
        all.extend(event.as_object().expect("it is one").clone());
        journal.push_str(&line.to_string());
        journal.push('\n');
    };
    let end = m.minutes * MINUTE;
    let video = m.video_mb > 0;
    write(
        "cli",
        0,
        serde_json::json!({"event": "meeting_started", "id": id(m.n), "video": video}),
    );
    let mut tracks = vec![(Track::Mic, "audio", 0), (Track::Remote, "audio", 40)];
    if video {
        tracks.push((Track::Screen, "video", 1500));
    }
    for source in ["audio", "video"] {
        write(
            source,
            0,
            serde_json::json!({"event": "process_started", "pid": 1, "version": "0", "boot_id": "demo"}),
        );
    }
    for (track, source, from) in &tracks {
        write(
            source,
            *from,
            serde_json::json!({
                "event": "track_started", "track": track, "part": 1, "file": track.file_name(), "codec": "x",
                "start_mono_ns": from * 1_000_000,
            }),
        );
    }
    let mb = |n: u64| n * 1_000_000;
    let sized = |path: &str, bytes: u64| {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().expect("it has one")).expect("our directory");
        // Takes no space on the disk.
        File::create(path)
            .and_then(|f| f.set_len(bytes))
            .expect("our directory");
    };
    sized("parts/001/mic.flac", mb(m.audio_mb) / 2);
    sized("parts/001/remote.flac", mb(m.audio_mb) / 2);
    if video {
        sized("derived/screen-001.mp4", mb(m.video_mb));
    }
    for (track, source, from) in &tracks {
        write(
            source,
            end,
            serde_json::json!({
                "event": "track_stopped", "track": track, "part": 1, "duration_ms": end - from, "bytes": 1,
            }),
        );
    }
    if !matches!(m.end, End::CutOff) {
        write("cli", end, serde_json::json!({"event": "meeting_stopped"}));
    }
    fs::write(dir.join("journal.jsonl"), journal).expect("our directory");
}

/// What the job runner would have done with it.
fn process(root: &Path, m: &Meeting, now_ms: u64) {
    if matches!(m.end, End::CutOff | End::Queued) {
        return;
    }
    let id = &id(m.n);
    let lock = Lock::acquire(root).expect("nobody else is here");
    let mut store = Store::open(&lock).expect("it was made above");
    let can = Can {
        speech: true,
        notes: true,
    };
    store.enqueue(&lock, id, None, false).expect("it has sound");
    let next = |store: &mut Store| {
        store
            .next_job(&lock, Some(id), can)
            .expect("the database is good")
            .expect("a job waits")
    };
    let job = next(&mut store);
    if matches!(m.end, End::Failed) {
        let mut job = job;
        while !store
            .fail_job(&lock, &job, "the worker ended without a result")
            .expect("the job is ours")
        {
            job = next(&mut store);
        }
        return;
    }
    let chunks: Vec<Chunk> = m
        .lines
        .iter()
        .enumerate()
        .map(|(i, (who, _))| {
            let (start_ms, end_ms) = at(i, m.lines.len(), m.minutes);
            Chunk {
                track: if *who == 0 { Track::Mic } else { Track::Remote },
                part: 1,
                part_start_ms: 0,
                who: if *who == 0 {
                    Who::You
                } else {
                    Who::Remote(*who)
                },
                start_ms,
                end_ms,
            }
        })
        .collect();
    store.save_plan(&lock, &job, &chunks).expect("ours");
    let job = next(&mut store);
    let done = match m.end {
        End::Working(n) => n,
        _ => m.lines.len(),
    };
    for (i, (_, text)) in m.lines.iter().take(done).enumerate() {
        let text = Text {
            text: (*text).into(),
            flags: if i == 14 {
                vec![Flag::LowConfidence]
            } else {
                Vec::new()
            },
            avg_logprob: -0.2,
        };
        store.save_text(&lock, &job, i, &text).expect("ours");
    }
    if matches!(m.end, End::Working(_)) {
        return;
    }
    store.finish_job(&lock, &job).expect("all is done");
    let segments = store.transcript(id).expect("it was made above");
    let first = segments.iter().map(|s| s.id).min().expect("lines");
    for (i, name) in m.names.iter().enumerate() {
        let label = format!("Speaker {}", i + 1);
        let speaker = segments
            .iter()
            .find(|s| s.speaker.as_deref() == Some(&label))
            .and_then(|s| s.speaker_id)
            .expect("everyone speaks");
        store
            .name_speaker(&lock, id, speaker, name)
            .expect("it is there");
    }
    let job = next(&mut store);
    match m.end {
        End::Ready(notes) => {
            store
                .save_notes(&lock, &job, &notes(first, &|days| date(now_ms, days)))
                .expect("ours");
        }
        _ => store
            .postpone_job(&lock, &job, "the language model server does not answer")
            .expect("ours"),
    }
}
