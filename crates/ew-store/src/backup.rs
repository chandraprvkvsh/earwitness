//! A copy of the database from before an upgrade of its schema, to go back to if the upgrade is not wanted. It holds
//! everything the database held, so it goes as soon as the user deletes anything, and after [`KEEP`] in any case.

use crate::{Result, schema};
use ew_types::paths;
use rusqlite::Connection;
use std::fs::{self, File};
use std::io;
use std::path::Path;
use std::time::{Duration, SystemTime};

pub const BACKUP_FILE: &str = "earwitness.db.before-upgrade";
/// A copy that is being written.
const PART: &str = "earwitness.db.before-upgrade.part";
const KEEP: Duration = Duration::from_secs(14 * 24 * 60 * 60);

/// Copy a database of an older version. The caller holds the data directory.
pub(crate) fn before_upgrade(conn: &Connection, root: &Path) -> Result<()> {
    let have: u32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    // A new database has nothing to keep.
    if have == 0 || have as usize >= schema::MIGRATIONS.len() {
        return Ok(());
    }
    let part = root.join(PART);
    gone(&part)?;
    // SQLite writes into an empty file and keeps its mode.
    paths::create_private_file(&part)?;
    let name = part
        .to_str()
        .ok_or_else(|| io::Error::other("the data directory has a name that is not text"))?;
    conn.execute("VACUUM INTO ?1", [name])?;
    File::open(&part)?.sync_all()?;
    fs::rename(&part, root.join(BACKUP_FILE))?;
    paths::sync_dir(root)?;
    Ok(())
}

pub(crate) fn remove(root: &Path) -> Result<()> {
    let copy = gone(&root.join(BACKUP_FILE))?;
    let part = gone(&root.join(PART))?;
    if copy || part {
        paths::sync_dir(root)?;
    }
    Ok(())
}

/// Best effort: an old copy that cannot be removed now is tried again, and a deletion insists.
pub(crate) fn expire(root: &Path) {
    let old = fs::symlink_metadata(root.join(BACKUP_FILE))
        .and_then(|m| m.modified())
        .is_ok_and(|made| {
            SystemTime::now()
                .duration_since(made)
                .is_ok_and(|age| age > KEEP)
        });
    if old {
        let _ = remove(root);
    }
}

/// Whether there was something to remove.
fn gone(path: &Path) -> io::Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}
