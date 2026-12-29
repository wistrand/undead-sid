//! The engine from outside: when grains start, where, how they are mixed, and that one
//! seed gives one output whatever the block size (agent_docs/plan-granular-sid.md,
//! step 5). What one grain sounds like before its window is tested in the crate.

use sid_core::trace;
use sid_core::{ChipModel, PAL_CLOCK_HZ};
use sid_grains::{Bus, Capture, Engine, Place, Settings, ONE};
use std::path::Path;

const RATE: u32 = 48_000;

fn writes() -> Vec<sid_core::RegWrite> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sid-core/fixtures/grain.regstream");
    trace::parse(&std::fs::read_to_string(&path).unwrap()).unwrap()
}

fn capture() -> Capture {
    let writes = writes();
    let total = trace::trace_cycles(&writes, 50);
    Capture::new(ChipModel::Mos8580, PAL_CLOCK_HZ, false, writes, total, 200)
}

fn busy() -> Settings {
    Settings { frozen: false, scan: ONE / 3, length: 9_000, density: 30 * ONE, scatter: 7_000, pitch_cents: 700, detune_cents: 40, cutoff_cents: -500, spread: 0.8, attack: 0.2, jitter: 0.0, seek_sound: false, level: 0.3, ..Settings::default() }
}

fn render(engine: &mut Engine, samples: usize, block: usize) -> (Vec<f32>, Vec<f32>) {
    let (mut left, mut right) = (vec![0.0f32; samples], vec![0.0f32; samples]);
    for (l, r) in left.chunks_mut(block).zip(right.chunks_mut(block)) {
        engine.process(l, r);
    }
    (left, right)
}

fn bits(s: &[f32]) -> Vec<u32> {
    s.iter().map(|x| x.to_bits()).collect()
}

#[test]
fn one_seed_gives_one_output_whatever_the_block_size() {
    let run = |block: usize, seed: u32| {
        let mut engine = Engine::new(capture(), RATE, 12, seed);
        engine.set_settings(busy());
        engine.seek(30_000);
        let (l, r) = render(&mut engine, 60_000, block);
        (bits(&l), bits(&r), engine.started(), engine.dropped())
    };
    let whole = run(60_000, 7);
    for block in [1, 63, 64, 128, 173, 4_096] {
        assert!(run(block, 7) == whole, "blocks of {block}");
    }
    assert!(whole.2 > 30 && whole.0.iter().any(|&b| f32::from_bits(b).abs() > 0.05));
    assert!(whole.0 != whole.1, "the grains sit apart");
    assert!(run(128, 8).0 != whole.0, "another seed is another output");
}

#[test]
fn one_grain_is_the_tune_under_the_window_at_its_level() {
    let writes = writes();
    let total = trace::trace_cycles(&writes, 50);
    let reference = trace::render_clocked(ChipModel::Mos8580, &writes, total, RATE, false, PAL_CLOCK_HZ);
    let mut engine = Engine::new(capture(), RATE, 4, 1);
    // One grain on the first sample, the next a long way off.
    engine.set_settings(Settings { frozen: true, length: 5_000, density: ONE / 100, scatter: 0, level: 0.8, ..Settings::default() });
    engine.seek(40_000);
    let (left, right) = render(&mut engine, 6_000, 128);
    for k in 0..5_000u32 {
        let want = reference[40_000 + k as usize] * engine.window(k, 5_000) * 0.8;
        assert_eq!(left[k as usize].to_bits(), want.to_bits(), "sample {k}");
    }
    assert_eq!(bits(&left), bits(&right), "in the middle");
    assert!(left[5_000..].iter().all(|&x| x == 0.0), "and then it is gone");
    assert_eq!((engine.started(), engine.grains().count()), (1, 0));
}

#[test]
fn frozen_grains_start_on_the_cursor_and_a_moving_cursor_scans_and_wraps() {
    let mut engine = Engine::new(capture(), RATE, 16, 3);
    engine.set_settings(Settings { frozen: true, length: 20_000, density: 20 * ONE, scatter: 0, ..Settings::default() });
    engine.seek(50_000);
    render(&mut engine, 12_000, 128);
    assert_eq!(engine.cursor(), 50_000);
    assert!(engine.grains().count() >= 4);
    assert!(engine.grains().all(|g| g.start == 50_000 && g.pitch == ONE && g.cutoff == 1.0 && g.pan == 0.5));
    // Let go: a quarter of the tune's speed.
    engine.set_settings(Settings { frozen: false, scan: ONE / 4, ..engine.settings() });
    render(&mut engine, 8_000, 128);
    assert_eq!(engine.cursor(), 52_000);
    // Round the end of the capture and on from its start.
    let total = engine.capture().samples(RATE);
    engine.set_settings(Settings { scan: 8 * ONE, ..engine.settings() });
    engine.seek(total - 1_000);
    render(&mut engine, 500, 128);
    assert_eq!(engine.cursor(), 3_000);
}

#[test]
fn scatter_detune_and_spread_stay_inside_their_radius() {
    let mut engine = Engine::new(capture(), RATE, 32, 99);
    engine.set_settings(Settings { frozen: true, length: 30_000, density: 40 * ONE, scatter: 2_000, pitch_cents: 1200, detune_cents: 50, spread: 0.5, ..Settings::default() });
    engine.seek(60_000);
    render(&mut engine, 30_000, 128);
    let grains: Vec<_> = engine.grains().collect();
    assert!(grains.len() >= 20);
    // 2^(1150/1200) and 2^(1250/1200) in 16.16.
    assert!(grains.iter().all(|g| (58_000..=62_000).contains(&g.start) && (127_340..=134_915).contains(&g.pitch) && (0.25..=0.75).contains(&g.pan)), "{grains:?}");
    let spread_of = |f: &dyn Fn(&sid_grains::GrainView) -> f64| grains.iter().map(f).fold(f64::MIN, f64::max) - grains.iter().map(f).fold(f64::MAX, f64::min);
    assert!(spread_of(&|g| g.start as f64) > 2_000.0 && spread_of(&|g| g.pitch as f64) > 3_000.0 && spread_of(&|g| g.pan as f64) > 0.25);
}

