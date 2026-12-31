//! `record` commands with our own supervisor, which systems without systemd use, and a stand-in for the recorder.
//! Nothing here records. Only debug builds can choose the supervisor on Linux.
#![cfg(debug_assertions)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

/// Says when it is ready, then waits for SIGTERM. Files in `$FAKE` make it fail.
const RECORDER: &str = r#"#!/bin/sh
[ "$1" = recover ] && exit 0
echo "$$" >>"$FAKE/$1.pids"
trap 'echo "stop $1" >>"$FAKE/log"; exit 0' TERM
# Like the real recorder, which goes on when nobody reads it any more.
trap '' PIPE
if [ -f "$FAKE/denied" ]; then echo "ew-recorder: macOS does not allow recording" >&2; exit 4; fi
if [ -f "$FAKE/crash" ]; then echo "ew-recorder: no luck" >&2; exit 1; fi
[ "$1" = video ] && [ -f "$FAKE/declined" ] && exit 3
# A question of the system is open.
while [ "$1" = audio ] && [ -f "$FAKE/waits" ]; do sleep 0.05; echo alive 2>/dev/null; done
[ "$1" = audio ] && echo ready
while :; do sleep 0.05; echo alive 2>/dev/null; done
"#;

struct Rig {
    tmp: tempfile::TempDir,
}

impl Rig {
    fn new() -> Self {
        let tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let rig = Self { tmp };
        for dir in ["bin", "fake", "run", "data"] {
            fs::create_dir_all(rig.path(dir)).unwrap();
        }
        let cli = env!("CARGO_BIN_EXE_earwitness-cli");
        fs::hard_link(cli, rig.path("bin/earwitness-cli")).unwrap();
        let recorder = rig.path("bin/ew-recorder");
        fs::write(&recorder, RECORDER).unwrap();
        fs::set_permissions(recorder, fs::Permissions::from_mode(0o755)).unwrap();
        rig
    }

    fn path(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    fn run(&self, args: &[&str]) -> Output {
        self.spawn(args).wait_with_output().unwrap()
    }

    fn spawn(&self, args: &[&str]) -> Child {
        Command::new(self.path("bin/earwitness-cli"))
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("EARWITNESS_SUPERVISOR", "1")
            .env("FAKE", self.path("fake"))
            .env("HOME", self.path("home"))
            // Or giving up would take minutes.
            .env("EARWITNESS_RESTART_PAUSE_MS", "20")
            .env("EARWITNESS_DATA_DIR", self.path("data"))
            .env("XDG_RUNTIME_DIR", self.path("run"))
            .spawn()
            .unwrap()
    }

    fn good(&self, args: &[&str]) -> String {
        let out = self.run(args);
        let text = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "{args:?}: {text}");
        String::from_utf8_lossy(&out.stdout).into_owned() + &text
    }

    fn bad(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(!out.status.success(), "{args:?}");
        String::from_utf8_lossy(&out.stderr).into_owned()
    }

    fn flag(&self, name: &str) {
        fs::write(self.path("fake").join(name), b"").unwrap();
    }

    fn unflag(&self, name: &str) {
        fs::remove_file(self.path("fake").join(name)).unwrap();
    }

    fn pids(&self, source: &str) -> Vec<String> {
        let text = fs::read_to_string(self.path(&format!("fake/{source}.pids")));
        text.unwrap_or_default().lines().map(Into::into).collect()
    }

    fn supervisor(&self, source: &str) -> String {
        let path = self.path(&format!("run/earwitness/{source}.supervisor"));
        fs::read_to_string(path).unwrap().trim().to_owned()
    }

