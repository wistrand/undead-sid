//! The browser ABI of the granular engine (agent_docs/plan-granular-sid.md, step 7):
//! one chip of one tune captured, then pulled as grains in stereo. For the lab page
//! `docs/grains.html`. The exports are `gr_*`; the player's `web_*` ABI in
//! `crates/sid-web/` is a separate build and is not touched. PROVISIONAL as an ABI: it
//! serves the one page and changes with it.
//!
//! - `gr_in_ptr()`: buffer the host copies the tune's file into, `gr_in_cap()` bytes.
//!   The host checks the file's length against it before it copies.
//! - `gr_load(len, subsong, model, sample_rate, clock, chip, seconds, grains) -> ok`:
//!   run the tune for `seconds` and capture its chip number `chip` (0 the first).
//!   `subsong`, `model` and `clock` as `web_load` has them. `grains` chips are made
//!   for the pool. Runs the whole stretch of the tune at once: call it while nothing
//!   plays. On success the text buffer holds newline-separated fields: name, author,
//!   released, song count, selected song (0-based), host, chip clock in Hz, the chip
//!   model captured (6581|8580), the number of chips the file is written for, the
//!   seconds captured, the capture's length in output samples, its writes, its
//!   checkpoints, and why the tune's code stopped early (empty if it did not). On
//!   failure it holds the error.
//! - `gr_instruments() -> count`: extract the instruments of the tune loaded, over the
//!   stretch captured (the first call runs the extraction: as `gr_load`, while nothing
//!   plays). The text buffer then holds a line for each: the notes that use it, a tab,
//!   the MIDI note the tune first plays it at (empty if none), a tab, its name.
//! - `gr_load_instrument(index, midi, seconds) -> ok`: capture one note of instrument
//!   `index` alone in place of the tune (`sid_player::capture::instrument_writes`):
//!   `midi` its pitch, negative for the one the tune first plays it at; `seconds` in
//!   all, held for `HELD` of them, and cut where its sound ends if that is sooner. The
//!   text buffer is as after `gr_load`, with the seconds kept.
//! - `gr_set(frozen, scan, length_ms, density, scatter_ms, pitch_cents, detune_cents,
//!   cutoff_cents, spread, level, attack, jitter, seek_sound)`: the settings a grain takes when it starts.
//!   `scan` is the cursor's speed, 1 the tune's own; `density` grains a second;
//!   `attack` the share of a grain its window rises for, 0.5 the Hann window;
//!   `jitter` how uneven the grains' spacing is, 0 to 1; `seek_sound` nonzero keeps
//!   grains out of the capture's silence.
//! - `gr_bus(on, follow, cutoff, resonance, mode, drive)`: the filter all grains share.
//!   `gr_change(voices, pulse_offset, pulse_scatter, hold_pitch)`: what a grain changes in its chip.
//!   Both stay over a `gr_set`.
//! - `gr_seek(seconds)`, `gr_cursor() -> seconds`, `gr_max_grains(n)`.
//! - `gr_gated(on)`: with `on`, grains start for held notes only. `gr_note_on(id,
//!   cents, level)` holds a note, its grains `cents` from the pitch set and at `level`
//!   times the level set; `gr_note_off(id)` lets it go. `gr_note_at(id, cents, level)`
//!   holds a note by its pitch, `cents` from MIDI note 0: each grain one voice, moved
//!   onto the note.
//! - `gr_render(n) -> produced`: the next `n` samples into `gr_left_ptr()` and
//!   `gr_right_ptr()` (`OUT_CAP` each). Each side goes through one C64 output path
//!   after the mix (PROVISIONAL: the plan's open question of a path for each grain;
//!   the paths are linear filters, so the difference is the window's place only).
//! - `gr_grains() -> count` and `gr_grains_ptr()`: the grains that sound,
//!   `GRAIN_WORDS` u32 each: start sample in the capture, samples played, samples in
//!   all, pitch ratio in 16.16, pan in 0..=65535 from the left, cutoff ratio in 16.16,
//!   and the grain's number counted from the load. The same call fills
//!   `gr_shapes_ptr()`: for each of those grains `SHAPE` pairs of f32, the lowest and
//!   highest sample of each stretch of the grain so far, under its window and before
//!   its level (`Engine::shape`); and `gr_scopes_ptr()`: for each `SCOPE` f32, the
//!   grain's last samples before its window, oldest first (`Engine::scope`).
//!   The page draws neither since 2026-12-26; they are still filled.
//! - `gr_overview(columns, from, to) -> count` and `gr_overview_ptr()`: the stretch of
//!   the capture from `from` to `to` seconds as `columns` (at most `OVERVIEW_CAP`)
//!   evenly spaced register images, `OVERVIEW_BYTES` each: for each voice the
//!   frequency (u16, little endian) and the control register, then the high byte of
//!   the cutoff, the resonance and routing register and the mode and volume register.
//! - `gr_peaks() -> count` and `gr_peaks_ptr()`: the capture's own sound as `count`
//!   pairs of f32, the lowest and highest sample of each equal stretch of it. The
//!   pointer holds until the next load.
//! - `gr_started()`, `gr_dropped()`: counts since the load, as f64.
//! - `gr_text_ptr()` / `gr_text_len()`: the text buffer.
//!
//! Everything but `gr_load` does nothing and returns 0 with nothing loaded.
//! Single-threaded wasm, so the static singleton is sound.

