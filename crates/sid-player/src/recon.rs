//! The reconstruction check: play a [Song] back through [PatchSynth] on the voices the
//! tune used, and compare the registers it writes with the tune's own, frame by frame.
//! It measures how much of the tune the notes and patches hold; it is not a harness
//! ratio (agent_docs/plan-song-export.md, "Reconstruction check").
//!
//! The replay runs on video frames from cycle 0 (PAL ones, or NTSC ones for a song on the
//! NTSC clock), whatever rate the tune called its player at, and starts and ends notes on
//! the frame they fall in.

use crate::patch::PatchSynth;
use crate::song::Song;
use crate::{RegWrite, Tune, PAL_FRAME_CYCLES};
use std::fmt;

/// The tune's own register writes over the first `duration_cycles`: what a [Song] of
/// that duration was extracted from. The first chip's, of a tune for several.
pub fn original(sid_bytes: &[u8], subsong: u32, duration_cycles: u64) -> Result<Vec<RegWrite>, String> {
    Ok(original_chips(sid_bytes, subsong, duration_cycles)?.swap_remove(0))
}

/// [original] for every chip of the tune, the first chip's writes first.
pub fn original_chips(sid_bytes: &[u8], subsong: u32, duration_cycles: u64) -> Result<Vec<Vec<RegWrite>>, String> {
    // On the machine the header names, as the extractor runs it.
    let head = crate::psid::Psid::parse_any(sid_bytes)?;
    let mut tune = Tune::load_as(sid_bytes, subsong, head.video)?;
    let mut writes = vec![Vec::new(); head.sids.clamp(1, 3) as usize];
    while tune.machine_time() < duration_cycles {
        match tune.play_frame() {
            Ok(frame) => writes[0].extend(frame),
            Err(_) => break, // the extractor stops there too
        }
        for (chip, write) in tune.take_extra_writes() {
            if let Some(of_chip) = writes.get_mut(chip as usize) {
                of_chip.push(write);
            }
        }
    }
    Ok(writes)
}

/// How many times the volume nibble changes in one PAL frame for the frame to be sample
/// playback, not a fade: the rule of [crate::stream::Frame::has_samples].
const SAMPLE_CHANGES: u32 = 8;

/// The part of a tune that is sample playback through the volume register.
pub struct Samples {
    /// The volume register's writes and nothing else, the level alone in each: rendered,
    /// they are the samples without the three voices. Empty if the tune plays none.
    pub writes: Vec<RegWrite>,
    /// PAL frames in which samples are played.
    pub frames: usize,
}

/// What of `original` plays samples: a tune changes the volume register thousands of
/// times a second to play digitized sound, which no note or patch of a [Song] holds.
/// Every volume write of such a tune is kept, so that the level is right where the
/// samples start; a fade between them only moves a level that the output does not pass.
/// Samples played another way (a voice's test bit or pulse width) are not found.
pub fn samples(original: &[RegWrite]) -> Samples {
    let (mut frames, mut changes, mut frame, mut level) = (0, 0u32, 0u64, None);
    let mut writes = Vec::new();
    for write in original.iter().filter(|write| write.addr == 0x18) {
        if write.cycle / PAL_FRAME_CYCLES != frame {
            frames += (changes >= SAMPLE_CHANGES) as usize;
            (frame, changes) = (write.cycle / PAL_FRAME_CYCLES, 0);
        }
        changes += (level != Some(write.val & 0x0F)) as u32;
        level = Some(write.val & 0x0F);
        writes.push(RegWrite { cycle: write.cycle, addr: 0x18, val: write.val & 0x0F });
    }
    frames += (changes >= SAMPLE_CHANGES) as usize;
    if frames == 0 {
        writes.clear();
    }
    Samples { writes, frames }
}

/// The video frame of the machine a song's clock belongs to.
fn video_frame(song: &Song) -> u64 {
    if song.clock_hz == sid_core::NTSC_CLOCK_HZ {
        crate::Video::Ntsc.frame_cycles()
    } else {
        PAL_FRAME_CYCLES
    }
}

