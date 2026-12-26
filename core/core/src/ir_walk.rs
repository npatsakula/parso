//! The parser's IR: LR tables packed one 64-bit cell per state and
//! column, for a parser built while a program runs.
//!
//! A table-driven parse waits on its loads: the state is read from a
//! cell, the next cell from the state. So a cell holds everything its
//! step needs, and a step costs as few loads as the tables allow:
//!
//! - a reduction's cell has the rule, its length and its nonterminal;
//! - a row is a power of two wide, so a state is shifted to its row;
//! - if a state always reduces by the same one-symbol rule, whatever the
//!   next token, the walk writes that rule and moves to the goto target
//!   at once, with no load, and so on down a chain of such rules. A
//!   shift's cell and a goto's carry the chain's rules and the state it
//!   ends in.
//!
//! That last step reduces without looking at the next token, where
//! the tables reduce on some tokens only. So on an error the walk may
//! have written reductions the tables would not; it still fails at the
//! same token, since it never shifts a token the tables reject. A
//! failed walk therefore returns only the position of the failing
//! token. The expected tokens are computed afterwards, off the hot
//! path: [`refused`] walks the input again up to that token and returns
//! the stack, which equals the tables' stack except for the rules the
//! last shift reduced through.
//!
//! A [`Backend`] is a way of running the walk: [`Interp`], the walk of
//! the cells here, or one that compiles them. A handle is given one and
//! keeps the [`CompiledWalk`] it makes; a back end that declines leaves
//! the handle with the interpreter. A back end reads an IR by
//! [`ParseIr::cell`] and [`ParseIr::goto`], and may hold it to
//! [`ParseIr::verify`] first: that every state, rule and nonterminal a
//! cell names is one the IR has.
//!
//! The walk itself is one step, [`ParseIr::step`]: the cell at the state
//! on top of a stack and a column, taken — a reduction with the goto gone
//! on from, or a shift — and what it has to say left to the caller, the
//! rules of a landing among them, each step proved never to take more
//! off the stack than it has. The interpreter's batch is the fold of it
//! over a whole input, writing a tape; a session that takes a token at a
//! time and stops where its callback says runs the same step and keeps the
//! stack and the position itself, so both walk alike.

use crate::ir::{CompiledScan, LexIr};
use crate::lr::{Action, Col, Lr, Nt, ParseError, RuleId};
use crate::tape::Reduction;
use std::borrow::Cow;
use std::sync::Arc;
use vstd::prelude::*;

