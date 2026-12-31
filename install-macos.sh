#!/usr/bin/env bash
# Build Earwitness from this checkout as an app for the current user of a Mac with Apple Silicon. No sudo.
# The data directory with recordings and models is never touched.
#
# usage: ./install-macos.sh [--dry-run] [--apps DIR] [--sign IDENTITY] [--no-build] [--uninstall]
#   --dry-run        say what would be done, and change nothing
#   --apps DIR       put Earwitness.app there instead of ~/Applications
#   --sign IDENTITY  sign with this certificate from the keychain. Without it the app is signed "ad hoc", and macOS
#                    probably forgets its permissions at each new build; docs/MACOS.md says how to avoid that
#   --no-build       use what is already in target/release
#   --uninstall      remove the app and the link to its command line program
set -euo pipefail
repo="$(cd "$(dirname "$0")" && pwd)"
dry=0 build=1 uninstall=0 identity=-
home="${HOME:?HOME is not set}"
apps="$home/Applications"
# The same programs as install.sh installs.
programs=(earwitness earwitness-cli ew-recorder ew-planner ew-worker ew-notes)
id=io.github.chandraprvkvsh.earwitness

die() {
  echo "error: $*" >&2
  exit 1
}

while [ $# -gt 0 ]; do
  case "$1" in
    --dry-run) dry=1 ;;
    --apps) [ $# -ge 2 ] || die "--apps needs a directory"; apps="${2%/}"; shift ;;
    --sign) [ $# -ge 2 ] || die "--sign needs the name of a certificate"; identity="$2"; shift ;;
    --no-build) build=0 ;;
    --uninstall) uninstall=1 ;;
    -h|--help) sed -n '2,12p' "$0"; exit 0 ;;
    *) die "unknown option: $1" ;;
  esac
  shift
