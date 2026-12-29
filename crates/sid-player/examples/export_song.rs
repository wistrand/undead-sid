//! Write a tune's notes as a Standard MIDI File, with its instruments as a .sidpatch
//! bank (a thin wrapper over `sid_player::extract::extract_song` and `sid_player::midi`).
//!
//! Usage: export_song <tune.sid> <out-dir> [--secs N] [--subsong N] [--by-voice]
//!                    [--chords-as-notes] [--samples] [--model 6581|8580] [--v0] [--song]
//!
//! The bank is version 1 of the format (docs/sidpatch.md). Each chord a sound
//! arpeggiates is an instrument of its own: a MIDI file has nothing safe to say a
//! note's chord with (see agent_docs/design-arpeggio-chords.md).
//!
//! --v0 writes the bank in version 0, the one-line text form, which cannot hold an
//! envelope written under the gate or a cutoff that moves with the note.
//!
//! --song also writes <out-dir>/song.sidsong: the notes, the bank and the song's filter
//! in one file, the draft format of docs/sidsong.md. Not with --v0.
//!
//! Writes <out-dir>/song.mid and <out-dir>/song.sidpatch. By default the file has one
//! track per instrument, and track N plays line N of the bank (of a tune for one chip); --by-voice gives one
//! track per chip voice instead. --chords-as-notes writes a chord that a voice steps
//! through as one note per pitch, on an instrument without the arpeggio: for editing the
//! harmony or for other synthesizers, as the arpeggio is then lost. A tune for two or
//! three SID chips gives one bank and, in song.mid, each chip's tracks after the other's
//! (named "sid 2: ..."): an instrument is one chip, so each chip's tracks go to an
//! instance of their own. --samples adds samples.wav if the tune plays digitized
//! sound through the volume register: that sound alone, without the three voices, on
//! the chip --model names (6581 if not given), from the start of the tune so that it
//! lines up with song.mid.
//!
//! The output is derived from the tune. Never write it into this repository.

use sid_player::midi::{to_midi, Layout, TICKS_PER_SECOND};
use std::path::Path;

