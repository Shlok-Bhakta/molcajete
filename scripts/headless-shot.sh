#!/usr/bin/env bash
# Run molcajete in a hidden 1080p Wayland session and save a screenshot.
# Needs labwc, wlr-randr and grim on PATH. The copy it runs ignores the
# controllers, so it never reacts to (or grabs) a real session's pads.
#   usage: scripts/headless-shot.sh OUT.png [seconds to wait, default 4] [keys to press with wtype, optional] \
#            [seconds to wait, keys]...
# Each later pair waits, then presses more keys, so a test can open a page
# and then type into it. Keys are wtype arguments: "-k Down -k Return" or text.
set -euo pipefail
out=${1:?output png}; wait=${2:-4}; keys=${3:-}
shift $(( $# < 3 ? $# : 3 ))
bin=${MOLCAJETE_BIN:-target/debug/molcajete}
dir=$(mktemp -d); trap 'kill $(jobs -p) 2>/dev/null || true; rm -rf "$dir"' EXIT
printf '<?xml version="1.0"?>\n<labwc_config><core><decoration>client</decoration></core></labwc_config>\n' > "$dir/rc.xml"
: > "$dir/autostart"
export XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}
before=$(ls "$XDG_RUNTIME_DIR" | grep -E '^wayland-[0-9]+$' || true)
WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WAYLAND_DISPLAY= labwc -C "$dir" > "$dir/labwc.log" 2>&1 &
sock=
for _ in $(seq 1 50); do
  sock=$(comm -13 <(echo "$before") <(ls "$XDG_RUNTIME_DIR" | grep -E '^wayland-[0-9]+$') | head -1)
  [ -n "$sock" ] && break; sleep 0.2
done
[ -n "$sock" ] || { cat "$dir/labwc.log"; echo "labwc did not start" >&2; exit 1; }
export WAYLAND_DISPLAY=$sock MOLCAJETE_NO_CONTROLLERS=1 MOLCAJETE_MUTE=1
wlr-randr --output HEADLESS-1 --custom-mode 1920x1080@60Hz
"$bin" > "$dir/app.log" 2>&1 &
sleep "$wait"
if [ -n "$keys" ]; then wtype $keys; sleep 1; fi
while [ $# -ge 2 ]; do
  sleep "$1"; wtype $2; sleep 1; shift 2
done
grim "$out"
tail -5 "$dir/app.log" >&2 || true
