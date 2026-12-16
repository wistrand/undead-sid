# Design: arpeggio chords in the song export

Status (2026-12-16): part 1, the export option "write chords as notes", is built in this
repository (`Song::with_chords_as_notes`, `export_song --chords-as-notes`) and not yet
offered by the plugin. Part 2, the chord kept per note, is design only. Read with
[plan-song-export.md](plan-song-export.md), which owns the song representation and the
MIDI layout.

## The problem

A SID tune plays a chord on one voice by stepping through its pitches, one a frame. The
extractor keeps the steps in the instrument (`PitchProg::Table` ending in a loop) and
writes the note as one key. Two things follow:

- On any instrument but ours the file has one note where the tune has a chord.
- Every chord is an instrument of its own.

Measured on 48 tunes, 60 s each, after "Keys and note length" (2026-12-16; the program was
not kept). Counted: patches whose loop is 2 to 6 pitches, each within 20 cents of a whole
semitone from the note.

| Measure                                                  | Value                      |
|----------------------------------------------------------|----------------------------|
| such patches, of 1068                                    | 217, playing 2915 of 24149 notes |
| with 2 pitches, with 3, with 4 or more                   | 137, 44, 36                |
| sounds left if patches that differ in the loop are joined | 95                        |
| instruments in all then                                  | 946                        |
| tunes with more than 16 instruments                      | 30 to 28                   |
| most chords on one sound                                 | 12 (Kite Circuit)          |
| longest loop                                             | 24 steps                   |
| two chords of one sound starting together                | never                      |

The 137 of two pitches (2026-12-16, same tunes; Turbo Outrun is there in two files):

| Two pitches                          | Patches | Notes | Tunes                                                   |
|--------------------------------------|---------|-------|---------------------------------------------------------|
| whole octaves                        | 74      | 1141  | 16 files                                                |
| another interval, noise in the sound | 41      | 569   | International Karate, Warhawk, Sanxion, three others    |
| another interval, no noise           | 22      | 106   | Kentilla, Turbo Outrun (both files), Ghouls'n Ghosts    |

The last row is thirds, fourths and fifths, and one fifth over an octave: chords of two
notes. The row above it is drum-like: the waveform goes to noise within the first few
frames, and the intervals are the same for every note of the sound (always 5 semitones in
International Karate, 9 or 18 in Warhawk).

## Part 1: "write chords as notes"

For editing a tune's harmony, or playing the export on other synthesizers. Off by default:
the default export is the one that sounds like the tune.

### What it does

`Song::with_chords_as_notes(&self) -> Song` returns a copy in which every chord note is
one note per pitch. MIDI file and bank are both written from that copy, so track N still
plays line N of the bank, and `midi.rs` does not change.

- A note is a chord if its patch's pitch table ends in a loop of 2 to 6 different pitches,
  each within `CHORD_CENTS` of a whole semitone from the note, with no fixed-register step
  in the loop and no noise in the waveform program. Pitches that are all whole octaves
  apart stay in the instrument (decided by the user, 2026-12-16).
- Its lowest and highest pitch are within `CHORD_SPAN` of each other. Without that limit
  two loops of the 48 tunes passed that are no chords: 0, 1, 2 (International Karate) and
  -1, 0, 2, 15, 32, 36 (Impossible Mission II).
- A note that ends before the loop begins is one note, unless its instrument plays on
  after the gate.
- Its notes are the note's root plus each offset, rounded to the semitone, each pitch
  once. They have the start, end, voice and `tuning_cents` of the note.
- The patch they play has the pitch table replaced by `Steady`. Never leave the loop in:
  every key would arpeggiate, and the plan forbids the same modulation as notes and in
  the patch.
- Patches that are then equal in all but name, pulse values and cutoff become one, and
  have the values of the one most used. A plain patch that equals a chord's joins it too.
- A pitch outside MIDI's range is left out and counted in `MidiFile::left_out`.
- Where a note starts on a key its track already holds, from another voice, the earlier
  one ends there and the later one lasts as long as either did. Two that start within a
  player call of each other are one note.
- A chord note is not tied, and nothing is tied to it: five of the 2915 notes are tied
  today. The note after it starts with a gate of its own.

