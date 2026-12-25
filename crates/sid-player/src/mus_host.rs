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
/// model (two for the two files of [join]), the NTSC machine the player was written for, and the first three lines of
/// the file's text as name, author and release. `None` for anything else.
pub fn header(bytes: &[u8]) -> Option<Psid> {
    if !looks_like(bytes) || Player::new(bytes).is_err() {
        return None;
    }
    let six = split(bytes).1.is_some();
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
        sids: if six { 2 } else { 1 },
        extra_sids: if six { vec![(SECOND_CHIP, None)] } else { Vec::new() },
    })
}

/// The address the stereo players' document gives the second chip.
pub const SECOND_CHIP: u16 = 0xDF00;

/// What a front end must show with six voices: the pairing is not a measured rule.
pub const SIX_VOICES_NOTE: &str = "six voices: assumed, not measured (the .STR played as a second song on a second chip)";

/// Where the file ends: past the zero byte that ends its text, or at the end of the
/// bytes when no zero is there. `None` when the bytes are no `.MUS` file.
fn end_of(bytes: &[u8]) -> Option<usize> {
    if !looks_like(bytes) {
        return None;
    }
    let text = 8 + (0..3).map(|i| u16::from_le_bytes([bytes[2 + 2 * i], bytes[3 + 2 * i]]) as usize).sum::<usize>();
    Some(bytes[text..].iter().position(|&b| b == 0).map_or(bytes.len(), |zero| text + zero + 1))
}

/// A `.MUS` file and the `.STR` file beside it as one run of bytes, which is how a
/// six-voice song is handed to [crate::Tune] and everything over it: the first file up
/// to the end of its text, then the second. `None` when either is no `.MUS` file by
/// its layout. See [MusHost] for what playing the two together assumes.
pub fn join(mus: &[u8], second: &[u8]) -> Option<Vec<u8>> {
    let end = end_of(mus)?;
    end_of(second)?;
    let mut out = mus[..end].to_vec();
    if out.last() != Some(&0) {
        out.push(0);
    }
    out.extend_from_slice(second);
    Some(out)
}

/// The two files of [join], or the one file and `None`. Bytes after a file's text that
/// do not have the layout are not a second file and are left out, as they always were.
pub fn split(bytes: &[u8]) -> (&[u8], Option<&[u8]>) {
    match end_of(bytes) {
        Some(end) if looks_like(&bytes[end..]) && Player::new(&bytes[end..]).is_ok() => (&bytes[..end], Some(&bytes[end..])),
        _ => (bytes, None),
    }
}

/// The cycles from a song's start to the call it ends in (every voice halted, or the
/// player stopped), by running the rules without a chip. Sound goes on after it for
/// the releases of the last notes. For the two files of [join]: the later end.
/// `Ok(None)`: no end within [LENGTH_LIMIT_CALLS]. An error: a command with no rule
/// before the end. Exact but for one case, inferred: a song whose `SRC` 1 or 2 reads
/// the chip gets the same length here, since no measured rule lets those values change
/// when a note starts or ends.
pub fn length_cycles(bytes: &[u8]) -> Result<Option<u64>, String> {
    let (first, second) = split(bytes);
    let mut longest = 0;
    for half in [Some(first), second].into_iter().flatten() {
        let mut player = Player::new(half).map_err(|e| format!("no rule for {}", e.0))?;
        let mut cycles = 0u64;
        let mut calls = 0;
        loop {
            let step = player.step(Some((0, 0))).map_err(|e| format!("no rule for {}", e.0))?;
            if player.ended() {
                break;
            }
            // As the host: a call that does not fit its period has no rule.
            if (step.period as u64) < crate::MIN_FRAME_CYCLES {
                return Err(format!("no rule for a call every {} cycles (JIF)", step.period));
            }
            cycles += step.period as u64;
            calls += 1;
            if calls >= LENGTH_LIMIT_CALLS {
                return Ok(None);
            }
        }
        longest = longest.max(cycles);
    }
    Ok(Some(longest))
}

/// Calls [length_cycles] runs before it gives up: four hours at the player's period.
pub const LENGTH_LIMIT_CALLS: u32 = 4 * 3600 * 60;

