//! One grain of a capture, offline: a stretch of a tune's sound rendered from a
//! checkpoint and not from the start, equal to the same stretch of the whole render
//! (agent_docs/plan-granular-sid.md, "Capture" and "One unmodified grain"). Shared by
//! the test `one_grain.rs` and the example `render_grain.rs`; the engine of the plan's
//! step 5 will have its own, without the allocations.
#![allow(dead_code)]

use sid_core::runner::{resync_settle_samples, SidRunner};
use sid_core::trace::RegWrite as Write;
use sid_core::trace::{self, RegWrite};
use sid_core::ChipModel;

/// What is kept of a tune to cut grains from. The writes are never changed afterwards.
pub struct Capture {
    pub writes: Vec<RegWrite>,
    /// The tune's own clock, through capture and replay.
    pub clock_hz: u32,
    pub model: ChipModel,
    pub total_cycles: u64,
    /// The render option: the chip's noise floor.
    pub hiss: bool,
}

/// What a grain changes from its branch on. The history before the branch is the tune's.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Edit {
    /// The pitch as a ratio in 16.16 fixed point: [Edit::UNITY] leaves it, twice that is
    /// an octave up. Each voice's 16-bit frequency is scaled, rounded and saturated; the
    /// cycles of the writes are not touched.
    pub pitch: u32,
}

impl Edit {
    pub const UNITY: u32 = 1 << 16;
    pub const NONE: Edit = Edit { pitch: Edit::UNITY };

    pub fn is_none(&self) -> bool {
        *self == Edit::NONE
    }

    /// A voice's frequency register under the edit.
    pub fn frequency(&self, freq: u16) -> u16 {
        ((freq as u64 * self.pitch as u64 + 0x8000) >> 16).min(0xFFFF) as u16
    }

    /// The two writes that set voice `voice`'s edited frequency at `cycle`, from the
    /// unmodified registers. Always from those: a write repeated by the tune must not
    /// shift the pitch a second time.
    fn pair(&self, registers: &[u8; 25], voice: usize, cycle: u64) -> [Write; 2] {
        let freq = self.frequency(u16::from_le_bytes([registers[voice * 7], registers[voice * 7 + 1]]));
        [Write { cycle, addr: voice as u8 * 7, val: freq as u8 }, Write { cycle, addr: voice as u8 * 7 + 1, val: (freq >> 8) as u8 }]
    }
}

/// Whether a register is a byte of a voice's frequency.
fn is_frequency(addr: u8) -> bool {
    addr < 21 && addr % 7 < 2
}

/// The chip at one cycle: every cycle below it has run, every write at it is pending.
pub struct Checkpoint {
    pub cycle: u64,
    pub blob: Vec<u8>,
    /// The first write with a cycle at or after this one.
    pub next_write: usize,
    /// The writable registers as they stand just before this cycle.
    pub registers: [u8; 25],
}

impl Capture {
    /// The output sample a cycle falls in.
    pub fn sample_of(&self, cycle: u64, rate: u32) -> u64 {
        (cycle as u128 * rate as u128 / self.clock_hz as u128) as u64
    }

    /// The whole render, uninterrupted: what every grain is compared with.
    pub fn reference(&self, rate: u32) -> Vec<f32> {
        trace::render_clocked(self.model, &self.writes, self.total_cycles, rate, self.hiss, self.clock_hz)
    }

    /// Checkpoints `per_second` times a second, the first at cycle zero. Each is at
    /// `k * clock_hz / per_second` rounded down, so that the rounding does not add up.
    /// A snapshot does not depend on the output rate.
    pub fn checkpoints(&self, per_second: u32) -> Vec<Checkpoint> {
        let mut runner = SidRunner::with_clock(self.model, 48_000, self.clock_hz);
        runner.set_noise_floor(self.hiss);
        for w in &self.writes {
            runner.enqueue(w.cycle, w.addr, w.val);
        }
        let mut out = Vec::new();
        let (mut next_write, mut registers) = (0, [0u8; 25]);
        for k in 0u64.. {
            let cycle = (k as u128 * self.clock_hz as u128 / per_second as u128) as u64;
            if cycle >= self.total_cycles {
                break;
            }
            while next_write < self.writes.len() && self.writes[next_write].cycle < cycle {
                let w = &self.writes[next_write];
                if let Some(r) = registers.get_mut(w.addr as usize) {
                    *r = w.val;
                }
                next_write += 1;
            }
            runner.advance_to_cycle(cycle);
            out.push(Checkpoint { cycle, blob: runner.snapshot(), next_write, registers });
        }
        out
    }

    /// A runner set up as the reference's was.
    pub fn runner(&self, rate: u32) -> SidRunner {
        let mut runner = SidRunner::with_clock(self.model, rate, self.clock_hz);
        runner.set_noise_floor(self.hiss);
        runner
    }

    /// The cycle a grain from output sample `start` branches at: the first cycle of that
    /// sample, where [SidRunner::process] stands once the samples before it are out.
    pub fn branch_cycle(&self, start: u64, rate: u32) -> u64 {
        (start as u128 * self.clock_hz as u128).div_ceil(rate as u128) as u64
    }

