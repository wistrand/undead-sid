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
// Internal accumulator layout: the 24-bit phase accumulator sits in bits 31..8 so that
// 24-bit wraparound is free (plain wrapping u32 add), MSB is bit 31 (the sign bit), and
// the noise-clock bit (bit 19) is bit 27.
const ACC_SHIFT: u32 = 8;
const BIT19_SHIFTED: u32 = BIT19 << ACC_SHIFT;
const BIT23_SHIFTED: u32 = BIT23 << ACC_SHIFT;
const PW_SHIFT: u32 = 20;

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

struct WaveTables {
    pulse_tri: &'static [u16; 4096],
    saw_tri: &'static [u16; 4096],
    tabled: u16,
    saw_tabled: u16,
    writeback: bool,
}

static TABLES_8580: WaveTables = WaveTables {
    pulse_tri: &PULSE_TRI_8580,
    saw_tri: &SAW_TRI_8580,
    tabled: TABLED_8580,
    saw_tabled: SAW_TABLED_8580,
    writeback: true,
};

static TABLES_6581: WaveTables = WaveTables {
    pulse_tri: &PULSE_TRI_6581,
    saw_tri: &SAW_TRI_6581,
    tabled: TABLED_6581,
    saw_tabled: SAW_TABLED_6581,
    writeback: false,
};

#[derive(Clone)]
pub struct Oscillator {
    pub(crate) acc: u32,      // 24-bit phase accumulator stored in bits 31..8
    pub(crate) prev_acc: u32, // value before this cycle's add (bits 31..8), for edge detection
    freq_step: u32,           // freq << 8: added directly to `acc` with wrapping_add
    pw_thresh: u32,           // pw << 20: compared directly against `acc` for pulse
    lfsr: u32,                // 23-bit noise shift register
    wave_out: u16,            // latest 12-bit waveform DAC input
    // [noise_out] of `lfsr`, kept with it: the noise waveform is then one read a cycle
    // where it was eight shifts. Derived, never serialized. Every write of `lfsr` sets it.
    noise: u16,
    pub(crate) ctrl: u8,
    // Derived from `ctrl` (see [Oscillator::encode_wave_mode]): splits single waveforms,
    // plain vs ring triangle, and test-forced pulse so the cycle skips redundant checks.
    wave_mode: u8,
    // The chip model's combined-waveform tables and writeback rule. Never serialized.
    tables: &'static WaveTables,
}

/// Pulse + triangle on the shared waveform-DAC input nodes, while the pulse is high: what
/// the DAC reads for each 12-bit triangle value. Each bit line settles to a level set by
/// the triangle's bits around it, nearer ones counting more: `up` is the weight ratio for
/// each step toward the top bit, `down` for each step toward the bottom, both as
/// fractions. A line counts as high past `th` (in thousandths of the weights' sum); over
/// a width `soft` around it (thousandths, 0 for a hard edge) it reads partly high. With
/// `own` a bit the triangle holds low stays low and its own state is left out of the sum.
///
/// The form and the numbers are FITTED, not read from the die: to one cycle of a held
/// `$51` at pulse width `$800`, recovered by folding a note of one tune's SOASC recording
/// on its period, for each chip (agent_docs/findings-measurements.md, 2026-12-28). Integer
/// arithmetic only, so the table is the same on every target.
const fn pulse_tri_table(up: (i64, i64), down: (i64, i64), th: i64, soft: i64, own: bool) -> [u16; 4096] {
    // w[i][j]: what bit j counts for on bit i's line, in units of 2^-20.
    let mut w = [[0i64; 12]; 12];
    let mut sum = [0i64; 12];
    let mut i = 0;
    while i < 12 {
        let mut j = 0;
        while j < 12 {
            let mut x = 1i64 << 20;
            let (num, den, steps) = if j > i { (up.0, up.1, j - i) } else { (down.0, down.1, i - j) };
            let mut s = 0;
            while s < steps {
                x = x * num / den;
                s += 1;
            }
            w[i][j] = if i == j && own { 0 } else { x };
            sum[i] += w[i][j];
            j += 1;
        }
        i += 1;
    }
    let mut table = [0u16; 4096];
    let mut v = 0;
    while v < 4096 {
        let mut out = 0i64; // in units of 2^-12 of a DAC step
        let mut i = 0;
        while i < 12 {
            let mut level = 0i64;
            let mut j = 0;
            while j < 12 {
                if v >> j & 1 != 0 {
                    level += w[i][j];
                }
                j += 1;
            }
            let over = level * 1000 - th * sum[i];
            let mut on = if soft == 0 {
                if over > 0 { 4096 } else { 0 }
            } else {
                let x = over * 4096 / (sum[i] * soft) + 2048;
                if x < 0 { 0 } else if x > 4096 { 4096 } else { x }
            };
            if own && v >> i & 1 == 0 {
                on = 0;
            }
            out += on << i;
            i += 1;
        }
        let out = (out + 2048) >> 12;
        table[v] = if out > 0xFFF { 0xFFF } else { out as u16 };
        v += 1;
    }
    table
}

