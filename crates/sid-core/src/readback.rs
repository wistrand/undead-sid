//! What a program can read back from the chip, without the sound: OSC3, ENV3 and the last
//! value on the bus. A player host needs no more than this while the tune's own code runs,
//! and [Readback::advance] gets there in steps from event to event, where
//! [crate::Sid::clock] computes every cycle with the filter and the mix.
//!
//! It uses the chip's own oscillators and envelope, and reads the same as [crate::Sid] on
//! every cycle (tested below), for the chip it is made as: the two differ in what OSC3
//! reads with two waveforms selected, and in the noise register under noise with pulse.

use crate::chip::{ChipModel, SYNC_SRC};
use crate::envelope::Envelope;
use crate::oscillator::Oscillator;

#[derive(Clone)]
pub struct Readback {
    /// All three: voice 3 can be synced or ring-modulated by voice 2, and that one synced
    /// by voice 1. Only voice 3's noise and waveform output are kept up to date.
    osc: [Oscillator; 3],
    /// Voice 3's.
    env: Envelope,
    last_bus: u8,
}

impl Default for Readback {
    fn default() -> Self {
        Self::new()
    }
}

impl Readback {
    /// An 8580.
    pub fn new() -> Self {
        Self::with_model(ChipModel::Mos8580)
    }

    pub fn with_model(model: ChipModel) -> Self {
        let mut osc = [Oscillator::new(), Oscillator::new(), Oscillator::new()];
        for osc in &mut osc {
            osc.set_model(model);
        }
        Readback { osc, env: Envelope::new(), last_bus: 0 }
    }

    /// As [crate::Sid::write].
    pub fn write(&mut self, addr: u8, val: u8) {
        let addr = addr & 0x1F;
        self.last_bus = val;
        if addr > 0x14 {
            return;
        }
        let voice = (addr / 7) as usize;
        if addr % 7 < 5 {
            self.osc[voice].write(addr % 7, val);
        }
        if voice == 2 {
            match addr % 7 {
                4 => self.env.set_gate(val & 0x01 != 0),
                5 => self.env.set_ad(val),
                6 => self.env.set_sr(val),
                _ => {}
            }
        }
    }

    /// As [crate::Sid::read].
    pub fn read(&self, addr: u8) -> u8 {
        match addr & 0x1F {
            0x19 | 0x1A => 0xFF,
            0x1B => (self.osc[2].output() >> 4) as u8,
            0x1C => self.env.value(),
            _ => self.last_bus,
        }
    }

    /// Advances `cycles` chip cycles.
    pub fn advance(&mut self, cycles: u64) {
        if cycles == 0 {
            return;
        }
        self.env.advance(cycles);
        let mut left = cycles;
        while left > 0 {
            // Up to the cycle before the next hard sync the accumulators run straight on.
            let sync = (0..3).filter(|&voice| self.osc[voice].sync_enabled()).filter_map(|voice| self.osc[SYNC_SRC[voice]].cycles_to_msb_rise()).min();
            let straight = sync.map_or(left, |at| left.min(at - 1));
            for osc in &mut self.osc[..2] {
                osc.advance(straight, false);
            }
            self.osc[2].advance(straight, true);
            left -= straight;
            if left > 0 {
                Oscillator::tick_all(&mut self.osc);
                left -= 1;
            }
        }
        let ring_msb = self.osc[SYNC_SRC[2]].msb();
        // One update at the end is every cycle's: a waveform's output follows from the
        // present state, and with none selected it is the one before, unchanged.
        self.osc[2].update_output(ring_msb);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Sid;

    #[test]
    fn reads_the_same_as_the_chip() {
        let mut seed = 0x1234_5678u32;
        let mut random = move |below: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed % below
        };
        for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
            let (mut chip, mut readback) = (Sid::new(model), Readback::with_model(model));
            let (mut seen_osc, mut seen_env) = (std::collections::BTreeSet::new(), std::collections::BTreeSet::new());
            for step in 0..60_000 {
                // Mostly the registers that matter, now and then any of the 32.
                let addr = if random(8) == 0 { random(32) } else { [0, 1, 4, 7, 8, 11, 14, 15, 16, 17, 18, 18, 19, 20][random(14) as usize] };
                let val = random(256) as u8;
                // The test bit and the slow rates would hide the rest if they were as likely.
                let val = if addr % 7 == 4 && random(4) != 0 { val & !0x08 } else { val };
                let val = if addr % 7 >= 5 && random(3) != 0 { val & 0x33 } else { val };
                chip.write(addr as u8, val);
                readback.write(addr as u8, val);
                let cycles = [1, 2, 3, 20, 300, 2500][random(6) as usize] + random(40);
                for _ in 0..cycles {
                    chip.clock();
                }
                readback.advance(cycles as u64);
                for reg in 0x19..=0x1D {
                    assert_eq!(readback.read(reg), chip.read(reg), "{model:?}: register {reg:02X} after step {step}");
                }
                seen_osc.insert(chip.read(0x1B));
                seen_env.insert(chip.read(0x1C));
            }
            assert!(seen_osc.len() > 200 && seen_env.len() > 200, "{} and {} values seen", seen_osc.len(), seen_env.len());
        }
    }

    #[test]
    fn the_two_chips_read_differently_with_noise_and_pulse() {
        // Voice 3 on noise with a pulse that is low half the time, then noise alone.
        let read = |model| {
            let mut readback = Readback::with_model(model);
            for (addr, val) in [(15, 0x40), (17, 0x08), (18, 0xC0)] {
                readback.write(addr, val);
            }
            readback.advance(100_000);
            readback.write(18, 0x80);
            (0..64).map(|_| { readback.advance(997); readback.read(0x1B) }).collect::<Vec<u8>>()
        };
        assert!(read(ChipModel::Mos8580).iter().all(|&value| value == 0));
        assert!(read(ChipModel::Mos6581).iter().any(|&value| value != 0));
    }

    #[test]
    fn one_long_step_is_many_short_ones() {
        // Voice 3 synced by voice 2 synced by voice 1, all sounding, noise included.
        for control in [0x13, 0x23, 0x43, 0x83, 0x17, 0x53] {
            let (mut long, mut short) = (Readback::new(), Readback::new());
            for readback in [&mut long, &mut short] {
                for (addr, val) in [(0, 0xFF), (1, 0xFF), (4, 0x13), (7, 0x31), (8, 0x75), (11, 0x13), (14, 0x77), (15, 0xE1), (17, 0x08), (19, 0x99), (20, 0x88), (18, control)] {
                    readback.write(addr, val);
                }
            }
            long.advance(1_000_003);
            (0..1_000_003).for_each(|_| short.advance(1));
            assert_eq!((long.read(0x1B), long.read(0x1C)), (short.read(0x1B), short.read(0x1C)), "control {control:02X}");
        }
    }
}
