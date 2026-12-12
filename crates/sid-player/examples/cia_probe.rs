fn main() {
    let path = std::env::args().nth(1).unwrap();
    let subsong: u32 = std::env::args().nth(2).map(|s| s.parse().unwrap()).unwrap_or(0);
    let bytes = std::fs::read(&path).unwrap();
    let mut p = sid_player::PsidPlayer::load(&bytes, subsong).unwrap();
    println!("cia_speed={} initial frame_cycles={}", p.header.cia_speed(subsong), p.frame_cycles());
    let mut last = p.frame_cycles();
    let mut frame = 0u64;
    while p.machine_time() < 30 * 985_248 {
        p.play_frame().unwrap();
        frame += 1;
        if p.frame_cycles() != last {
            println!("frame {frame} (t={:.2}s): frame_cycles {} -> {}", p.machine_time() as f64/985_248.0, last, p.frame_cycles());
            last = p.frame_cycles();
        }
    }
    println!("total frames {frame}");
}
