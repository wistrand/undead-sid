//! A version 1 patch played: "Playing a patch" in docs/sidpatch.md, rule for rule. The
//! reference for that part of the spec, and what its test vectors are made with.
//!
//! One chip, three voices, and the registers as the calls leave them. The caller makes
//! the calls: [Player::note_on] is call 0 of a note, [Player::call] each later one, at
//! the patch's rate ([call_cycles]). Which voice plays a note, and when, is the
//! caller's business.

use crate::bank::{register, Clock, Filter, Modulator, Patch, Pitch, PitchEnd, PitchStep, Pulse, TableEnd};
use std::sync::Arc;

/// The length of a call of a patch with this rate, in cycles of the chip's clock:
/// "Another clock" in the spec.
pub fn call_cycles(rate: u32, patch: Clock, chip: Clock) -> u32 {
    if patch == chip {
        return rate;
    }
    let (from, to) = (patch.hz() as u64, chip.hz() as u64);
    ((rate as u64 * to + from / 2) / from) as u32
}

/// A note on a voice, from its note-on to the next note-on there.
struct Note {
    /// Shared with whoever started the note. A patch may hold 64 tables of 1024 steps,
    /// and with a copy for each of a million note-ons a song of 135 kB took 24 s
    /// (2026-12-29).
    patch: Arc<Patch>,
    /// The note's pitch, in cents above MIDI note 0.
    cents: i32,
    /// The patch whose pitch program the note plays and the clock its values are for:
    /// its own, or that of a note tied on with one of its own ([Player::tie_program]).
    pitch_of: Arc<Patch>,
    pitch_clock: Clock,
    /// The note's age at call 0 of that program. Above the age between a tie that
    /// starts a program and the voice's next call: [Note::pitch_age].
    pitch_from: u32,
    /// A slide the program had ended in was stopped by a tie, and what it had added
    /// dropped.
    slide_over: bool,
    /// Calls since the note-on.
    age: u32,
    /// Calls since the note-off, once there has been one.
    off: Option<u32>,
    wave_at: usize,
    /// Calls the wave step still has, this one included.
    wave_left: u8,
    width: i32,
    /// Which way a swing is moving.
    up: bool,
    /// Which of the pitch program's chords the note plays, if it is of that kind.
    chord: usize,
    /// The note is on its way to its pitch from another ([Player::tie_pitch]).
    glide: Option<Glide>,
}

/// A pitch on its way to a note's in a line: where it set out, in cents above MIDI
/// note 0, the calls it takes and those it has had.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Glide {
    from: i32,
    calls: u32,
    done: u32,
}

/// What a player's past still bears on what it does next ([Player::state]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    registers: [u8; 25],
    filter: Option<usize>,
    notes: [Option<NoteState>; 3],
}

/// A note as far as its future goes: its counts of calls are kept only as far as its
/// programs can still tell them apart.
#[derive(Clone, Debug, PartialEq, Eq)]
struct NoteState {
    patch: Same,
    cents: i32,
    pitch_of: Same,
    pitch_clock: Clock,
    slide_over: bool,
    age: u32,
    /// None: the pitch program has not had its call 0.
    pitch_age: Option<u32>,
    off: Option<u32>,
    wave_at: usize,
    wave_left: u8,
    width: i32,
    up: bool,
    chord: usize,
    glide: Option<Glide>,
}

/// A patch in a state, as the one a note was handed: two are equal when they are the
/// same one, and nothing in them is compared. A state is kept for each round of a song
/// that goes round and compared with every one before it, and with a patch of 64
/// tables of 1024 steps in each, compared step by step, a song of 134 kB was stopped
/// after 90 s, not done (2026-12-29).
#[derive(Clone, Debug)]
struct Same(Arc<Patch>);

