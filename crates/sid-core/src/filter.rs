//! The shared analog multimode filter, phase 2: forward circuit modeling of the
//! die-documented topology (a two-integrator state-variable loop with a summing stage;
//! LP/BP/HP taps selected by the mode register, resonance as damped feedback), with a
//! small per-revision parameter set fitted against SOASC recordings.
//!
//! Sources: die-level RE literature for the topology; the cutoff/resonance MAPPINGS are
//! parameters (see [FilterParams]), initialized from independently published 8580
//! measurements and refined by the SOASC harness fit. No emulator source consulted, and
//! no per-chip tables copied from anywhere (the ground rules).
//!
//! Runs at the chip clock in f64. Determinism law: the runtime path uses only +,-,*,/
//! (no libm), so native and wasm renders stay bit-identical. The small-angle
//! approximation this forces on the integrator coefficient (w = 2*pi*fc/clk instead of
//! 2*sin(pi*fc/clk)) is <0.05% off below 15 kHz at a 985 kHz clock: far inside
//! real-chip variance.
//!
//! 8580 first (near-linear cutoff DAC, little unit variance). The 6581 personality is
//! one chip, the SOASC MOS6581R4 capture: a measured cutoff table, a low-pass leak, a
//! weak high-pass tap, a signal-dependent cutoff and a resonance range of its own. Its
//! input distortion and notch residue are still the 8580's. What is measured, borrowed and
//! open on the 6581 is listed in agent_docs/architecture-chip.md, "The 6581 model".

use crate::chip::PAL_CLOCK_HZ;

/// Mode-register bits ($18) relevant to the filter.
pub const MODE_LP: u8 = 0x10;
pub const MODE_BP: u8 = 0x20;
pub const MODE_HP: u8 = 0x40;

/// Below this a filter or coupling state is taken as zero. A state decaying after its
/// input stops would otherwise reach the subnormal range and stay there, where one
/// multiply costs many times a normal one: measured 2026-12-18 at 4 to 10 times the
/// render cost of a whole tune, from the first filtered note that dies away. Full scale
/// of these states is about 1e6, so this is over 700 dB down and far below what the f32
/// output can carry next to the mixer DC; outputs compared identical bit for bit.
pub(crate) const TINY: f64 = 1e-30;

/// Cutoff S-curve resolution: cutoff-in-Hz sampled at this many equally-spaced points
/// across the 11-bit fc register (fc = i * 2048/(KNOTS-1)). The runtime interpolates
/// linearly between knots, so the curve is arbitrary in shape yet evaluated with only
/// arithmetic (no libm) -- the native/wasm bit-identity law.
pub const CUTOFF_KNOTS: usize = 17;

/// Per-revision filter personality: the fitted parameter set (plan: "the chip lottery,
/// as a patch"). Kept tiny on purpose; the SOASC fit explores exactly these knobs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FilterParams {
    /// Cutoff at register 0, Hz.
    pub base_hz: f64,
    /// Cutoff slope, Hz per register step (the 8580 DAC is near-linear; published
    /// measurements put the full range at roughly 30 Hz to ~12.5 kHz).
    pub step_hz: f64,
    /// Q at resonance register 0 (a 2-pole SVF's natural 0.707) and at 15. Damping in
    /// the loop is 1/Q.
    pub q_min: f64,
    pub q_max: f64,
    /// Gain mismatch between the summed LP and HP taps. An ideal SVF's LP+HP is a
    /// perfect null at cutoff; on the chip the analog sums never cancel exactly and
    /// the residue is BP-phased (measured on RoboCop 3's res-15 notch: the real 8580
    /// bottoms out ~29 dB SHALLOWER than the ideal null). Applied as `mismatch * bp`
    /// when both LP and HP are selected -- the only mode where it is observable.
    pub notch_leak: f64,
    /// Input-stage distortion (OTA saturation with a biased operating point): applied
    /// as x + a2*x^2 - a2/2*x^3 on the [-1,1]-normalized filter input. The even term
    /// creates the intermodulation difference tones a linear filter cannot (measured
    /// on RoboCop 3, the probe tune driving the filter with ALL voices at res 15:
    /// a2 = 0.2 is the sweep optimum, 5.72 -> 5.14 dB, and neutral within 0.02 dB on
    /// Delta/Hawkeye/Cybernoid II). PROVISIONAL for the 6581: never refitted there, and
    /// the 6581 now also has `fc_mod`, which this was fitted without.
    pub input_a2: f64,
    /// High-frequency feedthrough of the low-pass tap: the fraction of the HP node that
    /// reaches the output when LP is selected without HP, so the low-pass bottoms out at
    /// `20*log10(lp_leak)` dB instead of falling at 12 dB/octave forever. 0 = ideal.
    pub lp_leak: f64,
    /// Gain of the high-pass tap relative to the low-pass and band-pass taps where it
    /// is summed into the output. 1 = the ideal equal-weight sum. It also scales
    /// high-pass on its own, which no measurement covers (INFERRED from the sums).
    pub hp_gain: f64,
    /// Signal-dependent cutoff: how far the signal moves the effective cutoff register,
    /// in register steps per unit of the [-1,1]-normalized three-voice full scale. The
    /// 6581's integrator resistors are transistors whose conductance depends on the
    /// voltage across them as well as on the control voltage (die-level literature), so
    /// the cutoff follows the signal within each cycle of the waveform. The node that
    /// moves it here is the band-pass one, chosen by measurement over the input, the
    /// high-pass and low-pass nodes and a per-integrator variant (see the plan). Because
    /// the cutoff curve is convex, a loud signal raises the average cutoff and adds
    /// harmonics above it. 0 = off, and the filter is then exactly the linear one.
    pub fc_mod: f64,
    /// Cutoff-in-Hz at [CUTOFF_KNOTS] equally-spaced fc points, for a non-linear cutoff
    /// map. ALL-ZERO means "use the linear base+step map" (the 8580, whose DAC is
    /// near-linear). The 6581's cutoff is an S-curve -- lower/flatter at the bottom of
    /// the register, rising steeply near the top -- which a linear map cannot follow; a
    /// filter-heavy 6581 tune (Delta) sat 45% over the chip-lottery scale until this was
    /// fitted. See [FilterParams::cutoff_hz].
    pub cutoff_knots: [f32; CUTOFF_KNOTS],
}

