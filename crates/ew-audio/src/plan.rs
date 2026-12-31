//! From speech and voices to chunks for the speech model. Pure calculation on times in milliseconds and loudness.

use ew_types::job::Who;
use std::ops::Range;

/// Everything here is decided in steps of this length.
pub const FRAME_MS: u64 = 10;
/// The speech model hears 30 s at once. The rest is a margin for the padding.
pub const MAX_CHUNK_MS: u64 = 28_000;
/// Pauses up to this length stay inside a chunk.
const JOIN_MS: u64 = 1_000;
/// Sound added on both sides, because speech detection cuts closely.
const PAD_MS: u64 = 200;
/// A change of speaker shorter than this is taken for a mistake.
const BLIP_MS: u64 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start: u64,
    pub end: u64,
}

impl Span {
    pub const fn new(start: u64, end: u64) -> Self {
        Self { start, end }
    }

    const fn frames(self) -> Range<usize> {
        (self.start / FRAME_MS) as usize..self.end.div_ceil(FRAME_MS) as usize
    }
}

/// A stretch of one voice. Voices are counted from 0. Stretches may overlap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Speaker {
    pub span: Span,
    pub voice: u32,
}

/// One speaker without interruption.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Turn {
    pub span: Span,
    pub who: Who,
}

/// Loudness per frame, as the square root of the RMS, which lets quiet and loud speech weigh about the same.
pub fn loudness(samples: &[i16], rate: usize) -> Vec<f32> {
    samples
        .chunks(rate * FRAME_MS as usize / 1000)
        .map(|c| {
            let sum: f64 = c.iter().map(|&s| (f64::from(s) / 32768.0).powi(2)).sum();
            (sum / c.len() as f64).sqrt().sqrt() as f32
        })
        .collect()
}

/// Cut speech into turns, given who speaks in each frame.
fn turns(speech: &[Span], blip_ms: u64, who: impl Fn(usize) -> Who) -> Vec<Turn> {
    let mut out: Vec<Turn> = Vec::new();
    for s in speech {
        let begin = out.len();
        for f in s.frames() {
            let at = f as u64 * FRAME_MS;
            let (start, end) = (at.max(s.start), (at + FRAME_MS).min(s.end));
            let who = who(f);
            match out[begin..].last_mut() {
                Some(t) if t.who == who => t.span.end = end,
                _ => out.push(Turn {
                    span: Span::new(start, end),
                    who,
                }),
            }
        }
        // Give each blip to a neighbour within the same stretch of speech.
        while out.len() > begin + 1 {
            let short = |t: &Turn| t.span.end - t.span.start < blip_ms;
            let Some(i) = (begin..out.len()).find(|&i| short(&out[i])) else {
                break;
            };
            let blip = out.remove(i);
            if i > begin {
                out[i - 1].span.end = blip.span.end;
                if i < out.len() && out[i].who == out[i - 1].who {
                    out[i - 1].span.end = out[i].span.end;
                    out.remove(i);
                }
            } else {
                out[i].span.start = blip.span.start;
            }
        }
    }
    out
}

/// Whose turn it is on the remote track. All speech is kept: where no voice was recognised, the nearest one within
/// the same stretch of speech or two seconds counts.
pub fn remote_turns(speech: &[Span], speakers: &[Speaker]) -> Vec<Turn> {
    const REACH_MS: u64 = 2_000;
    let end = speech.iter().map(|s| s.frames().end).max().unwrap_or(0);
    let mut voice: Vec<Option<u32>> = vec![None; end];
    for s in speakers {
        // Where two speak at once, the one who began keeps the turn. The sound cannot be separated anyway.
        for v in voice
            .get_mut(clip(s.span.frames(), end))
            .into_iter()
            .flatten()
        {
            v.get_or_insert(s.voice);
        }
    }
    // The nearest known voice before and after each frame.
    let near = |order: &mut dyn Iterator<Item = usize>| {
        let mut out = vec![None; end];
        let mut last = None;
        for f in order {
            if let Some(v) = voice[f] {
                last = Some((f, v));
            }
            out[f] = last;
        }
        out
    };
    let before = near(&mut (0..end));
    let after = near(&mut (0..end).rev());
    let mut names: Vec<u32> = Vec::new();
    let mut resolved = vec![Who::Unknown; end];
    for s in speech {
        for f in s.frames() {
            let distance = |n: Option<(usize, u32)>| n.map(|(g, v)| (g.abs_diff(f), g, v));
            let best = [distance(before[f]), distance(after[f])]
                .into_iter()
                .flatten()
                .min();
            if let Some((d, g, v)) = best
                && (d as u64 * FRAME_MS <= REACH_MS || s.frames().contains(&g))
            {
                // Number the speakers in the order they are first heard.
                let n = names.iter().position(|&x| x == v).unwrap_or_else(|| {
                    names.push(v);
                    names.len() - 1
                });
                resolved[f] = Who::Remote(n as u32 + 1);
            }
        }
    }
    turns(speech, BLIP_MS, |f| resolved[f])
}

