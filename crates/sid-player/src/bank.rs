//! A bank of instruments in version 1 of the .sidpatch format (docs/sidpatch.md): its
//! data, read from JSON and written to it, converted from version 0, and the pitch of
//! a note in exact integers.
//!
//! This is the format's own model. [crate::patch::Patch] is the older one that the
//! extractor writes and [crate::patch::PatchSynth] plays; [Patch::from_version0] takes
//! one to the other as "From version 0" in the spec says. [crate::play::Player] plays a
//! [Patch].

use crate::json::{self, Value};
use crate::patch as v0;
use std::collections::HashMap;

#[path = "bank_tables.rs"]
mod tables;

/// The clock a patch's values are for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clock {
    Pal,
    Ntsc,
}

impl Clock {
    pub fn hz(self) -> u32 {
        match self {
            Clock::Pal => sid_core::PAL_CLOCK_HZ,
            Clock::Ntsc => sid_core::NTSC_CLOCK_HZ,
        }
    }

    /// Cycles of one video frame: the rate of a patch that names none.
    pub fn frame_cycles(self) -> u32 {
        match self {
            Clock::Pal => crate::Video::Pal.frame_cycles() as u32,
            Clock::Ntsc => crate::Video::Ntsc.frame_cycles() as u32,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Clock::Pal => "pal",
            Clock::Ntsc => "ntsc",
        }
    }

    pub(crate) fn named(name: &str) -> Option<Clock> {
        match name {
            "pal" => Some(Clock::Pal),
            "ntsc" => Some(Clock::Ntsc),
            _ => None,
        }
    }
}

/// The frequency register for a pitch of so many cents above MIDI note 0 on a clock:
/// "Pitch, exactly" in the spec. MIDI note n is 100 n.
pub fn register(clock: Clock, cents: i32) -> u16 {
    let octave = cents.div_euclid(1200);
    if octave < -10 {
        return 0;
    }
    let product = tables::BASE[clock as usize] * tables::CENTS[cents.rem_euclid(1200) as usize] as u64;
    // Past octave 37 every pitch is above the register's reach, so the shift stays
    // between 3 and 50.
    let shift = 40 - octave.min(37);
    (((product + (1u64 << (shift - 1))) >> shift).min(0xFFFF)) as u16
}

/// The chip a bank's instruments were made on. A hint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Model {
    Mos6581,
    Mos8580,
}

/// The four values of the envelope registers, each 0 to 15.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Adsr {
    pub attack: u8,
    pub decay: u8,
    pub sustain: u8,
    pub release: u8,
}

impl Adsr {
    /// From the two register bytes as one word, attack in the highest nibble.
    pub fn from_word(word: u16) -> Adsr {
        Adsr { attack: (word >> 12) as u8, decay: (word >> 8) as u8 & 15, sustain: (word >> 4) as u8 & 15, release: word as u8 & 15 }
    }

    pub fn word(self) -> u16 {
        (self.attack as u16) << 12 | (self.decay as u16) << 8 | (self.sustain as u16) << 4 | self.release as u16
    }
}

/// The envelope at the note-on, and what is written later while the note is held:
/// (call, values), the calls rising. Kind "fixed" with no steps, "table" with some.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Envelope {
    pub start: Adsr,
    pub steps: Vec<(u16, Adsr)>,
}

