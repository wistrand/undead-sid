//! Level- and EQ-tolerant band-log spectral distance plus the four-detector battery
//! (MUSIC / BALANCE / ACTIVITY / EVOLUTION), extracted verbatim from the SOASC harness
//! (crates/sid-core/examples/soasc_compare.rs) so other acceptance harnesses reuse it with
//! different parameters.
//!
//! The metric: both signals are framed (Hann window, hop = win/2 typical), reduced to
//! log-spaced bands, converted to dB, and per-band TIME-MEANS are subtracted per signal
//! (this cancels global level and any static EQ, including a recording chain). The
//! distance is the mask-weighted RMS dB difference over time x bands after coarse
//! envelope alignment refined by the metric itself. Never raw waveform distance.
//!
//! Every piece exists because a real failure got past its absence (the SOASC record):
//! overlap-Pearson alignment (spurious 0.992 from full-series normalization), metric-min
//! fine alignment (beat-adjacent peak cost 5 dB), the silence floor (digital silence vs
//! recording noise floor read as 34 dB on a near-perfect render), masking (noise-floor
//! wiggle under a -2 dB lead), the activity fraction (a render that died after 5 s
//! scored r 0.99 against a jingle). Do not simplify these away.

use std::f64::consts::TAU;

/// All framing/band/alignment parameters of the metric. [Cfg::soasc] is the calibrated
/// original; other harnesses construct their own (band range, rates) but must not
/// redesign the arithmetic.
#[derive(Clone, Copy, Debug)]
pub struct Cfg {
    pub rate: u32,
    /// FFT window (power of two), Hann.
    pub win: usize,
    pub hop: usize,
    pub bands: usize,
    pub f_lo: f64,
    pub f_hi: f64,
    /// Whole-frame silence threshold, dB of summed band energy.
    pub silence_db: f64,
    /// Per-cell audibility: full weight within this of the frame's loudest band...
    pub mask_full_db: f64,
    /// ...fading linearly to 0 over this much more.
    pub mask_fade_db: f64,
    /// Band logs are clamped to (signal's own peak - floor_db): gain-invariant guard
    /// against digital silence vs a noise floor dominating the distance.
    pub floor_db: f64,
    /// Coarse alignment: envelope hop in samples.
    pub align_hop: usize,
    /// Coarse alignment: max lag searched, seconds.
    pub max_lag_secs: f64,
    /// Coarse alignment: minimum overlap for a meaningful Pearson r, seconds.
    pub min_overlap_secs: f64,
    /// Fine (metric-min) refinement: step in samples and span in steps around coarse.
    pub fine_step: i64,
    pub fine_span: i64,
    /// BALANCE band-group edges: bass below, treble above, mid between, Hz.
    pub bass_hi_hz: f64,
    pub mid_hi_hz: f64,
    /// Gain-match the two signals before computing the audibility mask. The distance
    /// term is gain-invariant (per-band means are removed), but the mask compares RAW
    /// levels of the two signals, so with this off the weights depend on their relative
    /// gain: the louder signal alone decides what counts as audible (found 2026-12-11:
    /// two renders differing only by a constant 7 dB scored 7.51 vs 8.03 against the
    /// same quiet recording). On, each signal is referenced to its own loudness (the
    /// 95th percentile of its per-frame peak band) first. Off in [Cfg::soasc] so
    /// recorded baselines stay reproducible; new harness runs should turn it on.
    pub mask_gain_matched: bool,
}

