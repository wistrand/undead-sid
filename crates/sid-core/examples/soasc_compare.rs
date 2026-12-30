//! The SOASC harness (plan-sid-instrument.md phase 2): render a register trace through
//! the chip model + C64 output path and measure its spectral distance to a
//! real-hardware recording of the same tune.
//!
//! Metric: level- and EQ-tolerant band-log spectral distance (the specmetric crate,
//! extracted from this harness; [specmetric::Cfg::soasc] is the calibrated original).
//! Both signals are framed (4096-sample Hann, hop 2048, 44.1 kHz), reduced to 32
//! log-spaced bands (60 Hz - 10 kHz, inside the MP3-reliable range), converted to dB,
//! and per-band TIME-MEANS are subtracted per signal (this cancels global level and any
//! static EQ, including the recording chain). The distance is the RMS dB difference
//! over time x bands after coarse alignment by energy-envelope cross-correlation. Never
//! raw waveform distance (repo rule: recordings include a capture chain and lossy
//! coding).
//!
//! Acceptance scale: our-render-vs-8580 must sit well below the SAME tune's
//! cross-revision distance (6581 recording vs 8580 recording), computed with --cross.
//!
//! Usage:
//!   soasc_compare <trace.regstream> <ref.wav> [--cross OTHER.wav] [--secs N] [--fit]
//!                 [--gainmask] [--debuzz] [--tf] [--hpgain G] [--fcmod K] [--pin-lag N]
//!
//! Beside the distance it prints two things the distance cannot give:
//! - "lag:", where the alignment put the model on the recording, in samples. --pin-lag N
//!   scores the model at lag N as well as at its own ("pinned lag ..." lines): pass the
//!   lag of the build before a chip change and the two distances are of the same stretch
//!   of the recording. The alignment is fitted again on every run, and a change can
//!   move it (a tune that repeats, near-ties a beat apart): then the plain distances of
//!   the two builds are of different music. The cross distance in the pinned ratio is
//!   the one of the run's own stretch.
//! - "waveform(...)": the correlation of the two waveforms (specmetric::wave_match),
//!   which sees the sign of a voice and the phase between two where the distance, a
//!   comparison of power, sees neither. A trend for one tune across two builds; never
//!   compare it across tunes. Taken on the model without the added noise. The second
//!   number, with every window held to one line of lag, is the strict one: every voice
//!   where the recording has it, to the sample. Far under the cross pair's, it says a
//!   voice sits wrong against the others (a sign, a delay).
//!
//! --gainmask  gain-match the audibility mask (specmetric Cfg::mask_gain_matched): the
//!             distance no longer depends on the level difference between model and
//!             recording.
//! --debuzz    notch the machine's frame-rate harmonics (~50.12 Hz and multiples, up to
//!             2 kHz) out of EVERY signal compared -- reference, cross, and model alike,
//!             so nothing is biased. The 6581 capture machine bleeds a constant frame-rate
//!             buzz (~-48 dBFS) that reads as bass on quiet tunes.
//! --crosswin  score the cross-revision pair over the SAME stretch of the reference the
//!             model was scored on. Without it the cross distance runs over the whole
//!             recording (minutes) while the model's runs over --secs: the acceptance
//!             ratio then compares different music (Delta: 5.0 dB whole-tune vs 7.6 dB
//!             over the opening, where the chips differ most).
//! --addnoise  add the RECORDING's own noise floor to the model before scoring. The noise
//!             spectrum is taken from the quietest quarter second of the recording file
//!             (lead-in or tail) and resynthesized at the level the gain match implies.
//!             The 6581 captures idle near -42 dBFS (8580: -56): on a sparse or
//!             dark tune that hiss IS the recording's treble most of the time, and a
//!             noiseless model is scored as "too dull" for lacking it.
//! --noise-from WAV  with --addnoise: where to take the floor from when the reference has
//!             no silence of its own (its quietest quarter second is above -38 dBFS,
//!             i.e. music). Another recording from the same capture chain: the R4
//!             captures idle within a few dB of each other.
//! --tf        transfer-function mode, for tunes that HOLD one filter setting: prints
//!             recording/unfiltered-render and model/unfiltered-render per 1/6-octave
//!             band, and least-squares fits f0, Q, LP-vs-HP tap gain and BP leak to the
//!             recording. The sharp instrument for linear filter properties (it returns
//!             the shipped 8580 set blind on RoboCop 3). Environment: TF_N (frame
//!             length), TF_BANDS=1 (per-band response of each fit), TF_LEVELS=1 (also
//!             fit the quieter and louder half of each setting's frames).
//! --hpgain, --fcmod, --lpleak, --qmax, --knots, --a2  override one FilterParams field
//!             for a sweep.
//!
//! Refs are ffmpeg-decoded SOASC MP3s (16-bit PCM WAV, 44.1 kHz, mono); see
//! scripts/soasc-harness.sh. --fit grid-searches the 8580 filter parameter set and
//! reports the best; fitted values graduate into FilterParams::mos8580.

use sid_core::analog::OutputPath;
use sid_core::filter::FilterParams;
use sid_core::runner::SidRunner;
use sid_core::trace::{self, RegWrite, PAL_FRAME_CYCLES};
use sid_core::{ChipModel, PAL_CLOCK_HZ};
use specmetric::Cfg;

