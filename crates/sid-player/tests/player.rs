//! Hermetic player tests: a synthetic PSID assembled by hand in the test, so the
//! loader, scheduler, cycle attribution, and CIA speed path are covered without any
//! external tune data.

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
