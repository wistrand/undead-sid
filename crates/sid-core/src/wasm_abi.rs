//! The shipped-kernel ABI: sid-core compiled to wasm32-unknown-unknown and run inside
//! the client's kernel VM (the plan's phase 1). This is the generic EVENT-KERNEL ABI the
//! VM extension speaks — a singleton instance with a cycle-timestamped event queue and a
//! state snapshot — with the SID as its first user:
//!
//! - `ev_reset(arg, sample_rate)`: (re)create the instance. `arg` selects the chip model
//!   (1 = 6581, anything else = 8580).
//! - `ev_write(cycle_hi, cycle_lo, addr, val)`: queue one register write at an absolute
//!   64-bit chip cycle (split across two u32s; wasm32 externs take 32-bit ints cleanly).
//! - `ev_process(n) -> produced`: render `n` samples (capped at the buffer size) into
//!   the buffer at `ev_out_ptr()`, applying queued events sample-accurately.
//! - `ev_state_save() -> len` / `ev_state_load(len) -> ok`: runner snapshot in/out via
//!   the buffer at `ev_state_ptr()` (keyframe resync; see runner.rs for the semantics).
//!
//! Everything is clamped, nothing panics across the boundary; wasm is single-threaded so
//! the static singleton is sound. Build via scripts/build-sid-wasm.sh.

use crate::chip::ChipModel;
use crate::runner::SidRunner;
use core::ptr::addr_of_mut;

const OUT_CAP: usize = 8192;
const STATE_CAP: usize = 512;

static mut RUNNER: Option<SidRunner> = None;
static mut OUT: [f32; OUT_CAP] = [0.0; OUT_CAP];
static mut STATE: [u8; STATE_CAP] = [0; STATE_CAP];

fn runner() -> &'static mut Option<SidRunner> {
    unsafe { &mut *addr_of_mut!(RUNNER) }
}

fn out_buf() -> &'static mut [f32; OUT_CAP] {
    unsafe { &mut *addr_of_mut!(OUT) }
}

fn state_buf() -> &'static mut [u8; STATE_CAP] {
    unsafe { &mut *addr_of_mut!(STATE) }
}

#[no_mangle]
pub extern "C" fn ev_reset(arg: u32, sample_rate: u32) {
    let model = if arg == 1 { ChipModel::Mos6581 } else { ChipModel::Mos8580 };
    *runner() = Some(SidRunner::new(model, sample_rate));
}

#[no_mangle]
pub extern "C" fn ev_write(cycle_hi: u32, cycle_lo: u32, addr: u32, val: u32) {
    let cycle = (cycle_hi as u64) << 32 | cycle_lo as u64;
    if let Some(r) = runner().as_mut() {
        r.enqueue(cycle, addr as u8, val as u8);
    }
}

#[no_mangle]
pub extern "C" fn ev_process(n: u32) -> u32 {
    let n = (n as usize).min(OUT_CAP);
    match runner().as_mut() {
        Some(r) => {
            r.process(&mut out_buf()[..n]);
            n as u32
        }
        None => 0,
    }
}

#[no_mangle]
pub extern "C" fn ev_out_ptr() -> u32 {
    addr_of_mut!(OUT) as u32
}

#[no_mangle]
pub extern "C" fn ev_state_ptr() -> u32 {
    addr_of_mut!(STATE) as u32
}

#[no_mangle]
pub extern "C" fn ev_state_save() -> u32 {
    match runner().as_ref() {
        Some(r) => {
            let s = r.snapshot();
            if s.len() > STATE_CAP {
                return 0;
            }
            state_buf()[..s.len()].copy_from_slice(&s);
            s.len() as u32
        }
        None => 0,
    }
}

#[no_mangle]
pub extern "C" fn ev_state_load(len: u32) -> u32 {
    let len = (len as usize).min(STATE_CAP);
    let bytes = &state_buf()[..len];
    match runner().as_mut() {
        Some(r) => r.restore(bytes).map(|_| 1).unwrap_or(0),
        None => 0,
    }
}
