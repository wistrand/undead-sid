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
# FORMAT=flac takes the recordings from .soasc/FLAC/ (scripts/fetch-soasc.sh --flac; a
# few tunes only) instead of the MP3 ones. CROSS_FORMAT=mp3|flac is the format of the
# cross alone and defaults to FORMAT, so FORMAT=flac CROSS=CSG8580R5 CROSS_FORMAT=mp3
# gives, as "cross-rev", how far a recording's MP3 is from its own FLAC: what the coding
# adds to a distance.
#
# PIN=FILE scores each tune at the lag an earlier run found as well as at its own, and
# prints it as "pinned lag ..." lines. FILE is that run's output (stdout), read for the
# "lag:" line under the tune's own header, so it must be of the same SECS, SUBSONG,
# MODEL and FORMAT. For comparing two builds across a chip change: the alignment is
# fitted on every run and a change can move it, and then the two plain distances are
# not of the same stretch of the recording. Run the build before into a file, then the
# build after with PIN naming it, and compare the file's distance with the pinned one.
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
FORMAT="${FORMAT:-mp3}"
CROSS_FORMAT="${CROSS_FORMAT:-$FORMAT}"
for f in "$FORMAT" "$CROSS_FORMAT"; do
  case "$f" in mp3|flac) ;; *) echo "FORMAT and CROSS_FORMAT are mp3 or flac, not $f" >&2; exit 2 ;; esac
done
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

decode() { # mp3 or flac -> wav (cached)
  local rec="$1" wav="$2"
  [ -s "$wav" ] || ffmpeg -loglevel error -y -i "$rec" -ac 1 -ar 44100 -sample_fmt s16 "$wav"
}
recording() { # dir stem_tnum chip format -> the fetched file
  case "$4" in
    flac) echo ".soasc/FLAC/$1/$2.sid_$3.flac" ;;
    *)    echo ".soasc/MP3/$1/$2.sid_$3.mp3" ;;
  esac
}
# The decoded copy. An MP3's name is the one it always had (NOISE_FROM's default and the
# caches on disk depend on it); a FLAC's says so, or the two would stand in for each other.
decoded() { # stem_tnum label format
  case "$3" in
    flac) echo "$WORK/$1_$2.flac.wav" ;;
    *)    echo "$WORK/$1_$2.wav" ;;
  esac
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
  # The reference is the recording of the model's chip, the cross the other chip's, or
  # the one CROSS names. Only these two are read, so a tune with a FLAC for one chip
  # alone can still be scored against it.
  if [ "$MODEL" = 6581 ]; then
    ref_chip=MOS6581R4; ref_label=6581; other_chip=CSG8580R5; other_label=8580
  else
    ref_chip=CSG8580R5; ref_label=8580; other_chip=MOS6581R4; other_label=6581
  fi
  if [ -n "${CROSS:-}" ]; then other_chip="$CROSS"; other_label="$CROSS"; fi
  ref_rec=$(recording "$dir" "${rec_stem}_$tnum" "$ref_chip" "$FORMAT")
  other_rec=$(recording "$dir" "${rec_stem}_$tnum" "$other_chip" "$CROSS_FORMAT")
  [ -f "$ref_rec" ] || { echo "missing $ref_rec" >&2; continue; }
  [ "$FIT" = 1 ] || [ -f "$other_rec" ] || { echo "missing $other_rec" >&2; continue; }
  # Decoded-wav cache keys on the T-number: an uncached name meant the FIRST decode
  # (whatever T-number) stood in for every later subsong run of the same tune.
  ref=$(decoded "${rec_stem}_$tnum" "$ref_label" "$FORMAT")
  other=$(decoded "${rec_stem}_$tnum" "$other_label" "$CROSS_FORMAT")
  decode "$ref_rec" "$ref"
  [ "$FIT" = 1 ] || decode "$other_rec" "$other"
  head="== $stem (${SECS}s, subsong $SUBSONG, model $MODEL$([ "$FORMAT$CROSS_FORMAT" = mp3mp3 ] || echo ", $FORMAT against a cross in $CROSS_FORMAT"))"
  echo "$head"
  PIN_FLAGS=()
  if [ -n "${PIN:-}" ]; then
    [ -f "$PIN" ] || { echo "PIN: no file $PIN" >&2; exit 2; }
    pin_lag=$(awk -v h="$head" 'index($0, "== ") == 1 { on = ($0 == h) } on && $1 == "lag:" { print $2; exit }' "$PIN")
    if [ -n "$pin_lag" ]; then PIN_FLAGS=(--pin-lag "$pin_lag"); else echo "PIN: no lag for this tune in $PIN" >&2; fi
  fi
  if [ "$FIT" = 1 ]; then
    ./target/release/examples/soasc_compare "$trace" "$ref" --secs "$SECS" --model "$MODEL" --fit
  else
    ./target/release/examples/soasc_compare "$trace" "$ref" --cross "$other" --secs "$SECS" --model "$MODEL" "${STICK_FLAGS[@]}" ${PIN_FLAGS[@]+"${PIN_FLAGS[@]}"}
  fi
done
