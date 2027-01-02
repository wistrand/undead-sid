# The `.sidpatch` format, version 1

Status: DRAFT. The shape below is decided. A reader, a writer, a reference player and
the test vectors exist in `crates/sid-player`; it stays a draft until a second reader is
held to the vectors. Readers go on reading version 0, the one-line text form described in
`crates/sid-player/src/patch.rs`. The
plan for the change, with every decision and its reason, is in
[agent_docs/plan-sidpatch-v1.md](../agent_docs/plan-sidpatch-v1.md).

A `.sidpatch` file is a bank of instruments for the MOS 6581/8580 SID chip. Each
instrument is the register program that a C64 music player writes for a note:
an envelope, a waveform program, a pulse-width program, a pitch program, and optional
filter settings, stepped once per call of the player. Most instruments in the classic
repertoire are this shape; the measurements behind that claim are in
[agent_docs/research-sid-instruments.md](../agent_docs/research-sid-instruments.md).

The schema is [sidpatch-1.schema.json](sidpatch-1.schema.json) (JSON Schema draft
2020-12). It describes a valid file. The numbers that make pitch exact are in
[sidpatch-1.tables.json](sidpatch-1.tables.json). This page is the authority where they
differ, and for everything a schema cannot say: rules that compare one field with
another, what a reader does with a file that is not valid, and what an instrument plays.

The format may be implemented by anyone, in any program, under any license.

## The file

One JSON document (RFC 8259), UTF-8, no byte order mark. The extension stays `.sidpatch`.
A reader tells version 1 from version 0 by the first character that is not whitespace:
`{` is version 1, anything else is version 0.

```json
{
  "sidpatch": 1,
  "model": "6581",
  "notice": "Derived from the tune Example by Someone (1987). The rights to the tune stay with its original rights holders.",
  "patches": [
    {"id": "1", "name": "drum", "envelope": {"kind": "table", "attack": 0, "decay": 8, "sustain": 15, "release": 5, "steps": [{"at": 4, "attack": 0, "decay": 8, "sustain": 9, "release": 6}]}, "wave": [{"control": ["gate", "pulse"]}, {"control": ["gate", "noise"]}, {"control": ["gate", "pulse"], "frames": 5}], "wave_loop": 1, "pulse": {"kind": "sweep", "start": 2048, "step": 10}, "pitch": {"kind": "table", "steps": [2400, 1200, 0], "end": {"kind": "hold"}}, "filter": {"kind": "table", "modes": ["low"], "resonance": 8, "steps": [1216, 1152, 1088, 1024, 960, 896, 832, 768], "end": {"kind": "hold"}}, "cut": {"kind": "envelope", "after": 2, "attack": 0, "decay": 0, "sustain": 0, "release": 0}},
    {"id": "2", "name": "bass", "envelope": {"kind": "fixed", "attack": 0, "decay": 9, "sustain": 0, "release": 9}, "wave": [{"control": ["gate", "pulse"]}], "pulse": {"kind": "swing", "low": 256, "high": 504, "step": 8, "start": 380}, "pitch": {"kind": "table", "steps": [{"offset": 0}, {"offset": 12}, {"offset": 0}, {"offset": -12}], "end": {"kind": "loop"}}}
  ]
}
```

### Top level

| Key        | Type             | Required | Meaning                                                                                          |
|------------|------------------|----------|--------------------------------------------------------------------------------------------------|
| `sidpatch` | integer, 1       | yes      | the format version                                                                               |
| `patches`  | array of patches | yes      | the instruments; at least one                                                                    |
| `clock`    | string           | no       | `pal` or `ntsc`: the clock every patch is for unless it names its own; default `pal`             |
| `rate`     | integer          | no       | cycles of the clock between two calls of the player, 1000 to 100000; default one video frame     |
| `model`    | string           | no       | `6581` or `8580`: the chip the instruments were made on; a hint                                  |
| `notice`   | string           | no       | who holds the rights to what the bank was made from; writers of tune-derived banks always write it |
| `title`    | string           | no       | of the tune the bank was made from, as its file names it                                         |
| `author`   | string           | no       | likewise                                                                                         |
| `released` | string           | no       | likewise                                                                                         |
| `subsong`  | integer          | no       | which song of the tune was read, 1 to 256, the first being 1                                     |
| `seconds`  | integer          | no       | how much of it was read, 0 to 86400                                                              |
| `tool`     | string           | no       | the program that wrote the file, and its version                                                 |
| `$schema`  | string           | no       | for editors; readers ignore it                                                                   |

