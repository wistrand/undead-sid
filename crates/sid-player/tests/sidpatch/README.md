# Test vectors of .sidpatch version 1

For [docs/sidpatch.md](../../../../docs/sidpatch.md). Every patch here is written by hand
for the purpose. Never add one taken from a tune.

Run by `tests/sidpatch_vectors.rs`. With `SIDPATCH_WRITE_VECTORS=1` that test writes
the expected results again from the reference player (`sid_player::play::Player`) and
the reader (`sid_player::bank::Bank`); read the difference before keeping it.

## `vectors/`

`NAME.json` is a vector, `NAME.registers` what a player must leave.

| Key      | Meaning                                                                    |
|----------|----------------------------------------------------------------------------|
| `rule`   | the rule of the spec the vector checks                                     |
| `chip`   | the clock of the chip played on, `pal` or `ntsc`                           |
| `calls`  | how many calls are played, numbered from 0                                 |
| `bank`   | a version 1 bank                                                           |
| `events` | what happens, each with the `call` it happens in                           |

An event is one of:

- `{"call": C, "voice": V, "on": ID, "note": N}`: voice V (0 to 2) starts MIDI note N
  with the patch of that id. This is call 0 of that note. With `"chord": K` the note
  plays chord K of a patch whose pitch is of kind `chords`.
- `{"call": C, "voice": V, "off": true}`: the note-off of the voice's note.
- `{"call": C, "poke": [R, VALUE]}`: register R (0 to 24) is written as the song would.

Every patch of a vector steps at the same rate, so one count of calls serves all three
voices. In each call, in this order:

1. Every voice that has no `on` event in this call takes one later call of its note,
   voice 0 first. A voice that has had no note does nothing.
2. The events of this call happen, in the order of the file.
3. The registers are read.

`NAME.registers` has one line for each call: the 25 registers $D400 to $D418 after it,
two hex digits each. All registers start at 0.

## `invalid/`

`NAME.json` is a file that is wrong in one way, `NAME.expect` what a reader makes of it:
the rule on the first line, then either `error` (the file is no bank) or one line for
each patch: its id (`-` for a patch no song can name), `ok` or `placeholder`, and the
name the reader gives it.
