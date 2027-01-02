# Plan: the SID chip model and player

A faithful MOS 6581/8580 (SID) reimplementation: the chip, a 6502 core, a player that runs
a tune's own code, and a harness that scores the result against recordings of real chips.
The ground rules (clean-room constraints) are in [CLAUDE.md](../CLAUDE.md) "Invariants".

This file holds what is planned and what is open. What is built is described elsewhere:

| Topic                                   | Doc                                                        |
|-----------------------------------------|------------------------------------------------------------|
| the chip and its settled facts          | [architecture-chip.md](architecture-chip.md)               |
| the CPU, the two hosts, `PatchSynth`    | [architecture-player.md](architecture-player.md)           |
| the harness and the metric              | [architecture-validation.md](architecture-validation.md)   |
| the playable instrument                 | [architecture-instrument.md](architecture-instrument.md)   |
| every measurement round, dated          | [findings-measurements.md](findings-measurements.md)       |

## Status

Phases 0 through 4 are done; phase 5 is partly done (RSID hosting and digi playback landed;
NTSC landed 2026-12-18 for playback only). The probe-set standing was RE-BASED 2026-12-11 when three harness defects
were fixed ("Measuring stick v2" in the findings): on the corrected scale only Delta and
Bionic Commando sit well below 1.0 on the 8580, the rest are between 0.8 and 1.1. The
dated sections of the findings take precedence over any summary here.

## Phases

Each phase landed green and headless-verifiable. Source comments cite these numbers.

- [x] Phase 0, chip digital core + traces. `crates/sid-core/`: register-exact oscillators,
  LFSR, hard sync, ring mod, ADSR with the equality-compare rate counter, register file
  with OSC3/ENV3 readback. Hand-authored `.regstream` fixtures in
  `crates/sid-core/fixtures/` (regenerate via the `gen_fixtures` example); `render_trace`
  renders any trace to WAV. `scripts/siddump-regstream.sh` is the user-run siddump
  converter, exercised 2026-07-13 against Commando and Delta: frame-1 writes match
  siddump's table, and the FCut column was confirmed to carry the 11-bit cutoff in bits
  15..5. The phase-0 PROVISIONAL markers were all settled or upgraded later.
- [x] Phase 1, the event kernel. `SidRunner` as the one clock, event queue and resampler;
  `sid-core` built to wasm32 behind the `ev_*` ABI; state snapshot in and out; native and
  wasm renders bit-identical.
- [x] Phase 2, filter + analog layer + SOASC harness, 8580 first. `filter.rs`, full
  routing and voice-3-off semantics, combined waveforms, the C64 output path, response-
  curve tests, the manifest and fetch script, and the harness. 8580 DACs are near-ideal,
  so linear IS the model.
- [x] Phase 3, our PSID player. The 6502 core (Dormann suite green), PSID loader,
  frame/CIA scheduler, cross-check against siddump, harness self-hosted on `psid_trace`.
- [x] Phase 4, live instruments from tunes. `extract`, `.sidpatch`, `PatchSynth` with
  bend, pressure and pedal; see
  [research-sid-instruments.md](research-sid-instruments.md).
- [ ] Phase 5, the tail. Done: RSID hosting and digi playback, and two coverage sweeps
  (findings, 2026-12-11 and 2026-12-12). NTSC clock and frame rate for playback
  (2026-12-18; see "PAL and NTSC" in [architecture-player.md](architecture-player.md)).
  The extraction and the song export follow the header too (2026-12-18).
  Open: a check against a recording of an NTSC machine (none in the SOASC set), and
  `recon::samples`, which still counts volume changes per PAL frame.

## Proposed: chip character controls

Proposed 2026-12-18, not built. Every real chip differs, so an application should be able
to adjust the chip's character. Defaults stay exactly as now; the controls are named and
few, never the raw `FilterParams`, whose other fields (`notch_leak`, `lp_leak`,
`hp_gain`, `input_a2`) are fit residues and stay internal.

| Control            | Acts on                 | Why                                                                              |
|--------------------|-------------------------|----------------------------------------------------------------------------------|
| Cutoff shift       | scales the cutoff curve | the dominant difference: the SOASC 6581R3 reads 5 to 30 times higher than the R4 |
| Resonance strength | `q_max`                 | weakly held on the 6581 already (1.2 chosen, transfer fits read 1.5 to 2.4)      |
| Filter drive       | `fc_mod`, 6581 only     | already a choice by ear (1000 over 500)                                          |

