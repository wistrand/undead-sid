//! Instructions as instruments: SID register programs as playable patches
//! ([research-sid-instruments.md](../../../agent_docs/research-sid-instruments.md)).
//!
//! A patch is what the analysis found every tune's instruments to be: an ADSR word, a
//! per-frame control(waveform) program, a pulse-width program, a pitch program, and
//! optional filter settings — a few dozen bytes. [PatchSynth] is the note-to-register
//! mapper: note-on/off in, one frame of register writes out per call, expanded exactly
//! the way the original players did it (frame-rate programs over the 3 hardware voices).
//! This is the phase-4 live-mode mapper's core, driven by extracted patches.
//!
//! Backend-value note (design-backend-value.md): a patch is a closed-form function of
//! (note, velocity), so this is CLIENT-SIDE data feeding the local event kernel; it is
//! a showcase and live-mode groundwork, never an argument for the backend.
//!
//! The .sidpatch text format, one patch per line:
//!
//!   patch <name> <adsr-hex4> <wave-prog> <pulse-spec> <pitch-spec> <filter-spec>
//!
//!   wave-prog:   comma list of control bytes, `HH` or `HHxN` (N frames); the last
//!                entry sustains until note-off (gate bit as authored; note-off clears it)
//!   pulse-spec:  `-` | `const:HHH` | `sweep:START:DELTA` | `pwm:LO:HI:DELTA`
//!                (12-bit hex pw; DELTA decimal per frame, may be negative for sweep)
//!   pitch-spec:  `steady` | `arp:o1,o2,..@F` (semitone offsets, F frames per step)
//!                | `drum:TOTAL:PERFRAME` (start TOTAL st above the note, fall
//!                PERFRAME st/frame) | `vib:DEPTH:PERIOD` (st, frames)
//!   filter-spec: `-` | `lp|bp|hp:FC:R` (11-bit hex cutoff, resonance nibble)

use std::fmt::Write as _;

/// PAL frequency register for a MIDI note.
pub fn midi_to_reg(midi: u8) -> u16 {
    let hz = 440.0 * ((midi as f32 - 69.0) / 12.0).exp2();
    (hz * 16_777_216.0 / 985_248.0).round().min(65_535.0) as u16
}

fn st_to_reg(base_reg: u16, st: f32) -> u16 {
    ((base_reg as f32) * (st / 12.0).exp2().min(16.0)).min(65_535.0) as u16
}

#[derive(Clone, Debug, PartialEq)]
pub enum PulseProg {
    None,
    Const(u16),
    Sweep { start: u16, delta: i16 },
    Pwm { lo: u16, hi: u16, delta: i16 },
}

