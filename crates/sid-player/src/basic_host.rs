//! The host of a BASIC tune: an RSID file with the BASIC flag, its program run by the
//! small BASIC of [crate::basic] and not by a 6502. The fourth host of [crate::Tune],
//! so every tool takes such a file.
//!
//! Only the simple programs: those whose every keyword [crate::basic] runs. The rest
//! are refused when loaded, with the keyword or the reason named. A program that runs
//! into something that needs the machine itself (a POKE to the interrupt's vector or
//! timers) ends the tune there with an error; one that ends, or stops on an error of
//! its own as it would on the machine, goes quiet and the frames go on.
//!
//! Time is by [crate::basic::Costs], PROVISIONAL: a tune's tempo here is as near as
//! those costs are (agent_docs/research-basic-tunes.md).

use crate::basic::{Basic, Costs};
use crate::psid::Psid;
use crate::{RegWrite, Video};

pub struct BasicHost {
    basic: Basic,
    video: Video,
    /// Machine time of the next frame's start.
    now: u64,
    /// Writes made by a statement that ran past the frame it started in.
    held: Vec<RegWrite>,
    pub header: Psid,
}

impl BasicHost {
    /// [subsong] is what the program finds at 780, where HVSC's BASIC files look for it.
    pub fn load_as(bytes: &[u8], subsong: u32, video: Video) -> Result<Self, String> {
        Self::load_with(bytes, subsong, video, Costs::DEFAULT)
    }

    /// [BasicHost::load_as] with costs of the caller's: for a fit.
    pub fn load_with(bytes: &[u8], subsong: u32, video: Video, costs: Costs) -> Result<Self, String> {
        let header = Psid::parse_any(bytes)?;
        if !header.basic {
            return Err("not a BASIC tune (an RSID file with the BASIC flag)".into());
        }
        if subsong >= header.songs {
            return Err(format!("subsong {subsong} out of range (tune has {})", header.songs));
        }
        let jiffy = video.cia_default_latch() as u64 + 1;
        let basic = Basic::with_costs(&bytes[header.data_offset..], header.load_address, subsong.min(255) as u8, jiffy, video.frame_cycles(), costs)?;
        Ok(BasicHost { basic, video, now: 0, held: Vec::new(), header })
    }

    pub fn video(&self) -> Video {
        self.video
    }

    /// A video frame: the program runs on its own, so a frame is only how the writes
    /// are handed out.
    pub fn frame_cycles(&self) -> u64 {
        self.video.frame_cycles()
    }

    pub fn machine_time(&self) -> u64 {
        self.now
    }

    /// Why the program is no longer running, once it is not: "END", or the error it
    /// stopped on and its line.
    pub fn stopped(&self) -> Option<&str> {
        self.basic.stopped()
    }

    /// The writes of the next video frame, in machine time.
    pub fn play_frame(&mut self) -> Result<Vec<RegWrite>, String> {
        let end = self.now + self.frame_cycles();
        self.basic.run_until(end);
        self.held.extend(self.basic.take_writes());
        let later = self.held.iter().position(|w| w.cycle >= end).unwrap_or(self.held.len());
        let writes: Vec<RegWrite> = self.held.drain(..later).collect();
        self.now = end;
        match self.basic.stopped() {
            Some(why) if why.starts_with("a POKE") && writes.is_empty() && self.held.is_empty() => Err(format!("BASIC: {why}, which this player does not have")),
            _ => Ok(writes),
        }
    }
}