verus! {

#[allow(dead_code)]
#[verifier::external_type_specification]
pub struct ExRuleId(crate::lr::RuleId);

#[allow(dead_code)]
#[verifier::external_type_specification]
pub struct ExReduction(crate::tape::Reduction);

pub(crate) const KIND: u64 = 3;
pub(crate) const SHIFT: u64 = 1;
pub(crate) const REDUCE: u64 = 2;
pub(crate) const ACCEPT: u64 = 3;

/// The states, the rules after a step and a rule's length that a cell
/// has bits for.
pub(crate) const STATES: usize = 0x20_0000;
pub(crate) const STATES_MASK: usize = 0x1F_FFFF;
const AFTER: usize = 255;
pub(crate) const LEN: usize = 0x2000;
pub(crate) const LEN_MASK: u64 = 0x1FFF;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VerifyError {
    BadShiftWidth,
    BadShape,
    BadBounds,
    BadInitialDepth,
    BadDepth,
    CellPastColumns { state: usize },
    BadCellLanding { state: usize, col: usize },
    BadReduce { state: usize, col: usize },
    ReduceUnderflow { state: usize, col: usize },
    BadEmptyGoto { state: usize, nt: usize },
    BadGotoLanding { state: usize, nt: usize },
    BadGotoCell { state: usize, nt: usize },
}

pub(crate) open spec fn landing_ok(
    cell: u64,
    source: int,
    states: int,
    rules_count: int,
    after: Seq<u16>,
    depths: Seq<u32>,
) -> bool {
    let start: int = (cell >> 32u64) as usize as int;
    let count: int = ((cell >> 24u64) & 0xFFu64) as usize as int;
    let target: int = ((cell >> 2u64) as usize & STATES_MASK) as int;
    start + count <= after.len()
        && target < states
        && depths[target] as int <= depths[source] as int + 1
        && (forall|k: int| start <= k < start + count ==> (after[k] as int) < rules_count)
}

pub(crate) open spec fn cell_ok(
    cell: u64,
    state: int,
    col: int,
    states: int,
    eof: int,
    nts: int,
    rules_count: int,
    after: Seq<u16>,
    depths: Seq<u32>,
) -> bool {
    if col > eof {
        cell == 0
    } else if (cell & KIND) == SHIFT {
        col < eof && landing_ok(cell, state, states, rules_count, after, depths)
    } else if (cell & KIND) == REDUCE {
        let rule: int = ((cell >> 2u64) & 0xFFFFu64) as usize as int;
        let pop: int = ((cell >> 19u64) & LEN_MASK) as usize as int;
        let nt: int = (cell >> 32u64) as usize as int;
        rule < rules_count && nt < nts && pop < depths[state] as int
    } else {
        true
    }
}

pub(crate) open spec fn goto_ok(
    cell: u64,
    state: int,
    nt: int,
    states: int,
    nts: int,
    rules_count: int,
    after: Seq<u16>,
    depths: Seq<u32>,
) -> bool {
    if cell == 0 {
        depths[0] <= 2
    } else if (cell & KIND) == SHIFT && nt < nts {
        landing_ok(cell, state, states, rules_count, after, depths)
    } else {
        false
    }
}

pub(crate) open spec fn wf_tables(
    cells: Seq<u64>,
    gotos: Seq<u64>,
    after: Seq<u16>,
    depths: Seq<u32>,
    col_bits: u32,
    nt_bits: u32,
    eof: usize,
    nts: usize,
    rules_count: usize,
    initial: u32,
) -> bool {
    col_bits < usize::BITS
        && nt_bits < usize::BITS
        && {
            let col_stride: int = (1usize << col_bits) as int;
            let nt_stride: int = (1usize << nt_bits) as int;
            let states: int = depths.len() as int;
            1 <= states
                && states <= STATES as int
                && cells.len() == states * col_stride
                && gotos.len() == states * nt_stride
                && (eof as int) < col_stride
                && (nts as int) <= nt_stride
                && (initial as int) < states
                && (rules_count as int) <= 0x10000
                && depths[initial as int] == 1
                && (forall|s: int| 0 <= s < states ==> 1 <= depths[s] && depths[s] < u32::MAX)
                && (forall|s: int, c: int|
                    0 <= s < states && 0 <= c < col_stride ==> cell_ok(
                        #[trigger] cells[s * col_stride + c],
                        s,
                        c,
                        states,
                        eof as int,
                        nts as int,
                        rules_count as int,
                        after,
                        depths,
                    ))
                && (forall|s: int, n: int|
                    0 <= s < states && 0 <= n < nt_stride ==> goto_ok(
                        #[trigger] gotos[s * nt_stride + n],
                        s,
                        n,
                        states,
                        nts as int,
                        rules_count as int,
                        after,
                        depths,
                    ))
        }
}

fn verify_landing(
    cell: u64,
    source: usize,
    states: usize,
    rules_count: usize,
    after: &[u16],
    depths: &[u32],
) -> (ok: bool)
    requires
        depths@.len() == states,
        source < states,
        forall|s: int| 0 <= s < states ==> 1 <= depths@[s] && depths@[s] < u32::MAX,
    ensures
        ok ==> landing_ok(cell, source as int, states as int, rules_count as int, after@, depths@),
    no_unwind
{
    let start = (cell >> 32u64) as usize;
    let count = ((cell >> 24u64) & 0xFFu64) as usize;
    let target = (cell >> 2u64) as usize & STATES_MASK;
    let end = match start.checked_add(count) {
        Some(end) => end,
        None => return false,
    };
    if end > after.len() || target >= states {
        return false;
    }
    if depths[target] > depths[source] + 1 {
        return false;
    }
    let mut k = start;
    while k < end
        invariant
            start <= k <= end <= after@.len(),
            forall|j: int| start <= j < k ==> (after@[j] as int) < rules_count as int,
        decreases end - k,
    {
        if (after[k] as usize) >= rules_count {
            return false;
        }
        k += 1;
    }
    true
}

pub(crate) fn verify_tables(
    cells: &[u64],
    gotos: &[u64],
    after: &[u16],
    depths: &[u32],
    col_bits: u32,
    nt_bits: u32,
    eof: usize,
    nts: usize,
    rules_count: usize,
    initial: u32,
) -> (res: Result<(), VerifyError>)
    ensures
        res is Ok ==> wf_tables(
            cells@,
            gotos@,
            after@,
            depths@,
            col_bits,
            nt_bits,
            eof,
            nts,
            rules_count,
            initial,
        ),
    no_unwind
{
    if col_bits >= usize::BITS || nt_bits >= usize::BITS {
        return Err(VerifyError::BadShiftWidth);
    }
    let col_stride = 1usize << col_bits;
    let nt_stride = 1usize << nt_bits;
    let states = cells.len() >> col_bits;
    if states == 0
        || states > STATES
        || depths.len() != states
    {
        return Err(VerifyError::BadShape);
    }
    match states.checked_mul(col_stride) {
        Some(len) if len == cells.len() => {}
        _ => return Err(VerifyError::BadShape),
    }
    match states.checked_mul(nt_stride) {
        Some(len) if len == gotos.len() => {}
        _ => return Err(VerifyError::BadShape),
    }
    if eof >= col_stride || nts > nt_stride || (initial as usize) >= states || rules_count > 0x10000 {
        return Err(VerifyError::BadBounds);
    }
    if depths[initial as usize] != 1 {
        return Err(VerifyError::BadInitialDepth);
    }
    let mut s: usize = 0;
    while s < states
        invariant
            0 <= s <= states == depths@.len(),
            forall|i: int| 0 <= i < s ==> 1 <= depths@[i] && depths@[i] < u32::MAX,
        decreases states - s,
    {
        if depths[s] == 0 || depths[s] == u32::MAX {
            return Err(VerifyError::BadDepth);
        }
        s += 1;
    }

    let mut state: usize = 0;
    while state < states
        invariant
            0 <= state <= states == depths@.len(),
            cells@.len() == states * col_stride,
            cells@.len() <= usize::MAX,
            col_stride == (1usize << col_bits),
            forall|i: int| 0 <= i < states ==> 1 <= depths@[i] && depths@[i] < u32::MAX,
            forall|st: int, c: int|
                0 <= st < state && 0 <= c < col_stride ==> cell_ok(
                    #[trigger] cells@[st * col_stride + c],
                    st,
                    c,
                    states as int,
                    eof as int,
                    nts as int,
                    rules_count as int,
                    after@,
                    depths@,
                ),
        decreases states - state,
    {
        proof {
            assert((state as int) * (col_stride as int) + (col_stride as int) <= (states as int) * (col_stride as int)) by (nonlinear_arith)
                requires state < states, col_stride >= 0;
            assert((state as int) * (col_stride as int) <= usize::MAX as int);
        }
        let row = state * col_stride;
        let mut col: usize = 0;
        while col < col_stride
            invariant
                0 <= state < states == depths@.len(),
                0 <= col <= col_stride,
                row == state * col_stride,
                row + col_stride <= cells@.len(),
                cells@.len() <= usize::MAX,
                cells@.len() == states * col_stride,
                forall|i: int| 0 <= i < states ==> 1 <= depths@[i] && depths@[i] < u32::MAX,
                forall|c: int|
                    0 <= c < col ==> cell_ok(
                        #[trigger] cells@[row + c],
                        state as int,
                        c,
                        states as int,
                        eof as int,
                        nts as int,
                        rules_count as int,
                        after@,
                        depths@,
                    ),
            decreases col_stride - col,
        {
            let cell = cells[row + col];
            if col > eof {
                if cell != 0 {
                    return Err(VerifyError::CellPastColumns { state });
                }
            } else if (cell & KIND) == SHIFT {
                if col == eof || !verify_landing(cell, state, states, rules_count, after, depths) {
                    return Err(VerifyError::BadCellLanding { state, col });
                }
            } else if (cell & KIND) == REDUCE {
                let rule = ((cell >> 2u64) & 0xFFFFu64) as usize;
                let pop = ((cell >> 19u64) & LEN_MASK) as usize;
                let nt = (cell >> 32u64) as usize;
                if rule >= rules_count || nt >= nts {
                    return Err(VerifyError::BadReduce { state, col });
                }
                if pop >= depths[state] as usize {
                    return Err(VerifyError::ReduceUnderflow { state, col });
                }
            }
            col += 1;
        }
        state += 1;
    }

    let mut state: usize = 0;
    while state < states
        invariant
            0 <= state <= states == depths@.len(),
            gotos@.len() == states * nt_stride,
            gotos@.len() <= usize::MAX,
            nt_stride == (1usize << nt_bits),
            forall|i: int| 0 <= i < states ==> 1 <= depths@[i] && depths@[i] < u32::MAX,
            forall|st: int, n: int|
                0 <= st < state && 0 <= n < nt_stride ==> goto_ok(
                    #[trigger] gotos@[st * nt_stride + n],
                    st,
                    n,
                    states as int,
                    nts as int,
                    rules_count as int,
                    after@,
                    depths@,
                ),
        decreases states - state,
    {
        proof {
            assert((state as int) * (nt_stride as int) + (nt_stride as int) <= (states as int) * (nt_stride as int)) by (nonlinear_arith)
                requires state < states, nt_stride >= 0;
            assert((state as int) * (nt_stride as int) <= usize::MAX as int);
        }
        let row = state * nt_stride;
        let mut nt: usize = 0;
        while nt < nt_stride
            invariant
                0 <= state < states == depths@.len(),
                0 <= nt <= nt_stride,
                row == state * nt_stride,
                row + nt_stride <= gotos@.len(),
                gotos@.len() <= usize::MAX,
                gotos@.len() == states * nt_stride,
                forall|i: int| 0 <= i < states ==> 1 <= depths@[i] && depths@[i] < u32::MAX,
                forall|n: int|
                    0 <= n < nt ==> goto_ok(
                        #[trigger] gotos@[row + n],
                        state as int,
                        n,
                        states as int,
                        nts as int,
                        rules_count as int,
                        after@,
                        depths@,
                    ),
            decreases nt_stride - nt,
        {
            let cell = gotos[row + nt];
            if cell == 0 {
                if depths[0] > 2 {
                    return Err(VerifyError::BadEmptyGoto { state, nt });
                }
            } else if (cell & KIND) == SHIFT && nt < nts {
                if !verify_landing(cell, state, states, rules_count, after, depths) {
                    return Err(VerifyError::BadGotoLanding { state, nt });
                }
            } else {
                return Err(VerifyError::BadGotoCell { state, nt });
            }
            nt += 1;
        }
        state += 1;
    }

    Ok(())
}

proof fn lemma_shift_or_index(state: usize, offset: usize, bits: u32, states: usize, total: usize)
    requires
        bits < usize::BITS,
        offset < (1usize << bits),
        state < states,
        total == states * (1usize << bits),
        total <= usize::MAX,
    ensures
        ((state << bits) | offset) as int == (state as int) * ((1usize << bits) as int) + (offset as int),
        ((state << bits) | offset) < total,
{
    let stride = 1usize << bits;
    assert((state as int) * (stride as int) + (stride as int) <= (states as int) * (stride as int)) by (nonlinear_arith)
        requires
            state < states,
            stride >= 0;
    assert((state as int) * (stride as int) + (offset as int) < total);
    let max_u: usize = usize::MAX;
    let shifted: usize = state << bits;
    assert(shifted as int == (state as int) * (stride as int)) by (bit_vector)
        requires
            bits < usize::BITS,
            stride == (1usize << bits),
            shifted == (state << bits),
            (state as int) * (stride as int) <= max_u as int;
    assert(((state << bits) | offset) == shifted + offset) by (bit_vector)
        requires
            bits < usize::BITS,
            stride == (1usize << bits),
            offset < stride,
            shifted == (state << bits);
}

#[inline(always)]
#[verifier::external_body]
fn vec_with_capacity_64() -> (v: Vec<u32>)
    ensures
        v@.len() == 0,
    no_unwind
{
    Vec::with_capacity(64)
}

#[inline(always)]
#[verifier::external_body]
fn vec_push_u32(v: &mut Vec<u32>, x: u32)
    ensures
        final(v)@ == old(v)@.push(x),
    no_unwind
{
    v.push(x);
}

#[inline(always)]
#[verifier::external_body]
fn vec_push_reduction(v: &mut Vec<Reduction>, x: Reduction)
    ensures
        final(v)@ == old(v)@.push(x),
    no_unwind
{
    v.push(x);
}

#[inline(always)]
#[verifier::external_body]
fn vec_truncate_u32(v: &mut Vec<u32>, len: usize)
    requires
        len <= old(v)@.len(),
    ensures
        final(v)@ == old(v)@.subrange(0, len as int),
    no_unwind
{
    v.truncate(len);
}

/// The walk's stack, the state it is in on top of it and under that a
/// state for each symbol taken: every state one the tables have, and no
/// state deeper than the certified depth of its place. That is what keeps
/// every reduction's pops within the stack, as [`step_u32`] counts on.
pub(crate) open spec fn stack_ok(depths: Seq<u32>, stack: Seq<u32>) -> bool {
    stack.len() >= 1
        && (forall|i: int|
            0 <= i < stack.len() ==> (#[trigger] stack[i] as int) < depths.len() && (depths[stack[i] as int] as int) <= i + 1)
}

/// The rules a landing has to say, as a step hands them to its caller:
/// each one a rule of the tables.
pub(crate) open spec fn rules_ok(rules: Seq<u16>, rules_count: int) -> bool {
    forall|k: int| 0 <= k < rules.len() ==> (rules[k] as int) < rules_count
}

/// What one step of the walk took, from the state on top of its stack and
/// the column looked at. The rules of a landing are the walk's to say in
/// order, each with the position as the step left it; a caller may stop
/// among them and say the rest from where it stopped. They are said here
/// by where they are in the IR's `after`: `start` for `count` of them.
pub(crate) enum Taken {
    /// The cell reduces: `rule` is said, its states came off and the goto
    /// was gone on from, so the stack is where the goto landed. The rules
    /// of the goto's landing are said after the rule; then the walk looks
    /// at the same column again from where it landed.
    Reduced { rule: RuleId, start: usize, count: usize },
    /// The cell shifts: the token is taken, and the stack is where the
    /// shift landed. The rules of the shift's landing are said; then the
    /// walk wants the token after the one taken.
    Shifted { start: usize, count: usize },
    /// The input is accepted, at the end of it.
    Finished,
    /// The column is refused where the walk stands; the stack is as it was.
    Refused,
}

/// Where a landing ends and the rules it says on the way: the state from
/// bit 2, and `after` from bit 32 for as many as bit 24 counts. A landing
/// of nothing (no goto at all) ends in the start state and says nothing.
#[allow(unused_variables)]
#[inline(always)]
fn land_u32(
    after: &[u16],
    landing: u64,
    Ghost(source): Ghost<int>,
    Ghost(states): Ghost<int>,
    Ghost(rules_count): Ghost<int>,
    Ghost(depths): Ghost<Seq<u32>>,
) -> (res: (usize, usize, usize))
    requires
        states >= 1,
        depths.len() == states,
        0 <= source < states,
        landing == 0 || landing_ok(landing, source, states, rules_count, after@, depths),
    ensures
        res.0 < states,
        {
            let target: int = ((landing >> 2u64) as usize & STATES_MASK) as int;
            let start: int = (landing >> 32u64) as usize as int;
            let count: int = ((landing >> 24u64) & 0xFFu64) as usize as int;
            res.0 as int == target && res.1 as int == start && res.2 as int == count && start + count <= after@.len()
        },
        landing == 0 ==> res.0 == 0,
        landing != 0 ==> {
            let target: int = ((landing >> 2u64) as usize & STATES_MASK) as int;
            depths[target] as int <= depths[source] + 1
        },
    no_unwind
{
    let start = (landing >> 32u64) as usize;
    let count = ((landing >> 24u64) & 0xFFu64) as usize;
    let target = (landing >> 2u64) as usize & STATES_MASK;
    proof {
        // A landing of nothing is all zeros; one of some says rules that
        // are in `after`, as `landing_ok` has it.
        if landing == 0 {
            assert(((0u64 >> 32u64) as usize) == 0usize) by (bit_vector);
            assert(((0u64 >> 24u64) & 0xFFu64) == 0u64) by (bit_vector);
            assert(((0u64 >> 2u64) as usize & STATES_MASK) == 0usize) by (bit_vector);
        } else {
            assert(landing_ok(landing, source, states, rules_count, after@, depths));
        }
    }
    (target, start, count)
}

/// One step of the walk from the state on top of `stack`, on column `col`
/// (`eof` for the end of input): the cell there is read, and is a
/// reduction, a shift, the acceptance or a refusal ([`Taken`]). What the
/// step says it did to the stack it has done: a reduction's pops are
/// within the stack, as the depth certified for the state says, and the
/// goto and the shift land where the tables do. The position is the
/// caller's to move past a shifted token. The same step for [`run_u32`],
/// which folds it over a whole input, and for a caller that keeps the
/// stack itself and stops where it will.
#[allow(unused_variables)]
#[verifier::exec_allows_no_decreases_clause]
pub(crate) fn step_u32(
    cells: &[u64],
    gotos: &[u64],
    after: &[u16],
    Ghost(depths): Ghost<Seq<u32>>,
    col_bits: u32,
    nt_bits: u32,
    eof: usize,
    nts: usize,
    rules_count: usize,
    initial: u32,
    stack: &mut Vec<u32>,
    col: usize,
) -> (res: Taken)
    requires
        wf_tables(cells@, gotos@, after@, depths, col_bits, nt_bits, eof, nts, rules_count, initial),
        stack_ok(depths, old(stack)@),
        col <= eof,
    ensures
        stack_ok(depths, final(stack)@),
        res is Shifted ==> col < eof,
        match res {
            Taken::Reduced { rule, start, count } => {
                &&& (rule.0 as int) < rules_count as int
                &&& start + count <= after@.len()
                &&& rules_ok(after@.subrange(start as int, start as int + count as int), rules_count as int)
            },
            Taken::Shifted { start, count } => {
                &&& start + count <= after@.len()
                &&& rules_ok(after@.subrange(start as int, start as int + count as int), rules_count as int)
            },
            _ => true,
        },
    no_unwind
{
    let ghost states: usize = depths.len() as usize;
    let ghost col_stride: usize = 1usize << col_bits;
    let ghost nt_stride: usize = 1usize << nt_bits;
    let ghost old_len = stack@.len();
    // The state the walk is in is on top of the stack, and its depth is
    // no more than the stack is long.
    proof {
        assert(old_len >= 1);
        assert(stack_ok(depths, old(stack)@) ==> (old(stack)@[old_len - 1] as int) < states as int);
        assert(stack_ok(depths, old(stack)@) ==> depths[old(stack)@[old_len - 1] as int] as int <= old_len);
    }
    let state = stack[stack.len() - 1] as usize;
    proof {
        assert(state as int == old(stack)@[old_len - 1] as int);
        lemma_shift_or_index(state, col, col_bits, states, cells.len());
    }
    let cell = cells[(state << col_bits) | col];
    proof {
        assert(cell_ok(
            cell,
            state as int,
            col as int,
            states as int,
            eof as int,
            nts as int,
            rules_count as int,
            after@,
            depths,
        ));
    }
    if (cell & KIND) == REDUCE {
        let rule = ((cell >> 2u64) & 0xFFFFu64) as u16;
        let pop = ((cell >> 19u64) & LEN_MASK) as usize;
        proof {
            assert((((cell >> 2u64) & 0xFFFFu64) as u16) as usize == ((cell >> 2u64) & 0xFFFFu64) as usize) by (bit_vector);
            assert(rule as usize == ((cell >> 2u64) & 0xFFFFu64) as usize);
            assert((rule as int) < rules_count as int);
            assert((pop as int) < depths[state as int] as int);
            assert((pop as int) < old_len);
        }
        let new_len = stack.len() - pop;
        vec_truncate_u32(stack, new_len);
        let under = stack[stack.len() - 1] as usize;
        let nt = (cell >> 32u64) as usize;
        proof {
            assert(nt < nts);
            assert(depths[under as int] as int <= new_len as int);
            lemma_shift_or_index(under, nt, nt_bits, states, gotos.len());
        }
        let goto_cell = gotos[(under << nt_bits) | nt];
        proof {
            assert(goto_ok(
                goto_cell,
                under as int,
                nt as int,
                states as int,
                nts as int,
                rules_count as int,
                after@,
                depths,
            ));
            if goto_cell == 0 {
                assert(depths[0] as int <= 2);
            }
        }
        let (target, start, count) = land_u32(after, goto_cell, Ghost(under as int), Ghost(states as int), Ghost(rules_count as int), Ghost(depths));
        proof {
            assert(1 <= new_len);
            if goto_cell == 0 {
                // A landing of nothing says no rule and ends in the start
                // state, shallow enough for anywhere it is pushed.
                assert(((0u64 >> 32u64) as usize) == 0usize) by (bit_vector);
                assert(((0u64 >> 24u64) & 0xFFu64) == 0u64) by (bit_vector);
                assert(target == 0);
                assert(count as int == 0);
                assert(after@.subrange(start as int, start as int + count as int).len() == 0);
                assert(depths[target as int] as int <= 2);
            } else {
                assert(rules_ok(after@.subrange(start as int, start as int + count as int), rules_count as int));
                assert(depths[target as int] as int <= depths[under as int] + 1);
            }
        }
        vec_push_u32(stack, target as u32);
        proof {
            assert(stack@.len() == new_len as int + 1);
            assert(depths[target as int] as int <= new_len as int + 1);
        }
        Taken::Reduced { rule: RuleId(rule), start, count }
    } else if (cell & KIND) == SHIFT {
        proof {
            assert(cell != 0u64) by (bit_vector) requires (cell & KIND) == SHIFT;
            assert(col < eof);
            assert(landing_ok(cell, state as int, states as int, rules_count as int, after@, depths));
        }
        let (target, start, count) = land_u32(after, cell, Ghost(state as int), Ghost(states as int), Ghost(rules_count as int), Ghost(depths));
        proof {
            assert(rules_ok(after@.subrange(start as int, start as int + count as int), rules_count as int));
            assert(depths[target as int] as int <= depths[state as int] + 1);
        }
        vec_push_u32(stack, target as u32);
        proof {
            assert(stack@.len() == old_len + 1);
            assert(depths[target as int] as int <= old_len + 1);
        }
        Taken::Shifted { start, count }
    } else if (cell & KIND) == ACCEPT {
        Taken::Finished
    } else {
        Taken::Refused
    }
}

/// The rules of a landing said to a tape, each at `pos`: `count` of them
/// from `after`'s `start`.
#[inline(always)]
fn say_u32(after: &[u16], start: usize, count: usize, pos: usize, tape: &mut Vec<Reduction>)
    requires
        start + count <= after@.len(),
        pos <= u32::MAX as usize,
    no_unwind
{
    let _after_len = after.len();
    let mut i: usize = 0;
    while i < count
        invariant
            0 <= i <= count,
            start + count <= after@.len(),
            after@.len() <= usize::MAX,
            pos <= u32::MAX as usize,
        decreases count - i,
    {
        vec_push_reduction(tape, Reduction { rule: RuleId(after[start + i]), end: pos as u32 });
        i += 1;
    }
}

/// The walk of `kinds` as one fold of [`step_u32`]: each token's column
/// looked up by `col_of`, or the end of input after them where `end` is
/// set, and every reduction of a cell and of the landings after it
/// written to `tape` as it is made. The stack once every kind is taken
/// where it is not the end, the token refused where one is, `kinds.len()`
/// where it is the end they refuse.
#[allow(unused_variables)]
#[verifier::exec_allows_no_decreases_clause]
pub(crate) fn run_u32(
    cells: &[u64],
    gotos: &[u64],
    after: &[u16],
    Ghost(depths): Ghost<Seq<u32>>,
    col_bits: u32,
    nt_bits: u32,
    eof: usize,
    nts: usize,
    rules_count: usize,
    initial: u32,
    kinds: &[u32],
    col_of: &[u32],
    tape: &mut Vec<Reduction>,
    end: bool,
) -> Result<Vec<u32>, usize>
    requires
        wf_tables(cells@, gotos@, after@, depths, col_bits, nt_bits, eof, nts, rules_count, initial),
    no_unwind
{
    if kinds.len() > u32::MAX as usize {
        return Err(u32::MAX as usize);
    }
    let _cells_len = cells.len();
    let _gotos_len = gotos.len();

    let mut stack: Vec<u32> = vec_with_capacity_64();
    vec_push_u32(&mut stack, initial);
    let mut pos: usize = 0;
    loop
        invariant
            wf_tables(cells@, gotos@, after@, depths, col_bits, nt_bits, eof, nts, rules_count, initial),
            stack_ok(depths, stack@),
            kinds@.len() <= u32::MAX as usize,
            pos <= kinds@.len(),
    {
        let col: usize = if pos < kinds.len() {
            let kind = kinds[pos] as usize;
            if kind < col_of.len() {
                let c = col_of[kind] as usize;
                if c < eof {
                    c
                } else {
                    return Err(pos);
                }
            } else {
                return Err(pos);
            }
        } else if end {
            eof
        } else {
            return Ok(stack);
        };
        match step_u32(
            cells,
            gotos,
            after,
            Ghost(depths),
            col_bits,
            nt_bits,
            eof,
            nts,
            rules_count,
            initial,
            &mut stack,
            col,
        ) {
            Taken::Reduced { rule, start, count } => {
                vec_push_reduction(tape, Reduction { rule, end: pos as u32 });
                say_u32(after, start, count, pos, tape);
            }
            Taken::Shifted { start, count } => {
                // Only a token the walk had is shifted, so the position
                // moves within the input.
                proof {
                    assert(col < eof);
                    assert(pos < kinds@.len());
                }
                pos += 1;
                say_u32(after, start, count, pos, tape);
            }
            Taken::Finished => return Ok(stack),
            Taken::Refused => return Err(pos),
        }
    }
}

/// Validates a packed unit-reduction landing chain `(start_state, rules) -> end_state`
/// against the LR table's `alone` (unique 1-symbol reduce rule per state),
/// `rule_lhs`, and `goto_row` (the `under` state's goto row).
pub(crate) open spec fn unit_landing_chain_ok(
    alone: Seq<Option<u32>>,
    rule_lhs: Seq<u32>,
    goto_row: Seq<Option<u32>>,
    start_state: u32,
    rules: Seq<u16>,
    end_state: u32,
) -> bool
    decreases rules.len(),
{
    if rules.len() == 0 {
        start_state == end_state
    } else {
        let r = rules[0] as int;
        (start_state as int) < alone.len()
            && alone[start_state as int] == Some(rules[0] as u32)
            && 0 <= r < rule_lhs.len()
            && (rule_lhs[r] as int) < goto_row.len()
            && match goto_row[rule_lhs[r] as int] {
                Some(next) => unit_landing_chain_ok(
                    alone,
                    rule_lhs,
                    goto_row,
                    next,
                    rules.subrange(1, rules.len() as int),
                    end_state,
                ),
                None => false,
            }
    }
}

pub(crate) fn verify_unit_landing_chain(
    alone: &[Option<u32>],
    rule_lhs: &[u32],
    goto_row: &[Option<u32>],
    start_state: u32,
    rules: &[u16],
    end_state: u32,
) -> (ok: bool)
    ensures
        ok ==> unit_landing_chain_ok(alone@, rule_lhs@, goto_row@, start_state, rules@, end_state),
    no_unwind
{
    let mut cur = start_state;
    let mut i: usize = 0;
    proof {
        assert(rules@.subrange(0, rules@.len() as int) =~= rules@);
    }
    while i < rules.len()
        invariant
            0 <= i <= rules@.len(),
            unit_landing_chain_ok(
                alone@,
                rule_lhs@,
                goto_row@,
                cur,
                rules@.subrange(i as int, rules@.len() as int),
                end_state,
            ) ==> unit_landing_chain_ok(alone@, rule_lhs@, goto_row@, start_state, rules@, end_state),
        decreases rules@.len() - i,
    {
        let r = rules[i] as usize;
        let rule_u32 = rules[i] as u32;
        if (cur as usize) >= alone.len() {
            return false;
        }
        match alone[cur as usize] {
            Some(expected) => {
                if expected != rule_u32 {
                    return false;
                }
            }
            None => return false,
        }
        if r >= rule_lhs.len() {
            return false;
        }
        let nt = rule_lhs[r] as usize;
        if nt >= goto_row.len() {
            return false;
        }
        let next = match goto_row[nt] {
            Some(n) => n,
            None => return false,
        };
        proof {
            let tail = rules@.subrange(i as int, rules@.len() as int);
            assert(tail.len() > 0);
            assert(tail[0] == rules@[i as int]);
            assert(tail.subrange(1, tail.len() as int) =~= rules@.subrange(i as int + 1, rules@.len() as int));
        }
        cur = next;
        i += 1;
    }
    proof {
        assert(rules@.subrange(rules@.len() as int, rules@.len() as int) =~= Seq::<u16>::empty());
    }
    cur == end_state
}

/// Menhir-style LR(1) reduction soundness step: if the stack symbols `stack_syms`
/// end with `rhs` (for production `lhs -> rhs`), popping `|rhs|` symbols and
/// pushing `lhs` preserves a valid rightmost derivation of the consumed terminals.
pub(crate) open spec fn rightmost_step<Sym>(
    lhs: Sym,
    rhs: Seq<Sym>,
    before: Seq<Sym>,
    after: Seq<Sym>,
) -> bool {
    exists|prefix: Seq<Sym>, suffix: Seq<Sym>|
        before == prefix + seq![lhs] + suffix && after == prefix + rhs + suffix
}

pub(crate) proof fn lemma_lr_reduce_preserves_derivation<Sym>(
    lhs: Sym,
    rhs: Seq<Sym>,
    stack_syms: Seq<Sym>,
    remaining_input: Seq<Sym>,
)
    requires
        rhs.len() <= stack_syms.len(),
        stack_syms.subrange(stack_syms.len() - rhs.len(), stack_syms.len() as int) =~= rhs,
    ensures
        ({
            let prefix = stack_syms.subrange(0, stack_syms.len() - rhs.len());
            rightmost_step(lhs, rhs, prefix + seq![lhs] + remaining_input, stack_syms + remaining_input)
        }),
{
    let prefix = stack_syms.subrange(0, stack_syms.len() - rhs.len());
    assert(stack_syms =~= prefix + rhs);
    assert(stack_syms + remaining_input =~= prefix + rhs + remaining_input);
}

} // verus!

impl VerifyError {
    fn into_message(self) -> String {
        match self {
            VerifyError::BadShiftWidth => "the table shift widths are past a word".to_string(),
            VerifyError::BadShape => "the tables are not a row a state".to_string(),
            VerifyError::BadBounds => "a row is narrower than its columns, or the start is no state".to_string(),
            VerifyError::BadInitialDepth => "the start state is not at depth one".to_string(),
            VerifyError::BadDepth => "a state has no valid stack depth".to_string(),
            VerifyError::CellPastColumns { state } => format!("state {state} has a cell past its columns"),
            VerifyError::BadCellLanding { state, col } => format!("state {state} at column {col} lands at no state or by no rule"),
            VerifyError::BadReduce { state, col } => format!("state {state} at column {col} reduces by no rule or to no nonterminal"),
            VerifyError::ReduceUnderflow { state, col } => format!("state {state} at column {col} pops past its certified stack depth"),
            VerifyError::BadEmptyGoto { state, nt } => format!("state {state} by nonterminal {nt} is empty with state 0 above depth two"),
            VerifyError::BadGotoLanding { state, nt } => format!("state {state} by nonterminal {nt} lands at no state or by no rule"),
            VerifyError::BadGotoCell { state, nt } => format!("state {state} by nonterminal {nt} is no landing"),
        }
    }
}

/// LR tables packed for a walk: one 64-bit cell per state and column.
/// Built from [`Lr`] tables by [`ParseIr::of`]; run by
/// [`ParseIr::walk`] or by a [`Backend`] that compiles it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseIr {
    /// `[state << col_bits | col]`. A shift is a [`landing`]; a
    /// reduction the rule from bit 2, its length from bit 19, its
    /// nonterminal from bit 32.
    cells: Cow<'static, [u64]>,
    /// `[state << nt_bits | nt]`, a [`landing`] marked as a shift is,
    /// or nothing.
    gotos: Cow<'static, [u64]>,
    /// The rules of the landings, one's after another's.
    after: Cow<'static, [u16]>,
    col_bits: u32,
    nt_bits: u32,
    eof: usize,
    nts: usize,
    rules: usize,
    initial: u32,
    /// Certified lower bound on stack length (including `initial`) upon
    /// entering each state.
    depths: Cow<'static, [u32]>,
}

/// Where a shift or a goto ends: the state, and the rules of one symbol
/// written on the way to it, each with the state under it unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Landing<'a> {
    pub state: usize,
    pub rules: &'a [u16],
}

