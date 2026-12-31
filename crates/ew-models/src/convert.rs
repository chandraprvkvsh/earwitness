//! Tara's published weights (safetensors) to a whisper.cpp file with q5_0 weights.
//!
//! The converters that come with whisper.cpp do not fit: they write only part of Tara's vocabulary, which makes a
//! file that crashes when it is loaded. This writes every token, and the same bytes on every computer.

use crate::{Error, Result};
use half::{bf16, f16};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

// From Tara's config.json.
const VOCAB: usize = 51904;
const AUDIO_CTX: i32 = 1500;
const STATE: i32 = 1280;
const HEADS: i32 = 20;
const LAYERS: i32 = 32;
const TEXT_CTX: i32 = 448;
const MELS: usize = 128;

const MAGIC: i32 = 0x6767_6d6c;
/// "Mostly q5_0" in quantisation format 2.
const FILE_TYPE: i32 = 2008;
const F32: i32 = 0;
const F16: i32 = 1;
const Q5_0: i32 = 6;
const BLOCK: usize = 32;
const FREQUENCIES: usize = 201;

fn bad(what: impl std::fmt::Display) -> Error {
    Error::Convert(what.to_string())
}

fn ints(out: &mut impl Write, values: &[i32]) -> Result<()> {
    for v in values {
        out.write_all(&v.to_le_bytes())?;
    }
    Ok(())
}

pub fn tara(from: &Path, to: &Path) -> Result<()> {
    let file = ew_types::paths::create_private_file(to)?;
    let mut out = BufWriter::with_capacity(1 << 20, file);
    let head = [
        MAGIC,
        VOCAB as i32,
        AUDIO_CTX,
        STATE,
        HEADS,
        LAYERS,
        TEXT_CTX,
        STATE,
        HEADS,
        LAYERS,
        MELS as i32,
        FILE_TYPE,
    ];
    ints(&mut out, &head)?;
    ints(&mut out, &[MELS as i32, FREQUENCIES as i32])?;
    for v in mel_filters() {
        out.write_all(&v.to_le_bytes())?;
    }
    let tokens = vocabulary(
        &fs::read(from.join("vocab.json"))?,
        &fs::read(from.join("added_tokens.json"))?,
    )?;
    ints(&mut out, &[tokens.len() as i32])?;
    for t in &tokens {
        ints(&mut out, &[t.len() as i32])?;
        out.write_all(t)?;
    }
    tensors(&mut File::open(from.join("model.safetensors"))?, &mut out)?;
    out.into_inner().map_err(|e| e.into_error())?.sync_all()?;
    Ok(())
}

/// The bytes of every token. GPT-2 vocabularies write each byte as a printable character.
fn vocabulary(vocab: &[u8], added: &[u8]) -> Result<Vec<Vec<u8>>> {
    let printable = |b: u32| matches!(b, 33..=126 | 161..=172 | 174..=255);
    let mut byte_of = BTreeMap::new();
    let mut next = 256;
    for b in 0..=255_u8 {
        let code = if printable(b.into()) {
            b.into()
        } else {
            next += 1;
            next - 1
        };
        byte_of.insert(char::from_u32(code).expect("below the surrogates"), b);
    }
    let mut tokens: Vec<Option<Vec<u8>>> = vec![None; VOCAB];
    let vocab: BTreeMap<String, usize> = serde_json::from_slice(vocab).map_err(bad)?;
    for (text, id) in vocab {
        let bytes = text.chars().map(|c| byte_of.get(&c).copied()).collect();
        *tokens.get_mut(id).ok_or_else(|| bad("token id"))? = bytes;
    }
    let added: BTreeMap<String, usize> = serde_json::from_slice(added).map_err(bad)?;
    for (text, id) in added {
        *tokens.get_mut(id).ok_or_else(|| bad("token id"))? = Some(text.into_bytes());
    }
    Ok(tokens
        .into_iter()
        .enumerate()
        .map(|(i, t)| t.unwrap_or_else(|| format!("<|unused_{i}|>").into_bytes()))
        .collect())
}

