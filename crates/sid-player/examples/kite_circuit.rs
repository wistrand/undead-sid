//! Write "Kite Circuit", an original PAL 6581 tune, to tmp/kite_circuit.sid.
//!
//! cargo run -p sid-player --example kite_circuit [-- out.sid]
//!
//! The score uses sixteenths, swung in pairs of seven and five video frames.
//! The generator expands each voice into register writes. The embedded 6502
//! routine plays one frame per VBI and loops after the last beat.

use std::collections::BTreeMap;
use std::f64::consts::TAU;
use std::path::PathBuf;

// Frequency, pulse width, AD, SR, control, filter cutoff (voice one only).
type Frame = [u8; 8];

/// A voice as it is written: its frames, and the notes they came from.
#[derive(Default)]
struct Track {
    frames: Vec<Frame>,
    notes: Vec<Note>,
}

struct Note {
    start: usize,
    /// How many frames the gate is set.
    gated: usize,
    /// None for a drum, which plays fixed pitches.
    key: Option<f64>,
    instrument: String,
}
const FRAMES_PER_BEAT: usize = 24;
const FRAMES_PER_BAR: usize = 4 * FRAMES_PER_BEAT;
const BARS: usize = 48;
const BASE: usize = 0x1000;
const DATA: usize = 0x1200;

fn psid(tracks: &[Track; 3]) -> Vec<u8> {
    // Each channel has a beat sequence. Repeated beats share their lists of frame
    // pointers. The frame records themselves are shared across the whole piece.
    let mut ram = vec![0u8; DATA - BASE];
    let mut frames = BTreeMap::new();
    let mut beats = BTreeMap::new();
    let mut seq = vec![];
    for track in tracks {
        assert_eq!(track.frames.len(), BARS * FRAMES_PER_BAR);
        let mut order = vec![];
        for beat in track.frames.chunks_exact(FRAMES_PER_BEAT) {
            let mut list = Vec::new();
            for frame in beat {
                let ptr = frames.entry(frame).or_insert_with(|| {
                    let addr = BASE + ram.len();
                    ram.extend(frame);
                    (addr as u16).to_le_bytes()
                });
                list.extend_from_slice(ptr);
            }
            let ptr = beats.entry(list.clone()).or_insert_with(|| {
                let addr = BASE + ram.len();
                ram.extend(list);
                (addr as u16).to_le_bytes()
            });
            order.push(*ptr);
        }
        for i in 0..2 {
            seq.push((BASE + ram.len()) as u16);
            ram.extend(order.iter().map(|p| p[i]));
        }
    }
    // MOS 6502. $11fe = offset in beat, $11ff = beat. Only $fb through $fe used on zero page.
    let mut c = vec![
        0xa9, 0, 0x8d, 0xfe, 0x11, 0x8d, 0xff, 0x11, 0xa2, 0x17, 0x9d, 0, 0xd4, 0xca, 0x10,
        0xfa, // clear through $d417
        0xa9, 0x91, 0x8d, 0x17, 0xd4, // voice one to filter
        0xa9, 0x1f, 0x8d, 0x18, 0xd4, 0x60,
    ]; // low pass, fixed full volume
    let play = BASE + c.len();
    c.extend([0xae, 0xfe, 0x11]); // ldx offset
    for v in 0..3 {
        c.extend([0xac, 0xff, 0x11]); // ldy beat
        for i in 0..2 {
            c.push(0xb9);
            c.extend(seq[v * 2 + i].to_le_bytes());
            c.extend([0x85, 0xfb + i as u8]);
        }
        // Read the frame pointer from ($fb),Y into $fd/$fe.
        c.extend([
            0x8a, 0xa8, 0xb1, 0xfb, 0x85, 0xfd, 0xc8, 0xb1, 0xfb, 0x85, 0xfe, 0xa0, 0,
        ]);
        for reg in [0, 1, 2, 3, 5, 6, 4, 0x16] {
            if reg == 0x16 && v != 0 {
                continue;
            }
            let dst = if reg == 0x16 { reg } else { reg + 7 * v as u8 };
            c.extend([0xb1, 0xfd, 0x8d, dst, 0xd4, 0xc8]);
        }
    }
    let beat_bytes = u8::try_from(FRAMES_PER_BEAT * 2).unwrap();
    let beat_count = u8::try_from(BARS * 4).unwrap();
    c.extend([0xe8, 0xe8, 0xe0, beat_bytes, 0xd0, 15]); // advance by one pointer
    c.extend([0xa2, 0, 0xac, 0xff, 0x11, 0xc8]); // reset offset, advance beat
    c.extend([0xc0, beat_count, 0xd0, 2, 0xa0, 0]); // wrap to beat zero
    c.extend([0x8c, 0xff, 0x11, 0x8e, 0xfe, 0x11, 0x60]); // sty beat, stx offset, rts
    assert!(c.len() < DATA - BASE - 2);
    ram[..c.len()].copy_from_slice(&c);
    assert!(BASE + ram.len() <= 0xa000);
    let mut sid = vec![0u8; 124];
    sid[..4].copy_from_slice(b"PSID");
    for (i, w) in [2, 124, BASE, BASE, play, 1, 1].into_iter().enumerate() {
        sid[4 + i * 2..6 + i * 2].copy_from_slice(&(w as u16).to_be_bytes());
    }
    for (i, s) in [(22, "Kite Circuit"), (54, "Codex + GPT-6"), (86, "2026")] {
        sid[i..i + s.len()].copy_from_slice(s.as_bytes());
    }
    sid[119] = 0x14; // PAL + 6581
    sid.extend(ram);
    sid
}