- Build order: the cutoff shift alone first, in `sid-core`, with the plugin as first user.
- Always mark the controls and their ranges PROVISIONAL: one 6581 and one 8580 are
  measured, so a range is taste plus the single R3 data point, not a measured population.
  How far the R3 and R4 recordings are apart as a whole, in the harness's distance: 1.2
  to 4.8 dB on ten tunes (2026-12-29, `CROSS=MOS6581R3`).
- Gap to close first: a snapshot drops a filter override. `Sid::load` resets the filter
  to the model's defaults, and `SidRunner::restore` re-applies the noise floor and the
  muting but not filter parameters.
- Gap: no path from wasm. Neither the `ev_*` ABI nor the site's `web_*` ABI can set
  them. An added `ev_*` call is compatible but is a contract change: the user decides.

## Open questions / risks

- `crates/sid-instrument/` (added 2026-12-12; modulation, `Program` and voice parking
  2026-12-13): its design, decisions and limits are in
  [architecture-instrument.md](architecture-instrument.md). Open there: notes that
  retrigger or steal a sounding voice still start up to 33 ms late.
- RoboCop 3's low-band residual: mostly capture-machine buzz, not a model fault (see
  "6581 on RoboCop 3: diagnosis" and "Measuring stick v2"). No longer an open model issue.
- The 6581 personality: the cutoff curve is measured and the low-pass leak is fitted (see
  their sections). The high-pass tap gain is measured (`hp_gain`). Still borrowed from the 8580:
  the input distortion. The cutoff follows the signal (`fc_mod` 1000, the user's
  choice; see "6581 signal-dependent cutoff"). The leak was refitted with it (0.03) and
  no change to the table scored better (see "6581 leak and cutoff table refitted with
  fc_mod"); open: resonance, and `input_a2`. The DAC ladders are unmodeled; the
  waveform DAC is measured (steps 2 % short of doubling, 2026-12-28) and no tune's
  distance shows it, so it stays out. State of each part: "The 6581 model" in
  [architecture-chip.md](architecture-chip.md).
- William Wobbler (ratio 1.39 on the 6581, 1.21 on the 8580): diagnosed 2027-01-02 as a
  capture-driver timing quirk, not a chip or CPU fault (`init` executes `CLI` right
  before clearing `$CE70..$CE88`; a pending IRQ on a real C64 PSID driver runs `play`
  call 1 there and wipes v1/v3 vibrato flags while flipping the frame toggle parity;
  simulating it takes line-held waveform from 0.258 to 0.993 on 8580 and 0.265 to 0.937
  on 6581). See "Three waveform outliers diagnosed" in
  [findings-measurements.md](findings-measurements.md).
- No held-out set: every tune with a recording in the manifest has been scored during
  the fits, and the site says so. Open: a set of tunes fetched and scored once, never
  fitted on, if a claim about unseen tunes is wanted.
- Parallax (was 1.58 on the 6581, 1.35 on the 8580): diagnosed 2026-12-28 as a
  non-centred waveform DAC zero. Both revisions are now fitted (`VOICE_ZERO_6581 = 1536`
  on 2026-12-30, ratio 1.32; `VOICE_ZERO_8580 = 2400` on 2027-01-02, ratio 1.11, with
  every 65 to 123 Hz band below cross). The remaining residual (`145`, `170`, `322 Hz`
  in `0..15.5 s`, where the tune has no notes below 459 Hz) was checked 2027-01-02:
  `ac_w` (`3.5` to `10 Hz`, 0.004 dB) and MP3 coding (<= 0.3 dB) are ruled out; both
  recordings carry a signal-dependent `-84..-93 dB` floor (~50 dB below the sawtooth
  fundamental) that cancels in `cross` while the model sits at `-97..-106 dB`. See
  "Parallax: a waveform DAC that is not centred" and "Partial routing and the 8580
  voice zero" in [findings-measurements.md](findings-measurements.md).
- Left from the joint fit of 2026-12-30 (ring modulation's sense on both chips, the
  6581's volume steps and voice zero; done, "The joint fit" in
  [findings-measurements.md](findings-measurements.md)):
  what voices held at the top of the DAC add on a 6581 (recordings of one setup give
  1.07 to 1.76 of the idle level, the model 2.4); Delta Run, worse by 0.5 dB on the
  6581 and 0.7 on the 8580 (explained and gone: the filter's sign, the next item);
  Bionic Commando's rise on the 8580 (diagnosed 2027-01-02: un-reset voice 1 ring-source
  phase over 0.958 s at 2851.5 Hz, not a chip or filter sign bug; 180 deg phase shift
  returns 8580 to 2.887 dB / 0.513 line-held); the 8580's voice zero (done 2027-01-02:
  `VOICE_ZERO_8580 = 2400`, four independent measurements); the level kept when a
  ring-modulated triangle is switched off (PROVISIONAL, two tunes); why the later
  releases' 8580 recordings play idle sample tunes twelve times as loud as the model.
