//! ADSR envelope generator, including the documented hardware quirks.
//!
//! Die-documented structure (published envelope-internals analyses): an 8-bit envelope
//! counter driven by a free-running 15-bit rate counter that is compared for EQUALITY
//! against a per-phase period, plus an exponential-slope counter whose divider is
//! latched at fixed envelope-value breakpoints. Two consequences are load-bearing and
//! tested here:
//!
//! - The ADSR delay bug: the rate counter is never reset by gate or register writes, so
//!   moving the period below the current count forces a full 15-bit wrap (up to ~33 ms
//!   at 1 MHz) before the next envelope step.
//! - Sustain is an equality hold: decay stops when the counter EQUALS the sustain level.
//!   Raising sustain above the current value can never re-match, so the envelope decays
//!   to zero; lowering it resumes decay to the new level.
//!
//! The hardware implements the rate counter as a 15-bit LFSR; a wrapping binary counter
//! with the same equality-compare semantics produces the same step timing and the same
//! wrap bug, so that is what this model uses (the LFSR's internal sequence is not
//! observable). One known difference: an LFSR has 32767 states and this counter 32768,
//! so each delay-bug wrap here is one cycle (about 1 us) longer than the hardware's.

/// Cycles between envelope steps for rate nibble 0..15. Derived from the datasheet
/// attack times (2, 8, 16, 24, 38, 56, 68, 80, 100, 250, 500, 800, 1000, 3000, 5000,
/// 8000 ms for the full 256-step ramp at a 1 MHz clock): period = time_ms * 1000 / 256,
/// with the equality-compare off-by-a-count rounding (e.g. 8000 ms -> 31250 -> 31251).
/// Decay/release use the same table; the datasheet's 3x-longer decay times come from the
/// exponential divider below, not a different rate.
const RATE_PERIODS: [u16; 16] = [
    9, 32, 63, 95, 149, 220, 267, 313, 392, 977, 1954, 3126, 3907, 11720, 19532, 31251,
];

/// The rate counter's period for rate nibble `rate` (masked to 4 bits), in chip cycles.
/// Attack, decay and release share it; it rises with the nibble.
pub const fn rate_period(rate: u8) -> u16 {
    RATE_PERIODS[(rate & 0x0F) as usize]
}

/// Where the rate counter wraps: 15 bits.
pub const RATE_COUNTER_WRAP: u16 = 0x8000;

/// How long a settled envelope can be left unclocked ([Envelope::cycles_to_event]).
/// [Envelope::advance] handles settled envelopes in O(1), so this only prevents `env_lag`
/// from overflowing `u32`.
const SETTLED_STRIDE: u32 = 1 << 30;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Attack,
    DecaySustain,
    Release,
}

#[derive(Clone)]
pub struct Envelope {
    gate: bool,
    attack: u8,
    decay: u8,
    sustain: u8,
    release: u8,
    state: State,
    env: u8,
    rate_counter: u16, // 15-bit, free-running, equality compare (never reset by gate)
    exp_counter: u8,
    exp_period: u8, // latched at envelope-value breakpoints
}

impl Envelope {
    pub fn new() -> Self {
        Self {
            gate: false,
            attack: 0,
            decay: 0,
            sustain: 0,
            release: 0,
            state: State::Release,
            env: 0,
            rate_counter: 0,
            exp_counter: 0,
            exp_period: 1,
        }
    }

    pub(crate) fn set_gate(&mut self, gate: bool) {
        if gate && !self.gate {
            self.state = State::Attack;
        } else if !gate && self.gate {
            self.state = State::Release;
        }
        self.gate = gate;
    }

    pub(crate) fn set_ad(&mut self, v: u8) {
        self.attack = v >> 4;
        self.decay = v & 0x0F;
    }

    pub(crate) fn set_sr(&mut self, v: u8) {
        self.sustain = v >> 4;
        self.release = v & 0x0F;
    }

    /// Current 8-bit envelope value (the ENV3 readback for voice 3).
    #[inline(always)]
    pub fn value(&self) -> u8 {
        self.env
    }

    /// The free-running rate counter, 0 to 0x7FFF. The next envelope step comes when it
    /// equals the period of the rate in force ([rate_period]).
    pub fn rate_counter(&self) -> u16 {
        self.rate_counter
    }

