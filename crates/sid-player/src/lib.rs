//! The PSID player: load a .sid, run its 6502 init/play routines on a flat 64 KB
//! machine, and emit the register writes as cycle-timestamped events.
//!
//! Scope (plan-sid-instrument.md phase 3): the PSID subset. Flat RAM, no VIC, no
//! banking, no KERNAL. Covers the large majority of HVSC. RSID files and PSID files
//! with play address 0 (tunes that install their own IRQ handler) are rejected by
//! [PsidPlayer] with a clear error; [Tune] gives them to the RSID host ([rsid]).
//!
//! Timing: play calls are scheduled on a machine-time clock (PAL frame = 19656 cycles,
//! or the CIA timer-A period for CIA-speed songs, latched from the tune's own $DC04/05
//! writes). Register writes are stamped with machine time at instruction granularity
//! (frame start + CPU cycles consumed inside the call), so the emitted trace has REAL
//! sub-frame write timing, which frame-granular siddump dumps never had. Init writes
//! are compressed to machine time 0, order preserved.
//!
//! The machine embeds a native sid-core chip clocked along machine time so that reads
//! of $D41B/$D41C (OSC3/ENV3, used by players as oscillators-as-RNG and for envelope
//! tricks) return live values.

pub mod bank;
pub mod basic;
pub mod basic_host;
pub mod capture;
pub mod extract;
pub mod json;
pub mod machine;
pub mod midi;
pub mod mus;
pub mod mus_host;
pub mod patch;
pub mod play;
pub mod psid;
pub mod recon;
pub mod rsid;
pub mod sidsong;
pub mod song;
pub mod songplay;
pub mod songsid;
pub mod stream;
pub mod view;

use machine::C64Bus;
use mos6502::Cpu;
use psid::Psid;
pub use psid::Video;
pub use sid_core::trace::RegWrite;

/// PAL frame period in chip cycles (312 lines x 63 cycles).
pub const PAL_FRAME_CYCLES: u64 = 312 * 63;
/// Default CIA timer-A period when a CIA-speed song never writes the latch: the
/// power-on value produces ~60 Hz (the PSID spec's default rate). CONFIRMED against
/// SOASC (2026-07-13): forcing 50 Hz made Wizball's main theme measurably worse
/// (19.3 -> 24.8 dB), so the recordings' rig runs the spec default.
/// On an NTSC machine the KERNAL's latch is its own ([Video::cia_default_latch]).
fn cia_default_period(video: Video) -> u64 {
    video.cia_default_latch() as u64
}
const _: () = assert!(Video::Pal.cia_default_latch() == machine::CIA_DEFAULT_LATCH);
/// `$D418` as the PSID environment leaves it before init: volume 15, no filter mode.
pub const PSID_DEFAULT_VOLUME: u8 = 0x0F;

/// What the sum of a tune's SID chips is scaled by: 1 for one chip, else 1/sqrt(chips),
/// so that chips playing unrelated parts come out about as loud as one chip does.
/// PROVISIONAL: a choice, not a measurement. A machine with two chips sends each to
/// its own output, and there is no recording of one to compare with.
pub const fn chip_mix_gain(chips: usize) -> f32 {
    match chips {
        0 | 1 => 1.0,
        2 => 0.707_106_77,
        _ => 0.577_350_26,
    }
}
/// Cycle cap for one init call (unpackers can be slow, runaways must still stop).
const INIT_CAP: u64 = 40_000_000;
/// Cycle cap for one play call, as a multiple of the frame period.
const PLAY_CAP_FRAMES: u64 = 64;
/// The shortest frame either host produces: the fastest rate a CIA-timed
/// PSID may set (about 1 kHz). The RSID host's frames are always a video frame.
pub(crate) const MIN_FRAME_CYCLES: u64 = 985;
/// The longest frame, the slowest such rate (about 25 Hz).
const MAX_FRAME_CYCLES: u64 = 40_000;
/// Return-address sentinel for called routines: execution stops when PC lands here.
const SENTINEL: u16 = 0xFFF9;

/// Cycles between play calls under a CIA timer-A latch value, clamped to sane rates.
fn cia_frame_cycles(latch: u16) -> u64 {
    (latch as u64 + 1).clamp(MIN_FRAME_CYCLES, MAX_FRAME_CYCLES)
}

