//! One grain of a trace, rendered from a checkpoint and compared with the same stretch
//! of the whole render (agent_docs/plan-granular-sid.md, step 2). Unmodified and
//! unwindowed: what the granular engine starts from.
//!
//! Usage: render_grain <trace.regstream> <out.wav> [--start-ms N] [--len-ms N] [--rate HZ]
//!        [--model 6581|8580] [--clock pal|ntsc] [--hiss] [--tail FRAMES] [--pitch RATIO]
//!
//! With --pitch (2 is an octave up) the grain is transposed from its first sample on,
//! and the whole render it is compared with is the trace edited from that cycle.
//! Exits 1 if the grain is not that render's stretch bit for bit.

#[path = "../tests/grain/mod.rs"]
mod grain;

use sid_core::runner::resync_settle_samples;
use sid_core::{trace, ChipModel, NTSC_CLOCK_HZ, PAL_CLOCK_HZ};
use std::path::Path;

/// Checkpoints a second: the prototype's 5 ms.
const PER_SECOND: u32 = 200;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: render_grain <trace.regstream> <out.wav> [--start-ms N] [--len-ms N] [--rate HZ] [--model 6581|8580] [--clock pal|ntsc] [--hiss] [--tail FRAMES] [--pitch RATIO]");
        std::process::exit(2);
    }
    let option = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str);
    let number = |name: &str, default: u64| option(name).map_or(default, |s| s.parse().unwrap_or_else(|_| panic!("{name} takes a number")));
    let model = match option("--model") {
        Some("6581") => ChipModel::Mos6581,
        Some("8580") | None => ChipModel::Mos8580,
        Some(other) => panic!("unknown --model {other} (6581|8580)"),
    };
    let clock_hz = match option("--clock") {
        Some("ntsc") => NTSC_CLOCK_HZ,
        Some("pal") | None => PAL_CLOCK_HZ,
        Some(other) => panic!("unknown --clock {other} (pal|ntsc)"),
    };
    let rate = number("--rate", 48_000) as u32;
    let writes = trace::parse(&std::fs::read_to_string(&args[1]).expect("read trace")).expect("parse trace");
    let total_cycles = trace::trace_cycles(&writes, number("--tail", 50));
    let capture = grain::Capture { writes, clock_hz, model, total_cycles, hiss: args.iter().any(|a| a == "--hiss") };

    // The ratio is turned into fixed point here, outside anything that makes sound.
    let ratio: f64 = option("--pitch").map_or(1.0, |s| s.parse().expect("--pitch takes a ratio"));
    let edit = grain::Edit { pitch: (ratio * grain::Edit::UNITY as f64).round() as u32 };
    let checkpoints = capture.checkpoints(PER_SECOND);
    let total = capture.sample_of(capture.total_cycles, rate);
    let start = (number("--start-ms", 500) * rate as u64 / 1000).min(total);
    let len = (number("--len-ms", 240) * rate as u64 / 1000).min(total - start) as usize;
    let reference = capture.edited(capture.branch_cycle(start, rate), edit).reference(rate);
    let out = capture.grain_into(&mut capture.runner(rate), &checkpoints, start, len, edit);

    let settle = resync_settle_samples(rate) as u64;
    let from = if start < settle { None } else { checkpoints.iter().rev().find(|p| capture.sample_of(p.cycle, rate) <= start - settle) };
    match from {
        Some(p) => println!("from the checkpoint at cycle {} (sample {}), {} samples thrown away, {settle} of them the settle", p.cycle, capture.sample_of(p.cycle, rate), start - capture.sample_of(p.cycle, rate)),
        None => println!("from cycle zero, {start} samples thrown away"),
    }
    println!("{} checkpoints, {} bytes each; the grain: samples {start} to {} of {}", checkpoints.len(), checkpoints[0].blob.len(), start + len as u64, reference.len());
    trace::write_wav(Path::new(&args[2]), rate, &out).expect("write wav");
    let slice = &reference[start as usize..start as usize + len];
    match out.iter().zip(slice).position(|(a, b)| a.to_bits() != b.to_bits()) {
        None => println!("the grain is the whole render's stretch, bit for bit"),
        Some(i) => {
            println!("the grain DIFFERS from the whole render at its sample {i}");
            std::process::exit(1);
        }
    }
}
