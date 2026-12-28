//! The song export and its reconstruction check on whole tunes.
//!
//! Two of the original tunes in docs/tunes/ (Clean Room, Kite Circuit) are always checked. Tunes fetched by
//! scripts/fetch-soasc.sh are checked when they are there and skipped when not: they
//! are third-party music and never part of the repository, and neither is anything
//! this test makes from them (it writes no file).
//!
//! The floors below are a little under what was measured on 2026-12-14
//! (agent_docs/plan-song-export.md, "After the pitch table"). Raise them when the extraction improves;
//! a drop below one is a regression.

use sid_player::midi::{to_midi, Layout};
use sid_player::recon::{self, Report};
use sid_player::song::Song;
use std::path::PathBuf;

const SECONDS: f64 = 30.0;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// What holds for any song, whatever the tune.
fn well_formed(name: &str, song: &Song) {
    assert!(!song.notes.is_empty() && !song.patches.is_empty(), "{name}: empty");
    assert!(song.notes.windows(2).all(|pair| (pair[0].start_cycle, pair[0].voice) <= (pair[1].start_cycle, pair[1].voice)), "{name}: notes out of order");
    for note in &song.notes {
        assert!(note.voice < 3 && note.end_cycle >= note.start_cycle && note.end_cycle <= song.duration_cycles, "{name}: {note:?}");
        assert!(note.patch.is_none_or(|index| index < song.patches.len()), "{name}: {note:?}");
        // Up to 100 cents: the root is the nearest note of the tune's own scale, which
        // need not be the nearest at A = 440 Hz.
        assert!(note.root.is_none_or(|key| key < 128) && note.tuning_cents.abs() <= 100, "{name}: {note:?}");
        // A tied note starts where the note it is tied to ends.
        if note.tied {
            let before = song.notes.iter().rev().find(|other| other.voice == note.voice && other.start_cycle < note.start_cycle);
            assert!(before.is_some_and(|other| other.end_cycle == note.start_cycle), "{name}: {note:?}");
        }
    }
    // No two notes of one voice sound together.
    for voice in 0..3 {
        let on_voice: Vec<_> = song.notes.iter().filter(|note| note.voice == voice).collect();
        assert!(on_voice.windows(2).all(|pair| pair[0].end_cycle <= pair[1].start_cycle), "{name}: voice {voice} overlaps itself");
    }
    // Every instrument is used by a note.
    for index in 0..song.patches.len() {
        assert!(song.notes.iter().any(|note| note.patch == Some(index)), "{name}: patch {index} has no note");
    }
    // Both layouts are files whose chunks add up, with a track per instrument or voice.
    for (layout, tracks) in [(Layout::ByPatch, song.patches.len()), (Layout::ByVoice, 3)] {
        let midi = to_midi(song, layout);
        let extra = (layout == Layout::ByPatch && song.notes.iter().any(|note| note.patch.is_none() && note.root.is_some())) as usize;
        assert_eq!(midi.tracks.len(), tracks + extra, "{name}");
        assert_eq!(midi.left_out, song.notes.iter().filter(|note| note.root.is_none()).count(), "{name}");
        let bytes = &midi.bytes;
        assert_eq!(&bytes[0..4], b"MThd", "{name}");
        assert_eq!(u16::from_be_bytes([bytes[10], bytes[11]]) as usize, midi.tracks.len() + 1, "{name}");
        let (mut at, mut chunks) = (14, 0);
        while at < bytes.len() {
            assert_eq!(&bytes[at..at + 4], b"MTrk", "{name}");
            at += 8 + u32::from_be_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
            chunks += 1;
        }
        assert_eq!((at, chunks), (bytes.len(), midi.tracks.len() + 1), "{name}");
    }
}

