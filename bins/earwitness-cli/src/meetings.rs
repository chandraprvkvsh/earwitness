//! `list`, `search`, `show` and `delete`.

use crate::notes;
use clap::{Args, ValueEnum};
use ew_core::recording::{self, Result};
use ew_core::{Library, Meeting, Scope, clean};
use ew_types::job::Flag;
use ew_types::plural;

#[derive(Clone, Copy, ValueEnum)]
pub enum ScopeArg {
    /// Screen recordings only
    Video,
    /// Sound only
    Audio,
    /// All media; the transcript is kept
    AudioVideo,
    /// The whole meeting
    Everything,
}

#[derive(Args)]
pub struct Delete {
    /// Full meeting id, as `list` shows it
    id: String,
    #[arg(long, value_enum)]
    scope: ScopeArg,
    /// Really delete; this cannot be undone
    #[arg(long)]
    yes: bool,
}

#[derive(Args)]
pub struct Show {
    /// Full meeting id, as `list` shows it
    id: String,
    /// Print what was said
    #[arg(long)]
    transcript: bool,
    /// Hindi in Latin letters
    #[arg(long, requires = "transcript")]
    roman: bool,
    /// Also what the microphone heard from the loudspeakers, which the remote side has anyway
    #[arg(long, requires = "transcript")]
    all: bool,
    #[arg(long, requires = "transcript")]
    json: bool,
}

pub fn title(t: Option<&str>) -> String {
    t.map_or_else(|| "(untitled)".into(), clean)
}

fn length(m: &Meeting) -> String {
    m.duration_s
        .map_or_else(|| "?".into(), |s| format!("{}:{:02}", s / 60, s % 60))
}

fn size(bytes: u64) -> String {
    format!("{} KB", bytes.div_ceil(1024))
}

pub fn open() -> Result<Library> {
    let root = ew_types::paths::data_dir()?;
    Ok(Library::open(&root).map_err(|e| recording::advice(&root, &e))?)
}

/// Finish what a crash may have left, and say which meeting is being recorded.
pub fn recover(library: &mut Library) -> Result<Option<String>> {
    // Only after the lock is held, so that a recording that is just starting is seen.
    let live = recording::live()?;
    for (id, error) in library.recover(live.as_deref())?.errors {
        eprintln!("warning: meeting {id}: {error}");
    }
    Ok(live)
}

/// For commands that only read: they work even when nothing may be recovered.
pub fn open_to_read() -> Result<Library> {
    let mut library = open()?;
    if let Err(e) = recover(&mut library) {
        eprintln!("warning: {e}");
    }
    Ok(library)
}

pub fn list() -> Result<()> {
    let library = open_to_read()?;
    for m in library.store().list()? {
        println!(
            "{}  {}  {:>7}  {:<11}  {}",
            m.id,
            m.created,
            length(&m),
            m.state,
            title(m.title.as_deref())
        );
    }
    Ok(())
}

pub fn search(words: &[String]) -> Result<()> {
    let library = open_to_read()?;
    let hits = library.store().search(&words.join(" "), 100)?;
    if hits.is_empty() {
        println!("Nothing found");
    }
    for hit in hits {
        println!(
            "{}  {}  [{}] {}",
            hit.meeting_id,
            title(hit.title.as_deref()),
            hit.source,
            clean(&hit.text)
        );
    }
    Ok(())
}