/// The selections that read the table ([Oscillator::combined]). The table was fitted to
/// pulse + triangle. Pulse + sawtooth reads it too, and on the 6581 all three together.
/// Chosen by SOASC distance on two tunes for each waveform (findings-measurements.md,
/// 2026-12-28). Triangle + sawtooth has a table of its own on each chip, read with the
/// sawtooth alone (`SAW_TABLED_*`), which on the 8580 all three together read as well.
const TABLED_8580: u16 = 1 << 5 | 1 << 6;
const TABLED_6581: u16 = TABLED_8580 | 1 << 7;
const SAW_TABLED_8580: u16 = 1 << 3 | 1 << 7;
const SAW_TABLED_6581: u16 = 1 << 3;

static PULSE_TRI_8580: [u16; 4096] = pulse_tri_table((13, 10), (65, 100), 700, 300, false);
static PULSE_TRI_6581: [u16; 4096] = pulse_tri_table((13, 10), (9, 10), 600, 0, true);

/// Triangle + sawtooth on the 8580, read with the sawtooth's value: all but silent (a few
/// low bits at most) until the sawtooth's top three bits are all high, the last eighth
/// of its period, then about half of full scale for a sixteenth and near full scale,
/// rising, for the last sixteenth.
///
/// MEASURED (2026-12-28, findings-measurements.md): the same rule as [pulse_tri_table]
/// with other numbers, fitted to a tune that holds the waveform alone on an 8580
/// recording. PROVISIONAL: that the triangle has no say (the tune never ring-modulates
/// it), and that with the pulse selected too the same table sounds while the pulse is
/// high (one tune's distance fell, a second's, whose pairing is in doubt, rose a little).
static SAW_TRI_8580: [u16; 4096] = pulse_tri_table((3, 10), (2, 10), 930, 150, true);

/// Triangle + sawtooth on the 6581, read with the sawtooth's value: a bit is high when it
/// and the four below it are high in the sawtooth, and the top bit never is. So the
/// output is a narrow pulse (1/64 of the period) twice a period, one of half the height
/// and width between each two, and so on down: quiet and thin.
///
/// MEASURED (2026-12-28, findings-measurements.md): read off the MOS6581R4 recording of
/// a tune that holds the waveform alone, where it fits to the recording's noise; runs of
/// four or six bits and a top bit that counts do not. PROVISIONAL: that the triangle has
/// no say (never ring-modulated there). One chip: the R3 recording of the same tune is
/// too noisy to say whether it does the same.
static SAW_TRI_6581: [u16; 4096] = saw_run_table();

const fn saw_run_table() -> [u16; 4096] {
    let mut table = [0u16; 4096];
    let mut v = 0;
    while v < 4096 {
        let saw = v as u16 & 0x7FF;
        table[v] = saw & saw << 1 & saw << 2 & saw << 3 & saw << 4 & 0xFFF;
        v += 1;
    }
    table
}

/// The register bits the noise waveform reads ([noise_out]).
const NOISE_TAPS: u32 = 1 << 20 | 1 << 18 | 1 << 14 | 1 << 11 | 1 << 9 | 1 << 5 | 1 << 2 | 1;

/// What the noise waveform reads while the test bit holds the register at its seed.
const NOISE_OF_SEED: u16 = noise_out(LFSR_SEED);

impl Oscillator {
    pub fn new() -> Self {
        Self {
            acc: 0,
            prev_acc: 0,
            freq_step: 0,
            pw_thresh: 0,
            lfsr: LFSR_SEED,
            wave_out: 0,
            noise: NOISE_OF_SEED,
            ctrl: 0,
            wave_mode: 0,
            tables: &TABLES_8580,
        }
    }

    fn encode_wave_mode(ctrl: u8) -> u8 {
        match ctrl >> 4 {
            0 => 0,
            1 => if ctrl & CTRL_RING == 0 { 1 } else { 3 },
            2 => 2,
            4 => if ctrl & CTRL_TEST == 0 { 4 } else { 5 },
            8 => 6,
            _ => 7,
        }
    }

    #[cfg(test)]
    pub(crate) fn set_acc(&mut self, acc24: u32) {
        self.acc = (acc24 & ACC_MASK) << ACC_SHIFT;
    }

