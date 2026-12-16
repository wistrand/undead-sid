//! Writes an ORIGINAL tune as a PSID file: "Clean Room", three voices, 50 Hz, composed for
//! the 8580. Everything is in this file: a small 6502 player (assembled here, no external
//! assembler), its instrument tables, and the song. Nothing is taken from an existing tune
//! or player routine, so unlike fetched .sid files the output is ours to distribute.
//!
//! Usage: compose [out.sid]      (default tmp/clean_room.sid)
//!
//! Player, per voice: a byte stream of events, and an instrument with a per-frame
//! "program" of (control byte, pitch) steps, which is what makes drums and arpeggio
//! chords out of one oscillator. Stream bytes:
//!   $00-$5F  note on (C0 + n semitones), then a duration in frames
//!   $60      rest (gate off), then a duration
//!   $61      tie (hold what is playing), then a duration
//!   $80|i    switch to instrument i
//!   $FF lo hi  continue at that address (the song loop)
//! Program steps: control byte for $D404 (gate bit included; the player clears it when the
//! note is released) and a pitch, either a semitone offset from the note or, with bit 7
//! set, an absolute note. A zero control byte ends the program and is followed by the
//! byte offset to continue from.

use std::collections::HashMap;

const ORG: u16 = 0x1000;
const FLOOR: u8 = 0x0C; // filter cutoff ($D416) rest value
const FDEC: u8 = 0x08; // how far the cutoff falls per frame after a note set it
const STEP: u32 = 6; // frames per sixteenth: 125 BPM

// ---- a minimal assembler: bytes, labels, and four kinds of reference ----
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
    /// An instruction with a 16-bit address operand.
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
        self.out.extend(std::iter::repeat(0).take(n));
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

// Opcodes used with a label operand.
const LDA_A: u8 = 0xAD;
const LDA_AX: u8 = 0xBD;
const LDA_AY: u8 = 0xB9;
const STA_A: u8 = 0x8D;
const STA_AX: u8 = 0x9D;
const LDY_AX: u8 = 0xBC;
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

// ---- instruments ----
struct Inst {
    ad: u8,
    sr: u8,
    /// Pulse width high nibble at note-on, and how fast it sweeps (0 = fixed).
    pw: u8,
    pw_speed: u8,
    /// The gate is released when this many frames of the note remain.
    gate_off: u8,
    /// Filter cutoff the note sets ($D416), 0 = leave the filter alone.
    filter: u8,
    /// Frames before vibrato starts, 0 = no vibrato.
    vib_delay: u8,
    program: &'static [(u8, u8)],
    /// Step the program continues from when it runs out.
    program_loop: u8,
}

const ABS: u8 = 0x80;
/// What [score] calls the instruments, in the order of [INSTRUMENTS].
const NAMES: [&str; 8] = ["bass", "kick", "snare", "arp minor", "arp major", "arp inverted", "lead pulse", "lead saw"];
const BASS: u8 = 0;
const KICK: u8 = 1;
const SNARE: u8 = 2;
const ARP_MIN: u8 = 3;
const ARP_MAJ: u8 = 4;
const ARP_INV: u8 = 5;
const LEAD_PULSE: u8 = 6;
const LEAD_SAW: u8 = 7;

