//! The parity test of the granular plan (agent_docs/plan-granular-sid.md, step 2): a
//! grain rendered from a checkpoint is the same stretch of the whole render, bit for
//! bit and from its first sample.

mod grain;

use grain::Capture;
use sid_core::runner::resync_settle_samples;
use sid_core::trace::{self, RegWrite};
use sid_core::{ChipModel, NTSC_CLOCK_HZ, PAL_CLOCK_HZ};
use std::path::Path;

/// Checkpoints a second: the prototype's 5 ms.
const PER_SECOND: u32 = 200;

fn fixture(model: ChipModel, clock_hz: u32, hiss: bool) -> Capture {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/grain.regstream");
    let writes = trace::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let total_cycles = trace::trace_cycles(&writes, 50);
    Capture { writes, clock_hz, model, total_cycles, hiss }
}

fn next(seed: &mut u32) -> u32 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 17;
    *seed ^= *seed << 5;
    *seed
}

fn assert_same(grain: &[f32], reference: &[f32], start: u64, what: &str) {
    let slice = &reference[start as usize..start as usize + grain.len()];
    for (i, (a, b)) in grain.iter().zip(slice).enumerate() {
        assert_eq!(a.to_bits(), b.to_bits(), "{what}: a grain from sample {start} differs at its sample {i}");
    }
}

#[test]
fn a_grain_is_the_same_stretch_of_the_whole_render() {
    let mut seed = 0x6A41_7E55;
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        for clock_hz in [PAL_CLOCK_HZ, NTSC_CLOCK_HZ] {
            for (rate, hiss) in [(44_100u32, false), (48_000, false), (48_000, true)] {
                let what = format!("{model:?}, clock {clock_hz}, {rate} Hz, noise floor {hiss}");
                let capture = fixture(model, clock_hz, hiss);
                let reference = capture.reference(rate);
                let checkpoints = capture.checkpoints(PER_SECOND);
                let settle = resync_settle_samples(rate) as u64;
                let last = reference.len() as u64;
                // The edges: the start of the capture, either side of the first grain that
                // has a checkpoint to come from, either side of a checkpoint, the end.
                let at_checkpoint = capture.sample_of(checkpoints[123].cycle, rate) + settle;
                let mut starts = vec![0, 1, settle - 1, settle, settle + 1, at_checkpoint - 1, at_checkpoint, at_checkpoint + 1, last - 1];
                for _ in 0..40 {
                    starts.push(next(&mut seed) as u64 % last);
                }
                for start in starts {
                    let len = (1 + next(&mut seed) as u64 % 3_000).min(last - start) as usize;
                    assert_same(&capture.grain(&checkpoints, rate, start, len), &reference, start, &what);
                }
                // The whole sound was there to cut from: not a test of silence.
                let loud = reference.iter().filter(|s| s.abs() > 0.02).count();
                assert!(loud > reference.len() / 3, "{what}: {loud} loud samples of {}", reference.len());
            }
        }
    }
}

#[test]
fn a_grain_given_no_samples_to_settle_starts_wrong() {
    // What the settle is for, and that the test above can fail.
    let capture = fixture(ChipModel::Mos8580, PAL_CLOCK_HZ, false);
    let reference = capture.reference(48_000);
    let checkpoints = capture.checkpoints(PER_SECOND);
    let start = capture.sample_of(checkpoints[123].cycle, 48_000);
    let grain = capture.grain_settled(&checkpoints, 48_000, start, 200, 0);
    assert_ne!(grain[0].to_bits(), reference[start as usize].to_bits());
    let settle = resync_settle_samples(48_000);
    assert_same(&grain[settle..], &reference, start + settle as u64, "past the settle");
}

#[test]
fn checkpoints_fall_where_the_rule_puts_them_and_hold_the_registers_before() {
    let capture = fixture(ChipModel::Mos8580, NTSC_CLOCK_HZ, false);
    let checkpoints = capture.checkpoints(PER_SECOND);
    assert_eq!(checkpoints[0].cycle, 0);
    assert_eq!(checkpoints[0].next_write, 0);
    assert_eq!(checkpoints[0].registers, [0; 25]);
    for (k, p) in checkpoints.iter().enumerate() {
        assert_eq!(p.cycle, k as u64 * NTSC_CLOCK_HZ as u64 / PER_SECOND as u64);
        assert!(capture.writes[..p.next_write].iter().all(|w| w.cycle < p.cycle));
        assert!(capture.writes[p.next_write..].iter().all(|w| w.cycle >= p.cycle));
        let mut registers = [0u8; 25];
        for w in &capture.writes[..p.next_write] {
            registers[w.addr as usize] = w.val;
        }
        assert_eq!(p.registers, registers, "checkpoint {k}");
    }
    assert!(checkpoints.last().unwrap().cycle < capture.total_cycles);
    assert!(capture.total_cycles - checkpoints.last().unwrap().cycle <= NTSC_CLOCK_HZ as u64 / PER_SECOND as u64 + 1);
}

#[test]
fn two_writes_to_one_register_on_a_checkpoints_cycle_are_replayed_in_order() {
    for clock_hz in [PAL_CLOCK_HZ, NTSC_CLOCK_HZ] {
        // Checkpoint 37's cycle. The snapshot there is taken before either write.
        let on = 37 * clock_hz as u64 / PER_SECOND as u64;
        let pair = |first: u8, second: u8| {
            let w = |cycle, addr, val| RegWrite { cycle, addr, val };
            let writes = vec![w(0, 0x18, 0x0F), w(0, 0x00, 0x67), w(0, 0x01, 0x11), w(0, 0x06, 0xF0), w(0, 0x04, 0x21), w(on, 0x01, first), w(on, 0x01, second)];
            Capture { writes, clock_hz, model: ChipModel::Mos8580, total_cycles: clock_hz as u64 / 2, hiss: false }
        };
        let capture = pair(0x30, 0x08);
        let reference = capture.reference(48_000);
        let checkpoints = capture.checkpoints(PER_SECOND);
        let p = &checkpoints[37];
        assert_eq!((p.cycle, p.next_write, p.registers[1]), (on, 5, 0x11));
        // A grain that can only come from that checkpoint, over the cycle of the writes.
        let start = capture.sample_of(on, 48_000) + resync_settle_samples(48_000) as u64;
        assert!(capture.sample_of(checkpoints[38].cycle, 48_000) > start - resync_settle_samples(48_000) as u64);
        assert_same(&capture.grain(&checkpoints, 48_000, start, 2_000), &reference, start, "the pair in order");
        // The order is heard: the other way round the last write wins with another pitch.
        let swapped = pair(0x08, 0x30).reference(48_000);
        assert_ne!(&swapped[start as usize..start as usize + 2_000], &reference[start as usize..start as usize + 2_000]);
    }
}
