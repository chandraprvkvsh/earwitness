#!/usr/bin/env bash
# Remove what install.sh installed, file by file, and its GNOME shortcut if it set one. Recordings, notes, models and settings stay where they are.
#
# usage: ./uninstall.sh [--dry-run] [--prefix DIR]
set -euo pipefail
repo="$(cd "$(dirname "$0")" && pwd)"
# install.sh is for Linux. Here its files would not be found, and the app would stay without a word.
[ "$(uname -s)" != Darwin ] || {
  echo "error: on a Mac use: ./install-macos.sh --uninstall" >&2
  exit 1
}
# shellcheck source=scripts/install-common.sh
. "$repo/scripts/install-common.sh"

dry=0
prefix="${HOME:?HOME is not set}/.local"
while [ $# -gt 0 ]; do
  case "$1" in
    --dry-run) dry=1 ;;
    --prefix) [ $# -ge 2 ] || die "--prefix needs a directory"; prefix="$2"; shift ;;
    -h|--help) sed -n '2,4p' "$0"; exit 0 ;;
    *) die "unknown option: $1" ;;
  esac
  shift
done
check_place
if [ "$dry" = 0 ]; then refuse_while_recording; fi

# Background work that runs from this installation.
for unit in earwitness-retry.timer:earwitness-retry.service earwitness-jobs.service:earwitness-jobs.service; do
  command -v systemctl >/dev/null || break
  if systemctl --user show -p ExecStart --value "${unit#*:}" 2>/dev/null | grep -qF "$lib/"; then
    run systemctl --user --quiet stop "${unit%:*}"
  fi
done

remove_mute_key

gone() {
  if [ "$dry" = 1 ]; then
    echo "would remove $1"
  else
    rm -f -- "$1"
    echo "removed $1"
  fi
}

for name in "${LINKS[@]}"; do
  link="$prefix/bin/$name"
  # Only our own link; anything else of that name is somebody else's.
  if [ -L "$link" ] && [ "$(readlink "$link")" = "$lib/$name" ]; then gone "$link"; fi
done
for file in "${PROGRAMS[@]/#/$lib/}" "$desktop" "$icon_svg" "$icon_png"; do
  if [ -e "$file" ]; then gone "$file"; fi
done
if [ -d "$lib" ] && [ "$dry" = 0 ]; then
  rmdir -- "$lib" 2>/dev/null || echo "kept $lib: it holds files that were not installed from here"
fi

if [ "$dry" = 0 ] && command -v update-desktop-database >/dev/null && [ -d "$prefix/share/applications" ]; then
  update-desktop-database -q "$prefix/share/applications" || true
fi

echo
echo "Kept: your data directory (default ~/.local/share/earwitness) with recordings, notes, models and settings."
echo "To delete meetings, do it in the app or with 'earwitness-cli delete' before uninstalling."
