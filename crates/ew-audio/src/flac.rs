//! Reading recordings as 16 kHz mono.

use crate::SAMPLE_RATE;
use crate::resample::Resampler;
use ew_types::job::Report;
use ew_types::worker::{Result as Worked, Say};
use ew_types::{Track, journal};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;

#[derive(Debug, thiserror::Error)]
#[error("cannot read the recording: {0}")]
pub struct Error(String);

/// 16-bit samples take half the memory of floats, which matters for hours of sound.
#[derive(Debug, Default)]
pub struct Sound {
    pub samples: Vec<i16>,
    /// Why reading stopped before the end of the file, as after a crash while recording.
    pub damage: Option<String>,
}

impl Sound {
    pub fn floats(&self, range: std::ops::Range<usize>) -> Vec<f32> {
        let end = range.end.min(self.samples.len());
        self.samples[range.start.min(end)..end]
            .iter()
            .map(|&s| f32::from(s) / 32768.0)
            .collect()
    }
}

/// Read a FLAC file. One that was cut off gives everything up to the damage.
pub fn read_flac(path: &Path) -> Result<Sound, Error> {
    let flac = |e: claxon::Error| Error(e.to_string());
    let file = File::open(path).map_err(|e| Error(e.to_string()))?;
    let mut reader =
        claxon::FlacReader::new(BufReader::with_capacity(1 << 20, file)).map_err(flac)?;
    let info = reader.streaminfo();
    let scale = 1.0 / (1_u32 << (info.bits_per_sample - 1)) as f32;
    let mut resampler = Resampler::new(info.sample_rate as usize, SAMPLE_RATE);
    let mut samples = Vec::new();
    let mut resampled = Vec::new();
    let mut keep = |from: &mut Vec<f32>| {
        samples.extend(from.drain(..).map(|x| (x * 32768.0).round() as i16));
    };
    let mut blocks = reader.blocks();
    let mut buffer = Vec::new();
    let mut mono = Vec::new();
    let mut damage = None;
    loop {
        match blocks.read_next_or_eof(buffer) {
            Ok(Some(block)) => {
                let channels = block.channels();
                for i in 0..block.duration() {
                    let sum: i64 = (0..channels).map(|c| i64::from(block.sample(c, i))).sum();
                    mono.push(sum as f32 / channels as f32 * scale);
                }
                if mono.len() >= info.sample_rate as usize {
                    resampler.push(&mono, &mut resampled);
                    keep(&mut resampled);
                    mono.clear();
                }
                buffer = block.into_buffer();
            }
            Ok(None) => break,
            Err(e) => {
                damage = Some(e.to_string());
                break;
            }
        }
    }
    resampler.push(&mono, &mut resampled);
    resampler.finish(&mut resampled);
    keep(&mut resampled);
    Ok(Sound { samples, damage })
}

/// Notes what could be read of a meeting's files. One that is damaged is no harm while another gives sound. But if
/// none does, "nothing was said" would be a wrong answer.
#[derive(Debug, Default)]
pub struct Readable {
    sound: bool,
    damaged: Option<String>,
}

impl Readable {
    pub fn add(&mut self, part: u32, track: Track, sound: &Sound) {
        if !sound.samples.is_empty() {
            self.sound = true;
        } else if let Some(why) = &sound.damage {
            let name = track.as_str();
            self.damaged
                .get_or_insert_with(|| format!("part {part}, {name}: {why}"));
        }
    }

    pub fn check(self) -> Result<(), Error> {
        match self.damaged {
            Some(why) if !self.sound => Err(Error(why)),
            _ => Ok(()),
        }
    }
}

/// The parts that have sound, with the start of each file on the clock of the meeting.
pub fn parts(meeting: &Path) -> Worked<BTreeMap<u32, BTreeMap<&'static str, u64>>> {
    let starts = journal::timeline(&journal::read(meeting)?);
    let start = |track, part| {
        starts
            .iter()
            .find(|s| (s.0, s.1) == (track, part))
            .map(|s| s.2)
    };
    let mut out: BTreeMap<u32, BTreeMap<&'static str, u64>> = BTreeMap::new();
    for entry in std::fs::read_dir(meeting.join("parts"))? {
        let entry = entry?;
        let Some(part) = entry.file_name().to_str().and_then(|n| n.parse().ok()) else {
            continue;
        };
        for (track, other) in [(Track::Mic, Track::Remote), (Track::Remote, Track::Mic)] {
            if !entry.path().join(track.file_name()).is_file() {
                continue;
            }
            // A crash can come between making the file and noting its start. Its twin began at about that time.
            let at = start(track, part)
                .or_else(|| start(other, part))
                .or_else(|| starts.iter().map(|s| s.2).max())
                .unwrap_or(0);
            out.entry(part).or_default().insert(track.as_str(), at);
        }
    }
    if out.is_empty() {
        return Err("this meeting has no sound".into());
    }
    Ok(out)
}

/// The file of a track in a part of a meeting. Damage is reported, and what is left is used: a recorder that was
/// killed at once leaves an empty file, and the other files are still worth it.
pub fn read_part(meeting: &Path, part: u32, track: Track, say: Say<'_>) -> Worked<Sound> {
    let path = meeting
        .join(format!("parts/{part:03}"))
        .join(track.file_name());
    let name = format!("part {part}, {}", track.as_str());
    let sound = match read_flac(&path) {
        Ok(sound) => sound,
        Err(e) => {
            say(Report::Warning {
                message: format!("{name}: {e}"),
            })?;
            // An empty file is what a kill leaves. One with something in it that is no sound is damaged.
            let damaged = path.metadata().is_ok_and(|m| m.len() > 0);
            return Ok(Sound {
                damage: damaged.then_some(e.0),
                ..Sound::default()
            });
        }
    };
    if let Some(damage) = &sound.damage {
        let seconds = sound.samples.len() / SAMPLE_RATE;
        say(Report::Warning {
            message: format!("{name}: only the first {seconds} s can be read ({damage})"),
        })?;
    }
    Ok(sound)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The header of an empty file of 48 kHz mono 16-bit sound, as the recorder writes it.
    fn header() -> Vec<u8> {
        let mut head = b"fLaC\x80\x00\x00\x22\x10\x00\x10\x00".to_vec();
        head.extend([0; 6]);
        head.extend((48_000_u64 << 44 | 15 << 36).to_be_bytes());
        head.extend([0; 16]);
        head
    }

    fn checked(files: &[(Track, &[u8])]) -> Result<(), Error> {
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("parts/001");
        std::fs::create_dir_all(&part).unwrap();
        let mut readable = Readable::default();
        for &(track, bytes) in files {
            std::fs::write(part.join(track.file_name()), bytes).unwrap();
            let sound = read_part(dir.path(), 1, track, &mut |_| Ok(())).unwrap();
            readable.add(1, track, &sound);
        }
        readable.check()
    }

    #[test]
    fn a_file_that_is_no_sound_fails_only_if_nothing_else_is_there() {
        let junk = b"not sound at all".as_slice();
        let torn = [header(), vec![0xff, 0xf8, 1, 2, 3]].concat();
        let error = checked(&[(Track::Mic, junk)]).unwrap_err().to_string();
        assert!(error.contains("part 1, mic"), "{error}");
        assert!(checked(&[(Track::Mic, junk), (Track::Remote, &header())]).is_err());
        assert!(checked(&[(Track::Mic, &torn)]).is_err());
        // What a recorder that was killed at once leaves, or one that heard nothing.
        assert!(checked(&[(Track::Mic, b""), (Track::Remote, &header())]).is_ok());
    }
}
