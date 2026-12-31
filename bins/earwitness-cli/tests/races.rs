//! `record` commands against stand-ins for systemctl, systemd-run and the recorder. Nothing here records.
//!
//! macOS has no systemd: there the same races run against our own supervisor, and the stand-in recorder writes the
//! lines that the stand-ins for systemd write on Linux.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const SYSTEMCTL: &str = r#"#!/bin/sh
shift
case "$1" in
  show)
    if [ "$3" = ActiveState ]; then
      if [ -f "$FAKE/units/$4" ]; then echo active; else echo inactive; fi
    else
      cat "$FAKE/units/$4" 2>/dev/null
    fi ;;
  stop)
    shift
    echo "stop $*" >>"$FAKE/log"
    for u in "$@"; do rm -f "$FAKE/units/$u"; done ;;
esac
exit 0
"#;

const SYSTEMD_RUN: &str = r#"#!/bin/sh
for a in "$@"; do
  case "$a" in
    --unit=*) unit=${a#--unit=} ;;
    --description=*) description=${a#--description=} ;;
  esac
done
echo "run $unit" >>"$FAKE/log"
[ -e "$EARWITNESS_DATA_DIR/earwitness.db" ] || echo "database untouched" >>"$FAKE/log"
# Held until the test releases the launch.
if [ -f "$FAKE/hold-launch" ]; then
  i=0
  until [ -f "$FAKE/launch" ]; do
    [ -d "$FAKE" ] && [ $i -lt 2400 ] || exit 1
    sleep 0.05; i=$((i+1))
  done
fi
# Someone else's unit appears under this name.
if [ -f "$FAKE/taken" ]; then echo "someone else" >"$FAKE/units/$unit"; exit 1; fi
[ -f "$FAKE/units/$unit" ] && exit 1
echo "$description" >"$FAKE/units/$unit"
# Ours was created but did not become ready.
[ -f "$FAKE/not-ready" ] && exit 1
exit 0
"#;

const RECORDER: &str = r#"#!/bin/sh
if [ "$1" != recover ]; then
  unit=earwitness-$1
  trap 'echo "stop $unit.service" >>"$FAKE/log"; exit 0' TERM
  trap '' PIPE
  echo "run $unit" >>"$FAKE/log"
  [ -e "$EARWITNESS_DATA_DIR/earwitness.db" ] || echo "database untouched" >>"$FAKE/log"
  if [ -f "$FAKE/hold-launch" ]; then
    i=0
    until [ -f "$FAKE/launch" ]; do
      [ -d "$FAKE" ] && [ $i -lt 2400 ] || exit 1
      sleep 0.05; i=$((i+1))
    done
  fi
  [ -f "$FAKE/not-ready" ] && exit 1
  echo ready
  while :; do sleep 0.05; echo alive 2>/dev/null; done
fi
echo "recover $3" >>"$FAKE/log"
if [ -f "$FAKE/broken" ]; then
  echo "TrackFailed { .. }" >&2
  echo "ew-recorder: the disk is on fire" >&2
  exit 1
fi
if [ -f "$FAKE/slow" ]; then
  i=0
  until [ -f "$FAKE/go" ]; do
    [ -d "$FAKE" ] && [ $i -lt 2400 ] || exit 1
    sleep 0.05; i=$((i+1))
  done
fi
exit 0
"#;

/// Notes each notification in a line, and gives it the number 7.
const GDBUS: &str = r#"#!/bin/sh
echo "$*" >>"$FAKE/told"
echo "(uint32 7,)"
"#;

/// Stands in for the planner that the background work of macOS starts itself.
const PLANNER: &str = r#"#!/bin/sh
echo "run earwitness-jobs.service" >>"$FAKE/log"
exit 1
"#;

/// Whether the recorders are units of systemd here.
const SYSTEMD: bool = cfg!(target_os = "linux");

/// Only turns a hang into a failure. No test passes or fails by how fast the machine is. The gates of the
/// stand-ins give up later than this, after 2400 sleeps.
const HANG: Duration = Duration::from_secs(60);

/// Wait until `done`, for at most `HANG`.
fn until(mut done: impl FnMut() -> bool, what: impl Fn() -> String) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < HANG, "{}", what());
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct Rig {
    tmp: tempfile::TempDir,
}

