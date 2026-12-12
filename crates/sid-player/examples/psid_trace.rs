//! Dump a .sid tune as a .regstream register trace using OUR player (the self-hosted
//! replacement for the siddump-derived dumps; scripts/soasc-harness.sh uses this).
//!
//! Usage: psid_trace <tune.sid> <seconds> [subsong] > out.regstream

use sid_player::Tune;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: psid_trace <tune.sid> <seconds> [subsong] > out.regstream");
        std::process::exit(2);
    }
    let bytes = std::fs::read(&args[1]).expect("read tune");
    let secs: f64 = args[2].parse().expect("seconds");
    let subsong: u32 = args.get(3).map(|s| s.parse().expect("subsong")).unwrap_or(0);

    let mut p = match Tune::load(&bytes, subsong) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("psid_trace: {e}");
            std::process::exit(1);
        }
    };
    let target = (secs * sid_core::PAL_CLOCK_HZ as f64).round() as u64;
    println!("# our-player .regstream: {} subsong {subsong} ({}s, {} cycles/frame initial)", args[1], secs, p.frame_cycles());
    println!("# {} | {} | {}", p.header().name, p.header().author, p.header().released);
    let mut all = Vec::new();
    // Loop on machine time, not a frame count: CIA-timed songs retune their rate live.
    while p.machine_time() < target {
        match p.play_frame() {
            Ok(w) => all.extend(w),
            Err(e) => {
                eprintln!("psid_trace: {e}");
                break;
            }
        }
    }
    print!("{}", sid_core::trace::serialize(&all));
}
