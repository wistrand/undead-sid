//! sidterm: play a .sid file in the terminal, with an oscilloscope (on terminals of 26
//! rows or more) and a scrolling piano roll of the three voices. Full-screen on the alternate screen; the shell's contents come back on exit.
//!
//! Usage: sidterm <tune.sid> [options]
//!   --subsong N         song to play, 0-based (default: the tune's own start song)
//!   --model 6581|8580   chip revision (default 6581)
//!   --clock pal|ntsc    the machine (default: what the file's header names)
//!   --rate HZ           sample rate (default 48000)
//!   --audio CMD         shell command that plays raw mono signed 16-bit little-endian
//!                       PCM from stdin; "{rate}" is replaced by the sample rate
//!
//! Keys: space pause, left/right (or , .) song, c chip, + - volume, q quit.
//! Setting NO_COLOR (or NOCOLOR) to anything non-empty turns colour off; voices are then
//! told apart by position only.
//!
//! No dependencies, so two jobs go to programs the system already has. Audio is piped to
//! the first of aplay, pw-cat, paplay, ffplay that starts (or --audio). The terminal is
//! switched to unbuffered input with stty, and restored with it on exit.

use sid_core::ChipModel;
use sid_player::stream::{Frame, Info, TuneStream};
use sid_player::view;
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::process::{exit, Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const USAGE: &str = "usage: sidterm <tune.sid> [--subsong N] [--model 6581|8580] [--clock pal|ntsc] [--rate HZ] [--audio CMD]";

/// How far ahead of the wall clock audio is generated. Small, so pause and song changes
/// respond at once; the audio program's own buffer absorbs scheduling jitter.
const LEAD: f64 = 0.06;
/// Estimated time from handing samples to the audio program until they are heard. The
/// display runs this far behind the generated audio so the roll matches the sound.
const OUTPUT_DELAY: f64 = 0.14;
/// Seconds of history one braille dot column covers.
const DOT_SECONDS: f64 = 0.04;
/// Pitch range of the roll, as MIDI notes: C1 to C8.
const LOW: f32 = 24.0;
const HIGH: f32 = 108.0;
const VOICE_COLOR: [u8; 3] = [215, 114, 75];
const SAMPLE_COLOR: u8 = 176;
const SCOPE_COLOR: u8 = 141;
/// Text rows of the oscilloscope, and the smallest terminal height that gets one.
const SCOPE_ROWS: usize = 4;
const SCOPE_MIN_ROWS: usize = 26;
/// Samples the oscilloscope shows, and how many it is given to find a trigger point in.
const SCOPE_SHOWN: usize = 1024;
const SCOPE_SAMPLES: usize = 4096;
const SCOPE_GAIN: f32 = 1.6;
/// Output samples kept for the oscilloscope: enough to reach back past OUTPUT_DELAY.
const RING: usize = 1 << 15;

struct Args {
    tune: String,
    subsong: Option<u32>,
    model: ChipModel,
    video: Option<sid_player::Video>,
    rate: u32,
    audio: Option<String>,
}

fn parse_args() -> Result<Args, String> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.iter().any(|a| a == "-h" || a == "--help") {
        println!("{USAGE}");
        exit(0);
    }
    let mut a = Args { tune: String::new(), subsong: None, model: ChipModel::Mos6581, video: None, rate: 48_000, audio: None };
    let mut it = argv.iter();
    while let Some(arg) = it.next() {
        let mut val = |name: &str| it.next().cloned().ok_or_else(|| format!("{name} needs a value"));
        match arg.as_str() {
            "--subsong" => a.subsong = Some(val("--subsong")?.parse().map_err(|e| format!("--subsong: {e}"))?),
            "--rate" => a.rate = val("--rate")?.parse().map_err(|e| format!("--rate: {e}"))?,
            "--audio" => a.audio = Some(val("--audio")?),
            "--model" => {
                a.model = match val("--model")?.as_str() {
                    "6581" => ChipModel::Mos6581,
                    "8580" => ChipModel::Mos8580,
                    other => return Err(format!("unknown --model {other} (6581|8580)")),
                }
            }
            "--clock" => {
                a.video = Some(match val("--clock")?.as_str() {
                    "pal" => sid_player::Video::Pal,
                    "ntsc" => sid_player::Video::Ntsc,
                    other => return Err(format!("unknown --clock {other} (pal|ntsc)")),
                })
            }
            other if other.starts_with("--") => return Err(format!("unknown option {other}")),
            _ if a.tune.is_empty() => a.tune = arg.clone(),
            _ => return Err(USAGE.into()),
        }
    }
    if a.tune.is_empty() {
        return Err(USAGE.into());
    }
    Ok(a)
}

