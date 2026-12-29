//! A song written as a `.sid` file: a PSID with a small player of its own in it, which
//! leaves in the registers after every call what the reference player
//! ([crate::songplay::SongPlayer]) leaves, and writes a gate that is cleared and set in
//! one call as two writes. The file is played here before it is handed out, and a file
//! that does not play the song is an error, not a result.
//!
//! What the file holds is not the song's notes but what they come to: for each voice
//! the seven registers call by call, cut where a note of the song begins into blocks,
//! and each different block once. The registers the voices share ($D415 to $D418) are
//! a track of their own for each chip. agent_docs/plan-song-format.md has the layout
//! and why.

use crate::bank::{Clock, Model};
use crate::psid::Video;
use crate::sidsong::SidSong;
use crate::songplay::{SongPlayer, State};
use crate::Tune;
use std::collections::HashMap;
use std::ops::Range;

/// Where the file loads, and the first address it must stay below: the I/O area.
const ORG: usize = 0x1000;
const TOP: usize = 0xD000;
/// A voice's registers in the order the file's player writes them: the control register
/// last, so that a gate that is set finds its note there.
const VOICE: [usize; 7] = [0, 1, 2, 3, 5, 6, 4];
/// The registers the voices share, as a track of their own.
const SHARED: [usize; 4] = [0x15, 0x16, 0x17, 0x18];
/// A block's codes. Any other byte below $80 names the registers that follow it, the
/// first of the track's order in bit 6; from $80, so many more calls with no change.
const END: u8 = 0x00;
const EDGE: u8 = 0xFF;
const WAIT: u8 = 0x80;
/// The most calls one wait code stands for, the call it is read in included.
const WAIT_MOST: usize = 127;
/// The rounds played at most to find one that begins as an earlier one did.
const ROUNDS: usize = 4096;
/// The notes gone through at most in that search, round after round. The rounds and
/// the calls do not bound them: a play can put a million notes into one call, and a
/// round of them 4096 times over was minutes (2026-12-29). A song that starts two notes
/// on a voice in every call of [CALLS_MOST] stays below this.
const NOTES_MOST: u64 = 4 * crate::sidsong::PLAYED_MAX as u64;
/// The most calls a file is made of: every one is played and kept while it is written.
/// At two bytes a second of music, which no song with a note in it gets down to, this
/// many calls would not fit below [TOP].
const CALLS_MOST: usize = 200_000;
/// The calls a file is played past its end, or past its first round again, to check it.
const CHECK_MOST: usize = 50_000;
/// The call lengths a PSID host takes from a timer (`cia_frame_cycles` in lib.rs).
const TIMER: Range<u32> = crate::MIN_FRAME_CYCLES as u32..40_001;

/// What a gate did in a call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gate {
    Still,
    Up,
    Down,
    /// Cleared and set: a note let go and the next struck in one call.
    Struck,
}

/// A voice's gate over the writes of a call to its control register, in order.
fn gate(before: u8, written: impl Iterator<Item = u8>) -> Result<Gate, String> {
    let mut moves = Vec::new();
    let mut last = before & 1;
    for value in written {
        if value & 1 != last {
            last = value & 1;
            moves.push(last);
        }
    }
    match moves[..] {
        [] => Ok(Gate::Still),
        [1] => Ok(Gate::Up),
        [0] => Ok(Gate::Down),
        [0, 1] => Ok(Gate::Struck),
        _ => Err(format!("a gate moved {} times in one call", moves.len())),
    }
}

/// A song as the reference player plays it, as far as a file has to hold it.
struct Played {
    /// For each chip, the registers after each call.
    registers: Vec<Vec<[u8; 25]>>,
    /// For each chip and call, what each voice's gate did and whether a note of the song
    /// began on it.
    gates: Vec<Vec<[Gate; 3]>>,
    began: Vec<Vec<[bool; 3]>>,
    /// The call the file goes back to after its last.
    back: Option<usize>,
}

impl Played {
    fn calls(&self) -> usize {
        self.registers[0].len()
    }
}

/// One call of the reference player: each chip's registers after it, and its gates.
fn call(player: &mut SongPlayer, chips: usize) -> Result<Vec<([u8; 25], [Gate; 3])>, String> {
    let before: Vec<[u8; 25]> = (0..chips).map(|chip| *player.registers(chip)).collect();
    player.call();
    let mut out = Vec::new();
    for (chip, before) in before.iter().enumerate() {
        let writes = player.take_writes(chip);
        let mut gates = [Gate::Still; 3];
        for (voice, moved) in gates.iter_mut().enumerate() {
            let control = voice * 7 + 4;
            *moved = gate(before[control], writes.iter().filter(|w| w.0 as usize == control).map(|w| w.1))?;
        }
        out.push((*player.registers(chip), gates));
    }
    Ok(out)
}

