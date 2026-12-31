//! From a transcript to stored notes with the real worker and a server that only plays one.

mod common;

use common::{make_notes, meeting};
use ew_core::Library;
use ew_types::notes::ItemKind;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};

const KEY: &str = "zq-fake-key-7731";

struct Fake {
    port: u16,
    /// Answers with this status unless it is 200.
    status: Arc<AtomicU16>,
    requests: Arc<Mutex<Vec<String>>>,
}

fn reply(form: &str) -> Value {
    match form {
        "notes" => json!({
            "points": [], "questions": [], "risks": [], "highlights": [], "keywords": ["budget"],
            "decisions": [{"text": "They pay five lakh", "evidence": [{"line": 2, "quote": "we pay five lakh"}]}],
            "actions": [{"text": "Send the budget", "owner": "You", "due": "tomorrow", "due_date": "", "done": false,
                         "evidence": [{"line": 1, "quote": "send the budget tomorrow"}]}],
            "chapters": [{"title": "Budget", "first_line": 1}],
        }),
        "verdicts" => json!({"verdicts": [{"item": 1, "ok": true}, {"item": 2, "ok": true}]}),
        _ => json!({"title": "Budget plan", "summary": "You send the budget.", "follow_up": "Hi"}),
    }
}

impl Fake {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let fake = Self {
            port: listener.local_addr().unwrap().port(),
            status: Arc::new(AtomicU16::new(200)),
            requests: Arc::default(),
        };
        let (status, requests) = (Arc::clone(&fake.status), Arc::clone(&fake.requests));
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
                let request: Value = serde_json::from_str(&body).unwrap();
                let form = request["response_format"]["json_schema"]["name"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                requests.lock().unwrap().push(body);
                let answer =
                    json!({"choices": [{"message": {"content": reply(&form).to_string()}}]})
                        .to_string();
                let _ = write!(
                    stream,
                    "HTTP/1.1 {} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                    status.load(Ordering::SeqCst),
                    answer.len()
                );
            }
        });
        fake
    }
}

struct Env {
    tmp: tempfile::TempDir,
    id: String,
}

impl Env {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let id = meeting(
            &tmp.path().join("data"),
            1_798_700_000_000,
            &[
                "You: I will send the budget tomorrow",
                "Speaker 1: Thank you, bye",
            ],
        );
        Self { tmp, id }
    }
    fn root(&self) -> PathBuf {
        self.tmp.path().join("data")
    }
    fn env_file(&self, url: &str) -> Option<PathBuf> {
        let path = self.tmp.path().join("server.env");
        std::fs::write(
            &path,
            format!("LOCAL_LLM_BASE_URL={url}\nLOCAL_LLM_MODEL=m\nLOCAL_LLM_API_KEY={KEY}\n"),
        )
        .unwrap();
        Some(path)
    }
    fn progress(&self) -> (String, String) {
        let p = Library::open(&self.root())
            .unwrap()
            .store()
            .notes_progress(&self.id)
            .unwrap()
            .unwrap();
        (p.state, p.error.unwrap_or_default())
    }
    /// The key and the address of the server are in no file of the data directory.
    fn nothing_leaked(&self, port: u16) {
        let mut files = 0;
        let mut dirs = vec![self.root()];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                    continue;
                }
                files += 1;
                let bytes = std::fs::read(&path).unwrap();
                for secret in [KEY.to_owned(), format!(":{port}")] {
                    assert!(
                        !bytes.windows(secret.len()).any(|w| w == secret.as_bytes()),
                        "{}",
                        path.display()
                    );
                }
            }
        }
        assert!(files > 1);
    }
}

#[test]
fn a_server_that_was_down_gets_the_job_when_it_is_back() {
    let env = Env::new();
    let fake = Fake::start();
    let file = env.env_file(&format!("http://localhost:{}/v1", fake.port));
    for status in [503, 401, 302] {
        fake.status.store(status, Ordering::SeqCst);
        let done = make_notes(&env.root(), file.clone());
        assert!(
            done.notes_wait.is_some() && done.failed.is_empty(),
            "{done:?}"
        );
        let (state, why) = env.progress();
        assert!(
            state == "queued" && !why.is_empty() && !why.contains(KEY),
            "{why}"
        );
    }
    fake.status.store(200, Ordering::SeqCst);
    let done = make_notes(&env.root(), file);
    assert_eq!(
        (done.notes_wait.as_ref(), env.progress().0.as_str()),
        (None, "done")
    );
    let library = Library::open(&env.root()).unwrap();
    let notes = library.store().notes(&env.id).unwrap();
    let marks: Vec<_> = notes.items.iter().map(|i| (i.kind, i.supported)).collect();
    // The decision was made up by the server.
    assert_eq!(
        marks,
        [
            (ItemKind::Decision, Some(false)),
            (ItemKind::Action, Some(true)),
            (ItemKind::Chapter, None)
        ]
    );
    let meeting = library.store().show(&env.id).unwrap().meeting;
    assert_eq!(meeting.title.as_deref(), Some("Budget plan"));
    drop(library);
    env.nothing_leaked(fake.port);
}

#[test]
fn nothing_is_sent_to_a_public_address_or_without_settings() {
    let env = Env::new();
    for file in [
        env.env_file("http://192.0.2.1/v1"),
        env.env_file("https://127.0.0.1/v1"),
        Some(env.tmp.path().join("no-such-file")),
    ] {
        let done = make_notes(&env.root(), file);
        assert!(done.notes_wait.is_some(), "{done:?}");
        assert_eq!(env.progress().0, "queued");
    }
}
