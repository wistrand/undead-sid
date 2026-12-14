# Architecture: the playable instrument

`crates/sid-instrument/`: notes in, samples out, over one chip. It is the engine of the VST3
plugin in the sibling repository [undead-sid-synth](https://github.com/wistrand/undead-sid-synth)
and is kept here because it depends only on `sid-core` and is testable without a host.

The module header of `crates/sid-instrument/src/lib.rs` states the caller-facing rules.
This file holds the design and the reasons. Where the two disagree, the code is right.

## Shape

```
note_on / note_off / set_patch / set_pitch_bend / set_level / set_model     (between renders)
        |
Instrument::render(out)
  per stretch of samples up to the next modulation tick:
    targets()   the 25 register values the patch and the held notes call for now
    flush()     enqueue only the registers that differ from what the chip last got
    SidRunner::process    clock the chip, resample
  then the C64 output path and the output level ramp
```

| Piece              | Where (`src/lib.rs`)                  | Role                                                                  |
|--------------------|---------------------------------------|-----------------------------------------------------------------------|
| `Patch`            | `Patch`, `VoicePatch`, `Modulation`   | what a musician sets: three voice rows, the shared filter, movement   |
| `Program`          | `Program`, `PulseProgram`, `PitchProgram` | optional per-note register program in place of waveform and movement |
| voice allocation   | `Instrument::note_on`                 | which of the three voices a note takes                                |
| register targets   | `Instrument::targets`                 | patch + notes + tick age to register values; all the sound logic      |
| register diff      | `Instrument::flush`, `Chip::written`  | write only what changed; retrigger and reset sequences                |
| pitch              | `freq_register_fine`, `TOP_OCTAVE`    | 1/256-semitone pitch to the frequency register, by table              |
| two chips          | `Instrument::chips`, `set_model`      | both revisions allocated, only the active one clocked                 |

## Decisions and why

- **The instrument is a register diff, not an event translator.** Each render computes the
  full register state wanted and writes the difference. So any number of note and patch
  changes between two renders costs at most `MAX_WRITES_PER_RENDER` writes, the queue can
  be reserved once, and no write can be dropped. That is what keeps allocation off the
  audio thread and rules out stuck notes.
- **Changes land at the first sample of a render.** A caller that needs a sample-exact
  note or automation point ends one render there and starts the next. The plugin's
  `process` does this.
- **Block-size independence is a tested property.** Output depends only on the calls and
  the sample positions they are made at. The modulation tick clock counts rendered
  samples for that reason, and `render` clocks in stretches that end on ticks.
- **Modulation steps `TICKS_PER_SECOND` times a second**, like the frame-driven players
  the chip was written for. Stepped pitch and pulse width are part of the sound;
  smoothing them would be a different instrument.
- **Modulation and programs are functions of a note's age in ticks.** No per-voice phase
  state exists beyond the age, so a patch change mid-note cannot leave stale state.
- **Pitch uses an integer table and linear interpolation between semitones**, never
  `powf`: the chip's determinism rule (see `CLAUDE.md`, "Invariants") covers the note path.
  The interpolation is within a cent.
- **The volume register is written once, at construction, and its DC step is rendered
  away.** Changing it thumps on the 6581. Output level is a gain after the chip.
- **`Program` is its own fixed-size type, not `sid-player`'s `Patch`.** The audio thread
  needs fixed size and no allocation; `PatchSynth::frame` allocates. The plugin repository
  converts an extracted patch to a `Program`. What that conversion drops is listed in
  [research-sid-instruments.md](research-sid-instruments.md).
- **A program replaces waveform, pulse width and modulation on all three voices**;
  envelope, tuning, filter, bend and level stay the patch's. All of it runs on
  after the release, as `PatchSynth`'s does (2026-12-14): a tune's drum is often gated for
  one frame and plays its noise burst and pitch movement after it.
- **A program can clear the gate itself and cut the envelope** (2026-12-14):
  `Program::gate_ticks` clears the gate that many ticks into a held note, and
  `Program::cut` replaces the patch's envelope registers a number of ticks after the
  note-off. Hubbard's players end every note by zeroing the envelope; without the cut a
  tail rings at the release the note started with, for seconds. The envelope is
  otherwise the patch's: the cut is the one exception.
- **`PitchProgram::Table` is `sid-player`'s pitch table at fixed size** (2026-12-14):
  `PROGRAM_PITCH_STEPS` steps, one a tick, each an offset from the note or a frequency
  register value, then hold, loop from a step, or a register slide. Same reading as
  `PatchSynth::pitch_reg`, so what the reconstruction check measures is what the
  instrument plays. `Arp`, `Fall` and `Vibrato` stay: the plugin's stored format 1 has
  them. A register step ignores tuning and bend, as a drum's noise tick did in the tune.
  A `Program` is a few hundred bytes now, where it was forty.
- **A tied note keeps no state but one flag.** `Voice::slide_over` ends a pitch table's
  slide when a note is tied on during it, as `PatchSynth::retune_voice` does; everything
  else is still a function of the note's age.
- **`Program::speed` shortens the tick, it does not skip steps** (2026-12-14). A tune
  whose player ran several times a frame has programs written a call apart. While such
  a program is the patch's, `Instrument::tick_samples` divides the tick, so every step
  is played. It applies to the whole instrument, since ages are counted in ticks, and
  the release time is scaled so that it stays the same in seconds (`release_ticks_at`).
  A tick is a whole number of samples, so a speed that does not divide the tick is
  off by less than a sample a tick.
- **Idle voices are parked.** Once a voice's release has run out (timed from the datasheet
  release time, `release_ticks`), its release rate is written as 0. The envelope steps
  when a free-running counter equals the current rate's period and the gate does not
  reset that counter, so a fast attack after a slower idle rate waits for the counter to
  wrap, about 33 ms. With attack 0 and release 6 that hit 97 % of notes. Rate 0 has the
  shortest period, so a parked voice starts any attack at once. Register writes only;
  `sid-core` is unchanged.
