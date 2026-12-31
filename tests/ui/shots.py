#!/usr/bin/env python3
"""Pictures of every screen of the real app with made-up meetings, and a check that they really play.

Needs: npm run build in app/ui, then
cargo build -p earwitness-app -p earwitness-cli --features earwitness-app/shots

usage: shots.py OUT_DIR [scenario ...]

The app runs with its own home, data, runtime directory and D-Bus, on a GNOME Shell without a screen. It cannot see
the real desktop, sound devices, meetings or systemd: systemctl, systemd-run and the recorder are stand-ins.
"""

import json
import os
import shutil
import signal
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
BUILT = REPO / "target/debug"
ONE = "00000000-0000-4000-8000-000000000001"
SIZE = [1280, 820]

# Presses the first button or link with this text or label.
HELP = """
window.press = (text, sel = 'button, a, summary, label, [role=menuitem]') => {
  const all = [...document.querySelectorAll(sel)];
  const el = all.find((e) => (e.textContent || '').trim() === text) || all.find((e) => e.getAttribute('aria-label') === text)
    || all.find((e) => (e.textContent || '').includes(text));
  if (el) el.click(); else document.title = 'NOT FOUND ' + text;
};
window.type = (sel, text) => {
  const el = document.querySelector(sel);
  const set = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), 'value').set;
  el.focus(); set.call(el, text); el.dispatchEvent(new Event('input', { bubbles: true }));
};
window.key = (key) => document.body.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
"""


def step(name="", run="", wait=900, size=None):
    return {"name": name, "run": run, "wait_ms": wait, "size": size}


def goto(path):
    return f"location.hash = '#{path}'; document.querySelector('main').scrollTop = 0;"


def both(steps):
    """Everything in light, then everything in dark."""
    out = []
    for theme in ("light", "dark"):
        out.append(step(run=f"{HELP} document.documentElement.dataset.theme = '{theme}'; {goto('/')}", size=SIZE))
        for s in steps:
            out.append({**s, "name": s["name"] and f"{s['name']}-{theme}"})
    return out


# WebKit may never settle play(), so the clock of the page is read.
PLAY = """
(async () => {
  const wait = (ms) => new Promise((f) => setTimeout(f, ms));
  const time = () => document.querySelector('.player .time').textContent;
  const out = {};
  press('Play'); await wait(3000); out.played = time();
  const bar = document.querySelector('.track-box input');
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(bar, '1000000');
  bar.dispatchEvent(new Event('input', { bubbles: true })); await wait(3000); out.jumped = time();
  const v = document.querySelector('.picture-box video');
  out.picture = v && [Math.round(v.currentTime), v.videoWidth, v.readyState];
  out.line = document.querySelector('.line.now .line-time')?.textContent;
  press('Pause'); await wait(500); const a = time(); await wait(1000); out.paused = a === time();
  out.problem = document.querySelector('.player-problem')?.textContent ?? null;
  document.title = 'RESULT ' + JSON.stringify(out);
})();
"""

SCENARIOS = {
    "full": both([
        step("library", goto("/")),
        step("search", "type('input[type=search]', 'price')", 1200),
        step("", "type('input[type=search]', '')"),
        step("meeting", goto(f"/m/{ONE}?t=391200"), 3000),
        step("meeting-roman-find", "press('Latin'); type('#find', 'free')"),
        step("", "type('#find', ''); press('हिन्दी')"),
        step("meeting-clip", "key('['); document.querySelector('.track-box input') && press('+10'); press('Forward 10 seconds'); press('Forward 10 seconds'); key(']')"),
        step("", "press('No clip')"),
        step("meeting-notes-end", "document.querySelector('.notes').scrollTop = 1e6"),
        step("meeting-menu", "document.querySelector('.notes').scrollTop = 0; press('More')"),
        step("", "press('More')"),
        step("meeting-delete", "press('More'); setTimeout(() => press('Delete'), 200)"),
        step("", "press('Cancel')"),
        step("meeting-export", "press('Export')"),
        step("", "press('Cancel')"),
        step("record", goto("/record")),
        step("actions", goto("/actions")),
        step("actions-by-meeting", "press('By meeting')"),
        step("ask", goto("/ask")),
        step("ask-failed", "type('.ask textarea', 'Who updates the pricing page?'); setTimeout(() => press('Ask', '.ask button'), 200)", 6000),
        step("activity", goto("/activity")),
        step("activity-meeting", goto(f"/activity?meeting={ONE}")),
        step("storage", goto("/storage")),
        step("storage-chosen", "document.querySelectorAll('tbody .tick')[1].click(); document.querySelectorAll('tbody .tick')[2].click(); setTimeout(() => press('Delete from 2'), 200)"),
        step("", "press('Cancel')"),
        step("settings", goto("/settings"), 2500),
        step("settings-server-test", "press('Test it')", 9000),
        step("settings-end", "document.querySelector('main').scrollTop = 1e6"),
        step("shortcuts", "key('?')"),
        step("", "press('Close')"),
        step("not-there", goto("/m/00000000-0000-4000-8000-000000000099")),
    ]) + [
        step("", f"{HELP} document.documentElement.dataset.theme = 'light'"),
        *[step(f"meeting-{n}-light", goto(f"/m/00000000-0000-4000-8000-{n:012}"), 1500) for n in range(2, 9)],
        step("narrow-meeting-light", goto(f"/m/{ONE}"), 2500, [760, 700]),
        step("narrow-library-light", goto("/"), 900, [720, 700]),
        step("wide-library-light", goto("/"), 900, [1380, 880]),
    ],
    "play": [
        step("", f"{HELP} document.documentElement.dataset.theme = 'light'; {goto('/m/' + ONE)}", 3000, SIZE),
        step("playing-light", PLAY, 9500),
    ],
    "empty": both([
        step("empty-library", goto("/")),
        step("empty-actions", goto("/actions")),
        step("empty-ask", goto("/ask")),
        step("empty-storage", goto("/storage")),
        step("empty-settings", goto("/settings"), 2500),
    ]),
    "damaged": both([step("damaged-library", goto("/")), step("damaged-storage", goto("/storage"))]),
    "activity": both([
        step("activity", goto("/activity")),
        step("activity-meeting", goto(f"/activity?meeting={ONE}")),
        step("activity-narrow", goto("/activity"), 900, [720, 700]),
    ]),
    "live": both([
        step("recording", goto("/record"), 14000),
        step("recording-library", goto("/")),
    ]),
    "cut-off": both([step("cut-off", goto("/record"))]),
}

