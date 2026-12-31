# What install.sh and uninstall.sh share. Sourced, not run. The caller sets `dry` and `prefix`.
PROGRAMS=(earwitness earwitness-cli ew-recorder ew-planner ew-worker ew-notes)
# The programs that a person starts. The others are found beside them.
LINKS=(earwitness earwitness-cli)

die() {
  echo "error: $*" >&2
  exit 1
}

run() {
  if [ "$dry" = 1 ]; then echo "would run: $*"; else "$@"; fi
}

check_place() {
  [ "$(id -u)" != 0 ] || die "run this as yourself, not as root"
  case "$prefix" in
    /*) ;;
    *) die "--prefix must be an absolute path" ;;
  esac
  # These would need escaping in the desktop entry.
  case "$prefix" in
    *[\"\'\`\$\\%]* | *$'\n'*) die "--prefix must not hold quotes, \$, %, backslashes or line breaks" ;;
  esac
  prefix="${prefix%/}"
  lib="$prefix/lib/earwitness"
  desktop="$prefix/share/applications/earwitness.desktop"
  icon_svg="$prefix/share/icons/hicolor/scalable/apps/earwitness.svg"
  icon_png="$prefix/share/icons/hicolor/512x512/apps/earwitness.png"
}

# A running recording is never disturbed.
refuse_while_recording() {
  command -v systemctl >/dev/null || return 0
  local unit
  for unit in earwitness-audio.service earwitness-video.service; do
    if systemctl --user --quiet is-active "$unit" 2>/dev/null; then
      die "a meeting is being recorded ($unit). Stop it first."
    fi
  done
}

# Never replace a program or link of the same name that is not ours.
check_links() {
  local name link
  for name in "${LINKS[@]}"; do
    link="$prefix/bin/$name"
    if [ -e "$link" ] || [ -L "$link" ]; then
      [ -L "$link" ] && [ "$(readlink "$link")" = "$lib/$name" ] ||
        die "$link exists and was not made by this installer; move it away first"
    fi
  done
}

# The key that mutes from anywhere: one custom shortcut of GNOME. The app reads the same path (app/src-tauri/src/desk.rs).
MEDIA_KEYS=org.gnome.settings-daemon.plugins.media-keys
mute_path=/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/earwitness-mute/

mute_get() { gsettings get "$MEDIA_KEYS.custom-keybinding:$1" "$2" 2>/dev/null; }

# How GNOME shows the command that install.sh sets. The prefix holds no quotes, see check_place.
mute_command() { echo "'\"$lib/earwitness-cli\" record mute --toggle --notify'"; }

# All custom shortcuts, one path a line.
custom_paths() { gsettings get "$MEDIA_KEYS" custom-keybindings 2>/dev/null | grep -o "'[^']*'" | tr -d "'" || true; }

# The list of custom shortcuts from paths, one a line.
path_list() {
  local all
  all="$(sed -e '/^$/d' -e "s/.*/'&'/" | paste -sd, -)"
  echo "[$all]"
}

# The same key written in another way is still the same key.
plain_key() {
  local text="${1,,}" key
  text="${text//<primary>/<control>}"
  text="${text//<ctrl>/<control>}"
  key="${text##*>}"
  echo "$(grep -o '<[^>]*>' <<<"$text" | sort -u | tr -d '\n' || true)$key"
}

# Ends the script if the key cannot be used. Changes nothing.
check_mute_key() {
  local key="$1" wanted schema name value one path command
  local form='^((<(Super|Shift|Control|Ctrl|Primary|Alt)>)+[A-Za-z0-9_]+|F[0-9]+|XF86[A-Za-z0-9]+|Pause|Scroll_Lock)$'
  [[ "$key" =~ $form ]] ||
    die "--mute-key takes a key as GNOME writes it, such as '<Super><Shift>m' or 'F9', not '$key'"
  command -v gsettings >/dev/null && gsettings get "$MEDIA_KEYS" custom-keybindings >/dev/null 2>&1 ||
    die "--mute-key needs GNOME. On another desktop bind 'earwitness-cli record mute --toggle --notify' in its settings."
  command -v gdbus >/dev/null || die "--mute-key needs gdbus, which shows whether you are muted (Ubuntu: libglib2.0-bin)"
  wanted="$(plain_key "$key")"
  while read -r schema name value; do
    while read -r one; do
      [ "$(plain_key "$one")" != "$wanted" ] || die "$key is used by GNOME already ($schema $name). Choose another key."
    done < <(grep -o "'[^']*'" <<<"$value" | tr -d "'")
  # The first look keeps the slow comparison away from the hundreds of other keys.
  done < <(gsettings list-schemas | grep -E 'keybindings$|media-keys$|^org\.gnome\.shell\.extensions\.' |
    while read -r schema; do gsettings list-recursively "$schema"; done | grep -iF -- "${key##*>}'")
  while read -r path; do
    [ -n "$path" ] && [ "$path" != "$mute_path" ] || continue
    one="$(mute_get "$path" binding | tr -d "'")"
    [ "$(plain_key "$one")" != "$wanted" ] ||
      die "$key is used by another shortcut already ($(mute_get "$path" name)). Choose another key."
  done < <(custom_paths)
  command="$(mute_get "$mute_path" command)"
  [ "$command" = "''" ] || [ "$command" = "$(mute_command)" ] ||
    die "$mute_path exists and runs $command, which this installer did not set; remove it in the keyboard settings first"
}

set_mute_key() {
  local key="$1"
  run gsettings set "$MEDIA_KEYS.custom-keybinding:$mute_path" name "'Earwitness: mute or unmute'"
  run gsettings set "$MEDIA_KEYS.custom-keybinding:$mute_path" command "$(mute_command)"
  run gsettings set "$MEDIA_KEYS.custom-keybinding:$mute_path" binding "'$key'"
  if ! custom_paths | grep -qxF "$mute_path"; then
    run gsettings set "$MEDIA_KEYS" custom-keybindings "$({ custom_paths; echo "$mute_path"; } | path_list)"
  fi
  [ "$dry" = 1 ] && return
  # gsettings may only warn when it cannot write.
  [ "$(mute_get "$mute_path" binding)" = "'$key'" ] && custom_paths | grep -qxF "$mute_path" ||
    die "the programs are installed, but GNOME did not keep the shortcut"
  echo "$key now mutes and unmutes while a meeting is recorded"
}

# Only if it still runs the program of this installation.
remove_mute_key() {
  command -v gsettings >/dev/null || return 0
  [ "$(mute_get "$mute_path" command)" = "$(mute_command)" ] || return 0
  if custom_paths | grep -qxF "$mute_path"; then
    local rest
    rest="$(custom_paths | { grep -vxF "$mute_path" || true; } | path_list)"
    if [ "$rest" = "[]" ]; then
      run gsettings reset "$MEDIA_KEYS" custom-keybindings
    else
      run gsettings set "$MEDIA_KEYS" custom-keybindings "$rest"
    fi
  fi
  run gsettings reset-recursively "$MEDIA_KEYS.custom-keybinding:$mute_path"
  [ "$dry" = 1 ] && return
  # gsettings may only warn when it cannot write. The programs are removed all the same.
  if custom_paths | grep -qxF "$mute_path" || [ "$(mute_get "$mute_path" command)" = "$(mute_command)" ]; then
    echo "warning: GNOME kept the shortcut 'Earwitness: mute or unmute'; remove it in the keyboard settings" >&2
  fi
}