impl PartialEq for Same {
    fn eq(&self, other: &Same) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Same {}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

/// A count of calls that only matters up to a lead, and after it by its place in a
/// round of so many calls: the least count that is told apart from no other. Without a
/// round, the count as it is.
fn told(count: u32, lead: u32, round: Option<u64>) -> u32 {
    match round {
        Some(round) if count >= lead => lead + ((count - lead) as u64 % round.max(1)) as u32,
        _ => count,
    }
}

pub struct Player {
    chip: Clock,
    registers: [u8; 25],
    notes: [Option<Note>; 3],
    /// The voice whose note moves the cutoff: the last one started with a filter that is
    /// more than a routing.
    filter: Option<usize>,
    writes: Vec<(u8, u8)>,
}

impl Player {
    /// A player for a chip on this clock, every register 0. The volume, like everything
    /// else no patch writes, is the caller's ([Player::poke]).
    pub fn new(chip: Clock) -> Player {
        Player { chip, registers: [0; 25], notes: [None, None, None], filter: None, writes: Vec::new() }
    }

    /// The registers $D400 to $D418 as the calls so far leave them.
    pub fn registers(&self) -> &[u8; 25] {
        &self.registers
    }

    /// The writes since the last time, in order, as (register, value). A register is
    /// written when its value changes.
    pub fn take_writes(&mut self) -> Vec<(u8, u8)> {
        std::mem::take(&mut self.writes)
    }

    /// Write a register as the song or the caller would: the volume, a filter that no
    /// patch sets.
    pub fn poke(&mut self, register: u8, value: u8) {
        self.set(register as usize, value);
    }

    /// What the calls so far still bear on those to come. Two players whose states are
    /// equal, called alike from there on, leave the same registers after every call:
    /// what a song that goes round is found to repeat by. A note's age is in it only as
    /// far as a program can still tell: not past the end of a table that holds, and by
    /// its place in one that goes round. A patch is in it as the one a note was handed,
    /// not by what it holds: two notes have the same patch where they were started
    /// with the same shared one ([Player::note_on_cents]).
    pub fn state(&self) -> State {
        State { registers: self.registers, filter: self.filter, notes: [0, 1, 2].map(|voice| self.notes[voice].as_ref().map(Note::state)) }
    }

    /// Whether the voice holds a note: one started and not yet let go.
    pub fn holds(&self, voice: usize) -> bool {
        self.notes[voice].as_ref().is_some_and(|note| note.off.is_none())
    }

    fn set(&mut self, register: usize, value: u8) {
        if self.registers[register] != value {
            self.registers[register] = value;
            self.writes.push((register as u8, value));
        }
    }

    fn set_word(&mut self, register: usize, value: u16) {
        self.set(register, value as u8);
        self.set(register + 1, (value >> 8) as u8);
    }

    fn set_cutoff(&mut self, cutoff: u16) {
        self.set(0x15, (cutoff & 7) as u8);
        self.set(0x16, (cutoff >> 3) as u8);
    }

    /// A frequency register value of a patch's clock as the chip's clock needs it.
    fn on_chip(&self, value: u16, clock: Clock) -> u16 {
        if clock == self.chip {
            return value;
        }
        let (from, to) = (clock.hz() as u64, self.chip.hz() as u64);
        ((value as u64 * from + to / 2) / to).min(0xFFFF) as u16
    }

    /// Call 0 of a note: the voice (0 to 2) starts MIDI note midi with this patch,
    /// whose values are for clock. Whatever the voice's last note had running ends.
    /// The note gets a copy of the patch for itself: for many notes, or where states
    /// are compared, [Player::note_on_cents] takes one that is shared.
    pub fn note_on(&mut self, voice: usize, midi: u8, patch: &Patch, clock: Clock) {
        self.note_on_chord(voice, midi, patch, clock, 0);
    }

    /// [Player::note_on] for a note that says which of the patch's chords it plays,
    /// counted from 0. One the patch has not, or a patch without chords: as the first.
    pub fn note_on_chord(&mut self, voice: usize, midi: u8, patch: &Patch, clock: Clock, chord: usize) {
        self.note_on_cents(voice, 100 * midi as i32, &Arc::new(patch.clone()), clock, chord);
    }

