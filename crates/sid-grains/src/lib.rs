//! A granular engine in which a grain is one whole running SID. A grain starts from a
//! checkpoint of the chip taken along a captured tune, follows the tune's own timed
//! writes for its lifetime under a window, and is dropped. Design, rules and steps:
//! agent_docs/plan-granular-sid.md.
//!
//! - [Capture]: the writes of one chip of a tune and checkpoints along them. Made
//!   ahead, off the audio thread: it allocates and runs the whole tune once.
//! - [Engine]: a pool of runners made ahead, grains started by output sample, mixed in
//!   a fixed order. [Engine::process] allocates nothing and takes no snapshot.
//! - [Settings]: taken when a grain starts, but for the shared filter ([Bus]), which
//!   is after the mix, and the cursor's loop ([Settings::bounds]): both in force at
//!   once. What makes a note a burst is taken when the note is held, and the damping
//!   when it is let go.
//!
//! What decides a sample is integer arithmetic and f32/f64 addition and multiplication
//! in a spelled-out order: no libm, no clock, and randomness from generators made of
//! one seed, one for each kind of draw so that a new kind leaves the others' as they were.
//! The same capture, settings, seed and calls give the same samples whatever the block
//! size and whatever the target.
//!
//! A grain's sound before its window is, bit for bit, the stretch of the whole render
//! of the tune with the grain's edit in force from the grain's first sample on (the
//! tests here, and `crates/sid-core/tests/one_grain.rs` for the unmodified case).

use sid_core::filter::{Filter, FilterParams, MODE_BP, MODE_HP, MODE_LP};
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

/// What [Capture::sounding_from] calls sound: see where `loud` is made.
const LOUD_STRETCHES: usize = 8;
const LOUD_SHARE: f32 = 0.08;

/// How many times the output rate the shared filter is clocked at ([Bus]). The loop
/// is the chip's, made for a megahertz: at the output rate itself it does not hold
/// together at a high cutoff. PROVISIONAL: 8 is taken from a test outside this
/// repository that found it stable from 2 up; `the_shared_filter_stays_whole` holds it.
const OVERSAMPLE: u32 = 8;

/// The shared filter's input is kept within this many times the chip's full scale:
/// the input stage's curve turns back past it. PROVISIONAL, like any drive above 1,
/// which is outside what the filter was fitted on.
const BUS_LIMIT: f64 = 1.2;

/// What an edited pulse width is kept between, unless the tune's own is outside:
/// nearer the ends the pulse goes thin and then silent. PROVISIONAL.
const PULSE_LOW: i32 = 0x180;
const PULSE_HIGH: i32 = 0xE80;

/// What [Capture] takes for an arpeggio: a voice whose pitch jumps by at least a
/// ninth part (about two semitones, more than a vibrato or a slide moves in a step)
/// [ARP_JUMPS] times or more, each within a [ARP_GAPS]th of a second of the last.
/// PROVISIONAL: chosen by reasoning about how tunes step a chord, not measured on any.
const ARP_JUMPS: usize = 3;
const ARP_GAPS: u64 = 14;
/// Writes to a voice's two frequency registers this many to a second apart or closer
/// are one change of its pitch.
const ARP_BURSTS: u64 = 500;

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
    /// For each stretch of `peaks`, whether the tune sounds there ([Capture::sounding_from]).
    loud: Vec<bool>,
    /// For each voice the stretches, in cycles and in order, where it plays an
    /// arpeggio ([arpeggios]).
    arps: [Vec<[u64; 2]>; 3],
}

