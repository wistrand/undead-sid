//! PSID and RSID header parsing (the documented SID file format, v1-v4).
//! [Psid::parse_any] reads either; [Psid::parse] rejects what the PSID subset cannot host
//! (RSID, play address 0: those go to rsid.rs).

use sid_core::ChipModel;

/// The machine a tune was written for: it sets the chip's clock and the frame length.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Video {
    #[default]
    Pal,
    Ntsc,
}

impl Video {
    /// Chip cycles per second.
    pub const fn clock_hz(self) -> u32 {
        match self {
            Video::Pal => sid_core::PAL_CLOCK_HZ,
            Video::Ntsc => sid_core::NTSC_CLOCK_HZ,
        }
    }

    /// Cycles in a raster line.
    pub const fn line_cycles(self) -> u64 {
        match self {
            Video::Pal => 63,
            Video::Ntsc => 65,
        }
    }

    /// Raster lines in a frame.
    pub const fn lines(self) -> u64 {
        match self {
            Video::Pal => 312,
            Video::Ntsc => 263,
        }
    }

    /// Cycles in a frame: 50.12 frames a second on PAL, 59.83 on NTSC.
    pub const fn frame_cycles(self) -> u64 {
        self.line_cycles() * self.lines()
    }

    /// CPU cycles in one period of the mains that drives the CIAs' time-of-day clocks:
    /// 50 Hz where the machine is PAL, 60 Hz where it is NTSC.
    pub const fn mains_cycles(self) -> u64 {
        match self {
            Video::Pal => 985_248 / 50,
            Video::Ntsc => 1_022_727 / 60,
        }
    }

