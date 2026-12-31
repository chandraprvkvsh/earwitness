//! Where data and runtime files live, and how to create them privately.

use crate::brand;
use rustix::fs::{FlockOperation, flock};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

fn no_dir(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, format!("{what} is not set"))
}

const MAC: bool = cfg!(target_os = "macos");

/// Directory holding all recordings.
pub fn data_dir() -> io::Result<PathBuf> {
    data_dir_from(env_dir, MAC)
}

/// Per-login directory for sockets and the pointer to the current recording.
pub fn runtime_dir() -> io::Result<PathBuf> {
    runtime_dir_from(env_dir, MAC)
}

/// Where a Mac app keeps its files.
fn mac_support(home: &Path) -> PathBuf {
    home.join("Library/Application Support").join(brand::NAME)
}

fn data_dir_from(env: impl Fn(&str) -> Option<PathBuf>, mac: bool) -> io::Result<PathBuf> {
    if let Some(dir) = env(brand::DATA_DIR_ENV) {
        return Ok(dir);
    }
    if let Some(dir) = env("XDG_DATA_HOME") {
        return Ok(dir.join(brand::SLUG));
    }
    let home = env("HOME").ok_or_else(|| no_dir("HOME"))?;
    Ok(if mac {
        mac_support(&home)
    } else {
        home.join(".local/share").join(brand::SLUG)
    })
}

/// macOS cleans its own directories for temporary files, which would lose the pointer to a recording, and gives
/// different ones to different programs. So there it is next to the recordings.
fn runtime_dir_from(env: impl Fn(&str) -> Option<PathBuf>, mac: bool) -> io::Result<PathBuf> {
    if let Some(dir) = env("XDG_RUNTIME_DIR") {
        return Ok(dir.join(brand::SLUG));
    }
    match env("HOME") {
        Some(home) if mac => Ok(mac_support(&home).join("run")),
        _ => Err(no_dir("XDG_RUNTIME_DIR")),
    }
}

/// Directory in the data directory for the model files.
pub const MODELS: &str = "models";

/// Path of the pointer to the recording in progress.
pub fn current_file() -> io::Result<PathBuf> {
    Ok(runtime_dir()?.join("current.json"))
}

/// Control socket of the audio or video recorder.
pub fn socket(source: crate::Source) -> io::Result<PathBuf> {
    Ok(runtime_dir()?.join(format!("{}.sock", source.as_str())))
}

/// Create a directory and its parents with mode 0700. Existing directories are left as they are.
pub fn create_private_dir(path: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)
}

/// Create a new file with mode 0600. Fails if it exists.
pub fn create_private_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

/// Replace a small private file atomically.
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    let _ = fs::remove_file(&tmp);
    let mut file = create_private_file(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(&tmp, path)?;
    // Or the old file may be back after a power cut.
    match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => sync_dir(dir),
        _ => sync_dir(Path::new(".")),
    }
}

