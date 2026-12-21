//! A tune as notes: what [crate::extract] heard, with every note's time, voice, pitch
//! and instrument kept. The plan and the open questions are in
//! agent_docs/plan-song-export.md.
//!
//! Tune-derived data, as patches are: never write a song made from a third-party tune
//! into the repository.

use crate::extract::coarse_key;
use crate::patch::{Patch, PitchProg, PitchStep, TableEnd};
use std::collections::{BTreeSet, HashMap};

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
    /// The physical voice, 0 to 2, of the chip the note is on.
    pub voice: u8,
    /// The SID chip, 0 for the first. Above 0 only in a tune written for two or three
    /// chips. A chip's three voices belong together: they share its filter, and ring
    /// modulation and sync couple them. Never move a note to another chip's voice.
    pub chip: u8,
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
    /// A tied note that restarts every program of its patch: the tune set the test bit
    /// under the gate and played the waveform from the start. Only the envelope runs on.
    /// [SongNote::tied] and [SongNote::restarts] are set too.
    pub restruck: bool,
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
    /// How many SID chips the tune is written for, 1 to 3. The notes of all of them are
    /// in [Song::notes], and they share [Song::patches].
    pub chips: u8,
    /// Every instrument found, most used first.
    pub patches: Vec<Patch>,
    /// In order of start, then chip, then voice.
    pub notes: Vec<SongNote>,
}

impl Song {
    /// What one chip plays, as a song for one chip (its notes have chip 0), for whatever
    /// plays or checks a single chip. The instruments are all kept, so a patch index
    /// means the same in every chip's song.
    pub fn of_chip(&self, chip: u8) -> Song {
        let notes = self.notes.iter().filter(|note| note.chip == chip).map(|note| SongNote { chip: 0, ..note.clone() }).collect();
        Song { chips: 1, patches: self.patches.clone(), notes, ..*self }
    }

    /// How many notes each of [Song::patches] plays, tied notes included.
    pub fn note_counts(&self) -> Vec<usize> {
        let mut counts = vec![0; self.patches.len()];
        for count in self.notes.iter().filter_map(|note| note.patch) {
            counts[count] += 1;
        }
        counts
    }

