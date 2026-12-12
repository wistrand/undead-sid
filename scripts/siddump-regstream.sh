#!/usr/bin/env bash
# Convert a .sid tune to a .regstream trace fixture via siddump (Cadaver's register-dump
# tool, github.com/cadaver/siddump, BSD-3-Clause; checked 2026-07-13).
#
# USER-RUN DEV TOOLING ONLY (CLAUDE.md Invariants): siddump
# executes the tune's 6502 player and logs register writes; it contains no SID sound
# emulation, so it cannot contaminate the chip model. It is never part of the serving
# pipeline or the shipped binaries, and is retired when our own player lands (phase 3),
# where its dumps double as a one-time cross-check of our player.
#
# Timing caveat (accepted for fixtures): siddump reports per-frame register STATE, not
# the individual write sequence, so this converter emits one canonical-order write set
# per frame (freq, pulse width, ADSR, then control, per voice, then filter/volume) at
# frame-boundary cycles. Intra-frame write order and sub-frame timing are lost; our own
# player (phase 3) supersedes this.
#
# Usage: ./scripts/siddump-regstream.sh TUNE.sid SECONDS [SUBSONG] > out.regstream
# Needs: siddump in PATH (or SIDDUMP=/path/to/siddump), python3.
set -euo pipefail

if [ $# -lt 2 ]; then
  echo "usage: $0 TUNE.sid SECONDS [SUBSONG] > out.regstream" >&2
  exit 2
fi
SIDDUMP="${SIDDUMP:-siddump}"
command -v "$SIDDUMP" >/dev/null 2>&1 || {
  echo "siddump not found; install from github.com/cadaver/siddump or set SIDDUMP=" >&2
  exit 1
}
TUNE="$1"
SECONDS_ARG="$2"
SUBSONG="${3:-0}"

# The converter program is passed via -c (NOT a `python3 -` heredoc, which would steal
# stdin from the pipe carrying siddump's output).
CONVERTER="$(cat <<'PY'
# Parse siddump's per-frame table into .regstream lines on stdout.
import re
import sys

PAL_FRAME_CYCLES = 312 * 63

def hex_or_none(tok):
    tok = tok.strip("()$")
    if not tok or "." in tok:
        return None
    try:
        return int(tok, 16)
    except ValueError:
        return None

# Filter type column ("Off", "Low", "Bnd", "Hgh" and combinations) -> $18 mode bits.
TYP_BITS = {"low": 0x10, "bnd": 0x20, "hgh": 0x40}

def typ_to_mode(tok):
    t = tok.lower()
    if "." in t:
        return None
    bits = 0
    for name, bit in TYP_BITS.items():
        if name in t:
            bits |= bit
    for ch, bit in (("l", 0x10), ("b", 0x20), ("h", 0x40)):
        if re.search(rf"(^|\+){ch}($|\+)", t):
            bits |= bit
    return bits

print(f"# siddump-derived .regstream: {sys.argv[1]} subsong {sys.argv[2]}")
print("# Frame-granular timing (see scripts/siddump-regstream.sh header); PAL frame = 19656 cycles.")

last = {}

def emit(cycle, addr, val):
    if last.get(addr) == val:
        return
    last[addr] = val
    print(f"{cycle} {addr:02X} {val:02X}")

for line in sys.stdin:
    if not line.startswith("|"):
        continue
    cols = [c.strip() for c in line.strip().strip("|").split("|")]
    # Expected: frame | voice1 | voice2 | voice3 | filter [ | ... ]
    if len(cols) < 5 or not cols[0].split():
        continue
    try:
        frame = int(cols[0].split()[0])
    except ValueError:
        continue  # header/separator rows
    cycle = frame * PAL_FRAME_CYCLES
    for v in range(3):
        toks = cols[1 + v].split()
        if len(toks) < 4:
            continue
        base = v * 7
        # Column layout per voice: Freq Note/Abs WF ADSR Pul; the note render varies,
        # so take freq from the front and wf/adsr/pul from the back.
        freq = hex_or_none(toks[0])
        wf, adsr, pul = (hex_or_none(t) for t in toks[-3:])
        if freq is not None:
            emit(cycle, base + 0, freq & 0xFF)
            emit(cycle, base + 1, freq >> 8)
        if pul is not None:
            emit(cycle, base + 2, pul & 0xFF)
            emit(cycle, base + 3, (pul >> 8) & 0x0F)
        if adsr is not None:
            emit(cycle, base + 5, adsr >> 8)
            emit(cycle, base + 6, adsr & 0xFF)
        if wf is not None:
            # Control register: always emit (gate re-writes matter even if identical).
            last.pop(base + 4, None)
            emit(cycle, base + 4, wf)
    ftoks = cols[4].split()
    if len(ftoks) >= 4:
        fcut, rc, typ, vol = ftoks[0], ftoks[1], ftoks[2], ftoks[3]
        fc = hex_or_none(fcut)
        if fc is not None:
            # siddump prints the cutoff as a 16-bit value with the 11-bit register in
            # bits 15..5, i.e. ($16 << 8) | ($15 << 5) (verified against Delta's sweep:
            # values 0D00..7C00, low byte always 00 since players rarely write $15).
            fc11 = fc >> 5
            emit(cycle, 0x15, fc11 & 0x07)
            emit(cycle, 0x16, (fc11 >> 3) & 0xFF)
        r = hex_or_none(rc)
        if r is not None:
            emit(cycle, 0x17, r)
        mode = typ_to_mode(typ)
        v = hex_or_none(vol)
        if mode is not None or v is not None:
            prev = last.get(0x18, 0)
            new_mode = mode if mode is not None else prev & 0x70
            new_vol = v if v is not None else prev & 0x0F
            emit(cycle, 0x18, new_mode | (new_vol & 0x0F))
PY
)"

"$SIDDUMP" "$TUNE" -t"$SECONDS_ARG" -a"$SUBSONG" | python3 -c "$CONVERTER" "$TUNE" "$SUBSONG"