/// Where each voice arpeggiates: from the first jump of a run of them up to the last
/// (see [ARP_JUMPS]).
fn arpeggios(writes: &[RegWrite], clock_hz: u32) -> [Vec<[u64; 2]>; 3] {
    let (gap, burst) = (clock_hz as u64 / ARP_GAPS, clock_hz as u64 / ARP_BURSTS);
    let mut out = [Vec::new(), Vec::new(), Vec::new()];
    for (voice, spans) in out.iter_mut().enumerate() {
        // The pitch after each change of it, with the cycle the change began on.
        let mut changes: Vec<(u64, u16)> = Vec::new();
        let mut reg = [0u8; 2];
        for w in writes.iter().filter(|w| w.addr as usize / 7 == voice && w.addr % 7 < 2 && w.addr < 21) {
            reg[w.addr as usize % 7] = w.val;
            let f = u16::from_le_bytes(reg);
            match changes.last_mut() {
                Some(last) if w.cycle - last.0 <= burst => last.1 = f,
                _ => changes.push((w.cycle, f)),
            }
        }
        let jumps: Vec<u64> = changes
            .windows(2)
            .filter(|p| {
                let (a, b) = (p[0].1 as u32, p[1].1 as u32);
                a > 0 && b > 0 && (b * 8 >= a * 9 || a * 8 >= b * 9)
            })
            .map(|p| p[1].0)
            .collect();
        let mut from = 0;
        for i in 1..=jumps.len() {
            if i == jumps.len() || jumps[i] - jumps[i - 1] > gap {
                if i - from >= ARP_JUMPS {
                    // Up to the last jump, which passes: it may as well be the note after.
                    spans.push([jumps[from], jumps[i - 1]]);
                }
                from = i;
            }
        }
    }
    out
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
        let peaks: Vec<[f32; 2]> = folded.into_iter().map(|pair| if pair[0] > pair[1] { [0.0, 0.0] } else { pair }).collect();
        // Where the tune sounds: its swing over LOUD_STRETCHES stretches from there is
        // more than LOUD_SHARE of the whole capture's. Over several, because one
        // stretch of a low note's flat top has no swing; by the swing, because a 6581's
        // silence is not at zero.
        let swing = |part: &[[f32; 2]]| part.iter().fold(f32::MIN, |m, p| m.max(p[1])) - part.iter().fold(f32::MAX, |m, p| m.min(p[0]));
        let top = if peaks.is_empty() { 0.0 } else { swing(&peaks) };
        let loud = (0..peaks.len()).map(|i| top > 0.0 && swing(&peaks[i..(i + LOUD_STRETCHES).min(peaks.len())]) > top * LOUD_SHARE).collect();
        let arps = arpeggios(&writes, clock_hz);
        Capture { model, clock_hz, hiss, total_cycles, writes, checkpoints, cutoff_hz, peaks, loud, arps }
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

    /// `start`, or where the tune sounds nearest it within `radius` samples either way,
    /// if it is silent at `start`: a sample of a capture `total` samples long. `start`
    /// itself for a capture without peaks, or with no sound that near.
    fn sounding_from(&self, start: u64, radius: u64, total: u64) -> u64 {
        let n = self.loud.len() as u64;
        if n == 0 || radius == 0 {
            return start;
        }
        let at = ((start as u128 * n as u128 / total as u128) as u64).min(n - 1);
        if self.loud[at as usize] {
            return start;
        }
        let sample = |stretch: u64| ((stretch as u128 * total as u128).div_ceil(n as u128) as u64).min(total - 1);
        for d in 1..=(radius as u128 * n as u128 / total as u128) as u64 + 1 {
            if at + d < n && self.loud[(at + d) as usize] {
                return sample(at + d);
            }
            if d <= at && self.loud[(at - d) as usize] {
                return sample(at - d);
            }
        }
        start
    }

    /// Whether `voice` plays an arpeggio on `cycle`.
    fn in_arpeggio(&self, voice: usize, cycle: u64) -> bool {
        let spans = &self.arps[voice];
        let after = spans.partition_point(|s| s[0] <= cycle);
        after > 0 && cycle < spans[after - 1][1]
    }

    /// The stretches, in cycles, where `voice` (0 to 2) plays an arpeggio: what
    /// [Settings::hold_pitch] holds.
    pub fn arpeggios(&self, voice: usize) -> &[[u64; 2]] {
        &self.arps[voice]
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
    /// Added to each voice's 12-bit pulse width.
    pulse: i32,
    /// The tune's writes to a voice's frequency registers are left out while that
    /// voice plays an arpeggio: it stays on the note it has there.
    hold: bool,
    /// The one voice a grain of a note played by its pitch has ([Engine::note_on_at]),
    /// 3 for none, and that voice's frequency register where the grain starts. The
    /// tune's writes to it pass while they stay near that (a vibrato) and are left
    /// out when they do not (the tune's next note): the grain keeps its note.
    anchor_voice: u8,
    anchor: u16,
    /// No voice goes to the grain's own filter, and the filter gives nothing: the
    /// voices as they are, for the engine's shared filter ([Bus]).
    bypass: bool,
}

impl Edit {
    const NONE: Edit = Edit { pitch: ONE, cutoff: 1.0, pulse: 0, hold: false, anchor_voice: 3, anchor: 0, bypass: false };

    fn pulse_width(&self, width: u16) -> u16 {
        let width = (width & 0x0FFF) as i32;
        (width + self.pulse).clamp(width.min(PULSE_LOW), width.max(PULSE_HIGH)) as u16
    }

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
    /// What puts a grain there ([Place]). PROVISIONAL, as the next.
    pub place: Place,
    /// With a number, a grain is two chips started on the same sample of the tune,
    /// one on the left side alone and one on the right, this many cents apart (half
    /// down, half up, 1200 at most): two oscillators that drift against each other
    /// where a pan only places one. The grain's place sets the balance of the two.
    /// Each counts as a grain for the limit, the count and the views; with one chip
    /// free, the grain is one chip as at 0.
    pub twin_cents: u32,
    /// The share of a grain its window takes to rise, 0 to 1: a half is the Hann
    /// window, less is a grain that starts fast and dies away long, 0 one that starts
    /// at full level (with the click that is).
    pub attack: f32,
    /// How uneven the grains' spacing is, 0 to 1: the share of the even gap each gap
    /// may be shorter or longer by. At 0 the grains come as a steady pulse, which has
    /// a pitch of its own at the density.
    pub jitter: f32,
    /// The share of a grain its window takes to fall, at its end, 0 to 1, and no more
    /// than the attack leaves. 1, the default, is all of that: a window that rises
    /// and falls and has no top. Less leaves a flat top between the two, so that a
    /// grain as long as a note plays the note as it was captured; 0 ends at full
    /// level (with the click that is). PROVISIONAL, as the three below.
    pub release: f32,
    /// With a number, a held note is that many grains and then nothing until it is
    /// held again ([Engine::note_on] of its id, held or not, starts the grains
    /// again): a key struck, where 0 is a key that goes on starting grains at the
    /// density. Taken when the note is held, with the strum. The first on the next
    /// sample; the density has no part in the others ([Settings::strum]). Let go
    /// before they have all started, the note still starts the rest
    /// ([Engine::note_off]), and its place of the [NOTES] is taken until then.
    pub burst: u32,
    /// The samples a burst's starts are laid over, the first at once: even steps,
    /// each longer or shorter by the jitter's share. 0 is all on one sample.
    pub strum: u32,
    /// With a number, a note let go takes its grains with it: they fade to nothing
    /// over this many samples and their chips are free. 0: they play to their ends.
    /// Taken when the note is let go.
    pub damp: u32,
    /// A grain that would start where the tune is silent starts where it sounds nearest
    /// instead, within the scatter. Needs a capture with peaks; without, nothing.
    pub seek_sound: bool,
    /// How many of the three voices a grain plays: 1 or 2, drawn for each grain, the
    /// others left out of its mix (they still sync and ring-modulate). Anything else
    /// is all three. A voice with its gate on is kept before one without.
    pub voices: u8,
    /// Added to every voice's 12-bit pulse width, for every grain.
    pub pulse_offset: i32,
    /// Each grain's own change of the pulse width on top, within this much either way.
    pub pulse_scatter: u32,
    /// A voice that plays an arpeggio stays, in a grain, on the note it has where the
    /// grain starts or where the arpeggio does, until the arpeggio is over: stepping
    /// the pitch many times a second makes a cloud of grains flutter, and held, each
    /// grain has one note of the chord. The other voices follow the tune. What an
    /// arpeggio is: [Capture::arpeggios].
    pub hold_pitch: bool,
    /// The filter all grains share. Unlike the rest it is in force at once.
    pub bus: Bus,
    /// The stretch of the capture the cursor loops in, as its first sample and the
    /// one after its last: the scan wraps from the end to the start on the sample,
    /// and a grain starts inside it whatever the scatter and its note's position say,
    /// held at the edge and not wrapped. A grain that starts there still runs its
    /// length, past the end. None is the whole capture. In force at once: a cursor
    /// outside is held to the nearer edge. Kept inside the capture, and at least one
    /// sample long.
    pub bounds: Option<[u64; 2]>,
    /// A grain's level.
    pub level: f32,
}

/// What a grain's place between the sides follows, as far as [Settings::spread] lets it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Place {
    /// A draw for each grain.
    #[default]
    Random,
    /// The voices the grain plays ([Settings::voices]): the first on the left, the
    /// second in the middle, the third on the right, a grain of two between its two.
    /// A grain of all three is in the middle.
    Voice,
    /// The grain's note: two octaves under the capture's own pitch, or under the C
    /// of MIDI note 60 for a note by its pitch, is the left end, two above the right.
    /// A grain of no note is in the middle.
    Pitch,
}

