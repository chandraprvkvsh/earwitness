//! `notes`, `title`, `actions`, `ask` and `clip`.

use crate::meetings::{open, open_to_read, recover, title as shown_title};
use crate::speech;
use clap::{Args, Subcommand, ValueEnum};
use ew_core::intel::{Config, talk_time};
use ew_core::recording::Result;
use ew_core::{Edit, ItemRef, SavedAnswer, Stored, Written, clean, clip as sound, settings, work};
use ew_types::Track;
use ew_types::notes::{ItemKind, Template};
use ew_types::paths;
use ew_types::plural;
use std::io::{self, IsTerminal};
use std::path::PathBuf;

const WHERE_IT_GOES: &str = "\
The text of your meetings is sent to that server. Over a network it is not encrypted. Deleting a meeting here does
not delete what that server may have kept in its logs.";

#[derive(Clone, Copy, ValueEnum)]
pub enum TemplateArg {
    General,
    Standup,
    Sales,
    Interview,
    OneOnOne,
}

impl From<TemplateArg> for Template {
    fn from(t: TemplateArg) -> Self {
        match t {
            TemplateArg::General => Self::General,
            TemplateArg::Standup => Self::Standup,
            TemplateArg::Sales => Self::Sales,
            TemplateArg::Interview => Self::Interview,
            TemplateArg::OneOnOne => Self::OneOnOne,
        }
    }
}

#[derive(Subcommand)]
pub enum Notes {
    /// Print the notes of a meeting. What the transcript does not bear out is marked "unsupported"
    Show {
        /// Full meeting id
        id: String,
        /// Also the words that each item is based on
        #[arg(long)]
        evidence: bool,
    },
    /// Make the notes again, or try those that wait. What you changed, ticked off or removed stays that way
    Make {
        /// Full meeting id. Without it, the notes that wait are made
        id: Option<String>,
        /// The kind of meeting
        #[arg(long, value_enum, requires = "id")]
        template: Option<TemplateArg>,
    },
    /// Choose the language model server: an env file with LOCAL_LLM_BASE_URL, LOCAL_LLM_MODEL and LOCAL_LLM_API_KEY.
    /// It must be on this computer or a private network. Without options, say what is set
    Setup {
        /// Only the path is remembered. The same variables in the environment come first
        #[arg(long)]
        env_file: Option<PathBuf>,
        /// Make no more notes
        #[arg(long, conflicts_with = "env_file")]
        forget: bool,
    },
    /// Send the server a test sentence, nothing from a meeting
    Check,
    /// Change the text of an item, as in `notes edit n12 New text`
    Edit {
        item: String,
        #[arg(required = true)]
        text: Vec<String>,
    },
    /// Remove an item for good
    Remove { item: String },
}

#[derive(Args)]
pub struct Actions {
    #[command(subcommand)]
    command: Option<ActionCommand>,
    /// Also those that are done
    #[arg(long)]
    all: bool,
    /// Only of this person
    #[arg(long)]
    owner: Option<String>,
}

#[derive(Subcommand)]
pub enum ActionCommand {
    /// Tick off, as in `actions done a12`
    Done { item: String },
    /// Take back a tick
    Reopen { item: String },
    /// Change a task. An empty owner or due date removes it
    Edit {
        item: String,
        #[arg(long)]
        text: Option<String>,
        #[arg(long)]
        owner: Option<String>,
        #[arg(long)]
        due: Option<String>,
    },
}

