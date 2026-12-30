//! Hermetic player tests: a synthetic PSID assembled by hand in the test, so the
//! loader, scheduler, cycle attribution, and CIA speed path are covered without any
//! external tune data.

use sid_core::{ChipModel, SidRunner};
use sid_player::stream::{Frame, TuneStream};
use sid_player::{PsidPlayer, PAL_FRAME_CYCLES};

/// Build a tiny PSID: init sets volume+ADSR (and optionally the CIA latch); play
/// increments a counter and writes it to the voice-1 frequency registers.
fn tune(speed: u32, cia_latch: Option<u16>) -> Vec<u8> {
    let mut b = vec![0u8; 0x7C];
    b[0..4].copy_from_slice(b"PSID");
    b[4..6].copy_from_slice(&2u16.to_be_bytes());
    b[6..8].copy_from_slice(&0x7Cu16.to_be_bytes());
    b[8..10].copy_from_slice(&0x1000u16.to_be_bytes()); // load
    b[10..12].copy_from_slice(&0x1000u16.to_be_bytes()); // init
    b[12..14].copy_from_slice(&0x1020u16.to_be_bytes()); // play
    b[14..16].copy_from_slice(&1u16.to_be_bytes());
    b[16..18].copy_from_slice(&1u16.to_be_bytes());
    b[18..22].copy_from_slice(&speed.to_be_bytes());

    // init at $1000:
    //   LDA #$0F; STA $D418   (volume)
    //   LDA #$29; STA $D405   (AD)
    //   [LDA #lo; STA $DC04; LDA #hi; STA $DC05]   (optional CIA latch)
    //   RTS
    let mut init = vec![0xA9, 0x0F, 0x8D, 0x18, 0xD4, 0xA9, 0x29, 0x8D, 0x05, 0xD4];
    if let Some(l) = cia_latch {
        init.extend_from_slice(&[0xA9, l as u8, 0x8D, 0x04, 0xDC, 0xA9, (l >> 8) as u8, 0x8D, 0x05, 0xDC]);
    }
    init.push(0x60);
    // play at $1020:
    //   INC $20; LDA $20; STA $D400; STA $D401; RTS
    let play = [0xE6, 0x20, 0xA5, 0x20, 0x8D, 0x00, 0xD4, 0x8D, 0x01, 0xD4, 0x60];

    let mut image = vec![0u8; 0x40];
    image[0..init.len()].copy_from_slice(&init);
    image[0x20..0x20 + play.len()].copy_from_slice(&play);
    b.extend_from_slice(&image);
    b
}

#[test]
fn init_writes_land_at_time_zero_and_first_frame_plays() {
    let mut p = PsidPlayer::load(&tune(0, None), 0).unwrap();
    assert_eq!(p.frame_cycles(), PAL_FRAME_CYCLES);
    let w = p.play_frame().unwrap();
    // The host's default volume comes first (a rip that never writes $D418 must still
    // sound), then the init writes, all at cycle 0, in program order.
    assert_eq!((w[0].cycle, w[0].addr, w[0].val), (0, 0x18, sid_player::PSID_DEFAULT_VOLUME));
    assert_eq!((w[1].cycle, w[1].addr, w[1].val), (0, 0x18, 0x0F));
    assert_eq!((w[2].cycle, w[2].addr, w[2].val), (0, 0x05, 0x29));
    // Then the first play call's writes, inside frame 0, in order, sub-frame stamped.
    let play: Vec<_> = w[3..].iter().collect();
    assert_eq!(play.len(), 2);
    assert_eq!((play[0].addr, play[0].val), (0x00, 0x01));
    assert_eq!((play[1].addr, play[1].val), (0x01, 0x01));
    assert!(play[0].cycle < play[1].cycle, "write order must carry distinct cycle stamps");
    assert!(play[1].cycle < PAL_FRAME_CYCLES, "first frame's writes stay inside frame 0");
}

#[test]
fn the_cost_of_a_play_call_is_reported_in_cpu_cycles() {
    let mut p = PsidPlayer::load(&tune(0, None), 0).unwrap();
    assert_eq!(p.busy_cycles(), 0, "init is not counted");
    for _ in 0..3 {
        p.play_frame().unwrap();
        // INC zp 5, LDA zp 3, STA abs 4 twice, RTS 6: 22 cycles, plus the host's way in.
        assert!((22..=34).contains(&p.busy_cycles()), "{} cycles", p.busy_cycles());
    }
    // The same through `Tune`, on the demo tune: some of every frame, never all of it.
    let mut tune = sid_player::Tune::load(include_bytes!("../../../docs/tunes/clean_room.sid"), 0).unwrap();
    for _ in 0..50 {
        tune.play_frame().unwrap();
        assert!(tune.busy_cycles() > 0 && tune.busy_cycles() < tune.frame_cycles(), "{} cycles", tune.busy_cycles());
    }
}

