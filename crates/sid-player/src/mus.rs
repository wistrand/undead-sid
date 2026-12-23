//! COMPUTE!'s Enhanced Sidplayer music (`.MUS`) played call by call: what the player
//! writes to the SID for a file, as the 25 registers after each of its calls and the
//! cycles to the next.
//!
//! Every rule here was measured in the sibling project `undead-sid-mus`, which runs the
//! player as an opaque program and owns the rules in its `agent_docs/findings.md`.
//! Nothing comes from the player's code, and nothing here may: a rule changes as a
//! finding there first, then here, then by that project's check of this module against
//! the player. This file was that project's `src/model.rs` until 2026-12-23.
//!
//! A command with no measured rule makes [Player::step] return [Unmodelled]: never a
//! guess.


pub const REGS: usize = 25;

/// The top octave's frequency values, C to B (findings: "Pitch").
const TOP: [u16; 12] = [34334, 36376, 38539, 40830, 43258, 45830, 48556, 51443, 54502, 57743, 61176, 64814];
/// The cutoff `AUT` derives from a semitone, before the octave's 20 (findings: "AUT").
const AUT_BASE: [u8; 12] = [0, 2, 3, 5, 7, 8, 10, 12, 13, 15, 17, 18];
const LETTER: [i32; 8] = [0, 0, 2, 4, 5, 7, 9, 11];

#[derive(Debug)]
pub struct Unmodelled(pub String);

/// A duration the player refuses: it stops every voice where the note would start.
struct Illegal;

/// The triangle of `VDP`/`VRT` and `PVD`/`PVR`.
#[derive(Clone, Copy)]
struct Triangle {
    set_depth: u8,
    set_rate: u8,
    depth: i32,
    rate: i32,
    offset: i32,
    position: i32,
    direction: i32,
}

impl Triangle {
    fn new() -> Self {
        Triangle { set_depth: 0, set_rate: 0, depth: 0, rate: 0, offset: 0, position: 0, direction: 1 }
    }

    /// The depth command. Depth 0 puts the triangle back to its start at once,
    /// whatever else is going on (a glide, a rest, a later depth command in the same call).
    fn set_depth(&mut self, depth: u8) {
        self.set_depth = depth;
        if depth == 0 {
            *self = Triangle { set_rate: self.set_rate, ..Triangle::new() };
        }
    }

    fn step(&mut self, event_starts: bool) {
        if self.set_depth == 0 || event_starts {
            return;
        }
        if self.position == 0 {
            self.depth = self.set_depth as i32;
            self.rate = if self.set_rate == 0 { 256 } else { self.set_rate as i32 };
        }
        self.offset += self.direction * self.depth;
        self.position += self.direction;
        if self.position.abs() == self.rate {
            self.direction = -self.direction;
        }
    }
}

/// A voice's command stream. Shared, not borrowed, so that a [Player] owns what it plays.
type Stream = std::sync::Arc<[u8]>;

struct Voice {
    /// Where the voice reads: a stream (its own, or another voice's inside a phrase
    /// defined there) and a place in it.
    stream: Stream,
    at: usize,
    /// `HED`: where the repeat starts, and how many more times it is to play.
    head: (Stream, usize),
    repeats: u8,
    /// One entry per phrase being played: where to go on after its `END`, or None
    /// for a phrase being defined (played where it stands).
    stack: Vec<Option<(Stream, usize)>>,
    halted: bool,
    /// Jiffies left of the note or rest, and those it has run.
    left: u32,
    run: u32,
    resting: bool,
    tied: bool,
    gate: bool,
    wave: u8,
    sync: bool,
    ring: bool,
    attack_decay: u8,
    sustain_release: u8,
    width: u16,
    release_point: u32,
    hold: u32,
    vibrato: Triangle,
    pulse_vibrato: Triangle,
    portamento: u16,
    gliding: bool,
    target: u16,
    frequency: u16,
    auto: i8,
    /// `P&V`: the vibrato runs on through a glide.
    with_glide: bool,
    /// `P-S` and what it has added to the width since the note started.
    pulse_sweep: i8,
    width_now: u16,
    /// `F-S`, and the value this voice's own `F-C` last gave: a note of a voice that
    /// sweeps starts the cutoff from there.
    filter_sweep: i8,
    cutoff_set: u8,
    /// `SRC`, `DST`, `SCA`.
    /// `TPS`, what `RTP` has added since, and `DTN`.
    /// `UTV`.
    utility: u32,
    transpose: i32,
    relative: i32,
    detune: u16,
    /// The call `HLT` was read in.
    halted_in: usize,
    source: u8,
    destination: u8,
    scale: i8,
}

