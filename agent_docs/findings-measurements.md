# Findings: the measurement record

Dated records of what was measured against SOASC recordings, what each round changed, and
what it taught. Add a section per round; never rewrite an old one. Numbers are tagged with
the measuring stick they were taken on, and numbers from different sticks are not
comparable: read "Measuring stick v2" and "Capture noise: measuring stick v3" below before
quoting or comparing any ratio.

Section names quoted in these records that live in other files:

| Quoted name                        | Where it is now                                                                    |
|------------------------------------|------------------------------------------------------------------------------------|
| "Chip model: settled facts"        | [architecture-chip.md](architecture-chip.md)                                       |
| "The metric", "Validation"         | [architecture-validation.md](architecture-validation.md)                           |
| "The player"                       | [architecture-player.md](architecture-player.md)                                   |
| "Phases", "Open questions / risks" | [plan-sid-instrument.md](plan-sid-instrument.md)                                   |
| "Measurement history"              | this file; its first section is "Rounds 1 to 6"                                    |

## Rounds 1 to 6 (2026-07-13 and 2026-07-14)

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

## Resampler (2026-12-11)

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
- A snapshot restore is exact after `resync_settle_samples` (measured: last differing sample 26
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

## 6581 on RoboCop 3: diagnosis (2026-12-11)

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

## Measuring stick v2 (2026-12-11)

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

## Volume-register DC and output coupling (2026-12-11)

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
  snapshot (`SNAP_VERSION` 3, 8 more bytes), so a snapshot restore stays exact.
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

## 6581 cutoff curve, measured per register bucket (2026-12-11)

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

## 6581 low-pass leak: shipped at 0.05 (2026-12-11)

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

## Capture noise: measuring stick v3 (2026-12-11)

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

## Optional chip noise floor (2026-12-11)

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

## RSID host and digi playback, stage 1 (2026-12-11)

`crates/sid-player/src/rsid.rs`: a second hosting mode beside the PSID subset (which is
untouched), enough of a C64 to run tunes that install their own interrupt handlers.
Offline only so far: `sid_player::Tune` picks the host by file type, and `sid2wav` and
the `psid_trace` example use it.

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
8580 DC is the less certain of the two constants.

## Coverage sweep (2026-12-11)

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

## Demo-scene sweep (2026-12-12)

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

## 6581 tap gains, resonance, and the level test (2026-12-12)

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

## 6581 signal-dependent cutoff (2026-12-12)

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

## 6581 leak and cutoff table refitted with fc_mod (2026-12-12)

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

## 6581 volume DC follows the voice routing (2026-12-18)

Stick v3, `MODEL=6581`, 30 s, the 42 `ok` manifest rows (39 score).

Source: Beyond Castle Wolfenstein (Silas Warner, RSID), added to the manifest for this.
The file is speech as a one-bit stream: voice 1 is silent (test bit set, envelope at
zero) and the tune writes only its routing bit in `$17`, about 1,400 times a second of
speech. The model was silent on it.

Measured on the subsong-1 recordings, the step at each switch against the volume-on step
at the start of the same recording (each recording is normalized, so that step is the
only reference in it):

| Chip      | Switch step / volume-on step | Volume-on step               |
|-----------|------------------------------|------------------------------|
| MOS6581R3 | 0.29                         | a step, decays slowly        |
| MOS6581R4 | 0.23                         | a step, decays slowly        |
| CSG8580R5 | 0.21                         | a spike gone in about 1 ms   |

Caveats on the source:

- The recorded file (mirror release 049, 11,725 bytes) writes neither `$18` nor the
  cutoff. A later HVSC version of the same file (11,730 bytes) writes `$18 = $5F` first.
  So the volume and the filter mode on the recordings are whatever the capture rig left.
  INFERRED: volume 15 and no filter tap on.
- The model's waveform could not be correlated with the recordings sample for sample:
  a one-bit stream at this rate loses alignment over a fraction of a second. Only the
  step size was compared (model 0.31 of the volume-on step).
- On the 8580 the volume-on step is no reference, so nothing was fitted there.

Change (`VOICE_DC_SHARE_6581` in `chip.rs`, `Filter::clock_biased`): on the 6581 a
third of the volume DC belongs to each voice, and a voice routed to the filter takes its
share out of the direct path and into the filter's input, after the input distortion.
PROVISIONAL. 8580 renders are unchanged; 6581 renders with no voice ever routed are
bit-identical.

A first version that dropped the routed share instead of sending it through the filter
was rejected: Turbo Outrun and Savage play volume-register samples with all three voices
routed (low-pass and band-pass on), and went from 2.854 to 12.889 dB and 1.858 to
8.807 dB. With the share sent through the filter both are unchanged.

Before and after, the adopted version. Mean ratio over the 39 scored tunes: 0.9217 and
0.9217; mean distance 3.5039 and 3.5041 dB. Tunes that moved:

| Tune            | Distance before | After | Ratio before | After |
|-----------------|-----------------|-------|--------------|-------|
| Sanxion         | 3.028           | 3.021 | 0.795        | 0.793 |
| CiaTno          | 3.032           | 3.020 | 0.582        | 0.580 |
| RoboCop 3       | 3.743           | 3.767 | 0.968        | 0.974 |
| Green Beret     | 4.266           | 4.267 | 0.648        | 0.649 |
| Bionic Commando | 3.571           | 3.572 | 0.766        | 0.766 |
| Last Ninja 3    | 2.174           | 2.175 | 0.458        | 0.458 |
| To Be on Top    | 2.960           | 2.959 | 0.294        | 0.294 |
| Myth (PSID)     | 3.769           | 3.769 | 0.632        | 0.631 |

RoboCop 3 is the one tune that rises (low-pass and high-pass on, all three voices routed
for the whole tune). The harness cannot score Beyond Castle Wolfenstein itself: the
recording is under three seconds.

Same day, from the same file: the RSID host now starts at volume 15, as the PSID host
does (`PSID_DEFAULT_VOLUME`). The recorded file never writes `$18` and is audible on all
three recordings, so the rig leaves the volume on. The 11 scored RSID rows, with their
cached traces deleted first (the harness reuses a trace it finds): on the 6581 Myth
0.644 to 0.641, Great Giana Sisters 0.741 to 0.740, Mega Apocalypse 1.139 to 1.137,
Digi Demo 19 0.994 to 0.992, the other seven unchanged; on the 8580 Digi Freaks Digi
0.400 to 0.401, Digi Demo 19 0.897 to 0.899, the other nine unchanged.

Playback (`TuneStream`, so the site and `sidterm`) starts with the output coupling
already charged to that volume (`Sid::start_settled`), so the host's volume makes no
thump at the start. The harness path (`psid_trace`, `render_trace`) and `sid2wav` do
not: they still render the step at cycle 0.

Open: the 8580 share; what the high-pass and band-pass taps return of the share; a
second tune. HVSC has a candidate by the same author with the same writes, Castle
Wolfenstein (found by scanning all of HVSC for tunes whose writes are mostly `$17`;
three tunes by Andrew Rodger also matched the scan and were not looked at).

## RSID bus timed by the cycle (2026-12-19)

A player change, not a chip change: the RSID host now times every bus access to its
own cycle, keeps the NMI as an edge, and has the CIAs' time-of-day clock (see
[architecture-player.md](architecture-player.md)). Register writes of RSID tunes land a
few cycles later than before, by the position of the write in its instruction.

Scan of all 61,157 files of HVSC 85, 12 s each, before and after:

| Outcome                                        | Before | After |
|------------------------------------------------|--------|-------|
| Stopped with an error                          | 770    | 615   |
| of those, BASIC tunes (not supported)          | 589    | 589   |
| of those, code run from a CIA timer            | 154    | 0     |
| Played before, error or shorter after          |        | 0     |
| Stopped early before, play to the end after    |        | 29    |

Two tunes report an error that did not before (John Elways Quarterback, Serpent Demo);
both had already gone silent within 5 s and now say why.

Harness, stick v3, the 12 RSID rows of the manifest (10 with a usable recording), cached
traces deleted: the largest change in a ratio is 0.009 (Savage on the 6581, 0.629 to
0.620). One rose: Combat School on the 8580, 0.864 to 0.867. PSID traces are unchanged.

Left failing, 26 files: 12 PSID routines that never return, 11 that run an unstable
opcode (`$9B`, `$9C`, `$9E`, `$9F`), 2 that reach a halt opcode, 1 astray.

## The test bit and the envelope (2026-12-19)

The drain is removed from the chip as of this section. Rawsynth (THCM) plays samples through voice 3 by
pulsing the test bit for 19 cycles in every sample, about 7,800 times a second. With the
rule "the test bit drains the envelope to zero" the model renders it near silent; the
recordings are loud.

A trial envelope drained only once the test bit had been held for N cycles. Ratios, stick
v3, 30 s, for the 15 manifest tunes that hold the test bit at all (N = 1 is the model as
it stands, "off" never drains):

| Tune                | 8580 1 | 128    | 2048   | 10000  | off    | 6581 1 | 128    | 2048   | 10000  | off    |
|---------------------|--------|--------|--------|--------|--------|--------|--------|--------|--------|--------|
| Arkanoid            |  0.602 |  0.570 |  0.570 |  0.570 |  0.570 |  0.701 |  0.689 |  0.689 |  0.689 |  0.689 |
| Combat School       |  0.726 |  0.571 |  0.571 |  0.571 |  0.571 |  0.704 |  0.683 |  0.683 |  0.683 |  0.683 |
| Comic Bakery        |  2.448 |  0.923 |  0.923 |  0.923 |  0.923 |  2.360 |  1.049 |  1.049 |  1.049 |  1.049 |
| Dazzler             |  0.745 |  0.745 |  0.745 |  0.745 |  0.719 |  0.892 |  0.892 |  0.892 |  0.892 |  0.893 |
| Digi Demo 19        |  0.899 |  0.890 |  0.867 |  0.826 |  0.806 |  0.992 |  0.985 |  0.983 |  0.948 |  0.947 |
| Digi Freaks Digi    |  0.401 |  0.401 |  0.400 |  0.397 |  0.395 |  0.426 |  0.426 |  0.426 |  0.427 |  0.427 |
| Green Beret         |  0.330 |  0.330 |  0.321 |  0.321 |  0.321 |  0.649 |  0.648 |  0.646 |  0.646 |  0.646 |
| Katakis             |  0.487 |  0.487 |  0.479 |  0.438 |  0.428 |  0.527 |  0.527 |  0.517 |  0.473 |  0.473 |
| Parallax            |  1.621 |  1.349 |  1.349 |  1.349 |  1.349 |  1.768 |  1.580 |  1.580 |  1.580 |  1.580 |
| RoboCop 3           |  1.043 |  1.040 |  1.028 |  1.030 |  1.019 |  0.974 |  0.972 |  0.953 |  0.949 |  0.935 |
| To Be on Top        |  0.564 |  0.564 |  0.564 |  0.564 |  0.562 |  0.293 |  0.293 |  0.293 |  0.293 |  0.290 |
| Turbo Outrun        |  0.481 |  0.482 |  0.480 |  0.478 |  0.478 |  0.377 |  0.377 |  0.376 |  0.376 |  0.376 |
| Wizball             |  0.518 |  0.512 |  0.313 |  0.313 |  0.313 |  0.628 |  0.630 |  0.457 |  0.457 |  0.457 |
| Great Giana Sisters |  0.867 |  0.863 |  0.863 |  0.863 |  0.863 |  0.738 |  0.737 |  0.737 |  0.737 |  0.737 |
| Rawsynth            | 10.831 |  0.688 |  0.688 |  0.688 |  0.688 |  7.521 |  0.962 |  0.962 |  0.962 |  0.962 |

No drain is the best or equal column for every tune on both chips, within 0.001
(Dazzler and Digi Freaks Digi on the 6581 rise by that much). It includes RoboCop 3, the
tune whose recording the drain was fitted to on 2026-07-13, under stick v1 and an earlier
model. Comic Bakery and Parallax, both listed as undiagnosed, were mostly this.

How long the test bit is held, from the tunes' traces: sample and percussion players 4 to
518 cycles; hard restarts a frame or more (19,460 cycles and up). Nothing lies between.

