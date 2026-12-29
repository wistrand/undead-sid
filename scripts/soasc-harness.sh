#!/usr/bin/env bash
# The SOASC comparison harness (plan-sid-instrument.md), user-run: for each tune, dump
# the register trace with OUR PSID player (self-hosted; siddump's remaining role is the
# one-time cross-check in scripts/verify-player.sh), decode the real-hardware recordings,
# render our chip model over the same trace, and run soasc_compare's four-detector
# battery: MUSIC (same piece?), BALANCE (right instrument?), ACTIVITY (did one side
# die?), and the EVOLUTION distance against the cross-revision acceptance scale
# (model-vs-8580 must sit well below 6581-vs-8580 of the same tune). See
# agent_docs/architecture-validation.md, "The metric".
#
# Needs: ffmpeg, fetched .soasc data (scripts/fetch-soasc.sh); builds the release
# examples it uses.
#
# Usage:
#   ./scripts/soasc-harness.sh MUSICIANS/H/Hubbard_Rob/Delta.sid [more hvsc paths...]
#   ./scripts/soasc-harness.sh --fit MUSICIANS/H/Hubbard_Rob/Delta.sid   # 8580 filter grid fit
# Defaults to the trend-gate probe set when no tunes are given; env vars SECS and
# SUBSONG select the window and subsong. MODEL=6581 scores the 6581 model against the
# MOS6581R4 recording (cross = the 8580 one); default is 8580. CROSS names another
# recording to be the cross instead: MODEL=6581 CROSS=MOS6581R3 gives, as "cross-rev",
# how far the two real 6581 recordings are from each other on the tune.
#
# The measuring stick is v2 by default (2026-12-11, agent_docs/findings-measurements.md "Measuring
# stick v2"): the cross-revision pair is scored over the SAME window as the model
# (--crosswin), the audibility mask is gain-matched (--gainmask), and the capture
# machines' frame-rate buzz is notched out of every signal (--debuzz). Stick v3 (same
# day, "Capture noise") also gives the model the recording's own noise floor
# (--addnoise): the quieter of the tune's own quietest quarter second and that of
# NOISE_FROM (default: the Katakis recording of the same chip, if decoded). STICK=v2
# and STICK=v1 reproduce the numbers recorded under those sticks.
set -euo pipefail
cd "$(dirname "$0")/.."

SECS="${SECS:-30}"
SUBSONG="${SUBSONG:-0}"
MODEL="${MODEL:-8580}"
case "${STICK:-v3}" in
  v1) STICK_FLAGS=() ;;
  v2) STICK_FLAGS=(--crosswin --gainmask --debuzz) ;;
  *)  STICK_FLAGS=(--crosswin --gainmask --debuzz --addnoise)
      NOISE_FROM="${NOISE_FROM:-.soasc/harness/Katakis_T001_$MODEL.wav}"
      [ -s "$NOISE_FROM" ] && STICK_FLAGS+=(--noise-from "$NOISE_FROM") ;;
esac
WORK=".soasc/harness"
mkdir -p "$WORK"

FIT=0
if [ "${1:-}" = "--fit" ]; then
  FIT=1
  shift
fi

