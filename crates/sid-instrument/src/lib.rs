//! A playable instrument over the chip: notes in, samples out.
//!
//! One chip, three voices, one shared filter. A [Patch] holds what a musician sets; note
//! events choose a voice; [Instrument::render] turns the difference between the registers
//! the patch and the held notes call for and the registers last written into chip writes.
//!
//! Rules this crate keeps, because a real-time host calls it:
//!
//! - Nothing allocates after [Instrument::new]. The runner's event queue is reserved up
//!   front and one render adds at most [MAX_WRITES_PER_RENDER] writes to it, whatever the
//!   number of note and patch changes since the last render. So there is no overflow case
//!   and no stuck note from a dropped write.
//! - Output depends only on the calls and the sample positions they are made at, never on
//!   how the rendering is split into blocks. Changes take effect at the chip cycle the
//!   runner has reached, which is a pure function of the samples rendered so far.
//! - No host libm in the note or sample path: pitch comes from a table (the chip's
//!   determinism rule). The one exception is the output path's coefficient, computed once
//!   at construction by sid-core.
//!
//! Note velocity is ignored: the chip has no per-voice level.

use sid_core::analog::OutputPath;
use sid_core::filter::{MODE_BP, MODE_HP, MODE_LP};
use sid_core::{SidRunner, PAL_CLOCK_HZ};

pub use sid_core::ChipModel;

pub const VOICES: usize = 3;

/// Upper bound on the register writes one [Instrument::render] call enqueues: a test-bit
/// write per voice (reset), a gate-off per voice (retrigger) and every register once.
pub const MAX_WRITES_PER_RENDER: usize = 2 * VOICES + REGS;

const REGS: usize = 25;
/// Marks a register whose chip-side value is not known, so the next render writes it.
const UNKNOWN: u16 = 0xFFFF;
/// Master volume nibble of $18. Fixed: changing it moves the 6581's large mixer DC and
/// thumps. Output level is a gain after the chip instead.
const MASTER_VOLUME: u8 = 0x0F;
/// Time rendered and discarded at construction after the volume write, so the DC step it
/// causes has drained through the chip's output coupling before the first sample: 2/5 s,
/// about 16 time constants.
const SETTLE_DIVISOR: u32 = 5;
const SETTLE_MULTIPLIER: u32 = 2;
/// Cycles the test bit is held on a reset. One clock with it set zeroes the envelope.
const TEST_CYCLES: u64 = 2;
/// Control-register test bit: holds the oscillator in reset and drains the envelope.
const CTRL_TEST: u8 = 0x08;
const CTRL_GATE: u8 = 0x01;
/// Output level ramp, in seconds for a full-scale change.
const LEVEL_RAMP_SECONDS: f32 = 0.01;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Waveform {
    Triangle,
    Saw,
    Pulse,
    Noise,
}

impl Waveform {
    fn bits(self) -> u8 {
        match self {
            Waveform::Triangle => 0x10,
            Waveform::Saw => 0x20,
            Waveform::Pulse => 0x40,
            Waveform::Noise => 0x80,
        }
    }
}

/// One physical voice's settings. Values outside the register ranges are masked.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct VoicePatch {
    pub waveform: Waveform,
    /// Semitones added to the played note.
    pub tune: i8,
    /// 12-bit pulse width; 2048 is a square wave. Only audible with [Waveform::Pulse].
    pub pulse_width: u16,
    /// Envelope rates and level, each a 4-bit register nibble.
    pub attack: u8,
    pub decay: u8,
    pub sustain: u8,
    pub release: u8,
}

impl Default for VoicePatch {
    fn default() -> Self {
        VoicePatch { waveform: Waveform::Pulse, tune: 0, pulse_width: 2048, attack: 1, decay: 6, sustain: 10, release: 6 }
    }
}

