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
//! A caller that wants a note or a setting to land on an exact sample must end one render
//! call there and start the next: changes take effect at the first sample of a render.
//!
//! A note on a silent voice starts at once (idle voices are parked, see
//! [Instrument::targets]). A note that retriggers or steals a voice that is still
//! sounding can start up to 33 ms late, as it does on the chip: this instrument has no
//! look-ahead for the hard restart the old players used.
//!
//! Note velocity is ignored: the chip has no per-voice level.

use sid_core::analog::OutputPath;
use sid_core::filter::{MODE_BP, MODE_HP, MODE_LP};
use sid_core::{SidRunner, PAL_CLOCK_HZ};

pub use sid_core::ChipModel;

pub const VOICES: usize = 3;

/// Upper bound on the register writes pending at once: a test-bit write per voice (reset),
/// a gate-off per voice (retrigger) and every register once. [Instrument::render] enqueues
/// at most this many before each stretch it clocks, and clocking a stretch consumes them.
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

/// Ticks after which a release at rate `nibble` has ended, with two ticks to spare.
/// Program ticks for every modulation tick under `patch`, in 1/256.
fn speed_of(patch: &Patch) -> u32 {
    match patch.program.as_ref().map(|program| program.speed as u32) {
        // No program, or a speed never set: one program tick a modulation tick.
        None | Some(0) => PROGRAM_SPEED_ONE as u32,
        Some(speed) => speed.clamp(PROGRAM_SPEED_ONE as u32 / 16, PROGRAM_SPEED_ONE as u32 * 16),
    }
}

fn release_ticks_at(nibble: u8, speed: u32) -> u32 {
    // Ticks are shorter under a faster program: the release takes more of them.
    ((release_ticks(nibble) as u64 * speed as u64).div_ceil(PROGRAM_SPEED_ONE as u64)).min(u32::MAX as u64) as u32
}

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
    /// 12-bit pulse width; 2048 is a square wave. Only audible with [Waveform::Pulse].
    pub pulse_width: u16,
    /// Envelope rates and level, each a 4-bit register nibble.
    pub attack: u8,
    pub decay: u8,
    pub sustain: u8,
    pub release: u8,
    /// Whether this voice goes through the filter when a filter output is selected.
    pub filtered: bool,
}

impl Default for VoicePatch {
    fn default() -> Self {
        VoicePatch { waveform: Waveform::Pulse, tune: 0, pulse_width: 2048, attack: 1, decay: 6, sustain: 10, release: 6, filtered: true }
    }
}

/// The most waveform steps and arpeggio notes a [Program] holds. Fixed, so a program is
/// plain data that can be handed to a real-time thread.
pub const PROGRAM_WAVE_STEPS: usize = 8;
pub const PROGRAM_ARP_STEPS: usize = 8;
/// The most steps a pitch table holds.
pub const PROGRAM_PITCH_STEPS: usize = 64;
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

/// What a [Program] does to the pulse width, per modulation tick.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum PulseProgram {
    /// Nothing: the width is [VoicePatch::pulse_width].
    #[default]
    Knob,
    Fixed(u16),
    /// From `start`, `delta` register steps a tick, stopping at either end of the range.
    Sweep { start: u16, delta: i16 },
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
}

/// A per-note register program: what the frame-driven players of the chip's own time did
/// to a voice from the moment a note started, 50 times a second. When a patch has one it
/// replaces the waveform knob, the pulse width (unless [PulseProgram::Knob]) and the
/// modulation section on every voice; envelope, tuning, filter and level stay the
/// patch's. It is a function of the ticks since the note began, so it keeps no state.
/// All of it runs on after the note is released, as a tune's player does.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Program {
    /// Control-register values (waveform, ring and sync bits; gate and test are ignored)
    /// and how many ticks each lasts. The first lasts one tick more, the tick of the
    /// note-on itself; the last of the first `wave_len` is held for the rest of the note.
    pub wave: [(u8, u8); PROGRAM_WAVE_STEPS],
    pub wave_len: u8,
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
}

/// The control-register bits a program may set: the four waveforms, ring and sync.
const PROGRAM_CTRL_MASK: u8 = 0xF6;

