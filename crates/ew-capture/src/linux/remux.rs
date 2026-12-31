//! Makes a normal MP4 for playback from a fragmented recording, without re-encoding, and checks it by decoding it: it
//! must hold every picture and the same length.

use super::{describe, parse};
use crate::{EventSink, Result, pipeline_error, recover};
use ew_types::paths;
use gstreamer as gst;
use gstreamer::prelude::*;
use std::path::Path;
use std::sync::{Arc, Mutex};

/// Give up when a remux makes no progress for this long.
const STUCK: gst::ClockTime = gst::ClockTime::from_seconds(60);

/// Allowed difference in length between the recording and the file made from it.
const LENGTH_SLACK: u64 = 100_000_000;

/// Make the playback files of a meeting and remove the recordings that they fully replace. Safe to repeat.
pub fn recover_video(meeting: &Path, sink: &dyn EventSink) -> Result<usize> {
    gst::init().map_err(pipeline_error)?;
    recover::recover(meeting, sink, run, verify)
}

/// Decode all of `target` and compare it with what `source` holds.
fn verify(source: &Path, target: &Path, pictures: u64) -> std::result::Result<(), String> {
    // Damaged pictures must fail or be left out, not be guessed.
    let decoder = if gst::ElementFactory::find("avdec_h264").is_some() {
        "avdec_h264 max-threads=2 output-corrupt=false max-errors=0"
    } else if gst::ElementFactory::find("openh264dec").is_some() {
        "openh264dec"
    } else {
        "decodebin"
    };
    let read = |path, decode| measure(path, decode).map_err(|e| e.to_string());
    let (_, expected) = read(source, "identity")?;
    let (found, length) = read(target, decoder)?;
    if found != pictures {
        return Err(format!("{found} of {pictures} pictures can be decoded"));
    }
    if length.abs_diff(expected) > LENGTH_SLACK {
        return Err(format!(
            "it is {} ms long instead of {} ms",
            length / 1_000_000,
            expected / 1_000_000
        ));
    }
    Ok(())
}

/// Play a file through `element` and return how many pictures come out and the time they cover.
fn measure(path: &Path, element: &str) -> Result<(u64, u64)> {
    let pipeline = parse(&format!(
        "filesrc name=in ! qtdemux ! h264parse ! {element} ! fakesink name=out sync=false"
    ))?;
    super::element(&pipeline, "in")?.set_property("location", path.to_string_lossy().as_ref());
    // Count, first start and last end.
    let seen = Arc::new(Mutex::new((0u64, u64::MAX, 0u64)));
    let pad = super::element(&pipeline, "out")?
        .static_pad("sink")
        .ok_or_else(|| pipeline_error("no sink pad"))?;
    let counter = seen.clone();
    pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        if let Some(buffer) = info.buffer() {
            let mut seen = counter.lock().unwrap_or_else(|e| e.into_inner());
            seen.0 += 1;
            if let Some(pts) = buffer.pts() {
                let end = pts + buffer.duration().unwrap_or(gst::ClockTime::ZERO);
                seen.1 = seen.1.min(pts.nseconds());
                seen.2 = seen.2.max(end.nseconds());
            }
        }
        gst::PadProbeReturn::Ok
    });
    wait(&pipeline, || {
        seen.lock().unwrap_or_else(|e| e.into_inner()).0
    })?;
    let (count, first, end) = *seen.lock().unwrap_or_else(|e| e.into_inner());
    Ok((count, end.saturating_sub(first)))
}

/// Run a pipeline to its end. Gives up when `progress` stops changing.
fn wait(pipeline: &gst::Pipeline, progress: impl Fn() -> u64) -> Result<()> {
    let bus = pipeline.bus().ok_or_else(|| pipeline_error("no bus"))?;
    let _ = pipeline.set_state(gst::State::Playing);
    let mut before = 0;
    let result = loop {
        let msg = bus.timed_pop_filtered(STUCK, &[gst::MessageType::Eos, gst::MessageType::Error]);
        match msg.as_ref().map(|m| m.view()) {
            Some(gst::MessageView::Eos(_)) => break Ok(()),
            Some(gst::MessageView::Error(e)) => break Err(pipeline_error(describe(e))),
            _ => {
                let now = progress();
                if now == before {
                    break Err(pipeline_error("no progress"));
                }
                before = now;
            }
        }
    };
    let _ = pipeline.set_state(gst::State::Null);
    result
}

