#!/usr/bin/env bash
# Run molcajete in a hidden 1080p Wayland session and save a screenshot.
# Needs labwc, wlr-randr and grim on PATH (`nix develop` has all but labwc). The copy it runs ignores the
# controllers, so it never reacts to (or grabs) a real session's pads, and
# only logs the apps and videos it would start (Steam and Chrome would hand
# them to the copy running in the real session).
#   usage: scripts/headless-shot.sh OUT.png [seconds to wait, default 4] [keys to press with wtype, optional] \
#            [seconds to wait, keys]...
# Each later pair waits, then presses more keys, so a test can open a page
# and then type into it. Keys are wtype arguments: "-k Down -k Return" or text.
# Pauses between keys go in the keys too: wtype's -s takes milliseconds,
# e.g. "-k Down -s 500 -k y -s 2000".
set -euo pipefail
out=${1:?output png}; wait=${2:-4}; keys=${3:-}
shift $(( $# < 3 ? $# : 3 ))
bin=${MOLCAJETE_BIN:-target/debug/molcajete}
dir=$(mktemp -d); trap 'kill $(jobs -p) 2>/dev/null || true; rm -rf "$dir"' EXIT
printf '<?xml version="1.0"?>\n<labwc_config><core><decoration>client</decoration></core></labwc_config>\n' > "$dir/rc.xml"
: > "$dir/autostart"
# A runtime folder of its own, so the hidden compositor's socket can never be
# mixed up with the real session's or with another hidden run started at the
# same moment (both would otherwise look for the newest wayland-N).
mkdir -m 700 "$dir/run"
export XDG_RUNTIME_DIR=$dir/run
WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WAYLAND_DISPLAY= labwc -C "$dir" > "$dir/labwc.log" 2>&1 &
sock=
for _ in $(seq 1 50); do
  sock=$(ls "$XDG_RUNTIME_DIR" | grep -E '^wayland-[0-9]+$' | head -1 || true)
  [ -n "$sock" ] && break; sleep 0.2
done
[ -n "$sock" ] || { cat "$dir/labwc.log"; echo "labwc did not start" >&2; exit 1; }
export WAYLAND_DISPLAY=$sock MOLCAJETE_NO_CONTROLLERS=1 MOLCAJETE_DRY_LAUNCH=1 MOLCAJETE_MUTE=1
wlr-randr --output HEADLESS-1 --custom-mode 1920x1080@60Hz
"$bin" > "$dir/app.log" 2>&1 &
sleep "$wait"
# The first key wtype sends can be lost while the compositor is still taking
# its keymap, so it waits a moment before the first one.
if [ -n "$keys" ]; then wtype -s 400 $keys; sleep 1; fi
while [ $# -ge 2 ]; do
  sleep "$1"; wtype $2; sleep 1; shift 2
done
grim "$out"
tail -5 "$dir/app.log" >&2 || true
