//! For a change to the chip's code that must not change its output by a bit, such as an
//! optimization of [Sid::clock] or the resampler: hashes to compare before and after,
//! and what a chip cycle costs.
//!
//! Usage: core_probe golden | core_probe bench [cycles] | core_probe parity [writes]
//!
//! `parity` is one half of the check that a native build and the wasm32 build give the
//! same samples (scripts/verify-wasm.sh, which runs the other half, scripts/wasm-parity.mjs,
//! and compares). It prints a hash for each case, made only with what the `ev_*` ABI
//! can do: a runner at the PAL clock, queued writes, blocks of samples, snapshots hashed
//! on the way and one restored in the middle. `parity writes` prints the cases
//! themselves, which is what the wasm side reads, so the two sides share one input.
//!
//! `golden` prints a line of hashes for each case: every cycle of the bare chip under
//! seeded random writes (output, OSC3, ENV3, envelopes, rate counters, voice and filter
//! outputs; both models, both clocks, the noise floor on and off, a muted voice), the
//! runner's samples at three rates with snapshots on the way and a restore in the
//! middle, and the fixtures. Keep the text from before the change and compare: any
//! difference is a changed sample or a changed snapshot. Nothing is pinned in the
//! repository, since a change to the chip model moves every line on purpose.
//!
//! `bench` prints nanoseconds for each chip cycle by what the chip is doing: the chip
//! alone, a runner without samples, a runner at 48 and at 44.1 kHz. Wall-clock figures:
//! they belong to the machine they were taken on, and the first row also pays for the
//! processor waking up.
use sid_core::runner::SidRunner;
use sid_core::{trace, ChipModel, Sid, NTSC_CLOCK_HZ, PAL_CLOCK_HZ};
use std::time::Instant;

fn fnv(h: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *h ^= b as u64;
        *h = h.wrapping_mul(0x100_0000_01B3);
    }
}

struct Rng(u32);
impl Rng {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }
}

/// Random writes: mostly sensible values, so that notes sound, filters run, and the odd
/// corners (test bit, sync, ring, no waveform, combined waveforms) all come up.
fn stress(seed: u32, cycles: u64) -> Vec<(u64, u8, u8)> {
    let mut r = Rng(seed);
    let mut out = Vec::new();
    let mut at = 0u64;
    while at < cycles {
        let burst = 1 + r.next() % 6;
        for _ in 0..burst {
            let addr = match r.next() % 16 {
                0 => (r.next() % 32) as u8,
                1..=5 => [4u8, 11, 18][(r.next() % 3) as usize],
                6..=8 => [0u8, 1, 7, 8, 14, 15][(r.next() % 6) as usize],
                9 => [2u8, 3, 9, 10, 16, 17][(r.next() % 6) as usize],
                10..=11 => [5u8, 6, 12, 13, 19, 20][(r.next() % 6) as usize],
                12 => 0x15,
                13 => 0x16,
                14 => 0x17,
                _ => 0x18,
            };
            let val = match addr {
                4 | 11 | 18 => {
                    let wave = [0x10u8, 0x20, 0x40, 0x80, 0x30, 0x50, 0x60, 0x00, 0x70, 0x90][(r.next() % 10) as usize];
                    let flags = match r.next() % 12 { 0 => 0x08, 1 => 0x02, 2 => 0x04, 3 => 0x06, _ => 0 };
                    wave | flags | (r.next() % 4 != 0) as u8
                }
                0x18 => ((r.next() % 8) as u8) << 4 | if r.next() % 5 == 0 { (r.next() % 16) as u8 } else { 0x0F },
                _ => r.next() as u8,
            };
            out.push((at, addr, val));
        }
        at += match r.next() % 10 { 0 => 1, 1 => 1 + (r.next() % 30) as u64, 2..=6 => 200 + (r.next() % 3000) as u64, _ => 5000 + (r.next() % 60000) as u64 };
    }
    out
}