const INSTRUMENTS: [Inst; 8] = [
    // Bass: a pulse pluck that opens the filter and lets it fall shut.
    Inst { ad: 0x09, sr: 0x48, pw: 8, pw_speed: 0x30, gate_off: 2, filter: 0x58, vib_delay: 0, program: &[(0x41, 0)], program_loop: 0 },
    // Kick: one frame of noise for the click, then a pulse falling fast.
    Inst { ad: 0x08, sr: 0xF6, pw: 8, pw_speed: 0, gate_off: 1, filter: 0x90, vib_delay: 0, program: &[(0x81, ABS | 84), (0x41, ABS | 31), (0x41, ABS | 26), (0x41, ABS | 22), (0x40, ABS | 19), (0x40, ABS | 16)], program_loop: 5 },
    // Snare: noise, one frame of pulse for the body, noise again.
    Inst { ad: 0x08, sr: 0xF8, pw: 8, pw_speed: 0, gate_off: 1, filter: 0xF0, vib_delay: 0, program: &[(0x81, ABS | 86), (0x41, ABS | 46), (0x81, ABS | 82), (0x81, ABS | 80), (0x80, ABS | 78)], program_loop: 4 },
    // Chords: one voice stepping through the chord every frame.
    Inst { ad: 0x02, sr: 0x66, pw: 4, pw_speed: 0x40, gate_off: 4, filter: 0, vib_delay: 0, program: &[(0x41, 0), (0x41, 3), (0x41, 7)], program_loop: 0 },
    Inst { ad: 0x02, sr: 0x66, pw: 4, pw_speed: 0x40, gate_off: 4, filter: 0, vib_delay: 0, program: &[(0x41, 0), (0x41, 4), (0x41, 7)], program_loop: 0 },
    Inst { ad: 0x02, sr: 0x66, pw: 4, pw_speed: 0x40, gate_off: 4, filter: 0, vib_delay: 0, program: &[(0x41, 0), (0x41, 5), (0x41, 9)], program_loop: 0 },
    // Leads: a soft pulse for the first statement, a saw with an octave blip after.
    Inst { ad: 0x13, sr: 0xA9, pw: 6, pw_speed: 0x28, gate_off: 2, filter: 0, vib_delay: 12, program: &[(0x41, 0)], program_loop: 0 },
    Inst { ad: 0x04, sr: 0xB9, pw: 8, pw_speed: 0, gate_off: 2, filter: 0, vib_delay: 10, program: &[(0x41, 12), (0x21, 0)], program_loop: 1 },
];

// ---- the song ----
struct Voice {
    bytes: Vec<u8>,
    /// Every note as written: the frame it starts on, its instrument, its note (C0 = 0)
    /// and its length in frames.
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
    fn timed(&mut self, first: u8, steps: u32) {
        let mut frames = steps * STEP;
        self.frames += frames;
        let mut code = first;
        while frames > 0 {
            let n = frames.min(240);
            self.bytes.extend_from_slice(&[code, n as u8]);
            frames -= n;
            if code != 0x60 {
                code = 0x61; // the rest of a long note is a tie
            }
        }
    }
    fn note(&mut self, inst: u8, note: u8, steps: u32) {
        assert!(note < 0x60);
        if self.inst != Some(inst) {
            self.bytes.push(0x80 | inst);
            self.inst = Some(inst);
        }
        self.notes.push((self.frames, inst, note, steps * STEP));
        self.timed(note, steps);
    }
    fn rest(&mut self, steps: u32) {
        self.timed(0x60, steps);
    }
    /// The song loop returns here.
    fn mark_loop(&mut self) {
        self.loop_at = self.bytes.len();
        self.loop_frames = self.frames;
        self.inst = None; // whatever instrument the end of the song leaves, set it again
    }
}

/// "A4", "G#5", "R" (rest) to a note number with C0 = 0.
fn pitch(name: &str) -> Option<u8> {
    if name == "R" {
        return None;
    }
    let b = name.as_bytes();
    let base = match b[0] {
        b'C' => 0,
        b'D' => 2,
        b'E' => 4,
        b'F' => 5,
        b'G' => 7,
        b'A' => 9,
        b'B' => 11,
        _ => panic!("bad note {name}"),
    };
    let sharp = b[1] == b'#';
    let octave = (b[if sharp { 2 } else { 1 }] - b'0') as i32;
    Some((octave * 12 + base + sharp as i32) as u8)
}

type Bar = &'static [(&'static str, u32)];

fn melody(v: &mut Voice, inst: u8, bar: Bar) {
    assert_eq!(bar.iter().map(|n| n.1).sum::<u32>(), 16, "a bar is 16 sixteenths");
    for &(name, steps) in bar {
        match pitch(name) {
            Some(p) => v.note(inst, p, steps),
            None => v.rest(steps),
        }
    }
}