struct Shared {
    /// `DEF`: where each phrase starts, in which stream.
    phrases: [Option<(Stream, usize)>; 24],
    whole: u32,
    /// `UTL`.
    utility: u32,
    /// Cycles between calls, as `JIF` last set it.
    period: u32,
    volume: u8,
    resonance: u8,
    external: bool,
    through: [bool; 3],
    mode: u8,
    three_off: bool,
    /// The 11-bit cutoff.
    cutoff: u16,
    lfo: Lfo,
    /// An illegal duration was met: nothing plays on.
    stopped: bool,
}

/// What the `AUT` base gets for the octave, for a transposed note in octaves 8 to 15.
const AUT_ABOVE: [u8; 8] = [99, 145, 200, 192, 156, 157, 192, 23];

/// The pitch of a note byte moved by `transpose` half steps: its frequency register
/// and its `AUT` base. Outside octaves 0 to 7 both are as measured (`tps-range`): the
/// frequency keeps halving below and stays in octave 7 above, the base follows no rule
/// that is of use.
fn pitch(note: u8, transpose: i32) -> Result<(u16, u8), Unmodelled> {
    let letter = (note & 7) as usize;
    let octave = 7 - ((note >> 3) & 7) as i32;
    let accidental = match note >> 6 {
        1 => 1,
        2 => 0,
        3 => -1,
        // A double sharp on C, D, F and G, a double flat on E, A and B.
        _ => if matches!(letter, 3 | 6 | 7) { -2 } else { 2 },
    };
    let s = 12 * octave + LETTER[letter] + accidental + transpose;
    let (octave, semitone) = (s.div_euclid(12), s.rem_euclid(12) as usize);
    match octave {
        -8..=-1 => Ok((TOP[semitone] >> (7 - octave), AUT_BASE[semitone] + AUT_BASE[(-octave - 1) as usize])),
        0..=7 => Ok((TOP[semitone] >> (7 - octave), (20 * octave) as u8 + AUT_BASE[semitone])),
        8..=15 => Ok((TOP[semitone], AUT_BASE[semitone].wrapping_add(AUT_ABOVE[(octave - 8) as usize]))),
        _ => Err(Unmodelled(format!("a note transposed to octave {octave}"))),
    }
}

/// Jiffies of a duration byte at `whole` jiffies to the whole note, with the utility
/// duration and the voice's own. The tie bit is not looked at here.
fn jiffies(duration: u8, whole: u32, utility: u32, utility_voice: u32) -> Result<u32, Illegal> {
    let (dot, high) = (duration & 0x20 != 0, duration & 0x80 != 0);
    let (numerator, divisor) = match (duration >> 2) & 7 {
        // The utility durations: bit 5 chooses the voice's own, bit 7 does nothing.
        1 => return Ok(if dot { utility_voice } else { utility }),
        // The 64th: bit 5 does nothing, bit 7 makes it a triplet.
        0 => (if high { 2 } else { 3 }, 3 * 64),
        code => {
            let divisor = 1 << (code - 2);
            match (dot, high) {
                (false, false) => (4, 4 * divisor),
                (true, false) => (6, 4 * divisor),
                (true, true) => (7, 4 * divisor),
                // A triplet: two thirds.
                (false, true) => (8, 12 * divisor),
            }
        }
    };
    let total = whole * numerator;
    if total % divisor != 0 || total / divisor > 256 {
        return Err(Illegal);
    }
    Ok(total / divisor)
}

/// The 25 registers after each of the first `calls` calls of the player, the first
/// being the one before any note starts.
pub fn predict(mus: &[u8], calls: usize) -> Result<Vec<[u8; REGS]>, Unmodelled> {
    predict_logged(mus, calls).map(|(regs, _)| regs)
}

/// One line of the log: the call, the voice (0 to 2), and the bytes of the commands and
/// of the note or rest that the voice took in that call.
pub type Event = (usize, usize, Vec<u8>);

/// [predict], with what each voice read from its stream and when.
pub fn predict_logged(mus: &[u8], calls: usize) -> Result<(Vec<[u8; REGS]>, Vec<Event>), Unmodelled> {
    predict_reading(mus, calls, None).map(|(regs, log, _)| (regs, log))
}

