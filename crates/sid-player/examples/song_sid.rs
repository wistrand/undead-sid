//! A song as a `.sid` file: `song_sid song.sidsong out.sid`. The file is a PSID with a
//! player of its own, and is played and held to the reference player before it is
//! written (sid_player::songsid, agent_docs/plan-song-format.md). A song that cannot be
//! a file is refused with the reason, and nothing is written.
//!
//! A song with tracks (parts an instrument plays and no chip) is refused too. With
//! --chips-only the chips' part is written, and the tracks left out are named.
//!
//! A file made of a song that was extracted from a tune is tune-derived: never into
//! the repository.

use sid_player::sidsong::SidSong;
use std::process::exit;

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let chips_only = args.iter().position(|arg| arg == "--chips-only").map(|at| args.remove(at)).is_some();
    let [from, to] = &args[..] else {
        eprintln!("usage: song_sid song.sidsong out.sid [--chips-only]");
        exit(2);
    };
    let text = std::fs::read_to_string(from).unwrap_or_else(|e| {
        eprintln!("{from}: {e}");
        exit(1);
    });
    let song = SidSong::parse(&text).unwrap_or_else(|e| {
        eprintln!("{from}: {e}");
        exit(1);
    });
    for remark in &song.remarks {
        eprintln!("{from}: {remark}");
    }
    let left_out: Vec<String> = song.tracks.iter().zip(song.tracks_notes()).filter(|(_, notes)| !notes.is_empty()).map(|(track, notes)| format!("{:?} ({} notes, for {})", track.id, notes.len(), track.instrument)).collect();
    let song = if chips_only { song.without_tracks() } else { song };
    let written = sid_player::songsid::write(&song).unwrap_or_else(|e| {
        eprintln!("{from}: no file: {e}");
        if !left_out.is_empty() && !chips_only {
            eprintln!("  --chips-only writes the chips' part without them");
        }
        exit(1);
    });
    std::fs::write(to, &written.bytes).unwrap_or_else(|e| {
        eprintln!("{to}: {e}");
        exit(1);
    });
    let seconds = |calls: usize| calls as f64 * written.call_cycles as f64 / song.clock.hz() as f64;
    println!("{to}: {} bytes, {} chip(s), {}, a call every {} cycles", written.bytes.len(), song.chips, song.clock.name(), written.call_cycles);
    if chips_only && !left_out.is_empty() {
        println!("  NOT in the file, tracks no chip plays: {}", left_out.join(", "));
    }
    match written.back {
        Some(back) => println!("  {} calls ({:.1} s), then round from call {back} ({:.1} s a round)", written.calls, seconds(written.calls), seconds(written.calls - back)),
        None => println!("  {} calls ({:.1} s), then silence", written.calls, seconds(written.calls)),
    }
    println!("  player {} bytes, tracks {}, blocks {}: {} blocks played, {} different; {} bytes free", written.player, written.tracks, written.blocks, written.played, written.distinct, written.free);
    println!("  checked: the registers after every call and every gate are the reference player's; the busiest call took {} cycles", written.busiest);
}
