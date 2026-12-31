//! Replaces the fragmented recordings of a meeting with normal files for playback. The new file takes its place only
//! after it has been checked, and only then is the recording removed. Otherwise the recording alone is kept.

use crate::{EventSink, Result, pipeline_error};
use ew_types::{Event, Track, paths};
use rustix::fs::{FlockOperation, flock};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

/// Largest fragment index that is read into memory. Two seconds of pictures need a few hundred bytes.
const MAX_MOOF: u64 = 1 << 20;
/// Most that a torn write can leave behind: far more than two seconds of pictures. A longer rest means that a
/// length field is damaged and good data may follow it.
pub const MAX_TORN: u64 = 16 << 20;

/// Make the playback files of a meeting and remove the recordings that they fully replace. Safe to repeat.
/// Returns how many playback files were made. A recording that a recorder still holds is skipped.
///
/// `make` writes the file for playback. `check` says why that file cannot replace the recording, which must have the
/// given number of pictures.
pub fn recover(
    meeting: &Path,
    sink: &dyn EventSink,
    make: fn(&Path, &Path) -> Result<()>,
    check: fn(&Path, &Path, u64) -> std::result::Result<(), String>,
) -> Result<usize> {
    let mut made = 0;
    // A link in place of one of our directories could make us write or remove files elsewhere.
    for dir in ["parts", "derived"] {
        ensure_no_link(&meeting.join(dir))?;
    }
    let mut parts: Vec<_> = fs::read_dir(meeting.join("parts"))?
        .filter_map(|e| {
            let e = e.ok()?;
            let number = e.file_name().to_str()?.parse::<u32>().ok()?;
            e.file_type().ok()?.is_dir().then_some(number)
        })
        .collect();
    parts.sort_unstable();
    for part in parts {
        let original = format!("parts/{part:03}/{}", Track::Screen.file_name());
        let source = meeting.join(&original);
        let file = format!("derived/screen-{part:03}.mp4");
        let target = meeting.join(&file);
        if !source.symlink_metadata().is_ok_and(|m| m.is_file()) {
            continue;
        }
        // Held until the end of this part. The recorder holds it while it writes.
        let lock = File::open(&source)?;
        if flock(&lock, FlockOperation::NonBlockingLockExclusive).is_err() {
            continue;
        }
        paths::create_private_dir(&meeting.join("derived"))?;
        let failed = |message: String| {
            sink.emit(Event::TrackFailed {
                track: Track::Screen,
                part,
                message,
            });
        };
        match remux(&source, &target, make, check) {
            Ok(Ok(())) => {
                made += 1;
                sink.emit(Event::PlaybackFileReady {
                    track: Track::Screen,
                    part,
                    file,
                });
                // The playback file must be findable after a power cut before the original goes.
                paths::sync_dir(meeting)?;
                if let Some(meetings) = meeting.parent() {
                    paths::sync_dir(meetings)?;
                }
                fs::remove_file(&source)?;
                paths::sync_dir(&meeting.join(format!("parts/{part:03}")))?;
                sink.emit(Event::OriginalRemoved {
                    track: Track::Screen,
                    part,
                    file: original,
                });
            }
            Ok(Err(why)) => failed(format!("the recording is kept: {why}")),
            Err(e) => failed(format!("no playback file: {e}")),
        }
    }
    Ok(made)
}

