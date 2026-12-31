//! H.264 in MP4, without a media framework: a recording in fragments, each complete on its own, and the normal file
//! that is made from it for playback. Pictures are only ever copied, never encoded again. There are no B-frames.

use crate::{Result, pipeline_error};
use ew_types::paths;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::Path;

/// Ticks per second in our files.
pub const TIMESCALE: u32 = 90_000;
/// A picture is never larger. A larger number in a file is damage.
const MAX_PICTURE: u32 = 64 << 20;
/// Eleven days at ten pictures per second.
const MAX_PICTURES: usize = 10_000_000;
/// Largest index that is read into memory: ten hours need about 5 MB.
const MAX_INDEX: u64 = 256 << 20;
/// Flags of a picture: depends on no other (a key frame), or depends on others.
const KEY: u32 = 0x0200_0000;
const NOT_KEY: u32 = 0x0101_0000;
/// The bit that says "not a key frame".
const NON_SYNC: u32 = 0x0001_0000;
/// Pictures that lie together in the normal file.
const CHUNK: usize = 10;
const MATRIX: [u32; 9] = [0x1_0000, 0, 0, 0, 0x1_0000, 0, 0, 0, 0x4000_0000];

/// What a player must know before the first picture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Format {
    pub width: u16,
    pub height: u16,
    pub sps: Vec<Vec<u8>>,
    pub pps: Vec<Vec<u8>>,
}

impl Format {
    /// Take the parameter sets in any order. `None` if one is missing or is not H.264.
    pub fn new(width: u16, height: u16, sets: Vec<Vec<u8>>) -> Option<Self> {
        let of = |kind: u8| -> Vec<Vec<u8>> {
            sets.iter()
                .filter(|s| s.first().is_some_and(|b| b & 0x1f == kind))
                .cloned()
                .collect()
        };
        let format = Self {
            width,
            height,
            sps: of(7),
            pps: of(8),
        };
        let fits = |sets: &[Vec<u8>], most| {
            !sets.is_empty() && sets.len() <= most && sets.iter().all(|s| s.len() <= 0xffff)
        };
        let good = fits(&format.sps, 31) && fits(&format.pps, 255) && format.sps[0].len() >= 4;
        good.then_some(format)
    }

    fn avcc(&self) -> Vec<u8> {
        let sps = &self.sps[0];
        // Lengths before each unit take 4 bytes.
        let mut b = vec![1, sps[1], sps[2], sps[3], 0xff];
        for (sets, mark) in [(&self.sps, 0xe0), (&self.pps, 0)] {
            b.push(mark | sets.len() as u8);
            for set in sets {
                b.extend((set.len() as u16).to_be_bytes());
                b.extend(set);
            }
        }
        // The high profiles also say: 4:2:0, 8 bits, no extensions.
        if matches!(sps[1], 100 | 110 | 122 | 144) {
            b.extend([0xfd, 0xf8, 0xf8, 0]);
        }
        b
    }
}

fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(body.len() + 8);
    b.extend((body.len() as u32 + 8).to_be_bytes());
    b.extend(kind);
    b.extend(body);
    b
}

/// A box that begins with a version and flags.
fn full(kind: &[u8; 4], version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
    let head = (u32::from(version) << 24 | flags).to_be_bytes();
    boxed(kind, &[&head, body].concat())
}

fn numbers(all: impl IntoIterator<Item = u32>) -> Vec<u8> {
    all.into_iter().flat_map(u32::to_be_bytes).collect()
}

fn file_type() -> Vec<u8> {
    boxed(b"ftyp", b"isom\0\0\x02\0isomiso6avc1mp41")
}