/// Play the song: to its end, or if it goes round, to the first round that begins as an
/// earlier one did. The player is left there, to be played on for the check.
fn play(song: &SidSong) -> Result<(Played, SongPlayer<'_>), String> {
    let chips = song.chips as usize;
    let calls = song.calls as usize;
    let from = song.loop_at.map(|from| from as usize);
    if from.is_some_and(|from| from >= calls) {
        return Err(format!("the song goes back to call {} and has {calls}", from.unwrap()));
    }
    if calls > CALLS_MOST {
        return Err(format!("the song is {calls} calls, and a file is made of {CALLS_MOST} at most"));
    }
    let mut player = SongPlayer::new(song);
    let mut played = Played { registers: vec![Vec::new(); chips], gates: vec![Vec::new(); chips], began: vec![Vec::new(); chips], back: None };
    let mut rounds: Vec<(usize, State)> = Vec::new();
    let round_notes = from.map_or(0, |from| player.notes_from(from as u32)) as u64;
    for now in 0.. {
        match from {
            None if now == calls => break,
            Some(from) if now >= from && (now - from) % (calls - from) == 0 => {
                let state = player.state();
                if let Some((earlier, _)) = rounds.iter().find(|(_, begun)| *begun == state) {
                    played.back = Some(*earlier);
                    break;
                }
                if rounds.len() == ROUNDS || now > CALLS_MOST || rounds.len() as u64 * round_notes > NOTES_MOST {
                    return Err(format!("the song goes round and no round of {}, {now} calls, begins as one before it did: a note held or left from before, with a program that never comes back to where it was", rounds.len()));
                }
                rounds.push((now, state));
            }
            _ => {}
        }
        for (chip, (registers, gates)) in call(&mut player, chips)?.into_iter().enumerate() {
            played.registers[chip].push(registers);
            played.gates[chip].push(gates);
            played.began[chip].push(player.began(chip));
        }
    }
    Ok((played, player))
}

/// A stretch of a track as a block: the registers of its order, all of them in its
/// first call and after that those that change.
fn block(registers: &[[u8; 25]], calls: Range<usize>, order: &[usize], struck: &dyn Fn(usize) -> bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut wait = 0;
    let rest = |out: &mut Vec<u8>, wait: &mut usize| {
        while *wait > 0 {
            let calls = (*wait).min(WAIT_MOST);
            out.push(WAIT | (calls - 1) as u8);
            *wait -= calls;
        }
    };
    for now in calls.clone() {
        let (mut mask, mut values) = (0u8, Vec::new());
        for (slot, &register) in order.iter().enumerate() {
            // A gate cleared has to be set again, whatever the register held before.
            let control = order.len() == VOICE.len() && slot + 1 == VOICE.len();
            if now == calls.start || registers[now][register] != registers[now - 1][register] || (control && struck(now)) {
                mask |= 0x40 >> slot;
                values.push(registers[now][register]);
            }
        }
        if mask == 0 {
            wait += 1;
            continue;
        }
        rest(&mut out, &mut wait);
        if struck(now) {
            out.push(EDGE);
        }
        out.push(mask);
        out.extend(values);
    }
    rest(&mut out, &mut wait);
    out.push(END);
    out
}

/// A track: the blocks it plays, by their number, and the one it goes back to.
struct Track {
    blocks: Vec<usize>,
    back: Option<usize>,
    shared: bool,
}

