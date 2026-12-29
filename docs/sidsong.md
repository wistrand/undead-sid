# The `.sidsong` format, version 1

Status: DRAFT, 2026-12-29. Nothing here is decided for good: the shape below is a first
proposal, written so that a song extracted from a tune and a song written by hand or by a
program are one thing. In `crates/sid-player` there are a reader and a writer
(`src/sidsong.rs`), a reference player (`src/songplay.rs`), test vectors
(`tests/sidsong/`) and a writer of `.sid` files that play a song (`src/songsid.rs`).
What is still open is listed under "Open" at the end.

A `.sidsong` file is a song for one to three MOS 6581/8580 SID chips: the notes, the bank
of instruments they are played with, and what is the song's own and no instrument's (a
filter that moves with the song, the volume). The instruments are a `.sidpatch` bank,
version 1, as [sidpatch.md](sidpatch.md) describes it; this page says nothing about what a
patch is, only when its notes start and end.

A song may also have tracks: parts that an instrument plays and no chip, with that
instrument's own sound ("Tracks"). This page says when their notes are and nothing of
how they sound.

The schema is [sidsong-1.schema.json](sidsong-1.schema.json) (JSON Schema draft 2020-12).
This page is the authority where they differ.

The format may be implemented by anyone, in any program, under any license.

## The file

One JSON document (RFC 8259), UTF-8, no byte order mark. The extension is `.sidsong`.
Every number this page gives a meaning is a whole number.

```json
{
  "sidsong": 1,
  "calls": 100,
  "loop": 48,
  "models": ["8580"],
  "beat": 12,
  "title": "Two notes",
  "bank": {
    "sidpatch": 1,
    "patches": [
      {"id": "lead", "name": "lead", "envelope": {"kind": "fixed", "attack": 0, "decay": 9, "sustain": 8, "release": 6}, "wave": [{"control": ["gate", "saw"]}], "filter": {"kind": "routed"}}
    ]
  },
  "notes": [
    {"at": 0, "length": 24, "voice": 0, "note": 57, "patch": "lead"},
    {"at": 24, "length": 24, "voice": 0, "note": 60, "cents": -14, "patch": "lead", "tie": "pitch", "slide": 6},
    {"at": 48, "length": 12, "voice": 0, "note": 64, "patch": "lead", "label": "melody"}
  ],
  "filter": [
    {"at": 0, "cutoff": 400, "resonance": 8, "modes": ["low"]},
    {"at": 48, "cutoff": 400, "to": 900, "over": 24, "resonance": 8, "modes": ["low"]}
  ],
  "volume": [
    {"at": 0, "volume": 15}
  ]
}
```

### Time

A song is played by calling its player at a steady rate, as a C64 tune is. A **call** is
one such step; every time in the file is a number of calls from the start of the song,
the first call being 0. Nothing in a song happens between two calls.

`clock` and `rate` say how long a call is, as they do in a bank: `rate` cycles of the
`clock`. Most songs are called once a video frame and name no rate.

### Top level

