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
//! ```ignore
//! let handle = Handle::build_with(&parser, Arc::new(Cranelift::new()))?;
//! ```
//!
//! It compiles for aarch64 macOS and declines elsewhere, the handle
//! then lexing and walking by the interpreter. A lexer whose whitespace
//! is no set of bytes, or with a mode past the cap of merged states, is
//! declined, and its handle lexes by the interpreter and walks by code.
//! A process of the hardened runtime, which maps code another way, is
//! not served. With `PARSO_JIT_DUMP` a file's name, what is compiled is
//! listed there with its size.
//!
//! # What the `unsafe` here rests on
//!
//! This is the one crate of parso that does not forbid `unsafe`, and
//! it has nine blocks of it. For the walk and for the scan each: the
//! pointer to the code is made a function, the function is called, the
//! vectors written are made as long as what was written, and the words
//! past the buffers are read back in the checked mode. And the code is
//! freed, once for both. Each says what it rests on.
//!
//! The code is a leaf: it calls nothing and traps nowhere. The walk
//! reads the kinds it is given below their count, and writes a stack of
//! states and the tape below the room it is told each has. The scan
//! reads the input below its length, and writes the kinds, the spans
//! and a stack of modes below the room it is told each has. Every such
//! access has its compare in the code, so no table of an IR is trusted
//! for where memory is touched, only for what is lexed and parsed. At
//! the end of a buffer the code stops and says which was full; the walk
//! is run again with more, and the scan goes on from the token it
//! stopped at. [`Cranelift::checked`] is the mode that does not take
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
use parso_core::tape::Reduction;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

mod scan;

// The code writes a reduction where Rust reads one.
const _: () = assert!(
    std::mem::size_of::<Reduction>() == 8 && std::mem::offset_of!(Reduction, rule) == 0 && std::mem::offset_of!(Reduction, end) == 4
);

/// `(kinds, their count, stack, its room, tape, its room)`, the rooms
/// in states and in reductions, to how many reductions were written;
/// or below nothing: [`STACK_FULL`], [`TAPE_FULL`], [`BROKEN`], or the
/// token refused, its bits turned.
type Code = unsafe extern "C" fn(*const u32, usize, *mut u32, usize, *mut Reduction, usize) -> i64;

const STACK_FULL: i64 = i64::MIN;
const TAPE_FULL: i64 = i64::MIN + 1;
/// The stack had fewer states than a rule takes off: the tables are no
/// tables of a grammar. Not met of an IR that was built.
const BROKEN: i64 = i64::MIN + 2;

/// A state has at most this many tokens it takes for them to be asked
/// one by one; with more it jumps by a table.
const CHAIN: usize = 3;

/// What stands past a buffer in the checked mode.
const CANARY: u32 = 0xC0DE_CAFE;
const CANARIES: usize = 8;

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

impl Backend for Cranelift {
    fn walk(&self, ir: &ParseIr, col_of: &[u32]) -> Result<Arc<dyn CompiledWalk>, Declined> {
        if !cfg!(all(target_arch = "aarch64", target_os = "macos")) {
            return Err(Declined("the Cranelift back end compiles for aarch64 macOS".to_string()));
        }
        ir.verify().map_err(|why| Declined(format!("the IR does not hold: {why}")))?;
        let (module, code) = compile(ir, col_of, self.checked).map_err(Declined)?;
        let reference = match self.checked {
            true => Some(Interp.walk(ir, col_of)?),
            false => None,
        };
        Ok(Arc::new(Compiled { code, _memory: module, reference }))
    }

    fn scan(&self, ir: &LexIr, ignored: &[bool]) -> Result<Arc<dyn CompiledScan>, Declined> {
        scan::scan(ir, ignored, self.checked)
    }
}