/// The control register for so many calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WaveStep {
    pub control: u8,
    pub frames: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pulse {
    Fixed(u16),
    Sweep { start: u16, step: i16 },
    Wrap { start: u16, step: i16 },
    Swing { low: u16, high: u16, step: u16, start: Option<u16> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PitchStep {
    /// The note moved by so many cents.
    Cents(i16),
    /// The note's register plus so much.
    Offset(i32),
    /// This register value, whatever the note.
    Register(u16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PitchEnd {
    Hold,
    Loop(u16),
    Slide { step: i16, frames: u16 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pitch {
    Table { steps: Vec<PitchStep>, end: PitchEnd },
    /// A table for each chord the instrument plays. Which one a note plays is the
    /// note's, said by the song; a note that says nothing plays the first.
    Chords(Vec<(Vec<PitchStep>, PitchEnd)>),
    Swell { delay: u8, low: i8, high: i8, start: u8, depth: i16, growth: i16, frames: u8 },
}

impl Pitch {
    /// The table a note with this chord plays: the one of a table, of chords the one
    /// with that number or, if there is none, the first. None for a swell.
    pub fn table(&self, chord: usize) -> Option<(&[PitchStep], &PitchEnd)> {
        match self {
            Pitch::Table { steps, end } => Some((steps, end)),
            Pitch::Chords(chords) => chords.get(chord).or(chords.first()).map(|(steps, end)| (steps.as_slice(), end)),
            Pitch::Swell { .. } => None,
        }
    }
}

/// What a table of cutoffs does after its last step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableEnd {
    Hold,
    Loop(u16),
}

/// What a filter kind other than "routed" sets: the mode bits of $D418 ($10 low, $20
/// band, $40 high) and the resonance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tone {
    pub modes: u8,
    pub resonance: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Filter {
    /// The voice is routed and the patch writes nothing else.
    Routed,
    Fixed { tone: Tone, cutoff: u16 },
    Table { tone: Tone, steps: Vec<u16>, end: TableEnd },
    Sweep { tone: Tone, start: u16, step: i16 },
    Wrap { tone: Tone, start: u16, step: i16 },
}

impl Filter {
    /// The modes and resonance the kind sets. None for one that only routes.
    pub fn tone(&self) -> Option<Tone> {
        match self {
            Filter::Routed => None,
            Filter::Fixed { tone, .. } | Filter::Table { tone, .. } | Filter::Sweep { tone, .. } | Filter::Wrap { tone, .. } => Some(*tone),
        }
    }

    /// The cutoff so many calls into a note. None for a kind that sets none.
    pub fn cutoff_at(&self, age: u32) -> Option<u16> {
        match self {
            Filter::Routed => None,
            Filter::Fixed { cutoff, .. } => Some(*cutoff),
            Filter::Sweep { start, step, .. } => Some((*start as i64 + *step as i64 * age as i64).clamp(0, 2047) as u16),
            Filter::Wrap { start, step, .. } => Some((*start as i64 + *step as i64 * age as i64).rem_euclid(2048) as u16),
            Filter::Table { steps, end, .. } => {
                let (age, length) = (age as usize, steps.len());
                match *end {
                    _ if age < length => steps.get(age).copied(),
                    TableEnd::Loop(from) if (from as usize) < length => Some(steps[from as usize + (age - length) % (length - from as usize)]),
                    _ => steps.last().copied(),
                }
            }
        }
    }
}

/// The envelope written so many calls after the note-off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cut {
    pub after: u8,
    pub envelope: Adsr,
}

/// What the oscillator of the voice before the note's is set to, for ring and sync.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Modulator {
    /// The note moved by so many cents.
    Interval(i16),
    Register(u16),
}

/// One instrument. An absent program is None: pulse width 2048, the note's own pitch,
/// the voice not routed, the release left to run, the voice before left alone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Patch {
    /// The patch's own clock and rate, if it names them: [Bank::clock_of], [Bank::rate_of].
    pub clock: Option<Clock>,
    pub rate: Option<u32>,
    pub envelope: Envelope,
    pub wave: Vec<WaveStep>,
    pub wave_loop: Option<u8>,
    pub pulse: Option<Pulse>,
    pub pitch: Option<Pitch>,
    pub filter: Option<Filter>,
    pub cut: Option<Cut>,
    pub modulator: Option<Modulator>,
}

/// A place in a bank: a patch, or why what was there cannot be played.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    /// What a song calls the patch. None if it could not be read, or if a patch before
    /// this one has the same: no song can name this one.
    pub id: Option<String>,
    pub name: String,
    /// The reason, where the reader plays a placeholder ([Slot::played]).
    pub patch: Result<Patch, String>,
}

impl Slot {
    /// The patch to play: the slot's own, or the placeholder.
    pub fn played(&self) -> Patch {
        self.patch.clone().unwrap_or_else(|_| Patch::placeholder())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bank {
    pub clock: Clock,
    pub rate: Option<u32>,
    pub model: Option<Model>,
    pub notice: Option<String>,
    pub title: Option<String>,
    pub author: Option<String>,
    pub released: Option<String>,
    pub subsong: Option<u16>,
    pub seconds: Option<u32>,
    pub tool: Option<String>,
    pub patches: Vec<Slot>,
    /// What the reader met and went on from: a patch that became a placeholder, an id
    /// used twice, a top-level value it ignored.
    pub remarks: Vec<String>,
}

impl Default for Bank {
    fn default() -> Self {
        Bank { clock: Clock::Pal, rate: None, model: None, notice: None, title: None, author: None, released: None, subsong: None, seconds: None, tool: None, patches: Vec::new(), remarks: Vec::new() }
    }
}

const CONTROL_BITS: [(&str, u8); 8] = [("gate", 0x01), ("sync", 0x02), ("ring", 0x04), ("test", 0x08), ("triangle", 0x10), ("saw", 0x20), ("pulse", 0x40), ("noise", 0x80)];
pub(crate) const MODE_BITS: [(&str, u8); 3] = [("low", 0x10), ("band", 0x20), ("high", 0x40)];
pub(crate) const RATE: (i64, i64) = (1000, 100_000);
const MAX_TABLE: usize = 1024;

/// An object's member as an integer in a range. The error names the key.
pub(crate) fn int(object: &Value, key: &str, low: i64, high: i64) -> Result<i64, String> {
    let value = object.get(key).ok_or(format!("{key} is missing"))?;
    match value.as_i64() {
        Some(n) if (low..=high).contains(&n) => Ok(n),
        _ => Err(format!("{key} must be an integer from {low} to {high}, not {value}")),
    }
}

/// As [int], for a member that may be absent.
pub(crate) fn int_or(object: &Value, key: &str, low: i64, high: i64) -> Result<Option<i64>, String> {
    match object.get(key) {
        None => Ok(None),
        Some(_) => int(object, key, low, high).map(Some),
    }
}

fn kind<'a>(object: &'a Value, what: &str) -> Result<&'a str, String> {
    if object.as_object().is_none() {
        return Err(format!("{what} must be an object"));
    }
    object.get("kind").ok_or(format!("{what}.kind is missing"))?.as_str().ok_or(format!("{what}.kind must be a string"))
}

/// A list of names as the bits they stand for, each name once.
pub(crate) fn bits(object: &Value, key: &str, names: &[(&str, u8)]) -> Result<u8, String> {
    let list = object.get(key).ok_or(format!("{key} is missing"))?.as_array().ok_or(format!("{key} must be a list"))?;
    let mut out = 0;
    for item in list {
        let bit = item.as_str().and_then(|name| names.iter().find(|(known, _)| *known == name)).ok_or(format!("{key}: {item} is not one of its names"))?.1;
        if out & bit != 0 {
            return Err(format!("{key}: {item} is there twice"));
        }
        out |= bit;
    }
    Ok(out)
}

pub(crate) fn names(value: u8, names: &[(&str, u8)]) -> Value {
    Value::Array(names.iter().filter(|(_, bit)| value & bit != 0).map(|(name, _)| Value::from(*name)).collect())
}

fn adsr(object: &Value) -> Result<Adsr, String> {
    Ok(Adsr { attack: int(object, "attack", 0, 15)? as u8, decay: int(object, "decay", 0, 15)? as u8, sustain: int(object, "sustain", 0, 15)? as u8, release: int(object, "release", 0, 15)? as u8 })
}

fn adsr_members(values: Adsr) -> [(String, Value); 4] {
    [("attack", values.attack), ("decay", values.decay), ("sustain", values.sustain), ("release", values.release)].map(|(key, value)| (key.to_string(), Value::from(value as i64)))
}

pub(crate) fn object(members: Vec<(&str, Value)>) -> Value {
    Value::Object(members.into_iter().map(|(key, value)| (key.to_string(), value)).collect())
}

pub(crate) fn n(value: impl Into<i64>) -> Value {
    Value::from(value.into())
}

/// The steps of a table: 1 to [MAX_TABLE].
fn table<'a>(object: &'a Value, what: &str) -> Result<&'a [Value], String> {
    let steps = object.get("steps").ok_or(format!("{what}.steps is missing"))?.as_array().ok_or(format!("{what}.steps must be a list"))?;
    if steps.is_empty() {
        return Err(format!("{what}.steps is empty"));
    }
    if steps.len() > MAX_TABLE {
        return Err(format!("{what}.steps has {} steps, more than the {MAX_TABLE} a table may have", steps.len()));
    }
    Ok(steps)
}

