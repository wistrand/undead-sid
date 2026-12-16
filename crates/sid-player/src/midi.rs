//! A [Song] as a Standard MIDI File (format 1). Bytes out, no I/O.
//!
//! Timing is the tune's own, unquantized: the file declares 60 beats a minute and
//! [TICKS_PER_SECOND] ticks a beat, so one tick is a millisecond. Track 0 holds the tempo
//! only. Layouts and what is left open are in agent_docs/plan-song-export.md.
//!
//! Not written: tuning offsets, pitch bend, controllers, program changes. Recurring
//! modulation (arpeggio, vibrato, drum fall) is in the note's patch, so a note is one
//! key however much its pitch moved.

use crate::song::{Song, SongNote};

pub const TICKS_PER_SECOND: u64 = 1000;
/// How many ticks a note runs on into a note tied to it ([SongNote::tied]).
pub const TIE_OVERLAP_TICKS: u64 = 10;
/// Every note has the same velocity: the chip has no per-note level to read one from.
pub const VELOCITY: u8 = 100;
/// Name of the track that takes notes with no instrument, when there are any.
pub const UNCLASSIFIED: &str = "unclassified";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// One track per instrument, in the order of [Song::patches], so track N plays line N
    /// of the song's .sidpatch bank. Channel is the instrument's index modulo 16. The
    /// physical voice of a note is not in the file.
    ByPatch,
    /// One track and channel per physical voice. A text event names the instrument
    /// wherever it changes on that voice.
    ByVoice,
}

pub struct MidiFile {
    pub bytes: Vec<u8>,
    /// Names of the note tracks, in file order (track 0, the tempo track, is not listed).
    pub tracks: Vec<String>,
    /// Notes that are not in the file because they have no pitch MIDI can name.
    pub left_out: usize,
}

/// The tick a chip cycle falls on, to the nearest.
pub fn cycle_to_tick(cycle: u64, clock_hz: u32) -> u64 {
    let clock = clock_hz.max(1) as u128;
    ((cycle as u128 * TICKS_PER_SECOND as u128 + clock / 2) / clock) as u64
}

/// What a track holds before it is laid out as bytes. `order` sorts events on one tick:
/// note-offs, then text, then note-ons.
struct Event {
    tick: u64,
    order: u8,
    bytes: Vec<u8>,
}

struct Track {
    name: String,
    channel: u8,
    events: Vec<Event>,
}

impl Track {
    fn new(name: &str, channel: u8) -> Track {
        Track { name: name.to_string(), channel: channel & 0x0F, events: Vec::new() }
    }

    fn note(&mut self, note: &SongNote, key: u8, clock_hz: u32, overlap: u64) {
        let start = cycle_to_tick(note.start_cycle, clock_hz);
        // A note shorter than a tick still gets one.
        let end = cycle_to_tick(note.end_cycle, clock_hz).max(start + 1) + overlap;
        self.events.push(Event { tick: start, order: 2, bytes: vec![0x90 | self.channel, key & 0x7F, VELOCITY] });
        self.events.push(Event { tick: end, order: 0, bytes: vec![0x80 | self.channel, key & 0x7F, 0] });
    }

    fn text(&mut self, tick: u64, text: &str) {
        self.events.push(Event { tick, order: 1, bytes: meta(0x01, text.as_bytes()) });
    }

    fn chunk(mut self, end_tick: u64) -> Vec<u8> {
        self.events.sort_by_key(|event| (event.tick, event.order));
        let mut body = Vec::new();
        variable_length(&mut body, 0);
        body.extend(meta(0x03, self.name.as_bytes()));
        let mut now = 0;
        for event in &self.events {
            variable_length(&mut body, event.tick - now);
            body.extend(&event.bytes);
            now = event.tick;
        }
        variable_length(&mut body, end_tick.max(now) - now);
        body.extend(meta(0x2F, &[]));
        let mut chunk = b"MTrk".to_vec();
        chunk.extend((body.len() as u32).to_be_bytes());
        chunk.extend(body);
        chunk
    }
}

fn meta(kind: u8, data: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0xFF, kind];
    variable_length(&mut bytes, data.len() as u64);
    bytes.extend(data);
    bytes
}