/// The song played back: every note that has a pitch and a patch, on its own voice, with
/// its own tuning. Writes are stamped with the start of the frame they belong to.
/// One chip's worth: of a song for several chips the first chip's notes, and
/// [Song::of_chip] gives the others'.
pub fn replay(song: &Song) -> Vec<RegWrite> {
    let mut writes = Vec::new();
    if song.patches.is_empty() {
        return writes;
    }
    let frame_cycles = video_frame(song);
    let frame_of = |cycle: u64| cycle / frame_cycles;
    // (frame, 0 = off / 1 = on, note index); offs first within a frame.
    let mut events: Vec<(u64, u8, usize)> = Vec::new();
    let playable = |note: &crate::song::SongNote| note.root.is_some() && note.patch.is_some() && note.voice <= 2 && note.chip == 0;
    for (index, note) in song.notes.iter().enumerate() {
        if !playable(note) {
            continue;
        }
        let start = frame_of(note.start_cycle);
        events.push((start, 1, index));
        // A note that the next on its voice is tied to has no end of its own.
        let next = song.notes[index + 1..].iter().find(|later| later.voice == note.voice && later.chip == note.chip);
        if !next.is_some_and(|later| later.tied && playable(later)) {
            // A note is held for at least one frame.
            events.push((frame_of(note.end_cycle).max(start + 1), 0, index));
        }
    }
    events.sort_unstable();

    let played = song.played();
    // The song's filter, for the notes of instruments that only route their voice.
    let moves: Vec<(u64, crate::song::FilterMove)> = song.filter.iter().filter(|one| one.chip == 0).map(|one| (frame_of(one.cycle), *one)).collect();
    let (mut moved, mut from_song, mut set) = (0, false, None);
    let mut synth = PatchSynth::with_played(song.patches.clone(), played.clone());
    synth.set_clock(song.clock_hz);
    let mut holding: [Option<usize>; 3] = [None; 3];
    let mut next = 0;
    // Notes start and end on video frames, which is what [compare] looks at. The programs
    // step once for every call of the tune's player: once a frame for most tunes, more
    // often for a tune that calls its player several times a frame. `owed` is the time
    // not yet stepped through, in cycles.
    let step_cycles = (song.frame_cycles as i64).max(1);
    let mut owed = 0i64;
    for frame in 0..song.duration_cycles.div_ceil(frame_cycles) {
        let mut changed = false;
        // Whose the filter is: the last note started with a filter says. It is set
        // ahead of this frame's notes, whose last write must stay the gate.
        // Only a note that starts: one tied on under a held note brings no filter.
        let mut held = holding;
        for &(_, on, index) in events[next..].iter().take_while(|event| event.0 <= frame) {
            let note = &song.notes[index];
            let voice = note.voice as usize;
            if on == 0 {
                if held[voice] == Some(index) {
                    held[voice] = None;
                }
                continue;
            }
            let starts = note.restruck || !(note.tied && held[voice].is_some());
            held[voice] = Some(index);
            match note.patch.and_then(|patch| played.get(patch)?.filter.as_ref()).filter(|_| starts) {
                Some(crate::bank::Filter::Routed) => from_song = true,
                Some(_) => (from_song, set) = (false, None),
                None => {}
            }
        }
        while moved < moves.len() && moves[moved].0 <= frame {
            moved += 1;
        }
        if let Some((_, now)) = moves[..moved].last().filter(|one| from_song && set != Some(one.1)) {
            synth.set_filter(now.cutoff, now.resonance, now.modes);
            (set, changed) = (Some(*now), true);
        }
        while next < events.len() && events[next].0 <= frame {
            let (_, on, index) = events[next];
            next += 1;
            let note = &song.notes[index];
            let voice = note.voice as usize;
            if on == 1 {
                let (Some(root), Some(patch)) = (note.root, note.patch) else { continue };
                synth.set_chord(note.chord as usize);
                if note.restruck {
                    // Over a held note this writes no gate edge: the envelope runs on.
                    synth.note_on_voice(note.voice, root, patch, note.tuning_cents as f32 / 100.0);
                } else if note.tied && holding[voice].is_some() && note.restarts {
                    synth.tie_voice(note.voice, root, patch, note.tuning_cents as f32 / 100.0);
                } else if note.tied && holding[voice].is_some() {
                    synth.retune_voice(note.voice, root, note.tuning_cents as f32 / 100.0);
                } else {
                    synth.note_on_voice(note.voice, root, patch, note.tuning_cents as f32 / 100.0);
                }
                // A note that only moved the pitch took no chord.
                synth.set_chord(0);
                holding[voice] = Some(index);
                changed = true;
            } else if holding[voice] == Some(index) {
                // Only the note the voice still holds: a later note may have taken it.
                synth.note_off_voice(note.voice);
                holding[voice] = None;
                changed = true;
            }
        }
        owed += frame_cycles as i64;
        let mut cycle = frame * frame_cycles;
        // A frame in which a note starts or ends is stepped even if no step is due yet,
        // so that the gate is written in it; the step is taken off what comes after.
        while owed >= step_cycles || changed {
            changed = false;
            owed -= step_cycles;
            writes.extend(synth.frame().into_iter().map(|(addr, val)| RegWrite { cycle, addr, val }));
            cycle = (cycle + step_cycles as u64).min((frame + 1) * frame_cycles - 1);
        }
    }
    writes
}

