//! The chip: register file, three voices, per-cycle clocking, the shared multimode
//! filter (see filter.rs), and output mixing. The DACs are linear on both chips: the
//! 8580's are near-ideal, the 6581's ladders are not modeled. What is measured, borrowed
//! and open on the 6581 is in agent_docs/architecture-chip.md, "The 6581 model".

use crate::envelope::Envelope;
use crate::filter::{Filter, FilterParams};
use crate::oscillator::Oscillator;

/// PAL C64 phi-2 clock. All trace cycle timestamps are in this clock domain.
pub const PAL_CLOCK_HZ: u32 = 985_248;

/// NTSC C64 phi-2 clock. A chip built with [Sid::with_clock] runs on it: the same
/// registers then sound about 65 cents higher and the envelopes run 3.8 % faster, as on
/// the machine. NOT validated against a recording (the SOASC captures are PAL machines).
pub const NTSC_CLOCK_HZ: u32 = 1_022_727;

/// Chip revision. The digital core is the same for both but for the combined waveforms
/// (oscillator.rs: the fitted table and which selections read it, and noise emptied by
/// a low pulse on the 8580); they differ in the filter parameters, the level of the volume register's DC and
/// the optional noise floor.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ChipModel {
    Mos6581,
    Mos8580,
}

/// Voice i is hard-synced and ring-modulated by voice SYNC_SRC[i] (datasheet: osc1 by
/// osc3, osc2 by osc1, osc3 by osc2; 0-indexed here).
pub(crate) const SYNC_SRC: [usize; 3] = [2, 0, 1];

/// DC level at the mixer, in units of the three-voice full-scale sum, that the master
/// volume ($18 low nibble) scales along with the music. It is what makes volume-register
/// sample playback ("digis") audible: with every voice silent, a 4-bit stream written
/// to $18 comes out as `VOLUME_DC * nibble / 15`.
///
/// MEASURED on the SOASC recordings (2026-12-11) from the step the output takes when a
/// tune's init writes volume 15: +0.62..+0.69 of full scale on the MOS6581R4 captures
/// against -0.04..-0.06 on the CSG8580R5 ones, converted to model units through the
/// gain match on filterless Commando (Delta agrees on the 8580: -0.073). So a 6581 digi
/// is about 20 dB louder than an 8580 one, and the offset is larger than the music.
/// The sign is the recordings' polarity, which is not known to be the chip pin's.
/// NOT measured: whether the filter mode bits add their own offset (RoboCop 3's step on
/// the 6581 is larger than the others').
const VOLUME_DC_6581: f64 = 0.9;
const VOLUME_DC_8580: f64 = -0.08;

/// How much of the DC above each voice carries on the 6581: a voice routed to the filter
/// ($17) takes its share out of the direct path and into the filter's input, so it comes
/// back through whatever taps are on, with each tap's sign: through the low-pass all of
/// it, in time, turned over as that tap turns everything over (filter.rs
/// [crate::filter::Filter::clock]). Three routed voices under the low-pass therefore
/// leave the volume DC at its size and the other way up. This is
/// what makes a voice at envelope zero audible when a tune switches its routing bit at
/// sample rate (the speech of Beyond Castle Wolfenstein, which writes little else).
///
/// MEASURED on that tune's SOASC recordings (2026-12-18, subsong 1) as the step at each
/// switch against the volume-on step at their start: 0.29 on the MOS6581R3 capture, 0.23
/// on the MOS6581R4 one. A third is taken: three equal voices. The recorded file writes
/// neither $18 nor the cutoff, so the volume and the filter mode on the recordings are
/// what the capture rig left (INFERRED: volume 15, no tap on).
/// That the share comes back through the low-pass is from Turbo Outrun and Savage, which
/// play volume-register samples with all three voices routed (low-pass and band-pass on):
/// with the share dropped their distance went from 2.9 to 12.9 dB and 1.9 to 8.8 dB.
/// That it comes back turned over is from the same two (2026-12-30): their samples'
/// waveform against the recording correlates 0.99 and 0.90 so, 0.30 and 0.34 with the
/// share handed back the way it went.
/// PROVISIONAL: the level is from one tune, and the path through the high-pass and
/// band-pass taps is not measured. Under partial routing (2027-01-02, stick v3, 30 s)
/// the 6581 does not fit one linear share across 0, 1 and 3 routed voices: with 1 voice
/// routed under the low-pass (To Be on Top, Great Giana Sisters) both tunes want about
/// 0.25 (net +0.50 of the volume DC, matching Beyond Castle Wolfenstein's 0.23 on R4),
/// whereas with 3 voices routed under LP+BP (Turbo Outrun) the recording wants about
/// 0.37 (net -1.22, while 0.25 hurts Turbo Outrun by 1.0 dB), and 0 routed (Arkanoid,
/// Combat School, Digi Demo 19) matches 0.9 within 3%. Kept at a third until filter-mode
/// DC offsets are measured (findings-measurements.md, "Partial routing and the 8580
/// voice zero").
const VOICE_DC_SHARE_6581: f64 = 1.0 / 3.0;

/// The same on the 8580, of its much smaller volume DC ([VOLUME_DC_8580]). MEASURED
/// 2026-12-30 on tunes that play volume-register samples under routed voices: with it
/// Savage's waveform against its 8580 recording correlates 0.98 instead of 0.30 and Turbo
/// Outrun's 0.61 instead of 0.21, and To Be on Top's distance falls from 5.52 to 3.43 dB
/// (findings-measurements.md, "The filter's sign"). Until then the 8580 was left whole.
/// Checked under partial routing 2027-01-02: To Be on Top (1 voice routed under LP, idle
/// stretch) gives 0.38 and Turbo Outrun (3 voices under LP+BP) gives 0.36 to 0.38; both
/// minimize at 0.38, within 0.01 dB mean of a third (PROVISIONAL: kept at a third).
const VOICE_DC_SHARE_8580: f64 = 1.0 / 3.0;

/// On the 6581, voice 3 switched off ($18 bit 7) while it goes past the filter takes its
/// share of the DC out of the mix, as it takes its sound.
///
/// MEASURED, two ways (findings-measurements.md, "Voice 3 off and the DC", 2027-01-02).
/// Published voltmeter readings of a 6581 R1 ("The C64 Digi", C=Hacking 20): with voice 1
/// through the low-pass, voice 3 off and volume 15 the output sits at its volume 0 level,
/// one direct share against one inverted, where a third share would show. And Hawkeye's
/// MOS6581R4 recording at 15.3 s, where the tune routes voice 3 and clears the bit in one
/// frame: the step there is a third the size the model made with the share kept, and
/// nearer with it cut.
///
/// The 8580 keeps the share. PROVISIONAL: its recording of the same moment is a small
/// step the other way, nearer to the share kept, and nothing else speaks for it.
const VOICE_3_OFF_CUTS_DC_6581: bool = true;

