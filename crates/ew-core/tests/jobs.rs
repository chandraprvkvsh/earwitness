//! The job runner with a shell script in place of the worker. No model and no sound is needed.

use ew_core::jobs::{End, NotesWorker, Settings, Summary, run};
use ew_core::thermal::Reading;
use ew_core::{Library, Scope};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

/// Takes the locks a worker takes, plans three chunks, and writes a line of text for each one it is given.
/// $FAKE/slow makes it wait before each chunk, $FAKE/die-at-N makes it kill itself once before chunk N.
const WORKER: &str = r#"#!/bin/bash
FAKE=$(dirname "$0")
# As flock(1), which macOS does not have. The lock stays with the descriptor of this shell.
lock() { perl -MFcntl=:flock -e 'open(my $f, $ARGV[0] == 9 ? ">&=" : "<&=", $ARGV[0]) || die; flock($f, '"$2"') || die' "$1" || exit 1; }
read -r request
echo $$ >>"$FAKE/pids"
echo "$request" >>"$FAKE/requests"
meeting=$(sed 's/.*"meeting":"\([^"]*\)".*/\1/' <<<"$request")
exec 8<"$meeting" 9>"$meeting/../../worker.lock"
lock 9 LOCK_EX; lock 8 LOCK_SH
[ -f "$FAKE/warn" ] && echo '{"report":"warning","message":"part 1, mic: cannot read it"}'
case "$request" in
  *'"stage":"plan"'*)
    c() { echo "{\"track\":\"$1\",\"part\":1,\"part_start_ms\":0,\"who\":$2,\"start_ms\":$3,\"end_ms\":$4}"; }
    echo "{\"report\":\"plan\",\"chunks\":[$(c remote '{"remote":1}' 0 900),$(c mic '"you"' 1000 1900),$(c mic '"you"' 2000 2900)]}" ;;
  *)
    for i in 0 1 2; do
      grep -q "\[$i,{" <<<"$request" || continue
      [ -f "$FAKE/slow" ] && sleep 0.7
      if [ -f "$FAKE/die-at-$i" ]; then rm "$FAKE/die-at-$i"; kill -9 $$; fi
      echo "{\"report\":\"text\",\"index\":$i,\"text\":\"piece number $i\",\"flags\":[],\"avg_logprob\":-0.1}"
    done ;;
esac
echo '{"report":"done"}'
"#;

/// Makes a decision out of the first segment, once $FAKE/up is there.
const NOTES: &str = r#"#!/bin/bash
FAKE=$(dirname "$0")
# As flock(1), which macOS does not have. The lock stays with the descriptor of this shell.
lock() { perl -MFcntl=:flock -e 'open(my $f, $ARGV[0] == 9 ? ">&=" : "<&=", $ARGV[0]) || die; flock($f, '"$2"') || die' "$1" || exit 1; }
read -r request
echo $$ >>"$FAKE/pids"
echo "$request" >>"$FAKE/requests"
echo "key=$LOCAL_LLM_API_KEY" >>"$FAKE/keys"
meeting=$(sed 's/.*"meeting":"\([^"]*\)".*/\1/' <<<"$request")
exec 8<"$meeting" 9>"$meeting/../../worker.lock"
lock 9 LOCK_EX; lock 8 LOCK_SH
[ -f "$FAKE/slow-notes" ] && sleep 5
if [ -f "$FAKE/up" ]; then
  segment=$(sed 's/.*"lines":\[{"segment":\([0-9]*\),.*/\1/' <<<"$request")
  echo "{\"report\":\"notes\",\"notes\":{\"title\":\"A title\",\"summary\":\"S\",\"follow_up\":\"\",\"keywords\":[],\"items\":[{\"kind\":\"decision\",\"text\":\"D\",\"supported\":true,\"cites\":[{\"segment\":$segment,\"quote\":\"piece number 0\"}],\"owner\":null,\"due\":null,\"due_date\":null,\"done\":false,\"start_ms\":0,\"end_ms\":0}]}}"
else
  echo '{"report":"unavailable","message":"the server is down"}'
fi
echo '{"report":"done"}'
"#;

struct Rig {
    tmp: tempfile::TempDir,
    id: String,
    dir: PathBuf,
}

