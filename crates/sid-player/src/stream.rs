//! A tune as a pull stream of samples: the tune host, the chip, the resampler and the C64
//! output path behind one `render` call. The front ends that play in real time (the
//! terminal player, the browser build) use this; offline tools render a whole trace.

use crate::psid::Video;
use crate::Tune;
use sid_core::analog::OutputPath;
use sid_core::{ChipModel, SidRunner};
use std::collections::VecDeque;

/// How far ahead of the rendered audio the tune's code is run, in chip cycles. Writes
/// must be queued before the runner reaches their cycle.
const LOOKAHEAD: u64 = 4096;

/// The register state after one call of the tune's play routine.
#[derive(Clone, Copy)]
pub struct Frame {
    /// Machine cycle the call started at: the chip's cycle too, unless the speed was
    /// changed ([TuneStream::set_speed]), and then tune time ([TuneStream::tune_seconds]).
    pub cycle: u64,
    /// The 25 writable registers as last written: the first chip's, when there are more.
    pub regs: [u8; 25],
    /// The same for the tune's second and third chip; zeros where it has none.
    pub extra_regs: [[u8; 25]; 2],
    /// Sample playback through the volume register during this call: how many times the
    /// volume nibble changed, and the lowest and highest value it took. A tune playing
    /// digitized sound changes it thousands of times a second; ordinary music, rarely.
    pub volume_changes: u16,
    pub volume_min: u8,
    pub volume_max: u8,
}

impl Frame {
    /// Enough volume changes in one call to be sample playback, not a fade.
    pub fn has_samples(&self) -> bool {
        self.volume_changes >= 8
    }
}

/// What a front end shows about the loaded tune.
#[derive(Clone)]
pub struct Info {
    pub name: String,
    pub author: String,
    pub released: String,
    pub songs: u32,
    /// The selected song, 0-based.
    pub subsong: u32,
    /// "psid" or "rsid": which host the file needed.
    pub host: &'static str,
    /// Play-routine calls per second at load time (CIA-timed tunes may change it).
    pub play_hz: u64,
    /// The machine the tune plays on: its clock is what [Frame::cycle] counts and what
    /// turns a frequency register into Hz.
    pub video: Video,
    /// The chip the stream renders with: the first, when the file has more.
    pub model: ChipModel,
    /// The models of the second and third chip, when the file has them.
    pub extra_models: Vec<ChipModel>,
    /// The chip the file's header asks for, if it names one ([crate::psid::Psid::model]).
    pub header_model: Option<ChipModel>,
    /// How many SID chips the file is written for ([crate::psid::Psid::sids]). The stream plays them
    /// all, summed to one channel ([crate::chip_mix_gain]).
    pub sids: u32,
}

/// The slowest and fastest [TuneStream::set_speed], in percent.
pub const SPEED_MIN: u32 = 25;
pub const SPEED_MAX: u32 = 800;

pub struct TuneStream {
    tune: Tune,
    runner: SidRunner,
    /// The second and third chip, and the buffer each is rendered into before the sum.
    extra: Vec<SidRunner>,
    scratch: Vec<f32>,
    path: OutputPath,
    rate: u64,
    clock: u64,
    samples: u64,
    regs: [u8; 25],
    extra_regs: [[u8; 25]; 2],
    stopped: Option<String>,
    info: Info,
    /// The mapping from machine cycles to chip cycles ([TuneStream::chip_cycle]): one
    /// stretch per speed set, the last one in force, those the sound has left behind
    /// dropped. Never empty.
    stretches: VecDeque<Stretch>,
}

/// From `machine`, heard at `chip`, the tune's code runs at `speed` percent.
#[derive(Clone, Copy)]
struct Stretch {
    machine: u64,
    chip: u64,
    speed: u64,
}

impl TuneStream {
    /// Load `bytes` (a .sid file). `subsong` is 0-based; `None` selects the tune's own
    /// start song. The machine is the one the file's header names ([crate::psid::Psid::video]).
    pub fn new(bytes: &[u8], subsong: Option<u32>, model: ChipModel, rate: u32) -> Result<Self, String> {
        Self::with_video(bytes, subsong, model, rate, None)
    }

    /// [TuneStream::new] on a machine of the caller's choice; `None` is the header's.
    /// Every chip of the tune is a `model`.
    pub fn with_video(bytes: &[u8], subsong: Option<u32>, model: ChipModel, rate: u32, video: Option<Video>) -> Result<Self, String> {
        Self::with_models(bytes, subsong, Some(model), rate, video)
    }