RoboCop 3 looked at directly. Voice 1 sets test and gate for one frame, then pulse and
gate, 49 times in the first 30 s. The loudness of the mix around each of those, model
against recording, per-event correlation averaged: 8580 0.781 with the drain and 0.862
without; 6581 0.605 and 0.738. In the frame after the test frame (22 to 30 ms after the
write, 8580, fraction of each event's peak) the recording is at 0.41 to 0.44, the model
without the drain at 0.40 to 0.43, the model with it at 0.23 to 0.25. The late rise of
2026-07-13 is not in the recording. The silent noise burst was not tested: this stretch
has no noise frame in that voice.

`sid-instrument` reset its voices with the test bit and relied on the drain. Its reset
now calls `SidRunner::clear_envelopes` (see
[architecture-instrument.md](architecture-instrument.md)).

## PSID bank, raster high bit, SHA/SHX/SHY/TAS (2026-12-20)

A player change. Scan of all 61,157 files of HVSC 85, 12 s each, against the scan of
2026-12-19: 24 files that failed or were silent now play to the end, none got worse. Four
that played change by a few writes in 12 s (1st Decent Hardcore, BE, C64 World, Magic
Jam): they read `$D011`.

| Fix                                 | Files fixed                                                        |
|-------------------------------------|--------------------------------------------------------------------|
| `$01` for a PSID without play       | 8: Kaze's five, Lemon Remix II, Nice and Fill In, Revenge of the Mutant Camels |
| `$D011` bit 7 live, `$1B` at start  | 6: Soul Force, Briley Witch Chronicles, Sound Expander Intro, Steel Ranger, Metal Warrior Ultra, El Joe |
| SHA, SHX, SHY, TAS                  | 10: Korvsoppa, New Sound, Dream-visit, Remix No 1, four Eprom tunes, Viking Raid 2 part 3, HBFS (runs, still near silent) |

Still failing, BASIC aside: 10 with an error and 2 silent.

| File                              | Cause                                                                       |
|-----------------------------------|-----------------------------------------------------------------------------|
| Floppy Disk Construction Set      | play calls the KERNAL's keyboard scan (`JSR $FF9F`)                         |
| Blood'n Guts                      | the play address is an interrupt handler ending in RTI                     |
| Prob2 (Nebula)                    | the play address is a BRK inside init; the music runs from init's interrupt |
| Jump (Roger Svensson)             | play is the main loop, paced by a delay loop, returning at the song's end  |
| Elite Squad                       | loads at `$D4B0` and copies code out from under the I/O area (inferred)     |
| Eskimo Games                      | init jumps to `$A000`, where nothing was loaded: undiagnosed               |
| Serpent Demo                      | halt opcode after the stack pointer falls frame by frame: undiagnosed      |
| Synthmeld                         | halt opcode: undiagnosed                                                    |
| Monster Museum                    | halt opcode, bank register `$56`: undiagnosed                               |
| John Elways Quarterback           | runs into empty memory: undiagnosed                                         |
| MiniSEQ Loop Song, Demo Songs     | one write, then silent; a sequencer, possibly waiting for a key: undiagnosed |
 Serpent Demo
now runs past its TAS and stops at a JAM, its stack pointer falling frame by frame. HBFS
waits in a loop that compares two reads of CIA 1 timer A nine cycles apart and never
matches with the default latch: undiagnosed.

## Stream options and multi-SID playback (2026-12-21)

A player change; no chip parameter moved and no harness ratio is affected (the traces of
the manifest's tunes are single-chip and unchanged).

Speed (`TuneStream::set_speed`), per 128-sample block at 48 kHz in Node, budget 2.67 ms:

| Tune                          | 100 %   | 800 %   | Worst block at 800 % |
|-------------------------------|---------|---------|----------------------|
| Clean Room (PSID)             | 0.08 ms | 0.09 ms | 0.17 ms              |
| Platform Hopping (heavy RSID) | 0.14 ms | 0.43 ms | 0.83 ms              |

At 100 % the samples are bit-identical to a stream whose speed was never set.

Multi-SID: 364 files of HVSC 85 name a second chip in the header, 27 of them a third.
All 364 render 12 s through `sid2wav` with every chip, no error and none silent. Peak
before normalisation, summed at `chip_mix_gain`: median 1.00, 90th percentile 1.59,
highest 3.37 (Eviltwin). The first chip's stream is now that chip's alone: Honey Pie has
6,426 writes in 20 s where the folded stream had 10,696, Acid Storm 24,071 where it had
72,193. A two-chip file's worst block in Node: 1.4 ms.

Cost to single-chip tunes of the check in the PSID bus: Commando, 30 minutes of tune
through `psid_trace`, 512 to 518 ms before and 524 to 528 ms after (best three of eight).

Song export of the same 364 files, 60 s each (`export_song`), with every chip's notes
and one bank: no error. 17,816 instruments in all, 2,575 of them played on more than one
chip, in 233 of the files. Six files have notes on one chip only in that minute.

## The envelope in the replay check (2026-12-22)

Not a chip-model change and no harness ratio. `recon::compare` now counts the voice-frames
on which tune and replay have the same four envelope values, under the gate and in the
frames after it. Before, it compared no envelope register: with every patch's attack at
15, Clean Room's replay is 20 dB quieter and every other line of the report is the same
(`a_replay_with_another_envelope_is_told_apart`).

First run, `song_check`, 60 s, the first chip of each tune:

| Tunes                                                 | Under the gate                     | After the gate                     |
|-------------------------------------------------------|------------------------------------|------------------------------------|
| `clean_room.sid`                                      | 100.0 %                            | 100.0 %                            |
| `kite_circuit.sid`                                    | 90.9 %                             | 73.4 %                             |
| the ten fetched tunes of `tests/song_real.rs`         | 100 % for nine; Comic Bakery 85.8 % | 99.3 % or more for nine; Monty on the Run 57.5 % |
| 31 tunes for several chips (every twelfth of the 364) | 100 % for 24; lowest 45.1 % (Guilty Pleasures) | 100 % for 13; lowest 0.0 % (Super Mario Bros) |

What the misses are, where looked at:

- Kite Circuit: its drums get a new envelope four calls into the note (`$0896` where the
  patch has `$08F5`), 652 voice-frames in the minute. The tune writes the envelope under
  the gate, and a patch has one envelope.
- Comic Bakery: the envelope changes under a held gate (`$13DC` where the patch of the
  tied note has `$C9DC`).
- After the gate, not looked at tune by tune. Inferred: the next note's envelope written
  ahead of its gate, which the replay writes at the note-on.

So the envelope written under the gate is real in the repertoire and in one of the two
original tunes: the measurement the `envelope` `kind` of
[plan-sidpatch-v1.md](plan-sidpatch-v1.md) asked for, in a first form. Still to count:
how many notes, over a few hundred tunes.

## What a patch cannot hold: a survey (2026-12-22)

Step 2 of [plan-sidpatch-v1.md](plan-sidpatch-v1.md). Not a chip-model change and no
harness ratio. The `patch_survey` example on 406 tunes of HVSC 85 (every 150th file in
byte order, 408 picked, 2 with an error), the first 60 s of each: 269,937 notes and
9,061 instruments. Registers are read half a call after each call since the note's
gate. An instrument is judged when it has 5 notes that qualify; "most" is 80 %.

Cutoff, of instruments routed to the filter with a mode set (2,427 in 297 of the
tunes). By how many calls of the note are compared:

| The cutoff over the first calls of the instrument's notes               | 4 calls | 8 calls | 16 calls |
|--------------------------------------------------------------------------|---------|---------|----------|
| too few notes that long to say                                           | 384     | 655     | 1,026    |
| stays where it is on most notes                                          | 152     | 113     | 49       |
| one curve at the same values on most notes: it starts again with the note | 433     | 316     | 147      |
| one curve from wherever the cutoff was on most notes                     | 42      | 30      | 4        |
| moves, with no one curve                                                 | 309     | 206     | 94       |

- At 8 calls 316 of the 665 instruments that can be judged (48 %) have a cutoff curve
  that starts again with the note, in 147 of the 406 tunes. A patch holds one cutoff.
- 206 (31 %) move with no one curve: the song's movement, or one this survey does not
  see. They are in 94 tunes.
- Overcounted by instrument, not by tune: the filter is one for the chip, so a curve
  started by one voice's note is also seen by a note of another voice that starts with
  it.

Envelope written under the gate (notes of two calls or more whose gate is set):

- 3,186 of 250,135 notes (1.3 %), in 49 of the tunes; in 19 of them 5 % of the notes
  or more.
- 64 of 4,641 judged instruments (1.4 %) change it the same way on most of their notes,
  in 21 tunes; 36 more change it on a fifth of their notes or more with no one way.
- The first change comes at call 1 for 133 notes, call 2 for 542, calls 3 to 4 for
  1,313, calls 5 to 8 for 606, later for 592. 1,137 notes change it more than once.
- A tied note with an envelope of its own: 10 of 29,311 tied notes. Not a case.

Instruments that differ in their chord only (`Song::with_chords_as_notes`): 9,061
instruments become 8,673 (4.3 % fewer). 106 of the tunes lose at least one, 18 lose a
fifth or more.

Kite Circuit, three minutes, as a check against the outside review's own count: six
filtered instruments, five with one curve at 8 calls and one without. The same.

## PatchSynth on the rules of version 1 (2026-12-22)

`PatchSynth` now converts every patch to version 1 of the format when it is built
(`bank::Patch::from_version0`) and plays by the rules of "Playing a patch" in
`docs/sidpatch.md`: pitch from the cents above MIDI note 0 in integers
(`bank::register`), the gate as the steps have it, the filter moved by the note that
started last with a filter of its own, the pulse width written whatever the waveform.
Its controls (bend, pressure, pedal, ties, voice allocation) are as they were.

The replay check (`song_check`, 60 s, first chip) before and after, on the two original
tunes and six of the fetched ones (Arkanoid, Crazy Comets, Warhawk, Last Ninja 3,
Supremacy, Byterapers Introsound):

- Gate, waveform, ring and sync, envelope, filter routing and mode, pulse-width and
  cutoff error: the same figure on every tune.
- Pitch within 50 cents: the same share on every tune. Median error lower on four
  (Arkanoid 0.8 to 0.0 cents, Warhawk 0.4 to 0.3, Last Ninja 3 0.4 to 0.2, Supremacy 0.3
  to 0.2), unchanged on the others: a step is now the nearest register value, where it
  was the note's rounded register times a ratio with the fraction dropped.
- Sound: within 0.11 dB of before on every tune, in both directions (Clean Room 2.69 to
  2.66 dB, Kite Circuit 3.62 to 3.59, Arkanoid 3.52 to 3.63).

The plugin repository (`fd4c344`) compiles against it unchanged (`cargo check`, into a
scratch target directory).

## The envelope and the cutoff of an instrument, extracted (2026-12-22)

The extractor now reads, for every instrument, what its notes do alike under the gate
(`under_the_gate` in `extract.rs`, constants `CUTOFF_FRAMES` and `CUTOFF_NOTES`): the
envelope written again after the note-on, and the cutoff call by call from the note-on.
Where four notes in five agree they go into the instrument's version 1 program
(`Song::programs`) as an envelope table and a filter table, which the replay plays.
The patches of version 0 are as they were.

`song_check --plain` replays without them. With and without, 60 s, first chip:

| Tune           | Envelope, gated      | Cutoff error        | Sound               |
|----------------|----------------------|---------------------|---------------------|
| Clean Room     | 100.0 % both         | 4.7 % to 1.6 %      | 2.66 to 2.65 dB     |
| Kite Circuit   | 90.9 % to 100.0 %    | 9.4 % to 3.7 %      | 3.59 to 3.34 dB     |
| Arkanoid       | 100.0 % both         | 12.9 % to 1.5 %     | 3.63 to 3.27 dB     |
| Warhawk        | 77.3 % to 97.1 %     | unchanged           | 5.09 to 5.17 dB     |

Kite Circuit's envelope after the gate went from 73.4 % to 80.4 %.

On 85 tunes of HVSC (every 700th file from the 350th, the 85 of 87 that load):

- Envelope under the gate: higher on 6, lower on none (ChechnoBankh 33.3 % to 100 %,
  Church Bells 61.3 % to 99.8 %, Pinball Dreams Beatbox 90.8 % to 99.8 %).
- Cutoff error: lower on 42 of the 60 tunes that use the filter, higher on 1 (Verdict
  Intro 2, 16.6 % to 20.2 %, not looked into). Mean over the 60: 14.2 % to 11.5 %.
  Largest: Gold 25.9 % to 2.9 %, Junglerock 17.4 % to 0.3 %, Best of 1993 12.0 % to 0.1 %.
- Sound: lower by more than 0.05 dB on 18, higher on 1 (Believe.sid 4.02 to 4.1 dB); mean change -0.20 dB.
- Gate, waveform and pitch: the same figure on every tune.

Not done: a cutoff that moves with the song and not the note still plays as one value
(the survey's 31 % of judged filtered instruments).

### Vibrato in register units

`in_register_units` in `extract.rs` (constants `VIBRATO_CENTS`, `VIBRATO_UNITS`) writes a
pitch table as offsets in register units where an instrument's notes, over half an
octave or more, all move by the same register values. On the same 85 tunes: 52 of
2,249 instruments in 26 tunes. The replay check does not show a gain: pitch within 50
cents moved on 3 of the 26 (Chicago Song 99.9 % to 100 %, Curvy Introtune 99.9 % to
100 %, Metabolic Moog 78.1 % to 77.9 %), sound by 0.03 dB at most either way. That is
expected of this check, which replays each note at the pitch the table was read from;
the difference is at pitches the tune did not play. It is unmeasured there.

## The song's filter, routed-only instruments and the modulator (2026-12-22)

Three additions to the extractor, all in `under_the_gate` and its helpers in `extract.rs`:

- `Song::filter`: every change of a chip's cutoff, resonance and modes, call by call.
- An instrument that is routed through the filter, has no curve of its own and does
  not stay on one cutoff in four calls of five is `Filter::Routed` in its program. While
  the note last started with a filter is of such an instrument, `recon::replay` plays
  the filter from `Song::filter` (`PatchSynth::set_filter`).
- `modulator`: the pitch of the voice an instrument takes ring modulation or sync from,
  where that voice has no gate and no waveform in four notes of five
  (`MODULATOR_CENTS`).

Same 85 HVSC tunes, 60 s, against the figures of the section before (with the envelope
and cutoff tables and the register-unit vibrato):

| What                                   | Before          | After           |
|----------------------------------------|-----------------|-----------------|
| Mean cutoff error, 57 tunes with a filter | 12.0 %          | 6.9 %           |
| Cutoff error lower / higher            |                 | 42 / 0          |
| Sound lower / higher by 0.05 dB or more |                | 32 / 2          |
| Mean change of sound                   |                 | -0.31 dB        |

Largest in sound: Chromosphere 12.53 to 7.24 dB, Zevraj Dobra 7.84 to 4.18, Cold 5.40 to
2.71, Delicious tune 3 6.32 to 4.13. Higher: Pinball Dreams Beatbox 7.85 to 8.37 (not
looked into), Here She Come 12.32 to 12.40. Routed-only: 276 of 620 filtered
instruments, in 44 tunes. Clean Room, Kite Circuit and Arkanoid: cutoff error 1.6 %, 3.3 %
and 0.8 % (were 1.6 %, 3.7 %, 1.5 %).

The modulator: 1 of 172 instruments with ring modulation or sync (Ode to Xayne). A
first rule that took any voice with its gate clear found 9 and was dropped: in Poland Is
a Ukraine the voice was a note still in its release, and the patch's write of 0 to its
control register cut it (sound 3.71 to 6.18 dB). With the rule as it is that tune is at
3.71 dB. Most ring and sync sources in these tunes are voices playing notes of their
own, which is the song's and not a patch's.

A routed-only instrument has no cutoff, resonance or modes of its own in a version 1
bank. A player without the song's filter (`Song::filter` is not in the MIDI file yet)
plays it through whatever the filter was left at. `Song::patches` still has the one
value version 0 held.

## The chord kept on the note (2026-12-22)

`Song::with_chords_on_notes` joins the instruments that differ only in the chord they
arpeggiate (what `chord` in `song.rs` takes for one, and a program equal in everything
but its pitch table). The instrument holds each chord as a table (pitch kind `chords`
in version 1), `SongNote::chord` says which a note plays, and a MIDI file said it by
the velocity (withdrawn 2026-12-23, see "The chord limits, and velocity withdrawn"). `song_check --chords-on-notes`, 60 s, on 93 tunes (the 85 of the sections
above, the two demo tunes and the six fetched ones):

| Measure                              | Default | Chords on notes |
|--------------------------------------|---------|-----------------|
| instruments, all tunes               | 2458    | 2356            |
| tunes with fewer instruments         |         | 29              |
| tunes with more than 16 instruments  | 56      | 55              |
| tunes with any replay figure changed |         | 0               |

Every line of the report (gate, waveform, envelope, pitch, pulse, filter, sound) is
the same with and without, on all 93. Most saved: Kite Circuit 59 to 41, Bryllyant 42
to 31, Stayin Alive 82 to 73, Dreamland 23 to 15, Junglerock 32 to 26.

## A review of the version 1 work: the filter of a tied note (2026-12-23)

Found by reading the code, fixed, and measured with `song_check`, 60 s, on the same 93
tunes, before and after.

- `recon::replay` decided whose the filter is from every note-on in the song, also a
  note tied on under a held one. `PatchSynth` starts nothing for such a note
  (`retune_voice`, `tie_voice`), so the two disagreed: a tie with a filter of its own
  over a routed-only note stopped the song's filter and nothing moved the cutoff after
  it. Now only a note that starts counts.

| Tune                         | Cutoff error before | after | Sound before | after   |
|------------------------------|---------------------|-------|--------------|---------|
| Chromosphere                 | 0.2 %               | 0.0 % | 7.24 dB      | 6.87 dB |
| Broken Circuits Part 1 short | 2.5 %               | 2.3 % | 9.89 dB      | 9.81 dB |
| Rowman                       | 3.7 %               | 2.9 % | 6.46 dB      | 6.49 dB |

  The other 90 reports are the same to the character.
- `Song::with_chords_as_notes` rebuilt each program from its version 0 patch and so
  dropped the modulator and a pitch table in register units. It keeps the program now,
  without the pitch where the chord is written as notes.
- `export_song --v1`: a call every fewer cycles than the format's least rate of 1000
  (the hosts allow down to `MIN_FRAME_CYCLES`) is not written, the default is; a tune with no instruments gets no bank, not an error; an envelope write
  later than call 65535 of a note is left out of the table.

Checked again after the fixes: `with_chords_on_notes` leaves every line of the report
the same on all 93 tunes (2458 to 2356 instruments, as before). The workspace tests
pass in release and, for `sid-player` and `sid-instrument`, in a debug build, which
checks integer overflow (the release run does not).

## A tune that is not notes: GubbLIITCH (2026-12-23)

`MUSICIANS/J/Jammer/GubbLIITCH.sid` (RSID) writes all 32 SID registers in a loop about
1,400 times a second (45,000 writes a second, every register at the same rate), with
counters and bit patterns for values: the control register steps through 00, 01, 02.
The extractor takes each time bit 0 goes high for a note-on. `song_check`, 180 s:

| Measure                               | GubbLIITCH       | Highest of the 93 tunes        |
|---------------------------------------|------------------|--------------------------------|
| notes a second                        | 357              | 33.5 (Jazzy Thing v2)          |
| instruments                           | 4265             | 102 (Leccy Test)               |
| of them for one or two notes          | 2429             |                                |
| notes replayed                        | 27003 of 64289   |                                |
| gate agreement                        | 62.9 %           | 99.7 % or more on 92 of the 93 |
| sound, the replay against the tune    | 8.98 dB          |                                |
| sound, the tune on the other chip     | 6.18 dB          |                                |

The replay is further from the tune than the tune on the wrong chip model is. No patch
shape holds this, and the format is not changed for it: as with volume-register
samples, the register stream is the only faithful form.

Built: `Song::too_many_notes` gives the notes a second for each chip where they pass
`NOTES_A_SECOND_MAX` in `song.rs`, and `export_song` and `song_check` then print a
warning. PROVISIONAL: the threshold is a choice between two measurements, from one
tune of this kind. Open: Rave Mix has a gate agreement of 0 % among the 93 and has not
been looked at.

## The chord limits, and velocity withdrawn (2026-12-23)

The instrument's program holds the chords now (`Program::chords` in `sid-instrument`,
13 beside the pitch table, 24 steps each), so `Song::with_chords_on_notes` joins at
most 14 chords a sound (`CHORDS_MAX`, 28 before) and only chords of 24 steps or fewer
(`CHORD_STEPS_MAX`). `song_check --chords-on-notes`, 60 s, the same 93 tunes:

| Measure                              | 28 chords, any length | 14 chords of 24 steps |
|--------------------------------------|-----------------------|-----------------------|
| instruments, all tunes (2458 before) | 2356                  | 2357                  |
| tunes with any replay figure changed | 0                     | 0                     |

The one instrument more is in Gold (10 to 11).

The plugin's own replay of an export (one instance a track, mixed; Kite Circuit, 60 s),
with an instrument for each chord and with the chords on the notes, compared by a mean
band difference (24 log-spaced bands, 2048-sample frames, levels matched, bands under
30 dB left out; not the harness metric, so not comparable with its numbers):

| Compared                                     | Mean band difference |
|----------------------------------------------|----------------------|
| the two replays                              | 0.38 dB              |
| the tune, the replay with 59 instruments     | 2.68 dB              |
| the tune, the replay with 41 instruments     | 2.68 dB              |

Sample by sample the two replays differ (the oscillators of one instance are not where
those of several were), which is why bands are compared.

The replay above read a note's chord from its velocity. The user withdrew that the
same day ([design-arpeggio-chords.md](design-arpeggio-chords.md)): no export joins the
chords, `to_midi` writes one velocity, and the figures here are a record of what
joining costs in sound (nothing measured) and saves in tracks. `export_song` writes
version 1 from this date; `--v0` gives the old form.

## Sidplayer music as a tune (2026-12-23)

`.MUS` files of COMPUTE!'s Enhanced Sidplayer play through `mus_host::MusHost`, by the
rules measured in `undead-sid-mus` (its figures for how well the rules match the
player are its own). Checked here, on the Compute's Gazette SID Collection v149 as the
user has it; none of it is in this repository.

`host_sweep 600` over every `.MUS` and `.STR` file, each as a tune of its own, 600 s:

| Outcome                                   | Files |
|-------------------------------------------|-------|
| plays                                     | 21764 |
| stops on a command with no rule           | 220   |
| fewer than 30 writes                      | 5     |
| not taken for a `.MUS` file by its layout | 1     |
| a panic                                   | 0     |

The largest group of the 220 is one command byte pair (123 files). 3000 files of
random bytes with the layout, 400 calls each, in a debug build: no panic (a test,
fixed seed).

`song_check`, 60 s, the first chip model:

| File                                      | Notes replayed | Instruments | Pitch within 50 cents | Sound from the tune |
|-------------------------------------------|----------------|-------------|-----------------------|---------------------|
| a piece of the collection (three voices)  | 447 of 447     | 5           | 99.1 %                | 3.65 dB             |
| `undead-sid-mus`'s `explore-vib-c4.mus`   | 10 of 10       | 7           | 85.9 %                | 11.90 dB            |

The second is a vibrato test: Sidplayer's vibrato keeps its phase across notes and a
patch starts it again at each, which is the loss the figure shows (inferred from the
rule, not separated out by a measurement). One piece is not the collection: no figure
here says how tunes of it replay in general.

Speed: `psid_trace` of the piece for 3600 s of music, 216000 calls, in 0.15 s.

The site's wasm (build `20261223e`) renders both demo tunes and both files above
without a non-finite sample, headless from Node.

## Six voices and song lengths of Sidplayer music (2026-12-24)

On the Compute's Gazette SID Collection v149 as the user has it. Nothing here was
measured on a player: the stereo players were never run, and playing a `.STR` file
as a second song on a second chip stays an assumption.

Pairs, counted from the files: of 4507 `.STR` files, 4505 have a `.MUS` file of the
same name in their directory.

Each file of a pair played alone for 1800 s (`psid_trace`), and the cycle of its last
register write compared with the other's. 4444 pairs ran on both sides:

| The last writes differ by       | Pairs | Share |
|---------------------------------|-------|-------|
| less than one call              | 3148  | 71 %  |
| one call to 1 s                 | 1029  | 23 %  |
| 1 s to 5 s                      | 140   | 3 %   |
| more                            | 127   | 3 %   |

A last write is not the song's end (a voice's last release differs), so the second
row is mostly agreement too. Inferred: the two files are written to run side by side
from one start, each with its own tempo. It does not show that the player shares
nothing: files that set the same tempo twice would look the same if tempo were
shared. The 127 are not examined; they are where a shared rule would show, or pieces
whose one file simply ends early.

No single file is taken for a pair: of 21989 files with the layout, 3 have bytes
after their text, and none of those tails has the layout of a file.

Lengths (`mus_host::length_cycles`, through `sid2wav`), all 17483 `.MUS` files, a
pair as one song:

| Outcome                                  | Files |
|------------------------------------------|-------|
| an end                                   | 17287 |
| a command with no rule before the end    | 160   |
| no end within four hours                 | 35    |
| not taken for a `.MUS` file              | 1     |

Of those with an end: a tenth are under 59 s, the median is 150 s, a tenth are over
272 s, 5 are over 30 minutes and the longest is 13656 s. The 35 without an end are
not examined (inferred: a phrase repeated without end or a very slow tempo).

`host_sweep 600` over the 4505 pairs, each as one song: 76 stop on a command with no
rule, 5 of them in the `.STR` file first; no panic. 3000 files of random bytes, a
third of them joined pairs, 400 calls each in a debug build: no panic, and every
write of the second chip inside its frame (a test, fixed seed).

`song_check`, 60 s, one pair of the collection: 240 of 240 notes on the first chip,
234 of 234 on the second, 99.1 % of pitched frames within 50 cents on each, 5
instruments, 5.20 dB from the tune.

The site's wasm (build `20261224b`) renders that pair's files alone and joined, and
both demo tunes, without a non-finite sample, headless from Node.

## What chips running at once cost (2026-12-26)

For [plan-granular-sid.md](plan-granular-sid.md), where each grain is a whole chip.
These figures are from before the pass of the same day; the next section has them
after it.
`crates/sid-core/examples/runner_cost.rs` on `fixtures/filter.regstream` (the filter
in use), repeated to 20 s: N `SidRunner`s of the PAL clock side by side on one thread,
blocks of 128 samples. Wall-clock time as a share of real time; the figures belong
to the machines named.

Time for each chip, % of real time on one core (the spread over 1 to 32 chips):

| Where                                          | 6581, 44.1 kHz | 6581, 48 kHz | 8580, 44.1 kHz | 8580, 48 kHz |
|------------------------------------------------|----------------|--------------|----------------|--------------|
| native, Intel Core Ultra X7 358H (Linux)       | 2.16 to 2.34   | 2.15 to 2.16 | 2.00 to 2.01   | 1.98 to 1.99 |
| native, Apple M3 (macOS)                       | 2.09 to 2.29   | 2.13 to 2.21 | 2.11 to 2.17   | 2.14 to 2.20 |
| wasm (`sid_core.wasm`) in Node 26, the Intel one | 2.90 to 2.97   | 2.81 to 2.90 | 2.73 to 2.87   | 2.63 to 2.74 |

All chips together, 48 kHz, 6581:

| Chips | native Intel | native M3 | wasm in Node |
|-------|--------------|-----------|--------------|
| 1     | 2.15 %       | 2.13 %    | 2.82 %       |
| 4     | 8.62 %       | 8.53 %    | 11.23 %      |
| 8     | 17.24 %      | 17.40 %   | 23.21 %      |
| 16    | 34.44 %      | 35.35 %   | 46.33 %      |
| 32    | 69.08 %      | 70.14 %   | 92.10 %      |

- The cost is the same for each chip whatever their number: no loss to the cache up
  to 32.
- The wasm build takes about 1.3 times the native time.
- A snapshot is 133 bytes; taking one is 42 ns and restoring 75 ns on the Intel
  machine (67 and 65 on the M3). `resync_settle_samples` is 31 samples at 48 kHz
  (0.65 ms) and 52 at 44.1 kHz (1.18 ms).
- So a grain's start costs next to nothing beside its length: the settle, and up to
  one checkpoint spacing of samples run and thrown away.
- Not measured: the wasm build in a browser's audio thread, more than one thread, an
  NTSC clock, a trace with more writes (this one has 109 in 2 s; a tune has
  thousands).

## The core's cost for each cycle (2026-12-26)

A pass over `Sid::clock` and `SidRunner::process` for speed, with the output held
bit for bit. What it does and the rules it leaves behind are in "The cycle's cost" in
[architecture-chip.md](architecture-chip.md). No chip parameter changed, so no harness
ratio moved: every sample is the same.

Nanoseconds for each chip cycle (`core_probe bench`, 8 million cycles a cell, Intel
Core Ultra X7 358H, before to after):

| What the chip is doing (8580)       | chip alone   | runner, 48 kHz |
|-------------------------------------|--------------|----------------|
| silent, volume 0                    | 12.4 to 6.3  | 14.6 to 7.7    |
| three saws, no filter               | 14.5 to 5.6  | 18.5 to 7.3    |
| three pulses, no filter             | 15.1 to 6.1  | 18.5 to 7.8    |
| three triangles, no filter          | 15.7 to 6.9  | 18.8 to 8.6    |
| three noises, no filter             | 17.1 to 5.5  | 20.0 to 7.1    |
| saw, pulse, triangle, all filtered  | 20.1 to 10.0 | 22.8 to 11.3   |
| sync and ring modulation            | 14.9 to 6.6  | 19.5 to 8.3    |
| notes in their release              | 15.7 to 6.1  | 19.1 to 7.8    |
| the same filtered three on the 6581 | 21.2 to 12.6 | 24.5 to 13.5   |

Unfiltered, the 6581 reads as the 8580 does. 44.1 kHz reads as 48 kHz does. Over all
rows the time is 0.44 to 0.45 of what it was.

What each step gave (time after it over time before it, all rows, runner at 48 kHz):

| Step                                                                                                                                         | Time |
|----------------------------------------------------------------------------------------------------------------------------------------------|------|
| the per-cycle functions inlined (there were 7 to 8 calls in a cycle)                                                                         | 0.92 |
| envelopes clocked when due, the mix's terms at the write, one waveform read straight off, the noise output kept, the next write's cycle kept | 0.55 |
| `Sid::clock` itself forced inline into its callers                                                                                           | 0.92 |
| one test for the test bit and sync of the three voices, one for the three noise clocks                                                       | 0.95 |
| the triangle in fewer steps (its own row: 0.95)                                                                                              | 1.00 |

Held bit for bit, each against the build before the pass:

- `core_probe golden`: 72 lines of hashes (the bare chip in every cycle under seeded
  random writes, the runner at three rates and both clocks with snapshots and a
  restore, the six fixtures), the same text after every step.
- `sid2wav --secs 25` on 17 files, both chip models: the 34 WAV files hash the same.
  Two of them are for two chips and one is Sidplayer music.
- `sid_core.wasm` in Node: the samples of the filter fixture hash the same at both
  rates on both models. `docs/sid_web.wasm` against the committed one: a minute each
  of six files hashes the same.
- Seven new tests hold the rules; nine faults planted one at a time (an envelope a
  cycle late, no catching up before a write or in a snapshot, a stale noise output,
  the wrong bit in the joint test, a muted voice not derived, and so on) each fail
  at least one of them.

What a whole render takes (`sid2wav --secs 180`, the best of three, milliseconds):

| File                             | Before | After | Times faster |
|----------------------------------|--------|-------|--------------|
| Commando                         | 3478   | 1497  | 2.3          |
| Wizball                          | 4133   | 2581  | 1.6          |
| Cybernoid II                     | 4334   | 2129  | 2.0          |
| Last Ninja                       | 3352   | 1841  | 1.8          |
| Aliens (two chips)               | 8198   | 4786  | 1.7          |
| a Sidplayer song with its `.STR` | 6594   | 2978  | 2.2          |

The site's wasm in Node, a minute of sound: 1.9 s to 0.9 s for each of the two demo
tunes, 1.5 s to 0.7 s for Commando, 4.0 s to 2.3 s for the two-chip tune.

The figures of "What chips running at once cost" above, taken again
(`runner_cost`, the filter fixture, % of real time for each chip):

| Where                                            | 6581, 44.1 kHz | 6581, 48 kHz | 8580, 44.1 kHz | 8580, 48 kHz |
|--------------------------------------------------|----------------|--------------|----------------|--------------|
| native, Intel Core Ultra X7 358H (Linux)         | 1.38 to 1.49   | 1.34 to 1.35 | 1.12 to 1.13   | 1.09 to 1.10 |
| native, Apple M3 (macOS)                         | 1.25 to 1.49   | 1.26 to 1.31 | 1.13 to 1.14   | 1.10 to 1.11 |
| wasm (`sid_core.wasm`) in Node 26, the Intel one | 1.75 to 1.82   | 1.64 to 1.66 | 1.55 to 1.56   | 1.45 to 1.47 |

All chips together, 48 kHz, 6581:

| Chips | native Intel | native M3 | wasm in Node |
|-------|--------------|-----------|--------------|
| 1     | 1.35 %       | 1.31 %    | 1.66 %       |
| 8     | 10.81 %      | 10.10 %   | 13.15 %      |
| 16    | 21.62 %      | 20.28 %   | not taken    |
| 32    | 42.91 %      | 40.76 %   | 52.50 %      |

- That fixture has the filter in use throughout, where the gain is smallest.
- The wasm figures come from a harness written again for this round (one module
  instance for each chip); it reads the build before the pass at 2.76 to 2.78 % for a
  6581 at 48 kHz and 2.59 to 2.61 % for an 8580, close to the round above.
- A snapshot costs more: 118 ns to take and 98 ns to restore on the Intel machine
  (42 and 68 before), 145 and 84 on the M3. Taking one clocks a copy of each
  envelope through the cycles it is owed, and a restore works out the derived terms.

Tried and not kept, each bit-exact:

| Change                                                                      | Result                                                       |
|-----------------------------------------------------------------------------|--------------------------------------------------------------|
| the stage-1 decimator's coefficients hidden from constant folding, for SIMD | 2 % slower                                                   |
| the 6581 cutoff table's index through `i32`                                 | filtered 6581 rows 4 % slower                                |
| the pulse without a branch                                                  | pulse rows 12 % slower                                       |
| the filter's idle test on the bits of its two states                        | 1 % slower                                                   |
| a chain of compares in place of the waveform's jump table                   | no change (the compiler builds the table again)              |
| link-time optimization with one codegen unit                                | 3 % faster on the runner; not taken, the build profile stays |
| `target-cpu=native`                                                         | no change                                                    |

Not bit-exact, so not tried for keeping: a multiplication in place of the mix's
division by `FULL_SCALE`. As a timing experiment it gave 0.3 to 0.7 ns of 14.

Where the time is now, by the same bench: the three oscillators, the mix and the
output stage are about 5.5 ns; the filter adds 4 ns on the 8580 and 7 ns on the
6581, whose cutoff follows the signal through a table read inside the loop; the
resampler adds 1.7 ns.

## The chip clocked in stretches: tried, not kept (2026-12-28)

A copy of this chip for an ESP32-P4 board gained from clocking it in stretches
([research-embedded-port.md](research-embedded-port.md)). The same was tried here and
taken out again: on these machines it does not pay.

What was tried: `Sid::run(n, f)`, which takes `n` cycles in stretches that hold no
envelope step, when every voice has one waveform (or none, its output at zero) and no
test or sync bit. Inside a stretch the waveform choice, the envelope levels and the
routing are read once, the accumulators and the output coupling are held in locals and
the mix is summed in 32 bits. `SidRunner::process` clocked up to 32 cycles into a
buffer and then fed the buffer to the resampler's first stages. `core_probe golden`
gave the same 72 lines in every arrangement, so it was exact.

Nanoseconds for each chip cycle, 6581, runner at 48 kHz (Intel Core Ultra X7 358H;
native from `core_probe bench`, wasm from `sid_core.wasm` in Node, 24 s of sound, the
best of five). The wasm "before" is the same build with the stretches switched off,
so it has the buffer too:

| What the chip is doing        | native before | native, stretches | wasm before | wasm, stretches |
|-------------------------------|---------------|-------------------|-------------|-----------------|
| silent                        | 8.43          | 5.99              | 11.68       | 9.66            |
| three saws, no filter         | 8.06          | 8.23              | 11.32       | 10.99           |
| three triangles, no filter    | 9.40          | 9.56              | 12.72       | 11.74           |
| saw, pulse, triangle filtered | 14.86         | 15.62             | 18.88       | 19.08           |
| sync and ring (cycle by cycle)| 9.10          | 9.65              | not taken   | not taken       |

That table is the arrangement that was best on the whole: the filter's cycle left in the
stretch's loop, and a chip with the filter in use sent cycle by cycle.

- Native, a sounding chip is 2 to 6 % slower. Only a silent chip gains (29 %), and an
  idle instrument now stops its chip, and the grain engine keeps grains out of silence.
- In wasm an unfiltered chip gains 3 to 8 %, a silent one 17 %.
- The native code is fragile to the arrangement. With the filter's call taken out of
  the stretch's loop, wasm was at its best (9.6 for the saws, 8.1 silent) and native at
  its worst: 11.75 for every unfiltered row, 45 % slower than before. The cause was
  not looked for. With the filter clocked inside a stretch, the filtered 6581 in wasm
  went from 18.9 to 23.9.
- Why it pays on the P4 and not here (inferred): there each load, store and branch of
  the cycle costs its CPU cycles one after another, and here they overlap. It agrees
  with "the cycle is bound by the number of instructions in it" only weakly: the
  stretch has fewer, and is not faster.

Not tried: the stretch's loop written for wasm alone; stretches for sync, the test bit
and combined waveforms.

## Pulse + triangle fitted to a recording (2026-12-28)

The combined waveforms had been checked on one tune only: no tune of the manifest held
one but `$51`, and Kentilla holds it at pulse width 0. A scan of part of
HVSC 85 (first subsong, first 90 s, time with the gate on under each waveform) gave ten
more, two for each of `$31`, `$51`, `$61`, `$71` and `$C1`: the rows added to
`scripts/soasc-manifest.tsv` that day. Scored once before any change (8580 model, 30 s,
stick v3):

| Waveform | Tune              | ratio | distance (dB) |
|----------|-------------------|-------|---------------|
| `$31`    | Real_Cosmic       | 0.593 | 3.843         |
| `$31`    | Fools_Gold_3      | 0.660 | 4.324         |
| `$51`    | Antics (GAMES)    | 1.307 | 5.362         |
| `$51`    | My_Lovely_Tune    | 1.233 | 3.882         |
| `$61`    | Fancullo          | 0.339 | 3.087         |
| `$61`    | Cristen           | 0.508 | 3.827         |
| `$71`    | Dumi              | 1.225 | 6.612         |
| `$71`    | Tomorrow          | 0.632 | 4.001         |
| `$C1`    | Little_Lame_Intro | 0.224 | 2.525         |
| `$C1`    | Ben               | 1.933 | 14.761        |

My_Lovely_Tune does not gate `$51` in its first 30 s in release 049's file, so it says
nothing of it. Dumi aligned 13 s off: that pairing is in doubt. Little_Lame_Intro's
cross-revision pair did not align (r 0.291), so its ratio means little.

**The waveform read off a recording.** `GAMES/A-F/Antics.sid` is one voice holding `$51`
at pulse width `$800`, sustain 15, no filter. A held note of a recording folded on its
period (the lowest note, 141.4 Hz, 192 bins a period, two occurrences averaged) gives one
cycle of what the chip put out, through the capture chain. The same fold of the model's
own render gives back the model's rule to 1.7 % RMS, with a blur of 0.06 of a bin to each
side: the method resolves about 43 steps of the 12-bit triangle. On both chips the real
waveform is not the AND with a pull-down from the more significant bits:

- The top bit does not survive alone. At triangle `$900` the output is at rest, though
  bit 11 is set.
- Just under each power of two (`$BFF`, `$9FF`, `$7FF`), where a run of lower bits is
  set, the output jumps up, and it falls again as those bits clear.
- The 8580 keeps far more of the wave than the 6581.

**The rule fitted.** Each bit line's level is the sum of the triangle's bits weighted by
distance (a ratio for each step up, another for each step down), and the line is high
past a threshold: `pulse_tri_table` in `oscillator.rs`, which holds the numbers. The
8580's edge is soft (a line reads partly high) and a low bit can be raised; the 6581's
is hard and a low bit stays low. RMS error of the fold against the recording, as a share
of the peak:

| Chip | AND + two passes (before) | fitted table, rendered by the chip |
|------|---------------------------|------------------------------------|
| 8580 | 0.188                     | 0.048                              |
| 6581 | 0.175                     | 0.014                              |

**The harness, before and after** (30 s, stick v3; Ghouls is `SUBSONG=1`):

| Tune         | 8580 ratio     | 8580 distance (dB) | 6581 ratio     | 6581 distance (dB) |
|--------------|----------------|--------------------|----------------|--------------------|
| Kentilla     | 1.005 -> 0.440 | 3.028 -> 1.325     | 1.284 -> 0.660 | 3.866 -> 1.987     |
| Antics       | 1.307 -> 1.211 | 5.362 -> 4.967     | 1.388 -> 1.179 | 5.695 -> 4.836     |
| Cybernoid_II | 0.835 -> 0.826 | 2.318 -> 2.293     | 0.933 -> 0.918 | 2.589 -> 2.549     |
| Ghouls       | 0.718 -> 0.718 | 6.594 -> 6.594     | 0.581 -> 0.581 | 5.334 -> 5.334     |

Kentilla was not fitted to and gains most: its `$51` at pulse width 0 passes both halves
of the triangle through the same table. Antics, the tune fitted to, moves little in the
metric though its waveform now fits: what else its distance holds was not looked for
(open). No other tune of the probe set gates `$51`.

Limits:
- One tune, one recording of each chip, one pulse width. The table is a function of the
  triangle's value alone while the pulse is high, and all-low while it is low (inferred:
  the recording is at rest there).
