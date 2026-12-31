//! Writes FLAC in small blocks that can each be read on their own, so that a crash loses only the last one. Every
//! block is decoded again before it is written.

use crate::{Result, pipeline_error};
use flacenc::bitsink::ByteSink;
use flacenc::component::{BitRepr, StreamInfo};
use flacenc::config::Encoder;
use flacenc::error::{Verified, Verify};
use flacenc::source::{Fill, FrameBuf};
use std::io::{Cursor, Seek, SeekFrom, Write};

/// 85 ms at 48 kHz.
const BLOCK: usize = 4096;
/// The encoder takes no shorter one. The end of a file is filled up with silence, less than a millisecond.
const MIN_BLOCK: usize = 32;
/// Where the description of the stream begins, after "fLaC" and the head of its block.
const INFO_AT: u64 = 8;

pub struct FlacWriter<W: Write + Seek> {
    out: W,
    info: StreamInfo,
    encoder: Verified<Encoder>,
    plain: Verified<Encoder>,
    waiting: Vec<i32>,
    blocks: usize,
    samples: u64,
}

fn settings(compress: bool) -> Result<Verified<Encoder>> {
    let mut encoder = Encoder::default();
    encoder.subframe_coding.use_lpc = compress;
    encoder.subframe_coding.use_fixed = compress;
    encoder.into_verified().map_err(|(_, e)| pipeline_error(e))
}

/// The 34 bytes that describe the stream. The sizes of blocks in bytes and the checksum of all sound stay unknown (0),
/// and so does the number of samples until the end.
fn describe(rate: u32, samples: u64) -> [u8; 34] {
    let mut b = [0; 34];
    b[..2].copy_from_slice(&(BLOCK as u16).to_be_bytes());
    b[2..4].copy_from_slice(&(BLOCK as u16).to_be_bytes());
    // 20 bits rate, 3 bits channels - 1, 5 bits sample size - 1, 36 bits number of samples.
    let packed = u64::from(rate) << 44 | 15 << 36 | (samples & 0xf_ffff_ffff);
    b[10..18].copy_from_slice(&packed.to_be_bytes());
    b
}

impl<W: Write + Seek> FlacWriter<W> {
    /// `out` must not hold data back: a crash would lose it.
    pub fn new(mut out: W, rate: u32) -> Result<Self> {
        let mut info = StreamInfo::new(rate as usize, 1, 16).map_err(pipeline_error)?;
        info.set_block_sizes(BLOCK, BLOCK).map_err(pipeline_error)?;
        // The only block of description, and the last one: type 0, 34 bytes.
        let mut head = b"fLaC\x80\x00\x00\x22".to_vec();
        head.extend(describe(rate, 0));
        out.write_all(&head)?;
        Ok(Self {
            out,
            info,
            encoder: settings(true)?,
            plain: settings(false)?,
            waiting: Vec::with_capacity(2 * BLOCK),
            blocks: 0,
            samples: 0,
        })
    }

    /// After an error nothing more may be written: the file may end within a block.
    pub fn write(&mut self, samples: &[i16]) -> Result<()> {
        self.waiting.extend(samples.iter().map(|&s| i32::from(s)));
        self.full_blocks()
    }

    pub fn silence(&mut self, mut samples: u64) -> Result<()> {
        while samples > 0 {
            let now = samples.min(BLOCK as u64);
            self.waiting.resize(self.waiting.len() + now as usize, 0);
            self.full_blocks()?;
            samples -= now;
        }
        Ok(())
    }

    fn full_blocks(&mut self) -> Result<()> {
        while self.waiting.len() >= BLOCK {
            let rest = self.waiting.split_off(BLOCK);
            let block = std::mem::replace(&mut self.waiting, rest);
            self.block(&block)?;
        }
        Ok(())
    }

    fn block(&mut self, samples: &[i32]) -> Result<()> {
        let mut bytes = self.encode(&self.encoder, samples)?;
        if !reads_as(&bytes, samples) {
            bytes = self.encode(&self.plain, samples)?;
            if !reads_as(&bytes, samples) {
                return Err(pipeline_error("the FLAC encoder makes wrong data"));
            }
        }
        self.out.write_all(&bytes)?;
        self.blocks += 1;
        self.samples += samples.len() as u64;
        Ok(())
    }

    fn encode(&self, how: &Verified<Encoder>, samples: &[i32]) -> Result<Vec<u8>> {
        let mut buffer = FrameBuf::with_size(1, samples.len()).map_err(pipeline_error)?;
        buffer.fill_interleaved(samples).map_err(pipeline_error)?;
        let frame = flacenc::encode_fixed_size_frame(how, &buffer, self.blocks, &self.info)
            .map_err(pipeline_error)?;
        let mut bytes = ByteSink::new();
        frame.write(&mut bytes).map_err(pipeline_error)?;
        Ok(bytes.into_inner())
    }

