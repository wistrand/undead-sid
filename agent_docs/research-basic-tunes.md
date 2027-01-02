# Research: the BASIC tunes of HVSC

What the files with the RSID BASIC flag are made of, and whether a small BASIC
interpreter of our own, without the ROMs, could play them. A survey of 2027-01-02 over
HVSC 85. Since the same day the first step is built: "Built: the simple programs" at
the end.

How it was counted: every `.sid` file with `RSID` magic and flag bit 1 set, its program
detokenized from `$0801` by a throwaway script (not kept), keywords and literal
`POKE`/`PEEK`/`SYS` addresses counted outside strings, `REM` and `DATA`. Counts by
pattern matching on the listing, not by running anything.

## What the programs are

589 files carry the flag. 582 parse as a program at `$0801`; 7 do not (not looked into:
Interceptor_Base, Tennis, Mini_Digi_Drum_512_bytes, Stuck_on_Classics, Oh_Mama_Vib,
Lernaia, Cribbage).

| Group                                                      | Files |
|------------------------------------------------------------|-------|
| no `SYS`                                                   | 481   |
| `SYS 42926` only (`$A7AE`, the interpreter's own loop)     | 55    |
| `SYS` into RAM (30) or to a computed address (15)          | 45    |
| `SYS` to another ROM address only                          | 1     |
| `USR`                                                      | 0     |

So 536 of 582 run no machine code of their own. The median program is 42 lines (a
tenth under 14, a tenth over 246, the longest 1133). The usual shape: `READ` a note
from `DATA`, `POKE` the SID, wait, loop. `PEEK(780)` picks the subtune: HVSC's
convention, the A register's slot of `SYS` (94 files).

Keywords by the number of the 582 files that use them: `POKE` 575, `FOR`/`NEXT` 562,
`IF` 491, `GOTO` 484, `DATA` 471, `READ` 470, `END` 324, `PRINT` 229, `GOSUB` 221,
`INT` 205, `DIM` 205, `PEEK` 188, `RESTORE` 143, `ON` 114, `CHR$` 101, `RND` 100,
`GET` 89, `^` 25, `DEF FN` 8, `WAIT` 6, `INPUT` 5; other string functions in 3 to 22
each; `LOG` 1; no `SIN`, `COS`, `EXP`, `SQR`; file I/O in 4.

Of the 481 without `SYS`:

| What                                                                               | Files |
|------------------------------------------------------------------------------------|-------|
| only a core of about 40 keywords, no input, no IRQ, timer or raster, nothing appended | 262 |
| need `RND`                                                                         | 90    |
| read keys or wait for input (`GET`, `INPUT`, `WAIT`, `PEEK` of 197, 198, 203, 653, `$DC00`, `$DC01`) | 89 |
| need string functions                                                              | 103   |
| `POKE` the IRQ vector (788, 789)                                                   | 7     |
| `POKE` CIA 1 timers or control                                                     | 9     |
| `PEEK` the raster                                                                  | 3     |
| more than 16 bytes after the program's end                                         | 19    |

The core: `POKE FOR NEXT TO STEP READ DATA RESTORE GOTO GOSUB RETURN ON IF THEN END
STOP RUN CLR LET DIM REM PRINT TAB( SPC( CHR$ PEEK INT ABS SGN`, the arithmetic and
comparison operators, `AND OR NOT`. Literal addresses outside the SID in those 262:
border and background colour (45 files each), 780, cursor and colour bytes; all can be
ignored or held as plain memory.

The 89 that read keys are instruments and menus more than tunes: they do not play
unattended.

## Time is the hard part

| How the 481 pass time                       | Files |
|---------------------------------------------|-------|
| empty `FOR ... NEXT` delay loops            | 294   |
| nothing: the cost of the statements alone   | 86    |
| the jiffy clock (`TI`, `TI$`)               | 62    |
| delay loops and the jiffy clock             | 39    |

- The jiffy clock is 1/60 s by the KERNAL's interrupt: exact in an interpreter of ours.
- The other 380 get their tempo from how slow BASIC is. An interpreter of ours needs a
  cost in chip cycles for every statement, operator and number conversion, or the tempo
  is wrong. INFERRED, not measured: a delay loop costs about a millisecond a pass, a
  `READ`, `POKE` or `GOTO` one to several, depending on the data (digits to convert,
  how far down the program a `GOTO` searches, how many variables stand before the one
  looked up).
- 200 of the 481 `PRINT` while they play. Printing and scrolling are slow on the
  machine and are part of the tempo.

## What could be built (the first step is built, see the end)

Written before anything was built and left as it was; where the host went another
way (`RND` faked, `^` added) the last section says so.

- Register values and their order: within reach for about 450 files with an
  interpreter of the language as documented, no ROM and no KERNAL. An estimate: one to
  two thousand lines, no dependency. `RND` needs the ROM's own sequence to give the
  same notes where a tune draws them (90 files); 40-bit floats against `f64` may differ
  in a last digit (not examined).
- Tempo: approximate with a flat cost table, closer with one fitted on recordings.
- The 45 with machine code could hand `SYS` to the 6502 host (`rsid.rs`); the 7 that
  hook the IRQ vector need it too.
- Clean-room: a BASIC interpreter is not a SID emulator, so one written from the
  language's documented behaviour fits the rules. The ROM images cannot be shipped and
  the site cannot ask a visitor for them.
- A first step, if taken: the 262 simple files, a flat cost table, tempo checked
  against one recording before anything more.

## Recordings to fit the tempo on

SOASC has them (mirror directory listings read 2027-01-02, nothing fetched):

- Release 049, the base run: 129 of the 589, each on MOS6581R3, MOS6581R4 and CSG8580R5,
  MP3.
- Releases 050 to 077: checked in full for two directories only. Of 34 files missing
  from 049 (`DEMOS/A-F` 31, `MUSICIANS/H/Haas_Eric` 3), 24 are in a later release, MP3
  and FLAC.
- Not counted: the other 58 directories in the later releases. The total recorded is
  between 129 and 589.

## Built: the simple programs (2027-01-02)

`crates/sid-player/src/basic.rs` (`Basic`: the interpreter) and `basic_host.rs`
(`BasicHost`: its writes handed out a video frame at a time, the fourth host of
`Tune`). No ROM, no 6502: the language as documented, over the tokenized program.

- Runs: `END FOR NEXT DATA DIM READ LET GOTO GO TO RUN IF RESTORE GOSUB RETURN REM STOP
  ON POKE PRINT CLR`, `TAB( SPC(`, `+ - * /`, `AND OR NOT`, comparisons, `SGN INT ABS
  PEEK CHR$ FRE RND`, `^`, string values, `TI` and `TI$`, arrays, and `SYS 42926` as nothing.
- Refuses at load, naming the keyword and the line: every other keyword, and any other
  `SYS`. Fails while playing: a `POKE` to `$0314`/`$0315` or to CIA 1's timers.
- A program that stops on an error of its own (`?OUT OF DATA` at its end is common)
  goes quiet as it does on the machine. `BasicHost::stopped` says why.
- `PEEK(780)` is the subtune. Keys read as not pressed, the SID reads as 0.
- `PRINT` shows nothing; its time passes, with the cursor followed for the scroll.
- Lines are found by their zero bytes, as the machine does after a load: the link
  bytes of 15 files are wrong and they play.
- `FOR` closes an open loop on its variable only among the loops opened since the
  last `GOSUB`, as the ROM does: a loop the caller left open stays, and the way back
  with it (fixed 2027-01-02; before, such a subroutine ended in `?RETURN WITHOUT
  GOSUB`). None of the 589 files changed by it.
- A file cannot crash it: the last byte of memory stays zero, so a line the file does
  not end is ended there, and an array past 40,000 elements (or of more than four
  indices, not dimensioned) is `?OUT OF MEMORY`.
- `PEEK` of the raster (`$D011`, `$D012`) follows machine time: 63 cycles a line on a
  PAL machine, 65 on an NTSC one.
- `DATA` is searched statement by statement, as the ROM does. A `DATA` that is not
  the first word of its statement is not data (Beethoven Sinfonia No 5 has one).
- Numbers are `f64`, not the ROM's 40-bit floats (not examined for a difference).
- `^` is our own (`power` in `basic.rs`): a whole exponent multiplied out, any other by
  a logarithm and an exponential made of additions and multiplications, so every
  target gives the same bits. The ROM's powers are off in the ninth digit (its 2^3 is
  not 8), which `INT` of one can show: not examined on any tune. Its cost is a guess.
