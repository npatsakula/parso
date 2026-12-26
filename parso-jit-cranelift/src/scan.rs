//! A lexer's IR compiled: one function of all its modes, which lexes an
//! input whole, the stack of modes and the tokens written where it is
//! told, and is run again from where it stopped when a buffer is full.
//!
//! A state is a block. A token's first byte jumps by a table of the
//! mode, a byte of whitespace and a token's start asked at once, and
//! each kind's code ends in its own such jump, so what follows a comma
//! is predicted apart from what follows a name. A state's way is in
//! line: a string's body and a number's digits by words of eight bytes,
//! the lowest mark exact, a run of one byte of whitespace the same. A
//! row with few bytes that lead off its most common state is a chain of
//! compares, the bytes its way has passed asked nothing. A kind's place
//! in the grammar, whether it is ignored and what it does to the modes
//! are known as it is compiled.

use crate::{Memory, define, module};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{AbiParam, Block, BlockArg, InstBuilder, JumpTableData, MemFlagsData, Value, types};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_module::{Linkage, Module};
use parso_core::ir::{Automaton, CompiledScan, LexIr, Tables, Way};
use parso_core::ir_walk::{Backend as _, Declined, Interp};
use parso_core::modes::{ModedLexError, Transition};
use std::collections::HashMap;
use std::sync::Arc;

// The code writes a span where Rust reads one.
const _: () = assert!(std::mem::size_of::<(u32, u32)>() == 8 && std::mem::offset_of!((u32, u32), 0) == 0 && std::mem::offset_of!((u32, u32), 1) == 4);

/// What the code is handed and hands back. It reads `bytes` below
/// `len`, writes `kinds` and `spans` below `room` tokens and `stack`
/// below `stack_room` modes, and leaves where it stopped: `pos`, the
/// byte the next token is looked for at, `count`, the tokens written,
/// `sp`, the modes on the stack, the base among them, and `ign_end`,
/// where the last ignored token ended.
#[repr(C)]
struct Frame {
    bytes: *const u8,
    len: usize,
    kinds: *mut u32,
    spans: *mut (u32, u32),
    room: usize,
    stack: *mut u32,
    stack_room: usize,
    pos: usize,
    count: usize,
    sp: usize,
    ign_end: usize,
}

const _: () = assert!(std::mem::offset_of!(Frame, pos) == 56 && std::mem::offset_of!(Frame, ign_end) == 80 && std::mem::size_of::<usize>() == 8);

/// `(frame, the code's tables)` to how it stopped.
type Code = unsafe extern "C" fn(*mut Frame, *const u64) -> i64;

const DONE: i64 = 0;
const FULL: i64 = 1;
const STACK_FULL: i64 = 2;
/// No token at `pos`, in the mode on top of the stack.
const REFUSED: i64 = 3;
/// The stack of modes held what is no mode: not met of an IR that holds.
const BROKEN: i64 = 4;
/// The token at `pos` leaves a mode at the base.
const POPPED: i64 = 5;

const LO: u64 = 0x0101_0101_0101_0101;
const HI: u64 = 0x8080_8080_8080_8080;

/// A row with at most this many runs of bytes off its most common
/// state is a chain of compares; with more it jumps by a table.
const CHAIN: usize = 4;
/// A lexer of at most this many kinds has a jump by its mode's table at
/// the end of each kind's code; one of more has one for a mode.
const THREADED: usize = 48;
/// A mode's whitespace of at most this many bytes has a block a byte.
const SPACES: usize = 8;
/// Constants of 64 bits kept in registers; the rest are loaded.
const HELD: usize = 10;
const STATES: usize = 1 << 15;

const CANARY: u32 = 0xC0DE_CAFE;
const CANARIES: usize = 8;

pub(crate) fn scan(ir: &LexIr, ignored: &[bool], checked: bool) -> Result<Arc<dyn CompiledScan>, Declined> {
    if !cfg!(all(target_arch = "aarch64", target_os = "macos")) {
        return Err(Declined("the Cranelift back end compiles for aarch64 macOS".to_string()));
    }
    ir.verify().map_err(|why| Declined(format!("the IR does not hold: {why}")))?;
    if ignored.len() != ir.kinds() {
        return Err(Declined("the ignored kinds are not the lexer's".to_string()));
    }
    let mut states = 0;
    for m in 0..ir.modes() {
        let mode = ir.mode(m);
        if mode.gap().is_some() {
            return Err(Declined(format!("mode {m}'s whitespace is an automaton, which is not compiled")));
        }
        let Tables::Merged(a) = mode.tables() else {
            return Err(Declined(format!("mode {m} is past the cap of merged states, which is not compiled")));
        };
        if a.accepts(a.start()).is_some() {
            return Err(Declined(format!("mode {m} has a token of no bytes")));
        }
        states += a.states();
    }
    if states > STATES {
        return Err(Declined(format!("{states} states are more than are compiled")));
    }
    let (memory, code, tables) = compile(ir, ignored, checked).map_err(Declined)?;
    let interpreter = Interp.scan(ir, ignored)?;
    Ok(Arc::new(Compiled { code, tables, _memory: memory, ir: ir.clone(), interpreter, checked }))
}

struct Compiled {
    code: Code,
    /// What the code reads beside the input: sets of bytes and words.
    tables: Box<[u64]>,
    _memory: Memory,
    /// What says why an input is refused, from where the code stopped.
    ir: LexIr,
    /// For an input the code does not take, and in the checked mode.
    interpreter: Arc<dyn CompiledScan>,
    checked: bool,
}