impl Rig {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("data");
        let (id, dir) = ew_core::prepare(&root, Some("test"), false).unwrap();
        fs::create_dir_all(dir.join("parts/001")).unwrap();
        fs::write(dir.join("parts/001/mic.flac"), b"sound").unwrap();
        fs::create_dir(tmp.path().join("fake")).unwrap();
        let worker = tmp.path().join("fake/worker");
        fs::write(&worker, WORKER).unwrap();
        fs::set_permissions(worker, fs::Permissions::from_mode(0o755)).unwrap();
        let rig = Self { tmp, id, dir };
        rig.library().recover(None).unwrap();
        rig
    }

    fn root(&self) -> PathBuf {
        self.tmp.path().join("data")
    }

    fn library(&self) -> Library {
        Library::open(&self.root()).unwrap()
    }

    fn flag(&self, name: &str) {
        fs::write(self.tmp.path().join("fake").join(name), b"").unwrap();
    }

    fn run(
        &self,
        recording: &mut dyn FnMut() -> bool,
        temperature: &mut dyn FnMut() -> Reading,
    ) -> (Summary, Vec<String>) {
        let mut said = Vec::new();
        let summary = run(Settings {
            root: self.root(),
            planner: self.tmp.path().join("fake/worker"),
            worker: self.tmp.path().join("fake/worker"),
            speech: true,
            notes: None,
            gpu: None,
            threads: 2,
            only: None,
            recording,
            temperature,
            say: &mut |line| said.push(line.to_owned()),
        })
        .unwrap();
        (summary, said)
    }

    fn simple(&self) -> Summary {
        self.run(&mut || false, &mut || Reading::Degrees(50)).0
    }

    fn texts(&self) -> Vec<String> {
        let library = self.library();
        let all = library.store().transcript(&self.id).unwrap();
        all.into_iter().map(|s| s.text).collect()
    }

    fn state(&self) -> String {
        self.library().store().show(&self.id).unwrap().meeting.state
    }

    fn last_worker(&self) -> Option<String> {
        let pids = fs::read_to_string(self.tmp.path().join("fake/pids")).ok()?;
        pids.lines().last().map(str::to_owned)
    }

    fn no_worker_is_left(&self) {
        let pid = self.last_worker().unwrap();
        assert!(process_state(&pid).is_none(), "{pid} is still there");
    }
}

/// What `ps` says about a process, such as `T` for a stopped one. `None` if it is gone.
fn process_state(pid: &str) -> Option<String> {
    let out = Command::new("ps").args(["-o", "stat=", "-p", pid]).output();
    let state = String::from_utf8(out.unwrap().stdout).unwrap();
    Some(state.trim().to_owned()).filter(|s| !s.is_empty())
}

