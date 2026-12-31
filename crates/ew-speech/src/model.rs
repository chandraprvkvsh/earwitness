use crate::{Decoded, Error, Language, ModelProfile, SAMPLE_RATE, StepModel, greedy};
use std::path::Path;
use std::time::{Duration, Instant};
use whisper_rs::{WhisperContext, WhisperContextParameters, WhisperState};

const MAX_SAMPLES: usize = 30 * SAMPLE_RATE;

#[derive(Clone, Copy, Debug)]
pub struct Timings {
    pub encode: Duration,
    pub decode: Duration,
}

/// A loaded model. Uses the GPU when built with the `vulkan` or `metal` feature.
pub struct SpeechModel {
    ctx: WhisperContext,
    state: WhisperState,
    profile: ModelProfile,
    threads: usize,
}

struct Stepper<'a> {
    state: &'a mut WhisperState,
    threads: usize,
}

impl StepModel for Stepper<'_> {
    fn step(&mut self, token: i32, n_past: usize) -> Result<&[f32], Error> {
        self.state.decode(&[token], n_past, self.threads)?;
        Ok(self.state.get_logits()?)
    }
}

impl SpeechModel {
    /// Load a ggml file. Fails if its vocabulary does not carry the profile's special tokens.
    ///
    /// `gpu_device` is the backend's device number, or `None` for the CPU. Do not assume 0 is the best: with
    /// Vulkan on a hybrid laptop, 0 can be the integrated GPU.
    pub fn load(
        path: &Path,
        profile: ModelProfile,
        threads: usize,
        gpu_device: Option<i32>,
    ) -> Result<Self, Error> {
        let mut params = WhisperContextParameters::default();
        params
            .flash_attn(true)
            .use_gpu(gpu_device.is_some())
            .gpu_device(gpu_device.unwrap_or(0));
        let ctx = WhisperContext::new_with_params(path, params)?;
        let n_vocab = ctx.n_vocab();
        if n_vocab as usize != profile.vocab_size {
            return Err(Error::Mismatch(format!(
                "vocabulary has {n_vocab} entries, expected {}",
                profile.vocab_size
            )));
        }
        for (id, text) in profile.tokens.expected_text() {
            let got = ctx.token_to_bytes(id)?;
            if got != text.as_bytes() {
                let got = String::from_utf8_lossy(got);
                return Err(Error::Mismatch(format!(
                    "token {id} is {got:?}, not {text:?}"
                )));
            }
        }
        let state = ctx.create_state()?;
        Ok(Self {
            ctx,
            state,
            profile,
            threads,
        })
    }

    /// Transcribe up to 30 s of 16 kHz mono audio.
    pub fn transcribe(
        &mut self,
        pcm: &[f32],
        lang: Language,
    ) -> Result<(String, Decoded, Timings), Error> {
        if pcm.is_empty() || pcm.len() > MAX_SAMPLES {
            return Err(Error::AudioLength(pcm.len()));
        }
        if !pcm.iter().all(|x| x.is_finite()) {
            return Err(Error::AudioNotFinite);
        }
        let start = Instant::now();
        self.state.pcm_to_mel(pcm, self.threads)?;
        self.state.encode(0, self.threads)?;
        let encode = start.elapsed();

        let start = Instant::now();
        let decoded = greedy(
            &mut Stepper {
                state: &mut self.state,
                threads: self.threads,
            },
            &self.profile.tokens,
            &self.profile.suppress,
            &self.profile.tokens.prompt(lang),
            self.profile.vocab_size,
            self.ctx.n_text_ctx() as usize,
        )?;
        let decode = start.elapsed();
        Ok((
            self.text(&decoded.tokens)?,
            decoded,
            Timings { encode, decode },
        ))
    }

    /// Join bytes before decoding: one Devanagari letter can span two tokens.
    fn text(&self, tokens: &[i32]) -> Result<String, Error> {
        let mut bytes = Vec::new();
        for &t in tokens {
            bytes.extend_from_slice(self.ctx.token_to_bytes(t)?);
        }
        Ok(String::from_utf8_lossy(&bytes).trim().to_owned())
    }
}