#[test]
fn a_grain_keeps_the_settings_it_started_with() {
    let mut engine = Engine::new(capture(), RATE, 8, 5);
    engine.set_settings(Settings { frozen: true, length: 40_000, density: ONE / 100, pitch_cents: -1200, ..Settings::default() });
    engine.seek(20_000);
    render(&mut engine, 1_000, 128);
    let before: Vec<_> = engine.grains().collect();
    engine.set_settings(busy());
    engine.seek(70_000);
    render(&mut engine, 64, 64);
    let first = engine.grains().find(|g| g.serial == 0).unwrap();
    assert_eq!((first.start, first.length, first.pitch, first.pan), (before[0].start, 40_000, ONE / 2, 0.5));
    assert_eq!(first.age, 1_064);
}

#[test]
fn at_the_end_of_the_capture_a_grain_is_shorter() {
    let mut engine = Engine::new(capture(), RATE, 8, 5);
    let total = engine.capture().samples(RATE);
    engine.set_settings(Settings { frozen: true, length: 5_000, density: ONE / 100, scatter: 0, ..Settings::default() });
    engine.seek(total - 300);
    render(&mut engine, 1, 1);
    let g = engine.grains().next().unwrap();
    assert_eq!((g.start, g.length), (total - 300, 300));
    let (left, _) = render(&mut engine, 2_000, 128);
    assert!(left.iter().all(|x| x.is_finite()) && engine.grains().count() == 0);
    // Past the end is the last sample, and scattered starts stay inside the capture.
    engine.seek(u64::MAX);
    assert_eq!(engine.cursor(), total - 1);
    engine.set_settings(Settings { density: 1_000 * ONE, scatter: 50_000, ..engine.settings() });
    let (left, _) = render(&mut engine, 4_800, 128);
    assert!(left.iter().all(|x| x.is_finite()));
    assert!(engine.started() > 8 && engine.started() + engine.dropped() >= 100);
    assert!(engine.grains().all(|g| g.start < total && g.start + g.length as u64 <= total));
}

#[test]
fn a_tunes_capture_starts_settled_and_a_grain_from_its_start_is_the_tune() {
    // The reference is the chip as a tune's player starts it: settled on the volume.
    let writes = writes();
    let total = trace::trace_cycles(&writes, 50);
    let mut reference = sid_core::SidRunner::with_clock(ChipModel::Mos6581, RATE, PAL_CLOCK_HZ);
    reference.start_settled(0x0F);
    for w in &writes {
        reference.enqueue(w.cycle, w.addr, w.val);
    }
    let mut want = vec![0.0f32; 30_000];
    reference.process(&mut want);
    for start in [0u64, 10, 20_000] {
        let mut engine = Engine::new(Capture::settled(ChipModel::Mos6581, PAL_CLOCK_HZ, false, Some(0x0F), writes.clone(), total, 200), RATE, 2, 1);
        engine.set_settings(Settings { frozen: true, length: 4_000, density: ONE / 100, scatter: 0, level: 1.0, ..Settings::default() });
        engine.seek(start);
        let (left, _) = render(&mut engine, 4_000, 128);
        for k in 0..4_000u32 {
            let x = want[start as usize + k as usize] * engine.window(k, 4_000);
            assert_eq!(left[k as usize].to_bits(), x.to_bits(), "from {start}, sample {k}");
        }
    }
    // Without the settled start the volume's step is in the sound.
    let plain = trace::render_clocked(ChipModel::Mos6581, &writes, total, RATE, false, PAL_CLOCK_HZ);
    assert!(plain[..30_000] != want[..]);
}

#[test]
fn held_notes_each_start_grains_at_their_pitch_and_level() {
    let mut engine = Engine::new(capture(), RATE, 32, 5);
    engine.set_settings(Settings { frozen: true, length: 6_000, density: 20 * ONE, scatter: 0, pitch_cents: 1200, level: 0.5, ..Settings::default() });
    engine.seek(40_000);
    engine.set_gated(true);
    // No note, no grain, no sound.
    let (left, _) = render(&mut engine, 4_800, 128);
    assert!(engine.started() == 0 && left.iter().all(|&x| x == 0.0));
    // A note starts at once, an octave under the settings' pitch: the tune's own.
    engine.note_on(60, -1200, 1.0);
    render(&mut engine, 1, 1);
    assert_eq!(engine.grains().map(|g| (g.start, g.age, g.pitch)).collect::<Vec<_>>(), [(40_000, 1, ONE)]);
    // A second one beside it: a stream each.
    engine.note_on(67, -500, 0.5);
    let (left, _) = render(&mut engine, 4_799, 128);
    assert_eq!(engine.started(), 2 + 2);
    let mut pitches: Vec<u32> = engine.grains().map(|g| g.pitch).collect();
    pitches.dedup();
    assert!(pitches.len() > 1 && pitches.iter().all(|&p| p == ONE || p == 98_193), "{pitches:?}");
    assert!(left.iter().any(|&x| x.abs() > 0.01));
    // Let go of one: only the other goes on, and after it the grains ring out.
    engine.note_off(60);
    let before = engine.started();
    render(&mut engine, 4_800, 128);
    assert_eq!(engine.started(), before + 2);
    engine.note_off(67);
    let before = engine.started();
    let (left, _) = render(&mut engine, 12_000, 128);
    assert_eq!((engine.started(), engine.grains().count()), (before, 0));
    assert!(left[..1_000].iter().any(|&x| x != 0.0) && left[6_000..].iter().all(|&x| x == 0.0));
    // More than can be held are left out; the free stream comes back at once.
    for id in 0..40 {
        engine.note_on(id, 0, 1.0);
    }
    render(&mut engine, 1, 1);
    assert_eq!(engine.grains().count(), sid_grains::NOTES);
    engine.set_gated(false);
    let before = engine.started();
    render(&mut engine, 1, 1);
    assert_eq!(engine.started(), before + 1);
}

#[test]
fn notes_played_at_the_same_samples_give_the_same_output_whatever_the_block_size() {
    let run = |block: usize| {
        let mut engine = Engine::new(capture(), RATE, 16, 7);
        engine.set_settings(busy());
        engine.set_gated(true);
        let mut all = Vec::new();
        for (step, event) in [(1, 0), (2, 700), (-1, 0), (3, -1200), (-2, 0), (-3, 0)].into_iter().enumerate() {
            if event.0 > 0 {
                engine.note_on(event.0 as u32, event.1, 0.5 + step as f32 * 0.1);
            } else {
                engine.note_off(-event.0 as u32);
            }
            let (l, r) = render(&mut engine, 5_000, block);
            all.push((bits(&l), bits(&r)));
        }
        (all, engine.started())
    };
    let whole = run(5_000);
    assert!(whole.1 > 10);
    for block in [1, 64, 173] {
        assert!(run(block) == whole, "blocks of {block}");
    }
}

