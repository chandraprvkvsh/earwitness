//! Running jobs: one worker process at a time, never while a meeting is recorded, and only while the computer is
//! cool enough. The worker sends results; this process stores each one at once, together with the progress.

use crate::thermal::{self, Advice};
use crate::{Category, Level, Library, NewEvent, Result};
use ew_store::{Can, Claim, Job, Text};
use ew_types::job::{Report, Request, Stage};
use ew_types::notes::{KEY_ENV, NotesInput};
use ew_types::paths;
use ew_types::plural;
use rustix::process::{Pid, Signal, kill_process};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_millis(100);
const LOOK: Duration = Duration::from_secs(1);

/// What is needed for [`Stage::Notes`].
#[derive(Debug, Clone)]
pub struct NotesWorker {
    pub program: PathBuf,
    /// Where the settings of the language model server are, if not in the environment.
    pub env_file: Option<PathBuf>,
}

/// What the runner needs to know from outside.
pub struct Settings<'a> {
    pub root: PathBuf,
    /// The program for [`Stage::Plan`].
    pub planner: PathBuf,
    /// The program for [`Stage::Text`].
    pub worker: PathBuf,
    /// Do speech jobs. Without it only notes are made.
    pub speech: bool,
    /// `None` leaves notes in the queue.
    pub notes: Option<NotesWorker>,
    /// Name or number of the GPU, or "cpu".
    pub gpu: Option<String>,
    pub threads: usize,
    /// Only this meeting.
    pub only: Option<String>,
    /// Whether a meeting is being recorded. Asked about once a second.
    pub recording: &'a mut dyn FnMut() -> bool,
    pub temperature: &'a mut dyn FnMut() -> thermal::Reading,
    /// Progress for the user.
    pub say: &'a mut dyn FnMut(&str),
}

/// Why the runner stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// Nothing is left to do.
    Idle,
    /// Another runner is at work.
    Busy,
    /// A recording runs. The end of the recording starts the jobs again.
    Recording,
    TooHot,
}

#[derive(Debug)]
pub struct Summary {
    pub end: End,
    pub finished: Vec<String>,
    /// Meeting and reason, for jobs that were given up.
    pub failed: Vec<(String, String)>,
    /// Why notes stay in the queue although they were tried.
    pub notes_wait: Option<String>,
}

enum Interrupt {
    Recording,
    TooHot,
    /// A deletion needs the worker gone.
    Deletion,
}

enum Outcome {
    Finished,
    /// The job was cancelled or its meeting is gone.
    Lost,
    Interrupted(Interrupt),
    /// The language model server cannot be used now.
    Unavailable(String),
    Failed(String),
}

/// A worker process that does not outlive this value.
struct Worker {
    child: Child,
    /// Closing it ends the worker.
    _stdin: ChildStdin,
    reports: Receiver<Report>,
    paused: bool,
}

