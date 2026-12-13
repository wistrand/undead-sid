//! Patch extraction: run a tune on the player, segment each voice's register timeline
//! at gate-on, classify the per-note programs (wave / pulse / pitch / filter, per
//! research-sid-instruments.md), cluster identical programs, and return the top ones as
//! playable [Patch]es. Fast enough to run at startup (about a second for a minute of
//! tune, measured 2026-12-13), so callers can take a .sid directly and extract on the fly;
//! the `extract_patches` example is a thin wrapper for writing curated .sidpatch files.
//!
//! [extract] does it in one call. [Extractor] does it in steps, for a caller that draws
//! between them. Both run PSID tunes on the PSID subset and RSID tunes on the RSID host,
//! and give the same list for the same tune on every run.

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

/// The machine that runs the tune: the PSID subset, or the RSID host for tunes that
/// install their own interrupt handlers. Both hand back one frame of register writes.
enum Host {
    Psid(PsidPlayer),
    Rsid(crate::rsid::RsidPlayer),
}

impl Host {
    fn load(bytes: &[u8], subsong: u32) -> Result<Host, String> {
        if bytes.starts_with(b"RSID") {
            crate::rsid::RsidPlayer::load(bytes, subsong).map(Host::Rsid)
        } else {
            PsidPlayer::load(bytes, subsong).map(Host::Psid)
        }
    }

    fn machine_time(&self) -> u64 {
        match self {
            Host::Psid(player) => player.machine_time(),
            Host::Rsid(player) => player.machine_time(),
        }
    }

    fn play_frame(&mut self) -> Result<Vec<crate::RegWrite>, String> {
        match self {
            Host::Psid(player) => player.play_frame(),
            Host::Rsid(player) => player.play_frame(),
        }
    }
}

/// Extract up to `max_patches` instrument patches from the first `secs` of `subsong`,
/// ranked by note count (returned alongside each patch). Patch names are
/// role-and-rank based (`bass-1`, `drum-2`, ...).
pub fn extract(sid_bytes: &[u8], subsong: u32, secs: f64, max_patches: usize) -> Result<Vec<(Patch, usize)>, String> {
    let mut extractor = Extractor::new(sid_bytes, subsong, secs, max_patches)?;
    while extractor.step(u32::MAX) < 1.0 {}
    extractor.finish()
}

/// [extract] in steps, for a caller that must not stall (a user interface, a page):
/// [Extractor::step] until it returns 1, then [Extractor::finish]. Same result.
/// Frames allowed beyond what the window holds at the shortest frame: a CIA-timed PSID's
/// first frame can be shorter than that, before its rate is clamped.
const FRAME_SLACK: u64 = 16;

pub struct Extractor {
    player: Host,
    target_cycles: u64,
    max_patches: usize,
    /// The tune errored or the window is played through: nothing left to step.
    played: bool,
    /// Frames this run may still play. No correct run uses them up: it is more than the
    /// window holds at the shortest frame a host produces. It is here so that a host
    /// whose time stopped advancing would end the run instead of hanging the caller.
    frames_left: u64,
    // Per-frame voice states + global filter state, built from the write stream.
    vs: [VState; 3],
    fc: u16,
    res_filt: u8,
    mode: u8,
    notes: Vec<Note>,
    open: [Option<Note>; 3],
}

impl Extractor {
    pub fn new(sid_bytes: &[u8], subsong: u32, secs: f64, max_patches: usize) -> Result<Extractor, String> {
        let target_cycles = (secs * 985_248.0) as u64;
        Ok(Extractor {
            player: Host::load(sid_bytes, subsong)?,
            target_cycles,
            max_patches,
            played: false,
            frames_left: target_cycles / crate::MIN_FRAME_CYCLES + FRAME_SLACK,
            vs: [VState::default(); 3],
            fc: 0,
            res_filt: 0,
            mode: 0,
            notes: Vec::new(),
            open: [None, None, None],
        })
    }

    /// Plays up to `frames` more frames of the tune. Returns how far the run has come,
    /// 0 to 1; at 1 there is nothing left to play.
    pub fn step(&mut self, frames: u32) -> f32 {
        for _ in 0..frames {
            if self.played || self.frames_left == 0 || self.player.machine_time() >= self.target_cycles {
                self.played = true;
                break;
            }
            self.frames_left -= 1;
            self.frame();
        }
        if self.played || self.player.machine_time() >= self.target_cycles {
            self.played = true;
            return 1.0;
        }
        (self.player.machine_time() as f64 / self.target_cycles.max(1) as f64).min(0.999) as f32
    }

    fn frame(&mut self) {
        let Extractor { player, vs, fc, res_filt, mode, notes, open, played, .. } = self;
        Self::frame_inner(player, vs, fc, res_filt, mode, notes, open, played);
    }

