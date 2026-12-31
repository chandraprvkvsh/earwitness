//! The notes commands with a shell script in place of the notes worker and a server that only plays one. Every proxy
//! variable points nowhere, so a client that heeded them would fail.

use rusqlite::{Connection, params};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const KEY: &str = "zq-cli-key-5512";
const WAV_HEADER: usize = 44;

/// Stores what a worker would send for the first segment, whose number is 1.
const WORKER: &str = r#"#!/bin/bash
read -r request
if [ ! -f "$(dirname "$0")/up" ]; then
  echo '{"report":"unavailable","message":"the server is down"}'; echo '{"report":"done"}'; exit
fi
item() { echo "{\"kind\":\"$1\",\"text\":\"$2\",\"supported\":$3,\"cites\":[{\"segment\":1,\"quote\":\"send the budget\"}],\"owner\":\"You\",\"due\":null,\"due_date\":null,\"done\":false,\"start_ms\":0,\"end_ms\":900}"; }
echo "{\"report\":\"notes\",\"notes\":{\"title\":\"Budget talk\",\"summary\":\"All about money\",\"follow_up\":\"Hi\",\"keywords\":[\"budget\"],\"items\":[$(item action 'Send the budget' true),$(item risk 'Nobody said this' false)]}}"
echo '{"report":"done"}'
"#;

/// A server that finds the first line to be the answer to everything, and answers nothing else.
fn server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            if reader.read_exact(&mut body).is_err() {
                continue;
            }
            let body = String::from_utf8(body).unwrap();
            let content = if body.contains(r#""name":"answer""#) {
                r#"{"found": true, "answer": "You send it.", "evidence": [{"line": 1, "quote": "send the budget"}]}"#
            } else if body.contains(r#""name":"terms""#) {
                r#"{"terms": []}"#
            } else {
                r#"{"ok": true}"#
            };
            let answer =
                serde_json::json!({"choices": [{"message": {"content": content}}]}).to_string();
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                answer.len()
            );
        }
    });
    port
}

struct Rig {
    tmp: tempfile::TempDir,
    id: String,
    dir: PathBuf,
}

impl Rig {
    fn new() -> Self {
        // On the same file system as the binary, so that a hard link to it can be made.
        let tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let base = tmp.path();
        for dir in ["bin", "run"] {
            fs::create_dir(base.join(dir)).unwrap();
        }
        fs::write(base.join("temperature"), "50").unwrap();
        fs::hard_link(
            env!("CARGO_BIN_EXE_earwitness-cli"),
            base.join("bin/earwitness-cli"),
        )
        .unwrap();
        for (name, script) in [
            ("ew-notes", WORKER),
            (
                "systemctl",
                "#!/bin/sh\necho \"systemctl $*\" >>\"$(dirname \"$0\")/log\"\necho inactive\n",
            ),
            (
                "systemd-run",
                "#!/bin/sh\necho \"systemd-run $*\" >>\"$(dirname \"$0\")/log\"\n",
            ),
        ] {
            let path = base.join("bin").join(name);
            fs::write(&path, script).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let root = base.join("data");
        let (id, dir) = ew_core::prepare(&root, None, false).unwrap();
        ew_core::Library::open(&root)
            .unwrap()
            .recover(None)
            .unwrap();
        let c = Connection::open(root.join(ew_core::DB_FILE)).unwrap();
        c.execute("UPDATE meetings SET state = 'ready'", [])
            .unwrap();
        c.execute(
            "INSERT INTO speakers (meeting_id, label) VALUES (?1, 'You')",
            [&id],
        )
        .unwrap();
        c.execute(
            "INSERT INTO segments (id, meeting_id, speaker_id, track, start_ms, end_ms, text, text_key)
             VALUES (1, ?1, 1, 'mic', 61000, 62000, 'I will send the budget', ?2)",
            params![id, ew_core::roman::key("I will send the budget")],
        )
        .unwrap();
        Self { tmp, id, dir }
    }

    fn base(&self) -> &Path {
        self.tmp.path()
    }

    /// A command with exactly this environment, so that no real server is ever asked.
    fn command(&self, url: Option<&str>, args: &[&str]) -> Command {
        let base = self.base();
        let mut command = Command::new(base.join("bin/earwitness-cli"));
        command
            .args(args)
            .env_clear()
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", base.join("bin").display()),
            )
            .env("EARWITNESS_DATA_DIR", base.join("data"))
            .env("EARWITNESS_TEMP_FILE", base.join("temperature"))
            .env("XDG_RUNTIME_DIR", base.join("run"));
        for name in [
            "http_proxy",
            "HTTP_PROXY",
            "all_proxy",
            "ALL_PROXY",
            "https_proxy",
        ] {
            command.env(name, "http://127.0.0.1:9");
        }
        if let Some(url) = url {
            command
                .env("LOCAL_LLM_BASE_URL", url)
                .env("LOCAL_LLM_MODEL", "m")
                .env("LOCAL_LLM_API_KEY", KEY);
        }
        command
    }

