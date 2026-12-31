"""install.sh, uninstall.sh and install-macos.sh against a throwaway prefix, with stand-ins for the programs and systemctl."""

import os
import plistlib
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
PROGRAMS = ["earwitness", "earwitness-cli", "ew-recorder", "ew-planner", "ew-worker", "ew-notes"]


@unittest.skipUnless(os.uname().sysname == "Linux", "the installer is for Linux")
class Install(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        root = Path(self.tmp.name)
        self.prefix = root / "home" / ".local"
        release = root / "target/release"
        release.mkdir(parents=True)
        for name in PROGRAMS:
            (release / name).write_text("#!/bin/sh\n")
            (release / name).chmod(0o755)
        tools = root / "tools"
        tools.mkdir()
        # Says "not recording" unless the file "recording" is there.
        (tools / "systemctl").write_text(
            '#!/bin/sh\ncase "$*" in *is-active*) test -e "$(dirname "$0")/recording" ;; esac\n')
        (tools / "systemctl").chmod(0o755)
        self.recording = tools / "recording"
        # Settings of the desktop go to a file of this test. Without a bus the real ones cannot be reached at all.
        self.settings = root / "config/glib-2.0/settings/keyfile"
        self.env = dict(os.environ, HOME=str(root / "home"), CARGO_TARGET_DIR=str(root / "target"),
                        PATH=f"{tools}:{os.environ['PATH']}", GSETTINGS_BACKEND="keyfile",
                        XDG_CONFIG_HOME=str(root / "config"), DBUS_SESSION_BUS_ADDRESS="unix:path=/nonexistent")
        # A meeting of the user, where the program keeps them.
        self.meeting = self.prefix / "share/earwitness/meetings/1/parts/001/mic.flac"
        self.meeting.parent.mkdir(parents=True)
        self.meeting.write_text("sound")

    def tearDown(self):
        self.tmp.cleanup()

    def script(self, name, *args):
        return subprocess.run([str(REPO / name), *args], env=self.env, capture_output=True, text=True)

    def install(self, *args):
        return self.script("install.sh", "--no-build", *args)

    def files(self):
        return sorted(str(p.relative_to(self.prefix)) for p in self.prefix.rglob("*") if not p.is_dir() and p.name != "mimeinfo.cache")  # the desktop's own

    def test_a_dry_run_changes_nothing(self):
        before = self.files()
        for script in (self.install("--dry-run"), self.script("uninstall.sh", "--dry-run")):
            self.assertEqual(script.returncode, 0, script.stderr)
        self.assertEqual(self.files(), before)
        self.install()
        installed = self.files()
        self.script("uninstall.sh", "--dry-run")
        self.assertEqual(self.files(), installed)

    def test_install_twice_then_uninstall_leaves_the_recordings_and_foreign_files(self):
        for _ in range(2):
            done = self.install()
            self.assertEqual(done.returncode, 0, done.stderr)
        cli = self.prefix / "bin/earwitness-cli"
        self.assertEqual(os.readlink(cli), str(self.prefix / "lib/earwitness/earwitness-cli"))
        entry = (self.prefix / "share/applications/earwitness.desktop").read_text()
        self.assertIn(f'Exec="{self.prefix}/lib/earwitness/earwitness"', entry)
        foreign = self.prefix / "lib/earwitness/notes.txt"
        foreign.write_text("mine")
        done = self.script("uninstall.sh")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.files(), ["lib/earwitness/notes.txt",
                                        "share/earwitness/meetings/1/parts/001/mic.flac"])
        self.assertEqual(self.meeting.read_text(), "sound")

    def test_a_program_of_the_same_name_is_not_replaced_or_removed(self):
        other = self.prefix / "bin/earwitness"
        other.parent.mkdir(parents=True)
        other.write_text("another program")
        self.assertNotEqual(self.install().returncode, 0)
        self.assertFalse((self.prefix / "lib").exists())
        self.assertEqual(self.script("uninstall.sh").returncode, 0)
        self.assertEqual(other.read_text(), "another program")

    def test_nothing_changes_while_a_meeting_is_recorded(self):
        self.install()
        installed = self.files()
        self.recording.touch()
        for done in (self.install(), self.script("uninstall.sh")):
            self.assertNotEqual(done.returncode, 0)
            self.assertIn("being recorded", done.stderr)
        self.assertEqual(self.files(), installed)

    def test_a_relative_or_odd_prefix_is_refused(self):
        for prefix in ["local", "/tmp/a$b", '/tmp/a"b']:
            with self.subTest(prefix):
                self.assertNotEqual(self.install("--prefix", prefix).returncode, 0)

    KEYS = "org.gnome.settings-daemon.plugins.media-keys"
    ALL = "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings"
    OURS = f"{ALL}/earwitness-mute/"

    def gsettings(self, *args):
        done = subprocess.run(["gsettings", *args], env=self.env, capture_output=True, text=True)
        self.assertEqual(done.returncode, 0, done.stderr)
        return done.stdout.strip()

    def shortcut(self, path):
        return [self.gsettings("get", f"{self.KEYS}.custom-keybinding:{path}", k) for k in ("command", "binding")]

    def need_gnome(self):
        if not shutil.which("gsettings") or self.KEYS not in subprocess.run(
                ["gsettings", "list-schemas"], capture_output=True, text=True).stdout.split():
            self.skipTest("needs the settings schemas of GNOME")

    def other_shortcut(self):
        path = f"{self.ALL}/custom0/"
        for key, value in (("name", "Terminal"), ("command", "xterm"), ("binding", "<Control><Alt>y")):
            self.gsettings("set", f"{self.KEYS}.custom-keybinding:{path}", key, value)
        self.gsettings("set", self.KEYS, "custom-keybindings", f"['{path}']")
        return path

    def test_the_mute_key_is_added_beside_other_shortcuts_and_removed_again(self):
        self.need_gnome()
        other = self.other_shortcut()
        before = self.settings.read_text()
        preview = self.install("--dry-run", "--mute-key", "<Super><Shift>m")
        self.assertEqual(preview.returncode, 0, preview.stderr)
        self.assertIn("binding '<Super><Shift>m'", preview.stdout)
        # Without the flag nothing is set.
        self.install()
        self.assertEqual(self.settings.read_text(), before)
        for key in ("<Super><Shift>m", "<Super><Shift>m", "F9"):
            done = self.install("--mute-key", key)
            self.assertEqual(done.returncode, 0, done.stderr)
            command = f"'\"{self.prefix}/lib/earwitness/earwitness-cli\" record mute --toggle --notify'"
            self.assertEqual(self.shortcut(self.OURS), [command, f"'{key}'"])
            self.assertEqual(self.gsettings("get", self.KEYS, "custom-keybindings"), f"['{other}', '{self.OURS}']")
        # An update keeps it.
        self.install()
        self.assertEqual(self.shortcut(self.OURS)[1], "'F9'")
        self.assertIn("would run: gsettings", self.script("uninstall.sh", "--dry-run").stdout)
        self.assertEqual(self.shortcut(self.OURS)[1], "'F9'")
        self.assertEqual(self.script("uninstall.sh").returncode, 0)
        # The file keeps the empty heading of a group whose values are gone.
        values = [[x for x in text.splitlines() if "=" in x] for text in (self.settings.read_text(), before)]
        self.assertEqual(*values)

    def test_the_only_shortcut_leaves_nothing_behind(self):
        self.need_gnome()
        self.assertEqual(self.install("--mute-key", "<Super>F9").returncode, 0)
        self.assertEqual(self.script("uninstall.sh").returncode, 0)
        self.assertEqual(self.gsettings("get", self.KEYS, "custom-keybindings"), "@as []")
        self.assertEqual(self.shortcut(self.OURS), ["''", "''"])

    def test_a_shortcut_that_stays_is_told(self):
        self.need_gnome()
        self.assertEqual(self.install("--mute-key", "<Super>F9").returncode, 0)
        self.assertNotIn("kept the shortcut", self.script("uninstall.sh", "--dry-run").stderr)
        # Reads, but writes nothing and does not say so.
        stuck = Path(self.tmp.name) / "tools/gsettings"
        stuck.write_text(f'#!/bin/sh\n[ "$1" = get ] || exit 0\nexec {shutil.which("gsettings")} "$@"\n')
        stuck.chmod(0o755)
        done = self.script("uninstall.sh")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn("kept the shortcut", done.stderr)
        self.assertFalse((self.prefix / "bin/earwitness-cli").exists())
        stuck.unlink()
        self.install()
        done = self.script("uninstall.sh")
        self.assertNotIn("kept the shortcut", done.stderr)

    def test_a_key_in_use_or_a_shortcut_of_somebody_else_is_refused(self):
        self.need_gnome()
        self.other_shortcut()
        self.gsettings("set", "org.gnome.desktop.wm.keybindings", "close", "['<Alt>F4', '<Shift><Super>q']")
        before = self.settings.read_text()
        # The same keys as above, written differently, and what is no key.
        for key in ("<Alt><Primary>Y", "<Super><Shift>Q", "<alt>F4", "<Alt>F4", "m", "<Super>m'", "<Super>", ""):
            with self.subTest(key):
                for more in ([], ["--dry-run"]):
                    self.assertNotEqual(self.install("--mute-key", key, *more).returncode, 0)
        self.assertFalse((self.prefix / "bin").exists())
        self.assertEqual(self.settings.read_text(), before)
        self.gsettings("set", f"{self.KEYS}.custom-keybinding:{self.OURS}", "command", "mine")
        self.assertIn("did not set", self.install("--mute-key", "F9").stderr)
        self.assertEqual(self.script("uninstall.sh").returncode, 0)
        self.assertEqual(self.shortcut(self.OURS)[0], "'mine'")


