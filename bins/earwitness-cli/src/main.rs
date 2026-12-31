//! Command-line interface: record meetings, then find, show and delete them.

mod meetings;
mod notes;
mod notice;
mod record;
mod speech;

use clap::{Parser, Subcommand};
use std::ffi::OsString;
use std::io::{self, Write};
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = ew_types::brand::SLUG, version, about = "Local-first meeting recorder")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Record a meeting
    #[command(subcommand)]
    Record(record::Command),
    /// List meetings, newest first
    List,
    /// Find meetings by whole words in titles, transcripts and notes
    Search {
        #[arg(required = true)]
        words: Vec<String>,
    },
    /// Show one meeting, or its transcript
    Show(meetings::Show),
    /// Turn finished recordings into text. This also happens by itself after `record stop`
    Transcribe(speech::Transcribe),
    /// Titles, summaries, decisions and tasks, made with a language model of your choice
    #[command(subcommand)]
    Notes(notes::Notes),
    /// Give a meeting a title of your own, which is never replaced
    Title {
        /// Full meeting id
        id: String,
        #[arg(required = true)]
        title: Vec<String>,
    },
    /// Tasks from all meetings
    Actions(notes::Actions),
    /// Ask a question about one meeting or all. The answer cites what was said
    Ask(notes::Ask),
    /// Save a stretch of a meeting's sound as a WAV file
    Clip(notes::Clip),
    /// The models that make text from speech
    #[command(subcommand)]
    Models(speech::Models),
    /// Show the GPUs and choose one
    Gpu {
        #[command(subcommand)]
        command: Option<speech::GpuCommand>,
    },
    /// Check that everything needed is in place
    Doctor,
    #[command(hide = true)]
    Work {
        /// Leave the process that started this, and stay while notes wait
        #[arg(long)]
        alone: bool,
    },
    /// Keep a recorder running, where systemd does not
    #[command(hide = true)]
    Supervise {
        source: Source,
        id: String,
        #[arg(last = true)]
        args: Vec<OsString>,
    },
    #[command(hide = true)]
    Key,
    /// Delete a meeting or some of its media
    Delete(meetings::Delete),
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum Source {
    Audio,
    Video,
}

impl From<Source> for ew_types::Source {
    fn from(source: Source) -> Self {
        match source {
            Source::Audio => Self::Audio,
            Source::Video => Self::Video,
        }
    }
}

fn main() -> ExitCode {
    let result = match Cli::parse().command {
        Command::Record(command) => record::run(command),
        Command::List => meetings::list(),
        Command::Search { words } => meetings::search(&words),
        Command::Show(args) => meetings::show(&args),
        Command::Transcribe(args) => speech::transcribe(args),
        Command::Notes(command) => notes::notes(command),
        Command::Title { id, title } => notes::title(&id, &title.join(" ")),
        Command::Actions(args) => notes::actions(args),
        Command::Ask(args) => notes::ask(&args),
        Command::Clip(args) => notes::clip(&args),
        Command::Models(command) => speech::models(&command),
        Command::Gpu { command } => speech::gpu(command.as_ref()),
        Command::Doctor => speech::doctor(),
        Command::Work { alone } => speech::work(alone),
        Command::Supervise { source, id, args } => {
            ew_core::supervisor::run(source.into(), &id, &args)
        }
        Command::Key => speech::key(),
        Command::Delete(args) => meetings::delete(&args),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            // This may be a log on a full disk: then nobody can be told.
            let _ = writeln!(io::stderr(), "error: {e}");
            ExitCode::FAILURE
        }
    }
}
