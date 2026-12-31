//! Checks on what the speech model wrote, with one more try where it went wrong. The better answer is kept and
//! what is still doubtful is flagged, never dropped.

use crate::{Decoded, Error, SAMPLE_RATE, SpeechModel, StopReason};
use ew_audio::plan::{FRAME_MS, Span, loudness, quietest};
use ew_types::job::{Flag, Language};

/// The model, or a stand-in for tests.
pub trait Recogniser {
    fn recognise(&mut self, pcm: &[f32], language: Language) -> Result<(String, Decoded), Error>;
}

impl Recogniser for SpeechModel {
    fn recognise(&mut self, pcm: &[f32], language: Language) -> Result<(String, Decoded), Error> {
        let (text, decoded, _) = self.transcribe(pcm, language)?;
        Ok((text, decoded))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Text {
    pub text: String,
    pub flags: Vec<Flag>,
    pub avg_logprob: f32,
}

/// Below this the words are mostly guesses.
const LOW: f32 = -1.0;

/// Whether the text is in a script that does not fit what was spoken: Hindi in Latin letters only, which is a
/// translation or a transliteration, or letters of a third script.
fn wrong_script(text: &str, hindi_prob: f32) -> bool {
    let devanagari = |c: char| matches!(c, '\u{900}'..='\u{97f}');
    let latin = |c: char| c < '\u{250}';
    let foreign = text
        .chars()
        .any(|c| c.is_alphabetic() && !devanagari(c) && !latin(c));
    let words = text.split_whitespace().count();
    foreign || (hindi_prob >= 0.9 && words >= 3 && !text.chars().any(devanagari))
}

fn stop_flag(stop: StopReason) -> Option<Flag> {
    match stop {
        StopReason::EndOfText => None,
        StopReason::Repetition => Some(Flag::Loop),
        StopReason::Length => Some(Flag::Incomplete),
    }
}

/// Recognise one chunk by the rules.
pub fn careful(
    model: &mut impl Recogniser,
    pcm: &[f32],
    language: Language,
) -> Result<Text, Error> {
    let (mut text, first) = model.recognise(pcm, language)?;
    let mut flag = stop_flag(first.stop);
    let mut avg_logprob = first.avg_logprob;
    let mut used = language;

    if language != Language::English && wrong_script(&text, first.hindi_prob) {
        let other = match language {
            Language::Hinglish => Language::Hindi,
            _ => Language::Hinglish,
        };
        let (again, second) = model.recognise(pcm, other)?;
        if !wrong_script(&again, first.hindi_prob) {
            (text, avg_logprob, used) = (again, second.avg_logprob, other);
            flag = stop_flag(second.stop);
        }
    }
    // A loop depends on where the sound begins and ends, so two halves usually have none.
    if flag.is_some()
        && let Some(cut) = middle(pcm)
    {
        let (a, first) = model.recognise(&pcm[..cut], used)?;
        let (b, second) = model.recognise(&pcm[cut..], used)?;
        let left = stop_flag(first.stop).or(stop_flag(second.stop));
        // Two halves with a loop in one are still more complete than a whole that was cut at its loop.
        text = format!("{a} {b}").trim().to_owned();
        avg_logprob = first.avg_logprob.min(second.avg_logprob);
        flag = left;
    }

    let mut flags: Vec<Flag> = flag.into_iter().collect();
    if language != Language::English && wrong_script(&text, first.hindi_prob) {
        flags.push(Flag::Script);
    }
    // More than anyone can say in the time is invented.
    let seconds = pcm.len() as f32 / SAMPLE_RATE as f32;
    let too_fast = text.split_whitespace().count() as f32 > 5.0 + 7.0 * seconds;
    if !text.is_empty() && (avg_logprob < LOW || too_fast) {
        flags.push(Flag::LowConfidence);
    }
    Ok(Text {
        text,
        flags,
        avg_logprob,
    })
}

/// A quiet place to cut in the middle third. `None` if the sound is too short to divide.
fn middle(pcm: &[f32]) -> Option<usize> {
    let ms = (pcm.len() * 1000 / SAMPLE_RATE) as u64;
    if ms < 4_000 {
        return None;
    }
    let samples: Vec<i16> = pcm.iter().map(|x| (x * 32767.0) as i16).collect();
    let loud = loudness(&samples, SAMPLE_RATE);
    let at = quietest(&loud, Span::new(ms / 3, ms * 2 / 3)) / FRAME_MS * FRAME_MS;
    Some(at as usize * SAMPLE_RATE / 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers in turn, and notes what it was asked.
    struct Script {
        answers: Vec<(&'static str, StopReason, f32)>,
        asked: Vec<(usize, Language)>,
    }

    impl Recogniser for Script {
        fn recognise(
            &mut self,
            pcm: &[f32],
            language: Language,
        ) -> Result<(String, Decoded), Error> {
            let (text, stop, hindi_prob) = self.answers[self.asked.len()];
            self.asked.push((pcm.len(), language));
            let decoded = Decoded {
                tokens: vec![],
                stop,
                avg_logprob: -0.2,
                no_speech_prob: 0.0,
                hindi_prob,
            };
            Ok((text.into(), decoded))
        }
    }

    use Language::{English, Hindi, Hinglish};
    use StopReason::{EndOfText, Length, Repetition};

    fn run(
        answers: &[(&'static str, StopReason, f32)],
        seconds: usize,
        language: Language,
    ) -> (Text, Vec<(usize, Language)>) {
        let mut s = Script {
            answers: answers.to_vec(),
            asked: vec![],
        };
        let t = careful(&mut s, &vec![0.0; seconds * SAMPLE_RATE], language).unwrap();
        assert_eq!(s.asked.len(), answers.len(), "all answers are used");
        (t, s.asked)
    }

    #[test]
    fn a_translation_is_tried_again_and_then_flagged() {
        let bad = ("we will do it tomorrow", EndOfText, 0.99);
        let (t, asked) = run(&[bad, ("हम कल करेंगे", EndOfText, 0.99)], 3, Hinglish);
        assert_eq!((t.text.as_str(), &t.flags[..]), ("हम कल करेंगे", &[][..]));
        assert_eq!(asked[1].1, Hindi);
        let (t, _) = run(&[bad, bad], 3, Hindi);
        assert_eq!(t.flags, [Flag::Script]);
        // English inside a Hinglish meeting is fine, and so are a few words.
        assert!(
            run(&[("we will do it tomorrow", EndOfText, 0.1)], 3, Hinglish)
                .0
                .flags
                .is_empty()
        );
        assert!(
            run(&[("okay thanks", EndOfText, 0.99)], 3, Hinglish)
                .0
                .flags
                .is_empty()
        );
        assert!(run(&[bad], 3, English).0.flags.is_empty());
        // Urdu letters.
        let (t, _) = run(
            &[
                ("ہم کل کریں گے", EndOfText, 0.5),
                ("हम कल करेंगे", EndOfText, 0.5),
            ],
            3,
            Hinglish,
        );
        assert!(t.flags.is_empty());
    }

    #[test]
    fn a_loop_is_tried_again_in_two_halves() {
        let whole = ("a b", Repetition, 0.0);
        let (t, asked) = run(
            &[whole, ("a b c", EndOfText, 0.0), ("d e", EndOfText, 0.0)],
            9,
            English,
        );
        assert_eq!((t.text.as_str(), &t.flags[..]), ("a b c d e", &[][..]));
        assert_eq!(asked[1].0 + asked[2].0, 9 * SAMPLE_RATE);
        let (t, _) = run(
            &[whole, ("a b c", EndOfText, 0.0), ("d", Length, 0.0)],
            9,
            English,
        );
        assert_eq!(
            (t.text.as_str(), &t.flags[..]),
            ("a b c d", &[Flag::Incomplete][..])
        );
        // Too short to divide.
        assert_eq!(run(&[whole], 3, English).0.flags, [Flag::Loop]);
    }

    #[test]
    fn more_words_than_can_be_spoken_are_doubted() {
        let many = "one two three four five six seven eight nine ten eleven twelve thirteen";
        assert_eq!(
            run(&[(many, EndOfText, 0.0)], 1, English).0.flags,
            [Flag::LowConfidence]
        );
        assert!(
            run(&[(many, EndOfText, 0.0)], 4, English)
                .0
                .flags
                .is_empty()
        );
        assert!(run(&[("", EndOfText, 0.0)], 1, English).0.flags.is_empty());
    }
}
