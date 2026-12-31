//! First stage of a job: finds speech and speakers, and cuts the sound into chunks. See [`ew_types::worker`].

use ew_audio::plan::{FRAME_MS, Span, Speaker, Turn, chunks, loudness, mic_turns, remote_turns};
use ew_audio::{Readable, SAMPLE_RATE, even, parts, read_part};
use ew_types::Track;
use ew_types::job::{Chunk, Report, Request, Stage};
use ew_types::worker::{Result, Say, serve};
use ew_voice::{SAME_VOICE, SoundModels, find_speakers, find_speech};
use std::collections::BTreeMap;
use std::process::ExitCode;

fn main() -> ExitCode {
    serve(|request, say| match request.stage {
        Stage::Plan => plan(request, say),
        Stage::Text => Err("this is the work of ew-worker".into()),
        Stage::Notes => Err("this is the work of ew-notes".into()),
    })
}

struct Remote {
    speech: Vec<Span>,
    loudness: Vec<f32>,
    speakers: Vec<Speaker>,
    start_ms: u64,
}

fn plan(request: &Request, say: Say<'_>) -> Result<()> {
    let models = SoundModels {
        vad: ew_models::ready(&request.models, "vad")?,
        segmentation: ew_models::ready(&request.models, "segmentation")?,
        speaker: ew_models::ready(&request.models, "speaker")?,
    };
    let parts = parts(&request.meeting)?;

    // The remote track of all parts in one piece, so that a voice keeps its number after a restart.
    const GAP_MS: u64 = 1_000;
    let mut whole: Vec<f32> = Vec::new();
    let mut offsets = Vec::new();
    let mut remotes: BTreeMap<u32, Remote> = BTreeMap::new();
    let mut readable = Readable::default();
    for (&part, tracks) in &parts {
        let Some(&start_ms) = tracks.get(Track::Remote.as_str()) else {
            continue;
        };
        let sound = read_part(&request.meeting, part, Track::Remote, say)?;
        readable.add(part, Track::Remote, &sound);
        let speech = find_speech(&sound, &models)?;
        if !speech.is_empty() {
            offsets.push((part, (whole.len() * 1000 / SAMPLE_RATE) as u64));
            whole.extend(even(&sound.samples));
            whole.resize(whole.len() + GAP_MS as usize * SAMPLE_RATE / 1000, 0.0);
        }
        remotes.insert(
            part,
            Remote {
                speech,
                loudness: loudness(&sound.samples, SAMPLE_RATE),
                speakers: Vec::new(),
                start_ms,
            },
        );
    }
    if !whole.is_empty() {
        for s in find_speakers(&whole, &models, request.threads, SAME_VOICE)? {
            let Some(&(part, offset)) = offsets.iter().rev().find(|o| o.1 <= s.span.start) else {
                continue;
            };
            let span = Span::new(s.span.start - offset, s.span.end.saturating_sub(offset));
            if let Some(r) = remotes.get_mut(&part) {
                r.speakers.push(Speaker { span, ..s });
            }
        }
    }
    drop(whole);

    let mut out = Vec::new();
    // Speakers are numbered over the whole meeting, so the turns of all parts are found together.
    let far: BTreeMap<u32, Vec<Turn>> = number_speakers(&remotes);
    for (part, turns) in &far {
        let r = &remotes[part];
        add(
            &mut out,
            Track::Remote,
            *part,
            r.start_ms,
            &chunks(turns, &r.loudness),
        );
    }
    // Each track counts its own restarts, so a part of the microphone has no partner of the same number.
    let remote = timeline(&remotes);
    for (&part, tracks) in &parts {
        let Some(&start_ms) = tracks.get(Track::Mic.as_str()) else {
            continue;
        };
        let sound = read_part(&request.meeting, part, Track::Mic, say)?;
        readable.add(part, Track::Mic, &sound);
        let speech = find_speech(&sound, &models)?;
        let mic = loudness(&sound.samples, SAMPLE_RATE);
        let turns = mic_turns(&speech, &mic, &remote, start_ms as i64);
        add(&mut out, Track::Mic, part, start_ms, &chunks(&turns, &mic));
    }
    readable.check()?;
    out.sort_by_key(|c| (c.start_ms, c.track.as_str(), c.end_ms));
    say(Report::Plan { chunks: out })
}

/// The loudness of the remote track from the start of the meeting on, with silence where there is none.
fn timeline(remotes: &BTreeMap<u32, Remote>) -> Vec<f32> {
    // No meeting is longer; a clock that jumped must not make us ask for all the memory.
    const MOST: usize = (24 * 60 * 60 * 1000 / FRAME_MS) as usize;
    let mut out = Vec::new();
    for r in remotes.values() {
        let from = ((r.start_ms / FRAME_MS) as usize).min(MOST);
        let to = from + r.loudness.len();
        if out.len() < to {
            out.resize(to, 0.0);
        }
        out[from..to].copy_from_slice(&r.loudness);
    }
    out
}

/// The turns of every part, with one numbering of the speakers.
fn number_speakers(remotes: &BTreeMap<u32, Remote>) -> BTreeMap<u32, Vec<Turn>> {
    // Lay the parts behind one another, further apart than a voice can reach.
    const APART_MS: u64 = 10_000;
    let (mut speech, mut speakers, mut bases) = (Vec::new(), Vec::new(), Vec::new());
    let mut base = 0;
    for (&part, r) in remotes {
        let shift = |s: Span| Span::new(s.start + base, s.end + base);
        speech.extend(r.speech.iter().copied().map(shift));
        speakers.extend(r.speakers.iter().map(|s| Speaker {
            span: shift(s.span),
            ..*s
        }));
        bases.push((part, base));
        base += r.loudness.len() as u64 * FRAME_MS + APART_MS;
    }
    let mut out: BTreeMap<u32, Vec<Turn>> = BTreeMap::new();
    for t in remote_turns(&speech, &speakers) {
        if let Some(&(part, base)) = bases.iter().rev().find(|b| b.1 <= t.span.start) {
            out.entry(part).or_default().push(Turn {
                span: Span::new(t.span.start - base, t.span.end - base),
                ..t
            });
        }
    }
    out
}

fn add(out: &mut Vec<Chunk>, track: Track, part: u32, part_start_ms: u64, turns: &[Turn]) {
    out.extend(turns.iter().map(|t| Chunk {
        track,
        part,
        part_start_ms,
        who: t.who,
        start_ms: part_start_ms + t.span.start,
        end_ms: part_start_ms + t.span.end,
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_parts_are_laid_out_where_they_were_recorded() {
        let remote = |start_ms, loudness: &[f32]| Remote {
            speech: Vec::new(),
            loudness: loudness.to_vec(),
            speakers: Vec::new(),
            start_ms,
        };
        // The second began after a restart, three frames after the first had begun.
        let parts = BTreeMap::from([
            (1, remote(0, &[1.0])),
            (2, remote(3 * FRAME_MS, &[2.0, 3.0])),
        ]);
        assert_eq!(timeline(&parts), [1.0, 0.0, 0.0, 2.0, 3.0]);
        assert!(timeline(&BTreeMap::new()).is_empty());
    }
}
