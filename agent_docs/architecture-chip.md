# Architecture: the chip model

`crates/sid-core/`: the MOS 6581/8580, clocked per chip cycle, driven by cycle-stamped
register writes. Read "Chip model: settled facts" below before changing any chip
parameter, and "The cycle's cost" before changing `Sid::clock` or anything it calls.
How each fact was reached is in
[findings-measurements.md](findings-measurements.md); how to measure a change is in
[architecture-validation.md](architecture-validation.md).

## What the SID is

A deterministic chip: 3 oscillators (saw/triangle/pulse/noise LFSR) with hard sync and ring
modulation, per-voice ADSR envelopes with well-documented hardware quirks, and ONE shared
analog multimode filter (the nonlinear, per-unit-variable part). 29 registers at
$D400-$D41C, 25 writable; a write address fits in 5 bits. Music is a program poking these
registers, nominally at the ~50 Hz PAL frame rate, up to kHz rates for sample playback
through the volume register (the digi trick).

The shared filter couples the voices, so the chip is one stateful unit: per-voice
render-and-sum is WRONG for it. Its natural input is a timestamped register-write stream,
order-sensitive and loss-intolerant (a lost gate-off is a stuck note; write order changes
envelope behavior).

## Where things live

| Piece                  | Where (`crates/sid-core/src/`)   | Role                                                                    |
|------------------------|----------------------------------|-------------------------------------------------------------------------|
| register file, `Sid`   | `chip.rs`                        | the 29 registers, routing, voice 3 off, OSC3/ENV3 readback, DC and AC coupling |
| oscillators            | `oscillator.rs`                  | accumulator, waveforms, combined waveforms, LFSR, sync, ring mod         |
| `Readback`             | `readback.rs`                    | OSC3, ENV3 and the bus without the sound, for the player hosts, per chip |
| envelope               | `envelope.rs`                    | ADSR with the rate counter, the delay bug, a host-side clear               |
| filter                 | `filter.rs`                      | two-integrator loop at the chip clock, per-revision `FilterParams`       |
| C64 output path        | `analog.rs`                      | the board's output stage, used when comparing against recordings         |
| `SidRunner`            | `runner.rs`                      | the one clock, event queue and resampler behind every consumer; PAL unless built `with_clock` |
| traces                 | `trace.rs`                       | the `.regstream` text format                                             |
| snapshot               | `snap.rs`, `SidRunner::snapshot` | chip state + absolute cycle, versioned (`SNAP_VERSION`)                  |
| wasm ABI               | `wasm_abi.rs`                    | the `ev_*` exports, wasm32 only                                          |
| the guide              | `guide.rs`, `../guide/*.md`      | the chip and its techniques told to an outside reader, with examples     |

`SidRunner` is the single implementation of cycle-to-sample bookkeeping. The native
renderers, the wasm kernel and the instrument all go through it. A restored snapshot is
bit-identical to an uninterrupted run once the resampler history has refilled
(`runner::resync_settle_samples`).

The same source is built natively and to wasm32 (`scripts/build-sid-wasm.sh`). The chip is
deterministic, so native and wasm renders of one trace must be bit-identical: assert
equality, no tolerance bands. `./scripts/verify-wasm.sh` checks it: twenty cases (seeded
random writes at three sample rates with snapshots hashed and one restored, and the
fixtures, both models) played natively by `core_probe parity` and through the `ev_*`
ABI from Node by `scripts/wasm-parity.mjs`, the hashes compared. Always run it after a
change to the chip, the runner or the resampler; it is not part of `cargo test`, which
has no wasm runtime. The two sides hold the same loop: change them together. That is why the runtime path uses no host libm. The `ev_*`
ABI and the snapshot format are contracts (see [CLAUDE.md](../CLAUDE.md) "Invariants").

For displays and for muting a voice, none of it on the chip, in the snapshot or in the
`ev_*` ABI:

- `Sid::voice_output` and `Sid::filter_output`: what a voice and the filter gave in the
  last clocked cycle, before the volume. The voice's waveform is taken about mid code
  on both chips: the pedestal the 6581's mix adds (`VOICE_ZERO_6581`) is left out.
