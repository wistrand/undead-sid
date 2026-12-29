//! A song in version 1 of the .sidsong format (docs/sidsong.md, a DRAFT): its data,
//! read from JSON and written to it, and taken from and to a [Song].
//!
//! The format's own model, as [crate::bank] is the patch format's. Times are whole
//! calls of the song's player; a [Song] has them in chip cycles, and what plays one
//! ([crate::recon::replay]) starts its notes on video frames.
//!
//! Tune-derived data when it comes from a tune: never write such a song into the
//! repository.

use crate::bank::{self, Bank, Clock, Model, Places};
use crate::json::{self, Value};
use crate::song::{self, Song, SongNote};
use std::borrow::Cow;

/// The most calls a song has, and the last a note or a move may be at: a day at 194
/// calls a second.
pub const CALLS_MAX: u32 = 0x00FF_FFFF;
/// The most calls a slide takes.
pub const SLIDE_MAX: u32 = 65_535;
/// The most times a play repeats its pattern.
pub const TIMES_MAX: u32 = 65_535;
/// The furthest a play moves its pattern's notes, in semitones, up or down.
pub const TRANSPOSE_MAX: i16 = 127;
/// The most notes the plays of a song may write out, counted as [SidSong::play_notes]
/// counts them.
pub const PLAYED_MAX: usize = 1 << 20;
/// The loudest a chip or a track is in the mix, in hundredths: twice as loud as it is.
pub const LEVEL_MAX: u8 = 200;
/// The furthest to a side a chip or a track is put: to the left below 0.
pub const PAN_MAX: i8 = 100;
/// The most characters the id of a pattern or of a track has, as a patch's.
pub const ID_MAX: usize = 64;
/// The most remarks a reader keeps. A file can earn one for every few bytes of it, each
/// with the id of what it is about.
pub const REMARKS_MAX: usize = 1000;
/// The cycles of the clock a beat may have in a tempo change.
pub const BEAT_CYCLES: (i64, i64) = (1000, 1_000_000_000);

/// How a note joins the one the voice holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Tie {
    /// It does not: a note-on.
    #[default]
    None,
    /// The held note moves to this pitch. Every program runs on.
    Pitch,
    /// As [Tie::Pitch], and the pitch program of this note's patch starts.
    Program,
    /// Every program of this note's patch starts; the gate stays up, so the envelope
    /// runs on.
    Strike,
}

impl Tie {
    const NAMES: [(&'static str, Tie); 3] = [("pitch", Tie::Pitch), ("program", Tie::Program), ("strike", Tie::Strike)];
}

#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    /// The call it starts in, the first being 0.
    pub at: u32,
    /// Calls until its note-off, at least 1.
    pub length: u32,
    pub chip: u8,
    pub voice: u8,
    /// MIDI note number. A note without one is not played.
    pub note: Option<u8>,
    /// How far the pitch is from the note, in cents, -100 to 100.
    pub cents: i16,
    /// The id of its patch in the song's bank. A note without one is not played.
    pub patch: Option<String>,
    pub tie: Tie,
    /// Which of its patch's chords it plays, the first being 0.
    pub chord: u8,
    /// Calls over which the pitch gets here from the held note's, for a note tied by
    /// [Tie::Pitch] or [Tie::Program]. 0: at once.
    pub slide: u32,
    /// A name for the part the note belongs to. For people.
    pub label: Option<String>,
}

/// A run of notes for one voice, named once and put into the song by its plays.
#[derive(Clone, Debug, PartialEq)]
pub struct Pattern {
    pub id: String,
    /// Calls from the start of one repeat to the start of the next, at least 1.
    pub length: u32,
    /// In order of [Note::at], which here counts from the pattern's start and is below
    /// its length. Chip and voice are the play's: here they are 0 and mean nothing. A
    /// note without a patch or a label has the play's.
    pub notes: Vec<Note>,
}

/// A pattern put into the song: from a call on, on a voice, so many times in a row.
#[derive(Clone, Debug, PartialEq)]
pub struct Play {
    /// The call its first repeat starts in.
    pub at: u32,
    /// The id of its pattern.
    pub pattern: String,
    /// The id of the track it is played on. None: on a voice of a chip, which chip and
    /// voice say; with a track they are 0 and mean nothing, and it has no patch.
    pub track: Option<String>,
    pub chip: u8,
    pub voice: u8,
    /// How many times in a row, at least 1.
    pub times: u32,
    /// Semitones added to every note of the pattern.
    pub transpose: i16,
    /// The patch of the pattern's notes that name none.
    pub patch: Option<String>,
    /// Likewise the label. For people.
    pub label: Option<String>,
}

/// A note of a track: when, how long and which. How it sounds is its instrument's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackNote {
    pub at: u32,
    /// Calls until it is let go, at least 1.
    pub length: u32,
    /// MIDI note number.
    pub note: u8,
}

/// How loud a chip or a track is among the others, and where between left and right:
/// for what plays a song on two channels. Nothing a chip's registers hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    /// Hundredths of its own level, 0 to [LEVEL_MAX].
    pub level: u8,
    /// -[PAN_MAX] is all to the left, 0 the middle, [PAN_MAX] all to the right.
    pub pan: i8,
}

impl Default for Place {
    fn default() -> Place {
        Place { level: 100, pan: 0 }
    }
}

impl Place {
    fn from_json(value: &Value) -> Result<Place, String> {
        Ok(Place { level: bank::int_or(value, "level", 0, LEVEL_MAX as i64)?.unwrap_or(100) as u8, pan: bank::int_or(value, "pan", -(PAN_MAX as i64), PAN_MAX as i64)?.unwrap_or(0) as i8 })
    }

    fn fits(&self) -> bool {
        self.level <= LEVEL_MAX && (-PAN_MAX..=PAN_MAX).contains(&self.pan)
    }

    /// The members that are not the default.
    fn members(&self) -> Vec<(&'static str, Value)> {
        let mut members = Vec::new();
        if self.level != 100 {
            members.push(("level", bank::n(self.level)));
        }
        if self.pan != 0 {
            members.push(("pan", bank::n(self.pan)));
        }
        members
    }
}

/// A part of the song that no chip of it plays: notes for an instrument that is named,
/// with that instrument's own sound. This crate keeps a track and plays none: the
/// reference player and the .sid writer are for the chips.
#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    /// What plays name it by.
    pub id: String,
    /// For people.
    pub name: Option<String>,
    /// What plays it, by the name its maker gave it.
    pub instrument: String,
    /// The sound, as that instrument has it: a JSON object this crate reads nothing of
    /// and writes as it came.
    pub sound: Value,
    pub place: Place,
    /// The notes it has outside any pattern, in order of [TrackNote::at]. Any number at
    /// once. All of them are [SidSong::track_notes].
    pub notes: Vec<TrackNote>,
}

impl Track {
    /// A track, if no other has its id. A note of it that cannot be read is left out
    /// and named in the remarks.
    fn from_json(value: &Value, calls: u32, taken: &Places, remarks: &mut Remarks) -> Result<Track, String> {
        if value.as_object().is_none() {
            return Err("not an object".to_string());
        }
        let name = |key: &str| match value.get(key) {
            None => Ok(None),
            Some(Value::String(name)) => Ok(Some(name.clone())),
            Some(other) => Err(format!("{key} {other} is not a string")),
        };
        let id = id_of(value)?;
        if taken.get(&id).is_some() {
            return Err(format!("another track has the id {}", json::quote(&id)));
        }
        let instrument = name("instrument")?.filter(|instrument| !instrument.is_empty()).ok_or("no instrument")?;
        let sound = value.get("sound").filter(|sound| sound.as_object().is_some()).ok_or("no sound, or one that is not an object")?.clone();
        let place = Place::from_json(value)?;
        let mut notes = Vec::new();
        for (at, note) in list(value, "notes")?.iter().enumerate() {
            let read = || -> Result<TrackNote, String> {
                if note.as_object().is_none() {
                    return Err("not an object".to_string());
                }
                Ok(TrackNote { at: bank::int(note, "at", 0, calls as i64 - 1)? as u32, length: bank::int(note, "length", 1, CALLS_MAX as i64)? as u32, note: bank::int(note, "note", 0, 127)? as u8 })
            };
            match read() {
                Ok(note) => notes.push(note),
                Err(e) => remarks.push(format!("track {}: note {} is left out: {e}", json::quote(&id), at + 1)),
            }
        }
        in_order(&mut notes, |note| note.at);
        // The name is for people: one that is none is no reason to lose the track.
        let name = name("name").unwrap_or_else(|e| {
            remarks.push(format!("track {}: its name is ignored: {e}", json::quote(&id)));
            None
        });
        Ok(Track { id, name, instrument, sound, place, notes })
    }
}

/// How long a beat is from a call on. For people.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tempo {
    pub at: u32,
    /// Cycles of the song's clock a beat, within [BEAT_CYCLES].
    pub cycles: u32,
}

/// A chip's filter from a call on, where the song has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FilterMove {
    pub at: u32,
    pub chip: u8,
    pub cutoff: u16,
    /// The cutoff it then moves to in a line, and the calls that takes, at least 1.
    pub line: Option<(u16, u32)>,
    pub resonance: u8,
    /// The mode bits of $D418: 0x10 low-pass, 0x20 band-pass, 0x40 high-pass.
    pub modes: u8,
}

impl FilterMove {
    /// The cutoff so many calls after the move: its own, or where its line stands, to
    /// the nearest value and a half upward, and the line's end from there on.
    pub fn cutoff_after(&self, calls: u64) -> u16 {
        match self.line {
            Some((to, over)) if calls < over as u64 => {
                let (way, over) = (to as i64 - self.cutoff as i64, over as i64);
                (self.cutoff as i64 + (2 * way * calls as i64 + over).div_euclid(2 * over)) as u16
            }
            Some((to, _)) => to,
            None => self.cutoff,
        }
    }
}

/// Runs of moves in successive calls that each take a chip's cutoff on by the same
/// amount, as one move with a line: what a tune's player does when it adds to the
/// cutoff each call. The cutoff in every call is what it was. Of several moves of a
/// chip in one call the last is kept.
fn lines(moves: &[FilterMove]) -> Vec<FilterMove> {
    let mut out: Vec<FilterMove> = Vec::new();
    for chip in 0..3u8 {
        let mut of: Vec<FilterMove> = Vec::new();
        for one in moves.iter().filter(|one| one.chip == chip) {
            if of.last().is_some_and(|last| last.at == one.at) {
                of.pop();
            }
            of.push(*one);
        }
        let mut first = 0;
        while first < of.len() {
            let next = |at: usize| of[at + 1].line.is_none() && of[at].line.is_none() && of[at + 1].at == of[at].at + 1 && (of[at + 1].resonance, of[at + 1].modes) == (of[at].resonance, of[at].modes);
            let step = |at: usize| of[at + 1].cutoff as i32 - of[at].cutoff as i32;
            let mut last = first;
            while last + 1 < of.len() && next(last) && step(last) != 0 && step(last) == step(first) {
                last += 1;
            }
            // Two moves are shorter as they are.
            if last - first >= 2 {
                out.push(FilterMove { line: Some((of[last].cutoff, (last - first) as u32)), ..of[first] });
                first = last + 1;
            } else {
                out.push(of[first]);
                first += 1;
            }
        }
    }
    in_order(&mut out, |one| one.at);
    out
}

/// A chip's volume from a call on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VolumeMove {
    pub at: u32,
    pub chip: u8,
    pub volume: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SidSong {
    pub clock: Clock,
    /// Cycles of the clock between two calls. None: one video frame.
    pub rate: Option<u32>,
    /// SID chips, 1 to 3.
    pub chips: u8,
    /// How long the song is, in calls.
    pub calls: u32,
    /// The call the song goes on at after its last: it goes round. None: it ends.
    pub loop_at: Option<u32>,
    /// What each chip is, the first chip first: a hint, as a bank's. Empty where it is
    /// not known, else one for each chip.
    pub models: Vec<Model>,
    /// Calls a beat. For people.
    pub beat: Option<u32>,
    pub notice: Option<String>,
    pub title: Option<String>,
    pub author: Option<String>,
    pub released: Option<String>,
    pub tool: Option<String>,
    pub bank: Bank,
    /// The notes the song has outside its patterns. In order of [Note::at]; within a
    /// call, in the order they are played. The notes that are played are
    /// [SidSong::all_notes]: these, and what the plays write out.
    pub notes: Vec<Note>,
    pub patterns: Vec<Pattern>,
    /// In order of [Play::at].
    pub plays: Vec<Play>,
    pub filter: Vec<FilterMove>,
    pub volume: Vec<VolumeMove>,
    /// The parts that an instrument plays and no chip.
    pub tracks: Vec<Track>,
    /// Each chip among the others, the first chip first. Empty where nothing is said,
    /// else one for each chip.
    pub mix: Vec<Place>,
    /// Where the beats are when a beat is no whole number of calls, or changes length:
    /// in order of [Tempo::at]. For people.
    pub tempo: Vec<Tempo>,
    /// What the reader left out or changed, for a person to read. Not written.
    pub remarks: Vec<String>,
}

