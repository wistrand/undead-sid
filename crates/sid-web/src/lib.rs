//! The browser ABI: one tune at a time, pulled as samples.
//!
//! - `web_in_ptr()`: buffer the host copies the file into (`IN_CAP` bytes; `web_in_cap()`
//!   says how many, and a module without that export has 131072).
//! - `web_load(len, subsong, model, sample_rate, clock) -> ok`: load the file. `subsong` is
//!   0-based, negative selects the tune's own start song. `model` 1 = 6581, 2 = the chip
//!   the file's header names (8580 when it names none), anything else = 8580.
//!   `clock` 1 = PAL machine, 2 = NTSC, anything else (a caller that leaves it out
//!   passes 0) = what the file's header names.
//!   On success the text buffer holds eleven newline-separated fields: name, author,
//!   released, song count, selected song (0-based), host (psid|rsid), play rate in Hz,
//!   chip clock in Hz (985248 on PAL, 1022727 on NTSC: what a frame's cycle count and a
//!   frequency register are measured in), the chip in use (6581|8580; the first, when
//!   there are more), and the number of SID chips the file is written for (1 to 3). All
//!   of them are played, summed into the one channel; the frames and `web_osc3_env3`
//!   show the first chip only. With `model` 2 each chip is the model the header names
//!   for it, otherwise all are the model asked for. An eleventh field is a line for the
//!   person about what was loaded, empty for a tune. New fields are only ever added at
//!   the end. On failure the buffer holds the error.
//!
//!   A file that is JSON is taken for a song (`.sidsong`, `docs/sidsong.md`): it is
//!   written as a `.sid` file in memory (`sid_player::songsid::write`, which plays and
//!   checks it) and that file is loaded. A song that cannot be such a file fails with
//!   the reason. The eleventh field then says what was done, how many tracks (parts for
//!   an instrument, which no chip plays) are not played with the first by its id, and
//!   what the reader left out.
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
//! - `web_extra_frames_ptr()`: for a tune with more than one chip, the other chips'
//!   registers for the same snapshots: `EXTRA_BYTES` each, the second chip's 25 writable
//!   registers and then the third's (zeros when there is none), in step with the
//!   snapshots at `web_frames_ptr()` and counted by the same `web_frames_take()`. Read
//!   both before the next `web_render`.
//! - `web_text_ptr()` / `web_text_len()`: the text buffer.
//! - `web_set_muted(voices)`: leave voices out of the mix. Bit 0 is voice 1, a set bit is
//!   muted; bits 3 to 5 are a second chip's voices, 6 to 8 a third's. A load clears it (and a caller that makes a new instance for each tune
//!   starts clear anyway): send it again after `web_load`.
//! - `web_set_speed(percent)`: run the tune's code at this speed, 100 = normal, clamped
//!   to 25..=800 (`TuneStream::set_speed` says what that does to the sound). A load
//!   resets it. Away from 100 a frame's cycle count is tune time, not time heard:
//! - `web_tune_seconds() -> f64`: seconds of the tune heard so far, on the clock the
//!   frames' cycles are on. Equal to samples rendered over the sample rate while the
//!   speed is 100.
//! - `web_osc3_env3() -> u32`: OSC3 in the low byte and ENV3 in the next, as the chip
//!   has them after the last sample rendered. A frame's registers are up to a play call
//!   and a few milliseconds ahead of that.
//!
//! The three setters and the two readers do nothing and return 0 with no tune loaded.
//!
//! Single-threaded wasm, so the static singleton is sound. What a tune does wrong (a
//! runaway, an opcode the CPU core does not run) is an error in the text buffer. A panic
//! would be a bug; it traps, and the JS side reports it as a stopped tune.

use core::ptr::addr_of_mut;
use sid_core::ChipModel;
use sid_player::sidsong::SidSong;
use sid_player::songsid;
use sid_player::stream::{Frame, TuneStream};
use sid_player::Video;

/// Room for a song as JSON: a tune is at most 64 KB and a little.
const IN_CAP: usize = 1 << 22;
const OUT_CAP: usize = 8192;
const TEXT_CAP: usize = 1024;
const FRAME_BYTES: usize = 8 + 25 + 4;
const FRAME_CAP: usize = 64;
const EXTRA_BYTES: usize = 2 * 25;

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
static mut EXTRA: [u8; EXTRA_BYTES * FRAME_CAP] = [0; EXTRA_BYTES * FRAME_CAP];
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
    let extra = unsafe { &mut *addr_of_mut!(EXTRA) };
    if n == FRAME_CAP {
        buf.copy_within(FRAME_BYTES.., 0);
        extra.copy_within(EXTRA_BYTES.., 0);
        n -= 1;
    }
    extra[n * EXTRA_BYTES..n * EXTRA_BYTES + 25].copy_from_slice(&f.extra_regs[0]);
    extra[n * EXTRA_BYTES + 25..(n + 1) * EXTRA_BYTES].copy_from_slice(&f.extra_regs[1]);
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
pub extern "C" fn web_in_cap() -> u32 {
    IN_CAP as u32
}

