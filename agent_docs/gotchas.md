# Gotchas

Non-obvious traps in the SID crates and the harness, with the symptom that reveals each.

- **Never treat a CIA-speed tune's play rate as a load-time constant.** Players program
  the CIA timer from the PLAY routine, not only from init (Galway's engines run at
  200-250 Hz this way). The PSID player once read the latch a single time after init, so
  every Wizball subsong ran at the 60 Hz default: audibly 3x slow, and every pairing and
  measurement made against the recordings was void. `play_frame` re-samples the latch after
  every call; anything consuming the player loops on `machine_time()`, never on a frame
  count derived from the initial rate.

- **A PSID rip may never set the volume.** A rip holds the music routine; in the original
  program other code wrote `$D418`. Galway's Parallax never touches `$15`-`$18` and rendered
  as pure silence (peak 0.000) while its SOASC recording is audible. The PSID host
  therefore writes `PSID_DEFAULT_VOLUME` before init, as the first recorded write; a true
  RSID gets no such write. Inferred from the recording, not from a spec: the capture rig
  must do the same. Consequences: every PSID trace gained one leading write, so traces
  cached in `.soasc/harness/` before this are one write short, and `verify-player.sh` may
  show a `$18` state difference against siddump on tunes that never write it (unchecked).
  Symptom to remember: a tune with normal gate and frequency writes and zero output.

- **Only a tune that routes nearly everything through the filter shows the filter's
  stopband.** With partial routing the unfiltered voices cover everything above the
  cutoff, so a per-setting fit (`soasc_compare --tf`) reads a clean, low cutoff and any
  test for level dependence comes back empty. The 6581's signal-dependent cutoff was
  declared "not found" this way on Noisy Pillars and Cybernoid II, and Delta's recording
  was filed as a suspect reference for a day, when Delta (85-100% routed) was the one
  tune showing it. Check the "% of source power" column before trusting a null result.

- **Never score a `_PSID` conversion against the recording of its original without
  checking that it plays the same thing.** Four of the five in the manifest have the
  sample playback stripped and score 7-16 dB, which reads as a model fault. They are
  `deferred` in `scripts/soasc-manifest.tsv` and the harness skips deferred rows unless
  `FORCE=1`.