/// One bar of bass on voice 1, with the drums sharing the voice when they play.
fn bass_bar(v: &mut Voice, root: u8, drums: bool, fill: bool) {
    // 0 = root, 1 = octave above
    const LINE: [u8; 16] = [0, 0, 0, 1, 1, 0, 1, 0, 0, 0, 0, 1, 1, 1, 0, 1];
    for s in 0..16usize {
        let drum = if fill && s >= 12 {
            Some(if s == 13 { KICK } else { SNARE })
        } else if drums && s % 8 == 0 {
            Some(KICK)
        } else if drums && s % 8 == 4 {
            Some(SNARE)
        } else {
            None
        };
        match drum {
            Some(d) => v.note(d, 0, 1),
            None => v.note(BASS, root + 12 * LINE[s], 1),
        }
    }
}

/// One bar of chord stabs on voice 2, in a 3+3+2 rhythm.
fn chord_bar(v: &mut Voice, chord: (u8, u8), lift: u8) {
    for steps in [3, 3, 2, 3, 3, 2] {
        v.note(chord.1, chord.0 + lift, steps);
    }
}

// Chords as (bass root, (chord voice root, chord instrument)).
type Chord = (u8, (u8, u8));
const AM: Chord = (21, (45, ARP_MIN));
const F: Chord = (17, (41, ARP_MAJ));
const C: Chord = (24, (43, ARP_INV)); // G-C-E
const G: Chord = (19, (43, ARP_MAJ));
const EM: Chord = (16, (40, ARP_MIN));
const E: Chord = (16, (40, ARP_MAJ));

const VERSE_CHORDS: [Chord; 8] = [AM, F, C, G, AM, F, C, G];
const BRIDGE_CHORDS: [Chord; 8] = [F, G, EM, AM, F, G, E, E];

const VERSE: [Bar; 8] = [
    &[("E5", 3), ("D5", 1), ("C5", 2), ("A4", 2), ("C5", 2), ("D5", 2), ("E5", 4)],
    &[("F5", 3), ("E5", 1), ("C5", 2), ("A4", 2), ("C5", 4), ("R", 2), ("A4", 2)],
    &[("G5", 3), ("E5", 1), ("C5", 2), ("G4", 2), ("C5", 2), ("E5", 2), ("G5", 4)],
    &[("D5", 3), ("B4", 1), ("G4", 2), ("B4", 2), ("D5", 4), ("E5", 2), ("D5", 2)],
    &[("E5", 3), ("D5", 1), ("C5", 2), ("A4", 2), ("A5", 4), ("G5", 2), ("E5", 2)],
    &[("F5", 2), ("A5", 2), ("C6", 4), ("A5", 2), ("F5", 2), ("E5", 2), ("C5", 2)],
    &[("E5", 2), ("G5", 2), ("C6", 3), ("B5", 1), ("G5", 4), ("E5", 2), ("G5", 2)],
    &[("D5", 4), ("B4", 2), ("D5", 2), ("G5", 6), ("R", 2)],
];

const BRIDGE: [Bar; 8] = [
    &[("A5", 6), ("G5", 2), ("F5", 4), ("C5", 4)],
    &[("B5", 6), ("A5", 2), ("G5", 4), ("D5", 4)],
    &[("G5", 4), ("E5", 2), ("B4", 2), ("E5", 4), ("G5", 2), ("B5", 2)],
    &[("A5", 8), ("R", 2), ("E5", 2), ("A5", 2), ("C6", 2)],
    &[("C6", 6), ("A5", 2), ("F5", 4), ("A5", 4)],
    &[("D6", 6), ("B5", 2), ("G5", 4), ("B5", 4)],
    &[("E6", 4), ("D6", 2), ("B5", 2), ("G#5", 4), ("B5", 4)],
    &[("E5", 2), ("G#5", 2), ("B5", 2), ("E6", 2), ("D6", 2), ("B5", 2), ("G#5", 2), ("E5", 2)],
];

