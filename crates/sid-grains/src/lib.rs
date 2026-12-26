//! A granular engine in which a grain is one whole running SID. A grain starts from a
//! checkpoint of the chip taken along a captured tune, follows the tune's own timed
//! writes for its lifetime under a window, and is dropped. Design, rules and steps:
//! agent_docs/plan-granular-sid.md.
//!
//! - [Capture]: the writes of one chip of a tune and checkpoints along them. Made
//!   ahead, off the audio thread: it allocates and runs the whole tune once.
//! - [Engine]: a pool of runners made ahead, grains started by output sample, mixed in
//!   a fixed order. [Engine::process] allocates nothing and takes no snapshot.
//! - [Settings]: taken when a grain starts.
//!
//! What decides a sample is integer arithmetic and f32/f64 addition and multiplication
//! in a spelled-out order: no libm, no clock, and randomness from one seeded generator.
//! The same capture, settings, seed and calls give the same samples whatever the block
//! size and whatever the target.
//!
//! A grain's sound before its window is, bit for bit, the stretch of the whole render
//! of the tune with the grain's edit in force from the grain's first sample on (the
//! tests here, and `crates/sid-core/tests/one_grain.rs` for the unmodified case).

use sid_core::filter::FilterParams;
use sid_core::runner::{resync_settle_samples, SidRunner};
use sid_core::{ChipModel, RegWrite};

/// 1.0 in the 16.16 fixed point of [Settings::scan], [Settings::density] and a pitch ratio.
pub const ONE: u32 = 1 << 16;

/// Writes queued for a runner at a time. A grain is fed the tune's writes [CHUNK]
/// samples ahead, so this is far above what a tune has there; a trace with more writes
/// than this inside one chunk makes the queue grow once, which allocates.
const QUEUE: usize = 1024;

/// Samples a grain renders at a time.
const CHUNK: usize = 64;

/// The rate [Capture::with_peaks] hears the tune at.
pub const PEAK_RATE: u32 = 48_000;

/// The stretches a grain's own sound is kept as, for a display ([Engine::shape]).
pub const SHAPE: usize = 48;

/// The last samples of a grain kept for a display ([Engine::scope]).
pub const SCOPE: usize = 384;

/// Steps of the window table over a grain's length.
const WINDOW: usize = 1024;

/// The chip at one cycle: every cycle below it has run, every write at it is pending.
struct Checkpoint {
    cycle: u64,
    blob: Vec<u8>,
    /// The first write with a cycle at or after this one.
    next_write: usize,
    /// The writable registers as they stand just before this cycle.
    registers: [u8; 25],
}

/// What is kept of one chip of a tune to cut grains from.
pub struct Capture {
    model: ChipModel,
    clock_hz: u32,
    hiss: bool,
    total_cycles: u64,
    writes: Vec<RegWrite>,
    checkpoints: Vec<Checkpoint>,
    /// The chip model's cutoff in Hz at each of the 2048 register values.
    cutoff_hz: Vec<f64>,
    /// The lowest and highest sample of each of so many equal stretches, for a display.
    peaks: Vec<[f32; 2]>,
}

impl Capture {
    /// `writes` in order of cycle (writes on one cycle keep their order), on a chip of
    /// `model` clocked at `clock_hz`, the tune's own clock. `hiss` is the chip's noise
    /// floor. A checkpoint is taken `checkpoints_per_second` times a second of the tune;
    /// 200 is the plan's figure. Runs the tune once: never on the audio thread.
    pub fn new(model: ChipModel, clock_hz: u32, hiss: bool, writes: Vec<RegWrite>, total_cycles: u64, checkpoints_per_second: u32) -> Capture {
        Self::settled(model, clock_hz, hiss, None, writes, total_cycles, checkpoints_per_second)
    }

    /// [Capture::new] for the writes of a tune whose host turned the volume on ahead
    /// of it: with `start_volume` the chip begins settled on that volume
    /// (`SidRunner::start_settled`), as a tune's player has it.
    pub fn settled(model: ChipModel, clock_hz: u32, hiss: bool, start_volume: Option<u8>, writes: Vec<RegWrite>, total_cycles: u64, checkpoints_per_second: u32) -> Capture {
        Self::with_peaks(model, clock_hz, hiss, start_volume, writes, total_cycles, checkpoints_per_second, 0)
    }

