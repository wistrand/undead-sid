//! The browser ABI: one tune at a time, pulled as samples.
//!
//! - `web_in_ptr()`: buffer the host copies the .sid file into (`IN_CAP` bytes).
//! - `web_load(len, subsong, model, sample_rate, clock) -> ok`: load the file. `subsong` is
//!   0-based, negative selects the tune's own start song. `model` 1 = 6581, else 8580.
//!   `clock` 1 = PAL machine, 2 = NTSC, anything else (a caller that leaves it out
//!   passes 0) = what the file's header names.
//!   On success the text buffer holds eight newline-separated fields: name, author,
//!   released, song count, selected song (0-based), host (psid|rsid), play rate in Hz,
//!   chip clock in Hz (985248 on PAL, 1022727 on NTSC: what a frame's cycle count and a
//!   frequency register are measured in). On failure it holds the error.
//! - `web_render(n) -> produced`: run the tune's 6502 code far enough to cover `n` more
//!   samples, render them through the chip and the C64 output path into `web_out_ptr()`.
//!   Returns fewer than `n` (possibly 0) once the tune's code has stopped; the reason is
//!   then in the text buffer.
//! - `web_frames_ptr()` / `web_frames_take() -> count`: one snapshot per call of the tune's
//!   play routine made since the last take, for display. Each is `FRAME_BYTES` long: the
//!   chip cycle the call started at (u64, little endian), then the 25 writable registers
//!   as they stood when it returned. Then sample playback through the volume register
//!   during the call: the number of volume changes (u16, little endian), and the lowest
//!   and highest volume value. At most `FRAME_CAP`; older ones are dropped.
//! - `web_text_ptr()` / `web_text_len()`: the text buffer.
//!
//! Single-threaded wasm, so the static singleton is sound. What a tune does wrong (a
//! runaway, an opcode the CPU core does not run) is an error in the text buffer. A panic
//! would be a bug; it traps, and the JS side reports it as a stopped tune.

use core::ptr::addr_of_mut;
use sid_core::ChipModel;
use sid_player::stream::{Frame, TuneStream};
use sid_player::Video;

const IN_CAP: usize = 1 << 17;
const OUT_CAP: usize = 8192;
const TEXT_CAP: usize = 1024;
const FRAME_BYTES: usize = 8 + 25 + 4;
const FRAME_CAP: usize = 64;

struct State {
    stream: TuneStream,
    /// Reused across calls so rendering does not allocate.
    frames: Vec<Frame>,
}

static mut STATE: Option<State> = None;
static mut IN: [u8; IN_CAP] = [0; IN_CAP];
static mut OUT: [f32; OUT_CAP] = [0.0; OUT_CAP];
static mut TEXT: [u8; TEXT_CAP] = [0; TEXT_CAP];
static mut TEXT_LEN: usize = 0;
static mut FRAMES: [u8; FRAME_BYTES * FRAME_CAP] = [0; FRAME_BYTES * FRAME_CAP];
static mut FRAME_COUNT: usize = 0;

fn state() -> &'static mut Option<State> {
    unsafe { &mut *addr_of_mut!(STATE) }
}

fn in_buf() -> &'static mut [u8; IN_CAP] {
    unsafe { &mut *addr_of_mut!(IN) }
}

fn out_buf() -> &'static mut [f32; OUT_CAP] {
    unsafe { &mut *addr_of_mut!(OUT) }
}

fn text_buf() -> &'static mut [u8; TEXT_CAP] {
    unsafe { &mut *addr_of_mut!(TEXT) }
}

fn frames() -> &'static mut [u8; FRAME_BYTES * FRAME_CAP] {
    unsafe { &mut *addr_of_mut!(FRAMES) }
}

fn set_text(s: &str) {
    let b = s.as_bytes();
    let n = b.len().min(TEXT_CAP);
    text_buf()[..n].copy_from_slice(&b[..n]);
    unsafe { TEXT_LEN = n };
}

/// Queue one snapshot for the host, dropping the oldest when full.
fn push_frame(f: &Frame) {
    let buf = frames();
    let mut n = unsafe { FRAME_COUNT };
    if n == FRAME_CAP {
        buf.copy_within(FRAME_BYTES.., 0);
        n -= 1;
    }
    let at = n * FRAME_BYTES;
    buf[at..at + 8].copy_from_slice(&f.cycle.to_le_bytes());
    buf[at + 8..at + 33].copy_from_slice(&f.regs);
    buf[at + 33..at + 35].copy_from_slice(&f.volume_changes.to_le_bytes());
    buf[at + 35] = f.volume_min;
    buf[at + 36] = f.volume_max;
    unsafe { FRAME_COUNT = n + 1 };
}

#[no_mangle]
pub extern "C" fn web_in_ptr() -> u32 {
    addr_of_mut!(IN) as u32
}

#[no_mangle]
pub extern "C" fn web_out_ptr() -> u32 {
    addr_of_mut!(OUT) as u32
}

#[no_mangle]
pub extern "C" fn web_frames_ptr() -> u32 {
    addr_of_mut!(FRAMES) as u32
}

#[no_mangle]
pub extern "C" fn web_frames_take() -> u32 {
    unsafe {
        let n = FRAME_COUNT;
        FRAME_COUNT = 0;
        n as u32
    }
}

#[no_mangle]
pub extern "C" fn web_text_ptr() -> u32 {
    addr_of_mut!(TEXT) as u32
}

#[no_mangle]
pub extern "C" fn web_text_len() -> u32 {
    unsafe { TEXT_LEN as u32 }
}

#[no_mangle]
pub extern "C" fn web_load(len: u32, subsong: i32, model: u32, sample_rate: u32, clock: u32) -> u32 {
    *state() = None;
    unsafe { FRAME_COUNT = 0 };
    let len = (len as usize).min(IN_CAP);
    let model = if model == 1 { ChipModel::Mos6581 } else { ChipModel::Mos8580 };
    let subsong = (subsong >= 0).then_some(subsong as u32);
    let video = match clock {
        1 => Some(Video::Pal),
        2 => Some(Video::Ntsc),
        _ => None,
    };
    match TuneStream::with_video(&in_buf()[..len], subsong, model, sample_rate, video) {
        Ok(stream) => {
            let i = stream.info();
            let info = format!("{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}", i.name, i.author, i.released, i.songs, i.subsong, i.host, i.play_hz, i.video.clock_hz());
            set_text(&info);
            *state() = Some(State { stream, frames: Vec::with_capacity(FRAME_CAP) });
            1
        }
        Err(e) => {
            set_text(&e);
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn web_render(n: u32) -> u32 {
    let n = (n as usize).min(OUT_CAP);
    let Some(st) = state().as_mut() else { return 0 };
    st.frames.clear();
    match st.stream.render(&mut out_buf()[..n], &mut st.frames) {
        Ok(()) => {
            for f in &st.frames {
                push_frame(f);
            }
            n as u32
        }
        Err(e) => {
            set_text(&e);
            0
        }
    }
}