### What is lost, and must be said to the user

- The arpeggio: the chord sounds as a block.
- The order of the steps, how often each is played, and the steps before the loop. They
  are in the default export only.
- One chip voice. A chord takes as many voices as it has pitches, and the plugin has three
  a chip (`VOICES`). On one chip a chord of four loses a note. The option is for other instruments; with the plugin, use the default.

### Where it shows

| Place                    | Change                                                              | Repository         |
|--------------------------|---------------------------------------------------------------------|--------------------|
| `song.rs`                | `Song::with_chords_as_notes`                                        | `undead-sid`       |
| `export_song`            | `--chords-as-notes`                                                 | `undead-sid`       |
| export panel, standalone, web page | a switch "write chords as notes", off                     | plugin repository  |
| the package's description | whether the switch was on, and the text of "What is lost"          | plugin repository  |

The reconstruction check is not run on such a song and `recon::replay` must never be given
one: several notes of one voice sound at once, which no other `Song` has. State that on
the function.

### Measured (2026-12-16, 48 tunes, 60 s)

| Measure                             | Default | Chords as notes |
|-------------------------------------|---------|-----------------|
| notes                               | 24149   | 26977           |
| instruments                         | 1068    | 1007            |
| tunes with more than 16 instruments | 30      | 28              |

15 files change. What they hold reads as harmony: triads and their inversions, sevenths
and sixths, fourths and fifths. Arkanoid, Comic Bakery and Rambo write theirs with the octave on top.

### Tests

- A scripted major arpeggio (the one in `extract.rs`'s tests) gives three keys with one
  start and one end, on a steady patch.
- An octave swing, a vibrato and a drum stay one key with their table.
- Clean Room against its score: every chord note becomes three, with the pitches of
  `INSTRUMENTS` (188 notes in the first 60 s), and its three arpeggio instruments become
  one.
- Two voices that meet on one key give no overlapping notes on a track.
- The default export is byte for byte what it was.

## Part 2: the chord kept per note

For fewer instruments in the default export, with the sound unchanged. It needs the
plugin to take part, so it is the larger piece.

- A patch holds a list of chords (the loops, as played, order included). The first is the
  most used and is what a key plays when nothing says otherwise.
- `SongNote` gets the index of its chord. `PatchSynth` takes it at the note-on, so the
  reconstruction check still covers the result and must not get worse.
- Patches are joined when they differ in the loop only. One loop of two pitches and one
  of three can be one sound here, unlike in part 1: nothing is lost by it.

### How the chord reaches the plugin

| Carrier               | Verdict                                                                  |
|-----------------------|--------------------------------------------------------------------------|
| note velocity         | chosen: it belongs to the note and is copied and moved with it            |
| controller            | rejected: one value for the channel, and its order against a note-on at the same time is not certain in a host |
| file with times       | rejected: wrong as soon as a note is moved                                |
| text events           | rejected: plugins do not receive them                                     |

Chord i is velocity `VELOCITY + i`: 100 for the most used, then 101 and up. Other
synthesizers then play every note about equally loud, as they do now. That leaves room
for 28 chords, and 12 is the most seen; further ones stay instruments of their own.

- The plugin today reads velocity only as zero or not (`Processor::apply_event`), so a
  new file plays in an old plugin, every note with the first chord.
- Reading velocity as a chord has to be a switch that the exported projects set. With it
  always on, a key played by hand would pick a chord by how hard it was hit.
- A host's velocity edits (humanize, compress) change chords. Say so in the package.
- The program in a saved state is a published format. Chords need a new format number,
  and formats 1 to 3 must still be read. How many chords of how many steps it holds is the
  plugin repository's decision: 24 steps cover every loop measured.

## Order of work

Part 1 first: it is in this repository but for a switch, changes no format, and is useful
alone. Part 2 only if the instrument count still matters after it: over 48 tunes it saves
at most 122 of 1068, most of them in Warhawk, International Karate, Kite Circuit and
Kentilla.

## Open questions

- Whether part 1 should also offer the chord as fast single notes, a step each. It would
  keep the arpeggio on any synthesizer and make the file hard to edit. Not planned.
