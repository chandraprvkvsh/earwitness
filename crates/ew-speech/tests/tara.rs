//! Needs the converted model, so it is ignored by default:
//! EW_TARA_GGML=/path/tara-q5_0.bin EW_GPU=1 cargo test -p ew-speech --release --features vulkan -- --ignored --nocapture

use ew_speech::{Error, Language, ModelProfile, SpeechModel};
use std::path::PathBuf;

#[test]
#[ignore = "needs EW_TARA_GGML"]
fn real_model_loads_checks_ids_and_validates_audio() {
    let path = PathBuf::from(std::env::var_os("EW_TARA_GGML").expect("set EW_TARA_GGML"));
    let gpu = std::env::var("EW_GPU").map_or(0, |s| s.parse().unwrap());
    let good = ModelProfile::builtin("tara").unwrap();

    // The ids whisper.cpp would work out from the vocabulary size must be refused.
    let mut wrong = good.clone();
    wrong.tokens.transcribe = 50358 + 1 + 40;
    let err = SpeechModel::load(&path, wrong, 2, Some(gpu)).err().unwrap();
    assert!(matches!(err, Error::Mismatch(_)), "{err}");

    let mut model = SpeechModel::load(&path, good, 2, Some(gpu)).unwrap();
    for bad in [0, 30 * 16_000 + 1] {
        let err = model.transcribe(&vec![0.0; bad], Language::Hindi);
        assert!(matches!(err, Err(Error::AudioLength(_))));
    }
    let err = model.transcribe(&[f32::NAN; 1600], Language::Hindi);
    assert!(matches!(err, Err(Error::AudioNotFinite)));

    for lang in [Language::Hinglish, Language::Hindi, Language::English] {
        let (text, decoded, _) = model.transcribe(&[0.0; 5 * 16_000], lang).unwrap();
        println!(
            "5 s of silence, {lang:?}: {text:?} no_speech {}",
            decoded.no_speech_prob
        );
    }
}