fn golden() {
    // 1. Every cycle of the bare chip under random writes, with snapshots on the way.
    for (name, model) in [("6581", ChipModel::Mos6581), ("8580", ChipModel::Mos8580)] {
        for (seed, clock) in [(0x1234_5678u32, PAL_CLOCK_HZ), (0x9E37_79B9, NTSC_CLOCK_HZ), (0x0BAD_F00D, PAL_CLOCK_HZ)] {
            for hiss in [false, true] {
                let cycles = 3_000_000u64;
                let writes = stress(seed, cycles);
                let mut sid = Sid::with_clock(model, clock);
                if hiss { let p = sid.default_noise_floor(); sid.set_noise_floor(p); }
                if seed == 0x0BAD_F00D { sid.set_muted(0b010); sid.set_env_phase(12345); }
                let mut h = 0xCBF2_9CE4_8422_2325u64;
                let mut next = 0;
                for c in 0..cycles {
                    while next < writes.len() && writes[next].0 <= c {
                        sid.write(writes[next].1, writes[next].2);
                        next += 1;
                    }
                    sid.clock();
                    fnv(&mut h, &sid.output().to_bits().to_le_bytes());
                    fnv(&mut h, &[sid.read(0x1B), sid.read(0x1C), sid.envelope(0), sid.envelope(1)]);
                    if c % 97 == 0 {
                        for v in 0..3 {
                            fnv(&mut h, &sid.envelope_rate_counter(v).to_le_bytes());
                            fnv(&mut h, &sid.voice_output(v).to_bits().to_le_bytes());
                        }
                        fnv(&mut h, &sid.filter_output().to_bits().to_le_bytes());
                    }
                }
                println!("chip {name} seed {seed:08x} clock {clock} hiss {hiss}: {h:016x}");
            }
        }
    }
    // 2. The runner: samples, snapshots taken on the way, a restore in the middle.
    for (name, model) in [("6581", ChipModel::Mos6581), ("8580", ChipModel::Mos8580)] {
        for rate in [44_100u32, 48_000, 96_000] {
            for clock in [PAL_CLOCK_HZ, NTSC_CLOCK_HZ] {
                let cycles = 2_000_000u64;
                let writes = stress(0xDEAD_BEEF ^ rate, cycles);
                let mut runner = SidRunner::with_clock(model, rate, clock);
                if rate == 96_000 { runner.set_noise_floor(true); }
                for &(c, a, v) in &writes { runner.enqueue(c, a, v); }
                let mut h = 0xCBF2_9CE4_8422_2325u64;
                let mut block = [0f32; 173];
                let mut blob = Vec::new();
                for n in 0..(2 * rate as usize / 173) {
                    runner.process(&mut block);
                    for s in &block { fnv(&mut h, &s.to_bits().to_le_bytes()); }
                    if n % 50 == 7 {
                        blob = runner.snapshot();
                        fnv(&mut h, &blob);
                    }
                    if n == 400 {
                        // A restore of the last snapshot, then on with the same writes.
                        runner.restore(&blob).unwrap();
                        let at = runner.cycle();
                        for &(c, a, v) in writes.iter().filter(|w| w.0 >= at) { runner.enqueue(c, a, v); }
                    }
                }
                println!("runner {name} rate {rate} clock {clock}: {h:016x} cycle {}", runner.cycle());
            }
        }
    }
    // 3. The fixtures, whole.
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures");
    let mut names: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    names.sort();
    for path in names {
        let writes = trace::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let total = trace::trace_cycles(&writes, 25);
        for (name, model) in [("6581", ChipModel::Mos6581), ("8580", ChipModel::Mos8580)] {
            for rate in [44_100u32, 48_000] {
                for hiss in [false, true] {
                    let samples = trace::render_clocked(model, &writes, total, rate, hiss, PAL_CLOCK_HZ);
                    let mut h = 0xCBF2_9CE4_8422_2325u64;
                    for s in &samples { fnv(&mut h, &s.to_bits().to_le_bytes()); }
                    println!("fixture {} {name} {rate} hiss {hiss}: {h:016x} ({} samples)", path.file_name().unwrap().to_string_lossy(), samples.len());
                }
            }
        }
    }
}

