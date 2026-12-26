//! A grammar's LR(1) tables compiled: a state is a block that branches
//! on the token it is shown, a shift is a jump to the state it leads
//! to, and a reduction reads the state under its rule and jumps by it.
//! Where a walk of tables waits for a load to know its state, this
//! code is in its state and the load is checked against a prediction.
//!
//! As `parso_core::ir_walk`: a state left by one rule whatever comes is
//! left with no token looked at, and a rule of one symbol after a shift
//! or a goto is written there, the state under it being known.

use crate::lexjit::Jit;
use crate::tables::Tables;
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{AbiParam, Block, BlockArg, InstBuilder, JumpTableData, MemFlagsData, Value, types};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_module::{Linkage, Module};
use parso_core::lr::Action;
use std::collections::HashMap;

/// A reduction as the compiled walk writes it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Red {
    pub rule: u32,
    pub end: u32,
}

/// `(kinds, count, stack, its room, tape, its room)` to how many
/// reductions were written; or less than nothing: the token refused and
/// one, negated, or `i64::MIN` where the stack or the tape was full.
pub type Walk = unsafe extern "C" fn(*const u32, usize, *mut u32, usize, *mut Red, usize) -> i64;

/// A state has at most this many tokens it takes for them to be asked
/// one by one; with more it jumps by a table.
const CHAIN: usize = 3;

struct Cx {
    flags: MemFlagsData,
    kinds: Value,
    count: Value,
    stack: Value,
    stack_room: Value,
    tape: Value,
    tape_room: Value,
    pos: Variable,
    sp: Variable,
    tp: Variable,
    full: Block,
}

fn write(b: &mut FunctionBuilder, cx: &Cx, rule: usize) {
    let (ok, tp) = (b.create_block(), b.use_var(cx.tp));
    let room = b.ins().icmp(IntCC::UnsignedLessThan, tp, cx.tape_room);
    b.ins().brif(room, ok, &[], cx.full, &[]);
    b.switch_to_block(ok);
    let at = b.ins().ishl_imm_u(tp, 3);
    let addr = b.ins().iadd(cx.tape, at);
    let rule = b.ins().iconst(types::I32, rule as i64);
    b.ins().store(cx.flags, rule, addr, 0);
    let pos = b.use_var(cx.pos);
    b.ins().istore32(cx.flags, pos, addr, 4);
    let tp = b.ins().iadd_imm_s(tp, 1);
    b.def_var(cx.tp, tp);
}