impl Worker {
    fn start(path: &Path, request: &Request) -> io::Result<Self> {
        let mut command = Command::new(path);
        if request.stage != Stage::Notes {
            command.env_remove(KEY_ENV);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut stdin = child.stdin.take().expect("it is piped");
        let stdout = child.stdout.take().expect("it is piped");
        let (tx, reports) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                // A line torn by a crash is not a report.
                let Ok(report) = serde_json::from_str(&line) else {
                    continue;
                };
                if tx.send(report).is_err() {
                    break;
                }
            }
        });
        let mut line = serde_json::to_vec(request)?;
        line.push(b'\n');
        // If it died already, the missing reports will tell.
        let _ = stdin.write_all(&line).and_then(|()| stdin.flush());
        Ok(Self {
            child,
            _stdin: stdin,
            reports,
            paused: false,
        })
    }

    /// Freeze or continue the process. It keeps its memory and its place.
    fn pause(&mut self, pause: bool) {
        if pause != self.paused {
            let signal = if pause { Signal::STOP } else { Signal::CONT };
            // The child is not waited for yet, so its number cannot belong to another process.
            if let Some(pid) = Pid::from_raw(self.child.id() as i32) {
                let _ = kill_process(pid, signal);
            }
            self.paused = pause;
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // Also works on a paused process.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Run jobs until none is left or something more important happens.
pub fn run(mut s: Settings<'_>) -> Result<Summary> {
    let mut summary = Summary {
        end: End::Idle,
        finished: Vec::new(),
        failed: Vec::new(),
        notes_wait: None,
    };
    paths::create_private_dir(&s.root)?;
    let Some(_only_runner) = paths::try_lock(&s.root.join(paths::RUNNER_LOCK))? else {
        summary.end = End::Busy;
        return Ok(summary);
    };
    let mut first = true;
    loop {
        if (s.recording)() {
            summary.end = End::Recording;
            return Ok(summary);
        }
        // Waits while a deletion or another command uses the data directory.
        let mut library = Library::open(&s.root)?;
        if first {
            library.requeue_running()?;
            first = false;
        }
        library.enqueue_new()?;
        let can = Can {
            speech: s.speech,
            // What stopped one meeting would stop the others too.
            notes: s.notes.is_some() && summary.notes_wait.is_none(),
        };
        let Some(job) = library.next_job(s.only.as_deref(), can)? else {
            return Ok(summary);
        };
        let input = match (job.stage, &s.notes) {
            (Stage::Notes, Some(notes)) => Some(NotesInput {
                env_file: notes.env_file.clone(),
                ..library.notes_input(&job.meeting_id)?
            }),
            _ => None,
        };
        drop(library);
        let outcome = work(&mut s, &job, input);
        // Whatever happened, the worker is gone now.
        let outcome = outcome?;
        let mut library = Library::open(&s.root)?;
        match outcome {
            Outcome::Finished if job.stage == Stage::Notes => {
                (s.say)(&format!("{}: notes are made", job.meeting_id));
            }
            Outcome::Unavailable(why) => {
                library.postpone_job(&job, &why)?;
                (s.say)(&format!("{}: notes wait: {why}", job.meeting_id));
                summary.notes_wait = Some(why);
            }
            Outcome::Finished => {
                if library.store().show(&job.meeting_id)?.meeting.state == "ready" {
                    (s.say)(&format!("{}: ready", job.meeting_id));
                    summary.finished.push(job.meeting_id);
                }
            }
            Outcome::Lost => (s.say)(&format!("{}: cancelled", job.meeting_id)),
            Outcome::Failed(error) => {
                (s.say)(&format!("{}: {error}", job.meeting_id));
                if library.fail_job(&job, &error)? {
                    summary.failed.push((job.meeting_id, error));
                }
            }
            Outcome::Interrupted(why) => {
                library.release_job(&job)?;
                summary.end = match why {
                    Interrupt::Recording => End::Recording,
                    Interrupt::TooHot => End::TooHot,
                    Interrupt::Deletion => continue,
                };
                return Ok(summary);
            }
        }
    }
}

/// Looks around while a worker runs, without delaying its reports.
struct Watch {
    looked: Option<Instant>,
    paused: bool,
    /// The last thing the computer said about its heat.
    reading: thermal::Reading,
}

impl Watch {
    /// Whether the work must end. Pauses and continues the worker as needed.
    fn look(
        &mut self,
        s: &mut Settings<'_>,
        worker: Option<&mut Worker>,
    ) -> Result<Option<Interrupt>> {
        if paths::try_lock(&s.root.join(paths::STOP_LOCK))?.is_none() {
            return Ok(Some(Interrupt::Deletion));
        }
        if self.looked.is_some_and(|t| t.elapsed() < LOOK) {
            return Ok(None);
        }
        self.looked = Some(Instant::now());
        if (s.recording)() {
            return Ok(Some(Interrupt::Recording));
        }
        let temperature = (s.temperature)();
        self.reading = temperature;
        let pause = match thermal::advise(temperature, self.paused) {
            Advice::Stop => return Ok(Some(Interrupt::TooHot)),
            Advice::Pause => true,
            Advice::Work => false,
        };
        if pause != self.paused {
            let t = match temperature {
                thermal::Reading::Degrees(t) => format!("{t} C"),
                thermal::Reading::SpeedLimit(limit) => format!("{limit} % speed"),
                thermal::Reading::Unknown => "an unknown temperature".into(),
            };
            (s.say)(&if pause {
                format!("Paused: the processor is at {t}")
            } else {
                format!("Going on: the processor is at {t}")
            });
            self.paused = pause;
        }
        if let Some(worker) = worker {
            worker.pause(pause);
        }
        Ok(None)
    }
}

fn work(s: &mut Settings<'_>, job: &Job, notes: Option<NotesInput>) -> Result<Outcome> {
    let mut watch = Watch {
        looked: None,
        paused: false,
        reading: thermal::Reading::Unknown,
    };
    // Do not even begin while it is hot.
    loop {
        if let Some(why) = watch.look(s, None)? {
            return Ok(Outcome::Interrupted(why));
        }
        if !watch.paused {
            break;
        }
        std::thread::sleep(TICK);
    }
    let request = Request {
        stage: job.stage,
        meeting: ew_store::meeting_dir(&s.root, &job.meeting_id)?,
        models: s.root.join(ew_types::paths::MODELS),
        threads: thermal::threads(watch.reading, s.threads).clamp(1, 4),
        gpu: s.gpu.clone(),
        language: job.language,
        chunks: job
            .chunks
            .iter()
            .cloned()
            .enumerate()
            .skip(job.done)
            .collect(),
        notes,
    };
    (s.say)(&match job.stage {
        Stage::Plan => format!("{}: finding speech and speakers", job.meeting_id),
        Stage::Text => format!(
            "{}: transcribing, {} of {} left",
            job.meeting_id,
            job.chunks.len() - job.done,
            plural(job.chunks.len(), "piece")
        ),
        Stage::Notes => format!("{}: making notes", job.meeting_id),
    });
    if watch.reading == thermal::Reading::Unknown && job.stage != Stage::Notes {
        (s.say)("No temperature reading: one thread, with a rest after each piece");
    }
    let program = match job.stage {
        Stage::Plan => &s.planner,
        Stage::Text => &s.worker,
        Stage::Notes => match &s.notes {
            Some(notes) => &notes.program,
            None => return Ok(Outcome::Unavailable("notes are not set up".into())),
        },
    };
    let mut worker = match Worker::start(program, &request) {
        Ok(worker) => worker,
        Err(e) => {
            return Ok(Outcome::Failed(format!(
                "cannot start {}: {e}",
                program.display()
            )));
        }
    };
    let mut piece_begun = Instant::now();
    loop {
        let report = match worker.reports.recv_timeout(TICK) {
            Ok(report) => Some(report),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => {
                let status = worker.child.wait()?;
                return Ok(Outcome::Failed(format!(
                    "the worker ended early ({status})"
                )));
            }
        };
        // The notes worker only waits for an answer. Freezing it would cool nothing and break the connection.
        let pausable = (job.stage != Stage::Notes).then_some(&mut worker);
        if let Some(why) = watch.look(s, pausable)? {
            return Ok(Outcome::Interrupted(why));
        }
        let Some(report) = report else { continue };
        let piece = matches!(report, Report::Text { .. });
        let stored = match report {
            Report::Device { name } => {
                (s.say)(&format!("Using {name}"));
                continue;
            }
            Report::Warning { message } => {
                (s.say)(&format!("Warning: {message}"));
                // The window shows no output, and the meeting may well end as "ready" without a part of its sound.
                store(s, &mut |l| {
                    l.log(&NewEvent {
                        category: Category::Transcription,
                        level: Level::Warning,
                        meeting: Some(&job.meeting_id),
                        message: "Part of the recording could not be read",
                        detail: Some(&message),
                    })
                    .map(|()| Claim::Ours)
                })?
            }
            Report::Failed { message } => return Ok(Outcome::Failed(message)),
            Report::Unavailable { message } if job.stage == Stage::Notes => {
                return Ok(Outcome::Unavailable(message));
            }
            Report::Notes { notes } if job.stage == Stage::Notes => {
                store(s, &mut |l| l.save_notes(job, &notes))?
            }
            Report::Plan { chunks } if job.stage == Stage::Plan => {
                store(s, &mut |l| l.save_plan(job, &chunks))?
            }
            Report::Text {
                index,
                text,
                flags,
                avg_logprob,
            } if job.stage == Stage::Text => {
                let text = Text {
                    text,
                    flags,
                    avg_logprob,
                };
                store(s, &mut |l| l.save_text(job, index, &text))?
            }
            Report::Done if job.stage == Stage::Text => {
                let done = store(s, &mut |l| l.finish_job(job))?;
                return Ok(match done {
                    Ok(Claim::Ours) => Outcome::Finished,
                    Ok(Claim::Lost) => Outcome::Lost,
                    Err(why) => Outcome::Interrupted(why),
                });
            }
            // The plan or the notes were stored when they arrived.
            Report::Done => return Ok(Outcome::Finished),
            // Not what it was: it may hold what was said.
            _ => {
                return Ok(Outcome::Failed(
                    "the worker sent an unexpected report".into(),
                ));
            }
        };
        match stored {
            Ok(Claim::Ours) => {}
            Ok(Claim::Lost) => return Ok(Outcome::Lost),
            Err(why) => return Ok(Outcome::Interrupted(why)),
        }
        if piece {
            if let Some(rest) = thermal::rest(watch.reading, piece_begun.elapsed()) {
                // Frozen, so that the next piece does not begin. Everything else is still looked at.
                worker.pause(true);
                let begun = Instant::now();
                while begun.elapsed() < rest {
                    if let Some(why) = watch.look(s, None)? {
                        return Ok(Outcome::Interrupted(why));
                    }
                    std::thread::sleep(TICK);
                }
                worker.pause(watch.paused);
            }
            piece_begun = Instant::now();
        }
    }
}

/// Store a result as soon as the data directory is free. A deletion that holds it may be waiting for the worker, so
/// this must not wait without looking.
fn store(
    s: &Settings<'_>,
    what: &mut dyn FnMut(&mut Library) -> Result<Claim>,
) -> Result<std::result::Result<Claim, Interrupt>> {
    loop {
        if let Some(mut library) = Library::try_open(&s.root)? {
            return Ok(Ok(what(&mut library)?));
        }
        if paths::try_lock(&s.root.join(paths::STOP_LOCK))?.is_none() {
            return Ok(Err(Interrupt::Deletion));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