fn clip(r: Range<usize>, end: usize) -> Range<usize> {
    r.start.min(end)..r.end.min(end)
}

/// Tell the user's voice from the remote side coming out of the loudspeakers.
///
/// Bleed rises and falls together with the remote track, a little later. `lag_ms` is where the microphone file
/// begins on the clock of the remote file.
pub fn mic_turns(speech: &[Span], mic: &[f32], remote: &[f32], lag_ms: i64) -> Vec<Turn> {
    const STEP: usize = 10;
    const HALF: usize = 60;
    const ALIKE: f32 = 0.75;
    // The comparison is unsure around a change, so short changes mean less here.
    const MIC_BLIP_MS: u64 = 700;
    let offset = lag_ms / FRAME_MS as i64;
    let mut bleed = vec![false; mic.len()];
    for s in speech {
        let range = clip(s.frames(), mic.len());
        let mut f = range.start;
        while f < range.end {
            // Only within this stretch of speech: after a pause someone else may speak.
            let start = f.saturating_sub(HALF).max(range.start);
            let window = start..(start + 2 * HALF).min(range.end);
            // From a little early, for errors in alignment, to a loudspeaker with a long delay.
            let alike = (-5..=30).step_by(2).any(|late: i64| {
                let ahead = offset - late;
                let from = (window.start as i64).max(-ahead);
                let to = (window.end as i64).min(remote.len() as i64 - ahead);
                // Enough to compare, also at the ends of the files.
                to - from >= HALF as i64 / 2
                    && alike(
                        &mic[from as usize..to as usize],
                        &remote[(from + ahead) as usize..(to + ahead) as usize],
                    ) >= ALIKE
            });
            let next = (f + STEP).min(range.end);
            bleed[f..next].fill(alike);
            f = next;
        }
    }
    turns(speech, MIC_BLIP_MS, |f| {
        if bleed.get(f).copied().unwrap_or(false) {
            Who::Bleed
        } else {
            Who::You
        }
    })
}

/// Pearson correlation. Zero if either is flat, as silence is.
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
    // About -80 dB of movement.
    if aa / n < 1e-5 || bb / n < 1e-5 {
        return 0.0;
    }
    ab / (aa * bb).sqrt()
}

/// Join and cut turns into chunks: one speaker, at most [`MAX_CHUNK_MS`], cut at pauses where there are any and
/// otherwise at the quietest moment. `loudness` is that of the file and also gives its length.
pub fn chunks(turns: &[Turn], loudness: &[f32]) -> Vec<Turn> {
    const ROOM: u64 = MAX_CHUNK_MS - 2 * PAD_MS;
    let mut out: Vec<Turn> = Vec::new();
    for t in turns {
        let mut rest = *t;
        while rest.span.end - rest.span.start > ROOM {
            let from = rest.span.start + ROOM * 6 / 10;
            let cut = quietest(loudness, Span::new(from, rest.span.start + ROOM));
            out.push(Turn {
                span: Span::new(rest.span.start, cut),
                ..rest
            });
            rest.span.start = cut;
        }
        match out.last_mut() {
            Some(last)
                if last.who == rest.who
                    && rest.span.start - last.span.end <= JOIN_MS
                    && rest.span.end - last.span.start <= ROOM =>
            {
                last.span.end = rest.span.end;
            }
            _ => out.push(rest),
        }
    }
    // Pad, but never into the neighbour's words.
    let length = loudness.len() as u64 * FRAME_MS;
    let spans: Vec<Span> = out.iter().map(|t| t.span).collect();
    for (i, t) in out.iter_mut().enumerate() {
        let before = i.checked_sub(1).map_or(0, |p| spans[p].end);
        let after = spans.get(i + 1).map_or(length.max(t.span.end), |n| n.start);
        let gap = |a: u64, b: u64| PAD_MS.min(b.saturating_sub(a) / 2);
        t.span.start -= if i == 0 {
            PAD_MS.min(t.span.start)
        } else {
            gap(before, t.span.start)
        };
        t.span.end += if i + 1 == spans.len() {
            PAD_MS.min(after - t.span.end)
        } else {
            gap(t.span.end, after)
        };
    }
    out
}

