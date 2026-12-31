#!/usr/bin/env python3
"""Find secrets, personal data and files that must never be committed.

usage: scan.py [--staged | --tree | --history]

--staged   what the next commit would contain (the default; used by the pre-commit hook)
--tree     every file that Git tracks or would add
--history  every version of every file in every commit, and the commit messages

Prints place and rule, never the text that matched. Exit 1 if anything was found. A line that holds the words
"scan:allow" is not reported. It finds known shapes only: it cannot know a person's name or what is confidential.
"""

import ipaddress
import re
import subprocess
import sys

# Home directory names that stand for "somebody".
PLACEHOLDERS = {"user", "username", "you", "me", "name", "example", "runner"}
# Private addresses that tests and documents use as examples.
EXAMPLE_ADDRESSES = {"10.0.0.1", "10.0.0.2", "10.1.2.3", "192.168.0.1", "192.168.1.1", "172.16.0.1", "172.31.255.255",
                     "10.255.255.255", "100.64.0.1"}
EXAMPLE_DOMAINS = ("example.com", "example.org", "example.net", ".invalid", ".test", "users.noreply.github.com")

SECRETS = {
    "private key": r"-----BEGIN [A-Z ]*PRIVATE KEY( BLOCK)?-----",
    "AWS key": r"\b(AKIA|ASIA)[0-9A-Z]{16}\b",
    "GitHub token": r"\b(gh[pousr]_[A-Za-z0-9]{36,}|github_pat_[A-Za-z0-9_]{40,})",
    "model API key": r"\bsk-(ant-|proj-)?[A-Za-z0-9_-]{32,}",
    "Hugging Face token": r"\bhf_[A-Za-z0-9]{30,}",
    "Slack token": r"\bxox[abprs]-[A-Za-z0-9-]{10,}",
    "Google API key": r"\bAIza[0-9A-Za-z_-]{35}",
    "signed token": r"\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}",
    "password in address": r"\b[a-z][a-z0-9+.-]*://[^/\s:@'\"]+:[^/\s@'\"{}$<>]{3,}@",
    "quoted secret": r"(?i)(api[_-]?key|secret|passw(or)?d|token)[\"']?\s*[:=]\s*[\"'][A-Za-z0-9+/_=-]{16,}[\"']",
    "server key": r"LOCAL_LLM_API_KEY=[\"']?(?=[A-Za-z0-9+/_=-]*\d)[A-Za-z0-9+/_=-]{8,}",
}
HOME = re.compile(r"/(?:home|Users)/([A-Za-z0-9._-]+)")
ADDRESS = re.compile(r"(?<![\d.])(\d{1,3}(?:\.\d{1,3}){3})(?![\d.]*\d)")
EMAIL = re.compile(r"\b[A-Za-z0-9._%+-]+@([A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,})\b")
# Recordings, databases, model weights and key files.
FORBIDDEN = re.compile(
    r"(^|/)(\.env|id_rsa|id_ed25519)$|\.(env|pem|key|p12|pfx|db|db-wal|db-shm|sqlite|flac|wav|mp3|mp4|ogg|opus|m4a|webm|"
    r"mkv|gguf|safetensors|onnx|bin)$"
)
SECRETS = {rule: re.compile(pattern) for rule, pattern in SECRETS.items()}


def private(text):
    try:
        ip = ipaddress.IPv4Address(text)
    except ValueError:
        return False
    nets = ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "100.64.0.0/10")
    return text not in EXAMPLE_ADDRESSES and any(ip in ipaddress.IPv4Network(n) for n in nets) \
        and not text.endswith((".0", ".255"))


def rules(line):
    if "scan:allow" in line:
        return
    for rule, pattern in SECRETS.items():
        if pattern.search(line):
            yield rule
    if any(m.group(1).rstrip(".").lower() not in PLACEHOLDERS for m in HOME.finditer(line)):
        yield "home directory path"
    if any(private(m.group(1)) for m in ADDRESS.finditer(line)):
        yield "private network address"
    if any(not m.group(1).lower().endswith(EXAMPLE_DOMAINS) for m in EMAIL.finditer(line)):
        yield "email address"


def check(where, path, data):
    """What is wrong with one file."""
    found = []
    if path and FORBIDDEN.search(path):
        found.append(f"{where}: this kind of file is never committed")
    # Pictures and other binary files are not read.
    if data is None or b"\0" in data[:8192]:
        return found
    for number, line in enumerate(data.decode("utf-8", "replace").splitlines(), 1):
        found += [f"{where}:{number}: {rule}" for rule in rules(line)]
    return found


def git(*args, stdin=None):
    return subprocess.run(["git", *args], input=stdin, capture_output=True, check=True).stdout


def names(*args):
    return [n.decode("utf-8", "surrogateescape") for n in git(*args).split(b"\0") if n]


def staged():
    for path in names("diff", "--cached", "--name-only", "--diff-filter=ACMRT", "-z"):
        yield path, path, git("cat-file", "blob", f":{path}")


def tree():
    for path in sorted(set(names("ls-files", "-z", "--cached", "--others", "--exclude-standard"))):
        try:
            with open(path, "rb") as file:
                yield path, path, file.read()
        except (FileNotFoundError, IsADirectoryError):
            pass


def history():
    """Every object once. A file is shown with the start of its blob id, a commit with its own."""
    listed = git("rev-list", "--all", "--objects").decode("utf-8", "surrogateescape").splitlines()
    paths = dict(line.split(" ", 1) if " " in line else (line, "") for line in listed)
    out = git("cat-file", "--batch", stdin="".join(f"{i}\n" for i in paths).encode())
    at = 0
    while at < len(out):
        end = out.index(b"\n", at)
        ident, kind, size = out[at:end].decode().split()
        data = out[end + 1:end + 1 + int(size)]
        at = end + 2 + int(size)
        if kind == "blob":
            yield f"{paths[ident]}@{ident[:10]}", paths[ident], data
        elif kind == "commit":
            # The message only: author and committer are on purpose in every commit.
            yield f"commit {ident[:10]}", "", data.partition(b"\n\n")[2]


def main(argv):
    modes = {"--staged": staged, "--tree": tree, "--history": history}
    mode = argv[0] if argv else "--staged"
    if len(argv) > 1 or mode not in modes:
        print(__doc__, file=sys.stderr)
        return 2
    import os
    os.chdir(git("rev-parse", "--show-toplevel").decode().rstrip("\n"))
    found = [problem for item in modes[mode]() for problem in check(*item)]
    for problem in found:
        print(problem, file=sys.stderr)
    if found:
        print(f"{len(found)} problem(s). Remove them; for a false alarm, put scan:allow on the line.", file=sys.stderr)
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
