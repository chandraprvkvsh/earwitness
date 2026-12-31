//! Keeps recorders alive outside of this process. On Linux systemd does it. macOS gives permissions to the app that
//! started a program, and a launchd job is not started by an app, so there a small process of our own does the same:
//! it starts the recorder again after a crash and outlives the app and the command line.

use crate::program;
use crate::recording::Result;
use ew_types::Source;
use ew_types::brand::{AUDIO_UNIT, NAME, VIDEO_UNIT};
use std::ffi::OsStr;
use std::process::{self, Stdio};

pub(crate) const RECORDER: &str = "ew-recorder";

/// Debug builds use our own supervisor if this is set, so that it can be tested on Linux.
const OWN_ENV: &str = "EARWITNESS_SUPERVISOR";

pub(crate) fn systemd() -> bool {
    let own = cfg!(debug_assertions) && std::env::var_os(OWN_ENV).is_some();
    cfg!(target_os = "linux") && !own
}

fn unit(source: Source) -> &'static str {
    match source {
        Source::Video => VIDEO_UNIT,
        _ => AUDIO_UNIT,
    }
}

/// systemd's word for the state of a unit: active, activating, inactive, failed and so on.
fn state(unit: &str) -> Result<String> {
    let out = process::Command::new("systemctl")
        .args(["--user", "show", "-P", "ActiveState", unit])
        .output()?;
    if !out.status.success() {
        return Err("cannot talk to the systemd user manager".into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Whether a recorder runs, starts or stops.
pub(crate) fn is_running(source: Source) -> Result<bool> {
    if !systemd() {
        return crate::supervisor::is_running(source);
    }
    Ok(!matches!(
        state(unit(source))?.as_str(),
        "inactive" | "failed"
    ))
}

pub(crate) fn any_active() -> Result<bool> {
    Ok(is_running(Source::Audio)? || is_running(Source::Video)?)
}

/// Whether the unit under this name is the one this process asked for.
pub(crate) fn ours(source: Source, id: &str) -> bool {
    if !systemd() {
        return crate::supervisor::ours(source, id);
    }
    process::Command::new("systemctl")
        .args(["--user", "show", "-P", "Description", unit(source)])
        .output()
        .is_ok_and(|out| String::from_utf8_lossy(&out.stdout).contains(id))
}

/// Start a recorder for a meeting. With sound this waits until it is really being recorded.
pub(crate) fn launch(id: &str, source: Source, args: &[&OsStr]) -> Result<()> {
    if !systemd() {
        return crate::supervisor::launch(id, source, args);
    }
    let unit = unit(source);
    let properties: &[&str] = match source {
        // Wait here until sound is recorded.
        Source::Audio => &["Type=notify", "TimeoutStartSec=20", "WatchdogSec=60"],
        _ => &["Type=exec"],
    };
    let shared = [
        "Restart=on-failure",
        "RestartSec=200ms",
        // 3: the user declined to share the screen. 4: no permission.
        "RestartPreventExitStatus=3 4",
        "StartLimitIntervalSec=60",
        "StartLimitBurst=10",
        // Signal only the recorder, so that it can finish the files with its helpers alive.
        "KillMode=mixed",
        "TimeoutStopSec=60",
        "UMask=0077",
    ];
    let status = process::Command::new("systemd-run")
        .args(["--user", "--quiet", "--collect", "--expand-environment=no"])
        .arg(format!("--unit={unit}"))
        .arg(format!("--description={NAME} recorder {id}"))
        .args(
            shared
                .iter()
                .chain(properties)
                .map(|p| format!("--property={p}")),
        )
        .arg("--")
        .arg(program(RECORDER)?)
        .args(args)
        .stdin(Stdio::null())
        .status()?;
    if !status.success() {
        return Err(format!("{unit} did not start; see: journalctl --user -u {unit}").into());
    }
    Ok(())
}

/// Ask recorders to stop and wait. Look afterwards whether they run: one that has already gone is no error.
pub(crate) fn stop(sources: &[Source]) {
    if !systemd() {
        crate::supervisor::stop(sources);
        return;
    }
    let _ = process::Command::new("systemctl")
        .args(["--user", "stop"])
        .args(sources.iter().map(|s| unit(*s)))
        .stderr(Stdio::null())
        .status();
}