impl Cfg {
    /// The SOASC-calibrated original: 44.1 kHz refs, 4096-sample Hann, hop 2048, 32
    /// log-spaced bands 60 Hz - 10 kHz (inside the MP3-reliable range). The regression
    /// anchor for this crate: soasc_compare's numbers with this Cfg are bit-for-bit the
    /// pre-extraction ones.
    pub fn soasc() -> Self {
        Cfg {
            rate: 44_100,
            win: 4096,
            hop: 2048,
            bands: 32,
            f_lo: 60.0,
            f_hi: 10_000.0,
            silence_db: -60.0,
            mask_full_db: 45.0,
            mask_fade_db: 15.0,
            floor_db: 80.0,
            align_hop: 512,
            max_lag_secs: 20.0,
            min_overlap_secs: 5.0,
            fine_step: 512,
            fine_span: 20,
            bass_hi_hz: 250.0,
            mid_hi_hz: 2000.0,
            mask_gain_matched: false,
        }
    }

    /// Center frequency of band k (for prints and grouping).
    pub fn band_hz(&self, k: usize) -> f64 {
        self.f_lo * (self.f_hi / self.f_lo).powf((k as f64 + 0.5) / self.bands as f64)
    }

    /// Per-cell audibility weight: 1.0 within mask_full_db of the frame's loudest band,
    /// fading linearly to 0 over the next mask_fade_db. A band sitting 50 dB under the
    /// frame peak in BOTH signals is masked -- inaudible noise-floor wiggle there must
    /// not count like an error in the carrying bands.
    pub fn mask_weight(&self, cell: f64, frame_peak: f64) -> f64 {
        ((cell - (frame_peak - self.mask_full_db - self.mask_fade_db)) / self.mask_fade_db).clamp(0.0, 1.0)
    }

    /// Per-signal reference levels for the mask (see [Cfg::mask_gain_matched]): the
    /// 95th percentile of each signal's per-frame loudest band, or (0, 0) when off.
    fn mask_levels(&self, la: &[Vec<f64>], lb: &[Vec<f64>], frames: usize) -> (f64, f64) {
        if !self.mask_gain_matched || frames == 0 {
            return (0.0, 0.0);
        }
        let p95 = |l: &[Vec<f64>]| {
            let mut peaks: Vec<f64> = l[..frames].iter().map(|f| f.iter().fold(f64::MIN, |m, &v| m.max(v))).collect();
            peaks.sort_by(|a, b| a.partial_cmp(b).unwrap());
            peaks[(frames - 1) * 95 / 100]
        };
        (p95(la), p95(lb))
    }

    /// Per-frame band log-energies + a per-frame silence flag.
    pub fn band_logs(&self, x: &[f32]) -> (Vec<Vec<f64>>, Vec<bool>) {
        let (win, hop, bands) = (self.win, self.hop, self.bands);
        let window: Vec<f64> = (0..win).map(|i| 0.5 - 0.5 * (TAU * i as f64 / win as f64).cos()).collect();
        // Log-spaced band edges in bin space.
        let bin_hz = self.rate as f64 / win as f64;
        let edges: Vec<usize> = (0..=bands)
            .map(|k| ((self.f_lo * (self.f_hi / self.f_lo).powf(k as f64 / bands as f64)) / bin_hz).round() as usize)
            .collect();
        let mut logs: Vec<Vec<f64>> = Vec::new();
        let mut silent = Vec::new();
        let mut re = vec![0.0f64; win];
        let mut im = vec![0.0f64; win];
        let mut start = 0;
        while start + win <= x.len() {
            for i in 0..win {
                re[i] = x[start + i] as f64 * window[i];
                im[i] = 0.0;
            }
            fft(&mut re, &mut im);
            let mut frame = vec![0.0f64; bands];
            let mut total = 0.0;
            for k in 0..bands {
                let (lo, hi) = (edges[k].max(1), edges[k + 1].min(win / 2).max(edges[k].max(1) + 1));
                let e: f64 = (lo..hi).map(|i| re[i] * re[i] + im[i] * im[i]).sum();
                frame[k] = 10.0 * (e + 1e-12).log10();
                total += e;
            }
            silent.push(10.0 * (total + 1e-12).log10() < self.silence_db);
            logs.push(frame);
            start += hop;
        }
        // Clamp band logs to a floor under the signal's own loudest band (gain
        // invariant). Without this, digital silence (-120 dB) against a recording's
        // noise floor (-60 dB) reads as a 60 dB per-band error.
        let peak = logs.iter().flat_map(|f| f.iter()).fold(f64::MIN, |m, &v| m.max(v));
        let floor = peak - self.floor_db;
        for f in &mut logs {
            for v in f.iter_mut() {
                *v = v.max(floor);
            }
        }
        (logs, silent)
    }