/// A tune file's bytes as [Tune] takes them. A `.MUS` file with a `.STR` file of the
/// same name beside it comes back as the two joined ([mus_host::join]): a six-voice
/// song, whose playing is assumed and not measured ([mus_host::SIX_VOICES_NOTE]); a
/// front end that reads files this way must show that note. Any other file: its bytes.
pub fn read_tune(path: &str) -> std::io::Result<Vec<u8>> {
    let bytes = std::fs::read(path)?;
    let file = std::path::Path::new(path);
    if file.extension().is_some_and(|e| e.eq_ignore_ascii_case("mus")) {
        for extension in ["str", "STR", "Str"] {
            let joined = std::fs::read(file.with_extension(extension)).ok().and_then(|second| mus_host::join(&bytes, &second));
            if let Some(joined) = joined {
                return Ok(joined);
            }
        }
    }
    Ok(bytes)
}

/// A tune on whichever host its file needs: the PSID subset (frame-called play routine)
/// or the RSID machine (interrupt-driven, rsid.rs).
pub enum Tune {
    Psid(PsidPlayer),
    Rsid(rsid::RsidPlayer),
    /// Sidplayer music (a `.MUS` file), played by rule: no 6502 runs (mus_host.rs).
    Mus(mus_host::MusHost),
    /// A BASIC program (an RSID file with the BASIC flag), run by a small BASIC of our
    /// own: no 6502 and no ROM (basic_host.rs). The simple ones only.
    Basic(basic_host::BasicHost),
}

impl Tune {
    /// Load on a PAL machine, whatever the header says: what the harness (PAL
    /// recordings) and the extraction use. Playback front ends pass the header's
    /// [Psid::video] to [Tune::load_as].
    pub fn load(bytes: &[u8], subsong: u32) -> Result<Self, String> {
        Self::load_as(bytes, subsong, Video::Pal)
    }

    /// Load on the machine `video` names. Cycles are then in that machine's clock
    /// ([Video::clock_hz]), and so must the chip that renders them be.
    pub fn load_as(bytes: &[u8], subsong: u32, video: Video) -> Result<Self, String> {
        let h = Self::header_of(bytes)?;
        if h.mus {
            if subsong != 0 {
                return Err(format!("subsong {subsong} out of range (a .MUS file is one song)"));
            }
            Ok(Tune::Mus(mus_host::MusHost::load_as(bytes, video)?))
        } else if h.basic {
            Ok(Tune::Basic(basic_host::BasicHost::load_as(bytes, subsong, video)?))
        } else if h.rsid || h.play_address == 0 {
            Ok(Tune::Rsid(rsid::RsidPlayer::load_as(bytes, subsong, video)?))
        } else {
            Ok(Tune::Psid(PsidPlayer::load_as(bytes, subsong, video)?))
        }
    }

    /// The header of any file a [Tune] loads: a SID file's own ([Psid::parse_any]), or
    /// what stands for one for a `.MUS` file ([mus_host::header], [Psid::mus] set). Only
    /// a SID file has its header's bytes: never read text or flags from the file at SID
    /// offsets when `mus` is set.
    pub fn header_of(bytes: &[u8]) -> Result<Psid, String> {
        match Psid::parse_any(bytes) {
            Ok(header) => Ok(header),
            Err(error) => mus_host::header(bytes).ok_or(error),
        }
    }

    /// The machine this tune was loaded on.
    pub fn video(&self) -> Video {
        match self {
            Tune::Psid(p) => p.video,
            Tune::Rsid(p) => p.video(),
            Tune::Mus(p) => p.video(),
            Tune::Basic(p) => p.video(),
        }
    }

    pub fn header(&self) -> &Psid {
        match self {
            Tune::Psid(p) => &p.header,
            Tune::Rsid(p) => &p.header,
            Tune::Mus(p) => &p.header,
            Tune::Basic(p) => &p.header,
        }
    }

    pub fn frame_cycles(&self) -> u64 {
        match self {
            Tune::Psid(p) => p.frame_cycles(),
            Tune::Rsid(p) => p.frame_cycles(),
            Tune::Mus(p) => p.frame_cycles(),
            Tune::Basic(p) => p.frame_cycles(),
        }
    }

    pub fn machine_time(&self) -> u64 {
        match self {
            Tune::Psid(p) => p.machine_time(),
            Tune::Rsid(p) => p.machine_time(),
            Tune::Mus(p) => p.machine_time(),
            Tune::Basic(p) => p.machine_time(),
        }
    }

    pub fn play_frame(&mut self) -> Result<Vec<RegWrite>, String> {
        match self {
            Tune::Psid(p) => p.play_frame(),
            Tune::Rsid(p) => p.play_frame(),
            Tune::Mus(p) => p.play_frame(),
            Tune::Basic(p) => p.play_frame(),
        }
    }

    /// [PsidPlayer::take_extra_writes], for either host.
    pub fn take_extra_writes(&mut self) -> Vec<(u8, RegWrite)> {
        match self {
            Tune::Psid(p) => p.take_extra_writes(),
            Tune::Rsid(p) => p.take_extra_writes(),
            Tune::Mus(p) => p.take_extra_writes(),
            Tune::Basic(_) => Vec::new(),
        }
    }

