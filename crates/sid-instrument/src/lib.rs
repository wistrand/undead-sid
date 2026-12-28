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
//! Modulation (vibrato, pulse-width sweep, arpeggio) is stepped [TICKS_PER_SECOND] times a
//! second, like the frame-driven players the chip was written for. The tick clock counts
//! rendered samples, so it too is independent of the block split.
//!
//! A patch may carry a [Program] instead: the waveform steps, pulse movement and pitch
//! movement one instrument of a tune had, read by the age of the note in ticks. Its
//! [Program::speed] sets how long a tick is while it is the patch's, for tunes whose
//! player was not called once a frame. It takes
//! the place of the waveform, pulse width and modulation settings on all three voices;
//! envelope, tuning, filter and bend stay the patch's. Fixed size and stateless, so it
//! costs nothing the rules above forbid.
//!
//! A voice with [VoicePatch::ring] or [VoicePatch::sync] on is modulated by the voice
//! before it on the chip, which then plays no notes of its own: [Patch::is_source].
//!
//! A caller that wants a note or a setting to land on an exact sample must end one render
//! call there and start the next: changes take effect at the first sample of a render.
//!
//! A note on a silent voice starts at once (idle voices are parked, see
//! [Instrument::targets]). A note that retriggers or steals a voice that is still
//! sounding can start up to 33 ms late, as it does on the chip: this instrument has no
//! look-ahead for the hard restart the old players used. With [Instrument::set_tight] on
//! it starts at most 12 ms late, and most often at once.
//!
//! On the 8580 a control value with noise and pulse together empties the voice's noise
//! register. The next note on that voice is preceded by a test-bit pulse that fills it
//! ([Instrument::flush]); within a note the chip's rule stands.
//!
//! Note velocity is ignored: the chip has no per-voice level.

use sid_core::analog::OutputPath;
use sid_core::envelope::{rate_period, RATE_COUNTER_WRAP};
use sid_core::filter::{MODE_BP, MODE_HP, MODE_LP};
use sid_core::{RegWrite, SidRunner, PAL_CLOCK_HZ};

pub use sid_core::ChipModel;

pub const VOICES: usize = 3;

/// Upper bound on the register writes pending at once: a test-bit write per voice (a reset,
/// or a note on a voice whose noise register was emptied; never both in one flush),
/// a gate-off per voice (retrigger), both envelope registers of each voice
/// ([Instrument::set_tight]) and every register once. [Instrument::render] enqueues
/// at most this many before each stretch it clocks, and clocking a stretch consumes them.
pub const MAX_WRITES_PER_RENDER: usize = 4 * VOICES + REGS;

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
/// Cycles the test bit is held on a reset, to zero the oscillators.
const TEST_CYCLES: u64 = 2;
/// Control-register test bit: holds the oscillator in reset. It does not touch the
/// envelope; a reset empties those with [SidRunner::clear_envelopes].
const CTRL_TEST: u8 = 0x08;
const CTRL_GATE: u8 = 0x01;
/// Control-register noise and pulse bits together.
const CTRL_NOISE_PULSE: u8 = 0xC0;
/// Output level ramp, in seconds for a full-scale change.
const LEVEL_RAMP_SECONDS: f32 = 0.01;
/// Below this the output is taken for none: 140 dB under full scale, far under what a
/// 24-bit converter keeps ([Instrument::is_asleep]).
const SLEEP_FLOOR: f32 = 1.0e-7;
/// How long the instrument has to be at rest, its output under [SLEEP_FLOOR], before
/// the chip is stopped. Longer than the 33 ms an envelope's rate counter takes to come
/// round: a voice parked just before ([Instrument::targets]) is then parked on the
/// chip too, and the next note starts at once.
const SLEEP_AFTER_MS: u32 = 40;

/// Modulation steps per second: the PAL frame rate, rounded, which every common sample
/// rate divides into a whole number of samples.
pub const TICKS_PER_SECOND: u32 = 50;
/// Vibrato phase advance per tick and rate step, of 65536 a cycle: 0.8 Hz per step.
const VIBRATO_PHASE_STEP: u32 = 1049;
/// Vibrato peak deviation per depth step, in 1/256 semitone: about 3 cents.
const VIBRATO_DEPTH_STEP: i32 = 8;
/// Ticks of delay per vibrato delay step: 80 ms.
const VIBRATO_DELAY_TICKS: u32 = 4;
/// Pulse-width sweep phase advance per tick and rate step: 0.2 Hz per step.
const SWEEP_PHASE_STEP: u32 = 262;
/// Pulse-width sweep peak deviation per depth step, of the 4096 register steps.
const SWEEP_DEPTH_STEP: i32 = 128;

/// Datasheet release times per rate nibble, in milliseconds, from full level to zero.
const RELEASE_MS: [u32; 16] = [6, 24, 48, 72, 114, 168, 204, 240, 300, 750, 1500, 2400, 3000, 9000, 15000, 24000];

/// Program ticks for every modulation tick under `patch`, in 1/256.
fn speed_of(patch: &Patch) -> u32 {
    match patch.program.as_ref().map(|program| program.speed as u32) {
        // No program, or a speed never set: one program tick a modulation tick.
        None | Some(0) => PROGRAM_SPEED_ONE as u32,
        Some(speed) => speed.clamp(PROGRAM_SPEED_ONE as u32 / 16, PROGRAM_SPEED_ONE as u32 * 16),
    }
}

/// [release_ticks] in the ticks of a program at `speed`.
fn release_ticks_at(nibble: u8, speed: u32) -> u32 {
    // Ticks are shorter under a faster program: the release takes more of them.
    ((release_ticks(nibble) as u64 * speed as u64).div_ceil(PROGRAM_SPEED_ONE as u64)).min(u32::MAX as u64) as u32
}

/// Ticks after which a release at rate `nibble` has ended, with two ticks to spare.
fn release_ticks(nibble: u8) -> u32 {
    RELEASE_MS[(nibble & 0x0F) as usize] * TICKS_PER_SECOND / 1000 + 2
}

/// A triangle wave over a 16-bit phase, -32768..=32766, zero and rising at phase 0.
fn triangle(phase: u32) -> i32 {
    let p = phase.wrapping_add(0x4000) & 0xFFFF;
    let x = if p < 0x8000 { p } else { 0xFFFF - p };
    (x as i32 - 0x4000) * 2
}

/// The broken chord a held note cycles through, one step every [Modulation::arp_speed]
/// ticks. The classic way to get a chord out of one voice.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Arp {
    #[default]
    Off,
    Octave,
    Fifth,
    Major,
    Minor,
    MajorOctave,
    MinorOctave,
}

impl Arp {
    /// Semitone offsets, in playing order. Empty for [Arp::Off].
    fn steps(self) -> &'static [i32] {
        match self {
            Arp::Off => &[],
            Arp::Octave => &[0, 12],
            Arp::Fifth => &[0, 7],
            Arp::Major => &[0, 4, 7],
            Arp::Minor => &[0, 3, 7],
            Arp::MajorOctave => &[0, 4, 7, 12],
            Arp::MinorOctave => &[0, 3, 7, 12],
        }
    }
}

/// Per-tick movement, applied to every voice and restarted by each note. Everything off
/// by default. Rates and depths are 0..=15 and are masked to that; 0 turns the part off.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Modulation {
    /// Vibrato speed, 0.8 Hz per step.
    pub vibrato_rate: u8,
    /// Vibrato peak deviation, about 3 cents per step.
    pub vibrato_depth: u8,
    /// Time a note sounds before its vibrato starts, 80 ms per step.
    pub vibrato_delay: u8,
    /// Pulse-width sweep speed, 0.2 Hz per step.
    pub sweep_rate: u8,
    /// Pulse-width sweep peak deviation around [VoicePatch::pulse_width], 128 register
    /// steps per step. The width is clamped to the register's range.
    pub sweep_depth: u8,
    pub arp: Arp,
    /// Ticks per arpeggio step, 1..=16. 1 is the classic 50 Hz chord.
    pub arp_speed: u8,
}

impl Default for Modulation {
    fn default() -> Self {
        Modulation { vibrato_rate: 0, vibrato_depth: 0, vibrato_delay: 0, sweep_rate: 0, sweep_depth: 0, arp: Arp::Off, arp_speed: 2 }
    }
}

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
    /// Cents on top of [VoicePatch::tune], -[FINE_MAX] to [FINE_MAX]: two rows a few
    /// cents apart beat against each other. It moves the row wherever the tune does.
    /// The frequency register has whole steps of about 0.06 Hz, which is 1.5 cents
    /// at C2 and 0.4 at C4: less than a step is no change, and two rows beat at a
    /// whole number of steps.
    pub fine: i8,
    /// 12-bit pulse width; 2048 is a square wave. Only audible with [Waveform::Pulse].
    pub pulse_width: u16,
    /// Envelope rates and level, each a 4-bit register nibble.
    pub attack: u8,
    pub decay: u8,
    pub sustain: u8,
    pub release: u8,
    /// Whether this voice goes through the filter when a filter output is selected.
    pub filtered: bool,
    /// Ring modulation and hard sync, both by the voice before this one on the chip
    /// (1 listens to 3, 2 to 1, 3 to 2). Either makes this voice a carrier and that
    /// voice its source ([Patch::is_source]). Ring is heard on a triangle only.
    pub ring: bool,
    pub sync: bool,
}

impl Default for VoicePatch {
    fn default() -> Self {
        VoicePatch { waveform: Waveform::Pulse, tune: 0, fine: 0, pulse_width: 2048, attack: 1, decay: 6, sustain: 10, release: 6, filtered: true, ring: false, sync: false }
    }
}

/// The most waveform steps and arpeggio notes a [Program] holds. Fixed, so a program is
/// plain data that can be handed to a real-time thread.
pub const PROGRAM_WAVE_STEPS: usize = 8;
pub const PROGRAM_ARP_STEPS: usize = 8;
/// The most steps a pitch table holds.
pub const PROGRAM_PITCH_STEPS: usize = 64;
/// The most envelope values a [Program] writes under a held note.
pub const PROGRAM_ENVELOPE_STEPS: usize = 16;
/// The most steps a cutoff table holds.
pub const PROGRAM_CUTOFF_STEPS: usize = 64;
/// The most chords a [Program] holds besides its own pitch table. With
/// [PROGRAM_CHORD_STEPS] it keeps the plugin's saved program inside what a published
/// build reads of a project; `sid_player::song::CHORDS_MAX` is one more.
pub const PROGRAM_CHORDS: usize = 13;
/// The most steps the pitch table of such a chord holds.
pub const PROGRAM_CHORD_STEPS: usize = 24;
/// [Program::speed] for one program tick a modulation tick.
pub const PROGRAM_SPEED_ONE: u16 = 256;

/// One tick of a pitch table.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PitchStep {
    /// From the note, in 1/256 semitone. Tuning and bend apply.
    Offset(i16),
    /// A frequency register value, the same whatever the note, tuning or bend: the
    /// fixed-pitch noise tick of a drum.
    Register(u16),
    /// From the note's own frequency register value (with tuning and bend), in register
    /// steps: the vibrato of a player that added the same number whatever the note.
    Units(i16),
}

/// What a pitch table does after its last step.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TableEnd {
    /// Stays on the last step.
    Hold,
    /// Goes back to this step, counted from 0.
    Loop(u8),
    /// Adds `step` to the frequency register every tick, from the last step's value,
    /// wrapping: the glide of a player that counted the register up or down. The same
    /// amount whatever the note. After `ticks` ticks it stays; 0 slides while the note
    /// is held.
    Slide { step: i16, ticks: u16 },
}

/// The pitch table of one more chord of a [Program] whose pitch is a table: the first
/// `len` of `steps`, one a tick from the note-on, then `end`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ChordTable {
    pub steps: [PitchStep; PROGRAM_CHORD_STEPS],
    pub len: u8,
    pub end: TableEnd,
}

impl ChordTable {
    /// A table of one step at the note's own pitch: what fills the chords not in use.
    pub const NONE: ChordTable = ChordTable { steps: [PitchStep::Offset(0); PROGRAM_CHORD_STEPS], len: 1, end: TableEnd::Hold };
}

/// What a [Program] does to the pulse width, per modulation tick.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum PulseProgram {
    /// Nothing: the width is [VoicePatch::pulse_width].
    #[default]
    Knob,
    Fixed(u16),
    /// From `start`, `delta` register steps a tick, stopping at either end of the range.
    Sweep { start: u16, delta: i16 },
    /// As a sweep, but past either end it goes on from the other, for ever: a player that
    /// added to the register and never looked at it.
    Wrap { start: u16, delta: i16 },
    /// From `low` up to `high` and back, `delta` register steps a tick, for ever.
    Swing { low: u16, high: u16, delta: u16 },
}

/// What a [Program] does to the pitch, per modulation tick. Pitches are in 1/256 semitone.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum PitchProgram {
    #[default]
    Steady,
    /// The first `len` of `offsets`, in semitones, one every `ticks_per_step` ticks.
    Arp { offsets: [i8; PROGRAM_ARP_STEPS], len: u8, ticks_per_step: u8 },
    /// Starts `from` above the note and falls `per_tick` a tick until it reaches it: a drum.
    Fall { from: i32, per_tick: i32 },
    /// A swing of `depth` either side of the note, once every `period` ticks. A triangle,
    /// where the players this imitates often used a sine: the difference is a few cents.
    Vibrato { depth: i32, period: u32 },
    /// The first `len` of `steps`, one a tick from the note-on, then `end`. What a tune's
    /// player did to the pitch, as it did it: an arpeggio in its own order, a drum, a
    /// slide, a vibrato after a start that is played once.
    Table { steps: [PitchStep; PROGRAM_PITCH_STEPS], len: u8, end: TableEnd },
    /// A vibrato that grows: after `delay` ticks the pitch is off by a count times a size.
    /// The count goes from `low` to `high` and back by one a tick, and at the note-on is
    /// `start` ticks into that round. The size is `depth` (1/256 semitone) of the note, and
    /// `growth` sixteenths of a frequency register step more for every tick since the
    /// note-on, the same whatever the note, up to `ticks` of them; 0 is for ever.
    Swell { delay: u8, low: i8, high: i8, start: u8, depth: i16, growth: i16, ticks: u8 },
}

/// A per-note register program: what the frame-driven players of the chip's own time did
/// to a voice from the moment a note started, 50 times a second. When a patch has one it
/// replaces the waveform knob, the pulse width (unless [PulseProgram::Knob]) and the
/// modulation section on every voice; envelope, tuning, filter and level stay the
/// patch's. It is a function of the ticks since the note began, so it keeps no state.
/// All of it runs on after the note is released, as a tune's player does. Waveform,
/// pulse, pitch and gate step on the same ticks; the first step of each also sounds for
/// the part of a tick between the note-on and the next tick.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Program {
    /// Control-register values (waveform, ring and sync bits; gate and test are ignored)
    /// and how many ticks each lasts. The last of the first `wave_len` is held for the
    /// rest of the note, unless `wave_loop`.
    pub wave: [(u8, u8); PROGRAM_WAVE_STEPS],
    pub wave_len: u8,
    /// The step to go back to after the ticks of the last, counted from 0. None, or a step
    /// past the last: the last is held.
    pub wave_loop: Option<u8>,
    pub pulse: PulseProgram,
    pub pitch: PitchProgram,
    /// Program ticks for every modulation tick, in 1/256: [PROGRAM_SPEED_ONE] for a tune
    /// whose player was called once a frame, twice that for one called twice a frame.
    /// While the patch has this program, every tick of the instrument is that much
    /// shorter, so nothing the tune did between frames is left out. Read as 1/16 to 16;
    /// 0 is read as [PROGRAM_SPEED_ONE].
    pub speed: u16,
    /// Ticks after which the program clears the gate itself, though the note is still
    /// held: a tune's drum is gated for one frame whatever the length of its note. The
    /// first tick counts as the wave steps' first does. 0: the gate follows the note.
    pub gate_ticks: u8,
    /// What ends the sound: this many ticks after the note-off the envelope registers
    /// are written with this value (attack and decay in the high byte, sustain and
    /// release in the low) in place of the patch's. None: the patch's release runs.
    pub cut: Option<(u8, u16)>,
    /// Envelope values written while the note is held, in place of the patch's: the
    /// first `envelope_len` of (ticks since the note-on, value as in `cut`), the ticks
    /// rising. Before the first the patch's envelope is written. A note released keeps
    /// the last it reached, until `cut`.
    pub envelope: [(u16, u16); PROGRAM_ENVELOPE_STEPS],
    pub envelope_len: u8,
    /// The filter cutoff register, one value a tick from the note-on, in place of
    /// [Patch::cutoff]: the first `cutoff_len`, then the last is held, or with
    /// `cutoff_loop` the table goes back to that step. 0 steps: the patch's cutoff.
    /// The chip has one filter: the note started last moves it, and goes on moving it
    /// after its release.
    pub cutoff: [u16; PROGRAM_CUTOFF_STEPS],
    pub cutoff_len: u8,
    pub cutoff_loop: Option<u8>,
    /// More pitch tables, for an instrument that arpeggiates several chords: a note
    /// started with chord n ([Instrument::note_on_chord]) plays the n-th of the first
    /// `chords_len`, counted from 1, in place of the table in `pitch`. Chord 0, a chord
    /// past the last, and any program whose pitch is not a table: `pitch` itself.
    pub chords: [ChordTable; PROGRAM_CHORDS],
    pub chords_len: u8,
}

/// The control-register bits a program may set: the four waveforms, ring and sync.
const PROGRAM_CTRL_MASK: u8 = 0xF6;

impl Program {
    /// The envelope registers a note held for `age` ticks has, or None for the patch's.
    fn envelope_at(&self, age: u32) -> Option<u16> {
        let len = (self.envelope_len as usize).min(PROGRAM_ENVELOPE_STEPS);
        self.envelope[..len].iter().rev().find(|step| step.0 as u32 <= age).map(|step| step.1)
    }