    /// [Player::note_on_chord] for a note that is not on a MIDI note: its pitch in cents
    /// above MIDI note 0, which is what every rule of "Pitch, exactly" counts from. A
    /// note of a song with its tuning. On a voice whose gate is up this writes no gate
    /// edge, since a register is written when its value changes: every program starts
    /// and the chip's envelope runs on. The patch is shared and not copied.
    pub fn note_on_cents(&mut self, voice: usize, cents: i32, patch: &Arc<Patch>, clock: Clock, chord: usize) {
        let base = voice * 7;
        let width = match patch.pulse {
            None => 2048,
            Some(Pulse::Fixed(width)) => width,
            Some(Pulse::Sweep { start, .. } | Pulse::Wrap { start, .. }) => start,
            Some(Pulse::Swing { low, start, .. }) => start.unwrap_or(low),
        };
        let note = Note { patch: Arc::clone(patch), cents, pitch_of: Arc::clone(patch), pitch_clock: clock, pitch_from: 0, slide_over: false, age: 0, off: None, wave_at: 0, wave_left: patch.wave[0].frames, width: width as i32, up: true, chord, glide: None };
        // 1. The envelope.
        let envelope = patch.envelope.start.word();
        self.set(base + 5, (envelope >> 8) as u8);
        self.set(base + 6, envelope as u8);
        // 2. The pulse width.
        self.set_word(base + 2, width);
        // 3. The pitch.
        let pitch = self.on_chip(note.pitch(), clock);
        self.set_word(base, pitch);
        // 4. The filter: the patch's own bits, every other one as it was.
        let routing = 1u8 << voice;
        match &patch.filter {
            None => self.set(0x17, self.registers[0x17] & !routing),
            Some(Filter::Routed) => self.set(0x17, self.registers[0x17] | routing),
            Some(Filter::Fixed { tone, .. } | Filter::Table { tone, .. } | Filter::Sweep { tone, .. } | Filter::Wrap { tone, .. }) => {
                self.set(0x17, tone.resonance << 4 | (self.registers[0x17] & 0x0F) | routing);
                self.set(0x18, (self.registers[0x18] & 0x8F) | (tone.modes & 0x70));
                self.set_cutoff(note.cutoff().unwrap_or(0));
                self.filter = Some(voice);
            }
        }
        if self.filter == Some(voice) && matches!(patch.filter, None | Some(Filter::Routed)) {
            // The note that moved the cutoff is over.
            self.filter = None;
        }
        // 5. The modulator, if the voice before this one holds no note.
        let before = (voice + 2) % 3;
        if let (Some(modulator), false) = (patch.modulator, self.holds(before)) {
            self.notes[before] = None;
            if self.filter == Some(before) {
                self.filter = None;
            }
            self.set(before * 7 + 4, 0);
            let pitch = match modulator {
                Modulator::Interval(interval) => register(clock, cents + interval as i32),
                Modulator::Register(value) => value,
            };
            let pitch = self.on_chip(pitch, clock);
            self.set_word(before * 7, pitch);
        }
        // 6. The control register, as step 0 has it.
        self.set(base + 4, patch.wave[0].control);
        self.notes[voice] = Some(note);
    }

    /// The note the voice holds moves to another pitch, in cents above MIDI note 0, with
    /// no new note-on: every program runs on, the pitch program from the new pitch. A
    /// slide that its pitch table had ended in stops, and what it had added is dropped.
    /// The next [Player::call] of the voice writes the pitch. Nothing, and false, if
    /// the voice holds no note. A note tied to the one before it in a song.
    ///
    /// With `over` above 0 the pitch gets there in a line in cents over so many calls,
    /// from where the note's own pitch stands (not counting what its pitch program
    /// adds): in the voice's next call it is still there, and `over` calls later at the
    /// new pitch. The pitch program runs on top of the line.
    pub fn tie_pitch(&mut self, voice: usize, cents: i32, over: u32) -> bool {
        let Some(note) = self.notes[voice].as_mut().filter(|note| note.off.is_none()) else {
            return false;
        };
        let from = note.cents_now();
        note.glide = Some(Glide { from, calls: over, done: 0 }).filter(|_| over > 0 && from != cents);
        // A program that a tie of this call started has had no call: it slides nowhere yet.
        let age = note.pitch_age();
        let sliding = note.pitch_of.pitch.as_ref().and_then(|pitch| pitch.table(note.chord)).is_some_and(|(steps, end)| matches!(end, PitchEnd::Slide { .. }) && age.is_some_and(|age| age as usize >= steps.len()));
        note.slide_over |= sliding;
        note.cents = cents;
        true
    }

