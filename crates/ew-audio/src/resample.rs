//! Changing the sample rate with a windowed sinc filter.

/// Zero crossings of the filter on each side. More is sharper and slower.
const CROSSINGS: f64 = 16.0;
/// Share of the usable band that is kept, so that nothing folds back.
const BAND: f64 = 0.94;

pub struct Resampler {
    from: usize,
    to: usize,
    /// Filter for each of the `to` positions that an output sample can have between two input samples.
    filters: Vec<Vec<f32>>,
    half: usize,
    /// Input that is still needed, beginning `half` samples before the next output.
    kept: Vec<f32>,
    phase: usize,
}

fn gcd(a: usize, b: usize) -> usize {
    if b == 0 { a } else { gcd(b, a % b) }
}

impl Resampler {
    pub fn new(from: usize, to: usize) -> Self {
        let d = gcd(from, to);
        let (from, to) = (from / d, to / d);
        // In input samples.
        let cutoff = BAND * (to as f64 / from as f64).min(1.0);
        let reach = CROSSINGS / cutoff;
        let half = reach.ceil() as usize;
        let filters = (0..to)
            .map(|p| {
                let at = p as f64 / to as f64;
                let taps: Vec<f64> = (0..=2 * half)
                    .map(|i| {
                        let x = i as f64 - half as f64 - at;
                        if x.abs() >= reach {
                            return 0.0;
                        }
                        let t = std::f64::consts::PI * x * cutoff;
                        let sinc = if t == 0.0 { 1.0 } else { t.sin() / t };
                        sinc * (0.5 + 0.5 * (std::f64::consts::PI * x / reach).cos())
                    })
                    .collect();
                let sum: f64 = taps.iter().sum();
                taps.iter().map(|t| (t / sum) as f32).collect()
            })
            .collect();
        Self {
            from,
            to,
            filters,
            half,
            kept: vec![0.0; half],
            phase: 0,
        }
    }

    /// Add input and append what can be made from it.
    pub fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        self.kept.extend_from_slice(input);
        let mut at = 0;
        while at + 2 * self.half < self.kept.len() {
            let window = &self.kept[at..=at + 2 * self.half];
            let filter = &self.filters[self.phase];
            out.push(window.iter().zip(filter).map(|(a, b)| a * b).sum());
            self.phase += self.from;
            at += self.phase / self.to;
            self.phase %= self.to;
        }
        self.kept.drain(..at.min(self.kept.len()));
    }

    /// Append the rest.
    pub fn finish(mut self, out: &mut Vec<f32>) {
        self.push(&vec![0.0; self.half], out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: usize, hz: f64, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| (std::f64::consts::TAU * hz * i as f64 / rate as f64).sin() as f32 * 0.5)
            .collect()
    }

    fn convert(from: usize, input: &[f32], step: usize) -> Vec<f32> {
        let (mut r, mut out) = (Resampler::new(from, 16_000), Vec::new());
        for c in input.chunks(step) {
            r.push(c, &mut out);
        }
        r.finish(&mut out);
        out
    }

    #[test]
    fn speech_frequencies_stay_in_place_and_higher_ones_vanish() {
        for from in [48_000, 44_100, 8_000, 16_000] {
            let hz = 1_000.0;
            let out = convert(from, &tone(from, hz, from), 4096);
            assert!(out.len().abs_diff(16_000) <= 1, "{from}: {}", out.len());
            let want = tone(16_000, hz, 16_000);
            let worst = (200..15_800)
                .map(|i| (out[i] - want[i]).abs())
                .fold(0.0, f32::max);
            assert!(worst < 0.002, "{from}: {worst}");
        }
        let out = convert(48_000, &tone(48_000, 12_000.0, 48_000), 4096);
        assert!(out[200..15_800].iter().all(|x| x.abs() < 0.001));
    }

    #[test]
    fn the_size_of_the_pieces_does_not_matter() {
        let input = tone(48_000, 700.0, 10_000);
        assert_eq!(convert(48_000, &input, 7), convert(48_000, &input, 10_000));
    }
}
