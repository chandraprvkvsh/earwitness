"""Virtual sound devices and helpers for the capture tests. Standard library, pactl and GStreamer only.

The rig changes the default sound devices for a short time. It refuses to start while anything is playing or
recording, stops the recorder before it touches the devices again, and checks that everything was put back.

With private=True or EW_PRIVATE_SOUND=1 it leaves the devices of the desktop alone: it starts a second sound server that has virtual devices
only, and a drop-in tells the systemd unit of the sound recorder to use that one. The rest is as always.
"""

import array
import contextlib
import json
import math
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
# EARWITNESS_BIN: a directory with other builds of the programs, such as the installed ones.
BIN = Path(os.environ.get("EARWITNESS_BIN") or ROOT / "target" / os.environ.get("PROFILE", "debug"))
CLI = BIN / "earwitness-cli"
AUDIO, VIDEO = "earwitness-audio.service", "earwitness-video.service"
RATE = 8000
# Keeps an idle stream open all the time and plays nothing.
IDLE_APPS = {"speech-dispatcher-dummy"}

MIC = "ewt_mic"
SINKS = ("ewt_idle", "ewt_a", "ewt_b", "ewt_c", "ewt_micfeed")
FREQ = {"mic": 440, "a": 1000, "b": 1500, "c": 2200}


def run(*args, check=True):
    env = dict(os.environ, LC_ALL="C.UTF-8")
    r = subprocess.run([str(a) for a in args], capture_output=True, text=True, env=env)
    if check and r.returncode:
        raise RuntimeError(f"{args}: {r.stdout}{r.stderr}")
    return r.stdout.strip()


def pactl_json(*args):
    return json.loads(run("pactl", "-f", "json", *args))


def mono():
    return time.clock_gettime(time.CLOCK_MONOTONIC)


def defaults():
    info = pactl_json("info")
    return info["default_sink_name"], info["default_source_name"]


def unit(name, prop):
    return run("systemctl", "--user", "show", "-P", prop, name)


def active(name):
    return unit(name, "ActiveState") not in ("inactive", "failed")


def busy():
    playing = [
        s["properties"].get("application.name", "?")
        for s in pactl_json("list", "sink-inputs")
        if not s["corked"] and s["properties"].get("application.name") not in IDLE_APPS
    ]
    recording = [s["properties"].get("application.name", "?") for s in pactl_json("list", "source-outputs")]
    return playing + recording


def strangers():
    """Apps other than the test and the recorder that use sound now. They would be recorded, or hear the test."""
    def ours(p):
        name = p.get("application.name", "")
        # The virtual microphone has a stream of its own.
        return (name in IDLE_APPS or name.startswith(("ewt", "tone-")) or "earwitness.track" in p
                or p.get("node.name", "").startswith("input.ewt_"))

    streams = [s for s in pactl_json("list", "sink-inputs") if not s["corked"]]
    streams += pactl_json("list", "source-outputs")
    return [p.get("application.name", p.get("node.name", "?")) for p in (s["properties"] for s in streams) if not ours(p)]


class Stranger(RuntimeError):
    """Somebody else used sound during the test. What was recorded must be deleted."""


def temperature():
    return int(run("thermal-run", "--temp"))


