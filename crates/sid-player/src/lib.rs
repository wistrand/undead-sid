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

pub mod extract;
pub mod machine;
pub mod midi;
pub mod patch;
pub mod psid;
pub mod recon;
pub mod rsid;
pub mod song;
pub mod stream;
pub mod view;

use machine::C64Bus;
use mos6502::Cpu;
use psid::Psid;
pub use sid_core::trace::RegWrite;

/// PAL frame period in chip cycles (312 lines x 63 cycles).
pub const PAL_FRAME_CYCLES: u64 = 312 * 63;
/// Default CIA timer-A period when a CIA-speed song never writes the latch: the
/// power-on value produces ~60 Hz (the PSID spec's default rate). CONFIRMED against
/// SOASC (2026-07-13): forcing 50 Hz made Wizball's main theme measurably worse
/// (19.3 -> 24.8 dB), so the recordings' rig runs the spec default.
const CIA_DEFAULT_PERIOD: u64 = machine::CIA_DEFAULT_LATCH as u64;
/// `$D418` as the PSID environment leaves it before init: volume 15, no filter mode.
pub const PSID_DEFAULT_VOLUME: u8 = 0x0F;
/// Cycle cap for one init call (unpackers can be slow, runaways must still stop).
const INIT_CAP: u64 = 40_000_000;
/// Cycle cap for one play call, as a multiple of the frame period.
const PLAY_CAP_FRAMES: u64 = 8;
/// The shortest frame either host produces: the fastest rate a CIA-timed
/// PSID may set (about 1 kHz). The RSID host's frames are always a PAL frame.
pub(crate) const MIN_FRAME_CYCLES: u64 = 985;
/// The longest frame, the slowest such rate (about 25 Hz).
const MAX_FRAME_CYCLES: u64 = 40_000;
/// Return-address sentinel for called routines: execution stops when PC lands here.
const SENTINEL: u16 = 0xFFF9;

/// Cycles between play calls under a CIA timer-A latch value, clamped to sane rates.
fn cia_frame_cycles(latch: u16) -> u64 {
    (latch as u64 + 1).clamp(MIN_FRAME_CYCLES, MAX_FRAME_CYCLES)
}

/// A tune on whichever host its file needs: the PSID subset (frame-called play routine)
/// or the RSID machine (interrupt-driven, rsid.rs).
pub enum Tune {
    Psid(PsidPlayer),
    Rsid(rsid::RsidPlayer),
}

impl Tune {
    pub fn load(bytes: &[u8], subsong: u32) -> Result<Self, String> {
        let h = Psid::parse_any(bytes)?;
        if h.rsid || h.play_address == 0 {
            Ok(Tune::Rsid(rsid::RsidPlayer::load(bytes, subsong)?))
        } else {
            Ok(Tune::Psid(PsidPlayer::load(bytes, subsong)?))
        }
    }

    pub fn header(&self) -> &Psid {
        match self {
            Tune::Psid(p) => &p.header,
            Tune::Rsid(p) => &p.header,
        }
    }

    pub fn frame_cycles(&self) -> u64 {
        match self {
            Tune::Psid(p) => p.frame_cycles(),
            Tune::Rsid(p) => p.frame_cycles(),
        }
    }

    pub fn machine_time(&self) -> u64 {
        match self {
            Tune::Psid(p) => p.machine_time(),
            Tune::Rsid(p) => p.machine_time(),
        }
    }

    pub fn play_frame(&mut self) -> Result<Vec<RegWrite>, String> {
        match self {
            Tune::Psid(p) => p.play_frame(),
            Tune::Rsid(p) => p.play_frame(),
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
    /// Machine cycles between play calls (PAL frame, or the CIA period).
    frame_cycles: u64,
    /// Machine time (absolute chip cycles) of the next frame boundary.
    frame_start: u64,
    /// Header metadata for callers (subsong count, name fields).
    pub header: Psid,
}

impl PsidPlayer {
    /// Load a .sid and run its init routine for `subsong` (0-based). The init routine's
    /// register writes are captured (compressed to machine time 0) and delivered as
    /// part of the FIRST [PsidPlayer::play_frame] result.
    pub fn load(bytes: &[u8], subsong: u32) -> Result<Self, String> {
        let header = Psid::parse(bytes)?;
        if subsong >= header.songs {
            return Err(format!("subsong {subsong} out of range (tune has {})", header.songs));
        }
        let mut bus = C64Bus::new();
        bus.load(header.load_address, &bytes[header.data_offset..]);
        let init = header.init_address;
        let cia = header.cia_speed(subsong);
        let mut player = PsidPlayer {
            cpu: Cpu::new(),
            bus,
            play_addr: header.play_address,
            cia,
            frame_cycles: PAL_FRAME_CYCLES,
            frame_start: 0,
            header,
        };
        // The PSID environment starts with the volume at maximum. A rip holds only the
        // music routine; in the original program other code set $D418, and a rip that
        // never writes it (Galway's Parallax) is silent on a chip left at volume 0. The
        // SOASC recording of that file is audible, so the rig that made it does the same.
        mos6502::Bus::write(&mut player.bus, 0xD418, PSID_DEFAULT_VOLUME);
        // Init: A = song (0-based). Its SID writes land at machine time 0.
        player.call(init, subsong as u8, INIT_CAP)?;
        for w in &mut player.bus.writes {
            w.cycle = 0;
        }
        player.bus.restart_time();
        // Speed: the header bit picks VBI (PAL frame) or CIA timer A; a CIA-speed tune
        // normally programs the latch during init.
        if cia {
            player.frame_cycles = player.bus.cia_latch.map_or(CIA_DEFAULT_PERIOD, cia_frame_cycles);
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

    /// Run one frame: advance machine time to the frame boundary, run the play routine,
    /// and return this frame's register writes (absolute machine-time cycles,
    /// monotonic). The first call also carries the init writes at time 0.
    pub fn play_frame(&mut self) -> Result<Vec<RegWrite>, String> {
        // Let the local chip's envelopes/oscillators run up to the frame boundary so
        // OSC3/ENV3 reads inside the play call see live values.
        self.bus.advance_sid_to(self.frame_start);
        // Machine time inside the call = frame start + cycles consumed in the call.
        let cap = self.frame_cycles * PLAY_CAP_FRAMES;
        self.bus.time_offset = self.frame_start as i64 - self.cpu.cycles as i64;
        self.call(self.play_addr, 0, cap)?;
        let end = self.frame_start + self.frame_cycles;
        let mut out = std::mem::take(&mut self.bus.writes);
        for w in &mut out {
            // A play call that overruns its frame spills writes past the boundary;
            // clamp them just inside so the stream's frames stay disjoint (rare).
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
