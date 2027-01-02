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
/// Cycles from the end of a timer's underflow cycle to the end of the first instruction
/// that can be followed by its interrupt: the CIA raises its line a cycle after the
/// underflow, and the CPU takes an interrupt only if the line was active before the
/// instruction's last cycle. Tunes that run code from a timer depend on it: all 154 in
/// HVSC 85 run with 2 (2026-12-19).
const CIA_TO_CPU: u64 = 2;

/// The 6510's data direction register at `$00`, as the KERNAL leaves it.
pub(crate) const PORT_DIRECTION: u8 = 0x2F;

/// The bank register a PSID's init or play routine is entered with, by its address, as
/// HVSC's SID file format document gives it: `$37` below `$A000`, `$36` to `$CFFF`,
/// `$34` in the I/O area and `$35` above it.
pub(crate) fn psid_bank(address: u16) -> u8 {
    match address {
        0x0000..=0x9FFF => 0x37,
        0xA000..=0xCFFF => 0x36,
        0xD000..=0xDFFF => 0x34,
        _ => 0x35,
    }
}

/// BRK instructions run with no SID write between them before the host gives up.
const ASTRAY_BRKS: u32 = 1000;

#[derive(Default)]
struct Cia {
    latch: [u16; 2],
    counter: [u16; 2],
    ctrl: [u8; 2], // CRA, CRB as written (bit 4, force load, never stored)
    flags: u8,     // ICR data: bit 0 timer A, bit 1 timer B
    mask: u8,      // ICR mask
    regs: [u8; 16],
    /// The end of the cycle whose underflow last made the interrupt line active.
    raised: u64,
    /// The time-of-day clock: tenths, seconds, minutes, hours, in BCD as the registers
    /// hold them. It counts the mains, not the CPU clock; its alarm is not modeled.
    tod: [u8; 4],
    /// Stopped by a write of the hours until the tenths are written.
    tod_stopped: bool,
    /// What a read of the hours froze, until the tenths are read.
    tod_latch: Option<[u8; 4]>,
    /// CPU cycles in one period of the mains (0: no clock), and those run of this one.
    mains: u64,
    mains_at: u64,
    /// Mains periods counted toward the next tenth.
    mains_count: u8,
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

    /// One period of the mains: the clock moves on a tenth every 5 of them, or every 6
    /// if control register A says the mains is 60 Hz. Lft's Platform Hopping times the
    /// tenths against the CPU to tell which mains it is on.
    fn mains_tick(&mut self) {
        if self.tod_stopped {
            return;
        }
        self.mains_count += 1;
        if self.mains_count < if self.ctrl[0] & 0x80 != 0 { 5 } else { 6 } {
            return;
        }
        self.mains_count = 0;
        let bcd_up = |v: u8| if v & 0x0F == 9 { (v & 0xF0) + 0x10 } else { v + 1 };
        self.tod[0] = (self.tod[0] + 1) % 10;
        if self.tod[0] != 0 {
            return;
        }
        for i in [1, 2] {
            self.tod[i] = bcd_up(self.tod[i]);
            if self.tod[i] != 0x60 {
                return;
            }
            self.tod[i] = 0;
        }
        // Hours run 12, 1 to 11, with bit 7 for the afternoon, which turns at 12.
        let (pm, h) = (self.tod[3] & 0x80, self.tod[3] & 0x1F);
        self.tod[3] = match h {
            0x12 => pm | 0x01,
            0x11 => (pm ^ 0x80) | 0x12,
            _ => pm | bcd_up(h),
        };
    }

    /// Advance `cycles` from `now`.
    fn tick(&mut self, now: u64, cycles: u64) {
        if self.mains != 0 {
            self.mains_at += cycles;
            while self.mains_at >= self.mains {
                self.mains_at -= self.mains;
                self.mains_tick();
            }
        }
        let was = self.line();
        // The first underflow in the span is counter + 1 cycles in.
        let first = [0, 1].map(|t| now + self.counter[t] as u64 + 1);
        let a = self.count(0, cycles);
        if a > 0 {
            self.flags |= 0x01;
        }
        let b = if self.b_counts_a() { self.count(1, a) } else { self.count(1, cycles) };
        if b > 0 {
            self.flags |= 0x02;
        }
        if !was && self.line() {
            let at = if a > 0 && self.mask & 0x01 != 0 { first[0] } else if self.b_counts_a() { now + cycles } else { first[1] };
            self.raised = at;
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
            0x08 => self.tod_latch.take().unwrap_or(self.tod)[0],
            0x09 | 0x0A => self.tod_latch.unwrap_or(self.tod)[reg as usize - 8],
            0x0B => self.tod_latch.insert(self.tod)[3],
            0x0E => self.ctrl[0],
            0x0F => self.ctrl[1],
            _ => self.regs[reg as usize],
        }
    }