/// Start the program that plays our PCM. Returns it with its stdin.
fn start_audio(rate: u32, custom: &Option<String>) -> Result<(Child, ChildStdin), String> {
    let r = rate.to_string();
    let candidates: Vec<Vec<String>> = match custom {
        Some(cmd) => vec![vec!["sh".into(), "-c".into(), cmd.replace("{rate}", &r)]],
        None => [
            format!("aplay -q -t raw -f S16_LE -c 1 -r {r} --buffer-time=80000 -"),
            format!("pw-cat --playback --format s16 --rate {r} --channels 1 --latency 40ms -"),
            format!("paplay --raw --format=s16le --rate={r} --channels=1 --latency-msec=60"),
            format!("ffplay -loglevel quiet -nodisp -f s16le -ar {r} -ac 1 -i -"),
        ]
        .iter()
        .map(|c| c.split(' ').map(String::from).collect())
        .collect(),
    };
    for c in &candidates {
        let spawned = Command::new(&c[0]).args(&c[1..]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
        if let Ok(mut child) = spawned {
            let stdin = child.stdin.take().expect("piped stdin");
            return Ok((child, stdin));
        }
    }
    Err("no audio program found (tried aplay, pw-cat, paplay, ffplay); pass one with --audio".into())
}

fn stty(args: &[&str]) -> Option<String> {
    // stty acts on its stdin, which must be the terminal.
    let out = Command::new("stty").args(args).stdin(Stdio::inherit()).stderr(Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn term_size() -> (usize, usize) {
    let parse = |s: String| -> Option<(usize, usize)> {
        let mut it = s.split_whitespace().map(|n| n.parse::<usize>());
        let (rows, cols) = (it.next()?.ok()?, it.next()?.ok()?);
        (rows > 0 && cols > 0).then_some((cols, rows))
    };
    stty(&["size"]).and_then(parse).unwrap_or((80, 24))
}

/// The terminal in full-screen, unbuffered mode. Dropping it puts everything back, which
/// also covers an early return and a panic that unwinds.
struct Screen {
    saved: String,
}

impl Screen {
    fn enter() -> Result<Screen, String> {
        let saved = stty(&["-g"]).ok_or("sidterm needs a terminal (stty failed on stdin)")?;
        // Keys arrive one at a time and are not echoed. Signal keys are off too: with
        // no signal handler, Ctrl-C would kill us with the terminal still in this mode,
        // so it arrives as a byte and is handled as quit.
        stty(&["-icanon", "-echo", "-isig", "min", "1", "time", "0"]).ok_or("stty could not set the terminal mode")?;
        // Alternate screen, cursor hidden.
        print!("\x1b[?1049h\x1b[?25l\x1b[2J");
        let _ = std::io::stdout().flush();
        Ok(Screen { saved })
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        print!("\x1b[0m\x1b[?25h\x1b[?1049l");
        let _ = std::io::stdout().flush();
        stty(&[&self.saved]);
    }
}

enum Key {
    Quit,
    Pause,
    Prev,
    Next,
    Chip,
    Louder,
    Quieter,
}

/// Read keys on a thread; the main loop polls the channel.
fn keys() -> Receiver<Key> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin();
        let mut byte = || {
            let mut b = [0u8; 1];
            matches!(stdin.read(&mut b), Ok(1)).then_some(b[0])
        };
        // A byte read while looking for an escape sequence that turned out not to be one.
        let mut pending: Option<u8> = None;
        while let Some(b) = pending.take().or_else(&mut byte) {
            let key = match b {
                b'q' | b'Q' | 0x03 | 0x04 => Some(Key::Quit),
                b' ' => Some(Key::Pause),
                b',' | b'<' => Some(Key::Prev),
                b'.' | b'>' => Some(Key::Next),
                b'c' | b'C' => Some(Key::Chip),
                b'+' | b'=' => Some(Key::Louder),
                b'-' | b'_' => Some(Key::Quieter),
                // Arrow keys: ESC [ C / ESC [ D. A lone Esc must not swallow the keys
                // typed after it, so anything that is not "[" is handled as its own key.
                0x1b => match byte() {
                    Some(b'[') => match byte() {
                        Some(b'C') => Some(Key::Next),
                        Some(b'D') => Some(Key::Prev),
                        _ => None,
                    },
                    other => {
                        pending = other;
                        None
                    }
                },
                _ => None,
            };
            if let Some(k) = key {
                if tx.send(k).is_err() {
                    break;
                }
            }
        }
        let _ = tx.send(Key::Quit); // stdin closed
    });
    rx
}

