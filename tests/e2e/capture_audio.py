"""Tracks, device changes, call app on another output, mute, silence warning, kill -9. Takes about 2 minutes.

Usage: thermal-run -- python3 tests/e2e/capture_audio.py EMPTY_DATA_DIR
"""

import json
import os
import signal
import sys
import time

from rig import AUDIO, CLI, FREQ, VIDEO, Report, Rig, Sound, changes, events, mono, run, unit

report = Report()
at = {}

with Rig(sys.argv[1]) as rig:
    rig.fixed_tone(FREQ["a"], "ewt_a", "tone-a")
    rig.fixed_tone(FREQ["b"], "ewt_b", "tone-b")
    mic = rig.tone(FREQ["mic"], "ewt_micfeed", "tone-mic")
    time.sleep(1.5)
    rig.set_default("ewt_a")
    time.sleep(0.5)
    with rig.recording("--video", "--video-source", "test-ball", "--silence-secs", "5") as meeting:
        def mark(name, wait):
            at[name] = mono()
            time.sleep(wait)

        cpu = [int(unit(u, "CPUUsageNSec")) for u in (AUDIO, VIDEO)]
        mark("begin", 8)
        cpu_time = mono() - at["begin"]
        cpu = [(int(unit(u, "CPUUsageNSec")) - c) / 1e9 / cpu_time for u, c in zip((AUDIO, VIDEO), cpu)]

        rig.set_default("ewt_b")
        mark("to_b", 5)
        rig.check_players({"tone-a": "ewt_a", "tone-b": "ewt_b", "tone-mic": "ewt_micfeed"})
        rig.set_default("ewt_a")
        mark("to_a", 5)

        call = [rig.open_mic("ewt-call"), rig.tone(FREQ["c"], "ewt_c", "ewt-call")]
        mark("call", 6)
        for p in call:
            p.kill()
        mark("hangup", 15)

        print(run(CLI, "record", "mute"))
        mark("mute", 8)
        print(run(CLI, "record", "status"))
        print(run(CLI, "record", "mute", "--off"))
        mark("unmute", 4)

        mic.send_signal(signal.SIGSTOP)
        mark("mic_dead", 8)
        silent = json.loads(run(CLI, "record", "status", "--json"))["status"]["warnings"]
        mic.send_signal(signal.SIGCONT)
        mark("mic_back", 3)

        # Muted during the crash: the restarted recorder must stay muted.
        run(CLI, "record", "mute")
        time.sleep(1)
        video_pid = unit(VIDEO, "MainPID")
        os.kill(int(unit(AUDIO, "MainPID")), signal.SIGKILL)
        mark("kill_audio", 5)
        report.check("video goes on when audio is killed", unit(VIDEO, "MainPID") == video_pid)
        run(CLI, "record", "mute", "--off")
        mark("unmute2", 4)

        audio_pid = unit(AUDIO, "MainPID")
        os.kill(int(unit(VIDEO, "MainPID")), signal.SIGKILL)
        mark("kill_video", 8)
        report.check("audio goes on when video is killed", unit(AUDIO, "MainPID") == audio_pid)
        print(run(CLI, "record", "status"))

m, r = Sound(meeting, "mic"), Sound(meeting, "remote")
m2, r2 = Sound(meeting, "mic", 2), Sound(meeting, "remote", 2)


def only(sound, name, begin, end, wanted):
    """The wanted tone is there and every other tone is at least 60 dB weaker."""
    levels = sound.levels(begin, end)
    rest = max(v for k, v in levels.items() if k != wanted)
    report.check(name, levels[wanted] > -25 and levels[wanted] - rest > 60, str(levels))


t = at["begin"]
only(m, "mic track has only the mic tone", t + 1, t + 7, "mic")
only(r, "remote track has only the default output", t + 1, t + 7, "a")
only(r, "after the switch to B", at["to_b"] + 1, at["to_b"] + 4.5, "b")
only(r, "after the switch back to A", at["to_a"] + 1, at["to_a"] + 4.5, "a")
only(m, "mic not disturbed by the switches", at["to_b"] - 1, at["to_a"] + 4, "mic")
only(r, "call app on the non-default output C", at["call"] + 2, at["call"] + 5.5, "c")
only(r, "back to the default after the call", at["hangup"] + 12, at["hangup"] + 14.5, "a")
for name in ("to_b", "to_a", "call"):
    shown = changes(r.timeline(at[name] - 0.5, at[name] + 2))
    # One step may contain the moment of the change itself.
    both = [shown[i + 1][0] - shown[i][0] for i in range(len(shown) - 1) if len(shown[i][1]) > 1]
    both += [9] * (len(shown[-1][1]) > 1)
    report.check(f"remote around {name}: no overlap", max(both, default=0) <= 0.051, f"(command at 0.5 s) {shown}")

peak = max(map(abs, m.cut(at["mute"] + 0.3, at["mute"] + 7)), default=-1)
report.check("muted mic is exact silence", peak == 0, f"peak sample {peak}")
only(m, "mic is back after unmute", at["unmute"] + 1, at["unmute"] + 3.5, "mic")
only(r, "remote goes on while the mic is muted", at["mute"] + 1, at["mute"] + 7, "a")
mutes = [e["muted"] for e in events(meeting, "mic_muted")]
report.check("mute is in the journal", mutes == [True, False, True, False], str(mutes))
report.check("silent mic warning", any(w.startswith("mic: silent") for w in silent), str(silent))
silences = [e["event"] for e in events(meeting) if e["event"].startswith("silence") and e["track"] == "mic"]
report.check("mic silence in the journal, not while muted", silences == ["silence_started", "silence_ended"], str(silences))

for track, sound, again in (("mic", m, m2), ("remote", r, r2)):
    lost = at["kill_audio"] - sound.end
    report.check(f"{track}: kill -9 loses at most 5 s", lost <= 5,
                 f"lost {lost:.2f} s, gap until the new part {again.start - at['kill_audio']:.2f} s")
peak = max(map(abs, m2.cut(m2.start, at["unmute2"] - 0.3)), default=-1)
report.check("still muted after the crash", peak == 0, f"peak sample {peak}")
only(m2, "mic in part 2 after unmute", at["unmute2"] + 1, at["unmute2"] + 3.5, "mic")
only(r2, "remote in part 2", at["kill_audio"] + 2, at["kill_audio"] + 8, "a")

from video import Video  # noqa: E402  (needs GStreamer's Python bindings)

v = Video(meeting, 1)
lost = at["kill_video"] - v.end
report.check("video: kill -9 loses at most 10 s", lost <= 10, f"lost {lost:.2f} s, first frame {v.first:.3f} s")
v2 = Video(meeting, 2)
report.check("video goes on in part 2", len(v2.times) > 40, f"{len(v2.times)} frames, first {v2.first:.3f} s, "
             f"gap {v2.start - at['kill_video']:.2f} s")
playback = sorted(p.name for p in (meeting / "derived").iterdir())
report.check("playback files", playback == ["screen-001.mp4", "screen-002.mp4"], str(playback))
report.check("at most 1 CPU core", sum(cpu) <= 1, f"audio {cpu[0]:.3f}, video {cpu[1]:.3f} (with test picture)")
modes = {oct(p.stat().st_mode & 0o777) for p in meeting.rglob("*") if p.is_file()}
report.check("files are private", modes == {"0o600"}, str(modes))
report.done()
