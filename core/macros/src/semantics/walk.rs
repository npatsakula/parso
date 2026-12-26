//! Unified `WalkIr`-driven macro emitter for predictive grammars.
//!
//! Replaces the separate `Frames` and `Regions` emitters with a single code
//! generator backed by [`parso_core::walk_ir::WalkIr`]:
//!
//! - **Batch engine (`__parso_walk_batch`)**: hot state in direct local refs,
//!   `#[inline]` functions for acyclic NTs, direct left-to-right loops
//!   for `TailLoop` lists and silent rules, local collect-and-unwind loops for
//!   `CollectLoop`, and a single iterative typed continuation machine per
//!   `Cyclic` SCC with inline empty-child closing.
//! - **Pull session engine (`Walk` + `Parser`)**: unified resumable state
//!   machine driven by the same `WalkIr`, supporting `output` commit budgets,
//!   lazy lookahead, `owned_told`, `advance_kinds`, `advance_scan`, `nesting`,
//!   and `ignore` with zero per-token `kinds.push` inside slice/scan loops.
//!
//! All emitted code is safe Rust (`#![forbid(unsafe_code)]`) and includes
//! `PhantomData<(&'i (), S)>` markers on frame/value enums so grammars whose
//! rules carry no `S`-dependent types never hit `E0392`.

use std::collections::{BTreeMap, BTreeSet};

use parso_core::gplan::PlanSym;
use parso_core::walk_ir::{FollowRef, Op, ReduceSchedule, SccKind, WalkIr};
use proc_macro2::{Ident, Literal, TokenStream as TokenStream2};
use quote::{format_ident, quote};

use super::{ident, Class, Model, Via};

/// What [`emit`] produces for `semantics::entry_points`.
pub(super) struct WalkOut {
    /// `Outcome`, `Src`, `Walk`, `Parser`, and their helper types/functions.
    pub(super) session_items: TokenStream2,
    /// `__parso_walk_batch`, `__parso_semantics_tokens`, cursor-fused entry
    /// points (`parse_cursor` / `parse_one` when no subwalks), and
    /// `#[doc(hidden)] pub fn __parso_parse_tokens_lr`.
    pub(super) batch_fn: TokenStream2,
    /// True when the cursor-fused `__parso_walk_cursor` entry point was emitted.
    pub(super) has_cursor_walk: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BatchInput {
    Tokens,
    Cursor,
}

/// Precomputed metadata for a right-recursive `Rep`/`Tail` NT inside a `Cyclic`
/// SCC that the batch/cursor engines lower to a flat accumulator loop.
#[derive(Clone, Debug)]
struct CyclicListInfo {
    r_empty: u32,
    r_more: u32,
    /// Leading non-carrying exact terminal columns shifted before `item_nt`.
    prefix_shifts: Vec<u32>,
    item_nt: u32,
    /// Non-empty FIRST(a) mask bits (from `ir.dispatch` entries selecting `r_more`).
    /// `FOLLOW(item in r_more) = item_first_bits ∪ FOLLOW(a)`.
    item_first_bits: Vec<u64>,
    /// Number of container items consumed per list element (e.g., 2 for `pair -> value value`, 1 otherwise).
    items_per_elem: usize,
}

/// Precomputed analysis shared by both the batch and session emitters.
struct Ctx<'a, 'm, 'g> {
    model: &'a Model<'m, 'g>,
    ir: &'a WalkIr,
    runtime: &'a TokenStream2,
    nesting: Option<u32>,
    /// True for `Rep`/`Tail`/`Trail` lowered to `TailLoop` (built left-to-right
    /// with no `.reverse()`), and for `Acyclic` `Sep` delegating to such a tail.
    is_forward_list: Vec<bool>,
    /// Right-recursive `Rep`/`Tail` NTs inside `Cyclic` SCCs accumulated
    /// left-to-right in batch & cursor engines (leaving `emit_session` intact).
    cyclic_list: Vec<Option<CyclicListInfo>>,
    /// Active input mode while running batch/cursor codegen helpers.
    batch_input: std::cell::Cell<BatchInput>,
    /// Single exact static follow mask bits for NTs that have only one context.
    const_follow: Vec<Option<Vec<u64>>>,
    /// True when an NT accepts a runtime `follow` mask argument.
    takes_follow: Vec<bool>,
    /// True if any NT in the grammar has `takes_follow == true`.
    any_follow_arg: bool,
    /// For each `FramePlan`, whether its owner context passes a dynamic follow.
    frame_takes_follow: Vec<bool>,
    /// Static follow mask bits for frames whose owner has a single context.
    frame_const_follow: Vec<Option<Vec<u64>>>,
    /// `u64` when `mask_words == 1`, `[u64; W]` otherwise.
    follow_ty: TokenStream2,
    /// `true` if a rule needs a `began: u32` timestamp (only `Rule | Group | Action`).
    rule_needs_began: Vec<bool>,
    /// `true` if a rule can derive the empty string (needs `(tok_idx, pos)` in cursor mode).
    rule_nullable: Vec<bool>,
    /// `true` if a rule's close executes a `commit` pause in sessions.
    rule_is_commit: Vec<bool>,
    /// Unique `Cyclic` SCC IDs present in this grammar, in order.
    cyclic_sccs: Vec<u32>,
    /// For each `Cyclic` SCC ID, its `FramePlan` IDs.
    scc_frames: BTreeMap<u32, Vec<u32>>,
    /// For each `Cyclic` SCC ID, its member NT IDs.
    scc_nts: BTreeMap<u32, Vec<u32>>,
    /// For each `Cyclic` SCC ID, the non-`Silent` NT IDs whose values cross
    /// `Todo::Resume` / `batch_scc` returns.
    scc_val_nts: BTreeMap<u32, Vec<u32>>,
    /// For each `FramePlan`, which `Cyclic` SCC owns it.
    frame_scc: Vec<u32>,
    /// Whether any rule in a `Cyclic` SCC contains `Op::TailJump`.
    any_tail_jump: bool,
    /// Max tokens consumed by a commit-free `Acyclic` NT (used to inline it
    /// inside `run_inner` when `eof || len - idx > max_tokens`).
    nt_max_tokens: Vec<Option<usize>>,
    /// Max tokens consumed by one iteration of a commit-free `TailLoop` NT.
    loop_iter_max_tokens: Vec<Option<usize>>,
    /// Cached `model.syms(r)`.
    syms_of: Vec<Vec<PlanSym>>,
    /// Cached `model.carriers_of(r)`.
    carriers_of: Vec<Vec<(usize, TokenStream2, Ident)>>,
    /// Cached `model.class[a]`.
    start: u32,
}

#[derive(Clone, PartialEq, Eq)]
enum FollowLat {
    Unreachable,
    One(Vec<u64>),
    Many,
}

impl FollowLat {
    fn join(&mut self, other: &FollowLat) -> bool {
        match (self.clone(), other) {
            (_, FollowLat::Unreachable) => false,
            (FollowLat::Unreachable, x) => {
                *self = x.clone();
                true
            }
            (FollowLat::Many, _) => false,
            (FollowLat::One(_), FollowLat::Many) => {
                *self = FollowLat::Many;
                true
            }
            (FollowLat::One(a), FollowLat::One(b)) if a == *b => false,
            (FollowLat::One(_), FollowLat::One(_)) => {
                *self = FollowLat::Many;
                true
            }
        }
    }
}

/// Active rule stack entry tracked linearly across a rule's `ops` or a frame's
/// `resume_ops`.
#[derive(Clone, Copy, Debug)]
struct ActiveRule {
    rule: u32,
    next_sym: usize,
    slot: u16,
}

pub(super) fn emit(
    model: &Model<'_, '_>,
    ir: &WalkIr,
    runtime: &TokenStream2,
    tokens: &syn::Path,
    ignored: &[Ident],
    nesting: Option<u32>,
    is_bytes: bool,
) -> syn::Result<WalkOut> {
    let ctx = Ctx::new(model, ir, runtime, nesting);
    let helpers = ctx.emit_helpers();
    let has_cursor_walk = !ctx.has_subwalks() && (!is_bytes || ignored.is_empty());
    let batch_fn = if is_bytes && has_cursor_walk {
        let mut out = ctx.emit_bytes_tokens_shim();
        ctx.batch_input.set(BatchInput::Cursor);
        out.extend(ctx.emit_cursor_batch(&helpers, tokens)?);
        ctx.batch_input.set(BatchInput::Tokens);
        out
    } else {
        ctx.batch_input.set(BatchInput::Tokens);
        let mut out = ctx.emit_batch(&helpers, is_bytes)?;
        if has_cursor_walk {
            ctx.batch_input.set(BatchInput::Cursor);
            out.extend(ctx.emit_cursor_batch(&helpers, tokens)?);
            ctx.batch_input.set(BatchInput::Tokens);
        }
        out
    };
    let session_items = ctx.emit_session(tokens, ignored)?;
    Ok(WalkOut { session_items, batch_fn, has_cursor_walk })
}

impl<'a, 'm, 'g> Ctx<'a, 'm, 'g> {
    fn new(
        model: &'a Model<'m, 'g>,
        ir: &'a WalkIr,
        runtime: &'a TokenStream2,
        nesting: Option<u32>,
    ) -> Self {
        let n_nts = model.n;
        let n_rules = model.plan.rules();
        let syms_of: Vec<Vec<PlanSym>> = (0..n_rules as u32)
            .map(|r| if r == 0 { Vec::new() } else { model.syms(r) })
            .collect();
        let carriers_of: Vec<Vec<(usize, TokenStream2, Ident)>> = (0..n_rules as u32)
            .map(|r| if r == 0 { Vec::new() } else { model.carriers_of(r) })
            .collect();

        // 1. Forward list classification.
        let mut is_forward_list = vec![false; n_nts];
        for a in 0..n_nts {
            if matches!(model.class[a], Class::Rep | Class::Tail | Class::Trail)
                && ir.nts[a].scc_kind == SccKind::TailLoop
            {
                is_forward_list[a] = true;
            }
        }
        for a in 0..n_nts {
            if model.class[a] == Class::Sep && ir.nts[a].scc_kind == SccKind::Acyclic {
                let some_r = model.rule_named(a as u32, "some");
                if let Some(PlanSym::Nt(tail)) = syms_of[some_r as usize].last()
                    && model.class[*tail as usize] == Class::Tail
                    && is_forward_list[*tail as usize]
                {
                    is_forward_list[a] = true;
                }
            }
        }

        // 2. Follow lattice fixed point over `WalkIr`.
        let words = ir.mask_words;
        let mut eof_bits = vec![0u64; words];
        eof_bits[(ir.eof_col as usize) / 64] |= 1u64 << ((ir.eof_col as usize) % 64);

        let mask_bits = |m: u32| -> Vec<u64> {
            let start = m as usize * words;
            ir.masks[start..start + words].to_vec()
        };
        let eval_lat = |f: FollowRef, caller: &FollowLat| -> FollowLat {
            match f {
                FollowRef::Static(m) => FollowLat::One(mask_bits(m)),
                FollowRef::Union(m) => {
                    let mb = mask_bits(m);
                    match caller {
                        FollowLat::Unreachable => FollowLat::Unreachable,
                        FollowLat::Many => FollowLat::Many,
                        FollowLat::One(cb) => {
                            let merged: Vec<u64> = mb.iter().zip(cb).map(|(x, y)| x | y).collect();
                            FollowLat::One(merged)
                        }
                    }
                }
            }
        };

        let mut incoming = vec![FollowLat::Unreachable; n_nts];
        incoming[ir.start as usize] = FollowLat::One(eof_bits);
        let mut frame_incoming = vec![FollowLat::Unreachable; ir.frames.len()];

        let mut uses_follow = vec![false; n_nts];
        for a in 0..n_nts {
            if ir.nts[a].nullable || ir.nts[a].scc_kind == SccKind::LrSubwalk {
                uses_follow[a] = true;
            }
        }

        let scan_ops = |ops: &[Op],
                        caller: &FollowLat,
                        incoming: &mut [FollowLat],
                        frame_incoming: &mut [FollowLat],
                        uses_follow: &mut [bool],
                        owner_nt: usize,
                        changed: &mut bool| {
            for &op in ops {
                match op {
                    Op::EmptyChild { follow: FollowRef::Union(_), .. } => {
                        if !uses_follow[owner_nt] {
                            uses_follow[owner_nt] = true;
                            *changed = true;
                        }
                    }
                    Op::CallAcyclic { nt, follow, .. }
                    | Op::CallMachine { nt, follow, .. }
                    | Op::TailJump { nt, follow } => {
                        let lat = eval_lat(follow, caller);
                        if incoming[nt as usize].join(&lat) {
                            *changed = true;
                        }
                        if matches!(follow, FollowRef::Union(_)) && uses_follow[nt as usize] && !uses_follow[owner_nt] {
                            uses_follow[owner_nt] = true;
                            *changed = true;
                        }
                    }
                    Op::CallLrSubwalk { subwalk, follow, .. } => {
                        let nt = ir.subwalk_metas[subwalk as usize].entry_nt;
                        let lat = eval_lat(follow, caller);
                        if incoming[nt as usize].join(&lat) {
                            *changed = true;
                        }
                        if matches!(follow, FollowRef::Union(_)) && uses_follow[nt as usize] && !uses_follow[owner_nt] {
                            uses_follow[owner_nt] = true;
                            *changed = true;
                        }
                    }
                    Op::PushFrame { frame_id, target_nt, follow } => {
                        let lat = eval_lat(follow, caller);
                        if incoming[target_nt as usize].join(&lat) {
                            *changed = true;
                        }
                        if frame_incoming[frame_id as usize].join(caller) {
                            *changed = true;
                        }
                        if matches!(follow, FollowRef::Union(_)) && uses_follow[target_nt as usize] && !uses_follow[owner_nt] {
                            uses_follow[owner_nt] = true;
                            *changed = true;
                        }
                    }
                    Op::Begin { .. }
                    | Op::Shift { .. }
                    | Op::LeafChild { .. }
                    | Op::EmptyChild { follow: FollowRef::Static(_), .. }
                    | Op::Need { .. }
                    | Op::Close { .. } => {}
                }
            }
        };

        let mut changed = true;
        while changed {
            changed = false;
            for r in 1..n_rules {
                let rp = &ir.rules[r];
                let lhs = rp.lhs as usize;
                let caller = incoming[lhs].clone();
                if caller == FollowLat::Unreachable {
                    continue;
                }
                let o0 = rp.ops_start as usize;
                let olen = rp.ops_len as usize;
                scan_ops(
                    &ir.ops[o0..o0 + olen],
                    &caller,
                    &mut incoming,
                    &mut frame_incoming,
                    &mut uses_follow,
                    lhs,
                    &mut changed,
                );
            }
            for f in 0..ir.frames.len() {
                let caller = frame_incoming[f].clone();
                if caller == FollowLat::Unreachable {
                    continue;
                }
                let owner_nt = ir.rules[ir.frame_slots(f as u32)[0].rule as usize].lhs as usize;
                let fp = &ir.frames[f];
                let r0 = fp.resume_ops_start as usize;
                let rlen = fp.resume_ops_len as usize;
                let prev_use = uses_follow[owner_nt];
                scan_ops(
                    &ir.resume_ops[r0..r0 + rlen],
                    &caller,
                    &mut incoming,
                    &mut frame_incoming,
                    &mut uses_follow,
                    owner_nt,
                    &mut changed,
                );
                if uses_follow[owner_nt] != prev_use {
                    changed = true;
                }
            }
        }

        let mut const_follow = vec![None; n_nts];
        let mut takes_follow = vec![false; n_nts];
        for a in 0..n_nts {
            if !uses_follow[a] {
                continue;
            }
            match &incoming[a] {
                FollowLat::One(bits) => const_follow[a] = Some(bits.clone()),
                FollowLat::Many => takes_follow[a] = true,
                FollowLat::Unreachable => {}
            }
        }
        // Any frame whose resume_ops references a `Union` follow for a callee
        // that uses follow (or an `EmptyChild { follow: Union(_) }`) needs the
        // owner's follow mask if the owner is dynamic.
        let mut frame_takes_follow = vec![false; ir.frames.len()];
        let mut frame_const_follow = vec![None; ir.frames.len()];
        for f in 0..ir.frames.len() {
            let fp = &ir.frames[f];
            let r0 = fp.resume_ops_start as usize;
            let rlen = fp.resume_ops_len as usize;
            let needs = ir.resume_ops[r0..r0 + rlen].iter().any(|op| match *op {
                Op::EmptyChild { follow: FollowRef::Union(_), .. } => true,
                Op::CallAcyclic { nt, follow: FollowRef::Union(_), .. }
                | Op::CallMachine { nt, follow: FollowRef::Union(_), .. }
                | Op::TailJump { nt, follow: FollowRef::Union(_) }
                | Op::PushFrame { target_nt: nt, follow: FollowRef::Union(_), .. } => {
                    uses_follow[nt as usize]
                }
                Op::CallLrSubwalk { subwalk, follow: FollowRef::Union(_), .. } => {
                    uses_follow[ir.subwalk_metas[subwalk as usize].entry_nt as usize]
                }
                _ => false,
            });
            match &frame_incoming[f] {
                FollowLat::One(bits) => frame_const_follow[f] = Some(bits.clone()),
                FollowLat::Many if needs => frame_takes_follow[f] = true,
                _ => {}
            }
        }
        // Propagate `frame_takes_follow` transitively across `PushFrame` inside `resume_ops`,
        // and to each frame's `owner_nt`.
        let mut fchanged = true;
        while fchanged {
            fchanged = false;
            for f in 0..ir.frames.len() {
                if !frame_takes_follow[f] {
                    continue;
                }
                let owner_nt = ir.rules[ir.frame_slots(f as u32)[0].rule as usize].lhs as usize;
                if !takes_follow[owner_nt] {
                    takes_follow[owner_nt] = true;
                    fchanged = true;
                }
                // Any parent frame whose resume_ops pushes `f` also needs `caller_follow`.
                for pf in 0..ir.frames.len() {
                    if frame_takes_follow[pf] {
                        continue;
                    }
                    let pfp = &ir.frames[pf];
                    let r0 = pfp.resume_ops_start as usize;
                    let rlen = pfp.resume_ops_len as usize;
                    if ir.resume_ops[r0..r0 + rlen]
                        .iter()
                        .any(|op| matches!(*op, Op::PushFrame { frame_id, .. } if frame_id as usize == f))
                    {
                        match &frame_incoming[pf] {
                            FollowLat::One(bits) => frame_const_follow[pf] = Some(bits.clone()),
                            FollowLat::Many => {
                                frame_takes_follow[pf] = true;
                                fchanged = true;
                            }
                            FollowLat::Unreachable => {}
                        }
                    }
                }
            }
        }

        let any_follow_arg = takes_follow.iter().any(|&b| b) || frame_takes_follow.iter().any(|&b| b);
        let follow_ty = if words == 1 {
            quote! { u64 }
        } else {
            quote! { [u64; #words] }
        };

        let rule_needs_began: Vec<bool> = (0..n_rules as u32)
            .map(|r| r > 0 && model.is_enum(model.lhs(r)))
            .collect();
        let mut nt_nullable = vec![false; n_nts];
        let mut null_changed = true;
        while null_changed {
            null_changed = false;
            for a in 0..n_nts {
                if nt_nullable[a] {
                    continue;
                }
                if model.rules_of[a].iter().any(|&r| {
                    syms_of[r as usize].iter().all(|s| match *s {
                        PlanSym::Nt(b) => nt_nullable[b as usize],
                        _ => false,
                    })
                }) {
                    nt_nullable[a] = true;
                    null_changed = true;
                }
            }
        }
        let rule_nullable: Vec<bool> = (0..n_rules)
            .map(|r| {
                r > 0
                    && syms_of[r].iter().all(|s| match *s {
                        PlanSym::Nt(b) => nt_nullable[b as usize],
                        _ => false,
                    })
            })
            .collect();
        let rule_is_commit: Vec<bool> = (0..n_rules as u32)
            .map(|r| r > 0 && model.is_commit(r))
            .collect();

        // Collect Cyclic SCC metadata.
        let mut scc_nts: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for a in 0..n_nts as u32 {
            if ir.nts[a as usize].scc_kind == SccKind::Cyclic {
                scc_nts.entry(ir.nts[a as usize].scc).or_default().push(a);
            }
        }
        let cyclic_sccs: Vec<u32> = scc_nts.keys().copied().collect();
        let mut scc_frames: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        let mut frame_scc = vec![0u32; ir.frames.len()];
        for f in 0..ir.frames.len() as u32 {
            let owner_lhs = ir.rules[ir.frame_slots(f)[0].rule as usize].lhs;
            let scc = ir.nts[owner_lhs as usize].scc;
            frame_scc[f as usize] = scc;
            scc_frames.entry(scc).or_default().push(f);
        }
        let mut scc_val_nts: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for &scc in &cyclic_sccs {
            let vals: Vec<u32> = scc_nts[&scc]
                .iter()
                .copied()
                .filter(|&a| model.class[a as usize] != Class::Silent)
                .collect();
            scc_val_nts.insert(scc, vals);
        }
        let any_tail_jump = ir.ops.iter().chain(&ir.resume_ops).any(|op| matches!(op, Op::TailJump { .. }));

        // 3. Commit-free reachability (`nt_has_commit`) for session fast paths.
        let mut nt_has_commit = vec![false; n_nts];
        for r in 1..n_rules {
            if rule_is_commit[r] {
                nt_has_commit[ir.rules[r].lhs as usize] = true;
            }
        }
        let mut cchanged = true;
        while cchanged {
            cchanged = false;
            for r in 1..n_rules {
                let lhs = ir.rules[r].lhs as usize;
                if nt_has_commit[lhs] {
                    continue;
                }
                let rp = &ir.rules[r];
                let o0 = rp.ops_start as usize;
                let olen = rp.ops_len as usize;
                for &op in &ir.ops[o0..o0 + olen] {
                    let hit = match op {
                        Op::LeafChild { rule, .. }
                        | Op::EmptyChild { rule, .. }
                        | Op::Close { rule, .. } => rule_is_commit[rule as usize],
                        Op::CallAcyclic { nt, .. }
                        | Op::CallMachine { nt, .. }
                        | Op::TailJump { nt, .. }
                        | Op::PushFrame { target_nt: nt, .. } => nt_has_commit[nt as usize],
                        Op::CallLrSubwalk { subwalk, .. } => {
                            nt_has_commit[ir.subwalk_metas[subwalk as usize].entry_nt as usize]
                        }
                        Op::Begin { .. } | Op::Shift { .. } | Op::Need { .. } => false,
                    };
                    if hit {
                        nt_has_commit[lhs] = true;
                        cchanged = true;
                        break;
                    }
                }
            }
        }

        // 4. Conservative max-tokens-consumed bounds for commit-free `Acyclic` NTs
        //    and single iterations of commit-free `TailLoop` NTs.
        let mut nt_max_tokens: Vec<Option<usize>> = vec![None; n_nts];
        let mut tchanged = true;
        while tchanged {
            tchanged = false;
            for a in 0..n_nts {
                if nt_max_tokens[a].is_some()
                    || ir.nts[a].scc_kind != SccKind::Acyclic
                    || nt_has_commit[a]
                    || model.rules_of[a].len() > 8
                {
                    continue;
                }
                let mut max_c = 0usize;
                let mut ok = true;
                for &r in &model.rules_of[a] {
                    let rp = &ir.rules[r as usize];
                    let o0 = rp.ops_start as usize;
                    let olen = rp.ops_len as usize;
                    let mut c = 0usize;
                    for &op in &ir.ops[o0..o0 + olen] {
                        match op {
                            Op::Shift { .. } | Op::LeafChild { .. } => c += 1,
                            Op::Begin { .. } | Op::EmptyChild { .. } | Op::Need { .. } | Op::Close { .. } => {}
                            Op::CallAcyclic { nt, .. } => match nt_max_tokens[nt as usize] {
                                Some(sub) => c += sub,
                                None => {
                                    ok = false;
                                    break;
                                }
                            },
                            Op::CallMachine { .. }
                            | Op::CallLrSubwalk { .. }
                            | Op::TailJump { .. }
                            | Op::PushFrame { .. } => {
                                ok = false;
                                break;
                            }
                        }
                    }
                    if !ok {
                        break;
                    }
                    max_c = max_c.max(c);
                }
                if ok && max_c <= 32 {
                    nt_max_tokens[a] = Some(max_c);
                    tchanged = true;
                }
            }
        }

        let mut loop_iter_max_tokens: Vec<Option<usize>> = vec![None; n_nts];
        for a in 0..n_nts {
            if ir.nts[a].scc_kind != SccKind::TailLoop
                || nt_has_commit[a]
                || model.rules_of[a].len() > 8
            {
                continue;
            }
            let mut max_c = 0usize;
            let mut ok = true;
            for &r in &model.rules_of[a] {
                let rp = &ir.rules[r as usize];
                let o0 = rp.ops_start as usize;
                let olen = rp.ops_len as usize;
                let mut c = 0usize;
                for &op in &ir.ops[o0..o0 + olen] {
                    match op {
                        Op::Shift { .. } | Op::LeafChild { .. } => c += 1,
                        Op::Begin { .. } | Op::EmptyChild { .. } | Op::Need { .. } | Op::Close { .. } => {}
                        Op::TailJump { nt, .. } if nt as usize == a => {}
                        Op::CallAcyclic { nt, .. } => match nt_max_tokens[nt as usize] {
                            Some(sub) => c += sub,
                            None => {
                                ok = false;
                                break;
                            }
                        },
                        _ => {
                            ok = false;
                            break;
                        }
                    }
                }
                if !ok {
                    break;
                }
                max_c = max_c.max(c);
            }
            if ok && max_c <= 32 {
                loop_iter_max_tokens[a] = Some(max_c);
            }
        }

        // Classify right-recursive Rep/Tail NTs inside Cyclic SCCs eligible for
        // flat accumulator loops in batch/cursor engines.
        // Derived directly from `model` + `ir` (WalkIr only emits `Op::TailJump`
        // for silent rules, never for carrying list tails).
        let mut cyclic_list: Vec<Option<CyclicListInfo>> = vec![None; n_nts];
        let words_cl = ir.mask_words;
        for a in 0..n_nts {
            if !matches!(model.class[a], Class::Rep | Class::Tail)
                || model.is_silent(&PlanSym::Nt(a as u32))
                || ir.nts[a].scc_kind != SccKind::Cyclic
                || ir.nts[a].nullable_rule.is_some()
                || model.rules_of[a].len() != 2
            {
                continue;
            }
            let r0 = model.rules_of[a][0];
            let r1 = model.rules_of[a][1];
            let (r_empty, r_more) = if syms_of[r0 as usize].is_empty() && !syms_of[r1 as usize].is_empty() {
                (r0, r1)
            } else if syms_of[r1 as usize].is_empty() && !syms_of[r0 as usize].is_empty() {
                (r1, r0)
            } else {
                continue;
            };
            if ir.rules[r_more as usize].bumps_depth || ir.rules[r_empty as usize].bumps_depth {
                continue;
            }
            let syms = &syms_of[r_more as usize];
            if syms.len() < 2 {
                continue;
            }
            let Some(&PlanSym::Nt(tail_nt)) = syms.last() else { continue };
            let Some(&PlanSym::Nt(item_nt)) = syms.get(syms.len() - 2) else { continue };
            if tail_nt as usize != a
                || item_nt as usize == a
                || model.class[item_nt as usize] == Class::Silent
            {
                continue;
            }
            let mut prefix_shifts = Vec::with_capacity(syms.len() - 2);
            let mut ok = true;
            for s in &syms[..syms.len() - 2] {
                match s {
                    PlanSym::Term(col) if !model.carries(s) => prefix_shifts.push(*col),
                    _ => {
                        ok = false;
                        break;
                    }
                }
            }
            if !ok {
                continue;
            }
            // Check schedule soundness: `r_more` reduces at list end (on FOLLOW(a)).
            let sched_ok = match ir.rules[r_more as usize].schedule {
                ReduceSchedule::Eager | ReduceSchedule::Empty => true,
                ReduceSchedule::Lazy(m) => {
                    if takes_follow[a] {
                        false
                    } else if let Some(ref cf) = const_follow[a] {
                        let ms = m as usize * words_cl;
                        cf.iter().zip(&ir.masks[ms..ms + words_cl]).all(|(c, mb)| (c & !mb) == 0)
                    } else {
                        false
                    }
                }
            };
            if !sched_ok {
                continue;
            }
            let nt_plan = &ir.nts[a];
            let mut item_first_bits = vec![0u64; words_cl];
            let dstart = nt_plan.dispatch_start as usize;
            let dend = dstart + nt_plan.dispatch_len as usize;
            for entry in &ir.dispatch[dstart..dend] {
                if entry.rule == r_more {
                    let c = entry.col as usize;
                    item_first_bits[c / 64] |= 1u64 << (c % 64);
                }
            }
            let items_per_elem = if model.rules_of[item_nt as usize].len() == 1 {
                let ir_id = model.rules_of[item_nt as usize][0];
                let rsyms = &syms_of[ir_id as usize];
                if !rsyms.is_empty()
                    && rsyms.iter().all(|s| matches!(s, PlanSym::Nt(_)) && !model.is_silent(s))
                {
                    rsyms.len()
                } else {
                    1
                }
            } else {
                1
            };
            cyclic_list[a] = Some(CyclicListInfo {
                r_empty,
                r_more,
                prefix_shifts,
                item_nt,
                item_first_bits,
                items_per_elem,
            });
        }
        // Clear any cyclic_list whose item_nt is itself a cyclic_list (keeps lowering simple).
        let cl_flags: Vec<bool> = cyclic_list.iter().map(|c| c.is_some()).collect();
        for slot in &mut cyclic_list {
            if let Some(info) = slot
                && cl_flags[info.item_nt as usize]
            {
                *slot = None;
            }
        }

        Ctx {
            model,
            ir,
            runtime,
            nesting,
            is_forward_list,
            cyclic_list,
            batch_input: std::cell::Cell::new(BatchInput::Tokens),
            const_follow,
            takes_follow,
            any_follow_arg,
            frame_takes_follow,
            frame_const_follow,
            follow_ty,
            rule_needs_began,
            rule_nullable,
            rule_is_commit,
            cyclic_sccs,
            scc_frames,
            scc_nts,
            scc_val_nts,
            frame_scc,
            any_tail_jump,
            nt_max_tokens,
            loop_iter_max_tokens,
            syms_of,
            carriers_of,
            start: ir.start,
        }
    }

    fn needs_pending_ret(&self, nt: u32) -> bool {
        !self.is_silent_nt(nt) || self.nesting.is_some()
    }

    fn kind_pat(&self, col: u32) -> TokenStream2 {
        if col == self.ir.eof_col {
            let rt = self.runtime;
            quote! { #rt::source::TK_END }
        } else {
            let name = crate::descent::kind_const(col);
            quote! { super::#name }
        }
    }

    fn mask_bits(&self, mask_id: u32) -> &[u64] {
        let w = self.ir.mask_words;
        let s = mask_id as usize * w;
        &self.ir.masks[s..s + w]
    }

    fn bits_cols(&self, bits: &[u64]) -> Vec<u32> {
        let mut cols = Vec::new();
        for col in 0..=self.ir.eof_col {
            if ((bits[(col as usize) / 64] >> (col % 64)) & 1) != 0 {
                cols.push(col);
            }
        }
        cols
    }

    fn bits_literal(&self, bits: &[u64]) -> TokenStream2 {
        if self.ir.mask_words == 1 {
            let v = Literal::u64_suffixed(bits[0]);
            quote! { #v }
        } else {
            let vs = bits.iter().map(|&x| Literal::u64_suffixed(x));
            quote! { [#(#vs),*] }
        }
    }

    fn bits_is_zero(&self, bits: &[u64]) -> bool {
        bits.iter().all(|&x| x == 0)
    }

    fn bits_pat_check(&self, la_expr: TokenStream2, bits: &[u64]) -> TokenStream2 {
        let cols = self.bits_cols(bits);
        match cols.as_slice() {
            [] => quote! { false },
            [only] => {
                let p = self.kind_pat(*only);
                quote! { #la_expr == #p }
            }
            many => {
                let ps = many.iter().map(|&c| self.kind_pat(c));
                quote! { ::core::matches!(#la_expr, #(#ps)|*) }
            }
        }
    }

    /// Evaluates a `FollowRef` into either a static bit slice check or a runtime
    /// `FollowMask` expression relative to `caller_follow`.
    fn union_bits_with_follow(&self, mb: &[u64], caller_follow: Option<&FollowExpr>) -> FollowExpr {
        match caller_follow {
            None => FollowExpr::Static(mb.to_vec()),
            Some(FollowExpr::Static(cb)) => {
                let merged: Vec<u64> = mb.iter().zip(cb).map(|(x, y)| x | y).collect();
                FollowExpr::Static(merged)
            }
            Some(FollowExpr::Dyn(cf)) => {
                if self.bits_is_zero(mb) {
                    FollowExpr::Dyn(cf.clone())
                } else if self.ir.mask_words == 1 {
                    let lit = Literal::u64_suffixed(mb[0]);
                    FollowExpr::Dyn(quote! { (#cf | #lit) })
                } else {
                    let words = self.ir.mask_words;
                    let parts = (0..words).map(|i| {
                        let lit = Literal::u64_suffixed(mb[i]);
                        quote! { (#cf[#i] | #lit) }
                    });
                    FollowExpr::Dyn(quote! { [#(#parts),*] })
                }
            }
        }
    }

    fn follow_expr(&self, f: FollowRef, caller_follow: Option<&FollowExpr>) -> FollowExpr {
        match f {
            FollowRef::Static(m) => FollowExpr::Static(self.mask_bits(m).to_vec()),
            FollowRef::Union(m) => self.union_bits_with_follow(self.mask_bits(m), caller_follow),
        }
    }

    fn follow_arg_for_callee(&self, callee: u32, f: FollowRef, caller_follow: Option<&FollowExpr>) -> Option<TokenStream2> {
        if !self.takes_follow[callee as usize] {
            return None;
        }
        Some(match self.follow_expr(f, caller_follow) {
            FollowExpr::Static(bits) => self.bits_literal(&bits),
            FollowExpr::Dyn(expr) => expr,
        })
    }

    fn follow_has_check(&self, la_expr: TokenStream2, f: &FollowExpr) -> TokenStream2 {
        match f {
            FollowExpr::Static(bits) => self.bits_pat_check(la_expr, bits),
            FollowExpr::Dyn(expr) => quote! { __parso_mask_has(#expr, #la_expr) },
        }
    }

    fn has_subwalks(&self) -> bool {
        !self.ir.subwalks.is_empty()
    }

    fn batch_generics(&self) -> TokenStream2 {
        if self.has_subwalks() {
            quote! { <'i, 's, S: Semantics<'i>> }
        } else {
            quote! { <'i, S: Semantics<'i>> }
        }
    }

    fn batch_spans_ty(&self) -> TokenStream2 {
        if self.has_subwalks() {
            quote! { &'s [(u32, u32)] }
        } else {
            quote! { &[(u32, u32)] }
        }
    }

    fn batch_sw_params(&self) -> TokenStream2 {
        if self.has_subwalks() {
            quote! { , sub_build: &mut Build<'i, 's, S>, sub_stack: &mut ::std::vec::Vec<u32> }
        } else {
            TokenStream2::new()
        }
    }

    fn batch_sw_args(&self) -> TokenStream2 {
        if self.has_subwalks() {
            quote! { , sub_build, sub_stack }
        } else {
            TokenStream2::new()
        }
    }

    fn emit_subwalk_statics(&self) -> TokenStream2 {
        if !self.has_subwalks() {
            return TokenStream2::new();
        }
        let rt = self.runtime;
        let rt_str = rt.to_string();
        let statics = self.ir.subwalks.iter().enumerate().map(|(sw, pir)| {
            let name = format_ident!("__PARSO_SUBWALK_{sw}");
            let baked: TokenStream2 = pir.bake(&rt_str).parse().expect("baked ParseIr");
            quote! {
                static #name: #rt::ir_walk::ParseIr = #baked;
            }
        });
        quote! { #(#statics)* }
    }

    fn emit_helpers(&self) -> TokenStream2 {
        let need_col = self.any_follow_arg || self.has_subwalks();
        if !need_col {
            return TokenStream2::new();
        }
        let col_arms = (0..self.ir.eof_col).map(|col| {
            let pat = self.kind_pat(col);
            let lit = Literal::u32_unsuffixed(col);
            quote! { #pat => #lit, }
        });
        let eof_pat = self.kind_pat(self.ir.eof_col);
        let eof_lit = Literal::u32_unsuffixed(self.ir.eof_col);
        let invalid_lit = Literal::u32_unsuffixed(self.ir.eof_col + 1);
        let mask_fn = if self.any_follow_arg {
            let follow_ty = &self.follow_ty;
            let has_body = if self.ir.mask_words == 1 {
                quote! {
                    let c = __parso_col_of(k);
                    c < 64 && ((mask >> c) & 1) != 0
                }
            } else {
                let words = self.ir.mask_words;
                quote! {
                    let c = __parso_col_of(k) as usize;
                    let w = c / 64;
                    w < #words && ((mask[w] >> (c % 64)) & 1) != 0
                }
            };
            quote! {
                #[inline]
                fn __parso_mask_has(mask: #follow_ty, k: u8) -> bool {
                    #has_body
                }
            }
        } else {
            TokenStream2::new()
        };
        quote! {
            #[inline]
            fn __parso_col_of(k: u8) -> u32 {
                match k {
                    #(#col_arms)*
                    #eof_pat => #eof_lit,
                    _ => #invalid_lit,
                }
            }

            #mask_fn
        }
    }

    fn is_silent_nt(&self, a: u32) -> bool {
        self.model.class[a as usize] == Class::Silent
    }

    fn nt_total_ops(&self, a: u32) -> usize {
        self.model.rules_of[a as usize]
            .iter()
            .map(|&r| self.ir.rules[r as usize].ops_len as usize)
            .sum()
    }

    fn rule_ops(&self, r: u32) -> &[Op] {
        let rp = &self.ir.rules[r as usize];
        &self.ir.ops[rp.ops_start as usize..(rp.ops_start + rp.ops_len) as usize]
    }

    fn frame_resume_ops(&self, fid: u32) -> &[Op] {
        let fp = &self.ir.frames[fid as usize];
        &self.ir.resume_ops[fp.resume_ops_start as usize..(fp.resume_ops_start + fp.resume_ops_len) as usize]
    }

    fn is_direct_cyclic_rule(&self, r: u32) -> bool {
        !self.rule_ops(r).iter().any(|op| matches!(op, Op::PushFrame { .. } | Op::TailJump { .. }))
    }

    fn ops_have_tail_jump_rec(&self, ops: &[Op], seen_frames: &mut BTreeSet<u32>) -> bool {
        for &op in ops {
            match op {
                Op::TailJump { .. } => return true,
                Op::PushFrame { frame_id, .. } => {
                    if seen_frames.insert(frame_id)
                        && self.ops_have_tail_jump_rec(self.frame_resume_ops(frame_id), seen_frames)
                    {
                        return true;
                    }
                }
                _ => {}
            }
        }
        false
    }

    fn bi(&self) -> BatchInput {
        self.batch_input.get()
    }

    fn is_cyclic_list(&self, nt: u32) -> bool {
        self.cyclic_list[nt as usize].is_some()
    }

    fn is_cyclic_sep(&self, nt: u32) -> bool {
        if self.model.class[nt as usize] != Class::Sep {
            return false;
        }
        let some_r = self.model.rule_named(nt, "some");
        matches!(self.syms_of[some_r as usize].last(), Some(&PlanSym::Nt(tail)) if self.is_cyclic_list(tail))
    }

    fn frame_owner_is_cyclic_list(&self, frame_id: u32) -> bool {
        let fslots = self.ir.frame_slots(frame_id);
        let owner_nt = self.model.lhs(fslots[0].rule);
        self.is_cyclic_list(owner_nt)
    }

    fn frame_is_seeded_sep(&self, fid: u32) -> bool {
        let fslots = self.ir.frame_slots(fid);
        let Some(last) = fslots.last() else { return false };
        let sep_nt = self.model.lhs(last.rule);
        if !self.is_cyclic_sep(sep_nt)
            || last.dot as usize + 1 != self.syms_of[last.rule as usize].len()
            || self.ir.rules[last.rule as usize].bumps_depth
        {
            return false;
        }
        let PlanSym::Nt(target_nt) = self.syms_of[last.rule as usize][last.dot as usize] else {
            return false;
        };
        self.is_cyclic_list(target_nt)
            && self
                .frame_resume_ops(fid)
                .iter()
                .find(|op| !matches!(op, Op::Need { .. }))
                .is_some_and(|op| matches!(*op, Op::Close { rule, .. } if rule == last.rule))
    }

    fn began_ty_for_rule(&self, r: u32) -> TokenStream2 {
        match self.bi() {
            BatchInput::Tokens => quote! { u32 },
            BatchInput::Cursor if !self.rule_nullable[r as usize] => quote! { u32 },
            BatchInput::Cursor => quote! { (u32, u32) },
        }
    }

    fn fn_prefix(&self) -> &'static str {
        match self.bi() {
            BatchInput::Tokens => "batch",
            BatchInput::Cursor => "cur",
        }
    }

    fn nt_fn_name(&self, a: u32) -> Ident {
        format_ident!("{}_nt_{a}", self.fn_prefix())
    }

    fn nt_into_name(&self, a: u32) -> Ident {
        format_ident!("{}_nt_{a}_into", self.fn_prefix())
    }

    fn scc_fn_name(&self, scc: u32) -> Ident {
        format_ident!("{}_scc_{scc}", self.fn_prefix())
    }

    fn batch_syntax_err_col(&self, col: u32) -> TokenStream2 {
        match self.bi() {
            BatchInput::Tokens => quote! { BatchErr::Syntax(*pos) },
            BatchInput::Cursor => {
                let lit = Literal::u32_unsuffixed(col);
                quote! { BatchErr::Syntax(__CursorSyntax::Col(#lit)) }
            }
        }
    }

    fn batch_syntax_err_nt(&self, nt: u32) -> TokenStream2 {
        match self.bi() {
            BatchInput::Tokens => quote! { BatchErr::Syntax(*pos) },
            BatchInput::Cursor => {
                let lit = Literal::u32_unsuffixed(nt);
                quote! { BatchErr::Syntax(__CursorSyntax::Nt(#lit)) }
            }
        }
    }

    fn batch_syntax_err_mask(&self, bits: &[u64], owner_nt: Option<u32>) -> TokenStream2 {
        match self.bi() {
            BatchInput::Tokens => quote! { BatchErr::Syntax(*pos) },
            BatchInput::Cursor => {
                let cols = self.bits_cols(bits);
                if let [only] = cols.as_slice() {
                    if *only == self.ir.eof_col {
                        quote! { BatchErr::Syntax(__CursorSyntax::Eof) }
                    } else {
                        let lit = Literal::u32_unsuffixed(*only);
                        quote! { BatchErr::Syntax(__CursorSyntax::Col(#lit)) }
                    }
                } else if let Some(nt) = owner_nt {
                    let lit = Literal::u32_unsuffixed(nt);
                    quote! { BatchErr::Syntax(__CursorSyntax::Nt(#lit)) }
                } else {
                    quote! { BatchErr::Syntax(__CursorSyntax::Eof) }
                }
            }
        }
    }

    fn batch_began_bind_for_rule(&self, r: u32, bv: &Ident) -> TokenStream2 {
        let rt = self.runtime;
        match self.bi() {
            BatchInput::Tokens => quote! { let #bv = *pos as u32; },
            BatchInput::Cursor if !self.rule_nullable[r as usize] => {
                quote! { let #bv: u32 = #rt::read::Lookahead::pos(ahead) as u32; }
            }
            BatchInput::Cursor => quote! { let #bv: (u32, u32) = (*tok_idx, #rt::read::Lookahead::pos(ahead) as u32); },
        }
    }

    fn batch_span_bind_for_rule(&self, r: u32, bv: &TokenStream2) -> TokenStream2 {
        match self.bi() {
            BatchInput::Tokens => quote! { let span = __parso_walk_span_of(spans, #bv, *pos as u32); },
            BatchInput::Cursor if !self.rule_nullable[r as usize] => {
                quote! { let span = Span::new(#bv, *last_end); }
            }
            BatchInput::Cursor => quote! {
                let span = if #bv.0 < *tok_idx {
                    Span::new(#bv.1, *last_end)
                } else {
                    Span::new(*last_end, *last_end)
                };
            },
        }
    }

    /// Returns `Some((col, payload))` if `r` is a direct 1-token eager rule in cursor mode:
    /// `[Begin { slot: 0 }, Shift { col, payload }, Close { rule: r, slot: 0, parent_slot: None, .. }]`.
    fn single_token_cursor_shift(&self, r: u32) -> Option<(u32, bool)> {
        if self.bi() != BatchInput::Cursor || !self.is_direct_cyclic_rule(r) {
            return None;
        }
        match self.rule_ops(r) {
            [Op::Begin { slot: 0 }, Op::Shift { col, payload }, Op::Close { rule, slot: 0, parent_slot: None, .. }]
                if *rule == r =>
            {
                Some((*col, *payload))
            }
            _ => None,
        }
    }

    /// Like [`Self::emit_nt_dispatch`], but in `BatchInput::Cursor` mode groups `>= 3`
    /// single-token eager rules behind a single `Lookahead::bump()` call to prevent
    /// duplicating `Cursor::next_plain` across dozens of match arms.
    fn emit_grouped_single_token_cursor_dispatch(
        &self,
        nt: u32,
        active_follow: &FollowExpr,
        refuse_expr: TokenStream2,
        mut finish_group_val: impl FnMut(TokenStream2) -> TokenStream2,
        mut other_arm_fn: impl FnMut(u32, bool) -> syn::Result<TokenStream2>,
    ) -> syn::Result<TokenStream2> {
        let plan = &self.ir.nts[nt as usize];
        let d0 = plan.dispatch_start as usize;
        let dlen = plan.dispatch_len as usize;
        let entries = &self.ir.dispatch[d0..d0 + dlen];

        let mut by_rule: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for e in entries {
            by_rule.entry(e.rule).or_default().push(e.col);
        }

        let mut grouped: Vec<(u32, u32, bool)> = Vec::new();
        let mut others: Vec<(u32, Vec<u32>)> = Vec::new();
        for (rule, cols) in by_rule {
            if let [col] = cols.as_slice()
                && let Some((scol, payload)) = self.single_token_cursor_shift(rule)
                && scol == *col
            {
                grouped.push((rule, *col, payload));
            } else {
                others.push((rule, cols));
            }
        }
        if grouped.len() < 3 {
            return self.emit_nt_dispatch(nt, quote! { *la }, active_follow, refuse_expr, other_arm_fn);
        }

        let rt = self.runtime;
        let any_payload = grouped.iter().any(|&(_, _, p)| p);
        let any_began = grouped.iter().any(|&(r, _, _)| self.rule_needs_began[r as usize]);
        let need_start = any_began || self.nesting.is_some();
        let text_bind = any_payload.then(|| quote! { let __text: &'i Text = #rt::read::Lookahead::text(ahead, __tok); });
        let start_bind = need_start.then(|| quote! { let __start = <__A as #rt::read::Lookahead<'i>>::start_of(__tok) as u32; });
        let ls_upd = self.nesting.map(|_| quote! { *last_start = __start; });
        let all_pats = grouped.iter().map(|&(_, col, _)| self.kind_pat(col));
        let silent = self.is_silent_nt(nt);

        let mut inner_arms = Vec::new();
        for &(r, col, payload) in &grouped {
            let pat = self.kind_pat(col);
            let span_bind = self.rule_needs_began[r as usize].then(|| quote! { let span = Span::new(__start, __end); });
            let taken = if payload { vec![quote! { __text }] } else { Vec::new() };
            let call = self.emit_batch_value(r, &taken)?;
            let (nest_stmt, deep_expr) = self.batch_nesting_check(r, quote! { 0u32 }, quote! { *tok_idx as usize });
            let eval = if !silent {
                quote! { let __out = (#call).map_err(|e| BatchErr::Finding(Error::Semantic(e)))?; }
            } else {
                quote! { let _ = (#call).map_err(|e| BatchErr::Finding(Error::Semantic(e)))?; }
            };
            let ret_val = match (self.nesting.is_some(), silent) {
                (true, true) => quote! { #deep_expr },
                (true, false) => quote! { (__out, #deep_expr) },
                (false, true) => quote! { () },
                (false, false) => quote! { __out },
            };
            inner_arms.push(quote! {
                #pat => {
                    #span_bind
                    #eval
                    #nest_stmt
                    #ret_val
                }
            });
        }

        let group_expr = quote! {{
            let __k = *la;
            let __tok = #rt::read::Lookahead::token(ahead);
            #text_bind
            #start_bind
            let __end = <__A as #rt::read::Lookahead<'i>>::end_of(__tok) as u32;
            *last_end = __end;
            #ls_upd
            *tok_idx += 1;
            #rt::read::Lookahead::bump(ahead);
            *la = #rt::read::Lookahead::kind(ahead);
            match __k {
                #(#inner_arms)*
                _ => ::core::unreachable!("grouped single-token dispatch"),
            }
        }};
        let group_arm_body = finish_group_val(group_expr);
        let mut arms = vec![quote! { #(#all_pats)|* => { #group_arm_body } }];
        for (rule, cols) in others {
            let pats = cols.iter().map(|&c| self.kind_pat(c));
            let body = other_arm_fn(rule, false)?;
            arms.push(quote! { #(#pats)|* => { #body } });
        }
        let fallback = if let Some(er) = plan.empty_rule {
            let guard = self.follow_has_check(quote! { *la }, active_follow);
            let body = other_arm_fn(er, true)?;
            quote! {
                if #guard { #body } else { #refuse_expr }
            }
        } else if let Some(nr) = plan.nullable_rule {
            let guard = self.follow_has_check(quote! { *la }, active_follow);
            let body = other_arm_fn(nr, false)?;
            quote! {
                if #guard { #body } else { #refuse_expr }
            }
        } else {
            refuse_expr
        };
        Ok(quote! {
            match *la {
                #(#arms)*
                _ => { #fallback }
            }
        })
    }

    fn batch_empty_span_bind(&self) -> TokenStream2 {
        match self.bi() {
            BatchInput::Tokens => quote! { let span = __parso_walk_span_of(spans, *pos as u32, *pos as u32); },
            BatchInput::Cursor => quote! { let span = Span::new(*last_end, *last_end); },
        }
    }

    fn batch_sig_generics_with_one(&self, with_one: bool) -> TokenStream2 {
        match self.bi() {
            BatchInput::Tokens => self.batch_generics(),
            BatchInput::Cursor => {
                let rt = self.runtime;
                if with_one {
                    quote! { <'i, const ONE: bool, __A: #rt::read::Lookahead<'i, Text = Text>, S: Semantics<'i>> }
                } else {
                    quote! { <'i, __A: #rt::read::Lookahead<'i, Text = Text>, S: Semantics<'i>> }
                }
            }
        }
    }

    fn batch_sig_generics(&self) -> TokenStream2 {
        self.batch_sig_generics_with_one(false)
    }

    fn batch_sig_params(&self) -> TokenStream2 {
        match self.bi() {
            BatchInput::Tokens => {
                let batch_spans_ty = self.batch_spans_ty();
                let sw_params = self.batch_sw_params();
                quote! {
                    input: &'i Text,
                    spans: #batch_spans_ty,
                    kinds: &[u8],
                    pos: &mut usize,
                    la: &mut u8,
                    state: &mut S
                    #sw_params
                }
            }
            BatchInput::Cursor => {
                let ls_param = self.nesting.map(|_| quote! { last_start: &mut u32, });
                quote! {
                    ahead: &mut __A,
                    tok_idx: &mut u32,
                    last_end: &mut u32,
                    #ls_param
                    la: &mut u8,
                    state: &mut S
                }
            }
        }
    }

    fn batch_call_args(&self) -> TokenStream2 {
        match self.bi() {
            BatchInput::Tokens => {
                let sw_args = self.batch_sw_args();
                quote! { input, spans, kinds, pos, la, state #sw_args }
            }
            BatchInput::Cursor => {
                let ls_arg = self.nesting.map(|_| quote! { last_start, });
                quote! { ahead, tok_idx, last_end, #ls_arg la, state }
            }
        }
    }

    fn batch_start_args(&self) -> TokenStream2 {
        match self.bi() {
            BatchInput::Tokens => {
                let sw_start_args = self.has_subwalks().then(|| quote! { , &mut __sub_build, &mut __sub_stack });
                quote! { input, spans, kinds, &mut pos, &mut la, state #sw_start_args }
            }
            BatchInput::Cursor => {
                let ls_arg = self.nesting.map(|_| quote! { &mut last_start, });
                quote! { ahead, &mut tok_idx, &mut last_end, #ls_arg &mut la, state }
            }
        }
    }

    fn batch_val_enum_name(&self, scc: u32) -> Ident {
        match self.bi() {
            BatchInput::Tokens => format_ident!("Val_{scc}"),
            BatchInput::Cursor => format_ident!("CurVal_{scc}"),
        }
    }

    fn batch_scc_val_wrap(&self, scc: u32, nt: u32, expr: TokenStream2) -> TokenStream2 {
        if self.scc_val_nts[&scc].is_empty() {
            quote! { () }
        } else if self.is_silent_nt(nt) {
            let vty = self.batch_val_enum_name(scc);
            quote! { #vty::Unit }
        } else {
            let vty = self.batch_val_enum_name(scc);
            let var = format_ident!("V{nt}");
            quote! { #vty::#var(#expr) }
        }
    }

    fn batch_scc_val_unwrap(&self, scc: u32, nt: u32, expr: TokenStream2) -> TokenStream2 {
        if self.is_silent_nt(nt) {
            quote! { () }
        } else {
            let vty = self.batch_val_enum_name(scc);
            let var = format_ident!("V{nt}");
            quote! { match #expr { #vty::#var(v) => v, _ => ::core::unreachable!("cyclic val") } }
        }
    }

    fn batch_finished_expr(&self, r: u32, d: usize, v: TokenStream2) -> TokenStream2 {
        let a = self.model.lhs(r);
        let syms = &self.syms_of[r as usize];
        if self.model.continues(a, syms) && d + 1 == syms.len() {
            return v;
        }
        match syms[d] {
            PlanSym::Nt(b)
                if matches!(self.model.class[b as usize], Class::Rep | Class::Sep | Class::Trail)
                    && !self.is_forward_list[b as usize]
                    && !self.is_cyclic_list(b)
                    && !self.is_cyclic_sep(b) =>
            {
                quote! { { let mut l = #v; l.reverse(); l } }
            }
            _ => v,
        }
    }

    fn emit_batch_value(&self, r: u32, taken: &[TokenStream2]) -> syn::Result<TokenStream2> {
        let a = self.model.lhs(r);
        let syms = &self.syms_of[r as usize];
        let carriers = &self.carriers_of[r as usize];
        let n = syms.len();
        assert_eq!(carriers.len(), taken.len(), "a value per carrier");
        let by_place: Vec<(usize, TokenStream2)> = carriers
            .iter()
            .zip(taken)
            .map(|((d, _, _), v)| (*d, self.batch_finished_expr(r, *d, v.clone())))
            .collect();
        let range = |rng: std::ops::Range<usize>| -> Vec<TokenStream2> {
            by_place
                .iter()
                .filter(|(d, _)| rng.contains(d) && !self.model.is_silent(&syms[*d]))
                .map(|(_, v)| v.clone())
                .collect()
        };
        Ok(match self.model.class[a as usize] {
            Class::Silent => quote! { ::core::result::Result::Ok(()) },
            Class::Rule | Class::Group | Class::Action => {
                let args = range(0..n);
                let (name, _, at) = self.model.method(r);
                let m = ident(&name, at)?;
                quote! { <S as Semantics<'i>>::#m(&mut *state, span, #(#args),*) }
            }
            Class::Opt => {
                let some = &self.syms_of[self.model.rule_named(a, "some") as usize];
                match (self.model.any_carrier(some), n == 0) {
                    (_, true) => quote! { ::core::result::Result::Ok(::core::option::Option::None) },
                    (false, false) => quote! { ::core::result::Result::Ok(::core::option::Option::Some(())) },
                    (true, false) => {
                        let body = Model::tuple(range(0..n));
                        quote! { ::core::result::Result::Ok(::core::option::Option::Some(#body)) }
                    }
                }
            }
            Class::Rep | Class::Sep | Class::Tail | Class::Trail => {
                let on = self.model.continues(a, syms);
                let end = if on { n - 1 } else { n };
                let rest = on.then(|| range(n - 1..n).into_iter().next().expect("list tail"));
                match (n == 0, rest) {
                    (true, _) => quote! { ::core::result::Result::Ok(::std::vec::Vec::new()) },
                    (false, None) => {
                        let body = Model::tuple(range(0..end));
                        quote! { ::core::result::Result::Ok(::std::vec![#body]) }
                    }
                    (false, Some(rest)) if self.model.class[a as usize] == Class::Sep && (self.is_forward_list[a as usize] || self.is_cyclic_sep(a)) => {
                        let body = Model::tuple(range(0..end));
                        quote! { ::core::result::Result::Ok({ let mut l = #rest; l.insert(0, #body); l }) }
                    }
                    (false, Some(rest)) => {
                        let body = Model::tuple(range(0..end));
                        quote! { ::core::result::Result::Ok({ let mut l = #rest; l.push(#body); l }) }
                    }
                }
            }
            Class::Tier => unreachable!("tier not emitted by walk"),
        })
    }

    fn emit_batch_item_tuple(&self, r: u32, end: usize, taken_by_dot: &BTreeMap<usize, TokenStream2>) -> TokenStream2 {
        let syms = &self.syms_of[r as usize];
        let parts: Vec<TokenStream2> = (0..end)
            .filter(|&d| !self.model.is_silent(&syms[d]))
            .filter_map(|d| taken_by_dot.get(&d).map(|v| self.batch_finished_expr(r, d, v.clone())))
            .collect();
        Model::tuple(parts)
    }

    fn single_chainable_rec_rule(&self, nt: u32) -> Option<u32> {
        if self.is_cyclic_list(nt) {
            return None;
        }
        let mut rec = None;
        for &r in &self.model.rules_of[nt as usize] {
            if !self.is_direct_cyclic_rule(r) {
                if rec.is_some() {
                    return None;
                }
                rec = Some(r);
            }
        }
        let rec_r = rec?;
        let mut seen = BTreeSet::new();
        if self.ops_have_tail_jump_rec(self.rule_ops(rec_r), &mut seen) {
            return None;
        }
        Some(rec_r)
    }

    fn is_single_token_eager_rule(&self, r: u32) -> bool {
        let syms = &self.syms_of[r as usize];
        syms.len() == 1
            && matches!(syms[0], PlanSym::Term(_))
            && self.ir.rules[r as usize].schedule == ReduceSchedule::Eager
    }

    fn is_single_token_eager_acyclic(&self, nt: u32) -> bool {
        let np = &self.ir.nts[nt as usize];
        np.scc_kind == SccKind::Acyclic
            && np.empty_rule.is_none()
            && np.nullable_rule.is_none()
            && !self.model.rules_of[nt as usize].is_empty()
            && self.model.rules_of[nt as usize].iter().all(|&r| self.is_single_token_eager_rule(r))
    }

    fn shift_op_slots(op: Op, off: u16) -> Op {
        if off == 0 {
            return op;
        }
        match op {
            Op::Begin { slot } => Op::Begin { slot: slot + off },
            Op::LeafChild { col, payload, rule, parent_slot } => {
                Op::LeafChild { col, payload, rule, parent_slot: parent_slot + off }
            }
            Op::EmptyChild { rule, follow, parent_slot } => {
                Op::EmptyChild { rule, follow, parent_slot: parent_slot + off }
            }
            Op::CallAcyclic { nt, follow, parent_slot } => {
                Op::CallAcyclic { nt, follow, parent_slot: parent_slot + off }
            }
            Op::CallMachine { nt, follow, parent_slot } => {
                Op::CallMachine { nt, follow, parent_slot: parent_slot + off }
            }
            Op::CallLrSubwalk { subwalk, follow, parent_slot } => {
                Op::CallLrSubwalk { subwalk, follow, parent_slot: parent_slot + off }
            }
            Op::Close { rule, slot, parent_slot, commit } => {
                Op::Close { rule, slot: slot + off, parent_slot: parent_slot.map(|p| p + off), commit }
            }
            other @ (Op::Shift { .. } | Op::TailJump { .. } | Op::PushFrame { .. } | Op::Need { .. }) => other,
        }
    }

    fn max_slot_in_ops(ops: &[Op], base: u16) -> u16 {
        let mut m = base;
        for &op in ops {
            match op {
                Op::Begin { slot } => m = m.max(slot),
                Op::LeafChild { parent_slot, .. }
                | Op::EmptyChild { parent_slot, .. }
                | Op::CallAcyclic { parent_slot, .. }
                | Op::CallMachine { parent_slot, .. }
                | Op::CallLrSubwalk { parent_slot, .. } => m = m.max(parent_slot),
                Op::Close { slot, parent_slot, .. } => {
                    m = m.max(slot);
                    if let Some(p) = parent_slot {
                        m = m.max(p);
                    }
                }
                _ => {}
            }
        }
        m
    }

    fn nt_ret_ty(&self, a: u32) -> TokenStream2 {
        self.model.ty(a, Via::S)
    }

    fn list_item_ty(&self, a: u32) -> TokenStream2 {
        let item = self.model.list_item(a);
        self.model.seq_ty(&item, Via::S)
    }

    fn finished_expr(&self, r: u32, d: usize, v: TokenStream2) -> TokenStream2 {
        let a = self.model.lhs(r);
        let syms = &self.syms_of[r as usize];
        if self.model.continues(a, syms) && d + 1 == syms.len() {
            return v;
        }
        match syms[d] {
            PlanSym::Nt(b)
                if matches!(self.model.class[b as usize], Class::Rep | Class::Sep | Class::Trail)
                    && !self.is_forward_list[b as usize] =>
            {
                quote! { { let mut l = #v; l.reverse(); l } }
            }
            _ => v,
        }
    }

    fn emit_value(&self, r: u32, taken: &[TokenStream2]) -> syn::Result<TokenStream2> {
        let a = self.model.lhs(r);
        let syms = &self.syms_of[r as usize];
        let carriers = &self.carriers_of[r as usize];
        let n = syms.len();
        assert_eq!(carriers.len(), taken.len(), "a value per carrier");
        let by_place: Vec<(usize, TokenStream2)> = carriers
            .iter()
            .zip(taken)
            .map(|((d, _, _), v)| (*d, self.finished_expr(r, *d, v.clone())))
            .collect();
        let range = |rng: std::ops::Range<usize>| -> Vec<TokenStream2> {
            by_place
                .iter()
                .filter(|(d, _)| rng.contains(d) && !self.model.is_silent(&syms[*d]))
                .map(|(_, v)| v.clone())
                .collect()
        };
        Ok(match self.model.class[a as usize] {
            Class::Silent => quote! { ::core::result::Result::Ok(()) },
            Class::Rule | Class::Group | Class::Action => {
                let args = range(0..n);
                let (name, _, at) = self.model.method(r);
                let m = ident(&name, at)?;
                quote! { <S as Semantics<'i>>::#m(&mut *state, span, #(#args),*) }
            }
            Class::Opt => {
                let some = &self.syms_of[self.model.rule_named(a, "some") as usize];
                match (self.model.any_carrier(some), n == 0) {
                    (_, true) => quote! { ::core::result::Result::Ok(::core::option::Option::None) },
                    (false, false) => quote! { ::core::result::Result::Ok(::core::option::Option::Some(())) },
                    (true, false) => {
                        let body = Model::tuple(range(0..n));
                        quote! { ::core::result::Result::Ok(::core::option::Option::Some(#body)) }
                    }
                }
            }
            Class::Rep | Class::Sep | Class::Tail | Class::Trail => {
                let on = self.model.continues(a, syms);
                let end = if on { n - 1 } else { n };
                let rest = on.then(|| range(n - 1..n).into_iter().next().expect("list tail"));
                match (n == 0, rest) {
                    (true, _) => quote! { ::core::result::Result::Ok(::std::vec::Vec::new()) },
                    (false, None) => {
                        let body = Model::tuple(range(0..end));
                        quote! { ::core::result::Result::Ok(::std::vec![#body]) }
                    }
                    (false, Some(rest)) if self.model.class[a as usize] == Class::Sep && self.is_forward_list[a as usize] => {
                        let body = Model::tuple(range(0..end));
                        quote! { ::core::result::Result::Ok({ let mut l = #rest; l.insert(0, #body); l }) }
                    }
                    (false, Some(rest)) => {
                        let body = Model::tuple(range(0..end));
                        quote! { ::core::result::Result::Ok({ let mut l = #rest; l.push(#body); l }) }
                    }
                }
            }
            Class::Tier => unreachable!("tier not emitted by walk"),
        })
    }

    fn emit_item_tuple(&self, r: u32, end: usize, taken_by_dot: &BTreeMap<usize, TokenStream2>) -> TokenStream2 {
        let syms = &self.syms_of[r as usize];
        let parts: Vec<TokenStream2> = (0..end)
            .filter(|&d| !self.model.is_silent(&syms[d]))
            .filter_map(|d| taken_by_dot.get(&d).map(|v| self.finished_expr(r, d, v.clone())))
            .collect();
        Model::tuple(parts)
    }

    fn span_of_fn(&self) -> TokenStream2 {
        quote! {
            #[inline]
            fn __parso_walk_span_of(spans: &[(u32, u32)], began: u32, end: u32) -> Span {
                let after = if end == 0 { 0 } else { spans.get(end as usize - 1).map_or(0, |s| s.1) };
                if began < end {
                    Span::new(spans.get(began as usize).map_or(0, |s| s.0), after)
                } else {
                    Span::new(after, after)
                }
            }
        }
    }

    fn slot_var(slot: u16, d: usize) -> Ident {
        format_ident!("s{slot}_v{d}")
    }

    fn began_var(slot: u16) -> Ident {
        format_ident!("began_{slot}")
    }

    fn deep_var(slot: u16) -> Ident {
        format_ident!("deep_{slot}")
    }

    /// Generates `match la { ... }` dispatch for `nt`, calling `arm_fn(rule, is_empty)`.
    fn emit_nt_dispatch(
        &self,
        nt: u32,
        la_expr: TokenStream2,
        active_follow: &FollowExpr,
        refuse_expr: TokenStream2,
        mut arm_fn: impl FnMut(u32, bool) -> syn::Result<TokenStream2>,
    ) -> syn::Result<TokenStream2> {
        let plan = &self.ir.nts[nt as usize];
        let d0 = plan.dispatch_start as usize;
        let dlen = plan.dispatch_len as usize;
        let entries = &self.ir.dispatch[d0..d0 + dlen];

        // Group columns by rule to keep emitted match arms compact.
        let mut by_rule: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for e in entries {
            by_rule.entry(e.rule).or_default().push(e.col);
        }
        let mut arms = Vec::new();
        for (rule, cols) in by_rule {
            let pats = cols.iter().map(|&c| self.kind_pat(c));
            let body = arm_fn(rule, false)?;
            arms.push(quote! { #(#pats)|* => { #body } });
        }
        let fallback = if let Some(er) = plan.empty_rule {
            let guard = self.follow_has_check(la_expr.clone(), active_follow);
            let body = arm_fn(er, true)?;
            quote! {
                if #guard { #body } else { #refuse_expr }
            }
        } else if let Some(nr) = plan.nullable_rule {
            let guard = self.follow_has_check(la_expr.clone(), active_follow);
            let body = arm_fn(nr, false)?;
            quote! {
                if #guard { #body } else { #refuse_expr }
            }
        } else {
            refuse_expr
        };
        if arms.is_empty() {
            Ok(fallback)
        } else {
            Ok(quote! {
                match #la_expr {
                    #(#arms)*
                    _ => { #fallback }
                }
            })
        }
    }

    fn effective_follow_for_nt(&self, nt: u32, param_name: &str) -> FollowExpr {
        if self.takes_follow[nt as usize] {
            let id = format_ident!("{param_name}");
            FollowExpr::Dyn(quote! { #id })
        } else if let Some(bits) = &self.const_follow[nt as usize] {
            FollowExpr::Static(bits.clone())
        } else {
            FollowExpr::Static(vec![0u64; self.ir.mask_words])
        }
    }

    fn nesting_err_fn(&self) -> TokenStream2 {
        let Some(limit) = self.nesting else {
            return TokenStream2::new();
        };
        let rt = self.runtime;
        let limit_us = limit as usize;
        quote! {
            #[cold]
            #[inline(never)]
            #[allow(dead_code)]
            fn __parso_nesting_err<E>(off: usize) -> Error<E> {
                Error::Syntax(#rt::error::Error::limit(off, "nesting", #limit_us))
            }
        }
    }

    /// Generates nesting check code for closing `rule` given `deep0_expr` and
    /// `end_expr`. Returns `(deep_binding_stmts, deep_val_expr)`.
    fn batch_nesting_check(&self, rule: u32, deep0: TokenStream2, end_expr: TokenStream2) -> (TokenStream2, TokenStream2) {
        let Some(limit) = self.nesting else {
            return (TokenStream2::new(), quote! { 0u32 });
        };
        let rp = &self.ir.rules[rule as usize];
        if !rp.bumps_depth {
            return (TokenStream2::new(), deep0);
        }
        let rt = self.runtime;
        let off_expr = match self.bi() {
            BatchInput::Tokens => quote! { spans.get((#end_expr).saturating_sub(1)).map_or(input.len(), |&(from, _)| from as usize) },
            BatchInput::Cursor => quote! { if *tok_idx == 0 { #rt::read::Lookahead::pos(ahead) } else { *last_start as usize } },
        };
        let stmt = quote! {
            let __deep = match (#deep0).checked_add(1u32) {
                ::core::option::Option::Some(d) => d,
                ::core::option::Option::None => {
                    return ::core::result::Result::Err(BatchErr::Finding(__parso_nesting_err(#off_expr)));
                }
            };
            if __deep > #limit {
                return ::core::result::Result::Err(BatchErr::Finding(__parso_nesting_err(#off_expr)));
            }
        };
        (stmt, quote! { __deep })
    }

    fn sess_nesting_check_at(&self, rule: u32, deep0: TokenStream2, end_expr: TokenStream2, spans_expr: &TokenStream2) -> (TokenStream2, TokenStream2) {
        let Some(limit) = self.nesting else {
            return (TokenStream2::new(), quote! { 0u32 });
        };
        let rp = &self.ir.rules[rule as usize];
        if !rp.bumps_depth {
            return (TokenStream2::new(), deep0);
        }
        let stmt = quote! {
            let __deep = match (#deep0).checked_add(1u32) {
                ::core::option::Option::Some(d) => d,
                ::core::option::Option::None => {
                    let __off = #spans_expr.get((#end_expr).saturating_sub(1)).map_or(input.len(), |&(from, _)| from as usize);
                    *first = ::core::option::Option::Some(__parso_nesting_err(__off));
                    *pos = __pos;
                    return Outcome::Finding;
                }
            };
            if __deep > #limit {
                let __off = #spans_expr.get((#end_expr).saturating_sub(1)).map_or(input.len(), |&(from, _)| from as usize);
                *first = ::core::option::Option::Some(__parso_nesting_err(__off));
                *pos = __pos;
                return Outcome::Finding;
            }
        };
        (stmt, quote! { __deep })
    }

    fn fast_nesting_check(&self, rule: u32, deep0: TokenStream2, end_expr: TokenStream2) -> (TokenStream2, TokenStream2) {
        let Some(limit) = self.nesting else {
            return (TokenStream2::new(), quote! { 0u32 });
        };
        let rp = &self.ir.rules[rule as usize];
        if !rp.bumps_depth {
            return (TokenStream2::new(), deep0);
        }
        let stmt = quote! {
            let __deep = match (#deep0).checked_add(1u32) {
                ::core::option::Option::Some(d) => d,
                ::core::option::Option::None => {
                    let __off = spans.get((#end_expr).saturating_sub(1)).map_or(input.len(), |&(from, _)| from as usize);
                    *first = ::core::option::Option::Some(__parso_nesting_err(__off));
                    return ::core::result::Result::Err(true);
                }
            };
            if __deep > #limit {
                let __off = spans.get((#end_expr).saturating_sub(1)).map_or(input.len(), |&(from, _)| from as usize);
                *first = ::core::option::Option::Some(__parso_nesting_err(__off));
                return ::core::result::Result::Err(true);
            }
        };
        (stmt, quote! { __deep })
    }

    // -----------------------------------------------------------------------
    // Batch emitter
    // -----------------------------------------------------------------------

    /// Emits `__parso_semantics_tokens` (reusing `__parso_walk_cursor_inner`
    /// over `ByteSliceAhead`) and the reference `__parso_parse_tokens_lr` for
    /// byte parsers, avoiding a duplicate `__parso_walk_batch` codegen.
    fn emit_bytes_tokens_shim(&self) -> TokenStream2 {
        let start = self.start;
        let start_ty = self.nt_ret_ty(start);
        let rt = self.runtime;
        quote! {
            /// Parses byte tokens with the semantics via the cursor-fused
            /// `WalkIr` backend over [`ByteSliceAhead`]. A later LR syntax
            /// error takes priority over a semantic finding made before it; no
            /// semantic method runs after a finding.
            fn __parso_semantics_tokens<'i, S>(
                input: &'i Text,
                spans: &[(u32, u32)],
                kinds: &[u8],
                state: &mut S,
            ) -> ::core::result::Result<#start_ty, Error<S::Error>>
            where
                S: Semantics<'i>,
            {
                let mut __ahead = #rt::read::ByteSliceAhead::new(input, spans, kinds);
                match __parso_walk_cursor_inner::<false, #rt::read::ByteSliceAhead<'i, '_>, S>(&mut __ahead, state) {
                    ::core::result::Result::Ok(root) => ::core::result::Result::Ok(root),
                    ::core::result::Result::Err(__CursorErr::Syntax(_)) => {
                        ::core::result::Result::Err(__parso_syntax(input, spans, kinds, super::__parso_error(kinds, __ahead.index())))
                    }
                    ::core::result::Result::Err(__CursorErr::Finding(e)) => {
                        if let ::core::result::Result::Err(se) = super::__parso_reduce_kinds(kinds, &mut |_, _| {}) {
                            return ::core::result::Result::Err(__parso_syntax(input, spans, kinds, se));
                        }
                        ::core::result::Result::Err(e)
                    }
                }
            }

            /// Reference LR batch over the fold's storage, kept beside the
            /// `WalkIr` batch for differential testing and benchmarks.
            #[doc(hidden)]
            #[allow(dead_code)]
            pub fn __parso_parse_tokens_lr<'i, S>(
                input: &'i Text,
                spans: &[(u32, u32)],
                kinds: &[u8],
                state: &mut S,
            ) -> ::core::result::Result<#start_ty, Error<S::Error>>
            where
                S: Semantics<'i>,
            {
                ::core::assert_eq!(spans.len(), kinds.len(), "one span per kind");
                let mut build = Build::new(input, spans);
                let mut first: ::core::option::Option<Error<S::Error>> = ::core::option::Option::None;
                let found = super::__parso_reduce_kinds(kinds, &mut |rule, end| {
                    if first.is_none() {
                        first = build.reduce(rule, end, state).err();
                    }
                });
                if let ::core::result::Result::Err(e) = found {
                    return ::core::result::Result::Err(__parso_syntax(input, spans, kinds, e));
                }
                match first.take() {
                    ::core::option::Option::Some(e) => ::core::result::Result::Err(e),
                    ::core::option::Option::None => ::core::result::Result::Ok(build.root()),
                }
            }
        }
    }

    fn emit_batch(&self, helpers: &TokenStream2, is_bytes: bool) -> syn::Result<TokenStream2> {
        let start = self.start;
        let start_ty = self.nt_ret_ty(start);
        let rt = self.runtime;
        let span_of = self.span_of_fn();
        let nesting_err = self.nesting_err_fn();

        let mut fns = Vec::new();
        // Emit Acyclic, TailLoop, CollectLoop per NT.
        for a in 0..self.model.n as u32 {
            match self.ir.nts[a as usize].scc_kind {
                SccKind::Acyclic => {
                    fns.push(self.emit_batch_acyclic(a)?);
                }
                SccKind::TailLoop => {
                    fns.push(self.emit_batch_tail_loop(a)?);
                }
                SccKind::CollectLoop => {
                    fns.push(self.emit_batch_collect_loop(a)?);
                }
                SccKind::Cyclic | SccKind::LrSubwalk => {}
            }
        }
        // Emit Cyclic SCC machines.
        for &scc in &self.cyclic_sccs {
            fns.push(self.emit_batch_cyclic(scc)?);
        }
        // Emit embedded LR(1) subwalks.
        for sw in 0..self.ir.subwalks.len() as u32 {
            fns.push(self.emit_batch_subwalk(sw));
        }

        let subwalk_statics = self.emit_subwalk_statics();
        let sw_init = self.has_subwalks().then(|| {
            quote! {
                let mut __sub_build = Build::new(input, spans);
                let mut __sub_stack: ::std::vec::Vec<u32> = ::std::vec::Vec::with_capacity(64);
            }
        });
        let sw_start_args = self.has_subwalks().then(|| quote! { , &mut __sub_build, &mut __sub_stack });
        let batch_generics = self.batch_generics();
        let batch_spans_ty = self.batch_spans_ty();

        let start_call = match self.ir.nts[start as usize].scc_kind {
            SccKind::Cyclic => {
                let scc = self.ir.nts[start as usize].scc;
                let sfn = self.scc_fn_name(scc);
                let entry_lit = Literal::u32_unsuffixed(start);
                let f_arg = if self.takes_follow[start as usize] {
                    let mut eof_bits = vec![0u64; self.ir.mask_words];
                    eof_bits[(self.ir.eof_col as usize) / 64] |= 1u64 << ((self.ir.eof_col as usize) % 64);
                    let lit = self.bits_literal(&eof_bits);
                    quote! { , #lit }
                } else {
                    TokenStream2::new()
                };
                let raw = quote! { #sfn(input, spans, kinds, &mut pos, &mut la, state, #entry_lit #sw_start_args #f_arg)? };
                if self.nesting.is_some() {
                    let uw = self.batch_scc_val_unwrap(scc, start, quote! { __ret.0 });
                    quote! { { let __ret = #raw; #uw } }
                } else {
                    self.batch_scc_val_unwrap(scc, start, raw)
                }
            }
            _ => {
                let fn_name = self.nt_fn_name(start);
                let f_arg = if self.takes_follow[start as usize] {
                    let mut eof_bits = vec![0u64; self.ir.mask_words];
                    eof_bits[(self.ir.eof_col as usize) / 64] |= 1u64 << ((self.ir.eof_col as usize) % 64);
                    let lit = self.bits_literal(&eof_bits);
                    quote! { , #lit }
                } else {
                    TokenStream2::new()
                };
                let raw = quote! { #fn_name(input, spans, kinds, &mut pos, &mut la, state #sw_start_args #f_arg)? };
                if self.nesting.is_some() {
                    quote! { #raw.0 }
                } else {
                    raw
                }
            }
        };
        let eof_pat = self.kind_pat(self.ir.eof_col);
        let _ = is_bytes;

        Ok(quote! {
            /// Parses tokens with the semantics via the verified `WalkIr`
            /// backend. A later LR syntax error takes priority over a semantic
            /// finding made before it; no semantic method runs after a finding.
            fn __parso_semantics_tokens<'i, S>(
                input: &'i Text,
                spans: &[(u32, u32)],
                kinds: &[u8],
                state: &mut S,
            ) -> ::core::result::Result<#start_ty, Error<S::Error>>
            where
                S: Semantics<'i>,
            {
                match __parso_walk_batch(input, spans, kinds, state) {
                    ::core::result::Result::Ok(root) => ::core::result::Result::Ok(root),
                    ::core::result::Result::Err(__BatchErr::Syntax(pos)) => {
                        ::core::result::Result::Err(__parso_syntax(input, spans, kinds, super::__parso_error(kinds, pos)))
                    }
                    ::core::result::Result::Err(__BatchErr::Finding(e)) => {
                        if let ::core::result::Result::Err(se) = super::__parso_reduce_kinds(kinds, &mut |_, _| {}) {
                            return ::core::result::Result::Err(__parso_syntax(input, spans, kinds, se));
                        }
                        ::core::result::Result::Err(e)
                    }
                }
            }

            /// Reference LR batch over the fold's storage, kept beside the
            /// `WalkIr` batch for differential testing and benchmarks.
            #[doc(hidden)]
            #[allow(dead_code)]
            pub fn __parso_parse_tokens_lr<'i, S>(
                input: &'i Text,
                spans: &[(u32, u32)],
                kinds: &[u8],
                state: &mut S,
            ) -> ::core::result::Result<#start_ty, Error<S::Error>>
            where
                S: Semantics<'i>,
            {
                ::core::assert_eq!(spans.len(), kinds.len(), "one span per kind");
                let mut build = Build::new(input, spans);
                let mut first: ::core::option::Option<Error<S::Error>> = ::core::option::Option::None;
                let found = super::__parso_reduce_kinds(kinds, &mut |rule, end| {
                    if first.is_none() {
                        first = build.reduce(rule, end, state).err();
                    }
                });
                if let ::core::result::Result::Err(e) = found {
                    return ::core::result::Result::Err(__parso_syntax(input, spans, kinds, e));
                }
                match first.take() {
                    ::core::option::Option::Some(e) => ::core::result::Result::Err(e),
                    ::core::option::Option::None => ::core::result::Result::Ok(build.root()),
                }
            }

            #subwalk_statics

            enum __BatchErr<E> {
                Syntax(usize),
                Finding(Error<E>),
            }

            #[allow(unused_variables, unused_mut, unused_assignments, dead_code, non_snake_case, non_camel_case_types, clippy::all)]
            fn __parso_walk_batch #batch_generics(
                input: &'i Text,
                spans: #batch_spans_ty,
                kinds: &[u8],
                state: &mut S,
            ) -> ::core::result::Result<#start_ty, __BatchErr<S::Error>> {
                use __BatchErr as BatchErr;
                #helpers
                #span_of
                #nesting_err
                let mut pos = 0usize;
                let mut la = kinds.first().copied().unwrap_or(#rt::source::TK_END);
                #sw_init
                #(#fns)*
                let root = #start_call;
                if la != #eof_pat {
                    return ::core::result::Result::Err(BatchErr::Syntax(pos));
                }
                ::core::result::Result::Ok(root)
            }
        })
    }

    fn cursor_nt_expected_words(&self, nt: u32) -> TokenStream2 {
        let name = self.model.plan.nonterminals()[nt as usize];
        // For `Rep`/`Tail` NTs (whether `TailLoop` or `Cyclic`), describe the
        // item NT when it is a single nonterminal rather than leaking `$repN`.
        if matches!(self.model.class[nt as usize], Class::Rep | Class::Tail) {
            let item_nt = if let Some(info) = &self.cyclic_list[nt as usize] {
                Some(info.item_nt)
            } else {
                match self.model.list_item(nt).as_slice() {
                    [PlanSym::Nt(b)] => Some(*b),
                    [PlanSym::Term(t)] => {
                        let lit = Literal::u32_unsuffixed(*t);
                        return quote! {
                            super::describe_expected(&super::__PARSO_TERMS[#lit as usize])
                        };
                    }
                    _ => None,
                }
            };
            if let Some(item_nt) = item_nt {
                let item_name = self.model.plan.nonterminals()[item_nt as usize];
                return quote! {
                    match super::describe_rule(#item_name) {
                        ::core::option::Option::Some(w) => ::std::string::String::from(w),
                        ::core::option::Option::None => ::std::string::String::from(#item_name),
                    }
                };
            }
        }
        quote! {
            match super::describe_rule(#name) {
                ::core::option::Option::Some(w) => ::std::string::String::from(w),
                ::core::option::Option::None => ::std::string::String::from(#name),
            }
        }
    }

    fn can_emit_parse_one(&self) -> bool {
        let s = self.start as usize;
        if self.takes_follow[s]
            || self.ir.nts[s].empty_rule.is_some()
            || self.ir.nts[s].nullable_rule.is_some()
        {
            return false;
        }
        let s_scc = self.ir.nts[s].scc;
        let s_kind = self.ir.nts[s].scc_kind;
        let eof_col = self.ir.eof_col as usize;
        let mask_has_col = |bits: &[u64], c: usize| ((bits[c / 64] >> (c % 64)) & 1) != 0;
        let mask_has_all = |bits: &[u64]| (0..=eof_col).all(|c| mask_has_col(bits, c));

        // Walk right-edge NTs reachable from `start` (those whose trailing
        // lookahead is FOLLOW(start)).
        let mut seen = vec![false; self.model.n];
        let mut work = vec![s];
        seen[s] = true;
        while let Some(a) = work.pop() {
            if a != s
                && (self.takes_follow[a]
                    || self.ir.nts[a].empty_rule.is_some()
                    || self.ir.nts[a].nullable_rule.is_some())
            {
                return false;
            }
            for &r in &self.model.rules_of[a] {
                if let ReduceSchedule::Lazy(m) = self.ir.rules[r as usize].schedule {
                    let bits = self.mask_bits(m);
                    if a == s {
                        let ok_const_one = matches!(s_kind, SccKind::Acyclic | SccKind::Cyclic)
                            && mask_has_col(bits, eof_col);
                        if !ok_const_one && !mask_has_all(bits) {
                            return false;
                        }
                    } else {
                        let in_start_cyclic =
                            s_kind == SccKind::Cyclic && self.ir.nts[a].scc == s_scc;
                        if !in_start_cyclic && !mask_has_all(bits) {
                            return false;
                        }
                    }
                }
                let syms = &self.syms_of[r as usize];
                for sym in syms.iter().rev() {
                    match *sym {
                        PlanSym::Term(_) => break,
                        PlanSym::Nt(b) => {
                            let bi = b as usize;
                            if !seen[bi] {
                                seen[bi] = true;
                                work.push(bi);
                            }
                            if !self.ir.nts[bi].nullable {
                                break;
                            }
                        }
                    }
                }
            }
        }
        true
    }

    fn emit_cursor_batch(&self, helpers: &TokenStream2, _tokens: &syn::Path) -> syn::Result<TokenStream2> {
        let start = self.start;
        let start_ty = self.nt_ret_ty(start);
        let rt = self.runtime;
        let nesting_err = self.nesting_err_fn();
        let mut fns = Vec::new();
        for a in 0..self.model.n as u32 {
            match self.ir.nts[a as usize].scc_kind {
                SccKind::Acyclic => fns.push(self.emit_batch_acyclic(a)?),
                SccKind::TailLoop => fns.push(self.emit_batch_tail_loop(a)?),
                SccKind::CollectLoop => fns.push(self.emit_batch_collect_loop(a)?),
                SccKind::Cyclic | SccKind::LrSubwalk => {}
            }
        }
        for &scc in &self.cyclic_sccs {
            fns.push(self.emit_batch_cyclic(scc)?);
        }

        let start_args = self.batch_start_args();
        let start_call = match self.ir.nts[start as usize].scc_kind {
            SccKind::Cyclic => {
                let scc = self.ir.nts[start as usize].scc;
                let sfn = self.scc_fn_name(scc);
                let entry_lit = Literal::u32_unsuffixed(start);
                let f_arg = if self.takes_follow[start as usize] {
                    let mut eof_bits = vec![0u64; self.ir.mask_words];
                    eof_bits[(self.ir.eof_col as usize) / 64] |= 1u64 << ((self.ir.eof_col as usize) % 64);
                    let lit = self.bits_literal(&eof_bits);
                    quote! { , #lit }
                } else {
                    TokenStream2::new()
                };
                let raw = quote! { #sfn::<ONE, __A, S>(#start_args, #entry_lit #f_arg)? };
                if self.nesting.is_some() {
                    let uw = self.batch_scc_val_unwrap(scc, start, quote! { __ret.0 });
                    quote! { { let __ret = #raw; #uw } }
                } else {
                    self.batch_scc_val_unwrap(scc, start, raw)
                }
            }
            _ => {
                let fn_name = self.nt_fn_name(start);
                let f_arg = if self.takes_follow[start as usize] {
                    let mut eof_bits = vec![0u64; self.ir.mask_words];
                    eof_bits[(self.ir.eof_col as usize) / 64] |= 1u64 << ((self.ir.eof_col as usize) % 64);
                    let lit = self.bits_literal(&eof_bits);
                    quote! { , #lit }
                } else {
                    TokenStream2::new()
                };
                let turbo = if self.ir.nts[start as usize].scc_kind == SccKind::Acyclic {
                    quote! { ::<ONE, __A, S> }
                } else {
                    TokenStream2::new()
                };
                let raw = quote! { #fn_name #turbo(#start_args #f_arg)? };
                if self.nesting.is_some() {
                    quote! { #raw.0 }
                } else {
                    raw
                }
            }
        };
        let eof_pat = self.kind_pat(self.ir.eof_col);
        let ls_init = self.nesting.map(|_| quote! { let mut last_start: u32 = #rt::read::Lookahead::pos(ahead) as u32; });

        // Human-readable `kind_words` fallback for `__parso_cursor_syntax`.
        let kind_word_arms = (0..self.ir.eof_col).map(|col| {
            let pat = self.kind_pat(col);
            let lit = Literal::u32_unsuffixed(col);
            quote! { #pat => super::describe_expected(&super::__PARSO_TERMS[#lit as usize]), }
        });
        let nt_word_arms = (0..self.model.n as u32).map(|nt| {
            let lit = Literal::u32_unsuffixed(nt);
            let body = self.cursor_nt_expected_words(nt);
            quote! { #lit => #body, }
        });

        let parse_one_fn = self.can_emit_parse_one().then(|| {
            quote! {
                /// Parses a single start value directly from a [`Lookahead`]
                /// cursor without requiring end-of-input after it. Leaves
                /// `ahead` positioned at the token immediately after the value.
                #[allow(dead_code)]
                #[inline]
                pub fn parse_one<'i, __A, S>(
                    ahead: &mut __A,
                    state: &mut S,
                ) -> ::core::result::Result<#start_ty, Error<S::Error>>
                where
                    __A: #rt::read::Lookahead<'i, Text = Text>,
                    S: Semantics<'i>,
                {
                    match __parso_walk_cursor_inner::<true, __A, S>(ahead, state) {
                        ::core::result::Result::Ok(root) => ::core::result::Result::Ok(root),
                        ::core::result::Result::Err(__CursorErr::Syntax(why)) => {
                            ::core::result::Result::Err(__parso_cursor_syntax(ahead, why))
                        }
                        ::core::result::Result::Err(__CursorErr::Finding(e)) => {
                            ::core::result::Result::Err(e)
                        }
                    }
                }
            }
        });

        Ok(quote! {
            #[allow(dead_code)]
            enum __CursorSyntax {
                Col(u32),
                Nt(u32),
                Eof,
            }

            enum __CursorErr<E> {
                Syntax(__CursorSyntax),
                Finding(Error<E>),
            }

            #[cold]
            #[inline(never)]
            #[allow(unreachable_patterns)]
            fn __parso_cursor_syntax<'i, __A, E>(
                ahead: &__A,
                why: __CursorSyntax,
            ) -> Error<E>
            where
                __A: #rt::read::Lookahead<'i, Text = Text>,
            {
                let expected: ::std::string::String = match why {
                    __CursorSyntax::Col(col) => {
                        super::describe_expected(&super::__PARSO_TERMS[col as usize])
                    }
                    __CursorSyntax::Nt(nt) => match nt {
                        #(#nt_word_arms)*
                        _ => ::std::string::String::from("valid input"),
                    },
                    __CursorSyntax::Eof => ::std::string::String::from("end of input"),
                };
                if #rt::read::Lookahead::kind(ahead) == #rt::source::TK_END {
                    if let ::core::option::Option::Some(lex) = #rt::read::Lookahead::failure(ahead) {
                        return Error::Syntax(lex);
                    }
                    return Error::Syntax(#rt::error::Error::unexpected(
                        #rt::read::Lookahead::pos(ahead),
                        [expected],
                        ::core::option::Option::None,
                    ));
                }
                let words = match #rt::read::Lookahead::kind(ahead) {
                    #(#kind_word_arms)*
                    _ => ::std::string::String::from("end of input"),
                };
                let found = #rt::read::Lookahead::found(
                    ahead,
                    #rt::read::Lookahead::token(ahead),
                    &words,
                );
                Error::Syntax(#rt::error::Error::unexpected(
                    #rt::read::Lookahead::pos(ahead),
                    [expected],
                    ::core::option::Option::Some(found),
                ))
            }

            #[allow(unused_variables, unused_mut, unused_assignments, dead_code, non_snake_case, non_camel_case_types, clippy::all)]
            #[inline]
            fn __parso_walk_cursor_inner<'i, const ONE: bool, __A, S>(
                ahead: &mut __A,
                state: &mut S,
            ) -> ::core::result::Result<#start_ty, __CursorErr<S::Error>>
            where
                __A: #rt::read::Lookahead<'i, Text = Text>,
                S: Semantics<'i>,
            {
                use __CursorErr as BatchErr;
                #helpers
                #nesting_err
                let mut tok_idx: u32 = 0;
                let mut last_end: u32 = 0u32;
                #ls_init
                let mut la: u8 = #rt::read::Lookahead::kind(ahead);
                #(#fns)*
                let root = #start_call;
                if !ONE && la != #eof_pat {
                    return ::core::result::Result::Err(BatchErr::Syntax(__CursorSyntax::Eof));
                }
                ::core::result::Result::Ok(root)
            }

            #[allow(dead_code)]
            fn __parso_walk_cursor<'i, __A, S>(
                ahead: &mut __A,
                state: &mut S,
            ) -> ::core::result::Result<#start_ty, __CursorErr<S::Error>>
            where
                __A: #rt::read::Lookahead<'i, Text = Text>,
                S: Semantics<'i>,
            {
                __parso_walk_cursor_inner::<false, __A, S>(ahead, state)
            }

            /// Parses an entire input directly from a [`Lookahead`] cursor
            /// without materializing `(spans, kinds)` token buffers.
            #[allow(dead_code)]
            #[inline]
            pub fn parse_cursor<'i, __A, S>(
                ahead: &mut __A,
                state: &mut S,
            ) -> ::core::result::Result<#start_ty, Error<S::Error>>
            where
                __A: #rt::read::Lookahead<'i, Text = Text>,
                S: Semantics<'i>,
            {
                match __parso_walk_cursor(ahead, state) {
                    ::core::result::Result::Ok(root) => ::core::result::Result::Ok(root),
                    ::core::result::Result::Err(__CursorErr::Syntax(why)) => {
                        ::core::result::Result::Err(__parso_cursor_syntax(ahead, why))
                    }
                    ::core::result::Result::Err(__CursorErr::Finding(e)) => {
                        ::core::result::Result::Err(e)
                    }
                }
            }

            #parse_one_fn
        })
    }

    fn batch_ret_ty(&self, ty: TokenStream2) -> TokenStream2 {
        if self.nesting.is_some() {
            quote! { ::core::result::Result<(#ty, u32), BatchErr<S::Error>> }
        } else {
            quote! { ::core::result::Result<#ty, BatchErr<S::Error>> }
        }
    }

    fn batch_call_nt_expr(&self, nt: u32, follow: FollowRef, caller_follow: Option<&FollowExpr>) -> TokenStream2 {
        let f_arg = self.follow_arg_for_callee(nt, follow, caller_follow).map(|e| quote! { , #e });
        let args = self.batch_call_args();
        match self.ir.nts[nt as usize].scc_kind {
            SccKind::Cyclic => {
                let scc = self.ir.nts[nt as usize].scc;
                let sfn = self.scc_fn_name(scc);
                let entry_lit = Literal::u32_unsuffixed(nt);
                quote! { #sfn(#args, #entry_lit #f_arg)? }
            }
            _ => {
                let fn_name = self.nt_fn_name(nt);
                quote! { #fn_name(#args #f_arg)? }
            }
        }
    }

    fn emit_batch_subwalk(&self, sw: u32) -> TokenStream2 {
        let meta = self.ir.subwalk_metas[sw as usize];
        let entry_nt = meta.entry_nt;
        let canon_entry = self.model.canon[entry_nt as usize];
        let entry_stack = super::stack(canon_entry);
        let sw_static = format_ident!("__PARSO_SUBWALK_{sw}");
        let fn_name = format_ident!("batch_sub_{sw}");
        let ret_ty = self.batch_ret_ty(self.nt_ret_ty(entry_nt));
        let (f_param, _f_expr) = self.batch_follow_param(entry_nt);
        let active_follow = self.effective_follow_for_nt(entry_nt, "follow");
        let first_check = self.bits_pat_check(quote! { *la }, self.mask_bits(meta.first_mask));
        let accept_check = self.follow_has_check(quote! { *la }, &active_follow);
        let entry_guard = if self.ir.nts[entry_nt as usize].nullable {
            quote! {
                if !((#first_check) || (#accept_check)) {
                    return ::core::result::Result::Err(BatchErr::Syntax(*pos));
                }
            }
        } else {
            quote! {
                if !(#first_check) {
                    return ::core::result::Result::Err(BatchErr::Syntax(*pos));
                }
            }
        };
        let rt = self.runtime;
        let advance = self.batch_advance();
        let ret_ok = if self.nesting.is_some() {
            quote! {
                let (_, __val) = sub_build.#entry_stack.pop().expect("subwalk value");
                let __deep = sub_build.depths.pop().expect("subwalk depth");
                return ::core::result::Result::Ok((__val, __deep));
            }
        } else {
            quote! {
                let (_, __val) = sub_build.#entry_stack.pop().expect("subwalk value");
                return ::core::result::Result::Ok(__val);
            }
        };
        quote! {
            fn #fn_name<'i, 's, S: Semantics<'i>>(
                input: &'i Text,
                spans: &'s [(u32, u32)],
                kinds: &[u8],
                pos: &mut usize,
                la: &mut u8,
                state: &mut S,
                sub_build: &mut Build<'i, 's, S>,
                sub_stack: &mut ::std::vec::Vec<u32>
                #f_param
            ) -> #ret_ty {
                #entry_guard
                sub_build.clear();
                sub_stack.clear();
                sub_stack.push(#sw_static.initial() as u32);
                loop {
                    let __col = __parso_col_of(*la) as usize;
                    if __col > #sw_static.eof() {
                        return ::core::result::Result::Err(BatchErr::Syntax(*pos));
                    }
                    match #sw_static.step(sub_stack, __col) {
                        #rt::ir_walk::Step::Reduced { rule, landing } => {
                            sub_build.reduce(rule, *pos as u32, state).map_err(BatchErr::Finding)?;
                            for &__lr_r in landing {
                                sub_build.reduce(#rt::lr::RuleId(__lr_r), *pos as u32, state).map_err(BatchErr::Finding)?;
                            }
                        }
                        #rt::ir_walk::Step::Shifted { landing } => {
                            #advance
                            for &__lr_r in landing {
                                sub_build.reduce(#rt::lr::RuleId(__lr_r), *pos as u32, state).map_err(BatchErr::Finding)?;
                            }
                        }
                        #rt::ir_walk::Step::Finished => {
                            if !(#accept_check) {
                                return ::core::result::Result::Err(BatchErr::Syntax(*pos));
                            }
                            #ret_ok
                        }
                        #rt::ir_walk::Step::Refused => {
                            return ::core::result::Result::Err(BatchErr::Syntax(*pos));
                        }
                    }
                }
            }
        }
    }

    fn batch_follow_param(&self, nt: u32) -> (TokenStream2, Option<FollowExpr>) {
        if self.takes_follow[nt as usize] {
            let fty = &self.follow_ty;
            (quote! { , follow: #fty }, Some(FollowExpr::Dyn(quote! { follow })))
        } else {
            (TokenStream2::new(), self.const_follow[nt as usize].clone().map(FollowExpr::Static))
        }
    }

    fn batch_advance(&self) -> TokenStream2 {
        let rt = self.runtime;
        match self.bi() {
            BatchInput::Tokens => quote! {
                *pos += 1;
                *la = kinds.get(*pos).copied().unwrap_or(#rt::source::TK_END);
            },
            BatchInput::Cursor => {
                let ls_upd = self.nesting.map(|_| quote! { *last_start = <__A as #rt::read::Lookahead<'i>>::start_of(__tok) as u32; });
                quote! {
                    *last_end = <__A as #rt::read::Lookahead<'i>>::end_of(__tok) as u32;
                    #ls_upd
                    *tok_idx += 1;
                    #rt::read::Lookahead::bump(ahead);
                    *la = #rt::read::Lookahead::kind(ahead);
                }
            }
        }
    }

    fn batch_shift_stmt(&self, col: u32, payload: bool, payload_var: Option<&Ident>) -> TokenStream2 {
        self.batch_shift_stmt_cap(col, payload, payload_var, false)
    }

    fn batch_shift_stmt_cap(
        &self,
        col: u32,
        payload: bool,
        payload_var: Option<&Ident>,
        save_cap: bool,
    ) -> TokenStream2 {
        let rt = self.runtime;
        let pat = self.kind_pat(col);
        let serr = self.batch_syntax_err_col(col);
        match self.bi() {
            BatchInput::Tokens => {
                let bind = if payload {
                    let var = payload_var.expect("payload var");
                    quote! { let #var: &'i Text = spans.get(*pos).and_then(|&(s, e)| input.get(s as usize..e as usize)).unwrap_or_default(); }
                } else {
                    TokenStream2::new()
                };
                quote! {
                    if *la != #pat { return ::core::result::Result::Err(#serr); }
                    #bind
                    *pos += 1;
                    *la = kinds.get(*pos).copied().unwrap_or(#rt::source::TK_END);
                }
            }
            BatchInput::Cursor => {
                let bind = if payload {
                    let var = payload_var.expect("payload var");
                    quote! { let #var: &'i Text = #rt::read::Lookahead::text(ahead, __tok); }
                } else {
                    TokenStream2::new()
                };
                let cap_bind = save_cap.then(|| {
                    quote! { let __parso_cap: usize = #rt::read::Lookahead::item_count_hint(ahead); }
                });
                let ls_upd = self.nesting.map(|_| quote! { *last_start = <__A as #rt::read::Lookahead<'i>>::start_of(__tok) as u32; });
                quote! {
                    if *la != #pat { return ::core::result::Result::Err(#serr); }
                    let __tok = #rt::read::Lookahead::token(ahead);
                    #bind
                    #cap_bind
                    *last_end = <__A as #rt::read::Lookahead<'i>>::end_of(__tok) as u32;
                    #ls_upd
                    *tok_idx += 1;
                    #rt::read::Lookahead::bump(ahead);
                    *la = #rt::read::Lookahead::kind(ahead);
                }
            }
        }
    }

    fn cyclic_list_cap_init(&self, list_nt: u32, has_cap: bool) -> TokenStream2 {
        if self.bi() == BatchInput::Cursor && has_cap {
            let rt = self.runtime;
            let info = self.cyclic_list[list_nt as usize].as_ref().expect("cyclic list");
            let item_ty = self.nt_ret_ty(info.item_nt);
            let div = Literal::usize_unsuffixed(info.items_per_elem.max(1));
            quote! {
                {
                    let __cap_hint = if __parso_cap == 0 {
                        0usize
                    } else {
                        #rt::read::Lookahead::list_capacity::<#item_ty>(ahead, __parso_cap / #div)
                    };
                    ::std::vec::Vec::with_capacity(__cap_hint)
                }
            }
        } else {
            quote! { ::std::vec::Vec::new() }
        }
    }

    fn emit_batch_ops(
        &self,
        ops: &[Op],
        active: Vec<ActiveRule>,
        caller_follow: Option<&FollowExpr>,
        mode: BatchMode,
    ) -> syn::Result<TokenStream2> {
        self.emit_batch_ops_inner(ops, active, caller_follow, None, false, mode, None)
    }

    fn emit_batch_direct_rule(
        &self,
        r: u32,
        slot_base: u16,
        target_follow: Option<&FollowExpr>,
    ) -> syn::Result<TokenStream2> {
        let raw_ops = self.rule_ops(r);
        let shifted: Vec<Op> = raw_ops[1..].iter().map(|&op| Self::shift_op_slots(op, slot_base)).collect();
        let mut code = TokenStream2::new();
        if self.rule_needs_began[r as usize] {
            let bv = Self::began_var(slot_base);
            code.extend(self.batch_began_bind_for_rule(r, &bv));
        }
        if self.nesting.is_some() {
            let dv = Self::deep_var(slot_base);
            code.extend(quote! { let mut #dv = 0u32; });
        }
        let inner = self.emit_batch_ops_inner(
            &shifted,
            vec![ActiveRule { rule: r, next_sym: 0, slot: slot_base }],
            target_follow,
            None,
            false,
            BatchMode::DirectVal,
            None,
        )?;
        code.extend(inner);
        Ok(quote! { { #code } })
    }

    fn make_batch_cont_push(
        &self,
        scc: u32,
        frame_id: u32,
        caller_follow: Option<&FollowExpr>,
        all_pending: &[PendingResume],
        next_slot: u16,
        list_sink: Option<&ListSink>,
        cyc: &mut CyclicState,
    ) -> TokenStream2 {
        let cty = format_ident!("Cont_{scc}");
        let any_sep_seeded = all_pending.iter().any(|pr| pr.sep_seeded_rule.is_some());
        // Fast path: single unchained frame at slot base 0 (no list sink, no seeded sep) reuses `F{frame_id}` directly.
        if list_sink.is_none() && !any_sep_seeded && all_pending.len() == 1 && all_pending[0].active[0].slot == 0 && !all_pending[0].takes_follow {
            let fslots = self.ir.frame_slots(frame_id);
            return self.batch_build_cont(frame_id, fslots, caller_follow);
        }
        if list_sink.is_none() && !any_sep_seeded && all_pending.len() == 1 && all_pending[0].active[0].slot == 0 {
            let fslots = self.ir.frame_slots(frame_id);
            let cf = all_pending[0].follow.as_ref().or(caller_follow);
            return self.batch_build_cont(frame_id, fslots, cf);
        }
        // Chained continuation: allocate `C{cid}` saving all live slots & follow vars across `all_pending`.
        let mut seen = BTreeSet::new();
        let mut saved_slots: Vec<(Ident, TokenStream2)> = Vec::new();
        let mut saved_follows: Vec<Ident> = Vec::new();
        for pr in all_pending {
            for ar in &pr.active {
                if self.rule_needs_began[ar.rule as usize] {
                    let bv = Self::began_var(ar.slot);
                    if seen.insert(bv.to_string()) {
                        saved_slots.push((bv, self.began_ty_for_rule(ar.rule)));
                    }
                }
                if self.nesting.is_some() {
                    let dv = Self::deep_var(ar.slot);
                    if seen.insert(dv.to_string()) {
                        saved_slots.push((dv, quote! { u32 }));
                    }
                }
                if pr.sep_seeded_rule == Some((ar.slot, ar.rule)) {
                    continue;
                }
                let syms = &self.syms_of[ar.rule as usize];
                for (d, ty, _) in &self.carriers_of[ar.rule as usize] {
                    if *d < ar.next_sym && !self.model.is_silent(&syms[*d]) {
                        let sv = Self::slot_var(ar.slot, *d);
                        if seen.insert(sv.to_string()) {
                            saved_slots.push((sv, ty.clone()));
                        }
                    }
                }
            }
            if pr.takes_follow
                && let Some(ref fv) = pr.follow_var
                && seen.insert(fv.to_string())
            {
                saved_follows.push(fv.clone());
            }
        }
        let saved_sink = list_sink.map(|sink| {
            let item_ty = &sink.item_ty;
            if seen.insert(sink.acc_var.to_string()) {
                saved_slots.push((sink.acc_var.clone(), quote! { ::std::vec::Vec<#item_ty> }));
            }
            if let Some(ref dv) = sink.deep_var
                && seen.insert(dv.to_string())
            {
                saved_slots.push((dv.clone(), quote! { u32 }));
            }
            if let Some(ref fv) = sink.follow_var
                && seen.insert(fv.to_string())
            {
                saved_follows.push(fv.clone());
            }
            ListSink { in_list_loop: false, ..sink.clone() }
        });
        let cid = cyc.next_cid;
        cyc.next_cid += 1;
        let cvar = format_ident!("C{cid}");
        let mut inits: Vec<TokenStream2> = saved_slots.iter().map(|(n, _)| quote! { #n, }).collect();
        for fv in &saved_follows {
            inits.push(quote! { #fv, });
        }
        if self.nesting.is_some() {
            inits.push(quote! { saved_tail_deep: cur_tail_deep, });
        }
        cyc.extra_conts.push(ExtraCont {
            id: cid,
            saved_slots,
            saved_follows,
            pending_resumes: all_pending.to_vec(),
            next_slot,
            list_sink: saved_sink,
        });
        quote! { #cty::#cvar { #(#inits)* } }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_inline_resume_chain(
        &self,
        mut pending: Vec<PendingResume>,
        cv_expr: Option<TokenStream2>,
        cd_expr: Option<TokenStream2>,
        next_slot: u16,
        chain_depth: usize,
        in_resume: bool,
        list_sink: Option<&ListSink>,
        cyc: &mut CyclicState,
    ) -> syn::Result<TokenStream2> {
        let pr = pending.pop().expect("non-empty pending resume chain");
        let mut code = TokenStream2::new();
        let mut active = pr.active;
        let top = active.last_mut().expect("active rule in resume");
        let child_var = Self::slot_var(top.slot, top.next_sym);
        top.next_sym += 1;
        if let Some(cv) = cv_expr {
            if !self.is_silent_nt(pr.child_nt) {
                code.extend(quote! { let #child_var = #cv; });
            }
        }
        if self.nesting.is_some()
            && let Some(cd) = cd_expr
        {
            let pdv = Self::deep_var(pr.child_parent_slot);
            code.extend(quote! { #pdv = #pdv.max(#cd); });
        }
        let scc = cyc.scc;
        let r_next = next_slot.max(Self::max_slot_in_ops(&pr.ops, 0) + 1);
        let tail_code = self.emit_batch_ops_inner(
            &pr.ops,
            active,
            pr.follow.as_ref(),
            pr.follow_var.as_ref(),
            pr.takes_follow,
            BatchMode::Cyclic { scc, in_resume },
            Some((cyc, &pending, r_next, chain_depth, list_sink, pr.sep_seeded_rule)),
        )?;
        code.extend(tail_code);
        Ok(code)
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_batch_ops_inner(
        &self,
        ops: &[Op],
        mut active: Vec<ActiveRule>,
        caller_follow: Option<&FollowExpr>,
        caller_follow_var: Option<&Ident>,
        caller_takes_follow: bool,
        mode: BatchMode,
        mut cyc_ctx: Option<(&mut CyclicState, &[PendingResume], u16, usize, Option<&ListSink>, Option<(u16, u32)>)>,
    ) -> syn::Result<TokenStream2> {
        let mut code = TokenStream2::new();
        let rt = self.runtime;
        let mut last_shift_cap = false;
        for (op_idx, &op) in ops.iter().enumerate() {
            let cur_has_cap = last_shift_cap;
            last_shift_cap = false;
            match op {
                Op::Begin { slot } => {
                    let top = *active.last().expect("active rule on Begin");
                    let next_sym = self.syms_of[top.rule as usize][top.next_sym];
                    let PlanSym::Nt(b) = next_sym else {
                        unreachable!("Begin must open a single_prod NT");
                    };
                    let child_r = self.ir.nts[b as usize].single_prod.expect("single_prod");
                    if self.rule_needs_began[child_r as usize] {
                        let bv = Self::began_var(slot);
                        code.extend(self.batch_began_bind_for_rule(child_r, &bv));
                    }
                    if self.nesting.is_some() {
                        let dv = Self::deep_var(slot);
                        code.extend(quote! { let mut #dv = 0u32; });
                    }
                    active.push(ActiveRule { rule: child_r, next_sym: 0, slot });
                }
                Op::Shift { col, payload } => {
                    let top = active.last_mut().expect("active rule");
                    let d = top.next_sym;
                    let var = Self::slot_var(top.slot, d);
                    let save_cap = self.bi() == BatchInput::Cursor
                        && matches!(ops.get(op_idx + 1), Some(Op::PushFrame { target_nt, .. }) if self.is_cyclic_list(*target_nt));
                    code.extend(self.batch_shift_stmt_cap(col, payload, payload.then_some(&var), save_cap));
                    last_shift_cap = save_cap;
                    top.next_sym += 1;
                }
                Op::LeafChild { col, payload, rule, parent_slot } => {
                    let top = active.last_mut().expect("active rule");
                    let d = top.next_sym;
                    let pat = self.kind_pat(col);
                    let serr = self.batch_syntax_err_col(col);
                    code.extend(quote! {
                        if *la != #pat { return ::core::result::Result::Err(#serr); }
                    });
                    let need_span = self.rule_needs_began[rule as usize];
                    let mut taken = Vec::new();
                    match self.bi() {
                        BatchInput::Tokens => {
                            let need_end = need_span || self.nesting.is_some();
                            if need_end {
                                code.extend(quote! { let __leaf_at = *pos as u32; });
                            }
                            if payload {
                                code.extend(quote! {
                                    let __leaf_txt: &'i Text = spans.get(*pos).and_then(|&(s, e)| input.get(s as usize..e as usize)).unwrap_or_default();
                                });
                                taken.push(quote! { __leaf_txt });
                            }
                            code.extend(self.batch_advance());
                            if let ReduceSchedule::Lazy(m) = self.ir.rules[rule as usize].schedule {
                                let mb = self.mask_bits(m);
                                let check = self.bits_pat_check(quote! { *la }, mb);
                                let lerr = self.batch_syntax_err_mask(mb, Some(self.model.lhs(rule)));
                                code.extend(quote! {
                                    if !(#check) { return ::core::result::Result::Err(#lerr); }
                                });
                            }
                            if need_span {
                                code.extend(quote! {
                                    let span = __parso_walk_span_of(spans, __leaf_at, __leaf_at + 1);
                                });
                            }
                        }
                        BatchInput::Cursor => {
                            code.extend(quote! { let __tok = #rt::read::Lookahead::token(ahead); });
                            if need_span {
                                code.extend(quote! {
                                    let __leaf_start = <__A as #rt::read::Lookahead<'i>>::start_of(__tok) as u32;
                                    let __leaf_end = <__A as #rt::read::Lookahead<'i>>::end_of(__tok) as u32;
                                });
                            }
                            if payload {
                                code.extend(quote! {
                                    let __leaf_txt: &'i Text = #rt::read::Lookahead::text(ahead, __tok);
                                });
                                taken.push(quote! { __leaf_txt });
                            }
                            code.extend(self.batch_advance());
                            if let ReduceSchedule::Lazy(m) = self.ir.rules[rule as usize].schedule {
                                let mb = self.mask_bits(m);
                                let check = self.bits_pat_check(quote! { *la }, mb);
                                let lerr = self.batch_syntax_err_mask(mb, Some(self.model.lhs(rule)));
                                code.extend(quote! {
                                    if !(#check) { return ::core::result::Result::Err(#lerr); }
                                });
                            }
                            if need_span {
                                code.extend(quote! {
                                    let span = Span::new(__leaf_start, __leaf_end);
                                });
                            }
                        }
                    }
                    let call = self.emit_batch_value(rule, &taken)?;
                    let var = Self::slot_var(top.slot, d);
                    let carries = self.model.carries(&self.syms_of[top.rule as usize][d]);
                    let end_expr = match self.bi() {
                        BatchInput::Tokens => quote! { (__leaf_at + 1) as usize },
                        BatchInput::Cursor => quote! { *tok_idx as usize },
                    };
                    let (nest_stmt, deep_expr) = self.batch_nesting_check(rule, quote! { 0u32 }, end_expr);
                    if carries && !self.is_silent_nt(self.model.lhs(rule)) {
                        code.extend(quote! { let #var = (#call).map_err(|e| BatchErr::Finding(Error::Semantic(e)))?; });
                    } else {
                        code.extend(quote! { let _ = (#call).map_err(|e| BatchErr::Finding(Error::Semantic(e)))?; });
                    }
                    code.extend(nest_stmt);
                    if self.nesting.is_some() {
                        let pdv = Self::deep_var(parent_slot);
                        code.extend(quote! { #pdv = #pdv.max(#deep_expr); });
                    }
                    top.next_sym += 1;
                }
                Op::EmptyChild { rule, follow, parent_slot } => {
                    let top = active.last_mut().expect("active rule");
                    let d = top.next_sym;
                    let fe = self.follow_expr(follow, caller_follow);
                    let check = self.follow_has_check(quote! { *la }, &fe);
                    let eerr = match &fe {
                        FollowExpr::Static(bits) => self.batch_syntax_err_mask(bits, Some(self.model.lhs(rule))),
                        FollowExpr::Dyn(_) => self.batch_syntax_err_nt(self.model.lhs(rule)),
                    };
                    code.extend(quote! {
                        if !(#check) { return ::core::result::Result::Err(#eerr); }
                    });
                    if self.rule_needs_began[rule as usize] {
                        code.extend(self.batch_empty_span_bind());
                    }
                    let call = self.emit_batch_value(rule, &[])?;
                    let var = Self::slot_var(top.slot, d);
                    let carries = self.model.carries(&self.syms_of[top.rule as usize][d]);
                    let end_expr = match self.bi() {
                        BatchInput::Tokens => quote! { *pos },
                        BatchInput::Cursor => quote! { *tok_idx as usize },
                    };
                    let (nest_stmt, deep_expr) = self.batch_nesting_check(rule, quote! { 0u32 }, end_expr);
                    if carries && !self.is_silent_nt(self.model.lhs(rule)) {
                        code.extend(quote! { let #var = (#call).map_err(|e| BatchErr::Finding(Error::Semantic(e)))?; });
                    } else {
                        code.extend(quote! { let _ = (#call).map_err(|e| BatchErr::Finding(Error::Semantic(e)))?; });
                    }
                    code.extend(nest_stmt);
                    if self.nesting.is_some() {
                        let pdv = Self::deep_var(parent_slot);
                        code.extend(quote! { #pdv = #pdv.max(#deep_expr); });
                    }
                    top.next_sym += 1;
                }
                Op::CallAcyclic { nt, follow, parent_slot } => {
                    let top = active.last_mut().expect("active rule");
                    let d = top.next_sym;
                    let call = self.batch_call_nt_expr(nt, follow, caller_follow);
                    let var = Self::slot_var(top.slot, d);
                    let carries = !self.is_silent_nt(nt);
                    if self.nesting.is_some() {
                        let pdv = Self::deep_var(parent_slot);
                        if carries {
                            code.extend(quote! {
                                let (#var, __cd) = #call;
                                #pdv = #pdv.max(__cd);
                            });
                        } else {
                            code.extend(quote! {
                                let (_, __cd) = #call;
                                #pdv = #pdv.max(__cd);
                            });
                        }
                    } else if carries {
                        code.extend(quote! { let #var = #call; });
                    } else {
                        code.extend(quote! { let _ = #call; });
                    }
                    top.next_sym += 1;
                }
                Op::CallMachine { nt, follow, parent_slot } => {
                    let top = active.last_mut().expect("active rule");
                    let d = top.next_sym;
                    let scc = self.ir.nts[nt as usize].scc;
                    let call = self.batch_call_nt_expr(nt, follow, caller_follow);
                    let var = Self::slot_var(top.slot, d);
                    let carries = !self.is_silent_nt(nt);
                    if self.nesting.is_some() {
                        let pdv = Self::deep_var(parent_slot);
                        let unwrap = if carries {
                            let uw = self.batch_scc_val_unwrap(scc, nt, quote! { __cv });
                            quote! { let #var = #uw; }
                        } else {
                            TokenStream2::new()
                        };
                        code.extend(quote! {
                            let (__cv, __cd) = #call;
                            #unwrap
                            #pdv = #pdv.max(__cd);
                        });
                    } else if carries {
                        let uw = self.batch_scc_val_unwrap(scc, nt, quote! { __cv });
                        code.extend(quote! {
                            let __cv = #call;
                            let #var = #uw;
                        });
                    } else {
                        code.extend(quote! { let _ = #call; });
                    }
                    top.next_sym += 1;
                }
                Op::CallLrSubwalk { subwalk, follow, parent_slot } => {
                    let top = active.last_mut().expect("active rule");
                    let d = top.next_sym;
                    let nt = self.ir.subwalk_metas[subwalk as usize].entry_nt;
                    let f_arg = self.follow_arg_for_callee(nt, follow, caller_follow).map(|e| quote! { , #e });
                    let sw_fn = format_ident!("batch_sub_{subwalk}");
                    let call = quote! { #sw_fn(input, spans, kinds, pos, la, state, sub_build, sub_stack #f_arg)? };
                    let var = Self::slot_var(top.slot, d);
                    let carries = !self.is_silent_nt(nt);
                    if self.nesting.is_some() {
                        let pdv = Self::deep_var(parent_slot);
                        if carries {
                            code.extend(quote! {
                                let (#var, __cd) = #call;
                                #pdv = #pdv.max(__cd);
                            });
                        } else {
                            code.extend(quote! {
                                let (_, __cd) = #call;
                                #pdv = #pdv.max(__cd);
                            });
                        }
                    } else if carries {
                        code.extend(quote! { let #var = #call; });
                    } else {
                        code.extend(quote! { let _ = #call; });
                    }
                    top.next_sym += 1;
                }
                Op::Need { mask_id } => {
                    let mb = self.mask_bits(mask_id);
                    let check = self.bits_pat_check(quote! { *la }, mb);
                    let owner = active.last().map(|ar| self.model.lhs(ar.rule));
                    let nerr = self.batch_syntax_err_mask(mb, owner);
                    let is_cursor = self.bi() == BatchInput::Cursor;
                    let guard = match &mode {
                        BatchMode::Acyclic if is_cursor && owner == Some(self.start) => {
                            quote! { !ONE && !(#check) }
                        }
                        BatchMode::Cyclic { scc, .. }
                            if is_cursor
                                && *scc == self.ir.nts[self.start as usize].scc
                                && owner.is_some() =>
                        {
                            quote! { !(ONE && conts.is_empty()) && !(#check) }
                        }
                        _ => quote! { !(#check) },
                    };
                    code.extend(quote! {
                        if #guard { return ::core::result::Result::Err(#nerr); }
                    });
                }
                Op::Close { rule, slot, parent_slot, .. } => {
                    let top = active.pop().expect("active rule on Close");
                    debug_assert_eq!(top.rule, rule);
                    debug_assert_eq!(top.slot, slot);
                    let syms = &self.syms_of[rule as usize];
                    let carriers = &self.carriers_of[rule as usize];
                    let taken: Vec<TokenStream2> = carriers
                        .iter()
                        .map(|(d, _, _)| {
                            if self.model.is_silent(&syms[*d]) {
                                quote! { () }
                            } else {
                                let v = Self::slot_var(slot, *d);
                                quote! { #v }
                            }
                        })
                        .collect();
                    if self.rule_needs_began[rule as usize] {
                        let bv = Self::began_var(slot);
                        code.extend(self.batch_span_bind_for_rule(rule, &quote! { #bv }));
                    }
                    let call = if cyc_ctx.as_ref().is_some_and(|c| c.5 == Some((slot, rule))) {
                        let rest_var = Self::slot_var(slot, syms.len() - 1);
                        quote! { ::core::result::Result::Ok(#rest_var) }
                    } else {
                        self.emit_batch_value(rule, &taken)?
                    };
                    let deep0 = if self.nesting.is_some() {
                        let dv = Self::deep_var(slot);
                        quote! { #dv }
                    } else {
                        quote! { 0u32 }
                    };
                    let end_expr = match self.bi() {
                        BatchInput::Tokens => quote! { *pos },
                        BatchInput::Cursor => quote! { *tok_idx as usize },
                    };
                    let (nest_stmt, deep_expr) = self.batch_nesting_check(rule, deep0, end_expr);
                    let lhs = self.model.lhs(rule);
                    match parent_slot {
                        Some(ps) => {
                            let parent = active.last_mut().expect("parent on fused Close");
                            let pd = parent.next_sym;
                            if !self.is_silent_nt(lhs) {
                                let pvar = Self::slot_var(ps, pd);
                                code.extend(quote! { let #pvar = (#call).map_err(|e| BatchErr::Finding(Error::Semantic(e)))?; });
                            } else {
                                code.extend(quote! { let _ = (#call).map_err(|e| BatchErr::Finding(Error::Semantic(e)))?; });
                            }
                            code.extend(nest_stmt);
                            if self.nesting.is_some() {
                                let pdv = Self::deep_var(ps);
                                code.extend(quote! { #pdv = #pdv.max(#deep_expr); });
                            }
                            parent.next_sym += 1;
                        }
                        None => match mode {
                            BatchMode::Acyclic => {
                                if !self.is_silent_nt(lhs) {
                                    code.extend(quote! { let __out = (#call).map_err(|e| BatchErr::Finding(Error::Semantic(e)))?; });
                                } else {
                                    code.extend(quote! { let _ = (#call).map_err(|e| BatchErr::Finding(Error::Semantic(e)))?; });
                                }
                                code.extend(nest_stmt);
                                if self.nesting.is_some() {
                                    if !self.is_silent_nt(lhs) {
                                        code.extend(quote! { return ::core::result::Result::Ok((__out, #deep_expr)); });
                                    } else {
                                        code.extend(quote! { return ::core::result::Result::Ok(((), #deep_expr)); });
                                    }
                                } else if !self.is_silent_nt(lhs) {
                                    code.extend(quote! { return ::core::result::Result::Ok(__out); });
                                } else {
                                    code.extend(quote! { return ::core::result::Result::Ok(()); });
                                }
                            }
                            BatchMode::DirectVal => {
                                if !self.is_silent_nt(lhs) {
                                    code.extend(quote! { let __out = (#call).map_err(|e| BatchErr::Finding(Error::Semantic(e)))?; });
                                } else {
                                    code.extend(quote! { let _ = (#call).map_err(|e| BatchErr::Finding(Error::Semantic(e)))?; });
                                }
                                code.extend(nest_stmt);
                                if self.nesting.is_some() {
                                    if !self.is_silent_nt(lhs) {
                                        code.extend(quote! { (__out, #deep_expr) });
                                    } else {
                                        code.extend(quote! { #deep_expr });
                                    }
                                } else if !self.is_silent_nt(lhs) {
                                    code.extend(quote! { __out });
                                } else {
                                    code.extend(quote! { () });
                                }
                            }
                            BatchMode::Cyclic { scc, in_resume } => {
                                if !self.is_silent_nt(lhs) {
                                    code.extend(quote! { let __out = (#call).map_err(|e| BatchErr::Finding(Error::Semantic(e)))?; });
                                } else {
                                    code.extend(quote! { let _ = (#call).map_err(|e| BatchErr::Finding(Error::Semantic(e)))?; });
                                }
                                code.extend(nest_stmt);
                                if let Some((ref mut cyc, pending, next_slot, chain_depth, list_sink, _)) = cyc_ctx
                                    && !pending.is_empty()
                                {
                                    let cv = (!self.is_silent_nt(lhs)).then(|| quote! { __out });
                                    let cd = self.nesting.map(|_| deep_expr);
                                    let resumed = self.emit_inline_resume_chain(
                                        pending.to_vec(),
                                        cv,
                                        cd,
                                        next_slot,
                                        chain_depth,
                                        in_resume,
                                        list_sink,
                                        cyc,
                                    )?;
                                    code.extend(resumed);
                                } else if let Some((_, _, _, _, Some(sink), _)) = cyc_ctx {
                                    let acc = &sink.acc_var;
                                    let deep_upd = self.nesting.map(|_| {
                                        let dv = sink.deep_var.as_ref().expect("sink deep_var");
                                        quote! { #dv = #dv.max(cur_tail_deep.max(#deep_expr)); cur_tail_deep = 0; }
                                    });
                                    let tail_upd = sink.tail_f_upd.as_ref();
                                    if sink.in_list_loop {
                                        code.extend(quote! {
                                            #acc.push(__out);
                                            #deep_upd
                                            #tail_upd
                                            continue 'list;
                                        });
                                    } else {
                                        let ltvar = format_ident!("ListCont_{}", sink.list_nt);
                                        let lf_arg = sink.follow_var.as_ref().map(|fv| quote! { , #fv });
                                        let ld_arg = sink.deep_var.as_ref().map(|dv| quote! { , #dv });
                                        code.extend(quote! {
                                            #acc.push(__out);
                                            #deep_upd
                                            #tail_upd
                                            todo = Todo::#ltvar(#acc #lf_arg #ld_arg);
                                            continue 'scc;
                                        });
                                    }
                                } else {
                                    let wrapped = self.batch_scc_val_wrap(scc, lhs, quote! { __out });
                                    let res_expr = if self.nesting.is_some() {
                                        quote! { (__wrapped_res, __merged) }
                                    } else {
                                        quote! { __wrapped_res }
                                    };
                                    let ret_stmt = if in_resume {
                                        quote! { __res = #res_expr; continue 'resume; }
                                    } else {
                                        quote! { break 'enter #res_expr; }
                                    };
                                    if self.nesting.is_some() {
                                        code.extend(quote! {
                                            let __merged = cur_tail_deep.max(#deep_expr);
                                            cur_tail_deep = 0;
                                            let __wrapped_res = #wrapped;
                                            #ret_stmt
                                        });
                                    } else {
                                        code.extend(quote! {
                                            let __wrapped_res = #wrapped;
                                            #ret_stmt
                                        });
                                    }
                                }
                            }
                        },
                    }
                }
                Op::TailJump { nt, follow } => match mode {
                    BatchMode::Cyclic { in_resume, scc } => {
                        if let Some((_, pending, _, _, _, _)) = cyc_ctx.as_ref() {
                            debug_assert!(pending.is_empty(), "TailJump cannot run with pending inline resumes");
                        }
                        let cont_kw = if in_resume { quote! { continue 'scc; } } else { quote! { continue 'enter; } };
                        let f_expr = self.follow_arg_for_callee(nt, follow, caller_follow);
                        let set_follow = f_expr.map(|e| quote! { follow = #e; });
                        if self.nesting.is_some() {
                            let dv = Self::deep_var(active[0].slot);
                            code.extend(quote! { cur_tail_deep = cur_tail_deep.max(#dv); });
                        }
                        if self.is_cyclic_list(nt) {
                            let lvar = format_ident!("ListCont_{nt}");
                            let lf = self.takes_follow[nt as usize].then(|| quote! { , follow });
                            let ld = self.nesting.map(|_| quote! { , 0u32 });
                            code.extend(quote! {
                                #set_follow
                                todo = Todo::#lvar(::std::vec::Vec::new() #lf #ld);
                                #cont_kw
                            });
                        } else {
                            let active_follow = if self.takes_follow[nt as usize] {
                                FollowExpr::Dyn(quote! { follow })
                            } else if let Some(bits) = &self.const_follow[nt as usize] {
                                FollowExpr::Static(bits.clone())
                            } else {
                                FollowExpr::Static(vec![0u64; self.ir.mask_words])
                            };
                            let terr = self.batch_syntax_err_nt(nt);
                            let disp = self.emit_nt_dispatch(
                                nt,
                                quote! { *la },
                                &active_follow,
                                quote! { return ::core::result::Result::Err(#terr); },
                                |r, _is_empty| {
                                    if self.is_direct_cyclic_rule(r) {
                                        let direct_code = self.emit_batch_direct_rule(r, 0, Some(&active_follow))?;
                                        let silent = self.is_silent_nt(nt);
                                        let wrapped = self.batch_scc_val_wrap(scc, nt, quote! { __out });
                                        let ret_stmt = if in_resume {
                                            quote! { __res = __tail_res; continue 'resume; }
                                        } else {
                                            quote! { break 'enter __tail_res; }
                                        };
                                        return Ok(match (self.nesting.is_some(), silent) {
                                            (true, true) => quote! {
                                                let __td = #direct_code;
                                                let __merged = cur_tail_deep.max(__td);
                                                cur_tail_deep = 0;
                                                let __out = ();
                                                let __tail_res = (#wrapped, __merged);
                                                #ret_stmt
                                            },
                                            (true, false) => quote! {
                                                let (__out, __td) = #direct_code;
                                                let __merged = cur_tail_deep.max(__td);
                                                cur_tail_deep = 0;
                                                let __tail_res = (#wrapped, __merged);
                                                #ret_stmt
                                            },
                                            (false, true) => quote! {
                                                #direct_code;
                                                let __out = ();
                                                let __tail_res = #wrapped;
                                                #ret_stmt
                                            },
                                            (false, false) => quote! {
                                                let __out = #direct_code;
                                                let __tail_res = #wrapped;
                                                #ret_stmt
                                            },
                                        });
                                    }
                                    let rlit = Literal::u32_unsuffixed(r);
                                    Ok(quote! {
                                        todo = Todo::EnterRule(#rlit);
                                        #cont_kw
                                    })
                                },
                            )?;
                            code.extend(quote! {
                                #set_follow
                                #disp
                            });
                        }
                    }
                    _ => unreachable!("TailJump outside Cyclic"),
                },
                Op::PushFrame { frame_id, target_nt, follow } => {
                    let BatchMode::Cyclic { scc, in_resume } = mode else {
                        unreachable!("PushFrame outside Cyclic");
                    };
                    let cont_kw = if in_resume { quote! { continue 'scc; } } else { quote! { continue 'enter; } };
                    let (cyc, outer_pending, next_slot, chain_depth, list_sink, _) = cyc_ctx.as_mut().expect("cyc_ctx in Cyclic mode");
                    let fp = &self.ir.frames[frame_id as usize];
                    let fslots = self.ir.frame_slots(frame_id);
                    debug_assert_eq!(fslots.len(), active.len());
                    let rule_slot_base = active[0].slot;
                    let shifted_r_ops: Vec<Op> = self
                        .frame_resume_ops(frame_id)
                        .iter()
                        .map(|&op| Self::shift_op_slots(op, rule_slot_base))
                        .collect();
                    let seeded_sep = self
                        .frame_is_seeded_sep(frame_id)
                        .then(|| *active.last().expect("active rule"));
                    let cur_pr = PendingResume {
                        ops: shifted_r_ops,
                        active: active.clone(),
                        child_nt: target_nt,
                        child_parent_slot: fp.child_parent_slot + rule_slot_base,
                        follow: caller_follow.cloned(),
                        follow_var: caller_follow_var.cloned(),
                        takes_follow: caller_takes_follow,
                        sep_seeded_rule: seeded_sep.map(|ar| (ar.slot, ar.rule)),
                    };
                    let mut all_pending = outer_pending.to_vec();
                    let cur_max = Self::max_slot_in_ops(&cur_pr.ops, active.iter().map(|a| a.slot).max().unwrap_or(0));
                    let child_slot_base = (*next_slot).max(cur_max + 1);
                    all_pending.push(cur_pr);

                    let fe = self.follow_expr(follow, caller_follow);
                    let f_set_target = self.follow_arg_for_callee(target_nt, follow, caller_follow);
                    let rec_opt = self.single_chainable_rec_rule(target_nt);
                    let already_held = all_pending
                        .iter()
                        .any(|pr| pr.active.iter().any(|ar| self.model.lhs(ar.rule) == target_nt));
                    let can_chain = *chain_depth < MAX_BATCH_CHAIN
                        && cyc.extra_conts.len() < 16
                        && rec_opt.is_some()
                        && !already_held;

                    if self.is_cyclic_list(target_nt) {
                        let cont_expr = self.make_batch_cont_push(
                            scc,
                            frame_id,
                            caller_follow,
                            &all_pending,
                            child_slot_base,
                            *list_sink,
                            *cyc,
                        );
                        let cap_init = if let Some(ar) = seeded_sep {
                            let syms = &self.syms_of[ar.rule as usize];
                            let mut taken = BTreeMap::new();
                            for (d, _, _) in &self.carriers_of[ar.rule as usize] {
                                if *d < syms.len() - 1 {
                                    let v = Self::slot_var(ar.slot, *d);
                                    taken.insert(*d, quote! { #v });
                                }
                            }
                            let first_item = self.emit_batch_item_tuple(ar.rule, syms.len() - 1, &taken);
                            quote! { ::std::vec![#first_item] }
                        } else {
                            self.cyclic_list_cap_init(target_nt, cur_has_cap)
                        };
                        let save_td = self.nesting.map(|_| quote! { cur_tail_deep = 0; });
                        let set_tf = f_set_target.as_ref().map(|e| quote! { follow = #e; });
                        let lvar = format_ident!("ListCont_{target_nt}");
                        let lf = self.takes_follow[target_nt as usize].then(|| quote! { , follow });
                        let ld = self.nesting.map(|_| quote! { , 0u32 });
                        code.extend(quote! {
                            let __cf = #cont_expr;
                            conts.push(__cf);
                            #save_td
                            #set_tf
                            todo = Todo::#lvar(#cap_init #lf #ld);
                            #cont_kw
                        });
                    } else if can_chain {
                        let rec_r = rec_opt.expect("checked");
                        let perr = self.batch_syntax_err_nt(target_nt);
                        let disp = self.emit_nt_dispatch(
                            target_nt,
                            quote! { *la },
                            &fe,
                            quote! { return ::core::result::Result::Err(#perr); },
                            |target_r, _is_empty| {
                                if target_r == rec_r {
                                    let raw_ops = self.rule_ops(target_r);
                                    let shifted: Vec<Op> = raw_ops[1..]
                                        .iter()
                                        .map(|&op| Self::shift_op_slots(op, child_slot_base))
                                        .collect();
                                    let rec_next = child_slot_base.max(Self::max_slot_in_ops(&shifted, child_slot_base)) + 1;
                                    let mut prefix = TokenStream2::new();
                                    if self.rule_needs_began[target_r as usize] {
                                        let bv = Self::began_var(child_slot_base);
                                        prefix.extend(self.batch_began_bind_for_rule(target_r, &bv));
                                    }
                                    if self.nesting.is_some() {
                                        let dv = Self::deep_var(child_slot_base);
                                        prefix.extend(quote! { let mut #dv = 0u32; });
                                    }
                                    let (cf_opt, cf_var, cf_takes) = if self.takes_follow[target_nt as usize] {
                                        let fv = format_ident!("__cf_{child_slot_base}");
                                        let fe_init = f_set_target.as_ref().expect("target follow");
                                        prefix.extend(quote! { let #fv = #fe_init; });
                                        (Some(FollowExpr::Dyn(quote! { #fv })), Some(fv), true)
                                    } else {
                                        (self.const_follow[target_nt as usize].clone().map(FollowExpr::Static), None, false)
                                    };
                                    let inner = self.emit_batch_ops_inner(
                                        &shifted,
                                        vec![ActiveRule { rule: target_r, next_sym: 0, slot: child_slot_base }],
                                        cf_opt.as_ref(),
                                        cf_var.as_ref(),
                                        cf_takes,
                                        BatchMode::Cyclic { scc, in_resume },
                                        Some((*cyc, &all_pending, rec_next, *chain_depth + 1, *list_sink, None)),
                                    )?;
                                    prefix.extend(inner);
                                    Ok(prefix)
                                } else {
                                    // Direct target rule: run inline, then unwind `all_pending` inline!
                                    let direct_code = self.emit_batch_direct_rule(target_r, child_slot_base, Some(&fe))?;
                                    let silent = self.is_silent_nt(target_nt);
                                    let (bind, cv, cd) = match (self.nesting.is_some(), silent) {
                                        (true, true) => (quote! { let __dd = #direct_code; }, None, Some(quote! { __dd })),
                                        (true, false) => (quote! { let (__dv, __dd) = #direct_code; }, Some(quote! { __dv }), Some(quote! { __dd })),
                                        (false, true) => (quote! { #direct_code; }, None, None),
                                        (false, false) => (quote! { let __dv = #direct_code; }, Some(quote! { __dv }), None),
                                    };
                                    let resumed = self.emit_inline_resume_chain(
                                        all_pending.clone(),
                                        cv,
                                        cd,
                                        child_slot_base,
                                        *chain_depth,
                                        in_resume,
                                        *list_sink,
                                        *cyc,
                                    )?;
                                    Ok(quote! {
                                        #bind
                                        #resumed
                                    })
                                }
                            },
                        )?;
                        code.extend(disp);
                    } else {
                        let has_direct = self.model.rules_of[target_nt as usize]
                            .iter()
                            .any(|&r| self.is_direct_cyclic_rule(r));
                        let perr = self.batch_syntax_err_nt(target_nt);
                        if has_direct {
                            let cont_expr = self.make_batch_cont_push(
                                scc,
                                frame_id,
                                caller_follow,
                                &all_pending,
                                child_slot_base,
                                *list_sink,
                                *cyc,
                            );
                            let disp = self.emit_grouped_single_token_cursor_dispatch(
                                target_nt,
                                &fe,
                                quote! { return ::core::result::Result::Err(#perr); },
                                |expr| expr,
                                |target_r, _is_empty| {
                                    if self.is_direct_cyclic_rule(target_r) {
                                        self.emit_batch_direct_rule(target_r, child_slot_base, Some(&fe))
                                    } else {
                                        let save_td = self.nesting.map(|_| quote! { cur_tail_deep = 0; });
                                        let set_tf = f_set_target.as_ref().map(|e| quote! { follow = #e; });
                                        let tr_lit = Literal::u32_unsuffixed(target_r);
                                        Ok(quote! {
                                            let __cf = #cont_expr;
                                            conts.push(__cf);
                                            #save_td
                                            #set_tf
                                            todo = Todo::EnterRule(#tr_lit);
                                            #cont_kw
                                        })
                                    }
                                },
                            )?;
                            let silent = self.is_silent_nt(target_nt);
                            let (bind, cv, cd) = match (self.nesting.is_some(), silent) {
                                (true, true) => (quote! { let __dd = #disp; }, None, Some(quote! { __dd })),
                                (true, false) => (quote! { let (__dv, __dd) = #disp; }, Some(quote! { __dv }), Some(quote! { __dd })),
                                (false, true) => (quote! { #disp; }, None, None),
                                (false, false) => (quote! { let __dv = #disp; }, Some(quote! { __dv }), None),
                            };
                            let resumed = self.emit_inline_resume_chain(
                                all_pending,
                                cv,
                                cd,
                                child_slot_base,
                                *chain_depth,
                                in_resume,
                                *list_sink,
                                *cyc,
                            )?;
                            code.extend(quote! {
                                #bind
                                #resumed
                            });
                        } else {
                            let cont_expr = self.make_batch_cont_push(
                                scc,
                                frame_id,
                                caller_follow,
                                &all_pending,
                                child_slot_base,
                                *list_sink,
                                *cyc,
                            );
                            let disp = self.emit_nt_dispatch(
                                target_nt,
                                quote! { *la },
                                &fe,
                                quote! { return ::core::result::Result::Err(#perr); },
                                |target_r, _is_empty| {
                                    let save_td = self.nesting.map(|_| quote! { cur_tail_deep = 0; });
                                    let set_tf = f_set_target.as_ref().map(|e| quote! { follow = #e; });
                                    let tr_lit = Literal::u32_unsuffixed(target_r);
                                    Ok(quote! {
                                        let __cf = #cont_expr;
                                        conts.push(__cf);
                                        #save_td
                                        #set_tf
                                        todo = Todo::EnterRule(#tr_lit);
                                        #cont_kw
                                    })
                                },
                            )?;
                            code.extend(disp);
                        }
                    }
                    // After `PushFrame`, execution either diverged (`continue 'enter/'scc`) or
                    // already executed the remaining resume chain inline; nothing follows.
                    return Ok(code);
                }
            }
        }
        Ok(code)
    }

    fn batch_cont_fields(&self, frame_id: u32) -> Vec<(Ident, TokenStream2, Option<TokenStream2>)> {
        // Returns (field_name, field_type, init_expr_none_for_default)
        let fslots = self.ir.frame_slots(frame_id);
        let mut fields = Vec::new();
        for (i, fs) in fslots.iter().enumerate() {
            let is_innermost = i + 1 == fslots.len();
            if self.rule_needs_began[fs.rule as usize] {
                fields.push((Self::began_var(fs.slot), self.began_ty_for_rule(fs.rule), None));
            }
            if self.nesting.is_some() {
                fields.push((Self::deep_var(fs.slot), quote! { u32 }, None));
            }
            let syms = &self.syms_of[fs.rule as usize];
            let limit = if is_innermost { fs.dot as usize } else { fs.dot as usize };
            for (d, _, _) in &self.carriers_of[fs.rule as usize] {
                if *d < limit && !self.model.is_silent(&syms[*d]) {
                    let ty = self.model.sym_ty(&syms[*d], Via::S).expect("carrier ty");
                    fields.push((Self::slot_var(fs.slot, *d), ty, None));
                }
            }
        }
        if self.frame_takes_follow[frame_id as usize] {
            fields.push((format_ident!("caller_follow"), self.follow_ty.clone(), None));
        }
        if self.nesting.is_some() {
            fields.push((format_ident!("saved_tail_deep"), quote! { u32 }, None));
        }
        fields
    }

    fn batch_build_cont(&self, frame_id: u32, _fslots: &[parso_core::walk_ir::FrameSlot], caller_follow: Option<&FollowExpr>) -> TokenStream2 {
        let scc = self.frame_scc[frame_id as usize];
        let cty = format_ident!("Cont_{scc}");
        let fvar = format_ident!("F{frame_id}");
        let fields = self.batch_cont_fields(frame_id);
        let inits = fields.iter().map(|(name, _, _)| {
            if name == "caller_follow" {
                let cf = match caller_follow.expect("frame takes follow") {
                    FollowExpr::Dyn(e) => e.clone(),
                    FollowExpr::Static(bits) => self.bits_literal(bits),
                };
                quote! { caller_follow: #cf, }
            } else if name == "saved_tail_deep" {
                quote! { saved_tail_deep: cur_tail_deep, }
            } else {
                quote! { #name, }
            }
        });
        quote! { #cty::#fvar { #(#inits)* } }
    }

    fn emit_batch_acyclic(&self, a: u32) -> syn::Result<TokenStream2> {
        let fn_name = self.nt_fn_name(a);
        let ret_ty = self.batch_ret_ty(self.nt_ret_ty(a));
        let (f_param, f_expr) = self.batch_follow_param(a);
        let active_follow = self.effective_follow_for_nt(a, "follow");

        let batch_generics = self.batch_sig_generics_with_one(self.bi() == BatchInput::Cursor && a == self.start);
        let batch_params = self.batch_sig_params();
        let call_args = self.batch_call_args();
        let nt_err = self.batch_syntax_err_nt(a);

        // Fast path for forward `Sep` delegating to `TailLoop` `Tail`.
        if self.model.class[a as usize] == Class::Sep && self.is_forward_list[a as usize] {
            let some_r = self.model.rule_named(a, "some");
            let syms = &self.syms_of[some_r as usize];
            let tail_nt = match syms.last() {
                Some(PlanSym::Nt(b)) => *b,
                _ => unreachable!("Sep some ends in Tail"),
            };
            let body = self.emit_nt_dispatch(
                a,
                quote! { *la },
                &active_follow,
                quote! { ::core::result::Result::Err(#nt_err) },
                |r, _is_empty| {
                    if r != some_r {
                        if self.nesting.is_some() {
                            return Ok(quote! { ::core::result::Result::Ok((::std::vec::Vec::new(), 0u32)) });
                        } else {
                            return Ok(quote! { ::core::result::Result::Ok(::std::vec::Vec::new()) });
                        }
                    }
                    let rp = &self.ir.rules[r as usize];
                    let ops = &self.ir.ops[rp.ops_start as usize..(rp.ops_start + rp.ops_len) as usize];
                    let mut prefix_ops = Vec::new();
                    let mut tail_follow = FollowRef::Static(0);
                    for &op in ops {
                        match op {
                            Op::CallAcyclic { nt, follow, .. } if nt == tail_nt => {
                                tail_follow = follow;
                                break;
                            }
                            Op::Begin { .. } => {}
                            other => prefix_ops.push(other),
                        }
                    }
                    let init_deep = self.nesting.map(|_| quote! { let mut deep_0 = 0u32; });
                    let prefix_code = self.emit_batch_ops(
                        &prefix_ops,
                        vec![ActiveRule { rule: r, next_sym: 0, slot: 0 }],
                        f_expr.as_ref(),
                        BatchMode::Acyclic,
                    )?;
                    let mut taken = BTreeMap::new();
                    for (d, _, _) in &self.carriers_of[r as usize] {
                        if *d < syms.len() - 1 {
                            taken.insert(*d, { let v = Self::slot_var(0, *d); quote! { #v } });
                        }
                    }
                    let first_item = self.emit_batch_item_tuple(r, syms.len() - 1, &taken);
                    let tail_into = self.nt_into_name(tail_nt);
                    let tf = self.follow_arg_for_callee(tail_nt, tail_follow, f_expr.as_ref()).map(|e| quote! { , #e });
                    let mut out_check = TokenStream2::new();
                    if let ReduceSchedule::Lazy(m) = self.ir.rules[r as usize].schedule {
                        let mb = self.mask_bits(m);
                        let check = self.bits_pat_check(quote! { *la }, mb);
                        let lerr = self.batch_syntax_err_mask(mb, Some(a));
                        out_check.extend(quote! {
                            if !(#check) { return ::core::result::Result::Err(#lerr); }
                        });
                    }
                    if self.nesting.is_some() {
                        Ok(quote! {
                            #init_deep
                            #prefix_code
                            let mut __out = ::std::vec![#first_item];
                            let __td = #tail_into(#call_args, &mut __out #tf)?;
                            #out_check
                            ::core::result::Result::Ok((__out, deep_0.max(__td)))
                        })
                    } else {
                        Ok(quote! {
                            #prefix_code
                            let mut __out = ::std::vec![#first_item];
                            #tail_into(#call_args, &mut __out #tf)?;
                            #out_check
                            ::core::result::Result::Ok(__out)
                        })
                    }
                },
            )?;
            let inline_attr = if self.nt_total_ops(a) <= 16 {
                quote! { #[inline(always)] }
            } else {
                quote! { #[inline] }
            };
            return Ok(quote! {
                #inline_attr
                fn #fn_name #batch_generics(
                    #batch_params
                    #f_param
                ) -> #ret_ty {
                    #body
                }
            });
        }

        let body = self.emit_nt_dispatch(
            a,
            quote! { *la },
            &active_follow,
            quote! { ::core::result::Result::Err(#nt_err) },
            |r, _is_empty| {
                let rp = &self.ir.rules[r as usize];
                let ops = &self.ir.ops[rp.ops_start as usize..(rp.ops_start + rp.ops_len) as usize];
                let mut code = TokenStream2::new();
                if self.rule_needs_began[r as usize] {
                    let bv = format_ident!("began_0");
                    code.extend(self.batch_began_bind_for_rule(r, &bv));
                }
                if self.nesting.is_some() {
                    code.extend(quote! { let mut deep_0 = 0u32; });
                }
                let inner = self.emit_batch_ops(
                    &ops[1..], // skip leading Begin { slot: 0 }
                    vec![ActiveRule { rule: r, next_sym: 0, slot: 0 }],
                    f_expr.as_ref(),
                    BatchMode::Acyclic,
                )?;
                code.extend(inner);
                Ok(code)
            },
        )?;
        let inline_attr = if self.nt_total_ops(a) <= 16 {
            quote! { #[inline(always)] }
        } else {
            quote! { #[inline] }
        };
        Ok(quote! {
            #inline_attr
            fn #fn_name #batch_generics(
                #batch_params
                #f_param
            ) -> #ret_ty {
                #body
            }
        })
    }

    fn emit_batch_tail_loop(&self, a: u32) -> syn::Result<TokenStream2> {
        let fn_name = self.nt_fn_name(a);
        let is_silent = self.is_silent_nt(a);
        let (f_param, f_expr) = self.batch_follow_param(a);
        let f_param_mut = if self.takes_follow[a as usize] {
            let fty = &self.follow_ty;
            quote! { , mut follow: #fty }
        } else {
            TokenStream2::new()
        };
        let batch_generics = self.batch_sig_generics();
        let batch_params = self.batch_sig_params();
        let call_args = self.batch_call_args();

        if is_silent {
            let ret_ty = self.batch_ret_ty(quote! { () });
            let ret_body = self.emit_batch_tail_loop_raw(a, false)?;
            Ok(quote! {
                #[inline]
                fn #fn_name #batch_generics(
                    #batch_params
                    #f_param_mut
                ) -> #ret_ty {
                    #ret_body
                }
            })
        } else {
            let into_name = self.nt_into_name(a);
            let item_ty = self.list_item_ty(a);
            let into_ret = if self.nesting.is_some() {
                quote! { ::core::result::Result<u32, BatchErr<S::Error>> }
            } else {
                quote! { ::core::result::Result<(), BatchErr<S::Error>> }
            };
            let into_body = self.emit_batch_tail_loop_raw(a, true)?;
            let wrap_ret = self.batch_ret_ty(quote! { ::std::vec::Vec<#item_ty> });
            let f_pass = match f_expr.as_ref() {
                Some(FollowExpr::Dyn(e)) => quote! { , #e },
                _ => TokenStream2::new(),
            };
            let wrap_body = if self.nesting.is_some() {
                quote! {
                    let mut out = ::std::vec::Vec::new();
                    let __d = #into_name(#call_args, &mut out #f_pass)?;
                    ::core::result::Result::Ok((out, __d))
                }
            } else {
                quote! {
                    let mut out = ::std::vec::Vec::new();
                    #into_name(#call_args, &mut out #f_pass)?;
                    ::core::result::Result::Ok(out)
                }
            };
            Ok(quote! {
                #[inline]
                fn #into_name #batch_generics(
                    #batch_params,
                    out: &mut ::std::vec::Vec<#item_ty>
                    #f_param_mut
                ) -> #into_ret {
                    #into_body
                }

                #[inline]
                fn #fn_name #batch_generics(
                    #batch_params
                    #f_param
                ) -> #wrap_ret {
                    #wrap_body
                }
            })
        }
    }

    fn emit_batch_tail_loop_raw(&self, a: u32, is_list: bool) -> syn::Result<TokenStream2> {
        let is_silent = !is_list;
        let f_expr = if self.takes_follow[a as usize] {
            Some(FollowExpr::Dyn(quote! { follow }))
        } else {
            self.const_follow[a as usize].clone().map(FollowExpr::Static)
        };
        let active_follow = self.effective_follow_for_nt(a, "follow");
        let init_total = self.nesting.map(|_| quote! { let mut __total_deep = 0u32; });
        let nt_err = self.batch_syntax_err_nt(a);
        let dispatch = self.emit_nt_dispatch(
            a,
            quote! { *la },
            &active_follow,
            quote! { return ::core::result::Result::Err(#nt_err); },
            |r, _is_empty| {
                let rp = &self.ir.rules[r as usize];
                let ops = &self.ir.ops[rp.ops_start as usize..(rp.ops_start + rp.ops_len) as usize];
                let syms = &self.syms_of[r as usize];
                let is_self_tail = syms.last() == Some(&PlanSym::Nt(a));
                let mut prefix_ops = Vec::new();
                let mut tail_follow = None;
                let mut need_mask = None;
                for &op in &ops[1..] {
                    match op {
                        Op::Close { .. } => {}
                        Op::Need { mask_id } => need_mask = Some(mask_id),
                        Op::TailJump { follow, .. } => {
                            tail_follow = Some(follow);
                            break;
                        }
                        other => prefix_ops.push(other),
                    }
                }
                let mut code = TokenStream2::new();
                if self.nesting.is_some() {
                    code.extend(quote! { let mut deep_0 = 0u32; });
                }
                code.extend(self.emit_batch_ops(
                    &prefix_ops,
                    vec![ActiveRule { rule: r, next_sym: 0, slot: 0 }],
                    f_expr.as_ref(),
                    BatchMode::Acyclic,
                )?);
                if is_self_tail {
                    if is_list {
                        let mut taken = BTreeMap::new();
                        for (d, _, _) in &self.carriers_of[r as usize] {
                            if *d < syms.len() - 1 {
                                taken.insert(*d, { let v = Self::slot_var(0, *d); quote! { #v } });
                            }
                        }
                        let item = self.emit_batch_item_tuple(r, syms.len() - 1, &taken);
                        code.extend(quote! { out.push(#item); });
                    }
                    if self.nesting.is_some() {
                        code.extend(quote! { __total_deep = __total_deep.max(deep_0); });
                    }
                    if let Some(tf) = tail_follow
                        && let Some(fe) = self.follow_arg_for_callee(a, tf, f_expr.as_ref())
                    {
                        code.extend(quote! { follow = #fe; });
                    }
                    code.extend(quote! { continue; });
                } else {
                    if let Some(m) = need_mask {
                        let mb = self.mask_bits(m);
                        let check = self.bits_pat_check(quote! { *la }, mb);
                        let nerr = self.batch_syntax_err_mask(mb, Some(a));
                        code.extend(quote! {
                            if !(#check) { return ::core::result::Result::Err(#nerr); }
                        });
                    }
                    if is_list && !syms.is_empty() {
                        let mut taken = BTreeMap::new();
                        for (d, _, _) in &self.carriers_of[r as usize] {
                            taken.insert(*d, { let v = Self::slot_var(0, *d); quote! { #v } });
                        }
                        let item = self.emit_batch_item_tuple(r, syms.len(), &taken);
                        code.extend(quote! { out.push(#item); });
                    }
                    if self.nesting.is_some() {
                        if is_silent {
                            code.extend(quote! {
                                __total_deep = __total_deep.max(deep_0);
                                return ::core::result::Result::Ok(((), __total_deep));
                            });
                        } else {
                            code.extend(quote! {
                                __total_deep = __total_deep.max(deep_0);
                                return ::core::result::Result::Ok(__total_deep);
                            });
                        }
                    } else {
                        code.extend(quote! { return ::core::result::Result::Ok(()); });
                    }
                }
                Ok(code)
            },
        )?;
        Ok(quote! {
            #init_total
            loop {
                #dispatch
            }
        })
    }

    fn emit_batch_collect_loop(&self, a: u32) -> syn::Result<TokenStream2> {
        let fn_name = self.nt_fn_name(a);
        let ret_val_ty = self.nt_ret_ty(a);
        let ret_ty = self.batch_ret_ty(ret_val_ty);
        let (_f_param, f_expr) = self.batch_follow_param(a);
        let f_param_mut = if self.takes_follow[a as usize] {
            let fty = &self.follow_ty;
            quote! { , mut follow: #fty }
        } else {
            TokenStream2::new()
        };
        let active_follow = self.effective_follow_for_nt(a, "follow");
        let rules = &self.model.rules_of[a as usize];
        let mut tail_rules = Vec::new();
        for &r in rules {
            if self.syms_of[r as usize].last() == Some(&PlanSym::Nt(a)) {
                tail_rules.push(r);
            }
        }
        let col_ty = format_ident!("Collect_{a}");
        let mut col_variants = Vec::new();
        let mut unwind_arms = Vec::new();
        for &r in &tail_rules {
            let rvar = format_ident!("R{r}");
            let syms = &self.syms_of[r as usize];
            let mut fdefs = Vec::new();
            let mut fnames = Vec::new();
            if self.rule_needs_began[r as usize] {
                let bty = self.began_ty_for_rule(r);
                fdefs.push(quote! { began: #bty, });
                fnames.push(quote! { began, });
            }
            if self.nesting.is_some() {
                fdefs.push(quote! { child_deep: u32, });
                fnames.push(quote! { child_deep, });
            }
            let mut taken = Vec::new();
            for (d, ty, _) in &self.carriers_of[r as usize] {
                if *d < syms.len() - 1 {
                    if !self.model.is_silent(&syms[*d]) {
                        let fv = format_ident!("v{d}");
                        fdefs.push(quote! { #fv: #ty, });
                        fnames.push(quote! { #fv, });
                        taken.push(quote! { #fv });
                    } else {
                        taken.push(quote! { () });
                    }
                }
            }
            taken.push(quote! { __acc });
            col_variants.push(quote! { #rvar { #(#fdefs)* }, });
            let need_stmt = if let ReduceSchedule::Lazy(m) = self.ir.rules[r as usize].schedule {
                let mb = self.mask_bits(m);
                let check = self.bits_pat_check(quote! { *la }, mb);
                let nerr = self.batch_syntax_err_mask(mb, Some(a));
                quote! {
                    if !(#check) { return ::core::result::Result::Err(#nerr); }
                }
            } else {
                TokenStream2::new()
            };
            let span_stmt = if self.rule_needs_began[r as usize] {
                self.batch_span_bind_for_rule(r, &quote! { began })
            } else {
                TokenStream2::new()
            };
            let call = self.emit_batch_value(r, &taken)?;
            let deep0 = if self.nesting.is_some() {
                quote! { __acc_deep.max(child_deep) }
            } else {
                quote! { 0u32 }
            };
            let end_expr = match self.bi() {
                BatchInput::Tokens => quote! { *pos },
                BatchInput::Cursor => quote! { *tok_idx as usize },
            };
            let (nest_stmt, deep_expr) = self.batch_nesting_check(r, deep0, end_expr);
            let set_deep = self.nesting.map(|_| quote! { __acc_deep = #deep_expr; });
            unwind_arms.push(quote! {
                #col_ty::#rvar { #(#fnames)* } => {
                    #need_stmt
                    #span_stmt
                    __acc = (#call).map_err(|e| BatchErr::Finding(Error::Semantic(e)))?;
                    #nest_stmt
                    #set_deep
                }
            });
        }

        let nt_err = self.batch_syntax_err_nt(a);
        let dispatch = self.emit_nt_dispatch(
            a,
            quote! { *la },
            &active_follow,
            quote! { return ::core::result::Result::Err(#nt_err); },
            |r, _is_empty| {
                let rp = &self.ir.rules[r as usize];
                let ops = &self.ir.ops[rp.ops_start as usize..(rp.ops_start + rp.ops_len) as usize];
                let syms = &self.syms_of[r as usize];
                let is_self_tail = syms.last() == Some(&PlanSym::Nt(a));
                if is_self_tail {
                    let mut prefix_ops = Vec::new();
                    let mut tail_follow = None;
                    for &op in &ops[1..] {
                        match op {
                            Op::TailJump { follow, .. } => {
                                tail_follow = Some(follow);
                                break;
                            }
                            other => prefix_ops.push(other),
                        }
                    }
                    let mut code = TokenStream2::new();
                    if self.rule_needs_began[r as usize] {
                        let bv = format_ident!("began_0");
                        code.extend(self.batch_began_bind_for_rule(r, &bv));
                    }
                    if self.nesting.is_some() {
                        code.extend(quote! { let mut deep_0 = 0u32; });
                    }
                    code.extend(self.emit_batch_ops(
                        &prefix_ops,
                        vec![ActiveRule { rule: r, next_sym: 0, slot: 0 }],
                        f_expr.as_ref(),
                        BatchMode::Acyclic,
                    )?);
                    let rvar = format_ident!("R{r}");
                    let mut inits = Vec::new();
                    if self.rule_needs_began[r as usize] {
                        inits.push(quote! { began: began_0, });
                    }
                    if self.nesting.is_some() {
                        inits.push(quote! { child_deep: deep_0, });
                    }
                    for (d, _, _) in &self.carriers_of[r as usize] {
                        if *d < syms.len() - 1 && !self.model.is_silent(&syms[*d]) {
                            let fv = format_ident!("v{d}");
                            let sv = Self::slot_var(0, *d);
                            inits.push(quote! { #fv: #sv, });
                        }
                    }
                    if let Some(tf) = tail_follow
                        && let Some(fe) = self.follow_arg_for_callee(a, tf, f_expr.as_ref())
                    {
                        code.extend(quote! { follow = #fe; });
                    }
                    code.extend(quote! {
                        __items.push(#col_ty::#rvar { #(#inits)* });
                        continue;
                    });
                    Ok(code)
                } else {
                    let mut code = TokenStream2::new();
                    if self.rule_needs_began[r as usize] {
                        let bv = format_ident!("began_0");
                        code.extend(self.batch_began_bind_for_rule(r, &bv));
                    }
                    if self.nesting.is_some() {
                        code.extend(quote! { let mut deep_0 = 0u32; });
                    }
                    // Base rule closes into `break` value (not `return`).
                    let base_ops = &ops[1..ops.len() - 1];
                    let close_op = ops[ops.len() - 1];
                    code.extend(self.emit_batch_ops(
                        base_ops,
                        vec![ActiveRule { rule: r, next_sym: 0, slot: 0 }],
                        f_expr.as_ref(),
                        BatchMode::Acyclic,
                    )?);
                    let Op::Close { rule: cr, .. } = close_op else {
                        unreachable!("collect base ends with Close");
                    };
                    let taken: Vec<TokenStream2> = self.carriers_of[cr as usize]
                        .iter()
                        .map(|(d, _, _)| {
                            if self.model.is_silent(&syms[*d]) {
                                quote! { () }
                            } else {
                                let sv = Self::slot_var(0, *d);
                                quote! { #sv }
                            }
                        })
                        .collect();
                    if self.rule_needs_began[cr as usize] {
                        code.extend(self.batch_span_bind_for_rule(cr, &quote! { began_0 }));
                    }
                    let call = self.emit_batch_value(cr, &taken)?;
                    let deep0 = if self.nesting.is_some() { quote! { deep_0 } } else { quote! { 0u32 } };
                    let end_expr = match self.bi() {
                        BatchInput::Tokens => quote! { *pos },
                        BatchInput::Cursor => quote! { *tok_idx as usize },
                    };
                    let (nest_stmt, deep_expr) = self.batch_nesting_check(cr, deep0, end_expr);
                    code.extend(quote! {
                        let __bv = (#call).map_err(|e| BatchErr::Finding(Error::Semantic(e)))?;
                        #nest_stmt
                    });
                    if self.nesting.is_some() {
                        code.extend(quote! { break (__bv, #deep_expr); });
                    } else {
                        code.extend(quote! { break __bv; });
                    }
                    Ok(code)
                }
            },
        )?;

        let (acc_bind, ret_ok) = if self.nesting.is_some() {
            (
                quote! { let (mut __acc, mut __acc_deep) = loop { #dispatch }; },
                quote! { ::core::result::Result::Ok((__acc, __acc_deep)) },
            )
        } else {
            (
                quote! { let mut __acc = loop { #dispatch }; },
                quote! { ::core::result::Result::Ok(__acc) },
            )
        };

        let batch_generics = self.batch_sig_generics();
        let batch_params = self.batch_sig_params();
        Ok(quote! {
            #[inline]
            fn #fn_name #batch_generics(
                #batch_params
                #f_param_mut
            ) -> #ret_ty {
                enum #col_ty<'i, S: Semantics<'i>> {
                    #(#col_variants)*
                    __Never(::core::convert::Infallible, ::core::marker::PhantomData<(&'i (), S)>),
                }
                let mut __items: ::std::vec::Vec<#col_ty<'i, S>> = ::std::vec::Vec::new();
                #acc_bind
                if !__items.is_empty() {
                    while let ::core::option::Option::Some(__item) = __items.pop() {
                        match __item {
                            #(#unwind_arms)*
                            #col_ty::__Never(n, _) => match n {},
                        }
                    }
                }
                #ret_ok
            }
        })
    }

    fn emit_batch_cyclic(&self, scc: u32) -> syn::Result<TokenStream2> {
        let sfn = self.scc_fn_name(scc);
        let cty = format_ident!("Cont_{scc}");
        let vty_name = self.batch_val_enum_name(scc);

        // Identify cyclic lists whose single-rule `item_nt` is inlined directly
        // inside `'list: loop`, and prune list-only inlined item NTs from `SccVal`.
        let mut inlined_item_rule_of: BTreeMap<u32, u32> = BTreeMap::new();
        for &a in &self.scc_nts[&scc] {
            if let Some(info) = &self.cyclic_list[a as usize]
                && self.model.rules_of[info.item_nt as usize].len() == 1
                && let Some(item_r) = self.single_chainable_rec_rule(info.item_nt)
            {
                inlined_item_rule_of.insert(a, item_r);
            }
        }
        let mut nt_uses_outside_cl_item: BTreeSet<u32> = BTreeSet::new();
        for r in 1..self.model.plan.rules() as u32 {
            let lhs = self.model.lhs(r);
            let cl_item_of_rule = self.cyclic_list[lhs as usize]
                .as_ref()
                .filter(|info| info.r_more == r && inlined_item_rule_of.contains_key(&lhs))
                .map(|info| info.item_nt);
            let rlen = self.syms_of[r as usize].len();
            for (idx, sym) in self.syms_of[r as usize].iter().enumerate() {
                if let PlanSym::Nt(b) = *sym {
                    let is_cl_item_slot = cl_item_of_rule == Some(b) && idx + 2 == rlen;
                    if !is_cl_item_slot {
                        nt_uses_outside_cl_item.insert(b);
                    }
                }
            }
        }
        let mut list_only_inlined_nts: BTreeSet<u32> = BTreeSet::new();
        for (&a, _) in &inlined_item_rule_of {
            let item_nt = self.cyclic_list[a as usize].as_ref().expect("cyclic list").item_nt;
            if item_nt != self.start && !nt_uses_outside_cl_item.contains(&item_nt) {
                list_only_inlined_nts.insert(item_nt);
            }
        }

        let val_nts: Vec<u32> = self.scc_val_nts[&scc]
            .iter()
            .copied()
            .filter(|a| !list_only_inlined_nts.contains(a))
            .collect();
        let has_val_enum = !val_nts.is_empty();
        let vty = if has_val_enum {
            quote! { #vty_name<'i, S> }
        } else {
            quote! { () }
        };
        let val_enum_def = if has_val_enum {
            let vars = val_nts.iter().map(|&a| {
                let vn = format_ident!("V{a}");
                let ty = self.nt_ret_ty(a);
                quote! { #vn(#ty), }
            });
            let needs_unit = self.scc_nts[&scc]
                .iter()
                .any(|&a| !list_only_inlined_nts.contains(&a) && self.is_silent_nt(a));
            let unit_var = needs_unit.then(|| quote! { Unit, });
            quote! {
                enum #vty_name<'i, S: Semantics<'i>> {
                    #(#vars)*
                    #unit_var
                    __Never(::core::convert::Infallible, ::core::marker::PhantomData<(&'i (), S)>),
                }
            }
        } else {
            TokenStream2::new()
        };
        let any_f_param = self.scc_nts[&scc].iter().any(|&a| self.takes_follow[a as usize]);
        let f_param = if any_f_param {
            let fty = &self.follow_ty;
            quote! { , mut follow: #fty }
        } else {
            TokenStream2::new()
        };
        let f_expr = any_f_param.then(|| FollowExpr::Dyn(quote! { follow }));
        let ret_ty = self.batch_ret_ty(vty.clone());

        let mut cyc_state = CyclicState {
            scc,
            extra_conts: Vec::new(),
            next_cid: 0,
        };
        let frames = self.scc_frames.get(&scc).cloned().unwrap_or_default();
        let mut cont_variants = Vec::new();
        let mut resume_arms = Vec::new();
        for &fid in &frames {
            let owner_nt = self.model.lhs(self.ir.frame_slots(fid)[0].rule);
            if self.frame_owner_is_cyclic_list(fid) || list_only_inlined_nts.contains(&owner_nt) || self.frame_is_seeded_sep(fid) {
                continue;
            }
            let fvar = format_ident!("F{fid}");
            let fields = self.batch_cont_fields(fid);
            let fdefs = fields.iter().map(|(n, t, _)| quote! { #n: #t, });
            let fnames = fields.iter().map(|(n, _, _)| {
                if n.to_string().starts_with("deep_") {
                    quote! { mut #n, }
                } else {
                    quote! { #n, }
                }
            });
            cont_variants.push(quote! { #fvar { #(#fdefs)* }, });

            let fp = &self.ir.frames[fid as usize];
            let fslots = self.ir.frame_slots(fid);
            let last_fs = *fslots.last().expect("frame slot");
            let child_nt = match self.syms_of[last_fs.rule as usize][last_fs.dot as usize] {
                PlanSym::Nt(b) => b,
                _ => unreachable!("frame suspends on NT"),
            };
            let mut active: Vec<ActiveRule> = fslots
                .iter()
                .map(|fs| ActiveRule {
                    rule: fs.rule,
                    next_sym: fs.dot as usize,
                    slot: fs.slot,
                })
                .collect();
            let top = active.last_mut().expect("innermost");
            let child_var = Self::slot_var(top.slot, top.next_sym);
            top.next_sym += 1;

            let f_takes = self.frame_takes_follow[fid as usize];
            let cf_var = f_takes.then(|| format_ident!("caller_follow"));
            let resume_follow = if f_takes {
                Some(FollowExpr::Dyn(quote! { caller_follow }))
            } else {
                self.frame_const_follow[fid as usize].clone().map(FollowExpr::Static)
            };
            let r_ops = self.frame_resume_ops(fid);
            let r_next = Self::max_slot_in_ops(r_ops, fslots.len() as u16) + 1;
            let r_code = self.emit_batch_ops_inner(
                r_ops,
                active,
                resume_follow.as_ref(),
                cf_var.as_ref(),
                f_takes,
                BatchMode::Cyclic { scc, in_resume: true },
                Some((&mut cyc_state, &[], r_next, 0, None, None)),
            )?;
            let restore_td = self.nesting.map(|_| quote! { cur_tail_deep = saved_tail_deep; });
            let bind_child = if !self.is_silent_nt(child_nt) {
                let uw = self.batch_scc_val_unwrap(scc, child_nt, quote! { __child_val });
                quote! { let #child_var = #uw; }
            } else {
                TokenStream2::new()
            };
            let merge_cd = self.nesting.map(|_| {
                let pdv = Self::deep_var(fp.child_parent_slot);
                quote! { #pdv = #pdv.max(__child_deep); }
            });
            resume_arms.push(quote! {
                #cty::#fvar { #(#fnames)* } => {
                    #restore_td
                    #bind_child
                    #merge_cd
                    #r_code
                }
            });
        }

        // Emit flat accumulator continuation variants and loop arms for cyclic lists.
        let mut list_todo_variants = Vec::new();
        let mut list_todo_arms = Vec::new();
        for &a in &self.scc_nts[&scc] {
            let Some(info) = self.cyclic_list[a as usize].clone() else {
                continue;
            };
            let item_nt = info.item_nt;
            let item_ty = self.nt_ret_ty(item_nt);
            let a_takes = self.takes_follow[a as usize];
            let lvar = format_ident!("List_{a}");
            let ltvar = format_ident!("ListCont_{a}");
            let fty = &self.follow_ty;
            let inlined_item_r = inlined_item_rule_of.get(&a).copied();

            let lf_def = a_takes.then(|| quote! { list_follow: #fty, });
            let lf_pat = a_takes.then(|| quote! { list_follow, });
            let ld_def = self.nesting.map(|_| quote! { deep: u32, saved_tail_deep: u32, });
            let ld_pat = self.nesting.map(|_| quote! { mut deep, saved_tail_deep, });

            let lt_f_ty = a_takes.then(|| quote! { , #fty });
            let lt_d_ty = self.nesting.map(|_| quote! { , u32 });
            list_todo_variants.push(quote! { #ltvar(::std::vec::Vec<#item_ty> #lt_f_ty #lt_d_ty), });

            let lt_f_pat = a_takes.then(|| quote! { , mut __list_follow });
            let lt_d_pat = self.nesting.map(|_| quote! { , mut __list_deep });
            let active_list_follow = if a_takes {
                FollowExpr::Dyn(quote! { __list_follow })
            } else if let Some(bits) = &self.const_follow[a as usize] {
                FollowExpr::Static(bits.clone())
            } else {
                FollowExpr::Static(vec![0u64; self.ir.mask_words])
            };
            let list_follow_opt = a_takes
                .then(|| FollowExpr::Dyn(quote! { __list_follow }))
                .or_else(|| self.const_follow[a as usize].clone().map(FollowExpr::Static));

            // Skip `Cont::List_{a}` and its resume arm when `item_nt` is inlined via `ListSink`.
            if inlined_item_r.is_none() {
                cont_variants.push(quote! { #lvar { acc: ::std::vec::Vec<#item_ty>, #lf_def #ld_def }, });
                let uw_item = self.batch_scc_val_unwrap(scc, item_nt, quote! { __child_val });
                let restore_td = self.nesting.map(|_| quote! {
                    cur_tail_deep = saved_tail_deep;
                    deep = deep.max(__child_deep);
                });
                let lf_to_todo = a_takes.then(|| quote! { , list_follow });
                let ld_to_todo = self.nesting.map(|_| quote! { , deep });
                resume_arms.push(quote! {
                    #cty::#lvar { mut acc, #lf_pat #ld_pat } => {
                        #restore_td
                        let __item = #uw_item;
                        acc.push(__item);
                        todo = Todo::#ltvar(acc #lf_to_todo #ld_to_todo);
                        continue 'scc;
                    }
                });
            }

            // Loop body for `Todo::ListCont_{a}`: handle leading exact shifts,
            // inline every direct rule (or single-rule inlined `item_nt`), and
            // fast-path container-opening rules directly into `'list` / `'enter`.
            let prefix_code: Vec<TokenStream2> = info
                .prefix_shifts
                .iter()
                .map(|&col| self.batch_shift_stmt(col, false, None))
                .collect();
            let item_fe = self.union_bits_with_follow(&info.item_first_bits, list_follow_opt.as_ref());
            let item_f_arg = self.takes_follow[item_nt as usize].then(|| match &item_fe {
                FollowExpr::Static(bits) => self.bits_literal(bits),
                FollowExpr::Dyn(e) => e.clone(),
            });
            let tail_f_upd: Option<TokenStream2> = None;
            let list_item_body = if let Some(item_r) = inlined_item_r {
                let raw_ops = self.rule_ops(item_r);
                let mut code = TokenStream2::new();
                if self.rule_needs_began[item_r as usize] {
                    let bv = format_ident!("began_0");
                    code.extend(self.batch_began_bind_for_rule(item_r, &bv));
                }
                if self.nesting.is_some() {
                    code.extend(quote! { let mut deep_0 = 0u32; });
                }
                let item_takes = self.takes_follow[item_nt as usize];
                let cf_var = item_takes.then(|| format_ident!("__cf_0"));
                if item_takes {
                    let fe_init = item_f_arg.as_ref().expect("item follow");
                    code.extend(quote! { let __cf_0 = #fe_init; });
                }
                let r_follow = if item_takes {
                    Some(FollowExpr::Dyn(quote! { __cf_0 }))
                } else {
                    self.const_follow[item_nt as usize].clone().map(FollowExpr::Static)
                };
                let r_next = Self::max_slot_in_ops(&raw_ops[1..], 0) + 1;
                let sink = ListSink {
                    list_nt: a,
                    item_ty: item_ty.clone(),
                    acc_var: format_ident!("__acc"),
                    follow_var: a_takes.then(|| format_ident!("__list_follow")),
                    deep_var: self.nesting.map(|_| format_ident!("__list_deep")),
                    tail_f_upd: tail_f_upd.clone(),
                    in_list_loop: true,
                };
                code.extend(self.emit_batch_ops_inner(
                    &raw_ops[1..],
                    vec![ActiveRule { rule: item_r, next_sym: 0, slot: 0 }],
                    r_follow.as_ref(),
                    cf_var.as_ref(),
                    item_takes,
                    BatchMode::Cyclic { scc, in_resume: false },
                    Some((&mut cyc_state, &[], r_next, 0, Some(&sink), None)),
                )?);
                code
            } else {
                let item_err = self.batch_syntax_err_nt(item_nt);
                self.emit_grouped_single_token_cursor_dispatch(
                    item_nt,
                    &item_fe,
                    quote! { return ::core::result::Result::Err(#item_err); },
                    |expr| {
                        let push = if self.nesting.is_some() {
                            quote! {
                                let (__iv, __id) = #expr;
                                __acc.push(__iv);
                                __list_deep = __list_deep.max(__id);
                            }
                        } else {
                            quote! {
                                let __iv = #expr;
                                __acc.push(__iv);
                            }
                        };
                        quote! {
                            #push
                            #tail_f_upd
                            continue 'list;
                        }
                    },
                    |item_r, _is_empty| {
                        if self.is_direct_cyclic_rule(item_r) {
                            let direct_code = self.emit_batch_direct_rule(item_r, 0, Some(&item_fe))?;
                            let push = if self.nesting.is_some() {
                                quote! {
                                    let (__iv, __id) = #direct_code;
                                    __acc.push(__iv);
                                    __list_deep = __list_deep.max(__id);
                                }
                            } else {
                                quote! {
                                    let __iv = #direct_code;
                                    __acc.push(__iv);
                                }
                            };
                            return Ok(quote! {
                                #push
                                #tail_f_upd
                                continue 'list;
                            });
                        }
                        let raw_ops = self.rule_ops(item_r);
                        let lf_save = a_takes.then(|| quote! { list_follow: __list_follow, });
                        let ld_save = self.nesting.map(|_| quote! { deep: __list_deep, saved_tail_deep: cur_tail_deep, });
                        let save_td = self.nesting.map(|_| quote! { cur_tail_deep = 0; });
                        // Fast path: container-opening rule `[Begin, Shift, PushFrame -> CyclicList]`.
                        if raw_ops.len() >= 3
                            && matches!(raw_ops[0], Op::Begin { .. })
                            && let Op::Shift { col, payload } = raw_ops[1]
                            && let Op::PushFrame { frame_id, target_nt, follow: inner_follow } = raw_ops[2]
                            && self.is_cyclic_list(target_nt)
                            && {
                                let fslots = self.ir.frame_slots(frame_id);
                                fslots.len() == 1
                                    && fslots[0].rule == item_r
                                    && fslots[0].slot == 0
                                    && fslots[0].dot == 1
                                    && !self.frame_is_seeded_sep(frame_id)
                            }
                        {
                            let began_init = self.rule_needs_began[item_r as usize]
                                .then(|| self.batch_began_bind_for_rule(item_r, &format_ident!("began_0")));
                            let deep_init = self.nesting.map(|_| quote! { let mut deep_0 = 0u32; });
                            let item_takes = self.takes_follow[item_nt as usize];
                            let cf_init = item_takes.then(|| {
                                let fe_init = item_f_arg.as_ref().expect("item follow");
                                quote! { let __cf_0 = #fe_init; }
                            });
                            let cf_expr = if item_takes {
                                Some(FollowExpr::Dyn(quote! { __cf_0 }))
                            } else {
                                self.const_follow[item_nt as usize].clone().map(FollowExpr::Static)
                            };
                            let s00 = Self::slot_var(0, 0);
                            let shift = self.batch_shift_stmt_cap(col, payload, payload.then_some(&s00), true);
                            let fslots = self.ir.frame_slots(frame_id);
                            let cont_f = self.batch_build_cont(frame_id, fslots, cf_expr.as_ref());
                            let cap_init = self.cyclic_list_cap_init(target_nt, true);
                            let inner_f_expr = self.follow_arg_for_callee(target_nt, inner_follow, cf_expr.as_ref());
                            if target_nt == a {
                                let reset_deep = self.nesting.map(|_| quote! { __list_deep = 0u32; });
                                let upd_lf = inner_f_expr.as_ref().map(|e| quote! { __list_follow = #e; });
                                return Ok(quote! {
                                    #began_init
                                    #deep_init
                                    #cf_init
                                    #shift
                                    conts.push(#cty::#lvar { acc: __acc, #lf_save #ld_save });
                                    #save_td
                                    conts.push(#cont_f);
                                    #reset_deep
                                    #upd_lf
                                    __acc = #cap_init;
                                    continue 'list;
                                });
                            } else {
                                let set_tf = inner_f_expr.as_ref().map(|e| quote! { follow = #e; });
                                let tlvar = format_ident!("ListCont_{target_nt}");
                                let tlf = self.takes_follow[target_nt as usize].then(|| quote! { , follow });
                                let tld = self.nesting.map(|_| quote! { , 0u32 });
                                return Ok(quote! {
                                    #began_init
                                    #deep_init
                                    #cf_init
                                    #shift
                                    conts.push(#cty::#lvar { acc: __acc, #lf_save #ld_save });
                                    #save_td
                                    conts.push(#cont_f);
                                    #set_tf
                                    todo = Todo::#tlvar(#cap_init #tlf #tld);
                                    continue 'enter;
                                });
                            }
                        }
                        let set_tf = item_f_arg.as_ref().map(|e| quote! { follow = #e; });
                        let ir_lit = Literal::u32_unsuffixed(item_r);
                        Ok(quote! {
                            conts.push(#cty::#lvar { acc: __acc, #lf_save #ld_save });
                            #save_td
                            #set_tf
                            todo = Todo::EnterRule(#ir_lit);
                            continue 'enter;
                        })
                    },
                )?
            };
            let wrapped_acc = self.batch_scc_val_wrap(scc, a, quote! { __acc });
            let empty_ret = if self.nesting.is_some() {
                quote! {
                    let __merged = cur_tail_deep.max(__list_deep);
                    cur_tail_deep = 0;
                    break 'enter (#wrapped_acc, __merged);
                }
            } else {
                quote! {
                    break 'enter #wrapped_acc;
                }
            };
            let list_err = self.batch_syntax_err_nt(a);
            let list_disp = self.emit_nt_dispatch(
                a,
                quote! { *la },
                &active_list_follow,
                quote! { return ::core::result::Result::Err(#list_err); },
                |r, _is_empty| {
                    if r == info.r_empty {
                        Ok(empty_ret.clone())
                    } else {
                        debug_assert_eq!(r, info.r_more);
                        Ok(quote! {
                            #(#prefix_code)*
                            #list_item_body
                        })
                    }
                },
            )?;
            list_todo_arms.push(quote! {
                Todo::#ltvar(mut __acc #lt_f_pat #lt_d_pat) => {
                    'list: loop {
                        #list_disp
                    }
                }
            });
        }

        // Emit direct entry NT dispatch.
        let mut enter_nt_arms = Vec::new();
        for &a in &self.scc_nts[&scc] {
            if list_only_inlined_nts.contains(&a) {
                continue;
            }
            let alit = Literal::u32_unsuffixed(a);
            if self.is_cyclic_list(a) {
                let lvar = format_ident!("ListCont_{a}");
                let lf = self.takes_follow[a as usize].then(|| quote! { , follow });
                let ld = self.nesting.map(|_| quote! { , 0u32 });
                enter_nt_arms.push(quote! { #alit => Todo::#lvar(::std::vec::Vec::new() #lf #ld), });
                continue;
            }
            let active_follow = if self.takes_follow[a as usize] {
                FollowExpr::Dyn(quote! { follow })
            } else if let Some(bits) = &self.const_follow[a as usize] {
                FollowExpr::Static(bits.clone())
            } else {
                FollowExpr::Static(vec![0u64; self.ir.mask_words])
            };
            let eerr = self.batch_syntax_err_nt(a);
            let disp = self.emit_nt_dispatch(
                a,
                quote! { *la },
                &active_follow,
                quote! { return ::core::result::Result::Err(#eerr); },
                |r, _is_empty| {
                    let rlit = Literal::u32_unsuffixed(r);
                    Ok(quote! { Todo::EnterRule(#rlit) })
                },
            )?;
            enter_nt_arms.push(quote! { #alit => #disp, });
        }

        let mut enter_rule_arms = Vec::new();
        for &a in &self.scc_nts[&scc] {
            if self.is_cyclic_list(a) || list_only_inlined_nts.contains(&a) {
                continue;
            }
            for &r in &self.model.rules_of[a as usize] {
                let rlit = Literal::u32_unsuffixed(r);
                let ops = self.rule_ops(r);
                let mut code = TokenStream2::new();
                if self.rule_needs_began[r as usize] {
                    let bv = format_ident!("began_0");
                    code.extend(self.batch_began_bind_for_rule(r, &bv));
                }
                if self.nesting.is_some() {
                    code.extend(quote! { let mut deep_0 = 0u32; });
                }
                let a_takes = self.takes_follow[a as usize];
                let cf_var = a_takes.then(|| format_ident!("__cf_0"));
                if a_takes {
                    code.extend(quote! { let __cf_0 = follow; });
                }
                let r_follow = if a_takes {
                    Some(FollowExpr::Dyn(quote! { __cf_0 }))
                } else {
                    self.const_follow[a as usize].clone().map(FollowExpr::Static)
                };
                let r_next = Self::max_slot_in_ops(&ops[1..], 0) + 1;
                code.extend(self.emit_batch_ops_inner(
                    &ops[1..],
                    vec![ActiveRule { rule: r, next_sym: 0, slot: 0 }],
                    r_follow.as_ref(),
                    cf_var.as_ref(),
                    a_takes,
                    BatchMode::Cyclic { scc, in_resume: false },
                    Some((&mut cyc_state, &[], r_next, 0, None, None)),
                )?);
                enter_rule_arms.push(quote! { #rlit => { #code } });
            }
        }

        // Emit worklist of chained continuations `C{cid}`.
        let mut ci = 0usize;
        while ci < cyc_state.extra_conts.len() {
            let cid = cyc_state.extra_conts[ci].id;
            let saved_slots = cyc_state.extra_conts[ci].saved_slots.clone();
            let saved_follows = cyc_state.extra_conts[ci].saved_follows.clone();
            let pending = cyc_state.extra_conts[ci].pending_resumes.clone();
            let next_slot = cyc_state.extra_conts[ci].next_slot;
            let list_sink = cyc_state.extra_conts[ci].list_sink.clone();
            ci += 1;

            let cvar = format_ident!("C{cid}");
            let mut fdefs: Vec<TokenStream2> = saved_slots.iter().map(|(n, t)| quote! { #n: #t, }).collect();
            let mut fnames: Vec<TokenStream2> = saved_slots
                .iter()
                .map(|(n, _)| {
                    let is_sink_mut = list_sink
                        .as_ref()
                        .is_some_and(|s| s.acc_var == *n || s.deep_var.as_ref() == Some(n));
                    if is_sink_mut || n.to_string().starts_with("deep_") {
                        quote! { mut #n, }
                    } else {
                        quote! { #n, }
                    }
                })
                .collect();
            for fv in &saved_follows {
                let fty = &self.follow_ty;
                let is_sink_fmut = list_sink.as_ref().is_some_and(|s| s.follow_var.as_ref() == Some(fv));
                fdefs.push(quote! { #fv: #fty, });
                if is_sink_fmut {
                    fnames.push(quote! { mut #fv, });
                } else {
                    fnames.push(quote! { #fv, });
                }
            }
            if self.nesting.is_some() {
                fdefs.push(quote! { saved_tail_deep: u32, });
                fnames.push(quote! { saved_tail_deep, });
            }
            cont_variants.push(quote! { #cvar { #(#fdefs)* }, });

            let child_nt = pending.last().expect("pending").child_nt;
            let cv = (!self.is_silent_nt(child_nt)).then(|| self.batch_scc_val_unwrap(scc, child_nt, quote! { __child_val }));
            let cd = self.nesting.map(|_| quote! { __child_deep });
            let restore_td = self.nesting.map(|_| quote! { cur_tail_deep = saved_tail_deep; });
            let body = self.emit_inline_resume_chain(
                pending,
                cv,
                cd,
                next_slot,
                0,
                true,
                list_sink.as_ref(),
                &mut cyc_state,
            )?;
            resume_arms.push(quote! {
                #cty::#cvar { #(#fnames)* } => {
                    #restore_td
                    #body
                }
            });
        }

        let (res_ty, destruct_res, init_td) = if self.nesting.is_some() {
            (
                quote! { (#vty, u32) },
                quote! { let (__child_val, __child_deep) = __res; },
                quote! { let mut cur_tail_deep = 0u32; },
            )
        } else {
            (
                quote! { #vty },
                quote! { let __child_val = __res; },
                TokenStream2::new(),
            )
        };
        let todo_def = quote! {
            enum Todo<'i, S: Semantics<'i>> {
                EnterRule(u32),
                #(#list_todo_variants)*
                #[allow(dead_code)]
                __Never(::core::convert::Infallible, ::core::marker::PhantomData<(&'i (), S)>),
            }
        };

        let batch_generics = self.batch_sig_generics_with_one(self.bi() == BatchInput::Cursor && scc == self.ir.nts[self.start as usize].scc);
        let batch_params = self.batch_sig_params();
        let _ = (scc, f_expr);
        Ok(quote! {
            #val_enum_def
            fn #sfn #batch_generics(
                #batch_params,
                entry_nt: u32
                #f_param
            ) -> #ret_ty {
                enum #cty<'i, S: Semantics<'i>> {
                    #(#cont_variants)*
                    __Never(::core::convert::Infallible, ::core::marker::PhantomData<(&'i (), S)>),
                }
                #todo_def
                let mut conts: ::std::vec::Vec<#cty<'i, S>> = ::std::vec::Vec::new();
                #init_td
                let mut todo: Todo<'i, S> = match entry_nt {
                    #(#enter_nt_arms)*
                    _ => ::core::unreachable!("cyclic entry nt"),
                };
                'scc: loop {
                    let mut __res: #res_ty = 'enter: loop {
                        match todo {
                            Todo::EnterRule(__er) => match __er {
                                #(#enter_rule_arms)*
                                _ => ::core::unreachable!("cyclic entry rule"),
                            },
                            #(#list_todo_arms)*
                            Todo::__Never(n, _) => match n {},
                        }
                    };
                    'resume: loop {
                        let ::core::option::Option::Some(__frame) = conts.pop() else {
                            return ::core::result::Result::Ok(__res);
                        };
                        #destruct_res
                        match __frame {
                            #(#resume_arms)*
                            #cty::__Never(n, _) => match n {},
                        }
                    }
                }
            }
        })
    }

    // -----------------------------------------------------------------------
    // Pull Session emitter (`Walk` + `Parser`)
    // -----------------------------------------------------------------------

    fn emit_session(&self, tokens: &syn::Path, ignored: &[Ident]) -> syn::Result<TokenStream2> {
        let rt = self.runtime;
        let helpers = self.emit_helpers();
        let span_of = self.span_of_fn();
        let start = self.start;
        let start_ty = self.nt_ret_ty(start);
        let grammar = self.model.origin[start as usize].0;
        let root_doc = format!("the start rule `{grammar}`'s value, `{start_ty}`.");
        let keep_chunk = (!ignored.is_empty()).then(|| quote! { __parso_keep_seen(&mut scan.chunk); });
        let need_td = self.nesting.is_some() && self.any_tail_jump;
        let has_sw = self.has_subwalks();
        let spans_expr = if has_sw {
            quote! { spans.of() }
        } else {
            quote! { __spans }
        };
        let hoist_spans = (!has_sw).then(|| quote! { let __spans = spans.of(); });

        // Helper tokens for inline lookahead register + shift + told callback.
        let la_init = quote! {
            const __NEED: u16 = 256;
            let mut __pos = *pos;
            let mut __idx = __pos - base;
            let __len = slice.len();
            let mut __la: u16 = if __idx < __len {
                slice[__idx] as u16
            } else if eof {
                #rt::source::TK_END as u16
            } else {
                __NEED
            };
        };
        let make_shift = |k_expr: TokenStream2| -> TokenStream2 {
            quote! {
                let __at = __pos;
                __pos += 1;
                __idx += 1;
                __la = if __idx < __len {
                    slice[__idx] as u16
                } else if eof {
                    #rt::source::TK_END as u16
                } else {
                    __NEED
                };
                if let ::core::option::Option::Some(__told) = *told {
                    __parso_call_told(__told, &mut *state, #k_expr, #spans_expr, __at);
                }
            }
        };

        // Build `SessVal` enum containing all non-silent NTs.
        let mut val_variants = Vec::new();
        for a in 0..self.model.n as u32 {
            if !self.is_silent_nt(a) && self.model.class[a as usize] != Class::Tier {
                let vn = format_ident!("V{a}");
                let ty = self.nt_ret_ty(a);
                val_variants.push(quote! { #vn(#ty), });
            }
        }
        let wrap_val = |nt: u32, expr: TokenStream2| -> TokenStream2 {
            if self.is_silent_nt(nt) {
                quote! { SessVal::Unit }
            } else {
                let vn = format_ident!("V{nt}");
                quote! { SessVal::#vn(#expr) }
            }
        };
        let unwrap_val = |nt: u32, expr: TokenStream2| -> TokenStream2 {
            if self.is_silent_nt(nt) {
                quote! { () }
            } else {
                let vn = format_ident!("V{nt}");
                quote! { match #expr { SessVal::#vn(v) => v, _ => ::core::unreachable!("sess val") } }
            }
        };

        // Determine which `Cyclic` SCCs can use the direct register-resident `scc_pull_{scc}` loop.
        let scc_fast_pull = self.compute_scc_fast_pull();
        let fast_pull_sccs: Vec<u32> = self
            .cyclic_sccs
            .iter()
            .copied()
            .filter(|scc| scc_fast_pull.get(scc).copied().unwrap_or(false))
            .collect();
        let mut scc_pull_types = Vec::new();
        let mut scc_pull_fns = Vec::new();
        let mut scc_pull_frame_variants = Vec::new();
        let mut scc_pull_frame_arms = Vec::new();
        let mut scc_cont_fields = Vec::new();
        let mut scc_cont_inits = Vec::new();
        let mut scc_cont_clears = Vec::new();
        let mut scc_cont_destr = Vec::new();
        let mut scc_cont_params = Vec::new();
        let mut scc_cont_args = Vec::new();
        let scc_any_follow: BTreeMap<u32, bool> = fast_pull_sccs
            .iter()
            .map(|&scc| {
                let af = self.scc_nts[&scc].iter().any(|&a| self.takes_follow[a as usize]);
                (scc, af)
            })
            .collect();
        for &scc in &fast_pull_sccs {
            let cf = format_ident!("scc_conts_{scc}");
            let cty = format_ident!("SccCont_{scc}");
            scc_cont_fields.push(quote! { #cf: ::std::vec::Vec<#cty<'i, S>>, });
            scc_cont_inits.push(quote! { #cf: ::std::vec::Vec::new(), });
            scc_cont_clears.push(quote! { self.#cf.clear(); });
            scc_cont_destr.push(quote! { #cf, });
            scc_cont_params.push(quote! { #cf: &mut ::std::vec::Vec<#cty<'i, S>>, });
            scc_cont_args.push(quote! { #cf, });
        }
        let scc_cont_fields_ts = quote! { #(#scc_cont_fields)* };
        let scc_cont_inits_ts = quote! { #(#scc_cont_inits)* };
        let scc_cont_clears_ts = quote! { #(#scc_cont_clears)* };
        let scc_cont_destr_ts = quote! { #(#scc_cont_destr)* };
        let scc_cont_params_ts = quote! { #(#scc_cont_params)* };
        let scc_cont_args_ts = quote! { #(#scc_cont_args)* };

        // Emit fast helpers for commit-free bounded `Acyclic` NTs
        // and single-iteration commit-free `TailLoop` NTs.
        let fast_helpers = self.emit_sess_fast_helpers(&spans_expr)?;

        let mut frame_variants = Vec::new();
        let mut frame_arms = Vec::new();
        let mut boxed_structs = Vec::new();
        let mut collect_enums = Vec::new();
        let mut sc_mk_fns = Vec::new();
        let mut sess_extra_conts: Vec<SessExtraCont> = Vec::new();
        let mut next_sc_id = 0u32;

        // Track which non-Cyclic `R{r}` / `TL{a}` / `CL{a}` variants are boxed.
        let mut boxed_rules: BTreeSet<u32> = BTreeSet::new();
        let mut boxed_tls: BTreeSet<u32> = BTreeSet::new();
        let mut boxed_cls: BTreeSet<u32> = BTreeSet::new();
        for r in 1..self.model.plan.rules() as u32 {
            let lhs = self.ir.rules[r as usize].lhs;
            if self.ir.nts[lhs as usize].scc_kind == SccKind::Acyclic {
                let rp = &self.ir.rules[r as usize];
                let ops = &self.ir.ops[rp.ops_start as usize..(rp.ops_start + rp.ops_len) as usize];
                let fields = self.sess_rule_fields(r, ops, false);
                if fields.len() > 2 {
                    boxed_rules.insert(r);
                }
            }
        }
        for a in 0..self.model.n as u32 {
            match self.ir.nts[a as usize].scc_kind {
                SccKind::TailLoop => {
                    let fields = self.sess_tail_loop_fields(a);
                    if fields.len() > 2 {
                        boxed_tls.insert(a);
                    }
                }
                SccKind::CollectLoop => {
                    boxed_cls.insert(a);
                }
                _ => {}
            }
        }

        let make_init_rule_frame = |r: u32, follow_init: Option<TokenStream2>| -> TokenStream2 {
            let lhs = self.ir.rules[r as usize].lhs;
            if self.ir.nts[lhs as usize].scc_kind == SccKind::Cyclic {
                let mk = format_ident!("__mk_r_{r}");
                let f_arg = follow_init.as_ref().map(|e| quote! { , #e });
                let f_arg_def = if f_arg.is_some() {
                    f_arg
                } else if self.takes_follow[lhs as usize] {
                    Some(quote! { , __nf })
                } else {
                    None
                };
                return quote! { SessFrame::#mk(__pos as u32 #f_arg_def) };
            }
            let rp = &self.ir.rules[r as usize];
            let ops = &self.ir.ops[rp.ops_start as usize..(rp.ops_start + rp.ops_len) as usize];
            let fields = self.sess_rule_fields(r, ops, false);
            let fvar = format_ident!("R{r}");
            let inits = fields.iter().map(|(n, _)| {
                let s = n.to_string();
                if s == "pc" {
                    quote! { pc: 0, }
                } else if s == "follow" {
                    if let Some(fi) = &follow_init {
                        quote! { follow: #fi, }
                    } else {
                        quote! { follow: __nf, }
                    }
                } else if s == "began_0" {
                    quote! { began_0: __pos as u32, }
                } else if s.starts_with("began_") || s.starts_with("deep_") || s == "leaf_began" {
                    quote! { #n: 0, }
                } else {
                    quote! { #n: ::core::option::Option::None, }
                }
            });
            if boxed_rules.contains(&r) {
                let bvar = format_ident!("SessBox_R{r}");
                quote! { SessFrame::#fvar(::std::boxed::Box::new(#bvar { #(#inits)* _pd: ::core::marker::PhantomData })) }
            } else {
                quote! { SessFrame::#fvar { #(#inits)* } }
            }
        };

        let make_init_rule_frame_with_follow = |r: u32, follow_init: Option<TokenStream2>| -> TokenStream2 {
            if let Some(fi) = follow_init {
                let inner = make_init_rule_frame(r, None);
                quote! { { let __nf = #fi; #inner } }
            } else {
                make_init_rule_frame(r, None)
            }
        };

        let make_push_nt = |nt: u32, follow_init: Option<TokenStream2>, on_pause: &TokenStream2, before_push: &TokenStream2| -> syn::Result<TokenStream2> {
            let active_f = if self.takes_follow[nt as usize] {
                FollowExpr::Dyn(quote! { __nf })
            } else if let Some(bits) = &self.const_follow[nt as usize] {
                FollowExpr::Static(bits.clone())
            } else {
                FollowExpr::Static(vec![0u64; self.ir.mask_words])
            };
            let bind_nf = follow_init.as_ref().map(|e| quote! { let __nf = #e; });
            let reset_td = need_td.then(|| quote! { *cur_tail_deep = 0; });
            match self.ir.nts[nt as usize].scc_kind {
                SccKind::TailLoop => {
                    let fvar = format_ident!("TL{nt}");
                    let fdefs = self.sess_tail_loop_fields(nt);
                    let inits = fdefs.iter().map(|(n, _)| {
                        let s = n.to_string();
                        if s == "state" {
                            quote! { state: 0, }
                        } else if s == "out" {
                            quote! { out: ::std::vec::Vec::new(), }
                        } else if s == "follow" {
                            quote! { follow: __nf, }
                        } else if s == "total_deep" || s == "leaf_began" {
                            quote! { #n: 0, }
                        } else {
                            quote! { #n: ::core::option::Option::None, }
                        }
                    });
                    let frame_expr = if boxed_tls.contains(&nt) {
                        let bvar = format_ident!("SessBox_TL{nt}");
                        quote! { SessFrame::#fvar(::std::boxed::Box::new(#bvar { #(#inits)* _pd: ::core::marker::PhantomData })) }
                    } else {
                        quote! { SessFrame::#fvar { #(#inits)* } }
                    };
                    Ok(quote! {
                        #bind_nf
                        #before_push
                        frames.push(#frame_expr);
                        #reset_td
                    })
                }
                SccKind::CollectLoop => {
                    let fvar = format_ident!("CL{nt}");
                    let bvar = format_ident!("SessBox_CL{nt}");
                    let fdefs = self.sess_collect_loop_fields(nt);
                    let inits = fdefs.iter().map(|(n, _)| {
                        let s = n.to_string();
                        if s == "state" {
                            quote! { state: 0, }
                        } else if s == "items" {
                            quote! { items: ::std::vec::Vec::new(), }
                        } else if s == "follow" {
                            quote! { follow: __nf, }
                        } else if s == "acc_deep" || s == "cur_deep" || s == "leaf_began" || s == "began" {
                            quote! { #n: 0, }
                        } else {
                            quote! { #n: ::core::option::Option::None, }
                        }
                    });
                    Ok(quote! {
                        #bind_nf
                        #before_push
                        frames.push(SessFrame::#fvar(::std::boxed::Box::new(#bvar { #(#inits)* _pd: ::core::marker::PhantomData })));
                        #reset_td
                    })
                }
                SccKind::Acyclic | SccKind::Cyclic => {
                    let is_cyc = self.ir.nts[nt as usize].scc_kind == SccKind::Cyclic;
                    let scc = self.ir.nts[nt as usize].scc;
                    let disp = self.emit_nt_dispatch(
                        nt,
                        quote! { __k },
                        &active_f,
                        quote! { *pos = __pos; #on_pause return Outcome::Refused; },
                        |r, _is_empty| {
                            let init = make_init_rule_frame(r, None);
                            let td_reset = (is_cyc && need_td).then(|| quote! { *cur_tail_deep = 0; });
                            Ok(quote! {
                                #before_push
                                frames.push(#init);
                                #td_reset
                            })
                        },
                    )?;
                    if is_cyc && scc_fast_pull.get(&scc).copied().unwrap_or(false) {
                        let scc_var = format_ident!("Scc_{scc}");
                        let todo_ty = format_ident!("SccTodo_{scc}");
                        let nt_lit = Literal::u32_unsuffixed(nt);
                        let af = scc_any_follow[&scc];
                        let f_field = af.then(|| {
                            if self.takes_follow[nt as usize] {
                                quote! { follow: __nf, }
                            } else if let Some(bits) = &self.const_follow[nt as usize] {
                                let lit = self.bits_literal(bits);
                                quote! { follow: #lit, }
                            } else {
                                quote! { follow: ::core::default::Default::default(), }
                            }
                        });
                        let d_field = self.nesting.map(|_| quote! { cur_tail_deep: 0, });
                        let td_reset = need_td.then(|| quote! { *cur_tail_deep = 0; });
                        Ok(quote! {
                            if __la == __NEED { *pos = __pos; #on_pause return Outcome::NeedInput; }
                            #bind_nf
                            if eof && told.is_none() {
                                #before_push
                                frames.push(SessFrame::#scc_var {
                                    entry_nt: #nt_lit,
                                    todo: #todo_ty::EnterNt(#nt_lit),
                                    #f_field
                                    #d_field
                                });
                                #td_reset
                            } else {
                                let __k = __la as u8;
                                #disp
                            }
                        })
                    } else {
                        Ok(quote! {
                            if __la == __NEED { *pos = __pos; #on_pause return Outcome::NeedInput; }
                            let __k = __la as u8;
                            #bind_nf
                            #disp
                        })
                    }
                }
                SccKind::LrSubwalk => {
                    let sw = self.ir.nts[nt as usize].subwalk.expect("LrSubwalk entry has subwalk");
                    let fvar = format_ident!("SW{sw}");
                    let f_field = self.takes_follow[nt as usize].then(|| quote! { follow: __nf, });
                    Ok(quote! {
                        #bind_nf
                        #before_push
                        frames.push(SessFrame::#fvar { started: false, landing: &[], #f_field });
                        #reset_td
                    })
                }
            }
        };

        let push_code_for_call = |nt: u32,
                                  follow: FollowRef,
                                  cf_expr: Option<&FollowExpr>,
                                  pc_var: &Ident,
                                  local_pc: &Ident,
                                  cur_pc: u16,
                                  recv_pc: u16,
                                  next_pc: u16,
                                  store_var: Option<&Ident>,
                                  deep_var: Option<&Ident>,
                                  save_td: &TokenStream2,
                                  make_push: &dyn Fn(u32, Option<TokenStream2>, &TokenStream2, &TokenStream2) -> syn::Result<TokenStream2>|
         -> syn::Result<Option<TokenStream2>> {
            // Fast path 1: 1-token eager Acyclic NT (e.g. XML `value`).
            if self.is_single_token_eager_acyclic(nt) {
                let active_f = self
                    .const_follow[nt as usize]
                    .clone()
                    .map(FollowExpr::Static)
                    .unwrap_or_else(|| FollowExpr::Static(vec![0u64; self.ir.mask_words]));
                let shift = make_shift(quote! { __k });
                let disp = self.emit_nt_dispatch(
                    nt,
                    quote! { __k },
                    &active_f,
                    quote! { *pos = __pos; *#pc_var = #cur_pc; return Outcome::Refused; },
                    |r, _is_empty| {
                        let payload = self.model.carries(&self.syms_of[r as usize][0]);
                        let get_txt = payload.then(|| {
                            quote! {
                                let __st_txt: &'i Text = __parso_text_at(input, #spans_expr, __at);
                            }
                        });
                        let taken = if payload { vec![quote! { __st_txt }] } else { Vec::new() };
                        let span_stmt = self.rule_needs_began[r as usize].then(|| {
                            quote! { let span = __parso_walk_span_of(#spans_expr, __at as u32, __at as u32 + 1); }
                        });
                        let call = self.emit_value(r, &taken)?;
                        let (nest_stmt, deep_expr) = self.sess_nesting_check_at(r, quote! { 0u32 }, quote! { __at + 1 }, &spans_expr);
                        let assign = if let Some(sv) = store_var {
                            quote! {
                                *#sv = ::core::option::Option::Some(match #call {
                                    ::core::result::Result::Ok(v) => v,
                                    ::core::result::Result::Err(e) => {
                                        *first = ::core::option::Option::Some(Error::Semantic(e));
                                        *pos = __pos;
                                        *#pc_var = #cur_pc;
                                        return Outcome::Finding;
                                    }
                                });
                            }
                        } else {
                            quote! {
                                if let ::core::result::Result::Err(e) = #call {
                                    *first = ::core::option::Option::Some(Error::Semantic(e));
                                    *pos = __pos;
                                    *#pc_var = #cur_pc;
                                    return Outcome::Finding;
                                }
                            }
                        };
                        let merge = deep_var.map(|dv| quote! { *#dv = (*#dv).max(#deep_expr); });
                        let cc = self.rule_is_commit[r as usize].then(|| {
                            quote! {
                                committed.push(__pos as u32);
                                __budget -= 1;
                                if __budget == 0 {
                                    *pos = __pos;
                                    *#pc_var = #next_pc;
                                    *pending = true;
                                    return Outcome::Output;
                                }
                            }
                        });
                        Ok(quote! {
                            #shift
                            #get_txt
                            #span_stmt
                            #assign
                            #nest_stmt
                            #merge
                            #local_pc = #next_pc;
                            #cc
                        })
                    },
                )?;
                return Ok(Some(quote! {
                    if #local_pc == #cur_pc {
                        if __la == __NEED { *pos = __pos; *#pc_var = #cur_pc; return Outcome::NeedInput; }
                        let __k = __la as u8;
                        #disp
                    }
                }));
            }
            // Fast path 2: bounded commit-free `Acyclic` NT (e.g. XML `attr`).
            if let Some(max_c) = self.nt_max_tokens[nt as usize] {
                let f_init = self.follow_arg_for_callee(nt, follow, cf_expr);
                let f_pass = f_init.as_ref().map(|e| quote! { , #e });
                let ffn = format_ident!("__parso_fast_nt_{nt}");
                let on_pause = quote! { *pos = __pos; *#pc_var = #cur_pc; };
                let before_push = quote! { *#pc_var = #recv_pc; #save_td };
                let push_code = make_push(nt, f_init.clone(), &on_pause, &before_push)?;
                let store_fast = match (store_var, self.nesting.is_some()) {
                    (Some(sv), true) => {
                        let dv = deep_var.expect("dv");
                        quote! {
                            *#sv = ::core::option::Option::Some(__fv.0);
                            *#dv = (*#dv).max(__fv.1);
                        }
                    }
                    (Some(sv), false) => quote! { *#sv = ::core::option::Option::Some(__fv); },
                    (None, true) => {
                        let dv = deep_var.expect("dv");
                        quote! { *#dv = (*#dv).max(__fv.1); }
                    }
                    (None, false) => TokenStream2::new(),
                };
                return Ok(Some(quote! {
                    if #local_pc == #cur_pc {
                        if eof || __len - __idx > #max_c {
                            match Self::#ffn(input, #spans_expr, slice, eof, &mut __pos, &mut __idx, &mut __la, state, first, told #f_pass) {
                                ::core::result::Result::Ok(__fv) => {
                                    #store_fast
                                    #local_pc = #next_pc;
                                }
                                ::core::result::Result::Err(__is_find) => {
                                    *pos = __pos;
                                    *#pc_var = #cur_pc;
                                    return if __is_find { Outcome::Finding } else { Outcome::Refused };
                                }
                            }
                        } else {
                            #push_code
                            continue 'walk;
                        }
                    }
                }));
            }
            // Fast path 3: bounded commit-free `TailLoop` NT (e.g. XML `attrs`, `misc`).
            if let Some(max_c) = self.loop_iter_max_tokens[nt as usize] {
                let is_list = !self.is_silent_nt(nt);
                let f_init = self.follow_arg_for_callee(nt, follow, cf_expr);
                let f_var_init = self.takes_follow[nt as usize].then(|| {
                    let e = f_init.as_ref().expect("follow init");
                    quote! { let mut __tlf = #e; }
                });
                let f_pass = self.takes_follow[nt as usize].then(|| quote! { , &mut __tlf });
                let out_init = is_list.then(|| quote! { let mut __tlo = ::std::vec::Vec::new(); });
                let out_pass = is_list.then(|| quote! { , &mut __tlo });
                let td_init = self.nesting.map(|_| quote! { let mut __tld = 0u32; });
                let td_pass = self.nesting.map(|_| quote! { , &mut __tld });
                let ffn = format_ident!("__parso_fast_tl_{nt}");
                let store_fast = store_var.map(|sv| {
                    if is_list {
                        quote! { *#sv = ::core::option::Option::Some(__tlo); }
                    } else {
                        quote! { *#sv = ::core::option::Option::Some(()); }
                    }
                });
                let merge_fast = deep_var.map(|dv| quote! { *#dv = (*#dv).max(__tld); });
                let fvar = format_ident!("TL{nt}");
                let fdefs = self.sess_tail_loop_fields(nt);
                let partial_inits = fdefs.iter().map(|(n, _)| {
                    let s = n.to_string();
                    if s == "state" {
                        quote! { state: 0, }
                    } else if s == "out" {
                        quote! { out: __tlo, }
                    } else if s == "follow" {
                        quote! { follow: __tlf, }
                    } else if s == "total_deep" {
                        quote! { total_deep: __tld, }
                    } else if s == "leaf_began" {
                        quote! { leaf_began: 0, }
                    } else {
                        quote! { #n: ::core::option::Option::None, }
                    }
                });
                let partial_frame = if boxed_tls.contains(&nt) {
                    let bvar = format_ident!("SessBox_TL{nt}");
                    quote! { SessFrame::#fvar(::std::boxed::Box::new(#bvar { #(#partial_inits)* _pd: ::core::marker::PhantomData })) }
                } else {
                    quote! { SessFrame::#fvar { #(#partial_inits)* } }
                };
                let reset_td = need_td.then(|| quote! { *cur_tail_deep = 0; });
                let _ = max_c;
                return Ok(Some(quote! {
                    if #local_pc == #cur_pc {
                        #out_init
                        #f_var_init
                        #td_init
                        match Self::#ffn(input, #spans_expr, slice, eof, &mut __pos, &mut __idx, &mut __la, state, first, told #out_pass #td_pass #f_pass) {
                            ::core::result::Result::Ok(true) => {
                                #store_fast
                                #merge_fast
                                #local_pc = #next_pc;
                            }
                            ::core::result::Result::Ok(false) => {
                                *#pc_var = #recv_pc;
                                #save_td
                                frames.push(#partial_frame);
                                #reset_td
                                continue 'walk;
                            }
                            ::core::result::Result::Err(__is_find) => {
                                *pos = __pos;
                                *#pc_var = #cur_pc;
                                return if __is_find { Outcome::Finding } else { Outcome::Refused };
                            }
                        }
                    }
                }));
            }
            // Fast path 4: nullable `TailLoop`/`CollectLoop` empty hit (e.g. XML `more`).
            if matches!(self.ir.nts[nt as usize].scc_kind, SccKind::TailLoop | SccKind::CollectLoop)
                && let Some(er) = self.ir.nts[nt as usize].empty_rule
                && !self.rule_is_commit[er as usize]
            {
                let fe = self.follow_expr(follow, cf_expr);
                let check = self.follow_has_check(quote! { __k }, &fe);
                let f_init = self.follow_arg_for_callee(nt, follow, cf_expr);
                let on_pause = quote! { *pos = __pos; *#pc_var = #cur_pc; };
                let before_push = quote! { *#pc_var = #recv_pc; #save_td };
                let push_code = make_push(nt, f_init, &on_pause, &before_push)?;
                let span_stmt = self.rule_needs_began[er as usize].then(|| {
                    quote! { let span = __parso_walk_span_of(#spans_expr, __pos as u32, __pos as u32); }
                });
                let call = self.emit_value(er, &[])?;
                let (nest_stmt, deep_expr) = self.sess_nesting_check_at(er, quote! { 0u32 }, quote! { __pos }, &spans_expr);
                let assign = if let Some(sv) = store_var {
                    quote! {
                        *#sv = ::core::option::Option::Some(match #call {
                            ::core::result::Result::Ok(v) => v,
                            ::core::result::Result::Err(e) => {
                                *first = ::core::option::Option::Some(Error::Semantic(e));
                                *pos = __pos;
                                *#pc_var = #cur_pc;
                                return Outcome::Finding;
                            }
                        });
                    }
                } else {
                    quote! {
                        if let ::core::result::Result::Err(e) = #call {
                            *first = ::core::option::Option::Some(Error::Semantic(e));
                            *pos = __pos;
                            *#pc_var = #cur_pc;
                            return Outcome::Finding;
                        }
                    }
                };
                let merge = deep_var.map(|dv| quote! { *#dv = (*#dv).max(#deep_expr); });
                return Ok(Some(quote! {
                    if #local_pc == #cur_pc {
                        if __la == __NEED { *pos = __pos; *#pc_var = #cur_pc; return Outcome::NeedInput; }
                        let __k = __la as u8;
                        if #check {
                            #span_stmt
                            #assign
                            #nest_stmt
                            #merge
                            #local_pc = #next_pc;
                        } else {
                            #push_code
                            continue 'walk;
                        }
                    }
                }));
            }
            Ok(None)
        };

        // 1. Emit `R{r}` for every Acyclic and Cyclic rule (with chaining for Cyclic!).
        for r in 1..self.model.plan.rules() as u32 {
            let lhs = self.ir.rules[r as usize].lhs;
            let sk = self.ir.nts[lhs as usize].scc_kind;
            if !matches!(sk, SccKind::Acyclic | SccKind::Cyclic) {
                continue;
            }
            let rp = &self.ir.rules[r as usize];
            let ops = &self.ir.ops[rp.ops_start as usize..(rp.ops_start + rp.ops_len) as usize];
            let is_cyc = sk == SccKind::Cyclic;
            let mut used_fields: BTreeMap<String, TokenStream2> = BTreeMap::new();
            used_fields.insert("pc".into(), quote! { u16 });
            let a_takes = self.takes_follow[lhs as usize];
            if a_takes {
                used_fields.insert("follow".into(), self.follow_ty.clone());
            }
            if self.rule_needs_began[r as usize] {
                used_fields.insert(Self::began_var(0).to_string(), quote! { u32 });
            }
            if self.nesting.is_some() {
                used_fields.insert(Self::deep_var(0).to_string(), quote! { u32 });
            }
            let cf_var = a_takes.then(|| format_ident!("follow"));
            let r_follow = if a_takes {
                Some(FollowExpr::Dyn(quote! { (*follow) }))
            } else {
                self.const_follow[lhs as usize].clone().map(FollowExpr::Static)
            };
            let mut pc_counter = 0u16;
            let r_next = Self::max_slot_in_ops(&ops[1..], 0) + 1;
            let fvar = format_ident!("R{r}");
            let cur_is_boxed = !is_cyc && boxed_rules.contains(&r);
            let mut sc_state = SessChainState {
                extra_conts: &mut sess_extra_conts,
                next_sc_id: &mut next_sc_id,
                spans_expr: &spans_expr,
                need_td,
                cur_fvar: &fvar,
                cur_is_boxed,
            };
            let arms = self.emit_sess_ops_inner(
                &ops[1..],
                vec![ActiveRule { rule: r, next_sym: 0, slot: 0 }],
                &mut pc_counter,
                &mut used_fields,
                r_follow.as_ref(),
                cf_var.as_ref(),
                a_takes,
                is_cyc,
                &[],
                r_next,
                0,
                &mut sc_state,
                &make_push_nt,
                &push_code_for_call,
                &wrap_val,
                &unwrap_val,
            )?;
            // Ensure unchained `sess_rule_fields` for Acyclic rules match `used_fields`
            // (for `make_init_rule_frame` compatibility, include all `sess_rule_fields` keys).
            if !is_cyc {
                for (n, t) in self.sess_rule_fields(r, ops, false) {
                    used_fields.entry(n.to_string()).or_insert(t);
                }
            }
            let fdefs: Vec<_> = used_fields.iter().map(|(n, t)| { let id = format_ident!("{n}"); quote! { #id: #t, } }).collect();
            let fnames: Vec<_> = used_fields.keys().map(|n| { let id = format_ident!("{n}"); quote! { #id, } }).collect();
            if is_cyc {
                frame_variants.push(quote! { #fvar { #(#fdefs)* }, });
                frame_arms.push(quote! {
                    SessFrame::#fvar { #(#fnames)* } => { let mut __p = *pc; #arms },
                });
                let mk_name = format_ident!("__mk_r_{r}");
                let f_param = a_takes.then(|| { let fty = &self.follow_ty; quote! { , follow: #fty } });
                let inits: Vec<_> = used_fields.keys().map(|ns| {
                    let id = format_ident!("{ns}");
                    if ns == "pc" {
                        quote! { pc: 0, }
                    } else if ns == "follow" {
                        quote! { follow, }
                    } else if ns == "began_0" {
                        quote! { began_0: __began, }
                    } else if ns.starts_with("began_") || ns.starts_with("deep_") || ns == "leaf_began" {
                        quote! { #id: 0, }
                    } else {
                        quote! { #id: ::core::option::Option::None, }
                    }
                }).collect();
                sc_mk_fns.push(quote! {
                    #[inline]
                    fn #mk_name(__began: u32 #f_param) -> Self {
                        SessFrame::#fvar { #(#inits)* }
                    }
                });
            } else if boxed_rules.contains(&r) {
                let bvar = format_ident!("SessBox_R{r}");
                boxed_structs.push(quote! {
                    #[allow(dead_code, non_snake_case, non_camel_case_types)]
                    struct #bvar<'i, S: Semantics<'i>> { #(#fdefs)* _pd: ::core::marker::PhantomData<(&'i (), S)>, }
                });
                frame_variants.push(quote! { #fvar(::std::boxed::Box<#bvar<'i, S>>), });
                frame_arms.push(quote! {
                    SessFrame::#fvar(__b) => { let #bvar { #(#fnames)* _pd: _ } = &mut **__b; let mut __p = *pc; #arms },
                });
            } else {
                frame_variants.push(quote! { #fvar { #(#fdefs)* }, });
                frame_arms.push(quote! {
                    SessFrame::#fvar { #(#fnames)* } => { let mut __p = *pc; #arms },
                });
            }
        }

        // Wait: Cyclic `R{r}` frames may have extra chained fields not in unchained `sess_rule_fields(r, ops)`.
        // Store a per-Cyclic-rule constructor helper `SessFrame::__mk_r_{r}`? Actually even simpler:
        // we rebuild `make_init_rule_frame` info for Cyclic rules right here using a second map!
        // Let's keep `frame_variants` exact by generating `mk_r_fns`? No — we don't even have
        // Cyclic `R{r}` pushed in `make_push_nt` with wrong fields if we collect them first!
        // Let's instead emit a `SessFrame::__mk_r_{r}(__pos[, __nf])` helper for every Cyclic rule
        // (and `make_push_nt` / `PushFrame` / `TailJump` calls `SessFrame::__mk_r_{r}`).
        let _ = sc_mk_fns;

        // 2. Emit `F{f}` for every `FramePlan` (reused when unchained at slot 0).
        let mut f_all_fields: BTreeMap<u32, BTreeMap<String, TokenStream2>> = BTreeMap::new();
        for fid in 0..self.ir.frames.len() as u32 {
            let fp = &self.ir.frames[fid as usize];
            let fslots = self.ir.frame_slots(fid);
            let last_fs = *fslots.last().expect("frame slot");
            let child_nt = match self.syms_of[last_fs.rule as usize][last_fs.dot as usize] {
                PlanSym::Nt(b) => b,
                _ => unreachable!("frame suspends on NT"),
            };
            let r_ops = self.frame_resume_ops(fid);
            let mut used_fields: BTreeMap<String, TokenStream2> = BTreeMap::new();
            for (n, t) in self.sess_frame_fields(fid, r_ops, need_td) {
                used_fields.insert(n.to_string(), t);
            }

            let mut active: Vec<ActiveRule> = fslots
                .iter()
                .map(|fs| ActiveRule {
                    rule: fs.rule,
                    next_sym: fs.dot as usize,
                    slot: fs.slot,
                })
                .collect();
            let top = active.last_mut().expect("innermost");
            let cvar = Self::slot_var(top.slot, top.next_sym);
            top.next_sym += 1;

            let f_takes = self.frame_takes_follow[fid as usize];
            let cf_var = f_takes.then(|| format_ident!("follow"));
            let r_follow = if f_takes {
                Some(FollowExpr::Dyn(quote! { (*follow) }))
            } else {
                self.frame_const_follow[fid as usize].clone().map(FollowExpr::Static)
            };
            let mut pc_counter = 1u16;
            let r_next = Self::max_slot_in_ops(r_ops, fslots.len() as u16) + 1;
            let fvar = format_ident!("F{fid}");
            let mut sc_state = SessChainState {
                extra_conts: &mut sess_extra_conts,
                next_sc_id: &mut next_sc_id,
                spans_expr: &spans_expr,
                need_td,
                cur_fvar: &fvar,
                cur_is_boxed: false,
            };
            let r_arms = self.emit_sess_ops_inner(
                r_ops,
                active,
                &mut pc_counter,
                &mut used_fields,
                r_follow.as_ref(),
                cf_var.as_ref(),
                f_takes,
                true,
                &[],
                r_next,
                0,
                &mut sc_state,
                &make_push_nt,
                &push_code_for_call,
                &wrap_val,
                &unwrap_val,
            )?;

            let recv_arm = if self.needs_pending_ret(child_nt) {
                let store_c = (!self.is_silent_nt(child_nt)).then(|| {
                    let uw = unwrap_val(child_nt, quote! { __rv });
                    quote! { *#cvar = ::core::option::Option::Some(#uw); }
                });
                let merge_cd = self.nesting.map(|_| {
                    let pdv = Self::deep_var(fp.child_parent_slot);
                    quote! { *#pdv = (*#pdv).max(__rd); }
                });
                let restore_td = need_td.then(|| quote! { *cur_tail_deep = *saved_tail_deep; });
                quote! {
                    if __p == 0 {
                        let (__rv, __rd) = pending_ret.take().expect("cyclic child ret");
                        #restore_td
                        #store_c
                        #merge_cd
                        __p = 1;
                    }
                }
            } else {
                quote! {
                    if __p == 0 {
                        __p = 1;
                    }
                }
            };

            let fdefs: Vec<_> = used_fields.iter().map(|(n, t)| { let id = format_ident!("{n}"); quote! { #id: #t, } }).collect();
            let fnames: Vec<_> = used_fields.keys().map(|n| { let id = format_ident!("{n}"); quote! { #id, } }).collect();
            frame_variants.push(quote! { #fvar { #(#fdefs)* }, });
            frame_arms.push(quote! {
                SessFrame::#fvar { #(#fnames)* } => {
                    let mut __p = *pc;
                    #recv_arm
                    #r_arms
                },
            });
            f_all_fields.insert(fid, used_fields);
        }

        // 2b. Emit `SC{cid}` worklist for chained continuations.
        let mut sc_i = 0usize;
        while sc_i < sess_extra_conts.len() {
            let cid = sess_extra_conts[sc_i].id;
            let saved_slots = sess_extra_conts[sc_i].saved_slots.clone();
            let saved_follows = sess_extra_conts[sc_i].saved_follows.clone();
            let pending = sess_extra_conts[sc_i].pending_resumes.clone();
            let next_slot = sess_extra_conts[sc_i].next_slot;
            sc_i += 1;

            let mut used_fields: BTreeMap<String, TokenStream2> = BTreeMap::new();
            used_fields.insert("pc".into(), quote! { u16 });
            for (n, t) in &saved_slots {
                used_fields.insert(n.to_string(), t.clone());
            }
            for fv in &saved_follows {
                used_fields.insert(fv.to_string(), self.follow_ty.clone());
            }
            if need_td {
                used_fields.insert("saved_tail_deep".into(), quote! { u32 });
            }

            let last_pr = pending.last().expect("non-empty pending");
            let child_nt = last_pr.child_nt;
            let last_ar = last_pr.active.last().expect("innermost");
            let cvar = Self::slot_var(last_ar.slot, last_ar.next_sym);
            let mut cvar_ty = None;
            if !self.is_silent_nt(child_nt) {
                let ty = self.nt_ret_ty(child_nt);
                used_fields.insert(cvar.to_string(), quote! { ::core::option::Option<#ty> });
                cvar_ty = Some(ty);
            }
            let _ = &cvar_ty;
            let recv_arm = if self.needs_pending_ret(child_nt) {
                let store_c = (!self.is_silent_nt(child_nt)).then(|| {
                    let uw = unwrap_val(child_nt, quote! { __rv });
                    quote! { *#cvar = ::core::option::Option::Some(#uw); }
                });
                let merge_cd = self.nesting.map(|_| {
                    let pdv = Self::deep_var(last_pr.child_parent_slot);
                    used_fields.entry(pdv.to_string()).or_insert_with(|| quote! { u32 });
                    quote! { *#pdv = (*#pdv).max(__rd); }
                });
                let restore_td = need_td.then(|| quote! { *cur_tail_deep = *saved_tail_deep; });
                quote! {
                    if __p == 0 {
                        let (__rv, __rd) = pending_ret.take().expect("cyclic child ret");
                        #restore_td
                        #store_c
                        #merge_cd
                        __p = 1;
                    }
                }
            } else {
                quote! {
                    if __p == 0 {
                        __p = 1;
                    }
                }
            };

            let mut pc_counter = 1u16;
            let fvar = format_ident!("SC{cid}");
            let mut sc_state = SessChainState {
                extra_conts: &mut sess_extra_conts,
                next_sc_id: &mut next_sc_id,
                spans_expr: &spans_expr,
                need_td,
                cur_fvar: &fvar,
                cur_is_boxed: false,
            };
            let body = self.emit_sess_inline_resume_chain(
                pending,
                false,
                &mut pc_counter,
                &mut used_fields,
                next_slot,
                0,
                &mut sc_state,
                &make_push_nt,
                &push_code_for_call,
                &wrap_val,
                &unwrap_val,
            )?;

            let fdefs: Vec<_> = used_fields.iter().map(|(n, t)| { let id = format_ident!("{n}"); quote! { #id: #t, } }).collect();
            let fnames: Vec<_> = used_fields.keys().map(|n| { let id = format_ident!("{n}"); quote! { #id, } }).collect();
            frame_variants.push(quote! { #fvar { #(#fdefs)* }, });
            frame_arms.push(quote! {
                SessFrame::#fvar { #(#fnames)* } => {
                    let mut __p = *pc;
                    #recv_arm
                    #body
                },
            });

            // Build `SessFrame::__mk_sc_{cid}(init_pc, saved_args...)` constructor.
            let mk_name = format_ident!("__mk_sc_{cid}");
            let mut saved_keys = BTreeSet::new();
            let mut params = vec![quote! { pc: u16 }];
            for (n, t) in &saved_slots {
                saved_keys.insert(n.to_string());
                params.push(quote! { #n: #t });
            }
            for fv in &saved_follows {
                saved_keys.insert(fv.to_string());
                let fty = &self.follow_ty;
                params.push(quote! { #fv: #fty });
            }
            if need_td {
                saved_keys.insert("saved_tail_deep".into());
                params.push(quote! { saved_tail_deep: u32 });
            }
            let inits: Vec<_> = used_fields.keys().map(|ns| {
                let id = format_ident!("{ns}");
                if ns == "pc" || saved_keys.contains(ns) {
                    quote! { #id, }
                } else if ns.starts_with("began_") || ns.starts_with("deep_") || ns == "leaf_began" {
                    quote! { #id: 0, }
                } else {
                    quote! { #id: ::core::option::Option::None, }
                }
            }).collect();
            sc_mk_fns.push(quote! {
                #[inline]
                fn #mk_name(#(#params),*) -> Self {
                    SessFrame::#fvar { #(#inits)* }
                }
            });
        }

        // Emit `SessFrame::__mk_f_{fid}(...)` constructors so unchained pushes always
        // initialize every chained field inside `F{fid}`!
        for (fid, fields) in &f_all_fields {
            let fslots = self.ir.frame_slots(*fid);
            let mk_name = format_ident!("__mk_f_{fid}");
            let fvar = format_ident!("F{fid}");
            let mut saved_keys = BTreeSet::new();
            let mut params = vec![quote! { pc: u16 }];
            for fs in fslots.iter() {
                if self.rule_needs_began[fs.rule as usize] {
                    let bv = Self::began_var(fs.slot);
                    if saved_keys.insert(bv.to_string()) {
                        params.push(quote! { #bv: u32 });
                    }
                }
                if self.nesting.is_some() {
                    let dv = Self::deep_var(fs.slot);
                    if saved_keys.insert(dv.to_string()) {
                        params.push(quote! { #dv: u32 });
                    }
                }
                let syms = &self.syms_of[fs.rule as usize];
                for (d, ty, _) in &self.carriers_of[fs.rule as usize] {
                    if *d < fs.dot as usize && !self.model.is_silent(&syms[*d]) {
                        let sv = Self::slot_var(fs.slot, *d);
                        if saved_keys.insert(sv.to_string()) {
                            params.push(quote! { #sv: ::core::option::Option<#ty> });
                        }
                    }
                }
            }
            if self.frame_takes_follow[*fid as usize] {
                saved_keys.insert("follow".into());
                let fty = &self.follow_ty;
                params.push(quote! { follow: #fty });
            }
            if need_td {
                saved_keys.insert("saved_tail_deep".into());
                params.push(quote! { saved_tail_deep: u32 });
            }
            let inits: Vec<_> = fields.keys().map(|ns| {
                let id = format_ident!("{ns}");
                if ns == "pc" || saved_keys.contains(ns) {
                    quote! { #id, }
                } else if ns.starts_with("began_") || ns.starts_with("deep_") || ns == "leaf_began" {
                    quote! { #id: 0, }
                } else {
                    quote! { #id: ::core::option::Option::None, }
                }
            }).collect();
            sc_mk_fns.push(quote! {
                #[inline]
                fn #mk_name(#(#params),*) -> Self {
                    SessFrame::#fvar { #(#inits)* }
                }
            });
        }

        // Wait: Cyclic `R{r}` frames also got chained fields inside `emit_sess_ops_inner`!
        // Emit `SessFrame::__mk_r_{r}`? We already pushed `make_init_rule_frame` in `make_push_nt`
        // AND `emit_sess_ops_inner` — let's check: we haven't added `used_fields` of `R{r}` to
        // `frame_variants` with `make_init_rule_frame` knowing about extra fields!
        // We MUST emit `__mk_r_{r}` for every Cyclic rule and call it from `make_push_nt` and `emit_sess_ops_inner`.
        // Wait: `frame_variants` already has `R{r}` in order, so we can just scan `frame_variants`? Better:
        // collect `cyc_r_all_fields` directly in step 1 — let's add that cleanly in a follow-up edit right after this one.

        // 3. Emit `TL{a}` for every `TailLoop` NT.
        for a in 0..self.model.n as u32 {
            if self.ir.nts[a as usize].scc_kind != SccKind::TailLoop {
                continue;
            }
            let (fdef, arm, bstruct) = self.emit_sess_tail_loop(
                a,
                boxed_tls.contains(&a),
                &spans_expr,
                &make_shift,
                &make_push_nt,
                &push_code_for_call,
                &wrap_val,
                &unwrap_val,
                need_td,
            )?;
            if let Some(bs) = bstruct {
                boxed_structs.push(bs);
            }
            frame_variants.push(fdef);
            frame_arms.push(arm);
        }

        // 4. Emit `CL{a}` for every `CollectLoop` NT (always boxed).
        for a in 0..self.model.n as u32 {
            if self.ir.nts[a as usize].scc_kind != SccKind::CollectLoop {
                continue;
            }
            let (cenum, fdef, arm, bstruct) = self.emit_sess_collect_loop(
                a,
                boxed_cls.contains(&a),
                &spans_expr,
                &make_shift,
                &make_push_nt,
                &push_code_for_call,
                &wrap_val,
                &unwrap_val,
                need_td,
            )?;
            collect_enums.push(cenum);
            if let Some(bs) = bstruct {
                boxed_structs.push(bs);
            }
            frame_variants.push(fdef);
            frame_arms.push(arm);
        }

        // 5. Emit `SW{sw}` for every embedded LR(1) subwalk.
        for sw in 0..self.ir.subwalks.len() as u32 {
            let meta = self.ir.subwalk_metas[sw as usize];
            let entry_nt = meta.entry_nt;
            let canon_entry = self.model.canon[entry_nt as usize];
            let entry_stack = super::stack(canon_entry);
            let sw_static = format_ident!("__PARSO_SUBWALK_{sw}");
            let fvar = format_ident!("SW{sw}");
            let takes_f = self.takes_follow[entry_nt as usize];
            let fdef_follow = takes_f.then(|| {
                let fty = &self.follow_ty;
                quote! { follow: #fty, }
            });
            let fpat_follow = takes_f.then(|| quote! { follow, });
            let active_follow = if takes_f {
                FollowExpr::Dyn(quote! { (*follow) })
            } else if let Some(bits) = &self.const_follow[entry_nt as usize] {
                FollowExpr::Static(bits.clone())
            } else {
                FollowExpr::Static(vec![0u64; self.ir.mask_words])
            };
            let first_check = self.bits_pat_check(quote! { __k }, self.mask_bits(meta.first_mask));
            let accept_check = self.follow_has_check(quote! { __k }, &active_follow);
            let entry_guard = if self.ir.nts[entry_nt as usize].nullable {
                quote! {
                    if !((#first_check) || (#accept_check)) {
                        *pos = __pos;
                        return Outcome::Refused;
                    }
                }
            } else {
                quote! {
                    if !(#first_check) {
                        *pos = __pos;
                        return Outcome::Refused;
                    }
                }
            };
            let finish_pop = if self.needs_pending_ret(entry_nt) {
                if self.nesting.is_some() {
                    let wrapped = wrap_val(entry_nt, quote! { __val });
                    quote! {
                        let (_, __val) = sub_build.#entry_stack.pop().expect("subwalk value");
                        let __deep = sub_build.depths.pop().expect("subwalk depth");
                        frames.pop();
                        *pending_ret = ::core::option::Option::Some((#wrapped, __deep));
                        continue 'walk;
                    }
                } else {
                    let wrapped = wrap_val(entry_nt, quote! { __val });
                    quote! {
                        let (_, __val) = sub_build.#entry_stack.pop().expect("subwalk value");
                        frames.pop();
                        *pending_ret = ::core::option::Option::Some((#wrapped, 0u32));
                        continue 'walk;
                    }
                }
            } else {
                quote! {
                    let _ = sub_build.#entry_stack.pop();
                    frames.pop();
                    continue 'walk;
                }
            };
            let sw_shift = make_shift(quote! { __k });
            frame_variants.push(quote! {
                #fvar { started: bool, landing: &'static [u16], #fdef_follow },
            });
            frame_arms.push(quote! {
                SessFrame::#fvar { started, landing, #fpat_follow } => {
                    if !*started {
                        if __la == __NEED { *pos = __pos; return Outcome::NeedInput; }
                        let __k = __la as u8;
                        #entry_guard
                        sub_build.clear();
                        sub_stack.clear();
                        sub_stack.push(#sw_static.initial() as u32);
                        *started = true;
                    }
                    while let ::core::option::Option::Some((&__lr_r, __rest)) = landing.split_first() {
                        *landing = __rest;
                        let __rid = #rt::lr::RuleId(__lr_r);
                        ::core::mem::swap(&mut sub_build.spans, spans);
                        let __rres = sub_build.reduce(__rid, __pos as u32, state);
                        ::core::mem::swap(&mut sub_build.spans, spans);
                        if let ::core::result::Result::Err(__e) = __rres {
                            *first = ::core::option::Option::Some(__e);
                            *pos = __pos;
                            return Outcome::Finding;
                        }
                        if __parso_is_action(__rid) {
                            committed.push(__pos as u32);
                            __budget -= 1;
                            if __budget == 0 {
                                *pos = __pos;
                                *pending = true;
                                return Outcome::Output;
                            }
                        }
                    }
                    loop {
                        if __la == __NEED { *pos = __pos; return Outcome::NeedInput; }
                        let __k = __la as u8;
                        let __col = __parso_col_of(__k) as usize;
                        if __col > #sw_static.eof() {
                            *pos = __pos;
                            return Outcome::Refused;
                        }
                        match #sw_static.step(sub_stack, __col) {
                            #rt::ir_walk::Step::Reduced { rule, landing: __after } => {
                                ::core::mem::swap(&mut sub_build.spans, spans);
                                let __rres = sub_build.reduce(rule, __pos as u32, state);
                                ::core::mem::swap(&mut sub_build.spans, spans);
                                if let ::core::result::Result::Err(__e) = __rres {
                                    *landing = __after;
                                    *first = ::core::option::Option::Some(__e);
                                    *pos = __pos;
                                    return Outcome::Finding;
                                }
                                if __parso_is_action(rule) {
                                    committed.push(__pos as u32);
                                    __budget -= 1;
                                    if __budget == 0 {
                                        *pos = __pos;
                                        *landing = __after;
                                        *pending = true;
                                        return Outcome::Output;
                                    }
                                }
                                let mut __i = 0usize;
                                while __i < __after.len() {
                                    let __rid = #rt::lr::RuleId(__after[__i]);
                                    ::core::mem::swap(&mut sub_build.spans, spans);
                                    let __rres = sub_build.reduce(__rid, __pos as u32, state);
                                    ::core::mem::swap(&mut sub_build.spans, spans);
                                    if let ::core::result::Result::Err(__e) = __rres {
                                        *landing = &__after[__i + 1..];
                                        *first = ::core::option::Option::Some(__e);
                                        *pos = __pos;
                                        return Outcome::Finding;
                                    }
                                    if __parso_is_action(__rid) {
                                        committed.push(__pos as u32);
                                        __budget -= 1;
                                        if __budget == 0 {
                                            *pos = __pos;
                                            *landing = &__after[__i + 1..];
                                            *pending = true;
                                            return Outcome::Output;
                                        }
                                    }
                                    __i += 1;
                                }
                            }
                            #rt::ir_walk::Step::Shifted { landing: __after } => {
                                #sw_shift
                                let mut __i = 0usize;
                                while __i < __after.len() {
                                    let __rid = #rt::lr::RuleId(__after[__i]);
                                    ::core::mem::swap(&mut sub_build.spans, spans);
                                    let __rres = sub_build.reduce(__rid, __pos as u32, state);
                                    ::core::mem::swap(&mut sub_build.spans, spans);
                                    if let ::core::result::Result::Err(__e) = __rres {
                                        *landing = &__after[__i + 1..];
                                        *first = ::core::option::Option::Some(__e);
                                        *pos = __pos;
                                        return Outcome::Finding;
                                    }
                                    if __parso_is_action(__rid) {
                                        committed.push(__pos as u32);
                                        __budget -= 1;
                                        if __budget == 0 {
                                            *pos = __pos;
                                            *landing = &__after[__i + 1..];
                                            *pending = true;
                                            return Outcome::Output;
                                        }
                                    }
                                    __i += 1;
                                }
                            }
                            #rt::ir_walk::Step::Finished => {
                                if !(#accept_check) {
                                    *pos = __pos;
                                    return Outcome::Refused;
                                }
                                #finish_pop
                            }
                            #rt::ir_walk::Step::Refused => {
                                *pos = __pos;
                                return Outcome::Refused;
                            }
                        }
                    }
                },
            });
        }

        // 5b. Emit direct register-resident `scc_pull_{scc}` engines for eligible `Cyclic` SCCs.
        let mut scc_ao_arms = Vec::new();
        for &scc in &fast_pull_sccs {
            let (stypes, sfn, sfvar, sfarm, ao_arm) = self.emit_scc_pull(scc, &wrap_val)?;
            scc_pull_types.push(stypes);
            scc_pull_fns.push(sfn);
            scc_pull_frame_variants.push(sfvar);
            scc_pull_frame_arms.push(sfarm);
            scc_ao_arms.push(ao_arm);
        }
        frame_variants.extend(scc_pull_frame_variants);
        frame_arms.extend(scc_pull_frame_arms);

        let start_follow_init = if self.takes_follow[start as usize] {
            let mut eof_bits = vec![0u64; self.ir.mask_words];
            eof_bits[(self.ir.eof_col as usize) / 64] |= 1u64 << ((self.ir.eof_col as usize) % 64);
            Some(self.bits_literal(&eof_bits))
        } else {
            None
        };
        let empty_ts = TokenStream2::new();
        let push_start = make_push_nt(start, start_follow_init, &empty_ts, &empty_ts)?;
        let eof_pat = self.kind_pat(self.ir.eof_col);
        let (sw_field, sw_init_new, sw_clear, sw_reset_input, sw_destr, sw_params, sw_args) = if self.has_subwalks() {
            (
                quote! {
                    sub_build: Build<'i, 's, S>,
                    sub_stack: ::std::vec::Vec<u32>,
                },
                quote! {
                    sub_build: Build::new(input, &[]),
                    sub_stack: ::std::vec::Vec::with_capacity(64),
                },
                quote! {
                    self.sub_build.clear();
                    self.sub_stack.clear();
                },
                quote! {
                    self.sub_build.input = input;
                },
                quote! { sub_build, sub_stack, },
                quote! {
                    sub_build: &mut Build<'i, 's, S>,
                    sub_stack: &mut ::std::vec::Vec<u32>,
                },
                quote! { sub_build, sub_stack, },
            )
        } else {
            (
                TokenStream2::new(),
                TokenStream2::new(),
                TokenStream2::new(),
                TokenStream2::new(),
                TokenStream2::new(),
                TokenStream2::new(),
                TokenStream2::new(),
            )
        };

        let (td_field, td_init, td_clear, td_destr, td_params, td_args) = if need_td {
            (
                quote! {
                    cur_tail_deep: u32,
                    tail_deep_stack: ::std::vec::Vec<u32>,
                },
                quote! {
                    cur_tail_deep: 0,
                    tail_deep_stack: ::std::vec::Vec::new(),
                },
                quote! {
                    self.cur_tail_deep = 0;
                    self.tail_deep_stack.clear();
                },
                quote! { cur_tail_deep, tail_deep_stack, },
                quote! {
                    cur_tail_deep: &mut u32,
                    tail_deep_stack: &mut ::std::vec::Vec<u32>,
                },
                quote! { cur_tail_deep, tail_deep_stack, },
            )
        } else {
            (
                TokenStream2::new(),
                TokenStream2::new(),
                TokenStream2::new(),
                TokenStream2::new(),
                TokenStream2::new(),
                TokenStream2::new(),
            )
        };
        let _ = make_init_rule_frame_with_follow;

        let nesting_err = self.nesting_err_fn();
        let text_at = quote! {
            #[inline]
            fn __parso_text_at<'i>(input: &'i Text, spans: &[(u32, u32)], at: usize) -> &'i Text {
                match spans.get(at) {
                    ::core::option::Option::Some(&(s, e)) => match input.get(s as usize..e as usize) {
                        ::core::option::Option::Some(t) => t,
                        ::core::option::Option::None => ::core::default::Default::default(),
                    },
                    ::core::option::Option::None => ::core::default::Default::default(),
                }
            }

            #[cold]
            #[inline(never)]
            #[allow(dead_code)]
            fn __parso_call_told<S>(f: fn(&mut S, u8, u32), state: &mut S, k: u8, spans: &[(u32, u32)], at: usize) {
                f(state, k, spans[at].0);
            }
        };
        let scc_ao_dispatch = if !scc_ao_arms.is_empty() {
            quote! {
                if eof && told.is_none() && pending_ret.is_none() {
                    #(#scc_ao_arms) else *
                }
            }
        } else {
            TokenStream2::new()
        };
        let b_bind = if !scc_ao_arms.is_empty() {
            quote! { let mut __b = budget.max(1); }
        } else {
            quote! { let __b = budget.max(1); }
        };
        let session = quote! {
            #helpers
            #span_of
            #nesting_err
            #text_at

            /// How a step of the walk ended.
            #[derive(Clone, Copy, PartialEq, Eq)]
            enum Outcome {
                NeedInput,
                Output,
                Finished,
                Refused,
                Finding,
            }

            #(#collect_enums)*
            #(#boxed_structs)*
            #(#scc_pull_types)*

            #[allow(dead_code, non_camel_case_types)]
            enum SessVal<'i, S: Semantics<'i>> {
                #(#val_variants)*
                Unit,
                __Never(::core::convert::Infallible, ::core::marker::PhantomData<(&'i (), S)>),
            }

            #[allow(dead_code, non_camel_case_types, non_snake_case)]
            enum SessFrame<'i, S: Semantics<'i>> {
                #(#frame_variants)*
                __Never(::core::convert::Infallible, ::core::marker::PhantomData<(&'i (), S)>),
            }

            #[allow(dead_code, non_snake_case, unused_variables)]
            impl<'i, S: Semantics<'i>> SessFrame<'i, S> {
                #(#sc_mk_fns)*
            }

            /// The unified `WalkIr` pull session: the active frame stack, the
            /// lookahead buffer, and the first finding.
            #[allow(dead_code)]
            struct Walk<'i, 's, S: Semantics<'i>> {
                input: &'i Text,
                spans: Spans<'s>,
                frames: ::std::vec::Vec<SessFrame<'i, S>>,
                pending_ret: ::core::option::Option<(SessVal<'i, S>, u32)>,
                #scc_cont_fields_ts
                #td_field
                #sw_field
                pos: usize,
                kinds: ::std::vec::Vec<u8>,
                eof: bool,
                root: ::core::option::Option<#start_ty>,
                first: ::core::option::Option<Error<S::Error>>,
                pending: bool,
                told: ::core::option::Option<fn(&mut S, u8, u32)>,
                committed: ::std::vec::Vec<u32>,
            }

            #[allow(unused_variables, unused_mut, unused_assignments, dead_code, non_snake_case, non_camel_case_types, clippy::all)]
            impl<'i, 's, S: Semantics<'i>> Walk<'i, 's, S> {
                #fast_helpers

                fn new(input: &'i Text, spans: &'s [(u32, u32)], told: ::core::option::Option<fn(&mut S, u8, u32)>) -> Self {
                    Walk {
                        input,
                        spans: Spans::Given(spans),
                        frames: ::std::vec::Vec::new(),
                        pending_ret: ::core::option::Option::None,
                        #scc_cont_inits_ts
                        #td_init
                        #sw_init_new
                        pos: 0,
                        kinds: ::std::vec::Vec::new(),
                        eof: false,
                        root: ::core::option::Option::None,
                        first: ::core::option::Option::None,
                        pending: false,
                        told,
                        committed: ::std::vec::Vec::new(),
                    }
                }

                fn owned(input: &'i Text, spans: ::std::vec::Vec<(u32, u32)>, told: ::core::option::Option<fn(&mut S, u8, u32)>) -> Self {
                    Walk {
                        input,
                        spans: Spans::Grown(spans),
                        frames: ::std::vec::Vec::new(),
                        pending_ret: ::core::option::Option::None,
                        #scc_cont_inits_ts
                        #td_init
                        #sw_init_new
                        pos: 0,
                        kinds: ::std::vec::Vec::new(),
                        eof: false,
                        root: ::core::option::Option::None,
                        first: ::core::option::Option::None,
                        pending: false,
                        told,
                        committed: ::std::vec::Vec::new(),
                    }
                }

                fn scan(input: &'i Text, told: ::core::option::Option<fn(&mut S, u8, u32)>) -> Self {
                    Walk {
                        input,
                        spans: Spans::Grown(::std::vec::Vec::new()),
                        frames: ::std::vec::Vec::new(),
                        pending_ret: ::core::option::Option::None,
                        #scc_cont_inits_ts
                        #td_init
                        #sw_init_new
                        pos: 0,
                        kinds: ::std::vec::Vec::new(),
                        eof: false,
                        root: ::core::option::Option::None,
                        first: ::core::option::Option::None,
                        pending: false,
                        told,
                        committed: ::std::vec::Vec::new(),
                    }
                }

                fn clear(&mut self) {
                    self.frames.clear();
                    self.pending_ret = ::core::option::Option::None;
                    #scc_cont_clears_ts
                    #td_clear
                    #sw_clear
                    self.pos = 0;
                    self.kinds.clear();
                    self.eof = false;
                    self.root = ::core::option::Option::None;
                    self.first = ::core::option::Option::None;
                    self.pending = false;
                    self.committed.clear();
                }

                fn reset(&mut self, input: &'i Text, spans: &'s [(u32, u32)]) {
                    self.input = input;
                    #sw_reset_input
                    self.spans = Spans::Given(spans);
                    self.clear();
                }

                fn reset_scan(&mut self, input: &'i Text) {
                    self.input = input;
                    #sw_reset_input
                    match &mut self.spans {
                        Spans::Grown(spans) => spans.clear(),
                        Spans::Given(_) => self.spans = Spans::Grown(::std::vec::Vec::new()),
                    }
                    self.clear();
                }

                #[inline]
                fn step(&mut self, given: Input, state: &mut S) -> Outcome {
                    match given {
                        Input::Token(k) => {
                            ::core::assert!(self.pos == self.kinds.len() && !self.eof && !self.pending, "a token is given only once the parser has asked for input");
                            self.kinds.push(k);
                        }
                        Input::Eof => {
                            ::core::assert!(self.pos == self.kinds.len() && !self.eof && !self.pending, "the end of input is given only once the parser has asked for input");
                            self.eof = true;
                        }
                        Input::Pending => {
                            self.pending = false;
                        }
                    }
                    let Self { input, spans, frames, pending_ret, #scc_cont_destr_ts #td_destr #sw_destr pos, kinds, eof, root, first, pending, told, committed } = self;
                    let slice: &[u8] = kinds;
                    let eof_v = *eof;
                    Self::run_inner(input, spans, frames, pending_ret, #scc_cont_args_ts #td_args #sw_args pos, slice, 0, eof_v, root, first, pending, told, 1u32, committed, state)
                }

                #[inline]
                fn run_slice(&mut self, slice: &[u8], base: usize, eof: bool, budget: u32, state: &mut S) -> Outcome {
                    let Self { input, spans, frames, pending_ret, #scc_cont_destr_ts #td_destr #sw_destr pos, root, first, pending, told, committed, .. } = self;
                    Self::run_inner(input, spans, frames, pending_ret, #scc_cont_args_ts #td_args #sw_args pos, slice, base, eof, root, first, pending, told, budget, committed, state)
                }

                #(#scc_pull_fns)*

                #[inline(never)]
                fn run_inner(
                    input: &mut &'i Text,
                    spans: &mut Spans<'s>,
                    frames: &mut ::std::vec::Vec<SessFrame<'i, S>>,
                    pending_ret: &mut ::core::option::Option<(SessVal<'i, S>, u32)>,
                    #scc_cont_params_ts
                    #td_params
                    #sw_params
                    pos: &mut usize,
                    slice: &[u8],
                    base: usize,
                    eof: bool,
                    root: &mut ::core::option::Option<#start_ty>,
                    first: &mut ::core::option::Option<Error<S::Error>>,
                    pending: &mut bool,
                    told: &mut ::core::option::Option<fn(&mut S, u8, u32)>,
                    mut __budget: u32,
                    committed: &mut ::std::vec::Vec<u32>,
                    state: &mut S,
                ) -> Outcome {
                    ::core::debug_assert!(__budget > 0);
                    #hoist_spans
                    #la_init
                    'walk: loop {
                        match frames.last_mut() {
                            ::core::option::Option::None => {
                                if root.is_some() {
                                    *pos = __pos;
                                    if __la == __NEED {
                                        return Outcome::NeedInput;
                                    }
                                    return if __la as u8 == #eof_pat {
                                        Outcome::Finished
                                    } else {
                                        Outcome::Refused
                                    };
                                }
                                #push_start
                            }
                            ::core::option::Option::Some(__top) => match __top {
                                #(#frame_arms)*
                                SessFrame::__Never(n, _) => match *n {},
                            },
                        }
                    }
                }
            }

            /// A parse with the semantics in progress, its caller's to keep
            /// from one token to the next: backed by the unified `WalkIr`
            /// session machine.
            pub struct Parser<'i, 's, S: Semantics<'i>> {
                walk: Walk<'i, 's, S>,
                status: Status,
                scan: ::core::option::Option<Scan<'i>>,
            }

            impl<'i, 's, S: Semantics<'i>> Parser<'i, 's, S> {
                pub fn new(input: &'i Text, spans: &'s [(u32, u32)]) -> Parser<'i, 's, S> {
                    Parser { walk: Walk::new(input, spans, ::core::option::Option::None), status: Status::Going, scan: ::core::option::Option::None }
                }

                pub fn owned(input: &'i Text, spans: ::std::vec::Vec<(u32, u32)>) -> Parser<'i, 'static, S> {
                    Parser { walk: Walk::owned(input, spans, ::core::option::Option::None), status: Status::Going, scan: ::core::option::Option::None }
                }

                #[doc(hidden)]
                pub fn owned_told(input: &'i Text, spans: ::std::vec::Vec<(u32, u32)>, told: fn(&mut S, u8, u32)) -> Parser<'i, 'static, S> {
                    Parser { walk: Walk::owned(input, spans, ::core::option::Option::Some(told)), status: Status::Going, scan: ::core::option::Option::None }
                }

                #[doc(hidden)]
                pub fn with_tokens(input: &'i Text, spans: ::std::vec::Vec<(u32, u32)>, kinds: ::std::vec::Vec<u8>) -> Parser<'i, 'static, S> {
                    let mut walk = Walk::owned(input, spans, ::core::option::Option::None);
                    walk.kinds = kinds;
                    Parser { walk, status: Status::Going, scan: ::core::option::Option::None }
                }

                pub fn scan(input: &'i Text) -> Parser<'i, 's, S> {
                    Parser { walk: Walk::scan(input, ::core::option::Option::None), status: Status::Going, scan: ::core::option::Option::Some(Scan::new(input)) }
                }

                pub fn reset(&mut self, input: &'i Text, spans: &'s [(u32, u32)]) {
                    self.walk.reset(input, spans);
                    self.status = Status::Going;
                    self.scan = ::core::option::Option::None;
                }

                pub fn reset_scan(&mut self, input: &'i Text) {
                    self.walk.reset_scan(input);
                    self.status = Status::Going;
                    match &mut self.scan {
                        ::core::option::Option::Some(scan) => scan.reset(input),
                        ::core::option::Option::None => self.scan = ::core::option::Option::Some(Scan::new(input)),
                    }
                }

                #[inline]
                pub fn position(&self) -> usize {
                    self.walk.pos
                }

                #[inline]
                pub fn span_at(&self, pos: usize) -> ::core::option::Option<(u32, u32)> {
                    self.walk.spans.of().get(pos).copied()
                }

                #[inline]
                pub fn kind_at(&self, pos: usize) -> ::core::option::Option<u8> {
                    self.walk.kinds.get(pos).copied()
                }

                #[inline]
                pub fn kinds_len(&self) -> usize {
                    self.walk.kinds.len()
                }

                pub fn advance(&mut self, input: Input, state: &mut S) -> Progress {
                    if let Status::Refused = self.status {
                        return Progress::Error;
                    }
                    if let Status::Finished = self.status {
                        return Progress::Finished;
                    }
                    match self.walk.step(input, state) {
                        Outcome::NeedInput => Progress::NeedInput,
                        Outcome::Output => Progress::Output,
                        Outcome::Finished => {
                            self.status = Status::Finished;
                            Progress::Finished
                        }
                        Outcome::Refused => {
                            let walk = &mut self.walk;
                            walk.first = ::core::option::Option::Some(__parso_syntax(walk.input, walk.spans.of(), &walk.kinds, super::__parso_error(&walk.kinds, walk.pos)));
                            self.status = Status::Refused;
                            Progress::Error
                        }
                        Outcome::Finding => {
                            self.status = Status::Refused;
                            Progress::Error
                        }
                    }
                }

                #[doc(hidden)]
                pub fn advance_owned(&mut self, upto: usize, eof: bool, budget: u32, state: &mut S) -> Progress {
                    if let Status::Refused = self.status {
                        return Progress::Error;
                    }
                    if let Status::Finished = self.status {
                        return Progress::Finished;
                    }
                    ::core::assert!(!self.walk.eof || eof, "the owned buffer is past eof");
                    self.walk.pending = false;
                    #b_bind
                    let end = upto.min(self.walk.kinds.len());
                    if eof {
                        self.walk.eof = true;
                    }
                    let said = {
                        let Walk { input, spans, frames, pending_ret, #scc_cont_destr_ts #td_destr #sw_destr pos, kinds, root, first, pending, told, committed, .. } = &mut self.walk;
                        let slice = &kinds[..end];
                        'ao_fast: {
                            #scc_ao_dispatch
                            Walk::run_inner(input, spans, frames, pending_ret, #scc_cont_args_ts #td_args #sw_args pos, slice, 0, eof, root, first, pending, told, __b, committed, state)
                        }
                    };
                    match said {
                        Outcome::NeedInput => Progress::NeedInput,
                        Outcome::Output => Progress::Output,
                        Outcome::Finished => {
                            self.status = Status::Finished;
                            Progress::Finished
                        }
                        Outcome::Refused => {
                            let walk = &mut self.walk;
                            walk.first = ::core::option::Option::Some(__parso_syntax(walk.input, walk.spans.of(), &walk.kinds, super::__parso_error(&walk.kinds, walk.pos)));
                            self.status = Status::Refused;
                            Progress::Error
                        }
                        Outcome::Finding => {
                            self.status = Status::Refused;
                            Progress::Error
                        }
                    }
                }

                #[doc(hidden)]
                pub fn advance_kinds(&mut self, kinds: &[u8], eof: bool, budget: u32, state: &mut S) -> Progress {
                    if let Status::Refused = self.status {
                        return Progress::Error;
                    }
                    if let Status::Finished = self.status {
                        return Progress::Finished;
                    }
                    ::core::assert!(self.walk.pos == self.walk.kinds.len() && (!self.walk.eof || kinds.is_empty()), "the slice is given from where the walk stands, nothing kept");
                    self.walk.pending = false;
                    let base = self.walk.pos;
                    let said = self.walk.run_slice(kinds, base, eof, budget.max(1), state);
                    let take = (self.walk.pos - base + usize::from(::core::matches!(said, Outcome::Refused))).min(kinds.len());
                    self.walk.kinds.extend_from_slice(&kinds[..take]);
                    if eof && take == kinds.len() {
                        self.walk.eof = true;
                    }
                    match said {
                        Outcome::NeedInput => Progress::NeedInput,
                        Outcome::Output => Progress::Output,
                        Outcome::Finished => {
                            self.status = Status::Finished;
                            Progress::Finished
                        }
                        Outcome::Refused => {
                            let walk = &mut self.walk;
                            walk.first = ::core::option::Option::Some(__parso_syntax(walk.input, walk.spans.of(), &walk.kinds, super::__parso_error(&walk.kinds, walk.pos)));
                            self.status = Status::Refused;
                            Progress::Error
                        }
                        Outcome::Finding => {
                            self.status = Status::Refused;
                            Progress::Error
                        }
                    }
                }

                pub fn advance_scan(&mut self, state: &mut S) -> Progress {
                    if let Status::Refused = self.status {
                        return Progress::Error;
                    }
                    if let Status::Finished = self.status {
                        return Progress::Finished;
                    }
                    self.walk.pending = false;
                    let said = loop {
                        let Self { scan, walk, status, .. } = self;
                        let scan = scan.as_mut().expect("a session made by `new` is given its tokens; `scan` makes one that scans its own");
                        if scan.taken < scan.chunk.kinds.len() {
                            let slice = &scan.chunk.kinds[scan.taken..];
                            let base = walk.pos;
                            let said = walk.run_slice(slice, base, false, 1u32, state);
                            let consumed = walk.pos - base;
                            let take = (consumed + usize::from(::core::matches!(said, Outcome::Refused))).min(slice.len());
                            walk.kinds.extend_from_slice(&slice[..take]);
                            scan.taken += consumed;
                            if let Outcome::NeedInput = said {
                                continue;
                            }
                            break said;
                        }
                        if let ::core::option::Option::Some(depth) = scan.ended {
                            match __parso_open_refused(depth, scan.last, walk.input.len()) {
                                ::core::option::Option::Some(e) => {
                                    *status = Status::Refused;
                                    walk.first = ::core::option::Option::Some(e);
                                    return Progress::Error;
                                }
                                ::core::option::Option::None => break walk.run_slice(&[], walk.pos, true, 1u32, state),
                            }
                        }
                        let __parso_scan = &mut *scan;
                        let said = {
                            #[allow(unused_imports)]
                            use super::super::*;
                            match __parso_scan.source.next_chunk(&mut __parso_scan.chunk) {
                                ::core::result::Result::Ok(#tokens::Chunk::More) => ::core::result::Result::Ok(::core::option::Option::None),
                                ::core::result::Result::Ok(#tokens::Chunk::End(depth)) => ::core::result::Result::Ok(::core::option::Option::Some(depth)),
                                ::core::result::Result::Err(e) => ::core::result::Result::Err(e),
                            }
                        };
                        match said {
                            ::core::result::Result::Ok(::core::option::Option::Some(depth)) => scan.ended = ::core::option::Option::Some(depth),
                            ::core::result::Result::Ok(::core::option::Option::None) => {}
                            ::core::result::Result::Err(e) => {
                                *status = Status::Refused;
                                walk.first = ::core::option::Option::Some(Error::Syntax(
                                    #rt::syntax::Lexing::into_syntax(e, walk.input.len()),
                                ));
                                return Progress::Error;
                            }
                        }
                        if let ::core::option::Option::Some(&kind) = scan.chunk.kinds.last() {
                            scan.last = ::core::option::Option::Some(kind);
                        }
                        #keep_chunk
                        if let Spans::Grown(grown) = &mut walk.spans {
                            grown.extend_from_slice(&scan.chunk.spans);
                        }
                        scan.taken = 0;
                    };
                    match said {
                        Outcome::Output => Progress::Output,
                        Outcome::Finished => {
                            self.status = Status::Finished;
                            Progress::Finished
                        }
                        Outcome::Refused => {
                            let walk = &mut self.walk;
                            walk.first = ::core::option::Option::Some(__parso_syntax(walk.input, walk.spans.of(), &walk.kinds, super::__parso_error(&walk.kinds, walk.pos)));
                            self.status = Status::Refused;
                            Progress::Error
                        }
                        Outcome::Finding => {
                            self.status = Status::Refused;
                            Progress::Error
                        }
                        Outcome::NeedInput => ::core::unreachable!("the scanner gives the walk every token"),
                    }
                }

                #[doc(hidden)]
                pub fn committed(&mut self) -> ::std::vec::Drain<'_, u32> {
                    self.walk.committed.drain(..)
                }

                #[doc(hidden)]
                #[inline]
                pub fn committed_slice(&self) -> &[u32] {
                    &self.walk.committed
                }

                #[doc(hidden)]
                #[inline]
                pub fn clear_committed(&mut self) {
                    self.walk.committed.clear();
                }

                #[doc(hidden)]
                #[inline]
                pub fn push_committed(&mut self, pos: u32) {
                    self.walk.committed.push(pos);
                }

                #[doc(hidden)]
                #[inline]
                pub fn pop_committed(&mut self) {
                    self.walk.committed.pop();
                }

                /// The start rule's value, the input being accepted, taken once after [`Progress::Finished`]:
                #[doc = #root_doc]
                pub fn take_root(&mut self) -> #start_ty {
                    ::core::assert!(::core::matches!(self.status, Status::Finished), "the root is taken after `Progress::Finished`");
                    self.walk.root.take().expect("the root was taken")
                }

                pub fn error(&self) -> ::core::option::Option<&Error<S::Error>> {
                    self.walk.first.as_ref()
                }

                pub fn take_error(&mut self) -> Error<S::Error> {
                    ::core::assert!(::core::matches!(self.status, Status::Refused), "an error is taken after `Progress::Error`");
                    self.walk.first.take().expect("the error was taken")
                }
            }
        };
        Ok(session)
    }

    fn ops_have_lazy_leaf(&self, ops: &[Op]) -> bool {
        ops.iter().any(|op| {
            matches!(*op, Op::LeafChild { rule, .. } if matches!(self.ir.rules[rule as usize].schedule, ReduceSchedule::Lazy(_)))
        })
    }

    fn sess_rule_fields(&self, r: u32, ops: &[Op], _has_td: bool) -> Vec<(Ident, TokenStream2)> {
        let mut fields = vec![(format_ident!("pc"), quote! { u16 })];
        let lhs = self.model.lhs(r);
        if self.takes_follow[lhs as usize] {
            fields.push((format_ident!("follow"), self.follow_ty.clone()));
        }
        if self.ops_have_lazy_leaf(ops) {
            fields.push((format_ident!("leaf_began"), quote! { u32 }));
        }
        let mut seen = BTreeSet::new();
        let mut active = vec![ActiveRule { rule: r, next_sym: 0, slot: 0 }];
        if self.rule_needs_began[r as usize] {
            fields.push((Self::began_var(0), quote! { u32 }));
        }
        if self.nesting.is_some() {
            fields.push((Self::deep_var(0), quote! { u32 }));
        }
        for &op in &ops[1..] {
            match op {
                Op::Begin { slot } => {
                    let top = *active.last().expect("active");
                    let PlanSym::Nt(b) = self.syms_of[top.rule as usize][top.next_sym] else {
                        unreachable!();
                    };
                    let cr = self.ir.nts[b as usize].single_prod.expect("single_prod");
                    if self.rule_needs_began[cr as usize] && seen.insert(format!("began_{slot}")) {
                        fields.push((Self::began_var(slot), quote! { u32 }));
                    }
                    if self.nesting.is_some() && seen.insert(format!("deep_{slot}")) {
                        fields.push((Self::deep_var(slot), quote! { u32 }));
                    }
                    active.push(ActiveRule { rule: cr, next_sym: 0, slot });
                }
                Op::Shift { payload, .. } => {
                    let top = active.last_mut().expect("active");
                    if payload {
                        let key = format!("s{}_v{}", top.slot, top.next_sym);
                        if seen.insert(key) {
                            fields.push((Self::slot_var(top.slot, top.next_sym), quote! { ::core::option::Option<&'i Text> }));
                        }
                    }
                    top.next_sym += 1;
                }
                Op::LeafChild { rule, .. } => {
                    let top = active.last_mut().expect("active");
                    let sym = self.syms_of[top.rule as usize][top.next_sym];
                    if self.model.carries(&sym) && !self.is_silent_nt(self.model.lhs(rule)) {
                        let ty = self.model.sym_ty(&sym, Via::S).expect("ty");
                        let key = format!("s{}_v{}", top.slot, top.next_sym);
                        if seen.insert(key) {
                            fields.push((Self::slot_var(top.slot, top.next_sym), quote! { ::core::option::Option<#ty> }));
                        }
                    }
                    top.next_sym += 1;
                }
                Op::EmptyChild { rule, .. } => {
                    let top = active.last_mut().expect("active");
                    let sym = self.syms_of[top.rule as usize][top.next_sym];
                    if self.model.carries(&sym) && !self.is_silent_nt(self.model.lhs(rule)) {
                        let ty = self.model.sym_ty(&sym, Via::S).expect("ty");
                        let key = format!("s{}_v{}", top.slot, top.next_sym);
                        if seen.insert(key) {
                            fields.push((Self::slot_var(top.slot, top.next_sym), quote! { ::core::option::Option<#ty> }));
                        }
                    }
                    top.next_sym += 1;
                }
                Op::CallAcyclic { .. }
                | Op::CallMachine { .. }
                | Op::CallLrSubwalk { .. } => {
                    let nt = match op {
                        Op::CallLrSubwalk { subwalk, .. } => self.ir.subwalk_metas[subwalk as usize].entry_nt,
                        Op::CallAcyclic { nt, .. } | Op::CallMachine { nt, .. } => nt,
                        _ => unreachable!(),
                    };
                    let top = active.last_mut().expect("active");
                    if !self.is_silent_nt(nt) {
                        let ty = self.nt_ret_ty(nt);
                        let key = format!("s{}_v{}", top.slot, top.next_sym);
                        if seen.insert(key) {
                            fields.push((Self::slot_var(top.slot, top.next_sym), quote! { ::core::option::Option<#ty> }));
                        }
                    }
                    top.next_sym += 1;
                }
                Op::Close { rule, parent_slot, .. } => {
                    active.pop();
                    if parent_slot.is_some() {
                        let parent = active.last_mut().expect("parent");
                        let lhs = self.model.lhs(rule);
                        if !self.is_silent_nt(lhs) {
                            let ty = self.nt_ret_ty(lhs);
                            let key = format!("s{}_v{}", parent.slot, parent.next_sym);
                            if seen.insert(key) {
                                fields.push((Self::slot_var(parent.slot, parent.next_sym), quote! { ::core::option::Option<#ty> }));
                            }
                        }
                        parent.next_sym += 1;
                    }
                }
                Op::Need { .. } | Op::TailJump { .. } | Op::PushFrame { .. } => {}
            }
        }
        fields
    }

    fn sess_frame_fields(&self, fid: u32, r_ops: &[Op], need_td: bool) -> Vec<(Ident, TokenStream2)> {
        let fslots = self.ir.frame_slots(fid);
        let mut fields = vec![(format_ident!("pc"), quote! { u16 })];
        if self.frame_takes_follow[fid as usize] {
            fields.push((format_ident!("follow"), self.follow_ty.clone()));
        }
        if need_td {
            fields.push((format_ident!("saved_tail_deep"), quote! { u32 }));
        }
        if self.ops_have_lazy_leaf(r_ops) {
            fields.push((format_ident!("leaf_began"), quote! { u32 }));
        }
        let mut seen = BTreeSet::new();
        for (i, fs) in fslots.iter().enumerate() {
            let is_inner = i + 1 == fslots.len();
            if self.rule_needs_began[fs.rule as usize] && seen.insert(format!("began_{}", fs.slot)) {
                fields.push((Self::began_var(fs.slot), quote! { u32 }));
            }
            if self.nesting.is_some() && seen.insert(format!("deep_{}", fs.slot)) {
                fields.push((Self::deep_var(fs.slot), quote! { u32 }));
            }
            let syms = &self.syms_of[fs.rule as usize];
            let limit = if is_inner { fs.dot as usize + 1 } else { fs.dot as usize };
            for (d, _, _) in &self.carriers_of[fs.rule as usize] {
                if *d < limit && !self.model.is_silent(&syms[*d]) {
                    let ty = self.model.sym_ty(&syms[*d], Via::S).expect("ty");
                    let key = format!("s{}_v{}", fs.slot, d);
                    if seen.insert(key) {
                        fields.push((Self::slot_var(fs.slot, *d), quote! { ::core::option::Option<#ty> }));
                    }
                }
            }
        }
        let mut active: Vec<ActiveRule> = fslots
            .iter()
            .map(|fs| ActiveRule {
                rule: fs.rule,
                next_sym: fs.dot as usize,
                slot: fs.slot,
            })
            .collect();
        active.last_mut().expect("inner").next_sym += 1;
        for &op in r_ops {
            match op {
                Op::Begin { slot } => {
                    let top = *active.last().expect("active");
                    let PlanSym::Nt(b) = self.syms_of[top.rule as usize][top.next_sym] else {
                        unreachable!();
                    };
                    let cr = self.ir.nts[b as usize].single_prod.expect("single_prod");
                    if self.rule_needs_began[cr as usize] && seen.insert(format!("began_{slot}")) {
                        fields.push((Self::began_var(slot), quote! { u32 }));
                    }
                    if self.nesting.is_some() && seen.insert(format!("deep_{slot}")) {
                        fields.push((Self::deep_var(slot), quote! { u32 }));
                    }
                    active.push(ActiveRule { rule: cr, next_sym: 0, slot });
                }
                Op::Shift { payload, .. } => {
                    let top = active.last_mut().expect("active");
                    if payload {
                        let key = format!("s{}_v{}", top.slot, top.next_sym);
                        if seen.insert(key) {
                            fields.push((Self::slot_var(top.slot, top.next_sym), quote! { ::core::option::Option<&'i Text> }));
                        }
                    }
                    top.next_sym += 1;
                }
                Op::LeafChild { rule, .. } => {
                    let top = active.last_mut().expect("active");
                    let sym = self.syms_of[top.rule as usize][top.next_sym];
                    if self.model.carries(&sym) && !self.is_silent_nt(self.model.lhs(rule)) {
                        let ty = self.model.sym_ty(&sym, Via::S).expect("ty");
                        let key = format!("s{}_v{}", top.slot, top.next_sym);
                        if seen.insert(key) {
                            fields.push((Self::slot_var(top.slot, top.next_sym), quote! { ::core::option::Option<#ty> }));
                        }
                    }
                    top.next_sym += 1;
                }
                Op::EmptyChild { rule, .. } => {
                    let top = active.last_mut().expect("active");
                    let sym = self.syms_of[top.rule as usize][top.next_sym];
                    if self.model.carries(&sym) && !self.is_silent_nt(self.model.lhs(rule)) {
                        let ty = self.model.sym_ty(&sym, Via::S).expect("ty");
                        let key = format!("s{}_v{}", top.slot, top.next_sym);
                        if seen.insert(key) {
                            fields.push((Self::slot_var(top.slot, top.next_sym), quote! { ::core::option::Option<#ty> }));
                        }
                    }
                    top.next_sym += 1;
                }
                Op::CallAcyclic { .. }
                | Op::CallMachine { .. }
                | Op::CallLrSubwalk { .. } => {
                    let nt = match op {
                        Op::CallLrSubwalk { subwalk, .. } => self.ir.subwalk_metas[subwalk as usize].entry_nt,
                        Op::CallAcyclic { nt, .. } | Op::CallMachine { nt, .. } => nt,
                        _ => unreachable!(),
                    };
                    let top = active.last_mut().expect("active");
                    if !self.is_silent_nt(nt) {
                        let ty = self.nt_ret_ty(nt);
                        let key = format!("s{}_v{}", top.slot, top.next_sym);
                        if seen.insert(key) {
                            fields.push((Self::slot_var(top.slot, top.next_sym), quote! { ::core::option::Option<#ty> }));
                        }
                    }
                    top.next_sym += 1;
                }
                Op::Close { rule, parent_slot, .. } => {
                    active.pop();
                    if parent_slot.is_some() {
                        let parent = active.last_mut().expect("parent");
                        let lhs = self.model.lhs(rule);
                        if !self.is_silent_nt(lhs) {
                            let ty = self.nt_ret_ty(lhs);
                            let key = format!("s{}_v{}", parent.slot, parent.next_sym);
                            if seen.insert(key) {
                                fields.push((Self::slot_var(parent.slot, parent.next_sym), quote! { ::core::option::Option<#ty> }));
                            }
                        }
                        parent.next_sym += 1;
                    }
                }
                Op::Need { .. } | Op::TailJump { .. } | Op::PushFrame { .. } => {}
            }
        }
        fields
    }

    #[allow(dead_code)]
    fn sess_init_rule_frame(&self, r: u32, follow_init: Option<TokenStream2>, _save_td: bool) -> TokenStream2 {
        let rp = &self.ir.rules[r as usize];
        let ops = &self.ir.ops[rp.ops_start as usize..(rp.ops_start + rp.ops_len) as usize];
        let fields = self.sess_rule_fields(r, ops, false);
        let fvar = format_ident!("R{r}");
        let inits = fields.iter().map(|(n, _)| {
            let s = n.to_string();
            if s == "pc" {
                quote! { pc: 0, }
            } else if s == "follow" {
                let fi = follow_init.as_ref().expect("follow init");
                quote! { follow: #fi, }
            } else if s == "began_0" {
                quote! { began_0: *pos as u32, }
            } else if s.starts_with("began_") || s.starts_with("deep_") || s == "leaf_began" {
                quote! { #n: 0, }
            } else {
                quote! { #n: ::core::option::Option::None, }
            }
        });
        quote! { SessFrame::#fvar { #(#inits)* } }
    }

    fn sess_tail_loop_fields(&self, a: u32) -> Vec<(Ident, TokenStream2)> {
        let is_list = !self.is_silent_nt(a);
        let mut fields = vec![(format_ident!("state"), quote! { u16 })];
        if is_list {
            let item_ty = self.list_item_ty(a);
            fields.push((format_ident!("out"), quote! { ::std::vec::Vec<#item_ty> }));
        }
        if self.takes_follow[a as usize] {
            fields.push((format_ident!("follow"), self.follow_ty.clone()));
        }
        if self.nesting.is_some() {
            fields.push((format_ident!("total_deep"), quote! { u32 }));
        }
        let rules = &self.model.rules_of[a as usize];
        let any_lazy_leaf = rules.iter().any(|&r| {
            let rp = &self.ir.rules[r as usize];
            self.ops_have_lazy_leaf(&self.ir.ops[rp.ops_start as usize..(rp.ops_start + rp.ops_len) as usize])
        });
        if any_lazy_leaf {
            fields.push((format_ident!("leaf_began"), quote! { u32 }));
        }
        if is_list {
            let mut carrier_fields = BTreeSet::new();
            for &r in rules {
                let syms = &self.syms_of[r as usize];
                let limit = if syms.last() == Some(&PlanSym::Nt(a)) { syms.len() - 1 } else { syms.len() };
                for (d, ty, _) in &self.carriers_of[r as usize] {
                    if *d < limit && !self.model.is_silent(&syms[*d]) {
                        let id = format_ident!("r{r}_v{d}");
                        if carrier_fields.insert(id.to_string()) {
                            fields.push((id, quote! { ::core::option::Option<#ty> }));
                        }
                    }
                }
            }
        }
        fields
    }

    fn sess_collect_loop_fields(&self, a: u32) -> Vec<(Ident, TokenStream2)> {
        let cenum_name = format_ident!("SessCollect_{a}");
        let val_ty = self.nt_ret_ty(a);
        let rules = &self.model.rules_of[a as usize];
        let mut fields = vec![
            (format_ident!("state"), quote! { u16 }),
            (format_ident!("items"), quote! { ::std::vec::Vec<#cenum_name<'i, S>> }),
            (format_ident!("acc"), quote! { ::core::option::Option<#val_ty> }),
        ];
        if self.takes_follow[a as usize] {
            fields.push((format_ident!("follow"), self.follow_ty.clone()));
        }
        if self.nesting.is_some() {
            fields.push((format_ident!("acc_deep"), quote! { u32 }));
            fields.push((format_ident!("cur_deep"), quote! { u32 }));
        }
        let any_lazy_leaf = rules.iter().any(|&r| {
            let rp = &self.ir.rules[r as usize];
            self.ops_have_lazy_leaf(&self.ir.ops[rp.ops_start as usize..(rp.ops_start + rp.ops_len) as usize])
        });
        if any_lazy_leaf {
            fields.push((format_ident!("leaf_began"), quote! { u32 }));
        }
        let any_began = rules.iter().any(|&r| self.rule_needs_began[r as usize]);
        if any_began {
            fields.push((format_ident!("began"), quote! { u32 }));
        }
        let mut carrier_seen = BTreeSet::new();
        for &r in rules {
            let syms = &self.syms_of[r as usize];
            let limit = if syms.last() == Some(&PlanSym::Nt(a)) { syms.len() - 1 } else { syms.len() };
            for (d, ty, _) in &self.carriers_of[r as usize] {
                if *d < limit && !self.model.is_silent(&syms[*d]) {
                    let id = format_ident!("r{r}_v{d}");
                    if carrier_seen.insert(id.to_string()) {
                        fields.push((id, quote! { ::core::option::Option<#ty> }));
                    }
                }
            }
        }
        fields
    }

    fn ops_have_field_conflict(
        &self,
        r: u32,
        ops: &[Op],
        slot_base: u16,
        used_fields: &BTreeMap<String, TokenStream2>,
    ) -> bool {
        let mut active = vec![ActiveRule { rule: r, next_sym: 0, slot: slot_base }];
        let check = |name: String, ty: TokenStream2| -> bool {
            if let Some(prev) = used_fields.get(&name) {
                prev.to_string() != ty.to_string()
            } else {
                false
            }
        };
        for &op in ops {
            match op {
                Op::Begin { slot } => {
                    let top = *active.last().expect("active");
                    let PlanSym::Nt(b) = self.syms_of[top.rule as usize][top.next_sym] else {
                        unreachable!();
                    };
                    let cr = self.ir.nts[b as usize].single_prod.expect("single_prod");
                    active.push(ActiveRule { rule: cr, next_sym: 0, slot });
                }
                Op::Shift { payload, .. } => {
                    let top = active.last_mut().expect("active");
                    if payload {
                        let key = Self::slot_var(top.slot, top.next_sym).to_string();
                        if check(key, quote! { ::core::option::Option<&'i Text> }) {
                            return true;
                        }
                    }
                    top.next_sym += 1;
                }
                Op::LeafChild { rule, .. } | Op::EmptyChild { rule, .. } => {
                    let top = active.last_mut().expect("active");
                    let sym = self.syms_of[top.rule as usize][top.next_sym];
                    if self.model.carries(&sym) && !self.is_silent_nt(self.model.lhs(rule)) {
                        let ty = self.model.sym_ty(&sym, Via::S).expect("ty");
                        let key = Self::slot_var(top.slot, top.next_sym).to_string();
                        if check(key, quote! { ::core::option::Option<#ty> }) {
                            return true;
                        }
                    }
                    top.next_sym += 1;
                }
                Op::CallAcyclic { .. } | Op::CallMachine { .. } | Op::CallLrSubwalk { .. } => {
                    let nt = match op {
                        Op::CallLrSubwalk { subwalk, .. } => self.ir.subwalk_metas[subwalk as usize].entry_nt,
                        Op::CallAcyclic { nt, .. } | Op::CallMachine { nt, .. } => nt,
                        _ => unreachable!(),
                    };
                    let top = active.last_mut().expect("active");
                    if !self.is_silent_nt(nt) {
                        let ty = self.nt_ret_ty(nt);
                        let key = Self::slot_var(top.slot, top.next_sym).to_string();
                        if check(key, quote! { ::core::option::Option<#ty> }) {
                            return true;
                        }
                    }
                    top.next_sym += 1;
                }
                Op::Close { rule, parent_slot, .. } => {
                    active.pop();
                    if parent_slot.is_some() {
                        let parent = active.last_mut().expect("parent");
                        let lhs = self.model.lhs(rule);
                        if !self.is_silent_nt(lhs) {
                            let ty = self.nt_ret_ty(lhs);
                            let key = Self::slot_var(parent.slot, parent.next_sym).to_string();
                            if check(key, quote! { ::core::option::Option<#ty> }) {
                                return true;
                            }
                        }
                        parent.next_sym += 1;
                    }
                }
                Op::Need { .. } | Op::TailJump { .. } | Op::PushFrame { .. } => {}
            }
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_sess_fast_helpers(&self, _spans_expr: &TokenStream2) -> syn::Result<TokenStream2> {
        let rt = self.runtime;
        let mut fns = Vec::new();
        let shift = quote! {
            let __at = *pos;
            *pos += 1;
            *idx += 1;
            *la = if *idx < __len {
                slice[*idx] as u16
            } else if eof {
                #rt::source::TK_END as u16
            } else {
                256
            };
            if let ::core::option::Option::Some(__told) = *told {
                __parso_call_told(__told, &mut *state, __k, spans, __at);
            }
        };

        // 1. Bounded commit-free `Acyclic` NT helpers (`__parso_fast_nt_{a}`).
        for a in 0..self.model.n as u32 {
            if self.nt_max_tokens[a as usize].is_none() || self.is_single_token_eager_acyclic(a) {
                continue;
            }
            let fn_name = format_ident!("__parso_fast_nt_{a}");
            let base_ty = self.nt_ret_ty(a);
            let ok_ty = if self.nesting.is_some() {
                quote! { (#base_ty, u32) }
            } else {
                base_ty
            };
            let f_param = self.takes_follow[a as usize].then(|| {
                let fty = &self.follow_ty;
                quote! { , follow: #fty }
            });
            let f_expr = if self.takes_follow[a as usize] {
                Some(FollowExpr::Dyn(quote! { follow }))
            } else {
                self.const_follow[a as usize].clone().map(FollowExpr::Static)
            };
            let active_f = self.effective_follow_for_nt(a, "follow");
            let disp = self.emit_nt_dispatch(
                a,
                quote! { (*la as u8) },
                &active_f,
                quote! { ::core::result::Result::Err(false) },
                |r, _is_empty| {
                    let ops = self.rule_ops(r);
                    let mut code = TokenStream2::new();
                    if self.rule_needs_began[r as usize] {
                        code.extend(quote! { let began_0 = *pos as u32; });
                    }
                    if self.nesting.is_some() {
                        code.extend(quote! { let mut deep_0 = 0u32; });
                    }
                    code.extend(self.emit_fast_ops(
                        &ops[1..],
                        vec![ActiveRule { rule: r, next_sym: 0, slot: 0 }],
                        f_expr.as_ref(),
                        &shift,
                        true,
                    )?);
                    Ok(code)
                },
            )?;
            fns.push(quote! {
                #[inline]
                fn #fn_name(
                    input: &'i Text,
                    spans: &[(u32, u32)],
                    slice: &[u8],
                    eof: bool,
                    pos: &mut usize,
                    idx: &mut usize,
                    la: &mut u16,
                    state: &mut S,
                    first: &mut ::core::option::Option<Error<S::Error>>,
                    told: &mut ::core::option::Option<fn(&mut S, u8, u32)>
                    #f_param
                ) -> ::core::result::Result<#ok_ty, bool> {
                    let __len = slice.len();
                    #disp
                }
            });
        }

        // 2. Single-iteration bounded commit-free `TailLoop` NT helpers (`__parso_fast_tl_{a}`).
        for a in 0..self.model.n as u32 {
            let Some(max_c) = self.loop_iter_max_tokens[a as usize] else {
                continue;
            };
            let fn_name = format_ident!("__parso_fast_tl_{a}");
            let is_list = !self.is_silent_nt(a);
            let out_param = is_list.then(|| {
                let item_ty = self.list_item_ty(a);
                quote! { , out: &mut ::std::vec::Vec<#item_ty> }
            });
            let td_param = self.nesting.map(|_| quote! { , total_deep: &mut u32 });
            let f_param = self.takes_follow[a as usize].then(|| {
                let fty = &self.follow_ty;
                quote! { , follow: &mut #fty }
            });
            let f_expr = if self.takes_follow[a as usize] {
                Some(FollowExpr::Dyn(quote! { (*follow) }))
            } else {
                self.const_follow[a as usize].clone().map(FollowExpr::Static)
            };
            let active_f = if self.takes_follow[a as usize] {
                FollowExpr::Dyn(quote! { (*follow) })
            } else if let Some(bits) = &self.const_follow[a as usize] {
                FollowExpr::Static(bits.clone())
            } else {
                FollowExpr::Static(vec![0u64; self.ir.mask_words])
            };
            let disp = self.emit_nt_dispatch(
                a,
                quote! { (*la as u8) },
                &active_f,
                quote! { return ::core::result::Result::Err(false); },
                |r, _is_empty| {
                    let ops = self.rule_ops(r);
                    let syms = &self.syms_of[r as usize];
                    let is_self_tail = syms.last() == Some(&PlanSym::Nt(a));
                    let mut prefix_ops = Vec::new();
                    let mut tail_follow = None;
                    let mut need_mask = None;
                    for &op in &ops[1..] {
                        match op {
                            Op::Close { parent_slot: None, .. } => {}
                            Op::Need { mask_id } => need_mask = Some(mask_id),
                            Op::TailJump { follow, .. } => {
                                tail_follow = Some(follow);
                                break;
                            }
                            other => prefix_ops.push(other),
                        }
                    }
                    let mut code = TokenStream2::new();
                    if self.nesting.is_some() {
                        code.extend(quote! { let mut deep_0 = 0u32; });
                    }
                    code.extend(self.emit_fast_ops(
                        &prefix_ops,
                        vec![ActiveRule { rule: r, next_sym: 0, slot: 0 }],
                        f_expr.as_ref(),
                        &shift,
                        false,
                    )?);
                    if is_self_tail {
                        if is_list {
                            let mut taken = BTreeMap::new();
                            for (d, _, _) in &self.carriers_of[r as usize] {
                                if *d < syms.len() - 1 {
                                    let v = Self::slot_var(0, *d);
                                    taken.insert(*d, quote! { #v });
                                }
                            }
                            let item = self.emit_item_tuple(r, syms.len() - 1, &taken);
                            code.extend(quote! { out.push(#item); });
                        }
                        if self.nesting.is_some() {
                            code.extend(quote! { *total_deep = (*total_deep).max(deep_0); });
                        }
                        if let Some(tf) = tail_follow
                            && let Some(fe) = self.follow_arg_for_callee(a, tf, f_expr.as_ref())
                        {
                            code.extend(quote! { *follow = #fe; });
                        }
                        code.extend(quote! { continue; });
                    } else {
                        if let Some(m) = need_mask {
                            let check = self.bits_pat_check(quote! { (*la as u8) }, self.mask_bits(m));
                            code.extend(quote! {
                                if !(#check) { return ::core::result::Result::Err(false); }
                            });
                        }
                        if is_list && !syms.is_empty() {
                            let mut taken = BTreeMap::new();
                            for (d, _, _) in &self.carriers_of[r as usize] {
                                let v = Self::slot_var(0, *d);
                                taken.insert(*d, quote! { #v });
                            }
                            let item = self.emit_item_tuple(r, syms.len(), &taken);
                            code.extend(quote! { out.push(#item); });
                        }
                        if self.nesting.is_some() {
                            code.extend(quote! { *total_deep = (*total_deep).max(deep_0); });
                        }
                        code.extend(quote! { return ::core::result::Result::Ok(true); });
                    }
                    Ok(code)
                },
            )?;
            fns.push(quote! {
                fn #fn_name(
                    input: &'i Text,
                    spans: &[(u32, u32)],
                    slice: &[u8],
                    eof: bool,
                    pos: &mut usize,
                    idx: &mut usize,
                    la: &mut u16,
                    state: &mut S,
                    first: &mut ::core::option::Option<Error<S::Error>>,
                    told: &mut ::core::option::Option<fn(&mut S, u8, u32)>
                    #out_param
                    #td_param
                    #f_param
                ) -> ::core::result::Result<bool, bool> {
                    let __len = slice.len();
                    while eof || __len - *idx > #max_c {
                        #disp
                    }
                    ::core::result::Result::Ok(false)
                }
            });
        }
        Ok(quote! { #(#fns)* })
    }

    fn emit_fast_ops(
        &self,
        ops: &[Op],
        mut active: Vec<ActiveRule>,
        caller_follow: Option<&FollowExpr>,
        shift: &TokenStream2,
        return_on_root_close: bool,
    ) -> syn::Result<TokenStream2> {
        let mut code = TokenStream2::new();
        for &op in ops {
            match op {
                Op::Begin { slot } => {
                    let top = *active.last().expect("active");
                    let PlanSym::Nt(b) = self.syms_of[top.rule as usize][top.next_sym] else {
                        unreachable!();
                    };
                    let cr = self.ir.nts[b as usize].single_prod.expect("single_prod");
                    if self.rule_needs_began[cr as usize] {
                        let bv = Self::began_var(slot);
                        code.extend(quote! { let #bv = *pos as u32; });
                    }
                    if self.nesting.is_some() {
                        let dv = Self::deep_var(slot);
                        code.extend(quote! { let mut #dv = 0u32; });
                    }
                    active.push(ActiveRule { rule: cr, next_sym: 0, slot });
                }
                Op::Shift { col, payload } => {
                    let top = active.last_mut().expect("active");
                    let d = top.next_sym;
                    let pat = self.kind_pat(col);
                    let cap = payload.then(|| {
                        let sv = Self::slot_var(top.slot, d);
                        quote! { let #sv: &'i Text = __parso_text_at(input, spans, __at); }
                    });
                    code.extend(quote! {
                        let __k = *la as u8;
                        if __k != #pat { return ::core::result::Result::Err(false); }
                        #shift
                        #cap
                    });
                    top.next_sym += 1;
                }
                Op::LeafChild { col, payload, rule, parent_slot } => {
                    let top = active.last_mut().expect("active");
                    let d = top.next_sym;
                    let pat = self.kind_pat(col);
                    let lazy_m = match self.ir.rules[rule as usize].schedule {
                        ReduceSchedule::Lazy(m) => Some(m),
                        _ => None,
                    };
                    let lazy_check = lazy_m.map(|m| {
                        let check = self.bits_pat_check(quote! { (*la as u8) }, self.mask_bits(m));
                        quote! { if !(#check) { return ::core::result::Result::Err(false); } }
                    });
                    let get_txt = payload.then(|| quote! { let __leaf_txt: &'i Text = __parso_text_at(input, spans, __at); });
                    let taken = if payload { vec![quote! { __leaf_txt }] } else { Vec::new() };
                    let span_stmt = self.rule_needs_began[rule as usize].then(|| quote! { let span = __parso_walk_span_of(spans, __at as u32, __at as u32 + 1); });
                    let call = self.emit_value(rule, &taken)?;
                    let (nest_stmt, deep_expr) = self.fast_nesting_check(rule, quote! { 0u32 }, quote! { __at + 1 });
                    let carries = self.model.carries(&self.syms_of[top.rule as usize][d]) && !self.is_silent_nt(self.model.lhs(rule));
                    let sv = Self::slot_var(top.slot, d);
                    let assign = if carries {
                        quote! {
                            let #sv = match #call {
                                ::core::result::Result::Ok(v) => v,
                                ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); return ::core::result::Result::Err(true); }
                            };
                        }
                    } else {
                        quote! {
                            if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); return ::core::result::Result::Err(true); }
                        }
                    };
                    let merge = self.nesting.map(|_| {
                        let pdv = Self::deep_var(parent_slot);
                        quote! { #pdv = #pdv.max(#deep_expr); }
                    });
                    code.extend(quote! {
                        let __k = *la as u8;
                        if __k != #pat { return ::core::result::Result::Err(false); }
                        #shift
                        #lazy_check
                        #get_txt
                        #span_stmt
                        #assign
                        #nest_stmt
                        #merge
                    });
                    top.next_sym += 1;
                }
                Op::EmptyChild { rule, follow, parent_slot } => {
                    let top = active.last_mut().expect("active");
                    let d = top.next_sym;
                    let fe = self.follow_expr(follow, caller_follow);
                    let check = self.follow_has_check(quote! { (*la as u8) }, &fe);
                    let span_stmt = self.rule_needs_began[rule as usize].then(|| quote! { let span = __parso_walk_span_of(spans, *pos as u32, *pos as u32); });
                    let call = self.emit_value(rule, &[])?;
                    let (nest_stmt, deep_expr) = self.fast_nesting_check(rule, quote! { 0u32 }, quote! { *pos });
                    let carries = self.model.carries(&self.syms_of[top.rule as usize][d]) && !self.is_silent_nt(self.model.lhs(rule));
                    let sv = Self::slot_var(top.slot, d);
                    let assign = if carries {
                        quote! {
                            let #sv = match #call {
                                ::core::result::Result::Ok(v) => v,
                                ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); return ::core::result::Result::Err(true); }
                            };
                        }
                    } else {
                        quote! {
                            if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); return ::core::result::Result::Err(true); }
                        }
                    };
                    let merge = self.nesting.map(|_| {
                        let pdv = Self::deep_var(parent_slot);
                        quote! { #pdv = #pdv.max(#deep_expr); }
                    });
                    code.extend(quote! {
                        if !(#check) { return ::core::result::Result::Err(false); }
                        #span_stmt
                        #assign
                        #nest_stmt
                        #merge
                    });
                    top.next_sym += 1;
                }
                Op::CallAcyclic { nt, follow, parent_slot } => {
                    let top = active.last_mut().expect("active");
                    let d = top.next_sym;
                    let sv = Self::slot_var(top.slot, d);
                    let carries = !self.is_silent_nt(nt);
                    if self.is_single_token_eager_acyclic(nt) {
                        let active_f = self.const_follow[nt as usize].clone().map(FollowExpr::Static).unwrap_or_else(|| FollowExpr::Static(vec![0u64; self.ir.mask_words]));
                        let disp = self.emit_nt_dispatch(
                            nt,
                            quote! { __k },
                            &active_f,
                            quote! { return ::core::result::Result::Err(false); },
                            |r, _| {
                                let payload = self.model.carries(&self.syms_of[r as usize][0]);
                                let get_txt = payload.then(|| quote! { let __st_txt: &'i Text = __parso_text_at(input, spans, __at); });
                                let taken = if payload { vec![quote! { __st_txt }] } else { Vec::new() };
                                let span_stmt = self.rule_needs_began[r as usize].then(|| quote! { let span = __parso_walk_span_of(spans, __at as u32, __at as u32 + 1); });
                                let call = self.emit_value(r, &taken)?;
                                let (nest_stmt, deep_expr) = self.fast_nesting_check(r, quote! { 0u32 }, quote! { __at + 1 });
                                let bind = if carries {
                                    quote! {
                                        let __v = match #call {
                                            ::core::result::Result::Ok(v) => v,
                                            ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); return ::core::result::Result::Err(true); }
                                        };
                                    }
                                } else {
                                    quote! {
                                        if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); return ::core::result::Result::Err(true); }
                                    }
                                };
                                let merge = self.nesting.map(|_| {
                                    let pdv = Self::deep_var(parent_slot);
                                    quote! { #pdv = #pdv.max(#deep_expr); }
                                });
                                let ret = if carries { quote! { __v } } else { quote! { () } };
                                Ok(quote! {
                                    #shift
                                    #get_txt
                                    #span_stmt
                                    #bind
                                    #nest_stmt
                                    #merge
                                    #ret
                                })
                            },
                        )?;
                        if carries {
                            code.extend(quote! { let __k = *la as u8; let #sv = #disp; });
                        } else {
                            code.extend(quote! { let __k = *la as u8; let _ = #disp; });
                        }
                    } else {
                        let ffn = format_ident!("__parso_fast_nt_{nt}");
                        let f_pass = self.follow_arg_for_callee(nt, follow, caller_follow).map(|e| quote! { , #e });
                        let call = quote! { Self::#ffn(input, spans, slice, eof, pos, idx, la, state, first, told #f_pass)? };
                        if self.nesting.is_some() {
                            let pdv = Self::deep_var(parent_slot);
                            if carries {
                                code.extend(quote! { let (#sv, __cd) = #call; #pdv = #pdv.max(__cd); });
                            } else {
                                code.extend(quote! { let (_, __cd) = #call; #pdv = #pdv.max(__cd); });
                            }
                        } else if carries {
                            code.extend(quote! { let #sv = #call; });
                        } else {
                            code.extend(quote! { let _ = #call; });
                        }
                    }
                    top.next_sym += 1;
                }
                Op::Need { mask_id } => {
                    let check = self.bits_pat_check(quote! { (*la as u8) }, self.mask_bits(mask_id));
                    code.extend(quote! { if !(#check) { return ::core::result::Result::Err(false); } });
                }
                Op::Close { rule, slot, parent_slot, .. } => {
                    let _top = active.pop().expect("active");
                    let syms = &self.syms_of[rule as usize];
                    let taken: Vec<TokenStream2> = self.carriers_of[rule as usize]
                        .iter()
                        .map(|(d, _, _)| {
                            if self.model.is_silent(&syms[*d]) {
                                quote! { () }
                            } else {
                                let v = Self::slot_var(slot, *d);
                                quote! { #v }
                            }
                        })
                        .collect();
                    let span_stmt = self.rule_needs_began[rule as usize].then(|| {
                        let bv = Self::began_var(slot);
                        quote! { let span = __parso_walk_span_of(spans, #bv, *pos as u32); }
                    });
                    let call = self.emit_value(rule, &taken)?;
                    let deep0 = if self.nesting.is_some() {
                        let dv = Self::deep_var(slot);
                        quote! { #dv }
                    } else {
                        quote! { 0u32 }
                    };
                    let (nest_stmt, deep_expr) = self.fast_nesting_check(rule, deep0, quote! { *pos });
                    let lhs = self.model.lhs(rule);
                    match parent_slot {
                        Some(ps) => {
                            let parent = active.last_mut().expect("parent");
                            let pd = parent.next_sym;
                            let pvar = Self::slot_var(ps, pd);
                            if !self.is_silent_nt(lhs) {
                                code.extend(quote! {
                                    #span_stmt
                                    let #pvar = match #call {
                                        ::core::result::Result::Ok(v) => v,
                                        ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); return ::core::result::Result::Err(true); }
                                    };
                                    #nest_stmt
                                });
                            } else {
                                code.extend(quote! {
                                    #span_stmt
                                    if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); return ::core::result::Result::Err(true); }
                                    #nest_stmt
                                });
                            }
                            if self.nesting.is_some() {
                                let pdv = Self::deep_var(ps);
                                code.extend(quote! { #pdv = #pdv.max(#deep_expr); });
                            }
                            parent.next_sym += 1;
                        }
                        None if return_on_root_close => {
                            if !self.is_silent_nt(lhs) {
                                code.extend(quote! {
                                    #span_stmt
                                    let __out = match #call {
                                        ::core::result::Result::Ok(v) => v,
                                        ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); return ::core::result::Result::Err(true); }
                                    };
                                    #nest_stmt
                                });
                            } else {
                                code.extend(quote! {
                                    #span_stmt
                                    if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); return ::core::result::Result::Err(true); }
                                    #nest_stmt
                                });
                            }
                            if self.nesting.is_some() {
                                if !self.is_silent_nt(lhs) {
                                    code.extend(quote! { return ::core::result::Result::Ok((__out, #deep_expr)); });
                                } else {
                                    code.extend(quote! { return ::core::result::Result::Ok(((), #deep_expr)); });
                                }
                            } else if !self.is_silent_nt(lhs) {
                                code.extend(quote! { return ::core::result::Result::Ok(__out); });
                            } else {
                                code.extend(quote! { return ::core::result::Result::Ok(()); });
                            }
                        }
                        None => {}
                    }
                }
                _ => unreachable!("unexpected op in fast helper"),
            }
        }
        Ok(code)
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_sess_inline_resume_chain(
        &self,
        mut pending: Vec<PendingResume>,
        store_already_done: bool,
        pc_counter: &mut u16,
        used_fields: &mut BTreeMap<String, TokenStream2>,
        next_slot: u16,
        chain_depth: usize,
        sc_state: &mut SessChainState<'_>,
        make_push_nt: &dyn Fn(u32, Option<TokenStream2>, &TokenStream2, &TokenStream2) -> syn::Result<TokenStream2>,
        push_code_for_call: &dyn Fn(u32, FollowRef, Option<&FollowExpr>, &Ident, &Ident, u16, u16, u16, Option<&Ident>, Option<&Ident>, &TokenStream2, &dyn Fn(u32, Option<TokenStream2>, &TokenStream2, &TokenStream2) -> syn::Result<TokenStream2>) -> syn::Result<Option<TokenStream2>>,
        wrap_val: &dyn Fn(u32, TokenStream2) -> TokenStream2,
        unwrap_val: &dyn Fn(u32, TokenStream2) -> TokenStream2,
    ) -> syn::Result<TokenStream2> {
        let pr = pending.pop().expect("non-empty pending resume chain");
        let _ = store_already_done;
        let mut active = pr.active;
        active.last_mut().expect("active rule in resume").next_sym += 1;
        let r_next = next_slot.max(Self::max_slot_in_ops(&pr.ops, 0) + 1);
        self.emit_sess_ops_inner(
            &pr.ops,
            active,
            pc_counter,
            used_fields,
            pr.follow.as_ref(),
            pr.follow_var.as_ref(),
            pr.takes_follow,
            true,
            &pending,
            r_next,
            chain_depth,
            sc_state,
            make_push_nt,
            push_code_for_call,
            wrap_val,
            unwrap_val,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_sess_ops_inner(
        &self,
        ops: &[Op],
        mut active: Vec<ActiveRule>,
        pc_counter: &mut u16,
        used_fields: &mut BTreeMap<String, TokenStream2>,
        caller_follow: Option<&FollowExpr>,
        caller_follow_var: Option<&Ident>,
        caller_takes_follow: bool,
        is_cyclic: bool,
        pending: &[PendingResume],
        next_slot: u16,
        chain_depth: usize,
        sc_state: &mut SessChainState<'_>,
        make_push_nt: &dyn Fn(u32, Option<TokenStream2>, &TokenStream2, &TokenStream2) -> syn::Result<TokenStream2>,
        push_code_for_call: &dyn Fn(u32, FollowRef, Option<&FollowExpr>, &Ident, &Ident, u16, u16, u16, Option<&Ident>, Option<&Ident>, &TokenStream2, &dyn Fn(u32, Option<TokenStream2>, &TokenStream2, &TokenStream2) -> syn::Result<TokenStream2>) -> syn::Result<Option<TokenStream2>>,
        wrap_val: &dyn Fn(u32, TokenStream2) -> TokenStream2,
        unwrap_val: &dyn Fn(u32, TokenStream2) -> TokenStream2,
    ) -> syn::Result<TokenStream2> {
        let rt = self.runtime;
        let need_td = sc_state.need_td;
        let spans_expr = sc_state.spans_expr.clone();
        let make_shift = |k_expr: TokenStream2| -> TokenStream2 {
            quote! {
                let __at = __pos;
                __pos += 1;
                __idx += 1;
                __la = if __idx < __len {
                    slice[__idx] as u16
                } else if eof {
                    #rt::source::TK_END as u16
                } else {
                    __NEED
                };
                if let ::core::option::Option::Some(__told) = *told {
                    __parso_call_told(__told, &mut *state, #k_expr, #spans_expr, __at);
                }
            }
        };
        let commit_check = |commit: bool, next_pc: u16| -> TokenStream2 {
            if !commit {
                return TokenStream2::new();
            }
            quote! {
                committed.push(__pos as u32);
                __budget -= 1;
                if __budget == 0 {
                    *pos = __pos;
                    *pc = #next_pc;
                    *pending = true;
                    return Outcome::Output;
                }
            }
        };
        let pop_self = if !sc_state.cur_is_boxed {
            let cfv = sc_state.cur_fvar;
            quote! {
                match frames.pop() {
                    ::core::option::Option::Some(SessFrame::#cfv { .. }) => {}
                    _ => ::core::unreachable!(),
                }
            }
        } else {
            quote! { frames.pop(); }
        };
        let replace_self = |nf_expr: TokenStream2| -> TokenStream2 {
            if !sc_state.cur_is_boxed {
                let cfv = sc_state.cur_fvar;
                quote! {
                    if let ::core::option::Option::Some(__slot) = frames.last_mut() {
                        match ::core::mem::replace(__slot, #nf_expr) {
                            SessFrame::#cfv { .. } => {}
                            _ => ::core::unreachable!(),
                        }
                    }
                }
            } else {
                quote! { *frames.last_mut().expect("frame") = #nf_expr; }
            }
        };
        let pc_var = format_ident!("pc");
        let local_pc = format_ident!("__p");
        let mut arms = Vec::new();

        let mut op_idx = 0usize;
        while op_idx < ops.len() {
            let op = ops[op_idx];
            match op {
                Op::Begin { slot } => {
                    let top = *active.last().expect("active on Begin");
                    let PlanSym::Nt(b) = self.syms_of[top.rule as usize][top.next_sym] else {
                        unreachable!("Begin opens single_prod NT");
                    };
                    let child_r = self.ir.nts[b as usize].single_prod.expect("single_prod");
                    let mut stmts = TokenStream2::new();
                    if self.rule_needs_began[child_r as usize] {
                        let bv = Self::began_var(slot);
                        used_fields.entry(bv.to_string()).or_insert_with(|| quote! { u32 });
                        stmts.extend(quote! { *#bv = __pos as u32; });
                    }
                    if self.nesting.is_some() {
                        let dv = Self::deep_var(slot);
                        used_fields.entry(dv.to_string()).or_insert_with(|| quote! { u32 });
                        stmts.extend(quote! { *#dv = 0u32; });
                    }
                    let cur_pc = *pc_counter;
                    let next_pc = cur_pc + 1;
                    *pc_counter = next_pc;
                    arms.push(quote! { if __p == #cur_pc { #stmts __p = #next_pc; } });
                    active.push(ActiveRule { rule: child_r, next_sym: 0, slot });
                    op_idx += 1;
                }
                Op::Shift { col, payload } => {
                    let top = active.last_mut().expect("active");
                    let d = top.next_sym;
                    let pat = self.kind_pat(col);
                    let cur_pc = *pc_counter;
                    let next_pc = cur_pc + 1;
                    *pc_counter = next_pc;
                    let cap = payload.then(|| {
                        let sv = Self::slot_var(top.slot, d);
                        used_fields.entry(sv.to_string()).or_insert_with(|| quote! { ::core::option::Option<&'i Text> });
                        quote! {
                            *#sv = ::core::option::Option::Some(__parso_text_at(input, #spans_expr, __at));
                        }
                    });
                    let shift = make_shift(quote! { __k });
                    arms.push(quote! {
                        if __p == #cur_pc {
                            if __la == __NEED { *pos = __pos; *pc = #cur_pc; return Outcome::NeedInput; }
                            let __k = __la as u8;
                            if __k != #pat { *pos = __pos; *pc = #cur_pc; return Outcome::Refused; }
                            #shift
                            #cap
                            __p = #next_pc;
                        }
                    });
                    top.next_sym += 1;
                    op_idx += 1;
                }
                Op::LeafChild { col, payload, rule, parent_slot } => {
                    let top = active.last_mut().expect("active");
                    let d = top.next_sym;
                    let pat = self.kind_pat(col);
                    let sym = self.syms_of[top.rule as usize][d];
                    let carries = self.model.carries(&sym) && !self.is_silent_nt(self.model.lhs(rule));
                    let sv = Self::slot_var(top.slot, d);
                    if carries {
                        let ty = self.model.sym_ty(&sym, Via::S).expect("ty");
                        used_fields.entry(sv.to_string()).or_insert_with(|| quote! { ::core::option::Option<#ty> });
                    }
                    let lazy_mask = match self.ir.rules[rule as usize].schedule {
                        ReduceSchedule::Lazy(m) => Some(m),
                        _ => None,
                    };
                    let cur_pc = *pc_counter;
                    let shift = make_shift(quote! { __k });
                    if let Some(m) = lazy_mask {
                        used_fields.entry("leaf_began".into()).or_insert_with(|| quote! { u32 });
                        let mid_pc = cur_pc + 1;
                        let next_pc = cur_pc + 2;
                        *pc_counter = next_pc;
                        let cc = commit_check(self.rule_is_commit[rule as usize], next_pc);
                        let check = self.bits_pat_check(quote! { __k }, self.mask_bits(m));
                        let get_txt = payload.then(|| quote! { let __leaf_txt: &'i Text = __parso_text_at(input, #spans_expr, *leaf_began as usize); });
                        let taken = if payload { vec![quote! { __leaf_txt }] } else { Vec::new() };
                        let span_stmt = self.rule_needs_began[rule as usize].then(|| {
                            quote! { let span = __parso_walk_span_of(#spans_expr, *leaf_began, *leaf_began + 1); }
                        });
                        let call = self.emit_value(rule, &taken)?;
                        let (nest_stmt, deep_expr) = self.sess_nesting_check_at(rule, quote! { 0u32 }, quote! { (*leaf_began + 1) as usize }, &spans_expr);
                        let assign = if carries {
                            quote! { *#sv = ::core::option::Option::Some(match #call { ::core::result::Result::Ok(v) => v, ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *pc = #mid_pc; return Outcome::Finding; } }); }
                        } else {
                            quote! { if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *pc = #mid_pc; return Outcome::Finding; } }
                        };
                        let merge = self.nesting.map(|_| {
                            let pdv = Self::deep_var(parent_slot);
                            used_fields.entry(pdv.to_string()).or_insert_with(|| quote! { u32 });
                            quote! { *#pdv = (*#pdv).max(#deep_expr); }
                        });
                        arms.push(quote! {
                            if __p == #cur_pc {
                                if __la == __NEED { *pos = __pos; *pc = #cur_pc; return Outcome::NeedInput; }
                                let __k = __la as u8;
                                if __k != #pat { *pos = __pos; *pc = #cur_pc; return Outcome::Refused; }
                                #shift
                                *leaf_began = __at as u32;
                                __p = #mid_pc;
                            }
                            if __p == #mid_pc {
                                if __la == __NEED { *pos = __pos; *pc = #mid_pc; return Outcome::NeedInput; }
                                let __k = __la as u8;
                                if !(#check) { *pos = __pos; *pc = #mid_pc; return Outcome::Refused; }
                                #get_txt
                                #span_stmt
                                #assign
                                #nest_stmt
                                #merge
                                __p = #next_pc;
                                #cc
                            }
                        });
                    } else {
                        let next_pc = cur_pc + 1;
                        *pc_counter = next_pc;
                        let cc = commit_check(self.rule_is_commit[rule as usize], next_pc);
                        let get_txt = payload.then(|| {
                            quote! { let __leaf_txt: &'i Text = __parso_text_at(input, #spans_expr, __at); }
                        });
                        let taken = if payload { vec![quote! { __leaf_txt }] } else { Vec::new() };
                        let span_stmt = self.rule_needs_began[rule as usize].then(|| {
                            quote! { let span = __parso_walk_span_of(#spans_expr, __at as u32, __at as u32 + 1); }
                        });
                        let call = self.emit_value(rule, &taken)?;
                        let (nest_stmt, deep_expr) = self.sess_nesting_check_at(rule, quote! { 0u32 }, quote! { __at + 1 }, &spans_expr);
                        let assign = if carries {
                            quote! { *#sv = ::core::option::Option::Some(match #call { ::core::result::Result::Ok(v) => v, ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *pc = #cur_pc; return Outcome::Finding; } }); }
                        } else {
                            quote! { if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *pc = #cur_pc; return Outcome::Finding; } }
                        };
                        let merge = self.nesting.map(|_| {
                            let pdv = Self::deep_var(parent_slot);
                            used_fields.entry(pdv.to_string()).or_insert_with(|| quote! { u32 });
                            quote! { *#pdv = (*#pdv).max(#deep_expr); }
                        });
                        arms.push(quote! {
                            if __p == #cur_pc {
                                if __la == __NEED { *pos = __pos; *pc = #cur_pc; return Outcome::NeedInput; }
                                let __k = __la as u8;
                                if __k != #pat { *pos = __pos; *pc = #cur_pc; return Outcome::Refused; }
                                #shift
                                #get_txt
                                #span_stmt
                                #assign
                                #nest_stmt
                                #merge
                                __p = #next_pc;
                                #cc
                            }
                        });
                    }
                    top.next_sym += 1;
                    op_idx += 1;
                }
                Op::EmptyChild { rule, follow, parent_slot } => {
                    let top = active.last_mut().expect("active");
                    let d = top.next_sym;
                    let sym = self.syms_of[top.rule as usize][d];
                    let carries = self.model.carries(&sym) && !self.is_silent_nt(self.model.lhs(rule));
                    let sv = Self::slot_var(top.slot, d);
                    if carries {
                        let ty = self.model.sym_ty(&sym, Via::S).expect("ty");
                        used_fields.entry(sv.to_string()).or_insert_with(|| quote! { ::core::option::Option<#ty> });
                    }
                    let fe = self.follow_expr(follow, caller_follow);
                    let check = self.follow_has_check(quote! { __k }, &fe);
                    let span_stmt = self.rule_needs_began[rule as usize].then(|| {
                        quote! { let span = __parso_walk_span_of(#spans_expr, __pos as u32, __pos as u32); }
                    });
                    let call = self.emit_value(rule, &[])?;
                    let (nest_stmt, deep_expr) = self.sess_nesting_check_at(rule, quote! { 0u32 }, quote! { __pos }, &spans_expr);
                    let cur_pc = *pc_counter;
                    let next_pc = cur_pc + 1;
                    *pc_counter = next_pc;
                    let assign = if carries {
                        quote! { *#sv = ::core::option::Option::Some(match #call { ::core::result::Result::Ok(v) => v, ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *pc = #cur_pc; return Outcome::Finding; } }); }
                    } else {
                        quote! { if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *pc = #cur_pc; return Outcome::Finding; } }
                    };
                    let merge = self.nesting.map(|_| {
                        let pdv = Self::deep_var(parent_slot);
                        used_fields.entry(pdv.to_string()).or_insert_with(|| quote! { u32 });
                        quote! { *#pdv = (*#pdv).max(#deep_expr); }
                    });
                    let cc = commit_check(self.rule_is_commit[rule as usize], next_pc);
                    arms.push(quote! {
                        if __p == #cur_pc {
                            if __la == __NEED { *pos = __pos; *pc = #cur_pc; return Outcome::NeedInput; }
                            let __k = __la as u8;
                            if !(#check) { *pos = __pos; *pc = #cur_pc; return Outcome::Refused; }
                            #span_stmt
                            #assign
                            #nest_stmt
                            #merge
                            __p = #next_pc;
                            #cc
                        }
                    });
                    top.next_sym += 1;
                    op_idx += 1;
                }
                Op::CallAcyclic { follow, parent_slot, .. }
                | Op::CallMachine { follow, parent_slot, .. }
                | Op::CallLrSubwalk { follow, parent_slot, .. } => {
                    let nt = match op {
                        Op::CallLrSubwalk { subwalk, .. } => self.ir.subwalk_metas[subwalk as usize].entry_nt,
                        Op::CallAcyclic { nt, .. } | Op::CallMachine { nt, .. } => nt,
                        _ => unreachable!(),
                    };
                    let top = active.last_mut().expect("active");
                    let d = top.next_sym;
                    let call_pc = *pc_counter;
                    let recv_pc = call_pc + 1;
                    let next_pc = call_pc + 2;
                    *pc_counter = next_pc;
                    let sv = Self::slot_var(top.slot, d);
                    let carries = !self.is_silent_nt(nt);
                    if carries {
                        let ty = self.nt_ret_ty(nt);
                        used_fields.entry(sv.to_string()).or_insert_with(|| quote! { ::core::option::Option<#ty> });
                    }
                    let pdv = self.nesting.map(|_| {
                        let pdv = Self::deep_var(parent_slot);
                        used_fields.entry(pdv.to_string()).or_insert_with(|| quote! { u32 });
                        pdv
                    });
                    let save_td = need_td.then(|| quote! { tail_deep_stack.push(*cur_tail_deep); }).unwrap_or_default();
                    let need_ret = self.needs_pending_ret(nt);
                    let make_recv_arm = || {
                        if need_ret {
                            let store = carries.then(|| {
                                let uw = unwrap_val(nt, quote! { __rv });
                                quote! { *#sv = ::core::option::Option::Some(#uw); }
                            });
                            let merge = pdv.as_ref().map(|dv| quote! { *#dv = (*#dv).max(__rd); });
                            let restore_td = need_td.then(|| quote! { *cur_tail_deep = tail_deep_stack.pop().unwrap_or(0); });
                            quote! {
                                if __p == #recv_pc {
                                    let (__rv, __rd) = pending_ret.take().expect("return value");
                                    #restore_td
                                    #store
                                    #merge
                                    __p = #next_pc;
                                }
                            }
                        } else {
                            let restore_td = need_td.then(|| quote! { *cur_tail_deep = tail_deep_stack.pop().unwrap_or(0); });
                            quote! {
                                if __p == #recv_pc {
                                    #restore_td
                                    __p = #next_pc;
                                }
                            }
                        }
                    };
                    if matches!(op, Op::CallAcyclic { .. } | Op::CallMachine { .. })
                        && let Some(fast) = push_code_for_call(
                            nt,
                            follow,
                            caller_follow,
                            &pc_var,
                            &local_pc,
                            call_pc,
                            recv_pc,
                            next_pc,
                            carries.then_some(&sv),
                            pdv.as_ref(),
                            &save_td,
                            make_push_nt,
                        )?
                    {
                        arms.push(fast);
                        if !self.is_single_token_eager_acyclic(nt) {
                            arms.push(make_recv_arm());
                        }
                        top.next_sym += 1;
                        op_idx += 1;
                        continue;
                    }
                    let f_init = self.follow_arg_for_callee(nt, follow, caller_follow);
                    let on_pause = quote! { *pc = #call_pc; };
                    let before_push = quote! { *pc = #recv_pc; #save_td };
                    let push_code = make_push_nt(nt, f_init, &on_pause, &before_push)?;
                    arms.push(quote! {
                        if __p == #call_pc {
                            #push_code
                            continue 'walk;
                        }
                    });
                    arms.push(make_recv_arm());
                    top.next_sym += 1;
                    op_idx += 1;
                }
                Op::Need { mask_id } => {
                    let check = self.bits_pat_check(quote! { __k }, self.mask_bits(mask_id));
                    let cur_pc = *pc_counter;
                    let next_pc = cur_pc + 1;
                    *pc_counter = next_pc;
                    arms.push(quote! {
                        if __p == #cur_pc {
                            if __la == __NEED { *pos = __pos; *pc = #cur_pc; return Outcome::NeedInput; }
                            let __k = __la as u8;
                            if !(#check) { *pos = __pos; *pc = #cur_pc; return Outcome::Refused; }
                            __p = #next_pc;
                        }
                    });
                    op_idx += 1;
                }
                Op::Close { rule, slot, parent_slot, commit } => {
                    let _top = active.pop().expect("active on Close");
                    let syms = &self.syms_of[rule as usize];
                    let taken: Vec<TokenStream2> = self.carriers_of[rule as usize]
                        .iter()
                        .map(|(d, _, _)| {
                            if self.model.is_silent(&syms[*d]) {
                                quote! { () }
                            } else {
                                let sv = Self::slot_var(slot, *d);
                                quote! { #sv.take().expect("carrier present") }
                            }
                        })
                        .collect();
                    let span_stmt = self.rule_needs_began[rule as usize].then(|| {
                        let bv = Self::began_var(slot);
                        used_fields.entry(bv.to_string()).or_insert_with(|| quote! { u32 });
                        quote! { let span = __parso_walk_span_of(#spans_expr, *#bv, __pos as u32); }
                    });
                    let call = self.emit_value(rule, &taken)?;
                    let lhs = self.model.lhs(rule);
                    let deep0 = if self.nesting.is_some() {
                        let dv = Self::deep_var(slot);
                        used_fields.entry(dv.to_string()).or_insert_with(|| quote! { u32 });
                        quote! { *#dv }
                    } else {
                        quote! { 0u32 }
                    };
                    let (nest_stmt, deep_expr) = self.sess_nesting_check_at(rule, deep0, quote! { __pos }, &spans_expr);
                    let cur_pc = *pc_counter;
                    match parent_slot {
                        Some(ps) => {
                            let next_pc = cur_pc + 1;
                            *pc_counter = next_pc;
                            let parent = active.last_mut().expect("parent");
                            let pd = parent.next_sym;
                            let psv = Self::slot_var(ps, pd);
                            let assign = if !self.is_silent_nt(lhs) {
                                let ty = self.nt_ret_ty(lhs);
                                used_fields.entry(psv.to_string()).or_insert_with(|| quote! { ::core::option::Option<#ty> });
                                quote! { *#psv = ::core::option::Option::Some(match #call { ::core::result::Result::Ok(v) => v, ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *pc = #cur_pc; return Outcome::Finding; } }); }
                            } else {
                                quote! { if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *pc = #cur_pc; return Outcome::Finding; } }
                            };
                            let merge = self.nesting.map(|_| {
                                let pdv = Self::deep_var(ps);
                                used_fields.entry(pdv.to_string()).or_insert_with(|| quote! { u32 });
                                quote! { *#pdv = (*#pdv).max(#deep_expr); }
                            });
                            let cc = commit_check(commit, next_pc);
                            arms.push(quote! {
                                if __p == #cur_pc {
                                    #span_stmt
                                    #assign
                                    #nest_stmt
                                    #merge
                                    __p = #next_pc;
                                    #cc
                                }
                            });
                            parent.next_sym += 1;
                        }
                        None if !pending.is_empty() => {
                            // Inline resume chain! Store result into parent slot BEFORE commit pause.
                            let parent_pr = pending.last().expect("parent pending");
                            let parent_ar = parent_pr.active.last().expect("parent active");
                            let psv = Self::slot_var(parent_ar.slot, parent_ar.next_sym);
                            let assign = if !self.is_silent_nt(lhs) {
                                let ty = self.nt_ret_ty(lhs);
                                used_fields.entry(psv.to_string()).or_insert_with(|| quote! { ::core::option::Option<#ty> });
                                quote! { *#psv = ::core::option::Option::Some(match #call { ::core::result::Result::Ok(v) => v, ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *pc = #cur_pc; return Outcome::Finding; } }); }
                            } else {
                                quote! { if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *pc = #cur_pc; return Outcome::Finding; } }
                            };
                            let merge = self.nesting.map(|_| {
                                let pdv = Self::deep_var(parent_pr.child_parent_slot);
                                used_fields.entry(pdv.to_string()).or_insert_with(|| quote! { u32 });
                                quote! { *#pdv = (*#pdv).max(#deep_expr); }
                            });
                            let resume_pc = cur_pc + 1;
                            *pc_counter = resume_pc;
                            let cc = commit_check(commit, resume_pc);
                            arms.push(quote! {
                                if __p == #cur_pc {
                                    #span_stmt
                                    #assign
                                    #nest_stmt
                                    #merge
                                    __p = #resume_pc;
                                    #cc
                                }
                            });
                            let resumed = self.emit_sess_inline_resume_chain(
                                pending.to_vec(),
                                true,
                                pc_counter,
                                used_fields,
                                next_slot,
                                chain_depth,
                                sc_state,
                                make_push_nt,
                                push_code_for_call,
                                wrap_val,
                                unwrap_val,
                            )?;
                            arms.push(resumed);
                            return Ok(quote! { #(#arms)* });
                        }
                        None => {
                            *pc_counter = cur_pc + 1;
                            let bind = if !self.is_silent_nt(lhs) {
                                quote! { let __out = match #call { ::core::result::Result::Ok(v) => v, ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *pc = #cur_pc; return Outcome::Finding; } }; }
                            } else {
                                quote! { if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *pc = #cur_pc; return Outcome::Finding; } }
                            };
                            let need_ret = self.needs_pending_ret(lhs);
                            let wrapped = wrap_val(lhs, quote! { __out });
                            let merge_td = (is_cyclic && need_td).then(|| {
                                quote! {
                                    let __d = (*cur_tail_deep).max(#deep_expr);
                                    *cur_tail_deep = 0;
                                }
                            });
                            let d_val = if is_cyclic && need_td { quote! { __d } } else { deep_expr };
                            let set_pending = need_ret.then(|| quote! { *pending_ret = ::core::option::Option::Some((#wrapped, __d_val)); });
                            let deliver = if lhs == self.start {
                                let root_set = if !self.is_silent_nt(lhs) {
                                    quote! { *root = ::core::option::Option::Some(__out); }
                                } else {
                                    quote! { *root = ::core::option::Option::Some(()); }
                                };
                                quote! {
                                    let __d_val = #d_val;
                                    #pop_self
                                    if frames.is_empty() {
                                        #root_set
                                    } else {
                                        #set_pending
                                    }
                                }
                            } else {
                                quote! {
                                    let __d_val = #d_val;
                                    #pop_self
                                    #set_pending
                                }
                            };
                            let cc = commit.then(|| {
                                quote! {
                                    committed.push(__pos as u32);
                                    __budget -= 1;
                                    if __budget == 0 {
                                        *pos = __pos;
                                        *pending = true;
                                        return Outcome::Output;
                                    }
                                }
                            });
                            arms.push(quote! {
                                if __p == #cur_pc {
                                    #span_stmt
                                    #bind
                                    #nest_stmt
                                    #merge_td
                                    #deliver
                                    #cc
                                    continue 'walk;
                                }
                            });
                        }
                    }
                    op_idx += 1;
                }
                Op::TailJump { nt, follow } => {
                    let cur_pc = *pc_counter;
                    *pc_counter = cur_pc + 1;
                    let f_init = self.follow_arg_for_callee(nt, follow, caller_follow);
                    let active_f = if self.takes_follow[nt as usize] {
                        FollowExpr::Dyn(quote! { __nf })
                    } else if let Some(bits) = &self.const_follow[nt as usize] {
                        FollowExpr::Static(bits.clone())
                    } else {
                        FollowExpr::Static(vec![0u64; self.ir.mask_words])
                    };
                    let bind_nf = f_init.as_ref().map(|e| quote! { let __nf = #e; });
                    let save_td = need_td.then(|| {
                        let dv = Self::deep_var(active[0].slot);
                        used_fields.entry(dv.to_string()).or_insert_with(|| quote! { u32 });
                        quote! { *cur_tail_deep = (*cur_tail_deep).max(*#dv); }
                    });
                    let need_ret = self.needs_pending_ret(nt);
                    let shift = make_shift(quote! { __k });
                    let disp = self.emit_nt_dispatch(
                        nt,
                        quote! { __k },
                        &active_f,
                        quote! { *pos = __pos; *pc = #cur_pc; return Outcome::Refused; },
                        |next_r, is_empty| {
                            // Inline empty or 1-token eager commit-free TailJump targets!
                            if is_empty && !self.rule_is_commit[next_r as usize] {
                                let span_stmt = self.rule_needs_began[next_r as usize].then(|| {
                                    quote! { let span = __parso_walk_span_of(#spans_expr, __pos as u32, __pos as u32); }
                                });
                                let call = self.emit_value(next_r, &[])?;
                                let (nest_stmt, deep_expr) = self.sess_nesting_check_at(next_r, quote! { 0u32 }, quote! { __pos }, &spans_expr);
                                let bind = if !self.is_silent_nt(nt) {
                                    quote! { let __out = match #call { ::core::result::Result::Ok(v) => v, ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *pc = #cur_pc; return Outcome::Finding; } }; }
                                } else {
                                    quote! { if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *pc = #cur_pc; return Outcome::Finding; } }
                                };
                                let merge_td = need_td.then(|| quote! { let __d = (*cur_tail_deep).max(#deep_expr); *cur_tail_deep = 0; });
                                let d_val = if need_td { quote! { __d } } else { deep_expr };
                                let wrapped = wrap_val(nt, quote! { __out });
                                let set_pending = need_ret.then(|| quote! { *pending_ret = ::core::option::Option::Some((#wrapped, __d_val)); });
                                return Ok(quote! {
                                    #span_stmt
                                    #bind
                                    #nest_stmt
                                    #merge_td
                                    let __d_val = #d_val;
                                    #pop_self
                                    #set_pending
                                    continue 'walk;
                                });
                            }
                            if self.is_single_token_eager_rule(next_r) && !self.rule_is_commit[next_r as usize] {
                                let payload = self.model.carries(&self.syms_of[next_r as usize][0]);
                                let get_txt = payload.then(|| quote! { let __st_txt: &'i Text = __parso_text_at(input, #spans_expr, __at); });
                                let taken = if payload { vec![quote! { __st_txt }] } else { Vec::new() };
                                let span_stmt = self.rule_needs_began[next_r as usize].then(|| quote! { let span = __parso_walk_span_of(#spans_expr, __at as u32, __at as u32 + 1); });
                                let call = self.emit_value(next_r, &taken)?;
                                let (nest_stmt, deep_expr) = self.sess_nesting_check_at(next_r, quote! { 0u32 }, quote! { __at + 1 }, &spans_expr);
                                let bind = if !self.is_silent_nt(nt) {
                                    quote! { let __out = match #call { ::core::result::Result::Ok(v) => v, ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *pc = #cur_pc; return Outcome::Finding; } }; }
                                } else {
                                    quote! { if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *pc = #cur_pc; return Outcome::Finding; } }
                                };
                                let merge_td = need_td.then(|| quote! { let __d = (*cur_tail_deep).max(#deep_expr); *cur_tail_deep = 0; });
                                let d_val = if need_td { quote! { __d } } else { deep_expr };
                                let wrapped = wrap_val(nt, quote! { __out });
                                let set_pending = need_ret.then(|| quote! { *pending_ret = ::core::option::Option::Some((#wrapped, __d_val)); });
                                return Ok(quote! {
                                    #shift
                                    #get_txt
                                    #span_stmt
                                    #bind
                                    #nest_stmt
                                    #merge_td
                                    let __d_val = #d_val;
                                    #pop_self
                                    #set_pending
                                    continue 'walk;
                                });
                            }
                            let mk = format_ident!("__mk_r_{next_r}");
                            let f_arg = self.takes_follow[nt as usize].then(|| quote! { , __nf });
                            let rep = replace_self(quote! { SessFrame::#mk(__pos as u32 #f_arg) });
                            Ok(quote! {
                                #rep
                                continue 'walk;
                            })
                        },
                    )?;
                    arms.push(quote! {
                        if __p == #cur_pc {
                            if __la == __NEED { *pos = __pos; *pc = #cur_pc; return Outcome::NeedInput; }
                            let __k = __la as u8;
                            #bind_nf
                            #save_td
                            #disp
                        }
                    });
                    op_idx += 1;
                }
                Op::PushFrame { frame_id, target_nt, follow } => {
                    let cur_pc = *pc_counter;
                    let fp = &self.ir.frames[frame_id as usize];
                    let rule_slot_base = active[0].slot;
                    let shifted_r_ops: Vec<Op> = self
                        .frame_resume_ops(frame_id)
                        .iter()
                        .map(|&op| Self::shift_op_slots(op, rule_slot_base))
                        .collect();
                    let cur_pr = PendingResume {
                        ops: shifted_r_ops,
                        active: active.clone(),
                        child_nt: target_nt,
                        child_parent_slot: fp.child_parent_slot + rule_slot_base,
                        follow: caller_follow.cloned(),
                        follow_var: caller_follow_var.cloned(),
                        takes_follow: caller_takes_follow,
                        sep_seeded_rule: None,
                    };
                    let mut all_pending = pending.to_vec();
                    let cur_max = Self::max_slot_in_ops(&cur_pr.ops, active.iter().map(|a| a.slot).max().unwrap_or(0));
                    let child_slot_base = next_slot.max(cur_max + 1);
                    all_pending.push(cur_pr);

                    let fe = self.follow_expr(follow, caller_follow);
                    let f_set_target = self.follow_arg_for_callee(target_nt, follow, caller_follow);
                    let rec_opt = self.single_chainable_rec_rule(target_nt);
                    let already_held = all_pending
                        .iter()
                        .any(|pr| pr.active.iter().any(|ar| self.model.lhs(ar.rule) == target_nt));
                    let can_chain = false;
                    let _ = (chain_depth, sc_state.extra_conts.len(), &rec_opt, already_held);

                    if can_chain {
                        let rec_r = rec_opt.expect("checked");
                        *pc_counter = cur_pc + 1;
                        let mut branch_blocks = Vec::new();
                        let mut branch_slot_cursor = child_slot_base;
                        let disp = self.emit_nt_dispatch(
                            target_nt,
                            quote! { __k },
                            &fe,
                            quote! { *pos = __pos; *pc = #cur_pc; return Outcome::Refused; },
                            |target_r, _is_empty| {
                                let b_start = *pc_counter;
                                let raw_ops = self.rule_ops(target_r);
                                // Pick a slot base that has no field-type collision with
                                // sibling branches already emitted into `used_fields`.
                                let mut b_slot_base = child_slot_base;
                                loop {
                                    let probe: Vec<Op> = raw_ops[1..]
                                        .iter()
                                        .map(|&op| Self::shift_op_slots(op, b_slot_base))
                                        .collect();
                                    let conflict = self.ops_have_field_conflict(target_r, &probe, b_slot_base, used_fields);
                                    if !conflict {
                                        break;
                                    }
                                    let used_max = Self::max_slot_in_ops(&probe, b_slot_base);
                                    branch_slot_cursor = branch_slot_cursor.max(used_max + 1);
                                    b_slot_base = branch_slot_cursor;
                                }
                                let shifted: Vec<Op> = raw_ops[1..]
                                    .iter()
                                    .map(|&op| Self::shift_op_slots(op, b_slot_base))
                                    .collect();
                                let rec_next = branch_slot_cursor.max(Self::max_slot_in_ops(&shifted, b_slot_base) + 1);
                                if target_r == rec_r {
                                    let mut prefix = TokenStream2::new();
                                    if self.rule_needs_began[target_r as usize] {
                                        let bv = Self::began_var(b_slot_base);
                                        used_fields.entry(bv.to_string()).or_insert_with(|| quote! { u32 });
                                        prefix.extend(quote! { *#bv = __pos as u32; });
                                    }
                                    if self.nesting.is_some() {
                                        let dv = Self::deep_var(b_slot_base);
                                        used_fields.entry(dv.to_string()).or_insert_with(|| quote! { u32 });
                                        prefix.extend(quote! { *#dv = 0u32; });
                                    }
                                    let (cf_opt, cf_var, cf_takes) = if self.takes_follow[target_nt as usize] {
                                        let fv = format_ident!("__cf_{b_slot_base}");
                                        used_fields.entry(fv.to_string()).or_insert_with(|| self.follow_ty.clone());
                                        let fe_init = f_set_target.as_ref().expect("target follow");
                                        prefix.extend(quote! { *#fv = #fe_init; });
                                        (Some(FollowExpr::Dyn(quote! { (*#fv) })), Some(fv), true)
                                    } else {
                                        (self.const_follow[target_nt as usize].clone().map(FollowExpr::Static), None, false)
                                    };
                                    let inner = self.emit_sess_ops_inner(
                                        &shifted,
                                        vec![ActiveRule { rule: target_r, next_sym: 0, slot: b_slot_base }],
                                        pc_counter,
                                        used_fields,
                                        cf_opt.as_ref(),
                                        cf_var.as_ref(),
                                        cf_takes,
                                        true,
                                        &all_pending,
                                        rec_next,
                                        chain_depth + 1,
                                        sc_state,
                                        make_push_nt,
                                        push_code_for_call,
                                        wrap_val,
                                        unwrap_val,
                                    )?;
                                    let b_end = *pc_counter;
                                    branch_blocks.push(quote! {
                                        if __p >= #b_start && __p < #b_end {
                                            #inner
                                        }
                                    });
                                    Ok(quote! {
                                        #prefix
                                        __p = #b_start;
                                    })
                                } else {
                                    // Direct target rule: run inline, then inline resume chain!
                                    let mut prefix = TokenStream2::new();
                                    if self.rule_needs_began[target_r as usize] {
                                        let bv = Self::began_var(b_slot_base);
                                        used_fields.entry(bv.to_string()).or_insert_with(|| quote! { u32 });
                                        prefix.extend(quote! { *#bv = __pos as u32; });
                                    }
                                    if self.nesting.is_some() {
                                        let dv = Self::deep_var(b_slot_base);
                                        used_fields.entry(dv.to_string()).or_insert_with(|| quote! { u32 });
                                        prefix.extend(quote! { *#dv = 0u32; });
                                    }
                                    let inner = self.emit_sess_ops_inner(
                                        &shifted,
                                        vec![ActiveRule { rule: target_r, next_sym: 0, slot: b_slot_base }],
                                        pc_counter,
                                        used_fields,
                                        Some(&fe),
                                        None,
                                        false,
                                        true,
                                        &all_pending,
                                        rec_next,
                                        chain_depth,
                                        sc_state,
                                        make_push_nt,
                                        push_code_for_call,
                                        wrap_val,
                                        unwrap_val,
                                    )?;
                                    let b_end = *pc_counter;
                                    branch_blocks.push(quote! {
                                        if __p >= #b_start && __p < #b_end {
                                            #inner
                                        }
                                    });
                                    Ok(quote! {
                                        #prefix
                                        __p = #b_start;
                                    })
                                }
                            },
                        )?;
                        arms.push(quote! {
                            if __p == #cur_pc {
                                if __la == __NEED { *pos = __pos; *pc = #cur_pc; return Outcome::NeedInput; }
                                let __k = __la as u8;
                                #disp
                            }
                            #(#branch_blocks)*
                        });
                        return Ok(quote! { #(#arms)* });
                    }

                    // Non-chained PushFrame: reuse `F{frame_id}` at slot 0, or allocate `SC{cid}`.
                    *pc_counter = cur_pc + 1;
                    let reuse_f = all_pending.len() == 1
                        && all_pending[0].active[0].slot == 0
                        && (!all_pending[0].takes_follow
                            || all_pending[0].follow_var.as_ref().is_some_and(|v| v == "follow"));
                    let (cont_mk, make_set_c) = if reuse_f {
                        let fslots = self.ir.frame_slots(frame_id);
                        let mk = format_ident!("__mk_f_{frame_id}");
                        let mut seen = BTreeSet::new();
                        let mut args_fn = |init_pc: u16| -> TokenStream2 {
                            let mut args = vec![quote! { #init_pc }];
                            seen.clear();
                            for fs in fslots.iter() {
                                if self.rule_needs_began[fs.rule as usize] {
                                    let bv = Self::began_var(fs.slot);
                                    if seen.insert(bv.to_string()) {
                                        args.push(quote! { *#bv });
                                    }
                                }
                                if self.nesting.is_some() {
                                    let dv = Self::deep_var(fs.slot);
                                    if seen.insert(dv.to_string()) {
                                        args.push(quote! { *#dv });
                                    }
                                }
                                let syms = &self.syms_of[fs.rule as usize];
                                for (d, _, _) in &self.carriers_of[fs.rule as usize] {
                                    if *d < fs.dot as usize && !self.model.is_silent(&syms[*d]) {
                                        let sv = Self::slot_var(fs.slot, *d);
                                        if seen.insert(sv.to_string()) {
                                            args.push(quote! { #sv.take() });
                                        }
                                    }
                                }
                            }
                            if self.frame_takes_follow[frame_id as usize] {
                                args.push(quote! { *follow });
                            }
                            if need_td {
                                args.push(quote! { *cur_tail_deep });
                            }
                            quote! { SessFrame::#mk(#(#args),*) }
                        };
                        let fvar = format_ident!("F{frame_id}");
                        let last_fs = *fslots.last().expect("slot");
                        let cvar = Self::slot_var(last_fs.slot, last_fs.dot as usize);
                        let pdv = Self::deep_var(last_fs.slot);
                        let set_c = {
                            let cv_set = (!self.is_silent_nt(target_nt)).then(|| quote! { *#cvar = ::core::option::Option::Some(__ev); });
                            let dv_set = self.nesting.map(|_| quote! { *#pdv = (*#pdv).max(__ed); });
                            if cv_set.is_some() || dv_set.is_some() {
                                let mut pats = Vec::new();
                                if cv_set.is_some() { pats.push(quote! { #cvar }); }
                                if dv_set.is_some() { pats.push(quote! { #pdv }); }
                                Some(quote! {
                                    if let SessFrame::#fvar { #(#pats,)* .. } = frames.last_mut().expect("frame") {
                                        #cv_set
                                        #dv_set
                                    }
                                })
                            } else {
                                None
                            }
                        };
                        ((args_fn(0), args_fn(1)), set_c)
                    } else {
                        let mut seen = BTreeSet::new();
                        let mut saved_slots: Vec<(Ident, TokenStream2)> = Vec::new();
                        let mut saved_follows: Vec<Ident> = Vec::new();
                        let mut arg_exprs_0 = vec![quote! { 0u16 }];
                        let mut arg_exprs_1 = vec![quote! { 1u16 }];
                        for pr in &all_pending {
                            for ar in &pr.active {
                                if self.rule_needs_began[ar.rule as usize] {
                                    let bv = Self::began_var(ar.slot);
                                    if seen.insert(bv.to_string()) {
                                        used_fields.entry(bv.to_string()).or_insert_with(|| quote! { u32 });
                                        saved_slots.push((bv.clone(), quote! { u32 }));
                                        arg_exprs_0.push(quote! { *#bv });
                                        arg_exprs_1.push(quote! { *#bv });
                                    }
                                }
                                if self.nesting.is_some() {
                                    let dv = Self::deep_var(ar.slot);
                                    if seen.insert(dv.to_string()) {
                                        used_fields.entry(dv.to_string()).or_insert_with(|| quote! { u32 });
                                        saved_slots.push((dv.clone(), quote! { u32 }));
                                        arg_exprs_0.push(quote! { *#dv });
                                        arg_exprs_1.push(quote! { *#dv });
                                    }
                                }
                                let syms = &self.syms_of[ar.rule as usize];
                                for (d, ty, _) in &self.carriers_of[ar.rule as usize] {
                                    if *d < ar.next_sym && !self.model.is_silent(&syms[*d]) {
                                        let sv = Self::slot_var(ar.slot, *d);
                                        if seen.insert(sv.to_string()) {
                                            used_fields.entry(sv.to_string()).or_insert_with(|| quote! { ::core::option::Option<#ty> });
                                            saved_slots.push((sv.clone(), quote! { ::core::option::Option<#ty> }));
                                            arg_exprs_0.push(quote! { #sv.take() });
                                            arg_exprs_1.push(quote! { #sv.take() });
                                        }
                                    }
                                }
                            }
                            if pr.takes_follow
                                && let Some(ref fv) = pr.follow_var
                                && seen.insert(fv.to_string())
                            {
                                used_fields.entry(fv.to_string()).or_insert_with(|| self.follow_ty.clone());
                                saved_follows.push(fv.clone());
                                arg_exprs_0.push(quote! { *#fv });
                                arg_exprs_1.push(quote! { *#fv });
                            }
                        }
                        if need_td {
                            arg_exprs_0.push(quote! { *cur_tail_deep });
                            arg_exprs_1.push(quote! { *cur_tail_deep });
                        }
                        let cid = *sc_state.next_sc_id;
                        *sc_state.next_sc_id += 1;
                        let mk = format_ident!("__mk_sc_{cid}");
                        let fvar = format_ident!("SC{cid}");
                        let last_pr = all_pending.last().expect("pending");
                        let last_ar = last_pr.active.last().expect("inner");
                        let cvar = Self::slot_var(last_ar.slot, last_ar.next_sym);
                        let pdv = Self::deep_var(last_pr.child_parent_slot);
                        sc_state.extra_conts.push(SessExtraCont {
                            id: cid,
                            saved_slots,
                            saved_follows,
                            pending_resumes: all_pending.clone(),
                            next_slot: child_slot_base,
                        });
                        let set_c = {
                            let cv_set = (!self.is_silent_nt(target_nt)).then(|| quote! { *#cvar = ::core::option::Option::Some(__ev); });
                            let dv_set = self.nesting.map(|_| quote! { *#pdv = (*#pdv).max(__ed); });
                            if cv_set.is_some() || dv_set.is_some() {
                                let mut pats = Vec::new();
                                if cv_set.is_some() { pats.push(quote! { #cvar }); }
                                if dv_set.is_some() { pats.push(quote! { #pdv }); }
                                Some(quote! {
                                    if let SessFrame::#fvar { #(#pats,)* .. } = frames.last_mut().expect("frame") {
                                        #cv_set
                                        #dv_set
                                    }
                                })
                            } else {
                                None
                            }
                        };
                        ((quote! { SessFrame::#mk(#(#arg_exprs_0),*) }, quote! { SessFrame::#mk(#(#arg_exprs_1),*) }), set_c)
                    };
                    let (cont0, cont1) = cont_mk;
                    let shift = make_shift(quote! { __k });
                    let disp = self.emit_nt_dispatch(
                        target_nt,
                        quote! { __k },
                        &fe,
                        quote! { *pos = __pos; *pc = #cur_pc; return Outcome::Refused; },
                        |target_r, is_empty| {
                            if is_empty {
                                let span_stmt = self.rule_needs_began[target_r as usize].then(|| {
                                    quote! { let span = __parso_walk_span_of(#spans_expr, __pos as u32, __pos as u32); }
                                });
                                let call = self.emit_value(target_r, &[])?;
                                let (nest_stmt, ed_expr) = self.sess_nesting_check_at(target_r, quote! { 0u32 }, quote! { __pos }, &spans_expr);
                                let ed_bind = self.nesting.map(|_| quote! { let __ed = #ed_expr; });
                                let bind = if self.is_silent_nt(target_nt) {
                                    quote! { if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *pc = #cur_pc; return Outcome::Finding; } }
                                } else {
                                    quote! { let __ev = match #call { ::core::result::Result::Ok(v) => v, ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *pc = #cur_pc; return Outcome::Finding; } }; }
                                };
                                let cc = self.rule_is_commit[target_r as usize].then(|| {
                                    quote! {
                                        committed.push(__pos as u32);
                                        __budget -= 1;
                                        if __budget == 0 {
                                            *pos = __pos;
                                            *pending = true;
                                            return Outcome::Output;
                                        }
                                    }
                                });
                                let rep = replace_self(quote! { __nf });
                                Ok(quote! {
                                    #span_stmt
                                    #bind
                                    #nest_stmt
                                    #ed_bind
                                    let __nf = #cont1;
                                    #rep
                                    #make_set_c
                                    #cc
                                    continue 'walk;
                                })
                            } else if self.is_single_token_eager_rule(target_r) {
                                let payload = self.model.carries(&self.syms_of[target_r as usize][0]);
                                let get_txt = payload.then(|| {
                                    quote! { let __st_txt: &'i Text = __parso_text_at(input, #spans_expr, __at); }
                                });
                                let taken = if payload { vec![quote! { __st_txt }] } else { Vec::new() };
                                let span_stmt = self.rule_needs_began[target_r as usize].then(|| {
                                    quote! { let span = __parso_walk_span_of(#spans_expr, __at as u32, __at as u32 + 1); }
                                });
                                let call = self.emit_value(target_r, &taken)?;
                                let (nest_stmt, ed_expr) = self.sess_nesting_check_at(target_r, quote! { 0u32 }, quote! { __at + 1 }, &spans_expr);
                                let ed_bind = self.nesting.map(|_| quote! { let __ed = #ed_expr; });
                                let bind = if self.is_silent_nt(target_nt) {
                                    quote! { if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *pc = #cur_pc; return Outcome::Finding; } }
                                } else {
                                    quote! { let __ev = match #call { ::core::result::Result::Ok(v) => v, ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *pc = #cur_pc; return Outcome::Finding; } }; }
                                };
                                let cc = self.rule_is_commit[target_r as usize].then(|| {
                                    quote! {
                                        committed.push(__pos as u32);
                                        __budget -= 1;
                                        if __budget == 0 {
                                            *pos = __pos;
                                            *pending = true;
                                            return Outcome::Output;
                                        }
                                    }
                                });
                                let rep = replace_self(quote! { __nf });
                                Ok(quote! {
                                    #shift
                                    #get_txt
                                    #span_stmt
                                    #bind
                                    #nest_stmt
                                    #ed_bind
                                    let __nf = #cont1;
                                    #rep
                                    #make_set_c
                                    #cc
                                    continue 'walk;
                                })
                            } else {
                                let reset_td = need_td.then(|| quote! { *cur_tail_deep = 0; });
                                let mk = format_ident!("__mk_r_{target_r}");
                                let f_arg = f_set_target.as_ref().map(|e| quote! { , #e });
                                let child_init = quote! { SessFrame::#mk(__pos as u32 #f_arg) };
                                let rep = replace_self(quote! { __nf });
                                Ok(quote! {
                                    let __nf = #cont0;
                                    #rep
                                    #reset_td
                                    frames.push(#child_init);
                                    continue 'walk;
                                })
                            }
                        },
                    )?;
                    arms.push(quote! {
                        if __p == #cur_pc {
                            if __la == __NEED { *pos = __pos; *pc = #cur_pc; return Outcome::NeedInput; }
                            let __k = __la as u8;
                            #disp
                        }
                    });
                    return Ok(quote! { #(#arms)* });
                }
            }
        }
        Ok(quote! { #(#arms)* })
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_sess_tail_loop(
        &self,
        a: u32,
        is_boxed: bool,
        spans_expr: &TokenStream2,
        make_shift: &dyn Fn(TokenStream2) -> TokenStream2,
        make_push_nt: &dyn Fn(u32, Option<TokenStream2>, &TokenStream2, &TokenStream2) -> syn::Result<TokenStream2>,
        push_code_for_call: &dyn Fn(u32, FollowRef, Option<&FollowExpr>, &Ident, &Ident, u16, u16, u16, Option<&Ident>, Option<&Ident>, &TokenStream2, &dyn Fn(u32, Option<TokenStream2>, &TokenStream2, &TokenStream2) -> syn::Result<TokenStream2>) -> syn::Result<Option<TokenStream2>>,
        wrap_val: &dyn Fn(u32, TokenStream2) -> TokenStream2,
        unwrap_val: &dyn Fn(u32, TokenStream2) -> TokenStream2,
        need_td: bool,
    ) -> syn::Result<(TokenStream2, TokenStream2, Option<TokenStream2>)> {
        let fvar = format_ident!("TL{a}");
        let is_list = !self.is_silent_nt(a);
        let fields = self.sess_tail_loop_fields(a);
        let rules = self.model.rules_of[a as usize].clone();

        let active_f = if self.takes_follow[a as usize] {
            FollowExpr::Dyn(quote! { *follow })
        } else if let Some(bits) = &self.const_follow[a as usize] {
            FollowExpr::Static(bits.clone())
        } else {
            FollowExpr::Static(vec![0u64; self.ir.mask_words])
        };
        let cf_expr = if self.takes_follow[a as usize] {
            Some(FollowExpr::Dyn(quote! { (*follow) }))
        } else {
            self.const_follow[a as usize].clone().map(FollowExpr::Static)
        };
        let pc_var = format_ident!("__tl_st");
        let local_pc = format_ident!("__s");
        let td_var = format_ident!("total_deep");
        let mut st_id = 1u16;
        let mut state_arms = Vec::new();
        let mut choose_arm_map = Vec::new();
        let shift = make_shift(quote! { __k });
        let pop_tl = if !is_boxed {
            quote! {
                match frames.pop() {
                    ::core::option::Option::Some(SessFrame::#fvar { .. }) => {}
                    _ => ::core::unreachable!(),
                }
            }
        } else {
            quote! { frames.pop(); }
        };

        for &r in &rules {
            let rp = &self.ir.rules[r as usize];
            let ops = &self.ir.ops[rp.ops_start as usize..(rp.ops_start + rp.ops_len) as usize];
            let syms = &self.syms_of[r as usize];
            let is_self_tail = syms.last() == Some(&PlanSym::Nt(a));
            let limit = if is_self_tail { syms.len() - 1 } else { syms.len() };
            let entry_st = st_id;
            choose_arm_map.push((r, entry_st));
            let mut prefix_ops = Vec::new();
            let mut tail_follow = None;
            let mut need_mask = None;
            for &op in &ops[1..] {
                match op {
                    Op::Close { .. } => {}
                    Op::Need { mask_id } => need_mask = Some(mask_id),
                    Op::TailJump { follow, .. } => {
                        tail_follow = Some(follow);
                        break;
                    }
                    other => prefix_ops.push(other),
                }
            }
            let mut dot = 0usize;
            for op in prefix_ops {
                let cur_st = st_id;
                match op {
                    Op::Shift { col, payload } => {
                        let pat = self.kind_pat(col);
                        let cap = (is_list && payload && !self.model.is_silent(&syms[dot])).then(|| {
                            let fv = format_ident!("r{r}_v{dot}");
                            quote! {
                                *#fv = ::core::option::Option::Some(
                                    __parso_text_at(input, #spans_expr, __at)
                                );
                            }
                        });
                        st_id += 1;
                        state_arms.push(quote! {
                            if __s == #cur_st {
                                if __la == __NEED { *pos = __pos; *__tl_st = #cur_st; return Outcome::NeedInput; }
                                let __k = __la as u8;
                                if __k != #pat { *pos = __pos; *__tl_st = #cur_st; return Outcome::Refused; }
                                #shift
                                #cap
                                __s = #st_id;
                            }
                        });
                        dot += 1;
                    }
                    Op::LeafChild { col, payload, rule, .. } => {
                        let pat = self.kind_pat(col);
                        let lazy_m = match self.ir.rules[rule as usize].schedule {
                            ReduceSchedule::Lazy(m) => Some(m),
                            _ => None,
                        };
                        let fv = format_ident!("r{r}_v{dot}");
                        let store = is_list && self.model.carries(&syms[dot]) && !self.is_silent_nt(self.model.lhs(rule));
                        if let Some(m) = lazy_m {
                            let mid_st = st_id + 1;
                            let next_st = st_id + 2;
                            let check = self.bits_pat_check(quote! { __k }, self.mask_bits(m));
                            let get_txt = payload.then(|| quote! { let __leaf_txt: &'i Text = __parso_text_at(input, #spans_expr, *leaf_began as usize); });
                            let taken = if payload { vec![quote! { __leaf_txt }] } else { Vec::new() };
                            let span_stmt = self.rule_needs_began[rule as usize].then(|| quote! { let span = __parso_walk_span_of(#spans_expr, *leaf_began, *leaf_began + 1); });
                            let call = self.emit_value(rule, &taken)?;
                            let (nest_stmt, deep_expr) = self.sess_nesting_check_at(rule, quote! { 0u32 }, quote! { (*leaf_began + 1) as usize }, spans_expr);
                            let assign = if store {
                                quote! { *#fv = ::core::option::Option::Some(match #call { ::core::result::Result::Ok(v) => v, ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *__tl_st = #mid_st; return Outcome::Finding; } }); }
                            } else {
                                quote! { if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *__tl_st = #mid_st; return Outcome::Finding; } }
                            };
                            let merge = self.nesting.map(|_| quote! { *total_deep = (*total_deep).max(#deep_expr); });
                            let cc = self.rule_is_commit[rule as usize].then(|| quote! {
                                committed.push(__pos as u32);
                                __budget -= 1;
                                if __budget == 0 { *pos = __pos; *__tl_st = #next_st; *pending = true; return Outcome::Output; }
                            });
                            state_arms.push(quote! {
                                if __s == #cur_st {
                                    if __la == __NEED { *pos = __pos; *__tl_st = #cur_st; return Outcome::NeedInput; }
                                    let __k = __la as u8;
                                    if __k != #pat { *pos = __pos; *__tl_st = #cur_st; return Outcome::Refused; }
                                    #shift
                                    *leaf_began = __at as u32;
                                    __s = #mid_st;
                                }
                                if __s == #mid_st {
                                    if __la == __NEED { *pos = __pos; *__tl_st = #mid_st; return Outcome::NeedInput; }
                                    let __k = __la as u8;
                                    if !(#check) { *pos = __pos; *__tl_st = #mid_st; return Outcome::Refused; }
                                    #get_txt
                                    #span_stmt
                                    #assign
                                    #nest_stmt
                                    #merge
                                    __s = #next_st;
                                    #cc
                                }
                            });
                            st_id = next_st;
                        } else {
                            let next_st = st_id + 1;
                            let get_txt = payload.then(|| quote! { let __leaf_txt: &'i Text = __parso_text_at(input, #spans_expr, __at); });
                            let taken = if payload { vec![quote! { __leaf_txt }] } else { Vec::new() };
                            let span_stmt = self.rule_needs_began[rule as usize].then(|| quote! { let span = __parso_walk_span_of(#spans_expr, __at as u32, __at as u32 + 1); });
                            let call = self.emit_value(rule, &taken)?;
                            let (nest_stmt, deep_expr) = self.sess_nesting_check_at(rule, quote! { 0u32 }, quote! { __at + 1 }, spans_expr);
                            let assign = if store {
                                quote! { *#fv = ::core::option::Option::Some(match #call { ::core::result::Result::Ok(v) => v, ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *__tl_st = #cur_st; return Outcome::Finding; } }); }
                            } else {
                                quote! { if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *__tl_st = #cur_st; return Outcome::Finding; } }
                            };
                            let merge = self.nesting.map(|_| quote! { *total_deep = (*total_deep).max(#deep_expr); });
                            let cc = self.rule_is_commit[rule as usize].then(|| quote! {
                                committed.push(__pos as u32);
                                __budget -= 1;
                                if __budget == 0 { *pos = __pos; *__tl_st = #next_st; *pending = true; return Outcome::Output; }
                            });
                            state_arms.push(quote! {
                                if __s == #cur_st {
                                    if __la == __NEED { *pos = __pos; *__tl_st = #cur_st; return Outcome::NeedInput; }
                                    let __k = __la as u8;
                                    if __k != #pat { *pos = __pos; *__tl_st = #cur_st; return Outcome::Refused; }
                                    #shift
                                    #get_txt
                                    #span_stmt
                                    #assign
                                    #nest_stmt
                                    #merge
                                    __s = #next_st;
                                    #cc
                                }
                            });
                            st_id = next_st;
                        }
                        dot += 1;
                    }
                    Op::EmptyChild { rule, follow, .. } => {
                        let fe = self.follow_expr(follow, cf_expr.as_ref());
                        let check = self.follow_has_check(quote! { __k }, &fe);
                        let span_stmt = self.rule_needs_began[rule as usize].then(|| quote! { let span = __parso_walk_span_of(#spans_expr, __pos as u32, __pos as u32); });
                        let call = self.emit_value(rule, &[])?;
                        let (nest_stmt, deep_expr) = self.sess_nesting_check_at(rule, quote! { 0u32 }, quote! { __pos }, spans_expr);
                        let fv = format_ident!("r{r}_v{dot}");
                        let store = is_list && self.model.carries(&syms[dot]) && !self.is_silent_nt(self.model.lhs(rule));
                        let assign = if store {
                            quote! { *#fv = ::core::option::Option::Some(match #call { ::core::result::Result::Ok(v) => v, ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *__tl_st = #cur_st; return Outcome::Finding; } }); }
                        } else {
                            quote! { if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *__tl_st = #cur_st; return Outcome::Finding; } }
                        };
                        let merge = self.nesting.map(|_| quote! { *total_deep = (*total_deep).max(#deep_expr); });
                        st_id += 1;
                        let cc = self.rule_is_commit[rule as usize].then(|| quote! {
                            committed.push(__pos as u32);
                            __budget -= 1;
                            if __budget == 0 { *pos = __pos; *__tl_st = #st_id; *pending = true; return Outcome::Output; }
                        });
                        state_arms.push(quote! {
                            if __s == #cur_st {
                                if __la == __NEED { *pos = __pos; *__tl_st = #cur_st; return Outcome::NeedInput; }
                                let __k = __la as u8;
                                if !(#check) { *pos = __pos; *__tl_st = #cur_st; return Outcome::Refused; }
                                #span_stmt
                                #assign
                                #nest_stmt
                                #merge
                                __s = #st_id;
                                #cc
                            }
                        });
                        dot += 1;
                    }
                    Op::CallAcyclic { follow, .. }
                    | Op::CallMachine { follow, .. }
                    | Op::CallLrSubwalk { follow, .. } => {
                        let nt = match op {
                            Op::CallLrSubwalk { subwalk, .. } => self.ir.subwalk_metas[subwalk as usize].entry_nt,
                            Op::CallAcyclic { nt, .. } | Op::CallMachine { nt, .. } => nt,
                            _ => unreachable!(),
                        };
                        let recv_st = st_id + 1;
                        let next_st = st_id + 2;
                        let fv = format_ident!("r{r}_v{dot}");
                        let carries = is_list && !self.is_silent_nt(nt);
                        let save_td = need_td.then(|| quote! { tail_deep_stack.push(*cur_tail_deep); }).unwrap_or_default();
                        let dv_opt = self.nesting.map(|_| &td_var);
                        let need_ret = self.needs_pending_ret(nt);
                        let recv_arm = if need_ret {
                            let store = carries.then(|| {
                                let uw = unwrap_val(nt, quote! { __rv });
                                quote! { *#fv = ::core::option::Option::Some(#uw); }
                            });
                            let merge = self.nesting.map(|_| quote! { *total_deep = (*total_deep).max(__rd); });
                            let restore_td = need_td.then(|| quote! { *cur_tail_deep = tail_deep_stack.pop().unwrap_or(0); });
                            quote! {
                                if __s == #recv_st {
                                    let (__rv, __rd) = pending_ret.take().expect("ret");
                                    #restore_td
                                    #store
                                    #merge
                                    __s = #next_st;
                                }
                            }
                        } else {
                            let restore_td = need_td.then(|| quote! { *cur_tail_deep = tail_deep_stack.pop().unwrap_or(0); });
                            quote! {
                                if __s == #recv_st {
                                    #restore_td
                                    __s = #next_st;
                                }
                            }
                        };
                        if matches!(op, Op::CallAcyclic { .. } | Op::CallMachine { .. })
                            && let Some(fast) = push_code_for_call(
                                nt,
                                follow,
                                cf_expr.as_ref(),
                                &pc_var,
                                &local_pc,
                                cur_st,
                                recv_st,
                                next_st,
                                carries.then_some(&fv),
                                dv_opt,
                                &save_td,
                                make_push_nt,
                            )?
                        {
                            state_arms.push(fast);
                            if !self.is_single_token_eager_acyclic(nt) {
                                state_arms.push(recv_arm);
                            }
                            st_id = next_st;
                            dot += 1;
                            continue;
                        }
                        let f_init = self.follow_arg_for_callee(nt, follow, cf_expr.as_ref());
                        let on_pause = quote! { *__tl_st = #cur_st; };
                        let before_push = quote! { *__tl_st = #recv_st; #save_td };
                        let push_code = make_push_nt(nt, f_init, &on_pause, &before_push)?;
                        state_arms.push(quote! {
                            if __s == #cur_st {
                                #push_code
                                continue 'walk;
                            }
                        });
                        state_arms.push(recv_arm);
                        st_id = next_st;
                        dot += 1;
                    }
                    _ => unreachable!("unexpected op in TailLoop prefix"),
                }
            }
            let end_st = st_id;
            st_id += 1;
            if is_self_tail {
                let push_stmt = is_list.then(|| {
                    let mut taken = BTreeMap::new();
                    for (d, _, _) in &self.carriers_of[r as usize] {
                        if *d < limit && !self.model.is_silent(&syms[*d]) {
                            let fv = format_ident!("r{r}_v{d}");
                            taken.insert(*d, quote! { #fv.take().expect("item part") });
                        }
                    }
                    let item = self.emit_item_tuple(r, limit, &taken);
                    quote! { out.push(#item); }
                });
                let upd_f = tail_follow.and_then(|tf| {
                    self.follow_arg_for_callee(a, tf, cf_expr.as_ref()).map(|e| quote! { *follow = #e; })
                });
                state_arms.push(quote! {
                    if __s == #end_st {
                        #push_stmt
                        #upd_f
                        *__tl_st = 0;
                        continue 'tl;
                    }
                });
            } else {
                let need_check = need_mask.map(|m| {
                    let check = self.bits_pat_check(quote! { __k }, self.mask_bits(m));
                    quote! {
                        if __la == __NEED { *pos = __pos; *__tl_st = #end_st; return Outcome::NeedInput; }
                        let __k = __la as u8;
                        if !(#check) { *pos = __pos; *__tl_st = #end_st; return Outcome::Refused; }
                    }
                });
                let push_stmt = (is_list && !syms.is_empty()).then(|| {
                    let mut taken = BTreeMap::new();
                    for (d, _, _) in &self.carriers_of[r as usize] {
                        if *d < limit && !self.model.is_silent(&syms[*d]) {
                            let fv = format_ident!("r{r}_v{d}");
                            taken.insert(*d, quote! { #fv.take().expect("item part") });
                        }
                    }
                    let item = self.emit_item_tuple(r, limit, &taken);
                    quote! { out.push(#item); }
                });
                let deep_v = if self.nesting.is_some() { quote! { *total_deep } } else { quote! { 0u32 } };
                let ret_val = if is_list {
                    quote! { let __res = ::core::mem::take(out); }
                } else {
                    quote! { let __res = (); }
                };
                let wrapped = wrap_val(a, quote! { __res });
                let set_pending = self.needs_pending_ret(a).then(|| {
                    quote! { *pending_ret = ::core::option::Option::Some((#wrapped, __d)); }
                });
                state_arms.push(quote! {
                    if __s == #end_st {
                        #need_check
                        #push_stmt
                        #ret_val
                        let __d = #deep_v;
                        #pop_tl
                        #set_pending
                        continue 'walk;
                    }
                });
            }
        }

        let disp = self.emit_nt_dispatch(
            a,
            quote! { __k },
            &active_f,
            quote! { *pos = __pos; *__tl_st = 0; return Outcome::Refused; },
            |r, _is_empty| {
                let st = choose_arm_map.iter().find(|&&(rr, _)| rr == r).expect("rule state").1;
                Ok(quote! { __s = #st; })
            },
        )?;
        let fdefs: Vec<_> = fields.iter().map(|(n, t)| quote! { #n: #t, }).collect();
        let fpat: Vec<_> = fields.iter().map(|(n, _)| {
            if n == "state" {
                quote! { state: __tl_st, }
            } else {
                quote! { #n, }
            }
        }).collect();
        let body = quote! {
            'tl: loop {
                let mut __s = *__tl_st;
                if __s == 0 {
                    if __la == __NEED { *pos = __pos; *__tl_st = 0; return Outcome::NeedInput; }
                    let __k = __la as u8;
                    #disp
                }
                #(#state_arms)*
                ::core::unreachable!("tail loop state");
            }
        };
        if is_boxed {
            let bvar = format_ident!("SessBox_TL{a}");
            let bstruct = quote! {
                #[allow(dead_code, non_snake_case, non_camel_case_types)]
                struct #bvar<'i, S: Semantics<'i>> { #(#fdefs)* _pd: ::core::marker::PhantomData<(&'i (), S)>, }
            };
            let fdef = quote! { #fvar(::std::boxed::Box<#bvar<'i, S>>), };
            let arm = quote! {
                SessFrame::#fvar(__b) => { let #bvar { #(#fpat)* _pd: _ } = &mut **__b; #body },
            };
            Ok((fdef, arm, Some(bstruct)))
        } else {
            let fdef = quote! { #fvar { #(#fdefs)* }, };
            let arm = quote! {
                SessFrame::#fvar { #(#fpat)* } => { #body },
            };
            Ok((fdef, arm, None))
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_sess_collect_loop(
        &self,
        a: u32,
        is_boxed: bool,
        spans_expr: &TokenStream2,
        make_shift: &dyn Fn(TokenStream2) -> TokenStream2,
        make_push_nt: &dyn Fn(u32, Option<TokenStream2>, &TokenStream2, &TokenStream2) -> syn::Result<TokenStream2>,
        push_code_for_call: &dyn Fn(u32, FollowRef, Option<&FollowExpr>, &Ident, &Ident, u16, u16, u16, Option<&Ident>, Option<&Ident>, &TokenStream2, &dyn Fn(u32, Option<TokenStream2>, &TokenStream2, &TokenStream2) -> syn::Result<TokenStream2>) -> syn::Result<Option<TokenStream2>>,
        wrap_val: &dyn Fn(u32, TokenStream2) -> TokenStream2,
        unwrap_val: &dyn Fn(u32, TokenStream2) -> TokenStream2,
        need_td: bool,
    ) -> syn::Result<(TokenStream2, TokenStream2, TokenStream2, Option<TokenStream2>)> {
        let fvar = format_ident!("CL{a}");
        let cenum_name = format_ident!("SessCollect_{a}");
        let rules = self.model.rules_of[a as usize].clone();

        let mut col_variants = Vec::new();
        let mut unwind_arms = Vec::new();
        let fields = self.sess_collect_loop_fields(a);
        let active_f = if self.takes_follow[a as usize] {
            FollowExpr::Dyn(quote! { *follow })
        } else if let Some(bits) = &self.const_follow[a as usize] {
            FollowExpr::Static(bits.clone())
        } else {
            FollowExpr::Static(vec![0u64; self.ir.mask_words])
        };
        let cf_expr = if self.takes_follow[a as usize] {
            Some(FollowExpr::Dyn(quote! { (*follow) }))
        } else {
            self.const_follow[a as usize].clone().map(FollowExpr::Static)
        };
        let mut st_id = 1u16;
        let mut state_arms = Vec::new();
        let mut choose_arm_map = Vec::new();
        let unwind_st = 65000u16;
        let shift = make_shift(quote! { __k });

        for &r in &rules {
            let rp = &self.ir.rules[r as usize];
            let ops = &self.ir.ops[rp.ops_start as usize..(rp.ops_start + rp.ops_len) as usize];
            let syms = &self.syms_of[r as usize];
            let is_self_tail = syms.last() == Some(&PlanSym::Nt(a));
            let limit = if is_self_tail { syms.len() - 1 } else { syms.len() };
            let entry_st = st_id;
            choose_arm_map.push((r, entry_st));
            let mut prefix_ops = Vec::new();
            let mut tail_follow = None;
            let mut need_mask = None;
            for &op in &ops[1..] {
                match op {
                    Op::Close { .. } => {}
                    Op::Need { mask_id } => need_mask = Some(mask_id),
                    Op::TailJump { follow, .. } => {
                        tail_follow = Some(follow);
                        break;
                    }
                    other => prefix_ops.push(other),
                }
            }
            let pc_var = format_ident!("__cl_st");
            let local_pc = format_ident!("__s");
            let dv_cl = format_ident!("cur_deep");
            let mut dot = 0usize;
            for op in prefix_ops {
                let cur_st = st_id;
                match op {
                    Op::Shift { col, payload } => {
                        let pat = self.kind_pat(col);
                        let cap = (payload && !self.model.is_silent(&syms[dot])).then(|| {
                            let fv = format_ident!("r{r}_v{dot}");
                            quote! {
                                *#fv = ::core::option::Option::Some(
                                    __parso_text_at(input, #spans_expr, __at)
                                );
                            }
                        });
                        st_id += 1;
                        state_arms.push(quote! {
                            if __s == #cur_st {
                                if __la == __NEED { *pos = __pos; *__cl_st = #cur_st; return Outcome::NeedInput; }
                                let __k = __la as u8;
                                if __k != #pat { *pos = __pos; *__cl_st = #cur_st; return Outcome::Refused; }
                                #shift
                                #cap
                                __s = #st_id;
                            }
                        });
                        dot += 1;
                    }
                    Op::LeafChild { col, payload, rule, .. } => {
                        let pat = self.kind_pat(col);
                        let fv = format_ident!("r{r}_v{dot}");
                        let store = self.model.carries(&syms[dot]) && !self.is_silent_nt(self.model.lhs(rule));
                        let lazy_m = match self.ir.rules[rule as usize].schedule {
                            ReduceSchedule::Lazy(m) => Some(m),
                            _ => None,
                        };
                        if let Some(m) = lazy_m {
                            let mid_st = st_id + 1;
                            let next_st = st_id + 2;
                            let check = self.bits_pat_check(quote! { __k }, self.mask_bits(m));
                            let get_txt = payload.then(|| quote! { let __leaf_txt: &'i Text = __parso_text_at(input, #spans_expr, *leaf_began as usize); });
                            let taken = if payload { vec![quote! { __leaf_txt }] } else { Vec::new() };
                            let span_stmt = self.rule_needs_began[rule as usize].then(|| quote! { let span = __parso_walk_span_of(#spans_expr, *leaf_began, *leaf_began + 1); });
                            let call = self.emit_value(rule, &taken)?;
                            let (nest_stmt, deep_expr) = self.sess_nesting_check_at(rule, quote! { 0u32 }, quote! { (*leaf_began + 1) as usize }, spans_expr);
                            let assign = if store {
                                quote! { *#fv = ::core::option::Option::Some(match #call { ::core::result::Result::Ok(v) => v, ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *__cl_st = #mid_st; return Outcome::Finding; } }); }
                            } else {
                                quote! { if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *__cl_st = #mid_st; return Outcome::Finding; } }
                            };
                            let merge = self.nesting.map(|_| quote! { *cur_deep = (*cur_deep).max(#deep_expr); });
                            let cc = self.rule_is_commit[rule as usize].then(|| quote! {
                                committed.push(__pos as u32);
                                __budget -= 1;
                                if __budget == 0 { *pos = __pos; *__cl_st = #next_st; *pending = true; return Outcome::Output; }
                            });
                            state_arms.push(quote! {
                                if __s == #cur_st {
                                    if __la == __NEED { *pos = __pos; *__cl_st = #cur_st; return Outcome::NeedInput; }
                                    let __k = __la as u8;
                                    if __k != #pat { *pos = __pos; *__cl_st = #cur_st; return Outcome::Refused; }
                                    #shift
                                    *leaf_began = __at as u32;
                                    __s = #mid_st;
                                }
                                if __s == #mid_st {
                                    if __la == __NEED { *pos = __pos; *__cl_st = #mid_st; return Outcome::NeedInput; }
                                    let __k = __la as u8;
                                    if !(#check) { *pos = __pos; *__cl_st = #mid_st; return Outcome::Refused; }
                                    #get_txt
                                    #span_stmt
                                    #assign
                                    #nest_stmt
                                    #merge
                                    __s = #next_st;
                                    #cc
                                }
                            });
                            st_id = next_st;
                        } else {
                            let next_st = st_id + 1;
                            let get_txt = payload.then(|| quote! { let __leaf_txt: &'i Text = __parso_text_at(input, #spans_expr, __at); });
                            let taken = if payload { vec![quote! { __leaf_txt }] } else { Vec::new() };
                            let span_stmt = self.rule_needs_began[rule as usize].then(|| quote! { let span = __parso_walk_span_of(#spans_expr, __at as u32, __at as u32 + 1); });
                            let call = self.emit_value(rule, &taken)?;
                            let (nest_stmt, deep_expr) = self.sess_nesting_check_at(rule, quote! { 0u32 }, quote! { __at + 1 }, spans_expr);
                            let assign = if store {
                                quote! { *#fv = ::core::option::Option::Some(match #call { ::core::result::Result::Ok(v) => v, ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *__cl_st = #cur_st; return Outcome::Finding; } }); }
                            } else {
                                quote! { if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *__cl_st = #cur_st; return Outcome::Finding; } }
                            };
                            let merge = self.nesting.map(|_| quote! { *cur_deep = (*cur_deep).max(#deep_expr); });
                            let cc = self.rule_is_commit[rule as usize].then(|| quote! {
                                committed.push(__pos as u32);
                                __budget -= 1;
                                if __budget == 0 { *pos = __pos; *__cl_st = #next_st; *pending = true; return Outcome::Output; }
                            });
                            state_arms.push(quote! {
                                if __s == #cur_st {
                                    if __la == __NEED { *pos = __pos; *__cl_st = #cur_st; return Outcome::NeedInput; }
                                    let __k = __la as u8;
                                    if __k != #pat { *pos = __pos; *__cl_st = #cur_st; return Outcome::Refused; }
                                    #shift
                                    #get_txt
                                    #span_stmt
                                    #assign
                                    #nest_stmt
                                    #merge
                                    __s = #next_st;
                                    #cc
                                }
                            });
                            st_id = next_st;
                        }
                        dot += 1;
                    }
                    Op::EmptyChild { rule, follow, .. } => {
                        let fe = self.follow_expr(follow, cf_expr.as_ref());
                        let check = self.follow_has_check(quote! { __k }, &fe);
                        let span_stmt = self.rule_needs_began[rule as usize].then(|| quote! { let span = __parso_walk_span_of(#spans_expr, __pos as u32, __pos as u32); });
                        let call = self.emit_value(rule, &[])?;
                        let (nest_stmt, deep_expr) = self.sess_nesting_check_at(rule, quote! { 0u32 }, quote! { __pos }, spans_expr);
                        let fv = format_ident!("r{r}_v{dot}");
                        let store = self.model.carries(&syms[dot]) && !self.is_silent_nt(self.model.lhs(rule));
                        let assign = if store {
                            quote! { *#fv = ::core::option::Option::Some(match #call { ::core::result::Result::Ok(v) => v, ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *__cl_st = #cur_st; return Outcome::Finding; } }); }
                        } else {
                            quote! { if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *__cl_st = #cur_st; return Outcome::Finding; } }
                        };
                        let merge = self.nesting.map(|_| quote! { *cur_deep = (*cur_deep).max(#deep_expr); });
                        st_id += 1;
                        let cc = self.rule_is_commit[rule as usize].then(|| quote! {
                            committed.push(__pos as u32);
                            __budget -= 1;
                            if __budget == 0 { *pos = __pos; *__cl_st = #st_id; *pending = true; return Outcome::Output; }
                        });
                        state_arms.push(quote! {
                            if __s == #cur_st {
                                if __la == __NEED { *pos = __pos; *__cl_st = #cur_st; return Outcome::NeedInput; }
                                let __k = __la as u8;
                                if !(#check) { *pos = __pos; *__cl_st = #cur_st; return Outcome::Refused; }
                                #span_stmt
                                #assign
                                #nest_stmt
                                #merge
                                __s = #st_id;
                                #cc
                            }
                        });
                        dot += 1;
                    }
                    Op::CallAcyclic { follow, .. }
                    | Op::CallMachine { follow, .. }
                    | Op::CallLrSubwalk { follow, .. } => {
                        let nt = match op {
                            Op::CallLrSubwalk { subwalk, .. } => self.ir.subwalk_metas[subwalk as usize].entry_nt,
                            Op::CallAcyclic { nt, .. } | Op::CallMachine { nt, .. } => nt,
                            _ => unreachable!(),
                        };
                        let recv_st = st_id + 1;
                        let next_st = st_id + 2;
                        let fv = format_ident!("r{r}_v{dot}");
                        let carries = !self.is_silent_nt(nt);
                        let save_td = need_td.then(|| quote! { tail_deep_stack.push(*cur_tail_deep); }).unwrap_or_default();
                        let dv_opt = self.nesting.map(|_| &dv_cl);
                        let need_ret = self.needs_pending_ret(nt);
                        let recv_arm = if need_ret {
                            let store = carries.then(|| {
                                let uw = unwrap_val(nt, quote! { __rv });
                                quote! { *#fv = ::core::option::Option::Some(#uw); }
                            });
                            let merge = self.nesting.map(|_| quote! { *cur_deep = (*cur_deep).max(__rd); });
                            let restore_td = need_td.then(|| quote! { *cur_tail_deep = tail_deep_stack.pop().unwrap_or(0); });
                            quote! {
                                if __s == #recv_st {
                                    let (__rv, __rd) = pending_ret.take().expect("ret");
                                    #restore_td
                                    #store
                                    #merge
                                    __s = #next_st;
                                }
                            }
                        } else {
                            let restore_td = need_td.then(|| quote! { *cur_tail_deep = tail_deep_stack.pop().unwrap_or(0); });
                            quote! {
                                if __s == #recv_st {
                                    #restore_td
                                    __s = #next_st;
                                }
                            }
                        };
                        if matches!(op, Op::CallAcyclic { .. } | Op::CallMachine { .. })
                            && let Some(fast) = push_code_for_call(
                                nt,
                                follow,
                                cf_expr.as_ref(),
                                &pc_var,
                                &local_pc,
                                cur_st,
                                recv_st,
                                next_st,
                                carries.then_some(&fv),
                                dv_opt,
                                &save_td,
                                make_push_nt,
                            )?
                        {
                            state_arms.push(fast);
                            if !self.is_single_token_eager_acyclic(nt) {
                                state_arms.push(recv_arm);
                            }
                            st_id = next_st;
                            dot += 1;
                            continue;
                        }
                        let f_init = self.follow_arg_for_callee(nt, follow, cf_expr.as_ref());
                        let on_pause = quote! { *__cl_st = #cur_st; };
                        let before_push = quote! { *__cl_st = #recv_st; #save_td };
                        let push_code = make_push_nt(nt, f_init, &on_pause, &before_push)?;
                        state_arms.push(quote! {
                            if __s == #cur_st {
                                #push_code
                                continue 'walk;
                            }
                        });
                        state_arms.push(recv_arm);
                        st_id = next_st;
                        dot += 1;
                    }
                    _ => unreachable!("unexpected op in CollectLoop prefix"),
                }
            }
            let end_st = st_id;
            st_id += 1;
            if is_self_tail {
                let rvar = format_ident!("R{r}");
                let mut fdefs = Vec::new();
                let mut fnames = Vec::new();
                let mut finits = Vec::new();
                if self.rule_needs_began[r as usize] {
                    fdefs.push(quote! { began: u32, });
                    fnames.push(quote! { began, });
                    finits.push(quote! { began: *began, });
                }
                if self.nesting.is_some() {
                    fdefs.push(quote! { child_deep: u32, });
                    fnames.push(quote! { child_deep, });
                    finits.push(quote! { child_deep: *cur_deep, });
                }
                let mut taken = Vec::new();
                for (d, ty, _) in &self.carriers_of[r as usize] {
                    if *d < limit {
                        if !self.model.is_silent(&syms[*d]) {
                            let cv = format_ident!("v{d}");
                            let fv = format_ident!("r{r}_v{d}");
                            fdefs.push(quote! { #cv: #ty, });
                            fnames.push(quote! { #cv, });
                            finits.push(quote! { #cv: #fv.take().expect("collect part"), });
                            taken.push(quote! { #cv });
                        } else {
                            taken.push(quote! { () });
                        }
                    }
                }
                taken.push(quote! { __prev });
                col_variants.push(quote! { #rvar { #(#fdefs)* }, });
                let upd_f = tail_follow.and_then(|tf| {
                    self.follow_arg_for_callee(a, tf, cf_expr.as_ref()).map(|e| quote! { *follow = #e; })
                });
                state_arms.push(quote! {
                    if __s == #end_st {
                        items.push(#cenum_name::#rvar { #(#finits)* });
                        #upd_f
                        *__cl_st = 0;
                        continue 'cl;
                    }
                });
                let span_stmt = self.rule_needs_began[r as usize].then(|| {
                    quote! { let span = __parso_walk_span_of(#spans_expr, began, __pos as u32); }
                });
                let call = self.emit_value(r, &taken)?;
                let deep0 = if self.nesting.is_some() { quote! { (*acc_deep).max(child_deep) } } else { quote! { 0u32 } };
                let (nest_stmt, deep_expr) = self.sess_nesting_check_at(r, deep0, quote! { __pos }, spans_expr);
                let set_d = self.nesting.map(|_| quote! { *acc_deep = #deep_expr; });
                let cc = self.rule_is_commit[r as usize].then(|| quote! {
                    committed.push(__pos as u32);
                    __budget -= 1;
                    if __budget == 0 { *pos = __pos; *__cl_st = #unwind_st; *pending = true; return Outcome::Output; }
                });
                unwind_arms.push(quote! {
                    #cenum_name::#rvar { #(#fnames)* } => {
                        let __prev = acc.take().expect("collect acc");
                        #span_stmt
                        let __nv = match #call {
                            ::core::result::Result::Ok(v) => v,
                            ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *__cl_st = #unwind_st; return Outcome::Finding; }
                        };
                        #nest_stmt
                        #set_d
                        *acc = ::core::option::Option::Some(__nv);
                        #cc
                    }
                });
            } else {
                let need_check = need_mask.map(|m| {
                    let check = self.bits_pat_check(quote! { __k }, self.mask_bits(m));
                    quote! {
                        if __la == __NEED { *pos = __pos; *__cl_st = #end_st; return Outcome::NeedInput; }
                        let __k = __la as u8;
                        if !(#check) { *pos = __pos; *__cl_st = #end_st; return Outcome::Refused; }
                    }
                });
                let span_stmt = self.rule_needs_began[r as usize].then(|| {
                    quote! { let span = __parso_walk_span_of(#spans_expr, *began, __pos as u32); }
                });
                let taken: Vec<TokenStream2> = self.carriers_of[r as usize]
                    .iter()
                    .map(|(d, _, _)| {
                        if self.model.is_silent(&syms[*d]) {
                            quote! { () }
                        } else {
                            let fv = format_ident!("r{r}_v{d}");
                            quote! { #fv.take().expect("base part") }
                        }
                    })
                    .collect();
                let call = self.emit_value(r, &taken)?;
                let deep0 = if self.nesting.is_some() { quote! { *cur_deep } } else { quote! { 0u32 } };
                let (nest_stmt, deep_expr) = self.sess_nesting_check_at(r, deep0, quote! { __pos }, spans_expr);
                let set_d = self.nesting.map(|_| quote! { *acc_deep = #deep_expr; });
                let cc = self.rule_is_commit[r as usize].then(|| quote! {
                    committed.push(__pos as u32);
                    __budget -= 1;
                    if __budget == 0 { *pos = __pos; *__cl_st = #unwind_st; *pending = true; return Outcome::Output; }
                });
                state_arms.push(quote! {
                    if __s == #end_st {
                        #need_check
                        #span_stmt
                        let __bv = match #call {
                            ::core::result::Result::Ok(v) => v,
                            ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *pos = __pos; *__cl_st = #end_st; return Outcome::Finding; }
                        };
                        #nest_stmt
                        #set_d
                        *acc = ::core::option::Option::Some(__bv);
                        __s = #unwind_st;
                        #cc
                    }
                });
            }
        }

        let mut need_peek_arms = Vec::new();
        for &r in &rules {
            if self.syms_of[r as usize].last() == Some(&PlanSym::Nt(a))
                && let ReduceSchedule::Lazy(m) = self.ir.rules[r as usize].schedule
            {
                let rvar = format_ident!("R{r}");
                let check = self.bits_pat_check(quote! { __k }, self.mask_bits(m));
                need_peek_arms.push(quote! {
                    #cenum_name::#rvar { .. } => {
                        if __la == __NEED { *pos = __pos; *__cl_st = #unwind_st; return Outcome::NeedInput; }
                        let __k = __la as u8;
                        if !(#check) { *pos = __pos; *__cl_st = #unwind_st; return Outcome::Refused; }
                    }
                });
            }
        }
        let pre_pop_check = (!need_peek_arms.is_empty()).then(|| {
            quote! {
                if let ::core::option::Option::Some(__last) = items.last() {
                    match __last {
                        #(#need_peek_arms)*
                        _ => {}
                    }
                }
            }
        });

        let disp = self.emit_nt_dispatch(
            a,
            quote! { __k },
            &active_f,
            quote! { *pos = __pos; *__cl_st = 0; return Outcome::Refused; },
            |r, _is_empty| {
                let st = choose_arm_map.iter().find(|&&(rr, _)| rr == r).expect("rule state").1;
                let set_b = self.rule_needs_began[r as usize].then(|| quote! { *began = __pos as u32; });
                let set_d = self.nesting.map(|_| quote! { *cur_deep = 0; });
                Ok(quote! {
                    #set_b
                    #set_d
                    __s = #st;
                })
            },
        )?;

        let cenum = quote! {
            #[allow(dead_code, non_camel_case_types)]
            enum #cenum_name<'i, S: Semantics<'i>> {
                #(#col_variants)*
                __Never(::core::convert::Infallible, ::core::marker::PhantomData<(&'i (), S)>),
            }
        };
        let fdefs: Vec<_> = fields.iter().map(|(n, t)| quote! { #n: #t, }).collect();
        let fpat: Vec<_> = fields.iter().map(|(n, _)| {
            if n == "state" {
                quote! { state: __cl_st, }
            } else {
                quote! { #n, }
            }
        }).collect();
        let deep_v = if self.nesting.is_some() { quote! { *acc_deep } } else { quote! { 0u32 } };
        let wrapped = wrap_val(a, quote! { __res });
        let set_pending = self.needs_pending_ret(a).then(|| {
            quote! { *pending_ret = ::core::option::Option::Some((#wrapped, __d)); }
        });
        let deliver = if a == self.start {
            quote! {
                let __res = acc.take().expect("collect root");
                let __d = #deep_v;
                frames.pop();
                if frames.is_empty() {
                    *root = ::core::option::Option::Some(__res);
                } else {
                    #set_pending
                }
                continue 'walk;
            }
        } else {
            quote! {
                let __res = acc.take().expect("collect res");
                let __d = #deep_v;
                frames.pop();
                #set_pending
                continue 'walk;
            }
        };
        let body = quote! {
            'cl: loop {
                let mut __s = *__cl_st;
                if __s == 0 {
                    if __la == __NEED { *pos = __pos; *__cl_st = 0; return Outcome::NeedInput; }
                    let __k = __la as u8;
                    #disp
                }
                #(#state_arms)*
                if __s == #unwind_st {
                    while let ::core::option::Option::Some(__last_present) = items.last() {
                        let _ = __last_present;
                        #pre_pop_check
                        let __item = items.pop().expect("checked");
                        match __item {
                            #(#unwind_arms)*
                            #cenum_name::__Never(n, _) => match n {},
                        }
                    }
                    #deliver
                }
                ::core::unreachable!("collect loop state");
            }
        };
        if is_boxed {
            let bvar = format_ident!("SessBox_CL{a}");
            let bstruct = quote! {
                #[allow(dead_code, non_snake_case, non_camel_case_types)]
                struct #bvar<'i, S: Semantics<'i>> { #(#fdefs)* _pd: ::core::marker::PhantomData<(&'i (), S)>, }
            };
            let fdef = quote! { #fvar(::std::boxed::Box<#bvar<'i, S>>), };
            let arm = quote! {
                SessFrame::#fvar(__b) => { let #bvar { #(#fpat)* _pd: _ } = &mut **__b; #body },
            };
            Ok((cenum, fdef, arm, Some(bstruct)))
        } else {
            let fdef = quote! { #fvar { #(#fdefs)* }, };
            let arm = quote! {
                SessFrame::#fvar { #(#fpat)* } => { #body },
            };
            Ok((cenum, fdef, arm, None))
        }
    }

    // -----------------------------------------------------------------------
    // Direct register-resident `scc_pull_{scc}` for fast-pullable `Cyclic` SCCs
    // -----------------------------------------------------------------------

    fn scc_pull_acyclic_inlineable(&self, nt: u32, depth: usize, memo: &mut [Option<bool>]) -> bool {
        if depth >= 4
            || self.ir.nts[nt as usize].scc_kind != SccKind::Acyclic
            || self.model.rules_of[nt as usize].len() > 2
        {
            return false;
        }
        if let Some(v) = memo[nt as usize] {
            return v;
        }
        let ok = self.model.rules_of[nt as usize].iter().all(|&r| {
            let ops = self.rule_ops(r);
            ops.len() <= 16 && self.scc_pull_ops_ok(&ops[1..], depth + 1, memo)
        });
        if depth == 0 {
            memo[nt as usize] = Some(ok);
        }
        ok
    }

    fn scc_pull_ops_ok(&self, ops: &[Op], depth: usize, memo: &mut [Option<bool>]) -> bool {
        ops.iter().all(|&op| match op {
            Op::CallAcyclic { nt, .. } => match self.ir.nts[nt as usize].scc_kind {
                SccKind::Acyclic => {
                    self.is_single_token_eager_acyclic(nt)
                        || self.nt_max_tokens[nt as usize].is_some()
                        || self.scc_pull_acyclic_inlineable(nt, depth, memo)
                }
                SccKind::TailLoop => self.loop_iter_max_tokens[nt as usize].is_some(),
                _ => false,
            },
            Op::CallMachine { .. } | Op::CallLrSubwalk { .. } => false,
            Op::Begin { .. }
            | Op::Shift { .. }
            | Op::LeafChild { .. }
            | Op::EmptyChild { .. }
            | Op::Need { .. }
            | Op::Close { .. }
            | Op::TailJump { .. }
            | Op::PushFrame { .. } => true,
        })
    }

    fn compute_scc_fast_pull(&self) -> BTreeMap<u32, bool> {
        let mut out = BTreeMap::new();
        let mut memo = vec![None; self.model.n];
        for &scc in &self.cyclic_sccs {
            let mut ok = true;
            for &nt in &self.scc_nts[&scc] {
                for &r in &self.model.rules_of[nt as usize] {
                    if !self.scc_pull_ops_ok(self.rule_ops(r), 0, &mut memo) {
                        ok = false;
                        break;
                    }
                }
                if !ok {
                    break;
                }
            }
            if ok && let Some(fids) = self.scc_frames.get(&scc) {
                for &fid in fids {
                    if !self.scc_pull_ops_ok(self.frame_resume_ops(fid), 0, &mut memo) {
                        ok = false;
                        break;
                    }
                }
            }
            out.insert(scc, ok);
        }
        out
    }

    fn scc_pull_val_wrap(&self, scc: u32, nt: u32, expr: TokenStream2) -> TokenStream2 {
        if self.scc_val_nts[&scc].is_empty() {
            quote! { () }
        } else if self.is_silent_nt(nt) {
            let vty = format_ident!("SccVal_{scc}");
            quote! { #vty::Unit }
        } else {
            let vty = format_ident!("SccVal_{scc}");
            let var = format_ident!("V{nt}");
            quote! { #vty::#var(#expr) }
        }
    }

    fn scc_pull_val_unwrap(&self, scc: u32, nt: u32, expr: TokenStream2) -> TokenStream2 {
        if self.is_silent_nt(nt) {
            quote! { () }
        } else {
            let vty = format_ident!("SccVal_{scc}");
            let var = format_ident!("V{nt}");
            quote! { match #expr { #vty::#var(v) => v, _ => ::core::unreachable!("scc val") } }
        }
    }

    fn scc_nesting_check(&self, rule: u32, deep0: TokenStream2, end_expr: TokenStream2, step_ty: &Ident) -> (TokenStream2, TokenStream2) {
        let Some(limit) = self.nesting else {
            return (TokenStream2::new(), quote! { 0u32 });
        };
        let rp = &self.ir.rules[rule as usize];
        if !rp.bumps_depth {
            return (TokenStream2::new(), deep0);
        }
        let rt = self.runtime;
        let limit_us = limit as usize;
        let stmt = quote! {
            let __deep = match (#deep0).checked_add(1u32) {
                ::core::option::Option::Some(d) => d,
                ::core::option::Option::None => {
                    let __off = spans.get((#end_expr).saturating_sub(1)).map_or(input.len(), |&(from, _)| from as usize);
                    *first = ::core::option::Option::Some(Error::Syntax(#rt::error::Error::limit(__off, "nesting", #limit_us)));
                    *pos = __pos;
                    return #step_ty::Paused(Outcome::Finding);
                }
            };
            if __deep > #limit {
                let __off = spans.get((#end_expr).saturating_sub(1)).map_or(input.len(), |&(from, _)| from as usize);
                *first = ::core::option::Option::Some(Error::Syntax(#rt::error::Error::limit(__off, "nesting", #limit_us)));
                *pos = __pos;
                return #step_ty::Paused(Outcome::Finding);
            }
        };
        (stmt, quote! { __deep })
    }

    fn scc_build_cont(&self, frame_id: u32, caller_follow: Option<&FollowExpr>) -> TokenStream2 {
        let scc = self.frame_scc[frame_id as usize];
        let cty = format_ident!("SccCont_{scc}");
        let fvar = format_ident!("F{frame_id}");
        let fields = self.batch_cont_fields(frame_id);
        let inits = fields.iter().map(|(name, _, _)| {
            if name == "caller_follow" {
                let cf = match caller_follow.expect("frame takes follow") {
                    FollowExpr::Dyn(e) => e.clone(),
                    FollowExpr::Static(bits) => self.bits_literal(bits),
                };
                quote! { caller_follow: #cf, }
            } else if name == "saved_tail_deep" {
                quote! { saved_tail_deep: __td, }
            } else {
                quote! { #name, }
            }
        });
        quote! { #cty::#fvar { #(#inits)* } }
    }

    #[allow(clippy::too_many_arguments)]
    fn make_scc_cont_push(
        &self,
        scc: u32,
        frame_id: u32,
        caller_follow: Option<&FollowExpr>,
        all_pending: &[PendingResume],
        next_slot: u16,
        st: &mut SccPullState,
    ) -> TokenStream2 {
        let cty = format_ident!("SccCont_{scc}");
        if all_pending.len() == 1 && all_pending[0].active[0].slot == 0 {
            let cf = if all_pending[0].takes_follow {
                all_pending[0].follow.as_ref().or(caller_follow)
            } else {
                caller_follow
            };
            return self.scc_build_cont(frame_id, cf);
        }
        let mut seen = BTreeSet::new();
        let mut saved_slots: Vec<(Ident, TokenStream2)> = Vec::new();
        let mut saved_follows: Vec<Ident> = Vec::new();
        for pr in all_pending {
            for ar in &pr.active {
                if self.rule_needs_began[ar.rule as usize] {
                    let bv = Self::began_var(ar.slot);
                    if seen.insert(bv.to_string()) {
                        saved_slots.push((bv, quote! { u32 }));
                    }
                }
                if self.nesting.is_some() {
                    let dv = Self::deep_var(ar.slot);
                    if seen.insert(dv.to_string()) {
                        saved_slots.push((dv, quote! { u32 }));
                    }
                }
                if !self.is_silent_nt(self.model.lhs(ar.rule)) {
                    let syms = &self.syms_of[ar.rule as usize];
                    for (d, ty, _) in &self.carriers_of[ar.rule as usize] {
                        if *d < ar.next_sym && !self.model.is_silent(&syms[*d]) {
                            let sv = Self::slot_var(ar.slot, *d);
                            if seen.insert(sv.to_string()) {
                                saved_slots.push((sv, ty.clone()));
                            }
                        }
                    }
                }
            }
            if pr.takes_follow
                && let Some(ref fv) = pr.follow_var
                && seen.insert(fv.to_string())
            {
                saved_follows.push(fv.clone());
            }
        }
        let cid = st.next_cid;
        st.next_cid += 1;
        let cvar = format_ident!("C{cid}");
        let mut inits: Vec<TokenStream2> = saved_slots.iter().map(|(n, _)| quote! { #n, }).collect();
        for fv in &saved_follows {
            inits.push(quote! { #fv, });
        }
        if self.nesting.is_some() {
            inits.push(quote! { saved_tail_deep: __td, });
        }
        st.extra_conts.push(ExtraCont {
            id: cid,
            saved_slots,
            saved_follows,
            pending_resumes: all_pending.to_vec(),
            next_slot,
            list_sink: None,
        });
        quote! { #cty::#cvar { #(#inits)* } }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_scc_commit_check(
        &self,
        commit: bool,
        remaining_ops: &[Op],
        active: &[ActiveRule],
        caller_follow: Option<&FollowExpr>,
        caller_follow_var: Option<&Ident>,
        caller_takes_follow: bool,
        pending: &[PendingResume],
        next_slot: u16,
        chain_depth: usize,
        st: &mut SccPullState,
    ) -> TokenStream2 {
        if !commit {
            return TokenStream2::new();
        }
        let scc = st.scc;
        let todo_ty = format_ident!("SccTodo_{scc}");
        let step_ty = format_ident!("SccStep_{scc}");
        let save_follow = st.any_follow.then(|| quote! { *follow = __follow; });
        let save_td = self.nesting.map(|_| quote! { *cur_tail_deep = __td; });

        // Choose zero-alloc pause transition when possible.
        let pause_action = if let [Op::TailJump { nt, follow }] = remaining_ops
            && pending.is_empty()
        {
            let upd_f = self
                .follow_arg_for_callee(*nt, *follow, caller_follow)
                .map(|e| quote! { __follow = #e; });
            let upd_td = self.nesting.map(|_| {
                let dv = Self::deep_var(active[0].slot);
                quote! { __td = __td.max(#dv); }
            });
            let nt_lit = Literal::u32_unsuffixed(*nt);
            quote! {
                #upd_f
                #upd_td
                *todo = #todo_ty::EnterNt(#nt_lit);
            }
        } else if let [Op::PushFrame { frame_id, target_nt, follow }] = remaining_ops {
            let fp = &self.ir.frames[*frame_id as usize];
            let rule_slot_base = active[0].slot;
            let shifted_r_ops: Vec<Op> = self
                .frame_resume_ops(*frame_id)
                .iter()
                .map(|&op| Self::shift_op_slots(op, rule_slot_base))
                .collect();
            let cur_pr = PendingResume {
                ops: shifted_r_ops,
                active: active.to_vec(),
                child_nt: *target_nt,
                child_parent_slot: fp.child_parent_slot + rule_slot_base,
                follow: caller_follow.cloned(),
                follow_var: caller_follow_var.cloned(),
                takes_follow: caller_takes_follow,
                sep_seeded_rule: None,
            };
            let mut all_pending = pending.to_vec();
            let cur_max = Self::max_slot_in_ops(&cur_pr.ops, active.iter().map(|a| a.slot).max().unwrap_or(0));
            let child_slot_base = next_slot.max(cur_max + 1);
            all_pending.push(cur_pr);
            let cont_expr = self.make_scc_cont_push(scc, *frame_id, caller_follow, &all_pending, child_slot_base, st);
            let upd_f = self
                .follow_arg_for_callee(*target_nt, *follow, caller_follow)
                .map(|e| quote! { __follow = #e; });
            let reset_td = self.nesting.map(|_| quote! { __td = 0; });
            let nt_lit = Literal::u32_unsuffixed(*target_nt);
            quote! {
                let __cf = #cont_expr;
                conts.push(__cf);
                #upd_f
                #reset_td
                *todo = #todo_ty::EnterNt(#nt_lit);
            }
        } else {
            let mut seen = BTreeSet::new();
            let mut saved_slots: Vec<(Ident, TokenStream2)> = Vec::new();
            let mut saved_follows: Vec<Ident> = Vec::new();
            let mut record_ar = |ar: &ActiveRule| {
                if self.rule_needs_began[ar.rule as usize] {
                    let bv = Self::began_var(ar.slot);
                    if seen.insert(bv.to_string()) {
                        saved_slots.push((bv, quote! { u32 }));
                    }
                }
                if self.nesting.is_some() {
                    let dv = Self::deep_var(ar.slot);
                    if seen.insert(dv.to_string()) {
                        saved_slots.push((dv, quote! { u32 }));
                    }
                }
                if !self.is_silent_nt(self.model.lhs(ar.rule)) {
                    let syms = &self.syms_of[ar.rule as usize];
                    for (d, ty, _) in &self.carriers_of[ar.rule as usize] {
                        if *d < ar.next_sym && !self.model.is_silent(&syms[*d]) {
                            let sv = Self::slot_var(ar.slot, *d);
                            if seen.insert(sv.to_string()) {
                                saved_slots.push((sv, ty.clone()));
                            }
                        }
                    }
                }
            };
            for ar in active {
                record_ar(ar);
            }
            for pr in pending {
                for ar in &pr.active {
                    record_ar(ar);
                }
            }
            drop(record_ar);
            if caller_takes_follow
                && let Some(fv) = caller_follow_var
                && seen.insert(fv.to_string())
            {
                saved_follows.push(fv.clone());
            }
            for pr in pending {
                if pr.takes_follow
                    && let Some(ref fv) = pr.follow_var
                    && seen.insert(fv.to_string())
                {
                    saved_follows.push(fv.clone());
                }
            }
            let pid = st.next_pid;
            st.next_pid += 1;
            let pvar = format_ident!("P{pid}");
            let is_boxed = saved_slots.len() + saved_follows.len() > 2;
            let mut inits: Vec<TokenStream2> = saved_slots.iter().map(|(n, _)| quote! { #n, }).collect();
            for fv in &saved_follows {
                inits.push(quote! { #fv, });
            }
            let make_todo = if saved_slots.is_empty() && saved_follows.is_empty() {
                quote! { #todo_ty::#pvar }
            } else if is_boxed {
                let pstruct = format_ident!("SccPause_{scc}_{pid}");
                quote! { #todo_ty::#pvar(::std::boxed::Box::new(#pstruct { #(#inits)* _pd: ::core::marker::PhantomData })) }
            } else {
                quote! { #todo_ty::#pvar { #(#inits)* } }
            };
            st.extra_pauses.push(SccPullPause {
                id: pid,
                is_boxed,
                saved_slots,
                saved_follows,
                ops: remaining_ops.to_vec(),
                active: active.to_vec(),
                caller_follow: caller_follow.cloned(),
                caller_follow_var: caller_follow_var.cloned(),
                caller_takes_follow,
                pending: pending.to_vec(),
                next_slot,
                chain_depth,
            });
            quote! { *todo = #make_todo; }
        };

        quote! {
            committed.push(__pos as u32);
            __b -= 1;
            if __b == 0 {
                *pos = __pos;
                *idx = __idx;
                *la = __la;
                *pending = true;
                #pause_action
                #save_follow
                #save_td
                return #step_ty::Paused(Outcome::Output);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_scc_ops_inner(
        &self,
        ops: &[Op],
        mut active: Vec<ActiveRule>,
        caller_follow: Option<&FollowExpr>,
        caller_follow_var: Option<&Ident>,
        caller_takes_follow: bool,
        pending: &[PendingResume],
        next_slot: u16,
        chain_depth: usize,
        emit_ctx: SccEmitCtx,
        st: &mut SccPullState,
    ) -> syn::Result<TokenStream2> {
        let rt = self.runtime;
        let scc = st.scc;
        let step_ty = format_ident!("SccStep_{scc}");
        let todo_ty = format_ident!("SccTodo_{scc}");
        let adv = quote! {
            let __at = __pos;
            __pos += 1;
            __idx += 1;
            __la = if __idx < __len {
                slice[__idx]
            } else {
                #rt::source::TK_END
            };
        };
        let mut code = TokenStream2::new();

        for op_idx in 0..ops.len() {
            let op = ops[op_idx];
            match op {
                Op::Begin { slot } => {
                    let top = *active.last().expect("active rule on Begin");
                    let PlanSym::Nt(b) = self.syms_of[top.rule as usize][top.next_sym] else {
                        unreachable!("Begin must open a single_prod NT");
                    };
                    let child_r = self.ir.nts[b as usize].single_prod.expect("single_prod");
                    if self.rule_needs_began[child_r as usize] {
                        let bv = Self::began_var(slot);
                        code.extend(quote! { let #bv = __pos as u32; });
                    }
                    if self.nesting.is_some() {
                        let dv = Self::deep_var(slot);
                        code.extend(quote! { let mut #dv = 0u32; });
                    }
                    active.push(ActiveRule { rule: child_r, next_sym: 0, slot });
                }
                Op::Shift { col, payload } => {
                    let top = active.last_mut().expect("active rule");
                    let d = top.next_sym;
                    let pat = self.kind_pat(col);
                    code.extend(quote! {
                        if __la != #pat { *pos = __pos; return #step_ty::Paused(Outcome::Refused); }
                        #adv
                    });
                    if payload {
                        let var = Self::slot_var(top.slot, d);
                        code.extend(quote! {
                            let #var: &'i Text = __parso_text_at(input, spans, __at);
                        });
                    }
                    top.next_sym += 1;
                }
                Op::LeafChild { col, payload, rule, parent_slot } => {
                    let top = active.last_mut().expect("active rule");
                    let d = top.next_sym;
                    let pat = self.kind_pat(col);
                    let need_span = self.rule_needs_began[rule as usize];
                    code.extend(quote! {
                        if __la != #pat { *pos = __pos; return #step_ty::Paused(Outcome::Refused); }
                        #adv
                    });
                    if let ReduceSchedule::Lazy(m) = self.ir.rules[rule as usize].schedule {
                        let check = self.bits_pat_check(quote! { __la }, self.mask_bits(m));
                        code.extend(quote! {
                            if !(#check) { *pos = __pos; return #step_ty::Paused(Outcome::Refused); }
                        });
                    }
                    let mut taken = Vec::new();
                    if payload {
                        code.extend(quote! { let __leaf_txt: &'i Text = __parso_text_at(input, spans, __at); });
                        taken.push(quote! { __leaf_txt });
                    }
                    if need_span {
                        code.extend(quote! { let span = __parso_walk_span_of(spans, __at as u32, __at as u32 + 1); });
                    }
                    let call = self.emit_value(rule, &taken)?;
                    let var = Self::slot_var(top.slot, d);
                    let carries = self.model.carries(&self.syms_of[top.rule as usize][d]);
                    let (nest_stmt, deep_expr) = self.scc_nesting_check(rule, quote! { 0u32 }, quote! { __at + 1 }, &step_ty);
                    if carries && !self.is_silent_nt(self.model.lhs(rule)) {
                        code.extend(quote! {
                            let #var = match #call {
                                ::core::result::Result::Ok(v) => v,
                                ::core::result::Result::Err(e) => {
                                    *first = ::core::option::Option::Some(Error::Semantic(e));
                                    *pos = __pos;
                                    return #step_ty::Paused(Outcome::Finding);
                                }
                            };
                        });
                    } else {
                        code.extend(quote! {
                            if let ::core::result::Result::Err(e) = #call {
                                *first = ::core::option::Option::Some(Error::Semantic(e));
                                *pos = __pos;
                                return #step_ty::Paused(Outcome::Finding);
                            }
                        });
                    }
                    code.extend(nest_stmt);
                    if self.nesting.is_some() {
                        let pdv = Self::deep_var(parent_slot);
                        code.extend(quote! { #pdv = #pdv.max(#deep_expr); });
                    }
                    top.next_sym += 1;
                    let cc = self.emit_scc_commit_check(
                        self.rule_is_commit[rule as usize],
                        &ops[op_idx + 1..],
                        &active,
                        caller_follow,
                        caller_follow_var,
                        caller_takes_follow,
                        pending,
                        next_slot,
                        chain_depth,
                        st,
                    );
                    code.extend(cc);
                }
                Op::EmptyChild { rule, follow, parent_slot } => {
                    let top = active.last_mut().expect("active rule");
                    let d = top.next_sym;
                    let fe = self.follow_expr(follow, caller_follow);
                    let check = self.follow_has_check(quote! { __la }, &fe);
                    code.extend(quote! {
                        if !(#check) { *pos = __pos; return #step_ty::Paused(Outcome::Refused); }
                    });
                    if self.rule_needs_began[rule as usize] {
                        code.extend(quote! { let span = __parso_walk_span_of(spans, __pos as u32, __pos as u32); });
                    }
                    let call = self.emit_value(rule, &[])?;
                    let var = Self::slot_var(top.slot, d);
                    let carries = self.model.carries(&self.syms_of[top.rule as usize][d]);
                    let (nest_stmt, deep_expr) = self.scc_nesting_check(rule, quote! { 0u32 }, quote! { __pos }, &step_ty);
                    if carries && !self.is_silent_nt(self.model.lhs(rule)) {
                        code.extend(quote! {
                            let #var = match #call {
                                ::core::result::Result::Ok(v) => v,
                                ::core::result::Result::Err(e) => {
                                    *first = ::core::option::Option::Some(Error::Semantic(e));
                                    *pos = __pos;
                                    return #step_ty::Paused(Outcome::Finding);
                                }
                            };
                        });
                    } else {
                        code.extend(quote! {
                            if let ::core::result::Result::Err(e) = #call {
                                *first = ::core::option::Option::Some(Error::Semantic(e));
                                *pos = __pos;
                                return #step_ty::Paused(Outcome::Finding);
                            }
                        });
                    }
                    code.extend(nest_stmt);
                    if self.nesting.is_some() {
                        let pdv = Self::deep_var(parent_slot);
                        code.extend(quote! { #pdv = #pdv.max(#deep_expr); });
                    }
                    top.next_sym += 1;
                    let cc = self.emit_scc_commit_check(
                        self.rule_is_commit[rule as usize],
                        &ops[op_idx + 1..],
                        &active,
                        caller_follow,
                        caller_follow_var,
                        caller_takes_follow,
                        pending,
                        next_slot,
                        chain_depth,
                        st,
                    );
                    code.extend(cc);
                }
                Op::CallAcyclic { nt, follow, parent_slot } => {
                    let top = active.last_mut().expect("active rule");
                    let d = top.next_sym;
                    let var = Self::slot_var(top.slot, d);
                    match self.ir.nts[nt as usize].scc_kind {
                        SccKind::TailLoop => {
                            let is_list = !self.is_silent_nt(nt);
                            let ffn = format_ident!("__parso_fast_tl_{nt}");
                            let f_init = self.follow_arg_for_callee(nt, follow, caller_follow);
                            let f_var_init = self.takes_follow[nt as usize].then(|| {
                                let e = f_init.as_ref().expect("follow init");
                                quote! { let mut __tlf = #e; }
                            });
                            let f_pass = self.takes_follow[nt as usize].then(|| quote! { , &mut __tlf });
                            let out_init = is_list.then(|| quote! { let mut __tlo = ::std::vec::Vec::new(); });
                            let out_pass = is_list.then(|| quote! { , &mut __tlo });
                            let td_init = self.nesting.map(|_| quote! { let mut __tld = 0u32; });
                            let td_pass = self.nesting.map(|_| quote! { , &mut __tld });
                            let store = is_list.then(|| quote! { let #var = __tlo; });
                            let merge = self.nesting.map(|_| {
                                let pdv = Self::deep_var(parent_slot);
                                quote! { #pdv = #pdv.max(__tld); }
                            });
                            code.extend(quote! {
                                #out_init
                                #f_var_init
                                #td_init
                                let mut __no_told: ::core::option::Option<fn(&mut S, u8, u32)> = ::core::option::Option::None;
                                let mut __la16 = __la as u16;
                                let __tl_res = Self::#ffn(input, spans, slice, true, &mut __pos, &mut __idx, &mut __la16, state, first, &mut __no_told #out_pass #td_pass #f_pass);
                                __la = __la16 as u8;
                                match __tl_res {
                                    ::core::result::Result::Ok(_done) => {}
                                    ::core::result::Result::Err(__is_find) => {
                                        *pos = __pos;
                                        return #step_ty::Paused(if __is_find { Outcome::Finding } else { Outcome::Refused });
                                    }
                                }
                                #store
                                #merge
                            });
                            top.next_sym += 1;
                        }
                        SccKind::Acyclic => {
                            let carries = !self.is_silent_nt(nt);
                            if self.is_single_token_eager_acyclic(nt) {
                                let active_f = self
                                    .const_follow[nt as usize]
                                    .clone()
                                    .map(FollowExpr::Static)
                                    .unwrap_or_else(|| FollowExpr::Static(vec![0u64; self.ir.mask_words]));
                                let any_commit = self.model.rules_of[nt as usize]
                                    .iter()
                                    .any(|&r| self.rule_is_commit[r as usize]);
                                let all_commit = self.model.rules_of[nt as usize]
                                    .iter()
                                    .all(|&r| self.rule_is_commit[r as usize]);
                                let mixed_commit = any_commit && !all_commit;
                                let disp = self.emit_nt_dispatch(
                                    nt,
                                    quote! { __la },
                                    &active_f,
                                    quote! { *pos = __pos; return #step_ty::Paused(Outcome::Refused); },
                                    |r, _is_empty| {
                                        let set_commit = (mixed_commit && self.rule_is_commit[r as usize])
                                            .then(|| quote! { __did_commit = true; });
                                        let payload = self.model.carries(&self.syms_of[r as usize][0]);
                                        let get_txt = payload.then(|| {
                                            quote! { let __st_txt: &'i Text = __parso_text_at(input, spans, __at); }
                                        });
                                        let taken = if payload { vec![quote! { __st_txt }] } else { Vec::new() };
                                        let span_stmt = self.rule_needs_began[r as usize].then(|| {
                                            quote! { let span = __parso_walk_span_of(spans, __at as u32, __at as u32 + 1); }
                                        });
                                        let call = self.emit_value(r, &taken)?;
                                        let (nest_stmt, deep_expr) = self.scc_nesting_check(r, quote! { 0u32 }, quote! { __at + 1 }, &step_ty);
                                        let bind = if carries {
                                            quote! {
                                                let __v = match #call {
                                                    ::core::result::Result::Ok(v) => v,
                                                    ::core::result::Result::Err(e) => {
                                                        *first = ::core::option::Option::Some(Error::Semantic(e));
                                                        *pos = __pos;
                                                        return #step_ty::Paused(Outcome::Finding);
                                                    }
                                                };
                                            }
                                        } else {
                                            quote! {
                                                if let ::core::result::Result::Err(e) = #call {
                                                    *first = ::core::option::Option::Some(Error::Semantic(e));
                                                    *pos = __pos;
                                                    return #step_ty::Paused(Outcome::Finding);
                                                }
                                            }
                                        };
                                        let merge = self.nesting.map(|_| {
                                            let pdv = Self::deep_var(parent_slot);
                                            quote! { #pdv = #pdv.max(#deep_expr); }
                                        });
                                        let ret = if carries { quote! { __v } } else { quote! { () } };
                                        Ok(quote! {
                                            #adv
                                            #get_txt
                                            #span_stmt
                                            #bind
                                            #nest_stmt
                                            #merge
                                            #set_commit
                                            #ret
                                        })
                                    },
                                )?;
                                let _ = &adv;
                                if mixed_commit {
                                    code.extend(quote! { let mut __did_commit = false; });
                                }
                                if carries {
                                    code.extend(quote! { let #var = #disp; });
                                } else {
                                    code.extend(quote! { let _ = #disp; });
                                }
                                top.next_sym += 1;
                                if any_commit {
                                    let cc = self.emit_scc_commit_check(
                                        true,
                                        &ops[op_idx + 1..],
                                        &active,
                                        caller_follow,
                                        caller_follow_var,
                                        caller_takes_follow,
                                        pending,
                                        next_slot,
                                        chain_depth,
                                        st,
                                    );
                                    if mixed_commit {
                                        code.extend(quote! { if __did_commit { #cc } });
                                    } else {
                                        code.extend(cc);
                                    }
                                }
                            } else if self.nt_max_tokens[nt as usize].is_some() {
                                let ffn = format_ident!("__parso_fast_nt_{nt}");
                                let f_pass = self.follow_arg_for_callee(nt, follow, caller_follow).map(|e| quote! { , #e });
                                let bind = match (carries, self.nesting.is_some()) {
                                    (true, true) => {
                                        let pdv = Self::deep_var(parent_slot);
                                        quote! { let (#var, __cd) = __fv; #pdv = #pdv.max(__cd); }
                                    }
                                    (true, false) => quote! { let #var = __fv; },
                                    (false, true) => {
                                        let pdv = Self::deep_var(parent_slot);
                                        quote! { let (_, __cd) = __fv; #pdv = #pdv.max(__cd); }
                                    }
                                    (false, false) => TokenStream2::new(),
                                };
                                code.extend(quote! {
                                    let mut __no_told: ::core::option::Option<fn(&mut S, u8, u32)> = ::core::option::Option::None;
                                    let mut __la16 = __la as u16;
                                    let __fv = match Self::#ffn(input, spans, slice, true, &mut __pos, &mut __idx, &mut __la16, state, first, &mut __no_told #f_pass) {
                                        ::core::result::Result::Ok(v) => { __la = __la16 as u8; v }
                                        ::core::result::Result::Err(__is_find) => {
                                            __la = __la16 as u8;
                                            *pos = __pos;
                                            return #step_ty::Paused(if __is_find { Outcome::Finding } else { Outcome::Refused });
                                        }
                                    };
                                    #bind
                                });
                                top.next_sym += 1;
                            } else {
                                let cur_pr = PendingResume {
                                    ops: ops[op_idx + 1..].to_vec(),
                                    active: active.clone(),
                                    child_nt: nt,
                                    child_parent_slot: parent_slot,
                                    follow: caller_follow.cloned(),
                                    follow_var: caller_follow_var.cloned(),
                                    takes_follow: caller_takes_follow,
                                    sep_seeded_rule: None,
                                };
                                let cur_max = Self::max_slot_in_ops(
                                    &ops[op_idx + 1..],
                                    active.iter().map(|a| a.slot).max().unwrap_or(0),
                                );
                                let child_slot_base = next_slot.max(cur_max + 1);
                                let mut all_pending = pending.to_vec();
                                all_pending.push(cur_pr);
                                let fe = self.follow_expr(follow, caller_follow);
                                let f_set_target = self.follow_arg_for_callee(nt, follow, caller_follow);
                                let disp = self.emit_nt_dispatch(
                                    nt,
                                    quote! { __la },
                                    &fe,
                                    quote! { *pos = __pos; return #step_ty::Paused(Outcome::Refused); },
                                    |target_r, _is_empty| {
                                        let raw_ops = self.rule_ops(target_r);
                                        let shifted: Vec<Op> = raw_ops[1..]
                                            .iter()
                                            .map(|&op| Self::shift_op_slots(op, child_slot_base))
                                            .collect();
                                        let rec_next = child_slot_base
                                            .max(Self::max_slot_in_ops(&shifted, child_slot_base))
                                            + 1;
                                        let mut prefix = TokenStream2::new();
                                        if self.rule_needs_began[target_r as usize] {
                                            let bv = Self::began_var(child_slot_base);
                                            prefix.extend(quote! { let #bv = __pos as u32; });
                                        }
                                        if self.nesting.is_some() {
                                            let dv = Self::deep_var(child_slot_base);
                                            prefix.extend(quote! { let mut #dv = 0u32; });
                                        }
                                        let (cf_opt, cf_var, cf_takes) = if self.takes_follow[nt as usize] {
                                            let fv = format_ident!("__cf_{child_slot_base}");
                                            let fe_init = f_set_target.as_ref().expect("target follow");
                                            prefix.extend(quote! { let #fv = #fe_init; });
                                            (Some(FollowExpr::Dyn(quote! { #fv })), Some(fv), true)
                                        } else {
                                            (
                                                self.const_follow[nt as usize]
                                                    .clone()
                                                    .map(FollowExpr::Static),
                                                None,
                                                false,
                                            )
                                        };
                                        let inner = self.emit_scc_ops_inner(
                                            &shifted,
                                            vec![ActiveRule {
                                                rule: target_r,
                                                next_sym: 0,
                                                slot: child_slot_base,
                                            }],
                                            cf_opt.as_ref(),
                                            cf_var.as_ref(),
                                            cf_takes,
                                            &all_pending,
                                            rec_next,
                                            chain_depth,
                                            emit_ctx,
                                            st,
                                        )?;
                                        prefix.extend(inner);
                                        Ok(prefix)
                                    },
                                )?;
                                code.extend(disp);
                                return Ok(code);
                            }
                        }
                        _ => unreachable!("unexpected scc_kind in scc_pull CallAcyclic"),
                    }
                }
                Op::CallMachine { .. } => unreachable!("CallMachine excluded by compute_scc_fast_pull"),
                Op::CallLrSubwalk { .. } => unreachable!("CallLrSubwalk excluded by compute_scc_fast_pull"),
                Op::Need { mask_id } => {
                    let check = self.bits_pat_check(quote! { __la }, self.mask_bits(mask_id));
                    code.extend(quote! {
                        if !(#check) { *pos = __pos; return #step_ty::Paused(Outcome::Refused); }
                    });
                }
                Op::Close { rule, slot, parent_slot, commit } => {
                    let top = active.pop().expect("active rule on Close");
                    debug_assert_eq!(top.rule, rule);
                    debug_assert_eq!(top.slot, slot);
                    let syms = &self.syms_of[rule as usize];
                    let taken: Vec<TokenStream2> = self.carriers_of[rule as usize]
                        .iter()
                        .map(|(d, _, _)| {
                            if self.model.is_silent(&syms[*d]) {
                                quote! { () }
                            } else {
                                let v = Self::slot_var(slot, *d);
                                quote! { #v }
                            }
                        })
                        .collect();
                    if self.rule_needs_began[rule as usize] {
                        let bv = Self::began_var(slot);
                        code.extend(quote! { let span = __parso_walk_span_of(spans, #bv, __pos as u32); });
                    }
                    let call = self.emit_value(rule, &taken)?;
                    let deep0 = if self.nesting.is_some() {
                        let dv = Self::deep_var(slot);
                        quote! { #dv }
                    } else {
                        quote! { 0u32 }
                    };
                    let (nest_stmt, deep_expr) = self.scc_nesting_check(rule, deep0, quote! { __pos }, &step_ty);
                    let lhs = self.model.lhs(rule);
                    match parent_slot {
                        Some(ps) => {
                            let parent = active.last_mut().expect("parent on fused Close");
                            let pd = parent.next_sym;
                            if !self.is_silent_nt(lhs) {
                                let pvar = Self::slot_var(ps, pd);
                                code.extend(quote! {
                                    let #pvar = match #call {
                                        ::core::result::Result::Ok(v) => v,
                                        ::core::result::Result::Err(e) => {
                                            *first = ::core::option::Option::Some(Error::Semantic(e));
                                            *pos = __pos;
                                            return #step_ty::Paused(Outcome::Finding);
                                        }
                                    };
                                });
                            } else {
                                code.extend(quote! {
                                    if let ::core::result::Result::Err(e) = #call {
                                        *first = ::core::option::Option::Some(Error::Semantic(e));
                                        *pos = __pos;
                                        return #step_ty::Paused(Outcome::Finding);
                                    }
                                });
                            }
                            code.extend(nest_stmt);
                            if self.nesting.is_some() {
                                let pdv = Self::deep_var(ps);
                                code.extend(quote! { #pdv = #pdv.max(#deep_expr); });
                            }
                            parent.next_sym += 1;
                            let cc = self.emit_scc_commit_check(
                                commit,
                                &ops[op_idx + 1..],
                                &active,
                                caller_follow,
                                caller_follow_var,
                                caller_takes_follow,
                                pending,
                                next_slot,
                                chain_depth,
                                st,
                            );
                            code.extend(cc);
                        }
                        None if !pending.is_empty() => {
                            let mut next_pending = pending.to_vec();
                            let mut pr = next_pending.pop().expect("pending");
                            let pr_top = pr.active.last_mut().expect("active rule in resume");
                            let child_carries = self.model.carries(&self.syms_of[pr_top.rule as usize][pr_top.next_sym]);
                            let bind_out = child_carries && !self.is_silent_nt(lhs) && !self.is_silent_nt(pr.child_nt);
                            let child_var = Self::slot_var(pr_top.slot, pr_top.next_sym);
                            pr_top.next_sym += 1;
                            if bind_out {
                                code.extend(quote! {
                                    let __out = match #call {
                                        ::core::result::Result::Ok(v) => v,
                                        ::core::result::Result::Err(e) => {
                                            *first = ::core::option::Option::Some(Error::Semantic(e));
                                            *pos = __pos;
                                            return #step_ty::Paused(Outcome::Finding);
                                        }
                                    };
                                });
                            } else {
                                code.extend(quote! {
                                    if let ::core::result::Result::Err(e) = #call {
                                        *first = ::core::option::Option::Some(Error::Semantic(e));
                                        *pos = __pos;
                                        return #step_ty::Paused(Outcome::Finding);
                                    }
                                });
                            }
                            code.extend(nest_stmt);
                            if bind_out {
                                code.extend(quote! { let #child_var = __out; });
                            }
                            if self.nesting.is_some() {
                                let pdv = Self::deep_var(pr.child_parent_slot);
                                code.extend(quote! { #pdv = #pdv.max(#deep_expr); });
                            }
                            let r_next = next_slot.max(Self::max_slot_in_ops(&pr.ops, 0) + 1);
                            let cc = self.emit_scc_commit_check(
                                commit,
                                &pr.ops,
                                &pr.active,
                                pr.follow.as_ref(),
                                pr.follow_var.as_ref(),
                                pr.takes_follow,
                                &next_pending,
                                r_next,
                                chain_depth,
                                st,
                            );
                            code.extend(cc);
                            let tail_code = self.emit_scc_ops_inner(
                                &pr.ops,
                                pr.active,
                                pr.follow.as_ref(),
                                pr.follow_var.as_ref(),
                                pr.takes_follow,
                                &next_pending,
                                r_next,
                                chain_depth,
                                emit_ctx,
                                st,
                            )?;
                            code.extend(tail_code);
                            return Ok(code);
                        }
                        None => {
                            if !self.is_silent_nt(lhs) {
                                code.extend(quote! {
                                    let __out = match #call {
                                        ::core::result::Result::Ok(v) => v,
                                        ::core::result::Result::Err(e) => {
                                            *first = ::core::option::Option::Some(Error::Semantic(e));
                                            *pos = __pos;
                                            return #step_ty::Paused(Outcome::Finding);
                                        }
                                    };
                                });
                            } else {
                                code.extend(quote! {
                                    if let ::core::result::Result::Err(e) = #call {
                                        *first = ::core::option::Option::Some(Error::Semantic(e));
                                        *pos = __pos;
                                        return #step_ty::Paused(Outcome::Finding);
                                    }
                                });
                            }
                            code.extend(nest_stmt);
                            let wrapped = self.scc_pull_val_wrap(scc, lhs, quote! { __out });
                            let resume_todo = if self.nesting.is_some() {
                                code.extend(quote! {
                                    let __merged = __td.max(#deep_expr);
                                    __td = 0;
                                });
                                quote! { #todo_ty::Resume(#wrapped, __merged) }
                            } else {
                                quote! { #todo_ty::Resume(#wrapped) }
                            };
                            if commit {
                                let save_follow = st.any_follow.then(|| quote! { *follow = __follow; });
                                let save_td = self.nesting.map(|_| quote! { *cur_tail_deep = __td; });
                                code.extend(quote! {
                                    committed.push(__pos as u32);
                                    __b -= 1;
                                    if __b == 0 {
                                        *pos = __pos;
                                        *idx = __idx;
                                        *la = __la;
                                        *pending = true;
                                        *todo = #resume_todo;
                                        #save_follow
                                        #save_td
                                        return #step_ty::Paused(Outcome::Output);
                                    }
                                });
                            }
                            let res_expr = if self.nesting.is_some() {
                                quote! { (#wrapped, __merged) }
                            } else {
                                wrapped
                            };
                            let done_stmt = match emit_ctx {
                                SccEmitCtx::Entry => quote! { __res_opt = ::core::option::Option::Some(#res_expr); },
                                SccEmitCtx::Enter => quote! { break 'enter #res_expr; },
                                SccEmitCtx::Resume => quote! { __res = #res_expr; continue 'resume; },
                            };
                            code.extend(done_stmt);
                            return Ok(code);
                        }
                    }
                }
                Op::TailJump { nt, follow } => {
                    debug_assert!(pending.is_empty(), "TailJump cannot run with pending inline resumes");
                    let f_expr = self.follow_arg_for_callee(nt, follow, caller_follow);
                    let set_follow = f_expr.map(|e| quote! { __follow = #e; });
                    if self.nesting.is_some() {
                        let dv = Self::deep_var(active[0].slot);
                        code.extend(quote! { __td = __td.max(#dv); });
                    }
                    let active_follow = if self.takes_follow[nt as usize] {
                        FollowExpr::Dyn(quote! { __follow })
                    } else if let Some(bits) = &self.const_follow[nt as usize] {
                        FollowExpr::Static(bits.clone())
                    } else {
                        FollowExpr::Static(vec![0u64; self.ir.mask_words])
                    };
                    let disp = self.emit_nt_dispatch(
                        nt,
                        quote! { __la },
                        &active_follow,
                        quote! { *pos = __pos; return #step_ty::Paused(Outcome::Refused); },
                        |r, _is_empty| {
                            if self.is_direct_cyclic_rule(r) {
                                let raw_ops = self.rule_ops(r);
                                let mut prefix = TokenStream2::new();
                                if self.rule_needs_began[r as usize] {
                                    prefix.extend(quote! { let began_0 = __pos as u32; });
                                }
                                if self.nesting.is_some() {
                                    prefix.extend(quote! { let mut deep_0 = 0u32; });
                                }
                                let nt_takes = self.takes_follow[nt as usize];
                                let cf_var = nt_takes.then(|| format_ident!("__cf_0"));
                                if nt_takes {
                                    prefix.extend(quote! { let __cf_0 = __follow; });
                                }
                                let r_follow = if nt_takes {
                                    Some(FollowExpr::Dyn(quote! { __cf_0 }))
                                } else {
                                    self.const_follow[nt as usize].clone().map(FollowExpr::Static)
                                };
                                let r_next = Self::max_slot_in_ops(&raw_ops[1..], 0) + 1;
                                let inner = self.emit_scc_ops_inner(
                                    &raw_ops[1..],
                                    vec![ActiveRule { rule: r, next_sym: 0, slot: 0 }],
                                    r_follow.as_ref(),
                                    cf_var.as_ref(),
                                    nt_takes,
                                    &[],
                                    r_next,
                                    0,
                                    emit_ctx,
                                    st,
                                )?;
                                prefix.extend(inner);
                                return Ok(quote! { { #prefix } });
                            }
                            let rlit = Literal::u32_unsuffixed(r);
                            Ok(match emit_ctx {
                                SccEmitCtx::Entry => quote! { __er = #rlit; },
                                SccEmitCtx::Enter => quote! { __er = #rlit; continue 'enter; },
                                SccEmitCtx::Resume => quote! { __er = #rlit; continue 'scc; },
                            })
                        },
                    )?;
                    code.extend(quote! {
                        #set_follow
                        #disp
                    });
                    return Ok(code);
                }
                Op::PushFrame { frame_id, target_nt, follow } => {
                    let fp = &self.ir.frames[frame_id as usize];
                    let rule_slot_base = active[0].slot;
                    let shifted_r_ops: Vec<Op> = self
                        .frame_resume_ops(frame_id)
                        .iter()
                        .map(|&op| Self::shift_op_slots(op, rule_slot_base))
                        .collect();
                    let cur_pr = PendingResume {
                        ops: shifted_r_ops,
                        active: active.clone(),
                        child_nt: target_nt,
                        child_parent_slot: fp.child_parent_slot + rule_slot_base,
                        follow: caller_follow.cloned(),
                        follow_var: caller_follow_var.cloned(),
                        takes_follow: caller_takes_follow,
                        sep_seeded_rule: None,
                    };
                    let mut all_pending = pending.to_vec();
                    let cur_max = Self::max_slot_in_ops(&cur_pr.ops, active.iter().map(|a| a.slot).max().unwrap_or(0));
                    let child_slot_base = next_slot.max(cur_max + 1);
                    all_pending.push(cur_pr);

                    let fe = self.follow_expr(follow, caller_follow);
                    let f_set_target = self.follow_arg_for_callee(target_nt, follow, caller_follow);
                    let rec_opt = self.single_chainable_rec_rule(target_nt);
                    let already_held = all_pending
                        .iter()
                        .any(|pr| pr.active.iter().any(|ar| self.model.lhs(ar.rule) == target_nt));
                    let has_commits = self.model.commits.is_some();
                    let can_chain = has_commits
                        && chain_depth < MAX_BATCH_CHAIN
                        && st.extra_conts.len() < 32
                        && rec_opt.is_some()
                        && !already_held;

                    if can_chain {
                        let rec_r = rec_opt.expect("checked");
                        let disp = self.emit_nt_dispatch(
                            target_nt,
                            quote! { __la },
                            &fe,
                            quote! { *pos = __pos; return #step_ty::Paused(Outcome::Refused); },
                            |target_r, _is_empty| {
                                let raw_ops = self.rule_ops(target_r);
                                let shifted: Vec<Op> = raw_ops[1..]
                                    .iter()
                                    .map(|&op| Self::shift_op_slots(op, child_slot_base))
                                    .collect();
                                let rec_next = child_slot_base.max(Self::max_slot_in_ops(&shifted, child_slot_base)) + 1;
                                let mut prefix = TokenStream2::new();
                                if self.rule_needs_began[target_r as usize] {
                                    let bv = Self::began_var(child_slot_base);
                                    prefix.extend(quote! { let #bv = __pos as u32; });
                                }
                                if self.nesting.is_some() {
                                    let dv = Self::deep_var(child_slot_base);
                                    prefix.extend(quote! { let mut #dv = 0u32; });
                                }
                                if target_r == rec_r {
                                    let (cf_opt, cf_var, cf_takes) = if self.takes_follow[target_nt as usize] {
                                        let fv = format_ident!("__cf_{child_slot_base}");
                                        let fe_init = f_set_target.as_ref().expect("target follow");
                                        prefix.extend(quote! { let #fv = #fe_init; });
                                        (Some(FollowExpr::Dyn(quote! { #fv })), Some(fv), true)
                                    } else {
                                        (self.const_follow[target_nt as usize].clone().map(FollowExpr::Static), None, false)
                                    };
                                    let inner = self.emit_scc_ops_inner(
                                        &shifted,
                                        vec![ActiveRule { rule: target_r, next_sym: 0, slot: child_slot_base }],
                                        cf_opt.as_ref(),
                                        cf_var.as_ref(),
                                        cf_takes,
                                        &all_pending,
                                        rec_next,
                                        chain_depth + 1,
                                        emit_ctx,
                                        st,
                                    )?;
                                    prefix.extend(inner);
                                    Ok(prefix)
                                } else {
                                    let inner = self.emit_scc_ops_inner(
                                        &shifted,
                                        vec![ActiveRule { rule: target_r, next_sym: 0, slot: child_slot_base }],
                                        Some(&fe),
                                        None,
                                        false,
                                        &all_pending,
                                        rec_next,
                                        chain_depth,
                                        emit_ctx,
                                        st,
                                    )?;
                                    prefix.extend(inner);
                                    Ok(prefix)
                                }
                            },
                        )?;
                        code.extend(disp);
                    } else {
                        let cont_expr = self.make_scc_cont_push(scc, frame_id, caller_follow, &all_pending, child_slot_base, st);
                        let jump_stmt = match emit_ctx {
                            SccEmitCtx::Entry => quote! { __er = __target_er; },
                            SccEmitCtx::Enter => quote! { __er = __target_er; continue 'enter; },
                            SccEmitCtx::Resume => quote! { __er = __target_er; continue 'scc; },
                        };
                        let disp = self.emit_nt_dispatch(
                            target_nt,
                            quote! { __la },
                            &fe,
                            quote! { *pos = __pos; return #step_ty::Paused(Outcome::Refused); },
                            |target_r, _is_empty| {
                                let save_td = self.nesting.map(|_| quote! { __td = 0; });
                                let set_tf = f_set_target.as_ref().map(|e| quote! { __follow = #e; });
                                let tr_lit = Literal::u32_unsuffixed(target_r);
                                Ok(quote! {
                                    let __cf = #cont_expr;
                                    conts.push(__cf);
                                    #save_td
                                    #set_tf
                                    let __target_er = #tr_lit;
                                    #jump_stmt
                                })
                            },
                        )?;
                        code.extend(disp);
                    }
                    return Ok(code);
                }
            }
        }
        Ok(code)
    }

    fn emit_scc_pull(
        &self,
        scc: u32,
        wrap_sess_val: &dyn Fn(u32, TokenStream2) -> TokenStream2,
    ) -> syn::Result<(TokenStream2, TokenStream2, TokenStream2, TokenStream2, TokenStream2)> {
        let sfn = format_ident!("scc_pull_{scc}");
        let cty = format_ident!("SccCont_{scc}");
        let vty_name = format_ident!("SccVal_{scc}");
        let todo_ty = format_ident!("SccTodo_{scc}");
        let step_ty = format_ident!("SccStep_{scc}");
        let scc_var = format_ident!("Scc_{scc}");
        let cf_field = format_ident!("scc_conts_{scc}");

        let val_nts = &self.scc_val_nts[&scc];
        let has_val_enum = !val_nts.is_empty();
        let vty = if has_val_enum {
            quote! { #vty_name<'i, S> }
        } else {
            quote! { () }
        };
        let val_enum_def = if has_val_enum {
            let vars = val_nts.iter().map(|&a| {
                let vn = format_ident!("V{a}");
                let ty = self.nt_ret_ty(a);
                quote! { #vn(#ty), }
            });
            let needs_unit = self.scc_nts[&scc].iter().any(|&a| self.is_silent_nt(a));
            let unit_var = needs_unit.then(|| quote! { Unit, });
            quote! {
                #[allow(dead_code, non_camel_case_types)]
                enum #vty_name<'i, S: Semantics<'i>> {
                    #(#vars)*
                    #unit_var
                    __Never(::core::convert::Infallible, ::core::marker::PhantomData<(&'i (), S)>),
                }
            }
        } else {
            TokenStream2::new()
        };

        let any_follow = self.scc_nts[&scc].iter().any(|&a| self.takes_follow[a as usize]);
        let mut st = SccPullState {
            scc,
            any_follow,
            extra_conts: Vec::new(),
            next_cid: 0,
            extra_pauses: Vec::new(),
            next_pid: 0,
        };

        let frames = self.scc_frames.get(&scc).cloned().unwrap_or_default();
        let mut cont_variants = Vec::new();
        let mut resume_arms = Vec::new();
        for &fid in &frames {
            let fvar = format_ident!("F{fid}");
            let fields = self.batch_cont_fields(fid);
            let fdefs = fields.iter().map(|(n, t, _)| quote! { #n: #t, });
            let fnames = fields.iter().map(|(n, _, _)| {
                if n.to_string().starts_with("deep_") {
                    quote! { mut #n, }
                } else {
                    quote! { #n, }
                }
            });
            cont_variants.push(quote! { #fvar { #(#fdefs)* }, });

            let fp = &self.ir.frames[fid as usize];
            let fslots = self.ir.frame_slots(fid);
            let last_fs = *fslots.last().expect("frame slot");
            let child_nt = match self.syms_of[last_fs.rule as usize][last_fs.dot as usize] {
                PlanSym::Nt(b) => b,
                _ => unreachable!("frame suspends on NT"),
            };
            let mut active: Vec<ActiveRule> = fslots
                .iter()
                .map(|fs| ActiveRule {
                    rule: fs.rule,
                    next_sym: fs.dot as usize,
                    slot: fs.slot,
                })
                .collect();
            let top = active.last_mut().expect("innermost");
            let child_var = Self::slot_var(top.slot, top.next_sym);
            top.next_sym += 1;

            let f_takes = self.frame_takes_follow[fid as usize];
            let cf_var = f_takes.then(|| format_ident!("caller_follow"));
            let resume_follow = if f_takes {
                Some(FollowExpr::Dyn(quote! { caller_follow }))
            } else {
                self.frame_const_follow[fid as usize].clone().map(FollowExpr::Static)
            };
            let r_ops = self.frame_resume_ops(fid);
            let r_next = Self::max_slot_in_ops(r_ops, fslots.len() as u16) + 1;
            let r_code = self.emit_scc_ops_inner(
                r_ops,
                active,
                resume_follow.as_ref(),
                cf_var.as_ref(),
                f_takes,
                &[],
                r_next,
                0,
                SccEmitCtx::Resume,
                &mut st,
            )?;
            let restore_td = self.nesting.map(|_| quote! { __td = saved_tail_deep; });
            let bind_child = (!self.is_silent_nt(child_nt)).then(|| {
                let uw = self.scc_pull_val_unwrap(scc, child_nt, quote! { __child_val });
                quote! { let #child_var = #uw; }
            });
            let merge_cd = self.nesting.map(|_| {
                let pdv = Self::deep_var(fp.child_parent_slot);
                quote! { #pdv = #pdv.max(__child_deep); }
            });
            resume_arms.push(quote! {
                #cty::#fvar { #(#fnames)* } => {
                    #restore_td
                    #bind_child
                    #merge_cd
                    #r_code
                }
            });
        }

        let mut enter_nt_arms = Vec::new();
        for &a in &self.scc_nts[&scc] {
            let alit = Literal::u32_unsuffixed(a);
            let active_follow = if self.takes_follow[a as usize] {
                FollowExpr::Dyn(quote! { __follow })
            } else if let Some(bits) = &self.const_follow[a as usize] {
                FollowExpr::Static(bits.clone())
            } else {
                FollowExpr::Static(vec![0u64; self.ir.mask_words])
            };
            let disp = self.emit_nt_dispatch(
                a,
                quote! { __la },
                &active_follow,
                quote! { *pos = __pos; return #step_ty::Paused(Outcome::Refused); },
                |r, _is_empty| {
                    let rlit = Literal::u32_unsuffixed(r);
                    Ok(quote! { #rlit })
                },
            )?;
            enter_nt_arms.push(quote! { #alit => #disp, });
        }

        let mut enter_rule_arms = Vec::new();
        for &a in &self.scc_nts[&scc] {
            for &r in &self.model.rules_of[a as usize] {
                let rlit = Literal::u32_unsuffixed(r);
                let ops = self.rule_ops(r);
                let mut code = TokenStream2::new();
                if self.rule_needs_began[r as usize] {
                    code.extend(quote! { let began_0 = __pos as u32; });
                }
                if self.nesting.is_some() {
                    code.extend(quote! { let mut deep_0 = 0u32; });
                }
                let a_takes = self.takes_follow[a as usize];
                let cf_var = a_takes.then(|| format_ident!("__cf_0"));
                if a_takes {
                    code.extend(quote! { let __cf_0 = __follow; });
                }
                let r_follow = if a_takes {
                    Some(FollowExpr::Dyn(quote! { __cf_0 }))
                } else {
                    self.const_follow[a as usize].clone().map(FollowExpr::Static)
                };
                let r_next = Self::max_slot_in_ops(&ops[1..], 0) + 1;
                code.extend(self.emit_scc_ops_inner(
                    &ops[1..],
                    vec![ActiveRule { rule: r, next_sym: 0, slot: 0 }],
                    r_follow.as_ref(),
                    cf_var.as_ref(),
                    a_takes,
                    &[],
                    r_next,
                    0,
                    SccEmitCtx::Enter,
                    &mut st,
                )?);
                enter_rule_arms.push(quote! { #rlit => { #code } });
            }
        }

        // Joint worklist loop: emitting a continuation or pause arm may create more of either.
        let mut ci = 0usize;
        let mut pi = 0usize;
        let mut pause_structs = Vec::new();
        let mut pause_variants = Vec::new();
        let mut pause_arms = Vec::new();
        while ci < st.extra_conts.len() || pi < st.extra_pauses.len() {
            while ci < st.extra_conts.len() {
                let cid = st.extra_conts[ci].id;
                let saved_slots = st.extra_conts[ci].saved_slots.clone();
                let saved_follows = st.extra_conts[ci].saved_follows.clone();
                let mut pending = st.extra_conts[ci].pending_resumes.clone();
                let next_slot = st.extra_conts[ci].next_slot;
                ci += 1;

                let cvar = format_ident!("C{cid}");
                let mut fdefs: Vec<TokenStream2> = saved_slots.iter().map(|(n, t)| quote! { #n: #t, }).collect();
                let mut fnames: Vec<TokenStream2> = saved_slots
                    .iter()
                    .map(|(n, _)| {
                        if n.to_string().starts_with("deep_") {
                            quote! { mut #n, }
                        } else {
                            quote! { #n, }
                        }
                    })
                    .collect();
                for fv in &saved_follows {
                    let fty = &self.follow_ty;
                    fdefs.push(quote! { #fv: #fty, });
                    fnames.push(quote! { #fv, });
                }
                if self.nesting.is_some() {
                    fdefs.push(quote! { saved_tail_deep: u32, });
                    fnames.push(quote! { saved_tail_deep, });
                }
                cont_variants.push(quote! { #cvar { #(#fdefs)* }, });

                let pr = pending.pop().expect("non-empty pending");
                let mut active = pr.active;
                let top = active.last_mut().expect("innermost");
                let child_var = Self::slot_var(top.slot, top.next_sym);
                top.next_sym += 1;
                let restore_td = self.nesting.map(|_| quote! { __td = saved_tail_deep; });
                let bind_child = (!self.is_silent_nt(pr.child_nt)).then(|| {
                    let uw = self.scc_pull_val_unwrap(scc, pr.child_nt, quote! { __child_val });
                    quote! { let #child_var = #uw; }
                });
                let merge_cd = self.nesting.map(|_| {
                    let pdv = Self::deep_var(pr.child_parent_slot);
                    quote! { #pdv = #pdv.max(__child_deep); }
                });
                let r_next = next_slot.max(Self::max_slot_in_ops(&pr.ops, 0) + 1);
                let body = self.emit_scc_ops_inner(
                    &pr.ops,
                    active,
                    pr.follow.as_ref(),
                    pr.follow_var.as_ref(),
                    pr.takes_follow,
                    &pending,
                    r_next,
                    0,
                    SccEmitCtx::Resume,
                    &mut st,
                )?;
                resume_arms.push(quote! {
                    #cty::#cvar { #(#fnames)* } => {
                        #restore_td
                        #bind_child
                        #merge_cd
                        #body
                    }
                });
            }
            while pi < st.extra_pauses.len() {
                let p = st.extra_pauses[pi].clone();
                pi += 1;
                let pvar = format_ident!("P{}", p.id);
                let mut fdefs: Vec<TokenStream2> = p.saved_slots.iter().map(|(n, t)| quote! { #n: #t, }).collect();
                let mut fnames: Vec<TokenStream2> = p
                    .saved_slots
                    .iter()
                    .map(|(n, _)| {
                        if n.to_string().starts_with("deep_") {
                            quote! { mut #n, }
                        } else {
                            quote! { #n, }
                        }
                    })
                    .collect();
                for fv in &p.saved_follows {
                    let fty = &self.follow_ty;
                    fdefs.push(quote! { #fv: #fty, });
                    fnames.push(quote! { #fv, });
                }
                let body = self.emit_scc_ops_inner(
                    &p.ops,
                    p.active,
                    p.caller_follow.as_ref(),
                    p.caller_follow_var.as_ref(),
                    p.caller_takes_follow,
                    &p.pending,
                    p.next_slot,
                    p.chain_depth,
                    SccEmitCtx::Entry,
                    &mut st,
                )?;
                if p.saved_slots.is_empty() && p.saved_follows.is_empty() {
                    pause_variants.push(quote! { #pvar, });
                    pause_arms.push(quote! { #todo_ty::#pvar => { #body } });
                } else if p.is_boxed {
                    let pstruct = format_ident!("SccPause_{scc}_{}", p.id);
                    pause_structs.push(quote! {
                        #[allow(dead_code, non_snake_case, non_camel_case_types)]
                        struct #pstruct<'i, S: Semantics<'i>> { #(#fdefs)* _pd: ::core::marker::PhantomData<(&'i (), S)>, }
                    });
                    pause_variants.push(quote! { #pvar(::std::boxed::Box<#pstruct<'i, S>>), });
                    pause_arms.push(quote! {
                        #todo_ty::#pvar(__b) => {
                            let #pstruct { #(#fnames)* _pd: _ } = *__b;
                            #body
                        }
                    });
                } else {
                    pause_variants.push(quote! { #pvar { #(#fdefs)* }, });
                    pause_arms.push(quote! { #todo_ty::#pvar { #(#fnames)* } => { #body } });
                }
            }
        }

        let (res_ty, res_pat, done_expr, todo_resume_var, step_done_var, resume_entry_arm, init_td, f_param, f_init, f_frame_def, f_frame_pat, f_call_arg, td_param, td_init, td_frame_def, td_frame_pat, td_call_arg) = {
            let fty = &self.follow_ty;
            let (f_param, f_init, f_frame_def, f_frame_pat, f_call_arg) = if any_follow {
                (
                    quote! { , follow: &mut #fty },
                    quote! { let mut __follow = *follow; },
                    quote! { follow: #fty, },
                    quote! { follow, },
                    quote! { , follow },
                )
            } else {
                (TokenStream2::new(), TokenStream2::new(), TokenStream2::new(), TokenStream2::new(), TokenStream2::new())
            };
            let (td_param, td_init, td_frame_def, td_frame_pat, td_call_arg) = if self.nesting.is_some() {
                (
                    quote! { , cur_tail_deep: &mut u32 },
                    quote! { let mut __td = *cur_tail_deep; },
                    quote! { cur_tail_deep: u32, },
                    quote! { cur_tail_deep, },
                    quote! { , cur_tail_deep },
                )
            } else {
                (TokenStream2::new(), TokenStream2::new(), TokenStream2::new(), TokenStream2::new(), TokenStream2::new())
            };
            if self.nesting.is_some() {
                (
                    quote! { (#vty, u32) },
                    quote! { (__child_val, __child_deep) },
                    quote! { #step_ty::Done(__child_val, __child_deep) },
                    quote! { Resume(#vty, u32), },
                    quote! { Done(#vty, u32), },
                    quote! {
                        #todo_ty::Resume(__child_val, __child_deep) => {
                            __res_opt = ::core::option::Option::Some((__child_val, __child_deep));
                        }
                    },
                    td_init,
                    f_param,
                    f_init,
                    f_frame_def,
                    f_frame_pat,
                    f_call_arg,
                    td_param,
                    TokenStream2::new(),
                    td_frame_def,
                    td_frame_pat,
                    td_call_arg,
                )
            } else {
                (
                    vty.clone(),
                    quote! { __child_val },
                    quote! { #step_ty::Done(__child_val) },
                    quote! { Resume(#vty), },
                    quote! { Done(#vty), },
                    quote! {
                        #todo_ty::Resume(__child_val) => {
                            __res_opt = ::core::option::Option::Some(__child_val);
                        }
                    },
                    TokenStream2::new(),
                    f_param,
                    f_init,
                    f_frame_def,
                    f_frame_pat,
                    f_call_arg,
                    td_param,
                    TokenStream2::new(),
                    td_frame_def,
                    td_frame_pat,
                    td_call_arg,
                )
            }
        };
        let _ = td_init;

        let stypes = quote! {
            #val_enum_def
            #(#pause_structs)*
            #[allow(dead_code, non_camel_case_types, non_snake_case)]
            enum #cty<'i, S: Semantics<'i>> {
                #(#cont_variants)*
                __Never(::core::convert::Infallible, ::core::marker::PhantomData<(&'i (), S)>),
            }
            #[allow(dead_code, non_camel_case_types, non_snake_case)]
            enum #todo_ty<'i, S: Semantics<'i>> {
                EnterNt(u32),
                EnterRule(u32),
                #todo_resume_var
                #(#pause_variants)*
                __Never(::core::convert::Infallible, ::core::marker::PhantomData<(&'i (), S)>),
            }
            #[allow(dead_code, non_camel_case_types)]
            enum #step_ty<'i, S: Semantics<'i>> {
                Paused(Outcome),
                #step_done_var
                __Never(::core::convert::Infallible, ::core::marker::PhantomData<(&'i (), S)>),
            }
        };

        let sfn_toks = quote! {
            #[inline(never)]
            #[allow(unused_assignments, unreachable_code)]
            fn #sfn(
                input: &'i Text,
                spans: &[(u32, u32)],
                slice: &[u8],
                pos: &mut usize,
                idx: &mut usize,
                la: &mut u8,
                conts: &mut ::std::vec::Vec<#cty<'i, S>>,
                todo: &mut #todo_ty<'i, S>,
                first: &mut ::core::option::Option<Error<S::Error>>,
                pending: &mut bool,
                budget: &mut u32,
                committed: &mut ::std::vec::Vec<u32>,
                state: &mut S
                #f_param
                #td_param
            ) -> #step_ty<'i, S> {
                let mut __pos = *pos;
                let mut __idx = *idx;
                let mut __la = *la;
                let __len = slice.len();
                let mut __b = *budget;
                #f_init
                #init_td
                let mut __er: u32 = 0;
                let mut __res_opt: ::core::option::Option<#res_ty> = ::core::option::Option::None;
                match ::core::mem::replace(todo, #todo_ty::EnterNt(0)) {
                    #todo_ty::EnterNt(__ent) => {
                        __er = match __ent {
                            #(#enter_nt_arms)*
                            _ => ::core::unreachable!("scc entry nt"),
                        };
                    }
                    #todo_ty::EnterRule(__r) => {
                        __er = __r;
                    }
                    #resume_entry_arm
                    #(#pause_arms)*
                    #todo_ty::__Never(n, _) => match n {},
                }
                'scc: loop {
                    let mut __res: #res_ty = match __res_opt.take() {
                        ::core::option::Option::Some(__r) => __r,
                        ::core::option::Option::None => 'enter: loop {
                            match __er {
                                #(#enter_rule_arms)*
                                _ => ::core::unreachable!("scc entry rule"),
                            }
                        },
                    };
                    'resume: loop {
                        let #res_pat = __res;
                        let ::core::option::Option::Some(__frame) = conts.pop() else {
                            *pos = __pos;
                            *idx = __idx;
                            *la = __la;
                            *budget = __b;
                            return #done_expr;
                        };
                        match __frame {
                            #(#resume_arms)*
                            #cty::__Never(n, _) => match n {},
                        }
                    }
                }
            }
        };

        let sfvar = format_ident!("Scc_{scc}");
        let sfvar_def = quote! {
            #sfvar {
                entry_nt: u32,
                todo: #todo_ty<'i, S>,
                #f_frame_def
                #td_frame_def
            },
        };
        let deliver_done = {
            let need_any = self.scc_nts[&scc].iter().any(|&a| self.needs_pending_ret(a));
            let val_to_sess_arms = self.scc_nts[&scc].iter().filter(|&&a| self.needs_pending_ret(a)).map(|&a| {
                let alit = Literal::u32_unsuffixed(a);
                let uw = self.scc_pull_val_unwrap(scc, a, quote! { __sv_in });
                let wv = wrap_sess_val(a, uw);
                quote! { #alit => #wv, }
            });
            let set_pending = need_any.then(|| {
                let deep_expr = if self.nesting.is_some() { quote! { __sd } } else { quote! { 0u32 } };
                quote! {
                    let __wrapped = match __ent {
                        #(#val_to_sess_arms)*
                        _ => SessVal::Unit,
                    };
                    *pending_ret = ::core::option::Option::Some((__wrapped, #deep_expr));
                }
            });
            if self.scc_nts[&scc].contains(&self.start) {
                let root_uw = if !self.is_silent_nt(self.start) {
                    self.scc_pull_val_unwrap(scc, self.start, quote! { __sv_in })
                } else {
                    quote! { () }
                };
                quote! {
                    if frames.is_empty() {
                        *root = ::core::option::Option::Some(#root_uw);
                    } else {
                        #set_pending
                    }
                }
            } else {
                quote! { #set_pending }
            }
        };
        let done_pat = if self.nesting.is_some() {
            quote! { #step_ty::Done(__sv_in, __sd) }
        } else {
            quote! { #step_ty::Done(__sv_in) }
        };
        let spans_arg = if self.has_subwalks() {
            quote! { spans.of() }
        } else {
            quote! { __spans }
        };
        let rt = self.runtime;
        let sfarm = quote! {
            SessFrame::#scc_var { entry_nt, todo, #f_frame_pat #td_frame_pat } => {
                ::core::assert!(eof && told.is_none(), "fast scc pull requires eof and no told");
                let mut __la8 = __la as u8;
                let __step = Self::#sfn(
                    *input,
                    #spans_arg,
                    slice,
                    &mut __pos,
                    &mut __idx,
                    &mut __la8,
                    #cf_field,
                    todo,
                    first,
                    pending,
                    &mut __budget,
                    committed,
                    state
                    #f_call_arg
                    #td_call_arg
                );
                __la = __la8 as u16;
                match __step {
                    #step_ty::Paused(__out) => {
                        *pos = __pos;
                        return __out;
                    }
                    #done_pat => {
                        let __ent = *entry_nt;
                        frames.pop();
                        #deliver_done
                        continue 'walk;
                    }
                    #step_ty::__Never(n, _) => match n {},
                }
            },
        };
        let ao_arm = quote! {
            if let ::core::option::Option::Some(SessFrame::#scc_var { entry_nt, todo, #f_frame_pat #td_frame_pat }) = frames.last_mut() {
                let mut __pos = *pos;
                let mut __idx = __pos;
                let mut __la8: u8 = if __idx < slice.len() { slice[__idx] } else { #rt::source::TK_END };
                let __step = Walk::#sfn(
                    *input,
                    spans.of(),
                    slice,
                    &mut __pos,
                    &mut __idx,
                    &mut __la8,
                    #cf_field,
                    todo,
                    first,
                    pending,
                    &mut __b,
                    committed,
                    state
                    #f_call_arg
                    #td_call_arg
                );
                *pos = __pos;
                match __step {
                    #step_ty::Paused(__out) => break 'ao_fast __out,
                    #done_pat => {
                        let __ent = *entry_nt;
                        frames.pop();
                        #deliver_done
                    }
                    #step_ty::__Never(n, _) => match n {},
                }
            }
        };
        Ok((stypes, sfn_toks, sfvar_def, sfarm, ao_arm))
    }
}

#[derive(Clone, Copy)]
enum SccEmitCtx {
    Entry,
    Enter,
    Resume,
}

#[derive(Clone)]
struct SccPullPause {
    id: u32,
    is_boxed: bool,
    saved_slots: Vec<(Ident, TokenStream2)>,
    saved_follows: Vec<Ident>,
    ops: Vec<Op>,
    active: Vec<ActiveRule>,
    caller_follow: Option<FollowExpr>,
    caller_follow_var: Option<Ident>,
    caller_takes_follow: bool,
    pending: Vec<PendingResume>,
    next_slot: u16,
    chain_depth: usize,
}

struct SccPullState {
    scc: u32,
    any_follow: bool,
    extra_conts: Vec<ExtraCont>,
    next_cid: u32,
    extra_pauses: Vec<SccPullPause>,
    next_pid: u32,
}

struct SessExtraCont {
    id: u32,
    saved_slots: Vec<(Ident, TokenStream2)>,
    saved_follows: Vec<Ident>,
    pending_resumes: Vec<PendingResume>,
    next_slot: u16,
}

struct SessChainState<'a> {
    extra_conts: &'a mut Vec<SessExtraCont>,
    next_sc_id: &'a mut u32,
    spans_expr: &'a TokenStream2,
    need_td: bool,
    cur_fvar: &'a Ident,
    cur_is_boxed: bool,
}

#[derive(Clone)]
enum FollowExpr {
    Static(Vec<u64>),
    Dyn(TokenStream2),
}

const MAX_BATCH_CHAIN: usize = 4;

#[derive(Clone)]
struct PendingResume {
    ops: Vec<Op>,
    active: Vec<ActiveRule>,
    child_nt: u32,
    child_parent_slot: u16,
    follow: Option<FollowExpr>,
    follow_var: Option<Ident>,
    takes_follow: bool,
    /// When `Some((slot, rule))`, that `Class::Sep` rule's leading item
    /// carriers were already moved into the child `ListCont` `Vec` (avoiding
    /// `Vec::insert(0, first)` and omitting those carriers from `Cont`).
    sep_seeded_rule: Option<(u16, u32)>,
}

#[derive(Clone)]
struct ListSink {
    list_nt: u32,
    item_ty: TokenStream2,
    acc_var: Ident,
    follow_var: Option<Ident>,
    deep_var: Option<Ident>,
    tail_f_upd: Option<TokenStream2>,
    in_list_loop: bool,
}

struct ExtraCont {
    id: u32,
    saved_slots: Vec<(Ident, TokenStream2)>,
    saved_follows: Vec<Ident>,
    pending_resumes: Vec<PendingResume>,
    next_slot: u16,
    list_sink: Option<ListSink>,
}

struct CyclicState {
    scc: u32,
    extra_conts: Vec<ExtraCont>,
    next_cid: u32,
}

#[derive(Clone)]
enum BatchMode {
    Acyclic,
    DirectVal,
    Cyclic { scc: u32, in_resume: bool },
}