    /// [Capture::settled] that also keeps the tune's sound as `peaks` pairs of lowest
    /// and highest sample ([Capture::peaks]), for a display of what the grains are cut
    /// from. The run then makes the samples too and takes about a fifth longer, and a
    /// checkpoint is on the first cycle of a sample at [PEAK_RATE], up to a sample
    /// before where it would be.
    #[allow(clippy::too_many_arguments)]
    pub fn with_peaks(model: ChipModel, clock_hz: u32, hiss: bool, start_volume: Option<u8>, writes: Vec<RegWrite>, total_cycles: u64, checkpoints_per_second: u32, peaks: usize) -> Capture {
        assert!(writes.windows(2).all(|p| p[0].cycle <= p[1].cycle), "writes out of order");
        let (clock_hz, per_second) = (clock_hz.max(1), checkpoints_per_second.max(1));
        let total_cycles = total_cycles.max(1);
        let mut runner = SidRunner::with_clock(model, PEAK_RATE, clock_hz);
        runner.set_noise_floor(hiss);
        if let Some(volume) = start_volume {
            runner.start_settled(volume);
        }
        for w in &writes {
            runner.enqueue(w.cycle, w.addr, w.val);
        }
        let mut checkpoints = Vec::new();
        let (mut next_write, mut registers) = (0, [0u8; 25]);
        let sample_of = |cycle: u64| (cycle as u128 * PEAK_RATE as u128 / clock_hz as u128) as u64;
        let samples = sample_of(total_cycles).max(1);
        let mut folded = vec![[f32::MAX, f32::MIN]; peaks];
        let mut done = 0u64;
        // The samples up to `to`, each into the stretch it falls in.
        let mut hear = |runner: &mut SidRunner, folded: &mut Vec<[f32; 2]>, to: u64| {
            let mut buffer = [0.0f32; 256];
            while done < to {
                let n = ((to - done) as usize).min(buffer.len());
                runner.process(&mut buffer[..n]);
                for (i, &x) in buffer[..n].iter().enumerate() {
                    let pair = &mut folded[((done + i as u64) as u128 * peaks as u128 / samples as u128) as usize];
                    *pair = [pair[0].min(x), pair[1].max(x)];
                }
                done += n as u64;
            }
        };
        for k in 0u64.. {
            // Each from k, so that the rounding does not add up.
            let mut cycle = (k as u128 * clock_hz as u128 / per_second as u128) as u64;
            if cycle >= total_cycles {
                break;
            }
            if peaks > 0 {
                // Through the resampler, which stops on a sample: the checkpoint is there.
                hear(&mut runner, &mut folded, sample_of(cycle));
                debug_assert!(runner.cycle() <= cycle);
                cycle = runner.cycle();
            }
            while next_write < writes.len() && writes[next_write].cycle < cycle {
                let w = &writes[next_write];
                if let Some(r) = registers.get_mut(w.addr as usize) {
                    *r = w.val;
                }
                next_write += 1;
            }
            runner.advance_to_cycle(cycle);
            checkpoints.push(Checkpoint { cycle, blob: runner.snapshot(), next_write, registers });
        }
        let params = match model {
            ChipModel::Mos6581 => FilterParams::mos6581(),
            ChipModel::Mos8580 => FilterParams::mos8580(),
        };
        let cutoff_hz = (0..2048).map(|fc| params.cutoff_hz(fc)).collect();
        if peaks > 0 {
            hear(&mut runner, &mut folded, samples);
        }
        // A stretch no sample fell in (more stretches than samples) is silence.
        let peaks = folded.into_iter().map(|pair| if pair[0] > pair[1] { [0.0, 0.0] } else { pair }).collect();
        Capture { model, clock_hz, hiss, total_cycles, writes, checkpoints, cutoff_hz, peaks }
    }

    pub fn model(&self) -> ChipModel {
        self.model
    }

    pub fn clock_hz(&self) -> u32 {
        self.clock_hz
    }

    pub fn total_cycles(&self) -> u64 {
        self.total_cycles
    }

    /// The tune's sound as the lowest and highest sample of each of as many equal
    /// stretches as [Capture::with_peaks] was asked for; empty otherwise.
    pub fn peaks(&self) -> &[[f32; 2]] {
        &self.peaks
    }

    /// How many writes and how many checkpoints it holds.
    pub fn writes(&self) -> usize {
        self.writes.len()
    }

    pub fn checkpoints(&self) -> usize {
        self.checkpoints.len()
    }

    /// The 25 writable registers as the tune has them just before the last checkpoint
    /// at or before `cycle`: for a display, a checkpoint's spacing coarse.
    pub fn registers_near(&self, cycle: u64) -> &[u8; 25] {
        let at = self.checkpoints.partition_point(|p| p.cycle <= cycle).saturating_sub(1);
        &self.checkpoints[at].registers
    }

    /// The capture's length in output samples at `rate`, at least 1.
    pub fn samples(&self, rate: u32) -> u64 {
        self.sample_of(self.total_cycles, rate).max(1)
    }

    /// The output sample a cycle falls in.
    fn sample_of(&self, cycle: u64, rate: u32) -> u64 {
        (cycle as u128 * rate as u128 / self.clock_hz as u128) as u64
    }

    /// The first cycle of an output sample: where a runner stands once the samples
    /// before it are out, and where a grain from that sample branches.
    fn cycle_of(&self, sample: u64, rate: u32) -> u64 {
        (sample as u128 * self.clock_hz as u128).div_ceil(rate as u128) as u64
    }

    /// The cutoff register value whose cutoff is nearest `ratio` times that of `fc`, on
    /// the chip model's own curve.
    fn cutoff_shifted(&self, fc: u16, ratio: f64) -> u16 {
        let want = self.cutoff_hz[fc.min(2047) as usize] * ratio;
        let above = self.cutoff_hz.partition_point(|&hz| hz < want);
        if above == 0 {
            0
        } else if above >= 2048 {
            2047
        } else if self.cutoff_hz[above] - want < want - self.cutoff_hz[above - 1] {
            above as u16
        } else {
            above as u16 - 1
        }
    }
}

/// What a grain changes from its first sample on. The history before it is the tune's.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Edit {
    /// Each voice's 16-bit frequency times this, in 16.16, rounded and saturated.
    pitch: u32,
    /// The filter's cutoff times this, through the chip model's curve.
    cutoff: f64,
}

impl Edit {
    const NONE: Edit = Edit { pitch: ONE, cutoff: 1.0 };

