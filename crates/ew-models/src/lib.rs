//! The model files: what they are, where they come from, and how they are checked. Downloads happen only when the
//! user asks for them, with `curl`, and nothing is sent but the request for the file.

mod convert;

use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("no model is named {0:?}")]
    Unknown(String),
    #[error("the {0} model is missing; run `models pull`")]
    Missing(String),
    #[error("{0} is not the expected file (its size or SHA-256 differs)")]
    Mismatch(String),
    #[error("cannot download {url}: {why}")]
    Download { url: String, why: String },
    #[error("not enough disk space: {needed} MB needed, {free} MB free")]
    Space { needed: u64, free: u64 },
    #[error("cannot convert the model: {0}")]
    Convert(String),
    #[error(transparent)]
    Io(#[from] io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checked {
    pub name: String,
    pub bytes: u64,
    pub sha256: String,
    /// Absent for a file that is made on this computer.
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Model {
    pub name: String,
    pub purpose: String,
    pub page: String,
    pub licence: String,
    /// What is made from the downloads. Without it the download itself is used.
    pub result: Option<Checked>,
    pub file: Vec<Checked>,
}

/// Where downloads come from.
pub enum From<'a> {
    Internet,
    /// A directory that holds files the user fetched some other way.
    Directory(&'a Path),
}

/// All models, in the order they are needed.
pub fn all() -> Vec<Model> {
    #[derive(Deserialize)]
    struct Manifest {
        model: Vec<Model>,
    }
    toml::from_str::<Manifest>(include_str!("../files.toml"))
        .expect("files.toml is checked by a test")
        .model
}

pub fn find(name: &str) -> Result<Model> {
    all()
        .into_iter()
        .find(|m| m.name == name)
        .ok_or_else(|| Error::Unknown(name.to_owned()))
}

/// The path of a model that a worker is about to load.
pub fn ready(dir: &Path, name: &str) -> Result<PathBuf> {
    let model = find(name)?;
    if !model.present(dir) {
        return Err(Error::Missing(name.to_owned()));
    }
    // Small enough to check every time. The speech model was checked when it was made.
    if model.used_bytes() < 100_000_000 {
        model.verify(dir)?;
    }
    Ok(model.path(dir))
}

/// SHA-256 of what is read, in hexadecimal, and its length.
fn digest(mut from: impl Read, to: &mut impl Write) -> io::Result<(String, u64)> {
    let mut hash = Sha256::new();
    let mut buf = vec![0; 1 << 20];
    let mut len = 0;
    loop {
        let n = match from.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        hash.update(&buf[..n]);
        to.write_all(&buf[..n])?;
        len += n as u64;
    }
    Ok((hex(&hash.finalize()), len))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl Checked {
    /// Whether the file at `path` has the right size. Quick; [`Checked::verify`] is thorough.
    fn right_size(&self, path: &Path) -> bool {
        fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == self.bytes)
    }

    fn verify(&self, path: &Path) -> Result<()> {
        if self.right_size(path) && digest(File::open(path)?, &mut io::sink())?.0 == self.sha256 {
            return Ok(());
        }
        Err(Error::Mismatch(path.display().to_string()))
    }

    fn fetch(&self, dir: &Path, from: &From<'_>) -> Result<PathBuf> {
        let path = dir.join(&self.name);
        if self.verify(&path).is_ok() {
            return Ok(path);
        }
        let part = dir.join(format!("{}.part", self.name));
        match from {
            From::Directory(source) => {
                let _ = fs::remove_file(&part);
                let mut out = ew_types::paths::create_private_file(&part)?;
                digest(File::open(source.join(&self.name))?, &mut out)?;
            }
            From::Internet => {
                let url = self.url.as_deref().expect("a download has an address");
                if fs::metadata(&part).is_ok_and(|m| m.len() >= self.bytes) {
                    fs::remove_file(&part)?;
                }
                if !part.exists() {
                    ew_types::paths::create_private_file(&part)?;
                }
                download(url, &part, self.bytes)?;
            }
        }
        if let Err(e) = self.verify(&part) {
            // Continuing a wrong file would never end well.
            fs::remove_file(&part)?;
            return Err(e);
        }
        File::open(&part)?.sync_all()?;
        fs::rename(&part, &path)?;
        Ok(path)
    }
}

/// Attempts in a row that bring nothing before a download is given up.
const FRUITLESS: u32 = 6;
/// The wait after the first of them; it doubles each time, so that a network that is away for a minute is waited out.
const WAIT: Duration = Duration::from_secs(if cfg!(test) { 0 } else { 2 });

/// Run `attempt` until it succeeds. A large file over a bad line may be cut off many times; that is fine for as long
/// as it grows. curl's own `--retry` is not used: together with `--continue-at` it left a wrong file behind.
fn persist(to: &Path, mut attempt: impl FnMut() -> Result<()>) -> Result<()> {
    let size = || fs::metadata(to).map_or(0, |m| m.len());
    let mut fruitless = 0;
    loop {
        let before = size();
        let Err(e) = attempt() else {
            return Ok(());
        };
        fruitless = if size() > before { 0 } else { fruitless + 1 };
        if fruitless >= FRUITLESS {
            return Err(e);
        }
        if fruitless > 0 {
            std::thread::sleep(WAIT * 2u32.pow(fruitless - 1));
        }
    }
}

fn download(url: &str, to: &Path, bytes: u64) -> Result<()> {
    let failed = |why: String| Error::Download {
        url: url.to_owned(),
        why,
    };
    persist(to, || {
        let status = Command::new("curl")
            // First, so that no personal curl configuration takes part.
            .arg("--disable")
            .args(["--proto", "=https", "--proto-redir", "=https"])
            .args(["--fail", "--location", "--progress-bar", "--show-error"])
            .args(["--connect-timeout", "30"])
            // A line that stays silent is cut and taken up again.
            .args(["--speed-limit", "1", "--speed-time", "60"])
            .args(["--max-filesize", &bytes.to_string()])
            // Go on where an interrupted download ended.
            .args(["--continue-at", "-"])
            .arg("--output")
            .arg(to)
            .arg("--")
            .arg(url)
            .status()
            .map_err(|e| failed(format!("curl did not start: {e}")))?;
        if !status.success() {
            return Err(failed(format!("curl ended with {status}")));
        }
        Ok(())
    })
}

impl Model {
    /// The file that is used in the end.
    fn used(&self) -> &Checked {
        self.result.as_ref().unwrap_or(&self.file[0])
    }

    pub fn path(&self, dir: &Path) -> PathBuf {
        dir.join(&self.used().name)
    }

    pub fn download_bytes(&self) -> u64 {
        self.file.iter().map(|f| f.bytes).sum()
    }

    pub fn used_bytes(&self) -> u64 {
        self.used().bytes
    }

    /// Whether it is there, judged by its size.
    pub fn present(&self, dir: &Path) -> bool {
        self.used().right_size(&self.path(dir))
    }

    /// Check the SHA-256 of the file that is used.
    pub fn verify(&self, dir: &Path) -> Result<()> {
        self.used().verify(&self.path(dir))
    }

    /// Download, check and, if needed, convert. Does nothing if the model is already there and right.
    pub fn pull(&self, dir: &Path, from: &From<'_>, say: &mut dyn FnMut(&str)) -> Result<()> {
        ew_types::paths::create_private_dir(dir)?;
        if self.verify(dir).is_ok() {
            say("already there, SHA-256 checked");
            return Ok(());
        }
        let Some(result) = &self.result else {
            space(dir, self.download_bytes())?;
            for file in &self.file {
                file.fetch(dir, from)?;
            }
            say("SHA-256 checked");
            return Ok(());
        };
        let original = dir.join(format!("{}-original", self.name));
        let have: u64 = fs::read_dir(&original)
            .into_iter()
            .flatten()
            .filter_map(|e| Some(e.ok()?.metadata().ok()?.len()))
            .sum();
        space(
            dir,
            (self.download_bytes() + result.bytes).saturating_sub(have),
        )?;
        ew_types::paths::create_private_dir(&original)?;
        for file in &self.file {
            file.fetch(&original, from)?;
        }
        say("SHA-256 checked; converting");
        let part = dir.join(format!("{}.part", result.name));
        let _ = fs::remove_file(&part);
        convert::tara(&original, &part)?;
        result.verify(&part)?;
        fs::rename(&part, dir.join(&result.name))?;
        ew_types::paths::sync_dir(dir)?;
        // Only the files this program put there.
        for file in &self.file {
            fs::remove_file(original.join(&file.name))?;
        }
        let _ = fs::remove_dir(&original);
        say("converted, SHA-256 checked");
        Ok(())
    }
}

fn space(dir: &Path, needed: u64) -> Result<()> {
    let s = rustix::fs::statvfs(dir).map_err(io::Error::from)?;
    let free = s.f_bavail * s.f_frsize;
    // Leave room for the rest of the system.
    let needed = needed + (1 << 30);
    if free < needed {
        return Err(Error::Space {
            needed: needed >> 20,
            free: free >> 20,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_download_goes_on_as_long_as_the_file_grows() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("part");
        let cut = || Err(Error::Mismatch("cut".into()));
        let mut n = 0;
        persist(&file, || {
            n += 1;
            fs::write(&file, vec![0; n]).unwrap();
            if n < 3 * FRUITLESS as usize {
                cut()
            } else {
                Ok(())
            }
        })
        .unwrap();
        assert_eq!(n, 3 * FRUITLESS as usize);
        let mut tries = 0;
        assert!(
            persist(&file, || {
                tries += 1;
                cut()
            })
            .is_err()
        );
        assert_eq!(tries, FRUITLESS);
    }

    #[test]
    fn the_manifest_is_complete_and_pinned() {
        let models = all();
        assert_eq!(models.len(), 4);
        for m in &models {
            assert!(!m.file.is_empty() && !m.licence.is_empty());
            for f in m.file.iter().chain(&m.result) {
                assert!(f.sha256.len() == 64 && f.bytes > 0, "{}", f.name);
                assert!(!f.name.contains('/'));
            }
            assert!(m.file.iter().all(|f| {
                f.url
                    .as_deref()
                    .is_some_and(|u| u.starts_with("https://") && !u.contains("/main/"))
            }));
        }
        assert!(find("nope").is_err());
    }

    fn small(content: &[u8]) -> Model {
        Model {
            name: "small".into(),
            purpose: String::new(),
            page: String::new(),
            licence: "MIT".into(),
            result: None,
            file: vec![Checked {
                name: "f.bin".into(),
                bytes: content.len() as u64,
                sha256: digest(content, &mut io::sink()).unwrap().0,
                url: None,
            }],
        }
    }

    #[test]
    fn a_wrong_file_is_refused_and_leaves_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let (source, dir) = (tmp.path().join("from"), tmp.path().join("models"));
        fs::create_dir(&source).unwrap();
        let model = small(b"right");
        fs::write(source.join("f.bin"), b"wrong").unwrap();
        let from = From::Directory(&source);
        let err = model.pull(&dir, &from, &mut |_| {}).unwrap_err();
        assert!(matches!(err, Error::Mismatch(_)), "{err}");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        assert!(!model.present(&dir));

        fs::write(source.join("f.bin"), b"right").unwrap();
        model.pull(&dir, &from, &mut |_| {}).unwrap();
        assert!(model.present(&dir) && model.verify(&dir).is_ok());
        // Damage of the same size is found by the full check, and pulling again repairs it.
        fs::write(dir.join("f.bin"), b"wrong").unwrap();
        assert!(model.present(&dir) && model.verify(&dir).is_err());
        model.pull(&dir, &from, &mut |_| {}).unwrap();
        assert!(model.verify(&dir).is_ok());
    }
}