struct Asm {
    out: Vec<u8>,
    labels: HashMap<&'static str, usize>,
    /// Where a label's address goes: as two bytes, as its low or high byte, or as a
    /// branch's distance.
    fixes: Vec<(usize, &'static str, u8)>,
}

impl Asm {
    fn label(&mut self, name: &'static str) {
        assert!(self.labels.insert(name, ORG + self.out.len()).is_none(), "{name} twice");
    }
    fn b(&mut self, bytes: &[u8]) {
        self.out.extend_from_slice(bytes);
    }
    fn fix(&mut self, op: u8, name: &'static str, kind: u8) {
        self.out.push(op);
        self.fixes.push((self.out.len(), name, kind));
        self.out.extend_from_slice(if kind == b'a' { &[0, 0] } else { &[0] });
    }
    /// An instruction with an address.
    fn abs(&mut self, op: u8, name: &'static str) {
        self.fix(op, name, b'a');
    }
    fn branch(&mut self, op: u8, name: &'static str) {
        self.fix(op, name, b'r');
    }
    fn var(&mut self, name: &'static str, bytes: usize) {
        self.label(name);
        self.out.extend(std::iter::repeat(0).take(bytes));
    }
    fn finish(mut self) -> (Vec<u8>, HashMap<&'static str, usize>) {
        for &(at, name, kind) in &self.fixes {
            let to = self.labels[name];
            match kind {
                b'a' => self.out[at..at + 2].copy_from_slice(&(to as u16).to_le_bytes()),
                b'l' => self.out[at] = to as u8,
                b'h' => self.out[at] = (to >> 8) as u8,
                _ => {
                    let far = to as i64 - (ORG + at + 1) as i64;
                    assert!((-128..=127).contains(&far), "a branch to {name} over {far}");
                    self.out[at] = far as i8 as u8;
                }
            }
        }
        (self.out, self.labels)
    }
}

/// The file's player: init at [ORG], play three bytes on. It uses $FB to $FE.
///
/// A track is a list of two-byte block addresses; one whose high byte is 0 is followed
/// by the address the track goes on at. A block is read a code a call ([END], [EDGE],
/// [WAIT] and the masks). Every track has a count of calls to wait, a place in its
/// block and a place in its list.
fn player(tracks: &[Track], chips: usize, latch: Option<u16>) -> (Vec<u8>, HashMap<&'static str, usize>) {
    let count = tracks.len();
    let mut a = Asm { out: Vec::new(), labels: HashMap::new(), fixes: Vec::new() };
    a.abs(0x4C, "init");
    a.abs(0x4C, "play");

    a.label("init");
    a.b(&[0xA2, count as u8 - 1]); //          ldx #tracks-1
    a.label("i1");
    a.b(&[0xA9, 0]); //                        lda #0
    a.abs(0x9D, "wait"); //                    sta wait,x
    a.abs(0x9D, "ctl"); //                     sta ctl,x
    a.abs(0xBD, "first_lo"); //                lda first_lo,x
    a.abs(0x9D, "trk_lo"); //                  sta trk_lo,x
    a.abs(0xBD, "first_hi");
    a.abs(0x9D, "trk_hi");
    a.fix(0xA9, "zero", b'l'); //              lda #<zero   an ended block: the first
    a.abs(0x9D, "ptr_lo"); //                  call takes the track's first
    a.fix(0xA9, "zero", b'h');
    a.abs(0x9D, "ptr_hi");
    a.b(&[0xCA]); //                           dex
    a.branch(0x10, "i1"); //                   bpl i1
    a.b(&[0xA9, 0, 0xA0, 24]); //              lda #0 : ldy #24
    a.label("i2");
    for chip in 0..chips {
        a.b(&[0x99, 0x20 * chip as u8, 0xD4]); // sta $d400,y   every register 0
    }
    a.b(&[0x88]); //                           dey
    a.branch(0x10, "i2");
    if let Some(latch) = latch {
        a.b(&[0xA9, latch as u8, 0x8D, 0x04, 0xDC]); // the timer the host calls play by
        a.b(&[0xA9, (latch >> 8) as u8, 0x8D, 0x05, 0xDC]);
    }
    a.b(&[0x60]); //                           rts

    a.label("play");
    a.b(&[0xA2, count as u8 - 1]); //          ldx #tracks-1
    a.label("p1");
    a.abs(0x8E, "t"); //                       stx t
    a.abs(0xBD, "wait"); //                    lda wait,x
    a.branch(0xF0, "p2"); //                   beq p2
    a.abs(0xDE, "wait"); //                    dec wait,x
    a.abs(0x4C, "next");
    a.label("p2");
    a.abs(0xBD, "ptr_lo");
    a.b(&[0x85, 0xFB]); //                     sta $fb
    a.abs(0xBD, "ptr_hi");
    a.b(&[0x85, 0xFC]);
    a.abs(0xBD, "base_lo");
    a.b(&[0x85, 0xFD]);
    a.abs(0xBD, "base_hi");
    a.b(&[0x85, 0xFE]);
    a.label("p3");
    a.abs(0x20, "get"); //                     jsr get      a code
    a.branch(0xF0, "ended"); //                beq ended
    a.branch(0x10, "mask"); //                 bpl mask
    a.b(&[0xC9, EDGE]); //                     cmp #$ff
    a.branch(0xF0, "edge");
    a.b(&[0x29, 0x7F]); //                     and #$7f     so many more calls of nothing
    a.abs(0x9D, "wait");
    a.abs(0x4C, "done");

    a.label("edge"); //                        the gate cleared, before it is set
    a.abs(0xBD, "ctl");
    a.b(&[0x29, 0xFE]); //                     and #$fe
    a.abs(0x9D, "ctl");
    a.b(&[0xA0, 4, 0x91, 0xFD]); //            ldy #4 : sta ($fd),y
    a.branch(0xD0, "p3"); //                   bne p3       always

    a.label("ended"); //                       the track's next block
    a.abs(0xBD, "trk_lo");
    a.b(&[0x85, 0xFB]);
    a.abs(0xBD, "trk_hi");
    a.b(&[0x85, 0xFC]);
    a.label("e1");
    a.b(&[0xA0, 1, 0xB1, 0xFB]); //            ldy #1 : lda ($fb),y
    a.branch(0xD0, "e2"); //                   bne e2
    a.b(&[0xC8, 0xB1, 0xFB, 0x48]); //         iny : lda ($fb),y : pha     the list goes on elsewhere
    a.b(&[0xC8, 0xB1, 0xFB, 0x85, 0xFC]); //   iny : lda ($fb),y : sta $fc
    a.b(&[0x68, 0x85, 0xFB]); //               pla : sta $fb
    a.abs(0x4C, "e1");
    a.label("e2");
    a.b(&[0x48, 0x88, 0xB1, 0xFB, 0x48]); //   pha : dey : lda ($fb),y : pha
    a.b(&[0x18, 0xA5, 0xFB, 0x69, 2]); //      clc : lda $fb : adc #2
    a.abs(0x9D, "trk_lo");
    a.b(&[0xA5, 0xFC, 0x69, 0]); //            lda $fc : adc #0
    a.abs(0x9D, "trk_hi");
    a.b(&[0x68, 0x85, 0xFB, 0x68, 0x85, 0xFC]); // pla : sta $fb : pla : sta $fc
    a.abs(0x4C, "p3");

    a.label("mask"); //                        the registers named, the first in bit 6
    a.b(&[0x0A]); //                           asl a
    a.abs(0x8D, "m"); //                       sta m
    a.b(&[0xA2, 6]); //                        ldx #6       the place in the mask, from here on
    a.label("m1");
    a.abs(0x0E, "m"); //                       asl m
    a.branch(0x90, "m3"); //                   bcc m3
    a.b(&[0xA0, 0, 0xB1, 0xFB]); //            ldy #0 : lda ($fb),y
    a.b(&[0xE6, 0xFB]); //                     inc $fb
    a.branch(0xD0, "m2");
    a.b(&[0xE6, 0xFC]);
    a.label("m2");
    a.abs(0xBC, "ord"); //                     ldy ord,x
    a.b(&[0x91, 0xFD]); //                     sta ($fd),y
    a.b(&[0xC0, 4]); //                        cpy #4       a voice's control register is kept
    a.branch(0xD0, "m4");
    a.abs(0x8E, "r"); //                       stx r
    a.abs(0xAE, "t"); //                       ldx t
    a.abs(0x9D, "ctl"); //                     sta ctl,x
    a.abs(0xAE, "r"); //                       ldx r
    a.label("m4");
    a.abs(0xAD, "m"); //                       lda m        nothing more named: the call is over
    a.branch(0xF0, "m5");
    a.label("m3");
    a.b(&[0xCA]); //                           dex
    a.branch(0x10, "m1"); //                   bpl m1
    a.label("m5");
    a.abs(0xAE, "t"); //                       ldx t        the track again
    a.label("done");
    a.b(&[0xA5, 0xFB]);
    a.abs(0x9D, "ptr_lo");
    a.b(&[0xA5, 0xFC]);
    a.abs(0x9D, "ptr_hi");
    a.label("next");
    a.b(&[0xCA]); //                           dex
    a.branch(0x30, "over"); //                 bmi over
    a.abs(0x4C, "p1");
    a.label("over");
    a.b(&[0x60]);

    a.label("get"); //                         the block's next byte, with its flags
    a.b(&[0xA0, 0, 0xB1, 0xFB]); //            ldy #0 : lda ($fb),y
    a.b(&[0xE6, 0xFB]); //                     inc $fb
    a.branch(0xD0, "g1");
    a.b(&[0xE6, 0xFC]);
    a.label("g1");
    a.b(&[0xA8, 0x60]); //                     tay : rts

    // Where each track's registers are, and the register each place of a mask names:
    // the count r runs from 6 down, and a track's first register is there.
    let base = |track: usize| 0xD400 + 0x20 * (track / 4) + if tracks[track].shared { SHARED[0] } else { 7 * (track % 4) };
    a.label("base_lo");
    a.b(&(0..count).map(|track| base(track) as u8).collect::<Vec<_>>());
    a.label("base_hi");
    a.b(&(0..count).map(|track| (base(track) >> 8) as u8).collect::<Vec<_>>());
    a.label("ord");
    a.b(&[6, 5, 4, 3, 2, 1, 0].map(|slot| VOICE[slot] as u8));
    a.label("zero");
    a.b(&[END]);
    a.var("first_lo", count);
    a.var("first_hi", count);
    for name in ["wait", "ctl", "ptr_lo", "ptr_hi", "trk_lo", "trk_hi"] {
        a.var(name, count);
    }
    for name in ["m", "r", "t"] {
        a.var(name, 1);
    }
    a.finish()
}

/// A text field of the header: 32 bytes, Latin-1.
fn text(header: &mut [u8], at: usize, text: Option<&str>) {
    for (to, letter) in header[at..at + 32].iter_mut().zip(text.unwrap_or("").chars()) {
        *to = if (letter as u32) < 0x100 && !letter.is_control() { letter as u32 as u8 } else { b'?' };
    }
}

fn header(song: &SidSong, timed: bool) -> Vec<u8> {
    let mut h = vec![0u8; 0x7C];
    h[0..4].copy_from_slice(b"PSID");
    // Version 2 names one chip, 3 a second and 4 a third.
    h[4..6].copy_from_slice(&(1 + song.chips as u16).to_be_bytes());
    h[6..8].copy_from_slice(&0x7Cu16.to_be_bytes());
    h[8..10].copy_from_slice(&(ORG as u16).to_be_bytes());
    h[10..12].copy_from_slice(&(ORG as u16).to_be_bytes());
    h[12..14].copy_from_slice(&(ORG as u16 + 3).to_be_bytes());
    h[14..16].copy_from_slice(&1u16.to_be_bytes());
    h[16..18].copy_from_slice(&1u16.to_be_bytes());
    h[18..22].copy_from_slice(&(timed as u32).to_be_bytes());
    text(&mut h, 0x16, song.title.as_deref());
    text(&mut h, 0x36, song.author.as_deref());
    text(&mut h, 0x56, song.released.as_deref());
    let mut flags = match song.clock {
        Clock::Pal => 1u16 << 2,
        Clock::Ntsc => 2 << 2,
    };
    for (chip, model) in song.models.iter().take(song.chips as usize).enumerate() {
        flags |= match model {
            Model::Mos6581 => 1,
            Model::Mos8580 => 2,
        } << (4 + 2 * chip);
    }
    h[0x76..0x78].copy_from_slice(&flags.to_be_bytes());
    // The second chip at $D420 and the third at $D440.
    for chip in 1..song.chips as usize {
        h[0x79 + chip] = 0x40 + 2 * chip as u8;
    }
    h
}

/// A song as a file, and what it took.
pub struct Written {
    /// The `.sid` file.
    pub bytes: Vec<u8>,
    /// The calls the file holds: the song's, or of a song that goes round, as many as
    /// it takes until a round begins as an earlier one did.
    pub calls: usize,
    /// The call the file goes back to after its last. None: it ends, and silences the
    /// chips.
    pub back: Option<usize>,
    /// The bytes of the player, of the tracks and of the blocks, and how many blocks
    /// the tracks play and how many of those differ.
    pub player: usize,
    pub tracks: usize,
    pub blocks: usize,
    pub played: usize,
    pub distinct: usize,
    /// The bytes left below $D000.
    pub free: usize,
    /// The most cycles a call of the file's player took when it was checked, and the
    /// cycles a call has.
    pub busiest: u64,
    pub call_cycles: u32,
}

/// The song as a `.sid` file. An error says in words why there is none: a song that
/// does not fit, a call rate a host does not take, a song that goes round and never
/// repeats, a song with tracks, which an instrument plays and no chip. Nothing of a
/// song is ever left out of a file: the chips' part alone is
/// [SidSong::without_tracks], for a caller that says what it left out.
pub fn write(song: &SidSong) -> Result<Written, String> {
    let chips = song.chips as usize;
    if !(1..=3).contains(&chips) {
        return Err(format!("a file is for one to three chips, and the song has {chips}"));
    }
    // A song built in code may name a track it has not. The reader keeps no such play.
    if let Some(stray) = song.stray_track() {
        return Err(format!("a play names the track {}, which the song has not", crate::json::quote(&stray.chars().take(64).collect::<String>())));
    }
    let tracks = song.tracks_with_notes();
    if !tracks.is_empty() {
        let names: Vec<String> = tracks.iter().take(4).map(|id| crate::json::quote(id)).collect();
        return Err(format!("a file holds what chips play, and the song has {} track(s) for an instrument: {}{}", tracks.len(), names.join(", "), if tracks.len() > names.len() { ", ..." } else { "" }));
    }
    let cycles = song.call_cycles();
    let timed = cycles != song.clock.frame_cycles();
    if timed && !TIMER.contains(&cycles) {
        return Err(format!("the song is called every {cycles} cycles, and a file can ask for {} to {}, or for a frame", TIMER.start, TIMER.end - 1));
    }
    let (played, reference) = play(song)?;
    let calls = played.calls();

    // The tracks, each cut into blocks, and each different block once.
    let mut blocks: Vec<Vec<u8>> = Vec::new();
    let mut numbers: HashMap<Vec<u8>, usize> = HashMap::new();
    let mut tracks = Vec::new();
    for chip in 0..chips {
        for voice in 0..4 {
            let shared = voice == 3;
            let order: Vec<usize> = if shared { SHARED.to_vec() } else { VOICE.iter().map(|register| voice * 7 + register).collect() };
            let cut = |call: usize| call == 0 || played.back == Some(call) || (!shared && played.began[chip][call][voice]);
            let struck = |call: usize| !shared && played.gates[chip][call][voice] == Gate::Struck;
            let mut cuts: Vec<usize> = (0..calls).filter(|&call| cut(call)).collect();
            cuts.push(calls);
            let mut track = Track { blocks: Vec::new(), back: None, shared };
            for pair in cuts.windows(2) {
                if played.back == Some(pair[0]) {
                    track.back = Some(track.blocks.len());
                }
                let bytes = block(&played.registers[chip], pair[0]..pair[1], &order, &struck);
                let next = blocks.len();
                let number = *numbers.entry(bytes.clone()).or_insert(next);
                if number == next {
                    blocks.push(bytes);
                }
                track.blocks.push(number);
            }
            tracks.push(track);
        }
    }

    // The player, the tracks' lists, what a track ends in, the blocks.
    let (mut data, labels) = player(&tracks, chips, timed.then_some((cycles - 1) as u16));
    let code = data.len();
    let ends = if played.back.is_some() { 4 } else { 8 };
    let lists: usize = tracks.iter().map(|track| 2 * track.blocks.len() + ends).sum();
    // A voice and a chip silenced, and a track with nothing more to do.
    let last: [&[u8]; 3] = [&[0x01, 0, END], &[0x40 >> 3, 0, END], &[WAIT | (WAIT_MOST - 1) as u8, END]];
    let mut at = ORG + code + lists;
    let mut place = |bytes: &[u8]| {
        at += bytes.len();
        at - bytes.len()
    };
    let last_at = last.map(&mut place);
    let block_at: Vec<usize> = blocks.iter().map(|bytes| place(bytes)).collect();
    let size = at - ORG;
    if at > TOP {
        return Err(format!("the song takes {size} bytes as a file and {} fit: {calls} calls, {} blocks of which {} differ", TOP - ORG, tracks.iter().map(|track| track.blocks.len()).sum::<usize>(), blocks.len()));
    }
    let word = |data: &mut Vec<u8>, address: usize| data.extend_from_slice(&(address as u16).to_le_bytes());
    for (number, track) in tracks.iter().enumerate() {
        let first = ORG + data.len();
        data[labels["first_lo"] - ORG + number] = first as u8;
        data[labels["first_hi"] - ORG + number] = (first >> 8) as u8;
        for &block in &track.blocks {
            word(&mut data, block_at[block]);
        }
        match track.back {
            Some(back) => {
                word(&mut data, 0);
                word(&mut data, first + 2 * back);
            }
            None => {
                word(&mut data, last_at[track.shared as usize]);
                let idle = ORG + data.len();
                word(&mut data, last_at[2]);
                word(&mut data, 0);
                word(&mut data, idle);
            }
        }
    }
    debug_assert_eq!(data.len(), code + lists);
    for bytes in last.iter().copied().chain(blocks.iter().map(Vec::as_slice)) {
        data.extend_from_slice(bytes);
    }
    let mut bytes = header(song, timed);
    bytes.extend_from_slice(&data);

    let busiest = check(&bytes, song, &played, reference)?;
    Ok(Written {
        bytes,
        calls,
        back: played.back,
        player: code,
        tracks: lists,
        blocks: size - code - lists,
        played: tracks.iter().map(|track| track.blocks.len()).sum(),
        distinct: blocks.len(),
        free: TOP - ORG - size,
        busiest,
        call_cycles: cycles,
    })
}

/// Play the file on the PSID host and hold it to the reference player: the registers of
/// every chip after every call and every gate, through the calls the file holds and on
/// past them. The most cycles a call took.
fn check(bytes: &[u8], song: &SidSong, played: &Played, mut reference: SongPlayer) -> Result<u64, String> {
    let chips = song.chips as usize;
    let calls = played.calls();
    let video = match song.clock {
        Clock::Pal => Video::Pal,
        Clock::Ntsc => Video::Ntsc,
    };
    let wrong = |what: String| format!("the file written does not play the song, and is not kept: {what}");
    let mut tune = Tune::load_as(bytes, 0, video).map_err(|e| wrong(e))?;
    let mut registers = vec![[0u8; 25]; chips];
    let mut busiest = 0;
    let more = match played.back {
        Some(back) => (2 * (calls - back)).min(CHECK_MOST),
        None => 3,
    };
    for now in 0..calls + more {
        if tune.frame_cycles() != song.call_cycles() as u64 {
            return Err(wrong(format!("call {now} comes after {} cycles, not {}", tune.frame_cycles(), song.call_cycles())));
        }
        let before = registers.clone();
        let mut writes: Vec<(usize, u8, u8)> = tune.play_frame().map_err(|e| wrong(e))?.iter().map(|w| (0, w.addr, w.val)).collect();
        writes.extend(tune.take_extra_writes().iter().map(|(chip, w)| (*chip as usize, w.addr, w.val)));
        for &(chip, register, value) in &writes {
            if let Some(register) = registers.get_mut(chip).and_then(|chip| chip.get_mut(register as usize)) {
                *register = value;
            }
        }
        busiest = tune.busy_cycles().max(busiest);
        // What the reference leaves: as recorded, as it plays on round a song that goes
        // round, or after the end the last call's with the chips silenced.
        let wanted: Vec<([u8; 25], [Gate; 3])> = if now < calls {
            (0..chips).map(|chip| (played.registers[chip][now], played.gates[chip][now])).collect()
        } else if played.back.is_some() {
            call(&mut reference, chips)?
        } else {
            (0..chips)
                .map(|chip| {
                    let mut last = if calls == 0 { [0; 25] } else { played.registers[chip][calls - 1] };
                    (last[4], last[11], last[18], last[0x18]) = (0, 0, 0, 0);
                    let fell = |voice: usize| if before[chip][voice * 7 + 4] & 1 != 0 { Gate::Down } else { Gate::Still };
                    (last, [fell(0), fell(1), fell(2)])
                })
                .collect()
        };
        for (chip, (wanted, gates)) in wanted.iter().enumerate() {
            if let Some(register) = (0..25).find(|&register| registers[chip][register] != wanted[register]) {
                return Err(wrong(format!("after call {now} register {register} of chip {chip} is {:02X}, not {:02X}", registers[chip][register], wanted[register])));
            }
            for (voice, wanted) in gates.iter().enumerate() {
                let control = voice * 7 + 4;
                let found = gate(before[chip][control], writes.iter().filter(|w| w.0 == chip && w.1 as usize == control).map(|w| w.2));
                if found != Ok(*wanted) {
                    return Err(wrong(format!("in call {now} the gate of voice {voice} of chip {chip} is {found:?}, not {wanted:?}")));
                }
            }
        }
    }
    if busiest >= song.call_cycles() as u64 {
        return Err(format!("the file's player takes {busiest} cycles in a call, and the song is called every {}", song.call_cycles()));
    }
    Ok(busiest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidsong::{plain_bank, Note, Tie};

    const BANK: &str = r#""bank": {"sidpatch": 1, "patches": [
        {"id": "saw", "name": "saw", "envelope": {"kind": "fixed", "attack": 0, "decay": 9, "sustain": 8, "release": 6}, "wave": [{"control": ["gate", "saw"]}], "pitch": {"kind": "table", "steps": [1200, 0], "end": {"kind": "hold"}}},
        {"id": "wrap", "name": "wrap", "envelope": {"kind": "fixed", "attack": 0, "decay": 9, "sustain": 8, "release": 6}, "wave": [{"control": ["gate", "pulse"]}], "pulse": {"kind": "wrap", "start": 100, "step": 1024}},
        {"id": "swell", "name": "swell", "envelope": {"kind": "fixed", "attack": 0, "decay": 9, "sustain": 8, "release": 6}, "wave": [{"control": ["gate", "saw"]}], "pitch": {"kind": "swell", "delay": 0, "low": -3, "high": 3, "start": 3, "depth": 20, "growth": 1, "frames": 0}},
        {"id": "routed", "name": "routed", "envelope": {"kind": "fixed", "attack": 0, "decay": 9, "sustain": 8, "release": 6}, "wave": [{"control": ["gate", "triangle"]}], "filter": {"kind": "routed"}}
    ]}"#;

