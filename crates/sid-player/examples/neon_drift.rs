//! Writes an ORIGINAL tune as a PSID file: "Neon Drift", three voices, 50 Hz PAL,
//! composed for the MOS 8580. Everything is in this file: a small 6502 player (assembled
//! here, no external assembler), its instrument and filter tables, and the song. Nothing
//! is taken from an existing tune or player routine, so unlike fetched .sid files the
//! output is ours to distribute.
//!
//! Usage: cargo run -p sid-player --example neon_drift [-- out.sid]
//!   (default tmp/neon_drift.sid)
//!
//! Structure: 56 bars in D minor at 150 BPM (5 frames/16th), 8-bar intro into a 48-bar
//! loop (verse, lift, chorus, band-pass breakdown, hard-sync build, climax, and outro).
//!
//! Stream opcodes per voice:
//!   $00-$5F dur          note on (C0 + n semitones), duration in frames
//!   $60 dur              rest (gate off), duration in frames
//!   $61 dur              tie (hold current note), duration in frames
//!   $62 note dur         scooped note on (3-frame pitch bend up into target note)
//!   $80|i                switch to instrument i (0..31)
//!   $C0|p                switch global filter to preset p (0..7)
//!   $FF lo hi            jump to address (loop)

use std::collections::HashMap;
use std::path::PathBuf;

const ORG: u16 = 0x1000;
const STEP: u32 = 5; // frames per sixteenth at 50.12 Hz PAL (~150.4 BPM)

// ---- minimal 6502 assembler ----
enum Fix {
    Abs,
    Rel,
    Lo,
    Hi,
}

struct Asm {
    out: Vec<u8>,
    labels: HashMap<String, u16>,
    fixes: Vec<(usize, String, Fix)>,
}

impl Asm {
    fn here(&self) -> u16 {
        ORG + self.out.len() as u16
    }
    fn label(&mut self, name: &str) {
        let at = self.here();
        assert!(self.labels.insert(name.to_string(), at).is_none(), "label {name} defined twice");
    }
    fn b(&mut self, bytes: &[u8]) {
        self.out.extend_from_slice(bytes);
    }
    fn abs(&mut self, op: u8, label: &str) {
        self.out.push(op);
        self.fixes.push((self.out.len(), label.to_string(), Fix::Abs));
        self.out.extend_from_slice(&[0, 0]);
    }
    fn br(&mut self, op: u8, label: &str) {
        self.out.push(op);
        self.fixes.push((self.out.len(), label.to_string(), Fix::Rel));
        self.out.push(0);
    }
    fn jmp(&mut self, label: &str) {
        self.abs(0x4C, label);
    }
    fn lo(&mut self, label: &str) {
        self.fixes.push((self.out.len(), label.to_string(), Fix::Lo));
        self.out.push(0);
    }
    fn hi(&mut self, label: &str) {
        self.fixes.push((self.out.len(), label.to_string(), Fix::Hi));
        self.out.push(0);
    }
    fn var(&mut self, name: &str, n: usize) {
        self.label(name);
        self.out.extend(std::iter::repeat_n(0, n));
    }
    fn finish(mut self) -> Vec<u8> {
        for (at, name, kind) in &self.fixes {
            let target = *self.labels.get(name).unwrap_or_else(|| panic!("undefined label {name}"));
            match kind {
                Fix::Abs => {
                    self.out[*at] = target as u8;
                    self.out[*at + 1] = (target >> 8) as u8;
                }
                Fix::Lo => self.out[*at] = target as u8,
                Fix::Hi => self.out[*at] = (target >> 8) as u8,
                Fix::Rel => {
                    let from = ORG as i32 + *at as i32 + 1;
                    let d = target as i32 - from;
                    assert!((-128..=127).contains(&d), "branch to {name} out of range ({d})");
                    self.out[*at] = d as i8 as u8;
                }
            }
        }
        self.out
    }
}

// 6502 opcodes taking a 16-bit label or relative branch.
const LDA_A: u8 = 0xAD;
const LDA_AX: u8 = 0xBD;
const LDA_AY: u8 = 0xB9;
const STA_A: u8 = 0x8D;
const STA_AX: u8 = 0x9D;
const LDY_A: u8 = 0xAC;
const LDY_AX: u8 = 0xBC;
const STY_A: u8 = 0x8C;
const CMP_A: u8 = 0xCD;
const CMP_AY: u8 = 0xD9;
const AND_AX: u8 = 0x3D;
const ADC_A: u8 = 0x6D;
const ADC_AX: u8 = 0x7D;
const ADC_AY: u8 = 0x79;
const SBC_A: u8 = 0xED;
const SBC_AY: u8 = 0xF9;
const INC_A: u8 = 0xEE;
const INC_AX: u8 = 0xFE;
const DEC_A: u8 = 0xCE;
const DEC_AX: u8 = 0xDE;
const BNE: u8 = 0xD0;
const BEQ: u8 = 0xF0;
const BCC: u8 = 0x90;
const BCS: u8 = 0xB0;
const BMI: u8 = 0x30;
const BPL: u8 = 0x10;

// ---- filter presets ----
struct FilterPreset {
    res_filt: u8,
    mode_vol: u8,
    floor: u8,
    ceil: u8,
    spd_lo: u8,
    spd_hi: u8,
    /// 0 = pluck decay toward floor, 1 = triangle LFO sweep, 2 = one-shot rise to ceil.
    kind: u8,
    init_hi: u8,
}

const F_INTRO_RISE: u8 = 0;
const F_BASS_LP: u8 = 1;
const F_CHORUS_LP: u8 = 2;
const F_BRIDGE_BP: u8 = 3;
const F_BUILD_LP: u8 = 4;

const FILTER_PRESETS: [FilterPreset; 5] = [
    // 0: Intro slow LP rise on voices 1+2 (0x08 -> 0x4C over ~3.5 bars).
    FilterPreset { res_filt: 0x93, mode_vol: 0x1F, floor: 0x08, ceil: 0x4C, spd_lo: 0x42, spd_hi: 0x00, kind: 2, init_hi: 0x08 },
    // 1: Punchy resonant LP on voice 1 (bass pluck decay).
    FilterPreset { res_filt: 0xB1, mode_vol: 0x1F, floor: 0x0C, ceil: 0x70, spd_lo: 0x00, spd_hi: 0x06, kind: 0, init_hi: 0x18 },
    // 2: Brighter resonant LP on voice 1 for chorus energy.
    FilterPreset { res_filt: 0xC1, mode_vol: 0x1F, floor: 0x18, ceil: 0x88, spd_lo: 0x00, spd_hi: 0x05, kind: 0, init_hi: 0x2C },
    // 3: Liquid band-pass LFO sweep on voice 2 for the breakdown.
    FilterPreset { res_filt: 0xC2, mode_vol: 0x2F, floor: 0x10, ceil: 0x52, spd_lo: 0x58, spd_hi: 0x00, kind: 1, init_hi: 0x18 },
    // 4: Tension build LP rise on voices 1+2 (0x12 -> 0x6C over ~3.8 bars).
    FilterPreset { res_filt: 0xB3, mode_vol: 0x1F, floor: 0x12, ceil: 0x6C, spd_lo: 0x4C, spd_hi: 0x00, kind: 2, init_hi: 0x12 },
];

// ---- instruments ----
struct Inst {
    ad: u8,
    sr: u8,
    /// Initial pulse width high nibble (0..15) and sweep step per frame (0 = fixed).
    pw: u8,
    pw_speed: u8,
    /// Release gate when this many frames remain.
    gate_off: u8,
    /// Filter cutoff ($D416) set on note-on when filter kind == 0; 0 = leave alone.
    filter: u8,
    /// Frames before vibrato starts; 0 = off.
    vib_delay: u8,
    /// Vibrato depth scale: 0 = off, 1 = gentle, 2 = full.
    vib_depth: u8,
    /// Per-frame wavetable program: (ctrl, pitch). Pitch bit 7 = absolute note.
    program: &'static [(u8, u8)],
    /// Step index the program loops back to when it reaches the end.
    program_loop: u8,
}

const ABS: u8 = 0x80;

