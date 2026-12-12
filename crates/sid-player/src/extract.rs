//! Patch extraction: run a tune on the player, segment each voice's register timeline
//! at gate-on, classify the per-note programs (wave / pulse / pitch / filter, per
//! research-sid-instruments.md), cluster identical programs, and return the top ones as
//! playable [Patch]es. Fast enough to run at startup (~0.1 s for a minute of tune), so
//! callers can take a .sid directly and extract on the fly; the `extract_patches`
//! example is a thin wrapper for writing curated .sidpatch files.

use crate::patch::{FilterProg, Patch, PitchProg, PulseProg};
use crate::PsidPlayer;
use std::collections::HashMap;

/// Per-frame register state of one voice (carried forward between writes).
#[derive(Clone, Copy, Default)]
struct VState {
    freq: u16,
    pw: u16,
    ctrl: u8,
    adsr: u16,
}

struct Note {
    adsr: u16,
    ctrl: Vec<u8>,
    freq: Vec<u16>,
    pw: Vec<u16>,
    routed: bool,
    mode: u8,
    fc: u16,
    res: u8,
}

/// Extract up to `max_patches` instrument patches from the first `secs` of `subsong`,
/// ranked by note count (returned alongside each patch). Patch names are
/// role-and-rank based (`bass-1`, `drum-2`, ...).
pub fn extract(sid_bytes: &[u8], subsong: u32, secs: f64, max_patches: usize) -> Result<Vec<(Patch, usize)>, String> {
    let mut player = PsidPlayer::load(sid_bytes, subsong)?;
    let target_cycles = (secs * 985_248.0) as u64;

    // Build per-frame voice states + global filter state from the write stream.
    let mut vs = [VState::default(); 3];
    let (mut fc, mut res_filt, mut mode) = (0u16, 0u8, 0u8);
    let mut notes: Vec<Note> = Vec::new();
    let mut open: [Option<Note>; 3] = [None, None, None];
    while player.machine_time() < target_cycles {
        let writes = match player.play_frame() {
            Ok(w) => w,
            Err(_) => break, // tune errored mid-run: extract from what we have
        };
        for w in &writes {
            let a = w.addr as usize;
            match a {
                0x00..=0x14 => {
                    let v = a / 7;
                    let s = &mut vs[v];
                    match a % 7 {
                        0 => s.freq = (s.freq & 0xFF00) | w.val as u16,
                        1 => s.freq = (s.freq & 0x00FF) | ((w.val as u16) << 8),
                        2 => s.pw = (s.pw & 0x0F00) | w.val as u16,
                        3 => s.pw = (s.pw & 0x00FF) | (((w.val & 0x0F) as u16) << 8),
                        4 => {
                            let gate_on = w.val & 1 == 1 && s.ctrl & 1 == 0;
                            s.ctrl = w.val;
                            if gate_on {
                                if let Some(n) = open[v].take() {
                                    notes.push(n);
                                }
                                open[v] = Some(Note {
                                    adsr: s.adsr,
                                    ctrl: Vec::new(),
                                    freq: Vec::new(),
                                    pw: Vec::new(),
                                    routed: false,
                                    mode,
                                    fc,
                                    res: res_filt >> 4,
                                });
                            }
                        }
                        5 => s.adsr = (s.adsr & 0x00FF) | ((w.val as u16) << 8),
                        _ => s.adsr = (s.adsr & 0xFF00) | w.val as u16,
                    }
                }
                0x15 => fc = (fc & 0x7F8) | (w.val & 7) as u16,
                0x16 => fc = (fc & 0x007) | ((w.val as u16) << 3),
                0x17 => res_filt = w.val,
                0x18 => mode = w.val & 0x70,
                _ => {}
            }
        }
        // frame tick: append state to each open note; close on gate-off
        for v in 0..3 {
            if let Some(n) = open[v].as_mut() {
                if n.ctrl.is_empty() {
                    // ADSR from the END of the gate-on frame: players write it in the
                    // same frame as the gate, in either order.
                    n.adsr = vs[v].adsr;
                }
                n.ctrl.push(vs[v].ctrl);
                n.freq.push(vs[v].freq);
                n.pw.push(vs[v].pw);
                n.routed |= res_filt & (1 << v) != 0;
                if res_filt & (1 << v) != 0 {
                    n.mode = mode;
                    n.fc = fc;
                    n.res = res_filt >> 4;
                }
                if vs[v].ctrl & 1 == 0 || n.ctrl.len() > 400 {
                    notes.push(open[v].take().unwrap());
                }
            }
        }
    }
    for n in open.into_iter().flatten() {
        notes.push(n);
    }

    // Classify, then cluster on a COARSE key: program shapes and classes identify an
    // instrument; per-note quantities (pulse width, cutoff) are performance data and
    // merge into the cluster as medians (a swept bass is ONE instrument, not one
    // cluster per cutoff value).
    let mut clusters: HashMap<String, Vec<Patch>> = HashMap::new();
    for n in &notes {
        if n.ctrl.is_empty() {
            continue;
        }
        let Some(p) = classify(n) else { continue };
        clusters.entry(coarse_key(&p)).or_default().push(p);
    }
    let mut ranked: Vec<(Patch, usize)> = clusters.into_values().map(|members| (merge(&members), members.len())).collect();
    ranked.sort_by_key(|(_, c)| std::cmp::Reverse(*c));
    ranked.truncate(max_patches);
    for (i, (p, _)) in ranked.iter_mut().enumerate() {
        p.name = format!("{}-{}", p.name, i + 1);
    }
    if ranked.is_empty() {
        return Err("no instruments found (no gate-on events in the analyzed window)".into());
    }
    Ok(ranked)
}