if [ $# -eq 0 ]; then
  # The trend-gate probe set: stratified by stress (filter/sync, drums, filterless,
  # combined x2 composers, 8580-era filter). All from the fetched manifest data.
  # Run separately (non-default subsongs): Ghouls' main tune is SUBSONG=1. Wizball's
  # main theme is SUBSONG=3 (recording T004, 3.5 min); the T001 recording is the 6.2 s
  # title jingle = SUBSONG=0. Always verify pairing with the verdict line and check the
  # recording's LENGTH first (both fooled a whole diagnosis round once).
  set -- \
    MUSICIANS/H/Hubbard_Rob/Delta.sid \
    MUSICIANS/T/Tel_Jeroen/Hawkeye.sid \
    MUSICIANS/H/Hubbard_Rob/Commando.sid \
    MUSICIANS/H/Hubbard_Rob/Kentilla.sid \
    MUSICIANS/F/Follin_Tim/Bionic_Commando.sid \
    MUSICIANS/T/Tel_Jeroen/Cybernoid_II.sid \
    MUSICIANS/T/Tel_Jeroen/RoboCop_3.sid
fi

command -v ffmpeg >/dev/null || { echo "ffmpeg required to decode the recordings" >&2; exit 1; }
cargo build -q --release -p sid-core --example soasc_compare
cargo build -q --release -p sid-player --example psid_trace

decode() { # mp3 -> wav (cached)
  local mp3="$1" wav="$2"
  [ -s "$wav" ] || ffmpeg -loglevel error -y -i "$mp3" -ac 1 -ar 44100 -sample_fmt s16 "$wav"
}

for tune in "$@"; do
  sid=".soasc/SID/$tune"
  [ -f "$sid" ] || { echo "missing $sid (run scripts/fetch-soasc.sh)" >&2; continue; }
  # A row the manifest marks deferred has no valid pairing (wrong clock, or a conversion
  # that does not play what the recording holds). Scoring it gives a number that looks
  # like a model fault. FORCE=1 scores it anyway.
  why=$(awk -F'\t' -v p="$tune" '$2 == p && $6 == "deferred" { print $7 }' scripts/soasc-manifest.tsv)
  if [ -n "$why" ] && [ "${FORCE:-0}" != 1 ]; then
    echo "skipping $tune: deferred in the manifest ($why)" >&2
    continue
  fi
  stem=$(basename "$tune" .sid)
  dir=$(dirname "$tune")
  # SOASC records RSID originals for the _PSID conversions (manifest rec_stem rule).
  rec_stem="${stem%_PSID}"
  # Cache key includes subsong and length: a cached subsong-0 trace silently standing in
  # for subsong 1 cost a day of chasing a phantom 1.44 ratio on Ghouls.
  trace="$WORK/$stem.s$SUBSONG.t$SECS.ours.regstream"
  [ -s "$trace" ] || ./target/release/examples/psid_trace "$sid" "$SECS" "$SUBSONG" > "$trace"
  tnum="T00$((SUBSONG + 1))"
  ref8580=".soasc/MP3/$dir/${rec_stem}_$tnum.sid_CSG8580R5.mp3"
  ref6581=".soasc/MP3/$dir/${rec_stem}_$tnum.sid_MOS6581R4.mp3"
  [ -f "$ref8580" ] || { echo "missing $ref8580" >&2; continue; }
  # Decoded-wav cache keys on the T-number: an uncached name meant the FIRST decode
  # (whatever T-number) stood in for every later subsong run of the same tune.
  w8580="$WORK/${rec_stem}_${tnum}_8580.wav"
  w6581="$WORK/${rec_stem}_${tnum}_6581.wav"
  decode "$ref8580" "$w8580"
  decode "$ref6581" "$w6581"
  echo "== $stem (${SECS}s, subsong $SUBSONG, model $MODEL)"
  if [ "$MODEL" = 6581 ]; then ref="$w6581"; other="$w8580"; else ref="$w8580"; other="$w6581"; fi
  if [ -n "${CROSS:-}" ]; then
    refx=".soasc/MP3/$dir/${rec_stem}_$tnum.sid_$CROSS.mp3"
    [ -f "$refx" ] || { echo "missing $refx" >&2; continue; }
    other="$WORK/${rec_stem}_${tnum}_$CROSS.wav"
    decode "$refx" "$other"
  fi
  if [ "$FIT" = 1 ]; then
    ./target/release/examples/soasc_compare "$trace" "$ref" --secs "$SECS" --model "$MODEL" --fit
  else
    ./target/release/examples/soasc_compare "$trace" "$ref" --cross "$other" --secs "$SECS" --model "$MODEL" "${STICK_FLAGS[@]}"
  fi
done
