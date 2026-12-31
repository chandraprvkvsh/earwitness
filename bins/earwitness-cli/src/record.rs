//! `record` commands. The work is done by `ew_core::recording`.

use clap::{Args, Subcommand};
use ew_core::recording::{self, Live, Result, Said};
use ew_types::clock;
use std::path::PathBuf;

#[derive(Subcommand)]
pub enum Command {
    /// Start recording
    Start(Start),
    /// Stop recording and finish the files
    Stop,
    /// Show what is being recorded
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Record silence instead of the microphone. Muting inside a call app does not do this.
    Mute {
        /// Turn the microphone back on
        #[arg(long)]
        off: bool,
        /// Mute, or turn the microphone back on if it is muted. For a key of your desktop
        #[arg(long, conflicts_with = "off")]
        toggle: bool,
        /// Also show the result as a notification of a Linux desktop, for a key: it shows no output
        #[arg(long)]
        notify: bool,
    },
    /// Finish the files of recordings that were cut off, and interrupted deletions
    Recover { meeting: Option<PathBuf> },
}

#[derive(Args)]
pub struct Start {
    /// Also record a screen or window; the desktop asks which one. On macOS this is the main display
    #[arg(long)]
    video: bool,
    #[arg(long)]
    title: Option<String>,
    /// Test video instead of the screen: test-ball, test-flash, pipewire:NODE, or on macOS
    /// display:NUMBER
    #[arg(long, hide = true, requires = "video")]
    video_source: Option<String>,
    /// x264 (default) or nvenc
    #[arg(long, requires = "video")]
    encoder: Option<String>,
    /// Warn after this many seconds of silence
    #[arg(long, default_value_t = 60)]
    silence_secs: u64,
}

pub fn run(command: Command) -> Result<()> {
    match command {
        Command::Start(args) => {
            let start = recording::Start {
                video: args.video,
                title: args.title,
                video_source: args.video_source,
                encoder: args.encoder,
                silence_secs: args.silence_secs,
            };
            recording::start(&start, &mut say).map(|_| ())
        }
        Command::Stop => stop(),
        Command::Status { json } => status(json),
        Command::Mute {
            off,
            toggle,
            notify,
        } => mute((!toggle).then_some(!off), notify),
        Command::Recover { meeting } => recording::recover(meeting.as_deref(), &mut say),
    }
}

pub fn say(what: Said) {
    match what {
        Said::Info(text) => println!("{text}"),
        Said::Warning(text) => eprintln!("warning: {text}"),
    }
}

fn stop() -> Result<()> {
    let Some(saved) = recording::stop(&mut say)? else {
        return Ok(());
    };
    println!("Saved {}", saved.dir.display());
    for f in &saved.files {
        println!("  {} ({} KB)", f.path, f.bytes.div_ceil(1024));
    }
    crate::speech::start_in_background(&saved.root);
    Ok(())
}

/// `None`: the other state.
fn mute(muted: Option<bool>, notify: bool) -> Result<()> {
    let switch = || muted.map_or_else(recording::toggle_mute, recording::mute);
    let status = if notify {
        crate::notice::with(switch)?
    } else {
        switch()?
    };
    println!(
        "Microphone {}",
        if status.mic_muted { "muted" } else { "on" }
    );
    for w in &status.warnings {
        eprintln!("warning: {w}");
    }
    Ok(())
}

fn status(json: bool) -> Result<()> {
    let Some(Live {
        recording,
        starting,
        finishing,
        meeting: now,
        status: all,
    }) = recording::status()?
    else {
        if json {
            println!("{}", serde_json::json!({ "recording": false }));
        } else {
            println!("Not recording");
        }
        return Ok(());
    };
    if json {
        println!(
            "{}",
            serde_json::json!({ "recording": recording, "meeting": now, "status": all })
        );
        return Ok(());
    }
    let seconds = clock::wall_ms().saturating_sub(now.started_wall_ms) / 1000;
    let word = if finishing {
        "Stopped, finishing the files"
    } else if starting {
        "Starting (`record stop` cancels it)"
    } else if recording {
        "Recording"
    } else {
        "Cut off (run `record stop` to finish the files)"
    };
    println!(
        "{word}, {}:{:02}, {}",
        seconds / 60,
        seconds % 60,
        now.dir.display()
    );
    for t in &all.tracks {
        let level = level(t.recent_db.or(t.peak_db));
        let device = t
            .device
            .as_ref()
            .map_or(String::new(), |d| format!(", {d}"));
        let muted = if t.track == ew_types::Track::Mic && all.mic_muted {
            ", MUTED"
        } else {
            ""
        };
        println!(
            "  {}: {} s, {} KB{level}{muted}{device}",
            t.track.as_str(),
            t.recorded_ms / 1000,
            t.bytes.div_ceil(1024)
        );
    }
    for w in &all.warnings {
        println!("  warning: {w}");
    }
    // A microphone that macOS does not allow may give no error that says so: it gives nothing, or silence.
    let mic = |w: &String| w.starts_with("mic: silent for") || w == "mic: not recording, retrying";
    if cfg!(target_os = "macos") && all.warnings.iter().any(mic) {
        println!(
            "  if you did not expect this, allow the microphone under System Settings > Privacy & Security > Microphone"
        );
    }
    Ok(())
}

/// The level of a track in `record status`. -200 stands for digital silence.
fn level(db: Option<f64>) -> String {
    match db {
        Some(db) if db <= -200.0 => ", silent".into(),
        Some(db) => format!(", peak {db:.0} dB"),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn digital_silence_is_a_word() {
        assert_eq!(super::level(Some(-200.0)), ", silent");
        assert_eq!(super::level(Some(-23.4)), ", peak -23 dB");
        assert_eq!(super::level(None), "");
    }
}
