//! What a fit of the BASIC interpreter's costs needs from a tune: for each SID write
//! of a BASIC tune its time, and how often each cost was charged since the tune began.
//! Usage: basic_times <tune.sid> <seconds> [--gates]
//! One line a write: cycle, register, value, then a count for each cost in the order
//! of the first line. --gates: only the writes that turn a gate on.
//!
//! The counts are found by playing the tune again with one cost raised, so they hold
//! for a tune whose path does not depend on the time (one that waits in loops and not
//! on the jiffy clock). The stolen share is left out of them.
use sid_player::basic::Costs;
use sid_player::basic_host::BasicHost;
use sid_player::{RegWrite, Tune};

const RAISE: u64 = 1000;

fn writes(bytes: &[u8], costs: Costs, cycles: u64) -> Result<Vec<RegWrite>, String> {
    let head = Tune::header_of(bytes)?;
    let mut host = BasicHost::load_with(bytes, head.start_song.saturating_sub(1), head.video, costs)?;
    let mut all = Vec::new();
    while host.machine_time() < cycles {
        all.extend(host.play_frame()?);
    }
    Ok(all)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: basic_times <tune.sid> <seconds> [--gates]");
        std::process::exit(2);
    }
    let gates = args.iter().any(|a| a == "--gates");
    let run = || -> Result<(), String> {
        let bytes = sid_player::read_tune(&args[1]).map_err(|e| e.to_string())?;
        let head = Tune::header_of(&bytes)?;
        let secs: f64 = args[2].parse().map_err(|_| "seconds")?;
        let cycles = (secs * head.video.clock_hz() as f64) as u64;
        let mut costs = Costs::DEFAULT;
        costs.stolen_percent = 0;
        let base = writes(&bytes, costs, cycles)?;
        let names: Vec<&str> = costs.fields().iter().skip(1).map(|f| f.0).collect();
        let mut raised = Vec::new();
        for i in 1..=names.len() {
            let mut k = costs;
            *k.fields()[i].1 += RAISE;
            // Long enough that the slower tune still gets as far.
            raised.push(writes(&bytes, k, cycles * 40)?);
        }
        println!("cycle\treg\tval\t{}", names.join("\t"));
        for (n, w) in base.iter().enumerate() {
            if gates && !(matches!(w.addr, 4 | 11 | 18) && w.val & 1 != 0) {
                continue;
            }
            let counts: Vec<String> = raised
                .iter()
                .map(|r| match r.get(n) {
                    Some(s) if s.addr == w.addr && s.val == w.val => ((s.cycle as f64 - w.cycle as f64) / RAISE as f64).round().to_string(),
                    _ => "?".to_string(),
                })
                .collect();
            println!("{}\t{}\t{}\t{}", w.cycle, w.addr, w.val, counts.join("\t"));
        }
        Ok(())
    };
    if let Err(e) = run() {
        eprintln!("basic_times: {e}");
        std::process::exit(1);
    }
}