    fn frequency(&self, freq: u16) -> u16 {
        ((freq as u64 * self.pitch as u64 + 0x8000) >> 16).min(0xFFFF) as u16
    }
}

/// Cents to a frequency ratio without libm: 2^(1/1200) multiplied up, once.
struct Tuning {
    /// 2^(i/1200) for i in 0..1200.
    cent: Vec<f64>,
}

impl Tuning {
    fn new() -> Tuning {
        const CENT: f64 = 1.000_577_789_506_554_8;
        let mut cent = Vec::with_capacity(1200);
        let mut r = 1.0f64;
        for _ in 0..1200 {
            cent.push(r);
            r *= CENT;
        }
        Tuning { cent }
    }

    /// The ratio of `cents`, within ten octaves either way.
    fn ratio(&self, cents: i32) -> f64 {
        let cents = cents.clamp(-12_000, 12_000);
        let (octave, within) = (cents.div_euclid(1200), cents.rem_euclid(1200));
        let r = self.cent[within as usize];
        if octave >= 0 {
            r * (1u32 << octave) as f64
        } else {
            r / (1u32 << -octave) as f64
        }
    }

    /// [Tuning::ratio] in 16.16, exactly [ONE] at zero cents.
    fn ratio_fixed(&self, cents: i32) -> u32 {
        (self.ratio(cents) * ONE as f64 + 0.5).min(u32::MAX as f64) as u32
    }
}

/// A Hann window as a table over a grain's length, made without libm: the cosine is
/// stepped by a rotation whose sine and cosine are written out.
fn window_table() -> Vec<f32> {
    // The cosine and sine of 2 pi / WINDOW.
    const _: () = assert!(WINDOW == 1024);
    const COS: f64 = 0.999_981_175_282_601_11;
    const SIN: f64 = 0.006_135_884_649_154_475_3;
    let (mut c, mut s) = (1.0f64, 0.0f64);
    let mut table = Vec::with_capacity(WINDOW + 1);
    for _ in 0..=WINDOW {
        table.push((0.5 - 0.5 * c) as f32);
        (c, s) = (c * COS - s * SIN, s * COS + c * SIN);
    }
    table[0] = 0.0;
    table[WINDOW] = 0.0;
    table
}

/// When and how grains start. Taken when a grain starts; one in flight keeps what it
/// started with. Times are in output samples; a front end turns milliseconds,
/// semitones and the like into these.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Settings {
    /// Hold the cursor where it is; grains go on starting there.
    pub frozen: bool,
    /// How fast the cursor moves through the tune, in 16.16: [ONE] is the tune's own
    /// speed. A grain's inside always plays at the tune's own speed.
    pub scan: u32,
    /// A grain's length in samples.
    pub length: u32,
    /// Grains started each second, in 16.16. Zero starts none.
    pub density: u32,
    /// A grain starts within this many samples either side of the cursor. Zero is the
    /// cursor exactly.
    pub scatter: u32,
    /// The pitch change in cents, for every grain.
    pub pitch_cents: i32,
    /// Each grain's own pitch change on top, within this many cents either way.
    pub detune_cents: u32,
    /// The change of the filter's cutoff in cents.
    pub cutoff_cents: i32,
    /// How far from the middle a grain may sit, 0 to 1.
    pub spread: f32,
    /// The share of a grain its window takes to rise, 0 to 1: a half is the Hann
    /// window, less is a grain that starts fast and dies away long, 0 one that starts
    /// at full level (with the click that is).
    pub attack: f32,
    /// How uneven the grains' spacing is, 0 to 1: the share of the even gap each gap
    /// may be shorter or longer by. At 0 the grains come as a steady pulse, which has
    /// a pitch of its own at the density.
    pub jitter: f32,
    /// A grain's level.
    pub level: f32,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings { frozen: false, scan: ONE / 4, length: 12_000, density: 16 * ONE, scatter: 0, pitch_cents: 0, detune_cents: 0, cutoff_cents: 0, spread: 0.0, attack: 0.5, jitter: 0.0, level: 0.5 }
    }
}

/// Notes that can be held at once ([Engine::note_on]).
pub const NOTES: usize = 10;

/// A held note: a stream of grains of its own, at its pitch and level.
#[derive(Clone, Copy)]
struct Note {
    held: bool,
    id: u32,
    cents: i32,
    level: f32,
    /// As [Engine::due] and [Engine::next], for this note's grains.
    due: u64,
    next: u64,
}

/// A grain that sounds, for a display.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct GrainView {
    /// Counts the grains started, from zero.
    pub serial: u64,
    /// Its first sample in the capture, and the chip cycle that is.
    pub start: u64,
    pub start_cycle: u64,
    /// Samples played and samples in all.
    pub age: u32,
    pub length: u32,
    /// Its pitch ratio in 16.16 and its cutoff ratio.
    pub pitch: u32,
    pub cutoff: f64,
    /// 0 left, 1 right.
    pub pan: f32,
    /// Which chip of the pool plays it: for [Engine::shape].
    pub chip: usize,
}

struct Slot {
    runner: SidRunner,
    active: bool,
    serial: u64,
    /// The capture sample the runner gives next.
    sample: u64,
    start: u64,
    branch: u64,
    age: u32,
    length: u32,
    next_write: usize,
    /// The registers as the tune has them, without the edit: a write repeated by the
    /// tune must not shift twice.
    registers: [u8; 25],
    edit: Edit,
    pan: f32,
    gain: [f32; 2],
    /// Samples the window rises for ([rise_of]).
    rise: u32,
    /// The lowest and highest sample so far of each [SHAPE]th of the grain, under its
    /// window and before its level.
    shape: [[f32; 2]; SHAPE],
    /// Its last [SCOPE] samples before the window, sample `n` of the grain at `n % SCOPE`.
    scope: [f32; SCOPE],
}