fn model_name(m: ChipModel) -> &'static str {
    match m {
        ChipModel::Mos6581 => "MOS 6581",
        ChipModel::Mos8580 => "MOS 8580",
    }
}

/// Cut or pad to exactly \`width\` columns (the text here is one column per char).
fn fit(s: &str, width: usize) -> String {
    let mut out: String = s.chars().take(width).collect();
    let n = out.chars().count();
    out.extend(std::iter::repeat(' ').take(width - n));
    out
}

struct View<'a> {
    info: &'a Info,
    model: ChipModel,
    seconds: f64,
    paused: bool,
    volume: f32,
    status: &'a str,
    /// Newest last. Times in seconds of tune time.
    history: &'a VecDeque<(f64, Frame)>,
    /// The triggered window of output to draw; empty when there is none to show.
    scope: &'a [f32],
}

/// Colour output, or none when NO_COLOR (or NOCOLOR) is set to anything non-empty.
#[derive(Clone, Copy)]
struct Paint {
    color: bool,
}

impl Paint {
    fn from_env() -> Paint {
        let set = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
        Paint { color: !(set("NO_COLOR") || set("NOCOLOR")) }
    }

    /// Foreground from the 256-colour palette. Without colour, the greys used for
    /// secondary text become the dim attribute and everything else normal intensity.
    fn fg(&self, n: u8) -> String {
        if self.color {
            format!("\x1b[38;5;{n}m")
        } else if (232..=250).contains(&n) {
            "\x1b[2m".to_string()
        } else {
            "\x1b[22m".to_string()
        }
    }
}

