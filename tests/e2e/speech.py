"""End-to-end check of transcription with the real models, on meetings put together from openly licensed clips.

  python3 tests/e2e/speech.py CLIPS --models DIR --bin DIR [--only NAME]

CLIPS holds 16 kHz mono 16-bit WAV files and manifest.json (file, mode, ref). Everything happens in temporary data
directories. Nothing is recorded or played, and no language model server is asked. Needs GStreamer, thermal-run and a GPU.
"""

import argparse
import array
import json
import os
import random
import signal
import subprocess
import sys
import time
import wave
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "bench"))
from meetings import Home, errors, plain, temperature  # noqa: E402

RATE = 16_000


def load(path):
    with wave.open(str(path)) as w:
        assert (w.getframerate(), w.getnchannels(), w.getsampwidth()) == (RATE, 1, 2), path
        return array.array("h", w.readframes(w.getnframes()))


def save(path, samples):
    with wave.open(str(path), "wb") as w:
        w.setparams((1, 2, RATE, 0, "NONE", ""))
        w.writeframes(samples.tobytes())
    return path


def level(samples, rms=0.06):
    """Some of the clips are 40 dB quieter than others."""
    gain = rms * 32768 / max(1.0, (sum(x * x for x in samples) / len(samples)) ** 0.5)
    return array.array("h", (max(-32768, min(32767, int(gain * x))) for x in samples))


def quiet(seconds):
    return array.array("h", bytes(int(seconds * RATE) * 2))


def noise(seconds, level, seed=1):
    r = random.Random(seed)
    return array.array("h", (int(r.gauss(0, level * 32768)) for _ in range(int(seconds * RATE))))


def mix(length, *layers):
    """Layers are (start in samples, gain, samples)."""
    out = [0] * length
    for start, gain, samples in layers:
        for i, x in enumerate(samples[: length - start], start):
            out[i] += gain * x
    return array.array("h", (max(-32768, min(32767, int(x))) for x in out))


