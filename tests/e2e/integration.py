"""The whole way with the real programs: systemd units, recording, a crash, text and notes in the background, search,
deletion. Takes about 10 minutes.

  EARWITNESS_BIN=~/.local/lib/earwitness python3 tests/e2e/integration.py CLIPS --models DIR [--only speech|notes] [--private-sound] [--no-sound]

CLIPS as for speech.py. For a short time virtual devices are the default ones, so nothing real is recorded or heard.
The test ends, and deletes what it recorded, if another app uses sound meanwhile. Data is in a temporary directory
next to CLIPS. With --private-sound the desktop's devices are left alone; use it while you work. With --no-sound nothing is played or recorded: the talk is put into the files of a recording that was
cut off, and `record stop` finishes it, as after a crash of the recorder. Notes are made of a made-up talk only (espeak-ng), by the server that LOCAL_LLM_BASE_URL,
LOCAL_LLM_MODEL and LOCAL_LLM_API_KEY name; without them that part is skipped.
"""

import argparse
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import uuid
import wave
from collections import Counter
from pathlib import Path

from rig import AUDIO, CLI, MIC, VIDEO, Report, Rig, Sound, active, events, run, temperature, unit
from speech import load, plain, talk

from meetings import to_flac  # on the path since `speech`

JOBS, RETRY = "earwitness-jobs.service", "earwitness-retry"
LLM = ("LOCAL_LLM_BASE_URL", "LOCAL_LLM_MODEL", "LOCAL_LLM_API_KEY")
RUNTIME = Path(os.environ["XDG_RUNTIME_DIR"]) / "earwitness"
# Made up for this test.
TALK = [
    ("mic", "Good morning. Today we plan the launch of the garden app."),
    ("remote", "The design is finished. I will send the screenshots on Wednesday."),
    ("mic", "Good. I will write the email to the support team today."),
    ("remote", "The payment test failed twice last night. That is a risk for the launch."),
    ("mic", "Then we launch on the fourteenth of January, not on the twelfth."),
    ("remote", "Agreed. We launch on the fourteenth of January."),
]
report = Report()
PRIVATE = False


def until(what, condition, seconds):
    begun = time.time()
    while time.time() - begun < seconds:
        if condition():
            return time.time() - begun
        time.sleep(0.2)
    raise RuntimeError(f"waited too long for: {what}")


def background(seconds=900):
    """Wait for the job unit. Returns how long it took and the highest temperature."""
    begun, hottest = time.time(), 0
    while active(JOBS):
        hottest = max(hottest, temperature())
        if time.time() - begun > seconds:
            raise RuntimeError("the background work does not end")
        time.sleep(2)
    print(f"      background work ended after {time.time() - begun:.0f} s, at most {hottest} C")


def show(meeting):
    return run(CLI, "show", meeting)


def transcript(meeting):
    return [json.loads(x) for x in run(CLI, "show", meeting, "--transcript", "--json").splitlines()]


def said(meeting, track):
    """Without what the microphone heard from the loudspeakers, as `show --transcript` prints it."""
    return " ".join(s["text"] for s in transcript(meeting) if s["track"] == track and "bleed" not in s["flags"])


def key(text):
    r = subprocess.run([CLI, "key"], input=text.replace("\n", " ") + "\n", capture_output=True, text=True, check=True)
    return r.stdout.split()


def found(reference, got):
    """Share of the words that are there, in percent, whatever the script and the order."""
    want, have = Counter(key(" ".join(plain(reference)))), Counter(key(" ".join(plain(got))))
    return 100 * (want & have).total() / want.total()


def files(folder, pattern):
    return sorted(str(p.relative_to(folder)) for p in folder.rglob(pattern))


def crash(source_unit):
    pid = unit(source_unit, "MainPID")
    os.kill(int(pid), signal.SIGKILL)
    return until("the restart", lambda: unit(source_unit, "MainPID") not in ("0", pid)
                 and unit(source_unit, "ActiveState") == "active", 20)