/// A MIDI variable-length quantity: seven bits a byte, most significant first. The
/// format allows four bytes; a larger value is clamped (298 days at a tick a millisecond).
fn variable_length(out: &mut Vec<u8>, value: u64) {
    let value = value.min(0x0FFF_FFFF) as u32;
    for shift in [21, 14, 7] {
        if value >> shift != 0 {
            out.push(((value >> shift) & 0x7F) as u8 | 0x80);
        }
    }
    out.push((value & 0x7F) as u8);
}

pub fn to_midi(song: &Song, layout: Layout) -> MidiFile {
    let clock = song.clock_hz;
    let mut left_out = 0;
    let mut tracks: Vec<Track> = match layout {
        Layout::ByPatch => song.patches.iter().enumerate().map(|(i, patch)| Track::new(&patch.name, (i % 16) as u8)).collect(),
        Layout::ByVoice => (0..3).map(|voice| Track::new(&format!("voice {}", voice + 1), voice)).collect(),
    };
    let mut last_patch: [Option<Option<usize>>; 3] = [None; 3];
    for (index, note) in song.notes.iter().enumerate() {
        // A note runs on into the one tied to it, the way a legato line is written. Not
        // into one that starts a pitch movement of its own: an instrument that plays a
        // legato line would carry the old movement on, and the new one is worth the
        // attack that a note-on of its own gives it.
        let next = song.notes[index + 1..].iter().find(|later| later.voice == note.voice);
        let overlap = match next {
            Some(later) if later.tied && !later.restarts && later.root.is_some() && later.root != note.root => TIE_OVERLAP_TICKS,
            _ => 0,
        };
        let Some(key) = note.root else {
            left_out += 1;
            continue;
        };
        let patch = note.patch.filter(|&i| i < song.patches.len());
        match layout {
            Layout::ByPatch => {
                let index = patch.unwrap_or_else(|| {
                    // Notes with no instrument share one more track, made when needed.
                    if tracks.len() == song.patches.len() {
                        tracks.push(Track::new(UNCLASSIFIED, (song.patches.len() % 16) as u8));
                    }
                    song.patches.len()
                });
                tracks[index].note(note, key, clock, overlap);
            }
            Layout::ByVoice => {
                let voice = (note.voice as usize).min(2);
                if last_patch[voice] != Some(patch) {
                    last_patch[voice] = Some(patch);
                    let name = patch.map_or(UNCLASSIFIED, |i| song.patches[i].name.as_str());
                    tracks[voice].text(cycle_to_tick(note.start_cycle, clock), name);
                }
                tracks[voice].note(note, key, clock, overlap);
            }
        }
    }

    let end_tick = cycle_to_tick(song.duration_cycles, clock);
    let names: Vec<String> = tracks.iter().map(|track| track.name.clone()).collect();
    let mut bytes = b"MThd".to_vec();
    bytes.extend(6u32.to_be_bytes());
    bytes.extend(1u16.to_be_bytes());
    bytes.extend((tracks.len() as u16 + 1).to_be_bytes());
    bytes.extend((TICKS_PER_SECOND as u16).to_be_bytes());
    // Track 0: 1 000 000 microseconds a beat.
    let mut tempo = Track::new("tempo", 0);
    tempo.events.push(Event { tick: 0, order: 1, bytes: meta(0x51, &[0x0F, 0x42, 0x40]) });
    bytes.extend(tempo.chunk(end_tick));
    for track in tracks {
        bytes.extend(track.chunk(end_tick));
    }
    MidiFile { bytes, tracks: names, left_out }
}

/// A reader for what [to_midi] writes, for tests: every track's name, text events and
/// notes as (channel, key, start tick, end tick).
#[cfg(test)]
pub(crate) mod read {
    #[derive(Debug, Default, PartialEq)]
    pub struct Track {
        pub name: String,
        pub texts: Vec<(u64, String)>,
        pub notes: Vec<(u8, u8, u64, u64)>,
        pub tempo: Option<u32>,
        pub end_tick: u64,
    }

    pub struct File {
        pub format: u16,
        pub division: u16,
        pub tracks: Vec<Track>,
    }

    fn quantity(bytes: &[u8], at: &mut usize) -> u64 {
        let mut value = 0u64;
        loop {
            let byte = bytes[*at];
            *at += 1;
            value = value << 7 | (byte & 0x7F) as u64;
            if byte & 0x80 == 0 {
                return value;
            }
        }
    }

