//! Writes the hand-authored .regstream fixtures into crates/sid-core/fixtures/. The fixtures
//! are committed; rerun only when the fixture design changes (output is deterministic,
//! so an unchanged design reproduces identical files).
//!
//! Register-value conventions used below: PAL freq register = round(f_hz * 2^24 /
//! 985248) = f_hz * 17.0284; control $21 = gate+saw, $41 = gate+pulse, $15 =
//! gate+ring+triangle, $23 = gate+sync+saw.

use sid_core::trace::{serialize, RegWrite, PAL_FRAME_CYCLES};
use std::path::Path;

// PAL frequency-register values (round(f * 2^24 / 985248)).
const C4: u16 = 4455;
const D4: u16 = 5001;
const E4: u16 = 5613;
const F4: u16 = 5947;
const G4: u16 = 6675;
const A4: u16 = 7493;
const B4: u16 = 8410;
const C5: u16 = 8910;

struct B {
    w: Vec<RegWrite>,
}

impl B {
    fn new() -> Self {
        Self { w: Vec::new() }
    }
    fn at(&mut self, cycle: u64, addr: u8, val: u8) {
        self.w.push(RegWrite { cycle, addr, val });
    }
    fn f(&mut self, frame: u64, addr: u8, val: u8) {
        self.at(frame * PAL_FRAME_CYCLES, addr, val);
    }
    /// Frequency lo/hi pair for a voice (base register = voice * 7).
    fn freq(&mut self, frame: u64, voice: u8, reg: u16) {
        self.f(frame, voice * 7, (reg & 0xFF) as u8);
        self.f(frame, voice * 7 + 1, (reg >> 8) as u8);
    }
}

fn scale() -> (String, Vec<RegWrite>) {
    // C major scale on voice 1, sawtooth. 25 frames per note, gate off at +18.
    // Exercises: freq programming, gate on/off, attack/decay/sustain/release.
    let mut b = B::new();
    b.f(0, 0x18, 0x0F); // volume max
    b.f(0, 0x05, 0x08); // attack 0 (2 ms), decay 8 (100 ms)
    b.f(0, 0x06, 0xA6); // sustain A, release 6 (750 ms)
    for (n, reg) in [C4, D4, E4, F4, G4, A4, B4, C5].into_iter().enumerate() {
        let fs = n as u64 * 25;
        b.freq(fs, 0, reg);
        b.f(fs, 0x04, 0x21); // gate + saw
        b.f(fs + 18, 0x04, 0x20); // gate off
    }
    ("C major scale, voice 1 saw; 25 frames/note, gate off at +18".into(), b.w)
}

fn arpeggio() -> (String, Vec<RegWrite>) {
    // C major triad cycled every 5 frames on voice 1, square pulse, gate held.
    // Exercises: rapid freq reprogramming under a held gate.
    let mut b = B::new();
    b.f(0, 0x18, 0x0F);
    b.f(0, 0x02, 0x00);
    b.f(0, 0x03, 0x08); // pulse width 0x800 (square)
    b.f(0, 0x05, 0x00); // attack 0, decay 0
    b.f(0, 0x06, 0xF0); // sustain F, release 0
    b.f(0, 0x04, 0x41); // gate + pulse
    let triad = [C4, E4, G4];
    for step in 0..30u64 {
        b.freq(step * 5, 0, triad[(step % 3) as usize]);
    }
    b.f(150, 0x04, 0x40); // gate off
    ("C major triad arpeggio, voice 1 pulse; 5 frames/step, gate held".into(), b.w)
}

