# Plan: `.sidpatch` version 1

The published form of the patch bank: one JSON document with a version, specified in
[docs/sidpatch.md](../docs/sidpatch.md) with the schema `docs/sidpatch-1.schema.json`.
Version 0, the text form in `crates/sid-player/src/patch.rs`, stays readable forever:
exported archives and saved lab banks already hold it.

Status (2026-12-22): spec and schema drafted by the user on 2026-12-21, brought into
`docs/`, and rewritten the next day with every decision under "Decided"; the pitch
tables are in `docs/sidpatch-1.tables.json`. The user confirmed the last open shapes the
same day after a review of the spec. Built since (steps 1 to 8 and 10 below, 2026-12-23); left is serving the spec (9),
and what "Still to settle" lists. Why JSON, why one document and not JSON Lines, and why
integers only were decided by the user; the reasons are in the spec's own rules.

Version 1 is one format release. The user wants format changes rare: the plugin
repository and every exported file pay for each one.

- Never fix version 1 before the two features under "What version 1 must hold" are
  designed into it. By the spec's own rule, a key added later that changes what an
  accepted patch plays takes version 2.
- Before fixing it, look for anything else that waits on a format change and take it
  along.

## Why

Version 0 has no version, carries the call rate and the clock in prose comments (the
plugin finds the rate by matching a sentence, `RATE_COMMENT` in `sid_params::tune`, and
ignores the clock), and its fields are positional, so nothing can be added without
breaking a reader. The plugin's `bank()` returns `None` for any line that is not a
`patch` line, which is why the metadata went into comments.

## What version 1 must hold

From an outside review of both repositories (2026-12-22), with a script that runs the
plugin repository's published `sid_lab.wasm` on the two original tunes, three minutes
each. Run here against `undead-sid-synth` `fd4c344`: every figure reproduced.

| Finding                                                                      | Figures                                                                                                    |
|------------------------------------------------------------------------------|------------------------------------------------------------------------------------------------------------|
| The replay comparison does not see the envelope                              | every patch's attack set to 8 s: level down 14.41 dB (`kite_circuit`) and 20.13 dB (`clean_room`), every score unchanged |
| A cutoff movement that restarts with each note is stored as one cutoff value | `kite_circuit` `bass-1`: all 161 notes of eight calls or more follow one eight-step curve, 1216 down to 768; the patch holds 768 |
| Chord variants of one sound are separate instruments                         | `kite_circuit`: 66 instruments, five of them one sound with five chords                                    |
| The Lab's filter figures divide by the wrong count and judge from no notes   | `bass-7`: 27 of 87 notes long enough, shown as all; `clean_room`: none long enough, judged all the same    |

The first row needs no format and is step 1. The last is the plugin repository's
(`crates/sid-lab/src/moves.rs`): hand it over, never fix it here. The middle two are
what the format must have room for:

- A filter program: the cutoff movement that starts with the note. Today `FilterProg`
  (`patch.rs`) and the spec's `filter` are modes, a resonance and one cutoff.
- The chord kept on the note and out of the instrument's identity, so that chord
  variants of one sound are one instrument. The design so far is "the chord kept per
  note" in [design-arpeggio-chords.md](design-arpeggio-chords.md). Whether this touches
  the patch at all, or only the song and the MIDI file, is part of the design.

They are one design: both change what makes two notes the same instrument (`coarse_key`
in `extract.rs`).

## What the survey says

Read with the figures in [findings-measurements.md](findings-measurements.md). The
last column is what the user decided the same day.

| Feature                          | How common                                                                          | Decided                                                                  |
|----------------------------------|-------------------------------------------------------------------------------------|--------------------------------------------------------------------------|
| Cutoff curve that starts with the note | 48 % of the filtered instruments that can be judged, in 36 % of the tunes     | in version 1: a filter `kind` with a cutoff table                         |
| Cutoff that moves with no one curve    | 31 % of them, in 23 % of the tunes                                            | the routed-only filter kind; where the movement lives is still open        |
| Envelope written under the gate        | 1.3 % of notes, 1.4 % of instruments, 12 % of the tunes; Kite Circuit's drums | in version 1: an envelope table                                           |
| Chord variants of one instrument       | 4.3 % of instruments; 26 % of the tunes lose one, 4 % lose a fifth or more    | later, as a new `pitch` kind                                              |
| A tied note with its own envelope      | 10 of 29,311                                                                   | nothing                                                                  |

