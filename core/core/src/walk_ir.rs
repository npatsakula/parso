//! The structured walk IR: a verified, flat representation of a grammar's
//! predictive and hybrid execution plan, shared by `parso-macros` and
//! `parso-jit-cranelift`.
//!
//! Each nonterminal belongs to a strongly connected component (SCC) classified
//! into one of five execution shapes:
//!
//! - [`SccKind::Acyclic`]: direct call with bounded stack depth proved
//!   statically by `topo_rank[callee] < topo_rank[caller]`.
//! - [`SccKind::TailLoop`]: right-recursive [`NtKind::List`] or
//!   [`NtKind::Silent`] rule lowered to an O(1)-stack loop.
//! - [`SccKind::CollectLoop`]: tail-self-recursive [`NtKind::Rule`] lowered to
//!   a loop that collects items and closes them right-to-left (preserving LR
//!   reduction order).
//! - [`SccKind::Cyclic`]: multi-NT or non-tail predictive cycle run as an
//!   iterative continuation machine with **linear single-entry chain fusion**
//!   (no exponential branch cloning) and **O(1) tail-jumps** for `Silent` and
//!   `List` rules.
//! - [`SccKind::LrSubwalk`]: non-predictive SCC (precedence tiers,
//!   left-recursion, or non-uniform LR reduction schedule) backed by
//!   [`ParseIr`].
//!
//! Correctness by construction:
//! - Every production in a fused chain owns its own `(began, deep)` slot, so
//!   sibling or parent nesting depth never leaks into a child.
//! - Non-empty nullable productions are tracked separately via `nullable_rule`
//!   and dispatched only when the lookahead is in the caller's exact follow
//!   set (`FollowRef`), so invalid contexts are refused before any semantic
//!   action runs.
//! - Empty cyclic children on `PushFrame` close inline without pushing a
//!   continuation frame.
//!
//! All verifier logic lives inside `verus!` and is checked by both Verus and
//! Kani under `tools/formal/check.sh`.

use std::collections::{BTreeMap, BTreeSet};

use vstd::prelude::*;

use crate::gplan::{Conflict, ParsePlan, PlanSym};
use crate::ir_walk::{ParseIr, Step};
use crate::lr::{Action, Col, Lr, LrSym, Nt, RuleId};

verus! {

/// What a nonterminal represents for semantic emission and tail-looping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NtKind {
    /// A user-visible rule (or inline group): emits a typed value, may bump
    /// nesting depth, and preserves LR reduction order.
    Rule,
    /// A positioned `@action`: emits a typed value, never bumps nesting depth.
    Action,
    /// An optional sugar (`x?`).
    Opt,
    /// A repetition sugar (`x*`, `x+`, `sep`, `trail`): internal `Vec` glue
    /// eligible for O(1) tail-looping.
    List,
    /// A structural rule marked `silent`: emits no trait method or type, never
    /// bumps nesting depth, and is eligible for O(1) tail-jumping.
    Silent,
    /// A precedence tier owned by another rule: emits no depth bump of its own
    /// and is executed inside an [`SccKind::LrSubwalk`].
    Tier,
}

/// How an SCC is executed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SccKind {
    Acyclic,
    TailLoop,
    CollectLoop,
    Cyclic,
    LrSubwalk,
}

/// How a call site determines the exact follow set for a nullable callee.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FollowRef {
    /// Exact follow set is the static bitmask `masks[mask_id]`.
    Static(u32),
    /// Exact follow set is `masks[mask_id] | caller_follow`.
    Union(u32),
}

/// When an LR(1) table reduces a production.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReduceSchedule {
    /// One-symbol rule reduced unconditionally when its symbol is shifted.
    Eager,
    /// Reduced only when lookahead is in `masks[mask_id]`.
    Lazy(u32),
    /// Empty rule reduced on the caller's exact follow set.
    Empty,
}

/// A sorted `(col, rule)` dispatch entry for a nonterminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DispatchEntry {
    pub col: u32,
    pub rule: u32,
}

/// Per-nonterminal plan metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NtPlan {
    pub kind: NtKind,
    pub scc: u32,
    pub scc_kind: SccKind,
    pub topo_rank: u32,
    pub nullable: bool,
    pub needs_follow: bool,
    /// Set when the NT has exactly one non-empty production and no empty
    /// production (eligible for linear single-entry chain fusion).
    pub single_prod: Option<u32>,
    pub dispatch_start: u32,
    pub dispatch_len: u32,
    /// The NT's empty (`rhs_len == 0`) production, if any.
    pub empty_rule: Option<u32>,
    /// The NT's single non-empty nullable production, if any. Dispatched only
    /// when `la` is in the caller's active follow set.
    pub nullable_rule: Option<u32>,
    /// Index into `WalkIr::subwalk_metas` / `WalkIr::subwalks` when this NT is
    /// an entry point of an [`SccKind::LrSubwalk`] SCC.
    pub subwalk: Option<u32>,
}

/// Per-rule plan metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RulePlan {
    pub lhs: u32,
    pub rhs_start: u32,
    pub rhs_len: u16,
    pub schedule: ReduceSchedule,
    pub bumps_depth: bool,
    pub silent: bool,
    pub ops_start: u32,
    pub ops_len: u32,
    pub max_slots: u16,
}

/// One symbol on a rule's right-hand side, stored flat in `WalkIr::rule_rhs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WalkSym {
    Term(u32),
    Nt(u32),
}

/// Metadata for a verified per-entry [`ParseIr`] subwalk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubwalkMeta {
    pub entry_nt: u32,
    pub first_mask: u32,
    pub accept_mask: u32,
}

/// One instruction of the structured walk IR.
#[allow(inconsistent_fields)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    /// Start a production instance: record `pos` as `began[slot]` and reset
    /// `deep[slot] = 0`.
    Begin { slot: u16 },
    /// Shift exact or payload terminal `col`.
    Shift { col: u32, payload: bool },
    /// Shift a single-terminal child NT and close `rule` inline, merging its
    /// depth into `parent_slot`.
    LeafChild { col: u32, payload: bool, rule: u32, parent_slot: u16 },
    /// Close an empty-only child NT inline when `la` is in `follow`, merging
    /// depth 0 into `parent_slot`.
    EmptyChild { rule: u32, follow: FollowRef, parent_slot: u16 },
    /// Directly call an `Acyclic`, `TailLoop`, or `CollectLoop` NT with strictly
    /// lower `topo_rank`.
    CallAcyclic { nt: u32, follow: FollowRef, parent_slot: u16 },
    /// Enter a `Cyclic` SCC from outside the machine, saving continuation base.
    CallMachine { nt: u32, follow: FollowRef, parent_slot: u16 },
    /// Invoke a verified per-entry LR(1) subwalk for an [`SccKind::LrSubwalk`]
    /// SCC with strictly lower `topo_rank`.
    CallLrSubwalk { subwalk: u32, follow: FollowRef, parent_slot: u16 },
    /// O(1) tail-jump to `nt` with no continuation frame push. Valid for
    /// `Silent` and `List` rules whose schedule does not lose lookahead checks.
    TailJump { nt: u32, follow: FollowRef },
    /// Push continuation frame `frame_id` and enter `target_nt` (or close
    /// `target_nt`'s `empty_rule` inline without pushing).
    PushFrame { frame_id: u32, target_nt: u32, follow: FollowRef },
    /// Check `la` is in `masks[mask_id]` before closing a `Lazy` rule.
    Need { mask_id: u32 },
    /// Close `rule` using `slot`'s `(began, deep)`, optionally merging its
    /// resulting depth into `parent_slot`.
    Close { rule: u32, slot: u16, parent_slot: Option<u16>, commit: bool },
}

/// A continuation frame pushed when entering a cyclic child that could not be
/// fused or tail-jumped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FramePlan {
    pub chain_len: u16,
    pub slots_saved: u16,
    pub max_slots: u16,
    pub owner_topo_rank: u32,
    pub target_nt: u32,
    pub child_parent_slot: u16,
    pub resume_ops_start: u32,
    pub resume_ops_len: u32,
}

/// Saved rule-position metadata for one slot in a [`FramePlan`]'s chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameSlot {
    pub rule: u32,
    pub dot: u16,
    pub slot: u16,
}

/// Validation failure returned by `verify_walk_ir`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WalkVerifyError {
    BadShape,
    BadBounds,
    BadNt { nt: usize },
    BadDispatch { nt: usize, index: usize },
    BadRule { rule: usize },
    BadOp { is_resume: bool, owner: usize, index: usize },
    BadFrame { frame: usize },
    BadSubwalk { subwalk: usize },
}

pub(crate) open spec fn follow_mask_id(f: FollowRef) -> usize {
    match f {
        FollowRef::Static(m) => m as usize,
        FollowRef::Union(m) => m as usize,
    }
}

pub(crate) open spec fn mask_has_spec(
    masks: Seq<u64>,
    mask_words: int,
    mask_id: int,
    col: int,
) -> bool {
    let word_idx = mask_id * mask_words + (col / 64);
    let bit = (col % 64) as u64;
    0 <= word_idx < masks.len() && ((masks[word_idx] >> bit) & 1u64) != 0u64
}

pub(crate) open spec fn op_ok(
    op: Op,
    n_nts: int,
    n_rules: int,
    n_frames: int,
    n_subwalks: int,
    mask_count: int,
    eof_col: int,
    max_slots: int,
    caller_scc: u32,
    caller_scc_kind: SccKind,
    caller_topo_rank: int,
    caller_lhs: Option<u32>,
    nts: Seq<NtPlan>,
    rules: Seq<RulePlan>,
    rule_rhs: Seq<WalkSym>,
    frames: Seq<FramePlan>,
    subwalks: Seq<SubwalkMeta>,
) -> bool {
    match op {
        Op::Begin { slot } => (slot as int) < max_slots,
        Op::Shift { col, .. } => (col as int) < eof_col,
        Op::LeafChild { col, rule, parent_slot, .. } => {
            (col as int) < eof_col
                && 1 <= (rule as int) && (rule as int) < n_rules
                && rules[rule as int].rhs_len == 1
                && (rules[rule as int].rhs_start as int) < rule_rhs.len() as int
                && rule_rhs[rules[rule as int].rhs_start as int] == WalkSym::Term(col)
                && (parent_slot as int) < max_slots
        }
        Op::EmptyChild { rule, follow, parent_slot } => {
            1 <= (rule as int) && (rule as int) < n_rules
                && rules[rule as int].rhs_len == 0
                && (follow_mask_id(follow) as int) < mask_count
                && (parent_slot as int) < max_slots
        }
        Op::CallAcyclic { nt, follow, parent_slot } => {
            (nt as int) < n_nts
                && (nts[nt as int].scc_kind is Acyclic
                    || nts[nt as int].scc_kind is TailLoop
                    || nts[nt as int].scc_kind is CollectLoop)
                && (nts[nt as int].topo_rank as int) < caller_topo_rank
                && (follow_mask_id(follow) as int) < mask_count
                && (parent_slot as int) < max_slots
        }
        Op::CallMachine { nt, follow, parent_slot } => {
            (nt as int) < n_nts
                && nts[nt as int].scc_kind is Cyclic
                && (nts[nt as int].topo_rank as int) < caller_topo_rank
                && (follow_mask_id(follow) as int) < mask_count
                && (parent_slot as int) < max_slots
        }
        Op::CallLrSubwalk { subwalk, follow, parent_slot } => {
            (subwalk as int) < n_subwalks
                && (subwalks[subwalk as int].entry_nt as int) < n_nts
                && nts[subwalks[subwalk as int].entry_nt as int].scc_kind is LrSubwalk
                && (nts[subwalks[subwalk as int].entry_nt as int].topo_rank as int) < caller_topo_rank
                && (follow_mask_id(follow) as int) < mask_count
                && (parent_slot as int) < max_slots
        }
        Op::TailJump { nt, follow } => {
            (nt as int) < n_nts
                && nts[nt as int].scc == caller_scc
                && (match (caller_scc_kind, nts[nt as int].scc_kind) {
                    (SccKind::TailLoop, SccKind::TailLoop)
                    | (SccKind::CollectLoop, SccKind::CollectLoop) => {
                        match caller_lhs {
                            Some(lhs) => lhs == nt,
                            None => false,
                        }
                    }
                    (SccKind::Cyclic, SccKind::Cyclic) => true,
                    _ => false,
                })
                && (nts[nt as int].topo_rank as int) == caller_topo_rank
                && (follow_mask_id(follow) as int) < mask_count
        }
        Op::PushFrame { frame_id, target_nt, follow } => {
            caller_scc_kind is Cyclic
                && (frame_id as int) < n_frames
                && (target_nt as int) < n_nts
                && nts[target_nt as int].scc == caller_scc
                && (nts[target_nt as int].topo_rank as int) == caller_topo_rank
                && (frames[frame_id as int].target_nt as int) == (target_nt as int)
                && nts[target_nt as int].scc_kind is Cyclic
                && (frames[frame_id as int].slots_saved as int) <= max_slots
                && (frames[frame_id as int].owner_topo_rank as int) == caller_topo_rank
                && (follow_mask_id(follow) as int) < mask_count
        }
        Op::Need { mask_id } => (mask_id as int) < mask_count,
        Op::Close { rule, slot, parent_slot, .. } => {
            1 <= (rule as int) && (rule as int) < n_rules
                && (slot as int) < max_slots
                && match parent_slot {
                    Some(p) => (p as int) < max_slots,
                    None => true,
                }
        }
    }
}

