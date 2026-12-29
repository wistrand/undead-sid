//! Version 1 of the .sidpatch format (docs/sidpatch.md) as the bank module reads and
//! writes it. Every patch here is written by hand for the test; none is from a tune.

use sid_player::bank::{self, Adsr, Bank, Clock, Cut, Envelope, Filter, Model, Modulator, Patch, Pitch, PitchEnd, PitchStep, Pulse, TableEnd, Tone, WaveStep};
use sid_player::json::{self, Value};

fn doc(name: &str) -> String {
    let path = format!("{}/../../docs/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The example bank in the spec, as its text.
fn example() -> String {
    let spec = doc("sidpatch.md");
    let fence = "```";
    let from = spec.find(&format!("{fence}json\n")).expect("the spec has an example") + 8;
    spec[from..from + spec[from..].find(fence).unwrap()].to_string()
}

/// A bank of one patch, the patch given as the members after its id and name.
fn one(members: &str) -> Result<Bank, String> {
    Bank::parse(&format!(r#"{{"sidpatch": 1, "patches": [{{"id": "a", "name": "one", {members}}}]}}"#))
}

const PLAIN: &str = r#""envelope": {"kind": "fixed", "attack": 0, "decay": 9, "sustain": 0, "release": 9}, "wave": [{"control": ["gate", "saw"]}]"#;

/// Why the one patch of a bank is a placeholder.
fn why(members: &str) -> String {
    let bank = Bank::parse(&format!(r#"{{"sidpatch": 1, "patches": [{{"id": "a", "name": "one", {members}}}, {{"id": "b", "name": "two", {PLAIN}}}]}}"#)).expect("the second patch can be read");
    assert_eq!(bank.patches[0].id.as_deref(), Some("a"), "a placeholder keeps its id");
    assert_eq!(bank.patches[0].name, "one?");
    assert_eq!(bank.patches[0].played(), Patch::placeholder());
    bank.patches[0].patch.clone().expect_err("the patch is a placeholder")
}

// "Pitch, exactly": the check values the spec prints, and the numbers the code holds.
#[test]
fn pitch_is_the_specs() {
    assert_eq!(bank::register(Clock::Pal, 6000), 4455);
    assert_eq!(bank::register(Clock::Pal, 6900), 7493);
    assert_eq!(bank::register(Clock::Pal, 0), 139);
    assert_eq!(bank::register(Clock::Ntsc, 6900), 7218);
    // An octave up is computed from its own cents, not by doubling the rounded value.
    assert_eq!(bank::register(Clock::Pal, 8100), 14985);
    // Above the register's reach, and far below it.
    assert_eq!(bank::register(Clock::Pal, 12700), 0xFFFF);
    assert_eq!(bank::register(Clock::Pal, i32::MAX), 0xFFFF);
    assert_eq!(bank::register(Clock::Pal, -12000), 0);
    assert_eq!(bank::register(Clock::Pal, i32::MIN), 0);
    // -100 cents is octave -1 and 1100, not octave 0 and -100.
    assert_eq!(bank::register(Clock::Pal, -100), 131);
    // The nearest value at every pitch, or the one beside it where the exact pitch is
    // within a thousandth of half way.
    for clock in [Clock::Pal, Clock::Ntsc] {
        for cents in -14000..15000 {
            let exact = (440.0 * 2f64.powf((cents as f64 - 6900.0) / 1200.0) * 16_777_216.0 / clock.hz() as f64).min(65535.0);
            let got = bank::register(clock, cents) as f64;
            assert!((got - exact).abs() <= 0.501, "{cents} cents on {clock:?}: {got}, {exact}");
        }
    }
}

// What the code computes with is what docs/sidpatch-1.tables.json publishes: the step of
// the spec done by hand from the file's numbers gives the same register.
#[test]
fn the_numbers_in_the_code_are_the_published_ones() {
    let tables = json::parse(&doc("sidpatch-1.tables.json")).unwrap();
    let cents: Vec<u64> = tables.get("cents").and_then(Value::as_array).unwrap().iter().map(|v| v.as_i64().unwrap() as u64).collect();
    for (clock, name) in [(Clock::Pal, "pal"), (Clock::Ntsc, "ntsc")] {
        let base = tables.get("base").and_then(|b| b.get(name)).and_then(Value::as_i64).unwrap() as u64;
        for r in 0..1200 {
            // Octave 5: the shift is 35.
            let by_hand = ((base * cents[r] + (1 << 34)) >> 35).min(65535) as u16;
            assert_eq!(bank::register(clock, 6000 + r as i32), by_hand, "{name} {r}");
        }
    }
}

#[test]
fn the_specs_example_is_read_and_written_as_it_stands() {
    let text = example();
    let bank = Bank::parse(&text).expect("the example is a bank");
    assert!(bank.remarks.is_empty(), "{:?}", bank.remarks);
    assert_eq!((bank.clock, bank.rate, bank.model), (Clock::Pal, None, Some(Model::Mos6581)));
    assert!(bank.notice.as_deref().unwrap().starts_with("Derived from the tune Example"));
    assert_eq!(bank.patches.len(), 2);

    let drum = bank.find("1").unwrap();
    assert_eq!(drum.name, "drum");
    let patch = drum.patch.as_ref().unwrap();
    assert_eq!(patch.envelope, Envelope { start: Adsr::from_word(0x08F5), steps: vec![(4, Adsr::from_word(0x0896))] });
    assert_eq!(patch.wave, [WaveStep { control: 0x41, frames: 1 }, WaveStep { control: 0x81, frames: 1 }, WaveStep { control: 0x41, frames: 5 }]);
    assert_eq!(patch.wave_loop, Some(1));
    assert_eq!(patch.pulse, Some(Pulse::Sweep { start: 2048, step: 10 }));
    assert_eq!(patch.pitch, Some(Pitch::Table { steps: vec![PitchStep::Cents(2400), PitchStep::Cents(1200), PitchStep::Cents(0)], end: PitchEnd::Hold }));
    assert_eq!(patch.filter, Some(Filter::Table { tone: Tone { modes: 0x10, resonance: 8 }, steps: vec![1216, 1152, 1088, 1024, 960, 896, 832, 768], end: TableEnd::Hold }));
    assert_eq!(patch.cut, Some(Cut { after: 2, envelope: Adsr::default() }));
    assert_eq!((bank.clock_of(patch), bank.rate_of(patch)), (Clock::Pal, 19656));

    let bass = bank.find("2").unwrap().patch.as_ref().unwrap();
    assert_eq!(bass.pulse, Some(Pulse::Swing { low: 256, high: 504, step: 8, start: Some(380) }));
    assert_eq!(bass.pitch, Some(Pitch::Table { steps: vec![PitchStep::Offset(0), PitchStep::Offset(12), PitchStep::Offset(0), PitchStep::Offset(-12)], end: PitchEnd::Loop(0) }));
    assert_eq!((&bass.filter, bass.cut, bass.modulator), (&None, None, None));

    // The writer's layout is the example's.
    assert_eq!(bank.to_json().unwrap(), text);
}

#[test]
fn every_kind_is_written_and_read_back() {
    let tone = Tone { modes: 0x60, resonance: 15 };
    let plain = Patch::placeholder();
    let patches = vec![
        Patch { clock: Some(Clock::Ntsc), rate: Some(4274), ..plain.clone() },
        Patch { pulse: Some(Pulse::Fixed(4095)), pitch: Some(Pitch::Swell { delay: 12, low: -3, high: 3, start: 2, depth: 31, growth: -8, frames: 40 }), filter: Some(Filter::Routed), ..plain.clone() },
        Patch { pulse: Some(Pulse::Wrap { start: 0, step: -32768 }), pitch: Some(Pitch::Table { steps: vec![PitchStep::Register(65535), PitchStep::Cents(-32000), PitchStep::Offset(-65535)], end: PitchEnd::Slide { step: -300, frames: 0 } }), filter: Some(Filter::Fixed { tone, cutoff: 2047 }), ..plain.clone() },
        Patch { pulse: Some(Pulse::Swing { low: 0, high: 4095, step: 32767, start: None }), pitch: Some(Pitch::Table { steps: vec![PitchStep::Cents(0); 4], end: PitchEnd::Loop(3) }), filter: Some(Filter::Sweep { tone, start: 0, step: 32767 }), ..plain.clone() },
        Patch { filter: Some(Filter::Wrap { tone: Tone { modes: 0, resonance: 0 }, start: 2047, step: -1 }), modulator: Some(Modulator::Interval(-1200)), wave: vec![WaveStep { control: 0, frames: 255 }, WaveStep { control: 0xFF, frames: 1 }], wave_loop: Some(0), ..plain.clone() },
        Patch { filter: Some(Filter::Table { tone, steps: vec![0, 2047], end: TableEnd::Loop(1) }), modulator: Some(Modulator::Register(0)), envelope: Envelope { start: Adsr::from_word(0xFFFF), steps: vec![(1, Adsr::default()), (65535, Adsr::from_word(0x1234))] }, cut: Some(Cut { after: 255, envelope: Adsr::from_word(0xABCD) }), ..plain.clone() },
    ];
    let mut bank = Bank { clock: Clock::Ntsc, rate: Some(17095), model: Some(Model::Mos8580), title: Some("a \"title\"".to_string()), subsong: Some(256), seconds: Some(0), tool: Some("test 1".to_string()), ..Bank::default() };
    for (place, patch) in patches.into_iter().enumerate() {
        bank.patches.push(bank::Slot { id: Some(format!("p{place}")), name: format!("patch {place}"), patch: Ok(patch) });
    }
    let text = bank.to_json().unwrap();
    assert_eq!(Bank::parse(&text).unwrap(), bank, "{text}");
    // A patch on the bank's clock steps at the bank's rate; its own rate comes first.
    let own = bank.patches[0].patch.as_ref().unwrap();
    assert_eq!(bank.rate_of(own), 4274);
    assert_eq!(bank.rate_of(bank.patches[1].patch.as_ref().unwrap()), 17095);
}

// A file's rate is in cycles of the file's clock: a patch on another clock that names no
// rate steps once a video frame of its own.
#[test]
fn a_rate_is_not_taken_across_clocks() {
    let bank = Bank::parse(&format!(r#"{{"sidpatch": 1, "rate": 4914, "patches": [{{"id": "a", "name": "a", {PLAIN}}}, {{"id": "b", "name": "b", "clock": "ntsc", {PLAIN}}}, {{"id": "c", "name": "c", "clock": "ntsc", "rate": 5000, {PLAIN}}}, {{"id": "d", "name": "d", "clock": "pal", {PLAIN}}}]}}"#)).unwrap();
    let rates: Vec<u32> = bank.patches.iter().map(|slot| bank.rate_of(slot.patch.as_ref().unwrap())).collect();
    assert_eq!(rates, [4914, 17095, 5000, 4914]);
}

#[test]
fn numbers_are_integers_however_spelled() {
    let bank = one(r#""envelope": {"kind": "fixed", "attack": 2.0, "decay": 90e-1, "sustain": -0, "release": 0.9e1}, "wave": [{"control": ["gate"], "frames": 1e1}]"#).unwrap();
    let patch = bank.patches[0].patch.as_ref().unwrap();
    assert_eq!((patch.envelope.start, patch.wave[0].frames), (Adsr::from_word(0x2909), 10));
    assert!(why(r#""envelope": {"kind": "fixed", "attack": 2.5, "decay": 9, "sustain": 0, "release": 9}, "wave": [{"control": ["gate"]}]"#).contains("envelope.attack"));
    assert!(why(r#""envelope": {"kind": "fixed", "attack": "2", "decay": 9, "sustain": 0, "release": 9}, "wave": [{"control": ["gate"]}]"#).contains("envelope.attack"));
}

// "What a reader does": a key the reader does not know is ignored, anywhere.
#[test]
fn unknown_keys_are_ignored() {
    let with = Bank::parse(r#"{"sidpatch": 1, "later": [1, {"x": null}], "$schema": "x", "patches": [{"id": "a", "name": "one", "later": true, "envelope": {"kind": "fixed", "attack": 0, "decay": 9, "sustain": 0, "release": 9, "later": 1}, "wave": [{"control": ["gate", "saw"], "later": "x"}]}]}"#).unwrap();
    let without = one(PLAIN).unwrap();
    assert_eq!(with, without);
    assert!(with.remarks.is_empty());
}

#[test]
fn a_patch_that_cannot_be_read_is_a_placeholder_that_says_why() {
    let cases = [
        (r#""wave": [{"control": ["gate"]}]"#, "envelope is missing"),
        (r#""envelope": {"kind": "curve"}, "wave": [{"control": ["gate"]}]"#, "envelope.kind \"curve\" is not known"),
        (r#""envelope": {"kind": "fixed", "attack": 16, "decay": 0, "sustain": 0, "release": 0}, "wave": [{"control": ["gate"]}]"#, "envelope.attack must be an integer from 0 to 15, not 16"),
        (r#""envelope": {"kind": "table", "attack": 0, "decay": 0, "sustain": 0, "release": 0, "steps": [{"at": 4, "attack": 0, "decay": 0, "sustain": 0, "release": 0}, {"at": 4, "attack": 0, "decay": 0, "sustain": 0, "release": 0}]}, "wave": [{"control": ["gate"]}]"#, "does not come after"),
        (r#""envelope": {"kind": "fixed", "attack": 0, "decay": 0, "sustain": 0, "release": 0}, "wave": []"#, "wave has 0 steps"),
        (r#""envelope": {"kind": "fixed", "attack": 0, "decay": 0, "sustain": 0, "release": 0}, "wave": [{"control": ["gate", "square"]}]"#, "\"square\" is not one of its names"),
        (r#""envelope": {"kind": "fixed", "attack": 0, "decay": 0, "sustain": 0, "release": 0}, "wave": [{"control": ["gate", "gate"]}]"#, "is there twice"),
    ];
    for (members, reason) in cases {
        let found = why(members);
        assert!(found.contains(reason), "{members}: {found}");
    }
    // The rest each add one thing to a patch that reads.
    let more = [
        (r#""wave_loop": 1"#, "wave_loop is 1, past the last of 1 steps"),
        (r#""pulse": {"kind": "swing", "low": 500, "high": 500, "step": 1}"#, "pulse.low 500 is not below pulse.high 500"),
        (r#""pulse": {"kind": "swing", "low": 100, "high": 500, "step": 1, "start": 99}"#, "pulse.start must be an integer from 100 to 500"),
        (r#""pulse": {"kind": "swing", "low": 100, "high": 500, "step": 0}"#, "pulse.step"),
        (r#""pulse": {"kind": "fixed", "width": 4096}"#, "pulse.width"),
        (r#""pulse": {"kind": "random"}"#, "pulse.kind \"random\" is not known"),
        (r#""pulse": 2048"#, "pulse must be an object"),
        (r#""pitch": {"kind": "table", "steps": [], "end": {"kind": "hold"}}"#, "pitch.steps is empty"),
        (r#""pitch": {"kind": "table", "steps": [0]}"#, "pitch.end is missing"),
        (r#""pitch": {"kind": "table", "steps": [0, 1], "end": {"kind": "loop", "from": 2}}"#, "pitch.end.from is 2, past the last of 2 steps"),
        (r#""pitch": {"kind": "table", "steps": [32001], "end": {"kind": "hold"}}"#, "is not a number of cents"),
        (r#""pitch": {"kind": "table", "steps": [{"offset": 1, "register": 2}], "end": {"kind": "hold"}}"#, "a kind of step that is not known"),
        (r#""pitch": {"kind": "table", "steps": [{"hertz": 440}], "end": {"kind": "hold"}}"#, "a kind of step that is not known"),
        (r#""pitch": {"kind": "table", "steps": [0], "end": {"kind": "bounce"}}"#, "pitch.end.kind \"bounce\" is not known"),
        (r#""pitch": {"kind": "chord"}"#, "pitch.kind \"chord\" is not known"),
        (r#""pitch": {"kind": "swell", "delay": 0, "low": 2, "high": 2, "start": 0, "depth": 10, "growth": 0, "frames": 0}"#, "pitch.low 2 is not below pitch.high 2"),
        (r#""filter": {"kind": "fixed", "modes": ["low"], "resonance": 0}"#, "filter.cutoff is missing"),
        (r#""filter": {"kind": "fixed", "modes": ["notch"], "resonance": 0, "cutoff": 0}"#, "filter.modes"),
        (r#""filter": {"kind": "table", "modes": [], "resonance": 0, "steps": [2048], "end": {"kind": "hold"}}"#, "is not a cutoff"),
        (r#""filter": {"kind": "table", "modes": [], "resonance": 0, "steps": [1], "end": {"kind": "slide", "step": 1, "frames": 1}}"#, "filter.end.kind \"slide\" is not known"),
        (r#""filter": {"kind": "follow"}"#, "filter.kind \"follow\" is not known"),
        (r#""cut": {"kind": "gate", "after": 0}"#, "cut.kind \"gate\" is not known"),
        (r#""cut": {"kind": "envelope", "after": 256, "attack": 0, "decay": 0, "sustain": 0, "release": 0}"#, "cut.after"),
        (r#""modulator": {"pitch": {"kind": "interval"}}"#, "modulator.pitch.cents is missing"),
        (r#""modulator": {"pitch": {"kind": "program"}}"#, "modulator.pitch.kind \"program\" is not known"),
        (r#""modulator": {}"#, "modulator.pitch is missing"),
        (r#""clock": "secam""#, "clock \"secam\" is not known"),
        (r#""rate": 999"#, "rate must be an integer from 1000 to 100000, not 999"),
    ];
    for (member, reason) in more {
        let found = why(&format!("{PLAIN}, {member}"));
        assert!(found.contains(reason), "{member}: {found}");
    }
    // A table longer than a table may be: the reason says so.
    let long = format!(r#"{PLAIN}, "pitch": {{"kind": "table", "steps": [{}0], "end": {{"kind": "hold"}}}}"#, "0, ".repeat(1024));
    assert!(why(&long).contains("1025 steps, more than the 1024"));
    // And what is allowed at its edge.
    assert!(one(&format!(r#"{PLAIN}, "filter": {{"kind": "fixed", "modes": [], "resonance": 0, "cutoff": 0}}, "pitch": {{"kind": "steady"}}"#)).is_ok());
}

#[test]
fn ids_and_names() {
    let bank = Bank::parse(&format!(r#"{{"sidpatch": 1, "patches": [{{"id": "x", "name": "first", {PLAIN}}}, {{"id": "x", "name": "second", {PLAIN}}}, {{"id": "X", "name": "third", {PLAIN}}}, {{"name": "fourth", {PLAIN}}}, {{"id": 5, "name": "fifth", {PLAIN}}}, {{"id": "6", {PLAIN}}}, 7]}}"#)).unwrap();
    let ids: Vec<Option<&str>> = bank.patches.iter().map(|slot| slot.id.as_deref()).collect();
    // Of two patches with one id the first keeps it; ids are compared exactly.
    assert_eq!(ids, [Some("x"), None, Some("X"), None, None, Some("6"), None]);
    let names: Vec<&str> = bank.patches.iter().map(|slot| slot.name.as_str()).collect();
    assert_eq!(names, ["first", "second", "third", "fourth?", "fifth?", "unreadable?", "unreadable?"]);
    assert_eq!(bank.find("x").unwrap().name, "first");
    assert!(bank.patches[1].patch.is_ok(), "the second of two with one id still reads");
    assert!(bank.remarks.iter().any(|remark| remark.contains("patch 2") && remark.contains("same id")));
    assert_eq!(bank.remarks.iter().filter(|remark| remark.contains("placeholder")).count(), 4);
    // 64 characters, counted as code points.
    let long = "é".repeat(64);
    assert!(Bank::parse(&format!(r#"{{"sidpatch": 1, "patches": [{{"id": "{long}", "name": "{long}", {PLAIN}}}]}}"#)).is_ok());
    assert!(Bank::parse(&format!(r#"{{"sidpatch": 1, "patches": [{{"id": "{long}é", "name": "n", {PLAIN}}}]}}"#)).is_err());
    assert!(Bank::parse(&format!(r#"{{"sidpatch": 1, "patches": [{{"id": "", "name": "n", {PLAIN}}}]}}"#)).is_err());
}

#[test]
fn the_top_level() {
    for (text, reason) in [
        // What does not start with { is version 0, and refused as that.
        ("[1]", "expected"),
        ("{\"a\": 1} x", "something after"),
        ("{\"patches\": []}", "no sidpatch key"),
        ("{\"sidpatch\": 2, \"patches\": []}", "version 2 is not known"),
        ("{\"sidpatch\": \"1\", \"patches\": []}", "is not known"),
        ("{\"sidpatch\": 1}", "no list of patches"),
        ("{\"sidpatch\": 1, \"patches\": []}", "no patches"),
        ("{\"sidpatch\": 1, \"patches\": [{\"id\": \"a\", \"name\": \"n\"}]}", "not one patch that can be read; patch 1 (a) plays as a placeholder: envelope is missing"),
        ("{\"sidpatch\": 1,", "line 1, column 16"),
    ] {
        let error = Bank::parse(text).expect_err(text);
        assert!(error.contains(reason), "{text}: {error}");
    }
    // 1.0 is 1.
    assert!(Bank::parse(&format!(r#" {{"sidpatch": 1.0, "patches": [{{"id": "a", "name": "n", {PLAIN}}}]}}"#)).is_ok());

    // A hint with a wrong value is ignored and said.
    let bank = Bank::parse(&format!(r#"{{"sidpatch": 1, "model": "6582", "title": 5, "subsong": 0, "seconds": "60", "author": "a", "patches": [{{"id": "a", "name": "n", {PLAIN}}}]}}"#)).unwrap();
    assert_eq!((bank.model, &bank.title, bank.subsong, bank.seconds, bank.author.as_deref()), (None, &None, None, None, Some("a")));
    assert_eq!(bank.remarks.len(), 4, "{:?}", bank.remarks);
    assert!(bank.patches[0].patch.is_ok());

    // A clock the reader does not know takes the patches that have none of their own.
    let bank = Bank::parse(&format!(r#"{{"sidpatch": 1, "clock": "secam", "patches": [{{"id": "a", "name": "a", {PLAIN}}}, {{"id": "b", "name": "b", "clock": "ntsc", {PLAIN}}}]}}"#)).unwrap();
    assert!(bank.patches[0].patch.as_ref().is_err_and(|why| why.contains("the file's clock \"secam\" is not known")));
    assert!(bank.patches[1].patch.is_ok());
    // The reason is said for each patch it takes, and is short however long the value.
    let long = "x".repeat(5000);
    let bank = Bank::parse(&format!(r#"{{"sidpatch": 1, "clock": "{long}", "patches": [{{"id": "a", "name": "a", {PLAIN}}}, {{"id": "b", "name": "b", "clock": "ntsc", {PLAIN}}}]}}"#)).unwrap();
    assert!(bank.patches[0].patch.as_ref().is_err_and(|why| why.starts_with("the file's clock \"xxx") && why.len() < 130));
    assert!(bank.remarks.iter().all(|remark| remark.len() < 200), "{:?}", bank.remarks);

    // A rate that is wrong takes the patches that would step at it: on the file's clock,
    // with no rate of their own.
    let bank = Bank::parse(&format!(r#"{{"sidpatch": 1, "rate": 10, "patches": [{{"id": "a", "name": "a", {PLAIN}}}, {{"id": "b", "name": "b", "rate": 19656, {PLAIN}}}, {{"id": "c", "name": "c", "clock": "ntsc", {PLAIN}}}, {{"id": "d", "name": "d", "clock": "pal", {PLAIN}}}]}}"#)).unwrap();
    let read: Vec<bool> = bank.patches.iter().map(|slot| slot.patch.is_ok()).collect();
    assert_eq!(read, [false, true, true, false]);
    assert!(bank.patches[0].patch.as_ref().is_err_and(|why| why.contains("the file's rate must be")));
}

#[test]
fn a_writer_refuses_what_is_not_a_bank() {
    let slot = |id: Option<&str>, name: &str| bank::Slot { id: id.map(str::to_string), name: name.to_string(), patch: Ok(Patch::placeholder()) };
    let bank = |patches: Vec<bank::Slot>| Bank { patches, ..Bank::default() }.to_json();
    assert!(bank(vec![slot(Some("a"), "n")]).is_ok());
    assert!(bank(vec![]).is_err());
    assert!(bank(vec![slot(None, "n")]).is_err());
    assert!(bank(vec![slot(Some("a"), "")]).is_err());
    assert!(bank(vec![slot(Some("a"), "n"), slot(Some("a"), "m")]).is_err());
    assert!(bank(vec![bank::Slot { id: Some("a".to_string()), name: "n?".to_string(), patch: Err("why".to_string()) }]).is_err());
}

// "From version 0": every form of a version 0 line.
#[test]
fn version_0_is_read_as_version_1() {
    let text = "# sidpatch v0: made by hand\n\
        # clock 1022727 Hz (NTSC): the register values below are for this clock\n\
        # the tune's player is called every 4274 cycles, not once a frame\n\
        patch lead 08F5 40,81x2,40@1 const:800 steady -   # 3 notes\n\
        patch bare 00F0 10 - steady lp+hp:400:F cut@2:00F0\n\
        patch drum 0889 41,80x2,40 sweep:100:-20 tab:hold:24,=1234,-0.5 -\n\
        patch back 0000 40,41 wrap:FFF:16 tab:loop@1:0,12 bp:7FF:0\n\
        patch again 0000 40,41@0 pwm:100:200:8 tab:slide@-30x9:0 -\n\
        patch arp 0000 41 - arp:0,4,7@2 -\n\
        patch fall 0000 41 - drum:3:1 -\n\
        patch wob 0000 41 - vib:1:4 -\n\
        patch grow 0000 41 - swell:12:-3:3:2:31:-0.5:40 -\n\
        patch high 0000 41 - tab:hold:60,-320 -\n";
    let bank = Bank::parse(text).unwrap();
    assert!(bank.remarks.is_empty(), "{:?}", bank.remarks);
    assert_eq!((bank.clock, bank.rate), (Clock::Ntsc, Some(4274)));
    let ids: Vec<&str> = bank.patches.iter().filter_map(|slot| slot.id.as_deref()).collect();
    assert_eq!(ids, ["1", "2", "3", "4", "5", "6", "7", "8", "9", "10"]);
    let patch = |name: &str| bank.patches.iter().find(|slot| slot.name == name).unwrap().patch.clone().unwrap();
    let controls = |name: &str| patch(name).wave.iter().map(|step| (step.control, step.frames)).collect::<Vec<_>>();

    // The gate at call 0 whatever step 0 says.
    assert_eq!(controls("lead"), [(0x41, 1), (0x81, 2), (0x40, 1)]);
    assert_eq!(patch("lead").wave_loop, Some(1));
    assert_eq!(patch("lead").envelope, Envelope { start: Adsr { attack: 0, decay: 8, sustain: 15, release: 5 }, steps: vec![] });
    assert_eq!(patch("lead").pulse, Some(Pulse::Fixed(0x800)));
    assert_eq!((patch("lead").pitch, patch("lead").filter), (None, None));
    // No gate in any step: held for the whole note.
    assert_eq!(controls("bare"), [(0x11, 1)]);
    assert_eq!(patch("bare").pulse, None);
    assert_eq!(patch("bare").filter, Some(Filter::Fixed { tone: Tone { modes: 0x50, resonance: 15 }, cutoff: 0x400 }));
    assert_eq!(patch("bare").cut, Some(Cut { after: 2, envelope: Adsr { attack: 0, decay: 0, sustain: 15, release: 0 } }));
    // A step without the gate after one with it stays as written.
    assert_eq!(controls("drum"), [(0x41, 1), (0x80, 2), (0x40, 1)]);
    assert_eq!(patch("drum").pulse, Some(Pulse::Sweep { start: 0x100, step: -20 }));
    assert_eq!(patch("drum").pitch, Some(Pitch::Table { steps: vec![PitchStep::Cents(2400), PitchStep::Register(0x1234), PitchStep::Cents(-50)], end: PitchEnd::Hold }));
    assert_eq!(controls("back"), [(0x41, 1), (0x41, 1)]);
    assert_eq!(patch("back").pulse, Some(Pulse::Wrap { start: 0xFFF, step: 16 }));
    assert_eq!(patch("back").pitch, Some(Pitch::Table { steps: vec![PitchStep::Cents(0), PitchStep::Cents(1200)], end: PitchEnd::Loop(1) }));
    // Back at a step 0 without the gate, version 0 wrote it without: a step more.
    assert_eq!(controls("again"), [(0x41, 1), (0x40, 1), (0x41, 1)]);
    assert_eq!(patch("again").wave_loop, Some(1));
    assert_eq!(patch("again").pulse, Some(Pulse::Swing { low: 0x100, high: 0x200, step: 8, start: None }));
    assert_eq!(patch("again").pitch, Some(Pitch::Table { steps: vec![PitchStep::Cents(0)], end: PitchEnd::Slide { step: -30, frames: 9 } }));
    // The three forms that are tables now.
    let c = PitchStep::Cents;
    assert_eq!(patch("arp").pitch, Some(Pitch::Table { steps: vec![c(0), c(0), c(400), c(400), c(700), c(700)], end: PitchEnd::Loop(0) }));
    assert_eq!(patch("fall").pitch, Some(Pitch::Table { steps: vec![c(300), c(200), c(100), c(0)], end: PitchEnd::Hold }));
    assert_eq!(patch("wob").pitch, Some(Pitch::Table { steps: vec![c(0), c(100), c(0), c(-100)], end: PitchEnd::Loop(0) }));
    assert_eq!(patch("grow").pitch, Some(Pitch::Swell { delay: 12, low: -3, high: 3, start: 2, depth: 31, growth: -8, frames: 40 }));
    // Version 0 went no more than four octaves up.
    assert_eq!(patch("high").pitch, Some(Pitch::Table { steps: vec![c(4800), c(-32000)], end: PitchEnd::Hold }));

    // Written as version 1 and read again, it is the same bank.
    assert_eq!(Bank::parse(&bank.to_json().unwrap()).unwrap(), bank);
    // A version 0 file that is no bank is refused as version 0 refused it.
    assert!(Bank::parse("patch broken").is_err());
    assert!(Bank::parse("# nothing\n").is_err());
}

// "pitch", kind chords: read, written back the same, and played by the chord a note names.
#[test]
fn a_pitch_of_chords_is_read_written_and_played() {
    let text = r#"{"sidpatch": 1, "patches": [{"id": "1", "name": "arp", "envelope": {"kind": "fixed", "attack": 0, "decay": 9, "sustain": 10, "release": 9}, "wave": [{"control": ["gate", "pulse"]}], "pitch": {"kind": "chords", "chords": [{"steps": [0, 400, 700], "end": {"kind": "loop"}}, {"steps": [0, 300, {"offset": 5}], "end": {"kind": "hold"}}]}}]}"#;
    let bank = Bank::parse(text).unwrap();
    let patch = bank.patches[0].patch.clone().unwrap();
    let Some(Pitch::Chords(chords)) = &patch.pitch else { panic!("{:?}", patch.pitch) };
    assert_eq!(chords.len(), 2);
    let again = Bank::parse(&bank.to_json().unwrap()).unwrap();
    assert_eq!(again.patches[0].patch, bank.patches[0].patch);

    let frequency = |player: &sid_player::play::Player| u16::from_le_bytes([player.registers()[0], player.registers()[1]]);
    let third = |chord: usize| {
        let mut player = sid_player::play::Player::new(Clock::Pal);
        player.note_on_chord(0, 60, &patch, Clock::Pal, chord);
        player.call(0);
        frequency(&player)
    };
    assert_eq!((third(0), third(1), third(7)), (bank::register(Clock::Pal, 6400), bank::register(Clock::Pal, 6300), bank::register(Clock::Pal, 6400)));
}
