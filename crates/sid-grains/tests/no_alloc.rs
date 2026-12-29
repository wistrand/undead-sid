//! [Engine::process] allocates nothing: it may run on an audio thread. Counted with an
//! allocator that counts on the thread that asks it to.

use sid_core::trace;
use sid_core::{ChipModel, PAL_CLOCK_HZ};
use sid_grains::{Capture, Engine, Settings, ONE};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::path::Path;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static COUNT: Cell<u64> = const { Cell::new(0) };
}

struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNTING.with(|c| c.get()) {
            COUNT.with(|c| c.set(c.get() + 1));
        }
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        if COUNTING.with(|c| c.get()) {
            COUNT.with(|c| c.set(c.get() + 1));
        }
        System.realloc(ptr, layout, size)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[test]
fn processing_allocates_nothing() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sid-core/fixtures/grain.regstream");
    let writes = trace::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let total = trace::trace_cycles(&writes, 50);
    for model in [ChipModel::Mos6581, ChipModel::Mos8580] {
        let mut engine = Engine::new(Capture::new(model, PAL_CLOCK_HZ, true, writes.clone(), total, 200), 48_000, 6, 11);
        // Every path: grains from cycle zero and from checkpoints, both edits, the end
        // of the capture, grains dropped, a seek, new settings and a loop on the way.
        engine.set_settings(Settings { frozen: false, scan: 6 * ONE, length: 9_000, density: 60 * ONE, scatter: 40_000, pitch_cents: 500, detune_cents: 300, cutoff_cents: 700, spread: 1.0, place: sid_grains::Place::Voice, twin_cents: 12, attack: 0.1, jitter: 0.4, release: 0.2, burst: 0, strum: 900, damp: 300, seek_sound: true, voices: 2, pulse_offset: 300, pulse_scatter: 900, hold_pitch: true, bus: sid_grains::Bus { on: true, follow: false, cutoff: 1500, resonance: 12, mode: 0x10, drive: 2.0, split_cents: 400 }, bounds: None, level: 0.3 });
        let (mut left, mut right) = ([0.0f32; 128], [0.0f32; 128]);
        COUNT.with(|c| c.set(0));
        COUNTING.with(|c| c.set(true));
        for block in 0..1_500 {
            if block == 1_000 {
                engine.set_gated(true);
                engine.note_on(1, 300, 0.8);
                engine.note_on(2, -900, 0.6);
                engine.note_on_at(3, 6_000, 0.5);
            }
            if block == 1_400 {
                engine.note_off(1);
            }
            if block == 700 {
                engine.seek(0);
                engine.set_settings(Settings { scatter: 0, frozen: true, ..engine.settings() });
            }
            if block == 1_200 {
                engine.set_settings(Settings { frozen: false, scatter: 9_000, bounds: Some([3_000, 30_000]), burst: 3, ..engine.settings() });
                engine.note_on(4, 0, 0.5);
                engine.note_on(2, -900, 0.6);
                engine.note_position(2, 50_000);
            }
            engine.process(&mut left, &mut right);
        }
        COUNTING.with(|c| c.set(false));
        assert_eq!(COUNT.with(|c| c.get()), 0, "allocations in process");
        assert!(engine.started() > 100 && engine.dropped() > 0);
    }
}