    #[cfg(test)]
    pub(crate) fn set_freq(&mut self, freq: u16) {
        self.freq_step = (freq as u32) << ACC_SHIFT;
    }

    #[cfg(test)]
    pub(crate) fn set_pw(&mut self, pw: u16) {
        self.pw_thresh = ((pw & 0xFFF) as u32) << PW_SHIFT;
    }

    #[cfg(test)]
    pub(crate) fn acc24(&self) -> u32 {
        self.acc >> ACC_SHIFT
    }

    #[cfg(test)]
    pub(crate) fn freq(&self) -> u16 {
        (self.freq_step >> ACC_SHIFT) as u16
    }

    #[cfg(test)]
    pub(crate) fn pw(&self) -> u16 {
        (self.pw_thresh >> PW_SHIFT) as u16
    }

    /// The chip this oscillator is part of: the two differ in their combined waveforms.
    pub(crate) fn set_model(&mut self, model: crate::chip::ChipModel) {
        self.tables = match model {
            crate::chip::ChipModel::Mos6581 => &TABLES_6581,
            crate::chip::ChipModel::Mos8580 => &TABLES_8580,
        };
    }

    pub(crate) fn set_ctrl(&mut self, v: u8) {
        // A write that takes both the waveform and the ring bit away from a
        // ring-modulated triangle: the level the DAC keeps ([Oscillator::update_output_from],
        // "No waveform selected") is the triangle's as it stands without the ring, not
        // the turned-over one. PROVISIONAL, INFERRED from two tunes that switch such a
        // voice to `$08` under an open envelope (Noisy Pillars 2015, Delta Run): with the
        // turned-over level kept, their distances rose by 0.5 and 2.2 dB on the 8580
        // recordings; with this one by 0.4 and 0.7 (findings-measurements.md, "The joint
        // fit"). Read as the ring bit letting go before the selection does.
        if v >> 4 == 0 && v & CTRL_RING == 0 && self.ctrl >> 4 == CTRL_TRI >> 4 && self.ctrl & CTRL_RING != 0 {
            self.wave_out = self.plain_triangle();
        }
        self.ctrl = v;
        self.wave_mode = Self::encode_wave_mode(v);
    }

    /// Write one of the voice's first five registers.
    #[inline]
    pub(crate) fn write(&mut self, reg: u8, val: u8) {
        match reg {
            0 => self.freq_step = (self.freq_step & 0x00FF_0000) | ((val as u32) << ACC_SHIFT),
            1 => self.freq_step = (self.freq_step & 0x0000_FF00) | ((val as u32) << (ACC_SHIFT + 8)),
            2 => self.pw_thresh = (self.pw_thresh & 0xF000_0000) | ((val as u32) << PW_SHIFT),
            3 => self.pw_thresh = (self.pw_thresh & 0x0FF0_0000) | (((val & 0x0F) as u32) << (PW_SHIFT + 8)),
            _ => self.set_ctrl(val),
        }
    }

    /// One cycle of the three accumulators and noise registers, hard sync included.
    #[inline(always)]
    pub(crate) fn tick_all(osc: &mut [Oscillator; 3]) {
        if (osc[0].ctrl | osc[1].ctrl | osc[2].ctrl) & (CTRL_TEST | CTRL_SYNC) == 0 {
            // No voice holds its test bit or is synced, as in most cycles of most tunes:
            // the three accumulators only count (24-bit wraparound is free in bits 31..8).
            for o in osc.iter_mut() {
                o.prev_acc = o.acc;
                o.acc = o.acc.wrapping_add(o.freq_step);
            }
        } else {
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
        }
        // The noise registers: bit 19 (bit 27 in shifted layout) of an accumulator rises
        // once in 2^20 counts, so one test for the three of them stands before an
        // out-of-line cold helper.
        let rose19 = (osc[0].acc & !osc[0].prev_acc) | (osc[1].acc & !osc[1].prev_acc) | (osc[2].acc & !osc[2].prev_acc);
        if rose19 & BIT19_SHIFTED != 0 {
            Self::tick_all_noise(osc);
        }
    }

    /// Out-of-line noise-register clock for all three voices (runs < 1 % of cycles).
    #[cold]
    #[inline(never)]
    fn tick_all_noise(osc: &mut [Oscillator; 3]) {
        for o in osc.iter_mut() {
            o.tick_noise();
        }
    }

