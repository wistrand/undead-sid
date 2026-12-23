//! A version 1 patch played: "Playing a patch" in docs/sidpatch.md, rule for rule. The
//! reference for that part of the spec, and what its test vectors are made with.
//!
//! One chip, three voices, and the registers as the calls leave them. The caller makes
//! the calls: [Player::note_on] is call 0 of a note, [Player::call] each later one, at
//! the patch's rate ([call_cycles]). Which voice plays a note, and when, is the
//! caller's business.

use crate::bank::{register, Clock, Filter, Modulator, Patch, Pitch, PitchEnd, PitchStep, Pulse};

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
    patch: Patch,
    clock: Clock,
    midi: u8,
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
    /// Which of the patch's chords the note plays, if its pitch is of that kind.
    chord: usize,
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
    pub fn note_on(&mut self, voice: usize, midi: u8, patch: &Patch, clock: Clock) {
        self.note_on_chord(voice, midi, patch, clock, 0);
    }

    /// [Player::note_on] for a note that says which of the patch's chords it plays,
    /// counted from 0. One the patch has not, or a patch without chords: as the first.
    pub fn note_on_chord(&mut self, voice: usize, midi: u8, patch: &Patch, clock: Clock, chord: usize) {
        let base = voice * 7;
        let width = match patch.pulse {
            None => 2048,
            Some(Pulse::Fixed(width)) => width,
            Some(Pulse::Sweep { start, .. } | Pulse::Wrap { start, .. }) => start,
            Some(Pulse::Swing { low, start, .. }) => start.unwrap_or(low),
        };
        let note = Note { patch: patch.clone(), clock, midi, age: 0, off: None, wave_at: 0, wave_left: patch.wave[0].frames, width: width as i32, up: true, chord };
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
                Modulator::Interval(cents) => register(clock, 100 * midi as i32 + cents as i32),
                Modulator::Register(value) => value,
            };
            let pitch = self.on_chip(pitch, clock);
            self.set_word(before * 7, pitch);
        }
        // 6. The control register, as step 0 has it.
        self.set(base + 4, patch.wave[0].control);
        self.notes[voice] = Some(note);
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
        let pitch = self.on_chip(note.pitch(), note.clock);
        self.set_word(base, pitch);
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
    fn note_register(&self) -> u16 {
        register(self.clock, 100 * self.midi as i32)
    }

    /// The frequency register at the note's age, in the patch's clock.
    fn pitch(&self) -> u16 {
        let (age, base) = (self.age as usize, self.note_register());
        let value = |step: PitchStep| match step {
            PitchStep::Cents(cents) => register(self.clock, 100 * self.midi as i32 + cents as i32),
            PitchStep::Offset(offset) => (base as i32 + offset).clamp(0, 0xFFFF) as u16,
            PitchStep::Register(value) => value,
        };
        match &self.patch.pitch {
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
                let size = register(self.clock, 100 * self.midi as i32 + depth as i32) as i64 - base as i64 + growth as i64 * grown as i64 / 16;
                (base as i64 + count * size).clamp(0, 0xFFFF) as u16
            }
        }
    }

    /// The cutoff at the note's age. None for a note that sets no cutoff.
    fn cutoff(&self) -> Option<u16> {
        self.patch.filter.as_ref()?.cutoff_at(self.age)
    }
}