impl Slot {
    fn enqueue_frequency(&mut self, voice: usize, cycle: u64) {
        let freq = self.edit.frequency(u16::from_le_bytes([self.registers[voice * 7], self.registers[voice * 7 + 1]]));
        self.runner.enqueue(cycle, voice as u8 * 7, freq as u8);
        self.runner.enqueue(cycle, voice as u8 * 7 + 1, (freq >> 8) as u8);
    }

    fn enqueue_cutoff(&mut self, capture: &Capture, cycle: u64) {
        let fc = (self.registers[0x16] as u16) << 3 | (self.registers[0x15] & 7) as u16;
        let fc = capture.cutoff_shifted(fc, self.edit.cutoff);
        self.runner.enqueue(cycle, 0x15, (fc & 7) as u8);
        self.runner.enqueue(cycle, 0x16, (fc >> 3) as u8);
    }

    /// Queue the tune's writes below `bound`, with the edit on those at or after the
    /// branch.
    fn feed(&mut self, capture: &Capture, bound: u64) {
        while let Some(&w) = capture.writes.get(self.next_write).filter(|w| w.cycle < bound) {
            self.next_write += 1;
            if let Some(r) = self.registers.get_mut(w.addr as usize) {
                *r = w.val;
            }
            let edited = w.cycle >= self.branch;
            if edited && self.edit.pitch != ONE && w.addr < 21 && w.addr % 7 < 2 {
                self.enqueue_frequency(w.addr as usize / 7, w.cycle);
            } else if edited && self.edit.cutoff != 1.0 && (w.addr == 0x15 || w.addr == 0x16) {
                self.enqueue_cutoff(capture, w.cycle);
            } else {
                self.runner.enqueue(w.cycle, w.addr, w.val);
            }
        }
    }

    /// The next `out.len()` samples of the tune as this slot has it, unwindowed.
    fn render(&mut self, capture: &Capture, rate: u32, out: &mut [f32]) {
        self.feed(capture, capture.cycle_of(self.sample + out.len() as u64, rate));
        self.runner.process(out);
        self.sample += out.len() as u64;
    }

    /// Bring the runner to capture sample `start` with the tune's own history behind it
    /// and `edit` in force from that sample on. Whatever it played or had queued is gone.
    fn begin(&mut self, capture: &Capture, rate: u32, start: u64, edit: Edit) {
        let settle = resync_settle_samples(rate) as u64;
        // The latest checkpoint that leaves the settle before the grain. Tested before
        // subtracting: a grain near the start has none, and starts from cycle zero.
        let from = if start < settle { 0 } else { capture.checkpoints.partition_point(|p| capture.sample_of(p.cycle, rate) <= start - settle).saturating_sub(1) };
        let p = &capture.checkpoints[from];
        // Drops the queued writes; keeps the resampler's history, which the settle
        // replaces. With no room to settle the history has to be empty, as a new
        // runner's is: checkpoint zero is the chip at cycle zero.
        self.runner.restore(&p.blob).expect("a checkpoint of this capture restores");
        if start < settle {
            debug_assert!(p.cycle == 0);
            self.runner.clear_history();
        }
        self.sample = capture.sample_of(p.cycle, rate);
        self.next_write = p.next_write;
        self.registers = p.registers;
        self.start = start;
        self.branch = capture.cycle_of(start, rate).max(p.cycle);
        self.edit = edit;
        // Through `process`, never `advance_to_cycle`: the resampler has to hear them.
        let mut thrown_away = [0.0f32; CHUNK];
        while self.sample < start {
            let n = ((start - self.sample) as usize).min(CHUNK);
            self.render(capture, rate, &mut thrown_away[..n]);
        }
        debug_assert!(self.runner.cycle() == self.branch);
        // The edit, made at the branch on the registers as they stand: the tune may
        // never write them again. Left out altogether at unity.
        if edit.pitch != ONE {
            for voice in 0..3 {
                self.enqueue_frequency(voice, self.branch);
            }
        }
        if edit.cutoff != 1.0 {
            self.enqueue_cutoff(capture, self.branch);
        }
    }
}

/// The grains of one capture: a pool of chips, started on the output sample they are
/// due and mixed in the order of the pool.
pub struct Engine {
    capture: Capture,
    rate: u32,
    settings: Settings,
    slots: Vec<Slot>,
    /// Grains start in the first this many chips only.
    limit: usize,
    window: Vec<f32>,
    tuning: Tuning,
    /// The cursor in capture samples, 48.16.
    cursor: u64,
    /// Counts up by the density each sample; a grain starts when it reaches `rate`.
    due: u64,
    /// What `due` has to reach for the next grain: the rate in 16.16, or round it by
    /// the settings' jitter.
    next: u64,
    /// The generator of the gaps, apart from the grains' own so that their draws are
    /// the same with and without jitter.
    gap_seed: u32,
    /// Grains start for held notes only ([Engine::set_gated]).
    gated: bool,
    notes: [Note; NOTES],
    seed: u32,
    started: u64,
    dropped: u64,
}

