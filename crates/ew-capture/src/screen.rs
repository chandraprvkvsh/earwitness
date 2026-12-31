//! Writes encoded pictures of the screen as they come, in fragments of about two seconds.

use crate::mp4::{self, Format, Picture, TIMESCALE};
use crate::{Result, pipeline_error};
use std::io::Write;

/// A fragment ends at the first key frame after this time. The encoder is asked for one.
const FRAGMENT: u64 = 2 * TIMESCALE as u64;
/// It ends here in any case, so that an encoder that ignores the request cannot put much at risk.
const LONGEST: u64 = 2 * FRAGMENT;

/// `out` must not hold data back: a crash would lose it.
pub struct ScreenWriter<W: Write> {
    out: W,
    format: Option<Format>,
    sequence: u32,
    /// When the first picture was shown.
    start_ns: u64,
    /// Ticks from the start to the beginning of the open fragment.
    begins: u64,
    fragment: Vec<Picture>,
    /// The newest picture and its time in ticks. How long it stays is known when the next one comes.
    newest: Option<(u64, Picture)>,
}

impl<W: Write> ScreenWriter<W> {
    pub fn new(out: W) -> Self {
        Self {
            out,
            format: None,
            sequence: 0,
            start_ns: 0,
            begins: 0,
            fragment: Vec::new(),
            newest: None,
        }
    }

    fn ticks(&self, at_ns: u64) -> u64 {
        let ns = u128::from(at_ns.saturating_sub(self.start_ns));
        (ns * u128::from(TIMESCALE) / 1_000_000_000) as u64
    }

    /// Whether the picture of this time should be a key frame.
    pub fn wants_key(&self, at_ns: u64) -> bool {
        self.newest.is_none() || self.ticks(at_ns) >= self.begins + FRAGMENT
    }

    /// When the first picture was shown.
    pub fn start_ns(&self) -> Option<u64> {
        self.newest.as_ref().map(|_| self.start_ns)
    }

    /// Add a picture. After an error nothing more may be written: the file may end within a fragment.
    pub fn picture(&mut self, at_ns: u64, key: bool, data: Vec<u8>, format: &Format) -> Result<()> {
        match &self.format {
            Some(f) if f != format => {
                return Err(pipeline_error("the encoder changed its settings"));
            }
            Some(_) => {}
            None => {
                if !key {
                    return Err(pipeline_error("the first picture is not a key frame"));
                }
                self.out.write_all(&mp4::header(format))?;
                self.format = Some(format.clone());
                self.start_ns = at_ns;
            }
        }
        let mut at = self.ticks(at_ns);
        if let Some((before, _)) = self.newest {
            // No picture can be left out, because the next ones build on it. So never go back in time.
            at = at.max(before + 1);
        }
        self.close_newest(at);
        if (key || at >= self.begins + LONGEST) && !self.fragment.is_empty() {
            self.flush(at)?;
        }
        let picture = Picture {
            data,
            key,
            duration: 0,
        };
        self.newest = Some((at, picture));
        Ok(())
    }

    /// The newest picture was shown until `end`.
    fn close_newest(&mut self, end: u64) {
        if let Some((at, mut picture)) = self.newest.take() {
            picture.duration = u32::try_from(end.saturating_sub(at))
                .unwrap_or(u32::MAX)
                .max(1);
            self.fragment.push(picture);
        }
    }

    fn flush(&mut self, next: u64) -> Result<()> {
        self.sequence += 1;
        // In one piece, so that a crash cannot come between index and pictures more often than needed.
        let bytes = mp4::fragment(self.sequence, self.begins, &self.fragment);
        self.out.write_all(&bytes)?;
        self.fragment.clear();
        self.begins = next;
        Ok(())
    }

