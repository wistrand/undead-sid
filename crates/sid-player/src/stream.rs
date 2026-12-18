//! A tune as a pull stream of samples: the tune host, the chip, the resampler and the C64
//! output path behind one `render` call. The front ends that play in real time (the
//! terminal player, the browser build) use this; offline tools render a whole trace.

use crate::psid::{Psid, Video};
use crate::Tune;
use sid_core::analog::OutputPath;
use sid_core::{ChipModel, SidRunner};

/// How far ahead of the rendered audio the tune's code is run, in chip cycles. Writes
/// must be queued before the runner reaches their cycle.
const LOOKAHEAD: u64 = 4096;

/// The register state after one call of the tune's play routine.
#[derive(Clone, Copy)]
pub struct Frame {
    /// Chip cycle the call started at.
    pub cycle: u64,
    /// The 25 writable registers as last written.
    pub regs: [u8; 25],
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
}

pub struct TuneStream {
    tune: Tune,
    runner: SidRunner,
    path: OutputPath,
    rate: u64,
    clock: u64,
    samples: u64,
    regs: [u8; 25],
    stopped: Option<String>,
    info: Info,
}

impl TuneStream {
    /// Load `bytes` (a .sid file). `subsong` is 0-based; `None` selects the tune's own
    /// start song. The machine is the one the file's header names ([Psid::video]).
    pub fn new(bytes: &[u8], subsong: Option<u32>, model: ChipModel, rate: u32) -> Result<Self, String> {
        Self::with_video(bytes, subsong, model, rate, None)
    }

    /// [TuneStream::new] on a machine of the caller's choice; `None` is the header's.
    pub fn with_video(bytes: &[u8], subsong: Option<u32>, model: ChipModel, rate: u32, video: Option<Video>) -> Result<Self, String> {
        if !(8000..=192_000).contains(&rate) {
            return Err(format!("unsupported sample rate {rate}"));
        }
        let head = Psid::parse_any(bytes)?;
        let sub = subsong.unwrap_or(head.start_song.saturating_sub(1));
        let video = video.unwrap_or(head.video);
        let tune = Tune::load_as(bytes, sub, video)?;
        // The header's text fields are Latin-1 (the SID file format says so); decode them
        // from the raw bytes, since the parsed header went through a lossy UTF-8 read.
        let field = |o: usize| -> String {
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
            },
            play_hz: video.clock_hz() as u64 / tune.frame_cycles().max(1),
            video,
        };
        // The host turns the volume on ahead of the tune (PSID_DEFAULT_VOLUME). Heard
        // from the start that is a thump, so playback begins as if it had long been on.
        let mut runner = SidRunner::with_clock(model, rate, video.clock_hz());
        runner.start_settled(crate::PSID_DEFAULT_VOLUME);
        Ok(TuneStream {
            tune,
            runner,
            path: OutputPath::c64(rate as f64),
            rate: rate as u64,
            clock: video.clock_hz() as u64,
            samples: 0,
            regs: [0; 25],
            stopped: None,
            info,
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
        while self.tune.machine_time() < target {
            let cycle = self.tune.machine_time();
            match self.tune.play_frame() {
                Ok(writes) => {
                    let start = self.regs[24] & 0x0F;
                    let (mut changes, mut min, mut max) = (0u16, start, start);
                    for w in writes {
                        self.runner.enqueue(w.cycle, w.addr, w.val);
                        if (w.addr as usize) < 25 {
                            if w.addr == 24 && w.val & 0x0F != self.regs[24] & 0x0F {
                                changes = changes.saturating_add(1);
                                min = min.min(w.val & 0x0F);
                                max = max.max(w.val & 0x0F);
                            }
                            self.regs[w.addr as usize] = w.val;
                        }
                    }
                    frames.push(Frame { cycle, regs: self.regs, volume_changes: changes, volume_min: min, volume_max: max });
                }
                Err(e) => {
                    self.stopped = Some(e.clone());
                    return Err(e);
                }
            }
        }
        self.runner.process(out);
        self.path.process_buf(out);
        self.samples += out.len() as u64;
        Ok(())
    }
}