use core::ptr::addr_of_mut;
use sid_core::analog::OutputPath;
use sid_core::ChipModel;
use sid_grains::{Bus, Capture, Engine, Settings, ONE, PEAK_RATE, SCOPE, SHAPE};
use sid_player::capture::{instrument_root, instrument_writes, tune_writes, INSTRUMENT_VOLUME};
use sid_player::song::Song;
use sid_player::stream::TuneStream;
use sid_player::Video;

const IN_CAP: usize = 1 << 17;
const OUT_CAP: usize = 8192;
const TEXT_CAP: usize = 2048;
const GRAIN_WORDS: usize = 7;
const GRAIN_CAP: usize = 256;
const OVERVIEW_BYTES: usize = 12;
const OVERVIEW_CAP: usize = 4096;
/// Stretches the capture's sound is kept as: one for so many samples, and no more
/// than the cap.
const PEAK_SAMPLES: u64 = 64;
const PEAK_CAP: u64 = 1 << 16;
/// Checkpoints for each second of the tune: the plan's figure.
const CHECKPOINTS: u32 = 200;
/// The longest capture, in seconds.
const SECONDS_MAX: f64 = 1200.0;

/// The longest note of an instrument, in seconds, and the share of it the note is held.
const NOTE_SECONDS_MAX: f64 = 30.0;
const HELD: f64 = 0.7;

struct State {
    engine: Engine,
    path: [OutputPath; 2],
}

/// What is kept of the tune loaded, for its instruments.
struct Loaded {
    len: usize,
    subsong: u32,
    model: ChipModel,
    rate: u32,
    grains: u32,
    seconds: f64,
    /// The fields of the text that say what the file is.
    head: String,
    song: Option<Song>,
}

static mut STATE: Option<State> = None;
static mut LOADED: Option<Loaded> = None;
static mut IN: [u8; IN_CAP] = [0; IN_CAP];
static mut LEFT: [f32; OUT_CAP] = [0.0; OUT_CAP];
static mut RIGHT: [f32; OUT_CAP] = [0.0; OUT_CAP];
static mut TEXT: [u8; TEXT_CAP] = [0; TEXT_CAP];
static mut TEXT_LEN: usize = 0;
static mut GRAINS: [u32; GRAIN_WORDS * GRAIN_CAP] = [0; GRAIN_WORDS * GRAIN_CAP];
static mut OVERVIEW: [u8; OVERVIEW_BYTES * OVERVIEW_CAP] = [0; OVERVIEW_BYTES * OVERVIEW_CAP];
static mut SCOPES: [f32; SCOPE * GRAIN_CAP] = [0.0; SCOPE * GRAIN_CAP];
static mut SHAPES: [f32; 2 * SHAPE * GRAIN_CAP] = [0.0; 2 * SHAPE * GRAIN_CAP];

fn state() -> &'static mut Option<State> {
    unsafe { &mut *addr_of_mut!(STATE) }
}

fn set_text(s: &str) {
    let b = s.as_bytes();
    let n = b.len().min(TEXT_CAP);
    unsafe {
        (&mut *addr_of_mut!(TEXT))[..n].copy_from_slice(&b[..n]);
        TEXT_LEN = n;
    }
}

/// The longest file `gr_in_ptr` has room for. A longer one must not be written there.
#[no_mangle]
pub extern "C" fn gr_in_cap() -> u32 {
    IN_CAP as u32
}

