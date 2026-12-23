//! A `.MUS` file as a tune: [crate::mus::Player]'s registers turned into the register
//! writes the other hosts give, one player call a frame. No 6502 runs: the rules are
//! those of mus.rs.
//!
//! Inferred here, not measured: the cycle of each write within its call (the player
//! writes between [FIRST_WRITE] and 687 cycles after its interrupt, in the order of
//! [ORDER], and writes every register in every call; here only a changed value is
//! written, which leaves the chip the same), and the moment OSC3 and ENV3 are read
//! (taken at the call's start).

use crate::mus::{Player, Step, PERIOD, REGS};
use crate::psid::{Psid, Video};
use crate::RegWrite;
use sid_core::Readback;

/// Cycles from the interrupt to the player's first write, as measured in
/// `undead-sid-mus` (findings, "The writes within a call").
const FIRST_WRITE: u64 = 151;
/// Cycles from one write to the next: 25 writes then end inside the measured 687.
const WRITE_STEP: u64 = 21;
/// The order the player writes in: filter and volume, each voice's registers but its
/// control register, the three control registers last.
const ORDER: [u8; REGS] = [0x15, 0x16, 0x17, 0x18, 0, 1, 2, 3, 5, 6, 7, 8, 9, 10, 12, 13, 14, 15, 16, 17, 19, 20, 4, 11, 18];

/// `$D418` as the player's first call leaves it: volume 8, no filter mode. A stream
/// that starts as if the chip had long been on starts from this, or the step down from
/// [crate::PSID_DEFAULT_VOLUME] is heard as a thump before the first note.
pub const START_VOLUME: u8 = 0x08;

/// Whether `bytes` have the layout of a `.MUS` file: a load address, three stream
/// lengths that fit, every stream a whole number of two-byte commands, one at least
/// ended by `HLT`. The format has no signature, so this is all there is to go by. Of
/// 24163 files of the Compute's Gazette SID Collection all but one pass (2026-12-23).
pub fn looks_like(bytes: &[u8]) -> bool {
    if bytes.len() < 8 || matches!(&bytes[..4], b"PSID" | b"RSID") {
        return false;
    }
    let length = |i: usize| u16::from_le_bytes([bytes[2 + 2 * i], bytes[3 + 2 * i]]) as usize;
    let lengths = [length(0), length(1), length(2)];
    if 8 + lengths.iter().sum::<usize>() > bytes.len() || lengths.iter().any(|&l| l < 2 || l % 2 != 0) {
        return false;
    }
    let mut start = 8;
    let mut halted = false;
    for l in lengths {
        halted |= bytes[start + l - 2..start + l] == [0x01, 0x4F];
        start += l;
    }
    halted
}

/// The file's text, the lines a Sidplayer shows while it plays: PETSCII after the
/// three streams, up to a zero byte. Letters and the printable signs only; colour and
/// cursor codes are dropped.
pub fn text(bytes: &[u8]) -> Vec<String> {
    if !looks_like(bytes) {
        return Vec::new();
    }
    let start = 8 + (0..3).map(|i| u16::from_le_bytes([bytes[2 + 2 * i], bytes[3 + 2 * i]]) as usize).sum::<usize>();
    let mut lines = vec![String::new()];
    for &b in bytes[start..].iter().take_while(|&&b| b != 0) {
        match b {
            0x0D => lines.push(String::new()),
            0x20..=0x5A => lines.last_mut().unwrap().push(b as char),
            0x61..=0x7A => lines.last_mut().unwrap().push((b - 0x20) as char),
            0xC1..=0xDA => lines.last_mut().unwrap().push((b - 0x80) as char),
            _ => {}
        }
    }
    lines.into_iter().map(|line| line.trim().to_string()).filter(|line| !line.is_empty()).collect()
}

/// What a SID file's header would say of a `.MUS` file: one song, one chip of no named
/// model, the NTSC machine the player was written for, and the first three lines of
/// the file's text as name, author and release. `None` for anything else.
pub fn header(bytes: &[u8]) -> Option<Psid> {
    if !looks_like(bytes) || Player::new(bytes).is_err() {
        return None;
    }
    let mut lines = text(bytes).into_iter().map(|line| line.chars().take(32).collect::<String>());
    let mut line = || lines.next().unwrap_or_default();
    Some(Psid {
        version: 0,
        data_offset: 2,
        load_address: u16::from_le_bytes([bytes[0], bytes[1]]),
        init_address: 0,
        play_address: 0,
        songs: 1,
        start_song: 1,
        speed: 0,
        name: line(),
        author: line(),
        released: line(),
        rsid: false,
        basic: false,
        mus: true,
        video: Video::Ntsc,
        model: None,
        sids: 1,
        extra_sids: Vec::new(),
    })
}