class PrivateServer:
    """PipeWire without any hardware, in a directory of its own."""

    DROP_IN = Path(os.environ.get("XDG_RUNTIME_DIR", "/nowhere")) / f"systemd/user/{AUDIO}.d/ew-test.conf"

    def __init__(self):
        self.dir = Path(tempfile.mkdtemp(prefix="ew-sound-"))
        self.address = f"unix:{self.dir}/pulse/native"
        self.processes = []

    def start(self):
        # No session bus: nothing there may be taken from the real server.
        env = dict(os.environ, XDG_RUNTIME_DIR=str(self.dir), XDG_STATE_HOME=str(self.dir / "state"),
                   XDG_CONFIG_HOME=str(self.dir / "config"), DBUS_SESSION_BUS_ADDRESS="unix:path=/nonexistent")
        for name in ("PIPEWIRE_RUNTIME_DIR", "PIPEWIRE_REMOTE", "PULSE_SERVER"):
            env.pop(name, None)
        with open(self.dir / "log", "w") as log:
            # "policy" is the profile of WirePlumber that looks for no devices.
            for command in (["pipewire"], ["wireplumber", "-p", "policy"], ["pipewire-pulse"]):
                self.processes.append(subprocess.Popen(command, env=env, stdout=log, stderr=log))
                time.sleep(1)
        os.environ.update(PULSE_SERVER=self.address, PIPEWIRE_RUNTIME_DIR=str(self.dir))
        names = [s["name"] for kind in ("sinks", "sources") for s in pactl_json("list", "short", kind)]
        assert not [n for n in names if n.startswith(("alsa", "bluez", "v4l2"))], f"real devices: {names}"
        self.DROP_IN.parent.mkdir(parents=True, exist_ok=True)
        self.DROP_IN.write_text(f"[Service]\nEnvironment=PULSE_SERVER={self.address}\n")
        run("systemctl", "--user", "daemon-reload")

    def stop(self):
        self.DROP_IN.unlink(missing_ok=True)
        if self.DROP_IN.parent.exists():
            self.DROP_IN.parent.rmdir()
        run("systemctl", "--user", "daemon-reload")
        for p in reversed(self.processes):
            p.terminate()
            p.wait()
        for name in ("PULSE_SERVER", "PIPEWIRE_RUNTIME_DIR"):
            os.environ.pop(name, None)
        shutil.rmtree(self.dir)


