//! A back end of the IR: a lexer's automata and the walk of a grammar's
//! tables compiled with Cranelift while a program runs.
//!
//! A handle built with [`Cranelift`] lexes and walks by code. Its scan
//! (`scan.rs`) is one function of all the lexer's modes: a state is a
//! block, a token's first byte jumps by a table, a string's body and a
//! number's digits are passed by words. Its walk is of blocks where the
//! interpreter's is of cells (`parso_core::ir_walk`): a state branches
//! on the token it is shown, a shift is a jump to the state it leads
//! to, and a reduction reads the state under its rule and jumps by it.
//!
//! ```
//! use parso_dsl::{handle::Handle, text};
//! use parso_jit_cranelift::Cranelift;
//! use std::sync::Arc;
//!
//! let parser = text::parser(r#"sum {
//!     ws  = [' '];
//!     Num = ['0'..='9']+;
//!     start expr;
//!     rule expr { left { expr "+" expr = "add" } Num = "num" }
//! }"#).unwrap();
//! let handle = Handle::build(&parser).unwrap().with_backend(Arc::new(Cranelift::new()));
//! // Off aarch64/x86_64 Linux and macOS the back end declines and `declined` says why;
//! // the handle then runs the interpreter, with the same results.
//! println!("declined: {:?}", handle.declined());
//! assert!(handle.parse("1 + 2 + 3").is_ok());
//! assert!(handle.parse("1 +").is_err());
//! ```
//!
//! It compiles for `aarch64`/`x86_64` Linux and macOS and declines elsewhere, the handle
//! then lexing and walking by the interpreter. A lexer with a token or
//! whitespace that may be no bytes, or of more states than are compiled,
//! is declined, and its handle lexes by the interpreter and walks by
//! code; whitespace that is an automaton and a mode past the cap of
//! merged states, a token's automaton apart, are compiled.
//! A process of the hardened runtime, which maps code another way, is
//! not served. With `PARSO_JIT_DUMP` a file's name, what is compiled is
//! listed there with its size.
//!
//! # What the `unsafe` here rests on
//!
//! This is the one crate of parso that does not forbid `unsafe`, and
//! it has 14 `unsafe` blocks (plus one `unsafe fn`, `Guard::close`).
//! For the walk, the structured walk, and the scan each: the
//! pointer to the code is made a function, the function is called, and
//! the vectors written are closed. Once for both: a vector closed is
//! made as long as what was written, the words past it read back in the
//! checked mode (`Guard::close`), and the code is freed. Each says
//! what it rests on.
//!
//! The code is a leaf: it calls nothing and traps nowhere. The walk
//! reads the kinds it is given below their count, and writes a stack of
//! states and the tape below the room it is told each has. The scan
//! reads the input below its length, and writes the kinds, the spans
//! and a stack of modes below the room it is told each has. Every such
//! access has its compare in the code, so no table of an IR is trusted
//! for where memory is touched, only for what is lexed and parsed. At
//! the end of a buffer the code stops and says which was full, and is
//! gone on with from where it stopped: the walk from the state on top
//! of its stack, a step asking for all the room it takes before it does
//! any of it, and the scan from the token it stopped at. The walk
//! stops, too, at the end of what it is given where no end of input is
//! said to follow, which is how a refused input's error is said from
//! its stack. [`Cranelift::checked`] is the mode that does not take
//! this on trust: Cranelift's verifier, words past each buffer held to
//! what they were, and every scan and walk held to the interpreter's.

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{AbiParam, Block, BlockArg, InstBuilder, JumpTableData, MemFlagsData, Value, types};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Linkage, Module, default_libcall_names};
use parso_core::ir::{CompiledScan, LexIr};
use parso_core::ir_walk::{Backend, Cell, CompiledWalk, Declined, Interp, Landing, ParseIr};
use parso_core::lr::{Col, Nt, RuleId};
use parso_core::tape::Reduction;
use parso_core::walk_ir::{SccKind, WalkIr};
use std::collections::HashMap;
use std::mem::offset_of;
use std::sync::{Arc, Mutex};

mod scan;
mod walk_ir;

// The code writes a reduction where Rust reads one.
const _: () = assert!(
    std::mem::size_of::<Reduction>() == 8 && std::mem::offset_of!(Reduction, rule) == 0 && std::mem::offset_of!(Reduction, end) == 4
);

