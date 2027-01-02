# Architecture: the player

`crates/mos6502/` and `crates/sid-player/`: a .sid file from HVSC is 6502 code (init and play
routines), not note data. Running it is what produces the register stream. This is our own
implementation from scratch, never an existing player. Timing traps are in
[gotchas.md](gotchas.md); instrument extraction is in
[research-sid-instruments.md](research-sid-instruments.md).

## Where things live

| Piece             | Where                                         | Role                                                                     |
|-------------------|-----------------------------------------------|--------------------------------------------------------------------------|
| CPU               | `crates/mos6502/`                             | NMOS 6502: documented opcodes, decimal mode, the documented bugs, cycle counts |
| loader            | `crates/sid-player/src/psid.rs`               | PSID v1-v4 and RSID headers                                              |
| PSID host         | `src/lib.rs` (`PsidPlayer`), `src/machine.rs` | flat 64 KB machine, SID trap bus, frame/CIA scheduler                    |
| RSID host         | `src/rsid.rs` (`RsidPlayer`)                  | enough of a C64 to run tunes that install their own interrupt handlers   |
| host choice       | `src/lib.rs` (`Tune`)                         | the RSID host for an RSID file or a play address of 0, else the PSID host; the BASIC host for a file with the BASIC flag |
| BASIC host        | `src/basic.rs`, `src/basic_host.rs`           | a BASIC tune's program run by a small BASIC of our own, no 6502: [research-basic-tunes.md](research-basic-tunes.md) |
| real-time pull    | `src/stream.rs` (`TuneStream`)                | samples on demand, for `sidterm`, the site and the synth. The tune's code runs up to `LOOKAHEAD` ahead of the sound, so `Frame::regs` is ahead too; `envelopes` is the chip at the last sample rendered. Muting, speed and multi-SID: "The stream and the browser ABI" and "Tunes for two or three SIDs" |
| display decoding  | `src/view.rs`                                 | registers to notes, waveforms, filter state                              |
| instruments       | `src/patch.rs`, `src/extract.rs`              | `.sidpatch` programs, `PatchSynth`, `extract` and `Extractor`            |
| the format, v1    | `src/json.rs`, `src/bank.rs`, `src/play.rs`   | `.sidpatch` version 1 ([plan-sidpatch-v1.md](plan-sidpatch-v1.md)): JSON with exact integers; a bank read, written and converted from version 0, `bank::register` for pitch; `play::Player`, the spec's rules to the letter |
| notes             | `src/song.rs`, `Extractor::finish_song`       | a tune as notes with time, voice, pitch and patch; see [plan-song-export.md](plan-song-export.md) |
| MIDI              | `src/midi.rs`, the `export_song` example      | a song as a Standard MIDI File, paired with its `.sidpatch` bank         |
| reconstruction    | `src/recon.rs`, the `song_check` example      | a song replayed through `PatchSynth` and compared with the tune's registers |
| tools             | `src/bin/`, `examples/`                       | `sid2wav`, `sidterm`; `psid_trace`, `probe_reads`, `cia_probe`, `extract_patches`, `compose` |

## The CPU

- Implemented from instruction-set documentation. Zero dependencies.
- Verified with Klaus Dormann's 6502 functional test suite, which gives full instruction
  coverage without authoring tests. The suite is GPL-3.0 (checked 2026-07-13): it is
  dev-side TEST DATA, fetched on demand by `scripts/fetch-dormann.sh` into a gitignored
  dir and executed as an opaque binary. Never vendor it; never read its source while
  working on the core.
- `cargo test -p mos6502 --release` runs hand-authored quirk tests plus the suite (skips
  with a message if the test data is missing).