/// The player's own interrupt period in cycles, on either clock, and what one unit of
/// `JIF` adds to it.
pub const PERIOD: u32 = 17046;
pub const PERIOD_STEP: u32 = 64;

/// The flag location (`$C001`) after each call, from the log of `predict_reading`.
/// 0 from the start routine on. A `FLG` sets it in the call the voice reads it in, which
/// is one call before the registers show the note read with it: so the value after call
/// n is that of the last `FLG` read up to call n + 1 in the model's count. Of several in
/// one call the last read counts: later in the stream, then the higher voice.
pub fn flags(log: &[Event], calls: usize) -> Vec<u8> {
    let mut out = vec![0u8; calls];
    let mut value = 0;
    let mut events = log.iter().peekable();
    for (n, slot) in out.iter_mut().enumerate() {
        while let Some((call, _, bytes)) = events.peek() {
            if *call > n + 1 {
                break;
            }
            for pair in bytes.chunks(2).filter(|p| p[0] == 0x46) {
                value = pair[1];
            }
            events.next();
        }
        *slot = value;
    }
    out
}

/// [predict_logged] for a song that may use `SRC` 1 or 2: `read(call)` is what OSC3
/// and ENV3 read as during that call. Without it such a song has no prediction, the
/// values being the chip's.
///
/// The third part is, per call, the cycles from that call to the next.
#[allow(clippy::type_complexity)]
pub fn predict_reading(mus: &[u8], calls: usize, read: Option<&dyn Fn(usize) -> (u8, u8)>) -> Result<(Vec<[u8; REGS]>, Vec<Event>, Vec<u32>), Unmodelled> {
    let mut player = Player::new(mus)?;
    let (mut out, mut log, mut periods) = (Vec::with_capacity(calls), Vec::new(), Vec::with_capacity(calls));
    for call in 0..calls {
        let step = player.step(read.map(|read| read(call.saturating_sub(1))))?;
        out.push(step.regs);
        periods.push(step.period);
        log.extend(step.events.into_iter().map(|(voice, bytes)| (call, voice, bytes)));
    }
    Ok((out, log, periods))
}

/// What one call of the player leaves.
pub struct Step {
    /// The 25 registers after the call.
    pub regs: [u8; REGS],
    /// The cycles from this call to the next.
    pub period: u32,
    /// Per voice that read from its stream in this call: the voice (0 to 2) and the
    /// bytes of the commands and of the note or rest it took.
    pub events: Vec<(usize, Vec<u8>)>,
    /// The value of the last `FLG` read in this call, if any. The player shows it in
    /// its flag location one call before the registers of this step (see [flags]).
    pub flag: Option<u8>,
}

/// The measured rules, one call at a time. The first step is the call before any note
/// starts. [predict] and its siblings run on this.
pub struct Player {
    voices: Vec<Voice>,
    shared: Shared,
    call: usize,
    last: [u8; REGS],
    period: u32,
}

impl Player {
    /// `mus` is a whole `.MUS` file, load address included. The streams are copied.
    pub fn new(mus: &[u8]) -> Result<Self, Unmodelled> {
        if mus.len() < 8 {
            return Err(Unmodelled("a file too short to be a .MUS".into()));
        }
        let length = |i: usize| u16::from_le_bytes([mus[2 + 2 * i], mus[3 + 2 * i]]) as usize;
        if 8 + length(0) + length(1) + length(2) > mus.len() {
            return Err(Unmodelled("voice lengths past the end of the file".into()));
        }
        let mut start = 8;
        let voices: Vec<Voice> = (0..3)
            .map(|i| {
                let stream: Stream = mus[start..start + length(i)].into();
                start += length(i);
            Voice {
                head: (stream.clone(), 0),
                stream,
                at: 0,
                repeats: 0,
                stack: Vec::new(),
                halted: false,
                left: 0,
                run: 0,
                resting: true,
                tied: false,
                gate: false,
                wave: 4,
                sync: false,
                ring: false,
                attack_decay: 0x20,
                sustain_release: 0xF5,
                width: 2048,
                release_point: 4,
                hold: 0,
                vibrato: Triangle::new(),
                pulse_vibrato: Triangle::new(),
                portamento: 0,
                gliding: false,
                target: 0,
                frequency: 0,
                auto: 0,
                with_glide: false,
                pulse_sweep: 0,
width_now: 2048,
                filter_sweep: 0,
                cutoff_set: 0,
                utility: 1,
                transpose: 0,
                relative: 0,
                detune: 0,
                halted_in: usize::MAX,
                source: 0,
                destination: 0,
                scale: 0,
            }
            })
            .collect();
        let shared = Shared { phrases: std::array::from_fn(|_| None), whole: 144, utility: 12, period: PERIOD, volume: 8, resonance: 0, external: true, through: [false; 3], mode: 0, three_off: false, cutoff: 0, stopped: false, lfo: Lfo { pulse: false, up: true, value: 0, left: 0, rate_up: 0, rate_down: 0, max: 255 } };
        let period = shared.period;
        Ok(Player { voices, shared, call: 0, last: [0; REGS], period })
    }