/// The steps and the end of a pitch table: a pitch of kind "table", or one of the
/// chords of kind "chords".
fn pitch_table(pitch: &Value) -> Result<(Vec<PitchStep>, PitchEnd), String> {
                    let mut steps = Vec::new();
                    for step in table(pitch, "pitch")? {
                        steps.push(match (step.as_object(), step.get("offset"), step.get("register")) {
                            (None, _, _) => PitchStep::Cents(step.as_i64().filter(|cents| (-32000..=32000).contains(cents)).ok_or(format!("pitch.steps: {step} is not a number of cents from -32000 to 32000"))? as i16),
                            (_, Some(_), None) => PitchStep::Offset(int(step, "offset", -65535, 65535).map_err(|e| format!("pitch.steps: {e}"))? as i32),
                            (_, None, Some(_)) => PitchStep::Register(int(step, "register", 0, 65535).map_err(|e| format!("pitch.steps: {e}"))? as u16),
                            _ => return Err(format!("pitch.steps: {step} is a kind of step that is not known")),
                        });
                    }
                    let end = pitch.get("end").ok_or("pitch.end is missing")?;
                    let end = match kind(end, "pitch.end")? {
                        "hold" => PitchEnd::Hold,
                        "loop" => PitchEnd::Loop(loop_from(end, "pitch", steps.len())?),
                        "slide" => PitchEnd::Slide { step: int(end, "step", -32768, 32767).map_err(|e| format!("pitch.end.{e}"))? as i16, frames: int(end, "frames", 0, 65535).map_err(|e| format!("pitch.end.{e}"))? as u16 },
                        other => return Err(format!("pitch.end.kind {other:?} is not known")),
                    };
    Ok((steps, end))
}

fn loop_from(end: &Value, what: &str, steps: usize) -> Result<u16, String> {
    let from = int_or(end, "from", 0, MAX_TABLE as i64 - 1).map_err(|e| format!("{what}.end.{e}"))?.unwrap_or(0);
    if from as usize >= steps {
        return Err(format!("{what}.end.from is {from}, past the last of {steps} steps"));
    }
    Ok(from as u16)
}

impl Patch {
    /// What a reader plays in the place of a patch it cannot: "What a reader does".
    pub fn placeholder() -> Patch {
        Patch { clock: None, rate: None, envelope: Envelope::default(), wave: vec![WaveStep { control: 0x41, frames: 1 }], wave_loop: None, pulse: None, pitch: None, filter: None, cut: None, modulator: None }
    }

