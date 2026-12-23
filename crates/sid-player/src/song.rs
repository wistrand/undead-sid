//! A tune as notes: what [crate::extract] heard, with every note's time, voice, pitch
//! and instrument kept. The plan and the open questions are in
//! agent_docs/plan-song-export.md.
//!
//! Tune-derived data, as patches are: never write a song made from a third-party tune
//! into the repository.

use crate::bank;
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
    /// Which of its instrument's chords the note plays, counted from 0, where the
    /// instrument has several ([Song::with_chords_on_notes]); 0 everywhere else.
    pub chord: u8,
}

/// A chip's filter at one moment of the tune: what all three voices share.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FilterMove {
    /// When it was so, in a call of the tune's player.
    pub cycle: u64,
    pub chip: u8,
    /// The 11-bit cutoff register.
    pub cutoff: u16,
    pub resonance: u8,
    /// The mode bits of $D418: 0x10 low-pass, 0x20 band-pass, 0x40 high-pass.
    pub modes: u8,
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
    /// The same instruments as version 1 of the format has them (docs/sidpatch.md), one
    /// for each of [Song::patches], with what those have no place for: an envelope
    /// written again under the gate, a cutoff that moves with the note. What is played
    /// and written to a version 1 bank. Empty in a song made by hand: [Song::played]
    /// then converts the patches.
    pub programs: Vec<bank::Patch>,
    /// Every change of each chip's filter (cutoff, resonance, modes), call by call, in
    /// order of time. What plays the filter while the note that has it is of an
    /// instrument that only routes its voice (`bank::Filter::Routed`): the filter then
    /// moves with the song, not with the note. Empty in a song made by hand.
    pub filter: Vec<FilterMove>,
    /// In order of start, then chip, then voice.
    pub notes: Vec<SongNote>,
}

impl Song {
    /// What one chip plays, as a song for one chip (its notes have chip 0), for whatever
    /// plays or checks a single chip. The instruments are all kept, so a patch index
    /// means the same in every chip's song.
    pub fn of_chip(&self, chip: u8) -> Song {
        let notes = self.notes.iter().filter(|note| note.chip == chip).map(|note| SongNote { chip: 0, ..note.clone() }).collect();
        let filter = self.filter.iter().filter(|one| one.chip == chip).map(|one| FilterMove { chip: 0, ..*one }).collect();
        Song { chips: 1, patches: self.patches.clone(), programs: self.programs.clone(), filter, notes, ..*self }
    }

    /// The instruments as they are played: [Song::programs], or where there are none
    /// each of [Song::patches] converted. A patch that cannot be converted is the
    /// format's placeholder.
    pub fn played(&self) -> Vec<bank::Patch> {
        if self.programs.len() == self.patches.len() {
            return self.programs.clone();
        }
        self.patches.iter().map(|patch| bank::Patch::from_version0(patch).unwrap_or_else(|_| bank::Patch::placeholder())).collect()
    }

    /// Notes a second for each chip, if there are more than [NOTES_A_SECOND_MAX]: the
    /// tune is then not played by a player with notes and instruments (it pours
    /// patterns into the registers, say), and the song and its instruments say little
    /// about it. None for a song that can be trusted that far.
    pub fn too_many_notes(&self) -> Option<f64> {
        let seconds = self.duration_cycles as f64 / self.clock_hz.max(1) as f64;
        let rate = self.notes.len() as f64 / seconds.max(1.0) / self.chips.max(1) as f64;
        Some(rate).filter(|&rate| rate > NOTES_A_SECOND_MAX)
    }

    /// How many notes each of [Song::patches] plays, tied notes included.
    pub fn note_counts(&self) -> Vec<usize> {
        let mut counts = vec![0; self.patches.len()];
        for count in self.notes.iter().filter_map(|note| note.patch) {
            counts[count] += 1;
        }
        counts
    }

