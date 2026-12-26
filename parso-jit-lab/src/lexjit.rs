//! A lexer's IR compiled: a state is a block, its row a chain of
//! compares or a jump table, its way a loop of its own; a final state
//! writes its token and goes back to the top with no state kept.
//!
//! The code is a leaf: it calls nothing, and a string's body is passed
//! by words of eight bytes, in line.

use crate::tables::{Automaton, Mode, Way};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{AbiParam, Block, BlockArg, InstBuilder, JumpTableData, MemFlagsData, Value, types};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Linkage, Module, default_libcall_names};

const LO: i64 = 0x0101_0101_0101_0101;
const HI: i64 = 0x8080_8080_8080_8080u64 as i64;

/// A row with at most this many runs of bytes to one state is a chain
/// of compares; one with more is a jump table.
const CHAIN: usize = 5;

/// A module of compiled code and the tables its code reads, which live
/// as long as it does.
pub struct Jit {
    pub module: JITModule,
    tables: Vec<Box<[u8; 256]>>,
    count: usize,
    /// The bytes of machine code compiled so far.
    pub code: usize,
}

impl Jit {
    pub fn new(verify: bool) -> Jit {
        let mut flags = settings::builder();
        for (name, value) in [
            ("opt_level", "speed"),
            ("use_colocated_libcalls", "false"),
            ("is_pic", "false"),
            ("enable_verifier", if verify { "true" } else { "false" }),
            ("enable_table_access_spectre_mitigation", "false"),
            ("enable_heap_access_spectre_mitigation", "false"),
            ("unwind_info", "false"),
            ("enable_probestack", "false"),
        ] {
            flags.set(name, value).unwrap();
        }
        let isa = cranelift_native::builder().expect("a host Cranelift compiles for").finish(settings::Flags::new(flags)).unwrap();
        Jit { module: JITModule::new(JITBuilder::with_isa(isa, default_libcall_names())), tables: Vec::new(), count: 0, code: 0 }
    }

    fn table(&mut self, set: &[bool; 256]) -> i64 {
        let table = Box::new(set.map(u8::from));
        let at = table.as_ptr() as i64;
        self.tables.push(table);
        at
    }

    /// The function compiled into the module, and where its code is.
    pub fn define(&mut self, id: cranelift_module::FuncId, ctx: &mut cranelift_codegen::Context) -> *const u8 {
        let dump = std::env::var_os("JIT_DUMP");
        ctx.set_disasm(dump.is_some());
        self.module.define_function(id, ctx).unwrap();
        if let (Some(to), Some(code)) = (dump, ctx.compiled_code()) {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new().create(true).append(true).open(to).unwrap();
            writeln!(file, "; function {id}\n{}", code.vcode.as_deref().unwrap_or("no listing")).unwrap();
        }
        self.code += ctx.compiled_code().map_or(0, |code| code.code_info().total_size as usize);
        self.module.clear_context(ctx);
        self.module.finalize_definitions().unwrap();
        self.module.get_finalized_function(id)
    }

    pub fn name(&mut self, what: &str) -> String {
        self.count += 1;
        format!("{what}{}", self.count)
    }
}

/// What a state's code is given: where the input is and the blocks a
/// token and no token go to.
struct Ctx {
    flags: MemFlagsData,
    bytes: Value,
    len: Value,
    i: Variable,
    best_kind: Variable,
    best_end: Variable,
    /// `(kind, end)`.
    token: Block,
    /// No state follows: the last that accepted, or none.
    dead: Block,
}

fn load8(b: &mut FunctionBuilder, cx: &Ctx, at: Value) -> Value {
    let addr = b.ins().iadd(cx.bytes, at);
    b.ins().uload8(types::I64, cx.flags, addr, 0)
}

