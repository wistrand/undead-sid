//! Voice oscillator: 24-bit phase accumulator, the four waveform generators, hard sync,
//! ring modulation, and the 23-bit noise LFSR.
//!
//! Sources: the MOS 6581/8580 datasheet register model plus published die-level analyses
//! of the waveform logic (accumulator width, noise clocking off accumulator bit 19, LFSR
//! taps and output-bit mapping, triangle MSB fold). See lib.rs ground rules.

use crate::chip::SYNC_SRC;

pub(crate) const ACC_MASK: u32 = 0xFF_FFFF;
pub(crate) const BIT19: u32 = 1 << 19;
pub(crate) const BIT23: u32 = 1 << 23;

/// All-ones seed. A zero register would lock the LFSR (feedback of a zero state is
/// zero); the literature documents the register filling with ones under the test bit.
/// (An LFSR-leak-to-zero model of the test hold was tried against RoboCop 3's silent
/// hard-restart noise frames in July 2026 and scored worse. The explanation given then,
/// an envelope drained by the test bit, was itself removed on 2026-12-19: why those
/// frames are silent on the chip is OPEN.)
const LFSR_SEED: u32 = 0x7F_FFFF;

// Control register bits (voice register +4). Gate is consumed by the envelope.
pub const CTRL_GATE: u8 = 0x01;
pub const CTRL_SYNC: u8 = 0x02;
pub const CTRL_RING: u8 = 0x04;
pub const CTRL_TEST: u8 = 0x08;
pub const CTRL_TRI: u8 = 0x10;
pub const CTRL_SAW: u8 = 0x20;
pub const CTRL_PULSE: u8 = 0x40;
pub const CTRL_NOISE: u8 = 0x80;

#[derive(Clone)]
pub struct Oscillator {
    pub(crate) acc: u32,      // 24-bit phase accumulator
    pub(crate) prev_acc: u32, // value before this cycle's add, for edge detection
    pub(crate) freq: u16,
    pub(crate) pw: u16, // 12-bit pulse width
    pub(crate) ctrl: u8,
    pub(crate) lfsr: u32, // 23-bit noise shift register
    wave_out: u16,        // latest 12-bit waveform DAC input
}

impl Oscillator {
    pub fn new() -> Self {
        Self { acc: 0, prev_acc: 0, freq: 0, pw: 0, ctrl: 0, lfsr: LFSR_SEED, wave_out: 0 }
    }

    pub(crate) fn set_ctrl(&mut self, v: u8) {
        self.ctrl = v;
    }

    /// Write one of the voice's first five registers.
    #[inline]
    pub(crate) fn write(&mut self, reg: u8, val: u8) {
        match reg {
            0 => self.freq = (self.freq & 0xFF00) | val as u16,
            1 => self.freq = (self.freq & 0x00FF) | ((val as u16) << 8),
            2 => self.pw = (self.pw & 0x0F00) | val as u16,
            3 => self.pw = (self.pw & 0x00FF) | (((val & 0x0F) as u16) << 8),
            _ => self.set_ctrl(val),
        }
    }

    /// One cycle of the three accumulators and noise registers, hard sync included.
    #[inline]
    pub(crate) fn tick_all(osc: &mut [Oscillator; 3]) {
        for o in osc.iter_mut() {
            o.tick();
        }
        // Hard sync: edges are evaluated on the post-add values, before any resets are
        // applied (a same-cycle chain of syncs is a die corner not modeled in phase 0).
        let rose = [osc[0].msb_rose(), osc[1].msb_rose(), osc[2].msb_rose()];
        for i in 0..3 {
            if osc[i].sync_enabled() && rose[SYNC_SRC[i]] {
                osc[i].sync_reset();
            }
        }
        for o in osc.iter_mut() {
            o.tick_noise();
        }
    }

    /// Cycles until the accumulator's MSB next rises, at least 1. None if it never does.
    pub(crate) fn cycles_to_msb_rise(&self) -> Option<u64> {
        if self.test() || self.freq == 0 {
            return None;
        }
        let to = if self.acc & BIT23 == 0 { BIT23 } else { BIT23 + ACC_MASK + 1 };
        Some(((to - self.acc) as u64).div_ceil(self.freq as u64))
    }

    /// [Oscillator::tick] and, with `noise`, [Oscillator::tick_noise], `cycles` times over.
    /// Only for cycles without a hard-sync reset.
    pub(crate) fn advance(&mut self, cycles: u64, noise: bool) {
        if cycles == 0 {
            return;
        }
        if self.test() {
            self.acc = 0;
            self.lfsr = LFSR_SEED;
            return;
        }
        let to = self.acc as u64 + self.freq as u64 * cycles;
        if noise {
            // Bit 19 rises once in every 2^20 counts, and no step is long enough to pass it.
            let rises = |count: u64| (count + BIT19 as u64) >> 20;
            for _ in rises(self.acc as u64)..rises(to) {
                self.lfsr = lfsr_step(self.lfsr);
            }
        }
        self.acc = (to & ACC_MASK as u64) as u32;
    }

