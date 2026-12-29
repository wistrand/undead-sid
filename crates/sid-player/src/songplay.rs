//! A song played call by call: "Playing a song" in docs/sidsong.md, rule for rule. The
//! reference for that part of the spec: a [SidSong] to the registers of each of its
//! chips after every call. What a patch does in a call is [crate::play::Player]'s.

use crate::bank::{Clock, Filter, Patch};
use crate::play::{self, Player};
use crate::sidsong::{FilterMove, Note, SidSong, Tie};
use std::borrow::Cow;
use std::sync::Arc;
use sid_core::RegWrite;

struct Chip {
    player: Player,
    /// The note each voice holds and the call its note-off is due in.
    holding: [Option<(usize, u64)>; 3],
    /// The filter is the song's, not the notes'.
    songs_filter: bool,
    /// The last filter move so far, and the call it was made in.
    filter: Option<(FilterMove, u64)>,
    volume: u8,
    /// The voices a note of the song began on in the last call.
    began: [bool; 3],
}

/// What the calls so far still bear on those to come ([SongPlayer::state]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State(Vec<(play::State, [Option<u64>; 3], bool, Option<(u16, Option<(u16, u32, u64)>, u8, u8)>, u8)>);

pub struct SongPlayer<'a> {
    song: &'a SidSong,
    /// The notes that are played: the song's own and what its plays write out.
    notes: Cow<'a, [Note]>,
    chips: Vec<Chip>,
    /// Each slot of the bank as it is played, and the clock its values are for.
    patches: Vec<(Arc<Patch>, Clock)>,
    /// For each note: its patch's slot, if it is played at all.
    played: Vec<Option<usize>>,
    /// For each note: the next note of its voice has a tie, so it gets no note-off.
    tied_on: Vec<bool>,
    /// Calls made.
    call: u64,
    /// The next note, filter move and volume move of this round.
    next: [usize; 3],
}