    /// Set the free-running rate counter's phase. The counter never resets, so its
    /// value at any instant is (cycles since power-on) mod 32768 -- an initial
    /// condition of the physical machine, not program state. Delay-bug wrap lengths
    /// (and therefore hard-restart attack timing) depend on it; the SOASC harness fits
    /// it per recording as one scalar.
    pub(crate) fn set_rate_phase(&mut self, phase: u16) {
        self.rate_counter = phase & 0x7FFF;
    }

    /// The rate counter's period in the envelope's present state.
    #[inline(always)]
    fn period(&self) -> u16 {
        let nibble = match self.state {
            State::Attack => self.attack,
            State::DecaySustain => self.decay,
            State::Release => self.release,
        };
        RATE_PERIODS[nibble as usize]
    }

    /// Whether nothing a match of the rate counter does can be seen until a register is
    /// written: the envelope holds at its sustain level, or has reached zero. Its
    /// counters still run, and [Envelope::advance] runs them.
    fn settled(&self) -> bool {
        match self.state {
            State::Attack => false,
            State::DecaySustain => self.env == 0 || self.env == self.sustain_level(),
            State::Release => self.env == 0,
        }
    }

    /// The most cycles the envelope may be left unclocked without its value being late:
    /// to the rate counter's next match, at least 1, or [SETTLED_STRIDE] and more while
    /// it is settled. The caller makes up for them with [Envelope::advance].
    pub(crate) fn cycles_to_event(&self) -> u32 {
        let to_match = (self.period().wrapping_sub(self.rate_counter + 1) & 0x7FFF) as u32 + 1;
        if self.settled() {
            to_match.max(SETTLED_STRIDE)
        } else {
            to_match
        }
    }

    /// Sustain hold level: the 4-bit register replicated into both nibbles.
    fn sustain_level(&self) -> u8 {
        self.sustain * 0x11
    }

    /// One cycle. The oscillator's test bit plays no part: the envelope is driven by the
    /// gate and the ADSR registers alone, as in the die's logic. A rule that the test
    /// bit drains the envelope stood here from 2026-07-13 to 2026-12-19; the recordings
    /// score the same or better without it on every tune that holds the bit (see "The
    /// test bit and the envelope" in agent_docs/findings-measurements.md).
    #[inline(always)]
    pub(crate) fn clock(&mut self) {
        self.rate_counter = (self.rate_counter + 1) & 0x7FFF;
        let nibble = match self.state {
            State::Attack => self.attack,
            State::DecaySustain => self.decay,
            State::Release => self.release,
        };
        if self.rate_counter != RATE_PERIODS[nibble as usize] {
            return;
        }
        self.rate_counter = 0;

        if self.state == State::Attack {
            // Attack is linear: the exponential divider is bypassed (and kept reset so
            // a following decay starts from a clean divider).
            self.env = self.env.wrapping_add(1);
            self.exp_counter = 0;
            self.update_exp_period();
            if self.env == 0xFF {
                self.state = State::DecaySustain;
            }
            return;
        }

        self.exp_counter = self.exp_counter.wrapping_add(1);
        if self.exp_counter != self.exp_period {
            return;
        }
        self.exp_counter = 0;
        let hold = self.state == State::DecaySustain && self.env == self.sustain_level();
        if !hold && self.env > 0 {
            // Once the counter reaches zero it stays there until the next attack.
            self.env -= 1;
            self.update_exp_period();
        }
    }

    /// Empty the envelope at once and restart its rate counter. Not something the chip
    /// can do: it is for a host that wants silence now (an instrument's reset), the way
    /// a power cycle would give it. The counter restarts so that the host knows where it
    /// is in the cycles that follow, whatever rate the registers hold.
    pub(crate) fn clear(&mut self) {
        self.rate_counter = 0;
        self.env = 0;
        self.exp_counter = 0;
        self.update_exp_period();
    }

