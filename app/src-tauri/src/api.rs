//! What the page gets and may change, as plain functions on a data directory.

use ew_core::intel::{Fault, talk_time};
use ew_core::recording::{Cancelled, Live, NotAllowed, Said};
use ew_core::settings::{self, Settings, Theme};
use ew_core::{
    AskError, Citation, DB_FILE, Edit, Error, Filter, ItemRef, KEEP_EVENTS, Library, LogEntry,
    Overview, Progress, SavedAnswer, Scope, Store, Stored, Written, clean, health, media, read,
    thermal, typed, work,
};
use ew_types::Track;
use ew_types::job::Language;
use ew_types::notes::Template;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Why something was not done. The page has its own words for the kinds it knows and shows the message otherwise.
#[derive(Debug, Clone, Serialize)]
pub struct Fail {
    pub kind: &'static str,
    pub message: String,
}

impl Fail {
    pub fn new(kind: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

pub type Result<T> = std::result::Result<T, Fail>;

impl From<Error> for Fail {
    fn from(e: Error) -> Self {
        let kind = match &e {
            e if e.is_corrupt() => "corrupt",
            Error::NotFound => "not_found",
            Error::Recording => "recording",
            Error::DeletionPending => "deleting",
            Error::Incomplete(_) | Error::Pending(_) => "deletion_unfinished",
            Error::Busy => "busy",
            Error::NoSound => "no_sound",
            Error::HasTranscript => "has_transcript",
            Error::Edited => "edited",
            Error::NoTranscript => "no_transcript",
            Error::NoItem => "no_item",
            Error::SourceGone => "source_gone",
            Error::TooNew => "too_new",
            _ => "other",
        };
        Self::new(kind, e.to_string())
    }
}

impl From<Fault> for Fail {
    fn from(e: Fault) -> Self {
        let kind = match e {
            Fault::Unavailable(_) => "server_down",
            Fault::Settings(_) => "server_settings",
            Fault::TooLong | Fault::Unusable(_) => "server_answer",
        };
        Self::new(kind, e.to_string())
    }
}

impl From<AskError> for Fail {
    fn from(e: AskError) -> Self {
        match e {
            AskError::Store(e) => e.into(),
            AskError::Model(e) => e.into(),
        }
    }
}

impl From<Box<dyn std::error::Error + Send + Sync>> for Fail {
    fn from(e: Box<dyn std::error::Error + Send + Sync>) -> Self {
        let e = match e.downcast::<Error>() {
            Ok(e) => return (*e).into(),
            Err(e) => e,
        };
        let e = match e.downcast::<Fault>() {
            Ok(e) => return (*e).into(),
            Err(e) => e,
        };
        let kind = if e.is::<NotAllowed>() {
            "not_allowed"
        } else if e.is::<Cancelled>() {
            "cancelled"
        } else {
            "other"
        };
        Self::new(kind, e.to_string())
    }
}

impl From<std::io::Error> for Fail {
    fn from(e: std::io::Error) -> Self {
        Self::new("other", e.to_string())
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    /// plan, text or notes.
    stage: String,
    /// queued, running, done, failed or cancelled.
    state: String,
    done: usize,
    total: usize,
    error: Option<String>,
}

impl From<Progress> for Job {
    fn from(p: Progress) -> Self {
        Self {
            stage: p.stage,
            state: p.state,
            done: p.done,
            total: p.chunks,
            error: p.error,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Meeting {
    id: String,
    title: Option<String>,
    title_auto: bool,
    state: String,
    /// Local date and time, `YYYY-MM-DD HH:MM`.
    created: String,
    duration_s: Option<u64>,
    video: bool,
    language: String,
    summary: Option<String>,
    speakers: Vec<String>,
    segments: u64,
    actions_open: u64,
    actions_done: u64,
    audio_bytes: u64,
    video_bytes: u64,
    deleting: bool,
    transcript: Option<Job>,
    notes: Option<Job>,
}

impl From<Overview> for Meeting {
    fn from(o: Overview) -> Self {
        Self {
            id: o.meeting.id,
            title: o.meeting.title,
            title_auto: o.title_auto,
            state: o.meeting.state,
            created: o.meeting.created,
            duration_s: o.meeting.duration_s,
            video: o.meeting.video,
            language: o.language,
            summary: o.summary,
            speakers: o.speakers,
            segments: o.segments,
            actions_open: o.actions_open,
            actions_done: o.actions_done,
            audio_bytes: o.audio_bytes,
            video_bytes: o.video_bytes,
            deleting: o.deleting,
            transcript: o.transcript.map(Job::from),
            notes: o.notes.map(Job::from),
        }
    }
}

pub fn meetings(root: &Path) -> Result<Vec<Meeting>> {
    let Some(store) = read(root)? else {
        return Ok(Vec::new());
    };
    Ok(store.overviews()?.into_iter().map(Meeting::from).collect())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hit {
    meeting: String,
    title: Option<String>,
    source: String,
    text: String,
    start_ms: Option<u64>,
}

pub fn search(root: &Path, text: &str) -> Result<Vec<Hit>> {
    const MOST: u32 = 60;
    let Some(store) = read(root)? else {
        return Ok(Vec::new());
    };
    Ok(store
        .search(text, MOST)?
        .into_iter()
        .map(|h| Hit {
            meeting: h.meeting_id,
            title: h.title,
            source: h.source,
            text: h.text,
            start_ms: h.start_ms,
        })
        .collect())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Segment {
    id: i64,
    track: String,
    speaker: Option<String>,
    speaker_id: Option<i64>,
    start_ms: u64,
    end_ms: u64,
    text: String,
    roman: Option<String>,
    flags: Vec<&'static str>,
    edited: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Quote {
    quote: String,
    segment: Option<i64>,
    start_ms: u64,
    speaker: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    id: String,
    kind: &'static str,
    text: String,
    edited: bool,
    supported: Option<bool>,
    quotes: Vec<Quote>,
    owner: Option<String>,
    due: Option<String>,
    due_date: Option<String>,
    done: bool,
    start_ms: u64,
    end_ms: u64,
}

impl From<Stored> for Item {
    fn from(s: Stored) -> Self {
        Self {
            id: s.item.to_string(),
            kind: s.kind.as_str(),
            text: s.text,
            edited: s.edited,
            supported: s.supported,
            quotes: s
                .quotes
                .into_iter()
                .map(|q| Quote {
                    quote: q.quote,
                    segment: q.segment,
                    start_ms: q.start_ms,
                    speaker: q.speaker,
                })
                .collect(),
            owner: s.owner,
            due: s.due,
            due_date: s.due_date,
            done: s.done,
            start_ms: s.start_ms,
            end_ms: s.end_ms,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Passage {
    id: String,
    text: String,
    edited: bool,
}

impl From<Written> for Passage {
    fn from(w: Written) -> Self {
        Self {
            id: w.item.to_string(),
            text: w.text,
            edited: w.edited,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Share {
    speaker: String,
    ms: u64,
    share: f64,
    turns: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Piece {
    file: i64,
    track: Track,
    start_ms: u64,
    duration_ms: Option<u64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    meeting: Meeting,
    segments: Vec<Segment>,
    template: &'static str,
    summary: Option<Passage>,
    follow_up: Option<Passage>,
    keywords: Option<Passage>,
    items: Vec<Item>,
    talk: Vec<Share>,
    pieces: Vec<Piece>,
}

fn need(root: &Path) -> Result<Store> {
    Ok(read(root)?.ok_or(Error::NotFound)?)
}

pub fn meeting(root: &Path, id: &str) -> Result<Page> {
    let store = need(root)?;
    let overview = store.overview(id)?;
    let notes = store.notes(id)?;
    Ok(Page {
        meeting: overview.into(),
        segments: store
            .transcript(id)?
            .into_iter()
            .map(|s| Segment {
                id: s.id,
                track: s.track,
                speaker: s.speaker,
                speaker_id: s.speaker_id,
                start_ms: s.start_ms,
                end_ms: s.end_ms,
                text: s.text,
                roman: s.text_roman,
                flags: s.flags.iter().map(|f| f.as_str()).collect(),
                edited: s.edited,
            })
            .collect(),
        template: notes.template.as_str(),
        summary: notes.summary.map(Passage::from),
        follow_up: notes.follow_up.map(Passage::from),
        keywords: notes.keywords.map(Passage::from),
        items: notes.items.into_iter().map(Item::from).collect(),
        talk: talk_time(&store.notes_input(id)?.lines)
            .into_iter()
            .map(|s| Share {
                speaker: s.speaker,
                ms: s.ms,
                share: s.share,
                turns: s.turns,
            })
            .collect(),
        pieces: media::pieces(&store, id)?
            .into_iter()
            .map(|p| Piece {
                file: p.artifact,
                track: p.track,
                start_ms: p.start_ms,
                duration_ms: p.duration_ms,
            })
            .collect(),
    })
}

/// Longest text that is taken from the page.
const LONGEST: usize = 20_000;

fn one_line(text: &str) -> Result<String> {
    if text.len() > LONGEST {
        return Err(Fail::new("too_long", "the text is too long"));
    }
    typed(text).ok_or_else(|| Fail::new("empty", "the text is empty"))
}

/// As [`one_line`], but with its line breaks. Summaries and messages have several paragraphs.
fn lines(text: &str) -> Result<String> {
    one_line(text)?;
    let lines: Vec<String> = text
        .lines()
        .map(|l| clean(l).trim_end().to_owned())
        .collect();
    Ok(lines.join("\n").trim().to_owned())
}

pub fn set_title(root: &Path, id: &str, title: &str) -> Result<()> {
    let title = one_line(title)?;
    Ok(Library::open(root)?.set_title(id, &title)?)
}

pub fn set_text(root: &Path, segment: i64, text: &str) -> Result<()> {
    let text = one_line(text)?;
    Ok(Library::open(root)?.set_text(segment, &text)?)
}

pub fn name_speaker(root: &Path, id: &str, speaker: i64, name: &str) -> Result<()> {
    if name.len() > 200 {
        return Err(Fail::new("too_long", "the name is too long"));
    }
    let name = typed(name).unwrap_or_default();
    Ok(Library::open(root)?.name_speaker(id, speaker, &name)?)
}

fn item(name: &str) -> Result<ItemRef> {
    ItemRef::parse(name).ok_or_else(|| Error::NoItem.into())
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Change {
    pub text: Option<String>,
    pub owner: Option<String>,
    pub due: Option<String>,
    pub done: Option<bool>,
}

pub fn edit_item(root: &Path, name: &str, change: Change) -> Result<()> {
    let short = |t: Option<String>| t.map(|t| typed(&t).unwrap_or_default());
    let edit = Edit {
        text: change.text.map(|t| lines(&t)).transpose()?,
        owner: short(change.owner),
        due: short(change.due),
        done: change.done,
    };
    Ok(Library::open(root)?.edit_item(item(name)?, &edit)?)
}

pub fn remove_item(root: &Path, name: &str) -> Result<()> {
    Ok(Library::open(root)?.remove_item(item(name)?)?)
}

#[derive(Debug, Serialize)]
pub struct Action {
    meeting: String,
    title: Option<String>,
    created: String,
    item: Item,
}

pub fn actions(root: &Path) -> Result<Vec<Action>> {
    let Some(store) = read(root)? else {
        return Ok(Vec::new());
    };
    Ok(store
        .actions()?
        .into_iter()
        .map(|a| Action {
            meeting: a.meeting_id,
            title: a.title,
            created: a.created,
            item: a.item.into(),
        })
        .collect())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Cited {
    meeting: String,
    title: Option<String>,
    created: String,
    start_ms: Option<u64>,
    speaker: Option<String>,
    quote: String,
}

impl From<Citation> for Cited {
    fn from(c: Citation) -> Self {
        Self {
            meeting: c.meeting_id,
            title: c.title,
            created: c.created,
            start_ms: c.start_ms,
            speaker: c.speaker,
            quote: c.quote,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Answer {
    question: String,
    answer: String,
    asked: String,
    cites: Vec<Cited>,
}

impl From<SavedAnswer> for Answer {
    fn from(a: SavedAnswer) -> Self {
        Self {
            question: a.question,
            answer: a.answer,
            asked: a.asked,
            cites: a.citations.into_iter().map(Cited::from).collect(),
        }
    }
}

/// Every text of a meeting that is found may go to the server that the user set up.
pub fn ask(root: &Path, question: &str, only: Option<&str>) -> Result<Option<Answer>> {
    let question = one_line(question)?;
    if question.chars().count() > 1_000 {
        return Err(Fail::new("too_long", "the question is too long"));
    }
    if !work::notes_set_up(root)? {
        return Err(Fail::new("no_server", "no language model server is set up"));
    }
    let model = work::client(root)?;
    Ok(ew_core::ask(root, &model, &question, only)?.map(Answer::from))
}

pub fn answers(root: &Path) -> Result<Vec<Answer>> {
    let Some(store) = read(root)? else {
        return Ok(Vec::new());
    };
    Ok(store.answers()?.into_iter().map(Answer::from).collect())
}

/// Queue a meeting for text, from its sound.
pub fn transcribe(root: &Path, id: &str, language: &str, again: bool) -> Result<()> {
    let language = parse_language(language)?;
    Ok(Library::open(root)?.enqueue(id, Some(language), again)?)
}

pub fn parse_language(name: &str) -> Result<Language> {
    Language::parse(name).ok_or_else(|| Fail::new("other", "unknown language"))
}

pub fn queue_notes(root: &Path, id: &str, template: &str) -> Result<()> {
    let template =
        Template::parse(template).ok_or_else(|| Fail::new("other", "unknown template"))?;
    if !work::notes_set_up(root)? {
        return Err(Fail::new("no_server", "no language model server is set up"));
    }
    Ok(Library::open(root)?.enqueue_notes(id, Some(template))?)
}

/// Which entries of the activity log to show.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Query {
    /// A category, "problems", or empty for all.
    kind: String,
    meeting: Option<String>,
    text: String,
    limit: u32,
}

#[derive(Debug, Serialize)]
pub struct Entry {
    id: i64,
    at: String,
    category: String,
    level: String,
    meeting: Option<String>,
    title: Option<String>,
    message: String,
    detail: Option<String>,
}

impl From<LogEntry> for Entry {
    fn from(e: LogEntry) -> Self {
        Self {
            id: e.id,
            at: e.at,
            category: e.category,
            level: e.level,
            meeting: e.meeting_id,
            title: e.title,
            message: e.message,
            detail: e.detail,
        }
    }
}

/// `live`: the meeting being recorded, whose recorder writes a journal that is not in the log yet.
pub fn activity(root: &Path, query: &Query, live: Option<&str>) -> Result<Vec<Entry>> {
    if !root.join(DB_FILE).exists() {
        return Ok(Vec::new());
    }
    // The data directory is taken only if a journal has news, and only if nobody else is busy with it: what is
    // there is shown all the same.
    let Some(store) = read(root)? else {
        return Ok(Vec::new());
    };
    let news: Vec<&str> = [query.meeting.as_deref(), live]
        .into_iter()
        .flatten()
        .filter(|id| store.journal_pending(id).unwrap_or(false))
        .collect();
    drop(store);
    if !news.is_empty()
        && let Ok(Some(mut library)) = Library::try_open(root)
    {
        for id in news {
            let _ = library.log_journal(id);
        }
    }
    let Some(store) = read(root)? else {
        return Ok(Vec::new());
    };
    let filter = Filter {
        kind: query.kind.clone(),
        meeting: query.meeting.clone(),
        text: query.text.clone(),
        limit: query.limit.clamp(1, KEEP_EVENTS),
    };
    Ok(store
        .events(&filter)?
        .into_iter()
        .map(Entry::from)
        .collect())
}

/// One entry a line, for a text file. Meeting titles are left out: the file may be passed on.
pub fn activity_text(entries: &[Entry]) -> String {
    let mut out = String::from("date and time\tlevel\tkind\tmeeting\twhat\tdetails\n");
    let flat = |t: &str| t.replace(['\n', '\t', '\r'], " ");
    for e in entries {
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\n",
            e.at,
            e.level,
            e.category,
            e.meeting.as_deref().unwrap_or("-"),
            flat(&e.message),
            flat(e.detail.as_deref().unwrap_or("")),
        ));
    }
    out
}

/// Every entry that the filter lets through, however many are shown.
pub fn activity_export(root: &Path, mut query: Query, live: Option<&str>) -> Result<String> {
    query.limit = KEEP_EVENTS;
    Ok(activity_text(&activity(root, &query, live)?))
}

#[derive(Debug, Serialize)]
pub struct Storage {
    audio: u64,
    video: u64,
    other: u64,
    models: u64,
    database: u64,
    free: u64,
    /// Too little is free for long recordings.
    low: bool,
}

fn size_of(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => size_of(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

pub fn storage(root: &Path) -> Result<Storage> {
    /// The recorder warns below this as well.
    const LOW: u64 = 10_000_000_000;
    let usage = match read(root)? {
        Some(store) => store.usage()?,
        None => ew_core::Usage::default(),
    };
    let database = ["", "-wal", "-shm"]
        .iter()
        .filter_map(|end| std::fs::metadata(root.join(format!("{}{end}", ew_core::DB_FILE))).ok())
        .map(|m| m.len())
        .sum();
    // The nearest directory that exists.
    let there = root.ancestors().find(|p| p.is_dir()).unwrap_or(root);
    let disk = rustix::fs::statvfs(there).map_err(std::io::Error::from)?;
    let free = disk.f_bavail * disk.f_frsize;
    Ok(Storage {
        audio: usage.audio,
        video: usage.video,
        other: usage.other,
        models: size_of(&root.join(ew_types::paths::MODELS)),
        database,
        free,
        low: free < LOW,
    })
}

pub fn parse_scope(name: &str) -> Result<Scope> {
    [
        Scope::Video,
        Scope::Audio,
        Scope::AudioVideo,
        Scope::Everything,
    ]
    .into_iter()
    .find(|s| s.as_str() == name)
    .ok_or_else(|| Fail::new("other", "unknown scope"))
}

#[derive(Debug, Serialize)]
pub struct Deleted {
    id: String,
    /// `None`: deleted, and checked that it is gone.
    error: Option<Fail>,
}

/// The meetings that are wholly gone, so that a recording pointer to them may go too. One that could not be deleted
/// may be the one being recorded.
pub fn gone(done: &[Deleted], scope: Scope) -> impl Iterator<Item = &str> {
    done.iter()
        .filter(move |d| scope == Scope::Everything && d.error.is_none())
        .map(|d| d.id.as_str())
}

/// Delete from each meeting. One failure does not keep the others.
pub fn delete(
    root: &Path,
    ids: &[String],
    scope: Scope,
    live: Option<&str>,
) -> Result<Vec<Deleted>> {
    let mut library = Library::open(root)?;
    Ok(ids
        .iter()
        .map(|id| Deleted {
            id: id.clone(),
            error: library.delete(id, scope, live).err().map(Fail::from),
        })
        .collect())
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveTrack {
    track: Track,
    recorded_ms: u64,
    bytes: u64,
    peak_db: Option<f64>,
    device: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Recording {
    pub id: String,
    /// starting, recording, finishing, or cut_off: the recorders are gone although nobody stopped them.
    pub phase: &'static str,
    pub video: bool,
    pub seconds: u64,
    pub muted: bool,
    pub tracks: Vec<LiveTrack>,
    pub warnings: Vec<String>,
}

/// `starting`: this app is starting a recording, so one without recorders is not cut off.
pub fn recording(
    live: Option<Live>,
    starting: bool,
    finishing: bool,
    now_ms: u64,
) -> Option<Recording> {
    let live = live?;
    let phase = if live.starting || (starting && !live.recording) {
        "starting"
    } else if finishing || live.finishing {
        "finishing"
    } else if live.recording {
        "recording"
    } else {
        "cut_off"
    };
    Some(Recording {
        phase,
        video: live.meeting.video,
        seconds: now_ms.saturating_sub(live.meeting.started_wall_ms) / 1000,
        muted: live.status.mic_muted,
        tracks: live
            .status
            .tracks
            .into_iter()
            .map(|t| LiveTrack {
                track: t.track,
                recorded_ms: t.recorded_ms,
                bytes: t.bytes,
                peak_db: t.peak_db.filter(|db| db.is_finite()),
                device: t.device,
            })
            .collect(),
        // While the files are finished the recorders are meant to be gone.
        warnings: if phase == "finishing" || phase == "starting" {
            Vec::new()
        } else {
            live.status.warnings
        },
        id: live.meeting.id,
    })
}

/// Collects what a longer action says, for the page.
pub fn warnings(said: Vec<Said>) -> Vec<String> {
    said.into_iter()
        .filter_map(|s| match s {
            Said::Warning(text) => Some(text),
            Said::Info(_) => None,
        })
        .collect()
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shown {
    theme: Theme,
    roman: bool,
    ask_to_record: bool,
    ignored_apps: Vec<String>,
    language: &'static str,
    /// Absent, "file", or "environment", which background work may not see.
    server: Option<&'static str>,
    server_file: Option<String>,
    gpu: Option<String>,
    can_record: bool,
    /// Whether "Record?" can be asked when a call begins.
    can_see_calls: bool,
    missing_models: Vec<String>,
    folder: String,
    version: &'static str,
}

/// A path as people write it, with `~` for the home directory.
fn shown(path: &Path) -> String {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match home.as_deref().and_then(|h| path.strip_prefix(h).ok()) {
        Some(rest) => Path::new("~").join(rest).display().to_string(),
        None => path.display().to_string(),
    }
}

pub fn settings(root: &Path) -> Result<Shown> {
    let s = settings::load(root)?;
    let environment = ew_core::intel::Config::is_set(None);
    Ok(Shown {
        theme: s.theme,
        roman: s.roman,
        ask_to_record: s.ask_to_record,
        ignored_apps: s.ignored_apps,
        language: s.language.as_str(),
        server: match (&s.notes_env_file, environment) {
            (_, true) => Some("environment"),
            (Some(_), false) => Some("file"),
            (None, false) => None,
        },
        server_file: s.notes_env_file.as_deref().map(shown),
        gpu: s.gpu,
        can_record: ew_core::recording::supported(),
        can_see_calls: ew_capture::MicWatcher::available(),
        missing_models: work::missing_models(root),
        folder: shown(root),
        version: env!("CARGO_PKG_VERSION"),
    })
}

/// What the page may change by itself. The file of the server is only taken from the system's file dialog.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Choices {
    pub theme: Option<Theme>,
    pub roman: Option<bool>,
    pub ask_to_record: Option<bool>,
    pub ignored_apps: Option<Vec<String>>,
    pub language: Option<Language>,
}

pub fn save_settings(root: &Path, c: Choices) -> Result<()> {
    let old = settings::load(root)?;
    let new = Settings {
        theme: c.theme.unwrap_or(old.theme),
        roman: c.roman.unwrap_or(old.roman),
        ask_to_record: c.ask_to_record.unwrap_or(old.ask_to_record),
        ignored_apps: match c.ignored_apps {
            Some(apps) => apps.iter().filter_map(|a| typed(a)).take(100).collect(),
            None => old.ignored_apps.clone(),
        },
        language: c.language.unwrap_or(old.language),
        ..old.clone()
    };
    if new != old {
        settings::save(root, &new)?;
    }
    Ok(())
}

#[derive(Debug, Serialize)]
pub struct Model {
    name: String,
    purpose: String,
    page: String,
    licence: String,
    download: u64,
    size: u64,
    here: bool,
}

/// How far the download is. One at a time.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Pull {
    pub running: bool,
    pub model: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Models {
    all: Vec<Model>,
    /// Bytes that are here of those to download.
    fetched: u64,
    total: u64,
    pull: Pull,
}

pub fn models(root: &Path, pull: Pull) -> Models {
    let dir = root.join(ew_types::paths::MODELS);
    let all = ew_core::models::all();
    let (mut fetched, mut total) = (0, 0);
    for m in &all {
        if !m.present(&dir) {
            total += m.download_bytes();
        }
    }
    if total > 0 {
        // Unfinished downloads are in the same directory, or in one for the originals that are converted later.
        fetched = partial(&dir).min(total);
    }
    Models {
        all: all
            .into_iter()
            .map(|m| Model {
                here: m.present(&dir),
                download: m.download_bytes(),
                size: m.used_bytes(),
                name: m.name,
                purpose: m.purpose,
                page: m.page,
                licence: m.licence,
            })
            .collect(),
        fetched,
        total,
        pull,
    }
}

fn partial(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let bytes = e.metadata().map_or(0, |m| m.len());
            if name.ends_with("-original") {
                size_of(&e.path())
            } else if name.ends_with(".part") && !name.ends_with(".bin.part") {
                bytes
            } else {
                0
            }
        })
        .sum()
}

#[derive(Debug, Serialize)]
pub struct Gpu {
    name: String,
    free: u64,
    total: u64,
}

pub fn gpus() -> Result<Vec<Gpu>> {
    Ok(work::devices()?
        .into_iter()
        .map(|g| Gpu {
            name: g.name,
            free: g.free_mb,
            total: g.total_mb,
        })
        .collect())
}

#[derive(Debug, Serialize)]
pub struct Check {
    ok: bool,
    what: String,
    detail: String,
}

#[derive(Debug, Serialize)]
pub struct Health {
    checks: Vec<Check>,
    /// The work pauses because of heat.
    hot: bool,
}

pub fn health(root: &Path, thorough: bool) -> Health {
    let home = std::env::var("HOME").ok().filter(|h| h.len() > 1);
    Health {
        checks: health::checks(root, thorough)
            .into_iter()
            .map(|c| Check {
                ok: c.ok,
                what: c.what,
                detail: match &home {
                    Some(home) => c.detail.replace(&format!("{home}/"), "~/"),
                    None => c.detail,
                },
            })
            .collect(),
        hot: thermal::advise(thermal::read(), false) != thermal::Advice::Work,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo;

    fn demo() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        demo::make(tmp.path());
        tmp
    }

    fn kind<T: std::fmt::Debug>(r: Result<T>) -> &'static str {
        r.unwrap_err().kind
    }

    #[test]
    fn an_empty_data_directory_is_not_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let root = &tmp.path().join("not there yet");
        assert!(meetings(root).unwrap().is_empty());
        assert!(search(root, "x").unwrap().is_empty());
        assert!(actions(root).unwrap().is_empty());
        assert!(answers(root).unwrap().is_empty());
        assert!(storage(root).unwrap().free > 0);
        assert_eq!(kind(meeting(root, &demo::id(1))), "not_found");
        assert!(!root.exists(), "looking must not make anything");
    }

    #[test]
    fn paths_are_shown_as_people_write_them() {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        assert_eq!(shown(&home.join("a/b")), "~/a/b");
        assert_eq!(shown(Path::new("/nowhere/a")), "/nowhere/a");
    }

    #[test]
    fn a_damaged_database_has_its_own_kind() {
        let tmp = demo();
        std::fs::write(tmp.path().join(ew_core::DB_FILE), "nonsense".repeat(1000)).unwrap();
        for end in ["-wal", "-shm"] {
            let _ = std::fs::remove_file(tmp.path().join(format!("{}{end}", ew_core::DB_FILE)));
        }
        assert_eq!(kind(meetings(tmp.path())), "corrupt");
    }

    #[test]
    fn the_page_of_a_meeting_and_changes_to_it() {
        let tmp = demo();
        let root = tmp.path();
        let id = demo::id(1);
        let page = meeting(root, &id).unwrap();
        assert!(page.summary.is_some() && page.talk.len() == 3 && page.pieces.len() == 3);
        let action = page.items.iter().find(|i| i.kind == "action").unwrap();
        edit_item(
            root,
            &action.id,
            Change {
                done: Some(true),
                owner: Some(" Asha\n".into()),
                ..Change::default()
            },
        )
        .unwrap();
        let all = actions(root).unwrap();
        let now = all.iter().find(|a| a.item.id == action.id).unwrap();
        assert!(now.item.done && now.item.owner.as_deref() == Some("Asha"));
        let summary = page.summary.unwrap().id;
        let text = |t: &str| Change {
            text: Some(t.into()),
            ..Change::default()
        };
        edit_item(root, &summary, text("One\u{202e}\n\nTwo\n")).unwrap();
        assert_eq!(
            meeting(root, &id).unwrap().summary.unwrap().text,
            "One\n\nTwo"
        );
        assert_eq!(kind(edit_item(root, &summary, text(" \n"))), "empty");
        assert_eq!(kind(edit_item(root, "x1", text("a"))), "no_item");
        assert_eq!(kind(remove_item(root, "a99999")), "no_item");
        remove_item(root, &action.id).unwrap();

        set_title(root, &id, " New\ttitle ").unwrap();
        let first = &page.segments[0];
        set_text(root, first.id, "Changed words").unwrap();
        name_speaker(root, &id, first.speaker_id.unwrap(), "Asha").unwrap();
        let page = meeting(root, &id).unwrap();
        assert_eq!(page.meeting.title.as_deref(), Some("New title"));
        assert!(!page.meeting.title_auto && page.segments[0].edited);
        assert_eq!(page.segments[0].speaker.as_deref(), Some("Asha"));
        assert_eq!(kind(set_title(root, &id, "")), "empty");
        assert_eq!(kind(set_title(root, &id, &"x".repeat(30_000))), "too_long");
        assert_eq!(kind(transcribe(root, &id, "english", true)), "edited");
        assert_eq!(kind(transcribe(root, &id, "french", true)), "other");
        assert_eq!(kind(meeting(root, "../../etc")), "not_found");
    }

    #[test]
    fn deleting_reports_each_meeting_and_never_the_one_being_recorded() {
        let tmp = demo();
        let root = tmp.path();
        let (one, two) = (demo::id(1), demo::id(2));
        let before = storage(root).unwrap();
        assert!(before.video > 0);
        let done = delete(
            root,
            &[one.clone(), two.clone(), demo::id(99)],
            Scope::Video,
            Some(&two),
        )
        .unwrap();
        let kinds: Vec<_> = done
            .iter()
            .map(|d| d.error.as_ref().map(|e| e.kind))
            .collect();
        assert_eq!(kinds, [None, Some("recording"), Some("not_found")]);
        let page = meeting(root, &one).unwrap();
        assert!(!page.meeting.video && !page.segments.is_empty());
        assert!(page.pieces.iter().all(|p| p.track != Track::Screen));
        delete(root, std::slice::from_ref(&one), Scope::Everything, None).unwrap();
        assert_eq!(kind(meeting(root, &one)), "not_found");
        assert_eq!(kind(parse_scope("all")), "other");
    }

    #[test]
    fn settings_keep_what_the_page_does_not_know() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        settings::save(
            root,
            &Settings {
                gpu: Some("Outside".into()),
                notes_env_file: Some("/nowhere/my.env".into()),
                ..Settings::default()
            },
        )
        .unwrap();
        save_settings(
            root,
            Choices {
                theme: Some(Theme::Dark),
                ignored_apps: Some(vec!["a\nb".into(), " ".into()]),
                ..Choices::default()
            },
        )
        .unwrap();
        let now = settings::load(root).unwrap();
        assert_eq!(now.gpu.as_deref(), Some("Outside"));
        assert_eq!(now.ignored_apps, ["a b"]);
        assert_eq!(settings(root).unwrap().theme, Theme::Dark);
        // The page cannot point the app to another server.
        assert!(serde_json::from_str::<Choices>(r#"{"notesEnvFile":"/x"}"#).is_err());
    }

    #[test]
    fn a_recording_is_told_apart_from_one_that_was_cut_off() {
        use ew_types::control::{Current, Status};
        let live = |recording| {
            Some(Live {
                recording,
                starting: false,
                finishing: false,
                meeting: Current {
                    id: demo::id(1),
                    dir: "/x".into(),
                    video: false,
                    started_wall_ms: 1_000,
                    starting: false,
                },
                status: Status {
                    warnings: vec!["audio: the recorder is not running".into()],
                    ..Status::default()
                },
            })
        };
        assert_eq!(recording(None, false, false, 0), None);
        let now = recording(live(true), true, false, 66_000).unwrap();
        assert_eq!((now.phase, now.seconds), ("recording", 65));
        assert_eq!(
            recording(live(false), false, false, 0).unwrap().phase,
            "cut_off"
        );
        assert_eq!(
            recording(live(false), true, false, 0).unwrap().phase,
            "starting"
        );
        // Stopped by the command line, which is still busy with the files.
        let mut ends = live(false);
        ends.as_mut().unwrap().finishing = true;
        assert_eq!(recording(ends, false, false, 0).unwrap().phase, "finishing");
        let mut waits = live(true);
        waits.as_mut().unwrap().starting = true;
        assert_eq!(recording(waits, false, true, 0).unwrap().phase, "starting");
        let end = recording(live(false), false, true, 0).unwrap();
        assert!(end.phase == "finishing" && end.warnings.is_empty());
    }

    /// The page's tests use these files, so that both sides mean the same. `UPDATE_FIXTURES=1` writes them.
    #[test]
    fn only_a_meeting_that_is_gone_lets_go_of_the_recording() {
        let done = [
            Deleted {
                id: "deleted".into(),
                error: None,
            },
            Deleted {
                id: "recording".into(),
                error: Some(Error::Recording.into()),
            },
        ];
        assert_eq!(
            gone(&done, Scope::Everything).collect::<Vec<_>>(),
            ["deleted"]
        );
        assert_eq!(gone(&done, Scope::Audio).count(), 0);
    }

    #[test]
    fn the_activity_log_is_filtered_and_exported() {
        let empty = tempfile::tempdir().unwrap();
        let all = Query {
            limit: 1000,
            ..Query::default()
        };
        assert!(activity(empty.path(), &all, None).unwrap().is_empty());
        assert!(!empty.path().join(DB_FILE).exists(), "nothing is made");

        let tmp = demo();
        let root = tmp.path();
        let one = Query {
            meeting: Some(demo::id(1)),
            limit: 1000,
            ..Query::default()
        };
        let found = activity(root, &one, None).unwrap();
        assert!(!found.is_empty());
        assert!(found.iter().all(|e| e.meeting == Some(demo::id(1))));
        ew_core::note(
            root,
            ew_core::Category::App,
            ew_core::Level::Error,
            "Something failed",
            Some("token=hunter2\nsecond line"),
        );
        let problems = Query {
            kind: "problems".into(),
            text: "something".into(),
            ..Query::default()
        };
        let text = activity_export(root, problems, None).unwrap();
        assert_eq!(text.lines().count(), 2, "{text}");
        assert!(text.contains("token=[hidden] second line"), "{text}");
        // Nothing that was said is in the log.
        let said: Vec<String> = meeting(root, &demo::id(1))
            .unwrap()
            .segments
            .into_iter()
            .map(|s| s.text)
            .collect();
        let everything = activity_export(root, Query::default(), None).unwrap();
        assert!(!said.is_empty() && said.iter().all(|s| !everything.contains(s)));
    }

    #[test]
    fn the_fixtures_of_the_page_are_current() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        demo::make_at(root, demo::FIXED_MS);
        let value = |v: serde_json::Result<serde_json::Value>| v.unwrap();
        let mut all = serde_json::json!({
            "meetings": value(serde_json::to_value(meetings(root).unwrap())),
            "meeting": value(serde_json::to_value(meeting(root, &demo::id(1)).unwrap())),
            "actions": value(serde_json::to_value(actions(root).unwrap())),
            "answers": value(serde_json::to_value(answers(root).unwrap())),
            "search": value(serde_json::to_value(search(root, "pricing").unwrap())),
            "models": value(serde_json::to_value(models(root, Pull::default()))),
            "activity": value(serde_json::to_value(
                activity(root, &Query { meeting: Some(demo::id(1)), limit: 8, ..Query::default() }, None).unwrap()
            )),
        });
        // The local time and the clock differ from place to place.
        fn still(v: &mut serde_json::Value) {
            match v {
                serde_json::Value::Object(map) => {
                    for (k, v) in map {
                        if k == "at" {
                            *v = "2026-03-12 10:30:00".into();
                        } else if k == "created" || k == "asked" {
                            *v = "2026-03-12 10:30".into();
                        } else {
                            still(v);
                        }
                    }
                }
                serde_json::Value::Array(all) => all.iter_mut().for_each(still),
                _ => {}
            }
        }
        still(&mut all);
        let text = serde_json::to_string_pretty(&all).unwrap() + "\n";
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ui/src/test/fixtures.json");
        if std::env::var_os("UPDATE_FIXTURES").is_some() {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, &text).unwrap();
        }
        assert!(
            std::fs::read_to_string(&path).is_ok_and(|old| old == text),
            "run with UPDATE_FIXTURES=1 and look at the difference"
        );
    }
}
