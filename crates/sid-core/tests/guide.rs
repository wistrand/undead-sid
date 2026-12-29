//! The guide's examples, read off the page and played: what the text tells a reader to
//! look for is what the model does. A number here that fails is a number to change in
//! `guide/chip.md` or `guide/techniques.md` too.

use sid_core::filter::FilterParams;
use sid_core::guide::{CHIP, TECHNIQUES};
use sid_core::{ChipModel, Sid};
use ChipModel::{Mos6581, Mos8580};

const FRAME: usize = 19_656;
const SECOND: usize = 985_248;

type Writes = Vec<(u64, u8, u8)>;

/// The writes of the example of that name, in the order of the page.
fn example(name: &str) -> Writes {
    let head = format!("**Example `{name}`**");
    let text = [CHIP, TECHNIQUES].into_iter().find(|text| text.contains(&head)).unwrap_or_else(|| panic!("no example {name}"));
    let hex = |cell: &str| u32::from_str_radix(cell.trim().strip_prefix('$').unwrap(), 16).unwrap();
    let rows: Writes = text[text.find(&head).unwrap()..]
        .lines()
        .skip(1)
        .skip_while(|line| !line.starts_with('|'))
        .take_while(|line| line.starts_with('|'))
        .filter_map(|line| {
            let cells: Vec<&str> = line.split('|').collect();
            let cycle = cells.get(1)?.trim().parse().ok()?;
            let register = hex(cells[2]);
            assert!((0xD400..=0xD418).contains(&register), "{name}: {line}");
            Some((cycle, (register - 0xD400) as u8, hex(cells[3]) as u8))
        })
        .collect();
    assert!(!rows.is_empty() && rows.windows(2).all(|pair| pair[0].0 <= pair[1].0), "{name}: {rows:?}");
    rows
}

/// The example with the value of one of its writes changed: the write to that
/// register at or after that cycle.
fn with(mut writes: Writes, from: u64, register: u16, value: u8) -> Writes {
    let one = writes.iter_mut().find(|w| w.0 >= from && w.1 as u16 == register - 0xD400).expect("such a write");
    one.2 = value;
    writes
}

/// What a chip gives in each cycle: each voice's envelope level and output, the mix.
struct Played {
    level: Vec<[u8; 3]>,
    voice: Vec<[f32; 3]>,
    out: Vec<f32>,
    osc3: Vec<u8>,
    env3: Vec<u8>,
}

fn play(model: ChipModel, writes: &Writes, cycles: usize) -> Played {
    let mut sid = Sid::new(model);
    let mut played = Played { level: Vec::new(), voice: Vec::new(), out: Vec::new(), osc3: Vec::new(), env3: Vec::new() };
    let mut next = 0;
    for cycle in 0..cycles as u64 {
        while next < writes.len() && writes[next].0 == cycle {
            sid.write(writes[next].1, writes[next].2);
            next += 1;
        }
        sid.clock();
        played.level.push([0, 1, 2].map(|voice| sid.envelope(voice)));
        played.voice.push([0, 1, 2].map(|voice| sid.voice_output(voice)));
        played.out.push(sid.output());
        played.osc3.push(sid.read(0x1B));
        played.env3.push(sid.read(0x1C));
    }
    played
}

impl Played {
    fn of(&self, voice: usize, range: std::ops::Range<usize>) -> Vec<f32> {
        self.voice[range].iter().map(|v| v[voice]).collect()
    }
    /// The cycles in which voice 1 dropped by more than `by`.
    fn drops(&self, range: std::ops::Range<usize>, by: f32) -> Vec<usize> {
        range.filter(|&c| c > 0 && self.voice[c][0] < self.voice[c - 1][0] - by).collect()
    }
    /// The cycles in which voice 1 rose by more than `by`.
    fn rises(&self, range: std::ops::Range<usize>, by: f32) -> Vec<usize> {
        range.filter(|&c| c > 0 && self.voice[c][0] > self.voice[c - 1][0] + by).collect()
    }
    fn first_level(&self, from: usize, wanted: impl Fn(u8) -> bool) -> usize {
        (from..self.level.len()).find(|&c| wanted(self.level[c][0])).expect("the level gets there")
    }
    fn moves(&self, range: std::ops::Range<usize>) -> bool {
        self.voice[range.clone()].iter().any(|v| v[0] != self.voice[range.start][0])
    }
    fn high(&self, range: std::ops::Range<usize>) -> f64 {
        self.voice[range.clone()].iter().filter(|v| v[0] > 0.0).count() as f64 / range.len() as f64
    }
}

