//! Coverage sweep: run many .sid files on whichever host each needs and print one line
//! per file (host, outcome, write counts, volume-register sample rate). No audio.
//! Usage: host_sweep <seconds> <tune.sid>...
use sid_player::Tune;

fn main() {
    // One line per failure instead of a panic report per file.
    std::panic::set_hook(Box::new(|_| {}));
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: host_sweep <seconds> <tune.sid>...");
        std::process::exit(2);
    }
    let secs: f64 = args[1].parse().expect("seconds");
    let target = (secs * sid_core::PAL_CLOCK_HZ as f64) as u64;
    for path in &args[2..] {
        let bytes = match sid_player::read_tune(path) {
            Ok(b) => b,
            Err(e) => {
                println!("{path}\t?\tERR\tread: {e}");
                continue;
            }
        };
        let run = std::panic::catch_unwind(|| {
            let sub = Tune::header_of(&bytes)?.start_song.saturating_sub(1);
            let mut t = Tune::load(&bytes, sub)?;
            let host = match t {
                Tune::Psid(_) => "psid",
                Tune::Rsid(_) => "rsid",
                Tune::Mus(_) => "mus",
                Tune::Basic(_) => "basic",
            };
            let (mut n, mut vol, mut last, mut gates) = (0u64, 0u64, 0u8, 0u64);
            let mut err = None;
            while t.machine_time() < target {
                match t.play_frame() {
                    Ok(w) => {
                        for w in &w {
                            n += 1;
                            if w.addr == 0x18 {
                                if w.val & 15 != last & 15 {
                                    vol += 1;
                                }
                                last = w.val;
                            }
                            if matches!(w.addr, 4 | 11 | 18) && w.val & 1 != 0 {
                                gates += 1;
                            }
                        }
                    }
                    Err(e) => {
                        err = Some(e);
                        break;
                    }
                }
            }
            // A BASIC program that is no longer running says why.
            let host = match &t {
                Tune::Basic(basic) => format!("basic: {}", basic.stopped().unwrap_or("running")),
                _ => host.to_string(),
            };
            Ok::<_, String>((host, n, vol, gates, err))
        });
        match run {
            Ok(Ok((host, n, vol, gates, None))) => {
                // Few writes is not silence: a tune can set a sustained sound once and stop.
                let state = if n < 30 { "FEW-WRITES" } else { "ok" };
                println!("{path}\t{host}\t{state}\twrites {n}, gate-on writes {gates}, volume changes/s {:.0}", vol as f64 / secs)
            }
            Ok(Ok((host, n, _, _, Some(e)))) => println!("{path}\t{host}\tERR\t{e} (after {n} writes)"),
            Ok(Err(e)) => println!("{path}\t?\tERR\tload: {e}"),
            Err(_) => println!("{path}\t?\tERR\tpanic (a bug in the tune host)"),
        }
    }
}
