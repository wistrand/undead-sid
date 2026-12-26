//! A tune's register writes for a stretch of its time, a list for each of its chips:
//! what a capture of the granular engine is made from (agent_docs/plan-granular-sid.md,
//! step 6). The lists are never merged: a grain is one chip.

use crate::bank::{Clock, Filter};
use crate::play::{call_cycles, Player};
use crate::song::Song;
use crate::{Tune, Video};
use sid_core::{ChipModel, RegWrite, NTSC_CLOCK_HZ};

/// The writes of [tune_writes].
pub struct TuneWrites {
    /// Each chip's writes in order of cycle, the first chip first. Every cycle is
    /// below [TuneWrites::cycles].
    pub chips: Vec<Vec<RegWrite>>,
    /// The model the file's header names for each chip, where it names one.
    pub models: Vec<Option<ChipModel>>,
    /// The machine the tune ran on: its clock is what the cycles count.
    pub video: Video,
    /// The stretch the lists cover, from cycle zero.
    pub cycles: u64,
    /// The volume register as the host has it before the tune's first write
    /// ([crate::PSID_DEFAULT_VOLUME], or [crate::mus_host::START_VOLUME]): a chip that
    /// plays the lists starts settled on it (`SidRunner::start_settled`), as
    /// [crate::stream::TuneStream] does.
    pub start_volume: u8,
    /// Why the tune's code stopped before the stretch was over, if it did.
    pub stopped: Option<String>,
}

/// Run a tune for `cycles` of its machine's clock and keep what it writes. `subsong`
/// is 0-based, `None` the tune's own start song; `video` `None` is the header's
/// machine. A tune whose code stops on the way gives what it wrote until then.
pub fn tune_writes(bytes: &[u8], subsong: Option<u32>, video: Option<Video>, cycles: u64) -> Result<TuneWrites, String> {
    let head = Tune::header_of(bytes)?;
    let video = video.unwrap_or(head.video);
    let mut tune = Tune::load_as(bytes, subsong.unwrap_or(head.start_song.saturating_sub(1)), video)?;
    let mut chips = vec![Vec::new(); 1 + head.extra_sids.len()];
    let mut stopped = None;
    while tune.machine_time() < cycles {
        match tune.play_frame() {
            Ok(writes) => chips[0].extend(writes),
            Err(e) => {
                stopped = Some(e);
                break;
            }
        }
        for (chip, w) in tune.take_extra_writes() {
            if let Some(list) = chips.get_mut(chip as usize) {
                list.push(w);
            }
        }
    }
    let cycles = cycles.min(tune.machine_time());
    for list in &mut chips {
        // In order already for every host known; a capture relies on it.
        list.sort_by_key(|w| w.cycle);
        list.retain(|w| w.cycle < cycles);
    }
    let models = std::iter::once(head.model).chain(head.extra_sids.iter().map(|chip| chip.1)).collect();
    let start_volume = if head.mus { crate::mus_host::START_VOLUME } else { crate::PSID_DEFAULT_VOLUME };
    Ok(TuneWrites { chips, models, video, cycles, start_volume, stopped })
}

/// The volume one instrument's note is played at ([instrument_writes]).
pub const INSTRUMENT_VOLUME: u8 = 0x0F;

/// The note the tune first plays with an instrument of `song`, as a MIDI number: the
/// pitch its programs were heard at. None for an instrument no pitched note uses.
pub fn instrument_root(song: &Song, patch: usize) -> Option<u8> {
    song.notes.iter().filter(|note| note.patch == Some(patch)).find_map(|note| note.root)
}