fn fail(message: &str) -> ! {
    eprintln!("export_song: {message}");
    std::process::exit(1);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mut paths, mut secs, mut subsong, mut layout) = (Vec::new(), 180.0f64, 0u32, Layout::ByPatch);
    let (mut samples, mut chords, mut model) = (false, false, sid_core::ChipModel::Mos6581);
    let (mut version1, mut whole) = (true, false);
    let mut i = 0;
    while i < args.len() {
        let value = |i: usize| args.get(i + 1).unwrap_or_else(|| fail(&format!("{} needs a value", args[i])));
        match args[i].as_str() {
            "--secs" => {
                secs = value(i).parse().unwrap_or_else(|_| fail("--secs takes a number of seconds"));
                i += 1;
            }
            "--subsong" => {
                subsong = value(i).parse().unwrap_or_else(|_| fail("--subsong takes a number, 0 for the first"));
                i += 1;
            }
            "--by-voice" => layout = Layout::ByVoice,
            "--chords-as-notes" => chords = true,
            "--v0" => version1 = false,
            // What is done without it, since 2026-12-23.
            "--v1" => {}
            "--samples" => samples = true,
            "--song" => whole = true,
            "--model" => {
                model = match value(i).as_str() {
                    "6581" => sid_core::ChipModel::Mos6581,
                    "8580" => sid_core::ChipModel::Mos8580,
                    _ => fail("--model takes 6581 or 8580"),
                };
                i += 1;
            }
            other if other.starts_with("--") => fail(&format!("unknown option {other}")),
            other => paths.push(other.to_string()),
        }
        i += 1;
    }
    if paths.len() != 2 || !(secs > 0.0) {
        eprintln!("usage: export_song <tune.sid> <out-dir> [--secs N] [--subsong N] [--by-voice] [--chords-as-notes] [--samples] [--model 6581|8580] [--v0] [--song]");
        std::process::exit(2);
    }
    let bytes = sid_player::read_tune(&paths[0]).unwrap_or_else(|e| fail(&format!("{}: {e}", paths[0])));
    if sid_player::mus_host::split(&bytes).1.is_some() {
        eprintln!("export_song: {}", sid_player::mus_host::SIX_VOICES_NOTE);
    }
    let mut song = sid_player::extract::extract_song(&bytes, subsong, secs).unwrap_or_else(|e| fail(&e));
    if let Some(rate) = song.too_many_notes() {
        eprintln!("warning: {rate:.0} notes a second on a chip, more than {}: this tune is not played with notes and instruments, and what is written here says little about it", sid_player::song::NOTES_A_SECOND_MAX);
    }
    if chords {
        let written = song.with_chords_as_notes();
        println!("chords as notes: {} notes and {} instruments are now {} and {}", song.notes.len(), song.patches.len(), written.notes.len(), written.patches.len());
        song = written;
    }
    let midi = to_midi(&song, layout);

    // A version 1 bank holds at least one patch: of a tune with no instruments (samples
    // alone, say) only the MIDI file is written.
    let bank = match version1 {
        true if song.patches.is_empty() => None,
        true => Some(bank_v1(&song, &bytes, subsong, secs, chords).to_json().unwrap_or_else(|e| fail(&e))),
        false => Some(bank_v0(&song, &paths[0], subsong, secs, chords)),
    };
    if bank.is_none() {
        println!("no instruments: no song.sidpatch is written");
    }

    let dir = Path::new(&paths[1]);
    std::fs::create_dir_all(dir).unwrap_or_else(|e| fail(&format!("{}: {e}", dir.display())));
    if whole && version1 && !song.patches.is_empty() {
        let bank = bank_v1(&song, &bytes, subsong, secs, chords);
        let (notice, title, author, released) = (bank.notice.clone(), bank.title.clone(), bank.author.clone(), bank.released.clone());
        let written = sid_player::sidsong::SidSong::from_song(&song, bank).unwrap_or_else(|e| fail(&e));
        let written = sid_player::sidsong::SidSong { notice, title, author, released, tool: Some("undead-sid export_song".to_string()), ..written };
        let path = dir.join("song.sidsong");
        std::fs::write(&path, written.to_json().unwrap_or_else(|e| fail(&e))).unwrap_or_else(|e| fail(&format!("{}: {e}", path.display())));
        println!("wrote {}", path.display());
    } else if whole {
        println!("no song.sidsong is written: it holds a version 1 bank of at least one instrument");
    }
    for (name, data) in [("song.mid", Some(midi.bytes.as_slice())), ("song.sidpatch", bank.as_deref().map(str::as_bytes))] {
        let Some(data) = data else { continue };
        let path = dir.join(name);
        std::fs::write(&path, data).unwrap_or_else(|e| fail(&format!("{}: {e}", path.display())));
    }

    let seconds = song.duration_cycles as f64 / song.clock_hz as f64;
    println!("{} notes, {} instruments, {seconds:.1} s, {} ticks a second", song.notes.len(), song.patches.len(), TICKS_PER_SECOND);
    if song.chips > 1 {
        println!("{} SID chips: each chip's tracks are for an instrument of its own", song.chips);
    }
    for (index, name) in midi.tracks.iter().enumerate() {
        println!("  track {}: {name}", index + 1);
    }
    let no_patch = song.notes.iter().filter(|note| note.patch.is_none()).count();
    if no_patch > 0 {
        println!("{no_patch} notes have no instrument");
    }
    if midi.left_out > 0 {
        println!("{} notes have no pitch MIDI can name and are not in the file", midi.left_out);
    }
    println!("wrote {} and {}", dir.join("song.mid").display(), dir.join("song.sidpatch").display());

    if samples {
        const RATE: u32 = 44_100;
        let original = sid_player::recon::original(&bytes, subsong, song.duration_cycles).unwrap_or_else(|e| fail(&e));
        let found = sid_player::recon::samples(&original);
        if found.frames == 0 {
            println!("the tune plays no samples through the volume register: no samples.wav");
            return;
        }
        // Chip, then the C64's output path, as the tune itself is rendered.
        let mut sound = sid_core::trace::render_clocked(model, &found.writes, song.duration_cycles, RATE, false, song.clock_hz);
        let mut path = sid_core::analog::OutputPath::c64(RATE as f64);
        for sample in &mut sound {
            *sample = path.process(*sample as f64) as f32;
        }
        let file = dir.join("samples.wav");
        sid_core::trace::write_wav(&file, RATE, &sound).unwrap_or_else(|e| fail(&format!("{}: {e}", file.display())));
        println!("wrote {}: samples in {} frames ({:.1} s of the {seconds:.1})", file.display(), found.frames, found.frames as f64 / 50.0);
    }
}