impl Default for SidSong {
    /// One call of nothing on one PAL chip, with an empty bank. For a song built in
    /// code: name what it has and take the rest from here, so that a member added to
    /// the format later is no change to the code.
    fn default() -> SidSong {
        SidSong {
            clock: Clock::Pal,
            rate: None,
            chips: 1,
            calls: 1,
            loop_at: None,
            models: Vec::new(),
            beat: None,
            notice: None,
            title: None,
            author: None,
            released: None,
            tool: None,
            bank: Bank::default(),
            notes: Vec::new(),
            patterns: Vec::new(),
            plays: Vec::new(),
            filter: Vec::new(),
            volume: Vec::new(),
            tracks: Vec::new(),
            mix: Vec::new(),
            tempo: Vec::new(),
            remarks: Vec::new(),
        }
    }
}

/// What a reader has to say: the first [REMARKS_MAX] of it, and how many more there
/// were. 70000 notes that could not be read in a track with an id of 64 kB were 4.5 GB
/// of remarks from a file of 200 kB (2026-12-29).
struct Remarks {
    said: Vec<String>,
    more: usize,
}

impl Remarks {
    fn push(&mut self, remark: String) {
        match self.said.len() < REMARKS_MAX {
            true => self.said.push(remark),
            false => self.more += 1,
        }
    }

    fn done(mut self) -> Vec<String> {
        if self.more > 0 {
            self.said.push(format!("and {} more that are not listed", self.more));
        }
        self.said
    }
}

/// The id of a pattern or of a track: a name of 1 to [ID_MAX] characters.
fn id_of(value: &Value) -> Result<String, String> {
    match value.get("id") {
        Some(Value::String(id)) if id.is_empty() => Err("no id".to_string()),
        Some(Value::String(id)) if id.chars().nth(ID_MAX).is_some() => Err(format!("its id is longer than {ID_MAX} characters")),
        Some(Value::String(id)) => Ok(id.clone()),
        Some(Value::Array(_) | Value::Object(_)) => Err("its id is not a name".to_string()),
        Some(other) => Err(format!("id {other} is not a name")),
        None => Err("no id".to_string()),
    }
}

fn text(value: &Value, key: &str, remarks: &mut Remarks) -> Option<String> {
    match value.get(key) {
        None => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(other) => {
            remarks.push(format!("{key} is ignored: {other} is not a string"));
            None
        }
    }
}

/// Whether the arrays and objects of a value nest no deeper than so many levels, the
/// value itself being the first if it is one.
fn shallow(value: &Value, levels: usize) -> bool {
    match value {
        Value::Array(items) => levels > 0 && items.iter().all(|item| shallow(item, levels - 1)),
        Value::Object(members) => levels > 0 && members.iter().all(|(_, member)| shallow(member, levels - 1)),
        _ => true,
    }
}

/// A list put in the order of a time, what shares a time staying in the order it had.
/// Every list of a song is ordered here, by the one sort below: a sort of its own for
/// each kind of thing costs the site's wasm some 5 kB apiece.
fn in_order<T>(items: &mut [T], at: impl Fn(&T) -> u32) {
    if items.windows(2).all(|pair| at(&pair[0]) <= at(&pair[1])) {
        return;
    }
    let mut order: Vec<(u32, usize)> = items.iter().enumerate().map(|(place, item)| (at(item), place)).collect();
    sort_pairs(&mut order);
    // What belongs at k is at order[k].1. Each round of places that hand on to one
    // another is gone through once, swapping, and marked done by naming itself: no
    // second list of the things, which for a million notes was the size of the first.
    for start in 0..order.len() {
        let mut k = start;
        loop {
            let from = std::mem::replace(&mut order[k].1, k);
            if from == start {
                break;
            }
            items.swap(k, from);
            k = from;
        }
    }
}

#[inline(never)]
fn sort_pairs(order: &mut [(u32, usize)]) {
    order.sort_unstable();
}

fn list<'a>(value: &'a Value, key: &str) -> Result<&'a [Value], String> {
    match value.get(key) {
        None => Ok(&[]),
        Some(list) => list.as_array().ok_or(format!("{key} must be a list")),
    }
}

impl Note {
    /// A note of the song, or with `within` the length of a pattern, a note of that
    /// pattern: its time is then below that, and it has no chip and no voice.
    fn from_json(value: &Value, chips: u8, calls: u32, patches: &Places, within: Option<u32>) -> Result<Note, String> {
        if value.as_object().is_none() {
            return Err("not an object".to_string());
        }
        let at = bank::int(value, "at", 0, within.unwrap_or(calls) as i64 - 1)? as u32;
        let patch = match value.get("patch") {
            None => None,
            Some(Value::String(id)) if patches.get(id).is_some() => Some(id.clone()),
            Some(other) => return Err(format!("patch {other} is not the id of a patch of the bank")),
        };
        let tie = match value.get("tie") {
            None => Tie::None,
            Some(name) => Tie::NAMES.iter().find(|(known, _)| name.as_str() == Some(known)).ok_or(format!("tie {name} is not known"))?.1,
        };
        let label = match value.get("label") {
            None => None,
            Some(Value::String(label)) => Some(label.clone()),
            Some(other) => return Err(format!("label {other} is not a string")),
        };
        Ok(Note {
            at,
            length: bank::int(value, "length", 1, CALLS_MAX as i64)? as u32,
            chip: if within.is_some() { 0 } else { bank::int_or(value, "chip", 0, chips as i64 - 1)?.unwrap_or(0) as u8 },
            voice: if within.is_some() { 0 } else { bank::int(value, "voice", 0, 2)? as u8 },
            note: bank::int_or(value, "note", 0, 127)?.map(|note| note as u8),
            cents: bank::int_or(value, "cents", -100, 100)?.unwrap_or(0) as i16,
            patch,
            tie,
            chord: bank::int_or(value, "chord", 0, 255)?.unwrap_or(0) as u8,
            slide: bank::int_or(value, "slide", 1, SLIDE_MAX as i64)?.unwrap_or(0) as u32,
            label,
        })
    }

    /// As the file has it; a note of a pattern without chip and voice.
    fn to_json(&self, of_pattern: bool) -> Value {
        let mut members = vec![("at", bank::n(self.at)), ("length", bank::n(self.length))];
        if self.chip != 0 && !of_pattern {
            members.push(("chip", bank::n(self.chip)));
        }
        if !of_pattern {
            members.push(("voice", bank::n(self.voice)));
        }
        members.extend(self.note.map(|note| ("note", bank::n(note))));
        if self.cents != 0 {
            members.push(("cents", bank::n(self.cents)));
        }
        members.extend(self.patch.as_deref().map(|id| ("patch", Value::from(id))));
        members.extend(Tie::NAMES.iter().find(|(_, tie)| *tie == self.tie).map(|(name, _)| ("tie", Value::from(*name))));
        if self.chord != 0 {
            members.push(("chord", bank::n(self.chord)));
        }
        if self.slide != 0 {
            members.push(("slide", bank::n(self.slide)));
        }
        members.extend(self.label.as_deref().map(|label| ("label", Value::from(label))));
        bank::object(members)
    }
}

impl Pattern {
    /// A pattern, if no other has its id. A note of it that cannot be read is left out
    /// and named in the remarks.
    fn from_json(value: &Value, chips: u8, calls: u32, patches: &Places, taken: &Places, remarks: &mut Remarks) -> Result<Pattern, String> {
        if value.as_object().is_none() {
            return Err("not an object".to_string());
        }
        let id = id_of(value)?;
        if taken.get(&id).is_some() {
            return Err(format!("another pattern has the id {}", json::quote(&id)));
        }
        let length = bank::int(value, "length", 1, CALLS_MAX as i64)? as u32;
        let (mut notes, mut placed) = (Vec::new(), false);
        for (place, note) in value.get("notes").and_then(Value::as_array).ok_or("no list of notes")?.iter().enumerate() {
            placed |= note.get("voice").is_some() || note.get("chip").is_some();
            match Note::from_json(note, chips, calls, patches, Some(length)) {
                Ok(note) => notes.push(note),
                Err(e) => remarks.push(format!("pattern {}: note {} is left out: {e}", json::quote(&id), place + 1)),
            }
        }
        if placed {
            remarks.push(format!("pattern {}: the voice and the chip of its notes are ignored, its plays say them", json::quote(&id)));
        }
        in_order(&mut notes, |note| note.at);
        Ok(Pattern { id, length, notes })
    }
}

impl Play {
    /// A play as the file has it. Whether the song has its pattern and its patch is
    /// [SidSong::play_fits]'s.
    fn from_json(value: &Value) -> Result<Play, String> {
        if value.as_object().is_none() {
            return Err("not an object".to_string());
        }
        let name = |key: &str| match value.get(key) {
            None => Ok(None),
            Some(Value::String(name)) => Ok(Some(name.clone())),
            Some(other) => Err(format!("{key} {other} is not a string")),
        };
        let track = name("track")?;
        if track.is_some() && ["voice", "chip", "patch"].iter().any(|key| value.get(key).is_some()) {
            return Err("it names a track, and a voice, a chip or a patch with it".to_string());
        }
        Ok(Play {
            at: bank::int(value, "at", 0, CALLS_MAX as i64 - 1)? as u32,
            pattern: name("pattern")?.ok_or("no pattern")?,
            chip: bank::int_or(value, "chip", 0, 2)?.unwrap_or(0) as u8,
            voice: if track.is_some() { 0 } else { bank::int(value, "voice", 0, 2)? as u8 },
            track,
            times: bank::int_or(value, "times", 1, TIMES_MAX as i64)?.unwrap_or(1) as u32,
            transpose: bank::int_or(value, "transpose", -(TRANSPOSE_MAX as i64), TRANSPOSE_MAX as i64)?.unwrap_or(0) as i16,
            patch: name("patch")?,
            label: name("label")?,
        })
    }

    fn to_json(&self) -> Value {
        let mut members = vec![("at", bank::n(self.at)), ("pattern", Value::from(self.pattern.as_str()))];
        match self.track.as_deref() {
            Some(track) => members.push(("track", Value::from(track))),
            None => {
                if self.chip != 0 {
                    members.push(("chip", bank::n(self.chip)));
                }
                members.push(("voice", bank::n(self.voice)));
            }
        }
        if self.times != 1 {
            members.push(("times", bank::n(self.times)));
        }
        if self.transpose != 0 {
            members.push(("transpose", bank::n(self.transpose)));
        }
        members.extend(self.patch.as_deref().map(|id| ("patch", Value::from(id))));
        members.extend(self.label.as_deref().map(|label| ("label", Value::from(label))));
        bank::object(members)
    }
}

/// The lowest and the highest pitch of a pattern's notes. None where none has a pitch.
fn span(pattern: &Pattern) -> Option<(u8, u8)> {
    pattern.notes.iter().filter_map(|note| note.note).fold(None, |span, note| Some(span.map_or((note, note), |(low, high): (u8, u8)| (low.min(note), high.max(note)))))
}

impl SidSong {
    /// The pattern with an id.
    pub fn pattern(&self, id: &str) -> Option<&Pattern> {
        self.patterns.iter().find(|one| one.id == id)
    }

    /// A play's pattern, or why the play is none of this song's: a number out of its
    /// range, a pattern or a patch the song has not, a note moved out of the scale.
    ///
    /// `spans` has the lowest and the highest pitch of each pattern ([span]), found once.
    /// Going through the pattern's notes for each play is the plays times the notes: 55000
    /// plays of a pattern of 90000 notes, a file of 3.6 MB, took 3.6 s (2026-12-29).
    fn play_fits(&self, play: &Play, patterns: &Places, tracks: &Places, patches: &Places, spans: &[Option<(u8, u8)>]) -> Result<&Pattern, String> {
        let place = patterns.get(&play.pattern).filter(|&place| place < self.patterns.len()).ok_or(format!("pattern {} is not the id of a pattern of the song", json::quote(&play.pattern)))?;
        let pattern = &self.patterns[place];
        if play.at >= self.calls || play.chip >= self.chips || play.voice > 2 || !(1..=TIMES_MAX).contains(&play.times) || !(-TRANSPOSE_MAX..=TRANSPOSE_MAX).contains(&play.transpose) {
            return Err(format!("a number is out of its range: {play:?}"));
        }
        if let Some(id) = play.patch.as_deref().filter(|id| patches.get(id).is_none()) {
            return Err(format!("patch {} is not the id of a patch of the bank", json::quote(id)));
        }
        if let Some(id) = play.track.as_deref() {
            if tracks.get(id).is_none() {
                return Err(format!("track {} is not the id of a track of the song", json::quote(id)));
            }
            if play.chip != 0 || play.voice != 0 || play.patch.is_some() {
                return Err(format!("it names a track, and a voice, a chip or a patch with it: {play:?}"));
            }
        }
        let ends = spans.get(place).copied().flatten().map_or([None, None], |(low, high)| [Some(low), Some(high)]);
        if let Some(note) = ends.into_iter().flatten().find(|&note| !(0..=127).contains(&(note as i16 + play.transpose))) {
            return Err(format!("moved by {} its note {note} is outside 0 to 127", play.transpose));
        }
        Ok(pattern)
    }

    /// The lowest and the highest pitch of each pattern, for [SidSong::play_fits].
    fn spans(&self) -> Vec<Option<(u8, u8)>> {
        self.patterns.iter().map(span).collect()
    }