const INTRO_LEAD: [Bar; 2] = [&[("R", 8), ("E5", 2), ("G5", 2), ("C6", 4)], &[("D6", 4), ("B5", 4), ("G5", 4), ("R", 2), ("D5", 2)]];

fn song() -> [Voice; 3] {
    let (mut bass, mut chords, mut lead) = (Voice::new(), Voice::new(), Voice::new());
    // Intro: bass and chords, the lead answering in the last two bars.
    for (i, ch) in VERSE_CHORDS[..4].iter().enumerate() {
        bass_bar(&mut bass, ch.0, false, false);
        chord_bar(&mut chords, ch.1, 0);
        if i < 2 {
            lead.rest(16);
        } else {
            melody(&mut lead, LEAD_PULSE, INTRO_LEAD[i - 2]);
        }
    }
    // The loop: verse without drums, verse with drums, bridge, verse with the chords up
    // an octave.
    for v in [&mut bass, &mut chords, &mut lead] {
        v.mark_loop();
    }
    // (chords, melody, drums, chord lift, lead instrument)
    let sections: [(&[Chord; 8], &[Bar; 8], bool, u8, u8); 4] = [
        (&VERSE_CHORDS, &VERSE, false, 0, LEAD_PULSE),
        (&VERSE_CHORDS, &VERSE, true, 0, LEAD_SAW),
        (&BRIDGE_CHORDS, &BRIDGE, true, 0, LEAD_SAW),
        (&VERSE_CHORDS, &VERSE, true, 12, LEAD_SAW),
    ];
    for (chord_list, tune, drums, lift, lead_inst) in sections {
        for bar in 0..8 {
            let ch = chord_list[bar];
            bass_bar(&mut bass, ch.0, drums, bar == 7);
            chord_bar(&mut chords, ch.1, lift);
            melody(&mut lead, lead_inst, tune[bar]);
        }
    }
    assert!(bass.frames == chords.frames && chords.frames == lead.frames, "voices must be the same length");
    [bass, chords, lead]
}

