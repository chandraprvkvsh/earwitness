//! Checks that everything needed is in place. Changes nothing.

use crate::recording::advice;
use crate::thermal::{self, Reading};
use crate::{Can, DB_FILE, Library, program, settings, work};
use ew_intel::{Client, Config};
use ew_types::paths;
use ew_types::plural;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// What the user can do about a problem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fix {
    PullModels,
    CheckServer,
    SetUpServer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub ok: bool,
    pub what: String,
    pub detail: String,
    pub fix: Option<Fix>,
}

/// Look at everything. Unless `thorough`, model files are judged by their size, because reading a gigabyte takes
/// seconds and heat.
pub fn checks(root: &Path, thorough: bool) -> Vec<Check> {
    let mut out = Vec::new();
    let mut line = |ok: bool, what: &str, detail: String, fix: Option<Fix>| {
        out.push(Check {
            ok,
            what: what.to_owned(),
            detail,
            fix,
        });
    };
    match fs::metadata(root) {
        Ok(m) => {
            let mode = m.permissions().mode() & 0o777;
            line(
                mode & 0o077 == 0,
                "data directory",
                format!("{}, mode {mode:o}", root.display()),
                None,
            );
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => line(
            true,
            "data directory",
            format!("{} is not made yet", root.display()),
            None,
        ),
        Err(e) => line(false, "data directory", e.to_string(), None),
    }
    if root.join(DB_FILE).exists() {
        let counts = |l: &Library| -> crate::Result<String> {
            let can = Can {
                speech: true,
                notes: false,
            };
            let (all, waiting) = (l.store().list()?.len(), l.store().waiting(can)?);
            Ok(format!(
                "{}, {waiting} waiting for text",
                plural(all, "meeting")
            ))
        };
        match Library::try_open(root) {
            Ok(None) => line(true, "database", "in use by another command".into(), None),
            Ok(Some(l)) => match counts(&l) {
                Ok(text) => line(true, "database", text, None),
                Err(e) => line(false, "database", advice(root, &e), None),
            },
            Err(e) => line(false, "database", advice(root, &e), None),
        }
    }
    let here = |there: bool| if there { "here" } else { "missing" }.to_owned();
    for name in [
        "ew-recorder",
        "ew-planner",
        "ew-worker",
        "ew-notes",
        "earwitness-cli",
    ] {
        let there = program(name).is_ok();
        line(there, name, here(there), None);
    }
    let tools: &[&str] = if cfg!(target_os = "linux") {
        &["systemd-run", "curl"]
    } else {
        &["curl"]
    };
    for tool in tools {
        let there = std::env::var_os("PATH")
            .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(tool).is_file()));
        line(there, tool, here(there), None);
    }
    let dir = root.join(paths::MODELS);
    for m in ew_models::all() {
        let good = if thorough {
            m.verify(&dir).is_ok()
        } else {
            m.present(&dir)
        };
        let (detail, fix) = match good {
            true if thorough => ("here, SHA-256 checked", None),
            true => ("here", None),
            false if m.path(&dir).exists() => ("damaged", Some(Fix::PullModels)),
            false => ("missing", Some(Fix::PullModels)),
        };
        line(good, &format!("model {}", m.name), detail.into(), fix);
    }
    let settings = match settings::load(root) {
        Ok(s) => s,
        Err(e) => {
            line(false, "settings", e.to_string(), None);
            return out;
        }
    };
    match work::devices() {
        Ok(all) => {
            let names: Vec<_> = all
                .iter()
                .map(|g| format!("{} {}", g.number, g.name))
                .collect();
            let there = match &settings.gpu {
                Some(w) if w == "cpu" => true,
                Some(w) => all.iter().any(|g| g.name == *w),
                None => !all.is_empty(),
            };
            let wanted = settings.gpu.as_deref().unwrap_or("auto");
            line(
                there,
                "GPU",
                format!("{wanted}; found: {}", names.join(", ")),
                None,
            );
        }
        Err(e) => line(false, "GPU", e.to_string(), None),
    }
    let env_file = settings.notes_env_file;
    if Config::is_set(env_file.as_deref()) {
        // Looks the address up, but sends nothing.
        let state = Config::load(env_file.as_deref())
            .and_then(|c| Client::new(&c))
            .map(|_| ());
        let (detail, fix) = match (&state, &env_file) {
            (Err(e), _) => (e.to_string(), Some(Fix::SetUpServer)),
            (Ok(()), None) => (
                "set in the environment only, which background jobs may not see".into(),
                Some(Fix::SetUpServer),
            ),
            (Ok(()), Some(_)) => ("set".into(), Some(Fix::CheckServer)),
        };
        line(state.is_ok(), "language model server", detail, fix);
    } else {
        line(
            true,
            "language model server",
            "not set up, so no notes are made".into(),
            Some(Fix::SetUpServer),
        );
    }
    match thermal::read() {
        Reading::Degrees(t) => line(
            t < thermal::PAUSE,
            "temperature",
            format!("{t} C"),
            None,
        ),
        Reading::SpeedLimit(limit) => line(
            limit == 100,
            "temperature",
            format!("not told; the system lets the processor run at {limit} % speed"),
            None,
        ),
        Reading::Unknown => line(
            false,
            "temperature",
            "no reading, so transcription uses one thread and rests after each piece, but nothing stops it \
             when it is hot"
                .into(),
            None,
        ),
    }
    out
}
