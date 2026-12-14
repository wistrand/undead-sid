//! A tune as notes: what [crate::extract] heard, with every note's time, voice, pitch
//! and instrument kept. The plan and the open questions are in
//! agent_docs/plan-song-export.md.
//!
//! Tune-derived data, as patches are: never write a song made from a third-party tune
//! into the repository.

use crate::patch::Patch;

/// One note: from the write that set a voice's gate to the write that cleared it (or, for
/// a note gated briefly, the write that cut its envelope), or one of several played
/// under one gate.
#[derive(Clone, Debug, PartialEq)]
pub struct SongNote {
    /// Chip cycle of the write that set the gate.
    pub start_cycle: u64,
    /// Chip cycle of the write that cleared the gate. For a note gated for a few frames
    /// and ended later by a write to its envelope registers, the cycle of that write:
    /// the gate is then the instrument's, and this is the note's length in the score.
    /// For a note cut short, the cycle of what cut it: the end of the run, or the next
    /// gate-on on the voice.
    pub end_cycle: u64,
    /// The physical voice, 0 to 2.
    pub voice: u8,
    /// MIDI note number. None if the voice's frequency register was zero for the whole
    /// note, or the pitch is outside MIDI's range.
    pub root: Option<u8>,
    /// How far the note is from `root` in equal temperament at A = 440 Hz, in cents.
    /// Up to 100 either way: the root is the nearest note of the tune's own scale.
    pub tuning_cents: i16,
    /// Index into [Song::patches]. None for a note that could not be classified (no
    /// frame of it was observed).
    pub patch: Option<usize>,
    /// The note is tied to the one before it on its voice: the tune moved the pitch
    /// without a new gate, so envelope and programs run on. It starts at the frequency
    /// write, where the note before it ends, and has that note's patch.
    /// Envelope, waveform and pulse run on from that note. So does its pitch program,
    /// unless [SongNote::restarts].
    pub tied: bool,
    /// A tied note with a pitch movement of its own: the pitch program of its patch
    /// starts here. Its patch is often, not always, another than that of the note it
    /// is tied to. False for a note that is not tied.
    pub restarts: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Song {
    /// The chip clock the cycle counts are in.
    pub clock_hz: u32,
    /// Cycles between two calls of the tune's player: what one step of a patch's
    /// programs lasts. A PAL frame for most tunes; a half or a quarter of one for a
    /// tune that calls its player two or four times a frame.
    pub frame_cycles: u32,
    /// How much of the tune was played.
    pub duration_cycles: u64,
    /// Every instrument found, most used first.
    pub patches: Vec<Patch>,
    /// In order of start, then voice.
    pub notes: Vec<SongNote>,
}

/// The MIDI note nearest to a frequency register value, and the distance from it in
/// cents. None for a zero register or a pitch outside MIDI's range.
pub fn register_pitch(freq: u16, clock_hz: u32) -> Option<(u8, i16)> {
    if freq == 0 {
        return None;
    }
    let hz = freq as f64 * clock_hz as f64 / 16_777_216.0;
    let midi = 69.0 + 12.0 * (hz / 440.0).log2();
    let root = midi.round();
    if !(0.0..=127.0).contains(&root) {
        return None;
    }
    Some((root as u8, ((midi - root) * 100.0).round() as i16))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_register_value_names_its_nearest_note() {
        for midi in [24u8, 45, 60, 69, 93] {
            let (root, cents) = register_pitch(crate::patch::midi_to_reg(midi), 985_248).unwrap();
            // The register is an integer, so low notes cannot be tuned exactly.
            assert_eq!(root, midi);
            assert!(cents.abs() <= 3, "note {midi} is {cents} cents off");
        }
        assert_eq!(register_pitch(0, 985_248), None);
        // The lowest register value is far below MIDI note 0.
        assert_eq!(register_pitch(1, 985_248), None);
        // The highest is about 3.8 kHz: inside the range.
        assert_eq!(register_pitch(u16::MAX, 985_248).map(|pitch| pitch.0), Some(107));
    }
}
