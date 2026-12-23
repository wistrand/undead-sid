//! "Playing a patch" in docs/sidpatch.md, rule by rule, on the reference player. Every
//! patch here is written by hand for the test; none is from a tune.

use sid_player::bank::{register, Bank, Clock, Patch};
use sid_player::patch::PatchSynth;
use sid_player::play::{call_cycles, Player};

const PLAIN: &str = r#""envelope": {"kind": "fixed", "attack": 0, "decay": 9, "sustain": 10, "release": 9}, "wave": [{"control": ["gate", "pulse"]}]"#;

/// A patch from the members after its id and name.
fn patch(members: &str) -> Patch {
    let bank = Bank::parse(&format!(r#"{{"sidpatch": 1, "patches": [{{"id": "a", "name": "a", {members}}}]}}"#)).expect("a bank");
    bank.patches[0].patch.clone().expect("a patch")
}

fn with(member: &str) -> Patch {
    patch(&format!("{PLAIN}, {member}"))
}

fn frequency(player: &Player, voice: usize) -> u16 {
    u16::from_le_bytes([player.registers()[voice * 7], player.registers()[voice * 7 + 1]])
}

fn width(player: &Player, voice: usize) -> u16 {
    u16::from_le_bytes([player.registers()[voice * 7 + 2], player.registers()[voice * 7 + 3]])
}

fn cutoff(player: &Player) -> u16 {
    (player.registers()[0x16] as u16) << 3 | player.registers()[0x15] as u16
}

/// A value of the first voice at the note-on and after each of so many calls.
fn over<T>(patch: &Patch, calls: usize, read: impl Fn(&Player) -> T) -> Vec<T> {
    let mut player = Player::new(Clock::Pal);
    player.note_on(0, 60, patch, Clock::Pal);
    let mut out = vec![read(&player)];
    for _ in 0..calls {
        player.call(0);
        out.push(read(&player));
    }
    out
}

// "Call 0, the note-on": the order of the writes, the envelope before the control
// register, and of the shared registers the patch's own bits only.
#[test]
fn call_0_writes_in_the_specs_order_and_only_its_own_bits() {
    let patch = patch(r#""envelope": {"kind": "fixed", "attack": 1, "decay": 2, "sustain": 3, "release": 4}, "wave": [{"control": ["gate", "saw"]}], "pulse": {"kind": "fixed", "width": 291}, "filter": {"kind": "fixed", "modes": ["band"], "resonance": 9, "cutoff": 1027}"#);
    let mut player = Player::new(Clock::Pal);
    // What the song set: the first voice routed, external input, voice 3 off, low-pass,
    // volume 11.
    player.poke(0x17, 0x09);
    player.poke(0x18, 0x9B);
    player.take_writes();
    player.note_on(1, 69, &patch, Clock::Pal);
    assert_eq!(player.take_writes(), [(12, 0x12), (13, 0x34), (9, 0x23), (10, 0x01), (7, 0x45), (8, 0x1D), (0x17, 0x9B), (0x18, 0xAB), (0x15, 3), (0x16, 128), (11, 0x21)]);
    assert_eq!(frequency(&player, 1), 7493);
    // A patch with no filter clears its own routing bit and nothing else.
    player.note_on(1, 69, &with(r#""pitch": {"kind": "steady"}"#), Clock::Pal);
    assert_eq!((player.registers()[0x17], player.registers()[0x18]), (0x99, 0xAB));
    // A routed one sets it and nothing else.
    player.note_on(2, 69, &with(r#""filter": {"kind": "routed"}"#), Clock::Pal);
    assert_eq!((player.registers()[0x17], player.registers()[0x18], cutoff(&player)), (0x9D, 0xAB, 1027));
    // Without a pulse program the width is 2048.
    assert_eq!(width(&player, 2), 2048);
}

// "Later calls": a step lasts its frames from call 0, the last is held, a loop goes
// back; after the note-off every step is written with the gate cleared.
#[test]
fn the_wave_program_steps_by_its_frames() {
    let control = |player: &Player| player.registers()[4];
    let held = patch(r#""envelope": {"kind": "fixed", "attack": 0, "decay": 0, "sustain": 15, "release": 0}, "wave": [{"control": ["gate", "noise"], "frames": 2}, {"control": ["pulse"]}, {"control": ["gate", "saw"], "frames": 3}]"#);
    assert_eq!(over(&held, 8, control), [0x81, 0x81, 0x40, 0x21, 0x21, 0x21, 0x21, 0x21, 0x21]);
    let looped = Patch { wave_loop: Some(1), ..held.clone() };
    assert_eq!(over(&looped, 9, control), [0x81, 0x81, 0x40, 0x21, 0x21, 0x21, 0x40, 0x21, 0x21, 0x21]);

    let mut player = Player::new(Clock::Pal);
    player.note_on(0, 60, &looped, Clock::Pal);
    player.call(0);
    player.note_off(0);
    assert_eq!(control(&player), 0x80);
    let after: Vec<u8> = (0..5).map(|_| { player.call(0); control(&player) }).collect();
    assert_eq!(after, [0x40, 0x20, 0x20, 0x20, 0x40]);
    assert!(!player.holds(0));
    // A second note-off is nothing.
    player.take_writes();
    player.note_off(0);
    assert!(player.take_writes().is_empty());
}

#[test]
fn the_pulse_programs() {
    let widths = |member: &str, calls| over(&with(member), calls, |player| width(player, 0));
    assert_eq!(widths(r#""pulse": {"kind": "fixed", "width": 100}"#, 2), [100, 100, 100]);
    assert_eq!(widths(r#""pulse": {"kind": "sweep", "start": 4000, "step": 40}"#, 4), [4000, 4040, 4080, 4095, 4095]);
    assert_eq!(widths(r#""pulse": {"kind": "sweep", "start": 50, "step": -30}"#, 3), [50, 20, 0, 0]);
    assert_eq!(widths(r#""pulse": {"kind": "wrap", "start": 4000, "step": 40}"#, 4), [4000, 4040, 4080, 24, 64]);
    assert_eq!(widths(r#""pulse": {"kind": "wrap", "start": 50, "step": -30}"#, 3), [50, 20, 4086, 4056]);
    // The spec's own case: from 500 by 8 towards a high of 504 it is 504, then 496.
    assert_eq!(widths(r#""pulse": {"kind": "swing", "low": 480, "high": 504, "step": 8, "start": 500}"#, 6), [500, 504, 496, 488, 480, 488, 496]);
    // Without a start it starts at low.
    assert_eq!(widths(r#""pulse": {"kind": "swing", "low": 100, "high": 110, "step": 4}"#, 7), [100, 104, 108, 110, 106, 102, 100, 104]);
}

#[test]
fn the_pitch_programs() {
    let pitches = |member: &str, calls| over(&with(member), calls, |player| frequency(player, 0));
    let note = register(Clock::Pal, 6000);
    assert_eq!(note, 4455);
    assert_eq!(pitches(r#""pitch": {"kind": "steady"}"#, 1), [note, note]);
    // The three kinds of step: cents from the sum, an offset in register units held at
    // the ends, a register value.
    let up = register(Clock::Pal, 7200);
    assert_eq!(pitches(r#""pitch": {"kind": "table", "steps": [1200, {"offset": -5}, {"offset": -65535}, {"offset": 65535}, {"register": 4660}, -700], "end": {"kind": "hold"}}"#, 7), [up, note - 5, 0, 65535, 4660, register(Clock::Pal, 5300), register(Clock::Pal, 5300), register(Clock::Pal, 5300)]);
    assert_eq!(pitches(r#""pitch": {"kind": "table", "steps": [{"register": 1}, {"register": 2}, {"register": 3}], "end": {"kind": "loop"}}"#, 6), [1, 2, 3, 1, 2, 3, 1]);
    assert_eq!(pitches(r#""pitch": {"kind": "table", "steps": [{"register": 1}, {"register": 2}, {"register": 3}], "end": {"kind": "loop", "from": 1}}"#, 6), [1, 2, 3, 2, 3, 2, 3]);
    // A slide: the last step's value plus the step at each call after it, for so many
    // calls, wrapping at either end.
    assert_eq!(pitches(r#""pitch": {"kind": "table", "steps": [{"register": 9}, {"register": 100}], "end": {"kind": "slide", "step": -40, "frames": 4}}"#, 7), [9, 100, 60, 20, 65516, 65476, 65476, 65476]);
    assert_eq!(pitches(r#""pitch": {"kind": "table", "steps": [0], "end": {"kind": "slide", "step": 7, "frames": 0}}"#, 3), [note, note + 7, note + 14, note + 21]);
}

// "The swell", against its sentences: a count from low to high and back, start calls
// into its round, taken as 0 during the delay; a size of depth cents that grows.
#[test]
fn the_swell() {
    let note = register(Clock::Pal, 6000) as i64;
    let size = register(Clock::Pal, 6031) as i64 - note;
    assert_eq!(size, 81);
    let swell = with(r#""pitch": {"kind": "swell", "delay": 2, "low": -1, "high": 2, "start": 1, "depth": 31, "growth": 24, "frames": 4}"#);
    // The round is -1 0 1 2 1 0; one call into it at the note-on.
    let counts = [0, 0, 2, 1, 0, -1, 0, 1, 2];
    // The size grows by 24/16 a call for 4 calls.
    let grown = [0, 1, 3, 4, 6, 6, 6, 6, 6];
    let expected: Vec<u16> = (0..9).map(|age| (note + counts[age] * (size + grown[age])) as u16).collect();
    assert_eq!(over(&swell, 8, |player| frequency(player, 0)), expected);
    // A start longer than the round is taken modulo it.
    let late = with(r#""pitch": {"kind": "swell", "delay": 0, "low": -1, "high": 2, "start": 7, "depth": 31, "growth": 0, "frames": 0}"#);
    assert_eq!(over(&late, 1, |player| frequency(player, 0)), [note as u16, (note + size) as u16]);
}

#[test]
fn the_envelope_table_and_the_cut() {
    let envelope = |player: &Player| (player.registers()[5] as u16) << 8 | player.registers()[6] as u16;
    let patch = patch(r#""envelope": {"kind": "table", "attack": 0, "decay": 8, "sustain": 15, "release": 5, "steps": [{"at": 2, "attack": 0, "decay": 8, "sustain": 9, "release": 6}, {"at": 5, "attack": 1, "decay": 1, "sustain": 1, "release": 1}]}, "wave": [{"control": ["gate", "noise"]}], "cut": {"kind": "envelope", "after": 2, "attack": 0, "decay": 0, "sustain": 0, "release": 0}"#);
    assert_eq!(over(&patch, 6, envelope), [0x08F5, 0x08F5, 0x0896, 0x0896, 0x0896, 0x1111, 0x1111]);

    // After the note-off the table writes no more, and the cut comes so many calls later.
    let mut player = Player::new(Clock::Pal);
    player.note_on(0, 60, &patch, Clock::Pal);
    for _ in 0..3 {
        player.call(0);
    }
    player.note_off(0);
    let after: Vec<u16> = (0..4).map(|_| { player.call(0); envelope(&player) }).collect();
    assert_eq!(after, [0x0896, 0x0000, 0x0000, 0x0000]);

    // A cut that does not wait is written before the gate is cleared.
    let at_once = Patch { cut: Some(sid_player::bank::Cut { after: 0, envelope: sid_player::bank::Adsr::from_word(0x0001) }), ..patch.clone() };
    let mut player = Player::new(Clock::Pal);
    player.note_on(0, 60, &at_once, Clock::Pal);
    player.take_writes();
    player.note_off(0);
    assert_eq!(player.take_writes(), [(5, 0x00), (6, 0x01), (4, 0x80)]);

    // The next note-on on the voice ends what the note before had waiting: its cut never
    // comes.
    let mut player = Player::new(Clock::Pal);
    player.note_on(0, 60, &patch, Clock::Pal);
    player.note_off(0);
    player.call(0);
    player.note_on(0, 62, &with(r#""pitch": {"kind": "steady"}"#), Clock::Pal);
    for _ in 0..4 {
        player.call(0);
        assert_eq!(envelope(&player), 0x09A9);
    }
}

#[test]
fn the_filter_programs_and_whose_the_filter_is() {
    let cutoffs = |member: &str, calls| over(&with(member), calls, cutoff);
    assert_eq!(cutoffs(r#""filter": {"kind": "table", "modes": ["low"], "resonance": 8, "steps": [1216, 1152, 1088], "end": {"kind": "hold"}}"#, 4), [1216, 1152, 1088, 1088, 1088]);
    assert_eq!(cutoffs(r#""filter": {"kind": "table", "modes": ["low"], "resonance": 8, "steps": [10, 20, 30], "end": {"kind": "loop", "from": 1}}"#, 5), [10, 20, 30, 20, 30, 20]);
    assert_eq!(cutoffs(r#""filter": {"kind": "sweep", "modes": [], "resonance": 0, "start": 2000, "step": 30}"#, 3), [2000, 2030, 2047, 2047]);
    assert_eq!(cutoffs(r#""filter": {"kind": "wrap", "modes": [], "resonance": 0, "start": 2000, "step": 30}"#, 3), [2000, 2030, 12, 42]);
    assert_eq!(cutoffs(r#""filter": {"kind": "wrap", "modes": [], "resonance": 0, "start": 10, "step": -30}"#, 2), [10, 2028, 1998]);

    // The filter is one: the note last started with a filter of its own moves it.
    let sweep = with(r#""filter": {"kind": "sweep", "modes": ["low"], "resonance": 1, "start": 100, "step": 10}"#);
    let table = with(r#""filter": {"kind": "table", "modes": ["high"], "resonance": 2, "steps": [900, 800, 700], "end": {"kind": "hold"}}"#);
    let routed = with(r#""filter": {"kind": "routed"}"#);
    let mut player = Player::new(Clock::Pal);
    player.note_on(0, 60, &sweep, Clock::Pal);
    player.call(0);
    assert_eq!(cutoff(&player), 110);
    player.note_on(1, 64, &table, Clock::Pal);
    assert_eq!((cutoff(&player), player.registers()[0x17], player.registers()[0x18]), (900, 0x23, 0x40));
    player.call(0);
    assert_eq!(cutoff(&player), 900, "the older note no longer moves the cutoff");
    player.call(1);
    assert_eq!(cutoff(&player), 800);
    // A routed note takes nothing over, and the program runs on after the note-off.
    player.note_on(2, 67, &routed, Clock::Pal);
    player.note_off(1);
    player.call(1);
    assert_eq!((cutoff(&player), player.registers()[0x17]), (700, 0x27));
}

// "Modulator": set only when the voice before this one holds no note; that voice is then
// silenced, and what its last note had running ends.
#[test]
fn the_modulator() {
    let ring = with(r#""modulator": {"pitch": {"kind": "interval", "cents": 700}}"#);
    let fixed = with(r#""modulator": {"pitch": {"kind": "register", "value": 4660}}"#);
    let slide = with(r#""pitch": {"kind": "table", "steps": [0], "end": {"kind": "slide", "step": 9, "frames": 0}}"#);

    // The voice before voice 1 is voice 3; before voice 2, voice 1.
    let mut player = Player::new(Clock::Pal);
    player.note_on(0, 60, &ring, Clock::Pal);
    assert_eq!((frequency(&player, 2), player.registers()[18]), (register(Clock::Pal, 6700), 0));
    player.note_on(1, 60, &fixed, Clock::Pal);
    assert_eq!(frequency(&player, 0), 4455, "voice 1 holds a note: it is left alone");
    assert_eq!(player.registers()[4], 0x41);

    // A note in its release counts as none: it is cut and its programs end.
    let mut player = Player::new(Clock::Pal);
    player.note_on(0, 60, &slide, Clock::Pal);
    player.note_off(0);
    player.call(0);
    assert_eq!((frequency(&player, 0), player.registers()[4]), (4464, 0x40));
    player.note_on(1, 72, &fixed, Clock::Pal);
    assert_eq!((frequency(&player, 0), player.registers()[4]), (4660, 0));
    player.call(0);
    assert_eq!(frequency(&player, 0), 4660, "the slide of the note that was there is over");
}

// "Another clock": the patch is played in its own clock's terms, and each frequency
// value is converted as it is written; a call is as long in time.
#[test]
fn a_patch_on_another_clock() {
    assert_eq!(call_cycles(17095, Clock::Ntsc, Clock::Ntsc), 17095);
    assert_eq!(call_cycles(17095, Clock::Ntsc, Clock::Pal), 16469);
    assert_eq!(call_cycles(19656, Clock::Pal, Clock::Ntsc), 20404);

    let patch = with(r#""pitch": {"kind": "table", "steps": [0, {"register": 10000}, {"offset": 100}, {"register": 65535}], "end": {"kind": "slide", "step": 1000, "frames": 2}}, "modulator": {"pitch": {"kind": "register", "value": 20000}}"#);
    let mut player = Player::new(Clock::Pal);
    player.note_on(0, 69, &patch, Clock::Ntsc);
    let mut found = vec![frequency(&player, 0)];
    for _ in 0..5 {
        player.call(0);
        found.push(frequency(&player, 0));
    }
    let convert = |value: u64| ((value * 1_022_727 + 985_248 / 2) / 985_248).min(65535) as u16;
    // The slide wraps in the patch's own terms, before the value is converted.
    assert_eq!(found, [convert(7218), convert(10000), convert(7318), 65535, convert(999), convert(1999)]);
    assert_eq!(found[0], 7493, "A4 from an NTSC patch is A4 on the PAL chip");
    assert_eq!(frequency(&player, 2), convert(20000));
}

// The player this one is to take over from plays a version 0 patch as this one plays its
// conversion: the same registers after every call, for programs whose pitch is the
// note's own or a register value (a pitch moved by cents is computed another way now).
#[test]
fn it_plays_a_version_0_patch_as_patchsynth_does() {
    let lines = [
        "patch lead 08F5 41,81x2,40@1 sweep:100:37 steady lp+hp:400:F cut@3:00F2",
        "patch drum 0889 80,41x3,10 wrap:FF0:9 tab:hold:=1234,=2345,=0456 - cut@0:0000",
        "patch held 00F0 10x4,20 pwm:100:140:24 tab:loop@1:=1000,=2000,=3000 bp:123:4",
        "patch slid 2468 41 const:ABC tab:slide@-300x5:=4000 -",
    ];
    for line in lines {
        let old = sid_player::patch::Patch::parse_line(line).unwrap().unwrap();
        let new = Patch::from_version0(&old).unwrap();
        // The pulse width is compared where the old player writes it: a patch with pulse
        // in its waveforms.
        let pulse = old.wave.iter().any(|&(control, _)| control & 0x40 != 0);
        let mut synth = PatchSynth::new(vec![old]);
        let mut theirs = [0u8; 25];
        let mut ours = Player::new(Clock::Pal);
        ours.poke(0x18, 0x0F);
        for frame in 0..40 {
            match frame {
                0 => {
                    synth.note_on_voice(0, 60, 0, 0.0);
                    ours.note_on(0, 60, &new, Clock::Pal);
                }
                _ => ours.call(0),
            }
            if frame == 17 {
                synth.note_off_voice(0);
                ours.note_off(0);
            }
            for (register, value) in synth.frame() {
                theirs[register as usize] = value;
            }
            if frame == 17 {
                // Theirs clears the gate with the next frame's writes.
                continue;
            }
            let ours = ours.registers();
            let same = |range: std::ops::Range<usize>| assert_eq!(theirs[range.clone()], ours[range.clone()], "{line}: frame {frame}, registers {range:?}");
            same(0..2);
            if pulse {
                same(2..4);
            }
            same(4..7);
            same(0x15..0x19);
        }
    }
}