    /// CIA 1 timer A's latch as the KERNAL leaves it (about 60 Hz on either machine).
    pub const fn cia_default_latch(self) -> u16 {
        match self {
            Video::Pal => 0x4025,
            Video::Ntsc => 0x4295,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Video::Pal => "PAL",
            Video::Ntsc => "NTSC",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Psid {
    pub version: u16,
    pub data_offset: usize,
    pub load_address: u16,
    pub init_address: u16,
    pub play_address: u16,
    pub songs: u32,
    pub start_song: u32,
    /// One bit per song (bit n = song n+1): 0 = VBI (frame rate), 1 = CIA timer A.
    pub speed: u32,
    pub name: String,
    pub author: String,
    pub released: String,
    /// The file is an RSID: it needs the full-machine host (rsid.rs).
    pub rsid: bool,
    /// RSID only: the tune is a BASIC program (header flag bit 1). Not hostable here.
    pub basic: bool,
    /// Not a SID file at all: Sidplayer music, a `.MUS` file, described as a header by
    /// [crate::mus_host::header]. Never set by [Psid::parse] or [Psid::parse_any].
    pub mus: bool,
    /// The machine the header names (v2 and later, flag bits 2 and 3). NTSC only when the
    /// header says NTSC alone: unknown and "either" are PAL, as are v1 files.
    pub video: Video,
    /// The chip the header asks for (v2 and later, flag bits 4 and 5). `None` when it
    /// says unknown or either, and for v1 files.
    pub model: Option<ChipModel>,
    /// How many SID chips the file is written for: 1, 2 (v3) or 3 (v4).
    pub sids: u32,
    /// The second and third chip: where each sits (`$D420` to `$D7E0`, `$DE00` to
    /// `$DFE0`) and the model the header asks for it (flag bits 6 and 7, 8 and 9), `None`
    /// for "as the first".
    pub extra_sids: Vec<(u16, Option<ChipModel>)>,
}

/// Whether a header's second or third SID address byte names one: even, and in
/// `$42..=$7E` (`$D420` to `$D7E0`) or `$E0..=$FE` (`$DE00` to `$DFE0`), as the SID file
/// format has it.
fn sid_address(byte: u8) -> bool {
    byte & 1 == 0 && ((0x42..=0x7E).contains(&byte) || (0xE0..=0xFE).contains(&byte))
}

impl Psid {
    /// Parse for the PSID-subset player: RSID and play-address-0 files are rejected.
    pub fn parse(bytes: &[u8]) -> Result<Psid, String> {
        // The file type is judged before anything else about the file.
        if bytes.len() >= 4 && &bytes[0..4] == b"RSID" {
            return Err("RSID needs full-machine hosting (raster IRQs, banking); the PSID subset rejects it".into());
        }
        // Likewise the play address, as before parse_any existed: a play-0 file is
        // refused for what it is, not for whatever else is wrong with it.
        if bytes.len() >= 14 && &bytes[0..4] == b"PSID" && bytes[12] == 0 && bytes[13] == 0 {
            return Err("play address 0: the tune installs its own IRQ handler; needs more than the PSID-subset scheduler".into());
        }
        let h = Self::parse_any(bytes)?;
        Ok(h)
    }

    /// Parse any SID file, RSID included (`rsid` says which host it needs).
    pub fn parse_any(bytes: &[u8]) -> Result<Psid, String> {
        if bytes.len() < 0x76 {
            return Err("file too short for a SID header".into());
        }
        let rsid = match &bytes[0..4] {
            b"PSID" => false,
            b"RSID" => true,
            _ => return Err("not a SID file (no PSID/RSID magic)".into()),
        };
        let u16be = |o: usize| u16::from_be_bytes([bytes[o], bytes[o + 1]]);
        let version = u16be(4);
        let header_data_offset = u16be(6) as usize;
        let mut load_address = u16be(8);
        let mut init_address = u16be(10);
        let play_address = u16be(12);
        let songs = u16be(14) as u32;
        let start_song = u16be(16) as u32;
        let speed = u32::from_be_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
        let text = |o: usize| String::from_utf8_lossy(&bytes[o..o + 32]).trim_end_matches('\0').to_string();
        let (name, author, released) = (text(22), text(54), text(86));

        let basic = rsid && bytes.len() >= 0x78 && u16be(0x76) & 0x02 != 0;
        let ntsc_only = version >= 2 && bytes.len() >= 0x78 && (u16be(0x76) >> 2) & 0x03 == 0x02;
        let video = if ntsc_only { Video::Ntsc } else { Video::Pal };
        let model = match if version >= 2 && bytes.len() >= 0x78 { (u16be(0x76) >> 4) & 0x03 } else { 0 } {
            1 => Some(ChipModel::Mos6581),
            2 => Some(ChipModel::Mos8580),
            _ => None,
        };
        let second = version >= 3 && bytes.len() >= 0x7C && sid_address(bytes[0x7A]);
        let third = version >= 4 && bytes.len() >= 0x7C && sid_address(bytes[0x7B]) && bytes[0x7B] != bytes[0x7A];
        let sids = 1 + second as u32 + third as u32;
        let chip = |byte: u8, shift: u32| {
            let model = match (u16be(0x76) >> shift) & 0x03 {
                1 => Some(ChipModel::Mos6581),
                2 => Some(ChipModel::Mos8580),
                _ => None,
            };
            (0xD000 | (byte as u16) << 4, model)
        };
        let mut extra_sids = Vec::new();
        if second {
            extra_sids.push(chip(bytes[0x7A], 6));
        }
        if third {
            extra_sids.push(chip(bytes[0x7B], 8));
        }
        let mut data_offset = header_data_offset;
        if data_offset >= bytes.len() {
            return Err("data offset beyond end of file".into());
        }
        // load address 0: the first two data bytes carry it (little-endian).
        if load_address == 0 {
            if bytes.len() < data_offset + 2 {
                return Err("missing embedded load address".into());
            }
            load_address = u16::from_le_bytes([bytes[data_offset], bytes[data_offset + 1]]);
            data_offset += 2;
        }
        // Init address 0: the load address, says the format. A BASIC tune's 0 means it
        // has no init routine.
        if init_address == 0 && !basic {
            init_address = load_address;
        }
        if songs == 0 {
            return Err("zero songs".into());
        }
        Ok(Psid {
            version,
            data_offset,
            load_address,
            init_address,
            play_address,
            songs,
            start_song,
            speed,
            name,
            author,
            released,
            rsid,
            basic,
            mus: false,
            video,
            model,
            sids,
            extra_sids,
        })
    }

    /// Whether `subsong` (0-based) is CIA-timer driven (the header speed bit; songs
    /// beyond 32 share bit 31, per the spec).
    /// The chip a read of the first chip's registers answers as: the header's, an 8580
    /// when it names none (the default of every tool here).
    pub fn read_model(&self) -> ChipModel {
        self.model.unwrap_or(ChipModel::Mos8580)
    }

    /// The same for the second and third chip, with where each sits.
    pub fn extra_read_models(&self) -> impl Iterator<Item = (u16, ChipModel)> + '_ {
        self.extra_sids.iter().map(|&(base, model)| (base, model.unwrap_or(self.read_model())))
    }

    pub fn cia_speed(&self, subsong: u32) -> bool {
        self.speed & (1 << subsong.min(31)) != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(magic: &[u8; 4], load: u16, init: u16, play: u16, songs: u16, speed: u32, data: &[u8]) -> Vec<u8> {
        let mut b = vec![0u8; 0x7C];
        b[0..4].copy_from_slice(magic);
        b[4..6].copy_from_slice(&2u16.to_be_bytes()); // version 2
        b[6..8].copy_from_slice(&0x7Cu16.to_be_bytes());
        b[8..10].copy_from_slice(&load.to_be_bytes());
        b[10..12].copy_from_slice(&init.to_be_bytes());
        b[12..14].copy_from_slice(&play.to_be_bytes());
        b[14..16].copy_from_slice(&songs.to_be_bytes());
        b[16..18].copy_from_slice(&1u16.to_be_bytes());
        b[18..22].copy_from_slice(&speed.to_be_bytes());
        b[22..25].copy_from_slice(b"t\0\0");
        b.extend_from_slice(data);
        b
    }

    #[test]
    fn parses_a_v2_header() {
        let b = header(b"PSID", 0x1000, 0x1000, 0x1003, 3, 0b101, &[0xEA, 0xEA]);
        let h = Psid::parse(&b).unwrap();
        assert_eq!((h.load_address, h.init_address, h.play_address), (0x1000, 0x1000, 0x1003));
        assert_eq!(h.songs, 3);
        assert!(h.cia_speed(0) && !h.cia_speed(1) && h.cia_speed(2));
        assert_eq!(h.data_offset, 0x7C);
    }

    #[test]
    fn the_header_names_the_machine() {
        // Flag bits 2 and 3: 0 unknown, 1 PAL, 2 NTSC, 3 either. Only NTSC alone is NTSC.
        for (bits, video) in [(0u16, Video::Pal), (1, Video::Pal), (2, Video::Ntsc), (3, Video::Pal)] {
            let mut b = header(b"PSID", 0x1000, 0x1000, 0x1003, 1, 0, &[0xEA]);
            b[0x76..0x78].copy_from_slice(&(bits << 2).to_be_bytes());
            assert_eq!(Psid::parse(&b).unwrap().video, video, "flag bits {bits}");
        }
        assert_eq!((Video::Pal.frame_cycles(), Video::Ntsc.frame_cycles()), (19_656, 17_095));
        // About 60 calls a second from the KERNAL's timer on either machine.
        for video in [Video::Pal, Video::Ntsc] {
            let hz = video.clock_hz() as f64 / (video.cia_default_latch() as f64 + 1.0);
            assert!((hz - 60.0).abs() < 0.01, "{} {hz}", video.name());
        }
    }

    #[test]
    fn the_header_names_the_chip_and_counts_the_chips() {
        // Flag bits 4 and 5: 0 unknown, 1 6581, 2 8580, 3 either.
        for (bits, model) in [(0u16, None), (1, Some(ChipModel::Mos6581)), (2, Some(ChipModel::Mos8580)), (3, None)] {
            let mut b = header(b"PSID", 0x1000, 0x1000, 0x1003, 1, 0, &[0xEA]);
            b[0x76..0x78].copy_from_slice(&(bits << 4).to_be_bytes());
            assert_eq!(Psid::parse(&b).unwrap().model, model, "flag bits {bits}");
            // A v1 file has no flags, whatever the bytes there say.
            b[4..6].copy_from_slice(&1u16.to_be_bytes());
            assert_eq!(Psid::parse(&b).unwrap().model, None);
        }
        // (version, second address, third address) -> chips.
        for (version, second, third, sids) in [
            (2u16, 0x42u8, 0x44u8, 1), // v2 has no such fields
            (3, 0x00, 0x00, 1),
            (3, 0x42, 0x44, 2), // the third is a v4 field
            (3, 0x43, 0x00, 1), // odd
            (3, 0x40, 0x00, 1), // $D400 itself
            (3, 0x80, 0x00, 1), // $D800: the colour RAM
            (3, 0xE0, 0x00, 2),
            (4, 0x42, 0x44, 3),
            (4, 0x42, 0x42, 2), // the same address twice
            (4, 0x00, 0x50, 2),
            (4, 0x7E, 0xFE, 3),
        ] {
            let mut b = header(b"PSID", 0x1000, 0x1000, 0x1003, 1, 0, &[0xEA]);
            b[4..6].copy_from_slice(&version.to_be_bytes());
            (b[0x7A], b[0x7B]) = (second, third);
            assert_eq!(Psid::parse(&b).unwrap().sids, sids, "v{version} {second:02X} {third:02X}");
        }
        // Where the other chips sit, and their models: 6581, then "as the first".
        let mut b = header(b"PSID", 0x1000, 0x1000, 0x1003, 1, 0, &[0xEA]);
        b[4..6].copy_from_slice(&4u16.to_be_bytes());
        (b[0x7A], b[0x7B]) = (0x42, 0xE0);
        b[0x76..0x78].copy_from_slice(&(0x02u16 << 4 | 0x01 << 6).to_be_bytes());
        let head = Psid::parse(&b).unwrap();
        assert_eq!(head.model, Some(ChipModel::Mos8580));
        assert_eq!(head.extra_sids, [(0xD420, Some(ChipModel::Mos6581)), (0xDE00, None)]);
    }

    #[test]
    fn embedded_load_address() {
        let b = header(b"PSID", 0, 0x2000, 0x2003, 1, 0, &[0x00, 0x20, 0xEA]);
        let h = Psid::parse(&b).unwrap();
        assert_eq!(h.load_address, 0x2000);
        // Init address 0 is the load address, embedded or not.
        let b = header(b"PSID", 0, 0, 0x2003, 1, 0, &[0x00, 0x20, 0xEA]);
        assert_eq!(Psid::parse(&b).unwrap().init_address, 0x2000);
        let h = Psid::parse(&header(b"PSID", 0, 0x2000, 0x2003, 1, 0, &[0x00, 0x20, 0xEA])).unwrap();
        assert_eq!(h.data_offset, 0x7C + 2);
    }

    #[test]
    fn rejects_rsid_and_play_zero() {
        let b = header(b"RSID", 0x1000, 0x1000, 0x1003, 1, 0, &[]);
        assert!(Psid::parse(&b).unwrap_err().contains("RSID"));
        let b = header(b"PSID", 0x1000, 0x1000, 0x0000, 1, 0, &[]);
        assert!(Psid::parse(&b).unwrap_err().contains("play address 0"));
    }
}