    /// Read a patch object. The error says which key is wrong.
    pub fn from_json(value: &Value) -> Result<Patch, String> {
        let clock = match value.get("clock") {
            None => None,
            Some(name) => Some(name.as_str().and_then(Clock::named).ok_or(format!("clock {name} is not known"))?),
        };
        let rate = int_or(value, "rate", RATE.0, RATE.1)?.map(|rate| rate as u32);

        let envelope = value.get("envelope").ok_or("envelope is missing")?;
        let inside = |e: String| format!("envelope.{e}");
        let envelope = match kind(envelope, "envelope")? {
            "fixed" => Envelope { start: adsr(envelope).map_err(inside)?, steps: Vec::new() },
            "table" => {
                let start = adsr(envelope).map_err(inside)?;
                let list = envelope.get("steps").ok_or("envelope.steps is missing")?.as_array().ok_or("envelope.steps must be a list")?;
                if list.is_empty() || list.len() > 16 {
                    return Err(format!("envelope.steps has {} steps, not 1 to 16", list.len()));
                }
                let mut steps: Vec<(u16, Adsr)> = Vec::new();
                for step in list {
                    let at = int(step, "at", 1, 65535).map_err(|e| format!("envelope.steps: {e}"))? as u16;
                    if steps.last().is_some_and(|&(before, _)| before >= at) {
                        return Err(format!("envelope.steps: at {at} does not come after the step before it"));
                    }
                    steps.push((at, adsr(step).map_err(|e| format!("envelope.steps: {e}"))?));
                }
                Envelope { start, steps }
            }
            other => return Err(format!("envelope.kind {other:?} is not known")),
        };

        let list = value.get("wave").ok_or("wave is missing")?.as_array().ok_or("wave must be a list")?;
        if list.is_empty() || list.len() > 255 {
            return Err(format!("wave has {} steps, not 1 to 255", list.len()));
        }
        let mut wave = Vec::new();
        for step in list {
            if step.as_object().is_none() {
                return Err("wave: a step must be an object".to_string());
            }
            let control = bits(step, "control", &CONTROL_BITS).map_err(|e| format!("wave: {e}"))?;
            let frames = int_or(step, "frames", 1, 255).map_err(|e| format!("wave: {e}"))?.unwrap_or(1) as u8;
            wave.push(WaveStep { control, frames });
        }
        let wave_loop = int_or(value, "wave_loop", 0, 254)?.map(|from| from as u8);
        if let Some(from) = wave_loop.filter(|&from| from as usize >= wave.len()) {
            return Err(format!("wave_loop is {from}, past the last of {} steps", wave.len()));
        }

        let pulse = match value.get("pulse") {
            None => None,
            Some(pulse) => {
                let at = |e: String| format!("pulse.{e}");
                Some(match kind(pulse, "pulse")? {
                    "fixed" => Pulse::Fixed(int(pulse, "width", 0, 4095).map_err(at)? as u16),
                    "sweep" => Pulse::Sweep { start: int(pulse, "start", 0, 4095).map_err(at)? as u16, step: int(pulse, "step", -32768, 32767).map_err(at)? as i16 },
                    "wrap" => Pulse::Wrap { start: int(pulse, "start", 0, 4095).map_err(at)? as u16, step: int(pulse, "step", -32768, 32767).map_err(at)? as i16 },
                    "swing" => {
                        let (low, high) = (int(pulse, "low", 0, 4095).map_err(at)? as u16, int(pulse, "high", 0, 4095).map_err(at)? as u16);
                        if low >= high {
                            return Err(format!("pulse.low {low} is not below pulse.high {high}"));
                        }
                        let start = int_or(pulse, "start", low as i64, high as i64).map_err(at)?.map(|start| start as u16);
                        Pulse::Swing { low, high, step: int(pulse, "step", 1, 32767).map_err(at)? as u16, start }
                    }
                    other => return Err(format!("pulse.kind {other:?} is not known")),
                })
            }
        };

        let pitch = match value.get("pitch") {
            None => None,
            Some(pitch) => match kind(pitch, "pitch")? {
                "steady" => None,
                "table" => {
                    let (steps, end) = pitch_table(pitch)?;
                    Some(Pitch::Table { steps, end })
                }
                "chords" => {
                    let chords = pitch.get("chords").and_then(Value::as_array).filter(|chords| (1..=64).contains(&chords.len())).ok_or("pitch.chords is not a list of 1 to 64 tables")?;
                    Some(Pitch::Chords(chords.iter().map(pitch_table).collect::<Result<_, _>>()?))
                }
                "swell" => {
                    let at = |e: String| format!("pitch.{e}");
                    let (low, high) = (int(pitch, "low", -128, 127).map_err(at)? as i8, int(pitch, "high", -128, 127).map_err(at)? as i8);
                    if low >= high {
                        return Err(format!("pitch.low {low} is not below pitch.high {high}"));
                    }
                    Some(Pitch::Swell {
                        delay: int(pitch, "delay", 0, 255).map_err(at)? as u8,
                        low,
                        high,
                        start: int(pitch, "start", 0, 255).map_err(at)? as u8,
                        depth: int(pitch, "depth", -32768, 32767).map_err(at)? as i16,
                        growth: int(pitch, "growth", -32752, 32752).map_err(at)? as i16,
                        frames: int(pitch, "frames", 0, 255).map_err(at)? as u8,
                    })
                }
                other => return Err(format!("pitch.kind {other:?} is not known")),
            },
        };

        let filter = match value.get("filter") {
            None => None,
            Some(filter) => {
                let at = |e: String| format!("filter.{e}");
                let tone = |filter: &Value| -> Result<Tone, String> { Ok(Tone { modes: bits(filter, "modes", &MODE_BITS).map_err(at)?, resonance: int(filter, "resonance", 0, 15).map_err(at)? as u8 }) };
                Some(match kind(filter, "filter")? {
                    "routed" => Filter::Routed,
                    "fixed" => Filter::Fixed { tone: tone(filter)?, cutoff: int(filter, "cutoff", 0, 2047).map_err(at)? as u16 },
                    "sweep" => Filter::Sweep { tone: tone(filter)?, start: int(filter, "start", 0, 2047).map_err(at)? as u16, step: int(filter, "step", -32768, 32767).map_err(at)? as i16 },
                    "wrap" => Filter::Wrap { tone: tone(filter)?, start: int(filter, "start", 0, 2047).map_err(at)? as u16, step: int(filter, "step", -32768, 32767).map_err(at)? as i16 },
                    "table" => {
                        let mut steps = Vec::new();
                        for step in table(filter, "filter")? {
                            steps.push(step.as_i64().filter(|cutoff| (0..=2047).contains(cutoff)).ok_or(format!("filter.steps: {step} is not a cutoff from 0 to 2047"))? as u16);
                        }
                        let end = filter.get("end").ok_or("filter.end is missing")?;
                        let end = match kind(end, "filter.end")? {
                            "hold" => TableEnd::Hold,
                            "loop" => TableEnd::Loop(loop_from(end, "filter", steps.len())?),
                            other => return Err(format!("filter.end.kind {other:?} is not known")),
                        };
                        Filter::Table { tone: tone(filter)?, steps, end }
                    }
                    other => return Err(format!("filter.kind {other:?} is not known")),
                })
            }
        };

        let cut = match value.get("cut") {
            None => None,
            Some(cut) => match kind(cut, "cut")? {
                "envelope" => Some(Cut { after: int(cut, "after", 0, 255).map_err(|e| format!("cut.{e}"))? as u8, envelope: adsr(cut).map_err(|e| format!("cut.{e}"))? }),
                other => return Err(format!("cut.kind {other:?} is not known")),
            },
        };

        let modulator = match value.get("modulator") {
            None => None,
            Some(modulator) => {
                let pitch = modulator.get("pitch").ok_or("modulator.pitch is missing")?;
                Some(match kind(pitch, "modulator.pitch")? {
                    "interval" => Modulator::Interval(int(pitch, "cents", -32000, 32000).map_err(|e| format!("modulator.pitch.{e}"))? as i16),
                    "register" => Modulator::Register(int(pitch, "value", 0, 65535).map_err(|e| format!("modulator.pitch.{e}"))? as u16),
                    other => return Err(format!("modulator.pitch.kind {other:?} is not known")),
                })
            }
        };

        Ok(Patch { clock, rate, envelope, wave, wave_loop, pulse, pitch, filter, cut, modulator })
    }