fn gate_torture() -> (String, Vec<RegWrite>) {
    // Envelope abuse on voice 1 saw: zero-attack blip, retrigger mid-release, the ADSR
    // delay bug (sub-frame rate switch mid-attack), test-bit restart, per-frame gate
    // toggling. Ends with release 0 so the tail is silent.
    let mut b = B::new();
    b.f(0, 0x18, 0x0F);
    b.freq(0, 0, C4);
    // 1: zero-attack blip, sustain 0 (decays straight back down)
    b.f(0, 0x05, 0x00);
    b.f(0, 0x06, 0x00);
    b.f(0, 0x04, 0x21);
    b.f(2, 0x04, 0x20);
    // 2: retrigger mid-release
    b.f(10, 0x05, 0x0A); // attack 0, decay A (500 ms)
    b.f(10, 0x06, 0xF6); // sustain F, release 6 (750 ms)
    b.f(10, 0x04, 0x21);
    b.f(20, 0x04, 0x20);
    b.f(22, 0x04, 0x21); // re-gate while still releasing
    b.f(40, 0x04, 0x20);
    // 3: ADSR delay bug: switch the attack rate below the running rate counter
    // mid-attack (sub-frame timestamp), stalling the ramp for a 15-bit wrap.
    b.f(48, 0x06, 0xF0); // sustain F, release 0 for the remaining segments
    b.f(50, 0x05, 0x30); // attack 3
    b.f(50, 0x04, 0x21);
    b.at(50 * PAL_FRAME_CYCLES + 500, 0x05, 0x00); // attack 0 while counter > 9
    b.f(55, 0x04, 0x20);
    // 4: test-bit restart (phase-aligned oscillator start)
    b.f(60, 0x04, 0x29); // gate + test + saw
    b.f(62, 0x04, 0x21); // release test
    b.f(70, 0x04, 0x20);
    // 5: gate toggle every frame
    for fr in 75..95u64 {
        b.f(fr, 0x04, if fr % 2 == 1 { 0x21 } else { 0x20 });
    }
    b.f(95, 0x04, 0x20);
    ("gate torture, voice 1 saw: blip, retrigger, ADSR delay bug, test bit, gate toggle".into(), b.w)
}

fn sync_sweep() -> (String, Vec<RegWrite>) {
    // Hard sync: voice 2 saw synced to voice 1 (its sync source), slave freq swept
    // +100/frame. The classic sync sweep timbre; master C4 sets the pitch.
    let mut b = B::new();
    b.f(0, 0x18, 0x0F);
    b.freq(0, 0, C4); // master (voice 1): oscillator only, no gate needed
    b.f(0, 0x0C, 0x00); // slave AD: attack 0
    b.f(0, 0x0D, 0xF0); // slave SR: sustain F, release 0
    b.f(0, 0x0B, 0x23); // gate + sync + saw
    for fr in 0..100u64 {
        b.freq(fr, 1, 6000 + 100 * fr as u16);
    }
    b.f(100, 0x0B, 0x22); // gate off, sync kept
    ("hard sync sweep: voice 2 saw synced to voice 1 (C4), slave freq +100/frame".into(), b.w)
}

fn ring_bells() -> (String, Vec<RegWrite>) {
    // Ring modulation: voice 2 triangle ring-modulated by voice 1, four bell strikes
    // while the modulator sweeps. Modulator has no waveform selected (oscillator only).
    let mut b = B::new();
    b.f(0, 0x18, 0x0F);
    b.f(0, 0x0C, 0x09); // attack 0, decay 9 (750 ms)
    b.f(0, 0x0D, 0x00); // sustain 0, release 0: bell envelope
    b.freq(0, 1, C5); // carrier
    for strike in 0..4u64 {
        b.f(strike * 30, 0x0B, 0x15); // gate + ring + triangle
        b.f(strike * 30 + 20, 0x0B, 0x14);
    }
    for fr in 0..120u64 {
        b.freq(fr, 0, 2500 + 37 * fr as u16); // inharmonic modulator sweep
    }
    ("ring-mod bells: voice 2 tri ring-modulated by swept voice 1, four strikes".into(), b.w)
}

