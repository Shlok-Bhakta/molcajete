#!/usr/bin/env bash
# Rebuild assets/sounds from Kenney's "Interface Sounds" pack (CC0,
# https://kenney.nl/assets/interface-sounds). Each sound is made mono 48 kHz
# and turned down to about -18 dBFS RMS, or less if that would put its peak
# above -8 dBFS. Vorbis coding can raise a peak by a decibel or so, so the
# result stays under -6. Each gets a short fade at both ends so it never
# clicks, and is saved as Ogg Vorbis.
#   usage: scripts/sounds.sh PATH/TO/unzipped-pack
# Needs ffmpeg with libvorbis and soxr.
set -euo pipefail
pack=${1:?path to the unzipped pack}
out=$(dirname "$0")/../assets/sounds
mkdir -p "$out"
# Our name, then the pack's file.
while read -r name source; do
  in=$pack/Audio/$source
  stats=$(ffmpeg -hide_banner -nostats -i "$in" -ac 1 -af astats=measure_perchannel=none -f null - 2>&1)
  peak=$(grep -m1 'Peak level dB' <<<"$stats" | awk '{print $NF}')
  rms=$(grep -m1 'RMS level dB' <<<"$stats" | awk '{print $NF}')
  # Aim for -18 dB RMS, but never let the peak go above -8 dB.
  gain=$(awk -v p="$peak" -v r="$rms" 'BEGIN { g = -18 - r; if (p + g > -8) g = -8 - p; print g }')
  length=$(ffprobe -v error -show_entries format=duration -of csv=p=0 "$in")
  # 20 ms fade out, or 5 ms for the shortest clicks.
  out_fade=$(awk -v l="$length" 'BEGIN { print (l > 0.1) ? 0.02 : 0.005 }')
  out_start=$(awk -v l="$length" -v f="$out_fade" 'BEGIN { print l - f }')
  ffmpeg -v error -y -i "$in" -ac 1 \
    -af "aresample=48000:resampler=soxr,volume=${gain}dB,afade=t=in:d=0.002,afade=t=out:st=${out_start}:d=${out_fade}" \
    -c:a libvorbis -q:a 4 "$out/$name.ogg"
  echo "$name <- $source: gain ${gain} dB"
done <<'LIST'
move glass_002.ogg
shelf glass_006.ogg
select select_005.ogg
back back_004.ogg
open maximize_008.ogg
close minimize_008.ogg
key click_002.ogg
notice confirmation_004.ogg
error error_004.ogg
LIST
cp "$pack/License.txt" "$out/License.txt"