A patch is known by its `id`. A song that uses a bank names the id of the patch each of
its parts plays; how it does so is the song format's business, not this one's. The order
of `patches` is the order to show them in and nothing else. Readers read at least the
first 256 patches and may ignore the rest.

The clocks are `pal`, 985248 Hz with a video frame of 19656 cycles, and `ntsc`, 1022727 Hz
with a video frame of 17095 cycles. A writer writes the values the instruments were made
with and names their clock. It never converts them: a reader whose chip runs on the other
clock converts as "Another clock" says, and every reader that does so gets the same
values.

`model` changes nothing a patch plays. A cutoff value is another frequency on a 6581 than
on an 8580, so a reader may use it to pick the chip or to warn. Absent means not known.

`title`, `author`, `released`, `subsong`, `seconds` and `tool` are informational metadata.
Readers may display them and must not change playback based on them.

A bank holds instruments and nothing of the chip's own settings: the master volume, the
bit that silences voice 3, and the external input through the filter belong to whatever
plays the song. A patch never writes them ("Call 0").

### A patch

| Key         | Type                | Required | Meaning                                                                     |
|-------------|---------------------|----------|-----------------------------------------------------------------------------|
| `id`        | string              | yes      | what a song calls the patch; unique in the file                              |
| `name`      | string              | yes      | 1 to 64 characters; readers may shorten it for display                       |
| `envelope`  | envelope            | yes      | written at the note-on, and later if it is a table                           |
| `wave`      | array of wave steps | yes      | the waveform program; 1 to 255 steps                                         |
| `wave_loop` | integer             | no       | the step the program goes back to after the last; below the number of steps  |
| `pulse`     | pulse program       | no       | absent: width 2048, never changed                                            |
| `pitch`     | pitch program       | no       | absent: the note's own pitch                                                 |
| `filter`    | filter              | no       | absent: the voice is not routed through the filter                           |
| `cut`       | cut                 | no       | absent: the release runs its course                                          |
| `modulator` | modulator           | no       | absent: the voice before this one is left as it is                           |
| `clock`     | string              | no       | the clock this patch is for; default the file's                              |
| `rate`      | integer             | no       | the call rate of this patch; default the file's                              |

An `id` is 1 to 64 characters, compared exactly, character by character, with
no folding of case and no normalization. If two patches share an id, the first keeps it
and the later one cannot be referenced by a song; the reader reports the duplicate. Names
need not be unique. A character is a Unicode code point.

`clock` and `rate` on a patch let one bank hold instruments from tunes that differ in
them. A `rate` is always in cycles of the clock of the patch it applies to. The file's `rate` applies to the patches on the file's clock. A patch that
names another clock and no `rate` of its own steps once a video frame of its clock: a
number of cycles counted on one clock is another length of time on the other. Without a
`rate` on the file, every patch without its own steps once a video frame of its clock.

### Envelope

Four values, each an integer 0 to 15, are the nibbles of the voice's envelope registers:
`attack` and `decay` in $D405, `sustain` and `release` in $D406. By `kind`:

- `{"kind": "fixed", "attack": A, "decay": D, "sustain": S, "release": R}`: written at
  the note-on.
- `{"kind": "table", "attack": A, "decay": D, "sustain": S, "release": R, "steps": [...]}`:
  the same at the note-on, and then each step
  `{"at": N, "attack": A, "decay": D, "sustain": S, "release": R}` at call N, if the note
  is still held then. 1 to 16 steps; `at` is 1 to 65535 and rises from step to step.

