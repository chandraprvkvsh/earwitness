//! Writes one track of sound from packets with times: keeps the file on the clock, begins a new one when it must,
//! and tells how it goes. No system calls for capture here, so it is tested on every system.

use crate::disk::{Syncer, file_size};
use crate::flac::FlacWriter;
use crate::pcm::{Aligner, peak_db};
use crate::recent::Recent;
use crate::{EventSink, Result, TrackSummary};
use ew_types::{Event, Track, paths};
use std::fs::File;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Peaks below this count as silence. A dead device gives exact zeros; a quiet room is louder than this.
const SILENCE_DB: f64 = -70.0;
/// Rate of a file that begins without any data.
pub const RATE: u32 = 48_000;
/// Silence is written up to this long before now, so that late packets still fit.
const LATE_NS: u64 = 1_000_000_000;

/// What the writer and the callbacks tell the main loop.
pub struct Shared {
    /// The open file: part, path and samples.
    pub file: Option<(u32, PathBuf)>,
    pub recorded_ms: u64,
    pub peak_db: Option<f64>,
    pub recent: Recent,
    pub added: u64,
    pub dropped: u64,
    /// Files that are complete.
    pub done: Vec<TrackSummary>,
    pub data_at: Instant,
    pub got_data: bool,
    pub loud_at: Option<Instant>,
    pub error: Option<String>,
}

impl Shared {
    pub fn new() -> Self {
        Self {
            file: None,
            recorded_ms: 0,
            peak_db: None,
            recent: Recent::default(),
            added: 0,
            dropped: 0,
            done: Vec::new(),
            data_at: Instant::now(),
            got_data: false,
            loud_at: None,
            error: None,
        }
    }
}

pub fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct Packet {
    pub at_ns: u64,
    pub rate: u32,
    pub samples: Vec<i16>,
}

pub struct Writer {
    track: Track,
    meeting: PathBuf,
    sink: Arc<dyn EventSink>,
    shared: Arc<Mutex<Shared>>,
    /// When the stream began, or began again after sleep.
    started: u64,
    now: fn() -> u64,
    part: Option<Part>,
    /// Loudest sample of the running fifth of a second, and how many samples it has.
    peak: (Vec<i16>, usize),
}

struct Part {
    number: u32,
    path: PathBuf,
    rate: u32,
    flac: FlacWriter<File>,
    aligner: Aligner,
    _syncer: Syncer,
}

impl Writer {
    /// `now` is our clock.
    pub fn new(
        track: Track,
        meeting: PathBuf,
        sink: Arc<dyn EventSink>,
        shared: Arc<Mutex<Shared>>,
        started: u64,
        now: fn() -> u64,
    ) -> Self {
        Self {
            track,
            meeting,
            sink,
            shared,
            started,
            now,
            part: None,
            peak: (Vec::new(), 0),
        }
    }

    pub fn run(mut self, packets: &Receiver<Packet>) {
        let result = self.receive(packets);
        let error = result.and_then(|()| self.finish()).err();
        if let Some(e) = error {
            // The file is good up to the last whole block. Say how long it is.
            self.give_up();
            lock(&self.shared).error.get_or_insert(e.to_string());
        }
    }

    fn receive(&mut self, packets: &Receiver<Packet>) -> Result<()> {
        loop {
            match packets.recv_timeout(Duration::from_millis(500)) {
                Ok(p) => self.packet(&p)?,
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
                Err(RecvTimeoutError::Timeout) => {
                    if lock(&self.shared).error.is_some() {
                        return Ok(());
                    }
                    if self.track == Track::Remote {
                        self.fill()?;
                    }
                }
            }
        }
    }

    fn packet(&mut self, p: &Packet) -> Result<()> {
        if p.samples.is_empty() {
            return Ok(());
        }
        let n = p.samples.len();
        let open = self.part.as_mut().filter(|part| part.rate == p.rate);
        let fit = match open.and_then(|part| part.aligner.fit(p.at_ns, n)) {
            Some(fit) => fit,
            None => {
                // The first packet, a new rate, or a long gap such as sleep.
                self.finish()?;
                self.begin(p.rate, p.at_ns)?;
                let part = self.part.as_mut().expect("just made");
                part.aligner.fit(p.at_ns, n).unwrap_or_default()
            }
        };
        let part = self.part.as_mut().expect("open or just made");
        part.flac.silence(fit.add)?;
        part.flac.write(&p.samples[fit.drop..])?;
        self.level(&p.samples, p.rate);
        let mut s = lock(&self.shared);
        s.data_at = Instant::now();
        s.got_data = true;
        self.tell(&mut s);
        Ok(())
    }