/// The 25 writable registers at the end of every video frame of `frame_cycles`.
fn frames(writes: &[RegWrite], duration_cycles: u64, frame_cycles: u64) -> Vec<[u8; 25]> {
    let count = duration_cycles.div_ceil(frame_cycles) as usize;
    let mut out = Vec::with_capacity(count);
    let (mut regs, mut next) = ([0u8; 25], 0);
    for frame in 0..count as u64 {
        let end = (frame + 1) * frame_cycles;
        while next < writes.len() && writes[next].cycle < end {
            if let Some(reg) = regs.get_mut(writes[next].addr as usize) {
                *reg = writes[next].val;
            }
            next += 1;
        }
        out.push(regs);
    }
    out
}

/// How many of the cases that could agree did.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Share {
    pub hits: u64,
    pub of: u64,
}

impl Share {
    fn count(&mut self, hit: bool) {
        self.of += 1;
        self.hits += hit as u64;
    }

    /// 0 to 1; 1 when there was nothing to compare.
    pub fn fraction(&self) -> f64 {
        if self.of == 0 {
            1.0
        } else {
            self.hits as f64 / self.of as f64
        }
    }
}

impl fmt::Display for Share {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{:5.1} % of {}", 100.0 * self.fraction(), self.of)
    }
}

/// A replay against the original, frame by frame and voice by voice.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub frames: usize,
    pub notes: usize,
    /// Notes with a pitch and a patch: the ones a replay can play.
    pub notes_played: usize,
    /// Voice-frames where both have the gate set or both have it clear.
    pub gate: Share,
    /// Of voice-frames where both have the gate set: the same waveform bits.
    pub waveform: Share,
    /// Of those: the same ring-modulation and sync bits.
    pub ring_sync: Share,
    /// Of voice-frames where both have the gate set: the same four envelope values
    /// (attack, decay, sustain, release). Without it a replay with another envelope
    /// agrees on everything else and sounds nothing like the tune.
    pub envelope: Share,
    /// Of voice-frames where both sound a pitched waveform: within 50 cents.
    pub pitch: Share,
    /// Of voice-frames where both have the gate clear, in the [AFTER_GATE] frames after
    /// the tune cleared it: the same waveform, ring and sync bits.
    pub after_waveform: Share,
    /// Of those where both select a pitched waveform at a frequency: within 50 cents.
    pub after_pitch: Share,
    /// Of the same voice-frames after the gate: the same four envelope values. The
    /// release is what is heard there, and a cut is a write to these registers.
    pub after_envelope: Share,
    /// The middle pitch error over the same voice-frames, in cents.
    pub pitch_median_cents: f64,
    /// Mean pulse-width error where both sound a pulse, as a fraction of full scale.
    pub pulse_error: f64,
    /// Frames with the same voices routed into the filter.
    pub routing: Share,
    /// Of frames where both route a voice: the same filter mode.
    pub filter_mode: Share,
    /// Mean cutoff error over the same frames, as a fraction of full scale.
    pub cutoff_error: f64,
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        writeln!(f, "notes played   {} of {}, over {} frames", self.notes_played, self.notes, self.frames)?;
        writeln!(f, "gate           {} voice-frames", self.gate)?;
        writeln!(f, "waveform       {} gated voice-frames", self.waveform)?;
        writeln!(f, "ring and sync  {} gated voice-frames", self.ring_sync)?;
        writeln!(f, "envelope       {} gated voice-frames, {} after the gate", self.envelope, self.after_envelope)?;
        writeln!(f, "pitch          {} pitched voice-frames within 50 cents, median error {:.1} cents", self.pitch, self.pitch_median_cents)?;
        writeln!(f, "after the gate {} voice-frames the same waveform, {} within 50 cents", self.after_waveform, self.after_pitch)?;
        writeln!(f, "pulse width    {:5.1} % of full scale mean error", 100.0 * self.pulse_error)?;
        writeln!(f, "filter routing {} frames", self.routing)?;
        writeln!(f, "filter mode    {} filtered frames", self.filter_mode)?;
        write!(f, "cutoff         {:5.1} % of full scale mean error", 100.0 * self.cutoff_error)
    }
}

