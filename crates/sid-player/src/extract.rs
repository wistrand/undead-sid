//! Patch extraction: run a tune on the player, segment each voice's register timeline
//! at gate-on, classify the per-note programs (wave / pulse / pitch / filter, per
//! research-sid-instruments.md), cluster identical programs, and return the top ones as
//! playable [Patch]es. Fast enough to run at startup (10 to 80 ms for a minute of
//! tune, measured 2026-12-17), so callers can take a .sid directly and extract on the fly;
//! the `extract_patches` example is a thin wrapper for writing curated .sidpatch files.
//!
//! [extract] does it in one call. [Extractor] does it in steps, for a caller that draws
//! between them. Both run PSID tunes on the PSID subset and RSID tunes on the RSID host,
//! and give the same list for the same tune on every run.

use crate::bank;
use crate::patch::{FilterProg, Patch, PitchProg, PitchStep, PulseProg, Swell, TableEnd};
use crate::song::{register_pitch, FilterMove, Song, SongNote};
use crate::PsidPlayer;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Per-frame register state of one voice (carried forward between writes).
#[derive(Clone, Copy, Default)]
struct VState {
    freq: u16,
    /// Cycle of the last write to either frequency register.
    freq_cycle: u64,
    ctrl_cycle: u64,
    pw: u16,
    ctrl: u8,
    adsr: u16,
    /// Cycle of the last write to either envelope register.
    adsr_cycle: u64,
    /// The frequency at the end of the last call.
    seen: u16,
}

/// What is followed of one SID chip: its registers, and its notes not yet closed.
#[derive(Default)]
struct Chip {
    // Per-frame voice states + global filter state, built from the write stream.
    vs: [VState; 3],
    fc: u16,
    res_filt: u8,
    mode: u8,
    open: [Option<Note>; 3],
    /// The filter as the song last has it ([Song::filter]).
    filter_seen: Option<(u16, u8, u8)>,
    /// Writes of a call that had not ended when its frame did.
    pending: Vec<crate::RegWrite>,
}

struct Note {
    /// The chip, 0 for the first: more than one in a tune written for two or three.
    chip: u8,
    /// The physical voice of that chip, 0 to 2.
    voice: u8,
    /// Cycle of the write that set the gate.
    start_cycle: u64,
    /// Cycle of the write that cleared the gate, or of whatever cut the note short. A
    /// note is observed for as long as its gate is set, however long: a voice can play
    /// a whole passage under one gate ([cuts]).
    end_cycle: u64,
    /// Cycle of the write that cleared the gate, while the note is still being observed.
    gate_off: Option<u64>,
    adsr: u16,
    /// The first time the envelope registers were given a faster release after the gate
    /// was cleared: how many frames after, the value, and the cycle of the write.
    cut: Option<(usize, u16, u64)>,
    /// Started under the gate of the note before it, with the test bit ([struck_again]).
    restruck: bool,
    /// The frequency in the last call before the gate.
    before: u16,
    /// The frequency the voice's next note starts on. None for the last on a voice.
    next_freq: Option<u16>,
    ctrl: Vec<u8>,
    freq: Vec<u16>,
    /// Per frame, the cycle of the last frequency write before its end.
    freq_at: Vec<u64>,
    /// Per frame, the cycle of the last control write before its end, and the envelope.
    struck_at: Vec<(u64, u16)>,
    pw: Vec<u16>,
    /// Per frame, the frequency of the voice before this one (the third before the
    /// first), which ring modulation and sync take, if that voice has no gate and no
    /// waveform: a patch's modulator writes its control register 0, which would end
    /// the release of a note still sounding there.
    source: Vec<Option<u16>>,
    /// Per frame, the chip's cutoff at its end if the voice is routed through the filter.
    cutoff: Vec<Option<u16>>,
    routed: bool,
    mode: u8,
    fc: u16,
    res: u8,
}

/// The machine that runs the tune: the PSID subset, or the RSID host for tunes that
/// install their own interrupt handlers. Both hand back one frame of register writes.
enum Host {
    Psid(PsidPlayer),
    Rsid(crate::rsid::RsidPlayer),
    Mus(crate::mus_host::MusHost),
    Basic(crate::basic_host::BasicHost),
}

impl Host {
    /// On the machine the file's header names: an NTSC tune's registers are for the NTSC
    /// clock and its player is called 60 times a second.
    fn load(bytes: &[u8], subsong: u32) -> Result<(Host, crate::Video, usize), String> {
        // As [crate::Tune::load_as] chooses: a PSID with no play address installs its own
        // interrupt handler too.
        let head = crate::Tune::header_of(bytes)?;
        let host = if head.mus {
            crate::mus_host::MusHost::load_as(bytes, head.video).map(Host::Mus)
        } else if head.basic {
            crate::basic_host::BasicHost::load_as(bytes, subsong, head.video).map(Host::Basic)
        } else if head.rsid || head.play_address == 0 {
            crate::rsid::RsidPlayer::load_as(bytes, subsong, head.video).map(Host::Rsid)
        } else {
            PsidPlayer::load_as(bytes, subsong, head.video).map(Host::Psid)
        };
        Ok((host?, head.video, head.sids.clamp(1, 3) as usize))
    }

    fn machine_time(&self) -> u64 {
        match self {
            Host::Psid(player) => player.machine_time(),
            Host::Rsid(player) => player.machine_time(),
            Host::Mus(player) => player.machine_time(),
            Host::Basic(player) => player.machine_time(),
        }
    }

    fn play_frame(&mut self) -> Result<Vec<crate::RegWrite>, String> {
        match self {
            Host::Psid(player) => player.play_frame(),
            Host::Rsid(player) => player.play_frame(),
            Host::Mus(player) => player.play_frame(),
            Host::Basic(player) => player.play_frame(),
        }
    }

    /// The frame's writes to the tune's second and third chip.
    fn take_extra_writes(&mut self) -> Vec<(u8, crate::RegWrite)> {
        match self {
            Host::Psid(player) => player.take_extra_writes(),
            Host::Rsid(player) => player.take_extra_writes(),
            Host::Mus(player) => player.take_extra_writes(),
            Host::Basic(_) => Vec::new(),
        }
    }

    /// When the tune's own interrupt handler was entered during the frame just played.
    /// Empty for a host that calls the player itself: there a frame is a call.
    fn calls(&mut self) -> Vec<u64> {
        match self {
            Host::Psid(_) | Host::Mus(_) | Host::Basic(_) => Vec::new(),
            Host::Rsid(player) => player.take_irqs(),
        }
    }
}

/// Extract up to `max_patches` instrument patches from the first `secs` of `subsong`,
/// ranked by note count (returned alongside each patch). Patch names are
/// role-and-rank based (`bass-1`, `drum-2`, ...).
pub fn extract(sid_bytes: &[u8], subsong: u32, secs: f64, max_patches: usize) -> Result<Vec<(Patch, usize)>, String> {
    let mut extractor = Extractor::new(sid_bytes, subsong, secs, max_patches)?;
    while extractor.step(u32::MAX) < 1.0 {}
    extractor.finish()
}

/// The most calls of a tune's own handler in one frame that are taken for its player.
const MAX_CALLS_A_FRAME: usize = 16;

/// [extract] in steps, for a caller that must not stall (a user interface, a page):
/// [Extractor::step] until it returns 1, then [Extractor::finish]. Same result.
pub struct Extractor {
    player: Host,
    /// The machine the tune runs on: its clock is what the cycles and registers are in.
    video: crate::Video,
    target_cycles: u64,
    max_patches: usize,
    /// The tune errored or the window is played through: nothing left to step.
    played: bool,
    /// Frames this run may still play. No correct run uses them up: it is more than the
    /// window holds at the shortest frame a host produces. It is here so that a host
    /// whose time stopped advancing would end the run instead of hanging the caller.
    frames_left: u64,
    /// One for each SID the tune is written for. Their notes share one list, so that
    /// an instrument played on two chips is found once.
    chips: Vec<Chip>,
    notes: Vec<Note>,
    /// Every change of a chip's filter, as the calls left it.
    filter: Vec<FilterMove>,
    /// How long each frame played took, in cycles.
    frame_lengths: Vec<u32>,
    /// When the tune's handler was last entered.
    last_call: Option<u64>,
    /// How long before that the call before it was.
    last_wait: Option<u64>,
}

impl Extractor {
    pub fn new(sid_bytes: &[u8], subsong: u32, secs: f64, max_patches: usize) -> Result<Extractor, String> {
        let (player, video, chips) = Host::load(sid_bytes, subsong)?;
        let target_cycles = (secs * video.clock_hz() as f64) as u64;
        Ok(Extractor {
            player,
            video,
            target_cycles,
            max_patches,
            played: false,
            frames_left: target_cycles / crate::MIN_FRAME_CYCLES + 1,
            chips: (0..chips).map(|_| Chip::default()).collect(),
            notes: Vec::new(),
            filter: Vec::new(),
            frame_lengths: Vec::new(),
            last_call: None,
            last_wait: None,
        })
    }

    /// Plays up to `frames` more frames of the tune. Returns how far the run has come,
    /// 0 to 1; at 1 there is nothing left to play.
    pub fn step(&mut self, frames: u32) -> f32 {
        for _ in 0..frames {
            if self.played || self.frames_left == 0 || self.player.machine_time() >= self.target_cycles {
                self.played = true;
                break;
            }
            self.frames_left -= 1;
            self.frame();
        }
        if self.played || self.player.machine_time() >= self.target_cycles {
            self.played = true;
            return 1.0;
        }
        (self.player.machine_time() as f64 / self.target_cycles.max(1) as f64).min(0.999) as f32
    }

    fn frame(&mut self) {
        let frame_start = self.player.machine_time();
        let writes = match self.player.play_frame() {
            Ok(w) => w,
            Err(_) => {
                self.played = true; // tune errored mid-run: extract from what we have
                return;
            }
        };
        let frame_end = self.player.machine_time();
        let calls = self.player.calls();
        self.chips[0].pending.extend(writes);
        for (chip, write) in self.player.take_extra_writes() {
            if let Some(chip) = self.chips.get_mut(chip as usize) {
                chip.pending.push(write);
            }
        }
        // Each chip's writes apart: a register number means a chip's own register.
        let writes: Vec<Vec<crate::RegWrite>> = self.chips.iter_mut().map(|chip| std::mem::take(&mut chip.pending)).collect();
        // A tune that runs its player from its own timer is observed call by call, not
        // frame by frame: the two drift, and a frame then holds two calls or none. A
        // handler entered more often than a player would be is something else (sample
        // playback), and is observed by the frame.
        // Nor is a handler entered at uneven times the player alone: with two interrupts
        // a frame, a long and a short wait apart, the frame is the steadier clock.
        let mut even = true;
        let (mut last, mut waited) = (self.last_call, self.last_wait);
        for &call in &calls {
            if let Some(last) = last {
                let wait = call.saturating_sub(last);
                even &= waited.is_none_or(|before: u64| wait.abs_diff(before) * 50 <= before);
                waited = Some(wait);
            }
            last = Some(call);
        }
        if calls.is_empty() || calls.len() > MAX_CALLS_A_FRAME || !even {
            // The waits are still followed, so that the next frame is judged by them.
            (self.last_call, self.last_wait) = (last, waited);
            self.frame_lengths.push(frame_end.saturating_sub(frame_start).min(u32::MAX as u64) as u32);
            for (chip, writes) in writes.iter().enumerate() {
                self.apply(chip, writes);
            }
            self.observe(frame_end);
            return;
        }
        let mut from = vec![0; writes.len()];
        for call in calls {
            // What was written before this call is what the call before it left.
            for (chip, writes) in writes.iter().enumerate() {
                let start = from[chip];
                let until = start + writes[start..].iter().position(|w| w.cycle >= call).unwrap_or(writes.len() - start);
                self.apply(chip, &writes[start..until]);
                from[chip] = until;
            }
            if let Some(last) = self.last_call {
                self.last_wait = Some(call.saturating_sub(last));
                self.frame_lengths.push(call.saturating_sub(last).min(u32::MAX as u64) as u32);
                self.observe(call);
            }
            self.last_call = Some(call);
        }
        for (chip, writes) in writes.iter().enumerate() {
            self.chips[chip].pending.extend_from_slice(&writes[from[chip]..]);
        }
    }

    fn apply(&mut self, chip: usize, writes: &[crate::RegWrite]) {
        let Extractor { chips, notes, .. } = self;
        let c = &mut chips[chip];
        for w in writes {
            let a = w.addr as usize;
            match a {
                0x00..=0x14 => {
                    let v = a / 7;
                    let s = &mut c.vs[v];
                    match a % 7 {
                        0 => (s.freq, s.freq_cycle) = ((s.freq & 0xFF00) | w.val as u16, w.cycle),
                        1 => (s.freq, s.freq_cycle) = ((s.freq & 0x00FF) | ((w.val as u16) << 8), w.cycle),
                        2 => s.pw = (s.pw & 0x0F00) | w.val as u16,
                        3 => s.pw = (s.pw & 0x00FF) | (((w.val & 0x0F) as u16) << 8),
                        4 => {
                            let gate_on = w.val & 1 == 1 && s.ctrl & 1 == 0;
                            let gate_off = w.val & 1 == 0 && s.ctrl & 1 == 1;
                            (s.ctrl, s.ctrl_cycle) = (w.val, w.cycle);
                            if gate_off {
                                if let Some(n) = c.open[v].as_mut() {
                                    n.gate_off = Some(w.cycle);
                                }
                            }
                            if gate_on {
                                if let Some(mut n) = c.open[v].take() {
                                    n.end_cycle = n.gate_off.unwrap_or(w.cycle);
                                    notes.push(n);
                                }
                                c.open[v] = Some(Note {
                                    chip: chip as u8,
                                    voice: v as u8,
                                    start_cycle: w.cycle,
                                    end_cycle: w.cycle,
                                    gate_off: None,
                                    adsr: s.adsr,
                                    cut: None,
                                    restruck: false,
                                    before: s.seen,
                                    next_freq: None,
                                    ctrl: Vec::new(),
                                    freq: Vec::new(),
                                    freq_at: Vec::new(),
                                    struck_at: Vec::new(),
                                    pw: Vec::new(),
                                    cutoff: Vec::new(),
                                    source: Vec::new(),
                                    routed: false,
                                    mode: c.mode,
                                    fc: c.fc,
                                    res: c.res_filt >> 4,
                                });
                            }
                        }
                        5 => (s.adsr, s.adsr_cycle) = ((s.adsr & 0x00FF) | ((w.val as u16) << 8), w.cycle),
                        _ => (s.adsr, s.adsr_cycle) = ((s.adsr & 0xFF00) | w.val as u16, w.cycle),
                    }
                }
                0x15 => c.fc = (c.fc & 0x7F8) | (w.val & 7) as u16,
                0x16 => c.fc = (c.fc & 0x007) | ((w.val as u16) << 3),
                0x17 => c.res_filt = w.val,
                0x18 => c.mode = w.val & 0x70,
                _ => {}
            }
        }
    }

    /// One call of the player has ended at `frame_end`: append state to each open note;
    /// close on gate-off.
    fn observe(&mut self, frame_end: u64) {
        let Extractor { chips, notes, filter, .. } = self;
        for (index, c) in chips.iter_mut().enumerate() {
            let now = (c.fc, c.res_filt >> 4, c.mode);
            if c.filter_seen != Some(now) {
                c.filter_seen = Some(now);
                // Stamped inside the call that left it so.
                filter.push(FilterMove { cycle: frame_end.saturating_sub(1), chip: index as u8, cutoff: now.0, resonance: now.1, modes: now.2 });
            }
            for v in 0..3 {
                let (state, res_filt) = (c.vs[v], c.res_filt);
                let before = c.vs[(v + 2) % 3];
                c.vs[v].seen = state.freq;
                let Some(n) = c.open[v].as_mut() else { continue };
                if n.ctrl.is_empty() {
                    // ADSR from the END of the gate-on frame: players write it in the
                    // same frame as the gate, in either order.
                    n.adsr = state.adsr;
                }
                n.ctrl.push(state.ctrl);
                n.freq.push(state.freq);
                n.freq_at.push(state.freq_cycle);
                n.struck_at.push((state.ctrl_cycle, state.adsr));
                n.pw.push(state.pw);
                n.cutoff.push(Some(c.fc).filter(|_| res_filt & (1 << v) != 0));
                n.source.push(Some(before.freq).filter(|_| before.ctrl & 0xF1 == 0));
                let released = state.ctrl & 1 == 0;
                // The filter is the note's while its gate is set: later it is another's.
                if !released || n.ctrl.len() == 1 {
                    n.routed |= res_filt & (1 << v) != 0;
                    if res_filt & (1 << v) != 0 {
                        n.mode = c.mode;
                        n.fc = c.fc;
                        n.res = res_filt >> 4;
                    }
                }
                if released {
                    // The note ends where its gate is cleared, and is read on from there:
                    // a drum is often one gated frame and all its sound after it.
                    let tail = n.ctrl.iter().rev().take_while(|&&c| c & 1 == 0).count();
                    if tail == 1 {
                        n.end_cycle = n.gate_off.unwrap_or(frame_end);
                    }
                    // A faster release written after the gate ends the sound. Any other
                    // change is the next note's envelope, written ahead of its gate.
                    if n.cut.is_none() && state.adsr != n.adsr && state.adsr & 0x0F < n.adsr & 0x0F {
                        n.cut = Some((tail - 1, state.adsr, state.adsr_cycle));
                    }
                    if tail >= TAIL_FRAMES {
                        notes.extend(c.open[v].take());
                    }
                }
            }
        }
    }

    /// Every note of what was played so far, in the order the notes stopped being
    /// observed. A note still sounding ends where the run ended.
    fn close(self) -> (Vec<Note>, u64, u32) {
        let Extractor { player, video, mut notes, chips, mut frame_lengths, .. } = self;
        let now = player.machine_time();
        let voices = chips.len() * 3;
        for mut n in chips.into_iter().flat_map(|chip| chip.open).flatten() {
            if n.ctrl.last().is_none_or(|&c| c & 1 == 1) {
                n.end_cycle = n.gate_off.unwrap_or(now);
            }
            notes.push(n);
        }
        for voice in 0..voices {
            let mut of_voice: Vec<usize> = (0..notes.len()).filter(|&i| notes[i].chip as usize * 3 + notes[i].voice as usize == voice).collect();
            of_voice.sort_by_key(|&i| notes[i].start_cycle);
            for pair in of_voice.windows(2) {
                notes[pair[0]].next_freq = notes[pair[1]].freq.first().copied();
            }
        }
        // The middle frame length: a CIA-timed tune's first frames can differ. A tune
        // whose calls are not evenly spaced (two interrupts a frame, a long and a short
        // wait apart) has no one length: there it is the mean, which is the rate.
        frame_lengths.sort_unstable();
        let at = |tenths: usize| frame_lengths.get(frame_lengths.len() * tenths / 10).copied().unwrap_or(0);
        let (low, middle, high) = (at(1) as u64, at(5) as u64, at(9) as u64);
        let even = low * 100 >= middle * 98 && high * 100 <= middle * 102;
        let mean = (frame_lengths.iter().map(|&length| length as u64).sum::<u64>() / frame_lengths.len().max(1) as u64) as u32;
        let frame_cycles = Some(if even { middle as u32 } else { mean }).filter(|&length| length > 0).unwrap_or(video.frame_cycles() as u32);
        (notes, now, frame_cycles)
    }