    fn tell(&self, s: &mut Shared) {
        if let Some(part) = &self.part {
            s.recorded_ms = part.aligner.written_ms();
            s.added = part.aligner.added;
            s.dropped = part.aligner.dropped;
        }
    }

    fn level(&mut self, samples: &[i16], rate: u32) {
        let (loudest, count) = &mut self.peak;
        // The sign does not matter, only one sample must be kept.
        loudest.extend(samples.iter().copied().max_by_key(|s| s.unsigned_abs()));
        *count += samples.len();
        if *count >= rate as usize / 5 {
            let db = peak_db(loudest);
            loudest.clear();
            *count = 0;
            let mut s = lock(&self.shared);
            s.peak_db = Some(db);
            s.recent.push(Instant::now(), db);
            if db > SILENCE_DB {
                s.loud_at = Some(Instant::now());
            }
        }
    }

    /// Keep the file on the clock while the system sends nothing.
    fn fill(&mut self) -> Result<()> {
        let until = (self.now)().saturating_sub(LATE_NS);
        if self.part.is_none() {
            if until < self.started + 2 * LATE_NS {
                return Ok(());
            }
            self.begin(RATE, self.started)?;
        }
        let part = self.part.as_mut().expect("just made");
        match part.aligner.fit(until, 0) {
            Some(fit) => {
                part.flac.silence(fit.add)?;
                self.tell(&mut lock(&self.shared));
            }
            // After sleep. The next packet begins a new file.
            None => {
                self.finish()?;
                self.started = (self.now)();
            }
        }
        Ok(())
    }

    fn begin(&mut self, rate: u32, at_ns: u64) -> Result<()> {
        let (number, path) = paths::reserve_part(&self.meeting, self.track.file_name())?;
        let opened = File::options()
            .write(true)
            .open(&path)
            .map_err(Into::into)
            .and_then(|file| Ok((FlacWriter::new(file, rate)?, Syncer::new(&path)?)));
        let (flac, syncer) = match opened {
            Ok(o) => o,
            Err(e) => {
                // It holds no sound. Left there, every new try would add one more, as long as the disk is full. The
                // folder stays: the other track may be about to make its file in it, and the next try uses it again.
                let _ = std::fs::remove_file(&path);
                return Err(e);
            }
        };
        self.part = Some(Part {
            number,
            rate,
            flac,
            aligner: Aligner::new(rate, at_ns),
            _syncer: syncer,
            path: path.clone(),
        });
        self.sink.emit(Event::TrackStarted {
            track: self.track,
            part: number,
            file: format!("parts/{number:03}/{}", self.track.file_name()),
            codec: "flac".into(),
            start_mono_ns: at_ns,
        });
        let mut s = lock(&self.shared);
        s.file = Some((number, path));
        s.recorded_ms = 0;
        Ok(())
    }

    fn finish(&mut self) -> Result<()> {
        let Some(part) = self.part.take() else {
            return Ok(());
        };
        let result = part.flac.finish();
        self.ended(part.number, part.path, part.aligner.written_ms());
        result.map(|_| ())
    }

    fn give_up(&mut self) {
        if let Some(part) = self.part.take() {
            self.ended(part.number, part.path, part.aligner.written_ms());
        }
    }

    fn ended(&self, part: u32, path: PathBuf, duration_ms: u64) {
        let summary = TrackSummary {
            track: self.track,
            part,
            duration_ms,
            bytes: file_size(&path),
            path,
        };
        self.sink.emit(Event::TrackStopped {
            track: summary.track,
            part: summary.part,
            duration_ms: summary.duration_ms,
            bytes: summary.bytes,
        });
        let mut s = lock(&self.shared);
        s.file = None;
        s.done.push(summary);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    const S: u64 = 1_000_000_000;

    struct Rig {
        writer: Writer,
        shared: Arc<Mutex<Shared>>,
        events: Arc<Mutex<Vec<Event>>>,
        dir: tempfile::TempDir,
    }

    fn rig(track: Track, now: fn() -> u64) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let shared = Arc::new(Mutex::new(Shared::new()));
        let events = Arc::new(Mutex::new(Vec::new()));
        let seen = events.clone();
        let sink = Arc::new(move |e: Event| seen.lock().unwrap().push(e));
        let meeting = dir.path().to_owned();
        Rig {
            writer: Writer::new(track, meeting, sink, shared.clone(), 100 * S, now),
            shared,
            events,
            dir,
        }
    }