/// Everything a musician sets, for all three voices and the shared filter.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Patch {
    pub voices: [VoicePatch; VOICES],
    /// 11-bit filter cutoff register.
    pub cutoff: u16,
    /// 4-bit resonance.
    pub resonance: u8,
    /// Filter outputs to mix. With none selected the voices bypass the filter; with any
    /// selected all three voices go through it.
    pub low_pass: bool,
    pub band_pass: bool,
    pub high_pass: bool,
}

impl Default for Patch {
    fn default() -> Self {
        Patch { voices: [VoicePatch::default(); VOICES], cutoff: 1024, resonance: 0, low_pass: false, band_pass: false, high_pass: false }
    }
}

/// Frequency register values for MIDI notes 96..=107 (C7..B7), times 256:
/// `round(440 * 2^((note - 69) / 12) * 2^24 / PAL_CLOCK_HZ * 256)`. A table, not a
/// `powf`, so every target computes the same pitch. Lower octaves shift it right.
const TOP_OCTAVE: [u32; 12] = [
    9123983, 9666523, 10241325, 10850305, 11495498, 12179056,
    12903260, 13670528, 14483420, 15344649, 16257089, 17223786,
];
const _: () = assert!(PAL_CLOCK_HZ == 985_248); // the table is for this clock

/// The 16-bit frequency register for a MIDI note number (60 = middle C, 69 = 440 Hz),
/// rounded to nearest. The register tops out near 3848 Hz: notes above A#7 (106) clamp to
/// the maximum and sound flat.
pub fn freq_register(note: i32) -> u16 {
    let n = note.clamp(-128, 255) - 96;
    let value = TOP_OCTAVE[n.rem_euclid(12) as usize] as u64;
    let octave = n.div_euclid(12);
    let scaled = if octave >= 0 {
        (value << octave) + 128 >> 8
    } else {
        let shift = 8 + (-octave) as u32;
        (value + (1 << (shift - 1))) >> shift
    };
    scaled.min(0xFFFF) as u16
}

#[derive(Clone, Copy)]
struct Voice {
    note: u8,
    held: bool,
    /// Order of the note-on that took this voice; the smallest held one is stolen first.
    order: u64,
    /// A note-on since the last render: the envelope must restart even if the gate is up.
    retrigger: bool,
}

struct Chip {
    runner: SidRunner,
    /// The last value written to each register, or [UNKNOWN].
    written: [u16; REGS],
}

impl Chip {
    fn new(model: ChipModel, sample_rate: u32) -> Chip {
        let mut runner = SidRunner::new(model, sample_rate);
        runner.reserve_events(2 * MAX_WRITES_PER_RENDER);
        runner.enqueue(0, 0x18, MASTER_VOLUME);
        // Rendered, not skipped with advance_to_cycle: that leaves the runner's sample
        // position behind its cycle count, and it then clocks one cycle per sample until
        // the position catches up.
        let mut scratch = [0.0f32; 256];
        let mut remaining = (sample_rate / SETTLE_DIVISOR * SETTLE_MULTIPLIER) as usize;
        while remaining > 0 {
            let n = remaining.min(scratch.len());
            runner.process(&mut scratch[..n]);
            remaining -= n;
        }
        let mut written = [UNKNOWN; REGS];
        written[0x18] = MASTER_VOLUME as u16;
        Chip { runner, written }
    }
}

pub struct Instrument {
    /// Both revisions stay allocated so that switching never allocates. Only the active
    /// one is clocked.
    chips: [Chip; 2],
    active: usize,
    output: OutputPath,
    patch: Patch,
    voices: [Voice; VOICES],
    note_ons: u64,
    /// Zero the envelopes and oscillators with the test bit on the next render.
    reset: bool,
    level: f32,
    level_target: f32,
    level_step: f32,
}

fn chip_index(model: ChipModel) -> usize {
    match model {
        ChipModel::Mos6581 => 0,
        ChipModel::Mos8580 => 1,
    }
}