#[test]
fn a_capture_with_peaks_is_the_same_tune_and_knows_its_sound() {
    let writes = writes();
    let total = trace::trace_cycles(&writes, 50);
    let reference = trace::render_clocked(ChipModel::Mos8580, &writes, total, RATE, false, PAL_CLOCK_HZ);
    let with = Capture::with_peaks(ChipModel::Mos8580, PAL_CLOCK_HZ, false, None, writes.clone(), total, 200, 300);
    // The peaks are the whole render's, stretch by stretch.
    let (peaks, samples) = (with.peaks().to_vec(), with.samples(RATE) as usize);
    assert_eq!(peaks.len(), 300);
    for (i, pair) in peaks.iter().enumerate() {
        let stretch: Vec<f32> = (0..samples).filter(|s| s * 300 / samples == i).map(|s| reference[s]).collect();
        let (low, high) = (stretch.iter().copied().fold(f32::MAX, f32::min), stretch.iter().copied().fold(f32::MIN, f32::max));
        assert_eq!((pair[0].to_bits(), pair[1].to_bits()), (low.to_bits(), high.to_bits()), "stretch {i}");
    }
    assert!(peaks.iter().any(|p| p[1] - p[0] > 0.1) && capture().peaks().is_empty());
    // Grains cut from it are the same as from a capture without: the checkpoints sit a
    // little apart, the sound does not.
    let run = |capture: Capture| {
        let mut engine = Engine::new(capture, RATE, 12, 7);
        engine.set_settings(busy());
        engine.seek(30_000);
        let (l, r) = render(&mut engine, 30_000, 128);
        (bits(&l), bits(&r))
    };
    assert!(run(with) == run(capture()));
    // More stretches than samples: the empty ones are silence.
    let short = Capture::with_peaks(ChipModel::Mos8580, PAL_CLOCK_HZ, false, None, writes, 2_000, 200, 500);
    assert!(short.peaks().len() == 500 && short.peaks().iter().all(|p| p[0].is_finite() && p[0] <= p[1]));
}

#[test]
fn a_grains_shape_is_its_own_sound_so_far() {
    let mut engine = Engine::new(capture(), RATE, 4, 1);
    engine.set_settings(Settings { frozen: true, length: 4_800, density: ONE / 100, scatter: 0, level: 0.25, ..Settings::default() });
    engine.seek(40_000);
    let (left, _) = render(&mut engine, 2_400, 128);
    let grain = engine.grains().next().unwrap();
    let shape = *engine.shape(grain.chip);
    for (i, pair) in shape.iter().enumerate() {
        // Before the level: four times what was mixed at a quarter.
        let stretch = &left[(i * 100).min(2_400)..((i + 1) * 100).min(2_400)];
        let want = if stretch.is_empty() { [0.0, 0.0] } else { [stretch.iter().copied().fold(0.0, f32::min) * 4.0, stretch.iter().copied().fold(0.0, f32::max) * 4.0] };
        assert!((pair[0] - want[0]).abs() < 1e-6 && (pair[1] - want[1]).abs() < 1e-6, "stretch {i}: {pair:?} for {want:?}");
    }
    assert!(shape[..24].iter().any(|p| p[1] - p[0] > 0.01));
    // The next grain on the chip starts from nothing.
    render(&mut engine, 2_400, 128);
    engine.set_settings(Settings { density: 1000 * ONE, ..engine.settings() });
    render(&mut engine, 60, 1);
    let again = engine.grains().find(|g| g.chip == grain.chip).unwrap();
    assert!(again.age <= 20 && engine.shape(again.chip)[1..].iter().all(|p| *p == [0.0, 0.0]));
}

#[test]
fn a_grains_scope_is_its_last_samples_before_the_window() {
    let writes = writes();
    let total = trace::trace_cycles(&writes, 50);
    let reference = trace::render_clocked(ChipModel::Mos8580, &writes, total, RATE, false, PAL_CLOCK_HZ);
    let mut engine = Engine::new(capture(), RATE, 4, 1);
    engine.set_settings(Settings { frozen: true, length: 9_600, density: ONE / 100, scatter: 0, ..Settings::default() });
    engine.seek(40_000);
    for (played, block) in [(100usize, 100usize), (1_000, 900), (1_777, 777)] {
        render(&mut engine, block, 64);
        let grain = engine.grains().next().unwrap();
        assert_eq!(grain.age as usize, played);
        let mut scope = [0.0f32; sid_grains::SCOPE];
        engine.scope(grain.chip, &mut scope);
        for (i, x) in scope.iter().enumerate() {
            // Oldest first; before the grain's first sample there is nothing.
            let at = played as i64 - sid_grains::SCOPE as i64 + i as i64;
            let want = if at < 0 { 0.0 } else { reference[40_000 + at as usize] };
            assert_eq!(x.to_bits(), want.to_bits(), "{played} played, place {i}");
        }
    }
}

#[test]
fn a_short_attack_is_a_grain_that_starts_fast() {
    let writes = writes();
    let total = trace::trace_cycles(&writes, 50);
    let reference = trace::render_clocked(ChipModel::Mos8580, &writes, total, RATE, false, PAL_CLOCK_HZ);
    let mut engine = Engine::new(capture(), RATE, 2, 1);
    engine.set_settings(Settings { frozen: true, length: 4_800, density: ONE / 100, scatter: 0, attack: 0.02, level: 1.0, ..Settings::default() });
    engine.seek(40_000);
    let (left, _) = render(&mut engine, 4_800, 128);
    // The tune itself, to within a thousandth, 96 samples in; the Hann window is then
    // at a thousandth of its height.
    assert!((engine.window(96, 4_800) - 1.0).abs() < 1e-5);
    for k in 0..4_800u32 {
        assert_eq!(left[k as usize].to_bits(), (reference[40_000 + k as usize] * engine.window(k, 4_800)).to_bits(), "sample {k}");
    }
    engine.set_settings(Settings { attack: 0.5, ..engine.settings() });
    assert!(engine.window(96, 4_800) < 0.005);
}