impl FilterParams {
    /// 8580 parameter set. The slope (6.0 Hz/step) matched the published measurements
    /// in every round. base/q/leak were SETTLED by a direct transfer-function
    /// measurement on RoboCop 3 (2026-07-13: recording vs an unfiltered render of the
    /// same trace, averaged at the arp note frequencies): the res-15 LP+HP null sits
    /// at ~420 Hz for fc=64 (= base 30 on the 6.0 slope, the published linear map),
    /// is ~20 dB deep (notch_leak 0.04 -> eps*Q = -20.4 dB), and has exactly the
    /// Q=2.4 width (-10.7 dB measured at +-6 percent off-center vs -10.8 computed).
    /// An earlier Delta refit chose base 150, but on the repaired (fine-aligned,
    /// masked) metric Delta is indifferent (2.21 vs 2.24 dB) -- that pick was metric
    /// noise. Fit quality tracks trace AND metric quality; refit if either changes.
    pub fn mos8580() -> Self {
        // All-zero cutoff_knots -> the linear base+step map (the 8580 DAC is near-linear).
        FilterParams { base_hz: 30.0, step_hz: 6.0, q_min: 0.707, q_max: 2.4, notch_leak: 0.04, input_a2: 0.2, lp_leak: 0.0, hp_gain: 1.0, fc_mod: 0.0, cutoff_knots: [0.0; CUTOFF_KNOTS] }
    }

    /// 6581 personality: ONE chip, the SOASC MOS6581R4 capture. The cutoff table is
    /// MEASURED per register bucket (2026-12-11, `soasc_compare --tf`: the filter each
    /// recording applied, fitted per held setting on ten tunes): flat near 290 Hz up to
    /// fc ~770, then rising about 3.5x per 256 steps. Knots above fc 1408 are
    /// EXTRAPOLATED (no tune dwells there with enough routed signal).
    ///
    /// It replaced a power curve (60 + 8940*(fc/2047)^2) fitted on Delta alone, which
    /// was 3x too low at the bottom and 2-4x too high through the middle for every other
    /// tune. Delta reads 2-6x brighter at the same register values and scored worse on
    /// this table (0.71 -> 1.14). That turned out to be the signal-dependent cutoff
    /// (`fc_mod`), which only a tune routing nearly everything through the filter
    /// shows; this table is the small-signal curve. The SOASC MOS6581R3 chip reads 5-30x
    /// higher still; a different chip is a different table.
    /// step_hz stays as the (unused) linear fallback.
    pub fn mos6581() -> Self {
        FilterParams {
            base_hz: 30.0,
            step_hz: 4.0,
            q_min: 0.707,
            // Not the 8580's 2.4. WEAKLY HELD: the transfer fits read 1.5 to 2.4 at
            // resonance 15, but no value from 0.9 to 1.7 moves the mean distance one way.
            q_max: 1.2,
            notch_leak: 0.04,
            input_a2: 0.2,
            // 0.03 = a floor 30 dB down. REFITTED 2026-12-12 with `fc_mod` in place, which
            // supplies part of the stopband energy the leak used to stand in for: it was
            // 0.05, a user decision by ear on Katakis (2026-12-11), and Katakis' own
            // optimum is now 0.02-0.03. Ghouls'n Ghosts wants more, Green Beret and Wizball
            // want none (see the plan).
            lp_leak: 0.03,
            // MEASURED 2026-12-12 with `soasc_compare --tf`: on the three tunes that sum
            // the high-pass tap with another (RoboCop 3 LP+HP, Bionic Commando BP+HP,
            // Wizball LP+BP+HP) the recording's other taps read 4.6 to 6 dB over it. The
            // harness sweep has its minimum at the same value.
            hp_gain: 0.58,
            // 1000 is the user's choice (2026-12-12, 23 tunes, stick v3), over 500, the
            // largest value that raised no tune's distance: at 1000 Delta, CiaTno and
            // Wizball improve further, and Noisy Pillars gets 0.16 dB worse. In those
            // three nearly all of the signal power goes through the filter while a voice
            // is routed (the findings give Delta 85-100 %, CiaTno 92 %). That is not all
            // of the time: CiaTno routes one voice for a third of its first two minutes
            // and nothing for the rest (measured 2026-12-18). See the findings record.
            fc_mod: 1000.0,
            cutoff_knots: [
                280.0, 280.0, 285.0, 290.0, 290.0, 300.0, 340.0, 560.0, 670.0, 944.0, 2200.0, 3300.0, 5000.0, 7000.0, 9000.0, 10500.0,
                12000.0,
            ],
        }
    }