/// One note of one extracted instrument as a chip's writes: the instrument alone, as
/// the format's reference player plays it ([Player]), on voice 1 from cycle zero,
/// held for `held_cycles` and then let go, `cycles` in all. `midi` `None` is
/// [instrument_root]. The cycles are in the song's clock; the volume is
/// [INSTRUMENT_VOLUME], written at cycle zero.
///
/// An instrument that only routes its voice through the filter gets the filter the
/// tune had when it first played it (the nearest one with a mode set): the filter is
/// then the song's, and without one the voice would not be heard.
pub fn instrument_writes(song: &Song, patch: usize, midi: Option<u8>, held_cycles: u64, cycles: u64) -> Result<Vec<RegWrite>, String> {
    let programs = song.played();
    let program = programs.get(patch).ok_or_else(|| format!("the song has {} instrument(s), not an instrument {}", programs.len(), patch + 1))?;
    let clock = if song.clock_hz == NTSC_CLOCK_HZ { Clock::Ntsc } else { Clock::Pal };
    let patch_clock = program.clock.unwrap_or(clock);
    let step = call_cycles(program.rate.unwrap_or(song.frame_cycles), patch_clock, clock).max(1) as u64;
    let midi = midi.or_else(|| instrument_root(song, patch)).unwrap_or(60);
    let mut player = Player::new(clock);
    player.poke(0x18, INSTRUMENT_VOLUME);
    if program.filter == Some(Filter::Routed) {
        let first = song.notes.iter().find(|note| note.patch == Some(patch));
        // The last one with a mode set before the note, or the first after it: a voice
        // routed into a filter with no mode set is not heard.
        let filter = first.and_then(|note| {
            let sounding = || song.filter.iter().filter(|one| one.chip == note.chip && one.modes & 0x70 != 0);
            sounding().filter(|one| one.cycle <= note.start_cycle).last().or_else(|| sounding().next())
        });
        if let Some(filter) = filter {
            player.poke(0x15, (filter.cutoff & 7) as u8);
            player.poke(0x16, (filter.cutoff >> 3) as u8);
            player.poke(0x17, filter.resonance << 4);
            player.poke(0x18, INSTRUMENT_VOLUME | (filter.modes & 0x70));
        }
    }
    player.note_on(0, midi, program, patch_clock);
    let mut writes = Vec::new();
    let mut take = |player: &mut Player, cycle: u64| writes.extend(player.take_writes().into_iter().map(|(addr, val)| RegWrite { cycle, addr, val }));
    take(&mut player, 0);
    let mut cycle = step;
    while cycle < cycles {
        if cycle >= held_cycles && player.holds(0) {
            player.note_off(0);
        }
        player.call(0);
        take(&mut player, cycle);
        cycle += step;
    }
    Ok(writes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_instrument_alone_is_a_note_held_and_let_go() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/tunes/clean_room.sid");
        let bytes = std::fs::read(path).unwrap();
        let song = crate::extract::extract_song(&bytes, 0, 20.0).unwrap();
        assert!(song.patches.len() >= 2);
        let (held, cycles) = (2 * song.clock_hz as u64, 3 * song.clock_hz as u64);
        for patch in 0..song.patches.len() {
            let writes = instrument_writes(&song, patch, None, held, cycles).unwrap();
            assert!(writes.windows(2).all(|p| p[0].cycle <= p[1].cycle) && writes.iter().all(|w| w.cycle < cycles && w.addr < 25));
            assert_eq!(writes[0], RegWrite { cycle: 0, addr: 0x18, val: INSTRUMENT_VOLUME });
            // The gate of voice 1 goes on at cycle zero and off at the first call at or
            // after the hold, and not again.
            let gates: Vec<(u64, bool)> = writes.iter().filter(|w| w.addr == 4).map(|w| (w.cycle, w.val & 1 != 0)).collect();
            let mut edges = gates.clone();
            edges.dedup_by_key(|g| g.1);
            assert_eq!(edges.len(), 2, "instrument {patch}: {gates:?}");
            assert!(edges[0] == (0, true) && !edges[1].1 && (held..held + song.frame_cycles as u64).contains(&edges[1].0), "instrument {patch}: {edges:?}");
            // At the pitch the tune first plays it at, or the one asked for.
            let root = instrument_root(&song, patch);
            let other = instrument_writes(&song, patch, root.map(|midi| midi + 12), held, cycles).unwrap();
            assert!(root.is_none() || other != writes, "instrument {patch}");
        }
        assert!(instrument_writes(&song, song.patches.len(), None, held, cycles).is_err());
    }

    #[test]
    fn the_writes_of_a_stretch_are_the_tunes_own_in_order_and_inside_it() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/tunes/clean_room.sid");
        let bytes = std::fs::read(path).unwrap();
        let cycles = 3 * Video::Pal.clock_hz() as u64;
        let got = tune_writes(&bytes, None, Some(Video::Pal), cycles).unwrap();
        assert_eq!((got.chips.len(), got.models.len(), got.cycles, got.stopped.is_none()), (1, 1, cycles, true));
        assert_eq!(got.start_volume, crate::PSID_DEFAULT_VOLUME);
        // The same as the tune played call by call.
        let head = Tune::header_of(&bytes).unwrap();
        let mut tune = Tune::load_as(&bytes, head.start_song - 1, Video::Pal).unwrap();
        let mut want = Vec::new();
        while tune.machine_time() < cycles {
            want.extend(tune.play_frame().unwrap());
        }
        want.retain(|w| w.cycle < cycles);
        assert!(want.len() > 500 && got.chips[0] == want);
        assert!(got.chips[0].windows(2).all(|p| p[0].cycle <= p[1].cycle));
        // A longer stretch begins with the shorter one.
        let longer = tune_writes(&bytes, None, Some(Video::Pal), 2 * cycles).unwrap();
        assert!(longer.chips[0].starts_with(&want));
    }

    #[test]
    fn what_is_not_a_tune_is_an_error() {
        assert!(tune_writes(&[1, 2, 3], None, None, 1000).is_err());
    }
}
