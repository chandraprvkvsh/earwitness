//! `transcribe`, `models`, `gpu`, `doctor`, and the hidden `work` that the job unit runs.

use crate::meetings;
use clap::{Args, Subcommand, ValueEnum};
use ew_core::health::{self, Fix};
use ew_core::recording::Result;
use ew_core::thermal::{self, Reading};
use ew_core::work::{self, Done, Kick, Run, THREADS, notes_worker, waiting};
use ew_core::{models as ew_models, settings};
use ew_types::brand::SLUG;
use ew_types::job::Language;
use ew_types::paths;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, ValueEnum)]
pub enum LanguageArg {
    /// Hindi and English mixed
    Hinglish,
    Hindi,
    English,
}

impl From<LanguageArg> for Language {
    fn from(l: LanguageArg) -> Self {
        match l {
            LanguageArg::Hinglish => Self::Hinglish,
            LanguageArg::Hindi => Self::Hindi,
            LanguageArg::English => Self::English,
        }
    }
}

#[derive(Args)]
pub struct Transcribe {
    /// Full meeting id. Without it, every meeting that waits is done
    id: Option<String>,
    /// What is spoken; Hinglish unless set
    #[arg(long, value_enum, requires = "id")]
    language: Option<LanguageArg>,
    /// Replace the transcript that is there
    #[arg(long, requires = "id")]
    again: bool,
    /// GPU for this run only: a name or number from `gpu`, or "cpu", which is slow and hot
    #[arg(long)]
    gpu: Option<String>,
    #[arg(long, default_value_t = THREADS, value_parser = clap::value_parser!(u8).range(1..=4))]
    threads: u8,
}

#[derive(Subcommand)]
pub enum Models {
    /// Show the models, their size and licence, and whether they are here
    List,
    /// Download the models that are missing, check them, and convert the speech model
    Pull {
        /// Do not ask
        #[arg(long)]
        yes: bool,
        /// Take the files from this directory instead of the internet
        #[arg(long)]
        from: Option<PathBuf>,
        /// Only this one; repeatable
        #[arg(long = "model")]
        models: Vec<String>,
    },
}

#[derive(Subcommand)]
pub enum GpuCommand {
    /// Always use this one: a name or number from the list, "cpu", or "auto"
    Use { gpu: String },
}

/// Make the notes that wait, of one meeting or of all. Needs no speech models. Returns why they still wait.
pub fn run_notes(root: &Path, only: Option<String>) -> Result<Option<String>> {
    if notes_worker(root)?.is_none() {
        return Ok(Some(
            "no language model server is set up, or a program is missing; see `notes setup --help` and `doctor`"
                .into(),
        ));
    }
    run(
        root,
        Run {
            only,
            ..Run::default()
        },
    )
}

/// Do the jobs. Returns why notes had to stay in the queue.
fn run(root: &Path, what: Run) -> Result<Option<String>> {
    if what.speech {
        warn_without_temperature();
    }
    tell(work::run(root, what, &mut say)?)
}

/// `println!` would end the process if the line cannot be written, and background work writes to a log that can be
/// on a full disk.
fn say(line: &str) {
    let _ = writeln!(io::stdout(), "{line}");
}

fn warn_without_temperature() {
    if thermal::read() == Reading::Unknown {
        let _ = writeln!(
            io::stderr(),
            "warning: this computer does not tell its temperature; working slowly, but nothing can stop the work \
             when it is hot"
        );
    }
}

fn tell(done: Done) -> Result<Option<String>> {
    match done {
        Done::Finished { notes_wait } => return Ok(notes_wait),
        Done::Elsewhere => say("The work is being done by another process; see `list`."),
        Done::Interrupted => {
            say("Interrupted by a recording. The end of the recording starts the work again.");
        }
        Done::TooHot => {
            return Err(
                "stopped: the processor is too hot. Nothing is lost; run `transcribe` when it is cool"
                    .into(),
            );
        }
    }
    Ok(None)
}

pub fn transcribe(args: Transcribe) -> Result<()> {
    let root = paths::data_dir()?;
    let mut library = meetings::open()?;
    meetings::recover(&mut library)?;
    if let Some(id) = &args.id {
        library.enqueue(id, args.language.map(Language::from), args.again)?;
    }
    library.enqueue_new()?;
    let speech = waiting(&library, true, false)?;
    let notes = waiting(&library, false, true)?;
    drop(library);
    if !speech {
        println!("Nothing to transcribe");
        if !notes || notes_worker(&root)?.is_none() {
            return Ok(());
        }
    }
    if let Some(why) = run(
        &root,
        Run {
            only: args.id,
            gpu: args.gpu,
            threads: Some(args.threads),
            speech,
        },
    )? {
        println!("The transcripts are ready, but notes wait: {why}. `notes make` tries again.");
    }
    Ok(())
}

