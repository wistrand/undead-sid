//! Finds tunes that play samples through the volume register, and what each voice is
//! held at meanwhile: the level the volume register scales
//! (findings-measurements.md, "Held voices under volume-register samples").
//!
//! Usage: held_scan <tune.sid> ...
//!
//! One line for each file whose volume nibble changes 800 times a second or more over
//! the first 30 s, tab-separated: path, released, video, model, PSID or RSID, `$18`
//! writes a second, changes of its low nibble a second, writes to the voices a second
//! after the first second, then for each voice `CC[f0][p0]:share:up`: the control value
//! it had longest with its envelope at 200 or more (`f0`: frequency 0, `p0`: pulse
//! width 0), the share of the time it had it, and the share of the time the envelope
//! was that high. `-` for a voice whose envelope never was.
//!
//! The envelope is followed with a [Readback] for each voice, as in `nowave_scan`.
use sid_core::Readback;
use sid_player::Tune;
use std::collections::HashMap;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    for path in &args {
        let Ok(bytes) = std::fs::read(path) else { continue };
        let Ok(mut tune) = Tune::load(&bytes, 0) else { continue };
        let header = tune.header().clone();
        let target = 30 * sid_core::PAL_CLOCK_HZ as u64;
        let mut chips: Vec<Readback> = (0..3).map(|_| Readback::new()).collect();
        let mut ctrl = [0u8; 3];
        let mut pw = [0u16; 3];
        let mut freq = [0u16; 3];
        let mut up: Vec<HashMap<(u8, bool, bool), u64>> = vec![HashMap::new(), HashMap::new(), HashMap::new()];
        let (mut now, mut vol_writes, mut vol_changes, mut last_vol, mut other) = (0u64, 0u64, 0u64, 0u8, 0u64);
        while tune.machine_time() < target {
            let Ok(writes) = tune.play_frame() else { break };
            tune.take_extra_writes();
            for w in writes {
                let passed = w.cycle.saturating_sub(now);
                now = now.max(w.cycle);
                for v in 0..3 {
                    chips[v].advance(passed);
                    if now > sid_core::PAL_CLOCK_HZ as u64 && chips[v].read(0x1C) >= 200 {
                        *up[v].entry((ctrl[v], freq[v] == 0, pw[v] == 0)).or_insert(0) += passed;
                    }
                }
                let addr = w.addr & 0x1F;
                if addr == 0x18 {
                    vol_writes += 1;
                    if w.val & 0x0F != last_vol {
                        vol_changes += 1;
                        last_vol = w.val & 0x0F;
                    }
                    continue;
                }
                if addr > 0x14 {
                    continue;
                }
                if now > sid_core::PAL_CLOCK_HZ as u64 {
                    other += 1;
                }
                let v = (addr / 7) as usize;
                match addr % 7 {
                    0 => freq[v] = (freq[v] & 0xFF00) | u16::from(w.val),
                    1 => freq[v] = (freq[v] & 0x00FF) | (u16::from(w.val) << 8),
                    2 => pw[v] = (pw[v] & 0x0F00) | u16::from(w.val),
                    3 => pw[v] = (pw[v] & 0x00FF) | (u16::from(w.val & 0x0F) << 8),
                    4 => ctrl[v] = w.val,
                    _ => {}
                }
                chips[v].write(14 + addr % 7, w.val);
            }
        }
        let secs = now as f64 / sid_core::PAL_CLOCK_HZ as f64;
        if secs < 5.0 || (vol_changes as f64) / secs < 800.0 {
            continue;
        }
        let mut cols = String::new();
        for v in 0..3 {
            let total: u64 = up[v].values().sum();
            let top = up[v].iter().max_by_key(|(_, &t)| t);
            match top {
                Some(((c, f0, p0), t)) => cols += &format!("\t{:02X}{}{}:{:.2}:{:.2}", c, if *f0 { "f0" } else { "" }, if *p0 { "p0" } else { "" }, *t as f64 / now as f64, total as f64 / now as f64),
                None => cols += "\t-",
            }
        }
        println!("{path}\t{}\t{:?}\t{:?}\t{}\t{:.0}\t{:.0}\t{:.1}{cols}", header.released, header.video, header.model, if header.rsid { "RSID" } else { "PSID" }, vol_writes as f64 / secs, vol_changes as f64 / secs, other as f64 / secs);
    }
}
