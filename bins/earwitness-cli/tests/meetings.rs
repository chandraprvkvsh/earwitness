//! The meeting commands on a temporary data directory. Nothing here records.

use std::path::Path;
use std::process::Command;

fn run(data: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_earwitness-cli"))
        .args(args)
        .env("EARWITNESS_DATA_DIR", data.join("data"))
        .env("XDG_RUNTIME_DIR", data.join("run"))
        .output()
        .unwrap();
    let text = [out.stdout, out.stderr].concat();
    (out.status.success(), String::from_utf8(text).unwrap())
}

#[test]
fn list_search_show_and_delete() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("data");
    let (id, dir) = ew_core::prepare(&root, Some("हिंदी बैठक \u{1b}[2J"), false).unwrap();
    std::fs::create_dir_all(dir.join("parts/001")).unwrap();
    std::fs::write(dir.join("parts/001/mic.flac"), b"sound").unwrap();

    // Never finalised, so the first command takes it in as cut off.
    let (ok, out) = run(tmp.path(), &["list"]);
    assert!(
        ok && out.contains(&id) && out.contains("interrupted"),
        "{out}"
    );
    assert!(
        !out.contains('\u{1b}'),
        "control characters reach the terminal"
    );
    let (ok, out) = run(tmp.path(), &["search", "हिंदी"]);
    assert!(ok && out.contains(&id), "{out}");
    assert!(
        run(tmp.path(), &["search", "हि"])
            .1
            .contains("Nothing found")
    );
    let (ok, out) = run(tmp.path(), &["show", &id]);
    assert!(ok && out.contains("parts/001/mic.flac"), "{out}");

    let (ok, out) = run(tmp.path(), &["delete", &id, "--scope", "everything"]);
    assert!(!ok && out.contains("--yes") && dir.exists(), "{out}");
    assert!(
        !run(
            tmp.path(),
            &["delete", "..", "--scope", "everything", "--yes"]
        )
        .0
    );
    let (ok, out) = run(tmp.path(), &["delete", &id, "--scope", "audio", "--yes"]);
    assert!(ok && !dir.join("parts/001/mic.flac").exists(), "{out}");
    let (ok, out) = run(
        tmp.path(),
        &["delete", &id, "--scope", "everything", "--yes"],
    );
    assert!(ok && out.contains("Deleted") && !dir.exists(), "{out}");
    assert!(!run(tmp.path(), &["show", &id]).0);
}

#[test]
fn background_work_goes_on_when_its_log_cannot_be_written() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("data");
    ew_types::paths::create_private_dir(&root).unwrap();
    // Somebody else does the work: that is all there is to say.
    let _runner = ew_types::paths::try_lock(&root.join(ew_types::paths::RUNNER_LOCK))
        .unwrap()
        .unwrap();
    // A pipe that nobody reads fails every write, as a full disk does.
    let broken = || {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        writer
    };
    let status = Command::new(env!("CARGO_BIN_EXE_earwitness-cli"))
        .args(["work", "--alone"])
        .env("EARWITNESS_DATA_DIR", &root)
        .env("XDG_RUNTIME_DIR", tmp.path().join("run"))
        .env("EARWITNESS_SUPERVISOR", "1")
        .stdout(broken())
        .stderr(broken())
        .status()
        .unwrap();
    assert!(status.success(), "{status}");
}