## Steps

1. Done 2026-12-22: `Report::envelope` and `after_envelope`; figures in "The envelope
   in the replay check" in [findings-measurements.md](findings-measurements.md). As
   planned: envelope agreement in the replay check, no format change.
   - `recon::compare`: the two envelope registers of each voice, under the gate, as the
     waveform is compared. A new field of `Report`.
   - Print it in `song_check`; assert it for the two original tunes in
     `tests/song_real.rs`.
   - Run it on the fetched tunes and the multi-SID files before choosing the floor.
   - `Report` is read by the plugin's Lab: the field is additive, and the handover says
     so.
2. Done 2026-12-22, on 406 tunes: "What a patch cannot hold: a survey" in
   [findings-measurements.md](findings-measurements.md), and "What the survey says"
   below. As planned: measure, on a few hundred tunes, before designing:
   - of the instruments routed to the filter, how many have a cutoff curve that repeats
     on most of their notes, and how long the curves are;
   - how many instruments are left when the chord is taken out of what makes two notes
     one instrument.
   If either is rare outside the original tunes, that part is left out of version 1 for
   good, not postponed. Record the figures in
   [findings-measurements.md](findings-measurements.md).
3. Written into the spec and the schema, 2026-12-22. The schema was checked against the
   spec's example and fifteen changed copies of it. Then reviewed against `PatchSynth`, corrected,
   and its last shapes confirmed by the user. The shape is fixed.
4. Done 2026-12-22: `crates/sid-player/src/json.rs`, and `tests/sidpatch_json.rs`, which
   reads the schema, generates the pitch numbers again and compares, and reads the
   spec's example. Nothing uses it yet. As planned:
   JSON reader and writer in `sid-player` (`src/json.rs`), no dependencies: RFC 8259
   values, strings with `\u` escapes and surrogate pairs, numbers kept as digits and
   exponent so that integers are decided exactly ("Numbers" in the spec). Never through
   `f64`. A test reads `docs/sidpatch-1.schema.json` with it.