/// One file's run: its player, and the chip it writes to as that chip stands.
struct Half {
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
}

impl Half {
    fn new(bytes: &[u8]) -> Result<Self, String> {
        let mut player = Player::new(bytes).map_err(|e| format!("no rule for {}", e.0))?;
        let next = player.step(Some((0, 0))).map_err(|e| format!("no rule for {}", e.0))?;
        Ok(Half { player, next, now: 0, regs: [0; REGS], started: false, sid: Readback::new(), sid_cycle: 0 })
    }

    /// One call: its writes in machine time and the `FLG` value read in it.
    fn call(&mut self) -> Result<(Vec<RegWrite>, Option<u8>), String> {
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
        let period = step.period as u64;
        let mut writes = Vec::new();
        for (place, &reg) in ORDER.iter().enumerate() {
            let val = step.regs[reg as usize];
            if self.started && val == self.regs[reg as usize] {
                continue;
            }
            let cycle = start + (FIRST_WRITE + WRITE_STEP * place as u64).min(period - 1);
            self.sid.advance(cycle.saturating_sub(self.sid_cycle));
            self.sid_cycle = self.sid_cycle.max(cycle);
            self.sid.write(reg, val);
            writes.push(RegWrite { cycle, addr: reg, val });
        }
        self.regs = step.regs;
        self.started = true;
        self.now = start + period;
        Ok((writes, step.flag))
    }
}

