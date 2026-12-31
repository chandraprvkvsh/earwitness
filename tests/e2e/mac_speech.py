"""End-to-end check of the installed programs on macOS, on a meeting spoken by the voices of `say`.

  python3 tests/e2e/mac_speech.py --models DIR --bin DIR

Everything happens in a temporary data directory; the models are only linked. Nothing is recorded or played.
Needs ffmpeg and the voices Daniel, Samantha and Lekha (Hindi; without it that part is left out). If LOCAL_LLM_*
variables are set, notes and questions are checked against that server; only made-up talk is sent.
"""

import argparse
import os
import subprocess
import sys
import time
import wave
from pathlib import Path
from urllib.parse import urlsplit

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "bench"))
import meetings  # noqa: E402
from meetings import Home, errors, plain  # noqa: E402

RATE = 16_000
# (speaker, voice, track, text)
TALK = [
    ("them", "Daniel", "remote",
     "Good morning. Let us talk about the release of the billing service. We have two weeks left."),
    ("me", "Samantha", "mic",
     "The tests are passing, but the invoice export is still slow for large customers."),
    ("them", "Daniel", "remote",
     "Then it is decided. We will ship the billing service on Friday, without the new dashboard."),
    ("me", "Samantha", "mic", "Agreed. I will write the release notes by Wednesday."),
    ("them", "Daniel", "remote", "And I will fix the slow invoice export before Thursday."),
    ("hindi", "Lekha", "remote", "मुझे लगता है कि हमें अपने ग्राहकों को कल एक ईमेल भेजना चाहिए।"),
]


def to_flac(source, target):
    """What the recorder writes: 48 kHz mono 16-bit FLAC."""
    subprocess.run(["ffmpeg", "-nostdin", "-loglevel", "error", "-i", str(source), "-ar", "48000", "-ac", "1",
                    "-sample_fmt", "s16", str(target)], check=True, timeout=60)


meetings.to_flac = to_flac


def redacted(text):
    """The address and key of the server are not for a test report."""
    for name in ("LOCAL_LLM_API_KEY", "LOCAL_LLM_BASE_URL"):
        value = os.environ.get(name)
        if value:
            for part in (value, urlsplit(value).netloc, urlsplit(value).hostname):
                if part:
                    text = text.replace(part, f"<{name}>")
    return text


def show(text):
    print("".join(f"        {line}\n" for line in redacted(text).strip().splitlines()), end="", flush=True)


def check(ok, what):
    print(("ok      " if ok else "FAILED  ") + redacted(what), flush=True)
    check.failed += not ok


check.failed = 0


def spoken(folder, voice, text, name):
    path = folder / f"{name}.wav"
    subprocess.run(["say", "-v", voice, "-o", str(path), "--data-format=LEI16@16000", text], check=True, timeout=120)
    with wave.open(str(path)) as w:
        return w.readframes(w.getnframes())


def tracks(folder, talk, times=1):
    """Both tracks on one clock, taking turns with 0.8 s of quiet between."""
    pieces = [spoken(folder, voice, text, f"turn{i}") for i, (_, voice, _, text) in enumerate(talk)]
    out = {"mic": bytearray(), "remote": bytearray()}
    gap = bytes(int(0.8 * RATE) * 2)
    for _ in range(times):
        for (_, _, track, _), piece in zip(talk, pieces):
            for name, sound in out.items():
                sound.extend(gap + (piece if name == track else bytes(len(piece))))
    paths = {}
    for name, sound in out.items():
        paths[name] = folder / f"{name}{times}.wav"
        with wave.open(str(paths[name]), "wb") as w:
            w.setparams((1, 2, RATE, 0, "NONE", ""))
            w.writeframes(bytes(sound))
    return paths, len(out["mic"]) / 2 / RATE


def timed(home, *args):
    begun = time.time()
    r = subprocess.run(home.command(*args), capture_output=True, text=True, env=home.env, timeout=900)
    return r.returncode, r.stdout + r.stderr, time.time() - begun