#[test]
fn a_play_call_longer_than_a_frame_is_followed_directly_by_the_next() {
    // Play: write the counter, then wait in a loop of about 50,000 cycles (2.5 frames).
    let mut bytes = tune(0, None);
    #[rustfmt::skip]
    let play = [
        0xE6, 0x20, 0xA5, 0x20, 0x8D, 0x00, 0xD4,   // INC $20; LDA $20; STA $D400
        0xA2, 0x28, 0xA0, 0x00,                     // LDX #40; LDY #0
        0x88, 0xD0, 0xFD, 0xCA, 0xD0, 0xFA, 0x60,   // DEY; BNE; DEX; BNE; RTS
    ];
    bytes[0x7C + 0x20..0x7C + 0x20 + play.len()].copy_from_slice(&play);
    let mut p = PsidPlayer::load(&bytes, 0).unwrap();
    let mut at = Vec::new();
    for _ in 0..4 {
        at.extend(p.play_frame().unwrap().iter().filter(|w| w.addr == 0x00).map(|w| w.cycle));
        assert!(p.busy_cycles() > 2 * PAL_FRAME_CYCLES);
        assert_eq!(p.machine_time(), at.len() as u64 * p.busy_cycles());
    }
    // One write a call, a call's length apart: the tune's own tempo, not the frame's.
    assert!(at.windows(2).all(|w| w[1] - w[0] == p.busy_cycles()), "{at:?}");
}

#[test]
fn frames_advance_machine_time_monotonically() {
    let mut p = PsidPlayer::load(&tune(0, None), 0).unwrap();
    let mut last_cycle = 0;
    for k in 0..5u64 {
        let w = p.play_frame().unwrap();
        let vals: Vec<u8> = w.iter().filter(|w| w.addr == 0x00).map(|w| w.val).collect();
        assert_eq!(vals, vec![(k + 1) as u8], "frame {k} must carry one counter write");
        for wr in &w {
            assert!(wr.cycle >= last_cycle, "cycles must be monotonic across frames");
            last_cycle = wr.cycle;
        }
        let fw = w.iter().find(|w| w.addr == 0x00).unwrap();
        assert!(fw.cycle >= k * PAL_FRAME_CYCLES && fw.cycle < (k + 1) * PAL_FRAME_CYCLES, "frame {k} write at {}", fw.cycle);
    }
}

#[test]
fn an_ntsc_tune_plays_sixty_frames_a_second_on_the_ntsc_clock() {
    use sid_player::{Tune, Video};
    let mut bytes = tune(0, None);
    bytes[0x77] = 0x02 << 2; // the header says NTSC
    // The harness and extraction path stays on a PAL machine.
    assert_eq!(Tune::load(&bytes, 0).unwrap().frame_cycles(), PAL_FRAME_CYCLES);
    assert_eq!(PsidPlayer::load_as(&bytes, 0, Video::Ntsc).unwrap().frame_cycles(), 263 * 65);
    // A CIA-timed tune that never sets the timer gets the NTSC KERNAL's latch.
    assert_eq!(PsidPlayer::load_as(&tune(1, None), 0, Video::Ntsc).unwrap().frame_cycles(), 0x4295);
    // Playback follows the header, and can be told otherwise.
    let mut stream = TuneStream::new(&bytes, None, ChipModel::Mos8580, STREAM_RATE).unwrap();
    assert_eq!((stream.info().video, stream.info().play_hz), (Video::Ntsc, 60));
    let mut frames: Vec<Frame> = Vec::new();
    stream.render(&mut vec![0.0; STREAM_RATE as usize], &mut frames).unwrap();
    assert!((60..=62).contains(&frames.len()), "{} play calls in a second", frames.len());
    let pal = TuneStream::with_video(&bytes, None, ChipModel::Mos8580, STREAM_RATE, Some(Video::Pal)).unwrap();
    assert_eq!((pal.info().video, pal.info().play_hz), (Video::Pal, 50));
}

#[test]
fn cia_speed_uses_the_latch_from_init() {
    let mut p = PsidPlayer::load(&tune(1, Some(9851)), 0).unwrap(); // ~100 Hz
    assert_eq!(p.frame_cycles(), 9852);
    let _ = p.play_frame().unwrap();
    let w = p.play_frame().unwrap();
    let fw = w.iter().find(|w| w.addr == 0x00).unwrap();
    assert!(fw.cycle >= 9852 && fw.cycle < 2 * 9852);
}

#[test]
fn cia_speed_without_latch_defaults_to_60hz() {
    let p = PsidPlayer::load(&tune(1, None), 0).unwrap();
    assert_eq!(p.frame_cycles(), 16_421);
}

