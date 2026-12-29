# Test vectors of .sidsong version 1

For [docs/sidsong.md](../../../../docs/sidsong.md). Every song here is written by hand
for the purpose. Never add one taken from a tune.

Run by `tests/sidsong_vectors.rs`. With `SIDSONG_WRITE_VECTORS=1` that test writes the
expected results again from the reference player (`sid_player::songplay::SongPlayer`);
read the difference before keeping it. The same test writes every vector as a `.sid`
file, which is held to the reference player where it is written
(`sid_player::songsid`).

## `vectors/`

`NAME.json` is a vector, `NAME.registers` what a player must leave.

| Key      | Meaning                                                                                                   |
|----------|-----------------------------------------------------------------------------------------------------------|
| `rule`   | the rule of the spec the vector checks                                                                    |
| `calls`  | how many calls are played, numbered from 0                                                                |
| `song`   | a version 1 song, as a `.sidsong` file holds it                                                           |
| `tracks` | in a vector whose song has tracks: for each by its `id`, its notes written out, each `[at, length, note]` |

`calls` is more than the song's own where the song goes round. A song that ends is
played to its end.

`NAME.registers` has one line for each call. On it, for each chip of the song in turn
and with a space between two chips, the 25 registers $D400 to $D418 after the call, two
hex digits each. All registers start at 0. Where a voice's gate was cleared and set in
the call ("The gate" in the spec), the line ends in ` gate` and ` C.V` for each such
voice, chip C and voice V from 0. That is the one thing a player is held to that the
registers after a call do not show.

A track ("Tracks" in the spec) is no chip's and is in no register. A vector with tracks
holds a reader to the notes it finds on each, listed under `tracks`, and a player to
the registers of the song without them. Nothing here holds a player to how a track
sounds.

| Vector             | What it holds                                                        |
|--------------------|----------------------------------------------------------------------|
| `tie-pitch`        | a held note moved; a slide stopped                                   |
| `tie-program`      | a pitch program of its own, from call 0, with its chord              |
| `tie-strike`       | call 0 of a patch over a held note, the gate left up                 |
| `tie-nothing-held` | a tie with nothing to tie to                                         |
| `slide`            | a tied note's pitch getting there in a line                          |
| `gate-struck`      | a note ending where the next starts: the gate cleared and set        |
| `note-over-held`   | a note started over a held one, and the earlier note's end           |
| `note-off-order`   | the later call before the note-off; when the cut comes               |
| `released-runs-on` | programs after the note-off, until the next note                     |
| `filter-song`      | the song's filter under routed notes                                 |
| `filter-notes`     | a patch's own filter, and the song's again                           |
| `filter-line`      | a move that goes to another cutoff in a line, and what ends it       |
| `volume`           | the volume moves and the mode bits beside them                       |
| `cents`            | a note's tuning                                                      |
| `loop`             | a song that goes round, and what the seam leaves                     |
| `loop-tie`         | a tie from the last note of a voice into the first of the round      |
| `two-chips`        | two chips, each with its notes, volume and filter                    |
| `not-played`       | notes without a pitch or a patch                                     |
| `chord`            | the chord a note names                                               |
| `clock-and-rate`   | an NTSC song called twice a frame                                    |
| `pattern`          | a pattern played on three voices of two chips, moved, cut by the end |
| `pattern-tie`      | a pattern's tied notes, joined to what the voice holds               |
| `pattern-order`    | the song's own notes and the plays' in one call                      |
| `pattern-loop`     | a play over the seam of a song that goes round                       |
| `track`            | tracks beside the voices: their notes, and the registers left alone  |