    /// The instruments of what was played so far.
    pub fn finish(self) -> Result<Vec<(Patch, usize)>, String> {
        let max_patches = self.max_patches;
        let clock_hz = self.video.clock_hz();
        let (notes, _, _) = self.close();
        let mut ranked = cluster(&notes, false, clock_hz)?.ranked;
        ranked.truncate(max_patches);
        Ok(ranked)
    }

    /// What was played so far as notes: when each began and ended, on which voice, at
    /// which pitch, and which instrument played it. A tune for two or three chips gives
    /// the notes of all of them ([SongNote::chip]) and one list of instruments. A gate held over several notes
    /// gives the first of them and the rest tied to it ([cuts]). Every instrument is in the song,
    /// whatever `max_patches` this extractor was made with. They are fewer than
    /// [Extractor::finish] finds and can count from another pitch: a song's instruments
    /// are joined where a shorter note is all that sets them apart ([joined]), and its
    /// notes are named after the pitch they settle on ([settled]).
    pub fn finish_song(self) -> Result<Song, String> {
        let video = self.video;
        let chips = self.chips.len() as u8;
        let filter = self.filter.clone();
        let (notes, duration_cycles, frame_cycles) = self.close();
        let mut notes: Vec<Note> = notes.into_iter().flat_map(|n| struck_again(n, frame_cycles, video.frame_cycles())).collect();
        notes.iter_mut().for_each(pass_over_silence);
        pass_over_late_pitch(&mut notes);
        // The clock the tune's registers are for: an NTSC tune's are 65 cents higher.
        let clock_hz = video.clock_hz();
        let Clustered { ranked, parts_of, tuning } = cluster(&notes, true, clock_hz)?;
        let mut song_notes: Vec<SongNote> = Vec::with_capacity(notes.len());
        for (n, parts) in notes.iter().zip(&parts_of) {
            // A note gated briefly and cut later lasts until the cut ([ends_at_cut]).
            let cut_at = n.cut.filter(|_| parts.len() == 1 && ends_at_cut(n)).map_or(0, |(_, _, cycle)| cycle.min(duration_cycles));
            let end = n.end_cycle.max(n.start_cycle).max(cut_at);
            // A tied note starts at the frequency write that moved the pitch.
            let starts_at = |part: usize| if part == 0 { n.start_cycle } else { n.freq_at[parts[part].at].clamp(n.start_cycle, end) };
            for (index, part) in parts.iter().enumerate() {
                // The pitch the note's patch counts from: played at it, the patch gives
                // back what was heard.
                let register = part.root.or_else(|| if index == 0 { middle_register(n) } else { None });
                // The nearest note of the tune's own scale: in a tune tuned 45 cents
                // flat, the nearest at A = 440 Hz is the semitone below for half the notes.
                let pitch = register.and_then(|freq| register_pitch(freq, clock_hz)).map(|(root, cents)| match cents - tuning {
                    over if over >= 50 && root < 127 => (root + 1, cents - 100),
                    under if under < -50 && root > 0 => (root - 1, cents + 100),
                    _ => (root, cents),
                });
                song_notes.push(SongNote {
                    start_cycle: starts_at(index),
                    end_cycle: if index + 1 == parts.len() { end } else { starts_at(index + 1) },
                    voice: n.voice,
                    chip: n.chip,
                    root: pitch.map(|(root, _)| root),
                    tuning_cents: pitch.map_or(0, |(_, cents)| cents),
                    patch: part.patch,
                    tied: index > 0 || n.restruck,
                    restarts: part.restarts || index == 0 && n.restruck,
                    restruck: index == 0 && n.restruck,
                    chord: 0,
                });
            }
        }
        song_notes.sort_by_key(|n| (n.start_cycle, n.chip, n.voice));
        let mut programs: Vec<bank::Patch> = ranked.iter().map(|(patch, _)| bank::Patch::from_version0(patch).unwrap_or_else(|_| bank::Patch::placeholder())).collect();
        under_the_gate(&notes, &parts_of, &mut programs);
        Ok(Song { clock_hz, frame_cycles, duration_cycles, chips, patches: ranked.into_iter().map(|(patch, _)| patch).collect(), programs, filter, notes: song_notes })
    }
}

/// How many calls of a cutoff curve are read into an instrument's table.
/// PROVISIONAL: a choice, not a measurement; the survey of 2026-12-22 read 4, 8 and 16.
const CUTOFF_FRAMES: usize = 64;
/// How few notes an instrument may have for a cutoff curve to be called its own.
const CUTOFF_NOTES: usize = 3;

/// What a version 0 patch has no place for, read from the notes of each instrument and
/// written into its version 1 program: the envelope written again while the gate is
/// set, and the cutoff moved the same way from every note-on.
///
/// Each is the instrument's only if most of its notes (four in five) do it alike, as
/// far as each note lasts. An envelope written under the gate must be seen on two notes
/// that last that long, unless the instrument has one note. A cutoff curve must be on
/// [CUTOFF_NOTES] notes and is read for as long as two notes last, up to
/// [CUTOFF_FRAMES]; where the notes part ways it is held. A cutoff that moves otherwise
/// is the song's and stays the one value the patch had.
fn under_the_gate(notes: &[Note], parts_of: &[Vec<Part>], programs: &mut [bank::Patch]) {
    // Per instrument and note, from the gate-on to the end of the gate or to the note
    // tied on under it: how many calls, the envelope writes after the first call as
    // (call, value), and the cutoff call by call while the voice was routed.
    type Heard = (usize, Vec<(u16, u16)>, Vec<u16>);
    let mut heard: Vec<Vec<Heard>> = vec![Vec::new(); programs.len()];
    // And the frequency of each call as a distance from the note's own, with that.
    let mut pitches: Vec<Vec<(u16, Vec<i32>)>> = vec![Vec::new(); programs.len()];
    // And at the note-on the frequency of the voice before, if it is free: (the note's, its).
    let mut sources: Vec<Vec<Option<(u16, u16)>>> = vec![Vec::new(); programs.len()];
    for (n, parts) in notes.iter().zip(parts_of) {
        let Some(patch) = parts.first().and_then(|part| part.patch).filter(|&patch| patch < programs.len()) else { continue };
        if n.ctrl.is_empty() {
            continue;
        }
        let length = gated_frames(n).min(parts.get(1).map_or(usize::MAX, |part| part.at)).min(n.struck_at.len());
        let envelope = (1..length.min(u16::MAX as usize + 1)).filter(|&call| n.struck_at[call].1 != n.struck_at[call - 1].1).map(|call| (call as u16, n.struck_at[call].1)).collect();
        let cutoff = n.cutoff.iter().take(length).map_while(|cutoff| *cutoff).collect();
        heard[patch].push((length, envelope, cutoff));
        if let Some(root) = parts[0].root.filter(|&root| root > 0 && parts[0].at == 0) {
            sources[patch].push(n.source.first().copied().flatten().filter(|&source| source > 0).map(|source| (root, source)));
            pitches[patch].push((root, n.freq.iter().take(length).map(|&freq| freq as i32 - root as i32).collect()));
        }
    }
    for (program, pitches) in programs.iter_mut().zip(&pitches) {
        in_register_units(program, pitches);
    }
    for (program, sources) in programs.iter_mut().zip(&sources) {
        program.modulator = modulator(program, sources);
    }
    for (program, heard) in programs.iter_mut().zip(&heard) {
        let most = |fit: usize, of: usize| of > 0 && fit * 5 >= of * 4;

        // The envelope: the list of writes that most notes have, each as far as it lasts.
        let mut lists: Vec<&Vec<(u16, u16)>> = heard.iter().map(|(_, envelope, _)| envelope).filter(|list| !list.is_empty() && list.len() <= 16).collect();
        lists.sort();
        lists.dedup();
        let fits = |list: &[(u16, u16)], (length, own, _): &Heard| own.iter().eq(list.iter().take_while(|&&(at, _)| (at as usize) < *length));
        let best = lists.into_iter().map(|list| (heard.iter().filter(|note| fits(list, note)).count(), list.len(), list)).max();
        if let Some((fit, _, list)) = best {
            let reach: Vec<&Heard> = heard.iter().filter(|(length, _, _)| *length > list[0].0 as usize).collect();
            let seen = reach.iter().filter(|note| fits(list, note)).count();
            if most(fit, heard.len()) && most(seen, reach.len()) && (reach.len() >= 2 || heard.len() == 1) {
                program.envelope.steps = list.iter().map(|&(at, word)| (at, bank::Adsr::from_word(word))).collect();
            }
        }

        // The cutoff: call by call, the value most notes that last so long have.
        let Some(tone) = program.filter.as_ref().and_then(bank::Filter::tone) else { continue };
        // One value that most calls do not have, and (below) no curve either: the
        // cutoff moves with the song, which has it ([Song::filter]). The patch routes.
        let fixed = match program.filter {
            Some(bank::Filter::Fixed { cutoff, .. }) => Some(cutoff),
            _ => None,
        };
        let calls = heard.iter().map(|(_, _, cutoff)| cutoff.len()).sum::<usize>();
        let stays = fixed.is_some_and(|fixed| most(heard.iter().flat_map(|(_, _, cutoff)| cutoff).filter(|&&cutoff| cutoff == fixed).count(), calls));
        if !stays && calls > 0 {
            program.filter = Some(bank::Filter::Routed);
        }
        if heard.len() < CUTOFF_NOTES {
            continue;
        }
        let mut steps: Vec<u16> = Vec::new();
        for call in 0..CUTOFF_FRAMES {
            let mut counts: BTreeMap<u16, usize> = BTreeMap::new();
            for (_, _, cutoff) in heard.iter().filter(|(_, _, cutoff)| cutoff.len() > call) {
                *counts.entry(cutoff[call]).or_default() += 1;
            }
            if counts.values().sum::<usize>() < 2 {
                break;
            }
            steps.extend(counts.into_iter().max_by_key(|&(value, count)| (count, std::cmp::Reverse(value))).map(|(value, _)| value));
        }
        let alike = |length: usize| heard.iter().filter(|(_, _, cutoff)| cutoff.iter().zip(&steps[..length]).all(|(a, b)| a == b)).count();
        let Some(length) = (1..=steps.len()).rev().find(|&length| most(alike(length), heard.len())) else { continue };
        steps.truncate(length);
        while steps.len() > 1 && steps[steps.len() - 1] == steps[steps.len() - 2] {
            steps.pop();
        }
        if steps.len() > 1 {
            program.filter = Some(bank::Filter::Table { tone, steps, end: bank::TableEnd::Hold });
        }
    }
}

/// How far apart, in cents, the intervals of two notes to their modulators may be to be
/// one interval. PROVISIONAL: a choice, not a measurement.
const MODULATOR_CENTS: f64 = 10.0;

/// The pitch an instrument with ring modulation or sync gives the voice it takes them
/// from, read at the note-on of each of its notes as (the note's frequency value, that
/// voice's), None where that voice was playing a note of its own.
///
/// Only if the voice was free in four notes of five, as a patch sets it only then. An
/// interval from the note if four in five are within [MODULATOR_CENTS] of the middle
/// one; else one register value if four in five have it; else none.
fn modulator(program: &bank::Patch, sources: &[Option<(u16, u16)>]) -> Option<bank::Modulator> {
    if !program.wave.iter().any(|step| step.control & 0x06 != 0) {
        return None;
    }
    let free: Vec<(u16, u16)> = sources.iter().copied().flatten().collect();
    if free.is_empty() || free.len() * 5 < sources.len() * 4 {
        return None;
    }
    let most = |fit: usize| fit * 5 >= free.len() * 4;
    let mut cents: Vec<f64> = free.iter().map(|&(note, source)| 1200.0 * (source as f64 / note as f64).log2()).collect();
    cents.sort_by(f64::total_cmp);
    let middle = cents[cents.len() / 2];
    if most(cents.iter().filter(|&&one| (one - middle).abs() <= MODULATOR_CENTS).count()) && middle.abs() <= 32000.0 {
        return Some(bank::Modulator::Interval(middle.round() as i16));
    }
    let mut counts: BTreeMap<u16, usize> = BTreeMap::new();
    for &(_, source) in &free {
        *counts.entry(source).or_default() += 1;
    }
    counts.into_iter().max_by_key(|&(_, count)| count).filter(|&(_, count)| most(count)).map(|(value, _)| bank::Modulator::Register(value))
}

/// The widest a pitch table may move, in cents, to be looked at as a vibrato.
const VIBRATO_CENTS: i16 = 100;
/// The least a vibrato must move, in register units, to tell the two kinds apart.
const VIBRATO_UNITS: i32 = 3;

/// A vibrato that adds the same number to the frequency register whatever the note, as
/// many players' do, written as that: read in cents it is right at one pitch only, too
/// wide below it and too narrow above. `pitches` is each note's own frequency value and
/// its distance from it call by call.
///
/// Only a table of cents no wider than [VIBRATO_CENTS] that holds or loops. Each step
/// gets the distance most calls at it have; the table is in register units if four
/// notes in five then follow it in four calls of five, those notes span half an octave
/// or more (in cents they could not agree over that), and it moves [VIBRATO_UNITS] or more.
fn in_register_units(program: &mut bank::Patch, pitches: &[(u16, Vec<i32>)]) {
    let Some(bank::Pitch::Table { steps, end }) = &program.pitch else { return };
    let from = match end {
        bank::PitchEnd::Hold => None,
        bank::PitchEnd::Loop(from) if (*from as usize) < steps.len() => Some(*from as usize),
        _ => return,
    };
    let small = |step: &bank::PitchStep| matches!(step, bank::PitchStep::Cents(cents) if cents.abs() <= VIBRATO_CENTS);
    if steps.is_empty() || !steps.iter().all(small) || pitches.len() < 2 {
        return;
    }
    let len = steps.len();
    let step_of = |call: usize| match from {
        _ if call < len => call,
        Some(from) => from + (call - len) % (len - from),
        None => len - 1,
    };
    let mut counts: Vec<BTreeMap<i32, usize>> = vec![BTreeMap::new(); len];
    for (_, offsets) in pitches {
        for (call, &offset) in offsets.iter().enumerate() {
            *counts[step_of(call)].entry(offset).or_default() += 1;
        }
    }
    let Some(units) = counts.into_iter().map(|counts| counts.into_iter().max_by_key(|&(offset, count)| (count, std::cmp::Reverse(offset.abs()))).map(|(offset, _)| offset)).collect::<Option<Vec<i32>>>() else { return };
    if units.iter().map(|offset| offset.abs()).max().unwrap_or(0) < VIBRATO_UNITS {
        return;
    }
    let follows = |offsets: &[i32]| offsets.iter().enumerate().filter(|&(call, &offset)| offset == units[step_of(call)]).count() * 5 >= offsets.len() * 4;
    let alike: Vec<u16> = pitches.iter().filter(|(_, offsets)| follows(offsets)).map(|&(root, _)| root).collect();
    let (Some(&low), Some(&high)) = (alike.iter().min(), alike.iter().max()) else { return };
    if alike.len() * 5 < pitches.len() * 4 || (high as u32) * 100 < (low as u32) * 141 {
        return;
    }
    let end = end.clone();
    program.pitch = Some(bank::Pitch::Table { steps: units.into_iter().map(bank::PitchStep::Offset).collect(), end });
}

/// [extract] with the notes kept: the first `secs` of `subsong` as a [Song].
pub fn extract_song(sid_bytes: &[u8], subsong: u32, secs: f64) -> Result<Song, String> {
    let mut extractor = Extractor::new(sid_bytes, subsong, secs, 0)?;
    while extractor.step(u32::MAX) < 1.0 {}
    extractor.finish_song()
}

/// The middle one of the frequency register values a note took (vibrato swings around
/// the note). None if the voice's frequency was zero throughout.
fn middle_register(n: &Note) -> Option<u16> {
    let mut seen: Vec<u16> = n.freq.iter().copied().filter(|&f| f > 0).collect();
    seen.sort_unstable();
    seen.get(seen.len() / 2).copied()
}

/// The most steps a pitch table holds; a movement that neither repeats nor settles
/// within them stops there.
const TABLE_FRAMES: usize = 64;
/// How far into a note a frame at a fixed pitch is looked for.
const FIXED_FRAMES: usize = 16;

/// The fewest instruments that a fixed pitch of only some notes has to save
/// ([fixed_apart]). PROVISIONAL: a choice, not a measurement.
const FIXED_SAVES: usize = 2;

/// How many of a note's observed frames have the gate set: the ones its pitch is read
/// from. A note released within its first frame is read from that frame.
fn gated_frames(n: &Note) -> usize {
    n.ctrl.iter().take_while(|&&c| c & 1 == 1).count().max(1).min(n.ctrl.len()).min(n.freq.len())
}

/// How long a note is read on after its gate is cleared, in frames, unless the voice's
/// next note comes first. PROVISIONAL: a choice, not a measurement.
const TAIL_FRAMES: usize = 32;

/// How far off the scale a note may start, in cents, and still be the pitch it starts
/// on. PROVISIONAL: a choice, not a measurement.
const ROOT_OFF: u16 = 25;

/// Where the tune's scale lies: the offset from equal temperament at A = 440 Hz that
/// most of its notes start at, in cents, -50 to 49. Tunes are tuned as their frequency
/// table is: Comic Bakery's is 25 cents flat throughout.
fn scale_tuning(notes: &[Note], clock_hz: u32) -> i16 {
    let mut seen = [0u32; 100];
    for n in notes {
        if let Some((_, cents)) = n.freq.first().and_then(|&freq| register_pitch(freq, clock_hz)) {
            seen[(cents + 50).rem_euclid(100) as usize] += 1;
        }
    }
    // The five cents most notes fall within, round the circle.
    let within = |at: usize| (0..5).map(|k| seen[(at + 98 + k) % 100]).sum::<u32>();
    (0..100).max_by_key(|&at| (within(at), std::cmp::Reverse(at))).map_or(0, |at| at as i16 - 50)
}

/// How far `cents` is from a note of a scale that lies at `tuning`, in cents, 0 to 50.
fn off_scale(cents: i16, tuning: i16) -> u16 {
    ((cents - tuning + 150).rem_euclid(100) - 50).unsigned_abs()
}

/// Whether a note ends, as a note of the song, where its envelope is cut and not where
/// its gate is cleared. Commando's drums are gated for one frame and cut 3, 9 or 15
/// frames later, as long as the score says: the gate is the instrument's, the cut is
/// the note's length. A note gated for WAVE_HELD frames or more ends with its gate.
fn ends_at_cut(n: &Note) -> bool {
    let gated = gated_frames(n);
    // The frame after the gate has to be one the waveform program keeps ([shape]).
    let kept = n.ctrl.get(gated).is_some_and(|&control| control & 0x08 == 0 && control & 0xF0 != 0);
    n.cut.is_some_and(|(frames, _, _)| frames >= 1) && gated < WAVE_HELD as usize && kept
}

/// How many of a note's frames its pitch is read from. A note whose gate is held for
/// WAVE_HELD frames or more is read while the gate is set. A shorter one is read on
/// after it: Commando's drums are gated for one frame, and play noise and then a pitch
/// that moves in the frames that follow. A pitch the note only ends on, never heard in
/// it before, is left out: players write the next note's frequency ahead of its gate, or
/// one the voice rests on. [cluster] reads it after all where it is the instrument's.
fn read_frames(n: &Note) -> usize {
    read_span(n).0
}