impl CompiledScan for Compiled {
    fn scan(&self, input: &str, kinds: &mut Vec<u32>, spans: &mut Vec<(u32, u32)>) -> Result<(usize, bool), ModedLexError> {
        // A span is of 32 bits.
        if input.len() > u32::MAX as usize {
            return self.interpreter.scan(input, kinds, spans);
        }
        let (kinds_from, spans_from) = (kinds.len(), spans.len());
        let guard = if self.checked { CANARIES } else { 0 };
        // The checked mode begins with little room, so the code is
        // stopped and run again.
        let mut stack: Vec<u32> = vec![0; if self.checked { 1 } else { 16 }];
        let mut room = if self.checked { 2 } else { (input.len() / 8 + 1).max(kinds.capacity() - kinds_from).min(input.len() + 1) };
        let mut frame =
            Frame { bytes: input.as_ptr(), len: input.len(), kinds: std::ptr::null_mut(), spans: std::ptr::null_mut(), room: 0, stack: std::ptr::null_mut(), stack_room: 0, pos: 0, count: 0, sp: 1, ign_end: 0 };
        let stopped = loop {
            let stack_room = stack.len();
            stack.resize(stack_room + guard, CANARY);
            kinds.reserve(room + guard);
            spans.reserve(room + guard);
            for at in room - frame.count..room - frame.count + guard {
                kinds.spare_capacity_mut()[at].write(CANARY);
                spans.spare_capacity_mut()[at].write((CANARY, CANARY));
            }
            frame.kinds = kinds.spare_capacity_mut().as_mut_ptr().cast::<u32>().wrapping_sub(frame.count);
            frame.spans = spans.spare_capacity_mut().as_mut_ptr().cast::<(u32, u32)>().wrapping_sub(frame.count);
            (frame.room, frame.stack, frame.stack_room) = (room, stack.as_mut_ptr(), stack_room);
            let written = frame.count;
            // SAFETY: the code was compiled for this signature and is
            // alive, `self` holding its memory, and `tables` is what it
            // was compiled with. `bytes` is read below `len`, a compare
            // before each load (`top`, `state`, `way`, `space`, `spaces`).
            // `kinds` and `spans` are the vectors' from `kinds_from` and
            // `spans_from`, their lengths being those and `count` more,
            // set below after the last call; each has `room` tokens
            // reserved, and a token is written below `room`, by a
            // compare before the stores (`token`). `stack` has
            // `stack_room` modes, all written, and is written and read
            // below that (`token`, and `resume` in `compile`). The frame
            // is this one's.
            let code = unsafe { (self.code)(&mut frame, self.tables.as_ptr()) };
            assert!(frame.count >= written && frame.count <= room && frame.sp >= 1 && frame.sp <= stack_room && frame.pos <= input.len());
            if guard != 0 {
                // SAFETY: the words past the rooms were written above,
                // through `spare_capacity_mut`, and are inside what was
                // reserved.
                let (kinds_end, spans_end) = unsafe {
                    (
                        std::slice::from_raw_parts(frame.kinds.add(room), guard),
                        std::slice::from_raw_parts(frame.spans.add(room), guard),
                    )
                };
                assert!(kinds_end.iter().all(|word| *word == CANARY), "the compiled scan wrote past its kinds");
                assert!(spans_end.iter().all(|span| *span == (CANARY, CANARY)), "the compiled scan wrote past its spans");
                assert!(stack[stack_room..].iter().all(|word| *word == CANARY), "the compiled scan wrote past its stack");
            }
            stack.truncate(stack_room);
            // SAFETY: the code wrote the tokens from `written` to
            // `count`, each whole, both below `room`, which is reserved.
            unsafe {
                kinds.set_len(kinds_from + frame.count);
                spans.set_len(spans_from + frame.count);
            }
            match code {
                // A token takes a byte at least.
                FULL => room = frame.count + if self.checked { 3 } else { (frame.count + 64).min(input.len() - frame.pos) },
                STACK_FULL => stack.resize(stack_room * 2, 0),
                stopped => break stopped,
            }
        };
        let answer = match stopped {
            DONE => {
                let last = spans[spans_from..].last().map_or(0, |span| span.1 as usize);
                Ok((frame.sp - 1, frame.ign_end > last))
            }
            // Why is said from where it stopped, cold: no token of the
            // mode on top starts there, or the one that does leaves the
            // base.
            REFUSED => Err(ModedLexError::Stuck(self.ir.refusal(stack[frame.sp - 1] as usize, input.as_bytes(), frame.pos))),
            POPPED => Err(ModedLexError::PopAtBase { offset: frame.pos }),
            // The interpreter says it in its own way.
            _ => {
                kinds.truncate(kinds_from);
                spans.truncate(spans_from);
                return self.interpreter.scan(input, kinds, spans);
            }
        };
        if self.checked {
            let (mut their_kinds, mut their_spans) = (Vec::new(), Vec::new());
            let want = self.interpreter.scan(input, &mut their_kinds, &mut their_spans);
            assert_eq!(answer, want, "the compiled scan and the interpreter answer apart");
            assert!(answer.is_err() || (kinds[kinds_from..] == their_kinds && spans[spans_from..] == their_spans), "the compiled scan and the interpreter write apart");
        }
        answer
    }
}

/// The code's tables as they are gathered: words and sets of bytes.
#[derive(Default)]
struct Pool {
    words: Vec<u64>,
    consts: HashMap<u64, i32>,
    sets: HashMap<Vec<bool>, i32>,
}

impl Pool {
    /// Where a word is, in bytes.
    fn word(&mut self, word: u64) -> i32 {
        *self.consts.entry(word).or_insert_with(|| {
            self.words.push(word);
            (self.words.len() as i32 - 1) * 8
        })
    }

    /// Where a set's table of 256 bytes is.
    fn set(&mut self, set: &[bool; 256]) -> i32 {
        *self.sets.entry(set.to_vec()).or_insert_with(|| {
            let at = self.words.len() as i32 * 8;
            self.words.extend(set.chunks(8).map(|bytes| bytes.iter().rev().fold(0u64, |word, is| word << 8 | *is as u64)));
            at
        })
    }
}

