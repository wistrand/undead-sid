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
| patterns written out         | `SidSong::all_notes`, `SidSong::written_out`; for a player `played_notes` |
| tracks (an instrument's parts) | `Track`, `SidSong::tracks_notes`, `track_notes`, `tracks_with_notes`, `without_tracks`, `stray_track` |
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
  fit is refused with the reason in words, and so is one with a track that has a note.
  The chips' part alone is `SidSong::without_tracks`; a caller that writes or plays it
  always says which tracks (`SidSong::tracks_with_notes`) are missing. What a file
  drops without a word is only what is not played: the chips' `mix`, for which it has
  no place, a track without a note, and what is for people (`tempo`, `beat`, labels).
- Never look a pattern, a track or a patch up by going through the list for each play
  or note. `Places` in `bank.rs` has them by id (`Bank::places` for the patches);
  `SidSong::pattern`, `track` and `Bank::find` are for one lookup.
- Never do for each play what can be found once for its pattern (`span`, the lowest
  and highest pitch a transposition is checked against).
- Never copy a patch for a note or into a state. A patch may hold 64 tables of 1024
  steps; `SongPlayer` shares each with its notes (`Arc<Patch>`), and a state has a
  patch as the one it is, not by what it holds (`Same` in `play.rs`).
- Never hand a player a label: `SidSong::played_notes` is `all_notes` without them.
- Never let a file decide how much a reader says. A remark does not repeat an id
  longer than `ID_MAX`, and `Remarks` keeps `REMARKS_MAX` of them and counts the rest.
  A reason that is repeated for each item under it is cut short (`brief` in `bank.rs`:
  a bank's clock or rate that takes its patches). A remark may quote a value of the
  item it is about, which the file holds once.
- Always check a written `.sid` file by running it: the registers after every call must
  be the song's.
- Never read anything inside a track's `sound`, and always write it back as it was
  read. It is the instrument's, kept as the JSON value it came as.
- Never play a track in this repository. The reference player, the `.sid` writer and
  the site are for the chips; an instrument's rendering is its maker's.
- Always build a `SidSong` in code from `SidSong::default()` (`..SidSong::default()`),
  so that a member added to the draft does not break the code.
- Never give a pattern a rule of its own in a player. A play is its notes written out
  (`SidSong::all_notes`; `played_notes` is the same without labels), and `SongPlayer`,
  the `.sid` writer and `to_song` take only those. Anything that reads `SidSong::notes` for the whole song is wrong for a song
  with plays.

## Decided in the draft

- Time is whole calls of the song's player. `clock` and `rate` say how long a call is,
  as in a bank. `beat` (calls a beat) is a label for people, and so is `tempo` (2026-12-29): changes
  of the beat's length in cycles of the clock, for a beat that is no whole number of
  calls or that changes. Cycles and not beats a minute: 120 a minute on PAL is 492624
  cycles exactly, and a reader needs only `rate` to place a beat, no clock frequency.
  Nothing is played by either.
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
- A part on a chip's voices is a `label` on its notes. Level and pan of a chip were
  first left to a mixer; since 2026-12-29 the song may say them (`mix`, below).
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
    wasm, with 80 to 100 MB of memory (about 1.0 s and 50 MB since the lists are put
    in order in place, see "Tracks"). That was the worst file of plain notes and small
    patches; "A second look" under "Tracks" has files that were far worse.

- **Tracks** (2026-12-29, asked for by the plugin repository after its user got a song
  with a granular bass that no `.sidsong` could hold: "since the sid instrument can
  play more than a plain sid, like grains, it must be supported"). One format for all
  the instrument plays, not a second file around this one.
  - A track is notes for a named instrument with that instrument's sound: `id`,
    `name`, `instrument`, `sound`, `level`, `pan`, `notes`. The sound is an object
    this side reads nothing of (`Track::sound` is a `json::Value`, written back member
    for member with every number as spelled). What is in it is on the instrument's
    page; for `undead-sid-synth` that is `docs/sidsong-sound.md` in the plugin
    repository (settings by parameter ID, written 2026-12-29).
  - A track's note is `at`, `length`, `note`. No voice: any number at once. No
    velocity, no bend: not asked for, and listed as open in the spec.
  - A play names a track in place of a voice (`Play::track`). It writes the pattern's
    notes that have a pitch; ties, patches and the rest are a voice's and say nothing
    there. `SidSong::placed` is the one loop both kinds of play are written out by.
  - `level` (0 to 200 hundredths) and `pan` (-100 to 100, the far channel lowered in
    proportion, the near one left) are the plugin's song layer's own units and law, so
    that nothing is lost between the two. `mix` says the same for each chip.
  - `bank` is no longer required: a song of tracks alone names no patch, and a bank
    has at least one. A file without a bank whose notes name patches is read with
    those notes left out and reported, where before it was not read.
  - This crate keeps tracks and plays none. `songsid::write` refuses a song with a
    track that has a note; `song_sid --chips-only` and the site take
    `without_tracks()` and name what is missing (the site in its eleventh text field).
  - A track is not reproducible to the sample (seeded grains), so no vector holds a
    player to its sound. The vector `track` lists each track's notes written out and
    holds the registers to those of the song without tracks.
  - `to_song` leaves the tracks out, so a MIDI file made of a song has the chips only.
  - An instrument may keep its own view of the song under a top-level key that is its
    name (the plugin's tools keep the song as a model wrote it under
    `undead-sid-synth`, and use it only while it agrees with the file). The reader
    here passes over it like any key it does not know and the writer does not write
    it: a song changed here must not carry a view that is no longer true.
  - Found the same day, looking for bugs with a second reader of the diff, each tried
    on a file made for it and on the site's wasm from Node:
    - A lookup by id was a search of the list, once or more for each play, and the
      check for a second use of an id likewise. Files of 3 to 4 MB with 40000 patterns
      and plays, 40000 tracks and plays on them, or 90000 tracks took 7 to 9 s to load
      in the browser's wasm (10 to 13 s natively). The pattern half of this was there
      before tracks. Now under 0.1 s (`Places`).
    - A remark for every note that cannot be read repeated the id of its track or
      pattern, and nothing bounded the id or the number of remarks: 70000 such notes
      under an id of 64 kB, a file of 200 kB, were 4.5 GB of remarks. An id is now 1 to
      64 characters (`ID_MAX`, as a patch's), and a reader keeps 1000 remarks
      (`REMARKS_MAX`) and counts the rest.
    - A pattern without notes counts as nothing against `PLAYED_MAX`, and was still
      gone through once for each repeat: 80000 plays of 65535 repeats each. `placed`
      now puts nothing for such a pattern without looking.
    - `in_order` first moved a list into a second one; it now swaps in place, with
      one pair of numbers for each item beside the list. The worst file (half a
      million notes written out on a voice and as many on a track, 196000 calls) loads
      in 1.0 s with 50 MB.
    - A song built in code with a play on a track it has not was written as a `.sid`
      file without that play and without a word. `songsid::write` refuses it
      (`SidSong::stray_track`). A reader never keeps such a play.
    - A bank without a patch that says something (a clock, a notice) was dropped by
      the writer without a word; it is refused, as every bank without a patch was
      before today. A `sound` nested deeper than a file can be was written and then
      not read; the writer refuses it.
    - A track's `name` that is not a string cost the whole track and its plays; it is
      now ignored and reported, as a song's `title` is.
    - The schema took a play with `voice`, `track` and `chip` together. The spec did
      not say that a track's note and a tempo change are below `calls`, that a play
      on a track drops a note past the end, or that the reader orders them; and its
      "`length` the pattern's" could be read as the pattern's own length.
  - A second look the same day, with another reader of the whole load path of the
    site. Each file was made and timed on the site's wasm from Node, before and after;
    a load is the reading, the playing and the writing of the `.sid` file.
    - A note's patch was looked up by a search of the bank, for each note. 16000
      patches and a million notes written out by one play that names the last of them,
      2.2 MB: 34.5 s. Now 0.2 s (`Bank::places`, in the reader, the writer, `to_song`
      and `SongPlayer::new`; the bank's own check for a second use of an id likewise).
    - Every note-on copied its patch, and the pitch program again. One patch of 64
      chords of 1024 steps and a million note-ons, 135 kB: 24 s. Now 0.2 s.
    - Each round of a song that goes round kept a state with a whole patch for each
      voice, compared step by step with every state before it. The same patch held
      over a round of one call that never repeats, 134 kB: stopped after 90 s, still
      running. Now 0.1 s and 10 MB until it is refused.
    - `ROUNDS` and `CALLS_MOST` bound the rounds and the calls of that search, not the
      notes: a round of one call with a million notes in it, 1 MB, was stopped after
      90 s. `NOTES_MOST` now bounds the notes gone through: 0.2 s.
    - A play was checked against every note of its pattern for its transposition,
      also a play that is then left out for `PLAYED_MAX`. 55000 plays of a pattern of
      90000 notes, 3.6 MB: 3.6 s. Now 0.1 s (`span`, once for each pattern).
    - A label was copied with every note a play writes out, and a label has no length
      to keep to. One of 8000 characters on a note played 65535 times, a file of 8 kB:
      512 MB. A player now gets no labels: 13 MB. `all_notes` and `written_out` still
      copy them, for a caller that wants them (the plugin's tools read them).
    - A bank's `clock` that no reader knows was quoted whole in the reason of every
      patch it takes and again in a remark for each. A clock of 100 kB over 3000
      patches, 500 kB: 582 MB. Now cut to 120 characters: 10 MB.
    - A tie that starts a pitch program, and a second tie on the voice in the same
      call (or a state taken before the voice's next call, as after a plain note and a
      program tie in the last call of a round): the program's age was a difference
      that wrapped, and a slide the new program ends in never slid. `Note::pitch_age`
      is None there. The tests run in release, where no overflow is checked, so none
      saw it; `a_program_tied_on_and_tied_again_in_one_call_still_slides` holds it.
    - The writer wrote a `beat` that the reader ignores (0, or above 65535); refused.
    - Not done: the ids' index is a `HashMap`, whose keys are fixed in wasm32
      (INFERRED from the standard library, not tried). Ids made to collide would slow
      a load again, by seconds at most for 40000 of them (INFERRED), and cost whoever
      makes them billions of hashes; the file harms only the page it is dropped on.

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
  (`note_on_cents`, so `cents` is exact; since 2026-12-29 it and `tie_program` take the
  patch shared, an `Arc<Patch>`), `tie_pitch`, `tie_program` and `hold_filter`;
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
  byte for byte. One more for tracks (twenty-five): the notes a reader finds on each
  track, and the registers those of the song without them.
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
- (In this section a track is a list of blocks in the written file, the writer's own
  word from before the format had tracks. It has nothing to do with `tracks` of a
  song, which are never in a file.)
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
  `ROUNDS` bounds the search, `CALLS_MOST` the calls played for it and `NOTES_MOST`
  the notes gone through.
- A patch is in that state as the one it is (`Same` in `play.rs`), and so is the patch
  whose pitch program a tie started. Two patches of the bank that hold the same, or two
  with the same pitch program, are told apart: where the intro leaves a voice with one
  and the round with the other, the file holds a round more than it needs (INFERRED
  from the code; no song at hand does it). Comparing what they hold is what a file
  of 134 kB made last past 90 s.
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
- `NOTES_MOST` notes gone through in the rounds played to find where a song repeats: a
  song that starts two notes on a voice in every call of `CALLS_MOST` stays below it.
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

- Everything under "Open" in `docs/sidsong.md`: the voice-3 bit, more than three chips,
  what a track's note cannot say (how hard, a bend, a sound that moves), a name for a
  chip.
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