    fn write(&mut self, reg: u8, val: u8) {
        match reg {
            // With control register B bit 7 set the write is to the alarm: not kept.
            0x08..=0x0B if self.ctrl[1] & 0x80 == 0 => {
                self.tod[reg as usize - 8] = val & [0x0F, 0x7F, 0x7F, 0x9F][reg as usize - 8];
                match reg {
                    0x0B => self.tod_stopped = true,
                    0x08 => (self.tod_stopped, self.mains_count) = (false, 0),
                    _ => {}
                }
            }
            0x08..=0x0B => {}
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

/// One read of a register of the first SID chip that answers with the chip's state:
/// OSC3 (`$1B`) or ENV3 (`$1C`). See [RsidPlayer::on_sid_read].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SidRead {
    /// Machine time of the read.
    pub cycle: u64,
    /// `0x1B` or `0x1C`.
    pub reg: u8,
    /// What the host's chip answers.
    pub chip: u8,
    /// Interrupts the CPU has entered so far: which call of a player the read is in.
    pub irqs: u64,
}

/// The hook of [RsidPlayer::on_sid_read].
pub type SidReadHook = Box<dyn FnMut(SidRead) -> u8 + Send + Sync>;

pub struct RsidBus {
    sid_read: Option<SidReadHook>,
    irq_count: u64,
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
    /// Inside an instruction, and how many bus accesses it has made (see `access`).
    stepping: bool,
    accesses: u64,
    /// CIA 2's interrupt line, and the rise of it the CPU has yet to answer.
    nmi_high: bool,
    nmi_edge: Option<u64>,
    /// Whether the tune has written the SID at all (`writes` is emptied every frame).
    pub wrote: bool,
    sid: Readback,
    sid_cycle: u64,
    extra: crate::machine::ExtraSids,
    /// The raster's shape: PAL 312 lines of 63 cycles, NTSC 263 of 65.
    line_cycles: u64,
    frame_lines: u64,
    frame_cycles: u64,
    video: Video,
}

impl RsidBus {
    fn new(video: Video) -> Self {
        let mut bus = RsidBus {
            sid_read: None,
            irq_count: 0,
            line_cycles: video.line_cycles(),
            frame_lines: video.lines(),
            frame_cycles: video.frame_cycles(),
            video,
            ram: vec![0u8; 65536].into_boxed_slice().try_into().unwrap(),
            kernal: kernal_stand_in(),
            port: 0x37,
            cia1: Cia { mains: video.mains_cycles(), tod: [0, 0, 0, 0x01], ..Cia::default() },
            cia2: Cia { mains: video.mains_cycles(), tod: [0, 0, 0, 0x01], ..Cia::default() },
            vic: [0; 64],
            // The last line of the frame (PAL: $137).
            raster_cmp: (video.lines() - 1) as u16,
            vic_flag: false,
            now: 0,
            writes: Vec::new(),
            stepping: false,
            accesses: 0,
            nmi_high: false,
            nmi_edge: None,
            wrote: false,
            sid: Readback::new(),
            sid_cycle: 0,
            extra: Default::default(),
        };
        // The machine as a tune finds it after the KERNAL has booted: the processor
        // port's data direction, the RAM vectors, and CIA 1 timer A running the 60 Hz
        // system interrupt.
        bus.ram[0x00] = PORT_DIRECTION;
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
        self.cia1.tick(self.now, n);
        self.cia2.tick(self.now, n);
        self.watch_nmi(self.cia2.raised);
        // Did the start of the compare line fall inside (now, now + n]?
        let at = self.raster_cmp as u64 * self.line_cycles;
        if self.raster_cmp < self.frame_lines as u16 && (self.now + n + self.frame_cycles - at) / self.frame_cycles > (self.now + self.frame_cycles - at) / self.frame_cycles {
            self.vic_flag = true;
        }
        self.now += n;
    }

    fn irq_line(&self) -> bool {
        (self.cia1.line() && self.cia1.raised + CIA_TO_CPU <= self.now) || (self.vic_flag && self.vic[0x1A] & 0x01 != 0)
    }

    /// Whether an NMI is due at the end of an instruction. The CPU keeps the rise of
    /// the line once it has seen it: a handler-less tune that reads $DD0D in the very
    /// instruction the line rises in still gets its NMI (Sky Buster starts that way).
    fn nmi_due(&self) -> bool {
        self.nmi_edge.is_some_and(|at| at + CIA_TO_CPU <= self.now)
    }

    /// Follow CIA 2's line after anything that can move it; `at` is the end of the
    /// cycle that did. One NMI per rise, and the line only falls on a read of $DD0D.
    fn watch_nmi(&mut self, at: u64) {
        let high = self.cia2.line();
        if high && !self.nmi_high {
            self.nmi_edge = Some(at);
        }
        self.nmi_high = high;
    }

    /// Cycles until the next thing that could raise an interrupt (idle skipping).
    fn next_event(&self) -> u64 {
        let mut best = self.frame_cycles;
        for c in [self.cia1.next_event(), self.cia2.next_event()].into_iter().flatten() {
            best = best.min(c);
        }
        // An interrupt raised and not yet seen by the CPU is the nearest event.
        let irq = self.cia1.line().then_some(self.cia1.raised);
        for at in [irq, self.nmi_edge].into_iter().flatten() {
            if at + CIA_TO_CPU > self.now {
                best = best.min(at + CIA_TO_CPU - self.now);
            }
        }
        if self.raster_cmp < self.frame_lines as u16 {
            let at = self.raster_cmp as u64 * self.line_cycles;
            let pos = self.now % self.frame_cycles;
            best = best.min(if at > pos { at - pos } else { at + self.frame_cycles - pos });
        }
        best.max(1)
    }

    fn io_read(&mut self, addr: u16) -> u8 {
        if let Some(val) = self.extra.read(self.now, addr) {
            return val;
        }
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
                    let chip = self.sid.read(reg);
                    let read = SidRead { cycle: self.now, reg, chip, irqs: self.irq_count };
                    return match self.sid_read.as_mut() {
                        Some(hook) => hook(read),
                        None => chip,
                    };
                }
                self.sid.read(reg)
            }
            0xD800..=0xDBFF => self.ram[addr as usize] | 0xF0,
            0xDC00..=0xDCFF => self.cia1.read((addr & 0x0F) as u8),
            0xDD00..=0xDDFF => {
                let v = self.cia2.read((addr & 0x0F) as u8);
                self.watch_nmi(self.now + 1);
                v
            }
            _ => 0,
        }
    }

    fn io_write(&mut self, addr: u16, val: u8) {
        if self.extra.write(self.now, addr, val) {
            self.wrote = true;
            return;
        }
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
            0xDD00..=0xDDFF => {
                self.cia2.write((addr & 0x0F) as u8, val);
                self.watch_nmi(self.now + 1);
            }
            _ => {}
        }
    }
}