const BASS_PUNCH: u8 = 0;
const BASS_OCT: u8 = 1;
const BASS_DEEP: u8 = 2;
const KICK: u8 = 3;
const SNARE: u8 = 4;
const SNARE_V1: u8 = 5;
const HIHAT: u8 = 6;
const ARP_MIN: u8 = 7;
const ARP_MAJ: u8 = 8;
const ARP_INV: u8 = 9;
const ARP_ADD9: u8 = 10;
const ARP_MIN7: u8 = 11;
const ARP_MAJ7: u8 = 12;
const ARP_DOM7: u8 = 13;
const LEAD_PULSE: u8 = 14;
const LEAD_GLASS: u8 = 15;
const LEAD_SAW: u8 = 16;
const ECHO: u8 = 17;

const NAMES: [&str; 18] = [
    "bass punch",
    "bass oct",
    "bass deep",
    "kick",
    "snare",
    "snare fill",
    "hihat",
    "arp minor",
    "arp major",
    "arp inverted",
    "arp add9",
    "arp min7",
    "arp maj7",
    "arp dom7",
    "lead pulse",
    "lead glass",
    "lead saw",
    "echo",
];

const INSTRUMENTS: [Inst; 18] = [
    // 0: Punchy resonant filtered pulse bass.
    Inst { ad: 0x08, sr: 0x47, pw: 6, pw_speed: 0x2C, gate_off: 1, filter: 0x3C, vib_delay: 0, vib_depth: 0, program: &[(0x41, 0)], program_loop: 0 },
    // 1: Chorus driving bass with a 1-frame octave saw bite.
    Inst { ad: 0x06, sr: 0x87, pw: 5, pw_speed: 0x38, gate_off: 1, filter: 0x5A, vib_delay: 0, vib_depth: 0, program: &[(0x21, 12), (0x41, 0)], program_loop: 1 },
    // 2: Deep warm saw+tri bass for intro, breakdown, and Night Signal.
    Inst { ad: 0x08, sr: 0x97, pw: 8, pw_speed: 0, gate_off: 2, filter: 0x2C, vib_delay: 0, vib_depth: 0, program: &[(0x31, 0)], program_loop: 0 },
    // 3: Kick on voice 1: brief noise click then rapid pulse/tri pitch drop.
    Inst {
        ad: 0x06,
        sr: 0xF5,
        pw: 8,
        pw_speed: 0,
        gate_off: 1,
        filter: 0x74,
        vib_delay: 0,
        vib_depth: 0,
        program: &[(0x81, ABS | 82), (0x41, ABS | 35), (0x11, ABS | 27), (0x11, ABS | 21), (0x10, ABS | 16)],
        program_loop: 4,
    },
    // 4: Snare on voice 2 (unfiltered in groove): noise crack, tonal body, noise rattle.
    Inst {
        ad: 0x06,
        sr: 0xD6,
        pw: 8,
        pw_speed: 0,
        gate_off: 1,
        filter: 0,
        vib_delay: 0,
        vib_depth: 0,
        program: &[(0x81, ABS | 86), (0x41, ABS | 45), (0x81, ABS | 82), (0x81, ABS | 78), (0x80, ABS | 74)],
        program_loop: 4,
    },
    // 5: Snare on voice 1 (for fills): opens the filter so the noise snaps through.
    Inst {
        ad: 0x06,
        sr: 0xD6,
        pw: 8,
        pw_speed: 0,
        gate_off: 1,
        filter: 0xD0,
        vib_delay: 0,
        vib_depth: 0,
        program: &[(0x81, ABS | 86), (0x41, ABS | 45), (0x81, ABS | 82), (0x81, ABS | 78), (0x80, ABS | 74)],
        program_loop: 4,
    },
    // 6: Crisp closed hi-hat on voice 2.
    Inst { ad: 0x03, sr: 0x04, pw: 8, pw_speed: 0, gate_off: 1, filter: 0, vib_delay: 0, vib_depth: 0, program: &[(0x81, ABS | 96), (0x80, ABS | 94)], program_loop: 1 },
    // 7..9: Three-note pulse arpeggio stabs (kept light so the warm lower-octave lead floats cleanly on top).
    Inst { ad: 0x03, sr: 0x45, pw: 4, pw_speed: 0x3A, gate_off: 2, filter: 0, vib_delay: 0, vib_depth: 0, program: &[(0x41, 0), (0x41, 3), (0x41, 7)], program_loop: 0 },
    Inst { ad: 0x03, sr: 0x45, pw: 4, pw_speed: 0x3A, gate_off: 2, filter: 0, vib_delay: 0, vib_depth: 0, program: &[(0x41, 0), (0x41, 4), (0x41, 7)], program_loop: 0 },
    Inst { ad: 0x03, sr: 0x45, pw: 4, pw_speed: 0x3A, gate_off: 2, filter: 0, vib_delay: 0, vib_depth: 0, program: &[(0x41, 0), (0x41, 5), (0x41, 9)], program_loop: 0 },
    // 10..13: Lush 4-note shimmering combined (saw+pulse $61) chords for intro, breakdown, and Night Signal.
    Inst { ad: 0x15, sr: 0xC7, pw: 6, pw_speed: 0x24, gate_off: 3, filter: 0, vib_delay: 0, vib_depth: 0, program: &[(0x61, 0), (0x61, 4), (0x61, 7), (0x61, 14)], program_loop: 0 },
    Inst { ad: 0x15, sr: 0xC7, pw: 6, pw_speed: 0x24, gate_off: 3, filter: 0, vib_delay: 0, vib_depth: 0, program: &[(0x61, 0), (0x61, 3), (0x61, 7), (0x61, 10)], program_loop: 0 },
    Inst { ad: 0x15, sr: 0xC7, pw: 6, pw_speed: 0x24, gate_off: 3, filter: 0, vib_delay: 0, vib_depth: 0, program: &[(0x61, 0), (0x61, 4), (0x61, 7), (0x61, 11)], program_loop: 0 },
    Inst { ad: 0x15, sr: 0xC7, pw: 6, pw_speed: 0x24, gate_off: 3, filter: 0, vib_delay: 0, vib_depth: 0, program: &[(0x61, 0), (0x61, 4), (0x61, 7), (0x61, 10)], program_loop: 0 },
    // 14: Warm singing PWM pulse lead (octave down, long sustained holds with gentle delayed vibrato).
    Inst { ad: 0x15, sr: 0xC8, pw: 5, pw_speed: 0x16, gate_off: 1, filter: 0, vib_delay: 14, vib_depth: 1, program: &[(0x41, 0)], program_loop: 0 },
    // 15: Creamy 8580 saw+pulse ($61) lead with full sustain and gentle PWM.
    Inst { ad: 0x05, sr: 0xF8, pw: 6, pw_speed: 0x1C, gate_off: 1, filter: 0, vib_delay: 12, vib_depth: 1, program: &[(0x61, 0)], program_loop: 0 },
    // 16: Bold sustained sawtooth lead for solo and climax.
    Inst { ad: 0x04, sr: 0xD8, pw: 8, pw_speed: 0, gate_off: 1, filter: 0, vib_delay: 10, vib_depth: 1, program: &[(0x21, 0)], program_loop: 0 },
    // 17: Soft glassy tri+pulse ($51) echo reply for single-voice delay effects.
    Inst { ad: 0x15, sr: 0x57, pw: 6, pw_speed: 0x18, gate_off: 1, filter: 0, vib_delay: 0, vib_depth: 0, program: &[(0x51, 0)], program_loop: 0 },
];

// ---- score builder ----
struct Voice {
    bytes: Vec<u8>,
    /// Written notes for score tests: (start_frame, inst, note_c0, total_frames).
    notes: Vec<(u32, u8, u8, u32)>,
    inst: Option<u8>,
    frames: u32,
    loop_at: usize,
    loop_frames: u32,
}