/// Where a byte leads: a block, shown the byte or not.
#[derive(Clone, Copy, PartialEq, Eq)]
struct To {
    block: Block,
    shown: bool,
}

struct ModeBlocks {
    /// The next token looked for at `i`.
    top: Block,
    /// The same with the byte at `i` read.
    disp: Block,
    /// A state, `i` past the byte that led to it.
    enter: Vec<Block>,
    /// A kind's token ending at `i`; and one byte before it, shown the
    /// byte there, which is read already.
    tok: Vec<Block>,
    tokc: Vec<Block>,
    /// A byte of whitespace, `i` past it.
    ws: Vec<Option<Block>>,
    /// No state follows: the last that accepted, or none.
    dead: Block,
}

struct Gen<'a, 'f> {
    b: FunctionBuilder<'f>,
    ir: &'a LexIr,
    ignored: &'a [bool],
    threaded: bool,
    pool: Pool,
    held: HashMap<u64, Value>,
    flags: MemFlagsData,
    tables: Value,
    bytes: Value,
    len: Value,
    kinds: Value,
    spans: Value,
    room: Value,
    stack: Value,
    stack_room: Value,
    i: Variable,
    start: Variable,
    count: Variable,
    sp: Variable,
    best_kind: Variable,
    best_end: Variable,
    ign_end: Variable,
    done: Block,
    full: Block,
    stack_full: Block,
    refused: Block,
    popped: Block,
    broken: Block,
    /// The mode on top of the stack gone to.
    resume: Block,
    modes: Vec<ModeBlocks>,
}

fn automaton(ir: &LexIr, m: usize) -> &Automaton {
    match ir.mode(m).tables() {
        Tables::Merged(a) => a,
        Tables::Apart(_) => unreachable!("declined before"),
    }
}

/// How a way is passed in code.
enum Skip {
    /// To the end of the input.
    All,
    /// By words, to the first of these bytes, or the first past ASCII
    /// where `high` is not.
    Needles { needles: Vec<u8>, high: bool },
    /// By words, to the first byte outside `lo..=hi`, which is ASCII.
    Range { lo: u8, hi: u8 },
    /// A byte at a time, by the set's table.
    Table([bool; 256]),
}

/// A set that is ASCII but a few bytes is passed as a string's body is,
/// by its needles.
const NEEDLES: usize = 6;

fn skip_of(way: Way) -> Skip {
    match way {
        Way::Needles { n: 0, high: true, .. } => Skip::All,
        Way::Needles { needles, n, high } => Skip::Needles { needles: needles[..n as usize].to_vec(), high },
        Way::Range { lo, hi } if hi < 0x80 => Skip::Range { lo, hi },
        Way::Range { lo, hi } => Skip::Table(std::array::from_fn(|byte| (lo as usize..=hi as usize).contains(&byte))),
        Way::Loop(set) => {
            let needles: Vec<u8> = (0..0x80).filter(|byte| !set.contains(*byte)).collect();
            let high = (0x80..=0xFFu8).filter(|byte| set.contains(*byte)).count();
            match needles.len() <= NEEDLES && (high == 0 || high == 0x80) {
                true => Skip::Needles { needles, high: high != 0 },
                false => Skip::Table(std::array::from_fn(|byte| set.contains(byte as u8))),
            }
        }
    }
}

/// The words a way reads.
fn words_of(way: Way) -> Vec<u64> {
    match skip_of(way) {
        Skip::Needles { needles, .. } => std::iter::once(LO).chain(needles.iter().map(|needle| *needle as u64 * LO)).collect(),
        Skip::Range { lo, hi } => vec![lo as u64 * LO, (0x7F - hi) as u64 * LO],
        Skip::All | Skip::Table(_) => Vec::new(),
    }
}