- **Reset uses the test bit**, which the chip model drains the envelope with (a settled,
  measured fact: see "Chip model: settled facts" in
  [architecture-chip.md](architecture-chip.md)).
- **Velocity is ignored.** The chip has no per-voice level.

## Invariants

Local to this crate. The global ones are in `CLAUDE.md`.

- Never allocate, lock or do I/O after `Instrument::new`.
- Never enqueue more than `MAX_WRITES_PER_RENDER` writes in one `flush`.
- Never let output depend on how the caller splits its blocks.
- Never use host libm in the note or sample path.
- Never write the volume register after construction.
- With every `Modulation` field at its default and no `Program`, the register writes of a
  held note never change after the note-on: additions to movement must default to off.

## Known limits

- A note that retriggers or steals a voice that is still sounding can start up to 33 ms
  late, as on the chip. So can a note within 33 ms of the moment a voice parks, and the
  first notes after a chip-model switch. A cure needs look-ahead (the players' hard
  restart, two frames early) or allocating parked voices first; the second changes which
  voice a note lands on. Open.
- Modulation is shared by the three voices. Only the voice rows and filter routing are
  per voice.
- Notes above A#7 clamp to the register's maximum and sound flat.
- PAL clock only.
- `Instrument::note_on_tied` moves a held note to another pitch with no new gate
  (2026-12-14), for a song's tied notes (`SongNote::tied`). The caller says which note
  it is tied to: with three voices, an overlap alone cannot tell a legato line from a
  chord. The pitch movement runs on; a tied note that should start a movement of its
  own (another patch in the song) cannot, an instrument having one patch.
- The tick clock is not restarted by a note-on, so a program's first step lasts between
  one and two ticks. On a drum whose steps are one tick long the hits come out uneven
  (found on Commando, 2026-12-14). Open.
- Changing to a patch whose program has another speed mid-note re-reads sounding notes'
  ages in the new tick length.
- Events between renders are not ordered in time: two changes before one render both land
  on its first sample.

## Verifying

```bash
cargo run --release -p sid-instrument --example render_chord -- [6581|8580] [out.wav]
```

The unit tests in `src/lib.rs` cover pitch, allocation and stealing, the write bound,
block-size independence (plain, modulated, and with a program), each modulation part,
each program part (the pitch table's three endings, the program speed, the program's own
gate and the envelope cut among them),
release behaviour and parking.