/// What one [`ParseIr::step`] took, from the state on top of the caller's
/// stack and the column it was given. The rules of a landing are the
/// walk's to say in order, each at the position as the step left it; a
/// caller may stop among them and say the rest from where it stopped.
#[derive(Debug, PartialEq, Eq)]
pub enum Step<'a> {
    /// The cell reduces: `rule` is said, its states came off and the goto
    /// was gone on from, so the stack is where the goto landed. The rules
    /// of the goto's landing are said after the rule; then the walk looks
    /// at the same column again from where it landed.
    Reduced { rule: RuleId, landing: &'a [u16] },
    /// The cell shifts: the token is taken, so the caller moves its
    /// position past it, and the stack is where the shift landed. The
    /// rules of the shift's landing are said, at the position after it;
    /// then the walk wants the token there.
    Shifted { landing: &'a [u16] },
    /// The input is accepted, at the end of it.
    Finished,
    /// The column is refused where the walk stands; the stack is as it was.
    Refused,
}

/// What a state does at a column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cell<'a> {
    Refuse,
    /// The token is taken.
    Shift(Landing<'a>),
    /// `len` states come off, and the state under them is gone on from
    /// by `nt`.
    Reduce { rule: RuleId, len: usize, nt: Nt },
    Accept,
}

/// A walk made of an IR and a table from a kind to its column: the
/// reductions of `kinds` after what `tape` has, or the token refused,
/// `kinds.len()` where it is the end. What is written to a tape that is
/// refused is nothing the tables say, and is the caller's to drop.
pub trait CompiledWalk: Send + Sync {
    fn walk(&self, kinds: &[u32], tape: &mut Vec<Reduction>) -> Result<(), usize>;

    /// The states on the stack once every token of `kinds` is taken,
    /// with no end of input after them; `None` where one is refused.
    /// What an error at `kinds.len()` is said from, by [`refused`].
    fn stack(&self, kinds: &[u32]) -> Option<Vec<u32>>;
}

/// Why a back end makes no walk of an IR: the machine is not one it
/// compiles for, or the IR is past what it takes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declined(pub String);

impl std::fmt::Display for Declined {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Declined {}

/// A way of running an IR.
pub trait Backend: Send + Sync {
    /// The walk of `ir`, a kind's column by `col_of`, a kind with none
    /// or past the table being a token no rule takes.
    fn walk(&self, ir: &ParseIr, col_of: &[u32]) -> Result<Arc<dyn CompiledWalk>, Declined>;

    /// Whether this backend can take advantage of a [`crate::walk_ir::WalkIr`].
    fn wants_walk_ir(&self) -> bool {
        false
    }

    /// The structured walk of `walk_ir`, falling back to `ir` by default.
    fn walk_structured(
        &self,
        walk_ir: &crate::walk_ir::WalkIr,
        ir: &ParseIr,
        col_of: &[u32],
    ) -> Result<Arc<dyn CompiledWalk>, Declined> {
        let _ = walk_ir;
        self.walk(ir, col_of)
    }

    /// The scan of `ir` with the kinds `ignored` says left out, which
    /// may keep the IR, shared. A back end that has none of its own
    /// gives the interpreter's.
    fn scan(&self, ir: &Arc<LexIr>, ignored: &[bool]) -> Result<Arc<dyn CompiledScan>, Declined> {
        if let Err(why) = ir.verify() {
            return Err(Declined(format!("invalid lexer IR: {why}")));
        }
        if ignored.len() < ir.kinds() {
            return Err(Declined("ignored mask shorter than lexer kind count".to_string()));
        }
        Ok(Arc::new(crate::ir::Interpreted { ir: (**ir).clone(), ignored: ignored.into() }))
    }
}

/// The back end that is always there: [`ParseIr::walk`].
pub struct Interp;

struct Interpreted {
    ir: ParseIr,
    col_of: Box<[u32]>,
}

impl CompiledWalk for Interpreted {
    fn walk(&self, kinds: &[u32], tape: &mut Vec<Reduction>) -> Result<(), usize> {
        run_u32(
            &self.ir.cells,
            &self.ir.gotos,
            &self.ir.after,
            Ghost::assume_new(),
            self.ir.col_bits,
            self.ir.nt_bits,
            self.ir.eof,
            self.ir.nts,
            self.ir.rules,
            self.ir.initial,
            kinds,
            &self.col_of,
            tape,
            true,
        )
        .map(drop)
    }

    fn stack(&self, kinds: &[u32]) -> Option<Vec<u32>> {
        self.ir.stack(kinds, &self.col_of)
    }
}

/// The error of a walk refused at token `pos`, `lr` being the tables its
/// IR was made of, `stack` the walk's once the tokens before `pos` are
/// taken ([`CompiledWalk::stack`]) and `last` the column of the one
/// before it. That stack is the tables' but at its top: where a shift
/// landed in a state left by one rule alone, of one symbol, the walk
/// wrote the rule and went on with no token looked at, where the tables
/// reduce only by the tokens that may follow. So the top is put back to
/// the state the shift led to, under which the tables ask each column.
#[cold]
pub fn refused<Ex: Ord + Clone, Pn: Ord + Clone, Pr: Ord + Clone, Nd: Ord + Clone>(
    lr: &Lr<Ex, Pn, Pr, Nd>,
    stack: &[u32],
    last: Option<u32>,
    pos: usize,
) -> crate::lr::ParseError<Ex, Pn> {
    use crate::lr::Walk;
    let mut stack = stack.to_vec();
    if let (Some(last), [.., under, top]) = (last, &mut stack[..])
        && let Action::Shift(to) = lr.plan().action(*under as usize, Col(last))
    {
        *top = to;
    }
    let plan = lr.plan();
    ParseError { pos, expected: lr.expected_over(plan.cols(), &stack).into_iter().map(|col| plan.term(Col(col as u32))).collect() }
}

impl Backend for Interp {
    fn walk(&self, ir: &ParseIr, col_of: &[u32]) -> Result<Arc<dyn CompiledWalk>, Declined> {
        ir.verify().map_err(|why| Declined(format!("the IR does not hold: {why}")))?;
        Ok(Arc::new(Interpreted { ir: ir.clone(), col_of: col_of.into() }))
    }
}

/// The state a step ends in from bit 2, how many rules are written on
/// the way to it from bit 24, and where in `after` they are from bit 32.
fn landing(state: u32, rules: &[u16], after: &mut Vec<u16>) -> u64 {
    let start = after.len() as u64;
    after.extend_from_slice(rules);
    (state as u64) << 2 | (rules.len() as u64) << 24 | start << 32
}

impl ParseIr {
    /// The IR of tables, or `None` where a cell has no bits for them.
    pub fn of<Ex: Ord + Clone, Pn: Ord + Clone, Pr: Ord + Clone, Nd: Ord + Clone>(lr: &Lr<Ex, Pn, Pr, Nd>) -> Option<ParseIr> {
        let plan = lr.plan();
        let (states, cols, nts) = (plan.states(), plan.cols(), plan.nonterminals());
        if states > STATES || plan.rules() > 1 << 16 || (0..plan.rules()).any(|rule| plan.rule_len(RuleId(rule as u16)) >= LEN) {
            return None;
        }
        // The rule a state is left by whatever comes next, of one symbol.
        let alone: Vec<Option<u32>> = (0..states)
            .map(|state| {
                let mut rules = (0..cols).filter_map(|col| match plan.action(state, Col(col as u32)) {
                    Action::Error => None,
                    Action::Reduce(rule) => Some(Some(rule)),
                    _ => Some(None),
                });
                let first = rules.next()??;
                (rules.all(|rule| rule == Some(first)) && plan.rule_len(RuleId(first as u16)) == 1).then_some(first)
            })
            .collect();
        let mut after = Vec::new();
        let rule_lhs: Vec<u32> = (0..plan.rules()).map(|r| plan.rule_lhs(RuleId(r as u16)).0).collect();
        let mut goto_row: Vec<Option<u32>> = vec![None; nts];
        // From `under`, gone on to `next`: the rules that follow of themselves.
        let mut land = |under: usize, start_next: u32, goto_row: &[Option<u32>]| -> Option<u64> {
            let mut next = start_next;
            let mut rules = Vec::new();
            while let Some(rule) = alone[next as usize] {
                // The augmented start is no nonterminal of the gotos.
                let nt = plan.rule_lhs(RuleId(rule as u16));
                let Some(on) = ((nt.0 as usize) < nts).then(|| plan.goto(under, nt)).flatten() else { break };
                if rules.len() == AFTER {
                    break;
                }
                rules.push(rule as u16);
                next = on;
            }
            if !rules.is_empty()
                && !verify_unit_landing_chain(&alone, &rule_lhs, goto_row, start_next, &rules, next)
            {
                return None;
            }
            Some(landing(next, &rules, &mut after))
        };
        let (col_bits, nt_bits) = (cols.next_power_of_two().trailing_zeros(), nts.max(1).next_power_of_two().trailing_zeros());
        let mut cells = vec![0; states << col_bits];
        let mut gotos = vec![0; states << nt_bits];
        for state in 0..states {
            for nt in 0..nts {
                goto_row[nt] = plan.goto(state, Nt(nt as u32));
            }
            for col in 0..cols {
                cells[state << col_bits | col] = match plan.action(state, Col(col as u32)) {
                    Action::Error => 0,
                    Action::Shift(next) => land(state, next, &goto_row)? | SHIFT,
                    Action::Reduce(rule) => {
                        let rule = rule as usize;
                        (rule as u64) << 2 | (plan.rule_len(RuleId(rule as u16)) as u64) << 19 | (plan.rule_lhs(RuleId(rule as u16)).0 as u64) << 32 | REDUCE
                    }
                    Action::Accept => ACCEPT,
                };
            }
            for nt in 0..nts {
                if let Some(next) = goto_row[nt] {
                    gotos[state << nt_bits | nt] = land(state, next, &goto_row)? | SHIFT;
                }
            }
        }
        let mut depths = vec![0u32; states];
        let initial = plan.initial() as usize;
        if initial < states {
            let mut queue = std::collections::VecDeque::new();
            depths[initial] = 1;
            queue.push_back(initial);
            while let Some(state) = queue.pop_front() {
                let next_depth = depths[state] + 1;
                for col in 0..cols {
                    if let Action::Shift(next) = plan.action(state, Col(col as u32)) {
                        let next = next as usize;
                        if next < states && depths[next] == 0 {
                            depths[next] = next_depth;
                            queue.push_back(next);
                        }
                    }
                }
                for nt in 0..nts {
                    if let Some(next) = plan.goto(state, Nt(nt as u32)) {
                        let next = next as usize;
                        if next < states && depths[next] == 0 {
                            depths[next] = next_depth;
                            queue.push_back(next);
                        }
                    }
                }
            }
        }
        Some(ParseIr {
            cells: cells.into(),
            gotos: gotos.into(),
            after: after.into(),
            col_bits,
            nt_bits,
            eof: cols - 1,
            nts,
            rules: plan.rules(),
            initial: plan.initial(),
            depths: depths.into(),
        })
    }

    pub fn states(&self) -> usize {
        self.cells.len().checked_shr(self.col_bits).unwrap_or(0)
    }

    /// The columns, the last the end of input.
    pub fn cols(&self) -> usize {
        self.eof + 1
    }

    /// The column of the end of input, the last of a row: what a step is
    /// given for it, and the past what a kind's column has to be to name
    /// a token the tables take.
    pub fn eof(&self) -> usize {
        self.eof
    }

    pub fn nonterminals(&self) -> usize {
        self.nts
    }

    pub fn rules(&self) -> usize {
        self.rules
    }

    pub fn initial(&self) -> usize {
        self.initial as usize
    }

    /// One step of the walk for a caller that keeps its own stack, as the
    /// macros' `Parser` sessions do a token at a time: the stack's top is
    /// the walk's state, [`initial`](ParseIr::initial) on an empty one,
    /// and under it a state for each symbol taken, as every step leaves
    /// it. `col` is the column of the token at the caller's position, or
    /// [`eof`](ParseIr::eof) for the end of input; a step is proved never
    /// to take more off the stack than it has, and lands where the tables
    /// do. The position is the caller's, moved past the token by a
    /// [`Step::Shifted`]; what a step says, the caller says: the rule of a
    /// reduction, then the rules of its landing, each at the position.
    #[inline(always)]
    pub fn step(&self, stack: &mut Vec<u32>, col: usize) -> Step<'_> {
        match step_u32(
            &self.cells,
            &self.gotos,
            &self.after,
            Ghost::assume_new(),
            self.col_bits,
            self.nt_bits,
            self.eof,
            self.nts,
            self.rules,
            self.initial,
            stack,
            col,
        ) {
            Taken::Reduced { rule, start, count } => Step::Reduced { rule, landing: &self.after[start..start + count] },
            Taken::Shifted { start, count } => Step::Shifted { landing: &self.after[start..start + count] },
            Taken::Finished => Step::Finished,
            Taken::Refused => Step::Refused,
        }
    }

    fn landed(&self, landing: u64) -> Landing<'_> {
        let (start, rules) = ((landing >> 32) as usize, (landing >> 24 & 0xFF) as usize);
        Landing { state: (landing >> 2) as usize & (STATES - 1), rules: &self.after[start..start + rules] }
    }

    pub fn cell(&self, state: usize, col: Col) -> Cell<'_> {
        // A column past the end of input, or a state or a column the
        // cells have not, is refused and not read past its row.
        let Some(cell) = (state < self.states() && col.0 as usize <= self.eof)
            .then(|| self.cells.get(state << self.col_bits | col.0 as usize))
            .flatten()
            .copied()
        else {
            return Cell::Refuse;
        };
        match cell & KIND {
            SHIFT => Cell::Shift(self.landed(cell)),
            REDUCE => Cell::Reduce { rule: RuleId((cell >> 2) as u16), len: (cell >> 19 & (LEN as u64 - 1)) as usize, nt: Nt((cell >> 32) as u32) },
            ACCEPT => Cell::Accept,
            _ => Cell::Refuse,
        }
    }

    /// Where `state` goes on to by a nonterminal, if it does: `None`
    /// for one the gotos have not, as for a state they have not.
    pub fn goto(&self, state: usize, nt: Nt) -> Option<Landing<'_>> {
        if state >= self.states() {
            return None;
        }
        let cell = *self
            .gotos
            .get(state << self.nt_bits | nt.0 as usize)
            .filter(|_| (nt.0 as usize) < self.nts)?;
        (cell & KIND == SHIFT).then(|| self.landed(cell))
    }

    /// That the table dimensions, shift widths, and every state, rule,
    /// nonterminal, and landing are in bounds, `eof` never shifts, and
    /// the per-state stack-depth certificate guarantees no reduction can
    /// underflow the stack: what a back end checks once at construction
    /// time. An IR [`ParseIr::of`] gave passes.
    pub fn verify(&self) -> Result<(), String> {
        verify_tables(
            &self.cells,
            &self.gotos,
            &self.after,
            &self.depths,
            self.col_bits,
            self.nt_bits,
            self.eof,
            self.nts,
            self.rules,
            self.initial,
        )
        .map_err(VerifyError::into_message)
    }

    /// How many shifts and gotos there are, and how many of them go on
    /// through a rule with no load.
    pub fn census(&self) -> (usize, usize) {
        let steps = self.cells.iter().chain(self.gotos.iter()).filter(|cell| *cell & KIND == SHIFT);
        steps.fold((0, 0), |(all, on), cell| (all + 1, on + usize::from(cell >> 24 & 0xFF != 0)))
    }

    /// The reductions of `kinds`, each kind's column by `col_of`, a kind
    /// with none being a token no rule takes; or the token the tables
    /// refuse, `kinds.len()` where it is the end they refuse. What is
    /// written to a tape that is refused is not the tables' own.
    ///
    /// Does not re-verify the IR per parse: callers constructing a
    /// [`ParseIr`] outside [`ParseIr::of`] must hold it to
    /// [`ParseIr::verify`] first (as [`Interp::walk`] and JIT backends
    /// do at construction time).
    pub fn walk<K: Copy + Into<u32>, C: Copy + Into<u32>>(&self, kinds: &[K], col_of: &[C], tape: &mut Vec<Reduction>) -> Result<(), usize> {
        self.run(kinds, col_of, tape, true).map(drop)
    }

    /// [`CompiledWalk::stack`] of the interpreter: the walk run again
    /// with no end of input after the kinds, its tape thrown away, cold
    /// — a refusal's stack, asked only where one is said.
    #[cold]
    pub(crate) fn stack(&self, kinds: &[u32], col_of: &[u32]) -> Option<Vec<u32>> {
        run_u32(
            &self.cells,
            &self.gotos,
            &self.after,
            Ghost::assume_new(),
            self.col_bits,
            self.nt_bits,
            self.eof,
            self.nts,
            self.rules,
            self.initial,
            kinds,
            col_of,
            &mut Vec::new(),
            false,
        )
        .ok()
    }

    /// One walk of `kinds`, each kind's column by `col_of`:
    /// [`ParseIr::walk`] where `end` is set — the end of input taken
    /// after the kinds — and [`ParseIr::stack`] where it is not, which
    /// stops with the stack once every kind is taken. What it writes to
    /// `tape` is the walk's; `stack`'s is nothing it says. The same fold
    /// of [`ParseIr::step`] as [`run_u32`], for kinds and columns of any
    /// width.
    fn run<K: Copy + Into<u32>, C: Copy + Into<u32>>(&self, kinds: &[K], col_of: &[C], tape: &mut Vec<Reduction>, end: bool) -> Result<Vec<u32>, usize> {
        if kinds.len() > u32::MAX as usize {
            return Err(u32::MAX as usize);
        }
        let mut stack: Vec<u32> = Vec::with_capacity(64);
        stack.push(self.initial);
        let mut pos = 0;
        loop {
            let col = match kinds.get(pos) {
                Some(kind) => match col_of.get((*kind).into() as usize).map(|col| (*col).into() as usize) {
                    Some(col) if col < self.eof => col,
                    _ => return Err(pos),
                },
                None if end => self.eof,
                None => return Ok(stack),
            };
            match self.step(&mut stack, col) {
                Step::Reduced { rule, landing } => {
                    tape.push(Reduction { rule, end: pos as u32 });
                    tape.extend(landing.iter().map(|rule| Reduction { rule: RuleId(*rule), end: pos as u32 }));
                }
                Step::Shifted { landing } => {
                    pos += 1;
                    tape.extend(landing.iter().map(|rule| Reduction { rule: RuleId(*rule), end: pos as u32 }));
                }
                Step::Finished => return Ok(stack),
                Step::Refused => return Err(pos),
            }
        }
    }
}