    /// CPU cycles the tune's code ran in the last [Tune::play_frame]. PSID: the play
    /// call. RSID: every cycle of that video frame the CPU was not waiting for an
    /// interrupt, so a tune that plays from a main loop reads the whole frame.
    pub fn busy_cycles(&self) -> u64 {
        match self {
            Tune::Psid(p) => p.busy_cycles(),
            Tune::Rsid(p) => p.busy_cycles(),
            // No code runs.
            Tune::Mus(_) | Tune::Basic(_) => 0,
        }
    }
}

pub struct PsidPlayer {
    cpu: Cpu,
    bus: C64Bus,
    play_addr: u16,
    /// Whether this song is CIA-timed (header speed bit): the play rate then FOLLOWS
    /// the timer latch, which players reprogram during play (multispeed, tempo ramps).
    cia: bool,
    /// Machine cycles between play calls (a video frame, or the CIA period).
    frame_cycles: u64,
    /// The machine the tune runs on.
    video: Video,
    /// Machine time (absolute chip cycles) of the next frame boundary.
    frame_start: u64,
    /// CPU cycles the last play call took.
    busy: u64,
    /// Header metadata for callers (subsong count, name fields).
    pub header: Psid,
}

impl PsidPlayer {
    /// Load a .sid and run its init routine for `subsong` (0-based). The init routine's
    /// register writes are captured (compressed to machine time 0) and delivered as
    /// part of the FIRST [PsidPlayer::play_frame] result.
    pub fn load(bytes: &[u8], subsong: u32) -> Result<Self, String> {
        Self::load_as(bytes, subsong, Video::Pal)
    }

    /// [PsidPlayer::load] on the machine `video` names: its frame length, raster and
    /// default timer latch.
    pub fn load_as(bytes: &[u8], subsong: u32, video: Video) -> Result<Self, String> {
        let header = Psid::parse(bytes)?;
        if subsong >= header.songs {
            return Err(format!("subsong {subsong} out of range (tune has {})", header.songs));
        }
        let mut bus = C64Bus::with_video(video);
        bus.set_read_model(header.read_model());
        bus.extra = machine::ExtraSids::new(header.extra_read_models());
        // The 6510's port, as a C64 has it when a PSID's init is entered: the direction
        // register at $00 and the bank at $01. Here both are plain memory and switch
        // nothing, but a tune can read them. Switchblade's second voice has no pulse-width
        // table, so its routine reads the widths from $0000 on; with the $2F found there
        // the width is $108, which is the 6.4 % pulse its bass drum has on the SOASC
        // recordings, and with 0 it was $008, a pulse too thin to hear
        // (findings-measurements.md, "Switchblade"). Written before the image, which
        // wins where it is loaded there.
        bus.ram_write(0x0000, rsid::PORT_DIRECTION);
        bus.ram_write(0x0001, rsid::psid_bank(header.init_address));
        bus.load(header.load_address, &bytes[header.data_offset..]);
        let init = header.init_address;
        let cia = header.cia_speed(subsong);
        let mut player = PsidPlayer {
            cpu: Cpu::new(),
            bus,
            play_addr: header.play_address,
            cia,
            frame_cycles: video.frame_cycles(),
            video,
            frame_start: 0,
            busy: 0,
            header,
        };
        // The PSID environment starts with the volume at maximum. A rip holds only the
        // music routine; in the original program other code set $D418, and a rip that
        // never writes it (Galway's Parallax) is silent on a chip left at volume 0. The
        // SOASC recording of that file is audible, so the rig that made it does the same.
        mos6502::Bus::write(&mut player.bus, 0xD418, PSID_DEFAULT_VOLUME);
        player.bus.extra.turn_on(PSID_DEFAULT_VOLUME);
        // Init: A = song (0-based). Its SID writes land at machine time 0.
        player.call(init, subsong as u8, INIT_CAP)?;
        for w in &mut player.bus.writes {
            w.cycle = 0;
        }
        for (_, w) in &mut player.bus.extra.writes {
            w.cycle = 0;
        }
        player.bus.restart_time();
        // Speed: the header bit picks VBI (PAL frame) or CIA timer A; a CIA-speed tune
        // normally programs the latch during init.
        if cia {
            player.frame_cycles = player.bus.cia_latch.map_or(cia_default_period(video), cia_frame_cycles);
        }
        Ok(player)
    }

    /// Cycles between play calls (the stream's frame length). LIVE for CIA-timed
    /// songs: sample it per frame, before the [PsidPlayer::play_frame] call it paces.
    pub fn frame_cycles(&self) -> u64 {
        self.frame_cycles
    }