    /// `len` samples from output sample `start`, unmodified.
    pub fn grain(&self, checkpoints: &[Checkpoint], rate: u32, start: u64, len: usize) -> Vec<f32> {
        self.grain_settled(checkpoints, rate, start, len, resync_settle_samples(rate) as u64)
    }

    /// [Capture::grain] with the samples given to the resampler to settle named, so that
    /// a test can show what too few do.
    pub fn grain_settled(&self, checkpoints: &[Checkpoint], rate: u32, start: u64, len: usize, settle: u64) -> Vec<f32> {
        let mut runner = self.runner(rate);
        self.begin(&mut runner, checkpoints, start, settle, Edit::NONE);
        let mut out = vec![0.0f32; len];
        runner.process(&mut out);
        out
    }

    /// `len` samples from output sample `start` with an edit from there on, in a runner
    /// of the caller's that may have played anything before.
    pub fn grain_into(&self, runner: &mut SidRunner, checkpoints: &[Checkpoint], start: u64, len: usize, edit: Edit) -> Vec<f32> {
        self.begin(runner, checkpoints, start, resync_settle_samples(runner.sample_rate()) as u64, edit);
        let mut out = vec![0.0f32; len];
        runner.process(&mut out);
        out
    }

    /// Bring `runner` to output sample `start` of the capture, with the tune's own
    /// history behind it and `edit` in force from that sample on: what it gives next is
    /// the grain. Whatever the runner played or had queued before is gone. The runner
    /// must have been made by [Capture::runner], at any output rate.
    pub fn begin(&self, runner: &mut SidRunner, checkpoints: &[Checkpoint], start: u64, settle: u64, edit: Edit) {
        let rate = runner.sample_rate();
        // The latest checkpoint that leaves the settle before the grain. Tested before
        // subtracting: a grain near the start has none.
        let from = if start < settle { None } else { checkpoints.iter().rev().find(|p| self.sample_of(p.cycle, rate) <= start - settle) };
        let (first_sample, first_cycle, mut next, mut registers) = match from {
            Some(p) => {
                // A restore drops the queued writes and keeps the resampler's history,
                // which the settle then replaces.
                runner.restore(&p.blob).expect("a checkpoint restores");
                (self.sample_of(p.cycle, rate), p.cycle, p.next_write, p.registers)
            }
            None => {
                // No settle to be had before the grain: the history has to be empty, as
                // the reference's was.
                *runner = self.runner(rate);
                (0, 0, 0, [0u8; 25])
            }
        };
        let branch = self.branch_cycle(start, rate).max(first_cycle);
        // The history up to the branch, unmodified. Without an edit, all of it.
        while next < self.writes.len() && (edit.is_none() || self.writes[next].cycle < branch) {
            let w = &self.writes[next];
            runner.enqueue(w.cycle, w.addr, w.val);
            if let Some(r) = registers.get_mut(w.addr as usize) {
                *r = w.val;
            }
            next += 1;
        }
        // Through `process`, never `advance_to_cycle`: the resampler has to hear them.
        let mut thrown_away = vec![0.0f32; (start - first_sample) as usize];
        runner.process(&mut thrown_away);
        if edit.is_none() {
            return;
        }
        assert_eq!(runner.cycle(), branch);
        for w in self.edited_from(branch, next, registers, edit) {
            runner.enqueue(w.cycle, w.addr, w.val);
        }
    }

    /// The writes of a branch at `cycle`: the edit applied there to the registers as
    /// they stand (the tune may never write them again), then the writes from index
    /// `next` on with every frequency write turned into the edited pair.
    fn edited_from(&self, cycle: u64, next: usize, mut registers: [u8; 25], edit: Edit) -> Vec<Write> {
        let mut out = Vec::new();
        for voice in 0..3 {
            out.extend(edit.pair(&registers, voice, cycle));
        }
        for w in &self.writes[next..] {
            if let Some(r) = registers.get_mut(w.addr as usize) {
                *r = w.val;
            }
            if is_frequency(w.addr) {
                out.extend(edit.pair(&registers, w.addr as usize / 7, w.cycle));
            } else {
                out.push(Write { cycle: w.cycle, addr: w.addr, val: w.val });
            }
        }
        out
    }

    /// The capture with `edit` in force from `cycle` on, as one list of writes from the
    /// start: its whole render is what a grain branched at that cycle has to equal.
    pub fn edited(&self, cycle: u64, edit: Edit) -> Capture {
        let next = self.writes.partition_point(|w| w.cycle < cycle);
        let mut registers = [0u8; 25];
        for w in &self.writes[..next] {
            if let Some(r) = registers.get_mut(w.addr as usize) {
                *r = w.val;
            }
        }
        let mut writes: Vec<Write> = self.writes[..next].iter().map(|w| Write { cycle: w.cycle, addr: w.addr, val: w.val }).collect();
        writes.extend(self.edited_from(cycle, next, registers, edit));
        Capture { writes, clock_hz: self.clock_hz, model: self.model, total_cycles: self.total_cycles, hiss: self.hiss }
    }
}