#[test]
fn jitter_makes_the_gaps_uneven_and_keeps_the_density() {
    // Short grains, 100 a second: the sample each starts on, from the count going up.
    let starts = |jitter: f32, block: usize| {
        let mut engine = Engine::new(capture(), RATE, 8, 5);
        engine.set_settings(Settings { frozen: true, length: 64, density: ONE * 100, scatter: 0, jitter, ..Settings::default() });
        engine.seek(40_000);
        let (mut at, mut seen, mut out) = (0usize, 0, Vec::new());
        let (mut l, mut r) = (vec![0.0f32; block], vec![0.0f32; block]);
        while at < RATE as usize * 4 {
            engine.process(&mut l, &mut r);
            at += block;
            while seen < engine.started() { out.push(at); seen += 1; }
        }
        assert_eq!(engine.dropped(), 0);
        out
    };
    let gaps = |starts: &[usize]| starts.windows(2).map(|w| w[1] - w[0]).collect::<Vec<_>>();
    let even = gaps(&starts(0.0, 1));
    assert!(even.iter().all(|&g| g == RATE as usize / 100), "{even:?}");
    let uneven = starts(0.5, 1);
    let g = gaps(&uneven);
    let step = RATE as usize / 100;
    assert!(g.iter().all(|&g| g >= step / 2 && g <= step * 3 / 2 + 1), "a gap outside the half");
    assert!(g.iter().filter(|&&g| g.abs_diff(step) > step / 10).count() > g.len() / 2, "gaps too even");
    // As many grains in four seconds, to within a twentieth.
    assert!(uneven.len().abs_diff(400) <= 20, "{} grains", uneven.len());
    // One seed, one output, whatever the blocks.
    let mut a = Engine::new(capture(), RATE, 8, 5);
    let mut b = Engine::new(capture(), RATE, 8, 5);
    for e in [&mut a, &mut b] {
        e.set_settings(Settings { length: 2_000, density: ONE * 40, scatter: 900, jitter: 0.7, spread: 1.0, ..Settings::default() });
        e.set_gated(true);
        e.note_on(1, 0, 1.0);
        e.note_on(2, 700, 0.5);
    }
    let (la, ra) = render(&mut a, 30_000, 4_096);
    let (lb, rb) = render(&mut b, 30_000, 7);
    assert!(la.iter().zip(&lb).all(|(x, y)| x.to_bits() == y.to_bits()) && ra.iter().zip(&rb).all(|(x, y)| x.to_bits() == y.to_bits()));
}

#[test]
fn grains_keep_out_of_the_silence() {
    // Half a second of nothing, then a note held to the end.
    let at = PAL_CLOCK_HZ as u64 / 2;
    // The chip starts settled on its volume: turning it on is a thump of its own.
    let mut writes = Vec::new();
    for (addr, val) in [(0u8, 0x00u8), (1, 0x20), (5, 0x00), (6, 0xF0), (4, 0x21)] {
        writes.push(sid_core::RegWrite { cycle: at, addr, val });
    }
    let make = || sid_grains::Capture::with_peaks(ChipModel::Mos8580, PAL_CLOCK_HZ, false, Some(0x0F), writes.clone(), PAL_CLOCK_HZ as u64 * 2, 200, 1_500);
    let starts = |seek_sound: bool| {
        let mut engine = Engine::new(make(), RATE, 16, 3);
        // The cursor in the silence, the scatter reaching well into the note.
        engine.set_settings(Settings { frozen: true, length: 2_000, density: ONE * 60, scatter: RATE, seek_sound, ..Settings::default() });
        engine.seek(RATE as u64 / 10);
        let (mut out, mut seen) = (Vec::new(), 0);
        for _ in 0..200 {
            render(&mut engine, 256, 256);
            for g in engine.grains().filter(|g| g.serial >= seen) { out.push(g.start); }
            seen = engine.started();
        }
        out
    };
    let (plain, kept) = (starts(false), starts(true));
    let edge = RATE as u64 / 2;
    assert!(plain.iter().filter(|&&s| s < edge - 2_000).count() > plain.len() / 4, "the test needs starts in the silence");
    // Up to the stretches a start is judged over before the note.
    assert!(kept.iter().all(|&s| s + 1_000 >= edge), "a grain from the silence: {:?}", kept.iter().min());
    assert_eq!(plain.len(), kept.len());
    // No scatter, no search: the cursor is where the user put it.
    let mut engine = Engine::new(make(), RATE, 4, 3);
    engine.set_settings(Settings { frozen: true, length: 2_000, density: ONE * 60, scatter: 0, seek_sound: true, ..Settings::default() });
    engine.seek(100);
    render(&mut engine, 256, 256);
    assert!(engine.grains().all(|g| g.start == 100));
}

#[test]
fn a_lowered_limit_holds_the_grains_back() {
    let mut engine = Engine::new(capture(), RATE, 8, 5);
    engine.set_settings(Settings { frozen: true, length: 20_000, density: 40 * ONE, ..Settings::default() });
    engine.set_max_grains(3);
    render(&mut engine, 10_000, 128);
    assert_eq!((engine.grains().count(), engine.started()), (3, 3));
    assert!(engine.dropped() > 0);
    engine.set_max_grains(100);
    render(&mut engine, 9_000, 128);
    assert_eq!(engine.grains().count(), 8);
    // Lowered under what sounds: none starts until enough have ended.
    engine.set_max_grains(1);
    let before = engine.started();
    render(&mut engine, 2_000, 128);
    assert_eq!(engine.started(), before);
    assert!(engine.capture().writes() > 100 && engine.capture().checkpoints() > 100);
}

#[test]
fn grains_due_with_every_chip_in_use_are_counted_and_not_played() {
    let mut engine = Engine::new(capture(), RATE, 2, 5);
    engine.set_settings(Settings { frozen: true, length: 48_000, density: 40 * ONE, ..Settings::default() });
    engine.seek(10_000);
    render(&mut engine, 24_000, 128);
    assert_eq!((engine.started(), engine.grains().count()), (2, 2));
    assert_eq!(engine.dropped(), 20 - 2);
    // No density, no grains.
    let mut silent = Engine::new(capture(), RATE, 2, 5);
    silent.set_settings(Settings { density: 0, ..Settings::default() });
    let (left, _) = render(&mut silent, 4_800, 128);
    assert!(silent.started() == 1 && left.iter().any(|&x| x != 0.0), "the grain due at the start");
}