    /// The cutoff register `age` ticks into a note, or None for the patch's.
    fn cutoff_at(&self, age: u32) -> Option<u16> {
        let (len, age) = ((self.cutoff_len as usize).min(PROGRAM_CUTOFF_STEPS), age as usize);
        if len == 0 {
            return None;
        }
        let index = match self.cutoff_loop {
            _ if age < len => age,
            Some(from) if (from as usize) < len => from as usize + (age - len) % (len - from as usize),
            _ => len - 1,
        };
        Some(self.cutoff[index] & 0x07FF)
    }

    /// The pitch table a note with this chord plays, if the pitch is a table.
    fn table(&self, chord: u8) -> Option<(&[PitchStep], usize, TableEnd)> {
        let PitchProgram::Table { steps, len, end } = &self.pitch else {
            return None;
        };
        let chords = (self.chords_len as usize).min(PROGRAM_CHORDS);
        Some(match self.chords.get((chord as usize).wrapping_sub(1)).filter(|_| chord as usize <= chords) {
            Some(table) => (&table.steps[..], (table.len as usize).clamp(1, PROGRAM_CHORD_STEPS), table.end),
            None => (&steps[..], (*len as usize).clamp(1, PROGRAM_PITCH_STEPS), *end),
        })
    }

    /// The control bits `age` ticks into a note.
    fn control(&self, age: u32) -> u8 {
        let len = (self.wave_len as usize).clamp(1, PROGRAM_WAVE_STEPS);
        let ticks = |steps: &[(u8, u8)]| steps.iter().map(|step| step.1.max(1) as u32).sum::<u32>();
        let age = match self.wave_loop {
            Some(from) if (from as usize) < len => {
                let lead = ticks(&self.wave[..from as usize]);
                if age < lead { age } else { lead + (age - lead) % ticks(&self.wave[from as usize..len]) }
            }
            _ => age,
        };
        let mut start = 0u32;
        for (index, (bits, ticks)) in self.wave[..len].iter().enumerate() {
            let lasts = (*ticks).max(1) as u32;
            if index + 1 == len || age < start + lasts {
                return bits & PROGRAM_CTRL_MASK;
            }
            start += lasts;
        }
        self.wave[len - 1].0 & PROGRAM_CTRL_MASK
    }

    /// The pulse width `age` ticks into a note, or None to use the patch's.
    fn width(&self, age: u32) -> Option<i32> {
        // Far past where any sweep has reached its end, and small enough that no step
        // size overflows below.
        let (ticks, age) = (age, age.min(1 << 15) as i32);
        match self.pulse {
            PulseProgram::Knob => None,
            PulseProgram::Fixed(width) => Some(width as i32 & 0x0FFF),
            PulseProgram::Wrap { start, delta } => Some((start as i64 + delta as i64 * ticks as i64).rem_euclid(0x1000) as i32),
            PulseProgram::Sweep { start, delta } => Some((start as i32 + delta as i32 * age).clamp(0, 0x0FFF)),
            PulseProgram::Swing { low, high, delta } => {
                let (low, high, delta) = (low as i32 & 0x0FFF, high as i32 & 0x0FFF, delta as i32);
                if high <= low || delta == 0 {
                    return Some(low);
                }
                // Each way takes as many ticks as it needs to reach the end, where it stops.
                let leg = (high - low + delta - 1) / delta;
                let at = age % (2 * leg);
                Some(if at <= leg { (low + delta * at).min(high) } else { (high - delta * (at - leg)).max(low) })
            }
        }
    }

    /// The frequency register `age` ticks into a note whose own pitch, with tuning and
    /// bend, is `pitch` in 1/256 semitone. Without `slides`, a table that ends in a
    /// slide stays on its last step.
    fn freq(&self, pitch: i32, age: u32, slides: bool, chord: u8) -> u16 {
        if let PitchProgram::Swell { delay, low, high, start, depth, growth, ticks } = self.pitch {
            let base = freq_register_fine(pitch) as i64;
            if age < delay as u32 {
                return base as u16;
            }
            let period = 2 * (high as i32 - low as i32).max(1) as u32;
            let at = (start as u32 + age % period) % period;
            let count = low as i64 + at.min(period - at) as i64;
            let grown = growth as i64 * age.min(if ticks == 0 { 1 << 16 } else { ticks as u32 }) as i64 / 16;
            let size = freq_register_fine(pitch.saturating_add(depth as i32)) as i64 - base + grown;
            return (base + count * size).clamp(0, 0xFFFF) as u16;
        }
        let Some((steps, len, end)) = self.table(chord) else {
            return freq_register_fine(pitch.saturating_add(self.pitch(age)));
        };
        let age = age as usize;
        let index = match end {
            _ if age < len => age,
            TableEnd::Loop(from) if (from as usize) < len => from as usize + (age - len) % (len - from as usize),
            _ => len - 1,
        };
        // How far the register has slid since the last step.
        let slid = match end {
            TableEnd::Slide { step, ticks } if age >= len && slides => {
                let past = age + 1 - len;
                (step as i32).wrapping_mul(if ticks == 0 { past } else { past.min(ticks as usize) } as i32) as u16
            }
            _ => 0,
        };
        match steps[index] {
            PitchStep::Register(register) => register.wrapping_add(slid),
            PitchStep::Offset(offset) => freq_register_fine(pitch + offset as i32).wrapping_add(slid),
            PitchStep::Units(units) => ((freq_register_fine(pitch) as i32 + units as i32).clamp(0, 0xFFFF) as u16).wrapping_add(slid),
        }
    }

    /// The pitch offset `age` ticks into a note, in 1/256 semitone. Not for a table or a
    /// swell, which are not all offsets: [Program::freq].
    fn pitch(&self, age: u32) -> i32 {
        match self.pitch {
            PitchProgram::Steady | PitchProgram::Table { .. } | PitchProgram::Swell { .. } => 0,
            PitchProgram::Arp { offsets, len, ticks_per_step } => {
                let len = (len as usize).clamp(1, PROGRAM_ARP_STEPS);
                offsets[(age / ticks_per_step.max(1) as u32) as usize % len] as i32 * 256
            }
            PitchProgram::Fall { from, per_tick } => (from as i64 - per_tick.max(0) as i64 * age as i64).clamp(0, from.max(0) as i64) as i32,
            PitchProgram::Vibrato { depth, period } => {
                let phase = (age as u64 * 65536 / period.max(1) as u64) as u32;
                (triangle(phase) as i64 * depth.clamp(-12 * 256, 12 * 256) as i64 / 32768) as i32
            }
        }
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
    /// Filter outputs to mix. With none selected every voice bypasses the filter; with any
    /// selected the voices marked [VoicePatch::filtered] go through it.
    pub low_pass: bool,
    pub band_pass: bool,
    pub high_pass: bool,
    /// Semitones a full pitch bend moves the pitch, 0..=24.
    pub bend_range: u8,
    pub modulation: Modulation,
    /// Where a carrier's pitch starts, in semitones from its own, -[PITCH_SWEEP_MAX] to
    /// [PITCH_SWEEP_MAX]; it glides home over [Patch::pitch_sweep_ticks], once a note.
    /// Its source does not move, so the interval between the two does. 0: no sweep.
    /// Voices with neither [VoicePatch::ring] nor [VoicePatch::sync] do not sweep.
    pub pitch_sweep: i8,
    /// How long the sweep takes, in modulation ticks ([TICKS_PER_SECOND] a second). 0:
    /// no sweep.
    pub pitch_sweep_ticks: u8,
    /// A register program played by every note in place of the waveform knob and the
    /// modulation. None for a patch that is all knobs.
    pub program: Option<Program>,
    /// A note is the three voices together, each playing its own row, where without
    /// it a note is one voice and the rows are what the first, second and third held
    /// notes sound like. The chip then holds one note: a second takes all three
    /// voices from the first. No voice is a source ([Patch::is_source]): a row with
    /// ring or sync on listens to the row before it as that one sounds. A program
    /// runs on all three alike.
    pub stack: bool,
}

/// The furthest [VoicePatch::fine] moves a row, in cents.
pub const FINE_MAX: i8 = 100;

/// The furthest [Patch::pitch_sweep] starts from the note, in semitones.
pub const PITCH_SWEEP_MAX: i8 = 24;
const CTRL_RING: u8 = 0x04;
const CTRL_SYNC: u8 = 0x02;

impl Patch {
    /// Whether voice `index` is a source: the voice after it on the chip has ring or
    /// sync on and listens to it. A source takes no note and is never gated; it runs at
    /// its carrier's note plus its own tune. Its waveform and envelope settings are not
    /// heard. Never with a [Program], whose control steps carry ring and sync of their
    /// own: there the switches and the sweep are not read. Never in a stack
    /// ([Patch::stack]) either, where every voice plays its row.
    pub fn is_source(&self, index: usize) -> bool {
        let carrier = &self.voices[(index + 1) % VOICES];
        index < VOICES && !self.stack && self.program.is_none() && (carrier.ring || carrier.sync)
    }

    /// The voice whose note voice `index` plays: itself, or for a source the voice that
    /// listens to it, followed on while that one is a source too.
    fn lead(&self, index: usize) -> usize {
        let mut lead = index;
        for _ in 1..VOICES {
            if !self.is_source(lead) {
                break;
            }
            lead = (lead + 1) % VOICES;
        }
        lead
    }

    /// The sweep's offset `age` ticks into a note, in 1/256 semitone.
    fn sweep(&self, age: u32) -> i32 {
        let (from, ticks) = (self.pitch_sweep.clamp(-PITCH_SWEEP_MAX, PITCH_SWEEP_MAX) as i32 * 256, self.pitch_sweep_ticks as i32);
        if age as i64 >= ticks as i64 {
            return 0;
        }
        from * (ticks - age as i32) / ticks
    }
}

impl Default for Patch {
    fn default() -> Self {
        Patch {
            voices: [VoicePatch::default(); VOICES],
            cutoff: 1024,
            resonance: 0,
            low_pass: false,
            band_pass: false,
            high_pass: false,
            bend_range: 2,
            modulation: Modulation::default(),
            pitch_sweep: 0,
            pitch_sweep_ticks: 0,
            program: None,
            stack: false,
        }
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
    freq_register_fine(note.clamp(-128, 255) * 256)
}

/// [freq_register] for a pitch in 1/256 semitone. Between two notes the register value is
/// interpolated linearly, which is within a cent of the exact curve.
pub fn freq_register_fine(pitch: i32) -> u16 {
    let pitch = pitch.clamp(-128 * 256, 255 * 256) - 96 * 256;
    let n = pitch.div_euclid(256);
    let fraction = pitch.rem_euclid(256) as u64;
    let index = n.rem_euclid(12) as usize;
    let low = TOP_OCTAVE[index] as u64;
    let high = if index == 11 { 2 * TOP_OCTAVE[0] as u64 } else { TOP_OCTAVE[index + 1] as u64 };
    let value = low + ((high - low) * fraction >> 8);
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
    /// Modulation ticks since the note started.
    age: u32,
    /// A note was tied on while the program's pitch table was in its slide: the slide
    /// has ended, and the note is at its own pitch under the table's last step.
    slide_over: bool,
    /// Ticks until a released voice's envelope has certainly reached zero. At zero an
    /// unheld voice is parked (see [Instrument::targets]).
    release_left: u32,
    /// Ticks since the note was released.
    off_age: u32,
    /// Which of the program's chords the note plays ([Instrument::note_on_chord]).
    chord: u8,
}

impl Voice {
    /// Whole ticks since the note started: what a [Program] (waveform, pulse, pitch and
    /// gate alike) and the pitch sweep are read at. The tick clock runs freely, so a note
    /// starts part way through a tick; that part is not counted, or a step one tick long
    /// could last no time at all. Runs on after the release: a tune's drum gated for one
    /// tick has all its movement after it.
    fn whole_ticks(&self) -> u32 {
        self.age.saturating_sub(1)
    }
}

/// What a voice waits for with [Instrument::set_tight] on: the chip cycle at which its
/// envelope's rate counter is back at zero.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Wait {
    No,
    /// To raise the gate. The voice's registers are left as they are until then.
    Start(u64),
    /// To clear the gate. The envelope registers are left as they are until then.
    Stop(u64),
    /// To park an idle voice ([Instrument::targets]).
    Park(u64),
}

/// A voice's gate as [Instrument::set_tight] times it. Sample counts are [Chip::samples].
#[derive(Clone, Copy, Debug)]
struct Timing {
    wait: Wait,
    /// The sample the note under way was asked for at, and the one its gate rose at.
    asked: u64,
    started: u64,
    /// The first sample at which its gate was to be down again.
    ended: Option<u64>,
    /// The gate is up, or still to rise, past what [Voice::held] says: the note started
    /// late and keeps its length. Its envelope is still the held note's.
    late: bool,
}

impl Timing {
    const IDLE: Timing = Timing { wait: Wait::No, asked: 0, started: 0, ended: None, late: false };

    /// Forgets a note that has not started, and what a late one is owed.
    fn cancel(&mut self) {
        *self = Timing::IDLE;
    }
}

struct Chip {
    runner: SidRunner,
    /// Samples rendered. [Chip::sample_of] gives the sample a cycle belongs to.
    samples: u64,
    /// The last value written to each register, or [UNKNOWN].
    written: [u16; REGS],
    /// Every write sent to the chip, in the order sent, where they are kept
    /// ([note_writes]). Never on a real-time thread: it grows.
    log: Option<Vec<RegWrite>>,
    /// The voices whose control register has had noise and pulse together since the test
    /// bit was last set: on the 8580 that empties the noise register, and only the test
    /// bit fills it ([Instrument::flush]).
    emptied: [bool; VOICES],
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
        let samples = remaining as u64;
        while remaining > 0 {
            let n = remaining.min(scratch.len());
            runner.process(&mut scratch[..n]);
            remaining -= n;
        }
        let mut written = [UNKNOWN; REGS];
        written[0x18] = MASTER_VOLUME as u16;
        Chip { runner, samples, written, log: None, emptied: [false; VOICES] }
    }

    /// A write to the chip at `cycle`, kept too where writes are kept.
    fn put(&mut self, cycle: u64, addr: u8, value: u8) {
        self.runner.enqueue(cycle, addr, value);
        if let Some(voice) = empties(addr as usize, value) {
            self.emptied[voice] = true;
        }
        if let Some(log) = &mut self.log {
            log.push(RegWrite { cycle, addr, val: value });
        }
    }

    /// The sample whose rendering clocks chip cycle `cycle`: a write for that cycle
    /// is enqueued before it, however the caller splits its blocks.
    fn sample_of(&self, cycle: u64) -> u64 {
        cycle * self.runner.sample_rate() as u64 / PAL_CLOCK_HZ as u64
    }
}

