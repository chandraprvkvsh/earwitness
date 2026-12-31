//! Which files make up the sound and picture of a meeting, and when each begins.

use crate::{Error, Result, Store, valid_id};
use ew_types::{Event, Track, journal};
use std::io;
use std::path::{Component, Path, PathBuf};

/// One file on the clock of the meeting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    /// Number of the artifact. The app plays files by this number and never by path.
    pub artifact: i64,
    pub track: Track,
    pub part: u32,
    pub start_ms: u64,
    /// Unknown after a crash.
    pub duration_ms: Option<u64>,
}

/// The files that can be played, in the order they begin. A screen recording is only playable as the file made for
/// that.
pub fn pieces(store: &Store, id: &str) -> Result<Vec<Piece>> {
    let details = store.show(id)?;
    let dir = store.meeting_dir(id)?;
    let records = match journal::read(&dir) {
        Ok(records) => records,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e.into()),
    };
    let starts = journal::timeline(&records);
    let start = |track, part| {
        starts
            .iter()
            .find(|s| (s.0, s.1) == (track, part))
            .map(|s| s.2)
    };
    let mut out: Vec<Piece> = details
        .files
        .iter()
        .filter_map(|f| {
            let (track, part) = playable(&f.path)?;
            // A crash can come between making a file and noting its start. Its twin began at about that time.
            let start_ms = start(track, part)
                .or_else(|| start(Track::Mic, part))
                .or_else(|| start(Track::Remote, part))
                .unwrap_or(0);
            let duration_ms = records.iter().find_map(|r| match r.event {
                Event::TrackStopped {
                    track: t,
                    part: p,
                    duration_ms,
                    ..
                } if (t, p) == (track, part) => Some(duration_ms),
                _ => None,
            });
            Some(Piece {
                artifact: f.id,
                track,
                part,
                start_ms,
                duration_ms,
            })
        })
        .collect();
    out.sort_by_key(|p| (p.start_ms, p.artifact));
    Ok(out)
}

fn playable(path: &str) -> Option<(Track, u32)> {
    if let Some(rest) = path.strip_prefix("derived/screen-") {
        return Some((Track::Screen, rest.strip_suffix(".mp4")?.parse().ok()?));
    }
    let (part, name) = path.strip_prefix("parts/")?.split_once('/')?;
    let track = [Track::Mic, Track::Remote]
        .into_iter()
        .find(|t| t.file_name() == name)?;
    Some((track, part.parse().ok()?))
}

/// Where a playable file is, and what it is. `None` if there is no such file or it may not be played.
pub fn file(store: &Store, artifact: i64) -> Result<Option<(String, PathBuf, &'static str)>> {
    let Some((meeting, path)) = store.artifact(artifact)? else {
        return Ok(None);
    };
    let Some((track, _)) = playable(&path) else {
        return Ok(None);
    };
    // The database is ours, but a path from it still must not lead anywhere else.
    let plain = Path::new(&path)
        .components()
        .all(|c| matches!(c, Component::Normal(_)));
    if !plain || !valid_id(&meeting) {
        return Err(Error::Unsafe(path));
    }
    let kind = match track {
        Track::Screen => "video/mp4",
        Track::Mic | Track::Remote => "audio/flac",
    };
    let full = store.meeting_dir(&meeting)?.join(path);
    Ok(Some((meeting, full, kind)))
}
