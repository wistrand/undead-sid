//! sid2wav: a .sid file in, a WAV out. Our 6502 runs the tune's own code, our chip
//! model renders the register writes it makes; no external emulator, no audio device,
//! no other crate. The standalone form of the psid_trace|render_trace pair.
//!
//! Usage: sid2wav <tune.sid> <out.wav> [options]
//!   --secs N        seconds to play (default 60)
//!   --subsong N     song to play, 0-based (default 0, or the tune's preferred song)
//!   --rate HZ       sample rate, 8000 to 192000 (default 48000)
//!   --model 6581|8580   chip revision (default 8580)
//!   --clock pal|ntsc    the machine (default: what the file's header names)
//!   --tail FRAMES   extra frames rendered after the last write, for release tails (default 50)
//!   --raw           skip the C64 board output path (AC coupling + treble rolloff),
//!                   which is ON by default here because the goal is something to listen to
//!   --hiss          add the chip's noise floor at its measured level
//!   --gain X        scale before writing (default 1.0; a peak over full scale is
//!                   normalized to 0.9 either way, since the WAV clamp is not the chip)

use sid_core::analog::OutputPath;
use sid_core::{trace, ChipModel};
use sid_player::Tune;
use std::path::Path;
use std::process::exit;

const USAGE: &str = "usage: sid2wav <tune.sid> <out.wav> [--secs N] [--subsong N] [--rate HZ] \
                     [--model 6581|8580] [--clock pal|ntsc] [--tail FRAMES] [--raw] [--gain X] [--hiss]";

struct Args {
    tune: String,
    out: String,
    secs: f64,
    subsong: Option<u32>,
    rate: u32,
    model: ChipModel,
    video: Option<sid_player::Video>,
    tail: u64,
    c64: bool,
    gain: f32,
    hiss: bool,
}

fn parse_args() -> Result<Args, String> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.is_empty() || argv.iter().any(|a| a == "-h" || a == "--help") {
        println!("{USAGE}");
        exit(if argv.is_empty() { 2 } else { 0 });
    }
    let mut positional = Vec::new();
    let mut a = Args {
        tune: String::new(),
        out: String::new(),
        secs: 60.0,
        subsong: None,
        rate: 48_000,
        model: ChipModel::Mos8580,
        video: None,
        tail: 50,
        c64: true,
        gain: 1.0,
        hiss: false,
    };
    let mut it = argv.iter();
    while let Some(arg) = it.next() {
        let mut val = |name: &str| -> Result<String, String> {
            it.next().cloned().ok_or_else(|| format!("{name} needs a value"))
        };
        match arg.as_str() {
            "--secs" => a.secs = val("--secs")?.parse().map_err(|e| format!("--secs: {e}"))?,
            "--subsong" => a.subsong = Some(val("--subsong")?.parse().map_err(|e| format!("--subsong: {e}"))?),
            "--rate" => a.rate = val("--rate")?.parse().map_err(|e| format!("--rate: {e}"))?,
            "--tail" => a.tail = val("--tail")?.parse().map_err(|e| format!("--tail: {e}"))?,
            "--gain" => a.gain = val("--gain")?.parse().map_err(|e| format!("--gain: {e}"))?,
            "--model" => {
                a.model = match val("--model")?.as_str() {
                    "6581" => ChipModel::Mos6581,
                    "8580" => ChipModel::Mos8580,
                    other => return Err(format!("unknown --model {other} (6581|8580)")),
                }
            }
            "--clock" => {
                a.video = Some(match val("--clock")?.as_str() {
                    "pal" => sid_player::Video::Pal,
                    "ntsc" => sid_player::Video::Ntsc,
                    other => return Err(format!("unknown --clock {other} (pal|ntsc)")),
                })
            }
            "--raw" => a.c64 = false,
            // The chip model's optional noise floor, at the level measured from the real captures.
            "--hiss" => a.hiss = true,
            other if other.starts_with("--") => return Err(format!("unknown option {other}")),
            _ => positional.push(arg.clone()),
        }
    }
    if positional.len() != 2 {
        return Err(USAGE.into());
    }
    if !(a.secs > 0.0) {
        return Err("--secs must be positive".into());
    }
    if !(8000..=192_000).contains(&a.rate) {
        return Err(format!("--rate {} is out of range (8000 to 192000)", a.rate));
    }
    // The sizes in a WAV header are 32-bit.
    let secs = a.secs + a.tail as f64 * sid_player::PAL_FRAME_CYCLES as f64 / sid_core::PAL_CLOCK_HZ as f64;
    if !(secs * a.rate as f64 * 2.0 < (u32::MAX - 1_000_000) as f64) {
        return Err("--secs and --tail together are too long for a WAV file".into());
    }
    a.tune = positional.remove(0);
    a.out = positional.remove(0);
    Ok(a)
}