impl Voice {
    fn new() -> Self {
        Voice { bytes: Vec::new(), notes: Vec::new(), inst: None, frames: 0, loop_at: 0, loop_frames: 0 }
    }
    fn set_filter(&mut self, preset: u8) {
        assert!(preset < FILTER_PRESETS.len() as u8);
        self.bytes.push(0xC0 | preset);
    }
    fn set_inst(&mut self, inst: u8) {
        assert!(inst < INSTRUMENTS.len() as u8);
        if self.inst != Some(inst) {
            self.bytes.push(0x80 | inst);
            self.inst = Some(inst);
        }
    }
    fn emit_timed(&mut self, first: u8, scoop_note: Option<u8>, steps: u32) {
        let mut frames = steps * STEP;
        self.frames += frames;
        let mut first_chunk = true;
        while frames > 0 {
            let n = frames.min(240);
            if first_chunk {
                if let Some(note) = scoop_note {
                    self.bytes.extend_from_slice(&[0x62, note, n as u8]);
                } else {
                    self.bytes.extend_from_slice(&[first, n as u8]);
                }
                first_chunk = false;
            } else {
                let cont = if first == 0x60 { 0x60 } else { 0x61 };
                self.bytes.extend_from_slice(&[cont, n as u8]);
            }
            frames -= n;
        }
    }
    fn note(&mut self, inst: u8, note: u8, steps: u32) {
        assert!(note < 0x60);
        self.set_inst(inst);
        self.notes.push((self.frames, inst, note, steps * STEP));
        self.emit_timed(note, None, steps);
    }
    fn scoop(&mut self, inst: u8, note: u8, steps: u32) {
        assert!(note < 0x60);
        self.set_inst(inst);
        self.notes.push((self.frames, inst, note, steps * STEP));
        self.emit_timed(note, Some(note), steps);
    }
    fn rest(&mut self, steps: u32) {
        self.emit_timed(0x60, None, steps);
    }
    fn mark_loop(&mut self) {
        self.loop_at = self.bytes.len();
        self.loop_frames = self.frames;
        self.inst = None;
    }
}

/// Parse note names like "D5", "Bb4", "C#5", "R" (rest) to C0 = 0.
fn pitch(name: &str) -> Option<u8> {
    if name == "R" {
        return None;
    }
    let b = name.as_bytes();
    let base: i32 = match b[0] {
        b'C' => 0,
        b'D' => 2,
        b'E' => 4,
        b'F' => 5,
        b'G' => 7,
        b'A' => 9,
        b'B' => 11,
        _ => panic!("bad note {name}"),
    };
    let (acc, idx) = match b[1] {
        b'#' => (1, 2),
        b'b' => (-1, 2),
        _ => (0, 1),
    };
    let octave = (b[idx] - b'0') as i32;
    let n = octave * 12 + base + acc;
    assert!((0..0x60).contains(&n), "note out of range: {name}");
    Some(n as u8)
}

/// Emit a multi-bar melody section where `T:n` ties directly onto the previous note across
/// barlines so sustained notes hold continuously without a gate hiccup.
/// Prefix '~' scoops subtly up into the note; '.' plays a soft echo.
fn melody_section(v: &mut Voice, bars: &[(u8, &str)]) {
    enum MelEv {
        Rest(u32),
        Note { inst: u8, pitch: u8, scoop: bool, steps: u32 },
    }
    let mut events: Vec<MelEv> = Vec::new();
    for &(inst, line) in bars {
        let mut total = 0u32;
        for tok in line.split_whitespace() {
            let (raw, len_str) = tok.split_once(':').unwrap_or_else(|| panic!("bad token {tok}"));
            let steps: u32 = len_str.parse().unwrap();
            total += steps;
            if raw == "R" {
                events.push(MelEv::Rest(steps));
            } else if raw == "T" {
                match events.last_mut() {
                    Some(MelEv::Note { steps: prev, .. }) => *prev += steps,
                    _ => panic!("tie T:{steps} has no preceding note in: {line}"),
                }
            } else {
                let first = raw.as_bytes()[0];
                let (use_inst, scoop, p) = if first == b'~' {
                    (inst, true, pitch(&raw[1..]).unwrap())
                } else if first == b'.' {
                    (ECHO, false, pitch(&raw[1..]).unwrap())
                } else {
                    (inst, false, pitch(raw).unwrap())
                };
                events.push(MelEv::Note { inst: use_inst, pitch: p, scoop, steps });
            }
        }
        assert_eq!(total, 16, "bar must be 16 sixteenths: {line}");
    }
    for ev in events {
        match ev {
            MelEv::Rest(steps) => v.rest(steps),
            MelEv::Note { inst, pitch, scoop: true, steps } => v.scoop(inst, pitch, steps),
            MelEv::Note { inst, pitch, scoop: false, steps } => v.note(inst, pitch, steps),
        }
    }
}

// Chords: (bass_root_c0, arp_root_c0, arp_3note_inst, arp_4note_inst).
#[derive(Clone, Copy)]
struct Chord {
    bass: u8,
    arp_root: u8,
    tri: u8,
    tet: u8,
}

const DM: Chord = Chord { bass: 26, arp_root: 50, tri: ARP_MIN, tet: ARP_MIN7 }; // D2, D4 (D-F-A / D-F-A-C)
const BB: Chord = Chord { bass: 22, arp_root: 46, tri: ARP_MAJ, tet: ARP_MAJ7 }; // Bb1, Bb3 (Bb-D-F / Bb-D-F-A)
const F_MAJ: Chord = Chord { bass: 17, arp_root: 48, tri: ARP_INV, tet: ARP_ADD9 }; // F1, C4 (C-F-A 2nd inv)
const F_TET: Chord = Chord { bass: 17, arp_root: 41, tri: ARP_MAJ, tet: ARP_MAJ7 }; // F1, F3 (F-A-C-E)
const C_MAJ: Chord = Chord { bass: 24, arp_root: 48, tri: ARP_MAJ, tet: ARP_ADD9 }; // C2, C4 (C-E-G / C-E-G-D)
const GM: Chord = Chord { bass: 19, arp_root: 43, tri: ARP_MIN, tet: ARP_MIN7 }; // G1, G3 (G-Bb-D / G-Bb-D-F)
const A_MAJ: Chord = Chord { bass: 21, arp_root: 45, tri: ARP_MAJ, tet: ARP_DOM7 }; // A1, A3 (A-C#-E / A-C#-E-G)

/// Bass patterns on voice 1 (16 sixteenths).
/// 'K' = kick, 'S' = snare fill, '0' = root, '1' = +12, '5' = +7, '7' = +10, '-' = rest.
fn bass_bar(v: &mut Voice, inst: u8, root: u8, pattern: &str) {
    let mut total = 0u32;
    for tok in pattern.split_whitespace() {
        let ch = tok.as_bytes()[0] as char;
        let steps: u32 = tok[1..].parse().unwrap();
        total += steps;
        match ch {
            'K' => v.note(KICK, 0, steps),
            'S' => v.note(SNARE_V1, 0, steps),
            '0' => v.note(inst, root, steps),
            '1' => v.note(inst, root + 12, steps),
            '5' => v.note(inst, root + 7, steps),
            '7' => v.note(inst, root + 10, steps),
            '-' => v.rest(steps),
            _ => panic!("bad bass token {tok}"),
        }
    }
    assert_eq!(total, 16, "bass bar must be 16 sixteenths: {pattern}");
}

/// Voice 2 rhythm & arpeggio bar (16 sixteenths).
/// 'S' = snare, 'h' = hihat, 'a' = 3-note arp, '4' = 4-note shimmer arp, '-' = rest.
fn mid_bar(v: &mut Voice, ch: Chord, lift: u8, pattern: &str) {
    let mut total = 0u32;
    for tok in pattern.split_whitespace() {
        let c = tok.as_bytes()[0] as char;
        let steps: u32 = tok[1..].parse().unwrap();
        total += steps;
        match c {
            'S' => v.note(SNARE, 0, steps),
            'h' => v.note(HIHAT, 0, steps),
            'a' => v.note(ch.tri, ch.arp_root + lift, steps),
            '4' => v.note(ch.tet, ch.arp_root + lift, steps),
            '-' => v.rest(steps),
            _ => panic!("bad mid token {tok}"),
        }
    }
    assert_eq!(total, 16, "mid bar must be 16 sixteenths: {pattern}");
}