- Undocumented opcodes: the stable ones are implemented, and of the unstable ones ANE
  and LXA with a fixed constant (`UNSTABLE_MAGIC`), which is exact for the operands
  tunes use them with (LXA #0 to clear A and X: Barrel Cortex, Sky Buster, 2026-12-19).
  SHA/SHX/SHY/TAS store the register ANDed with the base address's high byte plus one
  (`Cpu::and_high_store`), exact where the index does not cross a page; the page-cross
  case is PROVISIONAL (2026-12-20: Skysurfer's player, Eprom's tunes). Only the JAMs
  are not implemented. A JAM reached by a tune means execution went
  wrong earlier, not a missing opcode. A host must run a tune with `Cpu::try_step`,
  which returns them as an error, never with `Cpu::step`, which panics: a panic in the
  plugin can take the DAW with it. The list and the tunes that forced each are in
  [findings-measurements.md](findings-measurements.md), "Coverage sweep" and "Demo-scene
  sweep".
- The core makes every bus access the chip does, one per cycle, in order
  (2026-12-19). The discarded ones go through `Bus::idle`, which does nothing by
  default: the PSID machine keeps the default and is unchanged. A test holds every
  opcode to one access per cycle.

## The PSID host

- Flat 64 KB RAM: load, call init(subsong), call play at the frame rate or the CIA-timer
  rate. No VIC, no banking, no KERNAL. This covers the large majority of HVSC.
- `$00` and `$01` start as a C64 has them when init is entered: `PORT_DIRECTION` and
  `psid_bank` of the init address (2026-12-30). They are plain memory here and switch
  nothing, but a tune can read them as data: Switchblade takes a voice's pulse widths
  from `$0000` on, through a table pointer that is null, and with zeros there its bass
  drum was inaudible. Of the 61,157 files of HVSC 85 it changes the first 20 s of 129
  ([findings-measurements.md](findings-measurements.md), "Switchblade"). `$01` is not
  set again before each play call, as the format's document has it.
- A SID trap bus records writes as machine-time events with REAL sub-frame timestamps
  (frame start + CPU cycles inside the call). An embedded `sid_core::Readback`
  serves live OSC3/ENV3 reads, which players use as a random-number source. It is the
  chip the header names (`Psid::read_model`, an 8580 when it names none; each extra chip
  its own), since 2026-12-28, when the two chips came to differ in what OSC3 reads with
  two waveforms selected. A model the caller picks for the sound (`--model`) does not
  reach it: the writes of a tune are one list, whatever chip plays them. Never put a
  whole `Sid` there: until 2026-12-17 its filter and mix, which nobody heard, took 95 to
  99 % of an extraction's time. Machine time and that
  chip's clock both restart at 0 after init (`C64Bus::restart_time`): until 2026-12-15 only
  machine time did, and the reads stood still for as long as init had run. Of 1040 tunes
  it changes the trace of one, A Riddle 1K Intro.
- The CIA rate is tracked LIVE: `play_frame` re-samples the timer latch after every call,
  clamped between `MIN_FRAME_CYCLES` and `MAX_FRAME_CYCLES`, the rate init leaves
  included. The half of the latch a tune does not write keeps the KERNAL's value
  (`CIA_DEFAULT_LATCH`), never 0 (2026-12-15; of 1040 tunes it moves the tempo of
  Shades and Slap Fight, by a fraction of a percent). Consumers loop on
  `machine_time()`, never on a frame count derived at load. Players reprogram the timer
  from the play routine; reading it only at load ran one tune three times too slow.
- Both hosts write `PSID_DEFAULT_VOLUME` to `$D418` before init (the RSID host since
  2026-12-18: a rip whose volume was set by game code is audible on its recording).
  `TuneStream` starts the chip settled at that volume (`SidRunner::start_settled`), so
  playback has no thump at the start; traces and `sid2wav` keep the step.
- `busy_cycles()` (`Tune`, `PsidPlayer`, `RsidPlayer`) is the CPU time the tune's code
  took in the last `play_frame`: the play call for PSID, every cycle not spent waiting
  for an interrupt for RSID (so a main loop reads the whole frame). The machine steals
  no cycles (no bad lines, no sprites), so it is the routine's own cost.
- The machine serves live CIA timer-A and VIC raster reads. Players use them as LFO and
  randomness sources; flat-RAM zeros freeze such modulation.
- `$D011` bit 7 is live too (the raster's ninth bit), with
  the rest of the register starting at the KERNAL's `$1B`. Six tunes wait on it in init
  or play and never returned without it (2026-12-20).
- A PSID play call longer than its frame (a routine that paces itself with a delay loop:
  The Cursed Key, 8.3 frames a call) is followed directly by the next call, as a pending
  interrupt would be: `play_frame` then covers the call's length, not one frame, and
  `machine_time()` advances by that. `PLAY_CAP_FRAMES` only stops a runaway.
- A play routine that does not return within its cycle cap is an error, never a hang.

## The RSID host

`src/rsid.rs`: both CIAs (timers, ICR, time-of-day clock), the VIC as an interrupt source,
`$01` banking, the SID trap, and KERNAL stand-ins (hardware vectors, the IRQ entry through
`$0314`, the exits at `$EA31`/`$EA81`/`$FEBC`, RTS elsewhere), never the ROM. No sprites, no
badlines, no keyboard, no BASIC (a BASIC tune goes to the BASIC host). The stage-1 design and the sweeps are in
[findings-measurements.md](findings-measurements.md), "RSID host and digi playback, stage
1" and the sections after it; what it runs now is in the dated sections of 2026-12-19
and 2026-12-20.

- A PSID file with no play address runs on the RSID machine, and its init is entered
  with the bank register the PSID format sets from the init address (`psid_bank`), not
  the RSID's `$37`: eight tunes with init under the BASIC ROM ran an RTS there and were
  silent (2026-12-20).
- The RSID bus counts those accesses, so a read sees the timers and the raster of its
  own cycle and a write lands on its own cycle (`RsidBus::access`). `idle` is a real
  read there: it can acknowledge a CIA. Sky Buster keeps an RTI in `$DD0C` and jumps to
  it so that the discarded read of `$DD0D` acknowledges the NMI.
- Interrupt timing in the RSID host: a CIA interrupt is taken after the first
  instruction to end at least `CIA_TO_CPU` cycles after the underflow. The NMI is kept
  as an edge (`RsidBus::nmi_edge`): a read of `$DD0D` in the instruction the line rises
  in does not cancel it. Never go back to sampling the line at the instruction's end;
  that broke 23 tunes that start their sample player this way.
- Code run from the CIA's timer registers works with the above: 154 tunes in HVSC 85
  point their NMI at `$DC04`, where a stopped timer A holds a JMP and running timer B
  supplies the target's high byte, so the handler starts on the same cycle whatever
  instruction was interrupted. All 154 run to the end of a 12 s scan (2026-12-19). If
  such a tune stops, the error names the trick (`RsidPlayer::astray`).
- Not modeled in the CIA: the two-cycle delay before a started timer counts, the
  time-of-day alarm, the serial port, and the differences between the 6526 and 6526A.
  Inferred: a tune that calibrates against one of them would land a cycle off.
- The CIAs have a time-of-day clock counting the mains (`Video::mains_cycles`). Lft's
  Platform Hopping times its tenths against the CPU and waits forever without it.
- A thousand BRKs with no SID write between them stop an RSID tune as "went astray"
  (`ASTRAY_BRKS`): code that derailed used to run on silently.
- `RsidPlayer::cpu_state()` and `peek()` are for diagnosis: sample them after each
  `play_frame` to see where a silent tune is waiting.
- `RsidPlayer::on_sid_read` (2026-12-23) hands each read of OSC3 and ENV3 on the first
  chip to a hook, with the chip's answer and the count of interrupts entered, and the
  tune reads what the hook returns. For measuring a player whose writes depend on
  those reads (asked for by `undead-sid-mus`). Without a hook nothing changes. The
  PSID host has none.

## Sidplayer music (`.MUS`)

`src/mus.rs` (2026-12-23) plays a `.MUS` file of COMPUTE!'s Enhanced Sidplayer without
the player: `mus::Player::step` gives the 25 registers after each call, the cycles to
the next call, what each voice read from its stream and the `FLG` value read.
`predict`, `predict_logged` and `predict_reading` run it for a number of calls.

`src/mus_host.rs` makes that a tune: `MusHost` is the third host of `Tune`
(`Tune::Mus`), a frame being one call, so `TuneStream`, the extractor, the replay
check and the tools take a `.MUS` file where they take a SID file. No 6502 runs.

- `Tune::header_of(bytes)` is the header of any file a `Tune` loads. For a `.MUS` file
  it is made up (`mus_host::header`, `Psid::mus` set): one song, one chip of no named
  model, NTSC, the first three lines of the file's text as name, author and release.
  `Psid::parse_any` still takes SID files only, so a caller that reads a SID header's
  bytes itself is never handed a `.MUS` file by it. Never read text or flags at SID
  offsets from a file whose header has `mus` set.
- The format has no signature. `mus_host::looks_like` goes by the layout: three
  stream lengths that fit, whole commands, one stream at least ended by `HLT`. Of the
  24163 `.MUS` and `.STR` files at hand all but one pass (2026-12-23).
- Writes: the first call writes all 25 registers, later calls the changed ones, in
  the player's order (filter and volume, the voices, the control registers last),
  spread from 151 cycles after the call's start. The span and the order are measured
  in `undead-sid-mus`; the cycle of each write within it is not, and is inferred.
- OSC3 and ENV3 for `SRC` 1 and 2 come from a `Readback` chip, read at the start of
  each call. Inferred: when in the call the player reads them is not taken from a
  measurement here.
- `MusHost::take_flags` gives the `FLG` values with the time of their calls, for a
  display of the words. `Tune` does not pass it on yet.
- A song that ends leaves its registers as they are (`mus::Player::ended`); the host
  goes on giving silent frames, as a tune that has stopped does.
- A command with no rule is an error of `play_frame` where the song reaches it, not
  of loading: `Tune::load_as` succeeds on any file with the layout. Never tell a user
  that a file that opened will play to its end. Of the 21990 `.MUS` and `.STR` files of
  the collection, 220 stop this way within their first 600 s (2026-12-23).
- A `JIF` that sets a call period below `MIN_FRAME_CYCLES` is such an error too: what
  the player does when a call does not fit its period is not measured, and the
  extractor counts on no host giving a shorter frame.
- `TuneStream` starts a `.MUS` file's chip settled at the player's own first volume
  (`mus_host::START_VOLUME`), not at `PSID_DEFAULT_VOLUME`: the step down between the
  two was a thump before the first note (peak 0.043 against the music's 0.197 in an
  offline render, 2026-12-23). `sid2wav` starts no tune settled and still has it.
- `Info::play_hz` is the call rate to the nearest whole number (2026-12-25; it was
  the whole number below until then, so an NTSC tune at 59.83 and a `.MUS` file at
  60.00 both read 59). It is the seventh field of the `web_*` text: a page outside
  this repository sees 60 where it saw 59 for those.
- The site plays a `.MUS` file dropped on it (its script does not look at the file's
  signature), with texts that still say `.sid`. Checked headless in the wasm only.
- The machine asked for is honoured: on PAL the same registers at the same period
  in cycles, as the player does, so slower and flat. The made-up header says NTSC.
- Six voices (2026-12-24), ASSUMED and not measured: the stereo players were never
  run. `mus_host::join(mus, str)` makes one run of bytes of a `.MUS` file and the
  `.STR` file beside it, and `MusHost` plays the second as a song of its own on a
  second chip (`mus_host::SECOND_CHIP`), started in the same call, with nothing shared:
  tempo, call period, phrases, filter, volume, and its own chip for `SRC` 1 and 2. The
  header then names two chips, and the second chip's writes come from
  `take_extra_writes` as chip 1, as for a SID file for two chips. The frame is the
  first file's call; calls of the second that start within it are made in it, and a
  write of theirs past the frame's end waits for the next frame.
- A command with no rule in either file stops the pair, and an error of the second
  starts "the .STR file:". Of the collection's 4505 pairs 76 stop within 600 s, 5 of
  them on the `.STR` file first (2026-12-24): those five `.MUS` files play further
  alone, and no tool has a way to leave the `.STR` out but to move it away.
- `TuneStream` starts both chips of a pair settled at `mus_host::START_VOLUME`.
- Always show `mus_host::SIX_VOICES_NOTE` where a six-voice song is shown or
  exported. `Info::host` reads "mus, six voices (assumed)" and the tools print the
  note. Which side each chip is on is a front end's matter (that project's handover:
  the `.MUS` left, the `.STR` right, inferred from the stereo editor's notices).
- `read_tune(path)` is how a tool reads a file: a `.MUS` with a `.STR` of the same
  name beside it comes back joined. `sid2wav`, `sidterm`, `export_song`,
  `song_check` and `host_sweep` read so; `psid_trace` does not, since it writes one
  chip. Bytes handed over some other way (the site, a host page) are a pair only when
  the caller joined them. `mus_host::split` is the reverse. No single file of the
  collection is taken for a pair by mistake (2026-12-24).
- `mus_host::length_cycles(bytes)` is where a song ends: the rules run without a chip
  to the call every voice has halted in. A SID file has no such thing. It is the
  song's end, not the sound's: the last notes' releases follow. `sid2wav` prints it.
  `Tune`, `Info` and the `web_*` text do not carry it yet.
- `MusHost::take_flags` gives the first file's `FLG` values only (assumed with the
  rest: whose flags step a six-voice song's words is not known).
- Checked 2026-12-23: "Sidplayer music as a tune" in
  [findings-measurements.md](findings-measurements.md). Notes and instruments are
  inferred from the registers by the extractor, as for any tune.

- The rules were measured in the sibling project `undead-sid-mus`, which runs the
  player as an opaque program. Its `agent_docs/findings.md` owns them. The module was
  its `src/model.rs`, moved here unchanged so that the plugin and the lab get it from
  the dependency they have.
- Where the rules come from: the Enhanced player was run as an opaque program on this
  project's own RSID host (`RsidPlayer`), with hand-made `.MUS` files that each use
  one command, and its register writes were recorded. A rule is what those writes
  show. The player was never disassembled or read, no other player's Sidplayer driver
  was read, and no other SID emulator or player was run. The model was then held to
  the player's writes on the `.MUS` files of a public collection.
- `undead-sid-mus` is not public yet (2026-12-23), so the measurements behind the
  rules cannot be followed from this repository alone. Nothing here builds on it: the
  module is a copy. No player, no third-party `.MUS` file and no trace of one is in
  this repository, and that project's rules keep them out of what it commits.
- Never change a rule here alone. A change is a finding there first, then code here,
  then that project's check of this module against the player. Never read the
  player's code or another player's Sidplayer driver for it.
- A command with no measured rule is `Unmodelled`, never a guess.
- A snapshot per call loses nothing: measured there, no register is written twice in
  a call. A player that turns the registers into writes should write the control
  registers last, as the player does.
- `step(before)` takes what OSC3 and ENV3 read as in the call before, for `SRC` 1 and
  2 only; a host has to run a chip to answer it.
- The tests here are hand-written streams. Conformance against the player is that
  project's, since only it has the player. Never commit a third-party `.MUS` file or
  a trace of one.
- `mus::Player` owns its streams (they are copied in `new`), where the project's copy
  borrowed them: the one change to the moved code, so that a host can hold a player.
- Not built yet: a reader into a `Song` straight from the stream (exact notes and
  settings, where the extractor infers them), the words in any front end, a pair of
  files or a song's length on the site.

## What does not play

Of the 61,157 files in HVSC 85 (scan of 2026-12-20, 12 s each): the 589 BASIC programs
(since 2027-01-02 the BASIC host plays 417 of them and refuses the rest by name, with
an approximate tempo: [research-basic-tunes.md](research-basic-tunes.md)),
and 12 others, each for its own reason: rips whose play address is an interrupt
handler, a main loop or a BRK (Blood'n Guts, Jump, Prob2), a call into the KERNAL
(Floppy Disk Construction Set), code loaded under the I/O area (Elite Squad), and six
undiagnosed. The list is in [findings-measurements.md](findings-measurements.md), "PSID
bank, raster high bit, SHA/SHX/SHY/TAS". Judged not worth a fix each (2026-12-20):
working around a rip's wrong entry point would change how every PSID is driven.

## The stream and the browser ABI

`TuneStream` (`src/stream.rs`) is what plays in real time; `crates/sid-web/src/lib.rs`
exports it as `web_*`, and its module doc is the reference for each export. Added
2026-12-21 for a host page other than this repo's site:

- The header's chip (`Psid::model`) and SID count (`Psid::sids`). `web_load` takes model
  2 for "as the file says" and reports the first chip's model and the count as fields
  nine and ten. `TuneStream::with_models` takes `None` for the header's choice.
- `set_muted`: a muted voice still runs, modulates its neighbour and feeds OSC3 and ENV3.
- `osc3_env3`: the chip at the last sample rendered, behind `Frame::regs`.
- `set_speed`: the tune's code runs faster or slower than the chip, with nothing
  resampled. Machine cycles are mapped to chip cycles in stretches, one per speed set
  (`Stretch`, `chip_cycle`); `tune_seconds` maps the sound's position back. Pitch and
  envelope rates stay, notes get shorter or longer. Away from 100 %: volume-register
  samples change pitch, cycle-exact envelope tricks (hard restarts) can misfire, and the
  tune's own OSC3 and ENV3 reads follow machine time, not the chip heard. Never move the
  chip's clock to change speed: that changes pitch and the filter.
- At 100 % the mapping is the identity and the samples are bit-identical to a stream
  that never had its speed set (tested).
- Measured 2026-12-21 in Node, 128-sample blocks at 48 kHz (budget 2.67 ms): Platform
  Hopping, a heavy RSID, takes 0.14 ms a block at 100 % and 0.43 ms at 800 %, worst
  block 0.83 ms.
- Always add `web_load` text fields at the end, and never change `FRAME_BYTES`: the
  site's script and worklet, and pages outside this repo, read both by position.
- A song (2026-12-29): `web_load` takes input that begins with a brace for a `.sidsong`
  file, writes its chips' part (`SidSong::without_tracks`: a track is an instrument's
  and is not played here) as a `.sid` file with `songsid::write` and loads that, so a song
  plays through the PSID host like any tune and a refusal is the load's error. Input
  that begins with a brace and is not JSON is loaded as a tune. The
  input buffer grew for it (`IN_CAP`; `web_in_cap` says how large, and the page's own
  size check in `openFile` must stay at or under it). The eleventh text field is a line
  for the person: what was done, how many tracks were not played with the first by its
  id and its instrument, and what the reader left out. Measured in Node: a
  song of 6000 calls (220 kB of JSON) loads in about 30 ms; the samples are those of
  the file `song_sid` writes, bit for bit.

## Tunes for two or three SIDs

364 files of HVSC 85 name a second or third chip in the header (`Psid::extra_sids`:
address and model of each). Since 2026-12-21:

- Both hosts send a write to the chip whose 32 bytes it falls in (`machine::ExtraSids`).
  The first chip keeps every other address in `$D400-$D7FF`, mirrors included.
- `play_frame` returns the first chip's writes only, as it always did. The others' come
  from `take_extra_writes`, tagged with the chip. So the harness, `psid_trace`, the
  `.regstream` format see one chip's stream: of such
  a tune the harness and a trace hold the first chip and nothing else. Before, they
  held every chip's writes folded onto one, which was no chip's stream. Never merge
  the lists.
- `TuneStream` and `sid2wav` render a chip model for each and sum them, scaled by
  `chip_mix_gain` (1/sqrt(chips), PROVISIONAL: a machine with two chips has an output
  for each, and no recording of one is in the manifest). `Frame::regs`, `envelopes` and
  `osc3_env3` are the first chip's. `set_muted` takes three bits a chip.
- Each extra chip has its own `Readback` for register reads, made as the chip the header
  names for it (`Psid::extra_read_models`), and gets the host's volume write as the
  first does.
- `C64Bus::read` and `write` are passed by every access of every PSID tune. The check
  for extra chips there is one comparison and a flag (`ExtraSids::any`); measured
  2026-12-21 on Commando, 30 minutes of tune: 512 to 518 ms before, 524 to 528 ms after.
  Never put more than that in front of the single-chip path.
- Checked 2026-12-21: all 364 such files of HVSC 85 render 12 s through `sid2wav`
  with no error and none silent.
- Extraction and song export read every chip: a note has its chip, and the bank is one.
  See "Tunes for several chips" in [plan-song-export.md](plan-song-export.md).
- `Frame::extra_regs` has the other chips' registers; `web_extra_frames_ptr` exports
  them beside the 37-byte frames, which are unchanged. The site draws all chips on one
  roll: the second dashed, the third dotted, cut in tune time.
- Not done: `sidterm` draws the first chip only; the site's filter line and sample lane
  too; stereo.

## PAL and NTSC

`psid::Video` names the machine: clock, raster shape, frame length and the timer latch the
KERNAL leaves. `Psid::video` is NTSC only when the header's flag says NTSC alone; unknown,
"either" and v1 files are PAL.

- `Tune::load`, `PsidPlayer::load` and `RsidPlayer::load` always run a PAL machine. The
  harness (`psid_trace`) compares against PAL recordings, so never make them follow the
  header.
- The extraction follows the header (`Extractor`, `extract`, `extract_song`,
  `recon::original`): a `Song` of an NTSC tune has the NTSC `clock_hz`, a 17,095-cycle
  frame, and note names from that clock. Register values inside its patches (`=HHHH`
  pitch steps, slide and swell steps) are the tune's own, so they are for that clock too.
  `PatchSynth::set_clock` and `recon::replay` play such a song on its clock; a consumer
  that plays it on a PAL chip must scale them (clock ratio) and convert times by
  `clock_hz`. A `.sidpatch` line has no field for the clock: `export_song` writes it as
  a comment.
- Playback follows the header: `TuneStream::new`, and so `sidterm` and the site, and
  `sid2wav`. Each takes an override (`TuneStream::with_video`, `--clock pal|ntsc`, the
  site's machine selector, `web_load`'s fifth argument).
- Always render a tune's writes on a chip built for the same clock
  (`SidRunner::with_clock`, `trace::render_clocked`): the cycles are in the machine's
  clock, and a PAL chip plays NTSC writes 65 cents flat and 3.8 % slow.
- The chip's clock is a construction-time choice like the sample rate. It is not in the
  snapshot and the `ev_*` ABI has no call for it: both stay PAL-only contracts.
- Measured 2026-12-18 on 1,029 HVSC tunes, 10 s each: the 997 not flagged NTSC give
  bit-identical writes and samples to the code before; the 32 flagged NTSC move from 50
  to 59 calls a second (VBI) or follow their timer on the faster clock. Extraction, same
  tunes, 30 s each: patches, songs, MIDI files and replay reports of the 997 are
  identical; of the 32, 31 changed (one has no notes) and their replay still matches
  the tune (median 100 % of pitched voice-frames within 50 cents, as before).
- Not validated against a recording: the SOASC captures are PAL machines. PROVISIONAL:
  the resampler's tables are designed for the PAL clock, so on NTSC their corners sit
  3.8 % higher (see `SidRunner::with_clock`).

## Verification record

- Cross-check against siddump (2026-07-13, per-frame end-state of all 25 registers, 30 s
  each): Commando, Monty, Delta, Cybernoid II, RoboCop 3, Katakis = 0.00% mismatches
  (~37k checks per tune). Ghouls = 1.0%, confined to $15: the siddump CONVERTER's
  quantized cutoff reconstruction, not the player. Wizball diverges broadly as expected:
  siddump calls CIA-speed tunes at frame rate, our player runs the tune's real latched CIA
  period, so ours is the more faithful side.
- Verdict: player verified. siddump's only remaining job is the user-run
  `scripts/verify-player.sh`.
- The harness is self-hosted on `psid_trace`: no trace in the measuring loop comes from
  another tool.

## Live instruments from a tune

`extract` turns a tune's register programs into ranked `.sidpatch` instruments;
`PatchSynth` is a 3-voice mapper that plays them, stepped once per call of the tune's
player (`Song::frame_cycles`; once a frame for most tunes).

- `PatchSynth` plays by the rules of version 1 of the format ("Playing a patch" in
  `docs/sidpatch.md`), whatever it was given: a `patch::Patch` is converted to a
  `bank::Patch` when the synth is built, a bank is taken as it is
  (`PatchSynth::from_bank`). `play::Player` is the same rules with nothing added, and
  `tests/sidpatch_play.rs` holds the two to the same registers. Always change a rule in
  both and in the spec. What `PatchSynth` adds is a performer's: bend, pressure, pedal,
  ties, voice allocation, and the master volume it sets to 15.
- A song has each instrument twice: `Song::patches`, which version 0 of the format
  holds, and `Song::programs`, the same as a `bank::Patch` with what version 0 has no
  place for (`under_the_gate` in `extract.rs`: the envelope written again under the
  gate, the cutoff moved alike from every note-on, and through `in_register_units` a
  vibrato that adds the same register values at every pitch). `Song::played` is what a replay
  plays. Always keep the two lists the same length and order: a note's `patch` indexes
  both.
- `Song::filter` is each chip's filter call by call. An instrument whose cutoff moves
  with the song and not the note is `Filter::Routed` in its program, and
  `recon::replay` then plays the filter from the song (`PatchSynth::set_filter`), ahead
  of the frame's note-ons, since a note-on's last pending write must stay the gate.
  Whose the filter is follows the notes that start: a note tied on under a held one
  starts nothing in `PatchSynth` and so brings no filter. Always keep the replay's
  bookkeeping (`from_song` in `recon::replay`) to what `PatchSynth::start` does.
- A program's `modulator` is read only where the voice before has no gate and no
  waveform: the patch writes that voice's control register 0, which cuts a note still
  in its release (measured, findings 2026-12-22).
- `Song::with_chords_on_notes` moves the chord of an arpeggio from the instrument to
  the note (`SongNote::chord`, pitch kind `chords`): see
  [design-arpeggio-chords.md](design-arpeggio-chords.md). `PatchSynth::set_chord` is
  taken by the next note-on or tie and then is 0 again; the replay clears it after a
  note that only moved the pitch. An instrument holds `CHORDS_MAX` chords of
  `CHORD_STEPS_MAX` steps, the sizes of `sid-instrument`'s program: never change one
  without the other.
- `Song::too_many_notes` says when a song has more notes a second than a player with
  notes and instruments plays (`NOTES_A_SECOND_MAX`, PROVISIONAL): the tune is then
  something else, and `export_song` and `song_check` warn (findings 2026-12-23).
- The format's test vectors are in `crates/sid-player/tests/sidpatch/` (README there),
  run by `tests/sidpatch_vectors.rs` on `play::Player`.

- A patch's pitch program is a table (`PitchProg::Table`): one step a frame from the
  note-on, each cents from the note or a fixed register value, then held, looped or
  ended in a register slide (`TableEnd`). The
  extractor writes nothing else for a pitch that moves; the older `Arp`, `Drum` and
  `Vib` are only read. Why, and what it measures:
  [plan-song-export.md](plan-song-export.md), "After the pitch table".
- One gate can hold several notes. The song has the later ones as `SongNote::tied`.
  `PatchSynth::retune_voice` plays one by moving the pitch only, the pitch program
  running on; `PatchSynth::tie_voice` plays one that has `SongNote::restarts` set, by
  starting its patch's pitch program and nothing else. Never start a tied note with
  `note_on_voice` while its voice still holds the note before it: that restarts the
  envelope and every program.
- A tune that runs its player from its own timer is observed once a call, not once a
  PAL frame (`RsidPlayer::take_irqs`, `Extractor::frame`). Never go back to frames for
  such a tune: the two drift, steps are doubled or lost, and no pitch table repeats.
  Why and the exceptions: [plan-song-export.md](plan-song-export.md), "Calls, not frames".
- A note's programs run on after its gate is cleared, in the extractor (it reads a note
  for `TAIL_FRAMES` after the gate) and in `PatchSynth`. Never stop reading or stepping
  at the gate: a drum is often gated for one frame and plays everything after it.
  [plan-song-export.md](plan-song-export.md), "After the gate".
- Never keep or drop a short note's ending pitch by that note alone. The next note's
  frequency written ahead and an instrument's own last step look the same in one note;
  `cluster` decides from the other notes of the shape.
- A note's sound ends where the tune cut its envelope, not where its release would run
  out: `Patch::cut`. A note gated briefly and cut later lasts until the cut
  (`ends_at_cut`), and its waveform program clears the gate itself. Never drop the
  gate bits of an extracted waveform program: `PatchSynth` reads them.
  [plan-song-export.md](plan-song-export.md), "The envelope cut".
- A note's MIDI number is the nearest note of the tune's own scale (`scale_tuning`),
  and a note that glides in is the pitch it settles on. Never take the first frame's
  pitch as the note without checking it against the scale: a MIDI file drops the
  tuning, so a host plays the error.
- A pitch program is read by the note's age, 0 on the frame of the note-on. Never read
  it by `Slot::frame`, which has already counted that frame: an arpeggio then starts on
  its second step.
- Per-note bend is folded into the pitch programs. Per-note pressure follows a patch
  policy: a filtered patch moves cutoff, a pulse patch moves pulse width. The sustain
  pedal holds gates.
- Frequency, pulse width and cutoff are emitted ON CHANGE, so a sustained steady note
  costs zero writes.
- `PatchSynth::with_voices` restricts the synth to a subset of the three voices;
  allocation and stealing stay inside the subset.
- `$17` (filter routing and resonance) is one byte shared by all voices. A synth that owns
  only some voices is told of other writers' `$17` values through
  `PatchSynth::observe_filter`, and each of its own writes composes its resonance and
  routing with the routing last seen from the others
  (test: `foreign_filter_routing_survives_own_filter_writes`).
- Ring modulation couples ADJACENT voices, so with a ring-modulated patch one voice's
  timbre depends on what the neighbouring voice plays.
- `PatchSynth::frame` allocates, so it is not for an audio thread. The fixed-size player
  of these programs is `sid_instrument::Program`; see
  [architecture-instrument.md](architecture-instrument.md).