impl RsidBus {
    /// One bus access of the instruction being run. The core makes one per cycle, in
    /// order, so every access after the first is a cycle later than the one before:
    /// the timers and the raster a read sees, and the moment a write lands, are those
    /// of its own cycle and not of the instruction's start.
    fn access(&mut self) {
        if self.stepping {
            if self.accesses > 0 {
                self.tick(1);
            }
            self.accesses += 1;
        }
    }

    /// Start timing an instruction's accesses one by one.
    fn begin_step(&mut self) {
        (self.stepping, self.accesses) = (true, 0);
    }

    /// The instruction took `cycles`: advance by those its accesses have not covered.
    fn end_step(&mut self, cycles: u64) {
        self.stepping = false;
        self.tick(cycles.saturating_sub(self.accesses.saturating_sub(1)));
    }
}

impl Bus for RsidBus {
    fn read(&mut self, addr: u16) -> u8 {
        self.access();
        match addr {
            0x0001 => self.port,
            0xA000..=0xBFFF if self.port & 0x03 == 0x03 => 0x60, // BASIC: RTS everywhere
            0xD000..=0xDFFF if self.io_visible() => self.io_read(addr),
            0xD000..=0xDFFF if self.port & 0x03 != 0 => 0, // character ROM: not shipped
            0xE000..=0xFFFF if self.port & 0x02 != 0 => self.kernal[addr as usize - 0xE000],
            _ => self.ram[addr as usize],
        }
    }