    /// EVOLUTION: the mask-weighted, mean-removed band-log RMS distance in dB.
    pub fn band_log_distance(&self, a: &[f32], b: &[f32]) -> f64 {
        let bands = self.bands;
        let (la, silent_a) = self.band_logs(a);
        let (lb, silent_b) = self.band_logs(b);
        let frames = la.len().min(lb.len());
        // Per-band time-mean removal makes the metric level- and static-EQ-tolerant.
        let mean = |l: &[Vec<f64>], k: usize| l[..frames].iter().map(|f| f[k]).sum::<f64>() / frames as f64;
        let (ma, mb): (Vec<f64>, Vec<f64>) = ((0..bands).map(|k| mean(&la, k)).collect(), (0..bands).map(|k| mean(&lb, k)).collect());
        let (ga, gb) = self.mask_levels(&la, &lb, frames);
        let mut acc = 0.0;
        let mut wsum = 0.0;
        for t in 0..frames {
            if silent_a[t] && silent_b[t] {
                continue; // both silent: no information, only log-floor agreement
            }
            let peak = (0..bands).map(|k| (la[t][k] - ga).max(lb[t][k] - gb)).fold(f64::MIN, f64::max);
            for k in 0..bands {
                let w = self.mask_weight((la[t][k] - ga).max(lb[t][k] - gb), peak);
                let d = (la[t][k] - ma[k]) - (lb[t][k] - mb[k]);
                acc += w * d * d;
                wsum += w;
            }
        }
        (acc / wsum.max(1e-9)).sqrt()
    }

    /// ACTIVITY: non-silent frame fraction. A model that dies mid-piece (or plays
    /// through the reference's silence) can still win the envelope correlation when a
    /// loud opening dominates.
    pub fn activity(&self, x: &[f32]) -> f64 {
        let (_, sil) = self.band_logs(x);
        1.0 - sil.iter().filter(|&&s| s).count() as f64 / sil.len().max(1) as f64
    }

    /// MUSIC + coarse alignment by energy-envelope cross-correlation, scored as a TRUE
    /// Pearson r computed ON THE OVERLAP per lag (an earlier version normalized over
    /// the full series, which produced a spurious 0.992 for two DIFFERENT pieces --
    /// higher than two real recordings of the same tune score against each other).
    /// Returns aligned offsets, overlap length, and the best r; callers treat r as the
    /// same-music verdict. r is NaN when the two are too short to overlap by
    /// `min_overlap_secs` at any lag.
    pub fn align(&self, ours: &[f32], reference: &[f32]) -> (usize, usize, usize, f64) {
        let hop = self.align_hop;
        let env = |x: &[f32]| -> Vec<f64> {
            x.chunks(hop).map(|c| (c.iter().map(|s| (*s as f64) * (*s as f64)).sum::<f64>() / c.len() as f64).sqrt()).collect()
        };
        let (ea, eb) = (env(ours), env(reference));
        let max_lag = ((self.max_lag_secs * self.rate as f64 / hop as f64) as i64).min(ea.len().min(eb.len()) as i64 / 2);
        let min_overlap = (self.min_overlap_secs * self.rate as f64 / hop as f64) as usize; // r over less is noise
        let mut best = (f64::MIN, 0i64);
        for lag in -max_lag..=max_lag {
            let (mut sa, mut sb, mut saa, mut sbb, mut sab) = (0.0, 0.0, 0.0, 0.0, 0.0);
            let mut n = 0usize;
            for i in 0..ea.len() {
                let j = i as i64 + lag;
                if j >= 0 && (j as usize) < eb.len() {
                    let (x, y) = (ea[i], eb[j as usize]);
                    sa += x;
                    sb += y;
                    saa += x * x;
                    sbb += y * y;
                    sab += x * y;
                    n += 1;
                }
            }
            if n < min_overlap {
                continue;
            }
            let nf = n as f64;
            let cov = sab - sa * sb / nf;
            let va = (saa - sa * sa / nf).max(1e-12);
            let vb = (sbb - sb * sb / nf).max(1e-12);
            let r = cov / (va * vb).sqrt();
            if r > best.0 {
                best = (r, lag);
            }
        }
        let lag_samples = best.1 * hop as i64;
        if best.0 == f64::MIN {
            // No lag had min_overlap_secs in common: there is no correlation to report.
            // NaN fails every threshold comparison, so callers cannot read it as a match.
            eprintln!("align: under {:.1} s of overlap at every lag; too short to correlate", self.min_overlap_secs);
            best.0 = f64::NAN;
        } else {
            eprintln!("align: lag {:+.2} s, envelope Pearson r {:.3}", lag_samples as f64 / self.rate as f64, best.0);
        }
        let (a0, b0) = if lag_samples >= 0 { (0usize, lag_samples as usize) } else { ((-lag_samples) as usize, 0usize) };
        let len = (ours.len() - a0).min(reference.len() - b0);
        (a0, b0, len, best.0)
    }