#[test]
fn a_grain_of_fewer_voices_is_the_tune_with_the_others_left_out_from_its_first_sample() {
    let writes = writes();
    for (voices, kept) in [(1u8, 1), (2, 2)] {
        let mut met = std::collections::BTreeSet::new();
        for seed in 1..12 {
            let mut engine = Engine::new(capture(), RATE, 2, seed);
            engine.set_settings(Settings { frozen: true, length: 5_000, density: ONE / 100, scatter: 0, level: 0.8, voices, ..Settings::default() });
            engine.seek(40_000);
            let (mut left, _) = render(&mut engine, 1_000, 128);
            let muted = engine.grains().next().unwrap().muted;
            assert_eq!(muted.count_ones(), 3 - kept, "{voices} voices: {muted:03b}");
            met.insert(muted);
            left.extend(render(&mut engine, 4_000, 128).0);
            // The plain way: the tune, and the voices out of the mix from that sample.
            let mut runner = sid_core::SidRunner::with_clock(ChipModel::Mos8580, RATE, PAL_CLOCK_HZ);
            for w in &writes {
                runner.enqueue(w.cycle, w.addr, w.val);
            }
            let mut reference = vec![0.0f32; 45_000];
            runner.process(&mut reference[..40_000]);
            runner.set_muted(muted);
            runner.process(&mut reference[40_000..]);
            for k in 0..5_000u32 {
                let want = reference[40_000 + k as usize] * engine.window(k, 5_000) * 0.8;
                assert_eq!(left[k as usize].to_bits(), want.to_bits(), "{voices} voices, seed {seed}, sample {k}");
            }
        }
        assert!(met.len() > 1 || voices == 2, "{voices} voices: always {met:?}");
    }
}

#[test]
fn a_grains_pulse_width_is_the_offset_and_its_own_within_the_scatter() {
    let mut engine = Engine::new(capture(), RATE, 16, 5);
    engine.set_settings(Settings { frozen: true, length: 3_000, density: 60 * ONE, pulse_offset: 400, pulse_scatter: 150, ..Settings::default() });
    engine.seek(40_000);
    let mut met = std::collections::BTreeSet::new();
    for _ in 0..60 {
        render(&mut engine, 512, 128);
        met.extend(engine.grains().map(|g| g.pulse));
    }
    assert!(met.len() > 20 && met.iter().all(|p| (250..=550).contains(p)), "{met:?}");
    // And it is heard: another offset is another sound, on a tune that has a pulse.
    let sound = |pulse_offset: i32| {
        let mut engine = Engine::new(capture(), RATE, 8, 5);
        engine.set_settings(Settings { frozen: true, length: 6_000, density: 20 * ONE, pulse_offset, ..Settings::default() });
        engine.seek(40_000);
        bits(&render(&mut engine, 12_000, 128).0)
    };
    assert!(sound(0) != sound(900));
}

#[test]
fn the_shared_filter_stays_whole() {
    let energy = |s: &[f32]| s.iter().map(|&x| x as f64 * x as f64).sum::<f64>();
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let run = |bus: Bus, cutoff_cents: i32| {
            let writes = writes();
            let total = trace::trace_cycles(&writes, 50);
            let mut engine = Engine::new(Capture::new(model, PAL_CLOCK_HZ, false, writes, total, 200), RATE, 12, 9);
            engine.set_settings(Settings { bus, cutoff_cents, ..busy() });
            engine.seek(30_000);
            let (l, r) = render(&mut engine, 40_000, 128);
            assert!(l.iter().chain(&r).all(|x| x.is_finite() && x.abs() < 20.0), "{model:?}, {bus:?}: {:?}", l.iter().fold(0.0f32, |m, x| m.max(x.abs())));
            (l, r)
        };
        let off = run(Bus::default(), -500);
        assert!(energy(&off.0) > 1.0);
        // Every corner of the registers, at every drive.
        for mode in [0x10u8, 0x20, 0x40, 0x50, 0x70] {
            for (cutoff, resonance) in [(0u16, 0u8), (0, 15), (2047, 0), (2047, 15), (900, 15)] {
                for drive in [0.05f32, 1.0, 16.0, f32::NAN] {
                    run(Bus { on: true, follow: false, cutoff, resonance, mode, drive, split_cents: 0 }, 0);
                }
            }
        }
        // A low pass shut is quieter than one open; a 6581's lowest cutoff still lets the bass by.
        let low = |cutoff: u16| energy(&run(Bus { on: true, follow: false, cutoff, resonance: 0, mode: 0x10, drive: 0.25, split_cents: 0 }, 0).0);
        let (shut, open) = (low(0), low(2047));
        assert!(shut < open / 2.0, "{model:?}: {shut} against {open}");
        // Following the tune: its own filter settings at the cursor, or the mix as it is.
        let followed = run(Bus { on: true, ..Bus::default() }, 0);
        assert!(followed.0.iter().any(|&x| x.abs() > 0.01), "{model:?}");
        // One cutoff for both sides, or the right side's over the left's.
        let one = run(Bus { on: true, follow: false, cutoff: 150, resonance: 0, mode: 0x10, drive: 1.0, split_cents: 0 }, 0);
        let two = run(Bus { on: true, follow: false, cutoff: 150, resonance: 0, mode: 0x10, drive: 1.0, split_cents: 2_400 }, 0);
        assert!(energy(&two.0) < energy(&one.0) && energy(&two.1) > energy(&one.1), "{model:?}: {} {} {} {}", energy(&one.0), energy(&two.0), energy(&one.1), energy(&two.1));
        // One seed, one output, whatever the blocks.
        let again = run(Bus { on: true, ..Bus::default() }, 0);
        assert!(bits(&again.0) == bits(&followed.0) && bits(&again.1) == bits(&followed.1));
    }
}

#[test]
fn without_an_arpeggio_the_hold_changes_nothing() {
    let sound = |hold_pitch: bool, seed: u32| {
        let mut engine = Engine::new(capture(), RATE, 8, seed);
        engine.set_settings(Settings { frozen: true, length: 30_000, density: ONE / 100, hold_pitch, ..Settings::default() });
        engine.seek(20_000);
        bits(&render(&mut engine, 30_000, 128).0)
    };
    // The fixture has none (if it gets one, this says so): the grains are the same.
    assert!((0..3).all(|v| capture().arpeggios(v).is_empty()));
    assert!(sound(true, 1) == sound(false, 1));
}