/// Subsong 1: "Neon Drift" (56 bars, 8-bar intro then 48-bar loop).
fn subsong_main() -> [Voice; 3] {
    let (mut v1, mut v2, mut v3) = (Voice::new(), Voice::new(), Voice::new());

    // ---- Intro (Bars 1-8) ----
    // Bars 1-4: slow LP filter sweep rising over pulsing deep bass and 4-note shimmering chords.
    v1.set_filter(F_INTRO_RISE);
    let intro_chords_a = [DM, BB, C_MAJ, A_MAJ];
    let intro_mel_a = [
        (LEAD_PULSE, "R:16"),
        (LEAD_PULSE, "R:4 .F4:8 .D4:4"),
        (LEAD_PULSE, "R:4 .G4:6 .E4:6"),
        (LEAD_PULSE, "R:4 .E4:6 .C#4:6"),
    ];
    for i in 0..4 {
        let ch = intro_chords_a[i];
        bass_bar(&mut v1, BASS_DEEP, ch.bass, "02 12 02 12 02 12 02 52");
        mid_bar(&mut v2, ch, 0, "48 48");
    }
    melody_section(&mut v3, &intro_mel_a);

    // Bars 5-8: beat kicks in, resonant LP bass punch.
    v1.set_filter(F_BASS_LP);
    let intro_chords_b = [DM, BB, GM, A_MAJ];
    let intro_mel_b = [
        (LEAD_PULSE, "R:4 A3:2 D4:10"),
        (LEAD_PULSE, "T:4 F4:6 D4:6"),
        (LEAD_PULSE, "T:2 G4:6 F4:2 D4:6"),
        (LEAD_PULSE, "E4:10 C#4:6"),
    ];
    for i in 0..4 {
        let ch = intro_chords_b[i];
        let bpat = if i == 3 {
            "K1 01 11 01 K1 01 11 01 K1 01 11 01 K1 S1 S1 K1"
        } else {
            "K1 01 11 01 01 11 01 51 K1 01 11 01 01 11 51 11"
        };
        let mpat = if i == 3 {
            "a2 h2 S2 a2 a2 h2 S1 h1 S1 S1"
        } else {
            "a2 h2 S2 a2 a2 h2 S2 a2"
        };
        bass_bar(&mut v1, BASS_PUNCH, ch.bass, bpat);
        mid_bar(&mut v2, ch, 0, mpat);
    }
    melody_section(&mut v3, &intro_mel_b);

    // ---- Loop point (Bar 9) ----
    for v in [&mut v1, &mut v2, &mut v3] {
        v.mark_loop();
    }

    // ---- Section A: Main Theme (Bars 9-16) ----
    v1.set_filter(F_BASS_LP);
    let verse_chords = [DM, BB, GM, A_MAJ, DM, C_MAJ, BB, A_MAJ];
    let verse_mel = [
        (LEAD_PULSE, "R:4 D4:2 A4:10"),
        (LEAD_PULSE, "G4:2 F4:6 D4:8"),
        (LEAD_PULSE, "T:4 Bb3:2 G4:6 F4:4"),
        (LEAD_PULSE, "E4:10 .E4:2 C#4:4"),
        (LEAD_PULSE, "R:4 D4:2 A4:6 C5:4"),
        (LEAD_PULSE, "T:4 G4:4 E4:8"),
        (LEAD_PULSE, "F4:8 D4:4 F4:4"),
        (LEAD_PULSE, "E4:12 R:4"),
    ];
    for bar in 0..8 {
        let ch = verse_chords[bar];
        let bpat = match bar {
            7 => "K1 01 11 01 01 11 01 51 K1 01 11 01 K1 S1 S1 K1",
            b if b % 2 == 1 => "K1 01 11 01 01 K1 01 11 K1 01 11 01 01 11 51 11",
            _ => "K1 01 11 01 01 11 01 51 K1 01 11 01 01 11 01 11",
        };
        let mpat = match bar {
            7 => "a3 h1 S2 a2 a2 h2 S1 h1 S2",
            b if b % 2 == 1 => "a3 h1 S2 a2 h2 a2 S2 a2",
            _ => "a3 h1 S2 a2 a2 h2 S2 h2",
        };
        bass_bar(&mut v1, BASS_PUNCH, ch.bass, bpat);
        mid_bar(&mut v2, ch, 0, mpat);
    }
    melody_section(&mut v3, &verse_mel);

    // ---- Section A': Main Theme Lift with Saw+Pulse Glass Lead (Bars 17-24) ----
    let lift_mel = [
        (LEAD_GLASS, "R:2 F4:2 ~A4:8 D5:4"),
        (LEAD_GLASS, "T:4 C5:2 Bb4:6 F4:4"),
        (LEAD_GLASS, "G4:8 Bb4:4 D5:4"),
        (LEAD_GLASS, "C#5:8 A4:4 E4:4"),
        (LEAD_GLASS, "R:2 D4:2 ~A4:6 C5:2 D5:4"),
        (LEAD_GLASS, "C5:8 G4:4 E4:4"),
        (LEAD_GLASS, "F4:6 D4:2 Bb4:4 F4:4"),
        (LEAD_GLASS, "E4:8 A4:6 R:2"),
    ];
    for bar in 0..8 {
        let ch = verse_chords[bar];
        let bpat = if bar == 7 {
            "K1 01 11 01 K1 01 11 51 K1 01 S1 01 K1 S1 S1 S1"
        } else if bar % 2 == 1 {
            "K1 01 11 01 01 K1 11 01 K1 01 11 51 01 11 51 11"
        } else {
            "K1 01 11 01 01 11 01 51 K1 01 11 01 01 11 51 11"
        };
        let mpat = if bar == 7 {
            "a2 h2 S2 a2 a2 S2 S1 S1 S2"
        } else {
            "a2 h2 S2 a2 a3 h1 S2 a2"
        };
        bass_bar(&mut v1, BASS_PUNCH, ch.bass, bpat);
        mid_bar(&mut v2, ch, 0, mpat);
    }
    melody_section(&mut v3, &lift_mel);

    // ---- Section B: Chorus "Neon Horizon" (Bars 25-32) ----
    v1.set_filter(F_CHORUS_LP);
    let chorus_chords = [BB, F_MAJ, C_MAJ, DM, BB, C_MAJ, DM, A_MAJ];
    let chorus_mel = [
        (LEAD_GLASS, "R:2 F4:2 ~D5:8 C5:2 Bb4:2"),
        (LEAD_GLASS, "A4:8 C5:4 A4:4"),
        (LEAD_GLASS, "G4:10 E4:2 G4:4"),
        (LEAD_GLASS, "A4:10 F4:2 D4:4"),
        (LEAD_GLASS, "R:2 F4:2 ~D5:8 F5:4"),
        (LEAD_GLASS, "E5:8 C5:4 G4:4"),
        (LEAD_GLASS, "A4:6 D5:6 C5:4"),
        (LEAD_GLASS, "A4:8 E4:4 R:4"),
    ];
    for bar in 0..8 {
        let ch = chorus_chords[bar];
        let bpat = if bar == 7 {
            "K1 01 11 01 01 11 01 51 K1 01 11 01 02 -2"
        } else if bar % 2 == 0 {
            "K1 01 11 01 K1 01 11 01 K1 01 11 01 01 11 51 11"
        } else {
            "K1 01 11 01 01 K1 11 01 K1 01 11 51 01 11 01 11"
        };
        let mpat = if bar == 7 {
            "a2 h2 S2 a2 a4 -4"
        } else {
            "a2 h2 S2 a2 h2 a2 S2 a2"
        };
        bass_bar(&mut v1, BASS_OCT, ch.bass, bpat);
        mid_bar(&mut v2, ch, 12, mpat);
    }
    melody_section(&mut v3, &chorus_mel);

    // ---- Section C: Zero-G Breakdown & Saw Build (Bars 33-40) ----
    // Bars 33-36: Band-pass LFO sweep on voice 2's 4-note chords, drums out, spacious sustained lead.
    v1.set_filter(F_BRIDGE_BP);
    let bridge_chords_a = [GM, DM, C_MAJ, F_TET];
    let bridge_mel_a = [
        (LEAD_PULSE, "R:4 Bb4:8 G4:4"),
        (LEAD_PULSE, "A4:10 F4:6"),
        (LEAD_PULSE, "G4:8 E4:4 G4:4"),
        (LEAD_PULSE, "A4:12 .A4:4"),
    ];
    for i in 0..4 {
        let ch = bridge_chords_a[i];
        bass_bar(&mut v1, BASS_DEEP, ch.bass, "04 14 04 54");
        mid_bar(&mut v2, ch, 0, "48 48");
    }
    melody_section(&mut v3, &bridge_mel_a);

    // Bars 37-40: Rising LP sweep on V1+V2, driving kicks + snare build, bold sawtooth lead!
    v1.set_filter(F_BUILD_LP);
    let bridge_chords_b = [GM, BB, C_MAJ, A_MAJ];
    let bridge_mel_b = [
        (LEAD_SAW, "R:2 G4:2 ~D5:8 Bb4:4"),
        (LEAD_SAW, "T:2 D5:6 F5:8"),
        (LEAD_SAW, "E5:8 D5:2 C5:2 G4:4"),
        (LEAD_SAW, "A4:6 C#5:4 E5:6"),
    ];
    for i in 0..4 {
        let ch = bridge_chords_b[i];
        let bpat = match i {
            0 | 1 => "K1 01 11 01 K1 01 11 01 K1 01 11 01 K1 01 11 51",
            2 => "K1 01 K1 01 K1 01 K1 01 K1 01 K1 01 K1 01 11 51",
            _ => "K1 01 K1 01 K1 01 K1 01 K1 S1 K1 S1 S1 S1 S1 S1",
        };
        let mpat = match i {
            0 | 1 => "a2 h2 S2 a2 a2 h2 S2 a2",
            2 => "a2 h2 S2 a2 a2 S2 a2 S2",
            _ => "a2 S2 a2 S2 S1 S1 S1 S1 S1 S1 S1 S1",
        };
        bass_bar(&mut v1, BASS_PUNCH, ch.bass, bpat);
        mid_bar(&mut v2, ch, 0, mpat);
    }
    melody_section(&mut v3, &bridge_mel_b);

    // ---- Section D: Final Chorus & Climax (Bars 41-48) ----
    v1.set_filter(F_CHORUS_LP);
    let climax_chords = [BB, F_MAJ, C_MAJ, DM, BB, C_MAJ, GM, A_MAJ];
    let climax_mel = [
        (LEAD_GLASS, "R:2 F4:2 ~D5:8 C5:2 Bb4:2"),
        (LEAD_GLASS, "A4:6 C5:6 F5:4"),
        (LEAD_GLASS, "E5:8 C5:4 G4:4"),
        (LEAD_GLASS, "A4:8 F4:4 D4:4"),
        (LEAD_SAW, "R:2 Bb4:2 ~D5:6 F5:6"),
        (LEAD_SAW, "E5:6 G5:6 E5:4"),
        (LEAD_SAW, "D5:8 Bb4:4 G4:4"),
        (LEAD_SAW, "A4:8 E4:4 C#4:4"),
    ];
    for bar in 0..8 {
        let ch = climax_chords[bar];
        let bpat = if bar == 7 {
            "K1 01 11 01 K1 01 11 01 K1 01 11 51 K1 S1 S1 K1"
        } else if bar % 2 == 0 {
            "K1 01 11 01 K1 01 11 01 K1 01 11 01 01 11 51 11"
        } else {
            "K1 01 11 01 01 K1 11 01 K1 01 11 51 01 11 51 11"
        };
        let mpat = if bar == 7 {
            "a2 h2 S2 a2 a2 S2 S1 h1 S2"
        } else {
            "a2 h2 S2 a2 h2 a2 S2 a2"
        };
        bass_bar(&mut v1, BASS_OCT, ch.bass, bpat);
        mid_bar(&mut v2, ch, 12, mpat);
    }
    melody_section(&mut v3, &climax_mel);

    // ---- Section E: Outro Turnaround (Bars 49-56) ----
    v1.set_filter(F_BASS_LP);
    let outro_chords = [DM, BB, C_MAJ, DM, GM, F_MAJ, C_MAJ, A_MAJ];
    let outro_mel = [
        (LEAD_PULSE, "D4:8 .D4:4 A4:4"),
        (LEAD_PULSE, "F4:8 .F4:4 D4:4"),
        (LEAD_PULSE, "E4:8 .E4:4 G4:4"),
        (LEAD_PULSE, "A4:8 .A4:4 F4:4"),
        (LEAD_PULSE, "G4:8 Bb4:4 D5:4"),
        (LEAD_PULSE, "C5:8 A4:4 F4:4"),
        (LEAD_PULSE, "G4:8 E4:4 C4:4"),
        (LEAD_PULSE, "E4:10 .E4:2 R:4"),
    ];
    for bar in 0..8 {
        let ch = outro_chords[bar];
        let bpat = if bar == 7 {
            "K1 01 11 01 01 11 01 51 K1 01 11 01 K1 S1 S1 K1"
        } else {
            "K1 01 11 01 01 11 01 51 K1 01 11 01 01 11 01 11"
        };
        let mpat = if bar == 7 {
            "a2 h2 S2 a2 a2 h2 S1 h1 S2"
        } else {
            "a3 h1 S2 a2 h2 a2 S2 h2"
        };
        bass_bar(&mut v1, BASS_PUNCH, ch.bass, bpat);
        mid_bar(&mut v2, ch, 0, mpat);
    }
    melody_section(&mut v3, &outro_mel);

    assert!(v1.frames == v2.frames && v2.frames == v3.frames, "voices must match in length");
    [v1, v2, v3]
}

