//! Making text and notes: which programs and models it needs, running it here or in the background.

use crate::jobs::{self, End, NotesWorker};
use crate::recording::{self, Result, advice};
use crate::settings;
use crate::supervisor;
use crate::thermal;
use crate::units;
use crate::{Can, Library, program};
use ew_intel::{Client, Config, Form, Model};
use ew_types::brand::{DATA_DIR_ENV, JOBS_UNIT, NAME, RETRY_UNIT};
use ew_types::job::Gpu;
use ew_types::paths;
use std::fs::File;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{self, Stdio};
use std::time::Duration;

/// Two threads are enough next to a GPU and keep the processor cool. The worker never takes more than four.
pub const THREADS: u8 = 2;

/// The program that does background work. It is the command line, also when the app asks for the work.
pub(crate) const RUNNER: &str = "earwitness-cli";

pub fn missing_models(root: &Path) -> Vec<String> {
    let dir = root.join(paths::MODELS);
    ew_models::all()
        .into_iter()
        .filter(|m| !m.present(&dir))
        .map(|m| m.name)
        .collect()
}

/// Whether a meeting is being recorded. Asking systemd is only needed if something points to a recording.
fn recording() -> bool {
    let pointer = paths::current_file().is_ok_and(|f| f.exists());
    // An unclear answer means a recorder without a pointer: leave it all the power.
    pointer && recording::live().map_or(true, |live| live.is_some())
}

/// Whether the user has set up a language model server.
pub fn notes_set_up(root: &Path) -> Result<bool> {
    Ok(Config::is_set(
        settings::load(root)?.notes_env_file.as_deref(),
    ))
}

/// The program that makes notes, if the user has set up a server for it.
pub fn notes_worker(root: &Path) -> Result<Option<NotesWorker>> {
    let env_file = settings::load(root)?.notes_env_file;
    if !Config::is_set(env_file.as_deref()) {
        return Ok(None);
    }
    match program("ew-notes") {
        Ok(program) => Ok(Some(NotesWorker { program, env_file })),
        // Transcripts can be made all the same.
        Err(e) => {
            // Not `eprintln!`: in background work this is a log that may be on a full disk.
            let _ = writeln!(std::io::stderr(), "warning: no notes are made: {e}");
            Ok(None)
        }
    }
}

/// What waits and could be done now.
pub fn waiting(library: &Library, speech: bool, notes: bool) -> Result<bool> {
    Ok(library.store().waiting(Can { speech, notes })? > 0)
}

/// How a run ended, if nothing failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Done {
    Finished {
        /// Why notes had to stay in the queue.
        notes_wait: Option<String>,
    },
    /// Another process does the work.
    Elsewhere,
    /// A recording began. Its end starts the work again.
    Interrupted,
    /// The processor is too hot. Background work tries again; a command in a terminal has to be run again.
    TooHot,
}

/// Queue what has no job yet. A job that is left "running" by a process that is gone, such as after a restart of the
/// computer, waits again: only the runner holds its lock.
pub fn refill(library: &mut Library, root: &Path) -> Result<()> {
    if let Some(_no_runner) = paths::try_lock(&root.join(paths::RUNNER_LOCK))? {
        library.requeue_running()?;
    }
    library.enqueue_new()?;
    Ok(())
}

/// What to do in one run.
#[derive(Debug, Clone, Default)]
pub struct Run {
    pub only: Option<String>,
    /// For this run only.
    pub gpu: Option<String>,
    pub threads: Option<u8>,
    /// Without it only notes are made, which needs no speech models.
    pub speech: bool,
}

