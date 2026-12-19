//! The RSID host (plan-sid-instrument.md phase 5): enough of a C64 to run tunes that
//! install their own interrupt handlers, which is what sample ("digi") playback needs.
//! A second hosting mode beside the PSID subset in lib.rs, which stays untouched.
//!
//! What is modeled, from the public hardware documentation (6526 CIA and 6567/6569 VIC
//! datasheets, the documented memory map and KERNAL entry points). No emulator or
//! player source consulted; see CLAUDE.md "Invariants".
//!
//! - Banking through the processor port at $01 (LORAM/HIRAM/CHAREN): I/O, KERNAL and
//!   BASIC areas appear and disappear over the RAM underneath.
//! - Both CIAs: timers A and B counting CPU cycles (B optionally counting A's
//!   underflows), one-shot and continuous, force-load, and the interrupt control
//!   register with its read-to-acknowledge behavior. CIA 1 drives IRQ, CIA 2 drives NMI
//!   (edge-triggered: one NMI per acknowledge).
//! - The VIC as an interrupt source only: a PAL raster counter (312 lines of 63
//!   cycles), the raster compare, and the interrupt latch/enable registers.
//! - The SID exactly as in the PSID machine: writes recorded with machine-time stamps,
//!   plus a local chip so OSC3/ENV3 reads are live.
//! - The KERNAL as STAND-INS, not the ROM (which we do not ship): the hardware vectors,
//!   the IRQ entry that saves registers and jumps through $0314, the standard exits at
//!   $EA31/$EA81/$FEBC (any address inside the $EA31 handler leads to its exit), and RTS
//!   everywhere else so stray KERNAL calls return.
//!
//! Not modeled: sprites, badlines (the CPU never loses cycles to the VIC), the
//! time-of-day clocks, the serial port, the keyboard (reads as "nothing pressed"), and
//! unstable undocumented opcodes (the CPU core rejects them; the host turns that into an
//! error).
//!
//! Timing is per instruction: timers and the raster advance by each instruction's
//! cycle count and interrupts are taken at instruction boundaries, so a sample write
//! can sit a few cycles off its real position. Inaudible at sample rates of a few kHz.

use crate::psid::Psid;
use mos6502::{Bus, Cpu, I};
use sid_core::trace::RegWrite;
use sid_core::Readback;

use crate::psid::Video;

/// Where the CPU "is" while nothing runs: the init routine returns here and every
/// interrupt handler returns here. The host never executes this address.
const IDLE_PC: u16 = 0xFFF9;

/// Cycle cap for an init routine that never returns AND never produces sound.
const INIT_CAP: u64 = 60_000_000;

/// One 6526 timer pair with its interrupt control register.
#[derive(Default)]
struct Cia {
    latch: [u16; 2],
    counter: [u16; 2],
    ctrl: [u8; 2], // CRA, CRB as written (bit 4, force load, never stored)
    flags: u8,     // ICR data: bit 0 timer A, bit 1 timer B
    mask: u8,      // ICR mask
    regs: [u8; 16],
}

impl Cia {
    fn running(&self, t: usize) -> bool {
        self.ctrl[t] & 0x01 != 0
    }

    /// Timer B counts timer A underflows instead of cycles (CRB bits 5-6 = 10).
    fn b_counts_a(&self) -> bool {
        self.ctrl[1] & 0x60 == 0x40
    }

    /// Advance timer `t` by `n` counts; returns how many times it underflowed. A
    /// counter value of c underflows after c + 1 counts, then reloads from the latch.
    fn count(&mut self, t: usize, n: u64) -> u64 {
        if !self.running(t) || n == 0 {
            return 0;
        }
        let c = self.counter[t] as u64;
        if n <= c {
            self.counter[t] = (c - n) as u16;
            return 0;
        }
        let rem = n - c - 1;
        let period = self.latch[t] as u64 + 1;
        if self.ctrl[t] & 0x08 != 0 {
            // One-shot: stop after the first underflow.
            self.counter[t] = self.latch[t];
            self.ctrl[t] &= !0x01;
            return 1;
        }
        self.counter[t] = (self.latch[t] as u64 - rem % period) as u16;
        1 + rem / period
    }

