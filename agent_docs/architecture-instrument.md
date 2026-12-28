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
| voice allocation   | `Instrument::note_on`, `takes_notes`  | which of the three voices a note takes                                |
| a stacked note     | `Patch::stack`                        | a note takes all three voices, each on its own row; the chip holds one note |
| ring, sync, sweep  | `Patch::is_source`, `lead`, `sweep`   | which voices only modulate another, whose note they follow, the one-shot pitch sweep |
| register targets   | `Instrument::targets`                 | patch + notes + tick age to register values; all the sound logic      |
| register diff      | `Instrument::flush`, `Chip::written`  | write only what changed; retrigger and reset sequences                |
| noise refill       | `Chip::emptied`, `empties`            | a test-bit pulse before a note on a marked voice, 8580 only           |
| gate timing        | `set_tight`, `flush_tight`, `Timing`  | hold a gate edge until the envelope can act on it                     |
| pitch              | `freq_register_fine`, `TOP_OCTAVE`    | 1/256-semitone pitch to the frequency register, by table              |
| two chips          | `Instrument::chips`, `set_model`      | both revisions allocated, only the active one clocked                 |
| display            | `registers`, `envelope`, `held_note`  | what the chip was last sent, envelope levels, held notes; safe to call on the audio thread |
| a note as writes   | `note_writes`, `Chip::log`            | one note of a patch as the register writes sent to the chip, for a capture of the granular engine ([plan-granular-sid.md](plan-granular-sid.md)); allocates, never on the audio thread |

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
- **All parts of a program step on the same ticks** (`Voice::whole_ticks`, 2026-12-15).
  The note-on's own part of a tick is not counted, so the first step of waveform, pulse,
  pitch and gate sounds for that part and its full length. Never give one of them
  another clock: until this date the waveform alone waited, and a drum's noise and tone
  swapped pitches. The pitch sweep reads the same count.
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
- **A program holds what version 1 of the patch format added** (2026-12-22): envelope
  values written under a held gate (`Program::envelope`, `PROGRAM_ENVELOPE_STEPS`), a
  cutoff table (`Program::cutoff`, `PROGRAM_CUTOFF_STEPS`, hold or loop) and
  `PitchStep::Units`, a pitch step in register steps from the note. Still functions of
  the note's age. A released note keeps the envelope it had reached, and its release
  time is that envelope's (`Instrument::release_of`), or parking would cut the tail.
  The chip has one filter, so the note started last moves the cutoff, and goes on
  after its release, as `PatchSynth`'s filter owner does. Not held: the modulator, the
  routed-only filter (resonance and modes stay the patch's knobs).
- **A program can hold several chords** (2026-12-23): `Program::chords`, up to
  `PROGRAM_CHORDS` pitch tables of `PROGRAM_CHORD_STEPS` steps beside the table in
  `pitch`, for an instrument whose notes arpeggiate different chords
  (`Song::with_chords_on_notes` in `sid-player`). `Instrument::note_on_chord` says which
  a note plays; `note_on` is chord 0, the table in `pitch`, and so is a chord the
  program has not. A tied note keeps the chord of the note it is tied to. `sid_player::song::CHORDS_MAX` and `CHORD_STEPS_MAX` are set to match the two sizes,
  and a change to one side is a change to both. The plugin does not save the chords
  (decided 2026-12-23, see the design doc): they are not part of a published format,
  so the sizes can still change. Only a program whose pitch is a table reads
  the chord. Nothing names a chord other than the first yet: never from a note's
  velocity ([design-arpeggio-chords.md](design-arpeggio-chords.md)).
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
- **A voice with ring or sync on is a carrier, and the voice before it is its source**
  (2026-12-15). On the chip voice 1 listens to voice 3, 2 to 1 and 3 to 2, and a note
  takes whichever voice is free: with the control bits alone the timbre would change with
  the chord and with the voice a note lands on. So while `VoicePatch::ring` or `sync` is on:
  - Never give a source a note. `note_on` skips it, `set_patch` releases the note of a
    voice that becomes one, and with three sources a note-on does nothing.
    `Instrument::takes_notes` and `note_voices` tell a caller that spreads notes over
    several chips: a source never holds a note, so "holds none" does not mean free.
  - Never gate a source. Its oscillator runs all the same, which is all ring and sync
    read. Rendered on both chip models: silent with no note, and under its carrier's note
    its waveform and envelope settings change nothing above 1e-4 of full scale.
  - A source runs at its carrier's note plus its own tune, with the arpeggio and vibrato
    of that note's age and the bend, so the interval holds across the keyboard. A source
    that is a carrier too passes on the note it follows (`Patch::lead`).
- **The pitch sweep moves the carrier alone** (`Patch::pitch_sweep`,
  `pitch_sweep_ticks`, 2026-12-15), linear in pitch, from the note's age. Moving both
  would transpose the sound; the changing interval is the effect. It is in modulation
  ticks because that is when pitch moves at all. A voice that is source and carrier at
  once does not sweep.
- **A program ignores the ring and sync switches, the source rule and the sweep.** Its
  control steps carry a tune's own ring and sync bits, as before. Applying the source
  rule to them would be truer to the tune and would change how saved projects play: the
  user's decision, not made.
- **Idle voices are parked.** Once a voice's release has run out (timed from the datasheet
  release time, `release_ticks`), its release rate is written as 0. The envelope steps
  when a free-running counter equals the current rate's period and the gate does not
  reset that counter, so a fast attack after a slower idle rate waits for the counter to
  wrap, about 33 ms. With attack 0 and release 6 that hit 97 % of notes. Rate 0 has the
  shortest period, so a parked voice starts any attack at once. Register writes only;
  `sid-core` is unchanged.
