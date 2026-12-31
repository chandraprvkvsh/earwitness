//! Where there is speech, and whose voice it is, with sherpa-onnx on the CPU.
//!
//! Never link this into a program with whisper.cpp. Both bring compiled copies of the same C++ templates, made by
//! different compilers; the linker keeps one of them, and ONNX Runtime then crashes when it starts.

use ew_audio::plan::{Span, Speaker};
use ew_audio::{SAMPLE_RATE, Sound, even, has_voice};
use sherpa_onnx::{
    FastClusteringConfig, OfflineSpeakerDiarization, OfflineSpeakerDiarizationConfig,
    OfflineSpeakerSegmentationModelConfig, OfflineSpeakerSegmentationPyannoteModelConfig,
    SileroVadModelConfig, SpeakerEmbeddingExtractorConfig, VadModelConfig, VoiceActivityDetector,
};
use std::path::PathBuf;

pub struct SoundModels {
    pub vad: PathBuf,
    pub segmentation: PathBuf,
    pub speaker: PathBuf,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot load the {0} model")]
    Load(&'static str),
    #[error("speaker detection failed")]
    Speakers,
}

/// Voices less alike than this are different people. Higher finds fewer speakers. The middle of what worked on 28
/// conversations put together from clips of one to three people (`examples/voices.rs`): from 0.6 to 0.85 about 4 % of
/// the time went to the wrong voice, and from 0.9 different people became one.
pub const SAME_VOICE: f32 = 0.75;

fn ms(samples: usize) -> u64 {
    (samples * 1000 / SAMPLE_RATE) as u64
}

fn name(path: &std::path::Path) -> Option<String> {
    Some(path.to_string_lossy().into_owned())
}

/// The stretches with speech. The speech model invents words for everything else, so it never gets to hear it.
pub fn find_speech(sound: &Sound, models: &SoundModels) -> Result<Vec<Span>, Error> {
    const WINDOW: usize = 512;
    let config = VadModelConfig {
        silero_vad: SileroVadModelConfig {
            model: name(&models.vad),
            threshold: 0.5,
            min_silence_duration: 0.3,
            min_speech_duration: 0.2,
            window_size: WINDOW as i32,
            max_speech_duration: 25.0,
        },
        sample_rate: SAMPLE_RATE as i32,
        num_threads: 1,
        provider: Some("cpu".into()),
        ..VadModelConfig::default()
    };
    let vad = VoiceActivityDetector::create(&config, 60.0).ok_or(Error::Load("vad"))?;
    let mut out = Vec::new();
    let mut take = || {
        while let Some(s) = vad.front() {
            let start = s.start().max(0) as usize;
            out.push(Span::new(ms(start), ms(start + s.n().max(0) as usize)));
            vad.pop();
        }
    };
    for window in even(&sound.samples).chunks(WINDOW) {
        let mut window = window.to_vec();
        window.resize(WINDOW, 0.0);
        vad.accept_waveform(&window);
        take();
    }
    vad.flush();
    take();
    let end = ms(sound.samples.len());
    for s in &mut out {
        s.end = s.end.min(end);
    }
    let sample = |ms: u64| ms as usize * SAMPLE_RATE / 1000;
    out.retain(|s| s.end > s.start && has_voice(&sound.samples[sample(s.start)..sample(s.end)]));
    Ok(out)
}

/// Tell the voices apart. The number of speakers is not known. `same_voice` is normally [`SAME_VOICE`].
pub fn find_speakers(
    samples: &[f32],
    models: &SoundModels,
    threads: usize,
    same_voice: f32,
) -> Result<Vec<Speaker>, Error> {
    let config = OfflineSpeakerDiarizationConfig {
        segmentation: OfflineSpeakerSegmentationModelConfig {
            pyannote: OfflineSpeakerSegmentationPyannoteModelConfig {
                model: name(&models.segmentation),
                ..Default::default()
            },
            num_threads: threads as i32,
            ..Default::default()
        },
        embedding: SpeakerEmbeddingExtractorConfig {
            model: name(&models.speaker),
            num_threads: threads as i32,
            ..Default::default()
        },
        clustering: FastClusteringConfig {
            num_clusters: -1,
            threshold: same_voice,
            ..Default::default()
        },
        min_duration_on: 0.2,
        min_duration_off: 0.3,
    };
    let diarizer = OfflineSpeakerDiarization::create(&config).ok_or(Error::Load("speaker"))?;
    if diarizer.sample_rate() as usize != SAMPLE_RATE {
        return Err(Error::Load("segmentation"));
    }
    let found = diarizer.process(samples).ok_or(Error::Speakers)?;
    Ok(found
        .sort_by_start_time()
        .iter()
        .map(|s| Speaker {
            span: Span::new(
                (s.start.max(0.0) * 1000.0) as u64,
                (s.end.max(0.0) * 1000.0) as u64,
            ),
            voice: s.speaker.max(0) as u32,
        })
        .collect())
}