pub fn walk(jit: &mut Jit, t: &Tables) -> Walk {
    let kinds = t.col_of.len();
    let eof = kinds;
    // The state a step ends in and the rules written on the way.
    let land = |under: usize, mut next: usize| {
        let mut rules = Vec::new();
        while let Some(rule) = t.alone(next).filter(|rule| t.rules[*rule].0 == 1) {
            let nt = t.rules[rule].1;
            let Some(on) = (nt < t.nts).then(|| t.gotos[under * t.nts + nt]).flatten() else { break };
            if rules.len() == 64 {
                break;
            }
            rules.push(rule);
            next = on as usize;
        }
        (next, rules)
    };
    let mut sig = jit.module.make_signature();
    for _ in 0..6 {
        sig.params.push(AbiParam::new(types::I64));
    }
    sig.returns.push(AbiParam::new(types::I64));
    let name = jit.name("walk");
    let id = jit.module.declare_function(&name, Linkage::Local, &sig).unwrap();
    let mut ctx = jit.module.make_context();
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
        let (full, refused, done) = (b.create_block(), b.create_block(), b.create_block());
        let cx = Cx { flags, kinds: kinds_at, count, stack, stack_room, tape, tape_room, pos, sp, tp, full };
        // A state with the token it is shown, a kind or `eof`.
        let state: Vec<Block> = (0..t.states).map(|_| b.create_block()).collect();
        // A state pushed, shown the token it was come to with; and
        // pushed after a shift, shown the next.
        let push: Vec<Block> = (0..t.states).map(|_| b.create_block()).collect();
        let fetch: Vec<Block> = (0..t.states).map(|_| b.create_block()).collect();
        // A nonterminal gone on by, from the state on top.
        let goto: Vec<Block> = (0..t.nts).map(|_| b.create_block()).collect();
        for block in state.iter().chain(&push).chain(&goto) {
            b.append_block_param(*block, types::I64);
        }
        b.ins().jump(fetch[t.initial], &[]);

        for s in 0..t.states {
            for (block, shifted) in [(push[s], false), (fetch[s], true)] {
                b.switch_to_block(block);
                let (ok, top) = (b.create_block(), b.use_var(sp));
                let room = b.ins().icmp(IntCC::UnsignedLessThan, top, stack_room);
                b.ins().brif(room, ok, &[], full, &[]);
                b.switch_to_block(ok);
                let at = b.ins().ishl_imm_u(top, 2);
                let addr = b.ins().iadd(stack, at);
                let id = b.ins().iconst(types::I32, s as i64);
                b.ins().store(flags, id, addr, 0);
                let top = b.ins().iadd_imm_s(top, 1);
                b.def_var(sp, top);
                if shifted {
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
        for nt in 0..t.nts {
            for under in 0..t.states {
                if let Some(next) = t.gotos[under * t.nts + nt] {
                    let block = b.create_block();
                    b.append_block_param(block, types::I64);
                    landings.insert((under, nt), block);
                    b.switch_to_block(block);
                    let shown = b.block_params(block)[0];
                    let (to, rules) = land(under, next as usize);
                    for rule in rules {
                        write(&mut b, &cx, rule);
                    }
                    b.ins().jump(push[to], &[BlockArg::Value(shown)]);
                }
            }
            b.switch_to_block(goto[nt]);
            let shown = b.block_params(goto[nt])[0];
            let top = b.use_var(sp);
            let at = b.ins().ishl_imm_u(top, 2);
            let addr = b.ins().iadd(stack, at);
            let under = b.ins().load(types::I32, flags, addr, -4);
            let calls: Vec<_> = (0..t.states)
                .map(|under| match landings.get(&(under, nt)) {
                    Some(block) => b.func.dfg.block_call(*block, &[BlockArg::Value(shown)]),
                    None => b.func.dfg.block_call(refused, &[]),
                })
                .collect();
            let default = b.func.dfg.block_call(refused, &[]);
            let table = b.create_jump_table(JumpTableData::new(default, &calls));
            b.ins().br_table(under, table);
        }

        for s in 0..t.states {
            b.switch_to_block(state[s]);
            let shown = b.block_params(state[s])[0];
            // What a token asks of this state, by kind and at the end.
            let asked = |kind: usize| match if kind == eof { t.cols as u32 - 1 } else { t.col_of[kind] } {
                u32::MAX => Action::Error,
                col => t.action(s, col as usize),
            };
            let key = |action: Action| match action {
                Action::Shift(to) => (0u8, to),
                Action::Reduce(rule) => (1, rule),
                _ => (2, 0),
            };
            let mut blocks: HashMap<(u8, u32), Block> = HashMap::new();
            let mut steps: Vec<(Action, Block)> = Vec::new();
            let mut of = |b: &mut FunctionBuilder, action: Action| match action {
                Action::Error => refused,
                Action::Accept => done,
                action => *blocks.entry(key(action)).or_insert_with(|| {
                    let block = b.create_block();
                    steps.push((action, block));
                    block
                }),
            };
            match t.alone(s) {
                // Left by one rule, whatever is shown.
                Some(rule) => {
                    let block = of(&mut b, Action::Reduce(rule as u32));
                    b.ins().jump(block, &[]);
                }
                None => {
                    let taken: Vec<(usize, Action)> = (0..=eof).map(|kind| (kind, asked(kind))).filter(|(_, action)| *action != Action::Error).collect();
                    if taken.len() <= CHAIN {
                        for (kind, action) in taken {
                            let (block, rest) = (of(&mut b, action), b.create_block());
                            let is = b.ins().icmp_imm_u(IntCC::Equal, shown, kind as i64);
                            b.ins().brif(is, block, &[], rest, &[]);
                            b.switch_to_block(rest);
                        }
                        b.ins().jump(refused, &[]);
                    } else {
                        let calls: Vec<_> = (0..=eof)
                            .map(|kind| {
                                let block = of(&mut b, asked(kind));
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
            for (action, block) in steps {
                b.switch_to_block(block);
                match action {
                    Action::Shift(next) => {
                        let at = b.use_var(pos);
                        let at = b.ins().iadd_imm_s(at, 1);
                        b.def_var(pos, at);
                        let (to, rules) = land(s, next as usize);
                        for rule in rules {
                            write(&mut b, &cx, rule);
                        }
                        b.ins().jump(fetch[to], &[]);
                    }
                    Action::Reduce(rule) => {
                        let (len, nt) = t.rules[rule as usize];
                        write(&mut b, &cx, rule as usize);
                        if len == 0 {
                            // The state under an empty rule is this one.
                            b.ins().jump(landings[&(s, nt)], &[BlockArg::Value(shown)]);
                        } else {
                            let top = b.use_var(sp);
                            let top = b.ins().iadd_imm_s(top, -(len as i64));
                            b.def_var(sp, top);
                            b.ins().jump(goto[nt], &[BlockArg::Value(shown)]);
                        }
                    }
                    Action::Accept | Action::Error => unreachable!(),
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
        b.switch_to_block(full);
        let code = b.ins().iconst(types::I64, i64::MIN);
        b.ins().return_(&[code]);
        b.seal_all_blocks();
        b.finalize(jit.module.target_config());
    }
    // SAFETY: the code was compiled for this signature and lives as long
    // as the module, which the caller keeps.
    unsafe { std::mem::transmute::<*const u8, Walk>(jit.define(id, &mut ctx)) }
}