/// One filter of the chip's kind for each output side, after the grains are mixed:
/// with it on, a grain's voices go past its own filter (the routing and mode bits of
/// its chip cleared from its first sample on) and all of them meet in this one, so
/// that the grains distort against each other as the voices of one chip do.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Bus {
    pub on: bool,
    /// Cutoff, resonance and mode are the tune's own where the cursor is, the cutoff
    /// moved by [Settings::cutoff_cents]; where the tune has no filter mode on, the
    /// mix passes as it is. Without, they are the three below.
    pub follow: bool,
    /// The 11-bit cutoff register.
    pub cutoff: u16,
    /// The resonance nibble.
    pub resonance: u8,
    /// `sid_core::filter`'s mode bits.
    pub mode: u8,
    /// The mix times this into the filter, and divided by it after: how hard the
    /// filter's input stage is driven. 1 is the level of one chip.
    pub drive: f32,
    /// The right side's cutoff over the left's, in cents: half down on the left and
    /// half up on the right, through the chip model's curve. 0 is one cutoff.
    /// PROVISIONAL.
    pub split_cents: i32,
}

impl Default for Bus {
    fn default() -> Bus {
        Bus { on: false, follow: true, cutoff: 1024, resonance: 8, mode: MODE_LP, drive: 1.0, split_cents: 0 }
    }
}

impl Default for Settings {
    fn default() -> Settings {
        Settings { frozen: false, scan: ONE / 4, length: 12_000, density: 16 * ONE, scatter: 0, pitch_cents: 0, detune_cents: 0, cutoff_cents: 0, spread: 0.0, place: Place::Random, twin_cents: 0, attack: 0.5, jitter: 0.0, release: 1.0, burst: 0, strum: 0, damp: 0, seek_sound: false, voices: 3, pulse_offset: 0, pulse_scatter: 0, hold_pitch: false, bus: Bus::default(), bounds: None, level: 0.5 }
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
    /// `cents` is the note itself, from MIDI note 0 ([Engine::note_on_at]).
    absolute: bool,
    level: f32,
    /// Where its grains start, in capture samples from the cursor ([Engine::note_position]).
    offset: i64,
    /// As [Engine::due] and [Engine::next], for this note's grains.
    due: u64,
    next: u64,
    /// A note of so many grains ([Settings::burst]): those still to start, the
    /// samples until the next of them, and the even step between two.
    burst: bool,
    left: u32,
    wait: u64,
    step: u64,
}

impl Note {
    /// Held, or let go with grains of its burst still to start: its place is taken.
    fn live(&self) -> bool {
        self.held || self.burst && self.left > 0
    }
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
    /// The voices left out of it, bit 0 for voice 1, and what is added to its pulse widths.
    pub muted: u8,
    pub pulse: i32,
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
    /// The voices left out of the mix.
    muted: u8,
    pan: f32,
    gain: [f32; 2],
    /// Samples the window rises for ([rise_of]) and falls for ([fall_of]).
    rise: u32,
    fall: u32,
    /// The note it was started for, and once that is let go with [Settings::damp],
    /// the samples it still has and the samples the fade is long.
    owner: Option<u32>,
    fade: Option<(u32, u32)>,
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

    fn enqueue_pulse(&mut self, voice: usize, cycle: u64) {
        let width = self.edit.pulse_width(u16::from_le_bytes([self.registers[voice * 7 + 2], self.registers[voice * 7 + 3]]));
        self.runner.enqueue(cycle, voice as u8 * 7 + 2, width as u8);
        self.runner.enqueue(cycle, voice as u8 * 7 + 3, (width >> 8) as u8);
    }

    /// The routing and mode registers with no voice routed and no mode on. Voice 3's
    /// off bit goes too if the voice was routed: on the chip it silences the voice
    /// only when it goes past the filter, so a routed one would vanish here.
    /// As values: a grain's first such write is held, the later ones are queued.
    fn bypassed(registers: &[u8; 25]) -> (u8, u8) {
        let (routing, mode) = (registers[0x17], registers[0x18]);
        (routing & 0xF0, mode & if routing & 0x04 != 0 { 0x0F } else { 0x8F })
    }

    /// [Self::bypassed] of a write the tune makes after the branch, at its cycle.
    fn enqueue_bypass(&mut self, cycle: u64) {
        let (routing, mode) = Self::bypassed(&self.registers);
        self.runner.enqueue(cycle, 0x17, routing);
        self.runner.enqueue(cycle, 0x18, mode);
    }