/// Wait for something that must happen, without hanging if it never does.
fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let begun = Instant::now();
    while !done() {
        assert!(begun.elapsed() < Duration::from_secs(10), "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

const ALL: [&str; 3] = ["piece number 0", "piece number 1", "piece number 2"];

#[test]
fn a_finished_recording_becomes_a_transcript() {
    let rig = Rig::new();
    let done = rig.simple();
    assert_eq!((done.end, done.finished.len()), (End::Idle, 1), "{done:?}");
    assert_eq!(
        (rig.texts(), rig.state().as_str()),
        (ALL.map(String::from).to_vec(), "ready")
    );
    // Nothing is done twice.
    assert!(rig.simple().finished.is_empty());
}

#[test]
fn what_a_worker_warns_of_is_in_the_activity_log() {
    let rig = Rig::new();
    rig.flag("warn");
    assert_eq!(rig.simple().finished.len(), 1);
    let filter = ew_core::Filter {
        kind: "problems".into(),
        limit: 10,
        ..Default::default()
    };
    let found = rig.library().store().events(&filter).unwrap();
    assert!(
        found
            .iter()
            .any(|e| e.meeting_id.as_deref() == Some(&rig.id)
                && e.detail.as_deref() == Some("part 1, mic: cannot read it")),
        "{found:?}"
    );
}

#[test]
fn a_killed_worker_is_replaced_and_no_segment_is_repeated() {
    let rig = Rig::new();
    for n in 0..3 {
        // More deaths than attempts are allowed, but each time something was achieved first.
        rig.flag(&format!("die-at-{n}"));
    }
    let done = rig.simple();
    assert_eq!(done.finished.len(), 1, "{done:?}");
    assert_eq!(rig.texts(), ALL);
}

#[test]
fn a_worker_that_never_gets_anywhere_is_given_up() {
    let rig = Rig::new();
    fs::write(rig.tmp.path().join("fake/worker"), "#!/bin/sh\nexit 1\n").unwrap();
    let done = rig.simple();
    assert_eq!((done.end, done.failed.len()), (End::Idle, 1), "{done:?}");
    assert_eq!(rig.state(), "failed");
}

#[test]
fn heat_pauses_the_worker_and_more_heat_stops_it() {
    let rig = Rig::new();
    rig.flag("slow");
    let begun = Instant::now();
    let mut stopped_in_time = false;
    let (done, said) = rig.run(&mut || false, &mut || {
        // Hot for a while in the middle of the work.
        match begun.elapsed().as_millis() {
            1500..4500 => {
                let stat = rig.last_worker().and_then(|pid| process_state(&pid));
                stopped_in_time |= stat.is_some_and(|s| s.starts_with('T'));
                Reading::Degrees(90)
            }
            _ => Reading::Degrees(60),
        }
    });
    assert!(stopped_in_time, "the process is really stopped");
    assert_eq!(done.finished.len(), 1, "{done:?}");
    let said = said.join("\n");
    assert!(
        said.contains("Paused: the processor is at 90 C") && said.contains("Going on"),
        "{said}"
    );
    assert_eq!(rig.texts(), ALL);

    let rig = Rig::new();
    rig.flag("slow");
    let begun = Instant::now();
    let (done, _) = rig.run(&mut || false, &mut || {
        Reading::Degrees(if begun.elapsed().as_millis() > 1500 {
            96
        } else {
            60
        })
    });
    assert_eq!(done.end, End::TooHot);
    rig.no_worker_is_left();
    assert_eq!(rig.state(), "queued");
    rig.simple();
    assert_eq!(rig.texts(), ALL);
}

#[test]
fn without_a_sensor_it_takes_one_thread_and_rests_between_pieces() {
    let rig = Rig::new();
    let begun = Instant::now();
    let (summary, _) = rig.run(&mut || false, &mut || Reading::Unknown);
    assert_eq!(
        (summary.end, rig.texts().len()),
        (End::Idle, 3),
        "{summary:?}"
    );
    assert!(
        begun.elapsed() >= Duration::from_secs(6),
        "{:?}",
        begun.elapsed()
    );
    let requests = fs::read_to_string(rig.tmp.path().join("fake/requests")).unwrap();
    assert!(
        requests.lines().all(|r| r.contains(r#""threads":1,"#)),
        "{requests}"
    );
}

#[test]
fn a_recording_comes_first() {
    let rig = Rig::new();
    let (done, _) = rig.run(&mut || true, &mut || Reading::Degrees(50));
    assert_eq!(done.end, End::Recording);
    assert_eq!(rig.last_worker(), None, "not even started");
    rig.flag("slow");
    let begun = Instant::now();
    let (done, _) = rig.run(&mut || begun.elapsed().as_millis() > 1200, &mut || {
        Reading::Degrees(50)
    });
    assert_eq!(done.end, End::Recording);
    rig.no_worker_is_left();
    assert_eq!(rig.state(), "queued");
}

#[test]
fn only_one_runner_works_at_a_time() {
    let rig = Rig::new();
    let _other = ew_types::paths::try_lock(&rig.root().join("runner.lock"))
        .unwrap()
        .unwrap();
    assert_eq!(rig.simple().end, End::Busy);
}

#[test]
fn deleting_stops_the_worker_and_nothing_comes_back() {
    for scope in [Scope::Everything, Scope::Audio, Scope::Video] {
        let rig = Rig::new();
        rig.flag("slow");
        std::thread::scope(|threads| {
            let runner = threads.spawn(|| rig.simple());
            // Until a worker reads the sound.
            wait_until("no worker holds the meeting", || {
                rig.last_worker().is_some() && ew_types::paths::meeting_held(&rig.dir).unwrap()
            });
            std::thread::sleep(Duration::from_millis(900));
            rig.library().delete(&rig.id, scope, None).unwrap();
            let done = runner.join().unwrap();
            assert_eq!(done.end, End::Idle);
            // The picture is not needed, so the work goes on after it is gone.
            assert_eq!(
                done.finished.len(),
                usize::from(scope == Scope::Video),
                "{scope:?}"
            );
        });
        rig.no_worker_is_left();
        match scope {
            Scope::Everything => {
                assert!(!rig.dir.exists());
                assert!(rig.library().store().list().unwrap().is_empty());
            }
            Scope::Video => assert_eq!(rig.texts(), ALL),
            _ => {
                assert!(!rig.dir.join("parts/001/mic.flac").exists());
                assert_eq!(rig.state(), "ready");
                assert!(rig.texts().len() < 3);
            }
        }
    }
}

#[test]
fn a_killed_runner_is_followed_by_another() {
    // The runner is this test's child, so that it can be killed. See `runner_process` below.
    let rig = Rig::new();
    rig.flag("slow");
    let mut runner = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "runner_process"])
        .env("RIG_ROOT", rig.tmp.path())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let begun = Instant::now();
    while rig.texts().is_empty() {
        assert!(begun.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(50));
    }
    runner.kill().unwrap();
    runner.wait().unwrap();
    // The next runner does not repeat what was stored.
    let done = rig.simple();
    assert_eq!(done.finished.len(), 1, "{done:?}");
    assert_eq!(rig.texts(), ALL);
}

#[test]
#[ignore = "helper process of another test"]
fn runner_process() {
    let base = PathBuf::from(std::env::var_os("RIG_ROOT").unwrap());
    run(Settings {
        root: base.join("data"),
        planner: base.join("fake/worker"),
        worker: base.join("fake/worker"),
        speech: true,
        notes: None,
        gpu: None,
        threads: 2,
        only: None,
        recording: &mut || false,
        temperature: &mut || Reading::Degrees(50),
        say: &mut |_| {},
    })
    .unwrap();
}

/// As [`Rig::run`], with a program for the notes.
fn run_notes(rig: &Rig, recording: &mut dyn FnMut() -> bool) -> Summary {
    let fake = rig.tmp.path().join("fake");
    let program = fake.join("notes");
    if !program.exists() {
        fs::write(&program, NOTES).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    }
    run(Settings {
        root: rig.root(),
        planner: fake.join("worker"),
        worker: fake.join("worker"),
        speech: true,
        notes: Some(NotesWorker {
            program,
            env_file: Some("/the/env/file".into()),
        }),
        gpu: None,
        threads: 2,
        only: None,
        recording,
        temperature: &mut || Reading::Degrees(50),
        say: &mut |_| {},
    })
    .unwrap()
}

fn notes_state(rig: &Rig) -> (String, Option<String>) {
    let p = rig.library().store().notes_progress(&rig.id).unwrap();
    p.map(|p| (p.state, p.error)).unwrap()
}

#[test]
fn notes_wait_while_the_server_is_down_and_are_made_when_it_is_back() {
    let rig = Rig::new();
    for _ in 0..4 {
        let done = run_notes(&rig, &mut || false);
        assert_eq!((done.end, done.failed.len()), (End::Idle, 0), "{done:?}");
        assert_eq!(done.notes_wait.as_deref(), Some("the server is down"));
        // The transcript does not wait.
        assert_eq!((rig.state().as_str(), rig.texts().len()), ("ready", 3));
        assert_eq!(
            notes_state(&rig),
            ("queued".into(), Some("the server is down".into()))
        );
    }
    rig.flag("up");
    let done = run_notes(&rig, &mut || false);
    assert_eq!(done.notes_wait, None, "{done:?}");
    assert_eq!(notes_state(&rig), ("done".into(), None));
    let library = rig.library();
    let notes = library.store().notes(&rig.id).unwrap();
    assert_eq!(
        (notes.items[0].text.as_str(), notes.items[0].supported),
        ("D", Some(true))
    );
    let requests = fs::read_to_string(rig.tmp.path().join("fake/requests")).unwrap();
    assert!(requests.contains("/the/env/file") && requests.contains(r#""speaker":"Speaker 1""#));
}

#[test]
fn a_recording_or_a_deletion_ends_the_making_of_notes_at_once() {
    let rig = Rig::new();
    rig.simple();
    rig.flag("slow-notes");
    let begun = Instant::now();
    let done = run_notes(&rig, &mut || begun.elapsed().as_millis() > 1000);
    assert_eq!(done.end, End::Recording);
    rig.no_worker_is_left();
    assert_eq!(
        (notes_state(&rig).0.as_str(), rig.state().as_str()),
        ("queued", "ready")
    );
    assert!(begun.elapsed() < Duration::from_secs(4));

    let before = rig.last_worker();
    std::thread::scope(|threads| {
        let runner = threads.spawn(|| run_notes(&rig, &mut || false));
        wait_until("no notes worker holds the meeting", || {
            rig.last_worker() != before && ew_types::paths::meeting_held(&rig.dir).unwrap()
        });
        rig.library()
            .delete(&rig.id, Scope::Everything, None)
            .unwrap();
        rig.no_worker_is_left();
        assert!(runner.join().unwrap().failed.is_empty());
    });
    assert!(rig.library().store().list().unwrap().is_empty());
}
