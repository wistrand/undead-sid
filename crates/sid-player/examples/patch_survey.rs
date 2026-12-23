//! What a patch cannot hold yet, counted over tunes: cutoff curves that start with the
//! note, envelopes written under the gate, and instruments that differ in their chord
//! only. The measurement behind agent_docs/plan-sidpatch-v1.md.
//!
//! Usage: patch_survey <tune.sid>... [--secs N]
//!
//! One line of counts a tune, tab-separated `key=value`, and nothing of the tune itself.
//! Registers are read half a call after each call since the note's gate: late enough
//! for the whole call's writes, early enough for none of the next.

use sid_core::trace::RegWrite;
use std::collections::HashMap;

/// How many notes an instrument needs before it is judged.
const ENOUGH: usize = 5;
/// The share of an instrument's notes that makes a movement the instrument's.
const MOST: f64 = 0.8;
/// The curve lengths looked at, in calls.
const LENGTHS: [usize; 3] = [4, 8, 16];

/// Every register's writes, for the value at any cycle.
struct Regs(Vec<Vec<(u64, u8)>>);

impl Regs {
    fn new(writes: &[RegWrite]) -> Regs {
        let mut regs = vec![Vec::new(); 32];
        for write in writes {
            regs[write.addr as usize & 31].push((write.cycle, write.val));
        }
        Regs(regs)
    }

    fn at(&self, reg: usize, cycle: u64) -> u8 {
        let list = &self.0[reg];
        match list.partition_point(|&(at, _)| at <= cycle) {
            0 => 0,
            index => list[index - 1].1,
        }
    }

    fn cutoff(&self, cycle: u64) -> i32 {
        ((self.at(0x16, cycle) as i32) << 3) | (self.at(0x15, cycle) & 7) as i32
    }
}

#[derive(Default)]
struct Tally {
    patches: [usize; 5],
    notes: [usize; 5],
}