    fn song(rest: &str) -> SidSong {
        let song = SidSong::parse(&format!("{{\"sidsong\": 1, {BANK}, {rest}}}")).unwrap();
        assert!(song.remarks.is_empty(), "{:?}", song.remarks);
        song
    }

    /// The file played on the PSID host: the first chip's registers after each call.
    fn run(bytes: &[u8], calls: usize) -> Vec<[u8; 25]> {
        let mut tune = Tune::load(bytes, 0).unwrap();
        let mut registers = [0u8; 25];
        (0..calls)
            .map(|_| {
                for w in tune.play_frame().unwrap() {
                    registers[w.addr as usize] = w.val;
                }
                registers
            })
            .collect()
    }

    #[test]
    fn a_song_that_ends_is_a_file_that_plays_it_and_falls_silent() {
        let mut song = song(r#""calls": 12, "title": "A title", "models": ["6581"], "notes": [
            {"at": 0, "length": 4, "voice": 0, "note": 60, "patch": "saw"},
            {"at": 4, "length": 4, "voice": 0, "note": 62, "patch": "saw"},
            {"at": 2, "length": 20, "voice": 2, "note": 48, "patch": "routed"}],
            "filter": [{"at": 0, "cutoff": 1000, "resonance": 15, "modes": ["low"]}, {"at": 6, "cutoff": 400, "resonance": 15, "modes": ["low"]}]"#);
        // A letter of Latin-1 is its byte, one that is not is a question mark.
        song.author = Some("Gr\u{fc}n \u{2603}".into());
        let written = write(&song).unwrap();
        assert_eq!((written.calls, written.back), (12, None));
        let header = crate::psid::Psid::parse(&written.bytes).unwrap();
        assert_eq!((header.version, header.load_address, header.init_address, header.play_address, header.songs, header.speed), (2, 0x1000, 0x1000, 0x1003, 1, 0));
        assert_eq!((header.name.as_str(), header.video, header.model, header.sids), ("A title", Video::Pal, Some(sid_core::ChipModel::Mos6581), 1));
        assert_eq!(written.bytes[0x36..0x3C], *b"Gr\xFCn ?");
        assert_eq!(written.bytes.len(), 0x7C + written.player + written.tracks + written.blocks);
        // The registers are the reference player's, and after the last call the gates
        // are down and the volume 0, whatever the song had held.
        let (file, reference) = (run(&written.bytes, 16), &crate::songplay::registers(&song, 12)[0]);
        assert_eq!(file[..12], reference[..]);
        assert_eq!((reference[11][18] & 1, reference[11][0x18] & 15), (1, 15));
        for after in &file[12..] {
            assert_eq!((after[4], after[11], after[18], after[0x18]), (0, 0, 0, 0));
            assert_eq!(after[..4], reference[11][..4]);
        }
    }