const RATE: u32 = 44_100;
const PAL_FRAME_HZ: f64 = PAL_CLOCK_HZ as f64 / PAL_FRAME_CYCLES as f64;
/// Same-music threshold for the overlap-Pearson envelope correlation. Calibrated
/// against this corpus: true pairs (model vs recording of the same subsong, and the
/// two revisions' recordings of one tune) score clearly above; known mispairs (wrong
/// subsong) clearly below. Recalibrate if the envelope hop/shape changes.
const MUSIC_MATCH_R: f64 = 0.45;
/// Band-group balance deltas beyond this are flagged: recording-chain EQ is mild, so a
/// larger static shift is a model error (e.g. a voice level), not chain color.
const BALANCE_FLAG_DB: f64 = 6.0;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: soasc_compare <trace.regstream> <ref.wav> [--cross OTHER.wav] [--secs N] [--fit]");
        std::process::exit(2);
    }
    let mut cross: Option<String> = None;
    let mut secs = 30.0f64;
    let mut fit = false;
    let mut bands = false;
    let mut map = false;
    let mut leak: Option<f64> = None;
    let mut a2: Option<f64> = None;
    let mut qmax: Option<f64> = None;
    let mut lpleak: Option<f64> = None;
    let mut hpgain: Option<f64> = None;
    let mut fcmod: Option<f64> = None;
    let mut gainmask = false;
    let mut debuzz_on = false;
    let mut crosswin = false;
    let mut addnoise = false;
    let mut noise_from: Option<String> = None;
    let mut tf = false;
    let mut params_override: Option<(f64, f64, f64)> = None;
    let mut curve_override: Option<[f32; sid_core::filter::CUTOFF_KNOTS]> = None;
    let mut envphase: Option<u16> = None;
    let mut pin_lag: Option<i64> = None;
    let mut model = ChipModel::Mos8580;
    let mut i = 3;
    while i < args.len() {
        match args[i].as_str() {
            "--cross" => {
                cross = Some(args[i + 1].clone());
                i += 2;
            }
            "--secs" => {
                secs = args[i + 1].parse().unwrap();
                i += 2;
            }
            "--fit" => {
                fit = true;
                i += 1;
            }
            "--bands" => {
                bands = true;
                i += 1;
            }
            "--map" => {
                map = true;
                i += 1;
            }
            "--leak" => {
                leak = Some(args[i + 1].parse().unwrap());
                i += 2;
            }
            "--gainmask" => {
                gainmask = true;
                i += 1;
            }
            "--debuzz" => {
                debuzz_on = true;
                i += 1;
            }
            "--addnoise" => {
                addnoise = true;
                i += 1;
            }
            "--noise-from" => {
                noise_from = Some(args[i + 1].clone());
                i += 2;
            }
            "--crosswin" => {
                crosswin = true;
                i += 1;
            }
            "--tf" => {
                tf = true;
                i += 1;
            }
            "--a2" => {
                // input-stage distortion override (FilterParams::input_a2), for sweeps
                a2 = Some(args[i + 1].parse().unwrap());
                i += 2;
            }
            "--envphase" => {
                envphase = Some(args[i + 1].parse().unwrap());
                i += 2;
            }
            "--pin-lag" => {
                // samples the recording starts after the model, as a "lag:" line gives it
                pin_lag = Some(args[i + 1].parse().expect("--pin-lag takes a whole number of samples"));
                i += 2;
            }
            "--params" => {
                // base,step,qmax override for one-off experiments (the fit grid is the
                // systematic path; this is for hypothesis pokes).
                let v: Vec<f64> = args[i + 1].split(',').map(|s| s.parse().unwrap()).collect();
                params_override = Some((v[0], v[1], v[2]));
                i += 2;
            }
            "--knots" => {
                // k0,...,k16: explicit cutoff knots in Hz (fc 0, 128, ..., 2047), as
                // measured point by point with --tf.
                let v: Vec<f32> = args[i + 1].split(',').map(|s| s.parse().unwrap()).collect();
                curve_override = Some(v.as_slice().try_into().expect("--knots takes exactly 17 values"));
                i += 2;
            }
            "--lpleak" => {
                lpleak = Some(args[i + 1].parse().unwrap());
                i += 2;
            }
            "--fcmod" => {
                // signal-dependent cutoff override (FilterParams::fc_mod), for sweeps
                fcmod = Some(args[i + 1].parse().unwrap());
                i += 2;
            }
            "--hpgain" => {
                hpgain = Some(args[i + 1].parse().unwrap());
                i += 2;
            }
            "--qmax" => {
                qmax = Some(args[i + 1].parse().unwrap());
                i += 2;
            }
            "--curve" => {
                // fmin,fmax,gamma: sample a power-law cutoff S-curve into the model's
                // cutoff_knots and render with it (the 6581 fit path). The sampling uses
                // powf HERE (harness side, off the runtime path); the resulting knots are
                // pure data the deterministic runtime interpolates. Scan fmin/fmax/gamma,
                // then bake the winning knots into FilterParams::mos6581.
                let v: Vec<f64> = args[i + 1].split(',').map(|s| s.parse().unwrap()).collect();
                curve_override = Some(power_curve_knots(v[0], v[1], v[2]));
                i += 2;
            }
            "--model" => {
                model = match args[i + 1].as_str() {
                    "6581" => ChipModel::Mos6581,
                    "8580" => ChipModel::Mos8580,
                    other => panic!("unknown model {other}"),
                };
                i += 2;
            }
            other => panic!("unknown arg {other}"),
        }
    }

    let m = Cfg { mask_gain_matched: gainmask, ..Cfg::soasc() };
    let writes = trace::parse(&std::fs::read_to_string(&args[1]).expect("read trace")).expect("parse trace");
    let mut reference = read_wav_mono(&args[2]);
    // Only the window the comparison can reach matters (secs + the alignment search).
    let reach = ((secs + m.max_lag_secs + 5.0) * RATE as f64) as usize;
    let noise = if addnoise {
        // The floor belongs to the capture chain, not the tune: of the reference's own
        // quietest window and the borrowed one, take the QUIETER. A tune's "silence" is
        // often a release tail (RoboCop 3 on the 8580 read -48 dBFS against the chain's
        // -56, and scored 1.9 dB worse for the surplus noise).
        let own = noise_spectrum(&reference);
        let other = noise_from.as_ref().map(|path| (noise_spectrum(&read_wav_mono(path)), path));
        match other {
            Some((o, path)) if o.1 < own.1 => {
                eprintln!("addnoise: floor taken from {path}");
                (o.1 <= NOISE_MAX_DB).then_some(o.0)
            }
            _ => (own.1 <= NOISE_MAX_DB).then_some(own.0),
        }
    } else {
        None
    };
    if addnoise && noise.is_none() {
        eprintln!("addnoise: NO usable silence (quietest window is music); scoring without noise. Pass --noise-from.");
    }
    if debuzz_on {
        reference.truncate(reach);
        debuzz("reference", &mut reference, None);
    }

    if fit {
        run_fit(&m, &writes, &reference, secs, model);
        return;
    }

    let mut params = match model {
        ChipModel::Mos6581 => FilterParams::mos6581(),
        ChipModel::Mos8580 => FilterParams::mos8580(),
    };
    if let Some(l) = leak {
        params.notch_leak = l;
    }
    if let Some(q) = qmax {
        params.q_max = q;
    }
    if let Some(k) = fcmod {
        params.fc_mod = k;
    }
    if let Some(g) = hpgain {
        params.hp_gain = g;
    }
    if let Some(l) = lpleak {
        params.lp_leak = l;
    }
    if let Some(a) = a2 {
        params.input_a2 = a;
    }
    if let Some((b, s, q)) = params_override {
        params.base_hz = b;
        params.step_hz = s;
        params.q_max = q;
    }
    if let Some(knots) = curve_override {
        params.cutoff_knots = knots;
        eprintln!("cutoff_knots: [{}]", knots.iter().map(|k| format!("{k:.1}")).collect::<Vec<_>>().join(", "));
    }
    if tf {
        run_tf(&m, &writes, &reference, secs, model, params.clone(), debuzz_on);
        return;
    }
    let mut ours = render(&writes, secs, model, params, envphase.unwrap_or(0));
    if debuzz_on {
        debuzz("model", &mut ours, Some(PAL_FRAME_HZ));
    }
    // The waveform comparison reads the model as rendered: noise added below is not the
    // recording's noise sample for sample, and would only lower every correlation.
    let clean = noise.is_some().then(|| ours.clone());
    if let Some(psd) = &noise {
        // Level: the recording's noise, brought to model units by the music's gain match.
        let (a0, b0, len, _r) = m.align(&ours, &reference);
        let rms = |x: &[f32]| (x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / x.len().max(1) as f64).sqrt();
        let gain = rms(&reference[b0..b0 + len]) / rms(&ours[a0..a0 + len]).max(1e-12);
        let n = synth_noise(psd, ours.len());
        eprintln!("addnoise: broadband floor {:.1} dBFS (lines removed), model-to-recording gain {:+.1} dB", 20.0 * rms(&n).max(1e-12).log10(), 20.0 * gain.log10());
        for (o, v) in ours.iter_mut().zip(&n) {
            *o += (*v as f64 / gain) as f32;
        }
    }
    // The four-detector battery (each catches a failure class the others are blind to):
    // 1. MUSIC: overlap-Pearson envelope correlation -- are these the same piece at all?
    //    (Threshold calibrated against true pairs vs known mispairs; wrong subsong
    //    mappings burned two rounds before this existed.)
    // 2. BALANCE: band-group level deltas with global gain removed -- the "right notes,
    //    wrong instrument" class the mean-removed metric deliberately ignores (found by
    //    ear on Wizball: the model's mids sat 4x under the recording, metric silent).
    // 3. EVOLUTION: the original EQ/level-tolerant band-log distance -- fine spectral
    //    motion, judged against the cross-revision scale.
    let (a0, b0, len, r, d) = m.align_fine(&ours, &reference);
    let skip = (m.rate as usize).min(len / 4);
    if r.is_nan() || d.is_nan() || len <= skip + 2 * m.win {
        eprintln!("verdict: reference too short after alignment; no measurement");
        return;
    }
    let (sa, sb) = (&ours[a0 + skip..a0 + len], &reference[b0 + skip..b0 + len]);
    let deltas = m.balance_deltas(sa, sb);
    let flags: Vec<String> = deltas.iter().filter(|(d, _)| d.abs() > BALANCE_FLAG_DB).map(|(d, n)| format!("{n} {d:+.1} dB")).collect();
    // 4. ACTIVITY: non-silent frame fraction over the aligned overlap. A model that
    //    dies mid-tune (or plays through the reference's silence) can still win the
    //    envelope correlation when a loud opening dominates -- a mistimed Wizball
    //    render that went silent after 5 s scored r 0.99 against a jingle recording.
    let (act_a, act_b) = (m.activity(sa), m.activity(sb));
    let act_bad = (act_a - act_b).abs() > 0.25;
    // Combined verdict: rhythm alone is fooled by related pieces sharing a groove
    // (Wizball's subsongs share themes: a mispair scored r 0.76), and balance alone is
    // fooled by nothing so far -- a >15 dB group delta means mispair or catastrophe
    // either way.
    let gross = deltas.iter().any(|(d, _)| d.abs() > 15.0);
    let verdict = if r >= MUSIC_MATCH_R && !gross && !act_bad {
        "MATCH"
    } else if r >= MUSIC_MATCH_R && act_bad {
        "SUSPECT ACTIVITY -- rhythm correlates but one side is silent where the other plays (model died mid-tune, or wrong-length pairing)"
    } else if r >= MUSIC_MATCH_R {
        "SUSPECT PAIRING -- rhythm matches but the spectra are incompatible (a related piece, or a catastrophic model error)"
    } else {
        "MISMATCH -- not the same piece; nothing below is meaningful"
    };
    println!("music: {verdict} (envelope Pearson r {r:.3}, threshold {MUSIC_MATCH_R}; active {:.0}%/{:.0}%)", act_a * 100.0, act_b * 100.0);
    println!(
        "balance (model - ref, gain-normalized): bass {:+.1} dB, mid {:+.1} dB, treble {:+.1} dB{}",
        deltas[0].0,
        deltas[1].0,
        deltas[2].0,
        if flags.is_empty() { "   [ok]".to_string() } else { format!("   [FLAG: {}]", flags.join(", ")) }
    );
    println!("distance(model, ref) = {d:.3} dB   [{}s, {} bands, per-band mean removed]", secs, m.bands);
    let lag = b0 as i64 - a0 as i64;
    println!("lag: {lag:+} samples ({:+.3} s)", lag as f64 / RATE as f64);
    let wave_src: &[f32] = clean.as_deref().unwrap_or(&ours);
    let wave = |a: &[f32], b: &[f32]| match specmetric::wave_match(a, b, RATE) {
        Some(w) => format!(
            "r {:.3} ({:.3} held to one line)   [{:.0}-{:.0} Hz, {} windows of {:.2} s, {} at {} or more; {:+.1} ms, clock {:+.0} ppm]",
            w.r,
            w.r_line,
            specmetric::WAVE_LO_HZ,
            specmetric::WAVE_HI_HZ,
            w.windows,
            specmetric::WAVE_WIN as f64 / RATE as f64,
            w.good,
            specmetric::WAVE_GOOD_R,
            w.lag * 1000.0 / RATE as f64,
            w.drift_ppm
        ),
        None => "no measurement (too short, or silent)".to_string(),
    };
    println!("waveform(model, ref) = {}", wave(&wave_src[a0 + skip..a0 + len], sb));
    let cross_wav = cross.map(|p| {
        let mut w = read_wav_mono(&p);
        if debuzz_on {
            w.truncate(reach);
            debuzz("cross", &mut w, None);
        }
        w
    });
    // The reference stretch the model was scored on, with the settle skip it used.
    let ref_win = if crosswin { &reference[b0..b0 + len] } else { &reference[..] };
    let cross_wav = cross_wav.map(|mut w| {
        if crosswin {
            // Enough of the other recording to cover that stretch at any searched lag.
            w.truncate(b0 + len + (m.max_lag_secs * RATE as f64) as usize);
        }
        w
    });
    let mut cross_d = None;
    if let Some(other) = &cross_wav {
        let (ca, cb, clen, _r, dx) = m.align_fine(other, ref_win);
        if dx.is_nan() {
            eprintln!("cross: only {:.2} s of overlap after alignment; reference too short for the metric", clen as f64 / RATE as f64);
        }
        println!("distance(cross-rev, ref) = {dx:.3} dB   <- the same-tune 6581-vs-8580 scale");
        println!("ratio model/cross = {:.3}   (acceptance: well below 1.0)", d / dx);
        if !dx.is_nan() {
            // How alike the two real chips' waveforms are: what the model's line can be
            // read against, as the cross distance is for the model's distance.
            let cskip = (m.rate as usize).min(clen / 4);
            println!("waveform(cross-rev, ref) = {}", wave(&other[ca + cskip..ca + clen], &ref_win[cb + cskip..cb + clen]));
        }
        cross_d = Some(dx);
    }
    if let Some(pin) = pin_lag {
        match m.distance_at(&ours, &reference, pin) {
            Some((pa, pb, plen, pd)) => {
                let pskip = (m.rate as usize).min(plen / 4);
                println!("pinned lag {pin:+} samples: distance(model, ref) = {pd:.3} dB");
                if let Some(dx) = cross_d {
                    println!("pinned lag {pin:+} samples: ratio model/cross = {:.3}", pd / dx);
                }
                println!("pinned lag {pin:+} samples: waveform(model, ref) = {}", wave(&wave_src[pa + pskip..pa + plen], &reference[pb + pskip..pb + plen]));
            }
            None => println!("pinned lag {pin:+} samples: too little overlap to score"),
        }
    }
    if map {
        m.print_map("model vs ref", sa, sb);
        if let Some(other) = &cross_wav {
            let (ca, cb, clen, _r, _d) = m.align_fine(other, ref_win);
            let cskip = (m.rate as usize).min(clen / 4);
            m.print_map("cross-rev vs ref (the chip-lottery scale)", &other[ca + cskip..ca + clen], &ref_win[cb + cskip..cb + clen]);
        }
    }
    if bands {
        // Where does the error live: per-band distance for the model (and the
        // cross-revision pair as the per-band scale, when given).
        let bm = m.aligned_band_distances(&ours, &reference);
        let bx = cross_wav.as_ref().map(|o| m.aligned_band_distances(o, ref_win));
        println!("{:>9} {:>9} {:>9}  ratio", "band Hz", "model dB", "cross dB");
        for k in 0..m.bands {
            let f = m.band_hz(k);
            let bmk = bm[k];
            match &bx {
                Some(x) => println!("{f:>9.0} {bmk:>9.3} {:>9.3}  {:.2}", x[k], bmk / x[k].max(1e-9)),
                None => println!("{f:>9.0} {bmk:>9.3} {:>9}  -", ""),
            }
        }
    }
}

