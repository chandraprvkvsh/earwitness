"""The microphone track follows the call app's microphone, and nothing else. Takes about 2 minutes.

Usage: thermal-run -- python3 tests/e2e/capture_mic.py EMPTY_DATA_DIR

Always on a sound server of its own, so the devices of the desktop are neither used nor changed.
"""

import os
import signal
import sys
import time

from rig import AUDIO, CLI, FREQ, MIC, Report, Rig, Sound, changes, events, mono, run, unit

HEADSET, WEBCAM = "ewt_headset", "ewt_webcam"
report = Report()
at = {}


def stop(*players):
    for p in players:
        p.kill()
        p.wait()


with Rig(sys.argv[1], private=True) as rig:
    headset_module = rig.add_mic(HEADSET)
    rig.add_mic(WEBCAM)
    time.sleep(0.5)
    # What each microphone hears: default "mic", headset "a", webcam "b". The other side of the call is "c".
    rig.tone(FREQ["mic"], "ewt_micfeed", "tone-mic")
    rig.tone(FREQ["a"], f"{HEADSET}_feed", "tone-a")
    rig.tone(FREQ["b"], f"{WEBCAM}_feed", "tone-b")
    rig.set_default("ewt_a")
    rig.room("ewt_a")
    dictation = rig.open_mic("ewt-dictation", WEBCAM)
    time.sleep(1.5)
    with rig.recording() as meeting:
        def mark(name, wait):
            at[name] = mono()
            time.sleep(wait)

        mark("begin", 3)
        beep = rig.tone(300, "ewt_a", "ewt-dictation")
        time.sleep(1)
        stop(beep)
        mark("beeped", 4)

        call_mic = rig.open_mic("ewt-call", HEADSET)
        rig.tone(FREQ["c"], "ewt_c", "ewt-call")
        mark("call", 8)
        # Another default device is not the call app's choice.
        run("pactl", "set-default-source", WEBCAM)
        mark("default_changed", 4)
        run("pactl", "set-default-source", MIC)
        time.sleep(1)

        run(CLI, "record", "mute")
        mark("mute", 2)
        new = rig.open_mic("ewt-call", WEBCAM)
        time.sleep(1)
        stop(call_mic)
        mark("moved_while_muted", 4)
        run(CLI, "record", "mute", "--off")
        mark("unmute", 4)

        # The app still plays, but records only what the computer plays.
        monitor = rig.open_mic("ewt-call", "ewt_c.monitor")
        time.sleep(0.5)
        stop(new)
        mark("mic_closed", 15)
        call_mic = rig.open_mic("ewt-call", HEADSET)
        mark("mic_reopened", 5)

        os.kill(int(unit(AUDIO, "MainPID")), signal.SIGKILL)
        mark("killed", 6)

        stop(call_mic, monitor)
        run("pactl", "unload-module", headset_module)
        mark("unplugged", 4)
        run("pactl", "set-default-source", WEBCAM)
        mark("new_default", 4)

m, m2, r = Sound(meeting, "mic"), Sound(meeting, "mic", 2), Sound(meeting, "remote")


def only(sound, name, begin, end, wanted):
    levels = sound.levels(begin, end)
    rest = max(v for k, v in levels.items() if k != wanted)
    report.check(name, levels[wanted] > -25 and levels[wanted] - rest > 60, str(levels))


def when(name, seconds, sound=m):
    """The changes after a moment, for the reader."""
    print(f"      {name}: {changes(sound.timeline(at[name] - 0.5, at[name] + seconds))} (command at 0.5 s)")


only(m, "dictation at the webcam: default microphone", at["begin"] + 1, at["begin"] + 3, "mic")
only(m, "dictation that beeped: default microphone", at["beeped"] - 1, at["beeped"] + 3.5, "mic")
when("call", 6)
only(m, "call app at the headset", at["call"] + 5, at["call"] + 7.5, "a")
only(r, "the other side of that call", at["call"] + 5, at["call"] + 7.5, "c")
only(m, "another default device changes nothing in a call", at["default_changed"] - 1, at["default_changed"] + 4, "a")
muted = m.cut(at["mute"] + 0.3, at["unmute"] - 0.1)
report.check("muted across the move is exact silence", len(muted) > 0 and max(map(abs, muted)) == 0,
             f"{len(muted) / 8000:.1f} s")
only(m, "call app at the webcam, after unmute", at["unmute"] + 0.5, at["unmute"] + 3.5, "b")
when("mic_closed", 14)
only(m, "call app closed its microphone: default again", at["mic_closed"] + 12, at["mic_closed"] + 14.5, "mic")
when("mic_reopened", 4)
only(m, "call app opened it again", at["mic_reopened"] + 1.5, at["mic_reopened"] + 4.5, "a")
only(m2, "found again after kill -9", m2.start + 2, at["killed"] + 5.5, "a")
only(m2, "headset gone: default", at["unplugged"] + 1, at["unplugged"] + 3.5, "mic")
only(m2, "the default is followed again", at["new_default"] + 1, at["new_default"] + 3.5, "b")

moves = [(e["device"], e["reason"]) for e in events(meeting, "device_changed") if e["track"] == "mic"]
expected = [
    (MIC, "default"), (HEADSET, "call_app"), (WEBCAM, "call_app"), (MIC, "default"), (HEADSET, "call_app"),
    # The new process after kill -9.
    (MIC, "default"), (HEADSET, "call_app"), (MIC, "default"), (WEBCAM, "default"),
]
report.check("each move once in the journal", moves == expected, str(moves))
report.check("moves need no new file", len(list(meeting.glob("parts/*/mic.flac"))) == 2)
report.done()