/// The voice whose noise register a write of `value` to register `addr` may empty: its
/// control register, with noise and pulse selected and the test bit clear.
fn empties(addr: usize, value: u8) -> Option<usize> {
    (addr < VOICES * 7 && addr % 7 == 4 && value & (CTRL_NOISE_PULSE | CTRL_TEST) == CTRL_NOISE_PULSE).then_some(addr / 7)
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
    /// [Instrument::set_tight], and each voice's gate under it.
    tight: bool,
    timing: [Timing; VOICES],
    /// The sample ([Chip::samples]) at which a voice's wait ends, the first of them;
    /// u64::MAX when nothing waits.
    due: u64,
    /// Zero the envelopes and oscillators with the test bit on the next render.
    reset: bool,
    level: f32,
    level_target: f32,
    level_step: f32,
    /// Pitch bend in 1/256 semitone, already scaled by the patch's bend range.
    bend: i32,
    /// Bend position, -8192..=8191, kept so a change of bend range rescales it.
    bend_position: i32,
    samples_per_tick: u32,
    /// Samples left until the next modulation tick.
    to_tick: u32,
    /// The chip is not clocked and the output is zero ([Instrument::is_asleep]).
    asleep: bool,
    /// The loudest output since the last tick, before the level, and the samples
    /// rendered since a tick last found it over [SLEEP_FLOOR] or the instrument not at
    /// rest; `sleep_after` of them are [SLEEP_AFTER_MS].
    loud: f32,
    quiet: u32,
    sleep_after: u32,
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
            voices: [Voice { note: 60, held: false, order: 0, retrigger: false, age: 0, slide_over: false, release_left: 0, off_age: 0, chord: 0 }; VOICES],
            note_ons: 0,
            tight: false,
            timing: [Timing::IDLE; VOICES],
            due: u64::MAX,
            reset: false,
            level: 1.0,
            level_target: 1.0,
            level_step: 1.0 / (LEVEL_RAMP_SECONDS * sample_rate as f32),
            bend: 0,
            bend_position: 0,
            samples_per_tick: (sample_rate / TICKS_PER_SECOND).max(1),
            to_tick: (sample_rate / TICKS_PER_SECOND).max(1),
            asleep: false,
            loud: 0.0,
            quiet: 0,
            sleep_after: (sample_rate as u64 * SLEEP_AFTER_MS as u64).div_ceil(1000) as u32,
        }
    }

    /// Whether the chip is stopped: nothing is held or ringing out, every envelope is
    /// at zero and the output has been under [SLEEP_FLOOR] for [SLEEP_AFTER_MS].
    /// [Instrument::render] then writes zeros and costs next to nothing, so a host
    /// can take its output for silence. Checked on the ticks, which fall on the same
    /// samples however the blocks are cut. A note, a patch, a model, a reset or
    /// [Instrument::set_tight] wakes it at the next rendered sample.
    ///
    /// The chip is frozen, not run ahead: its oscillators and envelope counters are
    /// where they stopped when the next note comes. The ticks run on.
    pub fn is_asleep(&self) -> bool {
        self.asleep
    }

    fn wake(&mut self) {
        self.asleep = false;
        self.quiet = 0;
    }

    /// Nothing sounds and nothing is owed: what sleep asks of the notes and the chip,
    /// the output aside.
    fn at_rest(&self) -> bool {
        let chip = &self.chips[self.active];
        let sid = chip.runner.sid();
        if self.reset
            || !self.voices.iter().all(|voice| !voice.held && !voice.retrigger && voice.release_left == 0)
            || !self.timing.iter().all(|timing| timing.wait == Wait::No && !timing.late)
            || !(0..VOICES).all(|voice| sid.envelope(voice) == 0)
        {
            return false;
        }
        // And every voice has been parked on the chip ([Self::targets]): a chip stopped
        // with a release rate still in its register would make the next note wait for
        // the envelope's counter. Pitch and pulse width may still be moving, unheard.
        let targets = self.targets();
        (0..VOICES).all(|voice| (4..7).all(|reg| chip.written[voice * 7 + reg] == targets[voice * 7 + reg] as u16))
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
            self.wake();
            self.active = index;
            // The chip coming in has not been clocked since it was last active: rewrite
            // every register and clear its stale envelopes.
            self.chips[index].written = [UNKNOWN; REGS];
            self.reset = true;
            // Held notes start again on the new chip; a released one still owed a start
            // or the rest of its length is dropped.
            self.timing = [Timing::IDLE; VOICES];
        }
    }

    /// Times gate writes so that envelopes start and end on time. Off by default. May be
    /// called while notes sound: a held note still waiting starts at once, as it would
    /// have with this off; a released one still waiting is dropped.
    ///
    /// The chip's envelope steps when a free-running counter equals the period of the
    /// rate in force, and the gate does not reset that counter: a note on a voice that is
    /// still sounding finds it past its attack's period most of the time and waits about
    /// 33 ms for it to wrap (sid-core's envelope module). With this on, a gate edge that
    /// would be caught so is held back until the counter is at zero, with the rate set so
    /// that it gets there soonest: 12 ms at most, most often under 1 ms. Until then the
    /// old sound goes on. A note that starts late ends as much later, so it keeps its
    /// length; modulation and programs still count from the note-on.
    ///
    /// Where a [Program] clears the gate itself or cuts the envelope, the note's end is
    /// the tune's own register timing, and only the start is timed.
    pub fn set_tight(&mut self, tight: bool) {
        if self.tight && !tight {
            for (voice, timing) in self.voices.iter_mut().zip(&mut self.timing) {
                voice.retrigger |= voice.held && matches!(timing.wait, Wait::Start(_));
                timing.cancel();
            }
        }
        self.wake();
        self.tight = tight;
    }

    pub fn tight(&self) -> bool {
        self.tight
    }

    pub fn patch(&self) -> &Patch {
        &self.patch
    }

    /// Takes effect at the next rendered sample, on sounding notes too. A voice the patch
    /// makes a source releases the note it holds.
    pub fn set_patch(&mut self, patch: &Patch) {
        self.wake();
        let (was, speed) = (speed_of(&self.patch), speed_of(patch));
        for (voice, (old, new)) in self.voices.iter_mut().zip(self.patch.voices.iter().zip(&patch.voices)) {
            // A release still running at a rate that just changed, or counted in ticks
            // of another length: time it afresh.
            if !voice.held && voice.release_left > 0 && (old.release & 0x0F != new.release & 0x0F || was != speed) {
                voice.release_left = release_ticks_at(new.release, speed);
            }
        }
        self.patch = *patch;
        // A voice that has become a source lets go of its note.
        for index in 0..VOICES {
            if self.patch.is_source(index) {
                // Nor does it start one that was waiting.
                self.timing[index].cancel();
            }
            if self.voices[index].held && self.patch.is_source(index) {
                self.voices[index].held = false;
                self.voices[index].off_age = 0;
                self.voices[index].release_left = release_ticks_at(self.patch.voices[index].release, speed);
            }
        }
        // A program with shorter ticks does not wait out the longer one under way.
        self.to_tick = self.to_tick.min(self.tick_samples());
        self.set_pitch_bend(self.bend_position);
    }

    /// Bends every voice. `position` is the MIDI pitch-wheel value around its centre,
    /// -8192..=8191; a full deflection moves the pitch by [Patch::bend_range] semitones.
    pub fn set_pitch_bend(&mut self, position: i32) {
        self.bend_position = position.clamp(-8192, 8191);
        self.bend = self.bend_position * self.patch.bend_range.min(24) as i32 * 256 / 8192;
    }

    /// Output gain after the chip, 0 to 1, ramped over a few milliseconds.
    pub fn set_level(&mut self, level: f32) {
        self.level_target = level.clamp(0.0, 1.0);
    }

    /// Samples between two ticks under the patch in use.
    fn tick_samples(&self) -> u32 {
        (self.samples_per_tick as u64 * PROGRAM_SPEED_ONE as u64 / speed_of(&self.patch) as u64).max(1) as u32
    }

    /// Whether voice `index` can take a note: every voice but a source
    /// ([Patch::is_source]).
    pub fn takes_notes(&self, index: usize) -> bool {
        index < VOICES && !self.patch.is_source(index)
    }

    /// How many voices can take a note under the patch in use, 0 to [VOICES].
    pub fn note_voices(&self) -> usize {
        (0..VOICES).filter(|&index| self.takes_notes(index)).count()
    }

    /// Starts a note. Voice choice, in order: the voice already holding this note; the
    /// lowest-numbered voice with no held note; the voice whose note has been held longest.
    /// A source is never chosen; with every voice a source the note is not played.
    /// In a stack ([Patch::stack]) the note takes all three voices, whatever they hold.
    pub fn note_on(&mut self, note: u8) {
        self.note_on_chord(note, 0);
    }

    /// [Instrument::note_on] for a note that says which chord of the patch's program it
    /// plays ([Program::chords]), counted from 0. A note tied to it keeps the chord.
    pub fn note_on_chord(&mut self, note: u8, chord: u8) {
        self.wake();
        if self.patch.stack {
            self.note_ons += 1;
            self.voices = [Voice { note, held: true, order: self.note_ons, retrigger: true, age: 0, slide_over: false, release_left: 0, off_age: 0, chord }; VOICES];
            return;
        }
        let free = |i: usize| self.takes_notes(i);
        let Some(index) = self
            .voices
            .iter()
            .position(|v| v.held && v.note == note)
            .or_else(|| (0..VOICES).find(|&i| free(i) && !self.voices[i].held))
            .or_else(|| (0..VOICES).filter(|&i| free(i)).min_by_key(|&i| self.voices[i].order))
        else {
            return;
        };
        self.note_ons += 1;
        self.voices[index] = Voice { note, held: true, order: self.note_ons, retrigger: true, age: 0, slide_over: false, release_left: 0, off_age: 0, chord };
    }

    /// Ties `note` to the held note `from`: the voice holding `from` moves to `note` with
    /// no new gate, and envelope, waveform, pulse and pitch movement run on. A slide
    /// that a program's pitch table has ended in stops there. The legato of a line
    /// played under one gate; a note-off for `from` that comes later does nothing, the
    /// voice no longer holding it. With no voice holding `from`, or with `note` already
    /// held, it is [Instrument::note_on]. A stack moves as one.
    pub fn note_on_tied(&mut self, note: u8, from: u8) {
        let held = |wanted: u8| self.voices.iter().position(|v| v.held && v.note == wanted);
        let (Some(_), None) = (held(from), held(note)) else {
            self.note_on(note);
            return;
        };
        self.note_ons += 1;
        // One voice holds a note, or in a stack all three.
        for index in 0..VOICES {
            if !(self.voices[index].held && self.voices[index].note == from) {
                continue;
            }
            let table = self.patch.program.as_ref().and_then(|program| program.table(self.voices[index].chord));
            let sliding = matches!(table, Some((_, len, TableEnd::Slide { .. })) if self.voices[index].whole_ticks() as usize >= len);
            let voice = &mut self.voices[index];
            voice.note = note;
            voice.order = self.note_ons;
            voice.slide_over |= sliding;
        }
    }

    /// Releases every voice holding `note`. A note that was stolen is no longer held by
    /// any voice, so its note-off does nothing.
    pub fn note_off(&mut self, note: u8) {
        let speed = speed_of(&self.patch);
        let releases: [u8; VOICES] = core::array::from_fn(|index| self.release_of(index));
        for (voice, release) in self.voices.iter_mut().zip(releases) {
            if voice.held && voice.note == note {
                voice.held = false;
                voice.off_age = 0;
                voice.release_left = release_ticks_at(release, speed);
            }
        }
    }

    /// Releases every voice; envelopes run their release. A note still waiting to start
    /// ([Instrument::set_tight]) is dropped.
    pub fn all_notes_off(&mut self) {
        for timing in &mut self.timing {
            timing.cancel();
        }
        let speed = speed_of(&self.patch);
        let releases: [u8; VOICES] = core::array::from_fn(|index| self.release_of(index));
        for (voice, release) in self.voices.iter_mut().zip(releases) {
            if voice.held {
                voice.held = false;
                voice.off_age = 0;
                voice.release_left = release_ticks_at(release, speed);
            }
        }
    }

    /// Releases every voice and silences the chip at once.
    pub fn reset(&mut self) {
        self.wake();
        self.all_notes_off();
        self.reset = true;
        // The reset empties the envelopes at once: nothing is left to ring out.
        for voice in &mut self.voices {
            voice.release_left = 0;
        }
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

    /// The value last written to each of the 25 writable registers ($D400 to $D418) of
    /// the active chip, 0 for one not written yet. For display.
    ///
    /// These are the writes sent, not what the patch calls for: while a note waits
    /// ([Instrument::set_tight]) its voice still has the old note's pitch, width and
    /// control. A write can be queued some cycles ahead, and of several to one register
    /// in a render only the last is seen.
    pub fn registers(&self) -> [u8; REGS] {
        self.chips[self.active].written.map(|value| if value == UNKNOWN { 0 } else { value as u8 })
    }

    /// The two envelope registers of voice `index`. `late`: its gate is still owed the
    /// rest of a note ([Timing::late]), which counts as held.
    fn envelope_registers(&self, index: usize, late: bool) -> [u8; 2] {
        let (voice, patch) = (&self.voices[index], &self.patch.voices[index]);
        let held = voice.held || late;
        // The program's cut takes the envelope over from the patch.
        if let Some((_, value)) = self.patch.program.as_ref().and_then(|program| program.cut).filter(|&(ticks, _)| !held && voice.off_age >= ticks as u32) {
            return value.to_be_bytes();
        }
        // A program's envelope under the gate; a released note keeps what it had reached.
        let reached = if held { voice.whole_ticks() } else { voice.age.saturating_sub(voice.off_age).saturating_sub(1) };
        if let Some(value) = self.patch.program.as_ref().and_then(|program| program.envelope_at(reached)) {
            let [high, low] = value.to_be_bytes();
            return [high, if held || voice.release_left > 0 { low } else { low & 0xF0 }];
        }
        let release = if held || voice.release_left > 0 { patch.release & 0x0F } else { 0 };
        [(patch.attack & 0x0F) << 4 | (patch.decay & 0x0F), (patch.sustain & 0x0F) << 4 | release]
    }

    /// The release rate voice `index` would be released with now: the patch's, or that of
    /// the envelope its program has written under the gate.
    fn release_of(&self, index: usize) -> u8 {
        let reached = self.patch.program.as_ref().and_then(|program| program.envelope_at(self.voices[index].whole_ticks()));
        reached.map_or(self.patch.voices[index].release, |value| value as u8) & 0x0F
    }

    /// The registers the patch and the held notes call for.
    ///
    /// A voice with no note and no release still running is parked: its release rate is
    /// written as 0. The chip's envelope steps when a free-running counter equals the
    /// current rate's period, and the counter is not reset by the gate, so a note whose
    /// attack period is shorter than the period the idle voice was counting to would wait
    /// for the counter to wrap, up to 33 ms. Rate 0 has the shortest period there is, so
    /// a parked voice starts any attack at once. Inaudible: its envelope is at zero.
    fn targets(&self) -> [u8; REGS] {
        let mut regs = [0u8; REGS];
        let modulation = &self.patch.modulation;
        let mut routing = 0;
        for (i, (voice, patch)) in self.voices.iter().zip(&self.patch.voices).enumerate() {
            let base = i * 7;
            // A source plays its carrier's note, with that note's arpeggio and vibrato.
            let source = self.patch.is_source(i);
            let lead = &self.voices[self.patch.lead(i)];
            // In 1/256 semitone; the fine tune rounds toward none.
            let fine = patch.fine.clamp(-FINE_MAX, FINE_MAX) as i32 * 256 / 100;
            let mut pitch = (lead.note as i32 + patch.tune as i32) * 256 + fine + self.bend;
            if let Some(program) = &self.patch.program {
                // The program is the modulation: the knobs for it are not read.
                let age = voice.whole_ticks();
                let freq = program.freq(pitch, age, !voice.slide_over, lead.chord);
                let width = program.width(age).unwrap_or((patch.pulse_width & 0x0FFF) as i32) as u16;
                if patch.filtered {
                    routing |= 1 << i;
                }
                regs[base] = freq as u8;
                regs[base + 1] = (freq >> 8) as u8;
                regs[base + 2] = width as u8;
                regs[base + 3] = (width >> 8) as u8;
                let gated = voice.held && (program.gate_ticks == 0 || age < program.gate_ticks as u32);
                regs[base + 4] = program.control(age) | if gated { CTRL_GATE } else { 0 };
                [regs[base + 5], regs[base + 6]] = self.envelope_registers(i, self.timing[i].late);
                continue;
            }
            let steps = modulation.arp.steps();
            if !steps.is_empty() {
                let speed = modulation.arp_speed.clamp(1, 16) as u32;
                pitch += steps[(lead.age / speed) as usize % steps.len()] * 256;
            }
            let (rate, depth) = ((modulation.vibrato_rate & 0x0F) as u32, (modulation.vibrato_depth & 0x0F) as i32);
            let delay = (modulation.vibrato_delay & 0x0F) as u32 * VIBRATO_DELAY_TICKS;
            if rate != 0 && depth != 0 && lead.age >= delay {
                let phase = (lead.age - delay).wrapping_mul(rate * VIBRATO_PHASE_STEP);
                pitch += triangle(phase) * depth * VIBRATO_DEPTH_STEP / 32768;
            }
            // The carrier alone sweeps: the interval to its source is what moves.
            let modulated = if patch.ring { CTRL_RING } else { 0 } | if patch.sync { CTRL_SYNC } else { 0 };
            if modulated != 0 && !source {
                pitch += self.patch.sweep(voice.whole_ticks());
            }
            let freq = freq_register_fine(pitch);
            let mut width = (patch.pulse_width & 0x0FFF) as i32;
            let (rate, depth) = ((modulation.sweep_rate & 0x0F) as u32, (modulation.sweep_depth & 0x0F) as i32);
            if rate != 0 && depth != 0 {
                let phase = voice.age.wrapping_mul(rate * SWEEP_PHASE_STEP);
                width = (width + triangle(phase) * depth * SWEEP_DEPTH_STEP / 32768).clamp(0, 0x0FFF);
            }
            let width = width as u16;
            if patch.filtered {
                routing |= 1 << i;
            }
            regs[base] = freq as u8;
            regs[base + 1] = (freq >> 8) as u8;
            regs[base + 2] = width as u8;
            regs[base + 3] = (width >> 8) as u8;
            regs[base + 4] = patch.waveform.bits() | modulated | if voice.held && !source { CTRL_GATE } else { 0 };
            [regs[base + 5], regs[base + 6]] = self.envelope_registers(i, self.timing[i].late);
        }
        // The note started last moves the filter, held or not.
        let owner = self.voices.iter().filter(|voice| voice.order > 0).max_by_key(|voice| voice.order);
        let moved = self.patch.program.as_ref().zip(owner).and_then(|(program, voice)| program.cutoff_at(voice.whole_ticks()));
        let cutoff = moved.unwrap_or(self.patch.cutoff & 0x07FF);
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
        let routing = if mode != 0 { routing } else { 0x00 };
        regs[0x15] = (cutoff & 0x07) as u8;
        regs[0x16] = (cutoff >> 3) as u8;
        regs[0x17] = (self.patch.resonance & 0x0F) << 4 | routing;
        regs[0x18] = mode | MASTER_VOLUME;
        regs
    }

    /// Enqueues the writes that bring the active chip to [Self::targets], at the cycle it
    /// has reached, and returns how many. Within a voice the address order puts frequency
    /// before the gate.
    fn flush(&mut self) -> usize {
        let mut writes = 0;
        let targets = self.targets();
        let chip = &mut self.chips[self.active];
        let mut at = chip.runner.cycle();

        if self.reset {
            self.reset = false;
            chip.runner.clear_envelopes();
            for voice in 0..VOICES {
                let addr = voice * 7 + 4;
                chip.put(at, addr as u8, CTRL_TEST);
                chip.written[addr] = CTRL_TEST as u16;
                writes += 1;
            }
            chip.emptied = [false; VOICES];
            at += TEST_CYCLES;
        }
        // A note starts with a noise register that can sound. A patch that selects noise
        // with pulse empties it on the 8580, and a tune's player would set the test bit
        // somewhere; an instrument played by hand has no such moment but this one. Within
        // a note the chip's rule stands. The test bit also zeroes the oscillator, and in
        // tight timing it ends what the voice was still sounding before the new note's
        // gate: only on a voice that had noise and pulse written.
        if chip.runner.sid().model == ChipModel::Mos8580 {
            let mut filled = false;
            for voice in 0..VOICES {
                let addr = voice * 7 + 4;
                if chip.emptied[voice] && self.voices[voice].retrigger && targets[addr] & CTRL_GATE != 0 {
                    chip.put(at, addr as u8, CTRL_TEST);
                    chip.written[addr] = CTRL_TEST as u16;
                    chip.emptied[voice] = false;
                    writes += 1;
                    filled = true;
                }
            }
            if filled {
                at += TEST_CYCLES;
            }
        }
        if self.tight {
            return writes + self.flush_tight(targets, at);
        }
        self.due = u64::MAX;
        let chip = &mut self.chips[self.active];

        for (addr, &value) in targets.iter().enumerate() {
            if addr < VOICES * 7 && addr % 7 == 4 {
                let voice = &mut self.voices[addr / 7];
                let gate_is_up = chip.written[addr] != UNKNOWN && chip.written[addr] as u8 & CTRL_GATE != 0;
                if voice.retrigger && value & CTRL_GATE != 0 && gate_is_up {
                    // The envelope restarts on a gate edge, seen when the register is
                    // written: off and on again in the same cycle is enough.
                    chip.put(at, addr as u8, value & !CTRL_GATE);
                    chip.written[addr] = (value & !CTRL_GATE) as u16;
                    writes += 1;
                }
                voice.retrigger = false;
            }
            if chip.written[addr] != value as u16 {
                chip.put(at, addr as u8, value);
                chip.written[addr] = value as u16;
                writes += 1;
            }
        }
        writes
    }

    /// The rest of [Self::flush] with [Self::set_tight] on: writes due at cycle `at`, and
    /// those that waited for a cycle within the next sample.
    fn flush_tight(&mut self, mut targets: [u8; REGS], at: u64) -> usize {
        /// What is written of a voice in this flush, and when.
        #[derive(Clone, Copy, PartialEq)]
        enum Now {
            /// Every register, at `at`.
            All,
            /// Every register at this cycle, with the gate raised anew.
            Start(u64),
            /// The gate stays up and the envelope registers as they are.
            Gated,
            /// The control and envelope registers at this cycle, the others at `at`.
            Stop(u64),
            /// The envelope registers stay as they are.
            Idle,
            /// Nothing: the note's registers wait with its gate.
            Nothing,
        }
        let now = self.chips[self.active].samples;
        let mut acts = [Now::All; VOICES];
        // Rates to count to zero at, set at `at` when a wait begins.
        let mut hurry = [None; VOICES];
        for i in 0..VOICES {
            let chip = &self.chips[self.active];
            let base = i * 7;
            let control = chip.written[base + 4];
            let up = control != UNKNOWN && control as u8 & CTRL_GATE != 0;
            let gate = targets[base + 4] & CTRL_GATE != 0;
            let counter = chip.runner.sid().envelope_rate_counter(i).wrapping_add((at - chip.runner.cycle()) as u16) & (RATE_COUNTER_WRAP - 1);
            // When the counter is next at zero, and the rate that gets it there.
            let soonest = || match (0..16u8).find(|&rate| rate_period(rate) > counter) {
                Some(rate) => (at + (rate_period(rate) - counter) as u64, Some(rate)),
                None => (at + (RATE_COUNTER_WRAP - counter) as u64, None),
            };
            let due = |cycle: u64| chip.sample_of(cycle) <= now;
            let voice = &mut self.voices[i];
            let timing = &mut self.timing[i];
            let again = std::mem::take(&mut voice.retrigger);

            if matches!(timing.wait, Wait::Start(_)) {
                if again && !gate {
                    // Replaced by a note that was over before it was rendered.
                    timing.cancel();
                } else if again {
                    (timing.asked, timing.ended) = (now, None);
                } else if !gate && timing.ended.is_none() {
                    timing.ended = Some(now);
                }
            } else if gate && (again || !up) {
                *timing = Timing { asked: now, ..Timing::IDLE };
                if counter < rate_period(targets[base + 5] >> 4) {
                    timing.wait = Wait::Start(at);
                } else {
                    let (cycle, rate) = soonest();
                    timing.wait = Wait::Start(cycle);
                    hurry[i] = rate;
                }
            } else if gate {
                // Held, or held again by a change of program: nothing is owed.
                if timing.ended.is_some() || timing.wait != Wait::No {
                    (timing.wait, timing.ended) = (Wait::No, None);
                }
            } else if up && timing.wait == Wait::No {
                if again {
                    timing.cancel();
                }
                let ended = *timing.ended.get_or_insert(now);
                let program = self.patch.program.as_ref();
                // A program's own end keeps its tick, unless the note had not started.
                let shift = if voice.held && ended >= timing.started { 0 } else { timing.started - timing.asked };
                let own = program.is_some_and(|program| program.gate_ticks != 0 || program.cut.is_some());
                if now < ended + shift {
                    acts[i] = Now::Gated;
                } else if own || counter < rate_period(targets[base + 6]) {
                    acts[i] = Now::Stop(at);
                } else {
                    let (cycle, rate) = soonest();
                    timing.wait = Wait::Stop(cycle);
                    hurry[i] = rate;
                }
            } else if !up && timing.wait == Wait::No {
                let program_cut = self.patch.program.as_ref().is_some_and(|program| program.cut.is_some());
                let rate = chip.written[base + 6];
                let parks = !voice.held && voice.release_left == 0 && !program_cut && rate != UNKNOWN && rate & 0x0F != 0 && targets[base + 6] & 0x0F == 0;
                if parks && counter >= rate_period(0) {
                    let (cycle, rate) = soonest();
                    timing.wait = Wait::Park(cycle);
                    hurry[i] = rate;
                }
            }

            match timing.wait {
                Wait::No => {}
                Wait::Start(cycle) if due(cycle) => {
                    timing.started = now;
                    timing.wait = Wait::No;
                    acts[i] = Now::Start(cycle);
                }
                Wait::Start(_) => acts[i] = Now::Nothing,
                Wait::Stop(cycle) if due(cycle) => {
                    timing.wait = Wait::No;
                    acts[i] = Now::Stop(cycle);
                }
                Wait::Stop(_) => acts[i] = Now::Gated,
                Wait::Park(cycle) if due(cycle) => {
                    timing.wait = Wait::No;
                    acts[i] = Now::Stop(cycle);
                }
                Wait::Park(_) => acts[i] = Now::Idle,
            }
            if matches!(acts[i], Now::Stop(_)) {
                *timing = Timing::IDLE;
            }
            // Until its gate falls a late note's envelope is the held note's, and after
            // that the release counts ([Self::render]).
            timing.late = match acts[i] {
                Now::Nothing | Now::Gated => true,
                Now::Start(_) => !gate || timing.started > timing.asked,
                _ => false,
            };
            let late = timing.late;
            [targets[base + 5], targets[base + 6]] = self.envelope_registers(i, late);
        }

        // The flush after which something falls due, for [Self::render] to stop at.
        self.due = u64::MAX;
        for (i, timing) in self.timing.iter().enumerate() {
            let sample = match timing.wait {
                Wait::Start(cycle) | Wait::Stop(cycle) | Wait::Park(cycle) => self.chips[self.active].sample_of(cycle),
                // Owed the rest of its length.
                Wait::No if acts[i] == Now::Gated => timing.ended.unwrap_or(now) + timing.started - timing.asked,
                // Over before it started: its end is looked at from the next sample on.
                Wait::No if matches!(acts[i], Now::Start(_)) && timing.ended.is_some() => now + 1,
                Wait::No => continue,
            };
            self.due = self.due.min(sample);
        }

        let mut writes = 0;
        let Chip { runner, written, log, emptied, .. } = &mut self.chips[self.active];
        let mut write = |written: &mut [u16; REGS], addr: usize, value: u8, cycle: u64| {
            if written[addr] != value as u16 {
                runner.enqueue(cycle, addr as u8, value);
                if let Some(voice) = empties(addr, value) {
                    emptied[voice] = true;
                }
                if let Some(log) = log.as_mut() {
                    log.push(RegWrite { cycle, addr: addr as u8, val: value });
                }
                written[addr] = value as u16;
                writes += 1;
            }
        };
        for i in 0..VOICES {
            let base = i * 7;
            let control = targets[base + 4];
            if let Some(rate) = hurry[i] {
                // The same rate for whichever phase the envelope is in. The sustain level
                // stays the one it has, or a held note would move.
                let level = if written[base + 6] == UNKNOWN { targets[base + 6] } else { written[base + 6] as u8 } & 0xF0;
                write(written, base + 5, rate << 4 | rate, at);
                write(written, base + 6, level | rate, at);
            }
            let fresh = written[base + 4] == UNKNOWN || written[base + 4] as u8 & CTRL_TEST != 0;
            let cycle = match acts[i] {
                // After a reset there is no old sound to leave alone, and the test bit
                // has to go or the oscillator stays held.
                Now::Nothing if fresh => {
                    for addr in base..base + 4 {
                        write(written, addr, targets[addr], at);
                    }
                    write(written, base + 4, control & !CTRL_GATE, at);
                    continue;
                }
                Now::Nothing => continue,
                Now::Start(cycle) => cycle,
                _ => at,
            };
            // A source moves with the note it follows, not ahead of it.
            let lead = if fresh { Now::All } else { acts[self.patch.lead(i)] };
            let moves = match lead {
                Now::Nothing => None,
                Now::Start(lead) => Some(lead.max(cycle)),
                _ => Some(cycle),
            };
            if let Some(cycle) = moves {
                write(written, base, targets[base], cycle);
                write(written, base + 1, targets[base + 1], cycle);
            }
            write(written, base + 2, targets[base + 2], cycle);
            write(written, base + 3, targets[base + 3], cycle);
            let envelope = match acts[i] {
                Now::Start(_) => {
                    if written[base + 4] != UNKNOWN && written[base + 4] as u8 & CTRL_GATE != 0 {
                        // The envelope restarts on a gate edge, as in [Self::flush].
                        write(written, base + 4, control & !CTRL_GATE, cycle);
                    }
                    write(written, base + 4, control | CTRL_GATE, cycle);
                    Some(cycle)
                }
                Now::Gated => {
                    write(written, base + 4, control | CTRL_GATE, at);
                    None
                }
                Now::Stop(cycle) => {
                    write(written, base + 4, control, cycle);
                    Some(cycle)
                }
                Now::Idle => {
                    write(written, base + 4, control, at);
                    None
                }
                _ => {
                    write(written, base + 4, control, at);
                    Some(at)
                }
            };
            if let Some(cycle) = envelope {
                write(written, base + 5, targets[base + 5], cycle);
                write(written, base + 6, targets[base + 6], cycle);
            }
        }
        for addr in VOICES * 7..REGS {
            write(written, addr, targets[addr], at);
        }
        writes
    }

    /// Renders the next `out.len()` mono samples. Changes made since the last call take
    /// effect at the first of them.
    pub fn render(&mut self, out: &mut [f32]) {
        // Clock in stretches that end at modulation ticks, so a tick lands on the same
        // sample however the caller splits its blocks.
        let mut done = 0;
        while done < out.len() {
            if self.to_tick == 0 {
                self.to_tick = self.tick_samples();
                for (voice, timing) in self.voices.iter_mut().zip(&self.timing) {
                    voice.age = voice.age.saturating_add(1);
                    if !voice.held && !timing.late {
                        voice.release_left = voice.release_left.saturating_sub(1);
                        voice.off_age = voice.off_age.saturating_add(1);
                    }
                }
                // Sleep is decided here and nowhere else ([Self::is_asleep]).
                if self.loud >= SLEEP_FLOOR || !self.at_rest() {
                    self.quiet = 0;
                }
                self.loud = 0.0;
                self.asleep = self.quiet >= self.sleep_after;
            }
            let left = (out.len() - done).min(self.to_tick as usize);
            let n = if self.asleep {
                // The chip, its output path and its sample count stay where they are.
                out[done..done + left].fill(0.0);
                left
            } else {
                self.flush();
                let chip = &mut self.chips[self.active];
                // And where a held-back gate is due, so that it is written from what is
                // wanted then ([Self::set_tight]).
                let due = self.due.saturating_sub(chip.samples).max(1);
                let n = (left as u64).min(due) as usize;
                chip.runner.process(&mut out[done..done + n]);
                chip.samples += n as u64;
                self.quiet = self.quiet.saturating_add(n as u32);
                n
            };
            for sample in &mut out[done..done + n] {
                if self.level < self.level_target {
                    self.level = (self.level + self.level_step).min(self.level_target);
                } else if self.level > self.level_target {
                    self.level = (self.level - self.level_step).max(self.level_target);
                }
                if !self.asleep {
                    let heard = self.output.process(*sample as f64) as f32;
                    self.loud = self.loud.max(heard.abs());
                    *sample = heard * self.level;
                }
            }
            self.to_tick -= n as u32;
            done += n;
        }
    }
}