#[derive(Args)]
pub struct Ask {
    #[arg(required_unless_present = "saved")]
    question: Vec<String>,
    /// Only this meeting: its full id
    #[arg(long)]
    meeting: Option<String>,
    /// Show the answers given so far
    #[arg(long, conflicts_with_all = ["question", "meeting"])]
    saved: bool,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum TrackArg {
    /// You and the others
    Both,
    /// You
    Mic,
    /// The others
    Remote,
}

#[derive(Args)]
pub struct Clip {
    /// Full meeting id
    id: String,
    /// Start: seconds, m:ss or h:mm:ss, as the transcript shows it
    #[arg(long, value_parser = time)]
    from: u64,
    #[arg(long, value_parser = time)]
    to: u64,
    #[arg(long, value_enum, default_value = "both")]
    track: TrackArg,
    /// The new WAV file. An existing file is never replaced
    #[arg(long)]
    out: PathBuf,
}

/// Milliseconds.
fn time(text: &str) -> std::result::Result<u64, String> {
    let parts: Vec<&str> = text.split(':').collect();
    let wrong = || "write seconds, m:ss or h:mm:ss".to_owned();
    if parts.len() > 3 || parts.iter().any(|p| p.is_empty() || p.len() > 6) {
        return Err(wrong());
    }
    let mut seconds = 0;
    for (i, part) in parts.iter().enumerate() {
        if !part.bytes().all(|b| b.is_ascii_digit()) {
            return Err(wrong());
        }
        let n: u64 = part.parse().map_err(|_| wrong())?;
        if i > 0 && n > 59 {
            return Err(wrong());
        }
        seconds = seconds * 60 + n;
    }
    Ok(seconds * 1000)
}

fn clock(ms: u64) -> String {
    let s = ms / 1000;
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

fn item(text: &str) -> Result<ItemRef> {
    Ok(ItemRef::parse(text)
        .ok_or("write an item as `notes show` does: a letter and a number, as in a12")?)
}

/// Text that the user typed, on one line.
fn typed(text: &str) -> Result<String> {
    Ok(ew_core::typed(text).ok_or("the text is empty")?)
}

pub fn notes(command: Notes) -> Result<()> {
    match command {
        Notes::Show { id, evidence } => show(&id, evidence),
        Notes::Make { id, template } => {
            let root = paths::data_dir()?;
            let mut library = open()?;
            recover(&mut library)?;
            if let Some(id) = &id {
                library.enqueue_notes(id, template.map(Template::from))?;
            }
            drop(library);
            match speech::run_notes(&root, id)? {
                Some(why) => Err(format!("the notes wait: {why}").into()),
                None => Ok(()),
            }
        }
        Notes::Setup { env_file, forget } => setup(env_file, forget),
        Notes::Check => check(),
        Notes::Edit { item: name, text } => {
            let item = item(&name)?;
            let text = Some(typed(&text.join(" "))?);
            open()?.edit_item(
                item,
                &Edit {
                    text,
                    ..Edit::default()
                },
            )?;
            println!("Changed {item}; it stays like this when the notes are made again");
            Ok(())
        }
        Notes::Remove { item: name } => {
            let item = item(&name)?;
            open()?.remove_item(item)?;
            println!("Removed {item}");
            Ok(())
        }
    }
}

fn setup(env_file: Option<PathBuf>, forget: bool) -> Result<()> {
    let root = paths::data_dir()?;
    if forget {
        work::forget_env_file(&root)?;
        println!("Forgotten. Variables in the environment still count.");
        return Ok(());
    }
    if let Some(path) = env_file
        && work::use_env_file(&root, &path)?
    {
        eprintln!(
            "warning: other users of this computer can read {}; `chmod 600` stops that",
            path.display()
        );
    }
    match &settings::load(&root)?.notes_env_file {
        Some(path) => println!("Settings are read from {}", path.display()),
        None if Config::is_set(None) => println!(
            "Set in the environment only. Background jobs may not see that; use --env-file."
        ),
        None => {
            println!("Not set up; see `notes setup --help`");
            return Ok(());
        }
    }
    println!("{WHERE_IT_GOES}");
    Ok(())
}

fn check() -> Result<()> {
    let seconds = work::check_server(&paths::data_dir()?)?;
    println!("The language model server works ({seconds:.1} s)");
    println!("{WHERE_IT_GOES}");
    Ok(())
}

fn heading(text: &str) {
    println!("\n{text}");
}

fn written(name: &str, text: Option<&Written>) {
    if let Some(w) = text {
        heading(&format!("{name}  [{}{}]", w.item, by_you(w.edited)));
        for line in w.text.lines() {
            println!("  {}", clean(line));
        }
    }
}

const fn by_you(edited: bool) -> &'static str {
    if edited { ", yours" } else { "" }
}

/// What the reader has to know about an item before believing it.
fn mark(s: &Stored) -> &'static str {
    match (s.edited, s.supported) {
        (true, _) => "  (yours)",
        (false, Some(false)) => "  UNSUPPORTED: not borne out by the transcript",
        (false, _) => "",
    }
}