def main():
    a = argparse.ArgumentParser()
    a.add_argument("--models", required=True)
    a.add_argument("--bin", required=True)
    args = a.parse_args()
    voices = subprocess.run(["say", "-v", "?"], capture_output=True, text=True, timeout=30).stdout
    talk = [t for t in TALK if t[0] != "hindi" or "Lekha" in voices]
    server = "LOCAL_LLM_BASE_URL" in os.environ

    with Home(args.bin, args.models) as home:
        folder = Path(home.tmp.name) / "sounds"
        folder.mkdir()
        # Without a server first, so that the transcription is timed on its own.
        saved = {k: home.env.pop(k) for k in list(home.env) if k.startswith("LOCAL_LLM_")}

        print("== transcribe")
        paths, length = tracks(folder, talk)
        meeting = home.add(mic=[paths["mic"]], remote=[paths["remote"]])
        home.run("list")
        code, said, took = timed(home, "transcribe")
        show(said)
        check(code == 0, f"{length:.0f} s on two tracks in {took:.1f} s, RTF {took / length:.2f}")
        lines = home.transcript(meeting)
        for s in lines:
            print(f"        {s['start_ms'] / 1000:6.1f} {s['speaker'] or '-':10} {','.join(s['flags']):8} {s['text']}")
        by = {}
        for s in lines:
            by.setdefault(s["speaker"], []).append(s["text"])
        check("You" in by and len(set(by) - {None, "You"}) == len({w for w, *_ in talk} - {"me"}),
              f"speakers: {sorted(map(str, by))}")
        for who in dict.fromkeys(w for w, *_ in talk):
            reference = " ".join(t for w, _, _, t in talk if w == who)
            mine = [s["text"] for s in lines if reference_owner(s, talk) == who]
            x, y = home.keys([reference, " ".join(mine)])
            wer = 100 * errors(plain(reference), plain(" ".join(mine))) / len(plain(reference))
            neutral = 100 * errors(x.split(), y.split()) / len(x.split())
            check(neutral <= 20, f"{who}: WER {wer:.1f} %, without script and spelling {neutral:.1f} %")

        print("== a longer meeting, for speed")
        paths, long_length = tracks(folder, talk, times=6)
        longer = home.add(mic=[paths["mic"]], remote=[paths["remote"]])
        home.run("list")
        code, said, took = timed(home, "transcribe")
        check(code == 0, f"{long_length:.0f} s on two tracks in {took:.1f} s, RTF {took / long_length:.2f}")
        home.run("delete", longer, "--scope", "everything", "--yes")

        print("== a file that is no sound")
        for other in (None, paths["remote"]):
            broken = home.add(mic=[paths["mic"]], **({"remote": [other]} if other else {}))
            home.run("list")
            next((home.root / "meetings" / broken).rglob("mic.flac")).write_bytes(b"not sound at all")
            code, said, _ = timed(home, "transcribe", broken)
            show(said)
            if other:
                check(code == 0 and "state: ready" in home.run("show", broken), "the other track is transcribed")
                check(bool(home.transcript(broken)), "and has words")
            else:
                check(code != 0 and "cannot read the recording" in said, "nothing readable: a failure that says so")
            home.run("delete", broken, "--scope", "everything", "--yes")

        print("== show, search, clip")
        shown = home.run("show", meeting)
        show(shown)
        check("state: ready" in shown, "show says ready")
        check("You:" in home.run("show", meeting, "--transcript"), "show --transcript")
        roman = home.run("show", meeting, "--transcript", "--roman")
        show(roman)
        check(not any("\u0900" <= c <= "\u097f" for c in roman), "the Roman view has no Devanagari")
        for query in ("invoice export", "billing") + (("ग्राहकों",) if len(talk) == len(TALK) else ()):
            check(meeting in home.run("search", query), f"search finds {query}")
        check("Nothing found" in home.run("search", "giraffe"), "search does not find what was not said")
        clip = Path(home.tmp.name) / "clip.wav"
        home.run("clip", meeting, "--from", "0", "--to", "5", "--out", clip)
        with wave.open(str(clip)) as w:
            seconds, sound = w.getnframes() / w.getframerate(), w.readframes(w.getnframes())
        check(abs(seconds - 5) < 0.1 and any(sound), f"clip of {seconds:.2f} s with sound")

        print("== notes and questions")
        home.env.update(saved)
        if not server:
            print("skipped: no language model server in the environment")
        else:
            code, said, _ = timed(home, "notes", "check")
            show(said)
            check(code == 0, "the server answers")
            if code == 0:
                code, said, took = timed(home, "notes", "make", meeting)
                show(said)
                check(code == 0, f"notes made in {took:.0f} s")
                show(home.run("notes", "show", meeting, "--evidence"))
                show(home.run("actions"))
                for question in ("On which day will the billing service ship?",
                                 "What is the budget of the marketing campaign?"):
                    code, said, took = timed(home, "ask", question, "--meeting", meeting)
                    print(f"        Q: {question} ({took:.0f} s)")
                    show(said)
                    wanted = "Friday" in said if "ship" in question else "Not found" in said
                    check(code == 0 and wanted, "answered" if "ship" in question else "says it is not there")

        print("== delete")
        where = home.root / "meetings" / meeting
        home.run("delete", meeting, "--scope", "audio", "--yes")
        check(not list(where.rglob("*.flac")), "scope audio: the sound is gone")
        check(bool(home.transcript(meeting)), "scope audio: the transcript is kept")
        home.run("delete", meeting, "--scope", "everything", "--yes")
        check(not where.exists() and meeting not in home.run("list"), "scope everything: the meeting is gone")
        held = [f.name for f in home.root.rglob("*")
                if f.is_file() and "models" not in f.parts and b"invoice" in f.read_bytes()]
        check(not held, f"no file holds its words: {held}")
    print("FAILED" if check.failed else "all passed")
    sys.exit(bool(check.failed))


def reference_owner(segment, talk):
    """Who said it, told by the track and, on the remote one, by the script it is written in."""
    if segment["track"] == "mic":
        return "me"
    hindi = sum("\u0900" <= c <= "\u097f" for c in segment["text"]) > len(segment["text"]) / 3
    return "hindi" if hindi and any(w == "hindi" for w, *_ in talk) else "them"


if __name__ == "__main__":
    main()