| Key        | Type              | Required | Meaning                                                                                            |
|------------|-------------------|----------|----------------------------------------------------------------------------------------------------|
| `sidsong`  | integer, 1        | yes      | the format version                                                                                 |
| `calls`    | integer           | yes      | how long the song is, 1 to 16777215 calls                                                          |
| `bank`     | object            | no       | the instruments: a whole `.sidpatch` version 1 document; absent only where no note names a patch   |
| `notes`    | array of notes    | yes      | the notes outside any pattern; may be empty                                                        |
| `patterns` | array of patterns | no       | runs of notes written once ("Patterns")                                                            |
| `plays`    | array of plays    | no       | where the patterns are played                                                                      |
| `clock`    | string            | no       | `pal` or `ntsc`: the clock of the chips the song is played on; default `pal`                       |
| `rate`     | integer           | no       | cycles of the clock between two calls, 1000 to 100000; default one video frame                     |
| `chips`    | integer           | no       | 1 to 3; default 1                                                                                  |
| `models`   | array of string   | no       | `6581` or `8580` for each chip, the first chip first: the chips the song was made for; a hint      |
| `loop`     | integer           | no       | the call the song goes on at after its last, below `calls`; absent: the song ends                  |
| `filter`   | array of moves    | no       | the filter where it is the song's ("The song's filter")                                            |
| `volume`   | array of moves    | no       | the volume of each chip; without one for a chip it is 15 from the start                            |
| `tracks`   | array of tracks   | no       | the parts an instrument plays and no chip ("Tracks")                                               |
| `mix`      | array of places   | no       | a level and a place between left and right for each chip ("Level and place")                       |
| `beat`     | integer           | no       | calls a beat, 1 to 65535: for whoever shows or edits the song                                      |
| `tempo`    | array of changes  | no       | how long a beat is where `beat` cannot say it: for whoever shows or edits the song                 |
| `notice`   | string            | no       | who holds the rights to what the song was made from; writers of tune-derived songs always write it |
| `title`    | string            | no       | of the song                                                                                        |
| `author`   | string            | no       | likewise                                                                                           |
| `released` | string            | no       | likewise                                                                                           |
| `tool`     | string            | no       | the program that wrote the file, and its version                                                   |
| `$schema`  | string            | no       | for editors; readers ignore it                                                                     |

`models` changes nothing a song plays. A cutoff value is another frequency on a 6581 than
on an 8580, and a song for two chips may want one of each, so a player may use it to pick
the chips or to warn, and a writer of a `.sid` file to say in the file's header what each
chip is. It names every chip or is absent, which means not known. The bank's `model` is
the same hint for instruments taken out of the song.

`beat`, `tempo`, `title`, `author`, `released` and `tool` are for people. Readers may show
them and never act on them.

`beat` says a beat that is a whole number of calls, the same throughout. `tempo` says
every other: a list of `{"at": N, "cycles": C}`, each saying that from call N, below
`calls`, a beat is C cycles of the clock long (1000 to 1000000000), in the order of `at`. 120 beats a minute
on a PAL machine is 492624 cycles a beat, which is no whole number of calls. Beat 0
starts with call 0. Before the first change a beat is `beat` calls long, or without
`beat` as long as the first change says. Nothing is played by it: a song whose beats
change length still counts in calls, and a note stays in the call the file gives it.

A song made from a tune is derived from the tune, and so is its bank. A writer of such a
song writes `notice` on the song and on the bank.

A song whose notes name no patch, one of tracks alone for instance, may be without a
`bank`. A bank that is there has a patch, as every bank has.

The bank is the song's own. Whatever clock and rate the bank or one of its patches names,
a patch of a song is stepped once for every call of the song, and its register values are
converted for the song's clock as "Another clock" in [sidpatch.md](sidpatch.md) says. A
writer gives the bank the song's clock and rate, so that the bank taken out of the song
plays as it does in it.

### A note

| Key      | Type    | Required | Meaning                                                                    |
|----------|---------|----------|----------------------------------------------------------------------------|
| `at`     | integer | yes      | the call it starts in; below `calls`                                       |
| `length` | integer | yes      | calls until its note-off, 1 to 16777215                                    |
| `voice`  | integer | yes      | 0 to 2: the voice of its chip                                              |
| `chip`   | integer | no       | below `chips`; default 0                                                   |
| `note`   | integer | no       | MIDI note number, 0 to 127                                                 |
| `cents`  | integer | no       | how far the pitch is from the note, -100 to 100; default 0                 |
| `patch`  | string  | no       | the `id` of a patch of the bank                                            |
| `tie`    | string  | no       | `pitch`, `program` or `strike`: how it joins the note the voice holds      |
| `chord`  | integer | no       | which of its patch's chords it plays, 0 to 255, the first being 0; default 0 |
| `slide`  | integer | no       | on a note tied by `pitch` or `program`: calls its pitch takes to get there, 1 to 65535 |
| `label`  | string  | no       | a name for the part the note belongs to; for people                        |

