#!/usr/bin/env bash
# Build Earwitness from this checkout and install it for the current user. No sudo, and nothing outside --prefix.
# The data directory with recordings and models is never touched.
#
# usage: ./install.sh [--dry-run] [--prefix DIR] [--no-vulkan] [--no-build] [--mute-key KEY]
#   --dry-run     say what would be done, and change nothing
#   --prefix DIR  install there instead of ~/.local
#   --no-vulkan   build without GPU support (transcription on the processor is too slow and hot for real use)
#   --no-build    install what is already in target/release
#   --mute-key KEY  on GNOME, also add a shortcut that mutes and unmutes from any app, such as '<Super><Shift>m'.
#                 A key that is in use is refused. Without this the settings of the desktop are not touched.
set -euo pipefail
repo="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=scripts/install-common.sh
. "$repo/scripts/install-common.sh"

dry=0 vulkan=1 build=1 mute_key=
prefix="${HOME:?HOME is not set}/.local"
while [ $# -gt 0 ]; do
  case "$1" in
    --dry-run) dry=1 ;;
    --prefix) [ $# -ge 2 ] || die "--prefix needs a directory"; prefix="$2"; shift ;;
    --no-vulkan) vulkan=0 ;;
    --no-build) build=0 ;;
    --mute-key) [ -n "${2:-}" ] || die "--mute-key needs a key"; mute_key="$2"; shift ;;
    -h|--help) sed -n '2,12p' "$0"; exit 0 ;;
    *) die "unknown option: $1" ;;
  esac
  shift
done
check_place
[ "$(uname -s)" = Linux ] || die "this installer is for Linux. On a Mac use install-macos.sh; see docs/MACOS.md."

# Packages of Debian and Ubuntu.
build_packages=(build-essential cmake pkg-config libclang-dev libdbus-1-dev libgstreamer1.0-dev
  libgstreamer-plugins-base1.0-dev libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev)
vulkan_packages=(libvulkan-dev glslc spirv-headers)
run_packages=(curl pulseaudio-utils gstreamer1.0-plugins-base gstreamer1.0-plugins-good gstreamer1.0-plugins-bad
  gstreamer1.0-plugins-ugly gstreamer1.0-libav gstreamer1.0-pipewire xdg-desktop-portal)

missing_of() {
  local p
  for p in "$@"; do
    dpkg-query -W -f='${db:Status-Status}' "$p" 2>/dev/null | grep -qx installed || printf '%s ' "$p"
  done
}

problems=0
if command -v dpkg-query >/dev/null; then
  need=""
  [ "$build" = 1 ] && need="$(missing_of "${build_packages[@]}")"
  need_vulkan=""
  [ "$build" = 1 ] && [ "$vulkan" = 1 ] && need_vulkan="$(missing_of "${vulkan_packages[@]}")"
  need_run="$(missing_of "${run_packages[@]}")"
  all="$need$need_vulkan$need_run"
  if [ -n "$all" ]; then
    echo "Missing system packages. Install them with:"
    echo "  sudo apt-get install ${all% }"
  else
    echo "System packages: all there."
  fi
  [ -z "$need" ] || problems=1
  if [ -n "$need_vulkan" ]; then
    vulkan=0
    echo "WARNING: building without Vulkan. Transcription would use the processor, which is too slow and hot."
  fi
  [ -z "$need_run" ] || echo "WARNING: without ${need_run% } parts of recording, playback or downloads fail."
else
  echo "Not a Debian system: packages are not checked. Needed: the equivalents of"
  echo "  ${build_packages[*]} ${vulkan_packages[*]} ${run_packages[*]}"
fi

if [ "$build" = 1 ]; then
  export PATH="$PATH:$HOME/.cargo/bin"
  for tool in cargo node npm; do
    command -v "$tool" >/dev/null || {
      echo "Missing: $tool. Get Rust 1.92 or later from https://rustup.rs and Node.js 22.12 or later from https://nodejs.org"
      problems=1
    }
  done