#[no_mangle]
pub extern "C" fn gr_in_ptr() -> u32 {
    addr_of_mut!(IN) as u32
}

#[no_mangle]
pub extern "C" fn gr_left_ptr() -> u32 {
    addr_of_mut!(LEFT) as u32
}

#[no_mangle]
pub extern "C" fn gr_right_ptr() -> u32 {
    addr_of_mut!(RIGHT) as u32
}

#[no_mangle]
pub extern "C" fn gr_grains_ptr() -> u32 {
    addr_of_mut!(GRAINS) as u32
}

#[no_mangle]
pub extern "C" fn gr_overview_ptr() -> u32 {
    addr_of_mut!(OVERVIEW) as u32
}

#[no_mangle]
pub extern "C" fn gr_overview(columns: u32, from: f64, to: f64) -> u32 {
    let Some(st) = state().as_ref() else { return 0 };
    let columns = (columns as usize).clamp(1, OVERVIEW_CAP);
    let out = unsafe { &mut *addr_of_mut!(OVERVIEW) };
    let capture = st.engine.capture();
    let clock = capture.clock_hz() as f64;
    let (from, to) = (from.max(0.0) * clock, to.max(0.0) * clock);
    for (i, column) in out.chunks_exact_mut(OVERVIEW_BYTES).take(columns).enumerate() {
        // The middle of the column, so that a note begun inside it shows.
        let cycle = (from + (to - from) * (i as f64 + 0.5) / columns as f64) as u64;
        let r = capture.registers_near(cycle.min(capture.total_cycles() - 1));
        for voice in 0..3 {
            column[voice * 3] = r[voice * 7];
            column[voice * 3 + 1] = r[voice * 7 + 1];
            column[voice * 3 + 2] = r[voice * 7 + 4];
        }
        column[9] = r[0x16];
        column[10] = r[0x17];
        column[11] = r[0x18];
    }
    columns as u32
}

#[no_mangle]
pub extern "C" fn gr_scopes_ptr() -> u32 {
    addr_of_mut!(SCOPES) as u32
}

#[no_mangle]
pub extern "C" fn gr_shapes_ptr() -> u32 {
    addr_of_mut!(SHAPES) as u32
}

#[no_mangle]
pub extern "C" fn gr_peaks_ptr() -> u32 {
    state().as_ref().map_or(0, |st| st.engine.capture().peaks().as_ptr() as u32)
}

#[no_mangle]
pub extern "C" fn gr_peaks() -> u32 {
    state().as_ref().map_or(0, |st| st.engine.capture().peaks().len() as u32)
}

/// How many stretches a capture of so many cycles has its sound kept as.
fn peaks_for(cycles: u64, clock_hz: u32) -> usize {
    (cycles * PEAK_RATE as u64 / clock_hz as u64 / PEAK_SAMPLES).clamp(1, PEAK_CAP) as usize
}

#[no_mangle]
pub extern "C" fn gr_text_ptr() -> u32 {
    addr_of_mut!(TEXT) as u32
}

#[no_mangle]
pub extern "C" fn gr_text_len() -> u32 {
    unsafe { TEXT_LEN as u32 }
}

fn loaded() -> &'static mut Option<Loaded> {
    unsafe { &mut *addr_of_mut!(LOADED) }
}

/// The end of the text after a capture: what was captured.
fn tail(capture: &Capture, rate: u32, stopped: &str) -> String {
    format!("{}\n{}\n{}\n{}\n{}", capture.total_cycles() as f64 / capture.clock_hz() as f64, capture.samples(rate), capture.writes(), capture.checkpoints(), stopped.replace('\n', " "))
}