    /// The song with every chord a voice arpeggiates written as one note per pitch, for
    /// editing the harmony or for other synthesizers. Which notes are chords and what is
    /// lost is in agent_docs/design-arpeggio-chords.md.
    ///
    /// Several notes of one voice sound at once in it, which no other song has: never
    /// give it to [crate::recon]. Its patches are not those of `self`: a chord's has no
    /// arpeggio left, and patches that differed in their chord only are one.
    pub fn with_chords_as_notes(&self) -> Song {
        let chords: Vec<Option<Chord>> = self.patches.iter().map(chord).collect();
        // What each patch sounds like without its chord, and the first patch, which is the
        // most used one, that sounds like it. Only patches a chord is taken from are joined.
        let mut first: HashMap<String, usize> = HashMap::new();
        let sounds: Vec<(Patch, String)> = self.patches.iter().zip(&chords).map(|(patch, chord)| {
            let mut patch = patch.clone();
            if chord.is_some() {
                patch.pitch = PitchProg::Steady;
            }
            let mut held = patch.clone();
            // The last waveform is held, if the program does not loop: its count says nothing.
            if let Some(last) = held.wave.last_mut().filter(|_| held.wave_loop.is_none()) {
                last.1 = 1;
            }
            (patch, coarse_key(&held))
        }).collect();
        let of_chords: BTreeSet<&str> = sounds.iter().zip(&chords).filter(|(_, chord)| chord.is_some()).map(|((_, key), _)| key.as_str()).collect();
        let joined: Vec<usize> = sounds.iter().enumerate().map(|(i, (_, key))| if of_chords.contains(key.as_str()) { *first.entry(key.clone()).or_insert(i) } else { i }).collect();

        // Most used first, as in any song; a chord counts once.
        let mut uses = vec![0usize; self.patches.len()];
        for (count, &into) in self.note_counts().into_iter().zip(&joined) {
            uses[into] += count;
        }
        let mut order: Vec<usize> = (0..self.patches.len()).filter(|&i| joined[i] == i).collect();
        order.sort_by_key(|&i| std::cmp::Reverse(uses[i]));
        let mut rank_of = vec![0; self.patches.len()];
        let mut patches = Vec::with_capacity(order.len());
        for (rank, &i) in order.iter().enumerate() {
            rank_of[i] = rank;
            let mut patch = sounds[i].0.clone();
            let role = if chords[i].is_some() { "chord" } else { patch.name.rsplit_once('-').map_or(patch.name.as_str(), |(role, _)| role) };
            patch.name = format!("{role}-{}", rank + 1);
            patches.push(patch);
        }

        let call = self.frame_cycles.max(1) as u64;
        let mut notes: Vec<SongNote> = Vec::with_capacity(self.notes.len());
        // Per voice: where the pitch program in play started, and whether the last note
        // was a chord. A note cannot be tied to one.
        let mut began = [0u64; 9];
        let mut after_chord = [false; 9];
        for note in &self.notes {
            let voice = (note.chip as usize * 3 + note.voice as usize).min(8);
            if !note.tied || note.restarts {
                began[voice] = note.start_cycle;
            }
            let mut single = SongNote { patch: note.patch.map(|i| joined.get(i).map_or(i, |&into| rank_of[into])), ..note.clone() };
            let calls = (note.end_cycle.saturating_sub(began[voice]) + call / 2) / call;
            let chord = note.patch.and_then(|i| chords.get(i)?.as_ref()).filter(|chord| chord.runs_on || calls > chord.from as u64);
            if after_chord[voice] || chord.is_some() {
                (single.tied, single.restarts, single.restruck) = (false, false, false);
            }
            after_chord[voice] = chord.is_some();
            match (chord, note.root) {
                (Some(chord), Some(root)) => notes.extend(chord.offsets.iter().map(|offset| SongNote {
                    root: u8::try_from(root as i32 + offset).ok().filter(|&key| key <= 127),
                    ..single.clone()
                })),
                _ => notes.push(single),
            }
        }
        notes.sort_by_key(|note| (note.start_cycle, note.chip, note.voice));

        let with_chords: BTreeSet<usize> = (0..self.patches.len()).filter(|&i| chords[i].is_some()).map(|i| rank_of[joined[i]]).collect();
        Song { patches, notes: one_at_a_time(notes, &with_chords, call), ..*self }
    }
}

/// A chord one voice plays by stepping through it.
struct Chord {
    /// The step of the pitch program it starts on.
    from: usize,
    /// Its pitches in semitones from the note, lowest first.
    offsets: Vec<i32>,
    /// The instrument plays on after its gate, so a short note reaches the chord too.
    runs_on: bool,
}

/// How far a chord's pitch may be from a whole semitone, in cents.
const CHORD_CENTS: i32 = 20;

/// How far apart a chord's lowest and highest pitch are, in semitones. Closer is a trill
/// or a wobble, further a sound effect (agent_docs/design-arpeggio-chords.md).
const CHORD_SPAN: std::ops::RangeInclusive<i32> = 3..=24;

/// The chord in a patch, if its pitch program is one: it ends going round 2 to 6 pitches
/// on the scale. Not octaves of one note, which are a tone colour, and not a sound with
/// noise in it, which is a drum.
fn chord(patch: &Patch) -> Option<Chord> {
    let PitchProg::Table { steps, end: TableEnd::Loop(from) } = &patch.pitch else { return None };
    if patch.wave.iter().any(|(control, _)| control & 0x80 != 0) {
        return None;
    }
    let mut pitches = BTreeSet::new();
    for step in steps.get(*from..)? {
        let PitchStep::Rel(cents) = *step else { return None };
        let cents = cents as i32;
        let semitones = (cents as f64 / 100.0).round() as i32;
        if (cents - semitones * 100).abs() > CHORD_CENTS {
            return None;
        }
        pitches.insert(semitones);
    }
    let lowest = *pitches.first()?;
    if pitches.len() > 6 || !CHORD_SPAN.contains(&(pitches.last()? - lowest)) || pitches.iter().all(|pitch| (pitch - lowest) % 12 == 0) {
        return None;
    }
    Some(Chord { from: *from, offsets: pitches.into_iter().collect(), runs_on: patch.wave.iter().any(|(control, _)| control & 1 == 0) })
}