/// How long after the tune clears a gate the released voice is still compared, in
/// frames: what is heard of a release. PROVISIONAL: a choice, not a measurement.
const AFTER_GATE: usize = 8;

/// Compares two register streams of the same song over its duration: one chip's, as
/// [replay] plays one chip's.
pub fn compare(song: &Song, original: &[RegWrite], replayed: &[RegWrite]) -> Report {
    let ours = frames(replayed, song.duration_cycles, video_frame(song));
    let theirs = frames(original, song.duration_cycles, video_frame(song));
    let mut report = Report {
        frames: theirs.len(),
        notes: song.notes.iter().filter(|note| note.chip == 0).count(),
        notes_played: song.notes.iter().filter(|note| note.chip == 0 && note.root.is_some() && note.patch.is_some()).count(),
        ..Report::default()
    };
    let mut cents: Vec<f64> = Vec::new();
    let (mut pulse_sum, mut pulse_count, mut cutoff_sum, mut cutoff_count) = (0.0, 0u64, 0.0, 0u64);
    // Per voice, the frames since the tune had its gate set. None before its first note.
    let mut since_gate: [Option<usize>; 3] = [None; 3];
    for (a, b) in theirs.iter().zip(&ours) {
        for voice in 0..3 {
            let base = voice * 7;
            let (ca, cb) = (a[base + 4], b[base + 4]);
            report.gate.count(ca & 1 == cb & 1);
            let freq = |regs: &[u8; 25]| u16::from_le_bytes([regs[base], regs[base + 1]]);
            let (fa, fb) = (freq(a), freq(b));
            since_gate[voice] = if ca & 1 == 1 { Some(0) } else { since_gate[voice].map(|frames| frames + 1) };
            let envelope = |regs: &[u8; 25]| (regs[base + 5], regs[base + 6]);
            if ca & 1 == 0 && cb & 1 == 0 && since_gate[voice].is_some_and(|frames| frames <= AFTER_GATE) {
                report.after_waveform.count(ca & 0xF6 == cb & 0xF6);
                report.after_envelope.count(envelope(a) == envelope(b));
                if ca & 0x70 != 0 && cb & 0x70 != 0 && fa > 0 && fb > 0 {
                    report.after_pitch.count((1200.0 * (fb as f64 / fa as f64).log2()).abs() <= 50.0);
                }
            }
            if ca & 1 == 0 || cb & 1 == 0 {
                continue;
            }
            report.waveform.count(ca & 0xF0 == cb & 0xF0);
            report.ring_sync.count(ca & 0x06 == cb & 0x06);
            report.envelope.count(envelope(a) == envelope(b));
            // A pitch to compare: both sound saw, triangle or pulse, at a frequency.
            if ca & 0x70 != 0 && cb & 0x70 != 0 && fa > 0 && fb > 0 {
                let error = (1200.0 * (fb as f64 / fa as f64).log2()).abs();
                report.pitch.count(error <= 50.0);
                cents.push(error);
            }
            if ca & 0x40 != 0 && cb & 0x40 != 0 {
                let width = |regs: &[u8; 25]| (u16::from_le_bytes([regs[base + 2], regs[base + 3]]) & 0x0FFF) as f64;
                pulse_sum += (width(a) - width(b)).abs() / 4095.0;
                pulse_count += 1;
            }
        }
        report.routing.count(a[0x17] & 0x07 == b[0x17] & 0x07);
        if a[0x17] & 0x07 != 0 && b[0x17] & 0x07 != 0 {
            report.filter_mode.count(a[0x18] & 0x70 == b[0x18] & 0x70);
            let cutoff = |regs: &[u8; 25]| ((regs[0x16] as u16) << 3 | (regs[0x15] & 7) as u16) as f64;
            cutoff_sum += (cutoff(a) - cutoff(b)).abs() / 2047.0;
            cutoff_count += 1;
        }
    }
    cents.sort_by(|x, y| x.total_cmp(y));
    report.pitch_median_cents = cents.get(cents.len() / 2).copied().unwrap_or(0.0);
    report.pulse_error = if pulse_count == 0 { 0.0 } else { pulse_sum / pulse_count as f64 };
    report.cutoff_error = if cutoff_count == 0 { 0.0 } else { cutoff_sum / cutoff_count as f64 };
    report
}