/// The way past a state, `i` left at the first byte that does not keep
/// the automaton in it, or at the end.
fn skip(b: &mut FunctionBuilder, cx: &Ctx, jit: &mut Jit, way: &Way) {
    let after = b.create_block();
    match way {
        Way::Needles { needles, high } if needles.is_empty() && *high => {
            b.def_var(cx.i, cx.len);
            b.ins().jump(after, &[]);
        }
        Way::Needles { needles, high } => {
            let (words, word, hit, tail, byte, step) = (b.create_block(), b.create_block(), b.create_block(), b.create_block(), b.create_block(), b.create_block());
            b.append_block_param(hit, types::I64);
            b.ins().jump(words, &[]);
            // Eight bytes at a time while none is a needle.
            b.switch_to_block(words);
            let i = b.use_var(cx.i);
            let end = b.ins().iadd_imm_s(i, 8);
            let fits = b.ins().icmp(IntCC::UnsignedLessThanOrEqual, end, cx.len);
            b.ins().brif(fits, word, &[], tail, &[]);
            b.switch_to_block(word);
            let addr = b.ins().iadd(cx.bytes, i);
            let v = b.ins().load(types::I64, cx.flags, addr, 0);
            let (lo, hi) = (b.ins().iconst(types::I64, LO), b.ins().iconst(types::I64, HI));
            let mut marks = if *high { b.ins().iconst(types::I64, 0) } else { b.ins().band(v, hi) };
            for needle in needles {
                let spread = b.ins().iconst(types::I64, (*needle as u64).wrapping_mul(LO as u64) as i64);
                let x = b.ins().bxor(v, spread);
                let less = b.ins().isub(x, lo);
                let zero = b.ins().band_not(less, x);
                let zero = b.ins().band(zero, hi);
                marks = b.ins().bor(marks, zero);
            }
            b.def_var(cx.i, end);
            b.ins().brif(marks, hit, &[BlockArg::Value(marks)], words, &[]);
            // The lowest mark is exact: a borrow marks only above a true zero.
            b.switch_to_block(hit);
            let marks = b.block_params(hit)[0];
            let bit = b.ins().ctz(marks);
            let at = b.ins().ushr_imm_u(bit, 3);
            let at = b.ins().iadd(i, at);
            b.def_var(cx.i, at);
            b.ins().jump(after, &[]);
            // The last bytes, one at a time.
            b.switch_to_block(tail);
            let i = b.use_var(cx.i);
            let more = b.ins().icmp(IntCC::UnsignedLessThan, i, cx.len);
            b.ins().brif(more, byte, &[], after, &[]);
            b.switch_to_block(byte);
            let c = load8(b, cx, i);
            let mut leaves = if *high { b.ins().iconst(types::I8, 0) } else { b.ins().icmp_imm_u(IntCC::UnsignedGreaterThanOrEqual, c, 0x80) };
            for needle in needles {
                let is = b.ins().icmp_imm_u(IntCC::Equal, c, *needle as i64);
                leaves = b.ins().bor(leaves, is);
            }
            b.ins().brif(leaves, after, &[], step, &[]);
            b.switch_to_block(step);
            let next = b.ins().iadd_imm_s(i, 1);
            b.def_var(cx.i, next);
            b.ins().jump(tail, &[]);
        }
        Way::Loop(_) | Way::Range { .. } => {
            let (head, byte, step) = (b.create_block(), b.create_block(), b.create_block());
            let table = match way {
                Way::Loop(set) => Some(jit.table(set)),
                _ => None,
            };
            b.ins().jump(head, &[]);
            b.switch_to_block(head);
            let i = b.use_var(cx.i);
            let more = b.ins().icmp(IntCC::UnsignedLessThan, i, cx.len);
            b.ins().brif(more, byte, &[], after, &[]);
            b.switch_to_block(byte);
            let c = load8(b, cx, i);
            let stays = match (way, table) {
                (Way::Range { lo, hi }, _) => {
                    let from = b.ins().iadd_imm_s(c, -(*lo as i64));
                    b.ins().icmp_imm_u(IntCC::UnsignedLessThanOrEqual, from, (*hi - *lo) as i64)
                }
                (_, Some(table)) => {
                    let base = b.ins().iconst(types::I64, table);
                    let addr = b.ins().iadd(base, c);
                    b.ins().load(types::I8, cx.flags, addr, 0)
                }
                _ => unreachable!(),
            };
            b.ins().brif(stays, step, &[], after, &[]);
            b.switch_to_block(step);
            let next = b.ins().iadd_imm_s(i, 1);
            b.def_var(cx.i, next);
            b.ins().jump(head, &[]);
        }
    }
    b.switch_to_block(after);
}