    /// A discarded read is a read: it takes its cycle and it acknowledges a CIA.
    fn idle(&mut self, addr: u16) {
        self.read(addr);
    }

    fn write(&mut self, addr: u16, val: u8) {
        self.access();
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
    idle: bool,
    /// Cycles the CPU ran code or entered an interrupt in the last [RsidPlayer::play_frame].
    busy: u64,
    /// The last instruction addresses executed, for the error report when the CPU stops.
    recent: [u16; 16],
    recent_at: usize,
    /// The tune has run code from a CIA's timer registers (see `run_until`).
    timer_code: bool,
    /// BRK instructions run since the last SID write.
    brks: u32,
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
            // [crate::Tune] takes such a file to the BASIC host (basic_host.rs); only a
            // caller of this host by name gets here.
            return Err("RSID with the BASIC flag: the tune is a BASIC program, which the BASIC host plays and this one does not".into());
        }
        let mut bus = RsidBus::new(video);
        let start = header.load_address as usize;
        let data = &bytes[header.data_offset..];
        let n = data.len().min(65536 - start);
        bus.ram[start..start + n].copy_from_slice(&data[..n]);
        // The volume starts at maximum, as in PsidPlayer::load, for an RSID too: a rip
        // that never writes $D418 (the release-049 Beyond Castle Wolfenstein, whose game
        // code set it) is audible on its SOASC recording, so the rig leaves it on.
        bus.sid = Readback::with_model(header.read_model());
        bus.extra = crate::machine::ExtraSids::new(header.extra_read_models());
        bus.write(0xD418, crate::PSID_DEFAULT_VOLUME);
        bus.extra.turn_on(crate::PSID_DEFAULT_VOLUME);
        // The host's write, not the tune's: the check for an init that never plays
        // must not count it.
        bus.wrote = false;
        // A PSID file without a play address runs here too. Its init gets the bank the
        // PSID format sets from the init address, so that code loaded under the BASIC
        // ROM is visible (Kaze's tunes start at $BFF8); an RSID starts at $37.
        if !header.rsid {
            bus.port = psid_bank(header.init_address);
        }
        // Enter init as a JSR from the idle address would.
        let mut cpu = Cpu::new();
        let ret = IDLE_PC.wrapping_sub(1);
        bus.ram[0x01FF] = (ret >> 8) as u8;
        bus.ram[0x01FE] = ret as u8;
        cpu.sp = 0xFD;
        cpu.pc = header.init_address;
        cpu.a = subsong as u8;
        Ok(RsidPlayer { cpu, bus, idle: false, busy: 0, recent: [0; 16], recent_at: 0, timer_code: false, brks: 0, irqs: Vec::new(), header })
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

    /// Watch, and answer, the tune's reads of OSC3 and ENV3 on the first chip: `hook`
    /// gets each read with what the chip would answer and returns what the tune reads.
    /// For measuring a player whose writes depend on those reads; `None` (the default)
    /// is the chip's own answer. The other chips of a tune for several are not hooked.
    pub fn on_sid_read(&mut self, hook: Option<SidReadHook>) {
        self.bus.sid_read = hook;
    }

    /// Run the machine for one video frame and return the SID writes it made.
    pub fn play_frame(&mut self) -> Result<Vec<RegWrite>, String> {
        let target = self.bus.now + self.bus.frame_cycles;
        self.busy = 0;
        self.bus.extra.begin_frame();
        self.run_until(target)?;
        Ok(std::mem::take(&mut self.bus.writes))
    }

    /// [crate::PsidPlayer::take_extra_writes].
    pub fn take_extra_writes(&mut self) -> Vec<(u8, RegWrite)> {
        self.bus.extra.take()
    }