/// [read_frames], and the frames there are to read: more, if an ending was left out.
fn read_span(n: &Note) -> (usize, usize) {
    let gated = gated_frames(n);
    // Nothing is heard after the envelope is cut.
    let all = n.ctrl.len().min(n.freq.len()).min(n.cut.map_or(usize::MAX, |(frames, _, _)| gated + frames + 1));
    if gated >= WAVE_HELD as usize || all <= gated {
        return (gated, gated);
    }
    let last = n.freq[all - 1];
    let run = (0..all).rev().take_while(|&i| n.freq[i] == last).count();
    let start = all - run;
    if start >= gated && !n.freq[..start].contains(&last) {
        (start.max(gated), all)
    } else {
        (all, all)
    }
}

/// A note's pitch over its first `frames` frames, in tenths of a semitone from where it
/// starts. None if the voice's frequency register was zero in one of them.
fn movement(n: &Note, frames: usize) -> Option<Vec<i32>> {
    let freq = n.freq.get(..frames).filter(|freq| freq.iter().all(|&f| f > 0))?;
    Some(freq.iter().map(|&f| ((semitones(f) - semitones(freq[0])) * 10.0).round() as i32).collect())
}

/// The fewest frames a pitch must last, before and after a step, for the step to start
/// a new note under the same gate. Shorter than this it is an arpeggio's or a drum's
/// step and stays in the instrument. PROVISIONAL: a choice, not a measurement.
const TIED_FRAMES: usize = 3;
/// The smallest step that can start a new note, in semitones: more than a vibrato or a
/// slide moves in a frame.
const TIED_STEP: f64 = 0.75;

/// The frames at which a note becomes another under the same gate: the pitch steps by
/// [TIED_STEP] or more, on the same waveform, between two stretches of [TIED_FRAMES] or
/// more that have no such step in them. The note is read up to the first of them; from
/// each on, the song has a note tied to the one before. A step back to the start of a
/// movement that is then played again is not one: that is a loop of the instrument.
fn cuts(n: &Note) -> Vec<usize> {
    let gated = gated_frames(n);
    let steps: Vec<usize> = (1..gated).filter(|&i| n.freq[i] > 0 && n.freq[i - 1] > 0 && (semitones(n.freq[i]) - semitones(n.freq[i - 1])).abs() >= TIED_STEP).collect();
    (0..steps.len())
        .filter(|&k| {
            let at = steps[k];
            let before = at - if k == 0 { 0 } else { steps[k - 1] };
            let after = steps.get(k + 1).copied().unwrap_or(gated) - at;
            let same_wave = n.ctrl[at] & 0xF0 == n.ctrl[at - 1] & 0xF0 && n.ctrl[at] & 0x80 == 0;
            // A movement that comes round is the instrument's: Comic Bakery's siren
            // climbs for twelve frames and jumps back, over and over. The stretch after
            // the step is the one before it again, and never rests on a pitch.
            let last = k + 1 == steps.len();
            let again = (before == after || (last && after <= before)) && (0..after).all(|j| n.freq[at + j] == n.freq[at - before + j]);
            let rests = (at + TIED_FRAMES..=at + after).any(|end| n.freq[end - TIED_FRAMES..end].iter().all(|&f| f == n.freq[end - 1]));
            before >= TIED_FRAMES && after >= TIED_FRAMES && same_wave && !(k > 0 && again && !rests)
        })
        .map(|k| steps[k])
        .collect()
}

fn semitones(freq: u16) -> f64 {
    12.0 * (freq as f64).log2()
}

/// Which frames of an instrument are played at a fixed pitch whatever the note: frame i
/// is, if every one of `notes` that reaches it has the same pitch there while the same
/// notes are at three pitches or more on some other frame. `notes` are the notes that
/// share everything but pitch, each with the number of frames it is read for. The same pitch is to within 0.3 semitones: players that
/// write only the high byte for such a frame leave the note's low byte under it.
fn fixed_frames(notes: &[(&Note, usize)]) -> [bool; FIXED_FRAMES] {
    let mut fixed = [false; FIXED_FRAMES];
    for (frame, is_fixed) in fixed.iter_mut().enumerate() {
        let reaching: Vec<(&Note, usize)> = notes.iter().copied().filter(|(_, frames)| *frames > frame).collect();
        if reaching.len() < 3 || reaching.iter().any(|(n, _)| n.freq[frame] == 0) {
            continue;
        }
        let at: Vec<f64> = reaching.iter().map(|(n, _)| semitones(n.freq[frame])).collect();
        if at.iter().cloned().fold(f64::MIN, f64::max) - at.iter().cloned().fold(f64::MAX, f64::min) >= 0.3 {
            continue;
        }
        *is_fixed = (0..FIXED_FRAMES).filter(|&other| other != frame).any(|other| {
            let mut seen: Vec<i32> = reaching.iter().filter(|(n, frames)| *frames > other && n.freq[other] > 0).map(|(n, _)| semitones(n.freq[other]).round() as i32).collect();
            seen.sort_unstable();
            seen.dedup();
            seen.len() >= 3
        });
    }
    fixed
}

/// Adds to `fixed`, per note of `notes`, the frames at a pitch that only some of them
/// share: two drums can have the same envelope and waveform and each its own fixed pitch
/// (Reincarnation, Twoflower). The notes with one pitch on a frame are such a drum if they
/// are at three pitches or more on another frame, and if taking the frame as fixed
/// leaves fewer instruments: the distances between the two frames that no other note
/// has, less one for each drum, have to come to [FIXED_SAVES]. An arpeggio or a melody
/// has the same few distances from every pitch, and saves nothing.
///
/// That finds what may be a drum, from two frames. Each is then kept only if without it
/// the notes would be [FIXED_SAVES] more instruments: `movement_of` gives what a note's
/// whole pitch program is with the given frames fixed.
fn fixed_apart(notes: &[(&Note, usize)], fixed: &mut [[bool; FIXED_FRAMES]], movement_of: impl Fn(usize, &[bool; FIXED_FRAMES]) -> String) {
    let mut drums_at: Vec<(usize, Vec<usize>)> = Vec::new();
    for frame in 0..FIXED_FRAMES {
        let mut reaching: Vec<usize> = (0..notes.len()).filter(|&i| notes[i].1 > frame && !fixed[i][frame] && notes[i].0.freq[frame] > 0).collect();
        if reaching.len() < 3 {
            continue;
        }
        // Per note, its group: the pitches on this frame that are within 0.3 semitones.
        reaching.sort_by_key(|&i| (notes[i].0.freq[frame], i));
        let mut group_of: HashMap<usize, usize> = HashMap::new();
        let (mut group, mut lowest) = (0, semitones(notes[reaching[0]].0.freq[frame]));
        for &i in &reaching {
            let pitch = semitones(notes[i].0.freq[frame]);
            if pitch - lowest >= 0.3 {
                (group, lowest) = (group + 1, pitch);
            }
            group_of.insert(i, group);
        }
        let mut best: (usize, BTreeSet<usize>) = (0, BTreeSet::new());
        for other in (0..FIXED_FRAMES).filter(|&other| other != frame) {
            // Per group, the pitches on the other frame; per distance, the groups with it.
            let mut pitches: BTreeMap<usize, BTreeSet<i32>> = BTreeMap::new();
            let mut groups_at: BTreeMap<i32, BTreeSet<usize>> = BTreeMap::new();
            for &i in reaching.iter().filter(|&&i| notes[i].1 > other && !fixed[i][other] && notes[i].0.freq[other] > 0) {
                let (here, there) = (semitones(notes[i].0.freq[frame]), semitones(notes[i].0.freq[other]));
                pitches.entry(group_of[&i]).or_default().insert(there.round() as i32);
                groups_at.entry((here - there).round() as i32).or_default().insert(group_of[&i]);
            }
            let mut drums: BTreeSet<usize> = pitches.iter().filter(|(_, pitches)| pitches.len() >= 3).map(|(&group, _)| group).collect();
            let saved = |drums: &BTreeSet<usize>| groups_at.values().filter(|groups| groups.is_subset(drums)).count() as i32 - drums.len() as i32;
            // Those that cost more than they save are left out, the costliest first.
            while let Some((without, group)) = drums.iter().map(|&group| (saved(&drums.iter().copied().filter(|&kept| kept != group).collect()), group)).max() {
                if without < saved(&drums) {
                    break;
                }
                drums.remove(&group);
            }
            let saves = saved(&drums).max(0) as usize;
            if saves >= FIXED_SAVES && saves > best.0 {
                best = (saves, drums);
            }
        }
        for &group in &best.1 {
            let drum: Vec<usize> = reaching.iter().copied().filter(|i| group_of[i] == group).collect();
            drum.iter().for_each(|&i| fixed[i][frame] = true);
            drums_at.push((frame, drum));
        }
    }
    if drums_at.is_empty() {
        return;
    }
    let mut movements: Vec<String> = (0..notes.len()).map(|i| movement_of(i, &fixed[i])).collect();
    let mut instruments = movements.iter().collect::<BTreeSet<_>>().len();
    // Leaving one out can make another useless: until all that are left are of use.
    loop {
        let before = drums_at.len();
        drums_at.retain(|(frame, drum)| {
            let mut without = movements.clone();
            for &i in drum {
                fixed[i][*frame] = false;
                without[i] = movement_of(i, &fixed[i]);
            }
            let count = without.iter().collect::<BTreeSet<_>>().len();
            let of_use = count >= instruments + FIXED_SAVES;
            if of_use {
                drum.iter().for_each(|&i| fixed[i][*frame] = true);
            } else {
                (movements, instruments) = (without, count);
            }
            of_use
        });
        if drums_at.len() == before {
            break;
        }
    }
}

/// A note of the song within an observed note.
struct Part {
    /// The frame of the observed note it starts at.
    at: usize,
    /// Index into `ranked`. None for a note of which no frame was observed.
    patch: Option<usize>,
    /// The frequency register value its pitch program counts from.
    root: Option<u16>,
    /// Tied on with a pitch movement of its own, which starts here.
    restarts: bool,
}

/// Frames `from..until` of a note as a note of their own.
fn slice(n: &Note, from: usize, until: usize) -> Note {
    Note {
        chip: n.chip,
        voice: n.voice,
        start_cycle: n.start_cycle,
        end_cycle: n.end_cycle,
        gate_off: n.gate_off,
        adsr: n.adsr,
        cut: n.cut,
        restruck: n.restruck,
        before: n.before,
        next_freq: n.next_freq,
        ctrl: n.ctrl[from..until].to_vec(),
        freq: n.freq[from..until].to_vec(),
        freq_at: n.freq_at[from..until].to_vec(),
        struck_at: n.struck_at[from..until].to_vec(),
        pw: n.pw[from..until].to_vec(),
        cutoff: n.cutoff[from..until].to_vec(),
        source: n.source[from..until].to_vec(),
        routed: n.routed,
        mode: n.mode,
        fc: n.fc,
        res: n.res,
    }
}

/// The notes a player starts under one gate by setting the test bit: Sabbath Bloody
/// Sabbath holds the gate and starts each note with a frame of it, as it starts those with
/// a gate of their own. Read as one note, the rhythm of several became an instrument. Only
/// where the note itself starts with the test bit, and where [TIED_FRAMES] or more sound
/// on both sides: a shorter one is a step of the instrument's waveform program. They are
/// video frames (`frame` cycles) here, whatever `call`, the cycles between two calls of the player, is: Dr.
/// Analban is called eight times a frame and sets the test bit in every fourth call.
fn struck_again(n: Note, call: u32, frame: u64) -> Vec<Note> {
    let least = TIED_FRAMES * (frame as f64 / call.max(1) as f64).round().max(1.0) as usize;
    let gated = n.ctrl.iter().take_while(|&&c| c & 1 == 1).count();
    let silent = |i: usize| n.ctrl[i] & 0x08 != 0;
    if gated == 0 || !silent(0) {
        return vec![n];
    }
    let sounds = |from: usize| (from..gated).take_while(|&i| !silent(i) && n.ctrl[i] & 0xF0 != 0).count();
    let mut starts = vec![0];
    for at in 1..gated {
        if !silent(at) || silent(at - 1) {
            continue;
        }
        let after = (at..gated).find(|&i| !silent(i)).unwrap_or(gated);
        if at >= least && (at - least..at).all(|i| !silent(i) && n.ctrl[i] & 0xF0 != 0) && sounds(after) >= least {
            starts.push(at);
        }
    }
    if starts.len() == 1 {
        return vec![n];
    }
    let ends = starts[1..].iter().copied().chain([n.ctrl.len()]);
    starts.iter().zip(ends).map(|(&from, until)| {
        let mut note = slice(&n, from, until);
        if from > 0 {
            (note.start_cycle, note.adsr) = n.struck_at[from];
            (note.restruck, note.before) = (true, n.freq[from - 1]);
            // Found against the envelope of the first note: it may be this one's own.
            note.cut = n.cut.filter(|&(_, value, _)| value != note.adsr && value & 0x0F < note.adsr & 0x0F);
        }
        if until < n.ctrl.len() {
            (note.end_cycle, note.gate_off, note.next_freq) = (n.struck_at[until].0, None, Some(n.freq[until]));
        }
        note
    }).collect()
}

/// How far a tied note may be from what the program before it, running on, would play
/// for it to be that program's, in semitones.
const RUNS_ON: f64 = 0.15;

/// The register frames `at..until` of `n` are counted from if the pitch program
/// `program`, started at frame `from` and still running, plays them: nine frames in
/// ten within [RUNS_ON]. None if it does not, and the frames need a program of their own.
fn runs_on(n: &Note, program: &PitchProg, from: usize, at: usize, until: usize) -> Option<u16> {
    if matches!(program, PitchProg::Table { end: TableEnd::Slide { .. }, .. }) || n.freq[at] == 0 {
        return None;
    }
    let offset = |frame: usize| program.cents_at(frame - from) as f64 / 100.0;
    let root = semitones(n.freq[at]) - offset(at);
    let pitched: Vec<usize> = (at..until).filter(|&frame| n.freq[frame] > 0).collect();
    let near = pitched.iter().filter(|&&frame| (semitones(n.freq[frame]) - root - offset(frame)).abs() <= RUNS_ON).count();
    (near * 10 >= pitched.len() * 9).then(|| (n.freq[at] as f64 / 2f64.powf(offset(at) / 12.0)).round().clamp(1.0, 65535.0) as u16)
}

/// Where a note leaves the loop its pitch table ends in, for good: the first frame that
/// is not what it was a `period` before, if half of the frames after it are not either,
/// with [TIED_FRAMES] on both sides. From there the song has a note tied on, with the
/// movement the tune went on to. `start` is where the loop begins.
fn departs(freq: &[u16], start: usize, period: usize) -> Option<usize> {
    let first = (start + period..freq.len()).find(|&i| freq[i] != freq[i - period])?;
    let after = first..freq.len().min(first + period.max(TIED_FRAMES));
    let off = after.clone().filter(|&i| freq[i] != freq[i - period]).count();
    (first >= TIED_FRAMES && freq.len() - first >= TIED_FRAMES && off * 2 >= after.len()).then_some(first)
}

/// Gives a gated frame that makes no sound (the test bit set, or no waveform) the pitch
/// of the next one that does. What the frequency register holds there is often the note
/// before: Dazzler starts every note with such a frame, and had an instrument for every
/// interval and a wrong key for every note.
///
/// Where nothing sounds under the gate, the frame after it counts too: Robotpop gates many
/// of its sounds for the silent frame alone and plays them after it.
fn pass_over_silence(n: &mut Note) {
    let silent = |control: u8| control & 0x08 != 0 || control & 0xF0 == 0;
    let gated = gated_frames(n);
    let after = gated < n.ctrl.len().min(n.freq.len()) && n.ctrl[..gated].iter().all(|&c| silent(c)) && !silent(n.ctrl[gated]) && n.freq[gated] > 0;
    for i in (1..gated + after as usize).rev() {
        if silent(n.ctrl[i - 1]) {
            (n.freq[i - 1], n.freq_at[i - 1]) = (n.freq[i], n.freq_at[i]);
        }
    }
}

/// How many calls after its gate a note may get its pitch, and from how many different
/// pitches, before and after, that is seen. PROVISIONAL: choices, not measurements.
const LATE_FRAMES: usize = 4;
const LATE_PITCHES: usize = 3;

/// Gives the first frames of a note the pitch that follows them, where they have that of
/// the note before: a player that sets the gate a call before it writes the pitch. How
/// far apart the two are belongs to the two notes, and every interval in the tune made an
/// instrument (Haakon 92: 106 of 160).
///
/// That is a habit of the player's, so nine in ten notes of a sound have to show it: one
/// note may well start where the last one ended. The pitch that follows has to differ from
/// note to note: a bass with a click of noise at a fixed pitch in its second frame starts
/// where the last note ended too, when it plays the same key again.
fn pass_over_late_pitch(notes: &mut [Note]) {
    let late = |n: &Note| n.freq[..gated_frames(n).min(n.freq.len())].iter().take(LATE_FRAMES).take_while(|&&freq| freq == n.before).count();
    let mut sounds: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, n) in notes.iter().enumerate().filter(|(_, n)| !n.ctrl.is_empty() && n.before > 0) {
        if let Some(shape) = shape(n, true) {
            sounds.entry(coarse_key(&shape)).or_default().push(i);
        }
    }
    for members in sounds.into_values() {
        let frames = (1..=LATE_FRAMES).rev().find(|&frames| members.iter().filter(|&&i| late(&notes[i]) >= frames).count() * 10 >= members.len() * 9);
        let Some(frames) = frames else { continue };
        let moved: Vec<usize> = members.into_iter().filter(|&i| late(&notes[i]) >= frames && gated_frames(&notes[i]).min(notes[i].freq.len()) > frames).collect();
        let differ: Vec<(u16, u16)> = moved.iter().map(|&i| (notes[i].before, notes[i].freq[frames])).filter(|(before, after)| before != after).collect();
        let pitches = |of: fn(&(u16, u16)) -> u16| differ.iter().map(of).collect::<BTreeSet<u16>>().len();
        if pitches(|pair| pair.0) < LATE_PITCHES || pitches(|pair| pair.1) < LATE_PITCHES {
            continue;
        }
        for i in moved {
            let (freq, at) = (notes[i].freq[frames], notes[i].freq_at[frames]);
            notes[i].freq[..frames].fill(freq);
            notes[i].freq_at[..frames].fill(at);
        }
    }
}

/// The pitch a note settles on, if that is not `root`, the one it starts on: most of
/// `frames` lie within half a semitone of it, and at least twice as many as lie that
/// near `root`. The demo tune's saw lead starts every note with one frame an octave up.
/// Of the register values that near, the one played most, then the lowest.
fn settled(n: &Note, frames: &[usize], root: u16) -> Option<u16> {
    let heard: Vec<u16> = frames.iter().take(SETTLE_FRAMES).map(|&i| n.freq[i]).collect();
    let near = |freq: u16| heard.iter().filter(|&&other| (semitones(other) - semitones(freq)).abs() <= 0.5).count();
    let most = heard.iter().copied().max_by_key(|&freq| (near(freq), std::cmp::Reverse(freq)))?;
    if near(most) * 10 < heard.len() * 6 || near(most) < 2 * near(root) || (semitones(most) - semitones(root)).abs() <= TIED_STEP {
        return None;
    }
    let count = |freq: u16| heard.iter().filter(|&&other| other == freq).count();
    heard.iter().copied().filter(|&freq| (semitones(freq) - semitones(most)).abs() <= 0.5).max_by_key(|&freq| (count(freq), std::cmp::Reverse(freq)))
}

