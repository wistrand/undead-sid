# Plan: a song format, and a `.sid` file written from a song

A song as one file beside `.sidpatch`: its notes, its bank, and what is the song's own
(a filter that moves with the song, the volume), so that a tune extracted and a song
written by hand or by a program are one thing. Then a writer that makes a PSID file of
such a song, with a small 6502 player in it.

Status, 2026-12-29: all four steps built. The format is still a DRAFT.

Asked for by the plugin repository on 2026-12-28. It has a working spike that lets a
model write a song as JSON and saves it as a `.sid` file of replayed registers; its
format is its own (beats with fractions, no ties, no tuning, one call a frame, PAL only)
and replayed registers cost about 400 bytes a second.

## Where things are

| Part                         | Where                                         |
|------------------------------|-----------------------------------------------|
| the spec (draft)             | `docs/sidsong.md`, `docs/sidsong-1.schema.json` |
| model, reader, writer        | `crates/sid-player/src/sidsong.rs` (`SidSong`) |
| from and to a `Song`         | `SidSong::from_song`, `SidSong::to_song`      |
| patterns written out         | `SidSong::all_notes`, `SidSong::written_out`  |
| a tune written as a song     | `export_song --song` (`song.sidsong`)          |
| the reference player         | `crates/sid-player/src/songplay.rs` (`SongPlayer`, `registers`, `writes`) |
| what a patch does in a call  | `crates/sid-player/src/play.rs` (`Player`)    |
| test vectors                 | `crates/sid-player/tests/sidsong/` (README), run by `tests/sidsong_vectors.rs` |
| a song as a `.sid` file      | `crates/sid-player/src/songsid.rs` (`write`), the `song_sid` example |
| a song dropped on the site   | `song_file` in `crates/sid-web/src/lib.rs`: written as a `.sid` file in memory |

## Rules

- Always keep the spec's example readable by the reader: a test parses it off the page.
- Never write a tune-derived `.sidsong` into the repository. A writer of one writes
  `notice` on the song and on its bank.