SYSTEMCTL = """#!/bin/sh
shift
if [ "$1" = show ] && [ "$3" = ActiveState ]; then
  if [ -f "$FAKE/$4" ]; then echo active; else echo inactive; fi
fi
exit 0
"""


class Rig:
    def __init__(self, out, name):
        self.out, self.name = out, name
        self.root = out / f"rig-{name}"
        shutil.rmtree(self.root, ignore_errors=True)
        self.home = self.root / "home"
        self.data = self.home / ".local/share/earwitness"
        self.run_dir = self.root / "run"
        self.fake = self.root / "fake"
        self.bin = self.root / "bin"
        for d in (self.home, self.run_dir, self.fake, self.bin, self.root / "shots"):
            d.mkdir(parents=True)
        self.run_dir.chmod(0o700)
        for name_ in ("earwitness", "earwitness-cli", "ew-planner", "ew-worker", "ew-notes"):
            if not (BUILT / name_).exists():
                continue
            shutil.copy(BUILT / name_, self.bin / name_)
        for name_, text in (("systemctl", SYSTEMCTL), ("systemd-run", "#!/bin/sh\nexit 0\n"), ("ew-recorder", "#!/bin/sh\nexit 0\n")):
            (self.bin / name_).write_text(text)
            (self.bin / name_).chmod(0o755)
        keep = {k: v for k, v in os.environ.items() if k in ("LANG", "LC_ALL", "USER", "LOGNAME")}
        self.env = keep | {
            # A time zone in which it is afternoon, whenever this runs.
            "TZ": "Etc/GMT%+d" % -((15 - time.gmtime().tm_hour + 11) % 24 - 11),
            "HOME": str(self.home),
            "PATH": f"{self.bin}:/usr/bin:/bin",
            "XDG_RUNTIME_DIR": str(self.run_dir),
            "EARWITNESS_DATA_DIR": str(self.data),
            "FAKE": str(self.fake),
            "EW_SHOTS": str(self.root / "shots"),
            "GSETTINGS_BACKEND": "memory",
            "PULSE_SERVER": "none",
            "PIPEWIRE_REMOTE": "none",
            "LIBGL_ALWAYS_SOFTWARE": "1",
            "NO_AT_BRIDGE": "1",
            # The hidden desktop must not register with the login manager or see the real session.
            "DBUS_SYSTEM_BUS_ADDRESS": f"unix:path={self.root}/no-system-bus",
        }

    def demo(self):
        subprocess.run([self.bin / "earwitness", "--demo", self.data], check=True, env=self.env)
        self.data.chmod(0o700)

    def media(self):
        """Files that can be played for the first meeting: beeps, and a test picture with the time on it."""
        folder = next(self.data.glob(f"**/{ONE}"))
        seconds = 32 * 60
        for name, tone in (("mic", 440), ("remote", 660)):
            subprocess.run(
                ["gst-launch-1.0", "-q", "audiotestsrc", "wave=ticks", f"freq={tone}", "volume=0.1", "samplesperbuffer=4800",
                 f"num-buffers={seconds * 10}", "!", "audio/x-raw,rate=48000,channels=1", "!", "flacenc", "!",
                 "filesink", f"location={folder}/parts/001/{name}.flac"], check=True)
        subprocess.run(
            ["gst-launch-1.0", "-q", "videotestsrc", "pattern=gradient", f"num-buffers={seconds}", "!",
             "video/x-raw,format=I420,width=640,height=360,framerate=1/1", "!", "textoverlay", "text=Shared screen (demo)",
             "font-desc=Sans 28", "valignment=center", "!", "timeoverlay", "halignment=center", "!", "videoconvert", "!",
             "video/x-raw,format=I420", "!", "x264enc", "speed-preset=ultrafast", "threads=2", "key-int-max=10", "!", "h264parse", "!", "mp4mux",
             "faststart=true", "!", "filesink", f"location={folder}/derived/screen-001.mp4"], check=True)

    def recording(self, active):
        folder = self.run_dir / "earwitness"
        folder.mkdir(mode=0o700)
        (folder / "current.json").write_text(json.dumps({
            "id": "00000000-0000-4000-8000-000000000050", "dir": str(self.data / "meetings/live"), "video": True,
            "started_wall_ms": int(time.time() * 1000) - 754_000}))
        if not active:
            return
        for u in ("earwitness-audio.service", "earwitness-video.service", "earwitness-audio", "earwitness-video"):
            (self.fake / u).touch()
        begin = time.time() - 754
        for kind in ("audio", "video"):
            threading.Thread(target=self.serve, args=(folder / f"{kind}.sock", kind, begin), daemon=True).start()

    def serve(self, path, kind, begin):
        server = socket.socket(socket.AF_UNIX)
        server.bind(str(path))
        server.listen()
        n = 0
        while True:
            with server.accept()[0] as c:
                c.makefile("r").readline()
                n += 1
                ms = int((time.time() - begin) * 1000)
                def track(name, peak, device, size):
                    return {"track": name, "part": 1, "recorded_ms": ms, "bytes": size, "peak_db": peak, "device": device,
                            "samples_added": 0, "samples_dropped": 0}
                if kind == "audio":
                    you = -14 - (n * 7 % 11) * 2 if n % 40 < 18 else -58
                    them = -12 - (n * 5 % 13) * 2 if n % 40 >= 20 else -60
                    tracks = [track("mic", you, "Headset microphone", 9_000_000), track("remote", them, "Headset", 11_000_000)]
                    warnings = ["remote: silent for 75 s"]
                else:
                    tracks, warnings = [track("screen", None, None, 96_000_000)], []
                c.sendall(json.dumps({"reply": "status", "tracks": tracks, "mic_muted": False, "warnings": warnings}).encode() + b"\n")

    def shoot(self):
        (self.root / "shots/steps.json").write_text(json.dumps(SCENARIOS[self.name]))
        log = open(self.root / "log", "w")
        shell = "dbus-daemon --session --nofork --nopidfile --address=\"$DBUS_SYSTEM_BUS_ADDRESS\" & bus=$!; sleep 0.5; " \
            "gnome-shell --headless --no-x11 --virtual-monitor 1400x900 --wayland-display ew-shots >\"$HOME/shell.log\" 2>&1 & pid=$!; " \
            "i=0; while [ ! -S \"$XDG_RUNTIME_DIR/ew-shots\" ] && [ $i -lt 150 ]; do sleep 0.2; i=$((i+1)); done; " \
            "WAYLAND_DISPLAY=ew-shots GDK_BACKEND=wayland earwitness; kill $pid $bus"
        p = subprocess.Popen(["dbus-run-session", "--", "sh", "-c", shell], env=self.env, stdout=log, stderr=log, start_new_session=True)
        try:
            p.wait(300)
        finally:
            try:
                os.killpg(p.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
        for picture in (self.root / "shots").glob("*.png"):
            shutil.copy(picture, self.out / picture.name)
        print("\n".join(line for line in (self.root / "log").read_text().splitlines() if line.startswith("page: ") or "panicked" in line))


def main():
    out = Path(sys.argv[1]).resolve()
    out.mkdir(parents=True, exist_ok=True)
    for name in sys.argv[2:] or SCENARIOS:
        rig = Rig(out, name)
        if name not in ("empty", "damaged"):
            rig.demo()
        if name in ("full", "play"):
            rig.media()
        if name == "full":
            # A server is set up, but nobody answers there.
            env = rig.home / "model.env"
            env.write_text("LOCAL_LLM_BASE_URL=http://127.0.0.1:9/v1\nLOCAL_LLM_MODEL=demo\n")
            env.chmod(0o600)
            (rig.data / "settings.json").write_text(json.dumps({"notes_env_file": str(env)}))
        if name == "damaged":
            rig.data.mkdir(parents=True, mode=0o700)
            (rig.data / "earwitness.db").write_bytes(b"this is not a database" * 500)
        if name in ("live", "cut-off"):
            rig.recording(name == "live")
        rig.shoot()
        made = len(list((rig.root / "shots").glob("*.png")))
        wanted = sum(1 for s in SCENARIOS[name] if s["name"])
        print(f"{name}: {made} of {wanted} pictures")
        if not os.environ.get("KEEP"):
            shutil.rmtree(rig.root, ignore_errors=True)


if __name__ == "__main__":
    main()