fn sample_description(format: &Format) -> Vec<u8> {
    let mut entry = vec![0; 78];
    entry[7] = 1;
    entry[24..26].copy_from_slice(&format.width.to_be_bytes());
    entry[26..28].copy_from_slice(&format.height.to_be_bytes());
    // 72 dpi, one picture per sample, 24 bits, no colour table.
    entry[29] = 0x48;
    entry[33] = 0x48;
    entry[41] = 1;
    entry[75] = 24;
    entry[76] = 0xff;
    entry[77] = 0xff;
    entry.extend(boxed(b"avcC", &format.avcc()));
    let avc1 = boxed(b"avc1", &entry);
    full(b"stsd", 0, 0, &[&numbers([1])[..], &avc1].concat())
}

/// The description of a film. `tables` is what follows the sample description.
fn film(
    timescale: u32,
    duration: u64,
    size: (u32, u32),
    stsd: &[u8],
    tables: &[u8],
    extra: &[u8],
) -> Vec<u8> {
    let long = duration.to_be_bytes();
    let times = [0u8; 16];
    let matrix = numbers(MATRIX);
    let mvhd = [
        &times[..],
        &timescale.to_be_bytes(),
        &long,
        // Speed 1, volume 1, reserved.
        &numbers([0x1_0000, 0x0100_0000, 0, 0]),
        &matrix,
        &[0; 24],
        &numbers([2]),
    ]
    .concat();
    let tkhd = [
        &times[..],
        &numbers([1, 0]),
        &long,
        &[0; 16],
        &matrix,
        &numbers([size.0, size.1]),
    ]
    .concat();
    // "und": no language.
    let mdhd = [
        &times[..],
        &timescale.to_be_bytes(),
        &long,
        &[0x55, 0xc4, 0, 0],
    ]
    .concat();
    let hdlr = b"\0\0\0\0vide\0\0\0\0\0\0\0\0\0\0\0\0Video\0";
    let dref = [&numbers([1])[..], &full(b"url ", 0, 1, &[])].concat();
    let dinf = boxed(b"dinf", &full(b"dref", 0, 0, &dref));
    let stbl = boxed(b"stbl", &[stsd, tables].concat());
    let minf = [full(b"vmhd", 0, 1, &[0; 8]), dinf, stbl].concat();
    let mdia = [
        full(b"mdhd", 1, 0, &mdhd),
        full(b"hdlr", 0, 0, hdlr),
        boxed(b"minf", &minf),
    ]
    .concat();
    // 3: shown, and part of the film.
    let trak = [full(b"tkhd", 1, 3, &tkhd), boxed(b"mdia", &mdia)].concat();
    let moov = [
        &full(b"mvhd", 1, 0, &mvhd)[..],
        &boxed(b"trak", &trak),
        extra,
    ]
    .concat();
    boxed(b"moov", &moov)
}

/// The beginning of a recording in fragments.
pub fn header(format: &Format) -> Vec<u8> {
    let empty = [
        full(b"stts", 0, 0, &numbers([0])),
        full(b"stsc", 0, 0, &numbers([0])),
        full(b"stsz", 0, 0, &numbers([0, 0])),
        full(b"stco", 0, 0, &numbers([0])),
    ]
    .concat();
    let mvex = boxed(b"mvex", &full(b"trex", 0, 0, &numbers([1, 1, 0, 0, 0])));
    let size = (
        u32::from(format.width) << 16,
        u32::from(format.height) << 16,
    );
    let stsd = sample_description(format);
    let moov = film(TIMESCALE, 0, size, &stsd, &empty, &mvex);
    [file_type(), moov].concat()
}

/// One encoded picture: units with their lengths before them, as in the file.
#[derive(Debug, Clone)]
pub struct Picture {
    pub data: Vec<u8>,
    pub key: bool,
    /// In ticks.
    pub duration: u32,
}