// ---- 6502 player assembly ----
fn player(voices: &[Voice; 3]) -> Vec<u8> {
    let mut a = Asm { out: Vec::new(), labels: HashMap::new(), fixes: Vec::new() };
    a.jmp("init");
    a.jmp("play");

    // ---- init: silence SID and point each voice at its stream ----
    a.label("init");
    a.b(&[0xA2, 0x18, 0xA9, 0x00]); // ldx #$18 ; lda #0
    a.label("clr");
    a.b(&[0x9D, 0x00, 0xD4, 0xCA]); // sta $d400,x ; dex
    a.br(BPL, "clr");

    a.b(&[0xA2, 0x02]); // ldx #2
    a.label("i_v");
    a.abs(LDA_AX, "s_lo");
    a.abs(STA_AX, "ptrlo");
    a.abs(LDA_AX, "s_hi");
    a.abs(STA_AX, "ptrhi");
    a.b(&[0xA9, 0x01]);
    a.abs(STA_AX, "dur");
    a.b(&[0xA9, 0x00]);
    for v in ["inst", "note", "pstep", "vibt", "vibp", "pwlo", "pwdir", "scoop"] {
        a.abs(STA_AX, v);
    }
    a.b(&[0xA9, 0x08]);
    a.abs(STA_AX, "pwhi");
    a.b(&[0xA9, 0xFE]);
    a.abs(STA_AX, "gmask");
    a.b(&[0xCA]);
    a.br(BPL, "i_v");

    // Default filter state (overridden on frame 0 by the song's filter command).
    a.b(&[0xA9, 0x00]);
    for v in ["fcut_lo", "fdir", "fkind", "fspd_lo"] {
        a.abs(STA_A, v);
    }
    a.b(&[0xA9, 0x10]);
    a.abs(STA_A, "fcut_hi");
    a.b(&[0xA9, 0x0C]);
    a.abs(STA_A, "ffloor");
    a.b(&[0xA9, 0x60]);
    a.abs(STA_A, "fceil");
    a.b(&[0xA9, 0x06]);
    a.abs(STA_A, "fspd_hi");
    a.b(&[0xA9, 0xB1, 0x8D, 0x17, 0xD4, 0xA9, 0x1F, 0x8D, 0x18, 0xD4, 0x60]);

    // ---- play: once per 50 Hz frame ----
    a.label("play");
    a.b(&[0xA2, 0x02]); // ldx #2
    a.label("vloop");
    a.abs(DEC_AX, "dur");
    a.br(BEQ, "readev");
    a.jmp("noevent");

    // Read stream commands until a timed event.
    a.label("readev");
    a.abs(LDA_AX, "ptrlo");
    a.b(&[0x85, 0xFB]);
    a.abs(LDA_AX, "ptrhi");
    a.b(&[0x85, 0xFC, 0xA0, 0x00]); // sta $fc ; ldy #0
    a.label("rd");
    a.b(&[0xB1, 0xFB, 0xC9, 0xFF]); // lda ($fb),y ; cmp #$ff
    a.br(BNE, "not_jmp");
    a.jmp("jump");
    a.label("not_jmp");
    a.b(&[0xC9, 0xC0]);
    a.br(BCC, "not_filt");
    a.jmp("setfilt");
    a.label("not_filt");
    a.b(&[0xC9, 0x80]);
    a.br(BCS, "setinst");
    a.b(&[0xC9, 0x62]);
    a.br(BEQ, "scoop_ev");

    // Regular 2-byte event: code ($00..$61), dur.
    a.b(&[0x48, 0xC8, 0xB1, 0xFB]); // pha ; iny ; lda ($fb),y
    a.abs(STA_AX, "dur");
    a.b(&[0xC8, 0x98, 0x18, 0x65, 0xFB]); // iny ; tya ; clc ; adc $fb
    a.abs(STA_AX, "ptrlo");
    a.b(&[0xA5, 0xFC, 0x69, 0x00]); // lda $fc ; adc #0
    a.abs(STA_AX, "ptrhi");
    a.b(&[0x68, 0xC9, 0x61]); // pla ; cmp #$61 (tie)
    a.br(BEQ, "to_frame");
    a.b(&[0xC9, 0x60]); // rest?
    a.br(BEQ, "is_rest");
    a.jmp("noteon_plain");
    a.label("is_rest");
    a.b(&[0xA9, 0xFE]);
    a.abs(STA_AX, "gmask");
    a.label("to_frame");
    a.jmp("frame");

    // 3-byte scooped note: $62, note, dur.
    a.label("scoop_ev");
    a.b(&[0xC8, 0xB1, 0xFB, 0x48]); // iny ; lda ($fb),y ; pha (note)
    a.b(&[0xC8, 0xB1, 0xFB]); // iny ; lda ($fb),y (dur)
    a.abs(STA_AX, "dur");
    a.b(&[0xC8, 0x98, 0x18, 0x65, 0xFB]);
    a.abs(STA_AX, "ptrlo");
    a.b(&[0xA5, 0xFC, 0x69, 0x00]);
    a.abs(STA_AX, "ptrhi");
    a.b(&[0xA9, 0x03]);
    a.abs(STA_AX, "scoop");
    a.b(&[0x68]); // pla (note)
    a.jmp("noteon");

    a.label("setinst");
    a.b(&[0x29, 0x1F]);
    a.abs(STA_AX, "inst");
    a.b(&[0xC8]);
    a.br(BNE, "rd");

    a.label("setfilt");
    a.b(&[0x29, 0x07]);
    a.abs(STY_A, "tsave");
    a.b(&[0xA8]); // tay
    a.abs(LDA_AY, "f_res");
    a.b(&[0x8D, 0x17, 0xD4]);
    a.abs(LDA_AY, "f_mode");
    a.b(&[0x8D, 0x18, 0xD4]);
    a.abs(LDA_AY, "f_floor");
    a.abs(STA_A, "ffloor");
    a.abs(LDA_AY, "f_ceil");
    a.abs(STA_A, "fceil");
    a.abs(LDA_AY, "f_slo");
    a.abs(STA_A, "fspd_lo");
    a.abs(LDA_AY, "f_shi");
    a.abs(STA_A, "fspd_hi");
    a.abs(LDA_AY, "f_kind");
    a.abs(STA_A, "fkind");
    a.abs(LDA_AY, "f_init");
    a.abs(STA_A, "fcut_hi");
    a.b(&[0xA9, 0x00]);
    a.abs(STA_A, "fcut_lo");
    a.abs(STA_A, "fdir");
    a.abs(LDY_A, "tsave");
    a.b(&[0xC8]);
    a.jmp("rd");

    a.label("jump");
    // iny ; lda ($fb),y ; pha ; iny ; lda ($fb),y ; sta $fc ; pla ; sta $fb ; ldy #0
    a.b(&[0xC8, 0xB1, 0xFB, 0x48, 0xC8, 0xB1, 0xFB, 0x85, 0xFC, 0x68, 0x85, 0xFB, 0xA0, 0x00]);
    a.jmp("rd");

    a.label("noteon_plain");
    a.b(&[0x48, 0xA9, 0x00]);
    a.abs(STA_AX, "scoop");
    a.b(&[0x68]);

    a.label("noteon");
    a.abs(STA_AX, "note");
    a.b(&[0xA9, 0xFF]);
    a.abs(STA_AX, "gmask");
    a.b(&[0xA9, 0x00]);
    for v in ["vibt", "vibp", "pwlo", "pwdir"] {
        a.abs(STA_AX, v);
    }
    a.abs(LDY_AX, "inst");
    // On a scooped note, start at the sustained program loop step (no octave flick during a bend).
    a.abs(LDA_AX, "scoop");
    a.br(BEQ, "pstep_zero");
    a.abs(LDA_AY, "i_ploop");
    a.jmp("pstep_set");
    a.label("pstep_zero");
    a.b(&[0xA9, 0x00]);
    a.label("pstep_set");
    a.abs(STA_AX, "pstep");
    a.abs(LDA_AY, "i_pw");
    a.abs(STA_AX, "pwhi");
    a.abs(LDA_AY, "i_ad");
    a.b(&[0x48]);
    a.abs(LDA_AY, "i_sr");
    a.b(&[0x48]);
    a.abs(LDY_AX, "regoff");
    a.b(&[0x68, 0x99, 0x06, 0xD4, 0x68, 0x99, 0x05, 0xD4]);
    // Trigger filter pluck only when in pluck-decay mode (fkind == 0).
    a.abs(LDA_A, "fkind");
    a.br(BNE, "frame");
    a.abs(LDY_AX, "inst");
    a.abs(LDA_AY, "i_filt");
    a.br(BEQ, "frame");
    a.abs(STA_A, "fcut_hi");
    a.b(&[0xA9, 0x00]);
    a.abs(STA_A, "fcut_lo");
    a.jmp("frame");

    // No event this frame: release gate when dur == gate_off.
    a.label("noevent");
    a.abs(LDY_AX, "inst");
    a.abs(LDA_AX, "dur");
    a.abs(CMP_AY, "i_goff");
    a.br(BNE, "frame");
    a.b(&[0xA9, 0xFE]);
    a.abs(STA_AX, "gmask");

    // ---- per-frame wavetable, pitch, scoop, vibrato, PWM, SID writes ----
    a.label("frame");
    a.abs(LDY_AX, "inst");
    a.abs(LDA_AY, "i_plo");
    a.b(&[0x85, 0xFD]);
    a.abs(LDA_AY, "i_phi");
    a.b(&[0x85, 0xFE]);
    a.abs(LDY_AX, "pstep");
    a.label("pg");
    a.b(&[0xB1, 0xFD]);
    a.br(BNE, "pgok");
    a.b(&[0xC8, 0xB1, 0xFD, 0xA8]);
    a.jmp("pg");
    a.label("pgok");
    a.abs(AND_AX, "gmask");
    a.abs(STA_A, "tctrl");
    a.b(&[0xC8, 0xB1, 0xFD]);
    a.abs(STA_A, "tpitch");
    a.b(&[0xC8, 0x98]);
    a.abs(STA_AX, "pstep");

    a.abs(LDA_A, "tpitch");
    a.br(BMI, "pabs");
    a.b(&[0x18]);
    a.abs(ADC_AX, "note");
    a.jmp("pgot");
    a.label("pabs");
    a.b(&[0x29, 0x7F]);
    a.label("pgot");
    a.b(&[0xA8]);
    a.abs(LDA_AY, "freqlo");
    a.abs(STA_A, "tflo");
    a.abs(LDA_AY, "freqhi");
    a.abs(STA_A, "tfhi");
    a.abs(STA_A, "td"); // pitch bend unit = freq / 256 (~6.7 cents)

    // Pitch scoop: bends up from below target on first 3 frames of scooped notes.
    a.abs(LDY_AX, "scoop");
    a.br(BEQ, "noscoop");
    a.abs(LDA_AY, "scooptab");
    a.b(&[0xA8]); // y = units of td to subtract
    a.label("scloop");
    a.b(&[0x38]);
    a.abs(LDA_A, "tflo");
    a.abs(SBC_A, "td");
    a.abs(STA_A, "tflo");
    a.br(BCS, "sc1");
    a.abs(DEC_A, "tfhi");
    a.label("sc1");
    a.b(&[0x88]);
    a.br(BNE, "scloop");
    a.abs(DEC_AX, "scoop");
    a.label("noscoop");

    // 5 Hz vibrato (10-frame table) with delay and depth (1 = gentle, 2 = full).
    a.abs(LDY_AX, "inst");
    a.abs(LDA_AY, "i_vdel");
    a.br(BEQ, "novib");
    a.abs(LDA_AX, "vibt");
    a.abs(CMP_AY, "i_vdel");
    a.br(BCC, "novib");
    a.abs(LDA_AY, "i_vdep");
    a.abs(STA_A, "tvdep");
    a.abs(LDY_AX, "vibp");
    a.abs(LDA_AY, "vibtab");
    a.b(&[0xC8, 0xC0, 0x0A]); // iny ; cpy #10
    a.br(BNE, "vkeep");
    a.b(&[0xA0, 0x00]); // ldy #0
    a.label("vkeep");
    a.b(&[0x48, 0x98]); // pha ; tya
    a.abs(STA_AX, "vibp");
    a.b(&[0x68]); // pla
    a.br(BEQ, "novib");
    a.br(BMI, "vneg");
    // Positive vibrato offset: double if tvdep == 2.
    a.abs(LDY_A, "tvdep");
    a.b(&[0xC0, 0x02]);
    a.br(BNE, "vp_go");
    a.b(&[0x0A]); // asl a
    a.label("vp_go");
    a.b(&[0xA8]);
    a.label("vp");
    a.b(&[0x18]);
    a.abs(LDA_A, "tflo");
    a.abs(ADC_A, "td");
    a.abs(STA_A, "tflo");
    a.br(BCC, "vp1");
    a.abs(INC_A, "tfhi");
    a.label("vp1");
    a.b(&[0x88]);
    a.br(BNE, "vp");
    a.jmp("novib");

    a.label("vneg");
    a.b(&[0x49, 0xFF, 0x18, 0x69, 0x01]); // negate
    a.abs(LDY_A, "tvdep");
    a.b(&[0xC0, 0x02]);
    a.br(BNE, "vn_go");
    a.b(&[0x0A]); // asl a
    a.label("vn_go");
    a.b(&[0xA8]);
    a.label("vn");
    a.b(&[0x38]);
    a.abs(LDA_A, "tflo");
    a.abs(SBC_A, "td");
    a.abs(STA_A, "tflo");
    a.br(BCS, "vn1");
    a.abs(DEC_A, "tfhi");
    a.label("vn1");
    a.b(&[0x88]);
    a.br(BNE, "vn");

    a.label("novib");
    a.abs(LDA_AX, "vibt");
    a.b(&[0xC9, 0xFF]);
    a.br(BEQ, "vibt_cap");
    a.abs(INC_AX, "vibt");
    a.label("vibt_cap");

    // Pulse width triangle sweep between $0300 and $0D00.
    a.abs(LDY_AX, "inst");
    a.abs(LDA_AY, "i_pws");
    a.br(BEQ, "pwdone");
    a.abs(LDA_AX, "pwdir");
    a.br(BNE, "pwdown");
    a.b(&[0x18]);
    a.abs(LDA_AX, "pwlo");
    a.abs(ADC_AY, "i_pws");
    a.abs(STA_AX, "pwlo");
    a.abs(LDA_AX, "pwhi");
    a.b(&[0x69, 0x00]);
    a.abs(STA_AX, "pwhi");
    a.b(&[0xC9, 0x0D]);
    a.br(BCC, "pwdone");
    a.abs(INC_AX, "pwdir");
    a.br(BNE, "pwdone");
    a.label("pwdown");
    a.b(&[0x38]);
    a.abs(LDA_AX, "pwlo");
    a.abs(SBC_AY, "i_pws");
    a.abs(STA_AX, "pwlo");
    a.abs(LDA_AX, "pwhi");
    a.b(&[0xE9, 0x00]);
    a.abs(STA_AX, "pwhi");
    a.b(&[0xC9, 0x03]);
    a.br(BCS, "pwdone");
    a.abs(DEC_AX, "pwdir");
    a.label("pwdone");

    // Write voice registers to SID.
    a.abs(LDY_AX, "regoff");
    a.abs(LDA_A, "tflo");
    a.b(&[0x99, 0x00, 0xD4]);
    a.abs(LDA_A, "tfhi");
    a.b(&[0x99, 0x01, 0xD4]);
    a.abs(LDA_AX, "pwlo");
    a.b(&[0x99, 0x02, 0xD4]);
    a.abs(LDA_AX, "pwhi");
    a.b(&[0x99, 0x03, 0xD4]);
    a.abs(LDA_A, "tctrl");
    a.b(&[0x99, 0x04, 0xD4]);
    a.b(&[0xCA]); // dex
    a.br(BMI, "vdone");
    a.jmp("vloop");

    // ---- 11-bit filter write & update ----
    a.label("vdone");
    a.abs(LDA_A, "fcut_lo");
    a.b(&[0x4A, 0x4A, 0x4A, 0x4A, 0x4A, 0x8D, 0x15, 0xD4]); // 5x lsr a ; sta $d415
    a.abs(LDA_A, "fcut_hi");
    a.b(&[0x8D, 0x16, 0xD4]);

    a.abs(LDA_A, "fkind");
    a.br(BEQ, "fk_pluck");
    a.b(&[0xC9, 0x01]);
    a.br(BEQ, "fk_lfo");

    // kind 2: one-shot rise to fceil.
    a.b(&[0x18]);
    a.abs(LDA_A, "fcut_lo");
    a.abs(ADC_A, "fspd_lo");
    a.abs(STA_A, "fcut_lo");
    a.abs(LDA_A, "fcut_hi");
    a.abs(ADC_A, "fspd_hi");
    a.br(BCS, "f_clamp_ceil");
    a.abs(CMP_A, "fceil");
    a.br(BCS, "f_clamp_ceil");
    a.abs(STA_A, "fcut_hi");
    a.b(&[0x60]);
    a.label("f_clamp_ceil");
    a.abs(LDA_A, "fceil");
    a.abs(STA_A, "fcut_hi");
    a.b(&[0xA9, 0x00]);
    a.abs(STA_A, "fcut_lo");
    a.b(&[0x60]);

    // kind 0: pluck decay down to ffloor.
    a.label("fk_pluck");
    a.b(&[0x38]);
    a.abs(LDA_A, "fcut_lo");
    a.abs(SBC_A, "fspd_lo");
    a.abs(STA_A, "fcut_lo");
    a.abs(LDA_A, "fcut_hi");
    a.abs(SBC_A, "fspd_hi");
    a.br(BCC, "f_clamp_floor");
    a.abs(CMP_A, "ffloor");
    a.br(BCC, "f_clamp_floor");
    a.abs(STA_A, "fcut_hi");
    a.b(&[0x60]);
    a.label("f_clamp_floor");
    a.abs(LDA_A, "ffloor");
    a.abs(STA_A, "fcut_hi");
    a.b(&[0xA9, 0x00]);
    a.abs(STA_A, "fcut_lo");
    a.b(&[0x60]);

    // kind 1: triangle LFO sweep bouncing between ffloor and fceil.
    a.label("fk_lfo");
    a.abs(LDA_A, "fdir");
    a.br(BNE, "flfo_dn");
    a.b(&[0x18]);
    a.abs(LDA_A, "fcut_lo");
    a.abs(ADC_A, "fspd_lo");
    a.abs(STA_A, "fcut_lo");
    a.abs(LDA_A, "fcut_hi");
    a.abs(ADC_A, "fspd_hi");
    a.br(BCS, "flfo_top");
    a.abs(CMP_A, "fceil");
    a.br(BCS, "flfo_top");
    a.abs(STA_A, "fcut_hi");
    a.b(&[0x60]);
    a.label("flfo_top");
    a.abs(LDA_A, "fceil");
    a.abs(STA_A, "fcut_hi");
    a.b(&[0xA9, 0x00]);
    a.abs(STA_A, "fcut_lo");
    a.b(&[0xA9, 0x01]);
    a.abs(STA_A, "fdir");
    a.b(&[0x60]);

    a.label("flfo_dn");
    a.b(&[0x38]);
    a.abs(LDA_A, "fcut_lo");
    a.abs(SBC_A, "fspd_lo");
    a.abs(STA_A, "fcut_lo");
    a.abs(LDA_A, "fcut_hi");
    a.abs(SBC_A, "fspd_hi");
    a.br(BCC, "flfo_bot");
    a.abs(CMP_A, "ffloor");
    a.br(BCC, "flfo_bot");
    a.abs(STA_A, "fcut_hi");
    a.b(&[0x60]);
    a.label("flfo_bot");
    a.abs(LDA_A, "ffloor");
    a.abs(STA_A, "fcut_hi");
    a.b(&[0xA9, 0x00]);
    a.abs(STA_A, "fcut_lo");
    a.abs(STA_A, "fdir");
    a.b(&[0x60]);

    // ---- tables ----
    a.label("regoff");
    a.b(&[0, 7, 14]);
    a.label("scooptab");
    a.b(&[0, 1, 3, 7]);
    a.label("vibtab");
    a.b(&[0, 1, 1, 2, 1, 0, 0xFF, 0xFF, 0xFE, 0xFF]);

    let freq: Vec<u16> = (0..128)
        .map(|n| {
            (16.351_597_831_287_414 * 2f64.powf(n as f64 / 12.0) * 16_777_216.0 / 985_248.0)
                .round()
                .min(65_535.0) as u16
        })
        .collect();
    a.label("freqlo");
    a.b(&freq.iter().map(|f| *f as u8).collect::<Vec<_>>());
    a.label("freqhi");
    a.b(&freq.iter().map(|f| (*f >> 8) as u8).collect::<Vec<_>>());

    let fcols: [(&str, fn(&FilterPreset) -> u8); 8] = [
        ("f_res", |p| p.res_filt),
        ("f_mode", |p| p.mode_vol),
        ("f_floor", |p| p.floor),
        ("f_ceil", |p| p.ceil),
        ("f_slo", |p| p.spd_lo),
        ("f_shi", |p| p.spd_hi),
        ("f_kind", |p| p.kind),
        ("f_init", |p| p.init_hi),
    ];
    for (name, get) in fcols {
        a.label(name);
        a.b(&FILTER_PRESETS.iter().map(get).collect::<Vec<_>>());
    }

    let icols: [(&str, fn(&Inst) -> u8); 9] = [
        ("i_ad", |i| i.ad),
        ("i_sr", |i| i.sr),
        ("i_pw", |i| i.pw),
        ("i_pws", |i| i.pw_speed),
        ("i_goff", |i| i.gate_off),
        ("i_filt", |i| i.filter),
        ("i_vdel", |i| i.vib_delay),
        ("i_vdep", |i| i.vib_depth),
        ("i_ploop", |i| i.program_loop * 2),
    ];
    for (name, get) in icols {
        a.label(name);
        a.b(&INSTRUMENTS.iter().map(get).collect::<Vec<_>>());
    }

    a.label("i_plo");
    for i in 0..INSTRUMENTS.len() {
        a.lo(&format!("prog{i}"));
    }
    a.label("i_phi");
    for i in 0..INSTRUMENTS.len() {
        a.hi(&format!("prog{i}"));
    }
    for (i, inst) in INSTRUMENTS.iter().enumerate() {
        a.label(&format!("prog{i}"));
        for &(ctrl, p) in inst.program {
            assert!(ctrl != 0);
            a.b(&[ctrl, p]);
        }
        a.b(&[0, inst.program_loop * 2]);
    }

    a.label("s_lo");
    for v in 0..3 {
        a.lo(&format!("stream_{v}"));
    }
    a.label("s_hi");
    for v in 0..3 {
        a.hi(&format!("stream_{v}"));
    }

    for (v, voice) in voices.iter().enumerate() {
        a.label(&format!("stream_{v}"));
        a.b(&voice.bytes[..voice.loop_at]);
        a.label(&format!("loop_{v}"));
        a.b(&voice.bytes[voice.loop_at..]);
        a.b(&[0xFF]);
        a.lo(&format!("loop_{v}"));
        a.hi(&format!("loop_{v}"));
    }

    // ---- variables ----
    for v in ["ptrlo", "ptrhi", "dur", "inst", "note", "pstep", "vibt", "vibp", "pwlo", "pwhi", "pwdir", "gmask", "scoop"] {
        a.var(v, 3);
    }
    for v in ["fcut_lo", "fcut_hi", "ffloor", "fceil", "fspd_lo", "fspd_hi", "fkind", "fdir", "tctrl", "tpitch", "tflo", "tfhi", "td", "tvdep", "tsave"] {
        a.var(v, 1);
    }

    let out = a.finish();
    assert!((ORG as usize) + out.len() <= 0xA000, "image exceeds $A000");
    out
}