fn player(voices: &[Voice; 3]) -> Vec<u8> {
    let mut a = Asm { out: Vec::new(), labels: HashMap::new(), fixes: Vec::new() };
    a.jmp("init");
    a.jmp("play");

    // ---- init: silence the chip, point the voices at their streams ----
    a.label("init");
    a.b(&[0xA2, 0x18, 0xA9, 0x00]); // ldx #$18 ; lda #0
    a.label("clr");
    a.b(&[0x9D, 0x00, 0xD4, 0xCA]); // sta $d400,x ; dex
    a.br(BPL, "clr");
    a.b(&[0xA2, 0x02]); // ldx #2
    a.label("i2");
    a.abs(LDA_AX, "s_lo");
    a.abs(STA_AX, "ptrlo");
    a.abs(LDA_AX, "s_hi");
    a.abs(STA_AX, "ptrhi");
    a.b(&[0xA9, 0x01]);
    a.abs(STA_AX, "dur"); // the first play call reads the first event
    a.b(&[0xA9, 0x00]);
    for v in ["inst", "note", "pstep", "vibt", "pwlo", "pwdir"] {
        a.abs(STA_AX, v);
    }
    a.b(&[0xA9, 0x08]);
    a.abs(STA_AX, "pwhi");
    a.b(&[0xA9, 0xFE]);
    a.abs(STA_AX, "gmask");
    a.b(&[0xCA]);
    a.br(BPL, "i2");
    a.b(&[0xA9, FLOOR]);
    a.abs(STA_A, "cutoff");
    // $D417: resonance 10, voice 1 through the filter. $D418: low-pass, volume 15.
    a.b(&[0xA9, 0xA1, 0x8D, 0x17, 0xD4, 0xA9, 0x1F, 0x8D, 0x18, 0xD4, 0x60]);

    // ---- play: once per frame ----
    a.label("play");
    a.b(&[0xA2, 0x02]); // ldx #2
    a.label("vloop");
    a.abs(DEC_AX, "dur");
    a.br(BEQ, "readev");
    a.jmp("noevent");

    // Read events until one that takes time.
    a.label("readev");
    a.abs(LDA_AX, "ptrlo");
    a.b(&[0x85, 0xFB]);
    a.abs(LDA_AX, "ptrhi");
    a.b(&[0x85, 0xFC, 0xA0, 0x00]); // sta $fc ; ldy #0
    a.label("rd");
    a.b(&[0xB1, 0xFB, 0xC9, 0xFF]); // lda ($fb),y ; cmp #$ff
    a.br(BEQ, "jump");
    a.b(&[0xC9, 0x80]);
    a.br(BCS, "setinst");
    a.b(&[0x48, 0xC8, 0xB1, 0xFB]); // pha ; iny ; lda ($fb),y
    a.abs(STA_AX, "dur");
    a.b(&[0xC8, 0x98, 0x18, 0x65, 0xFB]); // iny ; tya ; clc ; adc $fb
    a.abs(STA_AX, "ptrlo");
    a.b(&[0xA5, 0xFC, 0x69, 0x00]); // lda $fc ; adc #0
    a.abs(STA_AX, "ptrhi");
    a.b(&[0x68, 0xC9, 0x61]); // pla ; cmp #$61 (tie)
    a.br(BEQ, "to_frame");
    a.b(&[0xC9, 0x60]); // rest?
    a.br(BNE, "noteon");
    a.b(&[0xA9, 0xFE]);
    a.abs(STA_AX, "gmask");
    a.label("to_frame");
    a.jmp("frame");

    a.label("setinst");
    a.b(&[0x29, 0x7F]);
    a.abs(STA_AX, "inst");
    a.b(&[0xC8]);
    a.br(BNE, "rd");

    a.label("jump");
    // iny ; lda ($fb),y ; pha ; iny ; lda ($fb),y ; sta $fc ; pla ; sta $fb ; ldy #0
    a.b(&[0xC8, 0xB1, 0xFB, 0x48, 0xC8, 0xB1, 0xFB, 0x85, 0xFC, 0x68, 0x85, 0xFB, 0xA0, 0x00]);
    a.br(BEQ, "rd");

    a.label("noteon");
    a.abs(STA_AX, "note");
    a.b(&[0xA9, 0xFF]);
    a.abs(STA_AX, "gmask");
    a.b(&[0xA9, 0x00]);
    for v in ["pstep", "vibt", "pwlo", "pwdir"] {
        a.abs(STA_AX, v);
    }
    a.abs(LDY_AX, "inst");
    a.abs(LDA_AY, "i_pw");
    a.abs(STA_AX, "pwhi");
    a.abs(LDA_AY, "i_ad");
    a.b(&[0x48]);
    a.abs(LDA_AY, "i_sr");
    a.b(&[0x48]);
    a.abs(LDY_AX, "regoff");
    a.b(&[0x68, 0x99, 0x06, 0xD4, 0x68, 0x99, 0x05, 0xD4]); // pla ; sta $d406,y ; pla ; sta $d405,y
    a.abs(LDY_AX, "inst");
    a.abs(LDA_AY, "i_filt");
    a.br(BEQ, "frame");
    a.abs(STA_A, "cutoff");
    a.jmp("frame");

    // No event this frame: release the gate when the note is nearly over.
    a.label("noevent");
    a.abs(LDY_AX, "inst");
    a.abs(LDA_AX, "dur");
    a.abs(CMP_AY, "i_goff");
    a.br(BNE, "frame");
    a.b(&[0xA9, 0xFE]);
    a.abs(STA_AX, "gmask");

    // Every frame: next program step, pitch, vibrato, pulse width, registers.
    a.label("frame");
    a.abs(LDY_AX, "inst");
    a.abs(LDA_AY, "i_plo");
    a.b(&[0x85, 0xFD]);
    a.abs(LDA_AY, "i_phi");
    a.b(&[0x85, 0xFE]);
    a.abs(LDY_AX, "pstep");
    a.label("pg");
    a.b(&[0xB1, 0xFD]); // lda ($fd),y
    a.br(BNE, "pgok");
    a.b(&[0xC8, 0xB1, 0xFD, 0xA8]); // iny ; lda ($fd),y ; tay
    a.jmp("pg");
    a.label("pgok");
    a.abs(AND_AX, "gmask");
    a.abs(STA_A, "tctrl");
    a.b(&[0xC8, 0xB1, 0xFD]);
    a.abs(STA_A, "tpitch");
    a.b(&[0xC8, 0x98]); // iny ; tya
    a.abs(STA_AX, "pstep");
    a.abs(LDA_A, "tpitch");
    a.br(BMI, "pabs");
    a.b(&[0x18]);
    a.abs(ADC_AX, "note");
    a.jmp("pgot");
    a.label("pabs");
    a.b(&[0x29, 0x7F]);
    a.label("pgot");
    a.b(&[0xA8]); // tay
    a.abs(LDA_AY, "freqlo");
    a.abs(STA_A, "tflo");
    a.abs(LDA_AY, "freqhi");
    a.abs(STA_A, "tfhi");
    a.abs(STA_A, "td"); // vibrato unit: 1/256 of the frequency

    a.abs(LDY_AX, "inst");
    a.abs(LDA_AY, "i_vdel");
    a.br(BEQ, "novib");
    a.abs(LDA_AX, "vibt");
    a.abs(CMP_AY, "i_vdel");
    a.br(BCC, "novib");
    a.b(&[0x29, 0x07, 0xA8]); // and #7 ; tay
    a.abs(LDA_AY, "vibtab");
    a.br(BEQ, "novib");
    a.br(BMI, "vneg");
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
    a.br(BEQ, "novib");
    a.label("vneg");
    a.b(&[0x49, 0xFF, 0x18, 0x69, 0x01, 0xA8]); // negate ; tay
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
    a.abs(INC_AX, "vibt");

    // Pulse width sweeps up and down between two limits.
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
    a.label("vdone");

    // Filter cutoff falls back to its rest value.
    a.abs(LDA_A, "cutoff");
    a.b(&[0x8D, 0x16, 0xD4, 0xC9, FLOOR + FDEC]);
    a.br(BCC, "ffloor");
    a.b(&[0xE9, FDEC]); // carry is set here
    a.jmp("fstore");
    a.label("ffloor");
    a.b(&[0xA9, FLOOR]);
    a.label("fstore");
    a.abs(STA_A, "cutoff");
    a.b(&[0x60]);

    // ---- tables ----
    a.label("regoff");
    a.b(&[0, 7, 14]);
    a.label("vibtab");
    a.b(&[0, 2, 3, 2, 0, 0xFE, 0xFD, 0xFE]);
    // PAL frequency table, C0 upward; the top is clamped to the register's range.
    let freq: Vec<u16> = (0..128).map(|n| (16.351_597_831_287_414 * 2f64.powf(n as f64 / 12.0) * 16_777_216.0 / 985_248.0).round().min(65_535.0) as u16).collect();
    a.label("freqlo");
    a.b(&freq.iter().map(|f| *f as u8).collect::<Vec<_>>());
    a.label("freqhi");
    a.b(&freq.iter().map(|f| (*f >> 8) as u8).collect::<Vec<_>>());
    let columns: [(&str, fn(&Inst) -> u8); 7] =
        [("i_ad", |i| i.ad), ("i_sr", |i| i.sr), ("i_pw", |i| i.pw), ("i_pws", |i| i.pw_speed), ("i_goff", |i| i.gate_off), ("i_filt", |i| i.filter), ("i_vdel", |i| i.vib_delay)];
    for (name, get) in columns {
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
        a.lo(&format!("stream{v}"));
    }
    a.label("s_hi");
    for v in 0..3 {
        a.hi(&format!("stream{v}"));
    }
    for (v, voice) in voices.iter().enumerate() {
        a.label(&format!("stream{v}"));
        a.b(&voice.bytes[..voice.loop_at]);
        a.label(&format!("loop{v}"));
        a.b(&voice.bytes[voice.loop_at..]);
        a.b(&[0xFF]);
        a.lo(&format!("loop{v}"));
        a.hi(&format!("loop{v}"));
    }
    // ---- variables ----
    for v in ["ptrlo", "ptrhi", "dur", "inst", "note", "pstep", "vibt", "pwlo", "pwhi", "pwdir", "gmask"] {
        a.var(v, 3);
    }
    for v in ["cutoff", "tctrl", "tpitch", "tflo", "tfhi", "td"] {
        a.var(v, 1);
    }
    a.finish()
}