    /// Cutoff at fc, in Hz. All-zero `cutoff_knots` selects the linear base+step map;
    /// otherwise a piecewise-LINEAR interpolation of the knot table, evaluated with
    /// integer segment selection + one lerp (no libm on this per-cycle path).
    pub fn cutoff_hz(&self, fc: u16) -> f64 {
        if self.cutoff_knots[CUTOFF_KNOTS - 1] == 0.0 {
            return self.base_hz + self.step_hz * fc as f64;
        }
        const SEG: usize = 2048 / (CUTOFF_KNOTS - 1); // fc registers per knot interval
        let fc = (fc as usize).min(2047);
        let seg = (fc / SEG).min(CUTOFF_KNOTS - 2);
        let t = (fc - seg * SEG) as f64 / SEG as f64;
        let a = self.cutoff_knots[seg] as f64;
        let b = self.cutoff_knots[seg + 1] as f64;
        a + (b - a) * t
    }

    /// The cutoff curve as one line per knot interval, already in integrator-coefficient
    /// units: w(fc) = line.0 + line.1 * fc for fc inside interval i. This is what the
    /// signal-dependent path evaluates every cycle, so it is built once per parameter
    /// set and costs a multiply, a truncation and a multiply-add to read.
    fn w_lines(&self, clock: f64) -> [(f64, f64); CUTOFF_KNOTS - 1] {
        const SEG: usize = 2048 / (CUTOFF_KNOTS - 1);
        let scale = core::f64::consts::TAU / clock;
        let mut lines = [(0.0, 0.0); CUTOFF_KNOTS - 1];
        for (i, line) in lines.iter_mut().enumerate() {
            let a = self.cutoff_hz((i * SEG) as u16);
            let slope = if self.cutoff_knots[CUTOFF_KNOTS - 1] == 0.0 {
                self.step_hz
            } else {
                (self.cutoff_knots[i + 1] as f64 - self.cutoff_knots[i] as f64) / SEG as f64
            };
            *line = (scale * (a - slope * (i * SEG) as f64), scale * slope);
        }
        lines
    }

    /// The filter's Q at resonance register value `res`, 0 to 15.
    pub fn q(&self, res: u8) -> f64 {
        self.q_min + (self.q_max - self.q_min) * (res & 0x0F) as f64 / 15.0
    }

    fn damping(&self, res: u8) -> f64 {
        1.0 / self.q(res)
    }

    /// The gain of the filter at `hz`, for drawing its curve: 1 is the level of the input.
    /// `fc`, `res` and `mode` as for [Filter::clock], whose loop this is, solved for a
    /// steady sine. It holds for a quiet input: the input distortion and the cutoff that
    /// follows the signal (`input_a2`, `fc_mod`) are left out. Uses libm, so never call it
    /// in the sample path.
    pub fn response(&self, fc: u16, res: u8, mode: u8, hz: f64) -> f64 {
        let w = core::f64::consts::TAU * self.cutoff_hz(fc) / PAL_CLOCK_HZ as f64;
        let damp = self.damping(res);
        // u = z^-1, one cycle back. From the loop: bp (1 - u) = w hp, lp (1 - u) = w bp,
        // hp = in - u lp - damp u bp. Multiplied through by (1 - u)^2, so nothing divides
        // by zero at 0 Hz.
        let angle = core::f64::consts::TAU * hz / PAL_CLOCK_HZ as f64;
        let u = (angle.cos(), -angle.sin());
        let mul = |a: (f64, f64), b: (f64, f64)| (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0);
        let d = (1.0 - u.0, -u.1);
        let d2 = mul(d, d);
        let du = mul(d, u);
        let below = (d2.0 + damp * w * du.0 + w * w * u.0, d2.1 + damp * w * du.1 + w * w * u.1);
        // The taps' weights, as in [Filter::clock].
        let (low, band, high) = (mode & MODE_LP != 0, mode & MODE_BP != 0, mode & MODE_HP != 0);
        let mut lp = 0.0;
        let mut bp = 0.0;
        let mut hp = 0.0;
        if low {
            lp -= 1.0;
        }
        if band {
            bp += 1.0;
        }
        if high {
            hp -= self.hp_gain;
        }
        if low && high {
            bp -= self.notch_leak;
        } else if low {
            hp += self.lp_leak;
        }
        let above = (lp * w * w + bp * w * d.0 + hp * d2.0, bp * w * d.1 + hp * d2.1);
        (above.0.hypot(above.1)) / below.0.hypot(below.1)
    }
}