    fn tick(&mut self, cycles: u64) {
        let a = self.count(0, cycles);
        if a > 0 {
            self.flags |= 0x01;
        }
        let b = if self.b_counts_a() { self.count(1, a) } else { self.count(1, cycles) };
        if b > 0 {
            self.flags |= 0x02;
        }
    }

    fn line(&self) -> bool {
        self.flags & self.mask & 0x1F != 0
    }

    /// Cycles until the next underflow that could raise the line (for idle skipping).
    fn next_event(&self) -> Option<u64> {
        let mut best = None;
        for t in 0..2 {
            if self.running(t) && !(t == 1 && self.b_counts_a()) {
                let c = self.counter[t] as u64 + 1;
                best = Some(best.map_or(c, |b: u64| b.min(c)));
            }
        }
        best
    }

    fn read(&mut self, reg: u8) -> u8 {
        match reg {
            // Ports: nothing pressed, nothing connected.
            0x00 | 0x01 => 0xFF,
            0x04 => self.counter[0] as u8,
            0x05 => (self.counter[0] >> 8) as u8,
            0x06 => self.counter[1] as u8,
            0x07 => (self.counter[1] >> 8) as u8,
            0x0D => {
                // Reading acknowledges: flags clear, the interrupt line releases.
                let v = self.flags | if self.line() { 0x80 } else { 0 };
                self.flags = 0;
                v
            }
            0x0E => self.ctrl[0],
            0x0F => self.ctrl[1],
            _ => self.regs[reg as usize],
        }
    }

    fn write(&mut self, reg: u8, val: u8) {
        match reg {
            0x04 | 0x06 => {
                let t = (reg as usize - 4) / 2;
                self.latch[t] = (self.latch[t] & 0xFF00) | val as u16;
            }
            0x05 | 0x07 => {
                let t = (reg as usize - 4) / 2;
                self.latch[t] = (self.latch[t] & 0x00FF) | (val as u16) << 8;
                // A stopped timer takes the new latch immediately.
                if !self.running(t) {
                    self.counter[t] = self.latch[t];
                }
            }
            0x0D => {
                if val & 0x80 != 0 {
                    self.mask |= val & 0x1F;
                } else {
                    self.mask &= !(val & 0x1F);
                }
            }
            0x0E | 0x0F => {
                let t = reg as usize - 0x0E;
                if val & 0x10 != 0 {
                    self.counter[t] = self.latch[t];
                }
                self.ctrl[t] = val & !0x10;
            }
            _ => self.regs[reg as usize] = val,
        }
    }
}

pub struct RsidBus {
    ram: Box<[u8; 65536]>,
    kernal: Box<[u8; 8192]>,
    port: u8,
    cia1: Cia,
    cia2: Cia,
    vic: [u8; 64],
    raster_cmp: u16,
    vic_flag: bool,
    /// Machine time (absolute chip cycles) of the instruction being executed.
    pub now: u64,
    /// Recorded SID writes, drained by the player.
    pub writes: Vec<RegWrite>,
    /// Whether the tune has written the SID at all (`writes` is emptied every frame).
    pub wrote: bool,
    sid: Readback,
    sid_cycle: u64,
    /// The raster's shape: PAL 312 lines of 63 cycles, NTSC 263 of 65.
    line_cycles: u64,
    frame_lines: u64,
    frame_cycles: u64,
    video: Video,
}

impl RsidBus {
    fn new(video: Video) -> Self {
        let mut bus = RsidBus {
            line_cycles: video.line_cycles(),
            frame_lines: video.lines(),
            frame_cycles: video.frame_cycles(),
            video,
            ram: vec![0u8; 65536].into_boxed_slice().try_into().unwrap(),
            kernal: kernal_stand_in(),
            port: 0x37,
            cia1: Cia::default(),
            cia2: Cia::default(),
            vic: [0; 64],
            // The last line of the frame (PAL: $137).
            raster_cmp: (video.lines() - 1) as u16,
            vic_flag: false,
            now: 0,
            writes: Vec::new(),
            wrote: false,
            sid: Readback::new(),
            sid_cycle: 0,
        };
        // The machine as a tune finds it after the KERNAL has booted: the processor
        // port's data direction, the RAM vectors, and CIA 1 timer A running the 60 Hz
        // system interrupt.
        bus.ram[0x00] = 0x2F;
        for (addr, target) in [(0x0314u16, 0xEA31u16), (0x0316, 0xFE66), (0x0318, 0xFE47)] {
            bus.ram[addr as usize] = target as u8;
            bus.ram[addr as usize + 1] = (target >> 8) as u8;
        }
        bus.cia1.latch[0] = video.cia_default_latch();
        bus.cia1.counter[0] = video.cia_default_latch();
        bus.cia1.ctrl[0] = 0x01;
        bus.cia1.mask = 0x01;
        bus.cia2.latch = [0xFFFF; 2];
        bus.cia2.counter = [0xFFFF; 2];
        bus.vic[0x11] = 0x1B;
        bus
    }