    /// Write what is left. The last picture was shown until `end_ns`.
    pub fn finish(mut self, end_ns: u64) -> Result<W> {
        let end = self.ticks(end_ns);
        self.close_newest(end);
        if !self.fragment.is_empty() {
            self.flush(end)?;
        }
        self.out.flush()?;
        Ok(self.out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mp4;
    use crate::recover::{recover, scan};
    use ew_types::Event;
    use std::fs::{self, File};
    use std::path::Path;

    const S: u64 = 1_000_000_000;

    fn format() -> Format {
        let sets = vec![vec![0x68, 1, 2], vec![0x67, 100, 0, 31, 9, 9]];
        Format::new(320, 200, sets).unwrap()
    }

    /// Not real pictures, but units with the right lengths. Each one is different.
    fn unit(i: u32) -> Vec<u8> {
        let mut unit = vec![0x65];
        unit.extend((0..50 + i % 7).map(|b| (b * 31 + i) as u8));
        [&(unit.len() as u32).to_be_bytes()[..], &unit].concat()
    }

    /// `count` pictures, ten in a second. Returns the length of the file after each.
    fn write(path: &Path, count: u32, keys: bool) -> Vec<u64> {
        let mut w = ScreenWriter::new(File::create(path).unwrap());
        let mut lengths = Vec::new();
        for i in 0..count {
            let at = 7 * S + u64::from(i) * S / 10;
            let key = i == 0 || keys && w.wants_key(at);
            w.picture(at, key, unit(i), &format()).unwrap();
            assert_eq!(w.start_ns(), Some(7 * S));
            lengths.push(fs::metadata(path).unwrap().len());
        }
        w.finish(7 * S + u64::from(count) * S / 10).unwrap();
        lengths
    }

    #[test]
    fn a_crash_loses_no_more_than_the_open_fragment() {
        let dir = tempfile::tempdir().unwrap();
        for (keys, every) in [(true, 20), (false, 40)] {
            let path = dir.path().join("screen.mp4");
            let lengths = write(&path, 105, keys);
            let bytes = fs::read(&path).unwrap();
            for (i, length) in lengths.iter().enumerate() {
                let cut = dir.path().join("cut.mp4");
                fs::write(&cut, &bytes[..*length as usize]).unwrap();
                let intact = scan(&cut).unwrap();
                assert!(intact.clean);
                assert_eq!(intact.length, *length);
                assert_eq!(intact.pictures, i as u64 / every * every, "{i}");
            }
            assert_eq!(scan(&path).unwrap().pictures, 105);
        }
    }

    #[test]
    fn the_recording_is_replaced_only_by_the_same_pictures() {
        let dir = tempfile::tempdir().unwrap();
        for count in [1, 9, 10, 11, 105] {
            let source = dir.path().join(format!("{count}.mp4"));
            write(&source, count, true);
            let target = dir.path().join(format!("{count}-out.mp4"));
            mp4::remux(&source, &target).unwrap();
            let count = u64::from(count);
            mp4::same(&source, &target, count).unwrap();
            assert!(mp4::same(&source, &target, count + 1).is_err());
            // Whatever is wrong with the new file is noticed, wherever it is among the pictures and their index.
            let good = fs::read(&target).unwrap();
            let bad = dir.path().join("bad.mp4");
            for part in [b"stts", b"stss", b"stsz", b"stco", b"avcC", b"mdat"] {
                let at = good.windows(4).position(|w| w == part).unwrap();
                let mut bytes = good.clone();
                let step = if part == b"mdat" { 40 } else { 11 };
                bytes[at + step] ^= 1;
                fs::write(&bad, &bytes).unwrap();
                assert!(mp4::same(&source, &bad, count).is_err(), "{part:?}");
            }
            for cut in (0..good.len()).step_by(41) {
                fs::write(&bad, &good[..cut]).unwrap();
                assert!(mp4::same(&source, &bad, count).is_err(), "cut at {cut}");
            }
        }
    }

    /// A damaged file is an error, never a crash of the program or an endless loop.
    #[test]
    fn damage_anywhere_is_survived() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("screen.mp4");
        write(&source, 45, true);
        let good = fs::read(&source).unwrap();
        for at in 0..good.len().min(1500) {
            for value in [0, 0x7f, 0xff] {
                let mut bytes = good.clone();
                bytes[at] = value;
                let meeting = dir.path().join("meeting");
                fs::create_dir_all(meeting.join("parts/001")).unwrap();
                let path = meeting.join("parts/001/screen.mp4");
                fs::write(&path, &bytes).unwrap();
                let made = recover(&meeting, &|_: Event| (), mp4::remux, mp4::same).unwrap();
                assert_eq!(made == 1, !path.exists());
                if made == 1 {
                    let kept = dir.path().join("kept.mp4");
                    fs::write(&kept, &bytes).unwrap();
                    let new = meeting.join("derived/screen-001.mp4");
                    mp4::same(&kept, &new, 45).unwrap_or_else(|e| panic!("{at}: {e}"));
                }
                fs::remove_dir_all(&meeting).unwrap();
            }
        }
    }

    #[test]
    fn times_never_go_back_and_the_format_never_changes() {
        let mut w = ScreenWriter::new(Vec::new());
        assert!(w.picture(S, false, unit(0), &format()).is_err());
        w.picture(S, true, unit(0), &format()).unwrap();
        w.picture(S, false, unit(1), &format()).unwrap();
        w.picture(S / 2, false, unit(2), &format()).unwrap();
        let other = Format {
            width: 10,
            ..format()
        };
        assert!(w.picture(2 * S, true, unit(3), &other).is_err());
        assert!(!w.finish(0).unwrap().is_empty());
    }
}