/// Remove the machine's frame-rate harmonics from `x` in place. The fundamental is
/// `known_hz` (our renders: the exact PAL rate) or detected (recordings: ~50.120 Hz,
/// the capture clock runs 0.01% slow).
/// Every harmonic up to 2 kHz is zeroed in a +-0.35 Hz window (widening slightly with
/// harmonic number): about 28 Hz of spectrum in total.
fn debuzz(name: &str, x: &mut [f32], known_hz: Option<f64>) {
    let n = x.len().next_power_of_two();
    let mut re = vec![0.0f64; n];
    let mut im = vec![0.0f64; n];
    for (i, &v) in x.iter().enumerate() {
        re[i] = v as f64;
    }
    specmetric::fft(&mut re, &mut im);
    let bin_hz = RATE as f64 / n as f64;
    let mag = |re: &[f64], im: &[f64], hz: f64| {
        let c = (hz / bin_hz).round() as usize;
        (c.saturating_sub(1)..=c + 1).map(|i| re[i] * re[i] + im[i] * im[i]).fold(0.0f64, f64::max)
    };
    // Our own renders are frame-locked to the exact PAL rate. Recordings sit a little
    // lower (capture clock): search a NARROW window around the measured 50.120 Hz, and
    // if the comb has no interior maximum there the music is steering it (Delta's bass
    // won a wide search at 50.04 Hz; Hawkeye and Delta pinned the edges of a 50.09-50.14
    // one), so fall back to the measured value.
    let f0 = match known_hz {
        Some(hz) => hz,
        None => {
            let (lo, hi, step, fallback) = (50.108f64, 50.132f64, 0.001f64, 50.120f64);
            let mut best = (0.0f64, fallback);
            let mut f0 = lo;
            while f0 <= hi {
                let score: f64 = (1..=12).map(|h| mag(&re, &im, f0 * h as f64).sqrt()).sum();
                if score > best.0 {
                    best = (score, f0);
                }
                f0 += step;
            }
            if best.1 < lo + 2.0 * step || best.1 > hi - 2.0 * step {
                fallback
            } else {
                best.1
            }
        }
    };
    let total: f64 = (1..n / 2).map(|i| re[i] * re[i] + im[i] * im[i]).sum();
    let mut removed = 0.0;
    let mut h = 1usize;
    while f0 * (h as f64) < 2000.0 {
        let (c, half) = (f0 * h as f64, 0.35 + 0.004 * h as f64);
        let (lo, hi) = (((c - half) / bin_hz).ceil() as usize, ((c + half) / bin_hz).floor() as usize);
        for i in lo..=hi {
            removed += re[i] * re[i] + im[i] * im[i];
            for j in [i, n - i] {
                re[j] = 0.0;
                im[j] = 0.0;
            }
        }
        h += 1;
    }
    // Inverse FFT via conjugation.
    for v in im.iter_mut() {
        *v = -*v;
    }
    specmetric::fft(&mut re, &mut im);
    for (i, v) in x.iter_mut().enumerate() {
        *v = (re[i] / n as f64) as f32;
    }
    eprintln!("debuzz {name}: frame rate {f0:.3} Hz, removed {:.1} dB re total", 10.0 * (removed / total.max(1e-30)).max(1e-30).log10());
}