@unittest.skipIf(os.uname().sysname == "Darwin", "would find the real tools of the Mac")
class InstallMac(unittest.TestCase):
    """install-macos.sh with stand-ins for the tools of macOS. It shows the logic, not that macOS likes the app."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = root = Path(self.tmp.name)
        self.home = root / "home"
        self.home.mkdir()
        release = root / "target/release"
        release.mkdir(parents=True)
        for name in PROGRAMS:
            (release / name).write_text(f"#!/bin/sh\n# {name}\n")
            (release / name).chmod(0o755)
        self.tools = root / "tools"
        self.tools.mkdir()
        self.tool("uname", 'case "$1" in -m) echo arm64 ;; *) echo Darwin ;; esac')
        self.tool("sw_vers", "echo 15.3")
        self.tool("ps", 'cat "$(dirname "$0")/running" 2>/dev/null || true')
        self.tool("plutil", "exit 0")
        self.tool("sips", 'for last; do :; done; echo png >"$last"')
        self.tool("iconutil", 'for last; do :; done; echo icns >"$last"')
        self.tool("codesign", f'echo "$*" >>"{root}/signed"; test ! -e "{root}/bad-certificate"')
        self.app = self.home / "Applications/Earwitness.app"
        self.link = self.home / ".local/bin/earwitness-cli"
        self.env = dict(os.environ, HOME=str(self.home), CARGO_TARGET_DIR=str(root / "target"),
                        PATH=f"{self.tools}:/usr/bin:/bin")

    def tearDown(self):
        self.tmp.cleanup()

    def tool(self, name, script):
        (self.tools / name).write_text(f"#!/bin/sh\n{script}\n")
        (self.tools / name).chmod(0o755)

    def run_it(self, *args):
        return subprocess.run([str(REPO / "install-macos.sh"), "--no-build", *args], env=self.env,
                              capture_output=True, text=True)

    def files(self):
        return sorted(str(p.relative_to(self.home)) for p in self.home.rglob("*") if not p.is_dir())

    def test_install_twice_then_uninstall(self):
        data = self.home / "Library/Application Support/Earwitness/meetings/1/journal.jsonl"
        data.parent.mkdir(parents=True)
        data.write_text("{}")
        for _ in range(2):
            done = self.run_it("--sign", "My Certificate")
            self.assertEqual(done.returncode, 0, done.stderr)
        inside = [f"Applications/Earwitness.app/Contents/{f}" for f in
                  ["Info.plist", "Resources/icon.icns", *(f"MacOS/{p}" for p in PROGRAMS)]]
        kept = "Library/Application Support/Earwitness/meetings/1/journal.jsonl"
        self.assertEqual(self.files(), sorted([*inside, kept, ".local/bin/earwitness-cli"]))
        self.assertEqual(os.readlink(self.link), str(self.app / "Contents/MacOS/earwitness-cli"))
        with open(self.app / "Contents/Info.plist", "rb") as f:
            info = plistlib.load(f)
        self.assertEqual(info["CFBundleExecutable"], "earwitness")
        self.assertRegex(info["CFBundleVersion"], r"^\d+\.\d+\.\d+$")
        self.assertTrue(info["NSMicrophoneUsageDescription"])
        signed = (self.root / "signed").read_text().splitlines()
        self.assertTrue(all("--sign My Certificate" in line for line in signed if "--force" in line))
        self.assertTrue(signed[-1].startswith("--verify"))
        done = self.run_it("--uninstall")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.files(), [kept])

    def test_a_dry_run_changes_nothing(self):
        for args in (["--dry-run"], ["--dry-run", "--uninstall"]):
            self.assertEqual(self.run_it(*args).returncode, 0)
        self.assertEqual(self.files(), [])

    def test_a_failure_keeps_the_old_app(self):
        self.run_it()
        before = self.files()
        (self.root / "bad-certificate").touch()
        self.assertNotEqual(self.run_it().returncode, 0)
        self.assertEqual(self.files(), before)

    def test_nothing_changes_while_it_runs(self):
        self.run_it()
        before = self.files()
        (self.tools / "running").write_text(f"/sbin/launchd\n{self.app}/Contents/MacOS/ew-recorder audio\n")
        for args in ([], ["--uninstall"]):
            done = self.run_it(*args)
            self.assertNotEqual(done.returncode, 0)
            self.assertIn("is running", done.stderr)
        self.assertEqual(self.files(), before)

    def test_what_is_not_ours_stays(self):
        self.link.parent.mkdir(parents=True)
        self.link.write_text("another program")
        for args in ([], ["--uninstall"]):
            self.assertNotEqual(self.run_it(*args).returncode, 0)
        self.link.unlink()
        (self.app / "Contents").mkdir(parents=True)
        (self.app / "Contents/Info.plist").write_text("<string>com.example.other</string>")
        before = self.files()
        for args in ([], ["--uninstall"]):
            self.assertNotEqual(self.run_it(*args).returncode, 0)
        self.assertEqual(self.files(), before)

    def test_the_linux_uninstaller_names_the_one_for_the_mac(self):
        done = subprocess.run([str(REPO / "uninstall.sh")], env=self.env, capture_output=True, text=True)
        self.assertNotEqual(done.returncode, 0)
        self.assertIn("install-macos.sh --uninstall", done.stderr)

    def test_an_old_system_or_processor_is_refused(self):
        self.tool("sw_vers", "echo 14.7")
        self.assertIn("macOS 15", self.run_it().stdout)
        self.assertEqual(self.files(), [])


if __name__ == "__main__":
    unittest.main()
