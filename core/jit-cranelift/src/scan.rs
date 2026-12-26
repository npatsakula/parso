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
//!
//! Whitespace that is no set of bytes, a comment or a space past ASCII,
//! is an automaton of its own, its states blocks as a token's are: a
//! byte that begins it goes there before a token is asked, its longest
//! match skipped and asked again, and where it has none the token is
//! lexed from where it began. A mode past the cap of merged states, an
//! automaton a token, has each token's states as blocks, run in turn
//! from the token's start, the longest kept and the later of two as
//! long. What is declined is a token or whitespace of no bytes, and
//! more states in all than `STATES`, which the interpreter lexes.

use crate::{CANARY, Guard, Memory, define, gate, module};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{AbiParam, Block, BlockArg, InstBuilder, JumpTableData, MemFlagsData, Value, types};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_module::{Linkage, Module};
use parso_core::ir::{Automaton, CompiledScan, FAR_TAIL, LexIr, Search, Tables, Way};
use parso_core::ir_walk::{Backend as _, Declined, Interp};
use parso_core::modes::{ModedLexError, Transition};
use std::collections::{BTreeSet, HashMap};
use std::mem::offset_of;
use std::sync::Arc;

// The code writes a span where Rust reads one.
const _: () = assert!(std::mem::size_of::<(u32, u32)>() == 8 && std::mem::offset_of!((u32, u32), 0) == 0 && std::mem::offset_of!((u32, u32), 1) == 4);

/// What the code is handed and hands back. It reads `bytes` below
/// `len`, writes `kinds` and `spans` below `room` tokens and `stack`
/// below `stack_room` modes, and leaves where it stopped: `pos`, the
/// byte the next token is looked for at, `count`, the tokens written,
/// `sp`, the modes on the stack, the base among them, and `ign_end`,
/// where the last ignored token ended, and `backed`, the bytes read
/// [`FAR_TAIL`] past a last token or more and backed over.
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
    backed: usize,
}

// Each field is a word, read and written by the code at its offset.
#[cfg(all(any(target_arch = "aarch64", target_arch = "x86_64"), any(target_os = "linux", target_os = "macos")))]
const _: () = assert!(std::mem::size_of::<usize>() == 8 && std::mem::size_of::<Frame>() == 12 * 8);
const BYTES: i32 = offset_of!(Frame, bytes) as i32;
const LEN: i32 = offset_of!(Frame, len) as i32;
const KINDS: i32 = offset_of!(Frame, kinds) as i32;
const SPANS: i32 = offset_of!(Frame, spans) as i32;
const ROOM: i32 = offset_of!(Frame, room) as i32;
const STACK: i32 = offset_of!(Frame, stack) as i32;
const STACK_ROOM: i32 = offset_of!(Frame, stack_room) as i32;
const POS: i32 = offset_of!(Frame, pos) as i32;
const COUNT: i32 = offset_of!(Frame, count) as i32;
const SP: i32 = offset_of!(Frame, sp) as i32;
const IGN_END: i32 = offset_of!(Frame, ign_end) as i32;
const BACKED: i32 = offset_of!(Frame, backed) as i32;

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
/// The walks backed far over more than the input's length:
/// the rest is the interpreter's, which learns from them what
/// the code does not, the code's work so far being no more than linear.
const FAR: i64 = 6;

const LO: u64 = 0x0101_0101_0101_0101;
const HI: u64 = 0x8080_8080_8080_8080;

/// A row with at most this many runs of bytes off its most common
/// state is a chain of compares; with more it jumps by a table.
const CHAIN: usize = 4;
/// A lexer of at most this many kinds has a jump by its mode's table at
/// the end of each kind's code; one of more has one for a mode.
const THREADED: usize = 36;
/// A mode's whitespace of at most this many bytes has a block a byte.
const SPACES: usize = 8;
/// Constants of 64 bits kept in registers; the rest are loaded.
const HELD: usize = 6;
const STATES: usize = 1 << 15;