- Never release the format piecemeal: the open points below are settled in one draft
  (the user's rule for format changes).
- Never write a `.sid` file that leaves something of the song out. A song that does not
  fit is refused with the reason in words.
- Always check a written `.sid` file by running it: the registers after every call must
  be the song's.
- Never give a pattern a rule of its own in a player. A play is its notes written out
  (`SidSong::all_notes`), and `SongPlayer`, the `.sid` writer and `to_song` take only
  those. Anything that reads `SidSong::notes` for the whole song is wrong for a song
  with plays.

## Decided in the draft

- Time is whole calls of the song's player. `clock` and `rate` say how long a call is,
  as in a bank. `beat` (calls a beat) is a label for people; tempo is not in the format.
- The bank is inside the song, a whole `.sidpatch` version 1 document. A note names a
  patch by its `id`. Every patch is stepped once a call of the song, whatever rate the
  bank names.
- One key, `tie`, in place of `SongNote`'s three flags, which nest: `pitch` is `tied`,
  `program` is `restarts`, `strike` is `restruck`.
- The gate. A note that ends in the call the next of its voice starts in gets its
  note-off and then the note-on: the control register is written twice, gate cleared and
  then set, and the envelope starts again. A note started over one still held gets no
  note-off and no edge. The first draft said a player never clears and sets a gate in one
  call; that was wrong, and `replay` has always written the two. Tunes do it all the
  time: it is how a note is struck again. It is the one thing the registers after a call
  do not show, so the format names the order of those two writes, and a written `.sid`
  file has to make them (step 3).
- Within a call: note-offs (the voice's own later call first), the volume, the notes in
  the file's order, the song's filter, then the later calls. This is the order of the
  bank's test vectors, where a voice takes its call before the events of the call, so a
  cut `after` F comes F calls after the note-off.
- The filter is the song's from a note whose patch only routes its voice, the notes'
  from one whose patch has a filter of its own. As `replay` has it since 2026-12-22.
- `volume` is new: `Song` has no place for it, so `to_song` leaves it out, as it does
  the labels.
- A track is a `label` on a note. Level and pan of a chip are a mixer's, not the song's.
- Two players agree when the 25 registers of every chip are equal after every call and
  the gate is written as above.
- `models`: what each chip is, a hint as the bank's `model` is; a song for two chips may
  want one of each. `loop`: the call the song goes on at after its last. Nothing is put
  back at the seam, so a round can differ from the first; the writer of the song makes
  them equal if it wants them equal. Both asked for by the plugin repository on
  2026-12-28, after its models' songs: a `.sid` file that ends in silence was the first
  thing missed. Neither has a place in a `Song`.

- A filter move may be a line (`to`, `over`) and a tied note may have a `slide`
  (2026-12-29, both asked for by the plugin repository after a song a model wrote: 2295
  of its filter moves were twelve points with lines between them, two thirds of the
  file, and ten of its eighteen patches were one sound's copies made to slide). Both
  are a line said by where it ends and how long it takes, counted in whole numbers with
  one rounding, so a slow line is exact: a step a call would need fractions. A line or
  a slide is at its start in the call it begins in and at its end so many calls later.
  The slide is in cents, from the held note's own pitch, with the pitch program on top:
  the patch stays the instrument. Neither has a place in a `Song`: `to_song` counts a
  line out and leaves a slide out.
- `from_song` writes a run of moves in successive calls with one step as a line
  (`lines` in `sidsong.rs`). Only what a tune's player does, an add each call, is
  found; a line that was rounded is not looked for.

- Patterns (2026-12-29, proposed by the plugin repository with a count: a song a model
  wrote, 924 notes in 192 bars of one voice each, had 44 different bars, and 25 if a
  bar may be played at another pitch; its own layer already let a model write patterns
  and threw them away before it made a song). `patterns` are runs of notes for one
  voice, `plays` put them into the song. Decided:
  - A play is a way of writing notes. The song's notes are its `notes` and then what
    each play writes out, in the order of `at`; nothing in "Playing a song" knows a
    pattern. So a song with plays and the song written out are one song, the 6502
    player needs nothing new, and ties over the border of a play need no rule.
  - The play says the voice, the chip, the transposition in semitones, and the patch
    and label of the notes that name none. So one phrase is a lead and its echo, and a
    drum pattern still names a patch for each note.
  - Times are calls, as everywhere else. Rows of so many calls would be a second unit
    for the one thing; `beat` stays a label.
  - No filter or volume moves in a pattern, and no pattern in a pattern: nobody has a
    case, and a filter line over many bars is one move already.
  - A note a play puts past the song's end is not in the song, without a report: a last
    repeat cut by the end is how one writes "until the end".
  - `PLAYED_MAX` bounds what the plays write out, so a small file cannot ask for
    memory without end (`times` times the notes of a pattern).
  - `from_song` writes no patterns. See "Open".
  - Found the same day, looking for bugs: the count against `PLAYED_MAX` was a `usize`
    product and wrapped in wasm32 (a pattern of 65538 notes played 65535 times counts
    as 65534), so the site's wasm trapped on such a file; and `SongPlayer::new` looked
    for the next note of a voice from every note, four minutes for a million notes
    that are not played. Both fixed and held by tests
    ([gotchas.md](gotchas.md)). The worst file the limit lets through, a million notes
    in 200000 calls, is now read and played or refused in about 1.3 s in the browser's
    wasm, with 80 to 100 MB of memory.

## Measured (2026-12-28)

- The three original tunes (30 s each) written as songs, read and played: the replay's
  writes are the same, write for write. A test holds it.
- 54 HVSC tunes, 60 s each, the same round trip: 50 replay the same. The four that do
  not are called by a timer whose period does not divide the video frame (16421, 18021
  and 17946 cycles). `replay` starts notes on video frames, a call's first cycle can lie
  in the frame before the note's own, and the gate's share of agreement with the tune
  falls by up to three points (Afterburner 0.9947 to 0.9659, 2400 AD 0.9959 to 0.9793,
  Battle of Britain 0.9989 to 0.9958). A player in calls would not have this (step 2).
- Size: Kite Circuit, 20 s, 670 notes: 62 kB of JSON.
- What step 3's blocks would cost, estimated from the replay's registers with no player
  written (a scratch tool, not kept). 120 s of each tune, one chip, one call a frame. A
  block is a voice's seven registers from one note's start to the next on that voice;
  equal blocks are kept once; a block is packed as a mask byte a call and the bytes that
  changed; a note in the song is two bytes and a block two bytes of table; the filter and
  the volume are a stream packed the same way. "Replayed" is a count a call and two
  bytes for each register that changed, the plugin spike's coding. Bytes:

  | Tune                 | Notes | Blocks | Distinct | Replayed | Blocks, packed | Pitch split off |
  |----------------------|-------|--------|----------|----------|----------------|-----------------|
  | clean_room           | 1743  | 1744   | 104      | 93209    | 19000          | 21980           |
  | kite_circuit         | 1309  | 1311   | 289      | 79129    | 26762          | 27394           |
  | neon_drift           | 1892  | 1893   | 176      | 91867    | 26356          | 28852           |
  | Commando             | 1427  | 1430   | 143      | 87253    | 21192          | 22272           |
  | Monty_on_the_Run     | 1987  | 1987   | 233      | 98897    | 34565          | 37560           |
  | Delta                | 1868  | 1871   | 97       | 90251    | 15242          | 17461           |
  | Thing_on_a_Spring    | 1790  | 1793   | 216      | 14825    | 14611          | 17272           |
  | Crazy_Comets         | 1506  | 1509   | 168      | 61953    | 20916          | 25042           |
  | Kentilla             | 628   | 631    | 195      | 57481    | 26908          | 28607           |
  | Hawkeye              | 2374  | 2373   | 314      | 74117    | 26149          | 27963           |
  | Cybernoid_II         | 1360  | 1360   | 111      | 103857   | 26664          | 28401           |
  | Wizball              | 760   | 763    | 101      | 62255    | 17194          | 19102           |
  | Parallax             | 688   | 690    | 53       | 61413    | 23506          | 32034           |
  | Zoids                | 1106  | 1109   | 120      | 60923    | 15661          | 16480           |
  | Sanxion              | 1745  | 1748   | 231      | 81863    | 32612          | 39626           |
  | International_Karate | 985   | 988    | 144      | 89193    | 25191          | 28456           |

  Blocks are 2.1 to 5.9 times smaller than replayed registers on fifteen of the sixteen
  (the middle about 3.5), 120 to 290 bytes a second, and no better on one
  (Thing_on_a_Spring, whose replay changes few registers). One block in six to seventeen
  is distinct. Splitting the pitch from the rest is larger on every tune: the second
  reference for each note costs more than it shares. About 45 kB are free below $D000,
  so two and a half to six minutes of such a tune fit. Not used: that a song repeats
  whole passages, which a list of note lists would share again. These are extracted
  tunes, whose pulse width runs on from note to note and makes blocks differ; a song
  written by hand is likely to share more (INFERRED, not measured).

- The player in calls against `recon::replay`, on songs called once a frame, 60 s each,
  the 25 registers after every call: the three original tunes the same in every call (a
  test holds them), 12 of 13 HVSC tunes picked by name, and 36 of a further 48 (the two
  sets may share a tune or two). The other thirteen differ in the
  frequency and pulse-width registers of voices long released and in nothing else:
  `replay` stops a released voice after 150 frames (`RELEASE_FRAMES` in `patch.rs`), and
  the spec lets its programs run on until the next note. Against the tune itself
  (`recon::compare`) the two score the same on the four of them looked at, to four
  places: it compares eight frames after a gate. Before the order within a call was
  put right the envelope registers differed too: a cut came a call early.

- The written files (2026-12-29). Every one is played on the PSID host by the writer
  and held to the reference player, so "written" below means "plays the song's
  registers and gates in every call". 60 s of each: the three original tunes, 54 HVSC
  tunes, and ten more for two chips (six) and three (four), among them an NTSC tune and
  tunes called two and four times a frame: all written. The same sixteen tunes as
  above, 120 s each, the whole file without its header, in bytes:

  | Tune                 | Blocks played | Distinct | Player | Lists | Blocks | File  |
  |----------------------|---------------|----------|--------|-------|--------|-------|
  | clean_room           | 1745          | 105      | 314    | 3522  | 13751  | 17587 |
  | kite_circuit         | 1312          | 290      | 314    | 2656  | 19554  | 22524 |
  | neon_drift           | 1894          | 177      | 314    | 3820  | 21645  | 25779 |
  | Commando             | 1431          | 144      | 314    | 2894  | 17333  | 20541 |
  | Monty_on_the_Run     | 1988          | 234      | 314    | 4008  | 28542  | 32864 |
  | Delta                | 1872          | 98       | 314    | 3776  | 5344   | 9434  |
  | Thing_on_a_Spring    | 1794          | 222      | 314    | 3620  | 2922   | 6856  |
  | Crazy_Comets         | 1510          | 169      | 314    | 3052  | 10168  | 13534 |
  | Kentilla             | 632           | 196      | 314    | 1296  | 18201  | 19811 |
  | Hawkeye              | 2374          | 315      | 314    | 4780  | 17122  | 22216 |
  | Cybernoid_II         | 1361          | 112      | 314    | 2754  | 22918  | 25986 |
  | Wizball              | 764           | 102      | 314    | 1560  | 8465   | 10339 |
  | Parallax             | 691           | 54       | 314    | 1414  | 18909  | 20637 |
  | Zoids                | 1110          | 121      | 314    | 2252  | 7116   | 9682  |
  | Sanxion              | 1749          | 232      | 314    | 3530  | 21980  | 25824 |
  | International_Karate | 989           | 145      | 314    | 2010  | 18657  | 20981 |

  57 to 274 bytes a second, at or under the estimate on every one, although a released
  voice's programs now run on: a wait is one byte for up to 127 calls, which the
  estimate did not have. At 240 s twelve of fifteen fit; Monty_on_the_Run (54693
  bytes), Sanxion (55183) and Last_Ninja, which is called four times a frame (82860),
  are refused. The busiest call of the file's player, the first, takes about 2130 cycles
  for one chip, 4250 for two and 6370 for three, of the 19656 a PAL frame has.
- Sound, one file only: Kite Circuit extracted (30 s), written, and rendered with
  `sid2wav` beside the tune itself, 20 s on an 8580: RMS 0.196 and 0.178, long-term
  spectra 0.94 dB apart on average from 50 Hz to 16 kHz. That is how close the
  extraction comes, not the writer. The site's wasm plays the written file (checked
  from Node). Nothing judged by ear.

- What a model's song costs as a file (2026-12-29). The song of the plugin
  repository's count (924 notes, two chips, 3838 calls, 76.6 s, eighteen patches)
  written by `song_sid`: 18531 bytes, of them 1922 for the tracks and 16128 for the
  blocks, 929 blocks played and 109 different. The plugin's own file of replayed
  registers was about 45 kB for it (its report). A shorter one (168 notes, one chip,
  870 calls): 5660 bytes. So these songs fit as they are, and a file that knew patterns
  could save part of the tracks' 1922 bytes and none of the blocks'.
- How tunes repeat (2026-12-29). 54 HVSC tunes and the three original ones, 120 s each,
  exported with `--song`: 70956 notes. A note is taken with its length, pitch, patch,
  tie, chord and tuning and the calls to the next note of its voice; a run is four
  notes or more that come at least twice anywhere in the song without overlap, the
  longest runs taken first (a scratch count, not kept). 59352 notes (84 %) lie in 988
  runs placed 2139 times; a song written so would hold 36823 notes (52 %) and 2139
  plays. With a run allowed at another pitch: 60910 notes (86 %), so transposition
  adds little in tunes. For one tune the middle is 56 % of its notes left, a quarter of
  the tunes 44 % or less. Most of what is found is the tune's loop come round a second
  time within the 120 s, in two placings each: the count says how much repeats, not
  that the runs are the composer's patterns. The model-written song above by the same
  count: 828 of 924 notes in 19 runs placed 40 times (by bars it is 44 of 192).
- Filter moves of extracted songs (2026-12-29): 71 tunes, 120 s each, 138107 moves, of
  which 125031 (91 %) are in runs of three or more successive calls with the same step.
  Written as lines the 71 songs have 29233 moves, 16174 of them lines. Commando: 6008
  moves, then 445. Last_Ninja: 7023, then 407.

## Steps

- [x] 1. The draft: spec, schema, model, reader, writer, `Song` both ways, the export
  option, tests (2026-12-28).
- [x] 2. A player in calls (2026-12-28): `songplay::SongPlayer`, and `registers` and
  `writes` over it. `play::Player` got what it had not: a note by its pitch in cents
  (`note_on_cents`, so `cents` is exact), `tie_pitch`, `tie_program` and `hold_filter`;
  its own vectors pass unchanged. Tests: the three ties and the tuning, the gate edge,
  whose the filter is, a song that goes round, the three original tunes against their
  replay. Left: test vectors for songs, as the bank has them.
  The plugin's spike plays through it since 2026-12-29 (its report: thirteen songs of
  one to three chips give the answers its own driving of `Player` gave; it uses the
  `program` tie and filter moves, not yet `loop`, `cents`, `pitch` or `strike`). Its
  `.sid` file replays each call's writes in their order, so it has the gate edge.
  Test vectors (2026-12-29): twenty songs written by hand, each for a rule of
  "Playing a song", with the registers of every chip after each call and the gates
  cleared and set. Read against their rules once, by hand. Four more for patterns the
  same day (twenty-four): a play on three voices of two chips, ties over a play's
  border, the order within a call, a play over the loop's seam. The test also holds
  each of them to the song written out: the same registers and the same `.sid` file,
  byte for byte.
- [x] 3. A PSID writer (2026-12-29): `songsid::write`, tool `song_sid`. See "The file".
- [x] 4. The writes of a written file with their real cycles, for sound: nothing new. A
  written file is a tune like any other, and `sid2wav`, `psid_trace`,
  `capture::tune_writes` and the site take it.

## The file

Not a contract: the writer may lay a file out differently tomorrow, and the only thing
held to is what it plays. As built:

- The writer plays the song with `SongPlayer` and keeps, for every call, the registers
  of each chip and what each gate did. The file is made of that and not of the notes,
  which is why it is exact: every rule of the spec is in one place, the reference
  player, and the 6502 knows none of them.
- A track for each voice (its seven registers) and one for each chip's shared registers
  ($D415 to $D418). A voice's track is cut into blocks where a note of the song begins
  on it, tied or not; a shared track is one block. Equal blocks are kept once. A track
  is a list of block addresses.
- A block writes all its registers in its first call, so it plays the same wherever it
  is used, and after that the registers that change: a mask byte and the values. `$80`
  and up is so many more calls with no change, `$FF` clears the gate before the
  registers that set it, `$00` ends the block. Writing a register the value it has is
  not heard.
- The 6502 writes a voice's control register last and its envelope before it.
- A song that ends: each track ends in a block that clears the control register, or
  the volume, and then waits for good.
- A song that goes round: the writer takes `SongPlayer::state` where each round begins
  and stops at the first that equals an earlier one; every track goes back to its block
  of that earlier round. The state leaves out of a note's age what no program of it can
  tell any more (`Note::state` in `play.rs`), so a voice left from before the loop does
  not keep the rounds apart for ever, and a program that goes round is found by its
  place in its round. A file can thus hold several rounds before it repeats (a pulse
  width that takes four calls to go round, in a round of six calls: two rounds).
  `ROUNDS` bounds the search, and `CALLS_MOST` the calls played for it.
- The song's filter is in that state by what the last move sets (a line under way by
  how far along it is), not by which move it was: a round that ends with the filter
  where the intro left it begins as the first did. Found 2026-12-29: with the move
  itself in the state, such a song's file held a round more than it needed.
