//! Cranelift JIT compiler for verified [`WalkIr`] plans.
//!
//! Compiles all five [`SccKind`] shapes (`Acyclic`, `TailLoop`, `CollectLoop`,
//! `Cyclic`, and `LrSubwalk`) into a single **pure leaf** native function
//! (zero calls, zero register spills from `call_indirect`) with:
//! - Zero-reparse `STACK_FULL` / `TAPE_FULL` resumption via `resume_id` and a
//!   host-backed `regs` save buffer touched only on cold overflow paths.
//! - Per-NT exact caller return dispatch (direct conditional branches when an
//!   NT has <= 4 callers, dedicated `br_table` otherwise — avoiding shared
//!   indirect-branch predictor thrashing).
//! - Static follow-set propagation (eliminating `cur_follow` registers and
//!   save/restore traffic whenever all callers supply the same follow mask).
//! - Bounded inlining of small `Acyclic` and `CollectLoop` nonterminals, plus
//!   lazy sentinel push on multi-rule `CollectLoop`s (zero stack traffic on
//!   empty matches).
//! - Zero-clamp `fetch_la` using `end_kind = (1 << 32) | eof_kind`, and direct
//!   `icmp` chains for small lookahead masks (<= 3 bits).
//! - Packed 64-bit `Reduction` stores (`rule | (pos << 32)`).
//! - Self-looping tight unwind for pure-`Close` continuation frames (skipping
//!   return dispatch entirely when unwinding consecutive frames).
//! - Zero-frame fast paths in `Op::PushFrame` for empty children and
//!   single-token leaf rules.
//! - Explicit bounds checks on every memory read and write.

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{
    AbiParam, Block, BlockArg, InstBuilder, JumpTableData, MemFlagsData, Value, types,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_module::{Linkage, Module};
use parso_core::ir_walk::{Backend, Cell, CompiledWalk, Declined, Interp, Landing, ParseIr};
use parso_core::lr::{Col, Nt, RuleId};
use parso_core::tape::Reduction;
use parso_core::walk_ir::{DispatchEntry, FollowRef, Op, ReduceSchedule, SccKind, SubwalkMeta, WalkIr};
use std::collections::{BTreeSet, HashMap};
use std::mem::offset_of;
use std::sync::Arc;

use crate::{BROKEN, CANARY, CHAIN, DONE, Guard, Memory, REFUSED, STACK_FULL, TAPE_FULL, define, module};

// Packed 64-bit store layout: low 16 bits = rule, high 32 bits = end.
#[cfg(all(any(target_arch = "aarch64", target_arch = "x86_64"), any(target_os = "linux", target_os = "macos")))]
const _: () = assert!(
    cfg!(target_endian = "little")
        && std::mem::size_of::<Reduction>() == 8
        && std::mem::offset_of!(Reduction, rule) == 0
        && std::mem::offset_of!(Reduction, end) == 4
);

type WalkCode = unsafe extern "C" fn(*mut WalkFrame) -> i64;

/// ABI frame passed to the pure-leaf compiled `WalkIr` function.
#[repr(C)]
struct WalkFrame {
    kinds: *const u32,
    count: usize,
    stack: *mut u32,
    stack_room: usize,
    tape: *mut Reduction,
    tape_room: usize,
    pos: usize,
    sp: usize,
    tp: usize,
    need: usize,
    resume: usize,
    regs: *mut u64,
}

#[cfg(all(any(target_arch = "aarch64", target_arch = "x86_64"), any(target_os = "linux", target_os = "macos")))]
const _: () = assert!(std::mem::size_of::<usize>() == 8 && std::mem::size_of::<WalkFrame>() == 12 * 8);
const F_KINDS: i32 = offset_of!(WalkFrame, kinds) as i32;
const F_COUNT: i32 = offset_of!(WalkFrame, count) as i32;
const F_STACK: i32 = offset_of!(WalkFrame, stack) as i32;
const F_STACK_ROOM: i32 = offset_of!(WalkFrame, stack_room) as i32;
const F_TAPE: i32 = offset_of!(WalkFrame, tape) as i32;
const F_TAPE_ROOM: i32 = offset_of!(WalkFrame, tape_room) as i32;
const F_POS: i32 = offset_of!(WalkFrame, pos) as i32;
const F_SP: i32 = offset_of!(WalkFrame, sp) as i32;
const F_TP: i32 = offset_of!(WalkFrame, tp) as i32;
const F_NEED: i32 = offset_of!(WalkFrame, need) as i32;
const F_RESUME: i32 = offset_of!(WalkFrame, resume) as i32;
const F_REGS: i32 = offset_of!(WalkFrame, regs) as i32;

const INLINE_MAX_OPS: usize = 24;
const INLINE_ACYCLIC_DEPTH: usize = 4;
const INLINE_COLLECT_DEPTH: usize = 2;
const INLINE_TOTAL_BUDGET: usize = 4096;
const RET_CHAIN_MAX: usize = 4;

struct CompiledWalkIr {
    code: WalkCode,
    _memory: Memory,
    fallback: Arc<dyn CompiledWalk>,
    saved_regs: usize,
    silent: Vec<bool>,
    checked: bool,
}

impl CompiledWalk for CompiledWalkIr {
    fn walk(&self, kinds: &[u32], tape: &mut Vec<Reduction>) -> Result<(), usize> {
        if kinds.len() > u32::MAX as usize {
            return Err(u32::MAX as usize);
        }
        let from = tape.len();
        if !self.checked {
            const INLINE_STACK: usize = 256;
            const INLINE_REGS: usize = 32;
            let mut stack_buf = [0u32; INLINE_STACK];
            let mut heap_stack: Vec<u32> = Vec::new();
            let mut stack_on_heap = false;
            let mut stack_room = INLINE_STACK;
            let mut regs_buf = [0u64; INLINE_REGS];
            let mut heap_regs: Vec<u64> = if self.saved_regs > INLINE_REGS {
                vec![0u64; self.saved_regs]
            } else {
                Vec::new()
            };
            let need_tape = kinds.len().saturating_mul(2).max(64);
            if tape.capacity() - from < need_tape {
                tape.reserve(need_tape);
            }
            let mut tape_room = tape.capacity() - from;
            let mut pos = 0usize;
            let mut sp = 0usize;
            let mut tp = 0usize;
            let mut resume = 0usize;
            loop {
                let written = tp;
                let stack_ptr = if stack_on_heap {
                    heap_stack.as_mut_ptr()
                } else {
                    stack_buf.as_mut_ptr()
                };
                let regs_ptr = if self.saved_regs > INLINE_REGS {
                    heap_regs.as_mut_ptr()
                } else {
                    regs_buf.as_mut_ptr()
                };
                // SAFETY: `tape.capacity() - from >= tape_room` and `tape` is unaliased.
                let tape_at = unsafe { tape.as_mut_ptr().add(from) };
                let mut frame = WalkFrame {
                    kinds: kinds.as_ptr(),
                    count: kinds.len(),
                    stack: stack_ptr,
                    stack_room,
                    tape: tape_at,
                    tape_room,
                    pos,
                    sp,
                    tp,
                    need: 0,
                    resume,
                    regs: regs_ptr,
                };
                // SAFETY: `self._memory` keeps `self.code` alive and executable for
                // the entire call. The generated function is a pure leaf whose
                // every read and write is explicitly bounds-checked against
                // `count`, `stack_room`, and `tape_room`, and `regs` holds at
                // least `self.saved_regs` words.
                let code = unsafe { (self.code)(&mut frame) };
                assert!(code != BROKEN, "the compiled structured walk hit an internal invariant failure");
                assert!(
                    frame.tp >= written
                        && frame.tp <= tape_room
                        && frame.sp <= stack_room
                        && frame.pos <= kinds.len(),
                    "the compiled structured walk returned out-of-range cursors"
                );
                // SAFETY: `frame.tp` reductions were written within `tape_room`
                // starting at `from`.
                unsafe {
                    tape.set_len(from + frame.tp);
                }
                match code {
                    STACK_FULL => {
                        pos = frame.pos;
                        sp = frame.sp;
                        tp = frame.tp;
                        resume = frame.resume;
                        assert!(resume != 0, "STACK_FULL without resume point");
                        let need = sp.checked_add(frame.need.max(1)).expect("stack size overflow");
                        let new_room = stack_room.saturating_mul(2).max(need);
                        if !stack_on_heap {
                            heap_stack = Vec::with_capacity(new_room);
                            heap_stack.extend_from_slice(&stack_buf[..sp]);
                            heap_stack.resize(new_room, 0);
                            stack_on_heap = true;
                        } else {
                            heap_stack.resize(new_room, 0);
                        }
                        stack_room = new_room;
                    }
                    TAPE_FULL => {
                        pos = frame.pos;
                        sp = frame.sp;
                        tp = frame.tp;
                        resume = frame.resume;
                        assert!(resume != 0, "TAPE_FULL without resume point");
                        let need = tp.checked_add(frame.need.max(1)).expect("tape size overflow");
                        let new_room = tape_room.saturating_mul(2).max(need);
                        tape.reserve(new_room.saturating_sub(tp));
                        tape_room = tape.capacity() - from;
                    }
                    DONE => return Ok(()),
                    REFUSED => return Err(frame.pos),
                    other => panic!("unexpected return code {other} from compiled structured walk"),
                }
            }
        }
        let guard = Guard::of(self.checked);
        let canary = Reduction { rule: RuleId(CANARY as u16), end: CANARY };
        let mut stack_room = 1;
        let mut tape_room = 1;
        let mut stack = vec![0u32; stack_room];
        let mut regs = vec![0u64; self.saved_regs];
        let mut pos = 0usize;
        let mut sp = 0usize;
        let mut tp = 0usize;
        let mut resume = 0usize;
        loop {
            let written = tp;
            let s_room = guard.open_stack(&mut stack);
            let tape_at = guard.open(tape, written, tape_room, canary);
            let mut frame = WalkFrame {
                kinds: kinds.as_ptr(),
                count: kinds.len(),
                stack: stack.as_mut_ptr(),
                stack_room: s_room,
                tape: tape_at,
                tape_room,
                pos,
                sp,
                tp,
                need: 0,
                resume,
                regs: regs.as_mut_ptr(),
            };
            // SAFETY: `self._memory` keeps `self.code` alive and executable for
            // the entire call. The generated function is a pure leaf whose
            // every read and write is explicitly bounds-checked against
            // `count`, `stack_room`, and `tape_room`, and `regs` holds exactly
            // `self.saved_regs` words.
            let code = unsafe { (self.code)(&mut frame) };
            assert!(code != BROKEN, "the compiled structured walk hit an internal invariant failure");
            assert!(
                frame.tp >= written
                    && frame.tp <= tape_room
                    && frame.sp <= s_room
                    && frame.pos <= kinds.len(),
                "the compiled structured walk returned out-of-range cursors"
            );
            guard.close_stack(&mut stack, s_room, "structured walk");
            // SAFETY: `frame.tp` reductions were written within `tape_room`
            // starting at `tape_at`, and `tape` was not aliased.
            unsafe {
                guard.close(tape, tape_at, from, frame.tp, tape_room, canary, "structured walk");
            }
            match code {
                STACK_FULL => {
                    pos = frame.pos;
                    sp = frame.sp;
                    tp = frame.tp;
                    resume = frame.resume;
                    assert!(resume != 0, "STACK_FULL without resume point");
                    let need = sp.checked_add(frame.need.max(1)).expect("stack size overflow");
                    stack_room = stack_room.saturating_mul(2).max(need);
                    stack.resize(stack_room, 0);
                }
                TAPE_FULL => {
                    pos = frame.pos;
                    sp = frame.sp;
                    tp = frame.tp;
                    resume = frame.resume;
                    assert!(resume != 0, "TAPE_FULL without resume point");
                    let need = tp.checked_add(frame.need.max(1)).expect("tape size overflow");
                    tape_room = tape_room.saturating_mul(2).max(need);
                }
                DONE | REFUSED => {
                    let answer = if code == DONE { Ok(()) } else { Err(frame.pos) };
                    if self.checked {
                        let mut theirs = tape[..from].to_vec();
                        let want = self.fallback.walk(kinds, &mut theirs);
                        let mut filtered = theirs[..from].to_vec();
                        filtered.extend(
                            theirs[from..]
                                .iter()
                                .copied()
                                .filter(|r| !self.silent.get(r.rule.0 as usize).copied().unwrap_or(false)),
                        );
                        assert_eq!(answer, want, "the compiled structured walk and the interpreter answer apart");
                        assert!(
                            answer.is_err() || *tape == filtered,
                            "the compiled structured walk and the interpreter write apart"
                        );
                    }
                    return answer;
                }
                other => panic!("unexpected return code {other} from compiled structured walk"),
            }
        }
    }

    fn stack(&self, kinds: &[u32]) -> Option<Vec<u32>> {
        self.fallback.stack(kinds)
    }
}

/// Entry point called by `Cranelift::walk_structured`.
pub(crate) fn walk_structured(
    walk_ir: &WalkIr,
    ir: &ParseIr,
    col_of: &[u32],
    checked: bool,
) -> Result<Arc<dyn CompiledWalk>, Declined> {
    let fallback = Interp.walk(ir, col_of)?;
    let silent: Vec<bool> = walk_ir.rules.iter().enumerate().map(|(i, rp)| i == 0 || rp.silent).collect();
    let (memory, code, saved_regs) = compile(walk_ir, col_of, checked).map_err(Declined)?;
    Ok(Arc::new(CompiledWalkIr {
        code,
        _memory: memory,
        fallback,
        saved_regs,
        silent,
        checked,
    }))
}

// ---------------------------------------------------------------------------
// Static follow-set propagation and helper analyses
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
enum FollowLattice {
    Unreached,
    Static(Vec<u64>),
    Dynamic,
}

impl FollowLattice {
    fn join_with(&mut self, incoming: &FollowLattice) -> bool {
        match (&mut *self, incoming) {
            (_, FollowLattice::Unreached) => false,
            (FollowLattice::Dynamic, _) => false,
            (FollowLattice::Unreached, v) => {
                *self = v.clone();
                true
            }
            (FollowLattice::Static(_), FollowLattice::Dynamic) => {
                *self = FollowLattice::Dynamic;
                true
            }
            (FollowLattice::Static(cur), FollowLattice::Static(other)) => {
                if cur == other {
                    false
                } else {
                    *self = FollowLattice::Dynamic;
                    true
                }
            }
        }
    }

    fn eval(&self, f: FollowRef, kind_masks: &[Vec<u64>]) -> FollowLattice {
        match f {
            FollowRef::Static(m) => FollowLattice::Static(kind_masks[m as usize].clone()),
            FollowRef::Union(m) => match self {
                FollowLattice::Unreached => FollowLattice::Unreached,
                FollowLattice::Dynamic => FollowLattice::Dynamic,
                FollowLattice::Static(caller) => {
                    let mw = &kind_masks[m as usize];
                    let out: Vec<u64> = caller.iter().zip(mw).map(|(&a, &b)| a | b).collect();
                    FollowLattice::Static(out)
                }
            },
        }
    }
}

fn compute_follow_lattice(
    ir: &WalkIr,
    kind_masks: &[Vec<u64>],
    kind_words: usize,
    eof_kind: usize,
) -> (Vec<FollowLattice>, Vec<FollowLattice>) {
    let mut nt_follow = vec![FollowLattice::Unreached; ir.nts.len()];
    let mut frame_follow = vec![FollowLattice::Unreached; ir.frames.len()];
    let mut eof_mask = vec![0u64; kind_words];
    eof_mask[eof_kind / 64] |= 1u64 << (eof_kind % 64);
    nt_follow[ir.start as usize] = FollowLattice::Static(eof_mask);

    loop {
        let mut changed = false;
        let propagate_ops = |ops: &[Op],
                             caller: &FollowLattice,
                             nt_f: &mut [FollowLattice],
                             fr_f: &mut [FollowLattice]|
         -> bool {
            let mut c = false;
            for op in ops {
                match *op {
                    Op::CallAcyclic { nt, follow, .. }
                    | Op::CallMachine { nt, follow, .. }
                    | Op::TailJump { nt, follow } => {
                        let out = caller.eval(follow, kind_masks);
                        c |= nt_f[nt as usize].join_with(&out);
                    }
                    Op::CallLrSubwalk { subwalk, follow, .. } => {
                        let entry = ir.subwalk_metas[subwalk as usize].entry_nt as usize;
                        let out = caller.eval(follow, kind_masks);
                        c |= nt_f[entry].join_with(&out);
                    }
                    Op::PushFrame { frame_id, target_nt, follow } => {
                        c |= fr_f[frame_id as usize].join_with(caller);
                        let out = caller.eval(follow, kind_masks);
                        c |= nt_f[target_nt as usize].join_with(&out);
                    }
                    _ => {}
                }
            }
            c
        };
        for r in 1..ir.rules.len() {
            let rp = &ir.rules[r];
            let lhs = rp.lhs as usize;
            if ir.nts[lhs].scc_kind == SccKind::LrSubwalk {
                continue;
            }
            let caller = nt_follow[lhs].clone();
            if caller == FollowLattice::Unreached {
                continue;
            }
            let ops = &ir.ops[rp.ops_start as usize..rp.ops_start as usize + rp.ops_len as usize];
            changed |= propagate_ops(ops, &caller, &mut nt_follow, &mut frame_follow);
        }
        for fid in 0..ir.frames.len() {
            let caller = frame_follow[fid].clone();
            if caller == FollowLattice::Unreached {
                continue;
            }
            let fp = &ir.frames[fid];
            let ops = &ir.resume_ops
                [fp.resume_ops_start as usize..fp.resume_ops_start as usize + fp.resume_ops_len as usize];
            changed |= propagate_ops(ops, &caller, &mut nt_follow, &mut frame_follow);
        }
        if !changed {
            return (nt_follow, frame_follow);
        }
    }
}

fn ops_need_follow(
    ops: &[Op],
    owner_follow: &FollowLattice,
    frame_needs: &[bool],
) -> bool {
    if !matches!(owner_follow, FollowLattice::Dynamic) {
        return false;
    }
    for op in ops {
        match *op {
            Op::EmptyChild { follow, .. }
            | Op::CallAcyclic { follow, .. }
            | Op::CallMachine { follow, .. }
            | Op::CallLrSubwalk { follow, .. }
            | Op::TailJump { follow, .. } => {
                if matches!(follow, FollowRef::Union(_)) {
                    return true;
                }
            }
            Op::PushFrame { frame_id, follow, .. } => {
                if matches!(follow, FollowRef::Union(_)) || frame_needs[frame_id as usize] {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

fn compute_frame_needs_follow(ir: &WalkIr, frame_follow: &[FollowLattice]) -> Vec<bool> {
    let mut needs = vec![false; ir.frames.len()];
    loop {
        let mut changed = false;
        for (fid, fp) in ir.frames.iter().enumerate() {
            if needs[fid] || !matches!(frame_follow[fid], FollowLattice::Dynamic) {
                continue;
            }
            let r0 = fp.resume_ops_start as usize;
            let rlen = fp.resume_ops_len as usize;
            if ops_need_follow(&ir.resume_ops[r0..r0 + rlen], &frame_follow[fid], &needs) {
                needs[fid] = true;
                changed = true;
            }
        }
        if !changed {
            return needs;
        }
    }
}

fn frame_owner_nt(ir: &WalkIr, fid: usize) -> u32 {
    let slots = ir.frame_slots(fid as u32);
    ir.rules[slots[0].rule as usize].lhs
}

fn leaf_rule_of(ir: &WalkIr, r: u32, expected_col: u32) -> Option<(Option<u32>, u32)> {
    let rp = &ir.rules[r as usize];
    let ops = &ir.ops[rp.ops_start as usize..rp.ops_start as usize + rp.ops_len as usize];
    match ops {
        [Op::Begin { .. }, Op::Shift { col, .. }, Op::Close { rule, .. }]
            if *col == expected_col && *rule == r =>
        {
            Some((None, *rule))
        }
        [Op::Begin { .. }, Op::Shift { col, .. }, Op::Need { mask_id }, Op::Close { rule, .. }]
            if *col == expected_col && *rule == r =>
        {
            Some((Some(*mask_id), *rule))
        }
        _ => None,
    }
}

fn pure_close_rules(ir: &WalkIr, ops: &[Op]) -> Option<Vec<u16>> {
    let mut out = Vec::new();
    for op in ops {
        match *op {
            Op::Close { rule, .. } => {
                if !ir.rules[rule as usize].silent {
                    out.push(rule as u16);
                }
            }
            _ => return None,
        }
    }
    Some(out)
}

fn can_skip_first_shift(ir: &WalkIr, nt: u32, r: u32, ops: &[Op]) -> bool {
    let np = &ir.nts[nt as usize];
    if np.nullable_rule == Some(r) || np.empty_rule == Some(r) {
        return false;
    }
    let first_real = ops.iter().find(|op| !matches!(op, Op::Begin { .. }));
    let col = match first_real {
        Some(Op::Shift { col, .. } | Op::LeafChild { col, .. }) => *col,
        _ => return false,
    };
    let disp = nt_dispatch(ir, nt);
    let mut seen = false;
    for e in disp {
        if e.rule == r {
            if e.col != col {
                return false;
            }
            seen = true;
        }
    }
    seen
}

fn first_tail_jump_target(ops: &[Op]) -> Option<(u32, FollowRef)> {
    for op in ops {
        if let Op::TailJump { nt, follow } = *op {
            return Some((nt, follow));
        }
    }
    None
}

fn nt_dispatch(ir: &WalkIr, nt: u32) -> &[DispatchEntry] {
    let np = &ir.nts[nt as usize];
    let d0 = np.dispatch_start as usize;
    let dlen = np.dispatch_len as usize;
    &ir.dispatch[d0..d0 + dlen]
}

fn nt_rules_of(ir: &WalkIr, nt: u32) -> Vec<u32> {
    let mut out = Vec::new();
    for r in 1..ir.rules.len() {
        if ir.rules[r].lhs == nt {
            out.push(r as u32);
        }
    }
    out
}

fn mask_set_bits(words: &[u64], eof_kind: usize) -> Vec<usize> {
    let mut bits = Vec::new();
    for (w, &word) in words.iter().enumerate() {
        let mut x = word;
        while x != 0 {
            let b = x.trailing_zeros() as usize;
            let k = w * 64 + b;
            if k <= eof_kind {
                bits.push(k);
            }
            x &= x - 1;
        }
    }
    bits
}

// ---------------------------------------------------------------------------
// Cranelift emitter
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum ActiveFollow {
    Const(Vec<u64>),
    Dyn,
}

#[derive(Clone)]
enum RetTarget {
    Nt(u32),
    Local(Block),
}

struct EmitCx<'a> {
    ir: &'a WalkIr,
    col_of: &'a [u32],
    flags: MemFlagsData,
    kinds_ptr: Value,
    count_val: Value,
    pos: Variable,
    la: Variable,
    tape_ptr: Value,
    tape_room: Value,
    tp: Variable,
    stack_ptr: Value,
    stack_room: Value,
    sp: Variable,
    need_var: Variable,
    resume_var: Variable,
    cur_follow: Vec<Variable>,
    saved_vars: Vec<Variable>,
    resume_blocks: Vec<Block>,
    // Kind domain constants.
    num_kinds: usize,
    eof_kind: usize,
    end_kind: i64,
    kind_words: usize,
    kinds_for_col: Vec<Vec<usize>>,
    kind_masks: Vec<Vec<u64>>,
    // Static follow lattice.
    nt_follow: Vec<FollowLattice>,
    frame_follow: Vec<FollowLattice>,
    frame_needs_follow: Vec<bool>,
    nt_op_count: Vec<usize>,
    // Common control-flow targets.
    done: Block,
    refused: Block,
    broken: Block,
    stack_full: Block,
    tape_full: Block,
    // Per-NT & per-rule targets.
    nt_entry: Vec<Block>,
    nt_ret: Vec<Block>,
    nt_tail_rules: Vec<Vec<u32>>,
    nt_cnt_var: Vec<Option<Variable>>,
    rule_body: Vec<Block>,
    // Continuation frames & call return sites.
    resume_entry: Vec<Block>,
    resume_body: Vec<Block>,
    call_sites: Vec<(u32, Block)>,
    // Subwalk state.
    sw_entry: Vec<Block>,
    sw_base_var: Vec<Variable>,
    // Global inline op budget.
    inline_budget: usize,
}

impl EmitCx<'_> {
    fn alloc_resume(&mut self, ok_blk: Block) -> i64 {
        self.resume_blocks.push(ok_blk);
        self.resume_blocks.len() as i64
    }

    fn emit_fetch_la(&mut self, b: &mut FunctionBuilder) {
        let read_blk = b.create_block();
        let eof_blk = b.create_block();
        let done_blk = b.create_block();
        let pos = b.use_var(self.pos);
        let has_more = b.ins().icmp(IntCC::UnsignedLessThan, pos, self.count_val);
        b.ins().brif(has_more, read_blk, &[], eof_blk, &[]);

        b.switch_to_block(read_blk);
        let off = b.ins().ishl_imm_u(pos, 2);
        let addr = b.ins().iadd(self.kinds_ptr, off);
        let k = b.ins().uload32(self.flags, addr, 0);
        b.def_var(self.la, k);
        b.ins().jump(done_blk, &[]);

        b.switch_to_block(eof_blk);
        b.set_cold_block(eof_blk);
        let end_v = b.ins().iconst(types::I64, self.end_kind);
        b.def_var(self.la, end_v);
        b.ins().jump(done_blk, &[]);

        b.switch_to_block(done_blk);
    }

    fn ensure_tape_const(&mut self, b: &mut FunctionBuilder, need: usize) {
        if need == 0 {
            return;
        }
        let ok_blk = b.create_block();
        let full_blk = b.create_block();
        let rid = self.alloc_resume(ok_blk);
        let tp = b.use_var(self.tp);
        if need == 1 {
            let room = b.ins().icmp(IntCC::UnsignedLessThan, tp, self.tape_room);
            b.ins().brif(room, ok_blk, &[], full_blk, &[]);
        } else {
            let avail = b.ins().isub(self.tape_room, tp);
            let enough = b.ins().icmp_imm_u(IntCC::UnsignedGreaterThanOrEqual, avail, need as i64);
            b.ins().brif(enough, ok_blk, &[], full_blk, &[]);
        }
        b.switch_to_block(full_blk);
        b.set_cold_block(full_blk);
        let nv = b.ins().iconst(types::I64, need as i64);
        b.def_var(self.need_var, nv);
        let rv = b.ins().iconst(types::I64, rid);
        b.def_var(self.resume_var, rv);
        b.ins().jump(self.tape_full, &[]);

        b.switch_to_block(ok_blk);
    }

    fn ensure_tape_val(&mut self, b: &mut FunctionBuilder, need_var: Variable) {
        let ok_blk = b.create_block();
        let full_blk = b.create_block();
        let rid = self.alloc_resume(ok_blk);
        let tp = b.use_var(self.tp);
        let need = b.use_var(need_var);
        let avail = b.ins().isub(self.tape_room, tp);
        let enough = b.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, avail, need);
        b.ins().brif(enough, ok_blk, &[], full_blk, &[]);

        b.switch_to_block(full_blk);
        b.set_cold_block(full_blk);
        let need_cold = b.use_var(need_var);
        b.def_var(self.need_var, need_cold);
        let rv = b.ins().iconst(types::I64, rid);
        b.def_var(self.resume_var, rv);
        b.ins().jump(self.tape_full, &[]);

        b.switch_to_block(ok_blk);
    }

    fn ensure_stack_const(&mut self, b: &mut FunctionBuilder, need: usize) {
        if need == 0 {
            return;
        }
        let ok_blk = b.create_block();
        let full_blk = b.create_block();
        let rid = self.alloc_resume(ok_blk);
        let sp = b.use_var(self.sp);
        if need == 1 {
            let room = b.ins().icmp(IntCC::UnsignedLessThan, sp, self.stack_room);
            b.ins().brif(room, ok_blk, &[], full_blk, &[]);
        } else {
            let avail = b.ins().isub(self.stack_room, sp);
            let enough = b.ins().icmp_imm_u(IntCC::UnsignedGreaterThanOrEqual, avail, need as i64);
            b.ins().brif(enough, ok_blk, &[], full_blk, &[]);
        }
        b.switch_to_block(full_blk);
        b.set_cold_block(full_blk);
        let nv = b.ins().iconst(types::I64, need as i64);
        b.def_var(self.need_var, nv);
        let rv = b.ins().iconst(types::I64, rid);
        b.def_var(self.resume_var, rv);
        b.ins().jump(self.stack_full, &[]);

        b.switch_to_block(ok_blk);
    }

    fn write_reduction_with_hi(&mut self, b: &mut FunctionBuilder, rule: u16, pos_hi: Value) {
        let tp = b.use_var(self.tp);
        let off = b.ins().ishl_imm_u(tp, 3);
        let addr = b.ins().iadd(self.tape_ptr, off);
        let packed = if rule == 0 {
            pos_hi
        } else {
            b.ins().iadd_imm_s(pos_hi, rule as i64)
        };
        b.ins().store(self.flags, packed, addr, 0);
        let tp1 = b.ins().iadd_imm_s(tp, 1);
        b.def_var(self.tp, tp1);
    }

    fn write_reduction(&mut self, b: &mut FunctionBuilder, rule: u16) {
        let pos = b.use_var(self.pos);
        let pos_hi = b.ins().ishl_imm_u(pos, 32);
        self.write_reduction_with_hi(b, rule, pos_hi);
    }

    fn push_u32_const(&mut self, b: &mut FunctionBuilder, val: u32) {
        let sp = b.use_var(self.sp);
        let off = b.ins().ishl_imm_u(sp, 2);
        let addr = b.ins().iadd(self.stack_ptr, off);
        let v = b.ins().iconst(types::I32, val as i64);
        b.ins().store(self.flags, v, addr, 0);
        let sp1 = b.ins().iadd_imm_s(sp, 1);
        b.def_var(self.sp, sp1);
    }

    /// Pushes `cur_follow` assuming caller already ensured `2 * kind_words` slots.
    fn push_cur_follow_unchecked(&mut self, b: &mut FunctionBuilder) {
        for w in 0..self.kind_words {
            let fv = b.use_var(self.cur_follow[w]);
            let lo = b.ins().ireduce(types::I32, fv);
            let hi64 = b.ins().ushr_imm_u(fv, 32);
            let hi = b.ins().ireduce(types::I32, hi64);
            let sp = b.use_var(self.sp);
            let off = b.ins().ishl_imm_u(sp, 2);
            let addr = b.ins().iadd(self.stack_ptr, off);
            b.ins().store(self.flags, lo, addr, 0);
            b.ins().store(self.flags, hi, addr, 4);
            let sp2 = b.ins().iadd_imm_s(sp, 2);
            b.def_var(self.sp, sp2);
        }
    }

    fn pop_cur_follow(&mut self, b: &mut FunctionBuilder) {
        let need = 2 * self.kind_words;
        let ok_blk = b.create_block();
        let sp = b.use_var(self.sp);
        let ok = b.ins().icmp_imm_u(IntCC::UnsignedGreaterThanOrEqual, sp, need as i64);
        b.ins().brif(ok, ok_blk, &[], self.broken, &[]);
        b.switch_to_block(ok_blk);
        for w in (0..self.kind_words).rev() {
            let sp = b.use_var(self.sp);
            let sp2 = b.ins().iadd_imm_s(sp, -2);
            b.def_var(self.sp, sp2);
            let off = b.ins().ishl_imm_u(sp2, 2);
            let addr = b.ins().iadd(self.stack_ptr, off);
            let lo = b.ins().uload32(self.flags, addr, 0);
            let hi = b.ins().uload32(self.flags, addr, 4);
            let hi_sh = b.ins().ishl_imm_u(hi, 32);
            let word = b.ins().bor(lo, hi_sh);
            b.def_var(self.cur_follow[w], word);
        }
    }

    fn eval_follow(&self, follow: FollowRef, caller: &ActiveFollow) -> ActiveFollow {
        match follow {
            FollowRef::Static(m) => ActiveFollow::Const(self.kind_masks[m as usize].clone()),
            FollowRef::Union(m) => match caller {
                ActiveFollow::Const(cw) => {
                    let mw = &self.kind_masks[m as usize];
                    ActiveFollow::Const(cw.iter().zip(mw).map(|(&a, &b)| a | b).collect())
                }
                ActiveFollow::Dyn => ActiveFollow::Dyn,
            },
        }
    }

    fn eval_follow_vals(&mut self, b: &mut FunctionBuilder, follow: FollowRef, caller: &ActiveFollow) -> Vec<Value> {
        match (follow, caller) {
            (FollowRef::Static(m), _) => self.kind_masks[m as usize]
                .iter()
                .map(|&w| b.ins().iconst(types::I64, w as i64))
                .collect(),
            (FollowRef::Union(m), ActiveFollow::Const(cw)) => {
                let mw = &self.kind_masks[m as usize];
                cw.iter()
                    .zip(mw)
                    .map(|(&a, &c)| b.ins().iconst(types::I64, (a | c) as i64))
                    .collect()
            }
            (FollowRef::Union(m), ActiveFollow::Dyn) => {
                let mut out = Vec::with_capacity(self.kind_words);
                for w in 0..self.kind_words {
                    let c = b.use_var(self.cur_follow[w]);
                    let mw = self.kind_masks[m as usize][w];
                    if mw == 0 {
                        out.push(c);
                    } else {
                        let mv = b.ins().iconst(types::I64, mw as i64);
                        out.push(b.ins().bor(c, mv));
                    }
                }
                out
            }
        }
    }

    fn store_follow_if_dyn(&mut self, b: &mut FunctionBuilder, target_nt: u32, follow: FollowRef, caller: &ActiveFollow) {
        if !matches!(self.nt_follow[target_nt as usize], FollowLattice::Dynamic) {
            return;
        }
        let vals = self.eval_follow_vals(b, follow, caller);
        for (w, v) in vals.into_iter().enumerate() {
            b.def_var(self.cur_follow[w], v);
        }
    }

    fn test_const_mask(&mut self, b: &mut FunctionBuilder, words: &[u64]) -> Value {
        let bits = mask_set_bits(words, self.eof_kind);
        let la = b.use_var(self.la);
        if bits.is_empty() {
            return b.ins().iconst(types::I8, 0);
        }
        if bits.len() <= CHAIN {
            let mut acc = None;
            for k in bits {
                let target = if k == self.eof_kind { self.end_kind } else { k as i64 };
                let eq = b.ins().icmp_imm_u(IntCC::Equal, la, target);
                acc = Some(match acc {
                    None => eq,
                    Some(prev) => b.ins().bor(prev, eq),
                });
            }
            return acc.unwrap();
        }
        let has_eof = (words[self.eof_kind / 64] >> (self.eof_kind % 64)) & 1 != 0;
        let tok_blk = b.create_block();
        let miss_blk = b.create_block();
        let join_blk = b.create_block();
        b.append_block_param(join_blk, types::I8);
        let in_range = b.ins().icmp_imm_u(IntCC::UnsignedLessThan, la, self.num_kinds as i64);
        b.ins().brif(in_range, tok_blk, &[], miss_blk, &[]);

        b.switch_to_block(tok_blk);
        let word = if self.kind_words == 1 {
            b.ins().iconst(types::I64, words[0] as i64)
        } else {
            let widx = b.ins().ushr_imm_u(la, 6);
            let mut acc = b.ins().iconst(types::I64, words[0] as i64);
            for w in 1..self.kind_words {
                let is_w = b.ins().icmp_imm_u(IntCC::Equal, widx, w as i64);
                let wv = b.ins().iconst(types::I64, words[w] as i64);
                acc = b.ins().select(is_w, wv, acc);
            }
            acc
        };
        let shifted = if self.kind_words == 1 {
            b.ins().ushr(word, la)
        } else {
            let bit = b.ins().band_imm_u(la, 63);
            b.ins().ushr(word, bit)
        };
        let bit0 = b.ins().band_imm_u(shifted, 1);
        let hit = b.ins().icmp_imm_u(IntCC::NotEqual, bit0, 0);
        b.ins().jump(join_blk, &[BlockArg::Value(hit)]);

        b.switch_to_block(miss_blk);
        let miss_res = if has_eof {
            b.ins().icmp_imm_u(IntCC::Equal, la, self.end_kind)
        } else {
            b.ins().iconst(types::I8, 0)
        };
        b.ins().jump(join_blk, &[BlockArg::Value(miss_res)]);

        b.switch_to_block(join_blk);
        b.block_params(join_blk)[0]
    }

    fn test_dyn_mask_vals(&mut self, b: &mut FunctionBuilder, mask_vals: &[Value]) -> Value {
        let la = b.use_var(self.la);
        let tok_blk = b.create_block();
        let eof_blk = b.create_block();
        let join_blk = b.create_block();
        b.append_block_param(join_blk, types::I8);
        let in_range = b.ins().icmp_imm_u(IntCC::UnsignedLessThan, la, self.num_kinds as i64);
        b.ins().brif(in_range, tok_blk, &[], eof_blk, &[]);

        b.switch_to_block(tok_blk);
        let word = if self.kind_words == 1 {
            mask_vals[0]
        } else {
            let widx = b.ins().ushr_imm_u(la, 6);
            let mut acc = mask_vals[0];
            for w in 1..self.kind_words {
                let is_w = b.ins().icmp_imm_u(IntCC::Equal, widx, w as i64);
                acc = b.ins().select(is_w, mask_vals[w], acc);
            }
            acc
        };
        let shifted = if self.kind_words == 1 {
            b.ins().ushr(word, la)
        } else {
            let bit = b.ins().band_imm_u(la, 63);
            b.ins().ushr(word, bit)
        };
        let bit0 = b.ins().band_imm_u(shifted, 1);
        let hit = b.ins().icmp_imm_u(IntCC::NotEqual, bit0, 0);
        b.ins().jump(join_blk, &[BlockArg::Value(hit)]);

        b.switch_to_block(eof_blk);
        b.set_cold_block(eof_blk);
        let is_eof = b.ins().icmp_imm_u(IntCC::Equal, la, self.end_kind);
        let eof_word = mask_vals[self.eof_kind / 64];
        let eof_bit = b.ins().ushr_imm_u(eof_word, (self.eof_kind % 64) as i64);
        let eof_set = b.ins().band_imm_u(eof_bit, 1);
        let eof_has = b.ins().icmp_imm_u(IntCC::NotEqual, eof_set, 0);
        let eof_res = b.ins().band(is_eof, eof_has);
        b.ins().jump(join_blk, &[BlockArg::Value(eof_res)]);

        b.switch_to_block(join_blk);
        b.block_params(join_blk)[0]
    }

    fn test_follow_ref(&mut self, b: &mut FunctionBuilder, follow: FollowRef, caller: &ActiveFollow) -> Value {
        match self.eval_follow(follow, caller) {
            ActiveFollow::Const(words) => self.test_const_mask(b, &words),
            ActiveFollow::Dyn => {
                let vals = self.eval_follow_vals(b, follow, caller);
                self.test_dyn_mask_vals(b, &vals)
            }
        }
    }

    fn test_active_follow(&mut self, b: &mut FunctionBuilder, active: &ActiveFollow) -> Value {
        match active {
            ActiveFollow::Const(words) => self.test_const_mask(b, words),
            ActiveFollow::Dyn => {
                let vals: Vec<Value> = (0..self.kind_words).map(|w| b.use_var(self.cur_follow[w])).collect();
                self.test_dyn_mask_vals(b, &vals)
            }
        }
    }

    fn test_static_mask(&mut self, b: &mut FunctionBuilder, mask_id: u32) -> Value {
        let words = self.kind_masks[mask_id as usize].clone();
        self.test_const_mask(b, &words)
    }

    fn register_call_site(&mut self, b: &mut FunctionBuilder, target_nt: u32) -> (u32, Block) {
        let idx = self.call_sites.len();
        let blk = b.create_block();
        self.call_sites.push((target_nt, blk));
        let cid = 1 + self.ir.frames.len() as u32 + idx as u32;
        (cid, blk)
    }

    fn emit_ret(&mut self, b: &mut FunctionBuilder, ret: &RetTarget) {
        match *ret {
            RetTarget::Nt(nt) => {
                b.ins().jump(self.nt_ret[nt as usize], &[]);
            }
            RetTarget::Local(blk) => {
                b.ins().jump(blk, &[]);
            }
        }
    }

    fn emit_kind_dispatch(
        &mut self,
        b: &mut FunctionBuilder,
        pairs: &[(usize, Block)],
        miss: Block,
    ) {
        let la = b.use_var(self.la);
        if pairs.is_empty() {
            b.ins().jump(miss, &[]);
        } else if pairs.len() <= CHAIN {
            for &(k, target) in pairs {
                let next = b.create_block();
                let imm = if k == self.eof_kind { self.end_kind } else { k as i64 };
                let is_k = b.ins().icmp_imm_u(IntCC::Equal, la, imm);
                b.ins().brif(is_k, target, &[], next, &[]);
                b.switch_to_block(next);
            }
            b.ins().jump(miss, &[]);
        } else {
            let mut targets = vec![miss; self.eof_kind + 1];
            for &(k, target) in pairs {
                if k <= self.eof_kind {
                    targets[k] = target;
                }
            }
            let eof_guard = if targets[self.eof_kind] != miss {
                let real = targets[self.eof_kind];
                let guard = b.create_block();
                targets[self.eof_kind] = guard;
                Some((guard, real))
            } else {
                None
            };
            let calls: Vec<_> = targets.iter().map(|&blk| b.func.dfg.block_call(blk, &[])).collect();
            let default = b.func.dfg.block_call(miss, &[]);
            let table = b.create_jump_table(JumpTableData::new(default, &calls));
            let idx = b.ins().ireduce(types::I32, la);
            b.ins().br_table(idx, table);
            if let Some((guard, real)) = eof_guard {
                b.switch_to_block(guard);
                let is_eof = b.ins().icmp_imm_u(IntCC::Equal, la, self.end_kind);
                b.ins().brif(is_eof, real, &[], miss, &[]);
            }
        }
    }

    fn emit_inline_acyclic(
        &mut self,
        b: &mut FunctionBuilder,
        nt: u32,
        callee_follow: &ActiveFollow,
        after: Block,
        inline_depth: usize,
    ) {
        let np = self.ir.nts[nt as usize];
        let entries: Vec<(u32, u32)> = nt_dispatch(self.ir, nt).iter().map(|e| (e.col, e.rule)).collect();
        let mut rule_blks: HashMap<u32, Block> = HashMap::new();
        let mut pairs: Vec<(usize, Block)> = Vec::new();
        for (col, r) in entries {
            let blk = *rule_blks.entry(r).or_insert_with(|| b.create_block());
            for &k in &self.kinds_for_col[col as usize] {
                pairs.push((k, blk));
            }
        }
        let miss_rule = np.empty_rule.or(np.nullable_rule);
        let miss_blk = if miss_rule.is_some() {
            b.create_block()
        } else {
            self.refused
        };
        self.emit_kind_dispatch(b, &pairs, miss_blk);
        for (r, blk) in rule_blks {
            b.switch_to_block(blk);
            let rp = &self.ir.rules[r as usize];
            let ops = &self.ir.ops[rp.ops_start as usize..rp.ops_start as usize + rp.ops_len as usize];
            let skip = can_skip_first_shift(self.ir, nt, r, ops);
            self.emit_ops(
                b,
                ops,
                callee_follow,
                &RetTarget::Local(after),
                Some(r),
                None,
                skip,
                inline_depth + 1,
            );
        }
        if let Some(mr) = miss_rule {
            b.switch_to_block(miss_blk);
            let mr_blk = b.create_block();
            let has = self.test_active_follow(b, callee_follow);
            b.ins().brif(has, mr_blk, &[], self.refused, &[]);
            b.switch_to_block(mr_blk);
            let rp = &self.ir.rules[mr as usize];
            let ops = &self.ir.ops[rp.ops_start as usize..rp.ops_start as usize + rp.ops_len as usize];
            self.emit_ops(
                b,
                ops,
                callee_follow,
                &RetTarget::Local(after),
                Some(mr),
                None,
                false,
                inline_depth + 1,
            );
        }
    }

    fn emit_collect_loop(
        &mut self,
        b: &mut FunctionBuilder,
        nt: u32,
        entry_blk: Block,
        initial_follow: &ActiveFollow,
        ret: &RetTarget,
        inline_depth: usize,
        cnt_var_override: Option<Variable>,
    ) {
        let np = self.ir.nts[nt as usize];
        let tail_rules = self.nt_tail_rules[nt as usize].clone();
        let single_tail = (tail_rules.len() == 1).then(|| tail_rules[0]);
        let cnt_var = if single_tail.is_some() {
            Some(cnt_var_override.or(self.nt_cnt_var[nt as usize]).expect("single-rule CollectLoop has pre-declared cnt_var"))
        } else {
            None
        };
        let loop_blk = b.create_block();
        let unwind_blk = b.create_block();
        let entries: Vec<(u32, u32)> = nt_dispatch(self.ir, nt).iter().map(|e| (e.col, e.rule)).collect();
        let miss_rule = np.empty_rule.or(np.nullable_rule);
        let is_tail_rule = |r: u32| tail_rules.contains(&r);

        let mut loop_rule_blks: HashMap<u32, Block> = HashMap::new();
        for &(_, r) in &entries {
            loop_rule_blks.entry(r).or_insert_with(|| b.create_block());
        }
        if let Some(mr) = miss_rule {
            loop_rule_blks.entry(mr).or_insert_with(|| b.create_block());
        }

        b.switch_to_block(entry_blk);
        if let Some(cv) = cnt_var {
            let z = b.ins().iconst(types::I64, 0);
            b.def_var(cv, z);
            b.ins().jump(loop_blk, &[]);
        } else {
            // Lazy sentinel push: push 0 ONLY if a tail rule matches first.
            let mut pairs = Vec::new();
            let mut fast_base_blks: HashMap<u32, Block> = HashMap::new();
            let mut push_sent_blks: HashMap<u32, Block> = HashMap::new();
            for &(col, r) in &entries {
                let target = if is_tail_rule(r) {
                    *push_sent_blks.entry(r).or_insert_with(|| b.create_block())
                } else {
                    *fast_base_blks.entry(r).or_insert_with(|| b.create_block())
                };
                for &k in &self.kinds_for_col[col as usize] {
                    pairs.push((k, target));
                }
            }
            let miss_blk = if miss_rule.is_some() {
                b.create_block()
            } else {
                self.refused
            };
            self.emit_kind_dispatch(b, &pairs, miss_blk);
            for (r, blk) in push_sent_blks {
                b.switch_to_block(blk);
                self.ensure_stack_const(b, 1);
                self.push_u32_const(b, 0);
                b.ins().jump(loop_rule_blks[&r], &[]);
            }
            for (r, blk) in fast_base_blks {
                b.switch_to_block(blk);
                let rp = &self.ir.rules[r as usize];
                let ops = &self.ir.ops[rp.ops_start as usize..rp.ops_start as usize + rp.ops_len as usize];
                let skip = can_skip_first_shift(self.ir, nt, r, ops);
                self.emit_ops(b, ops, initial_follow, ret, Some(r), None, skip, inline_depth);
            }
            if let Some(mr) = miss_rule {
                b.switch_to_block(miss_blk);
                let mr_blk = b.create_block();
                let has = self.test_active_follow(b, initial_follow);
                b.ins().brif(has, mr_blk, &[], self.refused, &[]);
                b.switch_to_block(mr_blk);
                if is_tail_rule(mr) {
                    self.ensure_stack_const(b, 1);
                    self.push_u32_const(b, 0);
                    b.ins().jump(loop_rule_blks[&mr], &[]);
                } else {
                    let rp = &self.ir.rules[mr as usize];
                    let ops = &self.ir.ops[rp.ops_start as usize..rp.ops_start as usize + rp.ops_len as usize];
                    self.emit_ops(b, ops, initial_follow, ret, Some(mr), None, false, inline_depth);
                }
            }
        }

        b.switch_to_block(loop_blk);
        let mut pairs = Vec::new();
        for &(col, r) in &entries {
            let target = loop_rule_blks[&r];
            for &k in &self.kinds_for_col[col as usize] {
                pairs.push((k, target));
            }
        }
        let miss_blk = if miss_rule.is_some() {
            b.create_block()
        } else {
            self.refused
        };
        self.emit_kind_dispatch(b, &pairs, miss_blk);
        if let Some(mr) = miss_rule {
            b.switch_to_block(miss_blk);
            let has = self.test_active_follow(b, initial_follow);
            b.ins().brif(has, loop_rule_blks[&mr], &[], self.refused, &[]);
        }

        for (&r, &blk) in &loop_rule_blks {
            b.switch_to_block(blk);
            let rp = &self.ir.rules[r as usize];
            let ops = &self.ir.ops[rp.ops_start as usize..rp.ops_start as usize + rp.ops_len as usize];
            let skip = can_skip_first_shift(self.ir, nt, r, ops);
            self.emit_ops(
                b,
                ops,
                initial_follow,
                &RetTarget::Local(unwind_blk),
                Some(r),
                Some((loop_blk, cnt_var)),
                skip,
                inline_depth,
            );
        }

        b.switch_to_block(unwind_blk);
        if let Some(r_cons) = single_tail {
            let cv = cnt_var.unwrap();
            let cnt = b.use_var(cv);
            let nonempty_blk = b.create_block();
            let zero_blk = b.create_block();
            let is_zero = b.ins().icmp_imm_u(IntCC::Equal, cnt, 0);
            b.ins().brif(is_zero, zero_blk, &[], nonempty_blk, &[]);
            b.switch_to_block(zero_blk);
            self.emit_ret(b, ret);

            b.switch_to_block(nonempty_blk);
            let rp = &self.ir.rules[r_cons as usize];
            if let ReduceSchedule::Lazy(m) = rp.schedule {
                let ok_blk = b.create_block();
                let has = self.test_static_mask(b, m);
                b.ins().brif(has, ok_blk, &[], self.refused, &[]);
                b.switch_to_block(ok_blk);
            }
            if !rp.silent {
                // `cv` is in `saved_vars`, so it survives `TAPE_FULL` resume cleanly.
                self.ensure_tape_val(b, cv);
                let pos = b.use_var(self.pos);
                let pos_hi = b.ins().ishl_imm_u(pos, 32);
                let wloop = b.create_block();
                let done_w = b.create_block();
                b.ins().jump(wloop, &[]);
                b.switch_to_block(wloop);
                self.write_reduction_with_hi(b, r_cons as u16, pos_hi);
                let r_cur = b.use_var(cv);
                let r_next = b.ins().iadd_imm_s(r_cur, -1);
                b.def_var(cv, r_next);
                let more = b.ins().icmp_imm_u(IntCC::NotEqual, r_next, 0);
                b.ins().brif(more, wloop, &[], done_w, &[]);
                b.switch_to_block(done_w);
            }
            self.emit_ret(b, ret);
        } else {
            let uloop = b.create_block();
            let check_blk = b.create_block();
            let sent_blk = b.create_block();
            b.ins().jump(uloop, &[]);

            b.switch_to_block(uloop);
            let sp = b.use_var(self.sp);
            let non_empty = b.ins().icmp_imm_u(IntCC::NotEqual, sp, 0);
            b.ins().brif(non_empty, check_blk, &[], self.broken, &[]);

            b.switch_to_block(check_blk);
            let sp1 = b.ins().iadd_imm_s(sp, -1);
            b.def_var(self.sp, sp1);
            let off = b.ins().ishl_imm_u(sp1, 2);
            let addr = b.ins().iadd(self.stack_ptr, off);
            let r_val = b.ins().uload32(self.flags, addr, 0);

            let mut next_blk = b.create_block();
            let is_sentinel = b.ins().icmp_imm_u(IntCC::Equal, r_val, 0);
            b.ins().brif(is_sentinel, sent_blk, &[], next_blk, &[]);
            b.switch_to_block(sent_blk);
            self.emit_ret(b, ret);

            if tail_rules.is_empty() {
                b.switch_to_block(next_blk);
                b.ins().jump(self.broken, &[]);
                return;
            }
            for (idx, &r) in tail_rules.iter().enumerate() {
                b.switch_to_block(next_blk);
                let handle_blk = b.create_block();
                let miss_blk = if idx + 1 < tail_rules.len() {
                    b.create_block()
                } else {
                    self.broken
                };
                let is_r = b.ins().icmp_imm_u(IntCC::Equal, r_val, r as i64);
                b.ins().brif(is_r, handle_blk, &[], miss_blk, &[]);

                b.switch_to_block(handle_blk);
                let rp = &self.ir.rules[r as usize];
                if let ReduceSchedule::Lazy(m) = rp.schedule {
                    let ok_blk = b.create_block();
                    let has = self.test_static_mask(b, m);
                    b.ins().brif(has, ok_blk, &[], self.refused, &[]);
                    b.switch_to_block(ok_blk);
                }
                if !rp.silent {
                    self.ensure_tape_const(b, 1);
                    self.write_reduction(b, r as u16);
                }
                b.ins().jump(uloop, &[]);
                next_blk = miss_blk;
            }
        }
    }

    fn emit_ops(
        &mut self,
        b: &mut FunctionBuilder,
        ops: &[Op],
        caller_follow: &ActiveFollow,
        ret: &RetTarget,
        owner_rule: Option<u32>,
        collect_ctx: Option<(Block, Option<Variable>)>,
        skip_first_shift: bool,
        inline_depth: usize,
    ) {
        let mut i = 0usize;
        let mut first_real_seen = false;
        let mut terminated = false;
        while i < ops.len() {
            let op = ops[i];
            match op {
                Op::Begin { .. } => {
                    i += 1;
                }
                Op::Shift { col, .. } => {
                    let skip = skip_first_shift && !first_real_seen;
                    first_real_seen = true;
                    if !skip {
                        let kinds = self.kinds_for_col[col as usize].clone();
                        let ok_blk = b.create_block();
                        let pairs: Vec<(usize, Block)> = kinds.into_iter().map(|k| (k, ok_blk)).collect();
                        self.emit_kind_dispatch(b, &pairs, self.refused);
                        b.switch_to_block(ok_blk);
                    }
                    let pos = b.use_var(self.pos);
                    let pos1 = b.ins().iadd_imm_s(pos, 1);
                    b.def_var(self.pos, pos1);
                    self.emit_fetch_la(b);
                    i += 1;
                }
                Op::LeafChild { col, rule, .. } => {
                    let skip = skip_first_shift && !first_real_seen;
                    first_real_seen = true;
                    if !skip {
                        let kinds = self.kinds_for_col[col as usize].clone();
                        let ok_blk = b.create_block();
                        let pairs: Vec<(usize, Block)> = kinds.into_iter().map(|k| (k, ok_blk)).collect();
                        self.emit_kind_dispatch(b, &pairs, self.refused);
                        b.switch_to_block(ok_blk);
                    }
                    let rp = &self.ir.rules[rule as usize];
                    let is_silent = rp.silent;
                    let lazy_mask = match rp.schedule {
                        ReduceSchedule::Lazy(m) => Some(m),
                        _ => None,
                    };
                    if !is_silent {
                        self.ensure_tape_const(b, 1);
                    }
                    let pos = b.use_var(self.pos);
                    let pos1 = b.ins().iadd_imm_s(pos, 1);
                    b.def_var(self.pos, pos1);
                    self.emit_fetch_la(b);
                    if let Some(m) = lazy_mask {
                        let ok_blk = b.create_block();
                        let has = self.test_static_mask(b, m);
                        b.ins().brif(has, ok_blk, &[], self.refused, &[]);
                        b.switch_to_block(ok_blk);
                    }
                    if !is_silent {
                        self.write_reduction(b, rule as u16);
                    }
                    i += 1;
                }
                Op::EmptyChild { rule, follow, .. } => {
                    first_real_seen = true;
                    let ok_blk = b.create_block();
                    let has = self.test_follow_ref(b, follow, caller_follow);
                    b.ins().brif(has, ok_blk, &[], self.refused, &[]);
                    b.switch_to_block(ok_blk);
                    if !self.ir.rules[rule as usize].silent {
                        self.ensure_tape_const(b, 1);
                        self.write_reduction(b, rule as u16);
                    }
                    i += 1;
                }
                Op::Need { mask_id } => {
                    first_real_seen = true;
                    let ok_blk = b.create_block();
                    let has = self.test_static_mask(b, mask_id);
                    b.ins().brif(has, ok_blk, &[], self.refused, &[]);
                    b.switch_to_block(ok_blk);
                    i += 1;
                }
                Op::Close { .. } => {
                    first_real_seen = true;
                    let mut rules_to_write = Vec::new();
                    while i < ops.len() {
                        if let Op::Close { rule, .. } = ops[i] {
                            if !self.ir.rules[rule as usize].silent {
                                rules_to_write.push(rule as u16);
                            }
                            i += 1;
                        } else {
                            break;
                        }
                    }
                    if !rules_to_write.is_empty() {
                        self.ensure_tape_const(b, rules_to_write.len());
                        let pos = b.use_var(self.pos);
                        let pos_hi = b.ins().ishl_imm_u(pos, 32);
                        for r in rules_to_write {
                            self.write_reduction_with_hi(b, r, pos_hi);
                        }
                    }
                }
                Op::CallAcyclic { nt, follow, .. } => {
                    first_real_seen = true;
                    let sk = self.ir.nts[nt as usize].scc_kind;
                    let ops_cost = self.nt_op_count[nt as usize];
                    let rest = &ops[i + 1..];
                    let caller_lat = match caller_follow {
                        ActiveFollow::Const(w) => FollowLattice::Static(w.clone()),
                        ActiveFollow::Dyn => FollowLattice::Dynamic,
                    };
                    let after_needs = ops_need_follow(rest, &caller_lat, &self.frame_needs_follow);
                    let union_nonempty_dyn = matches!(
                        (follow, caller_follow),
                        (FollowRef::Union(m), ActiveFollow::Dyn)
                            if self.kind_masks[m as usize].iter().any(|&w| w != 0)
                    );
                    let can_inline_follow = (!after_needs || !matches!(caller_follow, ActiveFollow::Dyn))
                        && !union_nonempty_dyn
                        && ops_cost <= self.inline_budget;
                    if sk == SccKind::Acyclic
                        && ops_cost <= INLINE_MAX_OPS
                        && inline_depth < INLINE_ACYCLIC_DEPTH
                        && can_inline_follow
                    {
                        self.inline_budget -= ops_cost;
                        let callee_f = self.eval_follow(follow, caller_follow);
                        let after = b.create_block();
                        self.emit_inline_acyclic(b, nt, &callee_f, after, inline_depth);
                        b.switch_to_block(after);
                        i += 1;
                        continue;
                    }
                    let callee_f = self.eval_follow(follow, caller_follow);
                    let collect_tail_changes_const = if matches!(callee_f, ActiveFollow::Const(_)) {
                        self.nt_tail_rules[nt as usize].iter().any(|&tr| {
                            let trp = &self.ir.rules[tr as usize];
                            let tops = &self.ir.ops[trp.ops_start as usize..trp.ops_start as usize + trp.ops_len as usize];
                            match first_tail_jump_target(tops) {
                                Some((_, FollowRef::Static(_))) => true,
                                Some((_, FollowRef::Union(m))) => self.kind_masks[m as usize].iter().any(|&w| w != 0),
                                None => false,
                            }
                        })
                    } else {
                        false
                    };
                    if sk == SccKind::CollectLoop
                        && ops_cost <= INLINE_MAX_OPS
                        && inline_depth < INLINE_COLLECT_DEPTH
                        && can_inline_follow
                        && !collect_tail_changes_const
                    {
                        self.inline_budget -= ops_cost;
                        let cl_entry = b.create_block();
                        let after = b.create_block();
                        b.ins().jump(cl_entry, &[]);
                        self.emit_collect_loop(
                            b,
                            nt,
                            cl_entry,
                            &callee_f,
                            &RetTarget::Local(after),
                            inline_depth + 1,
                            None,
                        );
                        b.switch_to_block(after);
                        i += 1;
                        continue;
                    }
                    let push_slots = 1 + if after_needs { 2 * self.kind_words } else { 0 };
                    self.ensure_stack_const(b, push_slots);
                    if after_needs {
                        self.push_cur_follow_unchecked(b);
                    }
                    let (cid, ret_blk) = self.register_call_site(b, nt);
                    self.push_u32_const(b, cid);
                    self.store_follow_if_dyn(b, nt, follow, caller_follow);
                    b.ins().jump(self.nt_entry[nt as usize], &[]);
                    b.switch_to_block(ret_blk);
                    if after_needs {
                        self.pop_cur_follow(b);
                    }
                    i += 1;
                }
                Op::CallMachine { nt, follow, .. } => {
                    first_real_seen = true;
                    let rest = &ops[i + 1..];
                    let caller_lat = match caller_follow {
                        ActiveFollow::Const(w) => FollowLattice::Static(w.clone()),
                        ActiveFollow::Dyn => FollowLattice::Dynamic,
                    };
                    let after_needs = ops_need_follow(rest, &caller_lat, &self.frame_needs_follow);
                    let push_slots = 1 + if after_needs { 2 * self.kind_words } else { 0 };
                    self.ensure_stack_const(b, push_slots);
                    if after_needs {
                        self.push_cur_follow_unchecked(b);
                    }
                    let (cid, ret_blk) = self.register_call_site(b, nt);
                    self.push_u32_const(b, cid);
                    self.store_follow_if_dyn(b, nt, follow, caller_follow);
                    b.ins().jump(self.nt_entry[nt as usize], &[]);
                    b.switch_to_block(ret_blk);
                    if after_needs {
                        self.pop_cur_follow(b);
                    }
                    i += 1;
                }
                Op::CallLrSubwalk { subwalk, follow, .. } => {
                    first_real_seen = true;
                    let rest = &ops[i + 1..];
                    let caller_lat = match caller_follow {
                        ActiveFollow::Const(w) => FollowLattice::Static(w.clone()),
                        ActiveFollow::Dyn => FollowLattice::Dynamic,
                    };
                    let after_needs = ops_need_follow(rest, &caller_lat, &self.frame_needs_follow);
                    let entry_nt = self.ir.subwalk_metas[subwalk as usize].entry_nt;
                    let push_slots = 1 + if after_needs { 2 * self.kind_words } else { 0 };
                    self.ensure_stack_const(b, push_slots);
                    if after_needs {
                        self.push_cur_follow_unchecked(b);
                    }
                    let (cid, ret_blk) = self.register_call_site(b, entry_nt);
                    self.push_u32_const(b, cid);
                    self.store_follow_if_dyn(b, entry_nt, follow, caller_follow);
                    b.ins().jump(self.sw_entry[subwalk as usize], &[]);
                    b.switch_to_block(ret_blk);
                    if after_needs {
                        self.pop_cur_follow(b);
                    }
                    i += 1;
                }
                Op::TailJump { nt, follow } => {
                    if let Some((loop_blk, cnt_var)) = collect_ctx {
                        if let Some(cv) = cnt_var {
                            let c = b.use_var(cv);
                            let c1 = b.ins().iadd_imm_s(c, 1);
                            b.def_var(cv, c1);
                        } else {
                            let r = owner_rule.expect("multi-rule CollectLoop tail has owner rule");
                            self.ensure_stack_const(b, 1);
                            self.push_u32_const(b, r);
                        }
                        if matches!(caller_follow, ActiveFollow::Dyn) {
                            let vals = self.eval_follow_vals(b, follow, caller_follow);
                            for (w, v) in vals.into_iter().enumerate() {
                                b.def_var(self.cur_follow[w], v);
                            }
                        }
                        b.ins().jump(loop_blk, &[]);
                    } else {
                        self.store_follow_if_dyn(b, nt, follow, caller_follow);
                        b.ins().jump(self.nt_entry[nt as usize], &[]);
                    }
                    terminated = true;
                    break;
                }
                Op::PushFrame { frame_id, target_nt, follow } => {
                    self.emit_push_frame(b, frame_id, target_nt, follow, caller_follow);
                    terminated = true;
                    break;
                }
            }
        }
        if !terminated {
            self.emit_ret(b, ret);
        }
    }

    fn emit_push_frame(
        &mut self,
        b: &mut FunctionBuilder,
        frame_id: u32,
        target_nt: u32,
        follow: FollowRef,
        caller_follow: &ActiveFollow,
    ) {
        let fid = frame_id as usize;
        let save_follow = self.frame_needs_follow[fid];
        let resume_body = self.resume_body[fid];
        let cid = 1 + frame_id;
        let entries: Vec<(u32, u32)> = nt_dispatch(self.ir, target_nt).iter().map(|e| (e.col, e.rule)).collect();
        let np = self.ir.nts[target_nt as usize];
        let target_is_dyn = matches!(self.nt_follow[target_nt as usize], FollowLattice::Dynamic);

        let mut pairs: Vec<(usize, Block)> = Vec::new();
        let mut rule_push_blocks: HashMap<u32, Block> = HashMap::new();
        let mut leaf_blocks: HashMap<(u32, Option<u32>, u32), Block> = HashMap::new();

        for (col, r) in entries {
            let target_blk = if let Some((lazy_mask, leaf_r)) = leaf_rule_of(self.ir, r, col) {
                *leaf_blocks.entry((col, lazy_mask, leaf_r)).or_insert_with(|| b.create_block())
            } else {
                *rule_push_blocks.entry(r).or_insert_with(|| b.create_block())
            };
            for &k in &self.kinds_for_col[col as usize] {
                pairs.push((k, target_blk));
            }
        }

        let miss_blk = if np.empty_rule.is_some() || np.nullable_rule.is_some() {
            b.create_block()
        } else {
            self.refused
        };
        self.emit_kind_dispatch(b, &pairs, miss_blk);

        // Inline leaf rules: zero push, zero cur_follow clobber unless resume_body expects Dyn.
        let frame_is_dyn = matches!(self.frame_follow[fid], FollowLattice::Dynamic);
        for ((_, lazy_mask, leaf_r), blk) in leaf_blocks {
            b.switch_to_block(blk);
            let is_silent = self.ir.rules[leaf_r as usize].silent;
            if !is_silent {
                self.ensure_tape_const(b, 1);
            }
            let pos = b.use_var(self.pos);
            let pos1 = b.ins().iadd_imm_s(pos, 1);
            b.def_var(self.pos, pos1);
            self.emit_fetch_la(b);
            if let Some(m) = lazy_mask {
                let ok_blk = b.create_block();
                let has = self.test_static_mask(b, m);
                b.ins().brif(has, ok_blk, &[], self.refused, &[]);
                b.switch_to_block(ok_blk);
            }
            if !is_silent {
                self.write_reduction(b, leaf_r as u16);
            }
            if frame_is_dyn
                && let ActiveFollow::Const(cw) = caller_follow
            {
                for (w, &word) in cw.iter().enumerate() {
                    let v = b.ins().iconst(types::I64, word as i64);
                    b.def_var(self.cur_follow[w], v);
                }
            }
            b.ins().jump(resume_body, &[]);
        }

        let push_slots = 1 + if save_follow { 2 * self.kind_words } else { 0 };
        for (r, blk) in rule_push_blocks {
            b.switch_to_block(blk);
            self.ensure_stack_const(b, push_slots);
            if save_follow {
                match caller_follow {
                    ActiveFollow::Dyn => self.push_cur_follow_unchecked(b),
                    ActiveFollow::Const(cw) => {
                        for &word in cw {
                            self.push_u32_const(b, word as u32);
                            self.push_u32_const(b, (word >> 32) as u32);
                        }
                    }
                }
            }
            self.push_u32_const(b, cid);
            if target_is_dyn {
                self.store_follow_if_dyn(b, target_nt, follow, caller_follow);
            }
            b.ins().jump(self.rule_body[r as usize], &[]);
        }

        if let Some(er) = np.empty_rule {
            b.switch_to_block(miss_blk);
            let ok_blk = b.create_block();
            let has = self.test_follow_ref(b, follow, caller_follow);
            b.ins().brif(has, ok_blk, &[], self.refused, &[]);
            b.switch_to_block(ok_blk);
            if !self.ir.rules[er as usize].silent {
                self.ensure_tape_const(b, 1);
                self.write_reduction(b, er as u16);
            }
            if frame_is_dyn
                && let ActiveFollow::Const(cw) = caller_follow
            {
                for (w, &word) in cw.iter().enumerate() {
                    let v = b.ins().iconst(types::I64, word as i64);
                    b.def_var(self.cur_follow[w], v);
                }
            }
            b.ins().jump(resume_body, &[]);
        } else if let Some(nr) = np.nullable_rule {
            b.switch_to_block(miss_blk);
            let ok_blk = b.create_block();
            let has = self.test_follow_ref(b, follow, caller_follow);
            b.ins().brif(has, ok_blk, &[], self.refused, &[]);
            b.switch_to_block(ok_blk);
            self.ensure_stack_const(b, push_slots);
            if save_follow {
                match caller_follow {
                    ActiveFollow::Dyn => self.push_cur_follow_unchecked(b),
                    ActiveFollow::Const(cw) => {
                        for &word in cw {
                            self.push_u32_const(b, word as u32);
                            self.push_u32_const(b, (word >> 32) as u32);
                        }
                    }
                }
            }
            self.push_u32_const(b, cid);
            if target_is_dyn {
                self.store_follow_if_dyn(b, target_nt, follow, caller_follow);
            }
            b.ins().jump(self.rule_body[nr as usize], &[]);
        }
    }

    fn emit_nt_dispatch(&mut self, b: &mut FunctionBuilder, nt: u32, active: &ActiveFollow) {
        let np = self.ir.nts[nt as usize];
        let entries: Vec<(u32, u32)> = nt_dispatch(self.ir, nt).iter().map(|e| (e.col, e.rule)).collect();
        let mut pairs: Vec<(usize, Block)> = Vec::new();
        for (col, r) in entries {
            let target = self.rule_body[r as usize];
            for &k in &self.kinds_for_col[col as usize] {
                pairs.push((k, target));
            }
        }
        let miss_rule = np.empty_rule.or(np.nullable_rule);
        let miss_blk = if miss_rule.is_some() {
            b.create_block()
        } else {
            self.refused
        };
        self.emit_kind_dispatch(b, &pairs, miss_blk);
        if let Some(mr) = miss_rule {
            b.switch_to_block(miss_blk);
            let has = self.test_active_follow(b, active);
            b.ins().brif(has, self.rule_body[mr as usize], &[], self.refused, &[]);
        }
    }

    fn emit_lr_subwalk(
        &mut self,
        b: &mut FunctionBuilder,
        sw_id: usize,
        pir: &ParseIr,
        meta: SubwalkMeta,
        silent: &[bool],
    ) {
        let entry_nt = meta.entry_nt;
        let (states, nts, eof_col) = (pir.states(), pir.nonterminals(), pir.cols() - 1);
        let sw_base_var = self.sw_base_var[sw_id];
        let eof_kind = self.eof_kind;
        let col_of = self.col_of;
        let entry_active = match &self.nt_follow[entry_nt as usize] {
            FollowLattice::Static(w) => ActiveFollow::Const(w.clone()),
            FollowLattice::Dynamic => ActiveFollow::Dyn,
            FollowLattice::Unreached => {
                b.switch_to_block(self.sw_entry[sw_id]);
                b.ins().jump(self.broken, &[]);
                return;
            }
        };

        let state_blk: Vec<Block> = (0..states).map(|_| b.create_block()).collect();
        let push_blk: Vec<Block> = (0..states).map(|_| b.create_block()).collect();
        let fetch_blk: Vec<Block> = (0..states).map(|_| b.create_block()).collect();
        let goto_blk: Vec<Block> = (0..nts).map(|_| b.create_block()).collect();
        let accept_blk = b.create_block();

        let is_silent = |r: u16| silent[r as usize];
        let count_non_silent = |rules: &[u16]| rules.iter().filter(|&&r| !is_silent(r)).count();
        let most: Vec<usize> = (0..nts)
            .map(|nt| {
                (0..states)
                    .filter_map(|u| pir.goto(u, Nt(nt as u32)))
                    .map(|to| count_non_silent(to.rules))
                    .max()
                    .unwrap_or(0)
            })
            .collect();

        b.switch_to_block(self.sw_entry[sw_id]);
        let start_blk = b.create_block();
        let in_first = self.test_static_mask(b, meta.first_mask);
        if self.ir.nts[entry_nt as usize].nullable {
            let check_follow = b.create_block();
            b.ins().brif(in_first, start_blk, &[], check_follow, &[]);
            b.switch_to_block(check_follow);
            let in_follow = self.test_active_follow(b, &entry_active);
            b.ins().brif(in_follow, start_blk, &[], self.refused, &[]);
        } else {
            b.ins().brif(in_first, start_blk, &[], self.refused, &[]);
        }
        b.switch_to_block(start_blk);
        self.ensure_stack_const(b, 1);
        let sp0 = b.use_var(self.sp);
        b.def_var(sw_base_var, sp0);
        self.push_u32_const(b, pir.initial() as u32);
        b.ins().jump(state_blk[pir.initial()], &[]);

        b.switch_to_block(accept_blk);
        let base_sp = b.use_var(sw_base_var);
        b.def_var(self.sp, base_sp);
        let ok_follow = self.test_active_follow(b, &entry_active);
        b.ins().brif(ok_follow, self.nt_ret[entry_nt as usize], &[], self.refused, &[]);

        // `push_blk` / `fetch_blk`: stack room was already ensured by Shift / Reduce.
        for s in 0..states {
            for (blk, shifted) in [(push_blk[s], false), (fetch_blk[s], true)] {
                b.switch_to_block(blk);
                self.push_u32_const(b, s as u32);
                if shifted {
                    self.emit_fetch_la(b);
                }
                b.ins().jump(state_blk[s], &[]);
            }
        }

        let mut landings: HashMap<(usize, usize), Block> = HashMap::new();
        for nt in 0..nts {
            for under in 0..states {
                if let Some(Landing { state: to, rules }) = pir.goto(under, Nt(nt as u32)) {
                    let blk = b.create_block();
                    landings.insert((under, nt), blk);
                    b.switch_to_block(blk);
                    let writable = count_non_silent(rules);
                    if writable > 0 {
                        self.ensure_tape_const(b, writable);
                        let pos = b.use_var(self.pos);
                        let pos_hi = b.ins().ishl_imm_u(pos, 32);
                        for &r in rules {
                            if !is_silent(r) {
                                self.write_reduction_with_hi(b, r, pos_hi);
                            }
                        }
                    }
                    b.ins().jump(push_blk[to], &[]);
                }
            }
            b.switch_to_block(goto_blk[nt]);
            let ok_blk = b.create_block();
            let sp = b.use_var(self.sp);
            let base_sp = b.use_var(sw_base_var);
            let above_base = b.ins().icmp(IntCC::UnsignedGreaterThan, sp, base_sp);
            let in_room = b.ins().icmp(IntCC::UnsignedLessThan, sp, self.stack_room);
            let ok = b.ins().band(above_base, in_room);
            b.ins().brif(ok, ok_blk, &[], self.broken, &[]);

            b.switch_to_block(ok_blk);
            let top = b.ins().iadd_imm_s(sp, -1);
            let off = b.ins().ishl_imm_u(top, 2);
            let addr = b.ins().iadd(self.stack_ptr, off);
            let under = b.ins().load(types::I32, self.flags, addr, 0);
            let calls: Vec<_> = (0..states)
                .map(|u| match landings.get(&(u, nt)) {
                    Some(&blk) => b.func.dfg.block_call(blk, &[]),
                    None => b.func.dfg.block_call(push_blk[0], &[]),
                })
                .collect();
            let default = b.func.dfg.block_call(self.refused, &[]);
            let table = b.create_jump_table(JumpTableData::new(default, &calls));
            b.ins().br_table(under, table);
        }

        let kind_cell = |s: usize, k: usize| {
            let c = if k == eof_kind { eof_col } else { col_of[k] as usize };
            if c > eof_col || (c == eof_col && k != eof_kind) {
                Cell::Refuse
            } else {
                pir.cell(s, Col(c as u32))
            }
        };

        for s in 0..states {
            b.switch_to_block(state_blk[s]);
            let mut blocks: HashMap<(bool, usize, Vec<u16>), Block> = HashMap::new();
            let mut steps: Vec<(Cell<'_>, Block)> = Vec::new();
            let refused_blk = self.refused;
            fn get_step<'p>(
                b: &mut FunctionBuilder,
                cell: Cell<'p>,
                refused_blk: Block,
                accept_blk: Block,
                blocks: &mut HashMap<(bool, usize, Vec<u16>), Block>,
                steps: &mut Vec<(Cell<'p>, Block)>,
            ) -> Block {
                match cell {
                    Cell::Refuse => refused_blk,
                    Cell::Accept => accept_blk,
                    Cell::Shift(to) => *blocks.entry((true, to.state, to.rules.to_vec())).or_insert_with(|| {
                        let blk = b.create_block();
                        steps.push((cell, blk));
                        blk
                    }),
                    Cell::Reduce { rule, .. } => *blocks.entry((false, rule.0 as usize, Vec::new())).or_insert_with(|| {
                        let blk = b.create_block();
                        steps.push((cell, blk));
                        blk
                    }),
                }
            }
            let mut pairs = Vec::new();
            for k in 0..=eof_kind {
                let cell = kind_cell(s, k);
                if cell != Cell::Refuse {
                    let blk = get_step(b, cell, refused_blk, accept_blk, &mut blocks, &mut steps);
                    pairs.push((k, blk));
                }
            }
            self.emit_kind_dispatch(b, &pairs, refused_blk);
            for (cell, blk) in steps {
                b.switch_to_block(blk);
                match cell {
                    Cell::Shift(Landing { state: to, rules }) => {
                        let writable = count_non_silent(rules);
                        self.ensure_stack_const(b, 1);
                        if writable > 0 {
                            self.ensure_tape_const(b, writable);
                        }
                        let pos = b.use_var(self.pos);
                        let pos1 = b.ins().iadd_imm_s(pos, 1);
                        b.def_var(self.pos, pos1);
                        if writable > 0 {
                            let pos_hi = b.ins().ishl_imm_u(pos1, 32);
                            for &r in rules {
                                if !is_silent(r) {
                                    self.write_reduction_with_hi(b, r, pos_hi);
                                }
                            }
                        }
                        b.ins().jump(fetch_blk[to], &[]);
                    }
                    Cell::Reduce { rule, len, nt } => {
                        let nt = nt.0 as usize;
                        let write_rule = usize::from(!is_silent(rule.0));
                        if len == 0 {
                            match landings.get(&(s, nt)) {
                                Some(&landing) => {
                                    let goto_rules = pir.goto(s, Nt(nt as u32)).map_or(0, |to| count_non_silent(to.rules));
                                    self.ensure_stack_const(b, 1);
                                    if write_rule + goto_rules > 0 {
                                        self.ensure_tape_const(b, write_rule + goto_rules);
                                    }
                                    if write_rule > 0 {
                                        self.write_reduction(b, rule.0);
                                    }
                                    b.ins().jump(landing, &[]);
                                }
                                None => {
                                    self.ensure_stack_const(b, 1);
                                    if write_rule > 0 {
                                        self.ensure_tape_const(b, write_rule);
                                        self.write_reduction(b, rule.0);
                                    }
                                    b.ins().jump(push_blk[0], &[]);
                                }
                            };
                        } else {
                            let sp = b.use_var(self.sp);
                            let base_sp = b.use_var(sw_base_var);
                            let avail = b.ins().isub(sp, base_sp);
                            let ok_pop = b.ins().icmp_imm_u(IntCC::UnsignedGreaterThan, avail, len as i64);
                            let cont = b.create_block();
                            b.ins().brif(ok_pop, cont, &[], self.broken, &[]);
                            b.switch_to_block(cont);
                            let need_tape = write_rule + most[nt];
                            if need_tape > 0 {
                                self.ensure_tape_const(b, need_tape);
                            }
                            if write_rule > 0 {
                                self.write_reduction(b, rule.0);
                            }
                            let sp_after = b.use_var(self.sp);
                            let new_sp = b.ins().iadd_imm_s(sp_after, -(len as i64));
                            b.def_var(self.sp, new_sp);
                            b.ins().jump(goto_blk[nt], &[]);
                        }
                    }
                    Cell::Accept | Cell::Refuse => unreachable!(),
                }
            }
        }
    }
}

fn compile(ir: &WalkIr, col_of: &[u32], verify: bool) -> Result<(Memory, WalkCode, usize), String> {
    let eof_col = ir.eof_col as usize;
    let num_kinds = col_of.len();
    let eof_kind = num_kinds;
    let end_kind = (1i64 << 32) | (eof_kind as i64);
    let kind_words = (num_kinds + 1).div_ceil(64);
    if kind_words > 256 {
        return Err("too many token kinds for structured JIT compilation".to_string());
    }
    let total_sw_table: usize = ir
        .subwalks
        .iter()
        .fold(0usize, |acc, pir| acc.saturating_add(pir.states().saturating_mul(num_kinds.saturating_add(1))));
    if total_sw_table > (1 << 20) {
        return Err("subwalk jump tables exceed structured JIT budget".to_string());
    }
    if ir.nts.len().saturating_mul(num_kinds.saturating_add(1)) > (1 << 20) {
        return Err("predictive jump tables exceed structured JIT budget".to_string());
    }

    let mut kinds_for_col: Vec<Vec<usize>> = vec![Vec::new(); eof_col];
    for (k, &c) in col_of.iter().enumerate() {
        if (c as usize) < eof_col {
            kinds_for_col[c as usize].push(k);
        }
    }

    let mut kind_masks: Vec<Vec<u64>> = vec![vec![0u64; kind_words]; ir.mask_count];
    for m in 0..ir.mask_count {
        let base = m * ir.mask_words;
        for (k, &c) in col_of.iter().enumerate() {
            let col = c as usize;
            if col < eof_col && (ir.masks[base + col / 64] >> (col % 64)) & 1 != 0 {
                kind_masks[m][k / 64] |= 1u64 << (k % 64);
            }
        }
        if (ir.masks[base + eof_col / 64] >> (eof_col % 64)) & 1 != 0 {
            kind_masks[m][eof_kind / 64] |= 1u64 << (eof_kind % 64);
        }
    }

    let (nt_follow, frame_follow) = compute_follow_lattice(ir, &kind_masks, kind_words, eof_kind);
    let frame_needs_follow = compute_frame_needs_follow(ir, &frame_follow);
    let any_dynamic_follow = nt_follow.iter().any(|f| matches!(f, FollowLattice::Dynamic))
        || frame_follow.iter().any(|f| matches!(f, FollowLattice::Dynamic));

    let n_nts = ir.nts.len();
    let nt_op_count: Vec<usize> = (0..n_nts)
        .map(|a| {
            nt_rules_of(ir, a as u32)
                .into_iter()
                .map(|r| ir.rules[r as usize].ops_len as usize)
                .sum()
        })
        .collect();

    let mut nt_tail_rules: Vec<Vec<u32>> = vec![Vec::new(); n_nts];
    for r in 1..ir.rules.len() {
        let rp = &ir.rules[r];
        let lhs = rp.lhs as usize;
        if ir.nts[lhs].scc_kind == SccKind::CollectLoop && rp.ops_len > 0 {
            let ops = &ir.ops[rp.ops_start as usize..rp.ops_start as usize + rp.ops_len as usize];
            if let Some((nt, _)) = first_tail_jump_target(ops)
                && nt as usize == lhs
            {
                nt_tail_rules[lhs].push(r as u32);
            }
        }
    }
    let nt_single_tail_rule: Vec<Option<u32>> = (0..n_nts)
        .map(|a| (nt_tail_rules[a].len() == 1).then(|| nt_tail_rules[a][0]))
        .collect();

    let mut module = module(verify)?;
    let mut sig = module.make_signature();
    sig.params.push(AbiParam::new(types::I64));
    sig.returns.push(AbiParam::new(types::I64));
    let id = module.declare_function("walk_ir", Linkage::Local, &sig).map_err(|e| e.to_string())?;
    let mut ctx = module.make_context();
    ctx.func.signature = sig;
    let mut fctx = FunctionBuilderContext::new();
    let saved_regs: usize;
    {
        let mut b = FunctionBuilder::new(&mut ctx.func, &mut fctx);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let frame = b.block_params(entry)[0];
        let flags = MemFlagsData::new().with_notrap();

        let kinds_ptr = b.ins().load(types::I64, flags, frame, F_KINDS);
        let count_val = b.ins().load(types::I64, flags, frame, F_COUNT);
        let stack_ptr = b.ins().load(types::I64, flags, frame, F_STACK);
        let stack_room = b.ins().load(types::I64, flags, frame, F_STACK_ROOM);
        let tape_ptr = b.ins().load(types::I64, flags, frame, F_TAPE);
        let tape_room = b.ins().load(types::I64, flags, frame, F_TAPE_ROOM);
        let pos0 = b.ins().load(types::I64, flags, frame, F_POS);
        let sp0 = b.ins().load(types::I64, flags, frame, F_SP);
        let tp0 = b.ins().load(types::I64, flags, frame, F_TP);
        let resume0 = b.ins().load(types::I64, flags, frame, F_RESUME);
        let regs_ptr = b.ins().load(types::I64, flags, frame, F_REGS);

        let pos = b.declare_var(types::I64);
        let la = b.declare_var(types::I64);
        let tp = b.declare_var(types::I64);
        let sp = b.declare_var(types::I64);
        let need_var = b.declare_var(types::I64);
        let resume_var = b.declare_var(types::I64);
        b.def_var(pos, pos0);
        let z0 = b.ins().iconst(types::I64, 0);
        b.def_var(la, z0);
        b.def_var(tp, tp0);
        b.def_var(sp, sp0);
        b.def_var(need_var, z0);
        b.def_var(resume_var, z0);

        let mut saved_vars: Vec<Variable> = Vec::new();
        let cur_follow: Vec<Variable> = if any_dynamic_follow {
            (0..kind_words)
                .map(|w| {
                    let v = b.declare_var(types::I64);
                    let init = if w == eof_kind / 64 {
                        1u64 << (eof_kind % 64)
                    } else {
                        0u64
                    };
                    let iv = b.ins().iconst(types::I64, init as i64);
                    b.def_var(v, iv);
                    saved_vars.push(v);
                    v
                })
                .collect()
        } else {
            Vec::new()
        };

        let nt_cnt_var: Vec<Option<Variable>> = (0..n_nts)
            .map(|a| {
                nt_single_tail_rule[a].map(|_| {
                    let v = b.declare_var(types::I64);
                    let z = b.ins().iconst(types::I64, 0);
                    b.def_var(v, z);
                    saved_vars.push(v);
                    v
                })
            })
            .collect();

        let sw_base_var: Vec<Variable> = (0..ir.subwalks.len())
            .map(|_| {
                let v = b.declare_var(types::I64);
                let z = b.ins().iconst(types::I64, 0);
                b.def_var(v, z);
                saved_vars.push(v);
                v
            })
            .collect();

        let fresh_start = b.create_block();
        let resume_dispatch = b.create_block();
        let done = b.create_block();
        let refused = b.create_block();
        let broken = b.create_block();
        let stack_full = b.create_block();
        let tape_full = b.create_block();
        let top_finish = b.create_block();

        let nt_entry: Vec<Block> = (0..n_nts).map(|_| b.create_block()).collect();
        let nt_ret: Vec<Block> = (0..n_nts).map(|_| b.create_block()).collect();
        let sw_entry: Vec<Block> = (0..ir.subwalks.len()).map(|_| b.create_block()).collect();
        let rule_body: Vec<Block> = (0..ir.rules.len()).map(|_| b.create_block()).collect();
        let resume_body: Vec<Block> = (0..ir.frames.len()).map(|_| b.create_block()).collect();
        let resume_entry: Vec<Block> = (0..ir.frames.len())
            .map(|fid| {
                if frame_needs_follow[fid] {
                    b.create_block()
                } else {
                    resume_body[fid]
                }
            })
            .collect();

        // Dispatch fresh vs resume entry.
        let is_fresh = b.ins().icmp_imm_u(IntCC::Equal, resume0, 0);
        b.ins().brif(is_fresh, fresh_start, &[], resume_dispatch, &[]);

        let mut cx = EmitCx {
            ir,
            col_of,
            flags,
            kinds_ptr,
            count_val,
            pos,
            la,
            tape_ptr,
            tape_room,
            tp,
            stack_ptr,
            stack_room,
            sp,
            need_var,
            resume_var,
            cur_follow,
            saved_vars,
            resume_blocks: Vec::new(),
            num_kinds,
            eof_kind,
            end_kind,
            kind_words,
            kinds_for_col,
            kind_masks,
            nt_follow,
            frame_follow,
            frame_needs_follow,
            nt_op_count,
            done,
            refused,
            broken,
            stack_full,
            tape_full,
            nt_entry,
            nt_ret,
            nt_tail_rules,
            nt_cnt_var,
            rule_body,
            resume_entry,
            resume_body,
            call_sites: Vec::new(),
            sw_entry,
            sw_base_var,
            inline_budget: INLINE_TOTAL_BUDGET,
        };

        // Fresh start: push top sentinel `0`, fetch initial `la`, enter `start`.
        b.switch_to_block(fresh_start);
        cx.ensure_stack_const(&mut b, 1);
        cx.push_u32_const(&mut b, 0);
        cx.emit_fetch_la(&mut b);
        if let Some(sw) = ir.nts[ir.start as usize].subwalk {
            b.ins().jump(cx.sw_entry[sw as usize], &[]);
        } else {
            b.ins().jump(cx.nt_entry[ir.start as usize], &[]);
        }

        // `top_finish`: accept iff at EOF.
        b.switch_to_block(top_finish);
        let la_end = b.use_var(cx.la);
        let at_eof = b.ins().icmp_imm_u(IntCC::Equal, la_end, cx.end_kind);
        b.ins().brif(at_eof, cx.done, &[], cx.refused, &[]);

        // Emit per-NT entry & dispatch (except `LrSubwalk`).
        for a in 0..n_nts {
            let active = match &cx.nt_follow[a] {
                FollowLattice::Static(w) => ActiveFollow::Const(w.clone()),
                FollowLattice::Dynamic => ActiveFollow::Dyn,
                FollowLattice::Unreached => {
                    b.switch_to_block(cx.nt_entry[a]);
                    b.ins().jump(cx.broken, &[]);
                    continue;
                }
            };
            match ir.nts[a].scc_kind {
                SccKind::LrSubwalk => {
                    b.switch_to_block(cx.nt_entry[a]);
                    if let Some(sw) = ir.nts[a].subwalk {
                        b.ins().jump(cx.sw_entry[sw as usize], &[]);
                    } else {
                        b.ins().jump(cx.broken, &[]);
                    }
                    continue;
                }
                SccKind::CollectLoop => {
                    cx.emit_collect_loop(
                        &mut b,
                        a as u32,
                        cx.nt_entry[a],
                        &active,
                        &RetTarget::Nt(a as u32),
                        0,
                        cx.nt_cnt_var[a],
                    );
                }
                SccKind::Acyclic | SccKind::TailLoop | SccKind::Cyclic => {
                    b.switch_to_block(cx.nt_entry[a]);
                    cx.emit_nt_dispatch(&mut b, a as u32, &active);
                }
            }
        }

        // Emit every non-subwalk, non-CollectLoop rule body.
        for r in 1..ir.rules.len() {
            let rp = &ir.rules[r];
            let lhs = rp.lhs as usize;
            let sk = ir.nts[lhs].scc_kind;
            if sk == SccKind::LrSubwalk || sk == SccKind::CollectLoop {
                continue;
            }
            let active = match &cx.nt_follow[lhs] {
                FollowLattice::Static(w) => ActiveFollow::Const(w.clone()),
                FollowLattice::Dynamic => ActiveFollow::Dyn,
                FollowLattice::Unreached => {
                    b.switch_to_block(cx.rule_body[r]);
                    b.ins().jump(cx.broken, &[]);
                    continue;
                }
            };
            b.switch_to_block(cx.rule_body[r]);
            let ops = &ir.ops[rp.ops_start as usize..rp.ops_start as usize + rp.ops_len as usize];
            let skip_first_shift = can_skip_first_shift(ir, lhs as u32, r as u32, ops);
            cx.emit_ops(
                &mut b,
                ops,
                &active,
                &RetTarget::Nt(lhs as u32),
                Some(r as u32),
                None,
                skip_first_shift,
                0,
            );
        }

        // Emit every continuation frame's `resume_entry` / `resume_body`.
        for fid in 0..ir.frames.len() {
            if matches!(cx.frame_follow[fid], FollowLattice::Unreached) {
                if cx.frame_needs_follow[fid] {
                    b.switch_to_block(cx.resume_entry[fid]);
                    b.ins().jump(cx.broken, &[]);
                }
                b.switch_to_block(cx.resume_body[fid]);
                b.ins().jump(cx.broken, &[]);
                continue;
            }
            let fp = &ir.frames[fid];
            let owner_nt = frame_owner_nt(ir, fid);
            let ops = &ir.resume_ops
                [fp.resume_ops_start as usize..fp.resume_ops_start as usize + fp.resume_ops_len as usize];
            if cx.frame_needs_follow[fid] {
                b.switch_to_block(cx.resume_entry[fid]);
                cx.pop_cur_follow(&mut b);
                b.ins().jump(cx.resume_body[fid], &[]);
            }
            b.switch_to_block(cx.resume_body[fid]);
            if !cx.frame_needs_follow[fid]
                && let Some(close_rules) = pure_close_rules(ir, ops)
            {
                let cid = 1 + fid as i64;
                let self_loop = b.create_block();
                let check_sp = b.create_block();
                let pop_same = b.create_block();
                b.ins().jump(self_loop, &[]);

                b.switch_to_block(self_loop);
                if !close_rules.is_empty() {
                    cx.ensure_tape_const(&mut b, close_rules.len());
                    let pos = b.use_var(cx.pos);
                    let pos_hi = b.ins().ishl_imm_u(pos, 32);
                    for r in close_rules {
                        cx.write_reduction_with_hi(&mut b, r, pos_hi);
                    }
                }
                let sp = b.use_var(cx.sp);
                let has_cont = b.ins().icmp_imm_u(IntCC::NotEqual, sp, 0);
                b.ins().brif(has_cont, check_sp, &[], cx.broken, &[]);

                b.switch_to_block(check_sp);
                let sp1 = b.ins().iadd_imm_s(sp, -1);
                let off = b.ins().ishl_imm_u(sp1, 2);
                let addr = b.ins().iadd(cx.stack_ptr, off);
                let next_cid = b.ins().load(types::I32, flags, addr, 0);
                let is_same = b.ins().icmp_imm_u(IntCC::Equal, next_cid, cid);
                b.ins().brif(is_same, pop_same, &[], cx.nt_ret[owner_nt as usize], &[]);

                b.switch_to_block(pop_same);
                b.def_var(cx.sp, sp1);
                b.ins().jump(self_loop, &[]);
                continue;
            }
            let active = match &cx.frame_follow[fid] {
                FollowLattice::Static(w) => ActiveFollow::Const(w.clone()),
                FollowLattice::Dynamic => ActiveFollow::Dyn,
                FollowLattice::Unreached => unreachable!("handled above"),
            };
            cx.emit_ops(&mut b, ops, &active, &RetTarget::Nt(owner_nt), None, None, false, 0);
        }

        // Emit every embedded LR subwalk.
        let silent: Vec<bool> = ir.rules.iter().enumerate().map(|(i, rp)| i == 0 || rp.silent).collect();
        for sw_id in 0..ir.subwalks.len() {
            cx.emit_lr_subwalk(&mut b, sw_id, &ir.subwalks[sw_id], ir.subwalk_metas[sw_id], &silent);
        }

        // Validate every PushFrame shares its owner NT with frame_owner_nt(ir, fid).
        for r in 1..ir.rules.len() {
            let rp = &ir.rules[r];
            let lhs = rp.lhs;
            let ops = &ir.ops[rp.ops_start as usize..rp.ops_start as usize + rp.ops_len as usize];
            for op in ops {
                if let Op::PushFrame { frame_id, .. } = *op {
                    let owner = frame_owner_nt(ir, frame_id as usize);
                    if owner != lhs {
                        return Err(format!(
                            "frame {frame_id} pushed from NT {lhs} but owned by NT {owner}"
                        ));
                    }
                }
            }
        }
        for fid in 0..ir.frames.len() {
            let owner = frame_owner_nt(ir, fid);
            let fp = &ir.frames[fid];
            let ops = &ir.resume_ops
                [fp.resume_ops_start as usize..fp.resume_ops_start as usize + fp.resume_ops_len as usize];
            for op in ops {
                if let Op::PushFrame { frame_id, .. } = *op {
                    let target_owner = frame_owner_nt(ir, frame_id as usize);
                    if target_owner != owner {
                        return Err(format!(
                            "frame {frame_id} pushed from frame {fid} (owner {owner}) but owned by NT {target_owner}"
                        ));
                    }
                }
            }
        }
        // Compute exact caller continuation sets per NT (fixed-point over TailJump).
        let mut callers: Vec<BTreeSet<u32>> = vec![BTreeSet::new(); n_nts];
        callers[ir.start as usize].insert(0);
        for r in 1..ir.rules.len() {
            let rp = &ir.rules[r];
            let ops = &ir.ops[rp.ops_start as usize..rp.ops_start as usize + rp.ops_len as usize];
            for op in ops {
                if let Op::PushFrame { frame_id, target_nt, .. } = *op {
                    callers[target_nt as usize].insert(1 + frame_id);
                }
            }
        }
        for fid in 0..ir.frames.len() {
            let fp = &ir.frames[fid];
            let ops = &ir.resume_ops
                [fp.resume_ops_start as usize..fp.resume_ops_start as usize + fp.resume_ops_len as usize];
            for op in ops {
                if let Op::PushFrame { frame_id, target_nt, .. } = *op {
                    callers[target_nt as usize].insert(1 + frame_id);
                }
            }
        }
        for (idx, &(target_nt, _)) in cx.call_sites.iter().enumerate() {
            callers[target_nt as usize].insert(1 + ir.frames.len() as u32 + idx as u32);
        }
        loop {
            let mut changed = false;
            for r in 1..ir.rules.len() {
                let rp = &ir.rules[r];
                let lhs = rp.lhs as usize;
                let ops = &ir.ops[rp.ops_start as usize..rp.ops_start as usize + rp.ops_len as usize];
                for op in ops {
                    if let Op::TailJump { nt, .. } = *op {
                        let add: Vec<u32> = callers[lhs].iter().copied().collect();
                        for c in add {
                            changed |= callers[nt as usize].insert(c);
                        }
                    }
                }
            }
            for fid in 0..ir.frames.len() {
                let owner = frame_owner_nt(ir, fid) as usize;
                let fp = &ir.frames[fid];
                let ops = &ir.resume_ops
                    [fp.resume_ops_start as usize..fp.resume_ops_start as usize + fp.resume_ops_len as usize];
                for op in ops {
                    if let Op::TailJump { nt, .. } = *op {
                        let add: Vec<u32> = callers[owner].iter().copied().collect();
                        for c in add {
                            changed |= callers[nt as usize].insert(c);
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }

        let target_of_cid = |c: u32| -> Block {
            if c == 0 {
                top_finish
            } else if (c as usize) <= ir.frames.len() {
                cx.resume_entry[c as usize - 1]
            } else {
                cx.call_sites[c as usize - 1 - ir.frames.len()].1
            }
        };

        // Emit per-NT return dispatch blocks.
        for a in 0..n_nts {
            b.switch_to_block(cx.nt_ret[a]);
            if callers[a].is_empty() {
                b.ins().jump(cx.broken, &[]);
                continue;
            }
            let ok_blk = b.create_block();
            let sp = b.use_var(cx.sp);
            let has_cont = b.ins().icmp_imm_u(IntCC::NotEqual, sp, 0);
            b.ins().brif(has_cont, ok_blk, &[], cx.broken, &[]);
            b.switch_to_block(ok_blk);
            let sp1 = b.ins().iadd_imm_s(sp, -1);
            b.def_var(cx.sp, sp1);
            let off = b.ins().ishl_imm_u(sp1, 2);
            let addr = b.ins().iadd(cx.stack_ptr, off);
            let cid = b.ins().load(types::I32, flags, addr, 0);

            if callers[a].len() <= RET_CHAIN_MAX {
                for &c in &callers[a] {
                    let next = b.create_block();
                    let is_c = b.ins().icmp_imm_u(IntCC::Equal, cid, c as i64);
                    b.ins().brif(is_c, target_of_cid(c), &[], next, &[]);
                    b.switch_to_block(next);
                }
                b.ins().jump(cx.broken, &[]);
            } else {
                let max_c = *callers[a].iter().last().unwrap() as usize;
                let mut calls = vec![b.func.dfg.block_call(cx.broken, &[]); max_c + 1];
                for &c in &callers[a] {
                    calls[c as usize] = b.func.dfg.block_call(target_of_cid(c), &[]);
                }
                let default = b.func.dfg.block_call(cx.broken, &[]);
                let table = b.create_jump_table(JumpTableData::new(default, &calls));
                b.ins().br_table(cid, table);
            }
        }

        // Guard saved register frame size (enable_probestack = false).
        if cx.saved_vars.len() > 2048 {
            return Err("saved register frame exceeds structured JIT budget".to_string());
        }
        // Cold `resume_dispatch`: reload saved variables, re-fetch `la`, jump to `resume_blocks[resume - 1]`.
        b.switch_to_block(resume_dispatch);
        b.set_cold_block(resume_dispatch);
        for (idx, &var) in cx.saved_vars.iter().enumerate() {
            let off = i32::try_from(idx.saturating_mul(8))
                .map_err(|_| "saved register offset overflows i32".to_string())?;
            let v = b.ins().load(types::I64, flags, regs_ptr, off);
            b.def_var(var, v);
        }
        cx.emit_fetch_la(&mut b);
        let r_ok = b.create_block();
        let r_in_bounds = b.ins().icmp_imm_u(
            IntCC::UnsignedLessThanOrEqual,
            resume0,
            cx.resume_blocks.len() as i64,
        );
        b.ins().brif(r_in_bounds, r_ok, &[], cx.broken, &[]);
        b.switch_to_block(r_ok);
        let r_idx64 = b.ins().iadd_imm_s(resume0, -1);
        let r_idx = b.ins().ireduce(types::I32, r_idx64);
        let r_calls: Vec<_> = cx.resume_blocks.iter().map(|&blk| b.func.dfg.block_call(blk, &[])).collect();
        let r_default = b.func.dfg.block_call(cx.broken, &[]);
        let r_table = b.create_jump_table(JumpTableData::new(r_default, &r_calls));
        b.ins().br_table(r_idx, r_table);

        // Exit blocks.
        b.switch_to_block(cx.done);
        let tp_v = b.use_var(cx.tp);
        b.ins().store(flags, tp_v, frame, F_TP);
        let c_done = b.ins().iconst(types::I64, DONE);
        b.ins().return_(&[c_done]);

        b.switch_to_block(cx.refused);
        let pos_v = b.use_var(cx.pos);
        let tp_v = b.use_var(cx.tp);
        b.ins().store(flags, pos_v, frame, F_POS);
        b.ins().store(flags, tp_v, frame, F_TP);
        let c_ref = b.ins().iconst(types::I64, REFUSED);
        b.ins().return_(&[c_ref]);

        b.switch_to_block(cx.broken);
        let c_brk = b.ins().iconst(types::I64, BROKEN);
        b.ins().return_(&[c_brk]);

        for (blk, code) in [(cx.stack_full, STACK_FULL), (cx.tape_full, TAPE_FULL)] {
            b.switch_to_block(blk);
            b.set_cold_block(blk);
            let pos_v = b.use_var(cx.pos);
            let sp_v = b.use_var(cx.sp);
            let tp_v = b.use_var(cx.tp);
            let nv = b.use_var(cx.need_var);
            let rv = b.use_var(cx.resume_var);
            b.ins().store(flags, pos_v, frame, F_POS);
            b.ins().store(flags, sp_v, frame, F_SP);
            b.ins().store(flags, tp_v, frame, F_TP);
            b.ins().store(flags, nv, frame, F_NEED);
            b.ins().store(flags, rv, frame, F_RESUME);
            for (idx, &var) in cx.saved_vars.iter().enumerate() {
                let off = i32::try_from(idx.saturating_mul(8))
                    .map_err(|_| "saved register offset overflows i32".to_string())?;
                let v = b.use_var(var);
                b.ins().store(flags, v, regs_ptr, off);
            }
            let c = b.ins().iconst(types::I64, code);
            b.ins().return_(&[c]);
        }

        saved_regs = cx.saved_vars.len();
        b.seal_all_blocks();
        b.finalize(module.target_config());
    }
    let at = define(&mut module, id, &mut ctx, "walk_ir")?;
    // SAFETY: the function at `at` was just compiled with signature `WalkCode`,
    // finalized as executable memory, and stays alive for the lifetime of
    // `Memory`.
    let code = unsafe { std::mem::transmute::<*const u8, WalkCode>(at) };
    Ok((Memory::new(module), code, saved_regs))
}
