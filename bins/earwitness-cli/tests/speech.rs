//! The speech commands with a shell script in place of both workers. No model, GPU or sound is needed.

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const WORKER: &str = r#"#!/bin/bash
if [ "$1" = devices ]; then
  echo '[{"number":0,"name":"Inside","integrated":true,"free_mb":1,"total_mb":2},{"number":1,"name":"Outside","integrated":false,"free_mb":3,"total_mb":4}]'
  exit
fi
read -r request
echo "$request" >>"$(dirname "$0")/requests"
# Who holds off the idle sleep of a Mac for the program that runs us.
[ -x /usr/bin/caffeinate ] && { sleep 0.2; pgrep -f "^/usr/bin/caffeinate -i -w $PPID\$" >>"$(dirname "$0")/awake"; }
case "$request" in
  *'"stage":"plan"'*)
    c() { echo "{\"track\":\"$1\",\"part\":1,\"part_start_ms\":0,\"who\":$2,\"start_ms\":$3,\"end_ms\":$4}"; }
    echo "{\"report\":\"plan\",\"chunks\":[$(c remote '{"remote":1}' 0 4000),$(c mic '"bleed"' 100 4100),$(c mic '"you"' 5000 6000)]}" ;;
  *)
    t() { echo "{\"report\":\"text\",\"index\":$1,\"text\":\"$2\",\"flags\":[],\"avg_logprob\":-0.1}"; }
    t 0 "मेरी दिवाली की meeting"; t 1 "मेरी दिवाली की meeting"; t 2 "ठीक है" ;;
esac
echo '{"report":"done"}'
"#;

fn command(base: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(base.join("bin/earwitness-cli"));
    command
        .args(args)
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", base.join("bin").display()),
        )
        .env("EARWITNESS_DATA_DIR", base.join("data"))
        .env("EARWITNESS_TEMP_FILE", base.join("temperature"))
        .env("XDG_RUNTIME_DIR", base.join("run"))
        // Never ask a real server.
        .env_remove("LOCAL_LLM_BASE_URL");
    command
}

