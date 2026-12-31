//! Append-only meeting journal, one JSON object per line. Several processes may append at once.

use crate::clock;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

pub const FILE: &str = "journal.jsonl";

/// One recorded track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Track {
    Mic,
    Remote,
    Screen,
}

impl Track {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mic => "mic",
            Self::Remote => "remote",
            Self::Screen => "screen",
        }
    }

    pub const fn file_name(self) -> &'static str {
        match self {
            Self::Mic => "mic.flac",
            Self::Remote => "remote.flac",
            Self::Screen => "screen.mp4",
        }
    }
}

/// The process that wrote a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Audio,
    Video,
    Cli,
}

impl Source {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Audio => "audio",
            Self::Video => "video",
            Self::Cli => "cli",
        }
    }
}

/// Why a track records a given device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteReason {
    /// The system default device.
    Default,
    /// An app that uses both microphone and speakers plays there, or for the microphone track, records from there.
    CallApp,
    /// The previous device was silent while something played here.
    Search,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    MeetingStarted {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        video: bool,
    },
    ProcessStarted {
        pid: u32,
        version: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        boot_id: Option<String>,
    },
    /// Time zero of the file is `start_mono_ns` on the monotonic clock.
    TrackStarted {
        track: Track,
        part: u32,
        file: String,
        codec: String,
        start_mono_ns: u64,
    },
    TrackStopped {
        track: Track,
        part: u32,
        duration_ms: u64,
        bytes: u64,
    },
    TrackFailed {
        track: Track,
        part: u32,
        message: String,
    },
    DeviceChanged {
        track: Track,
        device: String,
        reason: RouteReason,
    },
    MicMuted {
        muted: bool,
    },
    SilenceStarted {
        track: Track,
        after_s: u64,
    },
    SilenceEnded {
        track: Track,
    },
    Suspended {
        ms: u64,
    },
    LowDisk {
        free_bytes: u64,
        video_stopped: bool,
    },
    ShareDeclined,
    ShareEnded,
    PlaybackFileReady {
        track: Track,
        part: u32,
        file: String,
    },
    /// The fragmented recording was removed, because the playback file made from it holds all of it.
    OriginalRemoved {
        track: Track,
        part: u32,
        file: String,
    },
    ProcessStopped,
    MeetingStopped,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub v: u32,
    pub wall_ms: u64,
    pub mono_ns: u64,
    pub source: Source,
    #[serde(flatten)]
    pub event: Event,
}

/// Open handle for appending to a meeting's journal.
#[derive(Debug)]
pub struct Journal {
    file: File,
    source: Source,
}

impl Journal {
    pub fn open(meeting: &Path, source: Source) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .mode(0o600)
            // A link must not make us write elsewhere.
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
            .open(meeting.join(FILE))?;
        Ok(Self { file, source })
    }

    /// Whether the last line was left unfinished, by a crash or by a write that failed part of the way.
    fn torn(&mut self) -> io::Result<bool> {
        if self.file.seek(SeekFrom::End(0))? == 0 {
            return Ok(false);
        }
        self.file.seek(SeekFrom::End(-1))?;
        let mut last = [0];
        self.file.read_exact(&mut last)?;
        Ok(last != *b"\n")
    }

    /// Append one record and wait until it is on disk.
    pub fn write(&mut self, event: Event) -> io::Result<()> {
        let record = Record {
            v: 1,
            wall_ms: clock::wall_ms(),
            mono_ns: clock::mono_ns(),
            source: self.source,
            event,
        };
        // Close off a torn line, so that this record starts on its own line.
        let mut line = if self.torn()? {
            vec![b'\n']
        } else {
            Vec::new()
        };
        serde_json::to_writer(&mut line, &record)?;
        line.push(b'\n');
        // A single append, so that records of concurrent writers do not mix.
        self.file.write_all(&line)?;
        self.file.sync_data()
    }
}

/// Read all intact records. Torn or unknown lines are skipped.
pub fn read(meeting: &Path) -> io::Result<Vec<Record>> {
    Ok(parse(&fs::read(meeting.join(FILE))?))
}

/// The intact records in the bytes of a journal.
pub fn parse(bytes: &[u8]) -> Vec<Record> {
    bytes
        .split(|b| *b == b'\n')
        .filter_map(|line| serde_json::from_slice(line).ok())
        .collect()
}

/// The last journaled mute state. A restarted recorder must not silently unmute the microphone.
pub fn last_mute(records: &[Record]) -> bool {
    records
        .iter()
        .rev()
        .find_map(|r| match r.event {
            Event::MicMuted { muted } => Some(muted),
            _ => None,
        })
        .unwrap_or(false)
}

