//! For choosing [`ew_voice::SAME_VOICE`]: `voices MODELS THRESHOLD... -- FLAC...` prints one JSON line per file and
//! threshold with (start ms, end ms, voice).

use ew_audio::{even, read_flac};
use ew_voice::{SoundModels, find_speakers};
use std::path::Path;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let split = args.iter().position(|a| a == "--").ok_or("no --")?;
    let dir = Path::new(&args[0]);
    let models = SoundModels {
        vad: dir.join("silero_vad.onnx"),
        segmentation: dir.join("pyannote-segmentation-3-0.int8.onnx"),
        speaker: dir.join("nemo_en_titanet_small.onnx"),
    };
    for file in &args[split + 1..] {
        let sound = read_flac(Path::new(file))?;
        let samples = even(&sound.samples);
        for threshold in &args[1..split] {
            let found: Vec<_> = find_speakers(&samples, &models, 2, threshold.parse()?)?
                .iter()
                .map(|s| [s.span.start, s.span.end, s.voice.into()])
                .collect();
            println!("[{file:?},{threshold},{found:?}]");
        }
    }
    Ok(())
}