impl Engine {
    /// `grains` chips at once at the most, at output rate `rate`. Allocates all it will
    /// ever need. One `seed` gives one output.
    pub fn new(capture: Capture, rate: u32, grains: usize, seed: u32) -> Engine {
        let rate = rate.max(1);
        let slots: Vec<Slot> = (0..grains.max(1))
            .map(|_| {
                let mut runner = SidRunner::with_clock(capture.model, rate, capture.clock_hz);
                runner.set_noise_floor(capture.hiss);
                runner.reserve_events(QUEUE);
                Slot { runner, active: false, serial: 0, sample: 0, start: 0, branch: 0, age: 0, length: 0, next_write: 0, registers: [0; 25], edit: Edit::NONE, pan: 0.5, gain: [0.0; 2], rise: 0, shape: [[0.0; 2]; SHAPE], scope: [0.0; SCOPE] }
            })
            .collect();
        // The first grain is due on the first sample.
        let due = (rate as u64) << 16;
        let limit = slots.len();
        Engine { capture, rate, settings: Settings::default(), slots, limit, window: window_table(), tuning: Tuning::new(), cursor: 0, due, next: due, gap_seed: (seed ^ 0x9E37_79B9).max(1), gated: false, notes: [Note { held: false, id: 0, cents: 0, level: 0.0, due: 0, next: 0 }; NOTES], seed: seed.max(1), started: 0, dropped: 0 }
    }

    pub fn capture(&self) -> &Capture {
        &self.capture
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    pub fn settings(&self) -> Settings {
        self.settings
    }

    /// For the grains that start from now on.
    pub fn set_settings(&mut self, settings: Settings) {
        self.settings = settings;
    }

    /// Let at most this many grains sound at once, up to the chips made. Those that
    /// sound go on to their end.
    pub fn set_max_grains(&mut self, grains: usize) {
        self.limit = grains.clamp(1, self.slots.len());
    }

    /// With `on`, grains start for held notes only, a stream for each at the settings'
    /// density; with none held nothing starts and what sounds plays to its end.
    /// Without, grains start on their own, as from the beginning, and notes do nothing.
    pub fn set_gated(&mut self, on: bool) {
        if on != self.gated {
            self.gated = on;
            // Leaving: the next grain of the free stream is due at once.
            self.due = (self.rate as u64) << 16;
            self.next = self.due;
        }
    }

    /// Hold a note: its grains are `cents` from the settings' pitch and at `level`
    /// times their level, the first on the next sample. `id` names it for
    /// [Engine::note_off]; an id held already is changed in place. With [NOTES] held
    /// the note is left out.
    pub fn note_on(&mut self, id: u32, cents: i32, level: f32) {
        let at = self.notes.iter().position(|n| n.held && n.id == id).or_else(|| self.notes.iter().position(|n| !n.held));
        if let Some(at) = at {
            let even = (self.rate as u64) << 16;
            let (due, next) = if self.notes[at].held { (self.notes[at].due, self.notes[at].next) } else { (even, even) };
            self.notes[at] = Note { held: true, id, cents, level: level.max(0.0), due, next };
        }
    }

    /// Let a note go: no more grains start for it. Those that sound are its release.
    pub fn note_off(&mut self, id: u32) {
        for n in self.notes.iter_mut().filter(|n| n.id == id) {
            n.held = false;
        }
    }

    /// Put the cursor on a sample of the capture.
    pub fn seek(&mut self, sample: u64) {
        self.cursor = sample.min(self.capture.samples(self.rate) - 1) << 16;
    }

    /// The cursor, in samples of the capture.
    pub fn cursor(&self) -> u64 {
        self.cursor >> 16
    }

    /// Grains started so far, and grains that were due with every chip in use.
    pub fn started(&self) -> u64 {
        self.started
    }

    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// The grains that sound, in the order they are mixed.
    pub fn grains(&self) -> impl Iterator<Item = GrainView> + '_ {
        self.slots.iter().enumerate().filter(|(_, s)| s.active).map(|(chip, s)| GrainView {
            chip, serial: s.serial, start: s.start, start_cycle: s.branch, age: s.age, length: s.length, pitch: s.edit.pitch, cutoff: s.edit.cutoff, pan: s.pan })
    }

    /// What the grain on this chip of the pool has sounded like so far ([GrainView::chip]):
    /// the lowest and highest sample of each [SHAPE]th of its length, under its window
    /// and before its level and pan. The stretches it has not reached are zeros.
    pub fn shape(&self, chip: usize) -> &[[f32; 2]; SHAPE] {
        &self.slots[chip].shape
    }

    /// The last [SCOPE] samples of the grain on this chip of the pool, oldest first,
    /// before its window, level and pan: what an oscilloscope on the grain shows.
    /// Zeros where the grain is younger than that.
    pub fn scope(&self, chip: usize, out: &mut [f32]) {
        let slot = &self.slots[chip];
        for (i, to) in out.iter_mut().take(SCOPE).enumerate() {
            *to = slot.scope[(slot.age as usize + i) % SCOPE];
        }
    }

    /// The window at sample `age` of a grain `length` samples long.
    pub fn window(&self, age: u32, length: u32) -> f32 {
        window_at(&self.window, window_pos(age, rise_of(self.settings.attack, length), length))
    }