/// Cluster identity: adsr + wave program shape (sustain counts normalized) + pulse KIND
/// + pitch class + filter mode/res. Excludes pulse-width and cutoff VALUES.
fn coarse_key(p: &Patch) -> String {
    let wave: Vec<String> = p.wave.iter().map(|(c, n)| format!("{c:02X}x{}", (*n).min(3))).collect();
    let pulse = match p.pulse {
        PulseProg::None => "none",
        PulseProg::Const(_) => "const",
        PulseProg::Sweep { .. } => "sweep",
        PulseProg::Pwm { .. } => "pwm",
    };
    let pitch = match &p.pitch {
        PitchProg::Steady => "steady".to_string(),
        PitchProg::Arp { offsets, frames_per_step } => format!("arp{offsets:?}@{frames_per_step}"),
        PitchProg::Drum { .. } => "drum".to_string(),
        PitchProg::Vib { .. } => "vib".to_string(),
    };
    let filt = p.filter.as_ref().map(|f| format!("f{:02X}:{:X}", f.mode, f.res)).unwrap_or_else(|| "-".into());
    format!("{:04X}|{}|{pulse}|{pitch}|{filt}", p.adsr, wave.join(","))
}

/// One patch per cluster: the program shape from the first member, numeric fields
/// (pulse width, cutoff) as medians over the members.
fn merge(members: &[Patch]) -> Patch {
    let mut p = members[0].clone();
    // The final (sustaining) wave entry's repeat count is meaningless; normalize.
    if let Some(last) = p.wave.last_mut() {
        if last.1 >= 4 {
            last.1 = 1;
        }
    }
    let med = |mut v: Vec<i64>| -> i64 {
        v.sort_unstable();
        v[v.len() / 2]
    };
    p.pulse = match p.pulse {
        PulseProg::None => PulseProg::None,
        PulseProg::Const(_) => PulseProg::Const(med(members.iter().filter_map(|m| if let PulseProg::Const(x) = m.pulse { Some(x as i64) } else { None }).collect()) as u16),
        PulseProg::Sweep { .. } => {
            let starts: Vec<i64> = members.iter().filter_map(|m| if let PulseProg::Sweep { start, .. } = m.pulse { Some(start as i64) } else { None }).collect();
            let deltas: Vec<i64> = members.iter().filter_map(|m| if let PulseProg::Sweep { delta, .. } = m.pulse { Some(delta as i64) } else { None }).collect();
            PulseProg::Sweep { start: med(starts) as u16, delta: med(deltas) as i16 }
        }
        PulseProg::Pwm { .. } => {
            let f = |pick: fn(&PulseProg) -> Option<i64>| med(members.iter().filter_map(|m| pick(&m.pulse)).collect());
            PulseProg::Pwm {
                lo: f(|p| if let PulseProg::Pwm { lo, .. } = p { Some(*lo as i64) } else { None }) as u16,
                hi: f(|p| if let PulseProg::Pwm { hi, .. } = p { Some(*hi as i64) } else { None }) as u16,
                delta: f(|p| if let PulseProg::Pwm { delta, .. } = p { Some(*delta as i64) } else { None }) as i16,
            }
        }
    };
    if p.filter.is_some() {
        let fcs: Vec<i64> = members.iter().filter_map(|m| m.filter.as_ref().map(|f| f.fc as i64)).collect();
        if let Some(f) = p.filter.as_mut() {
            f.fc = med(fcs) as u16;
        }
    }
    p
}

