//! NMOS 6502 CPU core, written fresh from the public instruction-set documentation
//! (datasheets, the 6502.org references, the documented decimal-mode behavior). No
//! existing emulator or player source consulted; acceptance is the Klaus Dormann
//! functional test suite run as opaque test data (see tests/dormann.rs).
//!
//! Scope: all 151 documented opcodes, NMOS decimal mode (including its documented flag
//! quirks), the documented address-wrap bugs (JMP indirect, zero-page indexing), NMOS
//! read-modify-write double-write, and per-instruction cycle counts with page-cross and
//! branch penalties. The STABLE undocumented opcodes are implemented (the NOP family,
//! SLO/RLA/SRE/RRA/DCP/ISC, SAX, LAX, LAS, ANC, ALR, ARR, SBX, and the second SBC),
//! from their published descriptions ("NMOS 6510 Unintended Opcodes" and the 6502.org
//! references): real tunes use them (measured: 3 of 374 in the first RSID coverage
//! sweep). Of the unstable ones, ANE and LXA are implemented with a fixed constant
//! (exact for the operands programs use them with, see UNSTABLE_MAGIC), and SHA, SHX, SHY
//! and TAS from their description (exact where the index does not cross a page). The
//! JAM opcodes, which halt the chip, are not: [Cpu::try_step] returns them as an
//! [Unimplemented], [Cpu::step] panics with its message.
//!
//! The core is deterministic and bus-agnostic: the SID player's bus will trap
//! $D400-$D41C writes and timestamp them with `Cpu::cycles`.

/// Memory bus. Reads take `&mut self` because real buses have side effects.
pub trait Bus {
    fn read(&mut self, addr: u16) -> u8;
    fn write(&mut self, addr: u16, val: u8);
    /// A cycle in which the chip reads `addr` and discards the value. Every cycle of
    /// the 6502 is a bus access, and with these the core makes all of them, in order:
    /// a bus that counts accesses knows the cycle each one falls on. The default does
    /// nothing, which suits a bus with no read side effects and no clock of its own.
    fn idle(&mut self, _addr: u16) {}
}

/// Flat 64 KB RAM: the PSID player's machine model and the test harness bus.
pub struct FlatRam(pub Box<[u8; 65536]>);

impl FlatRam {
    pub fn new() -> Self {
        FlatRam(vec![0u8; 65536].into_boxed_slice().try_into().unwrap())
    }
}

impl Default for FlatRam {
    fn default() -> Self {
        Self::new()
    }
}

impl Bus for FlatRam {
    fn read(&mut self, addr: u16) -> u8 {
        self.0[addr as usize]
    }
    fn write(&mut self, addr: u16, val: u8) {
        self.0[addr as usize] = val;
    }
}

// Status flags. Bit 5 (U) reads as 1; B is not a stored flag on the NMOS part, it only
// exists in the byte pushed by PHP/BRK (set) vs IRQ/NMI (clear).
pub const C: u8 = 0x01;
pub const Z: u8 = 0x02;
pub const I: u8 = 0x04;
pub const D: u8 = 0x08;
pub const B: u8 = 0x10;
pub const U: u8 = 0x20;
pub const V: u8 = 0x40;
pub const N: u8 = 0x80;

#[derive(Clone, Debug)]
pub struct Cpu {
    pub a: u8,
    pub x: u8,
    pub y: u8,
    pub sp: u8,
    pub pc: u16,
    pub p: u8, // U always set, B always clear in the stored form
    pub cycles: u64,
}

/// The constant ANE and LXA OR into A first. It differs between chips and with
/// temperature; $EE is the value most often reported for the C64's 6510 ("NMOS 6510
/// Unintended Opcodes"). A program that depends on it is not portable between machines.
const UNSTABLE_MAGIC: u8 = 0xEE;

/// An opcode the core does not execute, and where it is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Unimplemented {
    pub opcode: u8,
    pub pc: u16,
}

impl std::fmt::Display for Unimplemented {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "undocumented opcode ${:02X} at ${:04X} halts the processor", self.opcode, self.pc)
    }
}

impl Cpu {
    pub fn new() -> Self {
        Cpu { a: 0, x: 0, y: 0, sp: 0xFD, pc: 0, p: U | I, cycles: 0 }
    }

    /// Hardware reset: vector at $FFFC.
    pub fn reset(&mut self, bus: &mut impl Bus) {
        self.sp = 0xFD;
        self.p = U | I;
        self.pc = self.read16(bus, 0xFFFC);
    }

    /// Maskable interrupt (vector $FFFE); ignored while I is set.
    pub fn irq(&mut self, bus: &mut impl Bus) {
        if self.p & I != 0 {
            return;
        }
        bus.idle(self.pc);
        bus.idle(self.pc);
        self.push16(bus, self.pc);
        self.push(bus, (self.p | U) & !B);
        self.p |= I;
        self.pc = self.read16(bus, 0xFFFE);
        self.cycles += 7;
    }

    /// Non-maskable interrupt (vector $FFFA).
    pub fn nmi(&mut self, bus: &mut impl Bus) {
        bus.idle(self.pc);
        bus.idle(self.pc);
        self.push16(bus, self.pc);
        self.push(bus, (self.p | U) & !B);
        self.p |= I;
        self.pc = self.read16(bus, 0xFFFA);
        self.cycles += 7;
    }

    /// Execute one instruction; returns its cycle count (also added to `self.cycles`).
    /// Panics on an opcode the core does not implement: for tests and tools. A host that
    /// runs code it did not write uses [Cpu::try_step].
    pub fn step(&mut self, bus: &mut impl Bus) -> u32 {
        self.try_step(bus).unwrap_or_else(|e| panic!("{e}"))
    }

    /// [Cpu::step], with an opcode the core does not implement as an error. The CPU is
    /// then left on that opcode, with nothing executed.
    pub fn try_step(&mut self, bus: &mut impl Bus) -> Result<u32, Unimplemented> {
        let pc = self.pc;
        let opcode = self.fetch8(bus);
        let Some(c) = self.exec(opcode, bus) else {
            self.pc = pc;
            return Err(Unimplemented { opcode, pc });
        };
        self.cycles += c as u64;
        Ok(c)
    }

    // ---- fetch / memory helpers --------------------------------------------

    fn fetch8(&mut self, bus: &mut impl Bus) -> u8 {
        let v = bus.read(self.pc);
        self.pc = self.pc.wrapping_add(1);
        v
    }

    fn fetch16(&mut self, bus: &mut impl Bus) -> u16 {
        let lo = self.fetch8(bus) as u16;
        let hi = self.fetch8(bus) as u16;
        hi << 8 | lo
    }

    fn read16(&mut self, bus: &mut impl Bus, addr: u16) -> u16 {
        let lo = bus.read(addr) as u16;
        let hi = bus.read(addr.wrapping_add(1)) as u16;
        hi << 8 | lo
    }

    /// 16-bit read from zero page with the documented zero-page wrap ($FF -> $00).
    fn read16_zp(&mut self, bus: &mut impl Bus, zp: u8) -> u16 {
        let lo = bus.read(zp as u16) as u16;
        let hi = bus.read(zp.wrapping_add(1) as u16) as u16;
        hi << 8 | lo
    }

    fn push(&mut self, bus: &mut impl Bus, v: u8) {
        bus.write(0x0100 | self.sp as u16, v);
        self.sp = self.sp.wrapping_sub(1);
    }

    fn pull(&mut self, bus: &mut impl Bus) -> u8 {
        self.sp = self.sp.wrapping_add(1);
        bus.read(0x0100 | self.sp as u16)
    }

    fn push16(&mut self, bus: &mut impl Bus, v: u16) {
        self.push(bus, (v >> 8) as u8);
        self.push(bus, v as u8);
    }