/// An index and the pictures it lists. `sequence` begins with 1.
pub fn fragment(sequence: u32, begins: u64, pictures: &[Picture]) -> Vec<u8> {
    let build = |data_at: u32| {
        let mut run = numbers([pictures.len() as u32, data_at]);
        for p in pictures {
            let flags = if p.key { KEY } else { NOT_KEY };
            run.extend(numbers([p.duration, p.data.len() as u32, flags]));
        }
        // Offsets count from this index.
        let traf = [
            full(b"tfhd", 0, 0x2_0000, &numbers([1])),
            full(b"tfdt", 1, 0, &begins.to_be_bytes()),
            // Offset of the data, then duration, size and flags of each picture.
            full(b"trun", 0, 0x701, &run),
        ]
        .concat();
        let mfhd = full(b"mfhd", 0, 0, &numbers([sequence]));
        boxed(b"moof", &[mfhd, boxed(b"traf", &traf)].concat())
    };
    let length = build(0).len() as u32;
    let mut out = build(length + 8);
    let data: usize = pictures.iter().map(|p| p.data.len()).sum();
    out.reserve(data + 8);
    out.extend((data as u32 + 8).to_be_bytes());
    out.extend(b"mdat");
    for p in pictures {
        out.extend(&p.data);
    }
    out
}

/// Where a picture is in a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Entry {
    at: u64,
    size: u32,
    duration: u32,
    /// How much later it is shown than decoded.
    shift: i32,
    key: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct Film {
    timescale: u32,
    size: (u32, u32),
    /// The sample description, as it is in the file.
    stsd: Vec<u8>,
    pictures: Vec<Entry>,
    /// Bytes of pictures in the file, listed or not.
    data: u64,
}

fn damaged() -> crate::CaptureError {
    pipeline_error("the index of the film is damaged")
}

fn u32_at(b: &[u8], at: usize) -> Result<u32> {
    let bytes = b.get(at..at + 4).ok_or_else(damaged)?;
    Ok(u32::from_be_bytes(bytes.try_into().expect("4 bytes")))
}

fn u64_at(b: &[u8], at: usize) -> Result<u64> {
    Ok(u64::from(u32_at(b, at)?) << 32 | u64::from(u32_at(b, at + 4)?))
}

/// The boxes inside a box: kind and body.
fn inside(b: &[u8]) -> Result<Vec<([u8; 4], Range<usize>)>> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < b.len() {
        let length = u32_at(b, at)? as usize;
        let kind = b.get(at + 4..at + 8).ok_or_else(damaged)?;
        if length < 8 || length > b.len() - at {
            return Err(damaged());
        }
        out.push((kind.try_into().expect("4 bytes"), at + 8..at + length));
        at += length;
    }
    Ok(out)
}

fn find<'a>(mut b: &'a [u8], path: &[&[u8; 4]]) -> Result<&'a [u8]> {
    for kind in path {
        let (_, range) = inside(b)?
            .into_iter()
            .find(|(k, _)| k == *kind)
            .ok_or_else(damaged)?;
        b = &b[range];
    }
    Ok(b)
}

/// The numbers of a table, from its count on. `width` is how many numbers make a row.
fn table(b: &[u8], count_at: usize, width: usize) -> Result<Vec<u32>> {
    let count = u32_at(b, count_at)? as usize * width;
    let body = b.get(count_at + 4..).unwrap_or_default();
    if count > body.len() / 4 {
        return Err(damaged());
    }
    (0..count).map(|i| u32_at(body, i * 4)).collect()
}