/// How much of a note [settled] looks at.
const SETTLE_FRAMES: usize = 256;

/// Which instruments of a song are another one heard for less long: same in everything
/// but pitch movement, and for as many frames as any of its notes was read the movement
/// is the other's, within [RUNS_ON]. Per key of `clusters` that is one, the key of the
/// other. A vibrato that starts after ten frames is not heard in a note of eight, which
/// is still the same instrument. Its pulse width has to start at the same place too,
/// within [PULSE_OFF]. `heard` is the most frames read of a note of each.
fn joined(clusters: &HashMap<String, (usize, Vec<Patch>)>, heard: &HashMap<String, usize>) -> HashMap<String, String> {
    let mut alike: HashMap<String, Vec<&String>> = HashMap::new();
    for (key, (_, members)) in clusters {
        let mut shape = members[0].clone();
        shape.pitch = PitchProg::Steady;
        alike.entry(coarse_key(&shape)).or_default().push(key);
    }
    let mut into = HashMap::new();
    for mut keys in alike.into_values() {
        // The longest heard first: the others are looked for in those.
        keys.sort_by_key(|&key| (std::cmp::Reverse((heard[key], clusters[key].0)), key));
        let mut kept: Vec<(&String, usize)> = Vec::new();
        for key in keys {
            let (uses, members) = &clusters[key];
            let start = pulse_start(members);
            let same = |other: &String| pulse_start(&clusters[other].1).abs_diff(start) <= PULSE_OFF && (0..heard[key]).all(|frame| same_step(&clusters[other].1[0].pitch, &members[0].pitch, frame));
            // Where several play it, the one with most notes; of equals the first.
            let found = kept.iter_mut().filter(|(other, _)| same(other)).reduce(|best, next| if next.1 > best.1 { next } else { best });
            match found {
                Some((other, total)) => {
                    *total += uses;
                    into.insert(key.clone(), other.to_string());
                }
                None => kept.push((key, *uses)),
            }
        }
    }
    into
}

/// A part of a note while instruments are looked for: the frame it starts at, its cluster,
/// the register it counts from, and whether it starts a pitch movement of its own.
type Found = (usize, Option<String>, Option<u16>, bool);

/// How far a frame may be from what a vibrato that grows plays for it, in semitones, but
/// no more than half of how far the vibrato goes there; and the fewest instruments with
/// a pitch movement that one has to replace.
/// PROVISIONAL: choices, not measurements.
const SWELL_OFF: f64 = 0.2;
const SWELL_REPLACES: usize = 3;

/// Finds vibratos that grow ([Swell]) and makes one instrument of those that differ only in
/// what one of them does to another note. A table of such a vibrato fits one pitch, one
/// length, and one place in its round, which the players that do this let run on from
/// note to note: Mega Apocalypse had 58 instruments of two sounds. The round starts
/// where most of the notes have it, so that of the others is not kept.
///
/// An instrument is replaced whole or not at all, and only with at least
/// [SWELL_REPLACES] of them.
fn swells(notes: &[Note], clusters: &mut HashMap<String, (usize, Vec<Patch>)>, heard: &mut HashMap<String, usize>, found: &mut [Vec<Found>], ends: &[Vec<usize>]) {
    let mut alike: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (key, (_, members)) in clusters.iter() {
        alike.entry(coarse_key(&Patch { pitch: PitchProg::Steady, ..members[0].clone() })).or_default().insert(key.clone());
    }
    for mut keys in alike.into_values() {
        loop {
            let moving = |keys: &BTreeSet<String>| keys.iter().filter(|&key| clusters[key].1[0].pitch != PitchProg::Steady).count();
            if moving(&keys) < SWELL_REPLACES {
                break;
            }
            // The longest notes show the most of it.
            let mut longest: Vec<(usize, usize)> = (0..notes.len()).filter(|&i| found[i][0].1.as_ref().is_some_and(|key| keys.contains(key))).map(|i| (ends[i][0], i)).collect();
            longest.sort_by_key(|&(frames, i)| (std::cmp::Reverse(frames), i));
            let mut best: Option<(Swell, BTreeSet<String>, Vec<SwellPart>)> = None;
            for (i, swell) in longest.iter().take(8).filter_map(|&(frames, i)| Some((i, swell_of(&notes[i].freq[..frames])?))).flat_map(|(i, swells)| swells.into_iter().map(move |swell| (i, swell))) {
                // Their pulse widths have to start at the same place, as for [joined].
                let start = pulse_start(&clusters[found[i][0].1.as_ref().expect("it has a cluster")].1);
                let near: BTreeSet<String> = keys.iter().filter(|&key| pulse_start(&clusters[key].1).abs_diff(start) <= PULSE_OFF).cloned().collect();
                let (fit, parts) = swell_fits(notes, found, ends, &near, &swell);
                let frames = |parts: &[SwellPart]| parts.iter().map(|part| part.near).sum::<usize>();
                if moving(&fit) >= SWELL_REPLACES && best.as_ref().is_none_or(|(_, most, others)| (fit.len(), frames(&parts)) > (most.len(), frames(others))) {
                    best = Some((swell, fit, parts));
                }
            }
            let Some((mut swell, fit, parts)) = best else { break };

            let mut starts = vec![0usize; swell.period()];
            for part in parts.iter().filter(|part| part.starts.len() == 1) {
                starts[part.starts[0] as usize] += 1;
            }
            if let Some((start, _)) = starts.iter().enumerate().filter(|&(_, &count)| count > 0).max_by_key(|&(start, &count)| (count, std::cmp::Reverse(start))) {
                swell.start = start as u8;
            }
            let frames = parts.iter().map(|part| part.heard).max().unwrap_or(0);
            swell.frames = frames.min(255) as u8;
            // As for [joined], the pulse is that of the one heard longest.
            let longest = fit.iter().max_by_key(|&key| (heard[key], std::cmp::Reverse(key))).expect("some fit");
            let pulse = merge(&clusters[longest].1).pulse;
            let (mut uses, mut members) = (0, Vec::new());
            for key in &fit {
                let (count, patches) = clusters.remove(key).expect("it is one of them");
                heard.remove(key);
                uses += count;
                members.extend(patches.into_iter().map(|patch| Patch { name: "lead".to_string(), pulse: pulse.clone(), pitch: PitchProg::Swell(swell), ..patch }));
                keys.remove(key);
            }
            let key = coarse_key(&members[0]);
            for part in parts {
                let (_, cluster, root, restarts) = &mut found[part.note][part.part];
                (*cluster, *root, *restarts) = (Some(key.clone()), Some(part.root), part.restarts);
            }
            let into = clusters.entry(key.clone()).or_default();
            into.0 += uses;
            into.1.extend(members);
            let most = heard.entry(key).or_default();
            *most = frames.max(*most);
        }
    }
}

/// A part of a note that a [Swell] plays.
struct SwellPart {
    note: usize,
    part: usize,
    root: u16,
    restarts: bool,
    /// Where the count was at the start: the places that play the most frames.
    starts: Vec<u8>,
    /// How many frames those play.
    near: usize,
    /// Frames from where the vibrato started to the end of the part.
    heard: usize,
}

/// Which of the instruments `keys` have only notes that `swell` plays, whatever place in
/// its round it starts from, and those notes.
fn swell_fits(notes: &[Note], found: &[Vec<Found>], ends: &[Vec<usize>], keys: &BTreeSet<String>, swell: &Swell) -> (BTreeSet<String>, Vec<SwellPart>) {
    let mut fit = keys.clone();
    loop {
        let mut parts: Vec<SwellPart> = Vec::new();
        let mut out: BTreeSet<&String> = BTreeSet::new();
        for (i, n) in notes.iter().enumerate() {
            // The run of the part before, if the swell plays it: its start, and where in
            // the round it may have begun.
            let mut run: Option<(usize, Vec<u8>)> = None;
            for (j, (at, key, _, _)) in found[i].iter().enumerate() {
                let Some(key) = key.as_ref().filter(|key| fit.contains(*key)) else {
                    run = None;
                    continue;
                };
                let until = ends[i][j];
                let freq = &n.freq[*at..until];
                // Every start that plays it, with the root and the frames it plays.
                let from = |age: usize, starts: &[u8]| -> Option<Vec<(u8, u16, usize)>> {
                    let played: Vec<_> = starts.iter().filter_map(|&start| swell_root(freq, &Swell { start, ..*swell }, age).map(|(root, near)| (start, root, near))).collect();
                    (!played.is_empty()).then_some(played)
                };
                // Tied on, the vibrato runs on if it can.
                let on = run.take().and_then(|(began, starts)| from(*at - began, &starts).map(|played| (began, played, false)));
                let all: Vec<u8> = (0..swell.period() as u8).collect();
                match on.or_else(|| from(0, &all).map(|played| (*at, played, j > 0))) {
                    Some((began, played, restarts)) => {
                        let near = played.iter().map(|one| one.2).max().unwrap_or(0);
                        let closest = || played.iter().filter(|one| one.2 == near);
                        let root = closest().next().map_or(0, |one| one.1);
                        parts.push(SwellPart { note: i, part: j, root, restarts, starts: closest().map(|one| one.0).collect(), near, heard: until - began });
                        run = Some((began, played.iter().map(|one| one.0).collect()));
                    }
                    None => {
                        out.insert(key);
                    }
                }
            }
        }
        if out.is_empty() {
            return (fit, parts);
        }
        let out: Vec<String> = out.into_iter().cloned().collect();
        out.iter().for_each(|key| {
            fit.remove(key);
        });
    }
}

/// The register `freq` is counted from if `swell`, `age` frames after it started, plays it:
/// nine frames in ten close enough ([SWELL_OFF]). Also how many are.
fn swell_root(freq: &[u16], swell: &Swell, age: usize) -> Option<(u16, usize)> {
    let first = *freq.first().filter(|&&first| first > 0)? as f64;
    // first = root + count * (root * share + grown)
    let share = 2f64.powf(swell.depth as f64 / 1200.0) - 1.0;
    let count = swell.count_at(age) as f64;
    let root = ((first - count * swell.grown_at(age) as f64) / (1.0 + count * share)).round();
    if !(1.0..=65535.0).contains(&root) {
        return None;
    }
    let root_st = semitones(root as u16);
    let played: Vec<f64> = (0..freq.len()).map(|i| semitones(swell.register(root as u16, age + i).max(1))).collect();
    let widest = played.iter().map(|st| (st - root_st).abs()).fold(0.0, f64::max);
    let off = (widest / 2.0).clamp(0.05, SWELL_OFF);
    let near = freq.iter().zip(&played).filter(|&(&freq, st)| freq > 0 && (semitones(freq) - st).abs() <= off).count();
    (near * 10 >= freq.len() * 9).then_some((root as u16, near))
}

/// The vibratos that grow which a note from its start may play: one, with the delay it
/// shows and, where the count could have been at 0 in the last frame of that, one less.
/// None if it does not start with two frames at its pitch, or does not swing for
/// one and a half rounds after them and end a quarter wider.
fn swell_of(freq: &[u16]) -> Option<Vec<Swell>> {
    let root = *freq.first().filter(|&&root| root > 0)? as f64;
    let delay = freq.iter().take_while(|&&other| other as f64 == root).count();
    if delay < 2 || delay > 250 || freq.len() < delay + 6 {
        return None;
    }
    let off: Vec<f64> = freq.iter().map(|&other| other as f64 - root).collect();
    // As close as a tenth of a semitone, and a quarter of how far it goes.
    let widest = off.iter().map(|y| y.abs()).fold(0.0, f64::max);
    let close = (root * (2f64.powf(SWELL_OFF / 24.0) - 1.0)).min(widest / 4.0);
    let mut best: Option<(f64, Swell)> = None;
    for span in 1..=16i32 {
        let period = 2 * span as usize;
        if (freq.len() - delay) * 2 < period * 3 {
            break;
        }
        for low in -span..=0 {
            for start in 0..period {
                let shape = Swell { delay: delay as u8, low: low as i8, high: (low + span) as i8, start: start as u8, depth: 0, growth: 0, frames: 0 };
                // Least squares for off = count * (size + growth * frame).
                let (mut aa, mut ab, mut bb, mut ay, mut by) = (0.0, 0.0, 0.0, 0.0, 0.0);
                for (age, &y) in off.iter().enumerate().skip(delay) {
                    let a = shape.count_at(age) as f64;
                    let b = a * age as f64;
                    (aa, ab, bb, ay, by) = (aa + a * a, ab + a * b, bb + b * b, ay + a * y, by + b * y);
                }
                let det = aa * bb - ab * ab;
                if det <= 1e-6 {
                    continue;
                }
                let (size, growth) = ((ay * bb - by * ab) / det, (by * aa - ay * ab) / det);
                let (first, last) = (size + growth * delay as f64, size + growth * (freq.len() - 1) as f64);
                if growth <= 0.0 || first <= 0.0 || last < first * 1.25 || growth > 1000.0 || size <= -root / 2.0 {
                    continue;
                }
                let worst = off.iter().enumerate().skip(delay).map(|(age, &y)| (y - shape.count_at(age) as f64 * (size + growth * age as f64)).abs()).fold(0.0, f64::max);
                if worst <= close && best.as_ref().is_none_or(|(least, _)| worst < *least) {
                    let depth = (1200.0 * ((root + size) / root).log2()).round().clamp(-12000.0, 12000.0) as i16;
                    best = Some((worst, Swell { depth, growth: (growth * 16.0).round() as i16, ..shape }));
                }
            }
        }
    }
    let swell = best.filter(|(_, swell)| swell.growth > 0)?.1;
    let earlier = Swell { delay: swell.delay - 1, ..swell };
    let hidden = earlier.count_at(earlier.delay as usize) == 0;
    Some(if hidden { vec![swell, earlier] } else { vec![swell] })
}

/// How far apart the pulse widths of one instrument's notes may start, of 4096.
/// PROVISIONAL: a choice, not a measurement.
const PULSE_OFF: u16 = 0x80;

/// Where the pulse width of an instrument starts; its lower end if it swings.
fn pulse_start(members: &[Patch]) -> u16 {
    match merge(members).pulse {
        PulseProg::None => 0,
        PulseProg::Const(width) => width,
        PulseProg::Sweep { start, .. } | PulseProg::Wrap { start, .. } => start,
        PulseProg::Pwm { lo, .. } => lo,
    }
}

/// Whether two pitch programs play the same, within [RUNS_ON], `frame` frames into a
/// note. A slide is compared up to where it starts: what it does then is not in cents.
fn same_step(a: &PitchProg, b: &PitchProg, frame: usize) -> bool {
    match (a.step_at(frame), b.step_at(frame)) {
        (Some(PitchStep::Rel(a)), Some(PitchStep::Rel(b))) => (a as f64 - b as f64).abs() <= RUNS_ON * 100.0,
        (Some(PitchStep::Abs(a)), Some(PitchStep::Abs(b))) => a == b || (a > 0 && b > 0 && (semitones(a) - semitones(b)).abs() <= RUNS_ON),
        _ => false,
    }
}

/// What [cluster] makes of the notes.
struct Clustered {
    /// The instruments, most used first, each with how many notes it played.
    ranked: Vec<(Patch, usize)>,
    /// Per note, the notes it is in the song: itself, then every note tied on under its
    /// gate ([cuts], [departs]).
    parts_of: Vec<Vec<Part>>,
    /// Where the tune's scale lies ([scale_tuning]).
    tuning: i16,
}