impl<'a> SongPlayer<'a> {
    pub fn new(song: &'a SidSong) -> SongPlayer<'a> {
        // Each shared with the notes that play it: a note-on copies none.
        let patches: Vec<(Arc<Patch>, Clock)> = song.bank.patches.iter().map(|slot| slot.played()).map(|patch| (song.bank.clock_of(&patch), patch)).map(|(clock, patch)| (Arc::new(patch), clock)).collect();
        // By an index: a play may write out a million notes, and a search of the bank
        // for each took 34 s with 16000 patches in it.
        let places = song.bank.places();
        let slot = |id: &str| places.get(id);
        let notes = song.played_notes();
        let played: Vec<Option<usize>> = notes.iter().map(|note| note.patch.as_deref().and_then(slot).filter(|_| note.note.is_some() && note.voice <= 2 && note.chip < song.chips)).collect();
        // The next played note of a note's voice: the one after it in the file, or for
        // the last in a song that goes round, the first of the round.
        // One pass from the end, the next played note of each voice kept along the way: a
        // song may have a million notes that plays wrote out, and a search from each
        // note for the next took minutes where a voice had none that is played.
        let place = |note: &Note| ((note.chip as usize) < 3 && note.voice <= 2).then(|| note.chip as usize * 3 + note.voice as usize);
        let mut round = [None; 9];
        if let Some(from) = song.loop_at {
            for (j, note) in notes.iter().enumerate().rev().filter(|(j, note)| played[*j].is_some() && note.at >= from) {
                round[place(note).expect("a played note is on a voice")] = Some(j);
            }
        }
        let mut after = [None; 9];
        let mut tied_on = vec![false; notes.len()];
        for (i, note) in notes.iter().enumerate().rev() {
            let Some(voice) = place(note) else { continue };
            tied_on[i] = after[voice].or(round[voice]).is_some_and(|j: usize| notes[j].tie != Tie::None);
            if played[i].is_some() {
                after[voice] = Some(i);
            }
        }
        let chips = (0..song.chips).map(|_| Chip { player: Player::new(song.clock), holding: [None; 3], songs_filter: false, filter: None, volume: 15, began: [false; 3] }).collect();
        SongPlayer { song, notes, chips, patches, played, tied_on, call: 0, next: [0; 3] }
    }

    /// The notes of the song from a call on, played or not: what a round from there
    /// goes through.
    pub fn notes_from(&self, at: u32) -> usize {
        self.notes.len() - self.notes.partition_point(|note| note.at < at)
    }

    /// Calls made so far.
    pub fn calls(&self) -> u64 {
        self.call
    }

    /// The voices of a chip that a note of the song began on in the last call, tied or
    /// not.
    pub fn began(&self, chip: usize) -> [bool; 3] {
        self.chips[chip].began
    }

    /// What the calls so far still bear on those to come, apart from where in the song
    /// the player is. Two players of one song at the same call of it whose states are
    /// equal leave the same registers after every call from there on: a song that goes
    /// round repeats from the first round that begins as an earlier one did.
    pub fn state(&self) -> State {
        State(
            self.chips
                .iter()
                .map(|chip| {
                    // A note-off still to come, by how far off it is; one that never comes is none.
                    let due = chip.holding.map(|held| held.filter(|&(note, off)| !self.tied_on[note] && off >= self.call).map(|(_, off)| off - self.call));
                    // The last move by what it sets, wherever in the song it is: a line
                    // under way by how far along it is, one at its end as its end.
                    let filter = chip.filter.map(|(one, made)| {
                        let along = self.call - made;
                        let line = one.line.filter(|&(_, over)| along < over as u64).map(|(to, over)| (to, over, along));
                        (if line.is_some() { one.cutoff } else { one.cutoff_after(along) }, line, one.resonance, one.modes)
                    });
                    (chip.player.state(), due, chip.songs_filter, filter, chip.volume)
                })
                .collect(),
        )
    }

    /// The registers $D400 to $D418 of a chip as the calls so far leave them.
    pub fn registers(&self, chip: usize) -> &[u8; 25] {
        self.chips[chip].player.registers()
    }

    /// A chip's writes since the last time, in order, as (register, value). A register
    /// is written when its value changes.
    pub fn take_writes(&mut self, chip: usize) -> Vec<(u8, u8)> {
        self.chips[chip].player.take_writes()
    }

    /// The next call. False, and nothing done, where the song has ended; a song that
    /// goes round never does.
    pub fn call(&mut self) -> bool {
        let song = self.song;
        let (calls, now) = (song.calls as u64, self.call);
        // The call of the file this one plays.
        let at = match song.loop_at {
            _ if now < calls => now,
            Some(from) => {
                let (from, round) = (from as u64, calls - from as u64);
                let at = from + (now - from) % round;
                if at == from {
                    // A new round: what the file has from there on, once more.
                    self.next = [self.notes.partition_point(|note| (note.at as u64) < from), song.filter.partition_point(|one| (one.at as u64) < from), song.volume.partition_point(|one| (one.at as u64) < from)];
                }
                at
            }
            None => return false,
        } as u32;
        for chip in &mut self.chips {
            chip.began = [false; 3];
        }
        // The voices that have taken their call, or need none: a note starts there.
        let mut done = vec![[false; 3]; self.chips.len()];
        // 1. Note-offs. The voice takes its later call first, unless a note starts on it
        // in this call, so that the calls after the note-off count from the next one.
        let now_on = |chip: usize, voice: usize| self.notes[self.next[0]..].iter().take_while(|note| note.at == at).zip(&self.played[self.next[0]..]).any(|(note, played)| played.is_some() && (note.chip as usize, note.voice as usize) == (chip, voice));
        for (at_chip, chip) in self.chips.iter_mut().enumerate() {
            for voice in 0..3 {
                if chip.holding[voice].is_some_and(|(note, off)| off == now && !self.tied_on[note]) {
                    if !now_on(at_chip, voice) {
                        chip.player.call(voice);
                    }
                    chip.player.note_off(voice);
                    (chip.holding[voice], done[at_chip][voice]) = (None, true);
                }
            }
        }
        // 2. The volume.
        while let Some(one) = song.volume.get(self.next[2]).filter(|one| one.at == at) {
            if let Some(chip) = self.chips.get_mut(one.chip as usize) {
                chip.volume = one.volume & 0x0F;
            }
            self.next[2] += 1;
        }
        for chip in &mut self.chips {
            let modes = chip.player.registers()[0x18] & 0xF0;
            chip.player.poke(0x18, modes | chip.volume);
        }
        // 3. Note-ons.
        while let Some(note) = self.notes.get(self.next[0]).filter(|note| note.at == at) {
            let index = self.next[0];
            self.next[0] += 1;
            let (Some(slot), Some(midi)) = (self.played[index], note.note) else { continue };
            let (patch, clock) = &self.patches[slot];
            let (chip, voice) = (&mut self.chips[note.chip as usize], note.voice as usize);
            let cents = 100 * midi as i32 + note.cents as i32;
            let tied = match note.tie {
                _ if chip.holding[voice].is_none() => false,
                Tie::Pitch => chip.player.tie_pitch(voice, cents, note.slide),
                Tie::Program => chip.player.tie_program(voice, cents, patch, *clock, note.chord as usize, note.slide),
                Tie::None | Tie::Strike => false,
            };
            if !tied {
                chip.player.note_on_cents(voice, cents, patch, *clock, note.chord as usize);
                done[note.chip as usize][voice] = true;
                // Whose the filter is: the last note started says.
                match patch.filter {
                    Some(Filter::Routed) => chip.songs_filter = true,
                    Some(_) => chip.songs_filter = false,
                    None => {}
                }
            }
            chip.holding[voice] = Some((index, now + note.length as u64));
            chip.began[voice] = true;
        }
        // 4. The song's filter.
        while let Some(one) = song.filter.get(self.next[1]).filter(|one| one.at == at) {
            if let Some(chip) = self.chips.get_mut(one.chip as usize) {
                chip.filter = Some((*one, now));
            }
            self.next[1] += 1;
        }
        for chip in self.chips.iter_mut().filter(|chip| chip.songs_filter) {
            chip.player.hold_filter(chip.filter.map(|(one, made)| (one.cutoff_after(now - made), one.resonance, one.modes)));
        }
        // 5. Later calls.
        for (chip, done) in self.chips.iter_mut().zip(&done) {
            for voice in (0..3).filter(|&voice| !done[voice]) {
                chip.player.call(voice);
            }
        }
        self.call += 1;
        true
    }
}

/// The registers of each chip after each call of a song: of so many calls, or of fewer
/// where the song ends before.
pub fn registers(song: &SidSong, calls: u32) -> Vec<Vec<[u8; 25]>> {
    let mut player = SongPlayer::new(song);
    let mut out = vec![Vec::new(); song.chips as usize];
    for _ in 0..calls {
        if !player.call() {
            break;
        }
        for (chip, out) in out.iter_mut().enumerate() {
            out.push(*player.registers(chip));
        }
    }
    out
}

/// The same as writes, for the sound: each chip's, stamped with the first cycle of the
/// call that made them. The cycles within a call are whoever plays the song's, and a
/// file written of it has its own ([crate::capture::tune_writes]).
pub fn writes(song: &SidSong, calls: u32) -> Vec<Vec<RegWrite>> {
    let mut player = SongPlayer::new(song);
    let mut out = vec![Vec::new(); song.chips as usize];
    let cycles = song.call_cycles() as u64;
    for call in 0..calls as u64 {
        if !player.call() {
            break;
        }
        for (chip, out) in out.iter_mut().enumerate() {
            out.extend(player.take_writes(chip).into_iter().map(|(addr, val)| RegWrite { cycle: call * cycles, addr, val }));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bank::register;
    use crate::sidsong::plain_bank;

    const BANK: &str = r#""bank": {"sidpatch": 1, "patches": [
        {"id": "saw", "name": "saw", "envelope": {"kind": "fixed", "attack": 0, "decay": 9, "sustain": 8, "release": 6}, "wave": [{"control": ["gate", "saw"]}], "pitch": {"kind": "table", "steps": [1200, 0], "end": {"kind": "hold"}}},
        {"id": "own", "name": "own", "envelope": {"kind": "fixed", "attack": 0, "decay": 9, "sustain": 8, "release": 6}, "wave": [{"control": ["gate", "pulse"]}], "filter": {"kind": "table", "modes": ["band"], "resonance": 3, "steps": [100, 200, 300], "end": {"kind": "hold"}}},
        {"id": "routed", "name": "routed", "envelope": {"kind": "fixed", "attack": 0, "decay": 9, "sustain": 8, "release": 6}, "wave": [{"control": ["gate", "triangle"]}], "filter": {"kind": "routed"}}
    ]}"#;

    fn song(rest: &str) -> SidSong {
        let song = SidSong::parse(&format!("{{\"sidsong\": 1, {BANK}, {rest}}}")).unwrap();
        assert!(song.remarks.is_empty(), "{:?}", song.remarks);
        song
    }

    /// The next note of each voice, found in one pass from the end, is the one a search
    /// from each note finds: notes that are not played, ties, a song that goes round.
    #[test]
    fn a_note_is_tied_on_from_as_a_search_for_the_next_of_its_voice_says() {
        for looped in [None, Some(40u32), Some(119)] {
            let mut seed = 12_345u32;
            let mut next = |below: u32| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 16) % below
            };
            let mut notes = Vec::new();
            for at in 0..120 {
                for _ in 0..next(3) {
                    let (length, chip, voice, tie) = (1 + next(9), next(2) as u8, next(3) as u8, [Tie::None, Tie::None, Tie::Pitch, Tie::Program, Tie::Strike][next(5) as usize]);
                    let (note, patch) = ((next(5) > 0).then_some(60), (next(4) > 0).then(|| "saw".to_string()));
                    notes.push(Note { at, length, chip, voice, note, cents: 0, patch, tie, chord: 0, slide: 0, label: None });
                }
            }
            let song = SidSong { chips: 2, calls: 120, loop_at: looped, notes, ..song("\"calls\": 1, \"notes\": []") };
            let player = SongPlayer::new(&song);
            for (i, note) in song.notes.iter().enumerate() {
                let same = |j: &usize| player.played[*j].is_some() && (song.notes[*j].chip, song.notes[*j].voice) == (note.chip, note.voice);
                let after = (i + 1..song.notes.len()).find(same);
                let round = looped.and_then(|from| (0..song.notes.len()).filter(|&j| song.notes[j].at >= from).find(same));
                assert_eq!(player.tied_on[i], after.or(round).is_some_and(|j| song.notes[j].tie != Tie::None), "note {i}, loop {looped:?}");
            }
            assert!(song.notes.len() > 80 && player.tied_on.iter().any(|&tied| tied) && player.tied_on.iter().any(|&tied| !tied));
            assert!(player.played.iter().any(Option::is_none));
        }
    }

    fn word(registers: &[u8; 25], at: usize) -> u16 {
        registers[at] as u16 | (registers[at + 1] as u16) << 8
    }

    #[test]
    fn the_three_ties_and_the_tuning() {
        let song = song(r#""calls": 40, "notes": [
            {"at": 0, "length": 10, "voice": 0, "note": 60, "cents": -50, "patch": "saw"},
            {"at": 10, "length": 10, "voice": 0, "note": 62, "patch": "saw", "tie": "pitch"},
            {"at": 20, "length": 10, "voice": 0, "note": 64, "patch": "saw", "tie": "program"},
            {"at": 30, "length": 5, "voice": 0, "note": 65, "patch": "saw", "tie": "strike"}]"#);
        let all = writes(&song, 40).swap_remove(0);
        // One gate up and one down: no tie writes the control register.
        let control: Vec<(u64, u8)> = all.iter().filter(|w| w.addr == 4).map(|w| (w.cycle / song.call_cycles() as u64, w.val)).collect();
        assert_eq!(control, [(0, 0x21), (35, 0x20)]);
        let registers = &registers(&song, 40)[0];
        let pitch = |call: usize| word(&registers[call], 0);
        let at = |cents: i32| register(Clock::Pal, cents);
        // The note with its tuning, an octave up in call 0 of its pitch program.
        assert_eq!((pitch(0), pitch(1), pitch(9)), (at(5950 + 1200), at(5950), at(5950)));
        // Tied on by the pitch: the program runs on, held on its last step.
        assert_eq!((pitch(10), pitch(19)), (at(6200), at(6200)));
        // With a program of its own: from its start, in the call of the tie.
        assert_eq!((pitch(20), pitch(21)), (at(6400 + 1200), at(6400)));
        // Struck: call 0 of the patch.
        assert_eq!((pitch(30), pitch(31), pitch(39)), (at(6500 + 1200), at(6500), at(6500)));
        // A tie on a voice that holds nothing is a note-on.
        let alone = song_with_one_tied_note();
        assert_eq!(writes(&alone, 4)[0].iter().filter(|w| w.addr == 4).map(|w| w.val).collect::<Vec<_>>(), [0x21]);
    }

    fn song_with_one_tied_note() -> SidSong {
        song(r#""calls": 4, "notes": [{"at": 1, "length": 9, "voice": 0, "note": 60, "patch": "saw", "tie": "pitch"}]"#)
    }

    #[test]
    fn a_note_off_and_a_note_on_in_one_call_are_a_gate_edge_and_a_note_over_a_held_one_is_none() {
        let song = song(r#""calls": 12, "notes": [
            {"at": 0, "length": 5, "voice": 1, "note": 60, "patch": "saw"},
            {"at": 0, "length": 8, "voice": 2, "note": 48, "patch": "saw"},
            {"at": 5, "length": 5, "voice": 1, "note": 62, "patch": "saw"},
            {"at": 5, "length": 5, "voice": 2, "note": 50, "patch": "saw"}]"#);
        let all = writes(&song, 12).swap_remove(0);
        let control = |voice: u8| all.iter().filter(|w| w.addr == voice * 7 + 4).map(|w| (w.cycle / song.call_cycles() as u64, w.val)).collect::<Vec<_>>();
        // The first ends where the second starts: cleared, then set, in that call.
        assert_eq!(control(1), [(0, 0x21), (5, 0x20), (5, 0x21), (10, 0x20)]);
        // The first is still held: no edge, and its own end, later, does not end the second.
        assert_eq!(control(2), [(0, 0x21), (10, 0x20)]);
    }

    #[test]
    fn the_filter_is_the_songs_under_a_routed_note_and_the_notes_under_one_with_its_own() {
        let song = song(r#""calls": 20, "notes": [
            {"at": 2, "length": 3, "voice": 0, "note": 60, "patch": "routed"},
            {"at": 8, "length": 4, "voice": 1, "note": 60, "patch": "own"},
            {"at": 14, "length": 2, "voice": 2, "note": 60, "patch": "routed"},
            {"at": 15, "length": 2, "voice": 0, "note": 60}, {"at": 15, "length": 2, "voice": 0, "patch": "own"}],
            "filter": [{"at": 0, "cutoff": 1000, "resonance": 15, "modes": ["low"]}, {"at": 4, "cutoff": 1100, "resonance": 15, "modes": ["low", "high"]}, {"at": 9, "cutoff": 50, "resonance": 0, "modes": []}],
            "volume": [{"at": 3, "volume": 9}]"#);
        let registers = &registers(&song, 20)[0];
        let filter = |call: usize| ((registers[call][0x16] as u16) << 3 | registers[call][0x15] as u16, registers[call][0x17], registers[call][0x18]);
        // Before a note says whose it is, nothing of the filter is written; the volume is 15.
        assert_eq!((filter(0), filter(1)), ((0, 0, 0x0F), (0, 0, 0x0F)));
        // A routed note: the song's last move, then each as it comes; the routing is the note's.
        assert_eq!((filter(2), filter(3), filter(4)), ((1000, 0xF1, 0x1F), (1000, 0xF1, 0x19), (1100, 0xF1, 0x59)));
        // A note with a filter of its own: its table, and the song's move at 9 is not written.
        assert_eq!((filter(8), filter(9), filter(10), filter(13)), ((100, 0x33, 0x29), (200, 0x33, 0x29), (300, 0x33, 0x29), (300, 0x33, 0x29)));
        // A routed note again: the move the song made meanwhile, and the table writes no more.
        assert_eq!((filter(14), filter(19)), ((50, 0x07, 0x09), (50, 0x07, 0x09)));
        // The notes without a pitch or a patch played nothing: voice 0 was let go at 5.
        assert_eq!(registers[16][4], 0x10);
    }

    #[test]
    fn a_song_goes_round_from_its_loop_and_nothing_is_put_back() {
        let text = r#""calls": 8, "notes": [
            {"at": 0, "length": 3, "voice": 0, "note": 60, "patch": "saw"},
            {"at": 4, "length": 2, "voice": 0, "note": 67, "patch": "saw"},
            {"at": 6, "length": 4, "voice": 1, "note": 55, "patch": "saw"}],
            "volume": [{"at": 0, "volume": 15}, {"at": 5, "volume": 7}]"#;
        let once = song(text);
        assert_eq!(registers(&once, 30)[0].len(), 8);
        let mut player = SongPlayer::new(&once);
        assert!((0..8).all(|_| player.call()) && !player.call() && player.calls() == 8);
        let round = song(&format!("\"loop\": 4, {text}"));
        let registers = &registers(&round, 24)[0];
        assert_eq!(registers.len(), 24);
        assert_eq!(registers[..8], super::registers(&once, 8)[0][..]);
        // The second round and the third are the same, call for call.
        assert_eq!(registers[12..16], registers[16..20]);
        // Not the first: the note of call 6 is held over the seam into calls 8 and 9,
        // where the first round had silence in calls 4 and 5, and is let go and struck
        // again in call 10; the volume is the 7 of call 5, not the 15 the song began with.
        assert_eq!((registers[4][11] & 1, registers[5][11] & 1, registers[8][11] & 1, registers[9][11] & 1, registers[10][11] & 1), (0, 0, 1, 1, 1));
        let edges: Vec<(u64, u8)> = writes(&round, 12)[0].iter().filter(|w| w.addr == 11).map(|w| (w.cycle / round.call_cycles() as u64, w.val)).collect();
        assert_eq!(edges, [(6, 0x21), (10, 0x20), (10, 0x21)]);
        assert_eq!((registers[4][0x18], registers[8][0x18]), (0x0F, 0x07));
    }

    /// The three original tunes as songs: the registers after every call are those the
    /// replay of the extracted song leaves after every frame.
    #[test]
    fn an_extracted_song_plays_as_its_replay_does() {
        for name in ["clean_room.sid", "kite_circuit.sid", "neon_drift.sid"] {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/tunes").join(name);
            let extracted = crate::extract::extract_song(&std::fs::read(path).unwrap(), 0, 60.0).unwrap();
            let song = SidSong::from_song(&extracted, plain_bank(&extracted)).unwrap();
            let ours = &registers(&song, song.calls)[0];
            let replayed = crate::recon::replay(&extracted);
            let (mut wanted, mut next) = ([0u8; 25], 0);
            for (call, ours) in ours.iter().enumerate() {
                while next < replayed.len() && replayed[next].cycle < (call as u64 + 1) * song.call_cycles() as u64 {
                    wanted[replayed[next].addr as usize] = replayed[next].val;
                    next += 1;
                }
                assert_eq!(*ours, wanted, "{name}, call {call}");
            }
            assert!(ours.len() > 2_900 && next == replayed.len(), "{name}");
        }
    }
}