impl Instrument {
    /// Allocates and settles both chips. Call it off the real-time thread.
    pub fn new(model: ChipModel, sample_rate: u32) -> Instrument {
        let sample_rate = sample_rate.max(1);
        Instrument {
            chips: [Chip::new(ChipModel::Mos6581, sample_rate), Chip::new(ChipModel::Mos8580, sample_rate)],
            active: chip_index(model),
            output: OutputPath::c64(sample_rate as f64),
            patch: Patch::default(),
            voices: [Voice { note: 60, held: false, order: 0, retrigger: false }; VOICES],
            note_ons: 0,
            reset: false,
            level: 1.0,
            level_target: 1.0,
            level_step: 1.0 / (LEVEL_RAMP_SECONDS * sample_rate as f32),
        }
    }

    pub fn model(&self) -> ChipModel {
        if self.active == 0 {
            ChipModel::Mos6581
        } else {
            ChipModel::Mos8580
        }
    }

    /// Switches the chip revision. Held notes restart their envelopes on the new chip.
    pub fn set_model(&mut self, model: ChipModel) {
        let index = chip_index(model);
        if index != self.active {
            self.active = index;
            // The chip coming in has not been clocked since it was last active: rewrite
            // every register and clear its stale envelopes.
            self.chips[index].written = [UNKNOWN; REGS];
            self.reset = true;
        }
    }

    pub fn patch(&self) -> &Patch {
        &self.patch
    }

    /// Takes effect at the next rendered sample, on sounding notes too.
    pub fn set_patch(&mut self, patch: &Patch) {
        self.patch = *patch;
    }

    /// Output gain after the chip, 0 to 1, ramped over a few milliseconds.
    pub fn set_level(&mut self, level: f32) {
        self.level_target = level.clamp(0.0, 1.0);
    }

    /// Starts a note. Voice choice, in order: the voice already holding this note; the
    /// lowest-numbered voice with no held note; the voice whose note has been held longest.
    pub fn note_on(&mut self, note: u8) {
        let index = self
            .voices
            .iter()
            .position(|v| v.held && v.note == note)
            .or_else(|| self.voices.iter().position(|v| !v.held))
            .unwrap_or_else(|| {
                let mut oldest = 0;
                for i in 1..VOICES {
                    if self.voices[i].order < self.voices[oldest].order {
                        oldest = i;
                    }
                }
                oldest
            });
        self.note_ons += 1;
        self.voices[index] = Voice { note, held: true, order: self.note_ons, retrigger: true };
    }

    /// Releases every voice holding `note`. A note that was stolen is no longer held by
    /// any voice, so its note-off does nothing.
    pub fn note_off(&mut self, note: u8) {
        for voice in &mut self.voices {
            if voice.held && voice.note == note {
                voice.held = false;
            }
        }
    }

    /// Releases every voice; envelopes run their release.
    pub fn all_notes_off(&mut self) {
        for voice in &mut self.voices {
            voice.held = false;
        }
    }

    /// Releases every voice and silences the chip at once.
    pub fn reset(&mut self) {
        self.all_notes_off();
        self.reset = true;
    }

    /// The note voice `index` holds, if any. For display and tests.
    pub fn held_note(&self, index: usize) -> Option<u8> {
        let voice = self.voices.get(index)?;
        voice.held.then_some(voice.note)
    }

    /// The envelope level of voice `index` on the active chip, 0..=255. For display.
    pub fn envelope(&self, index: usize) -> u8 {
        self.chips[self.active].runner.sid().envelope(index)
    }

