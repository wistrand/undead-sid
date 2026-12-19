# Research: instrument programs inside .sid tunes

What a SID "instrument" is as data, measured from the real repertoire. Input for
instrument extraction and for the plan's live mode
([plan-sid-instrument.md](plan-sid-instrument.md) phase 4): extracted programs are exactly
what a note-to-register mapper should emit per note.

Method and findings from a 2026-07-13 analysis pass. Corpus: the 29 usable tunes of the
SOASC starter manifest (`scripts/soasc-manifest.tsv`, fetched into `.soasc/`), siddump
register dumps of subsong 0, first 120 s each, about 25k gate-on events segmented. The
analyzer was throwaway scratchpad tooling; IMPLEMENTED later the same day as real
tooling, self-hosted on our player:

- `crates/sid-player/src/patch.rs`: the .sidpatch format + `PatchSynth`, the note-to-register
  mapper (3 voices, oldest-steal, wave/pulse/pitch/filter programs at frame rate).
- `crates/sid-player/src/extract.rs`: the extractor (segment at gate-on, classify, cluster on
  program SHAPE with per-note quantities merged as medians); fast enough to run at
  startup, so a caller can extract from a .sid on the fly. Since 2026-12-13: it runs RSID
  tunes on the RSID host (chosen by the file's magic; before, it refused them);
  `Extractor` does the same work in steps (`step(frames)` returns progress, then
  `finish`) for a caller that must keep drawing, and `extract` is a loop over it;
  instruments with equal note counts come out in key order, not in the hash map's.
  Measured that day: about 1.2 s for 60 s of `docs/tunes/kite_circuit.sid` in a release
  build, process start included, so "fast" means a second, not a tenth.
- `crates/sid-instrument` (`Program`, 2026-12-13): a second player of these programs, for
  the VST3 plugin's audio thread. Fixed size, no allocation, a pure function of the ticks
  since the note began; one program for all three voices, with envelope and filter left
  to the instrument's own patch. It does not read `patch.rs`: the plugin repository
  converts an extracted `Patch` to a `Program` (`sid_params::tune::to_program` there).
  What it drops against `PatchSynth`: waveform programs longer than eight steps,
  pitch tables longer than `PROGRAM_PITCH_STEPS`, the test bit, per-note pressure and
  bend programs, and a tied note that starts a pitch movement of its own. Pitch tables,
  the tune's call rate, tied notes that run on, steps after the gate and the envelope
  cut (`Program::gate_ticks`, `Program::cut`) are played since 2026-12-14. Measured against
  `PatchSynth` on the 18 instruments of the two original tunes: 1.7 to 5.9 dB band
  distance, where two exact renders are about 3 dB apart.
- `crates/sid-player/examples/extract_patches.rs`: thin wrapper writing a curated .sidpatch.
- `crates/sid-player/examples/patch_demo.rs`: headless render of a patch set to WAV.
- Extracted files stay out of git like the tune-derived regstreams.

## What an instrument is, empirically

Each tune collapses into a small set of recurring per-note REGISTER PROGRAMS. An
instrument in these players is exactly:

- ADSR word (2 bytes, written at or before gate-on), and in Hubbard's players a second
  one written after the gate to end the note (`Patch::cut`, 2026-12-14).
- A control program: per-frame waveform/control bytes from onset (e.g. `41,81,41*` =
  pulse attack, one frame of noise, pulse body), usually stable within 1-4 frames. It
  often goes on after the gate: a drum gated for one frame plays the rest released,
  and its pitch table can take its last step there.
- A pulse-width program: constant, one-way sweep, or oscillating PWM.
- A pitch program relative to the note: steady, vibrato, slide, chord arpeggio, or a
  drum pitch-drop.
- Filter routing (the per-voice bit in $17) and cutoff motion.

An instrument therefore serializes to a few dozen bytes. The top ~8 programs of a tune
cover >90% of its notes; palettes range from 5 distinct programs (Delta's main section)
to ~45 (Follin, Tel's RoboCop 3).

## Archetypes across the corpus

| Archetype           | Signature observed                                  | Examples (note counts from the pass)                              |
|---------------------|-----------------------------------------------------|-------------------------------------------------------------------|
| PWM bass            | `41*`, pw oscillating (e.g. $100-$1F8)              | Commando bass (153), Kentilla, Hawkeye `08DD` bass (476)          |
| Sweep bass          | `41*`, one-way pw sweep                             | Comic Bakery bass `1389` (468), Monty `0980` (524)                |
| Chord arp           | `41*`/`21*`, pitch cycling {0,4,7}, {0,3,7,12}, ... | Comic Bakery saw+tri arps, Arkanoid 4-note chords, Cybernoid II   |
| Multi-wave drum     | `41,81,41*` or `11,81,41,40` + 25-70 st pitch drop  | Cybernoid II (371), Hawkeye, RoboCop 3, Monty snare `81,80`       |
| Combined-wave lead  | `51*` (tri+pulse combined)                          | Ghouls'n'Ghosts main lead (282), Kentilla arps                    |
| Hard-sync bass      | `43*` (gate+sync+pulse), 100% filter-routed         | Delta's driving bass (1199)                                       |
| Hard-restart attack | leading `09` frame (test+gate) before the body      | RoboCop 3: nearly every Tel program                               |
| Vibrato lead        | `41*`, +-0.2-0.5 st oscillation, long notes         | Monty `4A69` (55-frame notes), Kentilla, Arkanoid `A4F9`          |
| Filtered pad/drone  | `41*`, PWM + filter routing, very long notes        | Wizball intro drone, Arkanoid `14E8`                              |

Cross-checks against earlier findings: Kentilla and Ghouls'n'Ghosts really use combined
waveforms (the manifest's category hypothesis, confirmed by `51` control bytes), and
Delta/Hawkeye/RoboCop 3 are heavily filter-routed while Commando/Monty run filterless
(matches the FCut scan done when the siddump converter was verified).

The hard-restart `09` frame: the test bit holds the oscillator at zero for the frame
while the gate is already up, so the envelope attacks in silence and the waveform comes
in a frame later at level, from a known oscillator phase. The test bit does not drain
the envelope (measured 2026-12-19, see "Chip model: settled facts" in
[architecture-chip.md](architecture-chip.md); an earlier reading here said it did).

## Composer fingerprints

- Hubbard: 2-frame gate-retriggered ornament blips (`41,80`), PWM basses, one shared
  drum program; small palettes reused across tunes.
- Galway: largely INVISIBLE to gate-edge segmentation (Wizball yields one 8-second
  "note"). He articulates inside a held gate via wavetable and ADSR manipulation; his
  instruments are continuous-control programs, not note-triggered ones.
- Tel / Maniacs of Noise: test-bit hard restart on every note, three-stage drum
  programs, everything filter-routed (8580 era).
- Follin: largest palettes (~45 programs), combined waveforms as the lead voice,
  triangle (`11`) counterpoint layers.

## Implications for building instruments from this

- An extracted instrument is a tiny data patch: roughly (adsr u16, control program ~4 B,
  pw program ~4 B, pitch program ~4 B, filter ~3 B). "The Comic Bakery bass" fits in a
  few dozen bytes.
- Playing one live = expanding note-on into this register program at frame rate. That
  is `PatchSynth`'s job; extracted patches are its patch format.
- An extracted patch is a closed-form function of (note, velocity): plain data, with no
  state beyond the note's age.

## Finding: polyphonic cross-voice patches (the Commando bell)

Playing extracted patches POLYPHONICALLY produces sounds the source tunes never
contained, and the best case is any ring-mod patch (found by ear on Commando's
`0DFB 15 - steady`, the metallic bell; control byte $15 = gate + triangle + ring).

Why: ring mod is a CROSS-VOICE effect (voice 1 folded by voice 3's oscillator, 2 by 1,
3 by 2), and a patch stores no modulator frequency; in the tune the composer played the
bell monophonically and hand-set the modulator per hit. Under the patch synth's
round-robin allocation, each chord note's modulator IS another held note, so:

- Harmony becomes timbre: sidebands sit at f_carrier +- f_modulator, so every note's
  partials depend on the other notes held; equal-tempered ratios make them inharmonic
  (real bell-cluster physics), and PAL register quantization adds cents-level beating.
- Ghost memory: oscillators keep running after release (the envelope silences the
  output, not the phase accumulator), so previously played notes keep modulating the
  sounding ones; the instrument's color depends on play history.
- Allocation roulette: oldest-steal permutes who-modulates-whom per retrigger; the same
  chord voices differently depending on strike order.

This is the one-chip argument made audible: ring, sync, and the shared filter couple the
voices, which is exactly why the chip is modeled as ONE unit (per-voice render-and-sum
could not produce these patches at all). Siblings worth
playing the same way: hard-sync patches (Commando's `43`, Delta's bass), combined
waveforms (Kentilla/Ghouls `51`), and filter patches (all routed voices share the one
filter). A future patch-format extension could OPTIONALLY pin a modulator frequency per
patch (what the composer did); the unpinned behavior is the more interesting instrument.

## Extraction caveats (fix if this becomes a real extractor)

- A tune that errors mid-run is extracted from what played until then; no tune can
  stop either host's time (every frame adds at least `MIN_FRAME_CYCLES`, or errors), and
  since 2026-12-13 `Extractor` also ends a run after more frames than the window can
  hold, so a later change to a host cannot hang it.
- Only one subsong per call; other subsongs of the same file give other instrument sets.

- Gate-retriggered arps count each chord step as a note: inflates counts, does not
  affect clustering.
- Galway-style gateless articulation needs a second segmentation pass keyed on test-bit
  restarts and octave-scale frequency jumps.
- Velocity/accent layers of one instrument (same programs, different ADSR) are not
  merged yet.
- siddump timing is frame-granular; sub-frame write order inside a program is not
  observed (fine for patches, which are frame-rate programs anyway).