fn sound(pitch: f64, pw: u16, wave: u8, ad: u8, sr: u8, fc: u8) -> Frame {
    let freq = (440. * 2f64.powf((pitch - 69.) / 12.) * 16_777_216. / sid_core::PAL_CLOCK_HZ as f64)
        .round()
        .min(65535.) as u16;
    [
        freq as u8,
        (freq >> 8) as u8,
        pw as u8,
        (pw >> 8) as u8,
        ad,
        sr,
        wave,
        fc,
    ]
}

/// A note of `name` at `key`.
fn event(
    t: &mut Track,
    steps: usize,
    name: &str,
    key: Option<f64>,
    instrument: impl FnMut(usize, usize) -> Frame,
) {
    let start = t.frames.len();
    expand(t, steps, instrument);
    let gated = t.frames[start..].iter().take_while(|f| f[6] & 1 == 1).count();
    let instrument = name.to_string();
    t.notes.push(Note { start, gated, key, instrument });
}

fn expand(t: &mut Track, steps: usize, mut instrument: impl FnMut(usize, usize) -> Frame) {
    let n = steps / 2 * 12
        + match (steps % 2, t.frames.len() % 12) {
            (0, _) => 0,
            (1, 0) => 7,
            (1, 7) => 5,
            _ => unreachable!("off the sixteenth grid"),
        };
    for i in 0..n {
        let mut f = instrument(i, n - i);
        // Reset the release rate a frame before retriggering.
        if i + 1 == n {
            f[5] &= 0xf0;
            f[6] &= 0xfe;
        }
        t.frames.push(f);
    }
}

fn rest(t: &mut Track, steps: usize) {
    expand(t, steps, |_, _| [0; 8]);
}

fn note(s: &str) -> f64 {
    let b = s.as_bytes();
    let n = match b[0] {
        b'C' => 0,
        b'D' => 2,
        b'E' => 4,
        b'F' => 5,
        b'G' => 7,
        b'A' => 9,
        b'B' => 11,
        _ => panic!("{s}"),
    };
    (n + 12 * (b[b.len() - 1] - b'0' + 1) + u8::from(b[1] == b'#')) as f64
}

