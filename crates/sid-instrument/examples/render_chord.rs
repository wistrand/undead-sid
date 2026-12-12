//! Plays a scripted phrase through the instrument and prints the peak level per 100 ms.
//! With a path argument it also writes the audio as a 16-bit mono WAV.
//!
//!   cargo run --release -p sid-instrument --example render_chord -- [6581|8580] [out.wav]

use sid_instrument::{ChipModel, Instrument, Patch};
use std::io::Write;

const RATE: u32 = 48_000;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let model = if args.iter().any(|a| a == "8580") { ChipModel::Mos8580 } else { ChipModel::Mos6581 };
    let wav = args.iter().find(|a| a.ends_with(".wav"));

    let mut instrument = Instrument::new(model, RATE);
    let mut patch = Patch::default();
    let window = RATE as usize / 10;
    let mut audio = Vec::new();

    // (window index, what happens there)
    for step in 0..40 {
        let label = match step {
            2 => {
                instrument.note_on(60);
                "note on C4"
            }
            5 => {
                instrument.note_on(64);
                "note on E4"
            }
            8 => {
                instrument.note_on(67);
                "note on G4"
            }
            14 => {
                instrument.note_on(72);
                "note on C5 (steals C4)"
            }
            18 => {
                patch.low_pass = true;
                patch.cutoff = 600;
                patch.resonance = 10;
                instrument.set_patch(&patch);
                "low-pass on"
            }
            24 => {
                instrument.all_notes_off();
                "all notes off"
            }
            _ => "",
        };
        let mut block = vec![0.0f32; window];
        instrument.render(&mut block);
        let peak = block.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        let held: Vec<String> = (0..3).map(|i| instrument.held_note(i).map_or("--".into(), |n| n.to_string())).collect();
        println!("{:4} ms  peak {:.4}  voices [{}]  {}", step * 100, peak, held.join(" "), label);
        audio.extend_from_slice(&block);
    }

    if let Some(path) = wav {
        let data: Vec<u8> = audio.iter().flat_map(|s| ((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect();
        let mut file = std::fs::File::create(path).expect("create wav");
        let mut header = Vec::new();
        header.extend_from_slice(b"RIFF");
        header.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        header.extend_from_slice(b"WAVEfmt ");
        header.extend_from_slice(&16u32.to_le_bytes());
        header.extend_from_slice(&1u16.to_le_bytes()); // PCM
        header.extend_from_slice(&1u16.to_le_bytes()); // mono
        header.extend_from_slice(&RATE.to_le_bytes());
        header.extend_from_slice(&(RATE * 2).to_le_bytes());
        header.extend_from_slice(&2u16.to_le_bytes());
        header.extend_from_slice(&16u16.to_le_bytes());
        header.extend_from_slice(b"data");
        header.extend_from_slice(&(data.len() as u32).to_le_bytes());
        file.write_all(&header).and_then(|_| file.write_all(&data)).expect("write wav");
        println!("wrote {path}");
    }
}