impl<'a> Gen<'a, '_> {
    fn byte(&mut self, at: Value) -> Value {
        let addr = self.b.ins().iadd(self.bytes, at);
        self.b.ins().uload8(types::I64, self.flags, addr, 0)
    }

    fn word(&mut self, at: Value) -> Value {
        let addr = self.b.ins().iadd(self.bytes, at);
        self.b.ins().load(types::I64, self.flags, addr, 0)
    }

    fn konst(&mut self, word: u64) -> Value {
        match self.held.get(&word) {
            Some(held) => *held,
            None => {
                let at = self.pool.word(word);
                self.b.ins().load(types::I64, self.flags, self.tables, at)
            }
        }
    }

    fn args(to: To, c: Value) -> Vec<BlockArg> {
        if to.shown { vec![BlockArg::Value(c)] } else { Vec::new() }
    }

    /// A jump by the byte `c`. A byte `care` does not name goes where
    /// most do.
    fn fan(&mut self, c: Value, to: &[To; 256], care: &[bool; 256]) {
        let mut seen: Vec<(To, usize)> = Vec::new();
        for byte in (0..256).filter(|byte| care[*byte]) {
            match seen.iter_mut().find(|(t, _)| *t == to[byte]) {
                Some((_, bytes)) => *bytes += 1,
                None => seen.push((to[byte], 1)),
            }
        }
        let most = seen.iter().fold(None, |most: Option<(To, usize)>, now| if most.is_some_and(|most| most.1 >= now.1) { most } else { Some(*now) });
        let most = most.map_or(To { block: self.refused, shown: false }, |most| most.0);
        let mut runs: Vec<(usize, usize, To)> = Vec::new();
        for byte in (0..256).filter(|byte| care[*byte] && to[*byte] != most) {
            match runs.last_mut() {
                Some((_, hi, t)) if *t == to[byte] && (*hi + 1..byte).all(|between| !care[between]) => *hi = byte,
                _ => runs.push((byte, byte, to[byte])),
            }
        }
        if runs.len() <= CHAIN {
            for (lo, hi, t) in runs {
                let is = match (lo, lo == hi) {
                    (_, true) => self.b.ins().icmp_imm_u(IntCC::Equal, c, lo as i64),
                    (0, _) => self.b.ins().icmp_imm_u(IntCC::UnsignedLessThanOrEqual, c, hi as i64),
                    _ => {
                        let from = self.b.ins().iadd_imm_s(c, -(lo as i64));
                        self.b.ins().icmp_imm_u(IntCC::UnsignedLessThanOrEqual, from, (hi - lo) as i64)
                    }
                };
                let rest = self.b.create_block();
                self.b.ins().brif(is, t.block, &Self::args(t, c), rest, &[]);
                self.b.switch_to_block(rest);
            }
            self.b.ins().jump(most.block, &Self::args(most, c));
        } else {
            let calls: Vec<_> = (0..256)
                .map(|byte| {
                    let t = if care[byte] { to[byte] } else { most };
                    self.b.func.dfg.block_call(t.block, &Self::args(t, c))
                })
                .collect();
            let default = self.b.func.dfg.block_call(self.broken, &[]);
            let table = self.b.create_jump_table(JumpTableData::new(default, &calls));
            let index = self.b.ins().ireduce(types::I32, c);
            self.b.ins().br_table(index, table);
        }
    }

    /// The token that starts with `c`, the byte at `i`, or the
    /// whitespace it is.
    fn dispatch(&mut self, m: usize, c: Value) {
        let at = self.b.use_var(self.i);
        self.b.def_var(self.start, at);
        let next = self.b.ins().iadd_imm_s(at, 1);
        self.b.def_var(self.i, next);
        let a = automaton(self.ir, m);
        let to: [To; 256] = std::array::from_fn(|byte| match self.modes[m].ws[byte] {
            Some(block) => To { block, shown: false },
            None => self.led(m, a.start(), byte),
        });
        self.fan(c, &to, &[true; 256]);
    }

    /// Where `byte` leads state `s`, `i` being past it.
    fn led(&self, m: usize, s: usize, byte: usize) -> To {
        let (a, blocks) = (automaton(self.ir, m), &self.modes[m]);
        let block = match a.row(s)[byte] as usize {
            0 => match a.accepts(s) {
                Some(kind) => return To { block: blocks.tokc[kind], shown: true },
                None => blocks.dead,
            },
            t if t >= a.first_final() => a.accepts(t).map_or(self.broken, |kind| blocks.tok[kind]),
            t => blocks.enter[t],
        };
        To { block, shown: false }
    }

    /// The next token of mode `m`, looked for at `i`.
    fn top(&mut self, m: usize) {
        let (read, at) = (self.b.create_block(), self.b.use_var(self.i));
        let more = self.b.ins().icmp(IntCC::UnsignedLessThan, at, self.len);
        self.b.ins().brif(more, read, &[], self.done, &[]);
        self.b.switch_to_block(read);
        let c = self.byte(at);
        self.dispatch(m, c);
    }

    /// A byte of whitespace passed, `i` after it: the byte after, then
    /// a run of the same by words.
    fn space(&mut self, m: usize, space: u8) {
        let [peek, other, words, word, hit, tail, last, step] = [(); 8].map(|()| self.b.create_block());
        let at = self.b.use_var(self.i);
        let more = self.b.ins().icmp(IntCC::UnsignedLessThan, at, self.len);
        self.b.ins().brif(more, peek, &[], self.done, &[]);
        self.b.switch_to_block(peek);
        let c = self.byte(at);
        let same = self.b.ins().icmp_imm_u(IntCC::Equal, c, space as i64);
        self.b.ins().brif(same, words, &[], other, &[]);
        self.b.switch_to_block(other);
        match self.threaded {
            true => self.dispatch(m, c),
            false => {
                self.b.ins().jump(self.modes[m].disp, &[BlockArg::Value(c)]);
            }
        }

        self.b.switch_to_block(words);
        let at = self.b.use_var(self.i);
        let end = self.b.ins().iadd_imm_s(at, 8);
        let fits = self.b.ins().icmp(IntCC::UnsignedLessThanOrEqual, end, self.len);
        self.b.ins().brif(fits, word, &[], tail, &[]);
        self.b.switch_to_block(word);
        let w = self.word(at);
        let spread = self.konst(space as u64 * LO);
        let x = self.b.ins().bxor(w, spread);
        self.b.def_var(self.i, end);
        self.b.ins().brif(x, hit, &[], words, &[]);
        // The lowest byte that differs is inside the word.
        self.b.switch_to_block(hit);
        let bit = self.b.ins().ctz(x);
        let off = self.b.ins().ushr_imm_u(bit, 3);
        let at = self.b.ins().iadd(at, off);
        self.b.def_var(self.i, at);
        let c = self.byte(at);
        self.b.ins().jump(self.modes[m].disp, &[BlockArg::Value(c)]);

        self.b.switch_to_block(tail);
        let at = self.b.use_var(self.i);
        let more = self.b.ins().icmp(IntCC::UnsignedLessThan, at, self.len);
        self.b.ins().brif(more, last, &[], self.done, &[]);
        self.b.switch_to_block(last);
        let c = self.byte(at);
        let same = self.b.ins().icmp_imm_u(IntCC::Equal, c, space as i64);
        self.b.ins().brif(same, step, &[], self.modes[m].disp, &[BlockArg::Value(c)]);
        self.b.switch_to_block(step);
        let next = self.b.ins().iadd_imm_s(at, 1);
        self.b.def_var(self.i, next);
        self.b.ins().jump(tail, &[]);
    }

    /// Whitespace of many bytes, by its table.
    fn spaces(&mut self, m: usize) {
        let table = self.pool.set(self.ir.mode(m).whitespace());
        let [head, read, step] = [(); 3].map(|()| self.b.create_block());
        self.b.ins().jump(head, &[]);
        self.b.switch_to_block(head);
        let at = self.b.use_var(self.i);
        let more = self.b.ins().icmp(IntCC::UnsignedLessThan, at, self.len);
        self.b.ins().brif(more, read, &[], self.done, &[]);
        self.b.switch_to_block(read);
        let c = self.byte(at);
        let addr = self.b.ins().iadd(self.tables, c);
        let is = self.b.ins().load(types::I8, self.flags, addr, table);
        self.b.ins().brif(is, step, &[], self.modes[m].disp, &[BlockArg::Value(c)]);
        self.b.switch_to_block(step);
        let next = self.b.ins().iadd_imm_s(at, 1);
        self.b.def_var(self.i, next);
        self.b.ins().jump(head, &[]);
    }

    /// A token of kind `kind` of mode `m`: it ends at `i`, or a byte
    /// before, that byte being `c`. Whether there is room is asked
    /// before anything is written, and where there is none the token is
    /// lexed again by the next call.
    fn token(&mut self, m: usize, kind: usize, c: Option<Value>) {
        let flat = self.ir.mode(m).first_kind() + kind;
        let then = if self.ir.modes() == 1 { Transition::Stay } else { self.ir.then(flat) };
        let past = self.b.use_var(self.i);
        let end = match c {
            Some(_) => self.b.ins().iadd_imm_s(past, -1),
            None => past,
        };
        let sp = self.b.use_var(self.sp);
        if !self.ignored[flat] {
            let (ok, n) = (self.b.create_block(), self.b.use_var(self.count));
            let fits = self.b.ins().icmp(IntCC::UnsignedLessThan, n, self.room);
            self.b.ins().brif(fits, ok, &[], self.full, &[]);
            self.b.switch_to_block(ok);
        }
        match then {
            Transition::Push(_) => {
                let ok = self.b.create_block();
                let fits = self.b.ins().icmp(IntCC::UnsignedLessThan, sp, self.stack_room);
                self.b.ins().brif(fits, ok, &[], self.stack_full, &[]);
                self.b.switch_to_block(ok);
            }
            // A mode left at the base.
            Transition::Pop => {
                let ok = self.b.create_block();
                let above = self.b.ins().icmp_imm_u(IntCC::UnsignedGreaterThan, sp, 1);
                self.b.ins().brif(above, ok, &[], self.popped, &[]);
                self.b.switch_to_block(ok);
            }
            Transition::Goto(_) => {
                let ok = self.b.create_block();
                let top = self.b.ins().iadd_imm_s(sp, -1);
                let inside = self.b.ins().icmp(IntCC::UnsignedLessThan, top, self.stack_room);
                self.b.ins().brif(inside, ok, &[], self.broken, &[]);
                self.b.switch_to_block(ok);
            }
            Transition::Stay => {}
        }
        if self.ignored[flat] {
            self.b.def_var(self.ign_end, end);
        } else {
            let n = self.b.use_var(self.count);
            let at = self.b.ins().ishl_imm_u(n, 2);
            let addr = self.b.ins().iadd(self.kinds, at);
            let said = self.b.ins().iconst(types::I32, flat as i64);
            self.b.ins().store(self.flags, said, addr, 0);
            // A span is two words of 32 bits, where it starts the lower.
            let from = self.b.use_var(self.start);
            let high = self.b.ins().ishl_imm_u(end, 32);
            let span = self.b.ins().bor(from, high);
            let at = self.b.ins().ishl_imm_u(n, 3);
            let addr = self.b.ins().iadd(self.spans, at);
            self.b.ins().store(self.flags, span, addr, 0);
            let n = self.b.ins().iadd_imm_s(n, 1);
            self.b.def_var(self.count, n);
        }
        self.b.def_var(self.i, end);
        let write = |g: &mut Self, at: Value, mode: usize| {
            let at = g.b.ins().ishl_imm_u(at, 2);
            let addr = g.b.ins().iadd(g.stack, at);
            let mode = g.b.ins().iconst(types::I32, mode as i64);
            g.b.ins().store(g.flags, mode, addr, 0);
        };
        let next = match then {
            Transition::Stay => m,
            Transition::Push(mode) => {
                write(self, sp, mode);
                let sp = self.b.ins().iadd_imm_s(sp, 1);
                self.b.def_var(self.sp, sp);
                mode
            }
            Transition::Goto(mode) => {
                let top = self.b.ins().iadd_imm_s(sp, -1);
                write(self, top, mode);
                mode
            }
            Transition::Pop => {
                let sp = self.b.ins().iadd_imm_s(sp, -1);
                self.b.def_var(self.sp, sp);
                self.b.ins().jump(self.resume, &[]);
                return;
            }
        };
        match (c, self.threaded) {
            (Some(c), true) => self.dispatch(next, c),
            (Some(c), false) => {
                self.b.ins().jump(self.modes[next].disp, &[BlockArg::Value(c)]);
            }
            (None, true) => self.top(next),
            (None, false) => {
                self.b.ins().jump(self.modes[next].top, &[]);
            }
        }
    }

    /// The way past a state: `i` left at the first byte that does not
    /// keep the automaton in it, to `hit` with that byte where it is
    /// read, or to `miss`.
    fn way(&mut self, way: Way, hit: Block, miss: Block) {
        let [words, word, found, tail, last, step] = [(); 6].map(|()| self.b.create_block());
        // `marks`: the bytes of a word that leave, by their high bits;
        // `stays`: whether one byte does not.
        let by_words = |g: &mut Self, marks: &dyn Fn(&mut Self, Value) -> Value, stays: &dyn Fn(&mut Self, Value) -> Value| {
            g.b.switch_to_block(words);
            let at = g.b.use_var(g.i);
            let end = g.b.ins().iadd_imm_s(at, 8);
            let fits = g.b.ins().icmp(IntCC::UnsignedLessThanOrEqual, end, g.len);
            g.b.ins().brif(fits, word, &[], tail, &[]);
            g.b.switch_to_block(word);
            let w = g.word(at);
            let marks = marks(g, w);
            g.b.def_var(g.i, end);
            g.b.ins().brif(marks, found, &[], words, &[]);
            // The lowest mark is exact, and inside the word.
            g.b.switch_to_block(found);
            let bit = g.b.ins().ctz(marks);
            let off = g.b.ins().ushr_imm_u(bit, 3);
            let at = g.b.ins().iadd(at, off);
            g.b.def_var(g.i, at);
            let c = g.byte(at);
            g.b.ins().jump(hit, &[BlockArg::Value(c)]);
            // The last bytes, one at a time.
            g.b.switch_to_block(tail);
            let at = g.b.use_var(g.i);
            let more = g.b.ins().icmp(IntCC::UnsignedLessThan, at, g.len);
            g.b.ins().brif(more, last, &[], miss, &[]);
            g.b.switch_to_block(last);
            let c = g.byte(at);
            let stays = stays(g, c);
            g.b.ins().brif(stays, step, &[], hit, &[BlockArg::Value(c)]);
            g.b.switch_to_block(step);
            let next = g.b.ins().iadd_imm_s(at, 1);
            g.b.def_var(g.i, next);
            g.b.ins().jump(tail, &[]);
        };
        match skip_of(way) {
            Skip::All => {
                self.b.def_var(self.i, self.len);
                self.b.ins().jump(miss, &[]);
            }
            Skip::Needles { needles, high } => {
                let needles = &needles[..];
                self.b.ins().jump(words, &[]);
                by_words(
                    self,
                    // A byte that is a needle is nothing once the needle
                    // is taken from it, and a borrow marks only above one.
                    &|g, w| {
                        let mut all = if high { None } else { Some(w) };
                        for needle in needles {
                            let (spread, lo) = (g.konst(*needle as u64 * LO), g.konst(LO));
                            let x = g.b.ins().bxor(w, spread);
                            let less = g.b.ins().isub(x, lo);
                            let zero = g.b.ins().band_not(less, x);
                            all = Some(all.map_or(zero, |all| g.b.ins().bor(all, zero)));
                        }
                        let hi = g.b.ins().iconst(types::I64, HI as i64);
                        g.b.ins().band(all.expect("a needle or the high bytes"), hi)
                    },
                    &|g, c| {
                        let mut leaves = if high { None } else { Some(g.b.ins().icmp_imm_u(IntCC::UnsignedGreaterThanOrEqual, c, 0x80)) };
                        for needle in needles {
                            let is = g.b.ins().icmp_imm_u(IntCC::Equal, c, *needle as i64);
                            leaves = Some(leaves.map_or(is, |leaves| g.b.ins().bor(leaves, is)));
                        }
                        let leaves = leaves.expect("a needle or the high bytes");
                        g.b.ins().icmp_imm_u(IntCC::Equal, leaves, 0)
                    },
                );
            }
            Skip::Range { lo, hi } => {
                // The byte the state is entered at first: a run is
                // often of one.
                let (peek, at) = (self.b.create_block(), self.b.use_var(self.i));
                let more = self.b.ins().icmp(IntCC::UnsignedLessThan, at, self.len);
                self.b.ins().brif(more, peek, &[], miss, &[]);
                self.b.switch_to_block(peek);
                let c = self.byte(at);
                let within = |g: &mut Self, c: Value| {
                    let from = g.b.ins().iadd_imm_s(c, -(lo as i64));
                    g.b.ins().icmp_imm_u(IntCC::UnsignedLessThanOrEqual, from, (hi - lo) as i64)
                };
                let stays = within(self, c);
                self.b.ins().brif(stays, words, &[], hit, &[BlockArg::Value(c)]);
                by_words(
                    self,
                    // A byte below `lo` borrows to its high bit and one
                    // above `hi` carries to it; only a marked byte does
                    // either into the next.
                    &|g, w| {
                        let (below, above) = (g.konst(lo as u64 * LO), g.konst((0x7F - hi) as u64 * LO));
                        let under = g.b.ins().isub(w, below);
                        let over = g.b.ins().iadd(w, above);
                        let all = g.b.ins().bor(under, over);
                        let all = g.b.ins().bor(all, w);
                        let hi = g.b.ins().iconst(types::I64, HI as i64);
                        g.b.ins().band(all, hi)
                    },
                    &|g, c| within(g, c),
                );
            }
            Skip::Table(set) => {
                // Where the table is, once before the loop.
                let table = self.pool.set(&set);
                let table = self.b.ins().iadd_imm_s(self.tables, table as i64);
                self.b.ins().jump(tail, &[]);
                self.b.switch_to_block(tail);
                let at = self.b.use_var(self.i);
                let more = self.b.ins().icmp(IntCC::UnsignedLessThan, at, self.len);
                self.b.ins().brif(more, last, &[], miss, &[]);
                self.b.switch_to_block(last);
                let c = self.byte(at);
                let addr = self.b.ins().iadd(table, c);
                let stays = self.b.ins().load(types::I8, self.flags, addr, 0);
                self.b.ins().brif(stays, step, &[], hit, &[BlockArg::Value(c)]);
                self.b.switch_to_block(step);
                let next = self.b.ins().iadd_imm_s(at, 1);
                self.b.def_var(self.i, next);
                self.b.ins().jump(tail, &[]);
            }
        }
    }

    /// The bytes a way has passed, which the state is not shown after it.
    fn passed(way: Option<Way>) -> [bool; 256] {
        std::array::from_fn(|byte| match way {
            None => false,
            Some(Way::Needles { needles, n, high }) => !needles[..n as usize].contains(&(byte as u8)) && (byte < 0x80 || high),
            Some(Way::Loop(set)) => set.contains(byte as u8),
            Some(Way::Range { lo, hi }) => (lo as usize..=hi as usize).contains(&byte),
        })
    }

    /// State `s` of mode `m`, entered with `i` past the byte that led
    /// to it.
    fn state(&mut self, m: usize, s: usize) {
        let a = automaton(self.ir, m);
        let row = a.row(s);
        // A token that ends here is remembered only where a state that
        // ends none can follow.
        let remembered = a.accepts(s).filter(|_| row.iter().any(|t| *t != 0 && (*t as usize) < a.first_final() && a.accepts(*t as usize).is_none()));
        let [step, read, have, hit] = [(); 4].map(|()| self.b.create_block());
        self.b.append_block_param(have, types::I64);
        self.b.append_block_param(hit, types::I64);
        let note = |g: &mut Self| {
            if let Some(kind) = remembered {
                let kind = g.b.ins().iconst(types::I64, kind as i64);
                g.b.def_var(g.best_kind, kind);
                let end = g.b.use_var(g.i);
                g.b.def_var(g.best_end, end);
            }
        };
        let way = a.way(s);
        match way {
            Some(way) => self.way(way, hit, step),
            None => {
                self.b.ins().jump(step, &[]);
            }
        }
        self.b.switch_to_block(hit);
        let c = self.b.block_params(hit)[0];
        note(self);
        self.b.ins().jump(have, &[BlockArg::Value(c)]);

        self.b.switch_to_block(step);
        note(self);
        let at = self.b.use_var(self.i);
        let more = self.b.ins().icmp(IntCC::UnsignedLessThan, at, self.len);
        // At the end: the token that ends here, or the last that did.
        let ended = match a.accepts(s) {
            Some(kind) => self.modes[m].tok[kind],
            None => self.modes[m].dead,
        };
        self.b.ins().brif(more, read, &[], ended, &[]);
        self.b.switch_to_block(read);
        let c = self.byte(at);
        self.b.ins().jump(have, &[BlockArg::Value(c)]);

        self.b.switch_to_block(have);
        let c = self.b.block_params(have)[0];
        let at = self.b.use_var(self.i);
        let next = self.b.ins().iadd_imm_s(at, 1);
        self.b.def_var(self.i, next);
        let to: [To; 256] = std::array::from_fn(|byte| self.led(m, s, byte));
        let passed = Self::passed(way);
        self.fan(c, &to, &std::array::from_fn(|byte| !passed[byte]));
    }

    fn mode(&mut self, m: usize) {
        let a = automaton(self.ir, m);
        self.b.switch_to_block(self.modes[m].top);
        self.top(m);
        self.b.switch_to_block(self.modes[m].disp);
        let c = self.b.block_params(self.modes[m].disp)[0];
        self.dispatch(m, c);

        let ws = self.ir.mode(m).whitespace();
        let mut shared = None;
        for byte in 0..256 {
            let Some(block) = self.modes[m].ws[byte] else { continue };
            if ws.iter().filter(|is| **is).count() <= SPACES {
                self.b.switch_to_block(block);
                self.space(m, byte as u8);
            } else if shared.replace(block) != Some(block) {
                self.b.switch_to_block(block);
                self.spaces(m);
            }
        }

        let kinds = self.modes[m].tok.len();
        for kind in 0..kinds {
            self.b.switch_to_block(self.modes[m].tok[kind]);
            self.token(m, kind, None);
            let shown = self.modes[m].tokc[kind];
            self.b.switch_to_block(shown);
            // Come to only from a state that ends this kind and goes on.
            if (1..a.first_final()).any(|s| a.accepts(s) == Some(kind)) {
                let c = self.b.block_params(shown)[0];
                self.token(m, kind, Some(c));
            } else {
                self.b.ins().jump(self.broken, &[]);
            }
        }

        // The last token that ended, if one did since this one started.
        self.b.switch_to_block(self.modes[m].dead);
        let (back, end, from) = (self.b.create_block(), self.b.use_var(self.best_end), self.b.use_var(self.start));
        let some = self.b.ins().icmp(IntCC::UnsignedGreaterThan, end, from);
        self.b.ins().brif(some, back, &[], self.refused, &[]);
        self.b.switch_to_block(back);
        self.b.def_var(self.i, end);
        let kind = self.b.use_var(self.best_kind);
        let calls: Vec<_> = (0..kinds).map(|kind| self.b.func.dfg.block_call(self.modes[m].tok[kind], &[])).collect();
        let default = self.b.func.dfg.block_call(self.broken, &[]);
        let table = self.b.create_jump_table(JumpTableData::new(default, &calls));
        let index = self.b.ins().ireduce(types::I32, kind);
        self.b.ins().br_table(index, table);

        for s in 0..a.first_final().min(a.states()) {
            self.b.switch_to_block(self.modes[m].enter[s]);
            match s {
                // The dead state is no block's target.
                0 => {
                    self.b.ins().jump(self.broken, &[]);
                }
                _ => self.state(m, s),
            }
        }
    }
}