const NOISE_N: usize = 4096;
/// A quietest-window level above this is music, not a noise floor.
const NOISE_MAX_DB: f64 = -38.0;

/// Power spectrum (Hann periodogram, NOISE_N bins) of the quietest quarter second of a
/// recording: its noise floor. Median-smoothed across +-6 bins so narrow lines (the
/// frame-rate buzz, a held note's tail) do not pass for noise.
fn noise_spectrum(x: &[f32]) -> (Vec<f64>, f64) {
    let (win, hop) = (RATE as usize / 4, RATE as usize / 20);
    let mut pre = vec![0.0f64; x.len() + 1];
    for (i, v) in x.iter().enumerate() {
        pre[i + 1] = pre[i] + (*v as f64).powi(2);
    }
    // Digital silence (an encoder's padding) is not the capture's noise: skip it.
    let (mut best, mut at) = (f64::MAX, 0);
    let mut i = 0;
    while i + win <= x.len() {
        let e = (pre[i + win] - pre[i]) / win as f64;
        if e > 1e-10 && e < best {
            (best, at) = (e, i);
        }
        i += hop;
    }
    eprintln!("noise floor: quietest 250 ms at {:.1} s, {:.1} dBFS", at as f64 / RATE as f64, 10.0 * best.log10());
    let window: Vec<f64> = (0..NOISE_N).map(|i| 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / NOISE_N as f64).cos()).collect();
    let mut psd = vec![0.0f64; NOISE_N / 2 + 1];
    let (mut re, mut im) = (vec![0.0f64; NOISE_N], vec![0.0f64; NOISE_N]);
    let (mut start, mut frames) = (at, 0);
    while start + NOISE_N <= at + win {
        for i in 0..NOISE_N {
            re[i] = x[start + i] as f64 * window[i];
            im[i] = 0.0;
        }
        specmetric::fft(&mut re, &mut im);
        for (k, p) in psd.iter_mut().enumerate() {
            *p += re[k] * re[k] + im[k] * im[k];
        }
        frames += 1;
        start += NOISE_N / 4;
    }
    let raw: Vec<f64> = psd.iter().map(|p| p / frames.max(1) as f64).collect();
    // The median of a few-frame periodogram sits ~0.5 dB under its mean (0.89).
    let smooth = (0..raw.len())
        .map(|k| {
            let mut v: Vec<f64> = raw[k.saturating_sub(6)..(k + 7).min(raw.len())].to_vec();
            v.sort_by(|a, b| a.partial_cmp(b).unwrap());
            v[v.len() / 2] / 0.89
        })
        .collect();
    (smooth, 10.0 * best.log10())
}

