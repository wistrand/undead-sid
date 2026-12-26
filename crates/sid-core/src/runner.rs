//! SidRunner: the chip plus the pieces every consumer needs around it — an absolute-cycle
//! event queue, the resampler to an output sample rate, and a state snapshot.
//!
//! This is the ONE implementation of "apply timestamped writes while clocking and
//! decimate": the native trace renderer ([crate::trace::render]), the wasm kernel ABI
//! ([crate::wasm_abi], phase 1 of the SID plan) and the instrument all
//! run it, which is what makes native-vs-wasm renders bit-identical by construction
//! (same ops in the same order; no transcendentals, no FMA).
//!
//! The resampler (chip clock -> output rate) is three FIR steps over const f32 tables
//! ([crate::resample_tables], generated offline: no sinc or window is evaluated at
//! runtime, so the no-libm rule holds):
//!
//! 0. Average adjacent cycle pairs (one add per cycle; halves the stage-1 work).
//! 1. Decimate the pairs to clock/[D] with an [N1]-tap lowpass, on the ABSOLUTE cycle
//!    grid (an intermediate sample completes whenever `cycle % D == 0`). Rejects the
//!    images around multiples of clock/D by ~80 dB, except the one at clock/2, which
//!    only the pair average's null covers (24 dB plus the source's rolloff up there).
//! 2. A [P]-phase windowed sinc, linearly interpolated between phases, evaluated at
//!    the exact fractional position `sample * clk / (sr * D)` (integer arithmetic, so
//!    there is no per-sample timing jitter). Passband 20 kHz. The table is picked by
//!    output rate: 64 taps with the stopband from 28 kHz at 48 kHz and up, 128 taps
//!    with the stopband from 24.1 kHz below that (alias-free under 20 kHz down to
//!    44.1 kHz). Lower output rates alias: not a supported quality target.
//!
//! It replaced a one-sample box average, which let folded harmonics through at -25 to
//! -37 dB on bright high notes and drooped 2.6 dB at 20 kHz. Cost of the change: the
//! output is delayed by a constant group delay, ~290 chip cycles (0.29 ms) at 48 kHz
//! and up, ~545 (0.55 ms) below, where the box delayed ~10.
//!
//! Performance notes, since this runs per chip cycle in the shipped kernel: every dot
//! product goes through [dot8] (independent accumulators in a spelled-out order, so
//! the compiler can use SIMD lanes without changing a bit), histories are stored
//! twice so a window is one contiguous slice, and the sample position advances by
//! add-and-carry, leaving one integer division per output sample.
//!
//! Snapshot semantics (the phase-1 resync design): a snapshot is the CHIP plus its
//! absolute cycle count only. It deliberately excludes the resampler history and the
//! event queue. Restore re-aligns the sample counter from the local sample rate
//! (`sample = cycle * sr / clk`); both FIR stages are indexed by absolute cycle, so a
//! restored runner lands on the same grid as a from-scratch reference, and because the
//! filters are FIR their memory is finite: once the pre-restore history has flushed
//! ([resync_settle_samples], 0.6 to 1.1 ms) the output is bit-identical to the reference.
//! Restore KEEPS the old history instead of zeroing it, so a resync of a runner that
//! was already playing fades between the two states over that window and does not
//! drop to silence. That makes a restore exact without coupling the snapshot to
//! any producer sample rate.

use crate::chip::{ChipModel, Sid, PAL_CLOCK_HZ};
use crate::resample_tables::{D, N1, P, PRE, STAGE1, STAGE2_NARROW, STAGE2_WIDE, T_NARROW, T_WIDE, WIDE_MIN_RATE};
use std::collections::VecDeque;

/// Phases per chip cycle: `rem * PHASES_PER_CYCLE / sr` is the stage-2 phase.
const PHASES_PER_CYCLE: u64 = P / D;
const _: () = assert!(N1 % 8 == 0 && T_NARROW % 8 == 0 && T_WIDE % 8 == 0 && T_WIDE <= T_NARROW);
const _: () = assert!(PRE == 2 && D % PRE == 0 && P % D == 0);
// A slot in the stage-2 history is found with a mask, not a division.
const _: () = assert!(T_NARROW.is_power_of_two() && T_WIDE.is_power_of_two());