    /// Whether the pitch `voice` is being given by the write at `cycle`, once the
    /// writes that belong with it are in, is within a semitone of the grain's anchor.
    fn near_anchor(&self, capture: &Capture, voice: usize, cycle: u64) -> bool {
        let mut reg = [self.registers[voice * 7], self.registers[voice * 7 + 1]];
        let burst = capture.clock_hz as u64 / ARP_BURSTS;
        for w in capture.writes[self.next_write..].iter().take_while(|w| w.cycle - cycle <= burst) {
            if w.addr < 21 && w.addr as usize / 7 == voice && w.addr % 7 < 2 {
                reg[w.addr as usize % 7] = w.val;
            }
        }
        let (f, a) = (u16::from_le_bytes(reg) as u32, self.edit.anchor as u32);
        f * 16 >= a * 15 && f * 16 <= a * 17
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
            if edited && w.addr < 21 && w.addr % 7 < 2 && w.addr / 7 == self.edit.anchor_voice {
                if self.near_anchor(capture, w.addr as usize / 7, w.cycle) {
                    self.enqueue_frequency(w.addr as usize / 7, w.cycle);
                }
            } else if edited && self.edit.hold && w.addr < 21 && w.addr % 7 < 2 {
                // In an arpeggio, kept in `registers` only: the voice stays where it
                // was. Out of one, both bytes: the chip may have missed the other.
                if !capture.in_arpeggio(w.addr as usize / 7, w.cycle) {
                    self.enqueue_frequency(w.addr as usize / 7, w.cycle);
                }
            } else if edited && self.edit.pitch != ONE && w.addr < 21 && w.addr % 7 < 2 {
                self.enqueue_frequency(w.addr as usize / 7, w.cycle);
            } else if edited && self.edit.pulse != 0 && w.addr < 21 && (w.addr % 7 == 2 || w.addr % 7 == 3) {
                self.enqueue_pulse(w.addr as usize / 7, w.cycle);
            } else if edited && self.edit.bypass && (w.addr == 0x17 || w.addr == 0x18) {
                self.enqueue_bypass(w.cycle);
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
    /// and `edit` in force from that sample on, with `voices` of its three in the mix
    /// from there, picked by `draw` ([Settings::voices]). With `target` and one voice,
    /// the edit's pitch is what takes that voice from the frequency register it has
    /// there to `target`, and the voice is anchored. Whatever it played or had queued
    /// is gone.
    fn begin(&mut self, capture: &Capture, rate: u32, start: u64, edit: Edit, voices: u8, draw: u32, target: Option<f64>) {
        let settle = resync_settle_samples(rate) as u64;
        // The latest checkpoint that leaves the settle before the grain. Tested before
        // subtracting: a grain near the start has none, and starts from cycle zero.
        let from = if start < settle { 0 } else { capture.checkpoints.partition_point(|p| capture.sample_of(p.cycle, rate) <= start - settle).saturating_sub(1) };
        let p = &capture.checkpoints[from];
        // Drops the queued writes; keeps the resampler's history, which the settle
        // replaces. With no room to settle the history has to be empty, as a new
        // runner's is: checkpoint zero is the chip at cycle zero.
        // The history is the tune's, all three voices of it: a restore puts the
        // runner's own muting back on the chip.
        self.runner.set_muted(0);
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
        self.muted = left_out(&self.registers, voices, draw);
        if let (Some(target), 2) = (target, self.muted.count_ones()) {
            let voice = (!self.muted & 0x07).trailing_zeros() as usize;
            let now = u16::from_le_bytes([self.registers[voice * 7], self.registers[voice * 7 + 1]]);
            // A voice at zero has no pitch to move.
            if now > 0 {
                self.edit.pitch = (target / now as f64 * ONE as f64 + 0.5).clamp(1.0, u32::MAX as f64) as u32;
                self.edit.anchor_voice = voice as u8;
                self.edit.anchor = now;
            }
        }
        let edit = self.edit;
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
        if edit.pulse != 0 {
            for voice in 0..3 {
                self.enqueue_pulse(voice, self.branch);
            }
        }
        if edit.bypass {
            // The engine's own doing, not the tune's: held, so that the voices' DC
            // leaving the filter makes no step under every grain's attack
            // ([sid_core::Sid::write_held]). The runner stands at the branch.
            let (routing, mode) = Self::bypassed(&self.registers);
            self.runner.write_held(0x17, routing);
            self.runner.write_held(0x18, mode);
        }
        self.runner.set_muted(self.muted);
    }
}

/// The voices a grain leaves out, as [SidRunner::set_muted] takes them, when it plays
/// `voices` of the three as the registers stand where it starts. A voice sounds here
/// if its gate is on and it has a waveform; what is kept is drawn from those that do
/// and what is left out from those that do not, as far as there are any.
fn left_out(registers: &[u8; 25], voices: u8, draw: u32) -> u8 {
    if voices != 1 && voices != 2 {
        return 0;
    }
    let sounds = |v: usize| registers[v * 7 + 4] & 0x01 != 0 && registers[v * 7 + 4] & 0xF0 != 0;
    // Keep one of the sounding, or leave out one of the silent.
    let want = voices == 1;
    let among = (0..3).filter(|&v| sounds(v) == want).count() as u32;
    let pick = if among == 0 { draw % 3 } else { (0..3).filter(|&v| sounds(v) == want).nth((draw % among) as usize).unwrap() as u32 };
    if want { 0x07 & !(1 << pick) } else { 1 << pick }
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
    /// The generator of what a grain changes in the chip (its voices, its pulse
    /// width), apart for the same reason.
    change_seed: u32,
    /// The shared filter of each side ([Bus]).
    bus: [Filter; 2],
    /// Samples since the engine started, modulo [CHUNK], and the tune's cutoff,
    /// resonance and mode as read where the cursor was when that was last zero: a
    /// following shared filter changes on samples counted from the start, not on
    /// where the caller's blocks end.
    phase: usize,
    follow: (u16, u8, u8),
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
                Slot { runner, active: false, serial: 0, sample: 0, start: 0, branch: 0, age: 0, length: 0, next_write: 0, registers: [0; 25], edit: Edit::NONE, muted: 0, pan: 0.5, gain: [0.0; 2], rise: 0, fall: 0, owner: None, fade: None, shape: [[0.0; 2]; SHAPE], scope: [0.0; SCOPE] }
            })
            .collect();
        // The first grain is due on the first sample.
        let due = (rate as u64) << 16;
        let limit = slots.len();
        let params = match capture.model {
            ChipModel::Mos6581 => FilterParams::mos6581(),
            ChipModel::Mos8580 => FilterParams::mos8580(),
        };
        let bus = Filter::with_clock(params, rate.saturating_mul(OVERSAMPLE));
        let bus = [bus.clone(), bus];
        Engine { capture, rate, settings: Settings::default(), slots, limit, window: window_table(), tuning: Tuning::new(), cursor: 0, due, next: due, gap_seed: (seed ^ 0x9E37_79B9).max(1), change_seed: (seed ^ 0x7F4A_7C15).max(1), bus, phase: 0, follow: (0, 0, 0), gated: false, notes: [Note { held: false, id: 0, cents: 0, absolute: false, level: 0.0, offset: 0, due: 0, next: 0, burst: false, left: 0, wait: 0, step: 0 }; NOTES], seed: seed.max(1), started: 0, dropped: 0 }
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
        self.hold_note(id, cents, false, level);
    }

    /// [Engine::note_on] for a note played by its pitch, whatever the tune plays:
    /// `cents` from MIDI note 0 (6900 is the A of 440 Hz). Each of its grains has one
    /// voice of the three ([Settings::voices] as 1), moved so that the pitch that
    /// voice has where the grain starts is the note's, with the settings' pitch and
    /// detune on top, and kept there when the tune goes on to another note.
    pub fn note_on_at(&mut self, id: u32, cents: i32, level: f32) {
        self.hold_note(id, cents, true, level);
    }

    fn hold_note(&mut self, id: u32, cents: i32, absolute: bool, level: f32) {
        let at = self.notes.iter().position(|n| n.live() && n.id == id).or_else(|| self.notes.iter().position(|n| !n.live()));
        if let Some(at) = at {
            let even = (self.rate as u64) << 16;
            // Held again in place it keeps its stream and its position; a new note has neither.
            let (due, next, offset) = if self.notes[at].held { (self.notes[at].due, self.notes[at].next, self.notes[at].offset) } else { (even, even, 0) };
            // A burst is a key struck: struck again its grains start again, in place or not.
            let (burst, strum) = (self.settings.burst, self.settings.strum);
            let step = strum as u64 / (burst.max(2) - 1) as u64;
            self.notes[at] = Note { held: true, id, cents, absolute, level: level.max(0.0), offset, due, next, burst: burst > 0, left: burst, wait: 0, step };
        }
    }