/// The three-voice full-scale sum, in the mixer's integer units: three voices swinging
/// half the waveform DAC's range each way at full envelope. A voice held at one end of
/// the DAC is further than that from its zero ([VOICE_ZERO_6581], [VOICE_ZERO_8580]).
const FULL_SCALE: f64 = 3.0 * 2048.0 * 255.0;

/// The waveform DAC code at which a voice's envelope has nothing to scale: the zero of
/// [Sid::voice_level]. Neither chip sits at mid code: on the 6581 it lies below (1536),
/// on the 8580 above (2400), so on both chips every note carries its envelope as a
/// pedestal (a thump at each gate, of opposite sign) and a voice held at one level under
/// an open envelope moves the DC the volume register scales.
///
/// 6581: MEASURED 2026-12-30 on MOS6581R4 recordings, three ways that share nothing:
/// volume-register samples under three voices held at the bottom of the DAC (0.17 of
/// idle, zero about 1540), the thump at each note of Parallax (1480 to 1640), and
/// Dazzler against the zero of its ring-modulated voice alone (lowest at 1536). What the
/// top of the DAC adds is not settled: recordings of the same setup differ
/// (findings-measurements.md, "The joint fit").
///
/// 8580: MEASURED 2027-01-02 on CSG8580R5 recordings, four ways that share nothing:
/// Parallax's seven-note averaged sawtooth attack step (about 2430 to 2455, and harness
/// distance minimum at 2340 to 2400), Parallax's release-cut jump when the envelope
/// counter wraps 34 ms after waveform 0 (about 2440), To Be on Top's 4x digi boost when
/// direct voices open their envelopes (about 2420, minimum at 2400), and Dazzler's
/// ring-modulated voice 3 (minimum at 2400). 2400 is the minimum of the 17-tune sweep
/// (findings-measurements.md, "Partial routing and the 8580 voice zero").
const VOICE_ZERO_6581: i32 = 1536;
const VOICE_ZERO_8580: i32 = 2400;

/// What each value of the volume register passes on the 6581, 15 as 1. Not a straight
/// line: the steps shrink toward the top and the step from 7 to 8 is the largest.
/// MEASURED 2026-12-30: the level of each of the sixteen values fitted on thirteen
/// MOS6581R4 recordings of tunes that play samples through the register, with the
/// voices idle or held at five different levels. The curves agree to 0.013 or better at
/// every value, from recordings a sixth as loud as the loudest, so it is the register
/// and not the level. The MOS6581R3 recordings give the same shape. The 8580's steps
/// are even on the same tunes (findings-measurements.md, "The joint fit").
const VOLUME_STEPS_6581: [f64; 16] =
    [0.0, 0.081, 0.161, 0.237, 0.316, 0.389, 0.461, 0.529, 0.620, 0.682, 0.743, 0.800, 0.856, 0.907, 0.955, 1.0];

/// Optional broadband noise floor ("hiss"), OFF by default: the per-cycle peak of a
/// uniform white source added to the output after the volume stage. MEASURED from the
/// SOASC MOS6581R4 captures' lead-in (2026-12-11): with the frame-rate buzz lines
/// removed the floor is close to white (+2.5 dB/octave in octave bands) at about
/// -61 dBFS over the audio band, which is -57.5 dBFS in model units through the gain
/// match; spread over the chip rate that is a per-cycle peak of 0.0109. It is what the
/// real recordings have between a dark tune's notes (the model alone is silent there).
/// The 8580 captures idle 14 dB lower, but that figure includes their buzz: INFERRED,
/// not separately measured. Whether the hiss follows the volume register is unknown;
/// it is modeled as constant. Enable with [Sid::set_noise_floor].
pub const NOISE_FLOOR_6581: f64 = 0.0109;
pub const NOISE_FLOOR_8580: f64 = 0.0022;

/// The audio output's AC coupling as a one-pole high-pass, per chip cycle. Corner
/// MEASURED from the same volume-on steps: they decay as a single exponential with
/// tau 19.5-27 ms on both chips (5.9-8.2 Hz; 6.5 Hz taken), which is the whole capture
/// chain, not the board alone. It lives in the chip, not the renderer, because the DC
/// term above must never reach a consumer uncoupled, and because chip state rides the
/// snapshot (a restore stays exact). `2*pi*f/clock`: the one-pole coefficient
/// to first order, exact enough at 4e-5 and free of libm.
fn ac_w(clock_hz: u32) -> f64 {
    core::f64::consts::TAU * 6.5 / clock_hz as f64
}

/// Where the coupling state stops decaying at volume 0: far under the smallest f32.
const AC_FLOOR: f64 = 1e-60;

pub struct Sid {
    pub model: ChipModel,
    osc: [Oscillator; 3],
    env: [Envelope; 3],
    filter: Filter,
    fc: u16,       // 11-bit filter cutoff
    res_filt: u8,  // $17 resonance (high nibble) / voice routing (low bits)
    mode_vol: u8,  // $18 filter mode + 3OFF + master volume
    last_bus: u8,  // last value written to any register (write-only-register readback)
    out: f32,      // mixed output of the last clocked cycle
    filtered: f64, // the filter's part of it, before the volume (for displays, not serialized)
    muted: u8,     // voices left out of the mix, bit per voice (not serialized, like filter overrides)
    vol_dc: f64,   // mixer DC the volume register scales (model constant; see VOLUME_DC_*)
    voice_dc: f64, // what one filter-routed voice takes out of it (see VOICE_DC_SHARE_6581 and _8580)
    voice_zero: i32, // the waveform DAC code a voice's level is taken from (see VOICE_ZERO_6581; from the model, not serialized)
    ac: f64,       // output coupling capacitor state (the DC the high-pass has absorbed)
    ac_w: f64,     // its coefficient per cycle, from the clock (construction-time, not serialized)
    hiss: f64,     // noise-floor peak per cycle; 0 = off (not serialized, like filter overrides)
    hiss_rng: u32, // xorshift32 state, stepped only while the floor is on (serialized)
    // What [Sid::clock] needs of the registers, worked out when they are written and not
    // in every cycle ([Sid::derive_mix]). Each is the expression the cycle used to
    // evaluate, so the samples are the same bit for bit. Derived, never serialized.
    vol: f64,             // the volume nibble over 15
    moved: f64,           // the DC the routed voices take into the filter (see voice_dc)
    dc: f64,              // what is left of vol_dc on the direct path
    bias: f64,            // `moved` in the filter's units
    direct_sel: [i32; 3], // all ones for a voice that goes past the filter, else zero
    routed_sel: [i32; 3], // all ones for a voice that goes into it, else zero
    // The envelopes are clocked when one of them has something to do, not in every
    // cycle: `env_lag` cycles are still owed to all three, and at `env_due` the first of
    // them reaches a step that can be seen ([Envelope::cycles_to_event]). Their values
    // are never late. Derived, never serialized.
    env_lag: u32,
    env_due: u32,
}