fn checked(name: &str, bytes: &[u8]) -> (Song, Report) {
    let (song, report) = recon::check(bytes, 0, SECONDS).unwrap_or_else(|e| panic!("{name}: {e}"));
    well_formed(name, &song);
    println!(
        "{name:28} {:4} notes {:3} instr  gate {:5.1}  wave {:5.1}  pitch {:5.1} ({:6.1} c)  pulse {:4.1}  routing {:5.1}  mode {:5.1}  cutoff {:4.1}",
        report.notes,
        song.patches.len(),
        100.0 * report.gate.fraction(),
        100.0 * report.waveform.fraction(),
        100.0 * report.pitch.fraction(),
        report.pitch_median_cents,
        100.0 * report.pulse_error,
        100.0 * report.routing.fraction(),
        100.0 * report.filter_mode.fraction(),
        100.0 * report.cutoff_error,
    );
    (song, report)
}

#[test]
fn the_original_tunes_keep_their_measured_reconstruction() {
    // (file, notes in 30 s, floor for the share of pitched frames within 50 cents, floors
    // for the envelope under the gate and after it). Kite Circuit's drums get a new
    // envelope four calls into the note, which a patch cannot hold yet
    // (agent_docs/plan-sidpatch-v1.md): its floors are what it reached, 2026-12-22.
    for (file, notes, pitch_floor, envelope_floor, after_floor) in [("clean_room.sid", 429, 0.99, 0.995, 0.995), ("kite_circuit.sid", 323, 0.99, 0.995, 0.70)] {
        let bytes = std::fs::read(root().join("docs/tunes").join(file)).unwrap();
        let (song, report) = checked(file, &bytes);
        assert_eq!(song.notes.len(), notes, "{file}");
        assert_eq!(report.notes_played, report.notes, "{file}");
        assert!(report.gate.fraction() > 0.995, "{file}\n{report}");
        assert!(report.waveform.fraction() > 0.995, "{file}\n{report}");
        assert!(report.ring_sync.fraction() > 0.995, "{file}\n{report}");
        assert!(report.envelope.fraction() > envelope_floor, "{file}\n{report}");
        assert!(report.after_envelope.fraction() > after_floor, "{file}\n{report}");
        assert!(report.pitch.fraction() > pitch_floor, "{file}\n{report}");
        assert!(report.pulse_error < 0.05, "{file}\n{report}");
        assert!(report.routing.fraction() > 0.92, "{file}\n{report}");
        assert!(report.cutoff_error < 0.12, "{file}\n{report}");
        // The same bytes give the same song and the same report.
        let again = recon::check(&bytes, 0, SECONDS).unwrap();
        assert!(again.0 == song && again.1 == report, "{file}: not repeatable");
    }
}

/// A song's programs hold what its patches cannot: Kite Circuit's drums get a new
/// envelope four calls into the note, and its bass a cutoff that falls from every
/// note-on. Without them the replay is as far off as version 0 of the format left it.
#[test]
fn a_songs_programs_hold_the_envelope_and_cutoff_its_patches_cannot() {
    use sid_player::bank::Filter;
    let bytes = std::fs::read(root().join("docs/tunes/kite_circuit.sid")).unwrap();
    let (song, report) = checked("kite_circuit.sid", &bytes);
    assert_eq!(song.programs.len(), song.patches.len());
    let tables = song.programs.iter().filter(|program| !program.envelope.steps.is_empty()).count();
    let curves = song.programs.iter().filter(|program| matches!(program.filter, Some(Filter::Table { .. }))).count();
    assert!(tables >= 1 && curves >= 1, "{tables} envelope tables, {curves} cutoff curves");
    assert!(song.programs.iter().any(|program| program.envelope.steps.first().is_some_and(|&(at, _)| at == 4)), "the drums' envelope is written four calls in");

    let mut plain = song.clone();
    plain.programs.clear();
    let original = recon::original(&bytes, 0, song.duration_cycles).unwrap();
    let before = recon::compare(&plain, &original, &recon::replay(&plain));
    assert!(before.envelope.fraction() < 0.95 && report.envelope.fraction() > 0.995, "{before}\n{report}");
    assert!(report.cutoff_error < before.cutoff_error * 0.6, "{before}\n{report}");
    assert_eq!((before.gate, before.waveform, before.pitch), (report.gate, report.waveform, report.pitch));
    // And where a cutoff moves with the song, the instrument only routes its voice and
    // the song has the filter.
    assert!(song.programs.iter().any(|program| program.filter == Some(Filter::Routed)));
    assert!(song.filter.len() > 10 && song.filter.windows(2).all(|pair| pair[0].cycle <= pair[1].cycle));
}