    /// As [Player::tie_pitch], and the pitch program is this patch's from its start,
    /// with this chord: call 0 of it is the voice's next [Player::call]. Envelope,
    /// waveform, pulse width and filter run on as the held note's patch has them.
    pub fn tie_program(&mut self, voice: usize, cents: i32, patch: &Arc<Patch>, clock: Clock, chord: usize, over: u32) -> bool {
        if !self.tie_pitch(voice, cents, over) {
            return false;
        }
        let note = self.notes[voice].as_mut().expect("held");
        (note.pitch_of, note.pitch_clock, note.pitch_from, note.slide_over, note.chord) = (Arc::clone(patch), clock, note.age + 1, false, chord);
        true
    }

    /// The filter as a song has it: the cutoff, the resonance and the mode bits of
    /// $D418, where there are any to set. No note's filter program moves the cutoff
    /// after this, until a note with a filter of its own kind starts. The routing bits
    /// stay the notes'.
    pub fn hold_filter(&mut self, filter: Option<(u16, u8, u8)>) {
        self.filter = None;
        if let Some((cutoff, resonance, modes)) = filter {
            self.set_cutoff(cutoff & 0x07FF);
            self.set(0x17, (resonance & 0x0F) << 4 | (self.registers[0x17] & 0x0F));
            self.set(0x18, (self.registers[0x18] & 0x8F) | (modes & 0x70));
        }
    }

    /// The note-off of the voice's note. Nothing if it holds none.
    pub fn note_off(&mut self, voice: usize) {
        let Some(note) = self.notes[voice].as_mut().filter(|note| note.off.is_none()) else {
            return;
        };
        note.off = Some(0);
        let (control, cut) = (note.patch.wave[note.wave_at].control, note.patch.cut);
        // A cut that does not wait is written before the gate is cleared.
        if let Some(cut) = cut.filter(|cut| cut.after == 0) {
            let envelope = cut.envelope.word();
            self.set(voice * 7 + 5, (envelope >> 8) as u8);
            self.set(voice * 7 + 6, envelope as u8);
        }
        self.set(voice * 7 + 4, control & !1);
    }