/// Slaney-style mel filters, as Whisper was trained with.
fn mel_filters() -> Vec<f32> {
    let to_hz = |mel: f64| {
        if mel >= 15.0 {
            1000.0 * ((6.4_f64).ln() / 27.0 * (mel - 15.0)).exp()
        } else {
            200.0 * mel / 3.0
        }
    };
    let top = 15.0 + (8000.0_f64 / 1000.0).ln() * (27.0 / (6.4_f64).ln());
    let step = top / (MELS + 1) as f64;
    let hz: Vec<f64> = (0..MELS + 2)
        .map(|i| to_hz(if i == MELS + 1 { top } else { i as f64 * step }))
        .collect();
    let mut out = Vec::with_capacity(MELS * FREQUENCIES);
    for m in 0..MELS {
        let scale = 2.0 / (hz[m + 2] - hz[m]);
        for f in 0..FREQUENCIES {
            let f = f as f64 * 40.0;
            let down = -(hz[m] - f) / (hz[m + 1] - hz[m]);
            let up = (hz[m + 2] - f) / (hz[m + 2] - hz[m + 1]);
            let v = down.min(up);
            // Not `max`: the original keeps the sign of a zero, and the file is compared byte for byte.
            out.push((if v < 0.0 { 0.0 } else { v } * scale) as f32);
        }
    }
    out
}

#[derive(Deserialize)]
struct Entry {
    dtype: String,
    shape: Vec<usize>,
    data_offsets: [u64; 2],
}

fn tensors(file: &mut File, out: &mut impl Write) -> Result<()> {
    let mut len = [0; 8];
    file.read_exact(&mut len)?;
    let len = u64::from_le_bytes(len);
    if len > 16 << 20 {
        return Err(bad("the header is too long"));
    }
    let mut header = vec![0; len as usize];
    file.read_exact(&mut header)?;
    let mut entries: BTreeMap<String, serde_json::Value> =
        serde_json::from_slice(&header).map_err(bad)?;
    entries.remove("__metadata__");
    let mut entries = entries
        .into_iter()
        .map(|(name, v)| Ok((name, serde_json::from_value::<Entry>(v).map_err(bad)?)))
        .collect::<Result<Vec<_>>>()?;
    entries.sort_by_key(|(_, e)| e.data_offsets[0]);
    for (name, entry) in &entries {
        let count: usize = entry.shape.iter().product();
        let [start, end] = entry.data_offsets;
        if entry.dtype != "BF16" || end.checked_sub(start) != Some(count as u64 * 2) {
            return Err(bad(format!("unexpected layout of {name}")));
        }
        // The output layer is the token embedding once more.
        if name == "proj_out.weight" {
            continue;
        }
        file.seek(SeekFrom::Start(8 + len + start))?;
        let mut bytes = vec![0; count * 2];
        file.read_exact(&mut bytes)?;
        let values: Vec<f32> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| bf16::from_le_bytes(*b).to_f32())
            .collect();
        tensor(out, &rename(name)?, &entry.shape, &values)?;
    }
    Ok(())
}

fn tensor(out: &mut impl Write, name: &str, shape: &[usize], values: &[f32]) -> Result<()> {
    let conv_bias = matches!(name, "encoder.conv1.bias" | "encoder.conv2.bias");
    let mut shape = shape.to_vec();
    if conv_bias {
        shape.push(1);
    }
    let kind = match shape.len() {
        1 => F32,
        2 if conv_bias || name.ends_with("positional_embedding") => F32,
        2 => Q5_0,
        _ => F16,
    };
    ints(out, &[shape.len() as i32, name.len() as i32, kind])?;
    let dims: Vec<i32> = shape.iter().rev().map(|&d| d as i32).collect();
    ints(out, &dims)?;
    out.write_all(name.as_bytes())?;
    match kind {
        F32 => {
            for v in values {
                out.write_all(&v.to_le_bytes())?;
            }
        }
        F16 => {
            for v in values {
                out.write_all(&f16::from_f32(*v).to_le_bytes())?;
            }
        }
        _ => {
            if !shape[1].is_multiple_of(BLOCK) {
                return Err(bad(format!("{name} cannot be divided into blocks")));
            }
            for block in values.as_chunks::<BLOCK>().0 {
                out.write_all(&q5_0(block))?;
            }
        }
    }
    Ok(())
}

/// ggml's reference q5_0: a 16-bit scale, then the fifth bits, then the low four bits of 32 values.
fn q5_0(values: &[f32; BLOCK]) -> [u8; 22] {
    // Values pass through 16 bits first, as in the file this format is defined from.
    let x = values.map(|v| f16::from_f32(v).to_f32());
    let mut max = 0.0_f32;
    for v in x {
        if v.abs() > max.abs() {
            max = v;
        }
    }
    let d = max / -16.0;
    let id = if d == 0.0 { 0.0 } else { 1.0 / d };
    let q = x.map(|v| ((v * id + 16.5) as i8 as u8).min(31));
    let mut out = [0; 22];
    out[..2].copy_from_slice(&f16::from_f32(d).to_le_bytes());
    let mut high = 0_u32;
    for (i, q) in q.iter().enumerate() {
        high |= u32::from(q >> 4) << i;
    }
    out[2..6].copy_from_slice(&high.to_le_bytes());
    for i in 0..BLOCK / 2 {
        out[6 + i] = (q[i] & 15) | (q[i + BLOCK / 2] & 15) << 4;
    }
    out
}

