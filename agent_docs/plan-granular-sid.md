# Plan: granular SID

Status: steps 1 to 6 are done (2026-12-26), and of step 7 the browser front end: a
lab page, `docs/grains.html`, with what trying it added on 2026-12-27 (a shared filter, voice masks, pulse width, held arpeggios, notes by their pitch; see step 7 and "Open"). The plugin's front end is in `undead-sid-synth`, which plays a patch's own note as grains and asked for what "Open" lists for it (a note's writes, loop bounds, struck notes). A browser prototype of the controls
exists outside this repository; its sound code is a simplified chip in JavaScript and
is not a reference for anything here.

## The idea

A grain is one whole running SID, branched from a point in a tune. It starts from a
snapshot of the chip at that point (all three oscillators, the envelopes, the noise
register, the filter), follows the tune's own timed writes for its lifetime, and is
then dropped. Many grains branched near one point, each with its own pitch or cutoff
change, overlap under a window. Freezing the point holds a moment of the tune while
the envelopes, filter and modulation go on inside each grain.

It needs no 6502 and no C64 memory: a grain is the captured writes and a chip state.

## Where each part lives

| Part                                             | Where                                              | Why                                                                      |
|--------------------------------------------------|----------------------------------------------------|--------------------------------------------------------------------------|
| one grain: the parity test, an offline renderer  | `crates/sid-core/` tests and `examples/`           | uses the chip's public API only, and strengthens the snapshot's tests     |
| the engine: checkpoints, pool, scheduler, mix    | a new crate here, beside `crates/sid-instrument/`  | as that crate: no dependency but `sid-core`, tested headless              |
| plugin, panel, notes from a keyboard             | `undead-sid-synth`                                 | that repository owns the plugin and the lab                              |
| a browser version                                | `crates/sid-grains-web/`, built to `docs/sid_grains.wasm` | the `ev_*` and `web_*` ABIs are not changed for this                |

Not a new project: it needs no new dependency and no new rule, and a third
repository is one more handover.

## Rules

- Never port the prototype's sound code. Its controls and its display are what to
  carry over.
- Never change the `ev_*` ABI or the snapshot format for this without the user.
- Captured writes and checkpoints of a third-party tune are tune-derived data: never
  committed, never cached inside the repository. Tests use the hand-authored
  fixtures in `crates/sid-core/fixtures/` and the original tunes in `docs/tunes/`.
- Nothing in a grain's sample path or in what decides a register value calls the
  host's libm. The window is a table made once; a pitch change is integer arithmetic
  on the frequency registers (as `bank.rs` does a note's pitch). Random choices come
  from a seeded generator.
- A raw grain is compared before any window, pan or gain.

## What exists to build on

All in `crates/sid-core/src/runner.rs` unless named otherwise (checked 2026-12-26):

- `SidRunner::with_clock`, `enqueue`, `process`: the playback path.
- `advance_to_cycle`: clocks the chip without feeding the resampler, for a chip that
  only takes snapshots.
- `snapshot` and `restore`: chip and cycle. `restore` clears the pending writes and
  KEEPS the receiving runner's resampler history, which flushes within
  `resync_settle_samples`. The format's version is `SNAP_VERSION`; never count on a
  blob's size.
- `reserve_events`: room for queued writes, so that `enqueue` does not allocate on an
  audio thread.
- The test `snapshot_restore_is_bit_exact_after_settle`: the baseline.
- `trace::parse` and `trace::render_clocked` (`trace.rs`): a trace file and the
  uninterrupted render to compare with.
- `sid_player::Tune::play_frame` and `take_extra_writes`: cycle-stamped writes of any
  tune, a `.MUS` file included, a list for each chip. Capture from here, not from a
  trace file, once past the first test.

## Capture

Kept for a capture: the writes in order (never changed afterwards), the clock in Hz,
the chip model, the total cycles, the render options. The clock is the tune's own,
PAL or NTSC, through capture and replay; the output rate is separate.

A checkpoint holds:

- the absolute cycle `C` and the bytes of `snapshot()`,
- the index of the first write with `cycle >= C`; writes on one cycle keep their order,
- the 25 writable registers as they stand just before `C`, for the edits.

Made on a runner of its own: enqueue, `advance_to_cycle(C)`, snapshot. At that point
every cycle below `C` has run and every write at `C` is still pending. Checkpoint `k`
is at `floor(k * clock_hz / rate)`, so that rounding does not add up. The prototype's
spacing is 5 ms.

## One unmodified grain

`S` is the first output sample wanted, `N` the grain's length in samples, `R` the
output rate, all from zero. Integer arithmetic with wide intermediates.

```text
K = resync_settle_samples(R)
P = the latest checkpoint with floor(P.cycle * R / clock_hz) <= S - K

if S < K or there is no such P
    a fresh runner from cycle zero, set up as the reference was
    first_sample = 0, first_write = 0
else
    restore P into a runner of the same clock, model and options
    first_sample = floor(P.cycle * R / clock_hz), first_write = P.next_write

enqueue the writes from first_write, in order, at their own cycles
process and discard S - first_sample samples
process N samples: the raw grain
```

Test `S < K` before subtracting. The discarded samples go through `process`, never
`advance_to_cycle`, which leaves the resampler out.

The raw grain must equal `reference[S .. S + N]` from its first sample.

## Edits at the branch

Applied at the branch cycle, after the unmodified history up to it, and also when
the tune never writes those registers again. Each grain keeps the unmodified values,
so that a repeated write does not shift twice.

- Pitch: each voice's 16-bit frequency scaled, rounded, saturated, in integers. The
  event clock is not changed. Recomputed from the unmodified pair when either byte is
  written. Left out altogether at unity.
- Cutoff: a change in cents through the chip model's own cutoff curve, clamped to
  the 11-bit code (`Capture::cutoff_shifted` in `crates/sid-grains/`: the curve as a
  table, the nearest value on it).
- Pulse width: an offset added to each voice's 12-bit width, kept between
  `PULSE_LOW` and `PULSE_HIGH` unless the tune's own is outside. Recomputed from
  the unmodified pair when either byte is written.
- Bypass, under the shared filter: the routing and mode bits cleared (`Slot::bypassed`),
  again whenever the tune writes either register (`Slot::enqueue_bypass`). At the
  branch the two writes are held (`SidRunner::write_held`, `Sid::write_held`): the
  coupling state is moved by the change of the resting level, so the routed voices'
  DC leaving the filter makes no step under each grain's attack. Always make a write
  the engine invents to `$17` or `$18` this way; never one the tune makes. Measured
  2027-01-02 (findings-measurements.md, "A grain's bypass without its step"). What is
  left on both chips is the sounding voice's own offset from its voice zero, 6 to 15 dB
  over an unrouted grain in 5 to 40 Hz on the traces measured (the same file, "The
  8580 voice zero under a grain's bypass"); not corrected.
- Held arpeggios and an anchored voice: frequency writes of the tune left out
  (`Capture::in_arpeggio`, `Slot::near_anchor`). What passes is written as both bytes
  from the unmodified pair: the chip may have missed the other.
- Voices left out of a grain's mix are not a register edit: `SidRunner::set_muted`
  at the branch, cleared before the next grain's history is restored.
- Window: Hann, from a table, with its own attack. Then pan, sum with headroom, and
  the shared filter if it is on.

The page's settings beyond the prototype's are listed under step 7; each is off by
default, and the engine's output with all of them off is what it was before them.

Left out of the engine: the prototype's "Reset" (a fresh chip started from the
register image). It is what `crates/sid-instrument/` already does, and is a contrast
for a demonstration only.

At the end of a capture a grain is shortened and windowed again; the scan cursor
wraps on its own. Never wrap the writes inside a grain.

## Controls

The source plays at its own speed; the cursor scans slower; freeze holds the cursor
while grains go on starting; scatter is a time radius around the cursor, and zero
picks one start exactly. Settings are taken when a grain starts.

The prototype's presets, as starting points and not as measured choices:

| Preset       | Start (ms) | Frozen | Length (ms) | Grains/s | Scatter (ms) | Pitch (semitones) | Detune (cents) | Cutoff (semitones) |
|--------------|------------|--------|-------------|----------|--------------|-------------------|----------------|--------------------|
| Amber haze   | 1600       | no     | 360         | 24       | 240          | 0                 | 24             | 0                  |
| Frozen glass | 2310       | yes    | 520         | 26       | 65           | 12                | 9              | 7                  |
| Bit rain     | 1200       | no     | 65          | 38       | 1000         | 7                 | 700            | 10                 |
| Low orbit    | 3350       | no     | 590         | 18       | 400          | -12               | 14             | -9                 |
| Single grain | 1300       | yes    | 240         | 2        | 0            | 0                 | 0              | 0                  |

Its top setting, 48 grains a second of 0.6 s each, is about 29 chips running at once.

## Steps

1. Cost. Done 2026-12-26 ("What chips running at once cost" and, after the core was
   made faster the same day, "The core's cost for each cycle" in
   [findings-measurements.md](findings-measurements.md); the `runner_cost` example):
   with the filter in use a chip is 1.1 to 1.4 % of real time on one core natively
   and 1.5 to 1.8 % in wasm, the same for each chip up to 32. What follows from it:
   - It plays live, within a limit: 8 chips at once are about 11 % of a core
     natively and 13 % in wasm, 16 about 22 % and 26 %.
   - The prototype's top setting (about 29 chips) is about 39 % of a core natively
     and 48 % in wasm: possible on a core of its own, too much for an audio thread
     that shares one, so it is refused, thinned, or rendered ahead there.
   - Open: a limit on chips at once, set from these figures (inferred as sensible:
     20 natively, 12 in a browser), or the grains shared out over threads. Chips do
     not depend on each other, so threads would not change a sample as long as the
     mix adds them in a fixed order; inferred, and the plugin's host decides what
     threads it may have.
2. One grain, offline. Done 2026-12-26: `crates/sid-core/tests/one_grain.rs`, with
   the capture, the checkpoints and the grain of the two sections above in
   `tests/grain/mod.rs`, which the example `render_grain` uses too. On the fixture
   `grain.regstream` (a held pulse with a moving width, a saw under a cutoff sweep,
   noise hits, a release tail) a grain is the whole render's stretch bit for bit
   from its first sample: both chip models, both clocks, 44.1 and 48 kHz, the noise
   floor on and off, from cycle zero, either side of the first checkpoint that can
   be used, either side of a checkpoint, and at the end. Two writes to one register
   on a checkpoint's cycle are replayed in order. A grain given no settle starts
   wrong and is right after `resync_settle_samples`. That module allocates for each
   grain and queues every later write; the engine of step 5 does neither.
3. Independent grains and the pitch edit. Done 2026-12-26:
   `crates/sid-core/tests/branched_grains.rs`, the edit in `tests/grain/mod.rs`
   (`Edit`, `Capture::begin`, `Capture::edited`); `render_grain --pitch`.
   - A grain branches at the first cycle of its first sample
     (`Capture::branch_cycle`), not at its checkpoint: what it sounds like does not
     depend on where the checkpoints fall.
   - The pitch is a ratio in 16.16 fixed point; turning semitones and cents into it
     is the engine's, from a table.
   - A transposed grain is, bit for bit, the stretch of the whole render of the
     trace edited from the branch cycle on (both models, both clocks, 44.1 and
     48 kHz), and the history before it is the tune's.
   - Two grains from one checkpoint, taken in turns a block at a time, one
     transposed: the other is still the reference.
   - A runner that last played loud unrelated sound and had writes queued gives the
     same grain as a new one.
   - Found: a grain with less than the settle before it (the first
     `resync_settle_samples` of a capture) needs an empty resampler history, and a
     restore keeps the history. The module makes a new runner there. The engine
     must not allocate, so step 5 needs a way to empty a runner's history: an
     addition to `SidRunner`, not to the snapshot or the `ev_*` ABI. Open until then.
   - Not built: the cutoff edit.
4. The start of a grain. Measured 2026-12-26: the settle is 31 samples at 48 kHz and
   52 at 44.1 kHz, and a restore about 100 ns, so the exact start of "One unmodified grain"
   costs under 1 ms of chip time plus the way from the checkpoint. Keep the exact
   start for every grain; starting without it under the window is not worth a second
   code path. `resync_settle_samples` reckons on the PAL clock; its figure holds on
   an NTSC runner (step 2's test), where the same cycles take fewer samples.
5. The engine crate. Done 2026-12-26: `crates/sid-grains/` (`Capture`, `Engine`,
   `Settings`, `GrainView`), its tests, and the example `render_grains` with the
   presets above.
   - `Capture::new` runs the tune once and takes the checkpoints: off the audio
     thread. `Engine::process` allocates nothing (a counting allocator in
     `tests/no_alloc.rs`) and takes no snapshot.
   - A grain starts on the output sample it is due: a 16.16 accumulator of the
     density, the cursor in 48.16. One seed gives one output whatever the block
     size (`tests/engine.rs`).
   - A grain is fed the tune's writes a chunk ahead, with its edit on those from
     its branch on; its sound before the window is bit for bit the whole render of
     the tune so edited (the crate's own test, both models, both clocks, both
     rates).
   - The cutoff edit is built. `FilterParams::cutoff_hz` is public and free of
     libm, so the capture keeps the model's curve as a table and a grain's cutoff
     is the register value nearest the wanted Hz on it. It reckons on the model's
     default parameters, not on a fitted set.
   - Cents become ratios, and the window a Hann, from tables made without libm
     (`Tuning`, `window_table`).
   - `SidRunner::clear_history` was added for the grain with no room to settle
     (step 3's finding): a restore of checkpoint zero, then an empty history. An
     addition to the runner; the snapshot and the `ev_*` ABI are as they were.
   - The pan is full on both sides in the middle and falls away on one side;
     PROVISIONAL, a choice of taste for a front end to revisit, as is the level
     (nothing normalises the sum of overlapping grains).
   - Measured with `render_grains` on the fixture, 6581, 48 kHz, 10 s, Intel Core
     Ultra X7 358H: the presets take 0.7 to 18 % of real time (frozen-glass, 14
     chips at once, 18 %), no grain dropped with 32 chips. The longest block of 128
     samples is about that of the chips sounding then (424 to 583 us with 9 to 14
     of them); one run read 3.8 ms once, which the machine's scheduler explains
     better than the engine does (inferred, not chased).
   - Known limit: more than `QUEUE` writes of a tune inside one `CHUNK` of samples
     make a runner's queue grow, which allocates once.
6. Capture from `Tune`, a chip at a time. Done 2026-12-26:
   `sid_player::capture::tune_writes` gives a list of writes for each chip of any
   tune (a `.MUS` file included) with the volume its host starts on, and
   `Capture::settled` starts the chip settled on that volume, as `TuneStream` does.
   `sid-grains` still depends on `sid-core` alone: the caller joins the two.
7. Front ends: the plugin in `undead-sid-synth`, the browser crate here. Each gets
   the real start times, cycle, lifetime and grain of what sounds, for its display.
   - The browser one is done 2026-12-26 as a lab page for trying settings:
     `docs/grains.html`, `grains.js`, `grains-worklet.js` over
     `crates/sid-grains-web/` (`gr_*` exports, PROVISIONAL as an ABI: it serves the
     one page). The page is linked from the front page's navigation since 2026-12-26
     (the user's call) and still asks not to be indexed.
   - The capture runs in `gr_load`, on the audio thread, while nothing plays:
     about 12 ms for each second of tune in Node 26 on the Intel machine (60 s in
     0.7 s, 600 s in 6.7 s and 51 MB), before the peaks were added; with them
     headless Chrome read 0.9 to 1.4 s for 60 s. The page's default is 60 s. Splitting it
     over calls is not built.
   - Each side of the stereo sum goes through one C64 output path after the mix,
     not one for each grain (the open question below, taken the cheap way here).
   - Cost, the page's wasm in Node 26, 8580, 48 kHz: 9 grains at once 12.6 % of
     real time, 14 grains 19.5 %, 29 grains 41 %. In headless Chrome the worklet's
     own reading was higher (9 grains 47 % in the first seconds after a load,
     35 grains 75 % later): inferred to be the wasm compiler's first tier and the
     software-drawn picture sharing the machine, not measured on a real audio
     device.
   - The level follows the overlap by default (the level over the square root of
     grains a second times the length); computed with the controls, not in the sound.
   - Notes (2026-12-26): `Engine::set_gated`, `note_on`, `note_off`. With the gate
     on, grains start for held notes only: a stream for each of up to `NOTES` at
     the settings' density, the first grain on the next sample, the note's cents
     added to the settings' pitch and its level times theirs. A note let go starts
     no more; the grains that sound are its release. The page plays them from two
     rows of the computer's keys, keys drawn on the page, and a MIDI keyboard where
     the browser gives one (middle C the tune's own pitch, velocity the level).
   - An instrument as the source (2026-12-26): `sid_player::capture::instrument_writes`
     plays one note of an extracted instrument alone through the format's reference
     player (`play::Player`), held and let go, as a list of writes; the page lists
     the tune's instruments (`gr_instruments`, the extraction run on first use: tens
     of milliseconds for a minute of tune) and captures the one picked in place of
     the tune (`gr_load_instrument`). An instrument that only routes its voice gets
     the filter the tune had when it first played it. Seen on the demo tunes and
     three others: most instruments sound for a fraction of a second and are then
     silent under the held gate (drums, plucks, programs that end the note
     themselves). So the capture of an instrument is cut where its sound ends
     (`sounding_cycles` in `crates/sid-grains-web/`, from the peaks), and a preset
     on it starts near its beginning.
   - The picture (2026-12-26): `Capture::with_peaks` keeps the capture's sound as
     pairs of lowest and highest sample (the run then feeds the resampler, about a
     fifth longer, and a checkpoint sits on a sample's first cycle), and
     `Engine::shape` a grain's own sound so far in `SHAPE` stretches. The page
     draws each grain as its window with its waveform inside, tied to where in the
     capture it started. The capture above it is a piano roll of the three voices
     from the checkpoints' registers (`gr_overview`, for the stretch shown,
     zoomable): the user chose it over the capture's waveform, which was tried.
     The peaks now set the scale of the grains' waveforms and where an
     instrument's capture ends. The roll shows four seconds and follows the cursor
     (the wheel zooms, a double click shows all). The grains sit in as many rows
     as overlap, a grain's row its number's, and run on by the clock between the
     worklet's reports: all in one place with full outlines they were crowded and
     moved in steps.
   - Later the same day, from trying it: a live trace inside each grain
     (`Engine::scope`, its last `SCOPE` samples before the window, drawn from a
     rising crossing so that a steady tone stands still), because the kept peaks
     never change once drawn; grains that ended fade out to the left, and a
     grain's window fades to the right of the line; a grain's place and size come
     from its number, not from rows. `Settings::attack`: the share of a grain its
     window rises for, a half the Hann window. Asked for because a note from the
     keys always came in slowly under the even window.
   - Then withdrawn on the page, the user's call: the windows, waveforms and
     traces were too much. The grains are bars again in a closer view round the
     cursor (where each started, how far it has played), under the piano roll.
     `Engine::shape` and `Engine::scope` stay in the engine, tested and unused by
     the page; the worklet no longer sends them.
   - The two small waveforms (2026-12-26): the capture's own under the roll, from
     `gr_peaks`, in the roll's time view; and under the grains the last seconds of
     what comes out, the lowest and highest sample of each block as the worklet
     copied it out (a display reading, no DSP). Both are drawn in columns fixed to
     the sound, not to the screen: columns cut on the screen shimmered as the
     picture moved.
   - The roll moves only when the cursor would leave it (a frozen cursor may sit
     anywhere, a scanning one is kept out of the last part); a preset changes the
     settings and leaves the cursor where it is. Since 2026-12-27 a drag in the
     roll moves the roll, a click puts the cursor there and a drag with shift
     held drags the cursor; a roll dragged off the cursor stays until the cursor
     is moved, the wheel is turned or the roll is dragged back over it.
   - The file last opened is kept in the browser's local storage with its subsong
     and captured again on a reload, not played: a browser gives no sound before a
     click. The Play button follows the audio context's real state for the same
     reason.
   - `Settings::jitter` (2026-12-26): how uneven the gaps between grains are, the
     share of the even gap each may differ by, drawn from a generator of its own so
     that the grains' other draws are the same with and without it. Why: grains
     from one frozen place at even gaps repeat exactly, and the output takes a
     pitch at the density. The mean density is kept. PROVISIONAL as a default
     (0 in the engine, 35 % on the page).
   - Keys over an instrument play real notes (2026-12-26): the page knows the note
     the instrument was captured at (`gr_instruments`), so a key is that many
     cents from it, Q middle C, a MIDI note itself. Over a tune a key stayed an
     interval until 2026-12-27 (`Engine::note_on_at`, below): a tune has no one root. Why notes from keys still sound out of tune
     over a tune: all three voices move together, the scatter and the scan mix the
     tune's own notes, detune adds to each grain, and the cutoff does not follow.
   - Found in a review of the page and its wasm (2026-12-26) and fixed: a file
     longer than the wasm's input buffer was written past it (`gr_in_cap` is the
     bound, checked by the worklet); with notes from keys on, the digits could not
     be typed into the page's number fields; a click among the grain bars moved
     the cursor by the roll's time scale; a capture that failed after a reload
     left the next one silent. Not fixed, known: the worklet's text reader takes
     no character outside the basic plane (a tune's text has none), and
     `gr_grains` still filled the shapes and scopes the page no longer draws
     (taken out 2026-12-27).
   - For a fuller sound (2026-12-26; the user found the result often choppy):
     `Settings::seek_sound`, a grain that would start in the tune's silence starts
     where the tune sounds nearest, within the scatter (`Capture::sounding_from`
     over the peaks: sound is a swing over `LOUD_STRETCHES` stretches above
     `LOUD_SHARE` of the capture's, both PROVISIONAL). The page has
     it, and two presets made for it ("Full pad", "Deep pad": long grains,
     an overlap of 7 to 8, uneven, wide). Layers, pitch changes a grain took one
     of (an octave under or over, a fifth), were built with it and removed on
     2026-12-27 at the user's word. Inferred, not measured, as the
     causes of the choppiness: grains cut from the gaps between a tune's notes;
     an overlap under about 4; grains dropped at the limit when several notes are
     held, each a stream of its own. A grain that starts in sound can still run
     into a gap: only its start is moved.
   - For the chip's character in the cloud (2026-12-27, from a proposal the user
     brought; its own figures were measured outside this repository and are not
     repeated here). Three things, all off by default, and with them off the
     output is what it was, bit for bit:
     - A shared filter, `Settings::bus` (`Bus`): one `sid_core::filter::Filter`
       for each output side after the mix, in `Engine::shared_filter`. With it on
       a grain's edit has `bypass`: its routing and mode bits are cleared from its
       first sample on (voice 3's off bit too if that voice was routed, or it
       would vanish), so every voice of every grain meets in the one filter.
       Cutoff, resonance and mode are set by hand or follow the tune's registers
       at the cursor (`Capture::registers_near`, the cutoff moved by
       `Settings::cutoff_cents`; where the tune has no mode on, the mix passes).
       The filter is clocked `OVERSAMPLE` times a sample with the input held and
       the last output taken. `drive` scales the input and is undone after.
       PROVISIONAL: `OVERSAMPLE`, `BUS_LIMIT`, and any drive above 1, which is
       outside what the filter was fitted on. Unlike the other settings the bus
       is in force at once; a grain in flight keeps the routing it started with.
     - Voice masks, `Settings::voices`: a grain plays one or two of the three
       voices, the others left out by `SidRunner::set_muted` from its first
       sample (`left_out`: a voice with gate and waveform is kept first).
     - Pulse width, `Settings::pulse_offset` and `pulse_scatter`: added to every
       voice's width in the registers, kept between `PULSE_LOW` and `PULSE_HIGH`
       unless the tune's own is outside.
     - Held arpeggios, `Settings::hold_pitch` (the user: tunes with many
       arpeggios give choppy clouds): a grain leaves a voice's frequency writes
       out while that voice plays an arpeggio, so each grain has one note of
       the chord. Where a voice arpeggiates is found at capture (`arpeggios`:
       `ARP_JUMPS` jumps of two semitones or more, each within a `ARP_GAPS`th of
       a second of the last; PROVISIONAL, reasoned and not measured on tunes).
       The first build held every voice for the whole grain and gave long
       beeps; withdrawn the same day. Known: an arpeggio that runs on through
       a change of chord is one stretch, so a grain keeps the old chord's note
       through it; a drum's pitch sweep can count as an arpeggio. Inferred, not
       measured, as the cause of the choppiness: every grain steps its pitch
       each frame, and the grains are out of step with each other.
     - Notes by their pitch over a whole tune, `Engine::note_on_at` (the user:
       keys over a tune sounded out of tune, since a key was an interval and
       moved the tune's chord as a block): each grain of such a note has one
       voice, its pitch edit the ratio that takes the voice's frequency register
       at the grain's start to the note's, and the voice is anchored: the tune's
       later writes to it pass within a semitone of the start (a vibrato) and
       are left out beyond (`Slot::near_anchor`; PROVISIONAL). The page sends
       these over a tune while "one voice on the note" is ticked (the default; without it a key
       is an interval as before), and intervals from the root over an instrument. Measured
       2026-12-27 over instruments of the two demo tunes: the interval path is
       within 8 cents at -12 to +12 semitones, so the engine's transposition was
       not the cause.
     The draws for voices and pulse come from a generator of their own
     (`change_seed`). Tested: pulse and bypass in the crate's parity test, the
     voices against a plain runner, the filter finite at every corner of its
     registers on both models. Not measured: the cost, and whether it sounds
     like one chip; both for the user's ear and `runner_cost`. Known: on a 6581
     a change of routing moves a DC level, so a grain with a short attack under
     the shared filter can thump. Not built from the proposal: interval sets
     (the layers removed the same day), per-voice pitch, waveform swaps, ring
     and sync, envelope edits, lineage.
   - Fixed on the page 2026-12-27: the drawn keyboard showed with "notes from
     keys" off (a `display` rule over the `hidden` attribute), and its white keys
     had gaps (every key took a slot of the row; the black ones now lie over the
     joins).
   - Silence looked for (2026-12-26): frozen at 78 places in each of four tunes
     under each preset, the page's wasm in Node gave sound at every one (the
     grains' peak 0.2 to 0.9 of the capture's there). What is silent by design: a
     cursor at the very end of a capture (a grain has no length left), notes from
     keys with none held, and an instrument after its sound has ended.
   - Leftovers done 2026-12-27 at the user's word: the sliders, boxes and lists
     are kept in the browser between visits (`keepSettings` in `docs/grains.js`);
     `gr_grains` no longer fills shapes and scopes, and `gr_shapes_ptr` and
     `gr_scopes_ptr` are gone (the engine still keeps both for each grain,
     `Engine::shape` and `scope`, with their tests); the page is no longer
     `noindex`; `render_grains` takes the settings of that day.
   - Not built for the page: a `.STR` file beside a `.MUS`, a choice of the instrument's note other than the one the tune
     first plays (the wasm takes it; the page sends none).

## Open

- Notes from a keyboard are in the engine and the lab page (step 7). Open for the
  plugin: what a note's start and release should be beyond grains starting and
  stopping (an envelope over the note's grains, a cursor of its own for each note).
- Whether a grain needs the whole C64 output path each, or the grains can share one
  after the mix. Sharing is not what the chip does and would fail the parity test;
  it is a question of cost only, for after step 1.
- Tunes that play samples through the volume register: work fine (the user, by ear
  on the lab page, 2026-12-27). Not measured.
- The shared filter, voice masks, pulse width, held arpeggios and notes by their
  pitch (step 7, 2026-12-27) are built and tested but not judged by ear, and their
  constants are PROVISIONAL. Decided by the user 2026-12-27: the shared filter is the page's default,
  set by hand ("shared, set here"; the engine's own default stays off, so that its
  tests and the parity of a plain grain hold). Its cost, measured 2026-12-27 with
  `render_grains` on the fixture, 48 kHz, 10 s, the machine of step 5's figures, as
  shares of real time without and with it: amber-haze (9 grains at once) 8580 7.7
  and 6.6 %, 6581 10.6 and 8.7 %; frozen-glass (14 at once) 8580 10.5 and 10.7 %,
  6581 18.1 and 14.6 %. So it costs nothing to speak of, and saves on the 6581: a
  bypassed grain runs no filter of its own. One run each; the figures move by a
  point or so between runs. Open: the arpeggio thresholds
  against real tunes; which of them the plugin takes.
- A position for each note, `Engine::note_position` (2026-12-27, asked for from
  the plugin's side): where a held note's grains start, in capture samples from
  the cursor, so that two notes read two places or a new note starts elsewhere
  while another plays its tail. A call of its own, kept when a note is held again
  in place, zero for a new note, clamped into the capture as a scattered start is.
  In the engine only: the lab page and `gr_*` do not use it.
- For grains in the plugin (asked for from the plugin's side, 2026-12-27; neither is
  used by the lab page here or by `gr_*`):
  - `sid_instrument::note_writes`: one note of a `Patch` as the writes an
    `Instrument` sends its chip, for a `Capture` made from a patch with no tune and
    no `Song`. They depend on the whole patch, the gate timing (`set_tight`), the
    sample rate, the note and its chord; not on the output level, and the pitch
    bend is at rest.
  - `Settings::bounds`: the stretch of the capture the cursor loops in, and that
    grains start in after the scatter and a note's position. One note of an
    instrument is mostly silence after its sound, and a scan over the whole of it
    is mostly silent. A grain's start is held, not its end: a grain plays the
    capture at the capture's own speed whatever its pitch, so it ends `length`
    samples after its start, and a caller that wants whole grains inside gives
    bounds that end that much earlier.
  - For struck and plucked notes (asked for 2026-12-27, the same day, after the
    plugin played its patches as grains: a held key that keeps starting grains
    makes a pluck a roll of plucks). All four are `Settings` fields, off by
    default, PROVISIONAL and not judged by ear: `burst` (a held note is that many
    grains and then nothing; held again, in place or not, it is struck again; let
    go before they have all started it still starts the rest, and keeps its place
    of the `NOTES` until then),
    `strum` (the samples a burst's starts are laid over, even steps made uneven
    by the jitter; the density has no part in a burst), `release` (the share of a
    grain its window falls for; less than the attack leaves gives a flat top, so
    a grain as long as a note is the note as captured) and `damp` (a note let go
    fades its grains out over so many samples and frees their chips, and what its
    burst had left is not started). A grain
    knows the note it was started for (`Slot::owner`). A burst of one grain with
    a flat top is the captured note played back at a chip each; what grains add
    is two or three a few cents apart.
  - For width (asked for 2026-12-28; before it a grain had one drawn place and
    nothing else). Three settings, off by default, PROVISIONAL and not judged by
    ear: `Settings::twin_cents` (a grain is two chips started on one sample of the
    tune, one on the left side alone and one on the right, the cents between them:
    two oscillators that drift, which only an engine of whole chips can do; each
    counts as a grain for the limit, the count and the views, so a cloud of twins
    has half the grains for the same cost, and with one chip free the grain is
    one chip), `Settings::place` (what a grain's place follows inside the spread:
    a draw as before, the voices it plays, or its note) and `Bus::split_cents`
    (the shared filter's right cutoff over its left). The three draws of a grain
    are made as before whatever the place, so a seed gives the starts it gave.
    Considered and left out: a delay of one side of a grain (it combs when the
    sides are summed) and a width control on the sum (a front end's). On the page:
    "twin grains", "place" and "shared cutoff, apart"; `gr_wide` in the ABI.
  - The following shared filter read the tune's registers at the start of each
    chunk, and a chunk ended where the caller's block did, so its output could
    depend on the block size. Found from the code, 2026-12-27, when asked whether
    one seed still gives one output; not shown on a tune. It now reads them every
    `CHUNK` samples counted from the engine's start (`Engine::phase`).
  - Reported from the plugin's lab, not looked into here: `Capture::peaks` reads a
    pulse swept to full width as loud (a needle once a period, as tall as the wave
    and not heard), so `Settings::seek_sound` can take silence of that kind for
    sound.
- Whether a grain needs an output path of its own: asked 2026-12-27, the user left
  it open.
- The user stopped the lab page's work here on 2026-12-27. The plugin's front end is
  the plugin repository's to plan; it has asked for the two additions above.