/// A song in the input, as the `.sid` file it is played as and a line about it. None
/// if the input is not JSON, and it is then loaded as a tune: a `.sid` file begins with
/// its magic, and a `.MUS` file that happens to begin with a brace is not JSON.
fn song_file(input: &[u8]) -> Option<Result<(Vec<u8>, String), String>> {
    let text = input.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(input);
    if text.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{') {
        return None;
    }
    let json = sid_player::json::parse(core::str::from_utf8(text).ok()?).ok()?;
    let read = || {
        let song = SidSong::from_json(&json).map_err(|e| format!("not a song this player reads: {e}"))?;
        // The chips' part is what this player has; the tracks are named as left out.
        let plain = |text: &str| text.chars().take(60).filter(|c| !c.is_control()).collect::<String>();
        let tracks = song.tracks_with_notes();
        let left_out = tracks.first().map(|first| format!(" Not played: {} track(s) that an instrument plays and no chip ({}, for {}).", tracks.len(), plain(first), song.track(first).map_or(String::new(), |track| plain(&track.instrument))));
        let song = song.without_tracks();
        let written = songsid::write(&song).map_err(|e| format!("the song cannot be played as a .sid file: {e}"))?;
        let mut about = format!("A song, played as a .sid file of {} bytes made from it.", written.bytes.len());
        about.extend(left_out);
        if let Some(first) = song.remarks.first() {
            let first: String = first.chars().take(160).filter(|c| !c.is_control()).collect();
            // Past the most a reader lists, its last remark is the count of the rest.
            let count = match song.remarks.len() > sid_player::sidsong::REMARKS_MAX {
                true => format!("more than {}", sid_player::sidsong::REMARKS_MAX),
                false => song.remarks.len().to_string(),
            };
            about.push_str(&format!(" Left out by the reader: {count} ({first})."));
        }
        Ok((written.bytes, about))
    };
    Some(read())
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
pub extern "C" fn web_extra_frames_ptr() -> u32 {
    addr_of_mut!(EXTRA) as u32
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
    let model = match model {
        1 => Some(ChipModel::Mos6581),
        // As the file says, for each of its chips.
        2 => None,
        _ => Some(ChipModel::Mos8580),
    };
    let subsong = (subsong >= 0).then_some(subsong as u32);
    let video = match clock {
        1 => Some(Video::Pal),
        2 => Some(Video::Ntsc),
        _ => None,
    };
    let (song, about) = match song_file(&in_buf()[..len]) {
        Some(Ok((file, about))) => (Some(file), about),
        Some(Err(why)) => {
            set_text(&why);
            return 0;
        }
        None => (None, String::new()),
    };
    match TuneStream::with_models(song.as_deref().unwrap_or(&in_buf()[..len]), subsong, model, sample_rate, video) {
        Ok(stream) => {
            let i = stream.info();
            let chip = match i.model {
                ChipModel::Mos6581 => "6581",
                ChipModel::Mos8580 => "8580",
            };
            let info = format!("{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}", i.name, i.author, i.released, i.songs, i.subsong, i.host, i.play_hz, i.video.clock_hz(), chip, i.sids, about);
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

#[no_mangle]
pub extern "C" fn web_set_muted(voices: u32) {
    if let Some(st) = state().as_mut() {
        st.stream.set_muted(voices as u16);
    }
}

#[no_mangle]
pub extern "C" fn web_set_speed(percent: u32) {
    if let Some(st) = state().as_mut() {
        st.stream.set_speed(percent);
    }
}

#[no_mangle]
pub extern "C" fn web_tune_seconds() -> f64 {
    state().as_ref().map_or(0.0, |st| st.stream.tune_seconds())
}

#[no_mangle]
pub extern "C" fn web_osc3_env3() -> u32 {
    state().as_ref().map_or(0, |st| {
        let (osc3, env3) = st.stream.osc3_env3();
        osc3 as u32 | (env3 as u32) << 8
    })
}