    #[test]
    fn a_song_that_goes_round_is_a_file_that_goes_round_where_a_round_repeats() {
        // Round the first time, the voices come from the intro; from the second on,
        // from the round before: the file goes back to the second.
        let round = song(r#""calls": 8, "loop": 4, "notes": [
            {"at": 0, "length": 3, "voice": 0, "note": 60, "patch": "saw"},
            {"at": 4, "length": 2, "voice": 0, "note": 67, "patch": "saw"},
            {"at": 6, "length": 4, "voice": 1, "note": 55, "patch": "saw"}]"#);
        let written = write(&round).unwrap();
        assert_eq!((written.calls, written.back), (12, Some(8)));
        assert_eq!(run(&written.bytes, 40), crate::songplay::registers(&round, 40)[0]);
        // A voice left from before the loop with a pulse width that goes round every
        // four calls, in a round of six: every other round begins alike.
        let odd = song(r#""calls": 9, "loop": 3, "notes": [
            {"at": 0, "length": 2, "voice": 2, "note": 40, "patch": "wrap"},
            {"at": 3, "length": 2, "voice": 0, "note": 67, "patch": "saw"}]"#);
        let written = write(&odd).unwrap();
        assert_eq!(written.back.map(|back| written.calls - back), Some(12));
        assert_eq!(run(&written.bytes, 100), crate::songplay::registers(&odd, 100)[0]);
        // A round that leaves things as it found them: the file is the song, once.
        let even = song(r#""calls": 6, "loop": 0, "notes": [{"at": 0, "length": 6, "voice": 0, "note": 67, "patch": "saw", "tie": "strike"}]"#);
        let written = write(&even).unwrap();
        assert_eq!(written.back.map(|back| written.calls - back), Some(6));
    }

    #[test]
    fn a_file_is_refused_in_words() {
        // Too much for the memory below $D000: every note another pitch.
        let mut long = song(r#""calls": 7000, "notes": []"#);
        long.notes = (0..7000).map(|at| Note { at, length: 1, chip: 0, voice: 0, note: Some(30 + (at / 200) as u8), cents: (at % 200) as i16 - 100, patch: Some("saw".into()), tie: Tie::None, chord: 0, slide: 0, label: None }).collect();
        let error = write(&long).err().unwrap();
        assert!(error.contains("bytes as a file and 49152 fit"), "{error}");
        // A call rate no host takes.
        let fast = song(r#""calls": 4, "rate": 1000, "notes": []"#);
        assert!(write(&SidSong { rate: Some(900), ..fast.clone() }).err().unwrap().contains("every 900 cycles"));
        // One a host takes and the file's player is too slow for.
        let error = write(&fast).err().unwrap();
        assert!(error.contains("cycles in a call, and the song is called every 1000"), "{error}");
        assert!(write(&SidSong { rate: Some(4000), ..fast.clone() }).is_ok());
        // A note tied on round and round, with a swell that grows without end.
        let endless = song(r#""calls": 8, "loop": 4, "notes": [
            {"at": 0, "length": 4, "voice": 0, "note": 60, "patch": "swell"},
            {"at": 4, "length": 4, "voice": 0, "note": 62, "patch": "swell", "tie": "pitch"}]"#);
        assert!(write(&endless).err().unwrap().contains("no round of 4096, 16388 calls, begins as one before it did"));
        // The same with a long round, and a song too long: given up before it is all played.
        let error = write(&SidSong { calls: 60_000, ..endless.clone() }).err().unwrap();
        assert!(error.contains("no round of 4, 239988 calls, begins as one before it did"), "{error}");
        let error = write(&SidSong { calls: 200_001, loop_at: None, ..endless }).err().unwrap();
        assert!(error.contains("200001 calls, and a file is made of 200000 at most"), "{error}");
        // A round of a million notes in one call, with a note held from before it that
        // keeps the rounds apart: given up by the notes gone through, long before the
        // rounds are.
        let mut crowded = song(r#""calls": 2, "loop": 1, "notes": [{"at": 0, "length": 16000000, "voice": 1, "note": 60, "patch": "saw"}]"#);
        let one = Note { at: 0, length: 1, chip: 0, voice: 0, note: Some(60), cents: 0, patch: Some("saw".into()), tie: Tie::None, chord: 0, slide: 0, label: None };
        crowded.patterns = vec![crate::sidsong::Pattern { id: "p".into(), length: 1, notes: vec![one; 32768] }];
        crowded.plays = vec![crate::sidsong::Play { at: 1, pattern: "p".into(), chip: 0, voice: 0, track: None, times: 1, transpose: 0, patch: None, label: None }; 32];
        let error = write(&crowded).err().unwrap();
        assert!(error.contains("no round of 5, 6 calls, begins as one before it did"), "{error}");
    }

    #[test]
    fn a_line_and_a_slide_go_on_over_the_seam_and_equal_moves_are_one_state() {
        // The round ends with the filter where the intro left it, by another move: the
        // round begins the second time as it did the first, and the file is the song.
        let same = song(r#""calls": 16, "loop": 8, "notes": [
            {"at": 0, "length": 4, "voice": 0, "note": 60, "patch": "routed"},
            {"at": 8, "length": 4, "voice": 0, "note": 60, "patch": "routed"}],
            "filter": [{"at": 0, "cutoff": 300, "resonance": 3, "modes": ["low"]}, {"at": 9, "cutoff": 900, "resonance": 3, "modes": ["low"]},
                {"at": 11, "cutoff": 500, "to": 300, "over": 2, "resonance": 3, "modes": ["low"]}]"#);
        let written = write(&same).unwrap();
        assert_eq!((written.calls, written.back), (16, Some(8)));
        // A line and a slide under way where the song goes back: the first round begins
        // without them, the later ones with.
        let seam = song(r#""calls": 16, "loop": 8, "notes": [
            {"at": 0, "length": 12, "voice": 0, "note": 60, "patch": "routed"},
            {"at": 9, "length": 3, "voice": 1, "note": 50, "patch": "saw"},
            {"at": 12, "length": 2, "voice": 0, "note": 60, "patch": "routed", "tie": "pitch"},
            {"at": 14, "length": 6, "voice": 0, "note": 67, "patch": "routed", "tie": "pitch", "slide": 5}],
            "filter": [{"at": 0, "cutoff": 300, "resonance": 3, "modes": ["low"]}, {"at": 13, "cutoff": 300, "to": 800, "over": 6, "resonance": 3, "modes": ["low"]}]"#);
        let written = write(&seam).unwrap();
        assert_eq!((written.calls, written.back), (24, Some(16)));
        let (file, reference) = (run(&written.bytes, 80), &crate::songplay::registers(&seam, 80)[0]);
        assert_eq!(file, *reference);
        // In call 16 the line is three calls along and the slide two. The slide is at
        // its end in call 19, and call 20 ties the voice back to where it set out.
        let cutoff = |call: usize| (reference[call][0x16] as u16) << 3 | (reference[call][0x15] & 7) as u16;
        assert_eq!([13, 16, 19, 20, 21].map(cutoff), [300, 550, 800, 800, 300]);
        let frequency = |call: usize| u16::from_le_bytes([reference[call][0], reference[call][1]]);
        assert!(frequency(14) < frequency(16) && frequency(16) < frequency(18) && frequency(18) < frequency(19), "{:?}", [14, 16, 18, 19, 20].map(frequency));
        assert_eq!([13, 14, 19, 20, 27].map(frequency), [0x1167, 0x1167, 0x1A13, 0x1167, 0x1A13]);
    }

    #[test]
    fn a_timer_calls_a_song_that_is_not_called_once_a_frame_and_each_chip_has_its_place() {
        let song = song(r#""calls": 30, "clock": "ntsc", "rate": 8548, "chips": 3, "models": ["8580", "6581", "8580"], "loop": 10, "notes": [
            {"at": 0, "length": 5, "voice": 0, "note": 60, "patch": "saw"},
            {"at": 5, "length": 5, "voice": 0, "note": 60, "patch": "saw"},
            {"at": 3, "length": 9, "chip": 1, "voice": 1, "note": 64, "patch": "routed"},
            {"at": 12, "length": 9, "chip": 2, "voice": 2, "note": 67, "patch": "wrap"}],
            "filter": [{"at": 4, "chip": 1, "cutoff": 700, "resonance": 4, "modes": ["band"]}],
            "volume": [{"at": 20, "chip": 2, "volume": 7}]"#);
        let written = write(&song).unwrap();
        let header = crate::psid::Psid::parse(&written.bytes).unwrap();
        assert_eq!((header.version, header.speed, header.video, header.sids), (4, 1, Video::Ntsc, 3));
        assert_eq!(header.extra_sids, [(0xD420, Some(sid_core::ChipModel::Mos6581)), (0xD440, Some(sid_core::ChipModel::Mos8580))]);
        assert_eq!(Tune::load_as(&written.bytes, 0, Video::Ntsc).unwrap().frame_cycles(), 8548);
        assert!(written.busiest < 8548);
    }

    /// The three original tunes, extracted, written as files and played: `write` holds
    /// each file to the reference player before it returns it.
    #[test]
    fn the_original_tunes_are_written_as_files() {
        for name in ["clean_room.sid", "kite_circuit.sid", "neon_drift.sid"] {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/tunes").join(name);
            let extracted = crate::extract::extract_song(&std::fs::read(path).unwrap(), 0, 60.0).unwrap();
            let song = SidSong::from_song(&extracted, plain_bank(&extracted)).unwrap();
            let written = write(&song).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(written.calls > 2_900 && written.distinct * 2 < written.played, "{name}: {} blocks, {} differ", written.played, written.distinct);
        }
    }
}