/// What the walk is handed and hands back. It reads `kinds` below
/// `count`, writes `stack` below `stack_room` states and `tape` below
/// `tape_room` reductions, and leaves where it stopped: `pos`, the
/// token it is at, `sp`, the states on the stack, and `tp`, the
/// reductions written. `end` is 1 where the end of input follows the
/// kinds, and 0 where the walk stops at them. It is gone on with from
/// the state on top of the stack, shown the token at `pos`.
#[repr(C)]
struct Frame {
    kinds: *const u32,
    count: usize,
    stack: *mut u32,
    stack_room: usize,
    tape: *mut Reduction,
    tape_room: usize,
    pos: usize,
    sp: usize,
    tp: usize,
    end: usize,
}

/// Whether this back end compiles native code on the current target
/// (`aarch64` or `x86_64` on Linux or macOS). On other targets
/// [`Cranelift`] declines and handles fall back to the interpreter.
pub const SUPPORTED: bool = cfg!(all(
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(target_os = "linux", target_os = "macos"),
));

// Each field is a word, read and written by the code at its offset.
#[cfg(all(any(target_arch = "aarch64", target_arch = "x86_64"), any(target_os = "linux", target_os = "macos")))]
const _: () = assert!(std::mem::size_of::<usize>() == 8 && std::mem::size_of::<Frame>() == 10 * 8);
const KINDS: i32 = offset_of!(Frame, kinds) as i32;
const COUNT: i32 = offset_of!(Frame, count) as i32;
const STACK: i32 = offset_of!(Frame, stack) as i32;
const STACK_ROOM: i32 = offset_of!(Frame, stack_room) as i32;
const TAPE: i32 = offset_of!(Frame, tape) as i32;
const TAPE_ROOM: i32 = offset_of!(Frame, tape_room) as i32;
const POS: i32 = offset_of!(Frame, pos) as i32;
const SP: i32 = offset_of!(Frame, sp) as i32;
const TP: i32 = offset_of!(Frame, tp) as i32;
const END: i32 = offset_of!(Frame, end) as i32;

/// `(frame)` to how it stopped.
type Code = unsafe extern "C" fn(*mut Frame) -> i64;

/// Taken, to the end of input.
pub(crate) const DONE: i64 = 0;
/// A step wants room the stack or the tape has not: nothing of it is
/// done, and the walk is gone on with from it.
pub(crate) const STACK_FULL: i64 = 1;
pub(crate) const TAPE_FULL: i64 = 2;
/// The token at `pos` refused.
pub(crate) const REFUSED: i64 = 3;
/// The stack had fewer states than a rule takes off: the tables are no
/// tables of a grammar. Not met of an IR that holds, which every IR
/// compiled is: a panic.
pub(crate) const BROKEN: i64 = 4;
/// Every kind taken and no end after them.
const MORE: i64 = 5;

/// A state has at most this many tokens it takes for them to be asked
/// one by one; with more it jumps by a table.
pub(crate) const CHAIN: usize = 3;

/// What stands past a buffer in the checked mode.
pub(crate) const CANARY: u32 = 0xC0DE_CAFE;
pub(crate) const CANARIES: usize = 8;

/// The back end. `Cranelift::new()` for use; [`Cranelift::checked`] to
/// hold it to the interpreter as it runs.
#[derive(Clone, Copy, Debug, Default)]
pub struct Cranelift {
    checked: bool,
}

impl Cranelift {
    pub fn new() -> Cranelift {
        Cranelift { checked: false }
    }

    /// The back end checking itself: Cranelift's verifier on as it
    /// compiles, words past each buffer held to what they were after
    /// every call, and every scan's tokens and every walk's answer and
    /// tape held to the interpreter's. A scan begins with room for two
    /// tokens and one mode, so it is stopped and gone on with. A
    /// difference is a panic.
    pub fn checked() -> Cranelift {
        Cranelift { checked: true }
    }
}

/// What the walk and the scan ask before they compile: a machine
/// compiled for, and an IR that holds.
fn gate(verify: impl FnOnce() -> Result<(), String>) -> Result<(), Declined> {
    if !SUPPORTED {
        return Err(Declined("the Cranelift back end compiles for aarch64/x86_64 Linux and macOS".to_string()));
    }
    verify().map_err(|why| Declined(format!("the IR does not hold: {why}")))
}

impl Backend for Cranelift {
    fn walk(&self, ir: &ParseIr, col_of: &[u32]) -> Result<Arc<dyn CompiledWalk>, Declined> {
        gate(|| ir.verify())?;
        let (module, code) = compile(ir, col_of, self.checked).map_err(Declined)?;
        let reference = match self.checked {
            true => Some(Interp.walk(ir, col_of)?),
            false => None,
        };
        Ok(Arc::new(Compiled { code, _memory: module, initial: ir.initial() as u32, reference }))
    }