    fn random(&mut self) -> u32 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        self.seed
    }

    /// A whole number from `-radius` to `radius`.
    fn random_within(&mut self, radius: u32) -> i64 {
        let r = self.random() as u64;
        (r % (2 * radius as u64 + 1)) as i64 - radius as i64
    }

    /// Start the grain that is due now, in the first chip that is free: `cents` from
    /// the settings' pitch, at `level` times their level. Returns what `due` has to
    /// reach for the grain after it.
    fn start_grain(&mut self, cents: i32, level: f32) -> u64 {
        // One draw for the gap for each grain that was due, started or not.
        self.gap_seed ^= self.gap_seed << 13;
        self.gap_seed ^= self.gap_seed >> 17;
        self.gap_seed ^= self.gap_seed << 5;
        let even = (self.rate as u64) << 16;
        // `as` takes NaN to zero. In integers from here: no gap depends on the host.
        let share = (self.settings.jitter.clamp(0.0, 1.0) * 65_536.0) as u64;
        let span = (even * share) >> 16;
        let next = (even - span + ((2 * span * (self.gap_seed >> 16) as u64) >> 16)).max(even / 16);
        let s = self.settings;
        let total = self.capture.samples(self.rate);
        // Always the same three draws, in this order, whatever the settings.
        let scatter = self.random_within(s.scatter);
        let detune = self.random_within(s.detune_cents.min(12_000));
        let side = self.random() as f32 * (1.0 / 4_294_967_296.0) - 0.5;
        // Counted over all the chips: one that sounds past a lowered limit is in use.
        let free = self.slots[..self.limit].iter().position(|slot| !slot.active);
        let Some(slot) = free.filter(|_| self.slots.iter().filter(|slot| slot.active).count() < self.limit) else {
            self.dropped += 1;
            return next;
        };
        let start = ((self.cursor >> 16) as i64 + scatter).clamp(0, total as i64 - 1) as u64;
        // At the end of the capture a grain is shorter, and windowed over what it has.
        let length = (s.length.max(1) as u64).min(total - start) as u32;
        let cents = s.pitch_cents.saturating_add(cents).saturating_add(detune as i32);
        let level = s.level * level;
        let edit = Edit { pitch: self.tuning.ratio_fixed(cents), cutoff: if s.cutoff_cents == 0 { 1.0 } else { self.tuning.ratio(s.cutoff_cents) } };
        let pan = (0.5 + side * s.spread.clamp(0.0, 1.0)).clamp(0.0, 1.0);
        let serial = self.started;
        self.started += 1;
        let slot = &mut self.slots[slot];
        slot.begin(&self.capture, self.rate, start, edit);
        slot.active = true;
        slot.serial = serial;
        slot.age = 0;
        slot.length = length;
        slot.pan = pan;
        // Full on both sides in the middle, one side falling away from it.
        slot.gain = [level * (2.0 * (1.0 - pan)).min(1.0), level * (2.0 * pan).min(1.0)];
        slot.rise = rise_of(s.attack, length);
        slot.shape = [[0.0; 2]; SHAPE];
        slot.scope = [0.0; SCOPE];
        next
    }

    /// The next `left.len()` samples. The two slices must be of one length.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        assert!(left.len() == right.len());
        left.fill(0.0);
        right.fill(0.0);
        let wrap = self.capture.samples(self.rate) << 16;
        let mut done = 0;
        while done < left.len() {
            if self.gated {
                // The notes in the order of their places: one order, one output.
                if let Some(at) = self.notes.iter().position(|n| n.held && n.due >= n.next) {
                    self.notes[at].due -= self.notes[at].next;
                    self.notes[at].next = self.start_grain(self.notes[at].cents, self.notes[at].level);
                    continue;
                }
            } else if self.due >= self.next {
                self.due -= self.next;
                self.next = self.start_grain(0, 1.0);
                continue;
            }
            // Up to the sample the next grain is due on, and no more than a chunk.
            let density = self.settings.density as u64;
            let to_next = if density == 0 {
                u64::MAX
            } else if self.gated {
                self.notes.iter().filter(|n| n.held).map(|n| (n.next - n.due).div_ceil(density)).min().unwrap_or(u64::MAX)
            } else {
                (self.next - self.due).div_ceil(density)
            };
            let n = (left.len() - done).min(CHUNK).min(to_next.min(CHUNK as u64) as usize);
            let (l, r) = (&mut left[done..done + n], &mut right[done..done + n]);
            let mut raw = [0.0f32; CHUNK];
            for slot in self.slots.iter_mut().filter(|slot| slot.active) {
                let m = n.min((slot.length - slot.age) as usize);
                slot.render(&self.capture, self.rate, &mut raw[..m]);
                for i in 0..m {
                    slot.scope[(slot.age as usize + i) % SCOPE] = raw[i];
                    let x = raw[i] * window_at(&self.window, window_pos(slot.age + i as u32, slot.rise, slot.length));
                    let pair = &mut slot.shape[((slot.age as u64 + i as u64) * SHAPE as u64 / slot.length as u64) as usize];
                    *pair = [pair[0].min(x), pair[1].max(x)];
                    l[i] += x * slot.gain[0];
                    r[i] += x * slot.gain[1];
                }
                slot.age += m as u32;
                slot.active = slot.age < slot.length;
            }
            if self.gated {
                for note in self.notes.iter_mut().filter(|n| n.held) {
                    note.due += density * n as u64;
                }
            } else {
                self.due += density * n as u64;
            }
            if !self.settings.frozen {
                self.cursor = (self.cursor + self.settings.scan as u64 * n as u64) % wrap;
            }
            done += n;
        }
    }
}