fn run(base: &Path, args: &[&str], input: &str) -> (bool, String) {
    let mut child = command(base, args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // A command that reads nothing may be gone already.
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    let out = child.wait_with_output().unwrap();
    let text = [out.stdout, out.stderr].concat();
    (out.status.success(), String::from_utf8(text).unwrap())
}

/// A directory with stand-ins for the programs, a cool computer, the models and one meeting that waits.
fn ready() -> tempfile::TempDir {
    let tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let base = tmp.path();
    fs::create_dir_all(base.join("bin")).unwrap();
    fs::create_dir_all(base.join("run")).unwrap();
    fs::hard_link(
        env!("CARGO_BIN_EXE_earwitness-cli"),
        base.join("bin/earwitness-cli"),
    )
    .unwrap();
    for (name, script) in [
        ("ew-planner", WORKER),
        ("ew-worker", WORKER),
        ("systemctl", "#!/bin/sh\necho inactive\n"),
    ] {
        let path = base.join("bin").join(name);
        fs::write(&path, script).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let (_, dir) = ew_core::prepare(&base.join("data"), None, false).unwrap();
    fs::create_dir_all(dir.join("parts/001")).unwrap();
    fs::write(dir.join("parts/001/mic.flac"), b"sound").unwrap();
    let models = base.join("data/models");
    fs::create_dir_all(&models).unwrap();
    for m in ew_core::models::all() {
        let file = fs::File::create(m.path(&models)).unwrap();
        file.set_len(m.used_bytes()).unwrap();
    }
    let mut library = ew_core::Library::open(&base.join("data")).unwrap();
    library.recover(None).unwrap();
    tmp
}

/// Debug builds only: the test file for the temperature is trusted and the pause can be shortened.
#[cfg(debug_assertions)]
#[test]
fn work_that_was_stopped_for_heat_is_tried_again() {
    let tmp = ready();
    let base = tmp.path();
    fs::write(base.join("temperature"), "99").unwrap();
    let mut work = command(base, &["work", "--alone"])
        .env("EARWITNESS_RETRY_PAUSE_MS", "50")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(
        work.try_wait().unwrap(),
        None,
        "it waits for the heat to go"
    );
    assert!(
        !base.join("bin/requests").exists(),
        "nothing runs while it is hot"
    );
    fs::write(base.join("temperature"), "50").unwrap();
    let begun = Instant::now();
    while work.try_wait().unwrap().is_none() {
        assert!(begun.elapsed() < Duration::from_secs(20), "it did not end");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(work.wait().unwrap().success());
    let requests = fs::read_to_string(base.join("bin/requests")).unwrap();
    assert_eq!(requests.lines().count(), 2, "{requests}");
}

#[cfg(target_os = "macos")]
#[test]
fn a_mac_stays_awake_while_it_transcribes() {
    let tmp = ready();
    let base = tmp.path();
    fs::write(base.join("temperature"), "50").unwrap();
    let (ok, out) = run(base, &["transcribe"], "");
    assert!(ok && out.contains("ready"), "{out}");
    let awake = fs::read_to_string(base.join("bin/awake")).unwrap_or_default();
    assert_eq!(awake.lines().count(), 2, "one for each stage: {awake:?}");
}

/// The pause between two tries may last for hours: the Mac may sleep then.
#[cfg(all(target_os = "macos", debug_assertions))]
#[test]
fn a_mac_may_sleep_while_the_work_waits_to_try_again() {
    let tmp = ready();
    let base = tmp.path();
    fs::write(base.join("temperature"), "99").unwrap();
    let said = base.join("said");
    let mut work = command(base, &["work", "--alone"])
        .env("EARWITNESS_RETRY_PAUSE_MS", "60000")
        .stdout(fs::File::create(&said).unwrap())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let begun = Instant::now();
    while !fs::read_to_string(&said).unwrap().contains("too hot") {
        assert!(begun.elapsed() < Duration::from_secs(20), "it did not stop");
        std::thread::sleep(Duration::from_millis(20));
    }
    let watching = format!("^/usr/bin/caffeinate -i -w {}$", work.id());
    let held = Command::new("/usr/bin/pgrep")
        .args(["-f", &watching])
        .output()
        .unwrap();
    let alive = work.try_wait().unwrap().is_none();
    work.kill().unwrap();
    work.wait().unwrap();
    assert!(alive, "it waits");
    assert!(held.stdout.is_empty(), "it keeps the Mac awake");
}

/// As when the retry comes while a `transcribe` in a terminal is at work, which may stop for the heat too.
#[cfg(debug_assertions)]
#[test]
fn work_keeps_waiting_while_another_process_does_it() {
    let tmp = ready();
    let base = tmp.path();
    fs::write(base.join("temperature"), "50").unwrap();
    let other = ew_types::paths::try_lock(&base.join("data").join(ew_types::paths::RUNNER_LOCK))
        .unwrap()
        .unwrap();
    let mut work = command(base, &["work", "--alone"])
        .env("EARWITNESS_RETRY_PAUSE_MS", "50")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(work.try_wait().unwrap(), None, "it waits for the other");
    drop(other);
    let begun = Instant::now();
    while work.try_wait().unwrap().is_none() {
        assert!(begun.elapsed() < Duration::from_secs(20), "it did not end");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(work.wait().unwrap().success());
    let requests = fs::read_to_string(base.join("bin/requests")).unwrap();
    assert_eq!(requests.lines().count(), 2, "{requests}");
}

#[test]
fn from_missing_models_to_a_transcript_in_two_scripts() {
    // On the same file system as the binary, so that a hard link to it can be made.
    let tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let base = tmp.path();
    fs::create_dir_all(base.join("bin")).unwrap();
    fs::create_dir_all(base.join("run")).unwrap();
    fs::write(base.join("temperature"), "50").unwrap();
    fs::hard_link(
        env!("CARGO_BIN_EXE_earwitness-cli"),
        base.join("bin/earwitness-cli"),
    )
    .unwrap();
    for (name, script) in [
        ("ew-planner", WORKER),
        ("ew-worker", WORKER),
        ("systemctl", "#!/bin/sh\necho inactive\n"),
    ] {
        let path = base.join("bin").join(name);
        fs::write(&path, script).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let (id, dir) = ew_core::prepare(&base.join("data"), None, false).unwrap();
    fs::create_dir_all(dir.join("parts/001")).unwrap();
    fs::write(dir.join("parts/001/mic.flac"), b"sound").unwrap();

    let (ok, out) = run(base, &["transcribe"], "");
    assert!(!ok && out.contains("models pull"), "{out}");
    let (ok, out) = run(base, &["models", "pull"], "");
    assert!(
        !ok && out.contains("--yes") && out.contains("Apache-2.0") && out.contains("MB"),
        "{out}"
    );
    let (ok, out) = run(base, &["doctor"], "");
    assert!(!ok && out.contains("model tara: missing"), "{out}");
    fs::write(base.join("temperature"), "none").unwrap();
    let (_, out) = run(base, &["doctor"], "");
    assert!(out.contains("uses one thread and rests"), "{out}");
    fs::write(base.join("temperature"), "50").unwrap();
    let models = base.join("data/models");
    fs::create_dir_all(&models).unwrap();
    for m in ew_core::models::all() {
        let file = fs::File::create(m.path(&models)).unwrap();
        file.set_len(m.used_bytes()).unwrap();
    }

    assert!(!run(base, &["gpu", "use", "2"], "").0);
    let (ok, out) = run(base, &["gpu", "use", "1"], "");
    assert!(ok && out.contains("Used: Outside"), "{out}");
    let (ok, out) = run(base, &["transcribe"], "");
    assert!(ok && out.contains("ready"), "{out}");
    let requests = fs::read_to_string(base.join("bin/requests")).unwrap();
    assert!(
        requests.lines().count() == 2 && requests.contains(r#""gpu":"Outside""#),
        "{requests}"
    );

    let (_, out) = run(base, &["show", &id, "--transcript"], "");
    assert!(
        out.contains("Speaker 1: मेरी दिवाली की meeting") && out.contains("You: ठीक है"),
        "{out}"
    );
    assert_eq!(out.matches("दिवाली").count(), 1, "bleed is left out: {out}");
    let (_, out) = run(base, &["show", &id, "--transcript", "--all"], "");
    assert_eq!(out.matches("दिवाली").count(), 2, "{out}");
    let (_, out) = run(base, &["show", &id, "--transcript", "--roman"], "");
    assert!(
        out.contains("meeting") && !out.contains(|c| ('\u{900}'..='\u{97f}').contains(&c)),
        "{out}"
    );
    for query in ["दिवाली", "diwali", "divaali"] {
        let (_, out) = run(base, &["search", query], "");
        assert!(out.contains(&id), "{query}: {out}");
    }
    let (_, out) = run(base, &["key"], "दिवाली\ndiwali\n");
    let keys: Vec<_> = out.lines().collect();
    assert!(keys.len() == 2 && keys[0] == keys[1], "{out}");

    // Done is done, unless it is asked for.
    assert!(
        run(base, &["transcribe"], "")
            .1
            .contains("Nothing to transcribe")
    );
    assert!(!run(base, &["transcribe", &id], "").0);
    let (ok, out) = run(
        base,
        &["transcribe", &id, "--again", "--language", "hindi"],
        "",
    );
    assert!(ok && out.contains("ready"), "{out}");
    let requests = fs::read_to_string(base.join("bin/requests")).unwrap();
    assert!(
        requests
            .lines()
            .last()
            .unwrap()
            .contains(r#""language":"hindi""#),
        "{requests}"
    );
    let (_, out) = run(base, &["show", &id, "--transcript", "--all"], "");
    assert_eq!(
        out.matches("दिवाली").count(),
        2,
        "replaced, not added: {out}"
    );
}