/// No key of `patches` held twice on a chip: where a note starts on a key that another voice holds
/// with the same patch, the earlier one ends and the later one is held for as long as
/// either was. Two that start within a player call of each other are one note.
fn one_at_a_time(notes: Vec<SongNote>, patches: &BTreeSet<usize>, call: u64) -> Vec<SongNote> {
    let mut out: Vec<SongNote> = Vec::with_capacity(notes.len());
    let mut held: HashMap<(u8, usize, u8), usize> = HashMap::new();
    for mut note in notes {
        if let (Some(patch), Some(root)) = (note.patch.filter(|patch| patches.contains(patch)), note.root) {
            if let Some(before) = held.get(&(note.chip, patch, root)).map(|&at| &mut out[at]).filter(|before| before.end_cycle > note.start_cycle) {
                let end = before.end_cycle.max(note.end_cycle);
                if note.start_cycle - before.start_cycle < call {
                    before.end_cycle = end;
                    continue;
                }
                before.end_cycle = note.start_cycle;
                note.end_cycle = end;
            }
            held.insert((note.chip, patch, root), out.len());
        }
        out.push(note);
    }
    out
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

    const CALL: u64 = 19_656;

    /// A note of `patch` from one player call to another.
    fn note(voice: u8, from: u64, to: u64, root: u8, patch: usize) -> SongNote {
        SongNote { start_cycle: from * CALL, end_cycle: to * CALL, voice, chip: 0, root: Some(root), tuning_cents: 0, patch: Some(patch), tied: false, restarts: false, restruck: false }
    }

    /// Patches are given as what follows the name in a bank's line.
    fn song(patches: &[&str], notes: Vec<SongNote>) -> Song {
        let patches = patches.iter().enumerate().map(|(i, line)| Patch::parse_line(&format!("patch arp-{} {line}", i + 1)).unwrap().unwrap()).collect();
        Song { clock_hz: 985_248, frame_cycles: CALL as u32, duration_cycles: 1000 * CALL, chips: 1, patches, notes }
    }

    fn table(steps: &[i16], end: TableEnd) -> PitchProg {
        PitchProg::Table { steps: steps.iter().map(|&cents| PitchStep::Rel(cents)).collect(), end }
    }

    /// The song with another pitch program in its patch `at`.
    fn with(mut song: Song, at: usize, pitch: PitchProg) -> Song {
        song.patches[at].pitch = pitch;
        song
    }

    /// Voice, first call, last call, key and patch of every note.
    fn plain(song: &Song) -> Vec<(u8, u64, u64, Option<u8>, usize)> {
        song.notes.iter().map(|n| (n.voice, n.start_cycle / CALL, n.end_cycle / CALL, n.root, n.patch.unwrap())).collect()
    }

    const SAW: &str = "0266 21 - steady -";

    #[test]
    fn a_chord_is_a_note_for_each_pitch() {
        // Off by what a tune's frequency table is off, in the order the tune steps.
        let one = with(song(&[SAW], vec![note(1, 0, 12, 60, 0)]), 0, table(&[0, 702, 386, 702], TableEnd::Loop(0)));
        let chords = one.with_chords_as_notes();
        assert_eq!(plain(&chords), [(1, 0, 12, Some(60), 0), (1, 0, 12, Some(64), 0), (1, 0, 12, Some(67), 0)]);
        assert_eq!((chords.patches[0].name.as_str(), &chords.patches[0].pitch), ("chord-1", &PitchProg::Steady));
        // A pitch above MIDI's range has no key.
        let high = with(song(&[SAW], vec![note(1, 0, 12, 126, 0)]), 0, table(&[0, 300], TableEnd::Loop(0)));
        assert_eq!(high.with_chords_as_notes().notes.iter().map(|n| n.root).collect::<Vec<_>>(), [Some(126), None]);
    }

    #[test]
    fn what_is_not_a_chord_stays_as_it_is() {
        let notes = vec![note(0, 0, 12, 60, 0)];
        let up = |end| table(&[0, 400, 700], end);
        for (line, pitch) in [
            // Octaves, a vibrato, a wobble, an effect, a figure played once, a fixed pitch
            // in the loop, noise.
            (SAW, table(&[0, 1200], TableEnd::Loop(0))),
            (SAW, table(&[0, 1200, 2400], TableEnd::Loop(0))),
            (SAW, table(&[0, 30, 0, -30], TableEnd::Loop(0))),
            (SAW, table(&[0, 100, 200], TableEnd::Loop(0))),
            (SAW, table(&[0, 3600, 200, 3200, -100, 1500], TableEnd::Loop(0))),
            (SAW, up(TableEnd::Hold)),
            (SAW, PitchProg::Table { steps: vec![PitchStep::Rel(0), PitchStep::Abs(0x1C00)], end: TableEnd::Loop(0) }),
            ("0266 41,80x2,40 const:800 steady -", table(&[500, 0], TableEnd::Loop(0))),
        ] {
            let song = with(song(&[line], notes.clone()), 0, pitch);
            assert_eq!(song.with_chords_as_notes(), song);
        }
    }

    #[test]
    fn a_note_that_ends_before_the_chord_is_one_note() {
        let late = table(&[0, 0, 0, 0, 0, 0, 0, 500], TableEnd::Loop(6));
        let song = with(song(&[SAW, "0266 21,20 - steady -"], vec![note(0, 0, 6, 60, 0), note(0, 10, 17, 60, 0), note(1, 20, 21, 60, 1)]), 0, late.clone());
        // The second patch plays on after its gate, and reaches it there.
        let chords = with(song, 1, late).with_chords_as_notes();
        assert_eq!(plain(&chords).iter().map(|n| (n.1, n.3.unwrap())).collect::<Vec<_>>(), [(0, 60), (10, 60), (10, 65), (20, 60), (20, 65)]);
    }

    #[test]
    fn patches_that_differ_in_the_chord_are_one() {
        let notes = vec![note(0, 0, 9, 72, 0), note(0, 10, 19, 72, 0), note(0, 20, 29, 72, 0), note(1, 0, 9, 60, 1), note(1, 10, 19, 60, 1), note(1, 20, 29, 57, 2), note(1, 30, 39, 57, 2)];
        let three = song(&["0AA9 41 const:800 steady -", "0266 41 const:400 steady -", "0266 41x3 const:500 steady -"], notes);
        let three = with(with(three, 1, table(&[0, 400, 700], TableEnd::Loop(0))), 2, table(&[0, 300], TableEnd::Loop(0)));
        let chords = three.with_chords_as_notes();
        // Played four times to the other's three: it comes first.
        assert_eq!(chords.patches.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["chord-1", "arp-2"]);
        // The pulse of the more used of them.
        assert_eq!(chords.patches[0].pulse, crate::patch::PulseProg::Const(0x400));
        assert_eq!(chords.note_counts(), [10, 3]);
    }

    #[test]
    fn a_key_two_voices_meet_on_is_held_once() {
        let third = table(&[0, 400], TableEnd::Loop(0));
        // C and E on one voice; E and G sharp on another, a little later, then together.
        let late = with(song(&[SAW], vec![note(0, 0, 20, 60, 0), note(1, 5, 10, 64, 0)]), 0, third.clone());
        assert_eq!(plain(&late.with_chords_as_notes()), [(0, 0, 20, Some(60), 0), (0, 0, 5, Some(64), 0), (1, 5, 20, Some(64), 0), (1, 5, 10, Some(68), 0)]);
        let mut second = note(1, 0, 25, 64, 0);
        second.start_cycle += 700;
        let same = with(song(&[SAW], vec![note(0, 0, 20, 60, 0), second]), 0, third);
        assert_eq!(plain(&same.with_chords_as_notes()), [(0, 0, 20, Some(60), 0), (0, 0, 25, Some(64), 0), (1, 0, 25, Some(68), 0)]);
    }

    #[test]
    fn nothing_is_tied_to_a_chord() {
        let tie = |note: SongNote| SongNote { tied: true, ..note };
        let notes = vec![note(0, 0, 9, 60, 1), tie(note(0, 9, 19, 60, 0)), tie(note(0, 19, 29, 62, 1)), tie(note(0, 29, 39, 64, 1))];
        let song = with(song(&[SAW, "0AA9 41 const:800 steady -"], notes), 0, table(&[0, 700], TableEnd::Loop(0)));
        assert_eq!(song.with_chords_as_notes().notes.iter().map(|n| n.tied).collect::<Vec<_>>(), [false, false, false, false, true]);
    }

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