### Wave step

`{"control": [bits], "frames": N}`. `control` names the bits of the voice's control
register ($D404) that are set, each at most once, in any order:

| Name       | Bit  |
|------------|------|
| `gate`     | $01  |
| `sync`     | $02  |
| `ring`     | $04  |
| `test`     | $08  |
| `triangle` | $10  |
| `saw`      | $20  |
| `pulse`    | $40  |
| `noise`    | $80  |

An empty list is allowed: a step with no waveform and no gate. `frames` is 1 to 255,
default 1: how many calls the step lasts. The last step is held unless `wave_loop` is
given.

The gate is what the steps say and nothing else. A step without `gate` clears the gate
while the note is held: a drum gated for one call. A program with `gate` in no step never
sets it.

### Pulse program

One of, by `kind`; every width is 0 to 4095 (the 12-bit register), every `step` -32768
to 32767 per call:

| `kind`  | Keys                             | What the width does                                                       |
|---------|----------------------------------|---------------------------------------------------------------------------|
| `fixed` | `width`                          | stays at `width`                                                           |
| `sweep` | `start`, `step`                  | starts at `start`, adds `step` each call, stops at 0 or 4095               |
| `wrap`  | `start`, `step`                  | as `sweep`, but past either end it goes on from the other (modulo 4096)    |
| `swing` | `low`, `high`, `step`, `start`   | starts at `start`, moves by `step` towards `high`, turns at each end       |

A swing that would pass an end stops on it for that call and moves the other way from
the next: from 500 by 8 towards a `high` of 504 it is 504, then 496.
For `swing`, `low` is below `high`, `step` is above 0, and `start` is optional, from `low`
to `high`, and `low` when absent. The width is written whatever the waveform; it is heard
only while the `pulse` bit is set.

### Pitch program

One of, by `kind`:

- `{"kind": "steady"}`: the note's own pitch, the same as leaving `pitch` out.
- `{"kind": "table", "steps": [...], "end": {...}}`: one step per call from the note-on,
  1 to 1024 steps. A step is an integer or an object with exactly one of the two keys:

  | Step               | Range            | The frequency register                                                    |
  |--------------------|------------------|---------------------------------------------------------------------------|
  | an integer         | -32000 to 32000  | the note moved by that many cents                                          |
  | `{"offset": N}`    | -65535 to 65535  | the note's own register value plus N, held between 0 and 65535             |
  | `{"register": V}`  | 0 to 65535       | V, whatever the note                                                       |

  Cents keep an interval at every pitch: a chord, an octave jump. An offset keeps a
  movement in the chip's own units, as most players compute a vibrato: the same patch
  then holds it at every pitch, and it is a smaller interval the higher the note. A
  register value is a fixed pitch: the noise frame of a drum, the click at the start of
  a bass.

  `end` says what happens after the last step:

  | `end.kind` | Keys               | After the last step                                                                                         |
  |------------|--------------------|-------------------------------------------------------------------------------------------------------------|
  | `hold`     |                    | stays on the last step                                                                                      |
  | `loop`     | `from` (default 0) | goes back to step `from`, which is below the number of steps                                               |
  | `slide`    | `step`, `frames`   | adds `step` (-32768 to 32767) to the frequency register each call, from the last step's value, wrapping at either end, for `frames` calls (0 to 65535; 0 for no limit), then stays |

- `{"kind": "chords", "chords": [{"steps": [...], "end": {...}}, ...]}`: 1 to 64 tables,
  each with the `steps` and `end` of kind `table`. An instrument that steps through a
  chord (an arpeggio) holds every chord it plays, and a note plays one of them: the song
  says which, counted from 0, and a note that specifies none, or names an index the patch
  does not have, plays the first. Writers put the most used first. How a song says it is the
  song's format, and this one names none: the MIDI files written by this project do
  not say it, and their banks have no patch of this kind.