/// Derive a playable patch from one note's register trajectory (the classifier from the
/// analysis pass, simplified to what PatchSynth can express).
fn classify(n: &Note) -> Option<Patch> {
    let len = n.ctrl.len();
    // Wave program: RLE until an entry sustains (>= 4 frames), cap 6 steps.
    let mut wave: Vec<(u8, u8)> = Vec::new();
    for &c in &n.ctrl {
        match wave.last_mut() {
            Some((v, cnt)) if *v == c => *cnt = cnt.saturating_add(1),
            _ => wave.push((c, 1)),
        }
    }
    if let Some(pos) = wave.iter().position(|&(_, c)| c >= 4) {
        wave.truncate(pos + 1);
    }
    wave.truncate(6);
    // A gate-off entry inside the program is release handling, not timbre; strip it.
    while wave.len() > 1 && wave.last().map(|&(v, _)| v & 1 == 0).unwrap_or(false) {
        wave.pop();
    }
    if wave.is_empty() {
        return None;
    }

    // Pitch class from semitone motion.
    let st: Vec<f32> = n.freq.iter().filter(|&&f| f > 0).map(|&f| 12.0 * ((f as f32) / 268.87).log2()).collect();
    let noise = n.ctrl.iter().take(6).any(|c| c & 0x80 != 0);
    let (pitch, role) = if st.len() < 2 {
        (PitchProg::Steady, "hit")
    } else {
        let span = st.iter().cloned().fold(f32::MIN, f32::max) - st.iter().cloned().fold(f32::MAX, f32::min);
        let offs: Vec<i32> = st.iter().take(16).map(|&s| (s - st.iter().cloned().fold(f32::MAX, f32::min)).round() as i32).collect();
        let uniq: std::collections::BTreeSet<i32> = offs.iter().copied().collect();
        let changes = offs.windows(2).filter(|p| p[0] != p[1]).count();
        if noise && span > 10.0 {
            let per_frame = (span / len as f32).clamp(1.0, 16.0);
            (PitchProg::Drum { total_st: span.min(72.0), per_frame_st: per_frame }, "drum")
        } else if uniq.len() >= 2 && uniq.len() <= 6 && changes >= 3 && *uniq.iter().max().unwrap() <= 24 && span > 2.0 {
            let frames_per_step = (len / changes.max(1)).clamp(1, 4) as u8;
            (PitchProg::Arp { offsets: uniq.iter().map(|&x| x as i8).collect(), frames_per_step }, "arp")
        } else if span > 0.05 && span < 1.5 {
            (PitchProg::Vib { depth_st: span / 2.0, period_frames: 16.0 }, "lead")
        } else {
            (PitchProg::Steady, "tone")
        }
    };

    // Pulse program from the pw trajectory while a pulse waveform is selected.
    let pws: Vec<u16> = n.pw.iter().zip(&n.ctrl).filter(|(_, c)| **c & 0x40 != 0).map(|(p, _)| *p).collect();
    let pulse = if pws.is_empty() {
        PulseProg::None
    } else {
        let (lo, hi) = (*pws.iter().min().unwrap(), *pws.iter().max().unwrap());
        if hi - lo < 0x10 {
            PulseProg::Const(pws[0])
        } else {
            let d: Vec<i32> = pws.windows(2).map(|p| p[1] as i32 - p[0] as i32).collect();
            let flips = d.windows(2).filter(|p| p[0] != 0 && p[1] != 0 && (p[0] > 0) != (p[1] > 0)).count();
            let step = (d.iter().map(|x| x.abs()).sum::<i32>() / d.len().max(1) as i32).clamp(1, 512) as i16;
            if flips >= 1 {
                PulseProg::Pwm { lo, hi, delta: step }
            } else if d.iter().sum::<i32>() >= 0 {
                PulseProg::Sweep { start: lo, delta: step }
            } else {
                PulseProg::Sweep { start: hi, delta: -step }
            }
        }
    };

    let filter = if n.routed && n.mode != 0 {
        Some(FilterProg {
            mode: if n.mode & 0x10 != 0 { 0x10 } else if n.mode & 0x20 != 0 { 0x20 } else { 0x40 },
            fc: n.fc,
            res: n.res,
        })
    } else {
        None
    };

    // Role-based base name; extract() appends the rank.
    let name = if filter.is_some() && role == "tone" { "bass" } else { role };
    Some(Patch { name: name.into(), adsr: n.adsr, wave, pulse, pitch, filter })
}