/// Reserve the next free `parts/NNN/<file>` in a meeting, without ever overwriting one.
/// Returns the part number and the path of the new, empty file.
pub fn reserve_part(meeting: &Path, file: &str) -> io::Result<(u32, PathBuf)> {
    // Never the meeting itself: a deleted meeting must not come back.
    let parts = meeting.join("parts");
    create_child_dir(&parts)?;
    for part in 1..=9999 {
        let dir = parts.join(format!("{part:03}"));
        create_child_dir(&dir)?;
        // The number is taken if only the playback file of an earlier recording is left.
        if file == crate::Track::Screen.file_name()
            && meeting
                .join(format!("derived/screen-{part:03}.mp4"))
                .exists()
        {
            continue;
        }
        let path = dir.join(file);
        match create_private_file(&path) {
            Ok(_) => {
                // Make the new names durable, not only the data written later.
                sync_dir(&dir)?;
                sync_dir(&parts)?;
                sync_dir(meeting)?;
                return Ok((part, path));
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("too many parts in this meeting"))
}

/// Make the names in a directory durable.
pub fn sync_dir(path: &Path) -> io::Result<()> {
    let dir = File::open(path)?;
    match dir.sync_all() {
        // On macOS that also empties the cache of the disk, which not every file system offers.
        Err(_) if MAC => Ok(rustix::fs::fsync(&dir)?),
        done => done,
    }
}

// The lock is on the meeting directory itself, so that there is no lock file that could be removed and made anew.

/// Held by a recorder for as long as it may write into a meeting. Waits while the meeting is being deleted, and
/// fails if it is gone.
pub fn hold_meeting(meeting: &Path) -> io::Result<File> {
    let dir = File::open(meeting)?;
    flock(&dir, FlockOperation::LockShared)?;
    if !meeting.is_dir() {
        return Err(io::ErrorKind::NotFound.into());
    }
    Ok(dir)
}

/// Exclusive use of a meeting, to remove from it. `None` if a recorder holds it.
pub fn claim_meeting(meeting: &Path) -> io::Result<Option<File>> {
    let dir = File::open(meeting)?;
    match flock(&dir, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(Some(dir)),
        Err(rustix::io::Errno::WOULDBLOCK) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Whether a recorder holds the meeting.
pub fn meeting_held(meeting: &Path) -> io::Result<bool> {
    match claim_meeting(meeting) {
        Ok(claim) => Ok(claim.is_none()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Held in the data directory by the process that runs jobs, so that there is only one.
pub const RUNNER_LOCK: &str = "runner.lock";
/// Held in the data directory by a worker process, which may outlive its runner for a moment.
pub const WORKER_LOCK: &str = "worker.lock";
/// Held in the data directory by a deletion that needs the worker to stop. A lock and not a file that says so,
/// because it cannot be left behind by a crash.
pub const STOP_LOCK: &str = "stop.lock";

/// Take an exclusive lock on a file, creating it if needed. `None` if another process has it.
pub fn try_lock(path: &Path) -> io::Result<Option<File>> {
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)?;
    match flock(&file, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(Some(file)),
        Err(rustix::io::Errno::WOULDBLOCK) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Create one directory with mode 0700 unless it exists. Its parent must exist.
fn create_child_dir(path: &Path) -> io::Result<()> {
    match DirBuilder::new().mode(0o700).create(path) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn each_system_has_its_own_directories() {
        let env = |set: &'static [(&str, &str)]| {
            move |name: &str| {
                let found = set.iter().find(|(n, _)| *n == name);
                found.map(|(_, dir)| PathBuf::from(dir))
            }
        };
        let home = env(&[("HOME", "/home-of-x"), ("TMPDIR", "/var/folders/x")]);
        let support = "/home-of-x/Library/Application Support/Earwitness";
        assert_eq!(data_dir_from(home, true).unwrap(), Path::new(support));
        let run = runtime_dir_from(home, true).unwrap();
        assert_eq!(run, Path::new(support).join("run"));
        // The path of a socket has at most 103 bytes there, and a user name up to 31 or so.
        assert!(run.join("audio.sock").as_os_str().len() + 40 < 104 + 1);
        assert_eq!(
            data_dir_from(home, false).unwrap(),
            Path::new("/home-of-x/.local/share/earwitness")
        );
        assert!(runtime_dir_from(home, false).is_err());
        let set = env(&[
            ("HOME", "/home-of-x"),
            ("EARWITNESS_DATA_DIR", "/d"),
            ("XDG_RUNTIME_DIR", "/r"),
        ]);
        for mac in [true, false] {
            assert_eq!(data_dir_from(set, mac).unwrap(), Path::new("/d"));
            let run = runtime_dir_from(set, mac).unwrap();
            assert_eq!(run, Path::new("/r/earwitness"));
        }
    }

    #[test]
    fn a_deleted_meeting_is_never_recreated() {
        let dir = tempfile::tempdir().unwrap();
        let meeting = dir.path().join("gone");
        assert!(reserve_part(&meeting, "mic.flac").is_err());
        assert!(!meeting.exists());
    }

    #[test]
    fn a_held_meeting_is_seen() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!meeting_held(dir.path()).unwrap());
        let (one, two) = (
            hold_meeting(dir.path()).unwrap(),
            hold_meeting(dir.path()).unwrap(),
        );
        drop(one);
        assert!(meeting_held(dir.path()).unwrap());
        drop(two);
        assert!(!meeting_held(dir.path()).unwrap());
    }

    #[test]
    fn parts_are_private_and_never_reused() {
        let dir = tempfile::tempdir().unwrap();
        let (one, first) = reserve_part(dir.path(), "mic.flac").unwrap();
        fs::write(&first, b"keep").unwrap();
        let (two, _) = reserve_part(dir.path(), "mic.flac").unwrap();
        let (other, _) = reserve_part(dir.path(), "screen.mp4").unwrap();
        assert_eq!((one, two, other), (1, 2, 1));
        fs::create_dir(dir.path().join("derived")).unwrap();
        fs::write(dir.path().join("derived/screen-002.mp4"), b"keep").unwrap();
        fs::remove_file(dir.path().join("parts/001/screen.mp4")).unwrap();
        assert_eq!(reserve_part(dir.path(), "screen.mp4").unwrap().0, 1);
        assert_eq!(reserve_part(dir.path(), "screen.mp4").unwrap().0, 3);
        assert_eq!(fs::read(&first).unwrap(), b"keep");
        assert_eq!(
            first.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
        let part_dir = first.parent().unwrap().metadata().unwrap();
        assert_eq!(part_dir.permissions().mode() & 0o777, 0o700);
    }
}