    /// One later call of the voice's note: its programs step. Nothing if the voice has
    /// had no note.
    pub fn call(&mut self, voice: usize) {
        let Some(mut note) = self.notes[voice].take() else {
            return;
        };
        let base = voice * 7;
        note.age += 1;
        if let Some(off) = note.off.as_mut() {
            *off += 1;
        }
        // The envelope: a step of its table while the note is held, the cut after.
        let envelope = match note.off {
            None => note.patch.envelope.steps.iter().find(|&&(at, _)| at as u32 == note.age).map(|&(_, values)| values),
            Some(off) => note.patch.cut.filter(|cut| cut.after > 0 && cut.after as u32 == off).map(|cut| cut.envelope),
        };
        if let Some(values) = envelope {
            self.set(base + 5, (values.word() >> 8) as u8);
            self.set(base + 6, values.word() as u8);
        }
        // The frequency.
        let pitch = self.on_chip(note.pitch(), note.pitch_clock);
        self.set_word(base, pitch);
        // A pitch on its way is a call further on.
        if let Some(glide) = note.glide.as_mut() {
            glide.done += 1;
            if glide.done >= glide.calls {
                note.glide = None;
            }
        }
        // The pulse width.
        match note.patch.pulse {
            None | Some(Pulse::Fixed(_)) => {}
            Some(Pulse::Sweep { step, .. }) => note.width = (note.width + step as i32).clamp(0, 4095),
            Some(Pulse::Wrap { step, .. }) => note.width = (note.width + step as i32).rem_euclid(4096),
            Some(Pulse::Swing { low, high, step, .. }) => {
                note.width += if note.up { step as i32 } else { -(step as i32) };
                // Past an end it stops on the end, and moves the other way from the
                // next call.
                if note.width >= high as i32 {
                    (note.width, note.up) = (high as i32, false);
                } else if note.width <= low as i32 {
                    (note.width, note.up) = (low as i32, true);
                }
            }
        }
        self.set_word(base + 2, note.width as u16);
        // The filter, if this note has it.
        if self.filter == Some(voice) {
            if let Some(cutoff) = note.cutoff() {
                self.set_cutoff(cutoff);
            }
        }
        // The control register, when a step starts.
        note.wave_left = note.wave_left.saturating_sub(1);
        if note.wave_left == 0 {
            let next = match note.patch.wave_loop {
                Some(from) if note.wave_at + 1 == note.patch.wave.len() => Some(from as usize),
                _ => Some(note.wave_at + 1).filter(|&next| next < note.patch.wave.len()),
            };
            if let Some(next) = next {
                note.wave_at = next;
                note.wave_left = note.patch.wave[next].frames;
                let control = note.patch.wave[next].control;
                self.set(base + 4, if note.off.is_some() { control & !1 } else { control });
            }
        }
        self.notes[voice] = Some(note);
    }
}

impl Note {
    /// Calls the pitch program has had since its call 0. None between a tie that starts
    /// one and the voice's next call, which is its call 0: a second tie in that call,
    /// or a state taken after it, finds the program not begun. The difference taken
    /// plainly wrapped there, and a slide the new program ends in never slid.
    fn pitch_age(&self) -> Option<u32> {
        self.age.checked_sub(self.pitch_from)
    }

    fn state(&self) -> NoteState {
        // The envelope's table, read while the note is held, and the cutoff count the
        // note's age.
        let mut lead = match self.off {
            None => self.patch.envelope.steps.iter().map(|&(at, _)| at as u32 + 1).max().unwrap_or(0),
            Some(_) => 0,
        };
        let mut round = 1u64;
        match &self.patch.filter {
            None | Some(Filter::Routed | Filter::Fixed { .. }) => {}
            // By then it stands at an end.
            Some(Filter::Sweep { .. }) => lead = lead.max(2048),
            Some(Filter::Wrap { step, .. }) => round = 2048 / gcd((*step as i64).rem_euclid(2048) as u64, 2048),
            Some(Filter::Table { steps, end, .. }) => {
                lead = lead.max(steps.len() as u32);
                if let TableEnd::Loop(from) = *end {
                    if (from as usize) < steps.len() {
                        round = (steps.len() - from as usize) as u64;
                    }
                }
            }
        }
        // The pitch program counts from where it began.
        let (pitch_lead, pitch_round) = match &self.pitch_of.pitch {
            None => (0, Some(1)),
            Some(pitch @ (Pitch::Table { .. } | Pitch::Chords(_))) => match pitch.table(self.chord) {
                None => (0, Some(1)),
                Some((steps, end)) => {
                    let length = steps.len() as u32;
                    match *end {
                        PitchEnd::Hold => (length, Some(1)),
                        PitchEnd::Loop(from) => (length, Some((length as u64).saturating_sub(from as u64))),
                        PitchEnd::Slide { .. } if self.slide_over => (length, Some(1)),
                        PitchEnd::Slide { frames, .. } if frames > 0 => (length + frames as u32, Some(1)),
                        // The register goes round, so the slide does.
                        PitchEnd::Slide { step, .. } => (length, Some(0x10000 / gcd((step as i64).rem_euclid(0x10000) as u64, 0x10000))),
                    }
                }
            },
            Some(Pitch::Swell { delay, low, high, growth, frames, .. }) => {
                let round = 2 * (*high as i64 - *low as i64).max(0) as u64;
                match (*growth, *frames) {
                    (0, _) => (*delay as u32, Some(round)),
                    (_, 0) => (0, None),
                    (_, frames) => ((*delay).max(frames) as u32, Some(round)),
                }
            }
        };
        // The calls since the note-off count up to the cut.
        let off = self.off.map(|off| match self.patch.cut {
            Some(cut) if cut.after > 0 => off.min(cut.after as u32),
            _ => 0,
        });
        // A last step with nothing after it lasts however long it has left.
        let last = self.patch.wave_loop.is_none() && self.wave_at + 1 == self.patch.wave.len();
        NoteState {
            patch: Same(Arc::clone(&self.patch)),
            cents: self.cents,
            pitch_of: Same(Arc::clone(&self.pitch_of)),
            pitch_clock: self.pitch_clock,
            slide_over: self.slide_over,
            age: told(self.age, lead, Some(round)),
            pitch_age: self.pitch_age().map(|age| told(age, pitch_lead, pitch_round)),
            off,
            wave_at: self.wave_at,
            wave_left: if last { 0 } else { self.wave_left },
            width: self.width,
            up: self.up,
            chord: self.chord,
            glide: self.glide,
        }
    }

