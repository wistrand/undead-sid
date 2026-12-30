#!/usr/bin/env bash
# Fetch the SOASC starter manifest: .sid files plus their real-hardware recordings, for
# the phase-2 validation harness (agent_docs/plan-sid-instrument.md). USER-RUN dev
# tooling; downloads measurement data only, nothing is executed.
#
# Reads scripts/soasc-manifest.tsv and downloads, per row, the .sid file and the chosen
# subsong's recording for each chip revision into DEST (default .soasc/, gitignored):
#   .soasc/SID/<hvsc_path>
#   .soasc/MP3/<hvsc_dir>/<rec_stem>_T<subsong>.sid_<chip>.mp3
#   .soasc/FLAC/<hvsc_dir>/<rec_stem>_T<subsong>.sid_<chip>.flac   (--flac only)
#   .soasc/SHA256SUMS   (recorded on first fetch, verified on later runs)
#
# Nicely behaved toward the mirror (it is slow and intermittently flaky): resumes (skips
# verified files), retries with backoff, validates magic bytes and minimum sizes before
# accepting a download, and sleeps between requests. Rerun until it reports 0 failures.
#
# Usage: ./scripts/fetch-soasc.sh [options]
#   --dest DIR    target directory (default .soasc)
#   --chips LIST  comma-separated chip revisions (default MOS6581R3,MOS6581R4,CSG8580R5)
#   --all         include status=deferred manifest rows (default: only ok)
#   --flac        the FLAC set instead: reads scripts/soasc-flac-manifest.tsv and fetches
#                 each row's recording as FLAC too, for the chips the row's last column
#                 names, with the MP3 of each of those chips beside it
#   --manifest F  read another manifest file
#   --dry-run     print what would be fetched, download nothing
#   --delay SEC   sleep between downloads (default 1)
set -uo pipefail

BASE="https://ftp.acc.umu.se/mirror/media/Oakvalley/soasc/hvsc"
MANIFEST="$(cd "$(dirname "$0")" && pwd)/soasc-manifest.tsv"
DEST=".soasc"
CHIPS="MOS6581R3,MOS6581R4,CSG8580R5"
DELAY=1
DRY=0
ALL=0
FLAC=0
MANIFEST_SET=0
RETRIES=4

while [ $# -gt 0 ]; do
  case "$1" in
    --dest)    DEST="$2"; shift 2 ;;
    --chips)   CHIPS="$2"; shift 2 ;;
    --all)     ALL=1; shift ;;
    --flac)    FLAC=1; shift ;;
    --manifest) MANIFEST="$2"; MANIFEST_SET=1; shift 2 ;;
    --dry-run) DRY=1; shift ;;
    --delay)   DELAY="$2"; shift 2 ;;
    -h|--help) sed -n '2,26p' "$0"; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

[ "$FLAC" = 1 ] && [ "$MANIFEST_SET" = 0 ] && MANIFEST="$(dirname "$MANIFEST")/soasc-flac-manifest.tsv"
[ -f "$MANIFEST" ] || { echo "manifest not found: $MANIFEST" >&2; exit 1; }
command -v curl >/dev/null || { echo "curl required" >&2; exit 1; }
command -v sha256sum >/dev/null || { echo "sha256sum required" >&2; exit 1; }

IFS=',' read -r -a CHIP_LIST <<< "$CHIPS"
SUMS="$DEST/SHA256SUMS"
mkdir -p "$DEST"
touch "$SUMS"

# ---- helpers ----------------------------------------------------------------

# magic-byte + size sanity; a flaky mirror sometimes 302s to an HTML page, and an
# accepted download must never be trash.
valid_file() { # path kind(sid|mp3|flac)
  local f="$1" kind="$2" head4 size
  [ -s "$f" ] || return 1
  size=$(stat -c%s "$f")
  head4=$(head -c 4 "$f" | od -An -tx1 | tr -d ' \n')
  case "$kind" in
    sid) [ "$size" -ge 126 ] && { [ "${head4:0:8}" = "50534944" ] || [ "${head4:0:8}" = "52534944" ]; } ;; # PSID/RSID
    mp3) [ "$size" -ge 20000 ] && { [ "${head4:0:6}" = "494433" ] || [ "${head4:0:2}" = "ff" ]; } ;;       # ID3 or MPEG sync
    flac) [ "$size" -ge 100000 ] && [ "${head4:0:8}" = "664c6143" ] ;;                                    # fLaC
  esac
}

recorded_sum() { # relpath -> prints recorded hash or nothing
  awk -v p="$2" '$2 == p { print $1; exit }' "$1"
}

have=0 fetched=0 failed=0 bad=0
declare -a FAILURES