/// Stationary noise with the given power spectrum: white noise shaped block by block
/// (Hann, half overlap). Deterministic (fixed-seed LCG), so repeated runs score alike.
fn synth_noise(psd: &[f64], len: usize) -> Vec<f32> {
    let window: Vec<f64> = (0..NOISE_N).map(|i| 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / NOISE_N as f64).cos()).collect();
    let wsum: f64 = window.iter().map(|w| w * w).sum();
    // Unit-variance white input; overlap-adding Hann-windowed blocks at half overlap
    // leaves 0.75 of the power on average.
    let shape: Vec<f64> = psd.iter().map(|p| (p / wsum / 0.75).sqrt()).collect();
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut white = || {
        // Sum of four uniforms: close enough to Gaussian, variance 4/12, scaled to 1.
        let mut s = 0.0;
        for _ in 0..4 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            s += (seed >> 11) as f64 / (1u64 << 53) as f64 - 0.5;
        }
        s * 3f64.sqrt()
    };
    let mut out = vec![0.0f64; len + NOISE_N];
    let (mut re, mut im) = (vec![0.0f64; NOISE_N], vec![0.0f64; NOISE_N]);
    let mut start = 0;
    while start < len {
        for i in 0..NOISE_N {
            re[i] = white() * window[i];
            im[i] = 0.0;
        }
        specmetric::fft(&mut re, &mut im);
        for k in 0..NOISE_N {
            let g = shape[k.min(NOISE_N - k)];
            re[k] *= g;
            im[k] *= -g; // conjugate: the forward FFT then inverts
        }
        specmetric::fft(&mut re, &mut im);
        for i in 0..NOISE_N {
            out[start + i] += re[i] / NOISE_N as f64;
        }
        start += NOISE_N / 2;
    }
    out[..len].iter().map(|v| *v as f32).collect()
}

