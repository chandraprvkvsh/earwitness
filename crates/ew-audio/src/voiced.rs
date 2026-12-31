//! A second opinion on speech. The detector takes typing and rattling for speech now and then, and the speech
//! model then writes whole sentences for it. Voices have a pitch in every word that is not whispered; knocks do not.

use crate::SAMPLE_RATE;

/// 40 ms, moved by 20 ms.
const WINDOW: usize = SAMPLE_RATE / 25;
const STEP: usize = WINDOW / 2;
/// Pitch from 400 Hz down to 70 Hz.
const LAGS: std::ops::RangeInclusive<usize> = SAMPLE_RATE / 400..=SAMPLE_RATE / 70;
/// How alike a window and its shifted copy have to be. Noise stays below 0.2.
const ALIKE: f32 = 0.5;
/// This many windows are enough. A short "haan" has more.
const ENOUGH: usize = 3;

/// Whether some of the sound has a pitch.
pub fn has_voice(samples: &[i16]) -> bool {
    let longest = *LAGS.end();
    let mut found = 0;
    let mut at = 0;
    while at + WINDOW + longest <= samples.len() {
        let x: Vec<f32> = samples[at..at + WINDOW + longest]
            .iter()
            .map(|&s| f32::from(s))
            .collect();
        if LAGS
            .step_by(2)
            .any(|lag| alike(&x[..WINDOW], &x[lag..lag + WINDOW]) >= ALIKE)
        {
            found += 1;
            if found >= ENOUGH {
                return true;
            }
        }
        at += STEP;
    }
    false
}

fn alike(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len() as f32;
    let (ma, mb) = (a.iter().sum::<f32>() / n, b.iter().sum::<f32>() / n);
    let (mut ab, mut aa, mut bb) = (0.0, 0.0, 0.0);
    for (x, y) in a.iter().zip(b) {
        let (x, y) = (x - ma, y - mb);
        ab += x * y;
        aa += x * x;
        bb += y * y;
    }
    // Rounding makes a pattern of its own in sound this faint.
    if aa.min(bb) / n < 1.0 {
        return 0.0;
    }
    ab / (aa * bb).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn random(seed: &mut u32) -> f32 {
        *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (*seed >> 8) as f32 / (1 << 23) as f32 - 1.0
    }

    #[test]
    fn a_voice_has_a_pitch_and_knocks_do_not() {
        let mut seed = 5;
        let mut knocks = vec![0_i16; SAMPLE_RATE * 10];
        for k in 0..60 {
            let at = k * 2_600 + (random(&mut seed).abs() * 1_000.0) as usize;
            for i in 0..150 {
                knocks[at + i] = (random(&mut seed) * 9_000.0 * (1.0 - i as f32 / 150.0)) as i16;
            }
        }
        assert!(!has_voice(&knocks));
        let hiss: Vec<i16> = (0..80_000)
            .map(|_| (random(&mut seed) * 3_000.0) as i16)
            .collect();
        assert!(!has_voice(&hiss));
        assert!(!has_voice(&[0; 80_000]) && !has_voice(&[]));
        // A quarter of a second at 140 Hz with overtones, in noise.
        let voice: Vec<i16> = (0..SAMPLE_RATE / 4)
            .map(|i| {
                let t = std::f32::consts::TAU * 140.0 * i as f32 / SAMPLE_RATE as f32;
                (400.0 * (t.sin() + 0.5 * (2.0 * t).sin() + random(&mut seed) * 0.5)) as i16
            })
            .collect();
        assert!(has_voice(&voice));
    }
}