#[test]
fn a_note_played_by_its_pitch_is_that_pitch_whatever_the_tune_plays() {
    // Voice 2 alone, a sawtooth: one note for half a second, then one a fourth up.
    let half = PAL_CLOCK_HZ as u64 / 2;
    let mut writes = Vec::new();
    for (cycle, addr, val) in [(0u64, 8u8, 0x1Du8), (0, 7, 0x45), (0, 12, 0x00), (0, 13, 0xF0), (0, 11, 0x21), (half, 7, 0x12), (half + 9, 8, 0x27)] {
        writes.push(sid_core::RegWrite { cycle, addr, val });
    }
    let make = || Capture::settled(ChipModel::Mos8580, PAL_CLOCK_HZ, false, Some(0x0F), writes.clone(), 2 * half, 200);
    // Cycles of the wave a second: each time it has been well above zero and comes well under.
    let hz = |s: &[f32]| {
        let (mut up, mut count) = (false, 0);
        for &x in s {
            if x > 0.02 {
                up = true;
            } else if x < -0.02 && up {
                up = false;
                count += 1;
            }
        }
        count as f64 * RATE as f64 / s.len() as f64
    };
    for (midi, want) in [(69, 440.0), (57, 220.0), (76, 659.26)] {
        // In the first note, in the second, and from the first into the second.
        for at in [4_000u64, 30_000, 20_000] {
            let mut engine = Engine::new(make(), RATE, 12, 3);
            // One grain: several at once would each add a jump to a cycle.
            engine.set_settings(Settings { frozen: true, length: 12_000, density: ONE / 100, level: 1.0, ..Settings::default() });
            engine.set_gated(true);
            engine.seek(at);
            engine.note_on_at(1, midi * 100, 1.0);
            let (left, _) = render(&mut engine, 10_000, 128);
            assert!(engine.grains().count() == 1 && engine.grains().all(|g| g.muted == 0b101), "one voice, the one that sounds");
            let got = hz(&left[3_000..9_000]);
            // Counted over an eighth of a second: to a cycle, which is 8 Hz.
            assert!((got - want).abs() < 9.0, "note {midi} from {at}: {got} Hz for {want}");
        }
    }
    // The plain note is an interval, as it was: the tune's own pitch moved.
    let mut engine = Engine::new(make(), RATE, 12, 3);
    engine.set_settings(Settings { frozen: true, length: 12_000, density: 12 * ONE, ..Settings::default() });
    engine.set_gated(true);
    engine.seek(4_000);
    engine.note_on(1, 1200, 1.0);
    render(&mut engine, 2_000, 128);
    assert!(engine.grains().all(|g| g.pitch == 2 * ONE && g.muted == 0));
}

#[test]
fn a_held_note_has_a_position_of_its_own_from_the_cursor() {
    let mut engine = Engine::new(capture(), RATE, 16, 3);
    engine.set_settings(Settings { frozen: true, length: 3_000, density: 40 * ONE, scatter: 0, ..Settings::default() });
    engine.seek(50_000);
    // The starts of the grains that sound, after the old ones have played out.
    let starts = |engine: &mut Engine| {
        render(engine, 6_000, 128);
        engine.grains().map(|g| g.start).collect::<std::collections::BTreeSet<_>>().into_iter().collect::<Vec<_>>()
    };
    // Without the gate there are no notes: the cursor, whatever is asked.
    engine.note_on(1, 0, 1.0);
    engine.note_position(1, 9_000);
    assert_eq!(starts(&mut engine), [50_000]);
    engine.note_off(1);
    engine.set_gated(true);
    // Two notes read two places; one never placed is on the cursor.
    engine.note_on(1, 0, 1.0);
    engine.note_on(2, 700, 1.0);
    engine.note_on(3, 1200, 1.0);
    engine.note_position(1, -20_000);
    engine.note_position(2, 12_345);
    assert_eq!(starts(&mut engine), [30_000, 50_000, 62_345]);
    // Held again in place a note keeps its position; let go and held anew it has none.
    engine.note_on(1, 300, 0.5);
    engine.note_off(2);
    engine.note_on(2, 700, 1.0);
    assert_eq!(starts(&mut engine), [30_000, 50_000]);
    // Kept inside the capture, as a scattered start is; a note not held takes none.
    // At the far end a grain is the last sample alone, over before it is seen.
    engine.note_position(1, i64::MIN);
    engine.note_position(2, i64::MAX);
    engine.note_position(77, 5);
    engine.note_off(3);
    assert_eq!(starts(&mut engine), [0]);
    // With scatter, round the note's own place.
    engine.set_settings(Settings { scatter: 500, ..engine.settings() });
    engine.note_off(2);
    engine.note_position(1, -20_000);
    let near = starts(&mut engine);
    assert!(near.len() >= 2 && near.iter().all(|&s| (29_500..=30_500).contains(&s)), "{near:?}");
}

#[test]
fn the_cursor_loops_inside_its_bounds_and_grains_start_there() {
    let mut engine = Engine::new(capture(), RATE, 16, 5);
    let total = engine.capture().samples(RATE);
    assert!(total > 80_000);
    engine.set_settings(Settings { frozen: false, scan: ONE, length: 1_000, density: 100 * ONE, scatter: 0, bounds: Some([20_000, 26_000]), ..Settings::default() });
    // A seek is held inside, at the edge.
    engine.seek(total - 1);
    assert_eq!(engine.cursor(), 25_999);
    engine.seek(0);
    assert_eq!(engine.cursor(), 20_000);
    // The scan wraps on the sample, whatever the blocks.
    let mut at = 0u64;
    for block in [1usize, 37, 64, 500, 4_096, 9_001] {
        render(&mut engine, block, block);
        at += block as u64;
        assert_eq!(engine.cursor(), 20_000 + at % 6_000, "after blocks of {block}");
        assert!(engine.grains().all(|g| (20_000..26_000).contains(&g.start)));
    }
    assert!(engine.started() > 20);
    // A note's position and the scatter do not take a start outside: held, not wrapped.
    let starts = |engine: &mut Engine| {
        render(engine, 3_000, 128);
        engine.grains().map(|g| g.start).collect::<std::collections::BTreeSet<_>>().into_iter().collect::<Vec<_>>()
    };
    engine.set_settings(Settings { frozen: true, scatter: 4_000, ..engine.settings() });
    engine.seek(23_000);
    engine.set_gated(true);
    engine.note_on(1, 0, 1.0);
    engine.note_position(1, 50_000);
    assert_eq!(starts(&mut engine), [25_999]);
    engine.note_position(1, -50_000);
    assert_eq!(starts(&mut engine), [20_000]);
    engine.note_position(1, 0);
    let near = starts(&mut engine);
    assert!(near.len() >= 2 && near.iter().all(|&s| (20_000..26_000).contains(&s)), "{near:?}");
    // New bounds are in force at once: a cursor outside is held to the nearer edge.
    engine.set_settings(Settings { bounds: Some([40_000, 41_000]), ..engine.settings() });
    render(&mut engine, 1, 1);
    assert_eq!(engine.cursor(), 40_000);
    // Bounds that make no stretch are a sample of the capture.
    engine.set_settings(Settings { bounds: Some([total + 5, 3]), frozen: false, ..engine.settings() });
    render(&mut engine, 500, 64);
    assert_eq!(engine.cursor(), total - 1);
    // And none is the whole capture again.
    engine.set_settings(Settings { bounds: None, ..engine.settings() });
    render(&mut engine, 500, 64);
    assert_eq!(engine.cursor(), 499);
}