    impl Rig {
        fn packet(&mut self, at_ns: u64, rate: u32, seconds: u32, value: i16) {
            let samples = vec![value; (rate * seconds) as usize];
            let packet = Packet {
                at_ns,
                rate,
                samples,
            };
            self.writer.packet(&packet).unwrap();
        }

        fn files(&self) -> usize {
            let parts = std::fs::read_dir(self.dir.path().join("parts"));
            parts.map_or(0, |d| d.count())
        }

        fn starts(&self) -> Vec<u64> {
            let events = self.events.lock().unwrap();
            let start = |e: &Event| match e {
                Event::TrackStarted { start_mono_ns, .. } => Some(*start_mono_ns),
                _ => None,
            };
            events.iter().filter_map(start).collect()
        }
    }

    #[test]
    fn a_new_rate_or_a_long_gap_begins_a_new_file() {
        let mut r = rig(Track::Mic, || 0);
        r.packet(100 * S, 48_000, 1, 1000);
        // Two seconds are missing: filled.
        r.packet(103 * S, 48_000, 1, 1000);
        r.packet(104 * S, 16_000, 1, 1000);
        // An hour of sleep.
        r.packet(3700 * S, 16_000, 1, 1000);
        r.writer.finish().unwrap();
        assert_eq!(r.starts(), [100 * S, 104 * S, 3700 * S]);
        let s = lock(&r.shared);
        let lengths: Vec<u64> = s.done.iter().map(|t| t.duration_ms).collect();
        assert_eq!(lengths, [4000, 1000, 1000]);
        assert!(s.file.is_none() && s.loud_at.is_some());
        // What `record status` shows is fed by the writer.
        assert!(s.recent.peak_db(Instant::now()) > -60.0);
        for t in &s.done {
            let flac = claxon::FlacReader::open(&t.path).unwrap();
            let info = flac.streaminfo();
            let ms = info.samples.unwrap() * 1000 / u64::from(info.sample_rate);
            assert_eq!(ms, t.duration_ms);
        }
    }

    #[test]
    fn a_silent_computer_gets_a_file_that_stays_on_the_clock() {
        static NOW: AtomicU64 = AtomicU64::new(0);
        let mut r = rig(Track::Remote, || NOW.load(Ordering::SeqCst));
        let at = |r: &mut Rig, s: u64| {
            NOW.store(s * S, Ordering::SeqCst);
            r.writer.fill().unwrap();
        };
        at(&mut r, 101);
        assert_eq!(r.files(), 0, "the first packet may still come");
        for s in 103..=110 {
            at(&mut r, s);
        }
        assert_eq!(lock(&r.shared).recorded_ms, 9000);
        // The first sound fits in behind the silence.
        r.packet(109 * S + S / 2, 48_000, 1, 5000);
        assert_eq!(lock(&r.shared).recorded_ms, 10_500);
        assert_eq!(r.files(), 1);
        // Asleep for an hour. One file for the time after it, not one each time.
        for s in 3700..3720 {
            at(&mut r, s);
        }
        assert_eq!(r.starts(), [100 * S, 3700 * S]);
        assert_eq!(r.files(), 2);
    }

    #[test]
    fn a_file_that_cannot_be_begun_leaves_nothing_behind() {
        let mut r = rig(Track::Mic, || 0);
        // Fails after the file is there, as on a full disk: here because FLAC has no such rate. It is tried again and
        // again.
        for _ in 0..3 {
            assert!(r.writer.begin(1_000_000, 100 * S).is_err());
        }
        // One folder, which the next try uses again. It is not removed: the other track may be starting in it.
        assert_eq!(r.files(), 1);
        let part = r.dir.path().join("parts/001");
        assert_eq!(std::fs::read_dir(&part).unwrap().count(), 0);
        std::fs::write(part.join("remote.flac"), b"sound").unwrap();
        assert!(r.writer.begin(1_000_000, 100 * S).is_err());
        assert!(part.join("remote.flac").exists());
        assert!(!part.join("mic.flac").exists());
    }

    #[test]
    fn an_error_is_told_and_the_length_so_far_is_kept() {
        let mut r = rig(Track::Mic, || 0);
        r.packet(100 * S, 48_000, 1, 1000);
        let (send, packets) = std::sync::mpsc::sync_channel(1);
        // The directory for the next file cannot be made.
        std::fs::remove_dir_all(r.dir.path()).unwrap();
        let next = Packet {
            at_ns: 101 * S,
            rate: 16_000,
            samples: vec![1; 10],
        };
        send.send(next).unwrap();
        r.writer.run(&packets);
        let s = lock(&r.shared);
        assert!(s.error.is_some());
        assert_eq!(s.done.len(), 1);
    }
}