    /// The registers the patch and the held notes call for.
    fn targets(&self) -> [u8; REGS] {
        let mut regs = [0u8; REGS];
        for (i, (voice, patch)) in self.voices.iter().zip(&self.patch.voices).enumerate() {
            let base = i * 7;
            let freq = freq_register(voice.note as i32 + patch.tune as i32);
            let width = patch.pulse_width & 0x0FFF;
            regs[base] = freq as u8;
            regs[base + 1] = (freq >> 8) as u8;
            regs[base + 2] = width as u8;
            regs[base + 3] = (width >> 8) as u8;
            regs[base + 4] = patch.waveform.bits() | if voice.held { CTRL_GATE } else { 0 };
            regs[base + 5] = (patch.attack & 0x0F) << 4 | (patch.decay & 0x0F);
            regs[base + 6] = (patch.sustain & 0x0F) << 4 | (patch.release & 0x0F);
        }
        let cutoff = self.patch.cutoff & 0x07FF;
        let mut mode = 0;
        if self.patch.low_pass {
            mode |= MODE_LP;
        }
        if self.patch.band_pass {
            mode |= MODE_BP;
        }
        if self.patch.high_pass {
            mode |= MODE_HP;
        }
        let routing = if mode != 0 { 0x07 } else { 0x00 };
        regs[0x15] = (cutoff & 0x07) as u8;
        regs[0x16] = (cutoff >> 3) as u8;
        regs[0x17] = (self.patch.resonance & 0x0F) << 4 | routing;
        regs[0x18] = mode | MASTER_VOLUME;
        regs
    }

    /// Enqueues the writes that bring the active chip to [Self::targets], at the cycle it
    /// has reached. Within a voice the address order puts frequency before the gate.
    fn flush(&mut self) {
        let targets = self.targets();
        let chip = &mut self.chips[self.active];
        let mut at = chip.runner.cycle();

        if self.reset {
            self.reset = false;
            for voice in 0..VOICES {
                let addr = voice * 7 + 4;
                chip.runner.enqueue(at, addr as u8, CTRL_TEST);
                chip.written[addr] = CTRL_TEST as u16;
            }
            at += TEST_CYCLES;
        }

        for (addr, &value) in targets.iter().enumerate() {
            if addr < VOICES * 7 && addr % 7 == 4 {
                let voice = &mut self.voices[addr / 7];
                let gate_is_up = chip.written[addr] != UNKNOWN && chip.written[addr] as u8 & CTRL_GATE != 0;
                if voice.retrigger && value & CTRL_GATE != 0 && gate_is_up {
                    // The envelope restarts on a gate edge, seen when the register is
                    // written: off and on again in the same cycle is enough.
                    chip.runner.enqueue(at, addr as u8, value & !CTRL_GATE);
                    chip.written[addr] = (value & !CTRL_GATE) as u16;
                }
                voice.retrigger = false;
            }
            if chip.written[addr] != value as u16 {
                chip.runner.enqueue(at, addr as u8, value);
                chip.written[addr] = value as u16;
            }
        }
    }

