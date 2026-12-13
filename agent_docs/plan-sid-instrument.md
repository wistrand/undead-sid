# Plan: the SID instrument (a register-programmed chip kernel)

A faithful MOS 6581/8580 (SID) reimplementation as an instrument, structured to exercise the
architecture's under-tested seams: instrument-level stateful kernels, an order-sensitive event
wire class, and the backend-value invariant as a pass/fail probe. Unlike the DDSP flagship
(the host project's neural instrument), the SID puts near-zero pressure on
bandwidth and compute; its value is forcing the kernel VM and wire format to grow the event
semantics any future register-programmed or sequencer-driven instrument will need.

Status: phases 0 through 4 implemented. The chip (digital core + 8580 filter/analog layer,
`crates/sid-core/`), the split (wasm kernel + register-stream wire + GUI playback), our own PSID
player (`crates/sid-player/`, cross-checked 0.00% against siddump, now self-hosting the harness),
and live MPE patch mode with the headless jam probe. Current probe-set standing (see
"Measurement history" for the numbers): RE-BASED 2026-12-11. Three harness defects were
fixed ("Measuring stick v2"); on the corrected scale only Delta and Bionic Commando sit
well below 1.0 on the 8580, the rest are between 0.8 and 1.1, and RoboCop 3's parked
low-band residual turned out to be mostly capture-machine buzz. The chip parameters that matter are no longer fits but
measurements; see "Chip model: settled facts". Since this paragraph was written, the
dated sections under "Measurement history" record later work and take precedence: the
6581 cutoff curve and low-pass leak, volume-register DC, the RSID host and digi playback
(phase 5, stages 1 and 2), and two coverage sweeps. Still open: 6581 filter distortion,
NTSC, and the items under "Open questions / risks". Read
the host project's backend-value design doc first; the SID passes that invariant only in
specific modes (see "Backend-value check").

## Scope of this doc

This plan was written for a host project in which the SID is one instrument of a
client/backend split. This repo holds the chip, the CPU, the player, and the harness. The
sections "Architecture", "Wire format", "Kernel VM extension", "Backend-value check",
"Design-law and patent check", and the jam and GUI parts of "Phases" describe host code that
is not in this repo. Keep them as context for why `sid-core` has a wasm ABI and a snapshot
format. Paths like `src/...` and `tests/sid_split.rs`, the host client and host backend
commands, and docs such as design-backend-value.md and plan-ddsp-instrument.md are not here.

The ground rules (clean-room constraints) are in [CLAUDE.md](../CLAUDE.md) "Invariants".

## What the SID is, architecturally

Two things, and the split places them on opposite sides of the wire:

1. A deterministic chip: 3 oscillators (saw/triangle/pulse/noise LFSR) with hard sync and ring
   modulation, per-voice ADSR envelopes with well-documented hardware quirks, and ONE shared
   analog multimode filter (the nonlinear, per-unit-variable part). 29 registers at $D400-$D41C,
   25 writable; a write address fits in 5 bits. Music is a program poking these registers,
   nominally at the ~50 Hz PAL frame rate, up to kHz rates for sample playback through the
   volume register (the digi trick).
2. A player program: a .sid file from HVSC is 6502 code (init + play routines), not note data.
   Executing it is what generates the register stream. The running player is live, uncacheable
   program state; the chip itself is cheap enough to run anywhere.

So the natural wire representation is a timestamped register-write stream, and the natural split
is: chip model wholly client-side (shipped as a kernel), player wholly backend-side.

## What this exercises (and what it deliberately does not)

- The kernel VM's biggest untested assumption: current kernels are per-voice and param-driven.
  The SID is one instrument-level kernel with persistent global state (the shared filter couples
  the voices; per-voice render-and-sum is WRONG for this chip) consuming sample-accurately
  scheduled, order-sensitive events. This forces the VM API to grow: singleton instances and an
  event queue with cycle offsets, not block-boundary param sets.
- A traffic class the taxonomy lacks: register writes are order-sensitive and loss-intolerant
  (a lost gate-off is a stuck note; write order changes envelope behavior). Latest-value-wins
  does not apply. Never carry register frames on the lossy latest-value path; see wire section.
- A negative control for the cache path: onset caching a SID render is pointless (rendering is
  cheaper than lookup). The instrument should NOT use primitive #1, and the plan treats that as
  the backend-value invariant working, not as a gap.
- Patent discipline from an unusual angle: the tempting naive split (cheap local SID onset,
  accurate remote SID audio for the continuation) is the head/tail pattern in Cinesamples
  territory AND violates the no-onset-audio law. The chip being deterministic removes Law 1's
  decoherence rationale (two copies fed the same writes stay identical), which shows the law's
  force in the digital domain is protocol and patent discipline. The compliant design is
  unchanged: ship the model, stream the registers, never the audio.
- Not exercised: bandwidth and compute budgets. A busy register stream is ~5-10 kB/s and the
  chip model is a few percent of a core. Do not use this instrument to argue offload economics.

## Architecture (target state)

```
tune mode:  backend 6502 player (own implementation, live state) --RegFrame stream--> client SID kernel --> audio
live mode:  client MPE/GUI -> local register mapping -> client SID kernel (onset-critical writes never wait on the wire)
                 \-> NoteEvent/Control uplink --> backend jam state (shared machine, other players) --RegFrame--> merge
```

- `sid-core`: one Rust crate implementing the chip. Compiled twice from the same source: native
  into the backend/lib (tests, reference renders) and to wasm32 as the shipped client kernel.
  The chip is deterministic, so native and wasm renders of the same trace must be bit-identical;
  assert_eq across the split, no tolerance bands.
- Backend: `backend/models/sid.rs`, a sibling of `models/field.rs` and `models/neural.rs`: the
  6502 player loop generating RegFrames from live state (selected tune, subsong, jam input).
- Client: the SID kernel as a persistent instrument-level voice (like the field and neural
  voices), fed by the kernel VM's new event queue.
- Registry/catalog: a `sid` entry with the `streamed` flag; tunes could later surface as dynamic
  catalog entries the way --ddsp-model files do (one entry per tune or per tune collection).

## Wire format

New messages, additive prost fields only, no framing version bump:

- `RegWrite { offset_cycles: u32, addr: u8, val: u8 }` packed inside
  `RegFrame { seq: u32, base_cycle: u64, writes: Vec<RegWrite> }`. Cycle timestamps are in the
  chip clock domain (PAL 985248 Hz); the client maps them to sample offsets.
- `RegKeyframe { seq: u32, regs: [u8; 25], cycle: u64 }`: the full writable register snapshot,
  sent reliably and periodically. This is the "periodic reliable keyframes to bound drift" slot
  from analysis.md section 6: a late joiner or a post-loss resync applies the keyframe, then
  replays subsequent frames. (Inferred: keyframe alone is not a full resync for envelope state;
  see open questions.)

Delivery rules:

- Always send RegFrames on a reliable ordered stream in v0. Order-sensitive, loss-intolerant
  event data is the MIDI-uplink class, not the param class.
- Never route register data latest-value-wins. A later frame does not supersede an earlier one.
- Later (measured, not assumed): redundant-coded datagrams (2-3x, like the designed MPE uplink)
  if reliable-stream head-of-line delay proves audible at target RTTs. The digi trick (kHz-rate
  volume writes) is the stress case that will decide this.

## Kernel VM extension

The current VM (`client/kernel.rs`) exposes per-voice process + param setters. The SID needs:

- Singleton kernel instances with persistent state across the session (not per-note voices).
- An event API: (cycle_offset, addr, val) writes applied sample-accurately inside process().
- State snapshot in/out, for keyframe resync and for testing.

Design the extension so the existing per-voice kernels keep working unchanged; the SID is the
first user, not a rewrite of the kernel story.

## The chip core, by subcomponent

| Subcomponent           | Fidelity target                        | Source of truth                                   | Verification                                        |
|------------------------|----------------------------------------|---------------------------------------------------|-----------------------------------------------------|
| Oscillators, sync, ring mod | bit-exact                         | datasheet + die-level RE literature                | unit vectors from published docs; trace determinism  |
| Noise LFSR             | bit-exact                              | published LFSR analysis                            | period + tap assertions                              |
| ADSR envelope          | bit-exact incl. documented quirks (rate counter, delay bug) | published envelope internals analyses | state-machine unit tests from the literature         |
| Combined waveforms     | within published analytic models       | published combined-waveform studies                | spectral distance vs SOASC tunes that use them       |
| DAC nonlinearity       | modeled (non-monotonic ladder)         | published measurements                             | level-curve assertions                               |
| Filter                 | inside real-chip variance, per revision| die-derived circuit topology + fits from SOASC     | response curves + SOASC spectral metric              |
| C64 output path        | modeled (board op-amp + RC)            | schematics                                         | included in the SOASC comparison chain               |

Sequencing decision: 8580 first (more linear filter, better documented, less unit variance),
then 6581 as fitted parameter-set personalities. Shipping distinct chip personalities as
selectable variants is a feature (the chip lottery, as a patch), not scope creep.

The filter is forward circuit modeling (two-integrator loop, saturating stage, cutoff-DAC
mapping) with a small parameter set fitted per revision. It is the only subcomponent without a
bit-exact finish line; its acceptance test is the SOASC metric below.

## The player (our own, from scratch)

- A 6502 core in Rust. Never an existing player; a CPU core is fair game to implement fresh and
  is the most agent-friendly component here: Klaus Dormann's 6502 functional test suite gives
  full instruction coverage without authoring tests. (License checked 2026-07-13: the suite is
  GPL-3.0, not public domain as first assumed. It is dev-side TEST DATA: fetched on demand by
  `scripts/fetch-dormann.sh` into a gitignored dir, executed as an opaque binary, never
  vendored or shipped; the core is implemented from instruction-set documentation, not from
  the suite's source.)
  Landed early as phase-3 groundwork: the `crates/mos6502/` workspace crate (zero deps): all 151
  documented opcodes, NMOS decimal mode with its flag quirks, JMP-indirect and zero-page wrap
  bugs, NMOS RMW double write, cycle counts with page-cross/branch penalties. Undocumented
  opcodes panic; the common stable illegals land when a real tune needs them.
  `cargo test -p mos6502 --release` runs hand-authored quirk tests plus the Dormann suite
  (skips with a message if testdata is missing). Suite green 2026-07-13, first run.
- PSID subset first: flat 64 KB RAM, load, call init(subsong), call play at the frame rate or
  CIA-timer rate for multispeed tunes. No VIC, no banking. This covers the large majority of
  HVSC and everything the v0 manifest will include.
- RSID and digi tunes (raster IRQs, CIA tricks, full-machine dependencies) are explicitly
  deferred; if ever wanted, that is a separate full-machine phase, still our own implementation.
- The player is the backend model: running 6502 state is exactly the live, uncacheable,
  history-dependent computation design-backend-value.md demands. It also doubles as the trace
  generator for the validation harness.

## Validation: the SOASC harness

SOASC (Stone Oakvalley's Authentic SID Collection) is thousands of HVSC tunes recorded from real
chips across revisions. Mirror facts, verified 2026-07-13:

- Layout: `<https://ftp.acc.umu.se/mirror/media/Oakvalley/soasc/hvsc/>` has one directory per
  HVSC release (049 to 077), each with `MP3/`, `FLAC/`, and `SID/` trees organized by HVSC path.
  Release 049 is the full base run (all of HVSC 49); later releases hold only that release's
  additions. FLAC exists only for the later batches; the classics are MP3, 224 kbps mono
  44.1 kHz (fine for the level/EQ-tolerant metric; still treat codec-unreliable detail as
  unmeasurable).
- The `SID/` tree hosts the .sid files themselves, version-matched to the recordings, so the
  harness needs no separate HVSC fetch.
- Chips in the base run: MOS6581R3, MOS6581R4, CSG8580R5 (three recordings per subsong; the
  FAQ's R2/R4AR claim did not match the files). Recording name:
  `<stem>_T<subsong 3 digits>.sid_<chip>.mp3`.
- HVSC ships PSID conversions (`X_PSID.sid`) next to RSID originals (`X.sid`); SOASC recorded
  the RSID originals only. Pairing a conversion with the original's recording assumes the
  conversion drives identical register writes; spot-check per tune.
- The mirror server is slow and intermittently 302s on HEAD requests; fetch scripts should
  retry and verify sizes/hashes, not trust single responses.

Starter manifest: `scripts/soasc-manifest.tsv`, 31 verified tunes (29 usable now, 2 deferred:
one NTSC, one PSID play=$0000 needing IRQ-install support). Fetch with the user-run
`scripts/fetch-soasc.sh` (resumes, retries, validates magic bytes, records/verifies SHA-256
into `.soasc/SHA256SUMS`; data lands in `.soasc/`, gitignored). All are PSID v2 per their headers;
multispeed tags come from the header CIA-speed bits; the other category tags were confirmed
by the register-program analysis in
[research-sid-instruments.md](research-sid-instruments.md). Grow toward the "few hundred"
target as the probe set needs it.

- Manifest, not mirror: a curated few hundred PSID tunes, stratified by what they stress
  (pulse-heavy, noise-heavy, combined-waveform tunes, filter sweeps, multispeed). A script under
  `scripts/` fetches exactly the manifest and verifies hashes.
- Pairing: the HVSC .sid is the program; its register trace (our player; PAL clock, matching
  subsong) drives our chip core; the SOASC file of the same tune on a known revision is ground
  truth. The comparison chain includes the C64 output-path model, because the recordings
  include the real one.
- Acceptance bar: our render's distance to the recording must sit well below the SAME tune's
  cross-revision distance (6581 recording vs 8580 recording), which is a computable scale for
  "sounds like this chip, not merely like a SID". The probe set runs as a TREND GATE: a chip
  change must not increase any tune's ratio.
- The recordings are lossy-compressed and include a capture chain; treat sub-band detail beyond
  the codec's reliability as unmeasurable rather than chasing it. Never raw waveform distance
  against a recording.

## The metric: a four-detector battery

`crates/sid-core/examples/soasc_compare.rs`, driven by the user-run `scripts/soasc-harness.sh`.
Each detector catches a failure class the others are blind to; every detector below exists
because a real failure got past the previous version (see "Measurement history").

1. MUSIC: is it the same piece at all? Envelope correlation as a true overlap-Pearson r
   (a full-series normalization was gameable: a known mispair once scored 0.992, higher
   than two real recordings of the same tune). Threshold 0.45, calibrated on this corpus.
   Below it the verdict is MISMATCH and nothing else is meaningful.
2. BALANCE: right notes, wrong instrument. Band-group (bass/mid/treble) static level
   deltas with global gain removed -- exactly the class the mean-removed evolution metric
   deliberately ignores. Flagged over 6 dB; over 15 dB with a rhythm match the verdict is
   SUSPECT PAIRING (related piece, or a catastrophic model error).
3. ACTIVITY: did one side die? Non-silent frame fraction over the aligned overlap, flagged
   over a 25 percent difference (SUSPECT ACTIVITY). A model that goes silent mid-tune can
   still win envelope correlation off a loud opening.
4. EVOLUTION: the score. 32 log-band (60 Hz-10 kHz) spectral distance, per-band time-mean
   removed (level- and static-EQ-tolerant), with three hardenings:
   - Fine alignment: the coarse Pearson lag is refined by scoring candidate lags around it
     with the metric itself (alignment is a nuisance parameter; a sub-beat miss on a
     groove-periodic envelope once faked a 3x regression on Delta).
   - Silence floor: band logs clamp at (own peak - 80 dB); digital silence against a
     recording's noise floor otherwise reads as a fake 60 dB per-band error.
   - Masking: per-cell audibility weight, full within 45 dB of the frame's loudest band,
     fading over the next 15 dB; a clean silent band under a loud lead must not count like
     an error in the carrying bands.
   Reported against the cross-revision scale as the acceptance ratio.

Diagnostics: `--map` prints a band x time heat map of the weighted error (the metric says
WHERE, not WHAT) with the cross pair as a chip-lottery reference; `--bands` prints per-band
distance vs the cross scale; `--fit` grid-searches FilterParams (aligned ONCE, on the
default-params render, so alignment cannot absorb cell error); `--params`, `--leak`,
`--envphase` are one-off experiment knobs.

Rules paid for in lost days:
- Always verify pairing with the verdict line, and check the RECORDING's length and
  activity before arguing about subsong identity.
- Always key every cache on everything that selects content. Two separate cache bugs (a
  trace cache without the subsong, a decoded-wav cache without the recording T-number) each
  burned a diagnosis round by silently impersonating another tune.
- A decisive per-tune tool: the DIRECT TRANSFER-FUNCTION MEASUREMENT. Render the same trace
  with filter routing stripped, then average recording-vs-dry level at the tune's own note
  frequencies. On a static-cutoff tune this reads the real chip's filter response off the
  recording, independent of the metric.

## Chip model: settled facts

Facts established by measurement against SOASC recordings, with the falsified alternatives
recorded so nobody re-litigates them. PROVISIONAL marks what is still a stand-in.

| Behavior                | Model                                                       | Settled by                                                                 |
|-------------------------|-------------------------------------------------------------|----------------------------------------------------------------------------|
| Pulse comparator        | high while acc >= pw; pw=0 constant high                    | flipping it collapsed Kentilla's pw=0 combined arps (0.80 -> 5.67)          |
| Combined waveforms      | AND + two-pass neighbor pull-down (PROVISIONAL analytic)    | two passes beat one/zero on Kentilla (0.80 -> 0.75); three regressed        |
| Waveform select 0       | DAC input decays, ~1 ms integer exponential                 | tau swept 1-33 ms: no metric effect; value is taste, not fit                |
| 8580 filter cutoff      | linear, base 30 Hz + 6.0 Hz/step                            | transfer measurement on RoboCop 3: null at ~420 Hz for fc=64                |
| 8580 notch depth        | `notch_leak` 0.04 (BP-phased residue, eps*Q = -20 dB)       | measured null ~20 dB deep; an ideal SVF null is 25+ dB too deep             |
| 8580 resonance          | Q 0.707 to 2.4 linear in res                                | measured null width matches Q 2.4 exactly (-10.7 dB at +-6 percent)         |
| Filter input distortion | x + 0.2x^2 - 0.1x^3 on normalized input (`input_a2`)        | intermodulation sweep optimum on RoboCop 3; neutral on all other tunes      |
| Hard restart (test bit) | test DRAINS the envelope to zero and holds it (see below) | rise times exceed the 35.6 ms delay-bug maximum; noise frame silent on chip |
| CIA default rate        | 60 Hz (latch 16421) when a CIA tune never programs it       | forcing 50 Hz made Wizball measurably worse                                 |
| CIA rate tracking       | LIVE: the player re-samples the latch after every play call | Galway programs the timer from the play routine; load-time-only was 3x slow |
| 6581 cutoff             | measured table (`cutoff_knots`), flat near 290 Hz to fc ~770 then 3.5x per 256 steps; moved by the signal (`fc_mod`) | `--tf` per-setting fits on ten R4 recordings; see "6581 cutoff curve" and "6581 signal-dependent cutoff" |
| 6581 personality        | `lp_leak` 0.03, `hp_gain` 0.58, `fc_mod` 1000, q_max 1.2    | one chip, the MOS6581R4 capture; resonance and `input_a2` are still the 8580's; the DAC is NOT a follow-up (measured faithful on filterless 6581) |

Hard restart in full: while the test bit is held the envelope is forced to zero; stepping
resumes at the first FREE-RUNNING rate-counter match after release (matches never latch
during the hold). Proof: Tel's test / noise / pulse three-frame protocol rises 40-48 ms
after gate-on across five bass notes, beyond the 35.6 ms maximum a delay-bug wrap from the
gate write could produce, and its one-frame noise burst is silent on the real chip where an
attacking envelope blasted it 13 dB hot. This is also why the trick exists: the attack
always starts from zero, so every note sounds the same.

Falsified (do not retry without new evidence): per-voice DC offsets (every value made the
metric worse; the 8580's centered DACs are the right model), LFSR leak-to-zero under test
(the silent hard-restart burst is the envelope, not the noise register), envelope
rate-counter phase as a fit knob (physically real power-on unknowable, plumbed as
`set_env_phase`/`--envphase`, metrically invisible at 32-band resolution), and cutoff
base 150 (an artifact of pre-fine-alignment fitting on Delta; Delta is indifferent).
Vindicated under suspicion: hard-sync semantics, the player's write timing (a unison lead
pair matches the recording nearly cycle-for-cycle), bass-pulse harmonic ratios, and the
LFSR taps/output mapping.

## Measurement history

All rounds 2026-07-13, 30 s windows, ratio = distance(model, 8580 recording) /
distance(6581R4 recording, 8580 recording); acceptance is well below 1.0. Only what each
round changed or taught survives here; the mechanisms live in "Chip model: settled facts"
and the metric changes in "The metric".

1. First round (siddump traces, original single metric): Kentilla 0.83, Hawkeye 0.91,
   Commando 1.10, Delta 1.44, Ghouls 1.43. Grid fit on Delta confirmed the published 8580
   cutoff slope; the filter stopped being the presumed binding error.
2. Self-hosted round (phase-3 player traces, real sub-frame write timing): Hawkeye 0.67,
   Commando 0.91 (passing); timing-class errors gone. Pulse polarity and combined
   pull-down depth settled. First 6581 personality fitted (Hawkeye 0.74 on the 6581 scale;
   Delta 8.72 dB exposed the linear-cutoff limit).
3. Widened probe set: Bionic Commando 0.58 and Cybernoid II 0.63 joined passing (proving
   Ghouls' residual was not a Follin/combined systematic). New problems: RoboCop 3 2.02,
   Wizball "1.65", Ghouls 1.30.
4. The Wizball saga, resolved as TWO STACKED BUGS plus the metric hardening they forced.
   Bug one: the player read the CIA latch only at load, so every Wizball subsong ran 3x
   slow (Galway programs the timer from the play routine) -- found by the user's ear
   ("much slower than the orig"), fixed with live CIA tracking, and voiding every earlier
   Wizball pairing verdict. Bug two: the harness's decoded-wav cache was not keyed on the
   recording T-number, so the 6.2 s title-jingle recording permanently impersonated the
   3.5 min main theme. With both fixed, SOASC T-numbering obeys the naive rule after all
   (T00n+1 = subsong n): jingle = subsong 0, main theme = subsong 3, both passing. The
   hunt built the four-detector battery, fine alignment, the silence floor, and the
   activity detector; a spurious envelope correlation of 0.992 for two different pieces
   is what killed ranking-by-correlation.
5. RoboCop 3 rounds, 2.04 -> 1.71 -> 1.54. The transfer-function measurement settled the
   8580 notch (center, depth, width: cutoff base back to 30, `notch_leak`, Q confirmed)
   and exposed the masked-metric need; hard-restart-as-envelope-drain and filter input
   distortion (`input_a2`) came out of its bass-attack and intermodulation residuals.
   Side effect: GHOULS PASSES (1.23 -> 0.87; its "energy contour" mystery was mostly the
   misplaced cutoff). Remaining RoboCop residual: diffuse low-band (105/199 Hz) per-note
   dynamics with no register-visible mechanism; its static filter response now matches
   the recording at both ends of the range, and its cross scale (3.34 dB) is the
   second-tightest in the set. Parked unless the ear flags something specific.

Final gate (post round 5): Delta 0.45, Hawkeye 0.66, Commando 0.91, Kentilla 0.79, Bionic
Commando 0.59, Cybernoid II 0.63, Wizball jingle 0.49, Wizball main theme 0.45, Ghouls
0.87, RoboCop 3 1.54. Ear-check WAVs live in `.soasc/harness/*.model.wav` next to the
decoded recordings.

6. 6581 CUTOFF S-CURVE (2026-07-14). A diagnostic against the MOS6581R4 recordings
   (render each probe trace with `--model 6581`, compare to the 6581 recording, cross =
   8580) reordered the planned 6581 work before any of it was built. Findings: filterless
   Commando was ALREADY at the chip-lottery floor (ratio 0.97, balance flat, `--map` empty
   above 300 Hz) -- the waveform/DAC path is faithful on the 6581, so the DAC-ladder work
   has near-zero leverage. Filter-heavy Delta sat at ratio 1.45 with a static bass -5 dB /
   treble +5 dB tilt whose `--map` error was a time-CONSTANT band at 1-2 kHz: the signature
   of a cutoff-curve mismatch (a DAC error would be broadband and show on Commando; a
   distortion error would be event-correlated), our linear cutoff sitting too high through
   the mid register. Fix: the 6581 cutoff is now a non-linear S-curve (`FilterParams::
   cutoff_knots`, a piecewise-linear table the runtime interpolates with arithmetic only,
   so native/wasm stay bit-identical; the 8580 keeps all-zero knots = the linear map,
   verified byte-identical gate). Fitted as a power curve 60 + 8940*(fc/2047)^2 via a new
   `--curve fmin,fmax,gamma` harness flag (powf on the harness side, baked to knots): Delta
   1.45 -> 1.11 with the balance tilt gone, and Hawkeye improved too (2.42 -> 2.39), so it
   is a personality, not a Delta overfit. Remaining Delta-6581 residual (mid +2.2 / treble
   -3.0, ratio 1.11) is the STRONGER 6581 filter distortion and the sync bass -- the two
   documented follow-ups; the DAC ladder is explicitly NOT one (measured faithful).

### Resampler (2026-12-11)

The chip-clock -> output-rate step in `SidRunner::process` was a one-sample box average. A
code review measured its aliasing on a 3.1 kHz 8580 saw at 48 kHz: folded harmonics at -25 to
-37 dB re the fundamental (h9 -> 20.1 kHz, h13 -> 7.7 kHz), plus 2.6 dB droop at 20 kHz. It
also emitted each sample on an integer cycle, so sample timing jittered by up to one cycle.

Replaced by a three-step FIR over const f32 tables (`crates/sid-core/src/resample_tables.rs`,
generated by `crates/sid-core/tools/gen_resample_tables.py`; const because the kernel may not call
libm): average cycle pairs, decimate to clock/8 with a 32-tap lowpass on the absolute cycle
grid, then a 16-phase windowed sinc, lerped between phases, at the exact fractional sample
position. The sinc table is picked by output rate: 64 taps (stopband from 28 kHz) at 48 kHz
and up, 128 taps (stopband from 24.1 kHz) below. Measured on the same saw (scratch probe,
Goertzel): every fold below 20 kHz is under -93 dB at 48 kHz and under -92 dB at 44.1 kHz;
harmonics 2-6 sit within 0.02 dB of the ideal 1/n.

- Always regenerate the tables with the script; never hand-edit them.
- The audio lags the chip by a constant group delay: ~290 cycles (0.29 ms) at 48 kHz and up,
  ~545 (0.55 ms) below. Cycle <-> sample bookkeeping is unchanged (the same cycles are
  consumed per sample).
- Keyframe resync is exact after `resync_settle_samples` (measured: last differing sample 26
  at 48 kHz, bound 31; 47 and 52 at 44.1 kHz). Restore keeps the old resampler history, so
  a resync of a playing runner blends over that window and does not drop to silence.
- Output rates below 44.1 kHz alias; not a supported target.
- A band-limited render overshoots: Commando's raw peak went 1.000 -> ~1.08.
- Cost, native: at parity with the box. `sid2wav` 60 s render 2.33 s before, 2.34 s after.
  The first cut was +20% (2.79 s); what recovered it, in order of effect: f32 dot products
  in eight explicit accumulators (SIMD lanes, bit-identical by construction), the 64-tap
  table at 48 kHz, add-and-carry sample positioning (one integer division per sample, was
  five), and the pair-average pre-stage. The pre-stage is the one quality trade: the image
  at clock/2 is covered only by its null (24 dB plus the source's rolloff at ~470 kHz).
- Cost, wasm: NOT MEASURED. The shipped kernel is built without simd128, so the lanes run
  scalar there. `sid_core.wasm` grew 38 KB -> 52 KB (two sinc tables). 16 phases, not 32:
  halving them saved 12 KB and moved no measured number (lerp error -88 -> -76 dB by the
  generator's report, still below the -57/-61 dB stopband edges).
- SOASC trend gate, A/B on the same traces and recordings (old = the committed box
  decimator built from HEAD in a scratch dir; 30 s, subsong 0; ratio = model/cross):

  | Tune            | dist old | dist new | ratio old | ratio new |
  |-----------------|----------|----------|-----------|-----------|
  | Delta           | 2.253    | 2.284    | 0.449     | 0.455     |
  | Hawkeye         | 2.146    | 2.187    | 0.657     | 0.669     |
  | Commando        | 2.522    | 2.520    | 0.910     | 0.909     |
  | Kentilla        | 3.064    | 3.058    | 0.785     | 0.783     |
  | Bionic Commando | 3.147    | 3.182    | 0.588     | 0.594     |
  | Cybernoid II    | 2.383    | 2.358    | 0.633     | 0.627     |
  | RoboCop 3       | 5.143    | 5.429    | 1.540     | 1.626     |

  Six tunes move by at most 0.04 dB in either direction, the size previously called metric
  noise here (Delta 2.21 vs 2.24). RoboCop 3, already parked above 1.0, gets WORSE by
  0.29 dB, so read strictly the gate fails on it. Its treble balance was already +1.3 dB
  hot and is now +1.4. Every tune still reads MATCH.

  RoboCop 3 refit on the new resampler (same day): NO parameter change, the regression is
  not parameter-compensable.
  - The resampler is not at fault. Against a 16x-oversampled render decimated with a
    4096-tap sinc, the new output matches within 0.03 dB in every band from 100 Hz to
    18 kHz; the box was off by -0.14 dB (3-5 kHz), -0.33 (5-8), -0.40 (8-12) and +0.52
    (12-18 kHz, aliasing) on this trace.
  - `--fit` grid (step 4-8, base 30/150, q_max 1.2-14): flat, 5.39 to 5.48 dB; best cell
    5.389 vs 5.429 at the shipped values. The same grid through the box was just as flat
    (5.10 to 5.17), so no cell closes the 0.29 dB gap.
  - `input_a2` (new `--a2` flag on `soasc_compare`): 0.0 -> 6.209, 0.1 -> 5.623,
    0.2 -> 5.429, 0.3 -> 5.416, 0.4 -> 5.483. The optimum is still 0.2-0.3; the 0.013 dB
    between them is below metric noise, so 0.2 stays.
  - `notch_leak` 0 to 0.15: 5.423 to 5.464. Envelope phase: no effect (5.428-5.429).
  - The loss sits in the 1.5-8 kHz bands (per-band distances up 0.2 to 1.0 dB), which is
    the time-variation of upper-band energy, not a static tilt (the metric removes
    per-band means). Hypothesis, untested: the real chip has time-varying upper-band
    energy on this tune that the model lacks (the a2 = 0 result shows how much distortion
    products matter here), and the box's time-varying alias energy partly stood in for it.
    That would make this the same open item as the 6581 distortion refit: a stronger or
    differently shaped input nonlinearity.
  6581 re-score, same A/B (6581 model vs the MOS6581R4 recordings, `--model 6581`,
  cross = the 8580 recording). A fresh 6581 baseline; nothing in the 6581 personality
  changed:

  | Tune            | dist old | dist new | ratio old | ratio new | balance new (bass/mid/treble dB) |
  |-----------------|----------|----------|-----------|-----------|----------------------------------|
  | Delta           | 5.589    | 5.589    | 1.113     | 1.114     | +0.0 / +2.2 / -2.8               |
  | Hawkeye         | 2.389    | 2.367    | 0.731     | 0.724     | -0.0 / -0.2 / +0.3               |
  | Commando        | 2.681    | 2.714    | 0.967     | 0.979     | -0.3 / +0.1 / +0.1               |
  | Kentilla        | 3.919    | 3.959    | 1.004     | 1.014     | +5.2 / -0.2 / -4.4               |
  | Bionic Commando | 4.982    | 4.931    | 0.931     | 0.921     | -2.5 / -1.0 / +3.6               |
  | Cybernoid II    | 2.876    | 2.838    | 0.764     | 0.754     | -2.5 / +0.8 / +1.2               |
  | RoboCop 3       | 7.101    | 7.363    | 2.126     | 2.205     | -15.4 / n/a / +7.4, SUSPECT      |

  Six tunes move by at most 0.05 dB (noise). RoboCop 3 shows the same +0.26 dB as on the
  8580, and on the 6581 model it is flagged SUSPECT in BOTH columns: bass 15 dB short of
  the recording. That is a pre-existing 6581 model failure on this tune, not a resampler
  effect. Also pre-existing and worth a look in the 6581 follow-up: Kentilla's +5.2 dB
  bass / -4.4 dB treble tilt and Bionic Commando's opposite one.

  DECISION (user, 2026-12-11): the resampler stays; the RoboCop 3 regression is accepted
  as a refit follow-up, and these "new" columns are the trend-gate baseline from here on.

### 6581 on RoboCop 3: diagnosis (2026-12-11)

The 6581 model scored SUSPECT on RoboCop 3 (bass -15.4 dB vs the MOS6581R4 recording). The
tune holds one filter setting for its whole length: fc = 64, res 15, all three voices
routed, LP+HP (notch). Nothing below is applied to the model yet; the experiments ran in a
scratch copy with extra `lp_gain`/`hp_gain` taps.

Method: transfer function = long-term band spectrum of the recording over a render of the
same trace with the filter bypassed ($17 routing zeroed), normalized at 2-6 kHz, then a
least-squares fit of `(g_lp - W^2 + j*leak*W) / (1 - W^2 + j*W/Q)`. Validated on the 8580:
the blind fit returns f0 416 Hz, Q 2.4, leak 0.04, equal gains, which is the shipped set.

Findings, in order of confidence:

- Most of the -15 dB is a RECORDING ARTIFACT, not the chip. The 6581 recordings carry a
  buzz at the machine's frame rate (50.117 Hz and harmonics, measured to 0.017 Hz; mains
  would be 50.000) at a near-constant -48/-52/-56 dBFS across unrelated tunes (RoboCop 3,
  Kentilla, Bionic Commando). The 8580 recordings have it 10-20 dB lower. Inferred: video
  bleed in the 6581 capture machine. RoboCop 3 is a quiet recording on the 6581 (-31 dBFS
  rms vs -23 on the 8580), so the buzz sits ~17 dB under the music and fills every gap; the
  BALANCE detector averages in dB, so it reads the buzz as bass. With the frame-rate lines
  notched out of the reference, the unchanged model reads MATCH, bass -9.9 dB.
- The real 6581 response at this setting is not our notch. Fit: f0 220 Hz (model: 95 Hz),
  Q 2.0, the LP tap 7.2 dB above the HP tap, leak 0.4, rms error 0.64 dB; forcing equal
  tap gains cannot fit (3.2 dB). The boost is on the note lines and between them alike,
  so it is a gain, not an additive component.
- The gain imbalance is a WEAK HP TAP, not a strong LP tap. `lp_gain` 2.3 breaks Delta
  outright (LP mode, 5.59 -> 10.2 dB, MISMATCH). `hp_gain` 0.435 leaves the LP-mode tunes
  bit-identical in score and improves the only other HP user, Bionic Commando (BP+HP):
  4.931 -> 4.578 dB, treble excess +3.6 -> +1.9 dB, monotonic in hp_gain down to 0.25.
  Independent cross-check: the 6581 RoboCop recording is 8 dB quieter than the 8580 one,
  where the other six tunes agree within 2 dB.
- Q 2.0 and leak 0.4 are NOT supported beyond this tune: adding them worsens Delta,
  Hawkeye, Cybernoid II and Bionic Commando.
- A cutoff floor near 220 Hz at fc 64 (tested as `--curve 190,9000,2`) is neutral on five
  tunes and costs Delta 0.10 dB (the curve was fitted on Delta, which sits at fc >= 128).
- OPEN: with `hp_gain` 0.435 and the floor, RoboCop 3's balance is right (bass -1.2 dB on
  the de-buzzed reference) but its EVOLUTION distance gets worse (7.56 -> 7.94), and worse
  still against the raw reference (7.36 -> 8.40). Unexplained. The metric also scores the
  LP-boost and HP-cut forms differently (7.51 vs 8.03) although they differ only by a
  constant gain, so it has a level dependence that should be understood before this
  tune's distance is used to accept or reject anything.

Harness consequence: a quiet 6581 recording is not a clean reference in the bass. Either
notch the frame-rate harmonics out of 6581 references or mask the bands they occupy.
Kentilla's +5.2 dB bass tilt is not a filter matter (the tune never enables the filter).

### Measuring stick v2 (2026-12-11)

Three defects in the harness itself, found while chasing the 6581 RoboCop 3 result. All
three are now flags on `soasc_compare` and the default in `scripts/soasc-harness.sh`
(`STICK=v1` reproduces every number recorded above this section; `MODEL=6581` scores the
6581 model against the MOS6581R4 recording).

1. `--crosswin`: THE ACCEPTANCE SCALE COMPARED DIFFERENT MUSIC. distance(cross-rev, ref) ran
   over the whole recording (minutes) while distance(model, ref) ran over `--secs`. Scored
   over the same stretch, the yardstick moves a lot per tune (Delta 5.0 -> 7.9 dB, RoboCop 3
   3.4 -> 5.2 dB, Kentilla 3.9 -> 3.1 dB), and so does every ratio. This is the largest of
   the three and it changes what "passes".
2. `--debuzz`: the capture machines bleed a buzz at the frame rate (50.12 Hz and harmonics;
   see the diagnosis section above). It is notched out of EVERY signal compared (model
   included, at the exact PAL rate, so nothing is biased); +-0.35 Hz per harmonic up to
   2 kHz, about 2% of the spectrum. The recordings' rate is detected in a narrow window
   (50.108-50.132 Hz) with a 50.120 fallback, because a wide search locks onto the music.
3. `--gainmask` (`specmetric::Cfg::mask_gain_matched`): the audibility mask compared raw
   levels of the two signals, so the weights depended on their relative gain. Small effect
   except against a quiet recording. `Cfg::soasc()` keeps it off; the neural acceptance
   harness is unaffected.

RoboCop 3's long-parked residual ("diffuse low-band (105/199 Hz) per-note dynamics with no
register-visible cause") was mostly item 2: those bands hold the 100 and 200 Hz buzz
lines. De-buzzed, the 8580 model's distance on it drops 5.62 -> 4.15 dB.

Baseline on stick v2 (30 s, subsong 0, resampler as committed; ratio = model/cross):

| Tune            | 8580 dist | cross | 8580 ratio | 6581 dist | cross | 6581 ratio | 6581 balance (bass/mid/treble dB) |
|-----------------|-----------|-------|------------|-----------|-------|------------|-----------------------------------|
| Delta           | 2.252     | 7.863 | 0.286      | 5.443     | 7.701 | 0.707      | +0.0 / +2.2 / -2.9                |
| Hawkeye         | 2.371     | 2.890 | 0.820      | 2.619     | 2.894 | 0.905      | -0.2 / -0.1 / +0.3                |
| Commando        | 2.536     | 2.542 | 0.998      | 2.701     | 2.542 | 1.063      | -0.3 / +0.1 / +0.0                |
| Kentilla        | 3.027     | 3.011 | 1.005      | 3.860     | 3.011 | 1.282      | +5.2 / -0.2 / -4.4                |
| Bionic Commando | 2.934     | 4.730 | 0.620      | 4.454     | 4.662 | 0.955      | -2.3 / -1.0 / +3.3                |
| Cybernoid II    | 2.315     | 2.776 | 0.834      | 2.792     | 2.776 | 1.006      | -2.4 / +0.8 / +1.2                |
| RoboCop 3       | 4.150     | 3.866 | 1.073      | 4.619     | 3.866 | 1.195      | -11.0 flagged (see diagnosis)     |

What the honest scale says:
- "Well below 1.0" now holds for Delta and Bionic Commando on the 8580, and for Delta on
  the 6581. Everything else sits between 0.8 and 1.3.
- Commando and Kentilla NEVER ENABLE THE FILTER, and on them the model is as far from the
  8580 recording as a real 6581 is (ratio ~1.0). On filterless material the two real chips
  differ little over the opening 30 s, so the ratio is a weak instrument there: the
  absolute distance (2.5-3.0 dB) is the number to drive down, and its cause is not the
  filter. Kentilla's +5.2 dB bass on the 6581 belongs to this unexplained group.
- Hawkeye is the one tune --debuzz makes slightly worse (2.19 -> 2.37 dB on the 8580).
  Its detected rate (50.112 Hz) is the outlier; unverified whether the notch sits on the
  wrong lines there.

Fetched tunes by filter use (subsong 0, first 30 s; the pool for mode-stratified 6581
probes without another fetch):

| Use                          | Tunes                                                                                  |
|------------------------------|----------------------------------------------------------------------------------------|
| Held setting (TF-fit usable) | RoboCop 3 (LP+HP res 15, fc 64), Bionic Commando (BP+HP res 15, fc ~900), Green Beret (LP res 8, fc ~800), Turbo Outrun (LP+BP res 0, fc ~1440), To Be on Top (LP res 0, fc ~2000) |
| LP sweeps                    | Delta, Katakis, Last Ninja 3, Nemesis the Warlock (fc 128-1919), Noisy Pillars (res 11), Wizball, Great Giana Sisters |
| LP+BP sweeps                 | Cybernoid II (res 8), Myth (res 15, fc 0-1343)                                         |
| Part-time LP                 | Hawkeye, Sanxion                                                                       |
| No filter                    | Arkanoid, Comic Bakery, Commando, Crazy Comets, International Karate, Kentilla, Monty on the Run, Parallax, Rambo, Supremacy, Thing on a Spring, Warhawk |

No fetched tune uses HP alone; HP appears only in RoboCop 3 and Bionic Commando. The five
held-setting tunes give five points on the 6581 cutoff curve once `--tf` can fit modes
other than LP+HP (today its fit form is the LP+HP sum only; the per-band table it prints
is valid for any mode).

### Volume-register DC and output coupling (2026-12-11)

The chip side of volume-register sample playback ("digis"). Chip only: playing a real digi
tune still needs the phase-5 player (RSID, CIA/NMI timing), and none of the fetched tunes
changes the volume nibble more than four times in 30 s, so there is NO digi recording in
the corpus to score against yet.

What the recordings do show: every tune's init writes volume 15, and the output takes a
step there that decays as a single exponential.

| Recording        | Step (full scale) | Decay tau | Step / music rms |
|------------------|-------------------|-----------|------------------|
| Delta 6581       | +0.62             | 25.5 ms   | +3.8             |
| Commando 6581    | +0.68             | 27.0 ms   | +3.1             |
| Hawkeye 6581     | +0.69             | (music)   | +3.9             |
| Delta 8580       | -0.044            | 23.5 ms   | -0.25            |
| Commando 8580    | -0.059            | 19.5 ms   | -0.31            |

Built from that (`crates/sid-core/src/chip.rs`):

- `VOLUME_DC_6581 = 0.9`, `VOLUME_DC_8580 = -0.08`, in units of the three-voice full-scale
  sum, added at the mixer and scaled by the volume nibble with the music. Converted from
  the recordings through the gain match on filterless Commando. The model's step/music
  ratio then reads +3.3 (6581) and -0.29 (8580, Delta).
- The output's AC coupling as a per-cycle one-pole high-pass at 6.5 Hz (`AC_W`), INSIDE the
  chip: the DC term must not reach any consumer uncoupled, and as chip state it rides the
  snapshot (`SNAP_VERSION` 3, 8 more bytes), so keyframe resync stays exact.
  `OutputPath::c64` lost its 16 Hz high-pass to avoid counting it twice.
- A 4-bit 440 Hz sine written to $18 at 7.8 kHz with all voices silent renders at -6.9 dBFS
  on the 6581 and -28.0 dBFS on the 8580 (21 dB apart).

Labels:
- The sign is the recordings' polarity; whether that is the chip pin's is unknown.
- 6.5 Hz is the whole capture chain's corner, not known to be the board's alone.
- Hypothesis, unmeasured: the filter mode bits add their own offset on the 6581 (RoboCop 3's
  step is the largest and clips the capture), and each voice carries a DC offset of its own.
- Consequence for consumers: a 6581 render now starts with a step larger than the music
  (as the recordings do), and peaks rose on both chips because pulse waves are no longer
  DC-centered only by the renderer (Delta 8580 raw peak 1.32). Live paths all run the 8580.

Probe set on stick v2, before -> after (dB): 8580 Delta 2.252 -> 2.242, Hawkeye 2.371 ->
2.367, Commando 2.536 -> 2.539, Kentilla 3.027 -> 3.027, Bionic 2.934 -> 2.927, Cybernoid II
2.315 -> 2.319, RoboCop 3 4.150 -> 4.159; 6581 Delta 5.443 -> 5.445, Hawkeye 2.619 -> 2.631,
Commando 2.701 -> 2.695, Kentilla 3.860 -> 3.864, Bionic 4.454 -> 4.456, Cybernoid II 2.792
-> 2.800, RoboCop 3 4.619 -> 4.462. Neutral within 0.012 dB except 6581 RoboCop 3 (better);
the harness skips the first second, so the step itself is not scored.

### 6581 cutoff curve, measured per register bucket (2026-12-11)

`soasc_compare --tf` now measures the filter the RECORDING applied, per held setting. The
output is `direct + H * routed`; both stems come from our own render (`direct` = mode bits
zeroed, `routed` = all-bypassed render minus that), and for every stretch where the tune
holds one (fc bucket of 64, resonance, routing, mode) the recording's band power is fitted
as `gain * (P_direct + |H|^2 * P_routed)` over a state-variable family (f0, Q, free tap
gains, feedthrough floor). `TF_N=512` (12 ms frames) reaches tunes that sweep the cutoff
every frame; `TF_BANDS=1` prints the per-band curve. Any filter mode, partial routing
included.

Validation on the 8580: the recordings return the shipped linear map within 0-9% over fc
64-1216 on five tunes (they read consistently a little HIGH, suggesting step_hz ~6.4; not
changed). Two points were wrong by 2x (Cybernoid II fc 1024 at 1.1 s dwell, Nemesis fc 1792
where the source has no energy above the cutoff): trust long dwells and routed shares
above 50%.

MOS6581R4 recordings, routed share >= 50%, 12 ms frames:

| fc        | Tunes                              | Cutoff (Hz) |
|-----------|------------------------------------|-------------|
| 64        | RoboCop 3                          | 235         |
| 128-576   | Katakis (6 buckets), Last Ninja 3  | 266-315     |
| 640-768   | Noisy Pillars, Green Beret         | 343-424     |
| 832-1024  | Noisy Pillars                      | 570-670     |
| 1152      | Noisy Pillars                      | 944         |
| 1216      | Cybernoid II (Hawkeye, long frames)| 1380 (1565) |
| 1280      | Noisy Pillars                      | 2286        |
| 1408      | Noisy Pillars                      | 3341        |

So this chip's cutoff is FLAT near 290 Hz up to fc ~770 and then rises about 3.5x per 256
steps. The shipped power curve (fitted on Delta alone) is too low at the bottom (72 Hz at
fc 64) and 2-4x too high through the middle. Nothing is measured above fc 1408.

Two findings that limit what "the 6581" can mean:
- THE CHIP LOTTERY IS HUGE. The MOS6581R3 recordings of the same tunes read 2 kHz at fc 128
  and 9-10 kHz from fc 448 up: 5-30x the R4 chip. One parameter set is one chip. We model
  the R4 capture.
- DELTA'S R4 RECORDING DISAGREES WITH THE OTHER TEN. It reads 546 Hz at fc 448 rising to
  3.6 kHz at fc 930, with no resonance (Q 0.5), against 290 Hz and Q 1.5-2.4 on Katakis at
  the same register values, same routing and resonance. Its R3 recording agrees with the
  other R3 tunes. Hypothesis, untested: a different chip or temperature for that capture;
  the alternative is a signal-dependent effect only Delta triggers.

Candidate curve (17 knots at fc 0, 128, ..., 2047; `--knots`), extrapolated above 1408:
`280,280,285,290,290,300,340,560,670,944,2200,3300,5000,7000,9000,10500,12000`.
Scored on stick v2 against the shipped curve (distance dB, ratio):

| Tune                | Shipped       | Candidate     |
|---------------------|---------------|---------------|
| Delta               | 5.457 (0.709) | 8.788 (1.135) |
| Hawkeye             | 2.631 (0.909) | 2.663 (0.920) |
| Cybernoid II        | 2.800 (1.009) | 2.617 (0.943) |
| Bionic Commando     | 4.449 (0.954) | 4.034 (0.865) |
| RoboCop 3           | 4.486 (1.160) | 4.483 (1.159) |
| Green Beret         | 6.582 (1.000) | 5.193 (0.789) |
| Katakis             | 8.411 (0.997) | 7.514 (0.891) |
| Last Ninja 3        | 6.833 (1.432) | 6.654 (1.394) |
| Nemesis the Warlock | 3.643 (0.770) | 2.667 (0.564) |
| Noisy Pillars       | 3.421 (0.841) | 3.080 (0.757) |
| Wizball             | 5.874 (0.779) | 5.266 (0.701) |
| Sanxion             | 3.188 (0.837) | 3.024 (0.794) |

Ten of twelve improve; Delta gets much worse, which breaks the trend gate. ADOPTED
2026-12-11 by the user's decision, with Delta's R4 recording treated as a suspect
reference: the candidate is now `FilterParams::mos6581()`, and the Candidate column is
the 6581 baseline (Commando 2.695 and Kentilla 3.864 never filter and are unchanged).

Listening verdict (user, 2026-12-11, Delta subsong 0, old vs new curve vs the R4
recording): the new curve is "much better than old", although the metric scores it far
worse and its 1-4 kHz band is 7 dB under the recording (old: 2 dB over). On Delta the
metric rewarded mid-range energy the old curve produced with the wrong filter character.
The shortfall matches the treble deficit on Green Beret, Wizball, Last Ninja 3 and
Katakis; hypothesis: the real low-pass bottoms out 20-30 dB down (the fits' floor term)
and the model has no such leak. Resonance: q_max 0.9/1.5/1.7 on the candidate moved the mean by
under 0.08 dB with no consistent direction, so q_max stays 1.2 even though the per-bucket
fits read Q 1.5-2.4 at resonance 15. Still open from the fits: RoboCop 3's low-pass tap
reads +6 dB over its high-pass tap (one tune).

`CUTOFF_KNOTS` went 9 -> 17 to hold a curve with a knee (the Shipped column is the old
power curve resampled to 17 knots: Delta 5.445 -> 5.457, Bionic 4.456 -> 4.449).

### 6581 low-pass leak: shipped at 0.05 (2026-12-11)

`FilterParams::lp_leak` (6581: 0.05, 8580: 0; `--lpleak` in the harness): the
fraction of the HP node SUBTRACTED from the output when LP is selected without HP, so the
low-pass bottoms out at a floor. Subtracted because LP and HP are in antiphase: added, they
carve a notch at f0/sqrt(leak) (tried first; worse on most tunes).

Sweep on the measured cutoff table, stick v2, distance dB (treble balance dB):

| Tune          | 0             | 0.04          | 0.06          | 0.12          |
|---------------|---------------|---------------|---------------|---------------|
| Delta         | 8.788 (-8.0)  | 7.409 (-0.9)  | 7.434 (+0.2)  | 8.323 (+2.3)  |
| Katakis       | 7.514 (-6.3)  | 5.174 (-1.8)  | 4.991 (-1.0)  | 5.127 (+0.5)  |
| Last Ninja 3  | 6.654 (-8.7)  | 5.657 (-6.9)  | 5.155 (-6.0)  | 4.248 (-4.3)  |
| Noisy Pillars | 3.080 (-0.7)  | 2.894 (-0.4)  | 2.872 (-0.4)  | 2.902 (-0.2)  |
| Green Beret   | 5.193 (-11.6) | 6.773 (-6.0)  | 6.869 (-4.3)  | 6.897 (-1.3)  |
| Wizball       | 5.266 (-11.1) | 7.513 (-3.1)  | 8.062 (-1.9)  | 9.075 (+0.1)  |
| mean of ten   | 4.747         | 4.645         | 4.645         | 4.774         |

Hawkeye, Cybernoid II, Nemesis and Sanxion move under 0.05 dB.

Reading: three resonance-15 tunes want a leak near 0.05 and gain 1.4-2.5 dB from it. Green
Beret and Wizball get WORSE in distance while their treble balance improves, in either
polarity. Hypothesis: their missing treble is not filter output at all but the 6581
capture's noise floor. The R4 recordings idle at about -42 dBFS before the music starts
(8580: -56), which is about 27 dB under a tune's level and matches the "-28 dB floor" the
per-setting fit reads on Green Beret. A constant hiss fills the long-term treble balance
but does not follow the music, so a signal-following leak mismatches it in time.
Consequence if true: BALANCE on a quiet-treble 6581 tune reads capture noise, the same
kind of artifact as the frame-rate buzz, and the harness should subtract or mask it.

6581 baseline with the leak shipped (distance dB, ratio), superseding the Candidate column
of the cutoff section: Delta 7.413 (0.958), Katakis 5.053 (0.599), Last Ninja 3 5.393
(1.136), Noisy Pillars 2.880 (0.708), Hawkeye 2.649 (0.915), Cybernoid II 2.639 (0.951),
Nemesis 2.721 (0.575), Sanxion 3.039 (0.798), Green Beret 6.839 (1.039), Wizball 7.812
(1.040); Bionic Commando 4.034, RoboCop 3 4.483, Commando 2.695 and Kentilla 3.864 do not
use plain low-pass and are unchanged.

ADOPTED at 0.05 by the user after listening (it breaks the trend gate on Green Beret and
Wizball). The trigger was Katakis, where the user heard the hi-hats as too loud on the
6581 model. Measured: the hat hits match the recording within 0.1 dB at 4-12 kHz; what is
missing is the treble BETWEEN hits (typical frame re band mean: real -21.3 dB, no leak
-27.9, leak 0.05 -24.7, 0.10 -20.1, 0.16 -17.2), so the hats arrive against near silence.
Katakis alone would take 0.08-0.10. Also ruled out there: a gain difference between the
filter path and the direct path (free in the --tf fit when routing is partial): median
0.0 dB on the 8580 and -1.4 dB on the 6581 over 37 settings on nine tunes.

### Capture noise: measuring stick v3 (2026-12-11)

The hypothesis from the leak section, tested and confirmed. The captures have a noise
floor of their own: the 6581 recordings idle at -41..-47 dBFS before the music starts
(8580: about -56), most of it buzz lines, with broadband hiss near -61 dBFS underneath.
On Green Beret the recording's median frame above 1.1 kHz sits at the lead-in noise level
(-42 against -43..-46 dB re the loudest band), and above 4 kHz even the MEAN does. On
Wizball every band's median is at the noise level (the opening is mostly silence), and on
Katakis the median above 2.3 kHz is. A noiseless model was being scored "too dull" for
lacking the hiss.

`soasc_compare --addnoise [--noise-from WAV]`: estimates the floor's spectrum from the
quietest quarter second of the recording (median-smoothed across +-6 bins so buzz lines
and note tails do not count), resynthesizes it as stationary noise, and adds it to the
model at the level the music's gain match implies. The floor belongs to the capture
chain, not the tune, so the quieter of the tune's own window and the borrowed one is
used: a tune's "silence" is often a release tail (RoboCop 3 on the 8580 read -48 dBFS and
scored 1.9 dB worse on its own estimate). Default in `scripts/soasc-harness.sh`
(`STICK=v2` and `STICK=v1` reproduce the older numbers; `NOISE_FROM` picks the donor,
default the Katakis recording of the same chip).

Baseline on stick v3 (30 s, subsong 0; distance dB, ratio), chip as committed:

| Tune                | 8580          | 6581          |
|---------------------|---------------|---------------|
| Delta               | 2.247 (0.286) | 7.412 (0.957) |
| Hawkeye             | 2.373 (0.821) | 2.658 (0.918) |
| Commando            | 2.538 (0.999) | 2.693 (1.060) |
| Kentilla            | 3.028 (1.005) | 3.866 (1.284) |
| Cybernoid II        | 2.318 (0.835) | 2.639 (0.951) |
| Bionic Commando     | 2.889 (0.611) | 3.979 (0.854) |
| RoboCop 3           | 4.031 (1.043) | 3.912 (1.012) |
| Green Beret         | 2.169 (0.330) | 5.057 (0.769) |
| Katakis             | 4.105 (0.487) | 4.510 (0.535) |
| Last Ninja 3        | 2.152 (0.453) | 2.183 (0.460) |
| Nemesis the Warlock | 2.264 (0.478) | 2.706 (0.572) |
| Noisy Pillars       | 2.646 (0.650) | 2.875 (0.707) |
| Wizball             | 3.900 (0.518) | 5.148 (0.685) |
| Sanxion             | 3.081 (0.806) | 3.036 (0.797) |

Against stick v2 the big movers are all quiet-treble tunes: 6581 Last Ninja 3 5.39 -> 2.18,
Wizball 7.81 -> 5.15, Green Beret 6.84 -> 5.06, Katakis 5.05 -> 4.51; 8580 Last Ninja 3
3.26 -> 2.15, Wizball 4.49 -> 3.90.

WHAT THIS DOES TO THE LEAK. Re-swept with noise accounted for (6581, mean of fourteen):
leak 0 -> 3.718, 0.05 -> 3.729, 0.10 -> 3.891, 0.16 -> 4.029. The 1.4-2.5 dB "wins" on
Katakis and Last Ninja 3 were the leak imitating hiss: both are now flat or best at 0.
What remains is Delta (7.82 at 0, 7.41 at 0.05) and Noisy Pillars (-0.10) against Green
Beret (+0.33) and Wizball (+0.25). The shipped 0.05 stays as the user's listening choice,
but the measurement no longer argues for it either way. The Katakis "hi-hats too loud"
impression is likewise explained by the missing hiss between hits, not by a filter leak.
Open product question, not a harness one: whether the 6581 personality should carry an
optional noise floor of its own.

### Optional chip noise floor (2026-12-11)

Built at the user's request after the capture-noise finding: `Sid::set_noise_floor(peak)`
/ `SidRunner::set_noise_floor(bool)` / `trace::render_with_noise` / `sid2wav --hiss`. OFF
by default; the default output is bit-identical to before (verified on a 60 s render).

- A uniform white source per chip cycle (xorshift32, integer-only, so native and wasm
  agree), added after the volume stage and the output coupling.
- Level `NOISE_FLOOR_6581 = 0.0109` per-cycle peak: the R4 captures' lead-in with buzz
  lines removed is close to white at about -61 dBFS over the audio band, -57.5 dBFS in
  model units. `NOISE_FLOOR_8580 = 0.0022` is INFERRED (the 8580 captures idle 14 dB
  lower, buzz included), not separately measured.
- The generator state rides the snapshot (`SNAP_VERSION` 4, 4 more bytes); the level does
  not, like filter overrides: both ends of a split must be constructed alike. The runner
  re-applies its setting after a restore.
- Check on Katakis (4-12 kHz, quietest 10% of 12 ms frames re band mean): real -30.1 dB,
  model with hiss -30.4, without -54.4. At 1.5-4 kHz the model reads 3 dB under the
  recording (-36.3 against -33.2): the real floor is slightly pinker than white.

Not done: no wasm ABI export, so the shipped kernel cannot turn it on (every live path
runs the 8580 with it off); unknown whether the real hiss follows the volume register
(modeled as constant); the harness has no flag to score the chip's own floor against a
recording in place of `--addnoise`.

### RSID host and digi playback, stage 1 (2026-12-11)

`crates/sid-player/src/rsid.rs`: a second hosting mode beside the PSID subset (which is
untouched), enough of a C64 to run tunes that install their own interrupt handlers.
Offline only so far: `sid_player::Tune` picks the host by file type, and `sid2wav` and
the `psid_trace` example use it. The live backend still takes `PsidPlayer` only.

Modeled, from the public hardware documentation (never from emulator source): $01
banking; both CIAs (timers A/B counting cycles or A's underflows, one-shot, force-load,
ICR with read-to-acknowledge; CIA 1 -> IRQ, CIA 2 -> edge-triggered NMI); the VIC as an
interrupt source only (PAL raster counter, compare, latch/enable); the SID trap as in
the PSID machine; and KERNAL STAND-INS, not the ROM (hardware vectors, the IRQ entry
through $0314, the exits at $EA31/$EA81/$FEBC, RTS elsewhere). Init runs in machine time
instead of being compressed to cycle 0, since many digi tunes never return from it.

Not modeled: sprites and badlines (the CPU never loses cycles to the VIC), time-of-day
clocks, keyboard, BASIC-flag tunes, and the UNSTABLE undocumented opcodes (the CPU core
rejects those and the host reports an error with the last 16 instruction addresses; the
stable ones were added by the coverage sweep below). Timing is per instruction, so a sample write can sit a few
cycles off.

First run, no tuning: all five fetched originals play for 30 s without error. Four play
volume-register samples (Arkanoid ~9.1 kHz, Great Giana Sisters and To Be on Top ~6.3 kHz,
Turbo Outrun ~6.0 kHz; 50-87 thousand volume changes in 30 s). Myth makes none in its
first 30 s.

Scored on stick v3 against the recordings (which are of these originals), next to the
sample-stripped `_PSID` conversions the manifest paired them with until now (distance dB,
ratio):

| Tune                | Chip | Original on the RSID host | `_PSID` conversion       |
|---------------------|------|---------------------------|--------------------------|
| Arkanoid            | 6581 | 2.986 (0.702)             | 8.606 (1.780)            |
| Arkanoid            | 8580 | 2.562 (0.603)             | 7.473 (1.545)            |
| Turbo Outrun        | 6581 | 2.877 (0.382)             | 12.914 (1.709) MISMATCH  |
| Turbo Outrun        | 8580 | 3.647 (0.484)             | 8.643 (1.142)            |
| Myth                | 6581 | 3.845 (0.644)             | 3.768 (0.631)            |
| Myth                | 8580 | 4.530 (0.761)             | 4.520 (0.757)            |
| Great Giana Sisters | 6581 | 3.802 (0.739)             | 9.375 (1.823) MISMATCH   |
| Great Giana Sisters | 8580 | 4.444 (0.864)             | 8.495 (1.649)            |
| To Be on Top        | 6581 | 2.959 (0.294)             | 15.772 (1.563)           |
| To Be on Top        | 8580 | 5.715 (0.567)             | 7.087 (0.702)            |

This is also the first scored validation of the volume-register DC term (`VOLUME_DC_*`):
it was calibrated on the volume-on step alone, and the digi tunes land at 2.6-3.8 dB on
the 6581 with it. The manifest's "ASSUMPTION: the conversion drives identical register
writes" is FALSE for four of the five `_PSID` rows; use the originals.

Listening verdict (user, 2026-12-11, Turbo Outrun on both chips and Arkanoid on the 6581
against the recordings): "digi works great".

Open: unit tests in rsid.rs are written but were not run at the time of writing; the
8580 scores on To Be on Top and Great Giana Sisters (5.7, 4.4) are the weakest and the
8580 DC is the less certain of the two constants; no live path (a digi stream is
thousands of writes a second, a wire question of its own).

### Coverage sweep (2026-12-11)

`crates/sid-player/examples/host_sweep.rs` runs many files for N seconds on whichever host each
needs and prints one line per file. Input: every .sid in five HVSC composer directories
(Galway, Tel, Huelsbeck, Hubbard, Daglish; 374 files, tunes only, in `.soasc/sweep/`)
plus the 34 manifest tunes. 20 s each, start song.

- First pass: 405 of 408 ran. The three failures were all DELIBERATE undocumented
  opcodes, none a host fault: ANC #imm after an ADC (Daglish: Stairway to Heaven on the
  RSID host, William Wobbler on the PSID host) and NOP abs,X as a three-byte skip
  (Galway: Combat School).
- `mos6502` now implements the stable undocumented opcodes from their published
  descriptions: the NOP family, SLO/RLA/SRE/RRA/DCP/ISC, SAX, LAX, LAS, ANC, ALR, ARR,
  SBX, SBC $EB. ANE, LXA, SHA/SHX/SHY/TAS and JAM still panic.
- Second pass: 408 of 408 run (349 PSID host, 59 RSID host), no file silent, and every
  other line identical to the first pass.

"Runs" is not "plays right", so five were spot-checked against recordings (stick v3,
30 s, distance dB and ratio, 6581 / 8580; all five MATCH on the music detector):

| Tune               | Host | Why chosen              | 6581          | 8580          |
|--------------------|------|-------------------------|---------------|---------------|
| Combat School      | RSID | NOP abs,X skip, samples | 4.659 (0.704) | 4.806 (0.726) |
| Stairway to Heaven | RSID | ANC                     | 4.029 (1.253) | 3.675 (1.146) |
| William Wobbler    | PSID | ANC                     | 5.115 (1.503) | 4.131 (1.214) |
| Savage             | RSID | samples, no gate writes | 1.858 (0.629) | 2.183 (0.744) |
| Mega Apocalypse    | RSID | RSID without samples    | 4.365 (1.139) | 4.368 (1.143) |

Open: William Wobbler is the weakest (envelope r 0.59, ratio 1.5) and not diagnosed; it
may be the chip model or the player. The sweep covers five composers of the 1985-1991
game era; demo-scene tunes are covered by the next section. Only the start song of each
file was run.

### Demo-scene sweep (2026-12-12)

Second coverage sweep, aimed at the gap the first one named. Input: 618 files in
`.soasc/sweep/scene/`: five scene composers (SounDemoN, Mahoney, LMan, Mitch and Dane,
Laxity; 353 files) and HVSC `DEMOS/A-F` (265 files). 20 s each, start song.

- First pass: 608 of 618 ran. Of the ten others:
  - 7 are RSIDs with the BASIC flag. Not hostable: there is no BASIC here. Expected.
  - 2 (Digi Freaks Digi, Dinos Megademo part 2, same player) stopped at `$010F`: their
    IRQ handler leaves through `$EA7B`, the middle of the system IRQ handler, where the
    KERNAL stand-in had an RTS. A host fault, not an opcode.
  - 1 (Byterapers Introsound) was flagged by the tool's few-writes heuristic. Not a
    fault: the tune is 38 bytes that set a sustained three-voice drone once and never
    write again. The recording is continuous sound and so is our render.
- Fix: `kernal_stand_in` in `crates/sid-player/src/rsid.rs` now fills `$EA34..$EA7D` with NOPs,
  so any entry into the handler slides into the acknowledge-and-return tail. Unit test
  `handler_may_leave_through_the_middle_of_the_system_irq`.
- Second pass: 611 of the 611 hostable files run (526 PSID host, 85 RSID host), and every
  other line is identical to the first pass. 37 files play volume-register samples (more
  than 500 volume changes per second).
- No file hit an unstable undocumented opcode (ANE, LXA, SHA/SHX/SHY/TAS, JAM). The first
  sweep's guess that demo tunes would need them is not supported by this sample.
- Two tool fixes from the Byterapers case: `host_sweep` labels such files FEW-WRITES, not
  SILENT, and `sid2wav` renders at least `--secs` even when the writes stop early (it
  used to stop one second after the last write).

Spot checks against recordings (stick v3, 30 s, distance dB and ratio, 6581 / 8580; all
five MATCH on the music detector, balance ok on all):

| Tune             | Host | Why chosen                         | 6581          | 8580          |
|------------------|------|------------------------------------|---------------|---------------|
| Digi Freaks Digi | RSID | the `$EA7B` fix, samples at 4.3 kHz | 3.470 (0.426) | 3.263 (0.400) |
| Digi Demo 19     | RSID | Mahoney sample player              | 2.840 (0.994) | 2.563 (0.897) |
| 2000 A.D.        | PSID | Laxity, typical scene player       | 2.270 (1.015) | 2.076 (0.929) |
| CiaTno           | PSID | SounDemoN, CIA-timed multispeed    | 3.588 (0.689) | 2.787 (0.535) |
| Dazzler          | PSID | Mitch and Dane                     | 3.729 (0.917) | 3.028 (0.745) |

Found the same day from the site, not the sweep: Parallax (Galway, in the manifest since
the start) rendered as silence because the rip never writes `$D418`. Both sweeps passed
it, since they count writes and never look at the output level. Fixed by the PSID default
volume (see [gotchas.md](gotchas.md)); with it Parallax scores 4.696 dB, ratio 1.768 on
the 6581 (stick v3, 30 s, MATCH r 0.948), which is a poor chip-model score and not yet
looked at. Open: the sweeps should flag zero-output files, not only few-write ones.

Limits, unchanged in kind: "runs for 20 s" is the bar for the 611, and five were scored.
`DEMOS/A-F` is one of five DEMOS directories. Byterapers was not scored: `soasc_compare`
renders only as long as the trace, so a one-shot tune gives a one-second model render
("reference too short"), and it prints a garbage Pearson r for that case.

### 6581 tap gains, resonance, and the level test (2026-12-12)

`soasc_compare --tf` run on the MOS6581R4 recordings of 27 tunes (12 ms frames, --debuzz),
reading each "recording" fit against the "model" fit of the same setting, which shows the
fit's own bias. New: `TF_LEVELS=1` also fits the quieter and the louder half of each
setting's frames (split at the median routed power) and prints the routed level.

Level-dependent cutoff (the proposed model for 6581 filter distortion): NOT FOUND BY THIS
TEST, and the conclusion was wrong; see "6581 signal-dependent cutoff" below. Where
the fit is clean (rms under 0.6 dB) the two halves agree within about 10%: Noisy Pillars
on nine settings over fc 640-1471 with 2-5 dB between halves, Cybernoid II on eight,
Katakis on eight with 5-8 dB between halves. The tunes that read differently between
halves (Delta, CiaTno, Great Giana Sisters, Hawkeye's short dwells) fit badly (rms 1-2.5
dB), and Delta's halves differ 5x in cutoff with 1.5 dB between them, so level is not
what separates them. Delta and Noisy Pillars sit at the same routed level and the same
register range and still read 2.4-2.9 kHz against 330-460 Hz. Limits: the level range
inside one held setting is small, and a split by level is also a split by whatever else
changes with level (note, waveform). No state-dependent cutoff was implemented.

High-pass tap gain: ADOPTED, `FilterParams::hp_gain` 0.58 on the 6581 (8580 stays 1, not
measured there; `--hpgain`). The three tunes that sum HP with another tap read the other
taps 4.6-6 dB over it (RoboCop 3 LP +4.6, Bionic Commando BP +4.6, Wizball subsong 3 LP
+6.0). Stick v3 sweep, distance dB:

| Tune             | 1.0   | 0.75  | 0.65  | 0.58  | 0.5   | 0.45  | 0.35  |
|------------------|-------|-------|-------|-------|-------|-------|-------|
| Bionic Commando  | 3.979 | 3.729 | 3.641 | 3.589 | 3.546 | 3.531 | 3.542 |
| RoboCop 3        | 3.912 | 3.771 | 3.746 | 3.739 | 3.863 | 3.886 | 3.936 |
| Wizball (song 3) | 5.694 | 5.533 | 5.476 | 5.442 | 5.415 | 5.408 | 5.427 |

Ratios at 0.58: Bionic Commando 0.854 -> 0.770, RoboCop 3 1.012 -> 0.967, Wizball
song 3 0.782 -> 0.747. The other 24 tunes never select HP and are bit-identical.

Cutoff table: NOT CHANGED. The recording reads below the model's own fit on most
settings (ratio about 0.85 under fc 640, 0.55-0.75 over fc 768-1471), which says the
table is too high. A table rebuilt from those ratios
(`--knots 240,240,243,246,246,265,270,330,500,520,1760,2400,3900,6000,8000,10000,12000`)
scored worse: mean of 27 tunes 4.988 -> 5.027, Delta 7.412 -> 8.335, and Noisy Pillars,
the tune most of the points came from, 2.875 -> 2.959. The fit and the metric disagree
here; unresolved.

Resonance: NOT CHANGED. The fits read Q 1.5-2.0 at resonance 15 and 1.2-1.5 at 11, where
the model's own fit reads its 1.2 and 1.0 back correctly. `--qmax 1.6` moved the mean
4.988 -> 4.985 with no consistent direction (Delta 7.412 -> 6.869, Nemesis 2.706 -> 2.899),
the same result as the earlier trial.

The 27-tune means above include four `_PSID` conversion traces (To Be on Top, Turbo
Outrun, Great Giana Sisters, Arkanoid: 15.772, 12.914, 9.375, 8.606) that the harness
cache still holds. They are the sample-stripped conversions scored against recordings of
the originals (see "RSID host and digi playback, stage 1"), not a model fault; the
originals rescored 2026-12-12 at 2.959, 2.877, 3.802 and 2.986. No candidate moved them,
so the comparisons stand, but the absolute means are inflated by about 1.3 dB.

### 6581 signal-dependent cutoff (2026-12-12)

Corrects the level test in the section above, which looked in the wrong place. Item 4 of
that day's list was "the fits say the cutoff table is too high, the metric says it is
not". Finding: the two do not disagree; the TUNES do. Comparing the measured per-band
response (`TF_BANDS=1`, recording over source against model over source, no fitted
filter involved) splits them in two groups:

- Partly routed tunes (Noisy Pillars, Cybernoid II, Katakis, Myth; 25-77% of source power
  through the filter) read a cutoff 15-45% under the table and fit cleanly.
- Tunes that route nearly everything through a low-pass (Delta 85-100%, CiaTno 92%, both
  voice 1 only at resonance 15) show the same shape against the model: +4 to +7 dB from 1
  to 4 kHz, -4 to -8 dB under 500 Hz, -3 to -6 dB above 8 kHz. The fit reads that as a
  cutoff of 2-4 kHz with Q pinned at the grid minimum, rms 1-5 dB.

Only a fully routed tune shows the filter's stopband; with partial routing the direct
voices cover it, which is why the level split on Noisy Pillars and Cybernoid II saw
nothing. So Delta's recording is probably not a different chip (the hypothesis recorded
under the cutoff table): it is the one probe-set tune that exposes the stopband.

Model: `FilterParams::fc_mod` (`--fcmod`), the cutoff curve read at
`fc + fc_mod * node` every cycle, node normalized to the three-voice full scale.
Arithmetic only. Basis: the 6581's integrator resistors are transistors whose
conductance depends on the signal voltage as well as the control voltage (die-level
literature); no emulator consulted. Which node, at +-1500 on eight tunes (mean distance,
stick v3; off = 3.865): input 3.810 / 3.819, high-pass 4.006 / 3.685, BAND-PASS 3.397 /
3.596, low-pass 3.626 / 3.527, per-integrator (HP for the first, BP for the second) 4.092
/ 3.735. Band-pass, positive, was kept and the others removed from the code.

Strength, 23 tunes, 6581, stick v3, distance dB:

| Tune                | 0     | 500   | 750   | 1000  | 1250  | 1500  |
|---------------------|-------|-------|-------|-------|-------|-------|
| Delta               | 7.412 | 6.179 | 5.910 | 5.476 | 4.503 | 4.139 |
| CiaTno              | 3.588 | 3.364 | 3.110 | 3.065 | 3.111 | 3.214 |
| Green Beret         | 5.057 | 4.493 | 4.541 | 4.499 | 4.459 | 4.514 |
| Wizball (song 1)    | 5.148 | 5.127 | 5.097 | 5.013 | 4.894 | 4.878 |
| Dazzler             | 3.729 | 3.681 | 3.657 | 3.627 | 3.601 | 3.583 |
| Hawkeye             | 2.658 | 2.578 | 2.588 | 2.594 | 2.605 | 2.620 |
| Cybernoid II        | 2.639 | 2.588 | 2.595 | 2.601 | 2.598 | 2.601 |
| Noisy Pillars       | 2.875 | 2.854 | 2.926 | 3.035 | 3.173 | 3.332 |
| Katakis             | 4.510 | 4.512 | 4.514 | 4.517 | 4.529 | 4.551 |
| Myth                | 3.768 | 3.761 | 3.767 | 3.777 | 3.788 | 3.806 |
| Last Ninja 3        | 2.183 | 2.174 | 2.173 | 2.176 | 2.187 | 2.206 |
| mean of 23          | 3.791 | 3.693 | 3.674 | 3.653 | 3.613 | 3.613 |

The other twelve move under 0.02 dB at every value. First shipped at 500, the largest
value that raises no tune (Katakis +0.002). Delta, CiaTno and Wizball keep improving to
1000-1500 while Noisy Pillars gets worse from 750. SET TO 1000 BY THE USER the same day,
knowingly breaking the trend gate on Noisy Pillars (+0.160), Myth (+0.009), Katakis
(+0.007) and Wizball song 3 (+0.017), on condition that the per-cycle cost came down
(below). William Wobbler at 1000: 4.745 (1.395), worse than at 500. Ratios at 500: Delta 0.958 -> 0.802, Green Beret
0.769 -> 0.683, CiaTno 0.689 -> 0.646. Also William Wobbler 5.12 (1.50) -> 4.627
(1.360), not in the 23.

With `fc_mod` on, the lower cutoff table from the section above still does not help
(`--fcmod 1000` with those knots: Delta 5.476 -> 7.078, Noisy Pillars 3.035 -> 2.979).
Not done: refitting the table and `lp_leak` jointly with `fc_mod` (the leak was fitted
to supply stopband energy that this now partly supplies), and the resonance range.
Cost: the cutoff curve is held as one line per knot interval in coefficient units
(`FilterParams::w_lines`, built once per parameter set), so the per-cycle read is a
multiply, a truncation and a multiply-add. Chip-only render of Delta, 31 s: 737 ms with
`fc_mod` off, 753 ms on (2%); the first version, which interpolated the knot table in
Hz every cycle, took 777 ms (5%). The two versions score identically to 0.001 dB on all
23 tunes. Snapshot format and wasm ABI unchanged.

### 6581 leak and cutoff table refitted with fc_mod (2026-12-12)

With `fc_mod` 1000 fixed. 21 tunes: the 17 of the 23 that use the filter plus the four
RSID originals. Stick v3, 6581, distance dB.

`lp_leak` (`--lpleak`), shipped table:

| Tune              | 0     | 0.01  | 0.02  | 0.03  | 0.04  | 0.05  |
|-------------------|-------|-------|-------|-------|-------|-------|
| Wizball (song 1)  | 4.378 | 4.450 | 4.571 | 4.714 | 4.864 | 5.013 |
| Green Beret       | 3.996 | 4.041 | 4.143 | 4.266 | 4.398 | 4.499 |
| Delta             | 5.235 | 5.572 | 5.453 | 5.420 | 5.435 | 5.476 |
| Katakis           | 4.536 | 4.476 | 4.448 | 4.450 | 4.475 | 4.517 |
| CiaTno            | 3.022 | 3.022 | 3.024 | 3.032 | 3.046 | 3.065 |
| Nemesis           | 2.650 | 2.661 | 2.672 | 2.683 | 2.694 | 2.706 |
| Cybernoid II      | 2.571 | 2.577 | 2.583 | 2.589 | 2.595 | 2.601 |
| Ghouls'n Ghosts   | 5.605 | 5.524 | 5.448 | 5.384 | 5.332 | 5.291 |
| mean of 21        | 3.599 | 3.615 | 3.616 | 3.626 | 3.641 | 3.657 |

The mean falls all the way to 0. Before `fc_mod` it was flat between 0.04 and 0.06: the
leak was standing in for stopband energy that the signal-dependent cutoff now supplies.
ADOPTED at 0.03 (was 0.05, the user's decision by ear on Katakis): Katakis, the tune
that decision was made on, now has its optimum at 0.02-0.03. Against 0.05 one tune gets
worse, Ghouls'n Ghosts +0.093, and Dazzler +0.001. Going to 0 gains another 0.03 on the
mean (Wizball, Green Beret, Delta) at +0.22 more on Ghouls and +0.09 on Katakis; not
taken, because the 0.05 was a listening decision and this has not been listened to.

Cutoff table: NOT CHANGED. Whole-table swaps at leak 0 / 0.03 / 0.05 / 0.08 (17 tunes,
mean): shipped 3.704 / 3.737 / 3.776 / 3.849; the lower table from "6581 tap gains..."
3.835 / 3.816 / 3.851 / 3.918; the geometric mean of the two 3.815 / 3.802 / 3.838 /
3.907. Region by region at leak 0.05 (21 tunes, mean; shipped 3.657), each region set
to the lower table's values with the rest shipped:

| Region (fc)        | Mean  | Moves most                                                    |
|--------------------|-------|---------------------------------------------------------------|
| 0-384              | 3.702 | Delta +1.078, Wizball -0.183                                  |
| 896-1152           | 3.666 | Delta +0.388, Nemesis -0.214, Bionic Commando -0.078          |
| 1280-1536          | 3.657 | Delta +0.112, CiaTno +0.078, Nemesis -0.060, Noisy P. -0.056  |
| 1664-1920          | 3.656 | nothing over 0.007: no tune constrains the top of the table   |
| 1664-2047, lower   | 3.656 | nothing over 0.012                                            |

Reading: every lowering that the partly routed tunes' fits asked for is paid for by
Delta, so the conflict between the two groups is smaller with `fc_mod` but not gone.
The knots above fc 1536 remain unconstrained by any tune scored here.

Ratios after this section: Delta 0.704, Green Beret 0.648, Katakis 0.527, CiaTno 0.582.

## Phases

Each phase lands green and headless-verifiable. The siddump carve-out lets real-tune traces
exist from phase 0 and the SOASC harness run from phase 2, before our own player exists.

- [x] Phase 0, chip digital core + traces. `sid-core` crate: oscillators, LFSR, sync, ring mod,
  ADSR, register file. Fixtures: hand-authored register traces (scale, arpeggio, gate torture,
  sync/ring demos) plus siddump-derived .regstream dumps of a few manifest tunes (user-run
  script). WAV + trace assertions; native render only.
  Landed: `crates/sid-core/` (workspace member, zero deps; `cargo test -p sid-core`). Register-exact
  oscillators (accumulator, tri fold, saw, pulse comparator, 23-bit LFSR noise with die tap
  mapping), hard sync, ring mod, ADSR with the equality-compare rate counter (delay bug and
  sustain-raise fall-through covered by tests), register file with OSC3/ENV3 readback.
  `.regstream` fixtures in `crates/sid-core/fixtures/` (regenerate via the `gen_fixtures` example);
  `render_trace` example renders any trace to WAV with RMS/pitch diagnostics;
  `scripts/siddump-regstream.sh` is the user-run siddump converter, exercised 2026-07-13
  against Commando and Delta: frame-1 writes match siddump's table, and the FCut column was
  confirmed to carry the 11-bit cutoff in bits 15..5. Tune-derived .regstream dumps are
  regenerable dev data; keep them out of git (they encode copyrighted tunes). The phase-0
  PROVISIONAL markers (combined waveforms, pulse polarity, test-bit behavior, waveform-0
  hold) were all settled or upgraded in later rounds; see "Chip model: settled facts".
- [x] Phase 1, kernel + wire. Compile `sid-core` to wasm32; kernel VM event-queue extension;
  `RegFrame`/`RegKeyframe` messages; catalog entry. Split test over local_pair: backend replays
  a fixture trace, client kernel renders, native-vs-wasm renders bit-identical, keyframe resync
  after simulated loss.
  Landed: `sid_core::runner::SidRunner` is the one clock/event-queue/decimator implementation
  behind the native renderer, the wasm kernel (`crates/sid-core/src/wasm_abi.rs`, the generic `ev_*`
  event-kernel ABI; build via `scripts/build-sid-wasm.sh` after
  `rustup target add wasm32-unknown-unknown`), and the backend reference chip. Wire: additive
  prost messages `EventKernel`/`RegFrame`/`RegKeyframe` (tags 15-17), RegFrames packed 6 B/write
  on the RELIABLE stream. VM extension: `client::kernel::EventKernel` (singleton, cycle-stamped
  event queue, state snapshot in/out; per-voice kernels untouched). Client:
  `client::sidvoice::SidStreamVoice` (seq-gap detection, drop-until-keyframe, exact restore).
  Backend: `backend::models::sid::serve_sid_trace` + a `sid_loop` session thread replaying
  the host's trace-override env var (or the built-in arpeggio fixture) while `sid` is selected. Tests:
  `tests/sid_split.rs` (trace reconstruction in order, native-vs-wasm bit-exact, gap resync,
  late join; wasm tests skip until the kernel is built).
  Keyframe-resync open question RESOLVED by design+test: the keyframe `state` is the backend
  reference runner's snapshot = CHIP + absolute cycle only (~100 B); the client re-derives its
  sample clock locally, making post-resync output bit-identical to an uninterrupted client
  once the resampler history has refilled (`runner::resync_settle_samples`, ~30 samples at
  48 kHz; it was "from the second sample" under the box decimator, see "Resampler" in the
  measurement history). `regs` stays in the
  keyframe as the degraded stateless-client fallback (unimplemented).
  GUI playback landed as the follow-up: a persistent SID engine voice (`engine.rs`
  `SidVoiceState`) renders the kernel block-by-block in the audio callback under the LIVE
  epoch deadline (`EventKernel::set_realtime`; a deadline miss fails the voice to silence,
  never an xrun), with a 3-frame (~60 ms) jitter cushion before first render and a fade-out
  when frames stop (deselect). The backend session side holds a `SidTraceStreamer` so a
  looped trace is ONE continuous seq/cycle stream (no kernel re-ship or state seam per pass;
  release tails get a keyframe-period of empty frames at the seam). Try:
  `<host client> --gui --local-server --instrument sid` (add `--wav` to
  capture; the host's trace-override env var (`=path.regstream`) on the backend side picks the tune, e.g. a
  siddump dump of a real tune). The replay paces on an ABSOLUTE frame schedule (naive
  per-frame sleep ran a few percent slow from sleeper overshoot, drained the cushion, and
  stalled the tune mid-song; found by ear, fixed like the neural loop). Remaining drift is
  audio-clock vs wall-clock ppm; an occupancy servo like the neural voice's is the fix if a
  very long session ever drains the ~100 ms cushion.
- [x] Phase 2, filter + analog layer + SOASC harness, 8580 first. Circuit-model filter, DAC
  weights, output path; response-curve assertions from published measurements. SOASC manifest +
  fetch script (starter manifest landed early: `scripts/soasc-manifest.tsv`, 31 verified
  tunes); pairing (siddump traces for now), alignment, metric; first acceptance numbers
  recorded and thresholds set; 8580 parameter fitting against the recordings.
  Landed: `crates/sid-core/src/filter.rs` (two-integrator SVF at the chip clock, f64, NO libm on the
  runtime path so native-vs-wasm bit-equality holds; per-revision `FilterParams`), full
  routing/3OFF semantics in `chip.rs`, snapshot v2 (adds filter state), combined waveforms
  upgraded to AND + neighbor pull-down (depth later measured; see "settled facts"), C64 output path
  (`analog.rs`, harness-side comparison chain), Goertzel response-curve tests, a `filter`
  fixture, and the harness: `crates/sid-core/examples/soasc_compare.rs` (WAV in, hand-rolled FFT,
  32-band log-spectral distance with per-band time-mean removal = level/EQ tolerant,
  envelope-correlation alignment, cross-revision scale, grid fit) driven by the user-run
  `scripts/soasc-harness.sh` (ffmpeg + our player). 8580 DACs are near-ideal so linear IS
  the model; the 6581 ladder + filter curve are follow-up personality work.
  The metric grew into the four-detector battery and the filter parameters were settled by
  measurement across several rounds; see "The metric", "Chip model: settled facts", and
  "Measurement history" above for the current form, the facts, and how they were reached.
- [x] Phase 3, our PSID player. 6502 core (Dormann suite green; core landed early, see "The
  player" above), PSID loader, frame/CIA scheduler, backend model streaming RegFrames from a
  selected tune. Cross-check: our player's
  traces vs the siddump fixtures for the same tunes, then siddump is retired from the loop.
  6581 parameter-set fitting continues on the now self-hosted harness.
  Landed: the `crates/sid-player/` workspace crate (deps: `mos6502` + `sid-core` only): PSID v1-v4
  loader (RSID and play-address-0 rejected with clear errors), flat 64 KB machine with a SID
  trap bus (writes recorded as machine-time events; an embedded native chip serves live
  OSC3/ENV3 reads, the oscillator-as-RNG path), CIA timer-A latch capture, and a frame/CIA
  scheduler with REAL sub-frame write timestamps (frame start + CPU cycles inside the call;
  siddump was always frame-granular). Backend: `SidTraceStreamer::play_tune` streams a live
  player per frame (variable frame length: PAL or CIA period), selected via
  `--sid-tune <file.sid>` + `--sid-subsong <n>` on `<host backend>` and `<host client>
  --local-server` (falls back to trace mode); a 6502 panic (undocumented opcode, none
  implemented yet) ends the tune, never the session. Tooling: `crates/sid-player/examples/`
  has `psid_trace` (dump a .regstream; `scripts/soasc-harness.sh` is SELF-HOSTED on it),
  `probe_reads` (flag reads of memory the PSID-subset machine does not provide -- the
  classic "right notes, dead instrument" cause), and `cia_probe` (log live CIA-rate
  changes for multispeed diagnosis). siddump's last job is `scripts/verify-player.sh`
  (the one-time cross-check).
  Cross-check results (2026-07-13, per-frame end-state of all 25 registers, 30 s each):
  Commando, Monty, Delta, Cybernoid II, RoboCop 3, Katakis = 0.00% mismatches (~37k checks
  per tune). Ghouls = 1.0%, confined to $15: the siddump CONVERTER's quantized cutoff
  reconstruction, not the player. Wizball diverges broadly as expected: siddump calls
  CIA-speed tunes at frame rate, our player runs the tune's real latched CIA period, so ours
  is the more faithful side. Verdict: player verified; siddump retired from the loop.
  Post-verification hardening: the CIA rate is tracked LIVE (`play_frame` re-samples the
  latch after every call; consumers loop on `machine_time()`, never on a load-time frame
  count) and the machine serves live CIA timer-A and VIC raster reads (players use them as
  LFO/randomness sources; flat-RAM zeros freeze such modulation).
  Remaining from this phase's scope: the 6581 personality follow-up. The S-curve cutoff is
  now DONE (measurement round 6 above; Delta 1.45 -> 1.11); the DAC ladders were measured
  UNNECESSARY (filterless 6581 already at the floor); the filter-distortion refit and the
  sync bass are the two open items.
- [x] Phase 4, live instrument mode. Local MPE-to-register mapping (bend to freq registers,
  pressure to PW or cutoff; onset-critical writes always local), sustain semantics, and the
  multi-client jam probe: two clients uplink into one backend machine state, contending for 3
  voices and one filter (the cross-client interactivity that justifies a backend here at all).
  Landed on the patch pipeline from
  [research-sid-instruments.md](research-sid-instruments.md): `sid-player`'s `extract`
  turns a tune's register programs into ranked `.sidpatch` instruments, the backend ships
  kernel + patches over the wire on `--sid-patches` (zero client files; keys 1-9 select),
  and `PatchSynth` is the 3-voice live mapper. It grew the live-expression surface
  (per-note bend folded into the pitch programs, per-note pressure with a patch policy:
  filtered patch -> cutoff, pulse patch -> pulse width; sustain pedal holds gates), with
  frequency/PW/cutoff emitted ON CHANGE so a sustained steady note costs zero writes. MPE routes to it end to end: in patch mode the
  MIDI shell sends note/bend/pressure/pedal as PatchCmds to the 50 Hz mapper thread feeding
  the local event kernel (`--gui --midi --sid-patches ...`; Push pads bend/press the
  Commando bell). GUI Space pedal follows the same path. Jam: `tests/sid_jam.rs` proves the
  cross-client claim HEADLESS over two in-process transports into ONE shared machine: both
  clients receive a byte-identical broadcast, client B's note-on audibly STEALS client A's
  oldest voice, keyframes flow, the stream renders. Half of the ops work has since landed
  project-side: `<host backend>` serves concurrent QUIC clients (thread per connection,
  authenticated identities via `--users`, see shared/auth.rs), but each session has
  INDEPENDENT state.
  WAN-CORRECT JAM (2026-07-14). `sid_jam`'s shared authoritative machine is the WRONG
  model for a real link: everyone renders the backend's broadcast, so a player's OWN note
  waits a full RTT -- only playable on a LAN, and it contradicts the project's ~10 ms
  onset constraint. The correct topology, now built and headless-proven, inverts it: each
  player runs its OWN local chip and plays the voices it OWNS at ZERO latency (Design Law:
  onset lives local), while bandmates' register writes arrive one RTT late and merge into
  the same chip as a latency-tolerant LAYER (hearing a bandmate ~25-50 ms late is the NMP
  budget; your own timing stays exact). It is sound for the SID specifically because the
  chip is DETERMINISTIC and voices are PARTITIONED disjointly across players (each writes
  only its own voice's registers, so writes never collide and the chips agree on a voice
  once its writes arrive); the shared filter is an LTI control, which Design Law explicitly
  permits streaming across the net. Landed: the wire messages `JamJoin`/`JamAssign`
  (voice ownership + shared clock base); `backend/models/jam.rs` (`JamRoom`, the disjoint
  voice-assignment authority + a `relay` fan-out that never echoes a sender its own writes);
  `client/jam.rs` (`JamVoice`, a local chip that plays owned voices immediately and merges
  bandmate writes late). Tests: `tests/sid_jam_wan.rs` proves end-to-end over two in-process
  transports that a player's own note sounds in its FIRST block (before any relay could
  complete) while a bandmate's note appears only one latency later, without the two voices
  corrupting each other.
  RUNNABLE OVER QUIC (2026-07-14). The relay is now wired to the concurrent multi-client
  backend and there is a playable client: `JamHub` (the live room -- voice
  assignment + relay + join/leave voice reclamation, `Arc<dyn Transport>` members fanned
  out from any thread), `backend::serve_jam` (a connection served as a jam member),
  `<host backend> --jam` (every connection joins ONE shared SID room, auth still applies),
  and `<host client> --jam --connect HOST:PORT [--user NAME]` (`src/jam_client.rs`: cpal +
  raw-tty, one shared `JamVoice` touched by the audio/keyboard/network threads; your own
  keys play locally at zero latency, bandmates apply as the late layer). Verified over REAL
  QUIC: `tests/jam_quic.rs` (two clients join, disjoint voices, A's frame relayed to B and
  NOT echoed to A) and a live two-client smoke (member 0 -> voice [0], member 1 -> voice
  [1], concurrent).
  GUI + RT-SAFETY (2026-07-14). The jam client is now RENDERED THROUGH THE AUDIO ENGINE,
  not a private cpal stream with a `Mutex<JamVoice>` in the callback. `client/jam.rs` split
  into `JamMapper` (control-side note->register writes) and `JamChip` (audio-side chip); the
  engine OWNS a jam voice (`Cmd::JamOn`/`Cmd::JamWrites`) and both the keyboard/GUI thread
  and the network reader only SEND writes down the command channel -- nothing locks the
  callback (the same discipline as the other persistent voices). This unified the two
  frontends: `--jam` (terminal, raw tty) and `--jam --gui` (dashboard playing surface with a
  jam status line) both drive the one engine jam voice. The engine jam voice renders through
  the SHIPPED WASM EVENT KERNEL (`build_jam_kernel` -> `EventKernel`, realtime mode), the same
  sandboxed path the tune/patch SID voice uses -- writes are queued at cycle 0, which the
  kernel clamps to "now" (no jitter cushion, so own notes stay zero-latency). The headless
  jam tests keep using the native `JamChip`/`JamVoice` (bit-identical, and no built-kernel
  dependency, so they always run).
  PATCH JAM (2026-07-14). Jamming now plays the EXTRACTED INSTRUMENTS
  (research-sid-instruments.md), not a fixed saw. `<host backend> --jam --sid-tune X`
  extracts the tune's patches ONCE and ships them inline in every `JamAssign` (`patches`
  field, .sidpatch text) as the room's shared palette; palettes only shape how the RECEIVING
  player maps its own notes (bandmates hear raw register writes), so they need no room-wide
  consistency. Client-side, notes go through a 50 Hz jam mapper thread (`spawn_jam_mapper`,
  the jam twin of `spawn_patch_thread`) running `PatchSynth::with_voices` -- the synth
  restricted to the player's OWNED voices (allocation and steal stay inside the subset;
  empty subset = listener). Keys 1-9 select a patch, Space is the pedal, in both frontends.
  THE SHARED-$17 MERGE RULE: voices are disjoint but `$17` (routing+res) is one shared
  byte, so player A's whole-byte filter write would silence player B's routing. Each
  client feeds bandmates' observed `$17` writes back to its mapper
  (`PatchSynth::observe_filter`), and every own emission composes own res + own routing +
  bandmates' last-seen routing (tested: `foreign_filter_routing_survives_own_filter_writes`).
  Res/mode/cutoff stay last-write-wins (shared knobs -- a shared wah, not a correctness
  issue). Notable: ring mod couples ADJACENT voices, so with patches like Commando's `15`
  bell, a player's timbre is modulated by a BANDMATE's oscillator -- the polyphonic
  ring-mod discovery, now cross-player. MPE JAM INPUT (2026-07-14): `--midi` works in both
  jam frontends; the MIDI router's existing patch branch emits exactly the PatchCmds the
  jam mapper consumes, so a filled patch slot pointing at the mapper's channel was the
  whole wiring (note/bend/pressure/pedal -> the player's owned-voice register programs).
  Deferred still: zero-crossing crossfade on a shared-filter change and cross-voice sync
  semantics polish.
- [ ] Phase 5, deferred tail (only if wanted): RSID/full-machine hosting, digi tunes as the
  datagram-pacing torture test, NTSC clock.

## Budgets (estimates, to be replaced by telemetry)

- Downlink: a busy tune is a few hundred bytes per 50 Hz frame; ~5-10 kB/s. Digi tunes are the
  outlier (kHz write rates) and are deferred with phase 5.
- Client compute: the whole chip model well under the measured 512-partial stream ceiling.
- Backend compute: 6502 at ~1 MHz emulated is trivial. Never argue offload economics from this
  instrument; its backend value is state and interactivity (below), not FLOPs.

## Backend-value check (design-backend-value.md)

Honest reading: as a solo local instrument, the SID fails the invariant (everything fits
client-side; the backend would be a tune server). The modes that pass:

- Tune mode: the running player is live program state; every frame depends on machine history
  the client cannot cache. Same category as the sympathetic field.
- Jam mode (phase 4): multiple clients on one machine is cross-client interactive state,
  the strongest category.
- IP mode (optional, later): a licensed tune library or premium chip-personality parameter sets
  staying server-side.

If a deployment uses none of these, the honest configuration is local-only, and the plan treats
that conclusion as the invariant working.

## Design-law and patent check

- Wire carries register writes and parameter data, never audio, in either direction.
- No nonlinear system is split: the whole chip (including its nonlinear filter) is one client
  kernel; the backend runs only the player.
- Onset timing lives local: in live mode, gate and frequency writes are generated client-side;
  in tune mode there is no player-initiated onset to protect (playback is not performance, and
  the stream enters like any late-tolerant layer).
- No head/tail pattern exists anywhere in the design; a local-onset-plus-streamed-continuation
  SID was considered and rejected (patent space AND the no-onset-audio law).

## Open questions / risks

- `crates/sid-instrument/` (added 2026-12-12, the engine of the VST3 plugin in the sibling
  repository) has knob-style modulation shared by its three voices: vibrato, pulse-width
  sweep and arpeggio, stepped 50 times a second, plus pitch bend and per-voice filter
  routing. It stays separate from the register programs of `crates/sid-player/src/patch.rs`
  (user, 2026-12-12). Since 2026-12-13 (user: the plugin should also play a tune's
  instruments as the tune did) a patch may carry a `Program`: up to eight waveform steps,
  a pulse program and a pitch program, read by the age of the note in ticks, in place of
  the waveform knob and the modulation. It is still its own type, not `patch.rs`'s: the
  audio thread needs fixed size and no allocation, and `PatchSynth::frame` allocates. The
  plugin repository converts one to the other. Its pitch part stops at the release, as
  `PatchSynth`'s does. Six unit tests cover `Program` here (2026-12-13: wave steps, pulse and pitch programs,
  what it overrides, release, block-size independence); it was also checked by rendering
  against `PatchSynth` from the plugin repository's standalone
  (`undead-sid --sid FILE --wav OUT`).
- Partly fixed 2026-12-13 (found the same day): a note whose attack rate is faster than
  the release rate the envelope was idling on starts up to 33 ms late, because the
  envelope's rate counter has to wrap. The chip does this and `sid-core` models it. With
  attack 0 and release 6 the counter is past the attack period 97 % of the time, so
  nearly every such note was late. `sid-instrument` now parks a voice once its release
  has run out (timed from the datasheet release time, plus two ticks): it writes release
  rate 0, the shortest period, so the counter is never past any attack period and a note
  on a silent voice starts at once. Register writes only; nothing in `sid-core` changed.
  Still late, as on the chip: a note that retriggers or steals a voice that is still
  sounding, a note within 33 ms of the moment a voice parks, and the first notes after a
  chip-model switch. A cure for those needs look-ahead (the players' hard restart two
  frames early) or a different voice-allocation order (prefer parked voices); neither is
  done. `PatchSynth` writes the envelope
  registers at each note-on and has the same exposure after its first note.
- RoboCop 3's low-band residual: mostly capture-machine buzz, not a model fault (see
  "6581 on RoboCop 3: diagnosis" and "Measuring stick v2"). No longer an open model issue.
- The 6581 personality: the cutoff curve is measured and the low-pass leak is fitted (see
  their sections). The high-pass tap gain is measured (`hp_gain`). Still borrowed from the 8580:
  resonance and the input distortion. The cutoff follows the signal (`fc_mod` 1000, the user's
  choice; see "6581 signal-dependent cutoff"). The leak was refitted with it (0.03) and
  no change to the table scored better (see "6581 leak and cutoff table refitted with
  fc_mod"); open: resonance, and `input_a2`. The DAC ladders are unmodeled and
  were measured to be unnecessary.
- William Wobbler (ratio 1.40 on the 6581, envelope r 0.59) and Parallax (ratio 1.77 on
  the 6581) are the two worst ratios and neither is diagnosed.
- Combined-waveform fidelity without any emulator oracle: the two-pass pull-down passes the
  probe set, but the analytic model may under-constrain tunes that lean harder on combined
  tables. Fallback is measuring a real chip (also the fallback for filter fits).
- SOASC mirror durability and licensing of derived fits: recordings are used as measurement
  data, and fitted parameters are facts, but keep the manifest small and documented.
- Per-unit 6581 variance means "faithful" needs a declared reference personality per parameter
  set; SOASC's specific chips become our named references (inferred: acceptable, since the goal
  is an instrument, not preservation).

Resolved (kept so they are not re-asked): keyframe resync scope was decided in phase 1 (the
keyframe carries the chip snapshot + cycle; resync is bit-exact from the second sample);
the SOASC T-numbering scare resolved to the naive rule (T00n+1 = subsong n) once the tempo
and cache bugs were fixed.
