//! Unified `WalkIr`-driven macro emitter for predictive grammars.
//!
//! Replaces the separate `Frames` and `Regions` emitters with a single code
//! generator backed by [`parso_core::walk_ir::WalkIr`]:
//!
//! - **Batch engine (`__parso_walk_batch`)**: hot state in direct local refs,
//!   `#[inline(always)]` functions for acyclic NTs, direct left-to-right loops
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
    /// `__parso_walk_batch`, `__parso_semantics_tokens`, and
    /// `#[doc(hidden)] pub fn __parso_parse_tokens_lr`.
    pub(super) batch_fn: TokenStream2,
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
) -> syn::Result<WalkOut> {
    let ctx = Ctx::new(model, ir, runtime, nesting);
    let helpers = ctx.emit_helpers();
    let batch_fn = ctx.emit_batch(&helpers)?;
    let session_items = ctx.emit_session(tokens, ignored)?;
    Ok(WalkOut { session_items, batch_fn })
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

        Ctx {
            model,
            ir,
            runtime,
            nesting,
            is_forward_list,
            const_follow,
            takes_follow,
            any_follow_arg,
            frame_takes_follow,
            frame_const_follow,
            follow_ty,
            rule_needs_began,
            rule_is_commit,
            cyclic_sccs,
            scc_frames,
            scc_nts,
            scc_val_nts,
            frame_scc,
            any_tail_jump,
            syms_of,
            carriers_of,
            start: ir.start,
        }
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
    fn follow_expr(&self, f: FollowRef, caller_follow: Option<&FollowExpr>) -> FollowExpr {
        match f {
            FollowRef::Static(m) => FollowExpr::Static(self.mask_bits(m).to_vec()),
            FollowRef::Union(m) => {
                let mb = self.mask_bits(m);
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
                #[inline(always)]
                fn __parso_mask_has(mask: #follow_ty, k: u8) -> bool {
                    #has_body
                }
            }
        } else {
            TokenStream2::new()
        };
        quote! {
            #[inline(always)]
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

    fn single_chainable_rec_rule(&self, nt: u32) -> Option<u32> {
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
            #[inline(always)]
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

    fn scc_val_wrap(&self, scc: u32, nt: u32, expr: TokenStream2) -> TokenStream2 {
        if self.scc_val_nts[&scc].is_empty() {
            quote! { () }
        } else if self.is_silent_nt(nt) {
            let vty = format_ident!("Val_{scc}");
            quote! { #vty::Unit }
        } else {
            let vty = format_ident!("Val_{scc}");
            let var = format_ident!("V{nt}");
            quote! { #vty::#var(#expr) }
        }
    }

    fn scc_val_unwrap(&self, scc: u32, nt: u32, expr: TokenStream2) -> TokenStream2 {
        if self.is_silent_nt(nt) {
            quote! { () }
        } else {
            let vty = format_ident!("Val_{scc}");
            let var = format_ident!("V{nt}");
            quote! { match #expr { #vty::#var(v) => v, _ => ::core::unreachable!("cyclic val") } }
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
        let limit_us = limit as usize;
        let stmt = quote! {
            let __deep = match (#deep0).checked_add(1u32) {
                ::core::option::Option::Some(d) => d,
                ::core::option::Option::None => {
                    let __off = spans.get((#end_expr).saturating_sub(1)).map_or(input.len(), |&(from, _)| from as usize);
                    return ::core::result::Result::Err(BatchErr::Finding(Error::Syntax(#rt::error::Error::limit(__off, "nesting", #limit_us))));
                }
            };
            if __deep > #limit {
                let __off = spans.get((#end_expr).saturating_sub(1)).map_or(input.len(), |&(from, _)| from as usize);
                return ::core::result::Result::Err(BatchErr::Finding(Error::Syntax(#rt::error::Error::limit(__off, "nesting", #limit_us))));
            }
        };
        (stmt, quote! { __deep })
    }

    fn sess_nesting_check(&self, rule: u32, deep0: TokenStream2, end_expr: TokenStream2) -> (TokenStream2, TokenStream2) {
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
                    let __off = spans.of().get((#end_expr).saturating_sub(1)).map_or(input.len(), |&(from, _)| from as usize);
                    *first = ::core::option::Option::Some(Error::Syntax(#rt::error::Error::limit(__off, "nesting", #limit_us)));
                    return Outcome::Finding;
                }
            };
            if __deep > #limit {
                let __off = spans.of().get((#end_expr).saturating_sub(1)).map_or(input.len(), |&(from, _)| from as usize);
                *first = ::core::option::Option::Some(Error::Syntax(#rt::error::Error::limit(__off, "nesting", #limit_us)));
                return Outcome::Finding;
            }
        };
        (stmt, quote! { __deep })
    }

    // -----------------------------------------------------------------------
    // Batch emitter
    // -----------------------------------------------------------------------

    fn emit_batch(&self, helpers: &TokenStream2) -> syn::Result<TokenStream2> {
        let start = self.start;
        let start_ty = self.nt_ret_ty(start);
        let rt = self.runtime;
        let span_of = self.span_of_fn();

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

        let start_call = self.batch_call_nt_expr(
            start,
            FollowRef::Static(self.intern_eof_fallback_mask()),
            None,
        );
        let start_call = match self.ir.nts[start as usize].scc_kind {
            SccKind::Cyclic => {
                let scc = self.ir.nts[start as usize].scc;
                let sfn = format_ident!("batch_scc_{scc}");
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
                    let uw = self.scc_val_unwrap(scc, start, quote! { __ret.0 });
                    quote! { { let __ret = #raw; #uw } }
                } else {
                    self.scc_val_unwrap(scc, start, raw)
                }
            }
            _ => {
                let _ = start_call;
                let fn_name = format_ident!("batch_nt_{start}");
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

    fn intern_eof_fallback_mask(&self) -> u32 {
        0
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
        let sw_args = self.batch_sw_args();
        match self.ir.nts[nt as usize].scc_kind {
            SccKind::Cyclic => {
                let scc = self.ir.nts[nt as usize].scc;
                let sfn = format_ident!("batch_scc_{scc}");
                let entry_lit = Literal::u32_unsuffixed(nt);
                quote! { #sfn(input, spans, kinds, pos, la, state, #entry_lit #sw_args #f_arg)? }
            }
            _ => {
                let fn_name = format_ident!("batch_nt_{nt}");
                quote! { #fn_name(input, spans, kinds, pos, la, state #sw_args #f_arg)? }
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
        quote! {
            *pos += 1;
            *la = kinds.get(*pos).copied().unwrap_or(#rt::source::TK_END);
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
            code.extend(quote! { let #bv = *pos as u32; });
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
        cyc: &mut CyclicState,
    ) -> TokenStream2 {
        let cty = format_ident!("Cont_{scc}");
        // Fast path: single unchained frame at slot base 0 reuses `F{frame_id}` directly.
        if all_pending.len() == 1 && all_pending[0].active[0].slot == 0 && !all_pending[0].takes_follow {
            let fslots = self.ir.frame_slots(frame_id);
            return self.batch_build_cont(frame_id, fslots, caller_follow);
        }
        if all_pending.len() == 1 && all_pending[0].active[0].slot == 0 {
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
                        saved_slots.push((bv, quote! { u32 }));
                    }
                }
                if self.nesting.is_some() {
                    let dv = Self::deep_var(ar.slot);
                    if seen.insert(dv.to_string()) {
                        saved_slots.push((dv, quote! { u32 }));
                    }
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
        });
        quote! { #cty::#cvar { #(#inits)* } }
    }

    fn emit_inline_resume_chain(
        &self,
        mut pending: Vec<PendingResume>,
        cv_expr: Option<TokenStream2>,
        cd_expr: Option<TokenStream2>,
        next_slot: u16,
        chain_depth: usize,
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
            BatchMode::Cyclic { scc },
            Some((cyc, &pending, r_next, chain_depth)),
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
        mut cyc_ctx: Option<(&mut CyclicState, &[PendingResume], u16, usize)>,
    ) -> syn::Result<TokenStream2> {
        let mut code = TokenStream2::new();
        let adv = self.batch_advance();
        for &op in ops {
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
                        code.extend(quote! { let #bv = *pos as u32; });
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
                        if *la != #pat { return ::core::result::Result::Err(BatchErr::Syntax(*pos)); }
                    });
                    if payload {
                        let var = Self::slot_var(top.slot, d);
                        code.extend(quote! {
                            let #var: &'i Text = spans.get(*pos).and_then(|&(s, e)| input.get(s as usize..e as usize)).unwrap_or_default();
                        });
                    }
                    code.extend(adv.clone());
                    top.next_sym += 1;
                }
                Op::LeafChild { col, payload, rule, parent_slot } => {
                    let top = active.last_mut().expect("active rule");
                    let d = top.next_sym;
                    let pat = self.kind_pat(col);
                    code.extend(quote! {
                        if *la != #pat { return ::core::result::Result::Err(BatchErr::Syntax(*pos)); }
                    });
                    let need_span = self.rule_needs_began[rule as usize];
                    let need_end = need_span || self.nesting.is_some();
                    if need_end {
                        code.extend(quote! { let __leaf_at = *pos as u32; });
                    }
                    let mut taken = Vec::new();
                    if payload {
                        code.extend(quote! {
                            let __leaf_txt: &'i Text = spans.get(*pos).and_then(|&(s, e)| input.get(s as usize..e as usize)).unwrap_or_default();
                        });
                        taken.push(quote! { __leaf_txt });
                    }
                    code.extend(adv.clone());
                    if let ReduceSchedule::Lazy(m) = self.ir.rules[rule as usize].schedule {
                        let check = self.bits_pat_check(quote! { *la }, self.mask_bits(m));
                        code.extend(quote! {
                            if !(#check) { return ::core::result::Result::Err(BatchErr::Syntax(*pos)); }
                        });
                    }
                    if need_span {
                        code.extend(quote! {
                            let span = __parso_walk_span_of(spans, __leaf_at, __leaf_at + 1);
                        });
                    }
                    let call = self.emit_value(rule, &taken)?;
                    let var = Self::slot_var(top.slot, d);
                    let carries = self.model.carries(&self.syms_of[top.rule as usize][d]);
                    let (nest_stmt, deep_expr) = self.batch_nesting_check(rule, quote! { 0u32 }, quote! { (__leaf_at + 1) as usize });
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
                    code.extend(quote! {
                        if !(#check) { return ::core::result::Result::Err(BatchErr::Syntax(*pos)); }
                    });
                    if self.rule_needs_began[rule as usize] {
                        code.extend(quote! { let span = __parso_walk_span_of(spans, *pos as u32, *pos as u32); });
                    }
                    let call = self.emit_value(rule, &[])?;
                    let var = Self::slot_var(top.slot, d);
                    let carries = self.model.carries(&self.syms_of[top.rule as usize][d]);
                    let (nest_stmt, deep_expr) = self.batch_nesting_check(rule, quote! { 0u32 }, quote! { *pos });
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
                            let uw = self.scc_val_unwrap(scc, nt, quote! { __cv });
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
                        let uw = self.scc_val_unwrap(scc, nt, quote! { __cv });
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
                    let check = self.bits_pat_check(quote! { *la }, self.mask_bits(mask_id));
                    code.extend(quote! {
                        if !(#check) { return ::core::result::Result::Err(BatchErr::Syntax(*pos)); }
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
                        code.extend(quote! { let span = __parso_walk_span_of(spans, #bv, *pos as u32); });
                    }
                    let call = self.emit_value(rule, &taken)?;
                    let deep0 = if self.nesting.is_some() {
                        let dv = Self::deep_var(slot);
                        quote! { #dv }
                    } else {
                        quote! { 0u32 }
                    };
                    let (nest_stmt, deep_expr) = self.batch_nesting_check(rule, deep0, quote! { *pos });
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
                            BatchMode::Cyclic { scc } => {
                                if !self.is_silent_nt(lhs) {
                                    code.extend(quote! { let __out = (#call).map_err(|e| BatchErr::Finding(Error::Semantic(e)))?; });
                                } else {
                                    code.extend(quote! { let _ = (#call).map_err(|e| BatchErr::Finding(Error::Semantic(e)))?; });
                                }
                                code.extend(nest_stmt);
                                if let Some((ref mut cyc, pending, next_slot, chain_depth)) = cyc_ctx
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
                                        cyc,
                                    )?;
                                    code.extend(resumed);
                                } else {
                                    let wrapped = self.scc_val_wrap(scc, lhs, quote! { __out });
                                    if self.nesting.is_some() {
                                        code.extend(quote! {
                                            let __merged = cur_tail_deep.max(#deep_expr);
                                            cur_tail_deep = 0;
                                            todo = Todo::Resume(#wrapped, __merged);
                                            continue 'scc;
                                        });
                                    } else {
                                        code.extend(quote! {
                                            todo = Todo::Resume(#wrapped);
                                            continue 'scc;
                                        });
                                    }
                                }
                            }
                            BatchMode::TailLoopSilent | BatchMode::TailLoopList { .. } | BatchMode::CollectBase { .. } | BatchMode::CollectTail { .. } => {
                                unreachable!("handled in dedicated emitter");
                            }
                        },
                    }
                }
                Op::TailJump { nt, follow } => match mode {
                    BatchMode::Cyclic { .. } => {
                        if let Some((_, pending, _, _)) = cyc_ctx.as_ref() {
                            debug_assert!(pending.is_empty(), "TailJump cannot run with pending inline resumes");
                        }
                        let f_expr = self.follow_arg_for_callee(nt, follow, caller_follow);
                        let set_follow = f_expr.map(|e| quote! { follow = #e; });
                        if self.nesting.is_some() {
                            let dv = Self::deep_var(active[0].slot);
                            code.extend(quote! { cur_tail_deep = cur_tail_deep.max(#dv); });
                        }
                        let active_follow = if self.takes_follow[nt as usize] {
                            FollowExpr::Dyn(quote! { follow })
                        } else if let Some(bits) = &self.const_follow[nt as usize] {
                            FollowExpr::Static(bits.clone())
                        } else {
                            FollowExpr::Static(vec![0u64; self.ir.mask_words])
                        };
                        let disp = self.emit_nt_dispatch(
                            nt,
                            quote! { *la },
                            &active_follow,
                            quote! { return ::core::result::Result::Err(BatchErr::Syntax(*pos)); },
                            |r, _is_empty| {
                                let rlit = Literal::u32_unsuffixed(r);
                                Ok(quote! {
                                    todo = Todo::EnterRule(#rlit);
                                    continue 'scc;
                                })
                            },
                        )?;
                        code.extend(quote! {
                            #set_follow
                            #disp
                        });
                    }
                    _ => unreachable!("TailJump outside Cyclic"),
                },
                Op::PushFrame { frame_id, target_nt, follow } => {
                    let BatchMode::Cyclic { scc } = mode else {
                        unreachable!("PushFrame outside Cyclic");
                    };
                    let (cyc, outer_pending, next_slot, chain_depth) = cyc_ctx.as_mut().expect("cyc_ctx in Cyclic mode");
                    let fp = &self.ir.frames[frame_id as usize];
                    let fslots = self.ir.frame_slots(frame_id);
                    debug_assert_eq!(fslots.len(), active.len());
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
                        && cyc.extra_conts.len() < 64
                        && rec_opt.is_some()
                        && !already_held;

                    if can_chain {
                        let rec_r = rec_opt.expect("checked");
                        let disp = self.emit_nt_dispatch(
                            target_nt,
                            quote! { *la },
                            &fe,
                            quote! { return ::core::result::Result::Err(BatchErr::Syntax(*pos)); },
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
                                        prefix.extend(quote! { let #bv = *pos as u32; });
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
                                        BatchMode::Cyclic { scc },
                                        Some((*cyc, &all_pending, rec_next, *chain_depth + 1)),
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
                        if has_direct {
                            let cont_expr = self.make_batch_cont_push(
                                scc,
                                frame_id,
                                caller_follow,
                                &all_pending,
                                child_slot_base,
                                *cyc,
                            );
                            let disp = self.emit_nt_dispatch(
                                target_nt,
                                quote! { *la },
                                &fe,
                                quote! { return ::core::result::Result::Err(BatchErr::Syntax(*pos)); },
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
                                            continue 'scc;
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
                                *cyc,
                            );
                            let disp = self.emit_nt_dispatch(
                                target_nt,
                                quote! { *la },
                                &fe,
                                quote! { return ::core::result::Result::Err(BatchErr::Syntax(*pos)); },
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
                                        continue 'scc;
                                    })
                                },
                            )?;
                            code.extend(disp);
                        }
                    }
                    // After `PushFrame`, execution either diverged (`continue 'scc`) or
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
                fields.push((Self::began_var(fs.slot), quote! { u32 }, None));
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
        let fn_name = format_ident!("batch_nt_{a}");
        let ret_ty = self.batch_ret_ty(self.nt_ret_ty(a));
        let (f_param, f_expr) = self.batch_follow_param(a);
        let active_follow = self.effective_follow_for_nt(a, "follow");

        let batch_generics = self.batch_generics();
        let batch_spans_ty = self.batch_spans_ty();
        let sw_params = self.batch_sw_params();
        let sw_args = self.batch_sw_args();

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
                quote! { ::core::result::Result::Err(BatchErr::Syntax(*pos)) },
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
                    let first_item = self.emit_item_tuple(r, syms.len() - 1, &taken);
                    let tail_into = format_ident!("batch_nt_{tail_nt}_into");
                    let tf = self.follow_arg_for_callee(tail_nt, tail_follow, f_expr.as_ref()).map(|e| quote! { , #e });
                    let mut out_check = TokenStream2::new();
                    if let ReduceSchedule::Lazy(m) = self.ir.rules[r as usize].schedule {
                        let check = self.bits_pat_check(quote! { *la }, self.mask_bits(m));
                        out_check.extend(quote! {
                            if !(#check) { return ::core::result::Result::Err(BatchErr::Syntax(*pos)); }
                        });
                    }
                    if self.nesting.is_some() {
                        Ok(quote! {
                            #init_deep
                            #prefix_code
                            let mut __out = ::std::vec![#first_item];
                            let __td = #tail_into(input, spans, kinds, pos, la, state, &mut __out #sw_args #tf)?;
                            #out_check
                            ::core::result::Result::Ok((__out, deep_0.max(__td)))
                        })
                    } else {
                        Ok(quote! {
                            #prefix_code
                            let mut __out = ::std::vec![#first_item];
                            #tail_into(input, spans, kinds, pos, la, state, &mut __out #sw_args #tf)?;
                            #out_check
                            ::core::result::Result::Ok(__out)
                        })
                    }
                },
            )?;
            return Ok(quote! {
                #[inline(always)]
                fn #fn_name #batch_generics(
                    input: &'i Text,
                    spans: #batch_spans_ty,
                    kinds: &[u8],
                    pos: &mut usize,
                    la: &mut u8,
                    state: &mut S
                    #sw_params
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
            quote! { ::core::result::Result::Err(BatchErr::Syntax(*pos)) },
            |r, _is_empty| {
                let rp = &self.ir.rules[r as usize];
                let ops = &self.ir.ops[rp.ops_start as usize..(rp.ops_start + rp.ops_len) as usize];
                let mut code = TokenStream2::new();
                if self.rule_needs_began[r as usize] {
                    code.extend(quote! { let began_0 = *pos as u32; });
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
        Ok(quote! {
            #[inline(always)]
            fn #fn_name #batch_generics(
                input: &'i Text,
                spans: #batch_spans_ty,
                kinds: &[u8],
                pos: &mut usize,
                la: &mut u8,
                state: &mut S
                #sw_params
                #f_param
            ) -> #ret_ty {
                #body
            }
        })
    }

    fn emit_batch_tail_loop(&self, a: u32) -> syn::Result<TokenStream2> {
        let fn_name = format_ident!("batch_nt_{a}");
        let is_silent = self.is_silent_nt(a);
        let (f_param, f_expr) = self.batch_follow_param(a);
        let f_param_mut = if self.takes_follow[a as usize] {
            let fty = &self.follow_ty;
            quote! { , mut follow: #fty }
        } else {
            TokenStream2::new()
        };
        let batch_generics = self.batch_generics();
        let batch_spans_ty = self.batch_spans_ty();
        let sw_params = self.batch_sw_params();
        let sw_args = self.batch_sw_args();

        if is_silent {
            let ret_ty = self.batch_ret_ty(quote! { () });
            let ret_body = self.emit_batch_tail_loop_raw(a, false)?;
            Ok(quote! {
                #[inline(always)]
                fn #fn_name #batch_generics(
                    input: &'i Text,
                    spans: #batch_spans_ty,
                    kinds: &[u8],
                    pos: &mut usize,
                    la: &mut u8,
                    state: &mut S
                    #sw_params
                    #f_param_mut
                ) -> #ret_ty {
                    #ret_body
                }
            })
        } else {
            let into_name = format_ident!("batch_nt_{a}_into");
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
                    let __d = #into_name(input, spans, kinds, pos, la, state, &mut out #sw_args #f_pass)?;
                    ::core::result::Result::Ok((out, __d))
                }
            } else {
                quote! {
                    let mut out = ::std::vec::Vec::new();
                    #into_name(input, spans, kinds, pos, la, state, &mut out #sw_args #f_pass)?;
                    ::core::result::Result::Ok(out)
                }
            };
            Ok(quote! {
                #[inline(always)]
                fn #into_name #batch_generics(
                    input: &'i Text,
                    spans: #batch_spans_ty,
                    kinds: &[u8],
                    pos: &mut usize,
                    la: &mut u8,
                    state: &mut S,
                    out: &mut ::std::vec::Vec<#item_ty>
                    #sw_params
                    #f_param_mut
                ) -> #into_ret {
                    #into_body
                }

                #[inline(always)]
                fn #fn_name #batch_generics(
                    input: &'i Text,
                    spans: #batch_spans_ty,
                    kinds: &[u8],
                    pos: &mut usize,
                    la: &mut u8,
                    state: &mut S
                    #sw_params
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
        let dispatch = self.emit_nt_dispatch(
            a,
            quote! { *la },
            &active_follow,
            quote! { return ::core::result::Result::Err(BatchErr::Syntax(*pos)); },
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
                        let item = self.emit_item_tuple(r, syms.len() - 1, &taken);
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
                        let check = self.bits_pat_check(quote! { *la }, self.mask_bits(m));
                        code.extend(quote! {
                            if !(#check) { return ::core::result::Result::Err(BatchErr::Syntax(*pos)); }
                        });
                    }
                    if is_list && !syms.is_empty() {
                        let mut taken = BTreeMap::new();
                        for (d, _, _) in &self.carriers_of[r as usize] {
                            taken.insert(*d, { let v = Self::slot_var(0, *d); quote! { #v } });
                        }
                        let item = self.emit_item_tuple(r, syms.len(), &taken);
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
        let fn_name = format_ident!("batch_nt_{a}");
        let ret_val_ty = self.nt_ret_ty(a);
        let ret_ty = self.batch_ret_ty(ret_val_ty);
        let (f_param, f_expr) = self.batch_follow_param(a);
        let f_param_mut = if self.takes_follow[a as usize] {
            let fty = &self.follow_ty;
            quote! { , mut follow: #fty }
        } else {
            TokenStream2::new()
        };
        let _ = f_param;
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
                fdefs.push(quote! { began: u32, });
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
                let check = self.bits_pat_check(quote! { *la }, self.mask_bits(m));
                quote! {
                    if !(#check) { return ::core::result::Result::Err(BatchErr::Syntax(*pos)); }
                }
            } else {
                TokenStream2::new()
            };
            let span_stmt = if self.rule_needs_began[r as usize] {
                quote! { let span = __parso_walk_span_of(spans, began, *pos as u32); }
            } else {
                TokenStream2::new()
            };
            let call = self.emit_value(r, &taken)?;
            let deep0 = if self.nesting.is_some() {
                quote! { __acc_deep.max(child_deep) }
            } else {
                quote! { 0u32 }
            };
            let (nest_stmt, deep_expr) = self.batch_nesting_check(r, deep0, quote! { *pos });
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

        let dispatch = self.emit_nt_dispatch(
            a,
            quote! { *la },
            &active_follow,
            quote! { return ::core::result::Result::Err(BatchErr::Syntax(*pos)); },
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
                        code.extend(quote! { let began_0 = *pos as u32; });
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
                        code.extend(quote! { let began_0 = *pos as u32; });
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
                        code.extend(quote! { let span = __parso_walk_span_of(spans, began_0, *pos as u32); });
                    }
                    let call = self.emit_value(cr, &taken)?;
                    let deep0 = if self.nesting.is_some() { quote! { deep_0 } } else { quote! { 0u32 } };
                    let (nest_stmt, deep_expr) = self.batch_nesting_check(cr, deep0, quote! { *pos });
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

        let batch_generics = self.batch_generics();
        let batch_spans_ty = self.batch_spans_ty();
        let sw_params = self.batch_sw_params();
        Ok(quote! {
            #[inline(always)]
            fn #fn_name #batch_generics(
                input: &'i Text,
                spans: #batch_spans_ty,
                kinds: &[u8],
                pos: &mut usize,
                la: &mut u8,
                state: &mut S
                #sw_params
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
        let sfn = format_ident!("batch_scc_{scc}");
        let cty = format_ident!("Cont_{scc}");
        let vty_name = format_ident!("Val_{scc}");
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
                BatchMode::Cyclic { scc },
                Some((&mut cyc_state, &[], r_next, 0)),
            )?;
            let restore_td = self.nesting.map(|_| quote! { cur_tail_deep = saved_tail_deep; });
            let bind_child = if !self.is_silent_nt(child_nt) {
                let uw = self.scc_val_unwrap(scc, child_nt, quote! { __child_val });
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

        // Emit direct entry NT dispatch (no `Todo::Enter` bounce!).
        let mut enter_nt_arms = Vec::new();
        for &a in &self.scc_nts[&scc] {
            let alit = Literal::u32_unsuffixed(a);
            let active_follow = if self.takes_follow[a as usize] {
                FollowExpr::Dyn(quote! { follow })
            } else if let Some(bits) = &self.const_follow[a as usize] {
                FollowExpr::Static(bits.clone())
            } else {
                FollowExpr::Static(vec![0u64; self.ir.mask_words])
            };
            let disp = self.emit_nt_dispatch(
                a,
                quote! { *la },
                &active_follow,
                quote! { return ::core::result::Result::Err(BatchErr::Syntax(*pos)); },
                |r, _is_empty| {
                    let rlit = Literal::u32_unsuffixed(r);
                    Ok(quote! { Todo::EnterRule(#rlit) })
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
                    code.extend(quote! { let began_0 = *pos as u32; });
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
                    BatchMode::Cyclic { scc },
                    Some((&mut cyc_state, &[], r_next, 0)),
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

            let child_nt = pending.last().expect("pending").child_nt;
            let cv = (!self.is_silent_nt(child_nt)).then(|| self.scc_val_unwrap(scc, child_nt, quote! { __child_val }));
            let cd = self.nesting.map(|_| quote! { __child_deep });
            let restore_td = self.nesting.map(|_| quote! { cur_tail_deep = saved_tail_deep; });
            let body = self.emit_inline_resume_chain(pending, cv, cd, next_slot, 0, &mut cyc_state)?;
            resume_arms.push(quote! {
                #cty::#cvar { #(#fnames)* } => {
                    #restore_td
                    #body
                }
            });
        }

        let (todo_def, resume_match, init_td) = if self.nesting.is_some() {
            (
                quote! {
                    enum Todo<'i, S: Semantics<'i>> {
                        EnterRule(u32),
                        Resume(#vty, u32),
                        #[allow(dead_code)]
                        __Never(::core::convert::Infallible, ::core::marker::PhantomData<(&'i (), S)>),
                    }
                },
                quote! {
                    Todo::Resume(__child_val, __child_deep) => {
                        let ::core::option::Option::Some(__frame) = conts.pop() else {
                            return ::core::result::Result::Ok((__child_val, __child_deep));
                        };
                        (__frame, __child_val, __child_deep)
                    }
                },
                quote! { let mut cur_tail_deep = 0u32; },
            )
        } else {
            (
                quote! {
                    enum Todo<'i, S: Semantics<'i>> {
                        EnterRule(u32),
                        Resume(#vty),
                        #[allow(dead_code)]
                        __Never(::core::convert::Infallible, ::core::marker::PhantomData<(&'i (), S)>),
                    }
                },
                quote! {
                    Todo::Resume(__child_val) => {
                        let ::core::option::Option::Some(__frame) = conts.pop() else {
                            return ::core::result::Result::Ok(__child_val);
                        };
                        (__frame, __child_val)
                    }
                },
                TokenStream2::new(),
            )
        };
        let destruct_res = if self.nesting.is_some() {
            quote! { let (__frame, __child_val, __child_deep) = match todo { #resume_match _ => ::core::unreachable!() }; }
        } else {
            quote! { let (__frame, __child_val) = match todo { #resume_match _ => ::core::unreachable!() }; }
        };

        let batch_generics = self.batch_generics();
        let batch_spans_ty = self.batch_spans_ty();
        let sw_params = self.batch_sw_params();
        let _ = (scc, f_expr);
        Ok(quote! {
            #val_enum_def
            fn #sfn #batch_generics(
                input: &'i Text,
                spans: #batch_spans_ty,
                kinds: &[u8],
                pos: &mut usize,
                la: &mut u8,
                state: &mut S,
                entry_nt: u32
                #sw_params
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
                    match todo {
                        Todo::EnterRule(__er) => match __er {
                            #(#enter_rule_arms)*
                            _ => ::core::unreachable!("cyclic entry rule"),
                        },
                        _ => {
                            #destruct_res
                            match __frame {
                                #(#resume_arms)*
                                #cty::__Never(n, _) => match n {},
                            }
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

        // Build `SessFrame` variants & execution arms.
        let mut frame_variants = Vec::new();
        let mut frame_arms = Vec::new();
        let mut collect_enums = Vec::new();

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
                let disp = self.emit_nt_dispatch(
                    nt,
                    quote! { __k },
                    &active_f,
                    quote! { *#pc_var = #cur_pc; return Outcome::Refused; },
                    |r, _is_empty| {
                        let PlanSym::Term(_col) = self.syms_of[r as usize][0] else {
                            unreachable!("1-token eager rule");
                        };
                        let payload = self.model.carries(&self.syms_of[r as usize][0]);
                        let get_txt = payload.then(|| {
                            quote! {
                                let __st_txt: &'i Text = spans.of().get(__at).and_then(|&(s, e)| input.get(s as usize..e as usize)).unwrap_or_default();
                            }
                        });
                        let taken = if payload { vec![quote! { __st_txt }] } else { Vec::new() };
                        let span_stmt = self.rule_needs_began[r as usize].then(|| {
                            quote! { let span = __parso_walk_span_of(spans.of(), __at as u32, __at as u32 + 1); }
                        });
                        let call = self.emit_value(r, &taken)?;
                        let (nest_stmt, deep_expr) = self.sess_nesting_check(r, quote! { 0u32 }, quote! { __at + 1 });
                        let assign = if let Some(sv) = store_var {
                            quote! {
                                *#sv = ::core::option::Option::Some(match #call {
                                    ::core::result::Result::Ok(v) => v,
                                    ::core::result::Result::Err(e) => {
                                        *first = ::core::option::Option::Some(Error::Semantic(e));
                                        *#pc_var = #cur_pc;
                                        return Outcome::Finding;
                                    }
                                });
                            }
                        } else {
                            quote! {
                                if let ::core::result::Result::Err(e) = #call {
                                    *first = ::core::option::Option::Some(Error::Semantic(e));
                                    *#pc_var = #cur_pc;
                                    return Outcome::Finding;
                                }
                            }
                        };
                        let merge = deep_var.map(|dv| quote! { *#dv = (*#dv).max(#deep_expr); });
                        let cc = self.rule_is_commit[r as usize].then(|| {
                            quote! {
                                committed.push(*pos as u32);
                                *budget = (*budget).saturating_sub(1);
                                if *budget == 0 {
                                    *#pc_var = #next_pc;
                                    *pending = true;
                                    return Outcome::Output;
                                }
                            }
                        });
                        Ok(quote! {
                            let __at = *pos;
                            *pos += 1;
                            if let ::core::option::Option::Some(__told) = *told {
                                __told(&mut *state, __k, spans.of()[__at].0);
                            }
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
                        let ::core::option::Option::Some(__k) = Self::peek(src, *pos, kinds, *eof) else {
                            *#pc_var = #cur_pc;
                            return Outcome::NeedInput;
                        };
                        #disp
                    }
                }));
            }
            // Fast path 2: nullable `TailLoop`/`CollectLoop` empty hit (e.g. XML `attrs`, `misc`, `more`).
            if matches!(self.ir.nts[nt as usize].scc_kind, SccKind::TailLoop | SccKind::CollectLoop)
                && let Some(er) = self.ir.nts[nt as usize].empty_rule
                && !self.rule_is_commit[er as usize]
            {
                let fe = self.follow_expr(follow, cf_expr);
                let check = self.follow_has_check(quote! { __k }, &fe);
                let f_init = self.follow_arg_for_callee(nt, follow, cf_expr);
                let on_pause = quote! { *#pc_var = #cur_pc; };
                let before_push = quote! { *#pc_var = #recv_pc; #save_td };
                let push_code = make_push(nt, f_init, &on_pause, &before_push)?;
                let span_stmt = self.rule_needs_began[er as usize].then(|| {
                    quote! { let span = __parso_walk_span_of(spans.of(), *pos as u32, *pos as u32); }
                });
                let call = self.emit_value(er, &[])?;
                let (nest_stmt, deep_expr) = self.sess_nesting_check(er, quote! { 0u32 }, quote! { *pos });
                let assign = if let Some(sv) = store_var {
                    quote! {
                        *#sv = ::core::option::Option::Some(match #call {
                            ::core::result::Result::Ok(v) => v,
                            ::core::result::Result::Err(e) => {
                                *first = ::core::option::Option::Some(Error::Semantic(e));
                                *#pc_var = #cur_pc;
                                return Outcome::Finding;
                            }
                        });
                    }
                } else {
                    quote! {
                        if let ::core::result::Result::Err(e) = #call {
                            *first = ::core::option::Option::Some(Error::Semantic(e));
                            *#pc_var = #cur_pc;
                            return Outcome::Finding;
                        }
                    }
                };
                let merge = deep_var.map(|dv| quote! { *#dv = (*#dv).max(#deep_expr); });
                return Ok(Some(quote! {
                    if #local_pc == #cur_pc {
                        let ::core::option::Option::Some(__k) = Self::peek(src, *pos, kinds, *eof) else {
                            *#pc_var = #cur_pc;
                            return Outcome::NeedInput;
                        };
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
                    Ok(quote! {
                        #bind_nf
                        #before_push
                        frames.push(SessFrame::#fvar { #(#inits)* });
                        #reset_td
                    })
                }
                SccKind::CollectLoop => {
                    let fvar = format_ident!("CL{nt}");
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
                        frames.push(SessFrame::#fvar { #(#inits)* });
                        #reset_td
                    })
                }
                SccKind::Acyclic | SccKind::Cyclic => {
                    let is_cyc = self.ir.nts[nt as usize].scc_kind == SccKind::Cyclic;
                    let disp = self.emit_nt_dispatch(
                        nt,
                        quote! { __k },
                        &active_f,
                        quote! { #on_pause return Outcome::Refused; },
                        |r, _is_empty| {
                            let init = self.sess_init_rule_frame(r, self.takes_follow[nt as usize].then(|| quote! { __nf }), need_td);
                            let td_reset = (is_cyc && need_td).then(|| quote! { *cur_tail_deep = 0; });
                            Ok(quote! {
                                #before_push
                                frames.push(#init);
                                #td_reset
                            })
                        },
                    )?;
                    Ok(quote! {
                        let ::core::option::Option::Some(__k) = Self::peek(src, *pos, kinds, *eof) else { #on_pause return Outcome::NeedInput; };
                        #bind_nf
                        #disp
                    })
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

        // Helper closure to emit a linear sequence of ops as a state machine arm
        // on a `SessFrame` variant (`R{r}` or `F{f}`).
        let emit_op_seq_arms = |owner_label: String,
                                ops: &[Op],
                                mut active: Vec<ActiveRule>,
                                start_pc: u16,
                                fields_all: &[(Ident, TokenStream2)],
                                has_follow: bool,
                                static_follow: Option<Vec<u64>>,
                                is_cyclic: bool,
                                is_frame: bool,
                                frame_id_opt: Option<u32>,
                                scc_opt: Option<u32>|
         -> syn::Result<TokenStream2> {
            let mut pc = start_pc;
            let mut arms = Vec::new();
            let cf_expr = if has_follow {
                Some(FollowExpr::Dyn(quote! { (*follow) }))
            } else {
                static_follow.map(FollowExpr::Static)
            };
            let _ = (owner_label, is_frame, scc_opt);

            let commit_check = |commit: bool, next_pc: u16| -> TokenStream2 {
                if !commit {
                    return TokenStream2::new();
                }
                quote! {
                    committed.push(*pos as u32);
                    *budget = (*budget).saturating_sub(1);
                    if *budget == 0 {
                        *pc = #next_pc;
                        *pending = true;
                        return Outcome::Output;
                    }
                }
            };

            let _ = fields_all;
            let pc_var = format_ident!("pc");
            let local_pc = format_ident!("__p");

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
                            stmts.extend(quote! { *#bv = *pos as u32; });
                        }
                        if self.nesting.is_some() {
                            let dv = Self::deep_var(slot);
                            stmts.extend(quote! { *#dv = 0u32; });
                        }
                        let next_pc = pc + 1;
                        arms.push(quote! { if __p == #pc { #stmts __p = #next_pc; } });
                        pc = next_pc;
                        active.push(ActiveRule { rule: child_r, next_sym: 0, slot });
                        op_idx += 1;
                    }
                    Op::Shift { col, payload } => {
                        let top = active.last_mut().expect("active");
                        let d = top.next_sym;
                        let pat = self.kind_pat(col);
                        let cap = payload.then(|| {
                            let sv = Self::slot_var(top.slot, d);
                            quote! {
                                *#sv = ::core::option::Option::Some(
                                    spans.of().get(__at).and_then(|&(s, e)| input.get(s as usize..e as usize)).unwrap_or_default()
                                );
                            }
                        });
                        let next_pc = pc + 1;
                        arms.push(quote! {
                            if __p == #pc {
                                let ::core::option::Option::Some(__k) = Self::peek(src, *pos, kinds, *eof) else { *pc = #pc; return Outcome::NeedInput; };
                                if __k != #pat { *pc = #pc; return Outcome::Refused; }
                                let __at = *pos;
                                *pos += 1;
                                if let ::core::option::Option::Some(__told) = *told {
                                    __told(&mut *state, __k, spans.of()[__at].0);
                                }
                                #cap
                                __p = #next_pc;
                            }
                        });
                        pc = next_pc;
                        top.next_sym += 1;
                        op_idx += 1;
                    }
                    Op::LeafChild { col, payload, rule, parent_slot } => {
                        let top = active.last_mut().expect("active");
                        let d = top.next_sym;
                        let pat = self.kind_pat(col);
                        let sv = Self::slot_var(top.slot, d);
                        let carries = self.model.carries(&self.syms_of[top.rule as usize][d])
                            && !self.is_silent_nt(self.model.lhs(rule));
                        let lazy_mask = match self.ir.rules[rule as usize].schedule {
                            ReduceSchedule::Lazy(m) => Some(m),
                            _ => None,
                        };
                        let close_code = {
                            let mut taken = Vec::new();
                            if payload {
                                taken.push(if lazy_mask.is_some() {
                                    quote! { #sv.take().expect("leaf text") }
                                } else {
                                    quote! { __leaf_txt }
                                });
                            }
                            let span_stmt = self.rule_needs_began[rule as usize].then(|| {
                                quote! { let span = __parso_walk_span_of(spans.of(), __leaf_at, __leaf_at + 1); }
                            });
                            let call = self.emit_value(rule, &taken)?;
                            let (nest_stmt, deep_expr) = self.sess_nesting_check(rule, quote! { 0u32 }, quote! { (__leaf_at + 1) as usize });
                            let assign = if carries {
                                quote! { *#sv = ::core::option::Option::Some(match #call { ::core::result::Result::Ok(v) => v, ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *pc = #pc; return Outcome::Finding; } }); }
                            } else {
                                quote! { if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); *pc = #pc; return Outcome::Finding; } }
                            };
                            let merge = self.nesting.map(|_| {
                                let pdv = Self::deep_var(parent_slot);
                                quote! { *#pdv = (*#pdv).max(#deep_expr); }
                            });
                            quote! {
                                #span_stmt
                                #assign
                                #nest_stmt
                                #merge
                            }
                        };
                        if let Some(m) = lazy_mask {
                            let mid_pc = pc + 1;
                            let next_pc = pc + 2;
                            let cc = commit_check(self.rule_is_commit[rule as usize], next_pc);
                            let check = self.bits_pat_check(quote! { __k }, self.mask_bits(m));
                            let set_lb = quote! { *leaf_began = __at as u32; };
                            let span_stmt = self.rule_needs_began[rule as usize].then(|| {
                                quote! { let span = __parso_walk_span_of(spans.of(), *leaf_began, *leaf_began + 1); }
                            });
                            let taken = if payload {
                                vec![quote! { __leaf_txt }]
                            } else {
                                Vec::new()
                            };
                            let get_txt = payload.then(|| quote! { let __leaf_txt: &'i Text = spans.of().get(*leaf_began as usize).and_then(|&(s, e)| input.get(s as usize..e as usize)).unwrap_or_default(); });
                            let call = self.emit_value(rule, &taken)?;
                            let (nest_stmt, deep_expr) = self.sess_nesting_check(rule, quote! { 0u32 }, quote! { (*leaf_began + 1) as usize });
                            let assign = if carries {
                                quote! { *#sv = ::core::option::Option::Some(match #call { ::core::result::Result::Ok(v) => v, ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *pc = #mid_pc; return Outcome::Finding; } }); }
                            } else {
                                quote! { if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); *pc = #mid_pc; return Outcome::Finding; } }
                            };
                            let merge = self.nesting.map(|_| {
                                let pdv = Self::deep_var(parent_slot);
                                quote! { *#pdv = (*#pdv).max(#deep_expr); }
                            });
                            arms.push(quote! {
                                if __p == #pc {
                                    let ::core::option::Option::Some(__k) = Self::peek(src, *pos, kinds, *eof) else { *pc = #pc; return Outcome::NeedInput; };
                                    if __k != #pat { *pc = #pc; return Outcome::Refused; }
                                    let __at = *pos;
                                    *pos += 1;
                                    if let ::core::option::Option::Some(__told) = *told {
                                        __told(&mut *state, __k, spans.of()[__at].0);
                                    }
                                    #set_lb
                                    __p = #mid_pc;
                                }
                                if __p == #mid_pc {
                                    let ::core::option::Option::Some(__k) = Self::peek(src, *pos, kinds, *eof) else { *pc = #mid_pc; return Outcome::NeedInput; };
                                    if !(#check) { *pc = #mid_pc; return Outcome::Refused; }
                                    #get_txt
                                    #span_stmt
                                    #assign
                                    #nest_stmt
                                    #merge
                                    __p = #next_pc;
                                    #cc
                                }
                            });
                            pc = next_pc;
                        } else {
                            let next_pc = pc + 1;
                            let cc = commit_check(self.rule_is_commit[rule as usize], next_pc);
                            let get_txt = payload.then(|| {
                                quote! {
                                    let __leaf_txt: &'i Text = spans.of().get(__at).and_then(|&(s, e)| input.get(s as usize..e as usize)).unwrap_or_default();
                                }
                            });
                            arms.push(quote! {
                                if __p == #pc {
                                    let ::core::option::Option::Some(__k) = Self::peek(src, *pos, kinds, *eof) else { *pc = #pc; return Outcome::NeedInput; };
                                    if __k != #pat { *pc = #pc; return Outcome::Refused; }
                                    let __at = *pos;
                                    let __leaf_at = __at as u32;
                                    *pos += 1;
                                    if let ::core::option::Option::Some(__told) = *told {
                                        __told(&mut *state, __k, spans.of()[__at].0);
                                    }
                                    #get_txt
                                    #close_code
                                    __p = #next_pc;
                                    #cc
                                }
                            });
                            pc = next_pc;
                        }
                        top.next_sym += 1;
                        op_idx += 1;
                    }
                    Op::EmptyChild { rule, follow, parent_slot } => {
                        let top = active.last_mut().expect("active");
                        let d = top.next_sym;
                        let sv = Self::slot_var(top.slot, d);
                        let carries = self.model.carries(&self.syms_of[top.rule as usize][d])
                            && !self.is_silent_nt(self.model.lhs(rule));
                        let fe = self.follow_expr(follow, cf_expr.as_ref());
                        let check = self.follow_has_check(quote! { __k }, &fe);
                        let span_stmt = self.rule_needs_began[rule as usize].then(|| {
                            quote! { let span = __parso_walk_span_of(spans.of(), *pos as u32, *pos as u32); }
                        });
                        let call = self.emit_value(rule, &[])?;
                        let (nest_stmt, deep_expr) = self.sess_nesting_check(rule, quote! { 0u32 }, quote! { *pos });
                        let assign = if carries {
                            quote! { *#sv = ::core::option::Option::Some(match #call { ::core::result::Result::Ok(v) => v, ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *pc = #pc; return Outcome::Finding; } }); }
                        } else {
                            quote! { if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); *pc = #pc; return Outcome::Finding; } }
                        };
                        let merge = self.nesting.map(|_| {
                            let pdv = Self::deep_var(parent_slot);
                            quote! { *#pdv = (*#pdv).max(#deep_expr); }
                        });
                        let next_pc = pc + 1;
                        let cc = commit_check(self.rule_is_commit[rule as usize], next_pc);
                        arms.push(quote! {
                            if __p == #pc {
                                let ::core::option::Option::Some(__k) = Self::peek(src, *pos, kinds, *eof) else { *pc = #pc; return Outcome::NeedInput; };
                                if !(#check) { *pc = #pc; return Outcome::Refused; }
                                #span_stmt
                                #assign
                                #nest_stmt
                                #merge
                                __p = #next_pc;
                                #cc
                            }
                        });
                        pc = next_pc;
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
                        let call_pc = pc;
                        let recv_pc = pc + 1;
                        let next_pc = pc + 2;
                        let sv = Self::slot_var(top.slot, d);
                        let carries = !self.is_silent_nt(nt);
                        let pdv = self.nesting.map(|_| Self::deep_var(parent_slot));
                        let save_td = need_td.then(|| quote! { tail_deep_stack.push(*cur_tail_deep); }).unwrap_or_default();
                        if matches!(op, Op::CallAcyclic { .. })
                            && let Some(fast) = push_code_for_call(
                                nt,
                                follow,
                                cf_expr.as_ref(),
                                &pc_var,
                                &local_pc,
                                call_pc,
                                recv_pc,
                                next_pc,
                                carries.then_some(&sv),
                                pdv.as_ref(),
                                &save_td,
                                &make_push_nt,
                            )?
                        {
                            arms.push(fast);
                            if !self.is_single_token_eager_acyclic(nt) {
                                let store = carries.then(|| {
                                    let uw = unwrap_val(nt, quote! { __rv });
                                    quote! { *#sv = ::core::option::Option::Some(#uw); }
                                });
                                let merge = pdv.as_ref().map(|dv| quote! { *#dv = (*#dv).max(__rd); });
                                let restore_td = need_td.then(|| quote! { *cur_tail_deep = tail_deep_stack.pop().unwrap_or(0); });
                                arms.push(quote! {
                                    if __p == #recv_pc {
                                        let (__rv, __rd) = pending_ret.take().expect("return value");
                                        #restore_td
                                        #store
                                        #merge
                                        __p = #next_pc;
                                    }
                                });
                            }
                            pc = next_pc;
                            top.next_sym += 1;
                            op_idx += 1;
                            continue;
                        }
                        let f_init = self.follow_arg_for_callee(nt, follow, cf_expr.as_ref());
                        let on_pause = quote! { *pc = #call_pc; };
                        let before_push = quote! { *pc = #recv_pc; #save_td };
                        let push_code = make_push_nt(nt, f_init, &on_pause, &before_push)?;
                        arms.push(quote! {
                            if __p == #call_pc {
                                #push_code
                                continue 'walk;
                            }
                        });
                        let store = carries.then(|| {
                            let uw = unwrap_val(nt, quote! { __rv });
                            quote! { *#sv = ::core::option::Option::Some(#uw); }
                        });
                        let merge = pdv.as_ref().map(|dv| quote! { *#dv = (*#dv).max(__rd); });
                        let restore_td = need_td.then(|| quote! { *cur_tail_deep = tail_deep_stack.pop().unwrap_or(0); });
                        arms.push(quote! {
                            if __p == #recv_pc {
                                let (__rv, __rd) = pending_ret.take().expect("return value");
                                #restore_td
                                #store
                                #merge
                                __p = #next_pc;
                            }
                        });
                        pc = next_pc;
                        top.next_sym += 1;
                        op_idx += 1;
                    }
                    Op::Need { mask_id } => {
                        let check = self.bits_pat_check(quote! { __k }, self.mask_bits(mask_id));
                        let next_pc = pc + 1;
                        arms.push(quote! {
                            if __p == #pc {
                                let ::core::option::Option::Some(__k) = Self::peek(src, *pos, kinds, *eof) else { *pc = #pc; return Outcome::NeedInput; };
                                if !(#check) { *pc = #pc; return Outcome::Refused; }
                                __p = #next_pc;
                            }
                        });
                        pc = next_pc;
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
                            quote! { let span = __parso_walk_span_of(spans.of(), *#bv, *pos as u32); }
                        });
                        let call = self.emit_value(rule, &taken)?;
                        let lhs = self.model.lhs(rule);
                        let deep0 = if self.nesting.is_some() {
                            let dv = Self::deep_var(slot);
                            quote! { *#dv }
                        } else {
                            quote! { 0u32 }
                        };
                        let (nest_stmt, deep_expr) = self.sess_nesting_check(rule, deep0, quote! { *pos });
                        match parent_slot {
                            Some(ps) => {
                                let parent = active.last_mut().expect("parent");
                                let pd = parent.next_sym;
                                let psv = Self::slot_var(ps, pd);
                                let assign = if !self.is_silent_nt(lhs) {
                                    quote! { *#psv = ::core::option::Option::Some(match #call { ::core::result::Result::Ok(v) => v, ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *pc = #pc; return Outcome::Finding; } }); }
                                } else {
                                    quote! { if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); *pc = #pc; return Outcome::Finding; } }
                                };
                                let merge = self.nesting.map(|_| {
                                    let pdv = Self::deep_var(ps);
                                    quote! { *#pdv = (*#pdv).max(#deep_expr); }
                                });
                                let next_pc = pc + 1;
                                let cc = commit_check(commit, next_pc);
                                arms.push(quote! {
                                    if __p == #pc {
                                        #span_stmt
                                        #assign
                                        #nest_stmt
                                        #merge
                                        __p = #next_pc;
                                        #cc
                                    }
                                });
                                pc = next_pc;
                                parent.next_sym += 1;
                            }
                            None => {
                                let bind = if !self.is_silent_nt(lhs) {
                                    quote! { let __out = match #call { ::core::result::Result::Ok(v) => v, ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *pc = #pc; return Outcome::Finding; } }; }
                                } else {
                                    quote! { if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); *pc = #pc; return Outcome::Finding; } }
                                };
                                let wrapped = wrap_val(lhs, quote! { __out });
                                let merge_td = (is_cyclic && need_td).then(|| {
                                    quote! {
                                        let __d = (*cur_tail_deep).max(#deep_expr);
                                        *cur_tail_deep = 0;
                                    }
                                });
                                let d_val = if is_cyclic && need_td { quote! { __d } } else { deep_expr };
                                let deliver = if lhs == self.start {
                                    let root_set = if !self.is_silent_nt(lhs) {
                                        quote! { *root = ::core::option::Option::Some(__out); }
                                    } else {
                                        quote! { *root = ::core::option::Option::Some(()); }
                                    };
                                    quote! {
                                        let __d_val = #d_val;
                                        frames.pop();
                                        if frames.is_empty() {
                                            #root_set
                                        } else {
                                            *pending_ret = ::core::option::Option::Some((#wrapped, __d_val));
                                        }
                                    }
                                } else {
                                    quote! {
                                        let __d_val = #d_val;
                                        frames.pop();
                                        *pending_ret = ::core::option::Option::Some((#wrapped, __d_val));
                                    }
                                };
                                let cc = commit.then(|| {
                                    quote! {
                                        committed.push(*pos as u32);
                                        *budget = (*budget).saturating_sub(1);
                                        if *budget == 0 {
                                            *pending = true;
                                            return Outcome::Output;
                                        }
                                    }
                                });
                                arms.push(quote! {
                                    if __p == #pc {
                                        #span_stmt
                                        #bind
                                        #nest_stmt
                                        #merge_td
                                        #deliver
                                        #cc
                                        continue 'walk;
                                    }
                                });
                                pc += 1;
                            }
                        }
                        op_idx += 1;
                    }
                    Op::TailJump { nt, follow } => {
                        let f_init = self.follow_arg_for_callee(nt, follow, cf_expr.as_ref());
                        let active_f = if self.takes_follow[nt as usize] {
                            FollowExpr::Dyn(quote! { __nf })
                        } else if let Some(bits) = &self.const_follow[nt as usize] {
                            FollowExpr::Static(bits.clone())
                        } else {
                            FollowExpr::Static(vec![0u64; self.ir.mask_words])
                        };
                        let bind_nf = f_init.as_ref().map(|e| quote! { let __nf = #e; });
                        let save_td = need_td.then(|| {
                            let dv = Self::deep_var(0);
                            quote! { *cur_tail_deep = (*cur_tail_deep).max(*#dv); }
                        });
                        let disp = self.emit_nt_dispatch(
                            nt,
                            quote! { __k },
                            &active_f,
                            quote! { *pc = #pc; return Outcome::Refused; },
                            |next_r, _is_empty| {
                                let init = self.sess_init_rule_frame(
                                    next_r,
                                    self.takes_follow[nt as usize].then(|| quote! { __nf }),
                                    false,
                                );
                                Ok(quote! {
                                    let __top = frames.last_mut().expect("tail jump frame");
                                    *__top = #init;
                                    continue 'walk;
                                })
                            },
                        )?;
                        arms.push(quote! {
                            if __p == #pc {
                                let ::core::option::Option::Some(__k) = Self::peek(src, *pos, kinds, *eof) else { *pc = #pc; return Outcome::NeedInput; };
                                #bind_nf
                                #save_td
                                #disp
                            }
                        });
                        pc += 1;
                        op_idx += 1;
                    }
                    Op::PushFrame { frame_id, target_nt, follow } => {
                        let _ = frame_id_opt;
                        let fe = self.follow_expr(follow, cf_expr.as_ref());
                        let f_init = self.follow_arg_for_callee(target_nt, follow, cf_expr.as_ref());
                        let fslots = self.ir.frame_slots(frame_id);
                        let cont_build = |init_pc: u16| -> TokenStream2 {
                            let fvar = format_ident!("F{frame_id}");
                            let r_ops_f = self.frame_resume_ops(frame_id);
                            let target_fields = self.sess_frame_fields(frame_id, r_ops_f, need_td);
                            let mut saved_began = BTreeSet::new();
                            let mut saved_deep = BTreeSet::new();
                            let mut saved_carriers = BTreeSet::new();
                            for fs in fslots.iter() {
                                if self.rule_needs_began[fs.rule as usize] {
                                    saved_began.insert(Self::began_var(fs.slot).to_string());
                                }
                                if self.nesting.is_some() {
                                    saved_deep.insert(Self::deep_var(fs.slot).to_string());
                                }
                                let syms = &self.syms_of[fs.rule as usize];
                                for (d, _, _) in &self.carriers_of[fs.rule as usize] {
                                    if *d < fs.dot as usize && !self.model.is_silent(&syms[*d]) {
                                        saved_carriers.insert(Self::slot_var(fs.slot, *d).to_string());
                                    }
                                }
                            }
                            let inits = target_fields.iter().map(|(n, _)| {
                                let ns = n.to_string();
                                if ns == "pc" {
                                    quote! { pc: #init_pc, }
                                } else if ns == "follow" {
                                    quote! { follow: *follow, }
                                } else if ns == "saved_tail_deep" {
                                    quote! { saved_tail_deep: *cur_tail_deep, }
                                } else if ns == "leaf_began" {
                                    quote! { leaf_began: 0, }
                                } else if saved_began.contains(&ns) || saved_deep.contains(&ns) {
                                    quote! { #n: *#n, }
                                } else if ns.starts_with("began_") || ns.starts_with("deep_") {
                                    quote! { #n: 0, }
                                } else if saved_carriers.contains(&ns) {
                                    quote! { #n: #n.take(), }
                                } else {
                                    quote! { #n: ::core::option::Option::None, }
                                }
                            });
                            quote! { SessFrame::#fvar { #(#inits)* } }
                        };
                        let make_set_c = || {
                            let fvar = format_ident!("F{frame_id}");
                            let last_fs = *fslots.last().expect("slot");
                            let cvar = Self::slot_var(last_fs.slot, last_fs.dot as usize);
                            let cv_set = (!self.is_silent_nt(target_nt)).then(|| {
                                quote! { *#cvar = ::core::option::Option::Some(__ev); }
                            });
                            let dv_set = self.nesting.map(|_| {
                                let pdv = Self::deep_var(last_fs.slot);
                                quote! { *#pdv = (*#pdv).max(__ed); }
                            });
                            if cv_set.is_some() || dv_set.is_some() {
                                let mut pats = Vec::new();
                                if cv_set.is_some() {
                                    pats.push(quote! { #cvar });
                                }
                                if dv_set.is_some() {
                                    let pdv = Self::deep_var(last_fs.slot);
                                    pats.push(quote! { #pdv });
                                }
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
                        let disp = self.emit_nt_dispatch(
                            target_nt,
                            quote! { __k },
                            &fe,
                            quote! { *pc = #pc; return Outcome::Refused; },
                            |target_r, is_empty| {
                                if is_empty {
                                    let span_stmt = self.rule_needs_began[target_r as usize].then(|| {
                                        quote! { let span = __parso_walk_span_of(spans.of(), *pos as u32, *pos as u32); }
                                    });
                                    let call = self.emit_value(target_r, &[])?;
                                    let set_c = make_set_c();
                                    let (nest_stmt, ed_expr) = self.sess_nesting_check(target_r, quote! { 0u32 }, quote! { *pos });
                                    let ed_bind = self.nesting.map(|_| quote! { let __ed = #ed_expr; });
                                    let bind = if self.is_silent_nt(target_nt) {
                                        quote! { if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); *pc = #pc; return Outcome::Finding; } }
                                    } else {
                                        quote! { let __ev = match #call { ::core::result::Result::Ok(v) => v, ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *pc = #pc; return Outcome::Finding; } }; }
                                    };
                                    let build = cont_build(1);
                                    let cc = self.rule_is_commit[target_r as usize].then(|| {
                                        quote! {
                                            committed.push(*pos as u32);
                                            *budget = (*budget).saturating_sub(1);
                                            if *budget == 0 {
                                                *pending = true;
                                                return Outcome::Output;
                                            }
                                        }
                                    });
                                    Ok(quote! {
                                        #span_stmt
                                        #bind
                                        #nest_stmt
                                        #ed_bind
                                        let __nf = #build;
                                        *frames.last_mut().expect("frame") = __nf;
                                        #set_c
                                        #cc
                                        continue 'walk;
                                    })
                                } else if self.is_single_token_eager_rule(target_r) {
                                    let PlanSym::Term(_col) = self.syms_of[target_r as usize][0] else {
                                        unreachable!("1-token eager rule");
                                    };
                                    let payload = self.model.carries(&self.syms_of[target_r as usize][0]);
                                    let get_txt = payload.then(|| {
                                        quote! {
                                            let __st_txt: &'i Text = spans.of().get(__at).and_then(|&(s, e)| input.get(s as usize..e as usize)).unwrap_or_default();
                                        }
                                    });
                                    let taken = if payload { vec![quote! { __st_txt }] } else { Vec::new() };
                                    let span_stmt = self.rule_needs_began[target_r as usize].then(|| {
                                        quote! { let span = __parso_walk_span_of(spans.of(), __at as u32, __at as u32 + 1); }
                                    });
                                    let call = self.emit_value(target_r, &taken)?;
                                    let set_c = make_set_c();
                                    let (nest_stmt, ed_expr) = self.sess_nesting_check(target_r, quote! { 0u32 }, quote! { __at + 1 });
                                    let ed_bind = self.nesting.map(|_| quote! { let __ed = #ed_expr; });
                                    let bind = if self.is_silent_nt(target_nt) {
                                        quote! { if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); *pc = #pc; return Outcome::Finding; } }
                                    } else {
                                        quote! { let __ev = match #call { ::core::result::Result::Ok(v) => v, ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *pc = #pc; return Outcome::Finding; } }; }
                                    };
                                    let build = cont_build(1);
                                    let cc = self.rule_is_commit[target_r as usize].then(|| {
                                        quote! {
                                            committed.push(*pos as u32);
                                            *budget = (*budget).saturating_sub(1);
                                            if *budget == 0 {
                                                *pending = true;
                                                return Outcome::Output;
                                            }
                                        }
                                    });
                                    Ok(quote! {
                                        let __at = *pos;
                                        *pos += 1;
                                        if let ::core::option::Option::Some(__told) = *told {
                                            __told(&mut *state, __k, spans.of()[__at].0);
                                        }
                                        #get_txt
                                        #span_stmt
                                        #bind
                                        #nest_stmt
                                        #ed_bind
                                        let __nf = #build;
                                        *frames.last_mut().expect("frame") = __nf;
                                        #set_c
                                        #cc
                                        continue 'walk;
                                    })
                                } else {
                                    let build = cont_build(0);
                                    let reset_td = need_td.then(|| quote! { *cur_tail_deep = 0; });
                                    let child_init = self.sess_init_rule_frame(
                                        target_r,
                                        f_init.clone(),
                                        false,
                                    );
                                    Ok(quote! {
                                        let __nf = #build;
                                        *frames.last_mut().expect("frame") = __nf;
                                        #reset_td
                                        frames.push(#child_init);
                                        continue 'walk;
                                    })
                                }
                            },
                        )?;
                        arms.push(quote! {
                            if __p == #pc {
                                let ::core::option::Option::Some(__k) = Self::peek(src, *pos, kinds, *eof) else { *pc = #pc; return Outcome::NeedInput; };
                                #disp
                            }
                        });
                        pc += 1;
                        op_idx += 1;
                    }
                }
            }
            Ok(quote! { #(#arms)* })
        };

        // 1. Emit `R{r}` for every Acyclic and Cyclic rule.
        for r in 1..self.model.plan.rules() as u32 {
            let lhs = self.ir.rules[r as usize].lhs;
            let sk = self.ir.nts[lhs as usize].scc_kind;
            if !matches!(sk, SccKind::Acyclic | SccKind::Cyclic) {
                continue;
            }
            let rp = &self.ir.rules[r as usize];
            let ops = &self.ir.ops[rp.ops_start as usize..(rp.ops_start + rp.ops_len) as usize];
            let fields = self.sess_rule_fields(r, ops, sk == SccKind::Cyclic && need_td);
            let fdefs = fields.iter().map(|(n, t)| quote! { #n: #t, });
            let fnames = fields.iter().map(|(n, _)| quote! { #n, });
            let fvar = format_ident!("R{r}");
            frame_variants.push(quote! { #fvar { #(#fdefs)* }, });

            let arms = emit_op_seq_arms(
                format!("R{r}"),
                &ops[1..], // skip Begin { slot: 0 } (initialized in `sess_init_rule_frame`)
                vec![ActiveRule { rule: r, next_sym: 0, slot: 0 }],
                0,
                &fields,
                self.takes_follow[lhs as usize],
                self.const_follow[lhs as usize].clone(),
                sk == SccKind::Cyclic,
                false,
                None,
                (sk == SccKind::Cyclic).then_some(self.ir.nts[lhs as usize].scc),
            )?;
            frame_arms.push(quote! {
                SessFrame::#fvar { #(#fnames)* } => { let mut __p = *pc; #arms },
            });
        }

        // 2. Emit `F{f}` for every `FramePlan`.
        for fid in 0..self.ir.frames.len() as u32 {
            let fp = &self.ir.frames[fid as usize];
            let fslots = self.ir.frame_slots(fid);
            let last_fs = *fslots.last().expect("frame slot");
            let child_nt = match self.syms_of[last_fs.rule as usize][last_fs.dot as usize] {
                PlanSym::Nt(b) => b,
                _ => unreachable!("frame suspends on NT"),
            };
            let r_ops = self.frame_resume_ops(fid);
            let fields = self.sess_frame_fields(fid, r_ops, need_td);
            let fdefs = fields.iter().map(|(n, t)| quote! { #n: #t, });
            let fnames = fields.iter().map(|(n, _)| quote! { #n, });
            let fvar = format_ident!("F{fid}");
            frame_variants.push(quote! { #fvar { #(#fdefs)* }, });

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

            let store_c = (!self.is_silent_nt(child_nt)).then(|| {
                let uw = unwrap_val(child_nt, quote! { __rv });
                quote! { *#cvar = ::core::option::Option::Some(#uw); }
            });
            let merge_cd = self.nesting.map(|_| {
                let pdv = Self::deep_var(fp.child_parent_slot);
                quote! { *#pdv = (*#pdv).max(__rd); }
            });
            let restore_td = need_td.then(|| quote! { *cur_tail_deep = *saved_tail_deep; });
            let recv_arm = quote! {
                if __p == 0 {
                    let (__rv, __rd) = pending_ret.take().expect("cyclic child ret");
                    #restore_td
                    #store_c
                    #merge_cd
                    __p = 1;
                }
            };
            let r_arms = emit_op_seq_arms(
                format!("F{fid}"),
                r_ops,
                active,
                1,
                &fields,
                self.frame_takes_follow[fid as usize],
                self.frame_const_follow[fid as usize].clone(),
                true,
                true,
                Some(fid),
                Some(self.frame_scc[fid as usize]),
            )?;
            frame_arms.push(quote! {
                SessFrame::#fvar { #(#fnames)* } => {
                    let mut __p = *pc;
                    #recv_arm
                    #r_arms
                },
            });
        }

        // 3. Emit `TL{a}` for every `TailLoop` NT.
        for a in 0..self.model.n as u32 {
            if self.ir.nts[a as usize].scc_kind != SccKind::TailLoop {
                continue;
            }
            let (fdef, arm) = self.emit_sess_tail_loop(a, &make_push_nt, &push_code_for_call, &wrap_val, &unwrap_val, need_td)?;
            frame_variants.push(fdef);
            frame_arms.push(arm);
        }

        // 4. Emit `CL{a}` for every `CollectLoop` NT.
        for a in 0..self.model.n as u32 {
            if self.ir.nts[a as usize].scc_kind != SccKind::CollectLoop {
                continue;
            }
            let (cenum, fdef, arm) = self.emit_sess_collect_loop(a, &make_push_nt, &push_code_for_call, &wrap_val, &unwrap_val, need_td)?;
            collect_enums.push(cenum);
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
                        return Outcome::Refused;
                    }
                }
            } else {
                quote! {
                    if !(#first_check) {
                        return Outcome::Refused;
                    }
                }
            };
            let finish_pop = if self.nesting.is_some() {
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
            };
            frame_variants.push(quote! {
                #fvar { started: bool, landing: &'static [u16], #fdef_follow },
            });
            frame_arms.push(quote! {
                SessFrame::#fvar { started, landing, #fpat_follow } => {
                    if !*started {
                        let ::core::option::Option::Some(__k) = Self::peek(src, *pos, kinds, *eof) else { return Outcome::NeedInput; };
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
                        let __rres = sub_build.reduce(__rid, *pos as u32, state);
                        ::core::mem::swap(&mut sub_build.spans, spans);
                        if let ::core::result::Result::Err(__e) = __rres {
                            *first = ::core::option::Option::Some(__e);
                            return Outcome::Finding;
                        }
                        if __parso_is_action(__rid) {
                            committed.push(*pos as u32);
                            *budget = (*budget).saturating_sub(1);
                            if *budget == 0 {
                                *pending = true;
                                return Outcome::Output;
                            }
                        }
                    }
                    loop {
                        let ::core::option::Option::Some(__k) = Self::peek(src, *pos, kinds, *eof) else { return Outcome::NeedInput; };
                        let __col = __parso_col_of(__k) as usize;
                        if __col > #sw_static.eof() {
                            return Outcome::Refused;
                        }
                        match #sw_static.step(sub_stack, __col) {
                            #rt::ir_walk::Step::Reduced { rule, landing: __after } => {
                                ::core::mem::swap(&mut sub_build.spans, spans);
                                let __rres = sub_build.reduce(rule, *pos as u32, state);
                                ::core::mem::swap(&mut sub_build.spans, spans);
                                if let ::core::result::Result::Err(__e) = __rres {
                                    *landing = __after;
                                    *first = ::core::option::Option::Some(__e);
                                    return Outcome::Finding;
                                }
                                if __parso_is_action(rule) {
                                    committed.push(*pos as u32);
                                    *budget = (*budget).saturating_sub(1);
                                    if *budget == 0 {
                                        *landing = __after;
                                        *pending = true;
                                        return Outcome::Output;
                                    }
                                }
                                let mut __i = 0usize;
                                while __i < __after.len() {
                                    let __rid = #rt::lr::RuleId(__after[__i]);
                                    ::core::mem::swap(&mut sub_build.spans, spans);
                                    let __rres = sub_build.reduce(__rid, *pos as u32, state);
                                    ::core::mem::swap(&mut sub_build.spans, spans);
                                    if let ::core::result::Result::Err(__e) = __rres {
                                        *landing = &__after[__i + 1..];
                                        *first = ::core::option::Option::Some(__e);
                                        return Outcome::Finding;
                                    }
                                    if __parso_is_action(__rid) {
                                        committed.push(*pos as u32);
                                        *budget = (*budget).saturating_sub(1);
                                        if *budget == 0 {
                                            *landing = &__after[__i + 1..];
                                            *pending = true;
                                            return Outcome::Output;
                                        }
                                    }
                                    __i += 1;
                                }
                            }
                            #rt::ir_walk::Step::Shifted { landing: __after } => {
                                let __at = *pos;
                                if let ::core::option::Option::Some(__told) = *told {
                                    __told(&mut *state, __k, spans.of()[__at].0);
                                }
                                *pos += 1;
                                let mut __i = 0usize;
                                while __i < __after.len() {
                                    let __rid = #rt::lr::RuleId(__after[__i]);
                                    ::core::mem::swap(&mut sub_build.spans, spans);
                                    let __rres = sub_build.reduce(__rid, *pos as u32, state);
                                    ::core::mem::swap(&mut sub_build.spans, spans);
                                    if let ::core::result::Result::Err(__e) = __rres {
                                        *landing = &__after[__i + 1..];
                                        *first = ::core::option::Option::Some(__e);
                                        return Outcome::Finding;
                                    }
                                    if __parso_is_action(__rid) {
                                        committed.push(*pos as u32);
                                        *budget = (*budget).saturating_sub(1);
                                        if *budget == 0 {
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
                                    return Outcome::Refused;
                                }
                                #finish_pop
                            }
                            #rt::ir_walk::Step::Refused => {
                                return Outcome::Refused;
                            }
                        }
                    }
                },
            });
        }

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
        let (sw_field, sw_init_new, sw_clear, sw_reset_input, sw_destr) = if self.has_subwalks() {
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
            )
        } else {
            (
                TokenStream2::new(),
                TokenStream2::new(),
                TokenStream2::new(),
                TokenStream2::new(),
                TokenStream2::new(),
            )
        };

        let td_field = need_td.then(|| quote! {
            cur_tail_deep: u32,
            tail_deep_stack: ::std::vec::Vec<u32>,
        });
        let td_init = need_td.then(|| quote! {
            cur_tail_deep: 0,
            tail_deep_stack: ::std::vec::Vec::new(),
        });
        let td_clear = need_td.then(|| quote! {
            self.cur_tail_deep = 0;
            self.tail_deep_stack.clear();
        });
        let td_destr = need_td.then(|| quote! { cur_tail_deep, tail_deep_stack, });

        let session = quote! {
            /// How a step of the walk ended.
            #[derive(Clone, Copy, PartialEq, Eq)]
            enum Outcome {
                NeedInput,
                Output,
                Finished,
                Refused,
                Finding,
            }

            #[derive(Clone, Copy)]
            enum Src<'a> {
                Given,
                Kinds { kinds: &'a [u8], base: usize, eof: bool },
            }

            #(#collect_enums)*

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

            /// The unified `WalkIr` pull session: the active frame stack, the
            /// lookahead buffer, and the first finding.
            #[allow(dead_code)]
            struct Walk<'i, 's, S: Semantics<'i>> {
                input: &'i Text,
                spans: Spans<'s>,
                frames: ::std::vec::Vec<SessFrame<'i, S>>,
                pending_ret: ::core::option::Option<(SessVal<'i, S>, u32)>,
                #td_field
                #sw_field
                pos: usize,
                kinds: ::std::vec::Vec<u8>,
                eof: bool,
                root: ::core::option::Option<#start_ty>,
                first: ::core::option::Option<Error<S::Error>>,
                pending: bool,
                told: ::core::option::Option<fn(&mut S, u8, u32)>,
                budget: u32,
                committed: ::std::vec::Vec<u32>,
            }

            #[allow(unused_variables, unused_mut, unused_assignments, dead_code, non_snake_case, non_camel_case_types, clippy::all)]
            impl<'i, 's, S: Semantics<'i>> Walk<'i, 's, S> {
                fn new(input: &'i Text, spans: &'s [(u32, u32)], told: ::core::option::Option<fn(&mut S, u8, u32)>) -> Self {
                    Walk {
                        input,
                        spans: Spans::Given(spans),
                        frames: ::std::vec::Vec::new(),
                        pending_ret: ::core::option::Option::None,
                        #td_init
                        #sw_init_new
                        pos: 0,
                        kinds: ::std::vec::Vec::new(),
                        eof: false,
                        root: ::core::option::Option::None,
                        first: ::core::option::Option::None,
                        pending: false,
                        told,
                        budget: 1,
                        committed: ::std::vec::Vec::new(),
                    }
                }

                fn owned(input: &'i Text, spans: ::std::vec::Vec<(u32, u32)>, told: ::core::option::Option<fn(&mut S, u8, u32)>) -> Self {
                    Walk {
                        input,
                        spans: Spans::Grown(spans),
                        frames: ::std::vec::Vec::new(),
                        pending_ret: ::core::option::Option::None,
                        #td_init
                        #sw_init_new
                        pos: 0,
                        kinds: ::std::vec::Vec::new(),
                        eof: false,
                        root: ::core::option::Option::None,
                        first: ::core::option::Option::None,
                        pending: false,
                        told,
                        budget: 1,
                        committed: ::std::vec::Vec::new(),
                    }
                }

                fn scan(input: &'i Text, told: ::core::option::Option<fn(&mut S, u8, u32)>) -> Self {
                    Walk {
                        input,
                        spans: Spans::Grown(::std::vec::Vec::new()),
                        frames: ::std::vec::Vec::new(),
                        pending_ret: ::core::option::Option::None,
                        #td_init
                        #sw_init_new
                        pos: 0,
                        kinds: ::std::vec::Vec::new(),
                        eof: false,
                        root: ::core::option::Option::None,
                        first: ::core::option::Option::None,
                        pending: false,
                        told,
                        budget: 1,
                        committed: ::std::vec::Vec::new(),
                    }
                }

                fn clear(&mut self) {
                    self.frames.clear();
                    self.pending_ret = ::core::option::Option::None;
                    #td_clear
                    #sw_clear
                    self.pos = 0;
                    self.kinds.clear();
                    self.eof = false;
                    self.root = ::core::option::Option::None;
                    self.first = ::core::option::Option::None;
                    self.pending = false;
                    self.budget = 1;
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

                #[inline(always)]
                fn peek(src: Src<'_>, pos: usize, kinds: &[u8], eof: bool) -> ::core::option::Option<u8> {
                    match src {
                        Src::Given => kinds.get(pos).copied().or(eof.then_some(#rt::source::TK_END)),
                        Src::Kinds { kinds, base, eof } => kinds.get(pos - base).copied().or(eof.then_some(#rt::source::TK_END)),
                    }
                }

                #[inline]
                fn step(&mut self, given: Input, state: &mut S) -> Outcome {
                    self.budget = 1;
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
                    self.run(Src::Given, state)
                }

                #[inline(always)]
                fn run(&mut self, src: Src<'_>, state: &mut S) -> Outcome {
                    #helpers
                    #span_of
                    let Self { input, spans, frames, pending_ret, #td_destr #sw_destr pos, kinds, eof, root, first, pending, told, budget, committed } = self;
                    'walk: loop {
                        match frames.last_mut() {
                            ::core::option::Option::None => {
                                if root.is_some() {
                                    return match Self::peek(src, *pos, kinds, *eof) {
                                        ::core::option::Option::None => Outcome::NeedInput,
                                        ::core::option::Option::Some(#eof_pat) => Outcome::Finished,
                                        ::core::option::Option::Some(_) => Outcome::Refused,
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

                #[inline(always)]
                pub fn position(&self) -> usize {
                    self.walk.pos
                }

                #[inline(always)]
                pub fn span_at(&self, pos: usize) -> ::core::option::Option<(u32, u32)> {
                    self.walk.spans.of().get(pos).copied()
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
                pub fn advance_kinds(&mut self, kinds: &[u8], eof: bool, budget: u32, state: &mut S) -> Progress {
                    if let Status::Refused = self.status {
                        return Progress::Error;
                    }
                    if let Status::Finished = self.status {
                        return Progress::Finished;
                    }
                    ::core::assert!(self.walk.pos == self.walk.kinds.len() && !self.walk.eof, "the slice is given from where the walk stands, nothing kept");
                    self.walk.pending = false;
                    self.walk.budget = budget.max(1);
                    let base = self.walk.pos;
                    let said = self.walk.run(Src::Kinds { kinds, base, eof }, state);
                    let take = (self.walk.pos - base + usize::from(::core::matches!(said, Outcome::Refused))).min(kinds.len());
                    self.walk.kinds.extend_from_slice(&kinds[..take]);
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
                    self.walk.budget = 1;
                    let said = loop {
                        let Self { scan, walk, status, .. } = self;
                        let scan = scan.as_mut().expect("a session made by `new` is given its tokens; `scan` makes one that scans its own");
                        if scan.taken < scan.chunk.kinds.len() {
                            let slice = &scan.chunk.kinds[scan.taken..];
                            let base = walk.pos;
                            let said = walk.run(Src::Kinds { kinds: slice, base, eof: false }, state);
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
                                ::core::option::Option::None => break walk.run(Src::Kinds { kinds: &[], base: walk.pos, eof: true }, state),
                            }
                        }
                        let said = {
                            #[allow(unused_imports)]
                            use super::super::*;
                            match scan.source.next_chunk(&mut scan.chunk) {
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

    #[allow(dead_code)]
    fn frame_has_lazy_leaf(&self, fid: u32) -> bool {
        let fp = &self.ir.frames[fid as usize];
        let r_ops = &self.ir.resume_ops[fp.resume_ops_start as usize..(fp.resume_ops_start + fp.resume_ops_len) as usize];
        self.ops_have_lazy_leaf(r_ops)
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

    #[allow(clippy::too_many_arguments)]
    fn emit_sess_tail_loop(
        &self,
        a: u32,
        make_push_nt: &dyn Fn(u32, Option<TokenStream2>, &TokenStream2, &TokenStream2) -> syn::Result<TokenStream2>,
        push_code_for_call: &dyn Fn(u32, FollowRef, Option<&FollowExpr>, &Ident, &Ident, u16, u16, u16, Option<&Ident>, Option<&Ident>, &TokenStream2, &dyn Fn(u32, Option<TokenStream2>, &TokenStream2, &TokenStream2) -> syn::Result<TokenStream2>) -> syn::Result<Option<TokenStream2>>,
        wrap_val: &dyn Fn(u32, TokenStream2) -> TokenStream2,
        unwrap_val: &dyn Fn(u32, TokenStream2) -> TokenStream2,
        need_td: bool,
    ) -> syn::Result<(TokenStream2, TokenStream2)> {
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
                                    spans.of().get(__at).and_then(|&(s, e)| input.get(s as usize..e as usize)).unwrap_or_default()
                                );
                            }
                        });
                        st_id += 1;
                        state_arms.push(quote! {
                            if __s == #cur_st {
                                let ::core::option::Option::Some(__k) = Self::peek(src, *pos, kinds, *eof) else { *__tl_st = #cur_st; return Outcome::NeedInput; };
                                if __k != #pat { *__tl_st = #cur_st; return Outcome::Refused; }
                                let __at = *pos;
                                *pos += 1;
                                if let ::core::option::Option::Some(__told) = *told {
                                    __told(&mut *state, __k, spans.of()[__at].0);
                                }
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
                            let get_txt = payload.then(|| quote! { let __leaf_txt: &'i Text = spans.of().get(*leaf_began as usize).and_then(|&(s, e)| input.get(s as usize..e as usize)).unwrap_or_default(); });
                            let taken = if payload { vec![quote! { __leaf_txt }] } else { Vec::new() };
                            let span_stmt = self.rule_needs_began[rule as usize].then(|| quote! { let span = __parso_walk_span_of(spans.of(), *leaf_began, *leaf_began + 1); });
                            let call = self.emit_value(rule, &taken)?;
                            let (nest_stmt, deep_expr) = self.sess_nesting_check(rule, quote! { 0u32 }, quote! { (*leaf_began + 1) as usize });
                            let assign = if store {
                                quote! { *#fv = ::core::option::Option::Some(match #call { ::core::result::Result::Ok(v) => v, ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *__tl_st = #mid_st; return Outcome::Finding; } }); }
                            } else {
                                quote! { if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); *__tl_st = #mid_st; return Outcome::Finding; } }
                            };
                            let merge = self.nesting.map(|_| quote! { *total_deep = (*total_deep).max(#deep_expr); });
                            let cc = self.rule_is_commit[rule as usize].then(|| quote! {
                                committed.push(*pos as u32);
                                *budget = (*budget).saturating_sub(1);
                                if *budget == 0 { *__tl_st = #next_st; *pending = true; return Outcome::Output; }
                            });
                            state_arms.push(quote! {
                                if __s == #cur_st {
                                    let ::core::option::Option::Some(__k) = Self::peek(src, *pos, kinds, *eof) else { *__tl_st = #cur_st; return Outcome::NeedInput; };
                                    if __k != #pat { *__tl_st = #cur_st; return Outcome::Refused; }
                                    let __at = *pos;
                                    *pos += 1;
                                    if let ::core::option::Option::Some(__told) = *told {
                                        __told(&mut *state, __k, spans.of()[__at].0);
                                    }
                                    *leaf_began = __at as u32;
                                    __s = #mid_st;
                                }
                                if __s == #mid_st {
                                    let ::core::option::Option::Some(__k) = Self::peek(src, *pos, kinds, *eof) else { *__tl_st = #mid_st; return Outcome::NeedInput; };
                                    if !(#check) { *__tl_st = #mid_st; return Outcome::Refused; }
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
                            let get_txt = payload.then(|| quote! { let __leaf_txt: &'i Text = spans.of().get(__at).and_then(|&(s, e)| input.get(s as usize..e as usize)).unwrap_or_default(); });
                            let taken = if payload { vec![quote! { __leaf_txt }] } else { Vec::new() };
                            let span_stmt = self.rule_needs_began[rule as usize].then(|| quote! { let span = __parso_walk_span_of(spans.of(), __at as u32, __at as u32 + 1); });
                            let call = self.emit_value(rule, &taken)?;
                            let (nest_stmt, deep_expr) = self.sess_nesting_check(rule, quote! { 0u32 }, quote! { __at + 1 });
                            let assign = if store {
                                quote! { *#fv = ::core::option::Option::Some(match #call { ::core::result::Result::Ok(v) => v, ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *__tl_st = #cur_st; return Outcome::Finding; } }); }
                            } else {
                                quote! { if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); *__tl_st = #cur_st; return Outcome::Finding; } }
                            };
                            let merge = self.nesting.map(|_| quote! { *total_deep = (*total_deep).max(#deep_expr); });
                            let cc = self.rule_is_commit[rule as usize].then(|| quote! {
                                committed.push(*pos as u32);
                                *budget = (*budget).saturating_sub(1);
                                if *budget == 0 { *__tl_st = #next_st; *pending = true; return Outcome::Output; }
                            });
                            state_arms.push(quote! {
                                if __s == #cur_st {
                                    let ::core::option::Option::Some(__k) = Self::peek(src, *pos, kinds, *eof) else { *__tl_st = #cur_st; return Outcome::NeedInput; };
                                    if __k != #pat { *__tl_st = #cur_st; return Outcome::Refused; }
                                    let __at = *pos;
                                    *pos += 1;
                                    if let ::core::option::Option::Some(__told) = *told {
                                        __told(&mut *state, __k, spans.of()[__at].0);
                                    }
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
                        let span_stmt = self.rule_needs_began[rule as usize].then(|| quote! { let span = __parso_walk_span_of(spans.of(), *pos as u32, *pos as u32); });
                        let call = self.emit_value(rule, &[])?;
                        let (nest_stmt, deep_expr) = self.sess_nesting_check(rule, quote! { 0u32 }, quote! { *pos });
                        let fv = format_ident!("r{r}_v{dot}");
                        let store = is_list && self.model.carries(&syms[dot]) && !self.is_silent_nt(self.model.lhs(rule));
                        let assign = if store {
                            quote! { *#fv = ::core::option::Option::Some(match #call { ::core::result::Result::Ok(v) => v, ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *__tl_st = #cur_st; return Outcome::Finding; } }); }
                        } else {
                            quote! { if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); *__tl_st = #cur_st; return Outcome::Finding; } }
                        };
                        let merge = self.nesting.map(|_| quote! { *total_deep = (*total_deep).max(#deep_expr); });
                        st_id += 1;
                        let cc = self.rule_is_commit[rule as usize].then(|| quote! {
                            committed.push(*pos as u32);
                            *budget = (*budget).saturating_sub(1);
                            if *budget == 0 { *__tl_st = #st_id; *pending = true; return Outcome::Output; }
                        });
                        state_arms.push(quote! {
                            if __s == #cur_st {
                                let ::core::option::Option::Some(__k) = Self::peek(src, *pos, kinds, *eof) else { *__tl_st = #cur_st; return Outcome::NeedInput; };
                                if !(#check) { *__tl_st = #cur_st; return Outcome::Refused; }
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
                        if matches!(op, Op::CallAcyclic { .. })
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
                                let store = carries.then(|| {
                                    let uw = unwrap_val(nt, quote! { __rv });
                                    quote! { *#fv = ::core::option::Option::Some(#uw); }
                                });
                                let merge = self.nesting.map(|_| quote! { *total_deep = (*total_deep).max(__rd); });
                                let restore_td = need_td.then(|| quote! { *cur_tail_deep = tail_deep_stack.pop().unwrap_or(0); });
                                state_arms.push(quote! {
                                    if __s == #recv_st {
                                        let (__rv, __rd) = pending_ret.take().expect("ret");
                                        #restore_td
                                        #store
                                        #merge
                                        __s = #next_st;
                                    }
                                });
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
                        let store = carries.then(|| {
                            let uw = unwrap_val(nt, quote! { __rv });
                            quote! { *#fv = ::core::option::Option::Some(#uw); }
                        });
                        let merge = self.nesting.map(|_| quote! { *total_deep = (*total_deep).max(__rd); });
                        let restore_td = need_td.then(|| quote! { *cur_tail_deep = tail_deep_stack.pop().unwrap_or(0); });
                        state_arms.push(quote! {
                            if __s == #recv_st {
                                let (__rv, __rd) = pending_ret.take().expect("ret");
                                #restore_td
                                #store
                                #merge
                                __s = #next_st;
                            }
                        });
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
                        let ::core::option::Option::Some(__k) = Self::peek(src, *pos, kinds, *eof) else { *__tl_st = #end_st; return Outcome::NeedInput; };
                        if !(#check) { *__tl_st = #end_st; return Outcome::Refused; }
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
                state_arms.push(quote! {
                    if __s == #end_st {
                        #need_check
                        #push_stmt
                        #ret_val
                        let __d = #deep_v;
                        frames.pop();
                        *pending_ret = ::core::option::Option::Some((#wrapped, __d));
                        continue 'walk;
                    }
                });
            }
        }

        let disp = self.emit_nt_dispatch(
            a,
            quote! { __k },
            &active_f,
            quote! { *__tl_st = 0; return Outcome::Refused; },
            |r, _is_empty| {
                let st = choose_arm_map.iter().find(|&&(rr, _)| rr == r).expect("rule state").1;
                Ok(quote! { __s = #st; })
            },
        )?;
        let fdefs: Vec<_> = fields.iter().map(|(n, t)| quote! { #n: #t, }).collect();
        let fdef = quote! { #fvar { #(#fdefs)* }, };
        let fpat: Vec<_> = fields.iter().map(|(n, _)| {
            if n == "state" {
                quote! { state: __tl_st, }
            } else {
                quote! { #n, }
            }
        }).collect();
        let arm = quote! {
            SessFrame::#fvar { #(#fpat)* } => 'tl: loop {
                let mut __s = *__tl_st;
                if __s == 0 {
                    let ::core::option::Option::Some(__k) = Self::peek(src, *pos, kinds, *eof) else { *__tl_st = 0; return Outcome::NeedInput; };
                    #disp
                }
                #(#state_arms)*
                ::core::unreachable!("tail loop state");
            },
        };
        Ok((fdef, arm))
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_sess_collect_loop(
        &self,
        a: u32,
        make_push_nt: &dyn Fn(u32, Option<TokenStream2>, &TokenStream2, &TokenStream2) -> syn::Result<TokenStream2>,
        push_code_for_call: &dyn Fn(u32, FollowRef, Option<&FollowExpr>, &Ident, &Ident, u16, u16, u16, Option<&Ident>, Option<&Ident>, &TokenStream2, &dyn Fn(u32, Option<TokenStream2>, &TokenStream2, &TokenStream2) -> syn::Result<TokenStream2>) -> syn::Result<Option<TokenStream2>>,
        wrap_val: &dyn Fn(u32, TokenStream2) -> TokenStream2,
        unwrap_val: &dyn Fn(u32, TokenStream2) -> TokenStream2,
        need_td: bool,
    ) -> syn::Result<(TokenStream2, TokenStream2, TokenStream2)> {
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
                                    spans.of().get(__at).and_then(|&(s, e)| input.get(s as usize..e as usize)).unwrap_or_default()
                                );
                            }
                        });
                        st_id += 1;
                        state_arms.push(quote! {
                            if __s == #cur_st {
                                let ::core::option::Option::Some(__k) = Self::peek(src, *pos, kinds, *eof) else { *__cl_st = #cur_st; return Outcome::NeedInput; };
                                if __k != #pat { *__cl_st = #cur_st; return Outcome::Refused; }
                                let __at = *pos;
                                *pos += 1;
                                if let ::core::option::Option::Some(__told) = *told {
                                    __told(&mut *state, __k, spans.of()[__at].0);
                                }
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
                            let get_txt = payload.then(|| quote! { let __leaf_txt: &'i Text = spans.of().get(*leaf_began as usize).and_then(|&(s, e)| input.get(s as usize..e as usize)).unwrap_or_default(); });
                            let taken = if payload { vec![quote! { __leaf_txt }] } else { Vec::new() };
                            let span_stmt = self.rule_needs_began[rule as usize].then(|| quote! { let span = __parso_walk_span_of(spans.of(), *leaf_began, *leaf_began + 1); });
                            let call = self.emit_value(rule, &taken)?;
                            let (nest_stmt, deep_expr) = self.sess_nesting_check(rule, quote! { 0u32 }, quote! { (*leaf_began + 1) as usize });
                            let assign = if store {
                                quote! { *#fv = ::core::option::Option::Some(match #call { ::core::result::Result::Ok(v) => v, ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *__cl_st = #mid_st; return Outcome::Finding; } }); }
                            } else {
                                quote! { if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); *__cl_st = #mid_st; return Outcome::Finding; } }
                            };
                            let merge = self.nesting.map(|_| quote! { *cur_deep = (*cur_deep).max(#deep_expr); });
                            let cc = self.rule_is_commit[rule as usize].then(|| quote! {
                                committed.push(*pos as u32);
                                *budget = (*budget).saturating_sub(1);
                                if *budget == 0 { *__cl_st = #next_st; *pending = true; return Outcome::Output; }
                            });
                            state_arms.push(quote! {
                                if __s == #cur_st {
                                    let ::core::option::Option::Some(__k) = Self::peek(src, *pos, kinds, *eof) else { *__cl_st = #cur_st; return Outcome::NeedInput; };
                                    if __k != #pat { *__cl_st = #cur_st; return Outcome::Refused; }
                                    let __at = *pos;
                                    *pos += 1;
                                    if let ::core::option::Option::Some(__told) = *told {
                                        __told(&mut *state, __k, spans.of()[__at].0);
                                    }
                                    *leaf_began = __at as u32;
                                    __s = #mid_st;
                                }
                                if __s == #mid_st {
                                    let ::core::option::Option::Some(__k) = Self::peek(src, *pos, kinds, *eof) else { *__cl_st = #mid_st; return Outcome::NeedInput; };
                                    if !(#check) { *__cl_st = #mid_st; return Outcome::Refused; }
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
                            let get_txt = payload.then(|| quote! { let __leaf_txt: &'i Text = spans.of().get(__at).and_then(|&(s, e)| input.get(s as usize..e as usize)).unwrap_or_default(); });
                            let taken = if payload { vec![quote! { __leaf_txt }] } else { Vec::new() };
                            let span_stmt = self.rule_needs_began[rule as usize].then(|| quote! { let span = __parso_walk_span_of(spans.of(), __at as u32, __at as u32 + 1); });
                            let call = self.emit_value(rule, &taken)?;
                            let (nest_stmt, deep_expr) = self.sess_nesting_check(rule, quote! { 0u32 }, quote! { __at + 1 });
                            let assign = if store {
                                quote! { *#fv = ::core::option::Option::Some(match #call { ::core::result::Result::Ok(v) => v, ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *__cl_st = #cur_st; return Outcome::Finding; } }); }
                            } else {
                                quote! { if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); *__cl_st = #cur_st; return Outcome::Finding; } }
                            };
                            let merge = self.nesting.map(|_| quote! { *cur_deep = (*cur_deep).max(#deep_expr); });
                            let cc = self.rule_is_commit[rule as usize].then(|| quote! {
                                committed.push(*pos as u32);
                                *budget = (*budget).saturating_sub(1);
                                if *budget == 0 { *__cl_st = #next_st; *pending = true; return Outcome::Output; }
                            });
                            state_arms.push(quote! {
                                if __s == #cur_st {
                                    let ::core::option::Option::Some(__k) = Self::peek(src, *pos, kinds, *eof) else { *__cl_st = #cur_st; return Outcome::NeedInput; };
                                    if __k != #pat { *__cl_st = #cur_st; return Outcome::Refused; }
                                    let __at = *pos;
                                    *pos += 1;
                                    if let ::core::option::Option::Some(__told) = *told {
                                        __told(&mut *state, __k, spans.of()[__at].0);
                                    }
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
                        let span_stmt = self.rule_needs_began[rule as usize].then(|| quote! { let span = __parso_walk_span_of(spans.of(), *pos as u32, *pos as u32); });
                        let call = self.emit_value(rule, &[])?;
                        let (nest_stmt, deep_expr) = self.sess_nesting_check(rule, quote! { 0u32 }, quote! { *pos });
                        let fv = format_ident!("r{r}_v{dot}");
                        let store = self.model.carries(&syms[dot]) && !self.is_silent_nt(self.model.lhs(rule));
                        let assign = if store {
                            quote! { *#fv = ::core::option::Option::Some(match #call { ::core::result::Result::Ok(v) => v, ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *__cl_st = #cur_st; return Outcome::Finding; } }); }
                        } else {
                            quote! { if let ::core::result::Result::Err(e) = #call { *first = ::core::option::Option::Some(Error::Semantic(e)); *__cl_st = #cur_st; return Outcome::Finding; } }
                        };
                        let merge = self.nesting.map(|_| quote! { *cur_deep = (*cur_deep).max(#deep_expr); });
                        st_id += 1;
                        let cc = self.rule_is_commit[rule as usize].then(|| quote! {
                            committed.push(*pos as u32);
                            *budget = (*budget).saturating_sub(1);
                            if *budget == 0 { *__cl_st = #st_id; *pending = true; return Outcome::Output; }
                        });
                        state_arms.push(quote! {
                            if __s == #cur_st {
                                let ::core::option::Option::Some(__k) = Self::peek(src, *pos, kinds, *eof) else { *__cl_st = #cur_st; return Outcome::NeedInput; };
                                if !(#check) { *__cl_st = #cur_st; return Outcome::Refused; }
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
                        if matches!(op, Op::CallAcyclic { .. })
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
                                let store = carries.then(|| {
                                    let uw = unwrap_val(nt, quote! { __rv });
                                    quote! { *#fv = ::core::option::Option::Some(#uw); }
                                });
                                let merge = self.nesting.map(|_| quote! { *cur_deep = (*cur_deep).max(__rd); });
                                let restore_td = need_td.then(|| quote! { *cur_tail_deep = tail_deep_stack.pop().unwrap_or(0); });
                                state_arms.push(quote! {
                                    if __s == #recv_st {
                                        let (__rv, __rd) = pending_ret.take().expect("ret");
                                        #restore_td
                                        #store
                                        #merge
                                        __s = #next_st;
                                    }
                                });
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
                        let store = carries.then(|| {
                            let uw = unwrap_val(nt, quote! { __rv });
                            quote! { *#fv = ::core::option::Option::Some(#uw); }
                        });
                        let merge = self.nesting.map(|_| quote! { *cur_deep = (*cur_deep).max(__rd); });
                        let restore_td = need_td.then(|| quote! { *cur_tail_deep = tail_deep_stack.pop().unwrap_or(0); });
                        state_arms.push(quote! {
                            if __s == #recv_st {
                                let (__rv, __rd) = pending_ret.take().expect("ret");
                                #restore_td
                                #store
                                #merge
                                __s = #next_st;
                            }
                        });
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
                // Emit unwind arm for this tail rule.
                let span_stmt = self.rule_needs_began[r as usize].then(|| {
                    quote! { let span = __parso_walk_span_of(spans.of(), began, *pos as u32); }
                });
                let call = self.emit_value(r, &taken)?;
                let deep0 = if self.nesting.is_some() { quote! { (*acc_deep).max(child_deep) } } else { quote! { 0u32 } };
                let (nest_stmt, deep_expr) = self.sess_nesting_check(r, deep0, quote! { *pos });
                let set_d = self.nesting.map(|_| quote! { *acc_deep = #deep_expr; });
                let cc = self.rule_is_commit[r as usize].then(|| quote! {
                    committed.push(*pos as u32);
                    *budget = (*budget).saturating_sub(1);
                    if *budget == 0 { *__cl_st = #unwind_st; *pending = true; return Outcome::Output; }
                });
                unwind_arms.push(quote! {
                    #cenum_name::#rvar { #(#fnames)* } => {
                        let __prev = acc.take().expect("collect acc");
                        #span_stmt
                        let __nv = match #call {
                            ::core::result::Result::Ok(v) => v,
                            ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *__cl_st = #unwind_st; return Outcome::Finding; }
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
                        let ::core::option::Option::Some(__k) = Self::peek(src, *pos, kinds, *eof) else { *__cl_st = #end_st; return Outcome::NeedInput; };
                        if !(#check) { *__cl_st = #end_st; return Outcome::Refused; }
                    }
                });
                let span_stmt = self.rule_needs_began[r as usize].then(|| {
                    quote! { let span = __parso_walk_span_of(spans.of(), *began, *pos as u32); }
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
                let (nest_stmt, deep_expr) = self.sess_nesting_check(r, deep0, quote! { *pos });
                let set_d = self.nesting.map(|_| quote! { *acc_deep = #deep_expr; });
                let cc = self.rule_is_commit[r as usize].then(|| quote! {
                    committed.push(*pos as u32);
                    *budget = (*budget).saturating_sub(1);
                    if *budget == 0 { *__cl_st = #unwind_st; *pending = true; return Outcome::Output; }
                });
                state_arms.push(quote! {
                    if __s == #end_st {
                        #need_check
                        #span_stmt
                        let __bv = match #call {
                            ::core::result::Result::Ok(v) => v,
                            ::core::result::Result::Err(e) => { *first = ::core::option::Option::Some(Error::Semantic(e)); *__cl_st = #end_st; return Outcome::Finding; }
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

        // Emit unwind check for lazy items BEFORE popping.
        let mut need_peek_arms = Vec::new();
        for &r in &rules {
            if self.syms_of[r as usize].last() == Some(&PlanSym::Nt(a))
                && let ReduceSchedule::Lazy(m) = self.ir.rules[r as usize].schedule
            {
                let rvar = format_ident!("R{r}");
                let check = self.bits_pat_check(quote! { __k }, self.mask_bits(m));
                need_peek_arms.push(quote! {
                    #cenum_name::#rvar { .. } => {
                        let ::core::option::Option::Some(__k) = Self::peek(src, *pos, kinds, *eof) else { *__cl_st = #unwind_st; return Outcome::NeedInput; };
                        if !(#check) { *__cl_st = #unwind_st; return Outcome::Refused; }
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
            quote! { *__cl_st = 0; return Outcome::Refused; },
            |r, _is_empty| {
                let st = choose_arm_map.iter().find(|&&(rr, _)| rr == r).expect("rule state").1;
                let set_b = self.rule_needs_began[r as usize].then(|| quote! { *began = *pos as u32; });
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
        let fdef = quote! { #fvar { #(#fdefs)* }, };
        let deep_v = if self.nesting.is_some() { quote! { *acc_deep } } else { quote! { 0u32 } };
        let wrapped = wrap_val(a, quote! { __res });
        let deliver = if a == self.start {
            quote! {
                let __res = acc.take().expect("collect root");
                let __d = #deep_v;
                frames.pop();
                if frames.is_empty() {
                    *root = ::core::option::Option::Some(__res);
                } else {
                    *pending_ret = ::core::option::Option::Some((#wrapped, __d));
                }
                continue 'walk;
            }
        } else {
            quote! {
                let __res = acc.take().expect("collect res");
                let __d = #deep_v;
                frames.pop();
                *pending_ret = ::core::option::Option::Some((#wrapped, __d));
                continue 'walk;
            }
        };
        let arm = quote! {
            SessFrame::#fvar { #(#fpat)* } => 'cl: loop {
                let mut __s = *__cl_st;
                if __s == 0 {
                    let ::core::option::Option::Some(__k) = Self::peek(src, *pos, kinds, *eof) else { *__cl_st = 0; return Outcome::NeedInput; };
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
            },
        };
        Ok((cenum, fdef, arm))
    }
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
}

struct ExtraCont {
    id: u32,
    saved_slots: Vec<(Ident, TokenStream2)>,
    saved_follows: Vec<Ident>,
    pending_resumes: Vec<PendingResume>,
    next_slot: u16,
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
    Cyclic { scc: u32 },
    #[allow(dead_code)]
    TailLoopSilent,
    #[allow(dead_code)]
    TailLoopList,
    #[allow(dead_code)]
    CollectBase,
    #[allow(dead_code)]
    CollectTail,
}
