//! A song in version 1 of the .sidsong format (docs/sidsong.md, a DRAFT): its data,
//! read from JSON and written to it, and taken from and to a [Song].
//!
//! The format's own model, as [crate::bank] is the patch format's. Times are whole
//! calls of the song's player; a [Song] has them in chip cycles, and what plays one
//! ([crate::recon::replay]) starts its notes on video frames.
//!
//! Tune-derived data when it comes from a tune: never write such a song into the
//! repository.

use crate::bank::{self, Bank, Clock, Model};
use crate::json::{self, Value};
use crate::song::{self, Song, SongNote};

/// The most calls a song has, and the last a note or a move may be at: a day at 194
/// calls a second.
pub const CALLS_MAX: u32 = 0x00FF_FFFF;
/// The most calls a slide takes.
pub const SLIDE_MAX: u32 = 65_535;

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
    out.sort_by_key(|one| one.at);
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
    /// In order of [Note::at]; within a call, in the order they are played.
    pub notes: Vec<Note>,
    pub filter: Vec<FilterMove>,
    pub volume: Vec<VolumeMove>,
    /// What the reader left out or changed, for a person to read. Not written.
    pub remarks: Vec<String>,
}

fn text(value: &Value, key: &str, remarks: &mut Vec<String>) -> Option<String> {
    match value.get(key) {
        None => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(other) => {
            remarks.push(format!("{key} is ignored: {other} is not a string"));
            None
        }
    }
}

fn list<'a>(value: &'a Value, key: &str) -> Result<&'a [Value], String> {
    match value.get(key) {
        None => Ok(&[]),
        Some(list) => list.as_array().ok_or(format!("{key} must be a list")),
    }
}

impl Note {
    fn from_json(value: &Value, chips: u8, calls: u32, bank: &Bank) -> Result<Note, String> {
        if value.as_object().is_none() {
            return Err("not an object".to_string());
        }
        let at = bank::int(value, "at", 0, calls as i64 - 1)? as u32;
        let patch = match value.get("patch") {
            None => None,
            Some(Value::String(id)) if bank.find(id).is_some() => Some(id.clone()),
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
            chip: bank::int_or(value, "chip", 0, chips as i64 - 1)?.unwrap_or(0) as u8,
            voice: bank::int(value, "voice", 0, 2)? as u8,
            note: bank::int_or(value, "note", 0, 127)?.map(|note| note as u8),
            cents: bank::int_or(value, "cents", -100, 100)?.unwrap_or(0) as i16,
            patch,
            tie,
            chord: bank::int_or(value, "chord", 0, 255)?.unwrap_or(0) as u8,
            slide: bank::int_or(value, "slide", 1, SLIDE_MAX as i64)?.unwrap_or(0) as u32,
            label,
        })
    }

    fn to_json(&self) -> Value {
        let mut members = vec![("at", bank::n(self.at)), ("length", bank::n(self.length))];
        if self.chip != 0 {
            members.push(("chip", bank::n(self.chip)));
        }
        members.push(("voice", bank::n(self.voice)));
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

impl SidSong {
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
        let bank = Bank::from_json(value.get("bank").ok_or("no bank")?).map_err(|e| format!("bank: {e}"))?;
        let mut remarks: Vec<String> = bank.remarks.iter().map(|remark| format!("bank: {remark}")).collect();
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
            filter: Vec::new(),
            volume: Vec::new(),
            remarks: Vec::new(),
        };
        for (place, note) in value.get("notes").and_then(Value::as_array).ok_or("no list of notes")?.iter().enumerate() {
            match Note::from_json(note, chips, calls, &song.bank) {
                Ok(note) => song.notes.push(note),
                Err(e) => remarks.push(format!("note {} is left out: {e}", place + 1)),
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
        song.notes.sort_by_key(|note| note.at);
        song.filter.sort_by_key(|one| one.at);
        song.volume.sort_by_key(|one| one.at);
        song.remarks = remarks;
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
        key("beat", self.beat.map(bank::n));
        for (name, text) in [("notice", &self.notice), ("title", &self.title), ("author", &self.author), ("released", &self.released), ("tool", &self.tool)] {
            key(name, text.as_deref().map(Value::from));
        }
        let bank = self.bank.to_json().map_err(|e| format!("bank: {e}"))?;
        lines.push(format!("  \"bank\": {}", bank.trim_end().replace('\n', "\n  ")));
        let mut notes = Vec::new();
        for (place, note) in self.notes.iter().enumerate() {
            let fits = note.at < calls && (1..=CALLS_MAX).contains(&note.length) && note.chip < self.chips && note.voice <= 2 && note.note.is_none_or(|n| n <= 127) && (-100..=100).contains(&note.cents) && note.slide <= SLIDE_MAX;
            if !fits {
                return Err(format!("note {} has a number out of its range: {note:?}", place + 1));
            }
            if place > 0 && self.notes[place - 1].at > note.at {
                return Err(format!("note {} starts before the one ahead of it", place + 1));
            }
            if note.patch.as_deref().is_some_and(|id| self.bank.find(id).is_none()) {
                return Err(format!("note {} names a patch the bank has not", place + 1));
            }
            notes.push(format!("    {}", note.to_json()));
        }
        lines.push(format!("  \"notes\": [\n{}\n  ]", notes.join(",\n")));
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
        Ok(SidSong { clock, rate, chips: song.chips.clamp(1, 3), calls, loop_at: None, models: Vec::new(), beat: None, notice: None, title: None, author: None, released: None, tool: None, bank, notes, filter, volume: Vec::new(), remarks: Vec::new() })
    }

    /// The song for what takes a [Song]: each time the first cycle of its call. What
    /// is played is [Song::programs], the bank's patches in the bank's order;
    /// [Song::patches] has one for each, of which only the name means anything. The
    /// volume moves, the labels, the chips' models, the loop and a note's slide have no
    /// place in a [Song] and are left out: the song is played once, and a note with a
    /// slide is tied on at once. A filter move's line is counted out, a move a call.
    pub fn to_song(&self) -> Song {
        let cycles = self.call_cycles() as u64;
        let index = |id: &str| self.bank.patches.iter().position(|slot| slot.id.as_deref() == Some(id));
        let notes = self.notes.iter().map(|note| SongNote {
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
            filter: vec![FilterMove { at: 0, chip: 0, cutoff: 2047, line: None, resonance: 15, modes: 0x50 }, FilterMove { at: 3, chip: 1, cutoff: 0, line: Some((2047, 300)), resonance: 0, modes: 0 }],
            volume: vec![VolumeMove { at: 0, chip: 0, volume: 15 }, VolumeMove { at: 100, chip: 1, volume: 0 }],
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
        for (from, to) in [("\"sidsong\": 1", "\"sidsong\": 2"), ("\"calls\": 500", "\"calls\": 0"), ("\"clock\": \"ntsc\"", "\"clock\": \"secam\""), ("\"bank\":", "\"banc\":"), ("\"notes\":", "\"tones\":")] {
            let broken = text.replacen(from, to, 1);
            assert_ne!(broken, text, "{from}");
            assert!(SidSong::parse(&broken).is_err(), "{from}");
        }
        // A writer does not write what a reader would leave out.
        let mut wrong = small();
        wrong.notes[1].patch = Some("none".to_string());
        assert!(wrong.to_json().is_err());
    }
}
