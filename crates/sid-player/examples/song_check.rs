//! The reconstruction check on one tune: extract its notes and instruments, play them
//! back, and report how far the result is from the tune itself, in registers
//! (`sid_player::recon`) and in sound.
//!
//! Usage: song_check <tune.sid> [--secs N] [--subsong N] [--wav DIR] [--plain] [--chords-on-notes]
//!
//! --chords-on-notes checks the song with the chords of its arpeggios kept on the notes
//! (`Song::with_chords_on_notes`): fewer instruments, and the figures must not move.
//!
//! --plain replays the instruments as version 0 of the patch format holds them, without
//! what the song's programs add (an envelope written under the gate, a cutoff that
//! moves with the note): the figure to compare with.
//!
//! The sound figure is the band distance of `specmetric` between the two register
//! streams rendered on the same chip model, with no alignment (both start at cycle 0).
//! For scale it prints the same distance between the tune on a 6581 and on an 8580.
//! These are not harness ratios and are never compared with them. A tune for two or
//! three SID chips gets a report for each chip, and the sound is all chips summed.
//!
//! --wav writes original.wav and replay.wav (8580) into DIR. They are derived from the
//! tune: never write them into this repository.

use sid_core::trace::render_clocked;
use sid_core::ChipModel;
use sid_player::recon;

fn fail(message: &str) -> ! {
    eprintln!("song_check: {message}");
    std::process::exit(1);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mut paths, mut secs, mut subsong, mut wav) = (Vec::new(), 60.0f64, 0u32, None);
    let (mut plain, mut on_notes) = (false, false);
    let mut i = 0;
    while i < args.len() {
        let value = |i: usize| args.get(i + 1).unwrap_or_else(|| fail(&format!("{} needs a value", args[i])));
        match args[i].as_str() {
            "--secs" => {
                secs = value(i).parse().unwrap_or_else(|_| fail("--secs takes a number of seconds"));
                i += 1;
            }
            "--subsong" => {
                subsong = value(i).parse().unwrap_or_else(|_| fail("--subsong takes a number, 0 for the first"));
                i += 1;
            }
            "--wav" => {
                wav = Some(value(i).clone());
                i += 1;
            }
            "--plain" => plain = true,
            "--chords-on-notes" => on_notes = true,
            other if other.starts_with("--") => fail(&format!("unknown option {other}")),
            other => paths.push(other.to_string()),
        }
        i += 1;
    }
    if paths.len() != 1 || !(secs > 0.0) {
        eprintln!("usage: song_check <tune.sid> [--secs N] [--subsong N] [--wav DIR] [--plain] [--chords-on-notes]");
        std::process::exit(2);
    }
    let bytes = sid_player::read_tune(&paths[0]).unwrap_or_else(|e| fail(&format!("{}: {e}", paths[0])));
    if sid_player::mus_host::split(&bytes).1.is_some() {
        eprintln!("song_check: {}", sid_player::mus_host::SIX_VOICES_NOTE);
    }
    let mut song = sid_player::extract::extract_song(&bytes, subsong, secs).unwrap_or_else(|e| fail(&e));
    if let Some(rate) = song.too_many_notes() {
        eprintln!("warning: {rate:.0} notes a second on a chip, more than {}: this tune is not played with notes and instruments, and what is written here says little about it", sid_player::song::NOTES_A_SECOND_MAX);
    }
    if plain {
        song.programs.clear();
    }
    if on_notes {
        song = song.with_chords_on_notes();
    }
    let originals = recon::original_chips(&bytes, subsong, song.duration_cycles).unwrap_or_else(|e| fail(&e));
    // Each chip's notes replayed on a chip of their own, as the tune has them.
    let parts: Vec<_> = (0..originals.len()).map(|chip| song.of_chip(chip as u8)).collect();
    let replays: Vec<_> = parts.iter().map(recon::replay).collect();

    // A part of the result that the agreement below does not show: an instrument for
    // every odd note raises it.
    let rare = song.note_counts().iter().filter(|&&notes| notes <= 2).count();
    println!("{} instruments, {rare} of them for one or two notes, {:.1} s", song.patches.len(), song.duration_cycles as f64 / song.clock_hz as f64);
    for (chip, part) in parts.iter().enumerate() {
        if parts.len() > 1 {
            println!("SID {}:", chip + 1);
        }
        println!("{}", recon::compare(part, &originals[chip], &replays[chip]));
    }

    // The harness's framing, read only: the numbers below are on no harness scale.
    let cfg = specmetric::Cfg::soasc();
    // On a chip of the song's own clock: an NTSC tune's registers are for the NTSC one.
    let sound = |model, chips: &[Vec<sid_core::trace::RegWrite>]| {
        let mut sum = vec![0.0f32; 0];
        for writes in chips {
            let one = render_clocked(model, writes, song.duration_cycles, cfg.rate, false, song.clock_hz);
            sum.resize(sum.len().max(one.len()), 0.0);
            sum.iter_mut().zip(&one).for_each(|(sum, sample)| *sum += sample * sid_player::chip_mix_gain(chips.len()));
        }
        sum
    };
    let (tune_8580, tune_6581, replay_8580) = (sound(ChipModel::Mos8580, &originals), sound(ChipModel::Mos6581, &originals), sound(ChipModel::Mos8580, &replays));
    let distance = cfg.band_log_distance(&replay_8580, &tune_8580);
    let scale = cfg.band_log_distance(&tune_6581, &tune_8580);
    println!("sound          {distance:5.2} dB from the tune (the tune on the other chip model: {scale:.2} dB)");

    if let Some(dir) = wav {
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| fail(&format!("{dir}: {e}")));
        for (name, samples) in [("original.wav", &tune_8580), ("replay.wav", &replay_8580)] {
            let path = std::path::Path::new(&dir).join(name);
            sid_core::trace::write_wav(&path, cfg.rate, samples).unwrap_or_else(|e| fail(&format!("{}: {e}", path.display())));
        }
        println!("wrote original.wav and replay.wav into {dir}");
    }
}