    /// The patch as a JSON object, its id and name first, in the spec's order of keys.
    pub fn to_json(&self, id: &str, name: &str) -> Value {
        let mut members = vec![("id", Value::from(id)), ("name", Value::from(name))];
        if let Some(clock) = self.clock {
            members.push(("clock", Value::from(clock.name())));
        }
        if let Some(rate) = self.rate {
            members.push(("rate", n(rate)));
        }
        let mut envelope = vec![("kind".to_string(), Value::from(if self.envelope.steps.is_empty() { "fixed" } else { "table" }))];
        envelope.extend(adsr_members(self.envelope.start));
        if !self.envelope.steps.is_empty() {
            let steps = self.envelope.steps.iter().map(|&(at, values)| Value::Object(std::iter::once(("at".to_string(), n(at))).chain(adsr_members(values)).collect())).collect();
            envelope.push(("steps".to_string(), Value::Array(steps)));
        }
        members.push(("envelope", Value::Object(envelope)));
        let wave = self.wave.iter().map(|step| {
            let mut out = vec![("control", names(step.control, &CONTROL_BITS))];
            if step.frames > 1 {
                out.push(("frames", n(step.frames)));
            }
            object(out)
        });
        members.push(("wave", Value::Array(wave.collect())));
        if let Some(from) = self.wave_loop {
            members.push(("wave_loop", n(from)));
        }
        if let Some(pulse) = &self.pulse {
            let pulse = match *pulse {
                Pulse::Fixed(width) => object(vec![("kind", "fixed".into()), ("width", n(width))]),
                Pulse::Sweep { start, step } => object(vec![("kind", "sweep".into()), ("start", n(start)), ("step", n(step))]),
                Pulse::Wrap { start, step } => object(vec![("kind", "wrap".into()), ("start", n(start)), ("step", n(step))]),
                Pulse::Swing { low, high, step, start } => {
                    let mut out = vec![("kind", "swing".into()), ("low", n(low)), ("high", n(high)), ("step", n(step))];
                    out.extend(start.map(|start| ("start", n(start))));
                    object(out)
                }
            };
            members.push(("pulse", pulse));
        }
        let end_loop = |from: u16| if from == 0 { object(vec![("kind", "loop".into())]) } else { object(vec![("kind", "loop".into()), ("from", n(from))]) };
        if let Some(pitch) = &self.pitch {
            let table_json = |steps: &[PitchStep], end: &PitchEnd| -> Vec<(&'static str, Value)> {
                    let steps = steps.iter().map(|step| match *step {
                        PitchStep::Cents(cents) => n(cents),
                        PitchStep::Offset(offset) => object(vec![("offset", n(offset))]),
                        PitchStep::Register(value) => object(vec![("register", n(value))]),
                    });
                    let end = match *end {
                        PitchEnd::Hold => object(vec![("kind", "hold".into())]),
                        PitchEnd::Loop(from) => end_loop(from),
                        PitchEnd::Slide { step, frames } => object(vec![("kind", "slide".into()), ("step", n(step)), ("frames", n(frames))]),
                    };
                vec![("steps", Value::Array(steps.collect())), ("end", end)]
            };
            let pitch = match pitch {
                Pitch::Table { steps, end } => {
                    let mut members: Vec<(&'static str, Value)> = vec![("kind", "table".into())];
                    members.extend(table_json(steps, end));
                    object(members)
                }
                Pitch::Chords(chords) => object(vec![("kind", "chords".into()), ("chords", Value::Array(chords.iter().map(|(steps, end)| object(table_json(steps, end))).collect()))]),
                &Pitch::Swell { delay, low, high, start, depth, growth, frames } => object(vec![("kind", "swell".into()), ("delay", n(delay)), ("low", n(low)), ("high", n(high)), ("start", n(start)), ("depth", n(depth)), ("growth", n(growth)), ("frames", n(frames))]),
            };
            members.push(("pitch", pitch));
        }
        if let Some(filter) = &self.filter {
            let with = |kind: &'static str, tone: Tone, rest: Vec<(&'static str, Value)>| {
                let mut out = vec![("kind", Value::from(kind)), ("modes", names(tone.modes, &MODE_BITS)), ("resonance", n(tone.resonance))];
                out.extend(rest);
                object(out)
            };
            let filter = match filter {
                Filter::Routed => object(vec![("kind", "routed".into())]),
                &Filter::Fixed { tone, cutoff } => with("fixed", tone, vec![("cutoff", n(cutoff))]),
                &Filter::Sweep { tone, start, step } => with("sweep", tone, vec![("start", n(start)), ("step", n(step))]),
                &Filter::Wrap { tone, start, step } => with("wrap", tone, vec![("start", n(start)), ("step", n(step))]),
                Filter::Table { tone, steps, end } => {
                    let end = match *end {
                        TableEnd::Hold => object(vec![("kind", "hold".into())]),
                        TableEnd::Loop(from) => end_loop(from),
                    };
                    with("table", *tone, vec![("steps", Value::Array(steps.iter().map(|&cutoff| n(cutoff)).collect())), ("end", end)])
                }
            };
            members.push(("filter", filter));
        }
        if let Some(cut) = self.cut {
            let mut out = vec![("kind".to_string(), Value::from("envelope")), ("after".to_string(), n(cut.after))];
            out.extend(adsr_members(cut.envelope));
            members.push(("cut", Value::Object(out)));
        }
        if let Some(modulator) = self.modulator {
            let pitch = match modulator {
                Modulator::Interval(cents) => object(vec![("kind", "interval".into()), ("cents", n(cents))]),
                Modulator::Register(value) => object(vec![("kind", "register".into()), ("value", n(value))]),
            };
            members.push(("modulator", object(vec![("pitch", pitch)])));
        }
        object(members)
    }

