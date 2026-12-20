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
    assert_eq!((stream.info().video, stream.info().play_hz), (Video::Ntsc, 59));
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