/// Classifies every note and groups the results into instruments, most used first, each
/// with its note count; and for every note its parts and their instruments (None for a
/// note with no observed frame or no waveform program). `for_song`: as a song has them,
/// see [Extractor::finish_song].
fn cluster(notes: &[Note], for_song: bool, clock_hz: u32) -> Result<Clustered, String> {
    let tuning = scale_tuning(notes, clock_hz);
    // A note is read up to where it becomes another under the same gate.
    let cuts_of: Vec<Vec<usize>> = notes.iter().map(|n| if n.ctrl.is_empty() { Vec::new() } else { cuts(n) }).collect();
    // First what each note is apart from its pitch, so that notes of one instrument can
    // be compared frame by frame to find the frames played at a fixed pitch.
    let shapes: Vec<Option<Patch>> = notes.iter().map(|n| if n.ctrl.is_empty() { None } else { shape(n, for_song) }).collect();
    // A pitch a note only ends on is the instrument's, not the next note's written
    // ahead, if two notes of one shape move the same way from start to end and the note
    // after one of them starts on another pitch. The demo tune's snare and kick fall a
    // last step after their gates; six of the kick's 42 hits fall to the bass note
    // that follows, and are read as the rest are.
    let spans: Vec<(usize, usize)> = notes.iter().map(read_span).collect();
    // Per shape and movement: how many notes, and whether one is followed by another pitch.
    let mut endings: HashMap<(String, Vec<i32>), (usize, bool)> = HashMap::new();
    let ending = |i: usize| {
        let (kept, all) = spans[i];
        let shape = shapes[i].as_ref().filter(|_| kept < all)?;
        Some((coarse_key(shape), movement(&notes[i], all)?))
    };
    for i in 0..notes.len() {
        if let Some(key) = ending(i) {
            let seen = endings.entry(key).or_default();
            seen.0 += 1;
            seen.1 |= notes[i].next_freq.is_some_and(|next| next != notes[i].freq[spans[i].1 - 1]);
        }
    }
    let reads: Vec<usize> = (0..notes.len()).map(|i| if ending(i).and_then(|key| endings.get(&key)).is_some_and(|&(count, own)| count >= 2 && own) { spans[i].1 } else { spans[i].0 }).collect();
    let read = |i: usize| cuts_of[i].first().copied().unwrap_or(reads[i]);
    let mut alike: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, shape) in shapes.iter().enumerate() {
        if let Some(shape) = shape {
            alike.entry(coarse_key(shape)).or_default().push(i);
        }
    }
    // Per note, its frames at a fixed pitch.
    let mut fixed = vec![[false; FIXED_FRAMES]; notes.len()];
    for members in alike.into_values() {
        let reading: Vec<(&Note, usize)> = members.iter().map(|&i| (&notes[i], read(i))).collect();
        let mut of_members = vec![fixed_frames(&reading); members.len()];
        if for_song {
            fixed_apart(&reading, &mut of_members, |member, fixed| {
                let (n, frames) = reading[member];
                let pitch = pitch_program(n, fixed, frames, tuning, for_song, clock_hz).0;
                coarse_key(&Patch { pitch, ..shapes[members[member]].clone().expect("only notes with a shape are compared") })
            });
        }
        for (i, of_member) in members.into_iter().zip(of_members) {
            fixed[i] = of_member;
        }
    }

    // Classify, then cluster on a COARSE key: program shapes and classes identify an
    // instrument; per-note quantities (pulse width, cutoff) are performance data and
    // merge into the cluster as medians (a swept bass is ONE instrument, not one
    // cluster per cutoff value).
    let mut clusters: HashMap<String, (usize, Vec<Patch>)> = HashMap::new();
    // Per cluster, the most frames of one note that its pitch program was heard for.
    let mut heard: HashMap<String, usize> = HashMap::new();
    let mut hear = |key: &str, frames: usize| {
        let most = heard.entry(key.to_string()).or_default();
        *most = frames.max(*most);
    };
    // Per note, its parts: the frame each starts at, its cluster, its root.
    let mut found: Vec<Vec<Found>> = Vec::with_capacity(notes.len());
    // Per note, where each of its parts ends.
    let mut ends: Vec<Vec<usize>> = Vec::with_capacity(notes.len());
    for (i, (n, shape)) in notes.iter().zip(shapes).enumerate() {
        let Some(shape) = shape else {
            found.push(vec![(0, None, None, false)]);
            ends.push(vec![0]);
            continue;
        };
        // A note that is one note is read on after its gate, if the gate is short.
        let gated = if cuts_of[i].is_empty() { reads[i] } else { gated_frames(n) };
        let nowhere = [false; FIXED_FRAMES];
        let mut parts = Vec::new();
        let mut until_of = Vec::new();
        // The program of the part before, its cluster, and the frame it started at.
        let mut before: Option<(PitchProg, String, usize)> = None;
        let mut at = 0;
        while at < gated {
            let mut until = cuts_of[i].iter().copied().find(|&cut| cut > at).unwrap_or(gated);
            // A tied note the program before it plays, running on, is that instrument's.
            if let Some((program, key, from)) = &before {
                if let Some(root) = runs_on(n, program, *from, at, until) {
                    clusters.get_mut(key).expect("the part before is in it").0 += 1;
                    hear(key, until - from);
                    parts.push((at, Some(key.clone()), Some(root), false));
                    until_of.push(until);
                    at = until;
                    continue;
                }
            }
            let fixed = if at == 0 { &fixed[i] } else { &nowhere };
            let mut part = slice(n, at, until);
            let (mut pitch, mut role, mut root) = pitch_program(&part, fixed, until - at, tuning, for_song, clock_hz);
            // A loop the note then leaves: the part ends there, and is read again
            // without what follows.
            if let PitchProg::Table { steps, end: TableEnd::Loop(start) } = &pitch {
                // Only under the gate: a note of the song does not start after it.
                if let Some(left) = departs(&part.freq, *start, steps.len() - start).filter(|left| at + left < gated_frames(n)) {
                    until = at + left;
                    part = slice(n, at, until);
                    (pitch, role, root) = pitch_program(&part, fixed, until - at, tuning, for_song, clock_hz);
                }
            }
            let mut p = shape.clone();
            p.name = if p.filter.is_some() && role == "tone" { "bass" } else { role }.to_string();
            p.pitch = pitch.clone();
            let key = coarse_key(&p);
            let members = clusters.entry(key.clone()).or_default();
            members.0 += 1;
            members.1.push(p);
            hear(&key, until - at);
            parts.push((at, Some(key.clone()), root, at > 0));
            until_of.push(until);
            before = Some((pitch, key, at));
            at = until;
        }
        if parts.is_empty() {
            parts.push((0, None, None, false));
            until_of.push(0);
        }
        found.push(parts);
        ends.push(until_of);
    }
    if for_song {
        swells(notes, &mut clusters, &mut heard, &mut found, &ends);
        let into = joined(&clusters, &heard);
        // In key order: a joined instrument's medians do not depend on the HashMap's.
        let mut moved: Vec<&String> = into.keys().collect();
        moved.sort();
        for key in moved {
            let (uses, members) = clusters.remove(key).expect("a cluster is joined once");
            let other = clusters.get_mut(&into[key]).expect("joined to one that is kept");
            // A short note hears a pulse sweep only begin, as it does a vibrato: how far
            // and how fast it goes is taken from the notes heard longest.
            let pulse = merge(&other.1).pulse;
            other.0 += uses;
            other.1.extend(members.into_iter().map(|member| Patch { pulse: pulse.clone(), ..member }));
        }
        for (_, key, _, _) in found.iter_mut().flatten() {
            if let Some(other) = key.as_ref().and_then(|key| into.get(key)) {
                *key = Some(other.clone());
            }
        }
    }
    // Most used first; equal counts in key order, so the same tune always gives the same
    // list (a HashMap's own order changes from run to run).
    let mut keyed: Vec<(String, (usize, Vec<Patch>))> = clusters.into_iter().collect();
    keyed.sort_by(|a, b| b.1 .0.cmp(&a.1 .0).then_with(|| a.0.cmp(&b.0)));
    let mut rank_of: HashMap<&str, usize> = HashMap::new();
    let mut ranked = Vec::with_capacity(keyed.len());
    for (rank, (key, (uses, members))) in keyed.iter().enumerate() {
        let mut patch = merge(members);
        patch.name = format!("{}-{}", patch.name, rank + 1);
        rank_of.insert(key, rank);
        ranked.push((patch, *uses));
    }
    let parts_of = found.into_iter().map(|parts| parts.into_iter().map(|(at, key, root, restarts)| Part { at, patch: key.and_then(|key| rank_of.get(key.as_str()).copied()), root, restarts }).collect()).collect();
    if ranked.is_empty() {
        return Err("no instruments found (no gate-on events in the analyzed window)".into());
    }
    Ok(Clustered { ranked, parts_of, tuning })
}

/// Cluster identity: adsr + wave program shape (sustain counts normalized) + pulse KIND
/// + pitch class + filter mode/res. Excludes pulse-width and cutoff VALUES.
pub(crate) fn coarse_key(p: &Patch) -> String {
    // A program that goes on after the gate is played by the frame: its lengths count.
    let after_gate = p.wave.iter().any(|(control, _)| control & 1 == 0);
    let last = p.wave.len().saturating_sub(1);
    let wave: Vec<String> = p.wave.iter().enumerate().map(|(i, (c, n))| format!("{c:02X}x{}", if after_gate && i < last || p.wave_loop.is_some() { *n } else { (*n).min(3) })).collect();
    let again = p.wave_loop.map_or(String::new(), |from| format!("@{from}"));
    let pulse = match p.pulse {
        PulseProg::None => "none",
        PulseProg::Const(_) => "const",
        // A wrap is a sweep heard for long enough.
        PulseProg::Sweep { .. } | PulseProg::Wrap { .. } => "sweep",
        PulseProg::Pwm { .. } => "pwm",
    };
    let pitch = match &p.pitch {
        PitchProg::Steady => "steady".to_string(),
        PitchProg::Table { steps, end } => {
            // To the nearest semitone: the same movement from another note differs by
            // the few cents the tune's frequency table is off.
            let mut text: Vec<String> = steps
                .iter()
                .map(|step| match *step {
                    PitchStep::Rel(cents) => ((cents as f32 / 100.0).round() as i32).to_string(),
                    PitchStep::Abs(register) => format!("={}", semitones(register).round() as i32),
                })
                .collect();
            if *end == TableEnd::Hold {
                while text.len() > 1 && text[text.len() - 1] == text[text.len() - 2] {
                    text.pop();
                }
            }
            format!("tab{end:?}[{}]", text.join(","))
        }
        PitchProg::Arp { offsets, frames_per_step } => format!("arp{offsets:?}@{frames_per_step}"),
        PitchProg::Drum { .. } => "drum".to_string(),
        PitchProg::Vib { .. } => "vib".to_string(),
        // Not where in its round it starts, nor how long it was heard to grow.
        PitchProg::Swell(Swell { delay, low, high, depth, growth, .. }) => format!("swell{delay}:{low}:{high}:{depth}:{growth}"),
    };
    let filt = p.filter.as_ref().map(|f| format!("f{:02X}:{:X}", f.mode, f.res)).unwrap_or_else(|| "-".into());
    format!("{:04X}|{}{again}|{pulse}|{pitch}|{filt}|{:?}", p.adsr, wave.join(","), p.cut)
}

/// One patch per cluster: the program shape from the first member, numeric fields
/// (pulse width, cutoff) as medians over the members.
fn merge(members: &[Patch]) -> Patch {
    let mut p = members[0].clone();
    // The final (sustaining) wave entry's repeat count is meaningless; normalize.
    if let Some(last) = p.wave.last_mut().filter(|_| p.wave_loop.is_none()) {
        if last.1 >= 4 {
            last.1 = 1;
        }
    }
    let med = |mut v: Vec<i64>| -> i64 {
        v.sort_unstable();
        v[v.len() / 2]
    };
    p.pulse = match p.pulse {
        PulseProg::None => PulseProg::None,
        PulseProg::Const(_) => PulseProg::Const(med(members.iter().filter_map(|m| if let PulseProg::Const(x) = m.pulse { Some(x as i64) } else { None }).collect()) as u16),
        PulseProg::Sweep { .. } | PulseProg::Wrap { .. } => {
            let sweeps: Vec<(i64, i64)> = members.iter().filter_map(|m| if let PulseProg::Sweep { start, delta } | PulseProg::Wrap { start, delta } = m.pulse { Some((start as i64, delta as i64)) } else { None }).collect();
            let (start, delta) = (med(sweeps.iter().map(|sweep| sweep.0).collect()) as u16, med(sweeps.iter().map(|sweep| sweep.1).collect()) as i16);
            // One note that went round says what the instrument does at the end.
            if members.iter().any(|m| matches!(m.pulse, PulseProg::Wrap { .. })) {
                PulseProg::Wrap { start, delta }
            } else {
                PulseProg::Sweep { start, delta }
            }
        }
        PulseProg::Pwm { .. } => {
            let f = |pick: fn(&PulseProg) -> Option<i64>| med(members.iter().filter_map(|m| pick(&m.pulse)).collect());
            PulseProg::Pwm {
                lo: f(|p| if let PulseProg::Pwm { lo, .. } = p { Some(*lo as i64) } else { None }) as u16,
                hi: f(|p| if let PulseProg::Pwm { hi, .. } = p { Some(*hi as i64) } else { None }) as u16,
                delta: f(|p| if let PulseProg::Pwm { delta, .. } = p { Some(*delta as i64) } else { None }) as i16,
            }
        }
    };
    if p.filter.is_some() {
        let fcs: Vec<i64> = members.iter().filter_map(|m| m.filter.as_ref().map(|f| f.fc as i64)).collect();
        if let Some(f) = p.filter.as_mut() {
            f.fc = med(fcs) as u16;
        }
    }
    p
}

/// What a note's pitch does, the role that names its patch, and the frequency register
/// value the program counts from (None: the note has no frequency). `fixed` marks the
/// frames its instrument plays at a fixed pitch ([fixed_frames]); `gated` is how many
/// frames of the note are read; `tuning` is where the tune's scale lies ([scale_tuning]);
/// `settle` has the note counted from the pitch it settles on ([settled]).
///
/// Any movement is kept as a table of what was played while the gate was set. Where the
/// note comes round to the same register values again the table loops (an arpeggio, a
/// vibrato, either of them after a start that is played once); where it ends by moving
/// the register the same amount every frame the table ends in that slide; otherwise it
/// holds its last step.
fn pitch_program(n: &Note, fixed: &[bool; FIXED_FRAMES], gated: usize, tuning: i16, settle: bool, clock_hz: u32) -> (PitchProg, &'static str, Option<u16>) {
    let is_fixed = |i: usize| i < FIXED_FRAMES && fixed[i];
    let any_fixed = (0..gated).any(is_fixed);
    let noise = n.ctrl.iter().take(6).any(|c| c & 0x80 != 0);
    // The frames that can say which note this is: pitched ones that follow the note.
    let follows = |i: usize| !is_fixed(i) && n.freq[i] > 0;
    let pitched: Vec<usize> = (0..gated).filter(|&i| follows(i) && n.ctrl[i] & 0x80 == 0).collect();
    let candidates: Vec<usize> = if pitched.is_empty() { (0..gated).filter(|&i| follows(i)).collect() } else { pitched };
    let Some(&first) = candidates.first() else {
        if !any_fixed {
            return (PitchProg::Steady, "hit", middle_register(n));
        }
        // Every frame is at a fixed pitch: there is nothing to count from.
        let steps = (0..gated.min(TABLE_FRAMES)).map(|i| PitchStep::Abs(n.freq[i])).collect();
        return (PitchProg::Table { steps: held(steps), end: TableEnd::Hold }, "drum", middle_register(n));
    };
    let heard: Vec<f64> = (0..gated).filter(|&i| follows(i)).map(|i| semitones(n.freq[i])).collect();
    let span = heard.iter().cloned().fold(f64::MIN, f64::max) - heard.iter().cloned().fold(f64::MAX, f64::min);
    if !any_fixed && span <= 0.05 {
        return (PitchProg::Steady, if gated < 2 { "hit" } else { "tone" }, Some(n.freq[first]));
    }

    // A few pitches coming round again are an arpeggio, counted from its lowest note.
    // Anything else is counted from where it starts.
    let lowest = candidates.iter().copied().min_by_key(|&i| n.freq[i]).unwrap_or(first);
    let offsets: Vec<i32> = candidates.iter().take(16).map(|&i| (semitones(n.freq[i]) - semitones(n.freq[lowest])).round() as i32).collect();
    let mut distinct = offsets.clone();
    distinct.sort_unstable();
    distinct.dedup();
    // Coming round: more changes of pitch than there are pitches. A slide never returns.
    let changes = offsets.windows(2).filter(|pair| pair[0] != pair[1]).count();
    let cyclic = span >= 1.5 && (2..=6).contains(&distinct.len()) && changes >= 3 && changes >= distinct.len() && distinct.last().is_some_and(|&top| top <= 24);
    let mut root = n.freq[if cyclic { lowest } else { first }];
    if settle && !cyclic {
        root = settled(n, &candidates, root).unwrap_or(root);
    }
    // A note that starts off the scale glides in from the note before it (Comic Bakery:
    // 42 cents). The note is then the pitch it comes back to most, and of those the
    // one nearest the scale: a MIDI file has the note's number and not its tuning.
    let off = |freq: u16| register_pitch(freq, clock_hz).map_or(u16::MAX, |(_, cents)| off_scale(cents, tuning));
    if !cyclic && off(root) > ROOT_OFF {
        let count = |freq: u16| candidates.iter().filter(|&&i| n.freq[i] == freq).count();
        let rest = candidates.iter().map(|&i| n.freq[i]).filter(|&freq| count(freq) >= 2).max_by_key(|&freq| (count(freq), std::cmp::Reverse(off(freq))));
        if let Some(rest) = rest.filter(|&rest| off(rest) < off(root)) {
            root = rest;
        }
    }
    let step_at = |i: usize| {
        if is_fixed(i) {
            PitchStep::Abs(n.freq[i])
        } else if n.freq[i] == 0 {
            PitchStep::Rel(0)
        } else {
            PitchStep::Rel((100.0 * (semitones(n.freq[i]) - semitones(root))).round().clamp(-32000.0, 32000.0) as i16)
        }
    };
    let role = if noise || any_fixed {
        "drum"
    } else if span < 1.5 {
        "lead"
    } else {
        "slide"
    };

    // The shortest stretch that repeats to the end of the note, at least once, after
    // the shortest start. Register values are compared: a player's arpeggio or vibrato
    // returns to the same ones. A tail that only stays where it is, is not a loop.
    let repeats = |until: usize, times: usize| {
        (2..=TABLE_FRAMES.min(until / times)).find_map(|period| {
            let start = (period..until).rev().find(|&i| n.freq[i] != n.freq[i - period]).map_or(0, |i| i + 1 - period);
            let fits = start + period <= TABLE_FRAMES && until - start >= times * period;
            let moves = (start..start + period).any(|i| n.freq[i] != n.freq[start]);
            (fits && moves).then_some((start, period))
        })
    };
    // Failing that, one that repeats three times within what a table holds: a vibrato
    // on a note that moves on later is better kept swinging than stopped.
    let early = |times: usize| {
        (0..TABLE_FRAMES.min(gated)).find_map(|start| {
            (2..=(TABLE_FRAMES - start).min((gated - start) / times)).find(|&period| (start + period..start + times * period).all(|i| n.freq[i] == n.freq[i - period]) && (start..start + period).any(|i| n.freq[i] != n.freq[start])).map(|period| (start, period))
        })
    };
    // A note read on after its gate loops where it first does: what it does late in
    // its release, a player's own business between notes, is not the instrument.
    // Failing both in a note read on after its gate: a stretch from the start that the
    // rest follows for as long as it was read, two frames or more. A short arpeggio is
    // cut off by the next note before it has come round twice (Comic Bakery).
    let begun = || (2..gated.saturating_sub(1)).find(|&period| (period..gated).all(|i| n.freq[i] == n.freq[i - period]) && (0..period).any(|i| n.freq[i] != n.freq[0])).map(|period| (0, period));
    let looped = if gated > gated_frames(n) { early(3).or_else(|| repeats(gated, 2)).or_else(begun) } else { repeats(gated, 2).or_else(|| early(3)) };
    match looped {
        Some((start, period)) => {
            let role = if role == "slide" { "arp" } else { role };
            (PitchProg::Table { steps: (0..start + period).map(step_at).collect(), end: TableEnd::Loop(start) }, role, Some(root))
        }
        None => {
            // A register slide: the same amount every frame for three frames or more,
            // over 0.75 semitones or more of where it starts, to the end of the note or
            // to where the pitch then stays. A player may leave a frame out now and
            // then (Delta: one in eighty); more than one in eight is not a slide. The
            // table stops where the slide begins.
            let by = |i: usize| n.freq[i].wrapping_sub(n.freq[i - 1]) as i16;
            let last = (1..gated).rev().find(|&i| by(i) != 0).unwrap_or(0);
            if last >= 3 {
                let step = by(last);
                let mut start = (1..=last).rev().find(|&i| by(i) != step && by(i) != 0).unwrap_or(0);
                while start < last && by(start + 1) == 0 {
                    start += 1;
                }
                let left_out = (start + 1..=last).filter(|&i| by(i) == 0).count();
                let frames = last - start - left_out;
                // One that starts later than the note does has to go 1.5 semitones: the
                // first swing of a vibrato that the note ends in is not a slide.
                let travel = frames as f64 * step.unsigned_abs() as f64 / n.freq[start].max(1) as f64;
                let far = travel >= if start <= 2 { 0.044 } else { 0.0905 };
                if frames >= 3 && left_out * 8 <= frames && far && start < TABLE_FRAMES && frames <= u16::MAX as usize {
                    // Slid to the end of the note: it would have gone on.
                    let frames = if last + 1 == gated { 0 } else { frames as u16 };
                    return (PitchProg::Table { steps: (0..=start).map(step_at).collect(), end: TableEnd::Slide { step, frames } }, role, Some(root));
                }
            }
            let steps = held((0..gated.min(TABLE_FRAMES)).map(step_at).collect());
            if steps == [PitchStep::Rel(0)] {
                return (PitchProg::Steady, "tone", Some(root));
            }
            (PitchProg::Table { steps, end: TableEnd::Hold }, role, Some(root))
        }
    }
}

/// A table without the repeats of its last step, which is held anyway.
fn held(mut steps: Vec<PitchStep>) -> Vec<PitchStep> {
    while steps.len() > 1 && steps[steps.len() - 1] == steps[steps.len() - 2] {
        steps.pop();
    }
    steps
}