- `Sid::set_muted`, `SidRunner::set_muted`: voices left out of the mix. A muted voice runs
  on, so sync, ring modulation, OSC3 and ENV3 do not change. `SidRunner::restore` applies
  it again.
- `FilterParams::response`: the filter's gain at a frequency, to draw its curve. It leaves
  out `input_a2` and `fc_mod`, so it holds for a quiet signal. Never call it in the sample
  path: it uses libm.

The guide (`sid_core::guide::CHIP` and `TECHNIQUES`, the two files in
`crates/sid-core/guide/`) says what the chip does, what the model does of it and what
each statement rests on, in plain words, for a program that explains the chip to a
person: the MCP server of the plugin repository serves the two texts as they are. It
repeats facts of "Chip model: settled facts" and "The 6581 model" below, so:

- Always change the guide when a row of those tables changes, a PROVISIONAL is settled
  or a number in it moves.
- Never put a number about the model in the guide without a line in
  `crates/sid-core/tests/guide.rs` that holds it: the test reads every example off the
  page and plays it. A statement about a recording names the tune and is not tested.
- Never write into it what an emulator does, or a fact from general knowledge as if it
  were measured here: it says "not looked at in this project" where that is so.

## The cycle's cost

`Sid::clock` runs a million times a second for each chip, and `SidRunner::process`
calls it. Read this before changing either, or anything they call. What the cycle
leaves out, and the rule that keeps each shortcut exact:

| Shortcut                                  | Where                                                             | The rule                                                                                               |
|-------------------------------------------|-------------------------------------------------------------------|--------------------------------------------------------------------------------------------------------|
| envelopes clocked only when one is due    | `Sid::env_lag`, `env_due`; `Envelope::cycles_to_event`, `advance` | always `flush_envelopes` before an envelope's registers or counters change, `retime_envelopes` after; settled envelopes advance in O(1) |
| the mix's terms worked out at the write   | `Sid::derive_mix` (`i32` masks and `voice_zero`)                  | always call it after `$17`, `$18`, the muted voices or a DC level change                               |
| filter coefficients and taps at the write | `Filter::set_fc`, `set_res`, `set_mode`, `sync_registers`, `clock_cached` | always sync after `$15`-`$18`, `set_params` or a restore; `clock_biased` still checks its own cache |
| 6581 `fc_mod` knot interval cached        | `Filter::fc_seg` (`FcSeg::update`)                                | always invalidate in `Filter::derive`; exact over `[lo, hi)` (128-step intervals) and clamped ends     |
| input distortion reuses `a2 * xn * xn`    | `Filter::clock_cached`                                            | multiplying by `-0.5` changes only sign and exponent (exact for normal `f64`)                          |
| accumulators left-aligned in bits `31..8` | `Oscillator::acc`, `freq_step`, `pw_thresh`                       | shift back in `save`, `load`, `cycles_to_msb_rise`, `advance`; wraparound is a plain `wrapping_add`    |
| waveform dispatch pre-encoded on write    | `Oscillator::wave_mode`, `encode_wave_mode`                       | always update in `set_ctrl` and `load`; splits plain vs ring triangle and test-forced pulse            |
| the noise output kept beside its register | `Oscillator::noise`                                               | always set it where `lfsr` is written                                                                  |
| test bit and hard sync looked at when set | `Oscillator::tick_all`, `tick_all_noise`                          | the short path is the long one with no test bit and no sync; one joint test calls `tick_all_noise` cold |
| one waveform alone read straight off      | `Oscillator::update_output_from`                                  | `combined` holds the rule for any selection; the single ones must read as it does                      |
| the fitted table read with the AND word   | `Oscillator::combined`, `pulse_tri_table`                         | a low pulse leaves nothing high: the table's first entry must be zero (a test holds it)                |
| the table read with the sawtooth alone    | `Oscillator::combined`, `saw_tri`                                 | returns before the AND; a low pulse is zero by the code, not by a table                                |
| the noise register emptied on its clock   | `Oscillator::tick_noise`, `advance`                               | always the same rule in both: `advance` works out the accumulator at each clock                        |
| the cycle of the next queued write        | `SidRunner::next_event`                                           | always set it where the queue changes                                                                  |
| no calls in the cycle                     | `#[inline(always)]` down from `SidRunner::tick_cycle`             | a new function on the path gets it too                                                                 |

