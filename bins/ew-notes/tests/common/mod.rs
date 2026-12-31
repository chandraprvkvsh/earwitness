//! Meetings with a made-up transcript, and the runner with the real notes worker.

use ew_core::jobs::{NotesWorker, Settings, Summary, run};
use ew_core::thermal::Reading;
use ew_core::{Library, roman};
use rusqlite::{Connection, params};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// Enter a meeting whose transcript is finished and whose notes wait. Lines are "speaker: words", 8 s each.
pub fn meeting(root: &Path, created_ms: i64, lines: &[&str]) -> String {
    let (id, dir) = ew_core::prepare(root, None, false).unwrap();
    std::fs::create_dir_all(dir.join("parts/001")).unwrap();
    Library::open(root).unwrap().recover(None).unwrap();
    let c = Connection::open(root.join(ew_core::DB_FILE)).unwrap();
    c.execute(
        "UPDATE meetings SET state = 'ready', created_ms = ?2 WHERE id = ?1",
        params![id, created_ms],
    )
    .unwrap();
    c.execute("DELETE FROM jobs WHERE meeting_id = ?1", [&id])
        .unwrap();
    for (i, line) in lines.iter().enumerate() {
        let (who, text) = line.split_once(": ").unwrap();
        let text = roman::normal(text);
        c.execute(
            "INSERT INTO speakers (meeting_id, label) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
            params![id, who],
        )
        .unwrap();
        c.execute(
            "INSERT INTO segments (meeting_id, speaker_id, track, start_ms, end_ms, text, text_roman, text_key, chunk)
             VALUES (?1, (SELECT id FROM speakers WHERE meeting_id = ?1 AND label = ?2), ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                id,
                who,
                if who == "You" { "mic" } else { "remote" },
                i as i64 * 8000,
                i as i64 * 8000 + 7500,
                text,
                roman::roman(&text),
                roman::key(&text),
                i as i64
            ],
        )
        .unwrap();
    }
    drop(c);
    Library::open(root)
        .unwrap()
        .enqueue_notes(&id, None)
        .unwrap();
    id
}

/// With a file the environment is hidden from the worker, because it comes first and may name a real server.
pub fn make_notes(root: &Path, env_file: Option<PathBuf>) -> Summary {
    let mut program = PathBuf::from(env!("CARGO_BIN_EXE_ew-notes"));
    if env_file.is_some() {
        let script = format!(
            "#!/bin/sh\nunset LOCAL_LLM_BASE_URL LOCAL_LLM_MODEL LOCAL_LLM_API_KEY\nexec '{}'\n",
            program.display()
        );
        program = root.with_file_name("hidden-environment");
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    run(Settings {
        root: root.to_owned(),
        planner: "none".into(),
        worker: "none".into(),
        speech: false,
        notes: Some(NotesWorker { program, env_file }),
        gpu: None,
        threads: 1,
        only: None,
        recording: &mut || false,
        temperature: &mut || Reading::Degrees(50),
        say: &mut |line| println!("{line}"),
    })
    .unwrap()
}