fn load(bytes: &[u8], subsong: i32, model: u32, rate: u32, clock: u32, chip: u32, seconds: f64, grains: u32) -> Result<(State, String, Loaded), String> {
    let model = match model {
        1 => Some(ChipModel::Mos6581),
        2 => None,
        _ => Some(ChipModel::Mos8580),
    };
    let subsong = (subsong >= 0).then_some(subsong as u32);
    let video = match clock {
        1 => Some(Video::Pal),
        2 => Some(Video::Ntsc),
        _ => None,
    };
    // For what a front end shows about the file, and its checks of the rate.
    let info = TuneStream::with_models(bytes, subsong, model, rate, video)?.info().clone();
    let clock_hz = info.video.clock_hz();
    let seconds = if seconds.is_finite() { seconds.clamp(1.0, SECONDS_MAX) } else { 60.0 };
    let mut tune = tune_writes(bytes, subsong, video, (seconds * clock_hz as f64) as u64)?;
    let chip = chip as usize;
    if chip >= tune.chips.len() {
        return Err(format!("the tune has {} chip(s), not a chip {}", tune.chips.len(), chip + 1));
    }
    if tune.cycles == 0 {
        return Err(tune.stopped.unwrap_or_else(|| "the tune gave nothing to capture".into()));
    }
    let chip_model = if chip == 0 { info.model } else { info.extra_models[chip - 1] };
    let writes = core::mem::take(&mut tune.chips[chip]);
    let capture = Capture::with_peaks(chip_model, clock_hz, false, Some(tune.start_volume), writes, tune.cycles, CHECKPOINTS, peaks_for(tune.cycles, clock_hz));
    let name = match chip_model {
        ChipModel::Mos6581 => "6581",
        ChipModel::Mos8580 => "8580",
    };
    let head = format!("{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}", info.name, info.author, info.released, info.songs, info.subsong, info.host, clock_hz, name, info.sids);
    let text = format!("{head}\n{}", tail(&capture, rate, tune.stopped.as_deref().unwrap_or("")));
    let kept = Loaded { len: bytes.len(), subsong: info.subsong, model: chip_model, rate, grains, seconds, head, song: None };
    Ok((state_of(capture, rate, grains), text, kept))
}

fn state_of(capture: Capture, rate: u32, grains: u32) -> State {
    let engine = Engine::new(capture, rate, (grains as usize).clamp(1, GRAIN_CAP), 1);
    State { engine, path: [OutputPath::c64(rate as f64), OutputPath::c64(rate as f64)] }
}

/// The song of the tune loaded, extracted the first time it is asked for.
fn song(kept: &mut Loaded) -> Result<&Song, String> {
    if kept.song.is_none() {
        let bytes = unsafe { &(&*addr_of_mut!(IN))[..kept.len] };
        kept.song = Some(sid_player::extract::extract_song(bytes, kept.subsong, kept.seconds)?);
    }
    Ok(kept.song.as_ref().unwrap())
}

fn instruments(kept: &mut Loaded) -> Result<(usize, String), String> {
    let song = song(kept)?;
    let mut text = String::new();
    for (i, patch) in song.patches.iter().enumerate() {
        let uses = song.notes.iter().filter(|note| note.patch == Some(i)).count();
        let root = instrument_root(song, i).map_or(String::new(), |midi| midi.to_string());
        text.push_str(&format!("{uses}\t{root}\t{}\n", patch.name.replace(['\n', '\t'], " ")));
    }
    Ok((song.patches.len(), text))
}

/// Where a capture's sound ends: the end of the last stretch of its peaks that is above
/// `QUIET` of its loudest, and a tenth of a second for what dies away. All of it when it
/// has no peaks or no sound.
fn sounding_cycles(capture: &Capture) -> u64 {
    const QUIET: f32 = 0.05;
    let peaks = capture.peaks();
    let top = peaks.iter().map(|p| p[1] - p[0]).fold(0.0, f32::max);
    match peaks.iter().rposition(|p| p[1] - p[0] > top * QUIET) {
        Some(last) if top > 0.0 => (capture.total_cycles() as u128 * (last as u128 + 1) / peaks.len() as u128) as u64 + capture.clock_hz() as u64 / 10,
        _ => capture.total_cycles(),
    }
}

fn load_instrument(kept: &mut Loaded, index: u32, midi: i32, seconds: f64) -> Result<(State, String), String> {
    let (model, rate, grains, head) = (kept.model, kept.rate, kept.grains, kept.head.clone());
    let song = song(kept)?;
    let seconds = if seconds.is_finite() { seconds.clamp(0.5, NOTE_SECONDS_MAX) } else { 4.0 };
    let cycles = (seconds * song.clock_hz as f64) as u64;
    let midi = u8::try_from(midi).ok().filter(|&midi| midi < 128);
    let writes = instrument_writes(song, index as usize, midi, (cycles as f64 * HELD) as u64, cycles)?;
    let clock_hz = song.clock_hz;
    let make = |writes: Vec<_>, cycles: u64| Capture::with_peaks(model, clock_hz, false, Some(INSTRUMENT_VOLUME), writes, cycles, CHECKPOINTS, peaks_for(cycles, clock_hz));
    let mut capture = make(writes.clone(), cycles);
    // Many instruments are over long before the note is let go (a drum, a pluck, a
    // program that ends the note itself), and grains cut from the silence after are
    // silent. The capture ends where the sound does.
    let sounding = sounding_cycles(&capture);
    if sounding < cycles - cycles / 20 {
        let cycles = sounding.max(clock_hz as u64 / 4);
        capture = make(writes.into_iter().filter(|w| w.cycle < cycles).collect(), cycles);
    }
    let text = format!("{head}\n{}", tail(&capture, rate, ""));
    Ok((state_of(capture, rate, grains), text))
}