#[test]
fn the_half_of_the_latch_a_tune_leaves_alone_keeps_its_default() {
    // The same tune with the write to $DC05, or to $DC04, turned into one to RAM.
    for (kept, frame) in [(0x04, 0x4012u64 + 1), (0x05, 0x2025 + 1)] {
        let mut bytes = tune(1, Some(0x2012));
        let at = bytes.windows(3).position(|w| w == [0x8D, 0x09 - kept, 0xDC]).unwrap();
        bytes[at + 2] = 0x03;
        assert_eq!(PsidPlayer::load(&bytes, 0).unwrap().frame_cycles(), frame);
    }
}

#[test]
fn a_latch_from_init_is_kept_to_a_sane_rate_from_the_first_frame() {
    let mut p = PsidPlayer::load(&tune(1, Some(3)), 0).unwrap();
    let first = p.frame_cycles();
    assert!(first > 900);
    p.play_frame().expect("the first call has room to run");
    assert_eq!(p.frame_cycles(), first);
}

#[test]
fn trace_covers_requested_frames() {
    let writes = PsidPlayer::trace(&tune(0, None), 0, 50).unwrap();
    let counter: Vec<u8> = writes.iter().filter(|w| w.addr == 0x00).map(|w| w.val).collect();
    assert_eq!(counter.len(), 50);
    assert_eq!(counter[49], 50);
}

#[test]
fn subsong_out_of_range_is_rejected() {
    assert!(PsidPlayer::load(&tune(0, None), 7).is_err());
}

const STREAM_RATE: u32 = 48_000;

/// A stream of a tune whose voice 1 is gated for its first 24 play calls (0.48 s), with
/// the fastest attack, full sustain and a short release. The play call numbered `hang`
/// never returns, which stops the tune.
fn gated_stream(hang: u8) -> TuneStream {
    let mut bytes = tune(0, None);
    // LDA #$0F; STA $D418; LDA #$20; STA $D401; LDA #$00; STA $D405; LDA #$F2; STA $D406; RTS
    let init = [0xA9, 0x0F, 0x8D, 0x18, 0xD4, 0xA9, 0x20, 0x8D, 0x01, 0xD4, 0xA9, 0x00, 0x8D, 0x05, 0xD4, 0xA9, 0xF2, 0x8D, 0x06, 0xD4, 0x60];
    // INC $20; LDX #$21; LDA $20; CMP #25; BCC +1; DEX; STX $D404; CMP #hang; BEQ *; RTS
    let play = [0xE6, 0x20, 0xA2, 0x21, 0xA5, 0x20, 0xC9, 25, 0x90, 0x01, 0xCA, 0x8E, 0x04, 0xD4, 0xC9, hang, 0xF0, 0xFE, 0x60];
    bytes[0x7C..0x7C + init.len()].copy_from_slice(&init);
    bytes[0x9C..0x9C + play.len()].copy_from_slice(&play);
    TuneStream::new(&bytes, None, ChipModel::Mos8580, STREAM_RATE).unwrap()
}

/// Renders `samples` in slices of `slice`, reading the envelopes after each if `read`.
fn render_stream(stream: &mut TuneStream, samples: usize, slice: usize, read: bool) -> Vec<f32> {
    let mut out = vec![0.0; samples];
    for part in out.chunks_mut(slice) {
        stream.render(part, &mut Vec::new()).unwrap();
        if read {
            std::hint::black_box(stream.envelopes());
        }
    }
    out
}

#[test]
fn stream_envelopes_follow_the_gate_as_it_is_heard() {
    let mut stream = gated_stream(0xFF);
    let fresh = SidRunner::new(ChipModel::Mos8580, STREAM_RATE);
    assert_eq!(stream.envelopes(), std::array::from_fn(|voice| fresh.sid().envelope(voice)));
    render_stream(&mut stream, 4800, 512, true);
    assert_eq!(stream.envelopes()[0], 255, "gated");
    // The tune's code clears the gate ahead of the sound; the envelope has not fallen yet.
    let mut frames = Vec::new();
    while !frames.last().is_some_and(|frame: &Frame| frame.regs[4] == 0x20) {
        assert!(stream.seconds() < 1.0, "the gate is never cleared");
        stream.render(&mut [0.0; 48], &mut frames).unwrap();
    }
    assert_eq!(stream.envelopes()[0], 255, "the gate-off is not heard yet");
    render_stream(&mut stream, 9600, 512, true);
    assert_eq!(stream.envelopes()[0], 0, "released");
}

#[test]
fn stream_envelopes_change_no_sample_and_do_not_depend_on_the_slice() {
    // Ends 11 ms into the release, with the level on its way down.
    let run = |slice: usize, read: bool| {
        let mut stream = gated_stream(0xFF);
        let out = render_stream(&mut stream, 23_500, slice, read);
        (out, stream.envelopes())
    };
    let (samples, levels) = run(23_500, false);
    assert!(samples.iter().any(|s| s.abs() > 0.01));
    assert!((1..255).contains(&levels[0]), "{levels:?}");
    for (slice, read) in [(512, false), (512, true)] {
        let (sliced, sliced_levels) = run(slice, read);
        assert!(sliced == samples, "slice {slice}, read {read}");
        assert_eq!(sliced_levels, levels);
    }
}

