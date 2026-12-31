//! Sound from the system as 16-bit mono, and keeping it on the clock. Pure logic, no system calls.

/// How the system lays out its samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub bits: u32,
    pub float: bool,
    pub big_endian: bool,
}

impl Layout {
    /// One sample between -1 and 1. `None` for a kind that is not known.
    fn read(self, bytes: &[u8]) -> Option<f32> {
        let mut b = [0u8; 8];
        let n = bytes.len();
        b.get_mut(..n)?.copy_from_slice(bytes);
        if self.big_endian {
            b[..n].reverse();
        }
        let low = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        Some(match (self.float, self.bits) {
            (true, 32) => f32::from_bits(low),
            (true, 64) => f64::from_le_bytes(b) as f32,
            (false, 16) => f32::from(low as u16 as i16) / 32768.0,
            // Shifted to the top, so that the sign is where it belongs.
            (false, 24) => ((low << 8) as i32) as f32 / 2_147_483_648.0,
            (false, 32) => (low as i32) as f32 / 2_147_483_648.0,
            _ => return None,
        })
    }
}

/// Mix all channels into one. Each buffer holds the given number of channels, one after the other; systems use one
/// buffer for all of them or one for each. `None` if the layout is not known.
pub fn to_mono(layout: Layout, buffers: &[(u32, &[u8])]) -> Option<Vec<i16>> {
    if !layout.bits.is_multiple_of(8) || layout.bits == 0 {
        return None;
    }
    let bytes = layout.bits as usize / 8;
    let channels: usize = buffers.iter().map(|b| b.0 as usize).sum();
    let frames = buffers
        .iter()
        .map(|(n, data)| data.len() / (bytes * (*n).max(1) as usize))
        .min()?;
    if channels == 0 {
        return None;
    }
    let mut mixed = vec![0f32; frames];
    for (n, data) in buffers {
        let n = *n as usize;
        for (sum, frame) in mixed.iter_mut().zip(data.chunks_exact(bytes * n.max(1))) {
            for sample in frame.chunks_exact(bytes) {
                *sum += layout.read(sample)?;
            }
        }
    }
    let scale = 32768.0 / channels as f32;
    // `as` keeps to the range and makes silence of what is not a number.
    Some(
        mixed
            .into_iter()
            .map(|x| (x * scale).round() as i16)
            .collect(),
    )
}

/// The loudest sample in dBFS. Digital silence is -200, because JSON cannot hold minus infinity.
pub fn peak_db(samples: &[i16]) -> f64 {
    let peak = samples.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
    if peak == 0 {
        return -200.0;
    }
    20.0 * (f64::from(peak) / 32768.0).log10()
}

/// Smaller differences between the clock and the number of samples are left alone.
const TOLERANCE_MS: i64 = 20;
/// A larger one is not filled with silence: a new file begins.
const MAX_GAP_MS: i64 = 10_000;

/// What to do so that a file stays on the clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Fit {
    /// Samples of silence to write first.
    pub add: u64,
    /// Samples to leave out at the beginning of the packet.
    pub drop: usize,
}

/// Compares the times of packets with how much has been written.
#[derive(Debug)]
pub struct Aligner {
    rate: u32,
    start_ns: u64,
    written: u64,
    pub added: u64,
    pub dropped: u64,
}

impl Aligner {
    pub fn new(rate: u32, start_ns: u64) -> Self {
        Self {
            rate,
            start_ns,
            written: 0,
            added: 0,
            dropped: 0,
        }
    }

    pub fn written_ms(&self) -> u64 {
        self.written * 1000 / u64::from(self.rate.max(1))
    }