fn filter_sweep() -> (String, Vec<RegWrite>) {
    // Phase 2: a held saw on voice 1 routed through the low-pass filter while the
    // cutoff sweeps up then down; resonance raised for the second half.
    // Exercises: $15-$18 programming, voice routing, cutoff modulation, resonance.
    let mut b = B::new();
    b.f(0, 0x18, 0x1F); // volume F + LP mode
    b.f(0, 0x17, 0x01); // route voice 1, resonance 0
    b.freq(0, 0, C4 / 2); // C3: plenty of harmonics above the sweep
    b.f(0, 0x05, 0x00);
    b.f(0, 0x06, 0xF0);
    b.f(0, 0x04, 0x21); // gate + saw, held throughout
    for fr in 0..100u64 {
        // cutoff up 0..~2047 then back down; write $16 (the 8 MSBs) per frame
        let fc11 = if fr < 50 { fr * 40 } else { (100 - fr) * 40 };
        b.f(fr, 0x16, (fc11.min(2047) >> 3) as u8);
        if fr == 50 {
            b.f(fr, 0x17, 0xF1); // resonance 15 for the way down
        }
    }
    b.f(100, 0x04, 0x20);
    ("low-pass cutoff sweep over a held saw, resonance up for the second half".into(), b.w)
}

fn grain_source() -> (String, Vec<RegWrite>) {
    // For the one-grain parity test (agent_docs/plan-granular-sid.md): what a grain cut
    // from anywhere has to carry over from before it. A sustained pulse with its width
    // moving, a saw under a cutoff sweep, noise hits, then the release of both notes.
    // Writes fall inside frames as well as on them.
    let mut b = B::new();
    b.f(0, 0x18, 0x1F); // low-pass, volume max
    b.f(0, 0x17, 0x42); // resonance 4, voice 2 through the filter
    // Voice 1: the pulse, held, with a long release.
    b.freq(0, 0, C4);
    b.f(0, 0x02, 0x00);
    b.f(0, 0x03, 0x08);
    b.f(0, 0x05, 0x00);
    b.f(0, 0x06, 0xF9);
    b.f(0, 0x04, 0x41);
    for frame in 1..100u64 {
        b.at(frame * PAL_FRAME_CYCLES + 333, 0x03, 4 + (frame % 9) as u8);
    }
    // Voice 2: the saw, an octave down, the cutoff rising under it.
    b.freq(10, 1, C4 / 2);
    b.f(10, 0x0C, 0x22);
    b.f(10, 0x0D, 0xA8);
    b.f(10, 0x0B, 0x21);
    for frame in 0..100u64 {
        b.at(frame * PAL_FRAME_CYCLES + 777, 0x16, 0x10 + frame as u8);
    }
    // Voice 3: three noise hits.
    b.f(40, 0x0E, 0x00);
    b.f(40, 0x0F, 0x40);
    b.f(40, 0x13, 0x05);
    b.f(40, 0x14, 0x00);
    for hit in [40, 50, 60] {
        b.f(hit, 0x12, 0x81);
        b.f(hit + 4, 0x12, 0x80);
    }
    // Both notes let go: the tail is their release.
    b.f(100, 0x04, 0x40);
    b.f(100, 0x0B, 0x20);
    ("a held pulse with a moving width, a saw under a cutoff sweep, noise hits, a release tail; for the one-grain parity test".into(), b.w)
}

fn main() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
    std::fs::create_dir_all(&dir).unwrap();
    let fixtures: [(&str, fn() -> (String, Vec<RegWrite>)); 7] = [
        ("scale", scale),
        ("arpeggio", arpeggio),
        ("gate-torture", gate_torture),
        ("sync", sync_sweep),
        ("ring", ring_bells),
        ("filter", filter_sweep),
        ("grain", grain_source),
    ];
    for (name, gen) in fixtures {
        let (desc, mut writes) = gen();
        writes.sort_by_key(|w| w.cycle); // .regstream is cycle-sorted; builder order breaks ties
        let path = dir.join(format!("{name}.regstream"));
        let header = format!(
            "# {name}: {desc}\n# Hand-authored phase-0 fixture (agent_docs/plan-sid-instrument.md).\n# Format: <cycle> <addr-hex> <val-hex>, PAL chip cycles (985248 Hz), frame = 19656 cycles.\n"
        );
        std::fs::write(&path, header + &serialize(&writes)).unwrap();
        println!("wrote {} ({} writes)", path.display(), writes.len());
    }
}
