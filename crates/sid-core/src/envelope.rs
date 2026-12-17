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

    /// Sustain hold level: the 4-bit register replicated into both nibbles.
    fn sustain_level(&self) -> u8 {
        self.sustain * 0x11
    }

    /// `test` is the voice's oscillator test bit. Hard-restart semantics, SETTLED by
    /// measurement (RoboCop 3 vs SOASC, 2026-07-13): while test is held the envelope is
    /// DRAINED to zero and held there; stepping resumes only after release, at the
    /// first rate-counter match (the counter free-runs and does NOT latch matches
    /// during the hold). Evidence: Tel's test+gate / noise / pulse protocol rises
    /// 40-48 ms after gate-on across five notes -- beyond the 35.6 ms maximum a
    /// delay-bug wrap from gate could produce, but exactly the release-time-plus-wrap
    /// window -- and its one-frame noise burst is silent on the real chip (env 0)
    /// where an attacking envelope blasted it 13 dB hot. This is also WHY the trick
    /// gives musicians a consistent attack: the envelope always starts from zero.
    pub(crate) fn clock(&mut self, test: bool) {
        self.rate_counter = (self.rate_counter + 1) & 0x7FFF;
        if test {
            self.env = 0;
            self.exp_counter = 0;
            self.update_exp_period();
            return;
        }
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

    /// [Envelope::clock] `cycles` times over, from one rate-counter match to the next.
    pub(crate) fn advance(&mut self, mut cycles: u64, test: bool) {
        while cycles > 0 {
            let nibble = match self.state {
                State::Attack => self.attack,
                State::DecaySustain => self.decay,
                State::Release => self.release,
            };
            // Cycles to the match, 1 to a whole wrap.
            let to_match = (RATE_PERIODS[nibble as usize].wrapping_sub(self.rate_counter + 1) & 0x7FFF) as u64 + 1;
            // With the test bit set nothing steps: the last cycle alone does it all.
            let skipped = if test { cycles - 1 } else { cycles.min(to_match - 1) };
            self.rate_counter = ((self.rate_counter as u64 + skipped) & 0x7FFF) as u16;
            cycles -= skipped;
            if cycles > 0 {
                self.clock(test);
                cycles -= 1;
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
                e.clock(false);
            }
            let wait = rate_period(rate) - e.rate_counter();
            for _ in 1..wait {
                e.clock(false);
            }
            assert_eq!(e.value(), 0, "rate {rate}");
            e.clock(false);
            assert_eq!((e.value(), e.rate_counter()), (1, 0), "rate {rate}");
        }
    }

    fn run(e: &mut Envelope, cycles: u64) {
        for _ in 0..cycles {
            e.clock(false);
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
            e.clock(false);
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
}
