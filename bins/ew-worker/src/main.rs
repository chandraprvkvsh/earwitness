//! Second stage of a job: turns chunks into text. See [`ew_types::worker`]. `ew-worker devices` lists the GPUs.

use ew_audio::{SAMPLE_RATE, Sound, read_part};
use ew_speech::{ModelProfile, SpeechModel, careful, choose_gpu, gpus};
use ew_types::job::{Report, Request, Stage};
use ew_types::worker::{Result, Say, serve};
use std::collections::BTreeMap;
use std::process::ExitCode;

fn main() -> ExitCode {
    ew_speech::quiet();
    if std::env::args().nth(1).as_deref() == Some("devices") {
        return match serde_json::to_string(&gpus()) {
            Ok(json) => {
                println!("{json}");
                ExitCode::SUCCESS
            }
            Err(_) => ExitCode::FAILURE,
        };
    }
    serve(|request, say| match request.stage {
        Stage::Text => text(request, say),
        Stage::Plan => Err("this is the work of ew-planner".into()),
        Stage::Notes => Err("this is the work of ew-notes".into()),
    })
}

fn text(request: &Request, say: Say<'_>) -> Result<()> {
    let path = ew_models::ready(&request.models, "tara")?;
    let gpu = choose_gpu(&gpus(), request.gpu.as_deref())?;
    say(Report::Device {
        name: gpu.as_ref().map_or("CPU".into(), |g| g.name.clone()),
    })?;
    let mut model = SpeechModel::load(
        &path,
        ModelProfile::builtin("tara")?,
        request.threads,
        gpu.map(|g| g.number),
    )?;
    let mut open: BTreeMap<&str, (u32, Sound)> = BTreeMap::new();
    for (index, chunk) in &request.chunks {
        let track = chunk.track.as_str();
        if open.get(track).is_none_or(|(part, _)| *part != chunk.part) {
            // One file per track at a time: an hour takes 115 MB.
            open.remove(track);
            let sound = read_part(&request.meeting, chunk.part, chunk.track, say)?;
            open.insert(track, (chunk.part, sound));
        }
        let at = |ms: u64| ms.saturating_sub(chunk.part_start_ms) as usize * SAMPLE_RATE / 1000;
        let pcm = open[track].1.floats(at(chunk.start_ms)..at(chunk.end_ms));
        if pcm.is_empty() {
            // The recording was there when the plan was made.
            return Err(format!("chunk {index} has no sound any more").into());
        }
        let t = careful(&mut model, &pcm, request.language)?;
        say(Report::Text {
            index: *index,
            text: t.text,
            flags: t.flags,
            avg_logprob: t.avg_logprob,
        })?;
    }
    Ok(())
}