#[test]
fn oscillator_reads_move_from_the_first_frame_after_a_long_init() {
    let mut bytes = tune(0, None);
    // Voice 3 on a fast sawtooth, then a delay of some 17 frames.
    let init = [0xA9, 0xFF, 0x8D, 0x0F, 0xD4, 0xA9, 0x20, 0x8D, 0x12, 0xD4, 0xA2, 0, 0xA0, 0, 0x88, 0xD0, 0xFD, 0xCA, 0xD0, 0xFA, 0x60];
    bytes[0x7C..0x7C + init.len()].copy_from_slice(&init);
    // LDA $D41B; STA $D400; RTS
    bytes[0x9C..0x9C + 7].copy_from_slice(&[0xAD, 0x1B, 0xD4, 0x8D, 0x00, 0xD4, 0x60]);
    let mut player = PsidPlayer::load(&bytes, 0).unwrap();
    let mut reads = Vec::new();
    for _ in 0..8 {
        reads.extend(player.play_frame().unwrap().iter().filter(|w| w.addr == 0).map(|w| w.val));
    }
    assert_eq!(reads.len(), 8);
    assert!(reads.windows(2).all(|pair| pair[0] != pair[1]), "{reads:?}");
}

#[test]
fn an_opcode_the_cpu_does_not_run_is_an_error_not_a_panic() {
    for (magic, jam) in [(b"PSID", 0x02), (b"PSID", 0x12), (b"RSID", 0x02), (b"RSID", 0x12)] {
        // In init: a PSID is refused, an RSID runs its init while it plays.
        let mut bytes = tune(0, None);
        bytes[0..4].copy_from_slice(magic);
        bytes[0x7C] = jam;
        let error = TuneStream::new(&bytes, None, ChipModel::Mos8580, STREAM_RATE).and_then(|mut stream| stream.render(&mut [0.0; 512], &mut Vec::new())).unwrap_err();
        assert!(error.contains(&format!("${jam:02X} at $1000")), "{error}");
    }
    // In the play routine, after its INC: every render says so.
    let mut bytes = tune(0, None);
    bytes[0x9C + 2] = 0x02;
    let mut stream = TuneStream::new(&bytes, None, ChipModel::Mos8580, STREAM_RATE).unwrap();
    for _ in 0..3 {
        let error = stream.render(&mut [0.0; 512], &mut Vec::new()).unwrap_err();
        assert!(error.contains("$02 at $1022"), "{error}");
    }
}

#[test]
fn stream_envelopes_stay_after_the_tune_stops() {
    let mut stream = gated_stream(10);
    let mut last = stream.envelopes();
    let mut part = [0.0; 512];
    while stream.render(&mut part, &mut Vec::new()).is_ok() {
        last = stream.envelopes();
        assert!(stream.seconds() < 1.0, "the tune never stops");
    }
    assert_eq!(last[0], 255);
    assert!(stream.render(&mut part, &mut Vec::new()).is_err());
    assert_eq!(stream.envelopes(), last);
}

#[test]
fn the_stream_reports_the_chip_it_uses_and_what_the_file_asks_for() {
    let mut bytes = tune(0, None);
    bytes[0x77] = 0x01 << 4; // the header says 6581
    let stream = TuneStream::new(&bytes, None, ChipModel::Mos8580, STREAM_RATE).unwrap();
    let info = stream.info();
    assert_eq!((info.model, info.header_model, info.sids), (ChipModel::Mos8580, Some(ChipModel::Mos6581), 1));
    bytes[4..6].copy_from_slice(&3u16.to_be_bytes());
    bytes[0x7A] = 0x42;
    bytes[0x77] |= 0x02 << 6; // and an 8580 for the second chip
    let forced = TuneStream::new(&bytes, None, ChipModel::Mos6581, STREAM_RATE).unwrap();
    assert_eq!((forced.info().sids, forced.info().model, &forced.info().extra_models[..]), (2, ChipModel::Mos6581, &[ChipModel::Mos6581][..]));
    let as_the_file = TuneStream::with_models(&bytes, None, None, STREAM_RATE, None).unwrap();
    assert_eq!((as_the_file.info().model, &as_the_file.info().extra_models[..]), (ChipModel::Mos6581, &[ChipModel::Mos8580][..]));
}

