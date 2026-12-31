//! What every worker process does around its stage.
//!
//! It reads one request line from standard input and writes reports to standard output. It writes nothing to the
//! meeting or the database. Standard input stays open for as long as the runner lives; when it closes, or the
//! runner dies, the worker ends at once. It holds the meeting meanwhile, so that a deletion waits for its end.

use crate::job::{Report, Request};
use crate::paths;
use rustix::process::{Signal, getpid, kill_process};
use std::error::Error;
use std::fs::File;
use std::io::{self, BufRead, Read, Write};
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

pub type Result<T> = std::result::Result<T, Box<dyn Error>>;
pub type Say<'a> = &'a mut dyn FnMut(Report) -> Result<()>;

/// Read the request, do the stage and report how it ended.
pub fn serve(stage: impl FnOnce(&Request, Say<'_>) -> Result<()>) -> ExitCode {
    let last = match work(stage) {
        Ok(()) => Report::Done,
        Err(e) => Report::Failed {
            message: e.to_string(),
        },
    };
    let failed = last != Report::Done;
    if report(&last).is_err() || failed {
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn report(r: &Report) -> Result<()> {
    let mut line = serde_json::to_vec(r)?;
    line.push(b'\n');
    let mut out = io::stdout().lock();
    out.write_all(&line)?;
    out.flush()?;
    Ok(())
}

fn work(stage: impl FnOnce(&Request, Say<'_>) -> Result<()>) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        use rustix::process::{
            DumpableBehavior, set_dumpable_behavior, set_parent_process_death_signal,
        };
        // Also ends a paused worker, which could not see its input close.
        set_parent_process_death_signal(Some(Signal::KILL))?;
        // A crash must not write what was said into a core file. A limit of zero does not stop the crash
        // reporters of some systems.
        set_dumpable_behavior(DumpableBehavior::NotDumpable)?;
    }
    rustix::process::nice(19)?;

    let mut line = String::new();
    io::stdin().lock().read_line(&mut line)?;
    let mut request: Request = serde_json::from_str(&line)?;
    request.threads = request.threads.clamp(1, 4);
    std::thread::spawn(|| {
        let _ = io::stdin().lock().read_to_end(&mut Vec::new());
        // No cleaning up: a GPU library may be in the middle of something.
        let _ = kill_process(getpid(), Signal::KILL);
    });

    let _only_one = only_worker(&request.meeting)?;
    let _meeting = paths::hold_meeting(&request.meeting)?;
    stage(&request, &mut |r| report(&r))
}

/// The lock that says that a worker is alive. The one before may need a moment to die.
fn only_worker(meeting: &Path) -> Result<File> {
    let root = meeting
        .parent()
        .and_then(Path::parent)
        .ok_or("not a meeting directory")?;
    let begun = Instant::now();
    loop {
        if let Some(lock) = paths::try_lock(&root.join(paths::WORKER_LOCK))? {
            return Ok(lock);
        }
        if begun.elapsed() > Duration::from_secs(10) {
            return Err("another worker is running".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