# skip if present and valid; verify against SHA256SUMS when recorded; else fetch with
# retries, validate, record hash.
fetch_one() { # url relpath kind
  local url="$1" rel="$2" kind="$3"
  local out="$DEST/$rel"
  local want="" got="" attempt wait
  if [ -f "$out" ] && valid_file "$out" "$kind"; then
    want=$(recorded_sum "$SUMS" "$rel")
    got=$(sha256sum "$out" | cut -d' ' -f1)
    if [ -z "$want" ]; then
      echo "$got  $rel" >> "$SUMS"
      have=$((have + 1)); return 0
    elif [ "$want" = "$got" ]; then
      have=$((have + 1)); return 0
    else
      echo "  CHANGED $rel (hash mismatch vs SHA256SUMS); refetching" >&2
      [ "$DRY" = 1 ] || rm -f "$out"
      bad=$((bad + 1))
    fi
  fi
  if [ "$DRY" = 1 ]; then
    echo "  would fetch $rel"
    fetched=$((fetched + 1)); return 0
  fi
  mkdir -p "$(dirname "$out")"
  for attempt in $(seq 1 "$RETRIES"); do
    if curl -fsSL --max-time 600 --connect-timeout 30 -o "$out.part" "$url" \
        && valid_file "$out.part" "$kind"; then
      mv "$out.part" "$out"
      got=$(sha256sum "$out" | cut -d' ' -f1)
      want=$(recorded_sum "$SUMS" "$rel")
      if [ -n "$want" ] && [ "$want" != "$got" ]; then
        echo "  WARN $rel: fetched hash differs from recorded one (mirror changed?); keeping file, NOT updating SHA256SUMS" >&2
      elif [ -z "$want" ]; then
        echo "$got  $rel" >> "$SUMS"
      fi
      fetched=$((fetched + 1))
      sleep "$DELAY"
      return 0
    fi
    rm -f "$out.part"
    wait=$((attempt * attempt * 2))
    [ "$attempt" -lt "$RETRIES" ] && { echo "  retry $attempt/$RETRIES for $rel in ${wait}s" >&2; sleep "$wait"; }
  done
  failed=$((failed + 1)); FAILURES+=("$rel")
  echo "  FAIL $rel" >&2
  return 1
}

# ---- manifest walk ----------------------------------------------------------

# The chips of one row: MP3 for every chip of --chips; with --flac, FLAC for the chips the
# row's last column names, and the MP3 of any of those that --chips does not list. A row
# names its own chips because the mirror has a FLAC for one chip of some tunes and four
# of others. A field of the manifest is never empty: read takes a run of tabs as one.
row_chips() { # flac_chips -> MP3_CHIPS, FLAC_CHIPS
  local c m found
  MP3_CHIPS=("${CHIP_LIST[@]}")
  FLAC_CHIPS=()
  [ "$FLAC" = 1 ] || return 0
  IFS=',' read -r -a FLAC_CHIPS <<< "$1"
  for c in ${FLAC_CHIPS[@]+"${FLAC_CHIPS[@]}"}; do
    found=0
    for m in "${MP3_CHIPS[@]}"; do [ "$m" = "$c" ] && found=1; done
    [ "$found" = 1 ] || MP3_CHIPS+=("$c")
  done
}

rows=0 total=0
while IFS=$'\t' read -r release sid_path subsong rec_stem categories status notes flac_chips; do
  case "$release" in ''|\#*) continue ;; esac
  [ "$status" = "ok" ] || [ "$ALL" = 1 ] || continue
  rows=$((rows + 1))
  row_chips "${flac_chips:-}"
  total=$((total + 1 + ${#MP3_CHIPS[@]} + ${#FLAC_CHIPS[@]}))
done < "$MANIFEST"
echo "== fetch-soasc: $rows tunes -> $total files, dest $DEST$([ "$DRY" = 1 ] && echo ' (dry run)')"

n=0
while IFS=$'\t' read -r release sid_path subsong rec_stem categories status notes flac_chips; do
  case "$release" in ''|\#*) continue ;; esac
  [ "$status" = "ok" ] || [ "$ALL" = 1 ] || continue
  n=$((n + 1))
  row_chips "${flac_chips:-}"
  dir=$(dirname "$sid_path")
  stem=$(basename "$sid_path" .sid)
  [ "$rec_stem" = "=" ] && rec="$stem" || rec="$rec_stem"
  tsub=$(printf '_T%03d' "$subsong")
  echo "[$n/$rows] $sid_path (subsong $subsong)"
  fetch_one "$BASE/$release/SID/$sid_path" "SID/$sid_path" sid || true
  for chip in "${MP3_CHIPS[@]}"; do
    mp3="$dir/$rec$tsub.sid_$chip.mp3"
    fetch_one "$BASE/$release/MP3/$mp3" "MP3/$mp3" mp3 || true
  done
  for chip in ${FLAC_CHIPS[@]+"${FLAC_CHIPS[@]}"}; do
    flac="$dir/$rec$tsub.sid_$chip.flac"
    fetch_one "$BASE/$release/FLAC/$flac" "FLAC/$flac" flac || true
  done
done < "$MANIFEST"

echo "== done: $have already present, $fetched fetched$([ "$DRY" = 1 ] && echo ' (dry)'), $bad refetched after mismatch, $failed failed"
if [ "$failed" -gt 0 ]; then
  printf '  failed: %s\n' "${FAILURES[@]}" >&2
  echo "the mirror is flaky; rerun to retry only the failures" >&2
  exit 1
fi
[ "$DRY" = 1 ] || du -sh "$DEST" 2>/dev/null || true