fn run(input: &Path, output: &Path) -> Result<()> {
    paths::create_private_file(output)?;
    let pipeline = parse("filesrc name=in ! qtdemux ! h264parse ! mp4mux ! filesink name=out")?;
    super::element(&pipeline, "in")?.set_property("location", input.to_string_lossy().as_ref());
    super::element(&pipeline, "out")?.set_property("location", output.to_string_lossy().as_ref());
    wait(&pipeline, || crate::disk::file_size(output))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mp4;
    use crate::recover::{MAX_TORN, scan};
    use ew_types::Event;
    use rustix::fs::{FlockOperation, flock};
    use std::fs::{self, File};

    type Recover = fn(&Path, &dyn EventSink) -> Result<usize>;
    /// With GStreamer, and with our own code, which other systems use.
    const BOTH: [(&str, Recover); 2] = [
        ("gst", recover_video),
        ("own", |meeting, sink| {
            recover::recover(meeting, sink, mp4::remux, mp4::same)
        }),
    ];

    fn frames(path: &Path) -> usize {
        let pipeline = parse("filesrc name=in ! qtdemux ! h264parse ! fakesink name=out").unwrap();
        super::super::element(&pipeline, "in")
            .unwrap()
            .set_property("location", path.to_string_lossy().as_ref());
        let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let c = count.clone();
        let pad = super::super::element(&pipeline, "out")
            .unwrap()
            .static_pad("sink")
            .unwrap();
        pad.add_probe(gst::PadProbeType::BUFFER, move |_, _| {
            c.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            gst::PadProbeReturn::Ok
        });
        pipeline.set_state(gst::State::Playing).unwrap();
        let end = pipeline.bus().unwrap().timed_pop_filtered(
            gst::ClockTime::from_seconds(20),
            &[gst::MessageType::Eos, gst::MessageType::Error],
        );
        pipeline.set_state(gst::State::Null).unwrap();
        assert!(matches!(end.unwrap().view(), gst::MessageView::Eos(_)));
        count.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Ten seconds of fragmented recording, as the recorder writes it.
    fn recording(dir: &Path) -> Vec<u8> {
        gst::init().unwrap();
        let whole = dir.join("whole.mp4");
        let make = parse(&format!(
            "videotestsrc num-buffers=100 pattern=ball ! video/x-raw,format=NV12,width=160,height=120,framerate=10/1 \
             ! x264enc speed-preset=superfast threads=1 key-int-max=20 bframes=0 ! h264parse \
             ! mp4mux fragment-duration=2000 ! filesink location={}",
            whole.display()
        ))
        .unwrap();
        make.set_state(gst::State::Playing).unwrap();
        make.bus()
            .unwrap()
            .timed_pop_filtered(gst::ClockTime::from_seconds(20), &[gst::MessageType::Eos])
            .unwrap();
        make.set_state(gst::State::Null).unwrap();
        let total = scan(&whole).unwrap();
        assert!(total.fragments >= 5, "{total:?}");
        assert_eq!(total.pictures, 100);
        fs::read(&whole).unwrap()
    }

    fn meeting_with(dir: &Path, name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let meeting = dir.join(name);
        fs::create_dir_all(meeting.join("parts/001")).unwrap();
        fs::write(meeting.join("parts/001/screen.mp4"), bytes).unwrap();
        meeting
    }

    fn recover(meeting: &Path) -> (usize, Vec<Event>) {
        recover_with(recover_video, meeting)
    }

    fn recover_with(how: Recover, meeting: &Path) -> (usize, Vec<Event>) {
        let events = Mutex::new(Vec::new());
        let made = how(meeting, &|e| events.lock().unwrap().push(e)).unwrap();
        (made, events.into_inner().unwrap())
    }

    /// Cut a recording at many places, as a crash would, and check that every complete fragment survives.
    #[test]
    fn recovers_recordings_cut_anywhere() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = recording(dir.path());

        for (way, how) in BOTH {
            for step in 1..=20 {
                let kept = &bytes[..bytes.len() * step / 20 - usize::from(step < 20)];
                let meeting = meeting_with(dir.path(), &format!("{way}{step}"), kept);
                let original = meeting.join("parts/001/screen.mp4");
                let fragments = scan(&original).unwrap().fragments;
                let (made, events) = recover_with(how, &meeting);
                assert_eq!(made, usize::from(fragments > 0), "{events:?}");
                if fragments == 0 {
                    assert_eq!(fs::read(&original).unwrap(), kept, "nothing to replace it");
                    continue;
                }
                let out = meeting.join("derived/screen-001.mp4");
                let expected = if step == 20 {
                    100
                } else {
                    (fragments * 20).min(100)
                };
                assert_eq!(frames(&out), expected, "cut {step}");
                assert!(!original.exists(), "cut {step}: {events:?}");
                assert_eq!(recover(&meeting).0, 0);
                assert_eq!(fs::read_dir(meeting.join("derived")).unwrap().count(), 1);
            }
        }
    }

    #[test]
    fn keeps_the_recording_when_the_playback_file_does_not_match() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = recording(dir.path());
        // Damage with more data behind it: a box of length zero, then pictures that would be lost.
        let mut zeroed = bytes.clone();
        zeroed.extend([0; 64]);
        zeroed.extend_from_slice(&bytes);
        // Rubbish in place of the pictures of the second fragment.
        let mut rubbish = bytes.clone();
        let data: Vec<usize> = (0..bytes.len() - 4)
            .filter(|i| &bytes[*i..*i + 4] == b"mdat")
            .collect();
        let start = data[1] + 4;
        let size = u32::from_be_bytes(bytes[data[1] - 4..data[1]].try_into().unwrap()) as usize;
        rubbish[start..start + size - 8].fill(0x5a);
        for (name, content) in [("zeroed", zeroed), ("rubbish", rubbish)] {
            for (way, how) in BOTH {
                let meeting = meeting_with(dir.path(), &format!("{way}-{name}"), &content);
                let (made, events) = recover_with(how, &meeting);
                // A file that did not pass is neither announced nor left behind.
                assert_eq!(made, 0, "{name}: {events:?}");
                assert!(
                    !events
                        .iter()
                        .any(|e| matches!(e, Event::PlaybackFileReady { .. })),
                    "{name}: {events:?}"
                );
                assert_eq!(
                    fs::read_dir(meeting.join("derived")).unwrap().count(),
                    0,
                    "{name}"
                );
                assert_eq!(
                    fs::read(meeting.join("parts/001/screen.mp4")).unwrap(),
                    content,
                    "{name}: {events:?}"
                );
                assert!(
                    events
                        .iter()
                        .any(|e| matches!(e, Event::TrackFailed { .. })),
                    "{name}: {events:?}"
                );
            }
        }
    }

    #[test]
    fn a_long_unreadable_rest_is_not_taken_for_a_torn_write() {
        let dir = tempfile::tempdir().unwrap();
        let mut bytes = recording(dir.path());
        // A box that claims more than the file holds.
        bytes.extend(u32::MAX.to_be_bytes());
        bytes.extend(b"mdat");
        bytes.resize(bytes.len() + MAX_TORN as usize, 1);
        for (way, how) in BOTH {
            let meeting = meeting_with(dir.path(), way, &bytes);
            recover_with(how, &meeting);
            assert!(meeting.join("parts/001/screen.mp4").exists());
        }
    }

    /// Where each box of a type starts.
    fn boxes(bytes: &[u8], kind: &[u8]) -> Vec<usize> {
        (0..bytes.len() - 4)
            .filter(|i| &bytes[*i..*i + 4] == kind)
            .map(|i| i - 4)
            .collect()
    }

    /// Damage that looks, to a simple reader, like a shorter recording. The pictures behind it must be kept.
    #[test]
    fn keeps_the_recording_when_its_structure_is_damaged() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = recording(dir.path());
        let (moof, mdat) = (boxes(&bytes, b"moof"), boxes(&bytes, b"mdat"));
        let mut long_length = bytes.clone();
        long_length[mdat[1]..mdat[1] + 4].copy_from_slice(&(1u32 << 24).to_be_bytes());
        let mut bad_type = bytes.clone();
        bad_type[moof[1] + 4..moof[1] + 8].copy_from_slice(b"mooX");
        let mut free_type = bytes.clone();
        free_type[moof[4] + 4..moof[4] + 8].copy_from_slice(b"free");
        // The second fragment is gone, so the numbers jump from 1 to 3.
        let gap = [&bytes[..moof[1]], &bytes[moof[2]..]].concat();
        for (name, content) in [
            ("long-length", long_length),
            ("bad-type", bad_type),
            ("free-type", free_type),
            ("gap", gap),
        ] {
            for (way, how) in BOTH {
                let meeting = meeting_with(dir.path(), &format!("{way}-{name}"), &content);
                let (_, events) = recover_with(how, &meeting);
                assert!(
                    meeting.join("parts/001/screen.mp4").exists(),
                    "{name}: {events:?}"
                );
            }
        }
    }

    /// What our own writer makes of real pictures can be decoded, in fragments and as a normal file.
    #[test]
    fn our_own_files_can_be_played() {
        let dir = tempfile::tempdir().unwrap();
        recording(dir.path());
        let (format, pictures) = mp4::take_apart(&dir.path().join("whole.mp4"));
        let source = dir.path().join("screen.mp4");
        let mut writer = crate::screen::ScreenWriter::new(File::create(&source).unwrap());
        let step = 100_000_000;
        let count = pictures.len() as u64;
        for (i, p) in (0..).zip(pictures) {
            writer.picture(i * step, p.key, p.data, &format).unwrap();
        }
        writer.finish(count * step).unwrap();
        assert_eq!(scan(&source).unwrap().pictures, 100);
        assert_eq!(verify(&source, &source, 100), Ok(()));
        let target = dir.path().join("normal.mp4");
        mp4::remux(&source, &target).unwrap();
        assert_eq!(verify(&source, &target, 100), Ok(()));
        let (_, length) = measure(&target, "identity").unwrap();
        assert_eq!(length / 1_000_000, 10_000);
    }

    #[test]
    fn verification_compares_pictures_and_length() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = recording(dir.path());
        let whole = dir.path().join("whole.mp4");
        let short = meeting_with(dir.path(), "short", &bytes[..bytes.len() / 2]);
        recover(&short);
        let short = short.join("derived/screen-001.mp4");
        let count = frames(&short) as u64;
        assert!(verify(&whole, &whole, 100).is_ok());
        assert!(verify(&whole, &whole, 101).is_err());
        assert!(verify(&whole, &short, 100).is_err(), "fewer pictures");
        assert!(verify(&whole, &short, count).is_err(), "shorter");
        assert!(verify(&whole, &dir.path().join("missing"), 100).is_err());
    }

    #[test]
    fn leaves_a_recording_alone_while_it_is_held_or_linked_elsewhere() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = recording(dir.path());
        let meeting = meeting_with(dir.path(), "held", &bytes);
        let held = File::open(meeting.join("parts/001/screen.mp4")).unwrap();
        flock(&held, FlockOperation::LockExclusive).unwrap();
        assert_eq!(recover(&meeting).0, 0);
        assert!(meeting.join("parts/001/screen.mp4").exists());
        assert!(!meeting.join("derived/screen-001.mp4").exists());
        drop(held);

        let linked = dir.path().join("linked");
        fs::create_dir_all(&linked).unwrap();
        std::os::unix::fs::symlink(meeting.join("parts"), linked.join("parts")).unwrap();
        assert!(recover_video(&linked, &|_| ()).is_err());
        assert!(meeting.join("parts/001/screen.mp4").exists());
        assert_eq!(recover(&meeting).0, 1);
    }
}