    /// The waveform output after `cycles` cycles that end in the present state.
    pub(crate) fn output_after(&mut self, cycles: u64, ring_msb: bool) {
        // Only with no waveform selected does the output depend on the one before it, and
        // then until it has decayed to zero.
        let times = if self.ctrl & 0xF0 == 0 { cycles } else { 1 };
        for _ in 0..times {
            self.update_output(ring_msb);
            if self.wave_out == 0 {
                break;
            }
        }
    }

    pub(crate) fn test(&self) -> bool {
        self.ctrl & CTRL_TEST != 0
    }

    pub(crate) fn sync_enabled(&self) -> bool {
        self.ctrl & CTRL_SYNC != 0
    }

    /// Current accumulator MSB (bit 23): the hard-sync and ring-mod source signal.
    pub(crate) fn msb(&self) -> bool {
        self.acc & BIT23 != 0
    }

    /// MSB rose on this cycle's accumulator update (evaluated post-add, pre-sync-reset).
    pub(crate) fn msb_rose(&self) -> bool {
        self.prev_acc & BIT23 == 0 && self.acc & BIT23 != 0
    }

    /// Phase-accumulator update for one chip cycle. Sync resets and noise clocking are
    /// applied by the chip afterwards because they depend on the other voices' new state.
    pub(crate) fn tick(&mut self) {
        self.prev_acc = self.acc;
        if self.test() {
            // Test bit holds the accumulator at zero. PROVISIONAL: the noise register is
            // reseeded instantly; the die fills it gradually while test is held.
            self.acc = 0;
            self.lfsr = LFSR_SEED;
        } else {
            self.acc = (self.acc + self.freq as u32) & ACC_MASK;
        }
    }

    /// Hard-sync reset, applied when this voice's sync source MSB rose this cycle.
    pub(crate) fn sync_reset(&mut self) {
        self.acc = 0;
    }

    /// Clock the noise LFSR if accumulator bit 19 rose this cycle (post sync resets: a
    /// reset that clears bit 19 suppresses the edge).
    pub(crate) fn tick_noise(&mut self) {
        if self.acc & BIT19 != 0 && self.prev_acc & BIT19 == 0 {
            self.lfsr = lfsr_step(self.lfsr);
        }
    }

    /// Recompute the 12-bit waveform output. `ring_msb` is the ring-mod source's MSB.
    pub(crate) fn update_output(&mut self, ring_msb: bool) {
        if self.ctrl & 0xF0 == 0 {
            // No waveform selected: the DAC input floats and DECAYS toward zero.
            // Modeled as an exponential with tau ~1 ms (integer-only: keeps the
            // native/wasm bit-equality law), the 8580's ballpark. Tau was swept 1-33 ms
            // against SOASC with NO measurable effect (wave-0 sections ride under a
            // closed gate in the probe tunes), so the value is taste, not fit.
            // PROVISIONAL for the 6581, whose float decays over seconds.
            self.wave_out -= (self.wave_out >> 10).max(u16::from(self.wave_out > 0));
            return;
        }
        let mut out = 0xFFFu16;
        if self.ctrl & CTRL_TRI != 0 {
            out &= self.triangle(ring_msb);
        }
        if self.ctrl & CTRL_SAW != 0 {
            out &= self.saw();
        }
        if self.ctrl & CTRL_PULSE != 0 {
            out &= self.pulse();
        }
        if self.ctrl & CTRL_NOISE != 0 {
            out &= self.noise();
        }
        let sel = self.ctrl & 0xF0;
        if sel & (sel.wrapping_sub(0x10)) != 0 {
            // Combined waveforms: the selected generators share the waveform-DAC input
            // nodes, so a low bit on one PULLS ITS NEIGHBORS DOWN through the
            // interconnect, thinning the result well beyond a plain AND. PROVISIONAL
            // analytic model: AND of the selected outputs, then each bit additionally
            // requires its TWO more significant neighbors (two-pass pull-down; the top
            // bit is unaffected). Depth set by SOASC measurement 2026-07-13: two passes
            // took Kentilla from 0.804 to 0.754 of the cross-revision scale (plain AND
            // and one pass tied; three or more regressed). Ghouls is insensitive to
            // this knob; its residual lives elsewhere.
            out &= (out >> 1) | 0x800;
            out &= (out >> 1) | 0x800;
        }
        self.wave_out = out;
    }