/// Cached knot interval `[lo, hi)` and linear coefficients `(c0, c1)` for the 6581
/// signal-dependent cutoff (`fc_mod`). Held in its own struct so updating it out-of-line
/// does not alias `Filter`'s integrators or cached coefficients.
#[derive(Clone, Copy)]
struct FcSeg {
    lo: f64,
    hi: f64,
    c0: f64,
    c1: f64,
}

impl FcSeg {
    const INVALID: Self = FcSeg { lo: 1.0, hi: 0.0, c0: 0.0, c1: 0.0 };

    #[cold]
    #[inline(never)]
    fn update(&mut self, w_lines: &[(f64, f64); CUTOFF_KNOTS - 1], x: f64) {
        const _: () = assert!(CUTOFF_KNOTS == 17);
        if x >= 2047.0 {
            let (c0, c1) = w_lines[CUTOFF_KNOTS - 2];
            self.lo = 2047.0;
            self.hi = 1e300;
            self.c0 = c0 + c1 * 2047.0;
            self.c1 = 0.0;
        } else if x >= 0.0 {
            let idx = (x as usize) >> 7;
            let (c0, c1) = w_lines[idx];
            self.lo = (idx * 128) as f64;
            self.hi = if idx < CUTOFF_KNOTS - 2 { ((idx + 1) * 128) as f64 } else { 2047.0 };
            self.c0 = c0;
            self.c1 = c1;
        } else {
            let (c0, c1) = w_lines[0];
            self.lo = -1e300;
            self.hi = 0.0;
            self.c0 = c0 + c1 * 0.0;
            self.c1 = 0.0;
        }
    }
}

/// The two-integrator loop. State is two integrator values; everything else is
/// combinational in (params, fc, res).
#[derive(Clone)]
pub struct Filter {
    params: FilterParams,
    lp: f64,
    bp: f64,
    // Coefficient and tap-mode cache: `w`, `damp`, `fc_f64`, and `tap_mode` depend only on
    // (params, fc, res, mode), which change on register writes, not per cycle. Recomputed
    // with the SAME expressions when the key changes, so the output bits are identical to
    // evaluating them every cycle. Derived data, never serialized.
    coef_valid: bool,
    coef_fc: u16,
    coef_res: u8,
    coef_mode: u8,
    tap_mode: u8,
    has_fc_mod: bool,
    fc_f64: f64,
    w: f64,
    damp: f64,
    // Derived from params alone (see FilterParams::w_lines); used when fc_mod is set.
    w_lines: [(f64, f64); CUTOFF_KNOTS - 1],
    fc_mod_norm: f64,
    fc_seg: FcSeg,
    // Chip cycles per second: what turns a cutoff in Hz into a coefficient per cycle.
    clock: f64,
}

impl Filter {
    pub fn new(params: FilterParams) -> Self {
        Self::with_clock(params, PAL_CLOCK_HZ)
    }

    /// A filter on a chip clocked at `clock_hz`: the cutoff is in Hz whatever the clock.
    pub fn with_clock(params: FilterParams, clock_hz: u32) -> Self {
        let mut f = Self::unsynced(params, clock_hz);
        f.sync_registers(0, 0, 0);
        f
    }

    /// A filter whose register-derived values are not yet set: the caller must call
    /// [Self::sync_registers] before clocking it. For a restore, which knows the
    /// registers only after it has read the integrators, and would otherwise compute the
    /// coefficients twice.
    pub(crate) fn unsynced(params: FilterParams, clock_hz: u32) -> Self {
        let mut f = Filter {
            params,
            lp: 0.0,
            bp: 0.0,
            coef_valid: false,
            coef_fc: 0,
            coef_res: 0,
            coef_mode: 0,
            tap_mode: 0,
            has_fc_mod: false,
            fc_f64: 0.0,
            w: 0.0,
            damp: 0.0,
            w_lines: [(0.0, 0.0); CUTOFF_KNOTS - 1],
            fc_mod_norm: 0.0,
            fc_seg: FcSeg::INVALID,
            clock: clock_hz.max(1) as f64,
        };
        f.derive();
        f
    }

    fn derive(&mut self) {
        self.w_lines = self.params.w_lines(self.clock);
        // fc_mod is per unit of the three-voice full scale (3 * 2048 * 255).
        self.fc_mod_norm = self.params.fc_mod * (1.0 / 1_566_720.0);
        self.has_fc_mod = self.params.fc_mod != 0.0;
        self.tap_mode = Self::encode_tap_mode(self.coef_mode, self.params.lp_leak == 0.0);
        self.fc_seg = FcSeg::INVALID;
    }

    /// Encode the `$18` filter mode bits (and whether `lp_leak` is zero) into a dense
    /// tag for [Self::clock_cached]. Each arm reproduces the exact arithmetic order of
    /// the bit checks in [Self::clock_biased].
    fn encode_tap_mode(mode: u8, zero_lp_leak: bool) -> u8 {
        match (mode & MODE_LP != 0, mode & MODE_BP != 0, mode & MODE_HP != 0) {
            (false, false, false) => 0,
            (true, false, false) => if zero_lp_leak { 1 } else { 2 },
            (false, true, false) => 3,
            (true, true, false) => if zero_lp_leak { 4 } else { 5 },
            (false, false, true) => 6,
            (true, false, true) => 7,
            (false, true, true) => 8,
            (true, true, true) => 9,
        }
    }