const HISS_SEED: u32 = 0x2545_F491;

fn voice_dc(model: ChipModel, vol_dc: f64) -> f64 {
    match model {
        ChipModel::Mos6581 => vol_dc * VOICE_DC_SHARE_6581,
        ChipModel::Mos8580 => vol_dc * VOICE_DC_SHARE_8580,
    }
}

fn voice_zero(model: ChipModel) -> i32 {
    match model {
        ChipModel::Mos6581 => VOICE_ZERO_6581,
        ChipModel::Mos8580 => VOICE_ZERO_8580,
    }
}

/// The gain of the volume stage at `$18`'s low nibble.
fn volume_gain(model: ChipModel, mode_vol: u8) -> f64 {
    let v = (mode_vol & 0x0F) as usize;
    match model {
        ChipModel::Mos6581 => VOLUME_STEPS_6581[v],
        ChipModel::Mos8580 => v as f64 / 15.0,
    }
}

fn volume_dc(model: ChipModel) -> f64 {
    match model {
        ChipModel::Mos6581 => VOLUME_DC_6581,
        ChipModel::Mos8580 => VOLUME_DC_8580,
    }
}

impl Sid {
    /// A chip on the PAL clock.
    pub fn new(model: ChipModel) -> Self {
        Self::with_clock(model, PAL_CLOCK_HZ)
    }

    /// A chip clocked at `clock_hz` ([PAL_CLOCK_HZ] or [NTSC_CLOCK_HZ]). The clock is a
    /// construction-time choice like the sample rate: it sets what one cycle is worth to
    /// the analog parts and is not carried in the snapshot.
    pub fn with_clock(model: ChipModel, clock_hz: u32) -> Self {
        let params = match model {
            ChipModel::Mos6581 => FilterParams::mos6581(),
            ChipModel::Mos8580 => FilterParams::mos8580(),
        };
        let mut sid = Self {
            model,
            osc: [Oscillator::new(), Oscillator::new(), Oscillator::new()],
            env: [Envelope::new(), Envelope::new(), Envelope::new()],
            filter: Filter::with_clock(params, clock_hz),
            fc: 0,
            res_filt: 0,
            mode_vol: 0,
            last_bus: 0,
            out: 0.0,
            filtered: 0.0,
            muted: 0,
            vol_dc: volume_dc(model),
            voice_dc: voice_dc(model, volume_dc(model)),
            voice_zero: voice_zero(model),
            ac: 0.0,
            ac_w: ac_w(clock_hz.max(1)),
            hiss: 0.0,
            hiss_rng: HISS_SEED,
            vol: 0.0,
            moved: 0.0,
            dc: 0.0,
            bias: 0.0,
            direct_sel: [0; 3],
            routed_sel: [0; 3],
            env_lag: 0,
            env_due: 1,
        };
        for o in &mut sid.osc {
            o.set_model(model);
        }
        sid.derive_mix();
        sid.retime_envelopes();
        sid
    }

    /// Work out what the mix needs of `$17`, `$18`, the muted voices and the DC levels.
    /// Call after any of them changes.
    fn derive_mix(&mut self) {
        self.vol = volume_gain(self.model, self.mode_vol);
        // The DC share of the routed voices moves with them: out of the direct path,
        // into the filter. On the 6581 a voice 3 that is off ($18 bit 7) and not routed
        // is cut from the mixer, and its share goes with it ([VOICE_3_OFF_CUTS_DC_6581]).
        // A voice muted by the host keeps its offset: that is not the chip's doing.
        self.moved = self.voice_dc * (self.res_filt & 7).count_ones() as f64;
        let off = self.mode_vol & 0x80 != 0 && self.res_filt & 4 == 0;
        let cut = if off && matches!(self.model, ChipModel::Mos6581) && VOICE_3_OFF_CUTS_DC_6581 { self.voice_dc } else { 0.0 };
        self.dc = self.vol_dc - self.moved - cut;
        self.bias = self.moved * FULL_SCALE;
        // Each voice routes to the filter (its $17 bit) or the direct path. 3OFF ($18
        // bit 7) mutes voice 3 only when it is NOT filter-routed (the documented
        // semantics).
        for i in 0..3 {
            let sounds = self.muted & (1 << i) == 0;
            let routed = self.res_filt & (1 << i) != 0;
            let off = i == 2 && self.mode_vol & 0x80 != 0;
            self.routed_sel[i] = -((sounds && routed) as i32);
            self.direct_sel[i] = -((sounds && !routed && !off) as i32);
        }
    }

    /// Clock the envelopes through the cycles they are owed.
    fn flush_envelopes(&mut self) {
        if self.env_lag != 0 {
            let lag = self.env_lag as u64;
            for env in &mut self.env {
                env.advance(lag);
            }
            self.env_lag = 0;
        }
    }

    /// Set when the envelopes are next due. Only with none owed.
    fn retime_envelopes(&mut self) {
        debug_assert!(self.env_lag == 0);
        self.env_due = self.env[0].cycles_to_event().min(self.env[1].cycles_to_event()).min(self.env[2].cycles_to_event());
    }

    /// The envelopes' step when one is due: out of line, since [Sid::clock] takes it in
    /// few of its cycles. Takes only the envelope fields so the compiler knows it cannot
    /// alias the oscillators, filter, or derived mix terms.
    #[cold]
    #[inline(never)]
    fn sync_envelopes_inner(env: &mut [Envelope; 3], env_lag: &mut u32, env_due: &mut u32) {
        let lag = *env_lag as u64;
        if lag != 0 {
            for e in env.iter_mut() {
                e.advance(lag);
            }
            *env_lag = 0;
        }
        *env_due = env[0].cycles_to_event().min(env[1].cycles_to_event()).min(env[2].cycles_to_event());
    }

    /// Write a register ($D400-relative address, masked to 5 bits).
    pub fn write(&mut self, addr: u8, val: u8) {
        let addr = addr & 0x1F;
        self.last_bus = val;
        match addr {
            0x00..=0x14 => {
                let v = (addr / 7) as usize;
                match addr % 7 {
                    reg @ 0..=3 => self.osc[v].write(reg, val),
                    reg => {
                        // The envelope first gets the cycles it is owed: they ran under
                        // the old value.
                        self.flush_envelopes();
                        match reg {
                            4 => {
                                self.osc[v].write(4, val);
                                self.env[v].set_gate(val & 0x01 != 0);
                            }
                            5 => self.env[v].set_ad(val),
                            _ => self.env[v].set_sr(val),
                        }
                        self.retime_envelopes();
                    }
                }
            }
            0x15 => {
                self.fc = (self.fc & 0x7F8) | (val & 0x07) as u16;
                self.filter.set_fc(self.fc);
            }
            0x16 => {
                self.fc = (self.fc & 0x007) | ((val as u16) << 3);
                self.filter.set_fc(self.fc);
            }
            0x17 => {
                self.res_filt = val;
                self.filter.set_res(val >> 4);
                self.derive_mix();
            }
            0x18 => {
                self.mode_vol = val;
                self.filter.set_mode(val);
                self.derive_mix();
            }
            _ => {} // $19-$1C are read-only, $1D-$1F unconnected
        }
    }