/// State-variable filter power gain for any tap sum: LP = 1/D, BP = jW/D,
/// HP = -W^2/D with D = 1 - W^2 + jW/Q, so |H|^2 = |gl - gh*W^2 + j*gb*W|^2 / |D|^2. The
/// sign of the BP tap does not change the magnitude of any sum. `floor` is a
/// power-summed feedthrough (what a tap that should reach zero bottoms out at).
fn tf_power(hz: f64, f0: f64, q: f64, g: [f64; 3], floor: f64) -> f64 {
    let w = hz / f0;
    let num = (g[0] - g[2] * w * w).powi(2) + (g[1] * w).powi(2);
    let den = (1.0 - w * w).powi(2) + (w / q).powi(2);
    num / den + floor * floor
}

/// Frame length for --tf: 4096 (93 ms) resolves the low bands; a tune that sweeps the
/// cutoff every frame or two needs TF_N=1024 (23 ms) to find any frame inside one
/// setting, at the cost of everything below ~150 Hz.
fn tf_n() -> usize {
    std::env::var("TF_N").ok().and_then(|v| v.parse().ok()).unwrap_or(4096)
}

/// Band powers of every half-overlapped TF_N frame: quarter-octave bands, 60 Hz-12 kHz.
fn tf_frames(x: &[f32]) -> (Vec<f64>, Vec<Vec<f64>>) {
    #[allow(non_snake_case)]
    let TF_N = tf_n();
    let window: Vec<f64> = (0..TF_N).map(|i| 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / TF_N as f64).cos()).collect();
    let edges: Vec<f64> = (0..=31).map(|k| 60.0 * 2f64.powf(k as f64 / 4.0)).collect();
    let bin_hz = RATE as f64 / TF_N as f64;
    let (mut re, mut im) = (vec![0.0f64; TF_N], vec![0.0f64; TF_N]);
    let mut frames = Vec::new();
    let mut start = 0;
    while start + TF_N <= x.len() {
        for i in 0..TF_N {
            re[i] = x[start + i] as f64 * window[i];
            im[i] = 0.0;
        }
        specmetric::fft(&mut re, &mut im);
        frames.push(
            edges.windows(2).map(|e| ((e[0] / bin_hz).ceil() as usize..(e[1] / bin_hz).ceil() as usize).map(|i| re[i] * re[i] + im[i] * im[i]).sum::<f64>()).collect(),
        );
        start += TF_N / 2;
    }
    (edges.windows(2).map(|e| (e[0] * e[1]).sqrt()).collect(), frames)
}