/// The cases of the parity check: label, model as `ev_reset` takes it, sample rate,
/// blocks of [PARITY_BLOCK] samples, whether a snapshot is restored on the way, writes.
fn parity_cases() -> Vec<(String, u32, u32, usize, bool, Vec<(u64, u8, u8)>)> {
    let mut cases = Vec::new();
    for (name, arg) in [("6581", 1u32), ("8580", 2)] {
        for rate in [44_100u32, 48_000, 96_000] {
            let writes = stress(0x5EED_1E55 ^ rate ^ arg, 2_000_000);
            cases.push((format!("stress {name} {rate}"), arg, rate, 2 * rate as usize / PARITY_BLOCK, true, writes));
        }
    }
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures");
    let mut names: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    names.sort();
    for path in names {
        let writes = trace::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let total = trace::trace_cycles(&writes, 25);
        let writes: Vec<(u64, u8, u8)> = writes.iter().map(|w| (w.cycle, w.addr, w.val)).collect();
        for (name, arg) in [("6581", 1u32), ("8580", 2)] {
            let blocks = (total * 48_000 / PAL_CLOCK_HZ as u64) as usize / PARITY_BLOCK + 1;
            cases.push((format!("fixture {} {name}", path.file_name().unwrap().to_string_lossy()), arg, 48_000, blocks, false, writes.clone()));
        }
    }
    cases
}

const PARITY_BLOCK: usize = 173;

/// See the module text. scripts/wasm-parity.mjs does the same through the wasm build:
/// change the two together.
fn parity(print_writes: bool) {
    for (label, arg, rate, blocks, restore, writes) in parity_cases() {
        if print_writes {
            println!("case {arg} {rate} {blocks} {} {label}", restore as u8);
            for (c, a, v) in &writes {
                println!("{c} {a} {v}");
            }
            continue;
        }
        let model = if arg == 1 { ChipModel::Mos6581 } else { ChipModel::Mos8580 };
        let mut runner = SidRunner::new(model, rate);
        for &(c, a, v) in &writes { runner.enqueue(c, a, v); }
        let mut h = 0xCBF2_9CE4_8422_2325u64;
        let mut block = [0f32; PARITY_BLOCK];
        let mut blob = Vec::new();
        for n in 0..blocks {
            runner.process(&mut block);
            for s in &block { fnv(&mut h, &s.to_bits().to_le_bytes()); }
            if n % 50 == 7 {
                blob = runner.snapshot();
                fnv(&mut h, &blob);
            }
            if restore && n == 400 {
                // The last snapshot again, then the writes from its cycle on (bytes 1 to 8
                // of the snapshot, which is where the other side reads it too).
                runner.restore(&blob).unwrap();
                let at = u64::from_le_bytes(blob[1..9].try_into().unwrap());
                for &(c, a, v) in writes.iter().filter(|w| w.0 >= at) { runner.enqueue(c, a, v); }
            }
        }
        println!("{label}: {h:016x}");
    }
}

fn set(sid: &mut Sid, writes: &[(u8, u8)]) {
    for &(a, v) in writes { sid.write(a, v); }
}