fn ensure_no_link(path: &Path) -> Result<()> {
    match path.symlink_metadata() {
        Ok(m) if !m.is_dir() => Err(pipeline_error(format!(
            "{} is not a directory",
            path.display()
        ))),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// What the complete fragments of a fragmented MP4 hold.
#[derive(Debug, Default)]
pub struct Intact {
    /// Length of the leading part of the file that holds only complete fragments.
    pub length: u64,
    pub fragments: usize,
    /// Pictures that the indexes of those fragments list.
    pub pictures: u64,
    /// Whatever follows is a fragment that was cut short, not damage with more data behind it.
    pub clean: bool,
}

/// Count the pictures listed by a fragment index (the `trun` boxes in `moof/traf`).
fn listed(mut boxes: &[u8]) -> u64 {
    let mut count = 0;
    while boxes.len() >= 8 {
        let length = u32::from_be_bytes(boxes[..4].try_into().expect("4 bytes")) as usize;
        if length < 8 || length > boxes.len() {
            break;
        }
        match &boxes[4..8] {
            b"traf" => count += listed(&boxes[8..length]),
            b"trun" if length >= 16 => {
                count += u64::from(u32::from_be_bytes(
                    boxes[12..16].try_into().expect("4 bytes"),
                ));
            }
            _ => {}
        }
        boxes = &boxes[length..];
    }
    count
}

pub fn scan(path: &Path) -> io::Result<Intact> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    let mut intact = Intact {
        clean: true,
        ..Intact::default()
    };
    let (mut at, mut pictures) = (0u64, 0u64);
    // Fragments are numbered from 1, and each index is followed by its data.
    let (mut sequence, mut indexed) = (0u32, false);
    let mut header = [0u8; 16];
    while size - at >= 8 {
        file.seek(SeekFrom::Start(at))?;
        file.read_exact(&mut header[..8])?;
        let mut length = u64::from(u32::from_be_bytes([
            header[0], header[1], header[2], header[3],
        ]));
        let kind: [u8; 4] = header[4..8].try_into().expect("4 bytes");
        // What the recorder writes. Anything else is damage.
        if !matches!(
            &kind,
            b"ftyp" | b"moov" | b"moof" | b"mdat" | b"mfra" | b"free"
        ) {
            intact.clean = false;
        }
        let mut head = 8;
        if length == 1 {
            if size - at < 16 {
                break;
            }
            file.read_exact(&mut header[8..])?;
            length = u64::from_be_bytes(header[8..].try_into().expect("8 bytes"));
            head = 16;
        }
        if length < head {
            intact.clean = false;
            break;
        }
        if length > size - at {
            break;
        }
        // A fragment is an index (moof) followed by its data (mdat).
        match &kind {
            b"moof" => {
                if length > MAX_MOOF {
                    intact.clean = false;
                    break;
                }
                let mut body = vec![0; (length - head) as usize];
                file.seek(SeekFrom::Start(at + head))?;
                file.read_exact(&mut body)?;
                let number = sequence_number(&body);
                intact.clean &= !indexed && number == sequence.checked_add(1);
                sequence = number.unwrap_or(sequence);
                indexed = true;
                pictures += listed(&body);
            }
            b"mdat" => {
                intact.clean &= indexed;
                indexed = false;
                intact.fragments += 1;
                intact.pictures = pictures;
                intact.length = at + length;
            }
            _ => {
                intact.clean &= !indexed;
                intact.length = at + length;
            }
        }
        at += length;
    }
    intact.clean &= size - intact.length <= MAX_TORN;
    // A torn write leaves one unfinished box. Another fragment inside it means that its length is wrong.
    if intact.clean && size - at > 8 {
        let mut rest = Vec::new();
        file.seek(SeekFrom::Start(at + 8))?;
        file.take(MAX_TORN).read_to_end(&mut rest)?;
        intact.clean = !rest.windows(4).any(|w| w == b"moof" || w == b"mdat");
    }
    Ok(intact)
}

/// The number in the `mfhd` box of a fragment index.
fn sequence_number(mut boxes: &[u8]) -> Option<u32> {
    while boxes.len() >= 8 {
        let length = u32::from_be_bytes(boxes[..4].try_into().ok()?) as usize;
        if length < 8 || length > boxes.len() {
            break;
        }
        if &boxes[4..8] == b"mfhd" && length >= 16 {
            return Some(u32::from_be_bytes(boxes[12..16].try_into().ok()?));
        }
        boxes = &boxes[length..];
    }
    None
}

/// Make `target`, if what can be made fully replaces `source`. The inner result says why not.
fn remux(
    source: &Path,
    target: &Path,
    make: fn(&Path, &Path) -> Result<()>,
    check: fn(&Path, &Path, u64) -> std::result::Result<(), String>,
) -> Result<std::result::Result<(), String>> {
    let intact = scan(source)?;
    if intact.fragments == 0 {
        return Err(pipeline_error("the recording has no complete fragment"));
    }
    let work = target.with_extension("part");
    let _ = fs::remove_file(&work);
    let cut = target.with_extension("cut");
    let _ = fs::remove_file(&cut);
    let mut input = source;
    if intact.length < source.metadata()?.len() {
        // The end was torn by a crash. Work on a copy without it and leave the recording alone.
        let mut out = paths::create_private_file(&cut)?;
        io::copy(&mut File::open(source)?.take(intact.length), &mut out)?;
        input = &cut;
    }
    // Checked under the work name, so that `target` only ever holds a file that passed.
    let outcome = make(input, &work).and_then(|()| {
        File::open(&work)?.sync_all()?;
        if !intact.clean {
            return Ok(Err("it is damaged before its end".to_owned()));
        }
        if let Err(why) = check(input, &work, intact.pictures) {
            return Ok(Err(why));
        }
        fs::rename(&work, target)?;
        if let Some(dir) = target.parent() {
            paths::sync_dir(dir)?;
        }
        Ok(Ok(()))
    });
    let _ = fs::remove_file(&cut);
    // Gone already if it was renamed.
    let _ = fs::remove_file(&work);
    outcome
}