    /// The song with the chord of an arpeggio kept on the note: instruments that differ
    /// in nothing but the chord they step through are one, which holds each chord as a
    /// pitch table of its own (a pitch of kind "chords" in version 1 of the format,
    /// most used first), and every note says which it plays ([SongNote::chord]). What is
    /// played is unchanged, and [crate::recon] replays such a song as any other.
    ///
    /// A chord is what [Song::with_chords_as_notes] takes for one. An instrument holds
    /// [CHORDS_MAX] of them; further ones stay instruments of their own. Only
    /// [Song::programs] can hold the chords: of such an instrument [Song::patches] has
    /// the first chord alone, so never write this song as a version 0 bank.
    pub fn with_chords_on_notes(&self) -> Song {
        let played = self.played();
        // Each sound (a program without its pitch) with the instruments joined in it, and
        // whether it takes chords at all.
        let mut sounds: Vec<(bank::Patch, Vec<usize>, bool)> = Vec::new();
        // For each instrument, its sound and its chord there.
        let mut place: Vec<(usize, usize)> = Vec::with_capacity(played.len());
        for (i, program) in played.iter().enumerate() {
            let joins = self.patches.get(i).is_some_and(|patch| chord(patch).is_some()) && matches!(&program.pitch, Some(bank::Pitch::Table { steps, .. }) if steps.len() <= CHORD_STEPS_MAX);
            let sound = bank::Patch { pitch: None, ..program.clone() };
            match sounds.iter().position(|(one, members, takes)| joins && *takes && members.len() < CHORDS_MAX && *one == sound) {
                Some(at) => {
                    place.push((at, sounds[at].1.len()));
                    sounds[at].1.push(i);
                }
                None => {
                    place.push((sounds.len(), 0));
                    sounds.push((sound, vec![i], joins));
                }
            }
        }
        // Most used first, as in any song.
        let counts = self.note_counts();
        let uses = |members: &[usize]| members.iter().map(|&i| counts[i]).sum::<usize>();
        let mut order: Vec<usize> = (0..sounds.len()).collect();
        order.sort_by_key(|&at| std::cmp::Reverse(uses(&sounds[at].1)));
        let mut rank_of = vec![0; sounds.len()];
        let (mut patches, mut programs) = (Vec::with_capacity(order.len()), Vec::with_capacity(order.len()));
        for (rank, &at) in order.iter().enumerate() {
            rank_of[at] = rank;
            let members = &sounds[at].1;
            let (mut patch, mut program) = (self.patches[members[0]].clone(), played[members[0]].clone());
            let mut role = patch.name.rsplit_once('-').map_or(patch.name.as_str(), |(role, _)| role).to_string();
            if members.len() > 1 {
                let tables = members.iter().filter_map(|&i| played[i].pitch.as_ref()?.table(0)).map(|(steps, end)| (steps.to_vec(), *end));
                program.pitch = Some(bank::Pitch::Chords(tables.collect()));
                role = "chord".to_string();
            }
            patch.name = format!("{role}-{}", rank + 1);
            patches.push(patch);
            programs.push(program);
        }
        let notes = self.notes.iter().map(|note| match note.patch.and_then(|i| place.get(i)) {
            // An instrument joined to none keeps what its notes said: it may have chords
            // from an earlier joining.
            Some(&(at, chord)) => SongNote { patch: Some(rank_of[at]), chord: if sounds[at].1.len() > 1 { chord as u8 } else { note.chord }, ..note.clone() },
            None => note.clone(),
        }).collect();
        Song { patches, programs, filter: self.filter.clone(), notes, ..*self }
    }

    /// The song with every chord a voice arpeggiates written as one note per pitch, for
    /// editing the harmony or for other synthesizers. Which notes are chords and what is
    /// lost is in agent_docs/design-arpeggio-chords.md.
    ///
    /// Several notes of one voice sound at once in it, which no other song has: never
    /// give it to [crate::recon]. Its patches are not those of `self`: a chord's has no
    /// arpeggio left, and patches that differed in their chord only are one. Never call
    /// it on a song from [Song::with_chords_on_notes]: it reads each instrument's chord
    /// from its patch, which there has the first chord alone.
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
        let mut programs = Vec::new();
        for (rank, &i) in order.iter().enumerate() {
            rank_of[i] = rank;
            let mut patch = sounds[i].0.clone();
            let role = if chords[i].is_some() { "chord" } else { patch.name.rsplit_once('-').map_or(patch.name.as_str(), |(role, _)| role) };
            patch.name = format!("{role}-{}", rank + 1);
            // What the patch has no place for goes with it.
            if let (Some(old), true) = (self.programs.get(i), self.programs.len() == self.patches.len()) {
                let mut program = old.clone();
                if chords[i].is_some() {
                    program.pitch = None;
                }
                programs.push(program);
            }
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
        Song { patches, programs, filter: self.filter.clone(), notes: one_at_a_time(notes, &with_chords, call), ..*self }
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

/// The most notes a second on one chip that [Song::too_many_notes] takes for music
/// with notes. PROVISIONAL: a choice between the 33.5 of the busiest of 93 tunes
/// measured and the 357 of one that writes patterns to every register
/// (findings-measurements.md, 2026-12-23).
pub const NOTES_A_SECOND_MAX: f64 = 100.0;

/// The most chords one instrument holds in [Song::with_chords_on_notes], and the most
/// steps the pitch table of a chord may have to be joined: what the program of
/// `sid-instrument` holds (`PROGRAM_CHORDS` and the table in `pitch`,
/// `PROGRAM_CHORD_STEPS`). A MIDI file does not say a note's chord: never write a
/// song from it with [crate::midi::to_midi].
pub const CHORDS_MAX: usize = 14;
pub const CHORD_STEPS_MAX: usize = 24;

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
        SongNote { start_cycle: from * CALL, end_cycle: to * CALL, voice, chip: 0, root: Some(root), tuning_cents: 0, patch: Some(patch), tied: false, restarts: false, restruck: false, chord: 0 }
    }