    /// A version 0 patch as version 1 plays it: "From version 0" in the spec. The error
    /// is a program too long for a version 1 table.
    pub fn from_version0(old: &v0::Patch) -> Result<Patch, String> {
        // The two gate rules: version 0 set the gate at call 0 whatever step 0 said, and
        // held it for the whole note if no step had it.
        let mut wave: Vec<WaveStep> = old.wave.iter().map(|&(control, frames)| WaveStep { control, frames: frames.max(1) }).collect();
        if wave.is_empty() || wave.len() > 255 {
            return Err(format!("the wave program has {} steps, not 1 to 255", wave.len()));
        }
        let mut wave_loop = old.wave_loop.filter(|&from| (from as usize) < wave.len());
        if wave.iter().all(|step| step.control & 1 == 0) {
            wave.iter_mut().for_each(|step| step.control |= 1);
        } else if wave[0].control & 1 == 0 {
            if wave_loop == Some(0) {
                // Back at step 0, version 0 wrote it as it is: the gate was the first
                // time only.
                if wave.len() >= 255 {
                    return Err("the wave program has no room for the step that sets the gate".to_string());
                }
                wave.insert(0, WaveStep { control: wave[0].control | 1, frames: wave[0].frames });
                wave_loop = Some(1);
            } else {
                wave[0].control |= 1;
            }
        }
        let pulse = match old.pulse {
            v0::PulseProg::None => None,
            v0::PulseProg::Const(width) => Some(Pulse::Fixed(width & 0xFFF)),
            v0::PulseProg::Sweep { start, delta } => Some(Pulse::Sweep { start: start & 0xFFF, step: delta }),
            v0::PulseProg::Wrap { start, delta } => Some(Pulse::Wrap { start: start & 0xFFF, step: delta }),
            v0::PulseProg::Pwm { lo, hi, delta } if lo & 0xFFF < hi & 0xFFF && delta > 0 => Some(Pulse::Swing { low: lo & 0xFFF, high: hi & 0xFFF, step: delta as u16, start: None }),
            // A swing with nowhere to go stayed where it started.
            v0::PulseProg::Pwm { lo, .. } => Some(Pulse::Fixed(lo & 0xFFF)),
        };
        // Version 0 went no more than four octaves up.
        let cents = |semitones: f64| PitchStep::Cents((semitones * 100.0).round().clamp(-32000.0, 4800.0) as i16);
        let long = |steps: usize| format!("the pitch program is {steps} steps as a table, more than the {MAX_TABLE} one may have");
        let pitch = match &old.pitch {
            v0::PitchProg::Steady => None,
            v0::PitchProg::Table { steps, end } => {
                if steps.is_empty() || steps.len() > MAX_TABLE {
                    return Err(long(steps.len()));
                }
                let steps: Vec<PitchStep> = steps
                    .iter()
                    .map(|step| match *step {
                        v0::PitchStep::Rel(cents) => PitchStep::Cents(cents.clamp(-32000, 4800)),
                        v0::PitchStep::Abs(value) => PitchStep::Register(value),
                    })
                    .collect();
                let end = match *end {
                    v0::TableEnd::Hold => PitchEnd::Hold,
                    v0::TableEnd::Loop(from) if from < steps.len() => PitchEnd::Loop(from as u16),
                    v0::TableEnd::Loop(_) => PitchEnd::Hold,
                    v0::TableEnd::Slide { step, frames } => PitchEnd::Slide { step, frames },
                };
                Some(Pitch::Table { steps, end })
            }
            v0::PitchProg::Arp { offsets, frames_per_step } => {
                let each = (*frames_per_step).max(1) as usize;
                if offsets.is_empty() {
                    None
                } else if offsets.len() * each > MAX_TABLE {
                    return Err(long(offsets.len() * each));
                } else {
                    Some(Pitch::Table { steps: offsets.iter().flat_map(|&offset| std::iter::repeat_n(cents(offset as f64), each)).collect(), end: PitchEnd::Loop(0) })
                }
            }
            v0::PitchProg::Drum { total_st, per_frame_st } => {
                let (total, per) = (*total_st as f64, *per_frame_st as f64);
                let mut steps = Vec::new();
                loop {
                    let semitones = (total - per * steps.len() as f64).max(0.0);
                    steps.push(cents(semitones));
                    // One that never falls stays where it starts.
                    if !(semitones > 0.0 && per > 0.0) {
                        break;
                    }
                    if steps.len() >= MAX_TABLE {
                        return Err(long(steps.len() + 1));
                    }
                }
                Some(Pitch::Table { steps, end: PitchEnd::Hold })
            }
            v0::PitchProg::Vib { depth_st, period_frames } => {
                let period = period_frames.max(1.0) as f64;
                let length = period.round() as usize;
                if !(1..=MAX_TABLE).contains(&length) {
                    return Err(long(length));
                }
                Some(Pitch::Table { steps: (0..length).map(|age| cents(*depth_st as f64 * (age as f64 / period * std::f64::consts::TAU).sin())).collect(), end: PitchEnd::Loop(0) })
            }
            v0::PitchProg::Swell(swell) if swell.low < swell.high => Some(Pitch::Swell { delay: swell.delay, low: swell.low, high: swell.high, start: swell.start, depth: swell.depth, growth: swell.growth.clamp(-32752, 32752), frames: swell.frames }),
            v0::PitchProg::Swell(_) => return Err("the swell has no room between its ends".to_string()),
        };
        let filter = old.filter.as_ref().map(|filter| Filter::Fixed { tone: Tone { modes: filter.mode & 0x70, resonance: filter.res & 15 }, cutoff: filter.fc & 0x7FF });
        let cut = old.cut.map(|(after, word)| Cut { after, envelope: Adsr::from_word(word) });
        Ok(Patch { clock: None, rate: None, envelope: Envelope { start: Adsr::from_word(old.adsr), steps: Vec::new() }, wave, wave_loop, pulse, pitch, filter, cut, modulator: None })
    }
}

