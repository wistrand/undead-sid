//! Step 3 of the granular plan (agent_docs/plan-granular-sid.md): grains branched from
//! one checkpoint do not touch each other, a runner that played something else gives
//! the same grain as a new one, and a transposed grain is the tune with its pitch
//! changed from the grain's first sample on.

mod grain;

use grain::{Capture, Edit};
use sid_core::runner::{resync_settle_samples, SidRunner};
use sid_core::trace::{self, RegWrite};
use sid_core::{ChipModel, NTSC_CLOCK_HZ, PAL_CLOCK_HZ};
use std::path::Path;

const PER_SECOND: u32 = 200;
const OCTAVE_UP: Edit = Edit { pitch: 2 * Edit::UNITY };

fn fixture(name: &str, model: ChipModel, clock_hz: u32) -> Capture {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures").join(name);
    let writes = trace::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let total_cycles = trace::trace_cycles(&writes, 50);
    Capture { writes, clock_hz, model, total_cycles, hiss: false }
}

fn held_saw(freq: u16) -> Capture {
    let w = |cycle, addr, val| RegWrite { cycle, addr, val };
    let writes = vec![w(0, 0x18, 0x0F), w(0, 0x00, freq as u8), w(0, 0x01, (freq >> 8) as u8), w(0, 0x06, 0xF0), w(0, 0x04, 0x21)];
    Capture { writes, clock_hz: PAL_CLOCK_HZ, model: ChipModel::Mos8580, total_cycles: PAL_CLOCK_HZ as u64, hiss: false }
}

fn next(seed: &mut u32) -> u32 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 17;
    *seed ^= *seed << 5;
    *seed
}

fn assert_same(grain: &[f32], whole: &[f32], start: u64, what: &str) {
    let slice = &whole[start as usize..start as usize + grain.len()];
    for (i, (a, b)) in grain.iter().zip(slice).enumerate() {
        assert_eq!(a.to_bits(), b.to_bits(), "{what}: a grain from sample {start} differs at its sample {i}");
    }
}

/// A runner in the state a pool hands one out in: loud unrelated sound in the chip and
/// in the resampler, and writes still queued.
fn used(capture: &Capture, rate: u32) -> SidRunner {
    let mut runner = capture.runner(rate);
    for (cycle, addr, val) in [(0, 0x18, 0x1F), (0, 0x17, 0xF7), (0, 0x16, 0x30), (0, 0x0F, 0x60), (0, 0x13, 0x00), (0, 0x14, 0xF0), (0, 0x12, 0x81), (0, 0x01, 0x30), (0, 0x06, 0xF0), (0, 0x04, 0x41), (0, 0x03, 0x08)] {
        runner.enqueue(cycle, addr, val);
    }
    runner.process(&mut vec![0.0f32; 5_000]);
    assert!(runner.sid().output().abs() > 0.01 || runner.sid().envelope(0) == 0xFF);
    runner.enqueue(runner.cycle() + 50, 0x18, 0x00);
    runner.enqueue(runner.cycle() + 90_000, 0x04, 0x11);
    runner
}

#[test]
fn the_pitch_of_a_register_is_scaled_rounded_and_saturated() {
    assert_eq!(Edit::NONE.frequency(0x1234), 0x1234);
    assert_eq!(OCTAVE_UP.frequency(0x1234), 0x2468);
    assert_eq!(OCTAVE_UP.frequency(0x9000), 0xFFFF);
    assert_eq!(Edit { pitch: Edit::UNITY / 2 }.frequency(0x1235), 0x091B);
    assert_eq!(Edit { pitch: Edit::UNITY * 3 / 2 }.frequency(3), 5);
}

#[test]
fn a_write_of_one_byte_is_edited_from_the_unmodified_pair() {
    let mut capture = held_saw(0x1000);
    capture.writes.push(RegWrite { cycle: 300_000, addr: 0x00, val: 0x80 });
    capture.writes.push(RegWrite { cycle: 300_000, addr: 0x18, val: 0x0A });
    capture.writes.push(RegWrite { cycle: 400_000, addr: 0x01, val: 0x20 });
    let edited = capture.edited(200_000, OCTAVE_UP);
    let from = |cycle: u64| edited.writes.iter().filter(|w| w.cycle == cycle).map(|w| (w.addr, w.val)).collect::<Vec<_>>();
    // At the branch: all three voices, from the registers as they stand.
    assert_eq!(from(200_000), [(0, 0x00), (1, 0x20), (7, 0), (8, 0), (14, 0), (15, 0)]);
    // 0x1080 doubled, both bytes; the other register as the tune wrote it.
    assert_eq!(from(300_000), [(0, 0x00), (1, 0x21), (0x18, 0x0A)]);
    // 0x2080 doubled, not 0x2100 doubled again.
    assert_eq!(from(400_000), [(0, 0x00), (1, 0x41)]);
    assert_eq!(edited.writes[..5], capture.writes[..5]);
}

#[test]
fn an_octave_up_doubles_the_pitch_from_the_grains_first_sample() {
    // A tune that never writes the frequency again: the edit is made at the branch.
    let capture = held_saw(4455);
    let checkpoints = capture.checkpoints(PER_SECOND);
    let crossings = |s: &[f32]| s.windows(2).filter(|p| p[0] < 0.0 && p[1] >= 0.0).count() as f64;
    let reference = capture.reference(48_000);
    let (start, len) = (20_000u64, 19_200usize);
    let grain = capture.grain_into(&mut capture.runner(48_000), &checkpoints, start, len, OCTAVE_UP);
    let ratio = crossings(&grain) / crossings(&reference[start as usize..start as usize + len]);
    assert!((ratio - 2.0).abs() < 0.03, "pitch ratio {ratio}");
}