    /// Coarse Pearson alignment plus a fine pass scored by THE METRIC ITSELF. The
    /// coarse aligner answers the same-music question, but on a groove-periodic
    /// envelope its Pearson peaks one beat step apart are near-ties, and the evolution
    /// metric punishes a sub-beat miss hard. Alignment is a nuisance parameter, so
    /// candidate lags around the coarse peak are scored with the band-log distance and
    /// the minimum wins. Returns (a0, b0, len, coarse r, distance at the best lag).
    pub fn align_fine(&self, ours: &[f32], reference: &[f32]) -> (usize, usize, usize, f64, f64) {
        let (a0, b0, len, r) = self.align(ours, reference);
        let coarse_lag = b0 as i64 - a0 as i64;
        let mut best: Option<(f64, usize, usize, usize)> = None;
        for k in -self.fine_span..=self.fine_span {
            let lag = coarse_lag + k * self.fine_step;
            let (ca, cb) = if lag >= 0 { (0usize, lag as usize) } else { ((-lag) as usize, 0usize) };
            if ca >= ours.len() || cb >= reference.len() {
                continue;
            }
            let clen = (ours.len() - ca).min(reference.len() - cb);
            let skip = (self.rate as usize).min(clen / 4);
            if clen <= skip + 2 * self.win {
                continue;
            }
            let d = self.band_log_distance(&ours[ca + skip..ca + clen], &reference[cb + skip..cb + clen]);
            if best.map(|(bd, ..)| d < bd).unwrap_or(true) {
                best = Some((d, ca, cb, clen));
            }
        }
        match best {
            Some((d, ca, cb, clen)) => {
                let fine_lag = cb as i64 - ca as i64;
                if fine_lag != coarse_lag {
                    eprintln!("align-fine: lag {:+.3} s (metric-min, coarse {:+.3} s)", fine_lag as f64 / self.rate as f64, coarse_lag as f64 / self.rate as f64);
                }
                (ca, cb, clen, r, d)
            }
            None => (a0, b0, len, r, f64::NAN),
        }
    }

    /// Alignment + the band-log distance over the overlap (skipping a settle window).
    pub fn aligned_distance(&self, ours: &[f32], reference: &[f32]) -> f64 {
        let (_a0, _b0, len, _r, d) = self.align_fine(ours, reference);
        if d.is_nan() {
            eprintln!("aligned_distance: only {:.2} s of overlap after alignment; reference too short for the metric", len as f64 / self.rate as f64);
        }
        d
    }

