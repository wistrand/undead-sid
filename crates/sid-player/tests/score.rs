//! The extracted song against the score it was written from.
//!
//! The register check (`recon`, tests/song_real.rs) asks whether notes and instruments
//! play back what the tune played. It cannot tell one instrument from ten that each play
//! a tenth of its notes, and rewards the ten. Here the truth is known: the original
//! tunes in docs/tunes/ are written by examples that keep their notes.
//!
//! The limits are what was measured (agent_docs/plan-song-export.md, "Against the
//! score"). Tighten them when the extraction improves; never loosen one to merge more.

use sid_player::extract::extract_song;
use sid_player::song::Song;
use sid_player::PAL_FRAME_CYCLES;
use std::collections::{BTreeMap, BTreeSet};

#[allow(dead_code)]
#[path = "../examples/compose.rs"]
mod compose;
#[allow(dead_code)]
#[path = "../examples/kite_circuit.rs"]
mod kite_circuit;
#[allow(dead_code)]
#[path = "../examples/neon_drift.rs"]
mod neon_drift;

/// Voice, first frame, frames gated, MIDI note, instrument.
type Written = (u8, u32, u32, Option<u8>, String);

#[derive(Debug)]
struct Outcome {
    written: usize,
    /// Written notes with an extracted one that starts within a frame of them.
    found: usize,
    /// Extracted notes that nothing was written for.
    extra: usize,
    /// Of the found notes that have a key, those with the right one.
    keyed: usize,
    key: usize,
    /// Found notes that end within a frame of where they were written to.
    length: usize,
    /// Instruments written, instruments extracted, and those of them that play one or two notes.
    instruments: usize,
    patches: usize,
    rare: usize,
    /// Found notes whose extracted instrument is mostly the one they were written for.
    /// Merging instruments that are not the same lowers it.
    pure: usize,
}

/// One pass of a tune, as extracted.
fn one_pass(bytes: &[u8], frames: u32) -> Song {
    // Half a frame short of the pass, so that the first notes of the next are not read.
    let secs = (frames as f64 - 0.5) * PAL_FRAME_CYCLES as f64 / sid_core::PAL_CLOCK_HZ as f64;
    extract_song(bytes, 0, secs).unwrap()
}

fn compare(name: &str, bytes: &[u8], (written, frames): (Vec<Written>, u32)) -> Outcome {
    let song = one_pass(bytes, frames);
    // A gate is set and cleared somewhere inside a frame.
    let within = |cycle: u64| (cycle / PAL_FRAME_CYCLES) as u32;
    let mut taken = vec![false; song.notes.len()];
    let mut pairs = Vec::new();
    for note in &written {
        let near = |index: &usize| {
            let heard = &song.notes[*index];
            !taken[*index] && heard.voice == note.0 && within(heard.start_cycle).abs_diff(note.1) <= 1
        };
        if let Some(index) = (0..song.notes.len()).filter(near).min_by_key(|&i| within(song.notes[i].start_cycle).abs_diff(note.1)) {
            taken[index] = true;
            pairs.push((note, &song.notes[index]));
        }
    }

    // What each extracted instrument was written as.
    let mut played: BTreeMap<usize, BTreeMap<&str, usize>> = BTreeMap::new();
    for (note, heard) in &pairs {
        if let Some(patch) = heard.patch {
            *played.entry(patch).or_default().entry(&note.4).or_default() += 1;
        }
    }
    let uses = song.note_counts();
    let mut names: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for (patch, of) in &played {
        for (instrument, count) in of {
            names.entry(instrument).or_default().push(format!("{}x{count}", song.patches[*patch].name));
        }
    }
    println!("{name}:");
    for (instrument, patches) in &names {
        println!("  {instrument:14} {:2}: {}", patches.len(), patches.join(" "));
    }
    let wrong: BTreeSet<String> = pairs.iter().filter(|(note, heard)| note.3.is_some() && heard.root != note.3).map(|(note, heard)| format!("{} {:?}->{:?}", note.4, note.3.unwrap(), heard.root)).collect();
    println!("  wrong keys: {wrong:?}");

    Outcome {
        written: written.len(),
        found: pairs.len(),
        extra: taken.iter().filter(|&&taken| !taken).count(),
        keyed: pairs.iter().filter(|(note, _)| note.3.is_some()).count(),
        key: pairs.iter().filter(|(note, heard)| note.3.is_some() && heard.root == note.3).count(),
        length: pairs.iter().filter(|(note, heard)| within(heard.end_cycle).abs_diff(note.1 + note.2) <= 1).count(),
        instruments: written.iter().map(|note| &note.4).collect::<BTreeSet<_>>().len(),
        patches: song.patches.len(),
        rare: uses.iter().filter(|&&count| count <= 2).count(),
        pure: played.values().map(|of| of.values().max().copied().unwrap_or(0)).sum(),
    }
}

