//! Register state decoded for display: what each voice and the filter are doing, in
//! musical terms. One owner for this so every front end reads the registers the same way.

use sid_core::PAL_CLOCK_HZ;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Voice {
    /// Oscillator frequency in Hz (PAL clock).
    pub hz: f32,
    /// Pitch as a fractional MIDI note, so vibrato and slides are visible. `None` when the
    /// frequency is too low to be a note.
    pub midi: Option<f32>,
    /// Gate on and a waveform selected.
    pub sounding: bool,
    pub tri: bool,
    pub saw: bool,
    pub pulse: bool,
    pub noise: bool,
    pub sync: bool,
    pub ring: bool,
    /// Pulse width, 0.0 to 1.0.
    pub pulse_width: f32,
}

impl Voice {
    /// Noise alone: the frequency register sets the noise clock, not a pitch.
    pub fn unpitched(&self) -> bool {
        self.noise && !(self.tri || self.saw || self.pulse)
    }

    /// "pulse 39% sync", "tri ring", "noise"; empty when no waveform is selected.
    pub fn waveform(&self) -> String {
        let mut w: Vec<String> = Vec::new();
        if self.tri {
            w.push("tri".into());
        }
        if self.saw {
            w.push("saw".into());
        }
        if self.pulse {
            w.push(format!("pulse {:.0}%", self.pulse_width * 100.0));
        }
        if self.noise {
            w.push("noise".into());
        }
        if self.sync {
            w.push("sync".into());
        }
        if self.ring {
            w.push("ring".into());
        }
        w.join(" ")
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Filter {
    /// 11-bit cutoff register value.
    pub cutoff: u16,
    /// 4-bit resonance.
    pub resonance: u8,
    /// Which voices go through the filter.
    pub routed: [bool; 3],
    pub low: bool,
    pub band: bool,
    pub high: bool,
    /// 4-bit master volume.
    pub volume: u8,
}

impl Filter {
    /// A mode is selected and at least one voice is routed through it.
    pub fn active(&self) -> bool {
        (self.low || self.band || self.high) && self.routed.iter().any(|&r| r)
    }
}

/// Voice `v` (0..3) from the 25 writable registers.
pub fn voice(regs: &[u8; 25], v: usize) -> Voice {
    voice_at(regs, v, PAL_CLOCK_HZ)
}

/// [voice] on a chip clocked at `clock_hz`: the same register is a higher note on NTSC.
pub fn voice_at(regs: &[u8; 25], v: usize, clock_hz: u32) -> Voice {
    let b = v * 7;
    let hz = (regs[b] as u32 | (regs[b + 1] as u32) << 8) as f32 * clock_hz as f32 / 16_777_216.0;
    let ctl = regs[b + 4];
    Voice {
        hz,
        midi: (hz > 8.0).then(|| 69.0 + 12.0 * (hz / 440.0).log2()),
        sounding: ctl & 0x01 != 0 && ctl & 0xF0 != 0,
        tri: ctl & 0x10 != 0,
        saw: ctl & 0x20 != 0,
        pulse: ctl & 0x40 != 0,
        noise: ctl & 0x80 != 0,
        sync: ctl & 0x02 != 0,
        ring: ctl & 0x04 != 0,
        pulse_width: (regs[b + 2] as u16 | ((regs[b + 3] & 0x0F) as u16) << 8) as f32 / 4095.0,
    }
}

pub fn filter(regs: &[u8; 25]) -> Filter {
    Filter {
        cutoff: (regs[22] as u16) << 3 | (regs[21] & 7) as u16,
        resonance: regs[23] >> 4,
        routed: [regs[23] & 1 != 0, regs[23] & 2 != 0, regs[23] & 4 != 0],
        low: regs[24] & 0x10 != 0,
        band: regs[24] & 0x20 != 0,
        high: regs[24] & 0x40 != 0,
        volume: regs[24] & 0x0F,
    }
}

/// "C#4" for the nearest note.
pub fn note_name(midi: f32) -> String {
    const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    let k = midi.round() as i32;
    format!("{}{}", NAMES[k.rem_euclid(12) as usize], k.div_euclid(12) - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_a_gated_pulse_voice_at_a4() {
        let mut regs = [0u8; 25];
        // 440 Hz on the PAL clock: 440 * 2^24 / 985248 = 7493 = $1D45.
        regs[7] = 0x45;
        regs[8] = 0x1D;
        regs[9] = 0x00;
        regs[10] = 0x08; // pulse width $800 = 50%
        regs[11] = 0x41; // pulse + gate
        let v = voice(&regs, 1);
        assert!((v.hz - 440.0).abs() < 0.1, "{}", v.hz);
        assert_eq!(note_name(v.midi.unwrap()), "A4");
        assert!(v.sounding && v.pulse && !v.unpitched());
        assert_eq!(v.waveform(), "pulse 50%");
        assert!(!voice(&regs, 0).sounding);
    }

    #[test]
    fn decodes_filter_routing_and_mode() {
        let mut regs = [0u8; 25];
        regs[21] = 0x05;
        regs[22] = 0x98; // cutoff = $98 << 3 | 5 = 1221
        regs[23] = 0x82; // resonance 8, voice 2 routed
        regs[24] = 0x3F; // low + band, volume 15
        let f = filter(&regs);
        assert_eq!((f.cutoff, f.resonance, f.volume), (1221, 8, 15));
        assert_eq!(f.routed, [false, true, false]);
        assert!(f.low && f.band && !f.high && f.active());
    }
}