/// A state's row, its byte read and `i` past it: a chain of compares
/// or a jump table. A state that accepts and is led nowhere ends its
/// token where it stands, with nothing asked of what was remembered.
fn row(b: &mut FunctionBuilder, cx: &Ctx, a: &Automaton, enter: &[Block], leave: &[Option<Block>], s: usize, c: Value) {
    let row = &a.trans[s * 256..s * 256 + 256];
    let to = |state: u16| if state == 0 { leave[s].unwrap_or(cx.dead) } else { enter[state as usize] };
    let mut runs: Vec<(usize, u16)> = Vec::new();
    for (byte, state) in row.iter().enumerate() {
        match runs.last_mut() {
            Some((hi, last)) if last == state => *hi = byte,
            _ => runs.push((byte, *state)),
        }
    }
    if runs.len() <= CHAIN {
        for (hi, state) in &runs[..runs.len() - 1] {
            let rest = b.create_block();
            let within = b.ins().icmp_imm_u(IntCC::UnsignedLessThanOrEqual, c, *hi as i64);
            b.ins().brif(within, to(*state), &[], rest, &[]);
            b.switch_to_block(rest);
        }
        b.ins().jump(to(runs[runs.len() - 1].1), &[]);
    } else {
        let calls: Vec<_> = row.iter().map(|state| b.func.dfg.block_call(to(*state), &[])).collect();
        let default = b.func.dfg.block_call(cx.dead, &[]);
        let table = b.create_jump_table(JumpTableData::new(default, &calls));
        let index = b.ins().ireduce(types::I32, c);
        b.ins().br_table(index, table);
    }
}

/// The automaton's states as blocks, the block the builder is in going
/// on to the start: `i` is at the token's first byte, nothing accepted
/// yet. `first` is that byte where the caller has read it.
fn automaton(b: &mut FunctionBuilder, cx: &Ctx, jit: &mut Jit, a: &Automaton, first: Option<Value>) {
    let n = a.states();
    // A state is entered with its byte read, and stepped from.
    let enter: Vec<Block> = (0..n).map(|_| b.create_block()).collect();
    let step: Vec<Block> = (0..n).map(|_| b.create_block()).collect();
    let leave: Vec<Option<Block>> = (0..n).map(|s| (s < a.first_final && a.accept[s] != 0).then(|| b.create_block())).collect();
    match first.filter(|_| a.way(a.start).is_none() && a.accept[a.start] == 0) {
        Some(c) => {
            let i = b.use_var(cx.i);
            let next = b.ins().iadd_imm_s(i, 1);
            b.def_var(cx.i, next);
            row(b, cx, a, &enter, &leave, a.start, c);
        }
        None => {
            b.ins().jump(step[a.start], &[]);
        }
    }
    for s in 1..n {
        b.switch_to_block(enter[s]);
        if s >= a.first_final {
            let kind = b.ins().iconst(types::I64, a.accept[s] as i64 - 1);
            let end = b.use_var(cx.i);
            b.ins().jump(cx.token, &[BlockArg::Value(kind), BlockArg::Value(end)]);
            continue;
        }
        if let Some(way) = a.way(s) {
            skip(b, cx, jit, way);
        }
        if a.accept[s] != 0 {
            let kind = b.ins().iconst(types::I64, a.accept[s] as i64);
            b.def_var(cx.best_kind, kind);
            let end = b.use_var(cx.i);
            b.def_var(cx.best_end, end);
        }
        b.ins().jump(step[s], &[]);
    }
    for s in 1..a.first_final.min(n) {
        b.switch_to_block(step[s]);
        let (read, i) = (b.create_block(), b.use_var(cx.i));
        let more = b.ins().icmp(IntCC::UnsignedLessThan, i, cx.len);
        match leave[s] {
            Some(_) => {
                let kind = b.ins().iconst(types::I64, a.accept[s] as i64 - 1);
                b.ins().brif(more, read, &[], cx.token, &[BlockArg::Value(kind), BlockArg::Value(i)]);
            }
            None => {
                b.ins().brif(more, read, &[], cx.dead, &[]);
            }
        }
        b.switch_to_block(read);
        let c = load8(b, cx, i);
        let next = b.ins().iadd_imm_s(i, 1);
        b.def_var(cx.i, next);
        row(b, cx, a, &enter, &leave, s, c);
        if let Some(block) = leave[s] {
            b.switch_to_block(block);
            let kind = b.ins().iconst(types::I64, a.accept[s] as i64 - 1);
            let past = b.use_var(cx.i);
            let end = b.ins().iadd_imm_s(past, -1);
            b.ins().jump(cx.token, &[BlockArg::Value(kind), BlockArg::Value(end)]);
        }
    }
    // Blocks of states the loop above did not reach are of final states
    // only, which have no step.
    for s in a.first_final.min(n)..n {
        b.switch_to_block(step[s]);
        b.ins().jump(cx.dead, &[]);
    }
    for block in [enter[0], step[0]] {
        b.switch_to_block(block);
        b.ins().jump(cx.dead, &[]);
    }
}

