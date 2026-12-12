//! Headless patch playback check: load a .sidpatch file, play a short sequence on each
//! patch through [PatchSynth] into the native chip, and write a WAV (repo rule: audio
//! is verified by samples, not by ear alone; the WAV is there when you want ears too).
//!
//! Usage: patch_demo <patches.sidpatch> <out.wav> [patch-index]

use sid_core::runner::SidRunner;
use sid_core::{ChipModel, PAL_FRAME_CYCLES};
use sid_player::patch::{Patch, PatchSynth};

const SR: u32 = 48_000;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: patch_demo <patches.sidpatch> <out.wav> [patch-index]");
        std::process::exit(2);
    }
    let patches = Patch::parse_file(&std::fs::read_to_string(&args[1]).expect("read patches")).expect("parse patches");
    if patches.is_empty() {
        eprintln!("no patches in {}", args[1]);
        std::process::exit(1);
    }
    let only: Option<usize> = args.get(3).map(|s| s.parse().expect("patch index"));
    let names: Vec<String> = patches.iter().map(|p| p.name.clone()).collect();
    let mut synth = PatchSynth::new(patches);

    // Sequence: for each selected patch, an arpeggiated triad + a low note, 25 frames
    // per note with a release gap.
    let mut events: Vec<(u64, u8, bool, usize)> = Vec::new(); // (frame, midi, on, patch)
    let mut f = 5u64;
    for (i, name) in names.iter().enumerate() {
        if only.map(|o| o != i).unwrap_or(false) {
            continue;
        }
        eprintln!("patch {i}: {name}");
        for (k, m) in [60u8, 64, 67, 48].iter().enumerate() {
            let start = f + k as u64 * 30;
            events.push((start, *m, true, i));
            events.push((start + 20, *m, false, i));
        }
        f += 4 * 30 + 25;
    }
    let total_frames = f + 50;

    let mut runner = SidRunner::new(ChipModel::Mos8580, SR);
    let mut out = Vec::new();
    let mut ei = 0usize;
    for frame in 0..total_frames {
        while ei < events.len() && events[ei].0 == frame {
            let (_, midi, on, patch) = events[ei];
            if on {
                synth.note_on(midi, patch);
            } else {
                synth.note_off(midi);
            }
            ei += 1;
        }
        let base = frame * PAL_FRAME_CYCLES;
        for (k, (addr, val)) in synth.frame().into_iter().enumerate() {
            runner.enqueue(base + k as u64, addr, val);
        }
        let n = ((frame + 1) * PAL_FRAME_CYCLES * SR as u64 / sid_core::PAL_CLOCK_HZ as u64) as usize;
        let start = out.len();
        out.resize(n, 0.0f32);
        runner.process(&mut out[start..]);
    }

    let rms = (out.iter().map(|s| (*s as f64) * (*s as f64)).sum::<f64>() / out.len() as f64).sqrt();
    let peak = out.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    sid_core::trace::write_wav(std::path::Path::new(&args[2]), SR, &out).expect("write wav");
    println!("{}: {:.2}s, rms {rms:.4}, peak {peak:.3} -> {}", args[1], out.len() as f64 / SR as f64, args[2]);
    if rms < 1e-3 {
        eprintln!("WARNING: near-silent render; patches or synth are wrong");
        std::process::exit(1);
    }
}