fn rename(name: &str) -> Result<String> {
    let name = name.strip_prefix("model.").unwrap_or(name);
    let whole = match name {
        "encoder.embed_positions.weight" => "encoder.positional_embedding",
        "decoder.embed_positions.weight" => "decoder.positional_embedding",
        "decoder.embed_tokens.weight" => "decoder.token_embedding.weight",
        "encoder.layer_norm.weight" => "encoder.ln_post.weight",
        "encoder.layer_norm.bias" => "encoder.ln_post.bias",
        "decoder.layer_norm.weight" => "decoder.ln.weight",
        "decoder.layer_norm.bias" => "decoder.ln.bias",
        "encoder.conv1.weight"
        | "encoder.conv1.bias"
        | "encoder.conv2.weight"
        | "encoder.conv2.bias" => name,
        _ => "",
    };
    if !whole.is_empty() {
        return Ok(whole.to_owned());
    }
    let unknown = || bad(format!("unknown tensor {name}"));
    let (side, rest) = name.split_once(".layers.").ok_or_else(unknown)?;
    let (layer, rest) = rest.split_once('.').ok_or_else(unknown)?;
    let (what, kind) = rest.rsplit_once('.').ok_or_else(unknown)?;
    let what = match what {
        "self_attn.k_proj" => "attn.key",
        "self_attn.q_proj" => "attn.query",
        "self_attn.v_proj" => "attn.value",
        "self_attn.out_proj" => "attn.out",
        "self_attn_layer_norm" => "attn_ln",
        "encoder_attn.k_proj" => "cross_attn.key",
        "encoder_attn.q_proj" => "cross_attn.query",
        "encoder_attn.v_proj" => "cross_attn.value",
        "encoder_attn.out_proj" => "cross_attn.out",
        "encoder_attn_layer_norm" => "cross_attn_ln",
        "fc1" => "mlp.0",
        "fc2" => "mlp.2",
        "final_layer_norm" => "mlp_ln",
        _ => return Err(unknown()),
    };
    Ok(format!("{side}.blocks.{layer}.{what}.{kind}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn q5_0_keeps_values_within_half_a_step() {
        let x: [f32; BLOCK] = std::array::from_fn(|i| (i as f32 - 13.0) / 8.0);
        let b = q5_0(&x);
        let d = f16::from_le_bytes([b[0], b[1]]).to_f32();
        let high = u32::from_le_bytes(b[2..6].try_into().unwrap());
        for (i, v) in x.iter().enumerate() {
            let low = if i < 16 {
                b[6 + i] & 15
            } else {
                b[6 + i - 16] >> 4
            };
            let q = i32::from(low) | ((high >> i & 1) as i32) << 4;
            let back = (q - 16) as f32 * d;
            assert!((back - v).abs() <= d.abs() * 0.51, "{i}: {v} became {back}");
        }
        // A zero scale (with a sign, as in ggml) must not divide by zero.
        assert_eq!(q5_0(&[0.0; BLOCK])[..2], [0, 0x80]);
    }

    /// EW_TARA_HF=/directory/with/the/originals cargo test -p ew-models -- --ignored
    #[test]
    #[ignore = "needs EW_TARA_HF and 1.1 GB of disk"]
    fn the_real_model_converts_to_the_expected_file() {
        let from = std::env::var_os("EW_TARA_HF").expect("set EW_TARA_HF");
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("tara.bin");
        tara(Path::new(&from), &out).unwrap();
        crate::find("tara")
            .unwrap()
            .result
            .unwrap()
            .verify(&out)
            .unwrap();
    }

    #[test]
    fn names_and_tokens_are_translated() {
        assert_eq!(
            rename("model.decoder.layers.3.encoder_attn.k_proj.weight").unwrap(),
            "decoder.blocks.3.cross_attn.key.weight"
        );
        assert!(rename("model.other").is_err());
        let v = vocabulary("{\"Ġa\": 0, \"à\": 1}".as_bytes(), br#"{"<|x|>": 3}"#).unwrap();
        assert_eq!(v[0], b" a");
        assert_eq!(v[1], [0xe0]);
        assert_eq!(v[2], b"<|unused_2|>");
        assert_eq!((&v[3][..], v.len()), (&b"<|x|>"[..], VOCAB));
    }
}