/// Do the jobs in this process.
pub fn run(root: &Path, what: Run, say: &mut dyn FnMut(&str)) -> Result<Done> {
    let missing = if what.speech {
        missing_models(root)
    } else {
        Vec::new()
    };
    if !missing.is_empty() {
        return Err(format!(
            "models are missing ({}); run `models pull`",
            missing.join(", ")
        )
        .into());
    }
    // Once before the start also a recorder without a pointer is looked for.
    if recording::live().map_or(true, |live| live.is_some()) {
        return Err("a meeting is being recorded; its end starts the work".into());
    }
    // Notes can be made without them.
    let speech_program = |name| {
        if what.speech {
            program(name)
        } else {
            Ok(PathBuf::from(name))
        }
    };
    // Not for as long as this process: it may wait for hours to try the notes again.
    let _awake = supervisor::Awake::hold();
    let summary = jobs::run(jobs::Settings {
        root: root.to_owned(),
        planner: speech_program("ew-planner")?,
        worker: speech_program("ew-worker")?,
        speech: what.speech,
        notes: notes_worker(root)?,
        gpu: match what.gpu {
            Some(gpu) => Some(gpu),
            None => settings::load(root)?.gpu,
        },
        threads: what.threads.unwrap_or(THREADS).into(),
        only: what.only,
        recording: &mut recording,
        temperature: &mut thermal::read,
        say,
    })
    .map_err(|e| advice(root, &e))?;
    match summary.end {
        End::Idle if summary.failed.is_empty() => Ok(Done::Finished {
            notes_wait: summary.notes_wait,
        }),
        End::Idle => Err(format!("{} of the meetings failed", summary.failed.len()).into()),
        End::Busy => Ok(Done::Elsewhere),
        End::Recording => Ok(Done::Interrupted),
        End::TooHot => Ok(Done::TooHot),
    }
}

/// What the job unit runs: everything that waits, and a timer if something is to be tried again afterwards.
pub fn work(root: &Path, say: &mut dyn FnMut(&str)) -> Result<Done> {
    let (done, again) = work_once(root, say)?;
    if units::systemd() {
        retry_later(root, again);
    }
    done
}

/// Held in the data directory by the process that waits to try again.
const RETRY_LOCK: &str = "retry.lock";
const RETRY_PAUSE: Duration = Duration::from_secs(15 * 60);
/// Debug builds take the pause of [`work_alone`] from this, in milliseconds, so that trying again can be tested.
const RETRY_PAUSE_ENV: &str = "EARWITNESS_RETRY_PAUSE_MS";

fn retry_pause() -> Duration {
    let set = std::env::var(RETRY_PAUSE_ENV)
        .ok()
        .filter(|_| cfg!(debug_assertions))
        .and_then(|ms| ms.parse().ok());
    set.map_or(RETRY_PAUSE, Duration::from_millis)
}

/// The same without systemd: this process leaves its parent, and stays while notes wait for the server or the
/// computer is too hot. After a restart of the computer the next recording or opening the app starts it again.
pub fn work_alone(root: &Path, say: &mut dyn FnMut(&str)) -> Result<Done> {
    let _ = rustix::process::setsid();
    let _ = rustix::process::nice(19);
    rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o077));
    let mut waiting = None;
    loop {
        let (done, again) = work_once(root, say)?;
        if !again {
            return done;
        }
        if waiting.is_none() {
            waiting = paths::try_lock(&root.join(RETRY_LOCK))?;
        }
        // Another process waits already.
        if waiting.is_none() {
            return done;
        }
        std::thread::sleep(retry_pause());
    }
}

/// Everything that waits, and whether to try again: notes still wait, the heat stopped the work, or another process
/// does it.
fn work_once(root: &Path, say: &mut dyn FnMut(&str)) -> Result<(Result<Done>, bool)> {
    let open = || Library::open(root).map_err(|e| advice(root, &e));
    let mut library = open()?;
    refill(&mut library, root)?;
    // Missing speech models must not hold up notes, which do not need them.
    let speech = waiting(&library, true, false)?
        && (missing_models(root).is_empty() || !waiting(&library, false, true)?);
    drop(library);
    let done = run(
        root,
        Run {
            speech,
            ..Run::default()
        },
        say,
    );
    let library = open()?;
    let notes = waiting(&library, false, true)? && notes_worker(root)?.is_some();
    // The other one may stop for the heat, and a command in a terminal does not try again.
    let elsewhere = matches!(done, Ok(Done::Elsewhere)) && library.store().unfinished()?;
    drop(library);
    let hot = matches!(done, Ok(Done::TooHot));
    if hot {
        say("Stopped: the processor is too hot. Nothing is lost.");
    }
    Ok((done, notes || hot || elsewhere))
}