fn published(file: &str) -> Vec<u8> {
    std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/tunes").join(file)).unwrap()
}

fn every_note_is_found(outcome: &Outcome) {
    assert_eq!((outcome.found, outcome.extra, outcome.length), (outcome.written, 0, outcome.written), "{outcome:?}");
}

#[test]
fn clean_room_against_its_score() {
    let bytes = compose::tune();
    assert!(bytes == published("clean_room.sid"), "docs/tunes/clean_room.sid is not what the example writes");
    let outcome = compare("clean_room", &bytes, compose::score());
    println!("{outcome:?}");
    every_note_is_found(&outcome);
    assert_eq!((outcome.instruments, outcome.pure), (8, outcome.found), "{outcome:?}");
    // The saw lead starts every note with a frame an octave up: not the note's key.
    assert_eq!((outcome.key, outcome.keyed), (885, 885), "{outcome:?}");
    assert!(outcome.patches <= 9 && outcome.rare == 0, "{outcome:?}");
}

#[test]
fn kite_circuit_against_its_score() {
    let bytes = kite_circuit::tune();
    assert!(bytes == published("kite_circuit.sid"), "docs/tunes/kite_circuit.sid is not what the example writes");
    let outcome = compare("kite_circuit", &bytes, kite_circuit::score());
    println!("{outcome:?}");
    every_note_is_found(&outcome);
    assert!(outcome.instruments == 16 && outcome.pure >= 1001, "{outcome:?}");
    assert_eq!((outcome.key, outcome.keyed), (853, 853), "{outcome:?}");
    assert!(outcome.patches <= 63 && outcome.rare <= 12, "{outcome:?}");
}

#[test]
fn neon_drift_against_its_score() {
    let bytes = neon_drift::tune();
    assert!(bytes == published("neon_drift.sid"), "docs/tunes/neon_drift.sid is not what the example writes");
    let outcome = compare("neon_drift", &bytes, neon_drift::score());
    println!("{outcome:?}");
    every_note_is_found(&outcome);
    assert!(outcome.instruments == 18 && outcome.pure >= 1357, "{outcome:?}");
    assert_eq!((outcome.key, outcome.keyed), (996, 996), "{outcome:?}");
    assert!(outcome.patches <= 29 && outcome.rare <= 7, "{outcome:?}");
}

#[test]
fn clean_room_chords_as_notes() {
    let (written, frames) = compose::score();
    let song = one_pass(&compose::tune(), frames);
    let chords = song.with_chords_as_notes();
    let mut expected = Vec::new();
    for (voice, start, _, key, instrument) in &written {
        let pitches: &[u8] = match instrument.as_str() {
            "arp minor" => &[0, 3, 7],
            "arp major" => &[0, 4, 7],
            "arp inverted" => &[0, 5, 9],
            _ => continue,
        };
        expected.extend(pitches.iter().map(|pitch| (*voice, *start, key.unwrap() + pitch)));
    }
    let sounds: BTreeSet<usize> = (0..chords.patches.len()).filter(|&i| chords.patches[i].name.starts_with("chord")).collect();
    let heard: Vec<_> = chords.notes.iter().filter(|note| note.patch.is_some_and(|patch| sounds.contains(&patch))).collect();
    assert_eq!(heard.len(), expected.len());
    for (note, (voice, start, key)) in heard.iter().zip(&expected) {
        assert_eq!((note.voice, note.root), (*voice, Some(*key)));
        assert!(((note.start_cycle / PAL_FRAME_CYCLES) as u32).abs_diff(*start) <= 1, "{note:?}");
    }
    // The three arpeggio instruments are one; nothing else moved.
    assert_eq!((sounds.len(), chords.patches.len()), (1, song.patches.len() - 2));
    assert_eq!(chords.notes.len(), song.notes.len() + expected.len() / 3 * 2);
}