    /// The notes a play counts as, against [PLAYED_MAX]: its pattern's, for each repeat
    /// that starts before the song ends. As many as a usize holds where they are more:
    /// 65535 repeats of a long pattern are past 32 bits, which is all a browser has.
    pub fn play_notes(&self, play: &Play) -> usize {
        self.pattern(&play.pattern).map_or(0, |pattern| self.counted(pattern, play))
    }

    /// [SidSong::play_notes] of a play whose pattern is at hand.
    fn counted(&self, pattern: &Pattern, play: &Play) -> usize {
        if pattern.length == 0 || play.at >= self.calls {
            return 0;
        }
        let repeats = (self.calls - play.at).div_ceil(pattern.length).min(play.times) as u64;
        usize::try_from(repeats.saturating_mul(pattern.notes.len() as u64)).unwrap_or(usize::MAX)
    }

    fn pattern_places(&self) -> Places {
        Places::of(self.patterns.iter().map(|one| one.id.as_str()))
    }

    fn track_places(&self) -> Places {
        Places::of(self.tracks.iter().map(|one| one.id.as_str()))
    }

    /// Every note of the song as it is played: its own, and after them what each play
    /// writes out, the plays in their order, all in order of [Note::at] with those of
    /// one call left in that order. A play writes its pattern's notes once for each
    /// repeat, on its chip and voice, moved by its transposition, with its patch and
    /// label where a note has none; a note at or past the song's end is not written.
    pub fn all_notes(&self) -> Cow<'_, [Note]> {
        self.notes_out(true)
    }

    /// [SidSong::all_notes] for a player, which reads no label: a note that a play
    /// writes out has none here. A label has no length of its own to keep to, and one
    /// of 8000 characters on a note played 65535 times was 512 MB for a file of 8 kB
    /// (2026-12-29).
    pub(crate) fn played_notes(&self) -> Cow<'_, [Note]> {
        self.notes_out(false)
    }

    fn notes_out(&self, labels: bool) -> Cow<'_, [Note]> {
        if self.plays.iter().all(|play| play.track.is_some()) {
            return Cow::Borrowed(&self.notes);
        }
        let mut all = self.notes.clone();
        let patterns = self.pattern_places();
        for play in self.plays.iter().filter(|play| play.track.is_none()) {
            let Some(pattern) = patterns.get(&play.pattern).map(|place| &self.patterns[place]) else { continue };
            all.extend(self.placed(pattern, play).map(|(at, note, moved)| Note {
                at,
                chip: play.chip,
                voice: play.voice,
                note: moved,
                patch: note.patch.clone().or_else(|| play.patch.clone()),
                label: if labels { note.label.clone().or_else(|| play.label.clone()) } else { None },
                length: note.length,
                cents: note.cents,
                tie: note.tie,
                chord: note.chord,
                slide: note.slide,
            }));
        }
        in_order(&mut all, |note| note.at);
        Cow::Owned(all)
    }

    /// What a play puts into the song, in the order it is written out: for each repeat
    /// that starts before the song ends, each note of the pattern that starts before
    /// it too, as the call it is in, the pattern's note, and its pitch moved by the
    /// play's transposition. A note moved outside 0 to 127 is not put.
    fn placed<'a>(&'a self, pattern: &'a Pattern, play: &'a Play) -> impl Iterator<Item = (u32, &'a Note, Option<u8>)> + 'a {
        let calls = self.calls as u64;
        // A pattern without notes is not gone through repeat by repeat: it counts as no
        // notes against [PLAYED_MAX], so nothing bounds how often it is played.
        Some(pattern).filter(|one| one.length > 0 && !one.notes.is_empty()).into_iter().flat_map(move |pattern| {
            (0..play.times as u64).map(move |time| play.at as u64 + time * pattern.length as u64).take_while(move |&start| start < calls).flat_map(move |start| {
                pattern.notes.iter().filter_map(move |note| {
                    let at = start + note.at as u64;
                    let moved = note.note.map(|pitch| pitch as i16 + play.transpose);
                    (at < calls && moved.is_none_or(|pitch| (0..=127).contains(&pitch))).then(|| (at as u32, note, moved.map(|pitch| pitch as u8)))
                })
            })
        })
    }

    /// The track with an id.
    pub fn track(&self, id: &str) -> Option<&Track> {
        self.tracks.iter().find(|one| one.id == id)
    }

    /// Every note of every track, a list for each in the order of [SidSong::tracks]: a
    /// track's own notes, and after them what each play on it writes out, the plays in
    /// their order, all in order of [TrackNote::at] with those of one call left in that
    /// order. A play writes the notes of its pattern that have a pitch, moved by its
    /// transposition, with the pattern's length; what else a pattern's note says is for
    /// a chip's voice and means nothing here.
    pub fn tracks_notes(&self) -> Vec<Vec<TrackNote>> {
        let (patterns, tracks) = (self.pattern_places(), self.track_places());
        let mut all: Vec<Vec<TrackNote>> = self.tracks.iter().map(|track| track.notes.clone()).collect();
        for play in &self.plays {
            let Some(track) = play.track.as_deref().and_then(|id| tracks.get(id)) else { continue };
            let Some(pattern) = patterns.get(&play.pattern).map(|place| &self.patterns[place]) else { continue };
            all[track].extend(self.placed(pattern, play).filter_map(|(at, note, moved)| moved.map(|pitch| TrackNote { at, length: note.length, note: pitch })));
        }
        for notes in &mut all {
            in_order(notes, |note| note.at);
        }
        all
    }

    /// The notes of one track, as [SidSong::tracks_notes] has them; none for an id no
    /// track has. For all the tracks of a song ask that: this goes through every play.
    pub fn track_notes(&self, id: &str) -> Vec<TrackNote> {
        let Some(track) = self.track(id) else { return Vec::new() };
        let patterns = self.pattern_places();
        let mut all = track.notes.clone();
        for play in self.plays.iter().filter(|play| play.track.as_deref() == Some(id)) {
            let Some(pattern) = patterns.get(&play.pattern).map(|place| &self.patterns[place]) else { continue };
            all.extend(self.placed(pattern, play).filter_map(|(at, note, moved)| moved.map(|pitch| TrackNote { at, length: note.length, note: pitch })));
        }
        in_order(&mut all, |note| note.at);
        all
    }

    /// The ids of the tracks that have a note: what a player of the chips alone leaves
    /// out of the song.
    pub fn tracks_with_notes(&self) -> Vec<&str> {
        let (patterns, tracks) = (self.pattern_places(), self.track_places());
        let mut has: Vec<bool> = self.tracks.iter().map(|track| !track.notes.is_empty()).collect();
        for play in &self.plays {
            let Some(track) = play.track.as_deref().and_then(|id| tracks.get(id)) else { continue };
            let Some(pattern) = patterns.get(&play.pattern).map(|place| &self.patterns[place]) else { continue };
            has[track] = has[track] || self.placed(pattern, play).any(|(_, _, moved)| moved.is_some());
        }
        self.tracks.iter().zip(has).filter(|(_, has)| *has).map(|(track, _)| track.id.as_str()).collect()
    }

    /// The track a play names that the song has not, if there is such a play: only in a
    /// song built in code, since a reader keeps none.
    pub fn stray_track(&self) -> Option<&str> {
        let tracks = self.track_places();
        self.plays.iter().filter_map(|play| play.track.as_deref()).find(|id| tracks.get(id).is_none())
    }

    /// The song's chips alone: without its tracks and the plays on them. Whoever plays
    /// or writes this for the song says what [SidSong::tracks_with_notes] named.
    pub fn without_tracks(mut self) -> SidSong {
        self.tracks.clear();
        self.plays.retain(|play| play.track.is_none());
        self
    }

    /// The same song with no patterns: every play written out as notes, of the chips'
    /// voices and of the tracks. It plays the same registers in every call.
    pub fn written_out(&self) -> SidSong {
        let tracks = self.tracks.iter().zip(self.tracks_notes()).map(|(track, notes)| Track { notes, ..track.clone() }).collect();
        SidSong { notes: self.all_notes().into_owned(), patterns: Vec::new(), plays: Vec::new(), tracks, ..self.clone() }
    }

    /// Cycles of the clock between two calls.
    pub fn call_cycles(&self) -> u32 {
        self.rate.unwrap_or(self.clock.frame_cycles())
    }

    /// Read a song: "What a reader does" in the spec. The error is a file that cannot
    /// be read at all; a note or a move that cannot be read is left out and named in
    /// [SidSong::remarks].
    pub fn parse(text: &str) -> Result<SidSong, String> {
        SidSong::from_json(&json::parse(text).map_err(|e| e.to_string())?)
    }

    pub fn from_json(value: &Value) -> Result<SidSong, String> {
        if value.as_object().is_none() {
            return Err("not an object".to_string());
        }
        match value.get("sidsong") {
            None => return Err("no sidsong key: not a song".to_string()),
            Some(version) if version.as_i64() != Some(1) => return Err(format!("sidsong version {version} is not known")),
            Some(_) => {}
        }
        // What the times are counted in: a file without it cannot be played.
        let clock = match value.get("clock") {
            None => Clock::Pal,
            Some(clock) => clock.as_str().and_then(Clock::named).ok_or(format!("the clock {clock} is not known"))?,
        };
        let rate = bank::int_or(value, "rate", bank::RATE.0, bank::RATE.1)?.map(|rate| rate as u32);
        let chips = bank::int_or(value, "chips", 1, 3)?.unwrap_or(1) as u8;
        let calls = bank::int(value, "calls", 1, CALLS_MAX as i64)? as u32;
        // A song whose notes name no patch needs no bank: one of tracks alone.
        let bank = match value.get("bank") {
            None => Bank::default(),
            Some(bank) => Bank::from_json(bank).map_err(|e| format!("bank: {e}"))?,
        };
        let mut remarks = Remarks { said: Vec::new(), more: 0 };
        for remark in &bank.remarks {
            remarks.push(format!("bank: {remark}"));
        }
        let beat = match bank::int_or(value, "beat", 1, 65_535) {
            Ok(beat) => beat.map(|beat| beat as u32),
            Err(e) => {
                remarks.push(format!("{e}: ignored"));
                None
            }
        };
        let loop_at = match bank::int_or(value, "loop", 0, calls as i64 - 1) {
            Ok(at) => at.map(|at| at as u32),
            Err(e) => {
                remarks.push(format!("{e}: the song is played once"));
                None
            }
        };
        let named = |model: &Value| match model.as_str() {
            Some("6581") => Some(Model::Mos6581),
            Some("8580") => Some(Model::Mos8580),
            _ => None,
        };
        let models = match value.get("models") {
            None => Vec::new(),
            Some(list) => match list.as_array().filter(|list| list.len() == chips as usize).and_then(|list| list.iter().map(named).collect::<Option<Vec<Model>>>()) {
                Some(models) => models,
                None => {
                    remarks.push(format!("models is ignored: {list} is not 6581 or 8580 for each of {chips} chips"));
                    Vec::new()
                }
            },
        };
        let mut song = SidSong {
            clock,
            rate,
            chips,
            calls,
            loop_at,
            models,
            beat,
            notice: text(value, "notice", &mut remarks),
            title: text(value, "title", &mut remarks),
            author: text(value, "author", &mut remarks),
            released: text(value, "released", &mut remarks),
            tool: text(value, "tool", &mut remarks),
            bank,
            notes: Vec::new(),
            patterns: Vec::new(),
            plays: Vec::new(),
            filter: Vec::new(),
            volume: Vec::new(),
            tracks: Vec::new(),
            mix: Vec::new(),
            tempo: Vec::new(),
            remarks: Vec::new(),
        };
        // For what plays on two channels and for people: what cannot be read is ignored.
        if let Some(mix) = value.get("mix") {
            match mix.as_array().filter(|mix| mix.len() == chips as usize).and_then(|mix| mix.iter().map(|one| one.as_object().and_then(|_| Place::from_json(one).ok())).collect::<Option<Vec<Place>>>()) {
                Some(mix) => song.mix = mix,
                None => remarks.push(format!("mix is ignored: {mix} is not a level and a pan for each of {chips} chips")),
            }
        }
        match value.get("tempo") {
            None => {}
            Some(Value::Array(changes)) => {
                for (place, one) in changes.iter().enumerate() {
                    let read = || -> Result<Tempo, String> {
                        if one.as_object().is_none() {
                            return Err("not an object".to_string());
                        }
                        Ok(Tempo { at: bank::int(one, "at", 0, calls as i64 - 1)? as u32, cycles: bank::int(one, "cycles", BEAT_CYCLES.0, BEAT_CYCLES.1)? as u32 })
                    };
                    match read() {
                        Ok(one) => song.tempo.push(one),
                        Err(e) => remarks.push(format!("tempo change {} is left out: {e}", place + 1)),
                    }
                }
                in_order(&mut song.tempo, |one| one.at);
            }
            Some(other) => remarks.push(format!("tempo is ignored: {other} is not a list")),
        }
        let mut tracks = Places::of([].into_iter());
        for (place, one) in list(value, "tracks")?.iter().enumerate() {
            match Track::from_json(one, calls, &tracks, &mut remarks) {
                Ok(one) => {
                    tracks.add(&one.id, song.tracks.len());
                    song.tracks.push(one);
                }
                Err(e) => remarks.push(format!("track {} is left out: {e}", place + 1)),
            }
        }
        let patches_of = song.bank.places();
        for (place, note) in value.get("notes").and_then(Value::as_array).ok_or("no list of notes")?.iter().enumerate() {
            match Note::from_json(note, chips, calls, &patches_of, None) {
                Ok(note) => song.notes.push(note),
                Err(e) => remarks.push(format!("note {} is left out: {e}", place + 1)),
            }
        }
        let (mut patterns, mut spans) = (Places::of([].into_iter()), Vec::new());
        for (place, one) in list(value, "patterns")?.iter().enumerate() {
            match Pattern::from_json(one, chips, calls, &patches_of, &patterns, &mut remarks) {
                Ok(one) => {
                    patterns.add(&one.id, song.patterns.len());
                    spans.push(span(&one));
                    song.patterns.push(one);
                }
                Err(e) => remarks.push(format!("pattern {} is left out: {e}", place + 1)),
            }
        }
        let mut written = 0;
        for (place, one) in list(value, "plays")?.iter().enumerate() {
            let read = || -> Result<(Play, usize), String> {
                let play = Play::from_json(one)?;
                let notes = song.counted(song.play_fits(&play, &patterns, &tracks, &patches_of, &spans)?, &play);
                match notes > PLAYED_MAX - written {
                    true => Err(format!("with it the plays write out more than {PLAYED_MAX} notes")),
                    false => Ok((play, notes)),
                }
            };
            match read() {
                Ok((play, notes)) => {
                    written += notes;
                    song.plays.push(play);
                }
                Err(e) => remarks.push(format!("play {} is left out: {e}", place + 1)),
            }
        }
        for (place, one) in list(value, "filter")?.iter().enumerate() {
            let read = || -> Result<FilterMove, String> {
                Ok(FilterMove {
                    at: bank::int(one, "at", 0, calls as i64 - 1)? as u32,
                    chip: bank::int_or(one, "chip", 0, chips as i64 - 1)?.unwrap_or(0) as u8,
                    cutoff: bank::int(one, "cutoff", 0, 2047)? as u16,
                    line: match (bank::int_or(one, "to", 0, 2047)?, bank::int_or(one, "over", 1, CALLS_MAX as i64)?) {
                        (Some(to), Some(over)) => Some((to as u16, over as u32)),
                        (None, None) => None,
                        _ => return Err("to and over come together".to_string()),
                    },
                    resonance: bank::int(one, "resonance", 0, 15)? as u8,
                    modes: bank::bits(one, "modes", &bank::MODE_BITS)?,
                })
            };
            match read() {
                Ok(one) => song.filter.push(one),
                Err(e) => remarks.push(format!("filter move {} is left out: {e}", place + 1)),
            }
        }
        for (place, one) in list(value, "volume")?.iter().enumerate() {
            let read = || -> Result<VolumeMove, String> {
                Ok(VolumeMove { at: bank::int(one, "at", 0, calls as i64 - 1)? as u32, chip: bank::int_or(one, "chip", 0, chips as i64 - 1)?.unwrap_or(0) as u8, volume: bank::int(one, "volume", 0, 15)? as u8 })
            };
            match read() {
                Ok(one) => song.volume.push(one),
                Err(e) => remarks.push(format!("volume move {} is left out: {e}", place + 1)),
            }
        }
        // In order of time, whatever the file's order; what shares a call keeps the file's.
        in_order(&mut song.notes, |note| note.at);
        in_order(&mut song.plays, |play| play.at);
        in_order(&mut song.filter, |one| one.at);
        in_order(&mut song.volume, |one| one.at);
        song.remarks = remarks.done();
        Ok(song)
    }

    /// The song as a file: a key a line, a note a line. The error is a song that cannot
    /// be written: a bank that cannot, a note out of order or with a patch the bank has
    /// not, a number out of its range.
    pub fn to_json(&self) -> Result<String, String> {
        let calls = self.calls;
        if !(1..=CALLS_MAX).contains(&calls) || !(1..=3).contains(&self.chips) {
            return Err(format!("{calls} calls on {} chips: not a song", self.chips));
        }
        if self.rate.is_some_and(|rate| !(bank::RATE.0..=bank::RATE.1).contains(&(rate as i64))) {
            return Err(format!("a rate of {} cycles is outside {} to {}", self.rate.unwrap_or(0), bank::RATE.0, bank::RATE.1));
        }
        let mut lines = vec!["  \"sidsong\": 1".to_string()];
        let mut key = |key: &str, value: Option<Value>| lines.extend(value.map(|value| format!("  {}: {value}", json::quote(key))));
        key("clock", Some(self.clock).filter(|&clock| clock != Clock::Pal).map(|clock| clock.name().into()));
        key("rate", self.rate.map(bank::n));
        key("chips", Some(self.chips).filter(|&chips| chips != 1).map(bank::n));
        key("calls", Some(bank::n(calls)));
        if self.loop_at.is_some_and(|at| at >= calls) || !(self.models.is_empty() || self.models.len() == self.chips as usize) {
            return Err(format!("a loop to call {:?} of {calls}, or {} models for {} chips: not a song", self.loop_at, self.models.len(), self.chips));
        }
        key("loop", self.loop_at.map(bank::n));
        key("models", Some(&self.models).filter(|models| !models.is_empty()).map(|models| Value::Array(models.iter().map(|&model| Value::from(if model == Model::Mos6581 { "6581" } else { "8580" })).collect())));
        if self.beat.is_some_and(|beat| !(1..=65_535).contains(&beat)) {
            return Err(format!("a beat of {:?} calls, and it is 1 to 65535", self.beat));
        }
        key("beat", self.beat.map(bank::n));
        if self.tempo.iter().enumerate().any(|(place, one)| one.at >= calls || !(BEAT_CYCLES.0..=BEAT_CYCLES.1).contains(&(one.cycles as i64)) || (place > 0 && self.tempo[place - 1].at > one.at)) {
            return Err(format!("a tempo change is out of range or out of order: {:?}", self.tempo));
        }
        key("tempo", Some(&self.tempo).filter(|tempo| !tempo.is_empty()).map(|tempo| Value::Array(tempo.iter().map(|one| bank::object(vec![("at", bank::n(one.at)), ("cycles", bank::n(one.cycles))])).collect())));
        if !(self.mix.is_empty() || self.mix.len() == self.chips as usize) || self.mix.iter().any(|one| !one.fits()) {
            return Err(format!("a mix of {} places for {} chips, or one out of range: {:?}", self.mix.len(), self.chips, self.mix));
        }
        key("mix", Some(&self.mix).filter(|mix| !mix.is_empty()).map(|mix| Value::Array(mix.iter().map(|one| bank::object(one.members())).collect())));
        for (name, text) in [("notice", &self.notice), ("title", &self.title), ("author", &self.author), ("released", &self.released), ("tool", &self.tool)] {
            key(name, text.as_deref().map(Value::from));
        }
        // A bank has a patch or is not written. One without that says something (a
        // clock, a notice) would lose it, and is refused.
        if self.bank.patches.is_empty() && self.bank != Bank::default() {
            return Err("bank: no patches, and it cannot be written without one".to_string());
        }
        if !self.bank.patches.is_empty() {
            let bank = self.bank.to_json().map_err(|e| format!("bank: {e}"))?;
            lines.push(format!("  \"bank\": {}", bank.trim_end().replace('\n', "\n  ")));
        }
        let (pattern_places, track_places, patch_places, spans) = (self.pattern_places(), self.track_places(), self.bank.places(), self.spans());
        if !self.patterns.is_empty() {
            let mut patterns = Vec::new();
            for (place, one) in self.patterns.iter().enumerate() {
                if one.id.is_empty() || one.id.chars().nth(ID_MAX).is_some() || pattern_places.get(&one.id) != Some(place) || !(1..=CALLS_MAX).contains(&one.length) {
                    return Err(format!("pattern {} has no id of its own, or a length out of range: {} calls", place + 1, one.length));
                }
                let mut notes = Vec::new();
                for (at, note) in one.notes.iter().enumerate() {
                    let fits = note.at < one.length && (1..=CALLS_MAX).contains(&note.length) && note.note.is_none_or(|n| n <= 127) && (-100..=100).contains(&note.cents) && note.slide <= SLIDE_MAX;
                    if !fits || (at > 0 && one.notes[at - 1].at > note.at) || note.patch.as_deref().is_some_and(|id| patch_places.get(id).is_none()) {
                        return Err(format!("pattern {}: note {} has a number out of its range, starts before the one ahead of it or names a patch the bank has not: {note:?}", json::quote(&one.id), at + 1));
                    }
                    notes.push(format!("      {}", note.to_json(true)));
                }
                patterns.push(format!("    {{\"id\": {}, \"length\": {}, \"notes\": [\n{}\n    ]}}", json::quote(&one.id), one.length, notes.join(",\n")));
            }
            lines.push(format!("  \"patterns\": [\n{}\n  ]", patterns.join(",\n")));
        }
        let mut notes = Vec::new();
        for (place, note) in self.notes.iter().enumerate() {
            let fits = note.at < calls && (1..=CALLS_MAX).contains(&note.length) && note.chip < self.chips && note.voice <= 2 && note.note.is_none_or(|n| n <= 127) && (-100..=100).contains(&note.cents) && note.slide <= SLIDE_MAX;
            if !fits {
                return Err(format!("note {} has a number out of its range: {note:?}", place + 1));
            }
            if place > 0 && self.notes[place - 1].at > note.at {
                return Err(format!("note {} starts before the one ahead of it", place + 1));
            }
            if note.patch.as_deref().is_some_and(|id| patch_places.get(id).is_none()) {
                return Err(format!("note {} names a patch the bank has not", place + 1));
            }
            notes.push(format!("    {}", note.to_json(false)));
        }
        lines.push(format!("  \"notes\": [\n{}\n  ]", notes.join(",\n")));
        if !self.plays.is_empty() {
            let (mut plays, mut written) = (Vec::new(), 0usize);
            for (place, play) in self.plays.iter().enumerate() {
                let pattern = self.play_fits(play, &pattern_places, &track_places, &patch_places, &spans).map_err(|e| format!("play {}: {e}", place + 1))?;
                written = written.saturating_add(self.counted(pattern, play));
                if written > PLAYED_MAX || (place > 0 && self.plays[place - 1].at > play.at) {
                    return Err(format!("play {} starts before the one ahead of it, or with it the plays write out more than {PLAYED_MAX} notes", place + 1));
                }
                plays.push(format!("    {}", play.to_json()));
            }
            lines.push(format!("  \"plays\": [\n{}\n  ]", plays.join(",\n")));
        }
        if !self.filter.is_empty() {
            let mut moves = Vec::new();
            for (place, one) in self.filter.iter().enumerate() {
                if one.at >= calls || one.chip >= self.chips || one.cutoff > 2047 || one.line.is_some_and(|(to, over)| to > 2047 || !(1..=CALLS_MAX).contains(&over)) || one.resonance > 15 || one.modes & !0x70 != 0 || (place > 0 && self.filter[place - 1].at > one.at) {
                    return Err(format!("filter move {} is out of range or out of order: {one:?}", place + 1));
                }
                let mut members = vec![("at", bank::n(one.at))];
                if one.chip != 0 {
                    members.push(("chip", bank::n(one.chip)));
                }
                members.push(("cutoff", bank::n(one.cutoff)));
                if let Some((to, over)) = one.line {
                    members.extend([("to", bank::n(to)), ("over", bank::n(over))]);
                }
                members.extend([("resonance", bank::n(one.resonance)), ("modes", bank::names(one.modes, &bank::MODE_BITS))]);
                moves.push(format!("    {}", bank::object(members)));
            }
            lines.push(format!("  \"filter\": [\n{}\n  ]", moves.join(",\n")));
        }
        if !self.volume.is_empty() {
            let mut moves = Vec::new();
            for (place, one) in self.volume.iter().enumerate() {
                if one.at >= calls || one.chip >= self.chips || one.volume > 15 || (place > 0 && self.volume[place - 1].at > one.at) {
                    return Err(format!("volume move {} is out of range or out of order: {one:?}", place + 1));
                }
                let mut members = vec![("at", bank::n(one.at))];
                if one.chip != 0 {
                    members.push(("chip", bank::n(one.chip)));
                }
                members.push(("volume", bank::n(one.volume)));
                moves.push(format!("    {}", bank::object(members)));
            }
            lines.push(format!("  \"volume\": [\n{}\n  ]", moves.join(",\n")));
        }
        if !self.tracks.is_empty() {
            let mut tracks = Vec::new();
            for (place, one) in self.tracks.iter().enumerate() {
                if one.id.is_empty() || one.id.chars().nth(ID_MAX).is_some() || track_places.get(&one.id) != Some(place) || one.instrument.is_empty() || one.sound.as_object().is_none() || !one.place.fits() {
                    return Err(format!("track {} has no id of its own, no instrument, a sound that is not an object, or a level or a pan out of range", place + 1));
                }
                // The sound sits three deep in the file, and a reader reads no deeper
                // than [json::MAX_DEPTH].
                if !shallow(&one.sound, json::MAX_DEPTH - 3) {
                    return Err(format!("track {}: its sound is nested deeper than a file can be", place + 1));
                }
                let mut members = vec![("id", Value::from(one.id.as_str()))];
                members.extend(one.name.as_deref().map(|name| ("name", Value::from(name))));
                members.push(("instrument", Value::from(one.instrument.as_str())));
                members.extend(one.place.members());
                members.push(("sound", one.sound.clone()));
                let mut notes = Vec::new();
                for (at, note) in one.notes.iter().enumerate() {
                    if note.at >= calls || !(1..=CALLS_MAX).contains(&note.length) || note.note > 127 || (at > 0 && one.notes[at - 1].at > note.at) {
                        return Err(format!("track {}: note {} has a number out of its range or starts before the one ahead of it: {note:?}", json::quote(&one.id), at + 1));
                    }
                    notes.push(format!("      {}", bank::object(vec![("at", bank::n(note.at)), ("length", bank::n(note.length)), ("note", bank::n(note.note))])));
                }
                let head = bank::object(members).to_string();
                let notes = if notes.is_empty() { "[]".to_string() } else { format!("[\n{}\n    ]", notes.join(",\n")) };
                tracks.push(format!("    {}, \"notes\": {notes}}}", head.strip_suffix('}').ok_or("a track is an object")?));
            }
            lines.push(format!("  \"tracks\": [\n{}\n  ]", tracks.join(",\n")));
        }
        Ok(format!("{{\n{}\n}}\n", lines.join(",\n")))
    }

    /// A song as the extractor has it, in the format's terms: every time in whole
    /// calls (a note that starts within a call starts in it), and each note's patch by
    /// the id `bank` gives the patch at its place in [Song::patches]. The bank is the
    /// song's own, written by the caller, who knows what the song was made from; its
    /// clock and rate are made the song's. Title, notice and the like are left empty.
    pub fn from_song(song: &Song, bank: Bank) -> Result<SidSong, String> {
        let clock = if song.clock_hz == sid_core::NTSC_CLOCK_HZ { Clock::Ntsc } else { Clock::Pal };
        let cycles = song.frame_cycles;
        if !(bank::RATE.0..=bank::RATE.1).contains(&(cycles as i64)) {
            return Err(format!("the song's player is called every {cycles} cycles: outside {} to {}", bank::RATE.0, bank::RATE.1));
        }
        let rate = Some(cycles).filter(|&cycles| cycles != clock.frame_cycles());
        let call = |cycle: u64| u32::try_from(cycle / cycles as u64).ok().filter(|&call| call <= CALLS_MAX).ok_or(format!("cycle {cycle} is past the {CALLS_MAX} calls a song may have"));
        let calls = call(song.duration_cycles.div_ceil(cycles as u64) * cycles as u64)?.max(1);
        let mut notes = Vec::new();
        for (place, note) in song.notes.iter().enumerate() {
            let at = call(note.start_cycle)?.min(calls - 1);
            let patch = match note.patch {
                None => None,
                Some(index) => Some(bank.patches.get(index).and_then(|slot| slot.id.clone()).ok_or(format!("note {}: the bank has no patch with an id at place {}", place + 1, index + 1))?),
            };
            let tie = match (note.tied, note.restarts, note.restruck) {
                (_, _, true) => Tie::Strike,
                (_, true, _) => Tie::Program,
                (true, _, _) => Tie::Pitch,
                _ => Tie::None,
            };
            notes.push(Note { at, length: call(note.end_cycle)?.saturating_sub(at).max(1), chip: note.chip, voice: note.voice, note: note.root, cents: note.tuning_cents.clamp(-100, 100), patch, tie, chord: note.chord, slide: 0, label: None });
        }
        let mut filter = Vec::new();
        for one in &song.filter {
            filter.push(FilterMove { at: call(one.cycle)?.min(calls - 1), chip: one.chip, cutoff: one.cutoff, line: None, resonance: one.resonance, modes: one.modes & 0x70 });
        }
        let filter = lines(&filter);
        let bank = Bank { clock, rate, ..bank };
        Ok(SidSong { clock, rate, chips: song.chips.clamp(1, 3), calls, bank, notes, filter, ..SidSong::default() })
    }

    /// The song for what takes a [Song]: each time the first cycle of its call. What
    /// is played is [Song::programs], the bank's patches in the bank's order;
    /// [Song::patches] has one for each, of which only the name means anything. The
    /// volume moves, the labels, the chips' models, the loop, the tracks and a note's slide have no
    /// place in a [Song] and are left out: the song is played once, and a note with a
    /// slide is tied on at once. A filter move's line is counted out, a move a call, and
    /// a play is written out as its notes.
    pub fn to_song(&self) -> Song {
        let cycles = self.call_cycles() as u64;
        let patch_places = self.bank.places();
        let index = |id: &str| patch_places.get(id);
        let all = self.all_notes();
        let notes = all.iter().map(|note| SongNote {
            start_cycle: note.at as u64 * cycles,
            end_cycle: (note.at as u64 + note.length as u64) * cycles,
            voice: note.voice,
            chip: note.chip,
            root: note.note,
            tuning_cents: note.cents,
            patch: note.patch.as_deref().and_then(index),
            tied: note.tie != Tie::None,
            restarts: matches!(note.tie, Tie::Program | Tie::Strike),
            restruck: note.tie == Tie::Strike,
            chord: note.chord,
        });
        let named = |slot: &bank::Slot| crate::patch::Patch { name: slot.name.clone(), adsr: 0, wave: vec![(0, 1)], wave_loop: None, pulse: crate::patch::PulseProg::Const(0x800), pitch: crate::patch::PitchProg::Steady, filter: None, cut: None };
        Song {
            clock_hz: self.clock.hz(),
            frame_cycles: cycles as u32,
            duration_cycles: self.calls as u64 * cycles,
            chips: self.chips,
            patches: self.bank.patches.iter().map(named).collect(),
            programs: self.bank.patches.iter().map(bank::Slot::played).collect(),
            filter: {
                let mut moves = Vec::new();
                for (place, one) in self.filter.iter().enumerate() {
                    // A line goes as far as the chip's next move, or the song's end.
                    let until = self.filter[place + 1..].iter().find(|next| next.chip == one.chip).map_or(self.calls, |next| next.at.max(one.at + 1));
                    let last = one.line.map_or(one.at, |(_, over)| one.at.saturating_add(over)).min(until - 1);
                    for at in one.at..=last {
                        let cutoff = one.cutoff_after((at - one.at) as u64);
                        if at == one.at || cutoff != one.cutoff_after((at - one.at - 1) as u64) {
                            moves.push(song::FilterMove { cycle: at as u64 * cycles, chip: one.chip, cutoff, resonance: one.resonance, modes: one.modes });
                        }
                    }
                }
                moves.sort_by_key(|one| one.cycle);
                moves
            },
            notes: notes.collect(),
        }
    }
}