    fn pull16(&mut self, bus: &mut impl Bus) -> u16 {
        let lo = self.pull(bus) as u16;
        let hi = self.pull(bus) as u16;
        hi << 8 | lo
    }

    // ---- addressing modes ---------------------------------------------------
    // *_r variants return a page-cross penalty cycle (reads only); stores and RMW use
    // the *_w variants with fixed timing.

    fn zp(&mut self, bus: &mut impl Bus) -> u16 {
        self.fetch8(bus) as u16
    }
    fn zpx(&mut self, bus: &mut impl Bus) -> u16 {
        let base = self.fetch8(bus);
        bus.idle(base as u16);
        base.wrapping_add(self.x) as u16
    }
    fn zpy(&mut self, bus: &mut impl Bus) -> u16 {
        let base = self.fetch8(bus);
        bus.idle(base as u16);
        base.wrapping_add(self.y) as u16
    }
    fn abs(&mut self, bus: &mut impl Bus) -> u16 {
        self.fetch16(bus)
    }
    fn absx_r(&mut self, bus: &mut impl Bus) -> (u16, u32) {
        let base = self.fetch16(bus);
        let addr = base.wrapping_add(self.x as u16);
        let p = page_cross(base, addr);
        if p != 0 {
            bus.idle(unfixed(base, addr));
        }
        (addr, p)
    }
    fn absx_w(&mut self, bus: &mut impl Bus) -> u16 {
        let base = self.fetch16(bus);
        let addr = base.wrapping_add(self.x as u16);
        bus.idle(unfixed(base, addr));
        addr
    }
    fn absy_r(&mut self, bus: &mut impl Bus) -> (u16, u32) {
        let base = self.fetch16(bus);
        let addr = base.wrapping_add(self.y as u16);
        let p = page_cross(base, addr);
        if p != 0 {
            bus.idle(unfixed(base, addr));
        }
        (addr, p)
    }
    fn absy_w(&mut self, bus: &mut impl Bus) -> u16 {
        let base = self.fetch16(bus);
        let addr = base.wrapping_add(self.y as u16);
        bus.idle(unfixed(base, addr));
        addr
    }
    fn indx(&mut self, bus: &mut impl Bus) -> u16 {
        let zp = self.fetch8(bus);
        bus.idle(zp as u16);
        self.read16_zp(bus, zp.wrapping_add(self.x))
    }
    fn indy_r(&mut self, bus: &mut impl Bus) -> (u16, u32) {
        let zp = self.fetch8(bus);
        let base = self.read16_zp(bus, zp);
        let addr = base.wrapping_add(self.y as u16);
        let p = page_cross(base, addr);
        if p != 0 {
            bus.idle(unfixed(base, addr));
        }
        (addr, p)
    }
    fn indy_w(&mut self, bus: &mut impl Bus) -> u16 {
        let zp = self.fetch8(bus);
        let base = self.read16_zp(bus, zp);
        let addr = base.wrapping_add(self.y as u16);
        bus.idle(unfixed(base, addr));
        addr
    }

    // ---- flag / ALU helpers -------------------------------------------------

    fn set(&mut self, flag: u8, on: bool) {
        if on {
            self.p |= flag;
        } else {
            self.p &= !flag;
        }
    }

    fn setzn(&mut self, v: u8) -> u8 {
        self.set(Z, v == 0);
        self.set(N, v & 0x80 != 0);
        v
    }

    fn adc(&mut self, m: u8) {
        let a = self.a as u16;
        let m16 = m as u16;
        let cin = (self.p & C) as u16;
        let bin = a + m16 + cin;
        if self.p & D == 0 {
            self.set(C, bin > 0xFF);
            self.set(V, !(a ^ m16) & (a ^ bin) & 0x80 != 0);
            self.a = self.setzn(bin as u8);
        } else {
            // NMOS decimal: Z from the binary sum; N and V from the intermediate
            // high-nibble result; C from the decimal carry (documented quirks).
            self.set(Z, bin as u8 == 0);
            let mut lo = (a & 0x0F) + (m16 & 0x0F) + cin;
            if lo > 9 {
                lo += 6;
            }
            let mut hi = (a >> 4) + (m16 >> 4) + u16::from(lo > 0x0F);
            self.set(N, hi & 0x08 != 0);
            self.set(V, !(a ^ m16) & (a ^ (hi << 4)) & 0x80 != 0);
            if hi > 9 {
                hi += 6;
            }
            self.set(C, hi > 0x0F);
            self.a = ((hi & 0x0F) << 4) as u8 | (lo & 0x0F) as u8;
        }
    }

    fn sbc(&mut self, m: u8) {
        let a = self.a as u16;
        let m16 = m as u16;
        let borrow = 1 - (self.p & C) as u16;
        let bin = a.wrapping_sub(m16).wrapping_sub(borrow);
        // NMOS decimal SBC: ALL flags reflect the binary computation; only A is
        // decimal-adjusted (documented behavior).
        self.set(C, a >= m16 + borrow);
        self.set(V, (a ^ m16) & (a ^ bin) & 0x80 != 0);
        self.setzn(bin as u8);
        if self.p & D == 0 {
            self.a = bin as u8;
        } else {
            let mut lo = (a & 0x0F).wrapping_sub(m16 & 0x0F).wrapping_sub(borrow);
            let mut hi = (a >> 4).wrapping_sub(m16 >> 4);
            if lo & 0x10 != 0 {
                lo = lo.wrapping_sub(6);
                hi = hi.wrapping_sub(1);
            }
            if hi & 0x10 != 0 {
                hi = hi.wrapping_sub(6);
            }
            self.a = ((hi & 0x0F) << 4) as u8 | (lo & 0x0F) as u8;
        }
    }

    /// ARR (undocumented $6B): AND, then rotate right through the adder, so C and V
    /// come out of bits 6 and 5; in decimal mode the adder's BCD fixup also applies.
    fn arr(&mut self, m: u8) {
        let t = self.a & m;
        let cin = self.p & C;
        let mut r = t >> 1 | cin << 7;
        if self.p & D == 0 {
            self.setzn(r);
            self.set(C, r & 0x40 != 0);
            self.set(V, (r >> 6 ^ r >> 5) & 1 != 0);
        } else {
            self.set(N, cin != 0);
            self.set(Z, r == 0);
            self.set(V, (t ^ r) & 0x40 != 0);
            if (t & 0x0F) + (t & 0x01) > 5 {
                r = (r & 0xF0) | (r.wrapping_add(6) & 0x0F);
            }
            let carry = (t as u16 & 0xF0) + (t as u16 & 0x10) > 0x50;
            if carry {
                r = r.wrapping_add(0x60);
            }
            self.set(C, carry);
        }
        self.a = r;
    }

    fn cmp(&mut self, reg: u8, m: u8) {
        self.set(C, reg >= m);
        self.setzn(reg.wrapping_sub(m));
    }

    fn bit(&mut self, m: u8) {
        self.set(Z, self.a & m == 0);
        self.set(N, m & 0x80 != 0);
        self.set(V, m & 0x40 != 0);
    }

    fn asl(&mut self, v: u8) -> u8 {
        self.set(C, v & 0x80 != 0);
        self.setzn(v << 1)
    }

    fn lsr(&mut self, v: u8) -> u8 {
        self.set(C, v & 0x01 != 0);
        self.setzn(v >> 1)
    }

    fn rol(&mut self, v: u8) -> u8 {
        let cin = self.p & C;
        self.set(C, v & 0x80 != 0);
        self.setzn(v << 1 | cin)
    }

    fn ror(&mut self, v: u8) -> u8 {
        let cin = (self.p & C) << 7;
        self.set(C, v & 0x01 != 0);
        self.setzn(v >> 1 | cin)
    }