/// A tune whose init starts a sawtooth on each voice and leaves it sounding; voice 3 is
/// an octave and a fifth over voice 1.
fn three_voices() -> Vec<u8> {
    let mut bytes = tune(0, None);
    let mut init = vec![0xA9, 0x0F, 0x8D, 0x18, 0xD4];
    for (voice, freq_hi) in [(0u8, 0x10u8), (1, 0x18), (2, 0x30)] {
        let at = voice * 7;
        init.extend_from_slice(&[0xA9, freq_hi, 0x8D, at + 1, 0xD4, 0xA9, 0xF0, 0x8D, at + 6, 0xD4, 0xA9, 0x21, 0x8D, at + 4, 0xD4]);
    }
    init.push(0x60);
    bytes.truncate(0x7C);
    let mut image = vec![0u8; 0x80];
    image[..init.len()].copy_from_slice(&init);
    image[0x70] = 0x60; // play: RTS
    bytes[12..14].copy_from_slice(&0x1070u16.to_be_bytes());
    bytes.extend_from_slice(&image);
    bytes
}

fn rendered(stream: &mut TuneStream, samples: usize) -> Vec<f32> {
    let mut out = vec![0.0; samples];
    for block in out.chunks_mut(512) {
        stream.render(block, &mut Vec::new()).unwrap();
    }
    out
}

fn power(samples: &[f32]) -> f64 {
    let mean = samples.iter().map(|&s| s as f64).sum::<f64>() / samples.len() as f64;
    samples.iter().map(|&s| (s as f64 - mean).powi(2)).sum::<f64>() / samples.len() as f64
}

#[test]
fn muted_voices_are_left_out_of_the_sound() {
    let open = |muted: u16| {
        let mut stream = TuneStream::new(&three_voices(), None, ChipModel::Mos8580, STREAM_RATE).unwrap();
        stream.set_muted(muted);
        let out = rendered(&mut stream, 24_000);
        (power(&out[12_000..]), stream.osc3_env3())
    };
    let (all, (osc3, env3)) = open(0);
    let (none, (osc3_muted, env3_muted)) = open(0b111);
    let (one, _) = open(0b110);
    assert!(all > 1e-4, "three sawtooths sound: {all}");
    assert!(none < all * 1e-4, "all muted is silence: {none} of {all}");
    assert!(one > all * 0.1 && one < all * 0.7, "one voice of three: {one} of {all}");
    // A muted voice 3 still runs: its envelope is up and its oscillator at the same place.
    assert_eq!(env3, 0xFF, "sustain level F");
    assert_eq!((osc3_muted, env3_muted), (osc3, env3));
    // Bits above the three voices are ignored, and unmuting brings the sound back.
    let mut stream = TuneStream::new(&three_voices(), None, ChipModel::Mos8580, STREAM_RATE).unwrap();
    stream.set_muted(0xFF);
    rendered(&mut stream, 12_000);
    stream.set_muted(0);
    let back = power(&rendered(&mut stream, 24_000)[12_000..]);
    assert!(back > all * 0.9, "{back} of {all}");
}

#[test]
fn speed_moves_the_tunes_code_and_leaves_the_chip_alone() {
    let play_calls = |speed: Option<u32>| {
        let mut stream = TuneStream::new(&tune(0, None), None, ChipModel::Mos8580, STREAM_RATE).unwrap();
        if let Some(percent) = speed {
            stream.set_speed(percent);
        }
        let (mut out, mut frames) = (vec![0.0f32; 4 * STREAM_RATE as usize], Vec::new());
        for block in out.chunks_mut(512) {
            stream.render(block, &mut frames).unwrap();
        }
        (out, frames, stream.tune_seconds())
    };
    // Normal speed, asked for or not, is the stream as it was: the same samples.
    let (plain, frames, seconds) = play_calls(None);
    let (same, same_frames, _) = play_calls(Some(100));
    assert!(plain.iter().zip(&same).all(|(a, b)| a.to_bits() == b.to_bits()));
    assert_eq!((frames.len(), same_frames.len()), (201, 201), "50 calls a second and the run-ahead");
    assert!((seconds - 4.0).abs() < 1e-6, "{seconds}");
    // Four times the speed: four times the calls in the same sound, and four times the tune.
    let (_, fast, seconds) = play_calls(Some(400));
    assert!((800..=804).contains(&fast.len()), "{} play calls", fast.len());
    assert!((seconds - 16.0).abs() < 1e-6, "{seconds}");
    assert!(fast.windows(2).all(|pair| pair[1].cycle - pair[0].cycle == PAL_FRAME_CYCLES), "frames stay on the machine's clock");
    // A third of the speed, and the limits.
    let (_, slow, seconds) = play_calls(Some(30));
    assert!((60..=62).contains(&slow.len()), "{} play calls", slow.len());
    assert!((seconds - 1.2).abs() < 1e-6, "{seconds}");
    let mut stream = TuneStream::new(&tune(0, None), None, ChipModel::Mos8580, STREAM_RATE).unwrap();
    for (asked, set) in [(0, 25), (25, 25), (100, 100), (800, 800), (5000, 800)] {
        stream.set_speed(asked);
        assert_eq!(stream.speed(), set);
    }
}