/// Read the index of a film, in fragments or normal. Stops at `length`.
fn read(path: &Path, length: u64) -> Result<Film> {
    let mut file = File::open(path)?;
    let length = length.min(file.metadata()?.len());
    let mut film: Option<(Film, [u32; 3])> = None;
    let (mut at, mut data) = (0, 0);
    while length - at >= 8 {
        let mut head = [0u8; 16];
        file.seek(SeekFrom::Start(at))?;
        file.read_exact(&mut head[..8])?;
        let mut size = u64::from(u32_at(&head, 0)?);
        let mut body_at = 8;
        if size == 1 {
            file.read_exact(&mut head[8..])?;
            size = u64_at(&head, 8)?;
            body_at = 16;
        }
        if size < body_at || size > length - at {
            return Err(damaged());
        }
        let kind = &head[4..8];
        if kind == b"mdat" {
            data += size - body_at;
        }
        if kind == b"moov" || kind == b"moof" {
            if size > MAX_INDEX {
                return Err(damaged());
            }
            let mut body = vec![0; (size - body_at) as usize];
            file.read_exact(&mut body)?;
            if kind == b"moov" {
                if film.is_some() {
                    return Err(damaged());
                }
                film = Some(description(&body)?);
            } else {
                let (film, defaults) = film.as_mut().ok_or_else(damaged)?;
                pictures_of_fragment(&body, at, *defaults, &mut film.pictures)?;
            }
        }
        at += size;
    }
    let (mut film, _) = film.ok_or_else(damaged)?;
    film.data = data;
    let whole = |e: &Entry| {
        let end = e.at.checked_add(u64::from(e.size));
        e.size <= MAX_PICTURE && end.is_some_and(|end| end <= length)
    };
    if !film.pictures.iter().all(whole) {
        return Err(damaged());
    }
    Ok(film)
}

/// The film that a `moov` describes, and what fragments leave out: duration, size and flags.
fn description(moov: &[u8]) -> Result<(Film, [u32; 3])> {
    let tracks = inside(moov)?.iter().filter(|(k, _)| k == b"trak").count();
    if tracks != 1 {
        return Err(damaged());
    }
    let tkhd = find(moov, &[b"trak", b"tkhd"])?;
    let mdhd = find(moov, &[b"trak", b"mdia", b"mdhd"])?;
    let stbl = find(moov, &[b"trak", b"mdia", b"minf", b"stbl"])?;
    let last = tkhd.len().checked_sub(8).ok_or_else(damaged)?;
    let film = Film {
        timescale: u32_at(mdhd, if mdhd.first() == Some(&1) { 20 } else { 12 })?,
        size: (u32_at(tkhd, last)?, u32_at(tkhd, last + 4)?),
        stsd: boxed(b"stsd", find(stbl, &[b"stsd"])?),
        pictures: pictures_of_table(stbl)?,
        data: 0,
    };
    if film.timescale == 0 {
        return Err(damaged());
    }
    let defaults = match find(moov, &[b"mvex", b"trex"]) {
        Ok(trex) => [u32_at(trex, 12)?, u32_at(trex, 16)?, u32_at(trex, 20)?],
        Err(_) => [0; 3],
    };
    Ok((film, defaults))
}

fn pictures_of_table(stbl: &[u8]) -> Result<Vec<Entry>> {
    let part = |kind: &[u8; 4]| find(stbl, &[kind]).ok();
    let stsz = part(b"stsz").ok_or_else(damaged)?;
    let sizes = match u32_at(stsz, 4)? {
        0 => table(stsz, 8, 1)?,
        // Our pictures are never all of one size.
        _ => return Err(damaged()),
    };
    // Rows of "so many times this value".
    let runs = |kind: &[u8; 4]| -> Result<Vec<u32>> {
        let Some(b) = part(kind) else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for row in table(b, 4, 2)?.as_chunks::<2>().0 {
            if row[0] as usize > sizes.len() - out.len() {
                return Err(damaged());
            }
            out.resize(out.len() + row[0] as usize, row[1]);
        }
        Ok(out)
    };
    let durations = runs(b"stts")?;
    let shifts = runs(b"ctts")?;
    let keys = part(b"stss").map(|b| table(b, 4, 1)).transpose()?;
    let chunks: Vec<u64> = if let Some(b) = part(b"stco") {
        table(b, 4, 1)?.into_iter().map(u64::from).collect()
    } else {
        let b = part(b"co64").ok_or_else(damaged)?;
        let halves = table(b, 4, 2)?;
        halves
            .as_chunks::<2>()
            .0
            .iter()
            .map(|h| u64::from(h[0]) << 32 | u64::from(h[1]))
            .collect()
    };
    let rows = table(part(b"stsc").ok_or_else(damaged)?, 4, 3)?;
    let rows = rows.as_chunks::<3>().0;
    let mut out: Vec<Entry> = Vec::with_capacity(sizes.len());
    let mut row = 0;
    for (number, begin) in chunks.iter().enumerate() {
        while rows
            .get(row + 1)
            .is_some_and(|r| r[0] as usize <= number + 1)
        {
            row += 1;
        }
        let mut at = *begin;
        for _ in 0..rows.get(row).ok_or_else(damaged)?[1] {
            let i = out.len();
            let size = *sizes.get(i).ok_or_else(damaged)?;
            out.push(Entry {
                at,
                size,
                duration: *durations.get(i).ok_or_else(damaged)?,
                shift: shifts.get(i).map_or(0, |s| *s as i32),
                // Numbers from 1, in order.
                key: keys
                    .as_ref()
                    .is_none_or(|k| k.binary_search(&(i as u32 + 1)).is_ok()),
            });
            at = at.checked_add(u64::from(size)).ok_or_else(damaged)?;
        }
    }
    if out.len() != sizes.len() {
        return Err(damaged());
    }
    Ok(out)
}