    /// Whether the song is over: every voice has halted, or the player has stopped.
    /// The registers stay as they are from then on.
    pub fn ended(&self) -> bool {
        self.shared.stopped || (self.call > 0 && self.voices.iter().all(|v| v.halted))
    }

    /// One call. `before` is what OSC3 and ENV3 read as during the call before this
    /// one; without it a song using `SRC` 1 or 2 has no prediction.
    pub fn step(&mut self, before: Option<(u8, u8)>) -> Result<Step, Unmodelled> {
        let call = self.call;
        self.call += 1;
        // A `JIF` read in this call shows from the next call's period on: the one
        // running is not cut short. One read in the call the song ends in is not
        // taken up at all.
        let period = self.period;
        let mut events = Vec::new();
        // Voice by voice: a voice due for it reads on in its stream, then moves.
        for (index, voice) in self.voices.iter_mut().enumerate() {
            if call == 0 || voice.halted || self.shared.stopped {
                continue;
            }
            let mut starts = false;
            if voice.left == 0 {
                let mut read = Vec::new();
                starts = next_event(voice, index, &mut self.shared, &mut read)?;
                events.push((index, read));
            }
            if voice.halted || self.shared.stopped {
                voice.halted_in = call;
                continue;
            }
            let note_starts = starts && !voice.resting;
            let gliding = voice.gliding;
            if !starts && voice.gliding {
                glide(voice);
            }
            // The vibrato stands still through a glide and through a rest, unless `P&V`
            // is on. The pulse vibrato and the sweeps stand still through a rest.
            if voice.with_glide || (!gliding && !voice.resting) {
                voice.vibrato.step(starts);
            }
            // The pulse vibrato stands still through a rest, unless `P&V` is on.
            // The sweeps themselves take one step in every call of a note but its first.
            if !voice.resting || voice.with_glide {
                voice.pulse_vibrato.step(starts);
            }
            if !voice.resting && !starts {
                voice.width_now = voice.width_now.wrapping_add(voice.pulse_sweep as i16 as u16);
                self.shared.cutoff = self.shared.cutoff.wrapping_add(voice.filter_sweep as i16 as u16) & 0x7FF;
            }
            // The gate: set in the call a note starts in, whatever its length. After
            // that, released when no more than the release point is left, once the hold
            // time has run. A release point of 0 and a tied note never release.
            if note_starts {
                voice.gate = true;
            } else if !voice.resting {
                let release = voice.release_point != 0 && !voice.tied && voice.left <= voice.release_point && voice.run >= voice.hold;
                voice.gate = !release;
            }
            voice.left -= 1;
            voice.run += 1;
        }
        let flag = events.iter().flat_map(|(_, bytes): &(usize, Vec<u8>)| bytes.chunks(2)).filter(|p| p[0] == 0x46).last().map(|p| p[1]);
        // An illegal duration: the registers stay as the call before left them.
        // The same once the last voice has halted: nothing is written any more.
        if self.shared.stopped || (call > 0 && self.voices.iter().all(|v| v.halted)) {
            self.shared.period = period;
            return Ok(Step { regs: self.last, period, events, flag });
        }
        self.period = self.shared.period;
        if call > 0 {
            self.shared.lfo.step();
        }
        let mut regs = [0u8; REGS];
        let mut cutoff = self.shared.cutoff;
        for (index, voice) in self.voices.iter().enumerate() {
            let at = 7 * index;

            let number = match (voice.destination, voice.source) {
                (0, _) => 0,
                (_, 0) => self.shared.lfo.value,
                (_, source) => match before {
                    // The value is the one read during the call before.
                    Some(values) => {
                        if source == 1 { values.0 } else { values.1 }
                    }
                    None => return Err(Unmodelled("SRC 1 or 2 without the values read from the chip".into())),
                },
            };
            let add = scaled(number, voice.scale);
            let mut frequency = voice.frequency.wrapping_add(voice.vibrato.offset as u16);
            // All 16 bits are written; the chip ignores the top four.
            let mut width = voice.width_now.wrapping_add(voice.pulse_vibrato.offset as u16);
            match voice.destination {
                1 => frequency = frequency.wrapping_add(add),
                2 => width = width.wrapping_add(add),
                3 => cutoff = self.shared.cutoff.wrapping_add(add) & 0x7FF,
                _ => {}
            }
            // A voice that has halted is not written again: its registers stay. Its
            // modulation of the cutoff goes on.
            let wave = if voice.wave == 0 { 0x80 } else { voice.wave << 4 };
            let control = wave | (voice.ring as u8) << 2 | (voice.sync as u8) << 1 | voice.gate as u8;
            if voice.halted && call > 0 {
                regs[at..at + 7].copy_from_slice(&self.last[at..at + 7]);
                // Only the control register still takes what was set before `HLT`.
                if voice.halted_in == call {
                    regs[at + 4] = control;
                }
                continue;
            }
            regs[at] = frequency as u8;
            regs[at + 1] = (frequency >> 8) as u8;
            regs[at + 2] = width as u8;
            regs[at + 3] = (width >> 8) as u8;
            regs[at + 4] = control;
            regs[at + 5] = voice.attack_decay;
            regs[at + 6] = voice.sustain_release;
        }
        regs[0x15] = (cutoff & 7) as u8;
        regs[0x16] = (cutoff >> 3) as u8;
        regs[0x17] = self.shared.resonance << 4 | (self.shared.external as u8) << 3 | (self.shared.through[2] as u8) << 2 | (self.shared.through[1] as u8) << 1 | self.shared.through[0] as u8;
        regs[0x18] = (self.shared.three_off as u8) << 7 | self.shared.mode << 4 | self.shared.volume;
        self.last = regs;
        Ok(Step { regs, period, events, flag })
    }
}