    /// BALANCE: per band-GROUP (bass/mid/treble) mean level difference of a minus b in
    /// dB, with the overall gain difference removed (recordings have arbitrary level).
    /// This is the "right notes, wrong instrument" detector the mean-removed metric
    /// deliberately ignores.
    pub fn balance_deltas(&self, a: &[f32], b: &[f32]) -> [(f64, &'static str); 3] {
        let bands = self.bands;
        let (la, _) = self.band_logs(a);
        let (lb, _) = self.band_logs(b);
        let frames = la.len().min(lb.len());
        let mean = |l: &[Vec<f64>], k: usize| l[..frames].iter().map(|f| f[k]).sum::<f64>() / frames.max(1) as f64;
        let mut groups = [(0.0, 0usize, "bass"), (0.0, 0usize, "mid"), (0.0, 0usize, "treble")];
        let mut overall = 0.0;
        for k in 0..bands {
            let d = mean(&la, k) - mean(&lb, k);
            overall += d;
            let g = if self.band_hz(k) < self.bass_hi_hz { 0 } else if self.band_hz(k) < self.mid_hi_hz { 1 } else { 2 };
            groups[g].0 += d;
            groups[g].1 += 1;
        }
        overall /= bands as f64;
        groups.map(|(sum, n, name)| (sum / n.max(1) as f64 - overall, name))
    }

    /// Per-band RMS dB distance (same alignment + mean removal as the scalar metric).
    pub fn aligned_band_distances(&self, a: &[f32], b: &[f32]) -> Vec<f64> {
        let bands = self.bands;
        let (a0, b0, len, _r, _d) = self.align_fine(a, b);
        let skip = self.rate as usize;
        let (la, sa) = self.band_logs(&a[a0 + skip..a0 + len]);
        let (lb, sb) = self.band_logs(&b[b0 + skip..b0 + len]);
        let frames = la.len().min(lb.len());
        let mean = |l: &[Vec<f64>], k: usize| l[..frames].iter().map(|f| f[k]).sum::<f64>() / frames as f64;
        let (ga, gb) = self.mask_levels(&la, &lb, frames);
        let mut out = vec![0.0; bands];
        for k in 0..bands {
            let (ma, mb) = (mean(&la, k), mean(&lb, k));
            let mut acc = 0.0;
            for t in 0..frames {
                if sa[t] && sb[t] {
                    continue;
                }
                let peak = (0..bands).map(|j| (la[t][j] - ga).max(lb[t][j] - gb)).fold(f64::MIN, f64::max);
                let w = self.mask_weight((la[t][k] - ga).max(lb[t][k] - gb), peak);
                let d = (la[t][k] - ma) - (lb[t][k] - mb);
                acc += w * d * d;
            }
            // Frame-normalized (not weight-normalized): a mostly-masked band reads
            // small, which is the point of the diagnostic view.
            out[k] = (acc / frames.max(1) as f64).sqrt();
        }
        out
    }

    /// WHERE in band x time the error lives: a heat map of the mean-removed per-band dB
    /// difference, digits = |diff| in 3 dB steps capped at 9 ("the metric says WHERE,
    /// not WHAT" -- this is the WHERE).
    pub fn print_map(&self, title: &str, sa: &[f32], sb: &[f32]) {
        let bands = self.bands;
        let (la, _) = self.band_logs(sa);
        let (lb, _) = self.band_logs(sb);
        let frames = la.len().min(lb.len());
        let mean = |l: &[Vec<f64>], k: usize| l[..frames].iter().map(|f| f[k]).sum::<f64>() / frames as f64;
        let cols = 100usize.min(frames);
        let per = frames / cols;
        let (ga, gb) = self.mask_levels(&la, &lb, frames);
        let peaks: Vec<f64> = (0..frames).map(|t| (0..bands).map(|k| (la[t][k] - ga).max(lb[t][k] - gb)).fold(f64::MIN, f64::max)).collect();
        println!("error map, {title} ({} frames/col, col = {:.2} s; digit = mask-weighted |mean-removed dB diff| / 3, capped 9):", per, per as f64 * self.hop as f64 / self.rate as f64);
        for k in (0..bands).rev() {
            let (ma, mb) = (mean(&la, k), mean(&lb, k));
            let mut row = String::new();
            for c in 0..cols {
                let s = (c * per..(c + 1) * per)
                    .map(|t| self.mask_weight((la[t][k] - ga).max(lb[t][k] - gb), peaks[t]) * ((la[t][k] - ma) - (lb[t][k] - mb)).abs())
                    .sum::<f64>()
                    / per as f64;
                let d = ((s / 3.0) as usize).min(9);
                row.push(if d == 0 { '.' } else { (b'0' + d as u8) as char });
            }
            println!("{:>6.0} {row}", self.band_hz(k));
        }
    }
}

/// In-place radix-2 FFT (length is a power of two).
pub fn fft(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    // bit-reversal permutation
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let ang = -TAU / len as f64;
        let (wr, wi) = (ang.cos(), ang.sin());
        let mut i = 0;
        while i < n {
            let (mut cr, mut ci) = (1.0f64, 0.0f64);
            for k in 0..len / 2 {
                let (ur, ui) = (re[i + k], im[i + k]);
                let (vr, vi) = (re[i + k + len / 2] * cr - im[i + k + len / 2] * ci, re[i + k + len / 2] * ci + im[i + k + len / 2] * cr);
                re[i + k] = ur + vr;
                im[i + k] = ui + vi;
                re[i + k + len / 2] = ur - vr;
                im[i + k + len / 2] = ui - vi;
                let ncr = cr * wr - ci * wi;
                ci = cr * wi + ci * wr;
                cr = ncr;
            }
            i += len;
        }
        len <<= 1;
    }
}