/// Transfer-function mode: measure the filter the RECORDING applied, per held setting.
///
/// The output is `direct + H * routed`. Both stems come from our own render (the
/// oscillators and envelopes are the validated part): `direct` with the mode bits
/// zeroed, `routed` as the all-bypassed render minus that. For every stretch where the
/// tune holds one (cutoff bucket, resonance, routing, mode), the recording's long-term
/// band power is fitted as `gain * (P_direct + |H|^2 * P_routed)` over the SVF family
/// in [tf_power]. Sweeping tunes therefore yield one cutoff per register bucket they
/// dwell on, and partially routed tunes are handled (stems assumed uncorrelated).
fn run_tf(m: &Cfg, writes: &[RegWrite], reference: &[f32], secs: f64, model: ChipModel, params: FilterParams, debuzz_on: bool) {
    let bypass: Vec<RegWrite> = writes.iter().map(|w| if w.addr == 0x17 { RegWrite { val: w.val & 0xF0, ..*w } } else { *w }).collect();
    let direct: Vec<RegWrite> = writes.iter().map(|w| if w.addr == 0x18 { RegWrite { val: w.val & 0x8F, ..*w } } else { *w }).collect();
    let mut ours = render(writes, secs, model, params.clone(), 0);
    let mut unf = render(&bypass, secs, model, params.clone(), 0);
    let mut dir = render(&direct, secs, model, params, 0);
    if debuzz_on {
        debuzz("model", &mut ours, Some(PAL_FRAME_HZ));
        debuzz("unfiltered", &mut unf, Some(PAL_FRAME_HZ));
        debuzz("direct", &mut dir, Some(PAL_FRAME_HZ));
    }
    #[allow(non_snake_case)]
    let TF_N = tf_n();
    let rou: Vec<f32> = unf.iter().zip(&dir).map(|(u, d)| u - d).collect();
    let (a0, b0, len, _r) = m.align(&ours, reference);
    let (centers, f_ref) = tf_frames(&reference[b0..b0 + len]);
    let (_, f_mod) = tf_frames(&ours[a0..a0 + len]);
    let (_, f_dir) = tf_frames(&dir[a0..a0 + len]);
    let (_, f_rou) = tf_frames(&rou[a0..a0 + len]);

    // Filter setting over time, as (cycle, key) change points; key = (fc/64, res, routed, mode).
    let (mut fc_lo, mut fc_hi, mut r17, mut r18) = (0u16, 0u16, 0u8, 0u8);
    let mut timeline: Vec<(u64, (u16, u8, u8, u8))> = vec![(0, (0, 0, 0, 0))];
    for w in writes.iter().filter(|w| (0x15..=0x18).contains(&w.addr)) {
        match w.addr {
            0x15 => fc_lo = (w.val & 7) as u16,
            0x16 => fc_hi = w.val as u16,
            0x17 => r17 = w.val,
            _ => r18 = w.val,
        }
        let key = (((fc_hi << 3) | fc_lo) / 64, r17 >> 4, r17 & 7, (r18 >> 4) & 7);
        if timeline.last().unwrap().1 != key {
            timeline.push((w.cycle, key));
        }
    }
    // A frame counts for a key only if the setting is constant across the whole frame.
    let cyc = |sample: usize| (sample as u64) * PAL_CLOCK_HZ as u64 / RATE as u64;
    let nb = centers.len();
    let mut acc: std::collections::BTreeMap<(u16, u8, u8, u8), (usize, [Vec<f64>; 4])> = Default::default();
    // TF_LEVELS=1: also fit the quieter and the louder half of each setting's frames
    // (split at the median routed power) on their own. A filter whose cutoff moves with
    // signal level reads a different f0 in the two halves; a linear one does not.
    let levels = std::env::var("TF_LEVELS").is_ok();
    let mut members: std::collections::BTreeMap<(u16, u8, u8, u8), Vec<usize>> = Default::default();
    for f in 0..f_ref.len() {
        let (c0, c1) = (cyc(a0 + f * TF_N / 2), cyc(a0 + f * TF_N / 2 + TF_N));
        let i = timeline.partition_point(|&(c, _)| c <= c0) - 1;
        if timeline.get(i + 1).is_some_and(|&(c, _)| c < c1) {
            continue;
        }
        let e = acc.entry(timeline[i].1).or_insert_with(|| (0, [vec![0.0; nb], vec![0.0; nb], vec![0.0; nb], vec![0.0; nb]]));
        e.0 += 1;
        if levels {
            members.entry(timeline[i].1).or_default().push(f);
        }
        for k in 0..nb {
            e.1[0][k] += f_ref[f][k];
            e.1[1][k] += f_mod[f][k];
            e.1[2][k] += f_dir[f][k];
            e.1[3][k] += f_rou[f][k];
        }
    }
    let gain_grid = [0.2, 0.25, 0.3, 0.36, 0.435, 0.5, 0.6, 0.7, 0.85, 1.0, 1.2, 1.45, 1.7, 2.0, 2.3, 2.6, 3.0, 3.5, 4.2, 5.0];
    let tap = ["LP", "BP", "HP"];
    let names = ["off", "LP", "BP", "LP+BP", "HP", "LP+HP", "BP+HP", "LP+BP+HP"];
    let frame_secs = TF_N as f64 / 2.0 / RATE as f64;
    println!("settings held for at least 1 s of whole frames (fc bucket = 64 register steps):");
    // Each held setting, then (TF_LEVELS) its quiet and loud halves as settings of their own.
    let mut work: Vec<((u16, u8, u8, u8), &str, usize, [Vec<f64>; 4])> = Vec::new();
    for (key, (n, p)) in acc.iter().filter(|(k, v)| v.0 as f64 * frame_secs >= 1.0 && k.2 != 0 && k.3 != 0) {
        work.push((*key, "", *n, p.clone()));
        if let Some(fr) = members.get(key) {
            let power = |f: usize| f_rou[f].iter().sum::<f64>();
            let mut order = fr.clone();
            order.sort_by(|&a, &b| power(a).partial_cmp(&power(b)).unwrap());
            for (label, half) in [("  quiet half", &order[..order.len() / 2]), ("  loud half", &order[order.len() / 2..])] {
                let mut p = [vec![0.0; nb], vec![0.0; nb], vec![0.0; nb], vec![0.0; nb]];
                for &f in half {
                    for k in 0..nb {
                        p[0][k] += f_ref[f][k];
                        p[1][k] += f_mod[f][k];
                        p[2][k] += f_dir[f][k];
                        p[3][k] += f_rou[f][k];
                    }
                }
                work.push((*key, label, half.len(), p));
            }
        }
    }
    for ((fcb, res, routed, mode), label, n, p) in work.iter().map(|(k, l, n, p)| (*k, *l, n, p)) {
        let (p_ref, p_mod, p_dir, p_rou) = (&p[0], &p[1], &p[2], &p[3]);
        // Mean routed power per frame, dB on the render's own scale: comparable between
        // settings and tunes, not calibrated to anything.
        let level = 10.0 * (p_rou.iter().sum::<f64>() / *n as f64).max(1e-30).log10();
        let src: Vec<f64> = (0..nb).map(|k| p_dir[k] + p_rou[k]).collect();
        let src_max = src.iter().cloned().fold(0.0f64, f64::max);
        // Bands the tune excites; elsewhere the recording shows its noise floor.
        let sel: Vec<usize> = (0..nb).filter(|&k| src[k] > src_max * 1e-4).collect();
        let taps: Vec<usize> = (0..3).filter(|&t| mode & (1 << t) != 0).collect();
        let routed_share = 100.0 * p_rou.iter().sum::<f64>() / src.iter().sum::<f64>().max(1e-30);
        let fit = |target: &[f64], free: bool| {
            let mut base = [0.0; 3];
            base[*taps.last().unwrap()] = 1.0;
            let mut combos = vec![base];
            for &t in &taps[..taps.len() - 1] {
                let grid: &[f64] = if free { &gain_grid } else { &[1.0] };
                combos = combos.iter().flat_map(|g| grid.iter().map(move |&x| { let mut g = *g; g[t] = x; g })).collect();
            }
            // Gain of the whole filter path over the direct path. Only observable when
            // some of the source bypasses the filter; otherwise it is the free offset.
            let paths: &[f64] = if free && routed_share < 97.0 { &[0.35, 0.5, 0.6, 0.7, 0.85, 1.0, 1.2, 1.4, 1.7, 2.0, 2.4, 2.8, 3.4, 4.0] } else { &[1.0] };
            let mut best = (f64::MAX, 0.0, 0.0, [0.0; 3], 0.0, 1.0);
            for &path in paths {
            for i in 0..140 {
                let f0 = 40.0 * (14_000.0f64 / 40.0).powf(i as f64 / 139.0);
                for &q in &[0.5, 0.6, 0.707, 0.85, 1.0, 1.2, 1.5, 2.0, 2.4, 3.0, 4.0, 6.0] {
                    for g in &combos {
                        for &floor in &[0.0, 0.01, 0.014, 0.02, 0.028, 0.04, 0.056, 0.08, 0.11, 0.16] {
                            let d: Vec<f64> = sel.iter().map(|&k| 10.0 * (target[k].max(1e-30) / (p_dir[k] + path * path * tf_power(centers[k], f0, q, *g, floor) * p_rou[k]).max(1e-30)).log10()).collect();
                            let off = d.iter().sum::<f64>() / d.len() as f64;
                            let e = (d.iter().map(|x| (x - off).powi(2)).sum::<f64>() / d.len() as f64).sqrt();
                            if e < best.0 {
                                best = (e, f0, q, *g, floor, path);
                            }
                        }
                    }
                }
            }
            }
            best
        };
        println!("fc {:4}-{:4}  res {res:2}  routed {routed:03b} ({routed_share:.0}% of source power)  mode {}  {:.1} s  routed level {level:.1} dB{label}", fcb * 64, fcb * 64 + 63, names[mode as usize], *n as f64 * frame_secs);
        for (name, target, free) in [("recording", p_ref, true), ("model", p_mod, true), ("recording, equal taps", p_ref, false)] {
            if !free && taps.len() < 2 {
                continue;
            }
            let (e, f0, q, g, floor, path) = fit(target, free);
            let gains: Vec<String> = taps.iter().map(|&t| format!("{} {:+.1}", tap[t], 20.0 * g[t].log10())).collect();
            println!("    {name:22} f0 {f0:6.0} Hz  Q {q:5.3}  taps dB {}  path {:+.1} dB  floor {}  rms {e:.2} dB", gains.join(" / "), 20.0 * path.log10(), if floor > 0.0 { format!("{:.0} dB", 20.0 * floor.log10()) } else { "none".into() });
            // TF_BANDS=1: the measured response per band, as recording (or model) power
            // over the unfiltered source, next to the fitted curve; normalized at the
            // band where the source is strongest.
            if std::env::var("TF_BANDS").is_ok() && free {
                let k0 = (0..nb).max_by(|&a, &b| src[a].partial_cmp(&src[b]).unwrap()).unwrap();
                let meas = |k: usize| 10.0 * (target[k].max(1e-30) / src[k].max(1e-30)).log10();
                let fitted = |k: usize| 10.0 * ((p_dir[k] + path * path * tf_power(centers[k], f0, q, g, floor) * p_rou[k]).max(1e-30) / src[k].max(1e-30)).log10();
                let off = sel.iter().map(|&k| meas(k) - fitted(k)).sum::<f64>() / sel.len() as f64;
                println!("        {:>6} {:>7} {:>9} {:>7}   (source dB re its peak at {:.0} Hz; measured less the fit's offset)", "Hz", "source", "measured", "fit", centers[k0]);
                for &k in &sel {
                    println!("        {:>6.0} {:>7.1} {:>9.1} {:>7.1}", centers[k], 10.0 * (src[k] / src_max).log10(), meas(k) - off, fitted(k));
                }
            }
        }
    }
}