    fn io_visible(&self) -> bool {
        self.port & 0x03 != 0 && self.port & 0x04 != 0
    }

    fn raster_line(&self) -> u16 {
        ((self.now / self.line_cycles) % self.frame_lines) as u16
    }

    fn advance_sid_to(&mut self, t: u64) {
        self.sid.advance(t.saturating_sub(self.sid_cycle));
        self.sid_cycle = self.sid_cycle.max(t);
    }

    /// Advance the timers and the raster by `n` cycles ending at `self.now + n`.
    fn tick(&mut self, n: u64) {
        self.cia1.tick(n);
        self.cia2.tick(n);
        // Did the start of the compare line fall inside (now, now + n]?
        let at = self.raster_cmp as u64 * self.line_cycles;
        if self.raster_cmp < self.frame_lines as u16 && (self.now + n + self.frame_cycles - at) / self.frame_cycles > (self.now + self.frame_cycles - at) / self.frame_cycles {
            self.vic_flag = true;
        }
        self.now += n;
    }

    fn irq_line(&self) -> bool {
        self.cia1.line() || (self.vic_flag && self.vic[0x1A] & 0x01 != 0)
    }

    fn nmi_line(&self) -> bool {
        self.cia2.line()
    }

    /// Cycles until the next thing that could raise an interrupt (idle skipping).
    fn next_event(&self) -> u64 {
        let mut best = self.frame_cycles;
        for c in [self.cia1.next_event(), self.cia2.next_event()].into_iter().flatten() {
            best = best.min(c);
        }
        if self.raster_cmp < self.frame_lines as u16 {
            let at = self.raster_cmp as u64 * self.line_cycles;
            let pos = self.now % self.frame_cycles;
            best = best.min(if at > pos { at - pos } else { at + self.frame_cycles - pos });
        }
        best.max(1)
    }

    fn io_read(&mut self, addr: u16) -> u8 {
        match addr {
            0xD000..=0xD3FF => {
                let reg = (addr & 0x3F) as usize;
                match reg {
                    0x11 => (self.vic[0x11] & 0x7F) | ((self.raster_line() >> 1) & 0x80) as u8,
                    0x12 => self.raster_line() as u8,
                    0x19 => {
                        let f = self.vic_flag as u8;
                        0x70 | f | if f != 0 && self.vic[0x1A] & 0x01 != 0 { 0x80 } else { 0 }
                    }
                    0x1A => self.vic[0x1A] | 0xF0,
                    _ => self.vic[reg],
                }
            }
            0xD400..=0xD7FF => {
                let reg = (addr & 0x1F) as u8;
                if reg == 0x1B || reg == 0x1C {
                    self.advance_sid_to(self.now);
                }
                self.sid.read(reg)
            }
            0xD800..=0xDBFF => self.ram[addr as usize] | 0xF0,
            0xDC00..=0xDCFF => self.cia1.read((addr & 0x0F) as u8),
            0xDD00..=0xDDFF => self.cia2.read((addr & 0x0F) as u8),
            _ => 0,
        }
    }