fn rms(samples: &[f32]) -> f64 {
    (samples.iter().map(|&s| (s as f64).powi(2)).sum::<f64>() / samples.len() as f64).sqrt()
}

fn steepest(samples: &[f32]) -> f32 {
    samples.windows(2).map(|pair| (pair[1] - pair[0]).abs()).fold(0.0, f32::max)
}

#[test]
fn every_example_of_the_page_is_one_played_here() {
    let named = |text: &str| -> Vec<String> { text.split("**Example `").skip(1).map(|rest| rest.split('`').next().unwrap().to_string()).collect() };
    assert_eq!(named(CHIP), ["pitch", "pulse-width", "noise-emptied", "no-waveform", "test-bit", "sync", "ring", "envelope", "sustain-raised", "envelope-delay", "filter-low-pass", "volume-steps", "osc3"]);
    assert_eq!(named(TECHNIQUES), ["late-note", "hard-restart", "test-bit-restart", "arpeggio", "pulse-sweep", "drum", "filter-sweep"]);
    for name in named(CHIP).iter().chain(&named(TECHNIQUES)) {
        example(name);
    }
}

#[test]
fn the_oscillator() {
    for model in [Mos8580, Mos6581] {
        // 261.6 Hz.
        let pitch = play(model, &example("pitch"), SECOND);
        assert_eq!(pitch.drops(0..SECOND, 1.0).len(), 261);
        // High for three quarters, and at width 0 one level and no sound.
        let pulse = play(model, &example("pulse-width"), SECOND);
        assert!((pulse.high(10_000..SECOND) - 0.75).abs() < 0.001);
        let flat = play(model, &with(example("pulse-width"), 0, 0xD403, 0), SECOND);
        assert!(!flat.moves(3_000..SECOND) && rms(&flat.out[SECOND * 9 / 10..]) < 1e-4);
        // No waveform: the bottom, within about 1100 cycles.
        let none = play(model, &example("no-waveform"), 60_000);
        assert!(none.drops(50_000..60_000, 1.0).is_empty());
        assert_eq!(none.voice[59_999][0], -1.0);
        let settled = (50_000..60_000).find(|&c| none.voice[c][0] < -0.99).unwrap();
        assert!((1_000..1_200).contains(&(settled - 50_000)), "{settled}");
        // The test bit: a level that follows the envelope, then a whole period.
        let test = play(model, &example("test-bit"), 40_000);
        assert!((1..20_000).all(|c| test.voice[c][0] == -(test.level[c][0] as f32) / 255.0));
        assert_eq!(test.drops(0..40_000, 1.0).first(), Some(&23_765));
    }
}

#[test]
fn noise_and_what_empties_it() {
    // 4186 values a second at $1167: bit 19 rises once in 2^20 counts.
    assert_eq!((4455u64 * SECOND as u64) >> 20, 4185);
    let writes = example("noise-emptied");
    let chip = play(Mos8580, &writes, 300_000);
    assert!(!chip.moves(3_000..100_000) && !chip.moves(100_000..200_000) && chip.moves(200_100..300_000));
    let chip = play(Mos6581, &writes, 300_000);
    assert!(chip.moves(3_000..100_000) && chip.moves(100_000..200_000) && chip.moves(200_100..300_000));
}

#[test]
fn sync_and_ring() {
    for model in [Mos8580, Mos6581] {
        let synced = play(model, &example("sync"), SECOND);
        let plain = play(model, &with(example("sync"), 0, 0xD404, 0x21), SECOND);
        assert_eq!((plain.drops(0..SECOND, 0.2).len(), synced.drops(0..SECOND, 0.2).len()), (721, 785));
        let ring = play(model, &example("ring"), 200_000);
        let triangle = play(model, &with(example("ring"), 0, 0xD404, 0x11), 200_000);
        let jumps = |played: &Played| (3_000..200_000).filter(|&c| (played.voice[c][0] - played.voice[c - 1][0]).abs() > 0.5).count();
        assert!(jumps(&ring) > 50 && jumps(&triangle) == 0, "{} {}", jumps(&ring), jumps(&triangle));
        let saw_ring = play(model, &with(example("ring"), 0, 0xD404, 0x25), 200_000);
        let saw = play(model, &with(example("ring"), 0, 0xD404, 0x21), 200_000);
        assert!(saw_ring.voice == saw.voice);
    }
}

