#!/usr/bin/env bash
# Cross-check OUR PSID player against siddump (plan-sid-instrument.md phase 3): dump the
# same tune both ways and compare the END-OF-FRAME register state (25 writable regs) per
# frame. Order/sub-frame timing legitimately differ (siddump is frame-granular and emits
# canonical write order; our player records real cycles), so state-per-frame is the
# meaningful equality. This is siddump's last job in the loop (the plan's one-time
# cross-check); the harness itself is self-hosted on our player.
#
# Usage: SIDDUMP=../siddump/siddump ./scripts/verify-player.sh TUNE.sid [SECONDS] [SUBSONG]
set -euo pipefail
cd "$(dirname "$0")/.."

TUNE="$1"
SECS="${2:-30}"
SUBSONG="${3:-0}"
SIDDUMP="${SIDDUMP:-siddump}"
command -v "$SIDDUMP" >/dev/null || { echo "siddump not found (set SIDDUMP=)" >&2; exit 1; }
cargo build -q --release -p sid-player --example psid_trace

OURS=$(mktemp)
THEIRS=$(mktemp)
trap 'rm -f "$OURS" "$THEIRS"' EXIT
./target/release/examples/psid_trace "$TUNE" "$SECS" "$SUBSONG" > "$OURS"
SIDDUMP="$SIDDUMP" ./scripts/siddump-regstream.sh "$TUNE" "$SECS" "$SUBSONG" > "$THEIRS"

python3 - "$OURS" "$THEIRS" <<'PY'
import sys

FRAME = 312 * 63

def states(path):
    regs = [None] * 25
    frames = []
    cur = 0
    for line in open(path):
        line = line.split("#")[0].strip()
        if not line:
            continue
        c, a, v = line.split()
        cycle, addr, val = int(c), int(a, 16), int(v, 16)
        f = cycle // FRAME
        while cur < f:
            frames.append(list(regs))
            cur += 1
        if addr < 25:
            regs[addr] = val
    frames.append(list(regs))
    return frames

ours, theirs = states(sys.argv[1]), states(sys.argv[2])
n = min(len(ours), len(theirs))
# Ignore registers siddump cannot see (it reports state, so write-only equivalence holds
# for all 25); compare where BOTH have observed a value.
mismatch = 0
checked = 0
worst = {}
for f in range(1, n):  # frame 0 differs by init-write conventions
    for r in range(25):
        a, b = ours[f][r], theirs[f][r]
        if a is None or b is None:
            continue
        checked += 1
        if a != b:
            mismatch += 1
            worst[r] = worst.get(r, 0) + 1
print(f"frames compared: {n-1}, register checks: {checked}, mismatches: {mismatch} ({100*mismatch/max(checked,1):.2f}%)")
if worst:
    rows = ", ".join(f"${r:02X}:{c}" for r, c in sorted(worst.items(), key=lambda kv: -kv[1])[:8])
    print(f"mismatches by register: {rows}")
sys.exit(0 if mismatch / max(checked, 1) < 0.02 else 1)
PY