fn details(s: &Stored) -> String {
    let mut out = String::new();
    if let Some(owner) = &s.owner {
        out += &format!("  {}", clean(owner));
    }
    if let Some(due) = &s.due {
        out += &format!("  due: {}", clean(due));
        if let Some(date) = &s.due_date {
            out += &format!(" ({date})");
        }
    }
    out
}

fn print_item(s: &Stored, evidence: bool) {
    let tick = match (s.kind, s.done) {
        (ItemKind::Action, true) => "[x] ",
        (ItemKind::Action, false) => "[ ] ",
        _ => "",
    };
    let time = match s.kind {
        ItemKind::Chapter => format!("{}  ", clock(s.start_ms)),
        ItemKind::Highlight => format!("{} to {}  ", clock(s.start_ms), clock(s.end_ms)),
        _ => String::new(),
    };
    println!(
        "  {:<5} {tick}{time}{}{}{}",
        s.item.to_string(),
        clean(&s.text),
        details(s),
        mark(s)
    );
    if evidence {
        for q in &s.quotes {
            match q.segment {
                Some(_) => println!(
                    "          {} {}: \"{}\"",
                    clock(q.start_ms),
                    clean(q.speaker.as_deref().unwrap_or("Unknown")),
                    clean(&q.quote)
                ),
                None => println!(
                    "          \"{}\" (the transcript was replaced since)",
                    clean(&q.quote)
                ),
            }
        }
    }
}

/// What to add to notes that wait without saying why: no server may be set up. Empty if there is nothing to add.
pub fn no_server(state: &str, error: &str) -> &'static str {
    let set = || {
        Config::is_set(None)
            || paths::data_dir()
                .ok()
                .and_then(|root| settings::load(&root).ok())
                .is_none_or(|s| s.notes_env_file.is_some())
    };
    if state == "queued" && error.is_empty() && !set() {
        ": no language model server is set up, see `notes setup --help`"
    } else {
        ""
    }
}

fn show(id: &str, evidence: bool) -> Result<()> {
    let library = open_to_read()?;
    let store = library.store();
    let meeting = store.show(id)?.meeting;
    let notes = store.notes(id)?;
    println!(
        "{}  ({}, {})",
        shown_title(meeting.title.as_deref()),
        meeting.created,
        notes.template.as_str()
    );
    if let Some(p) = store.notes_progress(id)?
        && p.state != "done"
    {
        let why = p
            .error
            .map_or(String::new(), |e| format!(": {}", clean(&e)));
        let server = no_server(&p.state, &why);
        println!("Notes are {}{why}{server}", p.state);
    }
    written(
        "Summary (written by the model from the items below, not checked itself)",
        notes.summary.as_ref(),
    );
    for (kind, name) in [
        (ItemKind::Decision, "Decisions"),
        (ItemKind::Action, "Actions"),
        (ItemKind::Question, "Open questions"),
        (ItemKind::Risk, "Risks"),
        (ItemKind::Point, "In detail"),
        (ItemKind::Highlight, "Highlights"),
        (ItemKind::Chapter, "Chapters (titles are not checked)"),
    ] {
        let items: Vec<_> = notes.items.iter().filter(|i| i.kind == kind).collect();
        if !items.is_empty() {
            heading(name);
            for s in items {
                print_item(s, evidence);
            }
        }
    }
    written("Keywords", notes.keywords.as_ref());
    written(
        "Message to the others (draft, not checked)",
        notes.follow_up.as_ref(),
    );
    let shares = talk_time(&store.notes_input(id)?.lines);
    if !shares.is_empty() {
        heading("Talk time");
        for s in shares {
            println!(
                "  {:<12} {}  {:>3.0} %  {}",
                clean(&s.speaker),
                clock(s.ms),
                s.share * 100.0,
                plural(s.turns, "turn")
            );
        }
    }
    Ok(())
}

pub fn title(id: &str, title: &str) -> Result<()> {
    open()?.set_title(id, &typed(title)?)?;
    println!("Changed");
    Ok(())
}