#[test]
fn the_envelope() {
    // The table of rates.
    let periods: Vec<u16> = (0..16).map(sid_core::envelope::rate_period).collect();
    assert_eq!(periods, [9, 32, 63, 95, 149, 220, 267, 313, 392, 977, 1954, 3126, 3907, 11720, 19532, 31251]);
    for model in [Mos8580, Mos6581] {
        let note = play(model, &example("envelope"), 800_000);
        assert_eq!(note.first_level(0, |level| level == 255), 99_959);
        assert_eq!(note.first_level(100_000, |level| level == 68), 183_063);
        assert_eq!(note.level[499_999][0], 68);
        assert_eq!(note.first_level(500_000, |level| level == 34), 542_135);
        assert_eq!(note.first_level(500_000, |level| level == 0), 713_047);
        // Sustain raised: to 0. Lowered: to the new level.
        let raised = play(model, &example("sustain-raised"), 400_000);
        assert_eq!((raised.level[49_999][0], raised.level[55_000][0], raised.level[399_999][0]), (68, 0, 0));
        let lowered = play(model, &with(example("sustain-raised"), 50_000, 0xD406, 0x20), 400_000);
        assert_eq!((lowered.level[51_000][0], lowered.level[399_999][0]), (34, 34));
        // The delay.
        let late = play(model, &example("envelope-delay"), 60_000);
        assert_eq!(late.first_level(0, |level| level > 0), 32_776);
        let on_time = play(model, &with(example("envelope-delay"), 0, 0xD406, 0x00), 60_000);
        assert_eq!(on_time.first_level(0, |level| level > 0), 20_006);
    }
}

#[test]
fn the_filter() {
    // The table of cutoffs.
    let hz = |params: FilterParams| [0u16, 256, 512, 768, 1024, 1536, 2047].map(|register| params.cutoff_hz(register).round() as u32);
    assert_eq!(hz(FilterParams::mos8580()), [30, 1566, 3102, 4638, 6174, 9246, 12312]);
    assert_eq!(hz(FilterParams::mos6581()), [280, 285, 290, 340, 670, 5000, 11988]);
    // The peak at full resonance, about 7.6 dB, and the 6581's milder one.
    let peak = |params: FilterParams| params.q(15);
    assert!((peak(FilterParams::mos8580()) - 2.4).abs() < 1e-9 && peak(FilterParams::mos6581()) < 1.5);
    let writes = example("filter-low-pass");
    let open = with(with(writes.clone(), 0, 0xD417, 0x00), 0, 0xD418, 0x0F);
    let tail = |model, writes: &Writes| play(model, writes, 300_000).out[100_000..].to_vec();
    // The drop is rounded off, and the 6581 is the duller.
    let (plain, new, old) = (tail(Mos8580, &open), tail(Mos8580, &writes), tail(Mos6581, &writes));
    assert!(steepest(&plain) > 0.5 && steepest(&new) < 0.01 && steepest(&old) < 0.05, "{} {} {}", steepest(&plain), steepest(&new), steepest(&old));
    assert!(rms(&old) < 0.75 * rms(&new), "{} {}", rms(&old), rms(&new));
}

#[test]
fn the_volume_and_what_is_read() {
    // The size of a step, with no voice sounding.
    let step = |model| {
        let out = play(model, &example("volume-steps"), 4_000).out;
        (out[1_000] - out[999]).abs()
    };
    assert!((step(Mos6581) - 0.9).abs() < 0.001 && (step(Mos8580) - 0.08).abs() < 0.001, "{} {}", step(Mos6581), step(Mos8580));
    for model in [Mos8580, Mos6581] {
        let read = play(model, &example("osc3"), 100_000);
        assert_eq!((read.osc3[999], read.osc3[9_999], read.env3[99_999]), (62, 113, 255));
        assert_eq!((read.osc3[1_015], read.osc3[4_094], read.osc3[4_095]), (63, 255, 0));
        assert_eq!(read.osc3[4_096 + 999], 62);
        // Not heard: what is left is the volume's own step, dying away.
        let heard = play(model, &with(example("osc3"), 0, 0xD418, 0x0F), 100_000);
        assert!(rms(&heard.out[80_000..]) > 0.15, "{}", rms(&heard.out[80_000..]));
        assert!(steepest(&read.out[80_000..]) < 1e-4);
    }
}