- An envelope's value is never late: a step is taken in the cycle it falls in. Its
  counters are late by `env_lag` cycles between steps, so never read them from
  `Sid::env` directly: `Sid::caught_up` gives an envelope with the cycles it is owed,
  as `envelope_rate_counter` and the snapshot use.
- A settled envelope (holding at its sustain level, or at zero) is left for
  `SETTLED_STRIDE` (`1 << 30`) cycles at a time; `Envelope::advance` computes the missed
  rate-counter and exponential-divider matches in O(1), so `sync_envelopes_inner` does not
  wake during holds or silence and snapshots stay cheap.
- None of it is in the snapshot or the `ev_*` ABI: every such field is derived, and
  `Sid::load_with_clock` works them out again.
- Always check a change here with `core_probe golden` before and after (the text must
  be the same) and the tests that hold each rule: `the_envelopes_are_never_late`,
  `the_value_holds_for_the_cycles_the_envelope_says_it_can_be_left`,
  `advancing_is_clocking_that_many_times`,
  `settled_advance_matches_clocking_for_long_stretches_and_arbitrary_counters`,
  `cached_filter_matches_direct_reference_bit_for_bit`,
  `one_waveform_alone_reads_as_the_rule_for_any_selection_does`,
  `the_noise_output_is_kept_with_the_register`,
  `the_three_count_alike_with_and_without_the_rare_bits_looked_at`.
- The cycle is bound by the number of instructions in it, not by a chain of slow
  ones: a dozen more instructions show as a few percent. The figures, and what was
  tried and did not pay, are in "The core's cost for each cycle" in
  [findings-measurements.md](findings-measurements.md).
- Never replace `/ FULL_SCALE` in the mix with a multiplication: the constant is not a
  power of two, so the samples would change, and the division is not what the cycle
  waits for.