    /// Refresh all cached register-derived values at once (construction, restore, param change).
    pub(crate) fn sync_registers(&mut self, fc: u16, res: u8, mode: u8) {
        self.coef_fc = fc;
        self.fc_f64 = fc as f64;
        self.w = core::f64::consts::TAU * self.params.cutoff_hz(fc) / self.clock;
        self.coef_res = res;
        self.damp = self.params.damping(res);
        self.coef_mode = mode & (MODE_LP | MODE_BP | MODE_HP);
        self.tap_mode = Self::encode_tap_mode(self.coef_mode, self.params.lp_leak == 0.0);
        self.coef_valid = true;
    }

    /// Update cached cutoff values on a `$15`/`$16` write.
    #[inline]
    pub(crate) fn set_fc(&mut self, fc: u16) {
        self.coef_fc = fc;
        self.fc_f64 = fc as f64;
        if !self.has_fc_mod {
            self.w = core::f64::consts::TAU * self.params.cutoff_hz(fc) / self.clock;
        }
    }

    /// Update cached resonance damping on a `$17` write.
    #[inline]
    pub(crate) fn set_res(&mut self, res: u8) {
        if res != self.coef_res {
            self.coef_res = res;
            self.damp = self.params.damping(res);
        }
    }

    /// Update cached tap selection on a `$18` write.
    #[inline]
    pub(crate) fn set_mode(&mut self, mode: u8) {
        let m = mode & (MODE_LP | MODE_BP | MODE_HP);
        if m != self.coef_mode {
            self.coef_mode = m;
            self.tap_mode = Self::encode_tap_mode(m, self.params.lp_leak == 0.0);
        }
    }

    /// Both integrators at exactly zero: with a zero input [Filter::clock] then changes
    /// nothing and returns zero, so the chip skips the call.
    #[inline]
    pub(crate) fn is_idle(&self) -> bool {
        self.lp == 0.0 && self.bp == 0.0
    }

    /// Replace the parameter set (model personality or a harness fit). Invalidates the
    /// coefficient cache; integrator state is kept.
    pub fn set_params(&mut self, params: FilterParams) {
        self.params = params;
        self.derive();
        self.sync_registers(self.coef_fc, self.coef_res, self.coef_mode);
    }

    /// Advance one chip cycle: `input` is the summed routed voices (voice units), `fc`
    /// the 11-bit cutoff register, `res` the resonance nibble, `mode` the $18 mode bits.
    /// Returns the filter's contribution to the mix (selected taps summed; LP+HP without
    /// BP is the notch, as on the chip).
    ///
    /// The low-pass and high-pass taps come out inverted against the input, the band-pass
    /// not: each integrator of the circuit inverts. MEASURED 2026-12-30 on recordings of
    /// both chips, where a filtered voice sounds against voices that go past the filter
    /// (Dazzler: the model's waveform against the recording's correlates 0.25 with all
    /// three taps the right way up and 0.91 so; findings-measurements.md, "The filter's
    /// sign"). No mode's magnitude response depends on it, so nothing that measures the
    /// filter by itself can see it.
    pub fn clock(&mut self, input: f64, fc: u16, res: u8, mode: u8) -> f64 {
        self.clock_biased(input, 0.0, fc, res, mode)
    }

    /// [Filter::clock] with a DC level added to the input after the input stage's
    /// distortion: the offset of the routed voices (chip.rs VOICE_DC_SHARE_6581), which
    /// the distortion was fitted without. It goes in with the voices' own sign, so
    /// the inverted low-pass tap hands it back turned over, as it does the voices.
    /// MEASURED 2026-12-30: against the other way (the share negated first, so that it
    /// came back as it went) Savage's waveform correlates 0.99 with its recording
    /// instead of 0.30 and Turbo Outrun's 0.90 instead of 0.34
    /// (findings-measurements.md, "The filter's sign").
    #[inline(always)]
    pub fn clock_biased(&mut self, input: f64, bias: f64, fc: u16, res: u8, mode: u8) -> f64 {
        let m = mode & (MODE_LP | MODE_BP | MODE_HP);
        if !self.coef_valid || fc != self.coef_fc || res != self.coef_res || m != self.coef_mode {
            self.sync_registers(fc, res, m);
        }
        self.clock_cached(input, bias)
    }