fn pictures_of_fragment(
    moof: &[u8],
    moof_at: u64,
    defaults: [u32; 3],
    out: &mut Vec<Entry>,
) -> Result<()> {
    let traf = find(moof, &[b"traf"])?;
    let tfhd = find(traf, &[b"tfhd"])?;
    let flags = u32_at(tfhd, 0)? & 0xff_ffff;
    let mut at = 8;
    let mut take = |bit: u32, width: usize| {
        let here = at;
        let there = flags & bit != 0;
        at += if there { width } else { 0 };
        there.then_some(here)
    };
    let base = take(1, 8).map(|i| u64_at(tfhd, i)).transpose()?;
    take(2, 4);
    let mut of_all = defaults;
    for (value, bit) in of_all.iter_mut().zip([8, 0x10, 0x20]) {
        if let Some(i) = take(bit, 4) {
            *value = u32_at(tfhd, i)?;
        }
    }
    let base = base.unwrap_or(moof_at);
    let mut next = None;
    for (_, range) in inside(traf)?.into_iter().filter(|(k, _)| k == b"trun") {
        let b = &traf[range];
        let flags = u32_at(b, 0)?;
        let signed = flags >> 24 == 1;
        let count = u32_at(b, 4)?;
        let mut at = 8;
        let mut number = |bit: u32| -> Result<Option<u32>> {
            if flags & bit == 0 {
                return Ok(None);
            }
            at += 4;
            u32_at(b, at - 4).map(Some)
        };
        let mut data_at = match number(1)? {
            Some(offset) => base
                .checked_add_signed(i64::from(offset as i32))
                .ok_or_else(damaged)?,
            None => next.ok_or_else(damaged)?,
        };
        let first_flags = number(4)?;
        for i in 0..count {
            let duration = number(0x100)?.unwrap_or(of_all[0]);
            let size = number(0x200)?.unwrap_or(of_all[1]);
            let own = number(0x400)?;
            let shift = number(0x800)?.unwrap_or(0);
            if !signed && shift > i32::MAX as u32 {
                return Err(damaged());
            }
            let flags = own.or(first_flags.filter(|_| i == 0)).unwrap_or(of_all[2]);
            out.push(Entry {
                at: data_at,
                size,
                duration,
                shift: shift as i32,
                key: flags & NON_SYNC == 0,
            });
            data_at = data_at.checked_add(u64::from(size)).ok_or_else(damaged)?;
            // A damaged count would go on for hours.
            if size == 0 || out.len() > MAX_PICTURES {
                return Err(damaged());
            }
        }
        next = Some(data_at);
    }
    Ok(())
}

