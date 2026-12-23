//! The test vectors of .sidpatch version 1 (docs/sidpatch.md, "Test vectors"), in
//! tests/sidpatch/: what the reference player leaves in the registers, and what a reader
//! makes of files that are wrong. Every patch in them is written by hand; none is from
//! a tune.
//!
//! The expected results are files too, so that another player can be held to them. Run
//! with SIDPATCH_WRITE_VECTORS=1 to write them again from this player, after a change
//! of the rules, and read the difference before keeping it.

use sid_player::bank::{Bank, Clock};
use sid_player::json::{self, Value};
use sid_player::play::Player;
use std::path::{Path, PathBuf};

fn dir(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/sidpatch").join(name)
}

/// The files of a directory with this ending, by name.
fn files(of: &str, ending: &str) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir(of)).expect("the directory").map(|entry| entry.unwrap().path()).filter(|path| path.extension().is_some_and(|e| e == ending)).collect();
    found.sort();
    found
}

fn writing() -> bool {
    std::env::var_os("SIDPATCH_WRITE_VECTORS").is_some()
}

/// The registers after each call of a vector, a line of 50 hex digits a call.
///
/// A call of a vector: every voice that has no note-on in it is called, voice 0 first;
/// then its events happen in the order of the file.
fn play(vector: &Value, name: &str) -> String {
    let int = |value: &Value, key: &str| value.get(key).and_then(Value::as_i64).unwrap_or_else(|| panic!("{name}: {key}"));
    let chip = match vector.get("chip").and_then(Value::as_str) {
        Some("pal") => Clock::Pal,
        Some("ntsc") => Clock::Ntsc,
        other => panic!("{name}: chip {other:?}"),
    };
    let bank = Bank::from_json(vector.get("bank").expect("a bank")).unwrap_or_else(|e| panic!("{name}: {e}"));
    for slot in &bank.patches {
        assert!(slot.patch.is_ok() && slot.id.is_some(), "{name}: patch {} is not read: {:?}", slot.name, slot.patch.as_ref().err());
    }
    let events = vector.get("events").and_then(Value::as_array).expect("events");
    let mut player = Player::new(chip);
    let mut out = String::new();
    for call in 0..int(vector, "calls") {
        let now: Vec<&Value> = events.iter().filter(|event| int(event, "call") == call).collect();
        let starts = |voice: usize| now.iter().any(|event| event.get("on").is_some() && int(event, "voice") == voice as i64);
        for voice in (0..3).filter(|&voice| !starts(voice)) {
            player.call(voice);
        }
        for event in now {
            if let Some(poke) = event.get("poke").and_then(Value::as_array) {
                player.poke(poke[0].as_i64().unwrap() as u8, poke[1].as_i64().unwrap() as u8);
            } else if let Some(id) = event.get("on").and_then(Value::as_str) {
                let slot = bank.find(id).unwrap_or_else(|| panic!("{name}: no patch {id}"));
                let patch = slot.patch.as_ref().unwrap();
                let chord = event.get("chord").and_then(Value::as_i64).unwrap_or(0) as usize;
                player.note_on_chord(int(event, "voice") as usize, int(event, "note") as u8, patch, bank.clock_of(patch), chord);
            } else if event.get("off").is_some() {
                player.note_off(int(event, "voice") as usize);
            } else {
                panic!("{name}: an event that is neither poke, on nor off");
            }
        }
        out.extend(player.registers().iter().map(|byte| format!("{byte:02X}")));
        out.push('\n');
    }
    out
}

#[test]
fn the_reference_player_leaves_the_registers_of_every_vector() {
    let vectors = files("vectors", "json");
    assert!(vectors.len() >= 10, "{} vectors", vectors.len());
    for path in vectors {
        let name = path.file_stem().unwrap().to_string_lossy().to_string();
        let vector = json::parse(&std::fs::read_to_string(&path).unwrap()).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(vector.get("rule").and_then(Value::as_str).is_some_and(|rule| !rule.is_empty()), "{name} names no rule");
        let found = play(&vector, &name);
        let expected = path.with_extension("registers");
        if writing() {
            std::fs::write(&expected, &found).unwrap();
        }
        let wanted = std::fs::read_to_string(&expected).unwrap_or_else(|e| panic!("{name}: {e}"));
        for (call, (found, wanted)) in found.lines().zip(wanted.lines()).enumerate() {
            assert_eq!(found, wanted, "{name}: the registers after call {call}");
        }
        assert_eq!(found.lines().count(), wanted.lines().count(), "{name}: calls");
    }
}

/// What a reader makes of a file: "error", or a line a patch with its id ("-" for one
/// no song can name), "ok" or "placeholder", and its name.
fn read(bytes: &[u8]) -> String {
    let bank = match json::parse_bytes(bytes).map_err(|e| e.to_string()).and_then(|value| Bank::from_json(&value)) {
        Ok(bank) => bank,
        Err(_) => return "error\n".to_string(),
    };
    bank.patches.iter().map(|slot| format!("{} {} {}\n", slot.id.as_deref().unwrap_or("-"), if slot.patch.is_ok() { "ok" } else { "placeholder" }, slot.name)).collect()
}

#[test]
fn a_reader_makes_this_of_every_file_that_is_wrong() {
    let wrong = files("invalid", "json");
    assert!(wrong.len() >= 15, "{} files", wrong.len());
    for path in wrong {
        let name = path.file_stem().unwrap().to_string_lossy().to_string();
        let found = read(&std::fs::read(&path).unwrap());
        let expected = path.with_extension("expect");
        let text = std::fs::read_to_string(&expected).unwrap_or_else(|e| panic!("{name}: {e}"));
        let (rule, wanted) = text.split_once('\n').unwrap_or((&text, ""));
        assert!(rule.starts_with("rule: ") && rule.len() > 10, "{name} names no rule");
        if writing() {
            std::fs::write(&expected, format!("{rule}\n{found}")).unwrap();
            continue;
        }
        assert_eq!(found, wanted, "{name}");
    }
}