- **Always key a derived-data cache on everything that selects its content.** Two separate
  caches in `scripts/soasc-harness.sh` each silently served the wrong tune: the trace cache
  lacked the subsong (a subsong-0 trace impersonated Ghouls' subsong 1), and the decoded-wav
  cache lacked the recording T-number (a 6.2 s jingle recording impersonated the 3.5 min
  main theme, making every subsong "mismatch"). Symptom in both cases: measurements that
  contradict the ears and resist every model-side fix. Before arguing about pairing, check
  the reference's LENGTH and activity, and suspect the cache key. The caches live in
  `.soasc/harness/`; a trace cached before a player change is stale, delete it.

- **A sid-core change that touches runner state invalidates every consumer's snapshot.**
  A consumer that compiles the crate twice (native reference chip, wasm kernel) ships
  snapshots between the two builds. Symptom of a mismatch: the instrument goes silent, because the kernel rejects the snapshot on restore and waits for a usable one
  forever. After changing `snap.rs` or what `SidRunner::snapshot`/`restore` carry, rebuild the wasm
  (`./scripts/build-sid-wasm.sh`) and every native consumer together.

- **Read the "Measuring stick" sections of [findings-measurements.md](findings-measurements.md) before comparing two harness numbers.** The
  acceptance ratios were re-based when three harness defects were fixed (same-window cross
  pair, gain-matched mask, frame-rate buzz notch), and again when the model was given the
  recording's noise floor. A ratio recorded under one stick is not comparable with one
  under another; `STICK=v1`/`STICK=v2` reproduce the old ones.

- **The WAV writer's clamp is not the chip.** The resonant filter can exceed full scale.
  `render_trace` and `sid2wav` peak-normalize when the output would clip; a harness or test
  that clamps instead measures clipping distortion the chip does not have.

- **SOASC recordings carry the capture chain.** MP3 coding, the C64 board output path, and
  the capture machines' frame-rate buzz are all in the reference. Compare through
  `analog::OutputPath` and the band-log metric, never by raw waveform distance, and treat a
  low-band residual as buzz until the debuzzed measurement says otherwise.

- **Never read `AudioContext.outputLatency` in Firefox.** It can hang the page for good
  while a tune plays. Measured 2026-12-16 in undead-sid-synth (Firefox 161, Linux):
  `docs/player.js` read it for every drawn frame and hung in 5 of 5 runs within ten
  rounds; without it 50 rounds finished. `outputDelay` in `player.js` assumes a value
  there and asks other browsers once a second. The place inside Firefox was not traced.
  Never keep the first value either: Chrome starts at 0 and takes most of a second to
  reach the real one, so it is asked for every frame in the first two seconds.

- **`SidRunner::advance_to_cycle` desynchronizes a runner that then renders.** It moves the
  cycle count but not the sample position, so the next `process` clocks one cycle per
  sample until the position catches up: slow motion, heard as silence and a late first
  note. It is for the snapshot-and-restore path. To skip time before rendering, `process`
  into a scratch buffer and discard it, as `sid-instrument` does at construction.

- **A decaying state in the sample path ends up subnormal and stays there.** When its
  input stops, an integrator or one-pole decays toward zero, rounding keeps it from ever
  arriving, and every later cycle does arithmetic on subnormal numbers, which costs many
  times more. Measured 2026-12-18: 4 to 10 times the render cost from the first filtered
  note that died away, on at least a tenth of sampled HVSC tunes. The filter clears its
  integrators below `TINY` (`filter.rs`), the chip skips an idle filter and stops the
  output coupling at `AC_FLOOR` (`chip.rs`); output compared bit-identical on 1,026
  tunes, both models. Always give a new recursive state in the per-cycle path the same
  treatment. Not treated: about a second of slower resampling right after volume 0,
  while the f32 tail passes through its own subnormal range.

- **A chip rule fitted to one tune can be standing in for another fault.** The test bit
  drained the envelope in the model from 2026-07-13, fitted to RoboCop 3 under stick v1.
  Five months later it made Rawsynth silent, and without it all 15 tunes that hold the
  bit scored the same or better, RoboCop 3 included. Before keeping a rule that nothing
  in the die literature supports, rescore its tune under the current stick and model, and
  look for a tune that uses the same register in another way.

- **A trace of a multi-SID tune cached before 2026-12-21 holds every chip's writes
  folded onto one.** `psid_trace` now writes the first chip's alone. Delete such a
  trace in `.soasc/harness/` before measuring with it; none is in the manifest today.

- **A silent RSID tune is usually waiting, not broken.** It sits in a loop on a register
  the machine did not model: the time-of-day clock (Platform Hopping), `$D011` bit 7, a
  timer value. Sample `RsidPlayer::cpu_state()` after each frame and `peek` the bytes
  at the program counter: the loop is there. A scan that counts writes over 12 s finds
  these tunes; a scan that looks only at errors does not.

- **A recording can run at another pace than our render of the same file.**
  Great_Compactor_Sampler's first section is 5.4 s shorter on both chips' recordings
  (2026-12-28, cause not looked for), and the harness's one lag for the whole tune then
  aligns nothing. Compare the two envelopes second by second before reading a ratio,
  and align section by section. A lag of several seconds in the harness output (Dumi:
  13 s) is the same warning.

- **The file in a SOASC release is not always the file in the local HVSC.** A scan of
  HVSC 85 found `$51` held through My_Lovely_Tune; release 049's file of that name does
  not gate it in its first 30 s. Trace the file in `.soasc/SID/` before concluding
  anything from its recording.

- **"Time with the gate on under a waveform" is not time the waveform is heard.** Ben
  was picked for noise + pulse and has none before 48 s, and then with the gate off.
  Read the trace of the scored window.

- **A voice routed into a resonant filter says nothing about its waveform.**
  Little_Lame_Intro's noise + pulse bursts looked right on the recording: the filter
  rings at the same level for any input step.

- **A tune's read of OSC3 is answered as the header's chip, not as the chip that plays.**
  The two chips differ in the combined waveforms and in the noise register, so the
  read-back chip has a model (`Readback::with_model`, from `Psid::read_model`). A
  `--model` picked for the sound does not reach it, and `Readback::new` is an 8580.
  Until 2026-12-28 every tune read back as an 8580.

- **A recording missing from release 049 may be in a later one.** The mirror has
  releases up to 077, each with the tunes added or changed in that HVSC update:
  Exon_Runner is in 066 and 067, Diskman in 076. Check them all before writing a tune off.

- **A table read with triangle AND sawtooth cannot play `$31`.** Both chips sound where
  the AND is small: the output follows the sawtooth alone. 740 parameter sets of the
  AND-read family were fitted before the recording was looked at as a shape. Print the
  folded waveform first, then pick a family.

- **`cargo build --workspace --examples` does not rebuild `sid2wav`.** The binaries are
  built by `cargo build --release` or `-p sid-player`. Six renders of an experiment
  came out identical before this was seen.

- **Never wait for `AudioContext.resume()` before doing the work.** A browser may not
  count the drop of a file as a gesture; the promise then stays open until the next
  click, and the first drop on the player did nothing (2026-12-28). Start the context
  inside the event, before any `await`, wait a moment at most, load regardless and say
  that a click is needed (`waitForGesture` in `docs/player.js`).

- **A count that fits natively can wrap in the browser.** `usize` is 32 bits in wasm32
  and release builds do not check overflow, so repeats times notes wrapped to a small
  number, passed its limit, and the site's wasm trapped on a 2 MB `.sidsong` file
  (2026-12-29, `SidSong::play_notes`). No native test sees it. Multiply counts that a
  file controls in `u64`, saturate, and try the case on the built wasm from Node.

- **A search from each note for the next of its voice is quadratic where none is found.**
  A song's plays can write out a million notes; notes that are not played have no next
  note, and `SongPlayer::new` took four minutes on such a file (2026-12-29). One pass
  from the end with the next note of each voice kept along the way.

- **Every sort of a new type is about 5 kB of the site's wasm.** Three `sort_by_key`
  calls for the tracks of a song grew `sid_web.wasm` by 15 kB (2026-12-29). The lists of
  a song are ordered by `in_order` in `sidsong.rs`, which sorts pairs of a time and a
  place with the one sort there is; with it the whole of tracks cost 332 bytes. Compare
  the size `build-web.sh` prints before and after a change to what the site loads.

- **A lookup by name inside a loop over a file's list is quadratic, and a file chooses
  both lengths.** 40000 patterns and 40000 plays, 3 MB of JSON, took 9 s to load in the
  site's wasm (2026-12-29): each play searched the patterns, and each pattern searched
  those before it for its id. Build the index once (`Places` in `bank.rs`). Try a
  new list of the format with tens of thousands of entries before calling it done.
  The same trap was one list further on: each note's patch was searched for in the
  bank, 34 s for a million notes and 16000 patches (`Bank::places`). When a lookup is
  fixed, look for every other list that is searched by name.

- **A remark that quotes a name, pushed once for each bad item, lets a file choose the
  product.** An id of 64 kB and 70000 unreadable notes under it: 4.5 GB of remarks from
  a 200 kB file. Bound the name (`ID_MAX`) and the count (`REMARKS_MAX`), and keep a
  quoted value out of any remark that repeats. A value of the file above the items is
  the same trap: a bank's unknown `clock` of 100 kB, quoted in the reason of each of
  3000 patches under it, was 582 MB (`brief` in `bank.rs`). A remark may quote what its
  own item holds, which the file has once.

- **A limit counted in notes does not bound a loop counted in repeats.** A pattern
  without notes counts as zero against `PLAYED_MAX` however often it is played, and
  writing it out still went round once for each of 65535 repeats of each of 80000 plays.
  Whatever a limit multiplies, check the loop for the case where one factor is zero.

- **A copy for each note of something a file can make large.** A patch may be a megabyte
  (64 chords of 1024 steps) and a label any length. A note-on that copied its patch, a
  state that held one for each voice of each round, and a label copied with each note a
  play writes out made files of 8 to 135 kB take 24 s, more than the 90 s one was given,
  and 512 MB (2026-12-29).
  Share the large thing (`Arc<Patch>`), compare it as the one it is where a file sets
  how often it is compared (`Same` in `play.rs`), and leave out what the code at hand
  does not read (`SidSong::played_notes`).

- **A check made for each play that goes through its pattern.** The transposition was
  checked against every note of the pattern, for each play: 55000 plays times 90000
  notes, 3.6 s. What depends on the pattern alone is found once for the pattern
  (`span` in `sidsong.rs`).

- **Rounds and calls were bounded, notes were not.** A search bounded by two counts can
  still do a third without end: 4096 rounds of one call with a million notes in it.
  Name what the loop body costs and bound that (`NOTES_MOST` in `songsid.rs`).

- **`cargo test --release` checks no overflow.** `age - pitch_from` in `play.rs` went
  below zero after a tie that starts a pitch program and wrapped: no panic, a wrong
  pitch from a song file (2026-12-29). Every test here runs in release. Where a
  difference of two counts can be negative, take it with `checked_sub` and say what
  None means.

- **`BTreeMap` in the site's wasm cost 13 kB more than a `HashMap` of a type already
  in it.** A generic collection is paid for once for each set of types. Reuse one that
  is there (`HashMap<Vec<u8>, usize>`, as `songsid.rs` has) before adding another.

- **A filtered chip cycle at 17 to 22 ns is one instruction, not the change you made.**
  The filter's input is converted with `routed as f64` (`cvtsi2sd`), which waits for
  whatever last wrote its register. The compiler clears the register first in the
  current arrangement of `Sid::clock` and stopped doing so in three rearrangements
  tried on 2026-12-29, each exact and each 40 to 120 % slower in one column of
  `core_probe bench` and not in the others. Symptom to remember: the filtered rows far
  off in "chip alone" or "runner, no samples" while the unfiltered rows have not moved.
  Check with `objdump -d` for `cvtsi2sd` with no `xorps` on the same register before
  it. The way round it is in "A settled filter left alone" in
  [findings-measurements.md](findings-measurements.md).
- **Memory a tune does not own is part of its input.** Switchblade read a voice's pulse
  widths from `$0000` through a null table pointer, and the PSID host had zeros where a
  C64 has `$2F` and `$37`: a bass drum went missing and the tune scored 1.5. The
  symptom is a voice the registers say is there and the recording plays differently.
  Read the register's real value off the recording before suspecting the chip: a pulse's
  harmonics give its width
  ([findings-measurements.md](findings-measurements.md), "Switchblade").
