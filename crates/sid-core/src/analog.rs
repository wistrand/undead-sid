//! The C64 board output path (phase 2): what sits between the SID's output pin and the
//! recording — AC coupling plus the board's treble rolloff — modeled as one-pole
//! high-pass + one-pole low-pass. The harness renderer runs it because the recordings
//! include the real one; sid-player's `TuneStream` and sid-instrument run it to sound like
//! the board. [crate::SidRunner] and the `ev_*` kernel do not: their output is the chip's.
//! Since 2026-12-11 the AC coupling itself lives in the chip (chip.rs `ac_w`), so
//! [OutputPath::c64] is the treble rolloff alone; the high-pass stage here remains for
//! callers that pass their own corner.
//!
//! Corner frequencies are parameters initialized from the schematic ballpark (AC
//! coupling in the tens of Hz; board RC rolloff in the mid-teens of kHz). The spectral
//! metric is per-band level-normalized, so these mostly matter for waveform-level
//! sanity, not the score; the fit can refine them if they ever bind.

pub struct OutputPath {
    hp_w: f64,
    lp_w: f64,
    hp_state: f64, // running low-frequency estimate subtracted from the signal
    lp_state: f64,
}

impl OutputPath {
    pub fn new(sample_rate: f64, hp_hz: f64, lp_hz: f64) -> Self {
        let w = |hz: f64| 1.0 - (-std::f64::consts::TAU * hz / sample_rate).exp();
        OutputPath { hp_w: w(hp_hz), lp_w: w(lp_hz), hp_state: 0.0, lp_state: 0.0 }
    }

    /// Schematic-ballpark C64 path at `sample_rate`: the treble rolloff only. The AC
    /// coupling moved INTO the chip (chip.rs `ac_w`, corner measured at 6.5 Hz) when the
    /// volume-register DC term was added; a second high-pass here would count it twice.
    /// `hp_hz` 0 makes the high-pass stage a pass-through.
    pub fn c64(sample_rate: f64) -> Self {
        Self::new(sample_rate, 0.0, 15_000.0)
    }

    pub fn process(&mut self, x: f64) -> f64 {
        self.hp_state += self.hp_w * (x - self.hp_state);
        let hp = x - self.hp_state;
        self.lp_state += self.lp_w * (hp - self.lp_state);
        self.lp_state
    }

    /// Apply in place to a rendered buffer.
    pub fn process_buf(&mut self, buf: &mut [f32]) {
        for s in buf {
            *s = self.process(*s as f64) as f32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_dc_and_passes_midband() {
        let mut p = OutputPath::new(48_000.0, 16.0, 15_000.0);
        // A constant (DC) input decays toward zero.
        let mut last = 0.0;
        for _ in 0..48_000 {
            last = p.process(0.5);
        }
        assert!(last.abs() < 0.01, "DC must be removed, got {last}");
        // A 1 kHz sine passes at close to unit gain.
        let mut p = OutputPath::c64(48_000.0);
        let mut peak = 0.0f64;
        for i in 0..48_000 {
            let y = p.process((std::f64::consts::TAU * 1000.0 * i as f64 / 48_000.0).sin());
            if i > 24_000 {
                peak = peak.max(y.abs());
            }
        }
        assert!((0.9..=1.05).contains(&peak), "midband gain {peak}");
    }
}
