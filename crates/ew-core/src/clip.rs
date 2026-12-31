//! Exporting a stretch of a meeting's sound as a WAV file.

use crate::recording::Result;
use ew_audio::{SAMPLE_RATE, parts, read_part};
use ew_types::job::Report;
use ew_types::{Track, paths};
use std::io::Write;
use std::path::Path;

/// Longer ones are rather a copy of the meeting.
const MAX_MS: u64 = 60 * 60 * 1000;

fn at(ms: u64) -> usize {
    (ms * SAMPLE_RATE as u64 / 1000) as usize
}

/// Write the sound from `from_ms` to `to_ms`, 16 kHz mono, with the given tracks added up. `out` must not exist.
/// Returns what could not be read. Without any sound in that time nothing is written.
pub fn export(
    meeting: &Path,
    from_ms: u64,
    to_ms: u64,
    tracks: &[Track],
    out: &Path,
) -> Result<Vec<String>> {
    if to_ms <= from_ms {
        return Err("the end of the clip must come after its start".into());
    }
    if to_ms - from_ms > MAX_MS {
        return Err("a clip can be one hour at most".into());
    }
    let mut mix = vec![0_i32; at(to_ms - from_ms)];
    let mut warnings = Vec::new();
    let mut heard = false;
    let mut end = 0;
    for (part, starts) in parts(meeting).map_err(|e| e.to_string())? {
        for track in tracks {
            let Some(&start) = starts.get(track.as_str()).filter(|s| **s < to_ms) else {
                continue;
            };
            let sound = read_part(meeting, part, *track, &mut |r| {
                if let Report::Warning { message } = r {
                    warnings.push(message);
                }
                Ok(())
            })
            .map_err(|e| e.to_string())?;
            // Where the file begins in the clip, or the clip in the file.
            let (skip, into) = (
                at(from_ms.saturating_sub(start)),
                at(start.saturating_sub(from_ms)),
            );
            for (i, sample) in sound.samples.iter().skip(skip).enumerate() {
                let Some(m) = mix.get_mut(into + i) else {
                    break;
                };
                *m += i32::from(*sample);
                heard = true;
                end = end.max(into + i + 1);
            }
        }
    }
    if !heard {
        return Err("there is no sound in this time; it may have been deleted".into());
    }
    // The meeting may end before the clip does.
    mix.truncate(end);
    let bytes = (mix.len() * 2) as u32;
    let mut wav = Vec::with_capacity(44 + bytes as usize);
    let rate = SAMPLE_RATE as u32;
    wav.extend(b"RIFF");
    wav.extend((36 + bytes).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16_u32.to_le_bytes());
    // PCM, one channel.
    wav.extend(1_u16.to_le_bytes());
    wav.extend(1_u16.to_le_bytes());
    wav.extend(rate.to_le_bytes());
    wav.extend((rate * 2).to_le_bytes());
    wav.extend(2_u16.to_le_bytes());
    wav.extend(16_u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(bytes.to_le_bytes());
    for sample in mix {
        let sample = sample.clamp(i16::MIN.into(), i16::MAX.into()) as i16;
        wav.extend(sample.to_le_bytes());
    }
    let mut file = paths::create_private_file(out).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => {
            format!("{} already exists; it is not replaced", out.display()).into()
        }
        _ => Box::<dyn std::error::Error + Send + Sync>::from(e),
    })?;
    file.write_all(&wav)?;
    file.sync_all()?;
    Ok(warnings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_clip_needs_sound_and_a_time_that_makes_sense() {
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("clip.wav");
        fs::create_dir_all(tmp.path().join("parts/001")).unwrap();
        fs::write(tmp.path().join("parts/001/mic.flac"), b"torn").unwrap();
        let all = [Track::Mic, Track::Remote];
        for (from, to) in [(5, 5), (5, 4), (0, MAX_MS + 1), (0, 1000)] {
            assert!(export(tmp.path(), from, to, &all, &out).is_err());
            assert!(!out.exists());
        }
    }
}