/// A bank of a song's instruments with nothing said of where they are from: each
/// patch's place in [Song::patches], from 1, is its id. For a song that is the
/// caller's own; a bank of a tune's instruments names the tune in its notice.
pub fn plain_bank(song: &Song) -> Bank {
    let patches = song.played().into_iter().zip(&song.patches).enumerate().map(|(place, (patch, old))| bank::Slot { id: Some((place + 1).to_string()), name: old.name.chars().take(64).collect(), patch: Ok(patch) });
    Bank { patches: patches.collect(), ..Bank::default() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recon::replay;

    fn tune(name: &str, secs: f64) -> Song {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/tunes").join(name);
        crate::extract::extract_song(&std::fs::read(path).unwrap(), 0, secs).unwrap()
    }

    /// The three original tunes written as songs and read again: the same notes, and
    /// the same registers when played.
    #[test]
    fn an_extracted_song_written_and_read_plays_the_same_registers() {
        for name in ["clean_room.sid", "kite_circuit.sid", "neon_drift.sid"] {
            let song = tune(name, 30.0);
            let written = SidSong::from_song(&song, plain_bank(&song)).unwrap();
            assert_eq!(written.notes.len(), song.notes.len(), "{name}");
            let text = written.to_json().unwrap();
            let read = SidSong::parse(&text).unwrap();
            assert!(read.remarks.is_empty(), "{name}: {:?}", read.remarks);
            assert_eq!(read, written, "{name}");
            // Written again it is the same text.
            assert_eq!(read.to_json().unwrap(), text, "{name}");
            let back = read.to_song();
            assert_eq!((back.clock_hz, back.frame_cycles, back.chips, back.notes.len()), (song.clock_hz, song.frame_cycles, song.chips, song.notes.len()), "{name}");
            for chip in 0..song.chips {
                let (was, is) = (replay(&song.of_chip(chip)), replay(&back.of_chip(chip)));
                assert!(!was.is_empty(), "{name}");
                assert!(was == is, "{name}, chip {chip}: {} writes against {}", was.len(), is.len());
            }
        }
    }

    /// The example of the spec is a song this reader reads whole, and plays.
    #[test]
    fn the_example_on_the_page_is_read_whole() {
        let page = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/sidsong.md")).unwrap();
        let example = page.split("```json\n").nth(1).unwrap().split("```").next().unwrap();
        let song = SidSong::parse(example).unwrap();
        assert!(song.remarks.is_empty(), "{:?}", song.remarks);
        assert_eq!((song.notes.len(), song.filter.len(), song.volume.len(), song.beat), (3, 2, 1, Some(12)));
        assert_eq!((song.loop_at, &song.models[..]), (Some(48), &[Model::Mos8580][..]));
        assert_eq!((song.notes[1].tie, song.notes[1].cents, song.notes[1].slide, song.notes[2].label.as_deref()), (Tie::Pitch, -14, 6, Some("melody")));
        assert_eq!((song.filter[0].line, song.filter[1].line), (None, Some((900, 24))));
        let writes = replay(&song.to_song());
        // The patch only routes its voice: the cutoff is the song's, 400 and then up
        // to 900 in a line.
        let mut cutoffs: Vec<u8> = writes.iter().filter(|w| w.addr == 0x16).map(|w| w.val).collect();
        cutoffs.dedup();
        assert!(cutoffs.len() == 25 && cutoffs[0] == 50 && cutoffs[24] == 112 && cutoffs.windows(2).all(|pair| pair[0] < pair[1]), "{cutoffs:?}");
    }

    fn small() -> SidSong {
        let song = tune("clean_room.sid", 4.0);
        let bank = plain_bank(&song);
        let id = bank.patches[0].id.clone();
        SidSong {
            clock: Clock::Ntsc,
            rate: Some(8_000),
            chips: 2,
            calls: 500,
            loop_at: Some(24),
            models: vec![Model::Mos8580, Model::Mos6581],
            beat: Some(12),
            notice: Some("Mine.".to_string()),
            title: Some("A \"song\"".to_string()),
            author: None,
            released: None,
            tool: Some("a test".to_string()),
            bank: Bank { clock: Clock::Ntsc, rate: Some(8_000), ..bank },
            notes: vec![
                Note { at: 0, length: 24, chip: 0, voice: 0, note: Some(60), cents: -7, patch: id.clone(), tie: Tie::None, chord: 0, slide: 0, label: Some("lead".to_string()) },
                Note { at: 24, length: 12, chip: 0, voice: 0, note: Some(62), cents: 0, patch: id.clone(), tie: Tie::Pitch, chord: 0, slide: 9, label: None },
                Note { at: 24, length: 1, chip: 1, voice: 2, note: None, cents: 0, patch: None, tie: Tie::None, chord: 0, slide: 0, label: None },
                Note { at: 36, length: 12, chip: 1, voice: 1, note: Some(48), cents: 100, patch: id.clone(), tie: Tie::Strike, chord: 3, slide: 0, label: None },
                Note { at: 499, length: 40, chip: 0, voice: 1, note: Some(0), cents: 0, patch: id, tie: Tie::Program, chord: 0, slide: 0, label: None },
            ],
            patterns: Vec::new(),
            plays: Vec::new(),
            filter: vec![FilterMove { at: 0, chip: 0, cutoff: 2047, line: None, resonance: 15, modes: 0x50 }, FilterMove { at: 3, chip: 1, cutoff: 0, line: Some((2047, 300)), resonance: 0, modes: 0 }],
            volume: vec![VolumeMove { at: 0, chip: 0, volume: 15 }, VolumeMove { at: 100, chip: 1, volume: 0 }],
            tracks: vec![
                Track { id: "pad".to_string(), name: Some("A \"pad\"".to_string()), instrument: "some-synth".to_string(), sound: json::parse(r#"{"7": -3, "name": "x", "list": [1, {"a": null}]}"#).unwrap(), place: Place { level: 200, pan: -100 }, notes: vec![TrackNote { at: 0, length: 600, note: 0 }, TrackNote { at: 0, length: 1, note: 127 }, TrackNote { at: 499, length: 1, note: 60 }] },
                Track { id: "empty".to_string(), name: None, instrument: "another".to_string(), sound: json::parse("{}").unwrap(), place: Place::default(), notes: Vec::new() },
            ],
            mix: vec![Place { level: 0, pan: 100 }, Place::default()],
            tempo: vec![Tempo { at: 0, cycles: 492_624 }, Tempo { at: 250, cycles: 1_000_000_000 }],
            remarks: Vec::new(),
        }
    }

    #[test]
    fn every_field_comes_back_as_it_was_written() {
        let song = small();
        let text = song.to_json().unwrap();
        assert_eq!(SidSong::parse(&text).unwrap(), song, "{text}");
        // And a [Song] of it has the times in cycles and the ties as three flags.
        let as_song = song.to_song();
        assert_eq!((as_song.clock_hz, as_song.frame_cycles, as_song.duration_cycles), (sid_core::NTSC_CLOCK_HZ, 8_000, 4_000_000));
        let flags: Vec<_> = as_song.notes.iter().map(|n| (n.start_cycle, n.end_cycle, n.tied, n.restarts, n.restruck)).collect();
        assert_eq!(flags[..2], [(0, 192_000, false, false, false), (192_000, 288_000, true, false, false)]);
        assert_eq!(flags[3..], [(288_000, 384_000, true, true, true), (3_992_000, 4_312_000, true, true, false)]);
        assert_eq!((as_song.notes[2].patch, as_song.notes[3].patch, as_song.notes[3].chord), (None, Some(0), 3));
    }

    #[test]
    fn a_line_is_rounded_a_half_upward_and_runs_of_moves_are_lines() {
        let line = |cutoff: u16, to: u16| FilterMove { at: 7, chip: 0, cutoff, line: Some((to, 12)), resonance: 0, modes: 0 };
        let along = |one: FilterMove| (0..15).map(|calls| one.cutoff_after(calls)).collect::<Vec<u16>>();
        assert_eq!(along(line(100, 105)), [100, 100, 101, 101, 102, 102, 103, 103, 103, 104, 104, 105, 105, 105, 105]);
        assert_eq!(along(line(105, 100)), [105, 105, 104, 104, 103, 103, 103, 102, 102, 101, 101, 100, 100, 100, 100]);
        assert_eq!(along(FilterMove { line: None, ..line(9, 0) }), [9; 15]);
        // What a tune's player does: the same step in call after call. Two chips, a
        // turn, a change of resonance, two moves in one call, a gap.
        let at = |at: u32, chip: u8, cutoff: u16, resonance: u8| FilterMove { at, chip, cutoff, line: None, resonance, modes: 0x10 };
        let moves = [at(0, 0, 10, 1), at(1, 0, 18, 1), at(1, 1, 500, 1), at(2, 0, 26, 1), at(2, 1, 400, 1), at(3, 0, 34, 1), at(3, 1, 300, 2), at(4, 0, 30, 1), at(4, 1, 200, 2), at(5, 0, 26, 1), at(5, 1, 100, 2), at(6, 0, 99, 1), at(6, 0, 22, 1), at(8, 0, 18, 1), at(9, 0, 14, 1)];
        let folded = lines(&moves);
        let with = |one: FilterMove, to: u16, over: u32| FilterMove { line: Some((to, over)), ..one };
        assert_eq!(folded, [with(at(0, 0, 10, 1), 34, 3), at(1, 1, 500, 1), at(2, 1, 400, 1), with(at(3, 1, 300, 2), 100, 2), with(at(4, 0, 30, 1), 22, 2), at(8, 0, 18, 1), at(9, 0, 14, 1)]);
        // Counted out again for what takes a [Song], the cutoff of every call is the same.
        let song = |filter: Vec<FilterMove>| SidSong { chips: 2, calls: 12, loop_at: None, models: Vec::new(), filter, ..small() }.to_song();
        let cutoffs = |song: &Song, chip: u8| (0..12u64).map(|call| song.filter.iter().filter(|one| one.chip == chip && one.cycle <= call * 8_000).last().map(|one| one.cutoff)).collect::<Vec<_>>();
        let (was, is) = (song(moves.to_vec()), song(folded));
        assert_eq!((cutoffs(&was, 0), cutoffs(&was, 1)), (cutoffs(&is, 0), cutoffs(&is, 1)));
        assert_eq!(cutoffs(&is, 0)[..8], [10, 18, 26, 34, 30, 26, 22, 22].map(Some));
    }

    #[test]
    fn a_reader_leaves_out_what_it_cannot_read_and_says_so() {
        let text = small().to_json().unwrap();
        // A note on a fourth voice, one with a patch the bank has not, a move past the end.
        let bad = text.replacen("\"voice\": 0", "\"voice\": 3", 1).replacen("\"chip\": 1, \"voice\": 1, \"note\": 48, \"cents\": 100, \"patch\": \"1\"", "\"chip\": 1, \"voice\": 1, \"note\": 48, \"cents\": 100, \"patch\": \"none\"", 1).replacen("{\"at\": 100, \"chip\": 1, \"volume\": 0}", "{\"at\": 500, \"chip\": 1, \"volume\": 0}", 1);
        assert_ne!(bad, text);
        let read = SidSong::parse(&bad).unwrap();
        assert_eq!((read.notes.len(), read.volume.len(), read.remarks.len()), (3, 1, 3), "{:?}", read.remarks);
        assert!(read.remarks[0].starts_with("note 1 is left out") && read.remarks[1].starts_with("note 4 is left out") && read.remarks[2].starts_with("volume move 2 is left out"), "{:?}", read.remarks);
        // A line with its end and no length.
        let half = text.replacen("\"to\": 2047, \"over\": 300", "\"to\": 2047", 1);
        assert_ne!(half, text);
        let read = SidSong::parse(&half).unwrap();
        assert_eq!((read.filter.len(), read.remarks.len()), (1, 1), "{:?}", read.remarks);
        assert!(read.remarks[0].starts_with("filter move 2 is left out") && read.remarks[0].contains("to and over come together"), "{:?}", read.remarks);
        // Notes out of order are put in order.
        let mut swapped = small();
        swapped.notes.swap(0, 3);
        assert!(swapped.to_json().is_err());
        // A loop past the end and a model for one chip of two: the song is read without.
        let odd = text.replacen("\"loop\": 24", "\"loop\": 500", 1).replacen("\"models\": [\"8580\", \"6581\"]", "\"models\": [\"8580\"]", 1);
        let read = SidSong::parse(&odd).unwrap();
        assert_eq!((read.loop_at, read.models.len(), read.remarks.len(), read.notes.len()), (None, 0, 2, 5), "{:?}", read.remarks);
        let mut wrong = small();
        wrong.loop_at = Some(500);
        assert!(wrong.to_json().is_err());
        // What cannot be read at all.
        for (from, to) in [("\"sidsong\": 1", "\"sidsong\": 2"), ("\"calls\": 500", "\"calls\": 0"), ("\"clock\": \"ntsc\"", "\"clock\": \"secam\""), ("\"notes\":", "\"tones\":"), ("\"patches\": [", "\"patches\": 3, \"x\": [")] {
            let broken = text.replacen(from, to, 1);
            assert_ne!(broken, text, "{from}");
            assert!(SidSong::parse(&broken).is_err(), "{from}");
        }
        // Without a bank the song is read, and every note that names a patch is left out.
        let bankless = SidSong::parse(&text.replacen("\"bank\":", "\"banc\":", 1)).unwrap();
        assert_eq!((bankless.notes.len(), bankless.remarks.len(), bankless.tracks.len()), (1, 4, 2), "{:?}", bankless.remarks);
        // A writer does not write what a reader would leave out.
        let mut wrong = small();
        wrong.notes[1].patch = Some("none".to_string());
        assert!(wrong.to_json().is_err());
    }
    const TWO: &str = r#""bank": {"sidpatch": 1, "patches": [{"id": "a", "name": "a", "envelope": {"kind": "fixed", "attack": 0, "decay": 9, "sustain": 8, "release": 6}, "wave": [{"control": ["gate", "saw"]}]}, {"id": "b", "name": "b", "envelope": {"kind": "fixed", "attack": 0, "decay": 9, "sustain": 8, "release": 6}, "wave": [{"control": ["gate", "pulse"]}], "pulse": {"kind": "sweep", "start": 1000, "step": 100}}]}"#;

    /// A pattern played three ways beside a note of the song's own, and the notes that
    /// is, written by hand.
    #[test]
    fn a_play_is_its_patterns_notes_written_out() {
        let text = format!(
            r#"{{"sidsong": 1, "chips": 2, "calls": 40, {TWO},
            "patterns": [{{"id": "p", "length": 10, "notes": [{{"at": 6, "length": 2, "note": 62, "patch": "b", "label": "own"}}, {{"at": 0, "length": 5, "note": 60, "cents": -9, "tie": "pitch", "chord": 1, "slide": 3}}]}}],
            "notes": [{{"at": 12, "length": 4, "voice": 2, "note": 40, "patch": "a"}}],
            "plays": [{{"at": 12, "pattern": "p", "chip": 1, "voice": 1, "transpose": -12, "patch": "a", "label": "low"}}, {{"at": 0, "pattern": "p", "voice": 0, "times": 9, "transpose": 7}}, {{"at": 26, "pattern": "p", "voice": 2, "times": 2, "patch": "a"}}]}}"#
        );
        let song = SidSong::parse(&text).unwrap();
        assert!(song.remarks.is_empty(), "{:?}", song.remarks);
        assert_eq!((song.notes.len(), song.patterns.len(), song.plays.len()), (1, 1, 3));
        // Put in order: the notes of the pattern, and the plays.
        assert_eq!((song.patterns[0].notes[0].at, song.plays[0].at, song.plays[0].times, song.plays[1].times), (0, 0, 9, 1));
        let all = song.all_notes();
        let seen: Vec<_> = all.iter().map(|note| (note.at, note.chip, note.voice, note.note.unwrap(), note.patch.as_deref())).collect();
        // The play from call 0 names no patch: its first note has none, and is not
        // played. Four of its nine repeats start before the song ends. Of the play from
        // call 26 the second repeat is cut by the end.
        let wanted = [
            (0, 0, 0, 67, None),
            (6, 0, 0, 69, Some("b")),
            (10, 0, 0, 67, None),
            (12, 0, 2, 40, Some("a")),
            (12, 1, 1, 48, Some("a")),
            (16, 0, 0, 69, Some("b")),
            (18, 1, 1, 50, Some("b")),
            (20, 0, 0, 67, None),
            (26, 0, 0, 69, Some("b")),
            (26, 0, 2, 60, Some("a")),
            (30, 0, 0, 67, None),
            (32, 0, 2, 62, Some("b")),
            (36, 0, 0, 69, Some("b")),
            (36, 0, 2, 60, Some("a")),
        ];
        assert_eq!(seen, wanted);
        // Everything else of a note is the pattern's; a label is its own or the play's.
        assert_eq!(all[4], Note { at: 12, length: 5, chip: 1, voice: 1, note: Some(48), cents: -9, patch: Some("a".to_string()), tie: Tie::Pitch, chord: 1, slide: 3, label: Some("low".to_string()) });
        assert_eq!((all[6].length, all[6].tie, all[6].label.as_deref(), all[0].label.as_deref()), (2, Tie::None, Some("own"), None));
        assert_eq!(song.plays.iter().map(|play| song.play_notes(play)).collect::<Vec<_>>(), [8, 2, 4]);
        // Written and read it is the same song, and the same text again.
        let written = song.to_json().unwrap();
        let again = SidSong::parse(&written).unwrap();
        assert_eq!(again, song, "{written}");
        assert_eq!(again.to_json().unwrap(), written);
        // Written out it has no patterns and plays the same registers.
        let flat = song.written_out();
        assert!(flat.patterns.is_empty() && flat.plays.is_empty() && flat.notes[..] == all[..]);
        assert_eq!(SidSong::parse(&flat.to_json().unwrap()).unwrap(), flat);
        let (with, without) = (crate::songplay::registers(&song, 40), crate::songplay::registers(&flat, 40));
        assert!(with == without && with[0].len() == 40 && with[1][20] != [0; 25]);
        assert_eq!(song.to_song().notes.len(), 14);
        // A song without plays lends its notes.
        assert!(matches!(flat.all_notes(), Cow::Borrowed(_)));
    }

    #[test]
    fn a_reader_leaves_out_patterns_and_plays_it_cannot_read_and_says_so() {
        let song = |patterns: &str, plays: &str| SidSong::parse(&format!(r#"{{"sidsong": 1, "calls": 40, {TWO}, "patterns": [{patterns}], "notes": [], "plays": [{plays}]}}"#));
        let p = r#"{"id": "p", "length": 10, "notes": [{"at": 0, "length": 5, "note": 62}]}"#;
        let play = r#"{"at": 0, "pattern": "p", "voice": 0, "patch": "a"}"#;
        let good = song(p, play).unwrap();
        assert!(good.remarks.is_empty() && good.all_notes().len() == 1, "{:?}", good.remarks);
        // A second pattern with the id of the first, one without a length, a note past
        // its pattern's length; a voice on a note of a pattern is not the note's to say.
        let read = song(&format!(r#"{p}, {p}, {{"id": "q", "notes": []}}, {{"id": "r", "length": 4, "notes": [{{"at": 4, "length": 1, "note": 1}}, {{"at": 3, "length": 1, "voice": 2, "note": 1}}]}}"#), play).unwrap();
        assert_eq!((read.patterns.len(), read.patterns[1].notes.len(), read.patterns[1].notes[0].voice), (2, 1, 0));
        assert_eq!(read.remarks.len(), 4, "{:?}", read.remarks);
        assert!(read.remarks[0].starts_with("pattern 2 is left out: another pattern has the id") && read.remarks[1].starts_with("pattern 3 is left out") && read.remarks[2].starts_with("pattern \"r\": note 1 is left out") && read.remarks[3].contains("are ignored"), "{:?}", read.remarks);
        // Plays: a pattern the song has not, a note moved out of the scale, a patch the
        // bank has not, no times at all, a start past the end, a fourth voice.
        let plays = [r#""pattern": "q", "at": 0, "voice": 0"#, r#""pattern": "p", "at": 0, "voice": 0, "transpose": 66"#, r#""pattern": "p", "at": 0, "voice": 0, "patch": "c""#, r#""pattern": "p", "at": 0, "voice": 0, "times": 0"#, r#""pattern": "p", "at": 40, "voice": 0"#, r#""pattern": "p", "at": 0, "voice": 3"#, r#""pattern": "p", "at": 0, "voice": 0, "transpose": -62"#];
        let read = song(p, &plays.map(|play| format!("{{{play}}}")).join(", ")).unwrap();
        assert_eq!((read.plays.len(), read.remarks.len()), (1, 6), "{:?}", read.remarks);
        assert!(read.remarks.iter().enumerate().all(|(place, remark)| remark.starts_with(&format!("play {} is left out", place + 1))), "{:?}", read.remarks);
        assert!(read.remarks[1].contains("moved by 66 its note 62 is outside 0 to 127"), "{:?}", read.remarks);
        assert_eq!(read.all_notes()[0].note, Some(0));
        // The plays of a song write out so many notes and no more.
        let many = format!(r#"{{"sidsong": 1, "calls": 16777215, {TWO}, "patterns": [{{"id": "p", "length": 1, "notes": [{{"at": 0, "length": 1, "note": 1}}, {{"at": 0, "length": 1, "note": 2}}]}}], "notes": [], "plays": [{}]}}"#, vec![r#"{"at": 0, "pattern": "p", "voice": 0, "times": 65535}"#; 9].join(", "));
        let read = SidSong::parse(&many).unwrap();
        assert_eq!((read.plays.len(), read.play_notes(&read.plays[0]), read.remarks.len()), (8, 131_070, 1), "{:?}", read.remarks);
        assert!(read.remarks[0].starts_with("play 9 is left out") && read.remarks[0].contains("more than 1048576 notes"), "{:?}", read.remarks);
        // A long pattern played the most times is past what 32 bits count: it is left
        // out all the same (a browser's wasm has no more, and the count once wrapped).
        let long = format!(r#"{{"sidsong": 1, "calls": 200000, {TWO}, "patterns": [{{"id": "p", "length": 1, "notes": [{}]}}], "notes": [], "plays": [{{"at": 0, "pattern": "p", "voice": 0, "times": 65535}}]}}"#, vec![r#"{"at": 0, "length": 1, "note": 1}"#; 65_538].join(", "));
        let read = SidSong::parse(&long).unwrap();
        assert_eq!((read.plays.len(), read.remarks.len(), read.patterns[0].notes.len()), (0, 1, 65_538), "{:?}", read.remarks);
        assert!(SidSong { plays: vec![Play { at: 0, pattern: "p".to_string(), track: None, chip: 0, voice: 0, times: 65_535, transpose: 0, patch: None, label: None }], ..read.clone() }.to_json().is_err());
        // What is no list is no song.
        assert!(SidSong::parse(&format!(r#"{{"sidsong": 1, "calls": 40, {TWO}, "notes": [], "plays": {{}}}}"#)).is_err());
        // A writer writes none of it.
        let two = song(p, &format!("{play}, {play}")).unwrap();
        for wrong in [
            SidSong { plays: vec![Play { at: 3, ..two.plays[0].clone() }, two.plays[1].clone()], ..two.clone() },
            SidSong { plays: vec![Play { pattern: "q".to_string(), ..two.plays[0].clone() }], ..two.clone() },
            SidSong { plays: vec![Play { transpose: 66, ..two.plays[0].clone() }], ..two.clone() },
            SidSong { patterns: vec![two.patterns[0].clone(), two.patterns[0].clone()], ..two.clone() },
            SidSong { patterns: vec![Pattern { length: 0, ..two.patterns[0].clone() }], ..two.clone() },
        ] {
            assert!(wrong.to_json().is_err(), "{:?} {:?}", wrong.patterns, wrong.plays);
        }
        assert!(two.to_json().is_ok());
    }

    /// The pattern example of the spec, and the notes the page says it is.
    #[test]
    fn the_pattern_example_on_the_page_is_the_notes_beside_it() {
        let page = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/sidsong.md")).unwrap();
        let block = |at: usize| page.split("```json\n").nth(at).unwrap().split("```").next().unwrap().to_string();
        let song = SidSong::parse(&block(2)).unwrap();
        assert!(song.remarks.is_empty() && song.patterns.len() == 1 && song.plays.len() == 2 && song.notes.is_empty(), "{:?}", song.remarks);
        let listed = json::parse(&block(3)).unwrap();
        let listed: Vec<Note> = listed.as_array().unwrap().iter().map(|note| Note::from_json(note, song.chips, song.calls, &song.bank.places(), None).unwrap()).collect();
        assert_eq!(listed.len(), 6);
        assert_eq!(song.all_notes()[..], listed[..]);
    }

    /// The track example of the spec: the track's notes are those the page lists, the
    /// chips play as if the track were not there, and no .sid file is written of it
    /// unless the chips' part is asked for.
    #[test]
    fn the_track_example_on_the_page_is_the_notes_beside_it() {
        let page = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/sidsong.md")).unwrap();
        let block = |at: usize| page.split("```json\n").nth(at).unwrap().split("```").next().unwrap().to_string();
        let song = SidSong::parse(&block(4)).unwrap();
        assert!(song.remarks.is_empty(), "{:?}", song.remarks);
        assert_eq!((song.tracks.len(), song.plays.len(), &song.mix[..], &song.tempo[..]), (1, 2, &[Place { level: 100, pan: -30 }][..], &[Tempo { at: 0, cycles: 492_624 }][..]));
        let track = &song.tracks[0];
        assert_eq!((track.id.as_str(), track.name.as_deref(), track.instrument.as_str(), track.place), ("bass", Some("grain bass"), "example-synth", Place { level: 80, pan: 30 }));
        assert_eq!(track.sound.get("grains").and_then(Value::as_i64), Some(12));
        let listed = json::parse(&block(5)).unwrap();
        let listed: Vec<TrackNote> = listed.as_array().unwrap().iter().map(|note| TrackNote { at: bank::int(note, "at", 0, 95).unwrap() as u32, length: bank::int(note, "length", 1, 99).unwrap() as u32, note: bank::int(note, "note", 0, 127).unwrap() as u8 }).collect();
        assert_eq!(listed.len(), 5);
        assert_eq!(song.track_notes("bass"), listed);
        assert!(song.track_notes("none").is_empty());
        // The chips have the play on the voice and nothing of the track.
        let played = song.all_notes();
        assert_eq!(played.iter().map(|note| (note.at, note.voice, note.note, note.cents)).collect::<Vec<_>>(), [(0, 0, Some(45), 0), (24, 0, Some(52), 10)]);
        assert_eq!(song.tracks_with_notes(), ["bass"]);
        let chips = song.clone().without_tracks();
        assert!(chips.tracks.is_empty() && chips.plays.len() == 1 && chips.tracks_with_notes().is_empty());
        assert!(crate::songplay::registers(&song, 96) == crate::songplay::registers(&chips, 96));
        // Written out, the track has its plays' notes as its own.
        let flat = song.written_out();
        assert!(flat.plays.is_empty() && flat.tracks[0].notes == listed && flat.notes.len() == 2);
        assert_eq!(flat.track_notes("bass"), listed);
        // Written and read, it is the same song, and the same text again.
        let text = song.to_json().unwrap();
        let read = SidSong::parse(&text).unwrap();
        assert!(read == song && read.to_json().unwrap() == text, "{text}");
        // A top-level key by an instrument's name is that instrument's: passed over
        // without a remark, and not written by this writer.
        let kept = SidSong::parse(&block(4).replacen("\"calls\": 96,", "\"calls\": 96, \"example-synth\": {\"song\": {\"tempo\": 120, \"tracks\": []}},", 1)).unwrap();
        assert!(kept == song && kept.remarks.is_empty() && !kept.to_json().unwrap().contains("\"song\""));
        // A file is for the chips: the whole song is refused, by the track's name.
        let refused = crate::songsid::write(&song).err().unwrap();
        assert!(refused.contains("\"bass\"") && refused.contains("1 track"), "{refused}");
        assert!(crate::songsid::write(&chips).is_ok());
        // A track without a note leaves nothing out, and is no reason to refuse.
        let silent = SidSong { tracks: vec![Track { notes: Vec::new(), ..track.clone() }], plays: chips.plays.clone(), ..song.clone() };
        assert!(silent.tracks_with_notes().is_empty() && crate::songsid::write(&silent).is_ok());
    }

    #[test]
    fn a_reader_leaves_out_tracks_it_cannot_read_and_says_so() {
        let song = |rest: &str| format!(r#"{{"sidsong": 1, "calls": 100, "chips": 2, "notes": [], "patterns": [{{"id": "p", "length": 10, "notes": [{{"at": 0, "length": 5, "note": 120}}, {{"at": 5, "length": 5}}]}}], {rest}}}"#);
        let read = SidSong::parse(&song(
            r#""tracks": [
                {"id": "a", "instrument": "x", "sound": {"b": 1.50, "a": 1e3, "a": [true, null]}, "extra": 1, "notes": [
                    {"at": 99, "length": 1, "note": 127}, {"at": 100, "length": 1, "note": 1}, {"at": 0, "length": 0, "note": 1}, {"at": 0, "length": 1, "note": 128}, {"at": 0, "length": 1}, 7, {"at": 3, "length": 16777215, "note": 0}
                ]},
                {"instrument": "x", "sound": {}},
                {"id": "a", "instrument": "x", "sound": {}},
                {"id": "b", "sound": {}},
                {"id": "c", "instrument": "", "sound": {}},
                {"id": "d", "instrument": "x"},
                {"id": "e", "instrument": "x", "sound": [1]},
                {"id": "f", "instrument": "x", "sound": {}, "level": 201},
                {"id": "g", "instrument": "x", "sound": {}, "pan": -101},
                {"id": "h", "instrument": "x", "sound": {}, "notes": {}},
                {"id": "i", "instrument": "x", "sound": {}, "name": 5},
                "j",
                {"id": "k", "instrument": "y", "sound": {}, "level": 0, "pan": 100}
            ],
            "plays": [
                {"at": 0, "pattern": "p", "track": "a"},
                {"at": 0, "pattern": "p", "track": "a", "voice": 0},
                {"at": 0, "pattern": "p", "track": "a", "chip": 0},
                {"at": 0, "pattern": "p", "track": "a", "patch": "x"},
                {"at": 0, "pattern": "p", "track": "b"},
                {"at": 0, "pattern": "p"},
                {"at": 0, "pattern": "p", "track": 3},
                {"at": 0, "pattern": "p", "track": "k", "transpose": 8},
                {"at": 95, "pattern": "p", "track": "k", "times": 9, "transpose": -120, "label": "low"}
            ],
            "mix": [{"level": 50}],
            "tempo": [{"at": 100, "cycles": 5000}, {"at": 50, "cycles": 999}, {"at": 50, "cycles": 1000}, {"at": 0, "cycles": 1000000000}, {"at": 1}, 3]"#,
        ))
        .unwrap();
        let ids: Vec<&str> = read.tracks.iter().map(|track| track.id.as_str()).collect();
        assert_eq!(ids, ["a", "i", "k"], "{:?}", read.remarks);
        assert_eq!(read.tracks[1].name, None);
        // The notes that can be read, in order of time; the sound as the file has it.
        assert_eq!(read.tracks[0].notes, [TrackNote { at: 3, length: 16_777_215, note: 0 }, TrackNote { at: 99, length: 1, note: 127 }]);
        assert_eq!(read.tracks[0].sound.to_string(), json::parse(r#"{"b": 1.50, "a": 1e3, "a": [true, null]}"#).unwrap().to_string());
        assert!(read.tracks[0].sound.to_string().contains("1.50") && read.tracks[0].sound.to_string().contains("1e3"));
        assert_eq!(read.tracks[2].place, Place { level: 0, pan: 100 });
        // Of the plays: the one on a, and the last on k, whose first repeat alone is in
        // the song and whose note without a pitch is none of the track's.
        assert_eq!(read.plays.iter().map(|play| (play.at, play.track.as_deref(), play.transpose)).collect::<Vec<_>>(), [(0, Some("a"), 0), (95, Some("k"), -120)]);
        assert_eq!(read.track_notes("a"), [TrackNote { at: 0, length: 5, note: 120 }, TrackNote { at: 3, length: 16_777_215, note: 0 }, TrackNote { at: 99, length: 1, note: 127 }]);
        assert_eq!(read.track_notes("k"), [TrackNote { at: 95, length: 5, note: 0 }]);
        assert!(read.all_notes().is_empty() && read.tracks_with_notes() == ["a", "k"]);
        assert!(read.mix.is_empty());
        assert_eq!(read.tempo, [Tempo { at: 0, cycles: 1_000_000_000 }, Tempo { at: 50, cycles: 1000 }]);
        for said in [
            "track \"a\": note 2 is left out", "track \"a\": note 3 is left out", "track \"a\": note 4 is left out", "track \"a\": note 5 is left out", "track \"a\": note 6 is left out",
            "track 2 is left out: no id", "track 3 is left out: another track has the id \"a\"", "track 4 is left out: no instrument", "track 5 is left out: no instrument", "track 6 is left out: no sound", "track 7 is left out: no sound",
            "track 8 is left out", "track 9 is left out", "track 10 is left out: notes must be a list", "track \"i\": its name is ignored: name 5 is not a string", "track 12 is left out: not an object",
            "play 2 is left out: it names a track, and a voice", "play 3 is left out: it names a track", "play 4 is left out: it names a track", "play 5 is left out: track \"b\" is not the id of a track", "play 6 is left out", "play 7 is left out: track 3 is not a string", "play 8 is left out: moved by 8 its note 120 is outside 0 to 127",
            "mix is ignored", "tempo change 1 is left out", "tempo change 2 is left out", "tempo change 5 is left out", "tempo change 6 is left out",
        ] {
            assert!(read.remarks.iter().any(|remark| remark.contains(said)), "{said}: {:?}", read.remarks);
        }
        assert_eq!(read.remarks.len(), 28, "{:?}", read.remarks);
        // Written, it is read again as it is, with nothing to remark.
        let again = SidSong::parse(&read.to_json().unwrap()).unwrap();
        assert!(again.remarks.is_empty(), "{:?}", again.remarks);
        assert_eq!(SidSong { remarks: Vec::new(), ..read.clone() }, again);

        // Lists that are none: the song is not read, but for the two that are for people.
        assert!(SidSong::parse(&song(r#""tracks": {}"#)).err().unwrap().contains("tracks must be a list"));
        let people = SidSong::parse(&song(r#""tempo": 120, "mix": [{"level": 100, "pan": 0}, {"pan": 101}]"#)).unwrap();
        assert!(people.tempo.is_empty() && people.mix.is_empty() && people.remarks.len() == 2, "{:?}", people.remarks);
        let two = SidSong::parse(&song(r#""mix": [{}, {"level": 200, "pan": -100}]"#)).unwrap();
        assert!(two.remarks.is_empty() && two.mix == [Place::default(), Place { level: 200, pan: -100 }]);

        // The song has no bank, which one whose notes name no patch needs not have, and
        // is written without one. A note that names a patch is then left out.
        assert!(read.bank == Bank::default() && !read.to_json().unwrap().contains("\"bank\""));
        let named = SidSong::parse(r#"{"sidsong": 1, "calls": 9, "notes": [{"at": 0, "length": 1, "voice": 0, "note": 60, "patch": "x"}, {"at": 0, "length": 1, "voice": 0, "note": 60}]}"#).unwrap();
        assert!(named.notes.len() == 1 && named.remarks.len() == 1 && named.remarks[0].contains("note 1 is left out"), "{:?}", named.remarks);
        assert!(crate::songsid::write(&named).is_ok());

        // And a writer writes none of it.
        let track = read.tracks[0].clone();
        for wrong in [
            SidSong { tracks: vec![track.clone(), track.clone()], ..read.clone() },
            SidSong { tracks: vec![Track { id: String::new(), ..track.clone() }], plays: Vec::new(), ..read.clone() },
            SidSong { tracks: vec![Track { instrument: String::new(), ..track.clone() }], ..read.clone() },
            SidSong { tracks: vec![Track { sound: Value::Null, ..track.clone() }], ..read.clone() },
            SidSong { tracks: vec![Track { place: Place { level: 201, pan: 0 }, ..track.clone() }], ..read.clone() },
            SidSong { tracks: vec![Track { notes: vec![TrackNote { at: 100, length: 1, note: 1 }], ..track.clone() }], ..read.clone() },
            SidSong { tracks: vec![Track { notes: vec![TrackNote { at: 5, length: 1, note: 1 }, TrackNote { at: 4, length: 1, note: 1 }], ..track.clone() }], ..read.clone() },
            SidSong { tracks: vec![Track { notes: vec![TrackNote { at: 5, length: 0, note: 1 }], ..track.clone() }], ..read.clone() },
            SidSong { tracks: vec![track.clone()], ..read.clone() },
            SidSong { plays: vec![Play { voice: 1, ..read.plays[0].clone() }], ..read.clone() },
            SidSong { mix: vec![Place::default()], ..read.clone() },
            SidSong { mix: vec![Place::default(), Place { level: 0, pan: 101 }], ..read.clone() },
            SidSong { tempo: vec![Tempo { at: 100, cycles: 5000 }], ..read.clone() },
            SidSong { tempo: vec![Tempo { at: 0, cycles: 999 }], ..read.clone() },
            SidSong { tempo: vec![Tempo { at: 9, cycles: 5000 }, Tempo { at: 8, cycles: 5000 }], ..read.clone() },
        ] {
            assert!(wrong.to_json().is_err(), "{:?} {:?} {:?} {:?}", wrong.tracks, wrong.plays, wrong.mix, wrong.tempo);
        }
    }

    /// A list put in order is the list a stable sort by the time gives.
    #[test]
    fn a_list_put_in_order_is_as_a_stable_sort_leaves_it() {
        let mut seed = 12_345u32;
        let mut next = |below: u32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) % below
        };
        for round in 0..400 {
            let (length, keys) = (next(60) as usize, 1 + next(if round % 2 == 0 { 4 } else { 1000 }));
            let list: Vec<(u32, usize)> = (0..length).map(|serial| (next(keys), serial)).collect();
            let (mut ordered, mut sorted) = (list.clone(), list.clone());
            in_order(&mut ordered, |one| one.0);
            sorted.sort_by_key(|one| one.0);
            assert_eq!(ordered, sorted, "{list:?}");
        }
        let mut falling: Vec<(u32, usize)> = (0..1000).map(|serial| (999 - serial as u32 / 3, serial)).collect();
        let mut sorted = falling.clone();
        in_order(&mut falling, |one| one.0);
        sorted.sort_by_key(|one| one.0);
        assert_eq!(falling, sorted);
    }

    /// What a file, or a song built in code, cannot make a reader or a writer do.
    #[test]
    fn a_reader_and_a_writer_keep_within_bounds() {
        // An id has ID_MAX characters at most, and a remark about a longer one does not
        // repeat it.
        let (fits, long) = ("i".repeat(ID_MAX), "L".repeat(ID_MAX + 1));
        let read = SidSong::parse(&format!(
            r#"{{"sidsong": 1, "calls": 50, "notes": [],
                "patterns": [{{"id": "{fits}", "length": 5, "notes": []}}, {{"id": "{long}", "length": 5, "notes": []}}, {{"id": ["{long}"], "length": 5, "notes": []}}],
                "tracks": [{{"id": "{fits}", "instrument": "x", "sound": {{}}}}, {{"id": "{long}", "instrument": "x", "sound": {{}}}}]}}"#
        ))
        .unwrap();
        assert_eq!((read.patterns.len(), read.tracks.len(), read.remarks.len()), (1, 1, 3), "{:?}", read.remarks);
        assert!(read.remarks.iter().all(|remark| !remark.contains("LLLL") && remark.len() < 100), "{:?}", read.remarks);
        assert!(SidSong { patterns: vec![Pattern { id: long.clone(), ..read.patterns[0].clone() }], ..read.clone() }.to_json().is_err());
        assert!(SidSong { tracks: vec![Track { id: long.clone(), ..read.tracks[0].clone() }], ..read.clone() }.to_json().is_err());
        assert!(read.to_json().is_ok());

        // A file earns REMARKS_MAX remarks and a count of the rest.
        let notes = vec!["0"; 3000].join(",");
        let many = SidSong::parse(&format!(r#"{{"sidsong": 1, "calls": 50, "notes": [{notes}], "tracks": [{{"id": "{fits}", "instrument": "x", "sound": {{}}, "notes": [{notes}]}}]}}"#)).unwrap();
        assert_eq!(many.remarks.len(), REMARKS_MAX + 1);
        assert_eq!(many.remarks[REMARKS_MAX], "and 5000 more that are not listed");
        assert!(many.notes.is_empty() && many.tracks[0].notes.is_empty());

        // A pattern without notes puts nothing anywhere, however often it is played:
        // it is not gone through once for each repeat.
        let empty = SidSong::parse(&format!(
            r#"{{"sidsong": 1, "calls": 16777215, "notes": [], "patterns": [{{"id": "p", "length": 1, "notes": []}}], "tracks": [{{"id": "t", "instrument": "x", "sound": {{}}}}], "plays": [{}]}}"#,
            vec![r#"{"at": 0, "pattern": "p", "track": "t", "times": 65535}, {"at": 0, "pattern": "p", "voice": 0, "times": 65535}"#; 20_000].join(",")
        ))
        .unwrap();
        assert!(empty.remarks.is_empty() && empty.plays.len() == 40_000);
        assert!(empty.tracks_with_notes().is_empty() && empty.all_notes().is_empty() && empty.tracks_notes() == [Vec::new()]);

        // A play on a track the song has not is no song's: not written, as a song or as
        // a .sid file.
        let stray = SidSong { tracks: Vec::new(), ..empty.clone() };
        assert!(stray.to_json().is_err() && stray.track_notes("t").is_empty());
        let refused = crate::songsid::write(&SidSong { calls: 50, plays: stray.plays[..1].to_vec(), ..stray.clone() }).err().unwrap();
        assert!(refused.contains("\"t\"") && refused.contains("has not"), "{refused}");

        // A bank without a patch is not written, and one that says something is refused.
        assert!(SidSong { bank: Bank { clock: Clock::Ntsc, ..Bank::default() }, ..read.clone() }.to_json().is_err());

        // A sound as deep as a file can be is written and read; one level more is refused.
        let deep = |levels: usize| json::parse(&format!("{{\"a\": {}1{}}}", "[".repeat(levels - 1), "]".repeat(levels - 1))).unwrap();
        let with = |sound: Value| SidSong { tracks: vec![Track { sound, ..read.tracks[0].clone() }], ..read.clone() };
        let most = json::MAX_DEPTH - 3;
        let text = with(deep(most)).to_json().unwrap();
        assert_eq!(SidSong::parse(&text).unwrap().tracks[0].sound, deep(most));
        assert!(with(deep(most + 1)).to_json().is_err());

        // A play is checked against its pattern's lowest and highest note, found once
        // for all plays: the verdict is that of going through the notes.
        for pitches in [vec![], vec![None], vec![Some(60)], vec![Some(0), None, Some(127)], vec![Some(100), Some(5), Some(64)]] {
            let notes: Vec<Note> = pitches.iter().map(|&note| Note { at: 0, length: 1, chip: 0, voice: 0, note, cents: 0, patch: None, tie: Tie::None, chord: 0, slide: 0, label: None }).collect();
            let song = SidSong { calls: 50, patterns: vec![Pattern { id: "p".into(), length: 5, notes }], ..SidSong::default() };
            for transpose in -TRANSPOSE_MAX..=TRANSPOSE_MAX {
                let play = Play { at: 0, pattern: "p".into(), chip: 0, voice: 0, track: None, times: 1, transpose, patch: None, label: None };
                let fits = pitches.iter().flatten().all(|&note| (0..=127).contains(&(note as i16 + transpose)));
                assert_eq!(song.play_fits(&play, &song.pattern_places(), &song.track_places(), &song.bank.places(), &song.spans()).is_ok(), fits, "{pitches:?} moved by {transpose}");
            }
        }

        // A player reads no label, and gets none with a note that a play writes out:
        // nothing else of the notes differs.
        let labelled = SidSong::parse(
            r#"{"sidsong": 1, "calls": 50, "notes": [],
                "patterns": [{"id": "p", "length": 5, "notes": [{"at": 0, "length": 1, "note": 60, "label": "own"}, {"at": 1, "length": 1, "note": 62}]}],
                "plays": [{"at": 0, "pattern": "p", "voice": 0, "times": 3, "label": "the play's"}]}"#,
        )
        .unwrap();
        let (all, played) = (labelled.all_notes(), labelled.played_notes());
        assert_eq!(all.iter().map(|note| note.label.as_deref()).collect::<Vec<_>>(), [Some("own"), Some("the play's")].repeat(3));
        assert!(played.len() == 6 && played.iter().all(|note| note.label.is_none()));
        assert_eq!(played.to_vec(), all.iter().map(|note| Note { label: None, ..note.clone() }).collect::<Vec<_>>());

        // A beat that a reader would ignore is not written.
        assert!(SidSong { beat: Some(0), ..read.clone() }.to_json().is_err() && SidSong { beat: Some(65_536), ..read.clone() }.to_json().is_err());
        assert!(SidSong { beat: Some(65_535), ..read.clone() }.to_json().is_ok());
    }
}