/// How long a waveform lasts, with the gate set, to be the one a note is held on.
const WAVE_HELD: u8 = 8;
/// The most steps a waveform program keeps.
const WAVE_STEPS: usize = 8;

/// The waveform program of a note that goes round the same steps for as long as it is
/// gated, and the step it goes back to: Mega Apocalypse puts a frame of noise into a bass
/// every sixth. It has to be heard twice, the second time up to where the note ends.
fn looped_wave(n: &Note) -> Option<(Vec<(u8, u8)>, u8)> {
    if ends_at_cut(n) {
        return None;
    }
    let mut runs: Vec<(u8, u8)> = Vec::new();
    for &control in &n.ctrl[..gated_frames(n).min(n.ctrl.len())] {
        match runs.last_mut() {
            Some((last, frames)) if *last == control => *frames = frames.saturating_add(1),
            _ => runs.push((control, 1)),
        }
    }
    for len in 2..=WAVE_STEPS {
        for from in 0..=len - 2 {
            let cycle = len - from;
            let again = |at: usize| {
                let (run, before) = (runs[at], runs[at - cycle]);
                run.0 == before.0 && (run.1 == before.1 || at + 1 == runs.len() && run.1 < before.1)
            };
            if runs.len() >= from + 2 * cycle && (len..runs.len()).all(again) {
                runs.truncate(len);
                return Some((runs, from as u8));
            }
        }
    }
    None
}

/// The pulse program of a note whose width moves by the same amount every frame, going
/// on from the other end of the range where it passes one. `widths` are the frames it
/// plays a pulse in and the register then: a frame of noise between two of them is
/// counted, which an average of the differences cannot do.
fn swept(widths: &[(usize, u16)]) -> Option<PulseProg> {
    const RANGE: i32 = 0x1000;
    // Per step: how far a frame, and whether the register went round in it.
    let steps: Vec<(Option<i32>, bool)> = widths
        .windows(2)
        .map(|pair| {
            let (frames, moved) = ((pair[1].0 - pair[0].0) as i32, pair[1].1 as i32 - pair[0].1 as i32);
            let short = (moved + RANGE / 2).rem_euclid(RANGE) - RANGE / 2;
            ((short % frames == 0).then_some(short / frames), short != moved)
        })
        .collect();
    let mut deltas: Vec<i32> = steps.iter().filter_map(|step| step.0).collect();
    deltas.sort_unstable();
    let delta = *deltas.get(deltas.len() / 2)?;
    let alike = deltas.iter().filter(|&&other| other == delta).count();
    let round = steps.iter().any(|&(step, round)| round && step == Some(delta));
    // Without having gone round it could as well be a swing about to turn.
    if delta == 0 || steps.len() < 3 || if round { alike * 10 < steps.len() * 9 } else { alike < steps.len() } {
        return None;
    }
    let mut starts: Vec<i32> = widths.iter().map(|&(frame, width)| (width as i32 - delta * frame as i32).rem_euclid(RANGE)).collect();
    starts.sort_unstable();
    // A note that starts with noise may have gone round before its first pulse: a sweep
    // from there would stop at the end of the range and stay.
    let round = round || !(0..RANGE).contains(&(widths[0].1 as i32 - delta * widths[0].0 as i32));
    let (start, delta) = (starts[starts.len() / 2] as u16, delta as i16);
    Some(if round { PulseProg::Wrap { start, delta } } else { PulseProg::Sweep { start, delta } })
}