A voice is a voice of a chip, and a note says both. The three voices of a chip share its
filter, and ring modulation and sync couple them: a reader never moves a note to another
voice or another chip.

A note without `note` or without `patch` is not played. It is in the file because a song
made from a tune keeps what it could not name, and a reader treats it as absent in
everything "Playing a song" says.

`notes` are in the order of `at`. Notes of one call are played in the order of the file,
and after them those that plays put in that call ("Patterns"). A note may end after the
song does; nothing is played past `calls`.

### Patterns

A song that repeats can say so. A **pattern** is a run of notes for one voice, written
once. A **play** puts it into the song: from a call on, on a voice of a chip, so many
times in a row, higher or lower. One pattern can be the lead on one voice and its echo
on another, or the bass and the bass a fourth up. Both lists may be absent.

A pattern:

| Key      | Type           | Required | Meaning                                                                                            |
|----------|----------------|----------|----------------------------------------------------------------------------------------------------|
| `id`     | string         | yes      | what its plays name it by; 1 to 64 characters, and no two patterns of a song have the same         |
| `length` | integer        | yes      | calls from the start of one repeat to the start of the next, 1 to 16777215                         |
| `notes`  | array of notes | yes      | as "A note" has them, without `voice` and `chip`; `at` is from the pattern's start, below `length` |

A play:

| Key         | Type    | Required   | Meaning                                                                                     |
|-------------|---------|------------|---------------------------------------------------------------------------------------------|
| `at`        | integer | yes        | the call its first repeat starts in; below `calls`                                          |
| `pattern`   | string  | yes        | the `id` of a pattern of the song                                                           |
| `voice`     | integer | or `track` | 0 to 2: the voice its notes are on                                                          |
| `chip`      | integer | no         | below `chips`; default 0                                                                    |
| `track`     | string  | or `voice` | the `id` of a track: its notes are that track's ("Tracks"); then without `chip` and `patch` |
| `times`     | integer | no         | how many times in a row, 1 to 65535; default 1                                              |
| `transpose` | integer | no         | semitones added to the `note` of every note, -127 to 127; default 0                         |
| `patch`     | string  | no         | the patch of the pattern's notes that name none                                             |
| `label`     | string  | no         | likewise their label; for people                                                            |

A play names a voice or a track, never both. What follows is a play on a voice; one on
a track is in "Tracks".

A play is a way of writing notes and nothing else. Repeat r of a play, r from 0 and
below `times`, starts in call `at` + r × `length`, the length being its pattern's. It
has every note of the pattern, in the pattern's order, as a note of the song: `at` that
many calls on, `voice` and `chip` the play's, `note` higher by `transpose`, `patch` and
`label` its own or, where it has none, the play's, and `length`, `cents`, `tie`, `chord`
and `slide` as the pattern has them. A note that this puts at or past `calls` is not in
the song; the rest of its play is.

The notes of a song are its `notes` and after them what each play writes out, the plays
in the order of `plays`. All of them are in the order of `at`, those of one call
staying in the order just given. Everything this page says of a note is said of these.
So a tied note at the start of a pattern joins whatever its voice holds where the play
puts it, a note of a play is taken over by a later note of the song's own on its voice
as any note is, and a song with plays and the same song with those notes in `notes` are
one song.

```json
{
  "sidsong": 1,
  "calls": 144,
  "bank": {
    "sidpatch": 1,
    "patches": [
      {"id": "bass", "name": "bass", "envelope": {"kind": "fixed", "attack": 0, "decay": 9, "sustain": 8, "release": 6}, "wave": [{"control": ["gate", "saw"]}]}
    ]
  },
  "patterns": [
    {"id": "bass a", "length": 48, "notes": [
      {"at": 0, "length": 12, "note": 33},
      {"at": 24, "length": 12, "note": 45, "label": "octave"}
    ]}
  ],
  "notes": [],
  "plays": [
    {"at": 0, "pattern": "bass a", "voice": 2, "times": 2, "patch": "bass"},
    {"at": 96, "pattern": "bass a", "voice": 2, "transpose": 5, "patch": "bass", "label": "bass"}
  ]
}
```