    fn io_write(&mut self, addr: u16, val: u8) {
        match addr {
            0xD000..=0xD3FF => {
                let reg = (addr & 0x3F) as usize;
                match reg {
                    0x11 => {
                        self.vic[0x11] = val;
                        self.raster_cmp = (self.raster_cmp & 0x00FF) | ((val as u16 & 0x80) << 1);
                    }
                    0x12 => self.raster_cmp = (self.raster_cmp & 0x0100) | val as u16,
                    // Writing a 1 acknowledges the raster interrupt.
                    0x19 => {
                        if val & 0x01 != 0 {
                            self.vic_flag = false;
                        }
                    }
                    0x1A => self.vic[0x1A] = val & 0x0F,
                    _ => self.vic[reg] = val,
                }
            }
            0xD400..=0xD7FF => {
                let reg = (addr & 0x1F) as u8;
                self.writes.push(RegWrite { cycle: self.now, addr: reg, val });
                self.wrote = true;
                self.advance_sid_to(self.now);
                self.sid.write(reg, val);
            }
            0xD800..=0xDBFF => self.ram[addr as usize] = val,
            0xDC00..=0xDCFF => self.cia1.write((addr & 0x0F) as u8, val),
            0xDD00..=0xDDFF => self.cia2.write((addr & 0x0F) as u8, val),
            _ => {}
        }
    }
}

impl Bus for RsidBus {
    fn read(&mut self, addr: u16) -> u8 {
        match addr {
            0x0001 => self.port,
            0xA000..=0xBFFF if self.port & 0x03 == 0x03 => 0x60, // BASIC: RTS everywhere
            0xD000..=0xDFFF if self.io_visible() => self.io_read(addr),
            0xD000..=0xDFFF if self.port & 0x03 != 0 => 0, // character ROM: not shipped
            0xE000..=0xFFFF if self.port & 0x02 != 0 => self.kernal[addr as usize - 0xE000],
            _ => self.ram[addr as usize],
        }
    }

    fn write(&mut self, addr: u16, val: u8) {
        match addr {
            0x0001 => self.port = val,
            0xD000..=0xDFFF if self.io_visible() => self.io_write(addr, val),
            // ROM areas: writes always reach the RAM underneath.
            _ => self.ram[addr as usize] = val,
        }
    }
}

/// The KERNAL stand-in: the documented entry points a tune's interrupt code relies on,
/// each written as the shortest code with the same visible effect, and RTS everywhere
/// else. NOT the ROM.
fn kernal_stand_in() -> Box<[u8; 8192]> {
    let mut rom: Box<[u8; 8192]> = vec![0x60u8; 8192].into_boxed_slice().try_into().unwrap();
    let mut put = |addr: u16, code: &[u8]| rom[addr as usize - 0xE000..addr as usize - 0xE000 + code.len()].copy_from_slice(code);
    // $FF48, the IRQ/BRK entry: save A, X, Y; BRK goes through $0316, an IRQ through $0314.
    put(
        0xFF48,
        &[
            0x48, 0x8A, 0x48, 0x98, 0x48, // PHA TXA PHA TYA PHA
            0xBA, 0xBD, 0x04, 0x01, // TSX; LDA $0104,X
            0x29, 0x10, 0xF0, 0x03, // AND #$10; BEQ +3
            0x6C, 0x16, 0x03, // JMP ($0316)
            0x6C, 0x14, 0x03, // JMP ($0314)
        ],
    );
    // $EA31, the system IRQ handler (keyboard scan, clock): nothing to do here but
    // acknowledge CIA 1 and leave. $EA7E acknowledges; $EA81 restores Y, X, A and returns.
    put(0xEA31, &[0x4C, 0x7E, 0xEA]);
    // Tunes also jump into the MIDDLE of that handler to skip its first steps (seen in
    // the demo sweep: two files leave through $EA7B, the keyboard-scan call just before
    // the acknowledge). Every address between the entry and $EA7E is a NOP, so any such
    // entry slides into the acknowledge-and-return tail instead of hitting an RTS with
    // an interrupt frame on the stack.
    put(0xEA34, &[0xEA; 0xEA7E - 0xEA34]);
    put(0xEA7E, &[0xAD, 0x0D, 0xDC, 0x68, 0xA8, 0x68, 0xAA, 0x68, 0x40]);
    // $FE43, the NMI entry: SEI; JMP ($0318). $FE47, its default target, and $FE66 (BRK):
    // return. $FEBC is the NMI exit tunes jump to: restore Y, X, A; RTI.
    put(0xFE43, &[0x78, 0x6C, 0x18, 0x03]);
    put(0xFE47, &[0x40]);
    put(0xFE66, &[0x40]);
    put(0xFEBC, &[0x68, 0xA8, 0x68, 0xAA, 0x68, 0x40]);
    // Hardware vectors: NMI, RESET (unused), IRQ.
    put(0xFFFA, &[0x43, 0xFE, 0x48, 0xFF, 0x48, 0xFF]);
    rom
}