- The filter's tap signs (2026-12-30, done): low-pass and high-pass inverted against
  the unfiltered voices, band-pass not, the routed voices' DC share turned with them
  and given to the 8580 too. Mean distance of 35 tunes 3.87 to 3.75 dB (6581) and 3.08
  to 2.79 (8580); 37 fall, 6 rise by 0.07 or less. It takes back Delta Run's rise from
  the joint fit. "The filter's sign" in
  [findings-measurements.md](findings-measurements.md). Partial routing checked
  2027-01-02 ("Partial routing and the 8580 voice zero"): on the 8580, 1 voice under LP
  (To Be on Top) and 3 under LP+BP (Turbo Outrun) agree at ~0.38, within 0.01 dB of
  1/3; on the 6581, 0 routed matches `VOLUME_DC_6581`, 1 under LP (To Be on Top, Great
  Giana Sisters) wants ~0.25, and 3 under LP+BP (Turbo Outrun) wants ~0.37, pointing to
  a filter-mode DC offset or nonlinear filter bias (both shares kept at 1/3 for now).
  Still open: 6581 filter-mode DC offsets, and the notch leak's sign with all three
  taps on. (William Wobbler and Mega Apocalypse were diagnosed 2027-01-02 as
  host/player timing: `CLI` in `init` and VIC-II bad-line cycle stealing in `rsid.rs`,
  not chip faults.)
- Why RoboCop 3's one-frame noise burst after a test-bit frame is silent on the chip:
  open since the drain that explained it was removed.
- Multi-SID playback (2026-12-21) sums the chips to one channel at `chip_mix_gain`,
  PROVISIONAL. Open: stereo, a chip to each side as the hardware has it, and a
  recording of such a machine to set the level by.
- Twelve HVSC files besides the BASIC programs do not play (2026-12-20), six of them
  undiagnosed: "What does not play" in [architecture-player.md](architecture-player.md).
  Not planned: each is its own case.
- Combined-waveform fidelity without any emulator oracle. Done in part 2026-12-28
  ([findings-measurements.md](findings-measurements.md), the four sections of that date):
  pulse + triangle and triangle + sawtooth each fitted on both chips to a waveform read
  off a recording, noise + pulse silent on the 8580, and the fitted tables read by more
  selections where two tunes each said so. Left: `$71` on both chips (chosen by distance;
  no tune in HVSC 85 holds it alone), noise + pulse on the 6581 (a slow emptying of the register would
  fit both recordings: inferred, its rate not measured), noise with triangle or sawtooth
  (never checked), and whether an emptied noise register stays empty (`sid-instrument`
  fills it before a note either way: [architecture-instrument.md](architecture-instrument.md)). What settles each
  is a recording that holds the waveform alone and steady.
- SOASC mirror durability and licensing of derived fits: recordings are used as measurement
  data, and fitted parameters are facts, but keep the manifest small and documented.
- Per-unit 6581 variance means "faithful" needs a declared reference personality per parameter
  set; SOASC's specific chips become our named references (inferred: acceptable, since the goal
  is an instrument, not preservation).

Resolved (kept so they are not re-asked): a snapshot carries the chip state and the
absolute cycle only, and a restore is bit-exact after `resync_settle_samples`; the SOASC
T-numbering scare resolved to the naive rule (T00n+1 = subsong n) once the tempo
and cache bugs were fixed.