    fn wait(&self, what: &str, mut done: impl FnMut() -> bool) {
        let begun = Instant::now();
        while !done() {
            assert!(begun.elapsed() < Duration::from_secs(10), "{what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Rig {
    /// A failed test must not leave its processes.
    fn drop(&mut self) {
        let _ = fs::remove_file(self.path("fake/waits"));
        self.run(&["record", "stop"]);
    }
}

fn alive(pid: &str) -> bool {
    let out = Command::new("ps").args(["-o", "stat=", "-p", pid]).output();
    let state = String::from_utf8(out.unwrap().stdout).unwrap();
    // Z: dead, and nobody collected it yet.
    !state.trim().is_empty() && !state.contains('Z')
}

fn kill(pid: &str) {
    let done = Command::new("kill").args(["-KILL", pid]).status().unwrap();
    assert!(done.success());
}

#[test]
fn records_until_it_is_stopped() {
    let rig = Rig::new();
    rig.good(&["record", "start", "--video"]);
    let (audio, video) = (rig.pids("audio"), rig.pids("video"));
    assert_eq!(audio.len(), 1);
    assert!(alive(&audio[0]));
    let twice = rig.bad(&["record", "start"]);
    assert!(twice.contains("already running"), "{twice}");
    rig.good(&["record", "stop"]);
    assert!(!alive(&audio[0]) && !alive(&rig.supervisor("audio")));
    let log = fs::read_to_string(rig.path("fake/log")).unwrap();
    assert!(log.contains("stop audio") && log.contains("stop video"));
    assert!(video.iter().all(|p| !alive(p)));
    rig.bad(&["record", "stop"]);
}

#[test]
fn a_recorder_that_dies_is_started_again() {
    let rig = Rig::new();
    rig.good(&["record", "start"]);
    kill(&rig.pids("audio")[0]);
    rig.wait("second start", || rig.pids("audio").len() == 2);
    rig.good(&["record", "stop"]);
    assert_eq!(rig.pids("audio").len(), 2);
    assert!(!alive(&rig.pids("audio")[1]));
}

/// What the supervisor writes goes to a log, which may be on a full disk.
#[test]
fn a_recorder_is_started_again_when_the_log_cannot_be_written() {
    let rig = Rig::new();
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let mut supervisor = Command::new(rig.path("bin/earwitness-cli"))
        .args(["supervise", "audio", "some-meeting", "--", "audio"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(writer)
        .env("EARWITNESS_SUPERVISOR", "1")
        .env("FAKE", rig.path("fake"))
        .env("HOME", rig.path("home"))
        .env("EARWITNESS_RESTART_PAUSE_MS", "20")
        .env("EARWITNESS_DATA_DIR", rig.path("data"))
        .env("XDG_RUNTIME_DIR", rig.path("run"))
        .spawn()
        .unwrap();
    rig.wait("first start", || rig.pids("audio").len() == 1);
    std::thread::sleep(Duration::from_millis(300));
    kill(&rig.pids("audio")[0]);
    rig.wait("second start", || rig.pids("audio").len() == 2);
    assert!(supervisor.try_wait().unwrap().is_none());
    rig.good(&["record", "stop"]);
    supervisor.wait().unwrap();
}

#[test]
fn a_recorder_that_keeps_dying_is_given_up() {
    let rig = Rig::new();
    rig.good(&["record", "start"]);
    rig.flag("crash");
    let supervisor = rig.supervisor("audio");
    kill(&rig.pids("audio")[0]);
    rig.wait("giving up", || !alive(&supervisor));
    assert_eq!(rig.pids("audio").len(), 30);
    let status = rig.good(&["record", "status"]);
    assert!(status.contains("not running"), "{status}");
}

#[test]
fn a_failed_start_says_why_and_is_not_repeated() {
    let rig = Rig::new();
    for (flag, why) in [("denied", "does not allow"), ("crash", "no luck")] {
        rig.flag(flag);
        let before = rig.pids("audio").len();
        let said = rig.bad(&["record", "start"]);
        assert!(said.contains(why), "{said}");
        assert_eq!(rig.pids("audio").len(), before + 1);
        rig.unflag(flag);
    }
    rig.good(&["record", "start"]);
}

#[test]
fn sound_goes_on_when_the_screen_is_declined() {
    let rig = Rig::new();
    rig.flag("declined");
    rig.good(&["record", "start", "--video"]);
    rig.wait("the screen", || rig.pids("video").len() == 1);
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(rig.pids("video").len(), 1);
    assert!(alive(&rig.pids("audio")[0]));
}

/// The recorder keeps the lock, so it is neither forgotten nor joined by a second one.
#[test]
fn a_recorder_without_its_supervisor_is_seen_and_can_be_stopped() {
    let rig = Rig::new();
    rig.good(&["record", "start"]);
    kill(&rig.supervisor("audio"));
    let recorder = rig.pids("audio")[0].clone();
    assert!(alive(&recorder));
    let twice = rig.bad(&["record", "start"]);
    assert!(twice.contains("already running"), "{twice}");
    rig.good(&["record", "stop"]);
    rig.wait("the end of the recorder", || !alive(&recorder));
    rig.good(&["record", "start"]);
}

/// macOS asks the user, who gives up instead.
#[test]
fn a_start_that_waits_for_the_user_can_be_stopped() {
    let rig = Rig::new();
    rig.flag("waits");
    let start = rig.spawn(&["record", "start", "--video"]);
    rig.wait("the recorder", || rig.pids("audio").len() == 1);
    let status = rig.good(&["record", "status"]);
    assert!(status.contains("Starting"), "{status}");
    let begun = Instant::now();
    let said = rig.good(&["record", "stop"]);
    assert!(begun.elapsed() < Duration::from_secs(5), "{begun:?}");
    assert!(said.contains("cancelled"), "{said}");
    let start = start.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&start.stderr);
    assert!(
        !start.status.success() && said.contains("cancelled"),
        "{said}"
    );
    assert!(!alive(&rig.pids("audio")[0]) && !alive(&rig.supervisor("audio")));
    assert!(rig.pids("video").is_empty());
    let status = rig.good(&["record", "status"]);
    assert!(status.contains("Not recording"), "{status}");
    rig.unflag("waits");
    rig.good(&["record", "start"]);
    let status = rig.good(&["record", "status"]);
    assert!(!status.contains("Not recording"), "{status}");
}

/// Otherwise it would record as soon as the question is answered, with nobody there who asked for it.
#[test]
fn a_recorder_that_waits_ends_with_the_one_who_started_it() {
    let rig = Rig::new();
    rig.flag("waits");
    let mut start = rig.spawn(&["record", "start"]);
    rig.wait("the recorder", || rig.pids("audio").len() == 1);
    start.kill().unwrap();
    start.wait().unwrap();
    let (recorder, supervisor) = (rig.pids("audio")[0].clone(), rig.supervisor("audio"));
    rig.wait("the end", || !alive(&recorder) && !alive(&supervisor));
    rig.unflag("waits");
    let status = rig.good(&["record", "status"]);
    assert!(status.contains("Not recording"), "{status}");
    // One that records goes on: its launcher ends each time.
    rig.good(&["record", "start"]);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(rig.pids("audio").len(), 2);
    assert!(alive(&rig.pids("audio")[1]));
}

/// The assertions that `caffeinate` holds for the process `pid`, as `pmset` lists them.
#[cfg(target_os = "macos")]
fn held_awake(pid: &str) -> bool {
    let text = |program: &str, args: &[&str]| {
        let out = Command::new(program).args(args).output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let watching = format!("^/usr/bin/caffeinate -i -w {pid}$");
    let listed = text("/usr/bin/pmset", &["-g", "assertions"]);
    text("/usr/bin/pgrep", &["-f", &watching])
        .lines()
        .any(|c| listed.contains(&format!("pid {c}(caffeinate)")))
}

/// Looks at the assertions of this Mac, with stand-ins for the recorder: nothing records.
#[cfg(target_os = "macos")]
#[test]
fn a_mac_stays_awake_exactly_while_a_recording_runs() {
    let rig = Rig::new();
    rig.good(&["record", "start"]);
    let (supervisor, recorder) = (rig.supervisor("audio"), rig.pids("audio")[0].clone());
    rig.wait("awake", || held_awake(&supervisor) && held_awake(&recorder));
    rig.good(&["record", "stop"]);
    rig.wait("may sleep", || {
        !held_awake(&supervisor) && !held_awake(&recorder)
    });

    rig.good(&["record", "start"]);
    let (supervisor, recorder) = (rig.supervisor("audio"), rig.pids("audio")[1].clone());
    rig.wait("awake", || held_awake(&supervisor) && held_awake(&recorder));
    let kill = |pid: &str| {
        let done = Command::new("kill").args(["-9", pid]).status().unwrap();
        assert!(done.success());
    };
    kill(&supervisor);
    rig.wait("the recorder goes on", || !held_awake(&supervisor));
    assert!(alive(&recorder) && held_awake(&recorder));
    kill(&recorder);
    rig.wait("may sleep", || !held_awake(&recorder));
}