/// Rows of "so many times this value".
fn runs(values: impl Iterator<Item = u32>) -> Vec<u8> {
    let mut rows: Vec<[u32; 2]> = Vec::new();
    for v in values {
        match rows.last_mut() {
            Some(row) if row[1] == v => row[0] += 1,
            _ => rows.push([1, v]),
        }
    }
    [numbers([rows.len() as u32]), numbers(rows.concat())].concat()
}

/// Write the pictures of a recording in fragments into a normal file, with the index first.
pub fn remux(source: &Path, target: &Path) -> Result<()> {
    let film_in = read(source, u64::MAX)?;
    let pictures = &film_in.pictures;
    if pictures.is_empty() {
        return Err(pipeline_error("the recording has no picture"));
    }
    let count = pictures.len() as u32;
    let mut shared = full(b"stts", 0, 0, &runs(pictures.iter().map(|p| p.duration)));
    if pictures.iter().any(|p| p.shift != 0) {
        let shifts = runs(pictures.iter().map(|p| p.shift as u32));
        shared.extend(full(b"ctts", 1, 0, &shifts));
    }
    let keys: Vec<u32> = (1..=count)
        .zip(pictures)
        .filter_map(|(i, p)| p.key.then_some(i))
        .collect();
    let keys = [vec![keys.len() as u32], keys].concat();
    shared.extend(full(b"stss", 0, 0, &numbers(keys)));
    let rest = count % CHUNK as u32;
    let mut rows = vec![[1, CHUNK as u32, 1]];
    if rest > 0 {
        let last = count / CHUNK as u32 + 1;
        if last == 1 {
            rows.clear();
        }
        rows.push([last, rest, 1]);
    }
    let rows = [vec![rows.len() as u32], rows.concat()].concat();
    shared.extend(full(b"stsc", 0, 0, &numbers(rows)));
    let sizes = [0, count]
        .into_iter()
        .chain(pictures.iter().map(|p| p.size));
    shared.extend(full(b"stsz", 0, 0, &numbers(sizes)));

    let data: u64 = pictures.iter().map(|p| u64::from(p.size)).sum();
    let duration = pictures.iter().map(|p| u64::from(p.duration)).sum();
    // Room for the index, which grows by about 20 bytes for each picture.
    let long = data + u64::from(count) * 40 + (1 << 20) > u64::from(u32::MAX);
    let head = |data_at: u64| {
        let mut at = data_at;
        let mut offsets = numbers([count.div_ceil(CHUNK as u32)]);
        for chunk in pictures.chunks(CHUNK) {
            if long {
                offsets.extend(at.to_be_bytes());
            } else {
                offsets.extend((at as u32).to_be_bytes());
            }
            at += chunk.iter().map(|p| u64::from(p.size)).sum::<u64>();
        }
        let kind = if long { b"co64" } else { b"stco" };
        let tables = [&shared[..], &full(kind, 0, 0, &offsets)].concat();
        let moov = film(
            film_in.timescale,
            duration,
            film_in.size,
            &film_in.stsd,
            &tables,
            &[],
        );
        // The long form of a box's length.
        let mdat = [&numbers([1])[..], b"mdat", &(data + 16).to_be_bytes()].concat();
        [file_type(), moov, mdat].concat()
    };
    let length = head(0).len() as u64;
    let mut out = BufWriter::with_capacity(1 << 20, paths::create_private_file(target)?);
    out.write_all(&head(length))?;
    let mut input = BufReader::with_capacity(1 << 20, File::open(source)?);
    let mut data = Vec::new();
    for p in pictures {
        picture(&mut input, p, &mut data)?;
        out.write_all(&data)?;
    }
    out.flush()?;
    Ok(())
}

fn picture(file: &mut BufReader<File>, entry: &Entry, into: &mut Vec<u8>) -> io::Result<()> {
    let here = file.stream_position()?;
    // Stays in the buffer when it can.
    file.seek_relative(entry.at as i64 - here as i64)?;
    into.resize(entry.size as usize, 0);
    file.read_exact(into)
}