    /// [Envelope::clock] `cycles` times over, from one rate-counter match to the next.
    /// Settled envelopes (holding sustain or at zero) advance in O(1).
    pub(crate) fn advance(&mut self, mut cycles: u64) {
        if cycles == 0 {
            return;
        }
        if self.settled() {
            let period = self.period() as u64;
            let to_match = (period.wrapping_sub(self.rate_counter as u64 + 1) & 0x7FFF) + 1;
            if cycles < to_match {
                self.rate_counter = ((self.rate_counter as u64 + cycles) & 0x7FFF) as u16;
                return;
            }
            let rem = cycles - to_match;
            let matches = 1 + rem / period;
            self.rate_counter = (rem % period) as u16;
            let to_exp = self.exp_period.wrapping_sub(self.exp_counter.wrapping_add(1)) as u64 + 1;
            if matches < to_exp {
                self.exp_counter = self.exp_counter.wrapping_add(matches as u8);
            } else {
                let exp_mod = if self.exp_period == 0 { 256u64 } else { self.exp_period as u64 };
                self.exp_counter = ((matches - to_exp) % exp_mod) as u8;
            }
            return;
        }
        while cycles > 0 {
            let nibble = match self.state {
                State::Attack => self.attack,
                State::DecaySustain => self.decay,
                State::Release => self.release,
            };
            // Cycles to the match, 1 to a whole wrap.
            let to_match = (RATE_PERIODS[nibble as usize].wrapping_sub(self.rate_counter + 1) & 0x7FFF) as u64 + 1;
            let skipped = cycles.min(to_match - 1);
            self.rate_counter = ((self.rate_counter as u64 + skipped) & 0x7FFF) as u16;
            cycles -= skipped;
            if cycles > 0 {
                self.clock();
                cycles -= 1;
                if cycles > 0 && self.settled() {
                    self.advance(cycles);
                    return;
                }
            }
        }
    }

    /// Fixed-layout state serialization (little-endian), for the runner snapshot.
    pub(crate) fn save(&self, out: &mut Vec<u8>) {
        out.push(self.gate as u8);
        out.push(self.attack);
        out.push(self.decay);
        out.push(self.sustain);
        out.push(self.release);
        out.push(match self.state {
            State::Attack => 0,
            State::DecaySustain => 1,
            State::Release => 2,
        });
        out.push(self.env);
        out.extend_from_slice(&self.rate_counter.to_le_bytes());
        out.push(self.exp_counter);
        out.push(self.exp_period);
    }

    pub(crate) fn load(&mut self, r: &mut crate::snap::Reader) -> Option<()> {
        self.gate = r.u8()? != 0;
        self.attack = r.u8()? & 0x0F;
        self.decay = r.u8()? & 0x0F;
        self.sustain = r.u8()? & 0x0F;
        self.release = r.u8()? & 0x0F;
        self.state = match r.u8()? {
            0 => State::Attack,
            1 => State::DecaySustain,
            _ => State::Release,
        };
        self.env = r.u8()?;
        self.rate_counter = r.u16()? & 0x7FFF;
        self.exp_counter = r.u8()?;
        self.exp_period = r.u8()?;
        Some(())
    }