class Rig:
    def __init__(self, data_dir, private=False):
        self.data_dir = Path(data_dir)
        self.server = PrivateServer() if private or os.environ.get("EW_PRIVATE_SOUND") else None
        self.players = []
        self.modules = []
        self.mics = {MIC}
        os.environ["EARWITNESS_DATA_DIR"] = str(self.data_dir)

    def __enter__(self):
        if active(AUDIO) or active(VIDEO):
            sys.exit("a recording is running; not touching anything")
        self.original = defaults()
        if self.server:
            try:
                self.server.start()
            except BaseException:
                self.server.stop()
                raise
        elif busy():
            sys.exit(f"sound is in use by {busy()}; not touching anything")
        # A stopped test must still end the recording and put the devices back.
        signal.signal(signal.SIGTERM, lambda *_: sys.exit("stopped"))
        try:
            for s in SINKS:
                self.load("module-null-sink", f"sink_name={s}")
            self.load("module-remap-source", "master=ewt_micfeed.monitor", f"source_name={MIC}")
            time.sleep(0.5)
            self.set_default("ewt_idle")
            run("pactl", "set-default-source", MIC)
            time.sleep(0.5)
            assert defaults() == ("ewt_idle", MIC), defaults()
        except BaseException:
            self.__exit__()
            raise
        return self

    def __exit__(self, *_):
        # Recorder first: without the virtual microphone it would record the real one.
        run("systemctl", "--user", "stop", AUDIO, VIDEO, check=False)
        if active(AUDIO) or active(VIDEO):
            sys.exit("DANGER: the recorder did not stop; devices left as they are")
        for p in self.players:
            p.kill()
            p.wait()
        if self.server:
            self.server.stop()
            print("the sound server of the test is gone; the desktop's was not touched")
            return
        run("pactl", "set-default-sink", self.original[0])
        run("pactl", "set-default-source", self.original[1])
        for m in reversed(self.modules):
            run("pactl", "unload-module", m, check=False)
        time.sleep(1)
        left = [s["name"] for s in pactl_json("list", "short", "sinks") if s["name"].startswith("ewt_")]
        assert defaults() == self.original and not left, (defaults(), left)
        print("devices restored and checked")

    def load(self, *args):
        self.modules.append(run("pactl", "load-module", *args))

    def add_mic(self, name):
        """One more virtual microphone, fed through the output NAME_feed."""
        assert name.startswith("ewt_")
        self.load("module-null-sink", f"sink_name={name}_feed")
        self.load("module-remap-source", f"master={name}_feed.monitor", f"source_name={name}")
        self.mics.add(name)
        return self.modules[-1]

    def set_default(self, sink):
        run("pactl", "set-default-sink", sink)

    def spawn(self, *args):
        p = subprocess.Popen([str(a) for a in args], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.players.append(p)
        return p

    def check_players(self, wanted):
        """Make sure that the test itself is right: app name -> sink."""
        names = {s["index"]: s["name"] for s in pactl_json("list", "short", "sinks")}
        now = {s["properties"]["application.name"]: names[s["sink"]] for s in pactl_json("list", "sink-inputs")}
        for app, sink in wanted.items():
            assert now.get(app) == sink, f"player {app} is on {now.get(app)}, not {sink}"

    def play(self, path, sink, app="ewt-player"):
        """Play a sound file into a virtual output."""
        return self.spawn(
            "gst-launch-1.0", "-q", "filesrc", f"location={path}", "!", "wavparse", "!", "audioconvert", "!",
            "audioresample", "!", "pulsesink", f"device={sink}",
            f"stream-properties=p,application.process.binary={app},application.name={app},state.restore-props=false,state.restore-target=false",
        )

    def wait(self, seconds=None, player=None):
        """Wait for a time or until a player has finished, and look out for other apps all the while."""
        end = mono() + (seconds if seconds is not None else 120)
        while mono() < end and not (player and player.poll() is not None):
            if found := strangers():
                raise Stranger(f"sound was used by {found}")
            time.sleep(0.3)
        assert not player or player.poll() == 0, "the player failed or did not end"

    def tone(self, freq, sink, app="ewt-player"):
        return self.spawn(
            "gst-launch-1.0", "-q", "audiotestsrc", "is-live=true", f"freq={freq}", "volume=0.3", "!",
            "audio/x-raw,rate=48000,channels=2", "!", "pulsesink", f"device={sink}",
            f"stream-properties=p,application.process.binary={app},application.name={app},state.restore-props=false,state.restore-target=false",
        )

    def room(self, sink):
        """Faint noise, as the far end of a call has. In full silence the recorder looks for another output that
        plays, and here the virtual microphone is fed through one."""
        return self.spawn(
            "gst-launch-1.0", "-q", "audiotestsrc", "is-live=true", "wave=pink-noise", "volume=0.002", "!",
            "audio/x-raw,rate=48000,channels=2", "!", "pulsesink", f"device={sink}",
            "stream-properties=p,application.process.binary=ewt-room,application.name=ewt-room,state.restore-props=false,state.restore-target=false",
        )

    def fixed_tone(self, freq, sink, app):
        """A tone that stays on its output. The desktop moves normal streams along when the default changes."""
        path = self.data_dir / f"{app}.wav"
        seconds = 240
        run("gst-launch-1.0", "-q", "audiotestsrc", f"freq={freq}", "volume=0.3", "samplesperbuffer=4800",
            f"num-buffers={seconds * 10}", "!", "audio/x-raw,rate=48000,channels=1,format=S16LE", "!", "wavenc",
            "!", "filesink", f"location={path}")
        self.spawn("pw-cat", "-p", "--target", "0", "-P", f'{{"node.name":"{app}","application.name":"{app}",'
                   '"state.restore-props":false,"state.restore-target":false}}', path)
        time.sleep(0.5)
        for side in ("FL", "FR"):
            run("pw-link", f"{app}:output_MONO", f"{sink}:playback_{side}")

    def open_mic(self, app, source=MIC):
        """An app that listens to a microphone, like a call does."""
        return self.spawn(
            "gst-launch-1.0", "-q", "pulsesrc", f"device={source}",
            f"stream-properties=p,application.process.binary={app},application.name={app},state.restore-props=false,state.restore-target=false", "!", "fakesink",
        )

    @contextlib.contextmanager
    def recording(self, *args):
        assert defaults()[1] in self.mics, "refusing to record a real microphone"
        print(run(CLI, "record", "start", *args))
        meeting = Path(json.loads(run(CLI, "record", "status", "--json"))["meeting"]["dir"])
        try:
            yield meeting
        finally:
            print(run(CLI, "record", "stop"))
            devices = {e["device"] for e in events(meeting, "device_changed") if e["track"] == "mic"}
            if devices - self.mics:
                for f in meeting.glob("parts/*/mic.flac"):
                    f.unlink()
                sys.exit(f"a real microphone was recorded ({devices}); files deleted")


def events(meeting, name=None):
    out = []
    for line in (meeting / "journal.jsonl").read_text().splitlines():
        with contextlib.suppress(ValueError):
            e = json.loads(line)
            if name in (None, e["event"]):
                out.append(e)
    return out


def started(meeting, track):
    """Part number -> time zero of the file, in seconds on the monotonic clock."""
    return {e["part"]: e["start_mono_ns"] / 1e9 for e in events(meeting, "track_started") if e["track"] == track}


def decode_audio(path, rate=RATE):
    r = subprocess.run(
        ["gst-launch-1.0", "-q", "filesrc", f"location={path}", "!", "flacparse", "!", "flacdec", "!",
         "audioconvert", "!", "audioresample", "!", f"audio/x-raw,rate={rate},format=S16LE,channels=1", "!",
         "fdsink", "fd=1"],
        capture_output=True, check=True,
    )
    return array.array("h", r.stdout[: len(r.stdout) // 2 * 2])


def level(samples, freq, rate=RATE):
    """Level of one frequency in dB relative to full scale (Goertzel with a Hann window)."""
    n = len(samples)
    if not n:
        return -200.0
    k = 2 * math.cos(2 * math.pi * freq / rate)
    s1 = s2 = 0.0
    for i, x in enumerate(samples):
        x *= 0.5 - 0.5 * math.cos(2 * math.pi * i / n)
        s1, s2 = x + k * s1 - s2, s1
    power = max(s1 * s1 + s2 * s2 - k * s1 * s2, 1e-9)
    return 20 * math.log10(max(math.sqrt(power) * 4 / n / 32768, 1e-10))


class Sound:
    """A recorded file on the monotonic time line."""

    def __init__(self, meeting, track, part=1):
        self.samples = decode_audio(meeting / f"parts/{part:03}/{track}.flac")
        self.start = started(meeting, track)[part]
        self.end = self.start + len(self.samples) / RATE

    def cut(self, begin, end):
        a, b = (max(0, int((t - self.start) * RATE)) for t in (begin, end))
        return self.samples[a:b]

    def levels(self, begin, end):
        part = self.cut(begin, end)
        return {name: round(level(part, f), 1) for name, f in FREQ.items()}

    def timeline(self, begin, end, step=0.05):
        """Which tones are present (above -40 dB) in each step."""
        out = []
        t = begin
        while t < end:
            present = "".join(n[0] for n, f in FREQ.items() if level(self.cut(t, t + step), f) > -40)
            out.append((round(t - begin, 2), present or "-"))
            t += step
        return out


def changes(timeline):
    """Shorten a timeline to the moments where it changes."""
    out = []
    for t, v in timeline:
        if not out or out[-1][1] != v:
            out.append((t, v))
    return out


class Report:
    def __init__(self):
        self.failed = 0

    def check(self, name, ok, detail=""):
        self.failed += not ok
        print(f"{'PASS' if ok else 'FAIL'}  {name}  {detail}")

    def done(self):
        print(f"\n{self.failed} failed; CPU at {temperature()} C")
        sys.exit(bool(self.failed))