/// The host of a `.MUS` file. A frame is one call of the player.
pub struct MusHost {
    player: Player,
    /// The call about to be given out, made ahead so that its length is known.
    next: Step,
    /// When that call starts.
    now: u64,
    /// The registers as the chip has them.
    regs: [u8; REGS],
    started: bool,
    /// A chip without its sound, for what OSC3 and ENV3 read as (`SRC` 1 and 2).
    sid: Readback,
    sid_cycle: u64,
    /// `FLG` values and the machine time of the call each was read in.
    flags: Vec<(u64, u8)>,
    video: Video,
    pub header: Psid,
}

impl MusHost {
    /// `video` is the machine it plays on. The player does nothing for a PAL machine:
    /// the same registers at the same period in cycles, so slower and flat there.
    pub fn load_as(bytes: &[u8], video: Video) -> Result<Self, String> {
        let header = header(bytes).ok_or("not a .MUS file")?;
        let mut player = Player::new(bytes).map_err(|e| format!("no rule for {}", e.0))?;
        let next = player.step(Some((0, 0))).map_err(|e| format!("no rule for {}", e.0))?;
        Ok(MusHost { player, next, now: 0, regs: [0; REGS], started: false, sid: Readback::new(), sid_cycle: 0, flags: Vec::new(), video, header })
    }

    pub fn video(&self) -> Video {
        self.video
    }

    /// Cycles from the call the next [MusHost::play_frame] gives to the one after it.
    /// `JIF` changes it during a song: sample it before each frame.
    pub fn frame_cycles(&self) -> u64 {
        (self.next.period as u64).max(1)
    }

    pub fn machine_time(&self) -> u64 {
        self.now
    }

    /// The `FLG` values read since the last call, each with the machine time of its
    /// call: what a display of the song's words steps on. The player shows a flag one
    /// call before the registers of the call it was read in.
    pub fn take_flags(&mut self) -> Vec<(u64, u8)> {
        std::mem::take(&mut self.flags)
    }

    /// One call of the player: its register writes, in machine time. An error is a
    /// command with no measured rule, met where the song reaches it and not when the
    /// file is loaded: it comes one call before the call that would have read it.
    pub fn play_frame(&mut self) -> Result<Vec<RegWrite>, String> {
        let start = self.now;
        // What the two readable registers show at this call, for the call after it.
        self.sid.advance(start.saturating_sub(self.sid_cycle));
        self.sid_cycle = self.sid_cycle.max(start);
        let read = (self.sid.read(0x1B), self.sid.read(0x1C));
        let step = std::mem::replace(&mut self.next, self.player.step(Some(read)).map_err(|e| format!("no rule for {}", e.0))?);
        // `JIF` can ask for a period shorter than a call of the player takes. What the
        // player does then is not measured, and the other hosts' shortest frame is what
        // the rest of this crate counts on.
        if (step.period as u64) < crate::MIN_FRAME_CYCLES {
            return Err(format!("no rule for a call every {} cycles (JIF)", step.period));
        }
        if let Some(flag) = step.flag {
            if self.flags.len() < 4096 {
                self.flags.push((start, flag));
            }
        }
        let mut writes = Vec::new();
        for (place, &reg) in ORDER.iter().enumerate() {
            let val = step.regs[reg as usize];
            if self.started && val == self.regs[reg as usize] {
                continue;
            }
            let cycle = start + (FIRST_WRITE + WRITE_STEP * place as u64).min(self.frame_cycles_of(&step) - 1);
            self.sid.advance(cycle.saturating_sub(self.sid_cycle));
            self.sid_cycle = self.sid_cycle.max(cycle);
            self.sid.write(reg, val);
            writes.push(RegWrite { cycle, addr: reg, val });
        }
        self.regs = step.regs;
        self.started = true;
        self.now = start + self.frame_cycles_of(&step);
        Ok(writes)
    }

    fn frame_cycles_of(&self, step: &Step) -> u64 {
        (step.period as u64).max(1)
    }
}