/// The screen as lines, top to bottom, at most `rows` of them. Each is exactly as wide
/// as it needs to be drawn; [present] decides what actually gets written.
fn draw(v: &View, paint: Paint, cols: usize, rows: usize) -> Vec<String> {
    let mut s: Vec<String> = Vec::with_capacity(rows);
    let line = |s: &mut Vec<String>, text: &str| {
        if s.len() < rows {
            s.push(text.to_string());
        }
    };
    let i = v.info;
    line(&mut s, &format!("\x1b[1m{}\x1b[0m", fit(if i.name.is_empty() { "(untitled)" } else { &i.name }, cols)));
    line(&mut s, &format!("{}{}", paint.fg(245), fit(&format!("{}  {}", i.author, i.released), cols)));
    let t = v.seconds.max(0.0) as u64;
    let state = if v.paused { "  paused" } else { "" };
    line(
        &mut s,
        &fit(
            &format!(
                "{} host  {} Hz  {}  {}  song {}/{}  volume {:.0}%  {}:{:02}{}",
                i.host.to_uppercase(),
                i.play_hz,
                i.video.name(),
                model_name(v.model),
                i.subsong + 1,
                i.songs,
                v.volume * 100.0,
                t / 60,
                t % 60,
                state
            ),
            cols,
        ),
    );
    line(&mut s, "");

    const LABEL: usize = 4;
    let roll_cols = cols.saturating_sub(LABEL).max(1);
    let scope_rows = if rows >= SCOPE_MIN_ROWS { SCOPE_ROWS } else { 0 };
    if scope_rows > 0 {
        for text in scope(v.scope, roll_cols, scope_rows) {
            line(&mut s, &format!("{}{}{text}", " ".repeat(LABEL), paint.fg(SCOPE_COLOR)));
        }
        line(&mut s, "");
    }

    // Piano roll in braille: each cell is 2 dots wide and 4 high. Time runs right to
    // left from "now"; pitch runs up.
    // Everything else on the screen takes 12 lines, plus the oscilloscope and its gap.
    let roll_rows = rows.saturating_sub(12 + if scope_rows > 0 { scope_rows + 1 } else { 0 }).max(1);
    let (dots_x, dots_y) = (roll_cols * 2, roll_rows * 4);
    let mut dots = vec![0u8; roll_cols * roll_rows];
    let mut color = vec![0u8; roll_cols * roll_rows];
    // Sample playback per column: the widest volume-register swing seen in it, 0..15.
    let mut samples = vec![0u8; roll_cols];
    // Dot columns are fixed slices of tune time, not offsets from "now". A frame then
    // stays in the same column for as long as it is on screen and the picture only ever
    // shifts by whole dots. Binning by age instead makes every frame hop between
    // neighbouring columns as "now" advances, which shows as shimmer while scrolling.
    //
    // The roll also advances a whole character cell (two dot columns) at a time, and
    // shows only columns whose time slice is over. Advancing by one dot would move every
    // note between the left and right half of its cell, and braille dots are not evenly
    // spaced across cell borders, so shapes would change as they move. A slice still
    // being filled would change shape too.
    let edge = (v.seconds / (2.0 * DOT_SECONDS)).floor() as i64 * 2;
    for (time, frame) in v.history.iter() {
        let regs = &frame.regs;
        let bin = (time / DOT_SECONDS).floor() as i64;
        if bin >= edge {
            continue; // not heard yet, or its cell is still being filled
        }
        let dx = (edge - 1 - bin) as usize;
        if dx >= dots_x {
            continue;
        }
        let x = dots_x - 1 - dx;
        if frame.has_samples() {
            samples[x / 2] = samples[x / 2].max(frame.volume_max - frame.volume_min);
        }
        for vi in 0..3 {
            let voice = view::voice_at(regs, vi, v.info.video.clock_hz());
            let Some(midi) = voice.midi.filter(|_| voice.sounding) else { continue };
            let pos = ((midi - LOW) / (HIGH - LOW)).clamp(0.0, 0.9999);
            let y = dots_y - 1 - (pos * dots_y as f32) as usize;
            let cell = (y / 4) * roll_cols + x / 2;
            // Braille dot numbering: left column bits 0,1,2,6 top to bottom, right 3,4,5,7.
            dots[cell] |= [[0x01, 0x02, 0x04, 0x40], [0x08, 0x10, 0x20, 0x80]][x % 2][y % 4];
            color[cell] = if voice.unpitched() { 240 } else { VOICE_COLOR[vi] };
        }
    }
    let per_octave = dots_y as f32 * 12.0 / (HIGH - LOW);
    for row in 0..roll_rows {
        // Label the row that holds each C, and rule it faintly.
        let octave = (0..8).find(|&o| {
            let y = dots_y as f32 - o as f32 * per_octave - 1.0;
            y >= 0.0 && (y as usize) / 4 == row
        });
        let mut text = match octave {
            Some(o) => format!("{}C{:<3}", paint.fg(245), o + 1),
            None => " ".repeat(LABEL),
        };
        let mut current = 0u8;
        for col in 0..roll_cols {
            let cell = row * roll_cols + col;
            let (want, ch) = match (dots[cell], octave) {
                (0, Some(_)) => (236, '─'),
                (0, None) => (0, ' '),
                (d, _) => (color[cell], char::from_u32(0x2800 + d as u32).unwrap_or(' ')),
            };
            if want != current && ch != ' ' {
                text.push_str(&paint.fg(want));
                current = want;
            }
            text.push(ch);
        }
        line(&mut s, &text);
    }
    // Sample lane: digitized sound is played by rewriting the 4-bit volume register
    // thousands of times a second. Bar height is how far it swung, which traces the
    // sample's envelope.
    let mut lane = format!("{}{:<LABEL$}{}", paint.fg(245), "smp", paint.fg(SAMPLE_COLOR));
    lane.extend(samples.iter().map(|&a| [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'][(a as usize * 8 + 14) / 15]));
    line(&mut s, &lane);
    line(&mut s, "");

    let latest = v.history.iter().rev().find(|(time, _)| *time <= v.seconds).map(|(_, f)| f.regs).unwrap_or([0; 25]);
    for vi in 0..3 {
        let voice = view::voice_at(&latest, vi, v.info.video.clock_hz());
        let note = voice.midi.map(view::note_name).unwrap_or_else(|| "---".into());
        let dim = if voice.sounding { "" } else { "\x1b[2m" };
        // Colour first: without colour it resets intensity, which would undo the dim.
        line(&mut s, &format!("{}{dim}{}", paint.fg(VOICE_COLOR[vi]), fit(&format!("V{}  {:<4} {}", vi + 1, note, voice.waveform()), cols)));
    }
    let f = view::filter(&latest);
    let filter = if f.active() {
        let modes: Vec<&str> = [(f.low, "low-pass"), (f.band, "band-pass"), (f.high, "high-pass")].iter().filter(|m| m.0).map(|m| m.1).collect();
        let routed: Vec<String> = (0..3).filter(|&n| f.routed[n]).map(|n| format!("V{}", n + 1)).collect();
        format!("filter: {} on {}, cutoff {}/2047, resonance {}/15", modes.join(" + "), routed.join(" "), f.cutoff, f.resonance)
    } else {
        "filter: off".to_string()
    };
    line(&mut s, &format!("{}{}", paint.fg(245), fit(&filter, cols)));
    line(&mut s, &format!("{}{}", paint.fg(179), fit(v.status, cols)));
    line(&mut s, &format!("{}{}", paint.fg(240), fit("space pause   \u{2190} \u{2192} song   c chip   + - volume   q quit", cols)));
    s
}

/// Where in `buf` to start drawing `prev.len()` samples so the trace stands still. A SID
/// waveform often crosses zero several times per period, so the first rising crossing
/// keeps jumping between them. Every rising crossing is a candidate, and the one whose
/// following window looks most like `prev`, the trace drawn last time, wins.
fn scope_trigger(buf: &[f32], prev: &[f32]) -> usize {
    // Crossings are found on a short moving average, with hysteresis, so noise and
    // sample playback do not produce a candidate at every other sample.
    const W: usize = 8;
    let n = prev.len();
    if buf.len() < n + W {
        return 0;
    }
    let last = buf.len() - n;
    let peak = buf.iter().fold(0f32, |m, v| m.max(v.abs()));
    let arm = -0.05 * peak * W as f32;
    let mut sum: f32 = buf[..W].iter().sum();
    let (mut best, mut best_cost) = (0usize, f32::MAX);
    let (mut armed, mut candidates) = (false, 0);
    for i in W..last {
        let before = sum;
        sum += buf[i] - buf[i - W];
        armed |= before < arm;
        if armed && before < 0.0 && sum >= 0.0 {
            armed = false;
            let at = i - W / 2;
            let cost: f32 = (0..n).step_by(4).map(|k| (buf[at + k] - prev[k]).abs()).sum();
            if cost < best_cost {
                (best, best_cost) = (at, cost);
            }
            candidates += 1;
            if candidates == 64 {
                break;
            }
        }
    }
    best
}

/// The output waveform in braille, `cols` cells wide and `rows` high.
fn scope(samples: &[f32], cols: usize, rows: usize) -> Vec<String> {
    let (dots_x, dots_y) = (cols * 2, rows * 4);
    let mut dots = vec![0u8; cols * rows];
    let shown = samples.len();
    if shown >= dots_x && dots_x > 0 {
        let start = 0;
        // Typical music sits well inside full scale; a fixed gain uses the height
        // better, and the rare peak beyond it is drawn at the edge.
        let y_of = |v: f32| (((1.0 - (v * SCOPE_GAIN).clamp(-1.0, 1.0)) * 0.5) * (dots_y - 1) as f32).round() as usize;
        let mut last = y_of(samples[start]);
        for x in 0..dots_x {
            // Each dot column covers several samples: draw their whole range, joined to
            // the previous column, so the trace is a connected line.
            let slice = &samples[start + x * shown / dots_x..start + ((x + 1) * shown / dots_x).max(x * shown / dots_x + 1)];
            let (lo, hi) = slice.iter().fold((f32::MAX, f32::MIN), |(lo, hi), &v| (lo.min(v), hi.max(v)));
            let (top, bottom) = (y_of(hi).min(last), y_of(lo).max(last));
            for y in top..=bottom {
                dots[(y / 4) * cols + x / 2] |= [[0x01, 0x02, 0x04, 0x40], [0x08, 0x10, 0x20, 0x80]][x % 2][y % 4];
            }
            last = y_of(slice[slice.len() - 1]);
        }
    }
    dots.chunks(cols).map(|row| row.iter().map(|&d| char::from_u32(0x2800 + d as u32).unwrap_or(' ')).collect()).collect()
}

/// Write only the lines that differ from what is on screen, as one synchronized update.
/// Redrawing everything 25 times a second is what made the display flicker: most lines
/// (header, empty roll rows, legend) do not change from one frame to the next.
fn present(shown: &mut Vec<String>, next: Vec<String>) {
    let mut out = String::new();
    for (row, text) in next.iter().enumerate() {
        if shown.get(row) != Some(text) {
            // Move to the row, write it, reset attributes, clear what is left of it.
            out.push_str(&format!("\x1b[{};1H{text}\x1b[0m\x1b[K", row + 1));
        }
    }
    if next.len() < shown.len() {
        out.push_str(&format!("\x1b[{};1H\x1b[J", next.len() + 1));
    }
    if !out.is_empty() {
        // Mode 2026: the terminal holds the update back and shows it in one go.
        // Terminals without it ignore the sequence.
        let mut stdout = std::io::stdout().lock();
        let _ = stdout.write_all(format!("\x1b[?2026h{out}\x1b[?2026l").as_bytes());
        let _ = stdout.flush();
    }
    *shown = next;
}

/// The message of the last panic, kept by the hook in [main] so it can be shown in the
/// status line or printed after the terminal has been restored.
static PANIC: Mutex<Option<String>> = Mutex::new(None);

fn take_panic() -> String {
    PANIC.lock().ok().and_then(|mut p| p.take()).unwrap_or_else(|| "internal error".into())
}

/// Load a tune. What a tune can do wrong comes back as an error; a panic would be a bug
/// of ours, and is shown in the status line too, the terminal being in full-screen mode.
fn load(bytes: &[u8], song: Option<u32>, model: ChipModel, rate: u32, video: Option<sid_player::Video>) -> Result<TuneStream, String> {
    std::panic::catch_unwind(|| TuneStream::with_video(bytes, song, model, rate, video)).unwrap_or_else(|_| Err(take_panic()))
}

fn run(a: &Args) -> Result<(), String> {
    let bytes = sid_player::read_tune(&a.tune).map_err(|e| format!("read {}: {e}", a.tune))?;
    let mut model = a.model;
    let mut stream = load(&bytes, a.subsong, model, a.rate, a.video)?;
    let (mut child, mut pcm) = start_audio(a.rate, &a.audio)?;
    let screen = Screen::enter();
    let screen = match screen {
        Ok(s) => s,
        Err(e) => {
            let _ = child.kill();
            return Err(e);
        }
    };
    let keys = keys();

    let mut history: VecDeque<(f64, Frame)> = VecDeque::new();
    let mut frames: Vec<Frame> = Vec::new();
    // The most recent output samples, newest last, for the oscilloscope.
    let mut ring: VecDeque<f32> = VecDeque::with_capacity(RING);
    let mut scope_buf: Vec<f32> = Vec::with_capacity(SCOPE_SAMPLES);
    // The trace drawn last time: what the next one is lined up against.
    let mut scope_prev = vec![0f32; SCOPE_SHOWN];
    let mut block = [0f32; 512];
    let mut out = Vec::with_capacity(1024);
    let mut volume = 0.7f32;
    let mut paused = false;
    let mut status = String::new();
    // Wall-clock time spent playing the current song; generation follows it.
    let mut played = 0.0f64;
    let mut last = Instant::now();
    let mut last_draw = Instant::now() - Duration::from_secs(1);
    let mut last_size = Instant::now() - Duration::from_secs(10);
    let (mut cols, mut rows) = (0, 0);
    let mut shown: Vec<String> = Vec::new();
    let paint = Paint::from_env();
    let mut stopped = false;
    let mut result = Ok(());

    'main: loop {
        let now = Instant::now();
        if !paused && !stopped {
            played += (now - last).as_secs_f64();
        }
        last = now;

        let mut reload: Option<u32> = None;
        while let Ok(key) = keys.try_recv() {
            let song = stream.info().subsong;
            match key {
                Key::Quit => break 'main,
                Key::Pause => paused = !paused,
                Key::Prev if song > 0 => reload = Some(song - 1),
                Key::Next if song + 1 < stream.info().songs => reload = Some(song + 1),
                Key::Prev | Key::Next => {}
                Key::Chip => {
                    model = if model == ChipModel::Mos6581 { ChipModel::Mos8580 } else { ChipModel::Mos6581 };
                    reload = Some(song);
                }
                Key::Louder => volume = (volume + 0.05).min(1.0),
                Key::Quieter => volume = (volume - 0.05).max(0.0),
            }
        }
        if let Some(song) = reload {
            match load(&bytes, Some(song), model, a.rate, a.video) {
                Ok(s) => {
                    stream = s;
                    history.clear();
                    ring.clear();
                    played = 0.0;
                    stopped = false;
                    status.clear();
                }
                Err(e) => status = format!("cannot play song {}: {e}", song + 1),
            }
        }

        // After a stall (the process was suspended, the machine slept) the clock is far
        // ahead of the audio. Catching up would mean generating all the missed audio in
        // one go, with the display frozen while the audio program plays it out. Drop the
        // gap and carry on from where the audio is.
        if played - stream.seconds() > 0.5 {
            played = stream.seconds();
        }
        // Generate up to LEAD ahead of the clock.
        while !paused && !stopped && stream.seconds() < played + LEAD {
            frames.clear();
            // As in [load]: a panic is shown, not left on the alternate screen.
            let rendered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| stream.render(&mut block, &mut frames)));
            match rendered {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    status = format!("playback stopped: {e}");
                    stopped = true;
                    break;
                }
                Err(_) => {
                    status = format!("playback stopped: {}", take_panic());
                    stopped = true;
                    break;
                }
            }
            for f in &frames {
                history.push_back((f.cycle as f64 / stream.info().video.clock_hz() as f64, *f));
            }
            out.clear();
            if ring.len() + block.len() > RING {
                ring.drain(..block.len());
            }
            ring.extend(block.iter());
            for s in &block {
                // The resonant filter can exceed full scale; the default volume leaves
                // headroom and the rest is clamped.
                let v = (s * volume * 32767.0).clamp(-32768.0, 32767.0) as i16;
                out.extend_from_slice(&v.to_le_bytes());
            }
            if pcm.write_all(&out).is_err() {
                result = Err("the audio program exited".to_string());
                break 'main;
            }
        }

        // What is being heard now, as opposed to what has been generated.
        let heard = stream.seconds().min(played) - OUTPUT_DELAY;
        while history.len() > 2 && history[1].0 < heard - 60.0 {
            history.pop_front();
        }
        if now - last_size > Duration::from_secs(1) {
            let size = term_size();
            if size != (cols, rows) {
                (cols, rows) = size;
                // The terminal reflowed what was there: start from an empty screen.
                print!("\x1b[2J");
                shown.clear();
            }
            last_size = now;
        }
        if now - last_draw >= Duration::from_millis(40) {
            // The window of output that starts at what is being heard: the ring ends at
            // the last generated sample, which is (generated - heard) seconds later.
            scope_buf.clear();
            let behind = ((stream.seconds() - heard) * a.rate as f64) as usize;
            if !paused && !stopped && behind <= ring.len() && behind >= SCOPE_SAMPLES {
                scope_buf.extend(ring.range(ring.len() - behind..ring.len() - behind + SCOPE_SAMPLES));
                let start = scope_trigger(&scope_buf, &scope_prev);
                scope_buf.drain(..start);
                scope_buf.truncate(SCOPE_SHOWN);
                scope_prev.copy_from_slice(&scope_buf);
            }
            let view = View { info: stream.info(), model, seconds: heard, paused, volume, status: &status, history: &history, scope: &scope_buf };
            present(&mut shown, draw(&view, paint, cols, rows));
            last_draw = now;
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    drop(pcm);
    let _ = child.kill();
    let _ = child.wait();
    drop(screen);
    result
}

fn main() {
    // Keep panic reports off the full-screen display: the hook only records the message.
    // A panic inside the tune host is caught and shown in the status line; any other
    // unwinds through `run`, which restores the terminal, and is printed here.
    std::panic::set_hook(Box::new(|info| {
        let payload = info.payload();
        let text = payload.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| payload.downcast_ref::<String>().cloned());
        let at = info.location().map(|l| format!(" ({}:{})", l.file(), l.line())).unwrap_or_default();
        if let Ok(mut slot) = PANIC.lock() {
            *slot = Some(format!("{}{at}", text.unwrap_or_else(|| "panic".into())));
        }
    }));
    match std::panic::catch_unwind(|| parse_args().and_then(|a| run(&a))) {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            eprintln!("sidterm: {e}");
            exit(1);
        }
        Err(_) => {
            eprintln!("sidterm: internal error: {}", take_panic());
            exit(101);
        }
    }
}
