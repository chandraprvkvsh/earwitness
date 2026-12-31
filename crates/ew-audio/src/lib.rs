//! Recordings as 16 kHz mono sound, and how speech in them is cut into turns and chunks. Links no native library:
//! both workers use it, and theirs must not meet in one program (see `ew-voice`).

mod flac;
mod level;
pub mod plan;
mod resample;
mod voiced;

pub use flac::{Error, Readable, Sound, parts, read_flac, read_part};
pub use level::even;
pub use voiced::has_voice;

pub const SAMPLE_RATE: usize = 16_000;
