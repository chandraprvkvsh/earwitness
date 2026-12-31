//! How long each person spoke. Counted, not guessed by the model.

use ew_types::notes::Line;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
pub struct Share {
    pub speaker: String,
    pub ms: u64,
    /// Of the time that all speakers have together, from 0 to 1.
    pub share: f64,
    pub turns: usize,
}

/// Time per speaker, most first. Overlapping segments of one speaker count once; when two people talk at the same
/// time, it counts for both.
pub fn talk_time(lines: &[Line]) -> Vec<Share> {
    let mut spans: BTreeMap<&str, Vec<(u64, u64)>> = BTreeMap::new();
    let mut turns: BTreeMap<&str, usize> = BTreeMap::new();
    let mut last = None;
    let mut ordered: Vec<&Line> = lines.iter().collect();
    ordered.sort_by_key(|l| l.start_ms);
    for line in ordered {
        let who = line.speaker.as_str();
        spans
            .entry(who)
            .or_default()
            .push((line.start_ms, line.end_ms));
        if last != Some(who) {
            *turns.entry(who).or_default() += 1;
        }
        last = Some(who);
    }
    let mut out: Vec<Share> = spans
        .into_iter()
        .map(|(who, spans)| {
            let (mut ms, mut until) = (0, 0);
            for (start, end) in spans {
                ms += end.saturating_sub(start.max(until));
                until = until.max(end);
            }
            Share {
                speaker: who.to_owned(),
                ms,
                share: 0.0,
                turns: turns[who],
            }
        })
        .collect();
    let all: u64 = out.iter().map(|s| s.ms).sum();
    for s in &mut out {
        s.share = if all == 0 {
            0.0
        } else {
            s.ms as f64 / all as f64
        };
    }
    out.sort_by(|a, b| b.ms.cmp(&a.ms).then_with(|| a.speaker.cmp(&b.speaker)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlaps_of_one_speaker_count_once() {
        let line = |who: &str, start_ms, end_ms| Line {
            segment: 0,
            start_ms,
            end_ms,
            speaker: who.into(),
            text: String::new(),
            unclear: false,
        };
        let shares = talk_time(&[
            line("You", 0, 1000),
            line("You", 500, 3000),
            line("Speaker 1", 2000, 3000),
            line("You", 5000, 5000),
        ]);
        let short: Vec<_> = shares
            .iter()
            .map(|s| (s.speaker.as_str(), s.ms, s.turns))
            .collect();
        assert_eq!(short, [("You", 3000, 2), ("Speaker 1", 1000, 1)]);
        assert!((shares[0].share - 0.75).abs() < 1e-9);
        assert!(talk_time(&[]).is_empty());
    }
}