/// When each recorded file begins, in milliseconds from the first one. Files that the journal does not mention are
/// missing here.
///
/// The monotonic clock is used within one boot. Across a restart of the computer, or where the boot is not known,
/// only the wall clock is left.
pub fn timeline(records: &[Record]) -> Vec<(Track, u32, u64)> {
    let mut boots: Vec<(Source, &Option<String>)> = Vec::new();
    let mut starts = Vec::new();
    for r in records {
        match &r.event {
            Event::ProcessStarted { boot_id, .. } => boots.push((r.source, boot_id)),
            Event::TrackStarted {
                track,
                part,
                start_mono_ns,
                ..
            } => {
                let boot = boots.iter().rev().find(|(s, _)| *s == r.source);
                let ago = r.mono_ns.saturating_sub(*start_mono_ns) / 1_000_000;
                starts.push((
                    *track,
                    *part,
                    boot.and_then(|(_, b)| b.as_deref()),
                    *start_mono_ns,
                    r.wall_ms.saturating_sub(ago),
                ));
            }
            _ => {}
        }
    }
    let Some(&(_, _, boot, mono, wall)) = starts.first() else {
        return Vec::new();
    };
    let offsets: Vec<i64> = starts
        .iter()
        .map(|&(_, _, b, m, w)| {
            // Two unknown boots may well be two boots.
            if b.is_some() && b == boot {
                (m as i64 - mono as i64) / 1_000_000
            } else {
                w as i64 - wall as i64
            }
        })
        .collect();
    let first = offsets.iter().copied().min().unwrap_or(0);
    starts
        .iter()
        .zip(offsets)
        .map(|(s, o)| (s.0, s.1, (o - first) as u64))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn survives_a_torn_line() {
        let dir = tempfile::tempdir().unwrap();
        let mut j = Journal::open(dir.path(), Source::Audio).unwrap();
        j.write(Event::MicMuted { muted: true }).unwrap();
        j.file.write_all(br#"{"v":1,"wall_ms":12,"ev"#).unwrap();
        drop(j);
        let mut j = Journal::open(dir.path(), Source::Video).unwrap();
        j.write(Event::ShareEnded).unwrap();
        let records = read(dir.path()).unwrap();
        let events: Vec<_> = records.iter().map(|r| &r.event).collect();
        assert_eq!(
            events,
            [&Event::MicMuted { muted: true }, &Event::ShareEnded]
        );
        assert!(last_mute(&records));
    }

    #[test]
    fn a_partial_write_does_not_swallow_the_next_record() {
        let dir = tempfile::tempdir().unwrap();
        let mut j = Journal::open(dir.path(), Source::Audio).unwrap();
        // What a full disk leaves of a record, while the same process goes on writing.
        j.file.write_all(br#"{"v":1,"wall_ms":12,"ev"#).unwrap();
        j.write(Event::MicMuted { muted: true }).unwrap();
        assert!(last_mute(&read(dir.path()).unwrap()));
    }

    #[test]
    fn unknown_boots_are_never_taken_for_the_same_one() {
        let rec = |wall_ms, mono_ms: u64, event| Record {
            v: 1,
            wall_ms,
            mono_ns: mono_ms * 1_000_000,
            source: Source::Audio,
            event,
        };
        let process = || Event::ProcessStarted {
            pid: 1,
            version: String::new(),
            boot_id: None,
        };
        let track = |part, ms: u64| Event::TrackStarted {
            track: Track::Mic,
            part,
            file: String::new(),
            codec: String::new(),
            start_mono_ns: ms * 1_000_000,
        };
        // The computer restarted between the two: the monotonic clock began again.
        let records = [
            rec(1_000_000, 500_000, process()),
            rec(1_000_100, 500_100, track(1, 500_100)),
            rec(1_060_000, 900, process()),
            rec(1_060_100, 1_000, track(2, 1_000)),
        ];
        assert_eq!(
            timeline(&records),
            [(Track::Mic, 1, 0), (Track::Mic, 2, 60_000)]
        );
    }

    #[test]
    fn unknown_events_from_a_newer_version_are_kept_readable() {
        let line = r#"{"v":2,"wall_ms":1,"mono_ns":2,"source":"cli","event":"later","x":1}"#;
        let record: Record = serde_json::from_str(line).unwrap();
        assert_eq!(record.event, Event::Unknown);
    }

    #[test]
    fn parts_share_one_timeline_even_across_a_reboot() {
        let rec = |wall_ms, mono_ms: u64, event| Record {
            v: 1,
            wall_ms,
            mono_ns: mono_ms * 1_000_000,
            source: Source::Audio,
            event,
        };
        let process = |boot: &str| Event::ProcessStarted {
            pid: 1,
            version: String::new(),
            boot_id: Some(boot.into()),
        };
        let track = |track, part, ms: u64| Event::TrackStarted {
            track,
            part,
            file: String::new(),
            codec: String::new(),
            start_mono_ns: ms * 1_000_000,
        };
        let records = [
            rec(1_000_000, 5_000, process("a")),
            rec(1_000_200, 5_200, track(Track::Mic, 1, 5_150)),
            rec(1_000_200, 5_200, track(Track::Remote, 1, 5_100)),
            // The wall clock was set back, which must not matter within a boot.
            rec(400_000, 65_200, track(Track::Mic, 2, 65_100)),
            rec(1_120_000, 900, process("b")),
            rec(1_120_100, 1_000, track(Track::Mic, 3, 900)),
        ];
        assert_eq!(
            timeline(&records),
            [
                (Track::Mic, 1, 50),
                (Track::Remote, 1, 0),
                (Track::Mic, 2, 60_000),
                (Track::Mic, 3, 119_900),
            ]
        );
        assert!(timeline(&[]).is_empty());
    }

    #[test]
    fn mute_state_defaults_to_off_and_uses_the_latest() {
        assert!(!last_mute(&[]));
        let rec = |muted| Record {
            v: 1,
            wall_ms: 0,
            mono_ns: 0,
            source: Source::Audio,
            event: Event::MicMuted { muted },
        };
        assert!(!last_mute(&[rec(true), rec(false)]));
    }
}