/// Read a 16-bit PCM WAV, mixed to mono. Returns (samples, sample rate); callers assert
/// the rate they expect.
pub fn read_wav_mono(path: &str) -> (Vec<f32>, u32) {
    let b = std::fs::read(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    assert!(b.len() > 44 && &b[0..4] == b"RIFF" && &b[8..12] == b"WAVE", "{path}: not a WAV");
    let (mut pos, mut channels, mut rate, mut bits) = (12usize, 1u16, 0u32, 16u16);
    let mut data: Option<(usize, usize)> = None;
    while pos + 8 <= b.len() {
        let id = &b[pos..pos + 4];
        let sz = u32::from_le_bytes(b[pos + 4..pos + 8].try_into().unwrap()) as usize;
        match id {
            b"fmt " => {
                channels = u16::from_le_bytes(b[pos + 10..pos + 12].try_into().unwrap());
                rate = u32::from_le_bytes(b[pos + 12..pos + 16].try_into().unwrap());
                bits = u16::from_le_bytes(b[pos + 22..pos + 24].try_into().unwrap());
            }
            b"data" => data = Some((pos + 8, sz)),
            _ => {}
        }
        pos += 8 + sz + (sz & 1);
    }
    let (off, sz) = data.unwrap_or_else(|| panic!("{path}: no data chunk"));
    assert_eq!(bits, 16, "{path}: expected 16-bit PCM");
    let sz = sz.min(b.len() - off);
    let ch = channels.max(1) as usize;
    let frames = sz / (2 * ch);
    let mut out = Vec::with_capacity(frames);
    for f in 0..frames {
        let mut acc = 0i32;
        for c in 0..ch {
            let o = off + (f * ch + c) * 2;
            acc += i16::from_le_bytes([b[o], b[o + 1]]) as i32;
        }
        out.push(acc as f32 / (ch as f32 * 32768.0));
    }
    (out, rate)
}

/// The int16 value of full scale in every WAV the harness writes, so that levels compare
/// directly.
pub const WAV_SCALE: f32 = 25000.0;

/// Write a mono 16-bit PCM WAV, scaled by [WAV_SCALE].
pub fn write_wav_mono(path: &str, rate: u32, audio: &[f32]) {
    let mut w = Vec::with_capacity(audio.len() * 2);
    for x in audio {
        w.extend_from_slice(&(((x * WAV_SCALE).clamp(-32768.0, 32767.0)) as i16).to_le_bytes());
    }
    let mut f = Vec::with_capacity(44 + w.len());
    f.extend(b"RIFF");
    f.extend(&((36 + w.len()) as u32).to_le_bytes());
    f.extend(b"WAVEfmt ");
    f.extend(&16u32.to_le_bytes());
    f.extend(&1u16.to_le_bytes());
    f.extend(&1u16.to_le_bytes());
    f.extend(&rate.to_le_bytes());
    f.extend(&(rate * 2).to_le_bytes());
    f.extend(&2u16.to_le_bytes());
    f.extend(&16u16.to_le_bytes());
    f.extend(b"data");
    f.extend(&(w.len() as u32).to_le_bytes());
    f.extend(&w);
    std::fs::write(path, f).unwrap_or_else(|e| panic!("{path}: {e}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_signals_measure_zero_and_full_activity() {
        let cfg = Cfg { rate: 16_000, win: 1024, hop: 512, min_overlap_secs: 1.0, ..Cfg::soasc() };
        let x: Vec<f32> = (0..16_000 * 4).map(|i| (TAU as f32 * 440.0 * i as f32 / 16_000.0).sin() * 0.5).collect();
        assert!(cfg.band_log_distance(&x, &x) < 1e-9);
        assert!(cfg.activity(&x) > 0.99);
    }

    #[test]
    fn alignment_recovers_a_known_offset() {
        let cfg = Cfg { rate: 16_000, win: 1024, hop: 512, min_overlap_secs: 1.0, ..Cfg::soasc() };
        // An amplitude-modulated tone so the envelope has structure to correlate on.
        // Aperiodic amplitude steps so the envelope correlation has a unique peak.
        let steps = [1.0f32, 0.15, 0.7, 0.3, 0.9, 0.1, 0.5, 0.25, 0.8, 0.2, 0.6, 0.35];
        let sig = |n: usize| -> Vec<f32> {
            (0..n)
                .map(|i| {
                    let t = i as f32 / 16_000.0;
                    let am = steps[((t * 2.0) as usize) % steps.len()];
                    (TAU as f32 * 330.0 * t).sin() * 0.4 * am
                })
                .collect()
        };
        let a = sig(16_000 * 6);
        let mut b = vec![0.0f32; 8_000]; // reference starts 0.5 s late
        b.extend(sig(16_000 * 6));
        let (a0, b0, _len, r) = cfg.align(&a, &b);
        assert!(r > 0.9, "r {r}");
        let lag = b0 as i64 - a0 as i64;
        assert!((lag - 8_000).abs() <= cfg.align_hop as i64, "lag {lag}");
    }

    #[test]
    fn wav_roundtrip() {
        let x: Vec<f32> = (0..2000).map(|i| ((i as f32 * 0.01).sin() * 0.7)).collect();
        let path = std::env::temp_dir().join("specmetric-roundtrip.wav");
        let path = path.to_str().unwrap();
        write_wav_mono(path, 16_000, &x);
        let (y, rate) = read_wav_mono(path);
        assert_eq!(rate, 16_000);
        assert_eq!(y.len(), x.len());
        // Write scales by WAV_SCALE, read normalizes by 32768 (both harness sides use
        // the same scale, so levels compare directly; the roundtrip carries the ratio).
        for (a, b) in x.iter().zip(&y) {
            assert!((a - b * 32768.0 / WAV_SCALE).abs() < 1.0 / WAV_SCALE + 1e-6);
        }
    }
}
