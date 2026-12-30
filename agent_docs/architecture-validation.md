# Architecture: validation against real chips

How a chip-model change is judged: our render of a tune against a recording of the same
tune on a real chip, scored by a spectral metric. Code: `crates/specmetric/` (the metric),
`crates/sid-core/examples/soasc_compare.rs` (the harness), `scripts/soasc-harness.sh` and
`scripts/fetch-soasc.sh` (user-run).

Never quote or compare a harness ratio before reading "Measuring stick v2" and "Capture
noise: measuring stick v3" in [findings-measurements.md](findings-measurements.md): the
stick has changed, and numbers from different sticks are not comparable. The rules about
`Cfg::soasc()` and the trend gate are in [CLAUDE.md](../CLAUDE.md).

## Validation: the SOASC harness

SOASC (Stone Oakvalley's Authentic SID Collection) is thousands of HVSC tunes recorded from real
chips across revisions. Mirror facts, verified 2026-07-13:

- Layout: `<https://ftp.acc.umu.se/mirror/media/Oakvalley/soasc/hvsc/>` has one directory per
  HVSC release (049 to 077), each with `MP3/`, `FLAC/`, and `SID/` trees organized by HVSC path.
  Release 049 is the full base run (all of HVSC 49); later releases hold only that release's
  additions. The base run is MP3, 224 kbps mono 44.1 kHz (fine for the level/EQ-tolerant
  metric; still treat codec-unreliable detail as unmeasurable). A FLAC of the same
  recording exists in the later releases and for seven tunes of the base run (checked
  2026-12-30; see "The FLAC set").
- The `SID/` tree hosts the .sid files themselves, version-matched to the recordings, so the
  harness needs no separate HVSC fetch.
- Chips in the base run: MOS6581R3, MOS6581R4, CSG8580R5 (three recordings per subsong; the
  FAQ's R2/R4AR claim did not match the files; on 2026-12-30 three tunes of the FLAC set
  and release 077 had a MOS6581R2 recording too). Recording name:
  `<stem>_T<subsong 3 digits>.sid_<chip>.mp3`.
- HVSC ships PSID conversions (`X_PSID.sid`) next to RSID originals (`X.sid`); SOASC recorded
  the RSID originals only. Pairing a conversion with the original's recording assumes the
  conversion drives identical register writes; spot-check per tune.
- The mirror server is slow and intermittently 302s on HEAD requests; fetch scripts should
  retry and verify sizes/hashes, not trust single responses.

Manifest: `scripts/soasc-manifest.tsv`, 65 rows on 2026-12-29: 59 `ok` and 6 `deferred`
(the reason is in the row's notes; the harness refuses a deferred row). It began as 31
PSID tunes and grew by the RSID originals, the coverage spot checks and the tunes added
as measurement sources; each group's comment in the file says why. Fetch with the user-run
`scripts/fetch-soasc.sh` (resumes, retries, validates magic bytes, records/verifies SHA-256
into `.soasc/SHA256SUMS`; data lands in `.soasc/`, gitignored). Multispeed tags come from
the header CIA-speed bits; the category tags of the first 31 were confirmed by the
register-program analysis in
[research-sid-instruments.md](research-sid-instruments.md). Grow toward the "few hundred"
target as the probe set needs it.

There is no held-out set in the manifest: every tune of it that has been scored has
been scored during the fits. The six tunes of "The FLAC set" were scored
2026-12-30 without having been in a fit; one of them, Switchblade, then decided a chip
change. The site says so ("Fitted and checked" in
`docs/index.html`).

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
- A second scale (2026-12-29): `CROSS=MOS6581R3` with `MODEL=6581` makes the cross the
  other 6581 recording, so the tool's "cross-rev" line is how far two real 6581s are
  apart on the tune. Where that is as large as the cross-revision distance, the two chip
  types hardly differ on the tune and a ratio near 1.0 says little
  ([findings-measurements.md](findings-measurements.md), "Two real 6581s on the site's
  ten tunes").
- The recordings are lossy-compressed and include a capture chain; treat sub-band detail beyond
  the codec's reliability as unmeasurable rather than chasing it. Never raw waveform distance
  against a recording. What the coding costs the metric was measured on six tunes that
  also exist as FLAC: see "The FLAC set".

### The FLAC set

`scripts/soasc-flac-manifest.tsv`, two groups (2026-12-30). Six tunes of the base run
that the mirror holds as FLAC as well as MP3, three of them for four chips and three for
the 8580 alone: for measuring what the coding adds. And thirteen tunes of releases 052 to
075 (category `no-waveform`), found with the `nowave_scan` example: tunes that leave a
voice with no waveform selected while its envelope is up, fetched for CSG8580R5 and
MOS6581R4. And one tune of release 053, Slice Me Nice, for four chips, with nineteen
more of releases 051 to 077 (category `held-voices`): sample tunes that hold their voices
at one level, the sources of a level measurement on the 6581.
`scripts/fetch-soasc.sh --flac` fetches them into `.soasc/FLAC/`, with the MP3 of each.
None of the site's ten tunes has a FLAC, so the stick stays on MP3.

- `FORMAT=flac` makes the harness read the FLAC recordings. Their decoded copies in
  `.soasc/harness/` are named `*.flac.wav`, apart from the MP3 ones.
- `FORMAT=flac CROSS=CSG8580R5 CROSS_FORMAT=mp3` (with `MODEL=6581`:
  `CROSS=MOS6581R4`) makes the cross the MP3 of the reference's own recording. The
  "cross-rev" line is then what the coding adds to a distance; the ratio line means
  nothing in that run.
- Never quote a ratio taken against a FLAC beside one taken against an MP3 as the same
  stick: the cross changes with the format too.
- A FLAC is mono, 44.1 kHz, 16 bits, and one capture with its MP3: no lag between the
  two, and a difference 34 to 44 dB under the signal.
- Measured 2026-12-30 ([findings-measurements.md](findings-measurements.md), "MP3 against
  FLAC: what the coding adds"): the coding adds 0.10 to 0.30 dB to a distance and moves
  a ratio by 0.005 at most. The stick stays on MP3. Never fetch FLAC to score a tune:
  use it where a waveform is read off a recording.
- The six were in no fit when first scored. Switchblade then decided a chip change the
  same day (the level a voice keeps with no waveform), so five are left that no fit or
  decision has used. Keep those out of the fits if they are to stay that.
- The thirteen were picked because that chip change moves them, and scored with the
  chip before and after it. They are a test of that one rule, not a held-out set.
- A tune that repeats can align at another lag after a chip change (Funny Song did), and
  then its two distances are not comparable: read the `align:` line before comparing.
- The harness's distance is taken after the gain is matched, so a tune played 20 dB too
  quiet scores as if nothing were wrong (Slice Me Nice: ratio 1.21). The level is in the
  `model-to-recording gain` line alone. Read it when a tune is said to sound too loud
  or too quiet.
- The capture clips at digital full scale: most files peak at exactly 1.0, at a click.
  It is a fixed gain, not a level set for each file (one tune peaks at 0.16 on one
  chip's recording and 1.0 on another's). Never read a level off a peak.
- `render_trace` writes a 16-bit WAV and clamps it. A model level above full scale
  (volume-register samples over held voices) comes out clipped and reads as a smaller
  gain: render it scaled down before comparing levels.
- The distance does not see the sign of a voice, except where two voices are locked in
  phase (a voice synced to another that also sounds). A sign is read off the waveform:
  model and recording band-limited to 100 to 4000 Hz, aligned once, correlated in
  windows of 0.4 s with 30 ms of play; or the voice's notes averaged, the model's
  average against the recording's. That settled the sense of the ring bit, where four
  tunes' distances said the opposite of their waveforms ("The joint fit" in
  [findings-measurements.md](findings-measurements.md)). The first of the two is now
  the harness's `waveform(...)` line; the second was a scratch script, not kept.
- Recordings of the base run that carry the same chip's name are not one condition:
  eight tunes with the same writes come out at levels from 1.07 to 1.76 of another
  setup's. Never fit a level across files without a second file of the same setup.
- A release after 049 holds only the files new or changed in that HVSC update. To find a
  tune's release, ask the mirror for `<release>/SID/<path>` in the releases dated from
  its year on (the dates are in HVSC's `DOCUMENTS/Update<n>.hvs`).

## The metric: a four-detector battery

`crates/sid-core/examples/soasc_compare.rs`, driven by the user-run `scripts/soasc-harness.sh`.
Each detector catches a failure class the others are blind to; every detector below exists
because a real failure got past the previous version (see
[findings-measurements.md](findings-measurements.md)).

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

Beside the score, two lines for what it cannot see (2026-12-30). Neither is part of the
distance, and `Cfg::soasc()` does not hold them.

- WAVEFORM (`specmetric::wave_match`, the `waveform(...)` lines): the correlation of the
  two waveforms, 100 to 4000 Hz, in windows of 0.37 s along one fitted line of lag
  against time (the two clocks differ by about 100 ppm). The distance compares power, so
  it does not see the sign of a voice or the phase between two; this does. Two numbers:
  each window free to sit 30 ms off the line, and every window held to it. It is
  printed for the cross pair too, as what two real chips reach on the tune.
- A pinned lag (`Cfg::distance_at`, `--pin-lag`, `PIN=` on the harness): the model
  scored at the lag an earlier run found as well as at its own.

Rules for them:
- Always run a chip change's "after" with `PIN=` naming the "before" run's output, and
  compare the before distance with the pinned one. The alignment is fitted again on
  every run; when a change moves it, the two plain distances are of different stretches
  of the recording (Funny Song, Kentilla, Dramatic Pixels, Delta Run).
- Read the waveform line as a trend for one tune across two builds. Never compare it
  across tunes and never gate on its level: a filter's phase error lowers it as much as
  a wrong waveform does.
- A line-held number far under the cross pair's says one voice sits wrong against the
  others: a sign or a delay. Dazzler read 0.25 against 0.86 for the cross pair, and it
  was the filter's output upside down against the unfiltered voices, on both chips.
  The way to find which: shift one voice's writes in time and watch the number. A
  curve with its lowest point at no shift is a sign; a peak off zero is a delay
  ("The filter's sign" in [findings-measurements.md](findings-measurements.md)).
- The free number cannot tell a voice that is its own mirror image half a period on (a
  triangle, a square) from itself inverted. A sawtooth, a ring-modulated or synced
  voice, or two voices locked in phase, it can.
- When the distance and the waveform line disagree about a change, the change has
  uncovered or hidden a second fault. Look for it before trusting either.
- Still unseen by all of it: the level of a whole tune (the gain line alone has it),
  a fixed tone error under 6 dB (the per-band means are removed), anything under 60 Hz,
  a short event among 30 s, and which voice is at fault.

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

## Reading a waveform off a recording

The harness scores a whole tune and is nearly blind to one waveform inside a mix: the
combined waveforms moved a tune's distance by a tenth where the waveform itself was far
off. When a recording holds one voice alone at a steady pitch, the waveform can be read
directly (used 2026-12-28 for pulse + triangle and for triangle + sawtooth, on both chips,
[findings-measurements.md](findings-measurements.md)):

1. From the tune's trace, take the stretches where the voice's frequency, pulse width
   and control register stand still and no other voice sounds.
2. Find the recording's lag for those stretches by the energy at the note's fundamental.
3. Fold each stretch on its period into bins (192 a period resolves about 43 steps of a
   12-bit waveform at 141 Hz and 44.1 kHz), searching the period within 0.4 %, and
   average the stretches after turning each to the others' phase.
4. Always fold the model's own render the same way first. It must give back the model's
   rule (1.7 % RMS when it works); what is left is the method's blur, to be applied to
   every candidate before it is compared.

It gives one cycle through the capture chain, so levels are relative and DC is lost. It
needs a note of at least a tenth of a second, and the voice truly alone: triangle +
sawtooth on the 8580 came out too noisy to fit from a tune that plays it between other
voices' notes, and clean (noise 0.006 of the peak) from one that plays nothing else.
The fold of every other note against the rest gives that noise: take it first.
A tune that has no recording in release 049 may have one in a later release (066 to
077 were where the two looked for turned up).
For a voice that alternates two settings frame by frame, the fundamental's level in each
frame does the same job (noise + pulse against pulse, same date).

Never trust the result when the voice is routed into the filter: a resonant filter rings
at its own level whatever the voice puts out.

No tool for this is in the repository: it was done with scratch scripts. Write one as an
example in `crates/sid-core/examples/` if it is needed a third time.