    fn wants_walk_ir(&self) -> bool {
        true
    }

    fn walk_structured(
        &self,
        walk_ir: &WalkIr,
        ir: &ParseIr,
        col_of: &[u32],
    ) -> Result<Arc<dyn CompiledWalk>, Declined> {
        gate(|| {
            walk_ir.verify()?;
            ir.verify()
        })?;
        if walk_ir.nts[walk_ir.start as usize].scc_kind == SccKind::LrSubwalk
            && !walk_ir.rules.iter().skip(1).any(|r| r.silent)
        {
            return self.walk(ir, col_of);
        }
        walk_ir::walk_structured(walk_ir, ir, col_of, self.checked)
    }

    fn scan(&self, ir: &Arc<LexIr>, ignored: &[bool]) -> Result<Arc<dyn CompiledScan>, Declined> {
        scan::scan(ir, ignored, self.checked)
    }
}

/// The memory code is in, freed with what holds it.
pub(crate) struct Memory(Mutex<Option<JITModule>>);

impl Memory {
    fn new(module: JITModule) -> Memory {
        Memory(Mutex::new(Some(module)))
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        if let Some(module) = self.0.get_mut().ok().and_then(Option::take) {
            // SAFETY: the code is called only by the walk or the scan
            // that holds this, in a call that borrows it; it is being
            // dropped, so no call is running and none comes after, and
            // its pointer to the code is not read again.
            unsafe { module.free_memory() }
        }
    }
}

/// A module to compile into, for this machine.
pub(crate) fn module(verify: bool) -> Result<JITModule, String> {
    let mut flags = settings::builder();
    // cranelift-jit requires `is_pic = true` on x86_64 (for GOT-relative
    // symbol addresses) and `false` elsewhere.
    let is_pic = if cfg!(target_arch = "x86_64") { "true" } else { "false" };
    for (name, value) in [
        ("opt_level", "speed"),
        ("use_colocated_libcalls", "false"),
        ("is_pic", is_pic),
        ("enable_verifier", if verify { "true" } else { "false" }),
        // What the code jumps and reads by is a lexer's kinds or an
        // input's bytes of the same process, into its own tables.
        ("enable_table_access_spectre_mitigation", "false"),
        ("enable_heap_access_spectre_mitigation", "false"),
        ("unwind_info", "false"),
        ("enable_probestack", "false"),
    ] {
        flags.set(name, value).map_err(|e| e.to_string())?;
    }
    let isa = cranelift_native::builder().map_err(str::to_string)?.finish(settings::Flags::new(flags)).map_err(|e| e.to_string())?;
    Ok(JITModule::new(JITBuilder::with_isa(isa, default_libcall_names())))
}

/// The function compiled into the module and made code: where it is.
/// With `PARSO_JIT_DUMP` a file's name, its size and Cranelift's
/// listing of it are added to the file.
pub(crate) fn define(module: &mut JITModule, id: cranelift_module::FuncId, ctx: &mut cranelift_codegen::Context, what: &str) -> Result<*const u8, String> {
    let dump = std::env::var_os("PARSO_JIT_DUMP");
    ctx.set_disasm(dump.is_some());
    module.define_function(id, ctx).map_err(|e| format!("{e:?}"))?;
    if let (Some(to), Some(code)) = (dump, ctx.compiled_code()) {
        use std::io::Write;
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(to) {
            let _ = writeln!(file, "; {what}: {} bytes\n{}", code.code_info().total_size, code.vcode.as_deref().unwrap_or("no listing"));
        }
    }
    module.clear_context(ctx);
    module.finalize_definitions().map_err(|e| e.to_string())?;
    Ok(module.get_finalized_function(id))
}

/// The buffers a call of the code writes, the walk's and the scan's: a
/// vector's room after what it has, and in the checked mode `CANARIES`
/// words past each, held to what they were after the call.
#[derive(Clone, Copy)]
pub(crate) struct Guard(pub(crate) usize);

impl Guard {
    pub(crate) fn of(checked: bool) -> Guard {
        Guard(if checked { CANARIES } else { 0 })
    }

    /// Where the code writes a vector's items from `from`, `written` of
    /// them there already: `room` reserved from `from`, the canaries past.
    pub(crate) fn open<T: Copy>(self, v: &mut Vec<T>, written: usize, room: usize, canary: T) -> *mut T {
        let from = v.len() - written;
        v.reserve(room - written + self.0);
        let spare = v.spare_capacity_mut();
        for slot in &mut spare[room - written..room - written + self.0] {
            slot.write(canary);
        }
        // SAFETY: `from <= v.len() <= v.capacity()`, so deriving from `v.as_mut_ptr()`
        // keeps full allocation provenance covering `[from..from + room + self.0]`.
        unsafe { v.as_mut_ptr().add(from) }
    }