fn bench() {
    let n: u64 = std::env::args().nth(2).map(|s| s.parse().unwrap()).unwrap_or(20_000_000);
    let configs: [(&str, &[(u8, u8)]); 9] = [
        ("silent, volume 0", &[]),
        ("three saws, no filter", &[(0x18, 0x0F), (0, 0xB3), (1, 0x18), (5, 0), (6, 0xF0), (4, 0x21), (7, 0x45), (8, 0x1D), (13, 0xF0), (11, 0x21), (14, 0x10), (15, 0x25), (20, 0xF0), (18, 0x21)]),
        ("three pulses, no filter", &[(0x18, 0x0F), (0, 0xB3), (1, 0x18), (3, 8), (6, 0xF0), (4, 0x41), (7, 0x45), (8, 0x1D), (10, 4), (13, 0xF0), (11, 0x41), (14, 0x10), (15, 0x25), (17, 6), (20, 0xF0), (18, 0x41)]),
        ("three triangles, no filter", &[(0x18, 0x0F), (0, 0xB3), (1, 0x18), (6, 0xF0), (4, 0x11), (7, 0x45), (8, 0x1D), (13, 0xF0), (11, 0x11), (14, 0x10), (15, 0x25), (20, 0xF0), (18, 0x11)]),
        ("three noises, no filter", &[(0x18, 0x0F), (0, 0xB3), (1, 0x18), (6, 0xF0), (4, 0x81), (7, 0x45), (8, 0x1D), (13, 0xF0), (11, 0x81), (14, 0x10), (15, 0x25), (20, 0xF0), (18, 0x81)]),
        ("saw pulse tri, all filtered low-pass", &[(0x18, 0x1F), (0x17, 0xF7), (0x16, 0x40), (0, 0xB3), (1, 0x18), (6, 0xF0), (4, 0x21), (7, 0x45), (8, 0x1D), (10, 8), (13, 0xF0), (11, 0x41), (14, 0x10), (15, 0x25), (20, 0xF0), (18, 0x11)]),
        ("saw filtered, pulse and tri direct", &[(0x18, 0x1F), (0x17, 0x81), (0x16, 0x40), (0, 0xB3), (1, 0x18), (6, 0xF0), (4, 0x21), (7, 0x45), (8, 0x1D), (10, 8), (13, 0xF0), (11, 0x41), (14, 0x10), (15, 0x25), (20, 0xF0), (18, 0x11)]),
        ("sync and ring", &[(0x18, 0x0F), (0, 0xB3), (1, 0x18), (6, 0xF0), (4, 0x23), (7, 0x45), (8, 0x1D), (13, 0xF0), (11, 0x15), (14, 0x10), (15, 0x25), (20, 0xF0), (18, 0x21)]),
        ("releasing notes (envelopes stepping)", &[(0x18, 0x0F), (0, 0xB3), (1, 0x18), (5, 0x00), (6, 0xF0), (4, 0x20), (7, 0x45), (8, 0x1D), (13, 0xF1), (11, 0x40), (14, 0x10), (15, 0x25), (20, 0xF0), (18, 0x10)]),
    ];
    println!("ns for each chip cycle        chip alone   runner, no samples   runner, 48 kHz   runner, 44.1 kHz");
    for (name, model) in [("6581", ChipModel::Mos6581), ("8580", ChipModel::Mos8580)] {
        for (what, writes) in configs {
            let mut sid = Sid::new(model);
            set(&mut sid, writes);
            let mut acc = 0f32;
            let t = Instant::now();
            for _ in 0..n { sid.clock(); acc += sid.output(); }
            let chip = t.elapsed().as_secs_f64() / n as f64 * 1e9;
            std::hint::black_box(acc);
            let mut times = Vec::new();
            for rate in [0u32, 48_000, 44_100] {
                let mut runner = SidRunner::new(model, rate.max(48_000));
                for &(a, v) in writes { runner.enqueue(0, a, v); }
                let t = Instant::now();
                if rate == 0 {
                    runner.advance_to_cycle(n);
                } else {
                    let mut block = [0f32; 128];
                    while runner.cycle() < n { runner.process(&mut block); std::hint::black_box(&block); }
                }
                times.push(t.elapsed().as_secs_f64() / runner.cycle() as f64 * 1e9);
            }
            println!("{name} {what:38} {chip:8.2} {:16.2} {:16.2} {:16.2}", times[0], times[1], times[2]);
        }
    }
}

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("golden") => golden(),
        Some("bench") => bench(),
        Some("parity") => parity(std::env::args().nth(2).as_deref() == Some("writes")),
        _ => eprintln!("usage: core_probe golden | bench [cycles] | parity [writes]"),
    }
}
