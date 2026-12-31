//! Decode WAV clips and print one JSON line each, for comparison with a reference decoder.
//!
//! transcribe MODEL.bin THREADS GPU_DEVICE (hi|hi-mixed|en):CLIP.wav...

use ew_speech::{Language, ModelProfile, SAMPLE_RATE, SpeechModel};
use std::{error::Error, path::Path, time::Instant};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [model, threads, gpu, clips @ ..] = &args[..] else {
        return Err("usage: transcribe MODEL.bin THREADS GPU_DEVICE LANG:CLIP.wav...".into());
    };
    let start = Instant::now();
    let profile = ModelProfile::builtin("tara")?;
    let mut model = SpeechModel::load(
        Path::new(model),
        profile,
        threads.parse()?,
        Some(gpu.parse()?),
    )?;
    eprintln!("load_s {:.1}", start.elapsed().as_secs_f32());
    for clip in clips {
        let (lang, path) = clip.split_once(':').ok_or("clip needs LANG:PATH")?;
        let profile = match lang {
            "hi" => Language::Hindi,
            "hi-mixed" => Language::Hinglish,
            "en" => Language::English,
            _ => return Err(format!("unknown language {lang}").into()),
        };
        let mut wav = hound::WavReader::open(path)?;
        let spec = wav.spec();
        if (
            spec.sample_rate as usize,
            spec.channels,
            spec.bits_per_sample,
        ) != (SAMPLE_RATE, 1, 16)
        {
            return Err(format!("{path}: need 16 kHz mono 16-bit").into());
        }
        let pcm = wav
            .samples::<i16>()
            .map(|s| s.map(|s| f32::from(s) / 32768.0))
            .collect::<Result<Vec<_>, _>>()?;
        let (text, decoded, time) = model.transcribe(&pcm, profile)?;
        println!(
            "{}",
            serde_json::json!({
                "file": Path::new(path).file_name().and_then(|n| n.to_str()),
                "text": text,
                "tokens": decoded.tokens,
                "stop": format!("{:?}", decoded.stop),
                "avg_logprob": decoded.avg_logprob,
                "hindi_prob": decoded.hindi_prob,
                "no_speech_prob": decoded.no_speech_prob,
                "audio_s": pcm.len() as f32 / SAMPLE_RATE as f32,
                "encode_s": time.encode.as_secs_f32(),
                "decode_s": time.decode.as_secs_f32(),
            })
        );
    }
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    if let Some(line) = status.lines().find(|l| l.starts_with("VmHWM")) {
        eprintln!("{line}");
    }
    Ok(())
}