pub fn show(args: &Show) -> Result<()> {
    let library = open_to_read()?;
    let found = library.store().show(&args.id)?;
    if args.transcript {
        return transcript(&library, args);
    }
    let m = &found.meeting;
    println!("{}", title(m.title.as_deref()));
    println!("  id: {}", m.id);
    println!("  recorded: {}, length {}", m.created, length(m));
    println!("  state: {}", m.state);
    if let Some(p) = library.store().progress(&args.id)? {
        let pieces = match (p.state.as_str(), p.stage.as_str()) {
            ("done", _) | (_, "plan") => String::new(),
            _ => format!(", {} of {}", p.done, plural(p.chunks, "piece")),
        };
        let error = p
            .error
            .map_or(String::new(), |e| format!(": {}", clean(&e)));
        println!("  transcription: {}{pieces}{error}", p.state);
    }
    if let Some(p) = library.store().notes_progress(&args.id)? {
        let error = p
            .error
            .map_or(String::new(), |e| format!(": {}", clean(&e)));
        let why = notes::no_server(&p.state, &error);
        println!("  notes: {}{error}{why}", p.state);
    }
    println!(
        "  transcript segments: {}, lines of notes: {}",
        found.segments, found.notes
    );
    println!("  files: {}", size(m.bytes));
    for f in &found.files {
        println!("    {} ({})", clean(&f.path), size(f.bytes));
    }
    Ok(())
}

fn transcript(library: &Library, args: &Show) -> Result<()> {
    let mut left_out = 0;
    for s in library.store().transcript(&args.id)? {
        let bleed = s.flags.contains(&Flag::Bleed);
        if args.json {
            let flags: Vec<_> = s.flags.iter().map(|f| f.as_str()).collect();
            println!(
                "{}",
                serde_json::json!({
                    "start_ms": s.start_ms, "end_ms": s.end_ms, "track": s.track, "speaker": s.speaker,
                    "text": s.text, "text_roman": s.text_roman, "flags": flags,
                })
            );
            continue;
        }
        if bleed && !args.all {
            left_out += 1;
            continue;
        }
        let text = match &s.text_roman {
            Some(roman) if args.roman => roman,
            _ => &s.text,
        };
        let doubts: Vec<_> = s.flags.iter().filter_map(|f| doubt(*f)).collect();
        let doubts = if doubts.is_empty() {
            String::new()
        } else {
            format!("  [{}]", doubts.join("; "))
        };
        let t = s.start_ms / 1000;
        println!(
            "{}:{:02}:{:02}  {}: {}{doubts}",
            t / 3600,
            t / 60 % 60,
            t % 60,
            clean(s.speaker.as_deref().unwrap_or("Loudspeaker")),
            clean(text)
        );
    }
    if left_out > 0 {
        println!(
            "({} from the loudspeakers left out; --all shows them)",
            plural(left_out, "repeat")
        );
    }
    Ok(())
}

const fn doubt(flag: Flag) -> Option<&'static str> {
    match flag {
        Flag::Bleed => None,
        Flag::PossibleBleed => Some("may be the loudspeakers"),
        Flag::Loop => Some("the model got stuck, words may be missing"),
        Flag::Incomplete => Some("the end may be missing"),
        Flag::Script => Some("may be a translation"),
        Flag::LowConfidence => Some("unsure"),
    }
}

const fn what(scope: ScopeArg) -> &'static str {
    match scope {
        ScopeArg::Video => "screen recording",
        ScopeArg::Audio => "sound",
        ScopeArg::AudioVideo => "sound or screen recording",
        ScopeArg::Everything => "data",
    }
}

pub fn delete(args: &Delete) -> Result<()> {
    let scope = match args.scope {
        ScopeArg::Video => Scope::Video,
        ScopeArg::Audio => Scope::Audio,
        ScopeArg::AudioVideo => Scope::AudioVideo,
        ScopeArg::Everything => Scope::Everything,
    };
    let mut library = open()?;
    let live = recover(&mut library)?;
    let m = library.store().show(&args.id)?.meeting;
    if !args.yes {
        return Err(format!(
            "this would delete ({}) of \"{}\" from {}; add --yes to do it",
            scope.as_str(),
            title(m.title.as_deref()),
            m.created
        )
        .into());
    }
    if !library.delete(&m.id, scope, live.as_deref())? {
        println!(
            "Nothing to delete: the meeting has no {}.",
            what(args.scope)
        );
        return Ok(());
    }
    if scope == Scope::Everything {
        recording::forget(&m.id)?;
    }
    println!("Deleted ({}). Close any open player.", scope.as_str());
    println!("Not covered: exports, backups, snapshots and blocks that an SSD still holds.");
    Ok(())
}
