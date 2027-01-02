//! A trace through the granular engine to a stereo WAV, with what it cost: the grains
//! started and dropped, the most at once, the longest block and the share of real time.
//!
//! Usage: render_grains <trace.regstream> <out.wav> [--preset NAME] [--secs N] [--grains N]
//!        [--rate HZ] [--model 6581|8580] [--clock pal|ntsc] [--seed N] [--tail FRAMES]
//!        [--voices 1|2|3] [--pulse N] [--pulse-scatter N] [--hold]
//!        [--bus follow|lp|bp|hp|notch] [--bus-cutoff 0..2047] [--bus-res 0..15] [--drive X]
//!        [--twin CENTS] [--place random|voice|pitch] [--split CENTS] [--attack PERCENT]
//!
//! The second and third lines are the settings beyond the prototype's: how many voices
//! a grain plays, its pulse width moved (signed, in register steps) and scattered, a
//! voice held through an arpeggio, and the shared filter: `follow` for the tune's own
//! settings at the cursor, or a kind with the cutoff, resonance and drive given. The
//! fourth is the width: a grain as two chips so many cents apart, one for each side,
//! what a grain's place follows, and the shared filter's right cutoff over its left.
//!
//! The presets are the prototype's, as starting points (agent_docs/plan-granular-sid.md,
//! "Controls"): amber-haze, frozen-glass, bit-rain, low-orbit, single-grain. A start
//! past the end of the trace is taken from its end. Wall-clock figures belong to the
//! machine they were taken on.

use sid_core::{trace, ChipModel, NTSC_CLOCK_HZ, PAL_CLOCK_HZ};
use sid_grains::{Bus, Capture, Engine, Place, Settings, ONE};
use std::io::Write;
use std::time::Instant;

const BLOCK: usize = 128;

