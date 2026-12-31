"""The pre-commit hook, run by a real `git commit` in a throwaway repository."""

import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent.parent / "scripts"

# Put together here, so that this file does not set the scan off.
BAD = {
    "private key": "-----BEGIN OPENSSH " + "PRIVATE KEY-----",
    "AWS key": "AKIA" + "A1B2C3D4E5F6G7H8",
    "GitHub token": "ghp_" + "a1" * 20,
    "model API key": "sk-" + "a1" * 24,
    "quoted secret": "password = " + '"' + "a1b2c3d4" * 3 + '"',
    "server key": "LOCAL_LLM_API_KEY=" + "a1b2c3d4e5f6",
    "home directory path": "see /home/" + "jdoe/notes",
    "private network address": "http://192.168." + "7.23:8000/v1",
    "email address": "write to jane@" + "corp.io",
}
GOOD = [
    "/home/user/meetings and /Users/you/x",
    "http://192.168.1.1:8000 and http://127.0.0.1:8000",
    "LOCAL_LLM_API_KEY=<your key>",
    "mail someone@example.com",
    "/home/" + "jdoe  # scan:allow",
    "version 10.0.1 of a thing",
]


class Hook(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.repo = Path(self.tmp.name)
        self.env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
        self.env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1", GIT_AUTHOR_NAME="t",
                        GIT_AUTHOR_EMAIL="t@example.com", GIT_COMMITTER_NAME="t",
                        GIT_COMMITTER_EMAIL="t@example.com")
        self.git("init", "-q")
        (self.repo / "scripts").mkdir()
        shutil.copy(SCRIPTS / "scan.py", self.repo / "scripts")
        hook = self.repo / ".git/hooks/pre-commit"
        hook.parent.mkdir(exist_ok=True)
        shutil.copy(SCRIPTS / "pre-commit", hook)

    def tearDown(self):
        self.tmp.cleanup()

    def git(self, *args):
        return subprocess.run(["git", *args], cwd=self.repo, env=self.env, capture_output=True, text=True)

    def commit(self, name, text):
        (self.repo / name).write_text(text + "\n")
        self.git("add", "-f", name)
        return self.git("commit", "-q", "-m", "x")

    def test_each_kind_is_refused_and_not_printed(self):
        for rule, text in BAD.items():
            with self.subTest(rule):
                done = self.commit("a.txt", text)
                self.assertNotEqual(done.returncode, 0)
                self.assertIn(f"a.txt:1: {rule}", done.stderr)
                self.assertNotIn(text, done.stderr)

    def test_harmless_lines_are_committed(self):
        done = self.commit("a.txt", "\n".join(GOOD))
        self.assertEqual(done.returncode, 0, done.stderr)

    def test_recordings_and_env_files_are_refused(self):
        for name in ["call.flac", ".env", "server.pem", "earwitness.db"]:
            with self.subTest(name):
                done = self.commit(name, "x")
                self.assertNotEqual(done.returncode, 0)
                self.assertIn("never committed", done.stderr)
                self.git("rm", "-q", "--cached", "-f", name)

    def test_what_is_staged_counts_not_what_is_in_the_file_now(self):
        (self.repo / "a.txt").write_text(BAD["AWS key"])
        self.git("add", "a.txt")
        (self.repo / "a.txt").write_text("clean")
        self.assertNotEqual(self.git("commit", "-q", "-m", "x").returncode, 0)

    def test_history_finds_what_was_removed_later(self):
        (self.repo / "a.txt").write_text(BAD["AWS key"])
        self.git("add", "a.txt")
        self.git("commit", "-q", "--no-verify", "-m", "x")
        self.commit("a.txt", "clean")
        scan = [shutil.which("python3"), "-I", "scripts/scan.py"]
        tree = subprocess.run([*scan, "--tree"], cwd=self.repo, env=self.env, capture_output=True, text=True)
        self.assertEqual(tree.returncode, 0, tree.stderr)
        past = subprocess.run([*scan, "--history"], cwd=self.repo, env=self.env, capture_output=True, text=True)
        self.assertEqual(past.returncode, 1, past.stderr)
        self.assertIn("AWS key", past.stderr)


if __name__ == "__main__":
    unittest.main()