impl Program {
    /// The control bits `age` ticks into a note.
    fn control(&self, age: u32) -> u8 {
        let len = (self.wave_len as usize).clamp(1, PROGRAM_WAVE_STEPS);
        let mut start = 0u32;
        for (index, (bits, ticks)) in self.wave[..len].iter().enumerate() {
            let lasts = (*ticks).max(1) as u32 + (index == 0) as u32;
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
        let age = age.min(1 << 15) as i32;
        match self.pulse {
            PulseProgram::Knob => None,
            PulseProgram::Fixed(width) => Some(width as i32 & 0x0FFF),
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
    fn freq(&self, pitch: i32, age: u32, slides: bool) -> u16 {
        let PitchProgram::Table { steps, len, end } = self.pitch else {
            return freq_register_fine(pitch + self.pitch(age));
        };
        let (len, age) = ((len as usize).clamp(1, PROGRAM_PITCH_STEPS), age as usize);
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
        }
    }

    /// The pitch offset `age` ticks into a note, in 1/256 semitone. Not for a table,
    /// whose steps are not all offsets: [Program::freq].
    fn pitch(&self, age: u32) -> i32 {
        match self.pitch {
            PitchProgram::Steady | PitchProgram::Table { .. } => 0,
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
    /// A register program played by every note in place of the waveform knob and the
    /// modulation. None for a patch that is all knobs.
    pub program: Option<Program>,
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
            program: None,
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
    /// The age a [Program] reads its pitch at: `age`, also after the release. A tune's
    /// player moves the pitch on then too: a drum gated for one tick has all its
    /// movement after it.
    pitch_age: u32,
    /// A note was tied on while the program's pitch table was in its slide: the slide
    /// has ended, and the note is at its own pitch under the table's last step.
    slide_over: bool,
    /// Ticks until a released voice's envelope has certainly reached zero. At zero an
    /// unheld voice is parked (see [Instrument::targets]).
    release_left: u32,
    /// Ticks since the note was released.
    off_age: u32,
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
    /// Pitch bend in 1/256 semitone, already scaled by the patch's bend range.
    bend: i32,
    /// Bend position, -8192..=8191, kept so a change of bend range rescales it.
    bend_position: i32,
    samples_per_tick: u32,
    /// Samples left until the next modulation tick.
    to_tick: u32,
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
            voices: [Voice { note: 60, held: false, order: 0, retrigger: false, age: 0, pitch_age: 0, slide_over: false, release_left: 0, off_age: 0 }; VOICES],
            note_ons: 0,
            reset: false,
            level: 1.0,
            level_target: 1.0,
            level_step: 1.0 / (LEVEL_RAMP_SECONDS * sample_rate as f32),
            bend: 0,
            bend_position: 0,
            samples_per_tick: (sample_rate / TICKS_PER_SECOND).max(1),
            to_tick: (sample_rate / TICKS_PER_SECOND).max(1),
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
        let (was, speed) = (speed_of(&self.patch), speed_of(patch));
        for (voice, (old, new)) in self.voices.iter_mut().zip(self.patch.voices.iter().zip(&patch.voices)) {
            // A release still running at a rate that just changed, or counted in ticks
            // of another length: time it afresh.
            if !voice.held && voice.release_left > 0 && (old.release & 0x0F != new.release & 0x0F || was != speed) {
                voice.release_left = release_ticks_at(new.release, speed);
            }
        }
        self.patch = *patch;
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
        self.voices[index] = Voice { note, held: true, order: self.note_ons, retrigger: true, age: 0, pitch_age: 0, slide_over: false, release_left: 0, off_age: 0 };
    }

    /// Ties `note` to the held note `from`: the voice holding `from` moves to `note` with
    /// no new gate, and envelope, waveform, pulse and pitch movement run on. A slide
    /// that a program's pitch table has ended in stops there. The legato of a line
    /// played under one gate; a note-off for `from` that comes later does nothing, the
    /// voice no longer holding it. With no voice holding `from`, or with `note` already
    /// held, it is [Instrument::note_on].
    pub fn note_on_tied(&mut self, note: u8, from: u8) {
        let held = |wanted: u8| self.voices.iter().position(|v| v.held && v.note == wanted);
        let (Some(index), None) = (held(from), held(note)) else {
            self.note_on(note);
            return;
        };
        let sliding = matches!(self.patch.program, Some(Program { pitch: PitchProgram::Table { len, end: TableEnd::Slide { .. }, .. }, .. }) if self.voices[index].pitch_age >= len as u32);
        self.note_ons += 1;
        let voice = &mut self.voices[index];
        voice.note = note;
        voice.order = self.note_ons;
        voice.slide_over |= sliding;
    }

    /// Releases every voice holding `note`. A note that was stolen is no longer held by
    /// any voice, so its note-off does nothing.
    pub fn note_off(&mut self, note: u8) {
        let speed = speed_of(&self.patch);
        for (voice, patch) in self.voices.iter_mut().zip(&self.patch.voices) {
            if voice.held && voice.note == note {
                voice.held = false;
                voice.off_age = 0;
                voice.release_left = release_ticks_at(patch.release, speed);
            }
        }
    }

    /// Releases every voice; envelopes run their release.
    pub fn all_notes_off(&mut self) {
        let speed = speed_of(&self.patch);
        for (voice, patch) in self.voices.iter_mut().zip(&self.patch.voices) {
            if voice.held {
                voice.held = false;
                voice.off_age = 0;
                voice.release_left = release_ticks_at(patch.release, speed);
            }
        }
    }

    /// Releases every voice and silences the chip at once.
    pub fn reset(&mut self) {
        self.all_notes_off();
        self.reset = true;
        // The test bit empties the envelopes at once: nothing is left to ring out.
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
            let mut pitch = (voice.note as i32 + patch.tune as i32) * 256 + self.bend;
            if let Some(program) = &self.patch.program {
                // The program is the modulation: the knobs for it are not read.
                let freq = program.freq(pitch, voice.pitch_age, !voice.slide_over);
                let width = program.width(voice.age).unwrap_or((patch.pulse_width & 0x0FFF) as i32) as u16;
                if patch.filtered {
                    routing |= 1 << i;
                }
                regs[base] = freq as u8;
                regs[base + 1] = (freq >> 8) as u8;
                regs[base + 2] = width as u8;
                regs[base + 3] = (width >> 8) as u8;
                let gated = voice.held && (program.gate_ticks == 0 || voice.age <= program.gate_ticks as u32);
                regs[base + 4] = program.control(voice.age) | if gated { CTRL_GATE } else { 0 };
                regs[base + 5] = (patch.attack & 0x0F) << 4 | (patch.decay & 0x0F);
                regs[base + 6] = (patch.sustain & 0x0F) << 4 | if voice.held || voice.release_left > 0 { patch.release & 0x0F } else { 0 };
                // The program's cut takes the envelope over from the patch.
                if let Some((ticks, value)) = program.cut.filter(|&(ticks, _)| !voice.held && voice.off_age >= ticks as u32) {
                    let _ = ticks;
                    regs[base + 5] = (value >> 8) as u8;
                    regs[base + 6] = value as u8;
                }
                continue;
            }
            let steps = modulation.arp.steps();
            if !steps.is_empty() {
                let speed = modulation.arp_speed.clamp(1, 16) as u32;
                pitch += steps[(voice.age / speed) as usize % steps.len()] * 256;
            }
            let (rate, depth) = ((modulation.vibrato_rate & 0x0F) as u32, (modulation.vibrato_depth & 0x0F) as i32);
            let delay = (modulation.vibrato_delay & 0x0F) as u32 * VIBRATO_DELAY_TICKS;
            if rate != 0 && depth != 0 && voice.age >= delay {
                let phase = (voice.age - delay).wrapping_mul(rate * VIBRATO_PHASE_STEP);
                pitch += triangle(phase) * depth * VIBRATO_DEPTH_STEP / 32768;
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
            regs[base + 4] = patch.waveform.bits() | if voice.held { CTRL_GATE } else { 0 };
            regs[base + 5] = (patch.attack & 0x0F) << 4 | (patch.decay & 0x0F);
            regs[base + 6] = (patch.sustain & 0x0F) << 4 | if voice.held || voice.release_left > 0 { patch.release & 0x0F } else { 0 };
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
            for voice in 0..VOICES {
                let addr = voice * 7 + 4;
                chip.runner.enqueue(at, addr as u8, CTRL_TEST);
                chip.written[addr] = CTRL_TEST as u16;
                writes += 1;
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
                    writes += 1;
                }
                voice.retrigger = false;
            }
            if chip.written[addr] != value as u16 {
                chip.runner.enqueue(at, addr as u8, value);
                chip.written[addr] = value as u16;
                writes += 1;
            }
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
                for voice in &mut self.voices {
                    voice.age = voice.age.saturating_add(1);
                    if !voice.held {
                        voice.release_left = voice.release_left.saturating_sub(1);
                        voice.off_age = voice.off_age.saturating_add(1);
                    }
                    voice.pitch_age = voice.age;
                }
            }
            let n = (out.len() - done).min(self.to_tick as usize);
            self.flush();
            self.chips[self.active].runner.process(&mut out[done..done + n]);
            self.to_tick -= n as u32;
            done += n;
        }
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
            *voice = VoicePatch { waveform: Waveform::Saw, tune: 7, pulse_width: 100, attack: 9, decay: 9, sustain: 3, release: 9, filtered: true };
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
            *voice = VoicePatch { waveform: Waveform::Triangle, tune: -5, pulse_width: 900, attack: 2, decay: 2, sustain: 9, release: 2, filtered: false };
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
        Program { wave: steps, wave_len: wave.len() as u8, pulse, pitch, speed: PROGRAM_SPEED_ONE, gate_ticks: 0, cut: None }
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
            ticks.map(|tick| freq_of(&registers_after(&patch, tick, 0))).collect()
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
        assert_eq!(freq_of(&registers_after(&patch, 1, 8191)), 0x1234);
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
        assert_eq!(freq_of(&after), freq_register_fine(64 * 256 + vibrato.pitch(5)));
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
        assert_eq!(freq_of(&instrument.targets()), freq_register(60) + 15);
        instrument.note_on_tied(62, 60);
        assert_eq!(freq_of(&instrument.targets()), freq_register(62));
        render(&mut instrument, (3 * RATE / TICKS_PER_SECOND) as usize);
        assert_eq!(freq_of(&instrument.targets()), freq_register(62));
        // A new note slides again.
        instrument.note_off(62);
        instrument.note_on(60);
        render(&mut instrument, (2 * RATE / TICKS_PER_SECOND) as usize + 1);
        assert_eq!(freq_of(&instrument.targets()), freq_register(60) + 10);
    }

    #[test]
    fn program_speed_shortens_the_tick() {
        let steps: Vec<PitchStep> = (0..12).map(|semitone| PitchStep::Offset(semitone * 256)).collect();
        let mut fast = program(&[(0x41, 1)], PulseProgram::Sweep { start: 0x100, delta: 16 }, table(&steps, TableEnd::Hold));
        // Twice as fast: after two ticks' time the program is four steps in, and the
        // steps between were played, not skipped.
        fast.speed = 2 * PROGRAM_SPEED_ONE;
        let regs = registers_after(&with_program(fast), 2, 0);
        assert_eq!((freq_of(&regs), width_of(&regs)), (freq_register(73), 0x100 + 4 * 16));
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
        assert_eq!(seen, [freq_register(69), freq_register(70), freq_register(71), freq_register(72)]);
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
    fn program_wave_steps_replace_the_waveform_knob() {
        // Noise for the note-on tick and one more, pulse for two, then triangle for good.
        let patch = with_program(program(&[(0x81, 1), (0x41, 2), (0x11, 1)], PulseProgram::Knob, PitchProgram::Steady));
        let control: Vec<u8> = (0..8).map(|tick| registers_after(&patch, tick, 0)[4]).collect();
        // Gate and test bits in the program are ignored; the gate is the held note's.
        assert_eq!(control, [0x81, 0x81, 0x41, 0x41, 0x11, 0x11, 0x11, 0x11]);
        // The other voices are silent but carry the program's first step, without a gate.
        assert_eq!(registers_after(&patch, 0, 0)[7 + 4], 0x80);
        // A program with no steps declared still has its first.
        let mut empty = program(&[(0x21, 3)], PulseProgram::Knob, PitchProgram::Steady);
        empty.wave_len = 0;
        assert_eq!(registers_after(&with_program(empty), 5, 0)[4], 0x21);
    }

    #[test]
    fn program_pulse_width_is_fixed_swept_or_swung() {
        let wave = [(0x41, 1)];
        let widths = |pulse: PulseProgram, ticks: std::ops::Range<u32>| -> Vec<u16> {
            let patch = with_program(program(&wave, pulse, PitchProgram::Steady));
            ticks.map(|tick| width_of(&registers_after(&patch, tick, 0))).collect()
        };
        assert_eq!(widths(PulseProgram::Knob, 0..2), [2048, 2048]);
        assert_eq!(widths(PulseProgram::Fixed(0x123), 0..2), [0x123, 0x123]);
        assert_eq!(widths(PulseProgram::Sweep { start: 1000, delta: 100 }, 0..4), [1000, 1100, 1200, 1300]);
        // A sweep stops at the end of the register's range, in either direction.
        assert_eq!(widths(PulseProgram::Sweep { start: 3900, delta: 100 }, 1..4), [4000, 4095, 4095]);
        assert_eq!(widths(PulseProgram::Sweep { start: 150, delta: -100 }, 1..4), [50, 0, 0]);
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
            ticks.map(|tick| freq_of(&registers_after(&patch, tick, 0))).collect()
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
        // Two ticks in: the arpeggio is on its upper note.
        render(&mut instrument, 2 * per_tick + 1);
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
        // A reset empties the envelope with the test bit, so it parks at once.
        instrument.note_on(60);
        render(&mut instrument, 4800);
        instrument.reset();
        assert_eq!(instrument.targets()[6] & 0x0F, 0);
    }
}