/// The writes of [note_writes].
pub struct NoteWrites {
    /// In order of cycle, from cycle zero: where the note was asked for. Every cycle
    /// is below [NoteWrites::cycles]. Each of the 25 registers is written at least
    /// once but the volume register where the patch leaves it as it starts.
    pub writes: Vec<RegWrite>,
    /// The stretch the list covers.
    pub cycles: u64,
    /// The clock the cycles count: the instrument's chip always runs on the PAL clock.
    pub clock_hz: u32,
    /// The volume register before the first write: a chip that plays the list starts
    /// settled on it (`SidRunner::start_settled`), as the instrument's own does.
    pub start_volume: u8,
}

/// One note as an [Instrument] plays it, as the register writes it sends its chip:
/// `note` (with `chord`, [Instrument::note_on_chord]) asked for at cycle zero on an
/// instrument that has played nothing, let go after `held_cycles` and followed for
/// `cycles` in all. What a capture of the granular engine is made from when the
/// source is a patch and not a tune (agent_docs/plan-granular-sid.md).
///
/// The same arguments give the same writes. They are the writes of a real instrument
/// run at `sample_rate`, so they move with it: the instrument writes at the start of
/// a sample, and counts its ticks in samples. `tight` is [Instrument::set_tight]; with
/// it the gate rises some cycles after zero. The pitch bend is at rest, and the
/// note starts on a tick, where a played one starts anywhere in it.
///
/// Builds an instrument and allocates: not for a real-time thread.
pub fn note_writes(model: ChipModel, sample_rate: u32, patch: &Patch, tight: bool, note: u8, chord: u8, held_cycles: u64, cycles: u64) -> NoteWrites {
    let mut instrument = Instrument::new(model, sample_rate);
    instrument.set_patch(patch);
    instrument.set_tight(tight);
    let chip = &mut instrument.chips[instrument.active];
    let (zero, rate) = (chip.runner.cycle(), chip.runner.sample_rate() as u128);
    chip.log = Some(Vec::new());
    instrument.note_on_chord(note, chord);
    let total = (cycles as u128 * rate).div_ceil(PAL_CLOCK_HZ as u128) as u64;
    let held = ((held_cycles as u128 * rate / PAL_CLOCK_HZ as u128) as u64).min(total);
    let mut scratch = [0.0f32; 256];
    for stretch in [held, total - held] {
        let mut left = stretch;
        while left > 0 {
            let n = left.min(scratch.len() as u64) as usize;
            instrument.render(&mut scratch[..n]);
            left -= n as u64;
        }
        instrument.note_off(note);
    }
    let mut writes = instrument.chips[instrument.active].log.take().unwrap_or_default();
    for w in &mut writes {
        w.cycle -= zero;
    }
    // A gate held back is sent ahead of its cycle: stable, so one cycle keeps its order.
    writes.sort_by_key(|w| w.cycle);
    writes.retain(|w| w.cycle < cycles);
    NoteWrites { writes, cycles, clock_hz: PAL_CLOCK_HZ, start_volume: MASTER_VOLUME }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    fn stacked() -> Patch {
        let mut patch = Patch { stack: true, ..Patch::default() };
        patch.voices[0].waveform = Waveform::Saw;
        patch.voices[1].waveform = Waveform::Pulse;
        patch.voices[1].tune = -12;
        patch.voices[2].waveform = Waveform::Triangle;
        patch.voices[2].tune = 7;
        // The third row rings on the second: no source in a stack.
        patch.voices[2].ring = true;
        patch
    }

    #[test]
    fn a_rows_fine_tune_is_cents_on_top_of_its_tune() {
        let freqs = |patch: &Patch| {
            let mut instrument = Instrument::new(ChipModel::Mos8580, RATE);
            instrument.set_patch(patch);
            instrument.note_on(69);
            render(&mut instrument, 2_400);
            let regs = instrument.registers();
            [0, 1, 2].map(|v| regs[v * 7] as u16 | (regs[v * 7 + 1] as u16) << 8)
        };
        let mut patch = Patch { stack: true, ..Patch::default() };
        let plain = freqs(&patch);
        assert_eq!(plain, [freq_register(69); 3]);
        patch.voices[1].fine = 7;
        patch.voices[2].fine = -50;
        patch.voices[2].tune = 12;
        let got = freqs(&patch);
        assert_eq!(got, [freq_register(69), freq_register_fine(69 * 256 + 7 * 256 / 100), freq_register_fine(81 * 256 - 128)]);
        // Seven cents up at 440 Hz is 1.8 Hz, about 30 steps of the register.
        let apart = got[1] - got[0];
        assert!((27..=32).contains(&apart), "{apart} steps");
        // Past the range it is the range; a program's pitch takes it as it takes the tune.
        patch.voices[1].fine = 127;
        assert_eq!(freqs(&patch)[1], freq_register_fine(69 * 256 + 256));
        // In the writes of a note too: the rows of a captured stack are apart.
        patch.voices[1].fine = 7;
        let got = note_writes(ChipModel::Mos8580, RATE, &patch, false, 69, 0, 20_000, 40_000);
        let low = |addr: u8| got.writes.iter().rev().find(|w| w.addr == addr).map(|w| w.val);
        assert_eq!([low(0), low(7)], [Some(freq_register(69) as u8), Some((freq_register(69) + apart) as u8)]);
    }

    #[test]
    fn a_stacked_note_is_the_three_voices_each_on_its_row() {
        for tight in [false, true] {
            let mut instrument = Instrument::new(ChipModel::Mos8580, RATE);
            instrument.set_patch(&stacked());
            instrument.set_tight(tight);
            assert_eq!(instrument.note_voices(), 3);
            instrument.note_on(60);
            render(&mut instrument, 2_400);
            let regs = instrument.registers();
            assert_eq!([0, 1, 2].map(|i| instrument.held_note(i)), [Some(60); 3]);
            assert_eq!([regs[4], regs[11], regs[18]], [0x21, 0x41, 0x15], "each row's waveform, gated, the ring kept");
            let freq = |v: usize| regs[v * 7] as u16 | (regs[v * 7 + 1] as u16) << 8;
            assert_eq!([freq(0), freq(1), freq(2)], [freq_register(60), freq_register(48), freq_register(67)]);
            assert!([0, 1, 2].iter().all(|&i| instrument.envelope(i) > 0));
            // A second note takes all three; the first one's note-off then does nothing.
            instrument.note_on(64);
            instrument.note_off(60);
            render(&mut instrument, 2_400);
            let regs = instrument.registers();
            assert_eq!([0, 1, 2].map(|i| instrument.held_note(i)), [Some(64); 3]);
            assert_eq!([regs[4] & 1, regs[11] & 1, regs[18] & 1], [1, 1, 1]);
            assert_eq!(regs[0] as u16 | (regs[1] as u16) << 8, freq_register(64));
            // Tied on, the stack moves as one and no gate is written.
            instrument.note_on_tied(67, 64);
            render(&mut instrument, 2_400);
            let regs = instrument.registers();
            assert_eq!([0, 1, 2].map(|i| instrument.held_note(i)), [Some(67); 3]);
            assert_eq!([regs[4], regs[11], regs[18]], [0x21, 0x41, 0x15]);
            assert_eq!([regs[0] as u16 | (regs[1] as u16) << 8, regs[14] as u16 | (regs[15] as u16) << 8], [freq_register(67), freq_register(74)]);
            // Let go, all three are.
            instrument.note_off(67);
            render(&mut instrument, 2_400);
            let regs = instrument.registers();
            assert_eq!([0, 1, 2].map(|i| instrument.held_note(i)), [None; 3]);
            assert_eq!([regs[4] & 1, regs[11] & 1, regs[18] & 1], [0, 0, 0]);
        }
    }

    #[test]
    fn a_stacked_notes_writes_gate_all_three_voices_and_the_flag_alone_changes_nothing_else() {
        let (held, cycles) = (PAL_CLOCK_HZ as u64 / 4, PAL_CLOCK_HZ as u64 / 2);
        let got = note_writes(ChipModel::Mos6581, RATE, &stacked(), false, 57, 0, held, cycles);
        for addr in [4u8, 11, 18] {
            let gate: Vec<(u64, bool)> = got.writes.iter().filter(|w| w.addr == addr).map(|w| (w.cycle, w.val & CTRL_GATE != 0)).collect();
            assert!(gate.iter().any(|g| g.1 && g.0 == 0) && gate.iter().any(|g| !g.1 && g.0 + 64 >= held), "voice at {addr}: {gate:?}");
        }
        // Without the flag the same rows are one voice, and the ring makes the second a source.
        let plain = note_writes(ChipModel::Mos6581, RATE, &Patch { stack: false, ..stacked() }, false, 57, 0, held, cycles);
        let gated = |writes: &[RegWrite], addr: u8| writes.iter().any(|w| w.addr == addr && w.val & CTRL_GATE != 0);
        assert!(gated(&plain.writes, 4) && !gated(&plain.writes, 11) && !gated(&plain.writes, 18));
    }

    #[test]
    fn a_notes_writes_are_what_the_instrument_sends_its_chip() {
        let (held, cycles) = (PAL_CLOCK_HZ as u64 / 4, PAL_CLOCK_HZ as u64 / 2);
        for tight in [false, true] {
            for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
                let patch = Patch::default();
                let got = note_writes(model, RATE, &patch, tight, 57, 0, held, cycles);
                let again = note_writes(model, RATE, &patch, tight, 57, 0, held, cycles);
                assert!(got.writes.iter().zip(&again.writes).all(|(a, b)| (a.cycle, a.addr, a.val) == (b.cycle, b.addr, b.val)) && got.writes.len() == again.writes.len());
                assert!(got.writes.windows(2).all(|w| w[0].cycle <= w[1].cycle) && got.writes.iter().all(|w| w.cycle < cycles));
                // The gate of the first voice: up at the start, down where the note was let go.
                let gate: Vec<(u64, bool)> = got.writes.iter().filter(|w| w.addr == 4).map(|w| (w.cycle, w.val & CTRL_GATE != 0)).collect();
                let up = gate.iter().find(|g| g.1).expect("a gate").0;
                let down = gate.iter().rev().find(|g| !g.1 && g.0 > up).expect("a release").0;
                let sample = PAL_CLOCK_HZ as u64 / RATE as u64 + 1;
                // Held back, a gate waits 12 ms at the most, and the note keeps its length.
                let late = if tight { PAL_CLOCK_HZ as u64 * 12 / 1000 } else { 0 };
                assert!(up <= late, "gate up at {up}");
                assert!(down + sample >= held && down <= held + late + sample, "gate down at {down}");
                // The same registers as an instrument played the same way has sent.
                let mut live = Instrument::new(model, RATE);
                live.set_patch(&patch);
                live.set_tight(tight);
                live.note_on(57);
                let held_samples = (held * RATE as u64 / PAL_CLOCK_HZ as u64) as usize;
                let total = (cycles * RATE as u64).div_ceil(PAL_CLOCK_HZ as u64) as usize;
                render(&mut live, held_samples);
                live.note_off(57);
                render(&mut live, total - held_samples);
                let mut regs = [0u8; REGS];
                regs[0x18] = got.start_volume;
                for w in &got.writes {
                    regs[w.addr as usize] = w.val;
                }
                assert_eq!(regs, live.registers());
                assert_eq!(regs[0] as u16 | (regs[1] as u16) << 8, freq_register(57));
            }
        }
    }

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

    /// Renders in blocks of `block` until the instrument sleeps, and returns the samples.
    fn until_asleep(instrument: &mut Instrument, block: usize) -> Vec<f32> {
        let mut out = Vec::new();
        while !instrument.is_asleep() {
            assert!(out.len() < 10 * RATE as usize, "never asleep");
            out.extend(render(instrument, block));
        }
        out
    }

    #[test]
    fn an_idle_instrument_sleeps_and_a_note_wakes_it() {
        for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
            let mut instrument = Instrument::new(model, RATE);
            assert!(!instrument.is_asleep());
            let before = until_asleep(&mut instrument, 96);
            assert!(before.len() <= RATE as usize / 10, "{model:?}: {} samples", before.len());

            // Asleep: zeros, and the chip is where it was.
            let cycle = instrument.chips[instrument.active].runner.cycle();
            assert!(render(&mut instrument, 48_000).iter().all(|&s| s == 0.0));
            assert!(instrument.is_asleep());
            assert_eq!(instrument.chips[instrument.active].runner.cycle(), cycle);

            // A note is heard from the block it is asked for in.
            instrument.note_on(57);
            assert!(!instrument.is_asleep());
            assert!(peak(&render(&mut instrument, 960)) > 0.05, "{model:?}");
            let held = render(&mut instrument, 48_000);
            assert!(!instrument.is_asleep() && peak(&held[24_000..]) > 0.05);

            // Let go, it sleeps once its release has run out, and not before: what is
            // cut off is under the floor.
            instrument.note_off(57);
            let tail = until_asleep(&mut instrument, 96);
            assert!(tail.len() > 4_800 && tail.len() < 48_000, "{model:?}: {} samples", tail.len());
            assert!(peak(&tail[tail.len() - 960..]) < SLEEP_FLOOR);
            assert_eq!(instrument.envelope(0), 0);

            // A patch wakes it too, and it sleeps again.
            instrument.set_patch(&Patch::default());
            assert!(!instrument.is_asleep());
            until_asleep(&mut instrument, 96);
        }
    }

    #[test]
    fn a_held_note_that_makes_no_sound_keeps_the_instrument_awake() {
        let mut instrument = Instrument::new(ChipModel::Mos8580, RATE);
        let mut patch = Patch::default();
        for voice in &mut patch.voices {
            (voice.attack, voice.decay, voice.sustain) = (0, 0, 0);
        }
        instrument.set_patch(&patch);
        instrument.note_on(57);
        let out = render(&mut instrument, 96_000);
        assert!(peak(&out[72_000..]) < SLEEP_FLOOR, "the note has died away under its gate");
        assert!(!instrument.is_asleep());
        instrument.note_off(57);
        until_asleep(&mut instrument, 96);
    }

    #[test]
    fn output_across_a_sleep_does_not_depend_on_block_size() {
        let script = |block: usize| {
            let mut instrument = Instrument::new(ChipModel::Mos6581, RATE);
            let mut patch = Patch::default();
            patch.modulation.vibrato_depth = 40;
            instrument.set_patch(&patch);
            instrument.set_tight(true);
            let mut out = Vec::new();
            let mut slept = 0;
            // Each step: samples to render, then what happens.
            let steps: [(usize, i32); 6] = [(5_000, 57), (9_000, -57), (60_000, 64), (7_777, 60), (5_000, -64), (40_000, -60)];
            for (samples, note) in steps {
                let mut left = samples;
                while left > 0 {
                    let n = left.min(block);
                    out.extend(render(&mut instrument, n));
                    left -= n;
                }
                slept += instrument.is_asleep() as usize;
                if note > 0 {
                    instrument.note_on(note as u8);
                } else {
                    instrument.note_off(-note as u8);
                }
            }
            (out, slept)
        };
        let (whole, slept) = script(usize::MAX);
        assert_eq!(slept, 2, "asleep before the first note and in the gap");
        for block in [1, 64, 479, 960, 4_096] {
            assert!(script(block) == (whole.clone(), slept), "block {block}");
        }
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
            *voice = VoicePatch { waveform: Waveform::Saw, tune: 7, fine: 0, pulse_width: 100, attack: 9, decay: 9, sustain: 3, release: 9, filtered: true, ring: false, sync: false };
        }
        patch.cutoff = 2047;
        patch.resonance = 15;
        patch.high_pass = true;
        instrument.set_patch(&patch);
        instrument.reset();
        for note in [61, 65, 68] {
            instrument.note_on(note);
        }
        let writes = instrument.flush();
        // Three test-bit writes, then every register: the reset left no gate up to drop.
        assert_eq!(writes, VOICES + REGS);
        assert!(writes <= MAX_WRITES_PER_RENDER);
        render(&mut instrument, 64);

        // The other worst case: every voice retriggers while its gate is up, and every
        // other register changes.
        for voice in &mut patch.voices {
            *voice = VoicePatch { waveform: Waveform::Triangle, tune: -5, fine: 0, pulse_width: 900, attack: 2, decay: 2, sustain: 9, release: 2, filtered: false, ring: false, sync: false };
        }
        patch.cutoff = 5;
        patch.resonance = 1;
        patch.high_pass = false;
        patch.low_pass = true;
        instrument.set_patch(&patch);
        for note in [70, 74, 77] {
            instrument.note_on(note);
        }
        let writes = instrument.flush();
        assert!(writes > REGS - 2 && writes <= MAX_WRITES_PER_RENDER, "{writes}");
        // Nothing left to say: a second flush writes nothing.
        assert_eq!(instrument.flush(), 0);
    }

    #[test]
    fn fine_pitch_agrees_with_the_note_table_and_the_formula() {
        for note in 0..=106 {
            assert_eq!(freq_register_fine(note * 256), freq_register(note));
        }
        for pitch in (24 * 256..100 * 256).step_by(37) {
            let hz = 440.0 * 2f64.powf((pitch as f64 / 256.0 - 69.0) / 12.0);
            let exact = hz * 16_777_216.0 / PAL_CLOCK_HZ as f64;
            let got = freq_register_fine(pitch) as f64;
            // Within a cent (0.058 %), plus the half step of rounding.
            assert!((got - exact).abs() <= exact * 0.0006 + 0.51, "pitch {pitch}: {got} vs {exact}");
        }
    }

    /// The registers after `ticks` modulation ticks of a held note 69 with `patch`.
    fn registers_after(patch: &Patch, ticks: u32, bend: i32) -> [u8; REGS] {
        let mut instrument = Instrument::new(ChipModel::Mos8580, RATE);
        instrument.set_patch(patch);
        instrument.set_pitch_bend(bend);
        instrument.note_on(69);
        render(&mut instrument, (ticks * RATE / TICKS_PER_SECOND) as usize + 1);
        instrument.targets()
    }

    fn freq_of(regs: &[u8; REGS]) -> u16 {
        regs[0] as u16 | (regs[1] as u16) << 8
    }

    #[test]
    fn pitch_bend_moves_by_the_bend_range() {
        let mut patch = Patch::default();
        assert_eq!(freq_of(&registers_after(&patch, 0, 0)), freq_register(69));
        assert_eq!(freq_of(&registers_after(&patch, 0, -8192)), freq_register(67));
        patch.bend_range = 12;
        assert_eq!(freq_of(&registers_after(&patch, 0, -8192)), freq_register(57));
        let up = freq_of(&registers_after(&patch, 0, 8191));
        assert!(up > freq_register(80) && up <= freq_register(81));
        // Changing the range rescales a bend that is already held.
        let mut instrument = Instrument::new(ChipModel::Mos8580, RATE);
        instrument.set_pitch_bend(-8192);
        instrument.note_on(69);
        instrument.set_patch(&patch);
        assert_eq!(freq_of(&instrument.targets()), freq_register(57));
    }

    #[test]
    fn arpeggio_steps_through_the_chord() {
        let mut patch = Patch::default();
        patch.modulation.arp = Arp::Minor;
        patch.modulation.arp_speed = 2;
        let notes: Vec<u16> = (0..8).map(|tick| freq_of(&registers_after(&patch, tick, 0))).collect();
        let (a, c, e) = (freq_register(69), freq_register(72), freq_register(76));
        assert_eq!(notes, [a, a, c, c, e, e, a, a]);
    }

    #[test]
    fn vibrato_waits_for_its_delay_then_swings_both_ways() {
        let mut patch = Patch::default();
        patch.modulation.vibrato_rate = 6;
        patch.modulation.vibrato_depth = 15;
        patch.modulation.vibrato_delay = 2;
        let centre = freq_register(69);
        for tick in 0..8 {
            assert_eq!(freq_of(&registers_after(&patch, tick, 0)), centre, "tick {tick}");
        }
        let swing: Vec<u16> = (8..40).map(|tick| freq_of(&registers_after(&patch, tick, 0))).collect();
        let (low, high) = (*swing.iter().min().unwrap(), *swing.iter().max().unwrap());
        // Depth 15 is 120/256 semitone: 2.7 % each way, and never as far as a semitone.
        assert!(high > centre + centre / 50 && high < freq_register(70), "{high}");
        assert!(low < centre - centre / 50 && low > freq_register(68), "{low}");
    }

    #[test]
    fn sweep_moves_the_pulse_width_and_stays_in_range() {
        let mut patch = Patch::default();
        patch.modulation.sweep_rate = 15;
        patch.modulation.sweep_depth = 15;
        let width = |regs: &[u8; REGS]| regs[2] as u16 | (regs[3] as u16) << 8;
        let widths: Vec<u16> = (0..40).map(|tick| width(&registers_after(&patch, tick, 0))).collect();
        assert_eq!(widths[0], 2048);
        assert!(*widths.iter().max().unwrap() > 3500 && *widths.iter().min().unwrap() < 600);
        // An off-centre width clamps at the register's ends.
        patch.voices[0].pulse_width = 3900;
        assert!((0..40).all(|tick| width(&registers_after(&patch, tick, 0)) <= 0x0FFF));
        assert!((0..40).any(|tick| width(&registers_after(&patch, tick, 0)) == 0x0FFF));
    }

    #[test]
    fn filter_routing_follows_each_voice() {
        let mut patch = Patch::default();
        let mut instrument = Instrument::new(ChipModel::Mos8580, RATE);
        assert_eq!(instrument.targets()[0x17] & 0x0F, 0, "no filter output selected");
        patch.low_pass = true;
        instrument.set_patch(&patch);
        assert_eq!(instrument.targets()[0x17] & 0x0F, 0x07);
        patch.voices[1].filtered = false;
        instrument.set_patch(&patch);
        assert_eq!(instrument.targets()[0x17] & 0x0F, 0x05);
    }

    #[test]
    fn modulated_output_does_not_depend_on_block_size() {
        let run = |block: usize| {
            let mut instrument = Instrument::new(ChipModel::Mos6581, RATE);
            let mut patch = Patch::default();
            patch.modulation = Modulation { vibrato_rate: 7, vibrato_depth: 9, vibrato_delay: 1, sweep_rate: 9, sweep_depth: 8, arp: Arp::MajorOctave, arp_speed: 1 };
            instrument.set_patch(&patch);
            instrument.note_on(50);
            let mut out = vec![0.0; 20_000];
            let mut position = 0;
            while position < out.len() {
                let end = (position + block).min(out.len());
                if position <= 9_000 && end > 9_000 && position != 9_000 {
                    // Keep the bend on the same sample in every run.
                    instrument.render(&mut out[position..9_000]);
                    position = 9_000;
                    continue;
                }
                if position == 9_000 {
                    instrument.set_pitch_bend(3000);
                }
                instrument.render(&mut out[position..end]);
                position = end;
            }
            out
        };
        let reference = run(20_000);
        assert!(peak(&reference) > 0.05);
        for block in [1, 13, 64, 959, 960, 961] {
            assert!(run(block) == reference, "block {block}");
        }
    }

    fn program(wave: &[(u8, u8)], pulse: PulseProgram, pitch: PitchProgram) -> Program {
        let mut steps = [(0, 0); PROGRAM_WAVE_STEPS];
        steps[..wave.len()].copy_from_slice(wave);
        Program { wave: steps, wave_len: wave.len() as u8, wave_loop: None, pulse, pitch, speed: PROGRAM_SPEED_ONE, gate_ticks: 0, cut: None, envelope: [(0, 0); PROGRAM_ENVELOPE_STEPS], envelope_len: 0, cutoff: [0; PROGRAM_CUTOFF_STEPS], cutoff_len: 0, cutoff_loop: None, chords: [ChordTable::NONE; PROGRAM_CHORDS], chords_len: 0 }
    }

    fn table(steps: &[PitchStep], end: TableEnd) -> PitchProgram {
        let mut all = [PitchStep::Offset(0); PROGRAM_PITCH_STEPS];
        all[..steps.len()].copy_from_slice(steps);
        PitchProgram::Table { steps: all, len: steps.len() as u8, end }
    }

    #[test]
    fn program_pitch_table_steps_then_holds_loops_or_slides() {
        let freqs = |pitch: PitchProgram, ticks: std::ops::Range<u32>| -> Vec<u16> {
            let patch = with_program(program(&[(0x41, 1)], PulseProgram::Knob, pitch));
            // The first step sounds for the note-on's part of a tick and one whole one.
            assert_eq!(registers_after(&patch, 0, 0), registers_after(&patch, 1, 0));
            ticks.map(|tick| freq_of(&registers_after(&patch, tick + 1, 0))).collect()
        };
        let note = freq_register;
        // A step a tick, one of them a register value whatever the note, then held.
        let held = table(&[PitchStep::Offset(0), PitchStep::Register(0x1234), PitchStep::Offset(-256), PitchStep::Offset(512)], TableEnd::Hold);
        assert_eq!(freqs(held, 0..6), [note(69), 0x1234, note(68), note(71), note(71), note(71)]);
        // Back to the second step after the last.
        let looped = table(&[PitchStep::Offset(0), PitchStep::Offset(256), PitchStep::Offset(512)], TableEnd::Loop(1));
        assert_eq!(freqs(looped, 0..7), [note(69), note(70), note(71), note(70), note(71), note(70), note(71)]);
        // Five off the register a tick for two ticks, then it stays.
        let slid = table(&[PitchStep::Offset(0)], TableEnd::Slide { step: -5, ticks: 2 });
        assert_eq!(freqs(slid, 0..5), [note(69), note(69) - 5, note(69) - 10, note(69) - 10, note(69) - 10]);
        // For as long as the note is held, wrapping.
        let falling = table(&[PitchStep::Register(8)], TableEnd::Slide { step: -5, ticks: 0 });
        assert_eq!(freqs(falling, 0..4), [8, 3, 0xFFFE, 0xFFF9]);
        // Bend moves a step that follows the note, not one that is a register value.
        let patch = with_program(program(&[(0x41, 1)], PulseProgram::Knob, held));
        assert_ne!(freq_of(&registers_after(&patch, 0, 8191)), note(69));
        assert_eq!(freq_of(&registers_after(&patch, 2, 8191)), 0x1234);
    }

    #[test]
    fn a_tied_note_moves_the_pitch_and_writes_no_gate() {
        let vibrato = program(&[(0x81, 1), (0x41, 1)], PulseProgram::Sweep { start: 0x100, delta: 16 }, PitchProgram::Vibrato { depth: 64, period: 16 });
        let mut instrument = Instrument::new(ChipModel::Mos8580, RATE);
        instrument.set_patch(&with_program(vibrato));
        instrument.note_on(60);
        render(&mut instrument, (5 * RATE / TICKS_PER_SECOND) as usize + 1);
        let before = instrument.targets();
        instrument.note_on_tied(64, 60);
        // Same voice, gate still set, waveform and pulse where they were; the pitch four
        // semitones up with the vibrato where it was.
        let after = instrument.targets();
        assert_eq!((after[4], width_of(&after), &after[7..]), (before[4], width_of(&before), &before[7..]));
        assert_eq!(freq_of(&after), freq_register_fine(64 * 256 + vibrato.pitch(4)));
        // Nothing but the two frequency bytes is written: no gate-off, no restart.
        instrument.flush();
        let written: Vec<usize> = (0..REGS).filter(|&reg| before[reg] != after[reg]).collect();
        assert!(written.iter().all(|&reg| reg < 2), "{written:?}");
        assert!(!instrument.voices[0].retrigger && instrument.voices[0].age == 5);
        // The note it was tied from is no longer held: its note-off does nothing.
        instrument.note_off(60);
        assert!(instrument.voices[0].held);
        instrument.note_off(64);
        assert!(!instrument.voices[0].held);
        // With nothing to tie to, it is a note-on.
        instrument.note_on_tied(67, 60);
        assert!(instrument.voices.iter().any(|voice| voice.held && voice.note == 67 && voice.retrigger));
    }

    #[test]
    fn a_note_tied_on_during_a_slide_ends_it() {
        let slide = program(&[(0x41, 1)], PulseProgram::Knob, table(&[PitchStep::Offset(0)], TableEnd::Slide { step: 5, ticks: 0 }));
        let mut instrument = Instrument::new(ChipModel::Mos8580, RATE);
        instrument.set_patch(&with_program(slide));
        instrument.note_on(60);
        render(&mut instrument, (3 * RATE / TICKS_PER_SECOND) as usize + 1);
        assert_eq!(freq_of(&instrument.targets()), freq_register(60) + 10);
        instrument.note_on_tied(62, 60);
        assert_eq!(freq_of(&instrument.targets()), freq_register(62));
        render(&mut instrument, (3 * RATE / TICKS_PER_SECOND) as usize);
        assert_eq!(freq_of(&instrument.targets()), freq_register(62));
        // A new note slides again.
        instrument.note_off(62);
        instrument.note_on(60);
        render(&mut instrument, (2 * RATE / TICKS_PER_SECOND) as usize + 1);
        assert_eq!(freq_of(&instrument.targets()), freq_register(60) + 5);
    }

    #[test]
    fn program_speed_shortens_the_tick() {
        let steps: Vec<PitchStep> = (0..12).map(|semitone| PitchStep::Offset(semitone * 256)).collect();
        let mut fast = program(&[(0x41, 1)], PulseProgram::Sweep { start: 0x100, delta: 16 }, table(&steps, TableEnd::Hold));
        // Twice as fast: after two ticks' time four have passed and the program is
        // three steps in, and the steps between were played, not skipped.
        fast.speed = 2 * PROGRAM_SPEED_ONE;
        let regs = registers_after(&with_program(fast), 2, 0);
        assert_eq!((freq_of(&regs), width_of(&regs)), (freq_register(72), 0x100 + 3 * 16));
        let mut instrument = Instrument::new(ChipModel::Mos8580, RATE);
        instrument.set_patch(&with_program(fast));
        instrument.note_on(69);
        // A tick is taken by the render that starts on it: look one sample past each.
        render(&mut instrument, 1);
        let mut seen = Vec::new();
        for _ in 0..4 {
            seen.push(freq_of(&instrument.targets()));
            render(&mut instrument, (RATE / TICKS_PER_SECOND / 2) as usize);
        }
        assert_eq!(seen, [freq_register(69), freq_register(69), freq_register(70), freq_register(71)]);
        // The release is as long in time as it was: twice the ticks.
        instrument.note_off(69);
        assert_eq!(instrument.voices[0].release_left, 2 * release_ticks(Patch::default().voices[0].release));
    }

    fn with_program(program: Program) -> Patch {
        Patch { program: Some(program), ..Patch::default() }
    }

    fn width_of(regs: &[u8; REGS]) -> u16 {
        regs[2] as u16 | (regs[3] as u16) << 8
    }

    #[test]
    fn a_note_starts_with_a_noise_register_that_can_sound() {
        fn rms(samples: &[f32]) -> f32 {
            (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
        }
        let mut noise = Patch::default();
        for voice in &mut noise.voices {
            (voice.waveform, voice.attack, voice.sustain) = (Waveform::Noise, 0, 15);
        }
        // Noise with pulse for two ticks, then pulse: it empties the 8580's noise register.
        let mut drum = with_program(program(&[(0xC1, 2), (0x41, 1)], PulseProgram::Fixed(0x800), PitchProgram::Steady));
        drum.voices = noise.voices;
        let note = |instrument: &mut Instrument, key: u8| {
            instrument.note_on(key);
            let heard = rms(&render(instrument, 9_600)[2_400..]);
            instrument.note_off(key);
            render(instrument, 4_800);
            heard
        };
        for tight in [false, true] {
            for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
                let mut fresh = Instrument::new(model, RATE);
                fresh.set_tight(tight);
                fresh.set_patch(&noise);
                let clean: Vec<f32> = [60, 64, 67, 72].iter().map(|&key| note(&mut fresh, key)).collect();

                let mut instrument = Instrument::new(model, RATE);
                instrument.set_tight(tight);
                instrument.set_patch(&drum);
                for key in [60, 64, 67] {
                    note(&mut instrument, key);
                }
                instrument.set_patch(&noise);
                let after: Vec<f32> = [60, 64, 67, 72].iter().map(|&key| note(&mut instrument, key)).collect();
                for (a, b) in clean.iter().zip(&after) {
                    assert!(*a > 0.02 && (a / b).max(b / a) < 1.25, "{model:?} tight {tight}: {clean:?} {after:?}");
                }
                // The test bit was needed on the 8580 alone, and is gone again.
                let chip = &instrument.chips[instrument.active];
                // A voice that has had no note since stays marked, and is filled when it gets one.
                assert!(model == ChipModel::Mos6581 || chip.emptied.contains(&false));
                assert!((0..VOICES).all(|voice| chip.written[voice * 7 + 4] as u8 & CTRL_TEST == 0));
            }
        }
        // A patch that never selects noise with pulse is not touched: no voice is marked.
        let mut plain = Instrument::new(ChipModel::Mos8580, RATE);
        plain.set_patch(&noise);
        note(&mut plain, 60);
        assert_eq!(plain.chips[plain.active].emptied, [false; VOICES]);
    }

    #[test]
    fn program_wave_steps_replace_the_waveform_knob() {
        // Noise for the note-on tick and one more, pulse for two, then triangle for good.
        let patch = with_program(program(&[(0x81, 1), (0x41, 2), (0x11, 1)], PulseProgram::Knob, PitchProgram::Steady));
        let control: Vec<u8> = (0..8).map(|tick| registers_after(&patch, tick, 0)[4]).collect();
        // Gate and test bits in the program are ignored; the gate is the held note's.
        assert_eq!(control, [0x81, 0x81, 0x41, 0x41, 0x11, 0x11, 0x11, 0x11]);
        // The other voices are silent but carry the program's first step, without a gate.
        assert_eq!(registers_after(&patch, 0, 0)[7 + 4], 0x80);
        // Going back to the second step after the last has had its ticks.
        let mut looped = program(&[(0x41, 1), (0x81, 1), (0x41, 2)], PulseProgram::Knob, PitchProgram::Steady);
        looped.wave_loop = Some(1);
        let control: Vec<u8> = (0..9).map(|tick| registers_after(&with_program(looped), tick, 0)[4]).collect();
        assert_eq!(control, [0x41, 0x41, 0x81, 0x41, 0x41, 0x81, 0x41, 0x41, 0x81]);
        // A step there is none of holds the last.
        looped.wave_loop = Some(3);
        assert_eq!(registers_after(&with_program(looped), 8, 0)[4], 0x41);
        // A program with no steps declared still has its first.
        let mut empty = program(&[(0x21, 3)], PulseProgram::Knob, PitchProgram::Steady);
        empty.wave_len = 0;
        assert_eq!(registers_after(&with_program(empty), 5, 0)[4], 0x21);
    }

    #[test]
    fn a_programs_waveform_pulse_and_pitch_step_together() {
        // A snare: noise, a tone for one tick, noise again, each at its own pitch.
        let pitch = table(&[PitchStep::Offset(40 * 256), PitchStep::Offset(0), PitchStep::Offset(36 * 256), PitchStep::Offset(34 * 256)], TableEnd::Hold);
        let mut snare = program(&[(0x81, 1), (0x41, 1), (0x81, 2)], PulseProgram::Sweep { start: 0x100, delta: 16 }, pitch);
        snare.gate_ticks = 2;
        let patch = with_program(snare);
        let steps: Vec<(u8, u16, u16)> = (0..5).map(|tick| registers_after(&patch, tick, 0)).map(|regs| (regs[4], freq_of(&regs), width_of(&regs))).collect();
        let note = freq_register;
        assert_eq!(steps, [(0x81, note(109), 0x100), (0x81, note(109), 0x100), (0x41, note(69), 0x110), (0x80, note(105), 0x120), (0x80, note(103), 0x130)]);
    }

    #[test]
    fn program_pulse_width_is_fixed_swept_or_swung() {
        let wave = [(0x41, 1)];
        let widths = |pulse: PulseProgram, ticks: std::ops::Range<u32>| -> Vec<u16> {
            let patch = with_program(program(&wave, pulse, PitchProgram::Steady));
            ticks.map(|tick| width_of(&registers_after(&patch, tick + 1, 0))).collect()
        };
        assert_eq!(widths(PulseProgram::Knob, 0..2), [2048, 2048]);
        assert_eq!(widths(PulseProgram::Fixed(0x123), 0..2), [0x123, 0x123]);
        assert_eq!(widths(PulseProgram::Sweep { start: 1000, delta: 100 }, 0..4), [1000, 1100, 1200, 1300]);
        // A sweep stops at the end of the register's range, in either direction.
        assert_eq!(widths(PulseProgram::Sweep { start: 3900, delta: 100 }, 1..4), [4000, 4095, 4095]);
        assert_eq!(widths(PulseProgram::Sweep { start: 150, delta: -100 }, 1..4), [50, 0, 0]);
        // Or goes on from the other end, however long the note is.
        assert_eq!(widths(PulseProgram::Wrap { start: 4000, delta: 100 }, 0..3), [4000, 4, 104]);
        assert_eq!(widths(PulseProgram::Wrap { start: 50, delta: -100 }, 0..3), [50, 4046, 3946]);
        let wrap = program(&[(0x41, 1)], PulseProgram::Wrap { start: 0, delta: 1 }, PitchProgram::Steady);
        assert_eq!([40_959, 40_960, u32::MAX].map(|tick| wrap.width(tick)), [Some(4095), Some(0), Some(4095)]);
        assert_eq!(widths(PulseProgram::Swing { low: 1000, high: 1300, delta: 100 }, 0..8), [1000, 1100, 1200, 1300, 1200, 1100, 1000, 1100]);
        // A step that does not divide the range stops at each end.
        assert_eq!(widths(PulseProgram::Swing { low: 1000, high: 1250, delta: 100 }, 0..7), [1000, 1100, 1200, 1250, 1150, 1050, 1000]);
        // A swing with nowhere to go stays put.
        assert_eq!(widths(PulseProgram::Swing { low: 900, high: 900, delta: 10 }, 0..2), [900, 900]);
        assert_eq!(widths(PulseProgram::Swing { low: 900, high: 1000, delta: 0 }, 0..2), [900, 900]);
    }

    #[test]
    fn program_pitch_arpeggiates_falls_or_wobbles() {
        let wave = [(0x41, 1)];
        let freqs = |pitch: PitchProgram, ticks: std::ops::Range<u32>| -> Vec<u16> {
            let patch = with_program(program(&wave, PulseProgram::Knob, pitch));
            // The first step sounds for the note-on's part of a tick and one whole one.
            assert_eq!(registers_after(&patch, 0, 0), registers_after(&patch, 1, 0));
            ticks.map(|tick| freq_of(&registers_after(&patch, tick + 1, 0))).collect()
        };
        let note = freq_register;
        assert_eq!(freqs(PitchProgram::Steady, 0..2), [note(69), note(69)]);

        let mut offsets = [0; PROGRAM_ARP_STEPS];
        offsets[..3].copy_from_slice(&[0, 12, 7]);
        let arp = PitchProgram::Arp { offsets, len: 3, ticks_per_step: 2 };
        assert_eq!(freqs(arp, 0..8), [note(69), note(69), note(81), note(81), note(76), note(76), note(69), note(69)]);

        // A drum: an octave up, down four semitones a tick, then the note itself.
        let fall = PitchProgram::Fall { from: 12 * 256, per_tick: 4 * 256 };
        assert_eq!(freqs(fall, 0..6), [note(81), note(77), note(73), note(69), note(69), note(69)]);

        // One semitone each way over 8 ticks: centre, up, centre, down.
        // A count of 0 1 2 1 0 -1, hidden for two ticks, times a size that grows by 160
        // register steps a tick until the fourth.
        let swell = PitchProgram::Swell { delay: 2, low: -1, high: 2, start: 1, depth: 0, growth: 160 * 16, ticks: 4 };
        let base = note(69) as i32;
        assert_eq!(freqs(swell, 0..8).iter().map(|&freq| freq as i32 - base).collect::<Vec<i32>>(), [0, 0, 640, 480, 0, -640, 0, 640]);
        // Held for hours it stays on the chip's range.
        let held = program(&[(0x21, 1)], PulseProgram::Knob, PitchProgram::Swell { delay: 0, low: -128, high: 127, start: 255, depth: i16::MAX, growth: i16::MAX, ticks: 0 });
        assert!([1, 1 << 20, u32::MAX].iter().all(|&age| [0, 0xFFFF].contains(&held.freq(69 * 256, age, true, 0))));
        let wobble = freqs(PitchProgram::Vibrato { depth: 256, period: 8 }, 0..8);
        assert_eq!(wobble[0], note(69));
        assert_eq!(wobble[4], note(69));
        assert!(wobble[2] > freq_register_fine(69 * 256 + 240) && wobble[2] <= note(70), "{}", wobble[2]);
        assert!(wobble[6] < freq_register_fine(69 * 256 - 240) && wobble[6] >= note(68), "{}", wobble[6]);
        assert!(wobble[1] > note(69) && wobble[1] < wobble[2]);
    }

    #[test]
    fn a_program_replaces_the_modulation_knobs_but_not_tune_bend_or_envelope() {
        let mut patch = with_program(program(&[(0x21, 1)], PulseProgram::Fixed(700), PitchProgram::Steady));
        patch.modulation = Modulation { vibrato_rate: 15, vibrato_depth: 15, vibrato_delay: 0, sweep_rate: 15, sweep_depth: 15, arp: Arp::Major, arp_speed: 1 };
        patch.voices[0].tune = 12;
        patch.voices[0].waveform = Waveform::Noise;
        patch.voices[0].attack = 3;
        patch.voices[0].decay = 4;
        patch.voices[0].sustain = 5;
        patch.voices[0].release = 6;
        for tick in 0..6 {
            let regs = registers_after(&patch, tick, 0);
            assert_eq!(freq_of(&regs), freq_register(81), "tick {tick}");
            assert_eq!(width_of(&regs), 700, "tick {tick}");
            assert_eq!(regs[4], 0x21, "tick {tick}");
            assert_eq!((regs[5], regs[6]), (0x34, 0x56));
        }
        assert_eq!(freq_of(&registers_after(&patch, 0, -8192)), freq_register(79));
        // Filter routing still follows each voice.
        patch.low_pass = true;
        patch.voices[1].filtered = false;
        assert_eq!(registers_after(&patch, 0, 0)[0x17] & 0x0F, 0x05);
    }

    #[test]
    fn a_program_can_clear_the_gate_itself_and_cut_the_envelope_at_the_note_off() {
        let mut drum = program(&[(0x41, 1), (0x81, 2), (0x41, 1)], PulseProgram::Knob, PitchProgram::Steady);
        drum.gate_ticks = 1;
        drum.cut = Some((0, 0x0000));
        let per_tick = (RATE / TICKS_PER_SECOND) as usize;
        let mut instrument = Instrument::new(ChipModel::Mos8580, RATE);
        instrument.set_patch(&with_program(drum));
        instrument.note_on(60);
        render(&mut instrument, 1);
        assert_eq!(instrument.targets()[4], 0x41, "gated on the first tick");
        // Still held, two ticks on: the noise step, and the gate is the program's.
        render(&mut instrument, 2 * per_tick);
        assert_eq!(instrument.targets()[4], 0x80);
        assert_ne!(instrument.targets()[6] & 0x0F, 0, "the patch's release until the note-off");
        instrument.note_off(60);
        assert_eq!((instrument.targets()[5], instrument.targets()[6]), (0, 0), "the cut is the envelope from the note-off");
    }

    fn cutoff_of(regs: &[u8; REGS]) -> u16 {
        (regs[0x16] as u16) << 3 | (regs[0x15] & 7) as u16
    }

    #[test]
    fn a_program_writes_the_envelope_again_under_the_gate() {
        let mut drum = program(&[(0x41, 1)], PulseProgram::Knob, PitchProgram::Steady);
        (drum.envelope[0], drum.envelope[1], drum.envelope_len) = ((2, 0x08F6), (5, 0x00A9), 2);
        let mut patch = with_program(drum);
        (patch.voices[0].attack, patch.voices[0].decay, patch.voices[0].sustain, patch.voices[0].release) = (1, 2, 3, 4);
        let envelope = |ticks: u32| { let regs = registers_after(&patch, ticks, 0); (regs[5], regs[6]) };
        assert_eq!(envelope(0), (0x12, 0x34));
        // The first tick counts as the wave steps' first does: step 2 is three ticks in.
        assert_eq!(envelope(2), (0x12, 0x34));
        assert_eq!(envelope(3), (0x08, 0xF6));
        assert_eq!(envelope(5), (0x08, 0xF6));
        assert_eq!(envelope(6), (0x00, 0xA9));
        assert_eq!(envelope(40), (0x00, 0xA9));

        // Released, the note keeps the envelope it had reached, with that one's release.
        let mut instrument = Instrument::new(ChipModel::Mos8580, 48_000);
        instrument.set_patch(&patch);
        instrument.note_on(60);
        let tick = instrument.tick_samples() as usize;
        render(&mut instrument, 4 * tick + tick / 2);
        instrument.note_off(60);
        assert_eq!(instrument.voices[0].release_left, release_ticks(6));
        render(&mut instrument, 4 * tick);
        let regs = instrument.registers();
        assert_eq!((regs[5], regs[6]), (0x08, 0xF6));
    }

    #[test]
    fn a_programs_cutoff_table_follows_the_note_started_last() {
        let mut sweep = program(&[(0x41, 1)], PulseProgram::Knob, PitchProgram::Steady);
        sweep.cutoff[..4].copy_from_slice(&[1200, 1100, 1000, 900]);
        sweep.cutoff_len = 4;
        let mut patch = with_program(sweep);
        patch.cutoff = 300;
        let at = |patch: &Patch, ticks: u32| cutoff_of(&registers_after(patch, ticks, 0));
        assert_eq!([0, 1, 2, 3, 4, 9].map(|ticks| at(&patch, ticks)), [1200, 1200, 1100, 1000, 900, 900]);
        patch.program.as_mut().unwrap().cutoff_loop = Some(2);
        assert_eq!([4, 5, 6, 7].map(|ticks| at(&patch, ticks)), [900, 1000, 900, 1000]);
        // No table: the knob. No note yet: the knob.
        patch.program.as_mut().unwrap().cutoff_len = 0;
        assert_eq!(at(&patch, 3), 300);
        patch.program.as_mut().unwrap().cutoff_len = 4;
        let mut instrument = Instrument::new(ChipModel::Mos8580, 48_000);
        instrument.set_patch(&patch);
        assert_eq!(cutoff_of(&instrument.targets()), 300);
        // A second note starts the table again, and the first no longer moves it.
        let tick = instrument.tick_samples() as usize;
        instrument.note_on(60);
        render(&mut instrument, 3 * tick + tick / 2);
        instrument.note_on(64);
        render(&mut instrument, tick / 4);
        assert_eq!(cutoff_of(&instrument.targets()), 1200);
    }

    #[test]
    fn a_note_plays_the_chord_it_names() {
        let major = table(&[PitchStep::Offset(0), PitchStep::Offset(4 * 256), PitchStep::Offset(7 * 256)], TableEnd::Loop(0));
        let mut arp = program(&[(0x41, 1)], PulseProgram::Knob, major);
        arp.chords[0] = ChordTable { len: 3, end: TableEnd::Loop(0), ..ChordTable::NONE };
        arp.chords[0].steps[..3].copy_from_slice(&[PitchStep::Offset(0), PitchStep::Offset(3 * 256), PitchStep::Offset(7 * 256)]);
        arp.chords_len = 1;
        let patch = with_program(arp);
        let heard = |chord: u8| {
            let mut instrument = Instrument::new(ChipModel::Mos8580, 48_000);
            instrument.set_patch(&patch);
            instrument.note_on_chord(60, chord);
            let tick = instrument.tick_samples() as usize;
            render(&mut instrument, tick + tick / 2);
            let mut seen = Vec::new();
            for _ in 0..4 {
                seen.push(freq_of(&instrument.targets()));
                render(&mut instrument, tick);
            }
            seen
        };
        let at = |semitones: i32| freq_register(60 + semitones);
        assert_eq!(heard(0), [at(0), at(4), at(7), at(0)]);
        assert_eq!(heard(1), [at(0), at(3), at(7), at(0)]);
        // A chord the program has not is the first.
        assert_eq!(heard(2), heard(0));
        assert_eq!(heard(255), heard(0));
    }

    #[test]
    fn a_pitch_step_in_register_units_is_the_same_at_every_note() {
        let wobble = table(&[PitchStep::Units(0), PitchStep::Units(12), PitchStep::Units(-12)], TableEnd::Loop(0));
        let patch = with_program(program(&[(0x41, 1)], PulseProgram::Knob, wobble));
        for note in [36u8, 60, 84] {
            let mut instrument = Instrument::new(ChipModel::Mos8580, 48_000);
            instrument.set_patch(&patch);
            instrument.note_on(note);
            let tick = instrument.tick_samples() as usize;
            let own = freq_register(note as i32) as i32;
            let mut seen = Vec::new();
            render(&mut instrument, tick + tick / 2);
            for _ in 0..3 {
                seen.push(freq_of(&instrument.targets()) as i32 - own);
                render(&mut instrument, tick);
            }
            assert_eq!(seen, [0, 12, -12], "note {note}");
        }
    }

    #[test]
    fn a_program_runs_on_after_the_note_is_released() {
        let mut offsets = [0; PROGRAM_ARP_STEPS];
        offsets[..2].copy_from_slice(&[0, 12]);
        let patch = with_program(program(
            &[(0x41, 1), (0x11, 1)],
            PulseProgram::Sweep { start: 1000, delta: 100 },
            PitchProgram::Arp { offsets, len: 2, ticks_per_step: 2 },
        ));
        let per_tick = (RATE / TICKS_PER_SECOND) as usize;
        let mut instrument = Instrument::new(ChipModel::Mos8580, RATE);
        instrument.set_patch(&patch);
        instrument.note_on(69);
        // Two steps in: the arpeggio is on its upper note.
        render(&mut instrument, 3 * per_tick + 1);
        let held = instrument.targets();
        assert_eq!((freq_of(&held), width_of(&held), held[4]), (freq_register(81), 1200, 0x11));
        instrument.note_off(69);
        // Three more ticks: the arpeggio is back on the lower note.
        render(&mut instrument, 3 * per_tick);
        let released = instrument.targets();
        assert_eq!(freq_of(&released), freq_register(69), "the pitch moves on");
        assert_eq!(width_of(&released), 1500, "the sweep runs on");
        assert_eq!(released[4], 0x10, "the wave step is held and the gate is down");
        // A new note starts the program again.
        instrument.note_on(69);
        assert_eq!(freq_of(&instrument.targets()), freq_register(69));
        assert_eq!(width_of(&instrument.targets()), 1000);
    }

    #[test]
    fn program_output_does_not_depend_on_block_size() {
        let mut offsets = [0; PROGRAM_ARP_STEPS];
        offsets[..3].copy_from_slice(&[0, 4, 7]);
        let patch = with_program(program(
            &[(0x81, 1), (0x41, 3), (0x21, 1)],
            PulseProgram::Swing { low: 600, high: 3400, delta: 170 },
            PitchProgram::Arp { offsets, len: 3, ticks_per_step: 1 },
        ));
        let run = |block: usize| {
            let mut instrument = Instrument::new(ChipModel::Mos6581, RATE);
            instrument.set_patch(&patch);
            let mut out = vec![0.0; 24_000];
            let mut position = 0;
            // Note on at 1000, off at 15 000, each on the same sample in every run.
            for (until, event) in [(1000, 1), (15_000, 2), (24_000, 0)] {
                while position < until {
                    let end = (position + block).min(until);
                    instrument.render(&mut out[position..end]);
                    position = end;
                }
                match event {
                    1 => instrument.note_on(52),
                    2 => instrument.note_off(52),
                    _ => {}
                }
            }
            out
        };
        let reference = run(24_000);
        assert!(peak(&reference) > 0.05);
        for block in [1, 13, 64, 959, 960, 961] {
            assert!(run(block) == reference, "block {block}");
        }
    }

    /// The envelope of voice 0, 2 ms after a note-on with the fastest attack. At that
    /// rate it has climbed most of the way; a start delayed by the counter wrap is at 0.
    fn envelope_soon_after_note_on(instrument: &mut Instrument, note: u8) -> u8 {
        instrument.note_on(note);
        render(instrument, RATE as usize / 500);
        instrument.envelope(0)
    }

    #[test]
    fn a_note_on_a_silent_voice_starts_at_once() {
        let mut patch = Patch::default();
        for voice in &mut patch.voices {
            voice.attack = 0;
            voice.release = 9; // 750 ms: a long idle period for the counter to be caught in
        }
        // Whatever moment the key is pressed at, before any note has been played.
        for wait in 0..40 {
            let mut instrument = Instrument::new(ChipModel::Mos6581, RATE);
            instrument.set_patch(&patch);
            render(&mut instrument, 2000 + wait * 53);
            assert_eq!(instrument.targets()[6] & 0x0F, 0, "an idle voice is parked");
            let level = envelope_soon_after_note_on(&mut instrument, 60);
            assert!(level > 100, "wait {wait}: envelope {level}");
            assert_eq!(instrument.targets()[6] & 0x0F, 9, "a held voice has the patch's release");
        }
        // And after a note has rung out.
        for wait in 0..10 {
            let mut instrument = Instrument::new(ChipModel::Mos8580, RATE);
            instrument.set_patch(&patch);
            assert!(envelope_soon_after_note_on(&mut instrument, 60) > 100);
            render(&mut instrument, 4800);
            instrument.note_off(60);
            render(&mut instrument, RATE as usize + wait * 211);
            assert_eq!(instrument.envelope(0), 0);
            let level = envelope_soon_after_note_on(&mut instrument, 62);
            assert!(level > 100, "wait {wait}: envelope {level}");
        }
    }

    #[test]
    fn parking_waits_for_the_release_to_finish() {
        let mut patch = Patch::default();
        patch.voices[0].release = 9; // 750 ms
        let mut instrument = Instrument::new(ChipModel::Mos8580, RATE);
        instrument.set_patch(&patch);
        instrument.note_on(60);
        render(&mut instrument, 9600);
        instrument.note_off(60);
        // Half way through the release it still sounds and still has its rate.
        render(&mut instrument, RATE as usize * 3 / 8);
        assert!(instrument.envelope(0) > 0);
        assert_eq!(instrument.targets()[6] & 0x0F, 9);
        // A slower rate set during the tail restarts the wait.
        patch.voices[0].release = 10; // 1.5 s
        instrument.set_patch(&patch);
        render(&mut instrument, RATE as usize);
        assert_eq!(instrument.targets()[6] & 0x0F, 10);
        render(&mut instrument, RATE as usize);
        assert_eq!(instrument.envelope(0), 0);
        assert_eq!(instrument.targets()[6] & 0x0F, 0);
        // A reset empties the envelope, so it parks at once.
        instrument.note_on(60);
        render(&mut instrument, 4800);
        instrument.reset();
        assert_eq!(instrument.targets()[6] & 0x0F, 0);
    }
    /// A patch whose voice 1 is a carrier, so voice 3 is its source.
    fn carrier_patch(ring: bool, sync: bool) -> Patch {
        let mut patch = Patch::default();
        patch.voices[0].ring = ring;
        patch.voices[0].sync = sync;
        patch
    }

    fn voice_freq(regs: &[u8; REGS], voice: usize) -> u16 {
        u16::from_le_bytes([regs[voice * 7], regs[voice * 7 + 1]])
    }

    #[test]
    fn ring_and_sync_are_control_bits_of_the_carrier() {
        for (ring, sync, bits) in [(false, false, 0), (true, false, CTRL_RING), (false, true, CTRL_SYNC), (true, true, CTRL_RING | CTRL_SYNC)] {
            let regs = registers_after(&carrier_patch(ring, sync), 0, 0);
            assert_eq!(regs[4], Waveform::Pulse.bits() | CTRL_GATE | bits);
            assert_eq!([regs[11], regs[18]], [Waveform::Pulse.bits(); 2], "the other voices");
        }
    }

    #[test]
    fn a_source_takes_no_note_and_is_never_gated() {
        let mut instrument = Instrument::new(ChipModel::Mos8580, RATE);
        assert_eq!(instrument.note_voices(), 3);
        for note in [60, 64, 67] {
            instrument.note_on(note);
        }
        render(&mut instrument, 64);
        // Turning the switch on takes the source's note from it.
        instrument.set_patch(&carrier_patch(false, true));
        assert_eq!([0, 1, 2].map(|i| instrument.takes_notes(i)), [true, true, false]);
        assert_eq!(instrument.note_voices(), 2);
        assert_eq!([0, 1, 2].map(|i| instrument.held_note(i)), [Some(60), Some(64), None]);
        render(&mut instrument, 64);
        assert_eq!(instrument.targets()[18] & CTRL_GATE, 0);
        // Steals go round the two that are left; a tie does not reach the source either.
        instrument.note_on(72);
        instrument.note_on(76);
        assert_eq!([0, 1, 2].map(|i| instrument.held_note(i)), [Some(72), Some(76), None]);
        instrument.note_on_tied(79, 67);
        assert_eq!(instrument.held_note(2), None);
        instrument.note_off(79);
        instrument.all_notes_off();
        render(&mut instrument, 64);
        assert_eq!(instrument.targets()[18] & CTRL_GATE, 0);
        // Off again, the voice is free for a note.
        instrument.set_patch(&Patch::default());
        for note in [60, 64, 67] {
            instrument.note_on(note);
        }
        assert_eq!(instrument.held_note(2), Some(67));
    }

    #[test]
    fn a_source_runs_at_its_carriers_note_plus_its_own_tune() {
        let mut patch = carrier_patch(true, false);
        patch.voices[2].tune = 7;
        patch.modulation = Modulation { arp: Arp::Octave, arp_speed: 1, vibrato_rate: 5, vibrato_depth: 9, ..Modulation::default() };
        for ticks in [0, 1, 2, 7] {
            for bend in [0, 5000] {
                let regs = registers_after(&patch, ticks, bend);
                // The same patch with the carrier tuned as the source is: the same pitch,
                // whatever moves it.
                let mut same = patch;
                same.voices[0].tune = 7;
                assert_eq!(voice_freq(&regs, 2), voice_freq(&registers_after(&same, ticks, bend), 0), "tick {ticks} bend {bend}");
            }
        }
        let regs = registers_after(&carrier_patch(true, false), 0, 0);
        assert_eq!((voice_freq(&regs, 0), voice_freq(&regs, 2)), (freq_register(69), freq_register(69)));
    }

    #[test]
    fn a_source_can_be_a_carrier_and_three_of_them_play_nothing() {
        // V1 listens to V3 and V3 to V2: V1 is the one voice left to play.
        let mut patch = carrier_patch(true, false);
        patch.voices[2].sync = true;
        patch.voices[1].tune = -5;
        let mut instrument = Instrument::new(ChipModel::Mos8580, RATE);
        instrument.set_patch(&patch);
        assert_eq!(instrument.note_voices(), 1);
        instrument.note_on(60);
        instrument.note_on(69);
        render(&mut instrument, 64);
        let regs = instrument.targets();
        assert_eq!([0, 1, 2].map(|i| instrument.held_note(i)), [Some(69), None, None]);
        // Both sources follow V1's note, V2 through V3.
        assert_eq!([0, 1, 2].map(|v| voice_freq(&regs, v)), [freq_register(69), freq_register(64), freq_register(69)]);
        assert_eq!([regs[4], regs[11], regs[18]].map(|control| control & !0xF0), [CTRL_GATE | CTRL_RING, 0, CTRL_SYNC]);

        patch.voices[1].ring = true;
        instrument.set_patch(&patch);
        assert_eq!(instrument.note_voices(), 0);
        instrument.note_on(60);
        instrument.note_on_tied(62, 60);
        instrument.note_off(60);
        render(&mut instrument, 4800);
        assert_eq!([0, 1, 2].map(|i| instrument.held_note(i)), [None; 3]);
    }

    #[test]
    fn a_carriers_pitch_sweeps_to_its_note_and_its_source_stays() {
        for (ring, sync) in [(true, false), (false, true)] {
            for from in [-24, -7, 12, 24] {
                let patch = Patch { pitch_sweep: from, pitch_sweep_ticks: 10, ..carrier_patch(ring, sync) };
                let at = |ticks| registers_after(&patch, ticks, 0);
                assert_eq!(voice_freq(&at(0), 0), freq_register(69 + from as i32));
                assert_eq!(voice_freq(&at(1), 0), freq_register(69 + from as i32), "the note-on's part of a tick is not counted");
                assert_eq!(voice_freq(&at(6), 0), freq_register_fine(69 * 256 + from as i32 * 128));
                for ticks in [11, 12, 400] {
                    assert_eq!(voice_freq(&at(ticks), 0), freq_register(69));
                }
                for ticks in [0, 6, 11] {
                    assert_eq!(voice_freq(&at(ticks), 2), freq_register(69), "the source");
                }
            }
        }
        // Not without a carrier, not without a time, and not past the range.
        let plain = Patch { pitch_sweep: 12, pitch_sweep_ticks: 10, ..Patch::default() };
        assert_eq!(voice_freq(&registers_after(&plain, 0, 0), 0), freq_register(69));
        let timeless = Patch { pitch_sweep: 12, ..carrier_patch(true, false) };
        assert_eq!(voice_freq(&registers_after(&timeless, 0, 0), 0), freq_register(69));
        let wide = Patch { pitch_sweep: 127, pitch_sweep_ticks: 10, ..carrier_patch(true, false) };
        assert_eq!(voice_freq(&registers_after(&wide, 0, 0), 0), freq_register(69 + PITCH_SWEEP_MAX as i32));
    }

    #[test]
    fn a_program_ignores_the_ring_and_sync_switches_and_the_sweep() {
        let plain = with_program(program(&[(0x81, 1), (0x15, 2)], PulseProgram::Fixed(0x300), PitchProgram::Steady));
        let mut switched = Patch { pitch_sweep: 12, pitch_sweep_ticks: 10, ..plain };
        for voice in &mut switched.voices {
            (voice.ring, voice.sync) = (true, true);
        }
        for ticks in [0, 1, 5] {
            assert_eq!(registers_after(&switched, ticks, 0), registers_after(&plain, ticks, 0));
        }
    }

    #[test]
    fn a_source_is_silent_on_both_chips() {
        for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
            for waveform in [Waveform::Triangle, Waveform::Saw, Waveform::Pulse, Waveform::Noise] {
                // Its oscillator runs and its gate never rises: nothing is heard of it.
                let mut patch = carrier_patch(true, true);
                patch.voices[0].waveform = Waveform::Triangle;
                patch.voices[2].waveform = waveform;
                let mut instrument = Instrument::new(model, RATE);
                instrument.set_patch(&patch);
                assert!(peak(&render(&mut instrument, 24_000)) < 1e-4, "{model:?} {waveform:?} with no note");

                // Nor under its carrier's note: another waveform on it, and the widest
                // envelope, change nothing in the sound.
                instrument.note_on(57);
                let heard = render(&mut instrument, 24_000);
                assert!(peak(&heard) > 0.02, "{model:?} {waveform:?} carrier");
                let mut other = patch;
                other.voices[2] = VoicePatch { waveform: Waveform::Triangle, sustain: 15, release: 15, attack: 0, ..patch.voices[2] };
                let mut again = Instrument::new(model, RATE);
                again.set_patch(&other);
                render(&mut again, 24_000);
                again.note_on(57);
                let difference: Vec<f32> = render(&mut again, 24_000).iter().zip(&heard).map(|(a, b)| a - b).collect();
                assert!(peak(&difference) < 1e-4, "{model:?} {waveform:?} differs by {}", peak(&difference));
            }
        }
    }

    #[test]
    fn carrier_output_does_not_depend_on_block_size() {
        let scripted = |block: usize| {
            let mut instrument = Instrument::new(ChipModel::Mos6581, RATE);
            let mut patch = Patch { pitch_sweep: -12, pitch_sweep_ticks: 8, ..carrier_patch(false, true) };
            patch.voices[2].tune = -12;
            instrument.set_patch(&patch);
            instrument.note_on(57);
            let mut out = vec![0.0; 12_000];
            for part in out.chunks_mut(block) {
                instrument.render(part);
            }
            out
        };
        let reference = scripted(12_000);
        assert!(peak(&reference) > 0.02);
        for block in [7, 64, 333] {
            assert!(scripted(block) == reference, "block {block}");
        }
    }
    /// One voice takes the notes (the other two are sources), attack 0, a slow decay.
    fn one_voice(release: u8) -> Patch {
        let mut patch = Patch::default();
        (patch.voices[0].ring, patch.voices[2].ring) = (true, true);
        (patch.voices[0].attack, patch.voices[0].decay, patch.voices[0].sustain, patch.voices[0].release) = (0, 9, 8, release);
        patch
    }

    fn tight(model: ChipModel, patch: &Patch) -> Instrument {
        let mut instrument = Instrument::new(model, RATE);
        instrument.set_tight(true);
        instrument.set_patch(patch);
        instrument
    }

    fn gate_is_up(instrument: &Instrument) -> bool {
        let control = instrument.chips[instrument.active].written[4];
        control != UNKNOWN && control as u8 & CTRL_GATE != 0
    }

    /// Renders `samples`, and says after how many the envelope of voice 0 first moved
    /// up (or down).
    fn moves_after(instrument: &mut Instrument, samples: usize, up: bool) -> Option<usize> {
        let mut last = instrument.envelope(0);
        let mut found = None;
        for sample in 0..samples {
            render(instrument, 1);
            let now = instrument.envelope(0);
            if found.is_none() && now != last && (now > last) == up {
                found = Some(sample);
            }
            last = now;
        }
        found
    }

    const MS: usize = RATE as usize / 1000;

    #[test]
    fn sixteenths_start_and_end_on_time_when_tight() {
        for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
            for release in [4, 9, 12, 14, 15] {
                for length in [63 * MS, 125 * MS] {
                    let worst = |on: bool| {
                        let mut instrument = tight(model, &one_voice(release));
                        instrument.set_tight(on);
                        let (mut start, mut end) = (0, 0);
                        for step in 0..48u8 {
                            instrument.note_on(50 + step % 5);
                            // Not the same moment of the tick every time.
                            start = start.max(moves_after(&mut instrument, length + step as usize * 7, true).expect("the note is heard"));
                            instrument.note_off(50 + step % 5);
                            if length < 125 * MS {
                                end = end.max(moves_after(&mut instrument, 125 * MS - length, false).unwrap_or(0));
                            }
                        }
                        (start, end)
                    };
                    let (start, end) = worst(true);
                    assert!(start <= 12 * MS, "{model:?} release {release}: {start} samples late");
                    // The release's own first step comes a period after its start.
                    let own = rate_period(release) as usize * RATE as usize / PAL_CLOCK_HZ as usize;
                    assert!(end <= own + 2 * MS, "{model:?} release {release}: ends {end} samples late");
                    // The chip's own delay, with the switch off. Under release 15 the counter can
                    // be about to wrap anyway, so how late depends on the moment.
                    let loose = worst(false).0;
                    assert!(loose > 25 * MS || release == 15, "{model:?} release {release}, {length}: {loose}");
                }
            }
        }
    }

    #[test]
    fn a_note_soon_after_parking_is_on_time_when_tight() {
        for release in [6, 9, 12] {
            for wait in 0..40 {
                let mut instrument = tight(ChipModel::Mos8580, &one_voice(release));
                instrument.note_on(60);
                render(&mut instrument, 50 * MS);
                instrument.note_off(60);
                while instrument.voices[0].release_left > 0 || instrument.timing[0].late {
                    render(&mut instrument, 1);
                }
                render(&mut instrument, 1 + wait * MS);
                instrument.note_on(62);
                let late = moves_after(&mut instrument, 40 * MS, true);
                assert!(late.is_some_and(|late| late <= 12 * MS), "release {release}, {wait} ms after: {late:?}");
            }
        }
    }

    /// An instrument whose voice 0 sounds note 60 in the long release of 15, with the
    /// counter far up, and where the next note has to wait for more than 5 ms.
    fn about_to_wait() -> Instrument {
        let mut instrument = tight(ChipModel::Mos8580, &one_voice(15));
        instrument.note_on(60);
        render(&mut instrument, 60 * MS);
        instrument.note_off(60);
        for _ in 0..100 * MS {
            render(&mut instrument, 1);
            let counter = instrument.chips[instrument.active].runner.sid().envelope_rate_counter(0);
            if !gate_is_up(&instrument) && (20_000..25_000).contains(&counter) {
                return instrument;
            }
        }
        panic!("the counter never got there");
    }

    #[test]
    fn a_waiting_note_leaves_the_old_sound_alone() {
        let mut instrument = about_to_wait();
        let before = instrument.chips[instrument.active].written;
        instrument.note_on(72);
        render(&mut instrument, 4 * MS);
        let written = instrument.chips[instrument.active].written;
        assert!(matches!(instrument.timing[0].wait, Wait::Start(_)));
        // Pitch, width and control of the voice, and the pitch of both its sources.
        assert_eq!(written[0..5], before[0..5]);
        assert_eq!((&written[7..9], &written[14..16]), (&before[7..9], &before[14..16]));
        render(&mut instrument, 8 * MS);
        let note = freq_register(72);
        let pitch = |base: usize| instrument.chips[instrument.active].written[base] | instrument.chips[instrument.active].written[base + 1] << 8;
        assert_eq!([pitch(0), pitch(7), pitch(14)], [note; 3]);
        assert!(gate_is_up(&instrument));
    }

    #[test]
    fn a_note_shorter_than_its_wait_still_sounds_for_its_length() {
        for length in [1, MS, 3 * MS, 5 * MS, 30 * MS] {
            let mut instrument = about_to_wait();
            instrument.note_on(72);
            let mut gated = 0;
            for sample in 0..60 * MS {
                if sample == length {
                    instrument.note_off(72);
                    assert_eq!(instrument.held_note(0), None);
                }
                render(&mut instrument, 1);
                gated += gate_is_up(&instrument) as usize;
            }
            // A sample over where the gate falls within one, and what the end waits for
            // the counter: the attack and decay it is in are fast.
            assert!((length..=length + 2 * MS).contains(&gated), "{length} samples held: {gated}");
        }
    }

    #[test]
    fn what_drops_or_restarts_a_waiting_note() {
        let waits = |instrument: &Instrument| matches!(instrument.timing[0].wait, Wait::Start(_));
        let start = || {
            let mut instrument = about_to_wait();
            instrument.note_on(72);
            render(&mut instrument, MS);
            assert!(waits(&instrument));
            instrument
        };
        let sounds = |instrument: &mut Instrument| {
            (0..40 * MS).any(|_| {
                render(instrument, 1);
                gate_is_up(instrument)
            })
        };
        let mut dropped = [start(), start(), start()];
        dropped[0].reset();
        dropped[1].all_notes_off();
        // The voice becomes a source.
        let mut patch = one_voice(15);
        patch.voices[1].sync = true;
        dropped[2].set_patch(&patch);
        for (index, instrument) in dropped.iter_mut().enumerate() {
            assert!(!sounds(instrument), "{index}");
        }
        // A note taken over by another starts when it would have, as the other.
        let mut stolen = start();
        let wait = stolen.timing[0].wait;
        stolen.note_on(74);
        render(&mut stolen, 1);
        assert_eq!((stolen.timing[0].wait, stolen.held_note(0)), (wait, Some(74)));
        // Held, it starts on the other chip, or at once with the switch off.
        let mut moved = start();
        moved.set_model(ChipModel::Mos6581);
        assert!(moves_after(&mut moved, 13 * MS, true).is_some());
        let mut loose = start();
        loose.set_tight(false);
        render(&mut loose, 1);
        assert!(gate_is_up(&loose));
    }

    #[test]
    fn a_programs_own_gate_and_cut_keep_their_ticks_when_tight() {
        let mut drum = program(&[(0x41, 1), (0x81, 2), (0x41, 1)], PulseProgram::Knob, PitchProgram::Steady);
        drum.gate_ticks = 1;
        drum.cut = Some((2, 0x0000));
        let patch = Patch { program: Some(drum), ..Patch::default() };
        // On a silent voice nothing has to wait: the same writes with and without.
        let run = |on: bool| -> Vec<[u16; REGS]> {
            let mut instrument = tight(ChipModel::Mos8580, &patch);
            instrument.set_tight(on);
            render(&mut instrument, 100);
            instrument.note_on(60);
            (0..200 * MS)
                .map(|sample| {
                    if sample == 70 * MS {
                        instrument.note_off(60);
                    }
                    render(&mut instrument, 1);
                    instrument.chips[instrument.active].written
                })
                .collect()
        };
        assert!(run(true) == run(false));
    }

    #[test]
    fn tight_output_does_not_depend_on_block_size_and_keeps_to_the_write_bound() {
        let run = |block: usize| {
            let mut instrument = tight(ChipModel::Mos6581, &Patch::default());
            let mut patch = Patch::default();
            patch.modulation = Modulation { vibrato_rate: 5, vibrato_depth: 9, sweep_rate: 3, sweep_depth: 5, ..Modulation::default() };
            let mut out = Vec::new();
            for step in 0..120u32 {
                match step % 12 {
                    3 => {
                        for voice in &mut patch.voices {
                            (voice.attack, voice.decay, voice.release) = ((step % 5) as u8, (step % 11) as u8, (step % 16) as u8);
                        }
                        instrument.set_patch(&patch);
                    }
                    7 if step % 5 == 0 => instrument.reset(),
                    11 if step % 7 == 0 => instrument.set_model(if step % 2 == 0 { ChipModel::Mos6581 } else { ChipModel::Mos8580 }),
                    even if even % 2 == 0 => instrument.note_on(40 + (step * 7 % 12) as u8),
                    _ => instrument.note_off(40 + ((step - 1) * 7 % 12) as u8),
                }
                let mut part = vec![0.0; 300 + (step * 131 % 900) as usize];
                for piece in part.chunks_mut(block) {
                    instrument.render(piece);
                }
                out.extend(part);
            }
            out
        };
        let reference = run(usize::MAX);
        assert!(peak(&reference) > 0.05);
        for block in [1, 13, 64, 959] {
            assert!(run(block) == reference, "block {block}");
        }
        // Every voice waits after a reset, with every register changed.
        let mut instrument = tight(ChipModel::Mos6581, &Patch::default());
        let mut patch = one_voice(15);
        (patch.cutoff, patch.resonance, patch.high_pass) = (2047, 15, true);
        patch.voices[0].ring = false;
        patch.voices[2].ring = false;
        for pause in 0..60 {
            for note in [60, 64, 67] {
                instrument.note_on(note);
            }
            render(&mut instrument, 1 + pause * 97);
            instrument.set_patch(&patch);
            instrument.reset();
            for note in [61, 65, 68] {
                instrument.note_on(note);
            }
            assert!(instrument.flush() <= MAX_WRITES_PER_RENDER);
            render(&mut instrument, 500);
            instrument.all_notes_off();
        }
    }

    #[test]
    fn registers_are_what_the_patch_calls_for() {
        let mut patch = Patch { cutoff: 0x345, resonance: 9, low_pass: true, ..Patch::default() };
        for voice in &mut patch.voices {
            voice.filtered = false;
        }
        patch.voices[0] = VoicePatch { pulse_width: 0x0ABC, attack: 2, decay: 7, sustain: 9, release: 5, filtered: true, ..VoicePatch::default() };
        for on in [false, true] {
            let mut instrument = tight(ChipModel::Mos8580, &patch);
            instrument.set_tight(on);
            // Only the volume has been written, and nothing shows as the marker.
            let mut first = [0; REGS];
            first[0x18] = MASTER_VOLUME;
            assert_eq!(instrument.registers(), first);
            instrument.note_on(57);
            render(&mut instrument, 50 * MS);
            let regs = instrument.registers();
            let [low, high] = freq_register(57).to_le_bytes();
            assert_eq!(regs[0..7], [low, high, 0xBC, 0x0A, 0x41, 0x27, 0x95], "tight {on}");
            assert_eq!([regs[11], regs[18]], [0x40; 2], "the voices without a note");
            assert_eq!(regs[0x15..], [0x05, 0x68, 0x91, MODE_LP | MASTER_VOLUME]);
            instrument.note_off(57);
            render(&mut instrument, 50 * MS);
            assert_eq!(instrument.registers()[4], 0x40);
        }
    }

    #[test]
    fn registers_are_those_of_the_active_chip() {
        let mut patch = Patch::default();
        let mut instrument = Instrument::new(ChipModel::Mos6581, RATE);
        instrument.note_on(60);
        render(&mut instrument, 10 * MS);
        let old = instrument.registers();
        instrument.set_model(ChipModel::Mos8580);
        assert_eq!(instrument.registers(), [0; REGS], "nothing written since the switch");
        patch.voices[0].pulse_width = 0x0123;
        instrument.set_patch(&patch);
        render(&mut instrument, 10 * MS);
        let new = instrument.registers();
        assert_eq!(new, instrument.targets());
        assert_eq!((&old[2..4], &new[2..4]), (&[0x00, 0x08][..], &[0x23, 0x01][..]));
        assert_eq!(new[4] & CTRL_GATE, CTRL_GATE);
    }

    #[test]
    fn registers_show_the_old_note_until_a_waiting_one_starts() {
        let mut instrument = about_to_wait();
        let before = instrument.registers();
        instrument.note_on(72);
        let mut waited = 0;
        loop {
            render(&mut instrument, 1);
            let regs = instrument.registers();
            if regs[4] & CTRL_GATE != 0 {
                break;
            }
            assert_eq!(regs[0..5], before[0..5]);
            waited += 1;
            assert!(waited <= 12 * MS);
        }
        assert!(waited > 4 * MS, "{waited} samples");
        let regs = instrument.registers();
        assert_eq!(regs[0..2], freq_register(72).to_le_bytes());
        assert_eq!(regs[4..7], [before[4] | CTRL_GATE, 0x09, 0x8F]);
    }

    #[test]
    fn reading_the_registers_changes_no_sample() {
        for on in [false, true] {
            let run = |read: bool| {
                let mut instrument = tight(ChipModel::Mos6581, &Patch::default());
                instrument.set_tight(on);
                let mut out = Vec::new();
                for step in 0..60u8 {
                    match step % 6 {
                        5 if step % 4 == 1 => instrument.set_model(ChipModel::Mos8580),
                        5 => instrument.set_model(ChipModel::Mos6581),
                        even if even % 2 == 0 => instrument.note_on(50 + step % 7),
                        _ => instrument.note_off(50 + (step - 1) % 7),
                    }
                    for _ in 0..10 {
                        if read {
                            std::hint::black_box(instrument.registers());
                        }
                        out.extend(render(&mut instrument, 128));
                    }
                }
                out
            };
            let reference = run(false);
            assert!(peak(&reference) > 0.05);
            assert!(run(true) == reference, "tight {on}");
        }
    }
}