#[test]
fn a_speed_change_while_playing_never_moves_a_write_back() {
    // The play routine's write lands once a frame; its cycle on the chip must only grow
    // through any run of speed changes. Told from the counter value heard in voice 1's
    // frequency: a write moved back would be clamped to now, never lost, so the check
    // is on the count of calls against the tune time heard.
    let mut stream = TuneStream::new(&tune(0, None), None, ChipModel::Mos8580, STREAM_RATE).unwrap();
    let (mut frames, mut last) = (Vec::new(), 0u64);
    for (round, percent) in [100u32, 800, 25, 400, 30, 100, 800, 100].into_iter().cycle().take(64).enumerate() {
        stream.set_speed(percent);
        let before = frames.len();
        stream.render(&mut [0.0; 2400], &mut frames).unwrap();
        for frame in &frames[before..] {
            assert!(frame.cycle >= last, "round {round}");
            last = frame.cycle;
        }
    }
    // Calls made are the tune time heard, at 50 a second, plus the run-ahead of at most
    // a call and LOOKAHEAD at eight times. Tune time only grows.
    let expected = stream.tune_seconds() * 50.0;
    assert!((frames.len() as f64 - expected).abs() < 4.0, "{} calls, {expected:.1} expected", frames.len());
    let mut stream = TuneStream::new(&tune(0, None), None, ChipModel::Mos8580, STREAM_RATE).unwrap();
    let mut heard = 0.0;
    for percent in [100u32, 25, 800, 30, 800, 25, 100, 400].into_iter().cycle().take(400) {
        stream.set_speed(percent);
        stream.render(&mut [0.0; 128], &mut Vec::new()).unwrap();
        assert!(stream.tune_seconds() >= heard, "{} after {heard}", stream.tune_seconds());
        heard = stream.tune_seconds();
    }
}

/// A tune for `chips` SIDs at $D400, $D420 and $DE00: init starts a sawtooth on voice 1
/// of each, a fifth apart, and play writes its counter to voice 2's frequency on each.
fn many_sids(magic: &[u8; 4], chips: usize) -> Vec<u8> {
    let bases = [0xD400u16, 0xD420, 0xDE00];
    let mut bytes = tune(0, None);
    bytes.truncate(0x7C);
    bytes[0..4].copy_from_slice(magic);
    bytes[4..6].copy_from_slice(&4u16.to_be_bytes());
    if chips > 1 {
        bytes[0x7A] = 0x42;
    }
    if chips > 2 {
        bytes[0x7B] = 0xE0;
    }
    let mut init = Vec::new();
    for (index, base) in bases.iter().take(chips).enumerate() {
        let at = |reg: u16| [(base + reg) as u8, ((base + reg) >> 8) as u8];
        for (reg, val) in [(0x18u16, 0x0Fu8), (0x01, [0x10, 0x18, 0x24][index]), (0x06, 0xF0), (0x04, 0x21)] {
            init.extend_from_slice(&[0xA9, val, 0x8D, at(reg)[0], at(reg)[1]]);
        }
    }
    init.push(0x60);
    let mut play = vec![0xE6, 0x20, 0xA5, 0x20];
    for base in bases.iter().take(chips) {
        play.extend_from_slice(&[0x8D, (base + 7) as u8, ((base + 7) >> 8) as u8]);
    }
    play.push(0x60);
    let mut image = vec![0u8; 0xC0];
    image[..init.len()].copy_from_slice(&init);
    image[0x80..0x80 + play.len()].copy_from_slice(&play);
    bytes[12..14].copy_from_slice(&0x1080u16.to_be_bytes());
    bytes.extend_from_slice(&image);
    bytes
}