- `{"kind": "swell", ...}`: a vibrato that grows, which no table can hold. Keys, all
  integers and all required: `delay` (0 to 255), `low` and `high` (-128 to 127, `low`
  below `high`), `start` (0 to 255), `depth` (cents, -32768 to 32767), `growth`
  (sixteenths of a frequency register step per call, -32752 to 32752), `frames` (0 to
  255). What they do is under "Playing a patch".

### Filter

The chip has one filter for its three voices. A patch with a `filter` routes its voice
through it and, by `kind`, says what it does to the filter's settings. `modes` is any of
`low`, `band`, `high`, each at most once (the mode bits $10, $20, $40 of $D418); a cutoff
is the 11-bit value, 0 to 2047; `resonance` is 0 to 15; a `step` is -32768 to 32767 per
call.

| `kind`   | Keys                                      | What the cutoff does                                                        |
|----------|-------------------------------------------|-----------------------------------------------------------------------------|
| `fixed`  | `modes`, `resonance`, `cutoff`            | stays at `cutoff`                                                            |
| `table`  | `modes`, `resonance`, `steps`, `end`      | one value per call from the note-on, 1 to 1024 steps; `end` is `hold` or `loop` as for a pitch table |
| `sweep`  | `modes`, `resonance`, `start`, `step`     | starts at `start`, adds `step` each call, stops at 0 or 2047                 |
| `wrap`   | `modes`, `resonance`, `start`, `step`     | as `sweep`, but past either end it goes on from the other (modulo 2048)      |
| `routed` |                                           | the patch routes its voice and writes nothing else: something else moves the filter |

`modes` may be empty. A voice routed through a filter with no mode is silent on
the chip, which tunes use to silence a voice.

A cutoff that moves with the song rather than with individual notes does not belong to any
patch. A patch of a voice that only passes through such a filter is `routed`. What the modes, the resonance and the
cutoff are before any patch has written them is the player's business, as the volume is:
a bank whose filters are all `routed` needs a song that sets them, and a voice routed
through a filter with no mode set is silent.

### Cut

`{"kind": "envelope", "after": F, "attack": A, "decay": D, "sustain": S, "release": R}`:
F calls after the note-off (0 to 255), the voice's envelope registers are written with
the four values. Players that end a note by writing a zero envelope (`after` 0, all four
zero) stop a release that would ring for seconds.

### Modulator

The `ring` and `sync` bits of a voice take the oscillator of the voice before it: voice 3
for voice 1, voice 1 for voice 2, voice 2 for voice 3. What they sound like depends on
that oscillator's frequency. A patch may say what it is to be:

`{"pitch": {...}}`, where `pitch` is one of

- `{"kind": "interval", "cents": C}`: the note moved by C cents (-32000 to 32000), so
  that the sound keeps its character at every pitch;
- `{"kind": "register", "value": V}`: the frequency register value V, 0 to 65535,
  whatever the note.

The modulator is set only when the voice before this one holds no note: none was
started there, or its last one has had its note-off. That voice then makes no sound of
its own; what was left of its last note's release is cut. A song that plays the two
voices together, as the tune it was taken from did, already has its modulation in its
notes, and the patch leaves the voice alone.

## Numbers

Every number in a version 1 file is an integer.

- Writers always write plain integers: `2`, never `2.0`, `2e0` or `-0`.
- Readers accept any JSON spelling of an integer: `2`, `2.0`, `2e0` and `20e-1` are all
  2, and `-0` is 0. A reader decides this exactly, from the digits and the exponent,
  never through a floating-point value.
- A number with a fractional part (`2.5`, `1e-3`, `2.0000000000000001`) is an error in an
  integer field, and so is a value outside the field's range. A writer that computes in
  floating point rounds before it writes.

JSON Schema's `"type": "integer"` follows the same rule, so the schema and this page
agree.

## What a reader does