fn run_fit(m: &Cfg, writes: &[RegWrite], reference: &[f32], secs: f64, model: ChipModel) {
    let mut best = (f64::MAX, FilterParams::mos8580());
    // Align ONCE, on the default-params render: the lag does not depend on the filter
    // cell, and a per-cell fine alignment would let the alignment absorb cell error.
    let base_render = render(writes, secs, model, FilterParams::mos8580(), 0);
    let (a0, b0, len, _r, _d) = m.align_fine(&base_render, reference);
    let skip = (m.rate as usize).min(len / 4);
    println!("{:>8} {:>8} {:>6} -> distance", "step_hz", "base_hz", "q_max");
    for &step_hz in &[4.0, 5.0, 6.0, 7.0, 8.0] {
        for &base_hz in &[30.0, 150.0] {
            for &q_max in &[1.2, 1.7, 2.4, 4.0, 6.0, 9.0, 14.0] {
                let p = FilterParams { base_hz, step_hz, q_min: 0.707, q_max, ..FilterParams::mos8580() };
                let ours = render(writes, secs, model, p, 0);
                let d = m.band_log_distance(&ours[a0 + skip..a0 + len], &reference[b0 + skip..b0 + len]);
                println!("{step_hz:>8.1} {base_hz:>8.0} {q_max:>6.1} -> {d:.3} dB");
                if d < best.0 {
                    best = (d, p);
                }
            }
        }
    }
    println!(
        "best: step_hz {:.1}, base_hz {:.0}, q_max {:.1} -> {:.3} dB",
        best.1.step_hz, best.1.base_hz, best.1.q_max, best.0
    );
}

/// Sample a power-law cutoff curve into a knot table: cutoff(x) = fmin + (fmax-fmin)*x^gamma
/// for x = i/(KNOTS-1) in [0,1]. gamma>1 bends the curve low-then-steep (the 6581 shape).
/// powf is used HERE only (harness side); the runtime interpolates the resulting knots
/// with arithmetic. Print-ready so the winning knots can be pasted into mos6581().
fn power_curve_knots(fmin: f64, fmax: f64, gamma: f64) -> [f32; sid_core::filter::CUTOFF_KNOTS] {
    let mut k = [0.0f32; sid_core::filter::CUTOFF_KNOTS];
    for (i, ki) in k.iter_mut().enumerate() {
        let x = i as f64 / (sid_core::filter::CUTOFF_KNOTS - 1) as f64;
        *ki = (fmin + (fmax - fmin) * x.powf(gamma)) as f32;
    }
    k
}

fn render(writes: &[RegWrite], secs: f64, model: ChipModel, params: FilterParams, envphase: u16) -> Vec<f32> {
    let trace_cycles = writes.last().map(|w| (w.cycle / PAL_FRAME_CYCLES + 1) * PAL_FRAME_CYCLES).unwrap_or(0);
    let cycles = trace_cycles.min((secs * PAL_CLOCK_HZ as f64) as u64);
    let mut runner = SidRunner::new(model, RATE);
    runner.set_filter_params(params);
    runner.set_env_phase(envphase);
    for w in writes {
        runner.enqueue(w.cycle, w.addr, w.val);
    }
    let n = (cycles * RATE as u64 / PAL_CLOCK_HZ as u64) as usize;
    let mut out = vec![0.0f32; n];
    runner.process(&mut out);
    OutputPath::c64(RATE as f64).process_buf(&mut out);
    out
}

fn read_wav_mono(path: &str) -> Vec<f32> {
    let (samples, rate) = specmetric::read_wav_mono(path);
    assert_eq!(rate, RATE, "{path}: expected {RATE} Hz (decode with scripts/soasc-harness.sh)");
    samples
}
