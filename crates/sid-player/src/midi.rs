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
use std::collections::{BTreeMap, BTreeSet};

pub const TICKS_PER_SECOND: u64 = 1000;
/// How many ticks a note runs on into a note tied to it ([SongNote::tied]).
pub const TIE_OVERLAP_TICKS: u64 = 10;
/// Every note has the same velocity: the chip has no per-note level to read one from.
/// Never the chord of a note ([crate::song::SongNote::chord]) either: see
/// agent_docs/design-arpeggio-chords.md.
pub const VELOCITY: u8 = 100;
/// Name of the track that takes notes with no instrument, when there are any.
pub const UNCLASSIFIED: &str = "unclassified";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// One track per instrument, in the order of [Song::patches], so track N plays line N
    /// of the song's .sidpatch bank. Channel is the instrument's index modulo 16. The
    /// physical voice of a note is not in the file.
    ///
    /// A song for several chips has the first chip's tracks, then the second's, then
    /// the third's: for each chip one track per instrument it plays, in bank order,
    /// named `sid 2: lead-3`. The bank is one, so the name's instrument is the same
    /// line of it on every chip.
    ByPatch,
    /// One track and channel per physical voice. A text event names the instrument
    /// wherever it changes on that voice. A song for several chips has three tracks a
    /// chip, named `sid 2 voice 1`, on channels 0 to 2, 3 to 5 and 6 to 8.
    ByVoice,
}

