//! The test vectors of .sidsong version 1 (docs/sidsong.md, "Test vectors"), in
//! tests/sidsong/: what the reference player leaves in the registers of a song. Every
//! song in them is written by hand; none is from a tune.
//!
//! The expected results are files too, so that another player can be held to them. Run
//! with SIDSONG_WRITE_VECTORS=1 to write them again from this player, after a change of
//! the rules, and read the difference before keeping it.
//!
//! Each vector is also written as a `.sid` file, which is held to the same registers
//! where it is written (sid_player::songsid).

use sid_player::json::{self, Value};
use sid_player::sidsong::SidSong;
use sid_player::songplay::SongPlayer;
use std::path::{Path, PathBuf};

fn vectors() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/sidsong/vectors");
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir).expect("the directory").map(|entry| entry.unwrap().path()).filter(|path| path.extension().is_some_and(|e| e == "json")).collect();
    found.sort();
    found
}

fn song(vector: &Value, name: &str) -> SidSong {
    let song = SidSong::from_json(vector.get("song").expect("a song")).unwrap_or_else(|e| panic!("{name}: {e}"));
    for slot in &song.bank.patches {
        assert!(slot.patch.is_ok() && slot.id.is_some(), "{name}: patch {} is not read: {:?}", slot.name, slot.patch.as_ref().err());
    }
    song
}

/// A line a call: each chip's 25 registers after it, and each voice whose gate was
/// cleared and set in it.
fn play(song: &SidSong, calls: i64) -> String {
    let mut player = SongPlayer::new(song);
    let mut out = String::new();
    for _ in 0..calls {
        let before: Vec<[u8; 25]> = (0..song.chips as usize).map(|chip| *player.registers(chip)).collect();
        if !player.call() {
            break;
        }
        let mut struck = String::new();
        for (chip, before) in before.iter().enumerate() {
            if chip > 0 {
                out.push(' ');
            }
            out.extend(player.registers(chip).iter().map(|byte| format!("{byte:02X}")));
            let writes = player.take_writes(chip);
            for voice in 0..3 {
                // The gate as each write of the control register leaves it, from what
                // it was: up, then down, then up.
                let mut gates = vec![before[voice * 7 + 4] & 1];
                gates.extend(writes.iter().filter(|w| w.0 as usize == voice * 7 + 4).map(|w| w.1 & 1));
                gates.dedup();
                assert!(gates.len() <= 3, "a gate moved {} times in a call", gates.len() - 1);
                if gates == [1, 0, 1] {
                    struck.push_str(&format!(" {chip}.{voice}"));
                }
            }
        }
        if !struck.is_empty() {
            out.push_str(" gate");
            out.push_str(&struck);
        }
        out.push('\n');
    }
    out
}

#[test]
fn the_reference_player_leaves_the_registers_of_every_vector() {
    let vectors = vectors();
    assert!(vectors.len() >= 24, "{} vectors", vectors.len());
    for path in vectors {
        let name = path.file_stem().unwrap().to_string_lossy().to_string();
        let vector = json::parse(&std::fs::read_to_string(&path).unwrap()).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(vector.get("rule").and_then(Value::as_str).is_some_and(|rule| !rule.is_empty()), "{name} names no rule");
        let song = song(&vector, &name);
        let found = play(&song, vector.get("calls").and_then(Value::as_i64).expect("calls"));
        let expected = path.with_extension("registers");
        if std::env::var_os("SIDSONG_WRITE_VECTORS").is_some() {
            std::fs::write(&expected, &found).unwrap();
        }
        let wanted = std::fs::read_to_string(&expected).unwrap_or_else(|e| panic!("{name}: {e}"));
        for (call, (found, wanted)) in found.lines().zip(wanted.lines()).enumerate() {
            assert_eq!(found, wanted, "{name}: the registers after call {call}");
        }
        assert_eq!(found.lines().count(), wanted.lines().count(), "{name}: the calls");
    }
}

/// A song read, written and read again plays the same registers, a song with plays the
/// same as with them written out, and so does the
/// `.sid` file written of it: the writer holds the file to the reference player.
#[test]
fn every_vector_is_written_as_a_song_and_as_a_sid_file() {
    for path in vectors() {
        let name = path.file_stem().unwrap().to_string_lossy().to_string();
        let vector = json::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let song = song(&vector, &name);
        let calls = vector.get("calls").and_then(Value::as_i64).unwrap();
        let again = SidSong::parse(&song.to_json().unwrap_or_else(|e| panic!("{name}: {e}"))).unwrap();
        assert_eq!(play(&again, calls), play(&song, calls), "{name}: written and read again");
        assert!(again.patterns == song.patterns && again.plays == song.plays, "{name}: the patterns and the plays, written and read again");
        let written = sid_player::songsid::write(&song).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(written.back.is_some(), song.loop_at.is_some(), "{name}");
        // A song with plays is the song they write out: the same registers, the same file.
        if !song.plays.is_empty() {
            let flat = song.written_out();
            assert!(flat.plays.is_empty() && flat.notes.len() > song.notes.len(), "{name}");
            assert_eq!(play(&flat, calls), play(&song, calls), "{name}: written out");
            assert!(sid_player::songsid::write(&flat).unwrap().bytes == written.bytes, "{name}: the file of the song written out");
        }
    }
}