// A bar of note:length pairs. ~ scoops, + flicks the octave, . plays a quiet reply.
fn sing(t: &mut Track, line: &str, voice: char) {
    let start = t.frames.len();
    for token in line.split_whitespace() {
        let (key, d) = token.split_once(':').unwrap();
        let d = d.parse().unwrap();
        if key == "-" {
            rest(t, d);
            continue;
        }
        let fx = key.chars().next().unwrap();
        let p = note(key.trim_start_matches(['~', '+', '.']));
        let name = if fx == '.' { "reply".to_string() } else { format!("lead {voice}") };
        event(t, d, &name, Some(p), |i, left| {
            let x = i as f64;
            let bend = match fx {
                '~' => [-2., -0.8, -0.23].get(i).copied().unwrap_or(0.),
                '+' if i == 0 => 12.,
                _ => 0.,
            };
            let vibrato = if i < 9 {
                0.
            } else {
                0.16 * ((x - 9.) * TAU / 9.).sin()
            };
            let pitch = p + bend + vibrato;
            let gate = (left > 2) as u8;
            let pw = |base, depth| (base + depth * (TAU * x / 38.).sin()) as u16;
            if fx == '.' {
                return sound(pitch, 0, 0x10 | gate, 0x13, 0x38, 0);
            }
            match voice {
                'b' => sound(pitch, 0, 0x10 | gate, 0x08, 0x58, 0),
                'v' => sound(pitch, pw(1280., 630.), 0x40 | gate, 0x15, 0x98, 0),
                'r' => sound(
                    pitch,
                    pw(1500., 510.),
                    if i < 2 { 0x21 } else { 0x40 | gate },
                    0x06,
                    0xb8,
                    0,
                ),
                's' => sound(pitch, 0, 0x20 | gate, 0x16, 0xa8, 0),
                _ => unreachable!(),
            }
        });
    }
    assert_eq!(t.frames.len() - start, FRAMES_PER_BAR, "{line}");
}

// Bass. K drops from a hard pulse into the root, o answers up an octave.
fn bass(t: &mut Track, root: f64, pattern: &str) {
    let start = t.frames.len();
    for token in pattern.split_whitespace() {
        let d = token[1..].parse().unwrap();
        let what = token.as_bytes()[0] as char;
        if what == '-' {
            rest(t, d);
            continue;
        }
        let p = root
            + match what {
                'o' => 12.,
                'f' => 7.,
                'l' => -2.,
                'K' | 'r' | 'm' => 0.,
                _ => panic!("unknown bass event {token}"),
            };
        let name = match what {
            'K' => "bass kick",
            'f' => "bass saw",
            'm' => "bass soft",
            _ => "bass pulse",
        };
        event(t, d, name, Some(p), |i, left| {
            if what == 'K' && i < 4 {
                return sound(
                    [55., 42., 34., 30.][i],
                    2048,
                    0x41,
                    0x08,
                    0xf5,
                    [171, 138, 112, 96][i],
                );
            }
            let soft = what == 'm';
            let cut = if soft {
                108
            } else if what == 'K' {
                175
            } else {
                152
            };
            let fc = (cut - 8 * i as i32).max(if soft { 78 } else { 96 }) as u8;
            let gate = (left > if d >= 3 { 3 } else { 1 }) as u8;
            let pw = 1650 - (i.min(16) * 51) as u16;
            sound(
                p,
                pw,
                if soft || what == 'f' {
                    0x20 | gate
                } else {
                    0x40 | gate
                },
                0x08,
                0x96,
                fc,
            )
        });
    }
    assert_eq!(t.frames.len() - start, FRAMES_PER_BAR, "{pattern}");
}

/// Which notes of the chord the picked figure ("p") plays, and for how long each.
const PICKED: [usize; 8] = [0, 2, 1, 3, 2, 1, 0, 1];
const PICKED_FRAMES: usize = 6;

