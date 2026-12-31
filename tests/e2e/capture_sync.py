"""Offset between sound and picture, and unbroken sound. Records about 40 s.

Halfway the sound recorder is frozen for 2 s, as an overloaded computer might do. What follows must still be in place.

A picture turns white, and a tone starts, at every even second of the monotonic clock. Both edges are then looked
up in the recorded files. Not covered: the delay of the real desktop portal and compositor.

Usage: thermal-run -- python3 tests/e2e/capture_sync.py EMPTY_DATA_DIR [test-flash|pipewire]
"""

import array
import math
import os
import signal
import sys
import time

from rig import FREQ, RATE, Report, Rig, Sound, decode_audio, mono, run, unit, AUDIO, CLI
from video import Gst, Video

SECONDS = 40
report = Report()
source = sys.argv[2] if len(sys.argv) > 2 else "test-flash"
white = lambda t: t % 2 < 0.5  # noqa: E731


def beeper(sink):
    """Play a tone that is on exactly while the test picture is white."""
    rate, step = 48000, 4800
    pipeline = Gst.parse_launch(
        f"appsrc name=in format=time block=true max-bytes=9600 caps=audio/x-raw,format=S16LE,rate={rate},"
        f"channels=1,layout=interleaved ! pulsesink device={sink} provide-clock=false "
        "stream-properties=p,application.name=beeper,state.restore-props=false,state.restore-target=false"
    )
    pipeline.use_clock(Gst.SystemClock.obtain())
    base = math.ceil(mono()) + 1
    pipeline.set_start_time(Gst.CLOCK_TIME_NONE)
    pipeline.set_base_time(base * Gst.SECOND)
    pipeline.set_state(Gst.State.PLAYING)
    feed = pipeline.get_by_name("in")

    def push():
        n = 0
        while True:
            data = array.array("h", (
                int(9000 * math.sin(2 * math.pi * FREQ["mic"] * i / rate)) if white(base + i / rate) else 0
                for i in range(n, n + step)))
            buf = Gst.Buffer.new_wrapped(data.tobytes())
            buf.pts, buf.duration = n * Gst.SECOND // rate, step * Gst.SECOND // rate
            if feed.emit("push-buffer", buf) != Gst.FlowReturn.OK:
                return
            n += step

    import threading

    threading.Thread(target=push, daemon=True).start()
    return pipeline


def camera():
    """A PipeWire video node with the same picture as the built-in test source."""
    pipeline = Gst.parse_launch(
        "videotestsrc name=test is-live=true pattern=solid-color foreground-color=0xff000000 "
        "! video/x-raw,format=BGRx,width=1920,height=1080,framerate=30/1 "
        "! pipewiresink mode=provide stream-properties=p,node.name=ewt_cam,media.class=Video/Source"
    )
    test = pipeline.get_by_name("test")

    def color(pad, info):
        b = info.get_buffer()
        on = white((test.get_base_time() + b.pts + b.duration) / 1e9)
        test.set_property("foreground-color", 0xFFFFFFFF if on else 0xFF000000)
        return Gst.PadProbeReturn.OK

    test.get_static_pad("src").add_probe(Gst.PadProbeType.BUFFER, color)
    pipeline.use_clock(Gst.SystemClock.obtain())
    pipeline.set_state(Gst.State.PLAYING)
    return pipeline


def edge_errors(times):
    """Distance of each edge from the nearest even second, in ms."""
    return [((t + 1) % 2 - 1) * 1000 for t in times]


def show(errors):
    return f"{len(errors)} edges, mean {sum(errors) / len(errors):+.1f} ms, {min(errors):+.0f} to {max(errors):+.0f} ms"


pipelines = []
with Rig(sys.argv[1]) as rig:
    try:
        rig.fixed_tone(FREQ["a"], "ewt_a", "tone-a")
        rig.set_default("ewt_a")
        pipelines.append(beeper("ewt_micfeed"))
        if source == "pipewire":
            pipelines.append(camera())
        time.sleep(3)
        name = "pipewire:ewt_cam" if source == "pipewire" else source
        with rig.recording("--video", "--video-source", name) as meeting:
            begin = mono()
            time.sleep(SECONDS / 2)
            pid = int(unit(AUDIO, "MainPID"))
            frozen = mono()
            os.kill(pid, signal.SIGSTOP)
            time.sleep(2)
            os.kill(pid, signal.SIGCONT)
            time.sleep(SECONDS / 2)
            status = run(CLI, "record", "status", "--json")
            end = mono()
    finally:
        for p in pipelines:
            p.set_state(Gst.State.NULL)

import json  # noqa: E402

tracks = json.loads(status)["status"]["tracks"]
print("samples added/dropped:", {t["track"]: (t["samples_added"], t["samples_dropped"]) for t in tracks})

v = Video(meeting)
rises = [v.start + t for i, t in enumerate(v.times) if t > 2 and v.light[i] > 128 >= v.light[i - 1]]
video = edge_errors(rises)
gaps = [round(b - a, 3) for a, b in zip(v.times, v.times[1:]) if abs(b - a - 0.1) > 0.001]
print(f"video: first frame {v.first:.3f} s, {len(v.times)} frames, irregular steps {gaps[:5]}")

m = Sound(meeting, "mic")
loud, on, quiet = [], False, 0
for i, x in enumerate(m.samples):
    if abs(x) > 1000:
        if not on and i > RATE * 2:
            loud.append(m.start + i / RATE)
        on, quiet = True, 0
    else:
        quiet += 1
        on = on and quiet < RATE // 20
audio = edge_errors(loud)
print("audio edges:", show(audio))
print("video edges:", show(video))
# Ten frames per second: a change shows in the next frame, up to 100 ms later. Where the frames fall is chance and
# known from the start time, so it is reported on its own.
wait = -v.start % 0.1 * 1000
offset = sum(video) / len(video) - wait - sum(audio[: len(audio) // 2]) / (len(audio) // 2)
report.check("picture against sound at most 100 ms", abs(offset) <= 100 and len(video) > 15 and len(audio) > 15,
             f"{offset:+.1f} ms, plus {wait:.1f} ms wait for the next frame (0 to 100, differs per recording)")
before = [e for e, x in zip(audio, loud) if x < frozen - 0.1]
after = [e for e, x in zip(audio, loud) if x > frozen + 3.9]
print("audio before the freeze:", show(before))
print("audio after the freeze: ", show(after))
shift = sum(after) / len(after) - sum(before) / len(before)
report.check("sound back in place after a freeze", abs(shift) <= 100, f"{shift:+.1f} ms")

# A pure tone obeys x[n] = 2 cos(w) x[n-1] - x[n-2]. Any missing or repeated sample breaks this.
s = decode_audio(meeting / "parts/001/remote.flac", 48000)
start = v.start and Sound(meeting, "remote").start
k = 2 * math.cos(2 * math.pi * FREQ["a"] / 48000)
first = int((begin + 1 - start) * 48000)
last = min(len(s), int((frozen - 0.2 - start) * 48000))
bad = [i for i in range(first + 2, last) if abs(s[i] - k * s[i - 1] + s[i - 2]) > 200]
places = []
for i in bad:
    if not places or i - places[-1] > 480:
        places.append(i)
report.check("steady tone without breaks (before the freeze)", not places,
             f"{len(places)} breaks in {(last - first) / 48000:.0f} s: {[round((i - first) / 48000, 2) for i in places[:10]]}")
report.done()