/// Everything about a note's patch but its pitch program and name: envelope, waveform
/// program, pulse program and filter (the classifier from the analysis pass, simplified
/// to what PatchSynth can express). `for_song` also looks for a waveform program that
/// loops ([looped_wave]) and a pulse sweep that wraps ([swept]).
fn shape(n: &Note, for_song: bool) -> Option<Patch> {
    // Wave program: runs of the same control byte, up to the one that is held. With
    // the gate set that is the first to last WAVE_HELD frames (a shorter one is a step:
    // Cybernoid II plays saw, pulse for four frames, saw). After the gate is cleared
    // four frames are enough, so that what a player does to end a note stays out.
    let mut wave: Vec<(u8, u8)> = Vec::new();
    for &c in &n.ctrl {
        match wave.last_mut() {
            Some((v, cnt)) if *v == c => *cnt = cnt.saturating_add(1),
            _ => wave.push((c, 1)),
        }
    }
    if let Some(pos) = wave.iter().position(|&(control, frames)| frames >= if control & 1 == 1 { WAVE_HELD } else { 4 }) {
        wave.truncate(pos + 1);
    }
    wave.truncate(WAVE_STEPS);
    // What a player does to end a note stays out: from the first step after the gate
    // that sets the test bit or selects no waveform, nothing is kept.
    if let Some(pos) = wave.iter().position(|&(control, _)| control & 1 == 0 && (control & 0x08 != 0 || control & 0xF0 == 0)) {
        wave.truncate(pos.max(1));
    }
    // A step after the gate is kept where it changes the waveform, ring or sync: a
    // drum gated for one frame plays noise and then a tone after it. One that only
    // clears the gate is the release itself.
    // A note that ends at its cut is held past its gate: there the step that clears
    // the gate is the program's.
    let held_on = ends_at_cut(n);
    while wave.len() > 1 && wave[wave.len() - 1].0 & 1 == 0 && wave[wave.len() - 1].0 & 0xFE == wave[wave.len() - 2].0 & 0xFE && !(held_on && wave[wave.len() - 2].0 & 1 == 1) {
        wave.pop();
    }
    if wave.is_empty() {
        return None;
    }
    let mut wave_loop = None;
    if let Some((looped, from)) = looped_wave(n).filter(|_| for_song) {
        (wave, wave_loop) = (looped, Some(from));
    }

    // Pulse program from the pw trajectory while a pulse waveform is selected.
    // Read while the gate is set and for the frame after: later the width is whatever
    // the player leaves it at, or the next note's (Parallax). A note gated for a frame
    // or two has all its sound after the gate, and is read as far as its pitch is.
    let read = if gated_frames(n) < 3 { read_frames(n).max(gated_frames(n) + 1) } else { gated_frames(n) + 1 };
    let widths: Vec<(usize, u16)> = n.pw.iter().zip(&n.ctrl).enumerate().take(read).filter(|(_, (_, c))| **c & 0x40 != 0).map(|(frame, (p, _))| (frame, *p)).collect();
    let pws: Vec<u16> = widths.iter().map(|width| width.1).collect();
    let pulse = if pws.is_empty() {
        PulseProg::None
    } else {
        let (lo, hi) = (*pws.iter().min().unwrap(), *pws.iter().max().unwrap());
        if hi - lo < 0x10 {
            PulseProg::Const(pws[0])
        } else if let Some(sweep) = swept(&widths).filter(|_| for_song) {
            sweep
        } else {
            let d: Vec<i32> = pws.windows(2).map(|p| p[1] as i32 - p[0] as i32).collect();
            let flips = d.windows(2).filter(|p| p[0] != 0 && p[1] != 0 && (p[0] > 0) != (p[1] > 0)).count();
            let step = (d.iter().map(|x| x.abs()).sum::<i32>() / d.len().max(1) as i32).clamp(1, 512) as i16;
            if flips >= 1 {
                PulseProg::Pwm { lo, hi, delta: step }
            } else if d.iter().sum::<i32>() >= 0 {
                PulseProg::Sweep { start: lo, delta: step }
            } else {
                PulseProg::Sweep { start: hi, delta: -step }
            }
        }
    };

    let filter = if n.routed && n.mode != 0 {
        Some(FilterProg {
            // All of them: tunes set two at once (Bionic Commando, Cybernoid II).
            mode: n.mode & 0x70,
            fc: n.fc,
            res: n.res,
        })
    } else {
        None
    };

    // A note that ends at its cut is cut by its note-off.
    let cut = n.cut.map(|(frames, value, _)| (if held_on { 0 } else { frames.min(255) as u8 }, value));
    Some(Patch { name: String::new(), adsr: n.adsr, wave, wave_loop, pulse, pitch: PitchProg::Steady, filter, cut })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A header for code loaded and initialised at $1000. `play` 0 is the RSID form.
    fn header(magic: &[u8; 4], play: u16) -> Vec<u8> {
        let mut b = vec![0u8; 0x7C];
        b[0..4].copy_from_slice(magic);
        b[4..6].copy_from_slice(&2u16.to_be_bytes());
        b[6..8].copy_from_slice(&0x7Cu16.to_be_bytes());
        b[8..10].copy_from_slice(&0x1000u16.to_be_bytes());
        b[10..12].copy_from_slice(&0x1000u16.to_be_bytes());
        b[12..14].copy_from_slice(&play.to_be_bytes());
        b[14..16].copy_from_slice(&1u16.to_be_bytes());
        b[16..18].copy_from_slice(&1u16.to_be_bytes());
        b
    }

    /// One instrument, hand-assembled: every 16 calls a pulse note on voice 1 with ADSR
    /// $48A9 and pulse width $800, gate off 8 calls later.
    #[rustfmt::skip]
    const PLAY: [u8; 49] = [
        0xE6, 0x20, 0xA5, 0x20, 0x29, 0x0F, 0xD0, 0x1F, // INC $20; LDA $20; AND #$0F; BNE off
        0xA9, 0x48, 0x8D, 0x05, 0xD4,                   // LDA #$48; STA $D405
        0xA9, 0xA9, 0x8D, 0x06, 0xD4,                   // LDA #$A9; STA $D406
        0xA9, 0x00, 0x8D, 0x00, 0xD4,                   // LDA #$00; STA $D400
        0xA9, 0x1C, 0x8D, 0x01, 0xD4,                   // LDA #$1C; STA $D401
        0xA9, 0x08, 0x8D, 0x03, 0xD4,                   // LDA #$08; STA $D403
        0xA9, 0x41, 0x8D, 0x04, 0xD4, 0x60,             // LDA #$41; STA $D404; RTS
        0xC9, 0x08, 0xD0, 0x05,                         // off: CMP #$08; BNE done
        0xA9, 0x40, 0x8D, 0x04, 0xD4,                   // LDA #$40; STA $D404
        0x60,                                           // done: RTS
    ];

    /// The instrument as a PSID: play at $1020, called once a frame.
    pub(crate) fn psid() -> Vec<u8> {
        let mut b = header(b"PSID", 0x1020);
        let mut image = vec![0xEA; 0x20];
        image[..6].copy_from_slice(&[0xA9, 0x0F, 0x8D, 0x18, 0xD4, 0x60]); // LDA #$0F; STA $D418; RTS
        b.extend_from_slice(&image);
        b.extend_from_slice(&PLAY);
        b
    }

    /// The same instrument as an RSID: init hooks $0314, and the handler at $1010 calls
    /// the routine and leaves through the system handler.
    fn rsid() -> Vec<u8> {
        let mut b = header(b"RSID", 0);
        let mut image = vec![0xEA; 0x20];
        #[rustfmt::skip]
        let init = [
            0x78,                         // SEI
            0xA9, 0x10, 0x8D, 0x14, 0x03, // LDA #<handler; STA $0314
            0xA9, 0x10, 0x8D, 0x15, 0x03, // LDA #>handler; STA $0315
            0x58, 0x60,                   // CLI; RTS
        ];
        image[..init.len()].copy_from_slice(&init);
        image[0x10..0x16].copy_from_slice(&[0x20, 0x20, 0x10, 0x4C, 0x31, 0xEA]); // JSR $1020; JMP $EA31
        b.extend_from_slice(&image);
        b.extend_from_slice(&PLAY);
        b
    }

    #[test]
    fn one_instrument_comes_out_as_one_patch() {
        let ranked = extract(&psid(), 0, 4.0, 8).unwrap();
        assert_eq!(ranked.len(), 1);
        let (patch, notes) = &ranked[0];
        // 200 frames, a note every 16.
        assert_eq!(*notes, 12);
        assert_eq!(patch.adsr, 0x48A9);
        assert_eq!(patch.wave.first().map(|step| step.0), Some(0x41));
        assert!(patch.to_line().starts_with("patch tone-1 48A9 41 const:800 steady"), "{}", patch.to_line());
    }

    #[test]
    fn stepping_gives_the_same_result_as_one_call() {
        let whole = extract(&psid(), 0, 4.0, 8).unwrap();
        for frames in [1, 7, 64, 1000] {
            let mut extractor = Extractor::new(&psid(), 0, 4.0, 8).unwrap();
            let mut last = 0.0;
            let mut steps = 0;
            loop {
                let progress = extractor.step(frames);
                assert!(progress >= last && progress <= 1.0, "progress went from {last} to {progress}");
                last = progress;
                steps += 1;
                if progress >= 1.0 {
                    break;
                }
                assert!(steps < 10_000, "never finished");
            }
            // 4 s is 200 frames and a little: a small step cannot finish in one call.
            assert!(frames >= 1000 || steps > 1);
            // Stepping a finished run changes nothing.
            assert_eq!(extractor.step(50), 1.0);
            assert_eq!(extractor.finish().unwrap(), whole, "steps of {frames}");
        }
    }

    #[test]
    fn finishing_early_reports_what_was_played_so_far() {
        let mut extractor = Extractor::new(&psid(), 0, 4.0, 8).unwrap();
        let progress = extractor.step(50);
        assert!(progress > 0.2 && progress < 0.3, "{progress}");
        let early = extractor.finish().unwrap();
        assert_eq!(early.len(), 1);
        // Notes start on calls 16, 32 and 48.
        assert_eq!(early[0].1, 3);
        assert_eq!(early[0].0.adsr, 0x48A9);
    }

    #[test]
    fn an_rsid_tune_is_played_through_its_own_interrupt_handler() {
        // The PSID host would never call this tune: its header has no play address.
        let ranked = extract(&rsid(), 0, 4.0, 8).unwrap();
        assert!(!ranked.is_empty());
        let (patch, notes) = &ranked[0];
        assert_eq!(patch.adsr, 0x48A9);
        assert_eq!(patch.wave.first().map(|step| step.0), Some(0x41));
        // The system interrupt runs faster than the PAL frame, so there are at least as
        // many notes as the once-a-frame PSID plays in the same time.
        assert!(*notes >= 12, "{notes}");
        // The limit on the number of patches holds here too.
        assert_eq!(extract(&rsid(), 0, 4.0, 1).unwrap().len(), 1);
    }

    /// Two instruments on voice 1, taking turns: [PLAY] with the waveform chosen by bit 4
    /// of the call counter, pulse ($41) on calls 16, 48, 80 and saw ($21) on 32, 64, 96.
    #[rustfmt::skip]
    const PLAY_TWO: [u8; 61] = [
        0xE6, 0x20, 0xA5, 0x20, 0x29, 0x0F, 0xD0, 0x2B, // INC $20; LDA $20; AND #$0F; BNE off
        0xA9, 0x48, 0x8D, 0x05, 0xD4,                   // LDA #$48; STA $D405
        0xA9, 0xA9, 0x8D, 0x06, 0xD4,                   // LDA #$A9; STA $D406
        0xA9, 0x00, 0x8D, 0x00, 0xD4,                   // LDA #$00; STA $D400
        0xA9, 0x1C, 0x8D, 0x01, 0xD4,                   // LDA #$1C; STA $D401
        0xA9, 0x08, 0x8D, 0x03, 0xD4,                   // LDA #$08; STA $D403
        0xA5, 0x20, 0x29, 0x10, 0xF0, 0x06,             // LDA $20; AND #$10; BEQ saw
        0xA9, 0x41, 0x8D, 0x04, 0xD4, 0x60,             // LDA #$41; STA $D404; RTS
        0xA9, 0x21, 0x8D, 0x04, 0xD4, 0x60,             // saw: LDA #$21; STA $D404; RTS
        0xC9, 0x08, 0xD0, 0x05,                         // off: CMP #$08; BNE done
        0xA9, 0x40, 0x8D, 0x04, 0xD4,                   // LDA #$40; STA $D404
        0x60,                                           // done: RTS
    ];

    pub(crate) fn psid_two() -> Vec<u8> {
        let mut b = header(b"PSID", 0x1020);
        let mut image = vec![0xEA; 0x20];
        image[..6].copy_from_slice(&[0xA9, 0x0F, 0x8D, 0x18, 0xD4, 0x60]);
        b.extend_from_slice(&image);
        b.extend_from_slice(&PLAY_TWO);
        b
    }

    const FRAME: u64 = crate::PAL_FRAME_CYCLES;

    #[test]
    fn an_ntsc_tune_is_extracted_on_the_ntsc_machine() {
        let mut bytes = psid();
        bytes[0x77] = 0x02 << 2; // the header says NTSC
        let (pal, ntsc) = (extract_song(&psid(), 0, 4.0).unwrap(), extract_song(&bytes, 0, 4.0).unwrap());
        assert_eq!((ntsc.clock_hz, ntsc.frame_cycles as u64), (sid_core::NTSC_CLOCK_HZ, crate::Video::Ntsc.frame_cycles()));
        // Four seconds are four seconds of that clock, and hold a fifth more calls.
        assert!(ntsc.duration_cycles >= 4 * ntsc.clock_hz as u64 && ntsc.duration_cycles < 4 * ntsc.clock_hz as u64 + ntsc.frame_cycles as u64);
        assert!(ntsc.notes.len() > pal.notes.len());
        // The same registers are 65 cents higher on the faster clock.
        for (low, high) in pal.notes.iter().zip(&ntsc.notes) {
            let cents = |note: &SongNote| note.root.unwrap() as i32 * 100 + note.tuning_cents as i32;
            assert!((cents(high) - cents(low) - 65).abs() <= 1, "{} then {}", cents(low), cents(high));
        }
        // Replayed on that clock it is the tune again.
        let original = crate::recon::original(&bytes, 0, ntsc.duration_cycles).unwrap();
        let report = crate::recon::compare(&ntsc, &original, &crate::recon::replay(&ntsc));
        assert!(report.pitch.fraction() > 0.99 && report.gate.fraction() > 0.99, "{report}");
    }

    #[test]
    fn a_song_has_every_note_with_its_time_voice_pitch_and_instrument() {
        let song = extract_song(&psid(), 0, 4.0).unwrap();
        assert_eq!(song.clock_hz, 985_248);
        assert!(song.duration_cycles >= 4 * 985_248 && song.duration_cycles < 4 * 985_248 + FRAME);
        // The same instrument list as the patch extraction.
        let ranked = extract(&psid(), 0, 4.0, 8).unwrap();
        assert_eq!(song.patches, ranked.iter().map(|(patch, _)| patch.clone()).collect::<Vec<_>>());
        assert_eq!(song.notes.len(), 12);
        for (i, note) in song.notes.iter().enumerate() {
            assert_eq!((note.voice, note.patch), (0, Some(0)), "note {i}");
            // Register $1C00 is 420.9 Hz: G#4, 23 cents sharp.
            assert_eq!((note.root, note.tuning_cents), (Some(68), 23), "note {i}");
            // The gate is set on one call and cleared eight calls later. The two writes
            // sit at different places in the routine, so the length is not exact.
            let length = note.end_cycle - note.start_cycle;
            assert!(length.abs_diff(8 * FRAME) < 100, "note {i} is {length} cycles long");
        }
        // A note every 16 calls, timed by the gate write, not by the frame.
        assert!(song.notes[0].start_cycle > 14 * FRAME && song.notes[0].start_cycle < 17 * FRAME);
        assert_ne!(song.notes[0].start_cycle % FRAME, 0);
        for pair in song.notes.windows(2) {
            assert_eq!(pair[1].start_cycle - pair[0].start_cycle, 16 * FRAME);
        }
        // The same tune gives the same song.
        assert_eq!(extract_song(&psid(), 0, 4.0).unwrap(), song);
        // And the same notes through its own interrupt handler, on the other host.
        let rsid_song = extract_song(&rsid(), 0, 4.0).unwrap();
        assert!(rsid_song.notes.len() >= 12);
        assert!(rsid_song.notes.iter().all(|note| note.voice == 0 && note.root == Some(68) && note.patch.is_some()));
    }

    #[test]
    fn a_note_still_sounding_ends_where_the_run_ends() {
        let mut extractor = Extractor::new(&psid(), 0, 4.0, 8).unwrap();
        extractor.step(50);
        let song = extractor.finish_song().unwrap();
        assert_eq!(song.duration_cycles, 50 * FRAME);
        // Notes start on calls 16, 32 and 48; the third has not been released.
        assert_eq!(song.notes.len(), 3);
        assert!(song.notes[1].end_cycle < song.duration_cycles);
        assert_eq!(song.notes[2].end_cycle, song.duration_cycles);
        assert_eq!(song.notes[2].patch, Some(0));
    }

    #[test]
    fn a_song_keeps_the_instruments_the_patch_limit_leaves_out() {
        // Asked for one patch, the extraction gives one, as before.
        let ranked = extract(&psid_two(), 0, 4.0, 1).unwrap();
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].1, 6);
        // The song has both, and every note has one of them.
        let mut extractor = Extractor::new(&psid_two(), 0, 4.0, 1).unwrap();
        while extractor.step(64) < 1.0 {}
        let song = extractor.finish_song().unwrap();
        assert_eq!(song.patches.len(), 2);
        assert_eq!(song.patches[0], ranked[0].0);
        // Equal counts come out in key order: the saw ($21) before the pulse ($41).
        assert_eq!((song.patches[0].wave[0].0, song.patches[1].wave[0].0), (0x21, 0x41));
        assert_eq!((song.patches[0].name.as_str(), song.patches[1].name.as_str()), ("tone-1", "tone-2"));
        // Two instruments sharing one voice, taking turns from call 16 (pulse).
        assert_eq!(song.notes.len(), 12);
        for (i, note) in song.notes.iter().enumerate() {
            assert_eq!(note.voice, 0);
            assert_eq!(note.patch, Some(if i % 2 == 0 { 1 } else { 0 }), "note {i}");
        }
    }

    /// A tune that plays one scripted voice: on call N it writes `freq_hi[N % 64]` to the
    /// frequency high byte and `control[N % 64]` to the control register of voice 1. The
    /// first call uses index 1. Init sets volume, pulse width and a fast envelope.
    pub(crate) fn scripted(freq_hi: &[u8; 64], control: &[u8; 64]) -> Vec<u8> {
        let mut b = header(b"PSID", 0x1020);
        let mut image = vec![0xEA; 0xC0];
        #[rustfmt::skip]
        let init = [
            0xA9, 0x0F, 0x8D, 0x18, 0xD4, // LDA #$0F; STA $D418
            0xA9, 0x08, 0x8D, 0x03, 0xD4, // LDA #$08; STA $D403
            0xA9, 0x00, 0x8D, 0x05, 0xD4, // LDA #$00; STA $D405
            0xA9, 0xF0, 0x8D, 0x06, 0xD4, // LDA #$F0; STA $D406
            0x60,                         // RTS
        ];
        image[..init.len()].copy_from_slice(&init);
        #[rustfmt::skip]
        let play = [
            0xE6, 0x20, 0xA5, 0x20, 0x29, 0x3F, 0xAA, // INC $20; LDA $20; AND #$3F; TAX
            0xBD, 0x40, 0x10, 0x8D, 0x01, 0xD4,       // LDA $1040,X; STA $D401
            0xBD, 0x80, 0x10, 0x8D, 0x04, 0xD4,       // LDA $1080,X; STA $D404
            0x60,                                     // RTS
        ];
        image[0x20..0x20 + play.len()].copy_from_slice(&play);
        image[0x40..0x80].copy_from_slice(freq_hi);
        image[0x80..0xC0].copy_from_slice(control);
        b.extend_from_slice(&image);
        b
    }

    /// The song of the first `calls` calls of a tune.
    fn song_of(tune: &[u8], calls: u32) -> Song {
        let mut extractor = Extractor::new(tune, 0, 60.0, 8).unwrap();
        extractor.step(calls);
        extractor.finish_song().unwrap()
    }

    fn midi_notes(song: &Song) -> Vec<(u8, u8, u64, u64)> {
        let midi = crate::midi::to_midi(song, crate::midi::Layout::ByPatch);
        assert_eq!(midi.left_out, 0);
        crate::midi::read::file(&midi.bytes).tracks.into_iter().flat_map(|track| track.notes).collect()
    }

    #[test]
    fn an_arpeggio_is_one_note_with_an_arpeggio_patch() {
        // 24 calls of a saw stepping through a major chord a call at a time, then off.
        let (mut freq_hi, mut control) = ([0x1C; 64], [0x20; 64]);
        for call in 1..=24 {
            freq_hi[call] = [0x1C, 0x23, 0x2A][(call - 1) % 3];
            control[call] = 0x21;
        }
        let song = song_of(&scripted(&freq_hi, &control), 60);
        assert_eq!(song.notes.len(), 1);
        // The chord as it was played, a step a frame: 386 and 702 cents are what the two
        // register values come to.
        assert_eq!(song.patches[0].pitch, PitchProg::Table { steps: vec![PitchStep::Rel(0), PitchStep::Rel(386), PitchStep::Rel(702)], end: TableEnd::Loop(0) });
        assert!(song.patches[0].name.starts_with("arp"));
        // Named after the chord's lowest note, which the patch's offsets count from.
        assert_eq!(song.notes[0].root, register_pitch(0x1C00, song.clock_hz).map(|pitch| pitch.0));
        assert_eq!(song.notes[0].root, Some(68));
        // In the file: one key held for 24 calls, not 24 keys.
        let notes = midi_notes(&song);
        assert_eq!(notes.len(), 1);
        let (channel, key, start, end) = notes[0];
        assert_eq!((channel, key), (0, 68));
        assert!((end - start).abs_diff(24 * 20) <= 2, "{start} to {end}");
        // With chords as notes, the three keys for as long, on a sound that holds them.
        let chords = song.with_chords_as_notes();
        assert_eq!(midi_notes(&chords), [(0, 68, start, end), (0, 72, start, end), (0, 75, start, end)]);
        assert_eq!(chords.patches[0].pitch, PitchProg::Steady);
    }

    /// Notes of a pulse on voice 1, one after another with eight calls between them: the
    /// frequency high byte and control of every call the gate is set for.
    fn notes_of(notes: &[&[(u8, u8)]]) -> Song {
        let (mut freq_hi, mut control) = ([0x1C; 64], [0x40; 64]);
        let mut call = 1;
        for note in notes {
            for &(hi, ctrl) in *note {
                (freq_hi[call], control[call]) = (hi, ctrl);
                call += 1;
            }
            let rest = freq_hi[call - 1];
            freq_hi[call..call + 8].fill(rest);
            call += 8;
        }
        song_of(&scripted(&freq_hi, &control), 60)
    }

    #[test]
    fn a_note_is_named_after_the_pitch_it_settles_on() {
        // One call an octave up, then the note.
        let mut note = [(0x1C, 0x41); 12];
        note[0].0 = 0x38;
        let song = notes_of(&[&note]);
        assert_eq!(song.notes[0].root, Some(68));
        assert_eq!(song.patches[0].pitch, PitchProg::Table { steps: vec![PitchStep::Rel(1200), PitchStep::Rel(0)], end: TableEnd::Hold });
        // Half the note on each pitch settles nothing: the first names it.
        note[..6].fill((0x38, 0x41));
        assert_eq!(notes_of(&[&note]).notes[0].root, Some(80));
    }

    #[test]
    fn a_frame_that_makes_no_sound_says_nothing_about_the_pitch() {
        // The test bit for one call, the register still on another note each time.
        let (mut low, mut high) = ([(0x1C, 0x41); 12], [(0x1C, 0x41); 12]);
        (low[0], high[0]) = ((0x10, 0x49), (0x30, 0x49));
        let song = notes_of(&[&low, &high]);
        assert_eq!(song.patches.len(), 1, "{:?}", song.patches);
        assert_eq!(song.patches[0].pitch, PitchProg::Steady);
        assert!(song.notes.iter().all(|note| note.root == Some(68)), "{:?}", song.notes);
    }

    #[test]
    fn a_pitch_written_after_the_gate_is_not_a_movement() {
        // The first frame of every note is still at the pitch of the one before.
        let note = |before: u8, hi: u8| [vec![(before, 0x21)], vec![(hi, 0x21); 5]].concat();
        let song = notes_of(&[&note(0x20, 0x20), &note(0x20, 0x30), &note(0x30, 0x18), &note(0x18, 0x26)]);
        assert_eq!((song.patches.len(), &song.patches[0].pitch), (1, &PitchProg::Steady), "{:?}", song.patches);
        assert_eq!(song.notes.iter().map(|note| note.root.unwrap()).collect::<Vec<u8>>(), [71, 78, 66, 74]);
        // A click of noise at one pitch in the second frame, under notes whose pitch is
        // written ahead of the gate: the first frame is the note's own.
        let bass = |hi: u8| [vec![(hi, 0x21), (0x40, 0x81)], vec![(hi, 0x21); 4]].concat();
        let song = notes_of(&[&bass(0x20), &bass(0x20), &bass(0x20), &bass(0x20)]);
        assert_eq!(song.patches.len(), 1, "{:?}", song.patches);
        assert!(matches!(&song.patches[0].pitch, PitchProg::Table { steps, .. } if steps[0] == PitchStep::Rel(0)), "{:?}", song.patches);
        // A note that starts from the pitch before it once, where others do not, does move.
        let song = notes_of(&[&note(0x40, 0x20), &note(0x20, 0x30), &note(0x60, 0x18), &note(0x50, 0x26)]);
        assert!(song.patches.iter().any(|patch| patch.pitch != PitchProg::Steady), "{:?}", song.patches);
    }

    #[test]
    fn a_short_note_is_the_instrument_of_the_long_one_it_begins_like() {
        // Ten calls of one pitch, then a step every call: the short note ends before it.
        let mut long = [(0x1C, 0x41); 18];
        for (i, step) in long[10..].iter_mut().enumerate() {
            step.0 = [0x1D, 0x1C, 0x1B, 0x1C][i % 4];
        }
        let song = notes_of(&[&long, &long[..9]]);
        assert_eq!((song.notes.len(), song.patches.len()), (2, 1), "{:?}", song.patches);
        assert!(matches!(song.patches[0].pitch, PitchProg::Table { .. }));
        // As long, and not the same movement: another instrument.
        let song = notes_of(&[&long, &[(0x1C, 0x41); 18]]);
        assert_eq!(song.patches.len(), 2, "{:?}", song.patches);
    }

    #[test]
    fn a_waveform_that_comes_round_is_a_loop() {
        // A frame of noise every fourth under a held pulse, to the middle of a round.
        let long: Vec<(u8, u8)> = (0..22).map(|call| (0x1C, if call % 4 == 1 { 0x81 } else { 0x41 })).collect();
        let tune = |note: &[(u8, u8)]| {
            let (mut freq_hi, mut control) = ([0x1C; 64], [0x40; 64]);
            for (call, &(hi, ctrl)) in note.iter().enumerate() {
                (freq_hi[call + 1], control[call + 1]) = (hi, ctrl);
            }
            scripted(&freq_hi, &control)
        };
        let song = song_of(&tune(&long), 60);
        assert_eq!((&song.patches[0].wave[..], song.patches[0].wave_loop), (&[(0x41, 1), (0x81, 1), (0x41, 3)][..], Some(1)));
        let (written, replayed) = (crate::recon::original(&tune(&long), 0, song.duration_cycles).unwrap(), crate::recon::replay(&song));
        let report = crate::recon::compare(&song, &written, &replayed);
        assert!(report.waveform.fraction() > 0.99, "{report}");
        // The plain list is as it was: the steps, as many as it keeps, and no loop.
        let mut extractor = Extractor::new(&tune(&long), 0, 60.0, 8).unwrap();
        extractor.step(60);
        let plain = extractor.finish().unwrap().remove(0).0;
        assert_eq!((plain.wave.len(), plain.wave_loop), (WAVE_STEPS, None));
        // Heard once is not heard to come round.
        assert_eq!(song_of(&tune(&long[..6]), 60).patches[0].wave_loop, None);
    }

    #[test]
    fn a_pulse_that_passes_the_end_of_its_range_wraps() {
        // $28 a frame from $F58, with a frame of noise in which the width is not heard.
        let frames = |from: i32, delta: i32, frames: std::ops::Range<usize>| -> Vec<(usize, u16)> {
            frames.filter(|frame| frame % 6 != 1).map(|frame| (frame, (from + delta * frame as i32).rem_euclid(0x1000) as u16)).collect()
        };
        assert_eq!(swept(&frames(0xF58, 0x28, 0..30)), Some(PulseProg::Wrap { start: 0xF58, delta: 0x28 }));
        assert_eq!(swept(&frames(0x050, -0x28, 0..30)), Some(PulseProg::Wrap { start: 0x050, delta: -0x28 }));
        // The frame of noise does not make the sweep look faster.
        assert_eq!(swept(&frames(0x400, 0x28, 0..30)), Some(PulseProg::Sweep { start: 0x400, delta: 0x28 }));
        // Noise first, and the first width heard is nearer the end than the sweep would
        // have moved by then: counted back to the note's start it has gone round.
        let late: Vec<(usize, u16)> = (2..30).map(|frame| (frame, 0x10 + 0x28 * (frame as u16 - 2))).collect();
        assert_eq!(swept(&late), Some(PulseProg::Wrap { start: 0xFC0, delta: 0x28 }));
        // A swing turns. Near the end of the range it has not gone round.
        let swing: Vec<(usize, u16)> = (0..30).map(|frame| (frame, 0xF00 - 0x20 * (frame as i32 % 14 - 7).unsigned_abs() as u16)).collect();
        assert_eq!(swept(&swing), None);
    }

    #[test]
    fn a_vibrato_that_grows_is_one_instrument_on_every_note() {
        // Three frames at the note, then -1 0 1 0 times a size that grows; every note
        // finds that count somewhere else, and is at another pitch.
        let note = |base: i32, start: i32| -> Vec<(u8, u8)> {
            (0..13).map(|age| (if age < 3 { base } else { base + [-1, 0, 1, 0][((start + age) % 4) as usize] * (4 + age / 2) } as u8, 0x21)).collect()
        };
        let song = notes_of(&[&note(0xC0, 0), &note(0xB0, 1), &note(0xA0, 2)]);
        assert_eq!(song.patches.len(), 1, "{:?}", song.patches);
        let PitchProg::Swell(swell) = song.patches[0].pitch else { panic!("{:?}", song.patches[0].pitch) };
        assert_eq!((swell.delay, swell.low, swell.high, swell.frames), (3, -1, 1, 13));
        assert!((120..=136).contains(&(swell.growth / 16)), "{swell:?}");
        // In cents: which key is nearest depends on the tune's tuning.
        for (note, freq) in song.notes.iter().zip([0xC000, 0xB000, 0xA000]) {
            let (root, cents) = register_pitch(freq, song.clock_hz).unwrap();
            assert_eq!(note.root.unwrap() as i32 * 100 + note.tuning_cents as i32, root as i32 * 100 + cents as i32);
        }
        // Two of them are left as they are: there is little to gain.
        let two = notes_of(&[&note(0xC0, 0), &note(0xB0, 1)]);
        assert!(two.patches.iter().all(|patch| matches!(patch.pitch, PitchProg::Table { .. })), "{:?}", two.patches);
    }

    #[test]
    fn a_growing_vibrato_is_read_from_the_registers_it_wrote() {
        let made = Swell { delay: 12, low: -1, high: 2, start: 3, depth: 6, growth: 128, frames: 0 };
        let freq: Vec<u16> = (0..60).map(|age| made.register(5945, age)).collect();
        let read = swell_of(&freq).unwrap()[0];
        assert_eq!((read.low, read.high, read.growth), (made.low, made.high, made.growth));
        assert!((read.depth - made.depth).abs() <= 1, "{read:?}");
        for age in 0..60 {
            assert!(read.register(5945, age).abs_diff(freq[age]) <= 6, "frame {age}");
        }
        // Another note, tied on after twenty frames, still has its own pitch found.
        let tied: Vec<u16> = (20..40).map(|age| made.register(4456, age)).collect();
        assert!(swell_root(&tied, &read, 20).unwrap().0.abs_diff(4456) <= 3);
        // A vibrato that stays as wide as it is, and a slide, are not one.
        let steady = Swell { growth: 0, depth: 60, ..made };
        assert_eq!(swell_of(&(0..60).map(|age| steady.register(5945, age)).collect::<Vec<u16>>()), None);
        assert_eq!(swell_of(&(0..60).map(|age: u16| 5945 + 40 * age.saturating_sub(11)).collect::<Vec<u16>>()), None);
    }

    #[test]
    fn a_sweep_and_the_same_one_gone_round_are_one_instrument() {
        let patch = |pulse: &str| Patch::parse_line(&format!("patch lead 0998 41 {pulse} steady -")).unwrap().unwrap();
        let members = [patch("sweep:D00:40"), patch("wrap:D00:40"), patch("sweep:D08:40")];
        assert_eq!(coarse_key(&members[0]), coarse_key(&members[1]));
        assert_eq!(merge(&members).pulse, PulseProg::Wrap { start: 0xD00, delta: 40 });
    }

    #[test]
    fn a_drum_is_one_note_with_its_fall_as_a_table() {
        // Eight calls of noise falling almost four octaves, then off.
        let (mut freq_hi, mut control) = ([0x10; 64], [0x80; 64]);
        for (i, hi) in [0xF0, 0xC0, 0x90, 0x60, 0x40, 0x20, 0x18, 0x10].into_iter().enumerate() {
            freq_hi[i + 1] = hi;
            control[i + 1] = 0x81;
        }
        let song = song_of(&scripted(&freq_hi, &control), 60);
        assert_eq!(song.notes.len(), 1);
        let PitchProg::Table { steps, end } = &song.patches[0].pitch else { panic!("{:?}", song.patches[0].pitch) };
        // Eight frames, counted from where it starts, held where it lands.
        assert_eq!((steps.len(), *end, steps[0]), (8, TableEnd::Hold, PitchStep::Rel(0)));
        assert!(steps.windows(2).all(|pair| matches!((pair[0], pair[1]), (PitchStep::Rel(a), PitchStep::Rel(b)) if b < a)), "{steps:?}");
        assert!(song.patches[0].name.starts_with("drum"));
        assert_eq!(song.notes[0].root, register_pitch(0xF000, song.clock_hz).map(|pitch| pitch.0));
        assert_eq!(midi_notes(&song).len(), 1);
    }

    #[test]
    fn a_pitch_step_under_a_held_gate_starts_a_tied_note() {
        // Two pitches of 16 calls each with no gate-off between them.
        let (mut freq_hi, mut control) = ([0x1C; 64], [0x40; 64]);
        for call in 1..=32 {
            freq_hi[call] = if call <= 16 { 0x1C } else { 0x23 };
            control[call] = 0x41;
        }
        let song = song_of(&scripted(&freq_hi, &control), 60);
        // Two notes of one steady instrument, the second tied to the first: it starts
        // where the first ends, at the frequency write.
        assert_eq!((song.notes.len(), song.patches.len()), (2, 1));
        assert_eq!(song.patches[0].pitch, PitchProg::Steady);
        assert_eq!((song.notes[0].tied, song.notes[1].tied), (false, true));
        assert_eq!((song.notes[0].root, song.notes[1].root), (Some(68), Some(72)));
        assert_eq!(song.notes[0].patch, song.notes[1].patch);
        assert_eq!(song.notes[0].end_cycle, song.notes[1].start_cycle);
        assert!((song.notes[1].start_cycle - song.notes[0].start_cycle).abs_diff(16 * FRAME) < FRAME);
        // In the file the first overlaps the second, as a legato line is written.
        let mut notes = midi_notes(&song);
        notes.sort_by_key(|note| note.2);
        assert_eq!(notes.len(), 2);
        assert!((notes[1].2 - notes[0].2).abs_diff(16 * 20) <= 2 && (notes[1].3 - notes[1].2).abs_diff(16 * 20) <= 2, "{notes:?}");
        assert_eq!(notes[0].3, notes[1].2 + crate::midi::TIE_OVERLAP_TICKS);

        // A step that lasts two calls is not a note: it stays in the instrument.
        let (mut freq_hi, mut control) = ([0x1C; 64], [0x40; 64]);
        for call in 1..=32 {
            freq_hi[call] = if (15..=16).contains(&call) { 0x23 } else { 0x1C };
            control[call] = 0x41;
        }
        let song = song_of(&scripted(&freq_hi, &control), 60);
        assert_eq!(song.notes.len(), 1);
        assert!(matches!(song.patches[0].pitch, PitchProg::Table { .. }));
    }

    #[test]
    fn a_test_bit_under_a_held_gate_starts_a_note() {
        // A frame of test bit and ten of pulse, then the same again at another pitch,
        // all under one gate. The register moves in the frame after the test bit.
        let (mut freq_hi, mut control) = ([0x1C; 64], [0x40; 64]);
        for call in 1..=22 {
            freq_hi[call] = if call <= 12 { 0x1C } else { 0x23 };
            control[call] = if call == 1 || call == 12 { 0x09 } else { 0x41 };
        }
        let tune = scripted(&freq_hi, &control);
        let (song, report) = crate::recon::check(&tune, 0, 60.0 / 50.0).unwrap();
        // Two notes of one instrument, and no rhythm in it.
        assert_eq!((song.notes.len(), song.patches.len()), (2, 1));
        assert_eq!((&song.patches[0].wave[..], song.patches[0].wave_loop), (&[(0x09, 1), (0x41, 1)][..], None));
        assert_eq!(song.patches[0].pitch, PitchProg::Steady);
        assert_eq!((song.notes[0].root, song.notes[1].root), (Some(68), Some(72)));
        assert_eq!((song.notes[0].tied, song.notes[0].restruck), (false, false));
        assert_eq!((song.notes[1].tied, song.notes[1].restarts, song.notes[1].restruck), (true, true, true));
        assert_eq!(song.notes[0].end_cycle, song.notes[1].start_cycle);
        assert!((song.notes[1].start_cycle - song.notes[0].start_cycle).abs_diff(11 * FRAME) < FRAME);
        // The replay restarts the waveform without touching the gate.
        assert_eq!((report.gate.fraction(), report.waveform.fraction(), report.pitch.fraction()), (1.0, 1.0, 1.0), "{report}");

        // Two frames between test bits are a step of the instrument.
        for call in 1..=22 {
            control[call] = if call % 3 == 1 { 0x09 } else { 0x41 };
        }
        assert_eq!(song_of(&scripted(&[0x1C; 64], &control), 60).notes.len(), 1);
    }

    #[test]
    fn a_gate_held_for_a_silent_frame_alone_does_not_keep_the_pitch_before_it() {
        // The gate and the test bit for one call, the register still on the note before;
        // the pulse and its pitch come with the gate already cleared.
        let (mut freq_hi, mut control) = ([0x32; 64], [0x40; 64]);
        for (note, hi) in [0x1Cu8, 0x25, 0x32].into_iter().enumerate() {
            let call = 1 + note * 16;
            control[call] = 0x09;
            for after in call + 1..=call + 16 {
                freq_hi[after] = hi;
            }
        }
        let song = song_of(&scripted(&freq_hi, &control), 60);
        assert_eq!((song.notes.len(), song.patches.len()), (3, 1));
        assert_eq!(song.patches[0].pitch, PitchProg::Steady);
        let named = |hi: u16| register_pitch(hi << 8, song.clock_hz).map(|pitch| pitch.0);
        assert_eq!(song.notes.iter().map(|note| note.root).collect::<Vec<_>>(), [named(0x1C), named(0x25), named(0x32)]);
    }

    #[test]
    fn a_waveform_step_of_a_few_frames_is_kept_in_the_program() {
        // Saw for a call, pulse for four, then saw for the rest of the note.
        let (freq_hi, mut control) = ([0x1C; 64], [0x20; 64]);
        for call in 1..=24 {
            control[call] = if (2..=5).contains(&call) { 0x41 } else { 0x21 };
        }
        let song = song_of(&scripted(&freq_hi, &control), 60);
        assert_eq!((song.notes.len(), song.patches.len()), (1, 1));
        assert_eq!(song.patches[0].wave, [(0x21, 1), (0x41, 4), (0x21, 1)]);
    }

    #[test]
    fn the_first_swing_of_a_late_vibrato_is_not_a_slide() {
        // Steady for 20 calls, then three steps up of a quarter tone each, then off.
        let (mut freq_hi, mut control) = ([0x40; 64], [0x20; 64]);
        for call in 1..=23 {
            freq_hi[call] = 0x40 + (call as u8).saturating_sub(20);
            control[call] = 0x21;
        }
        let song = song_of(&scripted(&freq_hi, &control), 60);
        let PitchProg::Table { end, .. } = &song.patches[0].pitch else { panic!("{:?}", song.patches[0].pitch) };
        assert_eq!(*end, TableEnd::Hold);
    }

    #[test]
    fn a_song_says_how_often_its_player_is_called() {
        assert_eq!(song_of(&psid(), 60).frame_cycles as u64, FRAME);
    }

    #[test]
    fn a_register_slide_is_a_table_that_ends_in_it() {
        // 20 calls taking $0100 off the register each, then off.
        let (mut freq_hi, mut control) = ([0x10; 64], [0x20; 64]);
        for call in 1..=20 {
            freq_hi[call] = 0x40 - (call as u8 - 1);
            control[call] = 0x21;
        }
        let song = song_of(&scripted(&freq_hi, &control), 60);
        assert_eq!(song.notes.len(), 1);
        assert_eq!(song.patches[0].pitch, PitchProg::Table { steps: vec![PitchStep::Rel(0)], end: TableEnd::Slide { step: -0x100, frames: 0 } });
        assert!(song.patches[0].name.starts_with("slide"));
        assert_eq!(song.notes[0].root, register_pitch(0x4000, song.clock_hz).map(|pitch| pitch.0));
    }

    #[test]
    fn a_long_note_keeps_its_real_end() {
        // The gate is set on the first call and cleared on call 512.
        let mut b = header(b"PSID", 0x1020);
        let mut image = vec![0xEA; 0x20];
        #[rustfmt::skip]
        let init = [
            0xA9, 0x0F, 0x8D, 0x18, 0xD4, // LDA #$0F; STA $D418
            0xA9, 0x08, 0x8D, 0x03, 0xD4, // LDA #$08; STA $D403
            0xA9, 0xF0, 0x8D, 0x06, 0xD4, // LDA #$F0; STA $D406
            0xA9, 0x1C, 0x8D, 0x01, 0xD4, // LDA #$1C; STA $D401
            0x60,                         // RTS
        ];
        image[..init.len()].copy_from_slice(&init);
        b.extend_from_slice(&image);
        #[rustfmt::skip]
        b.extend_from_slice(&[
            0xE6, 0x20, 0xD0, 0x02, 0xE6, 0x21, // INC $20; BNE +2; INC $21
            0xA5, 0x21, 0xC9, 0x02, 0xB0, 0x06, // LDA $21; CMP #$02; BCS off
            0xA9, 0x41, 0x8D, 0x04, 0xD4, 0x60, // LDA #$41; STA $D404; RTS
            0xA9, 0x40, 0x8D, 0x04, 0xD4, 0x60, // off: LDA #$40; STA $D404; RTS
        ]);
        // Stopped while it still sounds: it ends with the run.
        let song = song_of(&b, 450);
        assert_eq!(song.notes.len(), 1);
        assert_eq!(song.notes[0].end_cycle, 450 * FRAME);
        // Played through: it ends at the write of call 512.
        let song = song_of(&b, 520);
        assert_eq!(song.notes.len(), 1);
        let note = &song.notes[0];
        assert!(note.start_cycle < FRAME);
        assert!(note.end_cycle > 511 * FRAME && note.end_cycle < 512 * FRAME, "{}", note.end_cycle);
        assert_eq!((note.root, note.patch), (Some(68), Some(0)));
    }

    #[test]
    fn a_song_and_its_bank_pair_up_track_by_line() {
        let song = extract_song(&psid_two(), 0, 4.0).unwrap();
        let midi = crate::midi::to_midi(&song, crate::midi::Layout::ByPatch);
        let file = crate::midi::read::file(&midi.bytes);
        let bank: String = song.patches.iter().map(|patch| patch.to_line() + "\n").collect();
        let parsed = Patch::parse_file(&bank).unwrap();
        assert_eq!(parsed, song.patches);
        assert_eq!(file.tracks.len(), parsed.len() + 1);
        for (i, patch) in parsed.iter().enumerate() {
            let track = &file.tracks[i + 1];
            assert_eq!(track.name, patch.name);
            assert_eq!(track.notes.len(), 6);
            // Every note of the track is a note of that patch, at the same time.
            let mut of_patch = song.notes.iter().filter(|note| note.patch == Some(i));
            for &(channel, key, start, end) in &track.notes {
                let note = of_patch.next().unwrap();
                assert_eq!((channel as usize, Some(key)), (i, note.root));
                assert_eq!(start, crate::midi::cycle_to_tick(note.start_cycle, song.clock_hz));
                assert_eq!(end, crate::midi::cycle_to_tick(note.end_cycle, song.clock_hz));
            }
        }
    }

    #[test]
    fn a_frame_played_at_one_pitch_under_every_note_is_kept_as_that_pitch() {
        // Three notes a fourth apart, four calls each: one call of noise at the same
        // high pitch, then the note. The noise does not follow the note.
        let (mut freq_hi, mut control) = ([0x10; 64], [0x40; 64]);
        for (note, hi) in [0x1Cu8, 0x25, 0x32].into_iter().enumerate() {
            let call = 1 + note * 16;
            freq_hi[call] = 0xC8;
            control[call] = 0x81;
            for held in 1..4 {
                freq_hi[call + held] = hi;
                control[call + held] = 0x41;
            }
            freq_hi[call + 4] = hi;
        }
        let song = song_of(&scripted(&freq_hi, &control), 60);
        // One instrument, not one for each distance between the noise and the note.
        assert_eq!((song.notes.len(), song.patches.len()), (3, 1));
        assert_eq!(song.patches[0].pitch, PitchProg::Table { steps: vec![PitchStep::Abs(0xC800), PitchStep::Rel(0)], end: TableEnd::Hold });
        let roots: Vec<Option<u8>> = song.notes.iter().map(|note| note.root).collect();
        let named = |hi: u16| register_pitch(hi << 8, song.clock_hz).map(|pitch| pitch.0);
        assert_eq!(roots, [named(0x1C), named(0x25), named(0x32)]);
    }

    /// Notes of four calls each, ten calls apart: one call of noise at the first pitch,
    /// then a pulse at the second. High bytes of the frequency register.
    fn noise_then_note(notes: &[(u8, u8)]) -> Song {
        let (mut freq_hi, mut control) = ([0x10; 64], [0x40; 64]);
        for (index, &(noise, note)) in notes.iter().enumerate() {
            let call = 1 + index * 10;
            freq_hi[call] = noise;
            control[call] = 0x81;
            for held in 1..4 {
                freq_hi[call + held] = note;
                control[call + held] = 0x41;
            }
            freq_hi[call + 4] = note;
        }
        song_of(&scripted(&freq_hi, &control), 60)
    }

    #[test]
    fn two_drums_alike_but_for_their_fixed_pitch_are_two_instruments() {
        let song = noise_then_note(&[(0xC8, 0x1C), (0xA0, 0x1C), (0xC8, 0x25), (0xA0, 0x25), (0xC8, 0x32), (0xA0, 0x32)]);
        let mut pitches: Vec<String> = song.patches.iter().map(|patch| format!("{:?}", patch.pitch)).collect();
        pitches.sort();
        let drum = |register: u16| format!("{:?}", PitchProg::Table { steps: vec![PitchStep::Abs(register), PitchStep::Rel(0)], end: TableEnd::Hold });
        assert_eq!((song.notes.len(), pitches), (6, vec![drum(0xA000), drum(0xC800)]));
        // Each note is played by the drum it was.
        let played: Vec<Option<usize>> = song.notes.iter().map(|note| note.patch).collect();
        assert_eq!((played[0], played[1]), (played[2], played[3]));
        assert_eq!((played[0], played[1]), (played[4], played[5]));
        assert_ne!(played[0], played[1]);
    }

    #[test]
    fn a_pitch_three_notes_happen_to_share_is_not_a_fixed_one() {
        // Three notes start at 0x32, but each from a distance that another note has too.
        let song = noise_then_note(&[(0x32, 0x1C), (0x32, 0x25), (0x32, 0x32), (0x59, 0x32), (0x43, 0x32), (0x25, 0x25)]);
        assert_eq!((song.notes.len(), song.patches.len()), (6, 3));
        let is_fixed = |patch: &Patch| matches!(&patch.pitch, PitchProg::Table { steps, .. } if steps.iter().any(|step| matches!(step, PitchStep::Abs(_))));
        assert!(!song.patches.iter().any(is_fixed));
    }

    #[test]
    fn a_run_ends_when_its_frames_are_used_up() {
        // No tune can stop a host's time, so the limit is lowered by hand.
        let mut extractor = Extractor::new(&psid(), 0, 4.0, 8).unwrap();
        let allowed = extractor.frames_left;
        // The limit is out of reach for a real run: 4 s is 201 PAL frames.
        assert!(allowed > 4000);
        extractor.frames_left = 20;
        assert_eq!(extractor.step(u32::MAX), 1.0);
        assert_eq!(extractor.player.machine_time(), 20 * crate::PAL_FRAME_CYCLES);
        assert_eq!(extractor.frames_left, 0);
        // What was played is still reported: one note, started on call 16.
        let ranked = extractor.finish().unwrap();
        assert_eq!((ranked.len(), ranked[0].1), (1, 1));

        // A whole run uses far fewer frames than it is allowed.
        let mut extractor = Extractor::new(&psid(), 0, 4.0, 8).unwrap();
        while extractor.step(64) < 1.0 {}
        assert_eq!(allowed - extractor.frames_left, 201);
    }

    #[test]
    fn a_file_that_is_not_a_tune_is_an_error() {
        assert!(extract(b"XXXXjunk", 0, 1.0, 8).is_err());
        assert!(Extractor::new(&[], 0, 1.0, 8).is_err());
    }
}