    /// `None` if the packet is too far from where the file is.
    pub fn fit(&mut self, at_ns: u64, samples: usize) -> Option<Fit> {
        let rate = i128::from(self.rate);
        let since = i128::from(at_ns) - i128::from(self.start_ns);
        let ahead = since * rate / 1_000_000_000 - i128::from(self.written);
        let limit = |ms: i64| i128::from(ms) * rate / 1000;
        let mut fit = Fit::default();
        if ahead.abs() > limit(MAX_GAP_MS) {
            return None;
        } else if ahead > limit(TOLERANCE_MS) {
            fit.add = ahead as u64;
        } else if -ahead > limit(TOLERANCE_MS) {
            fit.drop = samples.min(-ahead as usize);
        }
        self.added += fit.add;
        self.dropped += fit.drop as u64;
        self.written += fit.add + (samples - fit.drop) as u64;
        Some(fit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FLOAT: Layout = Layout {
        bits: 32,
        float: true,
        big_endian: false,
    };

    fn floats(all: &[f32]) -> Vec<u8> {
        all.iter().flat_map(|f| f.to_le_bytes()).collect()
    }

    #[test]
    fn channels_are_mixed_however_they_are_laid_out() {
        let (left, right) = (floats(&[0.5, -1.0, 0.0]), floats(&[0.5, -1.0, 0.5]));
        let expected = Some(vec![16384, -32768, 8192]);
        assert_eq!(to_mono(FLOAT, &[(1, &left), (1, &right)]), expected);
        let together = floats(&[0.5, 0.5, -1.0, -1.0, 0.0, 0.5]);
        assert_eq!(to_mono(FLOAT, &[(2, &together)]), expected);
        // Too loud, not a number, and a torn last sample.
        let mut odd = floats(&[2.0, f32::NAN]);
        odd.push(1);
        assert_eq!(to_mono(FLOAT, &[(1, &odd)]), Some(vec![32767, 0]));
    }

    #[test]
    fn whole_number_samples_keep_their_value() {
        for (bits, bytes) in [
            (16, vec![0x00, 0xc0]),
            (24, vec![0x00, 0x00, 0xc0]),
            (32, vec![0x00, 0x00, 0x00, 0xc0]),
        ] {
            let mut layout = Layout {
                bits,
                float: false,
                big_endian: false,
            };
            assert_eq!(to_mono(layout, &[(1, &bytes)]), Some(vec![-16384]));
            layout.big_endian = true;
            let turned: Vec<u8> = bytes.iter().rev().copied().collect();
            assert_eq!(to_mono(layout, &[(1, &turned)]), Some(vec![-16384]));
        }
    }

    #[test]
    fn an_unknown_layout_is_refused_and_not_guessed() {
        for bits in [0, 8, 12, 20, 128] {
            let layout = Layout { bits, ..FLOAT };
            assert_eq!(to_mono(layout, &[(1, &[0; 64])]), None, "{bits}");
        }
        assert_eq!(to_mono(FLOAT, &[]), None);
        assert_eq!(to_mono(FLOAT, &[(0, &[0; 8])]), None);
    }

    #[test]
    fn silence_has_a_level_that_json_can_hold() {
        assert_eq!(peak_db(&[0, 0]), -200.0);
        assert_eq!(peak_db(&[]), -200.0);
        assert_eq!(peak_db(&[i16::MIN, 5]), 0.0);
        assert!((peak_db(&[16384]) + 6.02).abs() < 0.01);
    }

    #[test]
    fn a_file_stays_on_the_clock() {
        let ms = 1_000_000;
        let start = 5_000 * ms;
        let mut a = Aligner::new(48_000, start);
        let nothing = Some(Fit::default());
        assert_eq!(a.fit(start, 4800), nothing);
        // A little early or late is normal.
        assert_eq!(a.fit(start + 115 * ms, 4800), nothing);
        assert_eq!(a.fit(start + 185 * ms, 4800), nothing);
        assert_eq!(a.written_ms(), 300);
        // 200 ms are missing.
        assert_eq!(
            a.fit(start + 500 * ms, 4800),
            Some(Fit { add: 9600, drop: 0 })
        );
        // 100 ms come twice, then a packet that is old altogether.
        assert_eq!(
            a.fit(start + 500 * ms, 9600),
            Some(Fit { add: 0, drop: 4800 })
        );
        assert_eq!(
            a.fit(start + 100 * ms, 4800),
            Some(Fit { add: 0, drop: 4800 })
        );
        assert_eq!(a.written_ms(), 700);
        assert_eq!((a.added, a.dropped), (9600, 9600));
        assert_eq!(a.fit(start + 20_000 * ms, 4800), None);
        assert_eq!(a.fit(0, 4800), nothing.map(|_| Fit { add: 0, drop: 4800 }));
    }

    #[test]
    fn a_slow_clock_does_not_drift_away() {
        // The microphone gives 0.1 % fewer samples than it should.
        let mut a = Aligner::new(48_000, 0);
        for i in 0..36_000u64 {
            a.fit(i * 100_000_000, 4795).unwrap();
            let clock = (i + 1) * 100;
            assert!(a.written_ms().abs_diff(clock) <= 25, "{i}");
        }
        assert!(a.added > 0 && a.dropped == 0);
    }
}
