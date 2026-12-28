# Research: the chip on a microcontroller

Whether this chip model can run in real time on a small board. It can, with changes
that this repository's rules do not allow here. It was done with a changed copy of
`sid-core`; nothing of it is in this repository. All figures below were measured on
the board on 2026-12-28 and are not taken again here.

## What was shown

- Board: Waveshare ESP32-P4 (RISC-V, 400 MHz, a single-precision FPU). Real time is
  1015 ns for each chip cycle.
- A PSID tune plays on it through the speaker: the 6502, the PSID host and one chip,
  with a screen. With a 6581 tune that uses the filter the audio task takes 80 % of one
  core. Confirmed by ear by the user.
- `sid-core` as it is does not: 2230 ns for a silent chip and 8700 to 11300 ns with the
  filter in use, 2.2 to 11 times too slow.

## What it took

Each step, ns for each chip cycle through a runner at 48 kHz:

| Step                                                                  | No filter  | Filter, 8580 | Filter, 6581 |
|-----------------------------------------------------------------------|------------|--------------|--------------|
| `sid-core` unchanged (`f64`)                                          | 3800-4000  | 8700-11300   | 8700-11300   |
| every `f64` an `f32`                                                  | 2150-2380  | 3460-3840    | 3460-3840    |
| the mix summed in `i32`, not `i64`                                    | 835-930    | 1100         | 1215         |
| divisions as products or in 32 bits                                   | 750-840    | 1005         | 1120         |
| stage 1 folded on its symmetry, stage 2 with 32 taps for 64           | 710-800    | 960          | 1075         |
| the chip clocked in stretches between writes and envelope steps       | 575-675    | 830          | 945          |
| the filter with less arithmetic, the 6581's cutoff held for 8 cycles  | 560-660    | 795          | 825          |

- The largest single cost was not the doubles: `i64` to float is a library call on
  that core, once in every cycle.
- The port needed no `std`: the queue comes from `alloc`, and `trace.rs`, `analog.rs`
  and the wasm ABI are left out. The only math functions used are in the filter's
  drawn response, not in the cycle.

## Caveats

- **It is not this chip bit for bit.** The copy is not deterministic against
  `sid-core`, and is not held to `core_probe golden`.
- **`f32` leaves DC behind.** On held notes the `f32` copy is 90 to 129 dB under the
  `f64` signal, on releasing notes only 37 to 40 dB: the output coupling's state stops
  moving once a step is under half a unit in its last place (inferred from the
  arithmetic, not traced).
- **The band's top is given up.** The 32-tap stage 2 is flat to 16 kHz and 6 dB down
  at 24 kHz, and lets 28 to 32 kHz fold onto 16 to 20 kHz, 20 dB down or more.
- **The 6581's filter is approximated.** The cutoff that follows the signal is read
  every 8 cycles: 52 dB under the signal on a stress run. Not judged by ear on its own.
- **Not everything is fast.** Sync, the test bit and combined waveforms go cycle by
  cycle (800 ns without the filter); with the filter in use that case is at or over
  real time.
- **One chip, PSID only.** No RSID, no Sidplayer music, no second chip, no instrument
  and no grain engine. The C64 output path (`analog.rs`) is left out.
- **Never validated.** No SOASC ratio was taken for the copy, so none of
  [findings-measurements.md](findings-measurements.md) applies to it.

## What came back here

- Clocking the chip in stretches is exact, and was tried here on 2026-12-28: no gain
  native, a few percent in wasm, so it was not kept ("The chip clocked in stretches"
  in [findings-measurements.md](findings-measurements.md)).
- The `f32` finding is a recorded reason to keep the chip's state in `f64`.
- Open: a `no_std` build of `sid-core` from this source. Not asked for.