    pub fn file(bytes: &[u8]) -> File {
        assert_eq!(&bytes[0..4], b"MThd");
        assert_eq!(u32::from_be_bytes(bytes[4..8].try_into().unwrap()), 6);
        let word = |at: usize| u16::from_be_bytes(bytes[at..at + 2].try_into().unwrap());
        let (format, count, division) = (word(8), word(10), word(12));
        let mut tracks = Vec::new();
        let mut at = 14;
        while at < bytes.len() {
            assert_eq!(&bytes[at..at + 4], b"MTrk");
            let length = u32::from_be_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
            tracks.push(track(&bytes[at + 8..at + 8 + length]));
            at += 8 + length;
        }
        assert_eq!(at, bytes.len(), "bytes after the last track");
        assert_eq!(tracks.len(), count as usize);
        File { format, division, tracks }
    }

    fn track(bytes: &[u8]) -> Track {
        let mut track = Track::default();
        let (mut at, mut tick, mut ended) = (0, 0u64, false);
        let mut sounding: Vec<(u8, u8, u64)> = Vec::new();
        while at < bytes.len() {
            assert!(!ended, "events after the end of the track");
            tick += quantity(bytes, &mut at);
            let status = bytes[at];
            at += 1;
            match status {
                0xFF => {
                    let kind = bytes[at];
                    at += 1;
                    let length = quantity(bytes, &mut at) as usize;
                    let data = &bytes[at..at + length];
                    at += length;
                    match kind {
                        0x01 => track.texts.push((tick, String::from_utf8(data.to_vec()).unwrap())),
                        0x03 => track.name = String::from_utf8(data.to_vec()).unwrap(),
                        0x51 => track.tempo = Some(u32::from_be_bytes([0, data[0], data[1], data[2]])),
                        0x2F => {
                            ended = true;
                            track.end_tick = tick;
                        }
                        other => panic!("meta event {other:02X}"),
                    }
                }
                0x90..=0x9F => {
                    sounding.push((status & 0x0F, bytes[at], tick));
                    assert!(bytes[at + 1] > 0, "a note-on with velocity 0");
                    at += 2;
                }
                0x80..=0x8F => {
                    let (channel, key) = (status & 0x0F, bytes[at]);
                    at += 2;
                    let open = sounding.iter().position(|note| note.0 == channel && note.1 == key).expect("a note-off with no note-on");
                    let (_, _, start) = sounding.remove(open);
                    track.notes.push((channel, key, start, tick));
                }
                other => panic!("status byte {other:02X}"),
            }
        }
        assert!(ended, "no end of track");
        assert!(sounding.is_empty(), "notes never switched off");
        track.notes.sort_by_key(|note| (note.2, note.1));
        track
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::patch::Patch;

    const CLOCK: u32 = 985_248;

    fn patch(name: &str) -> Patch {
        Patch::parse_line(&format!("patch {name} 0800 41 const:800 steady -")).unwrap().unwrap()
    }

    fn note(start_ms: u64, end_ms: u64, voice: u8, root: Option<u8>, patch: Option<usize>) -> SongNote {
        let cycle = |ms: u64| ms * CLOCK as u64 / 1000;
        SongNote { start_cycle: cycle(start_ms), end_cycle: cycle(end_ms), voice, root, tuning_cents: 0, patch, tied: false, restarts: false, restruck: false }
    }

    fn song() -> Song {
        Song {
            clock_hz: CLOCK, frame_cycles: 19_656,
            duration_cycles: 3 * CLOCK as u64,
            patches: vec![patch("bass-1"), patch("lead-2")],
            notes: vec![
                note(0, 500, 0, Some(36), Some(0)),
                note(250, 750, 1, Some(72), Some(1)),
                note(500, 1000, 0, Some(38), Some(0)),
                // The same key again at the tick the last one ends on.
                note(1000, 1500, 0, Some(38), Some(1)),
                // No pitch: cannot be a MIDI note.
                note(1200, 1300, 2, None, Some(0)),
                // No instrument.
                note(2000, 2001, 2, Some(60), None),
            ],
        }
    }

    #[test]
    fn ticks_are_milliseconds_to_the_nearest() {
        assert_eq!(cycle_to_tick(0, CLOCK), 0);
        assert_eq!(cycle_to_tick(CLOCK as u64, CLOCK), 1000);
        // One PAL frame is 19.95 ms.
        assert_eq!(cycle_to_tick(19_656, CLOCK), 20);
        assert_eq!(cycle_to_tick(492, CLOCK), 0);
        assert_eq!(cycle_to_tick(493, CLOCK), 1);
        // A day of tune does not overflow.
        assert_eq!(cycle_to_tick(86_400 * CLOCK as u64, CLOCK), 86_400_000);
    }

    #[test]
    fn variable_length_quantities_follow_the_format() {
        for (value, bytes) in [(0u64, vec![0x00]), (0x7F, vec![0x7F]), (0x80, vec![0x81, 0x00]), (0x3FFF, vec![0xFF, 0x7F]), (0x4000, vec![0x81, 0x80, 0x00]), (0x0FFF_FFFF, vec![0xFF, 0xFF, 0xFF, 0x7F])] {
            let mut out = Vec::new();
            variable_length(&mut out, value);
            assert_eq!(out, bytes, "{value:#X}");
        }
    }

    #[test]
    fn one_track_per_instrument_in_bank_order() {
        let midi = to_midi(&song(), Layout::ByPatch);
        assert_eq!(midi.left_out, 1);
        assert_eq!(midi.tracks, ["bass-1", "lead-2", UNCLASSIFIED]);
        let file = read::file(&midi.bytes);
        assert_eq!((file.format, file.division), (1, 1000));
        assert_eq!(file.tracks.len(), 4);
        // Track 0: the tempo and nothing else. 60 beats a minute.
        assert_eq!(file.tracks[0].tempo, Some(1_000_000));
        assert!(file.tracks[0].notes.is_empty());
        assert!(file.tracks.iter().all(|track| track.end_tick == 3000));
        assert_eq!(file.tracks[1].name, "bass-1");
        assert_eq!(file.tracks[1].notes, [(0, 36, 0, 500), (0, 38, 500, 1000)]);
        assert_eq!(file.tracks[2].name, "lead-2");
        assert_eq!(file.tracks[2].notes, [(1, 72, 250, 750), (1, 38, 1000, 1500)]);
        // A note shorter than a tick gets one.
        assert_eq!(file.tracks[3].notes, [(2, 60, 2000, 2001)]);
        // The same song gives the same bytes.
        assert_eq!(to_midi(&song(), Layout::ByPatch).bytes, midi.bytes);
    }

    #[test]
    fn one_track_per_voice_names_the_instrument_where_it_changes() {
        let midi = to_midi(&song(), Layout::ByVoice);
        assert_eq!(midi.tracks, ["voice 1", "voice 2", "voice 3"]);
        let file = read::file(&midi.bytes);
        assert_eq!(file.tracks.len(), 4);
        // On the tick a note ends and the same key starts again, the off comes first.
        assert_eq!(file.tracks[1].notes, [(0, 36, 0, 500), (0, 38, 500, 1000), (0, 38, 1000, 1500)]);
        assert_eq!(file.tracks[1].texts, [(0, "bass-1".to_string()), (1000, "lead-2".to_string())]);
        assert_eq!(file.tracks[2].notes, [(1, 72, 250, 750)]);
        assert_eq!(file.tracks[2].texts, [(250, "lead-2".to_string())]);
        assert_eq!(file.tracks[3].notes, [(2, 60, 2000, 2001)]);
        assert_eq!(file.tracks[3].texts, [(2000, UNCLASSIFIED.to_string())]);
    }

    #[test]
    fn a_seventeenth_instrument_wraps_to_the_first_channel() {
        let mut song = song();
        song.patches = (0..18).map(|i| patch(&format!("tone-{}", i + 1))).collect();
        song.notes = (0..18).map(|i| note(i * 10, i * 10 + 5, 0, Some(60), Some(i as usize))).collect();
        let file = read::file(&to_midi(&song, Layout::ByPatch).bytes);
        assert_eq!(file.tracks.len(), 19);
        assert_eq!(file.tracks[16].notes[0].0, 15);
        assert_eq!(file.tracks[17].notes[0].0, 0);
        assert_eq!(file.tracks[18].name, "tone-18");
    }

    #[test]
    fn an_empty_song_is_still_a_valid_file() {
        let empty = Song { clock_hz: CLOCK, frame_cycles: 19_656, duration_cycles: 0, patches: Vec::new(), notes: Vec::new() };
        for layout in [Layout::ByPatch, Layout::ByVoice] {
            let file = read::file(&to_midi(&empty, layout).bytes);
            assert!(file.tracks.iter().all(|track| track.notes.is_empty() && track.end_tick == 0));
        }
    }
}