pub(crate) open spec fn wf_walk_ir(
    cols: int,
    eof_col: int,
    mask_words: int,
    mask_count: int,
    start: int,
    masks: Seq<u64>,
    nts: Seq<NtPlan>,
    dispatch: Seq<DispatchEntry>,
    rules: Seq<RulePlan>,
    rule_rhs: Seq<WalkSym>,
    ops: Seq<Op>,
    frames: Seq<FramePlan>,
    resume_ops: Seq<Op>,
    frame_slots_start: Seq<u32>,
    frame_slots: Seq<FrameSlot>,
    subwalks: Seq<SubwalkMeta>,
) -> bool {
    let n_nts = nts.len() as int;
    let n_rules = rules.len() as int;
    let n_frames = frames.len() as int;
    let n_subwalks = subwalks.len() as int;
    cols > 0
        && 0 <= eof_col < cols
        && eof_col < (u32::MAX as int)
        && mask_words > 0
        && mask_words == (cols - 1) / 64 + 1
        && masks.len() as int == mask_count * mask_words
        && n_nts > 0
        && 0 < n_rules && n_rules <= 0x10000
        && 0 <= start < n_nts
        && n_subwalks <= (u32::MAX as int)
        && frame_slots_start.len() as int == n_frames
        && (forall|sw: int| 0 <= sw < n_subwalks ==> {
            let meta = #[trigger] subwalks[sw];
            (meta.entry_nt as int) < n_nts
                && nts[meta.entry_nt as int].scc_kind is LrSubwalk
                && nts[meta.entry_nt as int].subwalk == Some(sw as u32)
                && (meta.first_mask as int) < mask_count
                && (meta.accept_mask as int) < mask_count
        })
        && (forall|a: int| 0 <= a < n_nts ==> {
            let nt = #[trigger] nts[a];
            let d0 = nt.dispatch_start as int;
            let dlen = nt.dispatch_len as int;
            0 <= d0 && d0 + dlen <= dispatch.len() as int
                && (forall|i: int| 0 <= i < dlen ==> {
                    let e = #[trigger] dispatch[d0 + i];
                    (e.col as int) < eof_col
                        && 1 <= (e.rule as int) && (e.rule as int) < n_rules
                        && (rules[e.rule as int].lhs as int) == a
                        && (i > 0 ==> dispatch[d0 + i - 1].col < e.col)
                })
                && match nt.empty_rule {
                    Some(r) => 1 <= (r as int) && (r as int) < n_rules
                        && (rules[r as int].lhs as int) == a
                        && rules[r as int].rhs_len == 0,
                    None => true,
                }
                && match nt.nullable_rule {
                    Some(r) => 1 <= (r as int) && (r as int) < n_rules
                        && (rules[r as int].lhs as int) == a
                        && rules[r as int].rhs_len > 0,
                    None => true,
                }
                && match nt.single_prod {
                    Some(r) => 1 <= (r as int) && (r as int) < n_rules
                        && (rules[r as int].lhs as int) == a
                        && nt.empty_rule is None
                        && nt.nullable_rule is None,
                    None => true,
                }
                && match nt.subwalk {
                    Some(sw) => (sw as int) < n_subwalks
                        && (subwalks[sw as int].entry_nt as int) == a
                        && nt.scc_kind is LrSubwalk,
                    None => !(a == start && nt.scc_kind is LrSubwalk),
                }
        })
        && (forall|r: int| 1 <= r < n_rules ==> {
            let rule = #[trigger] rules[r];
            let rs0 = rule.rhs_start as int;
            let rslen = rule.rhs_len as int;
            let o0 = rule.ops_start as int;
            let olen = rule.ops_len as int;
            (rule.lhs as int) < n_nts
                && 0 <= rs0 && rs0 + rslen <= rule_rhs.len() as int
                && (forall|i: int| 0 <= i < rslen ==> match #[trigger] rule_rhs[rs0 + i] {
                    WalkSym::Term(c) => (c as int) < eof_col,
                    WalkSym::Nt(b) => (b as int) < n_nts,
                })
                && 0 <= o0 && o0 + olen <= ops.len() as int
                && (olen > 0 && !(nts[rule.lhs as int].scc_kind is LrSubwalk) ==> rule.max_slots >= 1)
                && match rule.schedule {
                    ReduceSchedule::Lazy(m) => (m as int) < mask_count,
                    ReduceSchedule::Eager | ReduceSchedule::Empty => true,
                }
                && (forall|i: int| 0 <= i < olen ==> op_ok(
                    #[trigger] ops[o0 + i],
                    n_nts,
                    n_rules,
                    n_frames,
                    n_subwalks,
                    mask_count,
                    eof_col,
                    rule.max_slots as int,
                    nts[rule.lhs as int].scc,
                    nts[rule.lhs as int].scc_kind,
                    nts[rule.lhs as int].topo_rank as int,
                    Some(rule.lhs),
                    nts,
                    rules,
                    rule_rhs,
                    frames,
                    subwalks,
                ))
        })
        && (forall|f: int| 0 <= f < n_frames ==> {
            let fr = #[trigger] frames[f];
            let fs0 = frame_slots_start[f] as int;
            let r0 = fr.resume_ops_start as int;
            let rlen = fr.resume_ops_len as int;
            fr.chain_len >= 1
                && fr.slots_saved >= fr.chain_len
                && fr.max_slots >= fr.slots_saved
                && (fr.target_nt as int) < n_nts
                && nts[fr.target_nt as int].scc_kind is Cyclic
                && (nts[fr.target_nt as int].topo_rank as int) == (fr.owner_topo_rank as int)
                && (fr.child_parent_slot as int) < (fr.slots_saved as int)
                && 0 <= fs0 && fs0 + (fr.chain_len as int) <= frame_slots.len() as int
                && (forall|s: int| 0 <= s < (fr.chain_len as int) ==> {
                    let fs = #[trigger] frame_slots[fs0 + s];
                    1 <= (fs.rule as int) && (fs.rule as int) < n_rules
                        && (fs.slot as int) < (fr.slots_saved as int)
                        && (fs.dot as int) < (rules[fs.rule as int].rhs_len as int)
                        && (rule_rhs[rules[fs.rule as int].rhs_start as int + fs.dot as int] is Nt)
                        && (s == 0 ==> nts[rules[fs.rule as int].lhs as int].scc == nts[fr.target_nt as int].scc)
                })
                && 0 <= r0 && r0 + rlen <= resume_ops.len() as int
                && (forall|i: int| 0 <= i < rlen ==> op_ok(
                    #[trigger] resume_ops[r0 + i],
                    n_nts,
                    n_rules,
                    n_frames,
                    n_subwalks,
                    mask_count,
                    eof_col,
                    fr.max_slots as int,
                    nts[fr.target_nt as int].scc,
                    SccKind::Cyclic,
                    fr.owner_topo_rank as int,
                    None,
                    nts,
                    rules,
                    rule_rhs,
                    frames,
                    subwalks,
                ))
        })
}

/// Checks bit `col` of bitmask `mask_id` in packed `masks`.
pub(crate) fn mask_has(
    masks: &[u64],
    mask_words: usize,
    mask_id: usize,
    col: usize,
) -> (res: bool)
    requires
        mask_words > 0,
    ensures
        res == mask_has_spec(masks@, mask_words as int, mask_id as int, col as int),
    no_unwind
{
    let len = masks.len();
    let base = match mask_id.checked_mul(mask_words) {
        Some(v) => v,
        None => {
            assert(mask_id as int * mask_words as int > usize::MAX as int);
            assert(len as int <= usize::MAX as int);
            assert((col as int) / 64 >= 0);
            assert(mask_id as int * mask_words as int + (col as int) / 64 >= masks@.len() as int);
            return false;
        }
    };
    let idx = match base.checked_add(col / 64) {
        Some(v) if v < len => v,
        _ => {
            assert(base as int == mask_id as int * mask_words as int);
            assert(mask_id as int * mask_words as int + (col as int) / 64 >= masks@.len() as int);
            return false;
        }
    };
    let bit = (col % 64) as u64;
    ((masks[idx] >> bit) & 1u64) != 0u64
}

fn follow_mask_idx(f: FollowRef) -> (res: usize)
    ensures
        res == follow_mask_id(f),
    no_unwind
{
    match f {
        FollowRef::Static(m) => m as usize,
        FollowRef::Union(m) => m as usize,
    }
}

fn check_op(
    op: Op,
    n_nts: usize,
    n_rules: usize,
    n_frames: usize,
    n_subwalks: usize,
    mask_count: usize,
    eof_col: usize,
    max_slots: usize,
    caller_scc: u32,
    caller_scc_kind: SccKind,
    caller_topo_rank: u32,
    caller_lhs: Option<u32>,
    nts: &[NtPlan],
    rules: &[RulePlan],
    rule_rhs: &[WalkSym],
    frames: &[FramePlan],
    subwalks: &[SubwalkMeta],
) -> (res: bool)
    requires
        n_nts == nts@.len(),
        n_rules == rules@.len(),
        n_frames == frames@.len(),
        n_subwalks == subwalks@.len(),
    ensures
        res == op_ok(
            op,
            n_nts as int,
            n_rules as int,
            n_frames as int,
            n_subwalks as int,
            mask_count as int,
            eof_col as int,
            max_slots as int,
            caller_scc,
            caller_scc_kind,
            caller_topo_rank as int,
            caller_lhs,
            nts@,
            rules@,
            rule_rhs@,
            frames@,
            subwalks@,
        ),
    no_unwind
{
    match op {
        Op::Begin { slot } => (slot as usize) < max_slots,
        Op::Shift { col, .. } => (col as usize) < eof_col,
        Op::LeafChild { col, rule, parent_slot, .. } => {
            if (col as usize) >= eof_col
                || rule == 0
                || (rule as usize) >= n_rules
                || (parent_slot as usize) >= max_slots
            {
                return false;
            }
            let r = rules[rule as usize];
            if r.rhs_len != 1 || (r.rhs_start as usize) >= rule_rhs.len() {
                return false;
            }
            match rule_rhs[r.rhs_start as usize] {
                WalkSym::Term(c) => c == col,
                WalkSym::Nt(_) => false,
            }
        }
        Op::EmptyChild { rule, follow, parent_slot } => {
            rule >= 1
                && (rule as usize) < n_rules
                && rules[rule as usize].rhs_len == 0
                && follow_mask_idx(follow) < mask_count
                && (parent_slot as usize) < max_slots
        }
        Op::CallAcyclic { nt, follow, parent_slot } => {
            (nt as usize) < n_nts
                && matches!(nts[nt as usize].scc_kind, SccKind::Acyclic | SccKind::TailLoop | SccKind::CollectLoop)
                && nts[nt as usize].topo_rank < caller_topo_rank
                && follow_mask_idx(follow) < mask_count
                && (parent_slot as usize) < max_slots
        }
        Op::CallMachine { nt, follow, parent_slot } => {
            (nt as usize) < n_nts
                && matches!(nts[nt as usize].scc_kind, SccKind::Cyclic)
                && nts[nt as usize].topo_rank < caller_topo_rank
                && follow_mask_idx(follow) < mask_count
                && (parent_slot as usize) < max_slots
        }
        Op::CallLrSubwalk { subwalk, follow, parent_slot } => {
            (subwalk as usize) < n_subwalks
                && (subwalks[subwalk as usize].entry_nt as usize) < n_nts
                && matches!(nts[subwalks[subwalk as usize].entry_nt as usize].scc_kind, SccKind::LrSubwalk)
                && nts[subwalks[subwalk as usize].entry_nt as usize].topo_rank < caller_topo_rank
                && follow_mask_idx(follow) < mask_count
                && (parent_slot as usize) < max_slots
        }
        Op::TailJump { nt, follow } => {
            (nt as usize) < n_nts
                && nts[nt as usize].scc == caller_scc
                && (match (caller_scc_kind, nts[nt as usize].scc_kind) {
                    (SccKind::TailLoop, SccKind::TailLoop)
                    | (SccKind::CollectLoop, SccKind::CollectLoop) => {
                        match caller_lhs {
                            Some(lhs) => lhs == nt,
                            None => false,
                        }
                    }
                    (SccKind::Cyclic, SccKind::Cyclic) => true,
                    _ => false,
                })
                && nts[nt as usize].topo_rank == caller_topo_rank
                && follow_mask_idx(follow) < mask_count
        }
        Op::PushFrame { frame_id, target_nt, follow } => {
            matches!(caller_scc_kind, SccKind::Cyclic)
                && (frame_id as usize) < n_frames
                && (target_nt as usize) < n_nts
                && nts[target_nt as usize].scc == caller_scc
                && nts[target_nt as usize].topo_rank == caller_topo_rank
                && frames[frame_id as usize].target_nt == target_nt
                && matches!(nts[target_nt as usize].scc_kind, SccKind::Cyclic)
                && (frames[frame_id as usize].slots_saved as usize) <= max_slots
                && frames[frame_id as usize].owner_topo_rank == caller_topo_rank
                && follow_mask_idx(follow) < mask_count
        }
        Op::Need { mask_id } => (mask_id as usize) < mask_count,
        Op::Close { rule, slot, parent_slot, .. } => {
            rule >= 1
                && (rule as usize) < n_rules
                && (slot as usize) < max_slots
                && match parent_slot {
                    Some(p) => (p as usize) < max_slots,
                    None => true,
                }
        }
    }
}