/// The player's period on either clock: what [MusHost::frame_cycles] is but for `JIF`.
pub const CALL_CYCLES: u64 = PERIOD as u64;

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn file(voices: [&[u8]; 3], text: &[u8]) -> Vec<u8> {
        let voices = voices.map(|v| [v, &[0x01, 0x4F]].concat());
        let mut out = vec![0x00, 0x00];
        for v in &voices {
            out.extend((v.len() as u16).to_le_bytes());
        }
        for v in &voices {
            out.extend(v);
        }
        out.extend(text);
        out.push(0x00);
        out
    }

    #[test]
    fn a_mus_file_is_known_by_its_layout_and_a_sid_file_is_not_one() {
        let mus = file([&[0x10, 0x9E], &[], &[]], b"A SONG\rBY SOMEONE\r");
        assert!(looks_like(&mus));
        let head = header(&mus).unwrap();
        assert_eq!((head.name.as_str(), head.author.as_str(), head.released.as_str()), ("A SONG", "BY SOMEONE", ""));
        assert!(head.mus && head.video == Video::Ntsc && head.songs == 1 && head.sids == 1);
        let mut sid = vec![0u8; 0x80];
        sid[..4].copy_from_slice(b"PSID");
        assert!(!looks_like(&sid) && header(&sid).is_none());
        assert!(!looks_like(&[0, 0, 3, 0, 2, 0, 2, 0, 1, 2, 3, 1, 0x4F, 1, 0x4F]), "an odd length");
        let bare = file([&[0x10, 0x9E], &[], &[]], b"");
        assert!(!looks_like(&bare[..bare.len() - 3]), "streams past the end");
    }

    #[test]
    fn the_host_gives_the_players_registers_as_writes() {
        // A quarter note, a rest, another note: with the second voice a half note.
        let mus = file([&[0x10, 0x9E, 0x14, 0x98, 0x10, 0x96], &[0x0C, 0x9C], &[]], b"");
        let calls = 150;
        let expected = crate::mus::predict(&mus, calls).unwrap();
        let mut host = MusHost::load_as(&mus, Video::Ntsc).unwrap();
        let mut regs = [0u8; REGS];
        let mut last = 0;
        for (n, want) in expected.iter().enumerate() {
            let start = host.machine_time();
            assert_eq!((start, host.frame_cycles()), (n as u64 * CALL_CYCLES, CALL_CYCLES));
            let writes = host.play_frame().unwrap();
            if n == 0 {
                assert_eq!(writes.len(), REGS, "the first call writes every register");
                assert_eq!(writes.last().unwrap().addr, 18, "the control registers last");
            }
            for w in &writes {
                assert!(w.cycle >= last && w.cycle >= start + FIRST_WRITE && w.cycle < start + 687, "{w:?}");
                last = w.cycle;
                regs[w.addr as usize] = w.val;
            }
            assert_eq!(&regs, want, "call {n}");
        }
    }

    #[test]
    fn no_stream_of_bytes_makes_the_host_panic() {
        // A page plays what a visitor drops on it: any bytes with the layout must end
        // in sound or in an error. A fixed seed, so the same files every run.
        let mut seed = 0x2545_F491u32;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed
        };
        fn both<T: Send + Sync>() {}
        both::<crate::Tune>();
        for round in 0..3000 {
            let mut voices: Vec<Vec<u8>> = (0..3).map(|_| (0..2 * (1 + next() % 40)).map(|_| next() as u8).collect()).collect();
            // Half of the files from bytes a song is made of, so that they get further.
            if round % 2 == 0 {
                for voice in &mut voices {
                    for pair in voice.chunks_mut(2) {
                        if pair[0] % 3 == 0 {
                            pair[0] = [0x10, 0x14, 0x0C, 0x50, 0x04, 0x24][(pair[1] % 6) as usize];
                            pair[1] = 0x80 | (pair[1] & 0x3F);
                        }
                    }
                }
            }
            let mus = file([&voices[0], &voices[1], &voices[2]], b"");
            let Ok(mut host) = MusHost::load_as(&mus, Video::Ntsc) else { continue };
            for _ in 0..400 {
                let before = host.machine_time();
                if host.play_frame().is_err() {
                    break;
                }
                assert!(host.machine_time() > before);
            }
        }
    }

    #[test]
    fn a_period_shorter_than_a_call_has_no_rule() {
        // JIF 758 is a call every 22 cycles; JIF 0 is the period the player starts with.
        let jif = |v: u16| [0x3E | ((v & 3) as u8) << 6, (v >> 2) as u8];
        let song = |v: u16| file([&[&jif(v)[..], &[0x10, 0x9E, 0x10, 0x9E]].concat(), &[], &[]], b"");
        let mut host = MusHost::load_as(&song(0), Video::Ntsc).unwrap();
        for _ in 0..50 {
            assert_eq!(host.frame_cycles(), CALL_CYCLES);
            host.play_frame().unwrap();
        }
        let mut host = MusHost::load_as(&song(758), Video::Ntsc).unwrap();
        let error = (0..50).find_map(|_| host.play_frame().err()).expect("a call every 22 cycles");
        assert!(error.contains("22 cycles"), "{error}");
        assert!(host.frame_cycles() >= crate::MIN_FRAME_CYCLES || host.machine_time() < 3 * CALL_CYCLES);
    }

    #[test]
    fn a_flag_comes_with_the_time_of_its_call() {
        // FLG 1 before the second note.
        let mus = file([&[0x14, 0x9E, 0x46, 0x01, 0x14, 0x9E], &[], &[]], b"");
        let mut host = MusHost::load_as(&mus, Video::Ntsc).unwrap();
        let mut flags = Vec::new();
        for _ in 0..40 {
            host.play_frame().unwrap();
            flags.extend(host.take_flags());
        }
        assert_eq!(flags.len(), 1, "{flags:?}");
        assert_eq!(flags[0].1, 1);
        // An eighth note is 18 calls at the start tempo, after the call before any note.
        assert_eq!(flags[0].0, 19 * CALL_CYCLES);
    }
}