#[test]
fn a_following_filter_a_loop_and_a_seek_give_one_output_whatever_the_block_size() {
    let run = |block: usize| {
        let mut engine = Engine::new(capture(), RATE, 12, 7);
        engine.set_settings(Settings { scan: 3 * ONE, bounds: Some([10_000, 40_000]), bus: Bus { on: true, follow: true, ..Bus::default() }, ..busy() });
        let (mut l, mut r) = render(&mut engine, 30_011, block);
        // The same changes on the same samples.
        engine.seek(35_000);
        engine.set_settings(Settings { scan: 5 * ONE, cutoff_cents: 900, bounds: Some([30_000, 70_000]), ..engine.settings() });
        let (l2, r2) = render(&mut engine, 30_000, block);
        l.extend(l2);
        r.extend(r2);
        (bits(&l), bits(&r), engine.started(), engine.cursor())
    };
    let whole = run(60_011);
    for block in [1, 63, 64, 128, 173, 4_096] {
        assert!(run(block) == whole, "blocks of {block}");
    }
    assert!(whole.2 > 30 && whole.0.iter().any(|&b| f32::from_bits(b).abs() > 0.01));
}

#[test]
fn a_burst_is_so_many_grains_over_the_strum_and_then_nothing() {
    let mut engine = Engine::new(capture(), RATE, 16, 9);
    // No density: a burst does not go by it.
    engine.set_settings(Settings { frozen: true, length: 6_000, density: 0, burst: 3, strum: 1_440, ..Settings::default() });
    engine.seek(40_000);
    engine.set_gated(true);
    engine.note_on(1, 0, 1.0);
    // Even steps without jitter: the first at once, the last where the strum ends.
    for (samples, started) in [(1, 1), (719, 1), (1, 2), (719, 2), (1, 3), (30_000, 3)] {
        render(&mut engine, samples, 100);
        assert_eq!(engine.started(), started, "after {samples} more");
    }
    // Held again it is struck again, held or not; and no strum is one sample.
    engine.set_settings(Settings { strum: 0, burst: 2, ..engine.settings() });
    engine.note_on(1, 0, 1.0);
    render(&mut engine, 1, 1);
    assert_eq!(engine.started(), 5);
    engine.note_off(1);
    engine.note_on(1, 0, 1.0);
    engine.note_on(2, 700, 1.0);
    render(&mut engine, 1, 1);
    assert_eq!(engine.started(), 9);
    render(&mut engine, 20_000, 128);
    assert_eq!(engine.started(), 9);
    // Let go before the strum is over, the key still sounds whole; damped, it does not.
    engine.set_settings(Settings { strum: 2_000, burst: 3, ..engine.settings() });
    engine.note_on(3, 0, 1.0);
    render(&mut engine, 10, 10);
    engine.note_off(3);
    render(&mut engine, 3_000, 128);
    assert_eq!(engine.started(), 12);
    engine.set_settings(Settings { damp: 100, ..engine.settings() });
    engine.note_on(3, 0, 1.0);
    render(&mut engine, 10, 10);
    engine.note_off(3);
    render(&mut engine, 3_000, 128);
    assert_eq!(engine.started(), 13);
    engine.set_settings(Settings { damp: 0, ..engine.settings() });
    // More keys than places while bursts are still to start: none is cut short.
    engine.set_settings(Settings { strum: 2_000, burst: 2, length: 1_000, ..engine.settings() });
    engine.note_off(1);
    engine.note_off(2);
    for id in 10..20 {
        engine.note_on(id, 0, 0.1);
        engine.note_off(id);
    }
    engine.note_on(99, 0, 0.1);
    render(&mut engine, 3_000, 128);
    assert_eq!(engine.started(), 13 + 20, "the eleventh key had no place");
    // With jitter the gaps are uneven, the count the same.
    engine.set_settings(Settings { strum: 4_000, burst: 5, jitter: 0.8, ..engine.settings() });
    engine.note_on(1, 0, 1.0);
    let mut at = Vec::new();
    for sample in 0..12_000 {
        let before = engine.started();
        render(&mut engine, 1, 1);
        at.extend((before..engine.started()).map(|_| sample));
    }
    assert_eq!(at.len(), 5);
    let gaps: Vec<i32> = at.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(at[0] == 0 && gaps.iter().any(|&g| g != gaps[0]) && gaps.iter().all(|&g| (200..=1_800).contains(&g)), "{gaps:?}");
    // Without a burst the note is a stream again.
    engine.set_settings(Settings { burst: 0, density: 50 * ONE, jitter: 0.0, ..engine.settings() });
    engine.note_on(1, 0, 1.0);
    let before = engine.started();
    render(&mut engine, 48_000, 128);
    assert!((49..=51).contains(&(engine.started() - before)));
}

