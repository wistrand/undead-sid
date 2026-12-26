//! What a number of chips running at once costs: the time `SidRunner::process` takes
//! for N runners playing one trace side by side, as a share of real time, and what a
//! snapshot and a restore cost. For plan-granular-sid.md, where a grain is a runner.
//!
//! Usage: runner_cost <trace.regstream> [seconds]
//!
//! One thread, blocks of 128 samples, the runners taken in turn within a block as a
//! mixer would. The trace is repeated to fill the time. Wall-clock figures: they
//! belong to the machine they were taken on.

use sid_core::runner::{resync_settle_samples, SidRunner};
use sid_core::{trace, ChipModel, PAL_CLOCK_HZ};
use std::time::Instant;

const BLOCK: usize = 128;

fn runner(model: ChipModel, rate: u32, writes: &[trace::RegWrite], length: u64, cycles: u64) -> SidRunner {
    let mut runner = SidRunner::with_clock(model, rate, PAL_CLOCK_HZ);
    let mut base = 0;
    while base < cycles {
        for w in writes {
            runner.enqueue(base + w.cycle, w.addr, w.val);
        }
        base += length;
    }
    runner
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        eprintln!("usage: runner_cost <trace.regstream> [seconds]");
        std::process::exit(2);
    }
    let writes = trace::parse(&std::fs::read_to_string(&args[1]).expect("read trace")).expect("parse trace");
    let seconds: u64 = args.get(2).map(|s| s.parse().expect("seconds")).unwrap_or(20);
    let length = trace::trace_cycles(&writes, 0).max(1);
    println!("{}: {} writes over {:.2} s, repeated to {seconds} s", args[1], writes.len(), length as f64 / PAL_CLOCK_HZ as f64);
    println!("model  rate   runners  % of real time  % for each");
    let mut block = [0f32; BLOCK];
    for (name, model) in [("6581", ChipModel::Mos6581), ("8580", ChipModel::Mos8580)] {
        for rate in [44_100u32, 48_000] {
            for count in [1usize, 4, 8, 16, 32] {
                let cycles = seconds * PAL_CLOCK_HZ as u64;
                let mut runners: Vec<SidRunner> = (0..count).map(|_| runner(model, rate, &writes, length, cycles)).collect();
                let samples = seconds as usize * rate as usize;
                let mut sum = 0f64;
                let start = Instant::now();
                let mut done = 0;
                while done < samples {
                    for runner in &mut runners {
                        runner.process(&mut block);
                        sum += block[0] as f64;
                    }
                    done += BLOCK;
                }
                let share = start.elapsed().as_secs_f64() / seconds as f64 * 100.0;
                std::hint::black_box(sum);
                println!("{name}   {rate}  {count:7}  {share:14.2}  {:10.2}", share / count as f64);
            }
        }
    }
    // A grain's start: a restore, then the samples the resampler takes to settle.
    for rate in [44_100u32, 48_000] {
        let mut source = runner(ChipModel::Mos8580, rate, &writes, length, length);
        source.advance_to_cycle(length / 2);
        let blob = source.snapshot();
        let rounds = 200_000;
        let start = Instant::now();
        for _ in 0..rounds {
            std::hint::black_box(source.snapshot());
        }
        let save = start.elapsed().as_secs_f64() / rounds as f64 * 1e9;
        let mut target = SidRunner::with_clock(ChipModel::Mos8580, rate, PAL_CLOCK_HZ);
        let start = Instant::now();
        for _ in 0..rounds {
            target.restore(std::hint::black_box(&blob)).expect("restore");
        }
        let load = start.elapsed().as_secs_f64() / rounds as f64 * 1e9;
        let settle = resync_settle_samples(rate);
        println!("{rate} Hz: a snapshot is {} bytes, {save:.0} ns to take, {load:.0} ns to restore; the resampler settles in {settle} samples ({:.2} ms)", blob.len(), settle as f64 / rate as f64 * 1e3);
    }
}