Written out, the notes of this song are:

```json
[
  {"at": 0, "length": 12, "voice": 2, "note": 33, "patch": "bass"},
  {"at": 24, "length": 12, "voice": 2, "note": 45, "patch": "bass", "label": "octave"},
  {"at": 48, "length": 12, "voice": 2, "note": 33, "patch": "bass"},
  {"at": 72, "length": 12, "voice": 2, "note": 45, "patch": "bass", "label": "octave"},
  {"at": 96, "length": 12, "voice": 2, "note": 38, "patch": "bass", "label": "bass"},
  {"at": 120, "length": 12, "voice": 2, "note": 50, "patch": "bass", "label": "octave"}
]
```

A pattern holds notes and nothing else: no filter or volume moves, and no plays. A
note of a pattern that names no patch, in a play that names none, is a note without a
patch and is not played.

The plays of a song write out 1048576 notes at most. A play counts as the notes of its
pattern for each of its repeats that starts before `calls`, and the plays are counted in
the order of the file, those on tracks with the others; one that a reader leaves out is
not counted.

`plays` are in the order of `at`, and so are the notes of a pattern.

### Tracks

A song may have parts that no chip of it plays. A **track** is one: notes for an
instrument that is named, with that instrument's own sound. It is there for an
instrument that is more than a voice of a chip (several chips under one key, grains of a
chip's sound) and that plays beside the song's chips or without them. `tracks` may be
absent.

| Key          | Type                 | Required | Meaning                                                                                  |
|--------------|----------------------|----------|------------------------------------------------------------------------------------------|
| `id`         | string               | yes      | what its plays name it by; 1 to 64 characters, and no two tracks of a song have the same |
| `name`       | string               | no       | for people                                                                               |
| `instrument` | string               | yes      | what plays the track, by the name its maker gave it; not empty                           |
| `sound`      | object               | yes      | the track's sound as that instrument has it; nothing in it is this page's                |
| `level`      | integer              | no       | 0 to 200; default 100 ("Level and place")                                                |
| `pan`        | integer              | no       | -100 to 100; default 0                                                                   |
| `notes`      | array of track notes | no       | the track's notes outside any pattern                                                    |

A note of a track is `{"at": N, "length": L, "note": M}`, all three required: from call
N, below `calls`, the instrument holds MIDI note M (0 to 127), and L calls later (1 to
16777215) lets it go. A track has no voices. Its notes may sound together, as many as its instrument
takes, and none of them takes a voice from a chip. `notes` are in the order of `at`.

A play with `track` in place of `voice` puts its pattern on a track. Its repeats start
where those of any play do. Each note of the pattern that has a `note` is then a note of
the track: `at` that many calls on, `note` higher by `transpose`, `length` that
note's. One that this puts at or past `calls` is not in the song. What else a note of a pattern says (`cents`, `patch`, `tie`, `chord`,
`slide`, `label`) is for a voice of a chip and says nothing on a track. The notes of a
track are its `notes` and after them what each play on it writes out, the plays in the
order of `plays`, all in the order of `at`. One pattern may be played by a voice and by
a track.

```json
{
  "sidsong": 1,
  "calls": 96,
  "tempo": [{"at": 0, "cycles": 492624}],
  "mix": [{"pan": -30}],
  "bank": {
    "sidpatch": 1,
    "patches": [
      {"id": "lead", "name": "lead", "envelope": {"kind": "fixed", "attack": 0, "decay": 9, "sustain": 8, "release": 6}, "wave": [{"control": ["gate", "saw"]}]}
    ]
  },
  "patterns": [
    {"id": "riff", "length": 48, "notes": [
      {"at": 0, "length": 12, "note": 45},
      {"at": 24, "length": 12, "note": 52, "cents": 10}
    ]}
  ],
  "notes": [],
  "plays": [
    {"at": 0, "pattern": "riff", "voice": 0, "patch": "lead"},
    {"at": 0, "pattern": "riff", "track": "bass", "times": 2, "transpose": -12}
  ],
  "tracks": [
    {"id": "bass", "name": "grain bass", "instrument": "example-synth", "level": 80, "pan": 30, "sound": {"grains": 12, "spread": 40}, "notes": [
      {"at": 90, "length": 6, "note": 28}
    ]}
  ]
}
```

