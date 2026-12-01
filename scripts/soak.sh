#!/usr/bin/env bash
# Leak hunt without the TV: run molcajete in a hidden 1080p Wayland session
# for CYCLES rounds of browsing, details pages, quick settings and search,
# and sample its memory, threads and open files after each.
#   usage: scripts/soak.sh [cycles, default 20]
# It measures a release build (`cargo build --release` first), or the one
# MOLCAJETE_BIN names.
# Needs labwc, grim and wtype on PATH (`nix develop` has grim and wtype). The copy runs with a scratch HOME (a
# copy of your Jellyfin sign-in and picture cache, so its shelves are real),
# ignores the real controllers (a made-up pad drives it, MOLCAJETE_PREVIEW_PAD)
# and is a dry run: A only logs what it would start, so nothing plays and no
# watch history changes. Its log is left in the printed folder.
set -euo pipefail
cycles=${1:-20}
bin=${MOLCAJETE_BIN:-target/release/molcajete}
[ -f "$bin" ] && [ -x "$bin" ] || { echo "no $bin: build it first (cargo build --release), or set MOLCAJETE_BIN" >&2; exit 1; }
bin=$(realpath "$bin")
# The copied sign-in goes with the run; the logs stay.
dir=$(mktemp -d /tmp/molcajete-soak.XXXXXX); trap 'kill $(jobs -p) 2>/dev/null || true; rm -rf "$dir/home"' EXIT
mkdir -m 700 "$dir/run"; mkdir -p "$dir/home/.local/state/molcajete" "$dir/home/.cache"
cp "$HOME/.local/state/molcajete/jellyfin.json" "$dir/home/.local/state/molcajete/" 2>/dev/null || true
cp -r "$HOME/.cache/molcajete" "$dir/home/.cache/" 2>/dev/null || true
printf '<?xml version="1.0"?>\n<labwc_config><core><decoration>client</decoration></core></labwc_config>\n' > "$dir/rc.xml"
: > "$dir/autostart"; mkfifo "$dir/pad"
export XDG_RUNTIME_DIR=$dir/run
WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WAYLAND_DISPLAY= labwc -C "$dir" > "$dir/labwc.log" 2>&1 &
sock=
for _ in $(seq 1 50); do
  sock=$(ls "$XDG_RUNTIME_DIR" | grep -E '^wayland-[0-9]+$' | head -1 || true)
  [ -n "$sock" ] && break; sleep 0.2
done
[ -n "$sock" ] || { cat "$dir/labwc.log"; echo "labwc did not start" >&2; exit 1; }
export WAYLAND_DISPLAY=$sock
HOME=$dir/home MOLCAJETE_NO_CONTROLLERS=1 MOLCAJETE_DRY_LAUNCH=1 MOLCAJETE_MUTE=1 MOLCAJETE_DIAL=0 \
  MOLCAJETE_PREVIEW_PAD=$dir/pad "$bin" > "$dir/app.log" 2>&1 &
app=$!
sleep 8
# One press per line pair; presses closer together than the shelf's slide
# can be taken for a held direction.
press() { for button in "$@"; do printf 'press %s\nrelease %s\n' "$button" "$button" > "$dir/pad"; sleep 0.7; done; }
sample() {
  echo "$(($(awk '/VmRSS/ {print $2}' /proc/$app/status) / 1024)) $(ls /proc/$app/task | wc -l) $(ls /proc/$app/fd | wc -l)"
}
# Graphics memory too, where nvidia-smi can say.
vram() { command -v nvidia-smi > /dev/null && nvidia-smi --query-compute-apps=pid,used_memory --format=csv,noheader | awk -F', ' -v p=$app '$1==p {print " vram " $2}'; }
first=$(sample); echo "start: rss/MB threads fds = $first$(vram)"
for cycle in $(seq 1 "$cycles"); do
  kill -0 $app 2>/dev/null || { echo "molcajete exited; see $dir/app.log" >&2; exit 1; }
  press DPadDown DPadRight DPadRight DPadRight DPadLeft DPadLeft DPadLeft North; sleep 2; press East
  press DPadDown DPadDown DPadRight DPadRight DPadLeft DPadLeft
  press Mode; sleep 1; press East
  press Start; sleep 1.5; wtype fri; sleep 2; wtype -k BackSpace; sleep 1; press East East
  press DPadUp DPadUp DPadUp
  echo "cycle $cycle: $(sample)$(vram)"
done
last=$(sample)
read -r rss0 threads0 fds0 <<<"$first"; read -r rss1 threads1 fds1 <<<"$last"
echo "end: rss ${rss0}→${rss1} MB, threads ${threads0}→${threads1}, fds ${fds0}→${fds1} (log in $dir)"
# Threads and open files should come back to where they were; memory may
# settle a little higher once pictures are cached.
[ "$threads1" -le $((threads0 + 2)) ] && [ "$fds1" -le $((fds0 + 4)) ] || { echo "threads or files grew" >&2; exit 2; }