- The fold resolves the top five or six bits. What the bottom bits do is the rule's
  guess.
- `$31`, `$61`, `$71` and noise with anything keep the AND with two passes, PROVISIONAL.
  The same fold needs a tune that holds one alone; Exon_Runner (`$31`) and Diskman
  (`$61`) do in HVSC 85 and have no recording in release 049.
- `Readback` (a tune reading `$D41B`) has its own oscillators and always uses the 8580
  table. (Later the same day: it is made as the chip the tune's header names,
  `Readback::with_model`. It had also emptied the noise register of a 6581 tune under
  noise with pulse. No tune's trace was compared before and after.)
- `core_probe golden` changed on every chip and runner line, as it must: its random
  registers select `$5x`.

## Noise + pulse: silent on the 8580 (2026-12-28)

The model played noise + pulse (`$C1`) as the noise ANDed with the pulse. Of the two tunes
first added for it,
Little_Lame_Intro sets the test bit before each 20 ms burst and sends the voice into a
resonant low-pass, which rings at the model's level whatever the voice puts out: it
shows nothing. Ben has no noise + pulse in its first 48 s, so its 1.933 is another fault
(open). Two more were added to the manifest:

- **`MUSICIANS/K/Klaewer_Oliver/Great_Compactor_Sampler.sid`** (release 055): from 31.9 s
  voice 2 alternates `$C1` and `$41` every frame, sustain 15, no filter, the test bit set
  once at the tune's start and noise never selected before. The recording runs at
  another pace than our render (its first section is about 5.4 s shorter; cause not
  looked for), so it was aligned section by section. The voice's fundamental, read in
  each frame: the 8580 recording has the `$C1` frames 24 to 30 dB under the `$41` frames
  from the first one on; the model had them 9 dB under. On the 6581 recording the last
  three of six stretches aligned and gave 22 to 27 dB; the first three did not align.
- **`MUSICIANS/D/de_Hoog_Elton/Verdict_Intro.sid`** (release 053): `$C1` each few frames
  on two voices, one of them in a cycle `$A1`, `$C1`, `$41`, `$40`.

**The rule built** (`Oscillator::pulse_empties_noise`, 8580 only): with noise and pulse
selected, each clock of the noise register under a low pulse clears the register's eight
output bits first. A few clocks empty it; it stays empty, for noise alone too, until the
test bit fills it. In the model the Compactor's `$C1` frames are now about 20 dB under.

**The harness, before and after** (30 s, stick v3, on top of the pulse + triangle table):

| Tune              | 8580 ratio     | 8580 distance (dB) | 6581 with the rule (not kept) |
|-------------------|----------------|--------------------|-------------------------------|
| Verdict_Intro     | 1.225 -> 0.324 | 2.289 -> 0.606     | 1.310 -> 2.128                |
| Little_Lame_Intro | 0.224 -> 0.205 | 2.525 -> 2.316     | 0.219 -> 0.213                |

The seven tunes of the probe set did not move on either chip: none selects noise with
pulse.

- Verdict_Intro was not fitted to. On the 8580 its distance fell to a quarter.
- On the 6581 the same rule made it worse, so the 6581 keeps the AND. That stands
  against the Compactor's 6581 stretches (open): the 6581 may empty slower, or the
  `$A1` frames that follow may behave differently there.
- PROVISIONAL: that the register is what empties. The recordings show the silence
  during noise + pulse; none here plays noise alone afterwards without a test bit. The
  mechanism is the published accounts'. Clearing the bits on the register's clock, not on
  every cycle of a low pulse, is a choice: a pulse width under `$080` never meets a clock
  while low.
- Noise with triangle or sawtooth (`$91`, `$A1`) is as before on both chips.
- No change to the snapshot format: the register was in it already.

## Triangle + sawtooth, pulse + sawtooth and all three (2026-12-28)

The rest: `$31`, `$61` and `$71`. No recording here holds one of them the way Antics holds
`$51`:

- `$31`: Fools_Gold_3 has 64 notes of it at a steady pitch with the other voices silent,
  0.13 s each. Folded as before, the 8580's is a noisy hump about 8 dB under the model's
  box (inferred from the fit's gain), and nearer the plain AND (0.131 of the peak) than
  the two passes (0.204); the best of the weighted family reached 0.114, which is inside
  the fold's noise. On the 6581 recording only 2 of the 64 notes folded at all: too weak.
- `$61` and `$71`: every tune moves the pulse width or the pitch each frame, or sends the
  voice into the filter. Not folded.

So candidate rules were scored with the harness instead: the table of `pulse_tri_table`
read with the AND of the selected waveforms, 54 parameter sets (down 0.3, 0.65, 0.9;
threshold 0.35, 0.5, 0.65; soft 0, 0.3, 0.5; own or not), the plain AND and the rule in
place, on two tunes for each waveform (30 s, stick v3, distance in dB).

| Waveform | Tunes                     | Chip | in place      | `$51`'s table | best of the family          |
|----------|---------------------------|------|---------------|---------------|-----------------------------|
| `$31`    | Real_Cosmic, Fools_Gold_3 | 8580 | 3.843, 4.324  | 6.169, 6.447  | 3.362, 3.983                |
| `$61`    | Fancullo, Cristen         | 8580 | 2.763, 3.827  | 2.568, 3.538  | 2.566, 3.552                |
| `$71`    | Dumi, Tomorrow            | 8580 | 6.612, 4.001  | 4.854, 6.792  | 6.320, 3.344                |
| `$31`    | Real_Cosmic, Fools_Gold_3 | 6581 | 6.379, 6.472  | 3.321, 6.081  | 2.895, 5.452                |
| `$61`    | Fancullo, Cristen         | 6581 | 9.080, 7.768  | 8.759, 7.505  | not swept                   |
| `$71`    | Dumi, Tomorrow            | 6581 | 6.030, 6.204  | 2.718, 2.907  | not swept                   |

**Kept** (`TABLED_8580`, `TABLED_6581` in `oscillator.rs`):

- 6581: every combination of triangle, sawtooth and pulse reads the chip's `$51` table
  (`$31` no longer: it has its own rule, two sections on).
  `$71` halves on both tunes, `$31` halves on one and gains on the other, `$61` gains a
  little on both.
- 8580: pulse + sawtooth reads the chip's `$51` table (both tunes gain 7 %).
- 8580 `$31` and `$71`: unchanged, the AND with two passes, PROVISIONAL. The harness's
  best set for `$31` (3.362, 3.983) fits the fold no better than the rule in place
  (0.265 against 0.204), and the fold's best scores worse in the harness (4.582, 4.544).
  For `$71` the two tunes pull opposite ways, and Dumi's pairing is in doubt (13 s lag).

Ratios after, model/cross: 8580 Fancullo 0.339 -> 0.282, Cristen 0.508 -> 0.470; 6581 Dumi
0.489, Tomorrow 0.459, Real_Cosmic 0.513, Fools_Gold_3 0.928, Fancullo 0.961, Cristen
0.997 (their 6581 ratios before were not taken). The probe set and Ghouls did not move
on either chip.

Limits: the choice rests on whole-tune distances of two tunes each, not on a waveform
read off the chip. A tune that holds `$31` or `$61` alone and steady on a recording
would settle the 8580 (Exon_Runner and Diskman do in HVSC 85; release 049 has neither;
releases 067 and 076 do, see the next section).

## Triangle + sawtooth on the 8580, read off a recording (2026-12-28)

Exon_Runner (`GAMES/A-F`, release 067; not in 049, which is why the section above did
without it) holds `$31` alone on voice 2 for the whole tune, unfiltered, in notes of
0.17 s at twelve pitches from 33 to 200 Hz. Its 8580 recording is 12.5 s; 75 notes folded
as for `$51` (192 bins, each note scaled to its own RMS, all pitches averaged). The fold
of the odd notes against that of the even ones differs by 0.006 of the peak: that is the
noise.

What the 8580 plays: nothing for seven eighths of the period, then a step at about 0.57 of
the top level for a sixteenth, then the top level, rising a little, for the last
sixteenth. The model had a flat box a quarter of a period long.

| Rule (8580, RMS error as a share of the recording's peak)                      | Error        |
|--------------------------------------------------------------------------------|--------------|
| in place: AND of triangle and sawtooth, two passes                             | 0.215        |
| plain AND                                                                      | 0.224        |
| `$51`'s table read with the AND; best of 500 sets of that family               | 0.256; 0.118 |
| sawtooth bits ANDed with their two lower neighbours (one, three: 0.174, 0.168) | 0.097        |
| the rule of `pulse_tri_table` read with the sawtooth alone, best of 240 sets   | 0.022        |

No table read with the AND of the two can fit: where the chip sounds, the AND is small.
The output follows the sawtooth's top bits. **Kept** (`SAW_TRI_8580` in `oscillator.rs`):
the weighted-neighbour rule read with the sawtooth's value, up 0.3, down 0.2, threshold
0.93, soft 0.15, a low bit stays low. Sets near it are within 0.005 (down 0.15 to 0.3,
threshold 0.93 to 0.97); the one kept is the lowest.

`$71` has no such tune: two scans of HVSC 85 (61157 files; 25 s, then 120 s with notes
from 0.08 s) found none that holds it alone, steady and unfiltered for more than a second
(Mendelssohn 1.0 s at 698 and 880 Hz; Ultimate_Strains 17 s alone in notes too short). It
was given the same table while the pulse is high, by distance: PROVISIONAL.

Harness, 30 s, stick v3, 8580, distance in dB and ratio:

| Tune         | Waveform | before       | after        |
|--------------|----------|--------------|--------------|
| Real_Cosmic  | `$31`    | 3.843, 0.593 | 2.496, 0.385 |
| Fools_Gold_3 | `$31`    | 4.336, 0.662 | 3.625, 0.554 |
| Tomorrow     | `$71`    | 4.001, 0.632 | 2.826, 0.446 |
| Dumi         | `$71`    | 6.612, 1.225 | 6.972, 1.292 |

Dumi rose; its pairing was already in doubt (it aligns 13 s off). Exon_Runner itself
scores 2.541 dB, 0.278 after (8580) and 7.027 dB, 0.768 on the 6581; its distance before
was not taken. Antics (1.211) and Verdict_Intro (0.324) did not move. The 6581 is
untouched: Real_Cosmic 0.513, Fools_Gold_3 0.928, Dumi 0.489, Tomorrow 0.459 as before.

### The 6581 on the same tune

The MOS6581R4 recording (the chip the 6581 model follows) folds as cleanly: noise 0.015,
69 notes, and the same shape at every pitch. It plays a narrow pulse (three of 192 bins,
1/64 of the period) twice a period, rising within itself in the proportions 4, 6, 7; one
of half the height and width midway between each two; one of a quarter midway between
those, and so on. That is a bit that is high when it and the four sawtooth bits under it
are high, with the top bit never high, so that the two halves of the period are alike.

| Rule (6581, RMS error as a share of the R4 recording's peak)       | Error        |
|--------------------------------------------------------------------|--------------|
| in place: the chip's `$51` table read with triangle AND sawtooth   | 0.151        |
| plain AND                                                          | 0.171        |
| a bit with the four under it in the sawtooth, top bit never (kept) | 0.022        |
| the same with three under it, with five                            | 0.085, 0.094 |
| the same, the top bit counted; the top two bits never              | 0.103, 0.111 |

**Kept** (`SAW_TRI_6581`, `saw_run_table` in `oscillator.rs`), for `$31` alone. Harness,
6581, 30 s, stick v3, distance in dB and ratio: Real_Cosmic 3.321, 0.513 -> 3.135, 0.484;
Fools_Gold_3 6.078, 0.928 -> 5.796, 0.885; Exon_Runner 7.027, 0.768 -> 3.658, 0.400. At
twice the level (the rule's top value is `$7F0`) the first two are worse (4.013, 6.114),
so the level stays the rule's own. `$71` with the same rule while the pulse is high is
worse than its `$51` table (Dumi 2.718 -> 4.034, Tomorrow 2.907 -> 3.652): not kept.
Antics (1.179) and Verdict_Intro (1.310) did not move.

The R3 recording of the tune has a noise of 0.084, and no rule is told from another on it
(0.085 to 0.111). Whether another 6581 does the same is open.

Limits:
- One tune, one recording. The triangle is never ring-modulated in it, so that the
  triangle has no say is inferred from the fit, not shown.
- The fold resolves the top bits. Below the last eighth the table leaves a few low bits
  (under `$200`); the recording shows nothing there, at its noise.
- `core_probe golden` changes on the 8580 lines, as it must.
- Noise + pulse on the 6581, tried the same day and not kept: silencing `$C1` there made
  Verdict_Intro worse (1.310 to 2.161), emptying the register on every clock too (2.128),
  emptying it on every 16th to 256th clock under a low pulse left it where it was (1.273
  to 1.311). A slow emptying would fit both this tune and the Compactor's silence
  (inferred); the rate is not measured.

## The 6581's waveform DAC, read off a plain sawtooth (2026-12-28)

A measurement only: the model is not changed by it.

Three tunes hold a plain sawtooth (`$21`) alone, unfiltered, in notes of 0.3 s or more
(found by a scan of HVSC 85, first 25 s): IntergaViptiC (release 049, four notes at 44
to 93 Hz), Kangaroe (076, 44 notes at 79 to 168 Hz), Grannys_Teeth (066, 24 notes at 64
to 128 Hz). Each pitch was folded on its own (up to 512 bins a period), on the recording
and on the model's render, the model's fold fitted to the recording's in gain, and the
difference read at the places where a bit of the sawtooth carries: the level just after
minus the level just before, as a share of the sawtooth's height.

| Carry into          | MOS6581R4, all three tunes, 18 pitches | CSG8580R5, the same           |
|---------------------|----------------------------------------|-------------------------------|
| bit 11 (1/2)        | -0.016 to -0.026, most at -0.024       | -0.004 to +0.006              |
| bit 10 (1/4, 3/4)   | -0.003 to -0.010, most -0.007, -0.009  | 0.000 to +0.004               |
| bit 9 (the eighths) | -0.001 to -0.006, most -0.003          | -0.009 to +0.003, most +0.002 |

The 8580 shows no step beyond a constant 0.002 to 0.004 that is the same at every pitch
and tune (the method's, or the chip's: not told apart). The 6581 falls at every carry: a
bit weighs less than the bits under it together. Against the 8580's own numbers the falls
are 0.021, 0.009 and 0.005, each about half the one before, which is what bit weights in
a constant ratio a little under 2 give: with a ratio of 1.96 the falls would be 0.020,
0.010 and 0.005 (computed, not rendered). So this chip's waveform DAC is a ladder whose
steps are about 2 % short of doubling: the sawtooth dips by 2 % of its height in the
middle of its ramp, 1 % at the quarters, and so on.

IntergaViptiC's values are single notes and a little lower at bit 11 (-0.016 to -0.020);
the other two tunes agree to 0.003 over 14 pitches.

### Tried in the model, not kept

Bit weights in a constant ratio were put between the 6581's waveform output and its
envelope (an experiment, taken out again) and the same folds made of the model:

| Ratio  | Step left at bit 11 | at bit 10 (1/4, 3/4) | at bit 9 |
|--------|---------------------|----------------------|----------|
| 2      | -0.0246             | -0.0073, -0.0087     | -0.0019  |
| 1.97   | -0.0114             | -0.0016, -0.0029     | 0.0000   |
| 1.96   | -0.0068             | +0.0004, -0.0009     | +0.0007  |
| 1.95   | -0.0024             | +0.0025, +0.0011     | +0.0015  |

(means over the 14 pitches of Kangaroe and Grannys_Teeth). 1.95 leaves what the 8580's
recording shows; 1.96 zeroes the lower bits and leaves a little at bit 11, so the top
bit is somewhat shorter than a constant ratio makes it.

The harness does not see it. 6581, 30 s, stick v3, ratio with a linear DAC, 1.96, 1.95:
Commando 1.060, 1.059, 1.059; Kentilla 0.660 all three; Parallax 1.580 all three; Delta
0.704 all three; Hawkeye 0.896 all three; Cybernoid_II 0.918, 0.915, 0.914; RoboCop_3
0.935, 0.934, 0.933; Bionic_Commando 0.766, 0.762, 0.762; Antics 1.179 all three;
Exon_Runner 0.400 all three; Kangaroe 1.022, 1.023, 1.023; Grannys_Teeth 1.326, 1.325,
1.325; IntergaViptiC 0.492 all three. No distance moves by more than 0.02 dB.

**Not kept.** It is real on this chip and costs a table read for each voice in every
cycle, for a change no tune's distance shows and that is small beside the spread between
chips. The numbers are here if a use for it turns up: a ratio of 1.95 to 1.96.

Limits: one chip. The envelope DAC and the bits under bit 9 are not read.

## Parallax: a waveform DAC that is not centred (2026-12-28)

Parallax (`MUSICIANS/G/Galway_Martin/Parallax.sid`, release 049) had the worst ratio of the
filterless tunes: 1.580 on the 6581 and 1.349 on the 8580 (30 s, stick v3), with the
envelope correlation at 0.99 and the band balance inside 2 dB. It plays two voices of
plain sawtooth and pulse, each note test bit, gate on, gate off, then every register
zeroed.

What matches. Folded on their period, the two voices in unison sit at the same phase
offset in the recording and the model (8 stretches, within 0.01 of a period). The
harmonics of a held note agree within 1 dB up to the 16th. The level in 5 ms steps agrees
within 1 dB through attack, decay and release, the envelope's rate-counter delay on the
second voice included (it starts 33 ms after its gate in both). Sample correlation in a
note is 0.99 to 1.00 on both chips.

What does not. The error is under 300 Hz, where the tune plays nothing (its notes are 450
to 700 Hz). Own 32-band comparison, RMS over 30 s: 3.94 dB in the bands under 300 Hz
against 1.67 dB above on the 6581 recording, 6.80 against 2.10 on the 8580 one. Each time
a voice's envelope rises the recording's mean level steps and then decays in about 25 ms:
by +0.10 of the wave's height on the MOS6581R4 capture (14 sawtooth notes, 0.099 to
0.109, one at 0.194) and by -0.084 on the CSG8580R5 one (0.072 to 0.090, one at 0.158).
The second voice, 33 ms later, adds a step of its own. Pulse notes step by more and by a
varying amount, as the pulse width moves their mean. The model's mean stays at zero.

INFERRED: the waveform DAC's zero is not at mid code, so a voice carries a DC level that
its envelope scales, and the output coupling turns each rise into a thump. The model
subtracts mid code (`0x800`) in `Sid::voice_level`.

Tried, by moving that constant (an environment hook, removed). Parallax, ratio:

| Chip | Zero at | Ratio |
|------|---------|-------|
| 8580 | 2048    | 1.349 |
| 8580 | 2200    | 1.148 |
| 8580 | 2340    | 1.130 |
| 8580 | 2500    | 1.148 |
| 6581 | 2048    | 1.580 |
| 6581 | 1800    | 1.385 |
| 6581 | 1640    | 1.341 |
| 6581 | 1480    | 1.329 |

Other tunes, zero at 2048 and then moved (8580 to 2340, 6581 to 1640):

| Tune          | 8580 before | 8580 moved | 6581 before | 6581 moved |
|---------------|-------------|------------|-------------|------------|
| Commando      | 0.999       | 0.996      | 1.060       | 1.038      |
| Kentilla      | 0.440       | 0.436      | 0.660       | 0.649      |
| Delta         | 0.286       | 0.284      | 0.704       | 0.696      |
| Hawkeye       | 0.821       | 0.821      | 0.896       | 0.894      |
| Cybernoid_II  | 0.826       | 0.826      | 0.918       | 0.921      |
| RoboCop_3     | 1.019       | 1.015      | 0.935       | 0.937      |
| Exon_Runner   | 0.278       | 0.276      | 0.400       | 0.413      |
| Kangaroe      | 0.673       | 0.675      | 1.022       | 1.022      |
| Grannys_Teeth | 1.239       | 1.239      | 1.326       | 1.326      |
| IntergaViptiC | 0.375       | 0.373      | 0.492       | 0.500      |

**Not kept yet**: a diagnosis, not a fit. On the 8580 it helps or leaves every tune but
one (Kangaroe, +0.002). On the 6581 it helps four and costs four; there the voices routed
into the filter already give up a DC share (`VOICE_DC_SHARE_6581`), and the two were not
fitted together. This contradicts the older finding that a per-voice DC on the 8580 made
every tune worse, which was made on an earlier stick and without a measured value.

Open:

- The remaining 1.13 and 1.33. Not looked into: the decay of the thump against the
  model's output coupling, and the hum on the 6581 capture (50 and 100 Hz, 22 and 27 dB
  under the strongest line of a soft note).
- The value. The step is read after the output coupling and during the attack, so the
  offsets above are from the ratio's minimum, not from the step.
- The polarity of the recordings is not known to be the chip pin's.
- What waveform select 0 plays against the moved zero.

## Two real 6581s on the site's ten tunes (2026-12-29)

No chip change. An outside review of the site read its table as uneven 6581 accuracy, and
the table's numbers were from 2026-12-12 to 2026-12-18. So the ten tunes were scored again
(stick v3, 30 s, start song, traces made fresh by the player of this date), and a second
scale was measured beside the cross-revision one: the MOS6581R3 recording against the
MOS6581R4 one. `MODEL=6581 CROSS=MOS6581R3 ./scripts/soasc-harness.sh TUNE` gives it
(`CROSS` is new this date; the tool still prints the number under its "cross-rev" label).
It gets no `--addnoise`: both sides are recordings.

Distance dB and, in brackets, the ratio to "R4 to 8580". "Filter on" is the share of the
30 s with a voice routed and a filter mode set; "volume changes" counts changes of the
low four bits of `$18`, so over a few hundred a second means samples.

| Tune               | 6581 model    | 8580 model    | R4 to 8580 | R3 to R4 | 6581 model over R3 to R4 | Filter on | Volume changes/s |
|--------------------|---------------|---------------|------------|----------|--------------------------|-----------|------------------|
| Digi Freaks Digi   | 3.478 (0.427) | 3.219 (0.395) | 8.147      | 2.504    | 1.389                    | never     | 4054             |
| CiaTno             | 3.020 (0.580) | 2.787 (0.535) | 5.211      | 4.840    | 0.624                    | 26 %      | 0                |
| Savage             | 1.832 (0.620) | 2.177 (0.742) | 2.953      | 1.193    | 1.536                    | 100 %     | 2102             |
| Combat School      | 4.523 (0.683) | 3.782 (0.571) | 6.622      | 3.241    | 1.396                    | never     | 1584             |
| Dazzler            | 3.632 (0.893) | 2.919 (0.718) | 4.067      | 3.573    | 1.017                    | 100 %     | 0                |
| Digi Demo 19       | 2.707 (0.947) | 2.304 (0.806) | 2.858      | 2.066    | 1.310                    | never     | 2317             |
| 2000 A.D.          | 2.270 (1.016) | 2.076 (0.929) | 2.235      | 2.642    | 0.859                    | never     | 0                |
| Mega Apocalypse    | 4.326 (1.129) | 4.355 (1.140) | 3.832      | 3.790    | 1.141                    | never     | 0                |
| Stairway to Heaven | 4.014 (1.248) | 3.673 (1.146) | 3.216      | 3.200    | 1.254                    | never     | 0                |
| William Wobbler    | 4.743 (1.394) | 4.131 (1.214) | 3.402      | 2.758    | 1.720                    | 100 %     | 0                |
| mean               | 3.455         | 3.142         | 4.254      | 2.981    |                          |           |                  |

- The site's table moved little: Combat School, Digi Demo 19 and Dazzler on the 8580 are
  lower than the site showed (its numbers were from before the test-bit drain was
  removed, 2026-12-19), the rest within 0.05 dB.
- Two real 6581s are 1.2 to 4.8 dB apart on these tunes, 3.0 on average. The model is 1.8
  to 4.7 dB from the R4, 3.5 on average. It is closer to the R4 than the R3 is on CiaTno
  and 2000 A.D., and 0.06 dB behind on Dazzler.
- On the three tunes with a ratio over 1.0 that use neither the filter nor samples
  (2000 A.D., Mega Apocalypse, Stairway to Heaven), "R4 to 8580" is within 0.05 dB of
  "R3 to R4" or under it. There the cross-revision scale is no longer than the spread
  between two chips of one type, which is the weak-instrument case of "Measuring stick
  v2", now with a number beside it.
- William Wobbler stays unexplained: the model is 2.0 dB farther from the R4 than the R3
  is, with the filter on throughout and the lowest envelope correlation of the ten (0.57).
- Not known: whether the R3 and the R4 were recorded through the same machine. The
  number is a distance between two recordings, capture chain included.

The site's "Measured against real hardware" section was rewritten from this the same day:
what the ratio is and how to read 1.0, the two extra columns, why no other emulator is in
the table, that there is no held-out set, and that the coverage runs test the player and
not the sound.

## A settled filter left alone: tried, not kept (2026-12-29)

The chip leaves the filter's cycle out when no voice comes in and both integrators are at
zero (`Filter::is_idle`). On the 6581 a routed voice carries DC into the filter
(`Sid::moved`), so that never holds while a voice is routed, sounding or not. Tried:
leave the cycle out whenever no voice comes in and a cycle has left both integrators
with the bits they had, at zero or at a DC level. Taken out again: it is exact, and it
gains nothing on a tune.

What was tried, the last of three forms: the filter keeps the input it has come to rest
on (zero, or nothing) and the output of that cycle. A cycle on that input returns the
kept output. Any other cycle is worked out, and with no voice coming in its two
integrators are compared before and after. A write to `$15` to `$18`, the muted
voices, the DC level, the parameter set and a restore end the hold.

Exact, each against the build before:

- `core_probe golden`: the same 80 lines for every form.
- `sid2wav --secs 90` on seven files, both chip models: the 14 WAV files hash the same.
- A chip beside one whose filter is clocked in every cycle, under seeded writes to every
  register, rests, muted voices, another parameter set and restored snapshots: the same
  output bits in 4 million cycles on each model. Twelve faults planted one at a time (a
  write that does not end the hold, one integrator compared and not the other, the kept
  output not stored, and so on) each failed a test.
- The filter does come to rest. After a note's envelope reaches zero, with one or three
  voices routed, over six cutoffs and resonance 0 and 15: 799 to 55,262 cycles on the
  6581 (0.8 to 56 ms), 1,300 to 35,600 on the 8580 from `$16` = `$20` up.

Nanoseconds for each chip cycle (`core_probe bench`, 8 million cycles, runner at 48 kHz,
Intel Core Ultra X7 358H; the old build and the new one in turn on one pinned
performance core, the best of three or four, before to after). The machine was in use:
the old build's figures moved by 2 % between rounds.

| Form                                                                     | 6581, three voices routed, no note | unfiltered rows   | 6581 filtered  | 8580 filtered  |
|--------------------------------------------------------------------------|------------------------------------|-------------------|----------------|----------------|
| the integrators compared in every cycle, held on any steady input        | 13.95 to 7.87                      | 1.5 to 2.9 % less | 13.48 to 13.78 | 11.10 to 11.50 |
| the resting state kept and compared with, only with no voice coming in   | 13.96 to 8.15                      | 1.5 to 2.5 % more | 13.49 to 13.56 | 11.12 to 11.24 |
| one integer test, the integrators compared only with no voice coming in  | 13.96 to 7.92                      | 1 to 3 % less     | 13.49 to 13.60 | 11.12 to 11.30 |

What a whole render takes with the last form (`sid2wav --secs 180`, the best of three on
the 6581 and of two on the 8580, milliseconds, before and after):

| File         | 6581 before | 6581 after | 8580 before | 8580 after |
|--------------|-------------|------------|-------------|------------|
| Commando     | 1474        | 1440       | 1479        | 1445       |
| Delta        | 1421        | 1387       | 1419        | 1390       |
| Wizball      | 2874        | 2915       | 2533        | 2586       |
| Cybernoid II | 2558        | 2569       | 2107        | 2134       |
| Last Ninja   | 1790        | 1767       | 1789        | 1769       |
| Katakis      | 2568        | 2538       | 2109        | 2139       |
| Green Beret  | 2432        | 2444       | 1964        | 1990       |

- 0.976 to 1.021 of the time before. The tunes that gain are the ones that use the
  filter least, and they gain from the shorter test on the unfiltered path, not from the
  hold.
- The case that gains 43 %, a 6581 with a voice routed and none of the routed voices
  sounding, is rare where the chip runs: a tune seldom rests with its routing left on, an
  idle instrument stops its chip, and a grain under the shared filter has its own
  bypassed.
- A filter in use is not faster in any form, and 1 to 4 % slower.

Two things found on the way. Both hold for the code as it is.

**The conversion of the filter's input can chain the cycles.** `routed as f64` is the
instruction `cvtsi2sd`, which writes half of its register and so waits for whatever
wrote that register last. The compiler puts a clearing `xorps` before it or not,
depending on the code around it. The build before has it. Two arrangements of this
change did not, and there each cycle waited for the end of the one before; a third was
as slow and is taken for the same (inferred from its timing, not looked at):

| Arrangement                                    | Where                 | 6581 filtered  | 8580 filtered  |
|------------------------------------------------|-----------------------|----------------|----------------|
| the hold's test before the filter's call       | chip alone            | 12.64 to 22.0  | 9.95 to 21.7   |
| the conversion ahead of the test               | runner, 48 kHz        | run disturbed  | 11.1 to 20.9   |
| two copies of the filter's cycle in the loop   | runner, no samples    | 12.36 to 17.26 | 9.28 to 17.32  |

- Seen in the disassembly of `SidRunner::advance_to_cycle`: `xorps %xmm1,%xmm1` before
  `cvtsi2sd %rsi,%xmm1` in the build before, the conversion alone in the first two.
- A conversion that cannot chain, and is exact for any sum within 2^51 of zero: add the
  integer to the bits of 2^52 + 2^51 (`0x4338_0000_0000_0000`), read them as a number
  and take 2^52 + 2^51 off. With it the first arrangement read 13.9 and 10.8 chip alone.
  A test over the range of the voices' sum held it to `as f64` bit for bit.
- Inferred, not checked: this is the slowdown of 45 % that "The chip clocked in
  stretches" above left unexplained.
- Always look at the filtered rows of `core_probe bench` in all four columns after
  rearranging the cycle. One column at 17 to 22 ns with the others near 11 to 14 is this.

**With nothing routed, a low cutoff takes seconds to reach exact zero.** A cycle writes
an integrator under `TINY` as zero. Once the band-pass one is there it is zero at the
start of every cycle, so the low-pass one falls by a factor of 1 - w * w a cycle and no
faster, w being the integrator's coefficient. Measured on the 6581 at cutoff register 0
(280 Hz, w = 0.00179, resonance 0) after a note:

| What the filter comes to                        | Cycles    |
|-------------------------------------------------|-----------|
| a DC level (a voice routed)                     | 36,490    |
| exact zero (nothing routed), cutoff register 0  | 2,008,164 |
| the same, cutoff register 512                   | 1,883,592 |
| the same, cutoff register 1024                  | 25,633    |

- At 60,000 cycles the low-pass integrator is at 5e-28 with the band-pass one at zero,
  and it is there for another 1.9 million cycles, the filter clocked in each. On the
  8580 at cutoff register 0 (30 Hz) it took 546,473 cycles at resonance 0 and 1,852,865
  at 15.
- The samples do not hear it: full scale of these states is about 1e6. But the filter's
  cycle is paid for through it, where `is_idle` was meant to save it.
- Not changed: writing the low-pass integrator as zero sooner changes samples in their
  last bits (a value of 1e-34 is a number in `f32`), so `core_probe golden` would no
  longer agree. Open: do it together with a change that moves the samples anyway.

## MP3 against FLAC: what the coding adds (2026-12-30)

Every harness number is taken against an MP3 (224 kbps, mono). The mirror holds a FLAC
of the same recording for a few tunes of the base run
([architecture-validation.md](architecture-validation.md), "The FLAC set"). Six of them
were fetched and scored both ways. Stick v3, `SECS=30`, distances in dB.

The MP3 of a recording against its own FLAC (`FORMAT=flac CROSS=<the reference's chip>
CROSS_FORMAT=mp3`), beside the model's distance to each and the tune's cross-revision
distance:

| Tune              | Model | MP3 to FLAC | Model to MP3 | Model to FLAC | Cross-rev | Ratio, MP3 | Ratio, FLAC |
|-------------------|-------|-------------|--------------|---------------|-----------|------------|-------------|
| Switchblade       | 8580  | 0.113       | 3.446        | 3.447         | 2.247     | 1.533      | 1.533       |
| Cauldron II Remix | 8580  | 0.109       | 3.590        | 3.592         | 6.686     | 0.537      | 0.537       |
| Suntan Flower     | 8580  | 0.236       | 2.177        | 2.195         | 4.526     | 0.481      | 0.484       |
| Anthology         | 8580  | 0.172       | 3.147        | 3.141         | 4.165     | 0.756      | 0.755       |
| OS 2              | 8580  | 0.302       | 3.431        | 3.423         | 7.921     | 0.433      | 0.432       |
| Final Day Music 2 | 8580  | 0.173       | 2.465        | 2.463         | 3.368     | 0.732      | 0.731       |
| Switchblade       | 6581  | 0.164       | 3.557        | 3.547         | 2.247     | 1.583      | 1.588       |
| Cauldron II Remix | 6581  | 0.098       | 5.044        | 5.053         | 6.686     | 0.754      | 0.756       |
| Suntan Flower     | 6581  | 0.247       | 2.411        | 2.409         | 4.526     | 0.533      | 0.532       |

"Ratio, FLAC" has the FLAC as the reference and the other chip's MP3 as the cross
(`FORMAT=flac CROSS_FORMAT=mp3`), so only the reference differs between the two ratio
columns. The 6581 rows are the three tunes with a MOS6581R4 FLAC.

- The coding adds 0.10 to 0.30 dB. The cross-revision distances here are 2.2 to 7.9 dB
  and the model's 2.2 to 5.1 dB.
- A model distance moves by 0.018 dB at most between the two formats, a ratio by 0.005.
- So the stick stays on MP3, and the numbers recorded against MP3 need no correction.
  Fetching FLAC for scoring buys nothing.

The two as waveforms (60 s from second 5, the MP3 decoded by ffmpeg, scaled to fit):

| Recording                 | Lag, samples | Gain to fit | Difference, dB under the signal |
|---------------------------|--------------|-------------|---------------------------------|
| OS 2, 8580                | 0            | 1.0204      | 43.7                            |
| Cauldron II Remix, 8580   | 0            | 1.0204      | 35.1                            |
| Suntan Flower, 8580       | 0            | 1.0203      | 34.7                            |
| Switchblade, 6581 R4      | 0            | 1.0202      | 33.6                            |

- A FLAC and its MP3 are one capture: no lag, envelope correlation 1.000 in the harness,
  and one gain (the MP3 is 0.175 dB quieter) on all four.
- The level in each band of 1 to 4 kHz width agrees within 0.2 dB up to 20 kHz. Above
  20 kHz the MP3 is about 20 dB down.
- For a waveform read off a recording
  ([architecture-validation.md](architecture-validation.md), "Reading a waveform off a
  recording") the MP3's error is 34 to 44 dB under the signal on these four. Cauldron II
  Remix and OS 2 gate `$51`, so a FLAC of that waveform on a real 8580 is now on disk.
  Not used yet.

### A third 6581

Three of the tunes have a MOS6581R2 recording. Distance from the MOS6581R4 recording to
each other recording, and to the 6581 model (MP3; the FLAC figures differ by 0.03 dB at
most):

| Tune              | To the 8580 | To R3 | To R2 | To the model |
|-------------------|-------------|-------|-------|--------------|
| Switchblade       | 2.247       | 2.618 | 2.282 | 3.557        |
| Cauldron II Remix | 6.686       | 5.661 | 4.188 | 5.044        |
| Suntan Flower     | 4.526       | 3.463 | 2.447 | 2.411        |

- On all three the R2 is nearer the R4 than the R3 is.
- On Cauldron II Remix and Suntan Flower the two other 6581s are 2.4 to 5.7 dB from the
  R4. As in "Two real 6581s on the site's ten tunes", the spread between real 6581s is
  of the size of the model's own distance.
- Switchblade: both models are further from their recording (3.4 to 3.6 dB, envelope
  correlation 0.63 and 0.65, ratio 1.53 and 1.58) than any real chip is from another.
  The tune uses no filter. Diagnosed the same day, see the next section; the numbers in
  this section are from before that.
- These six tunes were not used in any fit. They are scored here for the first time, with
  the chip as it is on 2026-12-30.

## Switchblade: the processor port read as data, and a level kept with no waveform (2026-12-30)

Switchblade (Ben Daglish; in the FLAC set) scored 1.53 on the 8580 model and 1.58 on the
6581 the first time it was run. Two faults were stacked, one in the player and one in the
chip. Both are changed, the chip's provisionally. Stick v3, 30 s, MP3 references.

| Player and chip                         | 8580: dB | ratio | envelope r | 6581: dB | ratio | envelope r |
|-----------------------------------------|----------|-------|------------|----------|-------|------------|
| as found                                | 3.446    | 1.533 | 0.630      | 3.557    | 1.583 | 0.654      |
| port fixed                              | 3.173    | 1.412 | 0.637      | 3.259    | 1.450 | 0.657      |
| level held, port as found (a probe)     | 2.789    | 1.241 | 0.959      | 3.011    | 1.340 | 0.864      |
| port fixed and level held (the code)    | 2.209    | 0.983 | 0.965      | 2.458    | 1.094 | 0.867      |

The cross-revision distance of the tune is 2.247 dB; the MOS6581R4 recording is 2.618 dB
from the R3 and 2.282 dB from the R2, and the two recordings reach an envelope
correlation of 0.88.

### How it was found

1. Same music, same speed? The lag between render and recording was the same in eight
   windows of 10 s (0.37 to 0.41 s), so the tempo was right. The envelope correlation was
   0.4 to 0.75 a window, against 0.76 to 0.89 between the two recordings.
2. Where? The error map put it under 400 Hz. Band levels every 50 ms: the model's 60 to
   250 Hz swung by 20 dB every 0.14 s, both recordings stayed level.
3. What happens every 0.14 s? Seven frames. The writes by frame: every seventh frame
   all three voices are restarted inside one frame (gate off, control `$00`, envelope
   rates to zero, test bit on and off) and the note comes a frame later. For that frame
   a voice has no waveform selected and its envelope is still up: the rate counter is
   past the new period and has to wrap (envelopes 202, 48 and 202 in the frame looked
   at). The model let the level fall to zero in 1 ms there, a step on each voice.
4. Test: the level kept instead. Envelope correlation 0.63 to 0.96, half the gap gone.
5. What is left? At 10 ms steps the model was within 1 dB everywhere but in three
   frames after each restart, under 450 Hz: a 168 Hz tone in the recording, nothing in
   the model. 168 Hz is voice 2's frequency register there, a bass drum on a pulse whose
   width register held `$008`, 0.2 %.
6. What did the register hold on the machine? Sinusoids fitted at the harmonics of
   168.06 Hz over 18 ms of the 8580 FLAC:

   | Harmonic       | 1    | 2    | 3    | 4    | 5    | 6    | 7    | 9   | 10  | 11  | 12  |
   |----------------|------|------|------|------|------|------|------|-----|-----|-----|-----|
   | recording      | 1654 | 1463 | 1442 | 1359 | 1319 | 1250 | 1160 | 893 | 737 | 589 | 458 |
   | a 6.45 % pulse | 1654 | 1620 | 1566 | 1491 | 1398 | 1289 | 1168 | 894 | 753 | 613 | 475 |

   The eighth falls on another voice's harmonic. A 0.2 % pulse has all twelve equal.
   6.45 % is width `$108`. The drum's level against the other voice's drum, whose
   width is known, gives 6.6 %.
7. Where does the high byte 1 come from? A log of the memory our machine read before
   each write to that register: the tune's pulse-width routine reads a table through a
   pointer, voice 2's pointer is `$0000`, so it reads address `$0000` on. A C64 has
   `$2F` there. The routine writes the value's top three bits to the width's high
   byte, and the restart code sets the low byte to 8: `$108`. The PSID host had zeros.

No other emulator was consulted: the evidence is the recordings, the tune's writes and
our own machine running the tune's code.

### The player: `$00` and `$01`

- Changed: `PsidPlayer::load_as` writes `PORT_DIRECTION` to `$00` and
  `psid_bank` of the init address to `$01` before the image is loaded. The RSID host
  already had both. Test: `the_processor_port_reads_as_a_c64_has_it_at_init`.
- Not done: the format's document sets the bank again by the play address before each
  play call. Here `$01` is written once; a tune's own write to it stays.
- What else it moves, first 20 s of each of the 61,157 files of HVSC 85: the writes of
  129 change (0.21 %). In the manifests: Switchblade and Ben. Of the site's ten: none.
- Ben depends on `$00` alone, and its writes differ from 0.14 s on. Its distance goes
  from 14.761 to 14.912 dB (8580) and from 9.904 to 10.866 dB (6581). Ben was already
  far off for a reason not found, and at 10 to 15 dB neither number says which run is
  nearer the machine. That `$2F` is right for it rests on what a C64 holds there
  (inferred, not shown by its score).

### The chip: a voice with no waveform selected

- Changed, PROVISIONAL: `Oscillator::update_output_from` keeps the waveform DAC's
  input as it was while no waveform is selected, without end. Before, it fell to zero
  in about 1 ms. No new state, so the snapshot format is as it was.
- The fall time swept on Switchblade (a probe in the source, before the port was fixed):

  | Time to fall to 1/e | 1 ms (the old model) | 5 ms  | 20 ms | 80 ms | 320 ms | 1.3 s | held  |
  |---------------------|----------------------|-------|-------|-------|--------|-------|-------|
  | 8580 model, dB      | 3.446                | 3.222 | 3.002 | 2.838 | 2.780  | 2.788 | 2.789 |
  | 6581 model, dB      | 3.557                | 3.337 | 3.132 | 3.012 | 2.982  | 3.005 | 3.011 |

  Both chips keep the level for 80 ms or more. The tune leaves a voice there for 20 ms
  at a time, so it cannot tell a longer time from an endless one. A hold with an end
  needs a counter in each voice, which is new state in the snapshot: not done.
- Before and after on the site's ten tunes, the seven probe tunes and the FLAC set
  (final build). Thirteen do not move by 0.001 dB on either model: Digi Freaks Digi,
  Savage, Combat School, Dazzler, Digi Demo 19, 2000 A.D., Delta, Hawkeye, Commando,
  Kentilla, Bionic Commando, Cybernoid II, Cauldron II Remix. The others, as dB and
  ratio:

  | Tune               | 8580 before   | 8580 after    | 6581 before   | 6581 after    |
  |--------------------|---------------|---------------|---------------|---------------|
  | Switchblade        | 3.173 (1.412) | 2.209 (0.983) | 3.259 (1.450) | 2.458 (1.094) |
  | Final Day Music 2  | 2.465 (0.732) | 2.339 (0.694) | not scored    | 2.403 (0.713) |
  | OS 2               | 3.431 (0.433) | 3.340 (0.422) | not scored    | 4.204 (0.531) |
  | RoboCop 3          | 3.941 (1.019) | 3.904 (1.010) | 3.613 (0.935) | 3.570 (0.923) |
  | CiaTno             | 2.787 (0.535) | 2.777 (0.533) | 3.020 (0.580) | 3.008 (0.577) |
  | Suntan Flower      | 2.177 (0.481) | 2.194 (0.485) | 2.411 (0.533) | 2.399 (0.530) |
  | Mega Apocalypse    | 4.355 (1.140) | 4.383 (1.147) | 4.326 (1.129) | 4.332 (1.130) |
  | William Wobbler    | 4.131 (1.214) | 4.134 (1.215) | 4.743 (1.394) | 4.744 (1.394) |
  | Anthology          | 3.147 (0.756) | 3.149 (0.756) | not scored    | 3.164 (0.760) |
  | Stairway to Heaven | 3.673 (1.146) | 3.674 (1.146) | 4.012 (1.248) | 4.012 (1.248) |

- The trend gate is not kept: five tunes rise on the 8580 (Mega Apocalypse by 0.028 dB,
  Suntan Flower by 0.017, the others by 0.003 or less) and two on the 6581 (by 0.006 or
  less). Taken all the same, the user's decision of 2026-12-30: Switchblade falls by
  0.96 dB, Final Day Music 2, OS 2 and RoboCop 3 by 0.04 to 0.13, and the cause, the
  thump, is named.
- `core_probe golden`: 24 of the 80 lines change, the twelve seeded chip cases and the
  twelve runner cases, whose random writes leave voices with no waveform. The 56
  fixture lines are the same text.
- Open: the time a real chip keeps the level, and whether the two chips differ. Thirteen
  more tunes put it at a second or longer on both (the section "No waveform under an
  open envelope: thirteen more tunes").
- The six tunes of the FLAC set are no longer all unfitted: Switchblade decided this
  change.

## No waveform under an open envelope: thirteen more tunes (2026-12-30)

Is Switchblade alone? No. Stick v3, 30 s, FLAC references and FLAC cross (so no ratio
here stands beside one taken against MP3). The chip "before" is the one of commit
`727b4f0`, where the level fell in about 1 ms; "after" keeps it.

### The scan

`nowave_scan` (an example of `sid-player`) follows each voice's envelope and counts
the times a voice goes from a waveform to none with the envelope at 16 or more, and what
stood at the DAC then. All of HVSC 85, the first 30 s of each file:

| Files                                | Count  |
|--------------------------------------|--------|
| played                               | 60,557 |
| at least one such entry              | 34,301 |
| step 0.5 or more                     | 17,519 |
| step 1 or more                       | 7,726  |
| step 2 or more (Switchblade has 2.4) | 962    |

The step is the root of the mean square, over the seconds played, of what stood at the
DAC at each entry (waveform times envelope, each 0 to 1).

The top of the list is sample players that switch a waveform on and off thousands of
times a second: stretches far under 1 ms, not this case. Left out by taking 50 to 5,000
entries in the 30 s.

- Candidates: PAL, 50 to 5,000 entries and a step of 0.8 or more, or a stretch of 300 ms
  or longer that began with 0.4 or more at the DAC: 10,623 files, 1,146 of them released
  2009 to 2022, the years the mirror has as FLAC.
- Those 1,146 rendered with the chip before and after, one against the other in the
  harness's distance: 948 differ by 1 dB or more, 177 by 2 dB or more, 14 by 4 dB or
  more. The change is not a corner: it moves most tunes written with the trackers of
  those years.

### Thirteen against their recordings

Sixteen were picked from the top of that list and from the long stretches; the mirror had
thirteen where looked for. They are in `scripts/soasc-flac-manifest.tsv` (category
`no-waveform`). Distance in dB and the envelope correlation r, before -> after:

| Tune                                         | By               | Release | For  | Entries | Longest ms | 8580 dB        | 8580 r         | 6581 dB        | 6581 r         |
|----------------------------------------------|------------------|---------|------|---------|------------|----------------|----------------|----------------|----------------|
| Noisy Pillars 2015                           | Bayliss Richard  | 63      | 8580 | 533     | 21         | 8.239 -> 2.452 | 0.320 -> 0.711 | 2.862 -> 2.711 | 0.297 -> 0.711 |
| TND Intro 2020                               | Bayliss Richard  | 73      | 8580 | 372     | 20         | 2.205 -> 2.032 | 0.746 -> 0.758 | 6.810 -> 6.609 | 0.551 -> 0.616 |
| Funny Song                                   | Surgeon          | 52      | 8580 | 266     | 20         | 6.142 -> 4.925 | 0.816 -> 0.930 | 5.347 -> 6.361 | 0.608 -> 0.977 |
| You Dont Get to Rush This                    | Jammer           | 74      | 8580 | 137     | 2514       | 4.716 -> 3.753 | 0.833 -> 0.880 | 5.180 -> 4.541 | 0.813 -> 0.826 |
| Dramatic Pixels                              | Viznut           | 53      | 6581 | 541     | 140        | 4.437 -> 3.711 | 0.686 -> 0.875 | 3.914 -> 3.821 | 0.657 -> 0.829 |
| Medieval Party                               | M-R              | 63      | 6581 | 260     | 1736       | 3.596 -> 3.442 | 0.860 -> 0.889 | 3.804 -> 3.758 | 0.799 -> 0.826 |
| Garrys Glittering Saliva                     | Jammer           | 74      | 8580 | 416     | 1252       | 4.070 -> 4.029 | 0.769 -> 0.775 | 4.638 -> 4.391 | 0.760 -> 0.782 |
| Up the Ante Guys                             | Jammer           | 71      | 8580 | 137     | 1576       | 3.775 -> 3.770 | 0.496 -> 0.500 | 3.647 -> 3.717 | 0.785 -> 0.778 |
| Follow That Storm                            | Bayliss Richard  | 72      | 8580 | 227     | 7681       | 5.614 -> 5.607 | 0.559 -> 0.563 | 9.331 -> 9.322 | 0.555 -> 0.550 |
| Liberty Lemmings                             | Tel Jeroen       | 56      | 6581 | 460     | 40         | 3.609 -> 3.251 | 0.578 -> 0.706 | 3.753 -> 3.352 | 0.547 -> 0.732 |
| Delta Run                                    | Bayliss Richard  | 67      | 8580 | 638     | 21         | 4.488 -> 2.557 | 0.323 -> 0.704 | 6.474 -> 3.313 | 0.323 -> 0.516 |
| Inspector Ironbeard and the Snowblind Case   | Linus            | 75      | 8580 | 1449    | 30         | 5.609 -> 1.550 | 0.793 -> 0.928 | 5.524 -> 2.288 | 0.757 -> 0.852 |
| DOG                                          | Mermaid          | 66      | 6581 | 229     | 878        | 3.336 -> 3.269 | 0.918 -> 0.926 | 5.887 -> 5.980 | 0.671 -> 0.677 |

- 23 of the 26 distances fall. With the level falling, Noisy Pillars 2015 and Delta Run
  got the verdict MISMATCH on both models (r under the 0.45 threshold, a lag of 8 to
  13 s on three of the four); with it kept they match, so their "before" distances are
  of a wrong alignment.
- Funny Song's distances are not comparable: the tune repeats, and the lag found changes
  with the chip (8580: +1.17 s before, +0.70 s after; 6581: -1.49 s and -3.88 s). Its
  envelope correlation is the reading: 0.82 to 0.93 and 0.61 to 0.98.
- The two others that rise, on the 6581 model: Up the Ante Guys by 0.07 dB and DOG by
  0.09 dB, at the same lag.

### The fall time, swept

A probe in a copy of the source (not in the repository): the level falls by one part in
2^n each cycle, n from 12 to 22. Time to 1/e in the header.

8580 model, dB:

| Tune                                         | before | 4 ms  | 17 ms | 67 ms | 266 ms | 1.06 s | 4.3 s | kept  |
|----------------------------------------------|--------|-------|-------|-------|--------|--------|-------|-------|
| Noisy Pillars 2015                           | 8.239 | 7.702 | 2.543 | 2.461 | 2.446 | 2.453 | 2.452 | 2.452 |
| TND Intro 2020                               | 2.205 | 2.205 | 2.224 | 2.071 | 2.039 | 2.033 | 2.032 | 2.032 |
| Funny Song                                   | 6.142 | 5.987 | 5.901 | 5.835 | 5.820 | 4.926 | 4.925 | 4.925 |
| You Dont Get to Rush This                    | 4.716 | 4.649 | 4.568 | 4.333 | 3.994 | 3.664 | 3.719 | 3.753 |
| Dramatic Pixels                              | 4.437 | 3.839 | 4.412 | 4.245 | 3.687 | 3.702 | 3.709 | 3.711 |
| Medieval Party                               | 3.596 | 3.556 | 3.522 | 3.484 | 3.423 | 3.427 | 3.438 | 3.442 |
| Garrys Glittering Saliva                     | 4.070 | 4.048 | 4.049 | 4.051 | 4.062 | 4.063 | 4.037 | 4.029 |
| Up the Ante Guys                             | 3.775 | 3.785 | 3.794 | 3.776 | 3.768 | 3.770 | 3.772 | 3.770 |
| Follow That Storm                            | 5.614 | 5.622 | 5.611 | 5.608 | 5.610 | 5.610 | 5.610 | 5.607 |
| Liberty Lemmings                             | 3.609 | 3.505 | 3.393 | 3.252 | 3.238 | 3.249 | 3.250 | 3.251 |
| Delta Run                                    | 4.488 | 5.892 | 2.867 | 2.686 | 2.573 | 2.559 | 2.557 | 2.557 |
| Inspector Ironbeard and the Snowblind Case   | 5.609 | 4.896 | 3.854 | 2.476 | 1.679 | 1.558 | 1.553 | 1.550 |
| DOG                                          | 3.336 | 3.288 | 3.282 | 3.277 | 3.244 | 3.249 | 3.264 | 3.269 |
| Switchblade                                  | 3.174 | 2.942 | 2.706 | 2.371 | 2.222 | 2.211 | 2.207 | 2.208 |

6581 model, dB:

| Tune                                         | before | 4 ms  | 17 ms | 67 ms | 266 ms | 1.06 s | 4.3 s | kept  |
|----------------------------------------------|--------|-------|-------|-------|--------|--------|-------|-------|
| Noisy Pillars 2015                           | 2.862 | 2.883 | 2.765 | 2.715 | 2.709 | 2.706 | 2.709 | 2.711 |
| TND Intro 2020                               | 6.810 | 6.745 | 6.711 | 6.632 | 6.613 | 6.610 | 6.609 | 6.609 |
| Funny Song                                   | 5.347 | 6.604 | 6.574 | 6.423 | 6.380 | 6.365 | 6.362 | 6.361 |
| You Dont Get to Rush This                    | 5.180 | 5.043 | 5.010 | 4.950 | 4.668 | 4.582 | 4.491 | 4.541 |
| Dramatic Pixels                              | 3.914 | 3.894 | 3.850 | 4.347 | 3.810 | 3.816 | 3.820 | 3.821 |
| Medieval Party                               | 3.804 | 3.810 | 3.810 | 3.804 | 3.763 | 3.757 | 3.761 | 3.758 |
| Garrys Glittering Saliva                     | 4.638 | 4.624 | 4.594 | 4.518 | 4.445 | 4.414 | 4.399 | 4.391 |
| Up the Ante Guys                             | 3.647 | 3.654 | 3.660 | 3.673 | 3.696 | 3.715 | 3.716 | 3.717 |
| Follow That Storm                            | 9.331 | 9.322 | 9.324 | 9.322 | 9.321 | 9.321 | 9.321 | 9.322 |
| Liberty Lemmings                             | 3.753 | 3.689 | 3.608 | 3.416 | 3.361 | 3.350 | 3.349 | 3.352 |
| Delta Run                                    | 6.474 | 6.377 | 5.037 | 3.406 | 3.331 | 3.314 | 3.313 | 3.313 |
| Inspector Ironbeard and the Snowblind Case   | 5.524 | 4.834 | 3.923 | 2.836 | 2.360 | 2.311 | 2.298 | 2.288 |
| DOG                                          | 5.887 | 5.878 | 5.888 | 5.908 | 5.930 | 5.950 | 5.976 | 5.980 |
| Switchblade                                  | 3.247 | 3.025 | 2.785 | 2.505 | 2.434 | 2.441 | 2.440 | 2.441 |

- Both chips keep the level for a second or longer: Inspector Ironbeard still falls from
  266 ms to 1.06 s on both models (1.679 to 1.558, 2.360 to 2.311), and so do Garrys
  Glittering Saliva and You Dont Get to Rush This on the 6581.
- No upper bound. One tune with stretches of up to 2.5 s, You Dont Get to Rush This, is
  lowest at 1.06 s on the 8580 (by 0.09 dB under "kept") and at 4.3 s on the 6581 (by
  0.05): a hint of a time of seconds, too small to act on. Up the Ante Guys and DOG on
  the 6581 are lowest with the shortest time, by 0.07 and 0.09 dB.
- A jump in one row (Funny Song, Dramatic Pixels at 17 and 67 ms, Delta Run at 4 ms) is
  a change of lag, not of sound.
- So the endless hold stays, PROVISIONAL. What would bound it: the waveform read off a
  FLAC at the end of a stretch of several seconds (Follow That Storm has one of 7.7 s,
  and its score does not move at all: the voice may not be heard there).

## Slice Me Nice: three voices at `$FF` under volume-register samples (2026-12-30)

No chip change: a level fault on the 6581 model, measured and left open.
`MUSICIANS/R/Reiter/Slice_Me_Nice.sid` (RSID, release 053, FLAC for four chips; in
`scripts/soasc-flac-manifest.tsv`). The first 20 s.

What the tune writes: at init `$FF` to the control register and to sustain/release of
all three voices (every waveform, test bit, gate; attack and decay 0, frequency 0, `$17`
0), then nothing but `$18`, 6,099 times a second, values 0 to 15. The voices are there to
put a level on the mixer for the volume register to scale: the way to make such samples
loud on an 8580.

| Level, dBFS                          | 6581                               | 8580  |
|--------------------------------------|------------------------------------|-------|
| model, the tune as it is             | -37.3                              | -17.8 |
| model, the six voice writes left out | -18.2                              | -39.3 |
| recording (FLAC, 2 to 22 s)          | -15.4 (R2), -15.7 (R3), -15.6 (R4) | -15.4 |

- On real chips the tune is as loud on three 6581s as on the 8580, within 0.3 dB. The
  model plays it 19.5 dB quieter on the 6581 than on the 8580.
- The harness's model-to-recording gain: +1.0 dB on the 8580 and +21.5 dB on the 6581
  (Commando: -2.4 and -1.2). So the 8580 model is 2 to 4 dB quiet here and the 6581
  model about 22 dB.
- The distance does not see it: 1.390 dB (ratio 1.120) and 1.501 dB (1.209), stick v3,
  FLAC. It is taken after the gain is matched. A level fault of a whole tune shows only
  in the gain line.
- Where the model's 6581 level goes: `Sid::voice_level` gives a voice with the DAC at 0
  and the envelope at 255 a third of full scale downward, three voices -1.0, against
  `VOLUME_DC_6581`, +0.9. What is left for the volume register to scale is -0.1.
- Fitted in windows of 0.19 s (the sample clocks drift apart over longer ones), sample
  correlation 0.99: the recording is +1.31 (R4), +1.29 (R3), +1.35 (R2) times the 6581
  model with the voices left idle, and the 8580 recording +1.27 times the 8580 model
  as it is. In model units the real 6581 has about 1.2 where the model has 0.1 (1.4 if
  Commando's gain is the scale).
- INFERRED from the four fits having one sign: if the four captures have one polarity,
  the 6581's level has the sign of its mixer DC and the 8580's the opposite one.
- Not known: which of two things is wrong. Either a 6581 does not put 0 on the waveform
  DAC with all four waveforms and the test bit set (with the centred model, a DAC value
  of 2600 to 3000 would fit), or a voice's DC against its envelope is not the model's.
  The second is the open item of "Parallax: a waveform DAC that is not centred"; with
  that section's zero at 1640 and the DAC at 0 the level would still be 0.1.
- The recordings begin with the tune already playing, so the step when the envelopes
  open cannot be read off them.
- What would settle it: a tune that does the same with the pulse alone under the test
  bit (control `$49`), where the DAC value is certain, on a 6581 recording.
- After "The joint fit" (2026-12-30, the zero at 1536 and the measured volume steps):
  not fixed. The 6581 gain is +17.5 dB where it was +21.5, the 8580's +1.0 as before;
  distances 1.184 dB (ratio 1.038) and 1.308 (1.146). The model still reads `$FF` as
  the bottom of the DAC, which leaves a sixth of the idle level. Oxygene, with the same
  control value, is that quiet on its recording (0.21); Slice Me Nice is at 1.31. The
  bullets below take it further.
- Slice Me Nice against Oxygene and Fire (same author, same release, 2026-12-30). The
  three send the same writes: registers 0 to `$17` zeroed, `$FF` to the three control
  registers and the three sustain/release registers 4 cycles apart, then `$18` alone
  from a CIA 2 timer NMI, 6,108 times a second. The setup and NMI code are the same
  bytes, and no file reads the chip. The files the recordings were made from (release
  053) give the same trace; there Oxygene and Fire leave interrupts enabled, Slice Me
  Nice does not, and the KERNAL's interrupt writes nothing to the chip.
- HVSC has eight tunes with this setup, all by the one author (the `held_scan` example).
  The other five (Cubic, Dusty Vinyl, Moving Up, Ride on Time, Watch Out) send the same
  writes again, at 5,095 to 6,108 samples a second.
- Level of each FLAC recording over the 6581 model's render with the voices left idle,
  2 to 22 s, dB. A level over a fixed stretch, not an aligned fit: good to 1 or 2 dB.
  On this scale two idle tunes (Nebulus, Pus in My Nose) read +0.8 and +0.7 on the R4,
  and the 6581 model as it is reads -15.6 on all eight. "End" is the last address the
  file loads to.

  | Tune          | Year | End     | R2   | R3   | R4    | 8580 R5 |
  |---------------|------|---------|------|------|-------|---------|
  | Cubic         | 2000 | `$FC00` | +2.5 | +2.2 | +2.2  | +2.6    |
  | Moving Up     | 2001 | `$FF45` | +2.5 | +2.3 | +2.4  | +2.5    |
  | Ride on Time  | 2003 | `$FF9C` | +5.7 | +5.7 | +5.6  | +6.3    |
  | Slice Me Nice | 2002 | `$F700` | +2.1 | +1.8 | +1.9  | +2.1    |
  | Dusty Vinyl   | 2000 | `$EA00` | -7.0 | -4.4 | -16.4 | +1.0    |
  | Fire          | 1998 | `$F0FF` | -7.1 | -4.4 | -13.6 | +1.1    |
  | Oxygene       | 1998 | `$CE00` | -7.2 | -4.5 | -12.9 | +1.0    |
  | Watch Out     | 2001 | `$CBE0` | -7.0 | -4.5 | -14.9 | +0.8    |

- Four and four, and it is the tune, not the recording or the chip. Four are quiet on
  all three 6581s, each chip by its own amount and the same amount for every tune (R2
  -7.0 to -7.2, R3 -4.4 to -4.5): a level left over between the mixer's DC and three
  voices at the bottom. The model fits these on the R4 within 3 dB. Four are near the
  idle level on all four chips, as if their voices added nothing. Slice Me Nice is one
  of those, so the model's 6581 is not wrong about it in the way first thought: it does
  what four of the eight recordings do.
- What does not tell the two groups apart: the writes; the setup and sample code (Cubic
  and Dusty Vinyl share theirs and fall on either side); whether interrupts are left
  enabled (Oxygene and Fire only); the sample rate; the year; whether the file covers
  the I/O area.
- What does, on eight tunes: the four at the idle level load to `$F700` or higher, the
  four quiet ones to `$F0FF` or lower. INFERRED, weakly (eight tunes, one author): the
  recording machine starts a file that reaches that high in another way, and the chip
  is in another state when the tune begins. What state would make three voices at
  `$FF` add nothing is not known. Nothing a `.sid` file holds can carry it, so the
  player cannot follow it either.
- Ride on Time's +5.7 is not looked into.
- The recordings fetched for this (four chips of the five tunes, R2 and R3 of Oxygene
  and Fire) are not in the manifests.

## Held voices under volume-register samples: the 6581's voice level (2026-12-30)

No chip change. Corrected by the next section, "The joint fit", on two points: the top
of the DAC is not one level (recordings of the same setup differ, so there is no ceiling
to model), and the gains below were fitted with a straight volume register, which the
6581's is not. The bottom and the zero stand.

Asked by Slice Me Nice (the section before): what does a voice held at
one DAC value with its envelope up add to the level the volume register scales? Measured
on tunes that do nothing else, against FLAC recordings of the MOS6581R4 (MP3 for the
tunes of release 049).

### The scan

`held_scan` (an example of `sid-player`), all of HVSC 85, first 30 s: 2,189 files change
the volume nibble 800 times a second or more. 535 of them hold a voice at one control
value with the envelope at 200 or more for 80 % of the time. The groups used, tunes that
write nothing to the voices after their setup, `$17` 0, no filter mode bit:

| Voices                                             | DAC      | Files | Taken |
|----------------------------------------------------|----------|-------|-------|
| none (control 0, envelope 0)                       | idle     | 325   | 2     |
| three: pulse, width 0, sustain 15 (`$41`)          | top      | 118   | 4     |
| three: pulse under the test bit (`$49`)            | top      | 36    | 1     |
| one: pulse under the test bit, the others idle     | top      | 4     | 4     |
| one: pulse, width `$FFF`, frequency 0, others idle | bottom   | 161   | 5     |
| three: the same                                    | bottom   | 13    | 1     |
| three: `$FF` (Slice Me Nice's)                     | not sure | 8     | 4     |
| three: `$F9`; three: `$09`                         | not sure | 3; 1  | 2; 1  |

### What the recordings give

The gain of the recording over the model rendered with the voices left idle (level
`VOLUME_DC_6581`), fitted in windows of 0.19 s (sample correlation 0.98 to 1.00 unless
noted), and that gain over the plain tunes': the level with idle as 1.

| Voices                       | Tune                             | Release | Gain  | Level, idle = 1 | Model |
|------------------------------|----------------------------------|---------|-------|-----------------|-------|
| idle                         | Nebulus                          | 057     | 1.087 | 1.00            | 1.00  |
| idle                         | Pus in My Nose                   | 068     | 1.088 | 1.00            | 1.00  |
| three at the top             | Compotune                        | 069     | 1.648 | 1.52            | 2.11  |
| three at the top             | Kool Gang                        | 077     | 1.671 | 1.54            | 2.11  |
| three at the top             | Total Confusion                  | 072     | 1.649 | 1.52            | 2.11  |
| three at the top             | Beach Party 1988 tune 3          | 059     | 1.626 | 1.50            | 2.11  |
| three at the top, sustain 14 | Cannon Fodder Digi               | 049     | 1.854 | 1.70            | 2.04  |
| one at the top               | Amiga Works II part 5            | 049     | 1.725 | 1.59            | 1.37  |
| one at the top               | Amiga Works part 1               | 049     | 1.340 | 1.23            | 1.37  |
| one at the top               | Amiga Works part 2               | 049     | 1.724 | 1.59            | 1.37  |
| one at the top               | Amiga Works part 3               | 049     | 1.698 | 1.56            | 1.37  |
| one at the bottom            | Voodoopeople                     | 049     | 0.727 | 0.67            | 0.63  |
| one at the bottom            | Kto bije bruda                   | 049     | 0.719 | 0.66            | 0.63  |
| one at the bottom            | Access Denied Remix (r 0.95)     | 049     | 1.027 | 0.94            | 0.63  |
| one at the bottom            | Unbeatable                       | 055     | 0.759 | 0.70            | 0.63  |
| one at the bottom            | Mod by Phobos                    | 059     | 0.791 | 0.73            | 0.63  |
| three at the bottom          | Go (Helios)                      | 053     | 0.184 | 0.17            | -0.11 |
| three at $FF                 | Oxygene (Fire as quiet, no fit)  | 053     | 0.240 | 0.22            | -0.11 |
| three at $FF                 | Cubic                            | 053     | 1.357 | 1.25            | -0.11 |
| three at $FF                 | Slice Me Nice                    | 053     | 1.310 | 1.20            | -0.11 |
| three at $F9                 | Emphatic 4 intro                 | 051     | 1.961 | 1.80            | -0.11 |
| three at $09                 | Morski Fraktal (5 of 29 windows) | 058     | 0.353 | 0.32            | -0.11 |

- The sign is settled: the level rises with the DAC value, as in the model. Music fitted
  the same way has a positive gain too (Commando +1.09, Parallax +0.54 on the R4
  recording), so voices and the volume register's DC have the model's relative sign.
- The bottom is linear in the number of voices and agrees with a zero below mid code:
  one voice takes 0.27 to 0.34 of the idle level away, three take 0.83. That puts the
  zero of `Sid::voice_level` at 1440 to 1650. "Parallax" found 1480 to 1640 from a
  thump at each note. Two measurements that share nothing.
- The top is not linear: one voice adds about as much as three (0.2 to 0.6 against
  0.5), and three add half of what the model has.
- `$FF` is not one value on a 6581: four tunes of one author with the same writes, two
  at the bottom's level and two near the top's. `$F9` is above the top. Not a probe.
- The model's own render clips in a 16-bit WAV when the level is 1.9: the fits above use
  the idle render, and the fits of changed models a render scaled to 0.4.

### Tried: the zero moved, and a ceiling on the sum

A copy of the source with two settings for the 6581 (not in the repository): the zero of
the voice level, and a ceiling on the sum of voices, filter output and DC before the
volume. The gain of each probe tune against its recording, where 1.09 is right. Three at
the top: the last is Cannon Fodder Digi, on release 049. Three at the bottom: Go, then
Oxygene. One at the bottom: the first two are on release 049, as are the three with one
at the top.

| Setting                 | Idle      | Three at the top         | Three at the bottom | One at the bottom   | One at the top |
|-------------------------|-----------|--------------------------|---------------------|---------------------|----------------|
| as it is                | 1.09 1.09 | 0.78 0.79 0.78 0.77 0.91 | -1.66 -2.17         | 1.16 1.14 1.21 1.26 | 1.26 1.26 1.24 |
| zero 1640               | 1.09 1.09 | 0.71 0.72 0.71 0.70 0.83 | 1.67 2.18           | 1.03 1.02 1.08 1.12 | 1.19 1.19 1.18 |
| zero 1480, ceiling 1.36 | 1.09 1.09 | 1.09 1.11 1.09 1.08 1.23 | 0.93 1.22           | 0.99 0.98 1.04 1.08 | 1.17 1.17 1.15 |
| zero 1640, ceiling 1.36 | 1.09 1.09 | 1.09 1.11 1.09 1.08 1.23 | 1.67 2.18           | 1.03 1.02 1.08 1.12 | 1.19 1.19 1.18 |
| zero 1640, ceiling 1.45 | 1.09 1.09 | 1.02 1.04 1.02 1.01 1.15 | 1.67 2.18           | 1.03 1.02 1.08 1.12 | 1.19 1.19 1.18 |

With the zero at about 1530 and a ceiling of 1.36 every group is within 10 % of its
recording. Then the same settings on music, 6581 model, stick v3, 30 s, dB (the site's
ten, the seven probe tunes, Parallax):

Columns: A as it is; B zero 1440; C zero 1536; D zero 1640; E, F, G zero 1536 with a
ceiling of 1.36, 1.7, 2.0.

| Tune               | A     | B     | C     | D     | E     | F     | G     |
|--------------------|-------|-------|-------|-------|-------|-------|-------|
| Digi Freaks Digi   | 3.478 | 3.488 | 3.485 | 3.482 | 3.485 | 3.485 | 3.485 |
| CiaTno             | 3.008 | 3.017 | 3.014 | 3.012 | 3.040 | 3.014 | 3.014 |
| Savage             | 1.832 | 1.832 | 1.832 | 1.832 | 1.832 | 1.832 | 1.832 |
| Combat School      | 4.523 | 4.457 | 4.463 | 4.473 | 4.716 | 4.475 | 4.466 |
| Dazzler            | 3.632 | 3.936 | 3.896 | 3.852 | 4.198 | 3.893 | 3.896 |
| Digi Demo 19       | 2.707 | 2.853 | 2.828 | 2.801 | 3.117 | 2.856 | 2.830 |
| 2000 A D           | 2.270 | 2.261 | 2.257 | 2.258 | 2.751 | 2.258 | 2.257 |
| Mega Apocalypse    | 4.332 | 4.331 | 4.326 | 4.322 | 4.397 | 4.373 | 4.328 |
| Stairway to Heaven | 4.012 | 4.014 | 4.011 | 4.009 | 5.124 | 4.257 | 4.045 |
| William Wobbler    | 4.744 | 4.744 | 4.739 | 4.737 | 4.970 | 4.135 | 4.460 |
| Delta              | 5.420 | 5.333 | 5.346 | 5.360 | 9.107 | 5.337 | 5.346 |
| Hawkeye            | 2.594 | 2.594 | 2.590 | 2.587 | 2.927 | 2.603 | 2.590 |
| Commando           | 2.693 | 2.623 | 2.626 | 2.637 | 3.693 | 2.715 | 2.626 |
| Kentilla           | 1.987 | 1.968 | 1.960 | 1.955 | 2.382 | 1.999 | 1.959 |
| Bionic Commando    | 3.572 | 3.557 | 3.551 | 3.547 | 3.548 | 3.551 | 3.551 |
| Cybernoid II       | 2.549 | 2.567 | 2.569 | 2.555 | 2.610 | 2.565 | 2.569 |
| RoboCop 3          | 3.570 | 3.605 | 3.590 | 3.582 | 3.585 | 3.589 | 3.590 |
| Parallax           | 4.162 | 3.450 | 3.462 | 3.494 | 3.473 | 3.462 | 3.462 |
| mean               | 3.394 | 3.368 | 3.364 | 3.361 | 3.831 | 3.355 | 3.350 |

- The ceiling at 1.36 is wrong for music: 15 of 18 tunes rise, Delta from 5.4 to 9.1
  dB. A real 6581 does not clip its mix 0.46 above the idle level. At 1.7 and 2.0 the
  set is as good as without one: William Wobbler falls by 0.6 and 0.3 dB, Stairway to
  Heaven rises by 0.25 at 1.7.
- The zero alone: the mean falls by 0.03 dB, Parallax by 0.70. At 1536 eight tunes fall
  and six rise (Dazzler by 0.26 dB, Digi Demo 19 by 0.12, four by 0.02 or less); at
  1640 ten fall and four rise. Why Dazzler and Digi Demo 19 rise is not looked into.
- Not kept: the zero breaks the trend gate on Dazzler, and what holds the top down is
  not understood.

### What does not add up

- One voice at the top gives what three give, yet music does not clip there.
- The same on the CSG8580R5 recordings, in both directions: against the 8580 model the
  recording is 1.0 to 1.6 times as large with three voices held, 3.0 to 5.6 times with
  one, and 12 times with none (Pus in My Nose is as loud on the R5 recording as on the
  R4 one, -10.6 and -10.3 dBFS; the base run's 8580 steps were 20 dB under the 6581's).
- The MOS6581R3 recordings of release 049 differ from the R4 ones by more than a gain:
  one voice at the bottom 1.11 to 1.68 times the idle render (R4: 0.72 to 1.03), one at
  the top 1.90 to 2.17 (R4: 1.34 to 1.73), three at the top 1.55 (R4: 1.85).
- The capture clips: 21 of 37 files looked at peak at digital full scale, most at a
  click. It is not a level set for each file: Go peaks at 0.16 on the R4 recording and
  at 1.00 on the R5 one, Oxygene at 0.13 and 0.66.
- INFERRED: part of the top's shape is the capture chain or the machine, not the chip.
  Until that is separated, a level read across files is good to within a few dB where
  the signal is small, and not at the top.

Open: the zero on the 6581 fitted with `VOICE_DC_SHARE_6581` so that Dazzler does not
rise; the top; the 8580 recordings of the later releases.

## The joint fit: ring modulation's sense, the 6581's volume steps and voice zero (2026-12-30)

Chip change, both chips. Stick v3, 30 s, MP3 for release 049 and FLAC for the later
releases. It follows "Held voices under volume-register samples" above, which left a
moved voice zero raising Dazzler by 0.26 dB, and corrects two readings made there.

### What changed in the model

- Ring modulation: the triangle is turned over while the source's top bit is 0, not
  while it is 1 (`Oscillator::triangle_from`). Both chips.
- A write that takes the waveform and the ring bit from a ring-modulated triangle leaves
  the plain triangle's level on the DAC (`Oscillator::set_ctrl`, PROVISIONAL). Both chips.
- 6581: the volume register's sixteen steps are the measured ones (`VOLUME_STEPS_6581`).
- 6581: a voice's level is taken from DAC code 1536, not mid code (`VOICE_ZERO_6581`).
- `Sid::voice_output`, for displays, still takes the waveform about mid code.

### The fit that was asked for came out empty

`VOICE_DC_SHARE_6581` swept from 0.33 down to 0.1 at zeros of 2048, 1640 and 1536, 19
tunes: Dazzler and Digi Demo 19 do not move by 0.001 dB (the share moves a DC through a
low-pass, where it is the same DC), CiaTno by 0.01. The rise had two other causes, below.

### The volume register is not a straight line on the 6581

The level of each of the sixteen values, fitted on each recording against the model's
response to that value alone (sixteen renders a tune, least squares in the windows where
the recording follows the model at 0.97 or better), 15 as 1:

| Volume            | 0     | 1     | 2     | 3     | 4     | 5     | 6     | 7     | 8     | 9     | 10    | 11    | 12    | 13    | 14    | 15    |
|-------------------|-------|-------|-------|-------|-------|-------|-------|-------|-------|-------|-------|-------|-------|-------|-------|-------|
| R4, 13 recordings | 0.000 | 0.081 | 0.161 | 0.237 | 0.316 | 0.389 | 0.461 | 0.529 | 0.620 | 0.682 | 0.743 | 0.800 | 0.856 | 0.907 | 0.955 | 1.000 |
| spread (sd)       | 0.000 | 0.004 | 0.004 | 0.005 | 0.004 | 0.004 | 0.005 | 0.007 | 0.009 | 0.011 | 0.013 | 0.013 | 0.013 | 0.011 | 0.006 | 0.000 |
| R3, Voodoopeople  | 0.000 | 0.076 | 0.151 | 0.224 | 0.299 | 0.369 | 0.438 | 0.505 | 0.600 | 0.662 | 0.723 | 0.781 | 0.840 | 0.895 | 0.948 | 1.000 |
| 8580 R5, one tune | 0.000 | 0.069 | 0.137 | 0.208 | 0.273 | 0.342 | 0.410 | 0.476 | 0.541 | 0.606 | 0.672 | 0.738 | 0.805 | 0.870 | 0.936 | 1.000 |
| a straight line   | 0.000 | 0.067 | 0.133 | 0.200 | 0.267 | 0.333 | 0.400 | 0.467 | 0.533 | 0.600 | 0.667 | 0.733 | 0.800 | 0.867 | 0.933 | 1.000 |

- The shape is the same from the quietest recording (three voices held at the bottom, a
  sixth of the level) to the loudest: it belongs to the register and not to the level.
- The step from 7 to 8 is the largest and the steps shrink toward 15.
- The 8580's steps are even on the same tunes.
- On music (19 tunes, 6581): mean 3.364 to 3.345 dB, four fall (Savage 1.832 to 1.685,
  Digi Demo 19 by 0.11, Turbo Outrun by 0.10, Digi Freaks by 0.03), Stairway to Heaven
  rises by 0.013. With the zero moved as well, Digi Demo 19 no longer rises: its rise in
  the section above was the straight volume line.

### Levels again, at volume 15

The same fit gives the level at 15 with the register's curve taken out, here over the
idle tunes' (0.983). "Model now" is the model after this change.

| Voices              | Tune                    | Release | Windows | Level | Model now |
|---------------------|-------------------------|---------|---------|-------|-----------|
| idle                | Nebulus                 | 057     | 11      | 1.00  | 1.00      |
| idle                | Pus in My Nose          | 068     | 138     | 1.00  | 1.00      |
| three at the bottom | Go                      | 053     | 30      | 0.17  | 0.17      |
| one at the bottom   | Kto bije bruda          | 049     | 140     | 0.63  | 0.72      |
| one at the bottom   | Voodoopeople            | 049     | 139     | 0.63  | 0.72      |
| one at the bottom   | Unbeatable              | 055     | 45      | 0.70  | 0.72      |
| one at the bottom   | Mod by Phobos           | 059     | 35      | 0.70  | 0.72      |
| one at the top      | Amiga Works part 2      | 049     | 57      | 1.46  | 1.46      |
| one at the top      | Amiga Works part 3      | 049     | 29      | 1.48  | 1.46      |
| one at the top      | Amiga Works II part 5   | 049     | 81      | 1.49  | 1.46      |
| three at the top    | Rave da Scene part 1    | 049     | 12      | 1.07  | 2.39      |
| three at the top    | Winning Tune            | 049     | 140     | 1.08  | 2.39      |
| three at the top    | Amiga Mix               | 049     | 72      | 1.15  | 2.30      |
| three at the top    | Creator                 | 049     | 86      | 1.19  | 2.30      |
| three at the top    | Nerve                   | 049     | 140     | 1.22  | 2.30      |
| three at the top    | Infect                  | 049     | 136     | 1.46  | 2.39      |
| three at the top    | Huntings                | 049     | 140     | 1.61  | 2.30      |
| three at the top    | Cannon Fodder Digi      | 049     | 27      | 1.64  | 2.30      |
| three at the top    | Drums 44                | 049     | 96      | 1.76  | 2.30      |
| three at the top    | Beach Party 1988 tune 3 | 059     | 137     | 1.43  | 2.39      |
| three at the top    | Compotune               | 069     | 36      | 1.43  | 2.39      |
| three at the top    | Total Confusion         | 072     | 28      | 1.41  | 2.39      |
| three at the top    | Kool Gang               | 077     | 55      | 1.39  | 2.39      |
| three at $FF        | Oxygene                 | 053     | 39      | 0.21  | 0.17      |

- The bottom holds: one voice takes 0.30 to 0.37 away, three take 0.83. Zero at about
  1540, as in the section above.
- Corrected: the top is not one level. Eight base-run tunes with the same writes (three
  voices, pulse at width 0, gate on) give 1.07 to 1.76; Huntings, Amiga Mix and Nerve
  have the same player and the same setup, cycle for cycle, and give 1.61, 1.15 and 1.22.
  The section above saw four later-release tunes agree at 1.4 and read it as a ceiling.
  There is none to model: whatever sets the level at the top is not in the writes. The
  comment tags of the files and their dates on the mirror do not separate the two groups.
- Not explained: what differs between those recordings (the chip's state before the tune,
  or the session). Three voices at the top are 2.39 in the model and nowhere on a
  recording.
- The MOS6581R3 recordings of two tunes with the same setup (one voice at the bottom)
  differ by 37 % (0.91 and 1.25 at volume 15), where the R4 ones agree to 0.2 %.
- The CSG8580R5 recordings of the later releases play the idle tunes at -0.98 on this
  scale, the model's 8580 at -0.08. Not looked into.

### Why Dazzler rose: its third voice

Dazzler's rise came from voice 3 alone (zero moved for voice 2 alone: no change), a
triangle with ring and sync (`$17`/`$16`), gated every 100 ms, voice 2's pulse its
source. The zero of that voice alone, swept:

| Zero           | 1000  | 1300  | 1536  | 1800  | 2048  | 2300  | 2600  | 3000  |
|----------------|-------|-------|-------|-------|-------|-------|-------|-------|
| ring as it was | 4.004 | 3.921 | 3.867 | 3.771 | 3.632 | 3.529 | 3.463 | 3.547 |
| ring turned    | 3.183 | 3.090 | 3.066 | 3.140 | 3.217 | 3.348 | 3.470 | 3.517 |

With the ring as it was the voice wants 2600, which is 4094 less 1500: the mirror image.
Turned the other way it wants 1536, the third measurement of the zero that shares
nothing with the other two, and the tune is 0.4 dB closer or more at every zero up to
2048.

### The sense of the ring bit, read off the waveform

The distance does not see a voice's sign, except where two voices are locked in phase.
So the model's waveform was compared with the recording's directly: both band-limited to
100 to 4000 Hz, aligned once, then the correlation in windows of 0.37 s with 30 ms of
play, averaged over 30 s. MOS6581R4 recordings, 23 tunes; the eleven not listed do not
move by more than 0.004 with the ring and 0.03 with the mirror.

| Tune               | As it was | Ring turned | All but the pulse mirrored |
|--------------------|-----------|-------------|----------------------------|
| Mega Apocalypse    | 0.594     | 0.621       | 0.553                      |
| Parallax           | 0.953     | 0.953       | 0.642                      |
| Digi Demo 19       | 0.739     | 0.782       | 0.782                      |
| Commando           | 0.649     | 0.699       | 0.699                      |
| Hawkeye            | 0.673     | 0.681       | 0.681                      |
| Dazzler            | 0.421     | 0.630       | 0.629                      |
| Kentilla           | 0.919     | 0.919       | 0.315                      |
| Liberty Lemmings   | 0.380     | 0.651       | 0.527                      |
| Bionic Commando    | 0.508     | 0.523       | 0.571                      |
| Delta Run          | 0.238     | 0.382       | 0.384                      |
| Noisy Pillars 2015 | 0.383     | 0.407       | 0.357                      |
| Up the Ante Guys   | 0.241     | 0.239       | 0.476                      |

- Turning the ring raises or leaves every tune. None falls by more than 0.002.
- Mirroring everything but the pulse is ruled out: Parallax and Kentilla collapse. So
  the sawtooth, the triangle and the pulse stand the right way to each other, and the
  ring-modulated triangle alone was upside down.
- Open: Up the Ante Guys and Bionic Commando gain from the mirror and not from the ring.
  Something else in those two is the wrong way up. Not looked into.
- The CSG8580R5 recordings, full band, seven tunes: Dazzler
  0.29 to 0.57 (better in 263 windows of 312, worse in 27), Digi Demo 19 better in 74 and
  worse in none, Commando 38 and 1, Mega Apocalypse 59 and 24, Hawkeye and CiaTno level,
  Bionic Commando worse in 178 and better in 65.
- The drum voice of three tunes averaged over its notes (139, 160 and 90 of them), the
  model's average against the recording's, before and after this change:

| Tune and chip            | 30 to 400 Hz | 400 to 4000 Hz |
|--------------------------|--------------|----------------|
| Dazzler, 6581            | 0.28 to 0.47 | 0.09 to 0.37   |
| Dazzler, 8580            | 0.40 to 0.66 | 0.14 to 0.36   |
| Delta Run, 6581          | 0.58 to 0.35 | 0.16 to 0.34   |
| Delta Run, 8580          | 0.56 to 0.64 | 0.14 to 0.39   |
| Noisy Pillars 2015, 6581 | 0.59 to 0.60 | 0.55 to 0.70   |
| Noisy Pillars 2015, 8580 | 0.72 to 0.73 | 0.60 to 0.59   |

- Published descriptions of the chip (block level; no statement from the die was found)
  say the triangle is turned over while the source's top bit is set. The recordings of
  both chips say the opposite. INFERRED: the logic taps the inverse of that bit.
- Tried and dropped: hard sync on the falling edge of the source's top bit instead.
  Delta falls by 0.43 dB, Dazzler by 0.10, and Digi Demo 19, Commando and RoboCop 3 rise
  by 0.14 to 0.15 each.

### The level kept when a ring-modulated triangle is switched off

Noisy Pillars 2015 and Delta Run switch voice 3 from `$17`/`$16` to `$08` under an open
envelope, 90 and 160 times in 30 s, with the source already under its test bit. With the
ring turned, the level the DAC keeps there is the turned-over one, and both tunes get
worse: 2.452 to 2.983 and 2.557 to 4.738 dB on the 8580 recordings, the second with its
alignment lost. Keeping the plain triangle's level instead: 2.825 and 3.270. The same
from another rule, a source under its test bit turning nothing over: 2.833 and 3.282.
The first is kept, since it costs nothing in the cycle. PROVISIONAL: two tunes, and
neither rule brings them back to where they were.

### Before and after

The gate set:

| Tune            | 6581 before | 6581 after | 8580 before | 8580 after |
|-----------------|-------------|------------|-------------|------------|
| Delta           | 5.420       | 5.346      | 2.247       | 2.247      |
| Hawkeye         | 2.594       | 2.579      | 2.373       | 2.371      |
| Commando        | 2.693       | 2.581      | 2.538       | 2.507      |
| Kentilla        | 1.987       | 1.960      | 1.325       | 1.325      |
| Bionic Commando | 3.572       | 3.543      | 2.889       | 3.058      |
| Cybernoid II    | 2.549       | 2.579      | 2.293       | 2.296      |
| RoboCop 3       | 3.570       | 3.585      | 3.904       | 3.898      |
| mean            | 3.198       | 3.168      | 2.510       | 2.529      |

Nineteen tunes: the site's ten, the seven above, Parallax and Turbo Outrun.

| Tune               | 6581 before | 6581 after | 8580 before | 8580 after |
|--------------------|-------------|------------|-------------|------------|
| Digi Freaks Digi   | 3.478       | 3.454      | 3.219       | 3.219      |
| CiaTno             | 3.008       | 3.054      | 2.777       | 2.887      |
| Savage             | 1.832       | 1.686      | 2.177       | 2.177      |
| Combat School      | 4.523       | 4.465      | 3.782       | 3.782      |
| Dazzler            | 3.632       | 3.103      | 2.919       | 2.705      |
| Digi Demo 19       | 2.707       | 2.530      | 2.304       | 2.111      |
| 2000 A.D.          | 2.270       | 2.257      | 2.076       | 2.076      |
| Mega Apocalypse    | 4.332       | 4.318      | 4.383       | 4.344      |
| Stairway to Heaven | 4.012       | 4.026      | 3.674       | 3.674      |
| William Wobbler    | 4.744       | 4.739      | 4.134       | 4.134      |
| Delta              | 5.420       | 5.346      | 2.247       | 2.247      |
| Hawkeye            | 2.594       | 2.579      | 2.373       | 2.371      |
| Commando           | 2.693       | 2.581      | 2.538       | 2.507      |
| Kentilla           | 1.987       | 1.960      | 1.325       | 1.325      |
| Bionic Commando    | 3.572       | 3.543      | 2.889       | 3.058      |
| Cybernoid II       | 2.549       | 2.579      | 2.293       | 2.296      |
| RoboCop 3          | 3.570       | 3.585      | 3.904       | 3.898      |
| Parallax           | 4.162       | 3.462      | 3.566       | 3.566      |
| Turbo Outrun       | 2.835       | 2.719      | 3.601       | 3.601      |
| mean               | 3.364       | 3.262      | 2.957       | 2.946      |

Sixteen tunes of the FLAC set (FLAC recordings):

| Tune                      | 6581 before | 6581 after | 8580 before | 8580 after |
|---------------------------|-------------|------------|-------------|------------|
| Switchblade               | 2.441       | 2.380      | 2.208       | 2.208      |
| Cauldron II Remix         | 5.053       | 4.979      | 3.592       | 3.541      |
| Suntan Flower             | 2.397       | 2.423      | 2.212       | 2.212      |
| Noisy Pillars 2015        | 2.711       | 2.796      | 2.452       | 2.825      |
| TND Intro 2020            | 6.609       | 6.662      | 2.032       | 2.032      |
| Funny Song                | 6.361       | 6.316      | 4.925       | 4.925      |
| You Dont Get to Rush This | 4.541       | 4.549      | 3.753       | 3.753      |
| Dramatic Pixels           | 3.821       | 4.394      | 3.711       | 3.711      |
| Medieval Party            | 3.758       | 3.753      | 3.442       | 3.442      |
| Garrys Glittering Saliva  | 4.391       | 4.276      | 4.029       | 3.843      |
| Up the Ante Guys          | 3.717       | 3.557      | 3.770       | 3.511      |
| Follow That Storm         | 9.322       | 9.310      | 5.607       | 5.607      |
| Liberty Lemmings          | 3.352       | 2.759      | 3.251       | 2.666      |
| Delta Run                 | 3.313       | 7.504      | 2.557       | 3.270      |
| Inspector Ironbeard       | 2.288       | 1.923      | 1.550       | 1.308      |
| DOG                       | 5.980       | 5.929      | 3.269       | 3.084      |
| mean                      | 4.378       | 4.594      | 3.272       | 3.246      |

- Falls: Parallax by 0.70, Liberty Lemmings by 0.59 on both chips, Dazzler by 0.53 and
  0.21, Inspector Ironbeard by 0.37 and 0.24, Up the Ante Guys by 0.16 and 0.26, Digi
  Demo 19 by 0.18 and 0.19, Savage by 0.15.
- Rises, the gate not kept on these (the change is kept with them, decided 2026-12-30;
  Delta Run is the next to diagnose): Delta Run (below), Noisy Pillars 2015 by 0.09 and
  0.37, Bionic Commando by 0.17 on the 8580 (it falls by 0.03 on the 6581), CiaTno by
  0.05 and 0.11, TND Intro 2020 by 0.05, Cybernoid II by 0.03, Suntan Flower by 0.03,
  RoboCop 3 and Stairway to Heaven by 0.01.
- Corrected by the next section but one ("Two lines beside the distance"): at the lag
  of the run before, Delta Run on the 6581 is 3.801 dB and Dramatic Pixels 3.804, and
  Delta Run's waveform is not closer on the whole mix.
- Delta Run on the 6581 is not a measurement after the change: the harness loses the
  alignment (lag +14.8 s, envelope r under the threshold; before: lag -0.05 s, r 0.52).
  On the 8580 the lag holds and the distance rises by 0.71 dB, r 0.70 to 0.62, while
  the waveform of its drum voice comes closer in both bands. On the 6581 that waveform
  comes closer above 400 Hz and moves away below. Not explained. The tune's drum is the
  same kind of voice as Dazzler's.
- Dramatic Pixels on the 6581: the lag moves from -0.80 s to +0.64 s (a tune that
  repeats; r 0.83 to 0.85), so 3.821 and 4.394 are not the same stretch. It has no ring
  modulation: the zero and the volume steps moved it.
- INFERRED: Bionic Commando's ring-modulated voice sounds against two voices through
  the band-pass and high-pass taps, and the two chips disagree about its sign (the 6581
  recording's waveform correlation rises with the turn, the 8580's falls). The sign of
  those taps against the direct path on the 8580 is the suspect. Not looked into.

### Checks

- `cargo test --release --workspace`: 433 pass (four new: the volume steps, a held voice
  and the level it moves, the display output without the pedestal, the plain triangle
  kept at switch-off).
- `core_probe golden`: 56 of 80 lines differ. The 24 that are the same are 8580 renders
  of fixtures with no ring modulation.
- `core_probe bench`: every row within 0.25 ns of the build before, most within 0.1.
- The zero for the direct voices alone or the routed ones alone was tried too: the
  routed ones alone raise six tunes by 0.01 to 0.04 dB, the two together come out the
  same on the mean as the direct ones alone (3.262 and 3.261). One zero is kept.
- Zeros of 1440, 1536 and 1640 with the rest: 3.264, 3.262, 3.264.

## Two lines beside the distance: the waveform and a pinned lag (2026-12-30)

No chip change, no change to the distance or to `Cfg::soasc()`: stick v3 stands. Added
to `soasc_compare` and the harness because the ring bit's sense had been wrong since the
start without the distance showing it, and because a lag that moves had four times made
a before and an after not comparable.

- `waveform(model, ref)`: the correlation of the two waveforms (`specmetric::wave_match`),
  100 to 4000 Hz, windows of 0.37 s, two numbers: each window free to sit 30 ms off one
  fitted line of lag against time, and every window held to that line. The same for the
  cross pair.
- `lag:` and, with `PIN=` naming an earlier run's output, `pinned lag ...` lines: the
  model scored at that run's lag as well as its own (`Cfg::distance_at`).

Checked on the joint fit: the build before it (commit `2f5823a`) against the build
after, 19 tunes (MP3) and the 16 of the FLAC set, both models, the after runs pinned to
the before runs' lags. The distances are the recorded ones to the digit on all 70, and
a run pinned to its own lag gives its own distance. The rows that moved (waveform by
0.02 or more free, 0.03 on the line, or a lag that moved):

| Tune                     | Model | Distance before | After          | Waveform, free | Held to the line | Cross pair |
|--------------------------|-------|-----------------|----------------|----------------|------------------|------------|
| Dazzler                  | 6581  | 3.632           | 3.103          | 0.41 to 0.63   | 0.23 to 0.25     | 0.86, 0.86 |
| Digi Demo 19             | 6581  | 2.707           | 2.530          | 0.79 to 0.86   | 0.78 to 0.86     | 0.90, 0.90 |
| Mega Apocalypse          | 6581  | 4.332           | 4.318          | 0.59 to 0.63   | 0.25 to 0.26     | 0.88, 0.88 |
| Commando                 | 6581  | 2.693           | 2.581          | 0.68 to 0.73   | 0.64 to 0.72     | 0.83, 0.83 |
| Dazzler                  | 8580  | 2.919           | 2.705          | 0.37 to 0.58   | 0.22 to 0.20     | 0.86, 0.86 |
| Digi Demo 19             | 8580  | 2.304           | 2.111          | 0.89 to 0.96   | 0.89 to 0.96     | 0.90, 0.90 |
| Mega Apocalypse          | 8580  | 4.383           | 4.344          | 0.59 to 0.63   | 0.25 to 0.26     | 0.88, 0.88 |
| Commando                 | 8580  | 2.538           | 2.507          | 0.69 to 0.73   | 0.64 to 0.73     | 0.83, 0.83 |
| Bionic Commando          | 8580  | 2.889           | 3.058          | 0.57 to 0.48   | 0.51 to 0.39     | 0.48, 0.32 |
| Noisy Pillars 2015       | 6581  | 2.711           | 2.796          | 0.41 to 0.44   | 0.28 to 0.31     | 0.89, 0.89 |
| Dramatic Pixels          | 6581  | 3.821           | 3.804 (pinned) | 0.60 to 0.60   | 0.60 to 0.60     | 0.68, 0.68 |
| Liberty Lemmings         | 6581  | 3.352           | 2.759          | 0.41 to 0.67   | 0.34 to 0.66     | 0.93, 0.93 |
| Delta Run                | 6581  | 3.313           | 3.801 (pinned) | 0.40 to 0.39   | 0.29 to 0.22     | 0.62, 0.57 |
| DOG                      | 6581  | 5.980           | 5.929          | 0.50 to 0.53   | 0.41 to 0.46     | 0.58, 0.56 |
| Garrys Glittering Saliva | 8580  | 4.029           | 3.843          | 0.42 to 0.51   | 0.30 to 0.40     | 0.31, 0.13 |
| Up the Ante Guys         | 8580  | 3.770           | 3.511          | 0.53 to 0.57   | 0.40 to 0.40     | 0.41, 0.33 |
| Liberty Lemmings         | 8580  | 3.251           | 2.666          | 0.39 to 0.61   | 0.31 to 0.60     | 0.93, 0.93 |
| Delta Run                | 8580  | 2.557           | 3.270          | 0.36 to 0.34   | 0.25 to 0.18     | 0.87, 0.87 |
| DOG                      | 8580  | 3.269           | 3.084          | 0.78 to 0.85   | 0.71 to 0.80     | 0.58, 0.56 |

What it says about the joint fit:

- The free number shows the ring bit's sense where the distance alone did not settle it:
  Dazzler 0.41 to 0.63 and 0.37 to 0.58, Liberty Lemmings 0.41 to 0.67 and 0.39 to 0.61.
  These are the scratch measurement's numbers of that section again.
- Corrected: Dramatic Pixels on the 6581 did not get worse. At the lag of the run before
  it is 3.804 against 3.821; the 4.394 recorded was another stretch of the tune.
- Corrected: Delta Run on the 6581 is 3.801 at the lag of the run before, a rise of 0.49
  dB, not the 7.504 of a lost alignment. And its waveform does not come closer on the
  whole mix, on either chip: free 0.40 to 0.39 and 0.36 to 0.34, on the line 0.29 to 0.22
  and 0.25 to 0.18. The joint fit's reading of its drum voice (an average over the
  voice's notes, closer in most bands) does not carry to the mix. Delta Run is worse
  after the change by both measures, on both chips. Cause not found.
- Bionic Commando on the 8580 is worse by both measures too: 2.889 to 3.058 dB, free
  0.57 to 0.48.
- Noisy Pillars 2015 and CiaTno rise in distance with the waveform level or a little
  better: nothing to read from the line there.

What the line-held number shows that was not known:

- On 20 of the 70 pairs the model's line-held number is 0.3 or more under what the two
  real chips' recordings reach against each other. The largest:

| Tune               | Model | Free | Line | Cross pair, free | Cross pair, line |
|--------------------|-------|------|------|------------------|------------------|
| William Wobbler    | 8580  | 0.57 | 0.23 | 0.94             | 0.94             |
| Delta Run          | 8580  | 0.34 | 0.18 | 0.87             | 0.87             |
| William Wobbler    | 6581  | 0.58 | 0.26 | 0.94             | 0.94             |
| Dazzler            | 8580  | 0.58 | 0.20 | 0.86             | 0.86             |
| Noisy Pillars 2015 | 8580  | 0.40 | 0.25 | 0.89             | 0.89             |
| Mega Apocalypse    | 6581  | 0.63 | 0.26 | 0.88             | 0.88             |
| Mega Apocalypse    | 8580  | 0.63 | 0.26 | 0.88             | 0.88             |
| Dazzler            | 6581  | 0.63 | 0.25 | 0.86             | 0.86             |
| Noisy Pillars 2015 | 6581  | 0.44 | 0.31 | 0.89             | 0.89             |
| Suntan Flower      | 8580  | 0.42 | 0.17 | 0.70             | 0.68             |
| Follow That Storm  | 6581  | 0.26 | 0.13 | 0.63             | 0.62             |
| Delta              | 8580  | 0.33 | 0.29 | 0.78             | 0.77             |
| Medieval Party     | 8580  | 0.59 | 0.51 | 0.94             | 0.94             |
| Medieval Party     | 6581  | 0.60 | 0.56 | 0.94             | 0.94             |
| Hawkeye            | 6581  | 0.69 | 0.55 | 0.90             | 0.90             |
| Delta Run          | 6581  | 0.39 | 0.22 | 0.62             | 0.57             |
| Delta              | 6581  | 0.47 | 0.43 | 0.79             | 0.78             |
| Hawkeye            | 8580  | 0.67 | 0.56 | 0.90             | 0.90             |
| Liberty Lemmings   | 8580  | 0.61 | 0.60 | 0.93             | 0.93             |
| Suntan Flower      | 6581  | 0.55 | 0.38 | 0.70             | 0.68             |

- Tested in the next section and found wrong for the tunes it was drawn from: the
  cause was the filter's sign, changed there.
- Two real machines hold the same waveform sample for sample for 30 s; the model holds
  the notes and not the phases. INFERRED, not tested: the phase an oscillator has when
  a tune does not reset it comes from the exact cycles of its frequency writes, and the
  player's cycles within a frame are not a real machine's (the player models no cycles
  stolen by the video chip). A fault of timing, not of the chip, and one the distance
  cannot see at all. Four tunes do reach the cross pair's number (Kentilla 0.97,
  Parallax 0.99, Switchblade 0.95, Inspector Ironbeard 0.99); what they do differently
  is not looked into.
- This is why the free number is the one to follow across a chip change, and why
  neither is a score: see "Beside the score" in
  [architecture-validation.md](architecture-validation.md).

## The filter's sign: the timing guess tested and found wrong (2026-12-30)

Chip change, both models: the low-pass and high-pass taps come out inverted, the
band-pass not (`Filter::clock_biased`), and the 8580 gets the routed voices' DC share
the 6581 had (`VOICE_DC_SHARE_8580`). Stick v3, 30 s, the 19 tunes (MP3) and the 16 of
the FLAC set, both models, the run after pinned to the lag of the run before (`PIN=`).

It began as a test of the guess in the section before: that the model's waveform falls
short of the cross pair's because the player's write cycles are not a real machine's.
The guess is wrong. On Dazzler (6581 model against the R4 recording, line-held 0.247):

- A constant offset on each oscillator's accumulator before the tune: no effect at any
  of 32 values on any voice. The tune resets its oscillators with the test bit.
- Cycles stolen by the video chip on its 25 bad lines, for every raster line the play
  call could start on: 0.239 to 0.247. Nothing.
- Voices 2 and 3 moved in time against voice 1, -20,000 to +20,000 cycles: the curve
  has its lowest point at no shift (0.25), sits at 0.55 where the voices no longer
  meet, and is the same on both sides. That is a sign, not a delay: where the model's
  voices line up with the recording's, one of them cancels.
- The model inverted as a whole: 0.53.
- Dazzler routes voice 1 through the low-pass (`$17` `$F1`, `$18` `$1F`) and plays the
  other two past the filter. With the filter's output negated: 0.914, above the cross
  pair's 0.835.

So the filter's output was upside down against the voices that go past it. In the
circuit each integrator inverts, which leaves the low-pass and high-pass taps inverted
against the input and the band-pass not; the model's loop is the textbook one and had
all three the right way up. No mode's magnitude response changes with the signs, which
is why no transfer measurement and no distance on a tune of filtered voices alone ever
showed it.

Three choices were measured before the change was made:

| Choice                                             | 6581 dB | 6581 line | 8580 dB | 8580 line |
|----------------------------------------------------|---------|-----------|---------|-----------|
| as it was                                          | 3.871   | 0.517     | 3.083   | 0.545     |
| all three taps negated                             | 3.785   | 0.640     | 2.860   | 0.711     |
| LP and HP negated, the DC share handed back as was | 3.775   | 0.677     | 2.796   | 0.755     |
| LP and HP negated, the DC share turned with them   | 3.753   | 0.714     | 2.796   | 0.755     |
| the same, and the 8580 given the share (kept)      | 3.753   | 0.714     | 2.786   | 0.786     |

Means of 35, the distance at the pinned lag, the waveform held to one line.

- The band-pass keeps its sign: with it negated too, Cybernoid II, Cauldron II Remix,
  Suntan Flower, Up the Ante Guys, DOG and Garrys Glittering Saliva (8580) correlate
  lower.
- The routed voices' DC share (`VOICE_DC_SHARE_6581`) goes into the filter with the
  voices' own sign, so the inverted low-pass hands it back turned over. Handed back the
  way it went, the volume-register samples of Savage and Turbo Outrun were upside down
  against the recording: line 0.30 and 0.34. Turned with the tap: 0.99 and 0.90. With
  three voices routed under the low-pass the volume DC is its own size the other way
  up, so the samples keep their level.
- The 8580 does the same with its small volume DC. It had no share (the recording that
  gave the 6581's has no step to scale against). With the 6581's third taken over:
  Savage's line 0.30 to 0.98, Turbo Outrun's 0.21 to 0.61 and its distance back from
  3.867 to 3.598 (before the change: 3.601), To Be on Top 5.524 to 3.433 dB. PROVISIONAL
  in its size: with three voices routed any size turns the DC over, and only To Be on
  Top speaks for a third.
- The step is real: where the tune first routes its voices the 6581 model now swings
  6.2 times its RMS on Turbo Outrun and the recording 5.5 (largest excursions -6.7 and
  +5.0 against -6.5 and +4.3).
- The leaks (`notch_leak`, `lp_leak`) turn with the low-pass tap, so the low-pass,
  high-pass and notch modes are what they were, to the bit, negated. PROVISIONAL: the
  notch leak's sign against the band-pass tap, which shows only with all three taps on.

Rows that move, before and after the whole change:

| Tune                      | Model | dB before | dB after | at its own lag | Line before | Line after | Cross pair |
|---------------------------|-------|-----------|----------|----------------|-------------|------------|------------|
| Bionic Commando           | 6581  | 3.543     | 3.532    |                | 0.30        | 0.31       | 0.32       |
| Cauldron II Remix         | 6581  | 4.979     | 4.816    |                | 0.27        | 0.76       | 0.37       |
| CiaTno                    | 6581  | 3.054     | 2.897    |                | 0.53        | 0.70       | 0.45       |
| Cybernoid II              | 6581  | 2.579     | 2.354    |                | 0.66        | 0.93       | 0.66       |
| Dazzler                   | 6581  | 3.103     | 2.690    |                | 0.25        | 0.91       | 0.86       |
| Delta                     | 6581  | 5.346     | 5.202    | 4.541          | 0.43        | 0.61       | 0.78       |
| Delta Run                 | 6581  | 7.504     | 7.406    | 3.172          | 0.07        | 0.07       | 0.57       |
| DOG                       | 6581  | 5.929     | 5.920    |                | 0.46        | 0.60       | 0.56       |
| Follow That Storm         | 6581  | 9.310     | 9.259    | 2.731          | 0.13        | 0.21       | 0.62       |
| Funny Song                | 6581  | 6.316     | 6.327    | 4.040          | 0.48        | 0.96       | 0.73       |
| Garrys Glittering Saliva  | 6581  | 4.276     | 4.234    |                | 0.30        | 0.17       | 0.13       |
| Hawkeye                   | 6581  | 2.579     | 2.502    |                | 0.55        | 0.85       | 0.90       |
| Liberty Lemmings          | 6581  | 2.759     | 2.111    |                | 0.66        | 0.93       | 0.93       |
| Medieval Party            | 6581  | 3.753     | 3.207    |                | 0.56        | 0.95       | 0.94       |
| Noisy Pillars 2015        | 6581  | 2.796     | 2.132    |                | 0.31        | 0.94       | 0.89       |
| RoboCop 3                 | 6581  | 3.585     | 3.574    |                | 0.39        | 0.68       | 0.53       |
| Savage                    | 6581  | 1.686     | 1.674    |                | 0.30        | 0.99       | 0.30       |
| Suntan Flower             | 6581  | 2.423     | 2.449    |                | 0.38        | 0.93       | 0.68       |
| TND Intro 2020            | 6581  | 6.662     | 6.671    |                | 0.60        | 0.65       | 0.71       |
| Turbo Outrun              | 6581  | 2.719     | 2.753    |                | 0.33        | 0.90       | 0.25       |
| Up the Ante Guys          | 6581  | 3.557     | 3.033    |                | 0.31        | 0.87       | 0.33       |
| William Wobbler           | 6581  | 4.739     | 4.746    |                | 0.26        | 0.27       | 0.94       |
| You Dont Get to Rush This | 6581  | 4.549     | 4.122    |                | 0.66        | 0.87       | 0.54       |
| Cauldron II Remix         | 8580  | 3.541     | 2.848    |                | 0.40        | 0.77       | 0.37       |
| CiaTno                    | 8580  | 2.887     | 2.694    |                | 0.31        | 0.42       | 0.45       |
| Cybernoid II              | 8580  | 2.296     | 1.276    |                | 0.43        | 0.99       | 0.66       |
| Dazzler                   | 8580  | 2.705     | 2.099    |                | 0.20        | 0.95       | 0.86       |
| Delta                     | 8580  | 2.247     | 1.200    |                | 0.29        | 1.00       | 0.77       |
| Delta Run                 | 8580  | 3.270     | 2.263    |                | 0.18        | 0.91       | 0.87       |
| DOG                       | 8580  | 3.084     | 2.980    |                | 0.80        | 0.93       | 0.56       |
| Follow That Storm         | 8580  | 5.607     | 5.681    | 1.556          | 0.16        | 0.15       | 0.30       |
| Funny Song                | 8580  | 4.925     | 4.857    | 5.717          | 0.81        | 0.93       | 0.73       |
| Garrys Glittering Saliva  | 8580  | 3.843     | 3.332    |                | 0.40        | 0.80       | 0.13       |
| Hawkeye                   | 8580  | 2.371     | 2.316    |                | 0.56        | 0.86       | 0.90       |
| Liberty Lemmings          | 8580  | 2.666     | 1.948    |                | 0.60        | 0.94       | 0.93       |
| Medieval Party            | 8580  | 3.442     | 2.618    |                | 0.51        | 0.97       | 0.94       |
| Noisy Pillars 2015        | 8580  | 2.825     | 1.676    |                | 0.25        | 0.98       | 0.89       |
| RoboCop 3                 | 8580  | 3.898     | 3.861    |                | 0.51        | 0.77       | 0.53       |
| Savage                    | 8580  | 2.177     | 2.172    |                | 0.30        | 0.98       | 0.30       |
| Suntan Flower             | 8580  | 2.212     | 1.359    |                | 0.17        | 0.97       | 0.68       |
| TND Intro 2020            | 8580  | 2.032     | 1.027    |                | 0.59        | 0.98       | 0.66       |
| Turbo Outrun              | 8580  | 3.601     | 3.598    |                | 0.22        | 0.61       | 0.25       |
| Up the Ante Guys          | 8580  | 3.511     | 3.231    |                | 0.40        | 0.60       | 0.33       |
| William Wobbler           | 8580  | 4.134     | 4.109    |                | 0.23        | 0.26       | 0.94       |
| You Dont Get to Rush This | 8580  | 3.753     | 3.485    |                | 0.84        | 0.85       | 0.54       |

- 37 distances fall, 6 rise, 27 stay (within 0.005 dB). The rises: Follow That Storm
  0.074 (8580) at the pinned lag, where its own alignment now gives 1.556; Turbo Outrun
  0.034, Suntan Flower 0.026, Funny Song 0.011, TND Intro 2020 0.009 and William
  Wobbler 0.007 (6581). The line-held waveform rises by more than 0.02 on 39 pairs and
  falls on one (Garrys Glittering Saliva on the 6581, 0.30 to 0.17; its distance falls).
- Four tunes' own alignment moves, each to where the waveform agrees: Delta (6581) to
  4.541, Funny Song (6581) to 4.040, Follow That Storm to 2.731 and 1.556, Delta Run
  (6581) to 3.172 and from MISMATCH to MATCH. Funny Song on the 8580 moves the other
  way, to 5.717, with a better waveform at the pinned lag: the distance's alignment
  again, not the chip.
- Delta Run's rise in the joint fit was this: its ring-modulated voice plays past the
  filter against filtered voices, and with the ring bit's sense wrong the two faults
  cancelled. Now 2.263 on the 8580 (before the joint fit 2.557), line 0.18 to 0.91; on
  the 6581 3.172 at the lag from before the joint fit (3.313 then).
- Bionic Commando on the 8580 does not move (3.057, line 0.39): its fault is another.
- Still far under their cross pairs on the line and not moved: William Wobbler (0.27
  against 0.94) and Mega Apocalypse (0.26 against 0.88). Not looked into; the timing
  guess is ruled out for the tunes above, not for these two.

The manifest's sample tunes that are not among the 35, the same way:

| Tune                | Model | dB before | dB after | Line before | Line after |
|---------------------|-------|-----------|----------|-------------|------------|
| Myth                | 6581  | 3.835     | 3.800    | 0.59        | 0.70       |
| Myth                | 8580  | 4.490     | 4.008    | 0.57        | 0.86       |
| Great Giana Sisters | 6581  | 3.772     | 3.660    | 0.40        | 0.40       |
| Great Giana Sisters | 8580  | 4.438     | 3.310    | 0.22        | 0.29       |
| To Be on Top        | 6581  | 2.776     | 2.625    | 0.83        | 0.66       |
| To Be on Top        | 8580  | 5.676     | 3.433    | 0.51        | 0.51       |
| Arkanoid            | 6581  | 2.856     | 2.856    | 0.80        | 0.80       |
| Arkanoid            | 8580  | 2.425     | 2.425    | 0.91        | 0.91       |
| Rawsynth            | 6581  | 1.201     | 1.201    | 1.00        | 1.00       |
| Rawsynth            | 8580  | 0.512     | 0.512    | 1.00        | 1.00       |

- To Be on Top's line falls on the 6581 (0.83 to 0.66) while its distance falls; Great
  Giana Sisters scored 3.463 on the 6581 with the share handed back as it was. Both
  route one or two voices under samples, where the share's size decides the level and a
  third is not measured. Open.
- Beyond Castle Wolfenstein has too little sound in 30 s to align, before and after.

Checks: 437 tests pass (the drawn curve `FilterParams::response` follows the taps; a
new test holds the three signs; the routed-share test now expects the DC turned over
and a step on the 8580; one test of the grain lab compared a zero by its sign bit).
`core_probe golden`: the 40 lines of the chip, the runner and the fixtures with a
filter change, the 40 of the fixtures without one do not. `core_probe bench`: the
filtered cycle costs what it did (12.6 and 10.0 ns). The site's wasm from Node: the
three demo tunes and Savage render finite and the same twice, and differ from the
committed build.

The site's ten: Savage 1.67 and 2.17, CiaTno 2.90 and 2.69, Dazzler 2.69 and 2.10,
William Wobbler 4.75 and 4.11; the other six do not move. 6581 mean of ten 3.3 dB.

## Cross-platform cycle pass (2027-01-01)

A second pass over `sid-core` using only portable, safe Rust (no architecture-specific
intrinsics, no `unsafe`), holding output bit for bit (`core_probe golden`: all 80 lines
identical; `./scripts/verify-wasm.sh`: all 20 cases identical).

What changed:

- `filter.rs`: moved coefficient caching (`w`, `damp`, `fc_f64`) and tap-mode encoding
  (`tap_mode`, skipping the dead `0.0 * hp` multiply on 8580 LP) to register writes via
  `Filter::clock_cached`; reused `a2 * xn * xn` in input distortion (multiplying by `-0.5`
  changes only sign and exponent); cached the active 128-step `fc_mod` knot interval in
  `FcSeg` so 6581 filtered cycles skip the clamp, float-to-int cast and `w_lines` lookup
  while `x` stays inside the interval.
- `oscillator.rs`: left-aligned the 24-bit accumulator into bits `31..8` (`freq_step`,
  `pw_thresh`) so wraparound needs no mask, pulse needs no shift and triangle MSB is bit 31;
  pre-encoded `wave_mode` on `set_ctrl`/`load` (splitting plain vs ring triangle and
  test-forced pulse, skipping redundant `wave_out` write on mode 0); outlined `tick_all_noise`
  as `#[cold] #[inline(never)]`; deduplicated per-model combined tables into one
  `&'static WaveTables`.
- `chip.rs`: moved envelope sync before oscillators and split it to `&mut self.env` alone
  so `update_output_from` returns `wave_out` straight to the mixer in registers; narrowed
  the mixer (`voice_zero`, `direct_sel`, `routed_sel`, sums) from `i64` to `i32`; loaded
  snapshots directly via `Sid::load_with_clock`.
- `envelope.rs`: closed-form O(1) `advance` for settled envelopes and raised
  `SETTLED_STRIDE` from `1024` to `1 << 30`, eliminating settled wakeups and halving
  snapshot cost.
- `runner.rs`: masked Stage-2 phase `p` to `0..P` to drop table bounds checks.

Nanoseconds for each chip cycle (`core_probe bench` 8M cycles, Intel Core Ultra X7 358H;
wasm32 via `sid_core.wasm` in Node at 48 kHz; before to after):

| What the chip is doing              | native chip alone | native 48 kHz  | wasm32 48 kHz  |
|-------------------------------------|-------------------|----------------|----------------|
| 8580 silent, volume 0               | 5.04 to 3.86      | 6.57 to 5.45   | 9.12 to 7.66   |
| 8580 three saws, no filter          | 5.66 to 4.57      | 7.25 to 6.31   | 10.02 to 8.81  |
| 8580 three pulses, no filter        | 6.13 to 5.01      | 7.81 to 6.79   | 10.70 to 9.21  |
| 8580 three triangles, no filter     | 7.11 to 5.07      | 8.71 to 6.79   | 11.36 to 9.29  |
| 8580 three noises, no filter        | 5.55 to 4.54      | 7.24 to 6.43   | 9.81 to 8.60   |
| 8580 saw pulse tri, filtered LP     | 10.02 to 8.64     | 11.29 to 9.71  | 15.04 to 13.03 |
| 6581 saw pulse tri, filtered LP     | 12.61 to 9.51     | 13.47 to 10.47 | 16.71 to 13.75 |
| 6581 saw filtered, pulse+tri direct | 12.88 to 9.43     | 13.72 to 10.43 | not taken      |
| 8580 sync and ring                  | 6.76 to 5.56      | 8.25 to 7.06   | 11.00 to 9.97  |
| 8580 releasing notes                | 6.23 to 4.86      | 7.75 to 6.60   | 10.58 to 9.08  |

`runner_cost crates/sid-core/fixtures/filter.regstream 5` (% of real time per chip, 4 to
32 chips, before to after):

| Model | 44.1 kHz      | 48 kHz        |
|-------|---------------|---------------|
| 6581  | 1.35 to 0.99  | 1.31 to 0.96  |
| 8580  | 1.06 to 0.92  | 1.04 to 0.89  |

Snapshot cost on the same machine: 112 to 60 ns to take, 116 to 111 ns to restore.
After that (2027-01-01, same machine): a restore no longer computes the filter's
coefficients for zeroed registers before the real ones (`Filter::unsynced`), 117 to
between 99 and 108 ns over two runs.

Tried and not kept in this pass (both exact):

| Change                                                                 | Result                                                               |
|------------------------------------------------------------------------|----------------------------------------------------------------------|
| fused Stage-2 `dot8_pair(w, ra, rb)`                                   | LLVM SLP emitted heavy `shufps` de-interleaving across 8 XMM accumulators |
| division-free `(pos_i, pos_p, pos_ur)` sample clock in `SidRunner::process` | +0.8 to 0.95 ns/cycle native from extra live state across the inner loop |

## Voice 3 off and the DC (2027-01-02)

A published measurement contradicted a rule in `Sid::derive_mix` that no measurement of
ours stood behind: "a voice 3 that is off keeps its DC share".

The source: "The C64 Digi" (Harbron, Hársfalvi, Judd; C=Hacking 20), section "Tests and
results": voltmeter readings at the audio output of one 6581 R1. Not emulator source.

| Registers                                   | Reading | Against volume 0 (5.43 V) | The model                        |
|---------------------------------------------|---------|---------------------------|----------------------------------|
| `$D418=$0F`                                 | 6.15 V  | +0.72 V                   | the volume DC                    |
| `$D417=$0F`, `$D418=$0F` (no filter output) | 5.39 V  | -0.04 V                   | 0                                |
| one voice direct, two routed, no output     | 5.69 V  | +0.26 V, 36% of 0.72      | a third (`VOICE_DC_SHARE_6581`)  |
| `$D417=$01`, `$D418=$9F`                    | 5.41 V  | -0.02 V                   | was a third; now 0               |

The article also states that the filter inverts and that a routing change under an open
filter output clicks by twice the voice's DC: the tap signs and the routed share of
2026-12-30, from a source those were not fitted on.

The last row is voice 1 through the low-pass, voice 3 off, volume 15. Voice 2's share
and voice 1's inverted share cancel; the reading leaves nothing for voice 3. The model
kept voice 3's share and stood a third of the volume DC off.

The change: on the 6581, voice 3 off and not routed takes its share out of the mix
(`VOICE_3_OFF_CUTS_DC_6581` in `chip.rs`). A voice muted by the host keeps its share.

Checked on a recording. Of the cached traces of every tune fetched, one holds voice 3
off past the filter with the volume up: Hawkeye, from its start to 15.32 s, where it
routes voice 3 and clears the bit in one frame (`$17=$F4`, `$18=$1F`). The step there,
2 to 40 Hz, model and recording aligned on that second and matched in level, in units
of the 100 to 2000 Hz RMS of the stretch:

| Chip | Recording's peak | Model, share kept | Model, share cut |
|------|------------------|-------------------|------------------|
| 6581 | -0.76            | -2.26             | -1.26            |
| 8580 | +0.18            | +0.10             | +0.02            |

The 6581's step is nearer with the share cut, and still 1.7 times the recording's: open
(the share's size on an R4, the filter's settling at that cutoff, or the capture
chain's corner; not looked into). The 8580's recording is nearer to the share kept, so
the 8580 is left as it was. PROVISIONAL there: one small step on one tune.

Harness, stick v3, 30 s, Hawkeye, pinned to the lag before: 6581 distance 2.502 to
2.498 dB, waveform 0.863 (0.853 held to one line) both times; 8580 unchanged to the
last digit. No other tune in the set can move: none has the bit set past the filter.
`core_probe golden` is the same text before and after (no fixture sets it either),
`./scripts/verify-wasm.sh` agrees on its 20 cases.

Two more of the article's readings, recorded and not acted on:

- One voice direct with its envelope open and the waveform DAC held (pulse at zero
  frequency): 5.29 V at `$FFF`, 6.34 V at 0, 5.70 V with the envelope closed. The
  closed level sits 61% of the way up the DAC's range, near 2500 of 4095, on that R1.
  `VOICE_ZERO_6581` was fitted on R4 recordings and is lower. Different revisions;
  not a contradiction on its own.
- With no waveform selected the output reads as it does at `$FFF`.

## A grain's bypass without its step (2027-01-02)

Under the shared filter every grain takes its voices out of the chip's own filter at
its first sample (`Slot::begin`). Since the routed voices' DC comes back inverted
through the low-pass (2026-12-30), that write moved the resting level by up to twice
the voices' share, once for every grain, decaying through the grain's attack at the
coupling's 6.5 Hz. Reported from the plugin on a held note: 5 to 40 Hz up 31 dB on the
6581 with three voices routed.

The change: the two writes at the branch are held (`Sid::write_held`): the coupling
state is moved by the difference of `Sid::rest_level` before and after. The tune's own
writes, and the bypass of a write the tune makes later, are as they were.

Measured with `render_grains` (`--bus lp --bus-cutoff 1024 --bus-res 0 --attack 5`,
preset amber-haze, 48 kHz, 6 s, the first half second left out, left channel) on a
scratch trace: one saw held at sustain 15 on voice 1, `$18=$1F`, cutoff 1024,
resonance 0, and `$17` as in the table. Band: RMS of 5 to 40 Hz, dBFS.

| Chip | `$17` | Mean before | Peak before | Band before | Mean after | Peak after | Band after |
|------|-------|-------------|-------------|-------------|------------|------------|------------|
| 6581 | `$00` | -0.0088     | -9.78       | -49.46      | -0.0088    | -9.78      | -49.46     |
| 6581 | `$01` | -0.1066     | -5.98       | -29.08      | -0.0336    | -8.71      | -40.36     |
| 6581 | `$07` | -0.2580     | -2.08       | -20.90      | -0.0336    | -8.71      | -40.36     |
| 8580 | `$00` | -0.0022     | -8.61       | -63.50      | -0.0022    | -8.61      | -63.50     |
| 8580 | `$01` | +0.0033     | -8.79       | -53.74      | -0.0030    | -8.61      | -60.84     |
| 8580 | `$07` | +0.0159     | -9.15       | -44.05      | -0.0030    | -8.61      | -60.84     |

What is left on the 6581 (9 dB over the unrouted case) no longer grows with the number
of routed voices. INFERRED: it is the sounding voice's own offset, a saw's mean above
`VOICE_ZERO_6581` times its envelope, which the low-pass also handed back inverted and
which the held write does not know. Not corrected: it would need each waveform's mean.
Open: whether it matters by ear; the heavier remedy is checkpoints made with the bypass
in force throughout.

The grain parity test (`a_grain_before_its_window_is_the_tune_edited_from_its_first_sample`)
holds a bypassed grain to a whole render that makes the same held writes at the branch.

## Three waveform outliers diagnosed: William Wobbler, Mega Apocalypse, Bionic Commando (2027-01-02)

No chip or player change. All three tunes left open after the joint fit and the filter
sign fix of 2026-12-30 (stick v3, 30 s) turned out to be host/player timing or un-reset
oscillator phase, not chip or filter faults.

### William Wobbler

The worst of the site's ten tunes on the 6581 (ratio 1.395, 4.746 dB; 8580 1.208,
4.109 dB), with line-held waveform 0.265 / 0.258 against 0.939 for the cross pair and
6 to 10 dB bass errors on both chips.

Per-voice correlation and chord spectra on all three real recordings (`CSG8580R5`,
`MOS6581R4`, `MOS6581R3`) show that voices 1 and 3 have no vibrato on the real machines
(257.73 and 324.68 Hz flat in every 20 ms slice), where our trace alternates `$CF60`
vibrato (+2 times high byte every other frame, mean 258.73 and 326.03 Hz). Voice 2,
which turns the same vibrato on at 15.4 s, does vibrate on the recordings (386.2 to
388.8 Hz), shifted by one frame in parity against our trace.

Cause, in `William_Wobbler.sid`'s `init` (`$5FC0..$5FD9`, relocated to `$CB40..$CB59`):
`JSR $CC94` sets the voice pointers and clears `$CE70..$CE88`; then `$CB4D` executes
`CLI` right before a second clear loop over `$CE70..$CE88` (`$CB4E..$CB57`). On a real
C64 PSID driver whose IRQ is already pending under `SEI`, `CLI` immediately runs `play`
call 1 between `$CB4D` and `$CB4E`. That first call reads the opening `05 05 01`
commands for voices 1 and 3 (setting `$CE73 = 1` and `$CE81 = 1`), advances their
pointers past them, and increments the frame toggle `$CE85`. Returning to `$CB4E` then
zeroes `$CE70..$CE88`, permanently clearing the vibrato flags for voices 1 and 3 and
flipping `$CE85`'s parity by one frame while leaving voice 2's later `05 05 01` intact.

Testing that exact trace against the SOASC recordings (stick v3, 30 s):

| Model | Distance before | Distance after | Ratio before | Ratio after | Envelope r       | Line-held waveform | Cross line |
|-------|-----------------|----------------|--------------|-------------|------------------|--------------------|------------|
| 8580  | 4.109 dB        | 2.958 dB       | 1.208        | 0.869       | 0.643 to 0.842   | 0.258 to 0.993     | 0.939      |
| 6581  | 4.746 dB        | 4.110 dB       | 1.395        | 1.208       | 0.630 to 0.877   | 0.265 to 0.937     | 0.939      |

Both chips hit 77 of 77 windows at 0.5 or more. `mos6502` (`ANC #$01`) and `sid-core`
are not at fault. The PSID host is left unchanged: servicing IRQs during `init` is a
capture-driver quirk rather than a PSID requirement.

### Mega Apocalypse

An unfiltered RSID tune (`$17` and `fc` never written) with line-held waveform 0.259
(8580) and 0.257 (6581) against 0.875 for the cross pair, and distance 4.344 / 4.318 dB.

Envelope correlation is 0.956 to 0.995 across 0 to 27 s on a single `+49 ppm` clock
line, and 1 to 22 s band averages agree within 0.13 dB. Tracking voice 2's 587.3 Hz
triangle carrier beat by beat shows zero phase drift during melodic frames (`-20, -19,
-19` samples), followed by a discrete `-10` sample phase jump on each snare hit
(`1.48 s`, `2.80 s`, ...), wrapping 360 degrees every 4.0 s.

Cause: `Mega_Apocalypse.sid` enables the screen (`$D011 = $1B`) and triggers its raster
IRQ at `$D012 = $33` (PAL raster line 51, the first bad line). Voice 2 never resets its
accumulator with the test bit. On snare frames (`fr 76..78`) it switches to `$F0EF` /
`$F5EF` (3.7 kHz), and the write leaving `$F5EF` (`+442` CPU cycles into the IRQ)
crosses bad line 59 while the entry write (`+358` cycles) does not. `rsid.rs` does not
model VIC-II bad-line cycle stealing (~40 to 43 cycles per bad line), so `$F5EF` runs
~43 cycles shorter than on a real C64 (`43 * ($F5EF - $40EF) / 2^24 = 0.12` cycles, or
9 to 10 samples at 587 Hz per snare hit).

Mapping intra-frame write offsets through PAL bad-line cycle stealing (lines 51, 59,
..., 243) removes the 10-sample per-snare jump (`1.0..4.0 s` holds at `-11, -2, -2,
-2` samples) and moves 30 s scores (pinned lag):

| Bad-line steal | 8580 dB | 8580 waveform (line) | 6581 dB | 6581 waveform (line) |
|----------------|---------|----------------------|---------|----------------------|
| none (shipped) | 4.344   | 0.632 (0.259)        | 4.318   | 0.629 (0.257)        |
| 40 cycles      | 4.119   | 0.717 (0.389)        | 4.181   | 0.713 (0.384)        |
| 43 cycles      | 4.236   | 0.625 (0.480)        | 4.255   | 0.622 (0.477)        |

The remaining distance is mostly inherent noise-burst variance (0 to 22 s is 4.008 dB
against cross 3.984 dB, ratio 1.006, across 556 short `$81`/`$80` bursts) plus the
silent pause at 23.5 to 26.5 s where the recording idles at `-54.5 dBFS` against the
borrowed `-68.5 dBFS` floor from Katakis.

### Bionic Commando (8580)

After the 2026-12-30 ring-bit turn, Bionic Commando (8580) rose from 2.889 to 3.057 dB
and its waveform fell from 0.57 (0.51 line) to 0.482 (0.394 line). The 8580 BP/HP tap
signs were suspected.

Splitting voice 2 by waveform against the 8580 recording (40 ms chunks, aligned on
voice 3's plain triangle, `line_r = +0.664`): plain triangle (`$11/$10`) matches `+v2`
(`r(v3+v2) = +0.720` vs `r(v3-v2) = +0.672`, 98/137), while ring-modulated triangle
(`$15/$14`) matches `-v2` (`+0.537` vs `+0.268`, 331/465).

Cause: voice 2's ring source is voice 1 (`$81`, noise), which is reset with `$08` once
at cycle 0 and then runs at `$BDAC` (2851.5 Hz, period 345.5 cycles) for 0.958 s before
switching to `$430F` (1008.1 Hz) and never resetting again. Without VIC-II bad-line
cycle stealing (~1,000 cycles/frame), the 0.958 s frequency write lands at a different
phase of voice 1's 345-cycle period, leaving a fixed accumulator offset in voice 1 for
the whole tune (the two real recordings also differ in initial raster phase, which is
why their cross-revision line-held correlation is only 0.321).

Sweeping voice 1's accumulator phase at cycle 500 (before its first note, pinned lag):

| `v1` phase shift | 8580 dB | 8580 waveform (line) | 6581 dB | 6581 waveform (line) |
|------------------|---------|----------------------|---------|----------------------|
| 0 deg (shipped)  | 3.057   | 0.482 (0.394)        | 3.532   | 0.496 (0.306)        |
| 135 deg          | 2.944   | 0.572 (0.552)        | 3.585   | 0.465 (0.272)        |
| 180 deg          | 2.887   | 0.567 (0.513)        | 3.547   | 0.475 (0.292)        |
| 225 deg          | 2.946   | 0.595 (0.588)        | 3.597   | 0.493 (0.294)        |

At 180 degrees the 8580 distance and waveform return to pre-ring-turn values (2.887 dB,
0.567 / 0.513), and at 225 degrees line-held correlation reaches 0.588. Both the ring
bit's sense and the 8580 filter tap signs are vindicated.

## Partial routing and the 8580 voice zero (2027-01-02)

Chip change, 8580 only: `VOICE_ZERO_8580` moved from mid code (`0x800`, PROVISIONAL) to
`2400` in `crates/sid-core/src/chip.rs`. `VOICE_DC_SHARE_6581` and `VOICE_DC_SHARE_8580`
were checked under partial routing and kept at `1/3` (PROVISIONAL). Stick v3, 30 s, MP3,
all sweeps lag-pinned to the unmodified baseline.

### Routed DC share under partial routing (`n=0`, `n=1 LP`, `n=3 LP+BP`)

Under the linear share model, `n` voices routed under LP leave net idle digi DC at
`(1 - 2 * n * s) * vol_dc` (`+1/3` at `n=1` and `-1` at `n=3` for `s = 1/3`).

6581 (`VOICE_DC_SHARE_6581` swept, pinned dB / line-held waveform):

| Tune                | Routing   | 0.20        | 0.25        | 0.28        | 0.30        | 0.3333      | 0.37        | 0.42        |
|---------------------|-----------|-------------|-------------|-------------|-------------|-------------|-------------|-------------|
| To_Be_on_Top        | n=1 LP    | 2.184/0.728 | 2.179/0.710 | 2.257/0.696 | 2.351/0.686 | 2.625/0.662 | 3.160/0.631 | 4.484/0.577 |
| Great_Giana_Sisters | n=1 LP    | 3.378/0.434 | 3.442/0.422 | 3.500/0.414 | 3.552/0.407 | 3.660/0.396 | 3.802/0.382 | 4.090/0.358 |
| Turbo_Outrun        | n=3 LP+BP | 6.057/0.778 | 3.753/0.858 | 3.181/0.878 | 2.970/0.887 | 2.754/0.897 | 2.657/0.903 | 2.673/0.907 |
| Savage              | n=3 LP+BP | 1.671/0.995 | 1.674/0.995 | 1.674/0.995 | 1.674/0.995 | 1.674/0.995 | 1.674/0.995 | 1.674/0.995 |
| Myth / Hawkeye / Daz| mixed     | unchanged   | unchanged   | unchanged   | unchanged   | unchanged   | unchanged   | unchanged   |
| 7-tune mean         |           | 3.183/0.771 | 2.863/0.778 | 2.800/0.778 | 2.791/0.777 | 2.814/0.773 | 2.897/0.768 | 3.130/0.757 |

- On the 6581 a single scalar share cannot fit `n=0`, `n=1 LP`, and `n=3 LP+BP` at once:
  - `n=0` (`Arkanoid`, `Combat_School`, `Digi_Demo_19`): `VOLUME_DC_6581 = 0.9` matches
    music-to-digi RMS within 1% to 3%.
  - `n=1 LP` (`To_Be_on_Top`, `Great_Giana_Sisters`): both want `s` near `0.25` (net
    `+0.50 * vol_dc`, agreeing with Beyond Castle Wolfenstein R4's `0.23` and Hawkeye's
    3OFF step; `To_Be_on_Top` falls `-0.446 dB` and line rises `0.662 -> 0.710`). The
    2026-12-30 waveform drop on `To_Be_on_Top` (`0.83 -> 0.66`) came from LP inversion
    bringing the phase-locked digi stream down to its real level and exposing free-running
    v1/v2 oscillators after 19 s.
  - `n=3 LP+BP` (`Turbo_Outrun`): direct RMS (`10..22 s` digi vs `24..28 s` music) and
    the sweep both want `s` near `0.37` (net `-1.22 * vol_dc`, `2.754 -> 2.657 dB`, line
    `0.897 -> 0.903`), while `0.25` hurts `Turbo_Outrun` by `+1.00 dB`.
  - Both `n=1` and `n=3` want a larger digi magnitude than `s = 1/3` gives while `n=0` is
    already exact, pointing to a filter-side difference on the 6581 (filter-mode/BP DC
    offset or nonlinear filter bias). Kept at `1/3` until filter-mode offsets are measured.

8580 (`VOICE_DC_SHARE_8580` swept at `VOICE_ZERO_8580 = 2048`, pinned dB / line-held):

| Tune                | Routing   | 0.20        | 0.28        | 0.3333      | 0.38        | 0.42        | 0.46        |
|---------------------|-----------|-------------|-------------|-------------|-------------|-------------|-------------|
| To_Be_on_Top        | n=1 LP    | 4.277/0.517 | 3.714/0.514 | 3.433/0.509 | 3.419/0.498 | 3.822/0.476 | 4.851/0.416 |
| Great_Giana_Sisters | n=1 LP    | 3.335/0.286 | 3.316/0.288 | 3.310/0.289 | 3.312/0.291 | 3.317/0.292 | 3.321/0.293 |
| Turbo_Outrun        | n=3 LP+BP | 5.969/0.428 | 3.983/0.577 | 3.598/0.614 | 3.547/0.635 | 3.580/0.648 | 3.700/0.657 |
| 7-tune mean         |           | 3.454/0.698 | 3.087/0.719 | 2.991/0.724 | 2.982/0.725 | 3.045/0.724 | 3.210/0.717 |

- On the 8580, `n=1` (`To_Be_on_Top` idle `10..16 s` direct `d0` projection: `s = 0.376`)
  and `n=3` (`Turbo_Outrun`: `s = 0.36..0.38`) agree on a single linear share near `0.38`.
  The 7-tune mean moves by only `0.009 dB` over `1/3` (`0.006 dB` jointly with
  `VOICE_ZERO_8580 = 2400`), so `VOICE_DC_SHARE_8580` is kept at `1/3`.

### The 8580 voice zero (`VOICE_ZERO_8580 = 2400`)

Four independent measurements on CSG8580R5 recordings converge on a zero above mid code
(`2380` to `2455`), opposite in sign to the 6581's `1536`:

1. **Parallax sawtooth attack step (7-note average, notes 2 to 8):** peak pedestal at
   `+8 ms` is `-0.0508` in model units (6581 model at `1536`: `+0.0559`; normalized by
   sawtooth peak-to-peak `0.3918` vs `0.3446`, this gives `2430` to `2455`).
2. **Parallax release-cut LFSR wrap (`$04: $20 -> $00`, `$06: $A9 -> $00`):** 34 ms after
   the cut, when the envelope rate counter wraps and drops the held DAC to zero, the 8580
   recording jumps `+0.0228` vs `+0.0130` at `2048` (6581: `+0.0097` vs `+0.0083`),
   matching `~2440`.
3. **To Be on Top (8580) open-envelope digi boost:** `d0` projects to `-0.020` in model
   units during `10..16 s` (voices idle, `n=1 LP`), and jumps 4x to `-0.095..-0.105` during
   `6..8 s` and `16..19 s` when direct voices v1 (noise) and v2 (triangle) open at sustain
   `$E` (delta `-0.080`). Because `VOLUME_DC_8580 = -0.08` is negative, `VOICE_ZERO_8580 > 2048`
   adds negative DC per open direct voice, implying `~2420` (and `soasc_compare` minimizes
   at `2400`).
4. **Dazzler (8580) ring-modulated voice 3:** `soasc_compare` bottoms at `2400`
   (`2.099 -> 1.983 dB`, `-0.116 dB`), mirroring Dazzler (6581) bottoming at `1536`.

17-tune lag-pinned sweep on 8580 (pinned dB / line-held waveform):

| Tune                | 2048        | 2250        | 2340        | 2400        | 2450        | 2520        |
|---------------------|-------------|-------------|-------------|-------------|-------------|-------------|
| Parallax            | 3.566/0.995 | 2.938/0.995 | 2.928/0.995 | 2.943/0.995 | 2.966/0.995 | 3.012/0.995 |
| Combat_School       | 3.782/0.822 | 3.683/0.822 | 3.647/0.822 | 3.634/0.821 | 3.630/0.821 | 3.631/0.821 |
| Dazzler             | 2.099/0.949 | 1.988/0.949 | 1.985/0.949 | 1.983/0.949 | 1.994/0.949 | 2.035/0.949 |
| Turbo_Outrun        | 3.598/0.614 | 3.533/0.625 | 3.510/0.630 | 3.497/0.633 | 3.495/0.635 | 3.478/0.638 |
| To_Be_on_Top        | 3.433/0.509 | 3.395/0.511 | 3.372/0.512 | 3.363/0.512 | 3.364/0.512 | 3.364/0.513 |
| RoboCop_3           | 3.861/0.770 | 3.841/0.770 | 3.837/0.770 | 3.828/0.770 | 3.824/0.770 | 3.821/0.770 |
| Great_Giana_Sisters | 3.310/0.289 | 3.298/0.290 | 3.294/0.290 | 3.294/0.290 | 3.297/0.290 | 3.304/0.290 |
| Kentilla            | 1.325/0.979 | 1.317/0.979 | 1.312/0.979 | 1.312/0.979 | 1.314/0.979 | 1.315/0.979 |
| Myth                | 4.008/0.861 | 4.004/0.861 | 4.001/0.861 | 3.999/0.861 | 3.998/0.861 | 3.997/0.862 |
| Delta               | 1.200/0.996 | 1.197/0.996 | 1.194/0.996 | 1.193/0.996 | 1.193/0.996 | 1.194/0.996 |
| Commando            | 2.507/0.730 | 2.495/0.730 | 2.501/0.730 | 2.502/0.730 | 2.507/0.730 | 2.522/0.730 |
| Digi_Freaks_Digi    | 3.219/0.476 | 3.214/0.475 | 3.213/0.474 | 3.214/0.473 | 3.215/0.473 | 3.218/0.472 |
| Hawkeye             | 2.316/0.860 | 2.314/0.859 | 2.314/0.859 | 2.313/0.859 | 2.313/0.859 | 2.314/0.859 |
| Cybernoid_II        | 1.276/0.991 | 1.283/0.991 | 1.282/0.991 | 1.275/0.991 | 1.268/0.991 | 1.264/0.991 |
| Savage              | 2.172/0.984 | 2.172/0.984 | 2.172/0.984 | 2.172/0.984 | 2.172/0.984 | 2.172/0.984 |
| Digi_Demo_19        | 2.111/0.960 | 2.107/0.958 | 2.121/0.957 | 2.118/0.956 | 2.119/0.955 | 2.123/0.954 |
| Arkanoid            | 2.425/0.914 | 2.432/0.912 | 2.445/0.911 | 2.450/0.910 | 2.458/0.910 | 2.473/0.908 |
| 17-tune mean        | 2.718/0.806 | 2.659/0.806 | 2.655/0.806 | 2.652/0.806 | 2.655/0.806 | 2.661/0.807 |

At `2400`: 14 of 17 fall, 1 stays (`Savage`), 2 rise slightly (`Arkanoid +0.025 dB`,
`Digi_Demo_19 +0.007 dB`); Bionic Commando (8580, scored separately) also falls from
`3.057` to `3.005 dB` (line `0.394 -> 0.396`), so every tune in the 7-tune gate set
improves. The site's ten tunes on 8580 (`docs/index.html`, dated 2027-01-02): Digi Freaks
Digi `3.21` (0.39), CiaTno `2.70` (0.52), Savage `2.17` (0.74), Dazzler `1.98` (0.49),
Combat School `3.63` (0.55), Digi Demo 19 `2.12` (0.74), 2000 A.D. `2.07` (0.93), Mega
Apocalypse `4.34` (1.14), Stairway to Heaven `3.68` (1.15), William Wobbler `4.13`
(1.22); 8580 mean of ten `3.03` to `3.00 dB`, 6581 bit-identical.

### Parallax's remaining residual (ratio 1.11 on 8580, 1.32 on 6581)

- At `VOICE_ZERO_8580 = 2400`, every band from 65 to 123 Hz on Parallax (8580) drops by
  2.3 to 2.7 dB and sits below cross (`0.74` to `0.89`).
- AC coupling (`ac_w`) is ruled out: although the 7-note averaged attack decay fits
  `tau = 31.5 ms` (`5.1 Hz`) on 8580 and `39.7 ms` (`4.0 Hz`) on 6581 vs `6.5 Hz`,
  sweeping `ac_w` from `3.5` to `10.0 Hz` moves Parallax by `0.004 dB` on both chips.
- MP3 coding is ruled out: round-tripping the PCM model through 192 kbps MP3 changes
  `145`, `170`, and `322 Hz` by `0.3 dB` or less.
- The remaining error above cross on both chips sits in `145 Hz` (`5.73 / 5.33 dB`),
  `170 Hz` (`5.61 / 5.25 dB`), and `322 Hz` (`4.24 / 3.09 dB`) during `0..15.5 s`, where
  the tune plays only 459 to 688 Hz sawtooths (the error drops to 0 dB at `15.5 s` when
  257 to 351 Hz pulse notes enter). In `0..15.5 s` both recordings carry a signal-dependent
  floor at `-84..-93 dB` (~50 dB below the `-38 dB` sawtooth and 8 to 15 dB above their
  own silence floor) that cancels in `cross` (`1.8` to `2.9 dB`) while the clean model
  sits at `-97..-106 dB` (`--addnoise` only adds the silence floor).

Checks: workspace tests pass in release (`sid-core`, `sid-player`, `sid-instrument`,
`sid-grains`, `specmetric`, including `tests/guide.rs`); `core_probe golden` is
bit-identical on every 6581 line and updates only the 8580 lines; `./scripts/verify-wasm.sh`
agrees on all 20 cases; `./scripts/build-web.sh` rebuilt `docs/sid_web.wasm` and
`docs/sid_grains.wasm`.

## The 8580 voice zero under a grain's bypass (2027-01-02)

The 8580 rows of "A grain's bypass without its step" were measured with
`VOICE_ZERO_8580` at mid code. At its value since "Partial routing and the 8580 voice
zero" a routed voice leaves a residue on the 8580 as it does on the 6581.

Measured again, the same `render_grains` settings and band as there (5 to 40 Hz RMS,
dBFS), on a new scratch trace (not the one of that section, so its 6581 rows differ
from that table by a few dB): one saw at `$01=$1D`, sustain 15, `$18=$1F`, cutoff
1024, resonance 0. Before: a copy of the source with the zero put back to `0x800`.

| Chip | `$17` | Band, zero at `0x800` | Band, zero at 2400 |
|------|-------|-----------------------|--------------------|
| 6581 | `$00` | -44.53                | -44.53             |
| 6581 | `$01` | -38.76                | -38.76             |
| 6581 | `$07` | -38.76                | -38.76             |
| 8580 | `$00` | -60.55                | -60.55             |
| 8580 | `$01` | -59.60                | -47.35             |
| 8580 | `$07` | -59.60                | -47.35             |

A saw an octave lower (`$01=$0E`) gives the same picture: 8580 routed -58.69 to -47.50,
unrouted -62.24 both times.

- The 8580's routed case is 12 dB up and, like the 6581's, does not grow with the number
  of routed voices. The unrouted case does not move.
- INFERRED, as for the 6581 there: it is the sounding voice's own offset, a saw's mean
  against the voice zero times its envelope, which was nothing on the 8580 while the
  zero sat at the saw's mean. The held write does not know it.
- The plugin's measurement of the same day agrees: its 8580 grain script reads -45.9
  dBFS routed (was -60.0) and -59.2 unrouted.
- Not corrected, and not a reason to move the zero: four recordings stand behind it.
  Open as on the 6581: whether it matters by ear, and the remedy of checkpoints made
  with the bypass in force throughout.