/// A replay with another envelope is no replay of the tune, and the report says so:
/// with every attack at its slowest, nothing else in the report moves.
#[test]
fn a_replay_with_another_envelope_is_told_apart() {
    let bytes = std::fs::read(root().join("docs/tunes/clean_room.sid")).unwrap();
    let (song, report) = checked("clean_room.sid", &bytes);
    let mut slow = song.clone();
    // What is played is the song's programs.
    for program in &mut slow.programs {
        program.envelope.start.attack = 15;
    }
    let original = recon::original(&bytes, 0, song.duration_cycles).unwrap();
    let changed = recon::compare(&slow, &original, &recon::replay(&slow));
    assert!(report.envelope.fraction() > 0.995 && changed.envelope.fraction() < 0.05, "{report}\n{changed}");
    assert!(changed.envelope.of == report.envelope.of && changed.envelope.of > 1000);
    assert_eq!((changed.gate, changed.waveform, changed.pitch, changed.pulse_error), (report.gate, report.waveform, report.pitch, report.pulse_error));
}

#[test]
fn fetched_tunes_export_and_replay() {
    // HVSC paths under .soasc/SID: frame-called and timer-called players, a tune that
    // installs its own interrupt handler, filtered and unfiltered, four composers.
    const TUNES: [&str; 10] = [
        "MUSICIANS/H/Hubbard_Rob/Commando.sid",
        "MUSICIANS/H/Hubbard_Rob/Delta.sid",
        "MUSICIANS/H/Hubbard_Rob/Monty_on_the_Run.sid",
        "MUSICIANS/T/Tel_Jeroen/Cybernoid_II.sid",
        "MUSICIANS/T/Tel_Jeroen/Hawkeye.sid",
        "MUSICIANS/G/Galway_Martin/Comic_Bakery.sid",
        "MUSICIANS/G/Galway_Martin/Wizball.sid",
        "MUSICIANS/F/Follin_Tim/Bionic_Commando.sid",
        "MUSICIANS/H/Huelsbeck_Chris/Katakis.sid",
        "MUSICIANS/H/Huelsbeck_Chris/Great_Giana_Sisters.sid",
    ];
    let mut done = 0;
    for path in TUNES {
        let Ok(bytes) = std::fs::read(root().join(".soasc/SID").join(path)) else { continue };
        let name = path.rsplit('/').next().unwrap();
        let (_, report) = checked(name, &bytes);
        done += 1;
        // What every one of them reached when measured. Pulse width varies too much
        // between players to have a common floor yet.
        assert!(report.notes_played as f64 >= 0.98 * report.notes as f64, "{name}\n{report}");
        assert!(report.gate.fraction() > 0.99, "{name}\n{report}");
        assert!(report.waveform.fraction() > 0.99, "{name}\n{report}");
        // Comic Bakery writes the envelope again under a held gate (85.8 %); the rest
        // reach 100 %. After the gate there is no common floor: Monty on the Run 57.5 %.
        assert!(report.envelope.fraction() > 0.84, "{name}\n{report}");
        assert!(report.filter_mode.fraction() > 0.99, "{name}\n{report}");
        assert!(report.pitch.fraction() > 0.95, "{name}\n{report}");
        assert!(report.routing.fraction() > 0.90, "{name}\n{report}");
        assert!(report.cutoff_error < 0.15, "{name}\n{report}");
    }
    if done == 0 {
        eprintln!("skipped: no tune under .soasc/SID (run scripts/fetch-soasc.sh)");
    } else {
        println!("{done} of {} fetched tunes checked", TUNES.len());
    }
}