/// A timer of systemd that runs the jobs every quarter of an hour, there only while notes wait for the server. If
/// it is there already, starting it fails, which is as good.
fn retry_later(root: &Path, wanted: bool) {
    const PAUSE: &str = "15min";
    let mut command;
    if wanted {
        let Ok(runner) = program(RUNNER) else {
            return;
        };
        command = background(root, RETRY_UNIT);
        command
            .arg(format!("--on-active={PAUSE}"))
            .arg(format!("--on-unit-inactive={PAUSE}"))
            .arg("--")
            .arg(runner)
            .arg("work");
    } else {
        command = process::Command::new("systemctl");
        command.args(["--user", "--quiet", "stop"]);
        command.arg(format!("{RETRY_UNIT}.timer"));
    }
    let _ = quiet(&mut command).status();
}

fn quiet(command: &mut process::Command) -> &mut process::Command {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
}

/// `systemd-run` for our work, without the program. Never put settings of the language model server here: everyone
/// on this computer can read the arguments of a program.
fn background(root: &Path, unit: &str) -> process::Command {
    let mut command = process::Command::new("systemd-run");
    command
        .args(["--user", "--quiet", "--collect", "--expand-environment=no"])
        .arg(format!("--unit={unit}"))
        .arg(format!("--description={NAME} transcription"))
        .args(["--property=Nice=19", "--property=UMask=0077"])
        .arg(format!("--setenv={DATA_DIR_ENV}={}", root.display()));
    command
}

/// What came of asking for background work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kick {
    Started,
    /// It did not start. It may be running already, and then it takes the new jobs next.
    NotStarted,
    /// Nothing can be made before the models are here.
    NoModels,
}

/// Do the waiting jobs in the background. Called when a recording has ended or the user queued something. `notes`:
/// notes wait, which can be made without the speech models.
pub fn start_in_background(root: &Path, notes: bool) -> Kick {
    if !notes && !missing_models(root).is_empty() {
        return Kick::NoModels;
    }
    let Ok(runner) = program(RUNNER) else {
        return Kick::NotStarted;
    };
    let started = if units::systemd() {
        let mut command = background(root, JOBS_UNIT);
        command.arg("--").arg(runner).arg("work");
        quiet(&mut command).status().is_ok_and(|s| s.success())
    } else {
        // No systemd: a child, which goes on when the app is closed.
        alone(
            &runner,
            root,
            supervisor::open_log("work").map(|(_, log)| log),
        )
    };
    if started {
        Kick::Started
    } else {
        Kick::NotStarted
    }
}

/// A child of our own for the work. What it says goes to a file: there is no journal of systemd to keep it, and
/// why nothing was transcribed would be lost.
fn alone(runner: &Path, root: &Path, log: Result<File>) -> bool {
    let mut command = process::Command::new(runner);
    command.args(["work", "--alone"]).env(DATA_DIR_ENV, root);
    quiet(&mut command);
    // Without a log the work is done all the same.
    if let Ok((out, err)) = log.and_then(|log| Ok((log.try_clone()?, log))) {
        command.stdout(out).stderr(err);
    }
    match command.spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
            true
        }
        Err(_) => false,
    }
}

/// The devices that the speech model can run on.
pub fn devices() -> Result<Vec<Gpu>> {
    let out = process::Command::new(program("ew-worker")?)
        .arg("devices")
        .stderr(Stdio::null())
        .output()?;
    if !out.status.success() {
        return Err(format!("the worker could not list the GPUs ({})", out.status).into());
    }
    Ok(serde_json::from_slice(&out.stdout)?)
}