    /// Write what is left, and the length into the description, which players need for seeking.
    pub fn finish(mut self) -> Result<W> {
        let mut rest = std::mem::take(&mut self.waiting);
        if !rest.is_empty() {
            rest.resize(rest.len().max(MIN_BLOCK), 0);
            self.block(&rest)?;
        }
        self.out.seek(SeekFrom::Start(INFO_AT))?;
        let info = describe(self.info.sample_rate() as u32, self.samples);
        self.out.write_all(&info)?;
        self.out.flush()?;
        Ok(self.out)
    }
}

/// Whether a decoder that shares no code with the encoder gets the same samples back.
fn reads_as(bytes: &[u8], samples: &[i32]) -> bool {
    let mut reader = claxon::frame::FrameReader::new(Cursor::new(bytes));
    matches!(reader.read_next_or_eof(Vec::new()), Ok(Some(block))
        if block.channels() == 1 && block.channel(0) == samples)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};

    /// A tone with noise, then silence, then full scale.
    fn sound(n: usize) -> Vec<i16> {
        let mut noise = 1u32;
        (0..n)
            .map(|i| {
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                match i * 3 / n {
                    0 => ((i as f32 * 0.05).sin() * 9000.0) as i16 + (noise >> 24) as i16,
                    1 => 0,
                    _ => {
                        if noise >> 31 == 0 {
                            i16::MAX
                        } else {
                            i16::MIN
                        }
                    }
                }
            })
            .collect()
    }

    fn read(bytes: &[u8]) -> (claxon::metadata::StreamInfo, Vec<i16>, bool) {
        let mut reader = claxon::FlacReader::new(Cursor::new(bytes)).unwrap();
        let info = reader.streaminfo();
        let (mut out, mut torn) = (Vec::new(), false);
        for s in reader.samples() {
            match s {
                Ok(s) => out.push(s as i16),
                Err(_) => {
                    torn = true;
                    break;
                }
            }
        }
        (info, out, torn)
    }

    #[test]
    fn what_goes_in_comes_out() {
        for rate in [16_000, 24_000, 44_100, 48_000, 96_000] {
            let sound = sound(30_001);
            let mut w = FlacWriter::new(Cursor::new(Vec::new()), rate).unwrap();
            for packet in sound.chunks(479) {
                w.write(packet).unwrap();
            }
            w.silence(10_000).unwrap();
            let bytes = w.finish().unwrap().into_inner();
            let (info, got, torn) = read(&bytes);
            assert_eq!((info.sample_rate, info.channels), (rate, 1));
            assert_eq!(info.bits_per_sample, 16);
            assert_eq!(info.samples, Some(40_001));
            assert!(!torn && got[..30_001] == sound && got[30_001..].iter().all(|s| *s == 0));
            assert_eq!(got.len(), 40_001);
        }
    }

    #[test]
    fn a_file_cut_anywhere_keeps_every_whole_block() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mic.flac");
        let sound = sound(20_000);
        let mut w = FlacWriter::new(File::create(&path).unwrap(), 48_000).unwrap();
        let mut ends = vec![fs::metadata(&path).unwrap().len()];
        for block in sound.as_chunks::<BLOCK>().0 {
            w.write(block).unwrap();
            // Nothing is held back.
            ends.push(fs::metadata(&path).unwrap().len());
        }
        // Killed: never finished.
        drop(w);
        let bytes = fs::read(&path).unwrap();
        assert_eq!(ends.last(), Some(&(bytes.len() as u64)));
        for cut in (ends[0] as usize..=bytes.len()).step_by(97) {
            let whole = ends.iter().filter(|e| **e <= cut as u64).count() - 1;
            let (info, got, _) = read(&bytes[..cut]);
            assert_eq!(info.samples, None);
            assert_eq!(got, sound[..whole * BLOCK], "cut at {cut}");
        }
    }

    #[test]
    fn a_very_short_or_empty_file_is_right_too() {
        for n in [0usize, 1, 31, 32, 33] {
            let mut w = FlacWriter::new(Cursor::new(Vec::new()), 48_000).unwrap();
            w.write(&vec![7; n]).unwrap();
            let (_, got, torn) = read(&w.finish().unwrap().into_inner());
            assert!(!torn);
            assert_eq!(got.len(), if n == 0 { 0 } else { n.max(MIN_BLOCK) });
            assert!(got[..n].iter().all(|s| *s == 7));
        }
    }

    #[test]
    fn wrong_data_is_noticed() {
        let w = FlacWriter::new(Cursor::new(Vec::new()), 48_000).unwrap();
        let samples: Vec<i32> = sound(BLOCK).into_iter().map(i32::from).collect();
        let mut bytes = w.encode(&w.encoder, &samples).unwrap();
        assert!(reads_as(&bytes, &samples));
        assert!(!reads_as(&bytes, &samples[1..]));
        let middle = bytes.len() / 2;
        bytes[middle] ^= 1;
        assert!(!reads_as(&bytes, &samples));
        // The way out when the encoder is wrong.
        assert!(reads_as(&w.encode(&w.plain, &samples).unwrap(), &samples));
    }
}