- The check, `check` in `songsid.rs`: the file on the PSID host, every call it holds
  and then twice its loop again (or three calls of silence), against the reference
  player played on. Registers of every chip, every gate, the call length the host takes
  from the header or the timer, and that the busiest call is shorter than a call.
- One to three chips at $D400, $D420 and $D440, PSID version 2, 3 and 4. PAL or NTSC
  from `clock`, each chip's model from `models`. A call that is not a frame: the speed
  flag and CIA 1 timer A set by init.

Limits, all refused in words:

- About 48.8 kB for lists and blocks. The table under "Measured" says what fits.
- `CALLS_MOST` calls, of the song or of the rounds played to find where it repeats.
  Every call played is kept until the file is written. Found 2026-12-29, when the
  site began to write files: a song with a round of 3000 calls that never repeats was
  played for 4096 rounds, which took 800 MB in the browser's wasm for one chip and
  1.9 GB for three before it was refused. The bound is far past what fits in a file
  (at 50 calls a second, over an hour).
- The 6502 is slow where many voices begin a block in one call: 2130 cycles a chip at
  worst. A song for three chips called four times a frame does not fit its call.
- `equal_states_have_equal_futures` in `play.rs` tries the state on every patch of the
  bank's vectors, but two wrong states are told apart by the registers that are in the
  state as well, so it would not catch every mistake in `Note::state`. What does is the
  check: a file whose loop is wrong differs from the reference within two rounds
  (INFERRED: for a mistake whose effect shows that soon).