impl Rig {
    fn new() -> Self {
        // On the same file system as the binary, so that a hard link to it can be made.
        let tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let rig = Self { tmp };
        for dir in ["bin", "fake/units", "run", "data"] {
            fs::create_dir_all(rig.path(dir)).unwrap();
        }
        fs::hard_link(
            env!("CARGO_BIN_EXE_earwitness-cli"),
            rig.path("bin/earwitness-cli"),
        )
        .unwrap();
        for (name, script) in [
            ("systemctl", SYSTEMCTL),
            ("systemd-run", SYSTEMD_RUN),
            ("ew-recorder", RECORDER),
            ("gdbus", GDBUS),
            ("ew-planner", PLANNER),
            ("ew-worker", PLANNER),
        ] {
            let path = rig.path("bin").join(name);
            fs::write(&path, script).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        rig
    }

    fn path(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(self.path("bin/earwitness-cli"));
        c.args(args)
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.path("bin").display()),
            )
            .env("FAKE", self.path("fake"))
            // Where macOS keeps the logs of the recorders.
            .env("HOME", self.path("home"))
            .env("EARWITNESS_DATA_DIR", self.path("data"))
            .env("XDG_RUNTIME_DIR", self.path("run"))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        c
    }

    fn run(&self, args: &[&str]) -> (bool, String) {
        finish(self.spawn(args))
    }

    fn spawn(&self, args: &[&str]) -> Child {
        self.command(args).spawn().unwrap()
    }

    fn flag(&self, name: &str) {
        fs::write(self.path("fake").join(name), b"").unwrap();
    }

    #[cfg(target_os = "linux")]
    fn unflag(&self, name: &str) {
        fs::remove_file(self.path("fake").join(name)).unwrap();
    }

    fn log(&self) -> String {
        fs::read_to_string(self.path("fake/log")).unwrap_or_default()
    }

    fn wait_for(&self, line: &str) {
        until(|| self.log().contains(line), || self.log());
    }

    fn pointer(&self) -> Option<String> {
        let text = fs::read_to_string(self.path("run/earwitness/current.json")).ok()?;
        let after = text.split("\"id\":\"").nth(1)?;
        Some(after.split('"').next()?.to_owned())
    }

    fn unit(&self) -> PathBuf {
        self.path("fake/units/earwitness-audio.service")
    }

    /// Whether the recorder for sound runs.
    fn recording(&self) -> bool {
        if SYSTEMD {
            return self.unit().exists();
        }
        self.lock("audio.recorder").is_none()
    }

    /// Take a lock of the supervisor, as a recorder of somebody else does. `None` if it is taken.
    fn lock(&self, name: &str) -> Option<fs::File> {
        let dir = self.path("run/earwitness");
        ew_types::paths::create_private_dir(&dir).unwrap();
        ew_types::paths::try_lock(&dir.join(name)).unwrap()
    }

    /// A recorder that runs although nothing points to its meeting. It runs until the value is dropped.
    fn stray_recorder(&self) -> Option<fs::File> {
        if SYSTEMD {
            fs::write(self.unit(), "unknown").unwrap();
            return None;
        }
        Some(self.lock("audio.recorder").unwrap())
    }

    /// The recorder is gone without anyone stopping the recording.
    fn lose_recorder(&self) {
        if SYSTEMD {
            fs::remove_file(self.unit()).unwrap();
            return;
        }
        // The supervisor first, or it starts another.
        for name in ["audio.supervisor", "audio.recorder"] {
            let text = fs::read_to_string(self.path("run/earwitness").join(name)).unwrap();
            let pid = text.lines().next().unwrap();
            let killed = Command::new("kill").args(["-KILL", pid]).status().unwrap();
            assert!(killed.success());
        }
        until(|| !self.recording(), || "still recording".into());
    }

    /// A meeting with sound and a screen recording that nothing has finished.
    fn old_meeting(&self) -> String {
        let (id, dir) = ew_core::prepare(&self.path("data"), None, true).unwrap();
        fs::create_dir_all(dir.join("parts/001")).unwrap();
        fs::write(dir.join("parts/001/screen.mp4"), b"picture").unwrap();
        id
    }
}