#[test]
fn a_transposed_grain_is_the_tune_edited_from_its_first_sample() {
    let mut seed = 0x7A11_5EED;
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        for clock_hz in [PAL_CLOCK_HZ, NTSC_CLOCK_HZ] {
            for rate in [44_100u32, 48_000] {
                let capture = fixture("grain.regstream", model, clock_hz);
                let checkpoints = capture.checkpoints(PER_SECOND);
                let reference = capture.reference(rate);
                let settle = resync_settle_samples(rate) as u64;
                let last = reference.len() as u64 - 1;
                let mut runner = capture.runner(rate);
                let mut starts = vec![0, settle - 1, settle, capture.sample_of(checkpoints[77].cycle, rate) + settle, last];
                for _ in 0..6 {
                    starts.push(next(&mut seed) as u64 % last);
                }
                for start in starts {
                    // A fifth down, a semitone up (2^(1/12) in 16.16), an octave and a fifth up.
                    let edit = Edit { pitch: [Edit::UNITY * 2 / 3, 69_433, Edit::UNITY * 3][next(&mut seed) as usize % 3] };
                    let len = (1 + next(&mut seed) as u64 % 2_000).min(last + 1 - start) as usize;
                    let what = format!("{model:?}, clock {clock_hz}, {rate} Hz, pitch {}", edit.pitch);
                    // The same runner for one grain after another, as a pool would.
                    let grain = capture.grain_into(&mut runner, &checkpoints, start, len, edit);
                    let edited = capture.edited(capture.branch_cycle(start, rate), edit).reference(rate);
                    assert_same(&grain, &edited, start, &what);
                    // The history before the grain is the tune's own, the grain is not.
                    assert_eq!(edited[..start as usize], reference[..start as usize], "{what}");
                    if len > 500 && start + 500 < capture.sample_of(100 * 19_656, rate) {
                        assert_ne!(&grain[..], &reference[start as usize..start as usize + len], "{what}: from {start}");
                    }
                }
            }
        }
    }
}

#[test]
fn an_edit_at_unity_is_no_edit() {
    let capture = fixture("grain.regstream", ChipModel::Mos6581, PAL_CLOCK_HZ);
    let checkpoints = capture.checkpoints(PER_SECOND);
    let reference = capture.reference(48_000);
    let grain = capture.grain_into(&mut capture.runner(48_000), &checkpoints, 31_000, 4_000, Edit { pitch: Edit::UNITY });
    assert_same(&grain, &reference, 31_000, "unity");
}

#[test]
fn two_grains_from_one_checkpoint_do_not_touch_each_other() {
    for rate in [44_100u32, 48_000] {
        let capture = fixture("grain.regstream", ChipModel::Mos6581, PAL_CLOCK_HZ);
        let checkpoints = capture.checkpoints(PER_SECOND);
        let reference = capture.reference(rate);
        let settle = resync_settle_samples(rate) as u64;
        let start = capture.sample_of(checkpoints[150].cycle, rate) + settle + 7;
        let edited = capture.edited(capture.branch_cycle(start, rate), OCTAVE_UP).reference(rate);
        // Both begun, then taken in turns a block at a time, as a mixer would.
        let (mut plain, mut transposed) = (capture.runner(rate), capture.runner(rate));
        capture.begin(&mut transposed, &checkpoints, start, settle, OCTAVE_UP);
        capture.begin(&mut plain, &checkpoints, start, settle, Edit::NONE);
        let (mut a, mut b) = (Vec::new(), Vec::new());
        let mut block = [0.0f32; 64];
        for _ in 0..100 {
            transposed.process(&mut block);
            b.extend_from_slice(&block);
            plain.process(&mut block);
            a.extend_from_slice(&block);
        }
        assert_same(&a, &reference, start, "the one left alone");
        assert_same(&b, &edited, start, "the one transposed");
        assert_ne!(a, b);
    }
}

#[test]
fn a_runner_that_played_something_else_gives_the_same_grain() {
    for clock_hz in [PAL_CLOCK_HZ, NTSC_CLOCK_HZ] {
        for rate in [44_100u32, 48_000] {
            let capture = fixture("grain.regstream", ChipModel::Mos8580, clock_hz);
            let checkpoints = capture.checkpoints(PER_SECOND);
            let reference = capture.reference(rate);
            let settle = resync_settle_samples(rate) as u64;
            // From a checkpoint with the least settle there is, and from cycle zero.
            for start in [capture.sample_of(checkpoints[91].cycle, rate) + settle, settle, settle - 1, 0] {
                let what = format!("clock {clock_hz}, {rate} Hz");
                let grain = capture.grain_into(&mut used(&capture, rate), &checkpoints, start, 3_000, Edit::NONE);
                assert_same(&grain, &reference, start, &what);
                let edited = capture.edited(capture.branch_cycle(start, rate), OCTAVE_UP).reference(rate);
                let grain = capture.grain_into(&mut used(&capture, rate), &checkpoints, start, 3_000, OCTAVE_UP);
                assert_same(&grain, &edited, start, &what);
            }
        }
    }
}
