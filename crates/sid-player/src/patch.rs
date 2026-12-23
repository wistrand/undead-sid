//! Instructions as instruments: SID register programs as playable patches
//! ([research-sid-instruments.md](../../../agent_docs/research-sid-instruments.md)).
//!
//! A patch is what the analysis found every tune's instruments to be: an ADSR word, a
//! per-frame control(waveform) program, a pulse-width program, a pitch program, and
//! optional filter settings — a few dozen bytes. [PatchSynth] is the note-to-register
//! mapper: note-on/off in, one frame of register writes out per call, expanded exactly
//! the way the original players did it (frame-rate programs over the 3 hardware voices).
//! This is the phase-4 live-mode mapper's core, driven by extracted patches. A patch is
//! a closed-form function of (note, velocity): plain data.
//!
//! The .sidpatch text format, one patch per line:
//!
//!   patch <name> <adsr-hex4> <wave-prog> <pulse-spec> <pitch-spec> <filter-spec> [<cut-spec>]
//!
//!   wave-prog:   comma list of control bytes, `HH` or `HHxN` (N frames), played by
//!                the frame from the note-on, the last entry held. The gate is clear
//!                after the note-off. Before it, it is as written: an entry with the
//!                gate clear is one the tune played after its gate (a drum gated for
//!                one frame: `41,80x2,40`), and clears it while the note is held. A
//!                program with no gate bit anywhere is gated for as long as the note.
//!                With `@K` after the last entry the program goes back to entry K,
//!                counted from 0, when the last has had its frames: `41,81,41x5@1`
//!   pulse-spec:  `-` | `const:HHH` | `sweep:START:DELTA` | `wrap:START:DELTA`
//!                | `pwm:LO:HI:DELTA` (12-bit hex pw; DELTA decimal per frame, may be
//!                negative for sweep and wrap; a sweep stops at either end of the
//!                range, a wrap goes on from the other end)
//!   pitch-spec:  `steady` | `arp:o1,o2,..@F` (semitone offsets, F frames per step)
//!                | `drum:TOTAL:PERFRAME` (start TOTAL st above the note, fall
//!                PERFRAME st/frame) | `vib:DEPTH:PERIOD` (st, frames)
//!                | `tab:hold:S1,S2,..` | `tab:loop:S1,S2,..` | `tab:loop@K:S1,S2,..`
//!                | `tab:slide@D:S1,S2,..`
//!                (one step a frame from the note-on; a step is semitones from the
//!                note, decimals allowed, or `=HHHH`, a frequency register value used
//!                whatever the note; after the last step `hold` stays on it, `loop`
//!                starts over, `loop@K` goes back to step K, counted from 0, and
//!                `slide@D` adds D to the frequency register every frame, D a signed
//!                decimal, the same whatever the note, wrapping at either end;
//!                `slide@DxN` does so for N frames and then stays)
//!                | `swell:DELAY:LOW:HIGH:START:DEPTH:GROWTH:FRAMES` (a vibrato that
//!                grows: after DELAY frames at the note, its pitch is off by a count
//!                times a size. The count goes from LOW to HIGH and back by one a
//!                frame, from step START of that round at the note-on. The size is
//!                DEPTH cents of the note and GROWTH frequency register steps more for
//!                every frame since the note-on, up to FRAMES of them, 0 for no end)
//!   filter-spec: `-` | `MODE:FC:R` (MODE one of `lp`, `bp`, `hp`, or several joined
//!                by `+`, as `bp+hp`; 11-bit hex cutoff, resonance nibble)
//!   cut-spec:    `cut@F:HHHH`: F frames after the note-off the envelope registers
//!                are written with HHHH (`cut@0:0000` ends the sound at once)

use crate::bank;
use std::fmt::Write as _;

/// PAL frequency register for a MIDI note.
pub fn midi_to_reg(midi: u8) -> u16 {
    midi_to_reg_at(midi, sid_core::PAL_CLOCK_HZ)
}

/// The frequency register for a MIDI note on a chip clocked at `clock_hz`.
pub fn midi_to_reg_at(midi: u8, clock_hz: u32) -> u16 {
    let hz = 440.0 * ((midi as f32 - 69.0) / 12.0).exp2();
    (hz * 16_777_216.0 / clock_hz as f32).round().min(65_535.0) as u16
}

fn st_to_reg(base_reg: u16, st: f32) -> u16 {
    ((base_reg as f32) * (st / 12.0).exp2().min(16.0)).min(65_535.0) as u16
}

#[derive(Clone, Debug, PartialEq)]
pub enum PulseProg {
    None,
    Const(u16),
    Sweep { start: u16, delta: i16 },
    /// As a sweep, but past either end of the 12-bit range it goes on from the other: a
    /// player that adds to the register and never looks at it.
    Wrap { start: u16, delta: i16 },
    Pwm { lo: u16, hi: u16, delta: i16 },
}

/// One frame of a pitch table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PitchStep {
    /// Cents from the note.
    Rel(i16),
    /// A frequency register value, the same whatever note is played: the fixed-pitch
    /// noise frame of a drum, the click at the start of a bass.
    Abs(u16),
}

/// What a pitch table does after its last step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableEnd {
    /// Stays on the last step: a drum, a slide that arrives.
    Hold,
    /// Goes back to this step, counted from 0: an arpeggio (0), or a vibrato after a
    /// start that is played once.
    Loop(usize),
    /// Adds `step` to the frequency register every frame, from the last step's value,
    /// wrapping: the glide of a player that counts the register up or down. It is the
    /// same amount whatever the note, as it was in the tune. After `frames` frames it
    /// stays where it is; 0 slides for as long as the note is held.
    Slide { step: i16, frames: u16 },
}