    /// Read a register. Write-only registers return the last value written to any
    /// register (the real bus holds it; the slow decay is not modeled). Pots are
    /// unconnected: $FF.
    pub fn read(&self, addr: u8) -> u8 {
        match addr & 0x1F {
            0x19 | 0x1A => 0xFF,
            0x1B => (self.osc[2].output() >> 4) as u8,
            0x1C => self.env[2].value(),
            _ => self.last_bus,
        }
    }

    /// Current 8-bit envelope value of voice `voice` (0..=2), 0 for any other index. Not
    /// a chip register (only voice 3 has one, ENV3): for meters and displays.
    pub fn envelope(&self, voice: usize) -> u8 {
        self.env.get(voice).map_or(0, |env| env.value())
    }

    /// The envelope rate counter of voice `voice` (0..=2), 0 for any other index: what a
    /// caller needs to time a gate write past the ADSR delay bug ([crate::envelope]). Not
    /// readable on the chip.
    pub fn envelope_rate_counter(&self, voice: usize) -> u16 {
        self.env.get(voice).map_or(0, |env| self.caught_up(env).rate_counter())
    }

    /// An envelope with the cycles it is owed: its value is never late, its counters are.
    fn caught_up(&self, env: &Envelope) -> Envelope {
        let mut env = env.clone();
        env.advance(self.env_lag as u64);
        env
    }

    /// What voice `voice` (0..=2) gave in the last clocked cycle, waveform times envelope,
    /// in [-1, 1]; 0 for any other index. Before the filter, the volume and
    /// [Self::set_muted]. Not a chip register: for displays. The waveform is taken about
    /// the middle of the DAC's range on both chips, not about the zero the 6581's mix
    /// uses ([VOICE_ZERO_6581]): the envelope's pedestal is left out here.
    pub fn voice_output(&self, voice: usize) -> f32 {
        if voice > 2 {
            return 0.0;
        }
        let level = (self.osc[voice].output() as i64 - 0x800) * self.env[voice].value() as i64;
        (level as f64 / (2048.0 * 255.0)) as f32
    }

    /// The filter's part of the mix in the last clocked cycle, before the volume, on the
    /// scale of [Self::voice_output]: one voice through an open filter is within [-1, 1].
    /// For displays.
    pub fn filter_output(&self) -> f32 {
        (self.filtered / (2048.0 * 255.0)) as f32
    }

    /// Leave voices out of the mix, bit 0 for voice 1 to bit 2 for voice 3. A muted voice
    /// goes neither to the filter nor past it, and otherwise runs on: it still syncs and
    /// ring-modulates the next voice, and OSC3 and ENV3 read as before. 0, the default, is
    /// the chip. Not on the chip and not serialized, like the filter parameters.
    /// Empty all three envelopes at once and restart their rate counters. No register
    /// write does this on the chip (the test bit resets an oscillator, not its
    /// envelope): it is for a host that wants silence now, such as an instrument's reset.
    pub fn clear_envelopes(&mut self) {
        self.flush_envelopes();
        for env in &mut self.env {
            env.clear();
        }
        self.retime_envelopes();
    }

    pub fn set_muted(&mut self, voices: u8) {
        self.muted = voices & 0x07;
        self.derive_mix();
    }

    /// Advance one chip cycle.
    #[inline(always)]
    pub fn clock(&mut self) {
        self.env_lag += 1;
        if self.env_lag >= self.env_due {
            Self::sync_envelopes_inner(&mut self.env, &mut self.env_lag, &mut self.env_due);
        }
        Oscillator::tick_all(&mut self.osc);
        let acc = [self.osc[0].acc, self.osc[1].acc, self.osc[2].acc];
        let w0 = self.osc[0].update_output_from(acc[SYNC_SRC[0]]);
        let w1 = self.osc[1].update_output_from(acc[SYNC_SRC[1]]);
        let w2 = self.osc[2].update_output_from(acc[SYNC_SRC[2]]);

        // Mix: each voice goes to the filter or past it, or nowhere ([Sid::derive_mix]).
        // The filter state advances every cycle regardless of taps, except when it has
        // nothing to advance: no input and both integrators at zero.
        let z = self.voice_zero;
        let v0 = (w0 as i32 - z) * self.env[0].value() as i32;
        let v1 = (w1 as i32 - z) * self.env[1].value() as i32;
        let v2 = (w2 as i32 - z) * self.env[2].value() as i32;
        let direct = (v0 & self.direct_sel[0]) + (v1 & self.direct_sel[1]) + (v2 & self.direct_sel[2]);
        let routed = (v0 & self.routed_sel[0]) + (v1 & self.routed_sel[1]) + (v2 & self.routed_sel[2]);
        let filtered = if routed == 0 && self.moved == 0.0 && self.filter.is_idle() {
            0.0
        } else {
            self.filter.clock_cached(routed as f64, self.bias)
        };
        self.filtered = filtered;
        let raw = ((direct as f64 + filtered) / FULL_SCALE + self.dc) * self.vol;
        // At volume 0 the state decays toward zero and would end up subnormal, where each
        // cycle costs many times more (see filter.rs TINY). Below AC_FLOOR it is left
        // where it is: the output is then zero in f32 either way, and any later signal
        // is over a hundred orders of magnitude above it, so the samples are unchanged.
        if raw != 0.0 || self.ac.abs() >= AC_FLOOR {
            self.ac += self.ac_w * (raw - self.ac);
        }
        let mut out = raw - self.ac;
        if self.hiss != 0.0 {
            // xorshift32: integer-only, so native and wasm agree bit for bit.
            let mut x = self.hiss_rng;
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            self.hiss_rng = x;
            out += self.hiss * (x as i32 as f64 * (1.0 / 2_147_483_648.0));
        }
        self.out = out as f32;
    }

    /// Mixed output of the last clocked cycle, in [-1, 1] nominal (the filter's
    /// resonance can peak slightly above; the renderer clamps at the WAV boundary).
    #[inline(always)]
    pub fn output(&self) -> f32 {
        self.out
    }

