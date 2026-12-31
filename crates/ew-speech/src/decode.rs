use crate::{Error, SpecialTokens, Suppress};

/// One decoder step: feed `token` at position `n_past`, get logits for the next token.
pub trait StepModel {
    fn step(&mut self, token: i32, n_past: usize) -> Result<&[f32], Error>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopReason {
    EndOfText,
    /// The model got stuck repeating itself; the repeats were cut. Retry or flag the segment.
    Repetition,
    /// Ran out of context before the end of text. The transcript is probably incomplete.
    Length,
}

#[derive(Clone, Debug)]
pub struct Decoded {
    /// Generated text tokens, without the prompt or end-of-text.
    pub tokens: Vec<i32>,
    pub stop: StopReason,
    /// Mean log probability of the chosen tokens, including end-of-text.
    pub avg_logprob: f32,
    /// Probability of `<|nospeech|>` straight after `<|startoftranscript|>`.
    pub no_speech_prob: f32,
    /// How likely the model finds Hindi rather than English, from 0 to 1. Independent of the prompt.
    pub hindi_prob: f32,
}

/// Greedy decoding without timestamps.
pub fn greedy(
    model: &mut impl StepModel,
    tokens: &SpecialTokens,
    suppress: &Suppress,
    prompt: &[i32],
    vocab_size: usize,
    context: usize,
) -> Result<Decoded, Error> {
    if prompt.is_empty() || prompt.len() >= context {
        return Err(Error::PromptTooLong {
            prompt: prompt.len(),
            limit: context,
        });
    }
    // The prompt goes in one token at a time. After a multi-token decode, whisper.cpp stores the
    // last row of logits at the end of its buffer but whisper-rs `get_logits` returns the first.
    let mut logits = Vec::new();
    let (mut no_speech_prob, mut hindi_prob) = (0.0, 0.0);
    for (i, &token) in prompt.iter().enumerate() {
        logits = checked(model.step(token, i)?, vocab_size)?;
        if i == 0 {
            no_speech_prob = logprob(&logits, tokens.nospeech as usize).exp();
            let ahead = logits[tokens.hi as usize] - logits[tokens.en as usize];
            hindi_prob = 1.0 / (1.0 + (-ahead).exp());
        }
    }

    let mut out: Vec<i32> = Vec::new();
    let mut sum_logprob = 0.0;
    let mut steps = 0;
    let stop = loop {
        mask(&mut logits, tokens.eot, suppress, out.is_empty());
        let next = argmax(&logits);
        sum_logprob += logprob(&logits, next);
        steps += 1;
        if next as i32 == tokens.eot {
            break StopReason::EndOfText;
        }
        out.push(next as i32);
        if let Some(keep) = repetition(&out) {
            out.truncate(keep);
            break StopReason::Repetition;
        }
        let n_past = prompt.len() + out.len() - 1;
        if n_past >= context {
            break StopReason::Length;
        }
        logits = checked(model.step(next as i32, n_past)?, vocab_size)?;
    };
    Ok(Decoded {
        tokens: out,
        stop,
        avg_logprob: sum_logprob / steps as f32,
        no_speech_prob,
        hindi_prob,
    })
}

fn checked(logits: &[f32], expected: usize) -> Result<Vec<f32>, Error> {
    if logits.len() != expected {
        return Err(Error::Logits {
            expected,
            got: logits.len(),
        });
    }
    Ok(logits.to_vec())
}

fn mask(logits: &mut [f32], eot: i32, suppress: &Suppress, first: bool) {
    logits[eot as usize + 1..].fill(f32::NEG_INFINITY);
    let first = if first { &suppress.first[..] } else { &[] };
    for &id in suppress.always.iter().chain(first) {
        logits[id as usize] = f32::NEG_INFINITY;
    }
}

fn argmax(logits: &[f32]) -> usize {
    // First of equals, like torch. NaN never wins.
    let mut best = 0;
    for (i, &x) in logits.iter().enumerate() {
        if x > logits[best] || logits[best].is_nan() {
            best = i;
        }
    }
    best
}

fn logprob(logits: &[f32], id: usize) -> f32 {
    let max = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let sum: f32 = logits.iter().map(|x| (x - max).exp()).sum();
    logits[id] - max - sum.ln()
}

/// If the output ends in a loop, the length to keep (one copy of the loop).
///
/// A loop is a block of 1 to 32 tokens repeated at least 4 times and covering at least 16 tokens,
/// so a real "haan haan haan haan" survives.
fn repetition(out: &[i32]) -> Option<usize> {
    const MAX_PERIOD: usize = 32;
    const MIN_REPEATS: usize = 4;
    const MIN_TOKENS: usize = 16;
    (1..=MAX_PERIOD).find_map(|period| {
        let span = (period * MIN_REPEATS).max(MIN_TOKENS.next_multiple_of(period));
        let start = out.len().checked_sub(span)?;
        let tail = &out[start..];
        (tail[period..] == tail[..span - period]).then_some(start + period)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const EOT: i32 = 10;
    const VOCAB: usize = 20;

    fn specials() -> SpecialTokens {
        SpecialTokens {
            eot: EOT,
            sot: 11,
            en: 12,
            hi: 13,
            mixedcode: 19,
            transcribe: 14,
            nospeech: 15,
            notimestamps: 16,
        }
    }

    /// Prefers `script[i]` most, then `runner_up`, at generation step i.
    struct Scripted {
        prompt_len: usize,
        script: Vec<i32>,
        runner_up: i32,
        seen: Vec<(i32, usize)>,
        buf: Vec<f32>,
    }

    impl StepModel for Scripted {
        fn step(&mut self, token: i32, n_past: usize) -> Result<&[f32], Error> {
            self.seen.push((token, n_past));
            self.buf = vec![0.0; VOCAB];
            self.buf[self.runner_up as usize] = 5.0;
            if let Some(i) = (n_past + 1).checked_sub(self.prompt_len) {
                let want = self.script[i.min(self.script.len() - 1)];
                self.buf[want as usize] = 10.0;
            }
            Ok(&self.buf)
        }
    }

    fn run(script: &[i32], runner_up: i32, context: usize) -> (Decoded, Vec<(i32, usize)>) {
        let prompt = [11, 13, 19, 14, 16];
        let mut m = Scripted {
            prompt_len: prompt.len(),
            script: script.to_vec(),
            runner_up,
            seen: vec![],
            buf: vec![],
        };
        let suppress = Suppress {
            always: vec![3],
            first: vec![EOT],
        };
        let d = greedy(&mut m, &specials(), &suppress, &prompt, VOCAB, context).unwrap();
        (d, m.seen)
    }

    #[test]
    fn feeds_prompt_singly_then_stops_at_eot() {
        let (d, seen) = run(&[1, 2, EOT], 4, 100);
        assert_eq!(d.tokens, [1, 2]);
        assert_eq!(d.stop, StopReason::EndOfText);
        let expected = [(11, 0), (13, 1), (19, 2), (14, 3), (16, 4), (1, 5), (2, 6)];
        assert_eq!(seen, expected);
        assert!(d.avg_logprob < 0.0 && d.avg_logprob > -0.1);
        assert!((0.0..=1.0).contains(&d.no_speech_prob));
    }

    #[test]
    fn suppresses_listed_special_and_first_tokens() {
        // 3 is suppressed, 14 is above eot, eot is not allowed first: the runner-up wins each time.
        assert_eq!(run(&[3, EOT], 4, 100).0.tokens, [4]);
        assert_eq!(run(&[14, EOT], 4, 100).0.tokens, [4]);
        assert_eq!(run(&[EOT, EOT], 4, 100).0.tokens, [4]);
    }

    #[test]
    fn cuts_loops_and_reports_them() {
        let (d, _) = run(
            &[1, 2, 5, 6, 5, 6, 5, 6, 5, 6, 5, 6, 5, 6, 5, 6, 5, 6, EOT],
            4,
            100,
        );
        assert_eq!(d.stop, StopReason::Repetition);
        assert_eq!(d.tokens, [1, 2, 5, 6]);
    }

    #[test]
    fn short_natural_repeats_are_kept() {
        assert_eq!(repetition(&[7; 8]), None);
        assert_eq!(repetition(&[7; 16]), Some(1));
        assert_eq!(repetition(&[]), None);
    }

    #[test]
    fn stops_at_the_context_limit() {
        let script: Vec<i32> = (0..200).map(|i| [1, 2, 4, 5, 6, 7, 8][i * i % 7]).collect();
        let (d, seen) = run(&script, 9, 12);
        assert_eq!(d.stop, StopReason::Length);
        assert_eq!(seen.last().unwrap().1, 11, "position 12 would overflow");
    }

    #[test]
    fn rejects_bad_prompt_and_logits() {
        struct Short;
        impl StepModel for Short {
            fn step(&mut self, _: i32, _: usize) -> Result<&[f32], Error> {
                Ok(&[0.0; 3])
            }
        }
        let s = Suppress {
            always: vec![],
            first: vec![],
        };
        let err = greedy(&mut Short, &specials(), &s, &[11], VOCAB, 10).unwrap_err();
        assert!(matches!(err, Error::Logits { .. }));
        let err = greedy(&mut Short, &specials(), &s, &[], VOCAB, 10).unwrap_err();
        assert!(matches!(err, Error::PromptTooLong { .. }));
    }
}