fn psid(code: &[u8]) -> Vec<u8> {
    let mut h = vec![0u8; 0x7C];
    h[0..4].copy_from_slice(b"PSID");
    h[4..6].copy_from_slice(&2u16.to_be_bytes()); // version
    h[6..8].copy_from_slice(&0x7Cu16.to_be_bytes()); // data offset
    h[8..10].copy_from_slice(&ORG.to_be_bytes()); // load
    h[10..12].copy_from_slice(&ORG.to_be_bytes()); // init
    h[12..14].copy_from_slice(&(ORG + 3).to_be_bytes()); // play
    h[14..16].copy_from_slice(&1u16.to_be_bytes()); // songs
    h[16..18].copy_from_slice(&1u16.to_be_bytes()); // start song
    // speed bits 0: the play routine runs once per video frame
    for (at, text) in [(0x16, "Clean Room"), (0x36, "Claude Code / Claude Fable 5.2"), (0x56, "2026 undead-sid")] {
        assert!(text.len() < 32, "a PSID text field holds 31 characters");
        h[at..at + text.len()].copy_from_slice(text.as_bytes());
    }
    h[0x76..0x78].copy_from_slice(&0x0024u16.to_be_bytes()); // PAL, 8580
    h.extend_from_slice(code);
    h
}