impl ParseIr {
    /// The Rust of this IR as a constant, [`baked`] being at `core`'s
    /// `ir_walk::baked`: an expression, equal to this IR.
    pub fn bake(&self, core: &str) -> String {
        let list = |items: &mut dyn Iterator<Item = String>| items.collect::<Vec<_>>().join(",");
        format!(
            "{core}::ir_walk::baked::parse_ir(&[{}], &[{}], &[{}], &[{}], {}, {}, {}, {}, {}, {})",
            list(&mut self.cells.iter().map(u64::to_string)),
            list(&mut self.gotos.iter().map(u64::to_string)),
            list(&mut self.after.iter().map(u16::to_string)),
            list(&mut self.depths.iter().map(u32::to_string)),
            self.col_bits,
            self.nt_bits,
            self.eof,
            self.nts,
            self.rules,
            self.initial,
        )
    }
}

/// What a baked [`ParseIr`] is made of, for the macros: the tables
/// borrowed, nothing checked, the macro having made them of tables it
/// checked.
#[doc(hidden)]
pub mod baked {
    use super::*;

    #[allow(clippy::too_many_arguments)]
    pub const fn parse_ir(
        cells: &'static [u64],
        gotos: &'static [u64],
        after: &'static [u16],
        depths: &'static [u32],
        col_bits: u32,
        nt_bits: u32,
        eof: usize,
        nts: usize,
        rules: usize,
        initial: u32,
    ) -> ParseIr {
        ParseIr {
            cells: Cow::Borrowed(cells),
            gotos: Cow::Borrowed(gotos),
            after: Cow::Borrowed(after),
            col_bits,
            nt_bits,
            eof,
            nts,
            rules,
            initial,
            depths: Cow::Borrowed(depths),
        }
    }
}