// Upper chord voicings are independent of the bass inversion.
fn rhythm(t: &mut Track, notes: [f64; 4], pattern: &str) {
    let start = t.frames.len();
    for token in pattern.split_whitespace() {
        let d = token[1..].parse().unwrap();
        let what = token.as_bytes()[0] as char;
        if what == '-' {
            rest(t, d);
            continue;
        }
        // An arpeggio is its lowest note.
        let key = (!matches!(what, 'S' | 's' | 'h')).then_some(notes[0]);
        let first = t.frames.len();
        event(t, d, &format!("rhythm {what}"), key, |i, left| {
            let g = (left > 2) as u8;
            match what {
                'S' | 's' => match i {
                    0 => sound(96., 0, 0x81, 0x05, 0x06, 0),
                    1 if what == 'S' => sound(54., 2048, 0x41, 0x05, 0x06, 0),
                    _ => sound(if i < 4 { 91. } else { 84. }, 0, 0x80 | g, 0x05, 0x06, 0),
                },
                'h' => sound(105., 0, 0x80 | g, 0x02, 0x03, 0),
                'p' => sound(
                    notes[PICKED[i / PICKED_FRAMES % 8]],
                    0,
                    0x10 | g,
                    0x18,
                    0x98,
                    0,
                ),
                'a' | 'A' | 'c' => {
                    let n = match what {
                        'c' => [0, 1, 2][i % 3],
                        'a' => [2, 1, 0, 1][i % 4],
                        _ => [0, 1, 2, 3][i % 4],
                    };
                    sound(
                        notes[n],
                        950 + 35 * (i % 20) as u16,
                        0x40 | g,
                        0x13,
                        if what == 'A' { 0x57 } else { 0x46 },
                        0,
                    )
                }
                _ => panic!("{what}"),
            }
        });
        // The picked figure is a melody under one gate: a note for every pitch.
        if what == 'p' {
            let whole = t.notes.pop().unwrap();
            for (k, at) in (0..whole.gated).step_by(PICKED_FRAMES).enumerate() {
                t.notes.push(Note {
                    start: first + at,
                    gated: PICKED_FRAMES.min(whole.gated - at),
                    key: Some(notes[PICKED[k % 8]]),
                    instrument: whole.instrument.clone(),
                });
            }
        }
    }
    assert_eq!(t.frames.len() - start, FRAMES_PER_BAR, "{pattern}");
}

/// One pass of the song as it was written, for `tests/score.rs`: per note the voice, the
/// frame it starts on, how many frames its gate is set, its MIDI note and its
/// instrument. And how many frames the pass lasts.
#[allow(dead_code, clippy::type_complexity)]
pub fn score() -> (Vec<(u8, u32, u32, Option<u8>, String)>, u32) {
    let mut notes = vec![];
    for (voice, track) in song().iter().enumerate() {
        for n in &track.notes {
            let key = n.key.map(|k| k.round() as u8);
            notes.push((voice as u8, n.start as u32, n.gated as u32, key, n.instrument.clone()));
        }
    }
    (notes, (BARS * FRAMES_PER_BAR) as u32)
}

/// The finished file.
#[allow(dead_code)]
pub fn tune() -> Vec<u8> {
    psid(&song())
}

