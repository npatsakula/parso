//! LR(1) promotion engine for the CFG layer.
//!
//! When a grammar is conflict-free under canonical LR(1), parsing is a
//! table-driven O(n) loop instead of the cubic span-forest. Promotion is
//! *sound-only*: failure just falls back — LR(1)-conflict-free implies
//! unambiguous, so on any grammar where the tables build, every parse is
//! unique and identical to what the forest returns.
//!
//! Whether a grammar is LR(1) is decided on the canonical states. The
//! tables kept are fewer: states of one core, the same items but for
//! their lookaheads, are made one wherever that brings no conflict, as
//! LALR(1) has them where the grammar is LALR(1) and short of it where
//! not. Such tables take the same inputs to the same trees. What they
//! lose is a state's row saying what could stand there: a merged state
//! may reduce on a token that cannot follow and refuse it a step later,
//! at the same token. So an error is not read off a row: the input up
//! to it is walked again and each terminal asked whether the tables
//! would take it ([`Walk::expected`]), which is the canonical row.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::collections::BTreeSet;

use crate::cfg::{Ast, Checked, Sym, Tok};
use crate::tape::{Reduction, RuleShape, RuleSym};
use vstd::prelude::*;

verus! {

#[allow(dead_code)]
#[verifier::external_type_specification]
pub struct ExAction(Action);

pub(crate) open spec fn nullable_fixpoint_ok(
    rule_lhs: Seq<u32>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    cols: usize,
    nts: usize,
    nullable: Seq<bool>,
) -> bool {
    let n_rules = rule_lhs.len();
    nullable.len() == nts
        && rule_offsets.len() == n_rules + 1
        && (forall|r: int| 1 <= r < n_rules ==> {
            let start = (#[trigger] rule_offsets[r]) as int;
            let end = rule_offsets[r + 1] as int;
            0 <= start <= end <= rule_syms.len()
                && (rule_lhs[r] as int) < nts
                && ((forall|p: int| start <= p < end ==>
                    (rule_syms[p] as int) >= cols as int
                        && ((rule_syms[p] as int) - (cols as int)) < nts
                        && nullable[(rule_syms[p] as int) - (cols as int)])
                    ==> nullable[rule_lhs[r] as int])
        })
}

pub(crate) open spec fn first_fixpoint_ok(
    rule_lhs: Seq<u32>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    cols: usize,
    nts: usize,
    nullable: Seq<bool>,
    first: Seq<bool>,
) -> bool {
    let n_rules = rule_lhs.len();
    nullable.len() == nts
        && first.len() == nts * cols
        && rule_offsets.len() == n_rules + 1
        && (forall|r: int, p: int| #![trigger rule_offsets[r], rule_syms[p]]
            1 <= r < n_rules && rule_offsets[r] <= p < rule_offsets[r + 1]
                && (forall|q: int| rule_offsets[r] <= q < p ==>
                    (rule_syms[q] as int) >= cols as int
                        && ((rule_syms[q] as int) - (cols as int)) < nts
                        && nullable[(rule_syms[q] as int) - (cols as int)])
            ==> {
                let sym = rule_syms[p] as int;
                let lhs = rule_lhs[r] as int;
                if sym < cols as int {
                    first[lhs * (cols as int) + sym]
                } else {
                    let b = sym - (cols as int);
                    0 <= b < nts
                        && (forall|t: int| 0 <= t < cols as int && #[trigger] first[b * (cols as int) + t] ==>
                            first[lhs * (cols as int) + t])
                }
            })
}

#[verifier::rlimit(30)]
pub(crate) fn verify_nullable_first_cert(
    rule_lhs: &[u32],
    rule_offsets: &[usize],
    rule_syms: &[u32],
    cols: usize,
    nts: usize,
    nullable: &[bool],
    first: &[bool],
) -> (ok: bool)
    ensures
        ok ==> (
            nullable_fixpoint_ok(rule_lhs@, rule_offsets@, rule_syms@, cols, nts, nullable@)
                && first_fixpoint_ok(rule_lhs@, rule_offsets@, rule_syms@, cols, nts, nullable@, first@)
        ),
    no_unwind
{
    let n_rules = rule_lhs.len();
    if n_rules == 0 || nullable.len() != nts || rule_offsets.len() == 0 || rule_offsets.len() - 1 != n_rules || cols == 0 {
        return false;
    }
    match nts.checked_mul(cols) {
        Some(len) if len == first.len() => {}
        _ => return false,
    }
    let mut r: usize = 1;
    while r < n_rules
        invariant
            1 <= r <= n_rules == rule_lhs@.len(),
            rule_offsets@.len() == n_rules + 1,
            nullable@.len() == nts,
            first@.len() == nts * cols,
            first@.len() <= usize::MAX,
            cols >= 1,
            forall|ri: int| 1 <= ri < r ==> {
                let start = (#[trigger] rule_offsets@[ri]) as int;
                let end = rule_offsets@[ri + 1] as int;
                0 <= start <= end <= rule_syms@.len()
                    && (rule_lhs@[ri] as int) < nts
                    && ((forall|p: int| start <= p < end ==>
                        (rule_syms@[p] as int) >= cols as int
                            && ((rule_syms@[p] as int) - (cols as int)) < nts
                            && nullable@[(rule_syms@[p] as int) - (cols as int)])
                        ==> nullable@[rule_lhs@[ri] as int])
            },
            forall|ri: int, p: int| #![trigger rule_offsets@[ri], rule_syms@[p]]
                1 <= ri < r && rule_offsets@[ri] <= p < rule_offsets@[ri + 1]
                    && (forall|q: int| rule_offsets@[ri] <= q < p ==>
                        (rule_syms@[q] as int) >= cols as int
                            && ((rule_syms@[q] as int) - (cols as int)) < nts
                            && nullable@[(rule_syms@[q] as int) - (cols as int)])
                ==> {
                    let sym = rule_syms@[p] as int;
                    let lhs = rule_lhs@[ri] as int;
                    if sym < cols as int {
                        first@[lhs * (cols as int) + sym]
                    } else {
                        let b = sym - (cols as int);
                        0 <= b < nts
                            && (forall|t: int| 0 <= t < cols as int && #[trigger] first@[b * (cols as int) + t] ==>
                                first@[lhs * (cols as int) + t])
                    }
                },
        decreases n_rules - r,
    {
        let start = rule_offsets[r];
        let end = rule_offsets[r + 1];
        let lhs = rule_lhs[r] as usize;
        if start > end || end > rule_syms.len() || lhs >= nts {
            return false;
        }
        proof {
            assert((lhs as int) * (cols as int) + (cols as int) <= (nts as int) * (cols as int)) by (nonlinear_arith)
                requires lhs < nts, cols >= 1;
        }
        let lhs_row = lhs * cols;
        let mut p = start;
        let mut prefix_nullable = true;
        while p < end && prefix_nullable
            invariant
                start <= p <= end <= rule_syms@.len(),
                lhs < nts,
                lhs_row == lhs * cols,
                lhs_row + cols <= first@.len(),
                first@.len() == nts * cols,
                first@.len() <= usize::MAX,
                nullable@.len() == nts,
                cols >= 1,
                prefix_nullable ==> forall|q: int| start <= q < p ==>
                    (rule_syms@[q] as int) >= cols as int
                        && ((rule_syms@[q] as int) - (cols as int)) < nts
                        && nullable@[(rule_syms@[q] as int) - (cols as int)],
                !prefix_nullable ==> exists|q: int| start <= q < p && !(
                    (rule_syms@[q] as int) >= cols as int
                        && ((rule_syms@[q] as int) - (cols as int)) < nts
                        && nullable@[(rule_syms@[q] as int) - (cols as int)]
                ),
                forall|pi: int|
                    start <= pi < p
                        && (forall|q: int| start <= q < pi ==>
                            (rule_syms@[q] as int) >= cols as int
                                && ((rule_syms@[q] as int) - (cols as int)) < nts
                                && nullable@[(rule_syms@[q] as int) - (cols as int)])
                    ==> {
                        let sym = (#[trigger] rule_syms@[pi]) as int;
                        if sym < cols as int {
                            first@[lhs_row + sym]
                        } else {
                            let b = sym - (cols as int);
                            0 <= b < nts
                                && (forall|t: int| 0 <= t < cols as int && #[trigger] first@[b * (cols as int) + t] ==>
                                    first@[lhs_row + t])
                        }
                    },
            decreases end - p,
        {
            let sym = rule_syms[p] as usize;
            if sym < cols {
                if !first[lhs_row + sym] {
                    return false;
                }
                prefix_nullable = false;
            } else {
                let b = sym - cols;
                if b >= nts {
                    return false;
                }
                proof {
                    assert((b as int) * (cols as int) + (cols as int) <= (nts as int) * (cols as int)) by (nonlinear_arith)
                        requires b < nts, cols >= 1;
                }
                let b_row = b * cols;
                let mut t: usize = 0;
                while t < cols
                    invariant
                        0 <= t <= cols,
                        b_row == b * cols,
                        b_row + cols <= first@.len(),
                        lhs_row + cols <= first@.len(),
                        first@.len() <= usize::MAX,
                        forall|ti: int| 0 <= ti < t && #[trigger] first@[b_row + ti] ==> first@[lhs_row + ti],
                    decreases cols - t,
                {
                    if first[b_row + t] && !first[lhs_row + t] {
                        return false;
                    }
                    t += 1;
                }
                if !nullable[b] {
                    prefix_nullable = false;
                }
            }
            p += 1;
        }
        if prefix_nullable && !nullable[lhs] {
            return false;
        }
        r += 1;
    }
    true
}

pub(crate) open spec fn nullable_least_ok(
    rule_lhs: Seq<u32>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    cols: usize,
    nts: usize,
    nullable: Seq<bool>,
    nullable_rank: Seq<u32>,
) -> bool {
    let n_rules = rule_lhs.len();
    nullable.len() == nts
        && nullable_rank.len() == nts
        && rule_offsets.len() == n_rules + 1
        && (forall|nt: int| 0 <= nt < nts && #[trigger] nullable[nt] ==>
            exists|r: int| 1 <= r < n_rules
                && (#[trigger] rule_lhs[r] as int) == nt
                && 0 <= rule_offsets[r] <= rule_offsets[r + 1] <= rule_syms.len()
                && (forall|p: int| rule_offsets[r] <= p < rule_offsets[r + 1] ==>
                    (rule_syms[p] as int) >= cols as int
                        && ((rule_syms[p] as int) - (cols as int)) < nts
                        && nullable[(rule_syms[p] as int) - (cols as int)]
                        && nullable_rank[(rule_syms[p] as int) - (cols as int)] < nullable_rank[nt]))
}

pub(crate) open spec fn first_least_ok(
    rule_lhs: Seq<u32>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    cols: usize,
    nts: usize,
    nullable: Seq<bool>,
    first: Seq<bool>,
    first_rank: Seq<u32>,
) -> bool {
    let n_rules = rule_lhs.len();
    nullable.len() == nts
        && first.len() == nts * cols
        && first_rank.len() == nts * cols
        && rule_offsets.len() == n_rules + 1
        && (forall|nt: int, t: int| 0 <= nt < nts && 0 <= t < cols && #[trigger] first[nt * (cols as int) + t] ==>
            exists|r: int, p: int| 1 <= r < n_rules
                && (#[trigger] rule_lhs[r] as int) == nt
                && 0 <= rule_offsets[r] <= p < rule_offsets[r + 1] <= rule_syms.len()
                && (forall|q: int| rule_offsets[r] <= q < p ==>
                    (rule_syms[q] as int) >= cols as int
                        && ((rule_syms[q] as int) - (cols as int)) < nts
                        && nullable[(rule_syms[q] as int) - (cols as int)])
                && ({
                    let sym = (#[trigger] rule_syms[p]) as int;
                    if sym < cols as int {
                        sym == t
                    } else {
                        let b = sym - (cols as int);
                        0 <= b < nts
                            && first[b * (cols as int) + t]
                            && first_rank[b * (cols as int) + t] < first_rank[nt * (cols as int) + t]
                    }
                }))
}

#[allow(clippy::too_many_arguments)]
#[verifier::rlimit(40)]
pub(crate) fn verify_nullable_first_least_cert(
    rule_lhs: &[u32],
    rule_offsets: &[usize],
    rule_syms: &[u32],
    cols: usize,
    nts: usize,
    nullable: &[bool],
    nullable_rank: &[u32],
    first: &[bool],
    first_rank: &[u32],
) -> (ok: bool)
    ensures
        ok ==> (
            nullable_least_ok(rule_lhs@, rule_offsets@, rule_syms@, cols, nts, nullable@, nullable_rank@)
                && first_least_ok(rule_lhs@, rule_offsets@, rule_syms@, cols, nts, nullable@, first@, first_rank@)
        ),
    no_unwind
{
    let n_rules = rule_lhs.len();
    if n_rules == 0 || nullable.len() != nts || nullable_rank.len() != nts || rule_offsets.len() == 0 || rule_offsets.len() - 1 != n_rules || cols == 0 {
        return false;
    }
    match nts.checked_mul(cols) {
        Some(len) if len == first.len() && len == first_rank.len() => {}
        _ => return false,
    }
    // Check every nullable[nt] == true has a strictly lower-ranked justifying rule.
    let mut nt: usize = 0;
    while nt < nts
        invariant
            0 <= nt <= nts == nullable@.len(),
            nullable_rank@.len() == nts,
            n_rules >= 1,
            n_rules == rule_lhs@.len(),
            rule_offsets@.len() == n_rules + 1,
            forall|nti: int| 0 <= nti < nt && #[trigger] nullable@[nti] ==>
                exists|r: int| 1 <= r < n_rules
                    && (#[trigger] rule_lhs@[r] as int) == nti
                    && 0 <= rule_offsets@[r] <= rule_offsets@[r + 1] <= rule_syms@.len()
                    && (forall|p: int| rule_offsets@[r] <= p < rule_offsets@[r + 1] ==>
                        (rule_syms@[p] as int) >= cols as int
                            && ((rule_syms@[p] as int) - (cols as int)) < nts
                            && nullable@[(rule_syms@[p] as int) - (cols as int)]
                            && nullable_rank@[(rule_syms@[p] as int) - (cols as int)] < nullable_rank@[nti]),
        decreases nts - nt,
    {
        if nullable[nt] {
            let mut justified = false;
            let mut r: usize = 1;
            while r < n_rules && !justified
                invariant
                    1 <= r <= n_rules == rule_lhs@.len(),
                    rule_offsets@.len() == n_rules + 1,
                    nullable@.len() == nts,
                    nullable_rank@.len() == nts,
                    nt < nts,
                    justified ==> exists|ri: int| 1 <= ri < n_rules
                        && (#[trigger] rule_lhs@[ri] as int) == nt as int
                        && 0 <= rule_offsets@[ri] <= rule_offsets@[ri + 1] <= rule_syms@.len()
                        && (forall|p: int| rule_offsets@[ri] <= p < rule_offsets@[ri + 1] ==>
                            (rule_syms@[p] as int) >= cols as int
                                && ((rule_syms@[p] as int) - (cols as int)) < nts
                                && nullable@[(rule_syms@[p] as int) - (cols as int)]
                                && nullable_rank@[(rule_syms@[p] as int) - (cols as int)] < nullable_rank@[nt as int]),
                decreases n_rules - r,
            {
                if (rule_lhs[r] as usize) == nt {
                    let start = rule_offsets[r];
                    let end = rule_offsets[r + 1];
                    if start <= end && end <= rule_syms.len() {
                        let mut p = start;
                        let mut all_ok = true;
                        while p < end && all_ok
                            invariant
                                start <= p <= end <= rule_syms@.len(),
                                nullable@.len() == nts,
                                nullable_rank@.len() == nts,
                                nt < nts,
                                all_ok ==> forall|q: int| start <= q < p ==>
                                    (rule_syms@[q] as int) >= cols as int
                                        && ((rule_syms@[q] as int) - (cols as int)) < nts
                                        && nullable@[(rule_syms@[q] as int) - (cols as int)]
                                        && nullable_rank@[(rule_syms@[q] as int) - (cols as int)] < nullable_rank@[nt as int],
                            decreases end - p,
                        {
                            let sym = rule_syms[p] as usize;
                            if sym < cols || sym - cols >= nts || !nullable[sym - cols] || nullable_rank[sym - cols] >= nullable_rank[nt] {
                                all_ok = false;
                            }
                            p += 1;
                        }
                        if all_ok {
                            justified = true;
                        }
                    }
                }
                r += 1;
            }
            if !justified {
                return false;
            }
        }
        nt += 1;
    }

    // Check every first[nt * cols + t] == true has a strictly lower-ranked justifying rule/position.
    let mut nt: usize = 0;
    while nt < nts
        invariant
            0 <= nt <= nts == nullable@.len(),
            first@.len() == nts * cols,
            first@.len() <= usize::MAX,
            first_rank@.len() == nts * cols,
            first_rank@.len() <= usize::MAX,
            cols >= 1,
            n_rules >= 1,
            n_rules == rule_lhs@.len(),
            rule_offsets@.len() == n_rules + 1,
            forall|nti: int, t: int| 0 <= nti < nt && 0 <= t < cols && #[trigger] first@[nti * (cols as int) + t] ==>
                exists|r: int, p: int| 1 <= r < n_rules
                    && (#[trigger] rule_lhs@[r] as int) == nti
                    && 0 <= rule_offsets@[r] <= p < rule_offsets@[r + 1] <= rule_syms@.len()
                    && (forall|q: int| rule_offsets@[r] <= q < p ==>
                        (rule_syms@[q] as int) >= cols as int
                            && ((rule_syms@[q] as int) - (cols as int)) < nts
                            && nullable@[(rule_syms@[q] as int) - (cols as int)])
                    && ({
                        let sym = (#[trigger] rule_syms@[p]) as int;
                        if sym < cols as int {
                            sym == t
                        } else {
                            let b = sym - (cols as int);
                            0 <= b < nts
                                && first@[b * (cols as int) + t]
                                && first_rank@[b * (cols as int) + t] < first_rank@[nti * (cols as int) + t]
                        }
                    }),
        decreases nts - nt,
    {
        proof {
            assert((nt as int) * (cols as int) + (cols as int) <= (nts as int) * (cols as int)) by (nonlinear_arith)
                requires nt < nts, cols >= 1;
        }
        let nt_row = nt * cols;
        let mut t: usize = 0;
        while t < cols
            invariant
                0 <= nt < nts == nullable@.len(),
                0 <= t <= cols,
                nt_row == nt * cols,
                nt_row + cols <= first@.len(),
                first@.len() == nts * cols,
                first@.len() <= usize::MAX,
                first_rank@.len() == nts * cols,
                first_rank@.len() <= usize::MAX,
                cols >= 1,
                n_rules >= 1,
                n_rules == rule_lhs@.len(),
                rule_offsets@.len() == n_rules + 1,
                forall|ti: int| 0 <= ti < t && #[trigger] first@[nt_row + ti] ==>
                    exists|r: int, p: int| 1 <= r < n_rules
                        && (#[trigger] rule_lhs@[r] as int) == nt as int
                        && 0 <= rule_offsets@[r] <= p < rule_offsets@[r + 1] <= rule_syms@.len()
                        && (forall|q: int| rule_offsets@[r] <= q < p ==>
                            (rule_syms@[q] as int) >= cols as int
                                && ((rule_syms@[q] as int) - (cols as int)) < nts
                                && nullable@[(rule_syms@[q] as int) - (cols as int)])
                        && ({
                            let sym = (#[trigger] rule_syms@[p]) as int;
                            if sym < cols as int {
                                sym == ti
                            } else {
                                let b = sym - (cols as int);
                                0 <= b < nts
                                    && first@[b * (cols as int) + ti]
                                    && first_rank@[b * (cols as int) + ti] < first_rank@[nt_row + ti]
                            }
                        }),
            decreases cols - t,
        {
            if first[nt_row + t] {
                let mut justified = false;
                let mut r: usize = 1;
                while r < n_rules && !justified
                    invariant
                        1 <= r <= n_rules == rule_lhs@.len(),
                        rule_offsets@.len() == n_rules + 1,
                        nullable@.len() == nts,
                        first@.len() == nts * cols,
                        first@.len() <= usize::MAX,
                        first_rank@.len() == nts * cols,
                        first_rank@.len() <= usize::MAX,
                        nt < nts,
                        t < cols,
                        nt_row == nt * cols,
                        nt_row + cols <= first@.len(),
                        cols >= 1,
                        justified ==> exists|ri: int, pi: int| 1 <= ri < n_rules
                            && (#[trigger] rule_lhs@[ri] as int) == nt as int
                            && 0 <= rule_offsets@[ri] <= pi < rule_offsets@[ri + 1] <= rule_syms@.len()
                            && (forall|q: int| rule_offsets@[ri] <= q < pi ==>
                                (rule_syms@[q] as int) >= cols as int
                                    && ((rule_syms@[q] as int) - (cols as int)) < nts
                                    && nullable@[(rule_syms@[q] as int) - (cols as int)])
                            && ({
                                let sym = (#[trigger] rule_syms@[pi]) as int;
                                if sym < cols as int {
                                    sym == t as int
                                } else {
                                    let b = sym - (cols as int);
                                    0 <= b < nts
                                        && first@[b * (cols as int) + (t as int)]
                                        && first_rank@[b * (cols as int) + (t as int)] < first_rank@[nt_row + (t as int)]
                                }
                            }),
                    decreases n_rules - r,
                {
                    if (rule_lhs[r] as usize) == nt {
                        let start = rule_offsets[r];
                        let end = rule_offsets[r + 1];
                        if start <= end && end <= rule_syms.len() {
                            let mut p = start;
                            let mut prefix_nullable = true;
                            while p < end && prefix_nullable && !justified
                                invariant
                                    start <= p <= end <= rule_syms@.len(),
                                    start == rule_offsets@[r as int],
                                    end == rule_offsets@[r as int + 1],
                                    1 <= r < n_rules,
                                    (rule_lhs@[r as int] as int) == nt as int,
                                    nullable@.len() == nts,
                                    first@.len() == nts * cols,
                                    first@.len() <= usize::MAX,
                                    first_rank@.len() == nts * cols,
                                    first_rank@.len() <= usize::MAX,
                                    nt < nts,
                                    t < cols,
                                    nt_row == nt * cols,
                                    nt_row + cols <= first@.len(),
                                    cols >= 1,
                                    prefix_nullable ==> forall|q: int| start <= q < p ==>
                                        (rule_syms@[q] as int) >= cols as int
                                            && ((rule_syms@[q] as int) - (cols as int)) < nts
                                            && nullable@[(rule_syms@[q] as int) - (cols as int)],
                                    justified ==> exists|ri: int, pi: int| 1 <= ri < n_rules
                                        && (#[trigger] rule_lhs@[ri] as int) == nt as int
                                        && 0 <= rule_offsets@[ri] <= pi < rule_offsets@[ri + 1] <= rule_syms@.len()
                                        && (forall|q: int| rule_offsets@[ri] <= q < pi ==>
                                            (rule_syms@[q] as int) >= cols as int
                                                && ((rule_syms@[q] as int) - (cols as int)) < nts
                                                && nullable@[(rule_syms@[q] as int) - (cols as int)])
                                        && ({
                                            let sym = (#[trigger] rule_syms@[pi]) as int;
                                            if sym < cols as int {
                                                sym == t as int
                                            } else {
                                                let b = sym - (cols as int);
                                                0 <= b < nts
                                                    && first@[b * (cols as int) + (t as int)]
                                                    && first_rank@[b * (cols as int) + (t as int)] < first_rank@[nt_row + (t as int)]
                                            }
                                        }),
                                decreases end - p,
                            {
                                let sym = rule_syms[p] as usize;
                                if sym < cols {
                                    if sym == t {
                                        justified = true;
                                    }
                                    prefix_nullable = false;
                                } else {
                                    let b = sym - cols;
                                    if b >= nts {
                                        prefix_nullable = false;
                                    } else {
                                        proof {
                                            assert((b as int) * (cols as int) + (t as int) < (nts as int) * (cols as int)) by (nonlinear_arith)
                                                requires b < nts, t < cols;
                                        }
                                        if first[b * cols + t] && first_rank[b * cols + t] < first_rank[nt_row + t] {
                                            justified = true;
                                        }
                                        if !nullable[b] {
                                            prefix_nullable = false;
                                        }
                                    }
                                }
                                p += 1;
                            }
                        }
                    }
                    r += 1;
                }
                if !justified {
                    return false;
                }
            }
            t += 1;
        }
        nt += 1;
    }
    true
}

pub(crate) open spec fn lr_tables_cert_ok(
    actions: Seq<Action>,
    gotos: Seq<Option<u32>>,
    rule_lhs: Seq<u32>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    incoming_sym: Seq<u32>,
    cols: usize,
    eof_col: usize,
    nts: usize,
    initial: u32,
    start_nt: u32,
) -> bool {
    let n_states = incoming_sym.len();
    let n_rules = rule_lhs.len();
    n_states >= 1
        && n_rules >= 1
        && cols >= 1
        && eof_col == cols - 1
        && (initial as int) < n_states
        && (start_nt as int) < nts
        && actions.len() == n_states * cols
        && gotos.len() == n_states * nts
        && rule_offsets.len() == n_rules + 1
        && incoming_sym[initial as int] == u32::MAX
        && (forall|s: int, c: int| 0 <= s < n_states && 0 <= c < cols ==> match #[trigger] actions[s * (cols as int) + c] {
            Action::Shift(t) => c < eof_col && (t as int) < n_states && incoming_sym[t as int] as int == c,
            Action::Reduce(r) => 1 <= (r as int) < n_rules && {
                let start = rule_offsets[r as int] as int;
                let end = rule_offsets[r as int + 1] as int;
                0 <= start <= end <= rule_syms.len()
                    && (end > start ==> incoming_sym[s] == rule_syms[end - 1])
            },
            Action::Accept => c == eof_col && incoming_sym[s] as int == (cols as int) + (start_nt as int),
            Action::Error => true,
        })
        && (forall|s: int, nt: int| 0 <= s < n_states && 0 <= nt < nts ==> match #[trigger] gotos[s * (nts as int) + nt] {
            Some(t) => (t as int) < n_states && incoming_sym[t as int] as int == (cols as int) + nt,
            None => true,
        })
}

pub(crate) fn verify_lr_tables_cert(
    actions: &[Action],
    gotos: &[Option<u32>],
    rule_lhs: &[u32],
    rule_offsets: &[usize],
    rule_syms: &[u32],
    incoming_sym: &[u32],
    cols: usize,
    eof_col: usize,
    nts: usize,
    initial: u32,
    start_nt: u32,
) -> (ok: bool)
    ensures
        ok ==> lr_tables_cert_ok(
            actions@,
            gotos@,
            rule_lhs@,
            rule_offsets@,
            rule_syms@,
            incoming_sym@,
            cols,
            eof_col,
            nts,
            initial,
            start_nt,
        ),
    no_unwind
{
    let n_states = incoming_sym.len();
    let n_rules = rule_lhs.len();
    if n_states == 0 || n_rules == 0 || cols == 0 || eof_col != cols - 1 {
        return false;
    }
    if (initial as usize) >= n_states || (start_nt as usize) >= nts || rule_offsets.len() == 0 || rule_offsets.len() - 1 != n_rules {
        return false;
    }
    match n_states.checked_mul(cols) {
        Some(len) if len == actions.len() => {}
        _ => return false,
    }
    match n_states.checked_mul(nts) {
        Some(len) if len == gotos.len() => {}
        _ => return false,
    }
    if incoming_sym[initial as usize] != u32::MAX {
        return false;
    }
    let start_sym = match cols.checked_add(start_nt as usize) {
        Some(v) if v <= u32::MAX as usize => v as u32,
        _ => return false,
    };
    let mut s: usize = 0;
    while s < n_states
        invariant
            0 <= s <= n_states == incoming_sym@.len(),
            n_rules == rule_lhs@.len(),
            rule_offsets@.len() == n_rules + 1,
            actions@.len() == n_states * cols,
            actions@.len() <= usize::MAX,
            cols >= 1,
            eof_col == cols - 1,
            start_sym as int == (cols as int) + (start_nt as int),
            forall|si: int, c: int| 0 <= si < s && 0 <= c < cols ==> match #[trigger] actions@[si * (cols as int) + c] {
                Action::Shift(t) => c < eof_col && (t as int) < n_states && incoming_sym@[t as int] as int == c,
                Action::Reduce(r) => 1 <= (r as int) < n_rules && {
                    let start = rule_offsets@[r as int] as int;
                    let end = rule_offsets@[r as int + 1] as int;
                    0 <= start <= end <= rule_syms@.len()
                        && (end > start ==> incoming_sym@[si] == rule_syms@[end - 1])
                },
                Action::Accept => c == eof_col && incoming_sym@[si] as int == (cols as int) + (start_nt as int),
                Action::Error => true,
            },
        decreases n_states - s,
    {
        proof {
            assert((s as int) * (cols as int) + (cols as int) <= (n_states as int) * (cols as int)) by (nonlinear_arith)
                requires s < n_states, cols >= 1;
        }
        let row = s * cols;
        let mut c: usize = 0;
        while c < cols
            invariant
                0 <= s < n_states == incoming_sym@.len(),
                0 <= c <= cols,
                n_rules == rule_lhs@.len(),
                rule_offsets@.len() == n_rules + 1,
                row == s * cols,
                row + cols <= actions@.len(),
                actions@.len() <= usize::MAX,
                eof_col == cols - 1,
                start_sym as int == (cols as int) + (start_nt as int),
                forall|ci: int| 0 <= ci < c ==> match #[trigger] actions@[row + ci] {
                    Action::Shift(t) => ci < eof_col && (t as int) < n_states && incoming_sym@[t as int] as int == ci,
                    Action::Reduce(r) => 1 <= (r as int) < n_rules && {
                        let start = rule_offsets@[r as int] as int;
                        let end = rule_offsets@[r as int + 1] as int;
                        0 <= start <= end <= rule_syms@.len()
                            && (end > start ==> incoming_sym@[s as int] == rule_syms@[end - 1])
                    },
                    Action::Accept => ci == eof_col && incoming_sym@[s as int] as int == (cols as int) + (start_nt as int),
                    Action::Error => true,
                },
            decreases cols - c,
        {
            match actions[row + c] {
                Action::Shift(t) => {
                    if c >= eof_col || (t as usize) >= n_states || (incoming_sym[t as usize] as usize) != c {
                        return false;
                    }
                }
                Action::Reduce(r) => {
                    let ru = r as usize;
                    if ru == 0 || ru >= n_rules {
                        return false;
                    }
                    let start = rule_offsets[ru];
                    let end = rule_offsets[ru + 1];
                    if start > end || end > rule_syms.len() {
                        return false;
                    }
                    if end > start && incoming_sym[s] != rule_syms[end - 1] {
                        return false;
                    }
                }
                Action::Accept => {
                    if c != eof_col || incoming_sym[s] != start_sym {
                        return false;
                    }
                }
                Action::Error => {}
            }
            c += 1;
        }
        s += 1;
    }

    let mut s: usize = 0;
    while s < n_states
        invariant
            0 <= s <= n_states == incoming_sym@.len(),
            gotos@.len() == n_states * nts,
            gotos@.len() <= usize::MAX,
            forall|si: int, nt: int| 0 <= si < s && 0 <= nt < nts ==> match #[trigger] gotos@[si * (nts as int) + nt] {
                Some(t) => (t as int) < n_states && incoming_sym@[t as int] as int == (cols as int) + nt,
                None => true,
            },
        decreases n_states - s,
    {
        proof {
            assert((s as int) * (nts as int) + (nts as int) <= (n_states as int) * (nts as int)) by (nonlinear_arith)
                requires s < n_states, nts >= 0;
        }
        let row = s * nts;
        let mut nt: usize = 0;
        while nt < nts
            invariant
                0 <= s < n_states == incoming_sym@.len(),
                0 <= nt <= nts,
                row == s * nts,
                row + nts <= gotos@.len(),
                gotos@.len() <= usize::MAX,
                forall|nti: int| 0 <= nti < nt ==> match #[trigger] gotos@[row + nti] {
                    Some(t) => (t as int) < n_states && incoming_sym@[t as int] as int == (cols as int) + nti,
                    None => true,
                },
            decreases nts - nt,
        {
            match gotos[row + nt] {
                Some(t) => {
                    let expected = match cols.checked_add(nt) {
                        Some(v) if v <= u32::MAX as usize => v as u32,
                        _ => return false,
                    };
                    if (t as usize) >= n_states || incoming_sym[t as usize] != expected {
                        return false;
                    }
                }
                None => {}
            }
            nt += 1;
        }
        s += 1;
    }
    true
}

/// Core-merge quotient simulation: every non-Error canonical LR(1) action and
/// every canonical goto is preserved under `merge_map`.
pub(crate) open spec fn lr_merge_simulates(
    canon_actions: Seq<Action>,
    canon_gotos: Seq<Option<u32>>,
    merged_actions: Seq<Action>,
    merged_gotos: Seq<Option<u32>>,
    merge_map: Seq<u32>,
    cols: usize,
    nts: usize,
    canon_initial: u32,
    merged_initial: u32,
    merged_states: usize,
) -> bool {
    let cn = merge_map.len();
    cn >= 1
        && merged_states >= 1
        && cols >= 1
        && (canon_initial as int) < cn
        && (merged_initial as int) < merged_states
        && merge_map[canon_initial as int] == merged_initial
        && canon_actions.len() == cn * cols
        && canon_gotos.len() == cn * nts
        && merged_actions.len() == merged_states * cols
        && merged_gotos.len() == merged_states * nts
        && (forall|cs: int| 0 <= cs < cn ==> (merge_map[cs] as int) < merged_states)
        && (forall|cs: int, c: int| 0 <= cs < cn && 0 <= c < cols ==> match #[trigger] canon_actions[cs * (cols as int) + c] {
            Action::Shift(ct) => (ct as int) < cn && merged_actions[(merge_map[cs] as int) * (cols as int) + c] == Action::Shift(merge_map[ct as int]),
            Action::Reduce(r) => merged_actions[(merge_map[cs] as int) * (cols as int) + c] == Action::Reduce(r),
            Action::Accept => merged_actions[(merge_map[cs] as int) * (cols as int) + c] == Action::Accept,
            Action::Error => true,
        })
        && (forall|cs: int, nt: int| 0 <= cs < cn && 0 <= nt < nts ==> match #[trigger] canon_gotos[cs * (nts as int) + nt] {
            Some(ct) => (ct as int) < cn && merged_gotos[(merge_map[cs] as int) * (nts as int) + nt] == Some(merge_map[ct as int]),
            None => true,
        })
}

pub(crate) fn verify_lr_merge_cert(
    canon_actions: &[Action],
    canon_gotos: &[Option<u32>],
    merged_actions: &[Action],
    merged_gotos: &[Option<u32>],
    merge_map: &[u32],
    cols: usize,
    nts: usize,
    canon_initial: u32,
    merged_initial: u32,
    merged_states: usize,
) -> (ok: bool)
    ensures
        ok ==> lr_merge_simulates(
            canon_actions@,
            canon_gotos@,
            merged_actions@,
            merged_gotos@,
            merge_map@,
            cols,
            nts,
            canon_initial,
            merged_initial,
            merged_states,
        ),
    no_unwind
{
    let cn = merge_map.len();
    if cn == 0 || merged_states == 0 || cols == 0 || (canon_initial as usize) >= cn || (merged_initial as usize) >= merged_states {
        return false;
    }
    if merge_map[canon_initial as usize] != merged_initial {
        return false;
    }
    match cn.checked_mul(cols) {
        Some(len) if len == canon_actions.len() => {}
        _ => return false,
    }
    match cn.checked_mul(nts) {
        Some(len) if len == canon_gotos.len() => {}
        _ => return false,
    }
    match merged_states.checked_mul(cols) {
        Some(len) if len == merged_actions.len() => {}
        _ => return false,
    }
    match merged_states.checked_mul(nts) {
        Some(len) if len == merged_gotos.len() => {}
        _ => return false,
    }
    let mut cs: usize = 0;
    while cs < cn
        invariant
            0 <= cs <= cn == merge_map@.len(),
            forall|i: int| 0 <= i < cs ==> (merge_map@[i] as int) < merged_states,
        decreases cn - cs,
    {
        if (merge_map[cs] as usize) >= merged_states {
            return false;
        }
        cs += 1;
    }
    let mut cs: usize = 0;
    while cs < cn
        invariant
            0 <= cs <= cn == merge_map@.len(),
            cols >= 1,
            canon_actions@.len() == cn * cols,
            canon_actions@.len() <= usize::MAX,
            merged_actions@.len() == merged_states * cols,
            merged_actions@.len() <= usize::MAX,
            forall|i: int| 0 <= i < cn ==> (merge_map@[i] as int) < merged_states,
            forall|csi: int, c: int| 0 <= csi < cs && 0 <= c < cols ==> match #[trigger] canon_actions@[csi * (cols as int) + c] {
                Action::Shift(ct) => (ct as int) < cn && merged_actions@[(merge_map@[csi] as int) * (cols as int) + c] == Action::Shift(merge_map@[ct as int]),
                Action::Reduce(r) => merged_actions@[(merge_map@[csi] as int) * (cols as int) + c] == Action::Reduce(r),
                Action::Accept => merged_actions@[(merge_map@[csi] as int) * (cols as int) + c] == Action::Accept,
                Action::Error => true,
            },
        decreases cn - cs,
    {
        let ms = merge_map[cs] as usize;
        proof {
            assert((cs as int) * (cols as int) + (cols as int) <= (cn as int) * (cols as int)) by (nonlinear_arith)
                requires cs < cn, cols >= 1;
            assert((ms as int) * (cols as int) + (cols as int) <= (merged_states as int) * (cols as int)) by (nonlinear_arith)
                requires ms < merged_states, cols >= 1;
        }
        let c_row = cs * cols;
        let m_row = ms * cols;
        let mut c: usize = 0;
        while c < cols
            invariant
                0 <= cs < cn == merge_map@.len(),
                ms == merge_map@[cs as int] as usize,
                ms < merged_states,
                0 <= c <= cols,
                c_row == cs * cols,
                c_row + cols <= canon_actions@.len(),
                canon_actions@.len() <= usize::MAX,
                m_row == ms * cols,
                m_row + cols <= merged_actions@.len(),
                merged_actions@.len() <= usize::MAX,
                forall|ci: int| 0 <= ci < c ==> match #[trigger] canon_actions@[c_row + ci] {
                    Action::Shift(ct) => (ct as int) < cn && merged_actions@[m_row + ci] == Action::Shift(merge_map@[ct as int]),
                    Action::Reduce(r) => merged_actions@[m_row + ci] == Action::Reduce(r),
                    Action::Accept => merged_actions@[m_row + ci] == Action::Accept,
                    Action::Error => true,
                },
            decreases cols - c,
        {
            match canon_actions[c_row + c] {
                Action::Shift(ct) => {
                    if (ct as usize) >= cn {
                        return false;
                    }
                    let expected_t = merge_map[ct as usize];
                    match merged_actions[m_row + c] {
                        Action::Shift(mt) => {
                            if mt != expected_t {
                                return false;
                            }
                        }
                        _ => return false,
                    }
                }
                Action::Reduce(r) => {
                    match merged_actions[m_row + c] {
                        Action::Reduce(mr) => {
                            if mr != r {
                                return false;
                            }
                        }
                        _ => return false,
                    }
                }
                Action::Accept => {
                    match merged_actions[m_row + c] {
                        Action::Accept => {}
                        _ => return false,
                    }
                }
                Action::Error => {}
            }
            c += 1;
        }
        cs += 1;
    }

    let mut cs: usize = 0;
    while cs < cn
        invariant
            0 <= cs <= cn == merge_map@.len(),
            canon_gotos@.len() == cn * nts,
            canon_gotos@.len() <= usize::MAX,
            merged_gotos@.len() == merged_states * nts,
            merged_gotos@.len() <= usize::MAX,
            forall|i: int| 0 <= i < cn ==> (merge_map@[i] as int) < merged_states,
            forall|csi: int, nt: int| 0 <= csi < cs && 0 <= nt < nts ==> match #[trigger] canon_gotos@[csi * (nts as int) + nt] {
                Some(ct) => (ct as int) < cn && merged_gotos@[(merge_map@[csi] as int) * (nts as int) + nt] == Some(merge_map@[ct as int]),
                None => true,
            },
        decreases cn - cs,
    {
        let ms = merge_map[cs] as usize;
        proof {
            assert((cs as int) * (nts as int) + (nts as int) <= (cn as int) * (nts as int)) by (nonlinear_arith)
                requires cs < cn, nts >= 0;
            assert((ms as int) * (nts as int) + (nts as int) <= (merged_states as int) * (nts as int)) by (nonlinear_arith)
                requires ms < merged_states, nts >= 0;
        }
        let c_row = cs * nts;
        let m_row = ms * nts;
        let mut nt: usize = 0;
        while nt < nts
            invariant
                0 <= cs < cn == merge_map@.len(),
                ms == merge_map@[cs as int] as usize,
                ms < merged_states,
                0 <= nt <= nts,
                c_row == cs * nts,
                c_row + nts <= canon_gotos@.len(),
                canon_gotos@.len() <= usize::MAX,
                m_row == ms * nts,
                m_row + nts <= merged_gotos@.len(),
                merged_gotos@.len() <= usize::MAX,
                forall|nti: int| 0 <= nti < nt ==> match #[trigger] canon_gotos@[c_row + nti] {
                    Some(ct) => (ct as int) < cn && merged_gotos@[m_row + nti] == Some(merge_map@[ct as int]),
                    None => true,
                },
            decreases nts - nt,
        {
            match canon_gotos[c_row + nt] {
                Some(ct) => {
                    if (ct as usize) >= cn {
                        return false;
                    }
                    let expected = Some(merge_map[ct as usize]);
                    if merged_gotos[m_row + nt] != expected {
                        return false;
                    }
                }
                None => {}
            }
            nt += 1;
        }
        cs += 1;
    }
    true
}

/// Exact core-merge quotient checks:
/// 1. Every canonical state `cs` mapped to `ms` has `core_id[cs] == merged_core[ms]`
///    (so only states with identical cores are merged).
/// 2. Every non-Error merged action and every `Some` merged goto is justified by
///    at least one canonical state `cs` in its equivalence class (`merge_map[cs] == ms`).
pub(crate) open spec fn lr_merge_exact_ok(
    canon_actions: Seq<Action>,
    canon_gotos: Seq<Option<u32>>,
    merged_actions: Seq<Action>,
    merged_gotos: Seq<Option<u32>>,
    merge_map: Seq<u32>,
    canon_core_id: Seq<u32>,
    merged_core_id: Seq<u32>,
    cols: usize,
    nts: usize,
    merged_states: usize,
) -> bool {
    let cn = merge_map.len();
    cn >= 1
        && merged_states >= 1
        && cols >= 1
        && canon_core_id.len() == cn
        && merged_core_id.len() == merged_states
        && canon_actions.len() == cn * cols
        && canon_gotos.len() == cn * nts
        && merged_actions.len() == merged_states * cols
        && merged_gotos.len() == merged_states * nts
        && (forall|cs: int| 0 <= cs < cn ==>
            (merge_map[cs] as int) < merged_states
                && canon_core_id[cs] == merged_core_id[merge_map[cs] as int])
        && (forall|ms: int, c: int| 0 <= ms < merged_states && 0 <= c < cols ==> match #[trigger] merged_actions[ms * (cols as int) + c] {
            Action::Shift(mt) => exists|cs: int| 0 <= cs < cn && merge_map[cs] as int == ms
                && match canon_actions[cs * (cols as int) + c] {
                    Action::Shift(ct) => (ct as int) < cn && merge_map[ct as int] == mt,
                    _ => false,
                },
            Action::Reduce(r) => exists|cs: int| 0 <= cs < cn && merge_map[cs] as int == ms
                && canon_actions[cs * (cols as int) + c] == Action::Reduce(r),
            Action::Accept => exists|cs: int| 0 <= cs < cn && merge_map[cs] as int == ms
                && canon_actions[cs * (cols as int) + c] == Action::Accept,
            Action::Error => true,
        })
        && (forall|ms: int, nt: int| 0 <= ms < merged_states && 0 <= nt < nts ==> match #[trigger] merged_gotos[ms * (nts as int) + nt] {
            Some(mt) => exists|cs: int| 0 <= cs < cn && merge_map[cs] as int == ms
                && match canon_gotos[cs * (nts as int) + nt] {
                    Some(ct) => (ct as int) < cn && merge_map[ct as int] == mt,
                    None => false,
                },
            None => true,
        })
}

#[allow(clippy::too_many_arguments)]
#[verifier::rlimit(40)]
pub(crate) fn verify_lr_merge_exact_cert(
    canon_actions: &[Action],
    canon_gotos: &[Option<u32>],
    merged_actions: &[Action],
    merged_gotos: &[Option<u32>],
    merge_map: &[u32],
    canon_core_id: &[u32],
    merged_core_id: &[u32],
    cols: usize,
    nts: usize,
    merged_states: usize,
) -> (ok: bool)
    ensures
        ok ==> lr_merge_exact_ok(
            canon_actions@,
            canon_gotos@,
            merged_actions@,
            merged_gotos@,
            merge_map@,
            canon_core_id@,
            merged_core_id@,
            cols,
            nts,
            merged_states,
        ),
    no_unwind
{
    let cn = merge_map.len();
    if cn == 0 || merged_states == 0 || cols == 0 || canon_core_id.len() != cn || merged_core_id.len() != merged_states {
        return false;
    }
    match cn.checked_mul(cols) {
        Some(len) if len == canon_actions.len() => {}
        _ => return false,
    }
    match cn.checked_mul(nts) {
        Some(len) if len == canon_gotos.len() => {}
        _ => return false,
    }
    match merged_states.checked_mul(cols) {
        Some(len) if len == merged_actions.len() => {}
        _ => return false,
    }
    match merged_states.checked_mul(nts) {
        Some(len) if len == merged_gotos.len() => {}
        _ => return false,
    }
    let mut cs: usize = 0;
    while cs < cn
        invariant
            0 <= cs <= cn == merge_map@.len(),
            canon_core_id@.len() == cn,
            merged_core_id@.len() == merged_states,
            forall|i: int| 0 <= i < cs ==> (merge_map@[i] as int) < merged_states,
            forall|i: int| 0 <= i < cs ==> canon_core_id@[i] == merged_core_id@[merge_map@[i] as int],
        decreases cn - cs,
    {
        let ms = merge_map[cs] as usize;
        if ms >= merged_states || canon_core_id[cs] != merged_core_id[ms] {
            return false;
        }
        cs += 1;
    }
    // Check every non-Error merged action is backed by a canonical state in its class.
    let mut ms: usize = 0;
    while ms < merged_states
        invariant
            0 <= ms <= merged_states,
            cols >= 1,
            cn == merge_map@.len(),
            canon_actions@.len() == cn * cols,
            canon_actions@.len() <= usize::MAX,
            merged_actions@.len() == merged_states * cols,
            merged_actions@.len() <= usize::MAX,
            forall|msi: int, c: int| 0 <= msi < ms && 0 <= c < cols ==> match #[trigger] merged_actions@[msi * (cols as int) + c] {
                Action::Shift(mt) => exists|csi: int| 0 <= csi < cn && merge_map@[csi] as int == msi
                    && match canon_actions@[csi * (cols as int) + c] {
                        Action::Shift(ct) => (ct as int) < cn && merge_map@[ct as int] == mt,
                        _ => false,
                    },
                Action::Reduce(r) => exists|csi: int| 0 <= csi < cn && merge_map@[csi] as int == msi
                    && canon_actions@[csi * (cols as int) + c] == Action::Reduce(r),
                Action::Accept => exists|csi: int| 0 <= csi < cn && merge_map@[csi] as int == msi
                    && canon_actions@[csi * (cols as int) + c] == Action::Accept,
                Action::Error => true,
            },
        decreases merged_states - ms,
    {
        proof {
            assert((ms as int) * (cols as int) + (cols as int) <= (merged_states as int) * (cols as int)) by (nonlinear_arith)
                requires ms < merged_states, cols >= 1;
        }
        let m_row = ms * cols;
        let mut c: usize = 0;
        while c < cols
            invariant
                0 <= ms < merged_states,
                0 <= c <= cols,
                cols >= 1,
                cn == merge_map@.len(),
                canon_actions@.len() == cn * cols,
                canon_actions@.len() <= usize::MAX,
                m_row == ms * cols,
                m_row + cols <= merged_actions@.len(),
                merged_actions@.len() <= usize::MAX,
                forall|ci: int| 0 <= ci < c ==> match #[trigger] merged_actions@[m_row + ci] {
                    Action::Shift(mt) => exists|csi: int| 0 <= csi < cn && merge_map@[csi] as int == ms as int
                        && match canon_actions@[csi * (cols as int) + ci] {
                            Action::Shift(ct) => (ct as int) < cn && merge_map@[ct as int] == mt,
                            _ => false,
                        },
                    Action::Reduce(r) => exists|csi: int| 0 <= csi < cn && merge_map@[csi] as int == ms as int
                        && canon_actions@[csi * (cols as int) + ci] == Action::Reduce(r),
                    Action::Accept => exists|csi: int| 0 <= csi < cn && merge_map@[csi] as int == ms as int
                        && canon_actions@[csi * (cols as int) + ci] == Action::Accept,
                    Action::Error => true,
                },
            decreases cols - c,
        {
            let act = merged_actions[m_row + c];
            let needs_witness = match act {
                Action::Error => false,
                _ => true,
            };
            if needs_witness {
                let mut found = false;
                let mut cs: usize = 0;
                while cs < cn && !found
                    invariant
                        0 <= cs <= cn == merge_map@.len(),
                        cols >= 1,
                        c < cols,
                        ms < merged_states,
                        act == merged_actions@[m_row + c],
                        canon_actions@.len() == cn * cols,
                        canon_actions@.len() <= usize::MAX,
                        found ==> match act {
                            Action::Shift(mt) => exists|csi: int| 0 <= csi < cn && merge_map@[csi] as int == ms as int
                                && match canon_actions@[csi * (cols as int) + (c as int)] {
                                    Action::Shift(ct) => (ct as int) < cn && merge_map@[ct as int] == mt,
                                    _ => false,
                                },
                            Action::Reduce(r) => exists|csi: int| 0 <= csi < cn && merge_map@[csi] as int == ms as int
                                && canon_actions@[csi * (cols as int) + (c as int)] == Action::Reduce(r),
                            Action::Accept => exists|csi: int| 0 <= csi < cn && merge_map@[csi] as int == ms as int
                                && canon_actions@[csi * (cols as int) + (c as int)] == Action::Accept,
                            Action::Error => true,
                        },
                    decreases cn - cs,
                {
                    if (merge_map[cs] as usize) == ms {
                        proof {
                            assert((cs as int) * (cols as int) + (c as int) < (cn as int) * (cols as int)) by (nonlinear_arith)
                                requires cs < cn, c < cols;
                        }
                        let cact = canon_actions[cs * cols + c];
                        match (act, cact) {
                            (Action::Shift(mt), Action::Shift(ct)) => {
                                if (ct as usize) < cn && merge_map[ct as usize] == mt {
                                    found = true;
                                }
                            }
                            (Action::Reduce(mr), Action::Reduce(cr)) => {
                                if mr == cr {
                                    found = true;
                                }
                            }
                            (Action::Accept, Action::Accept) => {
                                found = true;
                            }
                            _ => {}
                        }
                    }
                    cs += 1;
                }
                if !found {
                    return false;
                }
            }
            c += 1;
        }
        ms += 1;
    }

    // Check every Some merged goto is backed by a canonical state in its class.
    let mut ms: usize = 0;
    while ms < merged_states
        invariant
            0 <= ms <= merged_states,
            cn == merge_map@.len(),
            canon_gotos@.len() == cn * nts,
            canon_gotos@.len() <= usize::MAX,
            merged_gotos@.len() == merged_states * nts,
            merged_gotos@.len() <= usize::MAX,
            forall|msi: int, nt: int| 0 <= msi < ms && 0 <= nt < nts ==> match #[trigger] merged_gotos@[msi * (nts as int) + nt] {
                Some(mt) => exists|csi: int| 0 <= csi < cn && merge_map@[csi] as int == msi
                    && match canon_gotos@[csi * (nts as int) + nt] {
                        Some(ct) => (ct as int) < cn && merge_map@[ct as int] == mt,
                        None => false,
                    },
                None => true,
            },
        decreases merged_states - ms,
    {
        proof {
            assert((ms as int) * (nts as int) + (nts as int) <= (merged_states as int) * (nts as int)) by (nonlinear_arith)
                requires ms < merged_states, nts >= 0;
        }
        let m_row = ms * nts;
        let mut nt: usize = 0;
        while nt < nts
            invariant
                0 <= ms < merged_states,
                0 <= nt <= nts,
                cn == merge_map@.len(),
                canon_gotos@.len() == cn * nts,
                canon_gotos@.len() <= usize::MAX,
                m_row == ms * nts,
                m_row + nts <= merged_gotos@.len(),
                merged_gotos@.len() <= usize::MAX,
                forall|nti: int| 0 <= nti < nt ==> match #[trigger] merged_gotos@[m_row + nti] {
                    Some(mt) => exists|csi: int| 0 <= csi < cn && merge_map@[csi] as int == ms as int
                        && match canon_gotos@[csi * (nts as int) + nti] {
                            Some(ct) => (ct as int) < cn && merge_map@[ct as int] == mt,
                            None => false,
                        },
                    None => true,
                },
            decreases nts - nt,
        {
            if let Some(mt) = merged_gotos[m_row + nt] {
                let mut found = false;
                let mut cs: usize = 0;
                while cs < cn && !found
                    invariant
                        0 <= cs <= cn == merge_map@.len(),
                        nt < nts,
                        ms < merged_states,
                        canon_gotos@.len() == cn * nts,
                        canon_gotos@.len() <= usize::MAX,
                        found ==> exists|csi: int| 0 <= csi < cn && merge_map@[csi] as int == ms as int
                            && match canon_gotos@[csi * (nts as int) + (nt as int)] {
                                Some(ct) => (ct as int) < cn && merge_map@[ct as int] == mt,
                                None => false,
                            },
                    decreases cn - cs,
                {
                    if (merge_map[cs] as usize) == ms {
                        proof {
                            assert((cs as int) * (nts as int) + (nt as int) < (cn as int) * (nts as int)) by (nonlinear_arith)
                                requires cs < cn, nt < nts;
                        }
                        if let Some(ct) = canon_gotos[cs * nts + nt] {
                            if (ct as usize) < cn && merge_map[ct as usize] == mt {
                                found = true;
                            }
                        }
                    }
                    cs += 1;
                }
                if !found {
                    return false;
                }
            }
            nt += 1;
        }
        ms += 1;
    }
    true
}

pub(crate) open spec fn item_slot(
    s: int,
    item_id: int,
    la: int,
    n_items: usize,
    cols: usize,
) -> int {
    (s * (n_items as int) + item_id) * (cols as int) + la
}

pub(crate) open spec fn suffix_nullable(
    rule_syms: Seq<u32>,
    nullable: Seq<bool>,
    cols: usize,
    nts: usize,
    from: int,
    to: int,
) -> bool {
    forall|q: int| from <= q < to ==>
        (rule_syms[q] as int) >= cols as int
            && ((rule_syms[q] as int) - (cols as int)) < nts
            && nullable[(rule_syms[q] as int) - (cols as int)]
}

pub(crate) open spec fn lr1_shift_goto_ok_upto(
    items: Seq<bool>,
    actions: Seq<Action>,
    gotos: Seq<Option<u32>>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    checked_states: usize,
    n_states: usize,
    n_items: usize,
    cols: usize,
    nts: usize,
    n_rules: usize,
) -> bool {
    forall|s: int, r: int, dot: int, la: int|
        #![trigger items[item_slot(s, rule_offsets[r] as int + r + dot, la, n_items, cols)]]
        0 <= s < checked_states && 0 <= r < n_rules
            && 0 <= dot < (rule_offsets[r + 1] as int) - (rule_offsets[r] as int)
            && 0 <= la < cols
            && items[item_slot(s, rule_offsets[r] as int + r + dot, la, n_items, cols)]
        ==> {
            let sym = rule_syms[rule_offsets[r] as int + dot] as int;
            let adv_item = rule_offsets[r] as int + r + dot + 1;
            if sym < cols as int {
                match actions[s * (cols as int) + sym] {
                    Action::Shift(t) => (t as int) < n_states
                        && items[item_slot(t as int, adv_item, la, n_items, cols)],
                    _ => false,
                }
            } else {
                let b = sym - (cols as int);
                0 <= b < nts && match gotos[s * (nts as int) + b] {
                    Some(t) => (t as int) < n_states
                        && items[item_slot(t as int, adv_item, la, n_items, cols)],
                    None => false,
                }
            }
        }
}

pub(crate) open spec fn lr1_shift_goto_ok(
    items: Seq<bool>,
    actions: Seq<Action>,
    gotos: Seq<Option<u32>>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    n_states: usize,
    n_items: usize,
    cols: usize,
    nts: usize,
    n_rules: usize,
) -> bool {
    lr1_shift_goto_ok_upto(items, actions, gotos, rule_offsets, rule_syms, n_states, n_states, n_items, cols, nts, n_rules)
}

pub(crate) open spec fn lr1_closure_ok(
    items: Seq<bool>,
    rule_lhs: Seq<u32>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    nullable: Seq<bool>,
    first: Seq<bool>,
    n_states: usize,
    n_items: usize,
    cols: usize,
    nts: usize,
    n_rules: usize,
) -> bool {
    forall|s: int, r: int, dot: int, la: int, r2: int|
        #![trigger items[item_slot(s, rule_offsets[r] as int + r + dot, la, n_items, cols)], rule_lhs[r2]]
        0 <= s < n_states && 0 <= r < n_rules
            && 0 <= dot < (rule_offsets[r + 1] as int) - (rule_offsets[r] as int)
            && 0 <= la < cols
            && 1 <= r2 < n_rules
            && items[item_slot(s, rule_offsets[r] as int + r + dot, la, n_items, cols)]
            && (rule_syms[rule_offsets[r] as int + dot] as int) >= cols as int
            && (rule_lhs[r2] as int) == (rule_syms[rule_offsets[r] as int + dot] as int) - (cols as int)
        ==> {
            let r_start = rule_offsets[r] as int;
            let r_end = rule_offsets[r + 1] as int;
            let r2_item = rule_offsets[r2] as int + r2;
            (suffix_nullable(rule_syms, nullable, cols, nts, r_start + dot + 1, r_end)
                ==> items[item_slot(s, r2_item, la, n_items, cols)])
                && (forall|p: int|
                    r_start + dot + 1 <= p < r_end
                        && suffix_nullable(rule_syms, nullable, cols, nts, r_start + dot + 1, p)
                    ==> {
                        let bsym = (#[trigger] rule_syms[p]) as int;
                        if bsym < cols as int {
                            items[item_slot(s, r2_item, bsym, n_items, cols)]
                        } else {
                            let b2 = bsym - (cols as int);
                            0 <= b2 < nts
                                && (forall|t: int| 0 <= t < cols as int && #[trigger] first[b2 * (cols as int) + t] ==>
                                    items[item_slot(s, r2_item, t, n_items, cols)])
                        }
                    })
        }
}

pub(crate) open spec fn has_item_expecting(
    items: Seq<bool>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    s: int,
    sym: int,
    n_items: usize,
    cols: usize,
    n_rules: usize,
) -> bool {
    exists|r: int, dot: int, la: int|
        0 <= r < n_rules
            && 0 <= dot < (rule_offsets[r + 1] as int) - (rule_offsets[r] as int)
            && 0 <= la < cols
            && #[trigger] items[item_slot(s, rule_offsets[r] as int + r + dot, la, n_items, cols)]
            && (rule_syms[rule_offsets[r] as int + dot] as int) == sym
}

pub(crate) open spec fn lr1_no_extra_shift_goto_ok_upto(
    items: Seq<bool>,
    actions: Seq<Action>,
    gotos: Seq<Option<u32>>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    checked_states: usize,
    n_items: usize,
    cols: usize,
    nts: usize,
    n_rules: usize,
) -> bool {
    (forall|s: int, c: int| 0 <= s < checked_states && 0 <= c < cols ==> match #[trigger] actions[s * (cols as int) + c] {
        Action::Shift(_) => has_item_expecting(items, rule_offsets, rule_syms, s, c, n_items, cols, n_rules),
        _ => true,
    })
    && (forall|s: int, nt: int| 0 <= s < checked_states && 0 <= nt < nts ==> match #[trigger] gotos[s * (nts as int) + nt] {
        Some(_) => has_item_expecting(items, rule_offsets, rule_syms, s, (cols as int) + nt, n_items, cols, n_rules),
        None => true,
    })
}

pub(crate) open spec fn lr1_no_extra_shift_goto_ok(
    items: Seq<bool>,
    actions: Seq<Action>,
    gotos: Seq<Option<u32>>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    n_states: usize,
    n_items: usize,
    cols: usize,
    nts: usize,
    n_rules: usize,
) -> bool {
    lr1_no_extra_shift_goto_ok_upto(items, actions, gotos, rule_offsets, rule_syms, n_states, n_items, cols, nts, n_rules)
}

#[allow(clippy::too_many_arguments)]
fn find_item_expecting(
    items: &[bool],
    rule_offsets: &[usize],
    rule_syms: &[u32],
    s: usize,
    sym: usize,
    n_states: usize,
    n_items: usize,
    state_items: usize,
    cols: usize,
    n_rules: usize,
) -> (found: bool)
    requires
        s < n_states,
        n_rules >= 1,
        cols >= 1,
        n_items == rule_syms@.len() + n_rules,
        state_items == n_states * n_items,
        items@.len() == state_items * cols,
        items@.len() <= usize::MAX,
        rule_offsets@.len() == n_rules + 1,
        forall|ri: int| 0 <= ri < n_rules ==>
            #[trigger] rule_offsets@[ri] <= rule_offsets@[ri + 1]
                && rule_offsets@[ri + 1] <= rule_syms@.len(),
    ensures
        found ==> has_item_expecting(items@, rule_offsets@, rule_syms@, s as int, sym as int, n_items, cols, n_rules),
    no_unwind
{
    proof {
        assert((s as int) * (n_items as int) + (n_items as int) <= (state_items as int)) by (nonlinear_arith)
            requires s < n_states, n_items >= 1, state_items == n_states * n_items;
    }
    let s_item_base = s * n_items;
    let mut r: usize = 0;
    while r < n_rules
        invariant
            0 <= s < n_states,
            0 <= r <= n_rules,
            cols >= 1,
            n_items == rule_syms@.len() + n_rules,
            state_items == n_states * n_items,
            items@.len() == state_items * cols,
            items@.len() <= usize::MAX,
            s_item_base == s * n_items,
            s_item_base + n_items <= state_items,
            rule_offsets@.len() == n_rules + 1,
            forall|ri: int| 0 <= ri < n_rules ==>
                #[trigger] rule_offsets@[ri] <= rule_offsets@[ri + 1]
                    && rule_offsets@[ri + 1] <= rule_syms@.len(),
        decreases n_rules - r,
    {
        let r_start = rule_offsets[r];
        let r_end = rule_offsets[r + 1];
        let rhs_len = r_end - r_start;
        let mut dot: usize = 0;
        while dot < rhs_len
            invariant
                0 <= s < n_states,
                0 <= r < n_rules,
                r_start == rule_offsets@[r as int],
                r_end == rule_offsets@[r as int + 1],
                r_start <= r_end <= rule_syms@.len(),
                rhs_len == r_end - r_start,
                0 <= dot <= rhs_len,
                cols >= 1,
                n_items == rule_syms@.len() + n_rules,
                state_items == n_states * n_items,
                items@.len() == state_items * cols,
                items@.len() <= usize::MAX,
                s_item_base == s * n_items,
                s_item_base + n_items <= state_items,
            decreases rhs_len - dot,
        {
            if (rule_syms[r_start + dot] as usize) == sym {
                let cur_item = r_start + r + dot;
                proof {
                    assert(((s_item_base + cur_item) as int) * (cols as int) + (cols as int) <= items@.len()) by (nonlinear_arith)
                        requires
                            s_item_base + cur_item < state_items,
                            cols >= 1,
                            items@.len() == (state_items as int) * (cols as int);
                }
                let cur_base = (s_item_base + cur_item) * cols;
                let mut la: usize = 0;
                while la < cols
                    invariant
                        0 <= s < n_states,
                        0 <= r < n_rules,
                        r_start == rule_offsets@[r as int],
                        r_end == rule_offsets@[r as int + 1],
                        dot < rhs_len,
                        rhs_len == r_end - r_start,
                        (rule_syms@[r_start + dot] as int) == sym as int,
                        0 <= la <= cols,
                        cur_item == r_start + r + dot,
                        cur_base == (s_item_base + cur_item) * cols,
                        cur_base + cols <= items@.len(),
                        items@.len() <= usize::MAX,
                        s_item_base == s * n_items,
                    decreases cols - la,
                {
                    if items[cur_base + la] {
                        proof {
                            assert(items@[item_slot(s as int, rule_offsets@[r as int] as int + r + dot, la as int, n_items, cols)]);
                        }
                        return true;
                    }
                    la += 1;
                }
            }
            dot += 1;
        }
        r += 1;
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn verify_lr1_state_no_extra_shift_goto(
    items: &[bool],
    actions: &[Action],
    gotos: &[Option<u32>],
    rule_offsets: &[usize],
    rule_syms: &[u32],
    s: usize,
    n_states: usize,
    n_items: usize,
    state_items: usize,
    cols: usize,
    nts: usize,
    n_rules: usize,
) -> (ok: bool)
    requires
        s < n_states,
        n_rules >= 1,
        cols >= 1,
        n_items == rule_syms@.len() + n_rules,
        state_items == n_states * n_items,
        items@.len() == state_items * cols,
        items@.len() <= usize::MAX,
        actions@.len() == n_states * cols,
        actions@.len() <= usize::MAX,
        gotos@.len() == n_states * nts,
        gotos@.len() <= usize::MAX,
        rule_offsets@.len() == n_rules + 1,
        forall|ri: int| 0 <= ri < n_rules ==>
            #[trigger] rule_offsets@[ri] <= rule_offsets@[ri + 1]
                && rule_offsets@[ri + 1] <= rule_syms@.len(),
    ensures
        ok ==> (
            (forall|c: int| 0 <= c < cols ==> match #[trigger] actions@[(s as int) * (cols as int) + c] {
                Action::Shift(_) => has_item_expecting(items@, rule_offsets@, rule_syms@, s as int, c, n_items, cols, n_rules),
                _ => true,
            })
            && (forall|nt: int| 0 <= nt < nts ==> match #[trigger] gotos@[(s as int) * (nts as int) + nt] {
                Some(_) => has_item_expecting(items@, rule_offsets@, rule_syms@, s as int, (cols as int) + nt, n_items, cols, n_rules),
                None => true,
            })
        ),
    no_unwind
{
    proof {
        assert((s as int) * (cols as int) + (cols as int) <= (n_states as int) * (cols as int)) by (nonlinear_arith)
            requires s < n_states, cols >= 1;
        assert((s as int) * (nts as int) + (nts as int) <= (n_states as int) * (nts as int)) by (nonlinear_arith)
            requires s < n_states, nts >= 0;
    }
    let s_act_row = s * cols;
    let s_goto_row = s * nts;
    let mut c: usize = 0;
    while c < cols
        invariant
            0 <= s < n_states,
            0 <= c <= cols,
            n_rules >= 1,
            cols >= 1,
            n_items == rule_syms@.len() + n_rules,
            state_items == n_states * n_items,
            items@.len() == state_items * cols,
            items@.len() <= usize::MAX,
            s_act_row == s * cols,
            s_act_row + cols <= actions@.len(),
            actions@.len() <= usize::MAX,
            rule_offsets@.len() == n_rules + 1,
            forall|ri: int| 0 <= ri < n_rules ==>
                #[trigger] rule_offsets@[ri] <= rule_offsets@[ri + 1]
                    && rule_offsets@[ri + 1] <= rule_syms@.len(),
            forall|ci: int| 0 <= ci < c ==> match #[trigger] actions@[s_act_row + ci] {
                Action::Shift(_) => has_item_expecting(items@, rule_offsets@, rule_syms@, s as int, ci, n_items, cols, n_rules),
                _ => true,
            },
        decreases cols - c,
    {
        match actions[s_act_row + c] {
            Action::Shift(_) => {
                if !find_item_expecting(items, rule_offsets, rule_syms, s, c, n_states, n_items, state_items, cols, n_rules) {
                    return false;
                }
            }
            _ => {}
        }
        c += 1;
    }
    let mut nt: usize = 0;
    while nt < nts
        invariant
            0 <= s < n_states,
            0 <= nt <= nts,
            n_rules >= 1,
            cols >= 1,
            n_items == rule_syms@.len() + n_rules,
            state_items == n_states * n_items,
            items@.len() == state_items * cols,
            items@.len() <= usize::MAX,
            s_goto_row == s * nts,
            s_goto_row + nts <= gotos@.len(),
            gotos@.len() <= usize::MAX,
            rule_offsets@.len() == n_rules + 1,
            forall|ri: int| 0 <= ri < n_rules ==>
                #[trigger] rule_offsets@[ri] <= rule_offsets@[ri + 1]
                    && rule_offsets@[ri + 1] <= rule_syms@.len(),
            forall|nti: int| 0 <= nti < nt ==> match #[trigger] gotos@[s_goto_row + nti] {
                Some(_) => has_item_expecting(items@, rule_offsets@, rule_syms@, s as int, (cols as int) + nti, n_items, cols, n_rules),
                None => true,
            },
        decreases nts - nt,
    {
        match gotos[s_goto_row + nt] {
            Some(_) => {
                let sym = match cols.checked_add(nt) {
                    Some(v) => v,
                    None => return false,
                };
                if !find_item_expecting(items, rule_offsets, rule_syms, s, sym, n_states, n_items, state_items, cols, n_rules) {
                    return false;
                }
            }
            None => {}
        }
        nt += 1;
    }
    true
}

/// One rightmost CFG derivation step using a production `r` (`1 <= r < n_rules`)
/// of the source grammar `(rule_lhs, rule_offsets, rule_syms, cols)`.
pub(crate) open spec fn cfg_rightmost_step(
    rule_lhs: Seq<u32>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    cols: usize,
    before: Seq<u32>,
    after: Seq<u32>,
) -> bool {
    exists|r: int, prefix: Seq<u32>, suffix: Seq<u32>|
        #![trigger rule_offsets[r], prefix + rule_syms.subrange(rule_offsets[r] as int, rule_offsets[r + 1] as int) + suffix]
        1 <= r < rule_lhs.len()
            && 0 <= rule_offsets[r] <= rule_offsets[r + 1] <= rule_syms.len()
            && before == prefix + seq![(cols as int + rule_lhs[r] as int) as u32] + suffix
            && after == prefix + rule_syms.subrange(rule_offsets[r] as int, rule_offsets[r + 1] as int) + suffix
}

/// Multi-step reflexive-transitive rightmost CFG derivation in `steps` steps.
pub(crate) open spec fn derives_rightmost(
    rule_lhs: Seq<u32>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    cols: usize,
    steps: nat,
    start_form: Seq<u32>,
    end_form: Seq<u32>,
) -> bool
    decreases steps,
{
    if steps == 0 {
        start_form == end_form
    } else {
        exists|mid: Seq<u32>|
            cfg_rightmost_step(rule_lhs, rule_offsets, rule_syms, cols, start_form, mid)
                && derives_rightmost(rule_lhs, rule_offsets, rule_syms, cols, (steps - 1) as nat, mid, end_form)
    }
}

/// Multi-step CFG derivation soundness for LR reductions:
/// if the current stack+remaining-input sentential form `stack_syms + rem`
/// derives `input` in `k` rightmost steps, and an LR `Reduce(r)` step pops
/// `rhs(r)` from `stack_syms` and pushes `Nt(rule_lhs[r])`, then the resulting
/// sentential form `prefix + [Nt(rule_lhs[r])] + rem` derives `input` in `k + 1`
/// rightmost steps. By induction over any accepting LR parse (ending at
/// `stack_syms = [Nt(start_nt)]`, `rem = []`), `seq![Nt(start_nt)]` derives `input`.
pub(crate) proof fn lemma_lr_reduce_extends_derivation(
    rule_lhs: Seq<u32>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    cols: usize,
    r: int,
    stack_syms: Seq<u32>,
    rem: Seq<u32>,
    input: Seq<u32>,
    k: nat,
)
    requires
        1 <= r < rule_lhs.len(),
        rule_offsets.len() == rule_lhs.len() + 1,
        0 <= rule_offsets[r] <= rule_offsets[r + 1] <= rule_syms.len(),
        ({
            let rhs = rule_syms.subrange(rule_offsets[r] as int, rule_offsets[r + 1] as int);
            rhs.len() <= stack_syms.len()
                && stack_syms.subrange(stack_syms.len() - rhs.len(), stack_syms.len() as int) =~= rhs
        }),
        derives_rightmost(rule_lhs, rule_offsets, rule_syms, cols, k, stack_syms + rem, input),
    ensures
        ({
            let rhs = rule_syms.subrange(rule_offsets[r] as int, rule_offsets[r + 1] as int);
            let prefix = stack_syms.subrange(0, stack_syms.len() - rhs.len());
            let new_form = prefix + seq![(cols as int + rule_lhs[r] as int) as u32] + rem;
            derives_rightmost(rule_lhs, rule_offsets, rule_syms, cols, k + 1, new_form, input)
        }),
{
    let rhs = rule_syms.subrange(rule_offsets[r] as int, rule_offsets[r + 1] as int);
    let prefix = stack_syms.subrange(0, stack_syms.len() - rhs.len());
    let new_form = prefix + seq![(cols as int + rule_lhs[r] as int) as u32] + rem;
    assert(stack_syms =~= prefix + rhs);
    assert(stack_syms + rem =~= prefix + rhs + rem);
    assert(cfg_rightmost_step(rule_lhs, rule_offsets, rule_syms, cols, new_form, stack_syms + rem));
}

/// Read bit `idx` from a little-endian `u64` bitset.
pub(crate) open spec fn bit_at(bits: Seq<u64>, idx: int) -> bool {
    ((bits[idx / 64] >> ((idx % 64) as u64)) & 1u64) != 0u64
}

/// Ghost dense `Seq<bool>` view of a bit-packed `u64` slice.
pub(crate) open spec fn bits_view(bits: Seq<u64>, len: usize) -> Seq<bool> {
    Seq::new(len as nat, |i: int| bit_at(bits, i))
}

proof fn lemma_zero_word_has_no_bits(w: u64)
    requires
        w == 0u64,
    ensures
        forall|b: u64| 0 <= b < 64 ==> ((w >> b) & 1u64) == 0u64,
{
    assert forall|b: u64| 0 <= b < 64 implies ((w >> b) & 1u64) == 0u64 by {
        assert(((0u64 >> b) & 1u64) == 0u64) by (bit_vector);
    };
}

#[inline(always)]
fn exec_bit_at(bits: &[u64], idx: usize) -> (res: bool)
    requires
        (idx / 64) < bits.len(),
    ensures
        res == bit_at(bits@, idx as int),
{
    ((bits[idx / 64] >> ((idx % 64) as u64)) & 1u64) != 0u64
}

/// Fast word-skipping check: returns `true` iff any bit in `[base, base + len)` is set.
#[verifier::loop_isolation(false)]
fn exec_range_any_bit(bits: &[u64], base: usize, len: usize) -> (res: bool)
    requires
        base + len <= usize::MAX,
        base + len <= bits.len() * 64,
    ensures
        res == (exists|k: int| 0 <= k < len && #[trigger] bit_at(bits@, base as int + k)),
{
    let mut i: usize = 0;
    while i < len
        invariant
            0 <= i <= len,
            forall|k: int| 0 <= k < i ==> !#[trigger] bit_at(bits@, base as int + k),
        decreases len - i,
    {
        let idx = base + i;
        if idx % 64 == 0 && len - i >= 64 {
            let w = bits[idx / 64];
            if w != 0u64 {
                let mut b: usize = 0;
                while b < 64
                    invariant
                        0 <= b <= 64,
                        forall|k: int| i <= k < i + b ==> !#[trigger] bit_at(bits@, base as int + k),
                    decreases 64 - b,
                {
                    if exec_bit_at(bits, idx + b) {
                        assert(bit_at(bits@, base as int + (i as int + b as int)));
                        return true;
                    }
                    b += 1;
                }
            } else {
                proof {
                    lemma_zero_word_has_no_bits(w);
                    assert forall|k: int| i <= k < i + 64 implies !#[trigger] bit_at(bits@, base as int + k) by {
                        assert((base as int + k) / 64 == (idx as int) / 64);
                        assert((base as int + k) % 64 == k - (i as int));
                    };
                }
            }
            i += 64;
        } else {
            if exec_bit_at(bits, idx) {
                assert(bit_at(bits@, base as int + i as int));
                return true;
            }
            i += 1;
        }
    }
    false
}

/// Compact 16-byte sparse provenance entry for a single `true` LR(1) item at `slot`.
///
/// - `slot`: `((state * n_items + (rule_offsets[rule] + rule + dot)) * cols + la) as u32`
///   (requires `total_slots <= u32::MAX`; `Lr::compile` refuses larger tables safely).
/// - `parent_idx`: O(1) index into the sorted `entries` slice (`0` for `Init`).
/// - `rank_kind`: `(rank << 2) | kind` (`0 = Init`, `1 = Advance`, `2 = Closure`;
///   rejects `rank >= (1 << 30)` safely).
/// - `rule_dot`: `((rule as u32) << 16) | (dot as u32)` (requires `rule, dot <= u16::MAX`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ProvEntry {
    pub(crate) slot: u32,
    pub(crate) parent_idx: u32,
    pub(crate) rank_kind: u32,
    pub(crate) rule_dot: u32,
}

pub(crate) open spec fn entry_kind(e: ProvEntry) -> u32 {
    e.rank_kind & 3u32
}

pub(crate) open spec fn entry_rank(e: ProvEntry) -> u32 {
    e.rank_kind >> 2u32
}

pub(crate) open spec fn entry_rule(e: ProvEntry) -> u32 {
    e.rule_dot >> 16u32
}

pub(crate) open spec fn entry_dot(e: ProvEntry) -> u32 {
    e.rule_dot & 0xFFFFu32
}

pub(crate) open spec fn entry_state(e: ProvEntry, n_items: usize, cols: usize) -> int {
    (e.slot as int) / ((n_items as int) * (cols as int))
}

pub(crate) open spec fn entry_la(e: ProvEntry, cols: usize) -> int {
    (e.slot as int) % (cols as int)
}

pub(crate) open spec fn entry_prov(entries: Seq<ProvEntry>, e: ProvEntry, n_items: usize, cols: usize) -> ItemProv {
    if entry_kind(e) == 0u32 {
        ItemProv::Init
    } else if entry_kind(e) == 1u32 {
        ItemProv::Advance { prev_state: entry_state(entries[e.parent_idx as int], n_items, cols) as u32 }
    } else if entry_kind(e) == 2u32 {
        let p = entries[e.parent_idx as int];
        ItemProv::Closure {
            parent_rule: entry_rule(p),
            parent_dot: entry_dot(p),
            parent_la: entry_la(p, cols) as u32,
        }
    } else {
        ItemProv::None
    }
}

/// Verifies a 1-to-1 bijection between `1` bits in `items_bits[0..total_slots)`
/// and the strictly-sorted `entries` slice, skipping zero `u64` words in O(1).
#[verifier::rlimit(30)]
#[verifier::loop_isolation(false)]
fn verify_sparse_entries_match_bits(
    items_bits: &[u64],
    entries: &[ProvEntry],
    total_slots: usize,
) -> (ok: bool)
    requires
        total_slots <= items_bits.len() * 64,
    ensures
        ok ==> (
            (forall|i: int, j: int| 0 <= i < j < entries@.len() ==> entries@[i].slot < entries@[j].slot)
            && (forall|i: int| 0 <= i < entries@.len() ==>
                (entries@[i].slot as int) < total_slots && bit_at(items_bits@, entries@[i].slot as int))
            && (forall|slot: int| 0 <= slot < total_slots && #[trigger] bit_at(items_bits@, slot) ==>
                exists|i: int| 0 <= i < entries@.len() && entries@[i].slot as int == slot)
        ),
{
    // 1. Check strict sortedness and upper bound on entries.
    let mut k: usize = 0;
    while k < entries.len()
        invariant
            0 <= k <= entries@.len(),
            forall|i: int| 0 <= i < k ==> (entries@[i].slot as int) < total_slots,
            forall|i: int, j: int| 0 <= i < j < k ==> entries@[i].slot < entries@[j].slot,
        decreases entries.len() - k,
    {
        if (entries[k].slot as usize) >= total_slots {
            return false;
        }
        if k > 0 && entries[k - 1].slot >= entries[k].slot {
            return false;
        }
        k += 1;
    }

    // 2. Linear word-skipping scan of items_bits matching against entries[ep].
    let mut ep: usize = 0;
    let mut slot: usize = 0;
    while slot < total_slots
        invariant
            0 <= slot <= total_slots,
            0 <= ep <= entries@.len(),
            forall|i: int| 0 <= i < ep ==> (entries@[i].slot as int) < slot && bit_at(items_bits@, entries@[i].slot as int),
            forall|i: int| ep <= i < entries@.len() ==> (entries@[i].slot as int) >= slot,
            forall|s: int| 0 <= s < slot && #[trigger] bit_at(items_bits@, s) ==>
                exists|i: int| 0 <= i < ep && entries@[i].slot as int == s,
        decreases total_slots - slot,
    {
        if slot % 64 == 0 && total_slots - slot >= 64 {
            let w = items_bits[slot / 64];
            if w == 0u64 {
                if ep < entries.len() && (entries[ep].slot as usize) < slot + 64 {
                    return false;
                }
                proof {
                    lemma_zero_word_has_no_bits(w);
                    assert forall|s: int| slot <= s < slot + 64 implies !#[trigger] bit_at(items_bits@, s) by {
                        assert(s / 64 == (slot as int) / 64);
                        assert(s % 64 == s - (slot as int));
                    };
                }
                slot += 64;
                continue;
            }
        }
        if exec_bit_at(items_bits, slot) {
            if ep >= entries.len() || (entries[ep].slot as usize) != slot {
                return false;
            }
            assert(entries@[ep as int].slot as int == slot);
            ep += 1;
        } else {
            if ep < entries.len() && (entries[ep].slot as usize) == slot {
                return false;
            }
        }
        slot += 1;
    }
    ep == entries.len()
}

proof fn lemma_rule_offsets_mono(rule_offsets: Seq<usize>, n_rules: usize, a: int, b: int)
    requires
        rule_offsets.len() == n_rules + 1,
        forall|k: int| 0 <= k < n_rules ==> #[trigger] rule_offsets[k] <= rule_offsets[k + 1],
        0 <= a <= b <= n_rules,
    ensures
        rule_offsets[a] <= rule_offsets[b],
    decreases b - a,
{
    if a < b {
        lemma_rule_offsets_mono(rule_offsets, n_rules, a, b - 1);
    }
}

/// The dense slot `(s * n_items + id) * cols + la` decodes back to `(s, id, la)`.
proof fn lemma_slot_decode(n_items: int, cols: int, s: int, id: int, la: int)
    requires
        n_items >= 1 && cols >= 1 && 0 <= s && 0 <= id < n_items && 0 <= la < cols,
    ensures
        ((s * n_items + id) * cols + la) / cols == s * n_items + id,
        ((s * n_items + id) * cols + la) % cols == la,
        (((s * n_items + id) * cols + la) / cols) % n_items == id,
        (((s * n_items + id) * cols + la) / cols) / n_items == s,
        ((s * n_items + id) * cols + la) / (n_items * cols) == s,
{
    let slot = (s * n_items + id) * cols + la;
    vstd::arithmetic::div_mod::lemma_fundamental_div_mod_converse(slot, cols, s * n_items + id, la);
    let q = slot / cols;
    vstd::arithmetic::div_mod::lemma_fundamental_div_mod_converse(q, n_items, s, id);
    assert(n_items * cols >= 1) by (nonlinear_arith) requires n_items >= 1, cols >= 1;
    assert(0 <= id * cols + la < n_items * cols) by (nonlinear_arith)
        requires id < n_items, la < cols, cols >= 1, n_items >= 1, 0 <= id, 0 <= la;
    assert(slot == s * (n_items * cols) + (id * cols + la)) by (nonlinear_arith)
        requires slot == (s * n_items + id) * cols + la;
    vstd::arithmetic::div_mod::lemma_fundamental_div_mod_converse(slot, n_items * cols, s, id * cols + la);
}

/// The slots of items `[id_lo, id_hi)` in state `s` decode into that range.
proof fn lemma_slot_in_state_range(n_items: int, cols: int, s: int, id_lo: int, id_hi: int, slot: int)
    requires
        n_items >= 1 && cols >= 1 && 0 <= s && 0 <= id_lo <= id_hi <= n_items,
        (s * n_items + id_lo) * cols <= slot,
        slot < (s * n_items + id_hi) * cols,
    ensures
        slot / (n_items * cols) == s,
        id_lo <= (slot / cols) % n_items < id_hi,
        (slot / cols) / n_items == s,
        0 <= slot % cols < cols,
{
    assert((s * n_items + id_hi) * cols == (s * n_items + id_lo) * cols + (id_hi - id_lo) * cols) by (nonlinear_arith);
    let j = slot - (s * n_items + id_lo) * cols;
    assert(j == slot - (s * n_items + id_lo) * cols);
    assert(0 <= slot - (s * n_items + id_lo) * cols < (id_hi - id_lo) * cols) by (nonlinear_arith)
        requires slot >= (s * n_items + id_lo) * cols, slot < (s * n_items + id_hi) * cols,
            (s * n_items + id_hi) * cols == (s * n_items + id_lo) * cols + (id_hi - id_lo) * cols,
            (s * n_items + id_lo) * cols >= 0;
    let t = j / cols;
    let u = j % cols;
    vstd::arithmetic::div_mod::lemma_fundamental_div_mod(j, cols);
    vstd::arithmetic::div_mod::lemma_mod_bound(j, cols);
    assert(cols * t <= j) by (nonlinear_arith) requires j == cols * t + u, 0 <= u;
    assert(t < id_hi - id_lo) by (nonlinear_arith)
        requires cols * t <= j, j < (id_hi - id_lo) * cols, cols >= 1, t >= 0, id_hi - id_lo >= 0;
    assert(slot == (s * n_items + (id_lo + t)) * cols + u) by (nonlinear_arith)
        requires slot == (s * n_items + id_lo) * cols + j, j == cols * t + u;
    lemma_slot_decode(n_items, cols, s, id_lo + t, u);
}

// ---------------------------------------------------------------------------
// Per-state CSR item storage
//
// A state's items are rows, one per `(rule, dot)` that has a nonempty
// lookahead set: `row_offsets[s]..row_offsets[s + 1]` are the rows of state
// `s`, `row_item_ids[k]` is the row's item id (strictly ascending within a
// state, so an item has at most one row) and `row_la_words[k * words..(k +
// 1) * words]` is its lookahead bitset, `words = cols.div_ceil(64)`. An item
// without lookaheads has no row. `csr_dense_view` is the dense
// `item_slot`-indexed bitset the specs speak of, and `lemma_csr_dense_view_get`
// is the bridge between the two.
// ---------------------------------------------------------------------------

/// Lookahead `la` of row `k` is set.
pub(crate) open spec fn csr_la_has(row_la_words: Seq<u64>, words: int, k: int, la: int) -> bool {
    ((row_la_words[k * words + la / 64] >> ((la % 64) as u64)) & 1u64) != 0u64
}

/// Row `k` holds some lookahead below `cols`.
pub(crate) open spec fn csr_row_nonempty(row_la_words: Seq<u64>, words: int, cols: int, k: int) -> bool {
    exists|la: int| 0 <= la < cols && csr_la_has(row_la_words, words, k, la)
}

/// Row `k` belongs to state `s`.
pub(crate) open spec fn csr_in_range(row_offsets: Seq<u32>, s: int, k: int) -> bool {
    row_offsets[s] <= k < row_offsets[s + 1]
}

/// The row offsets and ids are a well-formed CSR over `n_states` states:
/// each state's rows are a contiguous, strictly ascending run of item ids.
pub(crate) open spec fn csr_rows_ok(row_offsets: Seq<u32>, row_item_ids: Seq<u32>, n_states: usize, n_items: usize) -> bool {
    n_states >= 1
        && n_items >= 1
        && row_offsets.len() == n_states + 1
        && row_offsets[0] == 0u32
        && (row_offsets[n_states as int] as int) == row_item_ids.len()
        && (forall|s: int| 0 <= s < n_states ==> #[trigger] row_offsets[s] <= row_offsets[s + 1])
        && (forall|k: int| 0 <= k < row_item_ids.len() ==> (row_item_ids[k] as int) < n_items)
        && (forall|s: int, a: int, b: int|
            #![trigger csr_in_range(row_offsets, s, a), csr_in_range(row_offsets, s, b)]
            0 <= s < n_states && csr_in_range(row_offsets, s, a) && csr_in_range(row_offsets, s, b) && a < b
                ==> row_item_ids[a] < row_item_ids[b])
}

/// The lookahead bitsets fit the rows (`words` words each, covering `cols`)
/// and no row is empty.
pub(crate) open spec fn csr_layout_ok(
    row_offsets: Seq<u32>,
    row_item_ids: Seq<u32>,
    row_la_words: Seq<u64>,
    n_states: usize,
    n_items: usize,
    cols: usize,
    words: usize,
) -> bool {
    csr_rows_ok(row_offsets, row_item_ids, n_states, n_items)
        && cols >= 1
        && words >= 1
        && (cols as int) <= (words as int) * 64
        && row_la_words.len() == row_item_ids.len() * (words as int)
        && (forall|k: int| 0 <= k < row_item_ids.len() ==>
            #[trigger] csr_row_nonempty(row_la_words, words as int, cols as int, k))
}

pub(crate) open spec fn csr_row_index_entry_ok(
    row_offsets: Seq<u32>,
    row_item_ids: Seq<u32>,
    row_index: Seq<u32>,
    n_states: usize,
    n_items: usize,
    s: int,
    item_id: int,
) -> bool {
    0 <= s * (n_items as int) + item_id < row_index.len()
        && match row_index[s * (n_items as int) + item_id] {
            k if k == u32::MAX => !csr_core_has(row_offsets, row_item_ids, n_states, s, item_id),
            k => (k as int) < row_item_ids.len()
                && csr_in_range(row_offsets, s, k as int) && row_item_ids[k as int] == item_id,
        }
}

pub(crate) open spec fn csr_row_index_ok(
    row_offsets: Seq<u32>,
    row_item_ids: Seq<u32>,
    row_index: Seq<u32>,
    n_states: usize,
    n_items: usize,
) -> bool {
    row_index.len() == n_states * n_items
        && forall|s: int, item_id: int| 0 <= s < n_states && 0 <= item_id < n_items ==>
            #[trigger] csr_row_index_entry_ok(row_offsets, row_item_ids, row_index, n_states, n_items, s, item_id)
}

/// State `s` holds item `item_id` with lookahead `la`.
pub(crate) open spec fn csr_has(
    row_offsets: Seq<u32>,
    row_item_ids: Seq<u32>,
    row_la_words: Seq<u64>,
    words: usize,
    n_states: usize,
    s: int,
    item_id: int,
    la: int,
) -> bool {
    exists|k: int|
        0 <= s < n_states && csr_in_range(row_offsets, s, k)
            && row_item_ids[k] == item_id && csr_la_has(row_la_words, words as int, k, la)
}

/// State `s` holds item `item_id` with some lookahead: it has a row.
pub(crate) open spec fn csr_core_has(
    row_offsets: Seq<u32>,
    row_item_ids: Seq<u32>,
    n_states: usize,
    s: int,
    item_id: int,
) -> bool {
    exists|k: int| 0 <= s < n_states && csr_in_range(row_offsets, s, k) && row_item_ids[k] == item_id
}

/// The dense `item_slot`-indexed bitset of the items the CSR stores.
pub(crate) closed spec fn csr_dense_view(
    row_offsets: Seq<u32>,
    row_item_ids: Seq<u32>,
    row_la_words: Seq<u64>,
    n_states: usize,
    n_items: usize,
    cols: usize,
    words: usize,
) -> Seq<bool> {
    Seq::new((n_states * n_items * cols) as nat, |slot: int|
        csr_has(
            row_offsets,
            row_item_ids,
            row_la_words,
            words,
            n_states,
            slot / ((n_items as int) * (cols as int)),
            (slot / (cols as int)) % (n_items as int),
            slot % (cols as int),
        ))
}

/// The dense view at `item_slot(s, item_id, la)` is `csr_has(s, item_id, la)`.
proof fn lemma_csr_dense_view_get(
    row_offsets: Seq<u32>,
    row_item_ids: Seq<u32>,
    row_la_words: Seq<u64>,
    n_states: usize,
    n_items: usize,
    cols: usize,
    words: usize,
    s: int,
    item_id: int,
    la: int,
)
    requires
        n_states >= 1 && n_items >= 1 && cols >= 1 && 0 <= s < n_states && 0 <= item_id < n_items
            && 0 <= la < cols,
    ensures
        csr_dense_view(row_offsets, row_item_ids, row_la_words, n_states, n_items, cols, words)
            [item_slot(s, item_id, la, n_items, cols)]
            == csr_has(row_offsets, row_item_ids, row_la_words, words, n_states, s, item_id, la),
{
    reveal(csr_dense_view);
    lemma_slot_decode(n_items as int, cols as int, s, item_id, la);
    assert(item_slot(s, item_id, la, n_items, cols) < (n_states * n_items * cols) as int) by (nonlinear_arith)
        requires 0 <= s < n_states, 0 <= item_id < n_items, 0 <= la < cols, n_items >= 1, cols >= 1;
}

/// A row holds some lookahead, and every item it holds is in range.
#[verifier::rlimit(100)]
proof fn lemma_csr_core_has_la(
    row_offsets: Seq<u32>,
    row_item_ids: Seq<u32>,
    row_la_words: Seq<u64>,
    n_states: usize,
    n_items: usize,
    cols: usize,
    words: usize,
    s: int,
    item_id: int,
)
    requires
        csr_layout_ok(row_offsets, row_item_ids, row_la_words, n_states, n_items, cols, words),
        0 <= s < n_states,
        csr_core_has(row_offsets, row_item_ids, n_states, s, item_id),
    ensures
        0 <= item_id < n_items
            && exists|la: int| 0 <= la < cols && csr_has(row_offsets, row_item_ids, row_la_words, words, n_states, s, item_id, la),
{
    assert(csr_rows_ok(row_offsets, row_item_ids, n_states, n_items));
    let k = choose|k: int| 0 <= s < n_states && csr_in_range(row_offsets, s, k) && row_item_ids[k] == item_id;
    lemma_u32_offsets_mono(row_offsets, n_states as int, s + 1, n_states as int);
    assert(0 <= k < row_item_ids.len());
    assert(csr_row_nonempty(row_la_words, words as int, cols as int, k));
    let la = choose|la: int| 0 <= la < cols && csr_la_has(row_la_words, words as int, k, la);
    assert(csr_has(row_offsets, row_item_ids, row_la_words, words, n_states, s, item_id, la));
}

#[verifier::rlimit(100)]
proof fn lemma_csr_has_core(
    row_offsets: Seq<u32>,
    row_item_ids: Seq<u32>,
    row_la_words: Seq<u64>,
    words: usize,
    n_states: usize,
    n_items: usize,
    s: int,
    item_id: int,
    la: int,
)
    requires
        csr_rows_ok(row_offsets, row_item_ids, n_states, n_items),
        csr_has(row_offsets, row_item_ids, row_la_words, words, n_states, s, item_id, la),
    ensures
        0 <= s < n_states && 0 <= item_id < n_items && csr_core_has(row_offsets, row_item_ids, n_states, s, item_id),
{
    csr_has(row_offsets, row_item_ids, row_la_words, words, n_states, s, item_id, la);
    csr_rows_ok(row_offsets, row_item_ids, n_states, n_items);
    let k = choose|k: int| 0 <= s < n_states && csr_in_range(row_offsets, s, k) && row_item_ids[k] == item_id && csr_la_has(row_la_words, words as int, k, la);
    lemma_u32_offsets_mono(row_offsets, n_states as int, s + 1, n_states as int);
    assert(0 <= k < row_item_ids.len());
}

/// At most one `(rule, dot)` pair names an item id.
#[verifier::rlimit(30)]
proof fn lemma_item_id_unique(rule_offsets: Seq<usize>, r1: int, d1: int, r2: int, d2: int)
    requires
        rule_offsets.len() >= 2,
        forall|k: int| 0 <= k < rule_offsets.len() - 1 ==> #[trigger] rule_offsets[k] <= rule_offsets[k + 1],
        0 <= r1 < r2 < rule_offsets.len() - 1,
        0 <= d1 <= (rule_offsets[r1 + 1] as int) - (rule_offsets[r1] as int),
        0 <= d2,
        (rule_offsets[r1] as int) + r1 + d1 == (rule_offsets[r2] as int) + r2 + d2,
    ensures
        false,
{
    lemma_usize_offsets_mono(rule_offsets, r1 + 1, r2);
    assert((rule_offsets[r2] as int) + r2 + d2 >= (rule_offsets[r1] as int) + d1 + r1 + 1 + d2) by (nonlinear_arith)
        requires
            (rule_offsets[r2] as int) >= (rule_offsets[r1 + 1] as int),
            (rule_offsets[r1 + 1] as int) >= (rule_offsets[r1] as int) + d1,
            r2 >= r1 + 1;
    assert(false);
}

/// `item_id` names `(rule_offsets[r] + r + dot)`.
pub(crate) open spec fn item_id_decodes_to(rule_offsets: Seq<usize>, r: int, dot: int, item_id: int) -> bool {
    0 <= r < rule_offsets.len() - 1
        && 0 <= dot <= (rule_offsets[r + 1] as int) - (rule_offsets[r] as int)
        && (rule_offsets[r] as int) + r + dot == item_id
}

proof fn lemma_item_id_decode_unique(rule_offsets: Seq<usize>, r1: int, d1: int, r2: int, d2: int, item_id: int)
    requires
        rule_offsets.len() >= 2,
        forall|k: int| 0 <= k < rule_offsets.len() - 1 ==> #[trigger] rule_offsets[k] <= rule_offsets[k + 1],
        item_id_decodes_to(rule_offsets, r1, d1, item_id),
        item_id_decodes_to(rule_offsets, r2, d2, item_id),
    ensures
        r1 == r2 && d1 == d2,
{
    if r1 < r2 {
        lemma_item_id_unique(rule_offsets, r1, d1, r2, d2);
    } else if r2 < r1 {
        lemma_item_id_unique(rule_offsets, r2, d2, r1, d1);
    }
}

/// Adjacent sortedness on `[a, b)` is sortedness.
proof fn lemma_adjacent_sorted(row_item_ids: Seq<u32>, a: int, b: int, i: int, j: int)
    requires
        forall|k: int| #![trigger row_item_ids[k], row_item_ids[k + 1]] a <= k && k < b - 1 ==> row_item_ids[k] < row_item_ids[k + 1],
        a <= i <= j < b,
    ensures
        row_item_ids[i] <= row_item_ids[j],
        i < j ==> row_item_ids[i] < row_item_ids[j],
    decreases j - i,
{
    if i < j {
        lemma_adjacent_sorted(row_item_ids, a, b, i + 1, j);
    }
}

/// Bit `la` of row `k`.
#[inline(always)]
fn exec_csr_la_at(row_la_words: &[u64], words: usize, k: usize, la: usize) -> (res: bool)
    requires
        words >= 1,
        la < words * 64,
        (k + 1) * words <= row_la_words.len(),
    ensures
        res == csr_la_has(row_la_words@, words as int, k as int, la as int),
{
    proof {
        lemma_csr_row_word_index(words as int, k as int, la as int, row_la_words.len() as int);
    }
    ((row_la_words[k * words + la / 64] >> ((la % 64) as u64)) & 1u64) != 0u64
}

/// The word index of bit `la` in row `k` lies inside storage of `len` words
/// holding `k + 1` full rows.
#[verifier::rlimit(30)]
proof fn lemma_csr_row_word_index(words: int, k: int, la: int, len: int)
    requires
        words >= 1 && k >= 0 && la >= 0 && la < words * 64 && (k + 1) * words <= len,
    ensures
        0 <= k * words + la / 64 < len,
{
    vstd::arithmetic::div_mod::lemma_fundamental_div_mod(la, 64);
    vstd::arithmetic::div_mod::lemma_mod_bound(la, 64);
    assert(la / 64 < words) by (nonlinear_arith)
        requires la == 64 * (la / 64) + la % 64, 0 <= la % 64, la < words * 64, words >= 1;
    assert(k * words + la / 64 < len) by (nonlinear_arith)
        requires la / 64 < words, (k + 1) * words <= len, k >= 0, words >= 1, la / 64 >= 0;
}

/// Whether row `k` holds any lookahead below `cols`, in `O(words)` plus the
/// bits of its first nonzero word.
#[verifier::loop_isolation(false)]
fn exec_csr_row_any_la(row_la_words: &[u64], words: usize, k: usize, cols: usize) -> (res: bool)
    requires
        words >= 1,
        cols >= 1,
        cols <= words * 64,
        (k + 1) * words <= row_la_words.len(),
    ensures
        res ==> csr_row_nonempty(row_la_words@, words as int, cols as int, k as int),
{
    let mut la: usize = 0;
    while la < cols
        invariant
            0 <= la <= cols,
            words >= 1,
            forall|l: int| 0 <= l < la ==> !#[trigger] csr_la_has(row_la_words@, words as int, k as int, l),
        decreases cols - la,
    {
        if la % 64 == 0 && cols - la >= 64 {
            proof { lemma_csr_row_word_index(words as int, k as int, la as int, row_la_words.len() as int); }
            let w = row_la_words[k * words + la / 64];
            if w == 0u64 {
                proof {
                    lemma_zero_word_has_no_bits(w);
                    assert forall|b: int| 0 <= b < 64 implies !#[trigger] csr_la_has(row_la_words@, words as int, k as int, (la as int) + b) by {
                        assert(row_la_words@.len() > 0);
                        assert(((la as int) + b) / 64 == (la as int) / 64);
                        assert(((la as int) + b) % 64 == b);
                        assert((w >> (b as u64)) & 1u64 == 0u64);
                    };
                }
                la += 64;
                continue;
            }
            let mut b: usize = 0;
            while b < 64
                invariant
                    0 <= b <= 64,
                    forall|l: int| 0 <= l < (la as int) + b ==> !#[trigger] csr_la_has(row_la_words@, words as int, k as int, l),
                decreases 64 - b,
            {
                if exec_csr_la_at(row_la_words, words, k, la + b) {
                    return true;
                }
                b += 1;
            }
            la += 64;
            continue;
        }
        if exec_csr_la_at(row_la_words, words, k, la) {
            return true;
        }
        la += 1;
    }
    false
}

/// The row of item `item_id` in state `s`, by binary search.
#[verifier::rlimit(40)]
fn exec_csr_find_row(
    row_offsets: &[u32],
    row_item_ids: &[u32],
    s: usize,
    item_id: usize,
    n_states: usize,
    n_items: usize,
) -> (res: Option<usize>)
    requires
        s < n_states,
        item_id < n_items,
        csr_rows_ok(row_offsets@, row_item_ids@, n_states, n_items),
    ensures
        match res {
            Some(k) => row_offsets@[s as int] <= k < row_offsets@[s as int + 1] && (row_item_ids@[k as int] as int) == item_id as int,
            None => !csr_core_has(row_offsets@, row_item_ids@, n_states, s as int, item_id as int),
        },
{
    let off_lo = row_offsets[s] as usize;
    let off_hi = row_offsets[s + 1] as usize;
    assert(row_offsets@.len() == n_states + 1);
    assert((row_offsets@[n_states as int] as int) == row_item_ids@.len());
    assert((row_offsets@[s as int + 1] as int) <= (row_offsets@[n_states as int] as int)) by {
        lemma_u32_offsets_mono(row_offsets@, n_states as int, s as int + 1, n_states as int);
    };
    proof {
        assert forall|a: int, b: int| off_lo <= a && a < b && b < off_hi implies row_item_ids@[a] < row_item_ids@[b] by {
            assert(csr_in_range(row_offsets@, s as int, a));
            assert(csr_in_range(row_offsets@, s as int, b));
        };
    }
    let mut lo: usize = off_lo;
    let mut hi: usize = off_hi;
    while lo < hi
        invariant
            off_lo <= lo <= hi <= off_hi,
            off_lo == (row_offsets@[s as int] as int) as usize,
            off_hi == (row_offsets@[s as int + 1] as int) as usize,
            off_hi <= row_item_ids@.len(),
            forall|k: int| off_lo <= k < lo ==> (row_item_ids@[k] as int) < item_id as int,
            forall|k: int| hi <= k < off_hi ==> (row_item_ids@[k] as int) >= item_id as int,
            forall|a: int, b: int| off_lo <= a && a < b && b < off_hi ==> row_item_ids@[a] < row_item_ids@[b],
        decreases hi - lo,
    {
        let mid = lo + (hi - lo) / 2;
        assert(mid < off_hi);
        if (row_item_ids[mid] as usize) < item_id {
            assert forall|k: int| off_lo <= k < mid + 1 implies (row_item_ids@[k] as int) < item_id as int by {
                if k < mid {
                    assert(row_item_ids@[k] < row_item_ids@[mid as int]);
                }
            };
            lo = mid + 1;
        } else {
            assert forall|k: int| mid <= k < off_hi implies (row_item_ids@[k] as int) >= item_id as int by {
                if k > mid {
                    assert(row_item_ids@[mid as int] < row_item_ids@[k]);
                }
            };
            hi = mid;
        }
    }
    if lo < off_hi && (row_item_ids[lo] as usize) == item_id {
        Some(lo)
    } else {
        proof {
            assert(lo == hi);
            if lo < off_hi {
                assert((row_item_ids@[lo as int] as int) > item_id as int);
            }
            assert forall|k: int| off_lo <= k < off_hi implies (row_item_ids@[k] as int) != item_id as int by {
                if k < lo {
                    assert((row_item_ids@[k] as int) < item_id as int);
                } else {
                    assert((row_item_ids@[k] as int) >= item_id as int);
                    if k == lo {
                        assert(lo == off_hi || (row_item_ids@[lo as int] as int) != item_id as int);
                    } else {
                        assert(lo < off_hi);
                        assert(csr_in_range(row_offsets@, s as int, lo as int));
                        assert(csr_in_range(row_offsets@, s as int, k));
                        assert(row_item_ids@[lo as int] < row_item_ids@[k]);
                    }
                }
            };
        }
        None
    }
}

#[verifier::rlimit(80)]
proof fn lemma_csr_no_row_from_cursor(
    row_offsets: Seq<u32>,
    row_item_ids: Seq<u32>,
    n_states: usize,
    n_items: usize,
    s: int,
    item_id: int,
    k: int,
)
    requires
        csr_rows_ok(row_offsets, row_item_ids, n_states, n_items),
        0 <= s < n_states,
        0 <= item_id < n_items,
        row_offsets[s] <= k <= row_offsets[s + 1],
        forall|j: int| row_offsets[s] <= j < k ==>
            j < row_item_ids.len() && (row_item_ids[j] as int) < item_id,
        k == row_offsets[s + 1] || (k < row_item_ids.len() && (row_item_ids[k] as int) > item_id),
    ensures
        !csr_core_has(row_offsets, row_item_ids, n_states, s, item_id),
{
    lemma_u32_offsets_mono(row_offsets, n_states as int, s + 1, n_states as int);
    assert forall|j: int| csr_in_range(row_offsets, s, j) implies (row_item_ids[j] as int) != item_id by {
        assert(0 <= j < row_item_ids.len());
        if j < k {
            assert((row_item_ids[j] as int) < item_id);
        } else {
            assert(k < row_offsets[s + 1]);
            assert((row_item_ids[k] as int) > item_id);
            if j == k {
                assert((row_item_ids[j] as int) > item_id);
            } else {
                assert(csr_in_range(row_offsets, s, k));
                assert(row_item_ids[k] < row_item_ids[j]);
                assert((row_item_ids[j] as int) > item_id);
            }
        }
    };
    if csr_core_has(row_offsets, row_item_ids, n_states, s, item_id) {
        let j = choose|j: int| 0 <= s < n_states && csr_in_range(row_offsets, s, j) && row_item_ids[j] == item_id;
        assert((row_item_ids[j] as int) != item_id);
    }
}

#[verifier::rlimit(240)]
#[verifier::loop_isolation(false)]
fn verify_csr_row_index(
    row_offsets: &[u32],
    row_item_ids: &[u32],
    row_index: &[u32],
    n_states: usize,
    n_items: usize,
) -> (ok: bool)
    requires
        csr_rows_ok(row_offsets@, row_item_ids@, n_states, n_items),
        row_index@.len() == n_states * n_items,
        (n_states as int) * (n_items as int) <= usize::MAX as int,
    ensures
        ok ==> csr_row_index_ok(row_offsets@, row_item_ids@, row_index@, n_states, n_items),
{
    let mut s = 0usize;
    while s < n_states
        invariant
            0 <= s <= n_states,
            csr_rows_ok(row_offsets@, row_item_ids@, n_states, n_items),
            row_index@.len() == n_states * n_items,
            (n_states as int) * (n_items as int) <= usize::MAX as int,
            forall|si: int, id: int| 0 <= si < s && 0 <= id < n_items ==>
                #[trigger] csr_row_index_entry_ok(row_offsets@, row_item_ids@, row_index@, n_states, n_items, si, id),
        decreases n_states - s,
    {
        let off_lo = row_offsets[s] as usize;
        let off_hi = row_offsets[s + 1] as usize;
        proof {
            lemma_u32_offsets_mono(row_offsets@, n_states as int, s as int + 1, n_states as int);
        }
        let mut k = off_lo;
        let mut item_id = 0usize;
        while item_id < n_items
            invariant
                0 <= item_id <= n_items,
                0 <= s < n_states,
                off_lo <= k <= off_hi,
                off_hi <= row_item_ids@.len(),
                csr_rows_ok(row_offsets@, row_item_ids@, n_states, n_items),
                row_index@.len() == n_states * n_items,
                forall|j: int| off_lo <= j < k ==>
                    j < row_item_ids@.len() && (row_item_ids@[j] as int) < item_id as int,
                forall|id: int| 0 <= id < item_id ==>
                    #[trigger] csr_row_index_entry_ok(row_offsets@, row_item_ids@, row_index@, n_states, n_items, s as int, id),
            decreases n_items - item_id,
        {
            proof {
                assert((s as int) * (n_items as int) + item_id < (n_states as int) * (n_items as int)) by (nonlinear_arith)
                    requires s < n_states, item_id < n_items;
            }
            let encoded = row_index[s * n_items + item_id];
            if k < off_hi {
                let row_id = row_item_ids[k] as usize;
                if row_id < item_id {
                    return false;
                }
                if row_id == item_id {
                    if encoded == u32::MAX || encoded as usize != k {
                        return false;
                    }
                    proof {
                        assert(row_index@[(s as int) * (n_items as int) + item_id] == encoded);
                        assert((k as int) < row_item_ids@.len());
                        assert(csr_in_range(row_offsets@, s as int, k as int));
                        assert(row_item_ids@[k as int] == item_id as u32);
                        assert(csr_row_index_entry_ok(row_offsets@, row_item_ids@, row_index@, n_states, n_items, s as int, item_id as int));
                    }
                    k += 1;
                } else {
                    if encoded != u32::MAX {
                        return false;
                    }
                    proof {
                        lemma_csr_no_row_from_cursor(row_offsets@, row_item_ids@, n_states, n_items, s as int, item_id as int, k as int);
                        assert(row_index@[(s as int) * (n_items as int) + item_id] == encoded);
                        assert(csr_row_index_entry_ok(row_offsets@, row_item_ids@, row_index@, n_states, n_items, s as int, item_id as int));
                    }
                }
            } else {
                if encoded != u32::MAX {
                    return false;
                }
                proof {
                    lemma_csr_no_row_from_cursor(row_offsets@, row_item_ids@, n_states, n_items, s as int, item_id as int, k as int);
                    assert(row_index@[(s as int) * (n_items as int) + item_id] == encoded);
                    assert(csr_row_index_entry_ok(row_offsets@, row_item_ids@, row_index@, n_states, n_items, s as int, item_id as int));
                }
            }
            item_id += 1;
        }
        if k != off_hi {
            return false;
        }
        proof {
            assert forall|si: int, id: int| 0 <= si < s + 1 && 0 <= id < n_items implies
                #[trigger] csr_row_index_entry_ok(row_offsets@, row_item_ids@, row_index@, n_states, n_items, si, id) by {
                if si == s as int {
                    assert(0 <= id < item_id);
                }
            };
        }
        s += 1;
    }
    true
}

#[allow(clippy::too_many_arguments)]
#[verifier::rlimit(80)]
fn exec_csr_item_at(
    row_offsets: &[u32],
    row_item_ids: &[u32],
    row_index: &[u32],
    row_la_words: &[u64],
    words: usize,
    s: usize,
    item_id: usize,
    la: usize,
    n_states: usize,
    n_items: usize,
    cols: usize,
) -> (res: bool)
    requires
        csr_layout_ok(row_offsets@, row_item_ids@, row_la_words@, n_states, n_items, cols, words),
        csr_row_index_ok(row_offsets@, row_item_ids@, row_index@, n_states, n_items),
        (n_states as int) * (n_items as int) <= usize::MAX as int,
        s < n_states,
        item_id < n_items,
        la < cols,
    ensures
        res == csr_dense_view(row_offsets@, row_item_ids@, row_la_words@, n_states, n_items, cols, words)
            [item_slot(s as int, item_id as int, la as int, n_items, cols)],
{
    proof {
        assert((n_states as int) * (n_items as int) <= usize::MAX as int);
        assert((s as int) * (n_items as int) + item_id < (n_states as int) * (n_items as int)) by (nonlinear_arith)
            requires s < n_states, item_id < n_items;
    }
    let encoded = row_index[s * n_items + item_id];
    let found = if encoded == u32::MAX { None } else { Some(encoded as usize) };
    proof {
        assert(csr_row_index_entry_ok(row_offsets@, row_item_ids@, row_index@, n_states, n_items, s as int, item_id as int));
        assert(row_index@[(s as int) * (n_items as int) + item_id] == encoded);
        assert(match found {
            Some(k) => (k as int) < row_item_ids@.len()
                && csr_in_range(row_offsets@, s as int, k as int) && row_item_ids@[k as int] == item_id as u32,
            None => !csr_core_has(row_offsets@, row_item_ids@, n_states, s as int, item_id as int),
        });
    }
    match found {
        Some(k) => {
            proof {
                lemma_csr_dense_view_get(row_offsets@, row_item_ids@, row_la_words@, n_states, n_items, cols, words, s as int, item_id as int, la as int);
                lemma_u32_offsets_mono(row_offsets@, n_states as int, s as int + 1, n_states as int);
                assert((k + 1) * words <= row_la_words.len()) by (nonlinear_arith)
                    requires
                        row_offsets@[s as int] <= k < row_offsets@[s as int + 1],
                        (row_offsets@[s as int + 1] as int) <= (row_offsets@[n_states as int] as int),
                        (row_offsets@[n_states as int] as int) == row_item_ids@.len(),
                        row_la_words@.len() == row_item_ids@.len() * words,
                        words >= 1;
            }
            let res = exec_csr_la_at(row_la_words, words, k, la);
            proof {
                if res {
                    assert(csr_in_range(row_offsets@, s as int, k as int));
                    assert(csr_has(row_offsets@, row_item_ids@, row_la_words@, words, n_states, s as int, item_id as int, la as int));
                }
                if csr_has(row_offsets@, row_item_ids@, row_la_words@, words, n_states, s as int, item_id as int, la as int) {
                    let k2 = choose|k2: int| 0 <= s < n_states && csr_in_range(row_offsets@, s as int, k2)
                        && row_item_ids@[k2] == item_id as u32 && csr_la_has(row_la_words@, words as int, k2, la as int);
                    assert(csr_in_range(row_offsets@, s as int, k as int));
                    if k2 < k {
                        assert(row_item_ids@[k2] < row_item_ids@[k as int]);
                    } else if k < k2 {
                        assert(row_item_ids@[k as int] < row_item_ids@[k2]);
                    }
                    assert(k2 == k);
                    assert(res);
                }
                assert(res == csr_has(row_offsets@, row_item_ids@, row_la_words@, words, n_states, s as int, item_id as int, la as int));
            }
            res
        }
        None => {
            proof {
                lemma_csr_dense_view_get(row_offsets@, row_item_ids@, row_la_words@, n_states, n_items, cols, words, s as int, item_id as int, la as int);
                if csr_has(row_offsets@, row_item_ids@, row_la_words@, words, n_states, s as int, item_id as int, la as int) {
                    lemma_csr_has_core(row_offsets@, row_item_ids@, row_la_words@, words, n_states, n_items, s as int, item_id as int, la as int);
                }
            }
            false
        }
    }
}

#[allow(clippy::too_many_arguments)]
#[verifier::rlimit(200)]
fn exec_csr_slot_at(
    row_offsets: &[u32],
    row_item_ids: &[u32],
    row_index: &[u32],
    row_la_words: &[u64],
    words: usize,
    slot: usize,
    n_states: usize,
    n_items: usize,
    cols: usize,
) -> (res: bool)
    requires
        csr_layout_ok(row_offsets@, row_item_ids@, row_la_words@, n_states, n_items, cols, words),
        csr_row_index_ok(row_offsets@, row_item_ids@, row_index@, n_states, n_items),
        (n_states as int) * (n_items as int) <= usize::MAX as int,
        (n_items as int) * (cols as int) <= usize::MAX as int,
        slot < n_states * n_items * cols,
    ensures
        res == csr_dense_view(row_offsets@, row_item_ids@, row_la_words@, n_states, n_items, cols, words)[slot as int],
{
    assert(csr_layout_ok(row_offsets@, row_item_ids@, row_la_words@, n_states, n_items, cols, words));
    assert(n_states >= 1 && n_items >= 1 && cols >= 1);
    assert((n_items as int) * (cols as int) >= 1) by (nonlinear_arith)
        requires n_items >= 1 && cols >= 1;
    assert((n_items as int) * (cols as int) <= usize::MAX as int);
    let ic = n_items * cols;
    let s = slot / ic;
    let item_id = (slot / cols) % n_items;
    let la = slot % cols;
    proof {
        vstd::arithmetic::div_mod::lemma_fundamental_div_mod(slot as int, cols as int);
        vstd::arithmetic::div_mod::lemma_fundamental_div_mod(slot as int / cols as int, n_items as int);
        vstd::arithmetic::div_mod::lemma_mod_bound(slot as int, cols as int);
        vstd::arithmetic::div_mod::lemma_mod_bound(slot as int / cols as int, n_items as int);
        vstd::arithmetic::div_mod::lemma_div_denominator(slot as int, cols as int, n_items as int);
        assert(s < n_states && item_id < n_items && la < cols) by (nonlinear_arith)
            requires
                slot < n_states * n_items * cols,
                ic == n_items * cols,
                s == slot / ic,
                item_id == (slot / cols) % n_items,
                la == slot % cols,
                cols >= 1,
                n_items >= 1,
                slot as int == cols as int * (slot as int / cols as int) + slot as int % cols as int,
                slot as int / cols as int == n_items as int * ((slot as int / cols as int) / n_items as int) + (slot as int / cols as int) % n_items as int;
        assert(item_slot(s as int, item_id as int, la as int, n_items, cols) == slot as int) by (nonlinear_arith)
            requires
                item_slot(s as int, item_id as int, la as int, n_items, cols) == ((s as int) * (n_items as int) + (item_id as int)) * (cols as int) + la as int,
                slot as int == cols as int * (slot as int / cols as int) + slot as int % cols as int,
                slot as int / cols as int == n_items as int * ((slot as int / cols as int) / n_items as int) + (slot as int / cols as int) % n_items as int,
                s == slot / ic,
                item_id == (slot / cols) % n_items,
                la == slot % cols,
                ic == n_items * cols,
                (slot as int / cols as int) / n_items as int == slot as int / (cols as int * n_items as int);
    }
    exec_csr_item_at(row_offsets, row_item_ids, row_index, row_la_words, words, s, item_id, la, n_states, n_items, cols)
}

pub(crate) enum ItemSource<'a> {
    Bits(&'a [u64]),
    Csr {
        row_offsets: &'a [u32],
        row_item_ids: &'a [u32],
        row_index: &'a [u32],
        row_la_words: &'a [u64],
        words: usize,
    },
}

pub(crate) open spec fn item_source_wf(
    source: &ItemSource,
    n_states: usize,
    n_items: usize,
    cols: usize,
) -> bool {
    match source {
        ItemSource::Bits(bits) => n_states * n_items * cols <= bits@.len() * 64,
        ItemSource::Csr { row_offsets, row_item_ids, row_index, row_la_words, words } =>
            csr_layout_ok(row_offsets@, row_item_ids@, row_la_words@, n_states, n_items, cols, *words)
                && csr_row_index_ok(row_offsets@, row_item_ids@, row_index@, n_states, n_items),
    }
}

pub(crate) open spec fn item_source_view(
    source: &ItemSource,
    n_states: usize,
    n_items: usize,
    cols: usize,
) -> Seq<bool> {
    match source {
        ItemSource::Bits(bits) => bits_view(bits@, (n_states * n_items * cols) as usize),
        ItemSource::Csr { row_offsets, row_item_ids, row_index: _, row_la_words, words } =>
            csr_dense_view(row_offsets@, row_item_ids@, row_la_words@, n_states, n_items, cols, *words),
    }
}

#[verifier::rlimit(40)]
fn exec_item_source_at(
    source: &ItemSource,
    slot: usize,
    n_states: usize,
    n_items: usize,
    cols: usize,
) -> (res: bool)
    requires
        item_source_wf(source, n_states, n_items, cols),
        (n_items as int) * (cols as int) <= usize::MAX as int,
        n_states * n_items * cols <= usize::MAX as int,
        slot < n_states * n_items * cols,
    ensures
        res == item_source_view(source, n_states, n_items, cols)[slot as int],
{
    match source {
        ItemSource::Bits(bits) => {
            let res = exec_bit_at(bits, slot);
            assert(item_source_view(source, n_states, n_items, cols) == bits_view(bits@, (n_states * n_items * cols) as usize));
            assert(bits_view(bits@, (n_states * n_items * cols) as usize)[slot as int] == bit_at(bits@, slot as int));
            assert(res == item_source_view(source, n_states, n_items, cols)[slot as int]);
            res
        }
        ItemSource::Csr { row_offsets, row_item_ids, row_index, row_la_words, words } => {
            proof {
                assert((n_states as int) * (n_items as int) <= usize::MAX as int) by (nonlinear_arith)
                    requires n_states * n_items * cols <= usize::MAX as int, cols >= 1;
            }
            let res = exec_csr_slot_at(row_offsets, row_item_ids, row_index, row_la_words, *words, slot, n_states, n_items, cols);
            assert(item_source_view(source, n_states, n_items, cols)
                == csr_dense_view(row_offsets@, row_item_ids@, row_la_words@, n_states, n_items, cols, *words));
            assert(res == item_source_view(source, n_states, n_items, cols)[slot as int]);
            res
        }
    }
}

#[verifier::loop_isolation(false)]
fn exec_item_source_range_any(
    source: &ItemSource,
    base: usize,
    len: usize,
    n_states: usize,
    n_items: usize,
    cols: usize,
) -> (res: bool)
    requires
        item_source_wf(source, n_states, n_items, cols),
        (n_items as int) * (cols as int) <= usize::MAX as int,
        n_states * n_items * cols <= usize::MAX as int,
        base + len <= usize::MAX,
        base + len <= n_states * n_items * cols,
    ensures
        res == (exists|k: int| 0 <= k < len && #[trigger] item_source_view(source, n_states, n_items, cols)[base as int + k]),
{
    match source {
        ItemSource::Bits(bits) => {
            let res = exec_range_any_bit(bits, base, len);
            assert forall|k: int| 0 <= k < len
                implies #[trigger] item_source_view(source, n_states, n_items, cols)[base as int + k]
                    == bit_at(bits@, base as int + k) by {};
            proof {
                if res {
                    let k = choose|k: int| 0 <= k < len && #[trigger] bit_at(bits@, base as int + k);
                    assert(item_source_view(source, n_states, n_items, cols)[base as int + k]);
                }
                if exists|k: int| 0 <= k < len && #[trigger] item_source_view(source, n_states, n_items, cols)[base as int + k] {
                    let k = choose|k: int| 0 <= k < len && #[trigger] item_source_view(source, n_states, n_items, cols)[base as int + k];
                    assert(bit_at(bits@, base as int + k));
                    assert(res);
                }
            }
            res
        }
        ItemSource::Csr { .. } => {
            let mut i = 0usize;
            while i < len
                invariant
                    0 <= i <= len,
                    forall|k: int| 0 <= k < i ==>
                        !#[trigger] item_source_view(source, n_states, n_items, cols)[base as int + k],
                decreases len - i,
            {
                if exec_item_source_at(source, base + i, n_states, n_items, cols) {
                    return true;
                }
                i += 1;
            }
            false
        }
    }
}

proof fn lemma_usize_offsets_mono(offsets: Seq<usize>, a: int, b: int)
    requires
        forall|k: int| a <= k < b ==> #[trigger] offsets[k] <= offsets[k + 1],
        a <= b,
    ensures
        offsets[a] <= offsets[b],
    decreases b - a,
{
    if a < b {
        lemma_usize_offsets_mono(offsets, a, b - 1);
    }
}

/// Verifies the CSR layout: offsets start at 0 and ascend to the row count,
/// each state's rows are a strictly ascending run of in-range item ids, the
/// lookahead words fit the rows, and no row is empty. O(rows * words).
#[allow(clippy::too_many_arguments)]
#[verifier::rlimit(120)]
#[verifier::loop_isolation(false)]
pub(crate) fn verify_csr_layout(
    row_offsets: &[u32],
    row_item_ids: &[u32],
    row_la_words: &[u64],
    n_states: usize,
    n_items: usize,
    cols: usize,
    words: usize,
) -> (ok: bool)
    ensures
        ok ==> csr_layout_ok(row_offsets@, row_item_ids@, row_la_words@, n_states, n_items, cols, words),
{
    if n_states == 0 || n_states == usize::MAX || n_items == 0 || cols == 0 || words == 0 || words > usize::MAX / 64 {
        return false;
    }
    let words_bits = match words.checked_mul(64) {
        Some(v) => v,
        None => return false,
    };
    if cols > words_bits || row_offsets.len() != n_states + 1 || row_offsets[0] != 0 {
        return false;
    }
    if (row_offsets[n_states] as usize) != row_item_ids.len() {
        return false;
    }
    if row_item_ids.len().checked_mul(words) != Some(row_la_words.len()) {
        return false;
    }
    let mut s: usize = 0;
    while s < n_states
        invariant
            0 <= s <= n_states,
            forall|si: int| 0 <= si < s ==> #[trigger] row_offsets@[si] <= row_offsets@[si + 1],
        decreases n_states - s,
    {
        if row_offsets[s] > row_offsets[s + 1] {
            return false;
        }
        s += 1;
    }
    assert forall|si: int| #![trigger row_offsets@[si + 1]] 0 <= si < n_states implies (row_offsets@[si + 1] as int) <= (row_offsets@[n_states as int] as int) by {
        lemma_u32_offsets_mono(row_offsets@, n_states as int, si + 1, n_states as int);
    };
    let mut s2: usize = 0;
    while s2 < n_states
        invariant
            0 <= s2 <= n_states,
            n_items >= 1,
            row_offsets@.len() == n_states + 1,
            row_offsets@[0] == 0u32,
            (row_offsets@[n_states as int] as int) == row_item_ids@.len(),
            row_la_words@.len() == row_item_ids@.len() * words,
            forall|si: int| 0 <= si < n_states ==> #[trigger] row_offsets@[si] <= row_offsets@[si + 1],
            forall|si: int| #![trigger row_offsets@[si + 1]] 0 <= si < n_states ==> (row_offsets@[si + 1] as int) <= (row_offsets@[n_states as int] as int),
            forall|k: int| #![trigger row_item_ids@[k]] 0 <= k < (row_offsets@[s2 as int] as int)
                ==> (row_item_ids@[k] as int) < n_items,
            forall|k: int| #![trigger csr_row_nonempty(row_la_words@, words as int, cols as int, k)]
                0 <= k < (row_offsets@[s2 as int] as int) ==> csr_row_nonempty(row_la_words@, words as int, cols as int, k),
            forall|si: int, a: int, b: int|
                #![trigger csr_in_range(row_offsets@, si, a), csr_in_range(row_offsets@, si, b)]
                0 <= si < s2 && csr_in_range(row_offsets@, si, a) && csr_in_range(row_offsets@, si, b) && a < b
                    ==> row_item_ids@[a] < row_item_ids@[b],
        decreases n_states - s2,
    {
        let lo = row_offsets[s2] as usize;
        let hi = row_offsets[s2 + 1] as usize;
        assert(hi <= row_item_ids@.len()) by (nonlinear_arith)
            requires (row_offsets@[s2 as int + 1] as int) <= (row_offsets@[n_states as int] as int),
                (row_offsets@[n_states as int] as int) == row_item_ids@.len(), lo == (row_offsets@[s2 as int] as int) as usize,
                hi == (row_offsets@[s2 as int + 1] as int) as usize;
        let mut k: usize = lo;
        while k < hi
            invariant
                lo <= k <= hi,
                hi <= row_item_ids@.len(),
                lo == (row_offsets@[s2 as int] as int) as usize,
                hi == (row_offsets@[s2 as int + 1] as int) as usize,
                row_la_words@.len() == row_item_ids@.len() * words,
                forall|ki: int| #![trigger row_item_ids@[ki]] 0 <= ki < k ==> (row_item_ids@[ki] as int) < n_items,
                forall|ki: int| #![trigger csr_row_nonempty(row_la_words@, words as int, cols as int, ki)]
                    0 <= ki < k ==> csr_row_nonempty(row_la_words@, words as int, cols as int, ki),
                forall|ki: int| #![trigger row_item_ids@[ki], row_item_ids@[ki + 1]] lo <= ki && ki < k - 1 ==> row_item_ids@[ki] < row_item_ids@[ki + 1],
            decreases hi - k,
        {
            if (row_item_ids[k] as usize) >= n_items {
                return false;
            }
            if k > lo && row_item_ids[k - 1] >= row_item_ids[k] {
                return false;
            }
            proof {
                assert((k + 1) * words <= row_la_words.len()) by (nonlinear_arith)
                    requires row_la_words.len() == row_item_ids.len() * words, k + 1 <= hi, hi <= row_item_ids.len(), words >= 1;
            }
            if !exec_csr_row_any_la(row_la_words, words, k, cols) {
                return false;
            }
            k += 1;
        }
        assert forall|a: int, b: int| #![trigger csr_in_range(row_offsets@, s2 as int, a), csr_in_range(row_offsets@, s2 as int, b)]
            csr_in_range(row_offsets@, s2 as int, a) && csr_in_range(row_offsets@, s2 as int, b) && a < b
            implies row_item_ids@[a] < row_item_ids@[b] by {
            assert(lo <= a < hi && lo <= b < hi);
            lemma_adjacent_sorted(row_item_ids@, lo as int, hi as int, a, b);
        };
        s2 += 1;
    }
    assert(csr_rows_ok(row_offsets@, row_item_ids@, n_states, n_items));
    true
}

/// In state `s`, if every row below `kr` names an id below `id_lo` and every
/// row from `kr` names an id of at least `id_hi`, no row names `[id_lo, id_hi)`.
proof fn lemma_csr_no_row_in_gap(row_item_ids: Seq<u32>, off_lo: int, kr: int, off_hi: int, id_lo: int, id_hi: int, id: int)
    requires
        off_lo <= kr <= off_hi,
        id_lo <= id < id_hi,
        forall|k: int| off_lo <= k < kr ==> #[trigger] (row_item_ids[k] as int) < id_lo,
        forall|k: int| kr <= k < off_hi ==> #[trigger] (row_item_ids[k] as int) >= id_hi,
    ensures
        forall|k: int| off_lo <= k < off_hi ==> (row_item_ids[k] as int) != id,
{
}

/// Verifies that `entries` is exactly the strictly ascending list of the
/// CSR's set slots: a state-major scan over rows and their lookaheads, the
/// rows' gaps skipped in O(1) each. O(rows * words + entries).
#[allow(clippy::too_many_arguments)]
#[verifier::rlimit(4000)]
#[verifier::loop_isolation(false)]
fn verify_csr_entries_match(
    row_offsets: &[u32],
    row_item_ids: &[u32],
    row_la_words: &[u64],
    words: usize,
    entries: &[ProvEntry],
    n_states: usize,
    n_items: usize,
    cols: usize,
) -> (ok: bool)
    requires
        csr_layout_ok(row_offsets@, row_item_ids@, row_la_words@, n_states, n_items, cols, words),
    ensures
        ok ==> {
            let view = csr_dense_view(row_offsets@, row_item_ids@, row_la_words@, n_states, n_items, cols, words);
            (forall|i: int, j: int| 0 <= i < j < entries@.len() ==> entries@[i].slot < entries@[j].slot)
            && (forall|i: int| 0 <= i < entries@.len() ==>
                (entries@[i].slot as int) < n_states * n_items * cols && view[entries@[i].slot as int])
            && (forall|slot: int| 0 <= slot < n_states * n_items * cols && #[trigger] view[slot]
                ==> exists|i: int| 0 <= i < entries@.len() && entries@[i].slot as int == slot)
        },
{
    let sn = match n_states.checked_mul(n_items) {
        Some(v) => v,
        None => return false,
    };
    let total_slots = match sn.checked_mul(cols) {
        Some(v) => v,
        None => return false,
    };
    let ic = match n_items.checked_mul(cols) {
        Some(v) => v,
        None => return false,
    };
    // 1. Strict sortedness and the upper bound on the entries.
    let mut k: usize = 0;
    while k < entries.len()
        invariant
            0 <= k <= entries@.len(),
            forall|i: int| 0 <= i < k ==> (entries@[i].slot as int) < total_slots,
            forall|i: int, j: int| 0 <= i < j < k ==> entries@[i].slot < entries@[j].slot,
        decreases entries.len() - k,
    {
        if (entries[k].slot as usize) >= total_slots {
            return false;
        }
        if k > 0 && entries[k - 1].slot >= entries[k].slot {
            return false;
        }
        k += 1;
    }
    let ghost view = csr_dense_view(row_offsets@, row_item_ids@, row_la_words@, n_states, n_items, cols, words);
    proof {
        reveal(csr_dense_view);
        assert(view.len() == total_slots);
    }
    let mut ep: usize = 0;
    let mut s: usize = 0;
    let mut cur: usize = 0;
    while s < n_states
        invariant
            0 <= s <= n_states,
            0 <= ep <= entries@.len(),
            cur == s * ic,
            cur <= total_slots,
            sn == n_states * n_items,
            total_slots == sn * cols,
            ic == n_items * cols,
            view.len() == total_slots,
            view == csr_dense_view(row_offsets@, row_item_ids@, row_la_words@, n_states, n_items, cols, words),
            csr_layout_ok(row_offsets@, row_item_ids@, row_la_words@, n_states, n_items, cols, words),
            row_item_ids@.len() * words == row_la_words@.len(),
            words >= 1,
            cols >= 1,
            n_items >= 1,
            n_states >= 1,
            forall|i: int| 0 <= i < entries@.len() ==> (entries@[i].slot as int) < total_slots,
            forall|i: int, j: int| 0 <= i < j < entries@.len() ==> entries@[i].slot < entries@[j].slot,
            forall|i: int| 0 <= i < ep ==> (entries@[i].slot as int) < cur as int && view[entries@[i].slot as int],
            ep < entries.len() ==> (entries@[ep as int].slot as int) >= cur as int,
            forall|slot: int| 0 <= slot < cur as int && #[trigger] view[slot]
                ==> exists|i: int| 0 <= i < ep && entries@[i].slot as int == slot,
        decreases n_states - s,
    {
        let off_lo = row_offsets[s] as usize;
        let off_hi = row_offsets[s + 1] as usize;
        proof {
            lemma_u32_offsets_mono(row_offsets@, n_states as int, s as int + 1, n_states as int);
        }
        let mut kr: usize = off_lo;
        let mut prev_id: usize = 0;
        let mut cur2: usize = cur;
        assert(cur2 as int == ((s as int) * (n_items as int) + (prev_id as int)) * (cols as int)) by (nonlinear_arith)
            requires
                cur2 == cur,
                cur == s * ic,
                prev_id == 0,
                ic == n_items * cols;
        assert(cur2 <= total_slots) by (nonlinear_arith)
            requires
                cur2 == cur,
                cur == s * ic,
                s < n_states,
                total_slots == sn * cols,
                sn == n_states * n_items,
                ic == n_items * cols;
        while kr < off_hi
            invariant
                off_lo <= kr <= off_hi,
                0 <= prev_id <= n_items,
                off_lo == (row_offsets@[s as int] as int) as usize,
                off_hi == (row_offsets@[s as int + 1] as int) as usize,
                off_hi <= row_item_ids@.len(),
                cur2 as int == ((s as int) * (n_items as int) + prev_id as int) * (cols as int),
                cur2 <= total_slots,
                forall|k2: int| off_lo <= k2 < kr ==> #[trigger] (row_item_ids@[k2] as int) < prev_id as int,
                kr < off_hi ==> (prev_id as int) <= (row_item_ids@[kr as int] as int),
                forall|k2: int| #![trigger csr_in_range(row_offsets@, s as int, k2), csr_in_range(row_offsets@, s as int, kr as int)]
                    csr_in_range(row_offsets@, s as int, k2) && csr_in_range(row_offsets@, s as int, kr as int) && kr <= k2
                        ==> (row_item_ids@[kr as int] as int) <= (row_item_ids@[k2] as int),
                0 <= s < n_states,
                0 <= ep <= entries@.len(),
                sn == n_states * n_items,
                total_slots == sn * cols,
                ic == n_items * cols,
                view.len() == total_slots,
                view == csr_dense_view(row_offsets@, row_item_ids@, row_la_words@, n_states, n_items, cols, words),
                csr_layout_ok(row_offsets@, row_item_ids@, row_la_words@, n_states, n_items, cols, words),
                row_item_ids@.len() * words == row_la_words@.len(),
                words >= 1,
                cols >= 1,
                n_items >= 1,
                n_states >= 1,
                forall|i: int| 0 <= i < entries@.len() ==> (entries@[i].slot as int) < total_slots,
                forall|i: int, j: int| 0 <= i < j < entries@.len() ==> entries@[i].slot < entries@[j].slot,
                forall|i: int| 0 <= i < ep ==> (entries@[i].slot as int) < cur2 as int && view[entries@[i].slot as int],
                ep < entries.len() ==> (entries@[ep as int].slot as int) >= cur2 as int,
                forall|slot: int| 0 <= slot < cur2 as int && #[trigger] view[slot]
                    ==> exists|i: int| 0 <= i < ep && entries@[i].slot as int == slot,
            decreases off_hi - kr,
        {
            let id = row_item_ids[kr] as usize;
            assert(prev_id <= id);
            assert(cur2 as int + ((id as int) - (prev_id as int)) * (cols as int) <= total_slots as int) by (nonlinear_arith)
                requires
                    cur2 as int == ((s as int) * (n_items as int) + (prev_id as int)) * (cols as int),
                    prev_id <= id,
                    s < n_states,
                    id < n_items,
                    total_slots == sn * cols,
                    sn == n_states * n_items;
            let bound = cur2 + (id - prev_id) * cols;
            assert(bound as int == ((s as int) * (n_items as int) + (id as int)) * (cols as int)) by (nonlinear_arith)
                requires
                    cur2 as int == ((s as int) * (n_items as int) + (prev_id as int)) * (cols as int),
                    bound as int == cur2 as int + ((id as int) - (prev_id as int)) * (cols as int);
            assert(id < n_items) by {
                csr_rows_ok(row_offsets@, row_item_ids@, n_states, n_items);
                lemma_u32_offsets_mono(row_offsets@, n_states as int, s as int + 1, n_states as int);
            }
            assert((s as int) * (n_items as int) + (id as int) < (sn as int)) by (nonlinear_arith)
                requires s < n_states, id < n_items, sn == n_states * n_items;
            assert(bound <= total_slots) by (nonlinear_arith)
                requires (s as int) * (n_items as int) + (id as int) < (sn as int), (bound as int) == ((s as int) * (n_items as int) + (id as int)) * (cols as int), total_slots == sn * cols;
            if ep < entries.len() && (entries[ep].slot as usize) < bound {
                return false;
            }
            // The gap `[prev_id, id)` names no row, so its slots are all clear.
            assert(csr_in_range(row_offsets@, s as int, kr as int));
            assert forall|slot: int| (cur2 as int) <= slot < (bound as int) implies !view[slot] by {
                lemma_slot_in_state_range(n_items as int, cols as int, s as int, prev_id as int, id as int, slot);
                assert(view[slot] == csr_has(row_offsets@, row_item_ids@, row_la_words@, words, n_states, s as int, (slot as int / cols as int) % n_items as int, slot as int % cols as int));
                let id2 = (slot as int / cols as int) % n_items as int;
                assert(prev_id as int <= id2 < (id as int));
                assert forall|k2: int| kr <= k2 < off_hi implies (row_item_ids@[k2] as int) >= id as int by {
                    assert(csr_in_range(row_offsets@, s as int, kr as int));
                    assert(csr_in_range(row_offsets@, s as int, k2));
                    assert((row_item_ids@[kr as int] as int) <= (row_item_ids@[k2] as int));
                };
                lemma_csr_no_row_in_gap(row_item_ids@, off_lo as int, kr as int, off_hi as int, prev_id as int, id as int, id2);
                assert(!csr_has(row_offsets@, row_item_ids@, row_la_words@, words, n_states, s as int, id2, slot as int % cols as int));
            };
            proof {
                assert((kr + 1) * words <= row_la_words.len()) by (nonlinear_arith)
                    requires row_la_words.len() == row_item_ids.len() * words, kr + 1 <= off_hi, off_hi <= row_item_ids.len(), words >= 1;
            }
            let mut la: usize = 0;
            let mut cur3: usize = bound;
            while la < cols
                invariant
                    0 <= la <= cols,
                    cur3 == bound + la,
                    cur3 <= total_slots,
                    bound <= total_slots,
                    off_lo <= kr < off_hi,
                    id == (row_item_ids@[kr as int] as int) as usize,
                    id < n_items,
                    bound as int == ((s as int) * (n_items as int) + id as int) * (cols as int),
                    off_lo == (row_offsets@[s as int] as int) as usize,
                    off_hi == (row_offsets@[s as int + 1] as int) as usize,
                    off_hi <= row_item_ids@.len(),
                    0 <= s < n_states,
                    0 <= ep <= entries@.len(),
                    sn == n_states * n_items,
                    total_slots == sn * cols,
                    ic == n_items * cols,
                    view.len() == total_slots,
                    view == csr_dense_view(row_offsets@, row_item_ids@, row_la_words@, n_states, n_items, cols, words),
                    csr_layout_ok(row_offsets@, row_item_ids@, row_la_words@, n_states, n_items, cols, words),
                    row_item_ids@.len() * words == row_la_words@.len(),
                    words >= 1,
                    cols >= 1,
                    n_items >= 1,
                    n_states >= 1,
                    forall|i: int| 0 <= i < entries@.len() ==> (entries@[i].slot as int) < total_slots,
                    forall|i: int, j: int| 0 <= i < j < entries@.len() ==> entries@[i].slot < entries@[j].slot,
                    forall|i: int| 0 <= i < ep ==> (entries@[i].slot as int) < cur3 as int && view[entries@[i].slot as int],
                    ep < entries.len() ==> (entries@[ep as int].slot as int) >= cur3 as int,
                    forall|slot: int| 0 <= slot < cur3 as int && #[trigger] view[slot]
                        ==> exists|i: int| 0 <= i < ep && entries@[i].slot as int == slot,
                decreases cols - la,
            {
                if exec_csr_la_at(row_la_words, words, kr, la) {
                    if ep >= entries.len() || (entries[ep].slot as usize) != cur3 {
                        return false;
                    }
                    proof {
                        assert(cur3 as int == ((s as int) * (n_items as int) + (id as int)) * (cols as int) + (la as int)) by (nonlinear_arith)
                            requires
                                cur3 as int == bound as int + la as int,
                                bound as int == ((s as int) * (n_items as int) + (id as int)) * (cols as int);
                        lemma_csr_dense_view_get(row_offsets@, row_item_ids@, row_la_words@, n_states, n_items, cols, words, s as int, id as int, la as int);
                        assert(csr_has(row_offsets@, row_item_ids@, row_la_words@, words, n_states, s as int, id as int, la as int));
                    }
                    ep += 1;
                } else {
                    if ep < entries.len() && (entries[ep].slot as usize) == cur3 {
                        return false;
                    }
                    proof {
                        assert(cur3 as int == ((s as int) * (n_items as int) + (id as int)) * (cols as int) + (la as int)) by (nonlinear_arith)
                            requires
                                cur3 as int == bound as int + la as int,
                                bound as int == ((s as int) * (n_items as int) + (id as int)) * (cols as int);
                        lemma_csr_dense_view_get(row_offsets@, row_item_ids@, row_la_words@, n_states, n_items, cols, words, s as int, id as int, la as int);
                        assert(!csr_has(row_offsets@, row_item_ids@, row_la_words@, words, n_states, s as int, id as int, la as int));
                    }
                }
                assert(cur3 < total_slots) by (nonlinear_arith)
                    requires
                        cur3 == bound + la,
                        la < cols,
                        bound as int == ((s as int) * (n_items as int) + (id as int)) * (cols as int),
                        s < n_states,
                        id < n_items,
                        total_slots == sn * cols,
                        sn == n_states * n_items;
                la += 1;
                cur3 += 1;
                assert(cur3 <= total_slots) by (nonlinear_arith)
                    requires
                        cur3 == bound + la,
                        la <= cols,
                        bound as int == ((s as int) * (n_items as int) + (id as int)) * (cols as int),
                        s < n_states,
                        id < n_items,
                        total_slots == sn * cols,
                        sn == n_states * n_items;
            }
            prev_id = id + 1;
            kr += 1;
            cur2 = cur3;
            assert(cur2 as int == ((s as int) * (n_items as int) + (prev_id as int)) * (cols as int)) by (nonlinear_arith)
                requires
                    cur2 == cur3,
                    cur3 == bound + la,
                    la == cols,
                    prev_id == id + 1,
                    bound as int == ((s as int) * (n_items as int) + (id as int)) * (cols as int);
            // Row `kr - 1` now lies below the new `kr`; the rows from `kr`
            // name ids above it by sortedness.
            assert forall|k2: int| #![trigger csr_in_range(row_offsets@, s as int, k2), csr_in_range(row_offsets@, s as int, kr as int)]
                csr_in_range(row_offsets@, s as int, k2) && csr_in_range(row_offsets@, s as int, kr as int) && kr <= k2
                    ==> (row_item_ids@[kr as int] as int) <= (row_item_ids@[k2] as int) by {
                if csr_in_range(row_offsets@, s as int, k2)
                    && csr_in_range(row_offsets@, s as int, kr as int) && kr <= k2
                {
                    if kr == k2 {
                    } else {
                        assert(row_item_ids@[kr as int] < row_item_ids@[k2]);
                    }
                }
            };
            if kr < off_hi {
                assert(csr_in_range(row_offsets@, s as int, (kr - 1) as int));
                assert(csr_in_range(row_offsets@, s as int, kr as int));
                assert(row_item_ids@[(kr - 1) as int] == id as u32);
                assert(row_item_ids@[(kr - 1) as int] < row_item_ids@[kr as int]);
            }
        }
        // The trailing gap `[prev_id, n_items)` names no row.
        assert(cur2 as int + ((n_items as int) - (prev_id as int)) * (cols as int) <= total_slots as int) by (nonlinear_arith)
            requires
                cur2 as int == ((s as int) * (n_items as int) + (prev_id as int)) * (cols as int),
                prev_id <= n_items,
                s < n_states,
                total_slots == sn * cols,
                sn == n_states * n_items;
        let tbound = cur2 + (n_items - prev_id) * cols;
        assert(tbound as int == ((s as int) * (n_items as int) + n_items as int) * (cols as int)) by (nonlinear_arith)
            requires
                cur2 as int == ((s as int) * (n_items as int) + prev_id as int) * (cols as int),
                tbound as int == cur2 as int + ((n_items as int) - (prev_id as int)) * (cols as int),
                prev_id <= n_items;
        assert(tbound == (s + 1) * ic) by (nonlinear_arith)
            requires tbound as int == ((s as int) * (n_items as int) + n_items as int) * (cols as int), ic == n_items * cols;
        assert(tbound <= total_slots) by (nonlinear_arith)
            requires tbound == (s + 1) * ic, s < n_states, total_slots == sn * cols, sn == n_states * n_items, ic == n_items * cols;
        if ep < entries.len() && (entries[ep].slot as usize) < tbound {
            return false;
        }
        proof {
            assert forall|slot: int| (cur2 as int) <= slot < (tbound as int) implies !view[slot] by {
                lemma_slot_in_state_range(n_items as int, cols as int, s as int, prev_id as int, n_items as int, slot);
                assert(view[slot] == csr_has(row_offsets@, row_item_ids@, row_la_words@, words, n_states, s as int, (slot as int / cols as int) % n_items as int, slot as int % cols as int));
                let id2 = (slot as int / cols as int) % n_items as int;
                assert(prev_id as int <= id2 < (n_items as int));
                if kr > off_lo {
                    assert(row_item_ids@.len() > 0);
                }
                // Rows below `kr` name ids below `prev_id`; there are no rows from `kr`.
                assert forall|k2: int| off_lo <= k2 < off_hi implies (row_item_ids@[k2] as int) != id2 by {
                    if k2 < kr {
                        assert(row_item_ids@[k2] < prev_id);
                    } else {
                        assert(k2 >= kr && k2 < off_hi && kr >= off_hi);
                        assert(false);
                    }
                };
                assert(!csr_has(row_offsets@, row_item_ids@, row_la_words@, words, n_states, s as int, id2, slot as int % cols as int));
            };
        }
        s += 1;
        cur = tbound;
    }
    proof {
        if ep == entries.len() {
            assert(s == n_states);
            assert(cur == total_slots) by (nonlinear_arith)
                requires
                    s == n_states,
                    cur == s * ic,
                    total_slots == sn * cols,
                    sn == n_states * n_items,
                    ic == n_items * cols;
            assert forall|i: int| 0 <= i < entries@.len()
                implies (entries@[i].slot as int) < total_slots && view[entries@[i].slot as int] by {
                assert((entries@[i].slot as int) < cur as int);
            };
            assert forall|slot: int| 0 <= slot < total_slots && #[trigger] view[slot]
                implies exists|i: int| 0 <= i < entries@.len() && entries@[i].slot as int == slot by {
                assert(slot < cur as int);
            };
        }
    }
    ep == entries.len()
}

proof fn lemma_u32_offsets_mono(offsets: Seq<u32>, n: int, a: int, b: int)
    requires
        offsets.len() == n + 1,
        forall|k: int| 0 <= k < n ==> #[trigger] offsets[k] <= offsets[k + 1],
        0 <= a <= b <= n,
    ensures
        offsets[a] <= offsets[b],
    decreases b - a,
{
    if a < b {
        lemma_u32_offsets_mono(offsets, n, a, b - 1);
    }
}

spec fn sparse_entry_ok(
    items: Seq<bool>,
    entries: Seq<ProvEntry>,
    actions: Seq<Action>,
    gotos: Seq<Option<u32>>,
    rule_lhs: Seq<u32>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    nullable: Seq<bool>,
    first: Seq<bool>,
    n_states: usize,
    n_items: usize,
    cols: usize,
    eof_col: usize,
    nts: usize,
    initial: u32,
    e: ProvEntry,
) -> bool {
    let n_rules = rule_lhs.len();
    let s = entry_state(e, n_items, cols);
    let r = entry_rule(e) as int;
    let dot = entry_dot(e) as int;
    let la = entry_la(e, cols);
    let kind = entry_kind(e);
    let rank = entry_rank(e);
    0 <= s < n_states && 0 <= r < n_rules
        && 0 <= dot <= (rule_offsets[r + 1] as int) - (rule_offsets[r] as int)
        && 0 <= la < cols
        && (e.slot as int) == item_slot(s, rule_offsets[r] as int + r + dot, la, n_items, cols)
        && if kind == 0u32 {
            s == initial as int && r == 0 && dot == 0 && la == eof_col as int
        } else if kind == 1u32 {
            let pi = e.parent_idx as int;
            0 <= pi < entries.len()
                && ({
                    let pe = entries[pi];
                    let ps = entry_state(pe, n_items, cols);
                    let prev_slot = item_slot(ps, rule_offsets[r] as int + r + dot - 1, la, n_items, cols);
                    0 <= ps < n_states
                        && dot >= 1
                        && pe.slot as int == prev_slot
                        && items[prev_slot]
                        && entry_rank(pe) < rank
                        && ({
                            let sym = rule_syms[rule_offsets[r] as int + dot - 1] as int;
                            if sym < cols {
                                actions[ps * (cols as int) + sym] == Action::Shift(s as u32)
                            } else {
                                sym - (cols as int) < nts
                                    && gotos[ps * (nts as int) + (sym - (cols as int))] == Some(s as u32)
                            }
                        })
                })
        } else if kind == 2u32 {
            let pi = e.parent_idx as int;
            0 <= pi < entries.len()
                && ({
                    let pe = entries[pi];
                    let pr = entry_rule(pe) as int;
                    let pd = entry_dot(pe) as int;
                    let pla = entry_la(pe, cols);
                    let pslot = item_slot(s, rule_offsets[pr] as int + pr + pd, pla, n_items, cols);
                    dot == 0
                        && r >= 1
                        && 0 <= pr < n_rules
                        && 0 <= pd < (rule_offsets[pr + 1] as int) - (rule_offsets[pr] as int)
                        && 0 <= pla < cols
                        && pe.slot as int == pslot
                        && items[pslot]
                        && entry_rank(pe) < rank
                        && (rule_syms[rule_offsets[pr] as int + pd] as int) == (cols as int) + (rule_lhs[r] as int)
                        && la_in_first_beta_la(
                            rule_syms, nullable, first, cols, nts,
                            rule_offsets[pr] as int + pd + 1,
                            rule_offsets[pr + 1] as int,
                            pla, la,
                        )
                })
        } else {
            false
        }
}

#[verifier::rlimit(800)]
proof fn lemma_sparse_entries_imply_provenance_ok(
    items: Seq<bool>,
    entries: Seq<ProvEntry>,
    actions: Seq<Action>,
    gotos: Seq<Option<u32>>,
    rule_lhs: Seq<u32>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    nullable: Seq<bool>,
    first: Seq<bool>,
    n_states: usize,
    n_items: usize,
    cols: usize,
    eof_col: usize,
    nts: usize,
    initial: u32,
    total_slots: usize,
)
    requires
        n_states >= 1 && n_states <= u32::MAX as usize && rule_lhs.len() >= 1 && cols >= 1 && eof_col == cols - 1 && (initial as int) < n_states,
        rule_offsets.len() == rule_lhs.len() + 1 && nullable.len() == nts,
        n_items == rule_syms.len() + rule_lhs.len(),
        total_slots == n_states * n_items * cols,
        total_slots == items.len(),
        actions.len() == n_states * cols && gotos.len() == n_states * nts && first.len() == nts * cols,
        forall|k: int| 0 <= k < rule_lhs.len() ==>
            #[trigger] rule_offsets[k] <= rule_offsets[k + 1] && rule_offsets[k + 1] <= rule_syms.len(),
        forall|k: int| 1 <= k < rule_lhs.len() ==> (rule_lhs[k] as int) < nts,
        forall|i: int, j: int| 0 <= i < j < entries.len() ==> entries[i].slot < entries[j].slot,
        forall|i: int| 0 <= i < entries.len() ==> (entries[i].slot as int) < total_slots && items[entries[i].slot as int],
        forall|slot: int| 0 <= slot < total_slots && #[trigger] items[slot] ==>
            exists|i: int| 0 <= i < entries.len() && entries[i].slot as int == slot,
        forall|i: int| 0 <= i < entries.len() ==>
            sparse_entry_ok(items, entries, actions, gotos, rule_lhs, rule_offsets, rule_syms, nullable, first, n_states, n_items, cols, eof_col, nts, initial, #[trigger] entries[i]),
    ensures
        exists|item_prov: Seq<ItemProv>, item_rank: Seq<u32>|
            #[trigger] lr1_item_provenance_ok(
                items,
                item_prov, item_rank, actions, gotos, rule_lhs, rule_offsets, rule_syms,
                nullable, first, n_states, n_items, cols, eof_col, nts, initial,
            ),
{
    let n_rules = rule_lhs.len() as usize;
    let items_seq = items;
    let prov_seq = Seq::new(total_slots as nat, |sl: int|
        if items[sl] {
            let idx = choose|i: int| 0 <= i < entries.len() && entries[i].slot as int == sl;
            entry_prov(entries, entries[idx], n_items, cols)
        } else {
            ItemProv::None
        }
    );
    let rank_seq = Seq::new(total_slots as nat, |sl: int|
        if items[sl] {
            let idx = choose|i: int| 0 <= i < entries.len() && entries[i].slot as int == sl;
            entry_rank(entries[idx])
        } else {
            0u32
        }
    );
    assert forall|s: int, r: int, dot: int, la: int|
        0 <= s < n_states && 0 <= r < n_rules
            && 0 <= dot <= (rule_offsets[r + 1] as int) - (rule_offsets[r] as int)
            && 0 <= la < cols
            && #[trigger] items_seq[item_slot(s, rule_offsets[r] as int + r + dot, la, n_items, cols)]
    implies ({
        let slot = item_slot(s, rule_offsets[r] as int + r + dot, la, n_items, cols);
        match prov_seq[slot] {
            ItemProv::None => false,
            ItemProv::Init => s == initial as int && r == 0 && dot == 0 && la == eof_col as int,
            ItemProv::Advance { prev_state } => {
                let ps = prev_state as int;
                let prev_slot = item_slot(ps, rule_offsets[r] as int + r + dot - 1, la, n_items, cols);
                0 <= ps < n_states
                    && dot >= 1
                    && items_seq[prev_slot]
                    && rank_seq[prev_slot] < rank_seq[slot]
                    && ({
                        let sym = rule_syms[rule_offsets[r] as int + dot - 1] as int;
                        if sym < cols {
                            actions[ps * (cols as int) + sym] == Action::Shift(s as u32)
                        } else {
                            sym - (cols as int) < nts
                                && gotos[ps * (nts as int) + (sym - (cols as int))] == Some(s as u32)
                        }
                    })
            }
            ItemProv::Closure { parent_rule, parent_dot, parent_la } => {
                let pr = parent_rule as int;
                let pd = parent_dot as int;
                let pla = parent_la as int;
                let pslot = item_slot(s, rule_offsets[pr] as int + pr + pd, pla, n_items, cols);
                dot == 0
                    && r >= 1
                    && 0 <= pr < n_rules
                    && 0 <= pd < (rule_offsets[pr + 1] as int) - (rule_offsets[pr] as int)
                    && 0 <= pla < cols
                    && items_seq[pslot]
                    && rank_seq[pslot] < rank_seq[slot]
                    && (rule_syms[rule_offsets[pr] as int + pd] as int) == (cols as int) + (rule_lhs[r] as int)
                    && la_in_first_beta_la(
                        rule_syms, nullable, first, cols, nts,
                        rule_offsets[pr] as int + pd + 1,
                        rule_offsets[pr + 1] as int,
                        pla, la,
                    )
            }
        }
    }) by {
        let slot = item_slot(s, rule_offsets[r] as int + r + dot, la, n_items, cols);
        assert(0 <= slot < total_slots) by (nonlinear_arith)
            requires
                0 <= s < n_states,
                0 <= r < n_rules,
                0 <= dot <= (rule_offsets[r + 1] as int) - (rule_offsets[r] as int),
                rule_offsets[r + 1] <= rule_syms.len(),
                n_items == rule_syms.len() + n_rules,
                0 <= la < cols,
                slot == (s * (n_items as int) + (rule_offsets[r] as int + r + dot)) * (cols as int) + la,
                (total_slots as int) == (n_states as int) * (n_items as int) * (cols as int);
        assert(items[slot]);
        let idx = choose|i: int| 0 <= i < entries.len() && entries[i].slot as int == slot;
        let e = entries[idx];
        let es = entry_state(e, n_items, cols);
        let er = entry_rule(e) as int;
        let ed = entry_dot(e) as int;
        let ela = entry_la(e, cols);
        assert(es == s && ela == la) by (nonlinear_arith)
            requires
                0 <= s < n_states,
                0 <= es < n_states,
                0 <= rule_offsets[r] as int + r + dot < n_items,
                0 <= rule_offsets[er] as int + er + ed < n_items,
                0 <= la < cols,
                0 <= ela < cols,
                (s * (n_items as int) + (rule_offsets[r] as int + r + dot)) * (cols as int) + la
                    == (es * (n_items as int) + (rule_offsets[er] as int + er + ed)) * (cols as int) + ela;
        let id1 = rule_offsets[r] as int + r + dot;
        let id2 = rule_offsets[er] as int + er + ed;
        assert(id1 == id2) by (nonlinear_arith)
            requires
                0 <= id1 < n_items,
                0 <= id2 < n_items,
                0 <= la < cols,
                (s * (n_items as int) + id1) * (cols as int) + la
                    == (s * (n_items as int) + id2) * (cols as int) + la;
        if r < er {
            lemma_rule_offsets_mono(rule_offsets, n_rules, r + 1, er);
            assert(false);
        }
        if er < r {
            lemma_rule_offsets_mono(rule_offsets, n_rules, er + 1, r);
            assert(false);
        }
        assert(r == er && dot == ed);
        assert(prov_seq[slot] == entry_prov(entries, e, n_items, cols));
        assert(rank_seq[slot] == entry_rank(e));
        if entry_kind(e) == 1u32 {
            let pi = e.parent_idx as int;
            let pe = entries[pi];
            let ps = entry_state(pe, n_items, cols);
            let prev_slot = item_slot(ps, rule_offsets[r] as int + r + dot - 1, la, n_items, cols);
            let pi2 = choose|i: int| 0 <= i < entries.len() && entries[i].slot as int == prev_slot;
            assert(pi == pi2);
            assert(rank_seq[prev_slot] == entry_rank(pe));
        } else if entry_kind(e) == 2u32 {
            let pi = e.parent_idx as int;
            let pe = entries[pi];
            let pr = entry_rule(pe) as int;
            let pd = entry_dot(pe) as int;
            let pla = entry_la(pe, cols);
            let pslot = item_slot(s, rule_offsets[pr] as int + pr + pd, pla, n_items, cols);
            let pi2 = choose|i: int| 0 <= i < entries.len() && entries[i].slot as int == pslot;
            assert(pi == pi2);
            assert(rank_seq[pslot] == entry_rank(pe));
        }
    };
    assert(lr1_item_provenance_ok(
        items_seq, prov_seq, rank_seq, actions, gotos, rule_lhs, rule_offsets, rule_syms,
        nullable, first, n_states, n_items, cols, eof_col, nts, initial,
    ));
}

#[allow(clippy::too_many_arguments)]
fn verify_one_sparse_entry(
    Ghost(items): Ghost<Seq<bool>>,
    entries: &[ProvEntry],
    actions: &[Action],
    gotos: &[Option<u32>],
    rule_lhs: &[u32],
    rule_offsets: &[usize],
    rule_syms: &[u32],
    nullable: &[bool],
    first: &[bool],
    n_states: usize,
    n_items: usize,
    cols: usize,
    eof_col: usize,
    nts: usize,
    initial: u32,
    sn: usize,
    ic: usize,
    total_slots: usize,
    e: ProvEntry,
) -> (ok: bool)
    requires
        n_states >= 1 && n_states <= u32::MAX as usize && rule_lhs.len() >= 1 && cols >= 1 && eof_col == cols - 1 && (initial as int) < n_states,
        rule_offsets.len() == rule_lhs.len() + 1 && nullable.len() == nts,
        n_items == rule_syms.len() + rule_lhs.len(),
        sn == n_states * n_items,
        ic == n_items * cols,
        ic >= 1,
        total_slots == sn * cols,
        total_slots == items.len(),
        actions.len() == n_states * cols && gotos.len() == n_states * nts && first.len() == nts * cols,
        forall|k: int| 0 <= k < rule_lhs.len() ==>
            #[trigger] rule_offsets@[k] <= rule_offsets@[k + 1] && rule_offsets@[k + 1] <= rule_syms@.len(),
        forall|k: int| 1 <= k < rule_lhs.len() ==> (rule_lhs@[k] as int) < nts,
        forall|i: int, j: int| 0 <= i < j < entries@.len() ==> entries@[i].slot < entries@[j].slot,
        forall|i: int| 0 <= i < entries@.len() ==> (entries@[i].slot as int) < total_slots && items[entries@[i].slot as int],
    ensures
        ok ==> sparse_entry_ok(
            items, entries@, actions@, gotos@, rule_lhs@, rule_offsets@, rule_syms@,
            nullable@, first@, n_states, n_items, cols, eof_col, nts, initial, e,
        ),
{
    let n_rules = rule_lhs.len();
    let slot = e.slot as usize;
    let s = slot / ic;
    let r = (e.rule_dot >> 16u32) as usize;
    let dot = (e.rule_dot & 0xFFFFu32) as usize;
    let la = slot % cols;
    if s >= n_states || r >= n_rules || la >= cols {
        return false;
    }
    let r_start = rule_offsets[r];
    let r_end = rule_offsets[r + 1];
    if dot > r_end - r_start {
        return false;
    }
    let item_id = r_start + r + dot;
    assert(0 <= (s as int) * (n_items as int) + (item_id as int) < (sn as int)) by (nonlinear_arith)
        requires
            0 <= (s as int) < n_states,
            0 <= (item_id as int) < n_items,
            (sn as int) == (n_states as int) * (n_items as int);
    assert(0 <= ((s as int) * (n_items as int) + (item_id as int)) * (cols as int) + (la as int) < (total_slots as int)) by (nonlinear_arith)
        requires
            0 <= (s as int) * (n_items as int) + (item_id as int) < (sn as int),
            0 <= (la as int) < cols,
            (total_slots as int) == (sn as int) * (cols as int);
    let expected_slot = (s * n_items + item_id) * cols + la;
    if slot != expected_slot {
        return false;
    }
    assert(e.slot as int == item_slot(s as int, rule_offsets@[r as int] as int + (r as int) + (dot as int), la as int, n_items, cols));
    let kind = e.rank_kind & 3u32;
    let rank = e.rank_kind >> 2u32;
    if kind == 0u32 {
        if s != initial as usize || r != 0 || dot != 0 || la != eof_col {
            return false;
        }
    } else if kind == 1u32 {
        let pi = e.parent_idx as usize;
        if dot == 0 || pi >= entries.len() {
            return false;
        }
        let pe = entries[pi];
        if (pe.rank_kind >> 2u32) >= rank {
            return false;
        }
        let pslot = pe.slot as usize;
        let ps = pslot / ic;
        if ps >= n_states {
            return false;
        }
        let prev_item_id = item_id - 1;
        assert(0 <= (ps as int) * (n_items as int) + (prev_item_id as int) < (sn as int)) by (nonlinear_arith)
            requires
                0 <= (ps as int) < n_states,
                0 <= (prev_item_id as int) < n_items,
                (sn as int) == (n_states as int) * (n_items as int);
        assert(0 <= ((ps as int) * (n_items as int) + (prev_item_id as int)) * (cols as int) + (la as int) < (total_slots as int)) by (nonlinear_arith)
            requires
                0 <= (ps as int) * (n_items as int) + (prev_item_id as int) < (sn as int),
                0 <= (la as int) < cols,
                (total_slots as int) == (sn as int) * (cols as int);
        let prev_slot = (ps * n_items + prev_item_id) * cols + la;
        if pslot != prev_slot {
            return false;
        }
        assert(pe.slot as int == item_slot(ps as int, rule_offsets@[r as int] as int + (r as int) + (dot as int) - 1, la as int, n_items, cols));
        assert(items[prev_slot as int]);
        let sym = rule_syms[r_start + dot - 1] as usize;
        if sym < cols {
            assert(0 <= (ps as int) * (cols as int) + (sym as int) < actions.len()) by (nonlinear_arith)
                requires
                    0 <= (ps as int) < n_states,
                    0 <= (sym as int) < cols,
                    actions.len() == (n_states as int) * (cols as int);
            match actions[ps * cols + sym] {
                Action::Shift(t) => {
                    if t != s as u32 {
                        return false;
                    }
                }
                _ => return false,
            }
        } else {
            let nt = sym - cols;
            if nt >= nts {
                return false;
            }
            assert(0 <= (ps as int) * (nts as int) + (nt as int) < gotos.len()) by (nonlinear_arith)
                requires
                    0 <= (ps as int) < n_states,
                    0 <= (nt as int) < nts,
                    gotos.len() == (n_states as int) * (nts as int);
            match gotos[ps * nts + nt] {
                Some(t) => {
                    if t != s as u32 {
                        return false;
                    }
                }
                None => return false,
            }
        }
    } else if kind == 2u32 {
        let pi = e.parent_idx as usize;
        if dot != 0 || r == 0 || pi >= entries.len() {
            return false;
        }
        let pe = entries[pi];
        if (pe.rank_kind >> 2u32) >= rank {
            return false;
        }
        let pr = (pe.rule_dot >> 16u32) as usize;
        let pd = (pe.rule_dot & 0xFFFFu32) as usize;
        let pla = (pe.slot as usize) % cols;
        if pr >= n_rules || pla >= cols {
            return false;
        }
        let pr_start = rule_offsets[pr];
        let pr_end = rule_offsets[pr + 1];
        if pd >= pr_end - pr_start {
            return false;
        }
        let p_item_id = pr_start + pr + pd;
        assert(0 <= (s as int) * (n_items as int) + (p_item_id as int) < (sn as int)) by (nonlinear_arith)
            requires
                0 <= (s as int) < n_states,
                0 <= (p_item_id as int) < n_items,
                (sn as int) == (n_states as int) * (n_items as int);
        assert(0 <= ((s as int) * (n_items as int) + (p_item_id as int)) * (cols as int) + (pla as int) < (total_slots as int)) by (nonlinear_arith)
            requires
                0 <= (s as int) * (n_items as int) + (p_item_id as int) < (sn as int),
                0 <= (pla as int) < cols,
                (total_slots as int) == (sn as int) * (cols as int);
        let pslot = (s * n_items + p_item_id) * cols + pla;
        if (pe.slot as usize) != pslot {
            return false;
        }
        assert(pe.slot as int == item_slot(s as int, rule_offsets@[pr as int] as int + (pr as int) + (pd as int), pla as int, n_items, cols));
        assert(items[pslot as int]);
        let lhs = rule_lhs[r] as usize;
        let expected_nt_sym = match cols.checked_add(lhs) {
            Some(v) => v,
            None => return false,
        };
        if (rule_syms[pr_start + pd] as usize) != expected_nt_sym {
            return false;
        }
        if !check_la_in_first_beta_la(rule_syms, nullable, first, cols, nts, pr_start + pd + 1, pr_end, pla, la) {
            return false;
        }
    } else {
        return false;
    }
    true
}

/// Sparse, bit-packed Verus-verified validator for `lr1_item_provenance_ok`.
/// Runs in O(total_slots/64 + entries.len() * log(entries.len())) time and O(1) extra memory.
#[allow(clippy::too_many_arguments)]
#[verifier::rlimit(1000)]
#[verifier::loop_isolation(false)]
pub(crate) fn verify_lr1_item_provenance_sparse(
    items_bits: &[u64],
    entries: &[ProvEntry],
    actions: &[Action],
    gotos: &[Option<u32>],
    rule_lhs: &[u32],
    rule_offsets: &[usize],
    rule_syms: &[u32],
    nullable: &[bool],
    first: &[bool],
    n_states: usize,
    n_items: usize,
    cols: usize,
    eof_col: usize,
    nts: usize,
    initial: u32,
) -> (ok: bool)
    ensures
        ok ==> exists|item_prov: Seq<ItemProv>, item_rank: Seq<u32>|
            #[trigger] lr1_item_provenance_ok(
                bits_view(items_bits@, (n_states * n_items * cols) as usize),
                item_prov,
                item_rank,
                actions@,
                gotos@,
                rule_lhs@,
                rule_offsets@,
                rule_syms@,
                nullable@,
                first@,
                n_states,
                n_items,
                cols,
                eof_col,
                nts,
                initial,
            ),
{
    let n_rules = rule_lhs.len();
    if n_states == 0 || n_states > u32::MAX as usize || n_rules == 0 || cols == 0 || eof_col != cols - 1 || (initial as usize) >= n_states {
        return false;
    }
    if rule_offsets.len() == 0 || rule_offsets.len() - 1 != n_rules || nullable.len() != nts {
        return false;
    }
    if rule_syms.len().checked_add(n_rules) != Some(n_items) {
        return false;
    }
    let sn = match n_states.checked_mul(n_items) {
        Some(v) => v,
        None => return false,
    };
    let total_slots = match sn.checked_mul(cols) {
        Some(v) => v,
        None => return false,
    };
    let ic = match n_items.checked_mul(cols) {
        Some(v) => v,
        None => return false,
    };
    if ic == 0 || total_slots > u32::MAX as usize {
        return false;
    }
    if items_bits.len() < total_slots / 64 + if total_slots % 64 != 0 { 1 } else { 0 } {
        return false;
    }
    if n_states.checked_mul(cols) != Some(actions.len())
        || n_states.checked_mul(nts) != Some(gotos.len())
        || nts.checked_mul(cols) != Some(first.len())
    {
        return false;
    }
    let mut ri: usize = 0;
    while ri < n_rules
        invariant
            0 <= ri <= n_rules,
            forall|k: int| 0 <= k < ri ==>
                #[trigger] rule_offsets@[k] <= rule_offsets@[k + 1] && rule_offsets@[k + 1] <= rule_syms@.len(),
            forall|k: int| 1 <= k < ri ==> (rule_lhs@[k] as int) < nts,
        decreases n_rules - ri,
    {
        if rule_offsets[ri] > rule_offsets[ri + 1] || rule_offsets[ri + 1] > rule_syms.len() || (ri >= 1 && (rule_lhs[ri] as usize) >= nts) {
            return false;
        }
        ri += 1;
    }
    if !verify_sparse_entries_match_bits(items_bits, entries, total_slots) {
        return false;
    }

    let ghost items_seq = bits_view(items_bits@, total_slots);

    if !verify_provenance_entries_view(
        Ghost(items_seq), entries, actions, gotos, rule_lhs, rule_offsets, rule_syms,
        nullable, first, n_states, n_items, cols, eof_col, nts, initial, sn, ic, total_slots,
    ) {
        return false;
    }

    proof {
        lemma_sparse_entries_imply_provenance_ok(
            items_seq, entries@, actions@, gotos@, rule_lhs@, rule_offsets@, rule_syms@,
            nullable@, first@, n_states, n_items, cols, eof_col, nts, initial, total_slots,
        );
    }
    true
}

#[allow(clippy::too_many_arguments)]
#[verifier::rlimit(500)]
fn verify_provenance_entries_view(
    Ghost(items): Ghost<Seq<bool>>,
    entries: &[ProvEntry],
    actions: &[Action],
    gotos: &[Option<u32>],
    rule_lhs: &[u32],
    rule_offsets: &[usize],
    rule_syms: &[u32],
    nullable: &[bool],
    first: &[bool],
    n_states: usize,
    n_items: usize,
    cols: usize,
    eof_col: usize,
    nts: usize,
    initial: u32,
    sn: usize,
    ic: usize,
    total_slots: usize,
) -> (ok: bool)
    requires
        n_states >= 1 && n_states <= u32::MAX as usize && rule_lhs.len() >= 1 && cols >= 1 && eof_col == cols - 1 && (initial as int) < n_states,
        rule_offsets.len() == rule_lhs.len() + 1 && nullable.len() == nts,
        n_items == rule_syms.len() + rule_lhs.len(),
        sn == n_states * n_items,
        ic == n_items * cols,
        ic >= 1,
        total_slots == sn * cols,
        total_slots == items.len(),
        actions.len() == n_states * cols && gotos.len() == n_states * nts && first.len() == nts * cols,
        forall|k: int| 0 <= k < rule_lhs.len() ==>
            #[trigger] rule_offsets@[k] <= rule_offsets@[k + 1] && rule_offsets@[k + 1] <= rule_syms@.len(),
        forall|k: int| 1 <= k < rule_lhs.len() ==> (rule_lhs@[k] as int) < nts,
        forall|i: int, j: int| 0 <= i < j < entries@.len() ==> entries@[i].slot < entries@[j].slot,
        forall|i: int| 0 <= i < entries@.len() ==> (entries@[i].slot as int) < total_slots && items[entries@[i].slot as int],
        forall|slot: int| 0 <= slot < total_slots && #[trigger] items[slot] ==>
            exists|i: int| 0 <= i < entries@.len() && entries@[i].slot as int == slot,
    ensures
        ok ==> forall|i: int| 0 <= i < entries@.len() ==>
            sparse_entry_ok(items, entries@, actions@, gotos@, rule_lhs@, rule_offsets@, rule_syms@, nullable@, first@, n_states, n_items, cols, eof_col, nts, initial, #[trigger] entries@[i]),
{
    let mut ei: usize = 0;
    while ei < entries.len()
        invariant
            0 <= ei <= entries@.len(),
            n_states >= 1 && n_states <= u32::MAX as usize && rule_lhs.len() >= 1 && cols >= 1 && eof_col == cols - 1 && (initial as int) < n_states,
            rule_offsets.len() == rule_lhs.len() + 1 && nullable.len() == nts,
            n_items == rule_syms.len() + rule_lhs.len(),
            sn == n_states * n_items,
            ic == n_items * cols && ic >= 1,
            total_slots == sn * cols && total_slots == items.len(),
            actions.len() == n_states * cols && gotos.len() == n_states * nts && first.len() == nts * cols,
            forall|k: int| 0 <= k < rule_lhs.len() ==>
                #[trigger] rule_offsets@[k] <= rule_offsets@[k + 1] && rule_offsets@[k + 1] <= rule_syms@.len(),
            forall|k: int| 1 <= k < rule_lhs.len() ==> (rule_lhs@[k] as int) < nts,
            forall|i: int, j: int| 0 <= i < j < entries@.len() ==> entries@[i].slot < entries@[j].slot,
            forall|i: int| 0 <= i < entries@.len() ==> (entries@[i].slot as int) < total_slots && items[entries@[i].slot as int],
            forall|i: int| 0 <= i < ei ==>
                sparse_entry_ok(items, entries@, actions@, gotos@, rule_lhs@, rule_offsets@, rule_syms@, nullable@, first@, n_states, n_items, cols, eof_col, nts, initial, #[trigger] entries@[i]),
        decreases entries.len() - ei,
    {
        if !verify_one_sparse_entry(
            Ghost(items), entries, actions, gotos, rule_lhs, rule_offsets, rule_syms,
            nullable, first, n_states, n_items, cols, eof_col, nts, initial, sn, ic, total_slots, entries[ei],
        ) {
            return false;
        }
        ei += 1;
    }
    true
}

#[allow(clippy::too_many_arguments)]
#[verifier::rlimit(1000)]
#[verifier::loop_isolation(false)]
pub(crate) fn verify_lr1_item_provenance_csr(
    row_offsets: &[u32],
    row_item_ids: &[u32],
    row_la_words: &[u64],
    words: usize,
    entries: &[ProvEntry],
    actions: &[Action],
    gotos: &[Option<u32>],
    rule_lhs: &[u32],
    rule_offsets: &[usize],
    rule_syms: &[u32],
    nullable: &[bool],
    first: &[bool],
    n_states: usize,
    n_items: usize,
    cols: usize,
    eof_col: usize,
    nts: usize,
    initial: u32,
) -> (ok: bool)
    ensures
        ok ==> exists|item_prov: Seq<ItemProv>, item_rank: Seq<u32>|
            #[trigger] lr1_item_provenance_ok(
                csr_dense_view(row_offsets@, row_item_ids@, row_la_words@, n_states, n_items, cols, words),
                item_prov,
                item_rank,
                actions@,
                gotos@,
                rule_lhs@,
                rule_offsets@,
                rule_syms@,
                nullable@,
                first@,
                n_states,
                n_items,
                cols,
                eof_col,
                nts,
                initial,
            ),
{
    let n_rules = rule_lhs.len();
    if n_states == 0 || n_states > u32::MAX as usize || n_rules == 0 || cols == 0 || eof_col != cols - 1 || (initial as usize) >= n_states {
        return false;
    }
    if rule_offsets.len() == 0 || rule_offsets.len() - 1 != n_rules || nullable.len() != nts {
        return false;
    }
    if rule_syms.len().checked_add(n_rules) != Some(n_items) {
        return false;
    }
    let sn = match n_states.checked_mul(n_items) {
        Some(v) => v,
        None => return false,
    };
    let total_slots = match sn.checked_mul(cols) {
        Some(v) => v,
        None => return false,
    };
    let ic = match n_items.checked_mul(cols) {
        Some(v) => v,
        None => return false,
    };
    if ic == 0 || total_slots > u32::MAX as usize {
        return false;
    }
    if n_states.checked_mul(cols) != Some(actions.len())
        || n_states.checked_mul(nts) != Some(gotos.len())
        || nts.checked_mul(cols) != Some(first.len())
    {
        return false;
    }
    let mut ri: usize = 0;
    while ri < n_rules
        invariant
            0 <= ri <= n_rules,
            forall|k: int| 0 <= k < ri ==>
                #[trigger] rule_offsets@[k] <= rule_offsets@[k + 1] && rule_offsets@[k + 1] <= rule_syms@.len(),
            forall|k: int| 1 <= k < ri ==> (rule_lhs@[k] as int) < nts,
        decreases n_rules - ri,
    {
        if rule_offsets[ri] > rule_offsets[ri + 1] || rule_offsets[ri + 1] > rule_syms.len() || (ri >= 1 && (rule_lhs[ri] as usize) >= nts) {
            return false;
        }
        ri += 1;
    }
    if !verify_csr_layout(row_offsets, row_item_ids, row_la_words, n_states, n_items, cols, words)
        || !verify_csr_entries_match(row_offsets, row_item_ids, row_la_words, words, entries, n_states, n_items, cols)
    {
        return false;
    }
    let ghost items_seq = csr_dense_view(row_offsets@, row_item_ids@, row_la_words@, n_states, n_items, cols, words);
    proof {
        reveal(csr_dense_view);
        assert(items_seq.len() == total_slots);
    }
    if !verify_provenance_entries_view(
        Ghost(items_seq), entries, actions, gotos, rule_lhs, rule_offsets, rule_syms,
        nullable, first, n_states, n_items, cols, eof_col, nts, initial, sn, ic, total_slots,
    ) {
        return false;
    }
    proof {
        assert(ri == n_rules);
        assert forall|k: int| 0 <= k < rule_lhs.len() implies
            #[trigger] rule_offsets@[k] <= rule_offsets@[k + 1] && rule_offsets@[k + 1] <= rule_syms@.len() by {
            assert(k < ri as int);
        };
        lemma_sparse_entries_imply_provenance_ok(
            items_seq, entries@, actions@, gotos@, rule_lhs@, rule_offsets@, rule_syms@,
            nullable@, first@, n_states, n_items, cols, eof_col, nts, initial, total_slots,
        );
    }
    true
}

/// Per-item reverse provenance witness justifying why an LR(1) item
/// `(state, rule, dot, la)` is present in a canonical state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ItemProv {
    /// Unused slot (`items[slot] == false`).
    None,
    /// The unique initial augmented start item `(initial, 0, 0, eof_col)`.
    Init,
    /// Dot-advanced from `(prev_state, rule, dot - 1, la)` via `Shift`/`Goto`.
    Advance { prev_state: u32 },
    /// Brought in by closure (`dot == 0`, `rule >= 1`) from `(state, parent_rule, parent_dot, parent_la)`.
    Closure { parent_rule: u32, parent_dot: u32, parent_la: u32 },
}

pub(crate) open spec fn la_in_first_beta_la(
    rule_syms: Seq<u32>,
    nullable: Seq<bool>,
    first: Seq<bool>,
    cols: usize,
    nts: usize,
    beta_start: int,
    beta_end: int,
    parent_la: int,
    la: int,
) -> bool {
    (suffix_nullable(rule_syms, nullable, cols, nts, beta_start, beta_end) && la == parent_la)
        || (exists|p: int|
            beta_start <= p < beta_end
                && suffix_nullable(rule_syms, nullable, cols, nts, beta_start, p)
                && ({
                    let bsym = (#[trigger] rule_syms[p]) as int;
                    if bsym < cols as int {
                        bsym == la
                    } else {
                        let b2 = bsym - (cols as int);
                        0 <= b2 < nts && first[b2 * (cols as int) + la]
                    }
                }))
}

/// Every `true` item in `items` has a strictly lower-ranked provenance witness
/// tracing back to the unique initial item `(initial, 0, 0, eof_col)` via
/// valid `Shift`/`Goto` dot advancement and `FIRST`/`NULLABLE` closure.
pub(crate) open spec fn lr1_item_provenance_ok(
    items: Seq<bool>,
    item_prov: Seq<ItemProv>,
    item_rank: Seq<u32>,
    actions: Seq<Action>,
    gotos: Seq<Option<u32>>,
    rule_lhs: Seq<u32>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    nullable: Seq<bool>,
    first: Seq<bool>,
    n_states: usize,
    n_items: usize,
    cols: usize,
    eof_col: usize,
    nts: usize,
    initial: u32,
) -> bool {
    let n_rules = rule_lhs.len();
    n_states >= 1
        && n_rules >= 1
        && cols >= 1
        && eof_col == cols - 1
        && (initial as int) < n_states
        && n_items == rule_syms.len() + n_rules
        && items.len() == n_states * n_items * cols
        && item_prov.len() == items.len()
        && item_rank.len() == items.len()
        && actions.len() == n_states * cols
        && gotos.len() == n_states * nts
        && rule_offsets.len() == n_rules + 1
        && nullable.len() == nts
        && first.len() == nts * cols
        && (forall|s: int, r: int, dot: int, la: int|
            #![trigger items[item_slot(s, rule_offsets[r] as int + r + dot, la, n_items, cols)]]
            0 <= s < n_states && 0 <= r < n_rules
                && 0 <= dot <= (rule_offsets[r + 1] as int) - (rule_offsets[r] as int)
                && 0 <= la < cols
                && items[item_slot(s, rule_offsets[r] as int + r + dot, la, n_items, cols)]
            ==> {
                let slot = item_slot(s, rule_offsets[r] as int + r + dot, la, n_items, cols);
                match item_prov[slot] {
                    ItemProv::None => false,
                    ItemProv::Init => s == initial as int && r == 0 && dot == 0 && la == eof_col as int,
                    ItemProv::Advance { prev_state } => {
                        let ps = prev_state as int;
                        let prev_slot = item_slot(ps, rule_offsets[r] as int + r + dot - 1, la, n_items, cols);
                        let sym = rule_syms[rule_offsets[r] as int + dot - 1] as int;
                        dot > 0
                            && 0 <= ps < n_states
                            && items[prev_slot]
                            && item_rank[prev_slot] < item_rank[slot]
                            && if sym < cols as int {
                                actions[ps * (cols as int) + sym] == Action::Shift(s as u32)
                            } else {
                                let b = sym - (cols as int);
                                0 <= b < nts && gotos[ps * (nts as int) + b] == Some(s as u32)
                            }
                    }
                    ItemProv::Closure { parent_rule, parent_dot, parent_la } => {
                        let pr = parent_rule as int;
                        let pd = parent_dot as int;
                        let pla = parent_la as int;
                        dot == 0
                            && 1 <= r
                            && 0 <= pr < n_rules
                            && 0 <= pd < (rule_offsets[pr + 1] as int) - (rule_offsets[pr] as int)
                            && 0 <= pla < cols
                            && ({
                                let p_slot = item_slot(s, rule_offsets[pr] as int + pr + pd, pla, n_items, cols);
                                let sym = rule_syms[rule_offsets[pr] as int + pd] as int;
                                items[p_slot]
                                    && item_rank[p_slot] < item_rank[slot]
                                    && sym >= cols as int
                                    && sym - (cols as int) == rule_lhs[r] as int
                                    && la_in_first_beta_la(
                                        rule_syms,
                                        nullable,
                                        first,
                                        cols,
                                        nts,
                                        rule_offsets[pr] as int + pd + 1,
                                        rule_offsets[pr + 1] as int,
                                        pla,
                                        la,
                                    )
                            })
                    }
                }
            })
}

#[allow(clippy::too_many_arguments)]
fn check_la_in_first_beta_la(
    rule_syms: &[u32],
    nullable: &[bool],
    first: &[bool],
    cols: usize,
    nts: usize,
    beta_start: usize,
    beta_end: usize,
    parent_la: usize,
    la: usize,
) -> (ok: bool)
    requires
        cols >= 1,
        nullable@.len() == nts,
        first@.len() == nts * cols,
        first@.len() <= usize::MAX,
        beta_start <= beta_end <= rule_syms@.len(),
        parent_la < cols,
        la < cols,
    ensures
        ok ==> la_in_first_beta_la(
            rule_syms@,
            nullable@,
            first@,
            cols,
            nts,
            beta_start as int,
            beta_end as int,
            parent_la as int,
            la as int,
        ),
    no_unwind
{
    let mut p = beta_start;
    let mut prefix_nullable = true;
    while p < beta_end && prefix_nullable
        invariant
            beta_start <= p <= beta_end <= rule_syms@.len(),
            cols >= 1,
            nullable@.len() == nts,
            first@.len() == nts * cols,
            first@.len() <= usize::MAX,
            la < cols,
            prefix_nullable ==> suffix_nullable(rule_syms@, nullable@, cols, nts, beta_start as int, p as int),
        decreases beta_end - p,
    {
        let bsym = rule_syms[p] as usize;
        if bsym < cols {
            if bsym == la {
                return true;
            }
            prefix_nullable = false;
        } else {
            let b2 = bsym - cols;
            if b2 >= nts {
                return false;
            }
            proof {
                assert((b2 as int) * (cols as int) + (la as int) < (nts as int) * (cols as int)) by (nonlinear_arith)
                    requires b2 < nts, la < cols;
            }
            if first[b2 * cols + la] {
                return true;
            }
            if !nullable[b2] {
                prefix_nullable = false;
            }
        }
        p += 1;
    }
    prefix_nullable && la == parent_la
}

#[allow(clippy::too_many_arguments)]
#[verifier::rlimit(40)]
pub(crate) fn verify_lr1_item_provenance(
    items: &[bool],
    item_prov: &[ItemProv],
    item_rank: &[u32],
    actions: &[Action],
    gotos: &[Option<u32>],
    rule_lhs: &[u32],
    rule_offsets: &[usize],
    rule_syms: &[u32],
    nullable: &[bool],
    first: &[bool],
    n_states: usize,
    n_items: usize,
    cols: usize,
    eof_col: usize,
    nts: usize,
    initial: u32,
) -> (ok: bool)
    ensures
        ok ==> lr1_item_provenance_ok(
            items@,
            item_prov@,
            item_rank@,
            actions@,
            gotos@,
            rule_lhs@,
            rule_offsets@,
            rule_syms@,
            nullable@,
            first@,
            n_states,
            n_items,
            cols,
            eof_col,
            nts,
            initial,
        ),
    no_unwind
{
    let n_rules = rule_lhs.len();
    if n_states == 0 || n_states > u32::MAX as usize || n_rules == 0 || cols == 0 || eof_col != cols - 1 || (initial as usize) >= n_states {
        return false;
    }
    if rule_offsets.len() == 0 || rule_offsets.len() - 1 != n_rules || nullable.len() != nts {
        return false;
    }
    match rule_syms.len().checked_add(n_rules) {
        Some(ni) if ni == n_items => {}
        _ => return false,
    }
    let state_items = match n_states.checked_mul(n_items) {
        Some(v) => v,
        None => return false,
    };
    match state_items.checked_mul(cols) {
        Some(len) if len == items.len() && len == item_prov.len() && len == item_rank.len() => {}
        _ => return false,
    }
    match n_states.checked_mul(cols) {
        Some(len) if len == actions.len() => {}
        _ => return false,
    }
    match n_states.checked_mul(nts) {
        Some(len) if len == gotos.len() => {}
        _ => return false,
    }
    match nts.checked_mul(cols) {
        Some(len) if len == first.len() => {}
        _ => return false,
    }
    let mut r: usize = 0;
    while r < n_rules
        invariant
            0 <= r <= n_rules == rule_lhs@.len(),
            rule_offsets@.len() == n_rules + 1,
            forall|ri: int| 0 <= ri < r ==>
                #[trigger] rule_offsets@[ri] <= rule_offsets@[ri + 1]
                    && rule_offsets@[ri + 1] <= rule_syms@.len(),
        decreases n_rules - r,
    {
        if rule_offsets[r] > rule_offsets[r + 1] || rule_offsets[r + 1] > rule_syms.len() {
            return false;
        }
        r += 1;
    }

    let mut s: usize = 0;
    while s < n_states
        invariant
            0 <= s <= n_states,
            n_states <= u32::MAX as usize,
            n_rules == rule_lhs@.len(),
            n_rules >= 1,
            cols >= 1,
            eof_col == cols - 1,
            n_items == rule_syms@.len() + n_rules,
            state_items == n_states * n_items,
            items@.len() == state_items * cols,
            items@.len() <= usize::MAX,
            item_prov@.len() == items@.len(),
            item_rank@.len() == items@.len(),
            actions@.len() == n_states * cols,
            actions@.len() <= usize::MAX,
            gotos@.len() == n_states * nts,
            gotos@.len() <= usize::MAX,
            first@.len() == nts * cols,
            first@.len() <= usize::MAX,
            nullable@.len() == nts,
            rule_offsets@.len() == n_rules + 1,
            forall|ri: int| 0 <= ri < n_rules ==>
                #[trigger] rule_offsets@[ri] <= rule_offsets@[ri + 1]
                    && rule_offsets@[ri + 1] <= rule_syms@.len(),
            forall|si: int, ri: int, dot: int, la: int|
                #![trigger items@[item_slot(si, rule_offsets@[ri] as int + ri + dot, la, n_items, cols)]]
                0 <= si < s && 0 <= ri < n_rules
                    && 0 <= dot <= (rule_offsets@[ri + 1] as int) - (rule_offsets@[ri] as int)
                    && 0 <= la < cols
                    && items@[item_slot(si, rule_offsets@[ri] as int + ri + dot, la, n_items, cols)]
                ==> {
                    let slot = item_slot(si, rule_offsets@[ri] as int + ri + dot, la, n_items, cols);
                    match item_prov@[slot] {
                        ItemProv::None => false,
                        ItemProv::Init => si == initial as int && ri == 0 && dot == 0 && la == eof_col as int,
                        ItemProv::Advance { prev_state } => {
                            let ps = prev_state as int;
                            let prev_slot = item_slot(ps, rule_offsets@[ri] as int + ri + dot - 1, la, n_items, cols);
                            let sym = rule_syms@[rule_offsets@[ri] as int + dot - 1] as int;
                            dot > 0
                                && 0 <= ps < n_states
                                && items@[prev_slot]
                                && item_rank@[prev_slot] < item_rank@[slot]
                                && if sym < cols as int {
                                    actions@[ps * (cols as int) + sym] == Action::Shift(si as u32)
                                } else {
                                    let b = sym - (cols as int);
                                    0 <= b < nts && gotos@[ps * (nts as int) + b] == Some(si as u32)
                                }
                        }
                        ItemProv::Closure { parent_rule, parent_dot, parent_la } => {
                            let pr = parent_rule as int;
                            let pd = parent_dot as int;
                            let pla = parent_la as int;
                            dot == 0
                                && 1 <= ri
                                && 0 <= pr < n_rules
                                && 0 <= pd < (rule_offsets@[pr + 1] as int) - (rule_offsets@[pr] as int)
                                && 0 <= pla < cols
                                && ({
                                    let p_slot = item_slot(si, rule_offsets@[pr] as int + pr + pd, pla, n_items, cols);
                                    let sym = rule_syms@[rule_offsets@[pr] as int + pd] as int;
                                    items@[p_slot]
                                        && item_rank@[p_slot] < item_rank@[slot]
                                        && sym >= cols as int
                                        && sym - (cols as int) == rule_lhs@[ri] as int
                                        && la_in_first_beta_la(
                                            rule_syms@,
                                            nullable@,
                                            first@,
                                            cols,
                                            nts,
                                            rule_offsets@[pr] as int + pd + 1,
                                            rule_offsets@[pr + 1] as int,
                                            pla,
                                            la,
                                        )
                                })
                        }
                    }
                },
        decreases n_states - s,
    {
        proof {
            assert((s as int) * (n_items as int) + (n_items as int) <= (state_items as int)) by (nonlinear_arith)
                requires s < n_states, n_items >= 1, state_items == n_states * n_items;
        }
        let s_item_base = s * n_items;
        let mut r: usize = 0;
        while r < n_rules
            invariant
                0 <= s < n_states,
                n_states <= u32::MAX as usize,
                0 <= r <= n_rules == rule_lhs@.len(),
                n_rules >= 1,
                cols >= 1,
                eof_col == cols - 1,
                n_items == rule_syms@.len() + n_rules,
                state_items == n_states * n_items,
                items@.len() == state_items * cols,
                items@.len() <= usize::MAX,
                item_prov@.len() == items@.len(),
                item_rank@.len() == items@.len(),
                actions@.len() == n_states * cols,
                actions@.len() <= usize::MAX,
                gotos@.len() == n_states * nts,
                gotos@.len() <= usize::MAX,
                first@.len() == nts * cols,
                first@.len() <= usize::MAX,
                nullable@.len() == nts,
                s_item_base == s * n_items,
                s_item_base + n_items <= state_items,
                rule_offsets@.len() == n_rules + 1,
                forall|ri: int| 0 <= ri < n_rules ==>
                    #[trigger] rule_offsets@[ri] <= rule_offsets@[ri + 1]
                        && rule_offsets@[ri + 1] <= rule_syms@.len(),
                forall|ri: int, dot: int, la: int|
                    #![trigger items@[item_slot(s as int, rule_offsets@[ri] as int + ri + dot, la, n_items, cols)]]
                    0 <= ri < r
                        && 0 <= dot <= (rule_offsets@[ri + 1] as int) - (rule_offsets@[ri] as int)
                        && 0 <= la < cols
                        && items@[item_slot(s as int, rule_offsets@[ri] as int + ri + dot, la, n_items, cols)]
                    ==> {
                        let slot = item_slot(s as int, rule_offsets@[ri] as int + ri + dot, la, n_items, cols);
                        match item_prov@[slot] {
                            ItemProv::None => false,
                            ItemProv::Init => s == initial as usize && ri == 0 && dot == 0 && la == eof_col as int,
                            ItemProv::Advance { prev_state } => {
                                let ps = prev_state as int;
                                let prev_slot = item_slot(ps, rule_offsets@[ri] as int + ri + dot - 1, la, n_items, cols);
                                let sym = rule_syms@[rule_offsets@[ri] as int + dot - 1] as int;
                                dot > 0
                                    && 0 <= ps < n_states
                                    && items@[prev_slot]
                                    && item_rank@[prev_slot] < item_rank@[slot]
                                    && if sym < cols as int {
                                        actions@[ps * (cols as int) + sym] == Action::Shift(s as u32)
                                    } else {
                                        let b = sym - (cols as int);
                                        0 <= b < nts && gotos@[ps * (nts as int) + b] == Some(s as u32)
                                    }
                            }
                            ItemProv::Closure { parent_rule, parent_dot, parent_la } => {
                                let pr = parent_rule as int;
                                let pd = parent_dot as int;
                                let pla = parent_la as int;
                                dot == 0
                                    && 1 <= ri
                                    && 0 <= pr < n_rules
                                    && 0 <= pd < (rule_offsets@[pr + 1] as int) - (rule_offsets@[pr] as int)
                                    && 0 <= pla < cols
                                    && ({
                                        let p_slot = item_slot(s as int, rule_offsets@[pr] as int + pr + pd, pla, n_items, cols);
                                        let sym = rule_syms@[rule_offsets@[pr] as int + pd] as int;
                                        items@[p_slot]
                                            && item_rank@[p_slot] < item_rank@[slot]
                                            && sym >= cols as int
                                            && sym - (cols as int) == rule_lhs@[ri] as int
                                            && la_in_first_beta_la(
                                                rule_syms@,
                                                nullable@,
                                                first@,
                                                cols,
                                                nts,
                                                rule_offsets@[pr] as int + pd + 1,
                                                rule_offsets@[pr + 1] as int,
                                                pla,
                                                la,
                                            )
                                    })
                            }
                        }
                    },
            decreases n_rules - r,
        {
            let r_start = rule_offsets[r];
            let r_end = rule_offsets[r + 1];
            let rhs_len = r_end - r_start;
            let mut dot: usize = 0;
            while dot <= rhs_len
                invariant
                    0 <= s < n_states,
                    n_states <= u32::MAX as usize,
                    0 <= r < n_rules == rule_lhs@.len(),
                    r_start == rule_offsets@[r as int],
                    r_end == rule_offsets@[r as int + 1],
                    r_start <= r_end <= rule_syms@.len(),
                    rhs_len == r_end - r_start,
                    0 <= dot <= rhs_len + 1,
                    cols >= 1,
                    eof_col == cols - 1,
                    n_items == rule_syms@.len() + n_rules,
                    state_items == n_states * n_items,
                    items@.len() == state_items * cols,
                    items@.len() <= usize::MAX,
                    item_prov@.len() == items@.len(),
                    item_rank@.len() == items@.len(),
                    actions@.len() == n_states * cols,
                    actions@.len() <= usize::MAX,
                    gotos@.len() == n_states * nts,
                    gotos@.len() <= usize::MAX,
                    first@.len() == nts * cols,
                    first@.len() <= usize::MAX,
                    nullable@.len() == nts,
                    s_item_base == s * n_items,
                    s_item_base + n_items <= state_items,
                    rule_offsets@.len() == n_rules + 1,
                    forall|ri: int| 0 <= ri < n_rules ==>
                        #[trigger] rule_offsets@[ri] <= rule_offsets@[ri + 1]
                            && rule_offsets@[ri + 1] <= rule_syms@.len(),
                    forall|di: int, la: int|
                        #![trigger items@[item_slot(s as int, r_start + r + di, la, n_items, cols)]]
                        0 <= di < dot && 0 <= la < cols
                            && items@[item_slot(s as int, r_start + r + di, la, n_items, cols)]
                        ==> {
                            let slot = item_slot(s as int, r_start + r + di, la, n_items, cols);
                            match item_prov@[slot] {
                                ItemProv::None => false,
                                ItemProv::Init => s == initial as usize && r == 0 && di == 0 && la == eof_col as int,
                                ItemProv::Advance { prev_state } => {
                                    let ps = prev_state as int;
                                    let prev_slot = item_slot(ps, r_start + r + di - 1, la, n_items, cols);
                                    let sym = rule_syms@[r_start + di - 1] as int;
                                    di > 0
                                        && 0 <= ps < n_states
                                        && items@[prev_slot]
                                        && item_rank@[prev_slot] < item_rank@[slot]
                                        && if sym < cols as int {
                                            actions@[ps * (cols as int) + sym] == Action::Shift(s as u32)
                                        } else {
                                            let b = sym - (cols as int);
                                            0 <= b < nts && gotos@[ps * (nts as int) + b] == Some(s as u32)
                                        }
                                }
                                ItemProv::Closure { parent_rule, parent_dot, parent_la } => {
                                    let pr = parent_rule as int;
                                    let pd = parent_dot as int;
                                    let pla = parent_la as int;
                                    di == 0
                                        && 1 <= r
                                        && 0 <= pr < n_rules
                                        && 0 <= pd < (rule_offsets@[pr + 1] as int) - (rule_offsets@[pr] as int)
                                        && 0 <= pla < cols
                                        && ({
                                            let p_slot = item_slot(s as int, rule_offsets@[pr] as int + pr + pd, pla, n_items, cols);
                                            let sym = rule_syms@[rule_offsets@[pr] as int + pd] as int;
                                            items@[p_slot]
                                                && item_rank@[p_slot] < item_rank@[slot]
                                                && sym >= cols as int
                                                && sym - (cols as int) == rule_lhs@[r as int] as int
                                                && la_in_first_beta_la(
                                                    rule_syms@,
                                                    nullable@,
                                                    first@,
                                                    cols,
                                                    nts,
                                                    rule_offsets@[pr] as int + pd + 1,
                                                    rule_offsets@[pr + 1] as int,
                                                    pla,
                                                    la,
                                                )
                                        })
                                }
                            }
                        },
                decreases rhs_len + 1 - dot,
            {
                let cur_item = r_start + r + dot;
                proof {
                    assert(((s_item_base + cur_item) as int) * (cols as int) + (cols as int) <= items@.len()) by (nonlinear_arith)
                        requires
                            s_item_base + cur_item < state_items,
                            cols >= 1,
                            items@.len() == (state_items as int) * (cols as int);
                }
                let cur_base = (s_item_base + cur_item) * cols;
                let mut la: usize = 0;
                while la < cols
                    invariant
                        0 <= s < n_states,
                        n_states <= u32::MAX as usize,
                        0 <= r < n_rules == rule_lhs@.len(),
                        r_start == rule_offsets@[r as int],
                        r_end == rule_offsets@[r as int + 1],
                        r_start <= r_end <= rule_syms@.len(),
                        dot <= rhs_len,
                        rhs_len == r_end - r_start,
                        0 <= la <= cols,
                        cols >= 1,
                        eof_col == cols - 1,
                        n_items == rule_syms@.len() + n_rules,
                        state_items == n_states * n_items,
                        cur_item == r_start + r + dot,
                        cur_item < n_items,
                        cur_base == (s_item_base + cur_item) * cols,
                        cur_base + cols <= items@.len(),
                        items@.len() == state_items * cols,
                        items@.len() <= usize::MAX,
                        item_prov@.len() == items@.len(),
                        item_rank@.len() == items@.len(),
                        actions@.len() == n_states * cols,
                        actions@.len() <= usize::MAX,
                        gotos@.len() == n_states * nts,
                        gotos@.len() <= usize::MAX,
                        first@.len() == nts * cols,
                        first@.len() <= usize::MAX,
                        nullable@.len() == nts,
                        s_item_base == s * n_items,
                        s_item_base + n_items <= state_items,
                        rule_offsets@.len() == n_rules + 1,
                        forall|ri: int| 0 <= ri < n_rules ==>
                            #[trigger] rule_offsets@[ri] <= rule_offsets@[ri + 1]
                                && rule_offsets@[ri + 1] <= rule_syms@.len(),
                        forall|lai: int| 0 <= lai < la && #[trigger] items@[cur_base + lai] ==> {
                            let slot = cur_base + lai;
                            match item_prov@[slot] {
                                ItemProv::None => false,
                                ItemProv::Init => s == initial as usize && r == 0 && dot == 0 && lai == eof_col as int,
                                ItemProv::Advance { prev_state } => {
                                    let ps = prev_state as int;
                                    let prev_slot = item_slot(ps, (cur_item as int) - 1, lai, n_items, cols);
                                    let sym = rule_syms@[r_start + dot - 1] as int;
                                    dot > 0
                                        && 0 <= ps < n_states
                                        && items@[prev_slot]
                                        && item_rank@[prev_slot] < item_rank@[slot]
                                        && if sym < cols as int {
                                            actions@[ps * (cols as int) + sym] == Action::Shift(s as u32)
                                        } else {
                                            let b = sym - (cols as int);
                                            0 <= b < nts && gotos@[ps * (nts as int) + b] == Some(s as u32)
                                        }
                                }
                                ItemProv::Closure { parent_rule, parent_dot, parent_la } => {
                                    let pr = parent_rule as int;
                                    let pd = parent_dot as int;
                                    let pla = parent_la as int;
                                    dot == 0
                                        && 1 <= r
                                        && 0 <= pr < n_rules
                                        && 0 <= pd < (rule_offsets@[pr + 1] as int) - (rule_offsets@[pr] as int)
                                        && 0 <= pla < cols
                                        && ({
                                            let p_slot = item_slot(s as int, rule_offsets@[pr] as int + pr + pd, pla, n_items, cols);
                                            let sym = rule_syms@[rule_offsets@[pr] as int + pd] as int;
                                            items@[p_slot]
                                                && item_rank@[p_slot] < item_rank@[slot]
                                                && sym >= cols as int
                                                && sym - (cols as int) == rule_lhs@[r as int] as int
                                                && la_in_first_beta_la(
                                                    rule_syms@,
                                                    nullable@,
                                                    first@,
                                                    cols,
                                                    nts,
                                                    rule_offsets@[pr] as int + pd + 1,
                                                    rule_offsets@[pr + 1] as int,
                                                    pla,
                                                    lai,
                                                )
                                        })
                                }
                            }
                        },
                    decreases cols - la,
                {
                    let slot = cur_base + la;
                    if items[slot] {
                        match item_prov[slot] {
                            ItemProv::None => return false,
                            ItemProv::Init => {
                                if s != initial as usize || r != 0 || dot != 0 || la != eof_col {
                                    return false;
                                }
                            }
                            ItemProv::Advance { prev_state } => {
                                let ps = prev_state as usize;
                                if dot == 0 || ps >= n_states {
                                    return false;
                                }
                                let prev_item = cur_item - 1;
                                proof {
                                    assert((ps as int) * (n_items as int) + (prev_item as int) < (state_items as int)) by (nonlinear_arith)
                                        requires ps < n_states, prev_item < n_items, state_items == n_states * n_items;
                                    assert(((ps as int) * (n_items as int) + (prev_item as int)) * (cols as int) + (la as int) < items@.len()) by (nonlinear_arith)
                                        requires
                                            (ps as int) * (n_items as int) + (prev_item as int) < (state_items as int),
                                            la < cols,
                                            items@.len() == (state_items as int) * (cols as int);
                                }
                                let prev_slot = (ps * n_items + prev_item) * cols + la;
                                if !items[prev_slot] || item_rank[prev_slot] >= item_rank[slot] {
                                    return false;
                                }
                                let sym = rule_syms[r_start + dot - 1] as usize;
                                if sym < cols {
                                    proof {
                                        assert((ps as int) * (cols as int) + (sym as int) < (n_states as int) * (cols as int)) by (nonlinear_arith)
                                            requires ps < n_states, sym < cols;
                                    }
                                    match actions[ps * cols + sym] {
                                        Action::Shift(t) => {
                                            if t as usize != s {
                                                return false;
                                            }
                                        }
                                        _ => return false,
                                    }
                                } else {
                                    let b = sym - cols;
                                    if b >= nts {
                                        return false;
                                    }
                                    proof {
                                        assert((ps as int) * (nts as int) + (b as int) < (n_states as int) * (nts as int)) by (nonlinear_arith)
                                            requires ps < n_states, b < nts;
                                    }
                                    match gotos[ps * nts + b] {
                                        Some(t) => {
                                            if t as usize != s {
                                                return false;
                                            }
                                        }
                                        None => return false,
                                    }
                                }
                            }
                            ItemProv::Closure { parent_rule, parent_dot, parent_la } => {
                                let pr = parent_rule as usize;
                                let pd = parent_dot as usize;
                                let pla = parent_la as usize;
                                if dot != 0 || r == 0 || pr >= n_rules || pla >= cols {
                                    return false;
                                }
                                proof {
                                    assert(rule_offsets@[pr as int] <= rule_offsets@[pr as int + 1]);
                                }
                                let pr_start = rule_offsets[pr];
                                let pr_end = rule_offsets[pr + 1];
                                if pd >= pr_end - pr_start {
                                    return false;
                                }
                                let p_item = pr_start + pr + pd;
                                proof {
                                    assert(((s_item_base + p_item) as int) * (cols as int) + (pla as int) < items@.len()) by (nonlinear_arith)
                                        requires
                                            s_item_base + p_item < state_items,
                                            pla < cols,
                                            items@.len() == (state_items as int) * (cols as int);
                                }
                                let p_slot = (s_item_base + p_item) * cols + pla;
                                if !items[p_slot] || item_rank[p_slot] >= item_rank[slot] {
                                    return false;
                                }
                                let sym = rule_syms[pr_start + pd] as usize;
                                if sym < cols || sym - cols != rule_lhs[r] as usize {
                                    return false;
                                }
                                if !check_la_in_first_beta_la(
                                    rule_syms,
                                    nullable,
                                    first,
                                    cols,
                                    nts,
                                    pr_start + pd + 1,
                                    pr_end,
                                    pla,
                                    la,
                                ) {
                                    return false;
                                }
                            }
                        }
                    }
                    la += 1;
                }
                dot += 1;
            }
            r += 1;
        }
        s += 1;
    }
    true
}

#[verifier::opaque]
pub(crate) open spec fn canon_core_bits_ok(
    items: Seq<bool>,
    core_bits: Seq<u64>,
    n_states: usize,
    n_items: usize,
    cols: usize,
) -> bool {
    n_states >= 1
        && n_items >= 1
        && cols >= 1
        && items.len() == n_states * n_items * cols
        && n_states * n_items <= core_bits.len() * 64
        && (forall|s: int, item_id: int|
            0 <= s < n_states && 0 <= item_id < n_items ==>
                #[trigger] bit_at(core_bits, s * (n_items as int) + item_id)
                    == core_has_item(items, s, item_id, n_items, cols))
}

#[verifier::rlimit(30)]
#[verifier::loop_isolation(false)]
pub(crate) fn verify_canon_core_bits(
    items: &ItemSource,
    core_bits: &[u64],
    n_states: usize,
    n_items: usize,
    cols: usize,
) -> (ok: bool)
    requires
        item_source_wf(items, n_states, n_items, cols),
        (n_items as int) * (cols as int) <= usize::MAX as int,
        n_states * n_items * cols <= usize::MAX as int,
    ensures
        ok ==> canon_core_bits_ok(item_source_view(items, n_states, n_items, cols), core_bits@, n_states, n_items, cols),
{
    if n_states == 0 || n_items == 0 || cols == 0 {
        return false;
    }
    let sn = match n_states.checked_mul(n_items) {
        Some(v) => v,
        None => return false,
    };
    let total_slots = match sn.checked_mul(cols) {
        Some(v) => v,
        None => return false,
    };
    if core_bits.len() < sn / 64 + if sn % 64 != 0 { 1 } else { 0 } {
        return false;
    }
    let mut s: usize = 0;
    let mut s_base: usize = 0;
    while s < n_states
        invariant
            0 <= s <= n_states,
            s_base == s * n_items,
            forall|si: int, id: int|
                0 <= si < s && 0 <= id < n_items ==>
                    #[trigger] bit_at(core_bits@, si * (n_items as int) + id)
                        == core_has_item(item_source_view(items, n_states, n_items, cols), si, id, n_items, cols),
        decreases n_states - s,
    {
        let mut item_id: usize = 0;
        while item_id < n_items
            invariant
                0 <= item_id <= n_items,
                0 <= s < n_states,
                s_base == s * n_items,
                forall|id: int|
                    0 <= id < item_id ==>
                        #[trigger] bit_at(core_bits@, (s as int) * (n_items as int) + id)
                            == core_has_item(item_source_view(items, n_states, n_items, cols), s as int, id, n_items, cols),
            decreases n_items - item_id,
        {
            assert(0 <= (s_base as int) + (item_id as int) < (sn as int)) by (nonlinear_arith)
                requires
        item_source_wf(items, n_states, n_items, cols),
                    0 <= (s as int) < n_states,
                    0 <= (item_id as int) < n_items,
                    s_base == s * n_items,
                    (sn as int) == (n_states as int) * (n_items as int);
            assert(0 <= ((s_base as int) + (item_id as int)) * (cols as int) + (cols as int) <= (total_slots as int)) by (nonlinear_arith)
                requires
                    0 <= (s_base as int) + (item_id as int) < (sn as int),
                    cols >= 1,
                    (total_slots as int) == (sn as int) * (cols as int);
            let slot_base = (s_base + item_id) * cols;
            let has = exec_item_source_range_any(items, slot_base, cols, n_states, n_items, cols);
            if exec_bit_at(core_bits, s_base + item_id) != has {
                return false;
            }
            proof {
                let items_seq = item_source_view(items, n_states, n_items, cols);
                if has {
                    let k = choose|k: int| 0 <= k < cols && #[trigger] items_seq[slot_base as int + k];
                    assert(items_seq[item_slot(s as int, item_id as int, k, n_items, cols)]);
                } else {
                    assert forall|la: int| 0 <= la < cols implies !items_seq[item_slot(s as int, item_id as int, la, n_items, cols)] by {
                        assert(item_slot(s as int, item_id as int, la, n_items, cols) == slot_base as int + la);
                    };
                }
            }
            item_id += 1;
        }
        assert((s_base as int) + (n_items as int) == ((s as int) + 1) * (n_items as int) && (s_base as int) + (n_items as int) <= (sn as int)) by (nonlinear_arith)
            requires s_base == s * n_items, s < n_states, n_items >= 1, sn == n_states * n_items;
        s_base += n_items;
        s += 1;
    }
    proof { reveal(canon_core_bits_ok); }
    true
}

/// Bit-packed, O(1)-core-lookup Verus-verified validator for `lr1_reverse_advance_ok`.
#[verifier::rlimit(40)]
#[verifier::loop_isolation(false)]
pub(crate) fn verify_lr1_reverse_advance_bits(
    items: &ItemSource,
    core_bits: &[u64],
    actions: &[Action],
    gotos: &[Option<u32>],
    rule_offsets: &[usize],
    rule_syms: &[u32],
    n_states: usize,
    n_items: usize,
    cols: usize,
    nts: usize,
    n_rules: usize,
    initial: u32,
) -> (ok: bool)
    requires
        item_source_wf(items, n_states, n_items, cols),
        canon_core_bits_ok(item_source_view(items, n_states, n_items, cols), core_bits@, n_states, n_items, cols),
        (n_items as int) * (cols as int) <= usize::MAX as int,
        n_states * n_items * cols <= usize::MAX as int,
    ensures
        ok ==> lr1_reverse_advance_ok(
            item_source_view(items, n_states, n_items, cols),
            actions@, gotos@, rule_offsets@, rule_syms@,
            n_states, n_items, cols, nts, n_rules, initial,
        ),
{
    if n_states == 0 || n_rules == 0 || cols == 0 || (initial as usize) >= n_states {
        return false;
    }
    if rule_syms.len().checked_add(n_rules) != Some(n_items) {
        return false;
    }
    let sn = match n_states.checked_mul(n_items) {
        Some(v) => v,
        None => return false,
    };
    let total_slots = match sn.checked_mul(cols) {
        Some(v) => v,
        None => return false,
    };
    if n_states.checked_mul(cols) != Some(actions.len())
        || n_states.checked_mul(nts) != Some(gotos.len())
        || n_rules.checked_add(1) != Some(rule_offsets.len())
    {
        return false;
    }
    let mut ri_chk: usize = 0;
    while ri_chk < n_rules
        invariant
            0 <= ri_chk <= n_rules,
            forall|r: int| 0 <= r < ri_chk ==>
                #[trigger] rule_offsets@[r] <= rule_offsets@[r + 1] && rule_offsets@[r + 1] <= rule_syms@.len(),
        decreases n_rules - ri_chk,
    {
        if rule_offsets[ri_chk] > rule_offsets[ri_chk + 1] || rule_offsets[ri_chk + 1] > rule_syms.len() {
            return false;
        }
        ri_chk += 1;
    }
    let ghost items_seq = item_source_view(items, n_states, n_items, cols);
    proof { reveal(canon_core_bits_ok); }

    // 1. Initial state has no dot > 0 items.
    let mut r0: usize = 0;
    while r0 < n_rules
        invariant
            0 <= r0 <= n_rules,
            forall|r: int, dot: int|
                0 <= r < r0 && 1 <= dot <= (rule_offsets@[r + 1] as int) - (rule_offsets@[r] as int) ==>
                    !#[trigger] core_has_item(items_seq, initial as int, rule_offsets@[r] as int + r + dot, n_items, cols),
        decreases n_rules - r0,
    {
        let start = rule_offsets[r0];
        let end = rule_offsets[r0 + 1];
        let rhs_len = end - start;
        let mut dot: usize = 1;
        while dot <= rhs_len
            invariant
                1 <= dot <= rhs_len + 1,
                forall|d: int| 1 <= d < dot ==>
                    !#[trigger] core_has_item(items_seq, initial as int, start as int + r0 as int + d, n_items, cols),
            decreases rhs_len + 1 - dot,
        {
            let item_id = start + r0 + dot;
            assert(0 <= (initial as int) * (n_items as int) + (item_id as int) < (sn as int)) by (nonlinear_arith)
                requires
                    0 <= (initial as int) < n_states,
                    0 <= (item_id as int) < n_items,
                    (sn as int) == (n_states as int) * (n_items as int);
            if exec_bit_at(core_bits, (initial as usize) * n_items + item_id) {
                return false;
            }
            dot += 1;
        }
        r0 += 1;
    }

    // 2. Shift reverse-advance.
    let mut u: usize = 0;
    let mut u_act: usize = 0;
    let mut u_core: usize = 0;
    while u < n_states
        invariant
            0 <= u <= n_states,
            u_act == u * cols,
            u_core == u * n_items,
            forall|ui: int, ci: int, t: u32, r: int, dot: int|
                #![trigger actions@[ui * (cols as int) + ci], core_has_item(items_seq, t as int, rule_offsets@[r] as int + r + dot, n_items, cols)]
                0 <= ui < u && 0 <= ci < cols && 0 <= r < n_rules
                    && 1 <= dot <= (rule_offsets@[r + 1] as int) - (rule_offsets@[r] as int)
                    && actions@[ui * (cols as int) + ci] == Action::Shift(t)
                    && core_has_item(items_seq, t as int, rule_offsets@[r] as int + r + dot, n_items, cols)
                ==> (t as int) < n_states
                    && (rule_syms@[rule_offsets@[r] as int + dot - 1] as int) == ci
                    && core_has_item(items_seq, ui, rule_offsets@[r] as int + r + dot - 1, n_items, cols),
        decreases n_states - u,
    {
        assert((u as int) * (cols as int) + (cols as int) <= actions.len()) by (nonlinear_arith)
            requires 0 <= (u as int) < n_states, cols >= 1, actions.len() == (n_states as int) * (cols as int);
        assert((u as int) * (n_items as int) + (n_items as int) <= (sn as int)) by (nonlinear_arith)
            requires 0 <= (u as int) < n_states, n_items >= 1, (sn as int) == (n_states as int) * (n_items as int);
        let mut c: usize = 0;
        while c < cols
            invariant
                0 <= c <= cols,
                forall|ci: int, t: u32, r: int, dot: int|
                    #![trigger actions@[u as int * (cols as int) + ci], core_has_item(items_seq, t as int, rule_offsets@[r] as int + r + dot, n_items, cols)]
                    0 <= ci < c && 0 <= r < n_rules
                        && 1 <= dot <= (rule_offsets@[r + 1] as int) - (rule_offsets@[r] as int)
                        && actions@[u as int * (cols as int) + ci] == Action::Shift(t)
                        && core_has_item(items_seq, t as int, rule_offsets@[r] as int + r + dot, n_items, cols)
                    ==> (t as int) < n_states
                        && (rule_syms@[rule_offsets@[r] as int + dot - 1] as int) == ci
                        && core_has_item(items_seq, u as int, rule_offsets@[r] as int + r + dot - 1, n_items, cols),
            decreases cols - c,
        {
            if let Action::Shift(t) = actions[u_act + c] {
                if (t as usize) >= n_states {
                    return false;
                }
                assert(0 <= (t as int) * (n_items as int) + (n_items as int) <= (sn as int)) by (nonlinear_arith)
                    requires 0 <= (t as int) < n_states, n_items >= 1, (sn as int) == (n_states as int) * (n_items as int);
                let t_core = (t as usize) * n_items;
                let mut r: usize = 0;
                while r < n_rules
                    invariant
                        0 <= r <= n_rules,
                        forall|ri: int, dot: int|
                            0 <= ri < r && 1 <= dot <= (rule_offsets@[ri + 1] as int) - (rule_offsets@[ri] as int)
                                && #[trigger] core_has_item(items_seq, t as int, rule_offsets@[ri] as int + ri + dot, n_items, cols)
                            ==> (rule_syms@[rule_offsets@[ri] as int + dot - 1] as int) == (c as int)
                                && core_has_item(items_seq, u as int, rule_offsets@[ri] as int + ri + dot - 1, n_items, cols),
                    decreases n_rules - r,
                {
                    let start = rule_offsets[r];
                    let end = rule_offsets[r + 1];
                    let rhs_len = end - start;
                    let mut dot: usize = 1;
                    while dot <= rhs_len
                        invariant
                            1 <= dot <= rhs_len + 1,
                            forall|d: int| 1 <= d < dot
                                && #[trigger] core_has_item(items_seq, t as int, start as int + r as int + d, n_items, cols)
                            ==> (rule_syms@[start as int + d - 1] as int) == (c as int)
                                && core_has_item(items_seq, u as int, start as int + r as int + d - 1, n_items, cols),
                        decreases rhs_len + 1 - dot,
                    {
                        let item_id = start + r + dot;
                        assert(bit_at(core_bits@, (t as int) * (n_items as int) + (item_id as int))
                            == core_has_item(items_seq, t as int, item_id as int, n_items, cols));
                        if exec_bit_at(core_bits, t_core + item_id) {
                            assert(bit_at(core_bits@, (u as int) * (n_items as int) + ((item_id - 1) as int))
                                == core_has_item(items_seq, u as int, (item_id - 1) as int, n_items, cols));
                            if (rule_syms[start + dot - 1] as usize) != c
                                || !exec_bit_at(core_bits, u_core + item_id - 1)
                            {
                                return false;
                            }
                        }
                        dot += 1;
                    }
                    r += 1;
                }
            }
            assert forall|t2: u32, r: int, dot: int|
                #![trigger core_has_item(items_seq, t2 as int, rule_offsets@[r] as int + r + dot, n_items, cols)]
                0 <= r < n_rules
                    && 1 <= dot <= (rule_offsets@[r + 1] as int) - (rule_offsets@[r] as int)
                    && actions@[u as int * (cols as int) + (c as int)] == Action::Shift(t2)
                    && core_has_item(items_seq, t2 as int, rule_offsets@[r] as int + r + dot, n_items, cols)
                implies (t2 as int) < n_states
                    && (rule_syms@[rule_offsets@[r] as int + dot - 1] as int) == (c as int)
                    && core_has_item(items_seq, u as int, rule_offsets@[r] as int + r + dot - 1, n_items, cols) by {
                assert(actions@[u as int * (cols as int) + (c as int)] == actions@[u_act as int + (c as int)]);
            };
            c += 1;
        }
        assert((u_act as int) + (cols as int) == ((u as int) + 1) * (cols as int)) by (nonlinear_arith) requires u_act == u * cols;
        assert((u_core as int) + (n_items as int) == ((u as int) + 1) * (n_items as int)) by (nonlinear_arith) requires u_core == u * n_items;
        u_act += cols;
        u_core += n_items;
        u += 1;
    }

    // 3. Goto reverse-advance.
    let mut u2: usize = 0;
    let mut u2_goto: usize = 0;
    let mut u2_core: usize = 0;
    while u2 < n_states
        invariant
            0 <= u2 <= n_states,
            u2_goto == u2 * nts,
            u2_core == u2 * n_items,
            forall|ui: int, nti: int, t: u32, r: int, dot: int|
                #![trigger gotos@[ui * (nts as int) + nti], core_has_item(items_seq, t as int, rule_offsets@[r] as int + r + dot, n_items, cols)]
                0 <= ui < u2 && 0 <= nti < nts && 0 <= r < n_rules
                    && 1 <= dot <= (rule_offsets@[r + 1] as int) - (rule_offsets@[r] as int)
                    && gotos@[ui * (nts as int) + nti] == Some(t)
                    && core_has_item(items_seq, t as int, rule_offsets@[r] as int + r + dot, n_items, cols)
                ==> (t as int) < n_states
                    && (rule_syms@[rule_offsets@[r] as int + dot - 1] as int) == (cols as int) + nti
                    && core_has_item(items_seq, ui, rule_offsets@[r] as int + r + dot - 1, n_items, cols),
        decreases n_states - u2,
    {
        assert((u2 as int) * (nts as int) + (nts as int) <= gotos.len()) by (nonlinear_arith)
            requires 0 <= (u2 as int) < n_states, gotos.len() == (n_states as int) * (nts as int);
        assert((u2 as int) * (n_items as int) + (n_items as int) <= (sn as int)) by (nonlinear_arith)
            requires 0 <= (u2 as int) < n_states, n_items >= 1, (sn as int) == (n_states as int) * (n_items as int);
        let mut nt: usize = 0;
        while nt < nts
            invariant
                0 <= nt <= nts,
                forall|nti: int, t: u32, r: int, dot: int|
                    #![trigger gotos@[u2 as int * (nts as int) + nti], core_has_item(items_seq, t as int, rule_offsets@[r] as int + r + dot, n_items, cols)]
                    0 <= nti < nt && 0 <= r < n_rules
                        && 1 <= dot <= (rule_offsets@[r + 1] as int) - (rule_offsets@[r] as int)
                        && gotos@[u2 as int * (nts as int) + nti] == Some(t)
                        && core_has_item(items_seq, t as int, rule_offsets@[r] as int + r + dot, n_items, cols)
                    ==> (t as int) < n_states
                        && (rule_syms@[rule_offsets@[r] as int + dot - 1] as int) == (cols as int) + nti
                        && core_has_item(items_seq, u2 as int, rule_offsets@[r] as int + r + dot - 1, n_items, cols),
            decreases nts - nt,
        {
            if let Some(t) = gotos[u2_goto + nt] {
                if (t as usize) >= n_states {
                    return false;
                }
                let expected_sym = match cols.checked_add(nt) {
                    Some(v) => v,
                    None => return false,
                };
                assert(0 <= (t as int) * (n_items as int) + (n_items as int) <= (sn as int)) by (nonlinear_arith)
                    requires 0 <= (t as int) < n_states, n_items >= 1, (sn as int) == (n_states as int) * (n_items as int);
                let t_core = (t as usize) * n_items;
                let mut r: usize = 0;
                while r < n_rules
                    invariant
                        0 <= r <= n_rules,
                        forall|ri: int, dot: int|
                            0 <= ri < r && 1 <= dot <= (rule_offsets@[ri + 1] as int) - (rule_offsets@[ri] as int)
                                && #[trigger] core_has_item(items_seq, t as int, rule_offsets@[ri] as int + ri + dot, n_items, cols)
                            ==> (rule_syms@[rule_offsets@[ri] as int + dot - 1] as int) == (cols as int) + (nt as int)
                                && core_has_item(items_seq, u2 as int, rule_offsets@[ri] as int + ri + dot - 1, n_items, cols),
                    decreases n_rules - r,
                {
                    let start = rule_offsets[r];
                    let end = rule_offsets[r + 1];
                    let rhs_len = end - start;
                    let mut dot: usize = 1;
                    while dot <= rhs_len
                        invariant
                            1 <= dot <= rhs_len + 1,
                            forall|d: int| 1 <= d < dot
                                && #[trigger] core_has_item(items_seq, t as int, start as int + r as int + d, n_items, cols)
                            ==> (rule_syms@[start as int + d - 1] as int) == (cols as int) + (nt as int)
                                && core_has_item(items_seq, u2 as int, start as int + r as int + d - 1, n_items, cols),
                        decreases rhs_len + 1 - dot,
                    {
                        let item_id = start + r + dot;
                        assert(bit_at(core_bits@, (t as int) * (n_items as int) + (item_id as int))
                            == core_has_item(items_seq, t as int, item_id as int, n_items, cols));
                        if exec_bit_at(core_bits, t_core + item_id) {
                            assert(bit_at(core_bits@, (u2 as int) * (n_items as int) + ((item_id - 1) as int))
                                == core_has_item(items_seq, u2 as int, (item_id - 1) as int, n_items, cols));
                            if (rule_syms[start + dot - 1] as usize) != expected_sym
                                || !exec_bit_at(core_bits, u2_core + item_id - 1)
                            {
                                return false;
                            }
                        }
                        dot += 1;
                    }
                    r += 1;
                }
            }
            assert forall|t2: u32, r: int, dot: int|
                #![trigger core_has_item(items_seq, t2 as int, rule_offsets@[r] as int + r + dot, n_items, cols)]
                0 <= r < n_rules
                    && 1 <= dot <= (rule_offsets@[r + 1] as int) - (rule_offsets@[r] as int)
                    && gotos@[u2 as int * (nts as int) + (nt as int)] == Some(t2)
                    && core_has_item(items_seq, t2 as int, rule_offsets@[r] as int + r + dot, n_items, cols)
                implies (t2 as int) < n_states
                    && (rule_syms@[rule_offsets@[r] as int + dot - 1] as int) == (cols as int) + (nt as int)
                    && core_has_item(items_seq, u2 as int, rule_offsets@[r] as int + r + dot - 1, n_items, cols) by {
                assert(gotos@[u2 as int * (nts as int) + (nt as int)] == gotos@[u2_goto as int + (nt as int)]);
            };
            nt += 1;
        }
        assert((u2_goto as int) + (nts as int) == ((u2 as int) + 1) * (nts as int)) by (nonlinear_arith) requires u2_goto == u2 * nts;
        assert((u2_core as int) + (n_items as int) == ((u2 as int) + 1) * (n_items as int)) by (nonlinear_arith) requires u2_core == u2 * n_items;
        u2_goto += nts;
        u2_core += n_items;
        u2 += 1;
    }
    true
}

/// Bit-packed, O(1)-core-lookup Verus-verified validator for `lr_merge_core_ok`.
#[verifier::rlimit(40)]
#[verifier::loop_isolation(false)]
pub(crate) fn verify_lr_merge_core_cert_bits(
    canon_items: &ItemSource,
    canon_core_bits: &[u64],
    merged_core_bits: &[u64],
    merge_map: &[u32],
    rule_offsets: &[usize],
    rule_syms: &[u32],
    canon_states: usize,
    merged_states: usize,
    n_items: usize,
    cols: usize,
    n_rules: usize,
) -> (ok: bool)
    requires
        item_source_wf(canon_items, canon_states, n_items, cols),
        canon_core_bits_ok(item_source_view(canon_items, canon_states, n_items, cols), canon_core_bits@, canon_states, n_items, cols),
        (n_items as int) * (cols as int) <= usize::MAX as int,
        canon_states * n_items * cols <= usize::MAX as int,
    ensures
        ok ==> lr_merge_core_ok(
            item_source_view(canon_items, canon_states, n_items, cols),
            bits_view(merged_core_bits@, (merged_states * n_items) as usize),
            merge_map@,
            rule_offsets@,
            canon_states, merged_states, n_items, cols, n_rules,
        ),
{
    if canon_states == 0 || merged_states == 0 || n_items == 0 || cols == 0 || n_rules == 0 {
        return false;
    }
    if merge_map.len() != canon_states || rule_offsets.len() == 0 || rule_offsets.len() - 1 != n_rules {
        return false;
    }
    if rule_syms.len().checked_add(n_rules) != Some(n_items) {
        return false;
    }
    let cn = match canon_states.checked_mul(n_items) {
        Some(v) => v,
        None => return false,
    };
    let total_slots = match cn.checked_mul(cols) {
        Some(v) => v,
        None => return false,
    };
    let mn = match merged_states.checked_mul(n_items) {
        Some(v) => v,
        None => return false,
    };
    if merged_core_bits.len() < mn / 64 + if mn % 64 != 0 { 1 } else { 0 } {
        return false;
    }
    let mut ri_chk: usize = 0;
    while ri_chk < n_rules
        invariant
            0 <= ri_chk <= n_rules,
            forall|r: int| 0 <= r < ri_chk ==>
                #[trigger] rule_offsets@[r] <= rule_offsets@[r + 1] && rule_offsets@[r + 1] <= rule_syms@.len(),
        decreases n_rules - ri_chk,
    {
        if rule_offsets[ri_chk] > rule_offsets[ri_chk + 1] || rule_offsets[ri_chk + 1] > rule_syms.len() {
            return false;
        }
        ri_chk += 1;
    }
    let ghost items_seq = item_source_view(canon_items, canon_states, n_items, cols);
    let ghost merged_seq = bits_view(merged_core_bits@, mn);
    proof { reveal(canon_core_bits_ok); }
    let mut cs: usize = 0;
    let mut cs_base: usize = 0;
    while cs < canon_states
        invariant
            0 <= cs <= canon_states,
            cs_base == cs * n_items,
            forall|i: int| 0 <= i < cs ==> (merge_map@[i] as int) < merged_states,
            forall|i: int, item_id: int|
                0 <= i < cs && 0 <= item_id < n_items
                    && core_has_item(items_seq, i, item_id, n_items, cols) ==>
                    #[trigger] merged_seq[(merge_map@[i] as int) * (n_items as int) + item_id],
            forall|i: int, r: int, dot: int|
                0 <= i < cs && 0 <= r < n_rules
                    && 1 <= dot <= (rule_offsets@[r + 1] as int) - (rule_offsets@[r] as int) ==>
                    #[trigger] merged_seq[(merge_map@[i] as int) * (n_items as int) + (rule_offsets@[r] as int + r + dot)]
                        == core_has_item(items_seq, i, rule_offsets@[r] as int + r + dot, n_items, cols),
        decreases canon_states - cs,
    {
        let ms = merge_map[cs] as usize;
        if ms >= merged_states {
            return false;
        }
        assert(0 <= (ms as int) * (n_items as int) && (ms as int) * (n_items as int) + (n_items as int) <= (mn as int)) by (nonlinear_arith)
            requires 0 <= (ms as int) < merged_states, n_items >= 1, (mn as int) == (merged_states as int) * (n_items as int);
        assert((cs_base as int) + (n_items as int) <= (cn as int)) by (nonlinear_arith)
            requires 0 <= (cs as int) < canon_states, cs_base == cs * n_items, n_items >= 1, (cn as int) == (canon_states as int) * (n_items as int);
        let ms_base = ms * n_items;
        let mut item_id: usize = 0;
        while item_id < n_items
            invariant
                0 <= item_id <= n_items,
                forall|id: int| 0 <= id < item_id && core_has_item(items_seq, cs as int, id, n_items, cols) ==>
                    #[trigger] merged_seq[(merge_map@[cs as int] as int) * (n_items as int) + id],
            decreases n_items - item_id,
        {
            if exec_bit_at(canon_core_bits, cs_base + item_id) && !exec_bit_at(merged_core_bits, ms_base + item_id) {
                return false;
            }
            item_id += 1;
        }
        let mut r: usize = 0;
        while r < n_rules
            invariant
                0 <= r <= n_rules,
                forall|ri: int, dot: int|
                    0 <= ri < r && 1 <= dot <= (rule_offsets@[ri + 1] as int) - (rule_offsets@[ri] as int) ==>
                        #[trigger] merged_seq[(merge_map@[cs as int] as int) * (n_items as int) + (rule_offsets@[ri] as int + ri + dot)]
                            == core_has_item(items_seq, cs as int, rule_offsets@[ri] as int + ri + dot, n_items, cols),
            decreases n_rules - r,
        {
            let start = rule_offsets[r];
            let end = rule_offsets[r + 1];
            let rhs_len = end - start;
            let mut dot: usize = 1;
            while dot <= rhs_len
                invariant
                    1 <= dot <= rhs_len + 1,
                    forall|d: int| 1 <= d < dot ==>
                        #[trigger] merged_seq[(merge_map@[cs as int] as int) * (n_items as int) + (start as int + r as int + d)]
                            == core_has_item(items_seq, cs as int, start as int + r as int + d, n_items, cols),
                decreases rhs_len + 1 - dot,
            {
                let id = start + r + dot;
                if exec_bit_at(merged_core_bits, ms_base + id) != exec_bit_at(canon_core_bits, cs_base + id) {
                    return false;
                }
                dot += 1;
            }
            r += 1;
        }
        assert((cs_base as int) + (n_items as int) == ((cs as int) + 1) * (n_items as int)) by (nonlinear_arith) requires cs_base == cs * n_items;
        cs_base += n_items;
        cs += 1;
    }
    true
}

#[allow(clippy::too_many_arguments)]
#[verifier::loop_isolation(false)]
fn find_item_expecting_bits(
    items: &ItemSource,
    core_bits: &[u64],
    rule_offsets: &[usize],
    rule_syms: &[u32],
    s: usize,
    sym: usize,
    n_states: usize,
    n_items: usize,
    cols: usize,
    n_rules: usize,
    total_slots: usize,
) -> (found: bool)
    requires
        item_source_wf(items, n_states, n_items, cols),
        canon_core_bits_ok(item_source_view(items, n_states, n_items, cols), core_bits@, n_states, n_items, cols),
        item_source_wf(items, n_states, n_items, cols),
        n_states * n_items <= core_bits.len() * 64,
        s < n_states,
        n_rules >= 1,
        cols >= 1,
        n_items == rule_syms@.len() + n_rules,
        total_slots == n_states * n_items * cols,
        rule_offsets@.len() == n_rules + 1,
        forall|ri: int| 0 <= ri < n_rules ==>
            #[trigger] rule_offsets@[ri] <= rule_offsets@[ri + 1]
                && rule_offsets@[ri + 1] <= rule_syms@.len(),
        (n_items as int) * (cols as int) <= usize::MAX as int,
        n_states * n_items * cols <= usize::MAX as int,
    ensures
        found ==> has_item_expecting(
            item_source_view(items, n_states, n_items, cols),
            rule_offsets@, rule_syms@, s as int, sym as int, n_items, cols, n_rules,
        ),
{
    let ghost items_seq = item_source_view(items, n_states, n_items, cols);
    proof { reveal(canon_core_bits_ok); }
    assert((s as int) * (n_items as int) + (n_items as int) <= (n_states as int) * (n_items as int)) by (nonlinear_arith)
        requires s < n_states, n_items >= 1;
    assert((n_states as int) * (n_items as int) <= (total_slots as int)) by (nonlinear_arith)
        requires cols >= 1, (total_slots as int) == (n_states as int) * (n_items as int) * (cols as int);
    let s_item_base = s * n_items;
    let mut r: usize = 0;
    while r < n_rules
        invariant
            0 <= r <= n_rules,
        decreases n_rules - r,
    {
        let r_start = rule_offsets[r];
        let r_end = rule_offsets[r + 1];
        let rhs_len = r_end - r_start;
        let mut dot: usize = 0;
        while dot < rhs_len
            invariant
                0 <= dot <= rhs_len,
            decreases rhs_len - dot,
        {
            if (rule_syms[r_start + dot] as usize) == sym {
                let item_id = r_start + r + dot;
                if exec_bit_at(core_bits, s_item_base + item_id) {
                    proof {
                        assert(bit_at(core_bits@, (s as int) * (n_items as int) + (item_id as int)));
                        assert(core_has_item(items_seq, s as int, item_id as int, n_items, cols));
                        let la = choose|la: int| 0 <= la < cols && items_seq[item_slot(s as int, item_id as int, la, n_items, cols)];
                        assert(items_seq[item_slot(s as int, rule_offsets@[r as int] as int + (r as int) + (dot as int), la, n_items, cols)]);
                    }
                    return true;
                }
            }
            dot += 1;
        }
        r += 1;
    }
    false
}

#[allow(clippy::too_many_arguments)]
#[verifier::loop_isolation(false)]
fn verify_lr1_state_no_extra_shift_goto_bits(
    items: &ItemSource,
    core_bits: &[u64],
    actions: &[Action],
    gotos: &[Option<u32>],
    rule_offsets: &[usize],
    rule_syms: &[u32],
    s: usize,
    n_states: usize,
    n_items: usize,
    cols: usize,
    nts: usize,
    n_rules: usize,
    total_slots: usize,
) -> (ok: bool)
    requires
        item_source_wf(items, n_states, n_items, cols),
        canon_core_bits_ok(item_source_view(items, n_states, n_items, cols), core_bits@, n_states, n_items, cols),
        item_source_wf(items, n_states, n_items, cols),
        n_states * n_items <= core_bits.len() * 64,
        s < n_states,
        n_rules >= 1,
        cols >= 1,
        n_items == rule_syms@.len() + n_rules,
        total_slots == n_states * n_items * cols,
        actions@.len() == n_states * cols,
        gotos@.len() == n_states * nts,
        rule_offsets@.len() == n_rules + 1,
        forall|ri: int| 0 <= ri < n_rules ==>
            #[trigger] rule_offsets@[ri] <= rule_offsets@[ri + 1]
                && rule_offsets@[ri + 1] <= rule_syms@.len(),
        (n_items as int) * (cols as int) <= usize::MAX as int,
        n_states * n_items * cols <= usize::MAX as int,
    ensures
        ok ==> (
            (forall|c: int| 0 <= c < cols ==> match #[trigger] actions@[(s as int) * (cols as int) + c] {
                Action::Shift(_) => has_item_expecting(item_source_view(items, n_states, n_items, cols), rule_offsets@, rule_syms@, s as int, c, n_items, cols, n_rules),
                _ => true,
            })
            && (forall|nt: int| 0 <= nt < nts ==> match #[trigger] gotos@[(s as int) * (nts as int) + nt] {
                Some(_) => has_item_expecting(item_source_view(items, n_states, n_items, cols), rule_offsets@, rule_syms@, s as int, (cols as int) + nt, n_items, cols, n_rules),
                None => true,
            })
        ),
{
    let ghost items_seq = item_source_view(items, n_states, n_items, cols);
    assert((s as int) * (cols as int) + (cols as int) <= actions.len()) by (nonlinear_arith)
        requires s < n_states, cols >= 1, actions.len() == n_states * cols;
    let s_act = s * cols;
    let mut c: usize = 0;
    while c < cols
        invariant
            0 <= c <= cols,
            forall|ci: int| 0 <= ci < c ==> match #[trigger] actions@[(s as int) * (cols as int) + ci] {
                Action::Shift(_) => has_item_expecting(items_seq, rule_offsets@, rule_syms@, s as int, ci, n_items, cols, n_rules),
                _ => true,
            },
        decreases cols - c,
    {
        if let Action::Shift(_) = actions[s_act + c] {
            if !find_item_expecting_bits(items, core_bits, rule_offsets, rule_syms, s, c, n_states, n_items, cols, n_rules, total_slots) {
                return false;
            }
        }
        c += 1;
    }
    assert((s as int) * (nts as int) + (nts as int) <= gotos.len()) by (nonlinear_arith)
        requires s < n_states, gotos.len() == n_states * nts;
    let s_goto = s * nts;
    let mut nt: usize = 0;
    while nt < nts
        invariant
            0 <= nt <= nts,
            forall|nti: int| 0 <= nti < nt ==> match #[trigger] gotos@[(s as int) * (nts as int) + nti] {
                Some(_) => has_item_expecting(items_seq, rule_offsets@, rule_syms@, s as int, (cols as int) + nti, n_items, cols, n_rules),
                None => true,
            },
        decreases nts - nt,
    {
        if gotos[s_goto + nt].is_some() {
            let sym = match cols.checked_add(nt) {
                Some(v) => v,
                None => return false,
            };
            if !find_item_expecting_bits(items, core_bits, rule_offsets, rule_syms, s, sym, n_states, n_items, cols, n_rules, total_slots) {
                return false;
            }
        }
        nt += 1;
    }
    true
}

#[allow(clippy::too_many_arguments)]
#[verifier::rlimit(240)]
#[verifier::loop_isolation(false)]
fn verify_lr1_state_shift_goto_closure_bits(
    items: &ItemSource,
    core_bits: &[u64],
    actions: &[Action],
    gotos: &[Option<u32>],
    rule_lhs: &[u32],
    rule_offsets: &[usize],
    rule_syms: &[u32],
    nullable: &[bool],
    first: &[bool],
    s: usize,
    n_states: usize,
    n_items: usize,
    cols: usize,
    nts: usize,
    n_rules: usize,
    total_slots: usize,
) -> (ok: bool)
    requires
        item_source_wf(items, n_states, n_items, cols),
        canon_core_bits_ok(item_source_view(items, n_states, n_items, cols), core_bits@, n_states, n_items, cols),
        item_source_wf(items, n_states, n_items, cols),
        n_states * n_items <= core_bits.len() * 64,
        s < n_states,
        n_rules >= 1,
        cols >= 1,
        n_items == rule_syms@.len() + n_rules,
        total_slots == n_states * n_items * cols,
        actions@.len() == n_states * cols,
        gotos@.len() == n_states * nts,
        rule_lhs@.len() == n_rules,
        rule_offsets@.len() == n_rules + 1,
        nullable@.len() == nts,
        first@.len() == nts * cols,
        forall|ri: int| 0 <= ri < n_rules ==>
            #[trigger] rule_offsets@[ri] <= rule_offsets@[ri + 1]
                && rule_offsets@[ri + 1] <= rule_syms@.len(),
        forall|ri: int| 1 <= ri < n_rules ==> (rule_lhs@[ri] as int) < nts,
        (n_items as int) * (cols as int) <= usize::MAX as int,
        n_states * n_items * cols <= usize::MAX as int,
    ensures
        ok ==> ({
            let items_seq = item_source_view(items, n_states, n_items, cols);
            (forall|r: int, dot: int, la: int|
                0 <= r < n_rules && 0 <= dot < (rule_offsets@[r + 1] as int) - (rule_offsets@[r] as int)
                    && 0 <= la < cols
                    && #[trigger] items_seq[item_slot(s as int, rule_offsets@[r] as int + r + dot, la, n_items, cols)]
                ==> ({
                    let sym = rule_syms@[rule_offsets@[r] as int + dot] as int;
                    if sym < cols {
                        match actions@[(s as int) * (cols as int) + sym] {
                            Action::Shift(t) => (t as int) < n_states
                                && items_seq[item_slot(t as int, rule_offsets@[r] as int + r + dot + 1, la, n_items, cols)],
                            _ => false,
                        }
                    } else {
                        sym - (cols as int) < nts
                            && match gotos@[(s as int) * (nts as int) + (sym - (cols as int))] {
                                Some(t) => (t as int) < n_states
                                    && items_seq[item_slot(t as int, rule_offsets@[r] as int + r + dot + 1, la, n_items, cols)],
                                None => false,
                            }
                    }
                }))
            && (forall|r: int, dot: int, la: int|
                0 <= r < n_rules && 0 <= dot < (rule_offsets@[r + 1] as int) - (rule_offsets@[r] as int)
                    && 0 <= la < cols
                    && #[trigger] items_seq[item_slot(s as int, rule_offsets@[r] as int + r + dot, la, n_items, cols)]
                    && (rule_syms@[rule_offsets@[r] as int + dot] as int) >= cols
                ==> ({
                    let b = (rule_syms@[rule_offsets@[r] as int + dot] as int) - (cols as int);
                    0 <= b < nts
                        && (forall|r2: int| 1 <= r2 < n_rules && rule_lhs@[r2] as int == b ==> (
                            (forall|p: int|
                                rule_offsets@[r] as int + dot + 1 <= p < rule_offsets@[r + 1] as int
                                    && suffix_nullable(rule_syms@, nullable@, cols, nts, rule_offsets@[r] as int + dot + 1, p)
                                ==> {
                                    let bsym = (#[trigger] rule_syms@[p]) as int;
                                    if bsym < cols as int {
                                        items_seq[item_slot(s as int, rule_offsets@[r2] as int + r2, bsym, n_items, cols)]
                                    } else {
                                        let b2 = bsym - (cols as int);
                                        0 <= b2 < nts
                                            && (forall|t: int| 0 <= t < cols as int && #[trigger] first@[b2 * (cols as int) + t] ==>
                                                items_seq[item_slot(s as int, rule_offsets@[r2] as int + r2, t, n_items, cols)])
                                    }
                                })
                            && (suffix_nullable(rule_syms@, nullable@, cols, nts, rule_offsets@[r] as int + dot + 1, rule_offsets@[r + 1] as int)
                                ==> items_seq[item_slot(s as int, rule_offsets@[r2] as int + r2, la, n_items, cols)])
                        ))
                }))
        }),
{
    let ghost items_seq = item_source_view(items, n_states, n_items, cols);
    assert(0 <= (n_states as int) * (n_items as int) <= (total_slots as int)) by (nonlinear_arith)
        requires cols >= 1, total_slots == n_states * n_items * cols;
    let sn = n_states * n_items;
    assert((s as int) * (n_items as int) + (n_items as int) <= (sn as int) && (sn as int) <= (total_slots as int)) by (nonlinear_arith)
        requires s < n_states, n_items >= 1, cols >= 1, sn == n_states * n_items, total_slots == sn * cols;
    assert((s as int) * (cols as int) + (cols as int) <= actions.len()) by (nonlinear_arith)
        requires s < n_states, cols >= 1, actions.len() == n_states * cols;
    assert((s as int) * (nts as int) + (nts as int) <= gotos.len()) by (nonlinear_arith)
        requires s < n_states, gotos.len() == n_states * nts;
    let s_item_base = s * n_items;
    let s_act = s * cols;
    let s_goto = s * nts;
    let mut r: usize = 0;
    while r < n_rules
        invariant
            0 <= r <= n_rules,
            forall|ri: int, dot: int, la: int|
                0 <= ri < r && 0 <= dot < (rule_offsets@[ri + 1] as int) - (rule_offsets@[ri] as int)
                    && 0 <= la < cols
                    && #[trigger] items_seq[item_slot(s as int, rule_offsets@[ri] as int + ri + dot, la, n_items, cols)]
                ==> ({
                    let sym = rule_syms@[rule_offsets@[ri] as int + dot] as int;
                    if sym < cols {
                        match actions@[(s as int) * (cols as int) + sym] {
                            Action::Shift(t) => (t as int) < n_states
                                && items_seq[item_slot(t as int, rule_offsets@[ri] as int + ri + dot + 1, la, n_items, cols)],
                            _ => false,
                        }
                    } else {
                        sym - (cols as int) < nts
                            && match gotos@[(s as int) * (nts as int) + (sym - (cols as int))] {
                                Some(t) => (t as int) < n_states
                                    && items_seq[item_slot(t as int, rule_offsets@[ri] as int + ri + dot + 1, la, n_items, cols)],
                                None => false,
                            }
                    }
                }),
            forall|ri: int, dot: int, la: int|
                0 <= ri < r && 0 <= dot < (rule_offsets@[ri + 1] as int) - (rule_offsets@[ri] as int)
                    && 0 <= la < cols
                    && #[trigger] items_seq[item_slot(s as int, rule_offsets@[ri] as int + ri + dot, la, n_items, cols)]
                    && (rule_syms@[rule_offsets@[ri] as int + dot] as int) >= cols
                ==> ({
                    let b = (rule_syms@[rule_offsets@[ri] as int + dot] as int) - (cols as int);
                    0 <= b < nts
                        && (forall|r2: int| 1 <= r2 < n_rules && rule_lhs@[r2] as int == b ==> (
                            (forall|p: int|
                                rule_offsets@[ri] as int + dot + 1 <= p < rule_offsets@[ri + 1] as int
                                    && suffix_nullable(rule_syms@, nullable@, cols, nts, rule_offsets@[ri] as int + dot + 1, p)
                                ==> {
                                    let bsym = (#[trigger] rule_syms@[p]) as int;
                                    if bsym < cols as int {
                                        items_seq[item_slot(s as int, rule_offsets@[r2] as int + r2, bsym, n_items, cols)]
                                    } else {
                                        let b2 = bsym - (cols as int);
                                        0 <= b2 < nts
                                            && (forall|t: int| 0 <= t < cols as int && #[trigger] first@[b2 * (cols as int) + t] ==>
                                                items_seq[item_slot(s as int, rule_offsets@[r2] as int + r2, t, n_items, cols)])
                                    }
                                })
                            && (suffix_nullable(rule_syms@, nullable@, cols, nts, rule_offsets@[ri] as int + dot + 1, rule_offsets@[ri + 1] as int)
                                ==> items_seq[item_slot(s as int, rule_offsets@[r2] as int + r2, la, n_items, cols)])
                        ))
                }),
        decreases n_rules - r,
    {
        let r_start = rule_offsets[r];
        let r_end = rule_offsets[r + 1];
        let rhs_len = r_end - r_start;
        let mut dot: usize = 0;
        while dot < rhs_len
            invariant
                0 <= dot <= rhs_len,
                forall|d: int, la: int|
                    0 <= d < dot && 0 <= la < cols
                        && #[trigger] items_seq[item_slot(s as int, r_start as int + r as int + d, la, n_items, cols)]
                    ==> ({
                        let sym = rule_syms@[r_start as int + d] as int;
                        if sym < cols {
                            match actions@[(s as int) * (cols as int) + sym] {
                                Action::Shift(t) => (t as int) < n_states
                                    && items_seq[item_slot(t as int, r_start as int + r as int + d + 1, la, n_items, cols)],
                                _ => false,
                            }
                        } else {
                            sym - (cols as int) < nts
                                && match gotos@[(s as int) * (nts as int) + (sym - (cols as int))] {
                                    Some(t) => (t as int) < n_states
                                        && items_seq[item_slot(t as int, r_start as int + r as int + d + 1, la, n_items, cols)],
                                    None => false,
                                }
                        }
                    }),
                forall|d: int, la: int|
                    0 <= d < dot && 0 <= la < cols
                        && #[trigger] items_seq[item_slot(s as int, r_start as int + r as int + d, la, n_items, cols)]
                        && (rule_syms@[r_start as int + d] as int) >= cols
                    ==> ({
                        let b = (rule_syms@[r_start as int + d] as int) - (cols as int);
                        0 <= b < nts
                            && (forall|r2: int| 1 <= r2 < n_rules && rule_lhs@[r2] as int == b ==> (
                                (forall|p: int|
                                    r_start as int + d + 1 <= p < r_end as int
                                        && suffix_nullable(rule_syms@, nullable@, cols, nts, r_start as int + d + 1, p)
                                    ==> {
                                        let bsym = (#[trigger] rule_syms@[p]) as int;
                                        if bsym < cols as int {
                                            items_seq[item_slot(s as int, rule_offsets@[r2] as int + r2, bsym, n_items, cols)]
                                        } else {
                                            let b2 = bsym - (cols as int);
                                            0 <= b2 < nts
                                                && (forall|t: int| 0 <= t < cols as int && #[trigger] first@[b2 * (cols as int) + t] ==>
                                                    items_seq[item_slot(s as int, rule_offsets@[r2] as int + r2, t, n_items, cols)])
                                        }
                                    })
                                && (suffix_nullable(rule_syms@, nullable@, cols, nts, r_start as int + d + 1, r_end as int)
                                    ==> items_seq[item_slot(s as int, rule_offsets@[r2] as int + r2, la, n_items, cols)])
                            ))
                    }),
            decreases rhs_len - dot,
        {
            let item_id = r_start + r + dot;
            // O(1) fast skip: if this (s, item_id) has NO lookaheads, skip the entire 0..cols loop!
            if !exec_bit_at(core_bits, s_item_base + item_id) {
                proof {
                    reveal(canon_core_bits_ok);
                    assert(!core_has_item(items_seq, s as int, item_id as int, n_items, cols));
                }
                dot += 1;
                continue;
            }
            let sym = rule_syms[r_start + dot] as usize;
            let next_item_id = item_id + 1;
            let target: usize = if sym < cols {
                match actions[s_act + sym] {
                    Action::Shift(t) => {
                        if (t as usize) >= n_states {
                            return false;
                        }
                        t as usize
                    }
                    _ => return false,
                }
            } else {
                let b = sym - cols;
                if b >= nts {
                    return false;
                }
                match gotos[s_goto + b] {
                    Some(t) => {
                        if (t as usize) >= n_states {
                            return false;
                        }
                        t as usize
                    }
                    None => return false,
                }
            };
            assert(0 <= (s_item_base as int + item_id as int) * (cols as int) + (cols as int) <= (total_slots as int)) by (nonlinear_arith)
                requires s_item_base == s * n_items, s < n_states, item_id < n_items, cols >= 1, total_slots == n_states * n_items * cols;
            assert(0 <= (target as int) * (n_items as int) + (next_item_id as int) < (sn as int)
                && 0 <= ((target as int) * (n_items as int) + next_item_id as int) * (cols as int) + (cols as int) <= (total_slots as int)) by (nonlinear_arith)
                requires target < n_states, next_item_id < n_items, cols >= 1, sn == n_states * n_items, total_slots == sn * cols;
            let src_base = (s_item_base + item_id) * cols;
            let dst_base = (target * n_items + next_item_id) * cols;
            let mut la: usize = 0;
            while la < cols
                invariant
                    0 <= la <= cols,
                    forall|lai: int| 0 <= lai < la && #[trigger] items_seq[item_slot(s as int, item_id as int, lai, n_items, cols)] ==>
                        items_seq[item_slot(target as int, next_item_id as int, lai, n_items, cols)],
                decreases cols - la,
            {
                if exec_item_source_at(items, src_base + la, n_states, n_items, cols) && !exec_item_source_at(items, dst_base + la, n_states, n_items, cols) {
                    return false;
                }
                la += 1;
            }
            if sym >= cols {
                let b = sym - cols;
                // Check closure for all r2 with rule_lhs[r2] == b:
                // 1. First(beta) lookaheads (independent of `la`!).
                let mut p = r_start + dot + 1;
                let mut beta_nullable = true;
                while p < r_end && beta_nullable
                    invariant
                        r_start + dot + 1 <= p <= r_end,
                        beta_nullable == suffix_nullable(rule_syms@, nullable@, cols, nts, r_start as int + dot as int + 1, p as int),
                        forall|r2: int| 1 <= r2 < n_rules && rule_lhs@[r2] as int == b ==>
                            forall|pi: int|
                                r_start as int + dot as int + 1 <= pi < p
                                    && suffix_nullable(rule_syms@, nullable@, cols, nts, r_start as int + dot as int + 1, pi)
                                ==> {
                                    let bsym = (#[trigger] rule_syms@[pi]) as int;
                                    if bsym < cols as int {
                                        items_seq[item_slot(s as int, rule_offsets@[r2] as int + r2, bsym, n_items, cols)]
                                    } else {
                                        let b2 = bsym - (cols as int);
                                        0 <= b2 < nts
                                            && (forall|t: int| 0 <= t < cols as int && #[trigger] first@[b2 * (cols as int) + t] ==>
                                                items_seq[item_slot(s as int, rule_offsets@[r2] as int + r2, t, n_items, cols)])
                                    }
                                },
                    decreases r_end - p,
                {
                    let bsym = rule_syms[p] as usize;
                    if bsym < cols {
                        let mut r2: usize = 1;
                        while r2 < n_rules
                            invariant
                                1 <= r2 <= n_rules,
                                forall|r2i: int| 1 <= r2i < r2 && rule_lhs@[r2i] as int == b ==>
                                    items_seq[item_slot(s as int, rule_offsets@[r2i] as int + r2i, bsym as int, n_items, cols)],
                            decreases n_rules - r2,
                        {
                            if (rule_lhs[r2] as usize) == b {
                                let r2_item = rule_offsets[r2] + r2;
                                assert(0 <= (s_item_base as int + r2_item as int) * (cols as int) + (bsym as int) < (total_slots as int)) by (nonlinear_arith)
                                    requires s_item_base == s * n_items, s < n_states, r2_item < n_items, bsym < cols, total_slots == n_states * n_items * cols;
                                if !exec_item_source_at(items, (s_item_base + r2_item) * cols + bsym, n_states, n_items, cols) {
                                    return false;
                                }
                            }
                            r2 += 1;
                        }
                        beta_nullable = false;
                    } else {
                        let b2 = bsym - cols;
                        if b2 >= nts {
                            return false;
                        }
                        {
                            assert(0 <= (b2 as int) * (cols as int) + (cols as int) <= first.len()) by (nonlinear_arith)
                                requires b2 < nts, cols >= 1, first.len() == nts * cols;
                            let b2_first = b2 * cols;
                            let mut t: usize = 0;
                            while t < cols
                                invariant
                                    0 <= t <= cols,
                                    forall|ti: int| 0 <= ti < t && #[trigger] first@[b2 as int * (cols as int) + ti] ==>
                                        forall|r2i: int| 1 <= r2i < n_rules && rule_lhs@[r2i] as int == b ==>
                                            #[trigger] items_seq[item_slot(s as int, rule_offsets@[r2i] as int + r2i, ti, n_items, cols)],
                                decreases cols - t,
                            {
                                if first[b2_first + t] {
                                    let mut r2: usize = 1;
                                    while r2 < n_rules
                                        invariant
                                            1 <= r2 <= n_rules,
                                            forall|r2i: int| 1 <= r2i < r2 && rule_lhs@[r2i] as int == b ==>
                                                items_seq[item_slot(s as int, rule_offsets@[r2i] as int + r2i, t as int, n_items, cols)],
                                        decreases n_rules - r2,
                                    {
                                        if (rule_lhs[r2] as usize) == b {
                                            let r2_item = rule_offsets[r2] + r2;
                                            assert(0 <= (s_item_base as int + r2_item as int) * (cols as int) + (t as int) < (total_slots as int)) by (nonlinear_arith)
                                                requires s_item_base == s * n_items, s < n_states, r2_item < n_items, t < cols, total_slots == n_states * n_items * cols;
                                            if !exec_item_source_at(items, (s_item_base + r2_item) * cols + t, n_states, n_items, cols) {
                                                return false;
                                            }
                                        }
                                        r2 += 1;
                                    }
                                }
                                t += 1;
                            }
                            if !nullable[b2] {
                                beta_nullable = false;
                            }
                        }
                    }
                    p += 1;
                }
                // 2. If beta is nullable, propagate each `la` present in (s, item_id) to (s, r2, 0, la).
                if beta_nullable {
                    let mut la2: usize = 0;
                    while la2 < cols
                        invariant
                            0 <= la2 <= cols,
                            forall|lai: int| 0 <= lai < la2 && #[trigger] items_seq[item_slot(s as int, item_id as int, lai, n_items, cols)] ==>
                                forall|r2i: int| 1 <= r2i < n_rules && rule_lhs@[r2i] as int == b ==>
                                    #[trigger] items_seq[item_slot(s as int, rule_offsets@[r2i] as int + r2i, lai, n_items, cols)],
                        decreases cols - la2,
                    {
                        if exec_item_source_at(items, src_base + la2, n_states, n_items, cols) {
                            let mut r2: usize = 1;
                            while r2 < n_rules
                                invariant
                                    1 <= r2 <= n_rules,
                                    forall|r2i: int| 1 <= r2i < r2 && rule_lhs@[r2i] as int == b ==>
                                        items_seq[item_slot(s as int, rule_offsets@[r2i] as int + r2i, la2 as int, n_items, cols)],
                                decreases n_rules - r2,
                            {
                                if (rule_lhs[r2] as usize) == b {
                                    let r2_item = rule_offsets[r2] + r2;
                                    assert(0 <= (s_item_base as int + r2_item as int) * (cols as int) + (la2 as int) < (total_slots as int)) by (nonlinear_arith)
                                        requires s_item_base == s * n_items, s < n_states, r2_item < n_items, la2 < cols, total_slots == n_states * n_items * cols;
                                    if !exec_item_source_at(items, (s_item_base + r2_item) * cols + la2, n_states, n_items, cols) {
                                        return false;
                                    }
                                }
                                r2 += 1;
                            }
                        }
                        la2 += 1;
                    }
                }
            }
            dot += 1;
        }
        r += 1;
    }
    true
}

#[allow(clippy::too_many_arguments)]
#[verifier::rlimit(480)]
#[verifier::loop_isolation(false)]
fn verify_lr1_state_reduce_accept_bits(
    items: &ItemSource,
    core_bits: &[u64],
    actions: &[Action],
    rule_offsets: &[usize],
    rule_syms: &[u32],
    s: usize,
    n_states: usize,
    n_items: usize,
    cols: usize,
    eof_col: usize,
    n_rules: usize,
    total_slots: usize,
) -> (ok: bool)
    requires
        item_source_wf(items, n_states, n_items, cols),
        canon_core_bits_ok(item_source_view(items, n_states, n_items, cols), core_bits@, n_states, n_items, cols),
        item_source_wf(items, n_states, n_items, cols),
        n_states * n_items <= core_bits.len() * 64,
        s < n_states,
        n_rules >= 1,
        cols >= 1,
        eof_col == cols - 1,
        n_items == rule_syms@.len() + n_rules,
        total_slots == n_states * n_items * cols,
        actions@.len() == n_states * cols,
        rule_offsets@.len() == n_rules + 1,
        forall|k: int| 0 <= k < n_rules ==>
            #[trigger] rule_offsets@[k] <= rule_offsets@[k + 1] && rule_offsets@[k + 1] <= rule_syms@.len(),
        (n_items as int) * (cols as int) <= usize::MAX as int,
        n_states * n_items * cols <= usize::MAX as int,
    ensures
        ok ==> ({
            let items_seq = item_source_view(items, n_states, n_items, cols);
            (forall|r: int, la: int|
                0 <= r < n_rules && 0 <= la < cols
                    && #[trigger] items_seq[item_slot(s as int, rule_offsets@[r + 1] as int + r, la, n_items, cols)]
                ==> if r == 0 {
                    la == eof_col as int && actions@[(s as int) * (cols as int) + la] == Action::Accept
                } else {
                    actions@[(s as int) * (cols as int) + la] == Action::Reduce(r as u32)
                })
            && (forall|c: int|
                0 <= c < cols ==> match #[trigger] actions@[(s as int) * (cols as int) + c] {
                    Action::Reduce(r) => 1 <= (r as int) < n_rules
                        && items_seq[item_slot(s as int, rule_offsets@[r as int + 1] as int + (r as int), c, n_items, cols)],
                    Action::Accept => c == eof_col as int
                        && items_seq[item_slot(s as int, rule_offsets@[1] as int, eof_col as int, n_items, cols)],
                    _ => true,
                })
        }),
{
    let ghost items_seq = item_source_view(items, n_states, n_items, cols);
    assert(0 <= (n_states as int) * (n_items as int) <= (total_slots as int)) by (nonlinear_arith)
        requires cols >= 1, total_slots == n_states * n_items * cols;
    let sn = n_states * n_items;
    assert((s as int) * (cols as int) + (cols as int) <= actions.len()) by (nonlinear_arith)
        requires s < n_states, cols >= 1, actions.len() == n_states * cols;
    assert((s as int) * (n_items as int) + (n_items as int) <= (sn as int)) by (nonlinear_arith)
        requires s < n_states, n_items >= 1, sn == n_states * n_items;
    let s_act = s * cols;
    let s_item_base = s * n_items;
    let mut r: usize = 0;
    while r < n_rules
        invariant
            0 <= r <= n_rules,
            forall|ri: int, la: int|
                0 <= ri < r && 0 <= la < cols
                    && #[trigger] items_seq[item_slot(s as int, rule_offsets@[ri + 1] as int + ri, la, n_items, cols)]
                ==> if ri == 0 {
                    la == eof_col as int && actions@[(s as int) * (cols as int) + la] == Action::Accept
                } else {
                    actions@[(s as int) * (cols as int) + la] == Action::Reduce(ri as u32)
                },
        decreases n_rules - r,
    {
        proof {
            lemma_rule_offsets_at(rule_offsets@, rule_syms@, n_rules, r as int);
        }
        let comp_item = rule_offsets[r + 1] + r;
        if exec_bit_at(core_bits, s_item_base + comp_item) {
            assert(0 <= (s_item_base as int + comp_item as int) * (cols as int) + (cols as int) <= (total_slots as int)) by (nonlinear_arith)
                requires s_item_base == s * n_items, s < n_states, comp_item < n_items, cols >= 1, total_slots == n_states * n_items * cols;
            let base = (s_item_base + comp_item) * cols;
            let mut la: usize = 0;
            while la < cols
                invariant
                    0 <= la <= cols,
                    forall|lai: int| 0 <= lai < la && #[trigger] items_seq[item_slot(s as int, comp_item as int, lai, n_items, cols)]
                        ==> if r == 0 {
                            lai == eof_col as int && actions@[(s as int) * (cols as int) + lai] == Action::Accept
                        } else {
                            actions@[(s as int) * (cols as int) + lai] == Action::Reduce(r as u32)
                        },
                decreases cols - la,
            {
                if exec_item_source_at(items, base + la, n_states, n_items, cols) {
                    if r == 0 {
                        if la != eof_col {
                            return false;
                        }
                        match actions[s_act + la] {
                            Action::Accept => {}
                            _ => return false,
                        }
                    } else {
                        match actions[s_act + la] {
                            Action::Reduce(ar) => {
                                if ar != r as u32 {
                                    return false;
                                }
                            }
                            _ => return false,
                        }
                    }
                }
                la += 1;
            }
        } else {
            proof {
                reveal(canon_core_bits_ok);
                assert(!core_has_item(items_seq, s as int, comp_item as int, n_items, cols));
            }
        }
        r += 1;
    }
    proof {
        lemma_rule_offsets_at(rule_offsets@, rule_syms@, n_rules, 0);
    }
    let acc_item = rule_offsets[1];
    assert(0 <= (s_item_base as int + acc_item as int) * (cols as int) + (eof_col as int) < (total_slots as int)) by (nonlinear_arith)
        requires s_item_base == s * n_items, s < n_states, acc_item < n_items, eof_col < cols, total_slots == n_states * n_items * cols;
    let mut c: usize = 0;
    while c < cols
        invariant
            0 <= c <= cols,
            forall|ci: int| 0 <= ci < c ==> match #[trigger] actions@[(s as int) * (cols as int) + ci] {
                Action::Reduce(r) => 1 <= (r as int) < n_rules
                    && items_seq[item_slot(s as int, rule_offsets@[r as int + 1] as int + (r as int), ci, n_items, cols)],
                Action::Accept => ci == eof_col as int
                    && items_seq[item_slot(s as int, rule_offsets@[1] as int, eof_col as int, n_items, cols)],
                _ => true,
            },
        decreases cols - c,
    {
        match actions[s_act + c] {
            Action::Reduce(rr) => {
                let rru = rr as usize;
                if rru == 0 || rru >= n_rules {
                    return false;
                }
                assert(0 <= (rru as int) < n_rules);
                assert(rule_offsets@[rru as int] <= rule_offsets@[rru as int + 1] && rule_offsets@[rru as int + 1] <= rule_syms@.len());
                let comp_item = rule_offsets[rru + 1] + rru;
                assert(0 <= (s_item_base as int + comp_item as int) * (cols as int) + (c as int) < (total_slots as int)) by (nonlinear_arith)
                    requires s_item_base == s * n_items, s < n_states, comp_item < n_items, c < cols, total_slots == n_states * n_items * cols;
                if !exec_item_source_at(items, (s_item_base + comp_item) * cols + c, n_states, n_items, cols) {
                    return false;
                }
            }
            Action::Accept => {
                if c != eof_col {
                    return false;
                }
                if !exec_item_source_at(items, (s_item_base + acc_item) * cols + eof_col, n_states, n_items, cols) {
                    return false;
                }
            }
            _ => {}
        }
        c += 1;
    }
    true
}

#[allow(clippy::too_many_arguments)]
#[verifier::rlimit(40)]
fn verify_lr1_all_shift_goto_closure_bits(
    items: &ItemSource,
    core_bits: &[u64],
    actions: &[Action],
    gotos: &[Option<u32>],
    rule_lhs: &[u32],
    rule_offsets: &[usize],
    rule_syms: &[u32],
    nullable: &[bool],
    first: &[bool],
    n_states: usize,
    n_items: usize,
    cols: usize,
    nts: usize,
    n_rules: usize,
    total_slots: usize,
) -> (ok: bool)
    requires
        item_source_wf(items, n_states, n_items, cols),
        canon_core_bits_ok(item_source_view(items, n_states, n_items, cols), core_bits@, n_states, n_items, cols),
        item_source_wf(items, n_states, n_items, cols),
        n_states * n_items <= core_bits.len() * 64,
        n_states >= 1,
        n_rules >= 1,
        cols >= 1,
        n_items == rule_syms@.len() + n_rules,
        total_slots == n_states * n_items * cols,
        actions@.len() == n_states * cols,
        gotos@.len() == n_states * nts,
        rule_lhs@.len() == n_rules,
        rule_offsets@.len() == n_rules + 1,
        nullable@.len() == nts,
        first@.len() == nts * cols,
        forall|k: int| 0 <= k < n_rules ==>
            #[trigger] rule_offsets@[k] <= rule_offsets@[k + 1] && rule_offsets@[k + 1] <= rule_syms@.len(),
        forall|k: int| 1 <= k < n_rules ==> (rule_lhs@[k] as int) < nts,
        (n_items as int) * (cols as int) <= usize::MAX as int,
        n_states * n_items * cols <= usize::MAX as int,
    ensures
        ok ==> (
            lr1_shift_goto_ok(item_source_view(items, n_states, n_items, cols), actions@, gotos@, rule_offsets@, rule_syms@, n_states, n_items, cols, nts, n_rules)
            && lr1_closure_ok(item_source_view(items, n_states, n_items, cols), rule_lhs@, rule_offsets@, rule_syms@, nullable@, first@, n_states, n_items, cols, nts, n_rules)
        ),
{
    let ghost items_seq = item_source_view(items, n_states, n_items, cols);
    let mut s3: usize = 0;
    while s3 < n_states
        invariant
            0 <= s3 <= n_states,
            n_states >= 1,
            n_rules >= 1,
            cols >= 1,
            n_items == rule_syms@.len() + n_rules,
            total_slots == n_states * n_items * cols,
            actions@.len() == n_states * cols,
            gotos@.len() == n_states * nts,
            rule_lhs@.len() == n_rules,
            rule_offsets@.len() == n_rules + 1,
            nullable@.len() == nts,
            first@.len() == nts * cols,
            canon_core_bits_ok(item_source_view(items, n_states, n_items, cols), core_bits@, n_states, n_items, cols),
            item_source_wf(items, n_states, n_items, cols),
            (n_items as int) * (cols as int) <= usize::MAX as int,
            n_states * n_items <= core_bits.len() * 64,
            items_seq == item_source_view(items, n_states, n_items, cols),
            forall|k: int| 0 <= k < n_rules ==>
                #[trigger] rule_offsets@[k] <= rule_offsets@[k + 1] && rule_offsets@[k + 1] <= rule_syms@.len(),
            forall|k: int| 1 <= k < n_rules ==> (rule_lhs@[k] as int) < nts,
            forall|si: int, r: int, dot: int, la: int|
                0 <= si < s3 && 0 <= r < n_rules && 0 <= dot < (rule_offsets@[r + 1] as int) - (rule_offsets@[r] as int)
                    && 0 <= la < cols
                    && #[trigger] items_seq[item_slot(si, rule_offsets@[r] as int + r + dot, la, n_items, cols)]
                ==> ({
                    let sym = rule_syms@[rule_offsets@[r] as int + dot] as int;
                    if sym < cols {
                        match actions@[si * (cols as int) + sym] {
                            Action::Shift(t) => (t as int) < n_states
                                && items_seq[item_slot(t as int, rule_offsets@[r] as int + r + dot + 1, la, n_items, cols)],
                            _ => false,
                        }
                    } else {
                        sym - (cols as int) < nts
                            && match gotos@[si * (nts as int) + (sym - (cols as int))] {
                                Some(t) => (t as int) < n_states
                                    && items_seq[item_slot(t as int, rule_offsets@[r] as int + r + dot + 1, la, n_items, cols)],
                                None => false,
                            }
                    }
                }),
            forall|si: int, r: int, dot: int, la: int|
                0 <= si < s3 && 0 <= r < n_rules && 0 <= dot < (rule_offsets@[r + 1] as int) - (rule_offsets@[r] as int)
                    && 0 <= la < cols
                    && #[trigger] items_seq[item_slot(si, rule_offsets@[r] as int + r + dot, la, n_items, cols)]
                    && (rule_syms@[rule_offsets@[r] as int + dot] as int) >= cols
                ==> ({
                    let b = (rule_syms@[rule_offsets@[r] as int + dot] as int) - (cols as int);
                    0 <= b < nts
                        && (forall|r2: int| 1 <= r2 < n_rules && rule_lhs@[r2] as int == b ==> (
                            (forall|p: int|
                                rule_offsets@[r] as int + dot + 1 <= p < rule_offsets@[r + 1] as int
                                    && suffix_nullable(rule_syms@, nullable@, cols, nts, rule_offsets@[r] as int + dot + 1, p)
                                ==> {
                                    let bsym = (#[trigger] rule_syms@[p]) as int;
                                    if bsym < cols as int {
                                        items_seq[item_slot(si, rule_offsets@[r2] as int + r2, bsym, n_items, cols)]
                                    } else {
                                        let b2 = bsym - (cols as int);
                                        0 <= b2 < nts
                                            && (forall|t: int| 0 <= t < cols as int && #[trigger] first@[b2 * (cols as int) + t] ==>
                                                items_seq[item_slot(si, rule_offsets@[r2] as int + r2, t, n_items, cols)])
                                    }
                                })
                            && (suffix_nullable(rule_syms@, nullable@, cols, nts, rule_offsets@[r] as int + dot + 1, rule_offsets@[r + 1] as int)
                                ==> items_seq[item_slot(si, rule_offsets@[r2] as int + r2, la, n_items, cols)])
                        ))
                }),
        decreases n_states - s3,
    {
        if !verify_lr1_state_shift_goto_closure_bits(items, core_bits, actions, gotos, rule_lhs, rule_offsets, rule_syms, nullable, first, s3, n_states, n_items, cols, nts, n_rules, total_slots) {
            return false;
        }
        s3 += 1;
    }
    true
}

proof fn lemma_rule_offsets_at(
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    n_rules: usize,
    k: int,
)
    requires
        forall|r: int| 0 <= r < n_rules ==>
            #[trigger] rule_offsets[r] <= rule_offsets[r + 1] && rule_offsets[r + 1] <= rule_syms.len(),
        0 <= k < n_rules,
    ensures
        rule_offsets[k] <= rule_offsets[k + 1] && rule_offsets[k + 1] <= rule_syms.len(),
{
}

/// Bit-packed, core-skipping Verus-verified validator for `lr1_item_cert_ok`.
#[allow(clippy::too_many_arguments)]
#[verifier::rlimit(300)]
pub(crate) fn verify_lr1_item_cert_bits(
    items: &ItemSource,
    core_bits: &[u64],
    actions: &[Action],
    gotos: &[Option<u32>],
    rule_lhs: &[u32],
    rule_offsets: &[usize],
    rule_syms: &[u32],
    nullable: &[bool],
    first: &[bool],
    n_states: usize,
    n_items: usize,
    cols: usize,
    eof_col: usize,
    nts: usize,
    initial: u32,
) -> (ok: bool)
    requires
        item_source_wf(items, n_states, n_items, cols),
        canon_core_bits_ok(item_source_view(items, n_states, n_items, cols), core_bits@, n_states, n_items, cols),
        (n_items as int) * (cols as int) <= usize::MAX as int,
        n_states * n_items * cols <= usize::MAX as int,
    ensures
        ok ==> lr1_item_cert_ok(
            item_source_view(items, n_states, n_items, cols),
            actions@, gotos@, rule_lhs@, rule_offsets@, rule_syms@,
            nullable@, first@, n_states, n_items, cols, eof_col, nts, initial,
        ),
{
    let n_rules = rule_lhs.len();
    if n_states == 0 || n_rules == 0 || n_rules > u32::MAX as usize || cols == 0 || eof_col != cols - 1 || (initial as usize) >= n_states {
        return false;
    }
    if rule_offsets.len() == 0 || rule_offsets.len() - 1 != n_rules || nullable.len() != nts {
        return false;
    }
    if rule_syms.len().checked_add(n_rules) != Some(n_items) {
        return false;
    }
    let sn = match n_states.checked_mul(n_items) {
        Some(v) => v,
        None => return false,
    };
    let total_slots = match sn.checked_mul(cols) {
        Some(v) => v,
        None => return false,
    };
    if core_bits.len() < sn / 64 + if sn % 64 != 0 { 1 } else { 0 }
    {
        return false;
    }
    if n_states.checked_mul(cols) != Some(actions.len())
        || n_states.checked_mul(nts) != Some(gotos.len())
        || nts.checked_mul(cols) != Some(first.len())
    {
        return false;
    }
    let mut ri: usize = 0;
    while ri < n_rules
        invariant
            0 <= ri <= n_rules,
            rule_offsets@.len() == n_rules + 1,
            rule_lhs@.len() == n_rules,
            forall|k: int| 0 <= k < ri ==>
                #[trigger] rule_offsets@[k] <= rule_offsets@[k + 1] && rule_offsets@[k + 1] <= rule_syms@.len(),
            forall|k: int| 1 <= k < ri ==> (rule_lhs@[k] as int) < nts,
        decreases n_rules - ri,
    {
        if rule_offsets[ri] > rule_offsets[ri + 1] || rule_offsets[ri + 1] > rule_syms.len() || (ri >= 1 && (rule_lhs[ri] as usize) >= nts) {
            return false;
        }
        ri += 1;
    }
    assert(ri == n_rules);
    assert(rule_offsets_monotonic(rule_offsets@, rule_syms@, n_rules));
    let ghost items_seq = item_source_view(items, n_states, n_items, cols);
    assert(0 <= (initial as int) * (n_items as int) + (rule_offsets@[0] as int) < (sn as int)
        && 0 <= ((initial as int) * (n_items as int) + (rule_offsets@[0] as int)) * (cols as int) + (eof_col as int) < (total_slots as int)) by (nonlinear_arith)
        requires (initial as int) < n_states, (rule_offsets@[0] as int) < n_items, eof_col < cols, sn == n_states * n_items, total_slots == sn * cols;
    if !exec_item_source_at(items, ((initial as usize) * n_items + rule_offsets[0]) * cols + eof_col, n_states, n_items, cols) {
        return false;
    }
    let mut s: usize = 0;
    while s < n_states
        invariant
            0 <= s <= n_states,
            n_states >= 1,
            n_rules >= 1,
            cols >= 1,
            eof_col == cols - 1,
            (initial as int) < n_states,
            n_items == rule_syms@.len() + n_rules,
            sn == n_states * n_items,
            total_slots == sn * cols,
            actions@.len() == n_states * cols,
            gotos@.len() == n_states * nts,
            rule_lhs@.len() == n_rules,
            rule_offsets@.len() == n_rules + 1,
            nullable@.len() == nts,
            first@.len() == nts * cols,
            canon_core_bits_ok(item_source_view(items, n_states, n_items, cols), core_bits@, n_states, n_items, cols),
            item_source_wf(items, n_states, n_items, cols),
            (n_items as int) * (cols as int) <= usize::MAX as int,
            n_states * n_items <= core_bits.len() * 64,
            items_seq == item_source_view(items, n_states, n_items, cols),
            forall|k: int| 0 <= k < n_rules ==>
                #[trigger] rule_offsets@[k] <= rule_offsets@[k + 1] && rule_offsets@[k + 1] <= rule_syms@.len(),
            forall|k: int| 1 <= k < n_rules ==> (rule_lhs@[k] as int) < nts,
            forall|si: int, r: int, la: int|
                0 <= si < s && 0 <= r < n_rules && 0 <= la < cols
                    && #[trigger] items_seq[item_slot(si, rule_offsets@[r + 1] as int + r, la, n_items, cols)]
                ==> if r == 0 {
                    la == eof_col as int && actions@[si * (cols as int) + la] == Action::Accept
                } else {
                    actions@[si * (cols as int) + la] == Action::Reduce(r as u32)
                },
            forall|si: int, c: int|
                0 <= si < s && 0 <= c < cols ==> match #[trigger] actions@[si * (cols as int) + c] {
                    Action::Reduce(r) => 1 <= (r as int) < n_rules
                        && items_seq[item_slot(si, rule_offsets@[r as int + 1] as int + (r as int), c, n_items, cols)],
                    Action::Accept => c == eof_col as int
                        && items_seq[item_slot(si, rule_offsets@[1] as int, eof_col as int, n_items, cols)],
                    _ => true,
                },
        decreases n_states - s,
    {
        if !verify_lr1_state_reduce_accept_bits(items, core_bits, actions, rule_offsets, rule_syms, s, n_states, n_items, cols, eof_col, n_rules, total_slots) {
            return false;
        }
        s += 1;
    }
    let mut s2: usize = 0;
    while s2 < n_states
        invariant
            0 <= s2 <= n_states,
            n_states >= 1,
            n_rules >= 1,
            cols >= 1,
            n_items == rule_syms@.len() + n_rules,
            sn == n_states * n_items,
            total_slots == sn * cols,
            actions@.len() == n_states * cols,
            gotos@.len() == n_states * nts,
            rule_offsets@.len() == n_rules + 1,
            canon_core_bits_ok(item_source_view(items, n_states, n_items, cols), core_bits@, n_states, n_items, cols),
            item_source_wf(items, n_states, n_items, cols),
            (n_items as int) * (cols as int) <= usize::MAX as int,
            n_states * n_items <= core_bits.len() * 64,
            items_seq == item_source_view(items, n_states, n_items, cols),
            rule_offsets_monotonic(rule_offsets@, rule_syms@, n_rules),
            forall|si: int, c: int|
                0 <= si < s2 && 0 <= c < cols ==> match #[trigger] actions@[si * (cols as int) + c] {
                    Action::Shift(_) => has_item_expecting(items_seq, rule_offsets@, rule_syms@, si, c, n_items, cols, n_rules),
                    _ => true,
                },
            forall|si: int, nt: int|
                0 <= si < s2 && 0 <= nt < nts ==> match #[trigger] gotos@[si * (nts as int) + nt] {
                    Some(_) => has_item_expecting(items_seq, rule_offsets@, rule_syms@, si, (cols as int) + nt, n_items, cols, n_rules),
                    None => true,
                },
        decreases n_states - s2,
    {
        if !verify_lr1_state_no_extra_shift_goto_bits(items, core_bits, actions, gotos, rule_offsets, rule_syms, s2, n_states, n_items, cols, nts, n_rules, total_slots) {
            return false;
        }
        s2 += 1;
    }
    proof {
        assert forall|k: int| 0 <= k < n_rules implies
            #[trigger] rule_offsets@[k] <= rule_offsets@[k + 1] && rule_offsets@[k + 1] <= rule_syms@.len() by {
            lemma_rule_offsets_at(rule_offsets@, rule_syms@, n_rules, k);
        };
    }
    if !verify_lr1_all_shift_goto_closure_bits(items, core_bits, actions, gotos, rule_lhs, rule_offsets, rule_syms, nullable, first, n_states, n_items, cols, nts, n_rules, total_slots) {
        return false;
    }
    assert(total_slots == (n_states * n_items * cols) as usize);
    assert(items_seq == item_source_view(items, n_states, n_items, cols));
    true
}

pub(crate) open spec fn core_has_item(
    items: Seq<bool>,
    s: int,
    item_id: int,
    n_items: usize,
    cols: usize,
) -> bool {
    exists|la: int| 0 <= la < cols && #[trigger] items[item_slot(s, item_id, la, n_items, cols)]
}

/// Menhir-style reverse-advance (kernel-prefix) invariant:
/// 1. `initial` contains no `dot > 0` items.
/// 2. For every `Shift(t)` on `c` (or `Goto(t)` on `nt`) from `u`, every `dot > 0`
///    item `(r, dot)` in `t` has `rhs(r)[dot - 1] == sym` and `(r, dot - 1)` in `u`.
pub(crate) open spec fn lr1_reverse_advance_ok(
    items: Seq<bool>,
    actions: Seq<Action>,
    gotos: Seq<Option<u32>>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    n_states: usize,
    n_items: usize,
    cols: usize,
    nts: usize,
    n_rules: usize,
    initial: u32,
) -> bool {
    n_states >= 1
        && n_rules >= 1
        && cols >= 1
        && (initial as int) < n_states
        && n_items == rule_syms.len() + n_rules
        && items.len() == n_states * n_items * cols
        && actions.len() == n_states * cols
        && gotos.len() == n_states * nts
        && rule_offsets.len() == n_rules + 1
        // Initial state has no dot > 0 items.
        && (forall|r: int, dot: int|
            0 <= r < n_rules && 1 <= dot <= (rule_offsets[r + 1] as int) - (rule_offsets[r] as int) ==>
                !#[trigger] core_has_item(items, initial as int, rule_offsets[r] as int + r + dot, n_items, cols))
        // Every Shift(t) on c from u: every dot > 0 item (r, dot) in t has rhs(r)[dot - 1] == c and (r, dot - 1) in u.
        && (forall|u: int, c: int, t: u32, r: int, dot: int|
            #![trigger actions[u * (cols as int) + c], core_has_item(items, t as int, rule_offsets[r] as int + r + dot, n_items, cols)]
            0 <= u < n_states && 0 <= c < cols && 0 <= r < n_rules
                && 1 <= dot <= (rule_offsets[r + 1] as int) - (rule_offsets[r] as int)
                && actions[u * (cols as int) + c] == Action::Shift(t)
                && core_has_item(items, t as int, rule_offsets[r] as int + r + dot, n_items, cols)
            ==> (t as int) < n_states
                && (rule_syms[rule_offsets[r] as int + dot - 1] as int) == c
                && core_has_item(items, u, rule_offsets[r] as int + r + dot - 1, n_items, cols))
        // Every Goto(t) on nt from u: every dot > 0 item (r, dot) in t has rhs(r)[dot - 1] == cols + nt and (r, dot - 1) in u.
        && (forall|u: int, nt: int, t: u32, r: int, dot: int|
            #![trigger gotos[u * (nts as int) + nt], core_has_item(items, t as int, rule_offsets[r] as int + r + dot, n_items, cols)]
            0 <= u < n_states && 0 <= nt < nts && 0 <= r < n_rules
                && 1 <= dot <= (rule_offsets[r + 1] as int) - (rule_offsets[r] as int)
                && gotos[u * (nts as int) + nt] == Some(t)
                && core_has_item(items, t as int, rule_offsets[r] as int + r + dot, n_items, cols)
            ==> (t as int) < n_states
                && (rule_syms[rule_offsets[r] as int + dot - 1] as int) == (cols as int) + nt
                && core_has_item(items, u, rule_offsets[r] as int + r + dot - 1, n_items, cols))
}

fn exec_core_has_item(
    items: &[bool],
    s: usize,
    item_id: usize,
    n_items: usize,
    cols: usize,
) -> (res: bool)
    requires
        cols >= 1,
        item_id < n_items,
        (s * n_items + item_id) * cols + cols <= items.len(),
    ensures
        res == core_has_item(items@, s as int, item_id as int, n_items, cols),
{
    assert((s as int) * (n_items as int) + (item_id as int) < (items@.len() as int)) by (nonlinear_arith)
        requires
            cols >= 1,
            ((s as int) * (n_items as int) + (item_id as int)) * (cols as int) + (cols as int) <= items@.len();
    let base = (s * n_items + item_id) * cols;
    let mut la: usize = 0;
    while la < cols
        invariant
            0 <= la <= cols,
            base == (s * n_items + item_id) * cols,
            base + cols <= items.len(),
            forall|k: int| 0 <= k < la ==> !items@[item_slot(s as int, item_id as int, k, n_items, cols)],
        decreases cols - la,
    {
        if items[base + la] {
            assert(items@[item_slot(s as int, item_id as int, la as int, n_items, cols)]);
            return true;
        }
        la += 1;
    }
    false
}

spec fn rule_offsets_monotonic(rule_offsets: Seq<usize>, rule_syms: Seq<u32>, n_rules: usize) -> bool {
    forall|r: int| 0 <= r < n_rules ==>
        #[trigger] rule_offsets[r] <= rule_offsets[r + 1] && rule_offsets[r + 1] <= rule_syms.len()
}

#[verifier::rlimit(30)]
#[verifier::loop_isolation(false)]
fn verify_lr1_reverse_advance_shifts(
    items: &[bool],
    actions: &[Action],
    rule_offsets: &[usize],
    rule_syms: &[u32],
    n_states: usize,
    n_items: usize,
    cols: usize,
    n_rules: usize,
) -> (ok: bool)
    requires
        n_states >= 1,
        n_rules >= 1,
        cols >= 1,
        n_items == rule_syms@.len() + n_rules,
        items@.len() == n_states * n_items * cols,
        actions@.len() == n_states * cols,
        rule_offsets@.len() == n_rules + 1,
        rule_offsets_monotonic(rule_offsets@, rule_syms@, n_rules),
    ensures
        ok ==> (forall|u: int, c: int, t: u32, r: int, dot: int|
            #![trigger actions@[u * (cols as int) + c], core_has_item(items@, t as int, rule_offsets@[r] as int + r + dot, n_items, cols)]
            0 <= u < n_states && 0 <= c < cols && 0 <= r < n_rules
                && 1 <= dot <= (rule_offsets@[r + 1] as int) - (rule_offsets@[r] as int)
                && actions@[u * (cols as int) + c] == Action::Shift(t)
                && core_has_item(items@, t as int, rule_offsets@[r] as int + r + dot, n_items, cols)
            ==> (t as int) < n_states
                && (rule_syms@[rule_offsets@[r] as int + dot - 1] as int) == c
                && core_has_item(items@, u, rule_offsets@[r] as int + r + dot - 1, n_items, cols)),
{
    let mut u: usize = 0;
    let mut row: usize = 0;
    while u < n_states
        invariant
            0 <= u <= n_states,
            row == u * cols,
            forall|ui: int, ci: int, t: u32, r: int, dot: int|
                #![trigger actions@[ui * (cols as int) + ci], core_has_item(items@, t as int, rule_offsets@[r] as int + r + dot, n_items, cols)]
                0 <= ui < u && 0 <= ci < cols && 0 <= r < n_rules
                    && 1 <= dot <= (rule_offsets@[r + 1] as int) - (rule_offsets@[r] as int)
                    && actions@[ui * (cols as int) + ci] == Action::Shift(t)
                    && core_has_item(items@, t as int, rule_offsets@[r] as int + r + dot, n_items, cols)
                ==> (t as int) < n_states
                    && (rule_syms@[rule_offsets@[r] as int + dot - 1] as int) == ci
                    && core_has_item(items@, ui, rule_offsets@[r] as int + r + dot - 1, n_items, cols),
        decreases n_states - u,
    {
        assert((u as int) * (cols as int) + (cols as int) <= actions.len()) by (nonlinear_arith)
            requires
                0 <= (u as int) < n_states,
                cols >= 1,
                actions.len() == (n_states as int) * (cols as int);
        let mut c: usize = 0;
        while c < cols
            invariant
                0 <= c <= cols,
                0 <= u < n_states,
                row == u * cols,
                row + cols <= actions.len(),
                forall|ci: int, t: u32, r: int, dot: int|
                    #![trigger actions@[u as int * (cols as int) + ci], core_has_item(items@, t as int, rule_offsets@[r] as int + r + dot, n_items, cols)]
                    0 <= ci < c && 0 <= r < n_rules
                        && 1 <= dot <= (rule_offsets@[r + 1] as int) - (rule_offsets@[r] as int)
                        && actions@[u as int * (cols as int) + ci] == Action::Shift(t)
                        && core_has_item(items@, t as int, rule_offsets@[r] as int + r + dot, n_items, cols)
                    ==> (t as int) < n_states
                        && (rule_syms@[rule_offsets@[r] as int + dot - 1] as int) == ci
                        && core_has_item(items@, u as int, rule_offsets@[r] as int + r + dot - 1, n_items, cols),
            decreases cols - c,
        {
            if let Action::Shift(t) = actions[row + c] {
                if (t as usize) >= n_states {
                    return false;
                }
                let mut r: usize = 0;
                while r < n_rules
                    invariant
                        0 <= r <= n_rules,
                        0 <= u < n_states,
                        0 <= c < cols,
                        cols >= 1,
                        (t as int) < n_states,
                        actions@[u as int * (cols as int) + (c as int)] == Action::Shift(t),
                        n_items == rule_syms@.len() + n_rules,
                        items@.len() == n_states * n_items * cols,
                        rule_offsets@.len() == n_rules + 1,
                        forall|ri: int, dot: int|
                            0 <= ri < r && 1 <= dot <= (rule_offsets@[ri + 1] as int) - (rule_offsets@[ri] as int)
                                && #[trigger] core_has_item(items@, t as int, rule_offsets@[ri] as int + ri + dot, n_items, cols)
                            ==> (rule_syms@[rule_offsets@[ri] as int + dot - 1] as int) == (c as int)
                                && core_has_item(items@, u as int, rule_offsets@[ri] as int + ri + dot - 1, n_items, cols),
                    decreases n_rules - r,
                {
                    let start = rule_offsets[r];
                    let end = rule_offsets[r + 1];
                    let rhs_len = end - start;
                    let mut dot: usize = 1;
                    while dot <= rhs_len
                        invariant
                            1 <= dot <= rhs_len + 1,
                            start == rule_offsets@[r as int],
                            end == rule_offsets@[r as int + 1],
                            rhs_len == end - start,
                            end <= rule_syms@.len(),
                            r < n_rules,
                            u < n_states,
                            cols >= 1,
                            (t as int) < n_states,
                            n_items == rule_syms@.len() + n_rules,
                            items@.len() == n_states * n_items * cols,
                            forall|d: int| 1 <= d < dot
                                && #[trigger] core_has_item(items@, t as int, start as int + r as int + d, n_items, cols)
                            ==> (rule_syms@[start as int + d - 1] as int) == (c as int)
                                && core_has_item(items@, u as int, start as int + r as int + d - 1, n_items, cols),
                        decreases rhs_len + 1 - dot,
                    {
                        let item_id = start + r + dot;
                        assert(((t as int) * (n_items as int) + (item_id as int)) * (cols as int) + (cols as int) <= items@.len()) by (nonlinear_arith)
                            requires
                                0 <= (t as int) < n_states,
                                0 <= (item_id as int) < n_items,
                                cols >= 1,
                                items@.len() == (n_states as int) * (n_items as int) * (cols as int);
                        if exec_core_has_item(items, t as usize, item_id, n_items, cols) {
                            assert(((u as int) * (n_items as int) + ((item_id - 1) as int)) * (cols as int) + (cols as int) <= items@.len()) by (nonlinear_arith)
                                requires
                                    0 <= (u as int) < n_states,
                                    0 <= ((item_id - 1) as int) < n_items,
                                    cols >= 1,
                                    items@.len() == (n_states as int) * (n_items as int) * (cols as int);
                            if (rule_syms[start + dot - 1] as usize) != c
                                || !exec_core_has_item(items, u, item_id - 1, n_items, cols)
                            {
                                return false;
                            }
                        }
                        dot += 1;
                    }
                    r += 1;
                }
            }
            assert forall|t2: u32, r: int, dot: int|
                #![trigger core_has_item(items@, t2 as int, rule_offsets@[r] as int + r + dot, n_items, cols)]
                0 <= r < n_rules
                    && 1 <= dot <= (rule_offsets@[r + 1] as int) - (rule_offsets@[r] as int)
                    && actions@[u as int * (cols as int) + (c as int)] == Action::Shift(t2)
                implies (t2 as int) < n_states
                    && (core_has_item(items@, t2 as int, rule_offsets@[r] as int + r + dot, n_items, cols) ==> (
                        (rule_syms@[rule_offsets@[r] as int + dot - 1] as int) == (c as int)
                            && core_has_item(items@, u as int, rule_offsets@[r] as int + r + dot - 1, n_items, cols)
                    )) by {
                assert(actions@[u as int * (cols as int) + (c as int)] == actions@[row as int + (c as int)]);
            };
            c += 1;
        }
        assert((row as int) + (cols as int) == ((u as int) + 1) * (cols as int)) by (nonlinear_arith)
            requires row == u * cols;
        row += cols;
        u += 1;
    }
    true
}

#[verifier::rlimit(30)]
#[verifier::loop_isolation(false)]
fn verify_lr1_reverse_advance_gotos(
    items: &[bool],
    gotos: &[Option<u32>],
    rule_offsets: &[usize],
    rule_syms: &[u32],
    n_states: usize,
    n_items: usize,
    cols: usize,
    nts: usize,
    n_rules: usize,
) -> (ok: bool)
    requires
        n_states >= 1,
        n_rules >= 1,
        cols >= 1,
        n_items == rule_syms@.len() + n_rules,
        items@.len() == n_states * n_items * cols,
        gotos@.len() == n_states * nts,
        rule_offsets@.len() == n_rules + 1,
        rule_offsets_monotonic(rule_offsets@, rule_syms@, n_rules),
    ensures
        ok ==> (forall|u: int, nt: int, t: u32, r: int, dot: int|
            #![trigger gotos@[u * (nts as int) + nt], core_has_item(items@, t as int, rule_offsets@[r] as int + r + dot, n_items, cols)]
            0 <= u < n_states && 0 <= nt < nts && 0 <= r < n_rules
                && 1 <= dot <= (rule_offsets@[r + 1] as int) - (rule_offsets@[r] as int)
                && gotos@[u * (nts as int) + nt] == Some(t)
                && core_has_item(items@, t as int, rule_offsets@[r] as int + r + dot, n_items, cols)
            ==> (t as int) < n_states
                && (rule_syms@[rule_offsets@[r] as int + dot - 1] as int) == (cols as int) + nt
                && core_has_item(items@, u, rule_offsets@[r] as int + r + dot - 1, n_items, cols)),
{
    let mut u2: usize = 0;
    let mut row2: usize = 0;
    while u2 < n_states
        invariant
            0 <= u2 <= n_states,
            row2 == u2 * nts,
            forall|ui: int, nti: int, t: u32, r: int, dot: int|
                #![trigger gotos@[ui * (nts as int) + nti], core_has_item(items@, t as int, rule_offsets@[r] as int + r + dot, n_items, cols)]
                0 <= ui < u2 && 0 <= nti < nts && 0 <= r < n_rules
                    && 1 <= dot <= (rule_offsets@[r + 1] as int) - (rule_offsets@[r] as int)
                    && gotos@[ui * (nts as int) + nti] == Some(t)
                    && core_has_item(items@, t as int, rule_offsets@[r] as int + r + dot, n_items, cols)
                ==> (t as int) < n_states
                    && (rule_syms@[rule_offsets@[r] as int + dot - 1] as int) == (cols as int) + nti
                    && core_has_item(items@, ui, rule_offsets@[r] as int + r + dot - 1, n_items, cols),
        decreases n_states - u2,
    {
        assert((u2 as int) * (nts as int) + (nts as int) <= gotos.len()) by (nonlinear_arith)
            requires
                0 <= (u2 as int) < n_states,
                gotos.len() == (n_states as int) * (nts as int);
        let mut nt: usize = 0;
        while nt < nts
            invariant
                0 <= nt <= nts,
                0 <= u2 < n_states,
                row2 == u2 * nts,
                row2 + nts <= gotos.len(),
                forall|nti: int, t: u32, r: int, dot: int|
                    #![trigger gotos@[u2 as int * (nts as int) + nti], core_has_item(items@, t as int, rule_offsets@[r] as int + r + dot, n_items, cols)]
                    0 <= nti < nt && 0 <= r < n_rules
                        && 1 <= dot <= (rule_offsets@[r + 1] as int) - (rule_offsets@[r] as int)
                        && gotos@[u2 as int * (nts as int) + nti] == Some(t)
                        && core_has_item(items@, t as int, rule_offsets@[r] as int + r + dot, n_items, cols)
                    ==> (t as int) < n_states
                        && (rule_syms@[rule_offsets@[r] as int + dot - 1] as int) == (cols as int) + nti
                        && core_has_item(items@, u2 as int, rule_offsets@[r] as int + r + dot - 1, n_items, cols),
            decreases nts - nt,
        {
            if let Some(t) = gotos[row2 + nt] {
                if (t as usize) >= n_states {
                    return false;
                }
                let expected_sym = match cols.checked_add(nt) {
                    Some(v) => v,
                    None => return false,
                };
                let mut r: usize = 0;
                while r < n_rules
                    invariant
                        0 <= r <= n_rules,
                        0 <= u2 < n_states,
                        0 <= nt < nts,
                        cols >= 1,
                        (t as int) < n_states,
                        expected_sym == cols + nt,
                        gotos@[u2 as int * (nts as int) + (nt as int)] == Some(t),
                        n_items == rule_syms@.len() + n_rules,
                        items@.len() == n_states * n_items * cols,
                        rule_offsets@.len() == n_rules + 1,
                        forall|ri: int, dot: int|
                            0 <= ri < r && 1 <= dot <= (rule_offsets@[ri + 1] as int) - (rule_offsets@[ri] as int)
                                && #[trigger] core_has_item(items@, t as int, rule_offsets@[ri] as int + ri + dot, n_items, cols)
                            ==> (rule_syms@[rule_offsets@[ri] as int + dot - 1] as int) == (cols as int) + (nt as int)
                                && core_has_item(items@, u2 as int, rule_offsets@[ri] as int + ri + dot - 1, n_items, cols),
                    decreases n_rules - r,
                {
                    let start = rule_offsets[r];
                    let end = rule_offsets[r + 1];
                    let rhs_len = end - start;
                    let mut dot: usize = 1;
                    while dot <= rhs_len
                        invariant
                            1 <= dot <= rhs_len + 1,
                            start == rule_offsets@[r as int],
                            end == rule_offsets@[r as int + 1],
                            rhs_len == end - start,
                            end <= rule_syms@.len(),
                            r < n_rules,
                            u2 < n_states,
                            cols >= 1,
                            (t as int) < n_states,
                            expected_sym == cols + nt,
                            n_items == rule_syms@.len() + n_rules,
                            items@.len() == n_states * n_items * cols,
                            forall|d: int| 1 <= d < dot
                                && #[trigger] core_has_item(items@, t as int, start as int + r as int + d, n_items, cols)
                            ==> (rule_syms@[start as int + d - 1] as int) == (cols as int) + (nt as int)
                                && core_has_item(items@, u2 as int, start as int + r as int + d - 1, n_items, cols),
                        decreases rhs_len + 1 - dot,
                    {
                        let item_id = start + r + dot;
                        assert(((t as int) * (n_items as int) + (item_id as int)) * (cols as int) + (cols as int) <= items@.len()) by (nonlinear_arith)
                            requires
                                0 <= (t as int) < n_states,
                                0 <= (item_id as int) < n_items,
                                cols >= 1,
                                items@.len() == (n_states as int) * (n_items as int) * (cols as int);
                        if exec_core_has_item(items, t as usize, item_id, n_items, cols) {
                            assert(((u2 as int) * (n_items as int) + ((item_id - 1) as int)) * (cols as int) + (cols as int) <= items@.len()) by (nonlinear_arith)
                                requires
                                    0 <= (u2 as int) < n_states,
                                    0 <= ((item_id - 1) as int) < n_items,
                                    cols >= 1,
                                    items@.len() == (n_states as int) * (n_items as int) * (cols as int);
                            if (rule_syms[start + dot - 1] as usize) != expected_sym
                                || !exec_core_has_item(items, u2, item_id - 1, n_items, cols)
                            {
                                return false;
                            }
                        }
                        dot += 1;
                    }
                    r += 1;
                }
            }
            assert forall|t2: u32, r: int, dot: int|
                #![trigger core_has_item(items@, t2 as int, rule_offsets@[r] as int + r + dot, n_items, cols)]
                0 <= r < n_rules
                    && 1 <= dot <= (rule_offsets@[r + 1] as int) - (rule_offsets@[r] as int)
                    && gotos@[u2 as int * (nts as int) + (nt as int)] == Some(t2)
                implies (t2 as int) < n_states
                    && (core_has_item(items@, t2 as int, rule_offsets@[r] as int + r + dot, n_items, cols) ==> (
                        (rule_syms@[rule_offsets@[r] as int + dot - 1] as int) == (cols as int) + (nt as int)
                            && core_has_item(items@, u2 as int, rule_offsets@[r] as int + r + dot - 1, n_items, cols)
                    )) by {
                assert(gotos@[u2 as int * (nts as int) + (nt as int)] == gotos@[row2 as int + (nt as int)]);
            };
            nt += 1;
        }
        assert((row2 as int) + (nts as int) == ((u2 as int) + 1) * (nts as int)) by (nonlinear_arith)
            requires row2 == u2 * nts;
        row2 += nts;
        u2 += 1;
    }
    true
}

/// Verus-verified exec validator for `lr1_reverse_advance_ok`.
#[verifier::rlimit(240)]
#[verifier::loop_isolation(false)]
pub(crate) fn verify_lr1_reverse_advance(
    items: &[bool],
    actions: &[Action],
    gotos: &[Option<u32>],
    rule_offsets: &[usize],
    rule_syms: &[u32],
    n_states: usize,
    n_items: usize,
    cols: usize,
    nts: usize,
    n_rules: usize,
    initial: u32,
) -> (ok: bool)
    ensures
        ok ==> lr1_reverse_advance_ok(
            items@, actions@, gotos@, rule_offsets@, rule_syms@,
            n_states, n_items, cols, nts, n_rules, initial,
        ),
{
    if n_states == 0 || n_rules == 0 || cols == 0 || (initial as usize) >= n_states {
        return false;
    }
    if rule_syms.len().checked_add(n_rules) != Some(n_items) {
        return false;
    }
    let sn = match n_states.checked_mul(n_items) {
        Some(v) => v,
        None => return false,
    };
    if sn.checked_mul(cols) != Some(items.len()) {
        return false;
    }
    if n_states.checked_mul(cols) != Some(actions.len()) {
        return false;
    }
    if n_states.checked_mul(nts) != Some(gotos.len()) {
        return false;
    }
    if n_rules.checked_add(1) != Some(rule_offsets.len()) {
        return false;
    }
    // Check rule_offsets monotonicity and bounds.
    let mut ri_chk: usize = 0;
    while ri_chk < n_rules
        invariant
            0 <= ri_chk <= n_rules,
            rule_offsets@.len() == n_rules + 1,
            forall|r: int| 0 <= r < ri_chk ==>
                #[trigger] rule_offsets@[r] <= rule_offsets@[r + 1] && rule_offsets@[r + 1] <= rule_syms@.len(),
        decreases n_rules - ri_chk,
    {
        if rule_offsets[ri_chk] > rule_offsets[ri_chk + 1] || rule_offsets[ri_chk + 1] > rule_syms.len() {
            return false;
        }
        ri_chk += 1;
    }

    assert(ri_chk == n_rules);
    assert(rule_offsets_monotonic(rule_offsets@, rule_syms@, n_rules));

    if !verify_lr1_reverse_advance_shifts(items, actions, rule_offsets, rule_syms, n_states, n_items, cols, n_rules) {
        return false;
    }
    if !verify_lr1_reverse_advance_gotos(items, gotos, rule_offsets, rule_syms, n_states, n_items, cols, nts, n_rules) {
        return false;
    }

    // 1. Initial state has no dot > 0 items.
    let mut r0: usize = 0;
    while r0 < n_rules
        invariant
            0 <= r0 <= n_rules,
            n_states >= 1,
            cols >= 1,
            (initial as int) < n_states,
            n_items == rule_syms@.len() + n_rules,
            items@.len() == n_states * n_items * cols,
            rule_offsets@.len() == n_rules + 1,
            forall|r: int, dot: int|
                0 <= r < r0 && 1 <= dot <= (rule_offsets@[r + 1] as int) - (rule_offsets@[r] as int) ==>
                    !#[trigger] core_has_item(items@, initial as int, rule_offsets@[r] as int + r + dot, n_items, cols),
        decreases n_rules - r0,
    {
        let start = rule_offsets[r0];
        let end = rule_offsets[r0 + 1];
        let rhs_len = end - start;
        let mut dot: usize = 1;
        while dot <= rhs_len
            invariant
                1 <= dot <= rhs_len + 1,
                start == rule_offsets@[r0 as int],
                end == rule_offsets@[r0 as int + 1],
                rhs_len == end - start,
                end <= rule_syms@.len(),
                r0 < n_rules,
                n_states >= 1,
                cols >= 1,
                (initial as int) < n_states,
                n_items == rule_syms@.len() + n_rules,
                items@.len() == n_states * n_items * cols,
                forall|d: int| 1 <= d < dot ==>
                    !#[trigger] core_has_item(items@, initial as int, start as int + r0 as int + d, n_items, cols),
            decreases rhs_len + 1 - dot,
        {
            let item_id = start + r0 + dot;
            assert(((initial as int) * (n_items as int) + (item_id as int)) * (cols as int) + (cols as int) <= items@.len()) by (nonlinear_arith)
                requires
                    0 <= (initial as int) < n_states,
                    0 <= (item_id as int) < n_items,
                    cols >= 1,
                    items@.len() == (n_states as int) * (n_items as int) * (cols as int);
            if exec_core_has_item(items, initial as usize, item_id, n_items, cols) {
                return false;
            }
            dot += 1;
        }
        r0 += 1;
    }
    true
}

/// Identical-kernel / union-core certificate for merged states:
/// 1. Every canonical item present in `cs` is present in `merged_core[merge_map[cs]]`.
/// 2. Every `dot > 0` item in `merged_core[merge_map[cs]]` is present in every canonical
///    state `cs` in its equivalence class (exact LR(0) kernel equality).
pub(crate) open spec fn lr_merge_core_ok(
    canon_items: Seq<bool>,
    merged_core: Seq<bool>,
    merge_map: Seq<u32>,
    rule_offsets: Seq<usize>,
    canon_states: usize,
    merged_states: usize,
    n_items: usize,
    cols: usize,
    n_rules: usize,
) -> bool {
    canon_states >= 1
        && merged_states >= 1
        && n_items >= 1
        && cols >= 1
        && n_rules >= 1
        && merge_map.len() == canon_states
        && rule_offsets.len() == n_rules + 1
        && canon_items.len() == canon_states * n_items * cols
        && merged_core.len() == merged_states * n_items
        && (forall|cs: int| 0 <= cs < canon_states ==> (merge_map[cs] as int) < merged_states)
        && (forall|cs: int, item_id: int|
            0 <= cs < canon_states && 0 <= item_id < n_items
                && core_has_item(canon_items, cs, item_id, n_items, cols) ==>
                #[trigger] merged_core[(merge_map[cs] as int) * (n_items as int) + item_id])
        && (forall|cs: int, r: int, dot: int|
            0 <= cs < canon_states && 0 <= r < n_rules
                && 1 <= dot <= (rule_offsets[r + 1] as int) - (rule_offsets[r] as int) ==>
                #[trigger] merged_core[(merge_map[cs] as int) * (n_items as int) + (rule_offsets[r] as int + r + dot)]
                    == core_has_item(canon_items, cs, rule_offsets[r] as int + r + dot, n_items, cols))
}

/// Viable-prefix stack invariant: at every position `k` on the LR stack,
/// every item `(r, dot)` present in `states[k]` has `dot <= k` and the top
/// `dot` symbols of `syms[0..k]` equal `rhs(r)[0..dot]`.
pub(crate) open spec fn stack_items_match_syms(
    items: Seq<bool>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    n_states: usize,
    n_items: usize,
    cols: usize,
    n_rules: usize,
    states: Seq<u32>,
    syms: Seq<u32>,
) -> bool {
    states.len() == syms.len() + 1
        && (forall|k: int| 0 <= k < states.len() ==> (states[k] as int) < n_states)
        && (forall|k: int, r: int, dot: int|
            #![trigger states[k], core_has_item(items, states[k] as int, rule_offsets[r] as int + r + dot, n_items, cols)]
            0 <= k < states.len() && 0 <= r < n_rules
                && 0 <= dot <= (rule_offsets[r + 1] as int) - (rule_offsets[r] as int)
                && core_has_item(items, states[k] as int, rule_offsets[r] as int + r + dot, n_items, cols)
            ==> dot <= k && syms.subrange(k - dot, k) =~= rule_syms.subrange(rule_offsets[r] as int, rule_offsets[r] as int + dot))
}

/// One step of the canonical LR(1) machine: either Shift(t) on `rem[0]`,
/// or Reduce(r) on lookahead `la` followed by Goto(under, rule_lhs[r]).
/// Note: NO unproved assumption that `rhs(r)` is on the stack — that is
/// PROVED from `stack_items_match_syms` and `lr1_item_cert_ok`!
pub(crate) open spec fn lr_machine_step(
    actions: Seq<Action>,
    gotos: Seq<Option<u32>>,
    rule_lhs: Seq<u32>,
    rule_offsets: Seq<usize>,
    cols: usize,
    eof_col: usize,
    nts: usize,
    states1: Seq<u32>,
    syms1: Seq<u32>,
    rem1: Seq<u32>,
    states2: Seq<u32>,
    syms2: Seq<u32>,
    rem2: Seq<u32>,
) -> bool {
    states1.len() >= 1 && {
        let s = states1[states1.len() - 1] as int;
        let la = if rem1.len() > 0 { rem1[0] as int } else { eof_col as int };
        0 <= la < cols && match actions[s * (cols as int) + la] {
            Action::Shift(t) =>
                rem1.len() > 0
                    && states2 == states1.push(t)
                    && syms2 == syms1.push(rem1[0])
                    && rem2 == rem1.subrange(1, rem1.len() as int),
            Action::Reduce(r) => {
                let ru = r as int;
                let rhs_len = (rule_offsets[ru + 1] as int) - (rule_offsets[ru] as int);
                1 <= ru < rule_lhs.len()
                    && rhs_len <= syms1.len()
                    && {
                        let new_len = states1.len() - rhs_len;
                        let under = states1[new_len - 1] as int;
                        let lhs = rule_lhs[ru] as int;
                        0 <= lhs < nts && match gotos[under * (nts as int) + lhs] {
                            Some(t) =>
                                states2 == states1.subrange(0, new_len).push(t)
                                    && syms2 == syms1.subrange(0, syms1.len() - rhs_len).push((cols as int + lhs) as u32)
                                    && rem2 == rem1,
                            None => false,
                        }
                    }
            }
            _ => false,
        }
    }
}

/// Multi-step trace of the canonical LR(1) machine from `(states1, syms1, rem1)`
/// to `(states2, syms2, rem2)` in `steps` steps.
pub(crate) open spec fn lr_machine_reaches(
    actions: Seq<Action>,
    gotos: Seq<Option<u32>>,
    rule_lhs: Seq<u32>,
    rule_offsets: Seq<usize>,
    cols: usize,
    eof_col: usize,
    nts: usize,
    steps: nat,
    states1: Seq<u32>,
    syms1: Seq<u32>,
    rem1: Seq<u32>,
    states2: Seq<u32>,
    syms2: Seq<u32>,
    rem2: Seq<u32>,
) -> bool
    decreases steps,
{
    if steps == 0 {
        states1 == states2 && syms1 == syms2 && rem1 == rem2
    } else {
        exists|ms: Seq<u32>, msy: Seq<u32>, mrem: Seq<u32>|
            lr_machine_step(actions, gotos, rule_lhs, rule_offsets, cols, eof_col, nts, states1, syms1, rem1, ms, msy, mrem)
                && lr_machine_reaches(actions, gotos, rule_lhs, rule_offsets, cols, eof_col, nts, (steps - 1) as nat, ms, msy, mrem, states2, syms2, rem2)
    }
}

proof fn lemma_lr_reduce_action_has_complete_item(
    items: Seq<bool>,
    actions: Seq<Action>,
    gotos: Seq<Option<u32>>,
    rule_lhs: Seq<u32>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    nullable: Seq<bool>,
    first: Seq<bool>,
    n_states: usize,
    n_items: usize,
    cols: usize,
    eof_col: usize,
    nts: usize,
    initial: u32,
    s: int,
    la: int,
    r: u32,
)
    requires
        lr1_item_cert_ok(items, actions, gotos, rule_lhs, rule_offsets, rule_syms, nullable, first, n_states, n_items, cols, eof_col, nts, initial),
        0 <= s < n_states,
        0 <= la < cols,
        actions[s * (cols as int) + la] == Action::Reduce(r),
    ensures
        0 <= (r as int) < rule_lhs.len(),
        core_has_item(items, s, rule_offsets[r as int + 1] as int + (r as int), n_items, cols),
{
    assert(items[item_slot(s, rule_offsets[r as int + 1] as int + (r as int), la, n_items, cols)]);
}

proof fn lemma_lr_accept_action_has_start_item(
    items: Seq<bool>,
    actions: Seq<Action>,
    gotos: Seq<Option<u32>>,
    rule_lhs: Seq<u32>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    nullable: Seq<bool>,
    first: Seq<bool>,
    n_states: usize,
    n_items: usize,
    cols: usize,
    eof_col: usize,
    nts: usize,
    initial: u32,
    s: int,
)
    requires
        lr1_item_cert_ok(items, actions, gotos, rule_lhs, rule_offsets, rule_syms, nullable, first, n_states, n_items, cols, eof_col, nts, initial),
        0 <= s < n_states,
        actions[s * (cols as int) + (eof_col as int)] == Action::Accept,
    ensures
        core_has_item(items, s, rule_offsets[1] as int, n_items, cols),
{
    assert(items[item_slot(s, rule_offsets[1] as int, eof_col as int, n_items, cols)]);
}

proof fn lemma_lr_machine_step_shift_preserves(
    items: Seq<bool>,
    actions: Seq<Action>,
    gotos: Seq<Option<u32>>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    n_states: usize,
    n_items: usize,
    cols: usize,
    nts: usize,
    n_rules: usize,
    initial: u32,
    states1: Seq<u32>,
    syms1: Seq<u32>,
    rem1: Seq<u32>,
    states2: Seq<u32>,
    syms2: Seq<u32>,
    rem2: Seq<u32>,
    t: u32,
)
    requires
        lr1_reverse_advance_ok(items, actions, gotos, rule_offsets, rule_syms, n_states, n_items, cols, nts, n_rules, initial),
        forall|ri: int| 0 <= ri < n_rules ==>
            0 <= #[trigger] rule_offsets[ri] <= rule_offsets[ri + 1] <= rule_syms.len(),
        stack_items_match_syms(items, rule_offsets, rule_syms, n_states, n_items, cols, n_rules, states1, syms1),
        rem1.len() > 0,
        (rem1[0] as int) < cols,
        actions[(states1[states1.len() - 1] as int) * (cols as int) + (rem1[0] as int)] == Action::Shift(t),
        (t as int) < n_states,
        states2 == states1.push(t),
        syms2 == syms1.push(rem1[0]),
        rem2 == rem1.subrange(1, rem1.len() as int),
    ensures
        stack_items_match_syms(items, rule_offsets, rule_syms, n_states, n_items, cols, n_rules, states2, syms2),
        syms2 + rem2 =~= syms1 + rem1,
{
    let s = states1[states1.len() - 1] as int;
    let la = rem1[0] as int;
    let k_new = states1.len();
    assert(syms2 + rem2 =~= syms1 + rem1);
    assert forall|k: int, r: int, dot: int|
        #![trigger states2[k], core_has_item(items, states2[k] as int, rule_offsets[r] as int + r + dot, n_items, cols)]
        0 <= k < states2.len() && 0 <= r < n_rules
            && 0 <= dot <= (rule_offsets[r + 1] as int) - (rule_offsets[r] as int)
            && core_has_item(items, states2[k] as int, rule_offsets[r] as int + r + dot, n_items, cols)
    implies dot <= k && syms2.subrange(k - dot, k) =~= rule_syms.subrange(rule_offsets[r] as int, rule_offsets[r] as int + dot)
    by {
        if k == k_new {
            if dot > 0 {
                assert(states2[k] == t);
                assert(actions[s * (cols as int) + la] == Action::Shift(t));
                assert((rule_syms[rule_offsets[r] as int + dot - 1] as int) == la);
                assert(core_has_item(items, s, rule_offsets[r] as int + r + dot - 1, n_items, cols));
                assert(states1[k - 1] as int == s);
                assert(core_has_item(items, states1[k - 1] as int, rule_offsets[r] as int + r + (dot - 1), n_items, cols));
                assert(dot - 1 <= k - 1 && syms1.subrange((k - 1) - (dot - 1), k - 1) =~= rule_syms.subrange(rule_offsets[r] as int, rule_offsets[r] as int + dot - 1));
                assert(syms2.subrange(k - dot, k) =~= syms1.subrange(k - dot, k - 1).push(rem1[0]));
            }
        } else {
            assert(k < k_new && states2[k] == states1[k]);
            if dot > 0 {
                assert(dot <= k && syms1.subrange(k - dot, k) =~= rule_syms.subrange(rule_offsets[r] as int, rule_offsets[r] as int + dot));
                assert(syms2.subrange(k - dot, k) =~= syms1.subrange(k - dot, k));
            }
        }
    };
}

#[verifier::rlimit(200)]
proof fn lemma_lr_machine_step_reduce_preserves(
    items: Seq<bool>,
    actions: Seq<Action>,
    gotos: Seq<Option<u32>>,
    rule_lhs: Seq<u32>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    n_states: usize,
    n_items: usize,
    cols: usize,
    nts: usize,
    initial: u32,
    states1: Seq<u32>,
    syms1: Seq<u32>,
    rem1: Seq<u32>,
    states2: Seq<u32>,
    syms2: Seq<u32>,
    rem2: Seq<u32>,
    input: Seq<u32>,
    dsteps: nat,
    ru: int,
    t: u32,
)
    requires
        rule_lhs.len() <= usize::MAX,
        rule_offsets.len() == rule_lhs.len() + 1,
        lr1_reverse_advance_ok(items, actions, gotos, rule_offsets, rule_syms, n_states, n_items, cols, nts, rule_lhs.len() as usize, initial),
        forall|ri: int| 0 <= ri < rule_lhs.len() ==>
            0 <= #[trigger] rule_offsets[ri] <= rule_offsets[ri + 1] <= rule_syms.len(),
        stack_items_match_syms(items, rule_offsets, rule_syms, n_states, n_items, cols, rule_lhs.len() as usize, states1, syms1),
        derives_rightmost(rule_lhs, rule_offsets, rule_syms, cols, dsteps, syms1 + rem1, input),
        1 <= ru < rule_lhs.len(),
        (rule_lhs[ru] as int) < nts,
        (rule_offsets[ru + 1] as int) - (rule_offsets[ru] as int) <= syms1.len(),
        core_has_item(items, states1[states1.len() - 1] as int, rule_offsets[ru + 1] as int + ru, n_items, cols),
        ({
            let rhs_len = (rule_offsets[ru + 1] as int) - (rule_offsets[ru] as int);
            let new_len = states1.len() - rhs_len;
            let under = states1[new_len - 1] as int;
            gotos[under * (nts as int) + (rule_lhs[ru] as int)] == Some(t)
                && (t as int) < n_states
                && states2 == states1.subrange(0, new_len).push(t)
                && syms2 == syms1.subrange(0, new_len - 1).push(((cols as int) + (rule_lhs[ru] as int)) as u32)
                && rem2 == rem1
        }),
    ensures
        stack_items_match_syms(items, rule_offsets, rule_syms, n_states, n_items, cols, rule_lhs.len() as usize, states2, syms2),
        derives_rightmost(rule_lhs, rule_offsets, rule_syms, cols, dsteps + 1, syms2 + rem2, input),
{
    let n_rules = rule_lhs.len() as usize;
    let k_top = states1.len() - 1;
    let rhs_len = (rule_offsets[ru + 1] as int) - (rule_offsets[ru] as int);
    assert(core_has_item(items, states1[k_top] as int, rule_offsets[ru] as int + ru + rhs_len, n_items, cols));
    assert(syms1.subrange(k_top - rhs_len, k_top) =~= rule_syms.subrange(rule_offsets[ru] as int, rule_offsets[ru] as int + rhs_len));
    assert(syms1.subrange(syms1.len() - rhs_len, syms1.len() as int) =~= rule_syms.subrange(rule_offsets[ru] as int, rule_offsets[ru + 1] as int));
    lemma_lr_reduce_extends_derivation(rule_lhs, rule_offsets, rule_syms, cols, ru, syms1, rem1, input, dsteps);
    let new_len = states1.len() - rhs_len;
    assert(syms2 + rem2 =~= syms1.subrange(0, syms1.len() - rhs_len) + seq![((cols as int) + (rule_lhs[ru] as int)) as u32] + rem1);
    let under = states1[new_len - 1] as int;
    let lhs = rule_lhs[ru] as int;
    assert forall|k: int, r2: int, dot: int|
        #![trigger states2[k], core_has_item(items, states2[k] as int, rule_offsets[r2] as int + r2 + dot, n_items, cols)]
        0 <= k < states2.len() && 0 <= r2 < n_rules
            && 0 <= dot <= (rule_offsets[r2 + 1] as int) - (rule_offsets[r2] as int)
            && core_has_item(items, states2[k] as int, rule_offsets[r2] as int + r2 + dot, n_items, cols)
    implies dot <= k && syms2.subrange(k - dot, k) =~= rule_syms.subrange(rule_offsets[r2] as int, rule_offsets[r2] as int + dot)
    by {
        if k < new_len {
            assert(states2[k] == states1[k]);
            assert(syms2.subrange(k - dot, k) =~= syms1.subrange(k - dot, k));
        } else {
            assert(k == new_len && states2[k] == t);
            if dot > 0 {
                assert(gotos[under * (nts as int) + lhs] == Some(t));
                assert((rule_syms[rule_offsets[r2] as int + dot - 1] as int) == (cols as int) + lhs);
                assert(core_has_item(items, under, rule_offsets[r2] as int + r2 + dot - 1, n_items, cols));
                assert(states1[new_len - 1] as int == under);
                assert(core_has_item(items, states1[new_len - 1] as int, rule_offsets[r2] as int + r2 + (dot - 1), n_items, cols));
                assert(dot - 1 <= new_len - 1 && syms1.subrange((new_len - 1) - (dot - 1), new_len - 1) =~= rule_syms.subrange(rule_offsets[r2] as int, rule_offsets[r2] as int + dot - 1));
                assert(syms2.subrange(k - dot, k) =~= syms1.subrange(k - dot, k - 1).push((cols as int + lhs) as u32));
            }
        }
    };
}

/// End-to-end single-step preservation: any `lr_machine_step` on a certified
/// canonical LR(1) table preserves `stack_items_match_syms` AND builds a valid
/// rightmost CFG derivation `derives_rightmost`.
pub(crate) proof fn lemma_lr_machine_step_preserves(
    items: Seq<bool>,
    actions: Seq<Action>,
    gotos: Seq<Option<u32>>,
    rule_lhs: Seq<u32>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    nullable: Seq<bool>,
    first: Seq<bool>,
    n_states: usize,
    n_items: usize,
    cols: usize,
    eof_col: usize,
    nts: usize,
    initial: u32,
    states1: Seq<u32>,
    syms1: Seq<u32>,
    rem1: Seq<u32>,
    states2: Seq<u32>,
    syms2: Seq<u32>,
    rem2: Seq<u32>,
    input: Seq<u32>,
    dsteps: nat,
)
    requires
        lr1_item_cert_ok(items, actions, gotos, rule_lhs, rule_offsets, rule_syms, nullable, first, n_states, n_items, cols, eof_col, nts, initial),
        lr1_reverse_advance_ok(items, actions, gotos, rule_offsets, rule_syms, n_states, n_items, cols, nts, rule_lhs.len() as usize, initial),
        forall|ri: int| 0 <= ri < rule_lhs.len() ==>
            0 <= #[trigger] rule_offsets[ri] <= rule_offsets[ri + 1] <= rule_syms.len(),
        stack_items_match_syms(items, rule_offsets, rule_syms, n_states, n_items, cols, rule_lhs.len() as usize, states1, syms1),
        derives_rightmost(rule_lhs, rule_offsets, rule_syms, cols, dsteps, syms1 + rem1, input),
        lr_machine_step(actions, gotos, rule_lhs, rule_offsets, cols, eof_col, nts, states1, syms1, rem1, states2, syms2, rem2),
    ensures
        stack_items_match_syms(items, rule_offsets, rule_syms, n_states, n_items, cols, rule_lhs.len() as usize, states2, syms2),
        exists|dsteps2: nat| derives_rightmost(rule_lhs, rule_offsets, rule_syms, cols, dsteps2, syms2 + rem2, input),
{
    let n_rules = rule_lhs.len() as usize;
    let s = states1[states1.len() - 1] as int;
    let la = if rem1.len() > 0 { rem1[0] as int } else { eof_col as int };
    match actions[s * (cols as int) + la] {
        Action::Shift(t) => {
            lemma_lr_machine_step_shift_preserves(
                items, actions, gotos, rule_offsets, rule_syms,
                n_states, n_items, cols, nts, n_rules, initial,
                states1, syms1, rem1, states2, syms2, rem2, t,
            );
            assert(derives_rightmost(rule_lhs, rule_offsets, rule_syms, cols, dsteps, syms2 + rem2, input));
        }
        Action::Reduce(r) => {
            lemma_lr_reduce_action_has_complete_item(
                items, actions, gotos, rule_lhs, rule_offsets, rule_syms, nullable, first,
                n_states, n_items, cols, eof_col, nts, initial, s, la, r,
            );
            let ru = r as int;
            let rhs_len = (rule_offsets[ru + 1] as int) - (rule_offsets[ru] as int);
            let new_len = states1.len() - rhs_len;
            let under = states1[new_len - 1] as int;
            let lhs = rule_lhs[ru] as int;
            let t = match gotos[under * (nts as int) + lhs] { Some(t) => t, None => 0u32 };
            lemma_lr_machine_step_reduce_preserves(
                items, actions, gotos, rule_lhs, rule_offsets, rule_syms,
                n_states, n_items, cols, nts, initial,
                states1, syms1, rem1, states2, syms2, rem2, input, dsteps, ru, t,
            );
        }
        _ => {}
    }
}

/// Multi-step trace induction: any `steps`-step trace of the certified canonical
/// LR(1) machine from `(states1, syms1, rem1)` preserves `stack_items_match_syms`
/// and `derives_rightmost`.
pub(crate) proof fn lemma_lr_machine_reaches_preserves(
    items: Seq<bool>,
    actions: Seq<Action>,
    gotos: Seq<Option<u32>>,
    rule_lhs: Seq<u32>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    nullable: Seq<bool>,
    first: Seq<bool>,
    n_states: usize,
    n_items: usize,
    cols: usize,
    eof_col: usize,
    nts: usize,
    initial: u32,
    steps: nat,
    states1: Seq<u32>,
    syms1: Seq<u32>,
    rem1: Seq<u32>,
    states2: Seq<u32>,
    syms2: Seq<u32>,
    rem2: Seq<u32>,
    input: Seq<u32>,
    dsteps: nat,
)
    requires
        lr1_item_cert_ok(items, actions, gotos, rule_lhs, rule_offsets, rule_syms, nullable, first, n_states, n_items, cols, eof_col, nts, initial),
        lr1_reverse_advance_ok(items, actions, gotos, rule_offsets, rule_syms, n_states, n_items, cols, nts, rule_lhs.len() as usize, initial),
        forall|ri: int| 0 <= ri < rule_lhs.len() ==>
            0 <= #[trigger] rule_offsets[ri] <= rule_offsets[ri + 1] <= rule_syms.len(),
        stack_items_match_syms(items, rule_offsets, rule_syms, n_states, n_items, cols, rule_lhs.len() as usize, states1, syms1),
        derives_rightmost(rule_lhs, rule_offsets, rule_syms, cols, dsteps, syms1 + rem1, input),
        lr_machine_reaches(actions, gotos, rule_lhs, rule_offsets, cols, eof_col, nts, steps, states1, syms1, rem1, states2, syms2, rem2),
    ensures
        stack_items_match_syms(items, rule_offsets, rule_syms, n_states, n_items, cols, rule_lhs.len() as usize, states2, syms2),
        exists|dsteps2: nat| derives_rightmost(rule_lhs, rule_offsets, rule_syms, cols, dsteps2, syms2 + rem2, input),
    decreases steps,
{
    if steps > 0 {
        let (ms, msy, mrem) = choose|ms: Seq<u32>, msy: Seq<u32>, mrem: Seq<u32>|
            lr_machine_step(actions, gotos, rule_lhs, rule_offsets, cols, eof_col, nts, states1, syms1, rem1, ms, msy, mrem)
                && lr_machine_reaches(actions, gotos, rule_lhs, rule_offsets, cols, eof_col, nts, (steps - 1) as nat, ms, msy, mrem, states2, syms2, rem2);
        lemma_lr_machine_step_preserves(
            items, actions, gotos, rule_lhs, rule_offsets, rule_syms, nullable, first,
            n_states, n_items, cols, eof_col, nts, initial,
            states1, syms1, rem1, ms, msy, mrem, input, dsteps,
        );
        let dmid = choose|dmid: nat| derives_rightmost(rule_lhs, rule_offsets, rule_syms, cols, dmid, msy + mrem, input);
        lemma_lr_machine_reaches_preserves(
            items, actions, gotos, rule_lhs, rule_offsets, rule_syms, nullable, first,
            n_states, n_items, cols, eof_col, nts, initial,
            (steps - 1) as nat, ms, msy, mrem, states2, syms2, rem2, input, dmid,
        );
    }
}

/// The end-form reached by an accepting LR trace derives `input` from the
/// grammar's start nonterminal.
pub(crate) open spec fn derives_input_from_start(
    rule_lhs: Seq<u32>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    cols: usize,
    start_nt: u32,
    input: Seq<u32>,
) -> bool {
    exists|dsteps: nat| #![trigger derives_rightmost(rule_lhs, rule_offsets, rule_syms, cols, dsteps, seq![((cols as int) + (start_nt as int)) as u32], input)]
        derives_rightmost(
            rule_lhs, rule_offsets, rule_syms, cols, dsteps,
            seq![((cols as int) + (start_nt as int)) as u32],
            input,
        )
}

/// End-to-end accepting-trace soundness theorem for certified canonical LR(1) tables:
proof fn lemma_lr_accept_syms_end_is_start_nt(
    items: Seq<bool>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    n_states: usize,
    n_items: usize,
    cols: usize,
    n_rules: usize,
    start_nt: u32,
    states_end: Seq<u32>,
    syms_end: Seq<u32>,
)
    requires
        n_rules >= 1,
        rule_offsets.len() == n_rules + 1,
        0 <= rule_offsets[0] <= rule_offsets[1] <= rule_syms.len(),
        rule_offsets[1] - rule_offsets[0] == 1,
        rule_syms[rule_offsets[0] as int] as int == (cols as int) + (start_nt as int),
        stack_items_match_syms(items, rule_offsets, rule_syms, n_states, n_items, cols, n_rules, states_end, syms_end),
        syms_end.len() == 1,
        core_has_item(items, states_end[1] as int, rule_offsets[1] as int, n_items, cols),
    ensures
        syms_end =~= seq![((cols as int) + (start_nt as int)) as u32],
{
    assert(core_has_item(items, states_end[1] as int, rule_offsets[0] as int + 0 + 1, n_items, cols));
    assert(syms_end.subrange(0, 1) =~= rule_syms.subrange(rule_offsets[0] as int, rule_offsets[0] as int + 1));
    assert(syms_end.subrange(0, 1)[0] == syms_end[0]);
    assert(rule_syms.subrange(rule_offsets[0] as int, rule_offsets[0] as int + 1)[0] == rule_syms[rule_offsets[0] as int]);
    assert(syms_end[0] == rule_syms[rule_offsets[0] as int]);
    assert(syms_end[0] as int == (cols as int) + (start_nt as int));
    assert(syms_end =~= seq![((cols as int) + (start_nt as int)) as u32]);
}

/// Any trace starting from the initial configuration `(seq![initial], [], input)`
/// and reaching a configuration `(states_end, syms_end, [])` with `syms_end.len() == 1`
/// where `Action::Accept` fires on `eof_col` proves that `seq![Nt(start_nt)]`
/// derives `input` in the source CFG via `derives_rightmost`!
pub(crate) proof fn lemma_lr_accepting_trace_sound(
    items: Seq<bool>,
    actions: Seq<Action>,
    gotos: Seq<Option<u32>>,
    rule_lhs: Seq<u32>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    nullable: Seq<bool>,
    first: Seq<bool>,
    n_states: usize,
    n_items: usize,
    cols: usize,
    eof_col: usize,
    nts: usize,
    initial: u32,
    start_nt: u32,
    steps: nat,
    input: Seq<u32>,
    states_end: Seq<u32>,
    syms_end: Seq<u32>,
)
    requires
        lr1_item_cert_ok(items, actions, gotos, rule_lhs, rule_offsets, rule_syms, nullable, first, n_states, n_items, cols, eof_col, nts, initial),
        lr1_reverse_advance_ok(items, actions, gotos, rule_offsets, rule_syms, n_states, n_items, cols, nts, rule_lhs.len() as usize, initial),
        forall|ri: int| 0 <= ri < rule_lhs.len() ==>
            0 <= #[trigger] rule_offsets[ri] <= rule_offsets[ri + 1] <= rule_syms.len(),
        // Augmented start rule 0 is S' -> start_nt
        rule_offsets[1] - rule_offsets[0] == 1,
        rule_syms[rule_offsets[0] as int] as int == (cols as int) + (start_nt as int),
        // Trace from initial configuration to accepting configuration
        lr_machine_reaches(
            actions, gotos, rule_lhs, rule_offsets, cols, eof_col, nts, steps,
            seq![initial], Seq::<u32>::empty(), input,
            states_end, syms_end, Seq::<u32>::empty(),
        ),
        syms_end.len() == 1,
        states_end.len() > 0,
        actions[(states_end[states_end.len() - 1] as int) * (cols as int) + (eof_col as int)] == Action::Accept,
    ensures
        derives_input_from_start(rule_lhs, rule_offsets, rule_syms, cols, start_nt, input),
{
    assert(Seq::<u32>::empty() + input =~= input);
    assert(derives_rightmost(rule_lhs, rule_offsets, rule_syms, cols, 0nat, Seq::<u32>::empty() + input, input));
    assert(stack_items_match_syms(items, rule_offsets, rule_syms, n_states, n_items, cols, rule_lhs.len() as usize, seq![initial], Seq::<u32>::empty())) by {
        assert forall|k: int, r: int, dot: int|
            #![trigger seq![initial][k], core_has_item(items, seq![initial][k] as int, rule_offsets[r] as int + r + dot, n_items, cols)]
            0 <= k < seq![initial].len() && 0 <= r < rule_lhs.len()
                && 0 <= dot <= (rule_offsets[r + 1] as int) - (rule_offsets[r] as int)
                && core_has_item(items, seq![initial][k] as int, rule_offsets[r] as int + r + dot, n_items, cols)
        implies dot <= k && Seq::<u32>::empty().subrange(k - dot, k) =~= rule_syms.subrange(rule_offsets[r] as int, rule_offsets[r] as int + dot) by {
            if dot > 0 {
                assert(!core_has_item(items, initial as int, rule_offsets[r] as int + r + dot, n_items, cols));
            }
        };
    }
    lemma_lr_machine_reaches_preserves(
        items, actions, gotos, rule_lhs, rule_offsets, rule_syms, nullable, first,
        n_states, n_items, cols, eof_col, nts, initial,
        steps, seq![initial], Seq::<u32>::empty(), input,
        states_end, syms_end, Seq::<u32>::empty(), input, 0nat,
    );
    assert(states_end.len() == syms_end.len() + 1);
    let s_end = states_end[1] as int;
    lemma_lr_accept_action_has_start_item(
        items, actions, gotos, rule_lhs, rule_offsets, rule_syms, nullable, first,
        n_states, n_items, cols, eof_col, nts, initial, s_end,
    );
    lemma_lr_accept_syms_end_is_start_nt(
        items, rule_offsets, rule_syms, n_states, n_items, cols, rule_lhs.len() as usize,
        start_nt, states_end, syms_end,
    );
    assert(syms_end + Seq::<u32>::empty() =~= syms_end);
}

/// Ghost lift of the merged LR(0) core bitmatrix `merged_core` (`merged_states * n_items`)
/// to a `cols`-column item bitmatrix so `core_has_item` and `stack_items_match_syms`
/// apply directly to merged states.
spec fn lift_merged_core(
    merged_core: Seq<bool>,
    merged_states: usize,
    n_items: usize,
    cols: usize,
) -> Seq<bool> {
    Seq::new((merged_states * n_items * cols) as nat, |idx: int| merged_core[idx / (cols as int)])
}

proof fn lemma_lift_merged_core_has_item(
    merged_core: Seq<bool>,
    merged_states: usize,
    n_items: usize,
    cols: usize,
    ms: int,
    item_id: int,
)
    requires
        merged_states >= 1,
        n_items >= 1,
        cols >= 1,
        merged_core.len() == merged_states * n_items,
        0 <= ms < merged_states,
        0 <= item_id < n_items,
    ensures
        core_has_item(lift_merged_core(merged_core, merged_states, n_items, cols), ms, item_id, n_items, cols)
            == merged_core[ms * (n_items as int) + item_id],
{
    let lifted = lift_merged_core(merged_core, merged_states, n_items, cols);
    if merged_core[ms * (n_items as int) + item_id] {
        let slot0 = item_slot(ms, item_id, 0, n_items, cols);
        assert(0 <= slot0 < lifted.len()) by (nonlinear_arith)
            requires
                slot0 == (ms * (n_items as int) + item_id) * (cols as int),
                0 <= ms < merged_states,
                0 <= item_id < n_items,
                cols >= 1,
                lifted.len() == (merged_states as int) * (n_items as int) * (cols as int);
        assert(slot0 / (cols as int) == ms * (n_items as int) + item_id) by (nonlinear_arith)
            requires
                slot0 == (ms * (n_items as int) + item_id) * (cols as int),
                cols >= 1;
        assert(lifted[slot0]);
    } else {
        assert forall|la: int| 0 <= la < cols implies !lifted[item_slot(ms, item_id, la, n_items, cols)] by {
            let slot = item_slot(ms, item_id, la, n_items, cols);
            assert(0 <= slot < lifted.len()) by (nonlinear_arith)
                requires
                    slot == (ms * (n_items as int) + item_id) * (cols as int) + la,
                    0 <= ms < merged_states,
                    0 <= item_id < n_items,
                    0 <= la < cols,
                    lifted.len() == (merged_states as int) * (n_items as int) * (cols as int);
            assert(slot / (cols as int) == ms * (n_items as int) + item_id) by (nonlinear_arith)
                requires
                    slot == (ms * (n_items as int) + item_id) * (cols as int) + la,
                    0 <= la < cols;
        };
    }
}

proof fn lemma_lr_merged_reverse_advance_ok(
    canon_items: Seq<bool>,
    canon_actions: Seq<Action>,
    canon_gotos: Seq<Option<u32>>,
    merged_core: Seq<bool>,
    merged_actions: Seq<Action>,
    merged_gotos: Seq<Option<u32>>,
    merge_map: Seq<u32>,
    canon_core_id: Seq<u32>,
    merged_core_id: Seq<u32>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    canon_states: usize,
    merged_states: usize,
    n_items: usize,
    cols: usize,
    nts: usize,
    n_rules: usize,
    canon_initial: u32,
    merged_initial: u32,
)
    requires
        lr1_reverse_advance_ok(canon_items, canon_actions, canon_gotos, rule_offsets, rule_syms, canon_states, n_items, cols, nts, n_rules, canon_initial),
        lr_merge_simulates(canon_actions, canon_gotos, merged_actions, merged_gotos, merge_map, cols, nts, canon_initial, merged_initial, merged_states),
        lr_merge_exact_ok(canon_actions, canon_gotos, merged_actions, merged_gotos, merge_map, canon_core_id, merged_core_id, cols, nts, merged_states),
        lr_merge_core_ok(canon_items, merged_core, merge_map, rule_offsets, canon_states, merged_states, n_items, cols, n_rules),
        forall|ri: int| 0 <= ri < n_rules ==>
            0 <= #[trigger] rule_offsets[ri] <= rule_offsets[ri + 1] <= rule_syms.len(),
    ensures
        lr1_reverse_advance_ok(
            lift_merged_core(merged_core, merged_states, n_items, cols),
            merged_actions, merged_gotos, rule_offsets, rule_syms,
            merged_states, n_items, cols, nts, n_rules, merged_initial,
        ),
{
    let lifted = lift_merged_core(merged_core, merged_states, n_items, cols);
    // 1. Initial merged state has no dot > 0 items.
    assert forall|r: int, dot: int|
        0 <= r < n_rules && 1 <= dot <= (rule_offsets[r + 1] as int) - (rule_offsets[r] as int)
    implies !#[trigger] core_has_item(lifted, merged_initial as int, rule_offsets[r] as int + r + dot, n_items, cols) by {
        let item_id = rule_offsets[r] as int + r + dot;
        assert(0 <= item_id < n_items);
        lemma_lift_merged_core_has_item(merged_core, merged_states, n_items, cols, merged_initial as int, item_id);
        assert(merge_map[canon_initial as int] == merged_initial);
        assert(merged_core[(merged_initial as int) * (n_items as int) + item_id]
            == core_has_item(canon_items, canon_initial as int, item_id, n_items, cols));
        assert(!core_has_item(canon_items, canon_initial as int, item_id, n_items, cols));
    };
    // 2. Merged Shift reverse-advance.
    assert forall|u: int, c: int, t: u32, r: int, dot: int|
        #![trigger merged_actions[u * (cols as int) + c], core_has_item(lifted, t as int, rule_offsets[r] as int + r + dot, n_items, cols)]
        0 <= u < merged_states && 0 <= c < cols && 0 <= r < n_rules
            && 1 <= dot <= (rule_offsets[r + 1] as int) - (rule_offsets[r] as int)
            && merged_actions[u * (cols as int) + c] == Action::Shift(t)
            && core_has_item(lifted, t as int, rule_offsets[r] as int + r + dot, n_items, cols)
    implies (t as int) < merged_states
        && (rule_syms[rule_offsets[r] as int + dot - 1] as int) == c
        && core_has_item(lifted, u, rule_offsets[r] as int + r + dot - 1, n_items, cols) by {
        let cs = choose|cs: int| 0 <= cs < canon_states && merge_map[cs] as int == u
            && match canon_actions[cs * (cols as int) + c] {
                Action::Shift(ct) => (ct as int) < canon_states && merge_map[ct as int] == t,
                _ => false,
            };
        let ct = match canon_actions[cs * (cols as int) + c] { Action::Shift(ct) => ct, _ => 0u32 };
        assert((ct as int) < canon_states && merge_map[ct as int] == t);
        assert((t as int) < merged_states);
        let item_id = rule_offsets[r] as int + r + dot;
        assert(0 <= item_id < n_items);
        lemma_lift_merged_core_has_item(merged_core, merged_states, n_items, cols, t as int, item_id);
        assert(merged_core[(t as int) * (n_items as int) + item_id]
            == core_has_item(canon_items, ct as int, item_id, n_items, cols));
        assert(core_has_item(canon_items, ct as int, item_id, n_items, cols));
        assert(canon_actions[cs * (cols as int) + c] == Action::Shift(ct));
        assert((rule_syms[rule_offsets[r] as int + dot - 1] as int) == c);
        assert(core_has_item(canon_items, cs, item_id - 1, n_items, cols));
        assert(merged_core[u * (n_items as int) + (item_id - 1)]
            == core_has_item(canon_items, cs, item_id - 1, n_items, cols));
        lemma_lift_merged_core_has_item(merged_core, merged_states, n_items, cols, u, item_id - 1);
    };
    // 3. Merged Goto reverse-advance.
    assert forall|u: int, nt: int, t: u32, r: int, dot: int|
        #![trigger merged_gotos[u * (nts as int) + nt], core_has_item(lifted, t as int, rule_offsets[r] as int + r + dot, n_items, cols)]
        0 <= u < merged_states && 0 <= nt < nts && 0 <= r < n_rules
            && 1 <= dot <= (rule_offsets[r + 1] as int) - (rule_offsets[r] as int)
            && merged_gotos[u * (nts as int) + nt] == Some(t)
            && core_has_item(lifted, t as int, rule_offsets[r] as int + r + dot, n_items, cols)
    implies (t as int) < merged_states
        && (rule_syms[rule_offsets[r] as int + dot - 1] as int) == (cols as int) + nt
        && core_has_item(lifted, u, rule_offsets[r] as int + r + dot - 1, n_items, cols) by {
        let cs = choose|cs: int| 0 <= cs < canon_states && merge_map[cs] as int == u
            && match canon_gotos[cs * (nts as int) + nt] {
                Some(ct) => (ct as int) < canon_states && merge_map[ct as int] == t,
                None => false,
            };
        let ct = match canon_gotos[cs * (nts as int) + nt] { Some(ct) => ct, None => 0u32 };
        assert((ct as int) < canon_states && merge_map[ct as int] == t);
        assert((t as int) < merged_states);
        let item_id = rule_offsets[r] as int + r + dot;
        assert(0 <= item_id < n_items);
        lemma_lift_merged_core_has_item(merged_core, merged_states, n_items, cols, t as int, item_id);
        assert(merged_core[(t as int) * (n_items as int) + item_id]
            == core_has_item(canon_items, ct as int, item_id, n_items, cols));
        assert(core_has_item(canon_items, ct as int, item_id, n_items, cols));
        assert(canon_gotos[cs * (nts as int) + nt] == Some(ct));
        assert((rule_syms[rule_offsets[r] as int + dot - 1] as int) == (cols as int) + nt);
        assert(core_has_item(canon_items, cs, item_id - 1, n_items, cols));
        assert(merged_core[u * (n_items as int) + (item_id - 1)]
            == core_has_item(canon_items, cs, item_id - 1, n_items, cols));
        lemma_lift_merged_core_has_item(merged_core, merged_states, n_items, cols, u, item_id - 1);
    };
}

proof fn lemma_lr_merged_reduce_has_complete_item(
    canon_items: Seq<bool>,
    canon_actions: Seq<Action>,
    canon_gotos: Seq<Option<u32>>,
    merged_core: Seq<bool>,
    merged_actions: Seq<Action>,
    merged_gotos: Seq<Option<u32>>,
    merge_map: Seq<u32>,
    canon_core_id: Seq<u32>,
    merged_core_id: Seq<u32>,
    rule_lhs: Seq<u32>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    nullable: Seq<bool>,
    first: Seq<bool>,
    canon_states: usize,
    merged_states: usize,
    n_items: usize,
    cols: usize,
    eof_col: usize,
    nts: usize,
    canon_initial: u32,
    ms: int,
    la: int,
    r: u32,
)
    requires
        lr1_item_cert_ok(canon_items, canon_actions, canon_gotos, rule_lhs, rule_offsets, rule_syms, nullable, first, canon_states, n_items, cols, eof_col, nts, canon_initial),
        lr_merge_exact_ok(canon_actions, canon_gotos, merged_actions, merged_gotos, merge_map, canon_core_id, merged_core_id, cols, nts, merged_states),
        lr_merge_core_ok(canon_items, merged_core, merge_map, rule_offsets, canon_states, merged_states, n_items, cols, rule_lhs.len() as usize),
        forall|ri: int| 0 <= ri < rule_lhs.len() ==>
            0 <= #[trigger] rule_offsets[ri] <= rule_offsets[ri + 1] <= rule_syms.len(),
        0 <= ms < merged_states,
        0 <= la < cols,
        merged_actions[ms * (cols as int) + la] == Action::Reduce(r),
    ensures
        0 <= (r as int) < rule_lhs.len(),
        core_has_item(
            lift_merged_core(merged_core, merged_states, n_items, cols),
            ms, rule_offsets[r as int + 1] as int + (r as int), n_items, cols,
        ),
{
    let cs = choose|cs: int| 0 <= cs < canon_states && merge_map[cs] as int == ms
        && canon_actions[cs * (cols as int) + la] == Action::Reduce(r);
    lemma_lr_reduce_action_has_complete_item(
        canon_items, canon_actions, canon_gotos, rule_lhs, rule_offsets, rule_syms,
        nullable, first, canon_states, n_items, cols, eof_col, nts, canon_initial, cs, la, r,
    );
    let item_id = rule_offsets[r as int + 1] as int + (r as int);
    assert(rule_offsets[r as int] <= rule_offsets[r as int + 1] <= rule_syms.len());
    assert(0 <= item_id < n_items);
    assert(merged_core[ms * (n_items as int) + item_id] == core_has_item(canon_items, cs, item_id, n_items, cols));
    lemma_lift_merged_core_has_item(merged_core, merged_states, n_items, cols, ms, item_id);
}

proof fn lemma_lr_merged_accept_has_start_item(
    canon_items: Seq<bool>,
    canon_actions: Seq<Action>,
    canon_gotos: Seq<Option<u32>>,
    merged_core: Seq<bool>,
    merged_actions: Seq<Action>,
    merged_gotos: Seq<Option<u32>>,
    merge_map: Seq<u32>,
    canon_core_id: Seq<u32>,
    merged_core_id: Seq<u32>,
    rule_lhs: Seq<u32>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    nullable: Seq<bool>,
    first: Seq<bool>,
    canon_states: usize,
    merged_states: usize,
    n_items: usize,
    cols: usize,
    eof_col: usize,
    nts: usize,
    canon_initial: u32,
    ms: int,
)
    requires
        lr1_item_cert_ok(canon_items, canon_actions, canon_gotos, rule_lhs, rule_offsets, rule_syms, nullable, first, canon_states, n_items, cols, eof_col, nts, canon_initial),
        lr_merge_exact_ok(canon_actions, canon_gotos, merged_actions, merged_gotos, merge_map, canon_core_id, merged_core_id, cols, nts, merged_states),
        lr_merge_core_ok(canon_items, merged_core, merge_map, rule_offsets, canon_states, merged_states, n_items, cols, rule_lhs.len() as usize),
        forall|ri: int| 0 <= ri < rule_lhs.len() ==>
            0 <= #[trigger] rule_offsets[ri] <= rule_offsets[ri + 1] <= rule_syms.len(),
        0 <= ms < merged_states,
        merged_actions[ms * (cols as int) + (eof_col as int)] == Action::Accept,
    ensures
        core_has_item(
            lift_merged_core(merged_core, merged_states, n_items, cols),
            ms, rule_offsets[1] as int, n_items, cols,
        ),
{
    let cs = choose|cs: int| 0 <= cs < canon_states && merge_map[cs] as int == ms
        && canon_actions[cs * (cols as int) + (eof_col as int)] == Action::Accept;
    lemma_lr_accept_action_has_start_item(
        canon_items, canon_actions, canon_gotos, rule_lhs, rule_offsets, rule_syms,
        nullable, first, canon_states, n_items, cols, eof_col, nts, canon_initial, cs,
    );
    let item_id = rule_offsets[1] as int;
    assert(0 <= item_id < n_items);
    assert(merged_core[ms * (n_items as int) + item_id] == core_has_item(canon_items, cs, item_id, n_items, cols));
    lemma_lift_merged_core_has_item(merged_core, merged_states, n_items, cols, ms, item_id);
}

proof fn lemma_lr_merged_machine_step_preserves(
    canon_items: Seq<bool>,
    canon_actions: Seq<Action>,
    canon_gotos: Seq<Option<u32>>,
    merged_core: Seq<bool>,
    merged_actions: Seq<Action>,
    merged_gotos: Seq<Option<u32>>,
    merge_map: Seq<u32>,
    canon_core_id: Seq<u32>,
    merged_core_id: Seq<u32>,
    rule_lhs: Seq<u32>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    nullable: Seq<bool>,
    first: Seq<bool>,
    canon_states: usize,
    merged_states: usize,
    n_items: usize,
    cols: usize,
    eof_col: usize,
    nts: usize,
    canon_initial: u32,
    merged_initial: u32,
    states1: Seq<u32>,
    syms1: Seq<u32>,
    rem1: Seq<u32>,
    states2: Seq<u32>,
    syms2: Seq<u32>,
    rem2: Seq<u32>,
    input: Seq<u32>,
    dsteps: nat,
)
    requires
        lr1_item_cert_ok(canon_items, canon_actions, canon_gotos, rule_lhs, rule_offsets, rule_syms, nullable, first, canon_states, n_items, cols, eof_col, nts, canon_initial),
        lr1_reverse_advance_ok(
            lift_merged_core(merged_core, merged_states, n_items, cols),
            merged_actions, merged_gotos, rule_offsets, rule_syms,
            merged_states, n_items, cols, nts, rule_lhs.len() as usize, merged_initial,
        ),
        lr_merge_exact_ok(canon_actions, canon_gotos, merged_actions, merged_gotos, merge_map, canon_core_id, merged_core_id, cols, nts, merged_states),
        lr_merge_core_ok(canon_items, merged_core, merge_map, rule_offsets, canon_states, merged_states, n_items, cols, rule_lhs.len() as usize),
        forall|ri: int| 0 <= ri < rule_lhs.len() ==>
            0 <= #[trigger] rule_offsets[ri] <= rule_offsets[ri + 1] <= rule_syms.len(),
        stack_items_match_syms(
            lift_merged_core(merged_core, merged_states, n_items, cols),
            rule_offsets, rule_syms, merged_states, n_items, cols, rule_lhs.len() as usize, states1, syms1,
        ),
        derives_rightmost(rule_lhs, rule_offsets, rule_syms, cols, dsteps, syms1 + rem1, input),
        lr_machine_step(merged_actions, merged_gotos, rule_lhs, rule_offsets, cols, eof_col, nts, states1, syms1, rem1, states2, syms2, rem2),
    ensures
        stack_items_match_syms(
            lift_merged_core(merged_core, merged_states, n_items, cols),
            rule_offsets, rule_syms, merged_states, n_items, cols, rule_lhs.len() as usize, states2, syms2,
        ),
        exists|dsteps2: nat| derives_rightmost(rule_lhs, rule_offsets, rule_syms, cols, dsteps2, syms2 + rem2, input),
{
    let lifted = lift_merged_core(merged_core, merged_states, n_items, cols);
    let n_rules = rule_lhs.len() as usize;
    let s = states1[states1.len() - 1] as int;
    let la = if rem1.len() > 0 { rem1[0] as int } else { eof_col as int };
    match merged_actions[s * (cols as int) + la] {
        Action::Shift(t) => {
            lemma_lr_machine_step_shift_preserves(
                lifted, merged_actions, merged_gotos, rule_offsets, rule_syms,
                merged_states, n_items, cols, nts, n_rules, merged_initial,
                states1, syms1, rem1, states2, syms2, rem2, t,
            );
            assert(derives_rightmost(rule_lhs, rule_offsets, rule_syms, cols, dsteps, syms2 + rem2, input));
        }
        Action::Reduce(r) => {
            lemma_lr_merged_reduce_has_complete_item(
                canon_items, canon_actions, canon_gotos, merged_core, merged_actions, merged_gotos,
                merge_map, canon_core_id, merged_core_id, rule_lhs, rule_offsets, rule_syms,
                nullable, first, canon_states, merged_states, n_items, cols, eof_col, nts, canon_initial,
                s, la, r,
            );
            let ru = r as int;
            let rhs_len = (rule_offsets[ru + 1] as int) - (rule_offsets[ru] as int);
            let new_len = states1.len() - rhs_len;
            let under = states1[new_len - 1] as int;
            let lhs = rule_lhs[ru] as int;
            let t = match merged_gotos[under * (nts as int) + lhs] { Some(t) => t, None => 0u32 };
            lemma_lr_machine_step_reduce_preserves(
                lifted, merged_actions, merged_gotos, rule_lhs, rule_offsets, rule_syms,
                merged_states, n_items, cols, nts, merged_initial,
                states1, syms1, rem1, states2, syms2, rem2, input, dsteps, ru, t,
            );
        }
        _ => {}
    }
}

proof fn lemma_lr_merged_machine_reaches_preserves(
    canon_items: Seq<bool>,
    canon_actions: Seq<Action>,
    canon_gotos: Seq<Option<u32>>,
    merged_core: Seq<bool>,
    merged_actions: Seq<Action>,
    merged_gotos: Seq<Option<u32>>,
    merge_map: Seq<u32>,
    canon_core_id: Seq<u32>,
    merged_core_id: Seq<u32>,
    rule_lhs: Seq<u32>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    nullable: Seq<bool>,
    first: Seq<bool>,
    canon_states: usize,
    merged_states: usize,
    n_items: usize,
    cols: usize,
    eof_col: usize,
    nts: usize,
    canon_initial: u32,
    merged_initial: u32,
    steps: nat,
    states1: Seq<u32>,
    syms1: Seq<u32>,
    rem1: Seq<u32>,
    states2: Seq<u32>,
    syms2: Seq<u32>,
    rem2: Seq<u32>,
    input: Seq<u32>,
    dsteps: nat,
)
    requires
        lr1_item_cert_ok(canon_items, canon_actions, canon_gotos, rule_lhs, rule_offsets, rule_syms, nullable, first, canon_states, n_items, cols, eof_col, nts, canon_initial),
        lr1_reverse_advance_ok(
            lift_merged_core(merged_core, merged_states, n_items, cols),
            merged_actions, merged_gotos, rule_offsets, rule_syms,
            merged_states, n_items, cols, nts, rule_lhs.len() as usize, merged_initial,
        ),
        lr_merge_exact_ok(canon_actions, canon_gotos, merged_actions, merged_gotos, merge_map, canon_core_id, merged_core_id, cols, nts, merged_states),
        lr_merge_core_ok(canon_items, merged_core, merge_map, rule_offsets, canon_states, merged_states, n_items, cols, rule_lhs.len() as usize),
        forall|ri: int| 0 <= ri < rule_lhs.len() ==>
            0 <= #[trigger] rule_offsets[ri] <= rule_offsets[ri + 1] <= rule_syms.len(),
        stack_items_match_syms(
            lift_merged_core(merged_core, merged_states, n_items, cols),
            rule_offsets, rule_syms, merged_states, n_items, cols, rule_lhs.len() as usize, states1, syms1,
        ),
        derives_rightmost(rule_lhs, rule_offsets, rule_syms, cols, dsteps, syms1 + rem1, input),
        lr_machine_reaches(merged_actions, merged_gotos, rule_lhs, rule_offsets, cols, eof_col, nts, steps, states1, syms1, rem1, states2, syms2, rem2),
    ensures
        stack_items_match_syms(
            lift_merged_core(merged_core, merged_states, n_items, cols),
            rule_offsets, rule_syms, merged_states, n_items, cols, rule_lhs.len() as usize, states2, syms2,
        ),
        exists|dsteps2: nat| derives_rightmost(rule_lhs, rule_offsets, rule_syms, cols, dsteps2, syms2 + rem2, input),
    decreases steps,
{
    if steps == 0 {
        assert(derives_rightmost(rule_lhs, rule_offsets, rule_syms, cols, dsteps, syms2 + rem2, input));
    } else {
        let (states_m, syms_m, rem_m) = choose|states_m: Seq<u32>, syms_m: Seq<u32>, rem_m: Seq<u32>|
            lr_machine_step(merged_actions, merged_gotos, rule_lhs, rule_offsets, cols, eof_col, nts, states1, syms1, rem1, states_m, syms_m, rem_m)
                && lr_machine_reaches(merged_actions, merged_gotos, rule_lhs, rule_offsets, cols, eof_col, nts, (steps - 1) as nat, states_m, syms_m, rem_m, states2, syms2, rem2);
        lemma_lr_merged_machine_step_preserves(
            canon_items, canon_actions, canon_gotos, merged_core, merged_actions, merged_gotos,
            merge_map, canon_core_id, merged_core_id, rule_lhs, rule_offsets, rule_syms,
            nullable, first, canon_states, merged_states, n_items, cols, eof_col, nts, canon_initial, merged_initial,
            states1, syms1, rem1, states_m, syms_m, rem_m, input, dsteps,
        );
        let dsteps_m = choose|dsteps_m: nat| derives_rightmost(rule_lhs, rule_offsets, rule_syms, cols, dsteps_m, syms_m + rem_m, input);
        lemma_lr_merged_machine_reaches_preserves(
            canon_items, canon_actions, canon_gotos, merged_core, merged_actions, merged_gotos,
            merge_map, canon_core_id, merged_core_id, rule_lhs, rule_offsets, rule_syms,
            nullable, first, canon_states, merged_states, n_items, cols, eof_col, nts, canon_initial, merged_initial,
            (steps - 1) as nat, states_m, syms_m, rem_m, states2, syms2, rem2, input, dsteps_m,
        );
    }
}

/// End-to-end accepting-trace soundness for the **merged** tables actually returned
/// by `Lr::compile` and executed at runtime.
///
/// Does NOT assume that a merged accepting trace lifts to a single canonical trace;
/// instead, transports the LR(0) core viable-prefix invariant through `lr_merge_core_ok`
/// and `lr_merge_exact_ok` so a merged path may switch freely among canonical members
/// of each equivalence class at every step.
pub(crate) proof fn lemma_lr_merged_accepting_trace_sound(
    canon_items: Seq<bool>,
    canon_actions: Seq<Action>,
    canon_gotos: Seq<Option<u32>>,
    merged_core: Seq<bool>,
    merged_actions: Seq<Action>,
    merged_gotos: Seq<Option<u32>>,
    merge_map: Seq<u32>,
    canon_core_id: Seq<u32>,
    merged_core_id: Seq<u32>,
    rule_lhs: Seq<u32>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    nullable: Seq<bool>,
    first: Seq<bool>,
    canon_states: usize,
    merged_states: usize,
    n_items: usize,
    cols: usize,
    eof_col: usize,
    nts: usize,
    canon_initial: u32,
    merged_initial: u32,
    start_nt: u32,
    steps: nat,
    input: Seq<u32>,
    states_end: Seq<u32>,
    syms_end: Seq<u32>,
)
    requires
        // Certificates checked at construction in `Lr::compile`
        lr1_item_cert_ok(canon_items, canon_actions, canon_gotos, rule_lhs, rule_offsets, rule_syms, nullable, first, canon_states, n_items, cols, eof_col, nts, canon_initial),
        lr1_reverse_advance_ok(canon_items, canon_actions, canon_gotos, rule_offsets, rule_syms, canon_states, n_items, cols, nts, rule_lhs.len() as usize, canon_initial),
        lr_merge_simulates(canon_actions, canon_gotos, merged_actions, merged_gotos, merge_map, cols, nts, canon_initial, merged_initial, merged_states),
        lr_merge_exact_ok(canon_actions, canon_gotos, merged_actions, merged_gotos, merge_map, canon_core_id, merged_core_id, cols, nts, merged_states),
        lr_merge_core_ok(canon_items, merged_core, merge_map, rule_offsets, canon_states, merged_states, n_items, cols, rule_lhs.len() as usize),
        forall|ri: int| 0 <= ri < rule_lhs.len() ==>
            0 <= #[trigger] rule_offsets[ri] <= rule_offsets[ri + 1] <= rule_syms.len(),
        // Augmented start rule 0 is S' -> start_nt
        rule_offsets[1] - rule_offsets[0] == 1,
        rule_syms[rule_offsets[0] as int] as int == (cols as int) + (start_nt as int),
        // Merged-machine trace from initial configuration to accepting configuration
        lr_machine_reaches(
            merged_actions, merged_gotos, rule_lhs, rule_offsets, cols, eof_col, nts, steps,
            seq![merged_initial], Seq::<u32>::empty(), input,
            states_end, syms_end, Seq::<u32>::empty(),
        ),
        syms_end.len() == 1,
        states_end.len() > 0,
        merged_actions[(states_end[states_end.len() - 1] as int) * (cols as int) + (eof_col as int)] == Action::Accept,
    ensures
        derives_input_from_start(rule_lhs, rule_offsets, rule_syms, cols, start_nt, input),
{
    let lifted = lift_merged_core(merged_core, merged_states, n_items, cols);
    lemma_lr_merged_reverse_advance_ok(
        canon_items, canon_actions, canon_gotos, merged_core, merged_actions, merged_gotos,
        merge_map, canon_core_id, merged_core_id, rule_offsets, rule_syms,
        canon_states, merged_states, n_items, cols, nts, rule_lhs.len() as usize,
        canon_initial, merged_initial,
    );
    assert(Seq::<u32>::empty() + input =~= input);
    assert(derives_rightmost(rule_lhs, rule_offsets, rule_syms, cols, 0nat, Seq::<u32>::empty() + input, input));
    assert(stack_items_match_syms(lifted, rule_offsets, rule_syms, merged_states, n_items, cols, rule_lhs.len() as usize, seq![merged_initial], Seq::<u32>::empty())) by {
        assert forall|k: int, r: int, dot: int|
            #![trigger seq![merged_initial][k], core_has_item(lifted, seq![merged_initial][k] as int, rule_offsets[r] as int + r + dot, n_items, cols)]
            0 <= k < seq![merged_initial].len() && 0 <= r < rule_lhs.len()
                && 0 <= dot <= (rule_offsets[r + 1] as int) - (rule_offsets[r] as int)
                && core_has_item(lifted, seq![merged_initial][k] as int, rule_offsets[r] as int + r + dot, n_items, cols)
        implies dot <= k && Seq::<u32>::empty().subrange(k - dot, k) =~= rule_syms.subrange(rule_offsets[r] as int, rule_offsets[r] as int + dot) by {
            if dot > 0 {
                assert(!core_has_item(lifted, merged_initial as int, rule_offsets[r] as int + r + dot, n_items, cols));
            }
        };
    }
    lemma_lr_merged_machine_reaches_preserves(
        canon_items, canon_actions, canon_gotos, merged_core, merged_actions, merged_gotos,
        merge_map, canon_core_id, merged_core_id, rule_lhs, rule_offsets, rule_syms,
        nullable, first, canon_states, merged_states, n_items, cols, eof_col, nts,
        canon_initial, merged_initial,
        steps, seq![merged_initial], Seq::<u32>::empty(), input,
        states_end, syms_end, Seq::<u32>::empty(), input, 0nat,
    );
    assert(states_end.len() == syms_end.len() + 1);
    let s_end = states_end[1] as int;
    lemma_lr_merged_accept_has_start_item(
        canon_items, canon_actions, canon_gotos, merged_core, merged_actions, merged_gotos,
        merge_map, canon_core_id, merged_core_id, rule_lhs, rule_offsets, rule_syms,
        nullable, first, canon_states, merged_states, n_items, cols, eof_col, nts,
        canon_initial, s_end,
    );
    lemma_lr_accept_syms_end_is_start_nt(
        lifted, rule_offsets, rule_syms, merged_states, n_items, cols, rule_lhs.len() as usize,
        start_nt, states_end, syms_end,
    );
    assert(syms_end + Seq::<u32>::empty() =~= syms_end);
}

pub(crate) open spec fn lr1_item_cert_ok(
    items: Seq<bool>,
    actions: Seq<Action>,
    gotos: Seq<Option<u32>>,
    rule_lhs: Seq<u32>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    nullable: Seq<bool>,
    first: Seq<bool>,
    n_states: usize,
    n_items: usize,
    cols: usize,
    eof_col: usize,
    nts: usize,
    initial: u32,
) -> bool {
    let n_rules = rule_lhs.len();
    n_states >= 1
        && n_rules >= 1
        && n_rules <= u32::MAX as int
        && cols >= 1
        && eof_col == cols - 1
        && (initial as int) < n_states
        && n_items == rule_syms.len() + n_rules
        && items.len() == n_states * n_items * cols
        && actions.len() == n_states * cols
        && gotos.len() == n_states * nts
        && rule_offsets.len() == n_rules + 1
        && nullable.len() == nts
        && first.len() == nts * cols
        // Initial state contains augmented start item [S' -> . S, eof].
        && items[item_slot(initial as int, rule_offsets[0] as int, eof_col as int, n_items, cols)]
        // Every completed item produces its exact Reduce/Accept action.
        && (forall|s: int, r: int, la: int|
            #![trigger items[item_slot(s, rule_offsets[r + 1] as int + r, la, n_items, cols)]]
            0 <= s < n_states && 0 <= r < n_rules && 0 <= la < cols
                && items[item_slot(s, rule_offsets[r + 1] as int + r, la, n_items, cols)]
            ==> if r == 0 {
                la == eof_col && actions[s * (cols as int) + la] == Action::Accept
            } else {
                actions[s * (cols as int) + la] == Action::Reduce(r as u32)
            })
        // No extra Reduce or Accept actions without a backing completed item.
        && (forall|s: int, c: int| 0 <= s < n_states && 0 <= c < cols ==> match #[trigger] actions[s * (cols as int) + c] {
            Action::Reduce(r) => 1 <= (r as int) < n_rules
                && items[item_slot(s, rule_offsets[r as int + 1] as int + (r as int), c, n_items, cols)],
            Action::Accept => c == eof_col
                && items[item_slot(s, rule_offsets[1] as int, eof_col as int, n_items, cols)],
            _ => true,
        })
        // Shift/Goto dot advancement and lookahead propagation.
        && lr1_shift_goto_ok(items, actions, gotos, rule_offsets, rule_syms, n_states, n_items, cols, nts, n_rules as usize)
        // No extra Shift or Goto without a backing item.
        && lr1_no_extra_shift_goto_ok(items, actions, gotos, rule_offsets, rule_syms, n_states, n_items, cols, nts, n_rules as usize)
        // Full FIRST(beta + la) + NULLABLE closure.
        && lr1_closure_ok(items, rule_lhs, rule_offsets, rule_syms, nullable, first, n_states, n_items, cols, nts, n_rules as usize)
}

/// End-to-end Verus theorem: if the canonical LR(1) item-set certificate and
/// core-merge certificate both pass, then:
/// 1. The canonical tables are conflict-free: no state has both a shift on `c`
///    and a completed item with lookahead `c`, or two distinct completed items
///    with the same lookahead `c`.
/// 2. Every canonical Shift, Goto, Reduce, and Accept backed by an LR(1) item
///    is faithfully preserved in the merged tables under `merge_map`.
pub(crate) proof fn lemma_lr_cert_end_to_end_step_sound(
    items: Seq<bool>,
    canon_actions: Seq<Action>,
    canon_gotos: Seq<Option<u32>>,
    merged_actions: Seq<Action>,
    merged_gotos: Seq<Option<u32>>,
    merge_map: Seq<u32>,
    rule_lhs: Seq<u32>,
    rule_offsets: Seq<usize>,
    rule_syms: Seq<u32>,
    nullable: Seq<bool>,
    first: Seq<bool>,
    n_states: usize,
    merged_states: usize,
    n_items: usize,
    cols: usize,
    eof_col: usize,
    nts: usize,
    canon_initial: u32,
    merged_initial: u32,
    cs: int,
    r1: int,
    r2: int,
    la: int,
)
    requires
        lr1_item_cert_ok(
            items,
            canon_actions,
            canon_gotos,
            rule_lhs,
            rule_offsets,
            rule_syms,
            nullable,
            first,
            n_states,
            n_items,
            cols,
            eof_col,
            nts,
            canon_initial,
        ),
        lr_merge_simulates(
            canon_actions,
            canon_gotos,
            merged_actions,
            merged_gotos,
            merge_map,
            cols,
            nts,
            canon_initial,
            merged_initial,
            merged_states,
        ),
        merge_map.len() == n_states,
        0 <= cs < n_states,
        1 <= r1 < rule_lhs.len(),
        1 <= r2 < rule_lhs.len(),
        0 <= la < cols,
        items[item_slot(cs, rule_offsets[r1 + 1] as int + r1, la, n_items, cols)],
    ensures
        // No reduce-reduce conflict on (cs, la):
        items[item_slot(cs, rule_offsets[r2 + 1] as int + r2, la, n_items, cols)] ==> r1 == r2,
        // Merged table preserves the exact reduction:
        merged_actions[(merge_map[cs] as int) * (cols as int) + la] == Action::Reduce(r1 as u32),
{
    assert(canon_actions[cs * (cols as int) + la] == Action::Reduce(r1 as u32));
    if items[item_slot(cs, rule_offsets[r2 + 1] as int + r2, la, n_items, cols)] {
        assert(canon_actions[cs * (cols as int) + la] == Action::Reduce(r2 as u32));
    }
}

/// Verifies Shift/Goto dot-advancement, lookahead propagation, and full
/// FIRST(beta + la) + NULLABLE closure for one canonical state `s`.
#[allow(clippy::too_many_arguments)]
#[verifier::rlimit(40)]
fn verify_lr1_state_shift_goto_closure(
    items: &[bool],
    actions: &[Action],
    gotos: &[Option<u32>],
    rule_lhs: &[u32],
    rule_offsets: &[usize],
    rule_syms: &[u32],
    nullable: &[bool],
    first: &[bool],
    s: usize,
    n_states: usize,
    n_items: usize,
    state_items: usize,
    cols: usize,
    nts: usize,
    n_rules: usize,
) -> (ok: bool)
    requires
        s < n_states,
        n_rules >= 1,
        n_rules == rule_lhs@.len(),
        cols >= 1,
        n_items == rule_syms@.len() + n_rules,
        state_items == n_states * n_items,
        items@.len() == state_items * cols,
        items@.len() <= usize::MAX,
        actions@.len() == n_states * cols,
        actions@.len() <= usize::MAX,
        gotos@.len() == n_states * nts,
        gotos@.len() <= usize::MAX,
        first@.len() == nts * cols,
        first@.len() <= usize::MAX,
        nullable@.len() == nts,
        rule_offsets@.len() == n_rules + 1,
        forall|ri: int| 0 <= ri < n_rules ==>
            #[trigger] rule_offsets@[ri] <= rule_offsets@[ri + 1]
                && rule_offsets@[ri + 1] <= rule_syms@.len(),
    ensures
        ok ==> (
            (forall|r: int, dot: int, la: int|
                #![trigger items@[item_slot(s as int, rule_offsets@[r] as int + r + dot, la, n_items, cols)]]
                0 <= r < n_rules
                    && 0 <= dot < (rule_offsets@[r + 1] as int) - (rule_offsets@[r] as int)
                    && 0 <= la < cols
                    && items@[item_slot(s as int, rule_offsets@[r] as int + r + dot, la, n_items, cols)]
                ==> {
                    let sym = rule_syms@[rule_offsets@[r] as int + dot] as int;
                    let adv_item = rule_offsets@[r] as int + r + dot + 1;
                    if sym < cols as int {
                        match actions@[(s as int) * (cols as int) + sym] {
                            Action::Shift(t) => (t as int) < n_states
                                && items@[item_slot(t as int, adv_item, la, n_items, cols)],
                            _ => false,
                        }
                    } else {
                        let b = sym - (cols as int);
                        0 <= b < nts && match gotos@[(s as int) * (nts as int) + b] {
                            Some(t) => (t as int) < n_states
                                && items@[item_slot(t as int, adv_item, la, n_items, cols)],
                            None => false,
                        }
                    }
                })
            && (forall|r: int, dot: int, la: int, r2: int|
                #![trigger items@[item_slot(s as int, rule_offsets@[r] as int + r + dot, la, n_items, cols)], rule_lhs@[r2]]
                0 <= r < n_rules
                    && 0 <= dot < (rule_offsets@[r + 1] as int) - (rule_offsets@[r] as int)
                    && 0 <= la < cols
                    && 1 <= r2 < n_rules
                    && items@[item_slot(s as int, rule_offsets@[r] as int + r + dot, la, n_items, cols)]
                    && (rule_syms@[rule_offsets@[r] as int + dot] as int) >= cols as int
                    && (rule_lhs@[r2] as int) == (rule_syms@[rule_offsets@[r] as int + dot] as int) - (cols as int)
                ==> {
                    let r_start = rule_offsets@[r] as int;
                    let r_end = rule_offsets@[r + 1] as int;
                    let r2_item = rule_offsets@[r2] as int + r2;
                    (suffix_nullable(rule_syms@, nullable@, cols, nts, r_start + dot + 1, r_end)
                        ==> items@[item_slot(s as int, r2_item, la, n_items, cols)])
                        && (forall|p: int|
                            r_start + dot + 1 <= p < r_end
                                && suffix_nullable(rule_syms@, nullable@, cols, nts, r_start + dot + 1, p)
                            ==> {
                                let bsym = (#[trigger] rule_syms@[p]) as int;
                                if bsym < cols as int {
                                    items@[item_slot(s as int, r2_item, bsym, n_items, cols)]
                                } else {
                                    let b2 = bsym - (cols as int);
                                    0 <= b2 < nts
                                        && (forall|t: int| 0 <= t < cols as int && #[trigger] first@[b2 * (cols as int) + t] ==>
                                            items@[item_slot(s as int, r2_item, t, n_items, cols)])
                                }
                            })
                })
        ),
    no_unwind
{
    proof {
        assert((s as int) * (cols as int) + (cols as int) <= (n_states as int) * (cols as int)) by (nonlinear_arith)
            requires s < n_states, cols >= 1;
        assert((s as int) * (nts as int) + (nts as int) <= (n_states as int) * (nts as int)) by (nonlinear_arith)
            requires s < n_states, nts >= 0;
        assert((s as int) * (n_items as int) + (n_items as int) <= (state_items as int)) by (nonlinear_arith)
            requires s < n_states, n_items >= 1, state_items == n_states * n_items;
    }
    let s_act_row = s * cols;
    let s_goto_row = s * nts;
    let s_item_base = s * n_items;
    let mut r: usize = 0;
    while r < n_rules
        invariant
            0 <= s < n_states,
            0 <= r <= n_rules == rule_lhs@.len(),
            n_rules >= 1,
            cols >= 1,
            n_items == rule_syms@.len() + n_rules,
            state_items == n_states * n_items,
            items@.len() == state_items * cols,
            items@.len() <= usize::MAX,
            actions@.len() == n_states * cols,
            actions@.len() <= usize::MAX,
            gotos@.len() == n_states * nts,
            gotos@.len() <= usize::MAX,
            first@.len() == nts * cols,
            first@.len() <= usize::MAX,
            nullable@.len() == nts,
            s_act_row == s * cols,
            s_act_row + cols <= actions@.len(),
            s_goto_row == s * nts,
            s_goto_row + nts <= gotos@.len(),
            s_item_base == s * n_items,
            s_item_base + n_items <= state_items,
            rule_offsets@.len() == n_rules + 1,
            forall|ri: int| 0 <= ri < n_rules ==>
                #[trigger] rule_offsets@[ri] <= rule_offsets@[ri + 1]
                    && rule_offsets@[ri + 1] <= rule_syms@.len(),
            forall|ri: int, dot: int, la: int|
                #![trigger items@[item_slot(s as int, rule_offsets@[ri] as int + ri + dot, la, n_items, cols)]]
                0 <= ri < r
                    && 0 <= dot < (rule_offsets@[ri + 1] as int) - (rule_offsets@[ri] as int)
                    && 0 <= la < cols
                    && items@[item_slot(s as int, rule_offsets@[ri] as int + ri + dot, la, n_items, cols)]
                ==> {
                    let sym = rule_syms@[rule_offsets@[ri] as int + dot] as int;
                    let adv_item = rule_offsets@[ri] as int + ri + dot + 1;
                    if sym < cols as int {
                        match actions@[s_act_row + sym] {
                            Action::Shift(t) => (t as int) < n_states
                                && items@[item_slot(t as int, adv_item, la, n_items, cols)],
                            _ => false,
                        }
                    } else {
                        let b = sym - (cols as int);
                        0 <= b < nts && match gotos@[s_goto_row + b] {
                            Some(t) => (t as int) < n_states
                                && items@[item_slot(t as int, adv_item, la, n_items, cols)],
                            None => false,
                        }
                    }
                },
            forall|ri: int, dot: int, la: int, r2: int|
                #![trigger items@[item_slot(s as int, rule_offsets@[ri] as int + ri + dot, la, n_items, cols)], rule_lhs@[r2]]
                0 <= ri < r
                    && 0 <= dot < (rule_offsets@[ri + 1] as int) - (rule_offsets@[ri] as int)
                    && 0 <= la < cols
                    && 1 <= r2 < n_rules
                    && items@[item_slot(s as int, rule_offsets@[ri] as int + ri + dot, la, n_items, cols)]
                    && (rule_syms@[rule_offsets@[ri] as int + dot] as int) >= cols as int
                    && (rule_lhs@[r2] as int) == (rule_syms@[rule_offsets@[ri] as int + dot] as int) - (cols as int)
                ==> {
                    let r_start = rule_offsets@[ri] as int;
                    let r_end = rule_offsets@[ri + 1] as int;
                    let r2_item = rule_offsets@[r2] as int + r2;
                    (suffix_nullable(rule_syms@, nullable@, cols, nts, r_start + dot + 1, r_end)
                        ==> items@[item_slot(s as int, r2_item, la, n_items, cols)])
                        && (forall|p: int|
                            r_start + dot + 1 <= p < r_end
                                && suffix_nullable(rule_syms@, nullable@, cols, nts, r_start + dot + 1, p)
                            ==> {
                                let bsym = (#[trigger] rule_syms@[p]) as int;
                                if bsym < cols as int {
                                    items@[item_slot(s as int, r2_item, bsym, n_items, cols)]
                                } else {
                                    let b2 = bsym - (cols as int);
                                    0 <= b2 < nts
                                        && (forall|t: int| 0 <= t < cols as int && #[trigger] first@[b2 * (cols as int) + t] ==>
                                            items@[item_slot(s as int, r2_item, t, n_items, cols)])
                                }
                            })
                },
        decreases n_rules - r,
    {
        let r_start = rule_offsets[r];
        let r_end = rule_offsets[r + 1];
        let rhs_len = r_end - r_start;
        let mut dot: usize = 0;
        while dot < rhs_len
            invariant
                0 <= s < n_states,
                0 <= r < n_rules == rule_lhs@.len(),
                r_start == rule_offsets@[r as int],
                r_end == rule_offsets@[r as int + 1],
                r_start <= r_end <= rule_syms@.len(),
                rhs_len == r_end - r_start,
                0 <= dot <= rhs_len,
                cols >= 1,
                n_items == rule_syms@.len() + n_rules,
                state_items == n_states * n_items,
                items@.len() == state_items * cols,
                items@.len() <= usize::MAX,
                actions@.len() == n_states * cols,
                actions@.len() <= usize::MAX,
                gotos@.len() == n_states * nts,
                gotos@.len() <= usize::MAX,
                first@.len() == nts * cols,
                first@.len() <= usize::MAX,
                nullable@.len() == nts,
                s_act_row == s * cols,
                s_act_row + cols <= actions@.len(),
                s_goto_row == s * nts,
                s_goto_row + nts <= gotos@.len(),
                s_item_base == s * n_items,
                s_item_base + n_items <= state_items,
                rule_offsets@.len() == n_rules + 1,
                forall|ri: int| 0 <= ri < n_rules ==>
                    #[trigger] rule_offsets@[ri] <= rule_offsets@[ri + 1]
                        && rule_offsets@[ri + 1] <= rule_syms@.len(),
                forall|di: int, la: int|
                    #![trigger items@[item_slot(s as int, r_start + r + di, la, n_items, cols)]]
                    0 <= di < dot && 0 <= la < cols
                        && items@[item_slot(s as int, r_start + r + di, la, n_items, cols)]
                    ==> {
                        let sym = rule_syms@[r_start + di] as int;
                        let adv_item = r_start + r + di + 1;
                        if sym < cols as int {
                            match actions@[s_act_row + sym] {
                                Action::Shift(t) => (t as int) < n_states
                                    && items@[item_slot(t as int, adv_item, la, n_items, cols)],
                                _ => false,
                            }
                        } else {
                            let b = sym - (cols as int);
                            0 <= b < nts && match gotos@[s_goto_row + b] {
                                Some(t) => (t as int) < n_states
                                    && items@[item_slot(t as int, adv_item, la, n_items, cols)],
                                None => false,
                            }
                        }
                    },
                forall|di: int, la: int, r2: int|
                    #![trigger items@[item_slot(s as int, r_start + r + di, la, n_items, cols)], rule_lhs@[r2]]
                    0 <= di < dot && 0 <= la < cols && 1 <= r2 < n_rules
                        && items@[item_slot(s as int, r_start + r + di, la, n_items, cols)]
                        && (rule_syms@[r_start + di] as int) >= cols as int
                        && (rule_lhs@[r2] as int) == (rule_syms@[r_start + di] as int) - (cols as int)
                    ==> {
                        let r2_item = rule_offsets@[r2] as int + r2;
                        (suffix_nullable(rule_syms@, nullable@, cols, nts, r_start + di + 1, r_end as int)
                            ==> items@[item_slot(s as int, r2_item, la, n_items, cols)])
                            && (forall|p: int|
                                r_start + di + 1 <= p < r_end
                                    && suffix_nullable(rule_syms@, nullable@, cols, nts, r_start + di + 1, p)
                                ==> {
                                    let bsym = (#[trigger] rule_syms@[p]) as int;
                                    if bsym < cols as int {
                                        items@[item_slot(s as int, r2_item, bsym, n_items, cols)]
                                    } else {
                                        let b2 = bsym - (cols as int);
                                        0 <= b2 < nts
                                            && (forall|t: int| 0 <= t < cols as int && #[trigger] first@[b2 * (cols as int) + t] ==>
                                                items@[item_slot(s as int, r2_item, t, n_items, cols)])
                                    }
                                })
                    },
            decreases rhs_len - dot,
        {
            let cur_item = r_start + r + dot;
            let adv_item = cur_item + 1;
            let sym = rule_syms[r_start + dot] as usize;
            proof {
                assert(((s_item_base + cur_item) as int) * (cols as int) + (cols as int) <= items@.len()) by (nonlinear_arith)
                    requires
                        s_item_base + cur_item < state_items,
                        cols >= 1,
                        items@.len() == (state_items as int) * (cols as int);
            }
            let cur_base = (s_item_base + cur_item) * cols;
            let mut la: usize = 0;
            while la < cols
                invariant
                    0 <= s < n_states,
                    0 <= r < n_rules == rule_lhs@.len(),
                    r_start == rule_offsets@[r as int],
                    r_end == rule_offsets@[r as int + 1],
                    r_start <= r_end <= rule_syms@.len(),
                    dot < rhs_len,
                    rhs_len == r_end - r_start,
                    sym == rule_syms@[r_start + dot] as usize,
                    0 <= la <= cols,
                    cols >= 1,
                    n_items == rule_syms@.len() + n_rules,
                    state_items == n_states * n_items,
                    cur_item == r_start + r + dot,
                    adv_item == cur_item + 1,
                    adv_item < n_items,
                    cur_base == (s_item_base + cur_item) * cols,
                    cur_base + cols <= items@.len(),
                    items@.len() == state_items * cols,
                    items@.len() <= usize::MAX,
                    actions@.len() == n_states * cols,
                    actions@.len() <= usize::MAX,
                    gotos@.len() == n_states * nts,
                    gotos@.len() <= usize::MAX,
                    first@.len() == nts * cols,
                    first@.len() <= usize::MAX,
                    nullable@.len() == nts,
                    s_act_row == s * cols,
                    s_act_row + cols <= actions@.len(),
                    s_goto_row == s * nts,
                    s_goto_row + nts <= gotos@.len(),
                    s_item_base == s * n_items,
                    s_item_base + n_items <= state_items,
                    rule_offsets@.len() == n_rules + 1,
                    forall|ri: int| 0 <= ri < n_rules ==>
                        #[trigger] rule_offsets@[ri] <= rule_offsets@[ri + 1]
                            && rule_offsets@[ri + 1] <= rule_syms@.len(),
                    forall|lai: int| 0 <= lai < la && #[trigger] items@[cur_base + lai] ==> {
                        if sym < cols {
                            match actions@[s_act_row + sym] {
                                Action::Shift(t) => (t as int) < n_states
                                    && items@[item_slot(t as int, adv_item as int, lai, n_items, cols)],
                                _ => false,
                            }
                        } else {
                            let b = (sym as int) - (cols as int);
                            0 <= b < nts && match gotos@[s_goto_row + b] {
                                Some(t) => (t as int) < n_states
                                    && items@[item_slot(t as int, adv_item as int, lai, n_items, cols)],
                                None => false,
                            }
                        }
                    },
                    forall|lai: int, r2: int|
                        #![trigger items@[cur_base + lai], rule_lhs@[r2]]
                        0 <= lai < la && 1 <= r2 < n_rules
                            && items@[cur_base + lai]
                            && sym >= cols
                            && (rule_lhs@[r2] as int) == (sym as int) - (cols as int)
                        ==> {
                            let r2_item = rule_offsets@[r2] as int + r2;
                            (suffix_nullable(rule_syms@, nullable@, cols, nts, r_start + dot + 1, r_end as int)
                                ==> items@[item_slot(s as int, r2_item, lai, n_items, cols)])
                                && (forall|p: int|
                                    r_start + dot + 1 <= p < r_end
                                        && suffix_nullable(rule_syms@, nullable@, cols, nts, r_start + dot + 1, p)
                                    ==> {
                                        let bsym = (#[trigger] rule_syms@[p]) as int;
                                        if bsym < cols as int {
                                            items@[item_slot(s as int, r2_item, bsym, n_items, cols)]
                                        } else {
                                            let b2 = bsym - (cols as int);
                                            0 <= b2 < nts
                                                && (forall|t: int| 0 <= t < cols as int && #[trigger] first@[b2 * (cols as int) + t] ==>
                                                    items@[item_slot(s as int, r2_item, t, n_items, cols)])
                                        }
                                    })
                        },
                decreases cols - la,
            {
                if items[cur_base + la] {
                    if sym < cols {
                        let target = match actions[s_act_row + sym] {
                            Action::Shift(t) => t as usize,
                            _ => return false,
                        };
                        if target >= n_states {
                            return false;
                        }
                        proof {
                            assert((target as int) * (n_items as int) + (adv_item as int) < (state_items as int)) by (nonlinear_arith)
                                requires target < n_states, adv_item < n_items, state_items == n_states * n_items;
                            assert(((target as int) * (n_items as int) + (adv_item as int)) * (cols as int) + (la as int) < items@.len()) by (nonlinear_arith)
                                requires
                                    (target as int) * (n_items as int) + (adv_item as int) < (state_items as int),
                                    la < cols,
                                    items@.len() == (state_items as int) * (cols as int);
                        }
                        if !items[(target * n_items + adv_item) * cols + la] {
                            return false;
                        }
                    } else {
                        let b = sym - cols;
                        if b >= nts {
                            return false;
                        }
                        let target = match gotos[s_goto_row + b] {
                            Some(t) => t as usize,
                            None => return false,
                        };
                        if target >= n_states {
                            return false;
                        }
                        proof {
                            assert((target as int) * (n_items as int) + (adv_item as int) < (state_items as int)) by (nonlinear_arith)
                                requires target < n_states, adv_item < n_items, state_items == n_states * n_items;
                            assert(((target as int) * (n_items as int) + (adv_item as int)) * (cols as int) + (la as int) < items@.len()) by (nonlinear_arith)
                                requires
                                    (target as int) * (n_items as int) + (adv_item as int) < (state_items as int),
                                    la < cols,
                                    items@.len() == (state_items as int) * (cols as int);
                        }
                        if !items[(target * n_items + adv_item) * cols + la] {
                            return false;
                        }
                        let mut r2: usize = 1;
                        while r2 < n_rules
                            invariant
                                0 <= s < n_states,
                                1 <= r2 <= n_rules == rule_lhs@.len(),
                                r_start <= r_end <= rule_syms@.len(),
                                dot < rhs_len,
                                rhs_len == r_end - r_start,
                                la < cols,
                                b < nts,
                                cols >= 1,
                                n_items == rule_syms@.len() + n_rules,
                                state_items == n_states * n_items,
                                items@.len() == state_items * cols,
                                items@.len() <= usize::MAX,
                                first@.len() == nts * cols,
                                first@.len() <= usize::MAX,
                                nullable@.len() == nts,
                                s_item_base == s * n_items,
                                s_item_base + n_items <= state_items,
                                rule_offsets@.len() == n_rules + 1,
                                forall|ri: int| 0 <= ri < n_rules ==>
                                    #[trigger] rule_offsets@[ri] <= rule_offsets@[ri + 1]
                                        && rule_offsets@[ri + 1] <= rule_syms@.len(),
                                forall|r2i: int| 1 <= r2i < r2 && (#[trigger] rule_lhs@[r2i] as int) == b as int ==> {
                                    let r2_item = rule_offsets@[r2i] as int + r2i;
                                    (suffix_nullable(rule_syms@, nullable@, cols, nts, r_start + dot + 1, r_end as int)
                                        ==> items@[item_slot(s as int, r2_item, la as int, n_items, cols)])
                                        && (forall|p: int|
                                            r_start + dot + 1 <= p < r_end
                                                && suffix_nullable(rule_syms@, nullable@, cols, nts, r_start + dot + 1, p)
                                            ==> {
                                                let bsym = (#[trigger] rule_syms@[p]) as int;
                                                if bsym < cols as int {
                                                    items@[item_slot(s as int, r2_item, bsym, n_items, cols)]
                                                } else {
                                                    let b2 = bsym - (cols as int);
                                                    0 <= b2 < nts
                                                        && (forall|t: int| 0 <= t < cols as int && #[trigger] first@[b2 * (cols as int) + t] ==>
                                                            items@[item_slot(s as int, r2_item, t, n_items, cols)])
                                                }
                                            })
                                },
                            decreases n_rules - r2,
                        {
                            if (rule_lhs[r2] as usize) == b {
                                proof {
                                    assert(rule_offsets@[r2 as int] <= rule_offsets@[r2 as int + 1]);
                                }
                                let r2_item = rule_offsets[r2] + r2;
                                proof {
                                    assert(((s_item_base + r2_item) as int) * (cols as int) + (cols as int) <= items@.len()) by (nonlinear_arith)
                                        requires
                                            s_item_base + r2_item < state_items,
                                            cols >= 1,
                                            items@.len() == (state_items as int) * (cols as int);
                                }
                                let r2_base = (s_item_base + r2_item) * cols;
                                let mut p = r_start + dot + 1;
                                let mut beta_nullable = true;
                                while p < r_end && beta_nullable
                                    invariant
                                        r_start + dot + 1 <= p <= r_end <= rule_syms@.len(),
                                        r2_base == (s_item_base + r2_item) * cols,
                                        r2_base + cols <= items@.len(),
                                        items@.len() <= usize::MAX,
                                        first@.len() == nts * cols,
                                        first@.len() <= usize::MAX,
                                        nullable@.len() == nts,
                                        cols >= 1,
                                        s_item_base == s * n_items,
                                        beta_nullable ==> suffix_nullable(rule_syms@, nullable@, cols, nts, r_start + dot + 1, p as int),
                                        !beta_nullable ==> !suffix_nullable(rule_syms@, nullable@, cols, nts, r_start + dot + 1, p as int),
                                        forall|pi: int|
                                            r_start + dot + 1 <= pi < p
                                                && suffix_nullable(rule_syms@, nullable@, cols, nts, r_start + dot + 1, pi)
                                            ==> {
                                                let bsym = (#[trigger] rule_syms@[pi]) as int;
                                                if bsym < cols as int {
                                                    items@[r2_base + bsym]
                                                } else {
                                                    let b2 = bsym - (cols as int);
                                                    0 <= b2 < nts
                                                        && (forall|t: int| 0 <= t < cols as int && #[trigger] first@[b2 * (cols as int) + t] ==>
                                                            items@[r2_base + t])
                                                }
                                            },
                                    decreases r_end - p,
                                {
                                    let bsym = rule_syms[p] as usize;
                                    if bsym < cols {
                                        if !items[r2_base + bsym] {
                                            return false;
                                        }
                                        beta_nullable = false;
                                    } else {
                                        let b2 = bsym - cols;
                                        if b2 >= nts {
                                            return false;
                                        }
                                        proof {
                                            assert((b2 as int) * (cols as int) + (cols as int) <= (nts as int) * (cols as int)) by (nonlinear_arith)
                                                requires b2 < nts, cols >= 1;
                                        }
                                        let b2_row = b2 * cols;
                                        let mut t: usize = 0;
                                        while t < cols
                                            invariant
                                                0 <= t <= cols,
                                                b2_row == b2 * cols,
                                                b2_row + cols <= first@.len(),
                                                first@.len() <= usize::MAX,
                                                r2_base + cols <= items@.len(),
                                                items@.len() <= usize::MAX,
                                                forall|ti: int| 0 <= ti < t && #[trigger] first@[b2_row + ti] ==> items@[r2_base + ti],
                                            decreases cols - t,
                                        {
                                            if first[b2_row + t] && !items[r2_base + t] {
                                                return false;
                                            }
                                            t += 1;
                                        }
                                        if !nullable[b2] {
                                            beta_nullable = false;
                                        }
                                    }
                                    p += 1;
                                }
                                if beta_nullable && !items[r2_base + la] {
                                    return false;
                                }
                            }
                            r2 += 1;
                        }
                    }
                }
                la += 1;
            }
            dot += 1;
        }
        r += 1;
    }
    true
}

/// Verifies a complete canonical LR(1) item-set certificate:
/// - initial state contains `[S' -> . S, eof]`,
/// - full `FIRST(beta + la)` + `NULLABLE` closure of every nonterminal item,
/// - exact `Shift` / `Goto` dot-advancement and lookahead propagation (no omitted or extra),
/// - exact `Reduce` / `Accept` on completed items (no omitted or extra).
#[allow(clippy::too_many_arguments)]
#[verifier::rlimit(40)]
pub(crate) fn verify_lr1_item_cert(
    items: &[bool],
    actions: &[Action],
    gotos: &[Option<u32>],
    rule_lhs: &[u32],
    rule_offsets: &[usize],
    rule_syms: &[u32],
    nullable: &[bool],
    first: &[bool],
    n_states: usize,
    n_items: usize,
    cols: usize,
    eof_col: usize,
    nts: usize,
    initial: u32,
) -> (ok: bool)
    ensures
        ok ==> lr1_item_cert_ok(
            items@,
            actions@,
            gotos@,
            rule_lhs@,
            rule_offsets@,
            rule_syms@,
            nullable@,
            first@,
            n_states,
            n_items,
            cols,
            eof_col,
            nts,
            initial,
        ),
    no_unwind
{
    let n_rules = rule_lhs.len();
    if n_states == 0 || n_rules == 0 || n_rules > u32::MAX as usize || cols == 0 || eof_col != cols - 1 || (initial as usize) >= n_states {
        return false;
    }
    if rule_offsets.len() == 0 || rule_offsets.len() - 1 != n_rules || nullable.len() != nts {
        return false;
    }
    match rule_syms.len().checked_add(n_rules) {
        Some(ni) if ni == n_items => {}
        _ => return false,
    }
    let state_items = match n_states.checked_mul(n_items) {
        Some(v) => v,
        None => return false,
    };
    match state_items.checked_mul(cols) {
        Some(len) if len == items.len() => {}
        _ => return false,
    }
    match n_states.checked_mul(cols) {
        Some(len) if len == actions.len() => {}
        _ => return false,
    }
    match n_states.checked_mul(nts) {
        Some(len) if len == gotos.len() => {}
        _ => return false,
    }
    match nts.checked_mul(cols) {
        Some(len) if len == first.len() => {}
        _ => return false,
    }
    // Check rule_offsets monotonicity and bounds.
    let mut r: usize = 0;
    while r < n_rules
        invariant
            0 <= r <= n_rules == rule_lhs@.len(),
            rule_offsets@.len() == n_rules + 1,
            n_items == rule_syms@.len() + n_rules,
            forall|ri: int| 0 <= ri < r ==>
                #[trigger] rule_offsets@[ri] <= rule_offsets@[ri + 1]
                    && rule_offsets@[ri + 1] <= rule_syms@.len(),
        decreases n_rules - r,
    {
        if rule_offsets[r] > rule_offsets[r + 1] || rule_offsets[r + 1] > rule_syms.len() {
            return false;
        }
        r += 1;
    }

    // 1. Initial state contains augmented start item [S' -> . S, eof].
    let init_item = rule_offsets[0];
    proof {
        assert((initial as int) * (n_items as int) + (init_item as int) < (n_states as int) * (n_items as int)) by (nonlinear_arith)
            requires (initial as usize) < n_states, init_item < n_items;
        assert(((initial as int) * (n_items as int) + (init_item as int)) * (cols as int) + (eof_col as int) < items@.len()) by (nonlinear_arith)
            requires
                (initial as int) * (n_items as int) + (init_item as int) < (n_states as int) * (n_items as int),
                eof_col < cols,
                items@.len() == (n_states as int) * (n_items as int) * (cols as int);
    }
    if !items[((initial as usize) * n_items + init_item) * cols + eof_col] {
        return false;
    }

    // 2. For every state, check completed items -> Reduce/Accept, non-completed items -> closure + Shift/Goto.
    let mut s: usize = 0;
    while s < n_states
        invariant
            0 <= s <= n_states,
            n_rules == rule_lhs@.len(),
            n_rules >= 1,
            cols >= 1,
            eof_col == cols - 1,
            n_items == rule_syms@.len() + n_rules,
            state_items == n_states * n_items,
            items@.len() == state_items * cols,
            items@.len() <= usize::MAX,
            actions@.len() == n_states * cols,
            actions@.len() <= usize::MAX,
            gotos@.len() == n_states * nts,
            gotos@.len() <= usize::MAX,
            first@.len() == nts * cols,
            first@.len() <= usize::MAX,
            nullable@.len() == nts,
            rule_offsets@.len() == n_rules + 1,
            forall|ri: int| 0 <= ri < n_rules ==>
                #[trigger] rule_offsets@[ri] <= rule_offsets@[ri + 1]
                    && rule_offsets@[ri + 1] <= rule_syms@.len(),
            forall|si: int, ri: int, la: int|
                #![trigger items@[item_slot(si, rule_offsets@[ri + 1] as int + ri, la, n_items, cols)]]
                0 <= si < s && 0 <= ri < n_rules && 0 <= la < cols
                    && items@[item_slot(si, rule_offsets@[ri + 1] as int + ri, la, n_items, cols)]
                ==> if ri == 0 {
                    la == eof_col && actions@[si * (cols as int) + la] == Action::Accept
                } else {
                    actions@[si * (cols as int) + la] == Action::Reduce(ri as u32)
                },
            forall|si: int, c: int| 0 <= si < s && 0 <= c < cols ==> match #[trigger] actions@[si * (cols as int) + c] {
                Action::Reduce(r) => 1 <= (r as int) < n_rules
                    && items@[item_slot(si, rule_offsets@[r as int + 1] as int + (r as int), c, n_items, cols)],
                Action::Accept => c == eof_col
                    && items@[item_slot(si, rule_offsets@[1] as int, eof_col as int, n_items, cols)],
                _ => true,
            },
            lr1_shift_goto_ok_upto(items@, actions@, gotos@, rule_offsets@, rule_syms@, s, n_states, n_items, cols, nts, n_rules),
            lr1_no_extra_shift_goto_ok_upto(items@, actions@, gotos@, rule_offsets@, rule_syms@, s, n_items, cols, nts, n_rules),
            lr1_closure_ok(items@, rule_lhs@, rule_offsets@, rule_syms@, nullable@, first@, s, n_items, cols, nts, n_rules),
        decreases n_states - s,
    {
        proof {
            assert((s as int) * (cols as int) + (cols as int) <= (n_states as int) * (cols as int)) by (nonlinear_arith)
                requires s < n_states, cols >= 1;
            assert((s as int) * (nts as int) + (nts as int) <= (n_states as int) * (nts as int)) by (nonlinear_arith)
                requires s < n_states, nts >= 0;
            assert((s as int) * (n_items as int) + (n_items as int) <= (state_items as int)) by (nonlinear_arith)
                requires s < n_states, n_items >= 1, state_items == n_states * n_items;
        }
        let s_act_row = s * cols;
        let s_goto_row = s * nts;
        let s_item_base = s * n_items;

        // 2a. Completed items -> Reduce/Accept.
        let mut r: usize = 0;
        while r < n_rules
            invariant
                0 <= s < n_states,
                0 <= r <= n_rules == rule_lhs@.len(),
                n_rules >= 1,
                cols >= 1,
                eof_col == cols - 1,
                n_items == rule_syms@.len() + n_rules,
                state_items == n_states * n_items,
                items@.len() == state_items * cols,
                items@.len() <= usize::MAX,
                actions@.len() == n_states * cols,
                actions@.len() <= usize::MAX,
                s_act_row == s * cols,
                s_act_row + cols <= actions@.len(),
                s_item_base == s * n_items,
                s_item_base + n_items <= state_items,
                rule_offsets@.len() == n_rules + 1,
                forall|ri: int| 0 <= ri < n_rules ==>
                    #[trigger] rule_offsets@[ri] <= rule_offsets@[ri + 1]
                        && rule_offsets@[ri + 1] <= rule_syms@.len(),
                forall|ri: int, la: int|
                    #![trigger items@[item_slot(s as int, rule_offsets@[ri + 1] as int + ri, la, n_items, cols)]]
                    0 <= ri < r && 0 <= la < cols
                        && items@[item_slot(s as int, rule_offsets@[ri + 1] as int + ri, la, n_items, cols)]
                    ==> if ri == 0 {
                        la == eof_col && actions@[s_act_row + la] == Action::Accept
                    } else {
                        actions@[s_act_row + la] == Action::Reduce(ri as u32)
                    },
            decreases n_rules - r,
        {
            proof {
                assert(rule_offsets@[r as int] <= rule_offsets@[r as int + 1]);
            }
            let comp_item = rule_offsets[r + 1] + r;
            proof {
                assert(comp_item < n_items);
                assert(((s_item_base + comp_item) as int) * (cols as int) + (cols as int) <= items@.len()) by (nonlinear_arith)
                    requires
                        s_item_base + comp_item < state_items,
                        cols >= 1,
                        items@.len() == (state_items as int) * (cols as int);
            }
            let comp_base = (s_item_base + comp_item) * cols;
            let mut la: usize = 0;
            while la < cols
                invariant
                    0 <= s < n_states,
                    0 <= r < n_rules,
                    0 <= la <= cols,
                    cols >= 1,
                    eof_col == cols - 1,
                    s_act_row == s * cols,
                    s_act_row + cols <= actions@.len(),
                    actions@.len() <= usize::MAX,
                    comp_item == rule_offsets@[r as int + 1] + r,
                    comp_base == (s_item_base + comp_item) * cols,
                    comp_base + cols <= items@.len(),
                    items@.len() <= usize::MAX,
                    s_item_base == s * n_items,
                    forall|lai: int| 0 <= lai < la && #[trigger] items@[comp_base + lai] ==> if r == 0 {
                        lai == eof_col && actions@[s_act_row + lai] == Action::Accept
                    } else {
                        actions@[s_act_row + lai] == Action::Reduce(r as u32)
                    },
                decreases cols - la,
            {
                if items[comp_base + la] {
                    if r == 0 {
                        if la != eof_col {
                            return false;
                        }
                        match actions[s_act_row + la] {
                            Action::Accept => {}
                            _ => return false,
                        }
                    } else {
                        match actions[s_act_row + la] {
                            Action::Reduce(ar) => {
                                if ar as usize != r {
                                    return false;
                                }
                            }
                            _ => return false,
                        }
                    }
                }
                la += 1;
            }
            r += 1;
        }

        // 2b. No extra Reduce/Accept actions.
        let mut c: usize = 0;
        while c < cols
            invariant
                0 <= s < n_states,
                0 <= c <= cols,
                n_rules == rule_lhs@.len(),
                n_rules >= 1,
                cols >= 1,
                eof_col == cols - 1,
                n_items == rule_syms@.len() + n_rules,
                state_items == n_states * n_items,
                items@.len() == state_items * cols,
                items@.len() <= usize::MAX,
                s_act_row == s * cols,
                s_act_row + cols <= actions@.len(),
                actions@.len() <= usize::MAX,
                s_item_base == s * n_items,
                s_item_base + n_items <= state_items,
                rule_offsets@.len() == n_rules + 1,
                forall|ri: int| 0 <= ri < n_rules ==>
                    #[trigger] rule_offsets@[ri] <= rule_offsets@[ri + 1]
                        && rule_offsets@[ri + 1] <= rule_syms@.len(),
                forall|ci: int| 0 <= ci < c ==> match #[trigger] actions@[s_act_row + ci] {
                    Action::Reduce(r) => 1 <= (r as int) < n_rules
                        && items@[item_slot(s as int, rule_offsets@[r as int + 1] as int + (r as int), ci, n_items, cols)],
                    Action::Accept => ci == eof_col
                        && items@[item_slot(s as int, rule_offsets@[1] as int, eof_col as int, n_items, cols)],
                    _ => true,
                },
            decreases cols - c,
        {
            match actions[s_act_row + c] {
                Action::Reduce(r) => {
                    let ru = r as usize;
                    if ru == 0 || ru >= n_rules {
                        return false;
                    }
                    proof {
                        assert(rule_offsets@[ru as int] <= rule_offsets@[ru as int + 1]);
                    }
                    let comp_item = rule_offsets[ru + 1] + ru;
                    proof {
                        assert(comp_item < n_items);
                        assert(((s_item_base + comp_item) as int) * (cols as int) + (c as int) < items@.len()) by (nonlinear_arith)
                            requires
                                s_item_base + comp_item < state_items,
                                c < cols,
                                items@.len() == (state_items as int) * (cols as int);
                    }
                    if !items[(s_item_base + comp_item) * cols + c] {
                        return false;
                    }
                }
                Action::Accept => {
                    if c != eof_col {
                        return false;
                    }
                    let comp_item = rule_offsets[1];
                    proof {
                        assert(rule_offsets@[0] <= rule_offsets@[1]);
                        assert(comp_item < n_items);
                        assert(((s_item_base + comp_item) as int) * (cols as int) + (eof_col as int) < items@.len()) by (nonlinear_arith)
                            requires
                                s_item_base + comp_item < state_items,
                                eof_col < cols,
                                items@.len() == (state_items as int) * (cols as int);
                    }
                    if !items[(s_item_base + comp_item) * cols + eof_col] {
                        return false;
                    }
                }
                _ => {}
            }
            c += 1;
        }

        // 2c. Non-completed items: closure + Shift/Goto dot-advancement & lookahead propagation.
        if !verify_lr1_state_shift_goto_closure(
            items,
            actions,
            gotos,
            rule_lhs,
            rule_offsets,
            rule_syms,
            nullable,
            first,
            s,
            n_states,
            n_items,
            state_items,
            cols,
            nts,
            n_rules,
        ) {
            return false;
        }
        // 2d. No extra Shift or Goto without a backing item in state s.
        if !verify_lr1_state_no_extra_shift_goto(
            items,
            actions,
            gotos,
            rule_offsets,
            rule_syms,
            s,
            n_states,
            n_items,
            state_items,
            cols,
            nts,
            n_rules,
        ) {
            return false;
        }
        s += 1;
    }
    true
}

} // verus!

/// Cap on automaton size; beyond this the grammar is simply not
/// LR-friendly enough and the forest engine takes over.
const STATE_LIMIT: usize = 8192;

/// A set of terminal columns, a bit each.
type Set = Vec<u64>;

struct LrCert {
    row_offsets: Vec<u32>,
    row_item_ids: Vec<u32>,
    row_la_words: Vec<u64>,
    prov: Vec<ProvEntry>,
}

/// A state as it is reached: (rule index, dot position) and the
/// lookaheads of each, in order.
type Kernel = Vec<((u32, u32), Set)>;

/// A terminal class: [`crate::cfg::Sym::Exact`]/[`crate::cfg::Sym::Payload`]
/// from the grammar, identified without knowing `convert` (classification
/// happens per token at parse time). The closed vocabulary of the
/// lexer↔parser bridge as well ([`crate::compat`]), one enum for both.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Term<Ex, Pn> {
    Exact(Ex),
    Payload(Pn),
}

impl<Ex: std::fmt::Display, Pn: std::fmt::Display> std::fmt::Display for Term<Ex, Pn> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Term::Exact(e) => write!(f, "'{e}'"),
            Term::Payload(p) => write!(f, "{p}"),
        }
    }
}

/// A terminal column of the tables: a terminal's number, or the
/// end-of-input's, one past the last terminal's.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Col(pub u32);

/// A nonterminal's number.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Nt(pub u32);

/// A rule's number, as a tape's reduction names it: [`crate::tape::Reduction`].
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RuleId(pub u16);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum LrSym {
    Term(u32),
    Nt(u32),
}

#[derive(Clone, Debug)]
pub(crate) struct LrRule<Pr> {
    pub lhs: u32,
    pub key: Option<Pr>,
    pub syms: Vec<LrSym>,
}

/// Why a grammar has no LR(1) tables.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal<Ex, Pn, Nt> {
    /// More states than the cap: this many were made.
    States(usize),
    /// One token does not decide.
    Conflict(Conflict<Ex, Pn, Nt>),
}

/// A place where the canonical construction has two things to do on
/// one token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict<Ex, Pn, Nt> {
    /// What is read from the start to where the two part.
    pub prefix: Vec<Sym<Ex, Pn, Nt>>,
    /// The token that does not decide.
    pub lookahead: ExpectedTerm<Ex, Pn>,
    pub moves: [Move<Ex, Pn, Nt>; 2],
}

/// One side of a [`Conflict`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Move<Ex, Pn, Nt> {
    /// Reading the token.
    Shift,
    /// Ending this production.
    Reduce { lhs: Nt, rhs: Vec<Sym<Ex, Pn, Nt>> },
    /// Ending the input.
    Accept,
}

/// One action-table cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Shift(u32),
    Reduce(u32),
    Accept,
    Error,
}

/// LR(1) parse tables for a grammar, with states merged by core where
/// that adds no conflict. Built by [`Lr::try_compile`] or
/// [`Lr::compile`]; [`Lr::parse_cols`] parses with them.
#[derive(Debug)]
pub struct Lr<Ex, Pn, Pr, Nd> {
    terms: Vec<Term<Ex, Pn>>,
    rules: Vec<LrRule<Pr>>,
    node_of: Vec<Nd>,
    cols: usize,
    eof_col: u32,
    actions: Vec<Action>,
    gotos: Vec<Option<u32>>,
    initial: u32,
}

/// A read-only view of the tables. Rule and state numbers are this
/// `Lr`'s own: they depend on the grammar's type parameters through their
/// ordering, so don't mix numbers across instantiations.
pub struct LrPlan<'a, Ex, Pn, Pr, Nd> {
    lr: &'a Lr<Ex, Pn, Pr, Nd>,
}

impl<Ex: Clone, Pn: Clone, Pr, Nd> LrPlan<'_, Ex, Pn, Pr, Nd> {
    pub fn states(&self) -> usize {
        self.lr.actions.len() / self.lr.cols
    }

    pub fn initial(&self) -> u32 {
        self.lr.initial
    }

    /// Column count, the end-of-input column included.
    pub fn cols(&self) -> usize {
        self.lr.cols
    }

    pub fn nonterminals(&self) -> usize {
        self.lr.node_of.len()
    }

    /// What a column accepts, which is what an error reports for it.
    pub fn term(&self, col: Col) -> ExpectedTerm<Ex, Pn> {
        if col.0 == self.lr.eof_col {
            return ExpectedTerm::Eof;
        }
        ExpectedTerm::Term(self.lr.terms[col.0 as usize].clone())
    }

    pub fn action(&self, state: usize, col: Col) -> Action {
        self.lr.actions[state * self.lr.cols + col.0 as usize]
    }

    pub fn goto(&self, state: usize, nt: Nt) -> Option<u32> {
        self.lr.gotos[state * self.lr.node_of.len() + nt.0 as usize]
    }

    pub fn rules(&self) -> usize {
        self.lr.rules.len()
    }

    pub fn rule_lhs(&self, rule: RuleId) -> Nt {
        Nt(self.lr.rules[rule.0 as usize].lhs)
    }

    pub fn rule_len(&self, rule: RuleId) -> usize {
        self.lr.rules[rule.0 as usize].syms.len()
    }

    pub fn rule_prod(&self, rule: RuleId) -> Option<&Pr> {
        self.lr.rules[rule.0 as usize].key.as_ref()
    }

    pub fn node(&self, nt: Nt) -> &Nd {
        &self.lr.node_of[nt.0 as usize]
    }

    /// A rule's symbols, as [`crate::tape::Tree::fold`] needs them.
    pub fn rule_syms(&self, rule: RuleId) -> Vec<RuleSym> {
        self.lr.rules[rule.0 as usize]
            .syms
            .iter()
            .map(|s| match s {
                LrSym::Nt(_) => RuleSym::Nt,
                LrSym::Term(t) => match self.lr.terms[*t as usize] {
                    Term::Exact(_) => RuleSym::Exact,
                    Term::Payload(_) => RuleSym::Payload,
                },
            })
            .collect()
    }

    /// The start nonterminal: what the augmented start rule is of.
    pub fn start(&self) -> Nt {
        match self.lr.rules[0].syms[..] {
            [LrSym::Nt(nt), ..] => Nt(nt),
            _ => unreachable!("the augmented start is the start rule"),
        }
    }

    /// Whether the rule is the augmented start, which is never reduced.
    pub fn rule_is_start(&self, rule: RuleId) -> bool {
        rule.0 == 0
    }

    /// The tables packed by rows: a state is its row of actions, low,
    /// and its row of gotos, from bit 16, each row there once — the
    /// states of canonical LR(1) differing in what they reduce on and
    /// little else. A state is then nothing but its two rows, and the
    /// walk keeps those and no number of it: an action or a goto says
    /// the rows of the state it leads to, the stack holds a state's row
    /// of gotos, which is all a reduction asks of what is under it, and
    /// an error is said by the row of actions it stopped in. So a step
    /// is two loads one after the other, the action and the goto, where
    /// a state's number would be looked up for its rows each time.
    ///
    /// `None` where a cell has no bits for the tables: more rows than
    /// fourteen bits, a rule longer than six of them, or more
    /// nonterminals or rules than a cell has bits for.
    pub fn rows(&self) -> Option<PackedRows> {
        let (states, cols, nts) = (self.states(), self.cols(), self.lr.node_of.len());
        fn rows(states: usize, width: usize, cell: &dyn Fn(usize, usize) -> u32) -> (Vec<u32>, Vec<usize>) {
            let mut seen: std::collections::BTreeMap<Vec<u32>, u32> = std::collections::BTreeMap::new();
            let (mut of_state, mut first) = (Vec::new(), Vec::new());
            for s in 0..states {
                let row: Vec<u32> = (0..width).map(|c| cell(s, c)).collect();
                let next = seen.len() as u32;
                let at = *seen.entry(row).or_insert_with(|| {
                    first.push(s);
                    next
                });
                of_state.push(at);
            }
            (of_state, first)
        }
        // The rows by what a cell is of: its kind and where it leads, the
        // rows it leads to filled in once both are numbered.
        let (action_row, action_first) = rows(states, cols, &|s, c| match self.action(s, Col(c as u32)) {
            Action::Error => 0,
            Action::Shift(next) => 1 | (next << 2),
            Action::Reduce(r) => 2 | (r << 2),
            Action::Accept => 3,
        });
        let (goto_row, goto_first) = rows(states, nts, &|s, nt| self.goto(s, Nt(nt as u32)).unwrap_or(u32::MAX));
        let longest = (0..self.rules()).map(|r| self.rule_len(RuleId(r as u16))).max().unwrap_or(0);
        if action_first.len() >= 1 << 14 || goto_first.len() >= 1 << 14 || longest >= 1 << 6 || nts >= 1 << 10 || self.rules() >= 1 << 14 {
            return None;
        }
        // Both rows of a state in one word: actions low, gotos high.
        let both = |state: u32| action_row[state as usize] | (goto_row[state as usize] << 16);
        let actions: Vec<u32> = action_first
            .iter()
            .flat_map(|&s| (0..cols).map(move |c| (s, c)))
            .map(|(s, c)| match self.action(s, Col(c as u32)) {
                Action::Error => 0,
                // Two bits of kind, then fourteen for each row.
                Action::Shift(next) => 1 | (action_row[next as usize] << 2) | (goto_row[next as usize] << 16),
                // Two bits of kind, the rule, how long it is, and whose it is.
                Action::Reduce(r) => {
                    let rule = RuleId(r as u16);
                    let lhs = if self.rule_is_start(rule) { 0 } else { self.rule_lhs(rule).0 };
                    2 | (r << 2) | ((self.rule_len(rule) as u32) << 16) | (lhs << 22)
                }
                Action::Accept => 3,
            })
            .collect();
        let gotos: Vec<u32> = goto_first
            .iter()
            .flat_map(|&s| (0..nts).map(move |nt| (s, nt)))
            .map(|(s, nt)| self.goto(s, Nt(nt as u32)).map_or(u32::MAX, both))
            .collect();
        Some(PackedRows { actions, gotos, initial: both(self.initial()), action_rows: action_first.len(), goto_rows: goto_first.len() })
    }
}

impl<Ex: Clone + std::fmt::Debug, Pn: Clone + std::fmt::Debug, Pr, Nd> LrPlan<'_, Ex, Pn, Pr, Nd> {
    /// A column as the dump writes it: the term said as the enum's own
/// Debug had it before one terminal enum folded into `ExpectedTerm` —
/// what the goldens were made of, so a table that did not move does not
/// move its golden.
    fn said(&self, col: Col) -> String {
        match self.term(col) {
            ExpectedTerm::Term(Term::Exact(e)) => format!("Exact({e:?})"),
            ExpectedTerm::Term(Term::Payload(p)) => format!("Payload({p:?})"),
            ExpectedTerm::Eof => "Eof".to_string(),
        }
    }

    /// One line per state, for `PARSO_DUMP=plan` and the goldens.
    pub fn dump(&self) -> String {
        use std::fmt::Write;
        let mut out = format!(
            "lr: {} states, {} rules, {} cols\n",
            self.states(),
            self.rules(),
            self.cols()
        );
        for s in 0..self.states() {
            write!(out, "{s}:").unwrap();
            for c in 0..self.cols() {
                match self.action(s, Col(c as u32)) {
                    Action::Error => {}
                    Action::Shift(n) => write!(out, " {}=s{n}", self.said(Col(c as u32))).unwrap(),
                    Action::Reduce(r) => write!(out, " {}=r{}", self.said(Col(c as u32)), r).unwrap(),
                    Action::Accept => write!(out, " {}=acc", self.said(Col(c as u32))).unwrap(),
                }
            }
            out.push('\n');
        }
        out
    }
}

impl<'a, Ex: Clone, Pn: Clone, Pr, Nd> LrPlan<'a, Ex, Pn, Pr, Nd> {
    /// The rule shapes a fold needs, borrowed from the tables. `syms`
    /// holds the storage, one `Vec` per rule: build it with
    /// [`LrPlan::rule_syms`].
    pub fn shapes<'s>(&self, syms: &'s [Vec<RuleSym>]) -> Vec<RuleShape<'s, Nd, Pr>>
    where
        'a: 's,
    {
        let lr: &'a Lr<Ex, Pn, Pr, Nd> = self.lr;
        lr.rules
            .iter()
            .zip(syms)
            .map(|(r, s)| RuleShape {
                node: if (r.lhs as usize) < lr.node_of.len() {
                    &lr.node_of[r.lhs as usize]
                } else {
                    // The augmented start has a synthetic left side and
                    // is never reduced, so its node is never read.
                    &lr.node_of[0]
                },
                prod: r.key.as_ref(),
                syms: s,
            })
            .collect()
    }
}

/// A terminal the parser could have accepted where it failed: one the
/// grammar names, or the end of the input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExpectedTerm<Ex, Pn> {
    Term(Term<Ex, Pn>),
    Eof,
}

/// LR(1) parse failure. `pos` is the offending token index —
/// `tokens.len()` when the input ended before the grammar was
/// satisfied — and `expected` is the exact set of continuations the
/// grammar admits there, read straight off the action-table row.
/// Free: no extra analysis, the table already knows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError<Ex, Pn> {
    pub pos: usize,
    pub expected: Vec<ExpectedTerm<Ex, Pn>>,
}

/// A rule in progress where a parse was refused: its nonterminal, the
/// token it started at, and the rule of it the parse was finished by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    pub nt: usize,
    pub pos: usize,
    pub rule: usize,
}

impl<Ex: std::fmt::Debug, Pn: std::fmt::Debug> std::fmt::Display for ParseError<Ex, Pn> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "parse error at token {}: expected ", self.pos)?;
        let parts: Vec<String> = self
            .expected
            .iter()
            .map(|t| match t {
                ExpectedTerm::Term(Term::Exact(e)) => format!("{e:?}"),
                ExpectedTerm::Term(Term::Payload(p)) => format!("{p:?}"),
                ExpectedTerm::Eof => "end of input".to_string(),
            })
            .collect();
        for (i, part) in parts.iter().enumerate() {
            if i > 0 {
                if i + 1 == parts.len() {
                    f.write_str(" or ")?;
                } else {
                    f.write_str(", ")?;
                }
            }
            f.write_str(part)?;
        }
        Ok(())
    }
}

impl<Ex: std::fmt::Debug, Pn: std::fmt::Debug> std::error::Error for ParseError<Ex, Pn> {}

/// Whether an error names a nonterminal of this name: a rule as
/// written, `expr`, or a tier of its precedence, `expr$lvl2`, which is
/// named as its rule; not a helper the grammar made of a `*`, `?` or
/// group, `expr$rep3`.
pub fn said_rule(name: &str) -> bool {
    name.split_once('$').is_none_or(|(_, tier)| tier.starts_with("lvl"))
}

/// The rule a nonterminal is of, by its name: a nonterminal a grammar
/// made of a rule, a tier or a helper, is named `rule$what`, as
/// `parso-dsl` lowers one, and is said as the rule.
pub fn rule_of(name: &str) -> &str {
    name.split_once('$').map_or(name, |(rule, _)| rule)
}

/// Whether the outermost frame, of the nonterminal `name` from the token
/// `pos`, is the input as a whole, which an error leaves unsaid: of the
/// start rule `start`, or a tier of it, from the first token.
pub fn whole(name: &str, pos: usize, start: &str) -> bool {
    pos == 0 && rule_of(name) == rule_of(start)
}

/// One step of tables, as [`Walk`] reads it: `S` is whatever names a
/// state.
#[derive(Clone, Copy, Debug)]
pub enum Step<S> {
    Shift(S),
    /// The rule reduced, how many states come off, and the nonterminal
    /// gone on by.
    Reduce { rule: RuleId, len: usize, nt: Nt },
    Accept,
    Error,
}

/// The hashing of the small keys a walk for an error keeps, a word at a
/// time (FxHash): the default's is the most of what the walk costs.
type Fx = std::hash::BuildHasherDefault<FxHasher>;

#[derive(Default)]
struct FxHasher(u64);

impl std::hash::Hasher for FxHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        bytes.iter().for_each(|&b| self.write_u64(b.into()));
    }

    fn write_u32(&mut self, n: u32) {
        self.write_u64(n.into());
    }

    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }

    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0.rotate_left(5) ^ n).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

/// What an error says, found by [`Walk::explain`]: the columns that
/// could have stood where it is, the rules said in place of some of
/// them, each with the columns it covers, and the rules in progress,
/// innermost first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Explained {
    pub expected: Vec<usize>,
    pub rules: Vec<(usize, Vec<usize>)>,
    pub frames: Vec<Frame>,
}

/// LR tables as a walk needs them, for what an error says.
pub trait Walk {
    type State: Copy + Eq + std::hash::Hash;
    fn initial(&self) -> Self::State;
    fn step(&self, state: Self::State, col: usize) -> Step<Self::State>;
    /// The state reached by `nt` over `under`.
    fn goto(&self, under: Self::State, nt: usize) -> Self::State;
    /// Whether `under` goes on by `nt`: whether `nt` can stand there.
    fn goes(&self, under: Self::State, nt: usize) -> bool;

    /// The columns the tables take after the first `pos` tokens, whose
    /// columns `col` gives, in order: what could have stood at `pos`.
    /// The tokens before `pos` must be ones the tables take.
    ///
    /// The tokens are walked again, a parse not having kept the stack
    /// it had when it first looked at the one it refused, and from there
    /// each column is tried: it is taken if the reductions it sets off
    /// end in its shift.
    fn expected(&self, cols: usize, pos: usize, col: impl Fn(usize) -> usize) -> Vec<usize> {
        match self.replay(pos, col) {
            Some(stack) => self.expected_over(cols, &stack.iter().map(|e| e.0).collect::<Vec<_>>()),
            None => Vec::new(),
        }
    }

    /// The states after the first `pos` tokens, whose columns `col`
    /// gives, have been shifted, each with the token its symbol starts
    /// at; `None` if the tables refuse one.
    fn replay(&self, pos: usize, col: impl Fn(usize) -> usize) -> Option<Vec<(Self::State, usize)>> {
        let mut stack = vec![(self.initial(), 0usize)];
        for i in 0..pos {
            let c = col(i);
            loop {
                let top = stack.last().expect("a state").0;
                match self.step(top, c) {
                    Step::Shift(next) => {
                        stack.push((next, i));
                        break;
                    }
                    Step::Reduce { len, nt, .. } => {
                        let start = if len == 0 { i } else { stack[stack.len() - len].1 };
                        stack.truncate(stack.len() - len);
                        stack.push((self.goto(stack.last().expect("a state").0, nt.0 as usize), start));
                    }
                    Step::Accept | Step::Error => return None,
                }
            }
        }
        Some(stack)
    }

    /// Where `col` comes to by the reductions it sets off over `stack`,
    /// which is left as it is: they take it down to `stack[..left]` and
    /// put `above` on that. Returned are the step it ends in, a shift,
    /// the end or a refusal, the state on top that steps so, and `left`.
    fn settle(&self, stack: &[Self::State], above: &mut Vec<Self::State>, col: usize) -> (Step<Self::State>, Self::State, usize) {
        let mut left = stack.len();
        above.clear();
        loop {
            let top = *above.last().unwrap_or(&stack[left - 1]);
            match self.step(top, col) {
                Step::Reduce { len, nt, .. } => {
                    let off = len.min(above.len());
                    above.truncate(above.len() - off);
                    left -= len - off;
                    let under = *above.last().unwrap_or(&stack[left - 1]);
                    above.push(self.goto(under, nt.0 as usize));
                }
                end => return (end, top, left),
            }
        }
    }

    /// What an error at `pos` says, of one walk of the tokens before it,
    /// whose columns `col` gives: the columns that could have stood
    /// there ([`Walk::expected`]), the rules said in place of some of
    /// them ([`Walk::expected_rules`], by `first` and `rank`) and the
    /// rules in progress ([`Walk::frames`]); `None` if the tables refuse
    /// a token before `pos`. Cold: asked only where an error is said.
    fn explain<F: AsRef<[u16]>>(&self, cols: usize, pos: usize, col: impl Fn(usize) -> usize, first: &[F], rank: &[u16]) -> Option<Explained> {
        let stack = self.replay(pos, col)?;
        let states: Vec<Self::State> = stack.iter().map(|e| e.0).collect();
        let expected = self.expected_over(cols, &states);
        let rules = self.expected_rules(&states, &expected, first, rank);
        Some(Explained { frames: self.frames(cols, &stack), expected, rules })
    }

    /// Of the columns `expected` that could stand over `stack`, those a
    /// rule stands for, each rule with the columns it covers: what an
    /// error names as `expr` and not as its tokens.
    ///
    /// A column is followed through the reductions it sets off to the
    /// state that shifts it. There a rule can stand if the state goes
    /// on by it, and it is said for its tokens if `first[rule]`, the
    /// columns it can begin with, two or more, are all columns that
    /// state shifts of `expected`. Of rules that cover the same, the
    /// one of most columns, then of least `rank` (the outermost by
    /// left corners) is said; a `rank` of `u16::MAX` is a rule never
    /// said, a helper the grammar made.
    fn expected_rules<F: AsRef<[u16]>>(&self, stack: &[Self::State], expected: &[usize], first: &[F], rank: &[u16]) -> Vec<(usize, Vec<usize>)> {
        // The state each column is shifted in, and the columns of each.
        let mut shifted_in: Vec<(Self::State, Vec<usize>)> = Vec::new();
        let mut above = Vec::new();
        for &c in expected {
            if let (Step::Shift(_), at, _) = self.settle(stack, &mut above, c) {
                match shifted_in.iter_mut().find(|(s, _)| *s == at) {
                    Some((_, cs)) => cs.push(c),
                    None => shifted_in.push((at, vec![c])),
                }
            }
        }
        let mut said = Vec::new();
        for (state, shifted) in shifted_in {
            let mut can: Vec<usize> = (0..first.len())
                .filter(|&nt| rank[nt] != u16::MAX && first[nt].as_ref().len() >= 2 && self.goes(state, nt))
                .filter(|&nt| first[nt].as_ref().iter().all(|&c| shifted.contains(&(c as usize))))
                .collect();
            can.sort_by_key(|&nt| (std::cmp::Reverse(first[nt].as_ref().len()), rank[nt], nt));
            let mut covered: Vec<usize> = Vec::new();
            for nt in can {
                let cs: Vec<usize> = first[nt].as_ref().iter().map(|&c| c as usize).collect();
                if cs.iter().any(|c| !covered.contains(c)) {
                    covered.extend(&cs);
                    said.push((nt, cs));
                }
            }
        }
        said
    }

    /// The rules in progress over `stack`, as [`Walk::replay`] leaves
    /// it, innermost first, each with the token it started at: what an
    /// error says it was parsing.
    ///
    /// The tables keep no items, so the parse is finished instead: the
    /// shortest way on to an accept, by fewest tokens shifted, found
    /// breadth first over the tables alone: a state that reduces alike
    /// whatever comes is reduced at once, and of two ways as deep into
    /// the stack as it was, as high above it and in the same state, the
    /// first is kept, for every way can be finished and the first is the
    /// shorter (16384 ways at most, else none is said). A column that
    /// the tables refuse once its reductions are made, or that leads to
    /// a way kept already, is passed by before its way is copied. Each
    /// reduction on that way of two symbols or more that takes in tokens
    /// both from before the error and from the way on is a rule those
    /// were in and had not finished.
    fn frames(&self, cols: usize, stack: &[(Self::State, usize)]) -> Vec<Frame> {
        // A way on: how much of the stack as it was is `left`, the states
        // above it, and the frames so far. Each state above says whether
        // it holds a token of the way on, and where it starts if it holds
        // one from before the error (a rule made again of those holds no
        // new token, and starts where they did). The frames are a chain in
        // `said`, each its frame and the one before, shared by the ways
        // that go on from it.
        #[derive(Clone)]
        struct Way<S> {
            left: usize,
            above: Vec<(S, bool, Option<usize>)>,
            frames: Option<usize>,
        }
        let said = std::cell::RefCell::new(Vec::<(Frame, Option<usize>)>::new());
        let reduce = |way: &mut Way<Self::State>, len: usize, nt: Nt, rule: RuleId| {
            let off = len.min(way.above.len());
            let cut = way.above.len() - off;
            let fresh = way.above[cut..].iter().any(|e| e.1);
            let start = if len > off {
                way.left -= len - off;
                Some(stack[way.left].1)
            } else {
                way.above.get(cut).and_then(|e| e.2)
            };
            way.above.truncate(cut);
            // A rule of old symbols and new is one the input was in and
            // had not finished; a rule of one symbol is only its child.
            if let (true, Some(at), true) = (fresh, start, len > 1) {
                let mut said = said.borrow_mut();
                if way.frames.is_none_or(|last| (said[last].0.nt, said[last].0.pos) != (nt.0 as usize, at)) {
                    said.push((Frame { nt: nt.0 as usize, pos: at, rule: rule.0 as usize }, way.frames));
                    way.frames = Some(said.len() - 1);
                }
            }
            let under = way.above.last().map_or(stack[way.left - 1].0, |e| e.0);
            way.above.push((self.goto(under, nt.0 as usize), fresh, start));
        };
        let top = |way: &Way<Self::State>| way.above.last().map_or(stack[way.left - 1].0, |e| e.0);
        // Of a state, the one reduction it makes whatever comes, if it is
        // so, and the columns it does not refuse; each found once.
        let mut known: std::collections::HashMap<Self::State, (Option<(usize, Nt, RuleId)>, std::rc::Rc<[usize]>), Fx> = Default::default();
        let mut of = |state: Self::State| {
            known
                .entry(state)
                .or_insert_with(|| {
                    let (mut one, mut many, mut live) = (None, false, Vec::new());
                    for c in 0..cols {
                        match self.step(state, c) {
                            Step::Error => continue,
                            Step::Reduce { len, nt, rule } if one.is_none_or(|(l, n, _)| (l, n) == (len, nt)) => {
                                one = one.or(Some((len, nt, rule)))
                            }
                            _ => many = true,
                        }
                        live.push(c);
                    }
                    (if many { None } else { one }, live.into())
                })
                .clone()
        };
        let unwind = |mut at: Option<usize>| {
            let said = said.borrow();
            let mut out = Vec::new();
            while let Some(i) = at {
                out.push(said[i].0);
                at = said[i].1;
            }
            out.reverse();
            out
        };
        const MOST: usize = 1 << 14;
        let mut seen: std::collections::HashSet<_, Fx> = [(stack.len(), 0, stack[stack.len() - 1].0)].into_iter().collect();
        let mut queue = std::collections::VecDeque::from([Way { left: stack.len(), above: Vec::new(), frames: None }]);
        // A way's states as one stack, and a column's reductions over it,
        // its shift and the reductions that follow it: what tells a column
        // refused, or its way one kept already, before the way is copied.
        let (mut states, mut over) = (Vec::new(), Vec::new());
        while let Some(from) = queue.pop_front() {
            states.clear();
            states.extend(stack[..from.left].iter().map(|e| e.0).chain(from.above.iter().map(|e| e.0)));
            for &c in of(top(&from)).1.iter() {
                match self.settle(&states, &mut over, c) {
                    (Step::Error, ..) => continue,
                    (Step::Shift(next), _, mut left) => {
                        over.push(next);
                        while let (Some((len, nt, _)), _) = of(*over.last().expect("a state")) {
                            let off = len.min(over.len());
                            over.truncate(over.len() - off);
                            left -= len - off;
                            let under = *over.last().unwrap_or(&states[left - 1]);
                            over.push(self.goto(under, nt.0 as usize));
                        }
                        let kept = left.min(from.left);
                        if seen.len() >= MOST || seen.contains(&(kept, left - kept + over.len(), *over.last().expect("a state"))) {
                            continue;
                        }
                    }
                    _ => {}
                }
                let mut way = from.clone();
                loop {
                    match self.step(top(&way), c) {
                        Step::Accept => return unwind(way.frames),
                        Step::Error => break,
                        Step::Reduce { len, nt, rule } => reduce(&mut way, len, nt, rule),
                        Step::Shift(next) => {
                            way.above.push((next, true, None));
                            while let (Some((len, nt, rule)), _) = of(top(&way)) {
                                reduce(&mut way, len, nt, rule);
                            }
                            let key = (way.left, way.above.len(), top(&way));
                            if seen.len() < MOST && seen.insert(key) {
                                queue.push_back(way);
                            }
                            break;
                        }
                    }
                }
            }
        }
        Vec::new()
    }

    /// The columns the tables take with `stack` the states a parse has
    /// once it has shifted a token, before it looks at the next: what
    /// [`Walk::expected`] asks after its replay, for a caller that has
    /// the stack.
    fn expected_over(&self, cols: usize, stack: &[Self::State]) -> Vec<usize> {
        let mut above = Vec::new();
        (0..cols).filter(|&c| matches!(self.settle(stack, &mut above, c).0, Step::Shift(_) | Step::Accept)).collect()
    }
}

impl<Ex, Pn, Pr, Nd> Walk for Lr<Ex, Pn, Pr, Nd> {
    type State = u32;

    fn initial(&self) -> u32 {
        self.initial
    }

    fn step(&self, state: u32, col: usize) -> Step<u32> {
        match self.actions[state as usize * self.cols + col] {
            Action::Shift(next) => Step::Shift(next),
            Action::Reduce(r) => {
                let rule = &self.rules[r as usize];
                Step::Reduce { rule: RuleId(r as u16), len: rule.syms.len(), nt: Nt(rule.lhs) }
            }
            Action::Accept => Step::Accept,
            Action::Error => Step::Error,
        }
    }

    fn goto(&self, under: u32, nt: usize) -> u32 {
        self.gotos[under as usize * self.node_of.len() + nt].expect("goto exists for reachable reduction")
    }

    fn goes(&self, under: u32, nt: usize) -> bool {
        self.gotos[under as usize * self.node_of.len() + nt].is_some()
    }
}

/// The tables as `grammar!` writes them out: a state is its row of
/// actions, low, and its row of gotos, from bit 16, each row there
/// once. A cell of `actions` is its kind in two bits, nothing, a shift,
/// a reduction, the end; a shift then has the state it leads to, and a
/// reduction its rule, from bit 16 how long it is and from bit 22 the
/// nonterminal. A cell of `gotos` is a state.
///
/// Built by [`LrPlan::rows`] and [`Rows::baked`]; the fields are the
/// rows' and no one else's.
#[derive(Clone, Copy)]
pub struct Rows<'a> {
    actions: &'a [u32],
    gotos: &'a [u32],
    cols: usize,
    nts: usize,
    initial: u32,
}

impl Rows<'_> {
    pub(crate) const ROW: u32 = 0x3FFF;

    /// A shift's cell or a state, as the two rows.
    #[inline(always)]
    pub(crate) fn state(cell: u32) -> u32 {
        (cell >> 2) & Self::ROW | (cell >> 16) << 16
    }

    /// The columns, the end-of-input's the last.
    pub(crate) fn cols(&self) -> usize {
        self.cols
    }
}

impl Rows<'static> {
    /// The tables of what was written out: the rows as statics and the
    /// word of the state they start in, as [`LrPlan::rows`] packed
    /// them. The rows' widths are their lengths over their counts —
    /// every row is as wide as the table — so the numbers the macro
    /// wrote beside the rows are all it needs to say.
    pub const fn baked(actions: &'static [u32], gotos: &'static [u32], initial: u32, action_rows: usize, goto_rows: usize) -> Self {
        Rows { actions, gotos, cols: actions.len() / action_rows, nts: gotos.len() / goto_rows, initial }
    }
}

/// The tables as `grammar!` writes them out, owned: each distinct row
/// of actions and of gotos once, and the word of the state they start
/// in. What [`LrPlan::rows`] packs and [`Rows::baked`] reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackedRows {
    pub actions: Vec<u32>,
    pub gotos: Vec<u32>,
    pub initial: u32,
    /// How many rows of actions there are, each `cols` wide.
    pub action_rows: usize,
    /// How many rows of gotos there are, each `nts` wide.
    pub goto_rows: usize,
}

impl Walk for Rows<'_> {
    type State = u32;

    fn initial(&self) -> u32 {
        self.initial
    }

    fn step(&self, state: u32, col: usize) -> Step<u32> {
        let cell = self.actions[(state & Self::ROW) as usize * self.cols + col];
        match cell & 3 {
            1 => Step::Shift(Self::state(cell)),
            2 => Step::Reduce { rule: RuleId(((cell >> 2) & Self::ROW) as u16), len: ((cell >> 16) & 0x3F) as usize, nt: Nt(cell >> 22) },
            3 => Step::Accept,
            _ => Step::Error,
        }
    }

    fn goto(&self, under: u32, nt: usize) -> u32 {
        self.gotos[(under >> 16) as usize * self.nts + nt]
    }

    fn goes(&self, under: u32, nt: usize) -> bool {
        self.gotos[(under >> 16) as usize * self.nts + nt] != u32::MAX
    }
}

/// A grammar lowered to dense indices, with its nullable and FIRST
/// facts — what both the LR(1) tables and the noncanonical unambiguity
/// test ([`crate::nu`]) walk. `start` is the start nonterminal's
/// index, what rule 0's one symbol is.
pub(crate) struct Lowered<Ex, Pn, Pr> {
    pub terms: Vec<Term<Ex, Pn>>,
    /// Rule 0 is the augmented start rule.
    pub rules: Vec<LrRule<Pr>>,
    pub n_nts: usize,
    /// The start nonterminal's index among `n_nts`.
    pub start: u32,
    /// The end-of-input column, one past the last terminal.
    pub eof_col: u32,
    pub nullable: Vec<bool>,
    pub first: Vec<BTreeSet<u32>>,
}

/// Of each of `nts` nonterminals, whether it can be empty and the
/// columns it can begin with, by `rules`.
fn nullable_first<Pr>(rules: &[LrRule<Pr>], nts: usize) -> (Vec<bool>, Vec<BTreeSet<u32>>) {
    let mut nullable = vec![false; nts];
    let mut first: Vec<BTreeSet<u32>> = vec![BTreeSet::new(); nts];
    let mut changed = true;
    while changed {
        changed = false;
        for rule in rules {
            let lhs = rule.lhs as usize;
            let mut all = true;
            for sym in &rule.syms {
                match *sym {
                    LrSym::Term(t) => {
                        changed |= first[lhs].insert(t);
                        all = false;
                    }
                    LrSym::Nt(n) if n as usize == lhs => all = nullable[lhs],
                    LrSym::Nt(n) => {
                        let [to, from] = first.get_disjoint_mut([lhs, n as usize]).expect("two nonterminals");
                        let before = to.len();
                        to.extend(from.iter().copied());
                        changed |= to.len() != before;
                        all = nullable[n as usize];
                    }
                }
                if !all {
                    break;
                }
            }
            if all && !nullable[lhs] {
                nullable[lhs] = true;
                changed = true;
            }
        }
    }
    (nullable, first)
}

impl<Ex, Pn, Pr> Lowered<Ex, Pn, Pr> {
    /// The columns `syms` can begin with, and whether they can be empty.
    pub(crate) fn first_of(&self, syms: &[LrSym]) -> (BTreeSet<u32>, bool) {
        let mut out = BTreeSet::new();
        for sym in syms {
            match *sym {
                LrSym::Term(t) => {
                    out.insert(t);
                    return (out, false);
                }
                LrSym::Nt(n) => {
                    out.extend(self.first[n as usize].iter().copied());
                    if !self.nullable[n as usize] {
                        return (out, false);
                    }
                }
            }
        }
        (out, true)
    }
}

pub(crate) fn lower<Ex, Pn, Nt, Pr, Nd>(
    checked: &Checked<'_, Ex, Pn, Nt, Pr, Nd>,
) -> Lowered<Ex, Pn, Pr>
where
    Ex: Ord + Clone,
    Pn: Ord + Clone,
    Nt: Ord + Clone,
    Pr: Ord + Clone,
    Nd: Ord + Clone,
{
    let (grammar, start) = (checked.grammar(), checked.start());
    // Nonterminal indices, sorted for determinism.
    let nts: Vec<Nt> = grammar.all_nts().into_iter().cloned().collect();
    let nt_idx: BTreeMap<&Nt, u32> = nts
        .iter()
        .enumerate()
        .map(|(i, nt)| (nt, i as u32))
        .collect();
    let n_nts = nts.len();

    // Terminal classes occurring in the grammar.
    let mut term_set: BTreeSet<Term<Ex, Pn>> = BTreeSet::new();
    for syms in grammar
        .nodes
        .values()
        .flat_map(|nts_of_node| nts_of_node.values())
        .flat_map(|prods| prods.values())
    {
        for sym in syms {
            match sym {
                Sym::Exact(e) => {
                    term_set.insert(Term::Exact(e.clone()));
                }
                Sym::Payload(p) => {
                    term_set.insert(Term::Payload(p.clone()));
                }
                Sym::NonTerm(_) => {}
            }
        }
    }
    let terms: Vec<Term<Ex, Pn>> = term_set.into_iter().collect();
    let term_idx: BTreeMap<&Term<Ex, Pn>, u32> = terms
        .iter()
        .enumerate()
        .map(|(i, t)| (t, i as u32))
        .collect();
    let eof_col = terms.len() as u32;

    // Rules. Rule 0 is the augmented start rule; its reduction is
    // reported as `Accept`, never taken as a normal reduce.
    let start = nt_idx[start];
    let mut rules: Vec<LrRule<Pr>> = vec![LrRule {
        lhs: n_nts as u32,
        key: None,
        syms: vec![LrSym::Nt(start)],
    }];
    for (nt, prods) in grammar
        .nodes
        .values()
        .flat_map(|nts_of_node| nts_of_node.iter())
    {
        for (key, syms) in prods {
            let mapped = syms
                .iter()
                .map(|sym| match sym {
                    Sym::Exact(e) => LrSym::Term(term_idx[&Term::Exact(e.clone())]),
                    Sym::Payload(p) => LrSym::Term(term_idx[&Term::Payload(p.clone())]),
                    Sym::NonTerm(n) => LrSym::Nt(nt_idx[n]),
                })
                .collect();
            rules.push(LrRule {
                lhs: nt_idx[nt],
                key: key.clone(),
                syms: mapped,
            });
        }
    }

    let (nullable, first) = nullable_first(&rules[1..], n_nts);

    Lowered {
        terms,
        rules,
        n_nts,
        start,
        eof_col,
        nullable,
        first,
    }
}

impl<Ex, Pn, Pr, Nd> Lr<Ex, Pn, Pr, Nd>
where
    Ex: Ord + Clone,
    Pn: Ord + Clone,
    Pr: Ord + Clone,
    Nd: Ord + Clone,
{
    /// Builds LR(1) tables, or `None` on any conflict of the canonical
    /// construction or size blow-up (the caller falls back to the
    /// span-forest engine). The states are the canonical ones merged
    /// by core where that is free of conflict.
    pub fn try_compile<Nt: Ord + Clone>(checked: &Checked<'_, Ex, Pn, Nt, Pr, Nd>) -> Option<Lr<Ex, Pn, Pr, Nd>> {
        Self::compile(checked).ok().map(|(lr, _)| lr)
    }

    /// [`Lr::try_compile`]'s tables and the number of canonical states
    /// they are merged from, or [`Lr::diagnose`]'s refusal: the
    /// construction run once for all three.
    pub fn compile<Nt: Ord + Clone>(
        checked: &Checked<'_, Ex, Pn, Nt, Pr, Nd>,
    ) -> Result<(Lr<Ex, Pn, Pr, Nd>, usize), Refusal<Ex, Pn, Nt>> {
        let (mut lr, cores, cert) = Self::canonical(checked)?;
        let canon_states = cores.len();
        let nts = lr.node_of.len();
        // Flatten rules and compute NULLABLE/FIRST fixpoints for verification.
        let mut rule_lhs = Vec::with_capacity(lr.rules.len());
        let mut rule_offsets = Vec::with_capacity(lr.rules.len() + 1);
        let mut rule_syms = Vec::new();
        for rule in &lr.rules {
            rule_lhs.push(rule.lhs);
            rule_offsets.push(rule_syms.len());
            for sym in &rule.syms {
                rule_syms.push(match *sym {
                    LrSym::Term(t) => t,
                    LrSym::Nt(nt) => (lr.cols as u32) + nt,
                });
            }
        }
        rule_offsets.push(rule_syms.len());
        let mut nullable = vec![false; nts];
        let mut nullable_rank = vec![0u32; nts];
        let mut round: u32 = 1;
        loop {
            let mut changed = false;
            for r in 1..lr.rules.len() {
                let lhs = rule_lhs[r] as usize;
                if !nullable[lhs]
                    && rule_syms[rule_offsets[r]..rule_offsets[r + 1]]
                        .iter()
                        .all(|&s| (s as usize) >= lr.cols && nullable[(s as usize) - lr.cols] && nullable_rank[(s as usize) - lr.cols] < round)
                {
                    nullable[lhs] = true;
                    nullable_rank[lhs] = round;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
            round += 1;
        }
        let mut first = vec![false; nts * lr.cols];
        let mut first_rank = vec![0u32; nts * lr.cols];
        let mut fround: u32 = 1;
        loop {
            let mut changed = false;
            for r in 1..lr.rules.len() {
                let lhs = rule_lhs[r] as usize;
                for &s in &rule_syms[rule_offsets[r]..rule_offsets[r + 1]] {
                    let su = s as usize;
                    if su < lr.cols {
                        if !first[lhs * lr.cols + su] {
                            first[lhs * lr.cols + su] = true;
                            first_rank[lhs * lr.cols + su] = fround;
                            changed = true;
                        }
                        break;
                    } else {
                        let b = su - lr.cols;
                        for t in 0..lr.cols {
                            if first[b * lr.cols + t] && first_rank[b * lr.cols + t] < fround && !first[lhs * lr.cols + t] {
                                first[lhs * lr.cols + t] = true;
                                first_rank[lhs * lr.cols + t] = fround;
                                changed = true;
                            }
                        }
                        if !nullable[b] {
                            break;
                        }
                    }
                }
            }
            if !changed {
                break;
            }
            fround += 1;
        }
        if !verify_nullable_first_cert(&rule_lhs, &rule_offsets, &rule_syms, lr.cols, nts, &nullable, &first)
            || !verify_nullable_first_least_cert(&rule_lhs, &rule_offsets, &rule_syms, lr.cols, nts, &nullable, &nullable_rank, &first, &first_rank)
        {
            return Err(Refusal::States(0));
        }
        // Validate the sparse canonical LR(1) item certificate without a dense item matrix.
        let n_items = rule_syms.len() + lr.rules.len();
        let words = lr.cols.div_ceil(64);
        let sn = match canon_states.checked_mul(n_items) {
            Some(v) => v,
            None => return Err(Refusal::States(0)),
        };
        let mut row_index = vec![u32::MAX; sn];
        for s in 0..canon_states {
            for kr in cert.row_offsets[s] as usize..cert.row_offsets[s + 1] as usize {
                row_index[s * n_items + cert.row_item_ids[kr] as usize] = kr as u32;
            }
        }
        if !verify_csr_row_index(&cert.row_offsets, &cert.row_item_ids, &row_index, canon_states, n_items) {
            return Err(Refusal::States(0));
        }
        let items = ItemSource::Csr {
            row_offsets: &cert.row_offsets,
            row_item_ids: &cert.row_item_ids,
            row_index: &row_index,
            row_la_words: &cert.row_la_words,
            words,
        };
        let canon_core_bits = if let Some(total_slots) = canon_states.checked_mul(n_items).and_then(|v| v.checked_mul(lr.cols)) {
            let n_core_words = sn / 64 + usize::from(sn % 64 != 0);
            let mut core_bits = vec![0u64; n_core_words];
            for s in 0..canon_states {
                for kr in cert.row_offsets[s] as usize..cert.row_offsets[s + 1] as usize {
                    let item_id = cert.row_item_ids[kr] as usize;
                    let cid = s * n_items + item_id;
                    core_bits[cid / 64] |= 1u64 << (cid % 64);
                }
            }
            if !verify_canon_core_bits(&items, &core_bits, canon_states, n_items, lr.cols) {
                return Err(Refusal::States(0));
            }
            if !verify_lr1_item_cert_bits(
                &items,
                &core_bits,
                &lr.actions,
                &lr.gotos,
                &rule_lhs,
                &rule_offsets,
                &rule_syms,
                &nullable,
                &first,
                canon_states,
                n_items,
                lr.cols,
                lr.eof_col as usize,
                nts,
                lr.initial,
            ) {
                return Err(Refusal::States(0));
            }
            // Safe bounds for compact 16-byte `ProvEntry` encoding:
            // `total_slots <= u32::MAX`, `rule, dot <= u16::MAX`, `rank < (1 << 30)`.
            if total_slots > u32::MAX as usize || lr.rules.len() > u16::MAX as usize {
                return Err(Refusal::States(0));
            }
            for r in 0..lr.rules.len() {
                if rule_offsets[r + 1] - rule_offsets[r] > u16::MAX as usize {
                    return Err(Refusal::States(0));
                }
            }
            if !verify_lr1_item_provenance_csr(
                &cert.row_offsets,
                &cert.row_item_ids,
                &cert.row_la_words,
                words,
                &cert.prov,
                &lr.actions,
                &lr.gotos,
                &rule_lhs,
                &rule_offsets,
                &rule_syms,
                &nullable,
                &first,
                canon_states,
                n_items,
                lr.cols,
                lr.eof_col as usize,
                nts,
                lr.initial,
            ) {
                return Err(Refusal::States(0));
            }
            if !verify_lr1_reverse_advance_bits(
                &items,
                &core_bits,
                &lr.actions,
                &lr.gotos,
                &rule_offsets,
                &rule_syms,
                canon_states,
                n_items,
                lr.cols,
                nts,
                rule_lhs.len(),
                lr.initial,
            ) {
                return Err(Refusal::States(0));
            }
            core_bits
        } else {
            return Err(Refusal::States(0));
        };
        let canon_actions = lr.actions.clone();
        let canon_gotos = lr.gotos.clone();
        let canon_initial = lr.initial;
        let nonempty_cores: Vec<Vec<(u32, u32)>> = cores
            .iter()
            .enumerate()
            .map(|(s, core)| {
                core.iter()
                    .copied()
                    .filter(|&(r, dot)| {
                        let item_id = rule_offsets[r as usize] + r as usize + dot as usize;
                        let cid = s * n_items + item_id;
                        (canon_core_bits[cid / 64] >> (cid % 64)) & 1 != 0
                    })
                    .collect()
            })
            .collect();
        let merge_map = lr.merge(&nonempty_cores);
        let merged_states = lr.actions.len() / lr.cols;
        let mut core_ids: BTreeMap<&[(u32, u32)], u32> = BTreeMap::new();
        let mut canon_core_id = Vec::with_capacity(nonempty_cores.len());
        for core in &nonempty_cores {
            let next_id = core_ids.len() as u32;
            let id = *core_ids.entry(core.as_slice()).or_insert(next_id);
            canon_core_id.push(id);
        }
        let mut merged_core_id = vec![u32::MAX; merged_states];
        for (cs, &ms) in merge_map.iter().enumerate() {
            if merged_core_id[ms as usize] == u32::MAX {
                merged_core_id[ms as usize] = canon_core_id[cs];
            }
        }
        let mn = merged_states * n_items;
        let mut merged_core_bits = vec![0u64; mn / 64 + usize::from(mn % 64 != 0)];
        for (cs, &ms) in merge_map.iter().enumerate() {
            let msu = ms as usize;
            for item_id in 0..n_items {
                let cid = cs * n_items + item_id;
                if (canon_core_bits[cid / 64] >> (cid % 64)) & 1 != 0 {
                    let mid = msu * n_items + item_id;
                    merged_core_bits[mid / 64] |= 1u64 << (mid % 64);
                }
            }
        }
        if !verify_lr_merge_cert(
            &canon_actions,
            &canon_gotos,
            &lr.actions,
            &lr.gotos,
            &merge_map,
            lr.cols,
            nts,
            canon_initial,
            lr.initial,
            merged_states,
        ) || !verify_lr_merge_exact_cert(
            &canon_actions,
            &canon_gotos,
            &lr.actions,
            &lr.gotos,
            &merge_map,
            &canon_core_id,
            &merged_core_id,
            lr.cols,
            nts,
            merged_states,
        ) || !verify_lr_merge_core_cert_bits(
            &items,
            &canon_core_bits,
            &merged_core_bits,
            &merge_map,
            &rule_offsets,
            &rule_syms,
            canon_states,
            merged_states,
            n_items,
            lr.cols,
            rule_lhs.len(),
        ) {
            return Err(Refusal::States(0));
        }
        let mut incoming_sym = vec![u32::MAX; merged_states];
        for s in 0..merged_states {
            for c in 0..lr.cols {
                if let Action::Shift(t) = lr.actions[s * lr.cols + c] {
                    incoming_sym[t as usize] = c as u32;
                }
            }
            for nt in 0..nts {
                if let Some(t) = lr.gotos[s * nts + nt] {
                    incoming_sym[t as usize] = (lr.cols + nt) as u32;
                }
            }
        }
        let start_nt = match lr.rules.first().and_then(|r| r.syms.first()) {
            Some(LrSym::Nt(nt)) => *nt,
            _ => return Err(Refusal::States(0)),
        };
        if !verify_lr_tables_cert(
            &lr.actions,
            &lr.gotos,
            &rule_lhs,
            &rule_offsets,
            &rule_syms,
            &incoming_sym,
            lr.cols,
            lr.eof_col as usize,
            nts,
            lr.initial,
            start_nt,
        ) {
            return Err(Refusal::States(0));
        }
        Ok((lr, cores.len()))
    }

    /// Why [`Lr::try_compile`] gives no tables, where it gives none:
    /// the conflict the construction stops at first, with what is read
    /// to reach it.
    pub fn diagnose<Nt: Ord + Clone>(checked: &Checked<'_, Ex, Pn, Nt, Pr, Nd>) -> Option<Refusal<Ex, Pn, Nt>> {
        Self::canonical(checked).err()
    }

    /// The canonical tables, a state an item set: what [`Lr::try_compile`]
    /// decides on and is held to.
    pub(crate) fn try_compile_canonical<Nt: Ord + Clone>(checked: &Checked<'_, Ex, Pn, Nt, Pr, Nd>) -> Option<Lr<Ex, Pn, Pr, Nd>> {
        Self::canonical(checked).ok().map(|(lr, _, _)| lr)
    }

    /// The tables over other names: the payload, production and node
    /// names mapped, every number and cell as it was. A handle holds
    /// its tables over owned names, of a grammar whose rows borrow.
    pub fn map_names<Pn2, Pr2, Nd2>(
        &self,
        pn: impl FnMut(&Pn) -> Pn2,
        pr: impl FnMut(&Pr) -> Pr2,
        mut nd: impl FnMut(&Nd) -> Nd2,
    ) -> Lr<Ex, Pn2, Pr2, Nd2>
    where
        Pn: Clone,
        Pr: Clone,
        Nd: Clone,
    {
        let Lr { terms, rules, node_of, cols, eof_col, actions, gotos, initial } = self;
        let mut map_pn = pn;
        let mut map_pr = pr;
        let terms: Vec<Term<Ex, Pn2>> = terms
            .iter()
            .map(|term| match term {
                Term::Exact(e) => Term::Exact(e.clone()),
                Term::Payload(p) => Term::Payload(map_pn(p)),
            })
            .collect();
        let rules: Vec<LrRule<Pr2>> = rules
            .iter()
            .map(|rule| LrRule { lhs: rule.lhs, key: rule.key.as_ref().map(&mut map_pr), syms: rule.syms.clone() })
            .collect();
        let node_of: Vec<Nd2> = node_of.iter().map(&mut nd).collect();
        Lr { terms, rules, node_of, cols: *cols, eof_col: *eof_col, actions: actions.clone(), gotos: gotos.clone(), initial: *initial }
    }
}

impl<'g, Ex, Pn, Nt, Pr, Nd> Checked<'g, Ex, Pn, Nt, Pr, Nd>
where
    Ex: Ord + Clone,
    Pn: Ord + Clone,
    Nt: Ord + Clone,
    Pr: Ord + Clone,
    Nd: Ord + Clone,
{
    /// The LR(1) tables, where the canonical construction gives them
    /// ([`Lr::try_compile`]): the states the canonical ones merged by
    /// core.
    pub fn lr(&self) -> Option<Lr<Ex, Pn, Pr, Nd>> {
        Lr::try_compile(self)
    }

    /// The canonical tables, a state an item set: what [`Checked::lr`]
    /// decides on and is held to.
    pub fn lr_canonical(&self) -> Option<Lr<Ex, Pn, Pr, Nd>> {
        Lr::try_compile_canonical(self)
    }

    /// Why [`Checked::lr`] gives no tables, where it gives none
    /// ([`Lr::diagnose`]): the conflict the construction stops at
    /// first, with what is read to reach it.
    pub fn diagnose(&self) -> Option<Refusal<Ex, Pn, Nt>> {
        Lr::diagnose(self)
    }
}

impl<Ex, Pn, Pr, Nd> Lr<Ex, Pn, Pr, Nd>
where
    Ex: Ord + Clone,
    Pn: Ord + Clone,
    Pr: Ord + Clone,
    Nd: Ord + Clone,
{
    /// The canonical tables and each state's core, its items without
    /// their lookaheads.
    #[allow(clippy::type_complexity)]
    fn canonical<Nt: Ord + Clone>(
        checked: &Checked<'_, Ex, Pn, Nt, Pr, Nd>,
    ) -> Result<(Lr<Ex, Pn, Pr, Nd>, Vec<Vec<(u32, u32)>>, LrCert), Refusal<Ex, Pn, Nt>> {
        let grammar = checked.grammar();
        let Lowered {
            terms,
            rules,
            n_nts,
            eof_col,
            nullable,
            first,
            ..
        } = lower(checked);
        // The nonterminals, each with its node, in the order the
        // indices number them (`all_nts` order: the names sorted).
        let mut with_node: Vec<(&Nt, &Nd)> = grammar
            .nodes
            .iter()
            .flat_map(|(nd, nts)| nts.keys().map(move |nt| (nt, nd)))
            .collect();
        with_node.sort_by_key(|(nt, _)| *nt);
        let node_of: Vec<Nd> = with_node.into_iter().map(|(_, nd)| nd.clone()).collect();
        let cols = terms.len() + 1;
        let mut item_offsets = Vec::with_capacity(rules.len() + 1);
        let mut n_items = 0usize;
        for rule in &rules {
            item_offsets.push(n_items);
            n_items += rule.syms.len() + 1;
        }
        item_offsets.push(n_items);

        // States via BFS. A state is its kernel, the items it was
        // reached with, each with the set of its lookaheads: the rest of
        // its items follow from those, so two states are one when their
        // kernels are.
        let words = cols.div_ceil(64);
        let rules_of: Vec<Vec<u32>> = {
            let mut of = vec![Vec::new(); n_nts + 1];
            for (r, rule) in rules.iter().enumerate() {
                of[rule.lhs as usize].push(r as u32);
            }
            of
        };
        // What can begin the rest of a rule after the symbol at the dot,
        // and whether that rest can be nothing.
        let after: Vec<Vec<(Set, bool)>> = rules
            .iter()
            .map(|rule| {
                (0..rule.syms.len())
                    .map(|dot| {
                        let mut begins = vec![0u64; words];
                        let mut nothing = true;
                        for sym in &rule.syms[dot + 1..] {
                            match sym {
                                LrSym::Term(t) => {
                                    begins[*t as usize / 64] |= 1 << (t % 64);
                                    nothing = false;
                                }
                                LrSym::Nt(n) => {
                                    for t in &first[*n as usize] {
                                        begins[*t as usize / 64] |= 1 << (t % 64);
                                    }
                                    nothing = nullable[*n as usize];
                                }
                            }
                            if !nothing {
                                break;
                            }
                        }
                        (begins, nothing)
                    })
                    .collect()
            })
            .collect();
        let mut eof = vec![0u64; words];
        eof[eof_col as usize / 64] |= 1 << (eof_col % 64);
        let mut states: Vec<Kernel> = vec![vec![((0, 0), eof)]];
        let mut state_prov: Vec<Vec<ProvEntry>> = vec![vec![ProvEntry {
            slot: eof_col as u32,
            parent_idx: 0,
            rank_kind: 0,
            rule_dot: 0,
        }]];
        let mut state_prov_parent: Vec<Vec<u32>> = vec![vec![0]];
        let mut next_rank = 1u32;
        // The state each was first reached from, and by which symbol.
        let mut reached: Vec<(u32, LrSym)> = vec![(0, LrSym::Nt(0))];
        // Said only where the construction stops: the two moves of
        // `state` on `la`, and the symbols read to it.
        let conflict = |reached: &[(u32, LrSym)], state: usize, la: usize, moves: [Action; 2]| {
            let nts: Vec<Nt> = grammar.all_nts().into_iter().cloned().collect();
            let sym = |sym: &LrSym| match sym {
                LrSym::Term(t) => match &terms[*t as usize] {
                    Term::Exact(e) => Sym::Exact(e.clone()),
                    Term::Payload(p) => Sym::Payload(p.clone()),
                },
                LrSym::Nt(n) => Sym::NonTerm(nts[*n as usize].clone()),
            };
            let mut prefix = Vec::new();
            let mut at = state;
            while at != 0 {
                let (from, by) = &reached[at];
                prefix.push(sym(by));
                at = *from as usize;
            }
            prefix.reverse();
            let lookahead = match terms.get(la) {
                Some(term) => ExpectedTerm::Term(term.clone()),
                None => ExpectedTerm::Eof,
            };
            let moves = moves.map(|action| match action {
                Action::Reduce(r) => {
                    let rule = &rules[r as usize];
                    Move::Reduce { lhs: nts[rule.lhs as usize].clone(), rhs: rule.syms.iter().map(sym).collect() }
                }
                Action::Accept => Move::Accept,
                _ => Move::Shift,
            });
            Refusal::Conflict(Conflict { prefix, lookahead, moves })
        };
        let mut state_idx: BTreeMap<Kernel, u32> = BTreeMap::from_iter([(states[0].clone(), 0u32)]);
        let mut action_rows: Vec<Vec<Action>> = Vec::new();
        let mut goto_rows: Vec<Vec<Option<u32>>> = Vec::new();
        let mut row_offsets = vec![0u32];
        let mut row_item_ids = Vec::new();
        let mut row_la_words = Vec::new();
        let mut cursor = 0usize;
        // The items a kernel brings in, a rule at its start: its lookaheads.
        let mut begun: Vec<Set> = vec![vec![0u64; words]; rules.len()];
        let mut is_begun = vec![false; rules.len()];
        while cursor < states.len() {
            // A state costs the words its kernel and its rows hold, and
            // each step of its closure one, from an enclosing budget.
            if states.len() > STATE_LIMIT || !crate::re::spend((states[cursor].len() * (words + 2) + cols + n_nts) as u64) {
                return Err(Refusal::States(states.len()));
            }
            let mut touched: Vec<u32> = Vec::new();
            // An item before a nonterminal gives that one's rules what
            // can follow it; a rule given more gives on in turn.
            let mut work: Vec<(u32, u32, Set, Vec<u32>)> = Vec::new();
            let mut wi = 0usize;
            while wi < state_prov[cursor].len() {
                let rd = state_prov[cursor][wi].rule_dot;
                let r = (rd >> 16) as usize;
                let dot = (rd & 0xFFFF) as usize;
                let mut set = vec![0u64; words];
                let mut parents = vec![0u32; cols];
                while wi < state_prov[cursor].len() && state_prov[cursor][wi].rule_dot == rd {
                    let la = state_prov[cursor][wi].slot as usize % cols;
                    set[la / 64] |= 1u64 << (la % 64);
                    parents[la] = wi as u32;
                    wi += 1;
                }
                work.push((r as u32, dot as u32, set, parents));
            }
            while let Some((r, dot, set, parents)) = work.pop() {
                if !crate::re::spend(1) {
                    return Err(Refusal::States(states.len()));
                }
                let Some(LrSym::Nt(n)) = rules[r as usize].syms.get(dot as usize) else {
                    continue;
                };
                let (begins, nothing) = &after[r as usize][dot as usize];
                let Some(first_parent) = (0..cols).find(|&la| set[la / 64] & (1u64 << (la % 64)) != 0) else {
                    continue;
                };
                for &ri in &rules_of[*n as usize] {
                    let into = &mut begun[ri as usize];
                    let mut more = vec![0u64; words];
                    let mut any = false;
                    for w in 0..words {
                        let give = begins[w] | if *nothing { set[w] } else { 0 };
                        more[w] = give & !into[w];
                        into[w] |= give;
                        any |= more[w] != 0;
                    }
                    if !is_begun[ri as usize] {
                        is_begun[ri as usize] = true;
                        touched.push(ri);
                    }
                    if any {
                        let mut more_parents = vec![0u32; cols];
                        for la in 0..cols {
                            if more[la / 64] & (1u64 << (la % 64)) != 0 {
                                let parent_la = if begins[la / 64] & (1u64 << (la % 64)) != 0 {
                                    first_parent
                                } else {
                                    la
                                };
                                if next_rank >= (1u32 << 30) {
                                    return Err(Refusal::States(states.len()));
                                }
                                let slot = (cursor * n_items + item_offsets[ri as usize]) * cols + la;
                                let parent_idx = parents[parent_la];
                                let rank_kind = (next_rank << 2) | 2u32;
                                next_rank += 1;
                                state_prov[cursor].push(ProvEntry {
                                    slot: slot as u32,
                                    parent_idx,
                                    rank_kind,
                                    rule_dot: (ri as u32) << 16,
                                });
                                state_prov_parent[cursor].push(cursor as u32);
                                more_parents[la] = state_prov[cursor].len() as u32 - 1;
                            }
                        }
                        work.push((ri, 0, more, more_parents));
                    }
                }
            }
            if !crate::re::spend(state_prov[cursor].len() as u64) {
                return Err(Refusal::States(states.len()));
            }
            touched.sort_unstable();
            let mut closed_for_state: Vec<(u32, u32, Set)> =
                states[cursor].iter().map(|((r, dot), set)| (*r, *dot, set.clone())).collect();
            for &ri in &touched {
                closed_for_state.push((ri, 0, begun[ri as usize].clone()));
            }
            closed_for_state.sort_unstable_by_key(|&(r, dot, _)| item_offsets[r as usize] + dot as usize);
            for &(r, dot, ref set) in &closed_for_state {
                if set.iter().all(|&w| w == 0) {
                    continue;
                }
                row_item_ids.push((item_offsets[r as usize] + dot as usize) as u32);
                row_la_words.extend_from_slice(set);
            }
            if row_item_ids.len() > u32::MAX as usize {
                return Err(Refusal::States(states.len()));
            }
            row_offsets.push(row_item_ids.len() as u32);
            let mut order: Vec<usize> = (0..state_prov[cursor].len()).collect();
            order.sort_unstable_by_key(|&i| state_prov[cursor][i].slot);
            let mut inverse = vec![0u32; order.len()];
            for (new, &old) in order.iter().enumerate() {
                inverse[old] = new as u32;
            }
            let old_prov = std::mem::take(&mut state_prov[cursor]);
            let old_parent = std::mem::take(&mut state_prov_parent[cursor]);
            for old in order {
                let mut e = old_prov[old];
                if e.rank_kind & 3u32 == 2u32 {
                    e.parent_idx = inverse[e.parent_idx as usize];
                }
                state_prov[cursor].push(e);
                state_prov_parent[cursor].push(old_parent[old]);
            }
            let mut row = vec![Action::Error; cols];
            let mut grows = vec![None; n_nts];
            let mut by_sym: BTreeMap<LrSym, Kernel> = BTreeMap::new();
            let kernel = states[cursor].iter().map(|((r, dot), set)| (*r, *dot, set));
            let brought = touched.iter().map(|&r| (r, 0, &begun[r as usize]));
            for (r, dot, set) in kernel.chain(brought) {
                match rules[r as usize].syms.get(dot as usize) {
                    Some(sym) => by_sym.entry(sym.clone()).or_default().push(((r, dot + 1), set.clone())),
                    None => {
                        let action = if r == 0 { Action::Accept } else { Action::Reduce(r) };
                        for la in (0..cols).filter(|la| set[la / 64] >> (la % 64) & 1 == 1) {
                            let cell = &mut row[la];
                            if *cell != Action::Error && *cell != action {
                                return Err(conflict(&reached, cursor, la, [*cell, action]));
                            }
                            *cell = action;
                        }
                    }
                }
            }
            for r in touched {
                begun[r as usize].fill(0);
                is_begun[r as usize] = false;
            }
            for (sym, mut advanced) in by_sym {
                // An item is in a state once: by the kernel or brought
                // in, never both, the dot being past the start in one
                // and at it in the other.
                advanced.sort_unstable();
                let target = match state_idx.get(&advanced) {
                    Some(&t) => t,
                    None => {
                        let t = states.len() as u32;
                        reached.push((cursor as u32, sym.clone()));
                        let mut prov = Vec::new();
                        let mut parents = Vec::new();
                        for ((r, dot), set) in &advanced {
                            for la in 0..cols {
                                if set[la / 64] & (1u64 << (la % 64)) == 0 {
                                    continue;
                                }
                                if next_rank >= (1u32 << 30) {
                                    return Err(Refusal::States(states.len()));
                                }
                                let source_slot = (cursor * n_items + item_offsets[*r as usize] + *dot as usize - 1) * cols + la;
                                let parent_idx = match state_prov[cursor].binary_search_by_key(&(source_slot as u32), |e| e.slot) {
                                    Ok(i) => i as u32,
                                    Err(_) => return Err(Refusal::States(states.len())),
                                };
                                let slot = (t as usize * n_items + item_offsets[*r as usize] + *dot as usize) * cols + la;
                                prov.push(ProvEntry {
                                    slot: slot as u32,
                                    parent_idx,
                                    rank_kind: (next_rank << 2) | 1u32,
                                    rule_dot: (*r << 16) | *dot,
                                });
                                parents.push(cursor as u32);
                                next_rank += 1;
                            }
                        }
                        state_prov.push(prov);
                        state_prov_parent.push(parents);
                        states.push(advanced.clone());
                        state_idx.insert(advanced, t);
                        t
                    }
                };
                match sym {
                    LrSym::Term(t) => {
                        let cell = &mut row[t as usize];
                        if matches!(cell, Action::Error) {
                            *cell = Action::Shift(target);
                        } else if *cell != Action::Shift(target) {
                            return Err(conflict(&reached, cursor, t as usize, [*cell, Action::Shift(target)]));
                        }
                    }
                    LrSym::Nt(n) => {
                        grows[n as usize] = Some(target);
                    }
                }
            }
            action_rows.push(row);
            goto_rows.push(grows);
            cursor += 1;
        }

        // A state's core is its kernel without the lookaheads: the items
        // brought in follow from it.
        let cores = states.iter().map(|kernel| kernel.iter().map(|(item, _)| *item).collect()).collect();
        let lr = Lr {
            terms,
            rules,
            node_of,
            cols,
            eof_col,
            actions: action_rows.into_iter().flatten().collect(),
            gotos: goto_rows.into_iter().flatten().collect(),
            initial: 0,
        };
        let mut state_offsets = Vec::with_capacity(state_prov.len() + 1);
        state_offsets.push(0usize);
        for entries in &state_prov {
            state_offsets.push(state_offsets[state_offsets.len() - 1] + entries.len());
        }
        let mut prov = Vec::with_capacity(state_offsets[state_offsets.len() - 1]);
        for s in 0..state_prov.len() {
            for i in 0..state_prov[s].len() {
                let mut e = state_prov[s][i];
                if e.rank_kind & 3u32 != 0u32 {
                    let ps = state_prov_parent[s][i] as usize;
                    let parent = state_offsets[ps] + e.parent_idx as usize;
                    if parent > u32::MAX as usize {
                        return Err(Refusal::States(states.len()));
                    }
                    e.parent_idx = parent as u32;
                }
                prov.push(e);
            }
        }
        Ok((lr, cores, LrCert { row_offsets, row_item_ids, row_la_words, prov }))
    }

    /// Makes states of one core one state wherever no conflict comes of
    /// it. Two states merged, the states they lead to by each symbol
    /// are merged too, those having one core as well; if any state so
    /// made would reduce by two rules on one terminal, none of it is
    /// done. A state keeps the least number among those it was made
    /// of, so tables with nothing to merge are left as they are.
    fn merge(&mut self, cores: &[Vec<(u32, u32)>]) -> Vec<u32> {
        let (n, cols, nts) = (cores.len(), self.cols, self.node_of.len());
        let mut groups: BTreeMap<&[(u32, u32)], Vec<u32>> = BTreeMap::new();
        for (s, core) in cores.iter().enumerate() {
            groups.entry(core).or_default().push(s as u32);
        }
        if groups.len() == n {
            return (0..n as u32).collect();
        }
        // A class is named by its least state, whose shifts and gotos
        // stand for the class's; what it reduces by is the union.
        let mut class: Vec<u32> = (0..n as u32).collect();
        let mut reduces: Vec<Vec<Action>> = (0..n)
            .map(|s| {
                self.actions[s * cols..(s + 1) * cols]
                    .iter()
                    .map(|a| if matches!(a, Action::Shift(_)) { Action::Error } else { *a })
                    .collect()
            })
            .collect();
        fn find(class: &[u32], mut s: u32) -> u32 {
            while class[s as usize] != s {
                s = class[s as usize];
            }
            s
        }
        for group in groups.values() {
            let mut kept: Vec<u32> = Vec::new();
            for &s in group {
                let s = find(&class, s);
                if kept.contains(&s) {
                    continue;
                }
                let mut merged = false;
                for &into in &kept {
                    let into = find(&class, into);
                    if into == s {
                        merged = true;
                        break;
                    }
                    // What was changed, to put back if a conflict is met.
                    let mut undo: Vec<(u32, Vec<Action>)> = Vec::new();
                    let mut work = vec![(into, s)];
                    let mut clean = true;
                    'pairs: while let Some((a, b)) = work.pop() {
                        let (a, b) = (find(&class, a), find(&class, b));
                        if a == b {
                            continue;
                        }
                        let (a, b) = (a.min(b), a.max(b));
                        let mut row = reduces[a as usize].clone();
                        for (cell, other) in row.iter_mut().zip(&reduces[b as usize]) {
                            if *cell == Action::Error {
                                *cell = *other;
                            } else if *other != Action::Error && cell != other {
                                clean = false;
                                break 'pairs;
                            }
                        }
                        undo.push((b, std::mem::replace(&mut reduces[a as usize], row)));
                        class[b as usize] = a;
                        for c in 0..cols {
                            if let (Action::Shift(x), Action::Shift(y)) =
                                (self.actions[a as usize * cols + c], self.actions[b as usize * cols + c])
                            {
                                work.push((x, y));
                            }
                        }
                        for nt in 0..nts {
                            if let (Some(x), Some(y)) = (self.gotos[a as usize * nts + nt], self.gotos[b as usize * nts + nt]) {
                                work.push((x, y));
                            }
                        }
                    }
                    if clean {
                        merged = true;
                        break;
                    }
                    for (b, row) in undo.into_iter().rev() {
                        let a = class[b as usize];
                        class[b as usize] = b;
                        reduces[a as usize] = row;
                    }
                }
                if !merged {
                    kept.push(s);
                }
            }
        }
        // The classes in the order of their least states.
        let mut number = vec![u32::MAX; n];
        let mut count = 0u32;
        for s in 0..n {
            if class[s] == s as u32 {
                number[s] = count;
                count += 1;
            }
        }
        let of = |s: u32| number[find(&class, s) as usize];
        let (mut actions, mut gotos) = (Vec::new(), Vec::new());
        for s in (0..n).filter(|&s| class[s] == s as u32) {
            for c in 0..cols {
                actions.push(match self.actions[s * cols + c] {
                    Action::Shift(next) => Action::Shift(of(next)),
                    _ => reduces[s][c],
                });
            }
            gotos.extend(self.gotos[s * nts..(s + 1) * nts].iter().map(|g| g.map(of)));
        }
        let merge_map: Vec<u32> = (0..n as u32).map(of).collect();
        self.initial = of(self.initial);
        self.actions = actions;
        self.gotos = gotos;
        merge_map
    }

    /// Builds a minimal verified [`ParseIr`] rooted at `entry_nt` with
    /// initial lookahead set `accept_cols`, preserving the grammar's original
    /// 1-based rule numbering, terminal columns, and nonterminal indices.
    pub(crate) fn subwalk_ir(&self, entry_nt: u32, accept_cols: &BTreeSet<u32>) -> Option<crate::ir_walk::ParseIr> {
        self.subwalk_ir_without_units(entry_nt, accept_cols, |_| false)
    }

    /// Builds a minimal verified [`ParseIr`] rooted at `entry_nt` with
    /// initial lookahead set `accept_cols`, optionally stripping unit rules
    /// matching `unit` (via [`Lr::without_units`]) before lowering to `ParseIr`.
    pub(crate) fn subwalk_ir_without_units(
        &self,
        entry_nt: u32,
        accept_cols: &BTreeSet<u32>,
        unit: impl Fn(Option<&Pr>) -> bool,
    ) -> Option<crate::ir_walk::ParseIr> {
        let n_nts = self.node_of.len();
        if (entry_nt as usize) >= n_nts || accept_cols.is_empty() {
            return None;
        }
        // Fast path: if this subwalk matches the whole grammar's start and EOF.
        if self.rules.first().is_some_and(|r| r.syms.as_slice() == [LrSym::Nt(entry_nt)])
            && accept_cols.len() == 1
            && accept_cols.contains(&self.eof_col)
        {
            let pir = crate::ir_walk::ParseIr::of(self)?;
            pir.verify().ok()?;
            return Some(pir);
        }

        let mut rules = self.rules.clone();
        rules[0] = LrRule {
            lhs: n_nts as u32,
            key: None,
            syms: vec![LrSym::Nt(entry_nt)],
        };
        let (nullable, first) = nullable_first(&rules[1..], n_nts);
        let cols = self.cols;
        let words = cols.div_ceil(64);
        let rules_of: Vec<Vec<u32>> = {
            let mut of = vec![Vec::new(); n_nts + 1];
            for (r, rule) in rules.iter().enumerate() {
                of[rule.lhs as usize].push(r as u32);
            }
            of
        };
        let after: Vec<Vec<(Set, bool)>> = rules
            .iter()
            .map(|rule| {
                (0..rule.syms.len())
                    .map(|dot| {
                        let mut begins = vec![0u64; words];
                        let mut nothing = true;
                        for sym in &rule.syms[dot + 1..] {
                            match sym {
                                LrSym::Term(t) => {
                                    begins[*t as usize / 64] |= 1 << (t % 64);
                                    nothing = false;
                                }
                                LrSym::Nt(n) => {
                                    for t in &first[*n as usize] {
                                        begins[*t as usize / 64] |= 1 << (t % 64);
                                    }
                                    nothing = nullable[*n as usize];
                                }
                            }
                            if !nothing {
                                break;
                            }
                        }
                        (begins, nothing)
                    })
                    .collect()
            })
            .collect();

        let mut accept_set = vec![0u64; words];
        for &c in accept_cols {
            if c > self.eof_col {
                return None;
            }
            accept_set[c as usize / 64] |= 1 << (c % 64);
        }

        let mut states: Vec<Kernel> = vec![vec![((0, 0), accept_set)]];
        let mut state_idx: BTreeMap<Kernel, u32> = BTreeMap::from_iter([(states[0].clone(), 0u32)]);
        let mut action_rows: Vec<Vec<Action>> = Vec::new();
        let mut goto_rows: Vec<Vec<Option<u32>>> = Vec::new();
        let mut begun: Vec<Set> = vec![vec![0u64; words]; rules.len()];
        let mut is_begun = vec![false; rules.len()];
        let mut cursor = 0usize;

        while cursor < states.len() {
            if states.len() > STATE_LIMIT || !crate::re::spend((states[cursor].len() * (words + 2) + cols + n_nts) as u64) {
                return None;
            }
            let mut touched: Vec<u32> = Vec::new();
            let mut work: Vec<(u32, u32, Set)> = states[cursor]
                .iter()
                .map(|&((r, dot), ref set)| (r, dot, set.clone()))
                .collect();
            while let Some((r, dot, set)) = work.pop() {
                if !crate::re::spend(1) {
                    return None;
                }
                let Some(LrSym::Nt(n)) = rules[r as usize].syms.get(dot as usize) else {
                    continue;
                };
                let (begins, nothing) = &after[r as usize][dot as usize];
                for &ri in &rules_of[*n as usize] {
                    let into = &mut begun[ri as usize];
                    let mut more = vec![0u64; words];
                    let mut any = false;
                    for w in 0..words {
                        let give = begins[w] | if *nothing { set[w] } else { 0 };
                        more[w] = give & !into[w];
                        into[w] |= give;
                        any |= more[w] != 0;
                    }
                    if !is_begun[ri as usize] {
                        is_begun[ri as usize] = true;
                        touched.push(ri);
                    }
                    if any {
                        work.push((ri, 0, more));
                    }
                }
            }

            let mut row = vec![Action::Error; cols];
            let mut grows = vec![None; n_nts];
            let mut by_sym: BTreeMap<LrSym, Kernel> = BTreeMap::new();
            let kernel = states[cursor].iter().map(|((r, dot), set)| (*r, *dot, set));
            let brought = touched.iter().map(|&r| (r, 0, &begun[r as usize]));
            for (r, dot, set) in kernel.chain(brought) {
                match rules[r as usize].syms.get(dot as usize) {
                    Some(sym) => by_sym.entry(sym.clone()).or_default().push(((r, dot + 1), set.clone())),
                    None => {
                        let action = if r == 0 { Action::Accept } else { Action::Reduce(r) };
                        for la in (0..cols).filter(|la| set[la / 64] >> (la % 64) & 1 == 1) {
                            let cell = &mut row[la];
                            if *cell != Action::Error && *cell != action {
                                return None;
                            }
                            *cell = action;
                        }
                    }
                }
            }
            for r in touched {
                begun[r as usize].fill(0);
                is_begun[r as usize] = false;
            }
            for (sym, mut advanced) in by_sym {
                advanced.sort_unstable();
                let target = match state_idx.get(&advanced) {
                    Some(&t) => t,
                    None => {
                        let t = states.len() as u32;
                        states.push(advanced.clone());
                        state_idx.insert(advanced, t);
                        t
                    }
                };
                match sym {
                    LrSym::Term(t) => {
                        let cell = &mut row[t as usize];
                        if matches!(cell, Action::Error) {
                            *cell = Action::Shift(target);
                        } else if *cell != Action::Shift(target) {
                            return None;
                        }
                    }
                    LrSym::Nt(n) => {
                        grows[n as usize] = Some(target);
                    }
                }
            }
            action_rows.push(row);
            goto_rows.push(grows);
            cursor += 1;
        }

        let cores: Vec<Vec<(u32, u32)>> = states
            .iter()
            .map(|kernel| kernel.iter().map(|(item, _)| *item).collect())
            .collect();
        let mut sub_lr = Lr {
            terms: self.terms.clone(),
            rules,
            node_of: self.node_of.clone(),
            cols,
            eof_col: self.eof_col,
            actions: action_rows.into_iter().flatten().collect(),
            gotos: goto_rows.into_iter().flatten().collect(),
            initial: 0,
        };
        sub_lr.merge(&cores);
        let sub_lr = sub_lr.without_units(unit);
        let pir = crate::ir_walk::ParseIr::of(&sub_lr)?;
        pir.verify().ok()?;
        Some(pir)
    }

    /// Reconstructs a [`Lowered`] view of these LR tables' rules, terminals,
    /// and FIRST/NULLABLE sets, matching the tables' 1-based rule numbering.
    pub(crate) fn lowered_view(&self) -> Lowered<Ex, Pn, Pr> {
        let n_nts = self.node_of.len();
        let start = match self.rules.first().and_then(|r| r.syms.first()) {
            Some(&LrSym::Nt(s)) => s,
            _ => 0,
        };
        let (nullable, first) = nullable_first(&self.rules[1..], n_nts);
        Lowered {
            terms: self.terms.clone(),
            rules: self.rules.clone(),
            n_nts,
            start,
            eof_col: self.eof_col,
            nullable,
            first,
        }
    }

    /// The nonterminal node labels in index order.
    pub(crate) fn nodes(&self) -> &[Nd] {
        &self.node_of
    }

    /// The tables with the reductions by unit rules taken out: a rule
    /// of one nonterminal and nothing else, of those `unit` says make
    /// nothing, a tier's step to the next. Where a state reached by a
    /// nonterminal would reduce by such a rule, it does at once what the
    /// state the reduction leads to does, and so on down the chain; such
    /// a state stands for the states it acts as, and is left as it was
    /// if two of them go on by one nonterminal. The trees are the same
    /// but for those rules' nodes, and the errors are the same.
    pub fn without_units(self, unit: impl Fn(Option<&Pr>) -> bool) -> Self {
        let (cols, nts) = (self.cols, self.node_of.len());
        let is_unit: Vec<bool> = self
            .rules
            .iter()
            .enumerate()
            .map(|(r, rule)| r != 0 && matches!(rule.syms[..], [LrSym::Nt(_)]) && unit(rule.key.as_ref()))
            .collect();
        if !is_unit.contains(&true) {
            return self;
        }
        let action = |s: u32, c: usize| self.actions[s as usize * cols + c];
        let goto = |s: u32, nt: usize| self.gotos[s as usize * nts + nt];
        // A state of the new tables: which old state acts for each
        // terminal. An old state as it was acts for all of them.
        let plain = |s: u32| vec![s; cols];
        // The state reached from `under` by `nt`.
        let reached = |under: u32, nt: usize| -> Option<Vec<u32>> {
            let first = goto(under, nt)?;
            let mut acts = Vec::with_capacity(cols);
            for c in 0..cols {
                let (mut at, mut steps) = (first, 0);
                while let Action::Reduce(r) = action(at, c) {
                    if !is_unit[r as usize] {
                        break;
                    }
                    let (Some(next), true) = (goto(under, self.rules[r as usize].lhs as usize), steps <= nts) else {
                        return Some(plain(first));
                    };
                    at = next;
                    steps += 1;
                }
                acts.push(at);
            }
            // Each nonterminal is gone on by from one of them at most.
            for nt in 0..nts {
                let mut from = None;
                for &s in &acts {
                    if goto(s, nt).is_some() && from.replace(s).is_some_and(|other| other != s) {
                        return Some(plain(first));
                    }
                }
            }
            Some(acts)
        };
        let mut number: BTreeMap<Vec<u32>, u32> = BTreeMap::from([(plain(self.initial), 0)]);
        let mut states = vec![plain(self.initial)];
        let (mut actions, mut gotos) = (Vec::new(), Vec::new());
        let mut cursor = 0;
        while cursor < states.len() {
            let acts = states[cursor].clone();
            let mut intern = |key: Vec<u32>| {
                let next = states.len() as u32;
                *number.entry(key.clone()).or_insert_with(|| {
                    states.push(key);
                    next
                })
            };
            for (c, &s) in acts.iter().enumerate() {
                actions.push(match action(s, c) {
                    Action::Shift(next) => Action::Shift(intern(plain(next))),
                    other => other,
                });
            }
            for nt in 0..nts {
                let from = acts.iter().find(|&&s| goto(s, nt).is_some());
                gotos.push(from.and_then(|&s| reached(s, nt)).map(&mut intern));
            }
            cursor += 1;
        }
        Lr { actions, gotos, initial: 0, ..self }
    }

    /// What an error says of each nonterminal, for
    /// [`Walk::expected_rules`]: the columns it can begin with, and its
    /// rank, how many left corners down it is from a rule that is no
    /// other's left corner (`expr` 0, `term` 1, `atom` 2), `u16::MAX`
    /// where `said` is false, a rule never named.
    pub fn rule_facts(&self, said: impl Fn(&Nd) -> bool) -> (Vec<Vec<u16>>, Vec<u16>) {
        let nts = self.node_of.len();
        let (nullable, first) = nullable_first(&self.rules[1..], nts);
        // Left corners: `m` has `n` first in a rule, after what may be empty.
        let mut under: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); nts];
        let mut over = vec![false; nts];
        for rule in &self.rules[1..] {
            for sym in &rule.syms {
                let LrSym::Nt(n) = *sym else { break };
                if n != rule.lhs {
                    under[rule.lhs as usize].insert(n as usize);
                    over[n as usize] = true;
                }
                if !nullable[n as usize] {
                    break;
                }
            }
        }
        let mut rank = vec![u16::MAX - 1; nts];
        let mut queue: std::collections::VecDeque<usize> = (0..nts).filter(|&n| !over[n]).collect();
        for &n in &queue {
            rank[n] = 0;
        }
        while let Some(m) = queue.pop_front() {
            for &n in &under[m] {
                if rank[n] == u16::MAX - 1 {
                    rank[n] = rank[m] + 1;
                    queue.push_back(n);
                }
            }
        }
        for (n, r) in rank.iter_mut().enumerate() {
            if !said(&self.node_of[n]) {
                *r = u16::MAX;
            }
        }
        (first.into_iter().map(|set| set.into_iter().map(|t| t as u16).collect()).collect(), rank)
    }

    /// The tables as data, for emission and for `PARSO_DUMP`.
    pub fn plan(&self) -> LrPlan<'_, Ex, Pn, Pr, Nd> {
        LrPlan { lr: self }
    }

    /// The tables walked step by step, a column asked of each state as it
    /// stands: the walk every other walk is held to, the reference, run
    /// over the [`Walk`] the tables themselves are. The tokens are their
    /// columns, as [`LrPlan::term`] numbers them, one that is no
    /// terminal's being an error where it stands. `step` is told each
    /// token taken, `None` and its position, and each rule reduced by,
    /// `Some(rule)` and the position it ends at.
    fn steps(&self, cols: &[u32], mut step: impl FnMut(Option<RuleId>, usize)) -> Result<(), ParseError<Ex, Pn>> {
        let mut state_stack = Vec::with_capacity(64);
        state_stack.push(self.initial);
        let mut pos = 0usize;
        loop {
            let col = match cols.get(pos) {
                Some(&col) if col < self.eof_col => col,
                Some(_) => return Err(self.refused_at(cols, pos)),
                None => self.eof_col,
            };
            let state = *state_stack.last().expect("non-empty state stack");
            match self.step(state, col as usize) {
                Step::Error => return Err(self.refused_at(cols, pos)),
                Step::Shift(next) => {
                    state_stack.push(next);
                    step(None, pos);
                    pos += 1;
                }
                Step::Accept => return Ok(()),
                Step::Reduce { rule, len, nt } => {
                    step(Some(rule), pos);
                    state_stack.truncate(state_stack.len() - len);
                    let top = *state_stack.last().expect("non-empty state stack");
                    state_stack.push(self.goto(top, nt.0 as usize));
                }
            }
        }
    }

    /// The error of a walk at token `pos`, or at the end where it is
    /// `cols.len()`: what could have stood there, the tokens before it
    /// walked again, cold.
    #[cold]
    fn refused_at(&self, cols: &[u32], pos: usize) -> ParseError<Ex, Pn> {
        ParseError {
            pos,
            expected: self.expected(self.cols, pos, |i| cols[i] as usize).into_iter().map(|c| self.plan().term(Col(c as u32))).collect(),
        }
    }

    /// Each token's column, `u32::MAX` for one no terminal is.
    fn columns<Pl>(&self, convert: &impl Fn(&Pl) -> Pn, tokens: &[Tok<Ex, Pl>]) -> Vec<u32> {
        tokens
            .iter()
            .map(|token| match token {
                Tok::Exact(e) => self.classify_exact(e),
                Tok::Payload(pl) => self.classify_payload(&convert(pl)),
            }.unwrap_or(u32::MAX))
            .collect()
    }

    /// The reductions of `tokens`, appended to `tape`: the reference
    /// walk with no tree built, which the emitted `parse_kinds` and a
    /// handle's walk are held to.
    pub fn parse_tape<Pl>(
        &self,
        convert: &impl Fn(&Pl) -> Pn,
        tokens: &[Tok<Ex, Pl>],
        tape: &mut Vec<Reduction>,
    ) -> Result<(), ParseError<Ex, Pn>> {
        self.parse_cols(&self.columns(convert, tokens), tape)
    }

    /// [`Lr::parse_tape`] of tokens that are already their columns, as
    /// [`LrPlan::term`] numbers them: for a caller that keeps a table
    /// from its lexer's kinds to them. A column that is none of a
    /// terminal's is a token no rule takes, an error where it stands.
    pub fn parse_cols(&self, cols: &[u32], tape: &mut Vec<Reduction>) -> Result<(), ParseError<Ex, Pn>> {
        self.steps(cols, |rule, pos| {
            if let Some(rule) = rule {
                tape.push(Reduction { rule, end: pos as u32 });
            }
        })
    }

    /// The single AST if the input parses (an LR(1) table without
    /// conflicts admits exactly one parse), or the failure position
    /// with the exact expected-terminal set. The tree is built here, by
    /// the reference walk, and not folded from a tape: what
    /// [`crate::tape::Tree::fold`] is held to.
    pub fn parse<Pl: Clone>(
        &self,
        convert: &impl Fn(&Pl) -> Pn,
        tokens: &[Tok<Ex, Pl>],
    ) -> Result<Ast<Pl, Nd, Pr>, ParseError<Ex, Pn>> {
        let mut values: Vec<Option<Ast<Pl, Nd, Pr>>> = Vec::with_capacity(tokens.len() + 8);
        self.steps(&self.columns(convert, tokens), |rule, pos| {
            let Some(r) = rule else {
                values.push(match &tokens[pos] {
                    Tok::Exact(_) => None,
                    Tok::Payload(pl) => Some(Ast::Terminal(pl.clone())),
                });
                return;
            };
            let rule = &self.rules[r.0 as usize];
            let n = rule.syms.len();
            let base = values.len() - n;
            let mut children = Vec::with_capacity(n);
            for (i, sym) in rule.syms.iter().enumerate() {
                match sym {
                    LrSym::Term(t) => {
                        if matches!(self.terms[*t as usize], Term::Payload(_)) {
                            children.push(values[base + i].take().expect("payload terminal value"));
                        }
                    }
                    LrSym::Nt(_) => children.push(values[base + i].take().expect("nonterminal value")),
                }
            }
            let value = match &rule.key {
                Some(prod) => Ast::NonTerminal { node: self.node_of[rule.lhs as usize].clone(), prod: prod.clone(), children },
                None => {
                    // Transparent link: exactly one child.
                    debug_assert_eq!(children.len(), 1);
                    children.pop().expect("validated links carry exactly one nonterminal")
                }
            };
            values.truncate(base);
            values.push(Some(value));
        })?;
        Ok(values.pop().flatten().expect("start nonterminal value on accept"))
    }

    /// Terminal column of an exact token — compares by reference, no
    /// clone. `Term::Exact` sorts before `Term::Payload` (variant
    /// declaration order), which the comparators mirror.
    fn classify_exact(&self, e: &Ex) -> Option<u32> {
        self.terms
            .binary_search_by(|t| match t {
                Term::Exact(x) => x.cmp(e),
                Term::Payload(_) => Ordering::Greater,
            })
            .ok()
            .map(|i| i as u32)
    }

    fn classify_payload(&self, p: &Pn) -> Option<u32> {
        self.terms
            .binary_search_by(|t| match t {
                Term::Exact(_) => Ordering::Less,
                Term::Payload(x) => x.cmp(p),
            })
            .ok()
            .map(|i| i as u32)
    }
}

/// The tables as plain parts, every number as the tables have it: what a
/// macro writes out of the tables it built, and what a handle is made of
/// again with nothing built. No API.
#[doc(hidden)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LrParts<Ex, Pn, Pr, Nd> {
    /// Each column's terminal but the end of input's, which is last.
    pub terms: Vec<Term<Ex, Pn>>,
    /// Each rule's nonterminal, its production and its symbols, a
    /// terminal's column or, with `true`, a nonterminal's number.
    pub rules: Vec<(u32, Option<Pr>, Vec<(bool, u32)>)>,
    pub nodes: Vec<Nd>,
    pub cols: usize,
    pub actions: Vec<Action>,
    pub gotos: Vec<Option<u32>>,
    pub initial: u32,
}

#[doc(hidden)]
impl<Ex: Clone, Pn: Clone, Pr: Clone, Nd: Clone> Lr<Ex, Pn, Pr, Nd> {
    /// The tables as their parts.
    pub fn to_parts(&self) -> LrParts<Ex, Pn, Pr, Nd> {
        let rules = self
            .rules
            .iter()
            .map(|rule| {
                let syms = rule.syms.iter().map(|sym| match sym {
                    LrSym::Term(c) => (false, *c),
                    LrSym::Nt(nt) => (true, *nt),
                });
                (rule.lhs, rule.key.clone(), syms.collect())
            })
            .collect();
        let (actions, gotos) = (self.actions.clone(), self.gotos.clone());
        LrParts { terms: self.terms.clone(), rules, nodes: self.node_of.clone(), cols: self.cols, actions, gotos, initial: self.initial }
    }

    /// The tables of their parts, as [`Lr::to_parts`] gave them: taken
    /// as they are, nothing checked.
    pub fn from_parts(parts: LrParts<Ex, Pn, Pr, Nd>) -> Self {
        let LrParts { terms, rules, nodes, cols, actions, gotos, initial } = parts;
        let rules = rules
            .into_iter()
            .map(|(lhs, key, syms)| {
                let syms = syms.into_iter().map(|(nt, at)| if nt { LrSym::Nt(at) } else { LrSym::Term(at) });
                LrRule { lhs, key, syms: syms.collect() }
            })
            .collect();
        let eof_col = terms.len() as u32;
        Lr { terms, rules, node_of: nodes, cols, eof_col, actions, gotos, initial }
    }
}

#[cfg(test)]
mod cert_tests {
    use super::*;

    /// Minimal LR(1) grammar:
    ///   Rule 0 (augmented): S' -> S   (lhs=1, syms=[Nt(0)])
    ///   Rule 1:             S  -> a   (lhs=0, syms=[Term(0)])
    /// cols = 2 (0='a', 1=eof), nts = 1 (0='S'), n_states = 3:
    ///   s0 (initial): [S' -> . S, $], [S -> . a, $]  => Shift(s2) on 'a', Goto(s1) on S
    ///   s1:           [S' -> S ., $]                 => Accept on $
    ///   s2:           [S -> a ., $]                  => Reduce(1) on $
    #[test]
    fn lr_cert_validators_reject_mutated_certificates() {
        let cols = 2usize;
        let eof_col = 1usize;
        let nts = 1usize;
        let n_states = 3usize;
        let rule_lhs = [1u32, 0u32];
        let rule_offsets = [0usize, 1usize, 2usize];
        let rule_syms = [2u32, 0u32]; // Nt(0)=cols+0=2, Term(0)=0
        let n_items = rule_syms.len() + rule_lhs.len(); // 4: (0,0)=0, (0,1)=1, (1,0)=2, (1,1)=3

        let nullable = [false];
        let first = [true, false]; // FIRST(S) = {'a'}
        assert!(verify_nullable_first_cert(&rule_lhs, &rule_offsets, &rule_syms, cols, nts, &nullable, &first));

        // Bad FIRST: missing 'a' from FIRST(S)
        assert!(!verify_nullable_first_cert(&rule_lhs, &rule_offsets, &rule_syms, cols, nts, &nullable, &[false, false]));

        // Bad NULLABLE: rule S -> eps with nullable[S] = false
        assert!(!verify_nullable_first_cert(&[1, 0], &[0, 1, 1], &[2], cols, nts, &[false], &[false, false]));

        let actions = [
            Action::Shift(2), Action::Error,     // s0
            Action::Error,    Action::Accept,    // s1
            Action::Error,    Action::Reduce(1), // s2
        ];
        let gotos = [
            Some(1), // s0
            None,    // s1
            None,    // s2
        ];
        let mut items = vec![false; n_states * n_items * cols];
        // s0: (0,0) la=$, (1,0) la=$
        items[(0 * n_items + 0) * cols + 1] = true;
        items[(0 * n_items + 2) * cols + 1] = true;
        // s1: (0,1) la=$
        items[(1 * n_items + 1) * cols + 1] = true;
        // s2: (1,1) la=$
        items[(2 * n_items + 3) * cols + 1] = true;

        assert!(verify_lr1_item_cert(
            &items, &actions, &gotos, &rule_lhs, &rule_offsets, &rule_syms,
            &nullable, &first, n_states, n_items, cols, eof_col, nts, 0,
        ));

        // 1. Missing closure item [S -> . a, $] in s0
        let mut bad_items = items.clone();
        bad_items[(0 * n_items + 2) * cols + 1] = false;
        assert!(!verify_lr1_item_cert(
            &bad_items, &actions, &gotos, &rule_lhs, &rule_offsets, &rule_syms,
            &nullable, &first, n_states, n_items, cols, eof_col, nts, 0,
        ));

        // 2. Wrong lookahead propagation: remove [S -> a ., $] from s2
        let mut bad_items = items.clone();
        bad_items[(2 * n_items + 3) * cols + 1] = false;
        assert!(!verify_lr1_item_cert(
            &bad_items, &actions, &gotos, &rule_lhs, &rule_offsets, &rule_syms,
            &nullable, &first, n_states, n_items, cols, eof_col, nts, 0,
        ));

        // 3. Wrong shift target (s0 shifts to s1 instead of s2)
        let mut bad_actions = actions;
        bad_actions[0] = Action::Shift(1);
        assert!(!verify_lr1_item_cert(
            &items, &bad_actions, &gotos, &rule_lhs, &rule_offsets, &rule_syms,
            &nullable, &first, n_states, n_items, cols, eof_col, nts, 0,
        ));

        // 4. Wrong goto target (s0 gotos s2 instead of s1)
        let mut bad_gotos = gotos;
        bad_gotos[0] = Some(2);
        assert!(!verify_lr1_item_cert(
            &items, &actions, &bad_gotos, &rule_lhs, &rule_offsets, &rule_syms,
            &nullable, &first, n_states, n_items, cols, eof_col, nts, 0,
        ));

        // 5. Missing reduce (s2 on $ becomes Error)
        let mut bad_actions = actions;
        bad_actions[2 * cols + 1] = Action::Error;
        assert!(!verify_lr1_item_cert(
            &items, &bad_actions, &gotos, &rule_lhs, &rule_offsets, &rule_syms,
            &nullable, &first, n_states, n_items, cols, eof_col, nts, 0,
        ));

        // 6. Extra reduce (s2 on 'a' becomes Reduce(1) without item)
        let mut bad_actions = actions;
        bad_actions[2 * cols] = Action::Reduce(1);
        assert!(!verify_lr1_item_cert(
            &items, &bad_actions, &gotos, &rule_lhs, &rule_offsets, &rule_syms,
            &nullable, &first, n_states, n_items, cols, eof_col, nts, 0,
        ));

        // 7. Extra accept (s0 on $ becomes Accept without item)
        let mut bad_actions = actions;
        bad_actions[1] = Action::Accept;
        assert!(!verify_lr1_item_cert(
            &items, &bad_actions, &gotos, &rule_lhs, &rule_offsets, &rule_syms,
            &nullable, &first, n_states, n_items, cols, eof_col, nts, 0,
        ));

        // 8. Extra shift (s1 on 'a' becomes Shift(2) without an item expecting 'a')
        let mut bad_actions = actions;
        bad_actions[1 * cols] = Action::Shift(2);
        assert!(!verify_lr1_item_cert(
            &items, &bad_actions, &gotos, &rule_lhs, &rule_offsets, &rule_syms,
            &nullable, &first, n_states, n_items, cols, eof_col, nts, 0,
        ));

        // 9. Extra goto (s1 on S becomes Some(1) without an item expecting S)
        let mut bad_gotos = gotos;
        bad_gotos[1] = Some(1);
        assert!(!verify_lr1_item_cert(
            &items, &actions, &bad_gotos, &rule_lhs, &rule_offsets, &rule_syms,
            &nullable, &first, n_states, n_items, cols, eof_col, nts, 0,
        ));

        // 10. Bad merge mapping (maps s2 -> s1, losing Reduce(1))
        assert!(!verify_lr_merge_cert(
            &actions, &gotos, &actions, &gotos, &[0, 1, 1], cols, nts, 0, 0, n_states,
        ));

        // 11. Spurious nullable bit (S -> a is not nullable)
        assert!(!verify_nullable_first_least_cert(
            &rule_lhs, &rule_offsets, &rule_syms, cols, nts, &[true], &[1], &first, &[1, 0],
        ));

        // 12. Spurious FIRST bit (S -> a does not have eof in FIRST(S))
        assert!(!verify_nullable_first_least_cert(
            &rule_lhs, &rule_offsets, &rule_syms, cols, nts, &nullable, &[0], &[true, true], &[1, 1],
        ));

        // 13. Extra merged Reduce not backed by any canonical state in its class
        let mut extra_merged_actions = actions;
        extra_merged_actions[2 * cols] = Action::Reduce(1);
        assert!(!verify_lr_merge_exact_cert(
            &actions, &gotos, &extra_merged_actions, &gotos, &[0, 1, 2], &[0, 1, 2], &[0, 1, 2], cols, nts, n_states,
        ));

        // 14. Merging two canonical states with distinct cores
        assert!(!verify_lr_merge_exact_cert(
            &actions, &gotos, &actions, &gotos, &[0, 1, 1], &[0, 1, 2], &[0, 1, 2], cols, nts, n_states,
        ));

        // 15. Provenance: valid items pass; extra completed item or extra terminal item rejected
        let mut prov = vec![ItemProv::None; n_states * n_items * cols];
        let mut rank = vec![0u32; n_states * n_items * cols];
        prov[(0 * n_items + 0) * cols + 1] = ItemProv::Init;
        rank[(0 * n_items + 0) * cols + 1] = 0;
        prov[(0 * n_items + 2) * cols + 1] = ItemProv::Closure { parent_rule: 0, parent_dot: 0, parent_la: 1 };
        rank[(0 * n_items + 2) * cols + 1] = 1;
        prov[(1 * n_items + 1) * cols + 1] = ItemProv::Advance { prev_state: 0 };
        rank[(1 * n_items + 1) * cols + 1] = 1;
        prov[(2 * n_items + 3) * cols + 1] = ItemProv::Advance { prev_state: 0 };
        rank[(2 * n_items + 3) * cols + 1] = 2;
        assert!(verify_lr1_item_provenance(
            &items, &prov, &rank, &actions, &gotos, &rule_lhs, &rule_offsets, &rule_syms,
            &nullable, &first, n_states, n_items, cols, eof_col, nts, 0,
        ));

        // Extra completed item [S -> a ., $] fabricated in s0
        let mut bad_items = items.clone();
        bad_items[(0 * n_items + 3) * cols + 1] = true;
        assert!(!verify_lr1_item_provenance(
            &bad_items, &prov, &rank, &actions, &gotos, &rule_lhs, &rule_offsets, &rule_syms,
            &nullable, &first, n_states, n_items, cols, eof_col, nts, 0,
        ));

        // Extra item before terminal [S -> . a, 'a'] fabricated in s0 (even with forged Closure witness)
        let mut bad_items = items.clone();
        let mut bad_prov = prov.clone();
        let mut bad_rank = rank.clone();
        bad_items[(0 * n_items + 2) * cols + 0] = true;
        bad_prov[(0 * n_items + 2) * cols + 0] = ItemProv::Closure { parent_rule: 0, parent_dot: 0, parent_la: 1 };
        bad_rank[(0 * n_items + 2) * cols + 0] = 1;
        assert!(!verify_lr1_item_provenance(
            &bad_items, &bad_prov, &bad_rank, &actions, &gotos, &rule_lhs, &rule_offsets, &rule_syms,
            &nullable, &first, n_states, n_items, cols, eof_col, nts, 0,
        ));

        // 16. Reverse-advance: valid passes; dot>0 item in initial state or mismatched Shift item rejected
        assert!(verify_lr1_reverse_advance(
            &items, &actions, &gotos, &rule_offsets, &rule_syms, n_states, n_items, cols, nts, rule_lhs.len(), 0,
        ));
        let mut bad_init_items = items.clone();
        bad_init_items[(0 * n_items + 3) * cols + 1] = true;
        assert!(!verify_lr1_reverse_advance(
            &bad_init_items, &actions, &gotos, &rule_offsets, &rule_syms, n_states, n_items, cols, nts, rule_lhs.len(), 0,
        ));

        // 17. Sparse/bit-packed validators: valid passes; mutated bits/entries rejected
        let total_slots = n_states * n_items * cols;
        let dense_items = items;
        let mut items = vec![0u64; total_slots / 64 + 1];
        let mut core_bits = vec![0u64; (n_states * n_items) / 64 + 1];
        for s in 0..n_states {
            for id in 0..n_items {
                let mut any = false;
                for la in 0..cols {
                    let slot = (s * n_items + id) * cols + la;
                    if dense_items[slot] {
                        items[slot / 64] |= 1u64 << (slot % 64);
                        any = true;
                    }
                }
                if any {
                    let cid = s * n_items + id;
                    core_bits[cid / 64] |= 1u64 << (cid % 64);
                }
            }
        }
        assert!(verify_canon_core_bits(&ItemSource::Bits(&items), &core_bits, n_states, n_items, cols));
        let mut bad_core_bits = core_bits.clone();
        bad_core_bits[0] ^= 1u64;
        assert!(!verify_canon_core_bits(&ItemSource::Bits(&items), &bad_core_bits, n_states, n_items, cols));

        assert!(verify_lr1_item_cert_bits(
            &ItemSource::Bits(&items), &core_bits, &actions, &gotos, &rule_lhs, &rule_offsets, &rule_syms,
            &nullable, &first, n_states, n_items, cols, eof_col, nts, 0,
        ));
        let entries = vec![
            ProvEntry { slot: ((0 * n_items + 0) * cols + 1) as u32, parent_idx: 0, rank_kind: (0 << 2) | 0, rule_dot: (0 << 16) | 0 },
            ProvEntry { slot: ((0 * n_items + 2) * cols + 1) as u32, parent_idx: 0, rank_kind: (1 << 2) | 2, rule_dot: (1 << 16) | 0 },
            ProvEntry { slot: ((1 * n_items + 1) * cols + 1) as u32, parent_idx: 0, rank_kind: (1 << 2) | 1, rule_dot: (0 << 16) | 1 },
            ProvEntry { slot: ((2 * n_items + 3) * cols + 1) as u32, parent_idx: 1, rank_kind: (2 << 2) | 1, rule_dot: (1 << 16) | 1 },
        ];
        assert!(verify_lr1_item_provenance_sparse(
            &items, &entries, &actions, &gotos, &rule_lhs, &rule_offsets, &rule_syms,
            &nullable, &first, n_states, n_items, cols, eof_col, nts, 0,
        ));
        // Missing sparse entry rejected
        let mut bad_entries = entries.clone();
        bad_entries.pop();
        assert!(!verify_lr1_item_provenance_sparse(
            &items, &bad_entries, &actions, &gotos, &rule_lhs, &rule_offsets, &rule_syms,
            &nullable, &first, n_states, n_items, cols, eof_col, nts, 0,
        ));
        // Bad parent_idx rejected
        let mut bad_parent = entries.clone();
        bad_parent[3].parent_idx = 2;
        assert!(!verify_lr1_item_provenance_sparse(
            &items, &bad_parent, &actions, &gotos, &rule_lhs, &rule_offsets, &rule_syms,
            &nullable, &first, n_states, n_items, cols, eof_col, nts, 0,
        ));
        assert!(verify_lr1_reverse_advance_bits(
            &ItemSource::Bits(&items), &core_bits, &actions, &gotos, &rule_offsets, &rule_syms,
            n_states, n_items, cols, nts, rule_lhs.len(), 0,
        ));
        assert!(verify_lr_merge_core_cert_bits(
            &ItemSource::Bits(&items), &core_bits, &core_bits, &[0, 1, 2], &rule_offsets, &rule_syms, n_states, n_states, n_items, cols, rule_lhs.len(),
        ));
        assert!(!verify_lr_merge_core_cert_bits(
            &ItemSource::Bits(&items), &core_bits, &bad_core_bits, &[0, 1, 2], &rule_offsets, &rule_syms, n_states, n_states, n_items, cols, rule_lhs.len(),
        ));
        assert!(!verify_lr_merge_core_cert_bits(
            &ItemSource::Bits(&items), &core_bits, &core_bits, &[0, 1, 1], &rule_offsets, &rule_syms, n_states, n_states, n_items, cols, rule_lhs.len(),
        ));
    }

    #[test]
    fn csr_row_index_rejects_missing_and_misdirected_entries() {
        let offsets = [0, 2, 3];
        let item_ids = [0, 2, 1];
        let index = [0, u32::MAX, 1, u32::MAX, 2, u32::MAX];
        assert!(verify_csr_row_index(&offsets, &item_ids, &index, 2, 3));

        for (at, value) in [(0, u32::MAX), (1, 1), (3, 2), (4, u32::MAX), (5, 0)] {
            let mut bad = index;
            bad[at] = value;
            assert!(!verify_csr_row_index(&offsets, &item_ids, &bad, 2, 3));
        }
    }

    #[test]
    fn merge_with_same_kernel_and_differing_closure_items_compiles() {
        // Minimal regression for `direct_lr::merged_tables_and_tables_without_units_are_the_canonical_ones`:
        // S -> S S S | eps (cols = 1, only EOF) has two canonical states with the same LR(0) kernel
        // [(1, 1), (1, 2), (1, 3)] that differ on a dot==0 closure item; union-core + exact-kernel
        // merge validation accepts it while preserving merged accepting-trace soundness.
        use crate::cfg::{Grammar, Sym::NonTerm as N};
        let g: Grammar<char, &'static str, &'static str, u8, &'static str> = Grammar::from_prods([
            ("s", "s", Some(0), vec![N("s"), N("s"), N("s")]),
        ])
        .expect("grammar");
        let checked = g.checked(&"s").expect("checked");
        let (lr, _) = Lr::compile(&checked).expect("same-kernel merge must pass verification");
        let _ = lr.plan();
    }

    #[test]
    fn left_recursive_cyclic_closure_passes_full_lr1_provenance() {
        use crate::cfg::{Grammar, Sym::{Exact as E, NonTerm as N}};
        let g: Grammar<char, &'static str, &'static str, u8, &'static str> = Grammar::from_prods([
            ("e", "e", Some(0), vec![N("e"), E('+'), E('a')]),
            ("e", "e", Some(1), vec![E('a')]),
        ])
        .expect("grammar");
        let checked = g.checked(&"e").expect("checked");
        let (lr, _) = Lr::compile(&checked).expect("left-recursive LR(1) must pass full provenance");
        let _ = lr.plan();
    }
}