#[test]
fn a_note_let_go_with_damping_fades_its_grains_and_frees_their_chips() {
    // One grain as long as the render for each note, struck together; the first note
    // let go after 5000 samples.
    let run = |damp: u32, notes: u32| {
        let mut engine = Engine::new(capture(), RATE, 4, 9);
        engine.set_settings(Settings { frozen: true, length: 30_000, density: 0, burst: 1, attack: 0.01, release: 0.01, damp, level: 1.0, ..Settings::default() });
        engine.seek(40_000);
        engine.set_gated(true);
        for id in 1..=notes {
            engine.note_on(id, 0, 1.0);
        }
        let mut out = render(&mut engine, 5_000, 128).0;
        engine.note_off(1);
        out.extend(render(&mut engine, 479, 37).0);
        let sounding = engine.grains().count();
        out.extend(render(&mut engine, 4_521, 128).0);
        (out, sounding, engine.grains().count())
    };
    // Alone: a straight line down from where it was let go, then nothing.
    let (rings, ..) = run(0, 1);
    let (damped, sounding, after) = run(480, 1);
    assert_eq!((sounding, after), (1, 0), "the fade's last sample, then the chip is free");
    assert!(damped[..5_000] == rings[..5_000] && rings[5_000..5_480].iter().any(|x| x.abs() > 0.02));
    for k in 0..480 {
        let want = rings[5_000 + k] * ((480 - k) as f32 / 480.0);
        assert!((damped[5_000 + k] - want).abs() < 1e-6, "sample {k} of the fade");
    }
    assert!(damped[5_480..].iter().all(|&x| x == 0.0));
    // Another note's grain is not touched, and without damping both play on.
    assert_eq!((run(480, 2).1, run(480, 2).2), (2, 1));
    assert_eq!((run(0, 2).1, run(0, 2).2), (2, 2));
}

#[test]
fn a_struck_and_damped_note_gives_one_output_whatever_the_block_size() {
    let run = |block: usize| {
        let mut engine = Engine::new(capture(), RATE, 12, 7);
        engine.set_settings(Settings { burst: 3, strum: 1_500, jitter: 0.5, damp: 700, release: 0.05, attack: 0.02, length: 20_000, detune_cents: 12, ..busy() });
        engine.set_gated(true);
        engine.note_on(1, 0, 1.0);
        let (mut l, mut r) = render(&mut engine, 2_011, block);
        engine.note_on(2, 400, 0.7);
        engine.note_off(1);
        for part in [render(&mut engine, 300, block), { engine.note_on(1, -500, 0.9); render(&mut engine, 9_000, block) }, { engine.note_off(2); engine.note_off(1); render(&mut engine, 3_000, block) }] {
            l.extend(part.0);
            r.extend(part.1);
        }
        (bits(&l), bits(&r), engine.started(), engine.grains().count())
    };
    let whole = run(20_000);
    for block in [1, 63, 64, 128, 173, 4_096] {
        assert!(run(block) == whole, "blocks of {block}");
    }
    assert!(whole.2 == 9 && whole.3 == 0 && whole.0.iter().any(|&b| f32::from_bits(b).abs() > 0.01), "{} started, {} sound", whole.2, whole.3);
}

/// A grain as two chips: one for each side, the cents between them, on one sample of
/// the tune; and with one chip free, a grain of one.
#[test]
fn a_twin_grain_is_a_chip_for_each_side() {
    let mut engine = Engine::new(capture(), RATE, 32, 5);
    engine.set_settings(Settings { frozen: true, length: 30_000, density: 20 * ONE, scatter: 2_000, twin_cents: 20, level: 0.3, ..Settings::default() });
    engine.seek(60_000);
    let (l, r) = render(&mut engine, 20_000, 128);
    let grains: Vec<_> = engine.grains().collect();
    assert!(grains.len() >= 8 && grains.len() % 2 == 0 && engine.started() == grains.len() as u64);
    for pair in grains.chunks(2) {
        let (a, b) = if pair[0].serial < pair[1].serial { (pair[0], pair[1]) } else { (pair[1], pair[0]) };
        assert_eq!((a.start, a.pan, b.pan, b.serial), (b.start, 0.0, 1.0, a.serial + 1));
        // 2^(-10/1200) and 2^(10/1200) in 16.16.
        assert!((65_150..=65_170).contains(&a.pitch) && (65_905..=65_925).contains(&b.pitch), "{a:?} {b:?}");
    }
    // Two oscillators apart: the sides differ, and neither is empty.
    assert!(l != r && l.iter().any(|x| x.abs() > 0.01) && r.iter().any(|x| x.abs() > 0.01));
    // One chip: nothing to pair with.
    let mut one = Engine::new(capture(), RATE, 1, 5);
    one.set_settings(Settings { frozen: true, length: 30_000, density: 20 * ONE, twin_cents: 20, ..Settings::default() });
    render(&mut one, 4_000, 128);
    let alone: Vec<_> = one.grains().collect();
    assert!(alone.len() == 1 && alone[0].pan == 0.5 && alone[0].pitch == ONE);
}

/// A grain placed by the voice it plays, and by its note.
#[test]
fn a_grain_sits_where_its_voice_or_its_note_puts_it() {
    let mut engine = Engine::new(capture(), RATE, 32, 5);
    engine.set_settings(Settings { frozen: true, length: 30_000, density: 40 * ONE, scatter: 2_000, voices: 1, spread: 1.0, place: Place::Voice, ..Settings::default() });
    engine.seek(60_000);
    render(&mut engine, 20_000, 128);
    let grains: Vec<_> = engine.grains().collect();
    assert!(grains.len() >= 8);
    for g in &grains {
        let want = match g.muted { 0b110 => 0.0, 0b101 => 0.5, 0b011 => 1.0, other => panic!("{other:#b}") };
        assert_eq!(g.pan, want);
    }
    assert!(grains.iter().any(|g| g.pan != grains[0].pan), "{grains:?}");
    // All three voices: the middle.
    engine.set_settings(Settings { voices: 3, ..engine.settings() });
    render(&mut engine, 40_000, 128);
    assert!(engine.grains().all(|g| g.pan == 0.5));
    // By the note: an octave down is a quarter of the way left, two up the right end.
    let mut engine = Engine::new(capture(), RATE, 32, 5);
    engine.set_settings(Settings { frozen: true, length: 30_000, density: 20 * ONE, spread: 1.0, place: Place::Pitch, ..Settings::default() });
    engine.set_gated(true);
    engine.note_on(1, -1200, 1.0);
    engine.note_on(2, 2400, 1.0);
    render(&mut engine, 10_000, 128);
    let grains: Vec<_> = engine.grains().collect();
    assert!(grains.iter().any(|g| g.pan == 0.25) && grains.iter().any(|g| g.pan == 1.0) && grains.iter().all(|g| g.pan == 0.25 || g.pan == 1.0), "{grains:?}");
}