    /// Where the grains of the held note `id` start: `offset` capture samples from
    /// the cursor, either way, with the scatter round that. Zero, which a note has
    /// when it is first held, is the cursor itself. For the grains that start from
    /// now on, like the settings; pitch and level are not touched, so it can be
    /// called as often as a position moves. A start is kept inside the capture as a
    /// scattered one is: held at its first or last sample, never wrapped. Nothing for
    /// an id that is not held, and nothing is heard of it without [Engine::set_gated].
    pub fn note_position(&mut self, id: u32, offset: i64) {
        for n in self.notes.iter_mut().filter(|n| n.live() && n.id == id) {
            n.offset = offset;
        }
    }

    /// Let a note go: no more grains start for it, but those a burst still has to
    /// start ([Settings::burst]): a key struck sounds whole however short it is held.
    /// Those that sound are its release. With [Settings::damp] they fade out over
    /// that long instead, and what a burst had left is not started.
    pub fn note_off(&mut self, id: u32) {
        let damp = self.settings.damp;
        for n in self.notes.iter_mut().filter(|n| n.id == id) {
            n.held = false;
            if damp > 0 {
                n.left = 0;
            }
        }
        if damp > 0 {
            for slot in self.slots.iter_mut().filter(|slot| slot.active && slot.owner == Some(id) && slot.fade.is_none()) {
                slot.fade = Some((damp, damp));
            }
        }
    }

    /// Put the cursor on a sample of the capture, held inside [Settings::bounds].
    pub fn seek(&mut self, sample: u64) {
        let (from, to) = self.span();
        self.cursor = sample.clamp(from, to - 1) << 16;
    }