    /// Override the filter parameter set (the SOASC fit sweeps these; a fitted set is
    /// a chip personality).
    pub fn set_filter_params(&mut self, params: FilterParams) {
        self.filter.set_params(params);
    }

    /// Start with `$18` at `mode_vol` and the output coupling already charged to the DC
    /// that gives: the chip as it is long after the volume was turned on. A player calls
    /// this before the first cycle so that the volume a host sets ahead of the tune makes
    /// no step in the output. Meant for a fresh chip.
    pub fn start_settled(&mut self, mode_vol: u8) {
        self.mode_vol = mode_vol;
        self.ac = self.vol_dc * volume_gain(self.model, mode_vol);
        self.filter.set_mode(mode_vol);
        self.derive_mix();
    }

    /// Where the output stage rests with the registers as they are and the filter
    /// settled: the DC the coupling works against. The low-pass tap hands the routed
    /// voices' share back inverted; the other taps pass none of it.
    fn rest_level(&self) -> f64 {
        let back = if self.mode_vol & crate::filter::MODE_LP != 0 { -self.moved } else { 0.0 };
        (self.dc + back) * self.vol
    }

    /// A register write whose change of the resting level is kept out of the output:
    /// the coupling state is moved by the difference, as if the chip had long stood
    /// with the new value. For a write a host makes of its own accord to the routing or
    /// the mode ($17, $18), where the step a real chip would make is no part of the
    /// music: a grain taking its voices out of the filter (sid-grains). Never for a
    /// tune's own writes, whose steps are the chip's sound. It covers the voices' share
    /// of the DC and a settled filter. Not covered: a sounding voice's own offset (its
    /// waveform's mean away from the voice zero, times its envelope), which the
    /// low-pass also hands back inverted, and a filter still moving.
    pub fn write_held(&mut self, addr: u8, val: u8) {
        let before = self.rest_level();
        self.write(addr, val);
        self.ac += self.rest_level() - before;
    }

    /// Override the mixer DC the volume register scales (harness sweeps; 0 restores the
    /// pre-2026-12-11 chip, on which volume-register samples are inaudible). Like the
    /// filter params, an override is not serialized.
    pub fn set_volume_dc(&mut self, dc: f64) {
        self.vol_dc = dc;
        self.voice_dc = voice_dc(self.model, dc);
        self.derive_mix();
    }

    /// Turn the optional noise floor on (`peak` per cycle; see [NOISE_FLOOR_6581]) or
    /// off (0, the default). Both ends of a split must agree on it: the level is a
    /// construction-time choice and is not carried in the snapshot, only the generator
    /// state is.
    pub fn set_noise_floor(&mut self, peak: f64) {
        self.hiss = peak;
    }

    /// The measured floor for this chip model.
    pub fn default_noise_floor(&self) -> f64 {
        match self.model {
            ChipModel::Mos6581 => NOISE_FLOOR_6581,
            ChipModel::Mos8580 => NOISE_FLOOR_8580,
        }
    }

    /// Set all three envelopes' free-running rate-counter phase (the power-on initial
    /// condition; see [crate::envelope::Envelope::set_rate_phase]).
    pub fn set_env_phase(&mut self, phase: u16) {
        self.flush_envelopes();
        for e in &mut self.env {
            e.set_rate_phase(phase);
        }
        self.retime_envelopes();
    }

    /// Fixed-layout full-chip state serialization, for the runner snapshot. Bit-exact:
    /// a loaded chip continues identically to the one that was saved.
    pub(crate) fn save(&self, out: &mut Vec<u8>) {
        out.push(match self.model {
            ChipModel::Mos6581 => 1,
            ChipModel::Mos8580 => 2,
        });
        for o in &self.osc {
            o.save(out);
        }
        for e in &self.env {
            self.caught_up(e).save(out);
        }
        self.filter.save(out);
        out.extend_from_slice(&self.fc.to_le_bytes());
        out.push(self.res_filt);
        out.push(self.mode_vol);
        out.push(self.last_bus);
        out.extend_from_slice(&self.ac.to_bits().to_le_bytes());
        out.extend_from_slice(&self.hiss_rng.to_le_bytes());
    }