    /// [TuneStream::with_video] with the chips the caller names or the header does:
    /// `None` gives each chip the model the header asks for it, the 8580 where it names
    /// none for the first, and the first's where it names none for another.
    pub fn with_models(bytes: &[u8], subsong: Option<u32>, model: Option<ChipModel>, rate: u32, video: Option<Video>) -> Result<Self, String> {
        if !(8000..=192_000).contains(&rate) {
            return Err(format!("unsupported sample rate {rate}"));
        }
        let head = Tune::header_of(bytes)?;
        let sub = subsong.unwrap_or(head.start_song.saturating_sub(1));
        let video = video.unwrap_or(head.video);
        let tune = Tune::load_as(bytes, sub, video)?;
        let first = model.or(head.model).unwrap_or(ChipModel::Mos8580);
        let extra_models: Vec<ChipModel> = head.extra_sids.iter().map(|chip| model.or(chip.1).unwrap_or(first)).collect();
        let model = first;
        // The header's text fields are Latin-1 (the SID file format says so); decode them
        // from the raw bytes, since the parsed header went through a lossy UTF-8 read.
        let field = |o: usize| -> String {
            if head.mus {
                // Not a SID file: the header made for it has the text.
                return [&head.name, &head.author, &head.released][(o - 0x16) / 0x20].clone();
            }
            bytes[o..o + 32].iter().take_while(|&&b| b != 0).map(|&b| if b < 0x20 { ' ' } else { b as char }).collect()
        };
        let info = Info {
            name: field(0x16),
            author: field(0x36),
            released: field(0x56),
            songs: tune.header().songs,
            subsong: sub,
            host: match tune {
                Tune::Psid(_) => "psid",
                Tune::Rsid(_) => "rsid",
                Tune::Mus(_) if head.sids > 1 => "mus, six voices (assumed)",
                Tune::Mus(_) => "mus",
                Tune::Basic(_) => "basic",
            },
            // To the nearest whole number: an NTSC frame is 59.83 a second, a Sidplayer
            // call 60.00, and neither is 59.
            play_hz: (video.clock_hz() as u64 + tune.frame_cycles().max(1) / 2) / tune.frame_cycles().max(1),
            video,
            model,
            extra_models: extra_models.clone(),
            header_model: head.model,
            sids: head.sids,
        };
        // The host turns the volume on ahead of the tune (PSID_DEFAULT_VOLUME). Heard
        // from the start that is a thump, so playback begins as if it had long been on.
        // A `.MUS` file's player sets its own volume in its first call: settled there.
        let on = if head.mus { crate::mus_host::START_VOLUME } else { crate::PSID_DEFAULT_VOLUME };
        let mut runner = SidRunner::with_clock(model, rate, video.clock_hz());
        runner.start_settled(on);
        let extra = extra_models
            .iter()
            .map(|&model| {
                let mut runner = SidRunner::with_clock(model, rate, video.clock_hz());
                runner.start_settled(on);
                runner
            })
            .collect();
        Ok(TuneStream {
            tune,
            runner,
            extra,
            scratch: Vec::new(),
            path: OutputPath::c64(rate as f64),
            rate: rate as u64,
            clock: video.clock_hz() as u64,
            samples: 0,
            regs: [0; 25],
            extra_regs: [[0; 25]; 2],
            stopped: None,
            info,
            stretches: VecDeque::from([Stretch { machine: 0, chip: 0, speed: 100 }]),
        })
    }

    pub fn info(&self) -> &Info {
        &self.info
    }

    /// Seconds of audio rendered so far.
    pub fn seconds(&self) -> f64 {
        self.samples as f64 / self.rate as f64
    }

    /// The envelope level of each voice, 0..=255, after the last sample rendered; before
    /// the first, the chip's power-on levels. For display.
    ///
    /// This is the chip's state, not the tune's code's, which runs up to [LOOKAHEAD]
    /// cycles and a play call ahead: [Frame::regs] is ahead of the sound, this is not.
    /// Once the code has stopped it stays at the last levels.
    pub fn envelopes(&self) -> [u8; 3] {
        std::array::from_fn(|voice| self.runner.sid().envelope(voice))
    }

    /// OSC3 and ENV3 as the chip has them after the last sample rendered: what a read of
    /// `$D41B` and `$D41C` would give there. For display, and like
    /// [TuneStream::envelopes] it is the sound's state, behind [Frame::regs].
    pub fn osc3_env3(&self) -> (u8, u8) {
        (self.runner.sid().read(0x1B), self.runner.sid().read(0x1C))
    }

    /// Leave voices out of the mix: bit 0 is voice 1, a set bit is muted. Bits 3 to 5 are
    /// the second chip's voices and 6 to 8 the third's. A muted voice still runs, so it
    /// still modulates its neighbour and still feeds OSC3 and ENV3.
    pub fn set_muted(&mut self, voices: u16) {
        self.runner.set_muted(voices as u8 & 0x07);
        for (index, runner) in self.extra.iter_mut().enumerate() {
            runner.set_muted((voices >> (3 * (index + 1))) as u8 & 0x07);
        }
    }

