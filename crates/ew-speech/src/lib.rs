//! Speech to text: whisper.cpp for the maths, our own greedy token loop for the decoding rules.
//!
//! whisper.cpp's built-in `whisper_full` cannot be used with Tara: it has no notion of the
//! `<|mixedcode|>` token and works out the wrong ids for `<|transcribe|>` and others.

mod decode;
mod gpu;
mod model;
mod profile;
mod rules;

pub use decode::{Decoded, StepModel, StopReason, greedy};
pub use ew_audio::SAMPLE_RATE;
pub use ew_types::job::Language;
pub use gpu::{choose_gpu, gpus};
pub use model::{SpeechModel, Timings};
pub use profile::{ModelProfile, SpecialTokens, Suppress};
pub use rules::{Recogniser, Text, careful};

/// Drop the log lines of whisper.cpp and ggml.
pub fn quiet() {
    whisper_rs::install_logging_hooks();
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("models.toml: {0}")]
    Profile(#[from] toml::de::Error),
    #[error("models.toml has no model named {0:?}")]
    UnknownModel(String),
    #[error("model does not match its profile: {0}")]
    Mismatch(String),
    #[error("audio must be 1 sample to 30 s of 16 kHz mono, got {0} samples")]
    AudioLength(usize),
    #[error("audio contains a NaN or infinite sample")]
    AudioNotFinite,
    #[error("logits: expected {expected} values, got {got}")]
    Logits { expected: usize, got: usize },
    #[error("prompt of {prompt} tokens does not fit the {limit}-token context")]
    PromptTooLong { prompt: usize, limit: usize },
    #[error("GPU: {0}")]
    Gpu(String),
    #[error("whisper.cpp: {0}")]
    Whisper(#[from] whisper_rs::WhisperError),
}
