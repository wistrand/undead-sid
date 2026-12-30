//! Headless fixture renders: WAV-level assertions on the committed .regstream traces
//! (repo convention: audio is verified by sample assertions, never by ear).

use sid_core::trace::{self, RegWrite};
use sid_core::{ChipModel, PAL_FRAME_CYCLES};
use std::path::Path;

const SR: u32 = 48_000;

fn load(name: &str) -> Vec<RegWrite> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures").join(format!("{name}.regstream"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    trace::parse(&text).unwrap()
}

fn render(writes: &[RegWrite], tail_frames: u64) -> Vec<f32> {
    trace::render(ChipModel::Mos8580, writes, trace::trace_cycles(writes, tail_frames), SR)
}

/// Sample index for a frame timestamp.
fn frame_sample(frame: u64) -> usize {
    (frame * PAL_FRAME_CYCLES * SR as u64 / sid_core::PAL_CLOCK_HZ as u64) as usize
}

fn rms(s: &[f32]) -> f64 {
    (s.iter().map(|x| (*x as f64).powi(2)).sum::<f64>() / s.len() as f64).sqrt()
}

/// Zero-crossing pitch estimate (rising crossings per second); saw and square cross
/// upward once per period.
fn est_pitch(s: &[f32]) -> f64 {
    let crossings = s.windows(2).filter(|p| p[0] <= 0.0 && p[1] > 0.0).count();
    crossings as f64 / (s.len() as f64 / SR as f64)
}

fn assert_finite(s: &[f32]) {
    assert!(s.iter().all(|x| x.is_finite()), "non-finite samples");
    let peak = s.iter().fold(0f32, |m, x| m.max(x.abs()));
    assert!(peak <= 1.0, "clipped: peak {peak}");
    assert!(peak > 0.01, "silent render: peak {peak}");
}

#[test]
fn renders_are_deterministic_bit_exact() {
    // The chip is deterministic by design law: same trace, bit-identical samples
    // (scripts/verify-wasm.sh holds the same equality across the native/wasm split).
    let writes = load("scale");
    let a = render(&writes, 40);
    let b = render(&writes, 40);
    assert!(a.iter().zip(&b).all(|(x, y)| x.to_bits() == y.to_bits()));
}

#[test]
fn scale_plays_eight_pitches() {
    let writes = load("scale");
    let samples = render(&writes, 60);
    assert_finite(&samples);
    // PAL-clock pitches for the fixture's frequency-register values.
    let expected = [4455u16, 5001, 5613, 5947, 6675, 7493, 8410, 8910]
        .map(|r| r as f64 * sid_core::PAL_CLOCK_HZ as f64 / (1u32 << 24) as f64);
    for (n, want) in expected.into_iter().enumerate() {
        let fs = n as u64 * 25;
        // Sustain window: past attack+decay, before gate off.
        let win = &samples[frame_sample(fs + 6)..frame_sample(fs + 16)];
        assert!(rms(win) > 0.02, "note {n} inaudible (rms {})", rms(win));
        let got = est_pitch(win);
        assert!(
            (got - want).abs() / want < 0.04,
            "note {n}: pitch {got:.1} Hz, want {want:.1} Hz"
        );
    }
    // Release 6 plus tail: the end must decay to silence.
    let end = &samples[samples.len() - SR as usize / 5..];
    assert!(rms(end) < 1e-3, "tail not silent (rms {})", rms(end));
}

#[test]
fn arpeggio_cycles_the_triad() {
    let writes = load("arpeggio");
    let samples = render(&writes, 40);
    assert_finite(&samples);
    let triad = [4455u16, 5613, 6675]
        .map(|r| r as f64 * sid_core::PAL_CLOCK_HZ as f64 / (1u32 << 24) as f64);
    for step in 1..29u64 {
        let want = triad[(step % 3) as usize];
        // Middle 3 of the step's 5 frames.
        let win = &samples[frame_sample(step * 5 + 1)..frame_sample(step * 5 + 4)];
        let got = est_pitch(win);
        assert!(
            (got - want).abs() / want < 0.08,
            "step {step}: pitch {got:.1} Hz, want {want:.1} Hz"
        );
    }
}