/// One pass of the song as it was written, for `tests/score.rs`: per note the voice, the
/// frame it starts on, how many frames its gate is set, its MIDI note (None for a drum,
/// which plays fixed pitches) and its instrument. And how many frames the pass lasts.
#[allow(dead_code)]
pub fn score() -> (Vec<(u8, u32, u32, Option<u8>, String)>, u32) {
    let voices = song();
    let mut notes = Vec::new();
    for (voice, part) in voices.iter().enumerate() {
        for &(start, inst, note, frames) in &part.notes {
            let Inst { gate_off, program, .. } = INSTRUMENTS[inst as usize];
            // A drum's program clears the gate itself, before the player does.
            let cleared = program.iter().position(|step| step.0 & 1 == 0).map_or(u32::MAX, |at| at as u32);
            let key = program.iter().any(|step| step.1 & ABS == 0).then_some(note + 12);
            notes.push((voice as u8, start, (frames - gate_off as u32).min(cleared), key, NAMES[inst as usize].to_string()));
        }
    }
    (notes, voices[0].frames)
}

/// The finished file.
#[allow(dead_code)]
pub fn tune() -> Vec<u8> {
    psid(&player(&song()))
}

fn main() {
    let out = std::env::args().nth(1).unwrap_or_else(|| "tmp/clean_room.sid".into());
    let voices = song();
    let code = player(&voices);
    let file = psid(&code);
    if let Some(dir) = std::path::Path::new(&out).parent() {
        std::fs::create_dir_all(dir).expect("create output directory");
    }
    std::fs::write(&out, &file).expect("write .sid");
    let secs = |frames: u32| frames as f64 * 19_656.0 / 985_248.0;
    println!(
        "{out}: {} bytes ({} of player and data at {ORG:#06X}), intro {:.1} s then a loop of {:.1} s",
        file.len(),
        code.len(),
        secs(voices[0].loop_frames),
        secs(voices[0].frames - voices[0].loop_frames)
    );
}