5. Under way. Done 2026-12-22, the data: `crates/sid-player/src/bank.rs` is the
   format's own model (`Bank`, `Slot`, `Patch` and its programs), `Bank::parse` for
   either version with a placeholder and its reason per patch, `Bank::to_json` in the
   layout of the spec's example, `Patch::from_version0`, and `register`, the pitch in
   integers. `tests/sidpatch_bank.rs` holds the reader's rules one by one. The types of
   `patch.rs` are untouched: the plugin repository builds against them by path, and
   they change once, with the handover (step 10).
   Done the same day, the player: `crates/sid-player/src/play.rs`, `Player`, the spec's
   "Playing a patch" rule for rule (one chip, the caller makes the calls), with
   `tests/sidpatch_play.rs`: each rule on a patch written for it, and four version 0
   patches whose conversion it plays to the same registers, call by call, as
   `PatchSynth` plays the original (pitches moved by cents left out: they are computed
   another way now). It has no bend, pressure, pedal or voice allocation.
   Done the same day, by the user's decision: `PatchSynth` rebuilt on those rules. It
   converts each patch to a `bank::Patch` when built and plays that, keeps its API and
   its controls, and has `PatchSynth::from_bank` for a version 1 bank. Replay figures
   before and after in "PatchSynth on the rules of version 1" in
   [findings-measurements.md](findings-measurements.md): registers the same, pitch as
   near or nearer. The plugin repository compiles against it unchanged.
   Done the same day, the first of the instrument improvements: the extractor reads
   the envelope written under the gate and the cutoff curve of each instrument
   (`under_the_gate`), and a song has them in `Song::programs`, a `bank::Patch` beside
   each of `Song::patches`. Additive: the patches of version 0 are as they were, and
   the plugin repository builds unchanged. `recon::replay` plays the programs;
   `song_check --plain` gives the figure without them; `export_song --v1` writes them
   as a version 1 bank (version 0 stays the default until step 7). Figures in "The
   envelope and the cutoff of an instrument, extracted" in
   [findings-measurements.md](findings-measurements.md).
   Also done: a vibrato in register units is written as offsets (`in_register_units`).
   And the routed-only filter with the song's movement (`Song::filter`,
   `PatchSynth::set_filter`) and the modulator (`modulator` in `extract.rs`); figures
   in "The song's filter, routed-only instruments and the modulator".
   And the chord kept on the note (2026-12-22): pitch kind `chords` in the spec, the
   schema, both players and a test vector; `Song::with_chords_on_notes` and
   `song_check --chords-on-notes`; no export joins the chords, since nothing in a
   MIDI file says a note's chord (velocity did for a day and was withdrawn
   2026-12-23). It was decided as a later
   kind and brought into version 1 on the user's word the same day, so that filter
   movement and the chord are one format release.
   Fixed 2026-12-23 after a review: the replay gave the filter to a note tied on under
   a held one, which starts nothing; `with_chords_as_notes` dropped the modulator and
   the register-unit pitch of a program; `export_song --v1` could write a rate or an
   envelope step outside the format's range, and failed on a tune with no instruments.
   The instrument's `Program` in `sid-instrument` has the envelope steps, the cutoff
   table and the register-unit pitch step (2026-12-22), and a pitch table for each
   further chord with `Instrument::note_on_chord` (2026-12-23): what the plugin's
   program format 5 holds.
   As planned:
   `Patch` to and from version 1 in `patch.rs` (`Patch::from_json`, `to_json`), and
   `parse_bank(text)` that dispatches on the first non-whitespace character and returns
   the patches, the rate and, per patch, either the patch or the reason it is a
   placeholder. Version 0's `arp`, `drum` and `vib` are converted to tables as the spec's
   table says. The extractor, `PatchSynth` and the instrument's program get the filter
   program and the chord, with the reconstruction check before and after.
6. Built in the plugin repository (2026-12-23, not released): it reads a version 1 bank
   with `bank::Bank::parse`, and plays the envelope steps, the cutoff table, the
   register-unit steps. A patch of kind `chords` loads and every note plays its first
   chord; the others are not kept in its saved program (decided 2026-12-23). Not played there: the modulator and the song's filter of a routed-only
   instrument.
   As planned, and not kept: the reader was to be released before any writer changed.
   Reader and writers are in one build instead, and its notes say that an export
   made by it needs it.
7. Done 2026-12-23: `export_song` writes version 1 (`--v0` for the old form), and the plugin's export and the lab's Save bank write
   version 1. An NTSC tune's bank keeps its clock and says so in the clock key
   ("Decided").
8. Done (2026-12-22). Test vectors in `crates/sid-player/tests/sidpatch/` (its README
   gives the form): 12 hand-written vectors with the registers after each call as
   `play::Player` leaves them, each naming the spec rule it checks, and 21 invalid
   files with the expected placeholders or error. Run by `tests/sidpatch_vectors.rs`;
   `SIDPATCH_WRITE_VECTORS=1` writes the expected results again. Never from a tune.
   The spec names `play::Player` as the reference player now. `PatchSynth` is not run
   on the vectors: `tests/sidpatch_play.rs` holds it to `Player`.
9. Serve the spec and schema from the site at the schema's `$id`.
10. Done: the plugin repository has the format (steps 6 and 7).

## Rules

- Never change what a version 1 field means once step 3 is done. A change to what an
  accepted patch plays takes `sidpatch` 2; a new `kind` does not.
- Never write a reader that rejects a file for a key it does not know.
- Always refer to a patch by its `id`, never by its place ("Decided").
- Always write the rights notice into a tune-derived bank (`notice`).
- The binary program (`sid_params::program` in the plugin repository, formats 1 to 4) is
  not part of this format. It is compiled from a patch and stays internal to the plugin.