/// Name, start (ms), frozen, length (ms), grains a second, scatter (ms), pitch
/// (semitones), detune (cents), cutoff (semitones).
const PRESETS: [(&str, u64, bool, u64, u32, u64, i32, u32, i32); 5] = [
    ("amber-haze", 1600, false, 360, 24, 240, 0, 24, 0),
    ("frozen-glass", 2310, true, 520, 26, 65, 12, 9, 7),
    ("bit-rain", 1200, false, 65, 38, 1000, 7, 700, 10),
    ("low-orbit", 3350, false, 590, 18, 400, -12, 14, -9),
    ("single-grain", 1300, true, 240, 2, 0, 0, 0, 0),
];

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: render_grains <trace.regstream> <out.wav> [--preset NAME] [--secs N] [--grains N] [--rate HZ] [--model 6581|8580] [--clock pal|ntsc] [--seed N] [--tail FRAMES] [--voices 1|2|3] [--pulse N] [--pulse-scatter N] [--hold] [--bus follow|lp|bp|hp|notch] [--bus-cutoff N] [--bus-res N] [--drive X] [--twin CENTS] [--place random|voice|pitch] [--split CENTS] [--attack PERCENT]");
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
    let name = option("--preset").unwrap_or("amber-haze");
    let Some(&(_, start, frozen, length, density, scatter, pitch, detune, cutoff)) = PRESETS.iter().find(|p| p.0 == name) else {
        panic!("unknown --preset {name} ({})", PRESETS.map(|p| p.0).join("|"));
    };
    let rate = number("--rate", 48_000) as u32;
    let drive = option("--drive").map_or(1.0, |s| s.parse::<f32>().expect("--drive takes a number"));
    let filter = |mode: u8| Bus { on: true, follow: false, cutoff: number("--bus-cutoff", 1024).min(2047) as u16, resonance: number("--bus-res", 8).min(15) as u8, mode, drive, split_cents: 0 };
    let bus = match option("--bus") {
        None => Bus::default(),
        Some("follow") => Bus { on: true, follow: true, drive, ..Bus::default() },
        Some("lp") => filter(0x10),
        Some("bp") => filter(0x20),
        Some("hp") => filter(0x40),
        Some("notch") => filter(0x50),
        Some(other) => panic!("unknown --bus {other} (follow|lp|bp|hp|notch)"),
    };
    let bus = Bus { split_cents: option("--split").map_or(0, |s| s.parse::<i32>().expect("--split takes a whole number")), ..bus };
    let place = match option("--place") {
        None | Some("random") => Place::Random,
        Some("voice") => Place::Voice,
        Some("pitch") => Place::Pitch,
        Some(other) => panic!("unknown --place {other} (random|voice|pitch)"),
    };
    let pulse_offset = option("--pulse").map_or(0, |s| s.parse::<i32>().expect("--pulse takes a whole number"));
    let ms = |t: u64| t * rate as u64 / 1000;

    let writes = trace::parse(&std::fs::read_to_string(&args[1]).expect("read trace")).expect("parse trace");
    let total = trace::trace_cycles(&writes, number("--tail", 50));
    let made = Instant::now();
    let capture = Capture::new(model, clock_hz, false, writes, total, 200);
    let mut engine = Engine::new(capture, rate, number("--grains", 32) as usize, number("--seed", 1) as u32);
    println!("the capture: {:.2} s, checkpoints and {} chips made in {:.1} ms", engine.capture().samples(rate) as f64 / rate as f64, number("--grains", 32), made.elapsed().as_secs_f64() * 1e3);
    engine.set_settings(Settings {
        frozen,
        scan: ONE / 4,
        length: ms(length) as u32,
        density: density * ONE,
        scatter: ms(scatter) as u32,
        pitch_cents: pitch * 100,
        detune_cents: detune,
        cutoff_cents: cutoff * 100,
        spread: 0.7,
        place,
        twin_cents: number("--twin", 0) as u32,
        attack: number("--attack", 50).min(100) as f32 / 100.0,
        jitter: 0.0,
        release: 1.0,
        burst: 0,
        strum: 0,
        damp: 0,
        seek_sound: false,
        voices: number("--voices", 3) as u8,
        pulse_offset,
        pulse_scatter: number("--pulse-scatter", 0) as u32,
        hold_pitch: args.iter().any(|a| a == "--hold"),
        bus,
        bounds: None,
        // About the level of one chip when the windows overlap this many deep.
        level: 1.0 / ((density as f32 * length as f32 / 1000.0).max(1.0)).sqrt_by_steps(),
    });
    engine.seek(ms(start));

    let seconds = number("--secs", 10);
    let blocks = seconds as usize * rate as usize / BLOCK;
    let (mut left, mut right) = ([0.0f32; BLOCK], [0.0f32; BLOCK]);
    let mut pcm = Vec::with_capacity(blocks * BLOCK * 4);
    let (mut longest, mut most, mut peak) = (0.0f64, 0usize, 0.0f32);
    let began = Instant::now();
    for _ in 0..blocks {
        let block = Instant::now();
        engine.process(&mut left, &mut right);
        longest = longest.max(block.elapsed().as_secs_f64());
        most = most.max(engine.grains().count());
        for (l, r) in left.iter().zip(&right) {
            peak = peak.max(l.abs()).max(r.abs());
            for s in [l, r] {
                pcm.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
            }
        }
    }
    let spent = began.elapsed().as_secs_f64();
    let block_s = BLOCK as f64 / rate as f64;
    println!("{name}: {} grains started, {} dropped, {most} at once at the most, peak {peak:.3}", engine.started(), engine.dropped());
    println!("{:.1} % of real time; the longest block of {BLOCK} samples took {:.0} us, {:.0} % of its own time", spent / (blocks as f64 * block_s) * 100.0, longest * 1e6, longest / block_s * 100.0);

    let mut file = std::io::BufWriter::new(std::fs::File::create(&args[2]).expect("create wav"));
    let header = |w: &mut dyn Write| -> std::io::Result<()> {
        w.write_all(b"RIFF")?;
        w.write_all(&(36 + pcm.len() as u32).to_le_bytes())?;
        w.write_all(b"WAVEfmt ")?;
        w.write_all(&16u32.to_le_bytes())?;
        w.write_all(&1u16.to_le_bytes())?;
        w.write_all(&2u16.to_le_bytes())?;
        w.write_all(&rate.to_le_bytes())?;
        w.write_all(&(rate * 4).to_le_bytes())?;
        w.write_all(&4u16.to_le_bytes())?;
        w.write_all(&16u16.to_le_bytes())?;
        w.write_all(b"data")?;
        w.write_all(&(pcm.len() as u32).to_le_bytes())
    };
    header(&mut file).and_then(|_| file.write_all(&pcm)).expect("write wav");
}

/// A square root for the example's level, by Newton's steps: this file sets a level and
/// makes no sound of its own, but it keeps to the crate's rule all the same.
trait SqrtBySteps {
    fn sqrt_by_steps(self) -> f32;
}

impl SqrtBySteps for f32 {
    fn sqrt_by_steps(self) -> f32 {
        let mut r = self.max(1.0);
        for _ in 0..24 {
            r = 0.5 * (r + self / r);
        }
        r
    }
}