    fn branch(&mut self, bus: &mut impl Bus, cond: bool) -> u32 {
        let rel = self.fetch8(bus) as i8;
        if !cond {
            return 2;
        }
        let target = self.pc.wrapping_add(rel as u16);
        let extra = 1 + page_cross(self.pc, target);
        bus.idle(self.pc);
        if extra == 2 {
            bus.idle(unfixed(self.pc, target));
        }
        self.pc = target;
        2 + extra
    }

    /// NMOS read-modify-write: the old value is written back before the new one (real
    /// double write, visible to IO like the SID registers).
    /// The store of SHA, SHX, SHY and TAS: `value & (H + 1)` to `base + index`, where H
    /// is the base's high byte, with the stored value as the high byte when the index
    /// crosses a page. The discarded read comes first, as in any indexed store.
    fn and_high_store(&mut self, bus: &mut impl Bus, base: u16, index: u8, value: u8) {
        let addr = base.wrapping_add(index as u16);
        bus.idle(unfixed(base, addr));
        let v = value & ((base >> 8) as u8).wrapping_add(1);
        let addr = if page_cross(base, addr) != 0 { (v as u16) << 8 | (addr & 0x00FF) } else { addr };
        bus.write(addr, v);
    }

    fn rmw(&mut self, bus: &mut impl Bus, addr: u16, f: fn(&mut Cpu, u8) -> u8) {
        let v = bus.read(addr);
        bus.write(addr, v);
        let r = f(self, v);
        bus.write(addr, r);
    }

    // ---- the opcode map -----------------------------------------------------