## Decided

By the user, 2026-12-22, after a review of the draft, the survey and the Sidplayer book.
All are written into the spec and the schema.

| Question                         | Decision                                                                                                   |
|----------------------------------|------------------------------------------------------------------------------------------------------------|
| How a song refers to a patch     | every patch has a required `id`, a string, unique in the file; the order is display order; a version 0 file gets ids from the places |
| Clock                            | a clock key, PAL when absent, allowed on the file and on a patch; writers never convert; the spec defines the conversion to another clock exactly |
| Chip model                       | one optional key on the file, 6581 or 8580, from the tune's header; a hint, absent means unknown            |
| Call rate                        | `rate` on the file, and a patch may have its own                                                           |
| How many patches a reader reads  | at least 256                                                                                               |
| Pitch from cents                 | defined exactly with an integer table for an octave; no tolerance; `PatchSynth` changes to match          |
| The gate                         | the data says it all: no gate set at call 0 "whatever step 0 says", no gate implied for a program without one; the version 0 converter applies the old rules once |
| Room to grow                     | `filter`, `envelope` and `cut` each get a `kind`                                                         |
| A patch larger than a reader can hold | a placeholder with the reason, never the patch cut short                                              |
| Pitch table steps                | three: cents from the note, frequency-register units from the note, a fixed register value                 |
| The pulse `swing`                 | an optional width it starts at, between its ends; at `low` when absent                                      |
| Kinds of `filter`                 | fixed; a table of cutoffs a call; a sweep and a wrap (start and step); routed only, where the patch writes no cutoff |
| Kinds of `envelope`               | fixed; a table: values written at given calls after the note-on, under the gate                            |
| The shared registers             | a patch writes its own bits only: the modes, the resonance, its routing bit; never the volume, voice 3 off or another voice's routing |
| The chip's own settings          | the song's, not the bank's: volume, voice 3 off, external input; the spec says so                          |
| Ring and sync modulator          | its pitch as the note moved by a number of cents, or a fixed register value; a flag that its voice makes no sound of its own; no program of its own |
| The chord on the note            | in version 1 as the `pitch` kind `chords` (changed 2026-12-22; first decided as a later kind)              |
| An `id`                          | 1 to 64 characters, compared exactly; of two patches with one id the first keeps it                         |
| A filter's `modes`                | may be empty: a routed voice with no mode is how tunes silence a voice                                     |
| When the modulator is set        | only when the voice before the note's holds no note; that voice is then always silenced (no `silent` flag) |
| `rate` across clocks             | the file's applies to patches on the file's clock; a patch on another clock without its own steps once a video frame of its clock |
| What two players agree on        | the content of every register after each call and the order of writes the spec gives, not the list of writes |
| A bad value at the top level     | a hint is ignored; a bad `rate` makes every patch that would take it a placeholder                         |
| Pitch, how                       | from the cents above MIDI note 0, with one table of 1200 values and one number a clock; never from the note's rounded register |
| JSON's loose ends                | of two equal keys the last counts; a reader accepts 16 levels and 4 MiB                                    |
| Where a bank came from           | keys named in the spec: title, author and released (the tune's header), subsong and seconds, and the tool that wrote the file |

What follows from them:

- Never refer to a patch by its place in new code: the id is the reference. `MidiFile`
  and the plugin's `mapping.json` carry it.
- A player steps each note at its patch's rate and reads its register values for its
  patch's clock. A file keeps what the tune wrote: converting at the writer loses it for
  good (a slide's step rounded is a slide up to about 4 % off).
- A reader whose chip runs on another clock plays the patch in its own clock's terms
  and converts two things, as "Another clock" in the spec says: every frequency register
  value at the moment it is written, and the length of a call. Converted once, after
  everything else, so a slide's rounding does not add up, which converting its step
  would. Never leave the rounding to the reader: two readers would differ, which the
  exact pitch table is there to prevent. `sid_params::tune::on_pal` in the plugin
  repository, which converts a song's values, gives way to that. The test vectors
  (step 8) have an NTSC case.
- The pitch numbers are generated, not typed: `cents` and `base` in
  `docs/sidpatch-1.tables.json` are the nearest integers to the values the spec names.
  Checked when generated: no value is nearer than 0.0001 to a half, so double precision
  decides every rounding. A test is to generate them again and compare (step 4). The
  spec's integer steps are the definition: over 52,002 pitches on the two clocks they
  give the nearest register value but for 3, which are one step off.
- `PatchSynth` computes a moved pitch from the note's rounded register, with the
  fraction dropped and at most four octaves up. Version 1 does not, so its values move by
  a step in many places. The version 0 converter holds a step at 4800 cents.
- `PatchSynth` writes a register on change. That stays allowed: the vectors compare
  contents.
- The exact pitch table changes what `PatchSynth` writes by up to one register step.
  Measure the reconstruction check before and after, and tell the user: the plugin's
  sound moves with it.
- The version 0 reader keeps the two gate rules, so no existing file plays differently.

## Open questions

- `PatchSynth` steps every voice at one rate, the caller's: a bank whose patches name
  different rates is played at one. `play::Player` leaves the calls to the caller.
  Whether `PatchSynth` needs a rate per voice is open; the songs exported so far have
  one rate.
- `midi_to_reg_at` and `st_to_reg` in `patch.rs` still compute through `f32`. Nothing
  that is played uses them now; `midi_to_reg_at` is public and the extractor names a
  note by it. To be replaced by `bank::register` with the handover.
- An envelope table has 1 to 16 steps, each with the call it is written at, and writes
  nothing after the note-off.
- A filter table ends in `hold` or `loop`; a filter program runs on after the note-off;
  of two notes with filter programs on a chip, the last started moves the cutoff.
- `cut` has the one kind `envelope`.
- `clock` is `pal` or `ntsc`, `model` is `6581` or `8580`, both strings; `subsong` counts
  from 1.
- A modulator's interval is from the note's own pitch, not from where its pitch program
  is.

Still to settle:

- The filter is one for a chip's three voices. A movement that follows the song and not
  the note is in `Song::filter` (2026-12-22), and its instruments are `routed`. How it
  is written into the MIDI file (controllers) is still the open item "Shared-filter
  automation" in [plan-song-export.md](plan-song-export.md): until then an exported
  song does not carry it.
- Two notes with filter programs sounding together on one chip: which program moves the
  cutoff. Inferred: the last note started, as the spec says for the fixed filter. Not
  measured.
- How a song names a patch's id: in the MIDI file, and in the plugin's `mapping.json`.
  The spec leaves it to the song format. In the draft of one, a note's `patch` is the id
  ([plan-song-format.md](plan-song-format.md), 2026-12-28).
- A stacked patch: one note on all three voices of a chip, each voice its own patch
  (`sid_instrument::Patch::stack`, 2026-12-27, built for the plugin; the extractor
  finds none and is not asked to). The format has no word for it: a patch is one
  voice. Designed 2026-12-27, agreed by the user, not built and not in the spec:
  - An entry of `patches` with `id`, `name` and
    `"stack": {"kind": "voices", "voices": [{"patch": ID, "cents": C}, ...]}` in
    place of `envelope` and `wave`. No new value of `sidpatch`: both of those are
    required, so a reader that does not know `stack` already makes a placeholder of
    the entry and keeps its id, which is the spec's condition for adding without a
    new version.
  - `voices` has 1 to 3 members in chip order (voice 1, 2, 3; ring and sync listen
    to the voice before). Each names a plain patch of the same bank, playable on
    its own too. `cents` is optional and moves that voice's note, so two voices a
    few cents apart need one patch. In `sid-instrument` it lands in a row's
    `tune` (whole semitones) and `fine` (the rest, `FINE_MAX` cents either way),
    so its range is not held to the fine tune's.
  - A stack that names an id the bank does not have, a placeholder or another stack
    is a placeholder.
  - Writers never write `envelope` or `wave` on a stack; a reader that finds both
    makes a placeholder.
  - A member's `modulator` needs no new rule: it is set only when the voice before
    holds no note, and in a stack that voice does.
  - The chip has one filter: the last member in order with a filter of its own
    sets it, and `routed` members only route.
  - A stacked note takes a whole chip. How many chips there are stays the player's
    business, as voice allocation is.
  - What it costs: a section of `docs/sidpatch.md`, the schema, the reader and
    writer in `bank.rs`, `play::Player` and new test vectors.
  - The catch: `sid-instrument` runs one `Program` on all three voices of a stack,
    so the plugin could load only a stack whose members are one patch at different
    `cents`. Any other is three programs, larger than that reader can hold, and a
    placeholder there until the instrument has a program for each voice (not asked
    for).
  - When: with the next format release and not on its own. Nothing writes a stack
    into a bank today.
- Whether a patch needs to say anything about the chip of a tune for several chips.
  Inferred: no, the song says it ("Tunes for several chips" in
  [plan-song-export.md](plan-song-export.md)).

## Sidplayer

The user wants the format to hold the sounds of COMPUTE!'s Sidplayer (`.MUS`, the
Compute's Gazette SID Collection). Read 2026-12-22 from the Enhanced Sidplayer book
(Chamberlain, 1988, the user's copy), two format notes and the SidNews letters in that
collection. Never from a player's source.

Sidplayer has no instruments. A voice's stream sets its sound command by command, each
setting stands until changed, and the player steps once a jiffy (1/60 s). An
"instrument" of it is a voice's settings at a note. Its commands against version 1 as
decided:

| Sidplayer                                                     | Version 1                                                                                      |
|---------------------------------------------------------------|------------------------------------------------------------------------------------------------|
| `ATK` `DCY` `SUS` `RLS`, `WAV` with combinations, `SNC`, `RNG` | held: `envelope`, `wave`                                                                        |
| `P-W`; `P-S`, a step added each jiffy from the width at every note, wrapping, running on over a tie | held: `pulse` `fixed` and `wrap`                                |
| `PNT`, `HLD`: when the release starts, counted from the note's end and start | not a patch's: the note's end in the song                                     |
| `TPS`, `RTP`, `DTN`                                           | not a patch's: the note's pitch and tuning in the song                                         |
| `VDP`, `VRT`: a triangle, so many frequency-register units a jiffy, turning every so many jiffies | not held as it is: a table step is cents, so one vibrato is another table at every pitch |
| `PVD`, `PVR`: the same on the pulse width, around the `P-W` value (shape not stated) | `swing`, if it may start between its ends                                  |
| `F-M`, `RES`, `F-C`, `FLT`                                    | held: `filter`. `F-C` is 0 to 255; how it maps to the 11 bits is not stated                    |
| `F-S`: the cutoff swept, wrapping "like pulse width"          | a `filter` kind like the pulse's sweep                                                         |
| `AUT`: the cutoff set from each note's pitch plus an offset (formula not stated) | a later `filter` kind                                                    |
| `POR`: each note glides from the pitch before it, a register step a jiffy | a later `pitch` kind; it needs the pitch of the note before                  |
| `SRC` `DST` `SCA`: OSC3, ENV3 or one song-wide LFO (`LFO` `RUP` `RDN` `MAX`), times a power of two, added each jiffy to frequency, pulse width or cutoff | later kinds; the chip readback needs a player that reads it |
| `VOL`, `BMP`, `3-O`, `F-X`: master volume, voice 3 off, external input | the chip's, no place in a patch                                                |

Six items came of it, each because it cannot be added later without version 2. All six
are decided ("Decided"); they are kept here for the reasons:

- A table step in frequency-register units from the note, beside cents and the fixed
  register value. Without it a Sidplayer vibrato is one instrument a pitch. Other
  players' vibratos are in register units too (the `slide` end and the `swell` already
  are). A reader that does not know the step plays a placeholder, so it could come
  later; it is common enough to be there from the start.
- `swing` with a width it starts at, between `low` and `high`: a new key on an existing
  kind, which is version 2 if it comes later.
- The kinds of `filter` from the start: fixed, a table (the survey), a sweep and a
  wrap (Sidplayer).
- Who owns `$D418`. The draft's call 0 writes the modes "with the volume at 15", which
  takes the master volume and the voice-3-off bit from whoever set them. Proposed: a
  patch sets the mode bits and nothing else there; likewise in `$D417` only its own
  routing bit and the resonance.
- Whether the file has a place for the chip's own settings (volume, voice 3 off,
  external input), or they are the song's.
- The ring and sync modulator: Sidplayer's recipes pin it as the same note moved by a
  number of half steps, on a voice that is silenced (`3-O`). So the modulator's pitch is
  given from the note, not only as a frequency.

### Measured (2026-12-23)

The sibling project `undead-sid-mus` ran the Enhanced player as an opaque program on
this repository's 6502 core and states every command as a rule in integers. Its
`agent_docs/findings.md` owns the rules and `agent_docs/handover-undead-sid.md` is the
summary for this plan; never restate them here. Its model predicts all 25 registers of
every call and matches the player on 17307 of the 17308 collection files that use only
commands with a rule (its figures). The original 1985 player is not measured.

What the sources did not state, as measured there:

| Question                               | Answer                                                                    |
|----------------------------------------|---------------------------------------------------------------------------|
| `F-C` to the cutoff register           | 8 times the value: the high 8 of the 11 bits                              |
| `AUT`                                  | the cutoff from a table over octave and semitone, plus the offset         |
| Vibrato at a note start                | does not start again: the phase carries across notes and stops in a rest  |
| Vibrato's centre                       | the note; depth in register units a call                                  |
| PAL machines                           | nothing is done for them: the same period in cycles, so slower and flat   |

What this means for the format (inferred here, nothing decided):

- Version 1 holds a pitch, pulse and cutoff program as a function of the note's age.
  Sidplayer's vibrato, pulse vibrato and pulse sweep over a tie are state of the voice
  that outlives the note. A patch per note gives them from the start at every note,
  which is not what the player does. Exact Sidplayer sound needs either a kind whose
  phase the voice keeps, or a player of the stream that is not a patch player.
- Portamento starts from the pitch of the note before, with its detune: the note
  before is the song's, as expected. A rest ends a glide.
- The cutoff is one for the chip, yet a sweep starts from a value the voice remembers,
  and `AUT` sets it from the note. It fits `Song::filter` better than a patch's filter.
- The modulation sources add to a register for one call only and read `$D41B` and
  `$D41C` from the call before: 42 of the collection's files, and they need the chip.
- The call period is 17046 cycles on both clocks, and `JIF` changes it mid-song: a
  `rate` that is not the frame's, which version 1 has, but not one that changes.

The model moved here the same day as `crates/sid-player/src/mus.rs`
([architecture-player.md](architecture-player.md), "Sidplayer music"): its rules stay
that project's. Built the same day: `MusHost`, the registers as a tune's writes, so the tools and the
extractor take a `.MUS` file. Left: a reader into a `Song` straight from the stream.

Added to that handover later the same day, neither a patch's business:

- Words: `FLG` raises a flag at a call, and a `.WDS` file beside the `.MUS` holds the
  lines. The player's part is measured; how a display advances is from documents only.
- Six voices (`.STR`): not measured. The user decided 2026-12-23 to play it as a
  second, independent run of the same rules on a second chip, and always to label
  that as assumed, in code and in what a user sees. Built so 2026-12-24
  ([architecture-player.md](architecture-player.md), "Sidplayer music"), with a
  song's length from its rules.

Asked of this repository by that project: a way to choose or record what a read of
`$D41B` or `$D41C` returns on the RSID host. Built 2026-12-23 on the RSID host:
`RsidPlayer::on_sid_read` ([architecture-player.md](architecture-player.md)).

Not this plan's to decide:

- A saved-source section in the plugin's project state (the patch as version 1 JSON
  beside the `PROG` bytes), so a later build can compile it again without the loss of
  the binary format. A plugin-repository decision.
- A pinned ring and sync modulator enters as new keys or kinds here first; the binary
  format follows.