    /// Patches are given as what follows the name in a bank's line.
    fn song(patches: &[&str], notes: Vec<SongNote>) -> Song {
        let patches = patches.iter().enumerate().map(|(i, line)| Patch::parse_line(&format!("patch arp-{} {line}", i + 1)).unwrap().unwrap()).collect();
        Song { clock_hz: 985_248, frame_cycles: CALL as u32, duration_cycles: 1000 * CALL, chips: 1, patches, programs: Vec::new(), filter: Vec::new(), notes }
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
    fn chords_on_notes_join_the_instruments_and_number_the_chords() {
        // A major and a minor arpeggio of one sound, a steady sound, and the major
        // arpeggio on another waveform.
        let lines = ["0088 21 const:430 tab:loop:0,4,7 -", "0088 21 const:430 tab:loop:0,3,7 -", "0088 41 const:800 steady -", "0088 11 const:430 tab:loop:0,4,7 -"];
        let notes = vec![note(0, 0, 10, 60, 0), note(0, 10, 20, 62, 1), note(0, 20, 30, 64, 1), note(1, 0, 30, 36, 2), note(2, 0, 30, 48, 3)];
        let plain = song(&lines, notes);
        let joined = plain.with_chords_on_notes();
        assert_eq!(joined.patches.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["chord-1", "arp-2", "arp-3"]);
        assert_eq!(joined.programs.len(), 3);
        let Some(bank::Pitch::Chords(chords)) = &joined.programs[0].pitch else { panic!("{:?}", joined.programs[0].pitch) };
        let cents = |at: usize| chords[at].0.iter().map(|step| match step { bank::PitchStep::Cents(cents) => *cents, _ => 0 }).collect::<Vec<_>>();
        assert_eq!((cents(0), cents(1)), (vec![0, 400, 700], vec![0, 300, 700]));
        // The patch of a joined instrument has its first chord.
        assert_eq!(joined.patches[0].pitch, plain.patches[0].pitch);
        assert_eq!(joined.notes.iter().map(|n| (n.patch, n.chord)).collect::<Vec<_>>(), [(Some(0), 0), (Some(0), 1), (Some(0), 1), (Some(1), 0), (Some(2), 0)]);
        // What is played is the same, register for register.
        assert_eq!(crate::recon::replay(&joined), crate::recon::replay(&plain));
        // Done again, nothing is left to join.
        assert_eq!(joined.with_chords_on_notes().notes, joined.notes);
    }

    #[test]
    fn a_song_with_more_notes_than_a_player_plays_says_so() {
        // 1000 calls are 20 seconds. Three notes a call on three voices is 150 a second.
        let busy: Vec<SongNote> = (0..1000).flat_map(|call| (0..3).map(move |voice| note(voice, call, call + 1, 60, 0))).collect();
        let lines = ["0088 21 const:430 steady -"];
        assert_eq!(song(&lines, busy.clone()).too_many_notes().map(|rate| rate.round()), Some(150.0));
        // A note every fourth call on each voice is not too many.
        let calm: Vec<SongNote> = busy.into_iter().filter(|note| note.start_cycle / CALL % 4 == 0).collect();
        assert_eq!(song(&lines, calm).too_many_notes(), None);
        // Two chips have twice the notes for the same rate.
        let mut two = song(&lines, (0..1000).flat_map(|call| (0..3).map(move |voice| note(voice, call, call + 1, 60, 0))).collect());
        two.chips = 2;
        assert_eq!(two.too_many_notes(), None);
    }

    #[test]
    fn chords_as_notes_keep_what_only_the_programs_hold() {
        let lines = ["0088 21 const:430 tab:loop:0,4,7 -", "0088 15 - steady -"];
        let mut plain = song(&lines, vec![note(0, 0, 10, 60, 0), note(1, 0, 10, 48, 1)]);
        plain.programs = plain.played();
        plain.programs[0].envelope.steps = vec![(2, bank::Adsr::from_word(0x08F6))];
        plain.programs[1].modulator = Some(bank::Modulator::Interval(700));
        let written = plain.with_chords_as_notes();
        assert_eq!(written.programs.len(), written.patches.len());
        let chord = written.patches.iter().position(|patch| patch.name.starts_with("chord")).unwrap();
        assert_eq!((&written.programs[chord].pitch, written.programs[chord].envelope.steps.len()), (&None, 1));
        assert_eq!(written.programs[1 - chord].modulator, Some(bank::Modulator::Interval(700)));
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