pub fn actions(args: Actions) -> Result<()> {
    let (name, edit) = match args.command {
        None => return list_actions(args.all, args.owner.as_deref()),
        Some(ActionCommand::Done { item }) => (
            item,
            Edit {
                done: Some(true),
                ..Edit::default()
            },
        ),
        Some(ActionCommand::Reopen { item }) => (
            item,
            Edit {
                done: Some(false),
                ..Edit::default()
            },
        ),
        Some(ActionCommand::Edit {
            item,
            text,
            owner,
            due,
        }) => {
            if text.is_none() && owner.is_none() && due.is_none() {
                return Err("say what to change: --text, --owner or --due".into());
            }
            let line = |t: String| clean(&t).trim().to_owned();
            (
                item,
                Edit {
                    text: text.map(|t| typed(&t)).transpose()?,
                    owner: owner.map(line),
                    due: due.map(line),
                    done: None,
                },
            )
        }
    };
    let item = item(&name)?;
    if !item.is_action() {
        return Err("this is not a task; tasks begin with \"a\"".into());
    }
    let mut library = open()?;
    library.edit_item(item, &edit)?;
    if let Some(a) = library
        .store()
        .actions()?
        .iter()
        .find(|a| a.item.item == item)
    {
        print_item(&a.item, false);
    }
    Ok(())
}

fn list_actions(all: bool, owner: Option<&str>) -> Result<()> {
    let library = open_to_read()?;
    let wanted = owner.map(str::to_lowercase);
    let mut meeting = String::new();
    for a in library.store().actions()? {
        let of = a.item.owner.as_deref().unwrap_or_default().to_lowercase();
        if (a.item.done && !all) || wanted.as_ref().is_some_and(|w| *w != of) {
            continue;
        }
        if a.meeting_id != meeting {
            println!(
                "{}{}  {}  {}",
                if meeting.is_empty() { "" } else { "\n" },
                a.created,
                shown_title(a.title.as_deref()),
                a.meeting_id
            );
            meeting.clone_from(&a.meeting_id);
        }
        print_item(&a.item, false);
    }
    if meeting.is_empty() {
        println!("No tasks");
    }
    Ok(())
}

fn print_answer(a: &SavedAnswer) {
    for line in a.answer.lines() {
        println!("{}", clean(line));
    }
    for c in &a.citations {
        println!(
            "  - {} {} {}: \"{}\"  [{} {}]",
            c.created,
            c.start_ms.map_or("(replaced)".into(), clock),
            clean(c.speaker.as_deref().unwrap_or("Unknown")),
            clean(&c.quote),
            shown_title(c.title.as_deref()),
            c.meeting_id
        );
    }
}

pub fn ask(args: &Ask) -> Result<()> {
    if args.saved {
        let library = open_to_read()?;
        let all = library.store().answers()?;
        if all.is_empty() {
            println!("No answers yet");
        }
        for a in all {
            println!("{}  {}", a.asked, clean(&a.question));
            print_answer(&a);
            println!();
        }
        return Ok(());
    }
    let question = typed(&args.question.join(" "))?;
    if question.chars().count() > 1_000 {
        return Err("the question is too long".into());
    }
    let model = work::client(&paths::data_dir()?)?;
    if io::stderr().is_terminal() {
        eprintln!("Searching the transcripts...");
    }
    match ew_core::ask(
        &paths::data_dir()?,
        &model,
        &question,
        args.meeting.as_deref(),
    )? {
        Some(answer) => print_answer(&answer),
        None => println!("Not found in the transcripts"),
    }
    Ok(())
}

pub fn clip(args: &Clip) -> Result<()> {
    let library = open_to_read()?;
    let id = library.store().show(&args.id)?.meeting.id;
    let dir = library.store().meeting_dir(&id)?;
    drop(library);
    let tracks: &[Track] = match args.track {
        TrackArg::Both => &[Track::Mic, Track::Remote],
        TrackArg::Mic => &[Track::Mic],
        TrackArg::Remote => &[Track::Remote],
    };
    for warning in sound::export(&dir, args.from, args.to, tracks, &args.out)? {
        eprintln!("warning: {warning}");
    }
    println!("Saved {}", args.out.display());
    println!("Deleting the meeting does not delete this file.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        for (text, ms) in [
            ("5", 5_000),
            ("90", 90_000),
            ("1:05", 65_000),
            ("1:00:01", 3_601_000),
        ] {
            assert_eq!(time(text), Ok(ms));
        }
        for text in ["", ":", "1:60", "-1", "1:2:3:4", "x", "1.5", "99999999"] {
            assert!(time(text).is_err(), "{text}");
        }
    }
}
