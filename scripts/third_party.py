#!/usr/bin/env python3
"""Write THIRD_PARTY.md from Cargo.lock, app/ui/package-lock.json and crates/ew-models/files.toml.

usage: scripts/third_party.py      (needs cargo; run it after a change of dependencies or models)
"""

import json
import re
import subprocess
import tomllib
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
PROGRAMS = ["earwitness-app", "earwitness-cli", "ew-recorder", "ew-planner", "ew-worker", "ew-notes"]
TARGETS = ["x86_64-unknown-linux-gnu", "aarch64-apple-darwin"]

# Code that no package manager lists. Kept by hand.
NATIVE = """\
## Native code built into the programs

| What | Where it comes from | Licence | In |
|---|---|---|---|
| whisper.cpp with ggml | source inside the `whisper-rs-sys` crate | MIT | ew-worker |
| SQLite | source inside the `libsqlite3-sys` crate | public domain | CLI, app |
| sherpa-onnx | prebuilt archive, `scripts/fetch-sherpa.sh` | Apache-2.0 | ew-planner |
| ONNX Runtime | in the same archive | MIT | ew-planner |
| kaldi-native-fbank, kaldi-native-io, kaldi-hmm-gmm, kaldi-decoder, kaldifst, OpenFst | in the same archive | Apache-2.0 | ew-planner |
| SentencePiece | in the same archive | Apache-2.0 | ew-planner |
| KISS FFT | in the same archive | BSD-3-Clause | ew-planner |
| utf8proc | in the same archive | MIT | ew-planner |

The licences of the parts of the archive are those that their projects state; they were not checked against the
exact versions that sherpa-onnx built. Check them before giving out built programs.

## System libraries and programs, used but not included

GStreamer and its plugins (LGPL; the x264 encoder in the "ugly" set is GPL-2.0-or-later), WebKitGTK and GTK (LGPL and
others), libayatana-appindicator (LGPL/GPL), PipeWire or PulseAudio, the Vulkan loader and your GPU driver, curl.
They come from your distribution. No package made from this repository may bundle x264 or GStreamer (docs/DESIGN.md).
"""


def cargo_packages():
    found = {}
    for target in TARGETS:
        args = ["cargo", "tree", "--locked", "--target", target, "-e", "normal", "--prefix", "none", "-f",
                "{p}|{l}|{r}"]
        for program in PROGRAMS:
            args += ["-p", program]
        for line in subprocess.run(args, cwd=REPO, check=True, capture_output=True, text=True).stdout.splitlines():
            if not line:
                continue
            package, licence, home = line.removesuffix(" (*)").split("|")
            name, version = package.split()[:2]
            # Our own crates have a path after the version.
            if "(/" not in package:
                found[(name, version.lstrip("v"))] = (licence or "see the crate", home)
    return found


def main():
    out = ["# Third-party software and models", "",
           "Made by `scripts/third_party.py`; do not edit by hand. Earwitness itself is Apache-2.0 (LICENSE).",
           "This lists names and licences, not the licence texts. Who gives out built programs must add the texts.",
           "", "## Models (downloaded by you, never part of this repository)", "",
           "| Model | For | Licence | Download | Page |", "|---|---|---|---|---|"]
    models = tomllib.loads((REPO / "crates/ew-models/files.toml").read_text())["model"]
    for model in models:
        size = sum(f["bytes"] for f in model["file"])
        size = f"{size / 1e9:.1f} GB" if size >= 1e9 else f"{size / 1e6:.1f} MB"
        out.append(f"| {model['name']} | {model['purpose']} | {model['licence']} | {size} | {model['page']} |")
    out += ["", NATIVE]

    lock = json.loads((REPO / "app/ui/package-lock.json").read_text())["packages"]
    out += ["## npm packages in the app's page", "", "| Package | Version | Licence |", "|---|---|---|"]
    for path, package in sorted(lock.items()):
        if path and not package.get("dev"):
            out.append(f"| {re.sub(r'^.*node_modules/', '', path)} | {package['version']} | {package['license']} |")

    crates = cargo_packages()
    out += ["", f"## Rust crates in the programs ({len(crates)}, Linux and macOS together)", "",
            "Crates used only while building are not listed; `cargo deny check` covers them too.", "",
            "| Crate | Version | Licence |", "|---|---|---|"]
    out += [f"| {name} | {version} | {licence} |" for (name, version), (licence, _) in sorted(crates.items())]
    (REPO / "THIRD_PARTY.md").write_text("\n".join(out) + "\n")


if __name__ == "__main__":
    main()