#[test]
fn hard_restart() {
    let at = 11 * FRAME;
    for model in [Mos8580, Mos6581] {
        let late = play(model, &example("late-note"), 14 * FRAME);
        assert_eq!(late.level[at - 1][0], 126);
        assert_eq!(late.first_level(at, |level| level > late.level[at - 1][0]) - at, 31_841);
        // It stands still through the wait: the gate has ended the release.
        assert!(late.level[at..at + 31_841].iter().all(|level| level[0] == 126));
        let restarted = play(model, &example("hard-restart"), 14 * FRAME);
        assert_eq!(restarted.level[at - 1][0], 0);
        assert_eq!(restarted.first_level(at, |level| level > 0) - at, 6);
        // The same a frame ahead only.
        let short: Writes = example("hard-restart").into_iter().map(|(cycle, register, value)| (if cycle == 9 * FRAME as u64 { 10 * FRAME as u64 } else { cycle }, register, value)).collect();
        let short = play(model, &short, 14 * FRAME);
        assert_eq!(short.level[at - 1][0], 136);
        assert_eq!(short.first_level(at, |level| level > 136) - at, 12_301);
        // The frame of test and gate.
        let test = play(model, &example("test-bit-restart"), 2 * FRAME);
        // No tone in the frame of the test bit: the voice moves only as the level does,
        // once the last waveform's value has drained.
        assert!((1_200..FRAME).all(|c| test.level[c][0] != test.level[c - 1][0] || test.voice[c][0] == test.voice[c - 1][0]));
        assert_eq!((test.level.iter().map(|l| l[0]).max(), test.level[FRAME - 1][0]), (Some(255), 170));
        assert_eq!(test.rises(FRAME..2 * FRAME, 1.0).first().map(|c| c - FRAME), Some(1_882));
    }
}

#[test]
fn arpeggio_sweep_and_drum() {
    for model in [Mos8580, Mos6581] {
        // Three pitches, a frame each, and one note to the envelope.
        let chord = play(model, &example("arpeggio"), 4 * FRAME);
        let period = |frame: usize| {
            let drops = chord.drops(frame * FRAME + 100..(frame + 1) * FRAME, 1.0);
            (drops[drops.len() - 1] - drops[0]) as f64 / (drops.len() - 1) as f64
        };
        let hz = |frame: usize| SECOND as f64 / period(frame);
        assert!((hz(0) - 261.6).abs() < 0.5 && (hz(1) - 329.6).abs() < 0.5 && (hz(2) - 392.0).abs() < 0.5 && (hz(3) - 261.6).abs() < 0.5, "{} {} {} {}", hz(0), hz(1), hz(2), hz(3));
        assert!((3_000..4 * FRAME).all(|c| chord.level[c][0] == 255));
        // The pulse's high part, frame by frame.
        let sweep = play(model, &example("pulse-sweep"), 4 * FRAME);
        for (frame, high) in [0.875, 0.8125, 0.75, 0.6875].into_iter().enumerate() {
            let found = sweep.high(frame * FRAME + 4_000..(frame + 1) * FRAME);
            assert!((found - high).abs() < 0.03, "frame {frame}: {found}");
        }
        // Noise at nearly full level, then a pulse that falls from 180 Hz to 45 Hz.
        let drum = play(model, &example("drum"), 6 * FRAME);
        assert!(drum.level[FRAME - 1][0] > 200 && drum.level[5 * FRAME][0] < drum.level[FRAME][0] / 2, "{} {}", drum.level[FRAME - 1][0], drum.level[5 * FRAME][0]);
        let values: std::collections::BTreeSet<i32> = drum.of(0, 3_000..FRAME).iter().map(|v| (v * 4096.0) as i32).collect();
        assert!(values.len() > 40, "{}", values.len());
        let edges = |frame: usize| drum.rises(frame * FRAME..(frame + 1) * FRAME, 0.05).len();
        assert!((3..=4).contains(&edges(1)) && edges(4) <= 1, "{} {}", edges(1), edges(4));
        assert_eq!(((0x0C00u64 * SECOND as u64) >> 24, (0x0300u64 * SECOND as u64) >> 24), (180, 45));
    }
}

#[test]
fn a_filter_sweep() {
    let new = FilterParams::mos8580();
    assert_eq!((new.cutoff_hz(64).round() as u32, new.cutoff_hz(320).round() as u32), (414, 1950));
    let old = FilterParams::mos6581();
    assert!([64u16, 128, 192, 256, 320].iter().all(|&register| (275.0..295.0).contains(&old.cutoff_hz(register))));
    // Brighter with each frame on the 8580, and nothing moving on the 6581.
    let edge = |model, frame: usize| steepest(&play(model, &example("filter-sweep"), 5 * FRAME).out[frame * FRAME + FRAME / 2..(frame + 1) * FRAME]);
    assert!(edge(Mos8580, 4) > 2.0 * edge(Mos8580, 0), "{} {}", edge(Mos8580, 0), edge(Mos8580, 4));
    assert!((edge(Mos6581, 4) / edge(Mos6581, 0) - 1.0).abs() < 0.2, "{} {}", edge(Mos6581, 0), edge(Mos6581, 4));
}