/// Dot product in eight interleaved accumulators, combined pairwise in a fixed order.
/// One accumulator would chain every add behind the previous one; eight independent
/// lanes pipeline, and the compiler may map them onto SIMD lanes without changing a
/// bit, because the order of operations is spelled out here and not left to
/// reassociation. Both slices must be the same multiple-of-8 length.
#[inline(always)]
fn dot8(x: &[f32], c: &[f32]) -> f32 {
    let mut s = [0.0f32; 8];
    for (xq, cq) in x.chunks_exact(8).zip(c.chunks_exact(8)) {
        for l in 0..8 {
            s[l] += xq[l] * cq[l];
        }
    }
    ((s[0] + s[1]) + (s[2] + s[3])) + ((s[4] + s[5]) + (s[6] + s[7]))
}

/// Stage-2 taps in use at an output rate.
const fn stage2_taps(sample_rate: u32) -> usize {
    if sample_rate >= WIDE_MIN_RATE {
        T_WIDE
    } else {
        T_NARROW
    }
}

/// Output samples after a [SidRunner::restore] before the output is bit-identical to an
/// uninterrupted reference: the time for both FIR histories to be refilled from
/// post-restore chip output (T*D + N1*PRE cycles), plus a small margin.
pub const fn resync_settle_samples(sample_rate: u32) -> usize {
    let cycles = stage2_taps(sample_rate) as u64 * D + N1 as u64 * PRE + 2 * D;
    (cycles * sample_rate as u64 / PAL_CLOCK_HZ as u64) as usize + 3
}

/// Snapshot format version (first byte of the blob). v2 = phase 2, adds filter state;
/// v3 adds the output-coupling state; v4 the noise-floor generator state.
const SNAP_VERSION: u8 = 4;

pub struct SidRunner {
    sid: Sid,
    sample_rate: u32,
    clock: u64,  // chip cycles per second (construction-time, like the sample rate)
    cycle: u64,  // chip cycles clocked so far
    sample: u64, // samples emitted so far
    // Position of the NEXT output sample in intermediate samples, as an exact fraction:
    // (sample + 1) * clk == pos_i * (sr * D) + pos_rem. Advanced by add-and-carry.
    pos_i: u64,
    pos_rem: u64,
    pre: f32, // stage 0: the first cycle of the pair being averaged
    // Resampler histories, each stored TWICE (entry j also at j + len) so the last
    // `len` samples are always one contiguous slice, oldest first, with no index masking.
    hist1: [f32; 2 * N1],       // stage 1: pair averages, slot = pair index % N1
    hist2: [f32; 2 * T_NARROW], // stage 2: intermediate samples, slot = index % taps
    queue: VecDeque<(u64, u8, u8)>, // (absolute cycle, addr, val), non-decreasing
    next_event: u64,                // the cycle of the queue's first write, u64::MAX with none
    hiss: bool,                     // noise floor requested (re-applied after a restore)
    muted: u8,                      // voices left out of the mix (re-applied after a restore)
}

impl SidRunner {
    /// A runner for a chip on the PAL clock.
    pub fn new(model: ChipModel, sample_rate: u32) -> Self {
        Self::with_clock(model, sample_rate, PAL_CLOCK_HZ)
    }

    /// A runner for a chip clocked at `clock_hz` ([Sid::with_clock]). Event cycles and
    /// [Self::cycle] are then in that clock. A snapshot does not carry it: both ends of a
    /// restore must be built with the same clock. The resampler's tables are designed for
    /// the PAL clock; on the NTSC one their corners sit 3.8 % higher (PROVISIONAL: not
    /// redesigned, the stopband then starts about 1 kHz late).
    pub fn with_clock(model: ChipModel, sample_rate: u32, clock_hz: u32) -> Self {
        let clock_hz = clock_hz.max(1);
        let mut r = SidRunner {
            sid: Sid::with_clock(model, clock_hz),
            sample_rate: sample_rate.max(1),
            clock: clock_hz as u64,
            cycle: 0,
            sample: 0,
            pos_i: 0,
            pos_rem: 0,
            pre: 0.0,
            hist1: [0.0; 2 * N1],
            hist2: [0.0; 2 * T_NARROW],
            queue: VecDeque::new(),
            next_event: u64::MAX,
            hiss: false,
            muted: 0,
        };
        r.realign();
        r
    }

