//! A small Commodore BASIC V2 for the simple BASIC tunes of HVSC: the programs that
//! READ notes from DATA, POKE the SID and wait in a FOR loop or on the jiffy clock
//! (agent_docs/research-basic-tunes.md). No ROM and no KERNAL: the language as
//! documented, run over the tokenized program in memory, with no screen, no keyboard
//! and no 6502. What it gives is the program's SID writes, each with the chip cycle it
//! falls on.
//!
//! Time. A BASIC tune's tempo is how long the interpreter in the ROM takes, so every
//! statement, character scanned, digit converted and operator is charged a cost in
//! cycles ([Costs]). PROVISIONAL, all of them: reasoned from what each step has to do,
//! then fitted as a set on a few recordings (agent_docs/research-basic-tunes.md). The jiffy clock (TI) is exact.
//!
//! A keyword outside the set below is refused when the program is loaded, with its
//! name. What goes wrong while it runs (an error the real machine would stop on, a
//! POKE that needs the machine's interrupt or timers) stops the program there and is
//! kept in [Basic::stopped].

use crate::RegWrite;

/// What each step costs, in CPU cycles. PROVISIONAL throughout (module docs): the
/// values of [Costs::DEFAULT] are where they were last fitted, and the example
/// basic_times prints what a fit needs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Costs {
    /// Share of the machine's time the program does not get: the video chip's bad
    /// lines and the KERNAL's interrupt sixty times a second. Applied to every cost,
    /// in percent.
    pub stolen_percent: u64,
    /// Taking up a statement: the STOP key looked at, the keyword found.
    pub statement: u64,
    /// One byte of program text read.
    pub char: u64,
    /// One digit of a number in the text or in DATA: times ten, plus the digit.
    pub digit: u64,
    /// A variable found: the first in the table, and each one before it.
    pub variable: u64,
    pub variable_each: u64,
    pub array_element: u64,
    pub assign: u64,
    pub add: u64,
    pub multiply: u64,
    pub divide: u64,
    pub compare: u64,
    pub logic: u64,
    pub function: u64,
    /// A power: the ROM takes a logarithm, multiplies and takes the exponential. Not
    /// fitted on any tune.
    pub power: u64,
    pub peek: u64,
    pub poke: u64,
    pub for_loop: u64,
    /// NEXT: the step added, the limit compared, back to the loop's start.
    pub next: u64,
    pub goto: u64,
    /// Each line a GOTO or GOSUB passes looking for its target.
    pub line_searched: u64,
    pub gosub: u64,
    pub return_to: u64,
    pub if_test: u64,
    /// Each byte of the rest of a line skipped by a false IF, a REM or a DATA.
    pub skipped: u64,
    pub read: u64,
    pub print: u64,
    pub print_char: u64,
    /// A number made into its digits for PRINT.
    pub print_number: u64,
    /// The screen moved up a line.
    pub scroll: u64,
    pub clear_screen: u64,
}

impl Costs {
    pub const DEFAULT: Costs = Costs {
        stolen_percent: 12,
        statement: 120,
        char: 33,
        digit: 780,
        variable: 170,
        variable_each: 39,
        array_element: 1650,
        assign: 220,
        add: 640,
        multiply: 3500,
        divide: 6050,
        compare: 510,
        logic: 960,
        function: 830,
        power: 45_000,
        peek: 1150,
        poke: 1050,
        for_loop: 1400,
        next: 770,
        goto: 330,
        line_searched: 70,
        gosub: 480,
        return_to: 440,
        if_test: 220,
        skipped: 26,
        read: 480,
        print: 280,
        print_char: 830,
        print_number: 5500,
        scroll: 62_000,
        clear_screen: 22_000,
    };