Not done, and where bytes are left:

- A block that is the start of a longer one is kept twice. Notes of one length before
  gaps of different lengths (drums) would share if a list entry carried its length.
- A shared track is never cut, so a filter program that every note of a patch repeats
  is written out each time.
- A cutoff that moves is written out call by call, two or three bytes each, line or
  not: the file is made of registers and knows no lines. This is the largest thing
  left. Insects_in_Space, 120 s, has a filter move in every call and is refused at
  58447 bytes; clean_room has 6015 calls with one in a file of 17587. A code for "add
  this much each call for so many calls" (with a remainder, for a line that was
  rounded) would take a few bytes for a line of any length. The same would serve a
  pulse width that sweeps and a frequency that slides. Not built.
- A song that repeats whole passages repeats its lists. The writer works from the
  registers and would look for repeats in its lists of blocks, whether the song has
  patterns or not: a pattern played on another voice or at another pitch is other
  blocks. The lists are 1.3 to 4.8 kB of the files in the table and 1.9 of 18.5 kB in
  the model-written song, so this is the smaller saving.

## Open

- Everything under "Open" in `docs/sidsong.md`: the voice-3 bit, more than three chips.
  The name `.sidsong` is free in the plugin repository.
- A glide by a fixed register step a call, as tunes and Sidplayer's portamento have
  it, is not something a note can say: `slide` is a length. Extracted songs keep such
  glides in their patches.
- Patterns for an extracted song. `from_song` writes none. The count under "Measured"
  says the notes repeat; a finder would have to choose runs a person would call the
  tune's patterns (bar lengths, a phrase and not half of two), and a tune's own
  patterns are not in its registers. Not built, and not asked for by a user of it yet.
- Whether `export_song` should write the `.sid` file too. Today it is two steps:
  `export_song --song`, then `song_sid`.
- Whether `recon::replay` moves onto `SongPlayer`, so that one thing plays a song. It
  would change the replay of tunes whose player is not called once a frame, and the
  numbers recorded for them in [plan-song-export.md](plan-song-export.md).
- `Song` holds two forms of each instrument (`patches`, `programs`). A song read from a
  file has only the second; `to_song` fills the first with patches that carry a name and
  nothing else. Anything that reads `Song::patches` for more than names is wrong for
  such a song.