/// The software waveform: one for the three voices.
struct Lfo {
    pulse: bool,
    up: bool,
    value: u8,
    /// Pulse: calls left at the present level. 0: the level is due to change.
    left: u8,
    rate_up: u8,
    rate_down: u8,
    max: u8,
}

impl Lfo {
    /// `LFO`, either value: the waveform starts again from 0.
    fn restart(&mut self, pulse: bool) {
        *self = Lfo { pulse, up: true, value: 0, left: 0, ..*self };
    }

    fn step(&mut self) {
        if self.pulse {
            if self.left == 0 {
                self.up = !self.up;
                let rate = if self.up { self.rate_up } else { self.rate_down };
                self.left = if rate == 0 { 32 } else { rate };
                self.value = if self.up { self.max } else { 0 };
            }
            self.left -= 1;
            return;
        }
        let (up, down) = (self.rate_up, self.rate_down);
        if up == 0 && down == 0 {
            return;
        }
        // A rate of 0 one way: the value only moves the other way, and jumps across
        // at the end.
        // A rate of 0 one way: the value moves the other way for as long as that
        // lasts, and jumps across at the end. The direction itself is kept, and is
        // set anew by such a jump.
        let rising = if up == 0 { false } else if down == 0 { true } else { self.up };
        if rising {
            let next = self.value as u16 + up as u16;
            if next <= self.max as u16 {
                self.value = next as u8;
            } else if down == 0 {
                self.value = 0;
                self.up = true;
            } else {
                self.up = false;
                self.value = self.value.wrapping_sub(down);
            }
        } else if self.value >= down {
            self.value -= down;
        } else if up == 0 {
            self.value = self.max;
            self.up = false;
        } else {
            self.up = true;
            self.value = up;
        }
    }
}

/// `SCA`: the modulation number doubled or halved that many times.
fn scaled(value: u8, scale: i8) -> u16 {
    if scale >= 0 { (value as u16) << scale } else { (value as u16) >> -scale }
}