#[no_mangle]
pub extern "C" fn gr_load(len: u32, subsong: i32, model: u32, sample_rate: u32, clock: u32, chip: u32, seconds: f64, grains: u32) -> u32 {
    *state() = None;
    let bytes = unsafe { &(&*addr_of_mut!(IN))[..(len as usize).min(IN_CAP)] };
    match load(bytes, subsong, model, sample_rate, clock, chip, seconds, grains) {
        Ok((st, text, kept)) => {
            set_text(&text);
            *state() = Some(st);
            *loaded() = Some(kept);
            1
        }
        Err(e) => {
            set_text(&e);
            *loaded() = None;
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn gr_instruments() -> u32 {
    let Some(kept) = loaded().as_mut() else { return 0 };
    match instruments(kept) {
        Ok((count, text)) => {
            set_text(&text);
            count as u32
        }
        Err(e) => {
            set_text(&e);
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn gr_load_instrument(index: u32, midi: i32, seconds: f64) -> u32 {
    let Some(kept) = loaded().as_mut() else { return 0 };
    match load_instrument(kept, index, midi, seconds) {
        Ok((st, text)) => {
            set_text(&text);
            // The tune's capture is let go: one capture at a time.
            *state() = Some(st);
            1
        }
        Err(e) => {
            set_text(&e);
            0
        }
    }
}

#[no_mangle]
pub extern "C" fn gr_set(frozen: u32, scan: f64, length_ms: f64, density: f64, scatter_ms: f64, pitch_cents: f64, detune_cents: f64, cutoff_cents: f64, spread: f64, level: f64, attack: f64, jitter: f64, seek_sound: u32) {
    let Some(st) = state().as_mut() else { return };
    let rate = st.engine.rate() as f64;
    // `as` saturates and takes NaN to zero.
    let samples = |ms: f64| (ms.max(0.0) * rate / 1000.0) as u32;
    let fixed = |x: f64| (x.max(0.0) * ONE as f64) as u32;
    st.engine.set_settings(Settings {
        frozen: frozen != 0,
        scan: fixed(scan),
        length: samples(length_ms).max(1),
        density: fixed(density),
        scatter: samples(scatter_ms),
        pitch_cents: pitch_cents as i32,
        detune_cents: detune_cents.max(0.0) as u32,
        cutoff_cents: cutoff_cents as i32,
        spread: spread as f32,
        attack: attack as f32,
        jitter: jitter as f32,
        seek_sound: seek_sound != 0,
        level: level.max(0.0) as f32,
        // What gr_bus and gr_change set stays.
        ..st.engine.settings()
    });
}

/// The shared filter (`sid_grains::Bus`): `mode` is the chip's mode bits, $10 low
/// pass, $20 band pass, $40 high pass.
#[no_mangle]
pub extern "C" fn gr_bus(on: u32, follow: u32, cutoff: u32, resonance: u32, mode: u32, drive: f64) {
    let Some(st) = state().as_mut() else { return };
    let bus = Bus { on: on != 0, follow: follow != 0, cutoff: cutoff.min(2047) as u16, resonance: resonance.min(15) as u8, mode: (mode & 0x70) as u8, drive: drive as f32 };
    st.engine.set_settings(Settings { bus, ..st.engine.settings() });
}

/// What a grain changes in its chip: how many of the three voices it plays (1 or 2,
/// else all), and its pulse widths moved by `pulse_offset` and by its own draw
/// within `pulse_scatter`, in steps of the 12-bit register; with `hold_pitch` a
/// voice that plays an arpeggio stays on one note of it.
#[no_mangle]
pub extern "C" fn gr_change(voices: u32, pulse_offset: f64, pulse_scatter: f64, hold_pitch: u32) {
    let Some(st) = state().as_mut() else { return };
    st.engine.set_settings(Settings { voices: voices.min(3) as u8, pulse_offset: pulse_offset as i32, pulse_scatter: pulse_scatter.max(0.0) as u32, hold_pitch: hold_pitch != 0, ..st.engine.settings() });
}

#[no_mangle]
pub extern "C" fn gr_seek(seconds: f64) {
    if let Some(st) = state().as_mut() {
        let rate = st.engine.rate() as f64;
        st.engine.seek((seconds.max(0.0) * rate) as u64);
    }
}

#[no_mangle]
pub extern "C" fn gr_cursor() -> f64 {
    state().as_ref().map_or(0.0, |st| st.engine.cursor() as f64 / st.engine.rate() as f64)
}

#[no_mangle]
pub extern "C" fn gr_max_grains(n: u32) {
    if let Some(st) = state().as_mut() {
        st.engine.set_max_grains(n as usize);
    }
}

#[no_mangle]
pub extern "C" fn gr_gated(on: u32) {
    if let Some(st) = state().as_mut() {
        st.engine.set_gated(on != 0);
    }
}

#[no_mangle]
pub extern "C" fn gr_note_on(id: u32, cents: f64, level: f64) {
    if let Some(st) = state().as_mut() {
        st.engine.note_on(id, cents as i32, level as f32);
    }
}

/// A note by its pitch, whatever the tune plays there: `cents` from MIDI note 0
/// (`Engine::note_on_at`). Let go by `gr_note_off`.
#[no_mangle]
pub extern "C" fn gr_note_at(id: u32, cents: f64, level: f64) {
    if let Some(st) = state().as_mut() {
        st.engine.note_on_at(id, cents as i32, level as f32);
    }
}

#[no_mangle]
pub extern "C" fn gr_note_off(id: u32) {
    if let Some(st) = state().as_mut() {
        st.engine.note_off(id);
    }
}

#[no_mangle]
pub extern "C" fn gr_render(n: u32) -> u32 {
    let n = (n as usize).min(OUT_CAP);
    let Some(st) = state().as_mut() else { return 0 };
    let (left, right) = unsafe { (&mut (&mut *addr_of_mut!(LEFT))[..n], &mut (&mut *addr_of_mut!(RIGHT))[..n]) };
    st.engine.process(left, right);
    st.path[0].process_buf(left);
    st.path[1].process_buf(right);
    n as u32
}

#[no_mangle]
pub extern "C" fn gr_grains() -> u32 {
    let Some(st) = state().as_ref() else { return 0 };
    let out = unsafe { &mut *addr_of_mut!(GRAINS) };
    let shapes = unsafe { &mut *addr_of_mut!(SHAPES) };
    let scopes = unsafe { &mut *addr_of_mut!(SCOPES) };
    let mut count = 0;
    for (((g, words), shape), scope) in st.engine.grains().zip(out.chunks_exact_mut(GRAIN_WORDS)).zip(shapes.chunks_exact_mut(2 * SHAPE)).zip(scopes.chunks_exact_mut(SCOPE)) {
        st.engine.scope(g.chip, scope);
        for (pair, to) in st.engine.shape(g.chip).iter().zip(shape.chunks_exact_mut(2)) {
            to.copy_from_slice(pair);
        }
        words[6] = g.serial as u32;
        words[0] = g.start.min(u32::MAX as u64) as u32;
        words[1] = g.age;
        words[2] = g.length;
        words[3] = g.pitch;
        words[4] = (g.pan * 65535.0) as u32;
        words[5] = (g.cutoff * ONE as f64) as u32;
        count += 1;
    }
    count
}

#[no_mangle]
pub extern "C" fn gr_started() -> f64 {
    state().as_ref().map_or(0.0, |st| st.engine.started() as f64)
}

#[no_mangle]
pub extern "C" fn gr_dropped() -> f64 {
    state().as_ref().map_or(0.0, |st| st.engine.dropped() as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tune() -> Vec<u8> {
        std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/tunes/clean_room.sid")).unwrap()
    }

    #[test]
    fn a_tune_is_captured_and_its_grains_are_its_own_sound() {
        let bytes = tune();
        let (mut st, text, _) = load(&bytes, -1, 2, 48_000, 0, 0, 4.0, 4).unwrap();
        let fields: Vec<&str> = text.split('\n').collect();
        assert_eq!(fields.len(), 14, "{text}");
        assert_eq!((fields[6], fields[9], fields[10], fields[13]), ("985248", "4", "192000", ""));
        assert!(fields[11].parse::<usize>().unwrap() > 500 && fields[12] == "800");
        // One long grain from the start, in the middle, at full level: the tune as
        // its player renders the chip, under the window.
        st.engine.set_settings(Settings { frozen: true, length: 48_000, density: ONE / 100, scatter: 0, level: 1.0, ..Settings::default() });
        let (mut left, mut right) = (vec![0.0f32; 48_000], vec![0.0f32; 48_000]);
        st.engine.process(&mut left, &mut right);
        // The player, without its output path: the chip alone.
        let head = sid_player::Tune::header_of(&bytes).unwrap();
        let mut player = sid_player::Tune::load_as(&bytes, head.start_song - 1, head.video).unwrap();
        let mut chip = sid_core::SidRunner::with_clock(st.engine.capture().model(), 48_000, 985_248);
        chip.start_settled(sid_player::PSID_DEFAULT_VOLUME);
        while player.machine_time() < 2 * 985_248 {
            for w in player.play_frame().unwrap() {
                chip.enqueue(w.cycle, w.addr, w.val);
            }
        }
        let mut want = vec![0.0f32; 48_000];
        chip.process(&mut want);
        assert!(want.iter().any(|x| x.abs() > 0.05));
        for k in 0..48_000u32 {
            let x = want[k as usize] * st.engine.window(k, 48_000);
            assert_eq!(left[k as usize].to_bits(), x.to_bits(), "sample {k}");
        }
        assert_eq!(left, right);
    }

    #[test]
    fn an_instrument_of_the_tune_is_a_capture_of_its_own() {
        let bytes = tune();
        unsafe { (&mut *addr_of_mut!(IN))[..bytes.len()].copy_from_slice(&bytes) };
        let (_, _, mut kept) = load(&bytes, -1, 2, 48_000, 0, 0, 20.0, 4).unwrap();
        let (count, list) = instruments(&mut kept).unwrap();
        assert!(count >= 2 && list.lines().count() == count, "{list}");
        assert!(list.lines().all(|line| line.split('\t').count() == 3 && line.split('\t').next().unwrap().parse::<u32>().is_ok()), "{list}");
        let (mut heard, mut shorter) = (0, 0);
        for index in 0..count as u32 {
            let (mut st, text) = load_instrument(&mut kept, index, -1, 2.0).unwrap();
            let fields: Vec<&str> = text.split('\n').collect();
            // As long as it sounds, and no longer than asked.
            let seconds: f64 = fields[9].parse().unwrap();
            assert!(fields.len() == 14 && (0.25..=2.0).contains(&seconds), "{text}");
            shorter += (seconds < 1.9) as u32;
            st.engine.set_settings(Settings { frozen: true, length: 24_000, density: ONE / 100, scatter: 0, level: 1.0, ..Settings::default() });
            st.engine.seek(2_400);
            let (mut left, mut right) = (vec![0.0f32; 24_000], vec![0.0f32; 24_000]);
            st.engine.process(&mut left, &mut right);
            assert!(left.iter().all(|x| x.is_finite()));
            heard += left.iter().any(|x| x.abs() > 0.02) as u32;
        }
        assert!(heard >= 2 && shorter >= 1, "{heard} of {count} instruments heard, {shorter} cut short");
        // What is kept sounds to its end, within the tail left for what dies away.
        let (st, _) = load_instrument(&mut kept, 0, -1, 4.0).unwrap();
        let capture = st.engine.capture();
        assert!(sounding_cycles(capture) + capture.clock_hz() as u64 / 50 >= capture.total_cycles());
        assert!(load_instrument(&mut kept, count as u32, -1, 2.0).is_err());
    }

    #[test]
    fn what_cannot_be_captured_is_an_error() {
        let bytes = tune();
        assert!(load(&bytes, -1, 2, 48_000, 0, 1, 4.0, 4).is_err(), "a second chip of a tune for one");
        assert!(load(&bytes[..40], -1, 2, 48_000, 0, 0, 4.0, 4).is_err());
        assert!(load(&bytes, 99, 2, 48_000, 0, 0, 4.0, 4).is_err());
    }
}