    pub(crate) fn output(&self) -> u16 {
        self.wave_out
    }

    /// Triangle: accumulator bits 22..12 shifted up one (LSB grounded, so 11-bit
    /// resolution, peak 0xFFE), folded by the MSB. Ring mod XORs the source MSB into
    /// the fold control.
    fn triangle(&self, ring_msb: bool) -> u16 {
        let msb = (self.acc & BIT23 != 0) ^ (self.ctrl & CTRL_RING != 0 && ring_msb);
        let v = if msb { !self.acc & ACC_MASK } else { self.acc };
        (((v >> 12) & 0x7FF) << 1) as u16
    }

    /// Sawtooth: accumulator top 12 bits.
    fn saw(&self) -> u16 {
        (self.acc >> 12) as u16
    }

    /// Pulse: comparator between accumulator top 12 bits and the pulse-width register:
    /// high while acc >= pw. Polarity SETTLED BY MEASUREMENT (2026-07-13): pw=0 must be
    /// constant HIGH so that combined pulse+triangle at pw=0 passes the triangle --
    /// Kentilla's `51` arps are audible on the real 8580 recording and collapse to
    /// silence under the opposite polarity (SOASC ratio 0.80 -> 5.67). Matches the
    /// datasheet's "0 = constant DC" and the test-bit-forces-high trick.
    fn pulse(&self) -> u16 {
        if self.test() || (self.acc >> 12) as u16 >= self.pw {
            0xFFF
        } else {
            0
        }
    }

    fn noise(&self) -> u16 {
        noise_out(self.lfsr)
    }

    /// Fixed-layout state serialization (little-endian), for the runner snapshot.
    pub(crate) fn save(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.acc.to_le_bytes());
        out.extend_from_slice(&self.prev_acc.to_le_bytes());
        out.extend_from_slice(&self.freq.to_le_bytes());
        out.extend_from_slice(&self.pw.to_le_bytes());
        out.push(self.ctrl);
        out.extend_from_slice(&self.lfsr.to_le_bytes());
        out.extend_from_slice(&self.wave_out.to_le_bytes());
    }

    pub(crate) fn load(&mut self, r: &mut crate::snap::Reader) -> Option<()> {
        self.acc = r.u32()? & ACC_MASK;
        self.prev_acc = r.u32()? & ACC_MASK;
        self.freq = r.u16()?;
        self.pw = r.u16()? & 0xFFF;
        self.ctrl = r.u8()?;
        self.lfsr = r.u32()? & 0x7F_FFFF;
        self.wave_out = r.u16()? & 0xFFF;
        Some(())
    }
}

/// One LFSR step: 23-bit register, feedback = bit22 XOR bit17 (polynomial
/// x^23 + x^18 + 1, maximal: period 2^23 - 1), shifted in at bit 0.
pub(crate) fn lfsr_step(lfsr: u32) -> u32 {
    let fb = ((lfsr >> 22) ^ (lfsr >> 17)) & 1;
    ((lfsr << 1) | fb) & 0x7F_FFFF
}

