#!/usr/bin/env bash
# Fetch Klaus Dormann's 6502 functional test suite binary into crates/mos6502/testdata/
# (gitignored). The suite is GPL-3.0 (github.com/Klaus2m5/6502_65C02_functional_tests,
# checked 2026-07-13), so it is dev-side TEST DATA only: fetched on demand, executed as
# an opaque binary by tests/dormann.rs, never vendored into the repo or shipped. Our CPU
# core is implemented from instruction-set documentation, not from this suite's source.
#
# Writes:
#   crates/mos6502/testdata/6502_functional_test.bin   (64 KB image, loads at $0000)
#   crates/mos6502/testdata/6502_functional_test.lst   (assembly listing, for triaging traps)
#   crates/mos6502/testdata/dormann.meta               (start/success addresses for the test)
#
# Usage: ./scripts/fetch-dormann.sh
set -euo pipefail

RAW="https://raw.githubusercontent.com/Klaus2m5/6502_65C02_functional_tests/master/bin_files"
DEST="$(cd "$(dirname "$0")/.." && pwd)/crates/mos6502/testdata"
mkdir -p "$DEST"

fetch() { # name
  if [ -s "$DEST/$1" ]; then
    echo "have $1"
  else
    echo "fetching $1"
    curl -fSL --max-time 120 -o "$DEST/$1.part" "$RAW/$1"
    mv "$DEST/$1.part" "$DEST/$1"
  fi
}

fetch 6502_functional_test.bin
fetch 6502_functional_test.lst

size=$(stat -c%s "$DEST/6502_functional_test.bin")
[ "$size" -eq 65536 ] || { echo "unexpected .bin size $size (want 65536)" >&2; exit 1; }

# The suite documents PC=$0400 as the start; the success label is a `jmp *` trap whose
# address depends on the assembled version, so read it from the listing instead of
# hardcoding it.
# In the listing the success trap is the (macro-expanded) `jmp *` annotated
# ";test passed": e.g. "3469 : 4c6934  >  jmp *  ;test passed, no errors".
success=$(grep -iE '^[0-9a-f]{4} :.*jmp \*.*test passed' "$DEST/6502_functional_test.lst" \
  | tail -1 | cut -c1-4 | tr 'a-f' 'A-F')
[ -n "$success" ] || {
  echo "could not find the success label in the .lst; set it manually in dormann.meta" >&2
  exit 1
}
printf 'start=0400\nsuccess=%s\n' "$success" > "$DEST/dormann.meta"
echo "wrote dormann.meta: start=0400 success=$success"
echo "run: cargo test -p mos6502 --release"
