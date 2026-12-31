"""THIRD_PARTY.md names every crate that the programs are built from."""

import importlib.util
import os
import shutil
import subprocess
import unittest
from pathlib import Path
from unittest import mock

REPO = Path(__file__).resolve().parent.parent


@unittest.skipUnless(shutil.which("cargo"), "needs cargo")
class ThirdParty(unittest.TestCase):
    def test_every_crate_is_listed(self):
        spec = importlib.util.spec_from_file_location("third_party", REPO / "scripts/third_party.py")
        script = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(script)
        try:
            # What is not on this computer yet is not downloaded for a test.
            with mock.patch.dict(os.environ, CARGO_NET_OFFLINE="true"):
                crates = script.cargo_packages()
        except subprocess.CalledProcessError as e:
            # CI has fetched the crates and must not pass by skipping.
            if os.environ.get("EW_REQUIRE_CRATES"):
                raise AssertionError(e.stderr) from e
            self.skipTest(f"cargo tree: {e.stderr.strip().splitlines()[-1]}")
        listed = (REPO / "THIRD_PARTY.md").read_text()
        missing = [f"{n} {v}" for n, v in sorted(crates) if f"| {n} | {v} |" not in listed]
        self.assertEqual(missing, [], "run scripts/third_party.py")


if __name__ == "__main__":
    unittest.main()