#[test]
fn each_sid_of_a_tune_gets_its_own_writes() {
    use sid_player::Tune;
    for chips in 1..=3usize {
        let mut tune = Tune::load(&many_sids(b"PSID", chips), 0).unwrap();
        let (mut first, mut others) = (Vec::new(), Vec::new());
        for _ in 0..3 {
            first.extend(tune.play_frame().unwrap());
            others.extend(tune.take_extra_writes());
        }
        // The first chip's stream is one chip's whatever the file has: the host's
        // volume, init's four writes, and one write a frame.
        assert_eq!(first.len(), 1 + 4 + 3, "{chips} chips");
        assert_eq!(first.iter().filter(|w| w.addr == 0x07).map(|w| w.val).collect::<Vec<_>>(), [1, 2, 3]);
        for chip in 1..chips as u8 {
            let own: Vec<_> = others.iter().filter(|(index, _)| *index == chip).map(|(_, w)| *w).collect();
            assert_eq!(own.len(), 1 + 4 + 3, "chip {chip} of {chips}");
            assert_eq!(own.iter().find(|w| w.addr == 0x01).unwrap().val, [0x18, 0x24][chip as usize - 1]);
            assert!(own.windows(2).all(|pair| pair[0].cycle <= pair[1].cycle));
            // Its frame writes sit in the same cycles as the first chip's, a store later.
            let at = |writes: &[sid_core::trace::RegWrite]| writes.iter().filter(|w| w.addr == 0x07).map(|w| w.cycle).collect::<Vec<_>>();
            assert!(at(&own).iter().zip(at(&first)).all(|(theirs, ours)| *theirs == ours + 4 * chip as u64), "{:?} {:?}", at(&own), at(&first));
        }
        assert!(others.iter().all(|(index, _)| (*index as usize) < chips));
    }
    // A file for one chip keeps the mirrors: $D420 is the chip at $D400.
    let mut bytes = many_sids(b"PSID", 2);
    bytes[0x7A] = 0;
    let mut tune = Tune::load(&bytes, 0).unwrap();
    assert_eq!(tune.play_frame().unwrap().len(), 1 + 8 + 2);
    assert!(tune.take_extra_writes().is_empty());
    // Not taken, they do not pile up.
    let mut tune = Tune::load(&many_sids(b"PSID", 2), 0).unwrap();
    for _ in 0..500 {
        tune.play_frame().unwrap();
    }
    assert!(tune.take_extra_writes().len() <= 2);
    // The RSID host does the same, its init running in machine time.
    let mut bytes = many_sids(b"RSID", 3);
    bytes[12..14].copy_from_slice(&0u16.to_be_bytes());
    let mut tune = Tune::load(&bytes, 0).unwrap();
    let first = tune.play_frame().unwrap();
    let others = tune.take_extra_writes();
    assert_eq!(first.len(), 1 + 4);
    for chip in 1..=2u8 {
        assert_eq!(others.iter().filter(|(index, _)| *index == chip).count(), 1 + 4, "{others:?}");
    }
}

#[test]
fn a_stream_plays_every_sid_of_the_tune() {
    let sound = |chips: usize, muted: u16| {
        let mut stream = TuneStream::new(&many_sids(b"PSID", chips), None, ChipModel::Mos8580, STREAM_RATE).unwrap();
        stream.set_muted(muted);
        power(&rendered(&mut stream, 24_000)[12_000..])
    };
    let one = sound(1, 0);
    assert!(one > 1e-4, "{one}");
    // Chips playing different notes add in power, and the sum is scaled back to one
    // chip's loudness: each then has a half or a third of it.
    for chips in 2..=3usize {
        let all = sound(chips, 0);
        assert!((all / one - 1.0).abs() < 0.35, "{chips} chips: {all} against {one}");
        let each: Vec<f64> = (0..chips).map(|chip| sound(chips, !(0b111u16 << (3 * chip)))).collect();
        assert!((each[0] * chips as f64 / one - 1.0).abs() < 0.02, "the first chip alone, scaled: {} against {one}", each[0]);
        assert!(each.iter().all(|&only| only > all * 0.15), "{each:?} of {all}");
        // Roughly: the notes are a fifth apart and share partials, which add in level.
        assert!((each.iter().sum::<f64>() / all - 1.0).abs() < 0.25, "{each:?} add up to {all}");
        assert!(sound(chips, 0x1FF) < one * 1e-4);
    }
    // The frames carry every chip's registers: each chip's own note, and the counter.
    let mut stream = TuneStream::new(&many_sids(b"PSID", 3), None, ChipModel::Mos8580, STREAM_RATE).unwrap();
    let mut frames = Vec::new();
    stream.render(&mut [0.0; 4800], &mut frames).unwrap();
    let last = frames.last().unwrap();
    assert_eq!((last.regs[1], last.extra_regs[0][1], last.extra_regs[1][1]), (0x10, 0x18, 0x24));
    assert_eq!((last.extra_regs[0][7], last.extra_regs[1][7]), (last.regs[7], last.regs[7]));
    assert!(last.regs[7] >= 5);
    let mut stream = TuneStream::new(&many_sids(b"PSID", 2), None, ChipModel::Mos8580, STREAM_RATE).unwrap();
    stream.render(&mut [0.0; 4800], &mut frames).unwrap();
    assert_eq!(frames.last().unwrap().extra_regs[1], [0; 25]);
    // Speed moves every chip's writes alike: the same sound as at normal speed, since
    // this tune's notes are all set in init.
    let mut stream = TuneStream::new(&many_sids(b"PSID", 2), None, ChipModel::Mos8580, STREAM_RATE).unwrap();
    stream.set_speed(400);
    let fast = power(&rendered(&mut stream, 24_000)[12_000..]);
    assert!((fast / sound(2, 0) - 1.0).abs() < 0.05, "{fast}");
}

