"""Measure transcription on your own recordings. See README.md in this directory."""

import argparse
import json
import subprocess
import sys
import time
from pathlib import Path

from meetings import SOUND, Failed, Home, errors, gpu_memory, plain, seconds, temperature


def pairs(folder):
    """NAME.wav with NAME.txt. A sound file without a text must give no words."""
    for path in sorted(Path(folder).iterdir()):
        if path.suffix.lower() in SOUND:
            text = path.with_suffix(".txt")
            yield path, text.read_text(encoding="utf-8") if text.exists() else ""


def transcribe(home, args):
    """Run all waiting jobs, watching memory and temperature."""
    command = home.command("transcribe", "--threads", args.threads, *(["--gpu", args.gpu] if args.gpu else []))
    begun, peak, hottest = time.time(), 0, 0
    with open(home.root.parent / "log", "w+", encoding="utf-8") as log:
        p = subprocess.Popen(command, env=home.env, stdout=log, stderr=subprocess.STDOUT)
        while p.poll() is None:
            peak, hottest = max(peak, gpu_memory() or 0), max(hottest, temperature() or 0)
            time.sleep(0.5)
        log.seek(0)
        said = log.read()
    if p.returncode:
        raise Failed(said)
    device = [x for x in said.splitlines() if x.startswith("Using")]
    return time.time() - begun, peak, hottest, device[0] if device else ""


def main():
    a = argparse.ArgumentParser(description=__doc__)
    a.add_argument("recordings", help="directory with sound files and reference texts")
    a.add_argument("--models", required=True, help="the models directory that `models pull` filled")
    a.add_argument("--bin", required=True, help="directory with earwitness-cli and ew-worker")
    a.add_argument("--language", default="hinglish", choices=["hinglish", "hindi", "english"])
    a.add_argument("--track", default="remote", choices=["mic", "remote"], help="remote also finds speakers")
    a.add_argument("--gpu")
    a.add_argument("--threads", default="2")
    a.add_argument("--texts", action="store_true", help="print what was said and what was written")
    args = a.parse_args()
    if temperature() and temperature() >= 80:
        sys.exit("too hot to begin")
    with Home(args.bin, args.models) as home:
        items = []
        for path, reference in pairs(args.recordings):
            meeting = home.add(**{args.track: [path]})
            length = seconds(home.root / "meetings" / meeting / "parts/001" / f"{args.track}.flac")
            items.append((path.name, meeting, reference, length))
        if not items:
            sys.exit("no sound files there")
        home.run("list")
        if args.language != "hinglish":
            db = home.root / "earwitness.db"
            import sqlite3
            with sqlite3.connect(db) as c:
                c.execute("UPDATE meetings SET language = ?", (args.language,))
        took, memory, hottest, device = transcribe(home, args)
        total = dict(words=0, wrong=0, neutral=0, silent=0, script=0, flagged=0, segments=0)
        for name, meeting, reference, length in items:
            segments = home.transcript(meeting)
            text = " ".join(s["text"] for s in segments)
            want, got = plain(reference), plain(text)
            keys = [k.split() for k in home.keys([reference, text])]
            total["segments"] += len(segments)
            total["script"] += sum("script" in s["flags"] for s in segments)
            total["flagged"] += sum(bool(s["flags"]) for s in segments)
            if not want:
                total["silent"] += len(got)
                print(f"{name:32} {length:6.1f} s  no speech expected, {len(got)} words written")
            else:
                wrong, neutral = errors(want, got), errors(*keys)
                total["words"] += len(want)
                total["wrong"] += wrong
                total["neutral"] += neutral
                print(f"{name:32} {length:6.1f} s  WER {100 * wrong / len(want):5.1f} %, "
                      f"without script and spelling {100 * neutral / len(want):5.1f} %, "
                      f"{len({s['speaker'] for s in segments})} speakers")
            if args.texts:
                print(f"    said:    {' '.join(reference.split())}\n    written: {text}")
        length = sum(i[3] for i in items)
        words = max(total["words"], 1)
        print(json.dumps(dict(
            recordings=len(items), seconds=round(length, 1), words=total["words"],
            wer=round(100 * total["wrong"] / words, 2), wer_neutral=round(100 * total["neutral"] / words, 2),
            words_on_silence=total["silent"], segments=total["segments"], flagged=total["flagged"],
            script_flags=total["script"], rtf=round(took / length, 3), peak_gpu_mib=memory or None,
            peak_cpu_c=hottest or None, device=device.removeprefix("Using "),
        )))


if __name__ == "__main__":
    try:
        main()
    except Failed as e:
        sys.exit(f"failed: {e}")