    fn run(&self, url: Option<&str>, args: &[&str]) -> (bool, String) {
        let out = self.command(url, args).output().unwrap();
        let text = String::from_utf8([out.stdout, out.stderr].concat()).unwrap();
        assert!(!text.contains(KEY), "{text}");
        (out.status.success(), text)
    }

    fn env_file(&self, url: &str) -> PathBuf {
        let path = self.base().join("server.env");
        fs::write(
            &path,
            format!("LOCAL_LLM_BASE_URL={url}\nLOCAL_LLM_MODEL=m\nLOCAL_LLM_API_KEY={KEY}\n"),
        )
        .unwrap();
        path
    }
}

/// The reference of the item in the line that holds `text`.
fn item(out: &str, text: &str) -> String {
    let line = out.lines().find(|l| l.contains(text)).unwrap();
    line.split_whitespace().next().unwrap().to_owned()
}

#[test]
fn notes_from_setup_to_a_ticked_off_task() {
    let rig = Rig::new();
    let (ok, out) = rig.run(None, &["notes", "make", &rig.id]);
    assert!(!ok && out.contains("notes setup"), "{out}");
    // Why they wait is said where the wait is shown.
    for args in [["show", &rig.id], ["notes", "show"]] {
        let mut args = args.to_vec();
        if args[0] == "notes" {
            args.push(&rig.id);
        }
        let (_, out) = rig.run(None, &args);
        assert!(out.contains("no language model server is set up"), "{out}");
    }
    // A public address is refused before it is remembered.
    let public = rig.env_file("http://192.0.2.1/v1");
    let (ok, out) = rig.run(
        None,
        &["notes", "setup", "--env-file", public.to_str().unwrap()],
    );
    assert!(!ok && out.contains("private network"), "{out}");
    let file = rig.env_file(&format!("http://127.0.0.1:{}/v1", server()));
    let (ok, out) = rig.run(
        None,
        &["notes", "setup", "--env-file", file.to_str().unwrap()],
    );
    assert!(
        ok && out.contains("not encrypted") && out.contains("chmod 600"),
        "{out}"
    );
    let kept = fs::read_to_string(rig.base().join("data/settings.json")).unwrap();
    assert!(!kept.contains(KEY) && !kept.contains("127.0.0.1"), "{kept}");
    let (ok, out) = rig.run(None, &["notes", "check"]);
    assert!(ok && out.contains("works"), "through no proxy: {out}");

    let (ok, out) = rig.run(None, &["notes", "make"]);
    assert!(!ok && out.contains("the server is down"), "{out}");
    let (_, out) = rig.run(None, &["show", &rig.id]);
    assert!(
        out.contains("state: ready") && out.contains("notes: queued: the server is down"),
        "{out}"
    );
    // In the background a timer of systemd tries again, and nothing about the server is in its arguments. Without
    // systemd the process itself waits: see `work_alone_stays_while_notes_wait`.
    let log = || fs::read_to_string(rig.base().join("bin/log")).unwrap();
    assert!(rig.run(None, &["work"]).0);
    if cfg!(target_os = "linux") {
        let timer = log();
        assert!(
            timer.contains("--unit=earwitness-retry") && timer.contains("--on-unit-inactive=15min"),
            "{timer}"
        );
        assert!(
            !timer.contains(KEY) && !timer.contains("server.env") && !timer.contains("LOCAL_LLM")
        );
    }
    fs::write(rig.base().join("bin/up"), "").unwrap();
    assert!(rig.run(None, &["work"]).0);
    if cfg!(target_os = "linux") {
        assert!(log().contains("stop earwitness-retry.timer"), "{}", log());
    }

    let (_, out) = rig.run(None, &["notes", "show", &rig.id, "--evidence"]);
    assert!(
        out.contains("Budget talk")
            && out.contains("0:01:01 You: \"send the budget\"")
            && out.contains("Nobody said this  UNSUPPORTED"),
        "{out}"
    );
    let budget = out.lines().find(|l| l.contains("Send the budget")).unwrap();
    assert!(
        !budget.contains("UNSUPPORTED") && out.contains("100 %"),
        "{out}"
    );
    let task = item(&out, "Send the budget");
    let risk = item(&out, "Nobody said this");
    let (ok, out) = rig.run(None, &["actions", "done", &task]);
    assert!(ok && out.contains("[x]"), "{out}");
    assert!(!rig.run(None, &["actions", "done", &risk]).0);
    assert!(rig.run(None, &["actions"]).1.contains("No tasks"));
    assert!(rig.run(None, &["notes", "remove", &risk]).0);
    assert!(rig.run(None, &["title", &rig.id, "My", "own"]).0);
    let (ok, out) = rig.run(None, &["notes", "make", &rig.id, "--template", "sales"]);
    assert!(ok, "{out}");
    let (_, out) = rig.run(None, &["notes", "show", &rig.id]);
    assert!(
        out.contains("My own") && out.contains("sales") && !out.contains("Nobody said this"),
        "{out}"
    );
    let (_, out) = rig.run(None, &["actions", "--all", "--owner", "you"]);
    assert_eq!(out.matches("[x]").count(), 1, "{out}");
    let (_, out) = rig.run(None, &["doctor"]);
    assert!(out.contains("language model server: set"), "{out}");
}