/// A lexer of one mode, whole: `(bytes, len, kinds, spans)` to how many
/// tokens were written, a byte a kind and two words of 32 bits a span,
/// or less than nothing, the byte no token starts at and one, negated.
/// The caller gives room for a token a byte.
#[derive(Clone, Copy)]
pub struct Scan {
    code: unsafe extern "C" fn(*const u8, usize, *mut u8, *mut u32, *const u8) -> i64,
    /// The whitespace as a table, which the code is handed: a constant
    /// would be made again in a register at every use.
    ws: *const u8,
}

// SAFETY: the table is the module's and is not written after it is made.
unsafe impl Send for Scan {}
unsafe impl Sync for Scan {}

impl Scan {
    /// # Safety
    /// `kinds` and `spans` have room for a token a byte, and the module
    /// the code is of is alive.
    pub unsafe fn call(&self, bytes: *const u8, len: usize, kinds: *mut u8, spans: *mut u32) -> i64 {
        // SAFETY: the caller's.
        unsafe { (self.code)(bytes, len, kinds, spans, self.ws) }
    }
}

pub fn scan(jit: &mut Jit, mode: &Mode) -> Scan {
    assert!(mode.gap.is_none(), "whitespace that is a set");
    let ws = jit.table(&mode.ws);
    let highest = (0..256).rev().find(|byte| mode.ws[*byte]);
    let mut sig = jit.module.make_signature();
    for _ in 0..5 {
        sig.params.push(AbiParam::new(types::I64));
    }
    sig.returns.push(AbiParam::new(types::I64));
    let name = jit.name("scan");
    let id = jit.module.declare_function(&name, Linkage::Local, &sig).unwrap();
    let mut ctx = jit.module.make_context();
    ctx.func.signature = sig;
    let mut fctx = FunctionBuilderContext::new();
    {
        let mut b = FunctionBuilder::new(&mut ctx.func, &mut fctx);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let [bytes, len, kinds, spans, table] = b.block_params(entry)[..] else { unreachable!() };
        let flags = MemFlagsData::new().with_notrap();
        let [i, count, start, best_kind, best_end] = [(); 5].map(|()| b.declare_var(types::I64));
        let zero = b.ins().iconst(types::I64, 0);
        for var in [i, count, start, best_kind, best_end] {
            b.def_var(var, zero);
        }
        let (top, space, begin, token, dead, done, stuck, some) =
            (b.create_block(), b.create_block(), b.create_block(), b.create_block(), b.create_block(), b.create_block(), b.create_block(), b.create_block());
        b.append_block_param(token, types::I64);
        b.append_block_param(token, types::I64);
        let cx = Ctx { flags, bytes, len, i, best_kind, best_end, token, dead };
        b.ins().jump(top, &[]);

        // Past the whitespace, to a token's first byte or the end.
        b.switch_to_block(top);
        let at = b.use_var(i);
        let more = b.ins().icmp(IntCC::UnsignedLessThan, at, len);
        b.ins().brif(more, space, &[], done, &[]);
        b.switch_to_block(space);
        let c = load8(&mut b, &cx, at);
        // A byte past every byte of whitespace is asked nothing more.
        if let Some(highest) = highest.filter(|highest| *highest < 255) {
            let low = b.create_block();
            let past = b.ins().icmp_imm_u(IntCC::UnsignedGreaterThan, c, highest as i64);
            b.ins().brif(past, begin, &[], low, &[]);
            b.switch_to_block(low);
        }
        let addr = b.ins().iadd(table, c);
        let skipped = b.ins().load(types::I8, flags, addr, 0);
        let next = b.ins().iadd_imm_s(at, 1);
        let (on, off) = (b.create_block(), begin);
        b.ins().brif(skipped, on, &[], off, &[]);
        b.switch_to_block(on);
        b.def_var(i, next);
        b.ins().jump(top, &[]);

        b.switch_to_block(begin);
        b.def_var(start, at);
        b.def_var(best_kind, zero);
        automaton(&mut b, &cx, jit, &mode.automaton, Some(c));

        b.switch_to_block(dead);
        let kind = b.use_var(best_kind);
        b.ins().brif(kind, some, &[], stuck, &[]);
        b.switch_to_block(some);
        let kind = b.ins().iadd_imm_s(kind, -1);
        let end = b.use_var(best_end);
        b.ins().jump(token, &[BlockArg::Value(kind), BlockArg::Value(end)]);

        b.switch_to_block(token);
        let [kind, end] = b.block_params(token)[..] else { unreachable!() };
        let n = b.use_var(count);
        let addr = b.ins().iadd(kinds, n);
        b.ins().istore8(flags, kind, addr, 0);
        let at = b.ins().ishl_imm_u(n, 3);
        let addr = b.ins().iadd(spans, at);
        let from = b.use_var(start);
        b.ins().istore32(flags, from, addr, 0);
        b.ins().istore32(flags, end, addr, 4);
        let n = b.ins().iadd_imm_s(n, 1);
        b.def_var(count, n);
        b.def_var(i, end);
        b.ins().jump(top, &[]);

        b.switch_to_block(done);
        let n = b.use_var(count);
        b.ins().return_(&[n]);
        b.switch_to_block(stuck);
        let from = b.use_var(start);
        let code = b.ins().bnot(from);
        b.ins().return_(&[code]);
        b.seal_all_blocks();
        b.finalize(jit.module.target_config());
    }
    // SAFETY: the code was compiled for this signature and lives as long
    // as the module, which the caller keeps.
    let code = unsafe { std::mem::transmute::<*const u8, unsafe extern "C" fn(*const u8, usize, *mut u8, *mut u32, *const u8) -> i64>(jit.define(id, &mut ctx)) };
    Scan { code, ws: ws as *const u8 }
}