- Clocking the chip in stretches between writes and envelope steps was tried
  (2026-12-28) and not kept: exact, but slower native for a sounding chip ("The chip
  clocked in stretches" in [findings-measurements.md](findings-measurements.md)).
- Leaving the filter's cycle out once it has come to rest at a DC level, not only at
  zero, was tried (2026-12-29) and not kept: exact, 43 % off a 6581 with a voice routed
  and nothing sounding, and nothing off a tune ("A settled filter left alone" in
  [findings-measurements.md](findings-measurements.md)). Two facts from it hold for the
  code as it is:
  - The conversion of the filter's input (`routed as f64`) can make every cycle wait
    for the one before, depending on how the code around it is arranged. Always read
    the filtered rows of `core_probe bench` in all four columns after rearranging the
    cycle; the same section has a conversion that cannot do it.
  - With nothing routed, the filter is not idle for seconds after a note at a low
    cutoff: its low-pass integrator falls to exact zero by a factor of 1 - w * w a
    cycle once the band-pass one is under `TINY`. Shortening that changes samples in
    their last bits. Open.
- Open: a voice whose envelope stands at zero still runs its oscillator in every cycle
  (inferred as the next gain, and not a small change: sync, ring modulation and OSC3
  all read it). The wasm build has no SIMD, so its stage-2 sums are scalar; `simd128`
  would be a decision about which hosts can load the module.

## The chip core, by subcomponent

| Subcomponent           | Fidelity target                        | Source of truth                                   | Verification                                        |
|------------------------|----------------------------------------|---------------------------------------------------|-----------------------------------------------------|
| Oscillators, sync, ring mod | bit-exact                         | datasheet + die-level RE literature                | unit vectors from published docs; trace determinism  |
| Noise LFSR             | bit-exact                              | published LFSR analysis                            | period + tap assertions                              |
| ADSR envelope          | bit-exact incl. documented quirks (rate counter, delay bug) | published envelope internals analyses | state-machine unit tests from the literature         |
| Combined waveforms     | inside what the recordings show        | a waveform folded off a SOASC recording            | findings 2026-12-28; distance on manifest tunes      |
| DAC nonlinearity       | linear; the 6581 ladder is not modeled | published measurements                             | none on its own: "The 6581 model"                    |
| Filter                 | inside real-chip variance, per revision| die-derived circuit topology + fits from SOASC     | response curves + SOASC spectral metric              |
| C64 output path        | modeled (board op-amp + RC)            | schematics                                         | included in the SOASC comparison chain               |

The oscillators' one fact not from the literature: the sense of the ring bit, read off
recordings of both chips ("Chip model: settled facts").

Sequencing decision: 8580 first (more linear filter, better documented, less unit variance),
then 6581 as fitted parameter-set personalities. Shipping distinct chip personalities as
selectable variants is a feature (the chip lottery, as a patch), not scope creep.

The filter is forward circuit modeling (two-integrator loop, saturating stage, cutoff-DAC
mapping) with a small parameter set fitted per revision. It is the only subcomponent without a
bit-exact finish line; its acceptance test is the SOASC metric below.

## Chip model: settled facts

Facts established by measurement against SOASC recordings, with the falsified alternatives
recorded so nobody re-litigates them. PROVISIONAL marks what is still a stand-in.

| Behavior                | Model                                                       | Settled by                                                                 |
|-------------------------|-------------------------------------------------------------|----------------------------------------------------------------------------|
| Pulse comparator        | high while acc >= pw; pw=0 constant high                    | flipping it collapsed Kentilla's pw=0 combined arps (0.80 -> 5.67)          |
| Noise + tri or saw      | AND + two-pass pull-down (PROVISIONAL)                      | never checked on either chip                                                |
| `$31`; 8580 `$71` too   | the chip's table read with the sawtooth alone (`saw_tri`)   | `$31` folded off Exon_Runner on both chips, to 0.022 each, 2026-12-28       |
| `$51`, `$61`            | a fitted table per chip (`pulse_tri_table`)                 | `$51` folded off Antics; Kentilla 1.005 -> 0.440 (8580), 2026-12-28         |
| Noise + pulse           | 8580: a low pulse empties the noise register (PROVISIONAL)  | Verdict_Intro 1.225 -> 0.324 (8580), 2026-12-28; worse on the 6581          |
| Waveform select 0       | the DAC keeps its level, without end (PROVISIONAL; below)   | Switchblade and thirteen more tunes, 2026-12-30                             |
| Ring modulation         | the triangle is turned over while the source's top bit is 0 | waveform correlation on 23 tunes, both chips, 2026-12-30; see below         |
| 6581 volume register    | sixteen measured steps (`VOLUME_STEPS_6581`), not a line    | each value's level on 13 R4 recordings, to 0.013; the 8580's are even       |
| Voice zero              | 6581: DAC code 1536; 8580: DAC code 2400 (`VOICE_ZERO_*`)   | 6581: three ways, 2026-12-30; 8580: four ways, 2027-01-02                  |
| Filter tap signs        | low-pass and high-pass inverted, band-pass not; see below   | waveform against 70 recordings, both chips, 2026-12-30                      |
| Routed voices' DC       | goes through the filter with them, on both chips; see below | Savage, Turbo Outrun: samples upside down otherwise, 2026-12-30             |
| Voice 3 off, its DC     | 6581: gone with the voice; 8580: kept (PROVISIONAL)         | published voltmeter readings of an R1; Hawkeye at 15.3 s, 2027-01-02        |
| A host's own routing write| `Sid::write_held`: no step; never for a tune's write        | the grain engine's bypass, 2027-01-02                                       |
| 8580 filter cutoff      | linear, base 30 Hz + 6.0 Hz/step                            | transfer measurement on RoboCop 3: null at ~420 Hz for fc=64                |
| 8580 notch depth        | `notch_leak` 0.04 (BP-phased residue, eps*Q = -20 dB)       | measured null ~20 dB deep; an ideal SVF null is 25+ dB too deep             |
| 8580 resonance          | Q 0.707 to 2.4 linear in res                                | measured null width matches Q 2.4 exactly (-10.7 dB at +-6 percent)         |
| Filter input distortion | x + 0.2x^2 - 0.1x^3 on normalized input (`input_a2`)        | intermodulation sweep optimum on RoboCop 3; neutral on all other tunes      |
| Test bit and envelope  | none: the test bit resets the oscillator only (see below) | 15 tunes score the same or better without a drain; RoboCop 3's bass is at level a frame after the test frame |
| CIA default rate        | 60 Hz (latch 16421) when a CIA tune never programs it       | forcing 50 Hz made Wizball measurably worse                                 |
| CIA rate tracking       | LIVE: the player re-samples the latch after every play call | Galway programs the timer from the play routine; load-time-only was 3x slow |
| 6581 cutoff             | measured table (`cutoff_knots`), flat near 290 Hz to fc ~770 then 3.5x per 256 steps; moved by the signal (`fc_mod`) | `--tf` per-setting fits on ten R4 recordings; see "6581 cutoff curve" and "6581 signal-dependent cutoff" |
| 6581 personality        | `lp_leak` 0.03, `hp_gain` 0.58, `fc_mod` 1000, q_max 1.2    | one chip, the MOS6581R4 capture; see "The 6581 model" below                |

The test bit and the envelope: the test bit resets the oscillator and leaves the envelope
alone, as the die's logic has it. From 2026-07-13 to 2026-12-19 the model drained the
envelope while the bit was held, fitted to RoboCop 3 under stick v1. Rawsynth, which pulses
the bit 7,800 times a second under a held note, came out near silent, and without the drain
every tune that holds the bit scores the same or better on both chips, RoboCop 3 included
(see "The test bit and the envelope" in
[findings-measurements.md](findings-measurements.md)). `Sid::clear_envelopes` is the
host-side way to silence the chip at once; no register write does it.

Falsified (do not retry without new evidence): an envelope drained by the test bit
(above; instant, or after any hold from 128 to 10,000 cycles, each scored worse than
none), LFSR leak-to-zero under test
(scored worse in July 2026; the reason given then, that the silent hard-restart burst is
a drained envelope, no longer stands, so why the burst is silent is open), envelope
rate-counter phase as a fit knob (physically real power-on unknowable, plumbed as
`set_env_phase`/`--envphase`, metrically invisible at 32-band resolution), and cutoff
base 150 (an artifact of pre-fine-alignment fitting on Delta; Delta is indifferent).

Settled (was listed here as falsified on an earlier stick): per-voice DC offsets on the
8580 (`VOICE_ZERO_8580 = 2400`, 2027-01-02). On 2026-12-28 the attack step was measured
on Parallax; on 2027-01-02 four independent measurements on CSG8580R5 recordings
converged on 2380 to 2455 (Parallax attack step, Parallax release-cut LFSR wrap step,
To Be on Top open-envelope digi boost, and Dazzler ring-modulated voice 3), and 2400
minimizes the 17-tune sweep ("Partial routing and the 8580 voice zero" in
[findings-measurements.md](findings-measurements.md)). The volume DC is a different
thing and does split by voice on both chips, see `VOICE_DC_SHARE_6581` and
`VOICE_DC_SHARE_8580` in `chip.rs` and the next paragraph.

The filter's taps have signs (`Filter::clock_biased`, 2026-12-30): low-pass and
high-pass come out inverted against a voice that goes past the filter, band-pass does
not, as a loop of two inverting integrators gives. The loop itself is the textbook one;
only the taps are read so. No mode's magnitude response depends on it, so nothing that
measures the filter alone sees it, and neither does the distance on a tune whose voices
are all filtered: it shows where a filtered voice sounds against an unfiltered one, or
against volume-register samples. It was found with the waveform line of the harness
(Dazzler 0.25 to 0.91 held to one line; the mean of 35 tunes 0.52 to 0.71 on the 6581
and 0.55 to 0.79 on the 8580, the distances 3.87 to 3.75 and 3.08 to 2.79 dB). The DC
share a routed voice takes with it goes in with the voice's sign, so the low-pass hands
it back turned over: three voices routed under the low-pass leave the volume DC at its
size the other way up, which is why such a tune's samples keep their level and come
out inverted, as the recordings have them. Never judge either by a distance alone.
Partial routing checked 2027-01-02 ("Partial routing and the 8580 voice zero"): on the
8580, 1 voice under LP (To Be on Top, idle) and 3 under LP+BP (Turbo Outrun) both give
about 0.38, within 0.01 dB mean of 1/3; on the 6581, 0 routed matches `VOLUME_DC_6581`
within 3 %, 1 under LP (To Be on Top, Great Giana Sisters) wants about 0.25 (matching
Beyond Castle Wolfenstein R4's 0.23), and 3 under LP+BP (Turbo Outrun) wants about
0.37, so one scalar share cannot fit both on the 6581 (likely a filter-mode DC offset
or nonlinear filter bias). PROVISIONAL: both shares kept at 1/3, and the notch leak's
sign against the band-pass tap ([findings-measurements.md](findings-measurements.md),
"The filter's sign").

A voice with no waveform selected keeps the level it had, without end
(`Oscillator::update_output_from`, PROVISIONAL, 2026-12-30). Before, the level fell to
zero in about 1 ms. Switchblade leaves its voices there for a frame at a time with the
envelope up, and both chips' recordings fit a level kept 80 ms or longer; the fall was a
thump no recording has. Thirteen more tunes, found with the `nowave_scan` example and
scored against FLAC recordings, put the time at a second or longer on both chips: 23 of
26 distances fall with the level kept. About 13 % of HVSC (7,726 of 60,557 files) does
this heavily, so the rule is not a corner. Open: how long a real chip keeps the level;
nothing measured bounds it from above. A hold with an end is new per-voice state, which
changes the snapshot format ([findings-measurements.md](findings-measurements.md),
"Switchblade" and "No waveform under an open envelope: thirteen more tunes"). The level
kept is the one the DAC last had, with one exception: see the ring-modulated triangle
below.

Ring modulation turns the triangle over while the source's top bit is 0
(`Oscillator::triangle_from`, 2026-12-30). Published descriptions, none from the die, say
while it is 1; the model had that until then. The two differ only in the sign of the
voice, which a spectral distance sees only where voices are locked in phase, so it was
read off the waveform: the model's against the recording's in the time domain, on 23
tunes. Every tune rises or stays; Dazzler's correlation goes from 0.42 to 0.63 on the
6581 recording and 0.29 to 0.57 on the 8580's. Mirroring every waveform but the pulse
instead collapses Parallax and Kentilla, so it is the ring alone. Never turn it back on
a distance alone: Noisy Pillars 2015 and CiaTno score worse with it and their waveforms
do not. Delta Run was worse with it on both chips because of a second fault it
uncovered, the filter's sign (below), and is better than before both with that changed.
Bionic Commando (8580) was worse with it by distance and by waveform only because of
un-reset voice 1 ring-source phase over 0.958 s at 2851.5 Hz (diagnosed 2027-01-02;
"Three waveform outliers diagnosed" in
[findings-measurements.md](findings-measurements.md)). PROVISIONAL beside it: a write that
takes waveform and ring bit from such a voice leaves the plain triangle's level on the
DAC (`Oscillator::set_ctrl`), fitted to two tunes.

The voice zeros and the 6581's volume steps (`VOICE_ZERO_6581 = 1536`,
`VOICE_ZERO_8580 = 2400`, `VOLUME_STEPS_6581` in `chip.rs`, 2026-12-30 and 2027-01-02):
neither chip counts a voice's level from mid code, so every note carries its envelope
as a pedestal (of opposite sign on the two revisions) and a voice held under an open
envelope moves the level the volume register scales; and the 6581's volume register
steps are not evenly spaced. Open: what three voices at the top of the DAC give on the
6581 (the model: 2.4 times the idle level; recordings of one setup: 1.07 to 1.76)
([findings-measurements.md](findings-measurements.md), "Held voices under
volume-register samples", "The joint fit", and "Partial routing and the 8580 voice
zero").

Vindicated under suspicion: hard-sync semantics, the player's write timing (a unison lead
pair matches the recording nearly cycle-for-cycle), bass-pulse harmonic ratios, and the
LFSR taps/output mapping.

The combined waveforms (2026-12-28, the four sections of that date in
[findings-measurements.md](findings-measurements.md)): pulse + triangle was read off a
recording, one cycle of a held note folded on its period, and a table fitted to it for
each chip. Which other selections read that table (`TABLED_8580`, `TABLED_6581`; `SAW_TABLED_*` for
the triangle + sawtooth tables) was chosen
by distance on two tunes each, which is weaker. Falsified there: the plain AND and the
two passes for `$51` on both chips; the published "the pulse clears the noise register"
as a rule for the 6581 (it made the one tune that tests it worse). Triangle + sawtooth was read off a second tune the same way on both chips and
follows the sawtooth alone, which no table read with the AND can give: its top bits on
the 8580, runs of five bits below the top one on the 6581. On the 8580 `$71` took the
same table by distance, PROVISIONAL; on the 6581 it did worse with it and keeps the
`$51` table. Open: `$71` on both chips (no tune holds it alone); noise + pulse on the 6581,
where two recordings disagree unless its register empties slowly (inferred); whether
the emptied noise register stays empty.
A tune gets the chip's rule as it is; the playable instrument fills the register before
a note ([architecture-instrument.md](architecture-instrument.md), "A note starts with a
noise register that can sound").

## The 6581 model

It is not the 8580 with another cutoff: the two share the digital core and the filter's
structure, and differ in the parameters below. It is one chip, the SOASC MOS6581R4; another
6581 can sound quite different (the R3 recordings read a 5 to 30 times higher cutoff).

| Part                               | State on the 6581                | Basis                                                                    |
|------------------------------------|----------------------------------|--------------------------------------------------------------------------|
| Oscillators, noise, sync, envelope | same code as the 8580, by design | the digital core is taken as the same, but for the rows on waveforms     |
| Cutoff curve                       | own, measured                    | ten tunes; extrapolated above fc 1408                                    |
| Signal-dependent cutoff (`fc_mod`) | own, fitted                      | 23 tunes; the strength is mostly set by the tunes that filter everything |
| Low-pass leak, high-pass gain      | own, fitted and measured         | 21 tunes; three tunes                                                    |
| Volume-register DC, noise floor    | own, measured                    | the step at volume-on; the recordings' lead-in                           |
| Resonance (`q_max` 1.2)            | own, weakly held                 | the fits read 1.5 to 2.4 at resonance 15, the metric has no preference   |
| Input distortion (`input_a2`)      | borrowed from the 8580           | never refitted, and fitted without `fc_mod`                              |
| Notch residue (`notch_leak`)       | borrowed from the 8580           | not measured on the 6581                                                 |
| Noise + triangle or sawtooth       | shared, PROVISIONAL              | the AND with two passes; never checked on either chip                    |
| `$51`, `$61`, `$71`                | its own table, fitted            | fitted to `$51`; the others by distance on two tunes each (2026-12-28)   |
| `$31`                              | its own rule, measured           | a run of five sawtooth bits; read off the R4 recording (2026-12-28)      |
| Noise + pulse                      | the AND, as before               | the 8580's rule scored worse here; two recordings disagree (open)        |
| Waveform select 0                  | shared, PROVISIONAL              | DAC keeps its level without end; real chips hold >= 1 s (2026-12-30)     |
| DAC ladders                        | not modeled                      | waveform DAC measured, steps 2 % short of doubling; see below            |

The waveform DAC was read off a plain sawtooth on the R4 recordings (2026-12-28,
[findings-measurements.md](findings-measurements.md)): the sawtooth falls by 2 % of its
height where bit 11 carries, 1 % at bit 10, half that at bit 9, as bit weights in a ratio
of about 1.96 give; the 8580's shows nothing. It is not in the model: tried the same day with a ratio of 1.95
and 1.96, it removes the steps from the fold and moves no tune's distance by more than
0.02 dB on 13 tunes, so it was left out. The envelope DAC is not read.

Of the two filterless tunes that scored badly on the 6581, Kentilla (1.28) was the
combined waveforms: 0.660 with the `$51` table. Parallax (1.580, and 1.349 on the 8580,
stick v3) is diagnosed and not fixed: its notes match, and the recordings step by about a
tenth of the wave's height each time an envelope rises, which a waveform DAC with its zero
off mid code gives (INFERRED). Moving the zero took it to 1.33 and 1.13; see "Parallax: a
waveform DAC that is not centred" in [findings-measurements.md](findings-measurements.md).
Fit that on both chips before adding 6581 circuitry or refitting the filter.