    /// Construct a chip directly from a snapshot blob, computing derived filter and mix
    /// tables once (instead of constructing a throwaway chip and recomputing them on load).
    pub(crate) fn load_with_clock(r: &mut crate::snap::Reader, clock_hz: u32, hiss: bool, muted: u8) -> Option<Self> {
        let model = match r.u8()? {
            1 => ChipModel::Mos6581,
            2 => ChipModel::Mos8580,
            _ => return None,
        };
        let params = match model {
            ChipModel::Mos6581 => FilterParams::mos6581(),
            ChipModel::Mos8580 => FilterParams::mos8580(),
        };
        let mut osc = [Oscillator::new(), Oscillator::new(), Oscillator::new()];
        for o in &mut osc {
            o.set_model(model);
            o.load(r)?;
        }
        let mut env = [Envelope::new(), Envelope::new(), Envelope::new()];
        for e in &mut env {
            e.load(r)?;
        }
        let mut filter = Filter::unsynced(params, clock_hz);
        filter.load(r)?;
        let fc = r.u16()? & 0x7FF;
        let res_filt = r.u8()?;
        let mode_vol = r.u8()?;
        let last_bus = r.u8()?;
        // Same guard as the filter integrators: a non-finite value would never decay.
        let ac = r.f64().filter(|v| v.is_finite())?;
        // A zero state would stall xorshift: treat it as a corrupt snapshot.
        let hiss_rng = r.u32().filter(|v| *v != 0)?;
        let vol_dc = volume_dc(model);
        let mut sid = Self {
            model,
            osc,
            env,
            filter,
            fc,
            res_filt,
            mode_vol,
            last_bus,
            out: 0.0,
            filtered: 0.0,
            muted: muted & 0x07,
            vol_dc,
            voice_dc: voice_dc(model, vol_dc),
            voice_zero: voice_zero(model),
            ac,
            ac_w: ac_w(clock_hz.max(1)),
            hiss: if hiss {
                match model {
                    ChipModel::Mos6581 => NOISE_FLOOR_6581,
                    ChipModel::Mos8580 => NOISE_FLOOR_8580,
                }
            } else {
                0.0
            },
            hiss_rng,
            vol: 0.0,
            moved: 0.0,
            dc: 0.0,
            bias: 0.0,
            direct_sel: [0; 3],
            routed_sel: [0; 3],
            env_lag: 0,
            env_due: 1,
        };
        sid.filter.sync_registers(fc, res_filt >> 4, mode_vol);
        sid.derive_mix();
        sid.retime_envelopes();
        Some(sid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_test_bit_leaves_the_envelope_alone() {
        // Rawsynth pulses the test bit thousands of times a second under a held note.
        let mut sid = Sid::new(ChipModel::Mos8580);
        sid.write(0x05, 0x00);
        sid.write(0x06, 0xF0);
        sid.write(0x04, 0x11);
        for _ in 0..20_000 {
            sid.clock();
        }
        assert_eq!(sid.envelope(0), 0xFF);
        sid.write(0x04, 0x09);
        for _ in 0..20_000 {
            sid.clock();
        }
        assert_eq!(sid.envelope(0), 0xFF, "held through a frame of the test bit");
    }

    #[test]
    fn a_host_can_empty_the_envelopes_at_once() {
        let mut sid = Sid::new(ChipModel::Mos8580);
        for voice in 0..3 {
            sid.write(voice * 7 + 6, 0xF0);
            sid.write(voice * 7 + 4, 0x11);
        }
        for _ in 0..20_000 {
            sid.clock();
        }
        sid.clear_envelopes();
        for voice in 0..3 {
            assert_eq!((sid.envelope(voice), sid.envelope_rate_counter(voice)), (0, 0));
        }
    }
    use crate::oscillator::{CTRL_GATE, CTRL_PULSE, CTRL_SAW, CTRL_SYNC};

    /// Peak-to-peak output of a 4-bit square written to the volume register with every
    /// voice silent (a 1 kHz "digi"), after the volume-on step has settled.
    fn digi_swing(model: ChipModel) -> f32 {
        let mut sid = Sid::new(model);
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        for c in 0..PAL_CLOCK_HZ as u64 / 2 {
            if c % 492 == 0 {
                sid.write(0x18, if (c / 492) % 2 == 0 { 0x0F } else { 0x00 });
            }
            sid.clock();
            if c > PAL_CLOCK_HZ as u64 / 4 {
                lo = lo.min(sid.output());
                hi = hi.max(sid.output());
            }
        }
        hi - lo
    }

    #[test]
    fn volume_register_samples_are_audible_and_louder_on_the_6581() {
        let (old, new) = (digi_swing(ChipModel::Mos6581), digi_swing(ChipModel::Mos8580));
        assert!((0.8..=1.0).contains(&old), "6581 digi swing {old}");
        assert!((0.06..=0.1).contains(&new), "8580 digi swing {new}");
    }

    #[test]
    fn noise_floor_is_off_by_default_and_at_the_measured_level_when_on() {
        // Off: volume up, nothing playing, settles to exact silence.
        let mut sid = Sid::new(ChipModel::Mos6581);
        sid.write(0x18, 0x0F);
        for _ in 0..PAL_CLOCK_HZ {
            sid.clock();
        }
        assert!(sid.output().abs() < 1e-6, "floor must be off by default: {}", sid.output());
        // On: a uniform source of peak p has rms p / sqrt(3).
        let peak = sid.default_noise_floor();
        sid.set_noise_floor(peak);
        let (mut sum, n) = (0.0f64, 200_000);
        for _ in 0..n {
            sid.clock();
            sum += (sid.output() as f64).powi(2);
        }
        let rms = (sum / n as f64).sqrt();
        assert!((rms / (peak / 3f64.sqrt()) - 1.0).abs() < 0.03, "rms {rms} for peak {peak}");
    }

    #[test]
    fn volume_dc_is_ac_coupled_away() {
        // Volume on, nothing playing: a step that decays (tau ~25 ms) to silence.
        let mut sid = Sid::new(ChipModel::Mos6581);
        sid.write(0x18, 0x0F);
        sid.clock();
        assert!(sid.output() > 0.8, "step {}", sid.output());
        for _ in 0..PAL_CLOCK_HZ / 2 {
            sid.clock();
        }
        assert!(sid.output().abs() < 1e-4, "residual {}", sid.output());
        // Volume 0 is exact silence, as before.
        let mut sid = Sid::new(ChipModel::Mos6581);
        for _ in 0..1000 {
            sid.clock();
            assert_eq!(sid.output(), 0.0);
        }
    }

    /// Voice 3 off, past the filter: the 6581's DC loses that voice's share; the 8580's
    /// does not (PROVISIONAL there). Routed, the bit does nothing to either.
    #[test]
    fn voice_3_off_takes_its_dc_share_on_the_6581() {
        for (model, cut) in [(ChipModel::Mos6581, true), (ChipModel::Mos8580, false)] {
            let dc_at = |routing: u8, mode_vol: u8| {
                let mut sid = Sid::new(model);
                sid.write(0x17, routing);
                sid.write(0x18, mode_vol);
                sid.dc
            };
            let share = voice_dc(model, volume_dc(model));
            let lost = dc_at(0x00, 0x0F) - dc_at(0x00, 0x8F);
            assert!((lost - if cut { share } else { 0.0 }).abs() < 1e-12, "{model:?}");
            assert_eq!(dc_at(0x04, 0x1F), dc_at(0x04, 0x9F), "{model:?}: a routed voice 3 is not off");
            // The article's case: voice 1 through the low-pass, voice 3 off. One share
            // direct, one to come back inverted: nothing left at DC on the 6581.
            if cut {
                assert!((dc_at(0x01, 0x9F) - share).abs() < 1e-12);
            }
        }
    }

    #[test]
    fn a_silent_voice_routed_to_the_filter_steps_the_6581_output() {
        // Nothing sounds; only voice 1's routing bit moves, as in a one-bit sample stream.
        let step = |model| {
            let mut sid = Sid::new(model);
            sid.write(0x18, 0x5F);
            for _ in 0..PAL_CLOCK_HZ {
                sid.clock();
            }
            let before = sid.output();
            sid.write(0x17, 0x01);
            sid.clock();
            sid.output() - before
        };
        // Low-pass and high-pass on: the high-pass tap, inverted, adds its part to the step.
        let share = VOLUME_DC_6581 * VOICE_DC_SHARE_6581;
        let stepped = step(ChipModel::Mos6581) as f64;
        assert!(stepped < -1.3 * share && stepped > -1.8 * share, "step {stepped} of {share}");
        // The 8580's volume DC is small and the other way: so is its step.
        let share = VOLUME_DC_8580 * VOICE_DC_SHARE_8580;
        let stepped = step(ChipModel::Mos8580) as f64;
        assert!(stepped > -1.3 * share && stepped < -2.2 * share, "step {stepped} of {share}");
        // Left routed, the share comes back through the low-pass turned over: with all
        // three voices routed the DC is its own size the other way up, which is what
        // keeps volume-register samples at their level under routed voices.
        let mut sid = Sid::new(ChipModel::Mos6581);
        sid.write(0x18, 0x1F);
        sid.write(0x17, 0x07);
        for _ in 0..PAL_CLOCK_HZ / 20 {
            sid.clock();
        }
        let dc = sid.filtered / FULL_SCALE + sid.vol_dc - sid.voice_dc * 3.0;
        assert!((dc / VOLUME_DC_6581 + 1.0).abs() < 0.05, "dc {dc}");
    }

    #[test]
    fn a_settled_start_has_no_volume_step() {
        let mut sid = Sid::new(ChipModel::Mos6581);
        sid.start_settled(0x0F);
        sid.write(0x18, 0x0F);
        for _ in 0..1000 {
            sid.clock();
            assert_eq!(sid.output(), 0.0);
        }
    }

    #[test]
    fn register_decode_and_readback() {
        let mut sid = Sid::new(ChipModel::Mos8580);
        sid.write(0x00, 0x34); // voice 1 freq lo
        sid.write(0x01, 0x12); // voice 1 freq hi
        sid.write(0x0A, 0xFF); // voice 2 pw hi: only low nibble sticks
        assert_eq!(sid.osc[0].freq(), 0x1234);
        assert_eq!(sid.osc[1].pw(), 0x0F00);
        // Pots are unconnected.
        assert_eq!(sid.read(0x19), 0xFF);
        assert_eq!(sid.read(0x1A), 0xFF);
        // Write-only registers read back the last bus value.
        sid.write(0x18, 0x0F);
        assert_eq!(sid.read(0x00), 0x0F);
    }

    #[test]
    fn osc3_and_env3_readback_track_voice_3() {
        let mut sid = Sid::new(ChipModel::Mos8580);
        sid.write(0x0E, 0x00); // voice 3 freq
        sid.write(0x0F, 0x40);
        sid.write(0x13, 0x00); // attack 0
        sid.write(0x14, 0xF0);
        sid.write(0x12, CTRL_SAW | CTRL_GATE);
        let mut osc3_seen = std::collections::HashSet::new();
        for _ in 0..2000 {
            sid.clock();
            osc3_seen.insert(sid.read(0x1B));
        }
        assert!(osc3_seen.len() > 10, "OSC3 must sweep as the saw runs");
        assert!(sid.read(0x1C) > 0, "ENV3 must rise during attack");
    }

    #[test]
    fn hard_sync_resets_slave_phase() {
        let mut sid = Sid::new(ChipModel::Mos8580);
        // Voice 2 is synced by voice 1. Give the master a much higher rate so its MSB
        // rise forcibly restarts the slave well before the slave's own wrap.
        sid.write(0x00, 0x00);
        sid.write(0x01, 0x80); // master freq 0x8000: wraps (MSB rise) every 512 cycles
        sid.write(0x07, 0x10);
        sid.write(0x08, 0x00); // slave: slow (0x0010)
        sid.write(0x0B, CTRL_SAW | CTRL_SYNC | CTRL_GATE);
        let mut max_slave_acc = 0u32;
        for _ in 0..200_000 {
            sid.clock();
            max_slave_acc = max_slave_acc.max(sid.osc[1].acc24());
        }
        // Master wraps every 2^24/0x8000 = 512 cycles; the slave accumulates at most
        // 512 * 0x10 = 0x2000 before being reset.
        assert!(
            max_slave_acc <= 0x2000,
            "slave accumulator {max_slave_acc:#x} escaped the sync reset"
        );
        // Control: without sync the slave runs free past that bound.
        let mut free = Sid::new(ChipModel::Mos8580);
        free.write(0x07, 0x10);
        free.write(0x08, 0x00);
        free.write(0x0B, CTRL_SAW | CTRL_GATE);
        for _ in 0..200_000 {
            free.clock();
        }
        assert!(free.osc[1].acc24() > 0x2000);
    }

    /// Two voices (1 and 3) on the same saw program, run to the same cycle with and
    /// without 3OFF: the chip is deterministic, so the runs differ only in the mix.
    #[test]
    fn three_off_mutes_voice_3_only() {
        let run = |mode_vol: u8| {
            let mut sid = Sid::new(ChipModel::Mos8580);
            sid.write(0x18, mode_vol);
            for base in [0x00u8, 0x0E] {
                sid.write(base, 0x00);
                sid.write(base + 1, 0x20);
                sid.write(base + 5, 0x00);
                sid.write(base + 6, 0xF0);
                sid.write(base + 4, CTRL_SAW | CTRL_GATE);
            }
            for _ in 0..50_000 {
                sid.clock();
            }
            sid.output().abs()
        };
        let both = run(0x0F);
        let one = run(0x8F); // 3OFF set
        assert!(one < both, "3OFF must remove voice 3 ({one} vs {both})");
        assert!(one > 0.0, "voice 1 must survive 3OFF");
    }

    /// Same chip state at two master volumes: output scales exactly by vol/15.
    #[test]
    fn volume_scales_output() {
        let run = |vol: u8| {
            let mut sid = Sid::new(ChipModel::Mos8580);
            sid.write(0x00, 0x00);
            sid.write(0x01, 0x20);
            sid.write(0x05, 0x00);
            sid.write(0x06, 0xF0);
            sid.write(0x04, CTRL_SAW | CTRL_GATE);
            sid.write(0x18, vol);
            for _ in 0..30_000 {
                sid.clock();
            }
            sid.output()
        };
        let full = run(0x0F);
        let third = run(0x05);
        assert!(full.abs() > 0.0, "probe point must be nonzero");
        assert!((third - full * 5.0 / 15.0).abs() < 1e-6, "vol 5 must be 5/15 of vol 15 ({third} vs {full})");
    }

    #[test]
    fn the_6581_volume_steps_are_uneven() {
        // The step the output takes when the volume comes on, nothing playing: the
        // register's own gain on the mixer DC.
        let step = |model, vol: u8| {
            let mut sid = Sid::new(model);
            sid.write(0x18, vol);
            sid.clock();
            sid.output() as f64
        };
        for vol in 1..=15u8 {
            let even = step(ChipModel::Mos8580, vol) / step(ChipModel::Mos8580, 15);
            assert!((even - vol as f64 / 15.0).abs() < 1e-6, "8580 volume {vol}: {even}");
            let got = step(ChipModel::Mos6581, vol) / step(ChipModel::Mos6581, 15);
            assert!((got - VOLUME_STEPS_6581[vol as usize]).abs() < 1e-6, "6581 volume {vol}: {got}");
            assert!(VOLUME_STEPS_6581[vol as usize] > VOLUME_STEPS_6581[vol as usize - 1]);
        }
        // Above a straight line everywhere between the ends, and the largest step is 7 to 8.
        let steps: Vec<f64> = (1..16).map(|v| VOLUME_STEPS_6581[v] - VOLUME_STEPS_6581[v - 1]).collect();
        assert!((1..15).all(|v| VOLUME_STEPS_6581[v] > v as f64 / 15.0));
        assert!(steps.iter().all(|s| *s <= steps[7]));
    }

    #[test]
    fn a_held_voice_moves_the_level_the_volume_scales() {
        // Pulse at frequency 0 under an open envelope: width $FFF leaves the DAC at the
        // bottom, width 0 at the top. Then the volume comes on. On the 6581 the zero is
        // below mid code (1536), so three voices at the bottom take most of the step
        // away; on the 8580 the zero is above mid code (2400), so a voice at the bottom
        // takes more than a third of full scale away and an open mid-code voice adds
        // negative DC.
        let step = |model, voices: usize, width: u16| {
            let mut sid = Sid::new(model);
            for v in 0..voices as u8 {
                sid.write(v * 7 + 2, width as u8);
                sid.write(v * 7 + 3, (width >> 8) as u8);
                sid.write(v * 7 + 6, 0xF0);
                sid.write(v * 7 + 4, CTRL_PULSE | CTRL_GATE);
            }
            for _ in 0..PAL_CLOCK_HZ / 10 {
                sid.clock();
            }
            sid.write(0x18, 0x0F);
            sid.clock();
            sid.output() as f64
        };
        let idle = step(ChipModel::Mos6581, 0, 0);
        let one = VOICE_ZERO_6581 as f64 * 255.0 / FULL_SCALE;
        assert!((step(ChipModel::Mos6581, 3, 0xFFF) - (idle - 3.0 * one)).abs() < 0.01);
        assert!((step(ChipModel::Mos6581, 3, 0xFFF) / idle - 0.167).abs() < 0.02, "three at the bottom");
        assert!((step(ChipModel::Mos6581, 1, 0xFFF) / idle - 0.722).abs() < 0.02, "one at the bottom");
        assert!(step(ChipModel::Mos6581, 1, 0) > idle);
        let idle = step(ChipModel::Mos8580, 0, 0);
        let one_8580 = VOICE_ZERO_8580 as f64 * 255.0 / FULL_SCALE;
        assert!((step(ChipModel::Mos8580, 1, 0xFFF) - (idle - one_8580)).abs() < 0.01);
    }

    #[test]
    fn the_display_output_leaves_the_6581_pedestal_out() {
        // A pulse held low under a full envelope: the display's voice is at -1 on both
        // chips, whatever zero the mix takes the level from.
        for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
            let mut sid = Sid::new(model);
            sid.write(0x02, 0xFF);
            sid.write(0x03, 0x0F);
            sid.write(0x06, 0xF0);
            sid.write(0x04, CTRL_PULSE | CTRL_GATE);
            for _ in 0..PAL_CLOCK_HZ / 10 {
                sid.clock();
            }
            assert_eq!(sid.voice_output(0), -1.0);
        }
    }

    #[test]
    fn the_envelopes_are_never_late() {
        // The chip clocks its envelopes when one of them has a step to take, not in every
        // cycle. Three envelopes clocked in every cycle say what it has to read all the
        // same, through writes, a host's calls and a snapshot taken between two steps.
        fn next(seed: &mut u32) -> u32 {
            *seed ^= *seed << 13;
            *seed ^= *seed >> 17;
            *seed ^= *seed << 5;
            *seed
        }
        let mut seed = 0x2468_ACE1;
        let mut sid = Sid::new(ChipModel::Mos8580);
        let mut every_cycle = [Envelope::new(), Envelope::new(), Envelope::new()];
        let mut write_at = 0u32;
        for cycle in 0..2_500_000u32 {
            if cycle == write_at {
                // Mostly close together, now and then far apart: a settled envelope is left
                // unclocked the longest.
                write_at += 1 + next(&mut seed) % if next(&mut seed) % 8 == 0 { 80_000 } else { 900 };
                let v = (next(&mut seed) % 3) as usize;
                let val = next(&mut seed) as u8;
                match next(&mut seed) % 40 {
                    0 => {
                        sid.clear_envelopes();
                        every_cycle.iter_mut().for_each(|e| e.clear());
                    }
                    1 => {
                        let phase = next(&mut seed) as u16 & 0x7FFF;
                        sid.set_env_phase(phase);
                        every_cycle.iter_mut().for_each(|e| e.set_rate_phase(phase));
                    }
                    2 => {
                        let mut bytes = Vec::new();
                        sid.save(&mut bytes);
                        sid = Sid::load_with_clock(&mut crate::snap::Reader(&bytes), PAL_CLOCK_HZ, false, 0).unwrap();
                    }
                    n if n % 3 == 0 => {
                        sid.write(v as u8 * 7 + 4, val);
                        every_cycle[v].set_gate(val & 1 != 0);
                    }
                    n if n % 3 == 1 => {
                        sid.write(v as u8 * 7 + 5, val);
                        every_cycle[v].set_ad(val);
                    }
                    _ => {
                        sid.write(v as u8 * 7 + 6, val);
                        every_cycle[v].set_sr(val);
                    }
                }
            }
            sid.clock();
            for (v, e) in every_cycle.iter_mut().enumerate() {
                e.clock();
                assert_eq!((sid.envelope(v), sid.envelope_rate_counter(v)), (e.value(), e.rate_counter()), "voice {v}, cycle {cycle}");
            }
        }
    }

    #[test]
    fn each_voice_goes_into_the_filter_or_past_it_or_nowhere_in_whatever_order_that_is_set() {
        for routing in 0..8u8 {
            for muted in 0..8u8 {
                for off in [0x0F, 0x8F] {
                    for order in 0..6 {
                        let mut sid = Sid::new(ChipModel::Mos6581);
                        let steps: [&dyn Fn(&mut Sid); 3] = [&|s| s.write(0x17, routing), &|s| s.write(0x18, off), &|s| s.set_muted(muted)];
                        let first = order % 3;
                        let second = (first + 1 + order / 3) % 3;
                        let third = 3 - first - second;
                        for step in [first, second, third] {
                            steps[step](&mut sid);
                        }
                        for i in 0..3 {
                            let sounds = muted & (1 << i) == 0;
                            let routed = routing & (1 << i) != 0;
                            let want_routed = if sounds && routed { -1 } else { 0 };
                            let want_direct = if sounds && !routed && !(i == 2 && off & 0x80 != 0) { -1 } else { 0 };
                            assert_eq!((sid.routed_sel[i], sid.direct_sel[i]), (want_routed, want_direct), "voice {i}: $17 {routing}, muted {muted}, $18 {off:#x}, order {order}");
                        }
                        assert_eq!(sid.vol, 1.0);
                        assert_eq!(sid.moved, sid.voice_dc * routing.count_ones() as f64);
                        let cut = if off & 0x80 != 0 && routing & 4 == 0 { sid.voice_dc } else { 0.0 };
                        assert_eq!(sid.dc, sid.vol_dc - sid.moved - cut);
                    }
                }
            }
        }
    }
}