/// Validates all shapes, indices, follow masks, slot bounds, rule RHS slices,
/// subwalk entries, and acyclic call rank ordering of a [`WalkIr`].
#[allow(unused_variables)]
pub(crate) fn verify_walk_ir(
    cols: usize,
    eof_col: usize,
    mask_words: usize,
    mask_count: usize,
    start: usize,
    masks: &[u64],
    nts: &[NtPlan],
    dispatch: &[DispatchEntry],
    rules: &[RulePlan],
    rule_rhs: &[WalkSym],
    ops: &[Op],
    frames: &[FramePlan],
    resume_ops: &[Op],
    frame_slots_start: &[u32],
    frame_slots: &[FrameSlot],
    subwalks: &[SubwalkMeta],
) -> (res: Result<(), WalkVerifyError>)
    ensures
        res is Ok ==> wf_walk_ir(
            cols as int,
            eof_col as int,
            mask_words as int,
            mask_count as int,
            start as int,
            masks@,
            nts@,
            dispatch@,
            rules@,
            rule_rhs@,
            ops@,
            frames@,
            resume_ops@,
            frame_slots_start@,
            frame_slots@,
            subwalks@,
        ),
    no_unwind
{
    if cols == 0 || eof_col >= cols || eof_col >= (u32::MAX as usize) || mask_words == 0 {
        return Err(WalkVerifyError::BadBounds);
    }
    let expected_words = (cols - 1) / 64 + 1;
    if mask_words != expected_words {
        return Err(WalkVerifyError::BadShape);
    }
    match mask_count.checked_mul(mask_words) {
        Some(len) if len == masks.len() => {}
        _ => return Err(WalkVerifyError::BadShape),
    }
    let n_nts = nts.len();
    let n_rules = rules.len();
    let n_frames = frames.len();
    let n_subwalks = subwalks.len();
    if n_nts == 0 || n_rules == 0 || n_rules > 0x10000 || start >= n_nts || n_subwalks > (u32::MAX as usize) {
        return Err(WalkVerifyError::BadBounds);
    }
    if frame_slots_start.len() != n_frames {
        return Err(WalkVerifyError::BadShape);
    }

    let mut sw: usize = 0;
    while sw < n_subwalks
        invariant
            0 <= sw <= n_subwalks == subwalks@.len(),
            n_subwalks <= (u32::MAX as int),
            n_nts == nts@.len(),
            forall|k: int| 0 <= k < sw ==> {
                let meta = #[trigger] subwalks@[k];
                (meta.entry_nt as int) < n_nts as int
                    && nts@[meta.entry_nt as int].scc_kind is LrSubwalk
                    && nts@[meta.entry_nt as int].subwalk == Some(k as u32)
                    && (meta.first_mask as int) < mask_count as int
                    && (meta.accept_mask as int) < mask_count as int
            },
        decreases n_subwalks - sw,
    {
        let meta = subwalks[sw];
        if (meta.entry_nt as usize) >= n_nts
            || !matches!(nts[meta.entry_nt as usize].scc_kind, SccKind::LrSubwalk)
            || nts[meta.entry_nt as usize].subwalk != Some(sw as u32)
            || (meta.first_mask as usize) >= mask_count
            || (meta.accept_mask as usize) >= mask_count
        {
            return Err(WalkVerifyError::BadSubwalk { subwalk: sw });
        }
        sw += 1;
    }

    let mut a: usize = 0;
    while a < n_nts
        invariant
            0 <= a <= n_nts == nts@.len(),
            n_rules == rules@.len(),
            n_subwalks == subwalks@.len(),
            forall|k: int| 0 <= k < a ==> {
                let nt = #[trigger] nts@[k];
                let d0 = nt.dispatch_start as int;
                let dlen = nt.dispatch_len as int;
                0 <= d0 && d0 + dlen <= dispatch@.len() as int
                    && (forall|i: int| 0 <= i < dlen ==> {
                        let e = #[trigger] dispatch@[d0 + i];
                        (e.col as int) < eof_col as int
                            && 1 <= (e.rule as int) && (e.rule as int) < n_rules as int
                            && (rules@[e.rule as int].lhs as int) == k
                            && (i > 0 ==> dispatch@[d0 + i - 1].col < e.col)
                    })
                    && match nt.empty_rule {
                        Some(r) => 1 <= (r as int) && (r as int) < n_rules as int
                            && (rules@[r as int].lhs as int) == k
                            && rules@[r as int].rhs_len == 0,
                        None => true,
                    }
                    && match nt.nullable_rule {
                        Some(r) => 1 <= (r as int) && (r as int) < n_rules as int
                            && (rules@[r as int].lhs as int) == k
                            && rules@[r as int].rhs_len > 0,
                        None => true,
                    }
                    && match nt.single_prod {
                        Some(r) => 1 <= (r as int) && (r as int) < n_rules as int
                            && (rules@[r as int].lhs as int) == k
                            && nt.empty_rule is None
                            && nt.nullable_rule is None,
                        None => true,
                    }
                    && match nt.subwalk {
                        Some(sw_id) => (sw_id as int) < n_subwalks as int
                            && (subwalks@[sw_id as int].entry_nt as int) == k
                            && nt.scc_kind is LrSubwalk,
                        None => !(k == start as int && nt.scc_kind is LrSubwalk),
                    }
            },
        decreases n_nts - a,
    {
        let nt = nts[a];
        let d0 = nt.dispatch_start as usize;
        let dlen = nt.dispatch_len as usize;
        let dend = match d0.checked_add(dlen) {
            Some(v) if v <= dispatch.len() => v,
            _ => return Err(WalkVerifyError::BadNt { nt: a }),
        };
        let _ = dend;
        let mut i: usize = 0;
        let mut prev_col: u32 = 0;
        while i < dlen
            invariant
                0 <= i <= dlen,
                d0 == nt.dispatch_start as usize,
                d0 + dlen <= dispatch@.len(),
                a < n_nts,
                n_rules == rules@.len(),
                i > 0 ==> prev_col == dispatch@[d0 + i - 1].col,
                forall|j: int| 0 <= j < i ==> {
                    let e = #[trigger] dispatch@[d0 + j];
                    (e.col as int) < eof_col as int
                        && 1 <= (e.rule as int) && (e.rule as int) < n_rules as int
                        && (rules@[e.rule as int].lhs as int) == a as int
                        && (j > 0 ==> dispatch@[d0 + j - 1].col < e.col)
                },
            decreases dlen - i,
        {
            let e = dispatch[d0 + i];
            if (e.col as usize) >= eof_col
                || e.rule == 0
                || (e.rule as usize) >= n_rules
                || (rules[e.rule as usize].lhs as usize) != a
                || (i > 0 && prev_col >= e.col)
            {
                return Err(WalkVerifyError::BadDispatch { nt: a, index: i });
            }
            prev_col = e.col;
            i += 1;
        }
        if let Some(r) = nt.empty_rule {
            if r == 0 || (r as usize) >= n_rules || (rules[r as usize].lhs as usize) != a || rules[r as usize].rhs_len != 0 {
                return Err(WalkVerifyError::BadNt { nt: a });
            }
        }
        if let Some(r) = nt.nullable_rule {
            if r == 0 || (r as usize) >= n_rules || (rules[r as usize].lhs as usize) != a || rules[r as usize].rhs_len == 0 {
                return Err(WalkVerifyError::BadNt { nt: a });
            }
        }
        if let Some(r) = nt.single_prod {
            if r == 0
                || (r as usize) >= n_rules
                || (rules[r as usize].lhs as usize) != a
                || nt.empty_rule.is_some()
                || nt.nullable_rule.is_some()
            {
                return Err(WalkVerifyError::BadNt { nt: a });
            }
        }
        match nt.subwalk {
            Some(sw_id) => {
                if (sw_id as usize) >= n_subwalks
                    || (subwalks[sw_id as usize].entry_nt as usize) != a
                    || !matches!(nt.scc_kind, SccKind::LrSubwalk)
                {
                    return Err(WalkVerifyError::BadNt { nt: a });
                }
            }
            None => {
                if a == start && matches!(nt.scc_kind, SccKind::LrSubwalk) {
                    return Err(WalkVerifyError::BadNt { nt: a });
                }
            }
        }
        a += 1;
    }

    let mut r: usize = 1;
    while r < n_rules
        invariant
            1 <= r <= n_rules == rules@.len(),
            n_nts == nts@.len(),
            n_frames == frames@.len(),
            n_subwalks == subwalks@.len(),
            forall|k: int| 1 <= k < r ==> {
                let rule = #[trigger] rules@[k];
                let rs0 = rule.rhs_start as int;
                let rslen = rule.rhs_len as int;
                let o0 = rule.ops_start as int;
                let olen = rule.ops_len as int;
                (rule.lhs as int) < n_nts as int
                    && 0 <= rs0 && rs0 + rslen <= rule_rhs@.len() as int
                    && (forall|i: int| 0 <= i < rslen ==> match #[trigger] rule_rhs@[rs0 + i] {
                        WalkSym::Term(c) => (c as int) < eof_col as int,
                        WalkSym::Nt(b) => (b as int) < n_nts as int,
                    })
                    && 0 <= o0 && o0 + olen <= ops@.len() as int
                    && (olen > 0 && !(nts@[rule.lhs as int].scc_kind is LrSubwalk) ==> rule.max_slots >= 1)
                    && match rule.schedule {
                        ReduceSchedule::Lazy(m) => (m as int) < mask_count as int,
                        ReduceSchedule::Eager | ReduceSchedule::Empty => true,
                    }
                    && (forall|i: int| 0 <= i < olen ==> op_ok(
                        #[trigger] ops@[o0 + i],
                        n_nts as int,
                        n_rules as int,
                        n_frames as int,
                        n_subwalks as int,
                        mask_count as int,
                        eof_col as int,
                        rule.max_slots as int,
                        nts@[rule.lhs as int].scc,
                        nts@[rule.lhs as int].scc_kind,
                        nts@[rule.lhs as int].topo_rank as int,
                        Some(rule.lhs),
                        nts@,
                        rules@,
                        rule_rhs@,
                        frames@,
                        subwalks@,
                    ))
            },
        decreases n_rules - r,
    {
        let rule = rules[r];
        if (rule.lhs as usize) >= n_nts {
            return Err(WalkVerifyError::BadRule { rule: r });
        }
        let rs0 = rule.rhs_start as usize;
        let rslen = rule.rhs_len as usize;
        let rsend = match rs0.checked_add(rslen) {
            Some(v) if v <= rule_rhs.len() => v,
            _ => return Err(WalkVerifyError::BadRule { rule: r }),
        };
        let mut ri: usize = 0;
        while ri < rslen
            invariant
                0 <= ri <= rslen,
                rs0 == rule.rhs_start as usize,
                rsend == rs0 + rslen,
                rsend <= rule_rhs@.len(),
                forall|j: int| 0 <= j < ri ==> match #[trigger] rule_rhs@[rs0 + j] {
                    WalkSym::Term(c) => (c as int) < eof_col as int,
                    WalkSym::Nt(b) => (b as int) < n_nts as int,
                },
            decreases rslen - ri,
        {
            match rule_rhs[rs0 + ri] {
                WalkSym::Term(c) => {
                    if (c as usize) >= eof_col {
                        return Err(WalkVerifyError::BadRule { rule: r });
                    }
                }
                WalkSym::Nt(b) => {
                    if (b as usize) >= n_nts {
                        return Err(WalkVerifyError::BadRule { rule: r });
                    }
                }
            }
            ri += 1;
        }
        let o0 = rule.ops_start as usize;
        let olen = rule.ops_len as usize;
        let oend = match o0.checked_add(olen) {
            Some(v) if v <= ops.len() => v,
            _ => return Err(WalkVerifyError::BadRule { rule: r }),
        };
        if olen > 0 && !matches!(nts[rule.lhs as usize].scc_kind, SccKind::LrSubwalk) && rule.max_slots == 0 {
            return Err(WalkVerifyError::BadRule { rule: r });
        }
        if let ReduceSchedule::Lazy(m) = rule.schedule {
            if (m as usize) >= mask_count {
                return Err(WalkVerifyError::BadRule { rule: r });
            }
        }
        let caller_scc = nts[rule.lhs as usize].scc;
        let caller_scc_kind = nts[rule.lhs as usize].scc_kind;
        let caller_rank = nts[rule.lhs as usize].topo_rank;
        let mut i: usize = 0;
        while i < olen
            invariant
                0 <= i <= olen,
                o0 == rule.ops_start as usize,
                oend == o0 + olen,
                oend <= ops@.len(),
                r < n_rules == rules@.len(),
                n_nts == nts@.len(),
                n_frames == frames@.len(),
                n_subwalks == subwalks@.len(),
                (rule.lhs as int) < n_nts as int,
                caller_scc == nts@[rule.lhs as int].scc,
                caller_scc_kind == nts@[rule.lhs as int].scc_kind,
                caller_rank == nts@[rule.lhs as int].topo_rank,
                forall|j: int| 0 <= j < i ==> op_ok(
                    #[trigger] ops@[o0 + j],
                    n_nts as int,
                    n_rules as int,
                    n_frames as int,
                    n_subwalks as int,
                    mask_count as int,
                    eof_col as int,
                    rule.max_slots as int,
                    nts@[rule.lhs as int].scc,
                    nts@[rule.lhs as int].scc_kind,
                    nts@[rule.lhs as int].topo_rank as int,
                    Some(rule.lhs),
                    nts@,
                    rules@,
                    rule_rhs@,
                    frames@,
                    subwalks@,
                ),
            decreases olen - i,
        {
            if !check_op(
                ops[o0 + i],
                n_nts,
                n_rules,
                n_frames,
                n_subwalks,
                mask_count,
                eof_col,
                rule.max_slots as usize,
                caller_scc,
                caller_scc_kind,
                caller_rank,
                Some(rule.lhs),
                nts,
                rules,
                rule_rhs,
                frames,
                subwalks,
            ) {
                return Err(WalkVerifyError::BadOp { is_resume: false, owner: r, index: i });
            }
            i += 1;
        }
        r += 1;
    }

    let mut f: usize = 0;
    while f < n_frames
        invariant
            0 <= f <= n_frames == frames@.len(),
            n_frames == frame_slots_start@.len(),
            n_nts == nts@.len(),
            n_rules == rules@.len(),
            n_subwalks == subwalks@.len(),
            forall|k: int| 1 <= k < n_rules as int ==> {
                let rule = #[trigger] rules@[k];
                (rule.lhs as int) < n_nts as int
                    && 0 <= (rule.rhs_start as int)
                    && (rule.rhs_start as int) + (rule.rhs_len as int) <= rule_rhs@.len() as int
            },
            forall|k: int| 0 <= k < f ==> {
                let fr = #[trigger] frames@[k];
                let fs0 = frame_slots_start@[k] as int;
                let r0 = fr.resume_ops_start as int;
                let rlen = fr.resume_ops_len as int;
                fr.chain_len >= 1
                    && fr.slots_saved >= fr.chain_len
                    && fr.max_slots >= fr.slots_saved
                    && (fr.target_nt as int) < n_nts as int
                    && nts@[fr.target_nt as int].scc_kind is Cyclic
                    && (nts@[fr.target_nt as int].topo_rank as int) == (fr.owner_topo_rank as int)
                    && (fr.child_parent_slot as int) < (fr.slots_saved as int)
                    && 0 <= fs0 && fs0 + (fr.chain_len as int) <= frame_slots@.len() as int
                    && (forall|s: int| 0 <= s < (fr.chain_len as int) ==> {
                        let fs = #[trigger] frame_slots@[fs0 + s];
                        1 <= (fs.rule as int) && (fs.rule as int) < n_rules as int
                            && (fs.slot as int) < (fr.slots_saved as int)
                            && (fs.dot as int) < (rules@[fs.rule as int].rhs_len as int)
                            && (rule_rhs@[rules@[fs.rule as int].rhs_start as int + fs.dot as int] is Nt)
                            && (s == 0 ==> nts@[rules@[fs.rule as int].lhs as int].scc == nts@[fr.target_nt as int].scc)
                    })
                    && 0 <= r0 && r0 + rlen <= resume_ops@.len() as int
                    && (forall|i: int| 0 <= i < rlen ==> op_ok(
                        #[trigger] resume_ops@[r0 + i],
                        n_nts as int,
                        n_rules as int,
                        n_frames as int,
                        n_subwalks as int,
                        mask_count as int,
                        eof_col as int,
                        fr.max_slots as int,
                        nts@[fr.target_nt as int].scc,
                        SccKind::Cyclic,
                        fr.owner_topo_rank as int,
                        None,
                        nts@,
                        rules@,
                        rule_rhs@,
                        frames@,
                        subwalks@,
                    ))
            },
        decreases n_frames - f,
    {
        let fr = frames[f];
        if fr.chain_len == 0
            || fr.slots_saved < fr.chain_len
            || fr.max_slots < fr.slots_saved
            || (fr.target_nt as usize) >= n_nts
            || !matches!(nts[fr.target_nt as usize].scc_kind, SccKind::Cyclic)
            || nts[fr.target_nt as usize].topo_rank != fr.owner_topo_rank
            || fr.child_parent_slot >= fr.slots_saved
        {
            return Err(WalkVerifyError::BadFrame { frame: f });
        }
        let fs0 = frame_slots_start[f] as usize;
        let fslen = fr.chain_len as usize;
        let fsend = match fs0.checked_add(fslen) {
            Some(end) if end <= frame_slots.len() => end,
            _ => return Err(WalkVerifyError::BadFrame { frame: f }),
        };
        let frame_scc = nts[fr.target_nt as usize].scc;
        let mut s: usize = 0;
        while s < fslen
            invariant
                0 <= s <= fslen,
                f < n_frames == frame_slots_start@.len(),
                fs0 == frame_slots_start@[f as int] as usize,
                fslen == fr.chain_len as usize,
                fsend == fs0 + fslen,
                fsend <= frame_slots@.len(),
                n_nts == nts@.len(),
                n_rules == rules@.len(),
                (fr.target_nt as int) < n_nts as int,
                frame_scc == nts@[fr.target_nt as int].scc,
                forall|k: int| 1 <= k < n_rules as int ==> {
                    let rule = #[trigger] rules@[k];
                    (rule.lhs as int) < n_nts as int
                        && 0 <= (rule.rhs_start as int)
                        && (rule.rhs_start as int) + (rule.rhs_len as int) <= rule_rhs@.len() as int
                },
                forall|j: int| 0 <= j < s ==> {
                    let fs = #[trigger] frame_slots@[fs0 + j];
                    1 <= (fs.rule as int) && (fs.rule as int) < n_rules as int
                        && (fs.slot as int) < (fr.slots_saved as int)
                        && (fs.dot as int) < (rules@[fs.rule as int].rhs_len as int)
                        && (rule_rhs@[rules@[fs.rule as int].rhs_start as int + fs.dot as int] is Nt)
                        && (j == 0 ==> nts@[rules@[fs.rule as int].lhs as int].scc == frame_scc)
                },
            decreases fslen - s,
        {
            let fs = frame_slots[fs0 + s];
            if fs.rule == 0 || (fs.rule as usize) >= n_rules || fs.slot >= fr.slots_saved {
                return Err(WalkVerifyError::BadFrame { frame: f });
            }
            let fs_rule = rules[fs.rule as usize];
            if (fs.dot as usize) >= (fs_rule.rhs_len as usize) {
                return Err(WalkVerifyError::BadFrame { frame: f });
            }
            let rhs_idx = match (fs_rule.rhs_start as usize).checked_add(fs.dot as usize) {
                Some(idx) if idx < rule_rhs.len() => idx,
                _ => return Err(WalkVerifyError::BadFrame { frame: f }),
            };
            if !matches!(rule_rhs[rhs_idx], WalkSym::Nt(_)) {
                return Err(WalkVerifyError::BadFrame { frame: f });
            }
            if s == 0 && nts[fs_rule.lhs as usize].scc != frame_scc {
                return Err(WalkVerifyError::BadFrame { frame: f });
            }
            s += 1;
        }
        let r0 = fr.resume_ops_start as usize;
        let rlen = fr.resume_ops_len as usize;
        let rend = match r0.checked_add(rlen) {
            Some(v) if v <= resume_ops.len() => v,
            _ => return Err(WalkVerifyError::BadFrame { frame: f }),
        };
        let mut i: usize = 0;
        while i < rlen
            invariant
                0 <= i <= rlen,
                r0 == fr.resume_ops_start as usize,
                rend == r0 + rlen,
                rend <= resume_ops@.len(),
                f < n_frames == frames@.len(),
                n_nts == nts@.len(),
                n_rules == rules@.len(),
                n_subwalks == subwalks@.len(),
                (fr.target_nt as int) < n_nts as int,
                frame_scc == nts@[fr.target_nt as int].scc,
                forall|j: int| 0 <= j < i ==> op_ok(
                    #[trigger] resume_ops@[r0 + j],
                    n_nts as int,
                    n_rules as int,
                    n_frames as int,
                    n_subwalks as int,
                    mask_count as int,
                    eof_col as int,
                    fr.max_slots as int,
                    nts@[fr.target_nt as int].scc,
                    SccKind::Cyclic,
                    fr.owner_topo_rank as int,
                    None,
                    nts@,
                    rules@,
                    rule_rhs@,
                    frames@,
                    subwalks@,
                ),
            decreases rlen - i,
        {
            if !check_op(
                resume_ops[r0 + i],
                n_nts,
                n_rules,
                n_frames,
                n_subwalks,
                mask_count,
                eof_col,
                fr.max_slots as usize,
                frame_scc,
                SccKind::Cyclic,
                fr.owner_topo_rank,
                None,
                nts,
                rules,
                rule_rhs,
                frames,
                subwalks,
            ) {
                return Err(WalkVerifyError::BadOp { is_resume: true, owner: f, index: i });
            }
            i += 1;
        }
        f += 1;
    }

    Ok(())
}

} // verus!