/// Where each thing of a list is, by its id: the first with an id. A play is looked up
/// here once. A search of the list for every play is the plays times the patterns, and
/// a file of 3 MB with 40000 of each took ten seconds to read; a search of the bank for
/// every note of a million that a play wrote out, 34 s (2026-12-29). A hash map
/// of the id's bytes, as the .sid writer has one of blocks: the site's wasm then holds
/// that code once, where a BTreeMap of strings was 13 kB more.
pub(crate) struct Places(HashMap<Vec<u8>, usize>);

impl Places {
    pub(crate) fn of<'a>(ids: impl Iterator<Item = &'a str>) -> Places {
        let mut places = Places(HashMap::new());
        for (place, id) in ids.enumerate() {
            places.0.entry(id.as_bytes().to_vec()).or_insert(place);
        }
        places
    }

    pub(crate) fn get(&self, id: &str) -> Option<usize> {
        self.0.get(id.as_bytes()).copied()
    }

    /// The place of an id that had none; one that had keeps its own.
    pub(crate) fn add(&mut self, id: &str, place: usize) {
        self.0.entry(id.as_bytes().to_vec()).or_insert(place);
    }
}

/// A reason that is said once for each patch it takes with it, cut short: the value it
/// quotes is the file's and may be all of the file, and a clock of 100 kB that no
/// reader knows, with 3000 patches under it, was 582 MB (2026-12-29).
fn brief(reason: String) -> String {
    match reason.char_indices().nth(120) {
        None => reason,
        Some((end, _)) => format!("{}...", &reason[..end]),
    }
}

impl Bank {
    /// The clock a patch of this bank is for.
    pub fn clock_of(&self, patch: &Patch) -> Clock {
        patch.clock.unwrap_or(self.clock)
    }

    /// Cycles of its clock between two calls of a patch of this bank: its own rate, or
    /// the bank's if it is on the bank's clock, or one video frame.
    pub fn rate_of(&self, patch: &Patch) -> u32 {
        let clock = self.clock_of(patch);
        patch.rate.or(self.rate.filter(|_| clock == self.clock)).unwrap_or(clock.frame_cycles())
    }

    /// The first slot with this id: what a song means by it.
    pub fn find(&self, id: &str) -> Option<&Slot> {
        self.patches.iter().find(|slot| slot.id.as_deref() == Some(id))
    }

    /// Where each patch is, by its id. For whoever looks up a patch for each note of a
    /// song: [Bank::find] goes through the bank each time.
    pub(crate) fn places(&self) -> Places {
        let mut places = Places::of([].into_iter());
        for (place, id) in self.patches.iter().enumerate().filter_map(|(place, slot)| slot.id.as_deref().map(|id| (place, id))) {
            places.add(id, place);
        }
        places
    }

    /// Read a bank of either version: version 1 if the first character that is not
    /// whitespace is {, else version 0. The error is a file that cannot be read at all.
    pub fn parse(text: &str) -> Result<Bank, String> {
        if text.trim_start_matches([' ', '\t', '\n', '\r']).starts_with('{') {
            Bank::from_json(&json::parse(text).map_err(|e| e.to_string())?)
        } else {
            Bank::from_version0(text)
        }
    }