    /// Absolute machine time (chip cycles) reached so far. Loop on this, not on a
    /// frame count derived from a load-time rate: CIA-timed songs change tempo.
    pub fn machine_time(&self) -> u64 {
        self.frame_start
    }

    /// CPU cycles the play routine took in the last [PsidPlayer::play_frame], out of the
    /// [PsidPlayer::frame_cycles] before it: the routine's own cost. The machine has no
    /// bad lines and no sprites, so no cycles are stolen from it. Init is not counted.
    pub fn busy_cycles(&self) -> u64 {
        self.busy
    }

    /// Run one frame: advance machine time to the frame boundary, run the play routine,
    /// and return this frame's register writes (absolute machine-time cycles,
    /// monotonic). The first call also carries the init writes at time 0.
    pub fn play_frame(&mut self) -> Result<Vec<RegWrite>, String> {
        // Let the local chip's envelopes/oscillators run up to the frame boundary so
        // OSC3/ENV3 reads inside the play call see live values.
        self.bus.advance_sid_to(self.frame_start);
        self.bus.extra.begin_frame();
        // Machine time inside the call = frame start + cycles consumed in the call.
        let cap = self.frame_cycles * PLAY_CAP_FRAMES;
        self.bus.time_offset = self.frame_start as i64 - self.cpu.cycles as i64;
        let before = self.cpu.cycles;
        self.call(self.play_addr, 0, cap)?;
        self.busy = self.cpu.cycles - before;
        // A play routine that paces itself with a delay loop runs for several frames
        // (The Cursed Key: 8.3 a call). On the machine the next interrupt is then served
        // as soon as it returns, so the next call follows this one directly.
        let end = self.frame_start + self.frame_cycles.max(self.busy);
        let mut out = std::mem::take(&mut self.bus.writes);
        for w in &mut out {
            // Kept just inside this call's span, so the stream's frames stay disjoint.
            if w.cycle >= end {
                w.cycle = end - 1;
            }
        }
        for (_, w) in &mut self.bus.extra.writes {
            if w.cycle >= end {
                w.cycle = end - 1;
            }
        }
        self.frame_start = end;
        // CIA-timed songs FOLLOW the latch live: players reprogram it during play
        // (multispeed, tempo ramps). Found on Wizball: the engine sets its rate from
        // the play routine, so a load-time-only read left every song at the 60 Hz
        // default -- audibly "much slower" than the recording. Clamped to sane rates
        // (~25 Hz .. ~1 kHz).
        if self.cia {
            if let Some(l) = self.bus.cia_latch {
                self.frame_cycles = cia_frame_cycles(l);
            }
        }
        Ok(out)
    }

    /// The writes to the tune's second and third SID since the last call, in order:
    /// (chip, write), chip 1 the second SID. [PsidPlayer::play_frame] returns the first
    /// chip's alone. Take them after every frame; left alone, all but the last frame's
    /// are dropped.
    pub fn take_extra_writes(&mut self) -> Vec<(u8, RegWrite)> {
        self.bus.extra.take()
    }

    /// JSR-like call: fake return address to the sentinel, run until PC reaches it.
    fn call(&mut self, addr: u16, a: u8, cap_cycles: u64) -> Result<(), String> {
        let ret = SENTINEL.wrapping_sub(1);
        // Push the return address the way JSR would (hi then lo), below a fresh stack top.
        self.cpu.sp = 0xFD;
        self.bus.ram_write(0x01FD, (ret >> 8) as u8);
        self.bus.ram_write(0x01FC, ret as u8);
        self.cpu.sp = 0xFB;
        self.cpu.pc = addr;
        self.cpu.a = a;
        self.cpu.x = 0;
        self.cpu.y = 0;
        let start = self.cpu.cycles;
        while self.cpu.pc != SENTINEL {
            self.bus.now = (self.cpu.cycles as i64 + self.bus.time_offset).max(0) as u64;
            self.cpu.try_step(&mut self.bus).map_err(|e| format!("CPU stopped: {e}"))?;
            if self.cpu.cycles - start > cap_cycles {
                return Err(format!("routine at ${addr:04X} exceeded {cap_cycles} cycles"));
            }
        }
        Ok(())
    }

    /// Generate a whole trace: `frames` play calls worth of writes (the harness path,
    /// replacing siddump-derived dumps).
    pub fn trace(bytes: &[u8], subsong: u32, frames: u64) -> Result<Vec<RegWrite>, String> {
        let mut p = Self::load(bytes, subsong)?;
        let mut all = Vec::new();
        for _ in 0..frames {
            all.extend(p.play_frame()?);
        }
        Ok(all)
    }
}
