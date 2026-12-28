//! The PSID machine model: flat 64 KB RAM with two traps.
//!
//! - SID ($D400-$D7FF, mirrored every 32 bytes): writes are recorded as timestamped
//!   events (the product) AND applied to a [sid_core::Readback] advanced along machine
//!   time (the chip without its sound), so reads of OSC3/ENV3 ($1B/$1C) return live values (players
//!   use the noise oscillator as an RNG and poll envelopes).
//! - CIA 1 timer A ($DC04/$DC05): the latch is captured for CIA-speed scheduling. The
//!   rest of the CIA/VIC space behaves as plain RAM (PSID subset; RSID needs more).

use mos6502::Bus;
use sid_core::trace::RegWrite;
use crate::psid::Video;
use sid_core::Readback;

/// CIA 1 timer A's latch as the KERNAL leaves it on a PAL machine (about 60 Hz): what the
/// half of it that a tune does not write still holds.
pub const CIA_DEFAULT_LATCH: u16 = 0x4025;

/// The second and third SID of a tune written for more than one. Their writes are kept
/// apart from the first chip's, so that everything that reads a tune as one chip's
/// register stream (the harness, the extraction) still gets exactly that.
#[derive(Default)]
pub(crate) struct ExtraSids {
    /// Base address, a chip for register reads, and the machine time it has reached.
    chips: Vec<(u16, Readback, u64)>,
    /// (chip, write): chip 1 is the second SID.
    pub(crate) writes: Vec<(u8, RegWrite)>,
    /// Writes before this index are from before the last [ExtraSids::begin_frame].
    mark: usize,
}

impl ExtraSids {
    /// Each chip's base address and what kind it is read as.
    pub(crate) fn new(chips: impl Iterator<Item = (u16, sid_core::ChipModel)>) -> Self {
        ExtraSids { chips: chips.map(|(base, model)| (base, Readback::with_model(model), 0)).collect(), writes: Vec::new(), mark: 0 }
    }

    /// Whether the tune has any.
    #[inline]
    pub(crate) fn any(&self) -> bool {
        !self.chips.is_empty()
    }

    /// Which of them `addr` is in, if any: 32 bytes from each base.
    fn at(&self, addr: u16) -> Option<usize> {
        self.chips.iter().position(|chip| addr & 0xFFE0 == chip.0)
    }

    fn advance(chip: &mut (u16, Readback, u64), now: u64) {
        chip.1.advance(now.saturating_sub(chip.2));
        chip.2 = chip.2.max(now);
    }

    /// A write at machine time `now`; false when `addr` is none of these chips.
    pub(crate) fn write(&mut self, now: u64, addr: u16, val: u8) -> bool {
        let Some(index) = self.at(addr) else { return false };
        let reg = (addr & 0x1F) as u8;
        self.writes.push((index as u8 + 1, RegWrite { cycle: now, addr: reg, val }));
        let chip = &mut self.chips[index];
        Self::advance(chip, now);
        chip.1.write(reg, val);
        true
    }

    pub(crate) fn read(&mut self, now: u64, addr: u16) -> Option<u8> {
        let index = self.at(addr)?;
        let chip = &mut self.chips[index];
        Self::advance(chip, now);
        Some(chip.1.read((addr & 0x1F) as u8))
    }

    /// The volume a host turns on before init, on each chip.
    pub(crate) fn turn_on(&mut self, volume: u8) {
        for index in 0..self.chips.len() {
            let base = self.chips[index].0;
            self.write(0, base + 0x18, volume);
        }
    }

    /// Before a frame's code runs. A caller that never takes the writes must not make
    /// them pile up: those older than the frame before this one are dropped.
    pub(crate) fn begin_frame(&mut self) {
        self.writes.drain(..self.mark);
        self.mark = self.writes.len();
    }

    pub(crate) fn take(&mut self) -> Vec<(u8, RegWrite)> {
        self.mark = 0;
        std::mem::take(&mut self.writes)
    }

    pub(crate) fn restart_time(&mut self) {
        for chip in &mut self.chips {
            chip.2 = 0;
        }
    }
}

pub struct C64Bus {
    ram: Box<[u8; 65536]>,
    /// Recorded SID writes (absolute machine-time cycles), drained per frame.
    pub writes: Vec<RegWrite>,
    /// Machine time of the instruction being executed (set by the player per step).
    pub now: u64,
    /// cpu.cycles -> machine time mapping for the current call.
    pub time_offset: i64,
    /// Last value written to CIA 1 timer A ($DC04 lo / $DC05 hi).
    pub cia_latch: Option<u16>,
    /// Local chip for register reads, advanced lazily along machine time.
    sid: Readback,
    sid_cycle: u64,
    /// The machine: the raster's shape and the timer latch the KERNAL left.
    video: Video,
    pub(crate) extra: ExtraSids,
}

impl C64Bus {
    /// A PAL machine.
    pub fn new() -> Self {
        Self::with_video(Video::Pal)
    }