    #[allow(clippy::too_many_arguments)]
    fn frame_inner(player: &mut Host, vs: &mut [VState; 3], fc_ref: &mut u16, res_filt_ref: &mut u8, mode_ref: &mut u8, notes: &mut Vec<Note>, open: &mut [Option<Note>; 3], played: &mut bool) {
        let (mut fc, mut res_filt, mut mode) = (*fc_ref, *res_filt_ref, *mode_ref);
        let writes = match player.play_frame() {
            Ok(w) => w,
            Err(_) => {
                *played = true; // tune errored mid-run: extract from what we have
                return;
            }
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
        (*fc_ref, *res_filt_ref, *mode_ref) = (fc, res_filt, mode);
    }

    /// The instruments of what was played so far.
    pub fn finish(self) -> Result<Vec<(Patch, usize)>, String> {
        let Extractor { mut notes, open, max_patches, .. } = self;
        finish(&mut notes, open, max_patches)
    }
}

fn finish(notes: &mut Vec<Note>, open: [Option<Note>; 3], max_patches: usize) -> Result<Vec<(Patch, usize)>, String> {
    for n in open.into_iter().flatten() {
        notes.push(n);
    }
    let notes = &*notes;

    // Classify, then cluster on a COARSE key: program shapes and classes identify an
    // instrument; per-note quantities (pulse width, cutoff) are performance data and
    // merge into the cluster as medians (a swept bass is ONE instrument, not one
    // cluster per cutoff value).
    let mut clusters: HashMap<String, Vec<Patch>> = HashMap::new();
    for n in notes {
        if n.ctrl.is_empty() {
            continue;
        }
        let Some(p) = classify(n) else { continue };
        clusters.entry(coarse_key(&p)).or_default().push(p);
    }
    // Most used first; equal counts in key order, so the same tune always gives the same
    // list (a HashMap's own order changes from run to run).
    let mut keyed: Vec<(String, Vec<Patch>)> = clusters.into_iter().collect();
    keyed.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.0.cmp(&b.0)));
    let mut ranked: Vec<(Patch, usize)> = keyed.iter().map(|(_, members)| (merge(members), members.len())).collect();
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A header for code loaded and initialised at $1000. `play` 0 is the RSID form.
    fn header(magic: &[u8; 4], play: u16) -> Vec<u8> {
        let mut b = vec![0u8; 0x7C];
        b[0..4].copy_from_slice(magic);
        b[4..6].copy_from_slice(&2u16.to_be_bytes());
        b[6..8].copy_from_slice(&0x7Cu16.to_be_bytes());
        b[8..10].copy_from_slice(&0x1000u16.to_be_bytes());
        b[10..12].copy_from_slice(&0x1000u16.to_be_bytes());
        b[12..14].copy_from_slice(&play.to_be_bytes());
        b[14..16].copy_from_slice(&1u16.to_be_bytes());
        b[16..18].copy_from_slice(&1u16.to_be_bytes());
        b
    }

    /// One instrument, hand-assembled: every 16 calls a pulse note on voice 1 with ADSR
    /// $48A9 and pulse width $800, gate off 8 calls later.
    #[rustfmt::skip]
    const PLAY: [u8; 49] = [
        0xE6, 0x20, 0xA5, 0x20, 0x29, 0x0F, 0xD0, 0x1F, // INC $20; LDA $20; AND #$0F; BNE off
        0xA9, 0x48, 0x8D, 0x05, 0xD4,                   // LDA #$48; STA $D405
        0xA9, 0xA9, 0x8D, 0x06, 0xD4,                   // LDA #$A9; STA $D406
        0xA9, 0x00, 0x8D, 0x00, 0xD4,                   // LDA #$00; STA $D400
        0xA9, 0x1C, 0x8D, 0x01, 0xD4,                   // LDA #$1C; STA $D401
        0xA9, 0x08, 0x8D, 0x03, 0xD4,                   // LDA #$08; STA $D403
        0xA9, 0x41, 0x8D, 0x04, 0xD4, 0x60,             // LDA #$41; STA $D404; RTS
        0xC9, 0x08, 0xD0, 0x05,                         // off: CMP #$08; BNE done
        0xA9, 0x40, 0x8D, 0x04, 0xD4,                   // LDA #$40; STA $D404
        0x60,                                           // done: RTS
    ];

    /// The instrument as a PSID: play at $1020, called once a frame.
    fn psid() -> Vec<u8> {
        let mut b = header(b"PSID", 0x1020);
        let mut image = vec![0xEA; 0x20];
        image[..6].copy_from_slice(&[0xA9, 0x0F, 0x8D, 0x18, 0xD4, 0x60]); // LDA #$0F; STA $D418; RTS
        b.extend_from_slice(&image);
        b.extend_from_slice(&PLAY);
        b
    }

    /// The same instrument as an RSID: init hooks $0314, and the handler at $1010 calls
    /// the routine and leaves through the system handler.
    fn rsid() -> Vec<u8> {
        let mut b = header(b"RSID", 0);
        let mut image = vec![0xEA; 0x20];
        #[rustfmt::skip]
        let init = [
            0x78,                         // SEI
            0xA9, 0x10, 0x8D, 0x14, 0x03, // LDA #<handler; STA $0314
            0xA9, 0x10, 0x8D, 0x15, 0x03, // LDA #>handler; STA $0315
            0x58, 0x60,                   // CLI; RTS
        ];
        image[..init.len()].copy_from_slice(&init);
        image[0x10..0x16].copy_from_slice(&[0x20, 0x20, 0x10, 0x4C, 0x31, 0xEA]); // JSR $1020; JMP $EA31
        b.extend_from_slice(&image);
        b.extend_from_slice(&PLAY);
        b
    }

    #[test]
    fn one_instrument_comes_out_as_one_patch() {
        let ranked = extract(&psid(), 0, 4.0, 8).unwrap();
        assert_eq!(ranked.len(), 1);
        let (patch, notes) = &ranked[0];
        // 200 frames, a note every 16.
        assert_eq!(*notes, 12);
        assert_eq!(patch.adsr, 0x48A9);
        assert_eq!(patch.wave.first().map(|step| step.0), Some(0x41));
        assert!(patch.to_line().starts_with("patch tone-1 48A9 41 const:800 steady"), "{}", patch.to_line());
    }

    #[test]
    fn stepping_gives_the_same_result_as_one_call() {
        let whole = extract(&psid(), 0, 4.0, 8).unwrap();
        for frames in [1, 7, 64, 1000] {
            let mut extractor = Extractor::new(&psid(), 0, 4.0, 8).unwrap();
            let mut last = 0.0;
            let mut steps = 0;
            loop {
                let progress = extractor.step(frames);
                assert!(progress >= last && progress <= 1.0, "progress went from {last} to {progress}");
                last = progress;
                steps += 1;
                if progress >= 1.0 {
                    break;
                }
                assert!(steps < 10_000, "never finished");
            }
            // 4 s is 200 frames and a little: a small step cannot finish in one call.
            assert!(frames >= 1000 || steps > 1);
            // Stepping a finished run changes nothing.
            assert_eq!(extractor.step(50), 1.0);
            assert_eq!(extractor.finish().unwrap(), whole, "steps of {frames}");
        }
    }

    #[test]
    fn finishing_early_reports_what_was_played_so_far() {
        let mut extractor = Extractor::new(&psid(), 0, 4.0, 8).unwrap();
        let progress = extractor.step(50);
        assert!(progress > 0.2 && progress < 0.3, "{progress}");
        let early = extractor.finish().unwrap();
        assert_eq!(early.len(), 1);
        // Notes start on calls 16, 32 and 48.
        assert_eq!(early[0].1, 3);
        assert_eq!(early[0].0.adsr, 0x48A9);
    }

    #[test]
    fn an_rsid_tune_is_played_through_its_own_interrupt_handler() {
        // The PSID host would never call this tune: its header has no play address.
        let ranked = extract(&rsid(), 0, 4.0, 8).unwrap();
        assert!(!ranked.is_empty());
        let (patch, notes) = &ranked[0];
        assert_eq!(patch.adsr, 0x48A9);
        assert_eq!(patch.wave.first().map(|step| step.0), Some(0x41));
        // The system interrupt runs faster than the PAL frame, so there are at least as
        // many notes as the once-a-frame PSID plays in the same time.
        assert!(*notes >= 12, "{notes}");
        // The limit on the number of patches holds here too.
        assert_eq!(extract(&rsid(), 0, 4.0, 1).unwrap().len(), 1);
    }

    #[test]
    fn a_run_ends_when_its_frames_are_used_up() {
        // No tune can stop a host's time, so the limit is lowered by hand.
        let mut extractor = Extractor::new(&psid(), 0, 4.0, 8).unwrap();
        let allowed = extractor.frames_left;
        // The limit is out of reach for a real run: 4 s is 201 PAL frames.
        assert!(allowed > 4000);
        extractor.frames_left = 20;
        assert_eq!(extractor.step(u32::MAX), 1.0);
        assert_eq!(extractor.player.machine_time(), 20 * crate::PAL_FRAME_CYCLES);
        assert_eq!(extractor.frames_left, 0);
        // What was played is still reported: one note, started on call 16.
        let ranked = extractor.finish().unwrap();
        assert_eq!((ranked.len(), ranked[0].1), (1, 1));

        // A whole run uses far fewer frames than it is allowed.
        let mut extractor = Extractor::new(&psid(), 0, 4.0, 8).unwrap();
        while extractor.step(64) < 1.0 {}
        assert_eq!(allowed - extractor.frames_left, 201);
    }

    #[test]
    fn a_file_that_is_not_a_tune_is_an_error() {
        assert!(extract(b"XXXXjunk", 0, 1.0, 8).is_err());
        assert!(Extractor::new(&[], 0, 1.0, 8).is_err());
    }
}