/// The samples of a grain `length` long its window rises for, at this attack.
fn rise_of(attack: f32, length: u32) -> u32 {
    // `as` takes NaN to zero.
    ((attack.clamp(0.0, 1.0) as f64 * length as f64 + 0.5) as u32).min(length)
}

/// Where in the window's table sample `age` of a grain is, 32.32 in table steps: the
/// table's first half over the `rise` samples, its second over the rest.
fn window_pos(age: u32, rise: u32, length: u32) -> u64 {
    const HALF: u64 = (WINDOW as u64 / 2) << 32;
    if age < rise {
        age as u64 * (HALF / rise as u64)
    } else {
        HALF + (age - rise) as u64 * (HALF / (length - rise).max(1) as u64)
    }
}

/// The window at a 32.32 position in table steps, between two entries.
fn window_at(table: &[f32], at: u64) -> f32 {
    let i = ((at >> 32) as usize).min(WINDOW - 1);
    let t = (at as u32 >> 8) as f32 * (1.0 / 16_777_216.0);
    table[i] + (table[i + 1] - table[i]) * t
}

#[cfg(test)]
mod tests {
    use super::*;
    use sid_core::trace;
    use sid_core::{NTSC_CLOCK_HZ, PAL_CLOCK_HZ};
    use std::path::Path;