fn glide(voice: &mut Voice) {
    let n = voice.portamento;
    if voice.frequency < voice.target {
        voice.frequency = voice.frequency.wrapping_add(n);
        if voice.frequency >= voice.target {
            voice.frequency = voice.target;
            voice.gliding = false;
        }
    } else {
        voice.frequency = voice.frequency.wrapping_sub(n);
        if voice.frequency <= voice.target {
            voice.frequency = voice.target;
            voice.gliding = false;
        }
    }
}

/// Run the voice's commands up to and including its next note or rest. Whether one
/// started (false: the voice halted).
fn next_event(voice: &mut Voice, index: usize, shared: &mut Shared, read: &mut Vec<u8>) -> Result<bool, Unmodelled> {
    loop {
        if voice.at + 2 > voice.stream.len() {
            return Err(Unmodelled("a stream that runs off its end".into()));
        }
        if read.len() > 20_000 {
            return Err(Unmodelled("a loop with no note or rest in it".into()));
        }
        let (a, b) = (voice.stream[voice.at], voice.stream[voice.at + 1]);
        voice.at += 2;
        read.extend([a, b]);
        let on = b & 0x08 != 0;
        match (a, b) {
            // The absolute set: a pitch with no duration. The next note glides from it.
            (0x00, b) if b & 7 != 0 => {
                let (frequency, _) = pitch(b, voice.transpose + voice.relative)?;
                voice.target = frequency.wrapping_add(voice.detune);
            }
            (a, b) if a & 3 == 0 => {
                voice.left = match jiffies(a, shared.whole, shared.utility, voice.utility) {
                    Ok(n) => n,
                    Err(Illegal) => {
                        shared.stopped = true;
                        voice.halted = true;
                        return Ok(false);
                    }
                };
                voice.run = 0;
                let was_tied = voice.tied;
                voice.tied = a & 0x40 != 0;
                if b & 7 == 0 {
                    // A rest ends a glide at once, on the pitch it was heading for.
                    voice.resting = true;
                    voice.gate = false;
                    voice.frequency = voice.target;
                    voice.gliding = false;
                } else {
                    let (frequency, base) = pitch(b, voice.transpose + voice.relative)?;
                    let frequency = frequency.wrapping_add(voice.detune);
                    voice.resting = false;
                    // A glide starts from the pitch of the note before, wherever a
                    // glide still running had got to.
                    voice.frequency = voice.target;
                    voice.target = frequency;
                    if voice.portamento == 0 {
                        voice.frequency = frequency;
                        voice.gliding = false;
                    } else {
                        voice.gliding = true;
                    }
                    // A note that a tie leads into does not set the cutoff again.
                    if !was_tied {
                        // A new note starts both sweeps again: the width from the
                        // `P-W` value, the cutoff (if this voice sweeps it) from the
                        // value last set.
                        if voice.pulse_sweep != 0 {
                            voice.width_now = voice.width;
                        }
                        if voice.filter_sweep != 0 {
                            shared.cutoff = (voice.cutoff_set as u16) << 3;
                        }
                        if voice.auto != 0 {
                            shared.cutoff = (base.wrapping_add(voice.auto as u8) as u16) << 3;
                        }
                    }
                }
                return Ok(true);
            }
            (0x01, 0x4F) => {
                voice.halted = true;
                return Ok(false);
            }
            (0xA6, b) => {
                let (high, low) = ((b >> 4) as i32, (b & 15) as i32);
                voice.transpose = high + 84 - 12 * (low >> 1) - 95 * (low & 1);
                voice.relative = 0;
            }
            (0x2E, b) => match (b >> 3) as i32 + 25 - 12 * (b & 7) as i32 {
                0 => voice.relative = 0,
                by => voice.relative += by,
            },
            (a, b) if a & 0x0F == 0x0A => {
                let value = ((a >> 5) as u16) << 8 | b as u16;
                voice.detune = if a & 0x10 != 0 { value.wrapping_sub(2048) } else { value };
            }
            (0x3E | 0x7E | 0xBE | 0xFE, b) => {
                // Ten bits, the data byte above the first byte's top two. The sum wraps
                // at 16 bits, which is what makes 824 to 1023 the negative values.
                let value = (b as u32) << 2 | (a >> 6) as u32;
                shared.period = (PERIOD + PERIOD_STEP * value) & 0xFFFF;
            }
            (0x16, b) => shared.utility = if b == 0 { 256 } else { b as u32 },
            (0xF6, b) => voice.utility = if b == 0 { 256 } else { b as u32 },
            (0x01, 0x03) => shared.volume = (shared.volume + 1).min(15),
            (0x01, 0x0B) => shared.volume = shared.volume.saturating_sub(1),
            // Markers: nothing is written for them.
            (0x1E | 0x5E | 0x9E | 0xDE, _) | (0x46, _) | (0xB6, _) => {}
            (0x36, b) => {
                voice.head = (voice.stream.clone(), voice.at);
                voice.repeats = b;
            }
            (0x01, 0x0F) => {
                // A tail reached in another stream than its head's (inside a phrase
                // of another voice, or the head inside one): the song stops.
                if !Stream::ptr_eq(&voice.head.0, &voice.stream) {
                    // The song stops, as on an illegal duration.
                    shared.stopped = true;
                    voice.halted = true;
                    return Ok(false);
                }
                // A count of 0 repeats for ever, and so does a tail met again after
                // its repeat is done.
                if voice.repeats == 0 {
                    (voice.stream, voice.at) = voice.head.clone();
                } else {
                    voice.repeats -= 1;
                    if voice.repeats > 0 {
                        (voice.stream, voice.at) = voice.head.clone();
                    }
                }
            }
            (0x01, b) if b & 0x0F == 0x06 || b & 0x8F == 0x83 => {
                let n = if b & 0x0F == 0x06 { b >> 4 } else { 16 + ((b >> 4) & 7) };
                shared.phrases[n as usize] = Some((voice.stream.clone(), voice.at));
                if voice.stack.len() == 5 {
                    // The song stops, as on an illegal duration.
                    shared.stopped = true;
                    voice.halted = true;
                    return Ok(false);
                }
                voice.stack.push(None);
            }
            (0x01, b) if b & 0x0F == 0x02 || b & 0x8F == 0x8B => {
                let n = if b & 0x0F == 0x02 { b >> 4 } else { 16 + ((b >> 4) & 7) };
                let Some(to) = shared.phrases[n as usize].clone() else {
                    // The song stops, as on an illegal duration.
                    shared.stopped = true;
                    voice.halted = true;
                    return Ok(false);
                };
                if voice.stack.len() == 5 {
                    // The song stops, as on an illegal duration.
                    shared.stopped = true;
                    voice.halted = true;
                    return Ok(false);
                }
                voice.stack.push(Some((voice.stream.clone(), voice.at)));
                (voice.stream, voice.at) = to;
            }
            (0x01, 0x2F) => match voice.stack.pop() {
                Some(Some(back)) => (voice.stream, voice.at) = back,
                Some(None) => {}
                None => {
                    // The song stops, as on an illegal duration.
                    shared.stopped = true;
                    voice.halted = true;
                    return Ok(false);
                }
            },
            (0x01, b) if b & 0x0F == 0x00 => voice.attack_decay = voice.attack_decay & 0xF0 | b >> 4,
            (0x01, b) if b & 0x0F == 0x08 => voice.sustain_release = voice.sustain_release & 0xF0 | b >> 4,
            (0x01, b) if b & 0x87 == 0x04 => voice.attack_decay = voice.attack_decay & 0x0F | (b >> 3) << 4,
            (0x01, b) if b & 0x87 == 0x84 => voice.sustain_release = voice.sustain_release & 0x0F | ((b >> 3) & 15) << 4,
            (0x01, b) if b & 0x1F == 0x07 => voice.wave = b >> 5,
            (0x01, b) if b & 0x1F == 0x17 => shared.mode = b >> 5,
            (0x01, b) if b & 0x0F == 0x0A => shared.resonance = b >> 4,
            (0x01, b) if b & 0x0F == 0x0E => shared.volume = b >> 4,
            (0x01, 0x13 | 0x1B) => shared.through[index] = on,
            (0x01, 0x23 | 0x2B) => voice.ring = on,
            (0x01, 0x33 | 0x3B) => voice.sync = on,
            (0x01, 0x43 | 0x4B) => shared.external = on,
            (0x01, 0x53 | 0x5B) => shared.three_off = on,
            (a, b) if a & 0x0F == 0x02 => {
                voice.width = ((a >> 4) as u16) << 8 | b as u16;
                voice.width_now = voice.width;
            }
            (0x06, b) => shared.whole = if b == 0 { 256 } else { b as u32 },
            (0x0E, b) => {
                // The high 8 bits only: the low 3 stay as a sweep left them.
                voice.cutoff_set = b;
                shared.cutoff = (b as u16) << 3 | shared.cutoff & 7;
            }
            (0x56, b) => voice.pulse_sweep = b as i8,
            (0x66, b) => voice.filter_sweep = b as i8,
            (0x01, 0x73 | 0x7B) => voice.with_glide = on,
            (0x01, 0x63 | 0x6B) => shared.lfo.restart(on),
            (0x01, 0x1F | 0x3F | 0x5F) => voice.source = b >> 5,
            (0x01, 0x8F | 0xAF | 0xCF | 0xEF) => voice.destination = (b >> 5) & 3,
            (0x01, b) if b & 7 == 1 => shared.lfo.rate_up = b >> 3,
            (0x01, b) if b & 7 == 5 => shared.lfo.rate_down = b >> 3,
            (0x6E, b) if (-7..=7).contains(&(b as i8)) => voice.scale = b as i8,
            (0xE6, b) => shared.lfo.max = b,
            (0x26, b) => voice.release_point = b as u32,
            (0x4E, b) => voice.hold = b as u32,
            (0x76, b) => voice.vibrato.set_depth(b),
            (0x86, b) => voice.vibrato.set_rate = b,
            (0xC6, b) => voice.pulse_vibrato.set_depth(b),
            (0xD6, b) => voice.pulse_vibrato.set_rate = b,
            (0x96, b) => voice.auto = b as i8,
            (a, b) if a & 3 == 3 => voice.portamento = ((a >> 2) as u16) << 8 | b as u16,
            _ => return Err(Unmodelled(format!("command ${a:02X} ${b:02X}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `.MUS` file of three streams, each ended by HLT, with an empty text block.
    fn file(voices: [&[u8]; 3]) -> Vec<u8> {
        let voices = voices.map(|v| [v, &[0x01, 0x4F]].concat());
        let mut out = vec![0x00, 0x00];
        for v in &voices {
            out.extend((v.len() as u16).to_le_bytes());
        }
        for v in &voices {
            out.extend(v);
        }
        out.push(0x00);
        out
    }

    #[test]
    fn the_first_call_leaves_the_players_start_state() {
        let regs = predict(&file([&[], &[], &[]]), 1).unwrap()[0];
        for voice in 0..3 {
            let v = &regs[voice * 7..voice * 7 + 7];
            assert_eq!(v, [0x00, 0x00, 0x00, 0x08, 0x40, 0x20, 0xF5], "voice {voice}");
        }
        assert_eq!(regs[0x15..], [0x00, 0x00, 0x08, 0x08]);
    }

    #[test]
    fn a_quarter_note_at_the_start_tempo_is_gated_until_its_release_point() {
        // A quarter note A in octave 4: 144 jiffies to the whole note, so 36, and the
        // gate goes with 4 left.
        let mus = file([&[0x10, 0x80 | (7 - 4) << 3 | 6], &[], &[]]);
        let (regs, _, periods) = predict_reading(&mus, 60, None).unwrap();
        let gated: Vec<usize> = (0..regs.len()).filter(|&n| regs[n][4] & 1 != 0).collect();
        assert_eq!(gated.len(), 32, "{gated:?}");
        assert!(gated.windows(2).all(|w| w[1] == w[0] + 1));
        assert!(gated.iter().all(|&n| u16::from_le_bytes([regs[n][0], regs[n][1]]) == 7217));
        assert!(periods.iter().all(|&p| p == PERIOD));
        // The other voices never sound.
        assert!(regs.iter().all(|r| r[11] & 1 == 0 && r[18] & 1 == 0));
    }

    #[test]
    fn stepping_gives_what_predicting_gives() {
        let mus = file([&[0x10, 0x9E, 0x14, 0x98, 0x10, 0x96], &[0x0C, 0x9C], &[]]);
        let all = predict(&mus, 120).unwrap();
        let mut player = Player::new(&mus).unwrap();
        for (n, regs) in all.iter().enumerate() {
            assert_eq!(&player.step(None).unwrap().regs, regs, "call {n}");
        }
    }

    #[test]
    fn a_file_that_is_no_mus_has_no_rule() {
        assert!(Player::new(&[0, 0, 1]).is_err());
        assert!(Player::new(&[0, 0, 9, 0, 0, 0, 0, 0]).is_err());
    }
}
