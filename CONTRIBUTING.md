# Contributing

Read [docs/DESIGN.md](docs/DESIGN.md) first. By contributing you agree that your work is under Apache-2.0.

## Report a bug

Open an issue with your system, the output of `earwitness-cli doctor`, and the steps. Remove user names, device names,
paths and meeting titles first, and never attach real recordings or transcripts. Security problems do not go into
issues: see [SECURITY.md](SECURITY.md).

## Set up

You need Rust 1.92 or later, Node.js 22.12 or later, Python 3 and, for the licence check,
[cargo-deny](https://github.com/EmbarkStudios/cargo-deny).


```
./install.sh --dry-run                       # names the packages you need
ln -s ../../scripts/pre-commit .git/hooks/pre-commit
scripts/fetch-sherpa.sh                      # once; needed to build ew-planner
npm --prefix app/ui ci && npm --prefix app/ui run build    # needed to build the app
```

## Check before a pull request

`scripts/check.sh` runs what CI runs, for the system it is started on, and says what it skipped. Use it when CI does not
run. The single commands:

```
cargo fmt --all --check
cargo clippy --workspace --exclude media-window --all-targets --locked -- -D warnings
cargo test --workspace --exclude media-window --locked
npm --prefix app/ui run typecheck && npm --prefix app/ui run lint && npm --prefix app/ui test
npm --prefix app/ui run licences
cargo deny check
python3 -m unittest discover -s tests
python3 scripts/scan.py --tree
```

`cargo build` alone leaves out the app. Builds are heavy: `CARGO_BUILD_JOBS=2` lowers the load. The scripts in
`tests/e2e` change sound devices or need the models; read their first lines before running one.
On macOS, `tests/e2e/mac_speech.py` takes speech made with `say` through the installed programs and changes nothing.
`tests/e2e/integration.py --private-sound` goes the whole way with the installed programs and systemd, on a sound
server of its own, so that the devices you use are left alone. `capture_mic.py` always does so, and `capture_audio.py`
with `EW_PRIVATE_SOUND=1`.

## Rules

- Small changes, with a test. For a bug, a test that fails first.
- No unsafe code. New dependencies only if needed, with an allowed licence (`deny.toml`); then run
  `scripts/third_party.py`.
- Never commit recordings, transcripts, keys, model files, personal names, host names, addresses or home paths. Use
  made-up data in tests and pictures. The pre-commit hook catches common shapes only.
- Product names are in `crates/ew-types/src/brand.rs` and nowhere else.