fn main() {
    let mut secs = 60.0f64;
    let mut paths = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--secs" {
            secs = args.next().and_then(|value| value.parse().ok()).unwrap_or(secs);
        } else {
            paths.push(arg);
        }
    }
    for path in paths {
        let Ok(bytes) = std::fs::read(&path) else { continue };
        let Ok(song) = sid_player::extract::extract_song(&bytes, 0, secs) else {
            println!("error=1");
            continue;
        };
        let Ok(originals) = sid_player::recon::original_chips(&bytes, 0, song.duration_cycles) else { continue };
        let regs: Vec<Regs> = originals.iter().map(|writes| Regs::new(writes)).collect();
        let call = song.frame_cycles.max(1) as u64;

        // Filter: per instrument and length, how often each curve was played.
        let mut routed = vec![0usize; song.patches.len()];
        let mut curves: HashMap<(usize, usize), (HashMap<Vec<i32>, usize>, HashMap<Vec<i32>, usize>)> = HashMap::new();
        // Envelope: per instrument, its gated notes and what each changed.
        let mut gated = vec![0usize; song.patches.len()];
        let mut changes: HashMap<usize, HashMap<Vec<(usize, u16)>, usize>> = HashMap::new();
        let (mut notes_gated, mut notes_changed, mut changed_twice, mut tied, mut tied_new) = (0, 0, 0, 0, 0);
        let mut first_at = [0usize; 5];

        for note in &song.notes {
            let (Some(patch), Some(chip)) = (note.patch.filter(|&i| i < song.patches.len()), regs.get(note.chip as usize)) else { continue };
            let voice = note.voice as usize % 3;
            let at = |k: usize| note.start_cycle + k as u64 * call + call / 2;
            let calls = (note.end_cycle.saturating_sub(note.start_cycle) / call) as usize;
            let envelope = |cycle: u64| (chip.at(voice * 7 + 5, cycle) as u16) << 8 | chip.at(voice * 7 + 6, cycle) as u16;
            let gate = |cycle: u64| chip.at(voice * 7 + 4, cycle) & 1 == 1;

            if !note.tied && chip.at(0x17, at(0)) & (1 << voice) != 0 && chip.at(0x18, at(0)) & 0x70 != 0 {
                routed[patch] += 1;
                for length in LENGTHS {
                    if calls >= length {
                        let cutoffs: Vec<i32> = (0..length).map(|k| chip.cutoff(at(k))).collect();
                        let entry = curves.entry((patch, length)).or_default();
                        *entry.0.entry(cutoffs.iter().map(|value| value - cutoffs[0]).collect()).or_insert(0) += 1;
                        *entry.1.entry(cutoffs).or_insert(0) += 1;
                    }
                }
            }

            if note.tied {
                tied += 1;
                tied_new += (envelope(at(0)) != envelope(note.start_cycle.saturating_sub(call / 2))) as usize;
            }
            if calls >= 2 && gate(at(0)) {
                notes_gated += 1;
                gated[patch] += 1;
                let mut seen = Vec::new();
                let mut last = envelope(at(0));
                for k in 1..calls.min(256) {
                    if !gate(at(k)) {
                        break;
                    }
                    let now = envelope(at(k));
                    if now != last {
                        seen.push((k, now));
                        last = now;
                    }
                }
                if let Some(&(first, _)) = seen.first() {
                    notes_changed += 1;
                    changed_twice += (seen.len() > 1) as usize;
                    first_at[match first { 1 => 0, 2 => 1, 3..=4 => 2, 5..=8 => 3, _ => 4 }] += 1;
                    seen.truncate(4);
                    *changes.entry(patch).or_default().entry(seen).or_insert(0) += 1;
                }
            }
        }

        // 0 too few notes to say, 1 the cutoff stays, 2 one curve at the same values on most
        // notes (it starts again with the note), 3 one curve from wherever the cutoff was
        // (the instrument's, or a steady movement of the song's), 4 moves otherwise.
        let mut out = String::new();
        for length in LENGTHS {
            let mut tally = Tally::default();
            let mut longest_same = 0;
            for patch in (0..song.patches.len()).filter(|&patch| routed[patch] >= ENOUGH) {
                let class = match curves.get(&(patch, length)) {
                    None => 0,
                    Some((relative, absolute)) => {
                        let eligible: usize = relative.values().sum();
                        let top = |map: &HashMap<Vec<i32>, usize>| map.iter().max_by_key(|(_, &count)| count).map(|(curve, &count)| (curve.clone(), count)).unwrap();
                        let (rel, rel_count) = top(relative);
                        let (_, abs_count) = top(absolute);
                        let most = |count: usize| count as f64 >= MOST * eligible as f64;
                        let moves = |curve: &[i32]| curve.iter().any(|&value| value != curve[0]);
                        if eligible < ENOUGH {
                            0
                        } else if most(rel_count) && !moves(&rel) {
                            1
                        } else if most(abs_count) {
                            longest_same = longest_same.max(length);
                            2
                        } else if most(rel_count) {
                            3
                        } else {
                            4
                        }
                    }
                };
                tally.patches[class] += 1;
                tally.notes[class] += routed[patch];
            }
            out.push_str(&format!("\tf{length}p={:?}\tf{length}n={:?}", tally.patches, tally.notes));
            let _ = longest_same;
        }
        // Instruments whose notes mostly change the envelope the same way under the gate.
        let (mut env_patches, mut env_notes, mut env_other) = (0, 0, 0);
        for (patch, kinds) in &changes {
            if gated[*patch] < ENOUGH {
                continue;
            }
            let top = kinds.values().copied().max().unwrap_or(0);
            let all: usize = kinds.values().sum();
            if top as f64 >= MOST * gated[*patch] as f64 {
                env_patches += 1;
                env_notes += gated[*patch];
            } else if all as f64 >= 0.2 * gated[*patch] as f64 {
                env_other += 1;
            }
        }
        let filtered = routed.iter().filter(|&&count| count > 0).count();
        let chords = song.with_chords_as_notes().patches.len();
        println!(
            "notes={}\tpatches={}\tchips={}\tno_chord={chords}\tfiltered={filtered}\trouted_notes={}{out}\tgated={notes_gated}\tchanged={notes_changed}\ttwice={changed_twice}\tfirst={first_at:?}\tenv_patches={env_patches}\tenv_notes={env_notes}\tenv_other={env_other}\tjudged={}\ttied={tied}\ttied_new={tied_new}",
            song.notes.len(),
            song.patches.len(),
            song.chips,
            routed.iter().sum::<usize>(),
            gated.iter().filter(|&&count| count >= ENOUGH).count(),
        );
    }
}