def halves(samples):
    """Cut at the quietest 50 ms of the middle third."""
    step = RATE // 20
    n = len(samples) // step
    best = min(range(n // 3, 2 * n // 3), key=lambda i: sum(map(abs, samples[i * step:(i + 1) * step])))
    cut = best * step + step // 2
    return samples[:cut], samples[cut:]


def check(ok, what):
    print(("ok      " if ok else "FAILED  ") + what, flush=True)
    check.failed += not ok


check.failed = 0


def rate(home, reference, got):
    a, b = (k.split() for k in home.keys([reference, got]))
    return 100 * errors(plain(reference), plain(got)) / len(plain(reference)), 100 * errors(a, b) / len(a)


def talk(clips, folder):
    """Two people on the remote track, taking turns; the user on the microphone, which also hears the remote side
    120 ms later and quieter. The texts are known."""
    # Clips that were recorded at a normal level. Some others are so faint that only their noise can be raised.
    a, b, me = clips["fleurs-hi-04.wav"], clips["fleurs-en-05.wav"], clips["hiacc-adult-00.wav"]
    (a1, a2), (b1, b2), (m1, m2) = (halves(level(x[0])) for x in (a, b, me))
    at, remote, mic = RATE, [], []
    for who, piece in [("r", a1), ("r", b1), ("m", m1), ("r", a2), ("r", b2), ("m", m2)]:
        (remote if who == "r" else mic).append((at, 1.0, piece))
        at += len(piece) + int(0.7 * RATE)
    far = mix(at, *remote)
    near = mix(at, *mic, (int(0.12 * RATE), 0.25, far), (0, 1.0, noise(at / RATE, 0.0008)))
    return (save(folder / "mic.wav", near), save(folder / "remote.wav", far),
            dict(a=a[1], b=b[1], me=me[1]), at / RATE)


def children(home):
    """Worker processes of this home. They hide most of themselves, but not their names and parents."""
    r = subprocess.run(["ps", "-eo", "pid,ppid,stat,comm"], capture_output=True, text=True).stdout
    rows = [x.split(None, 3) for x in r.splitlines()[1:]]
    return [(int(p), int(pp), s) for p, pp, s, c in rows if c in ("ew-worker", "ew-planner") and "Z" not in s]


def start(home, *args, env=None):
    return subprocess.Popen(home.command("transcribe", *args), env={**home.env, **(env or {})},
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)


def until(what, condition, seconds=60):
    end = time.time() + seconds
    while time.time() < end:
        if condition():
            return
        time.sleep(0.03)
    raise SystemExit(f"FAILED  waited too long for: {what}")


def texts(home, meeting):
    return [(s["start_ms"], s["track"], s["text"]) for s in home.transcript(meeting)]


def conversation(home, clips, folder):
    mic, remote, said, length = talk(clips, folder)
    meeting = home.add(mic=[mic], remote=[remote])
    home.run("list")
    begun = time.time()
    print(home.run("transcribe").strip())
    print(f"        {length:.0f} s of meeting on two tracks in {time.time() - begun:.1f} s, "
          f"RTF {(time.time() - begun) / length:.2f}")
    all_ = home.transcript(meeting)
    for s in all_:
        print(f"        {s['start_ms'] / 1000:6.1f} {s['speaker'] or '-':10} {','.join(s['flags']):8} {s['text'][:90]}")
    by = {}
    for s in all_:
        by.setdefault(s["speaker"], []).append(s["text"])
    check(set(by) - {None} == {"You", "Speaker 1", "Speaker 2"}, f"speakers: {sorted(map(str, by))}")
    for name, who in [("a", "Speaker 1"), ("b", "Speaker 2"), ("me", "You")]:
        wer, neutral = rate(home, said[name], " ".join(by.get(who, [])))
        check(neutral <= 25, f"{who}: WER {wer:.1f} %, without script and spelling {neutral:.1f} %")
    bleed = [s for s in all_ if "bleed" in s["flags"]]
    check(bool(bleed) and all(s["track"] == "mic" for s in bleed), f"{len(bleed)} microphone segments flagged as bleed")
    shown = home.run("show", meeting, "--transcript")
    check("left out" in shown and "Loudspeaker" not in shown, "bleed is left out of the shown transcript")
    check(max(s["end_ms"] - s["start_ms"] for s in all_) <= 28_000, "no segment is longer than 28 s")
    for query in ("कहानी", "kahani", "Kahaanee"):
        check(meeting in home.run("search", query), f"search finds {query}")
    roman = home.run("show", meeting, "--transcript", "--roman")
    check(not any("\u0900" <= c <= "\u097f" for c in roman), "the Roman view has no Devanagari")
    before = texts(home, meeting)
    return meeting, before


def silence(home, clips, folder):
    r = random.Random(3)
    clicks = quiet(20)
    for _ in range(60):
        at = r.randrange(len(clicks) - 200)
        for i in range(150):
            clicks[at + i] = int(r.gauss(0, 6000) * (1 - i / 150))
    hum = array.array("h", (int(1500 * ((i * 100 // RATE) % 2 * 2 - 1)) for i in range(20 * RATE)))
    cases = dict(nothing=quiet(40), hiss=noise(40, 0.003), loud_noise=noise(20, 0.05), clicks=clicks, hum=hum,
                 faint_typing=array.array("h", (x // 60 for x in clicks)),
                 typing_loud=array.array("h", (max(-32768, min(32767, 4 * x)) for x in clicks)))
    ids = {}
    for name, sound in cases.items():
        f = save(folder / f"{name}.wav", sound)
        ids[name] = home.add(mic=[f], remote=[f])
    home.run("list")
    home.run("transcribe")
    for name, meeting in ids.items():
        got = " ".join(s["text"] for s in home.transcript(meeting))
        ready = "state: ready" in home.run("show", meeting)
        check(ready and not got, f"{name}: ready, words written: {got[:80] or 'none'}")


def faint(home, clips, folder):
    """Someone 40 dB quieter than the others is still heard."""
    loud, low = clips["fleurs-en-05.wav"], clips["fleurs-en-03.wav"]
    f = save(folder / "faint.wav", loud[0] + quiet(4) + low[0] + quiet(4) + loud[0])
    meeting = home.add(remote=[f])
    home.run("list")
    home.run("transcribe")
    got = " ".join(s["text"] for s in home.transcript(meeting))
    wer, _ = rate(home, " ".join([loud[1], low[1], loud[1]]), got)
    check(wer <= 10, f"a faint voice between loud ones: WER {wer:.1f} %")


def killed(home, clips, folder, expected):
    mic, remote, *_ = talk(clips, folder)
    meeting = home.add(mic=[mic], remote=[remote])
    home.run("list")
    count = lambda: len(home.transcript(meeting))
    # First the worker, in both stages.
    p = start(home)
    until("the planner", lambda: children(home))
    os.kill(children(home)[0][0], signal.SIGKILL)
    until("two segments", lambda: count() >= 2)
    os.kill(children(home)[0][0], signal.SIGKILL)
    until("a third segment", lambda: count() >= 3)
    # Then the runner, while its worker is stopped as it would be in the heat.
    worker = children(home)[0][0]
    os.kill(worker, signal.SIGSTOP)
    p.kill()
    p.wait()
    until("the worker to die with its runner", lambda: not children(home), 5)
    check(True, "a stopped worker dies with its killed runner")
    kept = count()
    said = home.run("transcribe")
    check("pieces left" in said and "finding speech" not in said, f"went on after {kept} segments: {said.splitlines()[0]}")
    got = texts(home, meeting)
    check(len(got) == len(set(x[:2] for x in got)), "no segment is there twice")
    check(got == expected, "the transcript is the same as without interruptions")


def heat(home, clips, folder):
    clip = folder / "clip.wav"
    save(clip, clips["fleurs-hi-00.wav"][0])
    meeting = home.add(remote=[clip, clip, clip])
    home.run("list")
    sensor = folder / "temperature"
    sensor.write_text("60")
    p = start(home, env={"EARWITNESS_TEMP_FILE": str(sensor)})
    until("the first segment", lambda: home.transcript(meeting))
    sensor.write_text("90")
    until("the pause", lambda: any("T" in s for *_, s in children(home)), 5)
    before = len(home.transcript(meeting))
    time.sleep(4)
    check(len(home.transcript(meeting)) - before <= 1 and children(home), "at 90 C the worker is stopped and stays")
    sensor.write_text("84")
    time.sleep(2)
    check(any("T" in s for *_, s in children(home)), "at 84 C it still waits")
    sensor.write_text("96")
    said = p.communicate(timeout=10)[0]
    check(p.returncode != 0 and "too hot" in said and not children(home), "at 96 C it ends with a message")
    check("state: queued" in home.run("show", meeting), "the meeting waits")
    sensor.write_text("60")
    home.run("transcribe", env={"EARWITNESS_TEMP_FILE": str(sensor)})
    check(len(home.transcript(meeting)) == 3, "when it is cool the rest is done, nothing twice")


def deleted(home, clips, folder):
    clip = folder / "clip.wav"
    save(clip, clips["fleurs-hi-00.wav"][0])
    for scope in ("everything", "audio"):
        meeting = home.add(remote=[clip, clip, clip])
        home.run("list")
        p = start(home)
        until("the first segment", lambda: home.transcript(meeting))
        begun = time.time()
        home.run("delete", meeting, "--scope", scope, "--yes")
        took = time.time() - begun
        said = p.communicate(timeout=30)[0]
        check(p.returncode == 0 and not children(home), f"{scope}: deleted in {took:.1f} s; {said.splitlines()[-1]}")
        folder_ = home.root / "meetings" / meeting
        if scope == "everything":
            check(not folder_.exists() and meeting not in home.run("list"), "nothing is left and nothing comes back")
            word = clips["fleurs-hi-00.wav"][1].split()[2].encode()
            held = [f.name for f in home.root.rglob("*") if f.is_file() and "models" not in f.parts and word in f.read_bytes()]
            check(not held, f"no file holds its words: {held}")
        else:
            check(not list(folder_.rglob("*.flac")), "the sound is gone")
            check(0 < len(home.transcript(meeting)) < 3 and "state: ready" in home.run("show", meeting),
                  "what was transcribed is kept and the meeting is not waiting any more")


def cut_off(home, clips, folder):
    """A recorder that was killed: a torn file, one that is empty, and no notes about the end."""
    clip = folder / "clip.wav"
    save(clip, clips["fleurs-hi-00.wav"][0])
    meeting = home.add(mic=[clip], remote=[clip, clip])
    folder_ = home.root / "meetings" / meeting
    first = folder_ / "parts/001/remote.flac"
    first.write_bytes(first.read_bytes()[: int(first.stat().st_size * 0.6)])
    (folder_ / "parts/001/mic.flac").write_bytes(b"")
    journal = folder_ / "journal.jsonl"
    journal.write_text("".join(x for x in journal.read_text().splitlines(True) if "meeting_stopped" not in x)[:-20])
    check("interrupted" in home.run("list"), "the meeting is known as cut off")
    said = home.run("transcribe")
    got = home.transcript(meeting)
    check("only the first 7 s" in said, "the damage is reported: " + "; ".join(x for x in said.splitlines() if "Warn" in x))
    check(len(got) == 2 and "state: ready" in home.run("show", meeting), "both parts are transcribed as far as they go")


def recording_first(home, clips, folder):
    """A stand-in for systemctl says that a recorder runs. Nothing is recorded."""
    clip = folder / "clip.wav"
    save(clip, clips["fleurs-hi-00.wav"][0])
    meeting = home.add(remote=[clip, clip, clip])
    home.run("list")
    stand_in = folder / "bin"
    stand_in.mkdir()
    (stand_in / "systemctl").write_text(f'#!/bin/sh\n[ -f "{folder}/live" ] && echo active || echo inactive\n')
    (stand_in / "systemctl").chmod(0o755)
    env = {"PATH": f"{stand_in}:{os.environ['PATH']}"}
    pointer = Path(home.env["XDG_RUNTIME_DIR"]) / "earwitness/current.json"
    p = start(home, env=env)
    until("the first segment", lambda: home.transcript(meeting))
    (folder / "live").touch()
    pointer.parent.mkdir(exist_ok=True)
    pointer.write_text(json.dumps(dict(id="x", dir="/nowhere", video=False, started_wall_ms=0)))
    begun = time.time()
    said = p.communicate(timeout=10)[0]
    check(not children(home) and "Interrupted by a recording" in said, f"the worker made room in {time.time() - begun:.1f} s")
    again = home.run("transcribe", env=env, check=False)
    check("being recorded" in again and not children(home), "nothing begins while recording")
    pointer.unlink()
    (folder / "live").unlink()
    home.run("transcribe", env=env)
    check(len(home.transcript(meeting)) == 3, "afterwards the rest is done, nothing twice")


def main():
    a = argparse.ArgumentParser()
    a.add_argument("clips", type=Path)
    a.add_argument("--models", required=True)
    a.add_argument("--bin", required=True)
    a.add_argument("--only", action="append")
    args = a.parse_args()
    # The programs would send the transcripts to the server that these name. Home hands our environment on.
    for name in [n for n in os.environ if n.startswith("LOCAL_LLM_")]:
        del os.environ[name]
    clips = {m["file"]: (load(args.clips / m["file"]), m["ref"])
             for m in json.loads((args.clips / "manifest.json").read_text())}
    expected = None
    for test in (conversation, killed, silence, faint, heat, deleted, cut_off, recording_first):
        name = test.__name__
        if args.only and name not in args.only and not (test is conversation and "killed" in args.only):
            continue
        if temperature() >= 85:
            time.sleep(20)
        with Home(args.bin, args.models) as home:
            folder = Path(home.tmp.name) / "sounds"
            folder.mkdir()
            print(f"== {name} ({temperature()} C)", flush=True)
            if test is conversation:
                expected = test(home, clips, folder)[1]
            elif test is killed:
                test(home, clips, folder, expected)
            else:
                test(home, clips, folder)
    print("FAILED" if check.failed else "all passed")
    sys.exit(bool(check.failed))


if __name__ == "__main__":
    main()