impl Drop for Rig {
    /// Without systemd the stand-in recorders are real processes, which must not be left behind.
    fn drop(&mut self) {
        if !SYSTEMD {
            let _ = self.command(&["record", "stop"]).output();
        }
    }
}

fn finish(child: Child) -> (bool, String) {
    let out = child.wait_with_output().unwrap();
    let text = [out.stdout, out.stderr].concat();
    (
        out.status.success(),
        String::from_utf8_lossy(&text).into_owned(),
    )
}

/// Finding 1.
#[test]
fn a_late_stop_leaves_the_pointer_of_the_next_recording() {
    let rig = Rig::new();
    let (ok, out) = rig.run(&["record", "start"]);
    assert!(ok, "{out}");
    let first = rig.pointer().unwrap();
    fs::create_dir_all(rig.path("data/meetings").join(&first).join("parts")).unwrap();
    rig.flag("slow");
    let stop = rig.spawn(&["record", "stop"]);
    rig.wait_for("recover ");
    let (ok, out) = rig.run(&["record", "start"]);
    assert!(ok, "{out}");
    let second = rig.pointer().unwrap();
    assert_ne!(first, second);
    rig.flag("go");
    let (ok, out) = finish(stop);
    assert!(ok, "{out}");
    assert_eq!(rig.pointer(), Some(second.clone()), "{out}");
    let (ok, out) = rig.run(&["delete", &second, "--scope", "everything", "--yes"]);
    assert!(!ok && out.contains("being recorded"), "{out}");
}

/// Finding 1.
#[test]
fn a_running_recorder_without_a_pointer_blocks_deletion_and_recovery() {
    let rig = Rig::new();
    let id = rig.old_meeting();
    let _stray = rig.stray_recorder();
    let (ok, out) = rig.run(&["delete", &id, "--scope", "everything", "--yes"]);
    assert!(!ok && rig.path("data/meetings").join(&id).exists(), "{out}");
    let (ok, out) = rig.run(&["record", "recover"]);
    assert!(!ok && !rig.log().contains("recover "), "{out}");
    let (_, out) = rig.run(&["list"]);
    assert!(!out.contains("interrupted"), "{out}");
}

/// Finding 2.
#[test]
fn a_second_start_does_not_stop_the_first() {
    let rig = Rig::new();
    rig.flag("hold-launch");
    let first = rig.spawn(&["record", "start"]);
    rig.wait_for("run ");
    let (ok, out) = rig.run(&["record", "start"]);
    assert!(!ok, "{out}");
    rig.flag("launch");
    let (ok, out) = finish(first);
    assert!(ok, "{out}");
    assert!(!rig.log().contains("stop "), "{}", rig.log());
    assert!(rig.recording() && rig.pointer().is_some());
}

/// Finding 2. Another recorder of systemd takes the name of the unit while ours is being started.
#[test]
#[cfg(target_os = "linux")]
fn a_failed_start_stops_only_its_own_unit() {
    let rig = Rig::new();
    rig.flag("taken");
    assert!(!rig.run(&["record", "start"]).0);
    assert!(!rig.log().contains("stop "), "{}", rig.log());
    assert!(rig.unit().exists() && rig.pointer().is_none());
    rig.unflag("taken");
    fs::remove_file(rig.unit()).unwrap();
    rig.flag("not-ready");
    assert!(!rig.run(&["record", "start"]).0);
    assert!(
        rig.log().contains("stop earwitness-audio.service\n"),
        "{}",
        rig.log()
    );
    assert!(!rig.unit().exists() && rig.pointer().is_none());
}