/// Whether the lengths inside a picture fit together. Rubbish in place of a picture does not pass.
fn well_formed(mut data: &[u8]) -> bool {
    let mut units = 0;
    while !data.is_empty() {
        let Ok(length) = u32_at(data, 0) else {
            return false;
        };
        let length = length as usize;
        // The top bit of a unit is always 0.
        if length == 0 || length > data.len() - 4 || data[4] & 0x80 != 0 {
            return false;
        }
        data = &data[4 + length..];
        units += 1;
    }
    units > 0
}

/// Compare a normal file with the recording it was made from: the same description, times and key frames, and every
/// picture the same to the last byte. So nothing is lost when the recording is removed, whether or not a picture can
/// be decoded, and no decoder is needed. `pictures` is how many the recording must have.
pub fn same(source: &Path, target: &Path, pictures: u64) -> std::result::Result<(), String> {
    let text = |e: crate::CaptureError| e.to_string();
    let (a, b) = (
        read(source, u64::MAX).map_err(text)?,
        read(target, u64::MAX).map_err(text)?,
    );
    if (a.timescale, a.size, &a.stsd) != (b.timescale, b.size, &b.stsd) {
        return Err("it describes another film".into());
    }
    if a.pictures.len() as u64 != pictures || b.pictures.len() != a.pictures.len() {
        return Err(format!(
            "it has {} pictures instead of {pictures}",
            b.pictures.len()
        ));
    }
    // A damaged index can list too little.
    let listed: u64 = a.pictures.iter().map(|p| u64::from(p.size)).sum();
    if listed != a.data {
        return Err("the recording holds more than its index lists".into());
    }
    let open = |p: &Path| {
        File::open(p)
            .map(|f| BufReader::with_capacity(1 << 20, f))
            .map_err(|e| e.to_string())
    };
    let (mut from, mut to) = (open(source)?, open(target)?);
    let (mut old, mut new) = (Vec::new(), Vec::new());
    for (i, (p, q)) in a.pictures.iter().zip(&b.pictures).enumerate() {
        let i = i + 1;
        if (p.size, p.duration, p.shift, p.key) != (q.size, q.duration, q.shift, q.key) {
            return Err(format!("picture {i} is listed differently"));
        }
        picture(&mut from, p, &mut old).map_err(|e| e.to_string())?;
        picture(&mut to, q, &mut new).map_err(|e| e.to_string())?;
        if old != new {
            return Err(format!("picture {i} is not the same"));
        }
        if !well_formed(&old) {
            return Err(format!("picture {i} is damaged"));
        }
    }
    Ok(())
}

/// Take a recording apart, for tests that have GStreamer to compare with.
#[cfg(all(test, target_os = "linux"))]
pub fn take_apart(path: &Path) -> (Format, Vec<Picture>) {
    let film = read(path, u64::MAX).unwrap();
    let at = film.stsd.windows(4).position(|w| w == b"avcC").unwrap() + 4;
    let length = u32_at(&film.stsd, at - 8).unwrap() as usize - 8;
    let avcc = film.stsd[at..at + length].to_vec();
    let sps = usize::from(avcc[6]) << 8 | usize::from(avcc[7]);
    let sets = vec![
        avcc[8..8 + sps].to_vec(),
        avcc[11 + sps..][..usize::from(avcc[10 + sps])].to_vec(),
    ];
    let size = ((film.size.0 >> 16) as u16, (film.size.1 >> 16) as u16);
    let format = Format::new(size.0, size.1, sets).unwrap();
    let mut file = BufReader::new(File::open(path).unwrap());
    let pictures = film.pictures.iter().map(|e| {
        let mut data = Vec::new();
        picture(&mut file, e, &mut data).unwrap();
        Picture {
            data,
            key: e.key,
            duration: e.duration,
        }
    });
    let pictures = pictures.collect();
    assert_eq!(format.avcc(), avcc);
    (format, pictures)
}