#[cfg(kani)]
mod proofs;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cfg::{Grammar, Sym};

    /// Sums of products with brackets: rules of one symbol down the
    /// tiers, and rules of three.
    fn sums() -> Lr<char, &'static str, u8, &'static str> {
        use Sym::{Exact as E, NonTerm as N, Payload as P};
        let g = Grammar::from_prods([
            ("sum", "sum", Some(0), vec![N("sum"), E('+'), N("product")]),
            ("sum", "sum", Some(1), vec![N("product")]),
            ("product", "product", Some(2), vec![N("product"), E('*'), N("atom")]),
            ("product", "product", Some(3), vec![N("atom")]),
            ("atom", "atom", Some(4), vec![P("n")]),
            ("atom", "atom", Some(5), vec![E('('), N("sum"), E(')')]),
        ])
        .expect("a grammar");
        Lr::try_compile(&g.checked(&"sum").unwrap()).expect("LR(1)")
    }

    #[test]
    fn the_walk_writes_the_tapes_of_the_tables() {
        let lr = sums();
        let ir = ParseIr::of(&lr).expect("cells hold it");
        let (steps, on) = ir.census();
        assert!(on > 0 && on < steps, "{on} of {steps}");
        let plan = lr.plan();
        let col = |c: char| (0..plan.cols() - 1).find(|col| match plan.term(Col(*col as u32)) {
            crate::lr::ExpectedTerm::Term(crate::lr::Term::Exact(e)) => e == c,
            crate::lr::ExpectedTerm::Term(crate::lr::Term::Payload(_)) => c == 'n',
            crate::lr::ExpectedTerm::Eof => false,
        });
        // A kind is its column; one kind more has none.
        let col_of: Vec<u32> = (0..plan.cols() as u32 - 1).chain([u32::MAX]).collect();
        let none = plan.cols() as u32 - 1;
        // Every text of seven of these, so every refusal a short text has.
        let alphabet = ['n', '+', '*', '(', ')', '?'];
        let (mut taken, mut refused) = (0, 0);
        for len in 0..=7u32 {
            for mut code in 0..alphabet.len().pow(len) {
                let kinds: Vec<u32> = (0..len)
                    .map(|_| {
                        let c = alphabet[code % alphabet.len()];
                        code /= alphabet.len();
                        col(c).map_or(none, |col| col as u32)
                    })
                    .collect();
                let cols: Vec<u32> = kinds.iter().map(|kind| col_of[*kind as usize]).collect();
                let (mut by_tables, mut by_ir) = (Vec::new(), Vec::new());
                match (lr.parse_cols(&cols, &mut by_tables), ir.walk(&kinds, &col_of, &mut by_ir)) {
                    (Ok(()), Ok(())) => {
                        assert_eq!(by_tables, by_ir, "{kinds:?}");
                        taken += 1;
                    }
                    (Err(e), Err(pos)) => {
                        assert_eq!(e.pos, pos, "{kinds:?}");
                        // Said from the walk's stack as the tables say it.
                        let stack = ir.stack(&kinds[..pos], &col_of).expect("taken to the token refused");
                        assert_eq!(super::refused(&lr, &stack, pos.checked_sub(1).map(|at| cols[at]), pos), e, "{kinds:?}");
                        refused += 1;
                    }
                    (tables, ir) => panic!("{kinds:?}: the tables {tables:?}, the IR {ir:?}"),
                }
            }
        }
        assert!(taken > 30 && refused > 100_000, "{taken} taken, {refused} refused");
        // A kind past the table is a token no rule takes.
        assert_eq!(ir.walk(&[99u32], &col_of, &mut Vec::new()), Err(0));
        // The interpreter as a back end is that walk.
        let by_backend = Interp.walk(&ir, &col_of).unwrap();
        let (n, plus) = (col('n').unwrap() as u32, col('+').unwrap() as u32);
        let (mut a, mut b) = (Vec::new(), Vec::new());
        assert_eq!(by_backend.walk(&[n, plus, n], &mut a), ir.walk(&[n, plus, n], &col_of, &mut b));
        assert_eq!(a, b);
        assert_eq!(by_backend.walk(&[n, plus], &mut a), Err(2));
    }

    /// What a session's step ended in: the walk wants the token at its
    /// position, or stopped where its callback said, or is done, or has
    /// refused the token.
    #[derive(Debug, PartialEq, Eq)]
    enum Stopped {
        NeedInput,
        Output,
        Finished,
        Refused,
    }

    /// A session over [`ParseIr::step`], as the macros' `Parser` keeps
    /// one: the stack and the position its own, the token it looks at,
    /// what a landing has still to say, and a stop after the `stop_at`-th
    /// reduction it says, as a callback pausing there would.
    struct Session<'i> {
        ir: &'i ParseIr,
        col_of: &'i [u32],
        stack: Vec<u32>,
        pos: usize,
        /// The token at `pos` if one was given and not yet shifted, the
        /// end of input if that was given, nothing if neither.
        la: Option<Option<u32>>,
        landing: &'i [u16],
        tape: Vec<Reduction>,
        stop_at: usize,
        said: usize,
    }

    impl<'i> Session<'i> {
        fn new(ir: &'i ParseIr, col_of: &'i [u32], stop_at: usize) -> Session<'i> {
            Session { ir, col_of, stack: vec![ir.initial() as u32], pos: 0, la: None, landing: &[], tape: Vec::new(), stop_at, said: 0 }
        }

        /// Says a reduction where the walk made it; whether the walk stops
        /// after it.
        fn say(&mut self, rule: RuleId) -> bool {
            self.tape.push(Reduction { rule, end: self.pos as u32 });
            self.said += 1;
            self.said == self.stop_at
        }

        /// Says the rules of a landing in order; where it stopped among
        /// them, if it did.
        fn say_landing(&mut self, rules: &'i [u16]) -> Option<&'i [u16]> {
            let mut rest = rules;
            while let [rule, after @ ..] = rest {
                rest = after;
                if self.say(RuleId(*rule)) {
                    return Some(rest);
                }
            }
            None
        }

        /// Goes on until the walk has one thing to say: `Some(la)` is a
        /// token or the end of input given, `None` nothing new.
        fn advance(&mut self, la: Option<Option<u32>>) -> Stopped {
            if la.is_some() {
                self.la = la;
            }
            if !self.landing.is_empty() {
                if let Some(rest) = self.say_landing(self.landing) {
                    self.landing = rest;
                    return Stopped::Output;
                }
                self.landing = &[];
            }
            let Some(la) = self.la else { return Stopped::NeedInput };
            let col = match la {
                Some(kind) => match self.col_of.get(kind as usize) {
                    Some(&col) if (col as usize) < self.ir.eof() => col as usize,
                    _ => return Stopped::Refused,
                },
                None => self.ir.eof(),
            };
            loop {
                match self.ir.step(&mut self.stack, col) {
                    Step::Reduced { rule, landing } => {
                        if self.say(rule) {
                            self.landing = landing;
                            return Stopped::Output;
                        }
                        if let Some(rest) = self.say_landing(landing) {
                            self.landing = rest;
                            return Stopped::Output;
                        }
                    }
                    Step::Shifted { landing } => {
                        self.la = None;
                        self.pos += 1;
                        if let Some(rest) = self.say_landing(landing) {
                            self.landing = rest;
                            return Stopped::Output;
                        }
                        return Stopped::NeedInput;
                    }
                    Step::Finished => return Stopped::Finished,
                    Step::Refused => return Stopped::Refused,
                }
            }
        }
    }

    /// The step a caller keeps the stack for walks as the fold does: the
    /// same verdict, the same tape in the same order, stopping after any
    /// one reduction and gone on from there with nothing new, on every
    /// short input over the alphabet, the refused ones too.
    #[test]
    fn a_step_at_a_time_stopping_at_any_reduction_walks_as_the_fold_does() {
        let lr = sums();
        let ir = ParseIr::of(&lr).expect("cells hold it");
        let plan = lr.plan();
        let col = |c: char| (0..plan.cols() - 1).find(|col| match plan.term(Col(*col as u32)) {
            crate::lr::ExpectedTerm::Term(crate::lr::Term::Exact(e)) => e == c,
            crate::lr::ExpectedTerm::Term(crate::lr::Term::Payload(_)) => c == 'n',
            crate::lr::ExpectedTerm::Eof => false,
        });
        let col_of: Vec<u32> = (0..plan.cols() as u32 - 1).chain([u32::MAX]).collect();
        let none = plan.cols() as u32 - 1;
        let alphabet = ['n', '+', '*', '(', ')', '?'];
        let (mut taken, mut refused, mut stopped) = (0, 0, 0);
        for len in 0..=6u32 {
            for mut code in 0..alphabet.len().pow(len) {
                let kinds: Vec<u32> = (0..len)
                    .map(|_| {
                        let c = alphabet[code % alphabet.len()];
                        code /= alphabet.len();
                        col(c).map_or(none, |col| col as u32)
                    })
                    .collect();
                let mut tape = Vec::new();
                let want = ir.walk(&kinds, &col_of, &mut tape);
                // After every reduction in turn, and after none.
                for stop_at in 0..=tape.len() {
                    let mut session = Session::new(&ir, &col_of, stop_at);
                    let mut input = kinds.iter().copied().map(Some).map(Some).chain([Some(None)]).fuse();
                    // What the session says, in turn: where it stopped, gone
                    // on from with nothing new; where it asked for a token,
                    // the next one given, and the end of input after them.
                    let verdict = loop {
                        match session.advance(None) {
                            Stopped::Output => continue,
                            Stopped::Finished => break Ok(()),
                            Stopped::Refused => break Err(session.pos),
                            Stopped::NeedInput => match input.next() {
                                Some(la) => drop(session.advance(la)),
                                None => break Err(kinds.len()),
                            },
                        }
                    };
                    assert_eq!(verdict, want, "{kinds:?}: stopped after {stop_at}");
                    assert_eq!(session.tape, tape, "{kinds:?}: stopped after {stop_at}");
                    if stop_at > 0 {
                        stopped += 1;
                    }
                }
                match want {
                    Ok(()) => taken += 1,
                    Err(_) => refused += 1,
                }
            }
        }
        assert!(taken > 10 && refused > 10_000 && stopped > 1000, "{taken} taken, {refused} refused, {stopped} stopped");
        // A kind past the table, and one no rule names, are refused where
        // they stand by the step too, with the stack as it was.
        let mut session = Session::new(&ir, &col_of, 0);
        assert_eq!(session.advance(Some(Some(99))), Stopped::Refused);
        assert_eq!((session.pos, session.tape.len()), (0, 0));
        assert_eq!(session.advance(Some(Some(none))), Stopped::Refused);
        assert_eq!(session.pos, 0);
    }

    #[test]
    fn an_ir_that_names_what_it_has_not_is_refused() {
        let ir = ParseIr::of(&sums()).expect("cells hold it");
        ir.verify().unwrap();
        // What a back end reads: every cell and goto is of the IR's own.
        for state in 0..ir.states() {
            for col in 0..ir.cols() {
                match ir.cell(state, Col(col as u32)) {
                    Cell::Shift(to) => assert!(to.state < ir.states() && to.rules.iter().all(|rule| (*rule as usize) < ir.rules)),
                    Cell::Reduce { rule, nt, .. } => assert!((rule.0 as usize) < ir.rules && ir.nonterminals() > nt.0 as usize),
                    Cell::Accept | Cell::Refuse => {}
                }
            }
        }
        let shift = ir.cells.iter().position(|cell| cell & KIND == SHIFT).unwrap();
        let reduce = ir.cells.iter().position(|cell| cell & KIND == REDUCE).unwrap();
        let goto = ir.gotos.iter().position(|cell| *cell != 0).unwrap();
        let damaged: [&dyn Fn(&mut ParseIr); 7] = [
            // A shift to a state past the last.
            &|ir| ir.cells.to_mut()[shift] = (ir.states() as u64) << 2 | SHIFT,
            // A landing by rules that are not in the table.
            &|ir| ir.cells.to_mut()[shift] |= 0xFF << 24 | 0xFFFF_FFFF << 32,
            // A reduction by a rule past the last, and to no nonterminal.
            &|ir| ir.cells.to_mut()[reduce] |= 0xFFFF << 2,
            &|ir| ir.cells.to_mut()[reduce] |= 0xFFFF << 32,
            &|ir| ir.gotos.to_mut()[goto] = (ir.states() as u64) << 2 | SHIFT,
            &|ir| ir.gotos.to_mut()[goto] = REDUCE,
            &|ir| ir.initial = ir.states() as u32,
        ];
        for (at, damage) in damaged.iter().enumerate() {
            let mut bad = ir.clone();
            damage(&mut bad);
            assert!(bad.verify().is_err(), "damage {at} is taken");
        }
    }

    #[test]
    fn what_a_reader_has_not_is_refused_not_panicked_on() {
        let ir = ParseIr::of(&sums()).expect("cells hold it");
        // A column past the end of input, a state or a column past the
        // cells, a nonterminal past the gotos: a refusal and no read
        // past a row.
        let past = ir.cols() as u32;
        assert_eq!(ir.cell(0, Col(past)), Cell::Refuse);
        assert_eq!(ir.cell(ir.states(), Col(0)), Cell::Refuse);
        assert_eq!(ir.cell(ir.states(), Col(past)), Cell::Refuse);
        assert_eq!(ir.goto(0, Nt(ir.nonterminals() as u32)), None);
        assert_eq!(ir.goto(ir.states(), Nt(u32::MAX)), None);
    }

    #[test]
    fn malformed_immediate_reduces_and_bad_shifts_are_refused_without_panic() {
        // One-state IR with immediate REDUCE pop_len=1 (would empty stack)
        let pop1 = baked::parse_ir(
            &[(1u64 << 19) | REDUCE],
            &[SHIFT],
            &[],
            &[1],
            0,
            0,
            0,
            1,
            1,
            0,
        );
        assert!(pop1.verify().is_err());
        assert!(Interp.walk(&pop1, &[]).is_err());

        // One-state IR with immediate REDUCE pop_len=2 (would underflow stack.len() - pop)
        let pop2 = baked::parse_ir(
            &[(2u64 << 19) | REDUCE],
            &[SHIFT],
            &[],
            &[1],
            0,
            0,
            0,
            1,
            1,
            0,
        );
        assert!(pop2.verify().is_err());

        // Invalid bit widths that would panic on shift
        let bad_col_bits = baked::parse_ir(&[ACCEPT], &[0], &[], &[1], usize::BITS, 0, 0, 1, 1, 0);
        assert_eq!(bad_col_bits.states(), 0);
        assert!(bad_col_bits.verify().is_err());

        let bad_nt_bits = baked::parse_ir(&[ACCEPT], &[0], &[], &[1], 0, u32::MAX, 0, 1, 1, 0);
        assert!(bad_nt_bits.verify().is_err());

        // Overflowing / out-of-bounds landing slice
        let bad_landing = baked::parse_ir(
            &[(u32::MAX as u64) << 32 | (0xFF << 24) | SHIFT],
            &[0],
            &[],
            &[1],
            0,
            0,
            0,
            1,
            1,
            0,
        );
        assert!(bad_landing.verify().is_err());

        // Forged depth certificate: initial != 1, or shift jumping more than +1
        let forged_init = baked::parse_ir(&[(1u64 << 19) | REDUCE], &[SHIFT], &[], &[2], 0, 0, 0, 1, 1, 0);
        assert!(forged_init.verify().is_err());

        let forged_jump = baked::parse_ir(
            &[(1u64 << 2) | SHIFT, (2u64 << 19) | REDUCE],
            &[0, 0],
            &[],
            &[1, 3],
            0,
            0,
            0,
            1,
            1,
            0,
        );
        assert!(forged_jump.verify().is_err());

        // Empty goto when state 0 has depth > 2 (initial = 1)
        let bad_empty_goto = baked::parse_ir(
            &[ACCEPT, (0u64 << 2) | SHIFT],
            &[0, 0],
            &[],
            &[3, 1],
            0,
            0,
            0,
            1,
            1,
            1,
        );
        assert!(bad_empty_goto.verify().is_err());
    }

    #[test]
    fn empty_productions_and_multi_depth_nonterminals_pass_verify() {
        use Sym::{Exact as E, NonTerm as N};
        // Grammar with an empty production (zero-pop reduce) and a shared
        // nonterminal `a` reduced at different stack depths.
        let g: Grammar<char, &'static str, &'static str, u8, &'static str> = Grammar::from_prods([
            ("s", "s", Some(0u8), vec![N("a")]),
            ("s", "s", Some(1), vec![E('x'), E('y'), E('z'), N("a")]),
            ("a", "a", Some(2), vec![E('a')]),
            ("a", "a", Some(3), vec![]),
        ])
        .expect("a grammar");
        let lr = Lr::try_compile(&g.checked(&"s").unwrap()).expect("LR(1)");
        let ir = ParseIr::of(&lr).expect("cells hold it");
        ir.verify().expect("valid LR(1) grammar must pass verify");
    }
}