    /// [Settings::bounds] as they are in force: inside the capture, a sample at least.
    fn span(&self) -> (u64, u64) {
        let total = self.capture.samples(self.rate);
        match self.settings.bounds {
            Some([from, to]) => {
                let from = from.min(total - 1);
                (from, to.clamp(from + 1, total))
            }
            None => (0, total),
        }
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
            chip, serial: s.serial, start: s.start, start_cycle: s.branch, age: s.age, length: s.length, pitch: s.edit.pitch, cutoff: s.edit.cutoff, pan: s.pan, muted: s.muted, pulse: s.edit.pulse })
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
        let rise = rise_of(self.settings.attack, length);
        window_at(&self.window, window_pos(age, rise, fall_of(self.settings.release, rise, length), length))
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
    /// the settings' pitch (with `absolute`, from MIDI note 0: [Engine::note_on_at]),
    /// at `level` times their level, `offset` samples from the cursor. Returns what
    /// `due` has to reach for the grain after it.
    fn start_grain(&mut self, cents: i32, absolute: bool, level: f32, offset: i64, owner: Option<u32>) -> u64 {
        // One draw for the gap for each grain that was due, started or not.
        self.gap_seed ^= self.gap_seed << 13;
        self.gap_seed ^= self.gap_seed >> 17;
        self.gap_seed ^= self.gap_seed << 5;
        let even = (self.rate as u64) << 16;
        // `as` takes NaN to zero. In integers from here: no gap depends on the host.
        let share = (self.settings.jitter.clamp(0.0, 1.0) * 65_536.0) as u64;
        let span = (even * share) >> 16;
        let next = (even - span + ((2 * span * (self.gap_seed >> 16) as u64) >> 16)).max(even / 16);
        // And two for what the grain changes in its chip.
        let mut change = || {
            self.change_seed ^= self.change_seed << 13;
            self.change_seed ^= self.change_seed >> 17;
            self.change_seed ^= self.change_seed << 5;
            self.change_seed
        };
        let (voice_draw, pulse_draw) = (change() >> 8, change() >> 8);
        let s = self.settings;
        let total = self.capture.samples(self.rate);
        // Always the same three draws, in this order, whatever the settings.
        let scatter = self.random_within(s.scatter);
        let detune = self.random_within(s.detune_cents.min(12_000));
        let side = self.random() as f32 * (1.0 / 4_294_967_296.0) - 0.5;
        // Counted over all the chips: one that sounds past a lowered limit is in use.
        let room = self.limit.saturating_sub(self.slots.iter().filter(|slot| slot.active).count());
        let mut open = self.slots[..self.limit].iter().enumerate().filter(|(_, slot)| !slot.active).map(|(at, _)| at);
        let twin = s.twin_cents.min(1200) as i32;
        let (first, second) = (open.next().filter(|_| room >= 1), open.next().filter(|_| room >= 2 && twin > 0));
        let Some(first) = first else {
            self.dropped += 1;
            return next;
        };
        // The note's distance from the middle of [Place::Pitch].
        let key = if absolute { cents.saturating_sub(6_000) } else { cents };
        let (from, to) = self.span();
        let start = ((self.cursor >> 16) as i64).saturating_add(offset).saturating_add(scatter).clamp(from as i64, to as i64 - 1) as u64;
        let start = if s.seek_sound { self.capture.sounding_from(start, s.scatter as u64, total).clamp(from, to - 1) } else { start };
        // At the end of the capture a grain is shorter, and windowed over what it has.
        let length = (s.length.max(1) as u64).min(total - start) as u32;
        let cents = s.pitch_cents.saturating_add(cents).saturating_add(detune as i32);
        let level = s.level * level;
        let within = s.pulse_scatter.min(4095);
        let pulse = s.pulse_offset.clamp(-4095, 4095) + (pulse_draw % (2 * within + 1)) as i32 - within as i32;
        // Under the shared filter the grain's own is out of the way, and the cutoff
        // setting is the shared one's.
        let cutoff = if s.cutoff_cents == 0 || s.bus.on { 1.0 } else { self.tuning.ratio(s.cutoff_cents) };
        // One chip, or two with the cents between them: the left one first.
        let chips = [Some((first, if second.is_some() { -(twin / 2) } else { 0 }, second.map(|_| 0))), second.map(|slot| (slot, twin - twin / 2, Some(1)))];
        let mut pan = 0.5;
        for (slot, shift, half) in chips.into_iter().flatten() {
            let cents = cents.saturating_add(shift);
            // A note by its pitch: the frequency register the note is on this chip's
            // clock, for the grain to take its voice to. 440 Hz is MIDI note 69.
            let target = absolute.then(|| 440.0 * self.tuning.ratio(cents.saturating_sub(6_900)) * 16_777_216.0 / self.capture.clock_hz as f64);
            let pitch = if absolute { ONE } else { self.tuning.ratio_fixed(cents) };
            let edit = Edit { pitch, cutoff, pulse, hold: s.hold_pitch, bypass: s.bus.on, ..Edit::NONE };
            let serial = self.started;
            self.started += 1;
            let slot = &mut self.slots[slot];
            slot.begin(&self.capture, self.rate, start, edit, if absolute { 1 } else { s.voices }, voice_draw, target);
            if half != Some(1) {
                // Both chips of a pair leave the same voices out: one place for the two.
                let side = match s.place {
                    Place::Random => side,
                    Place::Voice => voice_side(slot.muted),
                    Place::Pitch => (key as f32 / 4_800.0).clamp(-0.5, 0.5),
                };
                pan = (0.5 + side * s.spread.clamp(0.0, 1.0)).clamp(0.0, 1.0);
            }
            // Full on both sides in the middle, one side falling away from it.
            let both = [level * (2.0 * (1.0 - pan)).min(1.0), level * (2.0 * pan).min(1.0)];
            slot.active = true;
            slot.serial = serial;
            slot.age = 0;
            slot.length = length;
            (slot.pan, slot.gain) = match half {
                None => (pan, both),
                Some(0) => (0.0, [both[0], 0.0]),
                Some(_) => (1.0, [0.0, both[1]]),
            };
            slot.rise = rise_of(s.attack, length);
            slot.fall = fall_of(s.release, slot.rise, length);
            slot.owner = owner;
            slot.fade = None;
            slot.shape = [[0.0; 2]; SHAPE];
            slot.scope = [0.0; SCOPE];
        }
        next
    }

    /// The next `left.len()` samples. The two slices must be of one length.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        assert!(left.len() == right.len());
        left.fill(0.0);
        right.fill(0.0);
        let (from, to) = self.span();
        let (from, to) = (from << 16, to << 16);
        self.cursor = self.cursor.clamp(from, to - 1);
        let mut done = 0;
        while done < left.len() {
            if self.gated {
                // The notes in the order of their places: one order, one output.
                if let Some(at) = self.notes.iter().position(|n| if n.burst { n.left > 0 && n.wait == 0 } else { n.held && n.due >= n.next }) {
                    let note = self.notes[at];
                    let next = self.start_grain(note.cents, note.absolute, note.level, note.offset, Some(note.id));
                    let even = (self.rate as u64) << 16;
                    let n = &mut self.notes[at];
                    if note.burst {
                        // The rest over the strum, each gap uneven by what the
                        // stream's would be.
                        n.left -= 1;
                        n.wait = (note.step as u128 * next as u128 / even as u128) as u64;
                    } else {
                        n.due -= note.next;
                        n.next = next;
                    }
                    continue;
                }
            } else if self.due >= self.next {
                self.due -= self.next;
                self.next = self.start_grain(0, false, 1.0, 0, None);
                continue;
            }
            // Up to the sample the next grain is due on, and no more than a chunk.
            let density = self.settings.density as u64;
            let stream = |due: u64, next: u64| if density == 0 { u64::MAX } else { (next - due).div_ceil(density) };
            let to_next = if self.gated {
                let wait = |n: &Note| if !n.burst { stream(n.due, n.next) } else if n.left > 0 { n.wait } else { u64::MAX };
                self.notes.iter().filter(|n| n.live()).map(wait).min().unwrap_or(u64::MAX)
            } else {
                stream(self.due, self.next)
            };
            if self.phase == 0 {
                let reg = self.capture.registers_near(self.capture.cycle_of(self.cursor >> 16, self.rate));
                self.follow = ((reg[0x16] as u16) << 3 | (reg[0x15] & 7) as u16, reg[0x17] >> 4, reg[0x18] & (MODE_LP | MODE_BP | MODE_HP));
            }
            let n = (left.len() - done).min(CHUNK - self.phase).min(to_next.min(CHUNK as u64) as usize);
            self.phase = (self.phase + n) % CHUNK;
            let (l, r) = (&mut left[done..done + n], &mut right[done..done + n]);
            let mut raw = [0.0f32; CHUNK];
            for slot in self.slots.iter_mut().filter(|slot| slot.active) {
                let m = n.min((slot.length - slot.age) as usize);
                let m = slot.fade.map_or(m, |(left, _)| m.min(left as usize));
                slot.render(&self.capture, self.rate, &mut raw[..m]);
                for i in 0..m {
                    slot.scope[(slot.age as usize + i) % SCOPE] = raw[i];
                    let x = raw[i] * window_at(&self.window, window_pos(slot.age + i as u32, slot.rise, slot.fall, slot.length));
                    let x = slot.fade.map_or(x, |(left, of)| x * ((left - i as u32) as f32 / of as f32));
                    let pair = &mut slot.shape[((slot.age as u64 + i as u64) * SHAPE as u64 / slot.length as u64) as usize];
                    *pair = [pair[0].min(x), pair[1].max(x)];
                    l[i] += x * slot.gain[0];
                    r[i] += x * slot.gain[1];
                }
                slot.age += m as u32;
                slot.fade = slot.fade.map(|(left, of)| (left - m as u32, of));
                slot.active = slot.age < slot.length && slot.fade.is_none_or(|(left, _)| left > 0);
            }
            self.shared_filter(l, r);
            if self.gated {
                for note in self.notes.iter_mut().filter(|n| n.live()) {
                    if note.burst {
                        note.wait = note.wait.saturating_sub(n as u64);
                    } else {
                        note.due += density * n as u64;
                    }
                }
            } else {
                self.due += density * n as u64;
            }
            if !self.settings.frozen {
                let cursor = self.cursor + self.settings.scan as u64 * n as u64;
                self.cursor = if cursor >= to { from + (cursor - from) % (to - from) } else { cursor };
            }
            done += n;
        }
    }
}

impl Engine {
    /// The mix of a chunk through the shared filter, if it is on ([Bus]). The input is
    /// held over the [OVERSAMPLE] steps of a sample and the last step's output taken:
    /// the filter as it answers a signal made of steps, with nothing folded back but
    /// what its own distortion makes above half the rate.
    fn shared_filter(&mut self, left: &mut [f32], right: &mut [f32]) {
        let b = self.settings.bus;
        if !b.on {
            return;
        }
        let (fc, res, mode) = if b.follow {
            let (fc, res, mode) = self.follow;
            let fc = if self.settings.cutoff_cents == 0 { fc } else { self.capture.cutoff_shifted(fc, self.tuning.ratio(self.settings.cutoff_cents)) };
            (fc, res, mode)
        } else {
            (b.cutoff.min(2047), b.resonance.min(15), b.mode & (MODE_LP | MODE_BP | MODE_HP))
        };
        if mode == 0 {
            return;
        }
        // The chip's full scale: what three voices at their loudest are to its filter.
        const SCALE: f64 = 3.0 * 2048.0 * 255.0;
        // Not a number is 1.
        let drive = if b.drive > 0.0 { b.drive.clamp(0.05, 16.0) as f64 } else { 1.0 };
        let back = 1.0 / (SCALE * drive);
        // Half the split down on the left, the rest up on the right.
        let split = b.split_cents.clamp(-4_800, 4_800);
        let cutoffs = if split == 0 { [fc; 2] } else { [-(split / 2), split - split / 2].map(|cents| self.capture.cutoff_shifted(fc, self.tuning.ratio(cents))) };
        for ((filter, side), fc) in self.bus.iter_mut().zip([left, right]).zip(cutoffs) {
            for x in side.iter_mut() {
                let input = (*x as f64 * drive).clamp(-BUS_LIMIT, BUS_LIMIT) * SCALE;
                let mut y = 0.0;
                for _ in 0..OVERSAMPLE {
                    y = filter.clock(input, fc, res, mode);
                }
                *x = (y * back) as f32;
            }
        }
    }
}