/// Finding 2 without systemd: another supervisor is there, and it is left alone.
#[test]
#[cfg(target_os = "macos")]
fn a_failed_start_leaves_another_supervisor_alone() {
    let rig = Rig::new();
    let other = rig.lock("audio.supervisor").unwrap();
    let (ok, out) = rig.run(&["record", "start"]);
    assert!(!ok && out.contains("did not start"), "{out}");
    assert!(rig.log().is_empty() && rig.pointer().is_none(), "{out}");
    drop(other);
    rig.flag("not-ready");
    assert!(!rig.run(&["record", "start"]).0);
    assert!(!rig.recording() && rig.pointer().is_none());
    // Told once, not started again and again.
    assert_eq!(rig.log().matches("run ").count(), 1, "{}", rig.log());
}

/// Finding 6. The database is left alone until the recorders run, so a busy one cannot delay them.
#[test]
fn a_busy_database_does_not_delay_the_launch() {
    let rig = Rig::new();
    // Opening the database creates it, so at the launch there must be none yet.
    let (ok, out) = rig.run(&["record", "start"]);
    assert!(ok, "{out}");
    assert!(rig.log().contains("database untouched"), "{}", rig.log());

    let rig = Rig::new();
    assert!(rig.run(&["list"]).0);
    let other = rusqlite::Connection::open(rig.path("data/earwitness.db")).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    let (ok, out) = rig.run(&["record", "start"]);
    assert!(ok, "{out}");
}

/// Finding 7.
#[test]
fn a_failed_playback_file_is_only_retried_on_request() {
    let rig = Rig::new();
    rig.old_meeting();
    let tries = |rig: &Rig| rig.log().matches("recover ").count();
    assert!(rig.run(&["record", "recover"]).0);
    assert_eq!(tries(&rig), 1);
    let (ok, out) = rig.run(&["record", "start"]);
    assert!(ok, "{out}");
    assert_eq!(tries(&rig), 1, "{out}");
    rig.lose_recorder();
    assert!(rig.run(&["record", "recover"]).0);
    assert!(tries(&rig) >= 2);
}

/// A broken database.
#[test]
fn stop_with_a_corrupt_database_gives_advice_that_works() {
    let rig = Rig::new();
    let (ok, out) = rig.run(&["record", "start"]);
    assert!(ok, "{out}");
    let db = rig.path("data/earwitness.db");
    for suffix in ["-wal", "-shm"] {
        let _ = fs::remove_file(rig.path("data").join(format!("earwitness.db{suffix}")));
    }
    fs::write(&db, vec![0x5a; 8192]).unwrap();
    let (ok, out) = rig.run(&["record", "stop"]);
    assert!(
        !ok && out.contains("move") && out.contains("earwitness.db"),
        "{out}"
    );
    fs::rename(&db, rig.path("data/damaged")).unwrap();
    let (ok, out) = rig.run(&["record", "recover"]);
    assert!(ok, "{out}");
    let (_, out) = rig.run(&["list"]);
    assert!(out.contains("queued"), "{out}");
}

/// The end of a recording starts the transcription, unless there are no models for it.
#[test]
fn stop_starts_the_jobs_when_the_models_are_here() {
    let rig = Rig::new();
    let record = || {
        let (ok, out) = rig.run(&["record", "start"]);
        assert!(ok, "{out}");
        let part = rig.path("data/meetings").join(rig.pointer().unwrap());
        fs::create_dir_all(part.join("parts/001")).unwrap();
        fs::write(part.join("parts/001/mic.flac"), b"sound").unwrap();
        let (ok, out) = rig.run(&["record", "stop"]);
        assert!(ok, "{out}");
        out
    };
    let out = record();
    assert!(out.contains("models pull"), "{out}");
    assert!(!rig.log().contains("run earwitness-jobs"), "{}", rig.log());

    let models = rig.path("data/models");
    fs::create_dir_all(&models).unwrap();
    for m in ew_core::models::all() {
        let file = fs::File::create(m.path(&models)).unwrap();
        file.set_len(m.used_bytes()).unwrap();
    }
    let out = record();
    assert!(out.contains("in the background"), "{out}");
    // Without systemd the work is a process of ours, which takes a moment to get to its planner.
    rig.wait_for("run earwitness-jobs");
    let log = rig.log();
    let (stopped, begun) = (log.rfind("stop "), log.find("run earwitness-jobs.service"));
    assert!(begun.is_some() && stopped < begun, "{log}");
}