pub struct RsidPlayer {
    cpu: Cpu,
    bus: RsidBus,
    nmi_seen: bool,
    idle: bool,
    /// Cycles the CPU ran code or entered an interrupt in the last [RsidPlayer::play_frame].
    busy: u64,
    /// The last instruction addresses executed, for the error report when the CPU stops.
    recent: [u16; 16],
    recent_at: usize,
    /// When each IRQ since [RsidPlayer::take_irqs] was taken.
    irqs: Vec<u64>,
    pub header: Psid,
}

impl RsidPlayer {
    /// Load an RSID file and start its init routine for `subsong` (0-based). Init is
    /// NOT run to completion here: it executes in machine time like everything else
    /// (many digi tunes never return from it), so the first frames carry its writes.
    pub fn load(bytes: &[u8], subsong: u32) -> Result<Self, String> {
        Self::load_as(bytes, subsong, Video::Pal)
    }

    /// [RsidPlayer::load] on the machine `video` names.
    pub fn load_as(bytes: &[u8], subsong: u32, video: Video) -> Result<Self, String> {
        let header = Psid::parse_any(bytes)?;
        if subsong >= header.songs {
            return Err(format!("subsong {subsong} out of range (tune has {})", header.songs));
        }
        if header.basic {
            return Err("RSID with the BASIC flag: the tune is a BASIC program, and there is no BASIC here".into());
        }
        let mut bus = RsidBus::new(video);
        let start = header.load_address as usize;
        let data = &bytes[header.data_offset..];
        let n = data.len().min(65536 - start);
        bus.ram[start..start + n].copy_from_slice(&data[..n]);
        // The volume starts at maximum, as in PsidPlayer::load, for an RSID too: a rip
        // that never writes $D418 (the release-049 Beyond Castle Wolfenstein, whose game
        // code set it) is audible on its SOASC recording, so the rig leaves it on.
        bus.write(0xD418, crate::PSID_DEFAULT_VOLUME);
        // The host's write, not the tune's: the check for an init that never plays
        // must not count it.
        bus.wrote = false;
        // Enter init as a JSR from the idle address would.
        let mut cpu = Cpu::new();
        let ret = IDLE_PC.wrapping_sub(1);
        bus.ram[0x01FF] = (ret >> 8) as u8;
        bus.ram[0x01FE] = ret as u8;
        cpu.sp = 0xFD;
        cpu.pc = header.init_address;
        cpu.a = subsong as u8;
        Ok(RsidPlayer { cpu, bus, nmi_seen: false, idle: false, busy: 0, recent: [0; 16], recent_at: 0, irqs: Vec::new(), header })
    }

    pub fn frame_cycles(&self) -> u64 {
        self.bus.frame_cycles
    }

    /// The machine this tune was loaded on.
    pub fn video(&self) -> Video {
        self.bus.video
    }

    pub fn machine_time(&self) -> u64 {
        self.bus.now
    }