def speech(work, clips, clip_dir):
    mic, remote, refs, _ = talk(clips, work)
    marks = {}
    with Rig(work / "data", PRIVATE) as rig:
        rig.set_default("ewt_a")
        rig.room("ewt_a")
        rig.wait(1)
        with rig.recording("--video", "--video-source", "test-ball") as first:
            both = [rig.play(mic, "ewt_micfeed"), rig.play(remote, "ewt_a")]
            for p in both:
                rig.wait(player=p)
            print(run(CLI, "record", "mute"))
            marks["mute"] = time.clock_gettime(time.CLOCK_MONOTONIC)
            rig.wait(player=rig.play(clip_dir / "fleurs-en-03.wav", "ewt_micfeed"))
            marks["unmute"] = time.clock_gettime(time.CLOCK_MONOTONIC)
            print(run(CLI, "record", "mute", "--off"))
            rig.wait(player=rig.play(clip_dir / "fleurs-en-04.wav", "ewt_micfeed"))
            rig.wait(1)
            for name in (AUDIO, VIDEO):
                report.check(f"{name} is back after kill -9", True, f"{crash(name):.1f} s")
            rig.wait(2)
            now = json.loads(run(CLI, "record", "status", "--json"))
            report.check("status after the crash", now["recording"] and len(now["status"]["tracks"]) == 3, str(now["status"]))
            rig.wait(player=rig.play(clip_dir / "fleurs-en-00.wav", "ewt_a"))
            rig.wait(1)
        report.check("recorders are gone after stop", not active(AUDIO) and not active(VIDEO))
        report.check("text is made by itself", active(JOBS))
        rig.wait(4)
        # The next meeting begins at once. The background work must make room and go on afterwards.
        with rig.recording("--title", "Second talk", "--video", "--video-source", "test-flash") as second:
            until("the background work to make room", lambda: not active(JOBS), 15)
            report.check("background work makes room for a recording", True)
            rig.wait(player=rig.play(clip_dir / "fleurs-en-02.wav", "ewt_a"))
            rig.wait(1)
    a, b = first.name, second.name
    background()
    listed = run(CLI, "list")
    print(listed)
    report.check("both are ready", listed.count(" ready ") == 2)

    devices = {(e["track"], e["device"]) for m in (first, second) for e in events(m, "device_changed")}
    report.check("only virtual devices were recorded", devices == {("mic", MIC), ("remote", "ewt_a")}, str(devices))
    muted = Sound(first, "mic").cut(marks["mute"] + 0.1, marks["unmute"] - 0.1)
    report.check("muted is exact silence", len(muted) > 0 and max(map(abs, muted)) == 0, f"{len(muted) / 8000:.1f} s")
    text = {t: said(a, t) for t in ("mic", "remote")}
    for t, words in text.items():
        print(f"      {t}: {words}")
    report.check("what was said while muted is not there", "cabbage" not in " ".join(text.values()).lower())
    late, after = clips["fleurs-en-00.wav"][1], clips["fleurs-en-04.wav"][1]
    far, near = " ".join([refs["a"], refs["b"], late]), " ".join([refs["me"], after])
    for track, own, other in (("remote", far, near), ("mic", near, far)):
        share, wrong = found(own, text[track]), found(other, text[track])
        report.check(f"{track}: its own words", share >= 80 and wrong < 45, f"{share:.0f} %, of the other side {wrong:.0f} %")
    report.check("words after the crash are there", "communication" in text["remote"].lower())
    report.check("words after unmute are there", "dinosaur" in text["mic"].lower())
    report.check("playback files", files(first, "derived/*.mp4") == ["derived/screen-001.mp4", "derived/screen-002.mp4"],
                 str(files(first, "*")))
    bleed = [s for s in transcript(a) if "bleed" in s["flags"]]
    report.check("the loudspeakers in the microphone are marked", bleed and all(s["track"] == "mic" for s in bleed),
                 f"{len(bleed)} pieces")
    for word, meeting in (("communication", a), ("dinosaurs", a), ("kahani", a), ("romantic", b), ("second", b)):
        report.check(f"search finds {word}", meeting in run(CLI, "search", word))

    def delete(meeting, scope):
        run(CLI, "delete", meeting, "--scope", scope, "--yes")

    before = transcript(a)
    delete(a, "video")
    report.check("delete video", not files(first, "*.mp4") and files(first, "*.flac") and transcript(a) == before,
                 str(files(first, "*")))
    delete(a, "audio")
    report.check("delete audio", not files(first, "*.flac") and transcript(a) == before and a in run(CLI, "search", "dinosaurs"),
                 str(files(first, "*")))
    before = transcript(b)
    delete(b, "audio-video")
    report.check("delete audio-video", not files(second, "*.flac") + files(second, "*.mp4") and transcript(b) == before,
                 str(files(second, "*")))
    for meeting, folder, word in ((a, first, "dinosaurs"), (b, second, "romantic")):
        delete(meeting, "everything")
        held = [p.name for p in (work / "data").glob("*") if p.is_file() and word.encode() in p.read_bytes().lower()]
        report.check("delete everything", not folder.exists() and meeting not in run(CLI, "list") and not held
                     and "Nothing found" in run(CLI, "search", word), f"files with its words: {held}")


