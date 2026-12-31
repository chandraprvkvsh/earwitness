//! Growing files on disk.

use crate::Result;
use std::fs::File;
use std::path::Path;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

/// A recording of the screen warns below this and ends below the other, so that sound has room to go on.
pub const WARN_FREE: u64 = 10 << 30;
pub const STOP_FREE: u64 = 2 << 30;
/// How often recorded data is forced to disk, to limit the loss on a power cut.
const SYNC_EVERY: Duration = Duration::from_secs(2);

pub fn file_size(path: &Path) -> u64 {
    path.metadata().map_or(0, |m| m.len())
}

/// Forces a growing file to disk from its own thread, so that a slow disk does not stall capture.
pub struct Syncer {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Syncer {
    pub fn new(path: &Path) -> Result<Self> {
        let file = File::open(path)?;
        let (stop, stopped) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            while stopped.recv_timeout(SYNC_EVERY) == Err(mpsc::RecvTimeoutError::Timeout) {
                let _ = file.sync_data();
            }
            let _ = file.sync_all();
        });
        Ok(Self {
            stop: Some(stop),
            thread: Some(thread),
        })
    }
}

impl Drop for Syncer {
    fn drop(&mut self) {
        self.stop.take();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

pub fn free_bytes(path: &Path) -> Result<u64> {
    let s = rustix::fs::statvfs(path).map_err(std::io::Error::from)?;
    Ok(s.f_bavail * s.f_frsize)
}
