//! A running recorder holds its meeting. Uses the synthetic test picture: no screen and no sound is recorded.
#![cfg(target_os = "linux")]

use ew_types::paths::meeting_held;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn holds_its_meeting_and_never_creates_one() {
    let tmp = tempfile::tempdir().unwrap();
    let meeting = tmp.path().join("meeting");
    let start = |meeting: &std::path::Path| {
        Command::new(env!("CARGO_BIN_EXE_ew-recorder"))
            .args(["video", "--source", "test-ball", "--meeting"])
            .arg(meeting)
            .env("XDG_RUNTIME_DIR", tmp.path().join("run"))
            .env_remove("NOTIFY_SOCKET")
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    };
    // A meeting that was deleted stays deleted.
    assert!(!start(&meeting).wait().unwrap().success());
    assert!(!meeting.exists());

    std::fs::create_dir(&meeting).unwrap();
    let mut recorder = start(&meeting);
    let begun = Instant::now();
    let file = meeting.join("parts/001/screen.mp4");
    while !file.exists() && begun.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let held = meeting_held(&meeting);
    recorder.kill().unwrap();
    recorder.wait().unwrap();
    assert!(file.exists());
    assert!(held.unwrap());
    assert!(!meeting_held(&meeting).unwrap());
}