pub(crate) fn scan(ir: &Arc<LexIr>, ignored: &[bool], checked: bool) -> Result<Arc<dyn CompiledScan>, Declined> {
    gate(|| ir.verify())?;
    if ignored.len() != ir.kinds() {
        return Err(Declined("the ignored kinds are not the lexer's".to_string()));
    }
    if ir.modes() > STATES {
        return Err(Declined(format!("{} modes are more than are compiled", ir.modes())));
    }
    let mut states = ir.modes();
    for m in 0..ir.modes() {
        let mode = ir.mode(m);
        if mode.tables().all().iter().any(|a| a.accepts(a.start()).is_some()) {
            return Err(Declined(format!("mode {m} has a token of no bytes")));
        }
        if let Some(gap) = mode.gap() {
            if gap.accepts(gap.start()).is_some() {
                return Err(Declined(format!("mode {m}'s whitespace may be no bytes")));
            }
            states += gap.states();
        }
        states += mode.tables().all().iter().map(Automaton::states).sum::<usize>();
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
    ir: Arc<LexIr>,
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
        let guard = Guard::of(self.checked);
        // The checked mode begins with little room, so the code is
        // stopped and run again.
        let mut stack: Vec<u32> = vec![0; if self.checked { 1 } else { 16 }];
        let mut room = if self.checked { 2 } else { (input.len() / 8 + 1).max(kinds.capacity() - kinds_from).min(input.len() + 1) };
        let mut frame =
            Frame { bytes: input.as_ptr(), len: input.len(), kinds: std::ptr::null_mut(), spans: std::ptr::null_mut(), room: 0, stack: std::ptr::null_mut(), stack_room: 0, pos: 0, count: 0, sp: 1, ign_end: 0, backed: 0 };
        let stopped = loop {
            let stack_room = guard.open_stack(&mut stack);
            frame.kinds = guard.open(kinds, frame.count, room, CANARY);
            frame.spans = guard.open(spans, frame.count, room, (CANARY, CANARY));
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
            guard.close_stack(&mut stack, stack_room, "scan");
            // SAFETY: the code wrote the tokens from `written` to
            // `count`, each whole, both below `room`, into what `open` gave.
            unsafe {
                guard.close(kinds, frame.kinds, kinds_from, frame.count, room, CANARY, "scan's kinds");
                guard.close(spans, frame.spans, spans_from, frame.count, room, (CANARY, CANARY), "scan's spans");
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
            BROKEN => panic!("compiled scan hit internal BROKEN invariant"),
            // The interpreter walks what is far, learning (`FAR`).
            FAR => {
                kinds.truncate(kinds_from);
                spans.truncate(spans_from);
                return self.interpreter.scan(input, kinds, spans);
            }
            other => panic!("compiled scan returned unexpected status code {other}"),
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
            let off = (self.words.len() - 1).checked_mul(8).and_then(|n| i32::try_from(n).ok());
            off.expect("constant pool offset overflow")
        })
    }

    /// Where a set's table of 256 bytes is.
    fn set(&mut self, set: &[bool; 256]) -> i32 {
        *self.sets.entry(set.to_vec()).or_insert_with(|| {
            let at = self.words.len().checked_mul(8).and_then(|n| i32::try_from(n).ok());
            let at = at.expect("constant pool offset overflow");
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

/// What an automaton run as blocks is of: a mode's tokens merged, its
/// whitespace, or one of the tokens of a mode past the cap of merged
/// states.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Of {
    Tokens,
    Gap,
    One(usize),
}

/// An automaton's blocks.
struct Unit {
    mode: usize,
    of: Of,
    /// A state, `i` past the byte that led to it.
    enter: Vec<Block>,
    /// A kind's run ending at `i`; and one byte before it, shown the
    /// byte there, which is read already.
    tok: Vec<Block>,
    tokc: Vec<Block>,
    /// No state follows: the last that accepted, or none.
    dead: Block,
}

struct ModeBlocks {
    /// The next token looked for at `i`.
    top: Block,
    /// The same with the byte at `i` read.
    disp: Block,
    /// A token looked for, its first byte at `i` read, where the
    /// whitespace's automaton found none there.
    tdisp: Block,
    /// A byte of whitespace, `i` past it.
    ws: Vec<Option<Block>>,
    /// The unit of the tokens merged, or of each token apart.
    tokens: Vec<usize>,
    /// The unit of whitespace that is an automaton.
    gap: Option<usize>,
    /// Of tokens apart: each token's run begun at `start`, and after the
    /// last the longest of them, a later kind's where two are as long;
    /// and a kind's token ending at `i`.
    begin: Vec<Block>,
    emit: Vec<Block>,
}

struct Gen<'a, 'f> {
    b: FunctionBuilder<'f>,
    ir: &'a LexIr,
    ignored: &'a [bool],
    any_ignored: bool,
    has_stack: bool,
    threaded: bool,
    pop_target: Vec<Option<usize>>,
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
    /// Of tokens apart: the longest so far.
    ap_kind: Variable,
    ap_end: Variable,
    ign_end: Variable,
    frame: Value,
    done: Block,
    full: Block,
    stack_full: Block,
    refused: Block,
    popped: Block,
    broken: Block,
    far: Block,
    /// The mode on top of the stack gone to.
    resume: Block,
    modes: Vec<ModeBlocks>,
    units: Vec<Unit>,
}

/// The automaton a unit is of.
fn automaton_of(ir: &LexIr, mode: usize, of: Of) -> &Automaton {
    match (of, ir.mode(mode).tables()) {
        (Of::Gap, _) => ir.mode(mode).gap().expect("a unit of whitespace is of an automaton"),
        (Of::Tokens, Tables::Merged(a)) => a,
        (Of::One(kind), Tables::Apart(all)) => &all[kind],
        _ => unreachable!("a unit is of its mode's tables"),
    }
}

/// The kinds an automaton ends.
fn kinds_of(a: &Automaton) -> usize {
    (1..a.states()).filter_map(|s| a.accepts(s)).max().map_or(0, |most| most + 1)
}

/// Widest ASCII span `(lo, hi, holes)` inside a `Search::Class` byte set
/// with at most 4 holes and width >= 32 (matching `ir_arms.rs`'s SWAR span idea).
fn span_of_class(set: &parso_core::lex::ByteSet) -> Option<(u8, u8, Vec<u8>)> {
    let ranges: Vec<(u8, u8)> = set.ranges().into_iter().filter(|(_, hi)| *hi < 0x80).collect();
    let mut best: Option<(u8, u8)> = None;
    for (at, (lo, _)) in ranges.iter().enumerate() {
        for (_, hi) in &ranges[at..] {
            let holes = (*lo..=*hi).filter(|b| !set.contains(*b)).count();
            if holes <= 4 && (hi - lo) as usize + 1 >= 32 && best.is_none_or(|(l, h)| hi - lo > h - l) {
                best = Some((*lo, *hi));
            }
        }
    }
    best.map(|(lo, hi)| {
        let holes = (lo..=hi).filter(|b| !set.contains(*b)).collect();
        (lo, hi, holes)
    })
}

/// The words a way reads.
fn words_of(search: &Search<'_>) -> Vec<u64> {
    match search {
        Search::Needles { needles, n, below, .. } => {
            std::iter::once(LO).chain(needles[..*n].iter().map(|needle| *needle as u64 * LO)).chain((*below > 0).then_some(*below as u64 * LO)).collect()
        }
        Search::Range { lo, hi } if *hi < 0x80 => vec![*lo as u64 * LO, (0x7F - *hi) as u64 * LO],
        Search::Class(set) => match span_of_class(set) {
            Some((lo, hi, holes)) => {
                let mut words = vec![LO, lo as u64 * LO, (0x7F - hi) as u64 * LO];
                for h in holes {
                    words.push(h as u64 * LO);
                }
                words
            }
            None => Vec::new(),
        },
        _ => Vec::new(),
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

    /// Extracts the byte at bit position `bit` (a multiple of 8 from `ctz`)
    /// directly from the already-loaded 8-byte word `w`, avoiding a memory reload.
    fn byte_from_word(&mut self, w: Value, bit: Value, at: Value) -> Value {
        #[cfg(target_endian = "little")]
        {
            let _ = at;
            let shift = self.b.ins().band_imm_u(bit, 0x38);
            let shifted = self.b.ins().ushr(w, shift);
            self.b.ins().band_imm_u(shifted, 0xFF)
        }
        #[cfg(not(target_endian = "little"))]
        {
            let _ = (w, bit);
            self.byte(at)
        }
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
            let min_b = (0..256).find(|&b| care[b] && to[b] != most).unwrap_or(0);
            let max_b = (0..256).rfind(|&b| care[b] && to[b] != most).unwrap_or(min_b);
            let calls: Vec<_> = (min_b..=max_b)
                .map(|byte| {
                    let t = if care[byte] { to[byte] } else { most };
                    self.b.func.dfg.block_call(t.block, &Self::args(t, c))
                })
                .collect();
            let default = self.b.func.dfg.block_call(most.block, &Self::args(most, c));
            let table = self.b.create_jump_table(JumpTableData::new(default, &calls));
            let shifted = if min_b == 0 {
                c
            } else {
                self.b.ins().iadd_imm_s(c, -(min_b as i64))
            };
            let index = self.b.ins().ireduce(types::I32, shifted);
            self.b.ins().br_table(index, table);
        }
    }

    fn aut(&self, u: usize) -> &'a Automaton {
        automaton_of(self.ir, self.units[u].mode, self.units[u].of)
    }

    /// The token that starts with `c`, the byte at `i`, or the
    /// whitespace it is.
    fn dispatch(&mut self, m: usize, c: Value) {
        let at = self.b.use_var(self.i);
        self.b.def_var(self.start, at);
        let next = self.b.ins().iadd_imm_s(at, 1);
        self.b.def_var(self.i, next);
        let gap = self.modes[m].gap.map(|g| (g, self.aut(g)));
        let to: [To; 256] = std::array::from_fn(|byte| match (self.modes[m].ws[byte], gap) {
            (Some(block), _) => To { block, shown: false },
            // Whitespace is asked first, a token where it finds none.
            (None, Some((g, a))) if a.row(a.start())[byte] != 0 => self.led(g, a.start(), byte),
            (None, _) => self.first(m, byte),
        });
        self.fan(c, &to, &[true; 256]);
    }

    /// A token of mode `m` that starts with `byte`, `i` past it.
    fn first(&self, m: usize, byte: usize) -> To {
        match self.modes[m].begin.first() {
            Some(begin) => To { block: *begin, shown: false },
            None => match self.modes[m].tokens.first() {
                Some(&u) => self.led(u, self.aut(u).start(), byte),
                None => To { block: self.refused, shown: false },
            },
        }
    }

    /// Where `byte` leads state `s` of unit `u`, `i` being past it.
    fn led(&self, u: usize, s: usize, byte: usize) -> To {
        let (a, unit) = (self.aut(u), &self.units[u]);
        let block = match a.row(s)[byte] as usize {
            0 => match a.accepts(s) {
                Some(kind) => return To { block: unit.tokc[kind], shown: true },
                None => unit.dead,
            },
            t if t >= a.first_final() => a.accepts(t).map_or(self.broken, |kind| unit.tok[kind]),
            t => unit.enter[t],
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
        let c = self.byte_from_word(w, bit, at);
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
        let flat = self.ir.mode(m).flat_kind(kind);
        let then = if !self.has_stack { Transition::Stay } else { self.ir.then_in(m, flat) };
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
                if let Some(caller) = self.pop_target[m] {
                    caller
                } else {
                    self.b.ins().jump(self.resume, &[]);
                    return;
                }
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

    /// The way past a state, its one lowering [`Search`]: `i` left at
    /// the first byte that does not keep the automaton in it, to `hit`
    /// with that byte where it is read, or to `miss`.
    fn way(&mut self, search: Search<'_>, hit: Block, miss: Block) {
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
            let c = g.byte_from_word(w, bit, at);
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
        match search {
            Search::Every => {
                self.b.def_var(self.i, self.len);
                self.b.ins().jump(miss, &[]);
            }
            // The bytes past ASCII leave: their high bits mark them.
            Search::HighBit => {
                self.b.ins().jump(words, &[]);
                by_words(
                    self,
                    &|g, w| {
                        let hi = g.b.ins().iconst(types::I64, HI as i64);
                        g.b.ins().band(w, hi)
                    },
                    &|g, c| g.b.ins().icmp_imm_u(IntCC::UnsignedLessThan, c, 0x80),
                );
            }
            Search::Needles { needles, n, below, high } => {
                let needles = &needles[..n];
                self.b.ins().jump(words, &[]);
                by_words(
                    self,
                    // A byte that is a needle is nothing once the needle
                    // is taken from it, and a borrow marks only above one;
                    // a byte below `below` borrows itself; where the bytes
                    // past ASCII leave, their high bits mark them.
                    &|g, w| {
                        let mut all = if high { g.b.ins().iconst(types::I64, 0) } else { w };
                        if below > 0 {
                            let spread = g.konst(below as u64 * LO);
                            let less = g.b.ins().isub(w, spread);
                            let under = g.b.ins().band_not(less, w);
                            all = g.b.ins().bor(all, under);
                        }
                        for needle in needles {
                            let (spread, lo) = (g.konst(*needle as u64 * LO), g.konst(LO));
                            let x = g.b.ins().bxor(w, spread);
                            let less = g.b.ins().isub(x, lo);
                            let zero = g.b.ins().band_not(less, x);
                            all = g.b.ins().bor(all, zero);
                        }
                        let hi = g.b.ins().iconst(types::I64, HI as i64);
                        g.b.ins().band(all, hi)
                    },
                    &|g, c| {
                        let mut leaves = if high {
                            g.b.ins().iconst(types::I8, 0)
                        } else {
                            g.b.ins().icmp_imm_u(IntCC::UnsignedGreaterThanOrEqual, c, 0x80)
                        };
                        if below > 0 {
                            let under = g.b.ins().icmp_imm_u(IntCC::UnsignedLessThan, c, below as i64);
                            leaves = g.b.ins().bor(leaves, under);
                        }
                        for needle in needles {
                            let is = g.b.ins().icmp_imm_u(IntCC::Equal, c, *needle as i64);
                            leaves = g.b.ins().bor(leaves, is);
                        }
                        g.b.ins().icmp_imm_u(IntCC::Equal, leaves, 0)
                    },
                );
            }
            Search::Range { lo, hi } if hi < 0x80 => {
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
            // A range that reaches past ASCII: a byte at a time, by the
            // table of the bytes that keep the state.
            Search::Range { lo, hi } => {
                let set = std::array::from_fn(|byte| (lo as usize..=hi as usize).contains(&byte));
                self.by_table(&set, (tail, last, step), hit, miss);
            }
            // A set of bytes: SWAR-8 span when it holds a wide ASCII range
            // with few holes (with exact table recheck for out-of-range bytes
            // like `\t` or UTF-8), else byte-at-a-time by table.
            Search::Class(set) => {
                let bools: [bool; 256] = std::array::from_fn(|byte| set.contains(byte as u8));
                if let Some((lo, hi, holes)) = span_of_class(&set) {
                    let table = self.pool.set(&bools);
                    let table = self.b.ins().iadd_imm_s(self.tables, table as i64);
                    let check = self.b.create_block();
                    self.b.ins().jump(words, &[]);
                    self.b.switch_to_block(words);
                    let at = self.b.use_var(self.i);
                    let end = self.b.ins().iadd_imm_s(at, 8);
                    let fits = self.b.ins().icmp(IntCC::UnsignedLessThanOrEqual, end, self.len);
                    self.b.ins().brif(fits, word, &[], tail, &[]);
                    self.b.switch_to_block(word);
                    let w = self.word(at);
                    let below = self.konst(lo as u64 * LO);
                    let above = self.konst((0x7F - hi) as u64 * LO);
                    let under = self.b.ins().isub(w, below);
                    let over = self.b.ins().iadd(w, above);
                    let mut all = self.b.ins().bor(under, over);
                    all = self.b.ins().bor(all, w);
                    let lo_w = self.konst(LO);
                    for h in holes {
                        let spread = self.konst(h as u64 * LO);
                        let x = self.b.ins().bxor(w, spread);
                        let less = self.b.ins().isub(x, lo_w);
                        let zero = self.b.ins().band_not(less, x);
                        all = self.b.ins().bor(all, zero);
                    }
                    let hi_mask = self.b.ins().iconst(types::I64, HI as i64);
                    let marks = self.b.ins().band(all, hi_mask);
                    self.b.def_var(self.i, end);
                    self.b.ins().brif(marks, found, &[], words, &[]);

                    self.b.switch_to_block(found);
                    let bit = self.b.ins().ctz(marks);
                    let off = self.b.ins().ushr_imm_u(bit, 3);
                    let hit_at = self.b.ins().iadd(at, off);
                    self.b.def_var(self.i, hit_at);
                    let c = self.byte_from_word(w, bit, hit_at);
                    let addr = self.b.ins().iadd(table, c);
                    let stays = self.b.ins().load(types::I8, self.flags, addr, 0);
                    self.b.ins().brif(stays, check, &[], hit, &[BlockArg::Value(c)]);

                    self.b.switch_to_block(check);
                    let next = self.b.ins().iadd_imm_s(hit_at, 1);
                    self.b.def_var(self.i, next);
                    self.b.ins().jump(words, &[]);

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
                } else {
                    self.by_table(&bools, (tail, last, step), hit, miss);
                }
            }
        }
    }

    /// A way's bytes that stay, a byte at a time by their table: where
    /// the table is, once before the loop, over the loop's blocks of
    /// `way`'s.
    fn by_table(&mut self, set: &[bool; 256], (tail, last, step): (Block, Block, Block), hit: Block, miss: Block) {
        let table = self.pool.set(set);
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

    /// The bytes a way has passed, which the state is not shown after it:
    /// `Way::passes`, a byte each.
    fn passed(way: Option<&Way>) -> [bool; 256] {
        std::array::from_fn(|byte| way.is_some_and(|way| way.passes(byte as u8)))
    }

    /// State `s` of unit `u`, entered with `i` past the byte that led
    /// to it.
    fn state(&mut self, u: usize, s: usize) {
        let a = self.aut(u);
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
        let search = way.as_ref().map(Way::search);
        match search {
            Some(search) => self.way(search, hit, step),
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
            Some(kind) => self.units[u].tok[kind],
            None => self.units[u].dead,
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
        let to: [To; 256] = std::array::from_fn(|byte| self.led(u, s, byte));
        let passed = Self::passed(way.as_ref());
        self.fan(c, &to, &std::array::from_fn(|byte| !passed[byte]));
    }

    /// The byte at `start` read again, below the input's length.
    fn reread(&mut self) -> Value {
        let ok = self.b.create_block();
        let from = self.b.use_var(self.start);
        let inside = self.b.ins().icmp(IntCC::UnsignedLessThan, from, self.len);
        self.b.ins().brif(inside, ok, &[], self.broken, &[]);
        self.b.switch_to_block(ok);
        self.byte(from)
    }

    /// Of tokens apart, kind `kind`'s token ended at `end`: the longest
    /// so far if it is no shorter, and then the next kind's run.
    fn record(&mut self, m: usize, kind: usize, end: Value) {
        let most = self.b.use_var(self.ap_end);
        let longer = self.b.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, end, most);
        let most = self.b.ins().select(longer, end, most);
        self.b.def_var(self.ap_end, most);
        let (was, now) = (self.b.use_var(self.ap_kind), self.b.ins().iconst(types::I64, kind as i64));
        let longest = self.b.ins().select(longer, now, was);
        self.b.def_var(self.ap_kind, longest);
        self.b.ins().jump(self.modes[m].begin[kind + 1], &[]);
    }

    /// The ends of unit `u`'s runs and its states.
    fn unit(&mut self, u: usize) {
        let (a, m, of) = (self.aut(u), self.units[u].mode, self.units[u].of);
        let kinds = self.units[u].tok.len();
        for kind in 0..kinds {
            let (tok, tokc) = (self.units[u].tok[kind], self.units[u].tokc[kind]);
            // Come to with a byte shown only from a state that ends this
            // kind and goes on.
            let shown = (1..a.first_final()).any(|s| a.accepts(s) == Some(kind));
            self.b.switch_to_block(tok);
            match of {
                Of::Tokens => self.token(m, kind, None),
                // Whitespace passed: what follows it is looked for.
                Of::Gap => {
                    self.b.ins().jump(self.modes[m].top, &[]);
                }
                Of::One(k) => {
                    let end = self.b.use_var(self.i);
                    self.record(m, k, end);
                }
            }
            self.b.switch_to_block(tokc);
            let c = self.b.block_params(tokc)[0];
            match (of, shown) {
                (_, false) => {
                    self.b.ins().jump(self.broken, &[]);
                }
                (Of::Tokens, true) => self.token(m, kind, Some(c)),
                (Of::Gap, true) => {
                    let past = self.b.use_var(self.i);
                    let at = self.b.ins().iadd_imm_s(past, -1);
                    self.b.def_var(self.i, at);
                    self.b.ins().jump(self.modes[m].disp, &[BlockArg::Value(c)]);
                }
                (Of::One(k), true) => {
                    let past = self.b.use_var(self.i);
                    let end = self.b.ins().iadd_imm_s(past, -1);
                    self.record(m, k, end);
                }
            }
        }

        // The last run that ended, if one did since this one started.
        self.b.switch_to_block(self.units[u].dead);
        let (back, none, end, from) = (self.b.create_block(), self.b.create_block(), self.b.use_var(self.best_end), self.b.use_var(self.start));
        let some = self.b.ins().icmp(IntCC::UnsignedGreaterThan, end, from);
        self.b.ins().brif(some, back, &[], none, &[]);
        self.b.switch_to_block(back);
        match of {
            Of::Tokens => {
                // A far backup is counted; past the input's length of
                // them, the interpreter's, which learns from walks of
                // tokens merged.
                let (near, count, past) = (self.b.create_block(), self.b.create_block(), self.b.use_var(self.i));
                let tail = self.b.ins().isub(past, end);
                let far = self.b.ins().icmp_imm_u(IntCC::UnsignedGreaterThanOrEqual, tail, FAR_TAIL as i64);
                self.b.ins().brif(far, count, &[], near, &[]);
                self.b.switch_to_block(count);
                let backed = self.b.ins().load(types::I64, self.flags, self.frame, BACKED);
                let backed = self.b.ins().iadd(backed, tail);
                self.b.ins().store(self.flags, backed, self.frame, BACKED);
                let over = self.b.ins().icmp(IntCC::UnsignedGreaterThan, backed, self.len);
                self.b.ins().brif(over, self.far, &[], near, &[]);
                self.b.switch_to_block(near);
                self.b.def_var(self.i, end);
                let kind = self.b.use_var(self.best_kind);
                let calls: Vec<_> = (0..kinds).map(|kind| self.b.func.dfg.block_call(self.units[u].tok[kind], &[])).collect();
                let default = self.b.func.dfg.block_call(self.broken, &[]);
                let table = self.b.create_jump_table(JumpTableData::new(default, &calls));
                let index = self.b.ins().ireduce(types::I32, kind);
                self.b.ins().br_table(index, table);
            }
            Of::Gap => {
                self.b.def_var(self.i, end);
                self.b.ins().jump(self.modes[m].top, &[]);
            }
            Of::One(k) => self.record(m, k, end),
        }
        self.b.switch_to_block(none);
        match of {
            Of::Tokens => {
                self.b.ins().jump(self.refused, &[]);
            }
            // No whitespace here: a token.
            Of::Gap => {
                let c = self.reread();
                let from = self.b.use_var(self.start);
                self.b.def_var(self.i, from);
                self.b.ins().jump(self.modes[m].tdisp, &[BlockArg::Value(c)]);
            }
            Of::One(k) => {
                self.b.ins().jump(self.modes[m].begin[k + 1], &[]);
            }
        }

        for s in 0..a.first_final().min(a.states()) {
            self.b.switch_to_block(self.units[u].enter[s]);
            match s {
                // The dead state is no block's target.
                0 => {
                    self.b.ins().jump(self.broken, &[]);
                }
                _ => self.state(u, s),
            }
        }
    }

    fn mode(&mut self, m: usize) {
        self.b.switch_to_block(self.modes[m].top);
        self.top(m);
        self.b.switch_to_block(self.modes[m].disp);
        let c = self.b.block_params(self.modes[m].disp)[0];
        self.dispatch(m, c);
        // A token alone, the whitespace's automaton having found none.
        self.b.switch_to_block(self.modes[m].tdisp);
        let c = self.b.block_params(self.modes[m].tdisp)[0];
        let at = self.b.use_var(self.i);
        self.b.def_var(self.start, at);
        let next = self.b.ins().iadd_imm_s(at, 1);
        self.b.def_var(self.i, next);
        let to: [To; 256] = std::array::from_fn(|byte| self.first(m, byte));
        self.fan(c, &to, &[true; 256]);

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

        for u in self.modes[m].tokens.clone().into_iter().chain(self.modes[m].gap) {
            self.unit(u);
        }

        // Tokens apart: each kind's run from `start`, then the longest.
        let kinds = self.modes[m].emit.len();
        for k in 0..kinds {
            self.b.switch_to_block(self.modes[m].begin[k]);
            if k == 0 {
                let from = self.b.use_var(self.start);
                self.b.def_var(self.ap_end, from);
                let zero = self.b.ins().iconst(types::I64, 0);
                self.b.def_var(self.ap_kind, zero);
            }
            let from = self.b.use_var(self.start);
            self.b.def_var(self.best_end, from);
            let c = self.reread();
            let from = self.b.use_var(self.start);
            let next = self.b.ins().iadd_imm_s(from, 1);
            self.b.def_var(self.i, next);
            let u = self.modes[m].tokens[k];
            let start = self.aut(u).start();
            let to: [To; 256] = std::array::from_fn(|byte| self.led(u, start, byte));
            self.fan(c, &to, &[true; 256]);
        }
        if kinds > 0 {
            self.b.switch_to_block(self.modes[m].begin[kinds]);
            let (some, most, from) = (self.b.create_block(), self.b.use_var(self.ap_end), self.b.use_var(self.start));
            let any = self.b.ins().icmp(IntCC::UnsignedGreaterThan, most, from);
            self.b.ins().brif(any, some, &[], self.refused, &[]);
            self.b.switch_to_block(some);
            self.b.def_var(self.i, most);
            let kind = self.b.use_var(self.ap_kind);
            let calls: Vec<_> = (0..kinds).map(|kind| self.b.func.dfg.block_call(self.modes[m].emit[kind], &[])).collect();
            let default = self.b.func.dfg.block_call(self.broken, &[]);
            let table = self.b.create_jump_table(JumpTableData::new(default, &calls));
            let index = self.b.ins().ireduce(types::I32, kind);
            self.b.ins().br_table(index, table);
            for kind in 0..kinds {
                self.b.switch_to_block(self.modes[m].emit[kind]);
                self.token(m, kind, None);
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
        let [bytes, len, kinds, spans, room, stack, stack_room, pos, count, sp, ign_end] =
            [BYTES, LEN, KINDS, SPANS, ROOM, STACK, STACK_ROOM, POS, COUNT, SP, IGN_END].map(|at| b.ins().load(types::I64, flags, frame, at));
        // The words the ways read, the first of them kept in registers.
        let mut pool = Pool::default();
        let mut wanted: Vec<u64> = Vec::new();
        for m in 0..ir.modes() {
            let (mode, ws) = (ir.mode(m), ir.mode(m).whitespace());
            let spaces = (0..256u64).filter(|byte| ws[*byte as usize]).map(|byte| byte * LO);
            let ways = mode.tables().all().iter().chain(mode.gap()).flat_map(|a| (1..a.first_final()).filter_map(|s| a.way(s))).flat_map(|way| words_of(&way.search()));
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
        let [i, start, count_var, sp_var, best_kind, best_end, ap_kind, ap_end, ign_end_var] = [(); 9].map(|()| b.declare_var(types::I64));
        let zero = b.ins().iconst(types::I64, 0);
        for (var, value) in [(i, pos), (start, pos), (count_var, count), (sp_var, sp), (best_kind, zero), (best_end, zero), (ap_kind, zero), (ap_end, zero), (ign_end_var, ign_end)] {
            b.def_var(var, value);
        }
        let [done, full, stack_full, refused, popped, broken, far, resume] = [(); 8].map(|()| b.create_block());
        let mut units: Vec<Unit> = Vec::new();
        let mut unit = |b: &mut FunctionBuilder, mode: usize, of: Of| {
            let a = automaton_of(ir, mode, of);
            let tokc: Vec<Block> = (0..kinds_of(a)).map(|_| b.create_block()).collect();
            for block in &tokc {
                b.append_block_param(*block, types::I64);
            }
            units.push(Unit {
                mode,
                of,
                enter: (0..a.first_final().min(a.states())).map(|_| b.create_block()).collect(),
                tok: (0..kinds_of(a)).map(|_| b.create_block()).collect(),
                tokc,
                dead: b.create_block(),
            });
            units.len() - 1
        };
        let modes: Vec<ModeBlocks> = (0..ir.modes())
            .map(|m| {
                let mode = ir.mode(m);
                let ws = mode.whitespace();
                let [disp, tdisp] = [(); 2].map(|()| {
                    let block = b.create_block();
                    b.append_block_param(block, types::I64);
                    block
                });
                let (tokens, apart): (Vec<usize>, usize) = match mode.tables() {
                    Tables::Merged(_) => (vec![unit(&mut b, m, Of::Tokens)], 0),
                    Tables::Apart(all) => ((0..all.len()).map(|k| unit(&mut b, m, Of::One(k))).collect(), all.len()),
                };
                let gap = mode.gap().map(|_| unit(&mut b, m, Of::Gap));
                // Whitespace of many bytes is one block.
                let many = (ws.iter().filter(|is| **is).count() > SPACES).then(|| b.create_block());
                ModeBlocks {
                    top: b.create_block(),
                    disp,
                    tdisp,
                    ws: (0..256).map(|byte| ws[byte].then(|| many.unwrap_or_else(|| b.create_block()))).collect(),
                    tokens,
                    gap,
                    begin: (0..apart + usize::from(apart > 0)).map(|_| b.create_block()).collect(),
                    emit: (0..apart).map(|_| b.create_block()).collect(),
                }
            })
            .collect();
        let any_ignored = ignored.iter().any(|&b| b);
        let has_stack = ir.modes() > 1
            || (0..ir.modes()).any(|m| {
                let mode = ir.mode(m);
                (0..mode.kinds()).any(|local| ir.then_in(m, mode.flat_kind(local)) != Transition::Stay)
            });
        let mut return_modes: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); ir.modes()];
        if ir.modes() > 0 {
            return_modes[0].insert(usize::MAX);
        }
        for src in 0..ir.modes() {
            let mode = ir.mode(src);
            for local in 0..mode.kinds() {
                if let Transition::Push(dst) = ir.then_in(src, mode.flat_kind(local)) {
                    return_modes[dst].insert(src);
                }
            }
        }
        if has_stack {
            let mut changed = true;
            while changed {
                changed = false;
                for src in 0..ir.modes() {
                    let callers: Vec<usize> = return_modes[src].iter().copied().collect();
                    let mode = ir.mode(src);
                    for local in 0..mode.kinds() {
                        if let Transition::Goto(dst) = ir.then_in(src, mode.flat_kind(local)) {
                            for &c in &callers {
                                if return_modes[dst].insert(c) {
                                    changed = true;
                                }
                            }
                        }
                    }
                }
            }
        }
        let pop_target: Vec<Option<usize>> = return_modes
            .iter()
            .map(|set| {
                if set.len() == 1 {
                    let only = *set.iter().next().unwrap();
                    (only != usize::MAX).then_some(only)
                } else {
                    None
                }
            })
            .collect();
        let mut g = Gen {
            b,
            ir,
            ignored,
            any_ignored,
            has_stack,
            threaded: ir.kinds() <= THREADED,
            pop_target,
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
            ap_kind,
            ap_end,
            ign_end: ign_end_var,
            frame,
            done,
            full,
            stack_full,
            refused,
            popped,
            broken,
            far,
            resume,
            modes,
            units,
        };
        g.b.ins().jump(resume, &[]);
        // `resume`: the mode on top of the stack, read inside the stack
        // and gone to if it is a mode.
        g.b.switch_to_block(resume);
        if !has_stack {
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
        for (block, code, at) in [(done, DONE, i), (full, FULL, start), (stack_full, STACK_FULL, start), (refused, REFUSED, start), (popped, POPPED, start), (broken, BROKEN, start), (far, FAR, start)] {
            g.b.switch_to_block(block);
            for (field, var) in [(POS, at), (COUNT, count_var)] {
                let value = g.b.use_var(var);
                g.b.ins().store(flags, value, frame, field);
            }
            if has_stack {
                let value = g.b.use_var(sp_var);
                g.b.ins().store(flags, value, frame, SP);
            }
            if g.any_ignored {
                let value = g.b.use_var(ign_end_var);
                g.b.ins().store(flags, value, frame, IGN_END);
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