#[test]
fn a_failed_recovery_says_why() {
    let rig = Rig::new();
    rig.old_meeting();
    rig.flag("broken");
    let (_, out) = rig.run(&["record", "recover"]);
    assert!(out.contains("the disk is on fire"), "{out}");
}

/// systemd says that the unit is ready just when the user gives up.
#[test]
fn a_stop_during_a_start_cancels_it_even_at_the_last_moment() {
    let rig = Rig::new();
    rig.flag("hold-launch");
    let start = rig.spawn(&["record", "start", "--video"]);
    rig.wait_for("run ");
    let stop = rig.spawn(&["record", "stop"]);
    // The start is cancelled by dropping the pointer; only then may systemd say that the unit is ready.
    until(|| rig.pointer().is_none(), || rig.log());
    rig.flag("launch");
    let (ok, said) = finish(stop);
    assert!(ok && said.contains("cancelled"), "{said}");
    let (ok, said) = finish(start);
    assert!(!ok && said.contains("cancelled"), "{said}");
    assert!(!rig.unit().exists() && rig.pointer().is_none());
    assert!(!rig.log().contains("run earwitness-video"), "{}", rig.log());
}

/// A key that is pressed twice quickly must not count once.
#[test]
fn toggling_the_mute_switches_each_time() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::sync::{Arc, Mutex};

    let rig = Rig::new();
    let (ok, said) = rig.run(&["record", "mute", "--toggle"]);
    assert!(!ok && said.contains("nothing is being recorded"), "{said}");
    assert!(!rig.run(&["record", "mute", "--toggle", "--off"]).0);

    let run = rig.path("run/earwitness");
    fs::create_dir_all(&run).unwrap();
    fs::set_permissions(&run, fs::Permissions::from_mode(0o700)).unwrap();
    let pointer = r#"{"id":"x","dir":"/nowhere","video":false,"started_wall_ms":0}"#;
    fs::write(run.join("current.json"), pointer).unwrap();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let listener = UnixListener::bind(run.join("audio.sock")).unwrap();
    let theirs = asked.clone();
    std::thread::spawn(move || {
        let mut muted = false;
        for mut stream in listener.incoming().flatten() {
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            if line.contains("\"mute\"") {
                muted = line.contains("true");
                theirs.lock().unwrap().push(muted);
            } else {
                // Widens the window in which another toggle could come in between, if the lock were missing. It can
                // only help to catch that; a correct program passes however long this takes.
                std::thread::sleep(Duration::from_millis(100));
            }
            writeln!(
                stream,
                r#"{{"reply":"status","tracks":[],"mic_muted":{muted},"warnings":[]}}"#
            )
            .unwrap();
        }
    });
    // Nobody sees what the key's command prints.
    let told = || fs::read_to_string(rig.path("fake/told")).unwrap_or_default();
    let toggle = || rig.spawn(&["record", "mute", "--toggle", "--notify"]);
    for child in [toggle(), toggle(), toggle()] {
        let (ok, said) = finish(child);
        assert!(ok, "{said}");
    }
    assert_eq!(*asked.lock().unwrap(), [true, false, true]);
    let states: Vec<bool> = told()
        .lines()
        .map(|l| l.contains("You are muted"))
        .collect();
    assert_eq!(states, [true, false, true], "{}", told());
    // Each takes the place of the one before, which is no longer true.
    assert!(told().lines().nth(1).unwrap().contains(" 7 "), "{}", told());

    fs::remove_file(run.join("audio.sock")).unwrap();
    let (ok, said) = finish(toggle());
    assert!(!ok, "{said}");
    let last = told().lines().last().unwrap().to_owned();
    assert!(
        last.contains("NOT switched") && last.contains("<byte 2>"),
        "{last}"
    );
    fs::remove_file(run.join("current.json")).unwrap();
    assert!(!finish(toggle()).0);
    assert!(
        told()
            .lines()
            .last()
            .unwrap()
            .contains("othing is being recorded")
    );
    // If the desktop does not answer, at least a terminal shows it.
    fs::write(rig.path("bin/gdbus"), "#!/bin/sh\nexit 1\n").unwrap();
    let (ok, said) = finish(toggle());
    assert!(!ok && said.contains("notification"), "{said}");
}

