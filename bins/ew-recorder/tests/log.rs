//! A log that cannot be written must not end the recorder. Nothing here records.

use std::process::Command;

#[test]
fn a_broken_log_does_not_end_the_recorder_with_a_panic() {
    let tmp = tempfile::tempdir().unwrap();
    let part = tmp.path().join("parts/001");
    std::fs::create_dir_all(&part).unwrap();
    std::fs::write(part.join("screen.mp4"), b"not a recording").unwrap();
    // A pipe that nobody reads fails every write, as a full disk does.
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    // It has an event and an error to tell.
    let status = Command::new(env!("CARGO_BIN_EXE_ew-recorder"))
        .args(["recover", "--meeting"])
        .arg(tmp.path())
        .stderr(writer)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(1), "{status}");
}