    /// Advance one chip cycle using the cached register state set by [Self::set_fc],
    /// [Self::set_res], [Self::set_mode] or [Self::sync_registers].
    #[inline(always)]
    pub(crate) fn clock_cached(&mut self, input: f64, bias: f64) -> f64 {
        // Input-stage distortion (see FilterParams::input_a2); the constant is the
        // full-scale of the summed routed voices (3 * 2048 * 255). Plain f64 mul only:
        // no libm on this path (determinism law). Multiplying by -0.5 changes only sign
        // and exponent (no mantissa rounding for normal values), so reusing `a2 * xn * xn`
        // is bit-identical to `xn + a2*xn*xn - 0.5*a2*xn*xn*xn`.
        let xn = input * (1.0 / 1_566_720.0);
        let t2 = self.params.input_a2 * xn * xn;
        let input = (xn + t2 + (-0.5 * t2) * xn) * 1_566_720.0 + bias;
        let hp = input - self.lp - self.damp * self.bp;
        let w = if !self.has_fc_mod {
            self.w
        } else {
            // The cutoff follows the signal: the integrator coefficient is read off the
            // cutoff curve at the register value shifted by the band-pass node. While `x`
            // stays within the cached 128-step interval `[lo, hi)` (most cycles),
            // no float-to-int cast or table lookup is needed.
            let x = self.fc_f64 + self.fc_mod_norm * self.bp;
            if !(x >= self.fc_seg.lo && x < self.fc_seg.hi) {
                self.fc_seg.update(&self.w_lines, x);
            }
            self.fc_seg.c0 + self.fc_seg.c1 * x
        };
        self.bp += w * hp;
        self.lp += w * self.bp;
        if self.bp.abs() < TINY {
            self.bp = 0.0;
        }
        if self.lp.abs() < TINY {
            self.lp = 0.0;
        }
        // The loop above is the textbook one, all three nodes the same way up as the
        // input. The taps are read as the circuit has them: low-pass and high-pass
        // inverted, band-pass not (see [Filter::clock]). Each arm keeps the exact
        // operation order of the bit checks.
        match self.tap_mode {
            0 => 0.0,
            1 => 0.0 - self.lp,
            2 => (0.0 - self.lp) + self.params.lp_leak * hp,
            3 => self.bp,
            4 => (0.0 - self.lp) + self.bp,
            5 => ((0.0 - self.lp) + self.bp) + self.params.lp_leak * hp,
            6 => 0.0 - self.params.hp_gain * hp,
            7 => ((0.0 - self.lp) - self.params.hp_gain * hp) - self.params.notch_leak * self.bp,
            8 => self.bp - self.params.hp_gain * hp,
            _ => (((0.0 - self.lp) + self.bp) - self.params.hp_gain * hp) - self.params.notch_leak * self.bp,
        }
    }