    fn fixture_writes() -> Vec<RegWrite> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sid-core/fixtures/grain.regstream");
        trace::parse(&std::fs::read_to_string(&path).unwrap()).unwrap()
    }

    fn fixture(model: ChipModel, clock_hz: u32) -> Capture {
        let writes = fixture_writes();
        let total = trace::trace_cycles(&writes, 50);
        Capture::new(model, clock_hz, false, writes, total, 200)
    }

    fn next(seed: &mut u32) -> u32 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 17;
        *seed ^= *seed << 5;
        *seed
    }

    /// The tune with an edit in force from `branch` on, as one list of writes from the
    /// start, made the plain way: its whole render is what a grain has to equal.
    fn edited(capture: &Capture, branch: u64, edit: Edit) -> Vec<RegWrite> {
        let mut reg = [0u8; 25];
        let mut out = Vec::new();
        let pairs = |reg: &[u8; 25], cycle: u64, which: Option<u8>, out: &mut Vec<RegWrite>| {
            for voice in 0..3u8 {
                if edit.pitch != ONE && which.map_or(true, |a| a < 21 && a / 7 == voice) {
                    let f = edit.frequency(reg[voice as usize * 7] as u16 | (reg[voice as usize * 7 + 1] as u16) << 8);
                    out.push(RegWrite { cycle, addr: voice * 7, val: f as u8 });
                    out.push(RegWrite { cycle, addr: voice * 7 + 1, val: (f >> 8) as u8 });
                }
            }
            if edit.cutoff != 1.0 && which.map_or(true, |a| a == 0x15 || a == 0x16) {
                let fc = capture.cutoff_shifted((reg[0x16] as u16) << 3 | (reg[0x15] & 7) as u16, edit.cutoff);
                out.push(RegWrite { cycle, addr: 0x15, val: (fc & 7) as u8 });
                out.push(RegWrite { cycle, addr: 0x16, val: (fc >> 3) as u8 });
            }
        };
        let mut branched = false;
        for w in &capture.writes {
            if !branched && w.cycle >= branch {
                pairs(&reg, branch, None, &mut out);
                branched = true;
            }
            reg[w.addr as usize] = w.val;
            let is_edited = (edit.pitch != ONE && w.addr < 21 && w.addr % 7 < 2) || (edit.cutoff != 1.0 && (w.addr == 0x15 || w.addr == 0x16));
            if branched && is_edited {
                pairs(&reg, w.cycle, Some(w.addr), &mut out);
            } else {
                out.push(*w);
            }
        }
        if !branched {
            pairs(&reg, branch, None, &mut out);
        }
        out
    }

    fn whole(capture: &Capture, writes: &[RegWrite], rate: u32) -> Vec<f32> {
        trace::render_clocked(capture.model, writes, capture.total_cycles, rate, capture.hiss, capture.clock_hz)
    }

    #[test]
    fn a_grain_before_its_window_is_the_tune_edited_from_its_first_sample() {
        let mut seed = 0x51D6_4A17;
        let tuning = Tuning::new();
        for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
            for clock_hz in [PAL_CLOCK_HZ, NTSC_CLOCK_HZ] {
                for rate in [44_100u32, 48_000] {
                    let mut engine = Engine::new(fixture(model, clock_hz), rate, 1, 1);
                    let reference = whole(&engine.capture, &engine.capture.writes, rate);
                    let settle = resync_settle_samples(rate) as u64;
                    let last = engine.capture.samples(rate) - 1;
                    let mut starts = vec![0, 1, settle - 1, settle, settle + 1, engine.capture.sample_of(engine.capture.checkpoints[77].cycle, rate) + settle, last];
                    for _ in 0..8 {
                        starts.push(next(&mut seed) as u64 % last);
                    }
                    // One chip for one grain after another: each finds what the last left.
                    for (round, start) in starts.into_iter().enumerate() {
                        let edit = match round % 4 {
                            0 => Edit::NONE,
                            1 => Edit { pitch: tuning.ratio_fixed(700), cutoff: 1.0 },
                            2 => Edit { pitch: ONE, cutoff: tuning.ratio(-1900) },
                            _ => Edit { pitch: tuning.ratio_fixed(-1200 + 31), cutoff: tuning.ratio(1200) },
                        };
                        let len = (1 + next(&mut seed) as u64 % 2_500).min(last + 1 - start) as usize;
                        let what = format!("{model:?}, clock {clock_hz}, {rate} Hz, from {start}, {edit:?}");
                        let capture = &engine.capture;
                        let slot = &mut engine.slots[0];
                        slot.begin(capture, rate, start, edit);
                        let mut grain = vec![0.0f32; len];
                        for part in grain.chunks_mut(1 + round * 13) {
                            slot.render(capture, rate, part);
                        }
                        let want = if edit == Edit::NONE { reference.clone() } else { whole(capture, &edited(capture, capture.cycle_of(start, rate), edit), rate) };
                        for (i, (a, b)) in grain.iter().zip(&want[start as usize..]).enumerate() {
                            assert_eq!(a.to_bits(), b.to_bits(), "{what}: sample {i} of the grain");
                        }
                        assert_eq!(want[..start as usize], reference[..start as usize], "{what}: the history is the tune's");
                    }
                }
            }
        }
    }

    #[test]
    fn cents_become_ratios_without_libm() {
        let t = Tuning::new();
        assert_eq!(t.ratio_fixed(0), ONE);
        assert_eq!(t.ratio_fixed(1200), 2 * ONE);
        assert_eq!(t.ratio_fixed(-2400), ONE / 4);
        assert_eq!(t.ratio_fixed(700), 98_193);
        assert_eq!(t.ratio_fixed(100), 69_433);
        assert!((t.ratio(-700) - 0.667_419_927_085_017).abs() < 1e-12);
        assert_eq!(t.ratio_fixed(1_000_000), t.ratio_fixed(12_000));
    }

    #[test]
    fn the_cutoff_moves_along_the_chips_own_curve() {
        let t = Tuning::new();
        let c8 = fixture(ChipModel::Mos8580, PAL_CLOCK_HZ);
        let hz = |c: &Capture, fc: u16| c.cutoff_hz[fc as usize];
        // The 8580's curve is a line: an octave up is twice the Hz, to the nearest step.
        let up = c8.cutoff_shifted(100, t.ratio(1200));
        assert!((hz(&c8, up) / hz(&c8, 100) - 2.0).abs() < 0.01, "{up}");
        assert_eq!(c8.cutoff_shifted(up, t.ratio(-1200)), 100);
        assert_eq!(c8.cutoff_shifted(2000, t.ratio(2400)), 2047);
        assert_eq!(c8.cutoff_shifted(3, t.ratio(-4800)), 0);
        // The 6581's is flat at the bottom and steep above: the same octave is where
        // its own curve has it.
        let c6 = fixture(ChipModel::Mos6581, PAL_CLOCK_HZ);
        for fc in [900u16, 1200, 1500] {
            let up = c6.cutoff_shifted(fc, t.ratio(1200));
            if up < 2047 {
                assert!((hz(&c6, up) / hz(&c6, fc) - 2.0).abs() < 0.02, "fc {fc} to {up}");
            }
        }
    }

    #[test]
    fn the_window_rises_for_the_attacks_share_and_falls_for_the_rest() {
        let table = window_table();
        let at = |age: u32, attack: f32, length: u32| window_at(&table, window_pos(age, rise_of(attack, length), length));
        // A tenth to rise: the top after 480 of 4800, half way up after 240, and half
        // way down in the middle of what is left.
        assert_eq!(at(0, 0.1, 4_800), 0.0);
        assert!((at(240, 0.1, 4_800) - 0.5).abs() < 1e-3 && (at(480, 0.1, 4_800) - 1.0).abs() < 1e-5);
        assert!((at(480 + 2_160, 0.1, 4_800) - 0.5).abs() < 1e-3 && at(4_799, 0.1, 4_800) < 1e-3);
        // No attack starts at the top; all attack ends there. Never past the table.
        assert!((at(0, 0.0, 4_800) - 1.0).abs() < 1e-6 && at(4_799, 0.0, 4_800) < 1e-3);
        assert!(at(0, 1.0, 4_800) == 0.0 && (at(4_799, 1.0, 4_800) - 1.0).abs() < 1e-3);
        for attack in [0.0, 0.003, 0.5, 0.999, 1.0, f32::NAN, -3.0, 7.0] {
            for length in [1u32, 2, 3, 7, 48_000] {
                for age in [0, length / 2, length - 1] {
                    let w = at(age, attack, length);
                    assert!((0.0..=1.0).contains(&w), "attack {attack}, {age} of {length}: {w}");
                }
            }
        }
    }

    #[test]
    fn the_window_is_a_hann_made_without_libm() {
        let table = window_table();
        assert_eq!((table[0], table[WINDOW]), (0.0, 0.0));
        assert!((table[WINDOW / 2] - 1.0).abs() < 1e-6);
        for (i, w) in table.iter().enumerate() {
            let want = 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / WINDOW as f64).cos();
            assert!((*w as f64 - want).abs() < 1e-6, "step {i}: {w} for {want}");
        }
        // Read at a grain's own length, between the entries.
        assert_eq!(window_at(&table, 0), 0.0);
        let mid = window_at(&table, window_pos(2_400, 2_400, 4_800));
        assert!((mid - 1.0).abs() < 1e-5, "{mid}");
        let quarter = window_at(&table, window_pos(1_000, 2_000, 4_000));
        assert!((quarter - 0.5).abs() < 1e-4, "{quarter}");
    }
}