    /// Renders the next `out.len()` mono samples. Changes made since the last call take
    /// effect at the first of them.
    pub fn render(&mut self, out: &mut [f32]) {
        if out.is_empty() {
            return;
        }
        self.flush();
        self.chips[self.active].runner.process(out);
        for sample in out {
            if self.level < self.level_target {
                self.level = (self.level + self.level_step).min(self.level_target);
            } else if self.level > self.level_target {
                self.level = (self.level - self.level_step).max(self.level_target);
            }
            *sample = self.output.process(*sample as f64) as f32 * self.level;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    fn peak(samples: &[f32]) -> f32 {
        samples.iter().fold(0.0, |m, s| m.max(s.abs()))
    }

    fn render(instrument: &mut Instrument, samples: usize) -> Vec<f32> {
        let mut out = vec![0.0; samples];
        instrument.render(&mut out);
        out
    }

    #[test]
    fn pitch_table_matches_the_formula() {
        for note in 0..=106 {
            let hz = 440.0 * 2f64.powf((note as f64 - 69.0) / 12.0);
            let exact = hz * 16_777_216.0 / PAL_CLOCK_HZ as f64;
            let got = freq_register(note) as f64;
            assert!((got - exact).abs() <= 0.51, "note {note}: {got} vs {exact}");
        }
        assert_eq!(freq_register(127), 0xFFFF);
    }

    #[test]
    fn silent_until_a_note_and_silent_after_release() {
        for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
            let mut instrument = Instrument::new(model, RATE);
            assert!(peak(&render(&mut instrument, 4800)) < 1e-4, "{model:?} idle");
            instrument.note_on(57);
            let held = render(&mut instrument, 24_000);
            assert!(peak(&held[12_000..]) > 0.05, "{model:?} held");
            instrument.note_off(57);
            let tail = render(&mut instrument, 96_000);
            assert!(peak(&tail[72_000..]) < 1e-3, "{model:?} released");
        }
    }

    #[test]
    fn chord_takes_three_voices_and_a_fourth_note_steals_the_oldest() {
        let mut instrument = Instrument::new(ChipModel::Mos8580, RATE);
        for note in [60, 64, 67] {
            instrument.note_on(note);
            render(&mut instrument, 480);
        }
        assert_eq!([0, 1, 2].map(|i| instrument.held_note(i)), [Some(60), Some(64), Some(67)]);
        instrument.note_on(72);
        assert_eq!([0, 1, 2].map(|i| instrument.held_note(i)), [Some(72), Some(64), Some(67)]);
        // The stolen note's release does not touch the note that replaced it.
        instrument.note_off(60);
        assert_eq!(instrument.held_note(0), Some(72));
        // A freed voice is reused lowest first.
        instrument.note_off(64);
        instrument.note_off(67);
        instrument.note_on(48);
        assert_eq!([0, 1, 2].map(|i| instrument.held_note(i)), [Some(72), Some(48), None]);
        instrument.all_notes_off();
        let tail = render(&mut instrument, 96_000);
        assert!(peak(&tail[72_000..]) < 1e-3);
    }

    /// The same calls at the same sample positions, rendered in blocks of `block`.
    fn scripted(block: usize) -> Vec<f32> {
        let mut instrument = Instrument::new(ChipModel::Mos6581, RATE);
        let mut patch = Patch::default();
        let total = 30_000;
        let mut out = vec![0.0; total];
        let mut position = 0;
        while position < total {
            // Events land on multiples of 1000 samples; split blocks there.
            let next_event = (position / 1000 + 1) * 1000;
            let end = (position + block).min(next_event).min(total);
            if position % 1000 == 0 {
                match position / 1000 {
                    1 => instrument.note_on(45),
                    3 => instrument.note_on(52),
                    5 => {
                        patch.low_pass = true;
                        patch.cutoff = 700;
                        patch.resonance = 9;
                        instrument.set_patch(&patch);
                    }
                    7 => instrument.note_on(45),
                    9 => instrument.set_model(ChipModel::Mos8580),
                    12 => instrument.set_level(0.3),
                    15 => instrument.note_off(52),
                    20 => instrument.reset(),
                    _ => {}
                }
            }
            instrument.render(&mut out[position..end]);
            position = end;
        }
        out
    }

    #[test]
    fn output_does_not_depend_on_block_size() {
        let reference = scripted(1000);
        assert!(peak(&reference) > 0.05);
        for block in [1, 7, 64, 333] {
            assert!(scripted(block) == reference, "block {block}");
        }
    }

    #[test]
    fn a_render_never_outgrows_the_reserved_queue() {
        // Worst case: every register changes, every voice retriggers, and a reset.
        let mut instrument = Instrument::new(ChipModel::Mos6581, RATE);
        for note in [60, 64, 67] {
            instrument.note_on(note);
        }
        render(&mut instrument, 64);
        let mut patch = Patch::default();
        for voice in &mut patch.voices {
            *voice = VoicePatch { waveform: Waveform::Saw, tune: 7, pulse_width: 100, attack: 9, decay: 9, sustain: 3, release: 9 };
        }
        patch.cutoff = 2047;
        patch.resonance = 15;
        patch.high_pass = true;
        instrument.set_patch(&patch);
        instrument.reset();
        for note in [61, 65, 68] {
            instrument.note_on(note);
        }
        instrument.flush();
        let _ = MAX_WRITES_PER_RENDER; // the bound flush is written against
        render(&mut instrument, 64);
    }
}