    /// Read a version 1 bank: "What a reader does" in the spec.
    pub fn from_json(value: &Value) -> Result<Bank, String> {
        if value.as_object().is_none() {
            return Err("not an object".to_string());
        }
        match value.get("sidpatch") {
            None => return Err("no sidpatch key: not a patch bank".to_string()),
            Some(version) if version.as_i64() != Some(1) => return Err(format!("sidpatch version {version} is not known")),
            Some(_) => {}
        }
        let list = value.get("patches").and_then(Value::as_array).ok_or("no list of patches")?;
        let mut bank = Bank::default();

        // A clock or a rate on the file that cannot be used takes with it the patches
        // that would have had it from the file.
        let mut no_clock = None;
        if let Some(clock) = value.get("clock") {
            match clock.as_str().and_then(Clock::named) {
                Some(clock) => bank.clock = clock,
                None => no_clock = Some(brief(format!("the file's clock {clock} is not known"))),
            }
        }
        let mut no_rate = None;
        match int_or(value, "rate", RATE.0, RATE.1) {
            Ok(rate) => bank.rate = rate.map(|rate| rate as u32),
            Err(e) => no_rate = Some(brief(format!("the file's {e}"))),
        }
        bank.remarks.extend(no_clock.iter().chain(&no_rate).cloned());

        // The rest are for people: a wrong one is as an absent one.
        let mut ignored = Vec::new();
        let mut text = |key: &str| match value.get(key) {
            None => None,
            Some(Value::String(text)) => Some(text.clone()),
            Some(other) => {
                ignored.push(format!("{key} is ignored: {other} is not a string"));
                None
            }
        };
        bank.notice = text("notice");
        bank.title = text("title");
        bank.author = text("author");
        bank.released = text("released");
        bank.tool = text("tool");
        let model = text("model");
        bank.model = match model.as_deref() {
            None => None,
            Some("6581") => Some(Model::Mos6581),
            Some("8580") => Some(Model::Mos8580),
            Some(other) => {
                ignored.push(format!("model is ignored: {other:?} is no chip this reader knows"));
                None
            }
        };
        for (key, low, high) in [("subsong", 1, 256), ("seconds", 0, 86400)] {
            match int_or(value, key, low, high) {
                Ok(number) if key == "subsong" => bank.subsong = number.map(|number| number as u16),
                Ok(number) => bank.seconds = number.map(|number| number as u32),
                Err(e) => ignored.push(format!("{e}: ignored")),
            }
        }
        bank.remarks.extend(ignored);

        let mut taken = Places::of([].into_iter());
        for (place, item) in list.iter().enumerate() {
            let short = |text: &&str| (1..=64).contains(&text.chars().count());
            let id = item.get("id").and_then(Value::as_str).filter(short).map(str::to_string);
            let name = item.get("name").and_then(Value::as_str).filter(short);
            let mut patch = if item.as_object().is_none() {
                Err("not an object".to_string())
            } else if id.is_none() {
                Err("id must be a string of 1 to 64 characters".to_string())
            } else if name.is_none() {
                Err("name must be a string of 1 to 64 characters".to_string())
            } else {
                Patch::from_json(item)
            };
            if let Ok(read) = &patch {
                if let (None, Some(why)) = (read.clock, &no_clock) {
                    patch = Err(why.clone());
                } else if let (None, true, Some(why)) = (read.rate, bank.clock_of(read) == bank.clock, &no_rate) {
                    patch = Err(why.clone());
                }
            }
            let known = id.as_deref().is_some_and(|id| taken.get(id).is_some());
            if let Some(id) = id.as_deref() {
                taken.add(id, place);
            }
            let label = format!("patch {} ({})", place + 1, id.as_deref().or(name).unwrap_or("no id"));
            if known {
                bank.remarks.push(format!("{label}: a patch before it has the same id, so no song can name this one"));
            }
            let name = match (&patch, name) {
                (Ok(_), Some(name)) => name.to_string(),
                (Ok(_), None) => "unreadable?".to_string(),
                (Err(why), name) => {
                    bank.remarks.push(format!("{label} plays as a placeholder: {why}"));
                    name.map_or("unreadable?".to_string(), |name| format!("{name}?"))
                }
            };
            bank.patches.push(Slot { id: id.filter(|_| !known), name, patch });
        }
        if !bank.patches.iter().any(|slot| slot.patch.is_ok()) {
            return Err(match bank.remarks.iter().find(|remark| remark.contains("placeholder")) {
                Some(first) => format!("not one patch that can be read; {first}"),
                None => "no patches".to_string(),
            });
        }
        Ok(bank)
    }

    /// Read a version 0 bank as version 1: every patch line converted, its place as its
    /// id, and the clock and rate the header comments of an exported bank name.
    pub fn from_version0(text: &str) -> Result<Bank, String> {
        let mut bank = Bank::default();
        for line in text.lines() {
            // The two comments the exporter writes for a tune not on a PAL frame.
            if let Some(rest) = line.strip_prefix("# the tune's player is called every ") {
                bank.rate = rest.split(' ').next().and_then(|cycles| cycles.parse().ok()).filter(|&rate: &u32| (RATE.0..=RATE.1).contains(&(rate as i64)));
            } else if line.starts_with(&format!("# clock {} Hz", Clock::Ntsc.hz())) {
                bank.clock = Clock::Ntsc;
            }
        }
        for (place, old) in v0::Patch::parse_file(text)?.iter().enumerate() {
            let patch = Patch::from_version0(old);
            if let Err(why) = &patch {
                bank.remarks.push(format!("patch {} ({}) plays as a placeholder: {why}", place + 1, old.name));
            }
            let name: String = old.name.chars().take(if patch.is_ok() { 64 } else { 63 }).collect();
            bank.patches.push(Slot { id: Some((place + 1).to_string()), name: if patch.is_ok() { name } else { format!("{name}?") }, patch });
        }
        if !bank.patches.iter().any(|slot| slot.patch.is_ok()) {
            return Err("no patches".to_string());
        }
        Ok(bank)
    }

    /// The bank as a version 1 file: a key a line, a patch a line. The error is a slot
    /// that cannot be written: a placeholder, or one with no id or no name.
    pub fn to_json(&self) -> Result<String, String> {
        let mut lines = vec!["  \"sidpatch\": 1".to_string()];
        let mut key = |key: &str, value: Option<Value>| lines.extend(value.map(|value| format!("  {}: {value}", json::quote(key))));
        key("clock", Some(self.clock).filter(|&clock| clock != Clock::Pal).map(|clock| clock.name().into()));
        key("rate", self.rate.map(n));
        key("model", self.model.map(|model| if model == Model::Mos6581 { "6581" } else { "8580" }.into()));
        for (name, text) in [("notice", &self.notice), ("title", &self.title), ("author", &self.author), ("released", &self.released)] {
            key(name, text.as_deref().map(Value::from));
        }
        key("subsong", self.subsong.map(n));
        key("seconds", self.seconds.map(n));
        key("tool", self.tool.as_deref().map(Value::from));
        let short = |text: &str| (1..=64).contains(&text.chars().count());
        let mut patches = Vec::new();
        for (place, slot) in self.patches.iter().enumerate() {
            let patch = slot.patch.as_ref().map_err(|why| format!("patch {} is a placeholder: {why}", place + 1))?;
            let id = slot.id.as_deref().filter(|id| short(id)).ok_or(format!("patch {} has no id of 1 to 64 characters", place + 1))?;
            if self.patches[..place].iter().any(|before| before.id.as_deref() == Some(id)) {
                return Err(format!("patch {} has the id of one before it", place + 1));
            }
            if !short(&slot.name) {
                return Err(format!("patch {} has no name of 1 to 64 characters", place + 1));
            }
            patches.push(format!("    {}", patch.to_json(id, &slot.name)));
        }
        if patches.is_empty() {
            return Err("a bank has at least one patch".to_string());
        }
        Ok(format!("{{\n{},\n  \"patches\": [\n{}\n  ]\n}}\n", lines.join(",\n"), patches.join(",\n")))
    }
}
