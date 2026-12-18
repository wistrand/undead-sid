//! Register traces: the .regstream fixture format, trace-driven rendering, and a WAV
//! writer for headless assertions.
//!
//! .regstream is line-oriented text: `<cycle> <addr> <val>` per write, cycle as decimal
//! PAL chip cycles (absolute, monotonically non-decreasing), addr and val as hex bytes.
//! `#` starts a comment; blank lines are ignored. This is a dev/test fixture format.

use crate::chip::PAL_CLOCK_HZ;
use std::io::{self, Write as _};
use std::path::Path;

/// One PAL VIC-II frame: 312 lines x 63 cycles. Nominal single-speed players are called
/// once per frame (985248 / 19656 = 50.12 Hz).
pub const PAL_FRAME_CYCLES: u64 = 312 * 63;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RegWrite {
    pub cycle: u64,
    pub addr: u8,
    pub val: u8,
}

/// Parse .regstream text. Writes are sorted by cycle on return (stable, so same-cycle
/// write order is preserved: register writes are order-sensitive).
pub fn parse(text: &str) -> Result<Vec<RegWrite>, String> {
    let mut out = Vec::new();
    for (ln, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut it = line.split_whitespace();
        let (c, a, v) = (it.next(), it.next(), it.next());
        let (Some(c), Some(a), Some(v)) = (c, a, v) else {
            return Err(format!("line {}: expected `<cycle> <addr> <val>`", ln + 1));
        };
        if it.next().is_some() {
            return Err(format!("line {}: trailing tokens", ln + 1));
        }
        let cycle: u64 = c.parse().map_err(|e| format!("line {}: cycle: {e}", ln + 1))?;
        let addr = u8::from_str_radix(a, 16).map_err(|e| format!("line {}: addr: {e}", ln + 1))?;
        let val = u8::from_str_radix(v, 16).map_err(|e| format!("line {}: val: {e}", ln + 1))?;
        out.push(RegWrite { cycle, addr, val });
    }
    out.sort_by_key(|w| w.cycle);
    Ok(out)
}

/// Serialize writes as .regstream text (no comments; callers prepend their own header).
pub fn serialize(writes: &[RegWrite]) -> String {
    let mut s = String::new();
    for w in writes {
        s.push_str(&format!("{} {:02X} {:02X}\n", w.cycle, w.addr, w.val));
    }
    s
}

/// Render `writes` for `total_cycles` chip cycles, resampled to `sample_rate` by the
/// runner's two-stage FIR (see runner.rs; the audio lags the chip by ~0.55 ms). Writes
/// at cycle N land before that cycle is clocked. Runs on [crate::runner::SidRunner] — the SAME
/// implementation the wasm kernel ships — so this is also the native reference for the
/// phase-1 bit-identical split assertion. Deterministic: same inputs, identical bits.
pub fn render(model: crate::ChipModel, writes: &[RegWrite], total_cycles: u64, sample_rate: u32) -> Vec<f32> {
    render_with_noise(model, writes, total_cycles, sample_rate, false)
}

/// [render] with the chip's optional noise floor on or off (chip.rs `NOISE_FLOOR_*`).
pub fn render_with_noise(model: crate::ChipModel, writes: &[RegWrite], total_cycles: u64, sample_rate: u32, hiss: bool) -> Vec<f32> {
    render_clocked(model, writes, total_cycles, sample_rate, hiss, PAL_CLOCK_HZ)
}

/// [render_with_noise] for a chip clocked at `clock_hz`; the cycles are in that clock.
pub fn render_clocked(model: crate::ChipModel, writes: &[RegWrite], total_cycles: u64, sample_rate: u32, hiss: bool, clock_hz: u32) -> Vec<f32> {
    debug_assert!(writes.windows(2).all(|p| p[0].cycle <= p[1].cycle));
    let mut runner = crate::runner::SidRunner::with_clock(model, sample_rate, clock_hz);
    runner.set_noise_floor(hiss);
    for w in writes {
        runner.enqueue(w.cycle, w.addr, w.val);
    }
    let n = (total_cycles * sample_rate as u64 / clock_hz.max(1) as u64) as usize;
    let mut out = vec![0.0f32; n];
    runner.process(&mut out);
    out
}

/// Total cycles covered by a trace plus a tail, rounded up to whole frames.
pub fn trace_cycles(writes: &[RegWrite], tail_frames: u64) -> u64 {
    let last = writes.last().map(|w| w.cycle).unwrap_or(0);
    (last / PAL_FRAME_CYCLES + 1 + tail_frames) * PAL_FRAME_CYCLES
}

/// Write a mono 16-bit PCM WAV (single pass; sizes known upfront).
pub fn write_wav(path: &Path, sample_rate: u32, samples: &[f32]) -> io::Result<()> {
    let mut w = io::BufWriter::new(std::fs::File::create(path)?);
    let data_bytes = (samples.len() * 2) as u32;
    w.write_all(b"RIFF")?;
    w.write_all(&(36 + data_bytes).to_le_bytes())?;
    w.write_all(b"WAVE")?;
    w.write_all(b"fmt ")?;
    w.write_all(&16u32.to_le_bytes())?;
    w.write_all(&1u16.to_le_bytes())?; // PCM
    w.write_all(&1u16.to_le_bytes())?; // mono
    w.write_all(&sample_rate.to_le_bytes())?;
    w.write_all(&(sample_rate * 2).to_le_bytes())?;
    w.write_all(&2u16.to_le_bytes())?;
    w.write_all(&16u16.to_le_bytes())?;
    w.write_all(b"data")?;
    w.write_all(&data_bytes.to_le_bytes())?;
    for s in samples {
        let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
        w.write_all(&v.to_le_bytes())?;
    }
    w.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_serialize_roundtrip() {
        let text = "# header comment\n0 18 0F\n19656 00 34  # inline comment\n19656 01 12\n\n39312 04 21\n";
        let writes = parse(text).unwrap();
        assert_eq!(
            writes,
            vec![
                RegWrite { cycle: 0, addr: 0x18, val: 0x0F },
                RegWrite { cycle: 19656, addr: 0x00, val: 0x34 },
                RegWrite { cycle: 19656, addr: 0x01, val: 0x12 },
                RegWrite { cycle: 39312, addr: 0x04, val: 0x21 },
            ]
        );
        assert_eq!(parse(&serialize(&writes)).unwrap(), writes);
    }

    #[test]
    fn parse_rejects_garbage() {
        assert!(parse("1 2").is_err());
        assert!(parse("x 00 00").is_err());
        assert!(parse("0 zz 00").is_err());
        assert!(parse("0 00 00 00").is_err());
    }

    #[test]
    fn same_cycle_write_order_is_preserved() {
        // Two writes to the same register at the same cycle: the later line wins.
        let writes = parse("0 18 01\n0 18 0F\n").unwrap();
        assert_eq!(writes[1].val, 0x0F);
    }

    #[test]
    fn render_sample_count_matches_duration() {
        let samples = render(crate::ChipModel::Mos8580, &[], PAL_CLOCK_HZ as u64, 48_000);
        // One second of chip time -> one second of samples (+-1 for the boundary).
        assert!((samples.len() as i64 - 48_000).abs() <= 1, "{}", samples.len());
    }
}
