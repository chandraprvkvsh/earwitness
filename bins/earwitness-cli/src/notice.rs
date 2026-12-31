//! Notifications for `record mute --notify`. A key of the desktop runs that without a terminal, so nobody sees what it
//! prints.

use ew_core::escaped;
use ew_core::recording::Result;
use ew_types::brand::NAME;
use ew_types::control::Status;
use ew_types::paths;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::process::{Command, Stdio};

/// Switch the microphone and show what came of it.
pub fn with(switch: impl FnOnce() -> Result<Status>) -> Result<Status> {
    // Held until the result is shown, so that the last notification is that of the last press.
    let mut last = last().inspect_err(|e| eprintln!("warning: {e}")).ok();
    let done = switch();
    let shown = match &done {
        Ok(s) if s.mic_muted => show(
            last.as_mut(),
            "You are muted",
            "Silence is recorded instead of your microphone. Your call app is not muted by this.",
            false,
        ),
        Ok(_) => show(
            last.as_mut(),
            "Your microphone is on",
            "What you say is recorded.",
            false,
        ),
        Err(e) => show(
            last.as_mut(),
            "Mute or unmute did not work",
            &e.to_string(),
            true,
        ),
    };
    if let Err(e) = shown {
        eprintln!("warning: the notification was not shown: {e}");
    }
    done
}

/// Holds the number of the last notification.
fn last() -> Result<File> {
    let runtime = paths::runtime_dir()?;
    paths::create_private_dir(&runtime)?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(runtime.join("mute-notice"))?;
    file.lock()?;
    Ok(file)
}

/// A string as `gdbus` reads it.
fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// `gdbus` comes in the same package as `gsettings`, which sets the key.
fn show(last: Option<&mut File>, title: &str, body: &str, urgent: bool) -> Result<()> {
    let mut old = String::new();
    if let Some(file) = &last {
        (&mut &**file).take(20).read_to_string(&mut old)?;
    }
    // One that is still shown would tell the wrong state.
    let replaces = old.trim().parse().unwrap_or(0_u32);
    // An urgent one is also shown when the user does not want to be disturbed, and stays until it is seen.
    let urgency = if urgent { 2 } else { 1 };
    let out = Command::new("gdbus")
        .args(["call", "--session", "--timeout", "5"])
        .args(["--dest", "org.freedesktop.Notifications"])
        .args(["--object-path", "/org/freedesktop/Notifications"])
        .args(["--method", "org.freedesktop.Notifications.Notify"])
        .args([&quoted(NAME), &replaces.to_string(), "\"\""])
        .args([&quoted(title), &quoted(&escaped(body)), "[]"])
        .args([&format!("{{\"urgency\": <byte {urgency}>}}"), "5000"])
        .stdin(Stdio::null())
        .output()?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().into());
    }
    if let Some(file) = last {
        // The answer is `(uint32 5,)`.
        let answer = String::from_utf8_lossy(&out.stdout);
        let number = answer.trim().trim_start_matches("(uint32 ");
        file.set_len(0)?;
        file.rewind()?;
        file.write_all(number.trim_end_matches(",)").as_bytes())?;
    }
    Ok(())
}