done
[ "$(uname -s)" = Darwin ] || die "this installer is for macOS. On Linux use install.sh."
[ "$(id -u)" != 0 ] || die "run this as yourself, not as root"
case "$apps" in /*) ;; *) die "--apps must be an absolute path" ;; esac
app="$apps/Earwitness.app"
link="$home/.local/bin/earwitness-cli"

run() {
  if [ "$dry" = 1 ]; then echo "would run: $*"; else "$@"; fi
}

# The app, a recording, its supervisor and background work all run from inside the app.
refuse_while_running() {
  case "$(ps -axo command=)" in
    *"$app/Contents/MacOS/"*)
      die "Earwitness is running. Stop the recording, quit the app, and wait for background work to end." ;;
  esac
}

# Never replace or remove something of the same name that is not ours.
if [ -e "$app" ] || [ -L "$app" ]; then
  { [ ! -L "$app" ] && grep -qF "<string>$id</string>" "$app/Contents/Info.plist" 2>/dev/null; } ||
    die "$app exists and was not made by this installer; move it away first"
fi
if [ -e "$link" ] || [ -L "$link" ]; then
  { [ -L "$link" ] && [ "$(readlink "$link")" = "$app/Contents/MacOS/earwitness-cli" ]; } ||
    die "$link exists and was not made by this installer; move it away first"
fi
if [ "$dry" = 0 ]; then refuse_while_running; fi

if [ "$uninstall" = 1 ]; then
  if [ -L "$link" ]; then run rm -f -- "$link"; fi
  if [ -d "$app" ]; then run rm -rf -- "$app"; fi
  echo "Kept: ~/Library/Application Support/Earwitness with recordings, notes, models and settings,"
  echo "and ~/Library/Logs/Earwitness. To take back the permissions as well:"
  echo "  tccutil reset ScreenCapture $id; tccutil reset Microphone $id"
  exit 0
fi

problems=0
need() {
  echo "Missing: $*"
  problems=1
}
major() { local v="${1:-0}"; echo "${v%%.*}"; }
[ "$(uname -m)" = arm64 ] || need "a Mac with Apple Silicon (this one is $(uname -m), or this terminal runs under Rosetta)"
version="$(sw_vers -productVersion 2>/dev/null || echo 0)"
[ "$(major "$version")" -ge 15 ] || need "macOS 15 or later (this is $version): older ones cannot record the microphone this way"
if [ "$build" = 1 ]; then
  export PATH="$PATH:$home/.cargo/bin:/opt/homebrew/bin"
  for tool in cargo node npm cmake swift; do
    case "$tool" in
      cargo) from="Rust 1.92 or later from https://rustup.rs" ;;
      cmake) from="'brew install cmake', or https://cmake.org" ;;
      swift) from="Xcode 16 or later from the App Store" ;;
      *) from="Node.js 22.12 or later from https://nodejs.org" ;;
    esac
    command -v "$tool" >/dev/null || need "$tool. Get $from"
  done
  sdk="$(xcrun --sdk macosx --show-sdk-version 2>/dev/null || echo 0)"
  [ "$(major "$sdk")" -ge 15 ] ||
    need "the SDK of macOS 15 or later (found: $sdk). Install Xcode 16 or later, open it once, then run: sudo xcode-select -s /Applications/Xcode.app"
fi
if [ "$problems" = 1 ]; then
  [ "$dry" = 1 ] || die "cannot go on until the above is there"
  echo "(dry run: going on)"
fi

target="${CARGO_TARGET_DIR:-$repo/target}"
case "$target" in /*) ;; *) target="$PWD/$target" ;; esac
if [ "$build" = 1 ]; then
  cd "$repo"
  run scripts/fetch-sherpa.sh
  run npm --prefix app/ui ci
  run npm --prefix app/ui run build
  # custom-protocol: the app's release mode, as `tauri build` would set it.
  run cargo build --release --locked -p earwitness-cli -p ew-recorder -p ew-planner -p ew-worker -p ew-notes \
    -p earwitness-app --features=tauri/custom-protocol,ew-worker/metal
fi
if [ "$dry" = 1 ]; then
  echo "would make and sign $app"
  echo "would link $link"
  echo "Dry run: nothing was changed."
  exit 0
fi
for name in "${programs[@]}"; do
  [ -x "$target/release/$name" ] || die "$target/release/$name is not built"
done

# Made next to its place and then renamed, so that a failure leaves the old app as it was.
mkdir -p "$apps" "$(dirname "$link")"
work="$(mktemp -d "$apps/.earwitness.XXXXXX")"
trap 'rm -rf -- "$work"' EXIT
new="$work/Earwitness.app"
mkdir -p "$new/Contents/MacOS" "$new/Contents/Resources" "$work/icon.iconset"
number="$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' "$repo/Cargo.toml")"
sed "s/@VERSION@/$number/" "$repo/app/macos/Info.plist" >"$new/Contents/Info.plist"
plutil -lint "$new/Contents/Info.plist" >/dev/null || die "Info.plist is not right"
at=@
for size in 16 32 128 256; do
  double=$((size * 2))
  sips -z $size $size "$repo/app/src-tauri/icons/icon.png" --out "$work/icon.iconset/icon_${size}x$size.png" >/dev/null
  sips -z $double $double "$repo/app/src-tauri/icons/icon.png" --out "$work/icon.iconset/icon_${size}x${size}${at}2x.png" >/dev/null
done
iconutil -c icns "$work/icon.iconset" -o "$new/Contents/Resources/icon.icns"
for name in "${programs[@]}"; do
  install -m 755 "$target/release/$name" "$new/Contents/MacOS/$name"
done
# The programs first, then the app around them. No hardened runtime: it would need entitlements for the microphone.
for name in "${programs[@]}"; do
  [ "$name" = earwitness ] || codesign --force --sign "$identity" --identifier "$id.$name" "$new/Contents/MacOS/$name"
done
codesign --force --sign "$identity" --identifier "$id" "$new"
codesign --verify --strict --deep "$new"

# A build takes minutes: look again.
refuse_while_running
if [ -d "$app" ]; then mv "$app" "$work/old.app"; fi
mv "$new" "$app" || {
  [ ! -d "$work/old.app" ] || mv "$work/old.app" "$app"
  die "cannot put the app into $apps"
}
ln -sfn "$app/Contents/MacOS/earwitness-cli" "$link"
echo "installed $app"
echo "linked $link"
if [ "$identity" = - ]; then
  echo "Signed ad hoc. If macOS no longer lets a new build record although it is allowed in the settings, run:"
  echo "  tccutil reset ScreenCapture $id; tccutil reset Microphone $id"
fi
echo
echo "Next: docs/MACOS.md, from \"Check the installation\" on. In short:"
echo "  $link doctor"
echo "  $link models pull    # shows sizes and licences and asks first"
echo "  open \"$app\""