fn psid(code: &[u8]) -> Vec<u8> {
    let mut h = vec![0u8; 0x7C];
    h[0..4].copy_from_slice(b"PSID");
    h[4..6].copy_from_slice(&2u16.to_be_bytes());
    h[6..8].copy_from_slice(&0x7Cu16.to_be_bytes());
    h[8..10].copy_from_slice(&ORG.to_be_bytes());
    h[10..12].copy_from_slice(&ORG.to_be_bytes());
    h[12..14].copy_from_slice(&(ORG + 3).to_be_bytes());
    h[14..16].copy_from_slice(&1u16.to_be_bytes()); // 1 song
    h[16..18].copy_from_slice(&1u16.to_be_bytes()); // start song 1
    for (at, text) in [(0x16, "Neon Drift"), (0x36, "Antigravity / Gemini Neon"), (0x56, "2026 undead-sid")] {
        assert!(text.len() < 32, "PSID text field max 31 bytes");
        h[at..at + text.len()].copy_from_slice(text.as_bytes());
    }
    h[0x76..0x78].copy_from_slice(&0x0024u16.to_be_bytes()); // PAL, MOS 8580
    h.extend_from_slice(code);
    h
}

/// One pass of subsong 1 as written, for `tests/score.rs`.
#[allow(dead_code)]
pub fn score() -> (Vec<(u8, u32, u32, Option<u8>, String)>, u32) {
    let voices = subsong_main();
    let mut notes = Vec::new();
    for (voice, part) in voices.iter().enumerate() {
        for &(start, inst, note, frames) in &part.notes {
            let Inst { gate_off, program, .. } = INSTRUMENTS[inst as usize];
            let cleared = program.iter().position(|step| step.0 & 1 == 0).map_or(u32::MAX, |at| at as u32);
            let key = program.iter().any(|step| step.1 & ABS == 0).then_some(note + 12);
            notes.push((voice as u8, start, (frames - gate_off as u32).min(cleared), key, NAMES[inst as usize].to_string()));
        }
    }
    (notes, voices[0].frames)
}

/// The finished PSID file.
#[allow(dead_code)]
pub fn tune() -> Vec<u8> {
    psid(&player(&subsong_main()))
}

fn main() -> std::io::Result<()> {
    let out = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("tmp/neon_drift.sid"));
    let voices = subsong_main();
    let code = player(&voices);
    let file = psid(&code);
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&out, &file)?;
    let secs = |frames: u32| frames as f64 * 19_656.0 / 985_248.0;
    println!(
        "{}: {} bytes ({} of player and data at {ORG:#06X}), intro {:.1} s then loop {:.1} s",
        out.display(),
        file.len(),
        code.len(),
        secs(voices[0].loop_frames),
        secs(voices[0].frames - voices[0].loop_frames),
    );
    Ok(())
}