    /// Run the tune's code at `percent` of its speed, clamped to [SPEED_MIN]..=[SPEED_MAX];
    /// 100 is normal. The chip keeps its own clock: the tune's writes are moved closer
    /// together or further apart, nothing is resampled. So pitch and envelope rates stay
    /// and notes get shorter or longer. Away from 100:
    ///
    /// - samples played through the volume register change pitch;
    /// - what depends on the exact cycles between two writes (a hard restart, the
    ///   envelope's delay bug) can come out differently;
    /// - the tune's own reads of OSC3 and ENV3 follow machine time, not the chip heard.
    ///
    /// Code already run ahead of the sound (up to [LOOKAHEAD] and a play call) keeps
    /// the speed it was run at, so a change is heard that much later: 80 ms after the
    /// slowest speed on a 50 Hz tune, a few milliseconds after the fastest.
    pub fn set_speed(&mut self, percent: u32) {
        let speed = percent.clamp(SPEED_MIN, SPEED_MAX) as u64;
        let last = *self.stretches.back().unwrap();
        if speed == last.speed {
            return;
        }
        // From where the code has got to, so that chip time never goes back.
        let machine = self.tune.machine_time();
        if machine == last.machine {
            self.stretches.back_mut().unwrap().speed = speed;
        } else {
            self.stretches.push_back(Stretch { machine, chip: self.chip_cycle(machine), speed });
        }
    }

    pub fn speed(&self) -> u32 {
        self.stretches.back().unwrap().speed as u32
    }

    /// Seconds of the tune heard so far: where in the tune the last sample rendered
    /// is. [TuneStream::seconds] while the speed was never changed. [Frame::cycle] is on
    /// this clock.
    pub fn tune_seconds(&self) -> f64 {
        let chip = self.samples as f64 * self.clock as f64 / self.rate as f64;
        let stretch = self.stretches.iter().rev().find(|stretch| stretch.chip as f64 <= chip).unwrap_or(&self.stretches[0]);
        (stretch.machine as f64 + (chip - stretch.chip as f64).max(0.0) * stretch.speed as f64 / 100.0) / self.clock as f64
    }

    /// The chip cycle a machine cycle is heard at, for code run now. The identity
    /// until the speed is first changed.
    fn chip_cycle(&self, machine: u64) -> u64 {
        let stretch = self.stretches.back().unwrap();
        stretch.chip + machine.saturating_sub(stretch.machine) * 100 / stretch.speed
    }

    /// Run the tune's code far enough to cover `out`, then render it. Appends one
    /// [Frame] per play-routine call made on the way. Once the tune's code has stopped
    /// (a runaway, an unimplemented opcode) this returns the reason, every time.
    pub fn render(&mut self, out: &mut [f32], frames: &mut Vec<Frame>) -> Result<(), String> {
        if let Some(e) = &self.stopped {
            return Err(e.clone());
        }
        // Loop on machine time, never a frame count: CIA-timed songs retune their rate
        // while playing.
        let target = (self.samples + out.len() as u64) * self.clock / self.rate + LOOKAHEAD;
        while self.chip_cycle(self.tune.machine_time()) < target {
            let cycle = self.tune.machine_time();
            match self.tune.play_frame() {
                Ok(writes) => {
                    let start = self.regs[24] & 0x0F;
                    let (mut changes, mut min, mut max) = (0u16, start, start);
                    for w in writes {
                        self.runner.enqueue(self.chip_cycle(w.cycle), w.addr, w.val);
                        if (w.addr as usize) < 25 {
                            if w.addr == 24 && w.val & 0x0F != self.regs[24] & 0x0F {
                                changes = changes.saturating_add(1);
                                min = min.min(w.val & 0x0F);
                                max = max.max(w.val & 0x0F);
                            }
                            self.regs[w.addr as usize] = w.val;
                        }
                    }
                    if !self.extra.is_empty() {
                        for (chip, w) in self.tune.take_extra_writes() {
                            let cycle = self.chip_cycle(w.cycle);
                            self.extra[chip as usize - 1].enqueue(cycle, w.addr, w.val);
                            if (w.addr as usize) < 25 {
                                self.extra_regs[chip as usize - 1][w.addr as usize] = w.val;
                            }
                        }
                    }
                    frames.push(Frame { cycle, regs: self.regs, extra_regs: self.extra_regs, volume_changes: changes, volume_min: min, volume_max: max });
                }
                Err(e) => {
                    self.stopped = Some(e.clone());
                    return Err(e);
                }
            }
        }
        self.runner.process(out);
        if !self.extra.is_empty() {
            if self.scratch.len() < out.len() {
                self.scratch.resize(out.len(), 0.0);
            }
            let gain = crate::chip_mix_gain(1 + self.extra.len());
            for runner in &mut self.extra {
                let scratch = &mut self.scratch[..out.len()];
                runner.process(scratch);
                for (sum, sample) in out.iter_mut().zip(scratch.iter()) {
                    *sum += *sample;
                }
            }
            for sum in out.iter_mut() {
                *sum *= gain;
            }
        }
        self.path.process_buf(out);
        self.samples += out.len() as u64;
        // The stretches the sound has passed: all but the last one begun.
        let chip = self.samples * self.clock / self.rate;
        while self.stretches.len() > 1 && self.stretches[1].chip <= chip {
            self.stretches.pop_front();
        }
        Ok(())
    }
}
