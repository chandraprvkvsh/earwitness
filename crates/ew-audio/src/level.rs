//! Making faint and loud voices about equally loud. Speech detection adapts to the loudest person and then takes a
//! much quieter one for silence.

use crate::SAMPLE_RATE;

/// Gain is decided for blocks of 100 ms and changes evenly in between.
const BLOCK: usize = SAMPLE_RATE / 10;
/// Blocks on each side that are looked at: 1.5 s.
const AROUND: usize = 15;
/// RMS that the loudest block around is raised to.
const TARGET: f32 = 0.05;
/// 30 dB. More would turn the noise of an empty room into something.
const MOST: f32 = 32.0;

/// The sound with faint stretches raised. Loud ones stay as they are.
pub fn even(samples: &[i16]) -> Vec<f32> {
    let x: Vec<f32> = samples.iter().map(|&s| f32::from(s) / 32768.0).collect();
    let rms: Vec<f32> = x
        .chunks(BLOCK)
        .map(|b| (b.iter().map(|v| v * v).sum::<f32>() / b.len() as f32).sqrt())
        .collect();
    let gain: Vec<f32> = (0..rms.len())
        .map(|i| {
            let around = &rms[i.saturating_sub(AROUND)..(i + AROUND + 1).min(rms.len())];
            let loudest = around.iter().copied().fold(1e-9, f32::max);
            (TARGET / loudest).clamp(1.0, MOST)
        })
        .collect();
    x.iter()
        .enumerate()
        .map(|(i, v)| {
            // Between the middles of two blocks.
            let at = (i as f32 / BLOCK as f32 - 0.5).max(0.0);
            let a = (at as usize).min(gain.len() - 1);
            let b = (a + 1).min(gain.len() - 1);
            let g = gain[a] + (gain[b] - gain[a]) * (at - a as f32).min(1.0);
            (v * g).clamp(-1.0, 1.0)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(level: f32, seconds: usize) -> Vec<i16> {
        (0..seconds * SAMPLE_RATE)
            .map(|i| ((i as f32 * 0.1).sin() * level * 32768.0 * 1.414) as i16)
            .collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    #[test]
    fn raises_the_faint_and_leaves_the_loud() {
        let sound = [tone(0.1, 6), tone(0.004, 6), tone(0.0005, 6)].concat();
        let out = even(&sound);
        assert_eq!(out.len(), sound.len());
        let part = |from: usize| rms(&out[(from + 2) * SAMPLE_RATE..(from + 4) * SAMPLE_RATE]);
        assert!((part(0) - 0.1).abs() < 0.001);
        assert!((part(6) - TARGET).abs() < 0.002, "{}", part(6));
        assert!((part(12) - 0.0005 * MOST).abs() < 0.002, "{}", part(12));
        assert!(even(&[]).is_empty());
        assert_eq!(even(&[0; 100]), vec![0.0; 100]);
    }
}