/// The pointer is there until the files are finished. A second stop, or the app, must not take that for a recording
/// that was cut off.
#[test]
fn a_recording_that_is_being_finished_is_not_stopped_again() {
    let rig = Rig::new();
    let (ok, out) = rig.run(&["record", "start"]);
    assert!(ok, "{out}");
    let part = rig
        .path("data/meetings")
        .join(rig.pointer().unwrap())
        .join("parts/001");
    fs::create_dir_all(&part).unwrap();
    fs::write(part.join("mic.flac"), b"sound").unwrap();
    rig.flag("slow");
    let first = rig.spawn(&["record", "stop"]);
    rig.wait_for("recover ");
    let second = rig.spawn(&["record", "stop"]);
    let second = finish(second);
    rig.flag("go");
    let (ok, out) = finish(first);
    assert!(ok, "{out}");
    let (ok, out) = second;
    assert!(!ok && out.contains("being finished"), "{out}");
}

#[test]
fn status_does_not_warn_about_recorders_while_the_files_are_finished() {
    let rig = Rig::new();
    let (ok, out) = rig.run(&["record", "start"]);
    assert!(ok, "{out}");
    let part = rig
        .path("data/meetings")
        .join(rig.pointer().unwrap())
        .join("parts/001");
    fs::create_dir_all(&part).unwrap();
    fs::write(part.join("mic.flac"), b"sound").unwrap();
    rig.flag("slow");
    let stop = rig.spawn(&["record", "stop"]);
    rig.wait_for("recover ");
    let (ok, out) = rig.run(&["record", "status"]);
    rig.flag("go");
    finish(stop);
    assert!(
        ok && out.contains("finishing") && !out.contains("not running"),
        "{out}"
    );
}

#[test]
fn a_new_recording_can_be_stopped_while_the_one_before_is_being_finished() {
    let rig = Rig::new();
    let (ok, out) = rig.run(&["record", "start"]);
    assert!(ok, "{out}");
    let part = rig
        .path("data/meetings")
        .join(rig.pointer().unwrap())
        .join("parts/001");
    fs::create_dir_all(&part).unwrap();
    fs::write(part.join("mic.flac"), b"sound").unwrap();
    rig.flag("slow");
    let first = rig.spawn(&["record", "stop"]);
    rig.wait_for("recover ");
    let (ok, out) = rig.run(&["record", "start"]);
    assert!(ok && !out.contains("cut off"), "{out}");
    let (ok, out) = rig.run(&["record", "status"]);
    assert!(ok && !out.contains("finishing"), "{out}");
    let second = rig.spawn(&["record", "stop"]);
    // It waits for the list of meetings, but its recorder is stopped at once.
    // The first stop is held until "go", so this is seen only if the second does not wait for it.
    until(|| !rig.unit().exists(), || rig.log());
    rig.flag("go");
    let (ok, out) = finish(first);
    assert!(ok, "{out}");
    let (ok, out) = finish(second);
    assert!(ok, "{out}");
}