/// The middle of the quietest 100 ms.
pub fn quietest(loudness: &[f32], within: Span) -> u64 {
    const WIDTH: usize = 10;
    let range = clip(within.frames(), loudness.len());
    let best = loudness[range.clone()]
        .windows(WIDTH)
        .map(|w| w.iter().sum::<f32>())
        .enumerate()
        .min_by(|a, b| a.1.total_cmp(&b.1));
    match best {
        Some((i, _)) => (range.start + i + WIDTH / 2) as u64 * FRAME_MS,
        None => within.end,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn span(start: u64, end: u64) -> Span {
        Span::new(start, end)
    }
    fn turn(start: u64, end: u64, who: Who) -> Turn {
        Turn {
            span: span(start, end),
            who,
        }
    }
    fn voice(start: u64, end: u64, voice: u32) -> Speaker {
        Speaker {
            span: span(start, end),
            voice,
        }
    }

    #[test]
    fn remote_speech_is_split_by_speaker_and_none_is_lost() {
        let speech = [span(1000, 9000), span(20_000, 21_000), span(60_000, 61_000)];
        // Voice 5 begins, voice 2 talks over the end of it and goes on. Nobody was recognised later.
        let speakers = [
            voice(900, 4000, 5),
            voice(3500, 8800, 2),
            voice(5000, 5100, 5),
            voice(19_000, 19_500, 5),
        ];
        assert_eq!(
            remote_turns(&speech, &speakers),
            [
                turn(1000, 4000, Who::Remote(1)),
                turn(4000, 9000, Who::Remote(2)),
                turn(20_000, 21_000, Who::Remote(1)),
                turn(60_000, 61_000, Who::Unknown),
            ]
        );
        assert!(remote_turns(&[], &speakers).is_empty());
        assert_eq!(
            remote_turns(&[span(0, 500)], &[]),
            [turn(0, 500, Who::Unknown)]
        );
    }

    #[test]
    fn short_changes_of_speaker_are_ignored() {
        let speakers = [
            voice(0, 2000, 0),
            voice(2000, 2200, 1),
            voice(2200, 5000, 0),
        ];
        assert_eq!(
            remote_turns(&[span(0, 5000)], &speakers),
            [turn(0, 5000, Who::Remote(1))]
        );
        // A short answer that stands alone is not a blip.
        assert_eq!(
            remote_turns(&[span(0, 250)], &[voice(0, 250, 0)]),
            [turn(0, 250, Who::Remote(1))]
        );
    }

    #[test]
    fn chunks_never_exceed_the_limit_and_keep_all_speech() {
        let mut loud = vec![1.0; 10_000];
        loud[2000..2020].fill(0.1);
        let long = [turn(0, 100_000, Who::You)];
        let out = chunks(&long, &loud);
        assert_eq!(out[0].span, span(0, 20_050), "cut in the quiet moment");
        assert_eq!(out.last().unwrap().span.end, 100_000);
        for w in out.windows(2) {
            assert_eq!(w[0].span.end, w[1].span.start);
        }
        assert!(
            out.iter()
                .all(|t| t.span.end - t.span.start <= MAX_CHUNK_MS)
        );
    }

    #[test]
    fn chunks_join_over_short_pauses_only_and_pad_into_silence() {
        let turns = [
            turn(1000, 3000, Who::You),
            turn(3500, 5000, Who::You),
            turn(7000, 8000, Who::You),
            turn(8100, 9000, Who::Bleed),
        ];
        assert_eq!(
            chunks(&turns, &[0.0; 905]),
            [
                turn(800, 5200, Who::You),
                turn(6800, 8050, Who::You),
                turn(8050, 9050, Who::Bleed),
            ]
        );
        assert!(chunks(&[], &[]).is_empty());
    }

    /// Something that rises and falls like speech, different for each seed.
    fn babble(seed: u32, frames: usize) -> Vec<f32> {
        let mut x = seed;
        let mut level = 0.0;
        (0..frames)
            .map(|i| {
                if i % 12 == 0 {
                    x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    level = (x >> 16) as f32 / 65_536.0 * 0.4;
                }
                level
            })
            .collect()
    }

    #[test]
    fn bleed_is_told_from_the_users_own_voice() {
        let remote = babble(1, 1000);
        // The first 5 s of the microphone are the remote side, quieter and 80 ms late. Then the user speaks.
        let mut mic: Vec<f32> = (0..1000)
            .map(|i| 0.3 * remote[(i as usize).saturating_sub(8)] + 0.02)
            .collect();
        mic[500..].copy_from_slice(&babble(9, 1000)[500..]);
        let out = mic_turns(&[span(0, 10_000)], &mic, &remote, 0);
        assert_eq!(out.len(), 2, "{out:?}");
        assert_eq!((out[0].who, out[1].who), (Who::Bleed, Who::You));
        assert!(out[0].span.end.abs_diff(5000) <= 700, "{out:?}");
        // With headphones the remote track is there but not in the microphone.
        let own = mic_turns(&[span(0, 10_000)], &babble(7, 1000), &remote, 0);
        assert_eq!(own, [turn(0, 10_000, Who::You)]);
        let alone = mic_turns(&[span(0, 10_000)], &mic, &[], 0);
        assert_eq!(alone, [turn(0, 10_000, Who::You)]);
    }
}