/// Extract, replay and compare in one call: the song and its report, which is of the
/// first chip.
pub fn check(sid_bytes: &[u8], subsong: u32, secs: f64) -> Result<(Song, Report), String> {
    let song = crate::extract::extract_song(sid_bytes, subsong, secs)?;
    let report = compare(&song, &original(sid_bytes, subsong, song.duration_cycles)?, &replay(&song));
    Ok((song, report))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extract::tests::{psid, psid_two, scripted};
    use crate::extract::Extractor;

    #[test]
    fn a_plain_tune_plays_back_onto_its_own_registers() {
        let (song, report) = check(&psid(), 0, 4.0).unwrap();
        assert_eq!((report.notes, report.notes_played), (12, 12));
        assert_eq!(report.frames, song.duration_cycles.div_ceil(PAL_FRAME_CYCLES) as usize);
        assert_eq!(report.gate.of, 3 * report.frames as u64);
        assert!(report.gate.fraction() > 0.99, "{report}");
        // Twelve notes of eight frames each.
        assert!(report.waveform.of >= 90, "{report}");
        assert!(report.waveform.fraction() > 0.99, "{report}");
        // The tune's note is 23 cents sharp: the replay keeps the tuning.
        assert!(report.pitch.fraction() > 0.99 && report.pitch_median_cents < 3.0, "{report}");
        assert!(report.pulse_error < 0.001, "{report}");
        assert_eq!(report.routing.fraction(), 1.0);
        // Nothing is routed into the filter, so there is no mode or cutoff to compare.
        assert_eq!((report.filter_mode.of, report.cutoff_error), (0, 0.0));
        // The same tune gives the same report.
        assert_eq!(check(&psid(), 0, 4.0).unwrap().1, report);
    }

    #[test]
    fn a_replay_uses_the_voices_and_instruments_of_the_tune() {
        let song = crate::extract::extract_song(&psid_two(), 0, 4.0).unwrap();
        let replayed = replay(&song);
        // Only voice 1 is ever gated, as in the tune.
        let gates: Vec<&RegWrite> = replayed.iter().filter(|write| write.addr % 7 == 4 && write.addr < 21 && write.val & 1 == 1).collect();
        assert!(gates.iter().all(|write| write.addr == 4));
        // Pulse and saw take turns, pulse first.
        let waveforms: Vec<u8> = gates.iter().map(|write| write.val & 0xF0).collect();
        assert_eq!(waveforms.len(), 12);
        assert!(waveforms.chunks(2).all(|pair| pair == [0x40, 0x20]), "{waveforms:02X?}");
        // Writes come in order, stamped on frame boundaries.
        assert!(replayed.windows(2).all(|pair| pair[0].cycle <= pair[1].cycle));
        assert!(replayed.iter().all(|write| write.cycle % PAL_FRAME_CYCLES == 0));
        let report = compare(&song, &original(&psid_two(), 0, song.duration_cycles).unwrap(), &replayed);
        assert!(report.waveform.fraction() > 0.99, "{report}");
    }

    #[test]
    fn a_note_tied_on_brings_no_filter() {
        use crate::bank::{Filter, Tone};
        use crate::song::{FilterMove, SongNote};
        let patches: Vec<crate::patch::Patch> = ["patch a-1 0088 21 - steady -", "patch b-2 0088 21 - steady -"].iter().map(|line| crate::patch::Patch::parse_line(line).unwrap().unwrap()).collect();
        let note = |from: u64, to: u64, patch: usize, tied: bool| SongNote { start_cycle: from * PAL_FRAME_CYCLES, end_cycle: to * PAL_FRAME_CYCLES, voice: 0, chip: 0, root: Some(60), tuning_cents: 0, patch: Some(patch), tied, restarts: false, restruck: false, chord: 0 };
        let moved = |frame: u64, cutoff: u16| FilterMove { cycle: frame * PAL_FRAME_CYCLES, chip: 0, cutoff, resonance: 8, modes: 0x10 };
        // A note that only routes its voice, and one with a filter of its own tied on
        // under it: the tie starts nothing, so the filter stays the song's.
        let mut song = Song { clock_hz: 985_248, frame_cycles: PAL_FRAME_CYCLES as u32, duration_cycles: 30 * PAL_FRAME_CYCLES, chips: 1, patches, programs: Vec::new(), filter: vec![moved(0, 100), moved(15, 900)], notes: vec![note(0, 10, 0, false), note(10, 20, 1, true)] };
        song.programs = song.played();
        song.programs[0].filter = Some(Filter::Routed);
        song.programs[1].filter = Some(Filter::Fixed { tone: Tone { modes: 0x10, resonance: 8 }, cutoff: 500 });
        let regs = frames(&replay(&song), song.duration_cycles, PAL_FRAME_CYCLES);
        let cutoff = |frame: usize| (regs[frame][0x16] as u16) << 3 | (regs[frame][0x15] & 7) as u16;
        assert_eq!((cutoff(5), cutoff(12), cutoff(18)), (100, 100, 900));
        // Started as a note of its own, the second has the filter.
        song.notes[1].tied = false;
        let regs = frames(&replay(&song), song.duration_cycles, PAL_FRAME_CYCLES);
        let cutoff = |frame: usize| (regs[frame][0x16] as u16) << 3 | (regs[frame][0x15] & 7) as u16;
        assert_eq!((cutoff(5), cutoff(12), cutoff(18)), (100, 500, 500));
    }

    fn scripted_report(freq_hi: &[u8; 64], control: &[u8; 64]) -> Report {
        let tune = scripted(freq_hi, control);
        let mut extractor = Extractor::new(&tune, 0, 60.0, 8).unwrap();
        extractor.step(60);
        let song = extractor.finish_song().unwrap();
        compare(&song, &original(&tune, 0, song.duration_cycles).unwrap(), &replay(&song))
    }

    #[test]
    fn samples_are_the_volume_writes_of_a_tune_that_plays_them() {
        let write = |cycle: u64, addr: u8, val: u8| RegWrite { cycle, addr, val };
        // Music alone: a volume set once, a fade of a step a frame, and a voice.
        let mut music = vec![write(0, 0x18, 0x1F), write(10, 0x04, 0x41)];
        music.extend((1..15).map(|frame| write(frame * PAL_FRAME_CYCLES, 0x18, 0x1F - frame as u8)));
        let none = samples(&music);
        assert!(none.writes.is_empty() && none.frames == 0);
        // The same with a square of a hundred steps in the third frame.
        let mut with = music.clone();
        with.extend((0..100).map(|step| write(2 * PAL_FRAME_CYCLES + 50 + step * 100, 0x18, if step % 2 == 0 { 0x1F } else { 0x10 })));
        with.sort_by_key(|write| write.cycle);
        let found = samples(&with);
        assert_eq!(found.frames, 1);
        // Every volume write, the level alone, and no other register.
        assert_eq!(found.writes.len(), with.iter().filter(|write| write.addr == 0x18).count());
        assert!(found.writes.iter().all(|write| write.addr == 0x18 && write.val <= 0x0F));
        assert!(found.writes.windows(2).all(|pair| pair[0].cycle <= pair[1].cycle));
    }

    #[test]
    fn pitch_movement_plays_back_frame_for_frame() {
        // An arpeggio that does not go upwards, a step a frame.
        let (mut freq_hi, mut control) = ([0x1C; 64], [0x20; 64]);
        for call in 1..=24 {
            freq_hi[call] = [0x1C, 0x2A, 0x23][(call - 1) % 3];
            control[call] = 0x21;
        }
        let report = scripted_report(&freq_hi, &control);
        assert_eq!((report.pitch.hits, report.pitch.of), (24, 24), "{report}");

        // Two pitches under one gate: two notes, the second tied to the first.
        let (mut freq_hi, mut control) = ([0x1C; 64], [0x40; 64]);
        for call in 1..=32 {
            freq_hi[call] = if call <= 16 { 0x1C } else { 0x23 };
            control[call] = 0x41;
        }
        let report = scripted_report(&freq_hi, &control);
        assert_eq!((report.pitch.hits, report.pitch.of), (32, 32), "{report}");

        // A waveform step of four frames inside the note.
        let (freq_hi, mut control) = ([0x1C; 64], [0x20; 64]);
        for call in 1..=24 {
            control[call] = if (2..=5).contains(&call) { 0x41 } else { 0x21 };
        }
        let report = scripted_report(&freq_hi, &control);
        assert_eq!((report.waveform.hits, report.waveform.of), (24, 24), "{report}");

        // A register slide, down to the end of the note.
        let (mut freq_hi, mut control) = ([0x10; 64], [0x20; 64]);
        for call in 1..=20 {
            freq_hi[call] = 0x40 - (call as u8 - 1);
            control[call] = 0x21;
        }
        let report = scripted_report(&freq_hi, &control);
        assert_eq!((report.pitch.hits, report.pitch.of, report.gate.fraction()), (20, 20, 1.0), "{report}");

        // A drum: a noise frame at a fixed pitch, then a falling pulse.
        let (mut freq_hi, mut control) = ([0x10; 64], [0x40; 64]);
        for (i, (hi, wave)) in [(0xC8, 0x81), (0x40, 0x41), (0x30, 0x41), (0x24, 0x41), (0x1C, 0x41)].into_iter().enumerate() {
            freq_hi[i + 1] = hi;
            control[i + 1] = wave;
        }
        let report = scripted_report(&freq_hi, &control);
        assert_eq!(report.waveform.fraction(), 1.0, "{report}");
        // Four pulse frames: the noise frame has no pitch to compare.
        assert_eq!((report.pitch.hits, report.pitch.of), (4, 4), "{report}");
    }

    #[test]
    fn a_song_with_nothing_to_play_replays_as_silence() {
        let empty = Song { clock_hz: 985_248, frame_cycles: PAL_FRAME_CYCLES as u32, duration_cycles: 10 * PAL_FRAME_CYCLES, chips: 1, patches: Vec::new(), programs: Vec::new(), filter: Vec::new(), notes: Vec::new() };
        assert!(replay(&empty).is_empty());
        let report = compare(&empty, &[], &[]);
        assert_eq!((report.frames, report.gate.fraction(), report.pitch.fraction()), (10, 1.0, 1.0));
    }
}