/// What the job unit runs.
pub fn work(alone: bool) -> Result<()> {
    warn_without_temperature();
    let root = paths::data_dir()?;
    let run = if alone { work::work_alone } else { work::work };
    tell(run(&root, &mut say)?).map(|_| ())
}

/// Do the waiting jobs in the background. Called when a recording has ended.
pub fn start_in_background(root: &Path) {
    match work::start_in_background(root, false) {
        Kick::NoModels => {
            println!("Not transcribed yet: run `models pull` once, then `transcribe`.");
        }
        Kick::Started => {
            println!("Transcribing in the background; `show` tells how far it is.");
        }
        Kick::NotStarted => {
            println!("If `list` does not show \"ready\" after a while, run `transcribe`.");
        }
    }
}

fn mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1e6)
}

pub fn models(command: &Models) -> Result<()> {
    let root = paths::data_dir()?;
    let dir = root.join(paths::MODELS);
    match command {
        Models::List => {
            for m in ew_models::all() {
                describe(&m);
                println!(
                    "  {}",
                    if m.present(&dir) {
                        "here"
                    } else {
                        "not here; run `models pull`"
                    }
                );
            }
            Ok(())
        }
        Models::Pull { yes, from, models } => {
            for name in models {
                ew_models::find(name)?;
            }
            let wanted: Vec<_> = ew_models::all()
                .into_iter()
                .filter(|m| models.is_empty() || models.contains(&m.name))
                .filter(|m| m.verify(&dir).is_err())
                .collect();
            if wanted.is_empty() {
                println!("All here, SHA-256 checked");
                return Ok(());
            }
            wanted.iter().for_each(describe);
            let total = wanted.iter().map(ew_models::Model::download_bytes).sum();
            match from {
                Some(from) => println!("From {}, {} in all", from.display(), mb(total)),
                None => println!(
                    "To download: {} in all. Nothing is sent but the requests.",
                    mb(total)
                ),
            }
            if !yes && !confirm()? {
                return Err("nothing was downloaded".into());
            }
            let from = match from {
                Some(dir) => ew_models::From::Directory(dir),
                None => ew_models::From::Internet,
            };
            for m in wanted {
                m.pull(&dir, &from, &mut |what| println!("{}: {what}", m.name))?;
            }
            Ok(())
        }
    }
}

fn describe(m: &ew_models::Model) {
    println!("{}: {}", m.name, m.purpose);
    let made = if m.result.is_some() {
        format!(", {} after conversion", mb(m.used_bytes()))
    } else {
        String::new()
    };
    println!(
        "  licence {}, download {}{made}",
        m.licence,
        mb(m.download_bytes())
    );
    println!("  {}", m.page);
}

fn confirm() -> Result<bool> {
    if !io::stdin().is_terminal() {
        return Err("add --yes to download without a question".into());
    }
    print!("Download? [y/N] ");
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(matches!(answer.trim(), "y" | "Y" | "yes"))
}

pub fn gpu(command: Option<&GpuCommand>) -> Result<()> {
    let root = paths::data_dir()?;
    let all = work::devices()?;
    if let Some(GpuCommand::Use { gpu }) = command {
        work::use_gpu(&root, &all, gpu)?;
    }
    for g in &all {
        println!(
            "{}  {}  ({} of {} MB free)",
            g.number, g.name, g.free_mb, g.total_mb
        );
    }
    if all.is_empty() {
        println!("No GPU that this build can use");
    }
    println!(
        "Used: {}",
        settings::load(&root)?
            .gpu
            .as_deref()
            .unwrap_or("auto (the only one that is not part of the processor)")
    );
    Ok(())
}

/// Check everything that has to be in place. Changes nothing.
pub fn doctor() -> Result<()> {
    let checks = health::checks(&paths::data_dir()?, true);
    for c in &checks {
        println!(
            "{}  {}: {}{}",
            if c.ok { "ok     " } else { "PROBLEM" },
            c.what,
            c.detail,
            match c.fix {
                Some(Fix::PullModels) => "; run `models pull`",
                Some(Fix::CheckServer) => "; `notes check` tries it",
                Some(Fix::SetUpServer) => "; see `notes setup --help`",
                None => "",
            }
        );
    }
    let problems = checks.iter().filter(|c| !c.ok).count();
    if problems > 0 {
        return Err(format!("{SLUG} may not work fully; problems: {problems}").into());
    }
    Ok(())
}

/// For `bench/`: each line of standard input in the spelling-independent form that search uses.
pub fn key() -> Result<()> {
    for line in io::stdin().lines() {
        println!("{}", ew_core::roman::key(&ew_core::roman::normal(&line?)));
    }
    Ok(())
}