    /// Every cost by its name, to read or change: for a fit.
    pub fn fields(&mut self) -> [(&'static str, &mut u64); 31] {
        [
            ("stolen_percent", &mut self.stolen_percent),
            ("statement", &mut self.statement),
            ("char", &mut self.char),
            ("digit", &mut self.digit),
            ("variable", &mut self.variable),
            ("variable_each", &mut self.variable_each),
            ("array_element", &mut self.array_element),
            ("assign", &mut self.assign),
            ("add", &mut self.add),
            ("multiply", &mut self.multiply),
            ("divide", &mut self.divide),
            ("compare", &mut self.compare),
            ("logic", &mut self.logic),
            ("function", &mut self.function),
            ("power", &mut self.power),
            ("peek", &mut self.peek),
            ("poke", &mut self.poke),
            ("for_loop", &mut self.for_loop),
            ("next", &mut self.next),
            ("goto", &mut self.goto),
            ("line_searched", &mut self.line_searched),
            ("gosub", &mut self.gosub),
            ("return_to", &mut self.return_to),
            ("if_test", &mut self.if_test),
            ("skipped", &mut self.skipped),
            ("read", &mut self.read),
            ("print", &mut self.print),
            ("print_char", &mut self.print_char),
            ("print_number", &mut self.print_number),
            ("scroll", &mut self.scroll),
            ("clear_screen", &mut self.clear_screen),
        ]
    }
}

const T_END: u8 = 0x80;
const T_FOR: u8 = 0x81;
const T_NEXT: u8 = 0x82;
const T_DATA: u8 = 0x83;
const T_DIM: u8 = 0x86;
const T_READ: u8 = 0x87;
const T_LET: u8 = 0x88;
const T_GOTO: u8 = 0x89;
const T_RUN: u8 = 0x8A;
const T_IF: u8 = 0x8B;
const T_RESTORE: u8 = 0x8C;
const T_GOSUB: u8 = 0x8D;
const T_RETURN: u8 = 0x8E;
const T_REM: u8 = 0x8F;
const T_STOP: u8 = 0x90;
const T_ON: u8 = 0x91;
const T_POKE: u8 = 0x97;
const T_PRINT: u8 = 0x99;
const T_CLR: u8 = 0x9C;
const T_SYS: u8 = 0x9E;
const T_TAB: u8 = 0xA3;
const T_TO: u8 = 0xA4;
const T_SPC: u8 = 0xA6;
const T_THEN: u8 = 0xA7;
const T_NOT: u8 = 0xA8;
const T_STEP: u8 = 0xA9;
const T_PLUS: u8 = 0xAA;
const T_MINUS: u8 = 0xAB;
const T_TIMES: u8 = 0xAC;
const T_OVER: u8 = 0xAD;
const T_POWER: u8 = 0xAE;
const T_AND: u8 = 0xAF;
const T_OR: u8 = 0xB0;
const T_GREATER: u8 = 0xB1;
const T_EQUAL: u8 = 0xB2;
const T_LESS: u8 = 0xB3;
const T_SGN: u8 = 0xB4;
const T_INT: u8 = 0xB5;
const T_ABS: u8 = 0xB6;
const T_FRE: u8 = 0xB8;
const T_RND: u8 = 0xBB;
const T_PEEK: u8 = 0xC2;
const T_CHR: u8 = 0xC7;
const T_GO: u8 = 0xCB;

/// Every keyword of BASIC V2 in token order, from [T_END].
pub const KEYWORDS: [&str; 76] = [
    "END", "FOR", "NEXT", "DATA", "INPUT#", "INPUT", "DIM", "READ", "LET", "GOTO", "RUN", "IF", "RESTORE", "GOSUB", "RETURN", "REM", "STOP", "ON", "WAIT", "LOAD", "SAVE", "VERIFY",
    "DEF", "POKE", "PRINT#", "PRINT", "CONT", "LIST", "CLR", "CMD", "SYS", "OPEN", "CLOSE", "GET", "NEW", "TAB(", "TO", "FN", "SPC(", "THEN", "NOT", "STEP", "+", "-", "*", "/", "^", "AND",
    "OR", ">", "=", "<", "SGN", "INT", "ABS", "USR", "FRE", "POS", "SQR", "RND", "LOG", "EXP", "COS", "SIN", "TAN", "ATN", "PEEK", "LEN", "STR$", "VAL", "ASC", "CHR$", "LEFT$", "RIGHT$",
    "MID$", "GO",
];

/// The tokens this interpreter runs. The rest are refused at load.
const KNOWN: [u8; 44] = [
    T_POWER, T_FRE, T_RND,
    T_END, T_FOR, T_NEXT, T_DATA, T_DIM, T_READ, T_LET, T_GOTO, T_RUN, T_IF, T_RESTORE, T_GOSUB, T_RETURN, T_REM, T_STOP, T_ON, T_POKE, T_PRINT, T_CLR, T_SYS, T_TAB, T_TO, T_SPC, T_THEN,
    T_NOT, T_STEP, T_PLUS, T_MINUS, T_TIMES, T_OVER, T_AND, T_OR, T_GREATER, T_EQUAL, T_LESS, T_SGN, T_INT, T_ABS, T_PEEK, T_CHR, T_GO,
];

/// SYS 42926 is the interpreter's own statement loop: the program goes on with what
/// follows. HVSC's BASIC files often start with it. No other SYS is run.
const SYS_NEXT_STATEMENT: &[u8] = b"42926";

/// Where RND starts. Not the ROM's sequence, which would need the ROM's arithmetic: a
/// generator of our own from a fixed seed, so a tune that draws its notes plays the
/// same notes every time here, and other notes than on the machine.
const RANDOM_SEED: u32 = 0x2A6D_365B;

/// Where a BASIC program is loaded.
pub const PROGRAM_START: usize = 0x0801;
/// The DATA pointer of a program that has read nothing ([Basic::data]).
const DATA_START: (isize, usize, bool) = (-1, PROGRAM_START - 1, false);

#[derive(Clone, Debug, PartialEq)]
enum Value {
    Number(f64),
    Text(Vec<u8>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Name {
    first: u8,
    second: u8,
    /// b'%', b'$' or 0.
    kind: u8,
}

struct Array {
    name: Name,
    sizes: Vec<usize>,
    values: Vec<Value>,
}

enum Frame {
    For { variable: usize, limit: f64, step: f64, line: usize, at: usize },
    Gosub { line: usize, at: usize },
}

/// Why a program is no longer running.
enum Stop {
    End,
    Error(String),
}

type Run<T> = Result<T, Stop>;

fn error<T>(what: &str) -> Run<T> {
    Err(Stop::Error(what.to_string()))
}

/// A BASIC program and the machine it sees.
pub struct Basic {
    mem: Vec<u8>,
    /// Where each line's text starts (after its number), in program order.
    lines: Vec<(u16, usize)>,
    line: usize,
    at: usize,
    variables: Vec<(Name, Value)>,
    arrays: Vec<Array>,
    stack: Vec<Frame>,
    /// The DATA pointer: the line and the byte the next READ starts at, and whether
    /// that byte is inside a DATA statement. Before the first READ it stands on the
    /// zero byte ahead of the program, as the end of a line before the first.
    data: (isize, usize, bool),
    costs: Costs,
    /// Machine time, in hundredths of a cycle: costs carry [Costs::stolen_percent].
    time: u64,
    /// Machine time the jiffy clock counts from.
    clock_from: u64,
    jiffy_cycles: u64,
    frame_cycles: u64,
    writes: Vec<RegWrite>,
    stopped: Option<String>,
    subsong: u8,
    /// The state of RND ([Basic::random]).
    random: u32,
    column: u32,
    row: u32,
}

impl Basic {
    /// The program of image [data], loaded at [load_address], ready to run from its
    /// first line. [jiffy_cycles] is the period of the KERNAL's interrupt and
    /// [frame_cycles] a video frame, on the machine it runs on.
    pub fn new(data: &[u8], load_address: u16, subsong: u8, jiffy_cycles: u64, frame_cycles: u64) -> Result<Basic, String> {
        Self::with_costs(data, load_address, subsong, jiffy_cycles, frame_cycles, Costs::DEFAULT)
    }

    /// [Basic::new] with costs of the caller's.
    pub fn with_costs(data: &[u8], load_address: u16, subsong: u8, jiffy_cycles: u64, frame_cycles: u64, costs: Costs) -> Result<Basic, String> {
        if load_address as usize != PROGRAM_START {
            return Err(format!("BASIC: the program is loaded at {load_address:#06X}, not at 0x0801"));
        }
        let mut mem = vec![0u8; 0x10000];
        // The last byte of memory stays zero, so a line the file does not end is ended
        // there and no scan for a line's end leaves the memory.
        let room = (0xFFFF - PROGRAM_START).min(data.len());
        mem[PROGRAM_START..PROGRAM_START + room].copy_from_slice(&data[..room]);
        let end = PROGRAM_START + room;
        // The lines are found as the machine finds them when it has loaded a program:
        // each runs to its zero byte and the next follows. The link a file holds for a
        // line is not believed, only asked whether it is there: a zero high byte ends
        // the program, and so does the end of the file.
        let mut lines = Vec::new();
        let mut at = PROGRAM_START;
        while at + 4 < end && mem[at + 1] != 0 {
            lines.push((mem[at + 2] as u16 | (mem[at + 3] as u16) << 8, at + 4));
            at += 4;
            while mem[at] != 0 {
                at += 1;
            }
            at += 1;
        }
        if lines.is_empty() {
            return Err("BASIC: the program has no lines".into());
        }
        // What the program finds in memory: its own bounds, the colours of a machine
        // just switched on.
        let program_end = at + 2;
        for (address, value) in [(43, 0x01), (44, 0x08), (45, program_end as u8), (46, (program_end >> 8) as u8), (55, 0x00), (56, 0xA0), (646, 14), (0xD020, 14), (0xD021, 6), (0xD011, 0x1B), (1, 0x37)] {
            mem[address] = value;
        }
        let basic = Basic {
            mem,
            line: 0,
            at: lines[0].1,
            lines,
            variables: Vec::new(),
            arrays: Vec::new(),
            stack: Vec::new(),
            data: DATA_START,
            costs,
            time: 0,
            clock_from: 0,
            jiffy_cycles: jiffy_cycles.max(1),
            frame_cycles: frame_cycles.max(1),
            writes: Vec::new(),
            stopped: None,
            subsong,
            random: RANDOM_SEED,
            column: 0,
            row: 0,
        };
        basic.refuse_unknown()?;
        Ok(basic)
    }

    /// Every keyword of the program is one this interpreter runs, or the name of the
    /// first that is not.
    fn refuse_unknown(&self) -> Result<(), String> {
        for &(number, start) in &self.lines {
            let (mut at, mut quoted, mut data) = (start, false, false);
            while self.mem[at] != 0 {
                let c = self.mem[at];
                at += 1;
                if c == b'"' {
                    quoted = !quoted;
                } else if quoted {
                } else if data {
                    data = c != b':';
                } else if c == T_REM {
                    break;
                } else if c == T_DATA {
                    data = true;
                } else if c == T_SYS {
                    let rest: Vec<u8> = self.mem[at..].iter().copied().take_while(|&b| b != 0 && b != b':').filter(|&b| b != b' ').collect();
                    if rest != SYS_NEXT_STATEMENT {
                        return Err(format!("BASIC: line {number} calls machine code (SYS), and only the program's BASIC is run here"));
                    }
                } else if c == 0xFF || (c >= 0x80 && !KNOWN.contains(&c)) {
                    let name = if c == 0xFF { "the pi sign" } else { KEYWORDS.get((c - 0x80) as usize).copied().unwrap_or("an unknown token") };
                    return Err(format!("BASIC: line {number} uses {name}, which this player does not have"));
                }
            }
        }
        Ok(())
    }

    /// Machine time, in cycles.
    pub fn cycles(&self) -> u64 {
        self.time / 100
    }

    /// Why the program stopped, once it has: "END" for a program that ran to its end.
    pub fn stopped(&self) -> Option<&str> {
        self.stopped.as_deref()
    }

    /// The SID writes made so far and not yet taken, in time order.
    pub fn take_writes(&mut self) -> Vec<RegWrite> {
        std::mem::take(&mut self.writes)
    }

    /// Run statements until machine time has reached [cycle] or the program stops.
    /// The statement under way when time runs out is finished.
    pub fn run_until(&mut self, cycle: u64) {
        while self.stopped.is_none() && self.cycles() < cycle {
            if let Err(stop) = self.statement() {
                self.stopped = Some(match stop {
                    Stop::End => "END".to_string(),
                    Stop::Error(what) => format!("{what} in line {}", self.lines[self.line.min(self.lines.len() - 1)].0),
                });
            }
        }
    }

    fn cost(&mut self, cycles: u64) {
        self.time += cycles * (100 + self.costs.stolen_percent);
    }

    /// The next byte of the program that is not a space, not taken. Zero at a line's end.
    fn peek(&mut self) -> u8 {
        while self.mem[self.at] == b' ' {
            self.at += 1;
            self.cost(self.costs.char);
        }
        self.mem[self.at]
    }

    fn take(&mut self) -> u8 {
        let c = self.peek();
        if c != 0 {
            self.at += 1;
            self.cost(self.costs.char);
        }
        c
    }

    fn expect(&mut self, c: u8) -> Run<()> {
        if self.take() == c {
            Ok(())
        } else {
            error("?SYNTAX ERROR")
        }
    }

    /// Skip to the end of the line without reading it as program.
    fn skip_line(&mut self) {
        while self.mem[self.at] != 0 {
            self.at += 1;
            self.cost(self.costs.skipped);
        }
    }

    /// Skip to the end of a DATA statement: a colon outside quotes, or the line's end.
    fn skip_data(&mut self) {
        let mut quoted = false;
        while self.mem[self.at] != 0 && (quoted || self.mem[self.at] != b':') {
            quoted ^= self.mem[self.at] == b'"';
            self.at += 1;
            self.cost(self.costs.skipped);
        }
    }

    fn statement(&mut self) -> Run<()> {
        let mut c = self.peek();
        while c == b':' {
            self.take();
            c = self.peek();
        }
        if c == 0 {
            if self.line + 1 >= self.lines.len() {
                return Err(Stop::End);
            }
            self.line += 1;
            self.at = self.lines[self.line].1;
            self.cost(self.costs.char * 4);
            return Ok(());
        }
        self.cost(self.costs.statement);
        if c < 0x80 {
            return self.assign();
        }
        self.take();
        match c {
            T_END | T_STOP => Err(Stop::End),
            T_REM => Ok(self.skip_line()),
            T_DATA => Ok(self.skip_data()),
            T_LET => self.assign(),
            T_POKE => self.poke(),
            T_FOR => self.for_loop(),
            T_NEXT => self.next(),
            T_GOTO => self.goto(),
            T_GO => {
                self.expect(T_TO)?;
                self.goto()
            }
            T_GOSUB => self.gosub(),
            T_RETURN => self.return_(),
            T_IF => self.if_(),
            T_ON => self.on(),
            T_READ => self.read(),
            T_RESTORE => {
                self.data = DATA_START;
                Ok(())
            }
            T_DIM => self.dim(),
            T_PRINT => self.print(),
            T_CLR => Ok(self.clear()),
            T_RUN => {
                let target = if self.peek().is_ascii_digit() { Some(self.line_number()) } else { None };
                self.clear();
                match target {
                    Some(number) => self.jump(number),
                    None => {
                        self.line = 0;
                        self.at = self.lines[0].1;
                        Ok(())
                    }
                }
            }
            T_SYS => {
                for &digit in SYS_NEXT_STATEMENT {
                    self.expect(digit)?;
                }
                Ok(())
            }
            _ => error("?SYNTAX ERROR"),
        }
    }

    fn clear(&mut self) {
        self.variables.clear();
        self.arrays.clear();
        self.stack.clear();
        self.data = DATA_START;
    }

    // Names and variables.

    fn name(&mut self) -> Run<Name> {
        let first = self.take();
        if !first.is_ascii_uppercase() {
            return error("?SYNTAX ERROR");
        }
        let mut second = 0;
        // Spaces inside a name are not skipped for here: a name ends at one.
        while self.mem[self.at].is_ascii_uppercase() || self.mem[self.at].is_ascii_digit() {
            if second == 0 {
                second = self.mem[self.at];
            }
            self.at += 1;
            self.cost(self.costs.char);
        }
        let kind = match self.mem[self.at] {
            c @ (b'%' | b'$') => {
                self.at += 1;
                self.cost(self.costs.char);
                c
            }
            _ => 0,
        };
        Ok(Name { first, second, kind })
    }

    fn blank(kind: u8) -> Value {
        if kind == b'$' {
            Value::Text(Vec::new())
        } else {
            Value::Number(0.0)
        }
    }

    /// The place of a plain variable, made if it is new.
    fn variable(&mut self, name: Name) -> usize {
        let found = self.variables.iter().position(|(n, _)| *n == name);
        let index = found.unwrap_or_else(|| {
            self.variables.push((name, Self::blank(name.kind)));
            self.variables.len() - 1
        });
        self.cost(self.costs.variable + self.costs.variable_each * index as u64);
        index
    }

    /// The place of an array's element, the index list read from the text: the
    /// array and the element in it. An array not yet made has eleven of each index.
    fn element(&mut self, name: Name) -> Run<(usize, usize)> {
        let mut indices = Vec::new();
        loop {
            let v = self.number()?;
            if !(0.0..32768.0).contains(&v) {
                return error("?ILLEGAL QUANTITY ERROR");
            }
            indices.push(v as usize);
            match self.take() {
                b',' => continue,
                b')' => break,
                _ => return error("?SYNTAX ERROR"),
            }
        }
        let array = match self.arrays.iter().position(|a| a.name == name) {
            Some(array) => array,
            None => {
                let sizes = vec![11; indices.len()];
                if indices.len() > 4 {
                    return error("?OUT OF MEMORY ERROR");
                }
                self.arrays.push(Array { name, values: vec![Self::blank(name.kind); sizes.iter().product()], sizes });
                self.arrays.len() - 1
            }
        };
        self.cost(self.costs.array_element);
        let a = &self.arrays[array];
        if a.sizes.len() != indices.len() || indices.iter().zip(&a.sizes).any(|(i, size)| i >= size) {
            return error("?BAD SUBSCRIPT ERROR");
        }
        let flat = indices.iter().zip(&a.sizes).fold(0, |flat, (i, size)| flat * size + i);
        Ok((array, flat))
    }

    fn dim(&mut self) -> Run<()> {
        loop {
            let name = self.name()?;
            self.expect(b'(')?;
            let mut sizes = Vec::new();
            loop {
                let v = self.number()?;
                if !(0.0..32767.0).contains(&v) {
                    return error("?ILLEGAL QUANTITY ERROR");
                }
                sizes.push(v as usize + 1);
                match self.take() {
                    b',' => continue,
                    b')' => break,
                    _ => return error("?SYNTAX ERROR"),
                }
            }
            if self.arrays.iter().any(|a| a.name == name) {
                return error("?REDIM'D ARRAY ERROR");
            }
            let count = sizes.iter().try_fold(1usize, |count, &size| count.checked_mul(size).filter(|&c| c <= 40_000));
            let Some(count) = count else {
                return error("?OUT OF MEMORY ERROR");
            };
            self.cost(self.costs.array_element + 12 * count as u64);
            self.arrays.push(Array { name, values: vec![Self::blank(name.kind); count], sizes });
            if self.peek() != b',' {
                return Ok(());
            }
            self.take();
        }
    }

    /// Where an assignment puts its value: a variable, an element, or the clock.
    fn target(&mut self) -> Run<Target> {
        let name = self.name()?;
        if name.first == b'T' && name.second == b'I' && name.kind == b'$' {
            return Ok(Target::Clock);
        }
        if self.mem[self.at] == b'(' {
            self.take();
            let (array, element) = self.element(name)?;
            Ok(Target::Element(array, element, name.kind))
        } else {
            Ok(Target::Variable(self.variable(name), name.kind))
        }
    }

    fn store(&mut self, target: Target, value: Value) -> Run<()> {
        self.cost(self.costs.assign);
        let kind = match target {
            Target::Clock => b'$',
            Target::Variable(_, kind) | Target::Element(_, _, kind) => kind,
        };
        let value = match (kind, value) {
            (b'$', Value::Text(text)) => Value::Text(text),
            (b'%', Value::Number(v)) => {
                if !(-32768.0..32768.0).contains(&v) {
                    return error("?ILLEGAL QUANTITY ERROR");
                }
                Value::Number(v.floor())
            }
            (0, Value::Number(v)) => Value::Number(v),
            _ => return error("?TYPE MISMATCH ERROR"),
        };
        match target {
            Target::Variable(index, _) => self.variables[index].1 = value,
            Target::Element(array, element, _) => self.arrays[array].values[element] = value,
            Target::Clock => {
                // TI$ = "hhmmss" sets the jiffy clock.
                let Value::Text(text) = value else { unreachable!() };
                if text.len() != 6 || !text.iter().all(u8::is_ascii_digit) {
                    return error("?ILLEGAL QUANTITY ERROR");
                }
                let d = |i: usize| (text[i] - b'0') as u64;
                let seconds = (d(0) * 10 + d(1)) * 3600 + (d(2) * 10 + d(3)) * 60 + d(4) * 10 + d(5);
                self.clock_from = self.cycles().wrapping_sub(seconds * 60 * self.jiffy_cycles);
            }
        }
        Ok(())
    }

    fn assign(&mut self) -> Run<()> {
        let target = self.target()?;
        self.expect(T_EQUAL)?;
        let value = self.expression()?;
        self.store(target, value)
    }

    /// Sixtieths of a second on the jiffy clock, which wraps at a day.
    fn jiffies(&self) -> u64 {
        (self.cycles().wrapping_sub(self.clock_from) / self.jiffy_cycles) % (24 * 3600 * 60)
    }

    // Expressions. Lowest first: OR, AND, NOT, comparison, sum, product, sign, value.

    fn expression(&mut self) -> Run<Value> {
        let mut left = self.and()?;
        while self.peek() == T_OR {
            self.take();
            let right = self.and()?;
            left = self.logic(left, right, |a, b| a | b)?;
        }
        Ok(left)
    }

    fn and(&mut self) -> Run<Value> {
        let mut left = self.not()?;
        while self.peek() == T_AND {
            self.take();
            let right = self.not()?;
            left = self.logic(left, right, |a, b| a & b)?;
        }
        Ok(left)
    }

    fn whole(v: &Value) -> Run<i16> {
        match v {
            Value::Number(v) if (-32768.0..32768.0).contains(v) => Ok(v.floor() as i16),
            Value::Number(_) => error("?ILLEGAL QUANTITY ERROR"),
            Value::Text(_) => error("?TYPE MISMATCH ERROR"),
        }
    }

    fn logic(&mut self, left: Value, right: Value, op: fn(i16, i16) -> i16) -> Run<Value> {
        self.cost(self.costs.logic);
        Ok(Value::Number(op(Self::whole(&left)?, Self::whole(&right)?) as f64))
    }

    fn not(&mut self) -> Run<Value> {
        if self.peek() == T_NOT {
            self.take();
            let v = self.not()?;
            self.cost(self.costs.logic);
            return Ok(Value::Number(!Self::whole(&v)? as f64));
        }
        self.comparison()
    }

    fn comparison(&mut self) -> Run<Value> {
        let mut left = self.sum()?;
        loop {
            // Any run of the three signs: <=, =<, <>, ><, >=, =>.
            let (mut less, mut equal, mut greater, mut any) = (false, false, false, false);
            loop {
                match self.peek() {
                    T_LESS => less = true,
                    T_EQUAL => equal = true,
                    T_GREATER => greater = true,
                    _ => break,
                }
                any = true;
                self.take();
            }
            if !any {
                return Ok(left);
            }
            let right = self.sum()?;
            self.cost(self.costs.compare);
            let order = match (&left, &right) {
                (Value::Number(a), Value::Number(b)) => a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal),
                (Value::Text(a), Value::Text(b)) => a.cmp(b),
                _ => return error("?TYPE MISMATCH ERROR"),
            };
            let holds = match order {
                std::cmp::Ordering::Less => less,
                std::cmp::Ordering::Equal => equal,
                std::cmp::Ordering::Greater => greater,
            };
            left = Value::Number(if holds { -1.0 } else { 0.0 });
        }
    }

    fn sum(&mut self) -> Run<Value> {
        let mut left = self.product()?;
        loop {
            let op = self.peek();
            if op != T_PLUS && op != T_MINUS {
                return Ok(left);
            }
            self.take();
            let right = self.product()?;
            self.cost(self.costs.add);
            left = match (left, right) {
                (Value::Number(a), Value::Number(b)) => Value::Number(Self::finite(if op == T_PLUS { a + b } else { a - b })?),
                (Value::Text(mut a), Value::Text(b)) if op == T_PLUS => {
                    if a.len() + b.len() > 255 {
                        return error("?STRING TOO LONG ERROR");
                    }
                    a.extend(b);
                    Value::Text(a)
                }
                _ => return error("?TYPE MISMATCH ERROR"),
            };
        }
    }

    /// The largest number of the machine's five-byte floats, about 1.7e38.
    fn finite(v: f64) -> Run<f64> {
        if v.abs() < 1.70141183e38 {
            Ok(v)
        } else {
            error("?OVERFLOW ERROR")
        }
    }

    fn product(&mut self) -> Run<Value> {
        let mut left = self.signed()?;
        loop {
            let op = self.peek();
            if op != T_TIMES && op != T_OVER {
                return Ok(left);
            }
            self.take();
            let right = self.signed()?;
            let (Value::Number(a), Value::Number(b)) = (left, right) else { return error("?TYPE MISMATCH ERROR") };
            left = if op == T_TIMES {
                self.cost(self.costs.multiply);
                Value::Number(Self::finite(a * b)?)
            } else {
                self.cost(self.costs.divide);
                if b == 0.0 {
                    return error("?DIVISION BY ZERO ERROR");
                }
                Value::Number(Self::finite(a / b)?)
            };
        }
    }

    fn signed(&mut self) -> Run<Value> {
        match self.peek() {
            T_MINUS => {
                self.take();
                match self.signed()? {
                    Value::Number(v) => Ok(Value::Number(-v)),
                    Value::Text(_) => error("?TYPE MISMATCH ERROR"),
                }
            }
            T_PLUS => {
                self.take();
                self.signed()
            }
            _ => self.power(),
        }
    }

    /// Powers, left to right, binding tighter than a sign before them: -2^2 is -4.
    fn power(&mut self) -> Run<Value> {
        let mut left = self.value()?;
        while self.peek() == T_POWER {
            self.take();
            let right = match self.peek() {
                T_MINUS | T_PLUS => self.signed()?,
                _ => self.value()?,
            };
            let (Value::Number(a), Value::Number(b)) = (left, right) else { return error("?TYPE MISMATCH ERROR") };
            self.cost(self.costs.power);
            left = Value::Number(Self::finite(match power(a, b) {
                Ok(v) => v,
                Err(what) => return error(what),
            })?);
        }
        Ok(left)
    }

    fn number(&mut self) -> Run<f64> {
        match self.expression()? {
            Value::Number(v) => Ok(v),
            Value::Text(_) => error("?TYPE MISMATCH ERROR"),
        }
    }

    fn bracketed(&mut self) -> Run<Value> {
        self.expect(b'(')?;
        let v = self.expression()?;
        self.expect(b')')?;
        Ok(v)
    }

    fn bracketed_number(&mut self) -> Run<f64> {
        match self.bracketed()? {
            Value::Number(v) => Ok(v),
            Value::Text(_) => error("?TYPE MISMATCH ERROR"),
        }
    }

    fn value(&mut self) -> Run<Value> {
        let c = self.peek();
        match c {
            b'0'..=b'9' | b'.' => {
                let (v, digits, length) = parse_number(&self.mem[self.at..]);
                self.at += length;
                self.cost(self.costs.char * length as u64 + self.costs.digit * digits as u64);
                Ok(Value::Number(Self::finite(v)?))
            }
            b'"' => {
                self.take();
                let start = self.at;
                while self.mem[self.at] != 0 && self.mem[self.at] != b'"' {
                    self.at += 1;
                }
                let text = self.mem[start..self.at].to_vec();
                self.cost(self.costs.char * text.len() as u64);
                if self.mem[self.at] == b'"' {
                    self.at += 1;
                }
                Ok(Value::Text(text))
            }
            b'(' => self.bracketed(),
            b'A'..=b'Z' => {
                let name = self.name()?;
                if name.first == b'T' && name.second == b'I' && name.kind != b'%' {
                    let jiffies = self.jiffies();
                    if name.kind == 0 {
                        return Ok(Value::Number(jiffies as f64));
                    }
                    let s = jiffies / 60;
                    return Ok(Value::Text(format!("{:02}{:02}{:02}", s / 3600, s / 60 % 60, s % 60).into_bytes()));
                }
                // ST, the status of the last input or output: there is none.
                if name.first == b'S' && name.second == b'T' && name.kind == 0 {
                    return Ok(Value::Number(0.0));
                }
                if self.mem[self.at] == b'(' {
                    self.take();
                    let (array, element) = self.element(name)?;
                    Ok(self.arrays[array].values[element].clone())
                } else {
                    let index = self.variable(name);
                    Ok(self.variables[index].1.clone())
                }
            }
            T_SGN | T_INT | T_ABS => {
                self.take();
                let v = self.bracketed_number()?;
                self.cost(self.costs.function);
                Ok(Value::Number(match c {
                    T_SGN => (v > 0.0) as i32 as f64 - (v < 0.0) as i32 as f64,
                    T_INT => v.floor(),
                    _ => v.abs(),
                }))
            }
            T_RND => {
                self.take();
                let x = self.bracketed_number()?;
                self.cost(self.costs.function + self.costs.multiply);
                // Below zero the argument is the seed, as on the machine. At zero the
                // machine reads its timers: here the next number like any other.
                if x < 0.0 {
                    self.random = RANDOM_SEED ^ (x.to_bits() as u32) ^ ((x.to_bits() >> 32) as u32);
                }
                self.random = self.random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                Ok(Value::Number((self.random >> 8) as f64 / 16_777_216.0))
            }
            T_FRE => {
                self.take();
                self.bracketed()?;
                self.cost(self.costs.function);
                // The bytes between the program and the top of BASIC's memory, as the
                // signed sixteen bits the ROM gives: negative above 32767. Variables are
                // not taken off it.
                let free = 0xA000 - (self.mem[45] as i32 | (self.mem[46] as i32) << 8);
                Ok(Value::Number(if free > 32767 { free - 65536 } else { free } as f64))
            }
            T_PEEK => {
                self.take();
                let address = self.bracketed_number()?;
                if !(0.0..65536.0).contains(&address) {
                    return error("?ILLEGAL QUANTITY ERROR");
                }
                self.cost(self.costs.peek);
                Ok(Value::Number(self.peek_memory(address as usize) as f64))
            }
            T_CHR => {
                self.take();
                let code = self.bracketed_number()?;
                if !(0.0..256.0).contains(&code) {
                    return error("?ILLEGAL QUANTITY ERROR");
                }
                self.cost(self.costs.function);
                Ok(Value::Text(vec![code as u8]))
            }
            _ => error("?SYNTAX ERROR"),
        }
    }

    // The machine.

    fn peek_memory(&self, address: usize) -> u8 {
        let jiffies = self.jiffies();
        // A raster line is 63 cycles on a PAL machine and 65 on an NTSC one.
        let line_cycles = if self.frame_cycles % 63 == 0 { 63 } else { 65 };
        let line = (self.cycles() % self.frame_cycles / line_cycles) as u16;
        match address {
            // The A register as SYS takes it: where HVSC puts the subtune's number.
            780 => self.subsong,
            0xA0 => (jiffies >> 16) as u8,
            0xA1 => (jiffies >> 8) as u8,
            0xA2 => jiffies as u8,
            // No key down, nothing in the keyboard buffer, no shift key, no joystick.
            197 | 203 => 64,
            198 | 653 => 0,
            0xDC00 | 0xDC01 => 0xFF,
            0xD012 => line as u8,
            0xD011 => self.mem[0xD011] & 0x7F | ((line >> 8) as u8) << 7,
            // The chip gives nothing back here: its write-only registers read as 0, and
            // so do voice 3's oscillator and envelope, which would need a chip to follow.
            0xD400..=0xD7FF => 0,
            _ => self.mem[address],
        }
    }

    fn poke(&mut self) -> Run<()> {
        let address = self.number()?;
        self.expect(b',')?;
        let value = self.number()?;
        if !(0.0..65536.0).contains(&address) || !(0.0..256.0).contains(&value) {
            return error("?ILLEGAL QUANTITY ERROR");
        }
        self.cost(self.costs.poke);
        let (address, value) = (address as usize, value as u8);
        match address {
            0xD400..=0xD7FF => {
                let register = (address & 0x1F) as u8;
                if register <= 0x18 {
                    self.writes.push(RegWrite { cycle: self.cycles(), addr: register, val: value });
                }
            }
            // The interrupt's vector and the timers behind it: from here on the program
            // needs the machine itself.
            0x0314 | 0x0315 | 0xDC04..=0xDC0F => return error("a POKE that changes the machine's interrupt"),
            _ => self.mem[address] = value,
        }
        Ok(())
    }

    // Flow.

    fn line_number(&mut self) -> u16 {
        self.peek();
        let mut number = 0u32;
        while self.mem[self.at].is_ascii_digit() {
            number = (number * 10 + (self.mem[self.at] - b'0') as u32).min(65535);
            self.at += 1;
            self.cost(self.costs.char);
        }
        number as u16
    }

    fn jump(&mut self, number: u16) -> Run<()> {
        // The ROM looks from the program's start, or from the next line when the
        // target's high byte is above this line's.
        let here = self.lines[self.line].0;
        let from = if number >> 8 > here >> 8 { self.line + 1 } else { 0 };
        match self.lines[from.min(self.lines.len())..].iter().position(|&(n, _)| n >= number) {
            Some(passed) if self.lines[from + passed].0 == number => {
                self.cost(self.costs.goto + self.costs.line_searched * passed as u64);
                self.line = from + passed;
                self.at = self.lines[self.line].1;
                Ok(())
            }
            _ => error("?UNDEF'D STATEMENT ERROR"),
        }
    }

    fn goto(&mut self) -> Run<()> {
        let number = self.line_number();
        self.jump(number)
    }

    fn gosub(&mut self) -> Run<()> {
        let number = self.line_number();
        if self.stack.len() >= 64 {
            return error("?OUT OF MEMORY ERROR");
        }
        self.cost(self.costs.gosub);
        self.stack.push(Frame::Gosub { line: self.line, at: self.at });
        self.jump(number)
    }

    fn return_(&mut self) -> Run<()> {
        self.cost(self.costs.return_to);
        while let Some(frame) = self.stack.pop() {
            if let Frame::Gosub { line, at } = frame {
                self.line = line;
                self.at = at;
                return Ok(());
            }
        }
        error("?RETURN WITHOUT GOSUB ERROR")
    }

    fn if_(&mut self) -> Run<()> {
        let holds = match self.expression()? {
            Value::Number(v) => v != 0.0,
            Value::Text(text) => !text.is_empty(),
        };
        self.cost(self.costs.if_test);
        let word = self.take();
        if word != T_THEN && word != T_GOTO {
            return error("?SYNTAX ERROR");
        }
        if !holds {
            self.skip_line();
            return Ok(());
        }
        if word == T_GOTO || self.peek().is_ascii_digit() {
            return self.goto();
        }
        Ok(())
    }

    fn on(&mut self) -> Run<()> {
        let choice = self.number()?;
        if !(0.0..256.0).contains(&choice) {
            return error("?ILLEGAL QUANTITY ERROR");
        }
        let word = self.take();
        if word != T_GOTO && word != T_GOSUB {
            return error("?SYNTAX ERROR");
        }
        let mut chosen = None;
        let mut index = 1;
        loop {
            let number = self.line_number();
            if index == choice as u32 {
                chosen = Some(number);
            }
            index += 1;
            if self.peek() != b',' {
                break;
            }
            self.take();
        }
        match chosen {
            None => Ok(()),
            Some(number) if word == T_GOTO => self.jump(number),
            Some(number) => {
                self.cost(self.costs.gosub);
                self.stack.push(Frame::Gosub { line: self.line, at: self.at });
                self.jump(number)
            }
        }
    }

    fn for_loop(&mut self) -> Run<()> {
        let name = self.name()?;
        if name.kind != 0 {
            return error("?SYNTAX ERROR");
        }
        let variable = self.variable(name);
        self.expect(T_EQUAL)?;
        let start = self.number()?;
        self.variables[variable].1 = Value::Number(start);
        self.expect(T_TO)?;
        let limit = self.number()?;
        let step = if self.peek() == T_STEP {
            self.take();
            self.number()?
        } else {
            1.0
        };
        self.cost(self.costs.for_loop);
        // A loop on the same variable already open is closed, with all inside it. As
        // the ROM does, only the loops opened since the last GOSUB are looked at: one
        // left open by the caller stays, and so does the way back.
        let since_gosub = self.stack.iter().rposition(|f| matches!(f, Frame::Gosub { .. })).map_or(0, |gosub| gosub + 1);
        if let Some(open) = self.stack[since_gosub..].iter().position(|f| matches!(f, Frame::For { variable: v, .. } if *v == variable)) {
            self.stack.truncate(since_gosub + open);
        }
        if self.stack.len() >= 64 {
            return error("?OUT OF MEMORY ERROR");
        }
        self.stack.push(Frame::For { variable, limit, step, line: self.line, at: self.at });
        Ok(())
    }

    fn next(&mut self) -> Run<()> {
        loop {
            let named = if self.peek().is_ascii_uppercase() {
                let name = self.name()?;
                Some(self.variable(name))
            } else {
                None
            };
            // The loop meant: the innermost, or the named one with all inside it closed.
            // A GOSUB in between hides the loops before it.
            let found = loop {
                match self.stack.last() {
                    Some(Frame::For { variable, .. }) if named.map_or(true, |n| n == *variable) => break true,
                    Some(Frame::For { .. }) => {
                        self.stack.pop();
                    }
                    _ => break false,
                }
            };
            if !found {
                return error("?NEXT WITHOUT FOR ERROR");
            }
            let Some(&Frame::For { variable, limit, step, line, at }) = self.stack.last() else { unreachable!() };
            self.cost(self.costs.next);
            let Value::Number(now) = self.variables[variable].1 else { unreachable!() };
            let value = now + step;
            self.variables[variable].1 = Value::Number(value);
            let sign = |v: f64| (v > 0.0) as i32 - (v < 0.0) as i32;
            if sign(value - limit) != sign(step) {
                self.line = line;
                self.at = at;
                return Ok(());
            }
            self.stack.pop();
            if self.peek() != b',' {
                return Ok(());
            }
            self.take();
        }
    }

    // DATA.

    /// The next item of the program's DATA as its bytes, and whether it was in quotes.
    fn data_item(&mut self) -> Run<(Vec<u8>, bool)> {
        let (mut line, mut at, inside) = self.data;
        if inside && self.mem[at] == b',' {
            self.data = (line, at + 1, true);
            return self.data_text();
        }
        // The pointer stands on what ended a statement: a colon or a line's end. As the
        // ROM does, the search goes statement by statement and takes one only if DATA
        // is its first word; a remark is skipped like any other, up to its first colon.
        loop {
            if self.mem[at] == 0 {
                line += 1;
                if line >= self.lines.len() as isize {
                    return error("?OUT OF DATA ERROR");
                }
                at = self.lines[line as usize].1;
            } else {
                at += 1;
            }
            while self.mem[at] == b' ' {
                at += 1;
            }
            if self.mem[at] == T_DATA {
                at += 1;
                break;
            }
            let mut quoted = false;
            while self.mem[at] != 0 && (quoted || self.mem[at] != b':') {
                quoted ^= self.mem[at] == b'"';
                at += 1;
                self.cost(self.costs.skipped);
            }
        }
        self.data = (line, at, true);
        self.data_text()
    }

    /// The item at the DATA pointer; the pointer is left on what ends it.
    fn data_text(&mut self) -> Run<(Vec<u8>, bool)> {
        let (line, mut at, _) = self.data;
        while self.mem[at] == b' ' {
            at += 1;
        }
        let mut text = Vec::new();
        let quoted = self.mem[at] == b'"';
        if quoted {
            at += 1;
            while self.mem[at] != 0 && self.mem[at] != b'"' {
                text.push(self.mem[at]);
                at += 1;
            }
            if self.mem[at] == b'"' {
                at += 1;
            }
            while self.mem[at] != 0 && self.mem[at] != b',' && self.mem[at] != b':' {
                at += 1;
            }
        } else {
            while self.mem[at] != 0 && self.mem[at] != b',' && self.mem[at] != b':' {
                text.push(self.mem[at]);
                at += 1;
            }
        }
        self.cost(self.costs.char * (text.len() as u64 + 1));
        // On a comma the next item follows; on anything else the statement is over.
        self.data = (line, at, self.mem[at] == b',');
        Ok((text, quoted))
    }

    fn read(&mut self) -> Run<()> {
        loop {
            let target = self.target()?;
            self.cost(self.costs.read);
            let (text, quoted) = self.data_item()?;
            let text_wanted = matches!(target, Target::Clock | Target::Variable(_, b'$') | Target::Element(_, _, b'$'));
            let value = if text_wanted {
                Value::Text(text)
            } else {
                if quoted {
                    return error("?SYNTAX ERROR");
                }
                let spaceless: Vec<u8> = text.iter().copied().filter(|&c| c != b' ').chain([0]).collect();
                let (negative, digits) = match spaceless[0] {
                    b'-' | T_MINUS => (true, &spaceless[1..]),
                    b'+' | T_PLUS => (false, &spaceless[1..]),
                    _ => (false, &spaceless[..]),
                };
                let (v, count, length) = parse_number(digits);
                if digits[length] != 0 {
                    return error("?SYNTAX ERROR");
                }
                self.cost(self.costs.digit * count as u64);
                Value::Number(if negative { -v } else { v })
            };
            self.store(target, value)?;
            if self.peek() != b',' {
                return Ok(());
            }
            self.take();
        }
    }

    // PRINT: nothing is shown, but the time it takes passes, and that depends on
    // where the cursor is.

    fn print(&mut self) -> Run<()> {
        self.cost(self.costs.print);
        let mut newline = true;
        loop {
            match self.peek() {
                0 | b':' => break,
                b';' => {
                    self.take();
                    newline = false;
                }
                b',' => {
                    self.take();
                    let to = (self.column / 10 + 1) * 10;
                    self.put_blank(to - self.column);
                    newline = false;
                }
                c @ (T_TAB | T_SPC) => {
                    self.take();
                    let n = self.number()?;
                    self.expect(b')')?;
                    if !(0.0..256.0).contains(&n) {
                        return error("?ILLEGAL QUANTITY ERROR");
                    }
                    let n = n as u32;
                    self.put_blank(if c == T_SPC { n } else { n.saturating_sub(self.column) });
                    newline = false;
                }
                _ => {
                    match self.expression()? {
                        Value::Text(text) => {
                            for c in text {
                                self.put(c);
                            }
                        }
                        Value::Number(v) => {
                            self.cost(self.costs.print_number);
                            // A sign or a space before, a space after.
                            self.put_blank(number_width(v) + 2);
                        }
                    }
                    newline = true;
                }
            }
        }
        if newline {
            self.put(13);
        }
        Ok(())
    }

    fn put_blank(&mut self, count: u32) {
        for _ in 0..count.min(255) {
            self.put(b' ');
        }
    }

    /// One character to the screen, as far as the cursor and the time go.
    fn put(&mut self, c: u8) {
        self.cost(self.costs.print_char);
        match c {
            13 | 141 => {
                self.column = 0;
                self.row += 1;
            }
            147 => {
                self.cost(self.costs.clear_screen);
                (self.column, self.row) = (0, 0);
            }
            19 => (self.column, self.row) = (0, 0),
            17 => self.row += 1,
            145 => self.row = self.row.saturating_sub(1),
            157 => self.column = self.column.saturating_sub(1),
            // Colours, reverse, and the other codes that put nothing on the screen.
            0..=28 | 30 | 31 | 128..=159 => {}
            _ => {
                self.column += 1;
                if self.column >= 40 {
                    self.column = 0;
                    self.row += 1;
                }
            }
        }
        if self.row >= 25 {
            self.row = 24;
            self.cost(self.costs.scroll);
        }
    }
}

enum Target {
    Variable(usize, u8),
    Element(usize, usize, u8),
    Clock,
}

/// a to the power b by BASIC's rules. A whole b is multiplied out; any other goes by
/// the exponential of b times the logarithm, both computed here from additions and
/// multiplications alone so that every target gives the same bits. Not the ROM's own
/// arithmetic: its powers are a few units off in the ninth digit (its 2^3 is not 8),
/// which a program that takes INT of one can show. Not examined on any tune.
fn power(a: f64, b: f64) -> Result<f64, &'static str> {
    if b == 0.0 {
        return Ok(1.0);
    }
    if a == 0.0 {
        return if b > 0.0 { Ok(0.0) } else { Err("?DIVISION BY ZERO ERROR") };
    }
    let whole = b == b.floor();
    if a < 0.0 && !whole {
        return Err("?ILLEGAL QUANTITY ERROR");
    }
    if whole && b.abs() <= 1024.0 {
        let (mut result, mut square, mut n) = (1.0f64, a, b.abs() as u32);
        while n > 0 {
            if n & 1 == 1 {
                result *= square;
            }
            square *= square;
            n >>= 1;
        }
        return Ok(if b < 0.0 { 1.0 / result } else { result });
    }
    let v = exponential(b * logarithm(a.abs()));
    Ok(if a < 0.0 && (b / 2.0) != (b / 2.0).floor() { -v } else { v })
}

const LN_2: f64 = 0.693_147_180_559_945_3;

/// The natural logarithm of a positive finite number.
fn logarithm(x: f64) -> f64 {
    // x = m * 2^e with m from 1 up to 2, then m brought to within a square root of 2 of 1.
    let bits = x.to_bits();
    let mut e = ((bits >> 52) & 0x7FF) as i32 - 1023;
    let mut m = f64::from_bits(bits & 0x000F_FFFF_FFFF_FFFF | 0x3FF0_0000_0000_0000);
    if e == -1023 {
        // Too small for the form above: nothing BASIC can hold.
        return -700.0;
    }
    if m > 1.414_213_562_373_095_1 {
        m /= 2.0;
        e += 1;
    }
    // ln m = 2 (s + s^3/3 + s^5/5 ...), s = (m - 1) / (m + 1), |s| under 0.172.
    let s = (m - 1.0) / (m + 1.0);
    let s2 = s * s;
    let (mut sum, mut term) = (0.0, s);
    let mut k = 1.0;
    while k < 40.0 {
        sum += term / k;
        term *= s2;
        k += 2.0;
    }
    2.0 * sum + e as f64 * LN_2
}

/// e to the x.
fn exponential(x: f64) -> f64 {
    if x > 709.0 {
        return f64::INFINITY;
    }
    if x < -700.0 {
        return 0.0;
    }
    // x = k ln 2 + r with |r| at most half of ln 2.
    let k = (x / LN_2 + 0.5).floor();
    let r = x - k * LN_2;
    let (mut sum, mut term) = (1.0, 1.0);
    let mut n = 1.0;
    while n < 24.0 {
        term *= r / n;
        sum += term;
        n += 1.0;
    }
    sum * f64::from_bits(((k as i64 + 1023) as u64) << 52)
}

/// The digits a number takes on the screen, without its sign and the space after it.
fn number_width(v: f64) -> u32 {
    let v = v.abs();
    if v == v.floor() && v < 1e9 {
        let mut n = v as u64;
        let mut digits = 1;
        while n >= 10 {
            n /= 10;
            digits += 1;
        }
        digits
    } else if (0.01..1e9).contains(&v) {
        // Nine digits and a point, less the zeros it ends in: taken as full.
        10
    } else {
        // With an exponent.
        14
    }
}

/// A number at the start of [text] as BASIC reads one: digits, a point, an exponent,
/// spaces skipped. The value, how many digits it had, and how many bytes were read.
fn parse_number(text: &[u8]) -> (f64, usize, usize) {
    let (mut mantissa, mut digits, mut scale, mut at) = (0u64, 0usize, 0i32, 0usize);
    let mut point = false;
    let mut seen = 0usize;
    while at < text.len() {
        match text[at] {
            b' ' => {
                at += 1;
                continue;
            }
            c @ b'0'..=b'9' => {
                digits += 1;
                // Past what the mantissa holds the digits only move the point.
                if mantissa < 1_000_000_000_000_000 {
                    mantissa = mantissa * 10 + (c - b'0') as u64;
                    scale -= point as i32;
                } else {
                    scale += !point as i32;
                }
            }
            b'.' if !point => point = true,
            _ => break,
        }
        at += 1;
        seen = at;
    }
    let mut end = seen;
    if at < text.len() && text[at] == b'E' && digits > 0 {
        let mut e = at + 1;
        let mut negative = false;
        if e < text.len() && matches!(text[e], T_MINUS | T_PLUS | b'-' | b'+') {
            negative = matches!(text[e], T_MINUS | b'-');
            e += 1;
        }
        let mut exponent = 0i32;
        while e < text.len() && (text[e].is_ascii_digit() || text[e] == b' ') {
            if text[e] != b' ' {
                exponent = (exponent * 10 + (text[e] - b'0') as i32).min(1000);
            }
            e += 1;
        }
        scale += if negative { -exponent } else { exponent };
        end = e;
    }
    let mut v = mantissa as f64;
    // Exact powers of ten up to 1e22: one multiply or divide each, no library.
    while scale > 0 && v != 0.0 && v.is_finite() {
        let step = scale.min(22);
        v *= POWERS_OF_TEN[step as usize];
        scale -= step;
    }
    while scale < 0 && v != 0.0 {
        let step = (-scale).min(22);
        v /= POWERS_OF_TEN[step as usize];
        scale += step;
    }
    (v, digits, end)
}

const POWERS_OF_TEN: [f64; 23] = [1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16, 1e17, 1e18, 1e19, 1e20, 1e21, 1e22];

/// A program's text as the bytes a machine holds for it at 0x0801: for tests and tools.
/// Upper case, one line to a line, each starting with its number.
pub fn tokenize(source: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut address = PROGRAM_START;
    for line in source.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let digits = line.bytes().take_while(u8::is_ascii_digit).count();
        let number: u16 = line[..digits].parse().expect("a line starts with its number");
        let text = line[digits..].trim_start().as_bytes();
        let mut body = Vec::new();
        let (mut at, mut quoted, mut raw, mut data) = (0, false, false, false);
        while at < text.len() {
            let c = text[at];
            if c == b'"' {
                quoted = !quoted;
            }
            if data && !quoted && c == b':' {
                data = false;
            }
            let keyword = if quoted || raw || data { None } else { KEYWORDS.iter().position(|k| text[at..].starts_with(k.as_bytes())) };
            match keyword {
                Some(k) => {
                    body.push(0x80 + k as u8);
                    at += KEYWORDS[k].len();
                    raw = 0x80 + k as u8 == T_REM;
                    data = 0x80 + k as u8 == T_DATA;
                }
                None => {
                    body.push(c);
                    at += 1;
                }
            }
        }
        address += body.len() + 5;
        out.extend([address as u8, (address >> 8) as u8, number as u8, (number >> 8) as u8]);
        out.extend(body);
        out.push(0);
    }
    out.extend([0, 0]);
    out
}
