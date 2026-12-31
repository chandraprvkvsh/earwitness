"""Make meeting directories from sound files, run the real program on them, and count word errors.
Standard library and GStreamer only. Nothing here records or plays sound."""

import json
import os
import shutil
import subprocess
import tempfile
import unicodedata
import uuid
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SOUND = (".wav", ".flac", ".ogg", ".mp3", ".m4a", ".opus")


class Failed(Exception):
    pass


def to_flac(source, target):
    """What the recorder writes: 48 kHz mono 16-bit FLAC."""
    decode = ["filesrc", f"location={source}", "!", "decodebin"]
    r = subprocess.run(
        ["gst-launch-1.0", "-q", *decode, "!", "audioconvert", "!", "audioresample", "!",
         "audio/x-raw,rate=48000,channels=1,format=S16LE", "!", "flacenc", "!", "filesink", f"location={target}"],
        capture_output=True, text=True,
    )
    if r.returncode or not Path(target).stat().st_size:
        raise Failed(f"cannot read {source}: {r.stderr.strip()[-300:]}")


class Home:
    """A data directory of its own, never the real one. The models are linked, not copied."""

    def __init__(self, binaries, models, where=None):
        self.cli = Path(binaries) / "earwitness-cli"
        self.tmp = tempfile.TemporaryDirectory(prefix="ew-bench-", dir=where)
        self.root = Path(self.tmp.name) / "data"
        self.root.mkdir(mode=0o700)
        (self.root / "models").symlink_to(Path(models).resolve())
        run = Path(self.tmp.name) / "run"
        run.mkdir(mode=0o700)
        self.env = dict(os.environ, EARWITNESS_DATA_DIR=str(self.root), XDG_RUNTIME_DIR=str(run))
        # systemctl needs the real runtime directory; ours only holds the pointer to a recording.
        real = os.environ.get("XDG_RUNTIME_DIR")
        if real:
            self.env.setdefault("DBUS_SESSION_BUS_ADDRESS", f"unix:path={real}/bus")
            if Path(real, "systemd").exists():
                (run / "systemd").symlink_to(Path(real, "systemd"))

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.tmp.cleanup()

    def add(self, **tracks):
        """A finished meeting with tracks mic= and remote=, each a list of sound files, one per part."""
        meeting = str(uuid.uuid4())
        folder = self.root / "meetings" / meeting
        folder.mkdir(parents=True, mode=0o700)
        lines = []

        def note(source, event, mono, **more):
            lines.append(dict(v=1, wall_ms=1_700_000_000_000 + mono // 1_000_000, mono_ns=mono, source=source,
                              event=event, **more))

        note("cli", "meeting_started", 0, id=meeting, video=False)
        note("audio", "process_started", 0, pid=1, version="bench", boot_id="bench")
        parts = max(len(files) for files in tracks.values())
        at = 1_000_000_000
        for n in range(parts):
            part = folder / "parts" / f"{n + 1:03}"
            part.mkdir(parents=True, mode=0o700)
            longest = 0
            for track, files in tracks.items():
                if n >= len(files) or files[n] is None:
                    continue
                to_flac(files[n], part / f"{track}.flac")
                note("audio", "track_started", at, track=track, part=n + 1,
                     file=f"parts/{n + 1:03}/{track}.flac", codec="flac", start_mono_ns=at)
                longest = max(longest, seconds(part / f"{track}.flac"))
            at += int((longest + 2) * 1e9)
        note("cli", "meeting_stopped", at)
        (folder / "journal.jsonl").write_text("".join(json.dumps(x) + "\n" for x in lines))
        return meeting

    def command(self, *args):
        return [str(self.cli), *map(str, args)]

    def run(self, *args, check=True, env=None, text=None):
        r = subprocess.run(self.command(*args), capture_output=True, text=True, input=text,
                           env={**self.env, **(env or {})})
        if check and r.returncode:
            raise Failed(f"{args}: {r.stdout}{r.stderr}")
        return r.stdout + ("" if check else r.stderr)

    def transcript(self, meeting):
        return [json.loads(x) for x in self.run("show", meeting, "--transcript", "--json").splitlines()]

    def keys(self, lines):
        """Each text without differences of script and spelling."""
        return self.run("key", text="".join(x.replace("\n", " ") + "\n" for x in lines)).split("\n")[: len(lines)]


def seconds(path):
    """Length of a FLAC file from its header."""
    head = Path(path).read_bytes()[:42]
    rate = int.from_bytes(head[18:21], "big") >> 4
    total = int.from_bytes(head[21:26], "big") & 0xF_FFFF_FFFF
    return total / rate


def plain(text):
    text = unicodedata.normalize("NFC", text).lower()
    return "".join(" " if unicodedata.category(c)[0] in "PSZC" and c != "'" else c for c in text).split()


def errors(reference, got):
    """Words wrong, missing or added."""
    row = list(range(len(got) + 1))
    for i, r in enumerate(reference, 1):
        diagonal, row[0] = row[0], i
        for j, g in enumerate(got, 1):
            diagonal, row[j] = row[j], min(row[j] + 1, row[j - 1] + 1, diagonal + (r != g))
    return row[-1]


def temperature():
    if not shutil.which("thermal-run"):
        return None
    return int(subprocess.run(["thermal-run", "--temp"], capture_output=True, text=True).stdout)


def gpu_memory():
    if not shutil.which("nvidia-smi"):
        return None
    r = subprocess.run(["nvidia-smi", "--query-gpu=memory.used", "--format=csv,noheader,nounits"],
                       capture_output=True, text=True)
    return int(r.stdout.split()[0]) if r.returncode == 0 and r.stdout.strip() else None