#[cfg(test)]
mod modulators {
    use super::modulator;
    use crate::bank::{Bank, Modulator, Patch};

    fn ringing() -> Patch {
        let text = r#"{"sidpatch": 1, "patches": [{"id": "1", "name": "bell", "envelope": {"kind": "fixed", "attack": 0, "decay": 9, "sustain": 0, "release": 9}, "wave": [{"control": ["gate", "ring", "triangle"]}]}]}"#;
        Bank::parse(text).unwrap().patches[0].played()
    }

    #[test]
    fn an_interval_a_register_value_or_nothing() {
        // A fifth above an octave, at every pitch.
        let interval: Vec<Option<(u16, u16)>> = [1000u16, 1500, 2000, 4000].iter().map(|&note| Some((note, note * 3))).collect();
        assert_eq!(modulator(&ringing(), &interval), Some(Modulator::Interval(1902)));
        // The same value whatever the note.
        let fixed: Vec<Option<(u16, u16)>> = [1000u16, 1500, 2000, 4000].iter().map(|&note| Some((note, 4660))).collect();
        assert_eq!(modulator(&ringing(), &fixed), Some(Modulator::Register(4660)));
        // Neither; the voice before mostly playing notes of its own; no ring or sync.
        let neither: Vec<Option<(u16, u16)>> = [(1000, 3000), (1500, 2000), (2000, 9000), (4000, 4100)].map(Some).to_vec();
        assert_eq!(modulator(&ringing(), &neither), None);
        assert_eq!(modulator(&ringing(), &[Some((1000, 3000)), None, None]), None);
        let mut plain = ringing();
        plain.wave[0].control = 0x11;
        assert_eq!(modulator(&plain, &interval), None);
    }
}

#[cfg(test)]
mod register_units {
    use super::in_register_units;
    use crate::bank::{Patch, Pitch, PitchEnd, PitchStep};

    fn vibrato() -> Patch {
        let mut patch = Patch::placeholder();
        patch.pitch = Some(Pitch::Table { steps: [0, 20, 0, -20].map(PitchStep::Cents).to_vec(), end: PitchEnd::Loop(0) });
        patch
    }

    #[test]
    fn a_vibrato_of_the_same_register_units_at_every_pitch_is_written_as_that() {
        let wave = [0, 12, 0, -12];
        let notes: Vec<(u16, Vec<i32>)> = [2000u16, 3000, 4000, 8000].iter().map(|&root| (root, wave.iter().cycle().take(20).copied().collect())).collect();
        let mut patch = vibrato();
        in_register_units(&mut patch, &notes);
        assert_eq!(patch.pitch, Some(Pitch::Table { steps: wave.map(PitchStep::Offset).to_vec(), end: PitchEnd::Loop(0) }));
    }

    #[test]
    fn a_vibrato_that_grows_with_the_pitch_stays_in_cents() {
        let notes: Vec<(u16, Vec<i32>)> = [2000i32, 3000, 4000, 8000].iter().map(|&root| (root as u16, [0, root / 87, 0, -root / 87].iter().cycle().take(20).copied().collect())).collect();
        let mut patch = vibrato();
        in_register_units(&mut patch, &notes);
        assert_eq!(patch.pitch, vibrato().pitch);
        // And one pitch alone says nothing.
        let one: Vec<(u16, Vec<i32>)> = (0..4).map(|_| (4000, [0, 12, 0, -12].iter().cycle().take(20).copied().collect())).collect();
        in_register_units(&mut patch, &one);
        assert_eq!(patch.pitch, vibrato().pitch);
    }
}