    /// The machine times at which the tune's IRQ handler was entered since the last
    /// call: for most tunes, the calls of its player. NMIs (sample playback) are not in it.
    pub fn take_irqs(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.irqs)
    }

    /// Run the machine for one video frame and return the SID writes it made.
    pub fn play_frame(&mut self) -> Result<Vec<RegWrite>, String> {
        let target = self.bus.now + self.bus.frame_cycles;
        self.busy = 0;
        self.run_until(target)?;
        Ok(std::mem::take(&mut self.bus.writes))
    }

    /// Where the CPU stands, for diagnosis: PC, A, X, Y, SP, P.
    pub fn cpu_state(&self) -> (u16, u8, u8, u8, u8, u8) {
        (self.cpu.pc, self.cpu.a, self.cpu.x, self.cpu.y, self.cpu.sp, self.cpu.p)
    }

    /// The RAM byte at `addr` (never I/O or ROM), for diagnosis.
    pub fn peek(&self, addr: u16) -> u8 {
        self.bus.ram[addr as usize]
    }

    /// Cycles of the last [RsidPlayer::play_frame] in which the CPU was not waiting for
    /// an interrupt: handlers, interrupt entry, and a main loop if the tune has one.
    /// Init counts while it still runs. An instruction that crosses the frame's end is
    /// counted whole, so the figure can pass the frame by a few cycles.
    pub fn busy_cycles(&self) -> u64 {
        self.busy
    }

    fn run_until(&mut self, target: u64) -> Result<(), String> {
        while self.bus.now < target {
            if self.cpu.pc == IDLE_PC {
                // Init (or a handler) returned: interrupts on, wait for the next one.
                if !self.idle {
                    self.idle = true;
                    self.cpu.p &= !I;
                }
                let n = self.bus.next_event().min(target - self.bus.now);
                self.bus.tick(n);
            } else {
                let before = self.cpu.cycles;
                let pc = self.cpu.pc;
                // Code run out of a running CIA timer: the timer's value at that cycle is
                // the opcode, which makes an interrupt start on the same cycle of a
                // raster line every time. It needs every bus access on its exact cycle,
                // and this machine times whole instructions (Rawsynth points its NMI at
                // $DC04). Say so, where the wrong opcode would otherwise run astray.
                if matches!(pc, 0xDC04..=0xDC07 | 0xDD04..=0xDD07) && self.bus.io_visible() {
                    return Err(format!("the tune runs code from a CIA timer at ${pc:04X}: a cycle-exact trick this player does not model"));
                }
                self.recent[self.recent_at % 16] = pc;
                self.recent_at += 1;
                if let Err(e) = self.cpu.try_step(&mut self.bus) {
                    let trail: Vec<String> = (0..16).map(|i| format!("{:04X}", self.recent[(self.recent_at + i) % 16])).collect();
                    return Err(format!("CPU stopped: {e}, after {} cycles; $01={:02X}, last addresses {}", self.bus.now, self.bus.port, trail.join(" ")));
                }
                self.busy += self.cpu.cycles - before;
                self.bus.tick(self.cpu.cycles - before);
                // Not `writes.is_empty()`: that list is taken every frame, so a tune that
                // plays from a main loop (init never returns) stopped here at the first
                // quiet moment after INIT_CAP, about a minute in.
                if !self.idle && self.bus.now > INIT_CAP && !self.bus.wrote {
                    return Err(format!("init ran {INIT_CAP} cycles without a single SID write"));
                }
            }
            // Interrupts, at the instruction boundary. NMI is edge-triggered: one per
            // rise of the line, which only falls when the handler reads $DD0D.
            let nmi = self.bus.nmi_line();
            let before = self.cpu.cycles;
            if nmi && !self.nmi_seen {
                self.cpu.nmi(&mut self.bus);
            } else if self.bus.irq_line() {
                self.cpu.irq(&mut self.bus);
                // Kept short: a caller that never asks must not make it grow.
                if self.cpu.cycles != before && self.irqs.len() < 4096 {
                    self.irqs.push(self.bus.now);
                }
            }
            self.nmi_seen = nmi;
            self.busy += self.cpu.cycles - before;
            self.bus.tick(self.cpu.cycles - before);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An RSID image: header + code loaded at $1000, init at $1000, play 0.
    fn rsid(code: &[u8]) -> Vec<u8> {
        let mut b = vec![0u8; 0x7C];
        b[0..4].copy_from_slice(b"RSID");
        b[4..6].copy_from_slice(&2u16.to_be_bytes());
        b[6..8].copy_from_slice(&0x7Cu16.to_be_bytes());
        b[8..10].copy_from_slice(&0x1000u16.to_be_bytes());
        b[10..12].copy_from_slice(&0x1000u16.to_be_bytes());
        b[14..16].copy_from_slice(&1u16.to_be_bytes());
        b[16..18].copy_from_slice(&1u16.to_be_bytes());
        b.extend_from_slice(code);
        b
    }

    #[test]
    fn cia_timer_underflows_every_latch_plus_one_cycles() {
        let mut c = Cia::default();
        c.write(0x04, 99);
        c.write(0x05, 0);
        c.write(0x0D, 0x81);
        c.write(0x0E, 0x11); // force load + start
        c.tick(99);
        assert!(!c.line(), "no underflow before latch + 1 cycles");
        c.tick(1);
        assert!(c.line());
        assert_eq!(c.read(0x0D), 0x81, "flag + line bit");
        assert!(!c.line(), "reading acknowledges");
        c.tick(250);
        assert_eq!(c.read(0x04), 99 - 50, "two more underflows, 50 into the third period");
    }

    #[test]
    fn one_shot_stops_after_one_underflow() {
        let mut c = Cia::default();
        c.write(0x04, 9);
        c.write(0x05, 0);
        c.write(0x0E, 0x19);
        c.tick(1000);
        assert_eq!(c.read(0x0E) & 1, 0);
        assert_eq!(c.read(0x04), 9);
    }

    #[test]
    fn nmi_timer_plays_volume_samples() {
        // init: point the NMI vector at a handler that writes an incrementing nibble
        // to $D418, start CIA 2 timer A at 123 cycles with its NMI enabled, return.
        #[rustfmt::skip]
        let code = [
            0xA9, 0x20, 0x8D, 0x18, 0x03,       // LDA #<handler; STA $0318
            0xA9, 0x10, 0x8D, 0x19, 0x03,       // LDA #>handler; STA $0319
            0xA9, 0x7A, 0x8D, 0x04, 0xDD,       // LDA #122; STA $DD04
            0xA9, 0x00, 0x8D, 0x05, 0xDD,       // LDA #0;   STA $DD05
            0xA9, 0x81, 0x8D, 0x0D, 0xDD,       // LDA #$81; STA $DD0D
            0xA9, 0x11, 0x8D, 0x0E, 0xDD,       // LDA #$11; STA $DD0E
            0x60, 0xEA,                         // RTS
            // $1020 handler:
            0x48,                               // PHA
            0xEE, 0x40, 0x10,                   // INC $1040
            0xAD, 0x40, 0x10, 0x29, 0x0F,       // LDA $1040; AND #$0F
            0x8D, 0x18, 0xD4,                   // STA $D418
            0xAD, 0x0D, 0xDD,                   // LDA $DD0D (acknowledge)
            0x68, 0x40,                         // PLA; RTI
        ];
        let mut p = RsidPlayer::load(&rsid(&code), 0).unwrap();
        let mut writes = Vec::new();
        for _ in 0..5 {
            writes.extend(p.play_frame().unwrap());
        }
        // The host's own volume write comes first, at cycle 0.
        let vol: Vec<&RegWrite> = writes.iter().filter(|w| w.addr == 0x18).skip(1).collect();
        // 5 frames at one sample per 123 cycles.
        let expect = 5 * Video::Pal.frame_cycles() / 123;
        assert!((vol.len() as i64 - expect as i64).abs() <= 2, "{} samples, expected ~{expect}", vol.len());
        let gaps: Vec<u64> = vol.windows(2).map(|w| w[1].cycle - w[0].cycle).collect();
        assert!(gaps.iter().all(|g| (116..=130).contains(g)), "sample spacing {:?}", &gaps[..8]);
        assert!(vol.windows(2).all(|w| w[1].val == (w[0].val + 1) & 0x0F), "nibbles count up");
    }

    #[test]
    fn a_tune_that_plays_from_its_main_loop_runs_past_the_init_cap() {
        // Init never returns: it writes $D400 once and then spins.
        let code = [0xA9, 0x01, 0x8D, 0x00, 0xD4, 0x4C, 0x05, 0x10]; // LDA #1; STA $D400; JMP *
        let mut p = RsidPlayer::load(&rsid(&code), 0).unwrap();
        while p.machine_time() < INIT_CAP + 100_000 {
            p.play_frame().unwrap();
        }
        // One that never writes is still stopped there.
        let mut p = RsidPlayer::load(&rsid(&[0x4C, 0x00, 0x10]), 0).unwrap();
        let stopped = loop {
            match p.play_frame() {
                Ok(_) if p.machine_time() < INIT_CAP + 100_000 => {}
                other => break other,
            }
        };
        assert!(stopped.is_err_and(|e| e.contains("without a single SID write")));
    }

    #[test]
    fn an_rti_in_the_cia_acknowledges_the_nmi_it_returns_from() {
        // Init puts an RTI in $DD0C, points the NMI at a handler that writes $D418 and
        // jumps there, and starts CIA 2 timer A. The RTI's discarded read of $DD0D is
        // the only acknowledge, so without it the first sample is the last.
        #[rustfmt::skip]
        let code = [
            0x78,                               // SEI
            0xA9, 0x40, 0x8D, 0x0C, 0xDD,       // LDA #$40; STA $DD0C
            0xA9, 0x30, 0x8D, 0x18, 0x03,       // LDA #<h; STA $0318
            0xA9, 0x10, 0x8D, 0x19, 0x03,       // LDA #>h; STA $0319
            0xA9, 0x7A, 0x8D, 0x04, 0xDD,       // LDA #122; STA $DD04
            0xA9, 0x00, 0x8D, 0x05, 0xDD,       // LDA #0; STA $DD05
            0xA9, 0x81, 0x8D, 0x0D, 0xDD,       // LDA #$81; STA $DD0D
            0xA9, 0x11, 0x8D, 0x0E, 0xDD,       // LDA #$11; STA $DD0E
            0x60, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA,
            // $1030 handler:
            0x48, 0xA9, 0x0F, 0x8D, 0x18, 0xD4, // PHA; LDA #$0F; STA $D418
            0x68, 0x4C, 0x0C, 0xDD,             // PLA; JMP $DD0C
        ];
        assert_eq!(code[0x30], 0x48);
        let mut p = RsidPlayer::load(&rsid(&code), 0).unwrap();
        let mut samples = 0;
        for _ in 0..5 {
            samples += p.play_frame().unwrap().iter().filter(|w| w.addr == 0x18 && w.cycle > 0).count();
        }
        assert!(samples > 700, "{samples} samples");
    }

    #[test]
    fn code_run_from_a_cia_timer_is_refused_by_name() {
        let code = [0x4C, 0x04, 0xDC]; // JMP $DC04
        let error = RsidPlayer::load(&rsid(&code), 0).unwrap().play_frame().unwrap_err();
        assert!(error.contains("CIA timer at $DC04"), "{error}");
    }

    #[test]
    fn default_system_irq_runs_a_handler_through_0314() {
        // init: hook $0314 with a handler that writes $D400 and exits through $EA31.
        #[rustfmt::skip]
        let code = [
            0x78,                               // SEI
            0xA9, 0x10, 0x8D, 0x14, 0x03,       // LDA #<h; STA $0314
            0xA9, 0x10, 0x8D, 0x15, 0x03,       // LDA #>h; STA $0315
            0x58, 0x60, 0xEA, 0xEA, 0xEA,       // CLI; RTS
            // $1010 handler:
            // (not INC: a read-modify-write hits the register twice on the NMOS part)
            0xA9, 0x01, 0x8D, 0x00, 0xD4,       // LDA #1; STA $D400
            0x4C, 0x31, 0xEA,                   // JMP $EA31
        ];
        let mut p = RsidPlayer::load(&rsid(&code), 0).unwrap();
        let (mut n, mut busy) = (0, 0);
        for _ in 0..50 {
            n += p.play_frame().unwrap().iter().filter(|w| w.addr == 0x00).count();
            busy += p.busy_cycles();
        }
        // 50 PAL frames at the 60 Hz system interrupt.
        assert!((58..=62).contains(&n), "{n} handler runs");
        // The CPU is busy in the handlers alone: tens of cycles a run, the rest is waiting.
        assert!(busy > 20 * n as u64 && busy < 200 * n as u64, "{busy} cycles in {n} runs");
    }

    #[test]
    fn handler_may_leave_through_the_middle_of_the_system_irq() {
        // As above, but the handler exits through $EA7B (the keyboard-scan call just
        // before the acknowledge), as two demo tunes do. It must still acknowledge and
        // return, so the handler keeps being called.
        #[rustfmt::skip]
        let code = [
            0x78,                               // SEI
            0xA9, 0x10, 0x8D, 0x14, 0x03,       // LDA #<h; STA $0314
            0xA9, 0x10, 0x8D, 0x15, 0x03,       // LDA #>h; STA $0315
            0x58, 0x60, 0xEA, 0xEA, 0xEA,       // CLI; RTS
            // $1010 handler:
            0xA9, 0x01, 0x8D, 0x00, 0xD4,       // LDA #1; STA $D400
            0x4C, 0x7B, 0xEA,                   // JMP $EA7B
        ];
        let mut p = RsidPlayer::load(&rsid(&code), 0).unwrap();
        let mut n = 0;
        for _ in 0..50 {
            n += p.play_frame().unwrap().iter().filter(|w| w.addr == 0x00).count();
        }
        assert!((58..=62).contains(&n), "{n} handler runs");
    }
}