impl WalkVerifyError {
    pub fn into_message(self) -> String {
        match self {
            WalkVerifyError::BadShape => "walk IR: invalid table shape".to_string(),
            WalkVerifyError::BadBounds => "walk IR: invalid column/count/start bounds".to_string(),
            WalkVerifyError::BadNt { nt } => format!("walk IR: invalid nonterminal {nt}"),
            WalkVerifyError::BadDispatch { nt, index } => {
                format!("walk IR: invalid dispatch entry {index} for nonterminal {nt}")
            }
            WalkVerifyError::BadRule { rule } => format!("walk IR: invalid rule {rule}"),
            WalkVerifyError::BadOp { is_resume, owner, index } => {
                let kind = if is_resume { "frame resume" } else { "rule" };
                format!("walk IR: invalid op {index} in {kind} {owner}")
            }
            WalkVerifyError::BadFrame { frame } => format!("walk IR: invalid frame {frame}"),
            WalkVerifyError::BadSubwalk { subwalk } => format!("walk IR: invalid subwalk {subwalk}"),
        }
    }
}

/// A verified, flat walk IR built from a [`ParsePlan`] and certified [`Lr`].
#[derive(Clone, Debug)]
pub struct WalkIr {
    pub cols: usize,
    pub eof_col: u32,
    pub mask_words: usize,
    pub mask_count: usize,
    pub start: u32,
    pub masks: Vec<u64>,
    pub nts: Vec<NtPlan>,
    pub dispatch: Vec<DispatchEntry>,
    pub rules: Vec<RulePlan>,
    pub rule_rhs: Vec<WalkSym>,
    pub ops: Vec<Op>,
    pub frames: Vec<FramePlan>,
    pub resume_ops: Vec<Op>,
    pub frame_slots_start: Vec<u32>,
    pub frame_slots: Vec<FrameSlot>,
    pub subwalk_metas: Vec<SubwalkMeta>,
    pub subwalks: Vec<ParseIr>,
}

/// Event emitted by [`WalkIr::interp`] when a production closes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WalkEvent {
    pub rule: RuleId,
    pub began: u32,
    pub end: u32,
    pub deep: u32,
}

/// Resource counters reported by [`WalkIr::interp`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WalkStats {
    pub max_frames: usize,
    pub max_call_depth: usize,
}

/// Failure returned by [`WalkIr::interp`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WalkError {
    /// Input refused at token index `pos`.
    Syntax(usize),
    /// Nesting limit exceeded at token offset `offset`.
    Nesting { offset: usize, limit: u32 },
    /// Input exceeded `u32::MAX` tokens or was malformed.
    TooLong,
    /// Caller passed an unverified IR.
    InvalidIr,
}

impl WalkIr {
    /// Builds a [`WalkIr`] from a [`ParsePlan`] and unstripped [`Lr`] tables
    /// sharing the same 1-based rule numbering (`lr.plan().rules() == plan.rules()`).
    pub fn build<Ex, Pn, N, Pr, Nd>(
        plan: &ParsePlan<Ex, Pn, N, Pr>,
        lr: &Lr<Ex, Pn, Pr, Nd>,
        nt_kinds: &[NtKind],
        commits: Option<&[bool]>,
    ) -> Option<Self>
    where
        Ex: Ord + Clone,
        Pn: Ord + Clone,
        Pr: Ord + Clone,
        Nd: Ord + Clone,
    {
        Self::build_without_units(plan, lr, nt_kinds, commits, |_| false)
    }

    /// Builds a [`WalkIr`] from a [`ParsePlan`] and [`Lr`] tables sharing the
    /// same 1-based rule numbering, applying `unit` stripping (matching
    /// [`Lr::without_units`]) to any synthesized [`SccKind::LrSubwalk`] tables.
    pub fn build_without_units<Ex, Pn, N, Pr, Nd>(
        plan: &ParsePlan<Ex, Pn, N, Pr>,
        lr: &Lr<Ex, Pn, Pr, Nd>,
        nt_kinds: &[NtKind],
        commits: Option<&[bool]>,
        unit: impl Fn(Option<&Pr>) -> bool,
    ) -> Option<Self>
    where
        Ex: Ord + Clone,
        Pn: Ord + Clone,
        Pr: Ord + Clone,
        Nd: Ord + Clone,
    {
        let n_nts = plan.nonterminals().len();
        let n_rules = plan.rules();
        if n_nts == 0 || n_rules == 0 || lr.plan().rules() != n_rules || nt_kinds.len() != n_nts {
            return None;
        }
        if let Some(c) = commits && c.len() != n_rules {
            return None;
        }
        let eof_col = plan.eof_col();
        let cols = eof_col as usize + 1;
        let mask_words = (cols - 1) / 64 + 1;

        let lowered = plan.lowered();
        let first = &lowered.first;
        let nullable = &lowered.nullable;
        let follow = compute_follow(n_nts, plan.start(), eof_col, &lowered.rules, first, nullable);

        // Rule groupings by LHS (excluding augmented start rule 0).
        let mut rules_of: Vec<Vec<u32>> = vec![Vec::new(); n_nts];
        let mut rule_syms: Vec<Vec<PlanSym>> = vec![Vec::new(); n_rules];
        for r in 1..n_rules {
            let lhs = plan.rule_lhs(r as u32);
            rules_of[lhs as usize].push(r as u32);
            rule_syms[r] = plan.rule_syms(r as u32);
        }

        // Tarjan SCCs over non-self edges.
        let mut edges: Vec<Vec<u32>> = vec![Vec::new(); n_nts];
        let mut self_loop = vec![false; n_nts];
        let mut tail_alone = vec![true; n_nts];
        for a in 0..n_nts {
            for &r in &rules_of[a] {
                let syms = &rule_syms[r as usize];
                let last = syms.len().saturating_sub(1);
                let mut self_count = 0usize;
                for (d, sym) in syms.iter().enumerate() {
                    let PlanSym::Nt(b) = *sym else { continue };
                    if b as usize == a {
                        self_loop[a] = true;
                        self_count += 1;
                        if d != last {
                            tail_alone[a] = false;
                        }
                    } else {
                        edges[a].push(b);
                    }
                }
                if self_count > 1 {
                    tail_alone[a] = false;
                }
            }
        }
        let (scc_of, scc_members, scc_count) = tarjan_scc(n_nts, &edges);

        // Exact LR(1) schedule per rule.
        let mut mask_pool = MaskPool::new(mask_words);
        let empty_mask = mask_pool.intern(&BTreeSet::new());
        let _ = empty_mask;
        let schedules = compute_schedules(plan, lr, nt_kinds, &rule_syms, &mut mask_pool);

        // Local predictivity: conflicts and tiers stay inside their own SCC
        // instead of propagating upward through callers, so predictive outer
        // grammars can delegate non-LL(1) / tiered SCCs to `LrSubwalk`.
        let mut local_clean = vec![true; n_nts];
        for c in plan.conflicts() {
            let nt = match *c {
                Conflict::FirstFirst { nt, .. }
                | Conflict::FirstFollow { nt, .. }
                | Conflict::LeftRecursive { nt } => nt,
            };
            local_clean[nt as usize] = false;
        }
        for a in 0..n_nts {
            if nt_kinds[a] == NtKind::Tier {
                local_clean[a] = false;
            }
        }
        for r in 1..n_rules {
            if rule_syms[r]
                .iter()
                .any(|s| matches!(*s, PlanSym::Nt(b) if nt_kinds[b as usize] == NtKind::Tier))
            {
                local_clean[plan.rule_lhs(r as u32) as usize] = false;
            }
        }

        // An SCC is predictive iff all its NTs are locally clean and all its rules
        // have a valid uniform LR(1) schedule.
        let mut scc_predictive = vec![true; scc_count];
        for s in 0..scc_count {
            for &a in &scc_members[s] {
                if !local_clean[a] {
                    scc_predictive[s] = false;
                }
                for &r in &rules_of[a] {
                    if schedules[r as usize].is_none() {
                        scc_predictive[s] = false;
                    }
                }
            }
        }

        // Topological rank over the SCC DAG: every cross-SCC edge u -> v has
        // topo_rank[v] < topo_rank[u].
        let scc_rank = topo_ranks(scc_count, &scc_of, &edges);

        // Precompute static FOLLOW masks for every NT (for TailLoop & TailJump subset checks).
        let follow_masks: Vec<u32> = (0..n_nts)
            .map(|a| mask_pool.intern(&follow[a]))
            .collect();

        // Classify each SCC.
        let mut scc_kind = vec![SccKind::LrSubwalk; scc_count];
        for s in 0..scc_count {
            if !scc_predictive[s] {
                scc_kind[s] = SccKind::LrSubwalk;
                continue;
            }
            if scc_members[s].len() == 1 {
                let a = scc_members[s][0];
                if !self_loop[a] {
                    scc_kind[s] = SccKind::Acyclic;
                } else if tail_alone[a] {
                    let can_tail_loop = matches!(nt_kinds[a], NtKind::List | NtKind::Silent)
                        && rules_of[a].iter().all(|&r| {
                            let syms = &rule_syms[r as usize];
                            let is_self_tail = syms.last() == Some(&PlanSym::Nt(a as u32));
                            if !is_self_tail {
                                return true;
                            }
                            match schedules[r as usize] {
                                Some(ReduceSchedule::Eager | ReduceSchedule::Empty) => true,
                                Some(ReduceSchedule::Lazy(m)) => {
                                    mask_pool.is_subset(follow_masks[a], m)
                                }
                                None => false,
                            }
                        });
                    scc_kind[s] = if can_tail_loop {
                        SccKind::TailLoop
                    } else if nt_kinds[a] == NtKind::Silent {
                        SccKind::Cyclic
                    } else {
                        SccKind::CollectLoop
                    };
                } else {
                    scc_kind[s] = SccKind::Cyclic;
                }
            } else {
                scc_kind[s] = SccKind::Cyclic;
            }
        }

        // Collect entry NTs and their cross-SCC external accept lookaheads
        // for every `LrSubwalk` SCC (excluding internal recursive follow tokens
        // so e.g. `"+"` inside `expr -> expr "+" term` never conflicts with Accept).
        let mut subwalk_entries: BTreeSet<u32> = BTreeSet::new();
        let mut ext_follow: Vec<BTreeSet<u32>> = vec![BTreeSet::new(); n_nts];
        if scc_kind[scc_of[plan.start() as usize]] == SccKind::LrSubwalk {
            subwalk_entries.insert(plan.start());
            ext_follow[plan.start() as usize].insert(eof_col);
        }
        for r in 1..n_rules {
            let lhs = plan.rule_lhs(r as u32);
            if scc_kind[scc_of[lhs as usize]] == SccKind::LrSubwalk {
                continue;
            }
            let syms = &rule_syms[r];
            for (d, sym) in syms.iter().enumerate() {
                if let PlanSym::Nt(b) = *sym
                    && scc_kind[scc_of[b as usize]] == SccKind::LrSubwalk
                {
                    subwalk_entries.insert(b);
                    let (rest_first, rest_null) = seq_first(&syms[d + 1..], first, nullable);
                    ext_follow[b as usize].extend(rest_first);
                    if rest_null {
                        ext_follow[b as usize].extend(follow[lhs as usize].iter().copied());
                    }
                }
            }
        }
        let mut subwalk_of: Vec<Option<u32>> = vec![None; n_nts];
        let mut subwalk_metas: Vec<SubwalkMeta> = Vec::with_capacity(subwalk_entries.len());
        let mut subwalks: Vec<ParseIr> = Vec::with_capacity(subwalk_entries.len());
        for entry_nt in subwalk_entries {
            let accept_set = &ext_follow[entry_nt as usize];
            let pir = lr.subwalk_ir_without_units(entry_nt, accept_set, &unit)?;
            let first_mask = mask_pool.intern(&first[entry_nt as usize]);
            let accept_mask = mask_pool.intern(accept_set);
            let sw_id = subwalk_metas.len() as u32;
            subwalk_metas.push(SubwalkMeta {
                entry_nt,
                first_mask,
                accept_mask,
            });
            subwalks.push(pir);
            subwalk_of[entry_nt as usize] = Some(sw_id);
        }

        // Build NtPlan & Dispatch tables.
        let mut nts: Vec<NtPlan> = Vec::with_capacity(n_nts);
        let mut dispatch: Vec<DispatchEntry> = Vec::new();
        for a in 0..n_nts {
            let mut empty_rule: Option<u32> = None;
            let mut nullable_rule: Option<u32> = None;
            let mut non_empty_count = 0usize;
            let mut only_non_empty: Option<u32> = None;
            for &r in &rules_of[a] {
                let syms = &rule_syms[r as usize];
                if syms.is_empty() {
                    empty_rule = Some(r);
                } else {
                    non_empty_count += 1;
                    only_non_empty = Some(r);
                    if seq_nullable(syms, nullable) {
                        nullable_rule = Some(r);
                    }
                }
            }
            // Dispatch contains only FIRST(rule) columns for non-empty rules;
            // empty_rule and nullable_rule are dispatched ONLY on active follow.
            let d_start = dispatch.len() as u32;
            let mut col_rule: BTreeMap<u32, u32> = BTreeMap::new();
            for &r in &rules_of[a] {
                let syms = &rule_syms[r as usize];
                if syms.is_empty() {
                    continue;
                }
                let (r_first, _) = seq_first(syms, first, nullable);
                for c in r_first {
                    col_rule.entry(c).or_insert(r);
                }
            }
            for (col, rule) in col_rule {
                dispatch.push(DispatchEntry { col, rule });
            }
            let d_len = dispatch.len() as u32 - d_start;
            let single_prod = if non_empty_count == 1 && empty_rule.is_none() && nullable_rule.is_none() {
                only_non_empty
            } else {
                None
            };
            nts.push(NtPlan {
                kind: nt_kinds[a],
                scc: scc_of[a] as u32,
                scc_kind: scc_kind[scc_of[a]],
                topo_rank: scc_rank[scc_of[a]],
                nullable: nullable[a],
                needs_follow: nullable[a] || scc_kind[scc_of[a]] == SccKind::LrSubwalk,
                single_prod,
                dispatch_start: d_start,
                dispatch_len: d_len,
                empty_rule,
                nullable_rule,
                subwalk: subwalk_of[a],
            });
        }

        // Build RulePlan metadata and flat rule_rhs table (ops filled in below).
        let mut rule_rhs: Vec<WalkSym> = Vec::new();
        let mut rule_plans: Vec<RulePlan> = Vec::with_capacity(n_rules);
        rule_plans.push(RulePlan {
            lhs: 0,
            rhs_start: 0,
            rhs_len: 0,
            schedule: ReduceSchedule::Empty,
            bumps_depth: false,
            silent: true,
            ops_start: 0,
            ops_len: 0,
            max_slots: 0,
        });
        for r in 1..n_rules {
            let lhs = plan.rule_lhs(r as u32);
            let kind = nt_kinds[lhs as usize];
            let sched = schedules[r].unwrap_or(ReduceSchedule::Empty);
            let rhs_start = u32::try_from(rule_rhs.len()).ok()?;
            for sym in &rule_syms[r] {
                rule_rhs.push(match *sym {
                    PlanSym::Term(c) => WalkSym::Term(c),
                    PlanSym::Nt(b) => WalkSym::Nt(b),
                });
            }
            rule_plans.push(RulePlan {
                lhs,
                rhs_start,
                rhs_len: u16::try_from(rule_syms[r].len()).ok()?,
                schedule: sched,
                bumps_depth: kind == NtKind::Rule,
                silent: kind == NtKind::Silent,
                ops_start: 0,
                ops_len: 0,
                max_slots: 0,
            });
        }

        // Precompute leaf & empty-only NT helpers (never fold LrSubwalk entries).
        let leaf_of = |b: u32| -> Option<(u32, u32, bool)> {
            if nts[b as usize].scc_kind == SccKind::LrSubwalk || rules_of[b as usize].len() != 1 {
                return None;
            }
            let r = rules_of[b as usize][0];
            let [PlanSym::Term(col)] = rule_syms[r as usize][..] else {
                return None;
            };
            let payload = matches!(
                lowered.terms[col as usize],
                crate::lr::Term::Payload(_)
            );
            Some((r, col, payload))
        };
        let empty_only_of = |b: u32| -> Option<u32> {
            if nts[b as usize].scc_kind == SccKind::LrSubwalk || rules_of[b as usize].len() != 1 {
                return None;
            }
            let r = rules_of[b as usize][0];
            rule_syms[r as usize].is_empty().then_some(r)
        };

        let mut builder = IrBuilder {
            plan,
            lowered,
            rule_syms: &rule_syms,
            follow_masks: &follow_masks,
            first,
            nullable,
            nts: &nts,
            rule_plans: &mut rule_plans,
            nt_kinds,
            commits,
            mask_pool: &mut mask_pool,
            ops: Vec::new(),
            frames: Vec::new(),
            resume_ops: Vec::new(),
            frame_slots_start: Vec::new(),
            frame_slots: Vec::new(),
            leaf_of: &leaf_of,
            empty_only_of: &empty_only_of,
        };

        for r in 1..n_rules as u32 {
            let lhs = builder.rule_plans[r as usize].lhs;
            let sk = builder.nts[lhs as usize].scc_kind;
            if sk == SccKind::LrSubwalk {
                continue;
            }
            let start_op = builder.ops.len() as u32;
            let mut body = Vec::new();
            let mut max_slots: u16 = 1;
            body.push(Op::Begin { slot: 0 });
            let is_cyclic = sk == SccKind::Cyclic;
            let is_tail_loop = sk == SccKind::TailLoop;
            let is_collect_loop = sk == SccKind::CollectLoop;
            if is_cyclic {
                builder.emit_machine_rule(r, 0, 0, &mut Vec::new(), &mut max_slots, &mut body);
            } else if is_tail_loop {
                builder.emit_tail_loop_rule(r, &mut body);
            } else if is_collect_loop {
                builder.emit_collect_loop_rule(r, &mut body);
            } else {
                builder.emit_acyclic_rule(r, 0, &mut body);
            }
            builder.ops.extend(body);
            builder.rule_plans[r as usize].ops_start = start_op;
            builder.rule_plans[r as usize].ops_len = builder.ops.len() as u32 - start_op;
            builder.rule_plans[r as usize].max_slots = max_slots;
        }

        let IrBuilder {
            ops,
            frames,
            resume_ops,
            frame_slots_start,
            frame_slots,
            ..
        } = builder;

        let ir = WalkIr {
            cols,
            eof_col,
            mask_words,
            mask_count: mask_pool.count(),
            start: plan.start(),
            masks: mask_pool.data,
            nts,
            dispatch,
            rules: rule_plans,
            rule_rhs,
            ops,
            frames,
            resume_ops,
            frame_slots_start,
            frame_slots,
            subwalk_metas,
            subwalks,
        };
        // Semantic sanity check: every dispatch entry (col, rule) must be
        // justified by FIRST(rule) or nullable(rule) + FOLLOW(lhs).
        for (a, nt) in ir.nts.iter().enumerate() {
            if nt.scc_kind == SccKind::LrSubwalk {
                continue;
            }
            let d0 = nt.dispatch_start as usize;
            let dlen = nt.dispatch_len as usize;
            for entry in &ir.dispatch[d0..d0 + dlen] {
                let col = entry.col as usize;
                let r = entry.rule as usize;
                let mut justified = false;
                let mut all_nullable = true;
                for sym in &rule_syms[r] {
                    match *sym {
                        PlanSym::Term(t) => {
                            if t as usize == col {
                                justified = true;
                            }
                            all_nullable = false;
                            break;
                        }
                        PlanSym::Nt(b) => {
                            if first[b as usize].contains(&entry.col) {
                                justified = true;
                            }
                            if !nullable[b as usize] {
                                all_nullable = false;
                                break;
                            }
                        }
                    }
                }
                if !justified && all_nullable {
                    let f_mask = follow_masks[a];
                    justified = mask_has(&ir.masks, ir.mask_words, f_mask as usize, col);
                }
                if !justified {
                    return None;
                }
            }
        }
        if ir.verify().is_err() {
            return None;
        }
        Some(ir)
    }

