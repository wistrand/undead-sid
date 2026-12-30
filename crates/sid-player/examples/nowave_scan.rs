//! Finds tunes that leave a voice with no waveform selected while its envelope is up: the
//! case Switchblade showed (findings-measurements.md, "Switchblade"), where what the
//! waveform DAC keeps decides the sound. One line for each file, tab-separated.
//!
//! Usage: nowave_scan [--secs N] <tune.sid> ...
//!
//! Each voice is followed with a [Readback], which has the envelope and the waveform
//! output of voice 3 only, so a voice's registers are written to it as voice 3's. Sync and
//! ring modulation from the voice before are lost that way: a count for a search, not a
//! measurement.
//!
//! The columns: path, released, video, model, PSID or RSID, seconds played, then
//! - entries: times a voice went from a waveform to none with its envelope at [LEVEL]
//!   or more;
//! - step: the root of the mean square, over the seconds played, of what stood at the DAC
//!   at each entry (waveform times envelope, 0 to 1): what a model that lets the level fall
//!   adds as a thump;
//! - up_ms: time spent with no waveform and the envelope at [LEVEL] or more, all voices;
//! - longest_ms: the longest such stretch that began with something at the DAC;
//! - high: what stood at the DAC when that stretch began (0 to 1).

use sid_core::Readback;
use sid_player::Tune;

/// An envelope under this is taken as silent.
const LEVEL: u8 = 16;

struct Voice {
    chip: Readback,
    ctrl: u8,
    /// What stood at the DAC when the present stretch with no waveform began.
    held: f64,
    /// Cycles of the present stretch with the envelope up.
    stretch: u64,
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut secs = 30.0f64;
    if args.first().map(String::as_str) == Some("--secs") {
        secs = args[1].parse().expect("seconds");
        args.drain(..2);
    }
    for path in &args {
        let Ok(bytes) = std::fs::read(path) else { continue };
        let Ok(mut tune) = Tune::load(&bytes, 0) else { continue };
        let header = tune.header().clone();
        let target = (secs * sid_core::PAL_CLOCK_HZ as f64).round() as u64;
        let mut voices: Vec<Voice> = (0..3).map(|_| Voice { chip: Readback::new(), ctrl: 0, held: 0.0, stretch: 0 }).collect();
        let (mut now, mut entries, mut square, mut up, mut longest, mut high) = (0u64, 0u32, 0.0f64, 0u64, 0u64, 0.0f64);
        while tune.machine_time() < target {
            let Ok(writes) = tune.play_frame() else { break };
            tune.take_extra_writes();
            for w in writes {
                let passed = w.cycle.saturating_sub(now);
                now = now.max(w.cycle);
                for v in &mut voices {
                    v.chip.advance(passed);
                    if v.ctrl & 0xF0 == 0 && v.chip.read(0x1C) >= LEVEL {
                        up += passed;
                        v.stretch += passed;
                        if v.held > 0.0 && v.stretch > longest {
                            longest = v.stretch;
                            high = v.held;
                        }
                    } else {
                        v.stretch = 0;
                    }
                }
                let addr = w.addr & 0x1F;
                if addr > 0x14 {
                    continue;
                }
                let v = &mut voices[(addr / 7) as usize];
                if addr % 7 == 4 {
                    if v.ctrl & 0xF0 != 0 && w.val & 0xF0 == 0 {
                        let level = v.chip.read(0x1C);
                        v.held = f64::from(v.chip.read(0x1B)) / 255.0 * f64::from(level) / 255.0;
                        v.stretch = 0;
                        if level >= LEVEL {
                            entries += 1;
                            square += v.held * v.held;
                        }
                    }
                    v.ctrl = w.val;
                }
                v.chip.write(14 + addr % 7, w.val);
            }
        }
        let played = now as f64 / sid_core::PAL_CLOCK_HZ as f64;
        if played <= 0.0 {
            continue;
        }
        let ms = |cycles: u64| cycles as f64 * 1000.0 / sid_core::PAL_CLOCK_HZ as f64;
        println!(
            "{path}\t{}\t{:?}\t{:?}\t{}\t{played:.1}\t{entries}\t{:.4}\t{:.0}\t{:.0}\t{high:.2}",
            header.released,
            header.video,
            header.model,
            if header.rsid { "RSID" } else { "PSID" },
            (square / played).sqrt(),
            ms(up),
            ms(longest),
        );
    }
}