| What is wrong                                                   | What the reader does                                                                                          |
|-----------------------------------------------------------------|---------------------------------------------------------------------------------------------------------------|
| not JSON                                                        | the file cannot be read                                                                                        |
| no `sidpatch`, or a version the reader does not know            | the file cannot be read                                                                                        |
| no `patches`, or not one patch that can be read                 | the file cannot be read                                                                                        |
| a key the reader does not know, anywhere                        | ignored                                                                                                        |
| a patch with a missing, wrong or out-of-range value, a `kind` or a clock the reader does not know, or a broken cross-field rule | that patch becomes a placeholder; the reader reports which patch and which key |
| a patch larger than the reader can hold (a table longer than its room, say) | that patch becomes a placeholder, and the reader says that this is why; never the patch cut short |
| a `clock` on the file that the reader does not know             | every patch without a clock of its own becomes a placeholder                                                   |
| a `rate` on the file that is wrong or out of range              | every patch that would take its rate from the file becomes a placeholder                                       |
| any other key of the top level with a wrong value (`model`, `notice`, `title` and the rest) | that key is ignored, as if absent                                                  |

A placeholder keeps the patch's `id`, so that a song still finds something to play, is
named after the patch with `?` appended (`unreadable?` if the name itself cannot be read),
and plays as `{"envelope": {"kind": "fixed", "attack": 0, "decay": 0, "sustain": 0,
"release": 0}, "wave": [{"control": ["gate", "pulse"]}]}`. A patch whose `id` cannot be
read cannot be referenced by a song.

Writers never rely on a reader ignoring a key to change what a patch plays: a new key
that changes the sound of a patch a reader already accepts needs a new value of
`sidpatch`. A new `kind` is allowed without one, because a reader that does not know it
plays a placeholder rather than the wrong sound. So is a new form of pitch step.
`envelope`, `pulse`, `pitch`, `filter`, `cut` and the modulator's `pitch` each have a
`kind` for that reason.

Where JSON itself leaves a reader free: if a key appears twice in one object, the
last occurrence wins; a reader accepts values nested at least 16 deep and files of at least 4 MiB.
Writers never write a key twice.

## Playing a patch

This part is normative: two players given the same patch and the same notes write the
same register values at the same calls. The reference player is `Player` in
`crates/sid-player/src/play.rs`. Voice allocation, velocity, bend and pressure are the
player's own business and not part of the format.

A call is one step of the programs: the patch's `rate` in cycles of its clock. Calls are
counted for each note from its own note-on, which is call 0. "Age" is the number of calls
since the note-on. Whether a player moves note-ons onto a grid of its own is its
business.

A note lasts until the next note-on on its voice. That note-on ends everything the note
before it had running or waiting there: its programs, the steps of its envelope table,
its cut.

What two players must agree on is the content of every register after each
call, and the order of writes where this page gives one. Whether a player writes a
register again with the value it already holds is its own business; the test vectors
compare contents.

### Pitch, exactly

Every pitch is computed in integers from the numbers in
[sidpatch-1.tables.json](sidpatch-1.tables.json). No part of it goes through floating
point, and two players never differ.

A pitch is a number of cents above MIDI note 0: MIDI note n is 100 times n, and the note
moved by c cents is 100 times n plus c. For a pitch of t cents on a clock:

1. Write t as 1200 times o plus r, with r from 0 to 1199. o is negative for a negative
   t: -1 and 1100 for -100.
2. Multiply `base[clock]` by `cents[r]`. The product needs 49 bits.
3. Divide by 2^(40 - o), rounding to the nearest integer (half up): add 2^(39 - o),
   then shift right by 40 - o.
4. The register is that, at most 65535. For o below -10 it is 0.

`cents[r]` is 2 to the r/1200 times 2^24, to the nearest integer. `base[clock]` is the
frequency register value of MIDI note 0 (440 Hz times 2 to the -69/12, times 2^24,
divided by the clock in Hz) times 2^16, to the nearest integer. Checks, on `pal`: note
60 is 4455, note 69 is 7493, note 0 is 139; on `ntsc` note 69 is 7218.

- The note's register is the register of 100 times n cents.
- The note moved by c cents is the register of 100 times n plus c cents. It is computed
  from the sum, never from the note's register: a step far from its note is then as
  exact as the note itself.