- `RND` is faked (the user's decision, 2027-01-02): a generator of our own from a fixed
  seed (`RANDOM_SEED`), not the ROM's sequence. A tune that draws its notes plays the
  same notes every time here and other notes than on the machine. A negative
  argument seeds it; `RND(0)` is the next number, not the timers.
- `FRE` gives the room above the program, as the ROM's signed number.

Count over the 589 files, 60 s each (`host_sweep`): 417 play (195 to their `END`, 218
still running, 4 to an error of their own), 164 are refused at load (`GET` 78, `SYS`
34, `LEN` and the other string functions 32, `DEF`/`FN` 7, `WAIT` 4, `INPUT` 4, five
others), 8 stop at a `POKE` to the interrupt. Before `^`, `FRE` and `RND` were added
the same day, 321 played.

Tempo. Every step is charged a cost in CPU cycles (`Costs` in `basic.rs`,
PROVISIONAL), with a flat share for bad lines and the KERNAL's interrupt
(`stolen_percent`). The costs were reasoned, then four groups of them (the empty loop;
a digit read; a variable found; all the rest) were scaled to the note onsets of five
CSG8580R5 recordings of SOASC release 049 (Twinkle, American Flag, Moonlight Zone,
Skoolditz 2, Unicorn), by least squares pulled lightly to the reasoned values. Sum of
the note intervals, recording over model:

| Tune           | In the fit | Recording / model |
|----------------|------------|-------------------|
| Twinkle        | yes        | 1.055             |
| American Flag  | yes        | 0.994             |
| Moonlight Zone | yes        | 0.993             |
| Skoolditz 2    | yes        | 0.987             |
| Unicorn        | yes        | 0.999             |
| My Bonnie      | no         | 1.077 (median)    |
| Tom Dooley     | no         | 0.970 (median)    |
| Music (V-12)   | no         | 1.028 (median)    |

Before the fit the reasoned costs ran 11 to 26 % fast. The delay loop was near; the
work per note (number parsing, `POKE`, variables) was 1.5 to 2 times too cheap.

Not done, in the order of what it would unblock: `GET` (78 files; it could read as no
key, and many of those programs would then wait at a menu for ever), `SYS` to the
program's own machine code (34; needs the 6502 host), `LEN` and the string functions
(32) and `DEF FN` (7), which are plain language. Of the 27 files in `DEMOS/Commodore`
23 play; the four left need `SYS`, `DEF FN` and `LEN`.

Open:
- The fit tells four numbers, not thirty. `PRINT`, the scroll, arrays, strings,
  multiply and divide are scaled with "the rest" and checked on no tune.
- A cost that depends on the value (a float add of unlike sizes, a long `DATA` search)
  is flat here.
- A `TI` tune's tempo is exact; its notes still start late by the work before them.
- A tune flagged NTSC is recorded on a PAL machine by SOASC: compare loops, not pitch.
- `GET` (78 files) mostly waits for a key that never comes and could read as empty;
  `LEN` and the string functions (32) and `DEF FN` (7) are plain language.

To fit again: `basic_times tune.sid SECONDS [--gates]` prints each write's cycle and
how often each cost was charged before it; regress recorded onsets on those counts.
The recordings and the fitting script were scratch and are not kept.