    /// Cycles until the accumulator's MSB next rises, at least 1. None if it never does.
    pub(crate) fn cycles_to_msb_rise(&self) -> Option<u64> {
        let freq = self.freq_step >> ACC_SHIFT;
        if self.test() || freq == 0 {
            return None;
        }
        let acc = self.acc >> ACC_SHIFT;
        let to = if acc & BIT23 == 0 { BIT23 } else { BIT23 + ACC_MASK + 1 };
        Some(((to - acc) as u64).div_ceil(freq as u64))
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
            self.noise = NOISE_OF_SEED;
            return;
        }
        let (from, freq) = ((self.acc >> ACC_SHIFT) as u64, (self.freq_step >> ACC_SHIFT) as u64);
        let to = from + freq * cycles;
        if noise {
            // Bit 19 rises once in every 2^20 counts, and no step is long enough to pass it.
            let rises = |count: u64| (count + BIT19 as u64) >> 20;
            let empties = self.pulse_empties_noise();
            let pw = (self.pw_thresh >> PW_SHIFT) as u16;
            let mut lfsr = self.lfsr;
            for rise in rises(from)..rises(to) {
                if empties {
                    // The accumulator on the cycle of this rise, as [Oscillator::tick_noise]
                    // sees it: the first count at or past the one where bit 19 rises.
                    let boundary = ((rise + 1) << 20) - BIT19 as u64;
                    let at = from + (boundary - from).div_ceil(freq) * freq;
                    if (((at & ACC_MASK as u64) >> 12) as u16) < pw {
                        lfsr &= !NOISE_TAPS;
                    }
                }
                lfsr = lfsr_step(lfsr);
            }
            self.lfsr = lfsr;
            self.noise = noise_out(lfsr);
        }
        self.acc = ((to & ACC_MASK as u64) as u32) << ACC_SHIFT;
    }

    #[inline(always)]
    pub(crate) fn test(&self) -> bool {
        self.ctrl & CTRL_TEST != 0
    }

    #[inline(always)]
    pub(crate) fn sync_enabled(&self) -> bool {
        self.ctrl & CTRL_SYNC != 0
    }

    /// Current accumulator MSB (bit 23, stored at bit 31): the hard-sync and ring-mod source signal.
    #[inline(always)]
    pub(crate) fn msb(&self) -> bool {
        self.acc & BIT23_SHIFTED != 0
    }

    /// MSB rose on this cycle's accumulator update (evaluated post-add, pre-sync-reset).
    #[inline(always)]
    pub(crate) fn msb_rose(&self) -> bool {
        self.prev_acc & BIT23_SHIFTED == 0 && self.acc & BIT23_SHIFTED != 0
    }

    /// Phase-accumulator update for one chip cycle. Sync resets and noise clocking are
    /// applied by the chip afterwards because they depend on the other voices' new state.
    #[inline(always)]
    pub(crate) fn tick(&mut self) {
        self.prev_acc = self.acc;
        if self.test() {
            // Test bit holds the accumulator at zero. PROVISIONAL: the noise register is
            // reseeded instantly; the die fills it gradually while test is held.
            self.acc = 0;
            self.lfsr = LFSR_SEED;
            self.noise = NOISE_OF_SEED;
        } else {
            self.acc = self.acc.wrapping_add(self.freq_step);
        }
    }

    /// Hard-sync reset, applied when this voice's sync source MSB rose this cycle.
    #[inline(always)]
    pub(crate) fn sync_reset(&mut self) {
        self.acc = 0;
    }

    /// Clock the noise LFSR if accumulator bit 19 rose this cycle (post sync resets: a
    /// reset that clears bit 19 suppresses the edge).
    #[inline(always)]
    pub(crate) fn tick_noise(&mut self) {
        if self.acc & BIT19_SHIFTED != 0 && self.prev_acc & BIT19_SHIFTED == 0 {
            if self.pulse_empties_noise() && self.acc < self.pw_thresh {
                self.lfsr &= !NOISE_TAPS;
            }
            self.lfsr = lfsr_step(self.lfsr);
            self.noise = noise_out(self.lfsr);
        }
    }

    /// Noise and pulse selected together: the pulse, while low, holds the waveform lines
    /// down, and the noise register's output bits take that level when the register is
    /// clocked. A few clocks under a low pulse empty it, and it stays empty (silent, for
    /// noise alone too) until the test bit fills it again.
    ///
    /// The 8580 only. MEASURED as far as the silence goes (2026-12-28,
    /// findings-measurements.md): frames of `$C1` with a free-running register are 24 to
    /// 30 dB under the same voice's `$41` frames on an 8580 recording, from the first one
    /// on, and a second tune's distance fell to a quarter. PROVISIONAL: that the register
    /// is what empties (it is how the published accounts have it; no recording here plays
    /// noise alone after such a frame), and that it happens on the register's clock. The
    /// 6581 is left out: the same rule made that second tune worse there. Noise with
    /// triangle or sawtooth is left as it was on both.
    #[inline(always)]
    fn pulse_empties_noise(&self) -> bool {
        self.tables.writeback && self.ctrl & (CTRL_NOISE | CTRL_PULSE | CTRL_TEST) == CTRL_NOISE | CTRL_PULSE
    }

    /// Recompute the 12-bit waveform output. `ring_msb` is the ring-mod source's MSB.
    pub(crate) fn update_output(&mut self, ring_msb: bool) {
        self.update_output_from(if ring_msb { BIT23_SHIFTED } else { 0 });
    }

    /// [Oscillator::update_output], given the ring-mod source's shifted accumulator. One
    /// waveform alone, which is nearly every cycle of every tune, is read straight off:
    /// ANDed with the all-ones start of the general rule it is itself, and that rule's
    /// pull-down applies to combinations only. Returns the new 12-bit output so the chip
    /// can mix it directly from a register without reloading `self.wave_out`.
    #[inline(always)]
    pub(crate) fn update_output_from(&mut self, ring_acc: u32) -> u16 {
        let out = match self.wave_mode {
            // No waveform selected: the DAC input floats, and keeps what it last had.
            // PROVISIONAL: kept without end. On a chip it drains away, and how fast is
            // not measured. Until 2026-12-30 it fell to zero here in about 1 ms, which
            // no probe tune could tell from 33 ms (their wave-0 stretches ride under a
            // closed gate). Switchblade leaves its voices here for a frame at a time
            // with the envelope up, and both chips' recordings fit a level kept for
            // 80 ms or longer; the fall was a thump seven times a second that no
            // recording has (findings-measurements.md, "Switchblade"). Thirteen more
            // tunes found by scanning for this put it at a second or longer on both
            // chips, with no upper bound ("No waveform under an open envelope"). A hold
            // with an end needs a counter for each voice, new state in the snapshot.
            0 => return self.wave_out,
            1 => self.plain_triangle(),
            2 => self.saw(),
            3 => self.ring_triangle(ring_acc),
            4 => if self.acc >= self.pw_thresh { 0xFFF } else { 0 },
            5 => 0xFFF,
            6 => self.noise,
            _ => self.combined(ring_acc & BIT23_SHIFTED != 0),
        };
        self.wave_out = out;
        out
    }

    /// Two or more waveforms selected at once.
    #[inline(never)]
    fn combined(&self, ring_msb: bool) -> u16 {
        if self.tables.saw_tabled >> (self.ctrl >> 4) & 1 != 0 {
            // Triangle + sawtooth: the chip's table, read with the sawtooth alone. With
            // the pulse selected too, nothing while the pulse is low.
            let low = self.ctrl & CTRL_PULSE != 0 && self.pulse() == 0;
            return if low { 0 } else { self.tables.saw_tri[self.saw() as usize] };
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
        if self.tables.tabled >> (self.ctrl >> 4) & 1 != 0 {
            // The fitted table, read with what the selected waveforms leave high. A low
            // pulse leaves nothing, and the table's first entry is zero.
            return self.tables.pulse_tri[out as usize];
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
        out
    }

    #[inline(always)]
    pub(crate) fn output(&self) -> u16 {
        self.wave_out
    }

    /// Plain triangle (no ring modulation): accumulator bits 22..12 (30..20 in shifted
    /// layout) shifted up one (LSB grounded, peak 0xFFE), folded by bit 31.
    #[inline(always)]
    fn plain_triangle(&self) -> u16 {
        let flip = ((self.acc as i32) >> 31) as u32;
        (((self.acc ^ flip) >> 19) & 0xFFE) as u16
    }

    /// Ring-modulated triangle: fold control is bit 31 XORed with the inverse of the
    /// source's bit 31 (see [Oscillator::triangle_from]).
    #[inline(always)]
    fn ring_triangle(&self, ring_acc: u32) -> u16 {
        let fold = self.acc ^ !ring_acc;
        let flip = ((fold as i32) >> 31) as u32;
        (((self.acc ^ flip) >> 19) & 0xFFE) as u16
    }

    /// Triangle: accumulator bits 22..12 shifted up one (LSB grounded, so 11-bit
    /// resolution, peak 0xFFE), folded by the MSB. Ring mod XORs the inverse of the source
    /// MSB into the fold control ([Oscillator::triangle_from]).
    fn triangle(&self, ring_msb: bool) -> u16 {
        if self.ctrl & CTRL_RING != 0 {
            self.ring_triangle(if ring_msb { BIT23_SHIFTED } else { 0 })
        } else {
            self.plain_triangle()
        }
    }

    /// Sawtooth: accumulator top 12 bits (bits 31..20 in shifted layout).
    #[inline(always)]
    fn saw(&self) -> u16 {
        (self.acc >> 20) as u16
    }

    /// Pulse: comparator between accumulator top 12 bits and the pulse-width register:
    /// high while acc >= pw. Polarity SETTLED BY MEASUREMENT (2026-07-13): pw=0 must be
    /// constant HIGH so that combined pulse+triangle at pw=0 passes the triangle --
    /// Kentilla's `51` arps are audible on the real 8580 recording and collapse to
    /// silence under the opposite polarity (SOASC ratio 0.80 -> 5.67). Matches the
    /// datasheet's "0 = constant DC" and the test-bit-forces-high trick.
    #[inline(always)]
    fn pulse(&self) -> u16 {
        if self.test() || self.acc >= self.pw_thresh {
            0xFFF
        } else {
            0
        }
    }

    fn noise(&self) -> u16 {
        self.noise
    }

    /// Fixed-layout state serialization (little-endian), for the runner snapshot.
    pub(crate) fn save(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&(self.acc >> ACC_SHIFT).to_le_bytes());
        out.extend_from_slice(&(self.prev_acc >> ACC_SHIFT).to_le_bytes());
        out.extend_from_slice(&((self.freq_step >> ACC_SHIFT) as u16).to_le_bytes());
        out.extend_from_slice(&((self.pw_thresh >> PW_SHIFT) as u16).to_le_bytes());
        out.push(self.ctrl);
        out.extend_from_slice(&self.lfsr.to_le_bytes());
        out.extend_from_slice(&self.wave_out.to_le_bytes());
    }

    pub(crate) fn load(&mut self, r: &mut crate::snap::Reader) -> Option<()> {
        self.acc = (r.u32()? & ACC_MASK) << ACC_SHIFT;
        self.prev_acc = (r.u32()? & ACC_MASK) << ACC_SHIFT;
        self.freq_step = (r.u16()? as u32) << ACC_SHIFT;
        self.pw_thresh = ((r.u16()? & 0xFFF) as u32) << PW_SHIFT;
        self.ctrl = r.u8()?;
        self.wave_mode = Self::encode_wave_mode(self.ctrl);
        self.lfsr = r.u32()? & 0x7F_FFFF;
        self.noise = noise_out(self.lfsr);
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
pub(crate) const fn noise_out(lfsr: u32) -> u16 {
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
        o.set_freq(0x1234);
        for _ in 0..100 {
            o.tick();
        }
        assert_eq!(o.acc24(), (100 * 0x1234u32) & ACC_MASK);
        o.set_acc(ACC_MASK);
        o.tick();
        assert_eq!(o.acc24(), 0x1234 - 1);
    }

    #[test]
    fn test_bit_holds_accumulator_and_reseeds_lfsr() {
        let mut o = Oscillator::new();
        o.set_freq(0x4000);
        for _ in 0..10 {
            o.tick();
        }
        assert_ne!(o.acc24(), 0);
        o.lfsr = 0x1234;
        o.noise = noise_out(o.lfsr);
        o.set_ctrl(CTRL_TEST | CTRL_SAW);
        o.tick();
        assert_eq!(o.acc24(), 0);
        assert_eq!(o.lfsr, LFSR_SEED);
        o.set_ctrl(CTRL_SAW);
        o.tick();
        assert_eq!(o.acc24(), 0x4000);
    }

    #[test]
    fn saw_is_top_12_bits() {
        let mut o = Oscillator::new();
        o.set_ctrl(CTRL_SAW);
        o.set_acc(0xABC_DEF);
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
            o.set_acc(acc);
            o.update_output(false);
            assert_eq!(o.output(), want, "acc={acc:#08x}");
        }
    }

    #[test]
    fn ring_mod_inverts_fold_when_source_msb_low() {
        let mut o = Oscillator::new();
        o.set_ctrl(CTRL_TRI | CTRL_RING);
        o.set_acc(0x400_000); // rising half
        o.update_output(true);
        let plain = o.output();
        o.update_output(false); // source MSB low -> fold inverted
        let rung = o.output();
        assert_eq!(plain, 0x800);
        assert_eq!(rung, 0xFFE - 0x800);
    }

    #[test]
    fn a_ring_triangle_switched_off_keeps_the_plain_triangle() {
        let mut o = Oscillator::new();
        o.set_ctrl(CTRL_TRI | CTRL_RING);
        o.set_acc(0x200_000);
        o.update_output(false); // source MSB low: turned over
        assert_eq!(o.output(), 0xFFE - 0x400);
        o.set_ctrl(CTRL_TEST);
        o.update_output(false);
        assert_eq!(o.output(), 0x400);
        // The ring bit left on, or another waveform before: what the DAC had.
        for (before, after, kept) in [(CTRL_TRI | CTRL_RING, CTRL_RING, 0xFFE - 0x400), (CTRL_TRI, 0, 0x400), (CTRL_SAW | CTRL_RING, 0, 0x200)] {
            let mut o = Oscillator::new();
            o.set_ctrl(before);
            o.set_acc(0x200_000);
            o.update_output(false);
            o.set_ctrl(after);
            o.update_output(false);
            assert_eq!(o.output(), kept, "{before:#04x} to {after:#04x}");
        }
    }

    #[test]
    fn pulse_duty_matches_width() {
        let mut o = Oscillator::new();
        o.set_ctrl(CTRL_PULSE);
        o.set_pw(0x800);
        let mut high = 0u32;
        for top in 0..4096u32 {
            o.set_acc(top << 12);
            o.update_output(false);
            if o.output() == 0xFFF {
                high += 1;
            }
        }
        assert_eq!(high, 2048);
        // pw = 0 is constant DC (datasheet).
        o.set_pw(0);
        o.set_acc(0);
        o.update_output(false);
        assert_eq!(o.output(), 0xFFF);
    }

    #[test]
    fn no_waveform_keeps_what_the_dac_last_had() {
        let mut o = Oscillator::new();
        o.set_ctrl(CTRL_SAW);
        o.set_acc(0x555_000);
        o.update_output(false);
        assert_eq!(o.output(), 0x555);
        o.set_ctrl(0);
        o.set_acc(0x123_000);
        // Whatever the accumulator does, and for as long as nothing is selected.
        for _ in 0..200_000 {
            o.update_output(false);
            assert_eq!(o.output(), 0x555);
        }
        // The next waveform reads from the oscillator again.
        o.set_ctrl(CTRL_SAW);
        o.update_output(false);
        assert_eq!(o.output(), 0x123);
    }

    /// A seeded xorshift32, for the tests that walk many states.
    fn next(seed: &mut u32) -> u32 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 17;
        *seed ^= *seed << 5;
        *seed
    }

    fn any(seed: &mut u32) -> Oscillator {
        let mut o = Oscillator::new();
        o.set_acc(next(seed));
        o.prev_acc = (next(seed) & ACC_MASK) << ACC_SHIFT;
        o.set_freq(next(seed) as u16);
        // A pulse width near the accumulator's top bits half the time: the comparator's edge.
        let pw = if next(seed) & 1 == 0 {
            next(seed) as u16 & 0xFFF
        } else {
            ((o.acc24() >> 12) as u16).wrapping_add((next(seed) % 3) as u16).wrapping_sub(1) & 0xFFF
        };
        o.set_pw(pw);
        o.lfsr = next(seed) & 0x7F_FFFF;
        o.noise = noise_out(o.lfsr);
        o.wave_out = next(seed) as u16 & 0xFFF;
        o
    }

    #[test]
    fn one_waveform_alone_reads_as_the_rule_for_any_selection_does() {
        // The triangle as its doc comment has it, spelled out apart from the code.
        let folded = |o: &Oscillator, ring_msb: bool| {
            let acc = o.acc24();
            let msb = (acc & BIT23 != 0) ^ (o.ctrl & CTRL_RING != 0 && !ring_msb);
            let v = if msb { !acc & ACC_MASK } else { acc };
            (((v >> 12) & 0x7FF) << 1) as u16
        };
        let mut seed = 0x5EED_0001;
        for _ in 0..200_000 {
            let mut o = any(&mut seed);
            let ring_acc = (next(&mut seed) & ACC_MASK) << ACC_SHIFT;
            let ring_msb = ring_acc & BIT23_SHIFTED != 0;
            let flags = next(&mut seed) as u8 & 0x0F;
            for sel in [CTRL_TRI, CTRL_SAW, CTRL_PULSE, CTRL_NOISE] {
                o.set_ctrl(sel | flags);
                assert_eq!(o.triangle(ring_msb), folded(&o, ring_msb));
                o.update_output_from(ring_acc);
                assert_eq!(o.wave_out, o.combined(ring_msb), "ctrl {:#04x}", o.ctrl);
            }
        }
    }

    #[test]
    fn the_fitted_tables_are_silent_with_nothing_high() {
        // What [Oscillator::combined] relies on for a low pulse.
        assert_eq!((PULSE_TRI_8580[0], PULSE_TRI_6581[0]), (0, 0));
    }

    #[test]
    fn triangle_and_sawtooth_follow_the_sawtooth_alone() {
        fn at(o: &mut Oscillator, ctrl: u8, saw: u32) -> u16 {
            o.set_ctrl(ctrl);
            o.set_acc(saw << 12);
            o.set_pw(0x800);
            o.update_output(false);
            o.wave_out
        }
        let mut o = Oscillator::new();
        for ctrl in [0x30, 0x70] {
            // Before that only a few low bits are ever left.
            let below = (0..0xE00).map(|saw| at(&mut o, ctrl, saw)).max().unwrap();
            assert!(below < 0x200, "{ctrl:02X}: {below:03X}");
            let (first, second) = (at(&mut o, ctrl, 0xE80), at(&mut o, ctrl, 0xF80));
            assert!(first > 0x400 && second > first + 0x200, "{ctrl:02X}: {first:03X} {second:03X}");
        }
        // The 6581: a bit with the four under it, the top bit never, so twice a period.
        o.set_model(crate::chip::ChipModel::Mos6581);
        for half in [0, 0x800] {
            assert_eq!(at(&mut o, 0x30, half | 0x7BF), 0x030);
            assert_eq!(at(&mut o, 0x30, half | 0x7C0), 0x400);
            assert_eq!(at(&mut o, 0x30, half | 0x7FF), 0x7F0);
            assert_eq!(at(&mut o, 0x30, half | 0x3FF), 0x3F0);
        }
        // With the pulse too it keeps the pulse + triangle table.
        assert!((0x800..0x1000).any(|saw| at(&mut o, 0x70, saw) != at(&mut o, 0x30, saw)));
    }

    #[test]
    fn a_low_pulse_empties_the_noise_register_until_the_test_bit() {
        let mut o = Oscillator::new();
        o.set_freq(0x4580);
        o.set_pw(0x630);
        let run = |o: &mut Oscillator, cycles: u32| {
            for _ in 0..cycles {
                o.tick();
                o.tick_noise();
                o.update_output(false);
            }
        };
        // Noise alone runs on, and so does pulse alone.
        o.set_ctrl(CTRL_NOISE);
        run(&mut o, 50_000);
        assert_ne!(o.lfsr, 0);
        // With the pulse it is empty within two periods of the oscillator, and silent.
        o.set_ctrl(CTRL_NOISE | CTRL_PULSE);
        run(&mut o, 2_000);
        assert_eq!((o.lfsr, o.noise, o.wave_out), (0, 0, 0));
        // Noise alone is then silent too.
        o.set_ctrl(CTRL_NOISE);
        run(&mut o, 50_000);
        assert_eq!((o.lfsr, o.wave_out), (0, 0));
        // The test bit fills the register again.
        o.set_ctrl(CTRL_NOISE | CTRL_TEST);
        run(&mut o, 1);
        o.set_ctrl(CTRL_NOISE);
        run(&mut o, 50_000);
        assert_ne!(o.lfsr, 0);
    }

    #[test]
    fn the_noise_output_is_kept_with_the_register() {
        let mut seed = 0x5EED_0002;
        let mut o = any(&mut seed);
        for _ in 0..200_000 {
            match next(&mut seed) % 64 {
                0 => o.set_ctrl(next(&mut seed) as u8),
                1 => o.set_freq(next(&mut seed) as u16),
                2 => o.advance((next(&mut seed) % 5_000) as u64, next(&mut seed) & 1 != 0),
                _ => {
                    o.tick();
                    o.tick_noise();
                }
            }
            assert_eq!(o.noise, noise_out(o.lfsr));
        }
    }

    #[test]
    fn the_three_count_alike_with_and_without_the_rare_bits_looked_at() {
        // tick_all leaves out the test bit and hard sync when no voice has either set.
        let mut seed = 0x5EED_0003;
        for round in 0..200_000 {
            let mut osc = [any(&mut seed), any(&mut seed), any(&mut seed)];
            for o in &mut osc {
                o.set_ctrl(next(&mut seed) as u8 & !(CTRL_TEST | CTRL_SYNC));
                if round % 4 == 0 {
                    // About to raise bit 19: the noise register's clock.
                    let acc24 = (o.acc24() & !0xF_FFFF) | (BIT19 - 1 - next(&mut seed) % 0x1_0000);
                    o.set_acc(acc24);
                }
            }
            let mut each = osc.clone();
            for o in &mut each {
                o.tick();
                o.tick_noise();
            }
            Oscillator::tick_all(&mut osc);
            for (a, b) in osc.iter().zip(&each) {
                assert_eq!((a.acc, a.prev_acc, a.lfsr, a.noise), (b.acc, b.prev_acc, b.lfsr, b.noise));
            }
        }
    }
}