    /// None for an opcode that is not implemented.
    fn exec(&mut self, op: u8, bus: &mut impl Bus) -> Option<u32> {
        Some(match op {
            // LDA
            0xA9 => { let m = self.fetch8(bus); self.a = self.setzn(m); 2 }
            0xA5 => { let a = self.zp(bus); let m = bus.read(a); self.a = self.setzn(m); 3 }
            0xB5 => { let a = self.zpx(bus); let m = bus.read(a); self.a = self.setzn(m); 4 }
            0xAD => { let a = self.abs(bus); let m = bus.read(a); self.a = self.setzn(m); 4 }
            0xBD => { let (a, p) = self.absx_r(bus); let m = bus.read(a); self.a = self.setzn(m); 4 + p }
            0xB9 => { let (a, p) = self.absy_r(bus); let m = bus.read(a); self.a = self.setzn(m); 4 + p }
            0xA1 => { let a = self.indx(bus); let m = bus.read(a); self.a = self.setzn(m); 6 }
            0xB1 => { let (a, p) = self.indy_r(bus); let m = bus.read(a); self.a = self.setzn(m); 5 + p }
            // LDX
            0xA2 => { let m = self.fetch8(bus); self.x = self.setzn(m); 2 }
            0xA6 => { let a = self.zp(bus); let m = bus.read(a); self.x = self.setzn(m); 3 }
            0xB6 => { let a = self.zpy(bus); let m = bus.read(a); self.x = self.setzn(m); 4 }
            0xAE => { let a = self.abs(bus); let m = bus.read(a); self.x = self.setzn(m); 4 }
            0xBE => { let (a, p) = self.absy_r(bus); let m = bus.read(a); self.x = self.setzn(m); 4 + p }
            // LDY
            0xA0 => { let m = self.fetch8(bus); self.y = self.setzn(m); 2 }
            0xA4 => { let a = self.zp(bus); let m = bus.read(a); self.y = self.setzn(m); 3 }
            0xB4 => { let a = self.zpx(bus); let m = bus.read(a); self.y = self.setzn(m); 4 }
            0xAC => { let a = self.abs(bus); let m = bus.read(a); self.y = self.setzn(m); 4 }
            0xBC => { let (a, p) = self.absx_r(bus); let m = bus.read(a); self.y = self.setzn(m); 4 + p }
            // STA
            0x85 => { let a = self.zp(bus); bus.write(a, self.a); 3 }
            0x95 => { let a = self.zpx(bus); bus.write(a, self.a); 4 }
            0x8D => { let a = self.abs(bus); bus.write(a, self.a); 4 }
            0x9D => { let a = self.absx_w(bus); bus.write(a, self.a); 5 }
            0x99 => { let a = self.absy_w(bus); bus.write(a, self.a); 5 }
            0x81 => { let a = self.indx(bus); bus.write(a, self.a); 6 }
            0x91 => { let a = self.indy_w(bus); bus.write(a, self.a); 6 }
            // STX / STY
            0x86 => { let a = self.zp(bus); bus.write(a, self.x); 3 }
            0x96 => { let a = self.zpy(bus); bus.write(a, self.x); 4 }
            0x8E => { let a = self.abs(bus); bus.write(a, self.x); 4 }
            0x84 => { let a = self.zp(bus); bus.write(a, self.y); 3 }
            0x94 => { let a = self.zpx(bus); bus.write(a, self.y); 4 }
            0x8C => { let a = self.abs(bus); bus.write(a, self.y); 4 }
            // transfers
            0xAA => { bus.idle(self.pc); self.x = self.setzn(self.a); 2 }
            0xA8 => { bus.idle(self.pc); self.y = self.setzn(self.a); 2 }
            0x8A => { bus.idle(self.pc); self.a = self.setzn(self.x); 2 }
            0x98 => { bus.idle(self.pc); self.a = self.setzn(self.y); 2 }
            0xBA => { bus.idle(self.pc); self.x = self.setzn(self.sp); 2 }
            0x9A => { bus.idle(self.pc); self.sp = self.x; 2 } // TXS sets no flags
            // stack
            0x48 => { bus.idle(self.pc); let a = self.a; self.push(bus, a); 3 }
            0x68 => { bus.idle(self.pc); bus.idle(0x0100 | self.sp as u16); let v = self.pull(bus); self.a = self.setzn(v); 4 }
            0x08 => { bus.idle(self.pc); let p = self.p | B | U; self.push(bus, p); 3 }
            0x28 => { bus.idle(self.pc); bus.idle(0x0100 | self.sp as u16); let v = self.pull(bus); self.p = (v | U) & !B; 4 }
            // AND
            0x29 => { let m = self.fetch8(bus); self.a = self.setzn(self.a & m); 2 }
            0x25 => { let a = self.zp(bus); let m = bus.read(a); self.a = self.setzn(self.a & m); 3 }
            0x35 => { let a = self.zpx(bus); let m = bus.read(a); self.a = self.setzn(self.a & m); 4 }
            0x2D => { let a = self.abs(bus); let m = bus.read(a); self.a = self.setzn(self.a & m); 4 }
            0x3D => { let (a, p) = self.absx_r(bus); let m = bus.read(a); self.a = self.setzn(self.a & m); 4 + p }
            0x39 => { let (a, p) = self.absy_r(bus); let m = bus.read(a); self.a = self.setzn(self.a & m); 4 + p }
            0x21 => { let a = self.indx(bus); let m = bus.read(a); self.a = self.setzn(self.a & m); 6 }
            0x31 => { let (a, p) = self.indy_r(bus); let m = bus.read(a); self.a = self.setzn(self.a & m); 5 + p }
            // ORA
            0x09 => { let m = self.fetch8(bus); self.a = self.setzn(self.a | m); 2 }
            0x05 => { let a = self.zp(bus); let m = bus.read(a); self.a = self.setzn(self.a | m); 3 }
            0x15 => { let a = self.zpx(bus); let m = bus.read(a); self.a = self.setzn(self.a | m); 4 }
            0x0D => { let a = self.abs(bus); let m = bus.read(a); self.a = self.setzn(self.a | m); 4 }
            0x1D => { let (a, p) = self.absx_r(bus); let m = bus.read(a); self.a = self.setzn(self.a | m); 4 + p }
            0x19 => { let (a, p) = self.absy_r(bus); let m = bus.read(a); self.a = self.setzn(self.a | m); 4 + p }
            0x01 => { let a = self.indx(bus); let m = bus.read(a); self.a = self.setzn(self.a | m); 6 }
            0x11 => { let (a, p) = self.indy_r(bus); let m = bus.read(a); self.a = self.setzn(self.a | m); 5 + p }
            // EOR
            0x49 => { let m = self.fetch8(bus); self.a = self.setzn(self.a ^ m); 2 }
            0x45 => { let a = self.zp(bus); let m = bus.read(a); self.a = self.setzn(self.a ^ m); 3 }
            0x55 => { let a = self.zpx(bus); let m = bus.read(a); self.a = self.setzn(self.a ^ m); 4 }
            0x4D => { let a = self.abs(bus); let m = bus.read(a); self.a = self.setzn(self.a ^ m); 4 }
            0x5D => { let (a, p) = self.absx_r(bus); let m = bus.read(a); self.a = self.setzn(self.a ^ m); 4 + p }
            0x59 => { let (a, p) = self.absy_r(bus); let m = bus.read(a); self.a = self.setzn(self.a ^ m); 4 + p }
            0x41 => { let a = self.indx(bus); let m = bus.read(a); self.a = self.setzn(self.a ^ m); 6 }
            0x51 => { let (a, p) = self.indy_r(bus); let m = bus.read(a); self.a = self.setzn(self.a ^ m); 5 + p }
            // ADC
            0x69 => { let m = self.fetch8(bus); self.adc(m); 2 }
            0x65 => { let a = self.zp(bus); let m = bus.read(a); self.adc(m); 3 }
            0x75 => { let a = self.zpx(bus); let m = bus.read(a); self.adc(m); 4 }
            0x6D => { let a = self.abs(bus); let m = bus.read(a); self.adc(m); 4 }
            0x7D => { let (a, p) = self.absx_r(bus); let m = bus.read(a); self.adc(m); 4 + p }
            0x79 => { let (a, p) = self.absy_r(bus); let m = bus.read(a); self.adc(m); 4 + p }
            0x61 => { let a = self.indx(bus); let m = bus.read(a); self.adc(m); 6 }
            0x71 => { let (a, p) = self.indy_r(bus); let m = bus.read(a); self.adc(m); 5 + p }
            // SBC
            0xE9 => { let m = self.fetch8(bus); self.sbc(m); 2 }
            0xE5 => { let a = self.zp(bus); let m = bus.read(a); self.sbc(m); 3 }
            0xF5 => { let a = self.zpx(bus); let m = bus.read(a); self.sbc(m); 4 }
            0xED => { let a = self.abs(bus); let m = bus.read(a); self.sbc(m); 4 }
            0xFD => { let (a, p) = self.absx_r(bus); let m = bus.read(a); self.sbc(m); 4 + p }
            0xF9 => { let (a, p) = self.absy_r(bus); let m = bus.read(a); self.sbc(m); 4 + p }
            0xE1 => { let a = self.indx(bus); let m = bus.read(a); self.sbc(m); 6 }
            0xF1 => { let (a, p) = self.indy_r(bus); let m = bus.read(a); self.sbc(m); 5 + p }
            // CMP / CPX / CPY
            0xC9 => { let m = self.fetch8(bus); self.cmp(self.a, m); 2 }
            0xC5 => { let a = self.zp(bus); let m = bus.read(a); self.cmp(self.a, m); 3 }
            0xD5 => { let a = self.zpx(bus); let m = bus.read(a); self.cmp(self.a, m); 4 }
            0xCD => { let a = self.abs(bus); let m = bus.read(a); self.cmp(self.a, m); 4 }
            0xDD => { let (a, p) = self.absx_r(bus); let m = bus.read(a); self.cmp(self.a, m); 4 + p }
            0xD9 => { let (a, p) = self.absy_r(bus); let m = bus.read(a); self.cmp(self.a, m); 4 + p }
            0xC1 => { let a = self.indx(bus); let m = bus.read(a); self.cmp(self.a, m); 6 }
            0xD1 => { let (a, p) = self.indy_r(bus); let m = bus.read(a); self.cmp(self.a, m); 5 + p }
            0xE0 => { let m = self.fetch8(bus); self.cmp(self.x, m); 2 }
            0xE4 => { let a = self.zp(bus); let m = bus.read(a); self.cmp(self.x, m); 3 }
            0xEC => { let a = self.abs(bus); let m = bus.read(a); self.cmp(self.x, m); 4 }
            0xC0 => { let m = self.fetch8(bus); self.cmp(self.y, m); 2 }
            0xC4 => { let a = self.zp(bus); let m = bus.read(a); self.cmp(self.y, m); 3 }
            0xCC => { let a = self.abs(bus); let m = bus.read(a); self.cmp(self.y, m); 4 }
            // BIT
            0x24 => { let a = self.zp(bus); let m = bus.read(a); self.bit(m); 3 }
            0x2C => { let a = self.abs(bus); let m = bus.read(a); self.bit(m); 4 }
            // shifts, accumulator
            0x0A => { bus.idle(self.pc); self.a = self.asl(self.a); 2 }
            0x4A => { bus.idle(self.pc); self.a = self.lsr(self.a); 2 }
            0x2A => { bus.idle(self.pc); self.a = self.rol(self.a); 2 }
            0x6A => { bus.idle(self.pc); self.a = self.ror(self.a); 2 }
            // shifts, memory (RMW)
            0x06 => { let a = self.zp(bus); self.rmw(bus, a, Cpu::asl); 5 }
            0x16 => { let a = self.zpx(bus); self.rmw(bus, a, Cpu::asl); 6 }
            0x0E => { let a = self.abs(bus); self.rmw(bus, a, Cpu::asl); 6 }
            0x1E => { let a = self.absx_w(bus); self.rmw(bus, a, Cpu::asl); 7 }
            0x46 => { let a = self.zp(bus); self.rmw(bus, a, Cpu::lsr); 5 }
            0x56 => { let a = self.zpx(bus); self.rmw(bus, a, Cpu::lsr); 6 }
            0x4E => { let a = self.abs(bus); self.rmw(bus, a, Cpu::lsr); 6 }
            0x5E => { let a = self.absx_w(bus); self.rmw(bus, a, Cpu::lsr); 7 }
            0x26 => { let a = self.zp(bus); self.rmw(bus, a, Cpu::rol); 5 }
            0x36 => { let a = self.zpx(bus); self.rmw(bus, a, Cpu::rol); 6 }
            0x2E => { let a = self.abs(bus); self.rmw(bus, a, Cpu::rol); 6 }
            0x3E => { let a = self.absx_w(bus); self.rmw(bus, a, Cpu::rol); 7 }
            0x66 => { let a = self.zp(bus); self.rmw(bus, a, Cpu::ror); 5 }
            0x76 => { let a = self.zpx(bus); self.rmw(bus, a, Cpu::ror); 6 }
            0x6E => { let a = self.abs(bus); self.rmw(bus, a, Cpu::ror); 6 }
            0x7E => { let a = self.absx_w(bus); self.rmw(bus, a, Cpu::ror); 7 }
            // INC / DEC (RMW)
            0xE6 => { let a = self.zp(bus); self.rmw(bus, a, |c, v| c.setzn(v.wrapping_add(1))); 5 }
            0xF6 => { let a = self.zpx(bus); self.rmw(bus, a, |c, v| c.setzn(v.wrapping_add(1))); 6 }
            0xEE => { let a = self.abs(bus); self.rmw(bus, a, |c, v| c.setzn(v.wrapping_add(1))); 6 }
            0xFE => { let a = self.absx_w(bus); self.rmw(bus, a, |c, v| c.setzn(v.wrapping_add(1))); 7 }
            0xC6 => { let a = self.zp(bus); self.rmw(bus, a, |c, v| c.setzn(v.wrapping_sub(1))); 5 }
            0xD6 => { let a = self.zpx(bus); self.rmw(bus, a, |c, v| c.setzn(v.wrapping_sub(1))); 6 }
            0xCE => { let a = self.abs(bus); self.rmw(bus, a, |c, v| c.setzn(v.wrapping_sub(1))); 6 }
            0xDE => { let a = self.absx_w(bus); self.rmw(bus, a, |c, v| c.setzn(v.wrapping_sub(1))); 7 }
            0xE8 => { bus.idle(self.pc); self.x = self.setzn(self.x.wrapping_add(1)); 2 }
            0xC8 => { bus.idle(self.pc); self.y = self.setzn(self.y.wrapping_add(1)); 2 }
            0xCA => { bus.idle(self.pc); self.x = self.setzn(self.x.wrapping_sub(1)); 2 }
            0x88 => { bus.idle(self.pc); self.y = self.setzn(self.y.wrapping_sub(1)); 2 }
            // jumps and returns
            0x4C => { self.pc = self.fetch16(bus); 3 }
            0x6C => {
                // JMP indirect with the documented page-wrap bug: the high byte is
                // fetched from the start of the same page when the pointer ends in $FF.
                let ptr = self.fetch16(bus);
                let lo = bus.read(ptr) as u16;
                let hi = bus.read((ptr & 0xFF00) | (ptr.wrapping_add(1) & 0x00FF)) as u16;
                self.pc = hi << 8 | lo;
                5
            }
            0x20 => {
                // The return address is pushed between the two operand fetches.
                let lo = self.fetch8(bus) as u16;
                bus.idle(0x0100 | self.sp as u16);
                self.push16(bus, self.pc); // the address of the last byte of JSR
                let hi = self.fetch8(bus) as u16;
                self.pc = hi << 8 | lo;
                6
            }
            // The discarded read of the byte after a one-byte opcode matters where that
            // byte is a register: sample players put an RTI in $DD0C (the serial register)
            // and jump to it, so that the read of $DD0D acknowledges the NMI (Sky Buster).
            0x60 => {
                bus.idle(self.pc);
                bus.idle(0x0100 | self.sp as u16);
                self.pc = self.pull16(bus);
                bus.idle(self.pc);
                self.pc = self.pc.wrapping_add(1);
                6
            }
            0x40 => {
                bus.idle(self.pc);
                bus.idle(0x0100 | self.sp as u16);
                let p = self.pull(bus);
                self.p = (p | U) & !B;
                self.pc = self.pull16(bus);
                6
            }
            0x00 => {
                // BRK pushes PC+2 (the byte after the padding byte) and P with B set.
                // The NMOS part does not clear D.
                bus.idle(self.pc);
                let ret = self.pc.wrapping_add(1);
                self.push16(bus, ret);
                let p = self.p | B | U;
                self.push(bus, p);
                self.p |= I;
                self.pc = self.read16(bus, 0xFFFE);
                7
            }
            // branches
            0x10 => { let c = self.p & N == 0; self.branch(bus, c) }
            0x30 => { let c = self.p & N != 0; self.branch(bus, c) }
            0x50 => { let c = self.p & V == 0; self.branch(bus, c) }
            0x70 => { let c = self.p & V != 0; self.branch(bus, c) }
            0x90 => { let c = self.p & C == 0; self.branch(bus, c) }
            0xB0 => { let c = self.p & C != 0; self.branch(bus, c) }
            0xD0 => { let c = self.p & Z == 0; self.branch(bus, c) }
            0xF0 => { let c = self.p & Z != 0; self.branch(bus, c) }
            // flag ops
            0x18 => { bus.idle(self.pc); self.p &= !C; 2 }
            0x38 => { bus.idle(self.pc); self.p |= C; 2 }
            0x58 => { bus.idle(self.pc); self.p &= !I; 2 }
            0x78 => { bus.idle(self.pc); self.p |= I; 2 }
            0xB8 => { bus.idle(self.pc); self.p &= !V; 2 }
            0xD8 => { bus.idle(self.pc); self.p &= !D; 2 }
            0xF8 => { bus.idle(self.pc); self.p |= D; 2 }
            0xEA => { bus.idle(self.pc); 2 } // NOP
            // ---- undocumented opcodes, the stable ones ------------------------------
            // NOPs. The operand reads are real bus reads (they can acknowledge a CIA).
            0x1A | 0x3A | 0x5A | 0x7A | 0xDA | 0xFA => { bus.idle(self.pc); 2 }
            0x80 | 0x82 | 0x89 | 0xC2 | 0xE2 => { self.fetch8(bus); 2 }
            0x04 | 0x44 | 0x64 => { let a = self.zp(bus); bus.read(a); 3 }
            0x14 | 0x34 | 0x54 | 0x74 | 0xD4 | 0xF4 => { let a = self.zpx(bus); bus.read(a); 4 }
            0x0C => { let a = self.abs(bus); bus.read(a); 4 }
            0x1C | 0x3C | 0x5C | 0x7C | 0xDC | 0xFC => { let (a, p) = self.absx_r(bus); bus.read(a); 4 + p }
            // ANC: AND, then C = N.
            0x0B | 0x2B => { let m = self.fetch8(bus); self.a = self.setzn(self.a & m); self.set(C, self.a & 0x80 != 0); 2 }
            // ALR: AND, then LSR A.
            0x4B => { let m = self.fetch8(bus); self.a = self.lsr(self.a & m); 2 }
            // ARR: AND, then ROR A, with C and V taken from the adder (bits 6 and 6^5).
            0x6B => { let m = self.fetch8(bus); self.arr(m); 2 }
            // SBX: X = (A & X) - imm, flags as CMP.
            0xCB => {
                let m = self.fetch8(bus);
                let t = self.a & self.x;
                self.set(C, t >= m);
                self.x = self.setzn(t.wrapping_sub(m));
                2
            }
            0xEB => { let m = self.fetch8(bus); self.sbc(m); 2 }
            // SAX: store A & X, no flags.
            0x87 => { let a = self.zp(bus); bus.write(a, self.a & self.x); 3 }
            0x97 => { let a = self.zpy(bus); bus.write(a, self.a & self.x); 4 }
            0x8F => { let a = self.abs(bus); bus.write(a, self.a & self.x); 4 }
            0x83 => { let a = self.indx(bus); bus.write(a, self.a & self.x); 6 }
            // LAX: load A and X.
            0xA7 => { let a = self.zp(bus); let m = bus.read(a); self.a = self.setzn(m); self.x = m; 3 }
            0xB7 => { let a = self.zpy(bus); let m = bus.read(a); self.a = self.setzn(m); self.x = m; 4 }
            0xAF => { let a = self.abs(bus); let m = bus.read(a); self.a = self.setzn(m); self.x = m; 4 }
            0xBF => { let (a, p) = self.absy_r(bus); let m = bus.read(a); self.a = self.setzn(m); self.x = m; 4 + p }
            0xA3 => { let a = self.indx(bus); let m = bus.read(a); self.a = self.setzn(m); self.x = m; 6 }
            0xB3 => { let (a, p) = self.indy_r(bus); let m = bus.read(a); self.a = self.setzn(m); self.x = m; 5 + p }
            // ANE and LXA: A is first ORed with a constant that depends on the chip and
            // its temperature. The result is the same on every chip when the operand is
            // 0 or A is $FF, which is how programs use them (LXA #0 clears A and X in two
            // bytes: Barrel Cortex, Sky Buster). Otherwise UNSTABLE_MAGIC stands in.
            0x8B => { let m = self.fetch8(bus); self.a = self.setzn((self.a | UNSTABLE_MAGIC) & self.x & m); 2 }
            // SHA, SHX, SHY, TAS: store a register ANDed with the high byte of the base
            // address plus one. Programs use them where the index does not cross a page
            // (a table cleared with X = 2 and SHX: Skysurfer's player), and there the
            // published description is exact. Where it does cross, the stored value
            // also replaces the high byte of the address, as described; that case is
            // the one that differs between chips and is PROVISIONAL here.
            0x9F => { let (base, y) = (self.fetch16(bus), self.y); let v = self.a & self.x; self.and_high_store(bus, base, y, v); 5 }
            0x93 => {
                let zp = self.fetch8(bus);
                let base = self.read16_zp(bus, zp);
                let v = self.a & self.x;
                self.and_high_store(bus, base, self.y, v);
                6
            }
            0x9E => { let (base, y) = (self.fetch16(bus), self.y); let v = self.x; self.and_high_store(bus, base, y, v); 5 }
            0x9C => { let (base, x) = (self.fetch16(bus), self.x); let v = self.y; self.and_high_store(bus, base, x, v); 5 }
            0x9B => { let (base, y) = (self.fetch16(bus), self.y); self.sp = self.a & self.x; let v = self.sp; self.and_high_store(bus, base, y, v); 5 }
            0xAB => { let m = self.fetch8(bus); self.a = self.setzn((self.a | UNSTABLE_MAGIC) & m); self.x = self.a; 2 }
            // LAS: A = X = SP = memory & SP.
            0xBB => {
                let (a, p) = self.absy_r(bus);
                let m = bus.read(a) & self.sp;
                self.a = self.setzn(m);
                self.x = m;
                self.sp = m;
                4 + p
            }
            // The read-modify-write combinations: the RMW half writes memory (with the
            // NMOS double write), then the result feeds the accumulator operation.
            // Columns x3/x7/xF/xB; the immediate column was taken by the arms above.
            _ if op & 0x03 == 0x03 && op & 0x1C != 0x08 && !matches!(op >> 5, 4 | 5) => {
                let (a, cycles) = match op & 0x1C {
                    0x00 => (self.indx(bus), 8),
                    0x04 => (self.zp(bus), 5),
                    0x0C => (self.abs(bus), 6),
                    0x10 => (self.indy_w(bus), 8),
                    0x14 => (self.zpx(bus), 6),
                    0x18 => (self.absy_w(bus), 7),
                    _ => (self.absx_w(bus), 7),
                };
                let f: fn(&mut Cpu, u8) -> u8 = match op >> 5 {
                    0 => |c, v| { let r = c.asl(v); c.a = c.setzn(c.a | r); r },                 // SLO
                    1 => |c, v| { let r = c.rol(v); c.a = c.setzn(c.a & r); r },                 // RLA
                    2 => |c, v| { let r = c.lsr(v); c.a = c.setzn(c.a ^ r); r },                 // SRE
                    3 => |c, v| { let r = c.ror(v); c.adc(r); r },                               // RRA
                    6 => |c, v| { let r = v.wrapping_sub(1); c.cmp(c.a, r); r },                 // DCP
                    _ => |c, v| { let r = v.wrapping_add(1); c.sbc(r); r },                      // ISC
                };
                self.rmw(bus, a, f);
                cycles
            }
            _ => return None,
        })
    }
}