/// Noise output: waveform bits 11..4 come from LFSR bits 20,18,14,11,9,5,2,0 (the
/// published die mapping); bits 3..0 are zero.
pub(crate) fn noise_out(lfsr: u32) -> u16 {
    ((((lfsr >> 20) & 1) << 11)
        | (((lfsr >> 18) & 1) << 10)
        | (((lfsr >> 14) & 1) << 9)
        | (((lfsr >> 11) & 1) << 8)
        | (((lfsr >> 9) & 1) << 7)
        | (((lfsr >> 5) & 1) << 6)
        | (((lfsr >> 2) & 1) << 5)
        | ((lfsr & 1) << 4)) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lfsr_is_maximal_period() {
        // Any tap error collapses the period; 2^23 - 1 from the all-ones state proves
        // the polynomial is maximal and the state never reaches zero.
        let mut l = LFSR_SEED;
        let mut n: u64 = 0;
        loop {
            l = lfsr_step(l);
            n += 1;
            assert_ne!(l, 0, "LFSR reached the lock-up state");
            if l == LFSR_SEED {
                break;
            }
            assert!(n <= (1 << 23), "period exceeds 2^23");
        }
        assert_eq!(n, (1 << 23) - 1);
    }

    #[test]
    fn lfsr_sequence_satisfies_recurrence() {
        // The emitted bit stream must satisfy s[n] = s[n-23] XOR s[n-18] (taps 22/17).
        let mut l = 0x123456u32 | 1;
        let mut bits = Vec::new();
        for _ in 0..200 {
            bits.push(l & 1);
            l = lfsr_step(l);
        }
        for n in 23..bits.len() {
            assert_eq!(bits[n], bits[n - 23] ^ bits[n - 18], "at bit {n}");
        }
    }

    #[test]
    fn noise_output_bit_mapping() {
        assert_eq!(noise_out(0), 0);
        assert_eq!(noise_out(0x7F_FFFF), 0xFF0); // all taps set -> bits 11..4
        assert_eq!(noise_out(1 << 20), 0x800);
        assert_eq!(noise_out(1 << 18), 0x400);
        assert_eq!(noise_out(1 << 14), 0x200);
        assert_eq!(noise_out(1 << 11), 0x100);
        assert_eq!(noise_out(1 << 9), 0x080);
        assert_eq!(noise_out(1 << 5), 0x040);
        assert_eq!(noise_out(1 << 2), 0x020);
        assert_eq!(noise_out(1), 0x010);
        // Non-tap bits contribute nothing.
        assert_eq!(noise_out(1 << 22 | 1 << 19 | 1 << 3), 0);
    }

    #[test]
    fn accumulator_adds_and_wraps() {
        let mut o = Oscillator::new();
        o.freq = 0x1234;
        for _ in 0..100 {
            o.tick();
        }
        assert_eq!(o.acc, (100 * 0x1234u32) & ACC_MASK);
        o.acc = ACC_MASK;
        o.tick();
        assert_eq!(o.acc, 0x1234 - 1);
    }

    #[test]
    fn test_bit_holds_accumulator_and_reseeds_lfsr() {
        let mut o = Oscillator::new();
        o.freq = 0x4000;
        for _ in 0..10 {
            o.tick();
        }
        assert_ne!(o.acc, 0);
        o.lfsr = 0x1234;
        o.set_ctrl(CTRL_TEST | CTRL_SAW);
        o.tick();
        assert_eq!(o.acc, 0);
        assert_eq!(o.lfsr, LFSR_SEED);
        o.set_ctrl(CTRL_SAW);
        o.tick();
        assert_eq!(o.acc, 0x4000);
    }

    #[test]
    fn saw_is_top_12_bits() {
        let mut o = Oscillator::new();
        o.set_ctrl(CTRL_SAW);
        o.acc = 0xABC_DEF;
        o.update_output(false);
        assert_eq!(o.output(), 0xABC);
    }

    #[test]
    fn triangle_folds_and_peaks_at_ffe() {
        let mut o = Oscillator::new();
        o.set_ctrl(CTRL_TRI);
        let cases = [
            (0x000_000u32, 0x000u16),
            (0x400_000, 0x800),  // halfway up the rising half
            (0x7FF_FFF, 0xFFE),  // peak (LSB grounded)
            (0x800_000, 0xFFE),  // first falling sample mirrors the peak
            (0xC00_000, 0x7FE),
            (0xFFF_FFF, 0x000),
        ];
        for (acc, want) in cases {
            o.acc = acc;
            o.update_output(false);
            assert_eq!(o.output(), want, "acc={acc:#08x}");
        }
    }

    #[test]
    fn ring_mod_inverts_fold_when_source_msb_high() {
        let mut o = Oscillator::new();
        o.set_ctrl(CTRL_TRI | CTRL_RING);
        o.acc = 0x400_000; // rising half
        o.update_output(false);
        let plain = o.output();
        o.update_output(true); // source MSB high -> fold inverted
        let rung = o.output();
        assert_eq!(plain, 0x800);
        assert_eq!(rung, 0xFFE - 0x800);
    }

    #[test]
    fn pulse_duty_matches_width() {
        let mut o = Oscillator::new();
        o.set_ctrl(CTRL_PULSE);
        o.pw = 0x800;
        let mut high = 0u32;
        for top in 0..4096u32 {
            o.acc = top << 12;
            o.update_output(false);
            if o.output() == 0xFFF {
                high += 1;
            }
        }
        assert_eq!(high, 2048);
        // pw = 0 is constant DC (datasheet).
        o.pw = 0;
        o.acc = 0;
        o.update_output(false);
        assert_eq!(o.output(), 0xFFF);
    }

    #[test]
    fn no_waveform_decays_the_floating_dac() {
        let mut o = Oscillator::new();
        o.set_ctrl(CTRL_SAW);
        o.acc = 0x555_000;
        o.update_output(false);
        assert_eq!(o.output(), 0x555);
        o.set_ctrl(0);
        o.acc = 0x123_000;
        o.update_output(false);
        let first = o.output();
        assert!(first < 0x555 && first > 0x500, "one cycle decays slightly ({first:#x})");
        // ~1 ms tau: gone within a few thousand cycles, never stuck.
        for _ in 0..20_000 {
            o.update_output(false);
        }
        assert_eq!(o.output(), 0, "floating DAC must decay to silence");
    }
}