- **An idle instrument sleeps** (2026-12-28). A chip costs the same silent as sounding,
  and an idle plugin instance paid for a whole one. `render` now stops clocking the chip
  and writes zeros once nothing is held, ringing out or waiting, every envelope on the
  chip is at zero, every voice is parked on the chip, and the output after the C64 path
  has stayed under `SLEEP_FLOOR` for `SLEEP_AFTER_MS`. `Instrument::is_asleep` reports
  it, for a host that can mark its output silent.
  - The chip is frozen, not run ahead: oscillators and envelope counters are where they
    stopped when the next note comes. An idle chip's phase was never the player's to
    choose, so nothing is lost; the modulation ticks run on.
  - It is decided on the ticks only, so the output does not depend on the block size.
    A note, a patch, a model, a reset or `set_tight` wakes it at the next sample.
  - `SLEEP_AFTER_MS` is longer than an envelope counter's 33 ms wrap. Without that
    the chip stopped right after the parking write, before the counter had come round,
    and the next note waited for it (found by `a_note_on_a_silent_voice_starts_at_once`).
  - The floor is a threshold because the output path decays toward zero and does not
    reach it: about 200 ms from the envelope's zero to the floor at 48 kHz (measured
    2026-12-28, the default patch, both chips). What is cut is under the floor.
  - Not the same samples as before across an idle stretch: the note after one starts
    from other oscillator phases. `sid-core` is unchanged.
- **`Instrument::set_tight` times gate edges to the envelope's rate counter**
  (2026-12-15, off by default). A 16th-note line "shuffled": the counter free-runs and is
  compared for equality, so a gate raised while it is past the attack's period waits for
  a wrap, about 33 ms, and one raised below it starts at once. The chip model is right
  and stays; the writes are timed (`Instrument::flush_tight`).
  - If the counter is below the new phase's period the edge is written at once. If not,
    the rate in force is set to the one with the next period above the counter, and the
    edge is written at the cycle the counter is back at zero. No look-ahead is needed.
    It costs the old sound one envelope step.
  - The wait is at most the gap between two periods, so it depends on the slowest rate
    the old note was in: 0.1 ms for rates 0 to 8, 1.2 ms for 9 to 12, 7.9 ms for 13
    and 14, 11.9 ms for 15. Measured over 400 moments each for releases 13, 14 and 15:
    7.9, 7.9 and 11.9 ms, against 33.2 ms with the switch off.
  - Note-offs had the same fault: with a release faster than the decay, up to 33 ms.
    They wait the same way. So does parking.
  - A waiting note holds back all of its voice's registers, and the pitch of its sources,
    or the old tail would jump to the new note first.
  - A note that started late ends as much later, so one shorter than its wait still
    sounds for its length. `held_note` says None from the note-off on.
  - `reset`, `all_notes_off` and becoming a source drop a waiting note. A chip switch or
    turning the switch off starts it again if it is held and drops it if not.
  - A program's own gate clear and envelope cut are the tune's register timing and are
    not timed, only moved behind the start of a note that waited past them. Ticks count
    from the note-on, so a program called several times a frame can lose its first steps
    to the wait.
  - The wait is instrument state (`Timing`) and `render` stops at the sample it ends in
    (`Instrument::due`). Never write a waiting voice from `written` alone, and never
    decide anything in `flush_tight` from how long a render is.
- **Reset is not a register write.** It calls `SidRunner::clear_envelopes`, which empties
  the envelopes and restarts their rate counters, and pulses the test bit for
  `TEST_CYCLES` to zero the oscillators. The test bit does not touch the envelope on
  the chip (see "Chip model: settled facts" in
  [architecture-chip.md](architecture-chip.md)), so no sequence of writes silences it at
  once. The counters restart so that tight timing knows where they are after the test
  cycles: with them free-running, a note right after a chip switch waited 33 ms.
