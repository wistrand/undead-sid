//! Klaus Dormann's 6502 functional test suite, run as opaque binary test data
//! (GPL-3.0, so it is fetched by scripts/fetch-dormann.sh into crates/mos6502/testdata/,
//! gitignored, never vendored; see crates/mos6502/Cargo.toml). The suite executes every
//! documented instruction, addressing mode, and flag behavior, including NMOS decimal
//! mode, and traps (jmp *) at the first failure; reaching the success trap is full
//! documented-instruction coverage without authoring the tests ourselves.
//!
//! The test SKIPS (passes with a message) when testdata is absent, so `cargo test`
//! stays green on a fresh checkout. Run the fetch script for real coverage. Prefer
//! `cargo test -p mos6502 --release` for this one (~100M instructions).

use mos6502::{Cpu, FlatRam};
use std::path::Path;

fn meta(dir: &Path) -> Option<(u16, u16)> {
    let text = std::fs::read_to_string(dir.join("dormann.meta")).ok()?;
    let mut start = None;
    let mut success = None;
    for line in text.lines() {
        let (k, v) = line.split_once('=')?;
        let v = u16::from_str_radix(v.trim(), 16).ok()?;
        match k.trim() {
            "start" => start = Some(v),
            "success" => success = Some(v),
            _ => {}
        }
    }
    Some((start?, success?))
}

#[test]
fn dormann_functional_suite() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
    let bin = dir.join("6502_functional_test.bin");
    if !bin.exists() {
        eprintln!("SKIP: {} missing; run ./scripts/fetch-dormann.sh", bin.display());
        return;
    }
    let image = std::fs::read(&bin).expect("read test image");
    assert_eq!(image.len(), 65536, "expected a full 64 KB image");
    let (start, success) = meta(&dir).expect("testdata/dormann.meta missing or malformed");

    let mut ram = FlatRam::new();
    ram.0.copy_from_slice(&image);
    let mut cpu = Cpu::new();
    cpu.pc = start;

    let mut steps: u64 = 0;
    loop {
        let prev = cpu.pc;
        cpu.step(&mut ram);
        steps += 1;
        if cpu.pc == prev {
            // Trap (branch/jump to self): success label or a failed test case.
            assert_eq!(
                cpu.pc, success,
                "trapped at ${:04X} after {steps} instructions ({} cycles); look the \
                 address up in 6502_functional_test.lst for the failing case",
                cpu.pc, cpu.cycles
            );
            eprintln!(
                "dormann functional suite passed: {steps} instructions, {} cycles",
                cpu.cycles
            );
            return;
        }
        assert!(steps < 500_000_000, "no trap after {steps} instructions; runaway");
    }
}

/// Same harness, but prove the harness itself can fail: a trivial trap at start.
#[test]
fn trap_detection_works() {
    let mut ram = FlatRam::new();
    ram.0[0x0200] = 0x4C; // JMP $0200
    ram.0[0x0201] = 0x00;
    ram.0[0x0202] = 0x02;
    let mut cpu = Cpu::new();
    cpu.pc = 0x0200;
    let prev = cpu.pc;
    cpu.step(&mut ram);
    assert_eq!(cpu.pc, prev);
}