/// The host of a `.MUS` file. A frame is one call of the player.
///
/// Six voices, ASSUMED and not measured ([SIX_VOICES_NOTE]): given the two files of
/// [join], the second is played as a song of its own on a second chip, started in the
/// same call, with nothing shared: its own tempo, call period, phrases, filter and
/// volume, and its own chip for `SRC` 1 and 2. The stereo players were never run. A
/// front end must say so where it shows the song. What speaks for it is in the files
/// alone (findings-measurements.md, "Six voices").
pub struct MusHost {
    first: Half,
    second: Option<Half>,
    /// Writes of the second chip that fall after the frame they were made in.
    held: Vec<RegWrite>,
    extra: Vec<(u8, RegWrite)>,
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
        let (first, second) = split(bytes);
        let second = match second {
            Some(bytes) => Some(Half::new(bytes).map_err(|e| format!("the .STR file: {e}"))?),
            None => None,
        };
        Ok(MusHost { first: Half::new(first)?, second, held: Vec::new(), extra: Vec::new(), flags: Vec::new(), video, header })
    }

    pub fn video(&self) -> Video {
        self.video
    }

    /// Cycles from the call the next [MusHost::play_frame] gives to the one after it.
    /// `JIF` changes it during a song: sample it before each frame.
    pub fn frame_cycles(&self) -> u64 {
        (self.first.next.period as u64).max(1)
    }

    pub fn machine_time(&self) -> u64 {
        self.first.now
    }

    /// The `FLG` values read since the last call, each with the machine time of its
    /// call: what a display of the song's words steps on. The player shows a flag one
    /// call before the registers of the call it was read in. With six voices these
    /// are the first file's alone (assumed, as the pairing is).
    pub fn take_flags(&mut self) -> Vec<(u64, u8)> {
        std::mem::take(&mut self.flags)
    }

    /// The second chip's writes of the last frame, as chip 1: what
    /// [crate::PsidPlayer::take_extra_writes] gives for a SID file. Take them after
    /// every frame; those not taken are dropped by the next.
    pub fn take_extra_writes(&mut self) -> Vec<(u8, RegWrite)> {
        std::mem::take(&mut self.extra)
    }

    /// One call of the player: its register writes, in machine time. An error is a
    /// command with no measured rule, met where the song reaches it and not when the
    /// file is loaded: it comes one call before the call that would have read it.
    pub fn play_frame(&mut self) -> Result<Vec<RegWrite>, String> {
        self.extra.clear();
        let start = self.first.now;
        let (writes, flag) = self.first.call()?;
        if let Some(flag) = flag {
            if self.flags.len() < 4096 {
                self.flags.push((start, flag));
            }
        }
        // The second file runs on its own period: every call of it that starts before
        // this frame ends is made now. A write past the frame's end waits for the next.
        let end = self.first.now;
        if let Some(second) = &mut self.second {
            while second.now < end {
                self.held.extend(second.call().map_err(|e| format!("the .STR file: {e}"))?.0);
            }
            let later = self.held.iter().position(|w| w.cycle >= end).unwrap_or(self.held.len());
            self.extra.extend(self.held.drain(..later).map(|w| (1, w)));
        }
        Ok(writes)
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
    fn two_files_joined_play_as_two_songs_on_two_chips() {
        let mus = file([&[0x10, 0x9E, 0x10, 0x96], &[], &[]], b"FIRST\r");
        // The second is shorter and calls more often (JIF 4: 256 cycles more a call).
        let second = file([&[0x3E, 0x01, 0x14, 0x9C], &[0x14, 0x96], &[]], b"SECOND\r");
        let both = join(&mus, &second).unwrap();
        assert_eq!(split(&both), (&mus[..], Some(&second[..])));
        assert_eq!(split(&mus), (&mus[..], None));
        // Bytes after the text that are no file stay out, as before.
        let tail = [&mus[..], &[1, 2, 3]].concat();
        assert_eq!(split(&tail).1, None);
        let head = header(&both).unwrap();
        assert_eq!((head.sids, head.extra_sids.clone(), head.name.as_str()), (2, vec![(SECOND_CHIP, None)], "FIRST"));

        // Each chip gets what its file gives when played alone.
        let calls = 120;
        let alone = |bytes: &[u8]| {
            let mut host = MusHost::load_as(bytes, Video::Ntsc).unwrap();
            let mut all = Vec::new();
            while host.machine_time() < calls * CALL_CYCLES {
                all.extend(host.play_frame().unwrap());
            }
            all
        };
        let (want_first, want_second) = (alone(&mus), alone(&second));
        let mut host = MusHost::load_as(&both, Video::Ntsc).unwrap();
        let (mut first, mut extra) = (Vec::new(), Vec::new());
        while host.machine_time() < calls * CALL_CYCLES {
            first.extend(host.play_frame().unwrap());
            let end = host.machine_time();
            for (chip, write) in host.take_extra_writes() {
                assert!(chip == 1 && write.cycle < end, "a write of the second chip in a later frame");
                extra.push(write);
            }
        }
        assert_eq!(first, want_first);
        let until = extra.last().unwrap().cycle;
        assert!(extra.len() > REGS && extra == want_second.into_iter().filter(|w| w.cycle <= until).collect::<Vec<_>>());
    }

    #[test]
    fn a_songs_length_is_where_its_last_voice_halts() {
        // A quarter note is 36 calls at the start tempo, a half note 72; the first
        // call starts no note. The longest voice is two quarters: the end is read in
        // the call after them.
        let mus = file([&[0x10, 0x9E, 0x10, 0x96], &[0x10, 0x9C], &[]], b"");
        assert_eq!(length_cycles(&mus), Ok(Some(73 * CALL_CYCLES)));
        let longer = file([&[0x0C, 0x9E, 0x0C, 0x96], &[], &[]], b"");
        assert_eq!(length_cycles(&join(&mus, &longer).unwrap()), Ok(Some(145 * CALL_CYCLES)));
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
            let mut mus = file([&voices[0], &voices[1], &voices[2]], b"");
            // Every third file with another behind it: the two as six voices.
            if round % 3 == 0 {
                let second: Vec<u8> = (0..2 * (1 + next() % 40)).map(|_| next() as u8).collect();
                mus = join(&mus, &file([&second, &voices[1], &voices[0]], b"")).unwrap();
                assert!(split(&mus).1.is_some());
            }
            let _ = length_cycles(&mus);
            let Ok(mut host) = MusHost::load_as(&mus, Video::Ntsc) else { continue };
            for _ in 0..400 {
                let before = host.machine_time();
                if host.play_frame().is_err() {
                    break;
                }
                let end = host.machine_time();
                assert!(end > before);
                assert!(host.take_extra_writes().iter().all(|(chip, w)| *chip == 1 && w.cycle >= before && w.cycle < end));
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