fi
if [ "$problems" = 1 ]; then
  [ "$dry" = 1 ] || die "cannot build until the above is installed"
  echo "(dry run: going on)"
fi
if [ "$dry" = 0 ]; then refuse_while_recording; fi
check_links
[ -z "$mute_key" ] || check_mute_key "$mute_key"

target="${CARGO_TARGET_DIR:-$repo/target}"
case "$target" in /*) ;; *) target="$PWD/$target" ;; esac
# custom-protocol: the app's release mode, as `tauri build` would set it.
features=--features=tauri/custom-protocol
[ "$vulkan" = 1 ] && features="$features,ew-worker/vulkan"

if [ "$build" = 1 ]; then
  # Two jobs keep a laptop cool enough; set CARGO_BUILD_JOBS to change it.
  export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
  export CMAKE_BUILD_PARALLEL_LEVEL="${CMAKE_BUILD_PARALLEL_LEVEL:-$CARGO_BUILD_JOBS}"
  cd "$repo"
  run scripts/fetch-sherpa.sh
  run npm --prefix app/ui ci
  run npm --prefix app/ui run build
  run cargo build --release --locked -p earwitness-cli -p ew-recorder -p ew-planner -p ew-worker -p ew-notes \
    -p earwitness-app "$features"
fi
if [ "$dry" = 0 ]; then
  for name in "${PROGRAMS[@]}"; do
    [ -x "$target/release/$name" ] || die "$target/release/$name is not built"
  done
fi
# A build takes minutes: look again.
if [ "$dry" = 0 ]; then refuse_while_recording; fi

# Copy next to the old file and rename, so that a program that runs keeps its own.
put() {
  local mode="$1" from="$2" to="$3"
  if [ "$dry" = 1 ]; then
    echo "would install $to"
    return
  fi
  mkdir -p "$(dirname "$to")"
  install -m "$mode" "$from" "$to.new"
  mv -f "$to.new" "$to"
  echo "installed $to"
}

for name in "${PROGRAMS[@]}"; do
  put 755 "$target/release/$name" "$lib/$name"
done
for name in "${LINKS[@]}"; do
  if [ "$dry" = 1 ]; then
    echo "would link $prefix/bin/$name -> $lib/$name"
  else
    mkdir -p "$prefix/bin"
    ln -sfn "$lib/$name" "$prefix/bin/$name"
    echo "linked $prefix/bin/$name"
  fi
done
put 644 "$repo/app/src-tauri/icons/icon.svg" "$icon_svg"
put 644 "$repo/app/src-tauri/icons/icon.png" "$icon_png"
if [ "$dry" = 1 ]; then
  echo "would write $desktop"
else
  mkdir -p "$(dirname "$desktop")"
  cat >"$desktop.new" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Earwitness
Comment=Local-first meeting recorder
Exec="$lib/earwitness"
Icon=earwitness
Terminal=false
Categories=AudioVideo;Recorder;
DESKTOP
  chmod 644 "$desktop.new"
  mv -f "$desktop.new" "$desktop"
  echo "wrote $desktop"
  # So that the desktop sees the new entry and icon.
  touch "$prefix/share/icons/hicolor"
  if command -v update-desktop-database >/dev/null; then
    update-desktop-database -q "$prefix/share/applications" || true
  fi
fi

[ -z "$mute_key" ] || set_mute_key "$mute_key"

if [ "$dry" = 1 ]; then
  echo "Dry run: nothing was changed."
  exit 0
fi
echo
echo "Done. Next:"
echo "  $prefix/bin/earwitness-cli doctor"
echo "  $prefix/bin/earwitness-cli models pull    # shows sizes and licences and asks first"
case ":$PATH:" in
  *":$prefix/bin:"*) ;;
  *) echo "$prefix/bin is not on your PATH." ;;
esac