- The note with an offset of N is the note's register plus N, held between 0 and 65535.

### Call 0, the note-on

In this order:

1. The envelope registers get the envelope's four values.
2. The pulse width registers get the starting width: `width`, `start`, or `low` for a
   swing without a `start`, or 2048 without a pulse program.
3. The frequency registers get the pitch at age 0.
4. The filter. Of the registers the three voices share, a patch writes its own part and
   leaves every other bit as it found it:
   - with a filter of any kind, the voice's routing bit in $D417 is set; without one it
     is cleared;
   - with a kind other than `routed`: the resonance in $D417's high nibble, the mode
     bits $10, $20 and $40 of $D418 (set or cleared as `modes` says), and the cutoff
     registers with the cutoff at age 0;
   - never the other voices' routing bits, the external-input bit of $D417, the volume
     in $D418's low nibble, or its bit $80, which silences voice 3.
5. The modulator, if the patch has one and the voice before this one holds no note:
   that voice's control register gets 0 and its frequency registers get the modulator's
   pitch.
6. The control register gets step 0's bits, as they are written.

The envelope is always written before the control register.

### Later calls, while the note is held

What a call writes, it writes in this order: the envelope, the frequency, the pulse
width, the filter, the control register.

- Envelope: a table's step is written at the call its `at` names.
- Waveform: step 0 lasts its `frames` counted from call 0. When a step's frames are
  used up the next step starts, or step `wave_loop` after the last; without `wave_loop`
  the last step is held. The control register is written when a step starts, with the
  bits the step has.
- Pulse: from call 1 the width moves as its program says, once per call.
- Pitch: the frequency register is the pitch program's value at the note's age. For a
  table, step `age` while `age` is below the number of steps, then as `end` says. For a
  slide, the register is the last step's value plus `step` times `(age + 1 - steps)`,
  counted up to `frames` calls, wrapping at 0 and 65535. For a swell, see below.
- Filter: from call 1 the cutoff moves as its program says, once per call: a table's
  step `age`, then as its `end` says; a sweep or a wrap by its `step`. A patch moves
  the cutoff only while its note is the last one started on the chip with a filter kind
  other than `routed`: the filter is one, and the latest note has it.

### The swell

A count goes from `low` up to `high` and back down by one per call; a round takes
`2 * (high - low)` calls and starts at `low`. At the note-on the count is `start` calls
into its round; a `start` longer than a round is taken modulo the round. For the first `delay` calls the count is taken as 0; the count still runs
meanwhile. The size is the register of the note moved by `depth` cents, minus the
note's register, plus `growth * min(age, frames) / 16` (integer division towards zero;
with `frames` 0, no limit). The frequency register is the note's register plus count
times size, held between 0 and 65535.

### After the note-off

- With a cut of `after` 0, the envelope registers get the cut's four values at once,
  before the control register is written. With `after` F above 0, they get them F calls
  after the note-off.
- The control register gets the current step's bits with `gate` cleared.
- An envelope table writes no more steps.
- The waveform, pulse, pitch and filter programs run on, as a tune's player runs them: a
  drum gated for one call moves its pitch in its release. A step that starts after the
  note-off is written with `gate` cleared.

### Another clock

A patch is played in its own clock's terms: its note registers from `base` and `cents` for its
clock, its offsets, slides and swell as written. A reader whose chip runs on another
clock changes two things and nothing else:

- every frequency register value, at the moment it is written: the value v becomes v
  times the patch's clock in Hz, divided by the chip's clock in Hz, to the nearest
  integer (a half goes up), at most 65535;
- the length of a call: `rate` times the chip's clock, divided by the patch's clock, to
  the nearest integer (a half goes up), in cycles of the chip's clock.

The value is converted once, after everything else, so that a slide or a wrap behaves as
it did on the clock it was written for and no rounding adds up. Pulse widths, cutoffs
and envelopes do not depend on the clock.

## Test vectors