/// One token of a mode at `from`: `(bytes, len, from)` to the kind in
/// the mode and one in the high 32 bits and the end in the low, or 0
/// where no token starts there. For a lexer with modes, whose stack a
/// caller keeps.
pub type Token = unsafe extern "C" fn(*const u8, usize, usize) -> u64;

pub fn token(jit: &mut Jit, a: &Automaton) -> Token {
    let mut sig = jit.module.make_signature();
    for _ in 0..3 {
        sig.params.push(AbiParam::new(types::I64));
    }
    sig.returns.push(AbiParam::new(types::I64));
    let name = jit.name("token");
    let id = jit.module.declare_function(&name, Linkage::Local, &sig).unwrap();
    let mut ctx = jit.module.make_context();
    ctx.func.signature = sig;
    let mut fctx = FunctionBuilderContext::new();
    {
        let mut b = FunctionBuilder::new(&mut ctx.func, &mut fctx);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let [bytes, len, from] = b.block_params(entry)[..] else { unreachable!() };
        let flags = MemFlagsData::new().with_notrap();
        let [i, best_kind, best_end] = [(); 3].map(|()| b.declare_var(types::I64));
        let zero = b.ins().iconst(types::I64, 0);
        b.def_var(i, from);
        b.def_var(best_kind, zero);
        b.def_var(best_end, zero);
        let (token, dead) = (b.create_block(), b.create_block());
        b.append_block_param(token, types::I64);
        b.append_block_param(token, types::I64);
        let cx = Ctx { flags, bytes, len, i, best_kind, best_end, token, dead };
        automaton(&mut b, &cx, jit, a, None);
        b.switch_to_block(dead);
        let kind = b.use_var(best_kind);
        let end = b.use_var(best_end);
        let kind = b.ins().ishl_imm_u(kind, 32);
        let packed = b.ins().bor(kind, end);
        b.ins().return_(&[packed]);
        b.switch_to_block(token);
        let [kind, end] = b.block_params(token)[..] else { unreachable!() };
        let kind = b.ins().iadd_imm_s(kind, 1);
        let kind = b.ins().ishl_imm_u(kind, 32);
        let packed = b.ins().bor(kind, end);
        b.ins().return_(&[packed]);
        b.seal_all_blocks();
        b.finalize(jit.module.target_config());
    }
    // SAFETY: as `scan`.
    unsafe { std::mem::transmute::<*const u8, Token>(jit.define(id, &mut ctx)) }
}