    /// The vector as long as the code wrote it, `count` items from
    /// `from`, the canaries past its room held to what they were.
    ///
    /// # Safety
    /// `at` is what [`Guard::open`] gave of `v` with this `room`, `v` not
    /// touched since, and the code wrote each item from where it was
    /// opened to `count`, whole and below `room`.
    pub(crate) unsafe fn close<T: Copy + PartialEq>(self, v: &mut Vec<T>, at: *mut T, from: usize, count: usize, room: usize, canary: T, what: &str) {
        // SAFETY: the words past the room were written by `open` and are
        // inside what it reserved; the items to `count` were written by
        // the code, the caller says, below the room reserved.
        unsafe {
            assert!(std::slice::from_raw_parts(at.add(room), self.0).iter().all(|word| *word == canary), "the compiled {what} wrote past its room");
            v.set_len(from + count);
        }
    }

    /// A stack's room, the canaries past it.
    pub(crate) fn open_stack(self, stack: &mut Vec<u32>) -> usize {
        let room = stack.len();
        stack.resize(room + self.0, CANARY);
        room
    }

    pub(crate) fn close_stack(self, stack: &mut Vec<u32>, room: usize, what: &str) {
        assert!(stack[room..].iter().all(|word| *word == CANARY), "the compiled {what} wrote past its stack");
        stack.truncate(room);
    }
}

/// A walk compiled, and the memory its code is in.
struct Compiled {
    code: Code,
    _memory: Memory,
    initial: u32,
    /// The interpreter, in the checked mode.
    reference: Option<Arc<dyn CompiledWalk>>,
}

impl Compiled {
    /// The code run over `kinds` from the start, gone on with where a
    /// buffer was full: how it stopped, the token it stopped at and the
    /// stack, the reductions after what `tape` had.
    fn run(&self, kinds: &[u32], tape: &mut Vec<Reduction>, end: bool) -> (i64, usize, Vec<u32>) {
        let from = tape.len();
        let checked = self.reference.is_some();
        let guard = Guard::of(checked);
        // A stack of some depth, and two reductions a token; the checked
        // mode begins with room for one of each, so the code is stopped
        // and gone on with.
        let mut stack: Vec<u32> = vec![0; if checked { 1 } else { 256 }];
        stack[0] = self.initial;
        let mut room = if checked { 1 } else { kinds.len().saturating_mul(2).saturating_add(64) };
        let mut frame =
            Frame { kinds: kinds.as_ptr(), count: kinds.len(), stack: std::ptr::null_mut(), stack_room: 0, tape: std::ptr::null_mut(), tape_room: 0, pos: 0, sp: 1, tp: 0, end: end as usize };
        let canary = Reduction { rule: RuleId(CANARY as u16), end: CANARY };
        loop {
            let stack_room = guard.open_stack(&mut stack);
            frame.tape = guard.open(tape, frame.tp, room, canary);
            (frame.tape_room, frame.stack, frame.stack_room) = (room, stack.as_mut_ptr(), stack_room);
            let written = frame.tp;
            // SAFETY: the code was compiled for this signature and is
            // alive, `self` holding its memory. `kinds` is read below
            // `count`, a compare before each load (`fetch`, `resume`).
            // `tape` is the vector's from `from`, its length being that
            // and `tp` more, set below after each call, and has `room`
            // reductions reserved; a step that writes asks first that
            // all it writes is below `room` (`step`). `stack` has
            // `stack_room` states, all written; a state is read and
            // written below that, a step that pushes asking for room
            // first and a goto asking that the state under its rule is
            // inside the stack and one above it too (`goto`). The frame
            // is this one's; where the code does not store `pos`, `sp` or
            // `tp` they stay as set, inside what they bound.
            let code = unsafe { (self.code)(&mut frame) };
            assert!(code != BROKEN, "the compiled walk took more states off its stack than it had, of an IR that holds");
            assert!(frame.tp >= written && frame.tp <= room && frame.sp >= 1 && frame.sp <= stack_room && frame.pos <= kinds.len());
            guard.close_stack(&mut stack, stack_room, "walk");
            // SAFETY: the code wrote the reductions from `written` to
            // `tp`, each whole, below `room`, into what `open` gave.
            unsafe { guard.close(tape, frame.tape, from, frame.tp, room, canary, "walk") };
            match code {
                STACK_FULL => stack.resize(stack_room * 2, 0),
                // A step writes 256 reductions at most. The checked
                // mode gives one more each time, so that a step that
                // writes a chain of rules fits after as many stops as
                // it writes.
                TAPE_FULL => room = if checked { room + 1 } else { frame.tp + room.max(256) },
                stopped => {
                    stack.truncate(frame.sp);
                    return (stopped, frame.pos, stack);
                }
            }
        }
    }
}

