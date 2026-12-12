//! Render a .regstream trace to WAV with diagnostics, for eyeballing fixture behavior
//! headlessly (per-window RMS and a zero-crossing pitch estimate).
//!
//! Output is PEAK-NORMALIZED to 0.9 when it would clip (the resonant filter can push
//! past full scale; the WAV writer's hard clamp is NOT the chip) and, with --c64, run
//! through the board output path (AC coupling + treble rolloff) like the real
//! recordings were -- use --c64 for ear comparisons against SOASC.
//!
//! Usage: render_trace <trace.regstream> <out.wav> [sample_rate] [tail_frames] [--c64] [--model 6581|8580] [--fcmod K]
//! --fcmod overrides FilterParams::fc_mod (the signal-dependent cutoff), for listening tests.

use sid_core::analog::OutputPath;
use sid_core::trace;
use sid_core::ChipModel;
use std::path::Path;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: render_trace <trace.regstream> <out.wav> [sample_rate] [tail_frames] [--c64] [--model 6581|8580] [--fcmod K]");
        std::process::exit(2);
    }
    let c64 = args.iter().any(|a| a == "--c64");
    let model = match args.iter().position(|a| a == "--model").and_then(|i| args.get(i + 1)).map(String::as_str) {
        Some("6581") => ChipModel::Mos6581,
        Some("8580") | None => ChipModel::Mos8580,
        Some(other) => {
            eprintln!("unknown --model {other} (6581|8580)");
            std::process::exit(2);
        }
    };
    // Positional args are the non-flag tokens after the out path (skip --c64/--model VALUE).
    let mut pos: Vec<&String> = Vec::new();
    let mut it = args[3..].iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--c64" => {}
            "--model" | "--fcmod" => {
                it.next();
            }
            _ => pos.push(a),
        }
    }
    let sr: u32 = pos.first().map(|s| s.parse().unwrap()).unwrap_or(48_000);
    let tail: u64 = pos.get(1).map(|s| s.parse().unwrap()).unwrap_or(50);

    let text = std::fs::read_to_string(&args[1]).expect("read trace");
    let writes = trace::parse(&text).expect("parse trace");
    let cycles = trace::trace_cycles(&writes, tail);
    let fcmod: Option<f64> = args.iter().position(|a| a == "--fcmod").and_then(|i| args.get(i + 1)).map(|s| s.parse().expect("--fcmod takes a number"));
    let mut samples = match fcmod {
        None => trace::render(model, &writes, cycles, sr),
        Some(k) => {
            let mut params = match model {
                ChipModel::Mos6581 => sid_core::filter::FilterParams::mos6581(),
                ChipModel::Mos8580 => sid_core::filter::FilterParams::mos8580(),
            };
            params.fc_mod = k;
            let mut runner = sid_core::runner::SidRunner::new(model, sr);
            runner.set_filter_params(params);
            for w in &writes {
                runner.enqueue(w.cycle, w.addr, w.val);
            }
            let mut out = vec![0.0f32; (cycles * sr as u64 / sid_core::PAL_CLOCK_HZ as u64) as usize];
            runner.process(&mut out);
            out
        }
    };
    if c64 {
        OutputPath::c64(sr as f64).process_buf(&mut samples);
    }
    let raw_peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    if raw_peak > 1.0 {
        let scale = 0.9 / raw_peak;
        for s in &mut samples {
            *s *= scale;
        }
        eprintln!("normalized by {scale:.3} (raw peak {raw_peak:.3}; the WAV clamp is not the chip)");
    }
    trace::write_wav(Path::new(&args[2]), sr, &samples).expect("write wav");

    let peak = samples.iter().fold(0f32, |m, s| m.max(s.abs()));
    println!(
        "{}: {} writes, {:.2}s, {} samples, peak {:.3}",
        args[1],
        writes.len(),
        cycles as f64 / trace::PAL_FRAME_CYCLES as f64 / 50.12,
        samples.len(),
        peak
    );
    println!("window   rms     pitch_est");
    let win = sr as usize / 4; // 250 ms
    for (i, chunk) in samples.chunks(win).enumerate() {
        let rms = (chunk.iter().map(|s| (*s as f64).powi(2)).sum::<f64>() / chunk.len() as f64).sqrt();
        let mut crossings = 0u32;
        for p in chunk.windows(2) {
            if p[0] <= 0.0 && p[1] > 0.0 {
                crossings += 1;
            }
        }
        let pitch = crossings as f64 / (chunk.len() as f64 / sr as f64);
        println!("{:6.2}s  {rms:.4}  {pitch:7.1} Hz", i as f64 * 0.25);
    }
}
