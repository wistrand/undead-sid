//! Diagnostic: what memory does a tune DEPEND on that the PSID-subset machine does not
//! provide? Runs the tune while logging reads from pages that were never written and are
//! outside the load image -- ROM areas, uninitialized RAM, IO. Zeros returned for those
//! reads are the classic cause of a "plays the right notes with a dead instrument"
//! render (a wavetable sourced from memory we model as flat zero).
//!
//! Usage: probe_reads <tune.sid> [seconds] [subsong]

use mos6502::{Bus, Cpu};
use sid_player::psid::Psid;
use std::collections::BTreeMap;

struct ProbeBus {
    ram: Vec<u8>,
    written: Vec<bool>,
    loaded: Vec<bool>,
    reads: BTreeMap<u16, u64>, // page -> count of suspicious reads
    now: u64,
}

impl Bus for ProbeBus {
    fn read(&mut self, addr: u16) -> u8 {
        let a = addr as usize;
        // IO regions are modeled (SID) or intentionally live elsewhere; flag the rest.
        let io = (0xD000..0xE000).contains(&addr);
        if !io && !self.written[a] && !self.loaded[a] {
            *self.reads.entry(addr & 0xFF00).or_insert(0) += 1;
        }
        self.ram[a]
    }
    fn write(&mut self, addr: u16, val: u8) {
        self.written[addr as usize] = true;
        self.ram[addr as usize] = val;
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let bytes = std::fs::read(&args[1]).expect("read tune");
    let secs: f64 = args.get(2).map(|s| s.parse().unwrap()).unwrap_or(10.0);
    let subsong: u32 = args.get(3).map(|s| s.parse().unwrap()).unwrap_or(0);
    let h = Psid::parse(&bytes).expect("psid");
    let mut bus = ProbeBus { ram: vec![0; 65536], written: vec![false; 65536], loaded: vec![false; 65536], reads: BTreeMap::new(), now: 0 };
    let data = &bytes[h.data_offset..];
    let start = h.load_address as usize;
    let n = data.len().min(65536 - start);
    bus.ram[start..start + n].copy_from_slice(&data[..n]);
    for i in 0..n {
        bus.loaded[start + i] = true;
    }
    let mut cpu = Cpu::new();
    let call = |cpu: &mut Cpu, bus: &mut ProbeBus, addr: u16, a: u8| {
        cpu.sp = 0xFD;
        bus.write(0x01FD, 0xFF);
        bus.write(0x01FC, 0xF8);
        cpu.sp = 0xFB;
        cpu.pc = addr;
        cpu.a = a;
        let start = cpu.cycles;
        while cpu.pc != 0xFFF9 && cpu.cycles - start < 40_000_000 {
            cpu.step(bus);
        }
    };
    call(&mut cpu, &mut bus, h.init_address, subsong as u8);
    let frames = (secs * 50.12) as u64;
    for _ in 0..frames {
        call(&mut cpu, &mut bus, h.play_address, 0);
    }
    println!("suspicious reads (never-written, non-loaded, non-IO), by page:");
    let mut v: Vec<(u16, u64)> = bus.reads.into_iter().collect();
    v.sort_by_key(|&(_, c)| std::cmp::Reverse(c));
    for (page, count) in v.iter().take(16) {
        println!("  ${page:04X}: {count}");
    }
    if v.is_empty() {
        println!("  none: the tune is self-contained on flat RAM");
    }
}