(`example-synth` and its sound are made up for this page.) Written out, the notes of
the track `bass` are:

```json
[
  {"at": 0, "length": 12, "note": 33},
  {"at": 24, "length": 12, "note": 40},
  {"at": 48, "length": 12, "note": 33},
  {"at": 72, "length": 12, "note": 40},
  {"at": 90, "length": 6, "note": 28}
]
```

**How a track sounds is not this page's.** `instrument` says what plays it, and `sound`
is that instrument's to define, on a page of its maker's. What this page says is when:
call N begins N × `rate` cycles of the clock after the song starts, and a track's note
starts and is let go at those times, as near as its instrument comes. In a song that
goes round the tracks go round with the chips: a note with `at` of `loop` or more is
there again in every round, and a note held over the seam is held until `length` calls
after its start.

A reader that is not a track's instrument keeps the track and does not play it:

- It plays the chips as "Playing a song" says, which a track changes nothing of, and
  says that it left tracks out: which, or how many and one of them. A song of tracks alone is a song; its chips are silent.
- It writes the track as it read it: `sound` member for member, in the order of the
  file, every number as the file spells it.

A voice of a chip is exact to the register: two players leave the same registers after
every call. A track is not. Its instrument may do what a second program would not do
the same way (grains that start at moments drawn from a seed), and nothing here makes
two renderings of a track the same samples.

The instruments named so far:

| `instrument`       | What it is                                                               | Its `sound`                                                                                                                                                |
|--------------------|--------------------------------------------------------------------------|------------------------------------------------------------------------------------------------------------------------------------------------------------|
| `undead-sid-synth` | this project's synthesizer: one to four chips under the keys, and grains | its settings by their IDs: [sidsong-sound.md](https://github.com/wistrand/undead-sid-synth/blob/main/docs/sidsong-sound.md) in its repository, a draft too |

An instrument may keep something of its own about the song under a top-level key that
is its name, as `undead-sid-synth` does. That key is the instrument's. Every other
reader passes over it, and a writer that is not the instrument does not write it,
since it cannot know that the key is still true of the song it writes. The instrument
uses it only while it agrees with what the file itself says.

### Level and place

For a player with two channels, a song may say how loud each chip and each track is
among the others and where it is between left and right. A **place** is two numbers:
`level`, in hundredths of the part's own level (100 as it is, 0 silent, 200 twice the
amplitude), and `pan`, from -100, all to the left, through 0, the middle, to 100, all to
the right. At `pan` P above 0 the left channel has (100 - P) hundredths of the part and
the right all of it; below 0 it is the other way round.

A track has its place in its own `level` and `pan`. `mix` has the chips': a list of
`{"level": L, "pan": P}`, one for each chip, the first chip first, either member absent
where it is the default. It names every chip or is absent.

A place changes nothing in a register. A player with one channel may keep the levels; a
`.sid` file has no place for either, and its chips sound as they are.

### The song's filter, and the volume

A filter move is `{"at": N, "chip": C, "cutoff": F, "resonance": R, "modes": [names]}`:
from call N the chip's cutoff register is F (0 to 2047), its resonance R (0 to 15) and
its filter modes the ones named (`low`, `band`, `high`, each at most once). `chip` may be
absent and is then 0.

A move may also have `"to": G, "over": L`, the two together: the cutoff then goes from F
to G (0 to 2047) in a line over L calls (1 to 16777215). In call N + k it is
F + (G - F) × k / L, rounded to the nearest whole value and a half upward, for k from 0 to
L, and G from then on. The resonance and the modes are the move's throughout. The chip's
next move ends the line wherever it stands. A line goes on whether the filter is the
song's or the notes' ("Whose the filter is"); it is written only where it is the song's.
This is how a filter that sweeps is said once and not a move a call.

