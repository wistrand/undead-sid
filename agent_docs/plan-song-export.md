# Plan: song export (a tune as MIDI plus its instruments)

Export an editable Standard MIDI File of a tune's notes together with the instruments
`sid-player` already extracts from it, so the piece can be edited in a DAW and played with
sounds taken from the tune. Status: steps 1 to 3 built, step 4
under way, step 5 built in the plugin repository (2026-12-14), step 6 not decided.

The idea is not new: converting SID tunes to MIDI dates to 1995, and other projects
combine instrument detection with MIDI export. The aim here is one automatic,
driver-independent path that gives notes and playable patches together and measures how
close the reconstruction is. Never describe the result as lossless.

## Rules that shape the work

- Never read the source of, or run, another SID tool that contains or derives from a SID
  emulator or player, including as prior-art review of other SID-to-MIDI or instrument-extraction
  projects: [CLAUDE.md](../CLAUDE.md) "Invariants" forbids it. Prior art is consulted at
  the level of public documentation and file formats only. The rule applies without
  checking whether a given tool embeds an emulator, because checking means reading its
  source.
- Never commit an export or a fixture made from a third-party tune. Notes, patches, MIDI
  files and reference audio made from a tune are tune-derived data. Tests use hand-
  assembled synthetic tunes (as the tests in `crates/sid-player/src/extract.rs` do) and the
  original tunes in `docs/tunes/`.
- Never add a dependency here for this. A Standard MIDI File is simple enough to write by
  hand. Anything that needs a library (ZIP with compression, JSON parsing) belongs in the
  plugin repository, which has a dependency budget.
- Never change `Cfg::soasc()` for the reconstruction check. The check reads it as it is;
  its numbers are not harness ratios and are never compared with them.
- Always keep the existing `extract` and `Extractor::finish` results unchanged. The
  plugin calls `finish_song`, for its patch list as well as its export (checked
  2026-12-16): a change to the song changes what its list shows for a tune loaded anew.
  Its saved states hold the program itself and do not change.

## Where things stand (checked against the source, 2026-12-14)

| Fact                                                                                         | Where                                         |
|----------------------------------------------------------------------------------------------|-----------------------------------------------|
| A note starts at a gate-on and nowhere else. Legato without a gate is one note.              | `extract.rs`, `Extractor::frame_inner`        |
| A note keeps per-frame control, frequency and pulse width, plus envelope and filter, and since step 1 its voice and the cycles of its gate writes. | `extract.rs`, `Note` |
| A note ends, as a note of the song, at its gate-off, or at its envelope cut if it is gated briefly. It is observed for `TAIL_FRAMES` after the gate. | `extract.rs`, `Extractor::observe`, `ends_at_cut` |
| `Extractor::finish` returns patches and note counts only; `finish_song` returns the notes too. | `extract.rs`                                  |
| A note's root is its first pitched frame, its lowest pitch if it is an arpeggio, or the pitch it settles on if it starts off the tune's scale; in a song also if most of it is on another pitch. Its pitch table counts from it. | `extract.rs`, `pitch_program`, `settled`, `scale_tuning` |
| Observation is once per call of the tune's player, or once per frame where the calls cannot be told (see "Calls, not frames"). | `extract.rs`, `Extractor::frame` |
| The clock is PAL, as a literal, in the extractor and in `midi_to_reg`.                        | `extract.rs`, `patch.rs`                      |
| Window length and patch count are arguments. The 60 s and nine patches are the plugin's choice. | `Extractor::new`; `sid_params::tune` in the plugin repository |
| `.sidpatch` is a bank: one patch per line.                                                    | `patch.rs`, `Patch::parse_file`               |
| `PatchSynth` plays any patch per note on one chip with the full programs. It chooses the voice itself. | `patch.rs`, `PatchSynth::note_on` |
| One chip only, in both repositories.                                                         |                                               |
| The plugin plays one patch per instance, ignores the MIDI channel and has no program change. | plugin repository                             |
| An export plays right in REAPER on Linux and in Ableton Live on macOS (user, 2026-12-14). No other host or platform is tried. | plugin repository |

## Split between the repositories

Principle: `undead-sid` owns everything that is a pure function of the tune's bytes. The
plugin repository owns packaging, user interface and host behaviour.

| Piece                                                                                   | Owner                                   |
|-----------------------------------------------------------------------------------------|-----------------------------------------|
| Note records from the extractor                                                         | `undead-sid`, `sid-player`              |
| Root-note inference, legato and retrigger handling, separating modulation from notes    | `undead-sid`, `sid-player`              |
| Standard MIDI File writer: bytes out, no I/O                                            | `undead-sid`, `sid-player`              |
| An example tool writing `song.mid` and one `.sidpatch` bank                             | `undead-sid`, `sid-player` examples     |
| Reconstruction check                                                                    | `undead-sid`                            |
| `mapping.json`, the ZIP package, optional reference audio                               | plugin repository                       |
| Export action in the web page and the standalone                                        | plugin repository                       |
| Loading a bank, program change, MIDI channel routing                                    | plugin repository                       |
| Multitimbral playback: engine                                                           | `undead-sid`, `sid-instrument`          |
| Multitimbral playback: host wiring                                                      | plugin repository                       |

The plugin repository owns its own plan for its rows. This file is the owner of the song
representation and of the MIDI layout, which the plugin's package describes.

## The song representation

As built in step 1 (`crates/sid-player/src/song.rs` is authoritative):

```rust
pub struct SongNote {
    pub start_cycle: u64,   // the gate-on write's own cycle, not the frame boundary
    pub end_cycle: u64,     // the gate-off write's cycle; the envelope cut's for a briefly gated note
    pub voice: u8,          // 0..3, the physical voice
    pub chip: u8,           // the SID chip, 0 the first
    pub root: Option<u8>,   // MIDI note number
    pub tuning_cents: i16,  // root's offset from A = 440 Hz; up to 100, the root being on the tune's own scale
    pub patch: Option<usize>, // index into Song::patches
    pub tied: bool,           // no new gate: tied to the note before it on the voice
    pub restarts: bool,       // tied, with a pitch movement of its own that starts here
}

pub struct Song {
    pub clock_hz: u32,
    pub frame_cycles: u32,    // between two calls of the tune's player
    pub duration_cycles: u64,
    pub chips: u8,            // how many SID chips the tune is written for
    pub patches: Vec<Patch>,
    pub notes: Vec<SongNote>,
}
```

Decisions:

- One timebase: absolute chip cycles, as the register stream already has.
- The physical voice is kept on every note. MIDI track and channel are a layout choice
  made at export, never the stored identity.
- A patch index is stable for one extraction and is assigned at clustering. Never derive
  identity from a patch name.
- Every note gets a patch. When there are more clusters than the caller asked to have
  ranked, the rest are still in `Song::patches`; the limit only says how many the old
  `finish` result returns.
- A note that cannot be classified is kept with no patch, not dropped. In the file it is
  on the `midi::UNCLASSIFIED` track.
- The chip is kept on every note, next to the voice, since 2026-12-21. A voice number is
  a voice of that chip: never fold the two into one index, and never move a note to
  another chip, whose filter and neighbouring voices are not its own.
- The clock is a field. Since 2026-12-18 the extractor runs a tune on the machine its
  header names, so an NTSC tune's song has the NTSC clock, 60 frames a second and note
  names from that clock (before, they came out about 65 cents flat and 17 % slow). What
  that asks of a consumer is in "PAL and NTSC" in
  [architecture-player.md](architecture-player.md).
- Automation (filter cutoff and routing over time, pitch residuals) is not in the first
  version. See "Open questions".

## MIDI layout

- Type 1 file. Track 0 carries tempo and text only.
- Default: one track per patch, in bank order, so track N plays line N of the `.sidpatch`
  file and no mapping file is needed to use the pair. Track names are the patch names.
- Alternative: one track per physical voice, for fidelity work.
- A song for several chips: "Tunes for several chips" below.
- Timing is absolute and unquantized: a fixed tempo and a tick resolution chosen so one
  tick is a millisecond. Cycle-to-tick conversion uses integer arithmetic with one
  rounding rule. Tempo inference is a later, separate feature.
- Pitch: `frequency = F * clock_hz / 2^24`; root is the nearest note of the tune's own
  scale (`scale_tuning`), which the file does not carry: a tune 25 cents flat plays 25
  cents sharp from its file, in tune with itself. A frequency
  of zero, a noise-only note and a pitch outside MIDI's range are each handled
  explicitly, never by clamping silently.