impl CompiledWalk for Compiled {
    fn walk(&self, kinds: &[u32], tape: &mut Vec<Reduction>) -> Result<(), usize> {
        if kinds.len() > u32::MAX as usize {
            return Err(u32::MAX as usize);
        }
        let from = tape.len();
        let (code, pos, _) = self.run(kinds, tape, true);
        // Given the end, the walk stops at it or at the token refused.
        let answer = if code == DONE { Ok(()) } else { Err(pos) };
        if let Some(reference) = &self.reference {
            let mut theirs = tape[..from].to_vec();
            let want = reference.walk(kinds, &mut theirs);
            assert_eq!(answer, want, "the compiled walk and the interpreter answer apart");
            assert!(answer.is_err() || *tape == theirs, "the compiled walk and the interpreter write apart");
        }
        answer
    }

    fn stack(&self, kinds: &[u32]) -> Option<Vec<u32>> {
        if kinds.len() > u32::MAX as usize {
            return None;
        }
        let (code, _, stack) = self.run(kinds, &mut Vec::new(), false);
        let stack = (code == MORE).then_some(stack);
        if let Some(reference) = &self.reference {
            assert_eq!(stack, reference.stack(kinds), "the compiled walk and the interpreter stop apart");
        }
        stack
    }
}

struct Cx {
    flags: MemFlagsData,
    frame: Value,
    pos: Variable,
    tp: Variable,
}

/// A reduction written at `tp`, below the tape's room by the compare
/// the step it is of made first (`step`).
fn write(b: &mut FunctionBuilder, cx: &Cx, rule: u16) {
    let tp = b.use_var(cx.tp);
    let at = b.ins().ishl_imm_u(tp, 3);
    let tape = b.ins().load(types::I64, cx.flags, cx.frame, TAPE);
    let addr = b.ins().iadd(tape, at);
    let rule = b.ins().iconst(types::I16, rule as i64);
    b.ins().store(cx.flags, rule, addr, 0);
    let pos = b.use_var(cx.pos);
    b.ins().istore32(cx.flags, pos, addr, 4);
    let tp = b.ins().iadd_imm_s(tp, 1);
    b.def_var(cx.tp, tp);
}