#[test]
fn gate_torture_stays_sane_and_ends_silent() {
    let writes = load("gate-torture");
    let samples = render(&writes, 40);
    assert_finite(&samples);
    // The zero-attack blip is audible then gone: frame 0..2 loud, frame 6..9 quiet
    // (sustain 0, decay 0).
    assert!(rms(&samples[frame_sample(0)..frame_sample(2)]) > 0.01, "blip missing");
    assert!(rms(&samples[frame_sample(6)..frame_sample(9)]) < 5e-3, "blip did not decay");
    // Retrigger segment sustains.
    assert!(rms(&samples[frame_sample(25)..frame_sample(39)]) > 0.02, "retrigger inaudible");
    // Everything gated off with release 0: silent tail.
    let end = &samples[samples.len() - SR as usize / 5..];
    assert!(rms(end) < 1e-3, "tail not silent (rms {})", rms(end));
}

#[test]
fn sync_changes_the_render() {
    let writes = load("sync");
    let samples = render(&writes, 30);
    assert_finite(&samples);
    // Clearing the sync bit (control $23 -> $21 on voice 2) must change the audio.
    let unsynced: Vec<RegWrite> = writes
        .iter()
        .map(|w| {
            let mut w = *w;
            if w.addr == 0x0B && w.val & 0x02 != 0 {
                w.val &= !0x02;
            }
            w
        })
        .collect();
    let free = render(&unsynced, 30);
    assert!(samples.iter().zip(&free).any(|(a, b)| a != b), "sync bit had no effect");
}

#[test]
fn ring_mod_changes_the_render() {
    let writes = load("ring");
    let samples = render(&writes, 40);
    assert_finite(&samples);
    let unrung: Vec<RegWrite> = writes
        .iter()
        .map(|w| {
            let mut w = *w;
            if w.addr == 0x0B && w.val & 0x04 != 0 {
                w.val &= !0x04;
            }
            w
        })
        .collect();
    let plain = render(&unrung, 40);
    assert!(samples.iter().zip(&plain).any(|(a, b)| a != b), "ring bit had no effect");
    // Bell strikes decay: quiet before each next strike (decay 9 = 750 ms fits in 30
    // frames only partially, so just require the level to fall between strike and gap).
    let strike = rms(&samples[frame_sample(1)..frame_sample(8)]);
    let gap = rms(&samples[frame_sample(25)..frame_sample(29)]);
    assert!(gap < strike, "bell did not decay (strike {strike}, gap {gap})");
}

#[test]
fn filter_sweep_moves_spectral_energy() {
    // The filter fixture holds a saw and sweeps the low-pass cutoff up (frames 0..50).
    // Assert the audible consequence: high-band energy grows as the cutoff opens.
    let writes = load("filter");
    let samples = render(&writes, 20);
    assert_finite(&samples);
    let band_hi = |win: &[f32]| {
        // crude high-band probe: energy of the first difference (emphasizes highs)
        let d: f64 = win.windows(2).map(|p| ((p[1] - p[0]) as f64).powi(2)).sum();
        (d / win.len() as f64).sqrt()
    };
    let closed = band_hi(&samples[frame_sample(4)..frame_sample(12)]);
    let open = band_hi(&samples[frame_sample(40)..frame_sample(48)]);
    assert!(open > closed * 2.0, "opening the cutoff must add high-band energy (closed {closed}, open {open})");
    // Unrouting the voice (clear $17 bit 0) must change the render (the filter is live).
    let unrouted: Vec<RegWrite> = writes
        .iter()
        .map(|w| {
            let mut w = *w;
            if w.addr == 0x17 {
                w.val &= !0x01;
            }
            w
        })
        .collect();
    let dry = render(&unrouted, 20);
    assert!(samples.iter().zip(&dry).any(|(a, b)| a != b), "filter routing had no effect");
}

#[test]
fn wav_writer_produces_valid_file() {
    let writes = load("scale");
    let samples = render(&writes, 40);
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("scale.wav");
    trace::write_wav(&path, SR, &samples).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(bytes.len(), 44 + samples.len() * 2);
    assert_eq!(&bytes[0..4], b"RIFF");
    assert_eq!(&bytes[8..12], b"WAVE");
}