- Channels: 16 per file. More than 16 patches need a stated policy (open). Channel 10 has
  no special meaning here.
- Recurring modulation stays in the patch. Three pitches alternating every frame are one
  held note with an arpeggio patch, not a stream of notes. Never export the same
  modulation both as notes and in the patch.
- Program changes are not written until the plugin defines a bank mapping.

## Tunes for several chips

Built 2026-12-21. A tune for two or three SID chips is one song: the notes of every chip,
each with its chip, and one bank.

- One bank, because composers use an instrument on more than one chip. Measured on all
  364 such files of HVSC 85, 60 s each: 233 have an instrument that two chips play, and
  2,575 of the 17,816 instruments found are shared. A bank per chip would list those
  twice under different numbers.
- The extractor follows each chip's registers on their own (`Chip` in `extract.rs`) and
  clusters the notes of all chips together.
- An instrument is one chip, so each chip's notes are for an instance of their own.
  `Song::of_chip` gives one chip's notes as a song for one chip, with the whole bank, so
  a patch index means the same in each.
- `Layout::ByPatch`: the first chip's tracks, then the second's, then the third's. For
  each chip one track for every instrument it plays, in bank order, named
  `sid 2: lead-3`. `MidiFile::chips` has each track's chip and `MidiFile::patches` its instrument, for
  a consumer that builds one player a track: never read either from the name. With several chips track N
  is no longer line N of the bank: the name carries the instrument, whose number is its
  line. Channel is the instrument's index modulo 16, as for one chip.
- `Layout::ByVoice`: three tracks a chip, named `sid 2 voice 1`, on channels 0 to 2,
  3 to 5 and 6 to 8.
- A song for one chip is written exactly as before.
- `recon::replay` and `recon::compare` take one chip's worth: of a song for several
  chips the first chip's notes. `song_check` runs them on `Song::of_chip` for each chip
  against `recon::original_chips` and prints a report a chip.
- `with_chords_as_notes` keeps a chord's notes on their chip.
- Checked against the code before it, which read the first chip alone: on 61 of the
  files the first chip's gate, waveform and pitch agreement (`song_check`, 60 s) is
  the same to 0.1 of a percentage point, though the bank is now shared with the other
  chips. Pulse width and cutoff error moved in 8 files, by under half a point of full
  scale except Jump, whose pulse width error went from 1.0 % to 5.7 %: a cluster's
  pulse width is the median over its notes (`merge`), and the other chip plays the same
  instrument at another width. The cost of one bank, as designed: pulse width is kept
  as a property of the instrument, not of the note.
  Acid Storm's first chip agrees on pitch in 77 % of frames either way: that is the
  tune (106 instruments in a minute), not the other chips.
- Checked: all 364 files export without error; 6 of them have notes on one chip only
  in their first minute. Honey Pie: gate, waveform and filter routing agree on 100 % of
  frames on both chips, pitch on 99.4 % and 100 %.
- Not done: the mix. Each instance has its own output and the level and panning between
  them are the user's. Open, with the plugin: how an instance is told which chip it is,
  and whether one instance should hold several chips.

## Reconstruction check

The export is judged by playing it back and comparing with the original, in two layers:

| Layer     | Comparison                                                                                      |
|-----------|-------------------------------------------------------------------------------------------------|
| Registers | Per frame and voice: frequency error in cents, gate timing, waveform mismatch, pulse-width and filter differences; waveform and pitch of a released voice for `AFTER_GATE` frames |
| Audio     | Both register streams through `sid-core`, scored with `specmetric` (`Cfg::soasc()` read as is, no alignment); in the `song_check` example only |

Playback is `PatchSynth`, with one addition: a note-on that names the voice, so the
reconstruction uses the tune's own voice assignment and shared-filter and ring-modulation
relationships are kept. The check is deterministic and headless. The replay runs on PAL
frames and stamps its writes on frame boundaries, whatever rate the tune's player is
called at.

The envelope is compared since 2026-12-22 (`Report::envelope` under the gate,
`after_envelope` in the frames after it): until then a replay with every attack at its
slowest scored the same as the tune's own. What the first run showed is in
[findings-measurements.md](findings-measurements.md), "The envelope in the replay
check".

Ground truth for note boundaries and instrument identity exists only for synthetic tunes
and the original ones, where the generator knows them (`tests/score.rs`). Real tunes give register and audio distances only.

## Steps

Each step lands tested and leaves existing callers unchanged.

- [x] 1. Note records (2026-12-14). `crates/sid-player/src/song.rs` holds `Song` and
  `SongNote`; `Extractor::finish_song` and `extract_song` return them. Start and end are
  the cycles of the gate writes themselves. Root note: the pitch that makes the note's own patch give back what was
  heard, which is the pitch its patch's pitch program counts from (`pitch_program`).
  `root` and `patch` are options: no pitch for a silent or out-of-range frequency, no
  patch for a note of which no frame was observed. Tests on synthetic tunes: times,
  voice, pitch and patch of every note, two instruments on one voice, a note cut by the
  end of the run, both hosts, repeated runs identical, the old result unchanged.
- [x] 2. MIDI writer and example tool (2026-12-14). `crates/sid-player/src/midi.rs`
  (`to_midi`, `Layout::ByPatch` and `Layout::ByVoice`) and the `export_song` example,
  which writes `song.mid` and `song.sidpatch` into a directory. Tests: the bytes parse
  back to the same notes with a reader kept in the test code; scripted tunes for an
  arpeggio (one key, not one per step), a drum, two instruments on one voice, a long
  note, and a gate-less pitch change (then one note, the known error step 4 started
  from; now a tied note). Decided here: a note with no patch goes to one
  extra track named by `midi::UNCLASSIFIED`; a note with no pitch is left out and
  counted (`MidiFile::left_out`); a seventeenth patch wraps to the first channel and
  keeps its own track; in the voice layout a text event names the patch wherever it
  changes. Run on the two original tunes, 60 s each: `clean_room.sid` 863 notes and 10
  instruments, `kite_circuit.sid` 601 notes and 35 instruments, both valid format 1
  files.
- [x] 3. Reconstruction check (2026-12-14). `crates/sid-player/src/recon.rs`
  (`original`, `replay`, `compare`, `check`), `PatchSynth::note_on_voice` and
  `note_off_voice`, and the `song_check` example, which adds the sound distance.
  Baseline in "Baseline" below. Tests: unit tests on the synthetic tunes, and
  `crates/sid-player/tests/song_real.rs`, which always checks two of the original tunes
  (Clean Room, Kite Circuit) against floors a little under the baseline and checks ten fetched tunes when
  `.soasc/SID` is there (skipped otherwise; it writes no file).