fn compile(ir: &LexIr, ignored: &[bool], verify: bool) -> Result<(Memory, Code, Box<[u64]>), String> {
    let mut module = module(verify)?;
    let mut sig = module.make_signature();
    sig.params.push(AbiParam::new(types::I64));
    sig.params.push(AbiParam::new(types::I64));
    sig.returns.push(AbiParam::new(types::I64));
    let id = module.declare_function("scan", Linkage::Local, &sig).map_err(|e| e.to_string())?;
    let mut ctx = module.make_context();
    ctx.func.signature = sig;
    let mut fctx = FunctionBuilderContext::new();
    let pool = {
        let mut b = FunctionBuilder::new(&mut ctx.func, &mut fctx);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let [frame, tables] = b.block_params(entry)[..] else { unreachable!() };
        let flags = MemFlagsData::new().with_notrap();
        let field = |b: &mut FunctionBuilder, at: usize| b.ins().load(types::I64, flags, frame, at as i32 * 8);
        let [bytes, len, kinds, spans, room, stack, stack_room, pos, count, sp, ign_end] = std::array::from_fn(|at| field(&mut b, at));
        // The words the ways read, the first of them kept in registers.
        let mut pool = Pool::default();
        let mut wanted: Vec<u64> = Vec::new();
        for m in 0..ir.modes() {
            let (a, ws) = (automaton(ir, m), ir.mode(m).whitespace());
            let spaces = (0..256u64).filter(|byte| ws[*byte as usize]).map(|byte| byte * LO);
            let ways = (1..a.first_final()).filter_map(|s| a.way(s)).flat_map(words_of);
            for word in spaces.filter(|_| ws.iter().filter(|is| **is).count() <= SPACES).chain(ways) {
                if !wanted.contains(&word) {
                    wanted.push(word);
                }
            }
        }
        let held: HashMap<u64, Value> = wanted
            .iter()
            .take(HELD)
            .map(|word| {
                let at = pool.word(*word);
                (*word, b.ins().load(types::I64, flags, tables, at))
            })
            .collect();
        let [i, start, count_var, sp_var, best_kind, best_end, ign_end_var] = [(); 7].map(|()| b.declare_var(types::I64));
        let zero = b.ins().iconst(types::I64, 0);
        for (var, value) in [(i, pos), (start, pos), (count_var, count), (sp_var, sp), (best_kind, zero), (best_end, zero), (ign_end_var, ign_end)] {
            b.def_var(var, value);
        }
        let [done, full, stack_full, refused, popped, broken, resume] = [(); 7].map(|()| b.create_block());
        let modes: Vec<ModeBlocks> = (0..ir.modes())
            .map(|m| {
                let (a, ws) = (automaton(ir, m), ir.mode(m).whitespace());
                let kinds = (1..a.states()).filter_map(|s| a.accepts(s)).max().map_or(0, |most| most + 1);
                let disp = b.create_block();
                b.append_block_param(disp, types::I64);
                let tokc: Vec<Block> = (0..kinds).map(|_| b.create_block()).collect();
                for block in &tokc {
                    b.append_block_param(*block, types::I64);
                }
                // Whitespace of many bytes is one block.
                let many = (ws.iter().filter(|is| **is).count() > SPACES).then(|| b.create_block());
                ModeBlocks {
                    top: b.create_block(),
                    disp,
                    enter: (0..a.first_final().min(a.states())).map(|_| b.create_block()).collect(),
                    tok: (0..kinds).map(|_| b.create_block()).collect(),
                    tokc,
                    ws: (0..256).map(|byte| ws[byte].then(|| many.unwrap_or_else(|| b.create_block()))).collect(),
                    dead: b.create_block(),
                }
            })
            .collect();
        let mut g = Gen {
            b,
            ir,
            ignored,
            threaded: ir.kinds() <= THREADED,
            pool,
            held,
            flags,
            tables,
            bytes,
            len,
            kinds,
            spans,
            room,
            stack,
            stack_room,
            i,
            start,
            count: count_var,
            sp: sp_var,
            best_kind,
            best_end,
            ign_end: ign_end_var,
            done,
            full,
            stack_full,
            refused,
            popped,
            broken,
            resume,
            modes,
        };
        g.b.ins().jump(resume, &[]);
        // `resume`: the mode on top of the stack, read inside the stack
        // and gone to if it is a mode.
        g.b.switch_to_block(resume);
        if ir.modes() == 1 {
            g.b.ins().jump(g.modes[0].top, &[]);
        } else {
            let (ok, sp) = (g.b.create_block(), g.b.use_var(sp_var));
            let top = g.b.ins().iadd_imm_s(sp, -1);
            let inside = g.b.ins().icmp(IntCC::UnsignedLessThan, top, stack_room);
            g.b.ins().brif(inside, ok, &[], broken, &[]);
            g.b.switch_to_block(ok);
            let at = g.b.ins().ishl_imm_u(top, 2);
            let addr = g.b.ins().iadd(stack, at);
            let mode = g.b.ins().load(types::I32, flags, addr, 0);
            let calls: Vec<_> = (0..ir.modes()).map(|m| g.b.func.dfg.block_call(g.modes[m].top, &[])).collect();
            let default = g.b.func.dfg.block_call(broken, &[]);
            let table = g.b.create_jump_table(JumpTableData::new(default, &calls));
            g.b.ins().br_table(mode, table);
        }
        for m in 0..ir.modes() {
            g.mode(m);
        }
        // Where it stopped: at `i` when the input is done, else at the
        // token it did not finish.
        for (block, code, at) in [(done, DONE, i), (full, FULL, start), (stack_full, STACK_FULL, start), (refused, REFUSED, start), (popped, POPPED, start), (broken, BROKEN, start)] {
            g.b.switch_to_block(block);
            for (field, var) in [(7, at), (8, count_var), (9, sp_var), (10, ign_end_var)] {
                let value = g.b.use_var(var);
                g.b.ins().store(flags, value, frame, field * 8);
            }
            let code = g.b.ins().iconst(types::I64, code);
            g.b.ins().return_(&[code]);
        }
        let Gen { mut b, pool, .. } = g;
        b.seal_all_blocks();
        b.finalize(module.target_config());
        pool
    };
    let at = define(&mut module, id, &mut ctx, "scan")?;
    // SAFETY: the function at this address was compiled just above with
    // the signature of `Code`, two words in and one out by the C
    // convention, and its memory was made executable by
    // `finalize_definitions`; it lives until the module is freed, which
    // `Memory` does as the scan that holds it is dropped and not before.
    let code = unsafe { std::mem::transmute::<*const u8, Code>(at) };
    Ok((Memory::new(module), code, pool.words.into_boxed_slice()))
}