/// Remember which device to use: a name or number from `all`, "cpu" or "auto".
pub fn use_gpu(root: &Path, all: &[Gpu], wanted: &str) -> Result<()> {
    let mut settings = settings::load(root)?;
    settings.gpu = match wanted {
        "auto" => None,
        "cpu" => Some("cpu".into()),
        wanted => Some(
            all.iter()
                .find(|g| g.name == wanted || g.number.to_string() == wanted)
                .ok_or("there is no such GPU")?
                .name
                .clone(),
        ),
    };
    settings::save(root, &settings)
}

/// Take the settings of the language model server from this file. Only its path is kept. Returns whether other users
/// of this computer can read it.
pub fn use_env_file(root: &Path, path: &Path) -> Result<bool> {
    let path = path
        .canonicalize()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let open_to_others = path.metadata()?.permissions().mode() & 0o077 != 0;
    // Before it is kept: is all there, and is the server where it may be?
    Client::new(&Config::load(Some(&path))?)?;
    let mut settings = settings::load(root)?;
    settings.notes_env_file = Some(path);
    settings::save(root, &settings)?;
    Ok(open_to_others)
}

pub fn forget_env_file(root: &Path) -> Result<()> {
    let mut settings = settings::load(root)?;
    settings.notes_env_file = None;
    settings::save(root, &settings)
}

/// The language model that the user has set up.
pub fn client(root: &Path) -> Result<Client> {
    let env_file = settings::load(root)?.notes_env_file;
    if !Config::is_set(env_file.as_deref()) {
        return Err("no language model server is set up; see `notes setup --help`".into());
    }
    Ok(Client::new(&Config::load(env_file.as_deref())?)?)
}

/// Send the server a test sentence, nothing from a meeting. Returns how many seconds it took.
pub fn check_server(root: &Path) -> Result<f64> {
    let begun = std::time::Instant::now();
    let answer = client(root)?.fill(&Form {
        name: "test",
        system: "Answer with JSON only.",
        user: "Set ok to true.",
        schema: serde_json::json!({
            "type": "object", "properties": {"ok": {"type": "boolean"}}, "required": ["ok"],
            "additionalProperties": false,
        }),
        max_tokens: 50,
    })?;
    if answer["ok"] != true {
        return Err("the server answers, but not as asked; another model may do better".into());
    }
    Ok(begun.elapsed().as_secs_f64())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_that_a_restart_cut_off_waits_again() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("data");
        let (_, dir) = crate::prepare(&root, None, false).unwrap();
        std::fs::create_dir_all(dir.join("parts/001")).unwrap();
        std::fs::write(dir.join("parts/001/mic.flac"), b"sound").unwrap();
        let mut library = Library::open(&root).unwrap();
        library.recover(None).unwrap();
        refill(&mut library, &root).unwrap();
        let can = Can {
            speech: true,
            notes: true,
        };
        assert!(library.next_job(None, can).unwrap().is_some());
        // While its runner lives, the job is its own.
        let runner = paths::try_lock(&root.join(paths::RUNNER_LOCK)).unwrap();
        refill(&mut library, &root).unwrap();
        assert!(!waiting(&library, true, false).unwrap());
        // The computer is switched off: the lock goes, the job stays "running".
        drop(runner);
        refill(&mut library, &root).unwrap();
        assert!(waiting(&library, true, false).unwrap());
    }

    #[test]
    fn what_background_work_says_is_kept_where_systemd_is_not_there() {
        let dir = tempfile::tempdir().unwrap();
        let runner = dir.path().join("runner");
        std::fs::write(
            &runner,
            "#!/bin/sh\necho \"$1 $2\"\necho 'error: models are missing' >&2\n",
        )
        .unwrap();
        std::fs::set_permissions(&runner, std::fs::Permissions::from_mode(0o700)).unwrap();
        let log = dir.path().join("work.log");
        assert!(alone(&runner, dir.path(), Ok(File::create(&log).unwrap())));
        let said = || std::fs::read_to_string(&log).unwrap_or_default();
        for _ in 0..200 {
            if said().contains("missing") {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(said(), "work --alone\nerror: models are missing\n");
    }
}
