//! Write a tune's extracted instrument patches as a .sidpatch file (a thin wrapper over
//! `sid_player::extract`; the GUI's `--sid-patches tune.sid` extracts the same way
//! dynamically -- use this when you want to inspect or curate the patch file).
//!
//! Usage: extract_patches <tune.sid> [seconds] [subsong] > tune.sidpatch

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        eprintln!("usage: extract_patches <tune.sid> [seconds] [subsong] > tune.sidpatch");
        std::process::exit(2);
    }
    let secs: f64 = args.get(2).map(|s| s.parse().unwrap()).unwrap_or(60.0);
    let subsong: u32 = args.get(3).map(|s| s.parse().unwrap()).unwrap_or(0);
    let bytes = std::fs::read(&args[1]).expect("read tune");
    let ranked = match sid_player::extract::extract(&bytes, subsong, secs, 9) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("extract_patches: {e}");
            std::process::exit(1);
        }
    };
    println!("# sidpatch v0: extracted from {} (subsong {subsong}, {secs}s)", args[1]);
    println!("# fields: name adsr wave-program pulse pitch filter (see crates/sid-player/src/patch.rs)");
    for (p, count) in ranked {
        println!("{}   # {count} notes", p.to_line());
    }
}
