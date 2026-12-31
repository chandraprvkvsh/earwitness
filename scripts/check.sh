#!/usr/bin/env bash
# What CI runs (.github/workflows/ci.yml), on this computer, for this system. Goes on after a failure and says at the
# end what failed and what was skipped. Needs what CONTRIBUTING.md, "Set up", names.
set -uo pipefail
cd "$(dirname "$0")/.." || exit 1

failed=()
skipped=()
step() {
  local name=$1
  shift
  printf '\n== %s\n' "$name"
  "$@" || failed+=("$name")
}
skip() { skipped+=("$1: $2"); }
have() { command -v "$1" >/dev/null 2>&1; }
page() { npm --prefix app/ui run "$@"; }

step "secrets and personal data in the files" python3 -I scripts/scan.py --tree
step "secrets and personal data in the history" python3 -I scripts/scan.py --history
step "tests of the scan and the installer" python3 -m unittest discover -s tests

if have cargo-deny; then
  step "licences and advisories of the crates" cargo deny check
else
  skip "licences and advisories of the crates" "cargo-deny is not installed"
fi

# The page first: the app has it compiled in.
if have npm && [ -d app/ui/node_modules ]; then
  for script in licences typecheck lint test build; do
    step "page: $script" page "$script"
  done
else
  skip "page" "run \`npm --prefix app/ui ci\` first"
fi

if have cargo; then
  step "sherpa library" scripts/fetch-sherpa.sh
  step "format" cargo fmt --all --check
  step "clippy" cargo clippy --workspace --exclude media-window --all-targets --locked -- -D warnings
  step "Rust tests" cargo test --workspace --exclude media-window --locked
  if [ "$(uname -s)" = Darwin ]; then
    step "GPU build" cargo build -p ew-worker --features metal --locked
    skip "Linux job" "run this script on Linux too"
  else
    step "GPU build" cargo build -p ew-worker --features vulkan --locked
    skip "macOS job" "run this script on a Mac too"
  fi
else
  failed+=("Rust: cargo is not on PATH")
fi

printf '\n'
[ ${#skipped[@]} -eq 0 ] || printf 'skipped: %s\n' "${skipped[@]}"
if [ ${#failed[@]} -gt 0 ]; then
  printf 'FAILED: %s\n' "${failed[@]}"
  exit 1
fi
echo "All checks that ran passed."