    /// Recompute the next sample's position from `self.sample` (construction, restore).
    fn realign(&mut self) {
        let num = (self.sample + 1) * self.clock;
        let den = self.sample_rate as u64 * D;
        self.pos_i = num / den;
        self.pos_rem = num % den;
    }

    pub fn sid(&self) -> &Sid {
        &self.sid
    }

    /// [Sid::start_settled]: call before the first sample.
    pub fn start_settled(&mut self, mode_vol: u8) {
        self.sid.start_settled(mode_vol);
    }

    pub fn cycle(&self) -> u64 {
        self.cycle
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Chip cycles per second.
    pub fn clock_hz(&self) -> u32 {
        self.clock as u32
    }

    /// Override the chip's filter parameters (harness fitting).
    pub fn set_filter_params(&mut self, params: crate::filter::FilterParams) {
        self.sid.set_filter_params(params);
    }

    /// Turn the chip's optional noise floor on at the measured level for its model, or
    /// off (the default). Survives [Self::restore].
    pub fn set_noise_floor(&mut self, on: bool) {
        self.hiss = on;
        let peak = if on { self.sid.default_noise_floor() } else { 0.0 };
        self.sid.set_noise_floor(peak);
    }

    /// [Sid::clear_envelopes], at the cycle the runner has reached.
    pub fn clear_envelopes(&mut self) {
        self.sid.clear_envelopes();
    }

    /// Leave voices out of the mix ([Sid::set_muted]). Takes effect at the next cycle
    /// clocked, and survives [Self::restore].
    pub fn set_muted(&mut self, voices: u8) {
        self.muted = voices;
        self.sid.set_muted(voices);
    }

    /// Set the envelopes' free-running rate-counter phase (the power-on initial
    /// condition; harness fitting).
    pub fn set_env_phase(&mut self, phase: u16) {
        self.sid.set_env_phase(phase);
    }

    /// Preallocate room for `additional` queued writes beyond those pending, so that
    /// [Self::enqueue] does not allocate while the queue stays within it. For callers
    /// that enqueue on a real-time thread (the VST3 instrument); the queue never shrinks.
    pub fn reserve_events(&mut self, additional: usize) {
        self.queue.reserve(additional);
    }

    /// Queue a register write for an absolute chip cycle. A cycle already in the past is
    /// clamped to "now" (applied before the next clock); order among equal cycles is
    /// arrival order (register writes are order-sensitive).
    pub fn enqueue(&mut self, cycle: u64, addr: u8, val: u8) {
        let c = cycle.max(self.cycle);
        if self.queue.back().map_or(true, |&(bc, _, _)| c >= bc) {
            self.queue.push_back((c, addr, val));
        } else {
            // Out-of-order arrival (should not happen on the reliable path): insert
            // before the first later event, after any equal-cycle ones.
            let pos = self.queue.iter().position(|&(qc, _, _)| qc > c).unwrap();
            self.queue.insert(pos, (c, addr, val));
        }
        self.next_event = self.queue.front().map_or(u64::MAX, |&(c, _, _)| c);
    }

    /// One chip cycle: apply due writes, clock.
    #[inline(always)]
    fn tick_cycle(&mut self) {
        if self.next_event <= self.cycle {
            self.apply_due();
        }
        self.sid.clock();
        self.cycle += 1;
    }

    /// Apply the queued writes that are due.
    #[inline(never)]
    fn apply_due(&mut self) {
        while let Some(&(c, addr, val)) = self.queue.front() {
            if c > self.cycle {
                break;
            }
            self.sid.write(addr, val);
            self.queue.pop_front();
        }
        self.next_event = self.queue.front().map_or(u64::MAX, |&(c, _, _)| c);
    }

    /// Produce `out.len()` samples at the runner's sample rate, consuming queued events
    /// at their exact cycles. Deterministic: same state + same events, identical bits.
    ///
    /// Chip time consumed per sample is unchanged from the box decimator this replaced:
    /// sample `n` is emitted once `cycle * sr >= (n + 1) * clk`, so cycle <-> sample
    /// bookkeeping in callers still holds. Only the audio is later, by the filters'
    /// constant group delay (module docs).
    pub fn process(&mut self, out: &mut [f32]) {
        let (clk, sr) = (self.clock, self.sample_rate as u64);
        let den = sr * D;
        let (step_i, step_rem) = (clk / den, clk % den);
        let inv_sr = 1.0 / sr as f32;
        let wide = self.sample_rate >= WIDE_MIN_RATE;
        let taps = stage2_taps(self.sample_rate);
        for slot in out.iter_mut() {
            // This sample sits at pos_i + pos_rem / den intermediate samples. One
            // division yields the stage-2 phase `p`, its lerp remainder, and the cycle to
            // clock to.
            let (i, rem) = (self.pos_i, self.pos_rem);
            let t = rem * PHASES_PER_CYCLE;
            let (p, ur) = (t / sr, t % sr);
            // Smallest cycle with cycle * sr >= (sample + 1) * clk.
            let frac_cycles = p / PHASES_PER_CYCLE + (p % PHASES_PER_CYCLE != 0 || ur != 0) as u64;
            let end = i * D + frac_cycles;
            loop {
                self.tick_cycle();
                let x = self.sid.output();
                if self.cycle % PRE != 0 {
                    self.pre = x; // first cycle of a pair
                } else {
                    // Stage 0: pair `cycle / 2 - 1` is complete.
                    let pairs = self.cycle / PRE;
                    let j = (pairs.wrapping_sub(1) % N1 as u64) as usize;
                    let x = 0.5 * (self.pre + x);
                    self.hist1[j] = x;
                    self.hist1[j + N1] = x;
                    if self.cycle % D == 0 {
                        // Stage 1: intermediate sample `cycle / D - 1` over the last N1
                        // pairs; the oldest sits at slot `pairs % N1`.
                        let o = (pairs % N1 as u64) as usize;
                        let v = dot8(&self.hist1[o..o + N1], &STAGE1);
                        let m = ((self.cycle / D).wrapping_sub(1) & (taps as u64 - 1)) as usize;
                        self.hist2[m] = v;
                        self.hist2[m + taps] = v;
                    }
                }
                if self.cycle >= end {
                    break;
                }
            }
            // Stage 2. `cycle >= end` guarantees intermediate sample i - 1 exists; the
            // window is samples i - taps ..= i - 1, oldest at slot `i % taps`, and the
            // table rows are stored in that same order. The lerp between the two phase
            // rows is applied to their outputs (one dot product per row), not to every
            // coefficient.
            let p = p as usize;
            let (ra, rb): (&[f32], &[f32]) =
                if wide { (&STAGE2_WIDE[p], &STAGE2_WIDE[p + 1]) } else { (&STAGE2_NARROW[p], &STAGE2_NARROW[p + 1]) };
            let o = (i & (taps as u64 - 1)) as usize;
            let w = &self.hist2[o..o + taps];
            let (ya, yb) = (dot8(w, ra), dot8(w, rb));
            let y = ya + (yb - ya) * (ur as f32 * inv_sr);
            self.pos_i += step_i;
            self.pos_rem += step_rem;
            if self.pos_rem >= den {
                self.pos_rem -= den;
                self.pos_i += 1;
            }
            *slot = y;
            self.sample += 1;
        }
    }

    /// Forget the sound so far: the resampler's histories as a new runner has them. The
    /// chip, the cycle and the queued writes stay. After a [Self::restore] of a snapshot
    /// taken at cycle zero the runner is then as a new one, without an allocation: for
    /// a pooled runner that has to start where there is no room for
    /// [resync_settle_samples].
    pub fn clear_history(&mut self) {
        self.pre = 0.0;
        self.hist1 = [0.0; 2 * N1];
        self.hist2 = [0.0; 2 * T_NARROW];
    }

    /// Clock (and consume events) up to an absolute cycle WITHOUT producing samples: a
    /// reference chip advances this way to take snapshots. It does not
    /// feed the resampler, so a [Self::process] after it starts from stale history and
    /// needs [resync_settle_samples] to be exact again.
    pub fn advance_to_cycle(&mut self, target: u64) {
        while self.cycle < target {
            self.tick_cycle();
        }
    }

    /// Serialize chip + cycle (see module docs for what is deliberately excluded).
    pub fn snapshot(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(96);
        out.push(SNAP_VERSION);
        out.extend_from_slice(&self.cycle.to_le_bytes());
        self.sid.save(&mut out);
        out
    }

    /// Restore a snapshot: chip + cycle from the blob; sample counter re-derived from
    /// the LOCAL sample rate; pending events cleared. The resampler history is kept (it
    /// flushes within [resync_settle_samples]; see the module docs).
    pub fn restore(&mut self, bytes: &[u8]) -> Result<(), String> {
        let mut r = crate::snap::Reader(bytes);
        if r.u8().ok_or("empty snapshot")? != SNAP_VERSION {
            return Err("unknown snapshot version".into());
        }
        let cycle = r.u64().ok_or("short snapshot")?;
        // Past this the sample clock below overflows, and [Self::process] may never catch
        // up with it. At 48 kHz it is over ten years of chip time: a corrupt blob.
        let samples_by_clock = cycle.checked_mul(self.sample_rate as u64).filter(|n| n.checked_add(self.clock).is_some()).ok_or("invalid snapshot (cycle count)")?;
        let mut sid = Sid::with_clock(self.sid.model, self.clock as u32);
        sid.load(&mut r).ok_or("short or invalid snapshot (chip state)")?;
        self.sid = sid;
        self.set_noise_floor(self.hiss);
        self.set_muted(self.muted);
        self.cycle = cycle;
        self.sample = samples_by_clock / self.clock;
        self.realign();
        self.queue.clear();
        self.next_event = u64::MAX;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trace::PAL_FRAME_CYCLES;

    fn scale_writes() -> Vec<(u64, u8, u8)> {
        vec![
            (0, 0x18, 0x0F),
            (0, 0x05, 0x00),
            (0, 0x06, 0xF0),
            (0, 0x00, 0x67),
            (0, 0x01, 0x11),
            (0, 0x04, 0x21),
            (PAL_FRAME_CYCLES * 30, 0x04, 0x20),
        ]
    }

    #[test]
    fn snapshot_restore_is_bit_exact_after_settle() {
        // Reference: run the whole trace in one go.
        let mut reference = SidRunner::new(ChipModel::Mos8580, 48_000);
        for (c, a, v) in scale_writes() {
            reference.enqueue(c, a, v);
        }
        let total = 40 * PAL_FRAME_CYCLES * 48_000 / PAL_CLOCK_HZ as u64;
        let mut ref_out = vec![0.0f32; total as usize];
        reference.process(&mut ref_out);

        // A reference chip advanced (no samples) to a frame boundary.
        let key_cycle = 20 * PAL_FRAME_CYCLES;
        let mut advancer = SidRunner::new(ChipModel::Mos8580, 48_000);
        for (c, a, v) in scale_writes() {
            advancer.enqueue(c, a, v);
        }
        advancer.advance_to_cycle(key_cycle);
        let snap = advancer.snapshot();

        // Client-style restore + tail render.
        let mut client = SidRunner::new(ChipModel::Mos8580, 48_000);
        client.restore(&snap).unwrap();
        for (c, a, v) in scale_writes() {
            if c >= key_cycle {
                client.enqueue(c, a, v);
            }
        }
        let s0 = (key_cycle * 48_000 / PAL_CLOCK_HZ as u64) as usize;
        let mut tail = vec![0.0f32; ref_out.len() - s0];
        client.process(&mut tail);
        // The resampler history refills from post-restore chip output; once it has, the
        // output is bit-identical to the from-scratch reference.
        let settle = resync_settle_samples(48_000);
        assert!(tail.len() > settle + 1000);
        for (i, (a, b)) in tail[settle..].iter().zip(&ref_out[s0 + settle..]).enumerate() {
            assert_eq!(a.to_bits(), b.to_bits(), "diverged at tail sample {}", i + settle);
        }
    }

    /// One saw at `freq_reg`, rendered at 48 kHz; returns the level of `probe_hz`
    /// relative to the fundamental, in dB (Goertzel over a Hann window).
    fn saw_level_db(freq_reg: u16, fund_hz: f64, probe_hz: f64) -> f64 {
        let mut r = SidRunner::new(ChipModel::Mos8580, 48_000);
        r.enqueue(0, 0x18, 0x0F);
        r.enqueue(0, 0x05, 0x00);
        r.enqueue(0, 0x06, 0xF0);
        r.enqueue(0, 0x00, freq_reg as u8);
        r.enqueue(0, 0x01, (freq_reg >> 8) as u8);
        r.enqueue(0, 0x04, 0x21);
        let mut out = vec![0.0f32; 48_000];
        r.process(&mut out);
        let x = &out[4_800..]; // past the attack
        let n = x.len() as f64;
        let mag = |hz: f64| {
            let (mut re, mut im) = (0.0f64, 0.0f64);
            for (j, &s) in x.iter().enumerate() {
                let w = 0.5 - 0.5 * (std::f64::consts::TAU * j as f64 / n).cos();
                let a = std::f64::consts::TAU * hz * j as f64 / 48_000.0;
                re += w * s as f64 * a.cos();
                im += w * s as f64 * a.sin();
            }
            (re * re + im * im).sqrt()
        };
        20.0 * (mag(probe_hz) / mag(fund_hz)).log10()
    }

    #[test]
    fn bright_saw_does_not_alias_into_the_audio_band() {
        // A ~3.1 kHz saw: its 11th-13th harmonics (34-40 kHz) fold to 13.9 / 10.8 /
        // 7.7 kHz at 48 kHz. The box decimator this resampler replaced left them at
        // -30 / -33 / -37 dB re the fundamental; they must now be buried.
        let reg: u16 = 52_800;
        let f0 = reg as f64 * PAL_CLOCK_HZ as f64 / 16_777_216.0;
        for h in [11.0, 12.0, 13.0] {
            let fold = 48_000.0 - h * f0;
            let db = saw_level_db(reg, f0, fold);
            assert!(db < -70.0, "harmonic {h} folded to {fold:.0} Hz at {db:.1} dB");
        }
    }

    #[test]
    fn passband_is_flat_to_the_top_of_the_audio_band() {
        // Saw harmonics fall as 1/n. The 6th harmonic of the same saw (18.6 kHz) must
        // sit at its ideal -15.6 dB; the box drooped it by a further ~2.3 dB.
        let reg: u16 = 52_800;
        let f0 = reg as f64 * PAL_CLOCK_HZ as f64 / 16_777_216.0;
        let db = saw_level_db(reg, f0, 6.0 * f0);
        let ideal = -20.0 * 6.0f64.log10();
        assert!((db - ideal).abs() < 0.5, "h6 at {db:.2} dB, ideal {ideal:.2} dB");
    }

    #[test]
    fn restore_across_sample_rates_realigns_sample_clock() {
        let mut a = SidRunner::new(ChipModel::Mos8580, 48_000);
        a.enqueue(0, 0x18, 0x0F);
        a.advance_to_cycle(PAL_CLOCK_HZ as u64); // one second of chip time
        let snap = a.snapshot();
        let mut b = SidRunner::new(ChipModel::Mos8580, 44_100);
        b.restore(&snap).unwrap();
        assert_eq!(b.cycle(), PAL_CLOCK_HZ as u64);
        // 44_100 samples correspond to one second of chip time.
        let mut out = vec![0.0f32; 10];
        b.process(&mut out); // must not panic or stall
    }

    #[test]
    fn the_ntsc_clock_raises_the_pitch_and_keeps_the_sample_count() {
        // The same frequency register on both clocks: positive-going zero crossings in
        // one second of a saw count its frequency, register * clock / 2^24.
        let reg: u16 = 7493; // 440 Hz on the PAL clock
        for clock in [PAL_CLOCK_HZ, crate::NTSC_CLOCK_HZ] {
            let mut r = SidRunner::with_clock(ChipModel::Mos8580, 48_000, clock);
            assert_eq!(r.clock_hz(), clock);
            for (addr, val) in [(0x18, 0x0F), (0x05, 0x00), (0x06, 0xF0), (0x00, reg as u8), (0x01, (reg >> 8) as u8), (0x04, 0x21)] {
                r.enqueue(0, addr, val);
            }
            let mut out = vec![0.0f32; 2 * 48_000];
            r.process(&mut out);
            // Two seconds of samples are two seconds of that clock.
            assert!((r.cycle() as i64 - 2 * clock as i64).abs() <= clock as i64 / 48_000 + 1);
            let x = &out[48_000..];
            let (mut high, mut rises) = (false, 0.0f64);
            for &s in x {
                if !high && s > 0.05 {
                    (high, rises) = (true, rises + 1.0);
                } else if high && s < -0.05 {
                    high = false;
                }
            }
            let expect = reg as f64 * clock as f64 / 16_777_216.0;
            assert!((rises - expect).abs() <= 1.5, "clock {clock}: {rises} Hz, expected {expect:.1}");
        }
    }

    #[test]
    fn restore_rejects_garbage() {
        let mut r = SidRunner::new(ChipModel::Mos8580, 48_000);
        assert!(r.restore(&[]).is_err());
        assert!(r.restore(&[99, 0, 0]).is_err());
        assert!(r.restore(&[1, 2, 3, 4]).is_err());
        // A cycle count no chip reaches, in a blob that is otherwise whole.
        let mut blob = r.snapshot();
        assert!(r.restore(&blob).is_ok());
        blob[1..9].copy_from_slice(&(u64::MAX - 100).to_le_bytes());
        assert!(r.restore(&blob).is_err());
        r.process(&mut [0.0; 8]);
        assert!(r.cycle() < 1000, "a refused snapshot changes nothing");
    }

    #[test]
    fn past_events_apply_immediately_not_lost() {
        let mut r = SidRunner::new(ChipModel::Mos8580, 48_000);
        r.advance_to_cycle(1000);
        r.enqueue(0, 0x18, 0x0F); // in the past: clamped to now
        r.advance_to_cycle(1001);
        // Volume register applied: output scaling is live (probe via a voice).
        r.enqueue(1001, 0x00, 0x00);
        r.enqueue(1001, 0x01, 0x20);
        r.enqueue(1001, 0x05, 0x00);
        r.enqueue(1001, 0x06, 0xF0);
        r.enqueue(1001, 0x04, 0x21);
        let mut out = vec![0.0f32; 4800];
        r.process(&mut out);
        assert!(out.iter().any(|s| s.abs() > 0.01), "volume write was lost");
    }

    #[test]
    fn muted_voices_leave_the_mix_and_run_on() {
        for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
            let render = |muted: u8, voices: bool| {
                let mut r = SidRunner::new(model, 48_000);
                r.enqueue(0, 0x18, 0x1F);
                r.enqueue(0, 0x17, 0xA2);
                r.enqueue(0, 0x16, 0x40);
                for v in 0..3 * voices as u8 {
                    r.enqueue(0, v * 7 + 1, 0x11 + v * 9);
                    r.enqueue(0, v * 7 + 6, 0xF4);
                    r.enqueue(0, v * 7 + 4, 0x21);
                }
                r.set_muted(muted);
                let mut out = vec![0.0f32; 9_600];
                r.process(&mut out);
                (out, r)
            };
            let (heard, whole) = render(0, true);
            let (silent, mut muted) = render(7, true);
            assert_eq!(silent, render(0, false).0);
            assert_ne!(heard, silent);
            for v in 0..3 {
                assert_eq!(muted.sid().voice_output(v), whole.sid().voice_output(v));
            }
            // A restore keeps the choice.
            muted.restore(&whole.snapshot()).unwrap();
            let mut out = vec![0.0f32; 9_600];
            muted.process(&mut out);
            assert!(out[4_800..].iter().all(|s| s.abs() < 0.01));
        }
    }
}