A volume move is `{"at": N, "chip": C, "volume": V}`: from call N the chip's volume is V,
0 to 15.

Both lists are in the order of `at`.

## What a reader does

- A file that is not JSON, has no `sidsong` of 1, no `calls`, no `notes`, or whose
  `clock`, `rate`, `chips` or `calls` is not what the table allows, or whose `patterns`,
  `plays`, `tracks`, `filter` or `volume` is not a list: not read.
- A `bank` that "What a reader does" in [sidpatch.md](sidpatch.md) does not read: the
  song is not read. A patch of it that is a placeholder there is one here.
- A note or a move with a member missing, of the wrong type or out of its range, a note
  that names a patch the bank has not, a filter move with `to` and no `over` or the
  other way round: left out, and reported.
- A pattern without an `id` of 1 to 64 characters, with the `id` of one kept before it,
  without a list of `notes`, or with a `length` out of its range: left out, and reported. A note of a pattern that
  would be left out as a note of the song: left out of the pattern, and reported.
  `voice` or `chip` on a note of a pattern: ignored, and reported.
- A track without an `id` of 1 to 64 characters, with the `id` of one kept before it,
  without an `instrument`, without a `sound` that is an object, with a `level` or a
  `pan` out of its range, or with `notes` that is not a list: left out, and reported. A
  note of a track with a member missing, of the wrong type or out of its range: left
  out of the track, and reported. A `name` that is not a string: ignored, and reported.
- A play with a member missing, of the wrong type or out of its range, one with neither
  `voice` nor `track`, one with `track` and any of `voice`, `chip` and `patch`, one that
  names a track or a pattern the song has not (or no longer has) or a patch the bank
  has not, one whose
  `transpose` takes a note of its pattern outside 0 to 127, one that takes the plays past
  the notes they may write out: left out, and reported.
- Notes, plays, moves or changes of tempo that are not in the order of `at`, in the
  song, in a pattern or in a track: put in that order, those of one call staying in the
  file's.
- A `loop` that is not a call of the song: the song is played once, and it is reported.
- `models` that does not name `6581` or `8580` for every chip: ignored, and reported.
- `mix` that is not a place for every chip: ignored, and reported.
- A `beat` that is not 1 to 65535, or a `title`, `author`, `released`, `tool` or
  `notice` that is not a string: ignored, and reported.