fn song() -> [Track; 3] {
    let mut tracks: [Track; 3] = Default::default();
    let [low, mid, high] = &mut tracks;
    let verse = [
        "-:2 C#5:1 E5:1 ~F#5:3 C#5:1 -:2 A4:2 C#5:3 .C#5:1",
        "D5:3 E5:1 F#5:2 A5:3 -:1 F#5:2 E5:2 .E5:2",
        "C#5:4 -:2 B4:1 C#5:1 E5:3 C#5:1 B4:2 A4:2",
        "~B4:6 .B4:2 -:2 G#4:2 B4:2 E5:2",
        "-:2 C#5:1 E5:1 ~G#5:3 E5:1 -:2 C#5:2 B4:3 .B4:1",
        "A4:3 C#5:1 D5:2 F#5:3 -:1 E5:2 D5:2 A4:2",
        "B4:3 D5:1 F#5:4 -:1 E5:1 D5:2 C#5:2 B4:2",
        "G#4:4 B4:2 C#5:2 ~F5:4 .F5:2 -:2",
    ];
    let answer = [
        verse[0],
        verse[1],
        "C#5:3 A4:1 -:2 C#5:2 E5:2 A5:2 ~B5:3 A5:1",
        "G#5:5 .G#5:2 E5:1 B4:3 -:1 E5:2 F#5:2",
        "G#5:3 E5:1 C#5:3 B4:1 A4:2 C#5:2 E5:2 G#5:2",
        "~A5:6 .A5:2 F#5:3 A5:1 B5:2 A5:2",
        "F#5:3 E5:1 D5:2 B4:2 -:1 D5:1 E5:2 F#5:2 B5:2",
        "G#5:4 F#5:2 F5:2 C#5:3 -:1 C#5:1 E5:1 F#5:1 G#5:1",
    ];
    let refrain = [
        "~A5:6 F#5:2 +D5:3 F#5:1 A5:3 .A5:1",
        "G#5:3 E5:1 -:2 B4:2 ~B5:4 A5:2 G#5:2",
        "E5:3 C#5:1 -:2 G#5:3 E5:1 C#5:2 B4:2 C#5:2",
        "~F#5:7 .F#5:2 C#5:1 E5:2 F#5:2 G#5:2",
        "~A5:6 F#5:2 +D5:3 F#5:1 A5:2 B5:2",
        "~C#6:5 .C#6:1 B5:2 A5:3 E5:1 C#5:2 E5:2",
        "F#5:3 D5:1 B4:2 F#5:2 A5:2 F#5:2 E5:2 D5:2",
        "C#5:3 G#4:1 B4:2 C#5:2 ~F5:4 -:2 .C#5:2",
    ];
    let breakaway = [
        "F#4:6 A4:2 C#5:4 E5:4",
        "B4:6 G#4:2 E4:4 .E4:4",
        "D4:4 F#4:2 A4:2 C#5:3 B4:1 A4:2 F#4:2",
        "~G#4:4 F#4:6 .F#4:2 -:4",
        "E4:3 A4:1 C#5:4 B4:2 A4:2 E5:4",
        "D5:3 B4:1 G#4:4 F#4:2 G#4:2 B4:4",
        "C#5:3 D5:1 C#5:2 B4:2 F#5:4 G#5:2 F#5:2",
        "F5:6 .F5:2 -:4 C#5:1 E5:1 F#5:1 G#5:1",
    ];
    let intro = [
        "-:4 C#5:1 E5:1 F#5:4 .F#5:2 C#5:2 A4:2",
        "D5:4 .D5:2 A4:2 F#4:4 .F#4:4",
        "-:4 C#5:1 E5:1 F#5:4 .F#5:2 A5:2 F#5:2",
        "G#5:3 F#5:1 F5:4 .F5:2 C#5:2 -:4",
    ];
    let coda = [
        "-:2 C#5:1 E5:1 ~F#5:3 C#5:1 -:2 A4:2 C#5:4",
        "D5:3 E5:1 F#5:2 A5:3 -:1 F#5:2 E5:2 D5:2",
        "C#5:3 B4:1 G#4:2 B4:2 C#5:2 F5:2 G#5:2 B5:2",
        "~A5:3 G#5:1 F#5:6 .F#5:3 -:3",
    ];
    let mut finale = refrain;
    finale[2] = "E5:3 G#5:1 ~B5:2 G#5:2 E5:3 C#5:1 B4:2 C#5:2";
    finale[3] = "~F#5:5 .F#5:1 C#5:2 F#5:2 G#5:2 A5:2 B5:2";
    finale[4] = "~C#6:4 A5:2 F#5:2 D5:3 F#5:1 A5:2 B5:2";
    finale[5] = "~C#6:6 B5:1 A5:1 E5:4 .E5:2 C#5:2";
    finale[7] = "G#5:4 B5:2 G#5:2 F5:3 C#5:1 .C#5:2 -:2";
    let lines: Vec<_> = intro
        .into_iter()
        .chain(verse)
        .chain(answer)
        .chain(refrain)
        .chain(breakaway)
        .chain(finale)
        .chain(coda)
        .collect();
    let changes = "FDFX FDAE CDBX FDAE CDBX DECF DABX DCBF AGSX DECF DABX FDXF".replace(' ', "");
    assert_eq!(lines.len(), BARS);
    assert_eq!(changes.len(), BARS);
    for (bar, (line, ch)) in lines.iter().zip(changes.chars()).enumerate() {
        let (root, voicing) = match ch {
            'F' => ("F#2", ["A3", "C#4", "F#4", "G#4"]),
            'D' => ("D2", ["A3", "D4", "F#4", "C#5"]),
            'A' => ("A1", ["A3", "C#4", "E4", "B4"]),
            'E' => ("E2", ["G#3", "B3", "E4", "F#4"]),
            'C' => ("C#2", ["G#3", "C#4", "E4", "B4"]),
            'B' => ("B1", ["B3", "D4", "F#4", "A4"]),
            'X' => ("C#2", ["G#3", "C#4", "F4", "B4"]),
            'G' => ("G#2", ["B3", "D4", "F#4", "G#4"]),
            'S' => ("C#2", ["G#3", "C#4", "F#4", "B4"]),
            _ => unreachable!(),
        };
        let (pat, beat, voice) = match bar {
            0 => ("-16", "p8 p8", 'v'),
            1 => ("m8 f4 o4", "p8 p8", 'v'),
            2 => ("m6 o2 m6 f2", "A4 -2 c2 A4 -2 c2", 'v'),
            3 => ("K4 f2 o2 K4 -4", "A4 S2 c2 s2 s2 S2 S1 s1", 'v'),
            11 | 19 | 27 | 43 => ("K3 o1 r3 f1 K3 -1 -4", "A4 S2 c2 A3 s1 S2 s1 S1", 'r'),
            7 | 15 | 23 | 39 => ("K3 r1 o2 f2 K3 o1 r2 l2", "h2 c2 S2 a2 h2 c2 S2 A2", 'v'),
            4..=19 if bar % 2 == 0 => ("K3 o1 -2 r2 K3 f1 o2 r2", "c3 h1 S2 a2 -2 A2 S2 h2", 'v'),
            4..=19 => ("K3 o1 r3 f1 -2 K3 o1 f2", "a2 h2 S2 c3 h1 a2 S2 c2", 'v'),
            28..=31 => ("m8 f4 o4", "p8 p8", 'b'),
            32..=33 => ("m6 o2 m4 f4", "A4 -2 c2 A4 -2 c2", 'v'),
            34 => ("K4 r2 o2 K4 f2 o2", "A4 S2 c2 A4 S2 c2", 's'),
            35 => ("K4 o2 f2 -8", "A4 S2 s2 S1 s1 S1 s1 -4", 's'),
            44 => ("K3 o1 -2 r2 K3 f1 o2 r2", "c3 h1 S2 a2 -2 A2 S2 h2", 'v'),
            45 => ("K3 o1 r3 f1 -2 K3 o1 f2", "a2 h2 S2 c3 h1 a2 S2 c2", 'v'),
            46 => ("K4 f2 o2 K2 r2 f2 o2", "A4 S2 c2 A2 s2 S1 s1 S2", 's'),
            47 => ("K10 -6", "c8 p4 -4", 'r'),
            _ if bar % 2 == 0 => ("K3 o1 r2 K2 K3 f1 r2 o2", "A3 h1 S2 c2 A3 h1 S2 a2", 'r'),
            _ => ("K3 o1 r2 f1 o1 K2 K3 o1 r2", "c2 A2 S2 a2 h2 A2 S2 c2", 's'),
        };
        bass(low, note(root), pat);
        rhythm(mid, voicing.map(note), beat);
        sing(high, line, voice);
    }
    tracks
}

fn main() -> std::io::Result<()> {
    let out = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("tmp/kite_circuit.sid"));
    let sid = psid(&song());
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&out, &sid)?;
    println!("{} ({} bytes)", out.display(), sid.len());
    Ok(())
}