pub struct MidiFile {
    pub bytes: Vec<u8>,
    /// Names of the note tracks, in file order (track 0, the tempo track, is not listed).
    pub tracks: Vec<String>,
    /// The chip each of those tracks plays, 0 the first: what one instance of an
    /// instrument, being one chip, is given.
    pub chips: Vec<u8>,
    /// The instrument each of those tracks plays, as an index into [Song::patches]. None
    /// for a track that is not one instrument's: the track of notes with no instrument,
    /// and every track of [Layout::ByVoice].
    pub patches: Vec<Option<usize>>,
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
    let chips = song.notes.iter().map(|note| note.chip as usize + 1).max().unwrap_or(1).max(song.chips as usize);
    let patch_of = |note: &SongNote| note.patch.filter(|&i| i < song.patches.len());
    // Every track as (chip, slot): a slot is an instrument's index, the count of
    // instruments for notes with none, or a voice. In file order.
    let slots: BTreeSet<(u8, usize)> = match layout {
        // One chip: every instrument has its track, so that track N is line N.
        Layout::ByPatch => (0..song.patches.len())
            .filter(|_| chips == 1)
            .map(|slot| (0, slot))
            .chain(song.notes.iter().filter(|note| note.root.is_some() && (chips > 1 || patch_of(note).is_none())).map(|note| (note.chip, patch_of(note).unwrap_or(song.patches.len()))))
            .collect(),
        Layout::ByVoice => (0..chips as u8).flat_map(|chip| (0..3).map(move |voice| (chip, voice))).collect(),
    };
    let track_of: BTreeMap<(u8, usize), usize> = slots.iter().enumerate().map(|(index, &slot)| (slot, index)).collect();
    let mut tracks: Vec<Track> = slots
        .iter()
        .map(|&(chip, slot)| {
            let sid = chip as usize + 1;
            match layout {
                Layout::ByPatch => {
                    let name = song.patches.get(slot).map_or(UNCLASSIFIED, |patch| patch.name.as_str());
                    let name = if chips > 1 { format!("sid {sid}: {name}") } else { name.to_string() };
                    Track::new(&name, (slot % 16) as u8)
                }
                Layout::ByVoice if chips > 1 => Track::new(&format!("sid {sid} voice {}", slot + 1), chip * 3 + slot as u8),
                Layout::ByVoice => Track::new(&format!("voice {}", slot + 1), slot as u8),
            }
        })
        .collect();
    let mut last_patch: Vec<Option<Option<usize>>> = vec![None; chips * 3];
    for (index, note) in song.notes.iter().enumerate() {
        // A note runs on into the one tied to it, the way a legato line is written. Not
        // into one that starts a pitch movement of its own: an instrument that plays a
        // legato line would carry the old movement on, and the new one is worth the
        // attack that a note-on of its own gives it.
        let next = song.notes[index + 1..].iter().find(|later| later.voice == note.voice && later.chip == note.chip);
        let overlap = match next {
            Some(later) if later.tied && !later.restarts && later.root.is_some() && later.root != note.root => TIE_OVERLAP_TICKS,
            _ => 0,
        };
        let Some(key) = note.root else {
            left_out += 1;
            continue;
        };
        let patch = patch_of(note);
        let chip = note.chip.min(chips as u8 - 1);
        match layout {
            Layout::ByPatch => tracks[track_of[&(chip, patch.unwrap_or(song.patches.len()))]].note(note, key, clock, overlap),
            Layout::ByVoice => {
                let voice = (note.voice as usize).min(2);
                let track = &mut tracks[track_of[&(chip, voice)]];
                let last = &mut last_patch[chip as usize * 3 + voice];
                if *last != Some(patch) {
                    *last = Some(patch);
                    let name = patch.map_or(UNCLASSIFIED, |i| song.patches[i].name.as_str());
                    track.text(cycle_to_tick(note.start_cycle, clock), name);
                }
                track.note(note, key, clock, overlap);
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
    MidiFile { bytes, tracks: names, chips: slots.iter().map(|&(chip, _)| chip).collect(), patches: slots.iter().map(|&(_, slot)| Some(slot).filter(|&slot| layout == Layout::ByPatch && slot < song.patches.len())).collect(), left_out }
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
        SongNote { start_cycle: cycle(start_ms), end_cycle: cycle(end_ms), voice, chip: 0, root, tuning_cents: 0, patch, tied: false, restarts: false, restruck: false, chord: 0 }
    }

    fn song() -> Song {
        Song {
            clock_hz: CLOCK, frame_cycles: 19_656, chips: 1,
            duration_cycles: 3 * CLOCK as u64,
            patches: vec![patch("bass-1"), patch("lead-2")],
            programs: Vec::new(),
            filter: Vec::new(),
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
    fn a_notes_chord_is_not_its_velocity() {
        // Decided 2026-12-23: a host changes velocities without the user meaning the
        // harmony, so the file never says the chord with one.
        let plain = to_midi(&song(), Layout::ByPatch);
        let mut song = song();
        song.notes[1].chord = 3;
        assert_eq!(to_midi(&song, Layout::ByPatch).bytes, plain.bytes);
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
        assert_eq!((midi.patches, midi.chips), (vec![Some(0), Some(1), None], vec![0, 0, 0]));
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
    fn a_track_of_a_song_for_several_chips_says_its_chip_and_instrument() {
        let mut song = song();
        song.chips = 3;
        // The lead on the third chip too, and the bass nowhere but the first.
        let on = |note: SongNote, chip| SongNote { chip, ..note };
        song.notes.push(on(note(100, 200, 0, Some(60), Some(1)), 2));
        song.notes.push(on(note(300, 400, 1, Some(62), None), 2));
        let midi = to_midi(&song, Layout::ByPatch);
        assert_eq!(midi.tracks, ["sid 1: bass-1", "sid 1: lead-2", "sid 1: unclassified", "sid 3: lead-2", "sid 3: unclassified"]);
        assert_eq!(midi.chips, [0, 0, 0, 2, 2]);
        assert_eq!(midi.patches, [Some(0), Some(1), None, Some(1), None]);
        // Every pitched note is in the track of its chip and instrument, and only there.
        let file = read::file(&midi.bytes);
        for (track, (chip, patch)) in midi.chips.iter().zip(&midi.patches).enumerate() {
            let notes = song.notes.iter().filter(|note| note.root.is_some() && note.chip == *chip && note.patch == *patch).count();
            assert_eq!(file.tracks[track + 1].notes.len(), notes, "track {track}");
        }
    }

    #[test]
    fn an_empty_song_is_still_a_valid_file() {
        let empty = Song { clock_hz: CLOCK, frame_cycles: 19_656, duration_cycles: 0, chips: 1, patches: Vec::new(), programs: Vec::new(), filter: Vec::new(), notes: Vec::new() };
        for layout in [Layout::ByPatch, Layout::ByVoice] {
            let file = read::file(&to_midi(&empty, layout).bytes);
            assert!(file.tracks.iter().all(|track| track.notes.is_empty() && track.end_tick == 0));
        }
    }
}