    /// The note's own pitch in this call, in cents above MIDI note 0: the note's, or
    /// where it stands on its way there, to the nearest cent and a half upward.
    fn cents_now(&self) -> i32 {
        match self.glide {
            None => self.cents,
            Some(Glide { from, calls, done }) => {
                let (way, calls) = ((self.cents - from) as i64, calls as i64);
                from + (2 * way * done as i64 + calls).div_euclid(2 * calls) as i32
            }
        }
    }

    fn note_register(&self) -> u16 {
        register(self.pitch_clock, self.cents_now())
    }

    /// The frequency register at the age of the note's pitch program, in that program's
    /// clock.
    fn pitch(&self) -> u16 {
        let (age, base) = (self.pitch_age().unwrap_or(0) as usize, self.note_register());
        let value = |step: PitchStep| match step {
            PitchStep::Cents(cents) => register(self.pitch_clock, self.cents_now() + cents as i32),
            PitchStep::Offset(offset) => (base as i32 + offset).clamp(0, 0xFFFF) as u16,
            PitchStep::Register(value) => value,
        };
        match &self.pitch_of.pitch {
            None => base,
            Some(pitch @ (Pitch::Table { .. } | Pitch::Chords(_))) => {
                let Some((steps, end)) = pitch.table(self.chord) else { return base };
                let length = steps.len();
                if age < length {
                    return value(steps[age]);
                }
                match *end {
                    PitchEnd::Hold => value(steps[length - 1]),
                    PitchEnd::Loop(from) => value(steps[from as usize + (age - length) % (length - from as usize)]),
                    PitchEnd::Slide { .. } if self.slide_over => value(steps[length - 1]),
                    PitchEnd::Slide { step, frames } => {
                        let calls = age + 1 - length;
                        let calls = if frames == 0 { calls } else { calls.min(frames as usize) };
                        // The register wraps at either end, as one that is added to does.
                        (value(steps[length - 1]) as i64 + step as i64 * calls as i64).rem_euclid(0x10000) as u16
                    }
                }
            }
            Some(Pitch::Swell { delay, low, high, start, depth, growth, frames }) => {
                let (delay, low, high, start, depth, growth, frames) = (*delay, *low, *high, *start, *depth, *growth, *frames);
                let round = 2 * (high as i32 - low as i32) as usize;
                let at = (start as usize + age) % round;
                let count = if age < delay as usize { 0 } else { low as i64 + at.min(round - at) as i64 };
                let grown = if frames == 0 { age } else { age.min(frames as usize) };
                let size = register(self.pitch_clock, self.cents_now() + depth as i32) as i64 - base as i64 + growth as i64 * grown as i64 / 16;
                (base as i64 + count * size).clamp(0, 0xFFFF) as u16
            }
        }
    }