/// The bank as version 0 of the format: a line a patch, what version 1 adds left out.
fn bank_v0(song: &sid_player::song::Song, path: &str, subsong: u32, secs: f64, chords: bool) -> String {
    let mut bank = format!("# sidpatch v0: the instruments of {} (subsong {subsong}, {secs}s), in the track order of song.mid\n", path);
    if song.chips > 1 {
        // Track N is line N for one chip only.
        bank.push_str(&format!("# the tune is for {} SID chips: in song.mid a track named \"sid 2: lead-3\" is the second chip playing the instrument of that name below\n", song.chips));
    }
    if chords {
        bank.push_str("# chords are written as notes: the instruments that played them have no arpeggio here\n");
    }
    let ntsc = song.clock_hz == sid_core::NTSC_CLOCK_HZ;
    if ntsc {
        // A patch line has no field for the clock: whoever plays these on a PAL chip
        // must scale the register values by PAL clock / this clock.
        bank.push_str(&format!("# clock {} Hz (NTSC): the register values below (=HHHH pitch steps, slide and swell steps) are for this clock, and a frame is {} cycles of it\n", song.clock_hz, sid_player::Video::Ntsc.frame_cycles()));
    }
    let video_frame = if ntsc { sid_player::Video::Ntsc.frame_cycles() } else { sid_player::PAL_FRAME_CYCLES };
    if song.frame_cycles as u64 != video_frame {
        bank.push_str(&format!("# the tune's player is called every {} cycles, not once a frame: the programs below step at that rate\n", song.frame_cycles));
    }
    for (index, patch) in song.patches.iter().enumerate() {
        let notes = song.notes.iter().filter(|note| note.patch == Some(index)).count();
        bank.push_str(&format!("{}   # {notes} notes\n", patch.to_line()));
    }
    bank
}

/// The bank as version 1 of the format (docs/sidpatch.md): the song's programs, each
/// with its place in the list as its id, which is also the number of its track.
fn bank_v1(song: &sid_player::song::Song, bytes: &[u8], subsong: u32, secs: f64, chords: bool) -> sid_player::bank::Bank {
    use sid_player::bank::{Bank, Clock, Slot};
    let header = sid_player::Tune::header_of(bytes).unwrap_or_else(|e| fail(&e));
    let clock = if song.clock_hz == sid_core::NTSC_CLOCK_HZ { Clock::Ntsc } else { Clock::Pal };
    let text = |field: &str| Some(field.trim().to_string()).filter(|field| !field.is_empty());
    let mut notice = format!("Derived from the tune {} by {} ({}). The rights to the tune stay with its original rights holders.", header.name.trim(), header.author.trim(), header.released.trim());
    if chords {
        notice.push_str(" Chords are written as notes: the instruments that played them have no arpeggio here.");
    }
    Bank {
        clock,
        // The format's range of rates; a player called more often than that keeps the default.
        rate: Some(song.frame_cycles).filter(|&rate| rate != clock.frame_cycles() && (1000..=100_000).contains(&rate)),
        notice: Some(notice),
        title: text(&header.name),
        author: text(&header.author),
        released: text(&header.released),
        subsong: u16::try_from(subsong + 1).ok().filter(|&number| number <= 256),
        seconds: Some(secs.round().clamp(0.0, 86400.0) as u32),
        tool: Some("undead-sid export_song".to_string()),
        patches: song.played().into_iter().zip(&song.patches).enumerate().map(|(place, (patch, old))| Slot { id: Some((place + 1).to_string()), name: old.name.chars().take(64).collect(), patch: Ok(patch) }).collect(),
        ..Bank::default()
    }
}