impl Default for Cpu {
    fn default() -> Self {
        Self::new()
    }
}

/// Where an indexed access lands before the high byte is corrected: the old page with
/// the new low byte. The chip reads there in the cycle it spends on the carry.
fn unfixed(base: u16, addr: u16) -> u16 {
    (base & 0xFF00) | (addr & 0x00FF)
}

fn page_cross(a: u16, b: u16) -> u32 {
    u32::from(a & 0xFF00 != b & 0xFF00)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Assemble-by-hand harness: program at $0200, PC there, run n instructions.
    fn run(prog: &[u8], steps: usize) -> (Cpu, FlatRam) {
        let mut ram = FlatRam::new();
        ram.0[0x0200..0x0200 + prog.len()].copy_from_slice(prog);
        let mut cpu = Cpu::new();
        cpu.pc = 0x0200;
        for _ in 0..steps {
            cpu.step(&mut ram);
        }
        (cpu, ram)
    }

    #[test]
    fn lda_sets_flags() {
        let (cpu, _) = run(&[0xA9, 0x00], 1);
        assert_eq!(cpu.a, 0);
        assert!(cpu.p & Z != 0 && cpu.p & N == 0);
        let (cpu, _) = run(&[0xA9, 0x80], 1);
        assert!(cpu.p & N != 0 && cpu.p & Z == 0);
    }

    #[test]
    fn adc_binary_carry_and_overflow() {
        // 0x7F + 0x01 = 0x80: V set (signed overflow), C clear, N set.
        let (cpu, _) = run(&[0xA9, 0x7F, 0x18, 0x69, 0x01], 3);
        assert_eq!(cpu.a, 0x80);
        assert!(cpu.p & V != 0 && cpu.p & C == 0 && cpu.p & N != 0);
        // 0xFF + 0x01 = 0x00: C set, Z set, V clear.
        let (cpu, _) = run(&[0xA9, 0xFF, 0x18, 0x69, 0x01], 3);
        assert_eq!(cpu.a, 0x00);
        assert!(cpu.p & C != 0 && cpu.p & Z != 0 && cpu.p & V == 0);
    }

    #[test]
    fn adc_decimal_nmos_quirks() {
        // SED; CLC; LDA #$99; ADC #$01 -> A=$00, C=1; Z reflects the BINARY sum ($9A),
        // so Z is CLEAR (the documented NMOS quirk).
        let (cpu, _) = run(&[0xF8, 0x18, 0xA9, 0x99, 0x69, 0x01], 4);
        assert_eq!(cpu.a, 0x00);
        assert!(cpu.p & C != 0);
        assert!(cpu.p & Z == 0, "Z must come from the binary sum");
        // 0x12 + 0x34 = 0x46 decimal.
        let (cpu, _) = run(&[0xF8, 0x18, 0xA9, 0x12, 0x69, 0x34], 4);
        assert_eq!(cpu.a, 0x46);
        assert!(cpu.p & C == 0);
    }

    #[test]
    fn sbc_decimal_adjusts_a_flags_binary() {
        // SED; SEC; LDA #$00; SBC #$01 -> A=$99, borrow (C clear).
        let (cpu, _) = run(&[0xF8, 0x38, 0xA9, 0x00, 0xE9, 0x01], 4);
        assert_eq!(cpu.a, 0x99);
        assert!(cpu.p & C == 0);
        // SED; SEC; LDA #$46; SBC #$12 -> $34.
        let (cpu, _) = run(&[0xF8, 0x38, 0xA9, 0x46, 0xE9, 0x12], 4);
        assert_eq!(cpu.a, 0x34);
        assert!(cpu.p & C != 0);
    }

    #[test]
    fn php_pushes_b_and_u_plp_ignores_them() {
        let (cpu, ram) = run(&[0x08], 1);
        let pushed = ram.0[0x0100 + cpu.sp as usize + 1];
        assert_eq!(pushed & (B | U), B | U, "PHP must push B and U set");
        // PLP with B set in the stack byte must not set B in the stored P.
        let (cpu, _) = run(&[0xA9, 0xFF, 0x48, 0x28], 3); // LDA #$FF, PHA, PLP
        assert_eq!(cpu.p & B, 0);
        assert_ne!(cpu.p & U, 0);
    }

    #[test]
    fn jmp_indirect_page_wrap_bug() {
        let mut ram = FlatRam::new();
        ram.0[0x0200] = 0x6C; // JMP ($02FF)
        ram.0[0x0201] = 0xFF;
        ram.0[0x0202] = 0x02;
        ram.0[0x02FF] = 0x34; // lo
        ram.0[0x0200] = 0x6C; // hi is read from $0200 (same page), NOT $0300
        ram.0[0x0300] = 0x99; // must be ignored
        let mut cpu = Cpu::new();
        cpu.pc = 0x0200;
        cpu.step(&mut ram);
        assert_eq!(cpu.pc, (0x6C_u16 << 8) | 0x34);
    }

    #[test]
    fn zero_page_indexed_wraps() {
        // LDA $FF,X with X=2 reads $01, not $101.
        let mut ram = FlatRam::new();
        ram.0[0x0001] = 0x77;
        ram.0[0x0101] = 0x11;
        ram.0[0x0200..0x0204].copy_from_slice(&[0xA2, 0x02, 0xB5, 0xFF]); // LDX #2; LDA $FF,X
        let mut cpu = Cpu::new();
        cpu.pc = 0x0200;
        cpu.step(&mut ram);
        cpu.step(&mut ram);
        assert_eq!(cpu.a, 0x77);
    }

    /// Counts accesses; memory is all one value, so every opcode runs with the same
    /// operands.
    struct Counting(u8, u64);
    impl Bus for Counting {
        fn read(&mut self, _: u16) -> u8 {
            self.1 += 1;
            self.0
        }
        fn write(&mut self, _: u16, _: u8) {
            self.1 += 1;
        }
        fn idle(&mut self, _: u16) {
            self.1 += 1;
        }
    }

    #[test]
    fn every_cycle_of_every_instruction_is_one_bus_access() {
        // Operands of $FF with X and Y set make every indexed mode cross a page and
        // every branch go backwards; operands of 0 do neither.
        for fill in [0x00u8, 0xFF, 0x80] {
            for op in 0..=255u8 {
                for flags in [0u8, 0xFF] {
                    let mut bus = Counting(fill, 0);
                    let mut cpu = Cpu::new();
                    (cpu.pc, cpu.x, cpu.y, cpu.p) = (0x10FE, 0xFF, 0xFF, flags | U);
                    // The opcode itself comes from the same memory, so run it directly.
                    bus.1 = 1;
                    cpu.pc = cpu.pc.wrapping_add(1);
                    let Some(cycles) = cpu.exec(op, &mut bus) else { continue };
                    assert_eq!(bus.1, cycles as u64, "opcode ${op:02X} with operands ${fill:02X}, flags ${flags:02X}");
                }
            }
        }
        for nmi in [false, true] {
            let mut bus = Counting(0, 0);
            let mut cpu = Cpu::new();
            cpu.p = U;
            if nmi { cpu.nmi(&mut bus) } else { cpu.irq(&mut bus) }
            assert_eq!((bus.1, cpu.cycles), (7, 7));
        }
    }

    #[test]
    fn page_cross_penalties() {
        // LDA $80FF,Y with Y=1 crosses a page: 5 cycles instead of 4.
        let mut ram = FlatRam::new();
        ram.0[0x0200..0x0205].copy_from_slice(&[0xA0, 0x01, 0xB9, 0xFF, 0x80]);
        let mut cpu = Cpu::new();
        cpu.pc = 0x0200;
        cpu.step(&mut ram);
        assert_eq!(cpu.step(&mut ram), 5);
        // Same read without crossing: 4.
        let mut ram = FlatRam::new();
        ram.0[0x0200..0x0205].copy_from_slice(&[0xA0, 0x01, 0xB9, 0x00, 0x80]);
        let mut cpu = Cpu::new();
        cpu.pc = 0x0200;
        cpu.step(&mut ram);
        assert_eq!(cpu.step(&mut ram), 4);
        // Stores never take the penalty: STA $80FF,Y is always 5.
        let mut ram = FlatRam::new();
        ram.0[0x0200..0x0205].copy_from_slice(&[0xA0, 0x01, 0x99, 0xFF, 0x80]);
        let mut cpu = Cpu::new();
        cpu.pc = 0x0200;
        cpu.step(&mut ram);
        assert_eq!(cpu.step(&mut ram), 5);
    }

    #[test]
    fn branch_cycle_penalties() {
        // Not taken: 2. Taken, same page: 3. Taken across a page: 4.
        let mut ram = FlatRam::new();
        ram.0[0x0200..0x0204].copy_from_slice(&[0x18, 0xB0, 0x10, 0xEA]); // CLC; BCS +16
        let mut cpu = Cpu::new();
        cpu.pc = 0x0200;
        cpu.step(&mut ram);
        assert_eq!(cpu.step(&mut ram), 2);
        let mut ram = FlatRam::new();
        ram.0[0x0200..0x0204].copy_from_slice(&[0x38, 0xB0, 0x10, 0xEA]); // SEC; BCS +16
        let mut cpu = Cpu::new();
        cpu.pc = 0x0200;
        cpu.step(&mut ram);
        assert_eq!(cpu.step(&mut ram), 3);
        // From $02F0, BCS +$20 lands at $0313: page crossed -> 4.
        let mut ram = FlatRam::new();
        ram.0[0x02F0..0x02F3].copy_from_slice(&[0x38, 0xB0, 0x20]);
        let mut cpu = Cpu::new();
        cpu.pc = 0x02F0;
        cpu.step(&mut ram);
        assert_eq!(cpu.step(&mut ram), 4);
    }

    #[test]
    fn jsr_rts_roundtrip() {
        // JSR $0280; (at $0280) RTS; next instruction back at $0203.
        let mut ram = FlatRam::new();
        ram.0[0x0200..0x0203].copy_from_slice(&[0x20, 0x80, 0x02]);
        ram.0[0x0280] = 0x60;
        let mut cpu = Cpu::new();
        cpu.pc = 0x0200;
        cpu.step(&mut ram);
        assert_eq!(cpu.pc, 0x0280);
        // JSR pushes the address of its own last byte ($0202).
        let hi = ram.0[0x0100 + cpu.sp.wrapping_add(2) as usize];
        let lo = ram.0[0x0100 + cpu.sp.wrapping_add(1) as usize];
        assert_eq!((hi as u16) << 8 | lo as u16, 0x0202);
        cpu.step(&mut ram);
        assert_eq!(cpu.pc, 0x0203);
    }

    #[test]
    fn brk_and_irq_b_flag_semantics() {
        let mut ram = FlatRam::new();
        ram.0[0xFFFE] = 0x00;
        ram.0[0xFFFF] = 0x80;
        ram.0[0x0200] = 0x00; // BRK
        let mut cpu = Cpu::new();
        cpu.pc = 0x0200;
        cpu.step(&mut ram);
        assert_eq!(cpu.pc, 0x8000);
        let pushed_p = ram.0[0x0100 + cpu.sp.wrapping_add(1) as usize];
        assert_ne!(pushed_p & B, 0, "BRK pushes B set");
        // IRQ pushes B clear.
        let mut ram = FlatRam::new();
        ram.0[0xFFFE] = 0x00;
        ram.0[0xFFFF] = 0x80;
        let mut cpu = Cpu::new();
        cpu.p &= !I;
        cpu.pc = 0x1234;
        cpu.irq(&mut ram);
        assert_eq!(cpu.pc, 0x8000);
        let pushed_p = ram.0[0x0100 + cpu.sp.wrapping_add(1) as usize];
        assert_eq!(pushed_p & B, 0, "IRQ pushes B clear");
        assert_ne!(cpu.p & I, 0);
    }

    #[test]
    fn rmw_double_writes_old_then_new() {
        struct Rec {
            ram: FlatRam,
            writes: Vec<(u16, u8)>,
        }
        impl Bus for Rec {
            fn read(&mut self, a: u16) -> u8 {
                self.ram.read(a)
            }
            fn write(&mut self, a: u16, v: u8) {
                self.writes.push((a, v));
                self.ram.write(a, v);
            }
        }
        let mut bus = Rec { ram: FlatRam::new(), writes: Vec::new() };
        bus.ram.0[0x0040] = 0x05;
        bus.ram.0[0x0200..0x0202].copy_from_slice(&[0xE6, 0x40]); // INC $40
        let mut cpu = Cpu::new();
        cpu.pc = 0x0200;
        cpu.step(&mut bus);
        assert_eq!(bus.writes, vec![(0x0040, 0x05), (0x0040, 0x06)], "NMOS RMW double write");
    }

    #[test]
    fn indexed_indirect_wraps_in_zero_page() {
        // LDA ($FE,X) with X=3: pointer at $01/$02, not $101.
        let mut ram = FlatRam::new();
        ram.0[0x0001] = 0x00;
        ram.0[0x0002] = 0x90;
        ram.0[0x9000] = 0x42;
        ram.0[0x0200..0x0204].copy_from_slice(&[0xA2, 0x03, 0xA1, 0xFE]);
        let mut cpu = Cpu::new();
        cpu.pc = 0x0200;
        cpu.step(&mut ram);
        cpu.step(&mut ram);
        assert_eq!(cpu.a, 0x42);
    }

    #[test]
    fn every_opcode_runs_or_is_reported() {
        let mut reported = Vec::new();
        for opcode in 0..=255u8 {
            let mut ram = FlatRam::new();
            ram.0[0x0200] = opcode;
            let mut cpu = Cpu::new();
            cpu.pc = 0x0200;
            match cpu.try_step(&mut ram) {
                Ok(cycles) => assert!((2..=8).contains(&cycles) && cpu.cycles == cycles as u64, "{opcode:02X}: {cycles}"),
                Err(e) => {
                    assert_eq!(e, Unimplemented { opcode, pc: 0x0200 });
                    assert_eq!((cpu.pc, cpu.cycles), (0x0200, 0), "left on the opcode");
                    reported.push(opcode);
                }
            }
        }
        // The twelve JAMs.
        assert_eq!(reported, [0x02, 0x12, 0x22, 0x32, 0x42, 0x52, 0x62, 0x72, 0x92, 0xB2, 0xD2, 0xF2]);
    }

    #[test]
    fn the_and_high_stores() {
        let run = |code: &[u8], setup: fn(&mut Cpu)| {
            let mut ram = FlatRam::new();
            ram.0[0x0200..0x0200 + code.len()].copy_from_slice(code);
            let mut cpu = Cpu::new();
            cpu.pc = 0x0200;
            setup(&mut cpu);
            let cycles = cpu.step(&mut ram);
            (ram, cpu, cycles)
        };
        // SHX $2130,Y with X = 2, Y = 0: X & $22 = 2 at $2130.
        let (ram, _, cycles) = run(&[0x9E, 0x30, 0x21], |c| (c.x, c.y) = (0x02, 0x00));
        assert_eq!((ram.0[0x2130], cycles), (0x02, 5));
        // SHY $10F0,X with Y = $FF, X = 5: $FF & $11 at $10F5.
        let (ram, _, _) = run(&[0x9C, 0xF0, 0x10], |c| (c.y, c.x) = (0xFF, 0x05));
        assert_eq!(ram.0[0x10F5], 0x11);
        // SHA $3000,Y: A & X & $31.
        let (ram, _, _) = run(&[0x9F, 0x00, 0x30], |c| (c.a, c.x, c.y) = (0xF7, 0x3F, 0x04));
        assert_eq!(ram.0[0x3004], 0xF7 & 0x3F & 0x31);
        // SHA ($80),Y with ($80) = $4000.
        let (mut ram, mut cpu, _) = run(&[], |_| {});
        ram.0[0x0200..0x0202].copy_from_slice(&[0x93, 0x80]);
        ram.0[0x0080..0x0082].copy_from_slice(&[0x00, 0x40]);
        (cpu.pc, cpu.a, cpu.x, cpu.y) = (0x0200, 0xFF, 0xFF, 0x01);
        assert_eq!(cpu.step(&mut ram), 6);
        assert_eq!(ram.0[0x4001], 0x41);
        // TAS $5000,Y: SP = A & X, stored ANDed with $51.
        let (ram, cpu, _) = run(&[0x9B, 0x00, 0x50], |c| (c.a, c.x, c.y) = (0xF3, 0x7E, 0x00));
        assert_eq!((cpu.sp, ram.0[0x5000]), (0x72, 0x72 & 0x51));
        // A page cross puts the value in the high byte: SHX $12F0,Y, Y = $20, X = $FF
        // stores $13 at $1310.
        let (ram, _, _) = run(&[0x9E, 0xF0, 0x12], |c| (c.x, c.y) = (0xFF, 0x20));
        assert_eq!(ram.0[0x1310], 0x13);
    }

    #[test]
    fn stable_undocumented_opcodes() {
        // ANC #$01 after ADC: the Daglish idiom (Stairway to Heaven).
        let (c, _) = run(&[0xA9, 0x83, 0x0B, 0x81], 2);
        assert_eq!((c.a, c.p & C, c.p & N), (0x81, C, N));
        // NOP abs,X as a 3-byte skip (Combat School): the LDA #2 behind it never runs.
        let (c, _) = run(&[0xA9, 0x03, 0xFC, 0xA9, 0x02, 0xEA], 3);
        assert_eq!((c.a, c.pc, c.cycles), (0x03, 0x0206, 2 + 4 + 2));
        // LAX zp / SAX zp.
        let (c, m) = run(&[0xA9, 0x5A, 0x85, 0x10, 0xA7, 0x10, 0xA9, 0xF0, 0x87, 0x11], 5);
        assert_eq!((c.x, m.0[0x11]), (0x5A, 0x50));
        // SLO zp: memory shifts, A ORs it in, C from the shift.
        let (c, m) = run(&[0xA9, 0x81, 0x85, 0x10, 0xA9, 0x01, 0x07, 0x10], 4);
        assert_eq!((m.0[0x10], c.a, c.p & C, c.cycles), (0x02, 0x03, C, 2 + 3 + 2 + 5));
        // DCP zp: memory decrements, flags as CMP against it.
        let (c, m) = run(&[0xA9, 0x05, 0x85, 0x10, 0xC7, 0x10], 3);
        assert_eq!((m.0[0x10], c.a, c.p & C, c.p & Z), (0x04, 0x05, C, 0));
        // ISC zp: memory increments, then SBC.
        let (c, m) = run(&[0xA9, 0x01, 0x85, 0x10, 0xA9, 0x10, 0x38, 0xE7, 0x10], 5);
        assert_eq!((m.0[0x10], c.a), (0x02, 0x0E));
        // SBX: X = (A & X) - imm.
        let (c, _) = run(&[0xA9, 0x0F, 0xA2, 0x3C, 0xCB, 0x04], 3);
        assert_eq!((c.x, c.p & C), (0x08, C));
        // LXA #0 clears A and X whatever the chip's constant; with A = $FF both it and
        // ANE are a plain AND.
        let (c, _) = run(&[0xA9, 0x37, 0xA2, 0x55, 0xAB, 0x00], 3);
        assert_eq!((c.a, c.x, c.p & Z, c.cycles), (0, 0, Z, 6));
        let (c, _) = run(&[0xA9, 0xFF, 0xAB, 0x5A], 2);
        assert_eq!((c.a, c.x), (0x5A, 0x5A));
        let (c, _) = run(&[0xA9, 0xFF, 0xA2, 0x3C, 0x8B, 0x0F], 3);
        assert_eq!((c.a, c.x), (0x0C, 0x3C));
        // ALR and ARR.
        let (c, _) = run(&[0xA9, 0xFF, 0x4B, 0x03], 2);
        assert_eq!((c.a, c.p & C), (0x01, C));
        let (c, _) = run(&[0x38, 0xA9, 0xFF, 0x6B, 0xC0], 3);
        assert_eq!((c.a, c.p & C, c.p & V), (0xE0, C, 0));
    }
}
