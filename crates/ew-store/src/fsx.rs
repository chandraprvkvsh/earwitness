//! File access relative to open directories that never follows a link below the data directory. Names come from
//! reading a directory, so they hold no separators, and a link can be removed but not walked through.

use crate::{Error, MEETINGS, Result};
use rustix::fs::{AtFlags, FileType, Mode, OFlags};
use rustix::io::Errno;
use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::OwnedFd;
use std::path::Path;

const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);

#[derive(Debug)]
pub struct Dir(OwnedFd);

pub struct Entry {
    pub name: CString,
    pub is_dir: bool,
    /// A regular file, not a directory, link or anything else.
    pub is_file: bool,
    pub bytes: u64,
}

fn io_error(e: Errno) -> Error {
    Error::Io(io::Error::from(e))
}

impl Dir {
    /// The data directory itself may be a link that the user made.
    pub fn open(path: &Path) -> Result<Self> {
        rustix::fs::open(path, DIRECTORY, Mode::empty())
            .map(Self)
            .map_err(io_error)
    }

    /// Open a subdirectory. `None` if there is nothing with that name; an error if it is a link or a file.
    pub fn child(&self, name: &CStr) -> Result<Option<Self>> {
        match rustix::fs::openat(&self.0, name, DIRECTORY | OFlags::NOFOLLOW, Mode::empty()) {
            Ok(fd) => Ok(Some(Self(fd))),
            Err(Errno::NOENT) => Ok(None),
            Err(Errno::LOOP | Errno::NOTDIR) => {
                Err(Error::Unsafe(name.to_string_lossy().into_owned()))
            }
            Err(e) => Err(io_error(e)),
        }
    }

    pub fn entries(&self) -> Result<Vec<Entry>> {
        let mut out = Vec::new();
        for entry in rustix::fs::Dir::read_from(&self.0).map_err(io_error)? {
            let name = entry.map_err(io_error)?.file_name().to_owned();
            if matches!(name.as_bytes(), b"." | b"..") {
                continue;
            }
            let stat =
                rustix::fs::statat(&self.0, &name, AtFlags::SYMLINK_NOFOLLOW).map_err(io_error)?;
            let kind = FileType::from_raw_mode(stat.st_mode);
            out.push(Entry {
                name,
                is_dir: kind == FileType::Directory,
                is_file: kind == FileType::RegularFile,
                bytes: stat.st_size.max(0) as u64,
            });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    /// Remove a file or a link (not what it points to).
    pub fn unlink(&self, name: &CStr) -> Result<()> {
        self.remove(name, AtFlags::empty())
    }

    pub fn rmdir(&self, name: &CStr) -> Result<()> {
        self.remove(name, AtFlags::REMOVEDIR)
    }

    fn remove(&self, name: &CStr, flags: AtFlags) -> Result<()> {
        match rustix::fs::unlinkat(&self.0, name, flags) {
            Ok(()) | Err(Errno::NOENT) => Ok(()),
            Err(e) => Err(io_error(e)),
        }
    }

    /// Through the standard library, which makes macOS empty the drive's cache too (`F_FULLFSYNC`); a plain
    /// `fsync` does not.
    pub fn sync(&self) -> Result<()> {
        Ok(File::from(self.0.try_clone()?).sync_all()?)
    }

    /// Contents of a regular file in this directory, or `None` if there is none.
    pub fn read(&self, name: &CStr) -> Result<Option<Vec<u8>>> {
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let mut file = match rustix::fs::openat(&self.0, name, flags, Mode::empty()) {
            Ok(fd) => File::from(fd),
            Err(Errno::NOENT) => return Ok(None),
            Err(Errno::LOOP) => return Err(Error::Unsafe(name.to_string_lossy().into_owned())),
            Err(e) => return Err(io_error(e)),
        };
        if !file.metadata()?.is_file() {
            return Err(Error::Unsafe(name.to_string_lossy().into_owned()));
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok(Some(bytes))
    }
}

/// The `meetings` directory of a data directory, and one meeting in it if it exists. `id` must be validated.
pub fn open_meeting(root: &Path, id: &str) -> Result<(Dir, Option<Dir>)> {
    if !crate::valid_id(id) {
        return Err(Error::InvalidId);
    }
    let meetings = Dir::open(root)?
        .child(&cstring(MEETINGS))?
        .ok_or_else(|| Error::Io(io::ErrorKind::NotFound.into()))?;
    let meeting = meetings.child(&cstring(id))?;
    Ok((meetings, meeting))
}

pub fn cstring(name: &str) -> CString {
    CString::new(name).expect("names used here have no NUL")
}