fn main() {
    let a = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("sid2wav: {e}");
            exit(2);
        }
    };
    if let Err(e) = run(&a) {
        eprintln!("sid2wav: {e}");
        exit(1);
    }
}

fn run(a: &Args) -> Result<(), String> {
    let bytes = sid_player::read_tune(&a.tune).map_err(|e| format!("read {}: {e}", a.tune))?;
    // Default to the tune's own preferred song (the header is 1-based there), so a
    // multi-song file plays what its author picked rather than always song 0.
    let head = sid_player::Tune::header_of(&bytes)?;
    let subsong = a.subsong.unwrap_or(head.start_song.saturating_sub(1));
    let video = a.video.unwrap_or(head.video);
    let clock = video.clock_hz();
    let mut player = Tune::load_as(&bytes, subsong, video)?;
    eprintln!(
        "{} / {} / {} -- song {} of {}, {} Hz play rate, {}",
        player.header().name,
        player.header().author,
        player.header().released,
        subsong,
        player.header().songs,
        (clock as u64 + player.frame_cycles().max(1) / 2) / player.frame_cycles().max(1),
        video.name()
    );
    if head.mus {
        if head.sids > 1 {
            eprintln!("{}", sid_player::mus_host::SIX_VOICES_NOTE);
        }
        match sid_player::mus_host::length_cycles(&bytes) {
            Ok(Some(cycles)) => eprintln!("the song ends after {:.1} s", cycles as f64 / clock as f64),
            Ok(None) => eprintln!("the song has no end within four hours"),
            Err(e) => eprintln!("the song stops before its end: {e}"),
        }
    }

    let target = (a.secs * clock as f64).round() as u64;
    let mut writes = Vec::new();
    // A tune for two or three SID chips: the others' writes, a list for each.
    let mut extra: Vec<Vec<trace::RegWrite>> = vec![Vec::new(); head.extra_sids.len()];
    let mut frames = 0u64;
    let mut faulted = false;
    // Loop on machine time, not a frame count: CIA-timed songs retune their rate live.
    while player.machine_time() < target {
        match player.play_frame() {
            Ok(w) => {
                writes.extend(w);
                for (chip, w) in player.take_extra_writes() {
                    extra[chip as usize - 1].push(w);
                }
                frames += 1;
            }
            // A player that runs away or faults still yields the audio up to that point.
            Err(e) => {
                eprintln!("sid2wav: stopped after {frames} frames: {e}");
                faulted = true;
                break;
            }
        }
    }
    if writes.is_empty() {
        return Err("the tune made no SID writes (wrong subsong, or a tune this PSID subset cannot host)".into());
    }

    // At least the requested length, unless the player faulted: a tune may set a sustained
    // sound once and never write again, and it is still sounding.
    let frame = video.frame_cycles();
    let mut cycles = (writes.last().map_or(0, |w| w.cycle) / frame + 1 + a.tail) * frame;
    if !faulted {
        cycles = cycles.max(target);
    }
    let mut samples = trace::render_clocked(a.model, &writes, cycles, a.rate, a.hiss, clock);
    if !extra.is_empty() {
        eprintln!("{} SID chips, summed to one channel", 1 + extra.len());
        let gain = sid_player::chip_mix_gain(1 + extra.len());
        for writes in &extra {
            let other = trace::render_clocked(a.model, writes, cycles, a.rate, a.hiss, clock);
            for (sum, sample) in samples.iter_mut().zip(&other) {
                *sum += *sample;
            }
        }
        for sum in &mut samples {
            *sum *= gain;
        }
    }
    if a.c64 {
        OutputPath::c64(a.rate as f64).process_buf(&mut samples);
    }
    if a.gain != 1.0 {
        for s in &mut samples {
            *s *= a.gain;
        }
    }
    // The resonant filter can push past full scale; the WAV writer's hard clamp is NOT
    // the chip, so scale instead of clipping.
    let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    if peak > 1.0 {
        let scale = 0.9 / peak;
        for s in &mut samples {
            *s *= scale;
        }
        eprintln!("normalized by {scale:.3} (raw peak {peak:.3})");
    }
    trace::write_wav(Path::new(&a.out), a.rate, &samples).map_err(|e| format!("write {}: {e}", a.out))?;
    eprintln!(
        "{}: {} frames, {} writes, {:.2}s, {} samples at {} Hz, peak {:.3} (pre-normalization)",
        a.out,
        frames,
        writes.len(),
        samples.len() as f64 / a.rate as f64,
        samples.len(),
        a.rate,
        peak
    );
    Ok(())
}