/// What macOS has instead of the timer: the process for background work stays as long as notes wait.
#[test]
#[cfg(target_os = "macos")]
fn work_alone_stays_while_notes_wait() {
    let rig = Rig::new();
    let file = rig.env_file(&format!("http://127.0.0.1:{}/v1", server()));
    let (ok, out) = rig.run(
        None,
        &["notes", "setup", "--env-file", file.to_str().unwrap()],
    );
    assert!(ok, "{out}");
    // The server is down for the worker, and the meeting has no notes yet.
    let (ok, out) = rig.run(None, &["notes", "make", &rig.id]);
    assert!(!ok && out.contains("the server is down"), "{out}");
    let mut waiting = rig.command(None, &["work", "--alone"]).spawn().unwrap();
    let lock = rig.base().join("data/retry.lock");
    let begun = std::time::Instant::now();
    while !lock.exists() || ew_types::paths::try_lock(&lock).unwrap().is_some() {
        assert!(begun.elapsed().as_secs() < 10, "nothing waits");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(waiting.try_wait().unwrap().is_none(), "it stays");
    // A second one leaves the waiting to the first.
    assert!(rig.run(None, &["work", "--alone"]).0);
    waiting.kill().unwrap();
    waiting.wait().unwrap();
    // Nothing waits any more: it does not stay.
    fs::write(rig.base().join("bin/up"), "").unwrap();
    assert!(rig.run(None, &["work", "--alone"]).0);
    let (_, out) = rig.run(None, &["notes", "show", &rig.id]);
    assert!(out.contains("Budget talk"), "{out}");
}

#[test]
fn a_question_is_answered_with_its_source_or_not_at_all() {
    let rig = Rig::new();
    let url = format!("http://127.0.0.1:{}/v1", server());
    let (ok, out) = rig.run(Some(&url), &["ask", "who", "sends", "the", "budget?"]);
    assert!(
        ok && out.contains("You send it.")
            && out.contains("0:01:01 You: \"send the budget\"")
            && out.contains(&rig.id),
        "{out}"
    );
    // The search finds nothing, so the server is not even asked for an answer.
    let (ok, out) = rig.run(Some(&url), &["ask", "zebra"]);
    assert!(ok && out.contains("Not found"), "{out}");
    let (_, out) = rig.run(None, &["ask", "--saved"]);
    assert_eq!(out.matches("You send it.").count(), 1, "{out}");
    let (ok, out) = rig.run(Some("http://127.0.0.1:9/v1"), &["ask", "budget"]);
    assert!(!ok && out.contains("cannot be reached"), "{out}");
    assert!(!rig.run(None, &["ask", "budget"]).0);
    let db = fs::read(rig.base().join("data").join(ew_core::DB_FILE)).unwrap();
    assert!(!db.windows(KEY.len()).any(|w| w == KEY.as_bytes()));
}

#[test]
fn a_clip_is_cut_from_the_right_place_and_replaces_nothing() {
    let rig = Rig::new();
    let part = rig.dir.join("parts/001");
    fs::create_dir_all(&part).unwrap();
    // Four seconds of a value that grows with time.
    let samples: Vec<i32> = (0..64_000).map(|i| i / 4).collect();
    write_flac(&part.join("mic.flac"), &samples);
    let out = rig.base().join("clip.wav");
    let clip = |from: &str, to: &str| {
        rig.run(
            None,
            &[
                "clip",
                &rig.id,
                "--from",
                from,
                "--to",
                to,
                "--out",
                out.to_str().unwrap(),
            ],
        )
    };
    let (ok, said) = clip("0:01", "0:03");
    assert!(ok && said.contains("does not delete this file"), "{said}");
    let wav = fs::read(&out).unwrap();
    assert_eq!(wav.len(), WAV_HEADER + 2 * 32_000);
    assert_eq!(
        fs::metadata(&out).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let at = |i: usize| {
        let i = WAV_HEADER + 2 * i;
        i32::from(i16::from_le_bytes([wav[i], wav[i + 1]]))
    };
    for (i, want) in [(100, 4_025), (16_000, 8_000), (31_000, 11_750)] {
        assert!((at(i) - want).abs() < 20, "{i}: {} for {want}", at(i));
    }
    let (ok, said) = clip("0:01", "0:02");
    assert!(!ok && said.contains("already exists"), "{said}");
    assert_eq!(fs::read(&out).unwrap(), wav);
    assert!(!clip("9:00", "9:10").0);
}

/// 16 kHz mono 16-bit FLAC with uncompressed frames, enough for a decoder.
fn write_flac(path: &Path, samples: &[i32]) {
    const BLOCK: usize = 4_000;
    let crc = |bytes: &[u8], poly: u32, bits: u32| {
        bytes.iter().fold(0_u32, |crc, b| {
            (0..8).fold(crc ^ (u32::from(*b) << (bits - 8)), |c, _| {
                let c = if c & (1 << (bits - 1)) != 0 {
                    (c << 1) ^ poly
                } else {
                    c << 1
                };
                c & ((1_u64 << bits) - 1) as u32
            })
        })
    };
    let mut out = b"fLaC\x80\x00\x00\x22".to_vec();
    out.extend((BLOCK as u16).to_be_bytes());
    out.extend((BLOCK as u16).to_be_bytes());
    out.extend([0; 6]);
    // Rate, channels - 1, bits - 1, number of samples.
    let info = (16_000_u64 << 44) | (15_u64 << 36) | samples.len() as u64;
    out.extend(info.to_be_bytes());
    out.extend([0; 16]);
    for (n, block) in samples.chunks(BLOCK).enumerate() {
        assert!(n < 128 && block.len() == BLOCK);
        // Block size in 16 bits at the end of the header, 16 kHz, mono, 16 bits.
        let mut frame = vec![0xff, 0xf8, 0x75, 0x08, n as u8];
        frame.extend((BLOCK as u16 - 1).to_be_bytes());
        frame.push(crc(&frame, 0x07, 8) as u8);
        frame.push(0x02);
        for s in block {
            frame.extend((*s as i16).to_be_bytes());
        }
        let check = crc(&frame, 0x8005, 16) as u16;
        frame.extend(check.to_be_bytes());
        out.extend(frame);
    }
    fs::write(path, out).unwrap();
}