    /// Fixed-layout state serialization for the runner snapshot.
    pub(crate) fn save(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.lp.to_bits().to_le_bytes());
        out.extend_from_slice(&self.bp.to_bits().to_le_bytes());
    }

    pub(crate) fn load(&mut self, r: &mut crate::snap::Reader) -> Option<()> {
        // Reject non-finite integrator state: a NaN/Inf here would recirculate through
        // the loop and poison the audio output until the next restore.
        let lp = f64::from_bits(r.u64()?);
        let bp = f64::from_bits(r.u64()?);
        if !lp.is_finite() || !bp.is_finite() {
            return None;
        }
        self.lp = lp;
        self.bp = bp;
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cutoff_map_is_linear_for_8580_and_the_scurve_for_6581() {
        // 8580: all-zero knots -> the linear base+step map, exactly.
        let p8 = FilterParams::mos8580();
        assert!((p8.cutoff_hz(0) - p8.base_hz).abs() < 1e-9);
        assert!((p8.cutoff_hz(1000) - (p8.base_hz + p8.step_hz * 1000.0)).abs() < 1e-9);

        // 6581: the fitted S-curve. Endpoints hit the first/last knot exactly, a mid-register
        // value interpolates between knots, and crucially the curve sits BELOW the old linear
        // 30+4*fc map through the mid register (the whole point: less treble, more bass).
        let p6 = FilterParams::mos6581();
        assert!((p6.cutoff_hz(0) - p6.cutoff_knots[0] as f64).abs() < 1e-6, "fc=0 -> first knot");
        // fc maxes at 2047 (one register below the top knot at fc=2048), so within ~one step.
        assert!((p6.cutoff_hz(2047) - p6.cutoff_knots[CUTOFF_KNOTS - 1] as f64).abs() < 12.0, "fc=max -> ~last knot");
        // fc=128 is exactly the 2nd knot; fc=192 interpolates halfway to the 3rd.
        assert!((p6.cutoff_hz(128) - p6.cutoff_knots[1] as f64).abs() < 1e-6);
        let mid = 0.5 * (p6.cutoff_knots[1] as f64 + p6.cutoff_knots[2] as f64);
        assert!((p6.cutoff_hz(192) - mid).abs() < 1e-3, "halfway between knots 1 and 2");
        // Monotonic non-decreasing across the register (a filter cutoff must not fold back).
        let mut prev = -1.0;
        for fc in (0..=2047).step_by(64) {
            let c = p6.cutoff_hz(fc);
            assert!(c >= prev - 1e-9, "cutoff must be monotonic, fc={fc}");
            prev = c;
        }
        // The S-curve is well under the old linear 6581 map (30+4*fc) in the mid register.
        assert!(p6.cutoff_hz(1000) < 30.0 + 4.0 * 1000.0, "mid-register cutoff must sit below the old linear map");
    }

    /// Goertzel amplitude of `signal` at `hz` (test-side analysis; libm is fine here).
    fn goertzel(signal: &[f64], hz: f64, rate: f64) -> f64 {
        let w = std::f64::consts::TAU * hz / rate;
        let coeff = 2.0 * w.cos();
        let (mut s1, mut s2) = (0.0, 0.0);
        for &x in signal {
            let s0 = x + coeff * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        ((s1 * s1 + s2 * s2 - coeff * s1 * s2).max(0.0)).sqrt() * 2.0 / signal.len() as f64
    }

    /// Run a sine of `hz` through the filter at chip rate; return steady-state gain.
    fn gain(hz: f64, fc: u16, res: u8, mode: u8) -> f64 {
        let rate = PAL_CLOCK_HZ as f64;
        let mut f = Filter::new(FilterParams::mos8580());
        let n = (rate * 0.08) as usize; // 80 ms: settle + measure window
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            let x = (std::f64::consts::TAU * hz * i as f64 / rate).sin();
            out.push(f.clock(x, fc, res, mode));
        }
        let tail = &out[n / 2..];
        goertzel(tail, hz, rate) / goertzel(&(0..n / 2).map(|i| (std::f64::consts::TAU * hz * i as f64 / rate).sin()).collect::<Vec<_>>(), hz, rate)
    }

    #[test]
    fn lowpass_passes_low_and_attenuates_high() {
        let fc = 512;
        let p = FilterParams::mos8580();
        let f_lo = 200.0;
        let f_hi = 4.0 * (p.base_hz + p.step_hz * fc as f64);
        let g_lo = gain(f_lo, fc, 0, MODE_LP);
        let g_hi = gain(f_hi, fc, 0, MODE_LP);
        assert!((0.8..1.2).contains(&g_lo), "passband gain {g_lo}");
        // 2-pole: -12 dB/oct -> 4x above cutoff is about -24 dB; allow generous slack.
        assert!(g_hi < 0.12, "stopband gain {g_hi} at 4x cutoff");
    }

    #[test]
    fn cutoff_is_monotonic_in_the_register() {
        let probe = 2_000.0;
        let gains: Vec<f64> = [100u16, 300, 600, 1200, 2000].iter().map(|&fc| gain(probe, fc, 0, MODE_LP)).collect();
        for pair in gains.windows(2) {
            assert!(pair[1] > pair[0] * 0.98, "gain must rise with cutoff: {gains:?}");
        }
    }

    #[test]
    fn resonance_peaks_the_cutoff() {
        let fc = 512;
        let p = FilterParams::mos8580();
        let f_at = p.base_hz + p.step_hz * fc as f64;
        let g0 = gain(f_at, fc, 0, MODE_BP);
        let g15 = gain(f_at, fc, 15, MODE_BP);
        assert!(g15 > g0 * 1.3, "resonance must peak the response: res0 {g0}, res15 {g15}");
    }

    #[test]
    fn highpass_mirrors_lowpass_and_notch_dips() {
        let fc = 512;
        let p = FilterParams::mos8580();
        let f_at = p.base_hz + p.step_hz * fc as f64;
        let g_low_hp = gain(200.0, fc, 0, MODE_HP);
        let g_high_hp = gain(4.0 * f_at, fc, 0, MODE_HP);
        assert!(g_low_hp < 0.12, "HP must reject lows ({g_low_hp})");
        assert!(g_high_hp > 0.8, "HP must pass highs ({g_high_hp})");
        // LP+HP = notch: strong dip at the cutoff, passband on both sides.
        let g_notch_at = gain(f_at, fc, 0, MODE_LP | MODE_HP);
        let g_notch_lo = gain(f_at / 8.0, fc, 0, MODE_LP | MODE_HP);
        assert!(g_notch_at < 0.5 * g_notch_lo, "notch must dip at cutoff ({g_notch_at} vs {g_notch_lo})");
    }

    #[test]
    fn the_low_pass_and_high_pass_taps_are_inverted_and_the_band_pass_is_not() {
        for params in [FilterParams::mos6581(), FilterParams::mos8580()] {
            // A step up at the input: the high-pass answers at once, the band-pass
            // within a few cycles, the low-pass settles on it.
            let first = |mode: u8| Filter::new(params).clock(1000.0, 1024, 0, mode);
            assert!(first(MODE_HP) < 0.0);
            let mut band = Filter::new(params);
            let after: f64 = (0..20).map(|_| band.clock(1000.0, 1024, 0, MODE_BP)).sum();
            assert!(after > 0.0);
            let mut low = Filter::new(params);
            let mut settled = 0.0;
            for _ in 0..200_000 {
                settled = low.clock(1000.0, 1024, 0, MODE_LP);
            }
            assert!((settled + 1000.0).abs() < 1.0, "{settled}");
        }
    }

    #[test]
    fn state_roundtrips_through_snapshot() {
        let mut f = Filter::new(FilterParams::mos8580());
        for i in 0..1000 {
            f.clock((i as f64 * 0.01).sin(), 700, 9, MODE_LP);
        }
        let mut bytes = Vec::new();
        f.save(&mut bytes);
        let mut g = Filter::new(FilterParams::mos8580());
        let mut r = crate::snap::Reader(&bytes);
        g.load(&mut r).unwrap();
        let a = f.clock(0.5, 700, 9, MODE_LP);
        let b = g.clock(0.5, 700, 9, MODE_LP);
        assert_eq!(a.to_bits(), b.to_bits());
    }

    #[test]
    fn the_drawn_curve_is_the_loops() {
        for params in [FilterParams::mos6581(), FilterParams::mos8580()] {
            for mode in [MODE_LP, MODE_BP, MODE_HP, MODE_LP | MODE_HP, MODE_LP | MODE_BP | MODE_HP] {
                for (fc, res, hz) in [(600, 0, 250.0), (1100, 8, 1000.0), (1600, 15, 4000.0)] {
                    let mut filter = Filter::new(params);
                    let step = core::f64::consts::TAU * hz / PAL_CLOCK_HZ as f64;
                    let settled = PAL_CLOCK_HZ as usize / 10;
                    let whole = (20.0 / hz * PAL_CLOCK_HZ as f64).round() as usize;
                    let (mut s, mut c) = (0.0, 0.0);
                    for i in 0..settled + whole {
                        let x = step * i as f64;
                        // Quiet, so that the parts that follow the signal stay out of it.
                        let y = filter.clock(x.sin() * 10.0, fc, res, mode);
                        if i >= settled {
                            s += y * x.sin();
                            c += y * x.cos();
                        }
                    }
                    let measured = 2.0 * s.hypot(c) / whole as f64 / 10.0;
                    let drawn = params.response(fc, res, mode, hz);
                    assert!((measured / drawn - 1.0).abs() < 1e-3, "mode {mode:02x} fc {fc} res {res}: {measured} {drawn}");
                }
            }
        }
    }

    #[test]
    fn cached_filter_matches_direct_reference_bit_for_bit() {
        // Direct textbook reference of the pre-shortcut Filter::clock_biased: verifies
        // the input-distortion reuse, cached register updates, tap_mode encoding, and
        // 6581 fc_mod segment cache across all 8 modes, knot crossings, and clamps.
        let mut seed = 0x5EED_F117u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        for params in [FilterParams::mos6581(), FilterParams::mos8580()] {
            let mut cached = Filter::new(params);
            let mut lp = 0.0f64;
            let mut bp = 0.0f64;
            let w_lines = params.w_lines(PAL_CLOCK_HZ as f64);
            let fc_mod_norm = params.fc_mod * (1.0 / 1_566_720.0);
            let mut fc = 0u16;
            let mut res = 0u8;
            let mut mode = 0u8;
            cached.sync_registers(fc, res, mode);
            for step in 0..80_000 {
                if step % 97 == 0 {
                    // Hit endpoints (0, 2047), knot edges (128*k), and random cutoffs.
                    fc = match next() % 6 {
                        0 => 0,
                        1 => 2047,
                        2 => ((next() % 16) as u16) * 128,
                        _ => (next() & 0x7FF) as u16,
                    };
                    res = (next() & 0x0F) as u8;
                    mode = ((next() & 0x07) as u8) << 4;
                    cached.set_fc(fc);
                    cached.set_res(res);
                    cached.set_mode(mode);
                }
                // Large swings (including zero and extreme inputs) force fc_mod across
                // every segment boundary and past both [0, 2047] clamps.
                let raw = if step % 17 == 0 { 0 } else { next() as i32 % 1_900_000 } as f64;
                let bias = if params.fc_mod != 0.0 { 470_016.0 } else { 0.0 };
                let got = cached.clock_cached(raw, bias);

                // Uncached reference expression.
                let xn = raw * (1.0 / 1_566_720.0);
                let a2 = params.input_a2;
                let input = (xn + a2 * xn * xn - 0.5 * a2 * xn * xn * xn) * 1_566_720.0 + bias;
                let w_lin = core::f64::consts::TAU * params.cutoff_hz(fc) / PAL_CLOCK_HZ as f64;
                let damp = params.damping(res);
                let hp = input - lp - damp * bp;
                let w = if params.fc_mod == 0.0 {
                    w_lin
                } else {
                    let x = fc as f64 + fc_mod_norm * bp;
                    let x = if x < 0.0 { 0.0 } else if x > 2047.0 { 2047.0 } else { x };
                    const PER_SEG: f64 = (CUTOFF_KNOTS - 1) as f64 / 2048.0;
                    let (c0, c1) = w_lines[(x * PER_SEG) as usize];
                    c0 + c1 * x
                };
                bp += w * hp;
                lp += w * bp;
                if bp.abs() < TINY { bp = 0.0; }
                if lp.abs() < TINY { lp = 0.0; }
                let mut want = 0.0;
                if mode & MODE_LP != 0 { want -= lp; }
                if mode & MODE_BP != 0 { want += bp; }
                if mode & MODE_HP != 0 { want -= params.hp_gain * hp; }
                if mode & MODE_LP != 0 && mode & MODE_HP != 0 {
                    want -= params.notch_leak * bp;
                } else if mode & MODE_LP != 0 {
                    want += params.lp_leak * hp;
                }
                assert_eq!(got.to_bits(), want.to_bits(), "step {step} fc {fc} res {res} mode {mode:#04x}");
            }
        }
    }
}