#[derive(Clone, Debug, PartialEq)]
pub enum PitchProg {
    Steady,
    Arp { offsets: Vec<i8>, frames_per_step: u8 },
    Drum { total_st: f32, per_frame_st: f32 },
    Vib { depth_st: f32, period_frames: f32 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct FilterProg {
    pub mode: u8, // $18 mode bits (0x10 LP / 0x20 BP / 0x40 HP)
    pub fc: u16,  // 11-bit cutoff
    pub res: u8,  // resonance nibble
}

#[derive(Clone, Debug, PartialEq)]
pub struct Patch {
    pub name: String,
    pub adsr: u16,
    /// (control byte, frames); the last entry sustains.
    pub wave: Vec<(u8, u8)>,
    pub pulse: PulseProg,
    pub pitch: PitchProg,
    pub filter: Option<FilterProg>,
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
        let wave = parse_wave(t.next().ok_or("missing wave program")?)?;
        let pulse = parse_pulse(t.next().ok_or("missing pulse spec")?)?;
        let pitch = parse_pitch(t.next().ok_or("missing pitch spec")?)?;
        let filter = parse_filter(t.next().unwrap_or("-"))?;
        Ok(Some(Patch { name, adsr, wave, pulse, pitch, filter }))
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
        match &self.pulse {
            PulseProg::None => s.push_str(" -"),
            PulseProg::Const(v) => {
                let _ = write!(s, " const:{v:03X}");
            }
            PulseProg::Sweep { start, delta } => {
                let _ = write!(s, " sweep:{start:03X}:{delta}");
            }
            PulseProg::Pwm { lo, hi, delta } => {
                let _ = write!(s, " pwm:{lo:03X}:{hi:03X}:{delta}");
            }
        }
        match &self.pitch {
            PitchProg::Steady => s.push_str(" steady"),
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
        }
        match &self.filter {
            None => s.push_str(" -"),
            Some(f) => {
                let m = match f.mode {
                    0x10 => "lp",
                    0x20 => "bp",
                    0x40 => "hp",
                    _ => "lp",
                };
                let _ = write!(s, " {m}:{:03X}:{:X}", f.fc, f.res);
            }
        }
        s
    }
}

fn parse_wave(s: &str) -> Result<Vec<(u8, u8)>, String> {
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
    Ok(out)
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
    let mode = match parts[0] {
        "lp" => 0x10,
        "bp" => 0x20,
        "hp" => 0x40,
        other => return Err(format!("bad filter mode: {other}")),
    };
    Ok(Some(FilterProg {
        mode,
        fc: u16::from_str_radix(parts[1], 16).map_err(|e| format!("filter fc: {e}"))? & 0x7FF,
        res: u8::from_str_radix(parts[2], 16).map_err(|e| format!("filter res: {e}"))? & 0x0F,
    }))
}

// ---- the synth --------------------------------------------------------------

const RELEASE_FRAMES: u32 = 150; // voice considered free this long after gate-off (3 s)

#[derive(Clone)]
struct Slot {
    midi: Option<u8>,
    patch: usize,
    base_reg: u16,
    frame: u32,          // frames since note-on
    wave_pos: usize,     // index into the wave program
    wave_left: u8,       // frames left on the current program entry
    pw: f32,
    pw_dir: f32,
    released: bool,
    frames_since_off: u32,
    age: u64, // note-on order, for oldest-steal
    // live expression (phase 4: MPE into the running programs)
    bend_st: f32,          // per-note pitch bend, semitones
    pressure: f32,         // per-note pressure 0..1 (PW or cutoff by patch policy)
    pedal_hold: bool,      // note-off arrived while the pedal was down
    last_freq: Option<u16>, // last emitted register values (emit-on-change)
    last_pw: Option<u16>,
}

impl Slot {
    fn idle() -> Self {
        Slot {
            midi: None,
            patch: 0,
            base_reg: 0,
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
/// JAM MODE ([PatchSynth::with_voices]): allocation is restricted to the voices a jam
/// player OWNS, and the shared `$17` register is composed with the routing bits last
/// OBSERVED from bandmates ([PatchSynth::observe_filter]) so one player's filter routing
/// does not clobber another's -- the whole-byte-write merge rule for the one register
/// bank the room genuinely shares. Resonance/mode/cutoff stay last-write-wins (shared
/// knobs; musically a shared wah, not a correctness issue).
pub struct PatchSynth {
    patches: Vec<Patch>,
    slots: [Slot; 3],
    allowed: [bool; 3], // voices this synth may allocate (all true solo; the OWNED subset in a jam)
    foreign_routing: u8, // $17 routing bits last observed from bandmates, masked to non-owned voices
    res_filt: u8, // shared $17 state (routing bits + resonance nibble)
    mode_vol: u8, // shared $18 state (filter mode + volume F)
    counter: u64,
    pedal: bool,
    last_fc: Option<u16>, // last emitted cutoff (the filter is shared; last writer wins)
    pending: Vec<(u8, u8)>, // register writes queued for the next frame() call
}

impl PatchSynth {
    pub fn new(patches: Vec<Patch>) -> Self {
        Self::with_voices(patches, &[0, 1, 2])
    }

    /// A synth restricted to `voices` (a jam player's owned subset). With an empty subset
    /// every note-on is a no-op (a listener).
    pub fn with_voices(patches: Vec<Patch>, voices: &[u8]) -> Self {
        let mut allowed = [false; 3];
        for &v in voices {
            if let Some(a) = allowed.get_mut(v as usize) {
                *a = true;
            }
        }
        PatchSynth {
            patches,
            slots: [Slot::idle(), Slot::idle(), Slot::idle()],
            allowed,
            foreign_routing: 0,
            res_filt: 0,
            mode_vol: 0x0F,
            counter: 0,
            pedal: false,
            last_fc: None,
            pending: vec![(0x18, 0x0F)], // master volume on
        }
    }

    pub fn patches(&self) -> &[Patch] {
        &self.patches
    }

    /// Record a BANDMATE's `$17` write (relayed over the wire): remember their routing
    /// bits for the voices this synth does NOT own, so the next own `$17` emission
    /// carries them instead of silencing the bandmate's filter routing. Their res nibble
    /// is not adopted (symmetric last-write-wins on the shared knob).
    pub fn observe_filter(&mut self, val: u8) {
        let own_mask: u8 = (0..3).filter(|&v| self.allowed[v]).map(|v| 1u8 << v).sum();
        self.foreign_routing = val & 0x0F & !own_mask;
    }

    /// The composed `$17` byte: own res nibble + own voices' routing + bandmates' last
    /// observed routing.
    fn filt_byte(&self) -> u8 {
        self.res_filt | self.foreign_routing
    }

    /// Trigger `midi` with patch `patch` on a free (else oldest) OWNED voice.
    pub fn note_on(&mut self, midi: u8, patch: usize) {
        if self.patches.is_empty() {
            return;
        }
        let patch = patch.min(self.patches.len() - 1);
        let owned: Vec<usize> = (0..3).filter(|&i| self.allowed[i]).collect();
        let Some(v) = owned.iter().copied().find(|&i| self.slots[i].free()).or_else(|| owned.iter().copied().min_by_key(|&i| self.slots[i].age)) else {
            return; // no owned voices: a listener
        };
        self.counter += 1;
        let p = &self.patches[patch];
        let base_reg = midi_to_reg(midi);
        let s = &mut self.slots[v];
        *s = Slot {
            midi: Some(midi),
            patch,
            base_reg,
            frame: 0,
            wave_pos: 0,
            wave_left: p.wave[0].1,
            pw: match &p.pulse {
                PulseProg::Const(v) => *v as f32,
                PulseProg::Sweep { start, .. } => *start as f32,
                PulseProg::Pwm { lo, .. } => *lo as f32,
                PulseProg::None => 0x800 as f32,
            },
            pw_dir: 1.0,
            released: false,
            frames_since_off: 0,
            age: self.counter,
            bend_st: 0.0,
            pressure: 0.0,
            pedal_hold: false,
            last_freq: None,
            last_pw: None,
        };
        let b = v as u8 * 7;
        // note-on writes: ADSR, pulse width, frequency, filter, then control (gate last).
        self.pending.push((b + 5, (p.adsr >> 8) as u8));
        self.pending.push((b + 6, p.adsr as u8));
        let pw = self.slots[v].pw as u16;
        self.pending.push((b + 2, pw as u8));
        self.pending.push((b + 3, (pw >> 8) as u8));
        self.slots[v].last_pw = Some(pw);
        let f0 = self.pitch_reg(v);
        self.pending.push((b, f0 as u8));
        self.pending.push((b + 1, (f0 >> 8) as u8));
        self.slots[v].last_freq = Some(f0);
        match &p.filter {
            Some(f) => {
                self.res_filt = (f.res << 4) | ((self.res_filt | (1 << v)) & 0x0F);
                self.mode_vol = f.mode | 0x0F;
                self.pending.push((0x15, (f.fc & 7) as u8));
                self.pending.push((0x16, (f.fc >> 3) as u8));
            }
            None => {
                self.res_filt &= !(1 << v); // this voice goes direct
            }
        }
        self.pending.push((0x17, self.filt_byte()));
        self.pending.push((0x18, self.mode_vol));
        self.pending.push((b + 4, p.wave[0].0 | 0x01)); // control, gate on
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

    /// Per-note pitch bend in semitones (MPE: the note's member channel bend).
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
        self.patches[s.patch].wave[s.wave_pos].0
    }

    /// Frequency register for slot `v`: the pitch program's current offset plus the
    /// live per-note bend.
    fn pitch_reg(&self, v: usize) -> u16 {
        let s = &self.slots[v];
        let p = &self.patches[s.patch];
        let prog_st = match &p.pitch {
            PitchProg::Steady => 0.0,
            PitchProg::Arp { offsets, frames_per_step } => {
                let step = (s.frame / (*frames_per_step).max(1) as u32) as usize % offsets.len().max(1);
                offsets[step] as f32
            }
            PitchProg::Drum { total_st, per_frame_st } => (total_st - per_frame_st * s.frame as f32).max(0.0),
            PitchProg::Vib { depth_st, period_frames } => {
                let ph = s.frame as f32 / period_frames.max(1.0) * std::f32::consts::TAU;
                depth_st * ph.sin()
            }
        };
        let st = prog_st + s.bend_st;
        if st == 0.0 {
            s.base_reg
        } else {
            st_to_reg(s.base_reg, st)
        }
    }

    /// One PAL frame: advance every sounding voice's programs, fold in the live
    /// expression, and return the register writes, in order, as `(addr, val)` (the
    /// caller stamps cycle offsets). Frequency, pulse width, and cutoff are emitted ON
    /// CHANGE, so a steady sustained note costs zero writes per frame while bends,
    /// program motion, and pressure become writes the moment they move a register.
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
                // wave program step. The note's FIRST frame is the setup flush: entry 0
                // must sound for its full count, so stepping starts on the second frame.
                advance_wave = if s.frame < 2 {
                    false
                } else if s.wave_left > 1 {
                    s.wave_left -= 1;
                    false
                } else if s.wave_pos + 1 < self.patches[s.patch].wave.len() {
                    s.wave_pos += 1;
                    s.wave_left = self.patches[s.patch].wave[s.wave_pos].1;
                    true
                } else {
                    false // last entry sustains
                };
                // pulse program step
                match &self.patches[s.patch].pulse {
                    PulseProg::Sweep { delta, .. } => {
                        s.pw = (s.pw + *delta as f32).clamp(0.0, 4095.0);
                    }
                    PulseProg::Pwm { lo, hi, delta } => {
                        s.pw += *delta as f32 * s.pw_dir;
                        if s.pw >= *hi as f32 {
                            s.pw = *hi as f32;
                            s.pw_dir = -1.0;
                        } else if s.pw <= *lo as f32 {
                            s.pw = *lo as f32;
                            s.pw_dir = 1.0;
                        }
                    }
                    _ => {}
                }
            }
            let b = v as u8 * 7;
            let released = self.slots[v].released;
            let patch = &self.patches[self.slots[v].patch];
            // frequency: program + bend, on change (released notes hold their pitch)
            if !released {
                let f = self.pitch_reg(v);
                if self.slots[v].last_freq != Some(f) {
                    out.push((b, f as u8));
                    out.push((b + 1, (f >> 8) as u8));
                    self.slots[v].last_freq = Some(f);
                }
            }
            // pulse width: program value + pressure offset (pulse patches), on change
            let is_pulse = patch.wave.iter().any(|&(c, _)| c & 0x40 != 0);
            if is_pulse {
                let s = &self.slots[v];
                let pw = (s.pw + if patch.filter.is_none() { s.pressure * 0x380 as f32 } else { 0.0 }).clamp(0.0, 4095.0) as u16;
                if self.slots[v].last_pw != Some(pw) {
                    out.push((b + 2, pw as u8));
                    out.push((b + 3, (pw >> 8) as u8));
                    self.slots[v].last_pw = Some(pw);
                }
            }
            // cutoff: pressure opens a filtered patch's filter (shared registers; the
            // most recent change wins, which is the chip's own semantics)
            if let Some(fp) = &patch.filter {
                if !released {
                    let fc = (fp.fc as f32 + self.slots[v].pressure * (0x7FF - fp.fc) as f32) as u16;
                    if self.last_fc != Some(fc) {
                        out.push((0x15, (fc & 7) as u8));
                        out.push((0x16, (fc >> 3) as u8));
                        self.last_fc = Some(fc);
                    }
                }
            }
            if advance_wave {
                let gate = if released { 0x00 } else { 0x01 };
                let ctrl = (self.current_ctrl(v) & !0x01) | gate;
                out.push((b + 4, ctrl));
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

    // Jam mode: a subset synth allocates ONLY its owned voices (steal stays inside the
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
}