#[test]
fn a_song_has_the_notes_of_every_sid_and_one_list_of_instruments() {
    use sid_player::midi::{to_midi, Layout};
    for magic in [b"PSID", b"RSID"] {
        for chips in 1..=3u8 {
            let bytes = many_sids(magic, chips as usize);
            let song = sid_player::extract::extract_song(&bytes, 0, 2.0).unwrap();
            assert_eq!(song.chips, chips);
            // Init starts one sawtooth on each chip, a fifth above the one before.
            let heard: Vec<_> = song.notes.iter().map(|note| (note.chip, note.voice, note.patch)).collect();
            assert_eq!(heard, (0..chips).map(|chip| (chip, 0, Some(0))).collect::<Vec<_>>(), "{chips} chips");
            assert_eq!(song.patches.len(), 1, "the same sound on every chip is one instrument");
            let roots: Vec<u8> = song.notes.iter().map(|note| note.root.unwrap()).collect();
            assert!(roots.windows(2).all(|pair| pair[1] == pair[0] + 7), "{roots:?}");

            let name = &song.patches[0].name;
            let by_patch = to_midi(&song, Layout::ByPatch);
            let by_voice = to_midi(&song, Layout::ByVoice);
            assert_eq!(by_patch.patches, vec![Some(0); chips as usize]);
            assert_eq!(by_voice.patches, vec![None; chips as usize * 3]);
            if chips == 1 {
                assert_eq!(by_patch.tracks, [name.clone()]);
                assert_eq!(by_voice.tracks, ["voice 1", "voice 2", "voice 3"]);
            } else {
                assert_eq!(by_patch.tracks, (1..=chips).map(|sid| format!("sid {sid}: {name}")).collect::<Vec<_>>());
                assert_eq!(by_patch.chips, (0..chips).collect::<Vec<_>>());
                assert_eq!(by_voice.tracks.len(), chips as usize * 3);
                assert_eq!(by_voice.tracks[3], "sid 2 voice 1");
                assert_eq!(by_voice.chips[3..6], [1, 1, 1]);
            }
            // One chip's notes are a song for one chip, with the same instruments.
            for chip in 0..chips {
                let part = song.of_chip(chip);
                assert_eq!((part.chips, part.notes.len(), part.notes[0].chip, part.notes[0].root), (1, 1, 0, Some(roots[chip as usize])));
                assert_eq!(part.patches, song.patches);
                // Replayed, it sets the gate the tune set on that chip.
                let replayed = sid_player::recon::replay(&part);
                assert!(replayed.iter().any(|w| w.addr == 0x04 && w.val & 0x21 == 0x21), "chip {chip}");
            }
            let originals = sid_player::recon::original_chips(&bytes, 0, song.duration_cycles).unwrap();
            assert_eq!(originals.len(), chips as usize);
            assert!(originals.iter().all(|writes| writes.iter().any(|w| w.addr == 0x04 && w.val == 0x21)));
        }
    }
}

/// A PSID at `at` whose play routine writes what it reads at $00 and $01 to the first
/// voice's pulse width.
fn port_reader(at: u16) -> Vec<u8> {
    let mut b = vec![0u8; 0x7C];
    b[0..4].copy_from_slice(b"PSID");
    b[4..6].copy_from_slice(&2u16.to_be_bytes());
    b[6..8].copy_from_slice(&0x7Cu16.to_be_bytes());
    b[8..10].copy_from_slice(&at.to_be_bytes()); // load
    b[10..12].copy_from_slice(&at.to_be_bytes()); // init
    b[12..14].copy_from_slice(&(at + 1).to_be_bytes()); // play
    b[14..16].copy_from_slice(&1u16.to_be_bytes());
    b[16..18].copy_from_slice(&1u16.to_be_bytes());
    // init: RTS. play: LDA $00; STA $D402; LDA $01; STA $D403; RTS
    b.extend_from_slice(&[0x60, 0xA5, 0x00, 0x8D, 0x02, 0xD4, 0xA5, 0x01, 0x8D, 0x03, 0xD4, 0x60]);
    b
}

#[test]
fn the_processor_port_reads_as_a_c64_has_it_at_init() {
    // A tune can read $00 and $01 without meaning to: Switchblade's second voice has no
    // pulse-width table and takes its widths from $0000 on. With zeros there its bass
    // drum was a pulse too thin to hear.
    for (at, bank) in [(0x1000u16, 0x37u8), (0xC000, 0x36)] {
        let mut p = PsidPlayer::load(&port_reader(at), 0).unwrap();
        let w = p.play_frame().unwrap();
        let play: Vec<_> = w.iter().filter(|w| w.addr == 0x02 || w.addr == 0x03).map(|w| (w.addr, w.val)).collect();
        assert_eq!(play, [(0x02, 0x2F), (0x03, bank)], "a tune at {at:#06X}");
    }
}