def made_up_talk(work):
    """One sound file for each line, from a voice for each side."""
    out = []
    for i, (side, line) in enumerate(TALK):
        path = work / f"line-{i}.wav"
        run("espeak-ng", "-v", "en-us" if side == "mic" else "en-gb+f3", "-s", "145", "-w", path, line)
        out.append((side, path))
    return out


def record_talk(work, lines):
    with Rig(work / "data", PRIVATE) as rig:
        rig.set_default("ewt_a")
        rig.room("ewt_a")
        rig.wait(1)
        with rig.recording() as meeting:
            for side, path in lines:
                rig.wait(player=rig.play(path, "ewt_micfeed" if side == "mic" else "ewt_a"))
                rig.wait(0.7)
    return meeting.name


def cut_off_talk(work, lines):
    """The same as if both recorders had died and nobody had noticed."""
    meeting = str(uuid.uuid4())
    folder = work / "data/meetings" / meeting
    part = folder / "parts/001"
    part.mkdir(parents=True, mode=0o700)
    sound = {"mic": [], "remote": []}
    for side, path in lines:
        length = int(48000 * (seconds_of(path) + 0.7))
        for track, pieces in sound.items():
            pieces.append(f"filesrc location={path} ! wavparse" if track == side else None)
            pieces.append(length)
    now, mono = time.time_ns() // 1_000_000, time.clock_gettime_ns(time.CLOCK_MONOTONIC)
    rows = [dict(source="cli", event="meeting_started", id=meeting, video=False)]
    for track, pieces in sound.items():
        raw = bytearray()
        for piece, length in zip(pieces[::2], pieces[1::2]):
            data = b""
            if piece:
                data = subprocess.run(
                    ["gst-launch-1.0", "-q", *piece.split(), "!", "audioconvert", "!", "audioresample", "!",
                     "audio/x-raw,rate=48000,channels=1,format=S16LE", "!", "fdsink", "fd=1"],
                    capture_output=True, check=True).stdout
            raw += data[: 2 * length].ljust(2 * length, b"\0")
        with wave.open(str(work / f"{track}.wav"), "wb") as w:
            w.setparams((1, 2, 48000, 0, "NONE", ""))
            w.writeframes(raw)
        to_flac(work / f"{track}.wav", part / f"{track}.flac")
        rows.append(dict(source="audio", event="track_started", track=track, part=1, file=f"parts/001/{track}.flac",
                         codec="flac", start_mono_ns=mono))
    (folder / "journal.jsonl").write_text("".join(json.dumps(dict(v=1, wall_ms=now, mono_ns=mono) | r) + "\n" for r in rows))
    RUNTIME.mkdir(mode=0o700, exist_ok=True)
    (RUNTIME / "current.json").write_text(json.dumps(dict(id=meeting, dir=str(folder), video=False, started_wall_ms=now)))
    print(run(CLI, "record", "status"))
    print(run(CLI, "record", "stop"))
    report.check("the pointer to the recording is gone", not (RUNTIME / "current.json").exists())
    return meeting


def seconds_of(path):
    with wave.open(str(path)) as w:
        return w.getnframes() / w.getframerate()


def env_file(path, values):
    path.touch(mode=0o600)
    path.write_text("".join(f"{k}={v}\n" for k, v in values.items()))
    return path