    /// Exponential-slope divider, latched when the envelope counter passes the
    /// die-documented breakpoints (published envelope analyses; the datasheet's decay
    /// curve is this piecewise staircase).
    fn update_exp_period(&mut self) {
        self.exp_period = match self.env {
            0xFF => 1,
            0x5D => 2,
            0x36 => 4,
            0x1A => 8,
            0x0E => 16,
            0x06 => 30,
            0x00 => 1,
            _ => return, // latch holds between breakpoints
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rate_counter_says_when_the_next_step_comes() {
        for rate in [0u8, 5, 9, 15] {
            let mut e = Envelope::new();
            e.set_ad(rate << 4);
            e.set_gate(true);
            for _ in 0..7 {
                e.clock();
            }
            let wait = rate_period(rate) - e.rate_counter();
            for _ in 1..wait {
                e.clock();
            }
            assert_eq!(e.value(), 0, "rate {rate}");
            e.clock();
            assert_eq!((e.value(), e.rate_counter()), (1, 0), "rate {rate}");
        }
    }

    fn run(e: &mut Envelope, cycles: u64) {
        for _ in 0..cycles {
            e.clock();
        }
    }

    #[test]
    fn attack_0_reaches_peak_in_about_2ms() {
        let mut e = Envelope::new();
        e.set_ad(0x00); // attack 0: 9 cycles/step
        e.set_sr(0xF0);
        e.set_gate(true);
        // 255 steps at 9 cycles each; allow slack for the first-step offset.
        run(&mut e, 255 * 9);
        assert_eq!(e.value(), 0xFF);
        // Linearity spot check: halfway through the ramp, about half the range.
        let mut e2 = Envelope::new();
        e2.set_ad(0x00);
        e2.set_sr(0xF0);
        e2.set_gate(true);
        run(&mut e2, 128 * 9);
        assert!((120..=136).contains(&e2.value()), "env={}", e2.value());
    }

    #[test]
    fn decay_holds_at_sustain_level() {
        let mut e = Envelope::new();
        e.set_ad(0x00); // fast attack, fast decay
        e.set_sr(0xA0);
        e.set_gate(true);
        run(&mut e, 100_000);
        assert_eq!(e.value(), 0xAA);
        run(&mut e, 100_000);
        assert_eq!(e.value(), 0xAA, "sustain hold drifted");
    }

    #[test]
    fn raising_sustain_mid_hold_decays_to_zero() {
        // Equality-hold quirk: sustain can only be lowered. Raising it above the
        // current envelope value breaks the comparison forever, so the counter falls
        // through to zero.
        let mut e = Envelope::new();
        e.set_ad(0x00);
        e.set_sr(0xA0);
        e.set_gate(true);
        run(&mut e, 100_000);
        assert_eq!(e.value(), 0xAA);
        e.set_sr(0xC0);
        run(&mut e, 400_000);
        assert_eq!(e.value(), 0, "envelope should fall through a raised sustain");
    }

    #[test]
    fn lowering_sustain_resumes_decay() {
        let mut e = Envelope::new();
        e.set_ad(0x00);
        e.set_sr(0xA0);
        e.set_gate(true);
        run(&mut e, 100_000);
        assert_eq!(e.value(), 0xAA);
        e.set_sr(0x40);
        run(&mut e, 400_000);
        assert_eq!(e.value(), 0x44);
    }

    #[test]
    fn release_reaches_zero_and_freezes_until_regate() {
        let mut e = Envelope::new();
        e.set_ad(0x00);
        e.set_sr(0xF0); // release 0: fast
        e.set_gate(true);
        run(&mut e, 10_000);
        assert_eq!(e.value(), 0xFF);
        e.set_gate(false);
        run(&mut e, 200_000);
        assert_eq!(e.value(), 0);
        run(&mut e, 50_000);
        assert_eq!(e.value(), 0, "must freeze at zero");
        e.set_gate(true);
        run(&mut e, 10_000);
        assert_eq!(e.value(), 0xFF, "re-gate must attack from zero");
    }

    #[test]
    fn release_slows_through_exponential_breakpoints() {
        let mut e = Envelope::new();
        e.set_ad(0x00);
        e.set_sr(0xF0);
        e.set_gate(true);
        run(&mut e, 10_000);
        e.set_gate(false);
        // Count cycles spent in two bands of equal envelope span: just below the top
        // (divider 1) and just below the 0x5D breakpoint (divider 2). The lower band
        // must take about twice as long.
        let mut upper = 0u64;
        let mut lower = 0u64;
        for _ in 0..300_000u64 {
            e.clock();
            let v = e.value();
            if (0xD0..0xF0).contains(&v) {
                upper += 1;
            }
            if (0x3D..0x5D).contains(&v) {
                lower += 1;
            }
        }
        let ratio = lower as f64 / upper as f64;
        assert!(
            (1.7..2.3).contains(&ratio),
            "exponential divider ratio {ratio} (upper {upper}, lower {lower})"
        );
    }

    #[test]
    fn adsr_delay_bug_full_rate_counter_wrap() {
        let mut e = Envelope::new();
        e.set_ad(0x30); // attack 3: 95 cycles/step
        e.set_sr(0xF0);
        e.set_gate(true);
        run(&mut e, 50); // rate counter now at 50, past the new period below
        e.set_ad(0x00); // attack 0: 9 cycles/step; 50 > 9 forces a 15-bit wrap
        let before = e.value();
        assert_eq!(before, 0);
        // No step until the counter wraps: 0x8000 - 50 + 9 = 32727 cycles.
        run(&mut e, 32_000);
        assert_eq!(e.value(), 0, "envelope stepped before the counter wrapped");
        run(&mut e, 1_000);
        assert!(e.value() > 0, "envelope never recovered after the wrap");
    }

    #[test]
    fn gate_off_during_attack_releases_from_current_level() {
        let mut e = Envelope::new();
        e.set_ad(0x80); // slow-ish attack
        e.set_sr(0xF8); // moderate release (rate 8: 392 cycles/step)
        e.set_gate(true);
        run(&mut e, 40_000);
        let mid = e.value();
        assert!(mid > 0 && mid < 0xFF, "mid-attack level {mid}");
        e.set_gate(false);
        run(&mut e, 60_000);
        assert!(e.value() < mid, "release must fall from the interrupted attack");
    }

    /// A seeded xorshift32, for the tests that walk many states.
    fn next(seed: &mut u32) -> u32 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 17;
        *seed ^= *seed << 5;
        *seed
    }

    /// A register write of any kind, or none.
    fn stir(e: &mut Envelope, seed: &mut u32) {
        let val = next(seed) as u8;
        match next(seed) % 4 {
            0 => e.set_gate(val & 1 != 0),
            1 => e.set_ad(val),
            2 => e.set_sr(val),
            _ => {}
        }
    }

    fn state(e: &Envelope) -> Vec<u8> {
        let mut out = Vec::new();
        e.save(&mut out);
        out
    }

    #[test]
    fn advancing_is_clocking_that_many_times() {
        let mut seed = 0x1234_5678;
        let mut e = Envelope::new();
        for _ in 0..4_000 {
            stir(&mut e, &mut seed);
            let cycles = match next(&mut seed) % 4 {
                0 => next(&mut seed) % 3,
                1 => next(&mut seed) % 40,
                2 => next(&mut seed) % 3_000,
                _ => next(&mut seed) % 70_000,
            } as u64;
            let mut skipped = e.clone();
            skipped.advance(cycles);
            run(&mut e, cycles);
            assert_eq!(state(&skipped), state(&e), "{cycles} cycles");
        }
    }

    #[test]
    fn the_value_holds_for_the_cycles_the_envelope_says_it_can_be_left() {
        // The chip clocks its envelopes only when one of them is due (chip.rs, Sid::clock).
        let mut seed = 0x0BAD_5EED;
        let mut e = Envelope::new();
        for _ in 0..3_000 {
            stir(&mut e, &mut seed);
            let due = e.cycles_to_event();
            assert!(due >= 1);
            let mut left = e.clone();
            // More than a full 15-bit rate-counter wrap covers every settled state;
            // unsettled envelopes always have due <= 32768 so they are checked in full.
            for cycle in 1..due.min(40_000) {
                left.clock();
                assert_eq!(left.value(), e.value(), "cycle {cycle} of {due}");
            }
            run(&mut e, (next(&mut seed) % 20_000) as u64);
        }
    }

    #[test]
    fn settled_advance_matches_clocking_for_long_stretches_and_arbitrary_counters() {
        let mut seed = 0x5EED_E001u32;
        for case in 0..200 {
            let mut e = Envelope::new();
            e.set_ad(next(&mut seed) as u8);
            e.set_sr(next(&mut seed) as u8);
            // Force a settled state: either Release at 0 or DecaySustain at sustain.
            if case % 2 == 0 {
                e.state = State::Release;
                e.env = 0;
            } else {
                e.state = State::DecaySustain;
                e.gate = true;
                e.env = e.sustain_level();
            }
            e.rate_counter = (next(&mut seed) as u16) & 0x7FFF;
            // Include arbitrary exp_counter / exp_period combinations (e.g. from snapshots).
            e.exp_counter = next(&mut seed) as u8;
            e.exp_period = match case % 5 {
                0 => 0,
                1 => 1,
                2 => 30,
                _ => (next(&mut seed) & 0x1F) as u8,
            };
            assert!(e.settled());
            let cycles = match case % 4 {
                0 => 0,
                1 => 1 + (next(&mut seed) % 50) as u64,
                2 => 32_768 + (next(&mut seed) % 40_000) as u64,
                _ => 200_000 + (next(&mut seed) % 200_000) as u64,
            };
            let mut skipped = e.clone();
            skipped.advance(cycles);
            run(&mut e, cycles);
            assert_eq!(state(&skipped), state(&e), "case {case}, {cycles} cycles");
        }
    }
}