- A byte order mark ahead of the document: a reader may pass over it (the player on
  this project's site does). A writer writes none.
- `tempo` that is not a list: ignored, and reported. A change of it with a member
  missing, of the wrong type or out of its range: left out, and reported.
- A key this page does not name: ignored. A top-level key that is the name of an
  instrument is that instrument's ("Tracks"): ignored likewise, and not written back.
- A reader may stop listing what it reports after many remarks (this one after 1000)
  and say how many more there were. What it leaves out is left out all the same.

A writer writes none of what a reader would leave out or reorder.

## Playing a song

This part is normative. The reference player is `SongPlayer` in
`crates/sid-player/src/songplay.rs`; what a patch does in a call is "Playing a patch" in
[sidpatch.md](sidpatch.md), and its reference `Player` in `src/play.rs`.

The notes are the song's `notes` and what its plays write out, in the order "Patterns"
gives; a player needs to know nothing else of a pattern. "The order of the file" below is
that order.

This part is about the chips. A track is not played by it and changes nothing in it:
the registers of a song are those of the same song without its tracks.

Each chip is played on its own. In call N, for one chip, in this order:

1. **Note-offs.** A note with `at` + `length` = N gets its note-off ("After the note-off"
   in [sidpatch.md](sidpatch.md)) if its voice still holds it, unless the next note of
   its voice has a `tie`: a note that is tied on from has no end of its own. The voice
   takes its later call of this call (step 5) before the note-off, unless a note starts
   on it in this call; the calls after the note-off are counted from call N + 1.
2. **The volume.** The low four bits of $D418 are the volume of the last move so far,
   or 15.
3. **Notes.** Each note with `at` = N, in the order of the file, by its `tie`:
   - none: call 0 of its patch ("Call 0, the note-on"), at 100 × `note` + `cents` cents
     above MIDI note 0, with its `chord`.
   - `pitch`: the note the voice holds moves to this note's pitch. Every program of the
     held note runs on, its pitch program included, now from this pitch. A slide that the
     held note's pitch table had ended in stops, and what it had added is dropped.
   - `program`: as `pitch`, and the pitch program is this note's patch's, with this
     note's `chord`; this call is its call 0. Envelope, waveform, pulse width and filter
     run on as the held note's patch has them.
   - `strike`: call 0 of its patch, as for a note without a tie. The voice holds a note,
     so there was no note-off: the gate stays up and the chip's envelope runs on.

   A note with a `pitch` or `program` tie may have a `slide` of L calls: its pitch
   gets there in a line. With P the held note's own pitch as it stands in this call
   (100 × its `note` + its `cents`, or where a slide of its own has brought it; what its
   pitch program adds is not counted) and Q this note's, the note's own pitch in call
   `at` + k is P + (Q - P) × k / L cents, rounded to the nearest cent and a half upward,
   for k from 0 to L, and Q from then on. The pitch program, the held one or this
   note's, is played as if that were the note's pitch. A slide goes on after the
   note-off, and a note tied on during it sets out from where it stands. On a note
   with another tie or none, `slide` means nothing.

   A `pitch` or `program` tie on a voice that holds no note (none started, or the last
   one has had its note-off) is played as a note without a tie, and without its slide.
   The note is from now the one its voice holds, until `at` + `length`.
4. **The song's filter**, if the filter is the song's (below): the cutoff, the resonance
   and the mode bits are those of the last filter move so far, the cutoff where the
   move's line stands in this call if it has one. The routing bits of $D417
   are the notes'.
5. **Later calls.** Every voice that has had neither call 0 of a note nor its later call
   in this call takes one later call of its patch ("Later calls, while the note is
   held", "After the note-off"). A tied note's new pitch is written here.

The next note of a voice is the next in the file that is played; in a song that goes
round, after the last it is the first of the round.

### The gate

A note-off and a note-on of one voice in one call, a note that ends where the next
starts, are two writes of its control register: the gate cleared, then set. The chip's
envelope starts again. This is the one place where the order of two writes within a call
is part of the format, and it is what the registers after the call do not show.

A note started on a voice that still holds one, because the earlier note ends later or
is tied on from, gets no note-off first. Its control register is written once, the gate
stays up, and the envelope runs on, as with `strike`. A writer that wants the envelope
to start again ends the earlier note in the call the next starts in, or sooner.

A released note's programs run on until the next note of its voice, as
[sidpatch.md](sidpatch.md) has it, however long that is.

### Agreement

Two players agree if the 25 registers $D400 to $D418 of every chip are the same after
every call, and the gate is written as "The gate" says. Any other order of writes within
a call is the player's.

### A song that goes round

With `loop` = L, the call after the last is not the end. The calls L to `calls` - 1 are a
round of `calls` - L calls, and the song goes on as if the file held that round again and
again: every note and every move with `at` of L or more is there once more in each later
round, that many calls on, in the file's order. A note that a play writes out is such a
note: of a play that straddles L, the notes from L on are in every round.

Nothing is put back at the seam. A note held over it is held until its own note-off, so
many calls after its start, or until a note of the next round takes its voice or ties on
to it; the filter stays whose it was, and the volume what it was, until something in the
round changes them. A filter move's line and a note's slide that are under way go on
over the seam. The second round can therefore differ from the first where the first
began from what came before L. A writer that wants every round the same starts the round
with a note on every voice it uses and a move of everything it moves.

A song that goes round has no end. `calls` is then where the round ends, and how long to
play is the player's choice.

### Whose the filter is

A chip's filter is the song's or the notes'. At the start it is the notes'. A note that
starts in a call (one without a tie, or with `strike`) decides it for its chip, the last
such note of the call counting:

- a patch whose filter is of kind `routed`: the song's, from this call on;
- a patch with a filter of another kind: the notes', as [sidpatch.md](sidpatch.md) has it;
- a patch without a filter: as it was.

While the filter is the song's, no note's filter program writes the cutoff.

## Test vectors

In `crates/sid-player/tests/sidsong/`, with a README that gives their form. Every song in
them is written by hand for the purpose; songs extracted from tunes are never used.

Each is a song, a count of calls, and what the reference player leaves: the 25 registers
of every chip after each call, and the voices whose gate was cleared and set in it. Each
names the rule of this page it checks. Three go round, two are for two chips, one is an
NTSC song called twice a frame, four are for patterns, one has a track beside its
voices.

No vector holds a player to how a track sounds. The one with a track holds a reader to
finding it and its notes, and a player to leaving the chips' registers as they are
without it.

## A song as a `.sid` file

`sid_player::songsid::write` makes a PSID file of a song, with a player of its own in
it; the `song_sid` example is the tool. The file is not part of this format, and what it
holds is the writer's choice. What it has to do is this page's: after every call the
registers of every chip are those the song has there, and a gate that the song clears
and sets in a call is written twice. The writer plays every file it makes and gives
none out that differs.

- A song that goes round is a file that goes round. It holds the song up to the first
  round that begins as an earlier one did, and goes back to that one; a song whose
  rounds never come to repeat is refused, and so is one whose rounds hold more notes
  than the writer will go through to find out (`NOTES_MOST` in `songsid.rs`).
- A song that ends is a file that, after its last call, clears every waveform and gate
  and sets the volume to 0. The song says nothing about what follows its last call.
- A song with a track that has a note is refused: a file holds what chips play, and
  nothing of a song is left out of a file without a word. A caller may ask for the
  chips' part alone (`SidSong::without_tracks`, `song_sid --chips-only`) and then says
  which tracks are not in it.
- The chips' `mix` is not in a file, which has no place for it.
- A song is refused, with the reason, if it does not fit in the memory a file has, is
  called more often than the file's player can keep up with, or is longer than the
  writer will play to make a file (`CALLS_MOST` in `songsid.rs`, far past what fits).

The player on this project's site takes a song the same way: a `.sidsong` file dropped
on it is written as a `.sid` file in the browser and that file is played. A song that
is refused is not played, and the page says why. Of a song with tracks it plays the
chips' part and says how many tracks it did not play, naming the first.

## Open

- **`sid_player::recon::replay`** still plays an extracted song its own way, on video
  frames and with a released voice stopped after 150 frames. On songs called once a
  frame the two leave the same registers but for that.
- **A slide by a step.** `slide` is a length, and its line is in cents. Tunes glide
  another way: the frequency register moves by a fixed amount each call until it is
  there, so a wide interval takes longer. A song made from a tune keeps such a glide
  in its patches' pitch programs, as before. Whether a note should be able to say it
  (`slide` as a step and not a length) is not decided.
- **Patterns of a song made from a tune.** A writer that makes a song from a tune
  writes every note into `notes` and no pattern. Tunes repeat (of 57 tunes measured on
  2026-12-29, 120 s each, 84 % of the notes lie in runs of four or more that come at
  least twice), but which runs are the composer's patterns is not in the registers, and
  no finder is built.
- **Moves in a pattern.** A pattern has no filter or volume moves. A sweep that comes
  with every repeat of a phrase is written once for each repeat.
- **A chip has no name.** A song that called its chips something comes back with them
  numbered.
- **A track's note is a start, a length and a pitch.** How hard a key is struck, a bend
  and anything that moves a track's sound while the song plays have no place yet.
- **A sound used by several tracks** is written in each.
- **The bit that silences voice 3 and the external input** have no place here.
- **A song for more than three chips**, and several songs in one file.
- **The extension and the name.**