    /// Returns the saved chain metadata for `frame_id`, ordered outermost to
    /// innermost (`0..frames[frame_id].chain_len`).
    pub fn frame_slots(&self, frame_id: u32) -> &[FrameSlot] {
        let start = self.frame_slots_start[frame_id as usize] as usize;
        let len = self.frames[frame_id as usize].chain_len as usize;
        &self.frame_slots[start..start + len]
    }

    /// Runs the Verus-verified validator over this IR's tables and every
    /// embedded [`ParseIr`] subwalk.
    pub fn verify(&self) -> Result<(), String> {
        verify_walk_ir(
            self.cols,
            self.eof_col as usize,
            self.mask_words,
            self.mask_count,
            self.start as usize,
            &self.masks,
            &self.nts,
            &self.dispatch,
            &self.rules,
            &self.rule_rhs,
            &self.ops,
            &self.frames,
            &self.resume_ops,
            &self.frame_slots_start,
            &self.frame_slots,
            &self.subwalk_metas,
        )
        .map_err(WalkVerifyError::into_message)?;
        if self.subwalks.len() != self.subwalk_metas.len() {
            return Err("walk IR: subwalk count mismatch".to_string());
        }
        for (idx, pir) in self.subwalks.iter().enumerate() {
            pir.verify().map_err(|e| format!("walk IR: subwalk {idx} invalid: {e}"))?;
            if pir.eof() != self.eof_col as usize {
                return Err(format!("walk IR: subwalk {idx} eof mismatch"));
            }
            if pir.nonterminals() != self.nts.len() {
                return Err(format!("walk IR: subwalk {idx} nonterminal count mismatch"));
            }
            if pir.rules() != self.rules.len() {
                return Err(format!("walk IR: subwalk {idx} rule count mismatch"));
            }
            for s in 0..pir.states() {
                for c in 0..=pir.eof() {
                    match pir.cell(s, crate::lr::Col(c as u32)) {
                        crate::ir_walk::Cell::Reduce { rule, len, .. } => {
                            let r = rule.0 as usize;
                            if r == 0 || r >= self.rules.len() || len != self.rules[r].rhs_len as usize {
                                return Err(format!("walk IR: subwalk {idx} state {s} col {c} reduce len mismatch"));
                            }
                        }
                        crate::ir_walk::Cell::Shift(landing) => {
                            for &lr_r in landing.rules {
                                let r = lr_r as usize;
                                if r == 0 || r >= self.rules.len() || self.rules[r].rhs_len != 1 {
                                    return Err(format!("walk IR: subwalk {idx} state {s} col {c} shift landing rule len mismatch"));
                                }
                            }
                        }
                        crate::ir_walk::Cell::Accept | crate::ir_walk::Cell::Refuse => {}
                    }
                }
                for nt in 0..pir.nonterminals() {
                    if let Some(landing) = pir.goto(s, crate::lr::Nt(nt as u32)) {
                        for &lr_r in landing.rules {
                            let r = lr_r as usize;
                            if r == 0 || r >= self.rules.len() || self.rules[r].rhs_len != 1 {
                                return Err(format!("walk IR: subwalk {idx} state {s} nt {nt} goto landing rule len mismatch"));
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Reference interpreter executing this `WalkIr` over token `kinds`
    /// mapped through `col_of`.
    ///
    /// Returns [`WalkStats`] recording peak continuation-frame count and peak
    /// acyclic call depth so tests can assert O(1) sibling stack and bounded
    /// call depth directly.
    pub fn interp(
        &self,
        kinds: &[u32],
        col_of: &[u32],
        nesting: Option<u32>,
        out: &mut Vec<WalkEvent>,
    ) -> Result<WalkStats, WalkError> {
        self.verify().map_err(|_| WalkError::InvalidIr)?;
        if kinds.len() > u32::MAX as usize {
            return Err(WalkError::TooLong);
        }
        let mut st = InterpState {
            ir: self,
            kinds,
            col_of,
            pos: 0,
            la: 0,
            nesting,
            out,
            conts: Vec::new(),
            slot_buf: Vec::new(),
            follow_buf: Vec::new(),
            cur_tail_deep: 0,
            eof_mask_id: self.intern_eof_mask(),
            call_depth: 0,
            stats: WalkStats::default(),
        };
        st.la = st.next_la();

        // Build exact start follow set = { eof_col }.
        let eof_follow = if let Some(m) = st.eof_mask_id {
            ActiveFollow::Static(m)
        } else {
            let off = st.push_eof_dyn();
            ActiveFollow::Dyn(off)
        };

        let start = self.start;
        match self.nts[start as usize].scc_kind {
            SccKind::LrSubwalk => {
                let sw = self.nts[start as usize].subwalk.ok_or(WalkError::InvalidIr)?;
                let _ = st.run_lr_subwalk(sw, eof_follow)?;
            }
            SccKind::Cyclic => {
                let _ = st.run_machine(start, eof_follow)?;
            }
            SccKind::TailLoop => {
                let _ = st.run_tail_loop(start, eof_follow)?;
            }
            SccKind::CollectLoop => {
                let _ = st.run_collect_loop(start, eof_follow)?;
            }
            SccKind::Acyclic => {
                let _ = st.run_acyclic(start, eof_follow)?;
            }
        }
        if st.la != self.eof_col {
            return Err(WalkError::Syntax(st.pos));
        }
        Ok(st.stats)
    }

    fn intern_eof_mask(&self) -> Option<u32> {
        let eof_word = (self.eof_col as usize) / 64;
        let eof_bit = 1u64 << ((self.eof_col as usize) % 64);
        for m in 0..self.mask_count {
            let base = m * self.mask_words;
            let mut ok = true;
            for w in 0..self.mask_words {
                let want = if w == eof_word { eof_bit } else { 0 };
                if self.masks[base + w] != want {
                    ok = false;
                    break;
                }
            }
            if ok {
                return Some(m as u32);
            }
        }
        None
    }
}

// ---------------------------------------------------------------------------
// IR construction helpers
// ---------------------------------------------------------------------------

struct MaskPool {
    words: usize,
    data: Vec<u64>,
    index: BTreeMap<Vec<u64>, u32>,
}

impl MaskPool {
    fn new(words: usize) -> Self {
        MaskPool {
            words,
            data: Vec::new(),
            index: BTreeMap::new(),
        }
    }

    fn count(&self) -> usize {
        self.index.len()
    }

    fn intern(&mut self, cols: &BTreeSet<u32>) -> u32 {
        let mut bits = vec![0u64; self.words];
        for &c in cols {
            bits[(c as usize) / 64] |= 1u64 << ((c as usize) % 64);
        }
        if let Some(&id) = self.index.get(&bits) {
            return id;
        }
        let id = self.index.len() as u32;
        self.data.extend_from_slice(&bits);
        self.index.insert(bits, id);
        id
    }

    fn is_subset(&self, sub_id: u32, sup_id: u32) -> bool {
        let s0 = sub_id as usize * self.words;
        let p0 = sup_id as usize * self.words;
        for w in 0..self.words {
            if (self.data[s0 + w] & !self.data[p0 + w]) != 0 {
                return false;
            }
        }
        true
    }
}

struct IrBuilder<'a, Ex, Pn, N, Pr> {
    plan: &'a ParsePlan<Ex, Pn, N, Pr>,
    lowered: &'a crate::lr::Lowered<Ex, Pn, Pr>,
    rule_syms: &'a [Vec<PlanSym>],
    follow_masks: &'a [u32],
    first: &'a [BTreeSet<u32>],
    nullable: &'a [bool],
    nts: &'a [NtPlan],
    rule_plans: &'a mut [RulePlan],
    nt_kinds: &'a [NtKind],
    commits: Option<&'a [bool]>,
    mask_pool: &'a mut MaskPool,
    ops: Vec<Op>,
    frames: Vec<FramePlan>,
    resume_ops: Vec<Op>,
    frame_slots_start: Vec<u32>,
    frame_slots: Vec<FrameSlot>,
    leaf_of: &'a dyn Fn(u32) -> Option<(u32, u32, bool)>,
    empty_only_of: &'a dyn Fn(u32) -> Option<u32>,
}

impl<Ex, Pn, N, Pr> IrBuilder<'_, Ex, Pn, N, Pr>
where
    Ex: Ord + Clone,
    Pn: Ord + Clone,
{
    fn follow_after(&mut self, r: u32, d: usize) -> FollowRef {
        let rest = &self.rule_syms[r as usize][d + 1..];
        let (cols, rest_null) = seq_first(rest, self.first, self.nullable);
        let mask_id = self.mask_pool.intern(&cols);
        if rest_null {
            FollowRef::Union(mask_id)
        } else {
            FollowRef::Static(mask_id)
        }
    }

    fn follow_after_chain(
        &mut self,
        r: u32,
        d: usize,
        chain: &[(u32, usize, u16)],
    ) -> FollowRef {
        let mut cols = BTreeSet::new();
        let (c0, mut rest_null) = seq_first(&self.rule_syms[r as usize][d + 1..], self.first, self.nullable);
        cols.extend(c0);
        if rest_null {
            for &(cr, cd, _) in chain.iter().rev() {
                let (ci, null_i) = seq_first(&self.rule_syms[cr as usize][cd + 1..], self.first, self.nullable);
                cols.extend(ci);
                if !null_i {
                    rest_null = false;
                    break;
                }
            }
        }
        let mask_id = self.mask_pool.intern(&cols);
        if rest_null {
            FollowRef::Union(mask_id)
        } else {
            FollowRef::Static(mask_id)
        }
    }

    fn is_commit(&self, r: u32) -> bool {
        match self.commits {
            Some(c) => c[r as usize],
            None => self.nt_kinds[self.plan.rule_lhs(r) as usize] == NtKind::Action,
        }
    }

    fn emit_close(
        &self,
        r: u32,
        slot: u16,
        parent_slot: Option<u16>,
        out: &mut Vec<Op>,
    ) {
        if let ReduceSchedule::Lazy(mask_id) = self.rule_plans[r as usize].schedule {
            out.push(Op::Need { mask_id });
        }
        out.push(Op::Close {
            rule: r,
            slot,
            parent_slot,
            commit: self.is_commit(r),
        });
    }

    fn emit_acyclic_rule(&mut self, r: u32, slot: u16, out: &mut Vec<Op>) {
        let syms = self.rule_syms[r as usize].clone();
        for (d, sym) in syms.iter().enumerate() {
            match *sym {
                PlanSym::Term(col) => {
                    let payload = matches!(
                        self.lowered.terms[col as usize],
                        crate::lr::Term::Payload(_)
                    );
                    out.push(Op::Shift { col, payload });
                }
                PlanSym::Nt(b) => {
                    if let Some((leaf_r, col, payload)) = (self.leaf_of)(b) {
                        out.push(Op::LeafChild { col, payload, rule: leaf_r, parent_slot: slot });
                        continue;
                    }
                    let follow = self.follow_after(r, d);
                    if let Some(empty_r) = (self.empty_only_of)(b) {
                        out.push(Op::EmptyChild { rule: empty_r, follow, parent_slot: slot });
                        continue;
                    }
                    match self.nts[b as usize].scc_kind {
                        SccKind::Cyclic => out.push(Op::CallMachine { nt: b, follow, parent_slot: slot }),
                        SccKind::Acyclic | SccKind::TailLoop | SccKind::CollectLoop => {
                            out.push(Op::CallAcyclic { nt: b, follow, parent_slot: slot });
                        }
                        SccKind::LrSubwalk => {
                            let sw = self.nts[b as usize].subwalk.expect("LrSubwalk entry has subwalk");
                            out.push(Op::CallLrSubwalk { subwalk: sw, follow, parent_slot: slot });
                        }
                    }
                }
            }
        }
        self.emit_close(r, slot, None, out);
    }

    fn emit_tail_loop_rule(&mut self, r: u32, out: &mut Vec<Op>) {
        let lhs = self.rule_plans[r as usize].lhs;
        let syms = self.rule_syms[r as usize].clone();
        let len = syms.len();
        let is_self_tail = len > 0 && syms[len - 1] == PlanSym::Nt(lhs);
        let limit = if is_self_tail { len - 1 } else { len };
        for (d, sym) in syms[..limit].iter().enumerate() {
            match *sym {
                PlanSym::Term(col) => {
                    let payload = matches!(
                        self.lowered.terms[col as usize],
                        crate::lr::Term::Payload(_)
                    );
                    out.push(Op::Shift { col, payload });
                }
                PlanSym::Nt(b) => {
                    if let Some((leaf_r, col, payload)) = (self.leaf_of)(b) {
                        out.push(Op::LeafChild { col, payload, rule: leaf_r, parent_slot: 0 });
                        continue;
                    }
                    let follow = self.follow_after(r, d);
                    if let Some(empty_r) = (self.empty_only_of)(b) {
                        out.push(Op::EmptyChild { rule: empty_r, follow, parent_slot: 0 });
                        continue;
                    }
                    match self.nts[b as usize].scc_kind {
                        SccKind::Cyclic => out.push(Op::CallMachine { nt: b, follow, parent_slot: 0 }),
                        SccKind::Acyclic | SccKind::TailLoop | SccKind::CollectLoop => {
                            out.push(Op::CallAcyclic { nt: b, follow, parent_slot: 0 });
                        }
                        SccKind::LrSubwalk => {
                            let sw = self.nts[b as usize].subwalk.expect("LrSubwalk entry has subwalk");
                            out.push(Op::CallLrSubwalk { subwalk: sw, follow, parent_slot: 0 });
                        }
                    }
                }
            }
        }
        if is_self_tail {
            // Tail-loop closes the iteration's non-terminal prefix and loops
            // directly to `lhs` with zero continuation frame.
            out.push(Op::Close {
                rule: r,
                slot: 0,
                parent_slot: None,
                commit: self.is_commit(r),
            });
            let follow = self.follow_after(r, len - 1);
            out.push(Op::TailJump { nt: lhs, follow });
        } else {
            self.emit_close(r, 0, None, out);
        }
    }

    fn emit_collect_loop_rule(&mut self, r: u32, out: &mut Vec<Op>) {
        // In CollectLoop, the interpreter reads the prefix (all symbols before
        // the trailing self-recursion), records (rule, began, child_deep),
        // loops on the trailing self, and emits Close right-to-left afterward.
        let lhs = self.rule_plans[r as usize].lhs;
        let syms = self.rule_syms[r as usize].clone();
        let len = syms.len();
        let is_self_tail = len > 0 && syms[len - 1] == PlanSym::Nt(lhs);
        let limit = if is_self_tail { len - 1 } else { len };
        for (d, sym) in syms[..limit].iter().enumerate() {
            match *sym {
                PlanSym::Term(col) => {
                    let payload = matches!(
                        self.lowered.terms[col as usize],
                        crate::lr::Term::Payload(_)
                    );
                    out.push(Op::Shift { col, payload });
                }
                PlanSym::Nt(b) => {
                    if let Some((leaf_r, col, payload)) = (self.leaf_of)(b) {
                        out.push(Op::LeafChild { col, payload, rule: leaf_r, parent_slot: 0 });
                        continue;
                    }
                    let follow = self.follow_after(r, d);
                    if let Some(empty_r) = (self.empty_only_of)(b) {
                        out.push(Op::EmptyChild { rule: empty_r, follow, parent_slot: 0 });
                        continue;
                    }
                    match self.nts[b as usize].scc_kind {
                        SccKind::Cyclic => out.push(Op::CallMachine { nt: b, follow, parent_slot: 0 }),
                        SccKind::Acyclic | SccKind::TailLoop | SccKind::CollectLoop => {
                            out.push(Op::CallAcyclic { nt: b, follow, parent_slot: 0 });
                        }
                        SccKind::LrSubwalk => {
                            let sw = self.nts[b as usize].subwalk.expect("LrSubwalk entry has subwalk");
                            out.push(Op::CallLrSubwalk { subwalk: sw, follow, parent_slot: 0 });
                        }
                    }
                }
            }
        }
        if is_self_tail {
            let follow = self.follow_after(r, len - 1);
            out.push(Op::TailJump { nt: lhs, follow });
        } else {
            self.emit_close(r, 0, None, out);
        }
    }

    /// Emits a rule inside a `Cyclic` SCC, performing:
    /// - O(1) `TailJump` when `chain` is empty and a `Silent`/`List` rule ends
    ///   in a same-SCC `Silent`/`List` child with compatible schedule;
    /// - Linear single-entry chain fusion when `nts[b].single_prod == Some(cr)`
    ///   and `b` is not already held in `chain`;
    /// - Otherwise, allocates a `FramePlan` saving `chain ++ [(r, d, slot)]`
    ///   and emits its `resume_ops`.
    fn emit_machine_rule(
        &mut self,
        r: u32,
        from: usize,
        slot: u16,
        chain: &mut Vec<(u32, usize, u16)>,
        max_slots: &mut u16,
        out: &mut Vec<Op>,
    ) {
        let lhs = self.rule_plans[r as usize].lhs;
        let my_scc = self.nts[lhs as usize].scc;
        let syms = self.rule_syms[r as usize].clone();
        let len = syms.len();
        for d in from..len {
            match syms[d] {
                PlanSym::Term(col) => {
                    let payload = matches!(
                        self.lowered.terms[col as usize],
                        crate::lr::Term::Payload(_)
                    );
                    out.push(Op::Shift { col, payload });
                }
                PlanSym::Nt(b) => {
                    if let Some((leaf_r, col, payload)) = (self.leaf_of)(b) {
                        out.push(Op::LeafChild { col, payload, rule: leaf_r, parent_slot: slot });
                        continue;
                    }
                    let follow = self.follow_after_chain(r, d, chain);
                    if let Some(empty_r) = (self.empty_only_of)(b) {
                        out.push(Op::EmptyChild { rule: empty_r, follow, parent_slot: slot });
                        continue;
                    }
                    let b_scc = self.nts[b as usize].scc;
                    if b_scc != my_scc {
                        match self.nts[b as usize].scc_kind {
                            SccKind::Cyclic => out.push(Op::CallMachine { nt: b, follow, parent_slot: slot }),
                            SccKind::Acyclic | SccKind::TailLoop | SccKind::CollectLoop => {
                                out.push(Op::CallAcyclic { nt: b, follow, parent_slot: slot });
                            }
                            SccKind::LrSubwalk => {
                                let sw = self.nts[b as usize].subwalk.expect("LrSubwalk entry has subwalk");
                                out.push(Op::CallLrSubwalk { subwalk: sw, follow, parent_slot: slot });
                            }
                        }
                        continue;
                    }

                    // Case 1: O(1) TailJump for Silent / List rules in tail position.
                    let is_tail = d + 1 == len;
                    let lhs_kind = self.nt_kinds[lhs as usize];
                    let b_kind = self.nt_kinds[b as usize];
                    let can_tail_schedule = match self.rule_plans[r as usize].schedule {
                        ReduceSchedule::Eager | ReduceSchedule::Empty => true,
                        ReduceSchedule::Lazy(mask_r) => {
                            let f_mask = self.follow_masks[lhs as usize];
                            self.mask_pool.is_subset(f_mask, mask_r)
                        }
                    };
                    if is_tail
                        && chain.is_empty()
                        && lhs_kind == NtKind::Silent
                        && b_kind == NtKind::Silent
                        && can_tail_schedule
                    {
                        out.push(Op::TailJump { nt: b, follow });
                        return;
                    }

                    // Case 2: Linear single-entry chain fusion (branching factor == 1).
                    // Active chain always occupies contiguous slots `0..chain.len()`,
                    // and the current rule occupies slot `chain.len()`.
                    let already_held = lhs == b
                        || chain.iter().any(|&(cr, _, _)| self.rule_plans[cr as usize].lhs == b);
                    if !already_held && let Some(child_r) = self.nts[b as usize].single_prod {
                        let child_slot = slot + 1;
                        *max_slots = (*max_slots).max(child_slot + 1);
                        out.push(Op::Begin { slot: child_slot });
                        chain.push((r, d, slot));
                        self.emit_machine_rule(child_r, 0, child_slot, chain, max_slots, out);
                        return;
                    }

                    // Case 3: Push continuation frame for the active chain + current rule.
                    let chain_len = (chain.len() + 1) as u16;
                    debug_assert_eq!(slot as usize, chain.len());
                    let frame_id = self.frames.len() as u32;
                    let owner_topo_rank = self.nts[lhs as usize].topo_rank;
                    let r_start = self.resume_ops.len() as u32;
                    // Place placeholder FramePlan so nested frames get distinct IDs.
                    let fs_start = self.frame_slots.len() as u32;
                    for &(cr, cd, cslot) in chain.iter() {
                        self.frame_slots.push(FrameSlot {
                            rule: cr,
                            dot: cd as u16,
                            slot: cslot,
                        });
                    }
                    self.frame_slots.push(FrameSlot {
                        rule: r,
                        dot: d as u16,
                        slot,
                    });
                    self.frame_slots_start.push(fs_start);
                    self.frames.push(FramePlan {
                        chain_len,
                        slots_saved: chain_len,
                        max_slots: chain_len,
                        owner_topo_rank,
                        target_nt: b,
                        child_parent_slot: slot,
                        resume_ops_start: r_start,
                        resume_ops_len: 0,
                    });
                    // Emit resume ops starting from the innermost saved rule (r, d + 1).
                    let mut r_body = Vec::new();
                    let mut r_max_slots = chain_len;
                    let mut rest_chain = chain.clone();
                    self.emit_machine_rule(r, d + 1, slot, &mut rest_chain, &mut r_max_slots, &mut r_body);
                    // Append resume_ops strictly after recursive calls finish so
                    // this frame's slice is contiguous.
                    let actual_start = self.resume_ops.len() as u32;
                    self.resume_ops.extend(r_body);
                    let actual_len = self.resume_ops.len() as u32 - actual_start;
                    self.frames[frame_id as usize].resume_ops_start = actual_start;
                    self.frames[frame_id as usize].resume_ops_len = actual_len;
                    self.frames[frame_id as usize].max_slots = r_max_slots;

                    out.push(Op::PushFrame { frame_id, target_nt: b, follow });
                    return;
                }
            }
        }
        // Finished all symbols of `r`: close it, then unwind enclosing chain.
        let parent_slot = chain.last().map(|&(_, _, ps)| ps);
        self.emit_close(r, slot, parent_slot, out);
        if let Some((pr, pd, pslot)) = chain.pop() {
            self.emit_machine_rule(pr, pd + 1, pslot, chain, max_slots, out);
        }
    }
}

// ---------------------------------------------------------------------------
// Grammar analysis helpers
// ---------------------------------------------------------------------------

fn seq_first(syms: &[PlanSym], first: &[BTreeSet<u32>], nullable: &[bool]) -> (BTreeSet<u32>, bool) {
    let mut out = BTreeSet::new();
    for sym in syms {
        match *sym {
            PlanSym::Term(c) => {
                out.insert(c);
                return (out, false);
            }
            PlanSym::Nt(b) => {
                out.extend(first[b as usize].iter().copied());
                if !nullable[b as usize] {
                    return (out, false);
                }
            }
        }
    }
    (out, true)
}

fn seq_nullable(syms: &[PlanSym], nullable: &[bool]) -> bool {
    syms.iter().all(|sym| match *sym {
        PlanSym::Term(_) => false,
        PlanSym::Nt(b) => nullable[b as usize],
    })
}

fn compute_follow<Pr>(
    n_nts: usize,
    start: u32,
    eof_col: u32,
    rules: &[crate::lr::LrRule<Pr>],
    first: &[BTreeSet<u32>],
    nullable: &[bool],
) -> Vec<BTreeSet<u32>> {
    let mut follow: Vec<BTreeSet<u32>> = vec![BTreeSet::new(); n_nts];
    follow[start as usize].insert(eof_col);
    loop {
        let mut changed = false;
        for rule in &rules[1..] {
            for (i, sym) in rule.syms.iter().enumerate() {
                let LrSym::Nt(b) = *sym else { continue };
                let mut rest = BTreeSet::new();
                let mut rest_null = true;
                for s in &rule.syms[i + 1..] {
                    match *s {
                        LrSym::Term(c) => {
                            rest.insert(c);
                            rest_null = false;
                            break;
                        }
                        LrSym::Nt(x) => {
                            rest.extend(first[x as usize].iter().copied());
                            if !nullable[x as usize] {
                                rest_null = false;
                                break;
                            }
                        }
                    }
                }
                if rest_null {
                    rest.extend(follow[rule.lhs as usize].iter().copied());
                }
                let into = &mut follow[b as usize];
                let before = into.len();
                into.extend(rest);
                changed |= into.len() != before;
            }
        }
        if !changed {
            return follow;
        }
    }
}

fn tarjan_scc(n: usize, edges: &[Vec<u32>]) -> (Vec<usize>, Vec<Vec<usize>>, usize) {
    let none = usize::MAX;
    let mut index = vec![none; n];
    let mut low = vec![0usize; n];
    let mut on = vec![false; n];
    let mut stack: Vec<usize> = Vec::new();
    let mut scc_of = vec![0usize; n];
    let mut members: Vec<Vec<usize>> = Vec::new();
    let mut next = 0usize;

    for s in 0..n {
        if index[s] != none {
            continue;
        }
        let mut work: Vec<(usize, usize)> = vec![(s, 0)];
        while let Some(&mut (v, ref mut at)) = work.last_mut() {
            if *at == 0 {
                index[v] = next;
                low[v] = next;
                next += 1;
                stack.push(v);
                on[v] = true;
            }
            if *at < edges[v].len() {
                let w = edges[v][*at] as usize;
                *at += 1;
                if index[w] == none {
                    work.push((w, 0));
                } else if on[w] {
                    low[v] = low[v].min(index[w]);
                }
                continue;
            }
            work.pop();
            if let Some(&(p, _)) = work.last() {
                low[p] = low[p].min(low[v]);
            }
            if low[v] == index[v] {
                let sid = members.len();
                let mut comp = Vec::new();
                while let Some(w) = stack.pop() {
                    on[w] = false;
                    scc_of[w] = sid;
                    comp.push(w);
                    if w == v {
                        break;
                    }
                }
                members.push(comp);
            }
        }
    }
    let count = members.len();
    (scc_of, members, count)
}

fn topo_ranks(scc_count: usize, scc_of: &[usize], edges: &[Vec<u32>]) -> Vec<u32> {
    // Longest path length to any sink in the SCC DAG: every edge u -> v with
    // scc(u) != scc(v) guarantees rank[scc(v)] < rank[scc(u)].
    let mut rank = vec![0u32; scc_count];
    loop {
        let mut changed = false;
        for (a, adj) in edges.iter().enumerate() {
            let su = scc_of[a];
            for &b in adj {
                let sv = scc_of[b as usize];
                if su != sv && rank[su] <= rank[sv] {
                    rank[su] = rank[sv] + 1;
                    changed = true;
                }
            }
        }
        if !changed {
            return rank;
        }
    }
}

fn compute_schedules<Ex, Pn, N, Pr, Nd>(
    plan: &ParsePlan<Ex, Pn, N, Pr>,
    lr: &Lr<Ex, Pn, Pr, Nd>,
    nt_kinds: &[NtKind],
    rule_syms: &[Vec<PlanSym>],
    mask_pool: &mut MaskPool,
) -> Vec<Option<ReduceSchedule>>
where
    Ex: Ord + Clone,
    Pn: Ord + Clone,
    Pr: Ord + Clone,
    Nd: Ord + Clone,
{
    let tables = lr.plan();
    let (states, cols) = (tables.states(), tables.cols());
    let mut alone: Vec<Option<u32>> = vec![None; states];
    for s in 0..states {
        let mut first_r: Option<u32> = None;
        let mut same = true;
        for c in 0..cols {
            match tables.action(s, Col(c as u32)) {
                Action::Error => {}
                Action::Reduce(r) => match first_r {
                    None => first_r = Some(r),
                    Some(f) if f == r => {}
                    Some(_) => same = false,
                },
                Action::Shift(_) | Action::Accept => same = false,
            }
        }
        if let Some(r) = first_r
            && same
            && tables.rule_len(RuleId(r as u16)) == 1
        {
            alone[s] = Some(r);
        }
    }

    let n_rules = plan.rules();
    let mut seen: Vec<Vec<(bool, BTreeSet<u32>)>> = vec![Vec::new(); n_rules];
    for s in 0..states {
        let mut made: Vec<(u32, BTreeSet<u32>)> = Vec::new();
        for c in 0..cols {
            if let Action::Reduce(r) = tables.action(s, Col(c as u32)) {
                match made.iter_mut().find(|(rule, _)| *rule == r) {
                    Some((_, cs)) => {
                        cs.insert(c as u32);
                    }
                    None => {
                        let mut cs = BTreeSet::new();
                        cs.insert(c as u32);
                        made.push((r, cs));
                    }
                }
            }
        }
        for (r, cs) in made {
            if (r as usize) < n_rules {
                seen[r as usize].push((alone[s] == Some(r), cs));
            }
        }
    }

    let mut out = vec![None; n_rules];
    out[0] = Some(ReduceSchedule::Empty);
    for r in 1..n_rules {
        let made = &seen[r];
        if rule_syms[r].is_empty() {
            let lhs = plan.rule_lhs(r as u32);
            if nt_kinds[lhs as usize] == NtKind::Action {
                let selected: BTreeSet<u32> = (0..=plan.eof_col())
                    .filter(|&c| plan.predicted(Nt(lhs), Col(c)) == Some(RuleId(r as u16)))
                    .collect();
                if made.iter().all(|(_, cs)| *cs == selected) {
                    out[r] = Some(ReduceSchedule::Empty);
                }
            } else {
                // Non-action empty reductions are guarded dynamically by the
                // caller's exact follow set (`FollowRef`).
                out[r] = Some(ReduceSchedule::Empty);
            }
        } else {
            out[r] = match made.as_slice() {
                [] => {
                    let empty = BTreeSet::new();
                    Some(ReduceSchedule::Lazy(mask_pool.intern(&empty)))
                }
                _ if made.iter().all(|&(is_alone, _)| is_alone) => Some(ReduceSchedule::Eager),
                _ if made.iter().all(|&(is_alone, _)| !is_alone) => {
                    let cs = &made[0].1;
                    if made.iter().any(|(_, other)| other != cs) {
                        None
                    } else {
                        Some(ReduceSchedule::Lazy(mask_pool.intern(cs)))
                    }
                }
                _ => None,
            };
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Reference interpreter
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
enum ActiveFollow {
    Static(u32),
    /// Word offset inside `InterpState::follow_buf`.
    Dyn(usize),
}

struct ContFrame {
    frame_id: u32,
    slot_base: usize,
    caller_follow: ActiveFollow,
    follow_base: usize,
    saved_tail_deep: u32,
}

enum MachineResult {
    Returned(u32),
    TailJump { nt: u32, follow: ActiveFollow, carry_deep: u32 },
    PushChild { rule: u32, follow: ActiveFollow },
}

enum MachineTodo {
    Enter { rule: u32, follow: ActiveFollow },
    Resume { deep: u32 },
}

struct InterpState<'a> {
    ir: &'a WalkIr,
    kinds: &'a [u32],
    col_of: &'a [u32],
    pos: usize,
    la: u32,
    nesting: Option<u32>,
    out: &'a mut Vec<WalkEvent>,
    conts: Vec<ContFrame>,
    slot_buf: Vec<(u32, u32)>,
    follow_buf: Vec<u64>,
    cur_tail_deep: u32,
    eof_mask_id: Option<u32>,
    call_depth: usize,
    stats: WalkStats,
}

impl InterpState<'_> {
    fn next_la(&self) -> u32 {
        match self.kinds.get(self.pos) {
            Some(&k) => self.col_of.get(k as usize).copied().unwrap_or(self.ir.eof_col.saturating_add(1)),
            None => self.ir.eof_col,
        }
    }

    fn push_eof_dyn(&mut self) -> usize {
        let off = self.follow_buf.len();
        self.follow_buf.resize(off + self.ir.mask_words, 0);
        let eof = self.ir.eof_col as usize;
        self.follow_buf[off + eof / 64] |= 1u64 << (eof % 64);
        off
    }

    fn follow_has(&self, f: ActiveFollow, col: u32) -> bool {
        if col > self.ir.eof_col {
            return false;
        }
        match f {
            ActiveFollow::Static(m) => mask_has(&self.ir.masks, self.ir.mask_words, m as usize, col as usize),
            ActiveFollow::Dyn(off) => {
                let w = off + (col as usize) / 64;
                ((self.follow_buf[w] >> ((col % 64) as u64)) & 1u64) != 0
            }
        }
    }

    fn eval_follow(&mut self, f: FollowRef, caller: ActiveFollow) -> ActiveFollow {
        match f {
            FollowRef::Static(m) => ActiveFollow::Static(m),
            FollowRef::Union(m) => {
                // Fast path: if static mask `m` is all zeros, reuse caller directly.
                let base = m as usize * self.ir.mask_words;
                let any = (0..self.ir.mask_words).any(|w| self.ir.masks[base + w] != 0);
                if !any {
                    return caller;
                }
                let off = self.follow_buf.len();
                self.follow_buf.reserve(self.ir.mask_words);
                match caller {
                    ActiveFollow::Static(cm) => {
                        let cbase = cm as usize * self.ir.mask_words;
                        for w in 0..self.ir.mask_words {
                            self.follow_buf.push(self.ir.masks[base + w] | self.ir.masks[cbase + w]);
                        }
                    }
                    ActiveFollow::Dyn(coff) => {
                        for w in 0..self.ir.mask_words {
                            let v = self.ir.masks[base + w] | self.follow_buf[coff + w];
                            self.follow_buf.push(v);
                        }
                    }
                }
                ActiveFollow::Dyn(off)
            }
        }
    }

    /// Evaluates `f` over `caller`, reusing `dst_dyn` in-place when overwriting
    /// a tail-loop/tail-jump caller's dynamic follow mask (keeping O(1) memory).
    fn eval_follow_overwrite(&mut self, f: FollowRef, caller: ActiveFollow, follow_base: usize) -> ActiveFollow {
        match f {
            FollowRef::Static(m) => ActiveFollow::Static(m),
            FollowRef::Union(m) => {
                let base = m as usize * self.ir.mask_words;
                let any = (0..self.ir.mask_words).any(|w| self.ir.masks[base + w] != 0);
                if !any {
                    return caller;
                }
                match caller {
                    ActiveFollow::Dyn(coff) if coff >= follow_base => {
                        for w in 0..self.ir.mask_words {
                            self.follow_buf[coff + w] |= self.ir.masks[base + w];
                        }
                        ActiveFollow::Dyn(coff)
                    }
                    ActiveFollow::Dyn(coff) => {
                        let off = self.follow_buf.len();
                        for w in 0..self.ir.mask_words {
                            let v = self.ir.masks[base + w] | self.follow_buf[coff + w];
                            self.follow_buf.push(v);
                        }
                        ActiveFollow::Dyn(off)
                    }
                    ActiveFollow::Static(cm) => {
                        let off = self.follow_buf.len();
                        let cbase = cm as usize * self.ir.mask_words;
                        for w in 0..self.ir.mask_words {
                            self.follow_buf.push(self.ir.masks[base + w] | self.ir.masks[cbase + w]);
                        }
                        ActiveFollow::Dyn(off)
                    }
                }
            }
        }
    }

    fn choose(&self, nt: u32, follow: ActiveFollow) -> Result<(u32, bool), WalkError> {
        let plan = &self.ir.nts[nt as usize];
        let d0 = plan.dispatch_start as usize;
        let dlen = plan.dispatch_len as usize;
        let slice = &self.ir.dispatch[d0..d0 + dlen];
        if let Ok(idx) = slice.binary_search_by_key(&self.la, |e| e.col) {
            return Ok((slice[idx].rule, false));
        }
        if self.follow_has(follow, self.la) {
            if let Some(r) = plan.empty_rule {
                return Ok((r, true));
            }
            if let Some(r) = plan.nullable_rule {
                return Ok((r, false));
            }
        }
        Err(WalkError::Syntax(self.pos))
    }

    fn close_rule(&mut self, rule: u32, began: u32, deep0: u32) -> Result<u32, WalkError> {
        let rp = &self.ir.rules[rule as usize];
        let end = self.pos as u32;
        let bump = u32::from(rp.bumps_depth);
        let deep = match self.nesting {
            None => deep0,
            Some(limit) => {
                let d = deep0.checked_add(bump).ok_or(WalkError::Nesting {
                    offset: end.saturating_sub(1) as usize,
                    limit,
                })?;
                d
            }
        };
        if !rp.silent {
            self.out.push(WalkEvent {
                rule: RuleId(rule as u16),
                began,
                end,
                deep,
            });
        }
        if let Some(limit) = self.nesting && deep > limit {
            return Err(WalkError::Nesting {
                offset: end.saturating_sub(1) as usize,
                limit,
            });
        }
        Ok(deep)
    }

    fn enter_call(&mut self) {
        self.call_depth += 1;
        if self.call_depth > self.stats.max_call_depth {
            self.stats.max_call_depth = self.call_depth;
        }
    }

    fn leave_call(&mut self) {
        self.call_depth -= 1;
    }

    fn run_acyclic(&mut self, nt: u32, follow: ActiveFollow) -> Result<u32, WalkError> {
        self.enter_call();
        let saved_follow = self.follow_buf.len();
        let (rule, _) = self.choose(nt, follow)?;
        let rp = &self.ir.rules[rule as usize];
        let mut slots = vec![(0u32, 0u32); rp.max_slots.max(1) as usize];
        let res = self.exec_ops(rp.ops_start as usize, rp.ops_len as usize, &mut slots, follow, false, saved_follow);
        self.follow_buf.truncate(saved_follow);
        self.leave_call();
        match res? {
            MachineResult::Returned(d) => Ok(d),
            MachineResult::TailJump { .. } | MachineResult::PushChild { .. } => unreachable!("acyclic rule never tail-jumps or pushes"),
        }
    }

    fn run_tail_loop(&mut self, nt: u32, mut follow: ActiveFollow) -> Result<u32, WalkError> {
        self.enter_call();
        let saved_follow = self.follow_buf.len();
        let mut total_deep = 0u32;
        let mut slots: Vec<(u32, u32)> = Vec::new();
        let res = loop {
            let (rule, _) = match self.choose(nt, follow) {
                Ok(v) => v,
                Err(e) => break Err(e),
            };
            let rp = &self.ir.rules[rule as usize];
            let max_slots = rp.max_slots.max(1) as usize;
            slots.clear();
            slots.resize(max_slots, (0, 0));
            let step = self.exec_ops(rp.ops_start as usize, rp.ops_len as usize, &mut slots, follow, false, saved_follow);
            match step {
                Ok(MachineResult::Returned(d)) => {
                    break Ok(total_deep.max(d));
                }
                Ok(MachineResult::TailJump { nt: next_nt, follow: next_f, carry_deep }) => {
                    debug_assert_eq!(next_nt, nt);
                    total_deep = total_deep.max(carry_deep);
                    follow = self.compact_follow(next_f, saved_follow);
                }
                Ok(MachineResult::PushChild { .. }) => unreachable!("tail loop never pushes"),
                Err(e) => break Err(e),
            }
        };
        self.follow_buf.truncate(saved_follow);
        self.leave_call();
        res
    }

    fn run_collect_loop(&mut self, nt: u32, mut follow: ActiveFollow) -> Result<u32, WalkError> {
        self.enter_call();
        let saved_follow = self.follow_buf.len();
        let mut collected: Vec<(u32, u32, u32)> = Vec::new();
        let mut slots: Vec<(u32, u32)> = Vec::new();
        let end_res: Result<u32, WalkError> = loop {
            let (rule, _) = match self.choose(nt, follow) {
                Ok(v) => v,
                Err(e) => break Err(e),
            };
            let rp = &self.ir.rules[rule as usize];
            let max_slots = rp.max_slots.max(1) as usize;
            slots.clear();
            slots.resize(max_slots, (0, 0));
            let step = self.exec_ops(rp.ops_start as usize, rp.ops_len as usize, &mut slots, follow, false, saved_follow);
            match step {
                Ok(MachineResult::Returned(d)) => break Ok(d),
                Ok(MachineResult::TailJump { nt: next_nt, follow: next_f, carry_deep }) => {
                    debug_assert_eq!(next_nt, nt);
                    collected.push((rule, slots[0].0, carry_deep));
                    follow = self.compact_follow(next_f, saved_follow);
                }
                Ok(MachineResult::PushChild { .. }) => unreachable!("collect loop never pushes"),
                Err(e) => break Err(e),
            }
        };
        let res = match end_res {
            Err(e) => Err(e),
            Ok(mut deep) => {
                let mut err = None;
                for (rule, began, child_deep) in collected.into_iter().rev() {
                    if let ReduceSchedule::Lazy(m) = self.ir.rules[rule as usize].schedule {
                        if !mask_has(&self.ir.masks, self.ir.mask_words, m as usize, self.la as usize) {
                            err = Some(WalkError::Syntax(self.pos));
                            break;
                        }
                    }
                    let d_here = deep.max(child_deep);
                    match self.close_rule(rule, began, d_here) {
                        Ok(d) => deep = d,
                        Err(e) => {
                            err = Some(e);
                            break;
                        }
                    }
                }
                match err {
                    Some(e) => Err(e),
                    None => Ok(deep),
                }
            }
        };
        self.follow_buf.truncate(saved_follow);
        self.leave_call();
        res
    }

    fn run_lr_subwalk(&mut self, subwalk: u32, follow: ActiveFollow) -> Result<u32, WalkError> {
        self.enter_call();
        let meta = self.ir.subwalk_metas[subwalk as usize];
        let pir = &self.ir.subwalks[subwalk as usize];
        let entry_nt = meta.entry_nt;
        let can_start = mask_has(
            &self.ir.masks,
            self.ir.mask_words,
            meta.first_mask as usize,
            self.la as usize,
        ) || (self.ir.nts[entry_nt as usize].nullable && self.follow_has(follow, self.la));
        if !can_start {
            self.leave_call();
            return Err(WalkError::Syntax(self.pos));
        }

        let mut lr_stack: Vec<u32> = Vec::with_capacity(64);
        lr_stack.push(pir.initial() as u32);
        let mut sym_stack: Vec<(u32, u32)> = Vec::with_capacity(64);

        let apply_rule = |st: &mut Self, sym_stack: &mut Vec<(u32, u32)>, r: u16, end: u32| -> Result<(), WalkError> {
            if r == 0 {
                return Ok(());
            }
            let rp = &st.ir.rules[r as usize];
            let rslen = rp.rhs_len as usize;
            let mut began = end;
            let mut deep0 = 0u32;
            for _ in 0..rslen {
                let (began_x, deep_x) = sym_stack.pop().ok_or(WalkError::InvalidIr)?;
                began = began_x;
                deep0 = deep0.max(deep_x);
            }
            let deep = st.close_rule(r as u32, began, deep0)?;
            sym_stack.push((began, deep));
            Ok(())
        };

        let res = loop {
            if self.la > self.ir.eof_col {
                break Err(WalkError::Syntax(self.pos));
            }
            match pir.step(&mut lr_stack, self.la as usize) {
                Step::Reduced { rule, landing } => {
                    let end = self.pos as u32;
                    if let Err(e) = apply_rule(self, &mut sym_stack, rule.0, end) {
                        break Err(e);
                    }
                    let mut failed = None;
                    for &lr_r in landing {
                        if let Err(e) = apply_rule(self, &mut sym_stack, lr_r, end) {
                            failed = Some(e);
                            break;
                        }
                    }
                    if let Some(e) = failed {
                        break Err(e);
                    }
                }
                Step::Shifted { landing } => {
                    sym_stack.push((self.pos as u32, 0));
                    self.pos += 1;
                    self.la = self.next_la();
                    let end = self.pos as u32;
                    let mut failed = None;
                    for &lr_r in landing {
                        if let Err(e) = apply_rule(self, &mut sym_stack, lr_r, end) {
                            failed = Some(e);
                            break;
                        }
                    }
                    if let Some(e) = failed {
                        break Err(e);
                    }
                }
                Step::Finished => {
                    if !self.follow_has(follow, self.la) {
                        break Err(WalkError::Syntax(self.pos));
                    }
                    let (_, deep) = sym_stack.pop().ok_or(WalkError::InvalidIr)?;
                    break Ok(deep);
                }
                Step::Refused => break Err(WalkError::Syntax(self.pos)),
            }
        };
        self.leave_call();
        res
    }

    fn run_machine(&mut self, start_nt: u32, start_follow: ActiveFollow) -> Result<u32, WalkError> {
        self.enter_call();
        let base_conts = self.conts.len();
        let saved_follow_top = self.follow_buf.len();
        let (start_rule, _) = match self.choose(start_nt, start_follow) {
            Ok(v) => v,
            Err(e) => {
                self.leave_call();
                return Err(e);
            }
        };
        let mut todo = MachineTodo::Enter {
            rule: start_rule,
            follow: start_follow,
        };
        let outer_tail_deep = self.cur_tail_deep;
        self.cur_tail_deep = 0;
        let mut slots: Vec<(u32, u32)> = Vec::new();
        let mut res: Result<u32, WalkError>;

        loop {
            match todo {
                MachineTodo::Enter { rule, follow } => {
                    let rp = &self.ir.rules[rule as usize];
                    let max_slots = rp.max_slots.max(1) as usize;
                    slots.clear();
                    slots.resize(max_slots, (0, 0));
                    let fb = self.conts.last().map_or(saved_follow_top, |c| c.follow_base);
                    match self.exec_ops(rp.ops_start as usize, rp.ops_len as usize, &mut slots, follow, false, fb) {
                        Ok(MachineResult::Returned(d)) => {
                            let merged = self.cur_tail_deep.max(d);
                            self.cur_tail_deep = 0;
                            todo = MachineTodo::Resume { deep: merged };
                        }
                        Ok(MachineResult::TailJump { nt: next_nt, follow: next_f, carry_deep }) => {
                            let fb = self.conts.last().map_or(saved_follow_top, |c| c.follow_base);
                            let next_f = self.compact_follow(next_f, fb);
                            self.cur_tail_deep = self.cur_tail_deep.max(carry_deep);
                            match self.choose(next_nt, next_f) {
                                Ok((next_r, _)) => {
                                    todo = MachineTodo::Enter { rule: next_r, follow: next_f };
                                }
                                Err(e) => {
                                    res = Err(e);
                                    break;
                                }
                            }
                        }
                        Ok(MachineResult::PushChild { rule: child_r, follow: child_f }) => {
                            todo = MachineTodo::Enter { rule: child_r, follow: child_f };
                        }
                        Err(e) => {
                            res = Err(e);
                            break;
                        }
                    }
                }
                MachineTodo::Resume { deep } => {
                    if self.conts.len() == base_conts {
                        res = Ok(deep);
                        break;
                    }
                    let frame = self.conts.pop().expect("above base_conts");
                    self.cur_tail_deep = frame.saved_tail_deep;
                    let fp = &self.ir.frames[frame.frame_id as usize];
                    let max_slots = fp.max_slots as usize;
                    slots.clear();
                    slots.resize(max_slots, (0, 0));
                    let saved = fp.slots_saved as usize;
                    for i in 0..saved {
                        slots[i] = self.slot_buf[frame.slot_base + i];
                    }
                    self.slot_buf.truncate(frame.slot_base);
                    let child_ps = fp.child_parent_slot as usize;
                    slots[child_ps].1 = slots[child_ps].1.max(deep);
                    let step = self.exec_ops(
                        fp.resume_ops_start as usize,
                        fp.resume_ops_len as usize,
                        &mut slots,
                        frame.caller_follow,
                        true,
                        frame.follow_base,
                    );
                    match step {
                        Ok(MachineResult::Returned(d)) => {
                            self.follow_buf.truncate(frame.follow_base);
                            let merged = self.cur_tail_deep.max(d);
                            self.cur_tail_deep = 0;
                            todo = MachineTodo::Resume { deep: merged };
                        }
                        Ok(MachineResult::TailJump { nt: next_nt, follow: next_f, carry_deep }) => {
                            let next_f = self.compact_follow(next_f, frame.follow_base);
                            self.cur_tail_deep = self.cur_tail_deep.max(carry_deep);
                            match self.choose(next_nt, next_f) {
                                Ok((next_r, _)) => {
                                    todo = MachineTodo::Enter { rule: next_r, follow: next_f };
                                }
                                Err(e) => {
                                    res = Err(e);
                                    break;
                                }
                            }
                        }
                        Ok(MachineResult::PushChild { rule: child_r, follow: child_f }) => {
                            todo = MachineTodo::Enter { rule: child_r, follow: child_f };
                        }
                        Err(e) => {
                            res = Err(e);
                            break;
                        }
                    }
                }
            }
        }

        self.cur_tail_deep = outer_tail_deep;

        // Clean up any frames/slots left on error.
        if self.conts.len() > base_conts {
            let slot_base = self.conts[base_conts].slot_base;
            self.slot_buf.truncate(slot_base);
            self.conts.truncate(base_conts);
        }
        self.follow_buf.truncate(saved_follow_top);
        self.leave_call();
        if let Err(e) = &mut res {
            let _ = e;
        }
        res
    }

    /// Keeps `follow_buf` O(1) across tail-jumps by sliding a dynamic mask
    /// down to `follow_base` and truncating any dead masks above it.
    fn compact_follow(&mut self, f: ActiveFollow, follow_base: usize) -> ActiveFollow {
        match f {
            ActiveFollow::Static(m) => {
                self.follow_buf.truncate(follow_base);
                ActiveFollow::Static(m)
            }
            ActiveFollow::Dyn(off) if off < follow_base => {
                self.follow_buf.truncate(follow_base);
                ActiveFollow::Dyn(off)
            }
            ActiveFollow::Dyn(off) => {
                let words = self.ir.mask_words;
                if off > follow_base {
                    for w in 0..words {
                        self.follow_buf[follow_base + w] = self.follow_buf[off + w];
                    }
                }
                self.follow_buf.truncate(follow_base + words);
                ActiveFollow::Dyn(follow_base)
            }
        }
    }

    fn exec_ops(
        &mut self,
        mut start: usize,
        mut len: usize,
        slots: &mut Vec<(u32, u32)>,
        caller_follow: ActiveFollow,
        mut is_resume: bool,
        follow_base: usize,
    ) -> Result<MachineResult, WalkError> {
        'exec: loop {
            let mut last_deep = 0u32;
            for i in 0..len {
                let op = self.ir.ops_at(is_resume, start + i);
            match op {
                Op::Begin { slot } => {
                    slots[slot as usize] = (self.pos as u32, 0);
                }
                Op::Shift { col, .. } => {
                    if self.la != col {
                        return Err(WalkError::Syntax(self.pos));
                    }
                    self.pos += 1;
                    self.la = self.next_la();
                }
                Op::LeafChild { col, rule, parent_slot, .. } => {
                    if self.la != col {
                        return Err(WalkError::Syntax(self.pos));
                    }
                    let at = self.pos as u32;
                    self.pos += 1;
                    self.la = self.next_la();
                    if let ReduceSchedule::Lazy(m) = self.ir.rules[rule as usize].schedule {
                        if !mask_has(&self.ir.masks, self.ir.mask_words, m as usize, self.la as usize) {
                            return Err(WalkError::Syntax(self.pos));
                        }
                    }
                    let d = self.close_rule(rule, at, 0)?;
                    slots[parent_slot as usize].1 = slots[parent_slot as usize].1.max(d);
                }
                Op::EmptyChild { rule, follow, parent_slot } => {
                    let pre_follow = self.follow_buf.len();
                    let f = self.eval_follow(follow, caller_follow);
                    let ok = self.follow_has(f, self.la);
                    self.follow_buf.truncate(pre_follow);
                    if !ok {
                        return Err(WalkError::Syntax(self.pos));
                    }
                    let at = self.pos as u32;
                    let d = self.close_rule(rule, at, 0)?;
                    slots[parent_slot as usize].1 = slots[parent_slot as usize].1.max(d);
                }
                Op::CallAcyclic { nt, follow, parent_slot } => {
                    let pre_follow = self.follow_buf.len();
                    let f = self.eval_follow(follow, caller_follow);
                    let res = match self.ir.nts[nt as usize].scc_kind {
                        SccKind::TailLoop => self.run_tail_loop(nt, f),
                        SccKind::CollectLoop => self.run_collect_loop(nt, f),
                        SccKind::Acyclic => self.run_acyclic(nt, f),
                        _ => Err(WalkError::InvalidIr),
                    };
                    self.follow_buf.truncate(pre_follow);
                    let d = res?;
                    slots[parent_slot as usize].1 = slots[parent_slot as usize].1.max(d);
                }
                Op::CallMachine { nt, follow, parent_slot } => {
                    let pre_follow = self.follow_buf.len();
                    let f = self.eval_follow(follow, caller_follow);
                    let res = self.run_machine(nt, f);
                    self.follow_buf.truncate(pre_follow);
                    let d = res?;
                    slots[parent_slot as usize].1 = slots[parent_slot as usize].1.max(d);
                }
                Op::CallLrSubwalk { subwalk, follow, parent_slot } => {
                    let pre_follow = self.follow_buf.len();
                    let f = self.eval_follow(follow, caller_follow);
                    let res = self.run_lr_subwalk(subwalk, f);
                    self.follow_buf.truncate(pre_follow);
                    let d = res?;
                    slots[parent_slot as usize].1 = slots[parent_slot as usize].1.max(d);
                }
                Op::TailJump { nt, follow } => {
                    let f = self.eval_follow_overwrite(follow, caller_follow, follow_base);
                    let carry_deep = slots[0].1;
                    return Ok(MachineResult::TailJump {
                        nt,
                        follow: f,
                        carry_deep,
                    });
                }
                Op::PushFrame { frame_id, target_nt, follow } => {
                    let pre_follow = self.follow_buf.len();
                    let f = self.eval_follow(follow, caller_follow);
                    let (target_rule, is_empty) = self.choose(target_nt, f)?;
                    let fp = &self.ir.frames[frame_id as usize];
                    if is_empty {
                        self.follow_buf.truncate(pre_follow);
                        // Close empty cyclic child inline with ZERO frame push.
                        let at = self.pos as u32;
                        let d = self.close_rule(target_rule, at, 0)?;
                        let ps = fp.child_parent_slot as usize;
                        slots[ps].1 = slots[ps].1.max(d);
                        // Now execute this frame's resume ops iteratively.
                        let needed = fp.max_slots as usize;
                        if slots.len() < needed {
                            slots.resize(needed, (0, 0));
                        }
                        start = fp.resume_ops_start as usize;
                        len = fp.resume_ops_len as usize;
                        is_resume = true;
                        continue 'exec;
                    }
                    let slot_base = self.slot_buf.len();
                    let saved = fp.slots_saved as usize;
                    for s_idx in 0..saved {
                        self.slot_buf.push(slots[s_idx]);
                    }
                    let follow_base = self.follow_buf.len();
                    let saved_tail_deep = self.cur_tail_deep;
                    self.cur_tail_deep = 0;
                    self.conts.push(ContFrame {
                        frame_id,
                        slot_base,
                        caller_follow,
                        follow_base,
                        saved_tail_deep,
                    });
                    if self.conts.len() > self.stats.max_frames {
                        self.stats.max_frames = self.conts.len();
                    }
                    return Ok(MachineResult::PushChild {
                        rule: target_rule,
                        follow: f,
                    });
                }
                Op::Need { mask_id } => {
                    if !mask_has(&self.ir.masks, self.ir.mask_words, mask_id as usize, self.la as usize) {
                        return Err(WalkError::Syntax(self.pos));
                    }
                }
                Op::Close { rule, slot, parent_slot, .. } => {
                    let (began, deep0) = slots[slot as usize];
                    let d = self.close_rule(rule, began, deep0)?;
                    last_deep = d;
                    if let Some(ps) = parent_slot {
                        slots[ps as usize].1 = slots[ps as usize].1.max(d);
                    }
                }
            }
            }
            return Ok(MachineResult::Returned(last_deep));
        }
    }
}

impl WalkIr {
    fn ops_at(&self, is_resume: bool, idx: usize) -> Op {
        if is_resume {
            self.resume_ops[idx]
        } else {
            self.ops[idx]
        }
    }
}

#[cfg(kani)]
mod proofs;