    /// The cutoff at the note's age. None for a note that sets no cutoff.
    fn cutoff(&self) -> Option<u16> {
        self.patch.filter.as_ref()?.cutoff_at(self.age)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bank::Bank;

    /// Every patch of the format's test vectors, held and let go: wherever two calls
    /// leave the player in the same state, the calls after them leave the same
    /// registers. And a program that goes round does come back to a state it had.
    #[test]
    fn equal_states_have_equal_futures() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/sidpatch/vectors");
        let (mut patches, mut again) = (0, 0);
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let vector = crate::json::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
            let bank = Bank::from_json(vector.get("bank").unwrap()).unwrap();
            for slot in &bank.patches {
                let patch = Arc::new(slot.played());
                for off in [None, Some(0), Some(3), Some(40)] {
                    for tie in [false, true] {
                        let mut player = Player::new(Clock::Pal);
                        player.poke(0x18, 15);
                        player.note_on_cents(1, 5700, &patch, bank.clock_of(&patch), 1);
                        let (mut states, mut registers) = (Vec::new(), Vec::new());
                        for call in 0..9000 {
                            if off == Some(call) {
                                player.note_off(1);
                            }
                            if tie && call == 7 {
                                player.tie_program(1, 6230, &patch, bank.clock_of(&patch), 0, if off.is_none() { 9 } else { 0 });
                            }
                            states.push(player.state());
                            registers.push(*player.registers());
                            player.call(1);
                        }
                        patches += 1;
                        // The first call whose state comes again, and each time it does.
                        // From there on nothing but calls may happen: after the tie
                        // and the note-off.
                        let quiet = off.map_or(0, |off| off + 1).max(if tie { 18 } else { 0 });
                        let first = (quiet..quiet + 300).find(|&i| (i + 1..i + 4200).any(|j| states[j] == states[i]));
                        let Some(first) = first else { continue };
                        again += 1;
                        for later in (first + 1..4600).filter(|&j| states[j] == states[first]) {
                            assert_eq!(registers[first..first + 4300], registers[later..later + 4300], "{}: {} with off {off:?}, calls {first} and {later}", path.display(), slot.name);
                        }
                    }
                }
            }
        }
        assert!(patches > 200 && again * 10 > patches * 9, "{again} of {patches} come back to a state they had");
    }

    /// A tie that starts a pitch program, and in the same call another tie or a state
    /// taken: the program has had no call. Its age was taken as a difference that
    /// wrapped there, so a slide it ends in was held over before it began.
    #[test]
    fn a_program_tied_on_and_tied_again_in_one_call_still_slides() {
        let bank = Bank::from_json(&crate::json::parse(r#"{"sidpatch": 1, "patches": [{"id": "s", "name": "s", "envelope": {"kind": "fixed", "attack": 0, "decay": 9, "sustain": 8, "release": 6}, "wave": [{"control": ["gate", "saw"]}], "pitch": {"kind": "table", "steps": [0], "end": {"kind": "slide", "step": 100, "frames": 0}}}]}"#).unwrap()).unwrap();
        let patch = Arc::new(bank.patches[0].played());
        let frequency = |player: &Player| u16::from_le_bytes([player.registers()[0], player.registers()[1]]);
        let run = |again: bool| {
            let mut player = Player::new(Clock::Pal);
            player.note_on_cents(0, 6000, &patch, Clock::Pal, 0);
            for _ in 0..5 {
                player.call(0);
            }
            assert!(player.tie_program(0, 6200, &patch, Clock::Pal, 0, 0));
            if again {
                assert!(player.tie_pitch(0, 6200, 0));
            }
            // The state between the tie and the call is none the calls after it have.
            let between = player.state();
            let mut out = Vec::new();
            for _ in 0..6 {
                player.call(0);
                assert!(player.state() != between);
                out.push(frequency(&player));
            }
            out
        };
        let (once, twice) = (run(false), run(true));
        assert_eq!(once, twice);
        assert!(once.windows(2).skip(1).all(|pair| pair[1] == pair[0] + 100), "{once:?}");
    }
}