/// The memory code is in, freed with what holds it.
struct Memory(Mutex<Option<JITModule>>);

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
fn module(verify: bool) -> Result<JITModule, String> {
    let mut flags = settings::builder();
    for (name, value) in [
        ("opt_level", "speed"),
        ("use_colocated_libcalls", "false"),
        ("is_pic", "false"),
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
fn define(module: &mut JITModule, id: cranelift_module::FuncId, ctx: &mut cranelift_codegen::Context, what: &str) -> Result<*const u8, String> {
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

/// A walk compiled, and the memory its code is in.
struct Compiled {
    code: Code,
    _memory: Memory,
    /// The interpreter, in the checked mode.
    reference: Option<Arc<dyn CompiledWalk>>,
}

impl CompiledWalk for Compiled {
    fn walk(&self, kinds: &[u32], tape: &mut Vec<Reduction>) -> Result<(), usize> {
        let from = tape.len();
        let guard = if self.reference.is_some() { CANARIES } else { 0 };
        // A state a token and some over, which a list that nests to its
        // right comes near, and two reductions a token; an input past
        // either is walked again with more. Room that is not come to
        // is not touched.
        let (mut stack_room, mut tape_room) = (kinds.len() + 64, kinds.len() * 2 + 64);
        let answer = loop {
            let mut stack: Vec<u32> = Vec::with_capacity(stack_room + guard);
            tape.reserve(tape_room + guard);
            if guard != 0 {
                stack.resize(stack_room + guard, CANARY);
                tape.resize(from + tape_room + guard, Reduction { rule: CANARY as u16, end: CANARY });
                tape.truncate(from);
            }
            // SAFETY: `kinds` is read below `kinds.len()`. `stack` has
            // room for `stack_room` states and `tape`, past its `from`
            // reductions, for `tape_room`, both just reserved, and the
            // code writes each below the room it is told, by a compare
            // before every store (`compile`: `push`, `write`), and reads
            // the stack only where it wrote, below its top and at or
            // above nothing (`under`). The code was compiled for this
            // signature and is alive, `self` holding its memory.
            let code = unsafe { (self.code)(kinds.as_ptr(), kinds.len(), stack.as_mut_ptr(), stack_room, tape.as_mut_ptr().add(from), tape_room) };
            if guard != 0 {
                // SAFETY: the words past the rooms were written above,
                // by `resize`, and are inside what was reserved.
                let (stack_end, tape_end) = unsafe {
                    (
                        std::slice::from_raw_parts(stack.as_ptr().add(stack_room), guard),
                        std::slice::from_raw_parts(tape.as_ptr().add(from + tape_room), guard),
                    )
                };
                assert!(stack_end.iter().all(|word| *word == CANARY), "the compiled walk wrote past its stack");
                assert!(tape_end.iter().all(|r| r.rule == CANARY as u16 && r.end == CANARY), "the compiled walk wrote past its tape");
            }
            match code {
                STACK_FULL => stack_room *= 2,
                TAPE_FULL => tape_room *= 2,
                written if written >= 0 => {
                    assert!(written as usize <= tape_room);
                    // SAFETY: the code wrote `written` reductions from
                    // `from` on, whole, and no more than the room.
                    unsafe { tape.set_len(from + written as usize) };
                    break Ok(());
                }
                // Tables that are no grammar's: the interpreter says so
                // in its own way.
                BROKEN => break Err(usize::MAX),
                refused => break Err(!refused as usize),
            }
        };
        if let Some(reference) = &self.reference {
            let mut theirs = tape[..from].to_vec();
            let want = reference.walk(kinds, &mut theirs);
            assert_eq!(answer, want, "the compiled walk and the interpreter answer apart");
            assert!(answer.is_err() || *tape == theirs, "the compiled walk and the interpreter write apart");
        }
        answer
    }
}

struct Cx {
    flags: MemFlagsData,
    tape: Value,
    tape_room: Value,
    pos: Variable,
    tp: Variable,
    tape_full: Block,
}

/// A reduction written, behind the compare with the tape's room.
fn write(b: &mut FunctionBuilder, cx: &Cx, rule: u16) {
    let (ok, tp) = (b.create_block(), b.use_var(cx.tp));
    let room = b.ins().icmp(IntCC::UnsignedLessThan, tp, cx.tape_room);
    b.ins().brif(room, ok, &[], cx.tape_full, &[]);
    b.switch_to_block(ok);
    let at = b.ins().ishl_imm_u(tp, 3);
    let addr = b.ins().iadd(cx.tape, at);
    let rule = b.ins().iconst(types::I16, rule as i64);
    b.ins().store(cx.flags, rule, addr, 0);
    let pos = b.use_var(cx.pos);
    b.ins().istore32(cx.flags, pos, addr, 4);
    let tp = b.ins().iadd_imm_s(tp, 1);
    b.def_var(cx.tp, tp);
}

/// The walk of `ir` as code: the module that holds it and the function. Every access to memory is here with its compare:
/// `push` before a state is stored, `write` before a reduction is, the
/// count before a kind is read, and `under` before the stack is read.
fn compile<'a>(ir: &'a ParseIr, col_of: &[u32], verify: bool) -> Result<(Memory, Code), String> {
    let (states, nts, eof_col) = (ir.states(), ir.nonterminals(), ir.cols() - 1);
    // A kind as the code is shown it, and one more: the end of input.
    let eof = col_of.len();
    let cell = |s: usize, kind: usize| match if kind == eof { eof_col } else { col_of[kind] as usize } {
        col if col > eof_col || (col == eof_col && kind != eof) => Cell::Refuse,
        col => ir.cell(s, col),
    };
    // The rule a state is left by whatever it is shown.
    let alone = |s: usize| {
        let mut cells = (0..=eof_col).map(|col| ir.cell(s, col)).filter(|cell| *cell != Cell::Refuse);
        let first = cells.next()?;
        (matches!(first, Cell::Reduce { .. }) && cells.all(|cell| cell == first)).then_some(first)
    };

    let mut module = module(verify)?;
    let mut sig = module.make_signature();
    for _ in 0..6 {
        sig.params.push(AbiParam::new(types::I64));
    }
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
        let [kinds_at, count, stack, stack_room, tape, tape_room] = b.block_params(entry)[..] else { unreachable!() };
        let flags = MemFlagsData::new().with_notrap();
        let [pos, sp, tp] = [(); 3].map(|()| b.declare_var(types::I64));
        let zero = b.ins().iconst(types::I64, 0);
        for var in [pos, sp, tp] {
            b.def_var(var, zero);
        }
        let [stack_full, tape_full, broken, refused, done] = [(); 5].map(|()| b.create_block());
        let cx = Cx { flags, tape, tape_room, pos, tp, tape_full };
        // A state with the token it is shown, a kind or `eof`.
        let state: Vec<Block> = (0..states).map(|_| b.create_block()).collect();
        // A state pushed, shown the token it was come to with; and
        // pushed after a shift, shown the next.
        let push: Vec<Block> = (0..states).map(|_| b.create_block()).collect();
        let fetch: Vec<Block> = (0..states).map(|_| b.create_block()).collect();
        // A nonterminal gone on by, from the state on top.
        let goto: Vec<Block> = (0..nts).map(|_| b.create_block()).collect();
        for block in state.iter().chain(&push).chain(&goto) {
            b.append_block_param(*block, types::I64);
        }
        b.ins().jump(fetch[ir.initial()], &[]);

        for s in 0..states {
            for (block, shifted) in [(push[s], false), (fetch[s], true)] {
                b.switch_to_block(block);
                // `push`: a state is stored below the stack's room.
                let (ok, top) = (b.create_block(), b.use_var(sp));
                let room = b.ins().icmp(IntCC::UnsignedLessThan, top, stack_room);
                b.ins().brif(room, ok, &[], stack_full, &[]);
                b.switch_to_block(ok);
                let at = b.ins().ishl_imm_u(top, 2);
                let addr = b.ins().iadd(stack, at);
                let id = b.ins().iconst(types::I32, s as i64);
                b.ins().store(flags, id, addr, 0);
                let top = b.ins().iadd_imm_s(top, 1);
                b.def_var(sp, top);
                if shifted {
                    // A kind is read below their count.
                    let (read, at) = (b.create_block(), b.use_var(pos));
                    let more = b.ins().icmp(IntCC::UnsignedLessThan, at, count);
                    let end = b.ins().iconst(types::I64, eof as i64);
                    b.ins().brif(more, read, &[], state[s], &[BlockArg::Value(end)]);
                    b.switch_to_block(read);
                    let at = b.ins().ishl_imm_u(at, 2);
                    let addr = b.ins().iadd(kinds_at, at);
                    let kind = b.ins().uload32(flags, addr, 0);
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
                if let Some(Landing { state: to, rules }) = ir.goto(under, nt) {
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
            // `under`: the state under a rule is read inside the stack,
            // one below its top, and a top a rule took too much off is
            // past the room, the top being unsigned.
            let (ok, top) = (b.create_block(), b.use_var(sp));
            let top = b.ins().iadd_imm_s(top, -1);
            let inside = b.ins().icmp(IntCC::UnsignedLessThan, top, stack_room);
            b.ins().brif(inside, ok, &[], broken, &[]);
            b.switch_to_block(ok);
            let at = b.ins().ishl_imm_u(top, 2);
            let addr = b.ins().iadd(stack, at);
            let under = b.ins().load(types::I32, flags, addr, 0);
            let calls: Vec<_> = (0..states)
                .map(|under| match landings.get(&(under, nt)) {
                    Some(block) => b.func.dfg.block_call(*block, &[BlockArg::Value(shown)]),
                    None => b.func.dfg.block_call(refused, &[]),
                })
                .collect();
            let default = b.func.dfg.block_call(refused, &[]);
            let table = b.create_jump_table(JumpTableData::new(default, &calls));
            b.ins().br_table(under, table);
        }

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
                Cell::Reduce { rule, .. } => *blocks.entry((false, rule as usize, &[])).or_insert_with(|| {
                    let block = b.create_block();
                    steps.push((cell, block));
                    block
                }),
            };
            match alone(s) {
                // Left by one rule, whatever is shown.
                Some(cell) => {
                    let block = of(&mut b, cell);
                    b.ins().jump(block, &[]);
                }
                None => {
                    let taken: Vec<(usize, Cell)> = (0..=eof).map(|kind| (kind, cell(s, kind))).filter(|(_, cell)| *cell != Cell::Refuse).collect();
                    if taken.len() <= CHAIN {
                        for (kind, cell) in taken {
                            let (block, rest) = (of(&mut b, cell), b.create_block());
                            let is = b.ins().icmp_imm_u(IntCC::Equal, shown, kind as i64);
                            b.ins().brif(is, block, &[], rest, &[]);
                            b.switch_to_block(rest);
                        }
                        b.ins().jump(refused, &[]);
                    } else {
                        // A kind past the table is refused, a jump by a
                        // table going to its default past its end.
                        let calls: Vec<_> = (0..=eof)
                            .map(|kind| {
                                let block = of(&mut b, cell(s, kind));
                                b.func.dfg.block_call(block, &[])
                            })
                            .collect();
                        let default = b.func.dfg.block_call(refused, &[]);
                        let table = b.create_jump_table(JumpTableData::new(default, &calls));
                        let index = b.ins().ireduce(types::I32, shown);
                        b.ins().br_table(index, table);
                    }
                }
            }
            for (cell, block) in steps {
                b.switch_to_block(block);
                match cell {
                    Cell::Shift(Landing { state: to, rules }) => {
                        let at = b.use_var(pos);
                        let at = b.ins().iadd_imm_s(at, 1);
                        b.def_var(pos, at);
                        for rule in rules {
                            write(&mut b, &cx, *rule);
                        }
                        b.ins().jump(fetch[to], &[]);
                    }
                    Cell::Reduce { rule, len, nt } => {
                        write(&mut b, &cx, rule);
                        if len == 0 {
                            // The state under an empty rule is this one.
                            match landings.get(&(s, nt)) {
                                Some(landing) => b.ins().jump(*landing, &[BlockArg::Value(shown)]),
                                None => b.ins().jump(refused, &[]),
                            };
                        } else {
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

        b.switch_to_block(done);
        let written = b.use_var(tp);
        b.ins().return_(&[written]);
        b.switch_to_block(refused);
        let at = b.use_var(pos);
        let code = b.ins().bnot(at);
        b.ins().return_(&[code]);
        for (block, code) in [(stack_full, STACK_FULL), (tape_full, TAPE_FULL), (broken, BROKEN)] {
            b.switch_to_block(block);
            let code = b.ins().iconst(types::I64, code);
            b.ins().return_(&[code]);
        }
        b.seal_all_blocks();
        b.finalize(module.target_config());
    }
    let at = define(&mut module, id, &mut ctx, "walk")?;
    // SAFETY: the function at this address was compiled just above with
    // the signature of `Code`, six words in and one out by the C
    // convention, and its memory was made executable by
    // `finalize_definitions`; it lives until the module is freed, which
    // `Memory` does as the walk that holds it is dropped and not before.
    let code = unsafe { std::mem::transmute::<*const u8, Code>(at) };
    Ok((Memory::new(module), code))
}