- **A note starts with a noise register that can sound (2026-12-28).** On the 8580 a
  control value with noise and pulse together empties the voice's noise register, and
  only the test bit fills it ([architecture-chip.md](architecture-chip.md), "Chip model:
  settled facts"). A tune's player sets the test bit somewhere; an instrument played by
  hand never did outside a reset, so one note of a tune's drum left every later noise
  note on that voice silent, whatever patch followed. `Chip::emptied` marks a voice when
  such a value is written to it, and `flush` pulses the test bit for `TEST_CYCLES` before
  the next note-on of a marked voice, on the 8580 only.
  - At the note-on and nowhere else: within a note the chip's rule stands, so a program
    that goes from noise + pulse to noise is as silent as on the chip.
  - A patch that never selects noise with pulse marks nothing and is sample for sample as
    before.
  - The test bit also zeroes the oscillator, and with `set_tight` on it ends what the
    voice was still sounding before the new note's gate (up to 33 ms early). Both only
    on a marked voice.
  - A voice is marked by the write, not by the chip's state: an idle voice carries the
    program's first step and is marked too.
- **Velocity is ignored.** The chip has no per-voice level.

## Invariants

Local to this crate. The global ones are in `CLAUDE.md`.

- Never allocate, lock or do I/O after `Instrument::new`.
- Never enqueue more than `MAX_WRITES_PER_RENDER` writes in one `flush`.
- Never let output depend on how the caller splits its blocks.
- Never use host libm in the note or sample path.
- Never write the volume register after construction.
- With every `Modulation` field at its default, no pitch sweep and no `Program`, the
  register writes of a held note never change after the note-on: additions to movement
  must default to off.

## Known limits

- With `set_tight` off, a note that retriggers or steals a voice that is still sounding
  can start up to 33 ms late, as on the chip. So can a note within 33 ms of the moment a
  voice parks, and the first notes after a chip-model switch. With it on, 12 ms at most.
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
- `Instrument::registers` is for display. It reads `Chip::written`, never `targets`, which
  is already the new note while a held-back one waits. Accepted (2026-12-15): a write
  queued some cycles ahead shows slightly early, and of several writes to a register in
  one render only the last shows, so a gate off and on again within it is not seen.
  During a wait the envelope registers hold the rates that shorten it, not the old
  note's.
- A stacked patch (`Patch::stack`, 2026-12-27, asked for by the plugin so that a key, and
  the note its grains are made from, can be three rows in one chip). No voice is a
  source: `Patch::is_source` is false for all, `note_voices` is 3, and a row with ring
  or sync listens to the row before it as that one sounds, gated and on its own
  envelope. A program runs on all three alike. With `set_tight` each voice's gate waits
  for its own envelope counter, so the three can start up to 12 ms apart. Oscillators
  are not reset at a note-on (only `reset`, `set_model` and a note on a voice whose noise
  register was emptied use the test bit), so the
  phase between rows is whatever the free-running oscillators have; in `note_writes`,
  on an instrument that has played nothing, equal rows start in phase and are one wave
  three times as loud. `.sidpatch` has no word for a stack: see
  [plan-sidpatch-v1.md](plan-sidpatch-v1.md).
- `VoicePatch::fine` (2026-12-27, asked for by the plugin for rows a few cents apart) is
  cents on top of `tune`, held to `FINE_MAX` either way and added where the tune is, so
  a program's pitch takes it as it takes the tune and an absolute step ignores both.
  Pitch is counted in 1/256 semitone, so a cent is 2.56 of those and the value rounds
  toward zero: steps of about 0.4 cent. Below C4 the frequency register is coarser
  than that: one step is about 0.06 Hz at every pitch, 1.5 cents at C2 and 3 at C1.
  Two rows beat at a whole number of register steps, so the slowest beat is one in
  17 s and a fine tune smaller than a step is none.
- `note_writes` runs a whole instrument, both chips settled first, to get one note's
  writes: the gate timing of `set_tight` reads the chip's envelope counter, so the
  writes cannot be had without a chip. Its note starts at the start of a tick and with
  the pitch bend at rest. The writes move with the sample rate, as the instrument's do.
- A program that goes from noise + pulse to noise inside one note is near silent on the
  8580 on every note: the register is filled at the note-on and emptied again by the
  program's own first step. That is the chip's answer for those registers, and a tune
  that sounded there set the test bit between, which a program does not carry (gate and
  test bits of its wave steps are ignored).
- The noise refill follows what was written, not the chip: the 6581 is marked and never
  pulsed, and a voice stays marked until it gets a note or the instrument is reset.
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
release behaviour, parking, a noise note after a patch that emptied the 8580's noise
register (both timings, both chips), sleep (when it starts, that the chip stops, that a note and a
patch wake it, that a silent held note does not sleep, block-size independence across a
sleep), and for ring and sync the control bits, the source rule, the
sweep and a source's silence on both chips. For `set_tight`: 16ths at five releases on both
chips, a note soon after parking and one shorter than its wait, what drops a waiting note,
a program's own timing, block-size independence and the write bound. For `registers`: the
values after a note-on, before the first render, after a chip switch and during a wait, and
that reading them changes no sample.