/// The step of a table of `len` steps that sounds `age` frames into a note.
fn table_index(len: usize, end: TableEnd, age: usize) -> usize {
    match end {
        _ if age < len => age,
        TableEnd::Loop(from) if from < len => from + (age - len) % (len - from),
        _ => len.saturating_sub(1),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum PitchProg {
    Steady,
    /// What the voice's pitch does frame by frame from the note-on, as the tune did it.
    /// What the extractor writes for every pitch movement; the three variants below are
    /// read and played for files written before it.
    Table { steps: Vec<PitchStep>, end: TableEnd },
    Arp { offsets: Vec<i8>, frames_per_step: u8 },
    Drum { total_st: f32, per_frame_st: f32 },
    Vib { depth_st: f32, period_frames: f32 },
    /// A vibrato that grows, which no table can hold.
    Swell(Swell),
}

/// A vibrato that gets wider for as long as the note is held: a count that goes up and
/// down by one a frame, times a size that grows (Mega Apocalypse).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Swell {
    /// Frames at the note's own pitch first. Count and size run meanwhile.
    pub delay: u8,
    /// The ends of the count.
    pub low: i8,
    pub high: i8,
    /// Where in its round, which starts at `low`, the count is at the note-on.
    pub start: u8,
    /// The size at the note-on, in cents of the note.
    pub depth: i16,
    /// What it grows by a frame, in 1/16 of a frequency register step: the same amount
    /// whatever the note, as the players that do this add it to the register.
    pub growth: i16,
    /// It grows for so many frames; 0, for as long as the note lasts.
    pub frames: u8,
}

impl Swell {
    /// Frames the count takes to go round.
    pub fn period(&self) -> usize {
        2 * (self.high as i32 - self.low as i32).max(1) as usize
    }

    /// The count `age` frames into a note; 0 during the delay.
    pub fn count_at(&self, age: usize) -> i32 {
        let period = self.period();
        let at = (self.start as usize + age % period) % period;
        match at.min(period - at) {
            _ if age < self.delay as usize => 0,
            up => self.low as i32 + up as i32,
        }
    }

    /// How much of its growth the size has `age` frames into a note, in register steps.
    pub fn grown_at(&self, age: usize) -> i32 {
        let age = if self.frames == 0 { age.min(1 << 16) } else { age.min(self.frames as usize) };
        (self.growth as i64 * age as i64 / 16) as i32
    }

    /// The frequency register `age` frames into a note at `base`.
    pub fn register(&self, base: u16, age: usize) -> u16 {
        let size = st_to_reg(base, self.depth as f32 / 100.0) as i64 - base as i64 + self.grown_at(age) as i64;
        (base as i64 + self.count_at(age) as i64 * size).clamp(0, 0xFFFF) as u16
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct FilterProg {
    pub mode: u8, // $18 mode bits (0x10 LP / 0x20 BP / 0x40 HP), one or several
    pub fc: u16,  // 11-bit cutoff
    pub res: u8,  // resonance nibble
}

#[derive(Clone, Debug, PartialEq)]
pub struct Patch {
    pub name: String,
    pub adsr: u16,
    /// (control byte, frames); the last entry sustains, unless [Patch::wave_loop].
    pub wave: Vec<(u8, u8)>,
    /// The entry of `wave` the program goes back to after the last one's frames, counted
    /// from 0: a drum under a bass that is struck again every few frames.
    pub wave_loop: Option<u8>,
    pub pulse: PulseProg,
    pub pitch: PitchProg,
    pub filter: Option<FilterProg>,
    /// What ends the note's sound: this many frames after the note-off, the envelope
    /// registers are written with this value (attack and decay in the high byte,
    /// sustain and release in the low). Hubbard's players end a note by writing zero:
    /// the release the note started with would ring for seconds.
    pub cut: Option<(u8, u16)>,
}

impl Patch {
    pub fn parse_line(line: &str) -> Result<Option<Patch>, String> {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            return Ok(None);
        }
        let mut t = line.split_whitespace();
        if t.next() != Some("patch") {
            return Err(format!("expected `patch ...`: {line}"));
        }
        let name = t.next().ok_or("missing name")?.to_string();
        let adsr = u16::from_str_radix(t.next().ok_or("missing adsr")?, 16).map_err(|e| format!("adsr: {e}"))?;
        let (wave, wave_loop) = parse_wave(t.next().ok_or("missing wave program")?)?;
        let pulse = parse_pulse(t.next().ok_or("missing pulse spec")?)?;
        let pitch = parse_pitch(t.next().ok_or("missing pitch spec")?)?;
        let filter = parse_filter(t.next().unwrap_or("-"))?;
        let cut = match t.next() {
            None => None,
            Some(spec) => {
                let (frames, value) = spec.strip_prefix("cut@").and_then(|rest| rest.split_once(':')).ok_or("expected cut@FRAMES:HHHH")?;
                Some((frames.parse().map_err(|e| format!("cut frames: {e}"))?, u16::from_str_radix(value, 16).map_err(|e| format!("cut value: {e}"))?))
            }
        };
        Ok(Some(Patch { name, adsr, wave, wave_loop, pulse, pitch, filter, cut }))
    }

    pub fn parse_file(text: &str) -> Result<Vec<Patch>, String> {
        let mut out = Vec::new();
        for (i, line) in text.lines().enumerate() {
            match Patch::parse_line(line) {
                Ok(Some(p)) => out.push(p),
                Ok(None) => {}
                Err(e) => return Err(format!("line {}: {e}", i + 1)),
            }
        }
        Ok(out)
    }

    pub fn to_line(&self) -> String {
        let mut s = format!("patch {} {:04X} ", self.name, self.adsr);
        for (i, (c, n)) in self.wave.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            if *n > 1 {
                let _ = write!(s, "{c:02X}x{n}");
            } else {
                let _ = write!(s, "{c:02X}");
            }
        }
        if let Some(from) = self.wave_loop {
            let _ = write!(s, "@{from}");
        }
        match &self.pulse {
            PulseProg::None => s.push_str(" -"),
            PulseProg::Const(v) => {
                let _ = write!(s, " const:{v:03X}");
            }
            PulseProg::Sweep { start, delta } => {
                let _ = write!(s, " sweep:{start:03X}:{delta}");
            }
            PulseProg::Wrap { start, delta } => {
                let _ = write!(s, " wrap:{start:03X}:{delta}");
            }
            PulseProg::Pwm { lo, hi, delta } => {
                let _ = write!(s, " pwm:{lo:03X}:{hi:03X}:{delta}");
            }
        }
        match &self.pitch {
            PitchProg::Steady => s.push_str(" steady"),
            PitchProg::Table { steps, end } => {
                let text: Vec<String> = steps
                    .iter()
                    .map(|step| match *step {
                        PitchStep::Abs(register) => format!("={register:04X}"),
                        PitchStep::Rel(cents) if cents % 100 == 0 => (cents / 100).to_string(),
                        PitchStep::Rel(cents) => format!("{}{}.{:02}", if cents < 0 { "-" } else { "" }, cents.unsigned_abs() / 100, cents.unsigned_abs() % 100),
                    })
                    .collect();
                let mode = match *end {
                    TableEnd::Hold => "hold".to_string(),
                    TableEnd::Loop(0) => "loop".to_string(),
                    TableEnd::Loop(from) => format!("loop@{from}"),
                    TableEnd::Slide { step, frames: 0 } => format!("slide@{step}"),
                    TableEnd::Slide { step, frames } => format!("slide@{step}x{frames}"),
                };
                let _ = write!(s, " tab:{mode}:{}", text.join(","));
            }
            PitchProg::Arp { offsets, frames_per_step } => {
                let o: Vec<String> = offsets.iter().map(|x| x.to_string()).collect();
                let _ = write!(s, " arp:{}@{frames_per_step}", o.join(","));
            }
            PitchProg::Drum { total_st, per_frame_st } => {
                let _ = write!(s, " drum:{total_st:.0}:{per_frame_st:.1}");
            }
            PitchProg::Vib { depth_st, period_frames } => {
                let _ = write!(s, " vib:{depth_st:.2}:{period_frames:.0}");
            }
            PitchProg::Swell(Swell { delay, low, high, start, depth, growth, frames }) => {
                let _ = write!(s, " swell:{delay}:{low}:{high}:{start}:{depth}:{}:{frames}", *growth as f64 / 16.0);
            }
        }
        match &self.filter {
            None => s.push_str(" -"),
            Some(f) => {
                let names: Vec<&str> = [(0x10, "lp"), (0x20, "bp"), (0x40, "hp")].into_iter().filter(|(bit, _)| f.mode & bit != 0).map(|(_, name)| name).collect();
                let m = if names.is_empty() { "lp".to_string() } else { names.join("+") };
                let _ = write!(s, " {m}:{:03X}:{:X}", f.fc, f.res);
            }
        }
        if let Some((frames, value)) = self.cut {
            let _ = write!(s, " cut@{frames}:{value:04X}");
        }
        s
    }
}

fn parse_wave(s: &str) -> Result<(Vec<(u8, u8)>, Option<u8>), String> {
    let (s, from) = match s.split_once('@') {
        Some((entries, from)) => (entries, Some(from.parse::<u8>().map_err(|e| format!("wave loop: {e}"))?)),
        None => (s, None),
    };
    let mut out = Vec::new();
    for part in s.split(',') {
        let (hex, n) = match part.split_once('x') {
            Some((h, n)) => (h, n.parse::<u8>().map_err(|e| format!("wave repeat: {e}"))?),
            None => (part, 1),
        };
        out.push((u8::from_str_radix(hex, 16).map_err(|e| format!("wave byte: {e}"))?, n.max(1)));
    }
    if out.is_empty() {
        return Err("empty wave program".into());
    }
    if from.is_some_and(|from| from as usize >= out.len()) {
        return Err(format!("wave loop: the program has {} entries, counted from 0", out.len()));
    }
    Ok((out, from))
}

fn parse_pulse(s: &str) -> Result<PulseProg, String> {
    if s == "-" {
        return Ok(PulseProg::None);
    }
    let parts: Vec<&str> = s.split(':').collect();
    let hex = |x: &str| u16::from_str_radix(x, 16).map_err(|e| format!("pulse: {e}"));
    match parts[0] {
        "const" if parts.len() == 2 => Ok(PulseProg::Const(hex(parts[1])? & 0xFFF)),
        "sweep" if parts.len() == 3 => Ok(PulseProg::Sweep { start: hex(parts[1])? & 0xFFF, delta: parts[2].parse().map_err(|e| format!("pulse delta: {e}"))? }),
        "wrap" if parts.len() == 3 => Ok(PulseProg::Wrap { start: hex(parts[1])? & 0xFFF, delta: parts[2].parse().map_err(|e| format!("pulse delta: {e}"))? }),
        "pwm" if parts.len() == 4 => Ok(PulseProg::Pwm {
            lo: hex(parts[1])? & 0xFFF,
            hi: hex(parts[2])? & 0xFFF,
            delta: parts[3].parse().map_err(|e| format!("pwm delta: {e}"))?,
        }),
        _ => Err(format!("bad pulse spec: {s}")),
    }
}

fn parse_pitch(s: &str) -> Result<PitchProg, String> {
    if s == "steady" {
        return Ok(PitchProg::Steady);
    }
    let (kind, rest) = s.split_once(':').ok_or(format!("bad pitch spec: {s}"))?;
    match kind {
        "tab" => {
            let (mode, list) = rest.split_once(':').ok_or("tab needs loop: or hold:")?;
            let end = match (mode, mode.strip_prefix("loop@"), mode.strip_prefix("slide@")) {
                ("hold", _, _) => TableEnd::Hold,
                ("loop", _, _) => TableEnd::Loop(0),
                (_, Some(from), _) => TableEnd::Loop(from.parse().map_err(|e| format!("tab loop: {e}"))?),
                (_, _, Some(slide)) => {
                    let (step, frames) = slide.split_once('x').unwrap_or((slide, "0"));
                    TableEnd::Slide { step: step.parse().map_err(|e| format!("tab slide: {e}"))?, frames: frames.parse().map_err(|e| format!("tab slide frames: {e}"))? }
                }
                _ => return Err(format!("tab: `{mode}` is none of hold, loop, loop@K, slide@D, slide@DxN")),
            };
            let mut steps = Vec::new();
            for part in list.split(',') {
                steps.push(match part.strip_prefix('=') {
                    Some(hex) => PitchStep::Abs(u16::from_str_radix(hex, 16).map_err(|e| format!("tab register: {e}"))?),
                    None => {
                        let semitones: f64 = part.parse().map_err(|e| format!("tab step: {e}"))?;
                        if !(-320.0..=320.0).contains(&semitones) {
                            return Err(format!("tab step {part} is out of range"));
                        }
                        PitchStep::Rel((semitones * 100.0).round() as i16)
                    }
                });
            }
            if let TableEnd::Loop(from) = end {
                if from >= steps.len() {
                    return Err(format!("tab: loop@{from} is past the last of {} steps", steps.len()));
                }
            }
            Ok(PitchProg::Table { steps, end })
        }
        "arp" => {
            let (offs, step) = rest.split_once('@').ok_or("arp needs @frames")?;
            let offsets = offs.split(',').map(|x| x.parse()).collect::<Result<Vec<i8>, _>>().map_err(|e| format!("arp: {e}"))?;
            Ok(PitchProg::Arp { offsets, frames_per_step: step.parse().map_err(|e| format!("arp step: {e}"))? })
        }
        "drum" => {
            let (a, b) = rest.split_once(':').ok_or("drum needs total:perframe")?;
            Ok(PitchProg::Drum { total_st: a.parse().map_err(|e| format!("drum: {e}"))?, per_frame_st: b.parse().map_err(|e| format!("drum: {e}"))? })
        }
        "vib" => {
            let (a, b) = rest.split_once(':').ok_or("vib needs depth:period")?;
            Ok(PitchProg::Vib { depth_st: a.parse().map_err(|e| format!("vib: {e}"))?, period_frames: b.parse().map_err(|e| format!("vib: {e}"))? })
        }
        "swell" => {
            let parts: Vec<&str> = rest.split(':').collect();
            let &[delay, low, high, start, depth, growth, frames] = &parts[..] else {
                return Err("swell needs DELAY:LOW:HIGH:START:DEPTH:GROWTH:FRAMES".into());
            };
            let bad = |e: &dyn std::fmt::Display| format!("swell: {e}");
            let growth: f64 = growth.parse().map_err(|e| bad(&e))?;
            if !(-2047.0..=2047.0).contains(&growth) {
                return Err(format!("swell growth {growth} is out of range"));
            }
            let swell = Swell {
                delay: delay.parse().map_err(|e| bad(&e))?,
                low: low.parse().map_err(|e| bad(&e))?,
                high: high.parse().map_err(|e| bad(&e))?,
                start: start.parse().map_err(|e| bad(&e))?,
                depth: depth.parse().map_err(|e| bad(&e))?,
                growth: (growth * 16.0).round() as i16,
                frames: frames.parse().map_err(|e| bad(&e))?,
            };
            if swell.low >= swell.high {
                return Err(format!("swell: {low} is not below {high}"));
            }
            Ok(PitchProg::Swell(swell))
        }
        _ => Err(format!("bad pitch spec: {s}")),
    }
}

fn parse_filter(s: &str) -> Result<Option<FilterProg>, String> {
    if s == "-" {
        return Ok(None);
    }
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() != 3 {
        return Err(format!("bad filter spec: {s}"));
    }
    let mut mode = 0;
    for name in parts[0].split('+') {
        mode |= match name {
            "lp" => 0x10,
            "bp" => 0x20,
            "hp" => 0x40,
            other => return Err(format!("bad filter mode: {other}")),
        };
    }
    Ok(Some(FilterProg {
        mode,
        fc: u16::from_str_radix(parts[1], 16).map_err(|e| format!("filter fc: {e}"))? & 0x7FF,
        res: u8::from_str_radix(parts[2], 16).map_err(|e| format!("filter res: {e}"))? & 0x0F,
    }))
}

impl PitchProg {
    /// The step played `age` frames into a note. None once a slide or a swell has begun,
    /// and for the older programs.
    pub fn step_at(&self, age: usize) -> Option<PitchStep> {
        match self {
            PitchProg::Steady => Some(PitchStep::Rel(0)),
            PitchProg::Table { steps, end: TableEnd::Slide { .. } } => steps.get(age).copied(),
            PitchProg::Table { steps, end } => steps.get(table_index(steps.len(), *end, age)).copied(),
            PitchProg::Swell(swell) => (age < swell.delay as usize).then_some(PitchStep::Rel(0)),
            _ => None,
        }
    }

    /// How many cents the program's step is off the note `age` frames into it; 0 where
    /// it plays a fixed pitch, and for the older programs. What a slide has added is not
    /// counted: a note tied on after one starts from the step ([PatchSynth::retune_voice]).
    pub fn cents_at(&self, age: usize) -> i32 {
        match self {
            PitchProg::Table { steps, end } => match steps.get(table_index(steps.len(), *end, age)) {
                Some(PitchStep::Rel(cents)) => *cents as i32,
                _ => 0,
            },
            _ => 0,
        }
    }
}

// ---- the synth --------------------------------------------------------------

const RELEASE_FRAMES: u32 = 150; // voice considered free this long after gate-off (3 s)

#[derive(Clone)]
struct Slot {
    midi: Option<u8>,
    patch: usize,
    pitch_patch: usize,  // the patch the pitch program is taken from: `patch`, or a tied note's
    pitch_from: u32,     // the frame that program started at
    frame: u32,          // frames since note-on
    wave_pos: usize,     // index into the wave program
    wave_left: u8,       // frames left on the current program entry
    pw: f32,
    pw_dir: f32,
    released: bool,
    frames_since_off: u32,
    age: u64, // note-on order, for oldest-steal
    // live expression (phase 4: per-note bend and pressure into the running programs)
    bend_st: f32,          // per-note pitch bend, semitones
    pressure: f32,         // per-note pressure 0..1 (PW or cutoff by patch policy)
    pedal_hold: bool,      // note-off arrived while the pedal was down
    slide_over: bool,      // a note was tied on during the table's slide: it has ended
    chord: usize,          // which of the patch's chords the pitch program in play is
    last_freq: Option<u16>, // last emitted register values (emit-on-change)
    last_pw: Option<u16>,
}

impl Slot {
    fn idle() -> Self {
        Slot {
            midi: None,
            patch: 0,
            pitch_patch: 0,
            pitch_from: 0,
            frame: 0,
            wave_pos: 0,
            wave_left: 0,
            pw: 0.0,
            pw_dir: 1.0,
            released: true,
            frames_since_off: RELEASE_FRAMES,
            age: 0,
            bend_st: 0.0,
            pressure: 0.0,
            pedal_hold: false,
            slide_over: false,
            chord: 0,
            last_freq: None,
            last_pw: None,
        }
    }
    fn free(&self) -> bool {
        self.midi.is_none() || (self.released && self.frames_since_off >= RELEASE_FRAMES)
    }
}

/// Expands live note events into per-frame SID register writes over the 3 hardware
/// voices (round-robin with oldest-steal), the way the original players did.
///
/// SHARED CHIP ([PatchSynth::with_voices]): allocation is restricted to the voices this
/// synth OWNS, and the shared `$17` register is composed with the routing bits last
/// OBSERVED from the other writers ([PatchSynth::observe_filter]) so one player's filter routing
/// does not clobber another's -- the whole-byte-write merge rule for the one register
/// bank the room genuinely shares. Resonance/mode/cutoff stay last-write-wins (shared
/// knobs; musically a shared wah, not a correctness issue).
pub struct PatchSynth {
    patches: Vec<Patch>,
    /// What is played: every patch as version 1 of the format has it.
    progs: Vec<bank::Patch>,
    /// The clock each one's values are for. None: the chip's, whatever it is set to.
    clocks: Vec<Option<bank::Clock>>,
    /// The voice whose note moves the cutoff: the last started with a filter of its own.
    filter_owner: Option<usize>,
    /// The chord the next note started or tied on plays ([PatchSynth::set_chord]).
    next_chord: usize,
    slots: [Slot; 3],
    allowed: [bool; 3], // voices this synth may allocate (all true solo; the OWNED subset in a jam)
    foreign_routing: u8, // $17 routing bits last observed from other writers, masked to non-owned voices
    res_filt: u8, // shared $17 state (routing bits + resonance nibble)
    mode_vol: u8, // shared $18 state (filter mode + volume F)
    counter: u64,
    pedal: bool,
    last_fc: Option<u16>, // last emitted cutoff (the filter is shared; last writer wins)
    pending: Vec<(u8, u8)>, // register writes queued for the next frame() call
    clock_hz: u32, // the chip clock the notes' registers are for (PAL unless set)
}

impl PatchSynth {
    pub fn new(patches: Vec<Patch>) -> Self {
        Self::with_voices(patches, &[0, 1, 2])
    }

    /// A synth restricted to `voices` (a jam player's owned subset). With an empty subset
    /// every note-on is a no-op (a listener).
    pub fn with_voices(mut patches: Vec<Patch>, voices: &[u8]) -> Self {
        // Parsed and extracted patches always have a waveform; one built by hand may not,
        // and is then silent.
        for patch in patches.iter_mut().filter(|patch| patch.wave.is_empty()) {
            patch.wave.push((0, 1));
        }
        // A program too long for a version 1 table plays as the placeholder does.
        let progs: Vec<bank::Patch> = patches.iter().map(|patch| bank::Patch::from_version0(patch).unwrap_or_else(|_| bank::Patch::placeholder())).collect();
        let clocks = vec![None; progs.len()];
        Self::with_programs(patches, progs, clocks, voices)
    }

    /// A synth that plays `played`, one for each of `patches`, on the chip's clock: a
    /// song's instruments ([crate::song::Song::played]), which hold more than its
    /// patches do. Where the two differ in number the patches are converted.
    pub fn with_played(patches: Vec<Patch>, played: Vec<bank::Patch>) -> Self {
        if played.len() != patches.len() {
            return Self::new(patches);
        }
        let clocks = vec![None; played.len()];
        Self::with_programs(patches, played, clocks, &[0, 1, 2])
    }

    /// A synth for the patches of a version 1 bank, in the bank's order; a slot that
    /// could not be read plays as the placeholder. Each patch is played in the terms of
    /// its own clock and its register values converted for the chip's
    /// ([PatchSynth::set_clock]). [PatchSynth::patches] is empty for such a synth.
    pub fn from_bank(bank: &bank::Bank) -> Self {
        let progs: Vec<bank::Patch> = bank.patches.iter().map(bank::Slot::played).collect();
        let clocks = progs.iter().map(|patch| Some(bank.clock_of(patch))).collect();
        Self::with_programs(Vec::new(), progs, clocks, &[0, 1, 2])
    }

    fn with_programs(patches: Vec<Patch>, mut progs: Vec<bank::Patch>, clocks: Vec<Option<bank::Clock>>, voices: &[u8]) -> Self {
        for patch in progs.iter_mut().filter(|patch| patch.wave.is_empty()) {
            patch.wave.push(bank::WaveStep { control: 0, frames: 1 });
        }
        let mut allowed = [false; 3];
        for &v in voices {
            if let Some(a) = allowed.get_mut(v as usize) {
                *a = true;
            }
        }
        PatchSynth {
            patches,
            progs,
            clocks,
            filter_owner: None,
            next_chord: 0,
            slots: [Slot::idle(), Slot::idle(), Slot::idle()],
            allowed,
            foreign_routing: 0,
            res_filt: 0,
            mode_vol: 0x0F,
            counter: 0,
            pedal: false,
            last_fc: None,
            pending: vec![(0x18, 0x0F)], // master volume on
            clock_hz: sid_core::PAL_CLOCK_HZ,
        }
    }

    /// Play on a chip clocked at `clock_hz`: a note's register is then the one for that
    /// clock ([midi_to_reg_at]). What a patch holds as register values (a fixed pitch, a
    /// slide's step) is used as written, so it must come from a tune of the same clock.
    pub fn set_clock(&mut self, clock_hz: u32) {
        self.clock_hz = clock_hz.max(1);
    }

    pub fn patches(&self) -> &[Patch] {
        &self.patches
    }

    /// Which of its patch's chords the next note plays (a pitch of kind "chords" in
    /// version 1 of the format), counted from 0: the next note-on, or the next note
    /// tied on with a pitch program of its own. Every note after that plays the first
    /// again unless this is called for it.
    pub fn set_chord(&mut self, chord: usize) {
        self.next_chord = chord;
    }

    /// The filter as the song has it: cutoff, resonance and the mode bits of $D418.
    /// No note's filter program moves the cutoff after this, until a note with one
    /// starts. The routing bits are the notes'.
    pub fn set_filter(&mut self, cutoff: u16, resonance: u8, modes: u8) {
        self.filter_owner = None;
        self.res_filt = (resonance & 0x0F) << 4 | (self.res_filt & 0x0F);
        self.mode_vol = (self.mode_vol & 0x8F) | (modes & 0x70);
        let fc = cutoff & 0x07FF;
        self.pending.push((0x15, (fc & 7) as u8));
        self.pending.push((0x16, (fc >> 3) as u8));
        self.pending.push((0x17, self.filt_byte()));
        self.pending.push((0x18, self.mode_vol));
        self.last_fc = Some(fc);
    }

    /// Record another writer's `$17` write to the same chip: remember their routing
    /// bits for the voices this synth does NOT own, so the next own `$17` emission
    /// carries them instead of silencing the other writer's filter routing. Their res nibble
    /// is not adopted (symmetric last-write-wins on the shared knob).
    pub fn observe_filter(&mut self, val: u8) {
        let own_mask: u8 = (0..3).filter(|&v| self.allowed[v]).map(|v| 1u8 << v).sum();
        self.foreign_routing = val & 0x0F & !own_mask;
    }

    /// The composed `$17` byte: own res nibble + own voices' routing + the others' last
    /// observed routing.
    fn filt_byte(&self) -> u8 {
        self.res_filt | self.foreign_routing
    }

    /// Trigger `midi` with patch `patch` on a free (else oldest) OWNED voice.
    pub fn note_on(&mut self, midi: u8, patch: usize) {
        if self.progs.is_empty() {
            return;
        }
        let patch = patch.min(self.progs.len() - 1);
        let owned: Vec<usize> = (0..3).filter(|&i| self.allowed[i]).collect();
        let Some(v) = owned.iter().copied().find(|&i| self.slots[i].free()).or_else(|| owned.iter().copied().min_by_key(|&i| self.slots[i].age)) else {
            return; // no owned voices: a listener
        };
        self.start(v, midi, patch);
    }

    /// Trigger `midi` with patch `patch` on voice `voice` (0 to 2), whatever it was
    /// playing, `bend_st` semitones off the note. For replaying a tune's own notes on the
    /// voices the tune used ([crate::recon]); a live player uses [PatchSynth::note_on].
    pub fn note_on_voice(&mut self, voice: u8, midi: u8, patch: usize, bend_st: f32) {
        if self.progs.is_empty() || voice > 2 {
            return;
        }
        let patch = patch.min(self.progs.len() - 1);
        self.start(voice as usize, midi, patch);
        self.slots[voice as usize].bend_st = bend_st;
        if bend_st != 0.0 {
            // The note-on wrote the unbent pitch: replace it before the gate write.
            let f = self.pitch_reg(voice as usize);
            let b = voice * 7;
            let gate = self.pending.pop();
            self.pending.push((b, f as u8));
            self.pending.push((b + 1, (f >> 8) as u8));
            self.pending.extend(gate);
            self.slots[voice as usize].last_freq = Some(f);
        }
    }

    /// Move the note voice `voice` holds to `midi`, `bend_st` semitones off it, without
    /// a new gate: envelope, waveform, pulse and pitch programs run on. A note tied to
    /// the one before it ([crate::song::SongNote::tied]). A slide the pitch table has
    /// ended in stops, and what it had added is dropped: the new note is at its pitch,
    /// under the table's last step. Nothing if the voice holds no note or has released it.
    pub fn retune_voice(&mut self, voice: u8, midi: u8, bend_st: f32) {
        let v = voice as usize;
        if v < 3 && self.slots[v].midi.is_some() && !self.slots[v].released {
            let age = self.slots[v].frame.saturating_sub(self.slots[v].pitch_from) as usize;
            let table = self.progs[self.slots[v].pitch_patch].pitch.as_ref().and_then(|pitch| pitch.table(self.slots[v].chord));
            let sliding = matches!(table, Some((steps, bank::PitchEnd::Slide { .. })) if age >= steps.len());
            let slot = &mut self.slots[v];
            slot.slide_over |= sliding;
            slot.midi = Some(midi);
            slot.bend_st = bend_st;
        }
    }

    /// A note tied on with a pitch movement of its own ([crate::song::SongNote::restarts]):
    /// as [PatchSynth::retune_voice], but the pitch program is `patch`'s from its start.
    /// Envelope, waveform and pulse still run on as they were.
    pub fn tie_voice(&mut self, voice: u8, midi: u8, patch: usize, bend_st: f32) {
        let v = voice as usize;
        if v > 2 || self.slots[v].midi.is_none() || self.slots[v].released {
            return;
        }
        let patch = patch.min(self.progs.len() - 1);
        self.retune_voice(voice, midi, bend_st);
        let slot = &mut self.slots[v];
        (slot.pitch_patch, slot.pitch_from, slot.slide_over) = (patch, slot.frame, false);
        slot.chord = std::mem::take(&mut self.next_chord);
    }

    /// Release voice `voice` if it holds a note. The sustain pedal does not apply.
    pub fn note_off_voice(&mut self, voice: u8) {
        let v = voice as usize;
        if v < 3 && self.slots[v].midi.is_some() && !self.slots[v].released {
            self.release_slot(v);
        }
    }

    /// The chip's clock as the format names it.
    fn chip(&self) -> bank::Clock {
        if self.clock_hz == sid_core::NTSC_CLOCK_HZ {
            bank::Clock::Ntsc
        } else {
            bank::Clock::Pal
        }
    }

    /// A frequency register value of a patch's clock as the chip's needs it ("Another
    /// clock" in docs/sidpatch.md).
    fn on_chip(&self, value: u16, clock: bank::Clock) -> u16 {
        let chip = self.chip();
        if clock == chip {
            return value;
        }
        let (from, to) = (clock.hz() as u64, chip.hz() as u64);
        ((value as u64 * from + to / 2) / to).min(0xFFFF) as u16
    }

    /// Call 0 of a note, as "Call 0, the note-on" in docs/sidpatch.md orders it.
    fn start(&mut self, v: usize, midi: u8, patch: usize) {
        self.counter += 1;
        let p = self.progs[patch].clone();
        let pw = match p.pulse {
            None => 0x800,
            Some(bank::Pulse::Fixed(width)) => width,
            Some(bank::Pulse::Sweep { start, .. } | bank::Pulse::Wrap { start, .. }) => start,
            Some(bank::Pulse::Swing { low, start, .. }) => start.unwrap_or(low),
        };
        let chord = std::mem::take(&mut self.next_chord);
        self.slots[v] = Slot {
            midi: Some(midi),
            patch,
            pitch_patch: patch,
            pitch_from: 0,
            frame: 0,
            wave_pos: 0,
            wave_left: p.wave[0].frames,
            pw: pw as f32,
            pw_dir: 1.0,
            released: false,
            frames_since_off: 0,
            age: self.counter,
            bend_st: 0.0,
            pressure: 0.0,
            pedal_hold: false,
            slide_over: false,
            chord,
            last_freq: None,
            last_pw: Some(pw),
        };
        let b = v as u8 * 7;
        // note-on writes: ADSR, pulse width, frequency, filter, then control (gate last).
        let adsr = p.envelope.start.word();
        self.pending.push((b + 5, (adsr >> 8) as u8));
        self.pending.push((b + 6, adsr as u8));
        self.pending.push((b + 2, pw as u8));
        self.pending.push((b + 3, (pw >> 8) as u8));
        let f0 = self.pitch_reg(v);
        self.pending.push((b, f0 as u8));
        self.pending.push((b + 1, (f0 >> 8) as u8));
        self.slots[v].last_freq = Some(f0);
        // Of the registers the voices share, the patch's own bits: its routing bit, and
        // with a filter of its own the resonance, the modes and the cutoff. The volume
        // stays as this synth set it.
        match p.filter.as_ref().and_then(|filter| filter.tone().map(|tone| (tone, filter.cutoff_at(0).unwrap_or(0)))) {
            Some((tone, fc)) => {
                self.res_filt = (tone.resonance << 4) | ((self.res_filt | (1 << v)) & 0x0F);
                self.mode_vol = (self.mode_vol & 0x8F) | (tone.modes & 0x70);
                self.pending.push((0x15, (fc & 7) as u8));
                self.pending.push((0x16, (fc >> 3) as u8));
                self.last_fc = Some(fc);
                self.filter_owner = Some(v);
            }
            None => {
                // Routed and no more, or not routed: this voice goes direct.
                if p.filter.is_some() {
                    self.res_filt |= 1 << v;
                } else {
                    self.res_filt &= !(1 << v);
                }
                if self.filter_owner == Some(v) {
                    self.filter_owner = None;
                }
            }
        }
        self.pending.push((0x17, self.filt_byte()));
        self.pending.push((0x18, self.mode_vol));
        // The modulator: the voice before this one, if this synth owns it and it holds
        // no note, is silenced and set to the modulator's pitch.
        let before = (v + 2) % 3;
        if let (Some(modulator), true, true) = (p.modulator, self.allowed[before], self.slots[before].midi.is_none() || self.slots[before].released) {
            self.slots[before] = Slot::idle();
            if self.filter_owner == Some(before) {
                self.filter_owner = None;
            }
            let clock = self.clocks[patch].unwrap_or(self.chip());
            let pitch = match modulator {
                bank::Modulator::Interval(cents) => bank::register(clock, 100 * midi as i32 + cents as i32),
                bank::Modulator::Register(value) => value,
            };
            let pitch = self.on_chip(pitch, clock);
            let m = before as u8 * 7;
            self.pending.push((m + 4, 0));
            self.pending.push((m, pitch as u8));
            self.pending.push((m + 1, (pitch >> 8) as u8));
        }
        self.pending.push((b + 4, p.wave[0].control)); // control, as step 0 has it
    }

    /// Release the (newest) voice holding `midi`; the sustain pedal holds it instead.
    pub fn note_off(&mut self, midi: u8) {
        if let Some(v) = (0..3).filter(|&i| self.slots[i].midi == Some(midi) && !self.slots[i].released && !self.slots[i].pedal_hold).max_by_key(|&i| self.slots[i].age) {
            if self.pedal {
                self.slots[v].pedal_hold = true;
            } else {
                self.release_slot(v);
            }
        }
    }

    fn release_slot(&mut self, v: usize) {
        self.slots[v].released = true;
        self.slots[v].pedal_hold = false;
        if let Some(cut) = self.progs[self.slots[v].patch].cut.filter(|cut| cut.after == 0) {
            self.pending.push((v as u8 * 7 + 5, (cut.envelope.word() >> 8) as u8));
            self.pending.push((v as u8 * 7 + 6, cut.envelope.word() as u8));
        }
        let ctrl = self.current_ctrl(v) & !0x01;
        self.pending.push((v as u8 * 7 + 4, ctrl));
    }

    /// Sustain pedal: down holds gate on released notes; up releases everything held.
    pub fn set_pedal(&mut self, down: bool) {
        self.pedal = down;
        if !down {
            for v in 0..3 {
                if self.slots[v].pedal_hold {
                    self.release_slot(v);
                }
            }
        }
    }

    /// Per-note pitch bend in semitones.
    pub fn bend(&mut self, midi: u8, st: f32) {
        if let Some(v) = (0..3).filter(|&i| self.slots[i].midi == Some(midi) && !self.slots[i].released).max_by_key(|&i| self.slots[i].age) {
            self.slots[v].bend_st = st;
        }
    }

    /// Per-note pressure 0..1. Patch policy: a filtered patch opens the cutoff, a pulse
    /// patch offsets the pulse width, anything else ignores it.
    pub fn pressure(&mut self, midi: u8, p: f32) {
        if let Some(v) = (0..3).filter(|&i| self.slots[i].midi == Some(midi) && !self.slots[i].released).max_by_key(|&i| self.slots[i].age) {
            self.slots[v].pressure = p.clamp(0.0, 1.0);
        }
    }

    fn current_ctrl(&self, v: usize) -> u8 {
        let s = &self.slots[v];
        self.progs[s.patch].wave[s.wave_pos].control
    }

    /// Frequency register for slot v: the pitch program's value at the note's age, the
    /// note being where its live bend puts it. "Pitch, exactly" in docs/sidpatch.md: the
    /// bend is taken to the nearest cent and added to the note's.
    fn pitch_reg(&self, v: usize) -> u16 {
        let s = &self.slots[v];
        let clock = self.clocks[s.pitch_patch].unwrap_or(self.chip());
        // Frames the note has sounded for. The frame of the note-on is 0: the frame count
        // has it as 1, having flushed the note-on writes in it. A tied note that brought
        // its own pitch program counts from where it was tied on.
        let age = s.frame.saturating_sub(1).saturating_sub(s.pitch_from) as usize;
        let at = 100 * s.midi.unwrap_or(0) as i32 + (s.bend_st * 100.0).round() as i32;
        let base = bank::register(clock, at);
        let value = match &self.progs[s.pitch_patch].pitch {
            Some(pitch) if pitch.table(s.chord).is_some_and(|(steps, _)| !steps.is_empty()) => {
                let (steps, end) = pitch.table(s.chord).expect("a table");
                let len = steps.len();
                // The step, and how far the register has slid since the last one.
                let (index, slid) = match *end {
                    _ if age < len => (age, 0),
                    bank::PitchEnd::Loop(from) if (from as usize) < len => (from as usize + (age - len) % (len - from as usize), 0),
                    bank::PitchEnd::Slide { step, frames } if !s.slide_over => {
                        let past = age + 1 - len;
                        (len - 1, step as i64 * if frames == 0 { past } else { past.min(frames as usize) } as i64)
                    }
                    _ => (len - 1, 0),
                };
                let step = match steps[index] {
                    bank::PitchStep::Cents(cents) => bank::register(clock, at + cents as i32),
                    bank::PitchStep::Offset(offset) => (base as i32 + offset).clamp(0, 0xFFFF) as u16,
                    bank::PitchStep::Register(value) => value,
                };
                (step as i64 + slid).rem_euclid(0x10000) as u16
            }
            Some(bank::Pitch::Swell { delay, low, high, start, depth, growth, frames }) => {
                let (delay, low, high, start, depth, growth, frames) = (*delay, *low, *high, *start, *depth, *growth, *frames);
                let round = 2 * (high as i32 - low as i32).max(1) as usize;
                let place = (start as usize + age) % round;
                let count = if age < delay as usize { 0 } else { low as i64 + place.min(round - place) as i64 };
                let grown = if frames == 0 { age } else { age.min(frames as usize) };
                let size = bank::register(clock, at + depth as i32) as i64 - base as i64 + growth as i64 * grown as i64 / 16;
                (base as i64 + count * size).clamp(0, 0xFFFF) as u16
            }
            _ => base,
        };
        self.on_chip(value, clock)
    }

    /// One call of the player (a PAL frame, or whatever rate the caller keeps): advance
    /// every sounding voice's programs, fold in the live expression, and return the
    /// register writes, in order, as (addr, val) (the caller stamps cycle offsets).
    /// Envelope, frequency, pulse width, cutoff, control: the order of "Later calls" in
    /// docs/sidpatch.md. Frequency, pulse width, and cutoff are emitted ON CHANGE, so a
    /// steady sustained note costs zero writes per frame while bends, program motion, and
    /// pressure become writes the moment they move a register.
    pub fn frame(&mut self) -> Vec<(u8, u8)> {
        let mut out = std::mem::take(&mut self.pending);
        for v in 0..3 {
            let advance_wave;
            {
                let s = &mut self.slots[v];
                if s.midi.is_none() {
                    continue;
                }
                if s.released {
                    s.frames_since_off += 1;
                    if s.frames_since_off >= RELEASE_FRAMES {
                        s.midi = None;
                        continue;
                    }
                }
                s.frame += 1;
                let prog = &self.progs[s.patch];
                // wave program step. The note's FIRST frame is the setup flush: entry 0
                // must sound for its full count, so stepping starts on the second frame.
                let next = match prog.wave_loop {
                    Some(from) if s.wave_pos + 1 == prog.wave.len() => from as usize,
                    _ => s.wave_pos + 1,
                };
                advance_wave = if s.frame < 2 {
                    false
                } else if s.wave_left > 1 {
                    s.wave_left -= 1;
                    false
                } else if next < prog.wave.len() {
                    s.wave_pos = next;
                    s.wave_left = prog.wave[s.wave_pos].frames;
                    true
                } else {
                    false // last entry sustains
                };
                // pulse program step
                match prog.pulse {
                    // The first frame sounds the width the program starts from.
                    _ if s.frame < 2 => {}
                    Some(bank::Pulse::Sweep { step, .. }) => s.pw = (s.pw + step as f32).clamp(0.0, 4095.0),
                    Some(bank::Pulse::Wrap { step, .. }) => s.pw = (s.pw + step as f32).rem_euclid(4096.0),
                    Some(bank::Pulse::Swing { low, high, step, .. }) => {
                        s.pw += step as f32 * s.pw_dir;
                        if s.pw >= high as f32 {
                            s.pw = high as f32;
                            s.pw_dir = -1.0;
                        } else if s.pw <= low as f32 {
                            s.pw = low as f32;
                            s.pw_dir = 1.0;
                        }
                    }
                    _ => {}
                }
            }
            let b = v as u8 * 7;
            let released = self.slots[v].released;
            let age = self.slots[v].frame - 1; // calls since the note-on
            let patch = &self.progs[self.slots[v].patch];
            // The envelope: a step of its table while the note is held; after it, the
            // cut, the frames it comes after the release.
            let envelope = if released {
                patch.cut.filter(|cut| cut.after > 0 && self.slots[v].frames_since_off == cut.after as u32 + 1).map(|cut| cut.envelope)
            } else {
                patch.envelope.steps.iter().find(|&&(at, _)| at as u32 == age).map(|&(_, values)| values)
            };
            if let Some(values) = envelope {
                out.push((b + 5, (values.word() >> 8) as u8));
                out.push((b + 6, values.word() as u8));
            }
            // frequency: program + bend, on change. The program runs on after the
            // release, as a tune's player does: a drum gated for one frame moves its
            // pitch in the frames after it.
            {
                let f = self.pitch_reg(v);
                if self.slots[v].last_freq != Some(f) {
                    out.push((b, f as u8));
                    out.push((b + 1, (f >> 8) as u8));
                    self.slots[v].last_freq = Some(f);
                }
            }
            // pulse width: program value + pressure offset (patches without a filter),
            // on change, whatever the waveform
            {
                let s = &self.slots[v];
                let pw = (s.pw + if patch.filter.is_none() { s.pressure * 0x380 as f32 } else { 0.0 }).clamp(0.0, 4095.0) as u16;
                if self.slots[v].last_pw != Some(pw) {
                    out.push((b + 2, pw as u8));
                    out.push((b + 3, (pw >> 8) as u8));
                    self.slots[v].last_pw = Some(pw);
                }
            }
            // cutoff: the program of the note that has the filter, the last one started
            // with a filter of its own, and it runs on after the release. Pressure opens
            // it while the note is held.
            if self.filter_owner == Some(v) {
                if let Some(fc) = patch.filter.as_ref().and_then(|filter| filter.cutoff_at(age)) {
                    let pressure = if released { 0.0 } else { self.slots[v].pressure };
                    let fc = (fc as f32 + pressure * 0x7FFu16.saturating_sub(fc) as f32) as u16;
                    if self.last_fc != Some(fc) {
                        out.push((0x15, (fc & 7) as u8));
                        out.push((0x16, (fc >> 3) as u8));
                        self.last_fc = Some(fc);
                    }
                }
            }
            if advance_wave {
                // Gated as the step says, and never after the release.
                let ctrl = self.current_ctrl(v);
                out.push((b + 4, if released { ctrl & !0x01 } else { ctrl }));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drum() -> Patch {
        Patch::parse_line("patch kick 0889 41,81,41 const:800 drum:40:8 -").unwrap().unwrap()
    }

    fn filtered() -> Patch {
        Patch::parse_line("patch bass 00F0 41 const:800 steady lp:500:F").unwrap().unwrap()
    }

    // Shared chip: a subset synth allocates ONLY its owned voices (steal stays inside the
    // subset), and an empty subset is a listener (note-on is a no-op).
    #[test]
    fn subset_synth_allocates_only_owned_voices() {
        let mut s = PatchSynth::with_voices(vec![drum()], &[2]);
        s.note_on(60, 0);
        s.note_on(64, 0); // second note: must STEAL voice 2, never touch 0/1
        let w = s.frame();
        assert!(w.iter().any(|&(a, _)| (0x0E..=0x14).contains(&a)), "voice 2's registers ($0E-$14) must be written");
        assert!(!w.iter().any(|&(a, _)| a < 0x0E), "voices 0/1 must be untouched: {w:02X?}");

        let mut listener = PatchSynth::with_voices(vec![drum()], &[]);
        listener.note_on(60, 0);
        let w = listener.frame();
        assert!(w.iter().all(|&(a, _)| a >= 0x15), "a listener emits no voice writes: {w:02X?}");
    }

    // The $17 merge rule: two subset synths on disjoint voices, cross-observing each
    // other's $17 writes, both end up emitting a byte that carries BOTH routing bits --
    // neither silences the other's filter routing.
    #[test]
    fn foreign_filter_routing_survives_own_filter_writes() {
        let mut a = PatchSynth::with_voices(vec![filtered()], &[0]);
        let mut b = PatchSynth::with_voices(vec![filtered()], &[2]);
        // A plays; B observes A's $17 (routing bit 0 set).
        a.note_on(60, 0);
        let wa = a.frame();
        let a17 = wa.iter().rev().find(|&&(r, _)| r == 0x17).expect("A writes $17").1;
        assert_eq!(a17 & 0x07, 0b001, "A routes its voice 0");
        b.observe_filter(a17);
        // B plays; its $17 must carry BOTH its own bit 2 and A's observed bit 0.
        b.note_on(64, 0);
        let wb = b.frame();
        let b17 = wb.iter().rev().find(|&&(r, _)| r == 0x17).expect("B writes $17").1;
        assert_eq!(b17 & 0x07, 0b101, "B's write must keep A's routing: {b17:02X}");
        // And symmetrically back: A observes B's byte; A's next filtered note keeps bit 2.
        a.observe_filter(b17);
        a.note_on(67, 0);
        let wa2 = a.frame();
        let a17b = wa2.iter().rev().find(|&&(r, _)| r == 0x17).expect("A writes $17 again").1;
        assert_eq!(a17b & 0x07, 0b101, "A's write must keep B's routing: {a17b:02X}");
    }

    #[test]
    fn parse_roundtrip() {
        let lines = [
            "patch bass1 0939 41 sweep:D80:8 steady lp:400:F",
            "patch kick 0889 41,81x2,41 const:800 drum:64:8.0 -",
            "patch chord 0088 21,41x2 const:430 arp:0,4,7@1 -",
            "patch chord2 0088 21 const:430 tab:loop:0,4,7 -",
            "patch snare 0608 41x3,81 const:820 tab:hold:0,12,0,=F000,-0.40,3.86,-12.05 -",
            "patch slid 0608 41 const:820 tab:loop@2:0,1,2,2.13,2,1.87 -",
            "patch fall 0608 41 const:820 tab:slide@-37:=1400,0 -",
            "patch rise 0608 41 const:820 tab:slide@256:0 -",
            "patch glide 0608 41 const:820 tab:slide@-1x214:0 -",
            "patch notch 0608 41 const:820 steady lp+hp:300:8",
            "patch thin 0608 41 const:820 steady bp+hp:4E0:F",
            "patch lead 4A69 41 pwm:880:E80:16 vib:0.50:20 -",
        ];
        for l in lines {
            let p = Patch::parse_line(l).unwrap().unwrap();
            let p2 = Patch::parse_line(&p.to_line()).unwrap().unwrap();
            assert_eq!(p, p2, "unstable roundtrip for {l}");
        }
    }

    #[test]
    fn note_on_emits_full_setup_gate_last() {
        let mut s = PatchSynth::new(vec![drum()]);
        s.note_on(60, 0);
        let w = s.frame();
        // volume enable from new(), then ADSR/pw/freq/filter/ctrl for voice 1
        assert_eq!(w[0], (0x18, 0x0F));
        let ctrl = w.iter().position(|&(a, _)| a == 0x04).expect("control write");
        for (a, _) in &w[..ctrl] {
            assert_ne!(*a, 0x04, "gate must be the last per-voice write");
        }
        assert_eq!(w[ctrl].1, 0x41 | 0x01);
        // drum: frequency starts ABOVE the note and falls each frame
        let f_hi = w.iter().rev().find(|&&(a, _)| a == 0x01).unwrap().1;
        let mut last = (f_hi as u16) << 8;
        for _ in 0..4 {
            let w = s.frame();
            let hi = w.iter().rev().find(|&&(a, _)| a == 0x01).map(|&(_, v)| v).unwrap();
            let lo = w.iter().rev().find(|&&(a, _)| a == 0x00).map(|&(_, v)| v).unwrap();
            let f = (hi as u16) << 8 | lo as u16;
            assert!(f < last, "drum pitch must fall ({f:04X} !< {last:04X})");
            last = f;
        }
    }

    #[test]
    fn wave_program_steps_then_sustains() {
        let mut s = PatchSynth::new(vec![drum()]);
        s.note_on(60, 0);
        let _ = s.frame(); // setup, ctrl=41
        let w2 = s.frame(); // program step 2: ctrl=81
        assert!(w2.iter().any(|&(a, v)| a == 0x04 && v == 0x81), "second program entry (81) expected: {w2:02X?}");
        let w3 = s.frame(); // step 3: ctrl=41
        assert!(w3.iter().any(|&(a, v)| a == 0x04 && v == 0x41));
        let w4 = s.frame(); // sustained: no further ctrl writes
        assert!(!w4.iter().any(|&(a, _)| a == 0x04), "sustained entry must not rewrite ctrl");
    }

    #[test]
    fn note_off_clears_gate_and_frees_voice() {
        let mut s = PatchSynth::new(vec![drum()]);
        s.note_on(60, 0);
        let _ = s.frame();
        s.note_off(60);
        let w = s.frame();
        let ctrl = w.iter().find(|&&(a, _)| a == 0x04).expect("gate-off write");
        assert_eq!(ctrl.1 & 0x01, 0, "gate bit must clear on note-off");
        for _ in 0..RELEASE_FRAMES + 1 {
            let _ = s.frame();
        }
        s.note_on(72, 0);
        let w = s.frame();
        assert!(w.iter().any(|&(a, _)| a == 0x04), "released voice must be reusable");
    }

    #[test]
    fn three_voices_then_oldest_steal() {
        let mut s = PatchSynth::new(vec![drum()]);
        for (i, m) in [60u8, 64, 67].iter().enumerate() {
            s.note_on(*m, 0);
            let w = s.frame();
            let b = i as u8 * 7;
            assert!(w.iter().any(|&(a, _)| a == b + 4), "note {i} must land on voice {i}");
        }
        s.note_on(72, 0); // all voices busy: steals the oldest (voice 1)
        let w = s.frame();
        assert!(w.iter().any(|&(a, v)| a == 0x04 && v & 1 == 1), "steal must retrigger voice 1: {w:02X?}");
    }

    #[test]
    fn arp_cycles_offsets() {
        let p = Patch::parse_line("patch c 0088 21 const:430 arp:0,4,7@1 -").unwrap().unwrap();
        let mut s = PatchSynth::new(vec![p]);
        s.note_on(60, 0);
        let mut freqs = Vec::new();
        for _ in 0..7 {
            let w = s.frame();
            let hi = w.iter().rev().find(|&&(a, _)| a == 0x01).map(|&(_, v)| v as u16);
            let lo = w.iter().rev().find(|&&(a, _)| a == 0x00).map(|&(_, v)| v as u16);
            if let (Some(h), Some(l)) = (hi, lo) {
                freqs.push(h << 8 | l);
            }
        }
        let uniq: std::collections::HashSet<u16> = freqs.iter().copied().collect();
        assert_eq!(uniq.len(), 3, "arp must cycle three pitches: {freqs:?}");
    }

    #[test]
    fn steady_sustained_note_emits_no_freq_rewrites() {
        let p = Patch::parse_line("patch t 00F0 41 const:800 steady -").unwrap().unwrap();
        let mut s = PatchSynth::new(vec![p]);
        s.note_on(60, 0);
        let _ = s.frame(); // setup
        for _ in 0..5 {
            let w = s.frame();
            assert!(w.iter().all(|&(a, _)| a != 0x00 && a != 0x01), "steady note must not rewrite freq: {w:02X?}");
        }
    }

    #[test]
    fn bend_moves_the_frequency_registers() {
        let p = Patch::parse_line("patch t 00F0 41 const:800 steady -").unwrap().unwrap();
        let mut s = PatchSynth::new(vec![p]);
        s.note_on(60, 0);
        let w = s.frame();
        let base = {
            let hi = w.iter().rev().find(|&&(a, _)| a == 0x01).unwrap().1 as u16;
            let lo = w.iter().rev().find(|&&(a, _)| a == 0x00).unwrap().1 as u16;
            hi << 8 | lo
        };
        s.bend(60, 2.0); // whole tone up
        let w = s.frame();
        let hi = w.iter().rev().find(|&&(a, _)| a == 0x01).expect("bend must emit freq").1 as u16;
        let lo = w.iter().rev().find(|&&(a, _)| a == 0x00).unwrap().1 as u16;
        let bent = hi << 8 | lo;
        let expect = (base as f32 * (2.0f32 / 12.0).exp2()) as u16;
        assert!((bent as i32 - expect as i32).abs() <= 2, "bend {bent:04X} vs expected {expect:04X}");
        // Unchanged bend: no further freq writes.
        let w = s.frame();
        assert!(w.iter().all(|&(a, _)| a != 0x00 && a != 0x01));
    }

    #[test]
    fn pressure_offsets_pulse_width_on_unfiltered_pulse() {
        let p = Patch::parse_line("patch t 00F0 41 const:400 steady -").unwrap().unwrap();
        let mut s = PatchSynth::new(vec![p]);
        s.note_on(60, 0);
        let _ = s.frame();
        s.pressure(60, 1.0);
        let w = s.frame();
        let hi = w.iter().find(|&&(a, _)| a == 0x03).expect("pressure must emit pw").1 as u16;
        let lo = w.iter().find(|&&(a, _)| a == 0x02).unwrap().1 as u16;
        assert_eq!(hi << 8 | lo, 0x400 + 0x380);
    }

    #[test]
    fn pressure_opens_the_cutoff_on_filtered_patch() {
        let p = Patch::parse_line("patch b 00F0 41 const:800 steady lp:200:F").unwrap().unwrap();
        let mut s = PatchSynth::new(vec![p]);
        s.note_on(48, 0);
        let _ = s.frame();
        s.pressure(48, 1.0);
        let w = s.frame();
        let hi = w.iter().find(|&&(a, _)| a == 0x16).expect("pressure must move the cutoff").1 as u16;
        assert_eq!(hi, 0x7FF >> 3, "full pressure opens to the top of the range");
        // pw must NOT move on a filtered patch (pressure went to the filter).
        assert!(w.iter().all(|&(a, _)| a != 0x02 && a != 0x03));
    }

    #[test]
    fn pedal_holds_notes_until_released() {
        let mut s = PatchSynth::new(vec![drum()]);
        s.set_pedal(true);
        s.note_on(60, 0);
        let _ = s.frame();
        s.note_off(60);
        for _ in 0..5 {
            let w = s.frame();
            assert!(!w.iter().any(|&(a, v)| a == 0x04 && v & 1 == 0), "pedal must hold the gate");
        }
        s.set_pedal(false);
        let w = s.frame();
        assert!(w.iter().any(|&(a, v)| a == 0x04 && v & 1 == 0), "pedal up must release: {w:02X?}");
    }

    #[test]
    fn filter_patch_routes_its_voice() {
        let p = Patch::parse_line("patch b 0939 41 const:800 steady lp:400:F").unwrap().unwrap();
        let mut s = PatchSynth::new(vec![p]);
        s.note_on(48, 0);
        let w = s.frame();
        let rf = w.iter().rev().find(|&&(a, _)| a == 0x17).unwrap().1;
        assert_eq!(rf, 0xF1, "res 15 + voice 1 routed");
        let mv = w.iter().rev().find(|&&(a, _)| a == 0x18).unwrap().1;
        assert_eq!(mv, 0x1F, "LP mode + volume F");
    }

    // Replaying a tune: the caller names the voice, and the note's own tuning rides on it.
    #[test]
    fn a_note_can_be_put_on_a_named_voice_with_its_tuning() {
        let patch = Patch::parse_line("patch tone 0800 21 - steady -").unwrap().unwrap();
        let last = |writes: &[(u8, u8)], addr: u8| writes.iter().rev().find(|write| write.0 == addr).map(|write| write.1);
        let mut synth = PatchSynth::new(vec![patch]);
        synth.note_on_voice(2, 69, 0, 0.0);
        let writes = synth.frame();
        assert_eq!(last(&writes, 18), Some(0x21));
        assert!(last(&writes, 4).is_none() && last(&writes, 11).is_none());
        let plain = u16::from_le_bytes([last(&writes, 14).unwrap(), last(&writes, 15).unwrap()]);
        assert_eq!(plain, midi_to_reg(69));
        // The gate is the last write of the note-on, after the frequency.
        assert_eq!(writes.last(), Some(&(18, 0x21)));

        // Half a semitone sharp, taking the voice over from the note it held.
        synth.note_on_voice(2, 69, 0, 0.5);
        let writes = synth.frame();
        let sharp = u16::from_le_bytes([last(&writes, 14).unwrap(), last(&writes, 15).unwrap()]);
        let cents = 1200.0 * (sharp as f64 / plain as f64).log2();
        assert!((cents - 50.0).abs() < 1.0, "{cents}");
        assert_eq!(writes.last(), Some(&(18, 0x21)));
        // It stays sharp while it sounds: no later write pulls it back.
        assert!(synth.frame().iter().all(|write| write.0 != 14 && write.0 != 15));

        synth.note_off_voice(2);
        assert_eq!(last(&synth.frame(), 18), Some(0x20));
        // Releasing a voice that holds nothing writes nothing.
        synth.note_off_voice(0);
        synth.note_off_voice(2);
        assert!(synth.frame().iter().all(|write| write.0 % 7 != 4));
    }

    fn freq_after(synth: &mut PatchSynth, frames: usize) -> Vec<u16> {
        let mut freq = [0u8; 2];
        (0..frames)
            .map(|_| {
                for (addr, val) in synth.frame() {
                    if addr < 2 {
                        freq[addr as usize] = val;
                    }
                }
                u16::from_le_bytes(freq)
            })
            .collect()
    }

    // The first step sounds on the frame of the note-on, as it did in the tune: a
    // program that started on its second step put every frame of an arpeggio wrong.
    #[test]
    fn a_pitch_program_starts_on_its_first_step() {
        let note = midi_to_reg(60);
        // A step is computed from the note's cents and its own, not from the note's register.
        let at = |semitones: f32| bank::register(bank::Clock::Pal, 6000 + (semitones * 100.0).round() as i32);
        let arp = Patch::parse_line("patch c 0088 21 - arp:0,4,7@1 -").unwrap().unwrap();
        let mut synth = PatchSynth::new(vec![arp]);
        synth.note_on(60, 0);
        assert_eq!(freq_after(&mut synth, 7), [note, at(4.0), at(7.0), note, at(4.0), at(7.0), note]);

        let slow = Patch::parse_line("patch c 0088 21 - arp:0,12@2 -").unwrap().unwrap();
        let mut synth = PatchSynth::new(vec![slow]);
        synth.note_on(60, 0);
        assert_eq!(freq_after(&mut synth, 6), [note, note, at(12.0), at(12.0), note, note]);
    }

    #[test]
    fn a_pitch_table_plays_a_step_a_frame_then_loops_or_holds() {
        let note = midi_to_reg(60);
        // A step is computed from the note's cents and its own, not from the note's register.
        let at = |semitones: f32| bank::register(bank::Clock::Pal, 6000 + (semitones * 100.0).round() as i32);
        let looped = Patch::parse_line("patch c 0088 21 - tab:loop:0,9,5 -").unwrap().unwrap();
        let mut synth = PatchSynth::new(vec![looped]);
        synth.note_on(60, 0);
        assert_eq!(freq_after(&mut synth, 7), [note, at(9.0), at(5.0), note, at(9.0), at(5.0), note]);

        // A fixed register value is played whatever the note; the rest follows it.
        let held = Patch::parse_line("patch c 0088 21 - tab:hold:0,=F000,-0.40,12 -").unwrap().unwrap();
        for midi in [48u8, 60] {
            let (note, mut synth) = (midi_to_reg(midi), PatchSynth::new(vec![held.clone()]));
            synth.note_on(midi, 0);
            let at = |cents: i32| bank::register(bank::Clock::Pal, 100 * midi as i32 + cents);
            assert_eq!(freq_after(&mut synth, 6), [note, 0xF000, at(-40), at(1200), at(1200), at(1200)], "note {midi}");
        }
        // A slide up, then a swing around where it lands.
        let swung = Patch::parse_line("patch c 0088 21 - tab:loop@2:0,1,2,3 -").unwrap().unwrap();
        let mut synth = PatchSynth::new(vec![swung]);
        synth.note_on(60, 0);
        assert_eq!(freq_after(&mut synth, 7), [note, at(1.0), at(2.0), at(3.0), at(2.0), at(3.0), at(2.0)]);
        assert!(Patch::parse_line("patch c 0088 21 - tab:loop@2:0,4 -").is_err());
        assert!(Patch::parse_line("patch c 0088 21 - tab:slide@x:0,4 -").is_err());
        assert!(Patch::parse_line("patch c 0088 21 - tab:0,4 -").is_err());
        assert!(Patch::parse_line("patch c 0088 21 - tab:loop:0,x -").is_err());
    }

    #[test]
    fn a_filter_can_have_several_modes_at_once() {
        let patch = Patch::parse_line("patch c 0088 21 - steady bp+hp:400:8").unwrap().unwrap();
        assert_eq!(patch.filter.as_ref().map(|filter| filter.mode), Some(0x60));
        let mut synth = PatchSynth::new(vec![patch]);
        synth.note_on(60, 0);
        let writes = synth.frame();
        assert_eq!(writes.iter().rev().find(|write| write.0 == 0x18).map(|write| write.1), Some(0x6F));
        assert!(Patch::parse_line("patch c 0088 21 - steady bp+xx:400:8").is_err());
    }

    #[test]
    fn a_table_can_end_in_a_register_slide() {
        // A step, then 37 off the register every frame, the same under any note, down
        // through zero and round.
        let fall = Patch::parse_line("patch c 0088 21 - tab:slide@-37:=1400,0 -").unwrap().unwrap();
        for midi in [36u8, 60] {
            let (note, mut synth) = (midi_to_reg(midi), PatchSynth::new(vec![fall.clone()]));
            synth.note_on(midi, 0);
            let got = freq_after(&mut synth, 5);
            assert_eq!(got, [0x1400, note, note - 37, note - 74, note - 111], "note {midi}");
        }
        let low = Patch::parse_line("patch c 0088 21 - tab:slide@-100:=0080 -").unwrap().unwrap();
        let mut synth = PatchSynth::new(vec![low]);
        synth.note_on(60, 0);
        assert_eq!(freq_after(&mut synth, 3), [0x0080, 0x001C, 0xFFB8]);
        // For two frames only, then it stays.
        let short = Patch::parse_line("patch c 0088 21 - tab:slide@5x2:0 -").unwrap().unwrap();
        let (note, mut synth) = (midi_to_reg(60), PatchSynth::new(vec![short]));
        synth.note_on(60, 0);
        assert_eq!(freq_after(&mut synth, 5), [note, note + 5, note + 10, note + 10, note + 10]);
    }

    #[test]
    fn a_note_tied_on_after_a_slide_is_at_its_own_pitch() {
        let falling = Patch::parse_line("patch c 0088 21 - tab:slide@-10:0 -").unwrap().unwrap();
        let mut synth = PatchSynth::new(vec![falling]);
        synth.note_on_voice(0, 60, 0, 0.0);
        assert_eq!(freq_after(&mut synth, 4).last(), Some(&(midi_to_reg(60) - 30)));
        synth.retune_voice(0, 64, 0.0);
        assert_eq!(freq_after(&mut synth, 3), [midi_to_reg(64); 3]);
    }

    #[test]
    fn a_program_clears_its_own_gate_and_the_note_off_cuts_the_envelope() {
        let drum = Patch::parse_line("patch d 064B 41,80x2,40 - steady - cut@0:0000").unwrap().unwrap();
        assert_eq!(drum.cut, Some((0, 0)));
        assert_eq!(Patch::parse_line(&drum.to_line()).unwrap().unwrap(), drum);
        let mut synth = PatchSynth::new(vec![drum]);
        synth.note_on_voice(0, 60, 0, 0.0);
        assert!(synth.frame().contains(&(4, 0x41)));
        // The note is still held: the gate is cleared by the program's second step.
        assert!(synth.frame().contains(&(4, 0x80)));
        synth.note_off_voice(0);
        let off = synth.frame();
        assert!(off.contains(&(5, 0)) && off.contains(&(6, 0)), "{off:02X?}");
        // A cut that comes later is written that many frames after the note-off.
        let late = Patch::parse_line("patch l 08DD 41 - steady - cut@2:0801").unwrap().unwrap();
        let mut synth = PatchSynth::new(vec![late]);
        synth.note_on_voice(0, 60, 0, 0.0);
        let _ = synth.frame();
        synth.note_off_voice(0);
        assert!(!synth.frame().iter().any(|&(addr, _)| addr == 6));
        assert!(!synth.frame().iter().any(|&(addr, _)| addr == 6));
        assert!(synth.frame().contains(&(6, 0x01)));
    }

    /// What `frames` frames of a note leave in the registers of voice 1, frame by frame.
    fn registers_of(line: &str, frames: usize) -> Vec<[u8; 7]> {
        let patch = Patch::parse_line(line).unwrap().unwrap();
        assert_eq!(Patch::parse_line(&patch.to_line()).unwrap().unwrap(), patch);
        let mut synth = PatchSynth::new(vec![patch]);
        synth.note_on_voice(0, 60, 0, 0.0);
        let mut registers = [0u8; 7];
        (0..frames)
            .map(|_| {
                for (addr, val) in synth.frame().into_iter().filter(|write| write.0 < 7) {
                    registers[addr as usize] = val;
                }
                registers
            })
            .collect()
    }

    #[test]
    fn a_waveform_program_can_loop() {
        let control = |line: &str| registers_of(line, 12).iter().map(|registers| registers[4]).collect::<Vec<_>>();
        assert_eq!(control("patch b 0998 41,81,41x3@1 const:800 steady -"), [0x41, 0x81, 0x41, 0x41, 0x41, 0x81, 0x41, 0x41, 0x41, 0x81, 0x41, 0x41]);
        assert_eq!(control("patch b 0998 41x2,11@0 const:800 steady -"), [0x41, 0x41, 0x11, 0x41, 0x41, 0x11, 0x41, 0x41, 0x11, 0x41, 0x41, 0x11]);
        // One entry going back to itself is one that is held.
        assert_eq!(control("patch b 0998 81,41@1 const:800 steady -")[1..], [0x41; 11]);
        for wrong in ["41,81@2", "41@x", "41@"] {
            assert!(Patch::parse_line(&format!("patch b 0998 {wrong} const:800 steady -")).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_vibrato_can_grow() {
        let line = "patch lead 00B9 41 - swell:2:-1:2:1:0:8.5:6 -";
        let patch = Patch::parse_line(line).unwrap().unwrap();
        assert_eq!(patch.to_line(), line);
        let PitchProg::Swell(swell) = patch.pitch else { panic!() };
        assert_eq!((swell.growth, swell.period()), (136, 6));
        // The count is 0 1 2 1 0 -1 from the note-on, hidden for two frames; the size
        // stops growing at the sixth.
        assert_eq!((0..8).map(|age| swell.count_at(age)).collect::<Vec<i32>>(), [0, 0, 2, 1, 0, -1, 0, 1]);
        assert_eq!((0..8).map(|age| swell.register(5000, age)).collect::<Vec<u16>>(), [5000, 5000, 5034, 5025, 5000, 4958, 5000, 5051]);
        // The same growth in register steps an octave up, and the depth an octave's.
        let deep = Swell { depth: 100, growth: 0, ..swell };
        assert!(deep.register(10_000, 2).abs_diff(10_000 + 2 * 595) <= 2);
        // Played by the synth, with a bend under it.
        let mut synth = PatchSynth::new(vec![Patch::parse_line(line).unwrap().unwrap()]);
        synth.note_on_voice(0, 69, 0, 0.0);
        let (mut registers, mut freqs) = ([0u8; 25], Vec::new());
        for _ in 0..8 {
            for (addr, value) in synth.frame() {
                registers[addr as usize] = value;
            }
            freqs.push(u16::from_le_bytes([registers[0], registers[1]]));
        }
        assert_eq!(freqs, (0..8).map(|age| swell.register(midi_to_reg(69), age)).collect::<Vec<u16>>());
        for wrong in ["swell:2:2:2:1:0:8:6", "swell:2:-1:2:1:0:8", "swell:2:-1:2:1:0:9999:6", "swell:x:-1:2:1:0:8:6"] {
            assert!(Patch::parse_line(&format!("patch lead 00B9 41 - {wrong} -")).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_pulse_sweep_can_wrap() {
        let widths = |line: &str| registers_of(line, 4).iter().map(|registers| u16::from_le_bytes([registers[2], registers[3]])).collect::<Vec<_>>();
        assert_eq!(widths("patch b 0998 41 wrap:FD0:40 steady -"), [0xFD0, 0xFF8, 0x020, 0x048]);
        assert_eq!(widths("patch b 0998 41 wrap:030:-40 steady -"), [0x030, 0x008, 0xFE0, 0xFB8]);
        assert_eq!(widths("patch b 0998 41 sweep:FD0:40 steady -"), [0xFD0, 0xFF8, 0xFFF, 0xFFF]);
    }

    #[test]
    fn a_tied_note_moves_the_pitch_and_nothing_else() {
        let swept = Patch::parse_line("patch c 0088 41 sweep:400:16 tab:loop:0,12 -").unwrap().unwrap();
        let mut synth = PatchSynth::new(vec![swept]);
        synth.note_on_voice(1, 60, 0, 0.0);
        let _ = synth.frame();
        let _ = synth.frame();
        synth.retune_voice(1, 67, 0.25);
        let writes = synth.frame();
        // No gate, envelope or waveform write: only the frequency and the running sweep.
        assert!(writes.iter().all(|&(addr, _)| matches!(addr, 7..=10)), "{writes:02X?}");
        // The pitch program runs on: third frame of the note, so its first step again.
        let freq = u16::from_le_bytes([writes.iter().find(|w| w.0 == 7).unwrap().1, writes.iter().find(|w| w.0 == 8).unwrap().1]);
        assert_eq!(freq, st_to_reg(midi_to_reg(67), 0.25));
        let width = u16::from_le_bytes([writes.iter().find(|w| w.0 == 9).unwrap().1, writes.iter().find(|w| w.0 == 10).unwrap().1]);
        assert_eq!(width, 0x400 + 2 * 16);
        // A voice with no note, or a released one, is left alone.
        synth.retune_voice(0, 67, 0.0);
        synth.note_off_voice(1);
        let _ = synth.frame();
        synth.retune_voice(1, 72, 0.0);
        // The released note's own program runs on, at the pitch it had.
        let writes = synth.frame();
        let freq = u16::from_le_bytes([writes.iter().find(|w| w.0 == 7).unwrap().1, writes.iter().find(|w| w.0 == 8).unwrap().1]);
        assert!([st_to_reg(midi_to_reg(67), 0.25), st_to_reg(midi_to_reg(67), 12.25)].contains(&freq), "{freq:04X}");
    }
}