- [ ] 4. Extraction quality, measured against step 3. Done: the pitch program as a
  table, which settles the arpeggio, drum, slide and vibrato faults of the diagnosis
  ("After the pitch table" below); notes tied under one gate and register slides
  ("After tied notes and register slides"); waveform steps and combined filter modes
  ("After waveform steps and filter modes"); the release ("After the gate"); glides and
  the tune's tuning; the envelope cut. Left: pulse width that runs on across notes,
  cutoff, the tunes still poor after the gate, the keys of notes that start on another
  pitch, and the splitting of instruments ("Against the score, and what splits the
  instruments"). The plugin side of the table
  is step 5's.
- [x] 5. Plugin repository: the export package and action (2026-12-14). Its own plan.
- [ ] 6. Multitimbral playback. Only after the user decides whether faithful single-chip
  playback is a goal. It changes the design of `sid-instrument`, where one patch and one
  program serve all three voices; see
  [architecture-instrument.md](architecture-instrument.md).
- [x] 7. The song as a file of its own, `.sidsong` (2026-12-28, a draft): its own plan,
  [plan-song-format.md](plan-song-format.md). `export_song --song` writes it.

## Baseline (2026-12-14)

First 30 s of subsong 0, `song_check`. Shares are percentages of the frames that could
agree; "pitch" is pitched voice-frames within 50 cents, with the median error in cents;
pulse and cutoff are mean errors in percent of full scale. "Sound" is the `specmetric`
band distance in dB between replay and tune on the 8580 model, unaligned, under
`Cfg::soasc()` read as is; "chips" is the same distance between the tune on the two chip
models. Neither is a harness ratio. A replay whose registers agree almost everywhere
still scores about 3 dB (the first synthetic tune: 3.26), because the replay writes on
frame boundaries and the tune inside the frame: read 3 dB as the floor.

| Tune                  | Notes | Instr | Gate  | Wave  | Pitch | Median | Pulse | Routing | Mode  | Cutoff | Sound | Chips |
|-----------------------|-------|-------|-------|-------|-------|--------|-------|---------|-------|--------|-------|-------|
| `clean_room.sid`      | 429   | 9     | 100.0 | 100.0 | 62.1  | 2.3    | 1.2   | 100.0   | 100.0 | 5.7    | 3.62  | 2.75  |
| `kite_circuit.sid`    | 295   | 29    | 100.0 | 100.0 | 73.9  | 5.9    | 3.8   | 93.6    | 100.0 | 10.7   | 6.66  | 3.61  |
| Commando              | 356   | 10    | 100.0 | 100.0 | 100.0 | 0.0    | 5.7   | 100.0   | none  | none   | 6.33  | 0.00  |
| Delta                 | 305   | 4     | 100.0 | 100.0 | 83.4  | 0.6    | 4.6   | 99.9    | 100.0 | 11.5   | 9.30  | 7.91  |
| Monty on the Run      | 98    | 9     | 100.0 | 100.0 | 71.9  | 19.5   | 13.1  | 100.0   | none  | none   | 6.72  | 0.00  |
| Cybernoid II          | 107   | 17    | 100.0 | 61.2  | 17.4  | 836.3  | 12.4  | 100.0   | 4.3   | 9.0    | 10.39 | 2.22  |
| Hawkeye               | 168   | 7     | 100.0 | 100.0 | 54.6  | 25.2   | 11.4  | 100.0   | 99.9  | 6.1    | 6.90  | 2.13  |
| Comic Bakery          | 415   | 9     | 100.0 | 100.0 | 98.1  | 0.3    | 0.8   | 100.0   | none  | none   | 4.53  | 0.01  |
| Wizball               | 32    | 1     | 100.0 | 100.0 | 100.0 | 0.0    | 6.3   | 100.0   | 100.0 | 3.1    | 7.51  | 14.00 |
| Bionic Commando       | 594   | 21    | 100.0 | 100.0 | 40.0  | 144.0  | 0.0   | 100.0   | 0.0   | 1.0    | 8.41  | 4.82  |
| Katakis               | 187   | 8     | 100.0 | 100.0 | 0.0   | 1300.1 | 0.1   | 99.9    | 100.0 | 9.3    | 16.15 | 7.43  |
| Great Giana Sisters   | 257   | 8     | 100.0 | 100.0 | 100.0 | 0.0    | 6.6   | 93.7    | 100.0 | 3.2    | 8.70  | 5.82  |

What the numbers say:

- Note boundaries and voices are right: gate agreement is 100.0 on every tune. Notes are
  segmented at the gate, so this was expected; it says nothing about legato.
- Pitch is the weak layer, and the "chips" column is 0.00 for unfiltered tunes, so it is
  not a usable scale there.

### Diagnosis (2026-12-14)

Per patch and per note, tune against replay, on the twelve tunes. Pitched voice-frames
more than 50 cents off, by the pitch class the extractor gave the note's patch:

| Class    | Patches | Notes | Pitched frames | Wrong | Share wrong |
|----------|---------|-------|----------------|-------|-------------|
| arpeggio | 44      | 289   | 6821           | 4992  | 73.2 %      |
| drum     | 19      | 447   | 2363           | 2351  | 99.5 %      |
| steady   | 54      | 2285  | 10725          | 913   | 8.5 %       |
| vibrato  | 15      | 221   | 4926           | 377   | 7.7 %       |

85 % of the wrong frames are in arpeggio and drum patches. Causes, each seen in the
frame dumps:

1. Arpeggio phase. `PatchSynth::frame` advances a note's frame counter before it reads
   the pitch program, so a replayed arpeggio starts on its second step. `clean_room.sid`
   plays 53, 57, 60 and the replay plays 57, 60, 53: every frame of its three arpeggio
   patches is wrong for this reason alone (0 of 1130).
2. Arpeggio speed. `classify` divides the whole note's length by the pitch changes seen
   in its first 16 frames, so a long note gets a slow arpeggio. Monty on the Run steps
   every frame and is extracted as `@2` and `@4`.
3. Arpeggio order. The offsets are kept as a sorted set. Cybernoid II plays 0, 9, 5 and
   Hawkeye 8, 0, 5; both replay ascending.
4. Drums are not falls. The drum class models a straight fall from above the note.
   What the tunes do is a per-frame table, often with the noise frames at a FIXED pitch
   whatever the note: Katakis plays 0, +12, 0, then noise at +16; Cybernoid II and
   Hawkeye put one noise frame at the same absolute pitch under every note. No fall
   reproduces that, and the root (taken as the lowest pitch) then starts the fall in the
   wrong place. Katakis's 13 semitones are this, not a root-note fault: all 183 of its
   pitched frames are in such patches.
5. Slides have no class. Bionic Commando's bass falls about 0.4 semitones a frame after
   a one-frame fixed pitch and is extracted as an arpeggio of 0, 1, 2, 3, 23 or as
   steady. Cybernoid II's rising sweep is extracted as a drum.
6. Vibrato. The period is fixed at 16 frames and the depth is half the note's whole
   pitch span. Monty on the Run's lead has a period near 8 and a third of the extracted
   depth.

Other layers:

- Waveform on Cybernoid II (61.2): the tune's program is `21`, `41` for four frames,
  then `21` held. `classify` stops a program at the first step that lasts four frames,
  so the patch is `21,41` and holds the wrong waveform.
- Filter mode on Bionic Commando and Cybernoid II: confirmed. The tunes set two mode
  bits at once (`$60`, `$30`) and `FilterProg` keeps one.

Legato, the item step 4 was written around, is not among the measured causes: gate
agreement cannot see it.

### After the pitch table (2026-12-14)

Causes 1 to 6 are addressed by one change. The extractor writes every pitch movement as
`PitchProg::Table` (`tab:` in a `.sidpatch`, grammar at the top of
`crates/sid-player/src/patch.rs`): one step a frame from the note-on, each step either
cents from the note or a frequency register value used whatever the note, then either
held or looped from a step. `pitch_program` in `extract.rs` builds it from the frames
the gate was set. `PatchSynth` reads a pitch program by the note's age, so the first
step sounds on the frame of the note-on. `Arp`, `Drum` and `Vib` are still parsed and
played, for files written before; `extract` no longer returns them.

- A loop is found by comparing register values: a player's arpeggio or vibrato returns
  to the same ones. It may follow a start that is played once (Cybernoid II's arpeggio
  `0,9,5,0,9,0` then `0,9,5` looped; a slide up into a vibrato).
- A frame is at a fixed pitch when every note of the instrument has the same pitch
  there (`fixed_frames`: within 0.3 semitones, three notes or more, at three pitches or
  more elsewhere). Katakis's and Cybernoid II's noise frames are found this way.
- A note is named after its first pitched frame, or after the lowest pitch if it is an
  arpeggio.

Same measurement as the baseline; routing, mode and cutoff are unchanged from it.

| Tune                  | Notes | Instr | Gate  | Wave  | Pitch | Median | Pulse | Sound |
|-----------------------|-------|-------|-------|-------|-------|--------|-------|-------|
| `clean_room.sid`      | 429   | 10    | 100.0 | 100.0 | 100.0 | 0.0    | 1.2   | 3.01  |
| `kite_circuit.sid`    | 295   | 41    | 100.0 | 100.0 | 100.0 | 0.0    | 3.1   | 4.66  |
| Commando              | 356   | 11    | 100.0 | 100.0 | 100.0 | 0.0    | 5.7   | 6.32  |
| Delta                 | 305   | 5     | 100.0 | 100.0 | 91.5  | 0.5    | 4.6   | 9.23  |
| Monty on the Run      | 98    | 9     | 100.0 | 100.0 | 98.4  | 0.4    | 14.9  | 5.50  |
| Cybernoid II          | 107   | 17    | 100.0 | 61.2  | 100.0 | 0.3    | 12.4  | 6.95  |
| Hawkeye               | 168   | 7     | 100.0 | 100.0 | 84.4  | 0.4    | 11.4  | 5.60  |
| Comic Bakery          | 415   | 11    | 100.0 | 100.0 | 100.0 | 0.2    | 0.8   | 4.43  |
| Wizball               | 32    | 1     | 100.0 | 100.0 | 100.0 | 0.0    | 6.3   | 7.51  |
| Bionic Commando       | 594   | 23    | 100.0 | 100.0 | 98.5  | 0.4    | 0.0   | 3.23  |
| Katakis               | 187   | 10    | 100.0 | 100.0 | 100.0 | 0.0    | 0.1   | 15.27 |
| Great Giana Sisters   | 257   | 9     | 100.0 | 100.0 | 100.0 | 0.0    | 6.6   | 8.71  |

What is left in pitch, from the frame dumps (wrong frames of the pitched ones):

| Tune             | Wrong       | Cause                                                        |
|------------------|-------------|--------------------------------------------------------------|
| Hawkeye          | 352 of 2630 | notes under one gate (voice 1)                               |
| Hawkeye          | 58 of 2630  | vibrato phase (voice 2)                                      |
| Delta            | 122 of 1438 | register slide longer than the table                         |
| Monty on the Run | 62 of 3826  | notes under one gate                                         |
| Bionic Commando  | 37 of 2409  | register slides merged across rates, and one that wraps      |

- Notes under one gate. Hawkeye's voice 1 keeps its gate set for the whole 30 s and
  plays the chords as four-frame steps; the chord sequence changes at frame 512. Monty
  on the Run's lead steps up a semitone at frame 64 of a note with its vibrato running
  on.
- Register slides. Delta's glide takes 1 off the frequency register on 79 frames of 80
  for 221 frames; Bionic Commando's bass takes a fixed amount off every frame whatever
  the note, to below zero, where the register wraps. Both are linear in the register,
  not in pitch.
- Vibrato phase. Hawkeye's vibrato (period 10, starting 16 frames into the note) starts
  at a different point of its swing on each note: the player does not reset its counter.
  The error is at most the vibrato's depth, 0.64 semitones here. A table read from the
  note-on cannot follow it. Left as it is: see "Known limits".

### After tied notes and register slides (2026-12-14)

- Tied notes. `cuts` in `extract.rs` cuts a note where its pitch steps by `TIED_STEP`
  or more between two stretches of `TIED_FRAMES` or more, on the same waveform. The
  song then has the first note and, from each cut, a note with `SongNote::tied` set: it
  starts at the frequency write, has the first note's patch, and its root is what the
  patch's pitch program, running on, must be put under to give the new pitch. The
  replay moves the pitch with `PatchSynth::retune_voice` and writes no gate. In the
  file a note runs `midi::TIE_OVERLAP_TICKS` into the note tied to it. A slower
  arpeggio is therefore notes on a steady instrument, not an instrument per chord.
  `TIED_FRAMES` is a choice (user, 2026-12-14: three frames), marked `PROVISIONAL`.
  Changed later the same day: a tied note can have a patch and a pitch program of its
  own, see "Calls, not frames, and tied notes with their own movement".
- A note's patch is read up to its first cut. A note is observed for as long as its
  gate is set, so that a voice that plays a passage under one gate is read to its end.
- Register slides. `TableEnd::Slide`: after the table's last step the register moves by
  a fixed amount every frame, wrapping, for a number of frames or for as long as the
  note is held (`tab:slide@D:`, `tab:slide@DxN:`). The amount is the same whatever the
  note, as it was in the tunes, and it is part of the instrument's identity.
- An arpeggio's root is its lowest pitch only if the pitch comes round again; a slide
  through a few semitones was taken for one before, which gave notes of one slide
  different roots.

| Tune                  | Notes | Instr | Gate  | Wave  | Pitch | Median | Pulse | Sound |
|-----------------------|-------|-------|-------|-------|-------|--------|-------|-------|
| `clean_room.sid`      | 429   | 10    | 100.0 | 100.0 | 100.0 | 0.0    | 1.2   | 3.01  |
| `kite_circuit.sid`    | 323   | 40    | 100.0 | 100.0 | 100.0 | 0.0    | 3.1   | 4.64  |
| Commando              | 356   | 11    | 100.0 | 100.0 | 100.0 | 0.0    | 5.7   | 6.32  |
| Delta                 | 305   | 4     | 100.0 | 100.0 | 100.0 | 0.5    | 4.2   | 9.05  |
| Monty on the Run      | 101   | 9     | 100.0 | 100.0 | 100.0 | 0.4    | 14.9  | 5.49  |
| Cybernoid II          | 107   | 15    | 100.0 | 61.2  | 100.0 | 0.3    | 12.4  | 6.95  |
| Hawkeye               | 543   | 7     | 100.0 | 100.0 | 97.8  | 0.4    | 11.4  | 5.37  |
| Comic Bakery          | 419   | 10    | 100.0 | 100.0 | 100.0 | 0.2    | 0.8   | 4.43  |
| Wizball               | 32    | 1     | 100.0 | 100.0 | 100.0 | 0.0    | 6.3   | 7.51  |
| Bionic Commando       | 594   | 14    | 100.0 | 100.0 | 100.0 | 0.2    | 0.0   | 3.31  |
| Katakis               | 187   | 10    | 100.0 | 100.0 | 100.0 | 0.0    | 0.1   | 15.27 |
| Great Giana Sisters   | 257   | 9     | 100.0 | 100.0 | 100.0 | 0.0    | 6.6   | 8.71  |

Pitch is 100.0 on eleven of the twelve; Hawkeye's 97.8 is the vibrato phase.

### After waveform steps and filter modes (2026-12-14)

- Waveform program. `shape` in `extract.rs` ended a program at the first run of four
  frames. With the gate set a run now has to last `WAVE_HELD` frames to be the one the
  note is held on, and a program keeps `WAVE_STEPS` steps. Cybernoid II's waveform
  agreement went from 61.2 to 100.0 and its sound distance from 6.95 to 5.37 dB.
- Filter mode. A patch keeps every mode bit the tune set (`lp+hp`, `bp+hp` in a
  `.sidpatch`). Mode agreement on Cybernoid II went from 4.3 to 99.9 and on Bionic
  Commando from 0.0 to 100.0 (sound 3.31 to 3.25 dB).

No other number of the table above moved. Every register layer but pulse width and
cutoff now agrees on 97.8 % of frames or more on all twelve tunes.

### Review on 48 tunes (2026-12-14)

`song_check` on every tune under `.soasc/SID`, first 30 s, to find what the twelve did
not show. Found and fixed:

- A vibrato's first swing at the end of what is read of a note was taken for a register
  slide, which then ran on for ever under the notes tied to it (Arkanoid, International
  Karate). A slide that starts later than the note now has to go 1.5 semitones.
- A note tied on after a slide kept what the slide had added, while its root was worked
  out without it. `PatchSynth::retune_voice` now ends the slide.
- Programs were replayed once a PAL frame whatever the tune's rate. Wizball calls its
  player four times a frame and CiaTno twice. `Song::frame_cycles` is the tune's call
  length and `recon::replay` steps the programs at it (Wizball pulse error 6.3 to 0.9).
  A consumer that steps programs 50 times a second plays such a bank too slowly: the
  `export_song` bank says so in a comment, and the plugin has to scale or refuse.
- A PSID with play address 0 was refused by the extractor, though `Tune::load` plays it
  on the RSID host (Stairway to Heaven). The extractor now chooses as `Tune::load` does.
- A note was observed for a minute at most; after that a voice under one gate lost its
  notes. There is no limit now.

### Calls, not frames, and tied notes with their own movement (2026-12-14)

Arkanoid exported badly (47 % of frames on pitch). Three causes, all in the extractor:

- A tune that runs its player from its own timer was read once a PAL frame. The two
  drift, so now and then a frame held two calls or none, a step of every table was
  doubled or missing, and no vibrato was found to repeat. `RsidPlayer::take_irqs` says
  when the handler was entered and `Extractor::frame` reads the registers once a call.
  More than `MAX_CALLS_A_FRAME` entries a frame, or entries at uneven times, are read
  by the frame as before. `Song::frame_cycles` is then the timer's period.
- A vibrato that starts late was only found if three rounds of it fitted in
  `TABLE_FRAMES` from the note's start. The loop is now looked for from every start
  (`early` in `pitch_program`).
- A note tied on kept the pitch program of the note before it. Galway plays whole
  passages under one gate, each note with its own slide and vibrato. A tied note now
  keeps that program only if it plays the note, running on (`runs_on`, within
  `RUNS_ON`); otherwise it gets a program of its own, `SongNote::restarts` is set, and
  `PatchSynth::tie_voice` starts that program without a new gate. Its patch is its own
  unless the clustering puts it with the note before it, which is why the flag and not
  the patch says that it restarts. A note also ends
  where it leaves its loop for good (`departs`): the slide after a long vibrato is a
  tied note.

Pitch agreement, first 30 s, before and after: Arkanoid 46.9 to 99.6, Arkanoid (PSID)
84.0 to 100.0, Digi Demo 19 66.8 to 100.0, RoboCop 3 91.7 to 100.0, To Be on Top 94.0
to 99.9, International Karate 94.3 to 99.0, Warhawk 91.7 to 96.0, Crazy Comets 94.9 to
97.1, Myth 99.2 to 100.0, 2000 A.D. 98.4 to 100.0. No tune lost pitch agreement. Mega
Apocalypse lost 0.2 % on waveform. More instruments on some tunes (Warhawk 18 to 23,
International Karate 16 to 20): a tied note with its own movement is its own patch.

Before that round: International Karate went from 68.7 to 94.3 on pitch; no tune got worse. What is left
is under "Known limits": routing within a note, notes below MIDI's range. Glides between
notes, vibrato that restarts on a tied note and uneven call timing were dealt with in
the next section. Not looked into: Stairway to Heaven's gate
agreement (82.5), Nemesis the Warlock's waveform (79.6) and cutoff (36.2), the two
Impossible Mission files and Savage, which set no gate in their first 30 s.

The instrument side (2026-12-14): `sid-instrument`'s `PitchProgram::Table` is this
table at fixed size, `Program::speed` is the tune's call rate, and
`Instrument::note_on_tied` is a tied note whose pitch program runs on
([architecture-instrument.md](architecture-instrument.md)). A tied note that restarts
has no counterpart there: in the MIDI file it does not overlap the note before it, so
it is an ordinary note-on.

### After the gate (2026-12-14)

Reported on Commando: the instruments came out as one-frame "hit" patches on a steady
pitch. About half its notes are gated for one frame; the noise burst, the tone after it
and its pitch movement (an octave swing, a register slide) are all played after the gate
is cleared. The extractor closed a note on the first frame with the gate clear, and the
replay held a released note's pitch.

What changed:

- A note is observed for `TAIL_FRAMES` after its gate, or until the voice's next note.
  It still ends, as a note of the song, where its gate is cleared.
- A note gated for less than `WAVE_HELD` frames has its pitch read on through those
  frames (`read_frames`). A pitch it only ends on is left out: players write the next
  note's frequency ahead of its gate, or one the voice rests on. It is kept where it is
  the instrument's: two notes of one shape move the same way from start to end, and
  the note after one of them starts on another pitch (`cluster`, `movement`). A
  longer note is read under its gate, as before.
  - The keeping was added later the same day, found on the demo tune (user: its snare
    "sounds a bit odd"). The snare's and the kick's last step fall in the two frames
    after the gate and were dropped, so those frames played 2 and 3 semitones high.
  - Six of the kick's 42 hits are followed by a bass note on the pitch the kick ends
    on. They are read as the others are; judged note by note the kick was two
    instruments.
  - Keeping every ending the next note does not start on was tried first and failed
    the test `a_frame_played_at_one_pitch_under_every_note_is_kept_as_that_pitch`: a
    voice that rests on one frequency between notes became an instrument per interval.
  - The 50 tunes, pitch after the gate: demo tune 99.1 to 100.0 %, Bionic Commando 83.5
    to 100.0, Noisy Pillars 91.5 to 100.0, Turbo Outrun 96.9 to 100.0, Nemesis the
    Warlock 86.5 to 98.6, RoboCop 3 40.2 to 51.1. Sound: Bionic Commando 3.29 to 2.76
    dB, Rambo 3.23 to 2.97, none up. Instruments: one more on five tunes, 2000 A.D. 13
    to 15, Bionic Commando 14 to 13.
- The waveform program keeps the steps after the gate where they change the waveform,
  ring or sync. A step that sets the test bit or selects no waveform ends it: that is a
  player ending the note.
- `PatchSynth` and `sid-instrument`'s `Program` run the pitch on after the release.
- The pulse program is read under the gate and one frame more. Reading it through the
  release made Parallax's pulse error 16.6 % (from 2.4 %): the width there is the next
  note's. A note gated for one or two frames is the exception.
- `recon::compare` reports the released voice for `AFTER_GATE` frames after the tune
  clears a gate: the same waveform, and the pitch within 50 cents.

After the gate, on the 48 tunes (30 s each), waveform then pitch, before to after:
Commando 81.1 to 100.0 and 70.9 to 99.6, Crazy Comets 75.6 to 99.9 and 65.0 to 98.3,
International Karate 77.6 to 100.0 and 67.5 to 96.0, Noisy Pillars 17.6 to 98.2 and
46.3 to 91.5, Cybernoid II pitch 8.7 to 97.7, Arkanoid (PSID) pitch 20.0 to 100.0,
Sanxion 78.1 to 98.6 and 91.3 to 99.8, Dazzler 82.1 to 99.8 and 89.0 to 96.9. No tune
lost either. Under the gate: Bionic Commando pitch 100.0 to 99.8, International Karate
99.0 to 98.7, Arkanoid 99.6 to 99.5; gate and waveform unchanged everywhere.

The cost is more instruments where a drum's release differs from note to note: Warhawk
23 to 40, International Karate 20 to 27, Turbo Outrun 4 to 10. Warhawk's player skips a
frame now and then, at a different place in every note. Not solved.

Still poor after the gate: Katakis waveform 8.8 %, Arkanoid (RSID) pitch 56.4 %,
RoboCop 3 pitch 40.2 %, CiaTno waveform 65.0 %, Wizball. Not diagnosed.

### The note a glide ends on, and the tune's own tuning (2026-12-14)

Reported on Comic Bakery: a sliding lead around 50 s sounded out of tune in a host.
Three causes.

- A note that glides in from the note before it was given the pitch of the glide's
  first frame: 42 cents off its scale. A MIDI file has the note's number and not its
  tuning, so a host played the whole note that far off. The note is now the pitch it
  comes back to most (`ROOT_OFF`, in `pitch_program`), when it starts off the scale.
- "Off the scale" is measured from the tune's own tuning (`scale_tuning`): Comic
  Bakery is 25 cents flat throughout. A note's number is the nearest note of that
  scale, not of A = 440 Hz.
- Its siren (a climb of twelve frames that jumps back, over and over) was cut into a
  tied note per climb, alternating between two instruments. A step back to the start
  of a movement that is then played again is no longer a cut (`cuts`).

A short arpeggio that the next note cuts off before it has come round twice is still a
loop (`begun` in `pitch_program`): Comic Bakery's four arpeggios had become eight.

### The envelope cut (2026-12-14)

Commando still sounded odd after "After the gate". Replacing one register group at a
time in the replay with the tune's own, and measuring the sound distance from the tune
(5.94 dB as it was, 2.83 dB for the tune itself written once a frame):

| Replay with the tune's | Distance |
|------------------------|----------|
| envelope registers     | 3.27 dB  |
| pulse width            | 5.69 dB  |
| frequency              | 5.85 dB  |
| gate and waveform      | 5.94 dB  |

Hubbard's players end a note by writing zero to its envelope registers. A drum is gated
for one frame and zeroed 3, 9, 15 or 21 frames later, as long as the score says; a
melody note is zeroed in the frame its gate is cleared. The extractor kept the envelope
of the note's first frame only, so every tail rang at the release it started with (24 s
on Commando's bass and lead).

What changed:

- `Note::cut`: the first faster release written after the gate. Any other change is
  taken for the next note's envelope, written ahead of its gate.
- `Patch::cut`, `cut@F:HHHH` at the end of a `.sidpatch` line: F frames after the
  note-off the envelope registers are written with HHHH.
- `ends_at_cut`: a note gated for less than `WAVE_HELD` frames and cut later ends,
  as a note of the song, at the cut. Its gate is the instrument's: the waveform program
  keeps the step that clears it, and `PatchSynth` obeys the gate bits of a program
  that has any. Such a drum is now a MIDI note as long as the score had it.
- Nothing is read after the cut: the voice is silent.
- `sid-instrument`: `Program::gate_ticks` and `Program::cut`, the same two things.

Sound distance from the tune, before to after (30 s each, not a harness ratio):
Commando 6.02 to 3.18, Crazy Comets 21.40 to 4.74, International Karate 17.16 to 8.14,
Mega Apocalypse 11.06 to 4.61, Thing on a Spring 7.83 to 4.32, Warhawk 7.93 to 6.42,
2000 A.D. 3.83 to 3.21. Worse: To Be on Top (PSID) 10.07 to 10.74, Dazzler 3.57 to 4.00.
Commando with every instrument on a chip of its own, as a host plays it: 6.87 to 3.66.

Costs and open points:

- More instruments where the cut differs: kite_circuit 40 to 50, Dazzler 53 to 59,
  International Karate 27 to 33, Hawkeye 7 to 11, Parallax 11 to 15.
- "After the gate" pitch counts frames after the cut, where nothing is heard: Crazy
  Comets reads 98.3 to 83.6 % there. The line needs to stop at the cut. Not done.
- The plugin stores `gate_ticks` and `cut` since its program format 3 (the same
  evening). An archive exported before that holds format 2 programs and plays these
  drums gated for their whole, now longer, notes: export again.

Tested in hosts (user, 2026-12-14): exports made after these changes, opened as the
REAPER project in REAPER on Linux and as the Live set in Ableton Live on macOS, play
right. Commando and Comic Bakery were the tunes the faults were reported on. Windows
and other hosts are not tried.

### Two program steps off by one (2026-12-15)

Found by reading, confirmed by printing the registers of the demo tune's snare.

- `sid-instrument` held a program's first waveform step one tick longer than its first
  pitch and pulse steps, so every later waveform step played at the next step's pitch:
  the snare's second noise tick at the tone's pitch, its tone three octaves up. The
  reconstruction check did not see it, because it plays `PatchSynth` and not the
  instrument. All parts of a program are now read at `Voice::whole_ticks`.
- `PatchSynth` moved a swept pulse width already in the note's first frame, so the
  sweep ran one step ahead. Pulse error on the 50 tunes, before to after: demo tune 1.2
  to 0.0 %, Noisy Pillars 1.3 to 0.0, Nemesis the Warlock 1.2 to 0.0, Turbo Outrun 3.4
  to 1.6, Sanxion 3.0 to 1.2; up by 0.1 to 0.8 on five (Last Ninja 3 the most). Sound:
  demo tune 2.75 to 2.65 dB, Myth 8.49 to 8.33, none up by more than 0.05.

### Against the score, and what splits the instruments (2026-12-15)

The register check rewards splitting: an instrument for every odd note raises the
agreement. Two things now show it. `song_check` prints the number of instruments and how
many of them play one or two notes. `crates/sid-player/tests/score.rs` compares the
extracted song with the score of the two original tunes, which their examples hand over
(`score()` in `compose.rs` and `kite_circuit.rs`). One pass of each tune:

| Measure                                     | `clean_room.sid` | `kite_circuit.sid` |
|---------------------------------------------|------------------|--------------------|
| notes written, found, extra                 | 994, 994, 0      | 1008, 1008, 0      |
| lengths right, within a frame               | 994              | 1008               |
| keys right, of the notes that have one      | 742 of 885       | 828 of 853         |
| instruments written                         | 8                | 16                 |
| instruments extracted, for one or two notes | 11, 1            | 71, 14             |
| notes whose instrument is the one written   | 994              | 1001               |

- Wrong keys the register check cannot see, the patch making up for them. Clean Room's
  saw lead starts every note with one frame an octave up and is exported an octave too
  high, all 143 notes of it. Of Kite Circuit's 25, most are scooped notes exported 2
  semitones low.
  The root is the first pitched frame unless that frame is off the scale
  (`pitch_program`), and these are on it.
- An instrument is hardly ever given notes of two: the trouble is splitting alone.

What splits them, on 48 tunes (46 under `.soasc/SID` and the two original ones, 60 s
each): 1335 instruments, 614 of them for one or two notes, a median of 23 a tune. Taking
the differences in pitch movement out one after another, in this order:

| Difference in pitch movement                                         | Instruments fewer |
|----------------------------------------------------------------------|-------------------|
| the same movement, read from notes of different length               | 291               |
| another chord or order of an arpeggio                                | 116               |
| only in frames with the test bit set or no waveform, where nothing is heard | 106        |
| only in the first four frames (a glide from the note before)         | 59                |
| vibrato or drift within 1.5 semitones                                | 17                |
| the rate or length of a register slide                               | 13                |
| the note it is counted from                                          | 1                 |
| none of these                                                        | 146               |
| left, different in something else than pitch                         | 586               |

- The order matters: a difference that fits two rows is counted in the first. The rows
  are links between pairs within a tolerance of 0.5 semitones, so they are upper bounds
  on what merging would give. They come from a program that was not kept.
- Silent frames are 78 of Dazzler's 143 instruments, and otherwise Myth and RoboCop 3.
- Of the 586, 69 more differ only in where the note's length puts the gate-off or the
  envelope cut. With those and the pitch movement gone, Kite Circuit's 67 instruments in
  60 s are 18.
- Envelope is the largest difference left: without it the 586 are 431. Whether those are
  instruments or one instrument at several loudnesses is open.
- Keys, estimated on the same tunes: of 8014 notes that last six frames or more and are
  not arpeggios, 476 spend most of their length on another pitch than their root. 152 are
  Dazzler's, whose first frame is silent; then Clean Room 104, Nemesis the Warlock 62,
  CiaTno 38, Digi Demo 19 31.

### Keys and note length (2026-12-16)

Two changes for the first two findings above, in `finish_song` only; `finish` gives the
same bytes as before on all 50 files.

- Keys. `settled`: a note most of whose frames lie on another pitch than its first is
  named after that one, and its table counts from it. `pass_over_silence`: a gated frame
  with the test bit or no waveform takes the pitch of the next frame that sounds.
- Note length. `joined`: an instrument that plays the start of another one's pitch
  movement, within `RUNS_ON`, for as long as any of its notes was read, is that other
  one, if all else is the same and the pulse width starts within `PULSE_OFF`
  (`PROVISIONAL`).
- The joined instrument has the pulse program of the notes heard longest. Pooling the
  medians was tried first and was wrong: a short note hears a pulse sweep only begin.
  Supremacy went from 3.48 to 5.30 dB, with the sweep stopped after a frame.

| Score, one pass                     | `clean_room.sid` | `kite_circuit.sid` |
|-------------------------------------|------------------|--------------------|
| keys right, before                  | 742 of 885       | 828 of 853         |
| keys right, after                   | 885 of 885       | 853 of 853         |
| instruments (written), before       | 11 (8)           | 71 (16)            |
| instruments, after                  | 9                | 63                 |
| notes whose instrument is the one written, before and after | 994 of 994 | 1001 of 1008 |

| 48 tunes, 60 s                       | Before | After |
|--------------------------------------|--------|-------|
| instruments                          | 1335   | 1068  |
| of them for one or two notes         | 614    | 444   |
| tunes with more than 16              | 33     | 30    |
| sum of the sound distances, dB       | 325.5  | 323.2 |

- Dazzler has 66 instruments, from 143. Rambo 22 from 36, Kentilla 34 from 51.
- Pitch after the gate went up where a short note's movement now runs on: Combat School
  67.9 to 74.6 %, Crazy Comets 87.0 to 92.2, Kentilla 80.0 to 84.5. Gate, waveform and
  pitch under the gate moved by less than 0.2 % everywhere.
- Sound: Supremacy 3.48 to 2.23 dB, Crazy Comets 4.46 to 3.95, Kentilla 2.50 to 2.14;
  the largest rise is 0.08 (William Wobbler, Turbo Outrun). Savage's pulse error rose
  from 8.5 to 10.2 %.
- Not touched: International Karate (59) and Nemesis the Warlock (48), split by chords
  and by movement of their own, and the gate-off or cut that a note's length puts in
  another frame, most of what is left of Kite Circuit's leads and drums.

### A third original tune (2026-12-28)

`docs/tunes/neon_drift.sid` (the `neon_drift` example, written for the 8580) hands over its
score too, and `tests/score.rs` holds it to what one pass gave:

| Score, one pass                           | `neon_drift.sid` |
|-------------------------------------------|------------------|
| notes written, found, extra               | 1373, 1373, 0    |
| lengths right, within a frame             | 1373             |
| keys right, of the notes that have one    | 996 of 996       |
| instruments written                       | 18               |
| patches extracted, for one or two notes   | 29, 7            |
| notes whose instrument is the one written | 1357             |

`tests/song_real.rs` still checks Clean Room and Kite Circuit only.

### Mega Apocalypse: three things the programs could not say (2026-12-16)

Reported as a bad extraction. Measured over 180 s; every note is found, with its gate,
and the pitch under the gate is right in 97.5 % of frames. The first two are fixed, below;
the third too, on the same day.

| Fault                        | What the tune does                                        | What the patch says                                                     |
|------------------------------|-----------------------------------------------------------|-------------------------------------------------------------------------|
| a repeating waveform is cut off | pulse with a frame of noise every sixth, for 90 frames | `WAVE_STEPS` is 8 and a program cannot loop: noise from frame 19 to the end |
| a pulse sweep that wraps     | $D00 up by $28 a frame, past $FFF to $000 and on          | read as a swing between two ends (`Pwm`), from the wrong width, 2 to 3 times too fast |
| a vibrato that grows         | a register step that widens, set by the note played       | a table of its own for nearly each note and length                      |

- The first two are heard, from 30 to 60 s most: there a quarter of the gated frames have
  the wrong waveform and the pulse is off by 20 to 28 % of full scale. Before 30 s there
  is next to no error.
- The third is the count: 58 of 90 instruments are two sounds (envelopes `00B9` and
  `09B7`), and 55 of the 90 play one or two notes.
- Sound, against the tune with its writes moved to the start of their frame: 4.40 dB; with
  waveform and pulse put right, 3.34. Frequency errors of a few cents alone give 3.34, so
  that is about the floor here. `song_check`'s figure for this tune (4.81) has 3.56 dB of
  frame timing in it.

The chip is not the cause. Distance from the recordings, stick v3, dB (ratio):

| Window | Chip | The tune's registers | The extracted song |
|--------|------|----------------------|--------------------|
| 30 s   | 6581 | 4.365 (1.139)        | 4.495 (1.173)      |
| 30 s   | 8580 | 4.368 (1.143)        | 4.876 (1.272)      |
| 60 s   | 6581 | 3.729 (1.105)        | 5.433 (1.610)      |
| 60 s   | 8580 | 3.748 (1.115)        | 5.644 (1.673)      |
| 180 s  | 6581 | 3.544 (1.227)        | 4.849 (1.665)      |
| 180 s  | 8580 | 3.637 (1.249)        | 4.744 (1.629)      |

A ratio over 1 is still short of the acceptance scale, with the bands balanced within
1.1 dB: open, and apart from the extraction.

Fixed the same day, in `finish_song` only (`finish` gives the same patches as before on all
50 files):

- `Patch::wave_loop` and `Program::wave_loop`: the waveform step to go back to
  (`41,81,41x5@1`). `looped_wave` takes one that the note has gone round twice.
- `PulseProg::Wrap` and `PulseProgram::Wrap`: `wrap:D00:40`. `swept` reads a sweep by the
  frame, so that a frame of noise in it no longer makes it look faster. A sweep and a wrap
  are one kind of instrument: one note that went round decides for all.
- The plugin's saved state needs a new format for both, handed over with a patch.

| Mega Apocalypse                       | Before         | After          |
|---------------------------------------|----------------|----------------|
| waveform right, 60 s, 180 s           | 79.1, 92.3 %   | 100, 99.5 %    |
| pulse width error, 60 s, 180 s        | 21.4, 9.4 %    | 0.0, 0.9 %     |
| sound against the tune, 60 s, 180 s   | 5.71, 4.81 dB  | 3.89, 4.04 dB  |
| instruments, 180 s                    | 90             | 77             |
| against the recording, 60 s, 6581     | 5.433 (1.610)  | 4.029 (1.194)  |
| against the recording, 60 s, 8580     | 5.644 (1.673)  | 4.200 (1.245)  |
| against the recording, 180 s, 6581    | 4.849 (1.665)  | 4.302 (1.477)  |
| against the recording, 180 s, 8580    | 4.744 (1.629)  | 4.126 (1.417)  |

- Over 30 s, where neither fault is heard, the distance went up by 0.04 dB on both chips.
- 48 tunes, 60 s: 1068 to 1063 instruments, summed sound distance 323.2 to 321.3 dB, no
  figure worse on any tune. Nemesis the Warlock had the same waveform fault: 84.9 to 100 %.
  The pulse is closer on Sanxion, Katakis and Cybernoid II.

**The vibrato that grows**, `PitchProg::Swell` and `PitchProgram::Swell`. What the tune
does: after 12 calls the pitch is off by a count times a size. The count goes
`-1 0 1 2 1 0` round and round and runs on from note to note. The size is about a
sixteenth of a semitone and 8 register steps more for every call since the note-on. A table
of that fits one pitch, one length and one place in the round.

- `swells` in `extract.rs` reads it from the longest notes by least squares (`swell_of`),
  then asks of every instrument alike but for pitch whether all its notes can be played by
  it, from any place in the round (`swell_fits`). It replaces three instruments or more, or
  none.
- It stops growing at the longest it was heard, so that a key held for ten seconds does not
  turn into a siren.
- Left out: where in its round a note finds the count. The replay starts every note where
  most of the tune's are, so the swing is out of step with the tune's (the limit Hawkeye
  has too). That is the lower pitch figure below.

| Mega Apocalypse, 180 s  | Before  | After   |
|-------------------------|---------|---------|
| instruments             | 77      | 35      |
| for one or two notes    | 43      | 12      |
| pitch within 50 cents   | 97.7 %  | 88.6 %  |
| sound against the tune  | 4.04 dB | 4.11 dB |

No other of the 48 tunes changes.

### Pitch written a call after the gate (2026-12-16)

The largest single reason found for split instruments in a sample of 1,718 tunes: the first
one to four frames differ and the rest is the same (13 % of all instruments). In Haakon 92,
Elite Intro and Robotpop the first frame of nearly every such note is at the pitch the
voice had before its gate (347 of 355, 323 of 323, 144 of 144): the player sets the gate a
call before it writes the pitch. `pass_over_late_pitch` gives those frames the pitch that
follows, if nine in ten notes of a sound do it and the pitches before and after both vary.
Without the second condition a bass with a fixed click in its second frame lost its own
pitch to the click (It's a Sin, Dragon's Lair Part II). What is lost
is that one frame, which is heard where it is not silent.

| 60 s                        | Instruments | Pitch          | Sound          |
|-----------------------------|-------------|----------------|----------------|
| Haakon 92                   | 160 to 68   | 99.8 to 90.3 % | 4.90 to 4.92 dB |
| Elite Intro                 | 118 to 72   | 98.7 to 83.2 % | 3.88 to 3.98 dB |
| Instant Coffee              | 136 to 48   | 100 to 92.2 %  | 9.33 to 9.35 dB |
| A Chipful of Love for You   | 202 to 164  | 98.9 to 96.1 % | 5.02 to 5.26 dB |
| Beach plus Bass (a swell)   | 35 to 10    | 100 %          | 3.07 to 3.22 dB |

The pitch figure falls by the one frame in each note, which is a quarter of a note of four.

Both changes over 902 tunes of HVSC, 40 s: 20338 to 19746 instruments, 38 tunes with fewer, 2 with more.

Still open, with a tune to look at: a fixed pitch that `fixed_frames` misses (Robotpop,
Sommargubbe, Out and About, Type Mismatch), one chord with uneven steps (Levende Ord),
another chord as another instrument (`design-arpeggio-chords.md`), and noise with a new
pitch every frame (Heard It Through the Grapevine).

### Notes started by the test bit, and gates that hold only silence (2026-12-16)

Both found by a survey of 1,718 tunes made outside this repository.

**Notes under one gate.** Sabbath Bloody Sabbath holds the gate and starts each note with a
frame of the test bit: 229 times in 60 s, 143 of them at a new pitch. Read as one note, the
rhythm of several became a waveform loop. `struck_again` splits such a note before anything
else is read from it, where the note itself starts with the test bit and three PAL frames or
more sound on both sides. The song marks the new note `SongNote::restruck` (with `tied` and
`restarts`): waveform, pulse and pitch start again, the envelope runs on. The MIDI file has
an ordinary note there.

**Silent gates.** Robotpop, Flashbang and Falcon Patrol 2015 gate many sounds for one silent
frame and play them after it. `pass_over_silence` looked only at gated frames, so the pitch
of the note before stayed in the first step and every interval was an instrument. Where no
gated frame sounds, the frame after the gate now counts.

60 s each. "Rare" is instruments for one or two notes:

| Tune                   | Instruments | Rare     | Pitch          | Sound             |
|------------------------|-------------|----------|----------------|-------------------|
| Sabbath Bloody Sabbath | 72 to 74    | 39 to 31 | 90.8 to 97.0 % | 18.49 to 5.74 dB  |
| A New Beginning        | 62 to 42    | 34 to 19 | 99.1 to 100 %  | 17.44 to 8.41 dB  |
| Quality                | 19 to 12    | 11 to 3  | 81.9 to 96.8 % | 3.67 to 2.18 dB   |
| Mortal Kombat (Trugoy) | 9, same     | 3 to 1   | 21.0 to 100 %  | 10.91 to 11.37 dB |
| Flashbang              | 73 to 32    | 34 to 5  | 100 %, same    | 8.66 to 8.65 dB   |
| Robotpop               | 149 to 107  | 99 to 59 | 100 %, same    | 10.64 to 10.67 dB |
| Falcon Patrol 2015     | 113 to 85   | 65 to 41 | 77.1 %, same   | 9.13 dB, same     |

On every 60th tune of HVSC 85 (1,001 that could be read): 23,528 to 23,188 instruments, 30
tunes with fewer and one with more (To New Intro, 15 to 19: it keeps pitch movements that
were lost before). 53 tunes changed. Pitch 97.75 to 97.89 % on average. So the two are
faults in a few tunes, not what keeps the count high.

### Two drums that differ only in their fixed pitch (2026-12-16)

Two drums of Reincarnation (Twoflower) share envelope and waveform, and each has its own
fixed pitch in the second frame. `fixed_frames` wants one pitch there for every note that
is otherwise alike, so every interval was an instrument. `fixed_apart` (song only) looks
for groups of those notes that share a pitch on a frame, at three pitches or more elsewhere.
A group counts only if without it the notes would be `FIXED_SAVES` more instruments,
compared by their whole pitch programs. Comparing only two frames at a time took melodies
for drums: Erics Wedding March went from 18 instruments to 40.

60 s each. "Rare" is instruments for one or two notes:

| Tune                      | Instruments | Rare     | Pitch          | Sound           |
|---------------------------|-------------|----------|----------------|-----------------|
| Reincarnation (Twoflower) | 88 to 64    | 41 to 25 | 99.9 %, same   | 3.33 to 3.36 dB |
| Vibe (Kordiaukis)         | 92 to 70    | 12 to 7  | 80.2 %, same   | 7.43 dB, same   |
| Not Worthy                | 72 to 43    | 29 to 16 | 99.7 to 99.8 % | 3.54 to 3.57 dB |
| Esidon                    | 51 to 24    | 13 to 7  | 99.3 %, same   | 2.90 dB, same   |
| Sidcompo III              | 58 to 43    | 19 to 18 | 100 %, same    | 2.59 to 2.46 dB |
| Heart and Soul            | 67 to 64    | 31 to 29 | 95.8 to 96.3 % | 5.22 to 5.73 dB |

On every 60th tune of HVSC 85 (994 that gave a song, 60 s): 23,018 to 22,770 instruments
(1.1 %), 35 tunes with fewer, none with more, 36 changed. Pitch is the same on average.

Still open: Out and About (115 instruments) and Robotpop (107) did not change, so theirs
has another cause.

## Known limits, stated up front

- A tune written for two or three SID chips (364 files of HVSC 85) needs an instrument
  for each chip to be played back: see "Tunes for several chips". Its volume-register
  samples (`recon::samples`, `samples.wav`) are the first chip's only.
- A vibrato that the player does not restart with the note is replayed from the
  note-on, so it can be out of phase with the tune by up to its depth (Hawkeye).
- A tied note changes the pitch movement only. If the tune changed waveform, pulse or
  envelope at that point, the change is lost.
- A pulse width that the tune sweeps on across notes is restarted with every note
  (Commando's lead: 13 % mean error; 0.25 dB of its sound distance).
- A drum that alternates a fixed pitch with the note's is taken for a moving one where
  too few notes show the fixed pitch: its MIDI number is then the fixed pitch's
  (Commando's ring-modulated drum, 16 notes, three instruments).
- A cutoff that the tune moves through a note is one value in the patch. The demo
  tune lowers it a step a frame through every bass note and drum hit (its cutoff error:
  4.7 % of full scale).
- Only the first envelope change after the gate is kept, and only a faster release.
  A tune that restores the envelope and cuts again (Monty on the Run) loses the rest.
- A tied note whose pitch movement is its own (`SongNote::restarts`) is an ordinary
  note in the MIDI file, often on another track than the note it is tied to: an
  instrument plays it with a new attack that the tune did not have.
- A note whose frequency register is below MIDI's range has no root and is not
  replayed, so its gate is missing from the replay (William Wobbler: three notes).
- A patch is filtered or not for the whole note. Tunes that route a voice into the
  filter for part of a note, or with no mode set, disagree on routing (measured on the
  48 tunes: Turbo Outrun 23 %, RoboCop 3 43 %, To Be on Top 51 %, Green Beret 66 %).
- A tune whose handler is entered at uneven times (Combat School: two interrupts a
  frame, a long and a short wait apart) is read by the frame, not by the call.
- Sample playback is not notes. Samples through the volume register are found by
  `recon::samples` (the volume writes alone, where a frame changes the level
  `SAMPLE_CHANGES` times or more) and `export_song --samples` renders them to
  `samples.wav`, from the tune's start so that it lines up with `song.mid` (2026-12-14).
  It is those writes on a chip with silent voices, so the tune's music does not
  modulate it as it does in the tune. A voice used for samples by its test bit or
  pulse width is not found, and comes out as whatever notes its gate makes.

- Separate plugin instances cannot reproduce one chip's shared filter and oscillator
  coupling. An export played that way is a remix source, not a reconstruction.
- Sub-frame register tricks are not representable as notes and patches. Commando
  written once a frame is 2.83 dB from itself.
- One plugin instance per instrument: nothing ends a note when the tune's voice is taken
  by another instrument. The envelope cut covers the tunes that cut their own notes.
- The instrument's `Program` still drops some of what `PatchSynth` plays (listed in
  [research-sid-instruments.md](research-sid-instruments.md)), so the plugin can sound
  further from the tune than the reconstruction check reports.

## Open questions

- The goal: convenient remixing, faithful single-chip reconstruction, or both as separate
  modes (user). Step 6 depends on it.
- A drum's root is its first pitched frame, which is not always a musical note. Whether
  drums should export on fixed keys instead is open.
- How unclassified notes and unsupported passages appear in the export.
- Too many instruments (found in step 2; the pitch table adds to it: two notes of one
  sound that differ in length can get tables of different length). The clustering key
  includes the arpeggio's chord, so one arpeggio instrument playing five chords is five
  instruments: 20 of
  `kite_circuit.sid`'s 35 are chord variants of two arpeggio sounds. For an export the
  chord is composition, not instrument. Likewise one sound with and without detected
  vibrato is two (`tone-7` and `lead-9` of `clean_room.sid`). Two ways out are in
  [design-arpeggio-chords.md](design-arpeggio-chords.md): an export option that writes the
  chord's notes (built), and the chord kept in the note and out of the patch identity
  (built 2026-12-22 for version 1 banks, used by no export: velocity as its carrier was withdrawn 2026-12-23).
- A tune that is not played with notes and instruments (GubbLIITCH: patterns poured
  into every register, 357 "notes" a second, 4265 instruments) exports as nonsense.
  `Song::too_many_notes` flags it and the tools warn; nothing more is planned. Whether
  the plugin's import should refuse such a song is its decision.
- More than 16 patches wrap around the channels today. Whether that needs several files
  or ports depends on the item above.
- Shared-filter automation: it is in the song (`Song::filter`, 2026-12-22) and the
  replay check plays it for instruments that only route their voice. Whether and how it
  exports as MIDI controllers is open; `to_midi` does not write it.
- Pitch residuals as pitch bend: bend is per channel, so two notes of one patch sounding
  together cannot have different bends.
- A trace patch mode (per-note register trajectories with loop and release sections).
  Deferred: a whole-tune trace already exists as `.regstream`, and transposition and
  release rules for a per-note trace are not designed.
- Rights: what a user may do with an export of a third-party tune is the user's question;
  the project distributes none.