    /// Where the CPU stands, for diagnosis: PC, A, X, Y, SP, P.
    pub fn cpu_state(&self) -> (u16, u8, u8, u8, u8, u8) {
        (self.cpu.pc, self.cpu.a, self.cpu.x, self.cpu.y, self.cpu.sp, self.cpu.p)
    }

    /// The RAM byte at `addr` (never I/O or ROM), for diagnosis.
    pub fn peek(&self, addr: u16) -> u8 {
        self.bus.ram[addr as usize]
    }

    /// `error`, with the likely cause where the tune has run code from a CIA timer.
    fn astray(&self, error: String) -> String {
        // Either it ran there already, or an interrupt vector in RAM points there.
        let in_timer = |v: u16| matches!(v, 0xDC04..=0xDC07 | 0xDD04..=0xDD07);
        let vector = |at: usize| u16::from_le_bytes([self.bus.ram[at], self.bus.ram[at + 1]]);
        if self.timer_code || [0xFFFA, 0xFFFE, 0x0318, 0x0314].into_iter().any(|at| in_timer(vector(at))) {
            format!("the tune runs code from a CIA timer, a cycle-exact trick this player models only in part, and it failed here: {error}")
        } else {
            error
        }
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
                // Code run out of the CIA's timer registers: a running timer's value is
                // the opcode or the jump target, which makes an interrupt's handler start
                // on the same cycle of a raster line whatever instruction it interrupted
                // (Rawsynth points its NMI at $DC04). It needs every bus access on its
                // own cycle, which the machine does, and the CIA's timing to the cycle,
                // which it does only in part: remember it, to explain a later stop.
                if matches!(pc, 0xDC04..=0xDC07 | 0xDD04..=0xDD07) && self.bus.io_visible() {
                    self.timer_code = true;
                }
                self.recent[self.recent_at % 16] = pc;
                self.recent_at += 1;
                let (sid_writes, sp) = (self.bus.writes.len(), self.cpu.sp);
                self.bus.begin_step();
                let step = self.cpu.try_step(&mut self.bus);
                // A BRK is what code that went astray runs most: empty memory is full of
                // them. It is the one instruction of seven cycles that pushes three
                // bytes. No tune runs a thousand without touching the SID.
                if step == Ok(7) && self.cpu.sp == sp.wrapping_sub(3) {
                    self.brks += 1;
                    if self.brks > ASTRAY_BRKS {
                        return Err(self.astray(format!("the tune's code went astray: {ASTRAY_BRKS} BRK instructions run, the last at ${pc:04X}")));
                    }
                }
                if let Err(e) = step {
                    let trail: Vec<String> = (0..16).map(|i| format!("{:04X}", self.recent[(self.recent_at + i) % 16])).collect();
                    return Err(self.astray(format!("CPU stopped: {e}, after {} cycles; $01={:02X}, last addresses {}", self.bus.now, self.bus.port, trail.join(" "))));
                }
                self.busy += self.cpu.cycles - before;
                self.bus.end_step(self.cpu.cycles - before);
                if self.bus.writes.len() != sid_writes {
                    self.brks = 0;
                }
                // Not `writes.is_empty()`: that list is taken every frame, so a tune that
                // plays from a main loop (init never returns) stopped here at the first
                // quiet moment after INIT_CAP, about a minute in.
                if !self.idle && self.bus.now > INIT_CAP && !self.bus.wrote {
                    return Err(format!("init ran {INIT_CAP} cycles without a single SID write"));
                }
            }
            // Interrupts, at the instruction boundary.
            let before = self.cpu.cycles;
            self.bus.begin_step();
            if self.bus.nmi_due() {
                self.bus.nmi_edge = None;
                self.cpu.nmi(&mut self.bus);
            } else if self.bus.irq_line() {
                self.cpu.irq(&mut self.bus);
                // Kept short: a caller that never asks must not make it grow.
                if self.cpu.cycles != before {
                    self.bus.irq_count += 1;
                    if self.irqs.len() < 4096 {
                        self.irqs.push(self.bus.now);
                    }
                }
            }
            self.busy += self.cpu.cycles - before;
            self.bus.end_step(self.cpu.cycles - before);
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
        c.tick(0, 99);
        assert!(!c.line(), "no underflow before latch + 1 cycles");
        c.tick(0, 1);
        assert!(c.line());
        assert_eq!(c.read(0x0D), 0x81, "flag + line bit");
        assert!(!c.line(), "reading acknowledges");
        c.tick(0, 250);
        assert_eq!(c.read(0x04), 99 - 50, "two more underflows, 50 into the third period");
    }

    #[test]
    fn a_hook_sees_and_answers_the_reads_of_osc3_and_env3() {
        // Init returns; the system interrupt's handler copies OSC3 to $D400 and ENV3 to
        // $D401, then leaves through the KERNAL.
        #[rustfmt::skip]
        let code = [
            0xA9, 0x10, 0x8D, 0x14, 0x03, 0xA9, 0x10, 0x8D, 0x15, 0x03, // $0314 = $1010
            0x60, 0xEA, 0xEA, 0xEA, 0xEA, 0xEA,                         // RTS
            // $1010:
            0xAD, 0x1B, 0xD4, 0x8D, 0x00, 0xD4,                         // LDA $D41B; STA $D400
            0xAD, 0x1C, 0xD4, 0x8D, 0x01, 0xD4,                         // LDA $D41C; STA $D401
            0x4C, 0x31, 0xEA,                                           // JMP $EA31
        ];
        fn auto<T: Send + Sync>() {}
        auto::<RsidPlayer>();
        let run = |hooked: bool| {
            let mut p = RsidPlayer::load(&rsid(&code), 0).unwrap();
            let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            if hooked {
                let log = seen.clone();
                p.on_sid_read(Some(Box::new(move |read: SidRead| {
                    log.lock().unwrap().push(read);
                    if read.reg == 0x1B { 0x40 + read.irqs as u8 } else { 0x80 + read.irqs as u8 }
                })));
            }
            let mut writes = Vec::new();
            for _ in 0..3 {
                writes.extend(p.play_frame().unwrap());
            }
            let reads = seen.lock().unwrap().clone();
            (writes, reads)
        };
        let (writes, reads) = run(true);
        assert!(reads.len() >= 4 && reads.len() % 2 == 0, "{reads:?}");
        for pair in reads.chunks(2) {
            assert_eq!((pair[0].reg, pair[1].reg), (0x1B, 0x1C));
            assert_eq!(pair[0].irqs, pair[1].irqs, "one call");
            assert!(pair[1].cycle > pair[0].cycle);
        }
        assert!(reads.windows(3).step_by(2).all(|w| w[2].irqs == w[0].irqs + 1), "a call an interrupt");
        let low: Vec<u8> = writes.iter().filter(|w| w.addr == 0x00).map(|w| w.val).collect();
        let high: Vec<u8> = writes.iter().filter(|w| w.addr == 0x01).map(|w| w.val).collect();
        assert_eq!(low, reads.iter().filter(|r| r.reg == 0x1B).map(|r| 0x40 + r.irqs as u8).collect::<Vec<_>>());
        assert_eq!(high, reads.iter().filter(|r| r.reg == 0x1C).map(|r| 0x80 + r.irqs as u8).collect::<Vec<_>>());
        // Without a hook the tune reads the chip, which is silent here: zeros.
        let (plain, none) = run(false);
        assert!(none.is_empty());
        assert_eq!(plain.len(), writes.len());
        assert!(plain.iter().filter(|w| w.addr <= 0x01).all(|w| w.val == 0));
    }

    #[test]
    fn one_shot_stops_after_one_underflow() {
        let mut c = Cia::default();
        c.write(0x04, 9);
        c.write(0x05, 0);
        c.write(0x0E, 0x19);
        c.tick(0, 1000);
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

    /// `code` with `handler` placed at $1040.
    fn with_handler(code: &[u8], handler: &[u8]) -> Vec<u8> {
        let mut c = code.to_vec();
        assert!(c.len() <= 0x40);
        c.resize(0x40, 0xEA);
        c.extend_from_slice(handler);
        rsid(&c)
    }

    #[test]
    fn a_handler_reached_through_the_cia_timer_registers_runs() {
        // The NMI vector is $DC04. Timer A of CIA 1 holds $404C and timer B $0010, both
        // stopped, so the CPU finds JMP $1040 there.
        #[rustfmt::skip]
        let code = [
            0x78, 0xA9, 0x35, 0x85, 0x01,                               // SEI; LDA #$35; STA $01
            0xA9, 0x4C, 0x8D, 0x04, 0xDC, 0xA9, 0x40, 0x8D, 0x05, 0xDC, // timer A latch $404C
            0xA9, 0x10, 0x8D, 0x06, 0xDC, 0x8D, 0x0E, 0xDC, 0x8D, 0x0F, 0xDC, // B latch $..10; load both
            0xA9, 0x04, 0x8D, 0xFA, 0xFF, 0xA9, 0xDC, 0x8D, 0xFB, 0xFF, // NMI vector $DC04
            0xA9, 0x7A, 0x8D, 0x04, 0xDD, 0xA9, 0x00, 0x8D, 0x05, 0xDD, // CIA 2 timer A: 123 cycles
            0xA9, 0x81, 0x8D, 0x0D, 0xDD, 0xA9, 0x11, 0x8D, 0x0E, 0xDD, // its NMI on; start
            0x4C, 0x38, 0x10,                                           // $1038: JMP $1038
        ];
        assert_eq!(code.len(), 0x3B);
        // PHA; LDA #$0F; STA $D418; LDA $DD0D; PLA; RTI
        let handler = [0x48, 0xA9, 0x0F, 0x8D, 0x18, 0xD4, 0xAD, 0x0D, 0xDD, 0x68, 0x40];
        let mut p = RsidPlayer::load(&with_handler(&code, &handler), 0).unwrap();
        let mut samples = 0;
        for _ in 0..5 {
            samples += p.play_frame().unwrap().iter().filter(|w| w.addr == 0x18 && w.cycle > 0).count();
        }
        assert!(samples > 700, "{samples} samples");
    }

    #[test]
    fn a_read_sees_the_timer_at_the_cycle_of_the_read() {
        // LDA abs reads in its fourth cycle and LDA (zp),Y in its fifth. Between the two
        // reads of the running timer lie the last cycle of the first, the three of
        // STA zp, and four of the second: 8, where reads timed at the start of their
        // instruction would give 7.
        #[rustfmt::skip]
        let code = [
            0xA9, 0x04, 0x85, 0xFB, 0xA9, 0xDC, 0x85, 0xFC, 0xA0, 0x00, // ($FB) = $DC04; LDY #0
            0xA9, 0xFF, 0x8D, 0x04, 0xDC, 0x8D, 0x05, 0xDC,             // latch $FFFF
            0xA9, 0x11, 0x8D, 0x0E, 0xDC,                               // load and start
            0xAD, 0x04, 0xDC, 0x85, 0x02,                               // LDA $DC04; STA $02
            0xB1, 0xFB, 0x85, 0x03,                                     // LDA ($FB),Y; STA $03
            0x8D, 0x18, 0xD4, 0x60,                                     // STA $D418; RTS
        ];
        let mut p = RsidPlayer::load(&rsid(&code), 0).unwrap();
        p.play_frame().unwrap();
        assert_eq!(p.peek(2).wrapping_sub(p.peek(3)), 8);
    }

    #[test]
    fn an_nmi_follows_the_first_instruction_to_end_two_cycles_after_the_underflow() {
        // The main loop is INC abs,X (7 cycles) and JMP (3). The timer's period of 126,
        // less the 45 cycles of the interrupt and its handler, moves the loop on by one
        // cycle each time, so the underflow meets it in every phase. An instruction
        // ends d = 2 to 8 cycles after the underflow; the handler's read of the timer
        // is then 7 (the interrupt), 3 (PHA) and 3 (into LDA) cycles on, and finds
        // 125 - d - 13.
        #[rustfmt::skip]
        let code = [
            0x78, 0xA9, 0x35, 0x85, 0x01,                               // SEI; LDA #$35; STA $01
            0xA9, 0x40, 0x8D, 0xFA, 0xFF, 0xA9, 0x10, 0x8D, 0xFB, 0xFF, // NMI vector $1040
            0xA2, 0x00,                                                 // LDX #0
            0xA9, 0x7D, 0x8D, 0x04, 0xDD, 0xA9, 0x00, 0x8D, 0x05, 0xDD, // CIA 2 timer A: 126 cycles
            0xA9, 0x81, 0x8D, 0x0D, 0xDD, 0xA9, 0x11, 0x8D, 0x0E, 0xDD,
            0xFE, 0x00, 0x20, 0x4C, 0x25, 0x10,                         // $1025: INC $2000,X; JMP $1025
        ];
        assert_eq!(code.len(), 0x2B);
        #[rustfmt::skip]
        let handler = [
            0x48, 0xAD, 0x04, 0xDD,             // PHA; LDA $DD04
            0xA4, 0xFD, 0x99, 0x00, 0x30,       // LDY $FD; STA $3000,Y
            0xE6, 0xFD, 0x8D, 0x18, 0xD4,       // INC $FD; STA $D418
            0xAD, 0x0D, 0xDD, 0x68, 0x40,       // LDA $DD0D; PLA; RTI
        ];
        let mut p = RsidPlayer::load(&with_handler(&code, &handler), 0).unwrap();
        for _ in 0..5 {
            p.play_frame().unwrap();
        }
        let mut seen: Vec<u8> = (0..256u16).map(|i| p.peek(0x3000 + i)).collect();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen, (104..=110).collect::<Vec<u8>>());
    }

    #[test]
    fn code_that_went_astray_is_stopped_and_a_timer_trick_is_named() {
        // JMP $DC04 with nothing set up: the timer registers read 0, a BRK, and so does
        // the memory the system's handler returns to.
        let code = [0x78, 0xA9, 0x35, 0x85, 0x01, 0x4C, 0x04, 0xDC];
        let mut p = RsidPlayer::load(&rsid(&code), 0).unwrap();
        let error = (0..50).find_map(|_| p.play_frame().err()).expect("an error");
        assert!(error.contains("runs code from a CIA timer") && error.contains("went astray"), "{error}");
    }

    #[test]
    fn the_time_of_day_clock_counts_tenths_from_the_mains() {
        let mut c = Cia { mains: 1000, ..Cia::default() };
        // 60 Hz is the setting at reset: six periods to the tenth.
        c.tick(0, 5999);
        assert_eq!(c.read(0x08), 0);
        c.tick(0, 1);
        assert_eq!(c.read(0x08), 1);
        // Told the mains is 50 Hz: five.
        c.write(0x0E, 0x80);
        c.tick(0, 5000);
        assert_eq!(c.read(0x08), 2);
        // A write of the hours stops it until the tenths are written.
        c.write(0x0B, 0x11);
        c.write(0x0A, 0x59);
        c.write(0x09, 0x59);
        c.tick(0, 50_000);
        assert_eq!(c.read(0x08), 2);
        c.write(0x08, 9);
        c.tick(0, 5000);
        assert_eq!([c.read(0x0B), c.read(0x0A), c.read(0x09), c.read(0x08)], [0x92, 0, 0, 0], "11:59:59.9 am turns to 12 pm");
        // A read of the hours holds the others until the tenths are read.
        assert_eq!(c.read(0x0B), 0x92);
        c.tick(0, 5000);
        assert_eq!(c.read(0x08), 0);
        assert_eq!(c.read(0x08), 1);
    }

    #[test]
    fn a_psid_without_a_play_address_is_entered_with_its_bank() {
        // Init at $BFF8, under the BASIC ROM: it writes the volume and returns.
        let mut image = rsid(&[]);
        image[0..4].copy_from_slice(b"PSID");
        image[8..10].copy_from_slice(&0xBFF8u16.to_be_bytes());
        image[10..12].copy_from_slice(&0xBFF8u16.to_be_bytes());
        image.extend_from_slice(&[0xA9, 0x0A, 0x8D, 0x18, 0xD4, 0x60]);
        let mut p = RsidPlayer::load(&image, 0).unwrap();
        let writes = p.play_frame().unwrap();
        assert!(writes.iter().any(|w| w.addr == 0x18 && w.val == 0x0A), "{writes:?}");
        assert_eq!([psid_bank(0x1000), psid_bank(0xBFF8), psid_bank(0xC000), psid_bank(0xD000), psid_bank(0xE000)], [0x37, 0x36, 0x36, 0x34, 0x35]);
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