/// A BASIC program as the SID file HVSC would hold it in: for tests.
#[cfg(test)]
pub(crate) fn sid_file(program: &[u8], songs: u16) -> Vec<u8> {
    let mut file = vec![0u8; 0x7C];
    file[..4].copy_from_slice(b"RSID");
    file[5] = 2;
    file[7] = 0x7C;
    file[14..16].copy_from_slice(&songs.to_be_bytes());
    file[17] = 1;
    file[0x77] = 0x02;
    file.extend([0x01, 0x08]);
    file.extend(program);
    file
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::basic::{tokenize, Costs};
    use crate::Tune;

    const K: Costs = Costs::DEFAULT;

    fn writes_of(source: &str, subsong: u32, frames: usize) -> (Vec<RegWrite>, BasicHost) {
        let mut host = BasicHost::load_as(&sid_file(&tokenize(source), 2), subsong, Video::Pal).expect("loads");
        let mut all = Vec::new();
        for _ in 0..frames {
            all.extend(host.play_frame().expect("plays"));
        }
        (all, host)
    }

    fn values(writes: &[RegWrite]) -> Vec<(u8, u8)> {
        writes.iter().map(|w| (w.addr, w.val)).collect()
    }

    #[test]
    fn a_tune_reads_its_notes_and_pokes_them() {
        let source = "
            10 S=54272:POKES+24,15:POKE54277,9
            20 READA,D:IFA<0THENEND
            30 POKES+1,A:POKES+4,33:FORT=1TOD:NEXT:POKES+4,32
            40 GOTO20
            50 DATA 25,100, 28 ,200,-1,0";
        let (writes, host) = writes_of(source, 0, 50);
        assert_eq!(values(&writes), [(24, 15), (5, 9), (1, 25), (4, 33), (4, 32), (1, 28), (4, 33), (4, 32)]);
        assert_eq!(host.stopped(), Some("END"));
        assert!(writes.windows(2).all(|p| p[0].cycle <= p[1].cycle));
        // The second note is held twice as long as the first, by the loop alone.
        let (first, second) = (writes[4].cycle - writes[3].cycle, writes[7].cycle - writes[6].cycle);
        let each = (second - first) as f64 / 100.0;
        let expected = (K.next + K.statement + K.char * 2) as f64 * (100 + K.stolen_percent) as f64 / 100.0;
        assert!((each - expected).abs() < 1.0, "a pass of the loop took {each} cycles, {expected} by the costs");
    }

    #[test]
    fn the_subsong_is_found_at_780() {
        let source = "
            1 SYS42926:T=PEEK(780)+1
            2 ONTGOSUB10,20:POKE54296,T:END
            10 POKE54273,1:RETURN
            20 POKE54273,2:RETURN";
        assert_eq!(values(&writes_of(source, 0, 3).0), [(1, 1), (24, 1)]);
        assert_eq!(values(&writes_of(source, 1, 3).0), [(1, 2), (24, 2)]);
    }

    #[test]
    fn the_jiffy_clock_runs_at_sixty_a_second() {
        let source = "
            10 T=TI+30
            20 IFTI<TTHEN20
            30 POKE54296,15";
        let (writes, _) = writes_of(source, 0, 60);
        let half_second = Video::Pal.clock_hz() as f64 / 2.0;
        let at = writes[0].cycle as f64;
        assert!((at - half_second).abs() < half_second * 0.03, "thirty jiffies took {at} cycles");
    }

    #[test]
    fn loops_and_flow_go_as_the_language_has_them() {
        let source = "
            10 DIMA(3):FORI=0TO3:A(I)=I*2:NEXT
            20 FORI=5TO1:POKE54272,I:NEXTI
            30 FORI=1TO2:FORJ=3TO1STEP-1:POKE54273,I*10+J:NEXTJ,I
            40 IF1=2THENPOKE54274,99:POKE54274,98
            50 IFNOT(A(3)<>6ORA(1)>=3)AND-1THENPOKE54275,A(2)+INT(7/2)
            60 A$=\"AB\"+CHR$(67):IFA$=\"ABC\"THENPOKE54276,ABS(-4)+SGN(-9)
            70 RESTORE:READB$,C:POKE54277,C
            80 GOTO100
            90 POKE54278,1
            100 POKE54278,2:END
            105 REM DATA 9,9
            107 Q=1:DATA \"X,Y\",1E1
            110 NOTE DATA 8,8";
        let (writes, host) = writes_of(source, 0, 20);
        assert_eq!(host.stopped(), Some("END"));
        assert_eq!(values(&writes), [(0, 5), (1, 13), (1, 12), (1, 11), (1, 23), (1, 22), (1, 21), (3, 7), (4, 3), (5, 10), (6, 2)]);
    }

    #[test]
    fn an_error_of_the_programs_own_stops_it_where_the_machine_would() {
        let (writes, host) = writes_of("10 POKE54296,15:READA\n20 POKE54296,1", 0, 3);
        assert_eq!(values(&writes), [(24, 15)]);
        assert_eq!(host.stopped(), Some("?OUT OF DATA ERROR in line 10"));
        let (_, host) = writes_of("10 POKE54296,256", 0, 3);
        assert_eq!(host.stopped(), Some("?ILLEGAL QUANTITY ERROR in line 10"));
    }

    #[test]
    fn a_loop_in_a_subroutine_leaves_the_callers_loop_and_the_way_back() {
        // Line 10 leaves a loop on T open; the subroutine's own loop on T must not
        // close it, or the GOSUB with it.
        let source = "
            10 FORT=1TO9:IFT=2THEN30
            20 NEXT
            30 GOSUB100:POKE54272,T:END
            100 FORT=5TO6:POKE54273,T:NEXT:RETURN";
        let (writes, host) = writes_of(source, 0, 20);
        assert_eq!(host.stopped(), Some("END"));
        assert_eq!(values(&writes), [(1, 5), (1, 6), (0, 7)]);
    }

    #[test]
    fn a_broken_file_is_an_error_and_not_a_crash() {
        // A line that nothing ends, up to the top of memory.
        let mut host = BasicHost::load_as(&sid_file(&vec![b'A'; 0x10000], 1), 0, Video::Pal).expect("loads");
        host.play_frame().expect("plays");
        assert_eq!(host.stopped(), Some("?SYNTAX ERROR in line 16705"));
        // Arrays larger than the machine.
        let (_, host) = writes_of("10 A(1,1,1,1,1,1,1,1,1)=1", 0, 3);
        assert_eq!(host.stopped(), Some("?OUT OF MEMORY ERROR in line 10"));
        let (_, host) = writes_of("10 DIMA(32766,32766,32766,32766,32766)", 0, 3);
        assert_eq!(host.stopped(), Some("?OUT OF MEMORY ERROR in line 10"));
    }

    #[test]
    fn what_is_not_run_is_refused_by_name() {
        let load = |source: &str| BasicHost::load_as(&sid_file(&tokenize(source), 1), 0, Video::Pal).err().expect("refused");
        assert!(load("10 GETA$").contains("line 10 uses GET"));
        assert!(load("10 X=SQR(4)").contains("uses SQR"));
        assert!(load("10 SYS49152").contains("machine code"));
        BasicHost::load_as(&sid_file(&tokenize("10 REM GET RND SYS\n20 PRINT\"GET\":DATA SYS"), 1), 0, Video::Pal).expect("a keyword in a remark, a string or DATA is text");
        let mut host = BasicHost::load_as(&sid_file(&tokenize("10 POKE54296,15:POKE788,52"), 1), 0, Video::Pal).expect("loads");
        assert_eq!(values(&host.play_frame().expect("the write before it")), [(24, 15)]);
        assert!(host.play_frame().unwrap_err().contains("interrupt"));
    }

    #[test]
    fn a_tune_takes_a_basic_file() {
        let file = sid_file(&tokenize("10 POKE54296,15\n20 GOTO20"), 1);
        let mut tune = Tune::load(&file, 0).expect("a BASIC tune loads");
        assert_eq!(values(&tune.play_frame().unwrap()), [(24, 15)]);
        assert_eq!(tune.machine_time(), Video::Pal.frame_cycles());
        assert!(tune.play_frame().unwrap().is_empty());
    }

    #[test]
    fn powers_and_free_memory() {
        let source = "
            10 POKE54272,2^3:POKE54273,-2^2+9:POKE54274,2^3^2
            20 POKE54275,INT(440*2^(3/12)+.5)-500:POKE54276,4^.5*10+.5:POKE54277,2^-1*8
            30 POKE54278,(-2)^3+9:IFFRE(0)<0THENPOKE54279,1
            40 POKE54280,(-2)^.5";
        let (writes, host) = writes_of(source, 0, 100);
        assert_eq!((values(&writes), host.stopped()), (vec![(0, 8), (1, 5), (2, 64), (3, 23), (4, 20), (5, 4), (6, 1), (7, 1)], Some("?ILLEGAL QUANTITY ERROR in line 40")));
        assert_eq!(host.stopped(), Some("?ILLEGAL QUANTITY ERROR in line 40"));
    }

    #[test]
    fn random_numbers_are_the_same_every_time() {
        let source = "
            10 FORI=1TO40:X=RND(1):IFX<0ORX>=1THENPOKE54272,99
            20 POKE54273,INT(X*256):NEXT:X=RND(-3):POKE54274,INT(RND(1)*256):X=RND(-3):POKE54274,INT(RND(0)*256)";
        let (first, _) = writes_of(source, 0, 200);
        let (second, _) = writes_of(source, 0, 200);
        assert_eq!(first.len(), 42);
        assert_eq!(values(&first), values(&second));
        assert!(first.iter().all(|w| w.addr != 0), "a number outside 0 to 1");
        let drawn: std::collections::BTreeSet<u8> = first[..40].iter().map(|w| w.val).collect();
        assert!(drawn.len() > 30, "{} different of 40", drawn.len());
        assert_eq!(first[40].val, first[41].val, "the same seed, the same number");
    }

    #[test]
    fn printing_takes_time_and_scrolling_more() {
        let time = |source: &str| writes_of(source, 0, 400).0[0].cycle;
        let few = time("10 FORI=1TO10:PRINT\"HELLO\":NEXT:POKE54296,15");
        let many = time("10 FORI=1TO40:PRINT\"HELLO\":NEXT:POKE54296,15");
        // Thirty more lines, of which sixteen or so move the screen.
        assert!(many - few > 16 * K.scroll, "{few} and {many}");
    }
}