/// Where the voices a grain plays put it, from -0.5 (the first voice alone) to 0.5 (the
/// third): the middle of those not in `muted`, and of all three when none is left.
fn voice_side(muted: u8) -> f32 {
    let kept = (0..3).filter(|v| muted >> v & 1 == 0);
    let (sum, n) = kept.fold((0.0, 0), |(sum, n), v| (sum + (v as f32 - 1.0) * 0.5, n + 1));
    if n == 0 { 0.0 } else { sum / n as f32 }
}

/// The samples of a grain `length` long its window rises for, at this attack.
fn rise_of(attack: f32, length: u32) -> u32 {
    // `as` takes NaN to zero.
    ((attack.clamp(0.0, 1.0) as f64 * length as f64 + 0.5) as u32).min(length)
}

/// The samples of a grain `length` long its window falls for at its end, at this
/// release ([Settings::release]): no more than the `rise` leaves. Not a number is all of that.
fn fall_of(release: f32, rise: u32, length: u32) -> u32 {
    let rest = length - rise.min(length);
    if release.is_nan() {
        return rest;
    }
    ((release.clamp(0.0, 1.0) as f64 * length as f64 + 0.5) as u32).min(rest)
}

/// Where in the window's table sample `age` of a grain is, 32.32 in table steps: the
/// table's first half over the `rise` samples, its middle (the top) until the last
/// `fall`, its second half over those.
fn window_pos(age: u32, rise: u32, fall: u32, length: u32) -> u64 {
    const HALF: u64 = (WINDOW as u64 / 2) << 32;
    let top = length.saturating_sub(fall).max(rise);
    if age < rise {
        age as u64 * (HALF / rise as u64)
    } else if age < top {
        HALF
    } else {
        HALF + (age - top) as u64 * (HALF / (length.saturating_sub(top)).max(1) as u64)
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
                if (edit.pitch != ONE || (edit.hold && which.is_some())) && which.map_or(true, |a| a < 21 && a / 7 == voice) {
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
            for voice in 0..3u8 {
                if edit.pulse != 0 && which.map_or(true, |a| a < 21 && a / 7 == voice) {
                    let w = edit.pulse_width(reg[voice as usize * 7 + 2] as u16 | (reg[voice as usize * 7 + 3] as u16) << 8);
                    out.push(RegWrite { cycle, addr: voice * 7 + 2, val: w as u8 });
                    out.push(RegWrite { cycle, addr: voice * 7 + 3, val: (w >> 8) as u8 });
                }
            }
            // At the branch the bypass is a held write, not one of the list ([whole_edited]).
            if edit.bypass && which.is_some_and(|a| a == 0x17 || a == 0x18) {
                out.push(RegWrite { cycle, addr: 0x17, val: reg[0x17] & 0xF0 });
                out.push(RegWrite { cycle, addr: 0x18, val: reg[0x18] & if reg[0x17] & 4 != 0 { 0x0F } else { 0x8F } });
            }
        };
        let mut branched = false;
        for w in &capture.writes {
            if !branched && w.cycle >= branch {
                pairs(&reg, branch, None, &mut out);
                branched = true;
            }
            reg[w.addr as usize] = w.val;
            let is_edited = ((edit.pitch != ONE || edit.hold) && w.addr < 21 && w.addr % 7 < 2)
                || (edit.cutoff != 1.0 && (w.addr == 0x15 || w.addr == 0x16))
                || (edit.pulse != 0 && w.addr < 21 && (w.addr % 7 == 2 || w.addr % 7 == 3))
                || (edit.bypass && (w.addr == 0x17 || w.addr == 0x18));
            if branched && edit.hold && w.addr < 21 && w.addr % 7 < 2 && capture.in_arpeggio(w.addr as usize / 7, w.cycle) {
                continue;
            }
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

    /// The tune with `edit` in force from sample `start` on, rendered whole. A bypass
    /// is made at the branch as the engine makes it: held ([sid_core::Sid::write_held]).
    fn whole_edited(capture: &Capture, start: u64, edit: Edit, rate: u32) -> Vec<f32> {
        let branch = capture.cycle_of(start, rate);
        let writes = edited(capture, branch, edit);
        if !edit.bypass {
            return whole(capture, &writes, rate);
        }
        let mut runner = SidRunner::with_clock(capture.model, rate, capture.clock_hz);
        runner.set_noise_floor(capture.hiss);
        for w in &writes {
            runner.enqueue(w.cycle, w.addr, w.val);
        }
        let mut out = vec![0.0f32; (capture.total_cycles * rate as u64 / capture.clock_hz as u64) as usize];
        let (before, after) = out.split_at_mut(start as usize);
        runner.process(before);
        assert_eq!(runner.cycle(), branch);
        let mut reg = [0u8; 25];
        for w in capture.writes.iter().take_while(|w| w.cycle < branch) {
            reg[w.addr as usize] = w.val;
        }
        let (routing, mode) = Slot::bypassed(&reg);
        runner.write_held(0x17, routing);
        runner.write_held(0x18, mode);
        runner.process(after);
        out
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
                        let edit = match round % 8 {
                            0 => Edit::NONE,
                            1 => Edit { pitch: tuning.ratio_fixed(700), ..Edit::NONE },
                            2 => Edit { cutoff: tuning.ratio(-1900), ..Edit::NONE },
                            3 => Edit { pitch: tuning.ratio_fixed(-1200 + 31), cutoff: tuning.ratio(1200), ..Edit::NONE },
                            4 => Edit { pulse: 700, bypass: true, ..Edit::NONE },
                            5 => Edit { pitch: tuning.ratio_fixed(300), pulse: -2_500, bypass: true, ..Edit::NONE },
                            6 => Edit { hold: true, ..Edit::NONE },
                            _ => Edit { pitch: tuning.ratio_fixed(-500), hold: true, ..Edit::NONE },
                        };
                        let len = (1 + next(&mut seed) as u64 % 2_500).min(last + 1 - start) as usize;
                        let what = format!("{model:?}, clock {clock_hz}, {rate} Hz, from {start}, {edit:?}");
                        let capture = &engine.capture;
                        let slot = &mut engine.slots[0];
                        slot.begin(capture, rate, start, edit, 3, 0, None);
                        let mut grain = vec![0.0f32; len];
                        for part in grain.chunks_mut(1 + round * 13) {
                            slot.render(capture, rate, part);
                        }
                        let want = if edit == Edit::NONE { reference.clone() } else { whole_edited(capture, start, edit, rate) };
                        for (i, (a, b)) in grain.iter().zip(&want[start as usize..]).enumerate() {
                            assert_eq!(a.to_bits(), b.to_bits(), "{what}: sample {i} of the grain");
                        }
                        assert_eq!(want[..start as usize], reference[..start as usize], "{what}: the history is the tune's");
                    }
                }
            }
        }
    }

    /// Voice 1 steps through a chord every frame for a second and then plays single
    /// notes; voice 2 plays notes a quarter of a second long with a vibrato.
    fn arpeggio_writes() -> Vec<RegWrite> {
        let frame = PAL_CLOCK_HZ as u64 / 50;
        let mut out = vec![RegWrite { cycle: 0, addr: 0x18, val: 0x0F }];
        for (voice, wave) in [(0u8, 0x41u8), (1, 0x21)] {
            for (addr, val) in [(2, 0x00), (3, 0x08), (5, 0x00), (6, 0xF0), (4, wave)] {
                out.push(RegWrite { cycle: 10, addr: voice * 7 + addr, val });
            }
        }
        for k in 0..100u64 {
            let f: u16 = if k < 50 { [0x1D45, 0x24E2, 0x2BDA][k as usize % 3] } else { [0x1D45, 0x20DC][(k as usize / 20) % 2] };
            let g: u16 = [0x0EA3, 0x1125, 0x0D0A, 0x0EA3][k as usize / 13 % 4] + [0, 9, 0, 0xFFF7][k as usize % 4];
            for (addr, val) in [(0u8, f as u8), (1, (f >> 8) as u8), (7, g as u8), (8, (g >> 8) as u8)] {
                out.push(RegWrite { cycle: 20 + k * frame + addr as u64 * 6, addr, val });
            }
        }
        out.sort_by_key(|w| w.cycle);
        out
    }

    #[test]
    fn an_arpeggio_is_found_and_held_and_the_rest_follows_the_tune() {
        let frame = PAL_CLOCK_HZ as u64 / 50;
        let writes = arpeggio_writes();
        let capture = Capture::new(ChipModel::Mos8580, PAL_CLOCK_HZ, false, writes, 100 * frame, 200);
        // From the first step up to the note after, on the voice that has it only.
        assert_eq!(capture.arpeggios(0), &[[20 + frame, 20 + 50 * frame]]);
        assert!(capture.arpeggios(1).is_empty() && capture.arpeggios(2).is_empty());
        let rate = 48_000;
        let mut engine = Engine::new(capture, rate, 1, 1);
        let tuning = Tuning::new();
        let plain = whole(&engine.capture, &engine.capture.writes, rate);
        for (round, start) in [0u64, 2_000, 9_777, 30_000, 47_000, 50_000, 70_001].into_iter().enumerate() {
            let edit = Edit { hold: true, pitch: if round % 2 == 0 { ONE } else { tuning.ratio_fixed(700) }, ..Edit::NONE };
            let capture = &engine.capture;
            let slot = &mut engine.slots[0];
            slot.begin(capture, rate, start, edit, 3, 0, None);
            let mut grain = vec![0.0f32; 12_000];
            slot.render(capture, rate, &mut grain);
            let want = whole_edited(capture, start, edit, rate);
            for (i, (a, b)) in grain.iter().zip(&want[start as usize..]).enumerate() {
                assert_eq!(a.to_bits(), b.to_bits(), "from {start}: sample {i}");
            }
            // In the arpeggio the hold is heard; after it the grain is the tune again.
            if round % 2 == 0 {
                let same = grain.iter().zip(&plain[start as usize..]).all(|(a, b)| a.to_bits() == b.to_bits());
                assert_eq!(same, start >= 50_000, "from {start}");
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
    fn a_release_shorter_than_the_rest_leaves_the_window_a_flat_top() {
        let table = window_table();
        let at = |age: u32, attack: f32, release: f32, length: u32| {
            let rise = rise_of(attack, length);
            window_at(&table, window_pos(age, rise, fall_of(release, rise, length), length))
        };
        // A tenth up, a tenth down, the top between them.
        assert_eq!(at(0, 0.1, 0.1, 4_800), 0.0);
        assert!((at(240, 0.1, 0.1, 4_800) - 0.5).abs() < 1e-3);
        assert!((480..=4_320).all(|age| at(age, 0.1, 0.1, 4_800) == 1.0));
        assert!((at(4_560, 0.1, 0.1, 4_800) - 0.5).abs() < 1e-3 && at(4_799, 0.1, 0.1, 4_800) < 1e-3);
        // No release ends at the top; more than the attack leaves is what it leaves.
        assert_eq!(at(4_799, 0.1, 0.0, 4_800), 1.0);
        for age in [0, 100, 480, 2_000, 4_799] {
            assert_eq!(at(age, 0.1, 0.95, 4_800), at(age, 0.1, 1.0, 4_800));
            assert_eq!(at(age, 0.1, f32::NAN, 4_800), at(age, 0.1, 1.0, 4_800));
        }
        for (attack, release) in [(0.0, 0.0), (1.0, 0.0), (0.5, 0.5), (0.3, -2.0), (f32::NAN, 0.2), (0.7, 9.0)] {
            for length in [1u32, 2, 3, 7, 48_000] {
                for age in [0, length / 2, length - 1] {
                    let w = at(age, attack, release, length);
                    assert!((0.0..=1.0).contains(&w), "{attack} {release} {length} {age}: {w}");
                }
            }
        }
    }

    #[test]
    fn the_window_rises_for_the_attacks_share_and_falls_for_the_rest() {
        let table = window_table();
        let at = |age: u32, attack: f32, length: u32| {
            let rise = rise_of(attack, length);
            window_at(&table, window_pos(age, rise, fall_of(1.0, rise, length), length))
        };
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
        let mid = window_at(&table, window_pos(2_400, 2_400, 2_400, 4_800));
        assert!((mid - 1.0).abs() < 1e-5, "{mid}");
        let quarter = window_at(&table, window_pos(1_000, 2_000, 2_000, 4_000));
        assert!((quarter - 0.5).abs() < 1e-4, "{quarter}");
    }
}