In `crates/sid-player/tests/sidpatch/`, with a README that gives their form. Every patch
in them is written by hand for the purpose; banks extracted from tunes are never used.

- `vectors/`: a bank, note-ons, note-offs and register writes of the song at given
  calls, and the content of the 25 registers after each call as the reference player
  leaves it. Each names the rule of this page it checks. One plays an `ntsc` patch on a
  `pal` chip.
- `invalid/`: files that are wrong in one way each, and what a reader makes of them:
  no bank, or which patches are placeholders.

## From version 0

Version 0 is one line per patch:
`patch NAME ADSR WAVE PULSE PITCH [FILTER] [CUT]`, with `#` comments. A converter maps it
as follows.

| Version 0                         | Version 1                                                                       |
|-----------------------------------|---------------------------------------------------------------------------------|
| the place of a line among the patch lines | `id`: the place as a decimal number, the first being `1`                |
| `ADSR` (hex word)                 | `envelope` of kind `fixed`, the four nibbles from the high one: attack, decay, sustain, release |
| `41,81x2,40@1`                    | `wave` steps, `control` bits from each hex byte, `frames` from `xN`; `wave_loop` from `@K`; then the two gate rules below |
| `-`                               | `pulse` left out                                                                |
| `const:HHH`                       | `{"kind": "fixed", "width": ...}`                                                |
| `sweep:START:DELTA`               | `{"kind": "sweep", "start": ..., "step": DELTA}`                                 |
| `wrap:START:DELTA`                | `{"kind": "wrap", ...}`                                                         |
| `pwm:LO:HI:DELTA`                 | `{"kind": "swing", "low": ..., "high": ..., "step": DELTA}`, no `start`          |
| `steady`                          | `pitch` left out                                                                |
| `tab:MODE:S1,S2,..`               | `table`; semitones times 100 as cents and at most 4800, `=HHHH` as `{"register": ...}`; `hold`, `loop`, `loop@K`, `slide@D`, `slide@DxN` as `end` |
| `swell:D:LO:HI:ST:DEPTH:GROWTH:F` | `swell`, `growth` times 16                                                      |
| `arp:o1,o2,..@F`                  | `table`, each offset times 100 repeated F times, `end` `loop`                   |
| `drum:TOTAL:PER`                  | `table`, `max(TOTAL - PER * age, 0)` semitones per call as cents, rounded, until it reaches 0, `end` `hold` |
| `vib:DEPTH:PERIOD`                | `table` of one period, `DEPTH * sin(2 pi age / PERIOD)` semitones as cents, rounded, `end` `loop` |
| `MODE:FC:R` (`lp+bp`, hex)        | `filter` of kind `fixed`, `lp` `bp` `hp` as `low` `band` `high`                  |
| `cut@F:HHHH`                      | `cut` of kind `envelope`, `after` F, the four values from HHHH as for `ADSR`     |
| `# the tune's player is called every N cycles ...` | `rate` N                                                       |
| `# clock 1022727 Hz (NTSC) ...`   | `"clock": "ntsc"`; the values stay as they are                                  |

The two gate rules. Version 0 set the gate at call 0 whatever its first step said, and
held it for the whole note if no step had it. Version 1 plays what is written, so the
converter writes it: `gate` is added to step 0, and to every step of a program that has
no `gate` bit at all. One case needs a step more: a program that has `gate` in some step, not in
step 0, and loops back to step 0. Version 0 set the gate the first time only, so the
converter puts a copy of step 0 with `gate` before the program and adds 1 to `wave_loop`.
A version 0 file read by a version 1 reader plays as it always did.

Version 0 computed a moved pitch from the note's rounded register, through 32-bit
floating point, with the fraction dropped and never more than four octaves up. Version 1
computes it from the sum, to the nearest. The two differ by a register step in many
places, and by a few where a step is far above its note; version 1 is the nearer to the
pitch meant.

The `arp`, `drum` and `vib` forms have not been written since the extractor began writing
every pitch movement as a table; version 1 has no equivalent, and the conversion of
`drum` and `vib` rounds to whole cents.