def notes(work, server, record):
    lines = made_up_talk(work)
    down = env_file(work / "down.env", {LLM[0]: "http://127.0.0.1:9/v1", LLM[1]: "none"})
    good = env_file(work / "server.env", server)

    run(CLI, "notes", "setup", "--env-file", down)
    first = record(work, lines)
    background()
    shown = show(first)
    report.check("server down: text is ready, notes wait", "state: ready" in shown and "notes: queued" in shown, shown)
    report.check("server down: a timer tries again", unit(f"{RETRY}.timer", "ActiveState") == "active")

    run(CLI, "notes", "setup", "--env-file", good)
    print(run(CLI, "notes", "check"))
    # What the timer does in a quarter of an hour.
    run("systemctl", "--user", "start", f"{RETRY}.service")
    until("the notes", lambda: unit(f"{RETRY}.service", "ActiveState") in ("inactive", "failed"), 400)
    shown = show(first)
    report.check("the timer's run makes the notes", "notes: done" in shown, shown)
    report.check("the timer is gone when nothing waits", unit(f"{RETRY}.timer", "ActiveState") != "active")

    second = record(work, lines)
    report.check("text and notes are made by themselves", active(JOBS))
    background()
    shown = show(second)
    print(shown)
    print(run(CLI, "show", second, "--transcript"))
    made = run(CLI, "notes", "show", second, "--evidence")
    print(made)
    report.check("text, notes and title", "state: ready" in shown and "notes: done" in shown and "(untitled)" not in shown)
    tasks = run(CLI, "actions")
    print(tasks)
    report.check("tasks are listed", "screenshot" in tasks.lower())
    answer = run(CLI, "ask", "--meeting", second, "When is the launch?")
    print(answer)
    report.check("a question is answered", "14" in answer or "fourteen" in answer.lower())
    kept = [p.name for p in (work / "data").rglob("*") if p.is_file() and "models" not in p.parts
            and server.get(LLM[2]) and server[LLM[2]].encode() in p.read_bytes()]
    report.check("the key is in no file of the data directory", not kept, str(kept))
    run(CLI, "delete", second, "--scope", "everything", "--yes")
    left = run(CLI, "list")
    report.check("notes and tasks go with the meeting", second not in left and second not in run(CLI, "actions"))


def main():
    a = argparse.ArgumentParser()
    a.add_argument("clips", type=Path)
    a.add_argument("--models", required=True, type=Path)
    a.add_argument("--only", choices=["speech", "notes"])
    a.add_argument("--no-sound", action="store_true", help="only the notes part, without sound devices")
    a.add_argument("--private-sound", action="store_true", help="a sound server of its own; the desktop's is left alone")
    args = a.parse_args()
    global PRIVATE
    PRIVATE = args.private_sound
    if args.no_sound:
        args.only = "notes"
    clip_dir = args.clips.resolve()
    # Only the file that `notes setup` names counts: the units do not see this environment.
    server = {name: os.environ.pop(name) for name in LLM if os.environ.get(name)}
    ours = (AUDIO, VIDEO, JOBS, f"{RETRY}.timer", f"{RETRY}.service")
    if busy := [u for u in ours if active(u)]:
        sys.exit(f"{busy} at work; not touching anything")
    if (RUNTIME / "current.json").exists():
        sys.exit("a recording was cut off and not finished; not touching anything")
    had_runtime = RUNTIME.exists()
    clips = {m["file"]: (load(clip_dir / m["file"]), m["ref"])
             for m in json.loads((clip_dir / "manifest.json").read_text())}
    work = Path(tempfile.mkdtemp(prefix="ew-integration-", dir=clip_dir.parent))
    # Never the real data directory.
    os.environ["EARWITNESS_DATA_DIR"] = str(work / "data")
    try:
        (work / "data").mkdir(mode=0o700)
        (work / "data/models").symlink_to(args.models.resolve())
        if args.only != "notes":
            speech(work, clips, clip_dir)
        if args.only != "speech":
            if len(server) >= 2:
                notes(work, server, cut_off_talk if args.no_sound else record_talk)
            else:
                print("SKIP  notes: no language model server in the environment")
    finally:
        run("systemctl", "--user", "stop", *ours, check=False)
        if left := [u for u in ours if active(u)]:
            print(f"DANGER: still running: {left}")
        shutil.rmtree(work)
        if not had_runtime:
            shutil.rmtree(RUNTIME, ignore_errors=True)
        else:
            for name in ("current.lock", "start.lock"):
                (RUNTIME / name).unlink(missing_ok=True)
        print(f"removed {work}")
    report.done()


if __name__ == "__main__":
    main()