/// The walk of `ir` as code: the module that holds it and the function.
/// Every access to memory is here with its compare: `step` before a
/// step pushes a state or writes a reduction, `goto` before the state
/// under a rule is read and the one it goes to is pushed, `fetch` and
/// `resume` before a kind is read, and `resume` before the top of the
/// stack is.
fn compile<'a>(ir: &'a ParseIr, col_of: &[u32], verify: bool) -> Result<(Memory, Code), String> {
    let (states, nts, eof_col) = (ir.states(), ir.nonterminals(), ir.cols() - 1);
    if states.saturating_mul(col_of.len().saturating_add(1)) > (1 << 20) {
        return Err("the jump tables are larger than are compiled".to_string());
    }
    // A kind as the code is shown it, and one more: the end of input,
    // shown as `end_kind`, past every kind a `u32` is, so that no kind
    // read is taken as the end; its low word is `eof`, its place in a
    // table.
    let eof = col_of.len();
    let end_kind = 1i64 << 32 | eof as i64;
    let cell = |s: usize, kind: usize| match if kind == eof { eof_col } else { col_of[kind] as usize } {
        col if col > eof_col || (col == eof_col && kind != eof) => Cell::Refuse,
        col => ir.cell(s, Col(col as u32)),
    };
    // The most rules a goto by a nonterminal writes.
    let most: Vec<usize> = (0..nts).map(|nt| (0..states).filter_map(|under| ir.goto(under, Nt(nt as u32))).map(|to| to.rules.len()).max().unwrap_or(0)).collect();

    let mut module = module(verify)?;
    let mut sig = module.make_signature();
    sig.params.push(AbiParam::new(types::I64));
    sig.returns.push(AbiParam::new(types::I64));
    let id = module.declare_function("walk", Linkage::Local, &sig).map_err(|e| e.to_string())?;
    let mut ctx = module.make_context();
    ctx.func.signature = sig;
    let mut fctx = FunctionBuilderContext::new();
    {
        let mut b = FunctionBuilder::new(&mut ctx.func, &mut fctx);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let frame = b.block_params(entry)[0];
        let flags = MemFlagsData::new().with_notrap();
        // The frame, read once.
        let fields: Vec<Value> = (0..std::mem::size_of::<Frame>() as i32).step_by(8).map(|at| b.ins().load(types::I64, flags, frame, at)).collect();
        let field = |_b: &mut FunctionBuilder, at: i32| fields[at as usize / 8];
        let [kinds_at, count, stack, stack_room, tape_room] = [KINDS, COUNT, STACK, STACK_ROOM, TAPE_ROOM];
        let [pos0, sp0, tp0] = [POS, SP, TP].map(|at| field(&mut b, at));
        let [pos, sp, tp] = [(); 3].map(|()| b.declare_var(types::I64));
        for (var, value) in [(pos, pos0), (sp, sp0), (tp, tp0)] {
            b.def_var(var, value);
        }
        let [stack_full, tape_full, broken, refused, done, more, resume] = [(); 7].map(|()| b.create_block());
        let cx = Cx { flags, frame, pos, tp };
        // A state with the token it is shown, a kind or `eof`.
        let state: Vec<Block> = (0..states).map(|_| b.create_block()).collect();
        // A state pushed after a goto, shown the token it was come to
        // with; and pushed after a shift, shown the next.
        let push: Vec<Block> = (0..states).map(|_| b.create_block()).collect();
        let fetch: Vec<Block> = (0..states).map(|_| b.create_block()).collect();
        // A nonterminal gone on by, from the state on top.
        let goto: Vec<Block> = (0..nts).map(|_| b.create_block()).collect();
        for block in state.iter().chain(&push).chain(&goto) {
            b.append_block_param(*block, types::I64);
        }
        b.ins().jump(resume, &[]);

        // `resume`: the state on top of the stack, read inside it and
        // taken off, to be pushed again and shown the token at `pos`.
        b.switch_to_block(resume);
        let (ok, top) = (b.create_block(), b.use_var(sp));
        let top = b.ins().iadd_imm_s(top, -1);
        let room = field(&mut b, stack_room);
        let inside = b.ins().icmp(IntCC::UnsignedLessThan, top, room);
        b.ins().brif(inside, ok, &[], broken, &[]);
        b.switch_to_block(ok);
        b.def_var(sp, top);
        let at = b.ins().ishl_imm_u(top, 2);
        let base = field(&mut b, stack);
        let addr = b.ins().iadd(base, at);
        let on_top = b.ins().load(types::I32, flags, addr, 0);
        let calls: Vec<_> = fetch.iter().map(|block| b.func.dfg.block_call(*block, &[])).collect();
        let default = b.func.dfg.block_call(broken, &[]);
        let table = b.create_jump_table(JumpTableData::new(default, &calls));
        b.ins().br_table(on_top, table);

        for s in 0..states {
            for (block, shifted) in [(push[s], false), (fetch[s], true)] {
                b.switch_to_block(block);
                // A state is stored at `sp`, below the stack's room by
                // the compare of the step, the goto or `resume` that came
                // here.
                let top = b.use_var(sp);
                let at = b.ins().ishl_imm_u(top, 2);
                let base = field(&mut b, stack);
                let addr = b.ins().iadd(base, at);
                let id = b.ins().iconst(types::I32, s as i64);
                b.ins().store(flags, id, addr, 0);
                let top = b.ins().iadd_imm_s(top, 1);
                b.def_var(sp, top);
                if shifted {
                    // The token at `pos`, read below the count; at the
                    // count the end of input, or a stop where none
                    // follows.
                    let [read, past, ended] = [(); 3].map(|()| b.create_block());
                    let at = b.use_var(pos);
                    let kinds = field(&mut b, count);
                    let more_kinds = b.ins().icmp(IntCC::UnsignedLessThan, at, kinds);
                    b.ins().brif(more_kinds, read, &[], past, &[]);
                    b.switch_to_block(read);
                    let at = b.ins().ishl_imm_u(at, 2);
                    let base = field(&mut b, kinds_at);
                    let addr = b.ins().iadd(base, at);
                    let kind = b.ins().uload32(flags, addr, 0);
                    b.ins().jump(state[s], &[BlockArg::Value(kind)]);
                    b.switch_to_block(past);
                    let end = field(&mut b, END);
                    b.ins().brif(end, ended, &[], more, &[]);
                    b.switch_to_block(ended);
                    let kind = b.ins().iconst(types::I64, end_kind);
                    b.ins().jump(state[s], &[BlockArg::Value(kind)]);
                } else {
                    let shown = b.block_params(block)[0];
                    b.ins().jump(state[s], &[BlockArg::Value(shown)]);
                }
            }
        }

        // The landings of gotos, one a state under and a nonterminal.
        let mut landings: HashMap<(usize, usize), Block> = HashMap::new();
        for nt in 0..nts {
            for under in 0..states {
                if let Some(Landing { state: to, rules }) = ir.goto(under, Nt(nt as u32)) {
                    let block = b.create_block();
                    b.append_block_param(block, types::I64);
                    landings.insert((under, nt), block);
                    b.switch_to_block(block);
                    let shown = b.block_params(block)[0];
                    for rule in rules {
                        write(&mut b, &cx, *rule);
                    }
                    b.ins().jump(push[to], &[BlockArg::Value(shown)]);
                }
            }
            b.switch_to_block(goto[nt]);
            let shown = b.block_params(goto[nt])[0];
            // `goto`: the state under a rule is read at `sp - 1` and the
            // one gone to stored at `sp`, so `1 <= sp < room`; a top a
            // rule took too much off is past it, the top being unsigned.
            let (ok, top) = (b.create_block(), b.use_var(sp));
            let room = field(&mut b, stack_room);
            let below_room = b.ins().iadd_imm_s(room, -1);
            let top = b.ins().iadd_imm_s(top, -1);
            let inside = b.ins().icmp(IntCC::UnsignedLessThan, top, below_room);
            b.ins().brif(inside, ok, &[], broken, &[]);
            b.switch_to_block(ok);
            let at = b.ins().ishl_imm_u(top, 2);
            let base = field(&mut b, stack);
            let addr = b.ins().iadd(base, at);
            let under = b.ins().load(types::I32, flags, addr, 0);
            let calls: Vec<_> = (0..states)
                .map(|under| match landings.get(&(under, nt)) {
                    Some(block) => b.func.dfg.block_call(*block, &[BlockArg::Value(shown)]),
                    None => b.func.dfg.block_call(push[0], &[BlockArg::Value(shown)]),
                })
                .collect();
            let default = b.func.dfg.block_call(refused, &[]);
            let table = b.create_jump_table(JumpTableData::new(default, &calls));
            b.ins().br_table(under, table);
        }

        // `step`: room for what a step pushes and writes, asked before
        // anything of it is done, so a step that has none is stopped
        // and is gone on with from the state it is of.
        let step = |b: &mut FunctionBuilder, pushes: bool, writes: usize| {
            if pushes {
                let ok = b.create_block();
                let top = b.use_var(sp);
                let room = field(b, stack_room);
                let room = b.ins().icmp(IntCC::UnsignedLessThan, top, room);
                b.ins().brif(room, ok, &[], stack_full, &[]);
                b.switch_to_block(ok);
            }
            if writes > 0 {
                // `tp + writes <= room`, as `tp < room` for one.
                let ok = b.create_block();
                let tp = b.use_var(tp);
                let room = field(b, tape_room);
                let room = match writes {
                    1 => b.ins().icmp(IntCC::UnsignedLessThan, tp, room),
                    _ => {
                        let past = b.ins().iadd_imm_s(tp, writes as i64);
                        b.ins().icmp(IntCC::UnsignedLessThanOrEqual, past, room)
                    }
                };
                b.ins().brif(room, ok, &[], tape_full, &[]);
                b.switch_to_block(ok);
            }
        };

        for s in 0..states {
            b.switch_to_block(state[s]);
            let shown = b.block_params(state[s])[0];
            // The steps of this state, each once: a shift by where it
            // lands, a reduction by its rule.
            let mut blocks: HashMap<(bool, usize, &'a [u16]), Block> = HashMap::new();
            let mut steps: Vec<(Cell<'a>, Block)> = Vec::new();
            let mut of = |b: &mut FunctionBuilder, cell: Cell<'a>| match cell {
                Cell::Refuse => refused,
                Cell::Accept => done,
                Cell::Shift(to) => *blocks.entry((true, to.state, to.rules)).or_insert_with(|| {
                    let block = b.create_block();
                    steps.push((cell, block));
                    block
                }),
                Cell::Reduce { rule, .. } => *blocks.entry((false, rule.0 as usize, &[])).or_insert_with(|| {
                    let block = b.create_block();
                    steps.push((cell, block));
                    block
                }),
            };
            let taken: Vec<(usize, Cell)> = (0..=eof).map(|kind| (kind, cell(s, kind))).filter(|(_, cell)| *cell != Cell::Refuse).collect();
            if taken.len() <= CHAIN {
                for (kind, cell) in taken {
                    let (block, rest) = (of(&mut b, cell), b.create_block());
                    let is = b.ins().icmp_imm_u(IntCC::Equal, shown, if kind == eof { end_kind } else { kind as i64 });
                    b.ins().brif(is, block, &[], rest, &[]);
                    b.switch_to_block(rest);
                }
                b.ins().jump(refused, &[]);
            } else {
                // A kind past the table is refused, a jump by a
                // table going to its default past its end; at
                // `eof`, the end is told from the kind `eof`.
                let calls: Vec<_> = (0..=eof)
                    .map(|kind| {
                        let mut block = of(&mut b, cell(s, kind));
                        if kind == eof && block != refused {
                            let (ended, here) = (block, b.current_block().expect("in a state"));
                            block = b.create_block();
                            b.switch_to_block(block);
                            let is = b.ins().icmp_imm_u(IntCC::Equal, shown, end_kind);
                            b.ins().brif(is, ended, &[], refused, &[]);
                            b.switch_to_block(here);
                        }
                        b.func.dfg.block_call(block, &[])
                    })
                    .collect();
                let default = b.func.dfg.block_call(refused, &[]);
                let table = b.create_jump_table(JumpTableData::new(default, &calls));
                let index = b.ins().ireduce(types::I32, shown);
                b.ins().br_table(index, table);
            }
            for (cell, block) in steps {
                b.switch_to_block(block);
                match cell {
                    Cell::Shift(Landing { state: to, rules }) => {
                        step(&mut b, true, rules.len());
                        let at = b.use_var(pos);
                        let at = b.ins().iadd_imm_s(at, 1);
                        b.def_var(pos, at);
                        for rule in rules {
                            write(&mut b, &cx, *rule);
                        }
                        b.ins().jump(fetch[to], &[]);
                    }
                    Cell::Reduce { rule, len, nt } => {
                        let nt = nt.0 as usize;
                        if len == 0 {
                            // The state under an empty rule is this one,
                            // and the one it goes to is pushed on it.
                            match landings.get(&(s, nt)) {
                                Some(landing) => {
                                    step(&mut b, true, 1 + ir.goto(s, Nt(nt as u32)).map_or(0, |to| to.rules.len()));
                                    write(&mut b, &cx, rule.0);
                                    b.ins().jump(*landing, &[BlockArg::Value(shown)])
                                }
                                None => {
                                    step(&mut b, true, 1);
                                    write(&mut b, &cx, rule.0);
                                    b.ins().jump(push[0], &[BlockArg::Value(shown)])
                                }
                            };
                        } else {
                            step(&mut b, false, 1 + most[nt]);
                            write(&mut b, &cx, rule.0);
                            let top = b.use_var(sp);
                            let top = b.ins().iadd_imm_s(top, -(len as i64));
                            b.def_var(sp, top);
                            b.ins().jump(goto[nt], &[BlockArg::Value(shown)]);
                        }
                    }
                    Cell::Accept | Cell::Refuse => unreachable!(),
                }
            }
        }

        // Where it stopped, as much as is read of it: the reductions
        // written where it is taken, the token it refused, the stack
        // where the kinds ran out, all of it where it is gone on with.
        // A stop thousands of blocks come to, as a refusal is, is slow
        // to compile by each value it is given; what is not stored
        // stays as it was, inside what it bounds.
        for (block, code) in [(done, DONE), (stack_full, STACK_FULL), (tape_full, TAPE_FULL), (refused, REFUSED), (broken, BROKEN), (more, MORE)] {
            b.switch_to_block(block);
            let stored: &[(i32, Variable)] = match code {
                DONE => &[(TP, tp)],
                REFUSED => &[(POS, pos)],
                BROKEN => &[],
                MORE => &[(SP, sp)],
                _ => &[(POS, pos), (SP, sp), (TP, tp)],
            };
            for &(field, var) in stored {
                let value = b.use_var(var);
                b.ins().store(flags, value, frame, field);
            }
            let code = b.ins().iconst(types::I64, code);
            b.ins().return_(&[code]);
        }
        b.seal_all_blocks();
        b.finalize(module.target_config());
    }
    let at = define(&mut module, id, &mut ctx, "walk")?;
    // SAFETY: the function at this address was compiled just above with
    // the signature of `Code`, one word in and one out by the C
    // convention, and its memory was made executable by
    // `finalize_definitions`; it lives until the module is freed, which
    // `Memory` does as the walk that holds it is dropped and not before.
    let code = unsafe { std::mem::transmute::<*const u8, Code>(at) };
    Ok((Memory::new(module), code))
}
