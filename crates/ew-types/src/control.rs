//! Control protocol of a running recorder: one JSON request line and one JSON reply line per connection.

use crate::{Source, Track, paths};
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

/// How the recorder's reason begins when macOS does not let it record. The app has guidance for it.
pub const NOT_ALLOWED: &str = "macOS does not allow recording";
/// The end of a warning about a track for the same reason, after its name.
pub const TRACK_NOT_ALLOWED: &str = "not allowed by macOS, retrying";
/// Before a line on the standard output of a recorder: why a track does not record. For the supervisor.
pub const FAILED: &str = "failed ";

/// Longest accepted request or reply.
pub const MAX_LINE: u64 = 64 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Status,
    Mute { muted: bool },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "reply", rename_all = "snake_case")]
pub enum Reply {
    Status(Status),
    Error { message: String },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Status {
    pub tracks: Vec<TrackStatus>,
    pub mic_muted: bool,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackStatus {
    pub track: Track,
    pub part: u32,
    pub recorded_ms: u64,
    pub bytes: u64,
    /// Latest peak level in dBFS (audio only).
    pub peak_db: Option<f64>,
    /// The loudest of the last seconds in dBFS (audio only). Missing from a recorder of an older version.
    #[serde(default)]
    pub recent_db: Option<f64>,
    pub device: Option<String>,
    /// Samples inserted and removed to keep the file on the clock (audio only).
    pub samples_added: u64,
    pub samples_dropped: u64,
}

/// Pointer to the recording in progress, kept in the runtime directory.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Current {
    pub id: String,
    pub dir: PathBuf,
    pub video: bool,
    pub started_wall_ms: u64,
    /// Nothing is recorded yet. Whoever removes the pointer now cancels the start.
    #[serde(default)]
    pub starting: bool,
}

/// Send one request to the audio or video recorder.
pub fn call(source: Source, request: &Request) -> io::Result<Reply> {
    let mut stream = UnixStream::connect(paths::socket(source)?)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut line = serde_json::to_vec(request)?;
    line.push(b'\n');
    stream.write_all(&line)?;
    let mut reply = String::new();
    BufReader::new(stream.take(MAX_LINE)).read_line(&mut reply)?;
    Ok(serde_json::from_str(&reply)?)
}