    pub fn with_video(video: Video) -> Self {
        let mut ram: Box<[u8; 65536]> = vec![0u8; 65536].into_boxed_slice().try_into().unwrap();
        // The VIC's control register as the KERNAL leaves it: screen on, 25 rows. El Joe's
        // play routine waits for $D011 to read $9B, this with the raster past line 255.
        ram[0xD011] = 0x1B;
        C64Bus {
            video,
            ram,
            writes: Vec::new(),
            now: 0,
            time_offset: 0,
            cia_latch: None,
            sid: Readback::new(),
            sid_cycle: 0,
            extra: ExtraSids::default(),
        }
    }

    /// The chip a read of OSC3 answers as: an 8580 unless this says otherwise. Before any
    /// write, as it starts that chip anew.
    pub fn set_read_model(&mut self, model: sid_core::ChipModel) {
        self.sid = Readback::with_model(model);
        self.sid_cycle = 0;
    }

    /// Copy tune data into RAM at the load address.
    pub fn load(&mut self, addr: u16, data: &[u8]) {
        let start = addr as usize;
        let n = data.len().min(65536 - start);
        self.ram[start..start + n].copy_from_slice(&data[..n]);
    }

    /// Direct RAM write (player internals: fake return addresses).
    pub fn ram_write(&mut self, addr: u16, val: u8) {
        self.ram[addr as usize] = val;
    }

    /// Machine time starts at 0 again: the init call is over, and its time is not played.
    /// Without this the local chip would stand still until play had caught up with init.
    pub fn restart_time(&mut self) {
        self.now = 0;
        self.sid_cycle = 0;
        self.extra.restart_time();
    }

    /// Advance the local chip to machine time `t`.
    pub fn advance_sid_to(&mut self, t: u64) {
        self.sid.advance(t.saturating_sub(self.sid_cycle));
        self.sid_cycle = self.sid_cycle.max(t);
    }
}

impl Default for C64Bus {
    fn default() -> Self {
        Self::new()
    }
}

impl Bus for C64Bus {
    fn read(&mut self, addr: u16) -> u8 {
        // Every access of every tune passes here: the check for the few tunes with more
        // chips must cost the others nothing they can measure.
        if addr >= 0xD400 && self.extra.any() {
            if let Some(val) = self.extra.read(self.now, addr) {
                return val;
            }
        }
        if (0xD400..0xD800).contains(&addr) {
            let reg = (addr & 0x1F) as u8;
            if reg == 0x1B || reg == 0x1C {
                self.advance_sid_to(self.now);
            }
            return self.sid.read(reg);
        }
        match addr {
            // CIA 1 timer A, LIVE: players read the free-running countdown as an
            // LFO/randomness source (Galway's engines especially). A flat-RAM zero here
            // FREEZES those modulations: Wizball's drone lost all its movement (found
            // by ear + a 931-write cutoff divergence vs siddump). Counts down from the
            // latch at the machine clock; default latch is the KERNAL's ~60 Hz
            // jiffy value when the tune never programs it.
            0xDC04 | 0xDC05 => {
                let latch = self.cia_latch.unwrap_or(self.video.cia_default_latch()) as u64;
                let t = (latch - self.now % (latch + 1)) as u16;
                if addr == 0xDC04 {
                    t as u8
                } else {
                    (t >> 8) as u8
                }
            }
            // VIC raster line, LIVE (low 8 bits): the other classic mod/random source.
            // PAL: 312 lines of 63 cycles. NTSC: 263 of 65.
            0xD012 => ((self.now / self.video.line_cycles()) % self.video.lines()) as u8,
            // Its ninth bit, in bit 7 of $D011; the other bits are what was written.
            // Tunes wait on it in init (Cadaver's Steel Ranger) or in play (El Joe).
            0xD011 => {
                let line = (self.now / self.video.line_cycles()) % self.video.lines();
                (self.ram[0xD011] & 0x7F) | ((line >> 1) & 0x80) as u8
            }
            _ => self.ram[addr as usize],
        }
    }

    fn write(&mut self, addr: u16, val: u8) {
        if addr >= 0xD400 && self.extra.any() && self.extra.write(self.now, addr, val) {
            return;
        }
        match addr {
            0xD400..=0xD7FF => {
                let reg = (addr & 0x1F) as u8;
                self.writes.push(RegWrite { cycle: self.now, addr: reg, val });
                // Keep the local read-model chip in sync, in order.
                self.advance_sid_to(self.now);
                self.sid.write(reg, val);
            }
            0xDC04 => {
                let hi = self.cia_latch.unwrap_or(self.video.cia_default_latch()) & 0xFF00;
                self.cia_latch = Some(hi | val as u16);
            }
            0xDC05 => {
                let lo = self.cia_latch.unwrap_or(self.video.cia_default_latch()) & 0x00FF;
                self.cia_latch = Some((val as u16) << 8 | lo);
            }
            _ => self.ram[addr as usize] = val,
        }
    }
}
