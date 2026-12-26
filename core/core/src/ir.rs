//! The lexer's IR: what every way of running a lexer is given, the
//! interpreter here, the Rust the macros print, a JIT.
//!
//! A [`LexIr`] is, for each mode, the merged automaton of the mode's
//! tokens over bytes, trimmed, and for some of its states the [`Way`]
//! past them. The automaton is what the lexer means; a way is a fact of
//! one state's own row, so it is checked against that row and nothing
//! else ([`LexIr::verify`]), and a lexer run by its ways reads what the
//! automaton walked a byte a step reads.
//!
//! States are numbered so that one compare tells a plain state from the
//! rest: 0 is dead, then the plain states, walked a byte a step, then
//! the states with a way, then the final ones, which accept and lead
//! nowhere, so a token ends there with no byte read after it.
//!
//! One rule runs every mode: walk from the start, remember the last
//! state that accepted, and when no state follows give that token, or
//! say where the lexer is stuck. A longest match, a keyword that is
//! also a name's prefix and a token that ends early are that rule and
//! need none of their own.
//!
//! An IR is made only of a lexer that was built, so held to the six
//! construction checks: [`LexIr::of_text`], [`LexIr::of_raw`],
//! [`LexIr::of_modes`]. [`LexIr::print`] is the other side of the
//! lexer, tokens to the text that lexes back to them.

use std::borrow::Cow;

use crate::bytes::{ByteDfa, ByteLexer, MergedByteDfa, Step};
use crate::lex::{ByteSet, Expected, LexError, Lexer, Spanned};
use crate::modes::{ModeStack, ModedByteLexer, ModedLexError, ModedLexer, Transition};
use vstd::prelude::*;

verus! {

/// A set of `(mode, state, pos)` known not to reach any token.

pub const FAR_TAIL: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AutomatonVerifyError {
    BadSizes,
    BadDeadOrStart,
    TargetOrKindOutOfRange,
    BadFinal { state: usize },
}

pub(crate) open spec fn wf_automaton(
    trans: Seq<u16>,
    accept: Seq<u16>,
    plain: usize,
    first_final: usize,
    start: u16,
    ways_len: usize,
    kinds: u32,
) -> bool {
    let n = accept.len();
    n >= 1
        && trans.len() == n * 256
        && trans.len() <= usize::MAX
        && plain < first_final
        && first_final <= n
        && ways_len == first_final - plain - 1
        && start != 0
        && (start as int) < n
        && accept[0] == 0
        && (forall|b: int| 0 <= b < 256 ==> trans[b] == 0)
        && (forall|i: int| 0 <= i < trans.len() ==> (trans[i] as int) < n)
        && (forall|s: int| 0 <= s < n ==> (accept[s] as int) <= kinds as int)
        && (forall|s: int| first_final <= s < n ==>
            accept[s] != 0 && (forall|b: int| 0 <= b < 256 ==> #[trigger] trans[s * 256 + b] == 0))
}

pub(crate) fn verify_automaton_tables(
    trans: &[u16],
    accept: &[u16],
    plain: usize,
    first_final: usize,
    start: u16,
    ways_len: usize,
    kinds: u32,
) -> (res: Result<(), AutomatonVerifyError>)
    ensures
        res is Ok ==> wf_automaton(trans@, accept@, plain, first_final, start, ways_len, kinds),
    no_unwind
{
    let n = accept.len();
    if n == 0 || plain >= first_final || first_final > n || ways_len != first_final - plain - 1 {
        return Err(AutomatonVerifyError::BadSizes);
    }
    match n.checked_mul(256) {
        Some(len) if len == trans.len() => {}
        _ => return Err(AutomatonVerifyError::BadSizes),
    }
    if start == 0 || (start as usize) >= n || accept[0] != 0 {
        return Err(AutomatonVerifyError::BadDeadOrStart);
    }
    let mut b: usize = 0;
    while b < 256
        invariant
            0 <= b <= 256,
            trans@.len() == n * 256,
            n >= 1,
            forall|k: int| 0 <= k < b ==> trans@[k] == 0,
        decreases 256 - b,
    {
        if trans[b] != 0 {
            return Err(AutomatonVerifyError::BadDeadOrStart);
        }
        b += 1;
    }
    let mut i: usize = 0;
    while i < trans.len()
        invariant
            0 <= i <= trans@.len(),
            forall|k: int| 0 <= k < i ==> (trans@[k] as int) < n,
        decreases trans@.len() - i,
    {
        if (trans[i] as usize) >= n {
            return Err(AutomatonVerifyError::TargetOrKindOutOfRange);
        }
        i += 1;
    }
    let mut s: usize = 0;
    while s < n
        invariant
            0 <= s <= n == accept@.len(),
            forall|k: int| 0 <= k < s ==> (accept@[k] as int) <= kinds as int,
        decreases n - s,
    {
        if (accept[s] as u32) > kinds {
            return Err(AutomatonVerifyError::TargetOrKindOutOfRange);
        }
        s += 1;
    }
    let mut s: usize = first_final;
    while s < n
        invariant
            first_final <= s <= n == accept@.len(),
            trans@.len() == n * 256,
            trans@.len() <= usize::MAX,
            forall|st: int| first_final <= st < s ==>
                accept@[st] != 0 && (forall|k: int| 0 <= k < 256 ==> #[trigger] trans@[st * 256 + k] == 0),
        decreases n - s,
    {
        if accept[s] == 0 {
            return Err(AutomatonVerifyError::BadFinal { state: s });
        }
        let row = s * 256;
        let mut b: usize = 0;
        while b < 256
            invariant
                first_final <= s < n == accept@.len(),
                0 <= b <= 256,
                row == s * 256,
                row + 256 <= trans@.len(),
                trans@.len() <= usize::MAX,
                forall|k: int| 0 <= k < b ==> #[trigger] trans@[row + k] == 0,
            decreases 256 - b,
        {
            if trans[row + b] != 0 {
                return Err(AutomatonVerifyError::BadFinal { state: s });
            }
            b += 1;
        }
        s += 1;
    }
    Ok(())
}

/// Byte-by-byte longest-match, token-priority DFA semantics.
pub(crate) open spec fn dfa_walk(
    trans: Seq<u16>,
    accept: Seq<u16>,
    bytes: Seq<u8>,
    state: int,
    i: int,
    best: Option<(int, int)>,
) -> (bool, Option<(int, int)>)
    decreases bytes.len() - i,
{
    if i >= bytes.len() {
        (true, best)
    } else {
        let next = trans[state * 256 + bytes[i] as int] as int;
        if next == 0 {
            (false, best)
        } else {
            let new_best = if accept[next] != 0 {
                Some((accept[next] as int - 1, i + 1))
            } else {
                best
            };
            dfa_walk(trans, accept, bytes, next, i + 1, new_best)
        }
    }
}

/// Skipping any self-loop run `bytes[i..j]` at `state` and updating `best`
/// At a final state (`state >= first_final`), no byte can extend the match:
/// for every extension `ext`, the longest match stays `Some((accept[state] - 1, i))`.
pub(crate) proof fn lemma_final_state_stops(
    trans: Seq<u16>,
    accept: Seq<u16>,
    plain: usize,
    first_final: usize,
    start: u16,
    ways_len: usize,
    kinds: u32,
    bytes: Seq<u8>,
    ext: Seq<u8>,
    state: int,
    i: int,
)
    requires
        wf_automaton(trans, accept, plain, first_final, start, ways_len, kinds),
        first_final <= state < accept.len(),
        0 <= i <= bytes.len(),
    ensures
        dfa_walk(trans, accept, bytes + ext, state, i, Some((accept[state] as int - 1, i))).1
            == Some((accept[state] as int - 1, i)),
        (i < (bytes + ext).len()) ==>
            !dfa_walk(trans, accept, bytes + ext, state, i, Some((accept[state] as int - 1, i))).0,
{
}

/// If `dfa_walk` reaches dead state 0 (`!live`) within `bytes`, then appending
/// any suffix `ext` produces the exact same `(false, best)` result.
pub(crate) proof fn lemma_dfa_walk_dead_prefix_invariant(
    trans: Seq<u16>,
    accept: Seq<u16>,
    bytes: Seq<u8>,
    ext: Seq<u8>,
    state: int,
    i: int,
    best: Option<(int, int)>,
)
    requires
        accept.len() >= 1,
        trans.len() == accept.len() * 256,
        forall|k: int| 0 <= k < trans.len() ==> (trans[k] as int) < accept.len(),
        0 <= state < accept.len(),
        0 <= i <= bytes.len(),
        !dfa_walk(trans, accept, bytes, state, i, best).0,
    ensures
        dfa_walk(trans, accept, bytes + ext, state, i, best)
            == dfa_walk(trans, accept, bytes, state, i, best),
    decreases bytes.len() - i,
{
    if i < bytes.len() {
        assert((bytes + ext)[i] == bytes[i]);
        let next = trans[state * 256 + bytes[i] as int] as int;
        if next != 0 {
            let new_best = if accept[next] != 0 {
                Some((accept[next] as int - 1, i + 1))
            } else {
                best
            };
            lemma_dfa_walk_dead_prefix_invariant(trans, accept, bytes, ext, next, i + 1, new_best);
        }
    }
}

/// Every step of `dfa_walk` only keeps or increases the end position of `best`.
pub(crate) proof fn lemma_dfa_walk_end_ge(
    trans: Seq<u16>,
    accept: Seq<u16>,
    bytes: Seq<u8>,
    state: int,
    i: int,
    best: Option<(int, int)>,
)
    requires
        accept.len() >= 1,
        trans.len() == accept.len() * 256,
        forall|k: int| 0 <= k < trans.len() ==> (trans[k] as int) < accept.len(),
        0 <= state < accept.len(),
        0 <= i <= bytes.len(),
        best matches Some((_, e)) && e <= i,
    ensures
        dfa_walk(trans, accept, bytes, state, i, best).1 matches Some((_, e2))
            && match best {
                Some((_, e)) => e2 >= e,
                None => false,
            },
    decreases bytes.len() - i,
{
    if i < bytes.len() {
        let next = trans[state * 256 + bytes[i] as int] as int;
        if next != 0 {
            let new_best = if accept[next] != 0 {
                Some((accept[next] as int - 1, i + 1))
            } else {
                best
            };
            lemma_dfa_walk_end_ge(trans, accept, bytes, next, i + 1, new_best);
        }
    }
}

/// If a walk starting at `(state, i)` with `best = Some((_, end))` and
/// `i >= end` never improves `best`, then it never visits any accepting state
/// before stopping, so it preserves *every* caller's `any_best`.
pub(crate) proof fn lemma_dfa_walk_past_last_accept(
    trans: Seq<u16>,
    accept: Seq<u16>,
    bytes: Seq<u8>,
    state: int,
    i: int,
    best: Option<(int, int)>,
    end: int,
    any_best: Option<(int, int)>,
)
    requires
        accept.len() >= 1,
        trans.len() == accept.len() * 256,
        forall|k: int| 0 <= k < trans.len() ==> (trans[k] as int) < accept.len(),
        0 <= state < accept.len(),
        0 <= i <= bytes.len(),
        best matches Some((_, e)) && e == end,
        i >= end,
        dfa_walk(trans, accept, bytes, state, i, best).1 == best,
    ensures
        dfa_walk(trans, accept, bytes, state, i, any_best).1 == any_best,
    decreases bytes.len() - i,
{
    if i < bytes.len() {
        let next = trans[state * 256 + bytes[i] as int] as int;
        if next != 0 {
            if accept[next] != 0 {
                let nb = Some((accept[next] as int - 1, i + 1));
                lemma_dfa_walk_end_ge(trans, accept, bytes, next, i + 1, nb);
                assert(false);
            }
            lemma_dfa_walk_past_last_accept(trans, accept, bytes, next, i + 1, best, end, any_best);
        }
    }
}

/// Explicit cursor precondition for `LexIr::scan_step`.
pub(crate) open spec fn scan_step_cursor_ok(chunk_len: usize, base: u64, pos: u64) -> bool {
    pos >= base
        && (pos - base) <= chunk_len as u64
        && base <= u64::MAX - chunk_len as u64
}

pub(crate) proof fn lemma_scan_step_cursor_safe(chunk_len: usize, base: u64, pos: u64, end: usize)
    requires
        scan_step_cursor_ok(chunk_len, base, pos),
        end <= chunk_len,
    ensures
        ((pos - base) as usize) <= chunk_len,
        base + (end as u64) <= u64::MAX,
{
}

#[allow(dead_code)]
#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExByteSet(crate::lex::ByteSet);

#[allow(dead_code)]
#[verifier::external_type_specification]
pub struct ExWay(Way);

pub(crate) uninterp spec fn wf_ways(
    trans: Seq<u16>,
    ways: Seq<Way>,
    plain: usize,
    first_final: usize,
    whole: bool,
) -> bool;

#[inline(always)]
fn skip_high_bit(bytes: &[u8], mut i: usize) -> (j: usize)
    requires
        i <= bytes@.len(),
    ensures
        i <= j <= bytes@.len(),
        forall|k: int| i <= k < j ==> bytes@[k] < 0x80,
    no_unwind
{
    let len = bytes.len();
    let ghost start = i;
    while i < len && bytes[i] < 0x80
        invariant
            start <= i <= len == bytes@.len(),
            forall|k: int| start <= k < i ==> bytes@[k] < 0x80,
        decreases len - i,
    {
        i += 1;
    }
    i
}

#[inline(always)]
fn skip_range(bytes: &[u8], mut i: usize, lo: u8, hi: u8) -> (j: usize)
    requires
        i <= bytes@.len(),
        lo <= hi,
    ensures
        i <= j <= bytes@.len(),
        forall|k: int| i <= k < j ==> lo <= #[trigger] bytes@[k] <= hi,
    no_unwind
{
    let len = bytes.len();
    let ghost start = i;
    let span = hi - lo;
    while i < len && bytes[i].wrapping_sub(lo) <= span
        invariant
            start <= i <= len == bytes@.len(),
            lo <= hi,
            span == hi - lo,
            forall|k: int| start <= k < i ==> lo <= #[trigger] bytes@[k] <= hi,
        decreases len - i,
    {
        proof {
            let b = bytes@[i as int];
            assert(lo <= b <= hi) by (bit_vector)
                requires
                    lo <= hi,
                    span == hi - lo,
                    b.wrapping_sub(lo) <= span;
        }
        i += 1;
    }
    i
}

pub(crate) open spec fn contains_needle(needles: Seq<u8>, n: usize, b: u8) -> bool {
    exists|idx: int| 0 <= idx < n && needles[idx] == b
}

#[inline(always)]
fn slice_contains_u8(needles: &[u8], b: u8) -> (found: bool)
    ensures
        found == contains_needle(needles@, needles@.len() as usize, b),
    no_unwind
{
    let mut k: usize = 0;
    while k < needles.len()
        invariant
            0 <= k <= needles@.len(),
            forall|idx: int| 0 <= idx < k ==> needles@[idx] != b,
        decreases needles@.len() - k,
    {
        if needles[k] == b {
            return true;
        }
        k += 1;
    }
    false
}

#[inline(always)]
fn skip_needles_ascii_tail(bytes: &[u8], mut i: usize, needles: &[u8], below: u8) -> (j: usize)
    requires
        i <= bytes@.len(),
    ensures
        i <= j <= bytes@.len(),
        forall|k: int|
            i <= k < j ==>
                bytes@[k] < 0x80
                    && bytes@[k] >= below
                    && !contains_needle(needles@, needles@.len() as usize, bytes@[k]),
    no_unwind
{
    let len = bytes.len();
    let ghost start = i;
    while i < len && bytes[i] < 0x80 && bytes[i] >= below && !slice_contains_u8(needles, bytes[i])
        invariant
            start <= i <= len == bytes@.len(),
            forall|k: int|
                start <= k < i ==>
                    bytes@[k] < 0x80
                        && bytes@[k] >= below
                        && !contains_needle(needles@, needles@.len() as usize, bytes@[k]),
        decreases len - i,
    {
        i += 1;
    }
    i
}

#[inline(always)]
#[verifier::external_body]
fn skip_way(
    ways: &[Way],
    idx: usize,
    bytes: &[u8],
    mut i: usize,
    whole: bool,
    Ghost(trans): Ghost<Seq<u16>>,
    Ghost(accept): Ghost<Seq<u16>>,
    Ghost(state): Ghost<int>,
    Ghost(plain): Ghost<usize>,
    Ghost(first_final): Ghost<usize>,
) -> (j: usize)
    requires
        idx < ways@.len(),
        i <= bytes@.len(),
        state == plain + 1 + idx,
        0 < state < accept.len(),
        trans.len() == accept.len() * 256,
        wf_ways(trans, ways@, plain, first_final, whole),
    ensures
        i <= j <= bytes@.len(),
        forall|ext: Seq<u8>, best: Option<(int, int)>|
            #[trigger] dfa_walk(trans, accept, bytes@ + ext, state, i as int, best)
                == dfa_walk(
                    trans,
                    accept,
                    bytes@ + ext,
                    state,
                    j as int,
                    if j > i && accept[state] != 0 {
                        Some((accept[state] as int - 1, j as int))
                    } else {
                        best
                    },
                ),
    no_unwind
{
    let len = bytes.len();
    match ways[idx].search() {
        Search::Every => {
            if whole {
                i = len;
            } else {
                i = skip_high_bit(bytes, i);
            }
        }
        Search::HighBit => {
            i = skip_high_bit(bytes, i);
        }
        Search::Class(stay) => {
            while i < len && stay.contains(bytes[i]) {
                i += 1;
            }
        }
        Search::Range { lo, hi } => {
            i = skip_range(bytes, i, lo, hi);
        }
        Search::Needles { needles, n, below, high } => {
            let (needles, high) = (&needles[..n], high && whole);
            if high {
                if !(i < len && (needles.contains(&bytes[i]) || bytes[i] < below)) {
                    i = crate::scan::find_any_of_below::<2>(bytes, i, needles, below);
                }
            } else {
                'words: while i + 8 <= len {
                    let v = u64::from_le_bytes(bytes[i..i + 8].try_into().unwrap());
                    if needles_swar_exit(v, needles, below) {
                        break 'words;
                    }
                    i += 8;
                }
                i = skip_needles_ascii_tail(bytes, i, needles, below);
            }
        }
    }
    i
}

pub(crate) open spec fn opt_match_int(best: Option<(usize, usize)>) -> Option<(int, int)> {
    match best {
        None => None,
        Some((k, e)) => Some((k as int, e as int)),
    }
}

#[inline(always)]
pub(crate) fn token_exec(
    trans: &[u16],
    accept: &[u16],
    ways: &[Way],
    plain: usize,
    first_final: usize,
    start: u16,
    Ghost(kinds): Ghost<u32>,
    bytes: &[u8],
    from: usize,
    whole: bool,
) -> (res: (bool, Option<(usize, usize)>))
    requires
        wf_automaton(trans@, accept@, plain, first_final, start, ways@.len() as usize, kinds),
        wf_ways(trans@, ways@, plain, first_final, whole),
        from <= bytes@.len(),
    ensures
        opt_match_int(res.1) == dfa_walk(trans@, accept@, bytes@, start as int, from as int, None).1,
        res.0 ==> dfa_walk(trans@, accept@, bytes@, start as int, from as int, None).0,
        !res.0 ==> forall|ext: Seq<u8>|
            #[trigger] dfa_walk(trans@, accept@, bytes@ + ext, start as int, from as int, None).1
                == opt_match_int(res.1),
        res.1 matches Some((k, e)) ==> k < kinds as usize && from < e <= bytes@.len(),
    no_unwind
{
    let len = bytes.len();
    let _trans_len = trans.len();
    let mut state = start as usize;
    let mut best: Option<(usize, usize)> = None;
    let mut i = from;
    while i < len
        invariant
            wf_automaton(trans@, accept@, plain, first_final, start, ways@.len() as usize, kinds),
            wf_ways(trans@, ways@, plain, first_final, whole),
            trans@.len() <= usize::MAX,
            len == bytes@.len(),
            from <= i <= len,
            0 < state < accept@.len(),
            best matches Some((k, e)) ==> k < kinds as usize && from < e <= i,
            dfa_walk(trans@, accept@, bytes@, state as int, i as int, opt_match_int(best))
                == dfa_walk(trans@, accept@, bytes@, start as int, from as int, None),
            forall|ext: Seq<u8>|
                #[trigger] dfa_walk(trans@, accept@, bytes@ + ext, state as int, i as int, opt_match_int(best))
                    == dfa_walk(trans@, accept@, bytes@ + ext, start as int, from as int, None),
        decreases len - i,
    {
        let byte = bytes[i];
        let ghost prev_state = state;
        let ghost prev_i = i;
        let ghost prev_best = best;
        state = trans[state * 256 + byte as usize] as usize;
        i += 1;
        let ghost best_at_enter: Option<(int, int)> = if accept@[state as int] != 0 {
            Some((accept@[state as int] as int - 1, i as int))
        } else {
            opt_match_int(prev_best)
        };
        proof {
            assert forall|ext: Seq<u8>|
                (bytes@ + ext)[prev_i as int] == byte
            by {};
        }
        if state.wrapping_sub(1) >= plain {
            if state == 0 {
                proof {
                    assert forall|ext: Seq<u8>|
                        #[trigger] dfa_walk(trans@, accept@, bytes@ + ext, start as int, from as int, None).1
                            == opt_match_int(best)
                    by {
                        assert((bytes@ + ext)[prev_i as int] == byte);
                        assert(dfa_walk(trans@, accept@, bytes@ + ext, prev_state as int, prev_i as int, opt_match_int(prev_best))
                            == dfa_walk(trans@, accept@, bytes@ + ext, start as int, from as int, None));
                    };
                }
                return (false, best);
            }
            if state >= first_final {
                let k = accept[state] as usize - 1;
                proof {
                    assert forall|ext: Seq<u8>|
                        #[trigger] dfa_walk(trans@, accept@, bytes@ + ext, start as int, from as int, None).1
                            == Some((k as int, i as int))
                    by {
                        assert((bytes@ + ext)[prev_i as int] == byte);
                        assert(dfa_walk(trans@, accept@, bytes@ + ext, prev_state as int, prev_i as int, opt_match_int(prev_best))
                            == dfa_walk(trans@, accept@, bytes@ + ext, start as int, from as int, None));
                        lemma_final_state_stops(
                            trans@,
                            accept@,
                            plain,
                            first_final,
                            start,
                            ways@.len() as usize,
                            kinds,
                            bytes@,
                            ext,
                            state as int,
                            i as int,
                        );
                    };
                    assert(bytes@ + Seq::<u8>::empty() =~= bytes@);
                }
                return (false, Some((k, i)));
            }
            let ghost before_skip = i;
            i = skip_way(
                ways,
                state - plain - 1,
                bytes,
                i,
                whole,
                Ghost(trans@),
                Ghost(accept@),
                Ghost(state as int),
                Ghost(plain),
                Ghost(first_final),
            );
            proof {
                let ghost best_after_skip = if i > before_skip && accept@[state as int] != 0 {
                    Some((accept@[state as int] as int - 1, i as int))
                } else {
                    best_at_enter
                };
                assert(bytes@ + Seq::<u8>::empty() =~= bytes@);
                assert(dfa_walk(trans@, accept@, bytes@ + Seq::<u8>::empty(), state as int, before_skip as int, best_at_enter)
                    == dfa_walk(trans@, accept@, bytes@ + Seq::<u8>::empty(), state as int, i as int, best_after_skip));
                assert forall|ext: Seq<u8>|
                    #[trigger] dfa_walk(trans@, accept@, bytes@ + ext, state as int, i as int, best_after_skip)
                        == dfa_walk(trans@, accept@, bytes@ + ext, start as int, from as int, None)
                by {
                    assert((bytes@ + ext)[prev_i as int] == byte);
                    assert(dfa_walk(trans@, accept@, bytes@ + ext, prev_state as int, prev_i as int, opt_match_int(prev_best))
                        == dfa_walk(trans@, accept@, bytes@ + ext, start as int, from as int, None));
                    assert(dfa_walk(trans@, accept@, bytes@ + ext, state as int, before_skip as int, best_at_enter)
                        == dfa_walk(trans@, accept@, bytes@ + ext, state as int, i as int, best_after_skip));
                };
            }
        } else {
            proof {
                assert forall|ext: Seq<u8>|
                    #[trigger] dfa_walk(trans@, accept@, bytes@ + ext, state as int, i as int, best_at_enter)
                        == dfa_walk(trans@, accept@, bytes@ + ext, start as int, from as int, None)
                by {
                    assert((bytes@ + ext)[prev_i as int] == byte);
                    assert(dfa_walk(trans@, accept@, bytes@ + ext, prev_state as int, prev_i as int, opt_match_int(prev_best))
                        == dfa_walk(trans@, accept@, bytes@ + ext, start as int, from as int, None));
                };
            }
        }
        let kind = accept[state];
        if kind != 0 {
            best = Some((kind as usize - 1, i));
        }
    }
    (true, best)
}

#[allow(dead_code)]
#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExFailed(Failed);

/// Abstract view of the `(mode, state, at)` entries recorded in a [`Failed`] set.
pub(crate) uninterp spec fn failed_entries(failed: Failed) -> Set<(usize, usize, usize)>;

/// Reps' maximal-munch memoization invariant: every recorded `(mode, state, at)`
/// reaches no accepting state on `bytes[at..]`, so any walk reaching it keeps
/// whatever `best` it already had.
pub(crate) open spec fn failed_sound(
    failed: Failed,
    mode: usize,
    trans: Seq<u16>,
    accept: Seq<u16>,
    bytes: Seq<u8>,
) -> bool {
    forall|s: usize, at: usize|
        #[trigger] failed_entries(failed).contains((mode, s, at))
            && 0 < s < accept.len()
            && at <= bytes.len()
        ==> forall|best: Option<(int, int)>|
            #[trigger] dfa_walk(trans, accept, bytes, s as int, at as int, best).1 == best
}

#[inline(always)]
#[verifier::external_body]
fn failed_set_contains(failed: &Failed, mode: usize, state: usize, at: usize) -> (res: bool)
    requires
        mode <= u16::MAX as usize,
        state <= u16::MAX as usize,
    ensures
        res == failed_entries(*failed).contains((mode, state, at)),
    no_unwind
{
    !failed.0.is_empty() && failed.has(mode, state, at)
}

#[inline(always)]
#[verifier::external_body]
fn failed_set_insert(failed: &mut Failed, mode: usize, state: usize, at: usize) -> (inserted: bool)
    requires
        mode <= u16::MAX as usize,
        state <= u16::MAX as usize,
    ensures
        failed_entries(*final(failed)) == failed_entries(*old(failed)).insert((mode, state, at)),
        inserted == !failed_entries(*old(failed)).contains((mode, state, at)),
    no_unwind
{
    failed.0.insert((((mode as u32) << 16) | state as u32, at))
}

#[inline(always)]
fn failed_knows_exec(
    failed: &Failed,
    mode: usize,
    state: usize,
    at: usize,
    Ghost(trans): Ghost<Seq<u16>>,
    Ghost(accept): Ghost<Seq<u16>>,
    Ghost(bytes): Ghost<Seq<u8>>,
    Ghost(best): Ghost<Option<(int, int)>>,
) -> (known: bool)
    requires
        failed_sound(*failed, mode, trans, accept, bytes),
        accept.len() >= 1,
        0 < state < accept.len(),
        at <= bytes.len(),
        accept[state as int] == 0,
    ensures
        known ==> dfa_walk(trans, accept, bytes, state as int, at as int, best).1 == best,
    no_unwind
{
    if mode <= u16::MAX as usize && state <= u16::MAX as usize {
        failed_set_contains(failed, mode, state, at)
    } else {
        false
    }
}

#[cold]
#[inline(never)]
#[allow(unused_variables, unused_assignments)]
fn failed_learn_exec(
    failed: &mut Failed,
    trans: &[u16],
    accept: &[u16],
    start: u16,
    mode: usize,
    bytes: &[u8],
    from: usize,
    end: usize,
    Ghost(plain): Ghost<usize>,
    Ghost(first_final): Ghost<usize>,
    Ghost(ways_len): Ghost<usize>,
    Ghost(kinds): Ghost<u32>,
)
    requires
        wf_automaton(trans@, accept@, plain, first_final, start, ways_len, kinds),
        from <= end <= bytes@.len(),
        dfa_walk(trans@, accept@, bytes@, start as int, from as int, None).1
            matches Some((_, e)) && e == end as int,
        failed_sound(*old(failed), mode, trans@, accept@, bytes@),
    ensures
        failed_sound(*final(failed), mode, trans@, accept@, bytes@),
    no_unwind
{
    if mode > u16::MAX as usize {
        return;
    }
    let len = bytes.len();
    let mut state: usize = start as usize;
    let mut i: usize = from;
    let mut best: Ghost<Option<(int, int)>> = Ghost(None);
    let ghost target = dfa_walk(trans@, accept@, bytes@, start as int, from as int, None).1;
    while i < len
        invariant
            wf_automaton(trans@, accept@, plain, first_final, start, ways_len, kinds),
            mode <= u16::MAX as usize,
            len == bytes@.len(),
            from <= i <= len,
            from <= end <= len,
            0 < state < accept@.len(),
            target == dfa_walk(trans@, accept@, bytes@, start as int, from as int, None).1,
            target matches Some((_, e)) && e == end as int,
            best@ matches Some((_, e)) ==> e <= i,
            dfa_walk(trans@, accept@, bytes@, state as int, i as int, best@).1 == target,
            i > end ==> best@ == target,
            failed_sound(*failed, mode, trans@, accept@, bytes@),
        decreases len - i,
    {
        let byte = bytes[i];
        let next = trans[state * 256 + byte as usize] as usize;
        let next_i = i + 1;
        let ghost next_best: Option<(int, int)> = if accept@[next as int] != 0 {
            Some((accept@[next as int] as int - 1, next_i as int))
        } else {
            best@
        };
        if next == 0 {
            return;
        }
        proof {
            if next_i > end {
                if next_best != target {
                    if accept@[next as int] != 0 {
                        lemma_dfa_walk_end_ge(trans@, accept@, bytes@, next as int, next_i as int, next_best);
                        assert(false);
                    } else if next_i > end + 1 {
                        // Already had i > end, so best@ == target and next_best == best@ == target.
                        assert(false);
                    } else {
                        // next_i == end + 1, so i == end and accept[next] == 0.
                        // If best@ != target, then dfa_walk from (next, end + 1, best@) must
                        // accept at some k >= end + 2 > end, contradicting target.1 == end.
                        lemma_dfa_walk_past_last_accept_contradict(
                            trans@,
                            accept@,
                            bytes@,
                            next as int,
                            next_i as int,
                            best@,
                            end as int,
                            target,
                        );
                        assert(false);
                    }
                }
            }
        }
        state = next;
        i = next_i;
        best = Ghost(next_best);
        if i > end {
            if state > u16::MAX as usize {
                return;
            }
            proof {
                assert forall|any_best: Option<(int, int)>|
                    dfa_walk(trans@, accept@, bytes@, state as int, i as int, any_best).1 == any_best
                by {
                    lemma_dfa_walk_past_last_accept(
                        trans@,
                        accept@,
                        bytes@,
                        state as int,
                        i as int,
                        best@,
                        end as int,
                        any_best,
                    );
                };
            }
            let inserted = failed_set_insert(failed, mode, state, i);
            if !inserted {
                return;
            }
        }
    }
}

/// Helper: if `dfa_walk` from `(state, i)` with `i > end` produces
/// `Some((_, end))`, then `best` must already be `Some((_, end))`.
proof fn lemma_dfa_walk_past_last_accept_contradict(
    trans: Seq<u16>,
    accept: Seq<u16>,
    bytes: Seq<u8>,
    state: int,
    i: int,
    best: Option<(int, int)>,
    end: int,
    target: Option<(int, int)>,
)
    requires
        accept.len() >= 1,
        trans.len() == accept.len() * 256,
        forall|k: int| 0 <= k < trans.len() ==> (trans[k] as int) < accept.len(),
        0 <= state < accept.len(),
        0 <= i <= bytes.len(),
        i > end,
        target matches Some((_, e)) && e == end,
        best matches Some((_, e)) ==> e < i,
        dfa_walk(trans, accept, bytes, state, i, best).1 == target,
    ensures
        best == target,
    decreases bytes.len() - i,
{
    if i < bytes.len() {
        let next = trans[state * 256 + bytes[i] as int] as int;
        if next != 0 {
            if accept[next] != 0 {
                let nb = Some((accept[next] as int - 1, i + 1));
                lemma_dfa_walk_end_ge(trans, accept, bytes, next, i + 1, nb);
                assert(false);
            }
            lemma_dfa_walk_past_last_accept_contradict(trans, accept, bytes, next, i + 1, best, end, target);
        }
    }
}

#[inline(always)]
pub(crate) fn walk_exec(
    trans: &[u16],
    accept: &[u16],
    ways: &[Way],
    plain: usize,
    first_final: usize,
    start: u16,
    Ghost(kinds): Ghost<u32>,
    bytes: &[u8],
    from: usize,
    whole: bool,
    memo: Option<(&mut Failed, usize)>,
) -> (res: (bool, Option<(usize, usize)>))
    requires
        wf_automaton(trans@, accept@, plain, first_final, start, ways@.len() as usize, kinds),
        wf_ways(trans@, ways@, plain, first_final, whole),
        from <= bytes@.len(),
        memo matches Some((f, m)) ==> failed_sound(*f, m, trans@, accept@, bytes@),
    ensures
        opt_match_int(res.1) == dfa_walk(trans@, accept@, bytes@, start as int, from as int, None).1,
        res.0 ==> dfa_walk(trans@, accept@, bytes@, start as int, from as int, None).0,
        res.1 matches Some((k, e)) ==> k < kinds as usize && from < e <= bytes@.len(),
    no_unwind
{
    let len = bytes.len();
    let _trans_len = trans.len();
    let mut state = start as usize;
    let mut best: Option<(usize, usize)> = None;
    let mut i = from;
    while i < len
        invariant
            wf_automaton(trans@, accept@, plain, first_final, start, ways@.len() as usize, kinds),
            wf_ways(trans@, ways@, plain, first_final, whole),
            trans@.len() <= usize::MAX,
            len == bytes@.len(),
            from <= i <= len,
            0 < state < accept@.len(),
            best matches Some((k, e)) ==> k < kinds as usize && from < e <= i,
            memo matches Some((f, m)) ==> failed_sound(*f, m, trans@, accept@, bytes@),
            dfa_walk(trans@, accept@, bytes@, state as int, i as int, opt_match_int(best))
                == dfa_walk(trans@, accept@, bytes@, start as int, from as int, None),
        decreases len - i,
    {
        let byte = bytes[i];
        let ghost prev_best = best;
        state = trans[state * 256 + byte as usize] as usize;
        i += 1;
        let ghost best_at_enter: Option<(int, int)> = if accept@[state as int] != 0 {
            Some((accept@[state as int] as int - 1, i as int))
        } else {
            opt_match_int(prev_best)
        };
        if let Some((failed, mode)) = &memo {
            if best.is_some() && state != 0 && accept[state] == 0 {
                let known = failed_knows_exec(failed, *mode, state, i, Ghost(trans@), Ghost(accept@), Ghost(bytes@), Ghost(best_at_enter));
                if known {
                    return (false, best);
                }
            }
        }
        if state.wrapping_sub(1) >= plain {
            if state == 0 {
                if let (Some((failed, mode)), Some((_, end))) = (memo, best) {
                    if i - end >= FAR_TAIL {
                        failed_learn_exec(
                            failed,
                            trans,
                            accept,
                            start,
                            mode,
                            bytes,
                            from,
                            end,
                            Ghost(plain),
                            Ghost(first_final),
                            Ghost(ways.len()),
                            Ghost(kinds),
                        );
                    }
                }
                return (false, best);
            }
            if state >= first_final {
                let k = accept[state] as usize - 1;
                proof {
                    lemma_final_state_stops(
                        trans@,
                        accept@,
                        plain,
                        first_final,
                        start,
                        ways@.len() as usize,
                        kinds,
                        bytes@,
                        Seq::<u8>::empty(),
                        state as int,
                        i as int,
                    );
                    assert(bytes@ + Seq::<u8>::empty() =~= bytes@);
                }
                return (false, Some((k, i)));
            }
            let ghost before_skip = i;
            i = skip_way(
                ways,
                state - plain - 1,
                bytes,
                i,
                whole,
                Ghost(trans@),
                Ghost(accept@),
                Ghost(state as int),
                Ghost(plain),
                Ghost(first_final),
            );
            proof {
                let ghost best_after_skip = if i > before_skip && accept@[state as int] != 0 {
                    Some((accept@[state as int] as int - 1, i as int))
                } else {
                    best_at_enter
                };
                assert(bytes@ + Seq::<u8>::empty() =~= bytes@);
                assert(dfa_walk(trans@, accept@, bytes@ + Seq::<u8>::empty(), state as int, before_skip as int, best_at_enter)
                    == dfa_walk(trans@, accept@, bytes@ + Seq::<u8>::empty(), state as int, i as int, best_after_skip));
            }
        }
        let kind = accept[state];
        if kind != 0 {
            best = Some((kind as usize - 1, i));
        }
    }
    if let (Some((failed, mode)), Some((_, end))) = (memo, best) {
        if i - end >= FAR_TAIL {
            failed_learn_exec(
                failed,
                trans,
                accept,
                start,
                mode,
                bytes,
                from,
                end,
                Ghost(plain),
                Ghost(first_final),
                Ghost(ways.len()),
                Ghost(kinds),
            );
        }
    }
    (true, best)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScanStepOutcome {
    NeedInput { carry_from: u64 },
    Done,
    Token { kind: usize, start: u64, end: u64 },
    Stuck { offset: u64, at: usize },
}

#[inline(always)]
#[allow(clippy::too_many_arguments, unused_variables)]
pub(crate) fn scan_step_merged_exec(
    skips: &[bool; 256],
    gap: Option<(&[u16], &[u16], &[Way], usize, usize, u16)>,
    trans: &[u16],
    accept: &[u16],
    ways: &[Way],
    plain: usize,
    first_final: usize,
    start_state: u16,
    first_kind: u32,
    mode_kinds: u32,
    Ghost(total_kinds): Ghost<usize>,
    chunk: &[u8],
    base: u64,
    pos: &mut u64,
    last: bool,
    whole: bool,
) -> (out: ScanStepOutcome)
    requires
        scan_step_cursor_ok(chunk@.len() as usize, base, *old(pos)),
        wf_automaton(trans@, accept@, plain, first_final, start_state, ways@.len() as usize, mode_kinds),
        wf_ways(trans@, ways@, plain, first_final, whole),
        gap matches Some((gt, ga, gw, gp, gff, gs)) ==> (
            wf_automaton(gt@, ga@, gp, gff, gs, gw@.len() as usize, 1)
                && wf_ways(gt@, gw@, gp, gff, whole)
        ),
        (first_kind as usize) + (mode_kinds as usize) <= total_kinds,
    ensures
        *final(pos) >= *old(pos),
        scan_step_cursor_ok(chunk@.len() as usize, base, *final(pos)),
        match out {
            ScanStepOutcome::NeedInput { carry_from } =>
                !last && carry_from == *final(pos) && carry_from >= *old(pos),
            ScanStepOutcome::Done =>
                last && *final(pos) == base + chunk@.len() as u64,
            ScanStepOutcome::Token { kind, start, end } =>
                kind < total_kinds
                    && *old(pos) <= start
                    && start < end
                    && end == *final(pos)
                    && end <= base + chunk@.len() as u64
                    && Some(((kind - first_kind as usize) as int, (end - base) as int))
                        == dfa_walk(trans@, accept@, chunk@, start_state as int, (start - base) as int, None).1
                    && (!last ==> forall|ext: Seq<u8>|
                        #[trigger] dfa_walk(trans@, accept@, chunk@ + ext, start_state as int, (start - base) as int, None).1
                            == Some(((kind - first_kind as usize) as int, (end - base) as int))),
            ScanStepOutcome::Stuck { offset, at } =>
                offset == *final(pos)
                    && at == (offset - base) as usize
                    && at < chunk@.len()
                    && dfa_walk(trans@, accept@, chunk@, start_state as int, at as int, None).1 is None
                    && (!last ==> forall|ext: Seq<u8>|
                        #[trigger] dfa_walk(trans@, accept@, chunk@ + ext, start_state as int, at as int, None).1 is None),
        },
    no_unwind
{
    let len = chunk.len();
    let mut i: usize = (*pos - base) as usize;
    match gap {
        None => {
            while i < len && skips[chunk[i] as usize]
                invariant
                    (*old(pos) - base) as usize <= i <= len == chunk@.len(),
                decreases len - i,
            {
                i += 1;
            }
        }
        Some((gt, ga, gw, gp, gff, gs)) => {
            loop
                invariant
                    (*old(pos) - base) as usize <= i <= len == chunk@.len(),
                    scan_step_cursor_ok(len, base, *old(pos)),
                    wf_automaton(gt@, ga@, gp, gff, gs, gw@.len() as usize, 1),
                    wf_ways(gt@, gw@, gp, gff, whole),
                decreases len - i,
            {
                let (live, skipped) = token_exec(gt, ga, gw, gp, gff, gs, Ghost(1u32), chunk, i, whole);
                if live && !last {
                    *pos = base + i as u64;
                    return ScanStepOutcome::NeedInput { carry_from: *pos };
                }
                match skipped {
                    Some((_, end)) => i = end,
                    None => break,
                }
            }
        }
    }
    *pos = base + i as u64;
    if i == len {
        return if last {
            ScanStepOutcome::Done
        } else {
            ScanStepOutcome::NeedInput { carry_from: *pos }
        };
    }
    let (live, best) = token_exec(trans, accept, ways, plain, first_final, start_state, Ghost(mode_kinds), chunk, i, whole);
    if live && !last {
        return ScanStepOutcome::NeedInput { carry_from: *pos };
    }
    match best {
        Some((kind, end)) => {
            let start = *pos;
            *pos = base + end as u64;
            ScanStepOutcome::Token { kind: first_kind as usize + kind, start, end: *pos }
        }
        None => ScanStepOutcome::Stuck { offset: *pos, at: i },
    }
}

} // verus!

/// What the input is: text, where a character past ASCII is whole, or
/// bytes, of which nothing is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alphabet {
    Utf8,
    Raw,
}

/// Why a lexer has no IR.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoIr {
    /// A token's own automaton is of more states than a table numbers,
    /// or has none: the lexer has no engine over bytes either.
    /// The merged automaton of a mode is over its cap of states.
    States,
}

impl std::fmt::Display for NoIr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            NoIr::States => "a mode's merged automaton is over its cap of states",
        })
    }
}

impl std::error::Error for NoIr {}

/// How a state is passed without a step of the table a byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// Every ASCII byte but the first `n` of `needles` and those below
    /// `below` leads the state to itself, a string's body; `below` is 0
    /// but where the body refuses the control characters, as JSON's
    /// does (RFC 8259 §7). `high` is whether the bytes past ASCII do
    /// too: by the row, or, of text, because every character read from
    /// the state comes back to it.
    Needles { needles: [u8; 3], n: u8, below: u8, high: bool },
    /// The bytes of the set lead the state to itself: a name's body.
    Loop(ByteSet),
    /// [`Way::Loop`] of the bytes `lo..=hi`: a number's digits.
    Range { lo: u8, hi: u8 },
}

/// How many needles a search holds at most: a way's bytes that leave,
/// asked each alone, a string's body by its exits or a name's body by
/// the few bytes off its set.
pub const NEEDLES: usize = 6;

/// A [`Way`] lowered once to the form every back end matches — the
/// interpreter, the code the macros emit and the JIT each held a copy
/// of this, disagreeing at the seams — saying what the state is
/// passed by. [`Search::Needles`] says it as every byte but at most
/// [`NEEDLES`] needles and those below `below`, the bytes past ASCII
/// passing too where `high`; [`Search::HighBit`] as every byte below
/// ASCII and none past it; [`Search::Range`] as the bytes of `lo..=hi`;
/// [`Search::Class`] as the bytes of a set; [`Search::Every`] as all of
/// them. [`Way::passes`] answers one byte of the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Search<'a> {
    /// To the first of the first `n` of `needles`, of the first byte
    /// below `below`, or — where not `high` — the first past ASCII.
    Needles { needles: [u8; NEEDLES], n: usize, below: u8, high: bool },
    /// To the first byte past ASCII: every byte below it stays.
    HighBit,
    /// While the byte is of `lo..=hi`.
    Range { lo: u8, hi: u8 },
    /// While the byte is of the set.
    Class(&'a ByteSet),
    /// To the end: every byte stays.
    Every,
}

impl Way {
    /// Whether `byte` keeps the state the way passes: the one
    /// definition, which the back ends asked each its own way of
    /// before.
    pub fn passes(&self, byte: u8) -> bool {
        match *self {
            Way::Needles { needles, n, below, high } => {
                let needles = &needles[..(n as usize).min(needles.len())];
                !needles.contains(&byte) && byte >= below && (byte < 0x80 || high)
            }
            Way::Loop(stay) => stay.contains(byte),
            Way::Range { lo, hi } => byte >= lo && byte <= hi,
        }
    }

    /// The one lowering of this way to a search form: see [`Search`].
    /// A way that says a needle or a bound it cannot hold is lowered
    /// as the needles its own array does: [`LexIr::verify`] refuses it.
    pub fn search(&self) -> Search<'_> {
        match self {
            Way::Needles { needles, n, below, high } => {
                let n = (*n as usize).min(needles.len());
                if n == 0 && *below == 0 {
                    return if *high { Search::Every } else { Search::HighBit };
                }
                let mut out = [0u8; NEEDLES];
                out[..n].copy_from_slice(&needles[..n]);
                Search::Needles { needles: out, n, below: *below, high: *high }
            }
            Way::Loop(stay) => {
                // The bytes off the set below ASCII, a search's needles
                // where they are few; more of them, or a set that holds
                // some bytes past ASCII and refuses some, no one form of
                // the needles says.
                let mut needles = [0u8; NEEDLES];
                let mut n = 0usize;
                for b in 0u8..0x80 {
                    if !stay.contains(b) {
                        if n == NEEDLES {
                            return Search::Class(stay);
                        }
                        needles[n] = b;
                        n += 1;
                    }
                }
                let (all, none) = ((0x80..=0xFFu8).all(|b| stay.contains(b)), (0x80..=0xFFu8).all(|b| !stay.contains(b)));
                match (n, all, none) {
                    (0, true, _) => Search::Every,
                    (_, true, _) => Search::Needles { needles, n, below: 0, high: true },
                    (0, _, true) => Search::HighBit,
                    (_, _, true) => Search::Needles { needles, n, below: 0, high: false },
                    _ => Search::Class(stay),
                }
            }
            Way::Range { lo, hi } => Search::Range { lo: *lo, hi: *hi },
        }
    }
}

/// What a lexer has learnt of the whole input as it went: states of a
/// mode, each at a byte of the input, from which no token ends, so a
/// walk come to one ends with the token it had (Reps, "Maximal-Munch"
/// Tokenization in Linear Time, 1998). A walk that went far past its
/// last token and backed up says what it passed, and the next that
/// comes to it does not go on, so a lexer's walks are as long as the
/// input once and not again for each token, as `a.a.a…` of a token
/// that must end in `/` was. Of one input, whole: one that ends where
/// more may come is not learnt from.
#[derive(Clone, Debug, Default)]
pub struct Failed(std::collections::HashSet<(u32, usize), std::hash::BuildHasherDefault<std::hash::DefaultHasher>>);

impl Failed {
    /// Whether a walk of `mode` in `state` with the bytes before `at`
    /// read ends no token: it need not go on.
    #[inline(always)]
    pub fn knows(&self, mode: usize, state: usize, at: usize) -> bool {
        !self.0.is_empty() && mode <= u16::MAX as usize && state <= u16::MAX as usize && self.has(mode, state, at)
    }

    #[inline(never)]
    fn has(&self, mode: usize, state: usize, at: usize) -> bool {
        self.0.contains(&(((mode as u32) << 16) | state as u32, at))
    }

    /// Of a walk of `a`, `mode`'s, from `start`, whose last token ended
    /// at `end` and which read [`FAR_TAIL`] past it or more: each state
    /// it was in past `end`, where. Walked again a byte at a time to
    /// where it dies or the input ends, or to a state known, past which
    /// all is.
    #[cold]
    #[inline(never)]
    pub fn learn(&mut self, a: &Automaton, mode: usize, bytes: &[u8], start: usize, end: usize) {
        if mode > u16::MAX as usize {
            return;
        }
        let (mut state, mut i) = (a.start as usize, start);
        while let Some(b) = bytes.get(i) {
            state = a.row(state)[*b as usize] as usize;
            i += 1;
            if state == 0 {
                return;
            }
            if i > end {
                if state > u16::MAX as usize || !self.0.insert((((mode as u32) << 16) | state as u32, i)) {
                    return;
                }
            }
        }
    }
}

/// One mode's automaton. State 0 is dead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Automaton {
    /// `[state * 256 + byte]`.
    trans: Cow<'static, [u16]>,
    /// 0, or the mode's kind and one.
    accept: Cow<'static, [u16]>,
    start: u16,
    /// States `1..=plain` have no way.
    plain: u16,
    /// States from here accept and lead nowhere.
    first_final: u16,
    /// The ways of states `plain + 1..first_final`.
    ways: Cow<'static, [Way]>,
}

/// A mode's tokens as automata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tables {
    /// One automaton of all the tokens, which is what a lexer has where
    /// it is within the cap of states.
    Merged(Automaton),
    /// Past the cap: each token's own automaton, of one kind, the
    /// longest of their tokens being the mode's.
    Apart(Cow<'static, [Automaton]>),
}

impl Tables {
    /// The automata: the one of all the tokens, or a token's each.
    pub fn all(&self) -> &[Automaton] {
        match self {
            Tables::Merged(one) => std::slice::from_ref(one),
            Tables::Apart(all) => all,
        }
    }

    /// [`Automaton::token`] of the mode.
    #[inline(always)]
    fn token(&self, bytes: &[u8], from: usize, whole: bool) -> (bool, Option<(usize, usize)>) {
        self.walk(bytes, from, whole, None)
    }

    /// [`Automaton::walk`] of the mode; the tokens each of their own
    /// automaton are walked without what is learnt.
    #[inline(always)]
    fn walk(&self, bytes: &[u8], from: usize, whole: bool, memo: Option<(&mut Failed, usize)>) -> (bool, Option<(usize, usize)>) {
        match self {
            Tables::Merged(one) => one.walk(bytes, from, whole, memo),
            Tables::Apart(all) => all.iter().enumerate().fold((false, None), |(live, best), (kind, one)| {
                let (alive, token) = one.token(bytes, from, whole);
                let best = match (token, best) {
                    (Some((_, end)), Some((_, most))) if end < most => best,
                    (Some((_, end)), _) => Some((kind, end)),
                    (None, _) => best,
                };
                (live || alive, best)
            }),
        }
    }

    /// [`Automaton::stuck`] of the mode: the tokens walked together to
    /// where the last of them ends, and what any of them could have
    /// gone on by there.
    fn stuck(&self, bytes: &[u8], from: usize) -> LexError {
        let all = self.all();
        let mut states: Vec<usize> = all.iter().map(|one| one.start as usize).collect();
        let mut i = from;
        loop {
            let live = all.iter().zip(&states).fold(ByteSet::empty(), |set, (one, state)| {
                (0..=255u8).filter(|b| one.row(*state)[*b as usize] != 0).fold(set, |set, b| set.union(ByteSet::single(b)))
            });
            let next: Vec<usize> = match bytes.get(i) {
                Some(b) => all.iter().zip(&states).map(|(one, state)| one.row(*state)[*b as usize] as usize).collect(),
                None => Vec::new(),
            };
            if next.iter().all(|state| *state == 0) {
                return LexError { offset: from, expected: Expected::Bytes(live), found: bytes.get(i).copied() };
            }
            (states, i) = (next, i + 1);
        }
    }

    /// The kind in the mode that the whole of `text` is, if it is one.
    fn kind_of(&self, text: &[u8]) -> Option<usize> {
        match self {
            Tables::Merged(one) => (one.accept[one.end_of(text)] as usize).checked_sub(1),
            Tables::Apart(all) => all.iter().rposition(|one| one.accept[one.end_of(text)] != 0),
        }
    }
}

/// One mode of a [`LexIr`]: its token automaton, its whitespace and what
/// is printed between two tokens. Read with [`LexIr::mode`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModeIr {
    /// What is printed between two tokens; none in a raw mode, whose
    /// tokens abut.
    sep: Option<Cow<'static, [u8]>>,
    ws: ByteSet,
    /// `ws` as a table, which is what the loop over whitespace reads.
    skips: [bool; 256],
    /// Whitespace that is no set of bytes, a comment or a character past
    /// ASCII: its automaton, of one kind, and `ws` is empty.
    gap: Option<Automaton>,
    /// The flat kind of the mode's first token (when contiguous), and how many it has.
    first_kind: u32,
    kinds: u32,
    /// Optional explicit local→flat kind map (empty when contiguous `first_kind + local`).
    kind_map: Cow<'static, [u32]>,
    /// Per-local transitions (length `kinds` when moded; empty for single-mode).
    then: Cow<'static, [Transition]>,
    automaton: Tables,
}

/// A lexer's tables, which every back end runs: one [`ModeIr`] per mode
/// and what each token does to the mode stack. Built from a checked
/// lexer by [`LexIr::of_text`], [`LexIr::of_raw`] or [`LexIr::of_modes`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LexIr {
    alphabet: Alphabet,
    modes: Cow<'static, [ModeIr]>,
    /// Total count of unique flat kinds across all modes.
    total_kinds: u32,
    /// What a token does to the stack of modes, by flat kind (empty when
    /// modes share kinds; use [`LexIr::then_in`] / [`ModeIr::then`] instead).
    then: Cow<'static, [Transition]>,
}

const LO: u64 = 0x0101_0101_0101_0101;
const HI: u64 = 0x8080_8080_8080_8080;

/// Tests whether any byte in the little-endian 8-byte word `v` is non-ASCII,
/// below `below`, or equal to any byte in `needles`.
#[inline(always)]
pub(crate) fn needles_swar_exit(v: u64, needles: &[u8], below: u8) -> bool {
    let mut exit = v & HI != 0 || v.wrapping_sub(below as u64 * LO) & !v & HI != 0;
    for needle in needles {
        let x = v ^ (*needle as u64 * LO);
        exit |= x.wrapping_sub(LO) & !x & HI != 0;
    }
    exit
}

/// The forms of a character of UTF-8 past ASCII: the first byte's range,
/// the second's, and how many of `80..=BF` follow.
const UTF8: [(u8, u8, u8, u8, u8); 8] = [
    (0xC2, 0xDF, 0x80, 0xBF, 0),
    (0xE0, 0xE0, 0xA0, 0xBF, 1),
    (0xE1, 0xEC, 0x80, 0xBF, 1),
    (0xED, 0xED, 0x80, 0x9F, 1),
    (0xEE, 0xEF, 0x80, 0xBF, 1),
    (0xF0, 0xF0, 0x90, 0xBF, 2),
    (0xF1, 0xF3, 0x80, 0xBF, 2),
    (0xF4, 0xF4, 0x80, 0x8F, 2),
];

impl Automaton {
    /// How many states there are, the dead one, 0, among them.
    pub fn states(&self) -> usize {
        self.accept.len()
    }

    /// The state a byte leads `state` to, by byte; 0 is to nowhere.
    pub fn row(&self, state: usize) -> &[u16] {
        &self.trans[state * 256..state * 256 + 256]
    }

    /// By state, whether a walk may go on from it as far as the input
    /// and back up: it ends no token, one that does comes before it, and
    /// it leads back to itself through states that end none. A walk past
    /// the last token that ended is otherwise as long as the states are
    /// many at most.
    pub fn far(&self) -> Vec<bool> {
        let n = self.states();
        let next = |s: usize| self.row(s).iter().map(|to| *to as usize).filter(|to| *to != 0);
        let reached = |from: Vec<usize>| {
            let (mut seen, mut stack) = (vec![false; n], from);
            while let Some(s) = stack.pop() {
                if !seen[s] {
                    seen[s] = true;
                    stack.extend(next(s));
                }
            }
            seen
        };
        let after = reached((1..n).filter(|s| self.accept[*s] != 0).flat_map(next).collect());
        let open = |s: usize| next(s).filter(|to| self.accept[*to] == 0);
        let back = |s: usize| {
            let (mut seen, mut stack) = (vec![false; n], open(s).collect::<Vec<_>>());
            while let Some(t) = stack.pop() {
                if !seen[t] {
                    seen[t] = true;
                    stack.extend(open(t));
                }
            }
            seen[s]
        };
        (0..n).map(|s| after[s] && self.accept[s] == 0 && back(s)).collect()
    }

    /// [`Way::Needles`] of `s`, if its row is one: every ASCII byte but
    /// three and those below a bound stays, and the bytes past ASCII
    /// all stay, or all leave, or, of text, come back as characters.
    pub(crate) fn needles(&self, s: usize, alphabet: Alphabet) -> Option<Way> {
        let row = self.row(s);
        let stays = |b: usize| row[b] as usize == s;
        let exits: Vec<u8> = (0..0x80).filter(|b| !stays(*b)).map(|b| b as u8).collect();
        // Past three, the exits may be the bytes from 0 up and three,
        // where an ASCII byte is left to stay and the bytes past it
        // do: a body of ASCII alone is a range or a loop.
        let below = if exits.len() <= 3 || exits.len() == 0x80 { 0 } else { exits.iter().zip(0u8..).take_while(|(b, k)| **b == *k).count() };
        let exits = &exits[below..];
        let high = (0x80..256).all(stays) || (alphabet == Alphabet::Utf8 && exits.len() <= 3 && self.utf8_closed(s));
        (exits.len() <= 3 && (high || (below == 0 && !(0x80..256).any(stays)))).then(|| {
            let mut needles = [0u8; 3];
            needles[..exits.len()].copy_from_slice(exits);
            Way::Needles { needles, n: exits.len() as u8, below: below as u8, high }
        })
    }

    /// One token's automaton, to ask [`Automaton::needles`] of.
    pub(crate) fn of_token(dfa: &crate::bytes::ByteDfa) -> Option<Automaton> {
        let trans = dfa.transitions.iter().map(|&to| u16::try_from(to).ok()).collect::<Option<Vec<u16>>>()?;
        Some(Automaton {
            trans: Cow::Owned(trans),
            accept: dfa.accepting.iter().map(|&a| u16::from(a)).collect(),
            start: u16::try_from(dfa.start).ok()?,
            plain: 0,
            first_final: 0,
            ways: Cow::Borrowed(&[]),
        })
    }

    /// Whether every character past ASCII, read from `s`, leads back to
    /// `s` through states no token ends in.
    fn utf8_closed(&self, s: usize) -> bool {
        let step = |from: &[usize], lo: u8, hi: u8| -> Option<Vec<usize>> {
            let mut to: Vec<usize> = Vec::new();
            for q in from {
                for b in lo..=hi {
                    let next = self.trans[q * 256 + b as usize] as usize;
                    if next == 0 {
                        return None;
                    }
                    if !to.contains(&next) {
                        to.push(next);
                    }
                }
            }
            Some(to)
        };
        let inner = |states: &[usize]| states.iter().all(|q| self.accept[*q] == 0);
        UTF8.iter().all(|&(lead_lo, lead_hi, lo, hi, more)| {
            let Some(mut at) = step(&[s], lead_lo, lead_hi) else { return false };
            for (lo, hi) in std::iter::once((lo, hi)).chain((0..more).map(|_| (0x80, 0xBF))) {
                match inner(&at).then(|| step(&at, lo, hi)).flatten() {
                    Some(next) => at = next,
                    None => return false,
                }
            }
            at == [s]
        })
    }

    /// For each state, whether text can leave the lexer in it inside a
    /// character: the states reached from the start by whole characters
    /// are walked with where in a character each byte is.
    pub fn inside_a_character(&self) -> Vec<bool> {
        // 0 is between characters; then one, two, three of `80..=BF` to
        // come; then the second byte after E0, ED, F0, F4.
        let next = |phase: usize, b: u8| -> Option<usize> {
            let within = |lo: u8, hi: u8, to: usize| (lo..=hi).contains(&b).then_some(to);
            match phase {
                0 => match b {
                    0..=0x7F => Some(0),
                    0xC2..=0xDF => Some(1),
                    0xE0 => Some(4),
                    0xE1..=0xEC | 0xEE..=0xEF => Some(2),
                    0xED => Some(5),
                    0xF0 => Some(6),
                    0xF1..=0xF3 => Some(3),
                    0xF4 => Some(7),
                    _ => None,
                },
                1 => within(0x80, 0xBF, 0),
                2 => within(0x80, 0xBF, 1),
                3 => within(0x80, 0xBF, 2),
                4 => within(0xA0, 0xBF, 1),
                5 => within(0x80, 0x9F, 1),
                6 => within(0x90, 0xBF, 2),
                _ => within(0x80, 0x8F, 2),
            }
        };
        let n = self.states();
        let mut seen = vec![[false; 8]; n];
        seen[self.start as usize][0] = true;
        let mut work = vec![(self.start as usize, 0usize)];
        while let Some((state, phase)) = work.pop() {
            for b in 0..=255u8 {
                let to = self.row(state)[b as usize] as usize;
                if to != 0
                    && let Some(phase) = next(phase, b)
                    && !seen[to][phase]
                {
                    seen[to][phase] = true;
                    work.push((to, phase));
                }
            }
        }
        seen.iter().map(|phases| phases[1..].iter().any(|at| *at)).collect()
    }

    /// The automaton of merged tables: trimmed, each state given its
    /// way, and numbered plain, passed, final.
    pub(crate) fn of(merged: &MergedByteDfa, alphabet: Alphabet) -> Automaton {
        Automaton::of_tables(&merged.transitions, &merged.accepting, merged.start, alphabet).expect("the cap of merged states is under a table's")
    }

    /// The automaton of one token alone, or of the whitespace.
    fn of_one(dfa: &ByteDfa, alphabet: Alphabet) -> Option<Automaton> {
        let accepting: Vec<Option<usize>> = dfa.accepting.iter().map(|accepts| accepts.then_some(0)).collect();
        Automaton::of_tables(&dfa.transitions, &accepting, dfa.start, alphabet)
    }

    fn of_tables(transitions: &[u32], accepting: &[Option<usize>], start: u32, alphabet: Alphabet) -> Option<Automaton> {
        let n = accepting.len();
        if n > u16::MAX as usize {
            return None;
        }
        let accepts = |s: usize| accepting[s].is_some();
        // What reaches an accepting state; the rest is dead.
        let mut reaches: Vec<bool> = (0..n).map(accepts).collect();
        loop {
            let mut grew = false;
            for s in (1..n).rev() {
                if !reaches[s] && transitions[s * 256..s * 256 + 256].iter().any(|to| reaches[*to as usize]) {
                    reaches[s] = true;
                    grew = true;
                }
            }
            if !grew {
                break;
            }
        }
        let trimmed = |s: usize, b: usize| {
            let to = transitions[s * 256 + b] as usize;
            if reaches[to] { to } else { 0 }
        };
        // The states in the old numbering, to ask a row of before the
        // ways are known.
        let old = Automaton {
            trans: (0..n * 256).map(|at| trimmed(at / 256, at % 256) as u16).collect(),
            accept: (0..n).map(|s| accepting[s].map_or(0, |kind| kind as u16 + 1)).collect(),
            start: start as u16,
            plain: 0,
            first_final: 0,
            ways: Cow::Borrowed(&[]),
        };
        // 0 plain, 1 passed, 2 final; a state nothing reaches an
        // accepting state from is left out.
        let mut sort = vec![0u8; n];
        let mut way: Vec<Option<Way>> = vec![None; n];
        for s in (1..n).filter(|s| reaches[*s]) {
            let row = old.row(s);
            if accepts(s) && row.iter().all(|to| *to == 0) {
                sort[s] = 2;
                continue;
            }
            let stays = |b: usize| row[b] as usize == s;
            if let Some(needles) = old.needles(s, alphabet) {
                (sort[s], way[s]) = (1, Some(needles));
                continue;
            }
            let stay: Vec<u8> = (0..256).filter(|b| stays(*b)).map(|b| b as u8).collect();
            if let (Some(&lo), Some(&hi)) = (stay.first(), stay.last()) {
                let ranged = (hi - lo) as usize + 1 == stay.len();
                let set = stay.iter().fold(ByteSet::empty(), |set, b| set.union(ByteSet::single(*b)));
                (sort[s], way[s]) = (1, Some(if ranged { Way::Range { lo, hi } } else { Way::Loop(set) }));
            }
        }
        let mut order: Vec<usize> = (1..n).filter(|s| reaches[*s]).collect();
        order.sort_by_key(|s| sort[*s]);
        let mut new = vec![0u16; n];
        for (at, s) in order.iter().enumerate() {
            new[*s] = at as u16 + 1;
        }
        let count = |of: u8| order.iter().filter(|s| sort[**s] == of).count() as u16;
        let states = order.len() + 1;
        let (mut trans, mut accept) = (vec![0u16; states * 256], vec![0u16; states]);
        for s in &order {
            let at = new[*s] as usize;
            for b in 0..256 {
                trans[at * 256 + b] = new[old.trans[s * 256 + b] as usize];
            }
            accept[at] = old.accept[*s];
        }
        Some(Automaton {
            trans: trans.into(),
            accept: accept.into(),
            start: new[start as usize],
            plain: count(0),
            first_final: count(0) + count(1) + 1,
            ways: order.iter().filter_map(|s| way[*s]).collect(),
        })
    }

    pub fn start(&self) -> usize {
        self.start as usize
    }

    /// The kind in the mode a token that ends in `state` is of.
    pub fn accepts(&self, state: usize) -> Option<usize> {
        (self.accept[state] as usize).checked_sub(1)
    }

    /// The first of the states that accept and lead nowhere; they are
    /// the last.
    pub fn first_final(&self) -> usize {
        self.first_final as usize
    }

    /// Whether text read from `state` may be passed a character at a
    /// time where it is past ASCII: every such character leads back to
    /// the state through states no token ends in, and the state is not
    /// inside one, `inside` being [`Automaton::inside_a_character`]. What
    /// [`Way::Needles`] says by `high` of a state with three needles or
    /// fewer, asked of any state.
    pub fn passes_text(&self, state: usize, inside: &[bool]) -> bool {
        self.utf8_closed(state) && !inside[state]
    }

    /// The way past `state`, where its row has one.
    pub fn way(&self, state: usize) -> Option<Way> {
        (state > self.plain as usize && state < self.first_final as usize).then(|| self.ways[state - self.plain as usize - 1])
    }

    /// The longest token at `from`, its kind in the mode and where it
    /// ends, and whether a token could go on past the end of `bytes`,
    /// which the edge of a buffer asks. `whole` is that the bytes are
    /// whole characters where the automaton is of text: a way that is
    /// true of whole characters alone is taken only then.
    #[inline(always)]
    pub(crate) fn token(&self, bytes: &[u8], from: usize, whole: bool) -> (bool, Option<(usize, usize)>) {
        token_exec(
            &self.trans,
            &self.accept,
            &self.ways,
            self.plain as usize,
            self.first_final as usize,
            self.start,
            Ghost::assume_new(),
            bytes,
            from,
            whole,
        )
    }

    /// [`Automaton::token`] of a whole input, with what is learnt of it,
    /// `mode`'s, asked and added to: see [`Failed`].
    #[inline(always)]
    pub(crate) fn walk(&self, bytes: &[u8], from: usize, whole: bool, memo: Option<(&mut Failed, usize)>) -> (bool, Option<(usize, usize)>) {
        walk_exec(
            &self.trans,
            &self.accept,
            &self.ways,
            self.plain as usize,
            self.first_final as usize,
            self.start,
            Ghost::assume_new(),
            bytes,
            from,
            whole,
            memo,
        )
    }

    /// The state the whole of `text` leads to from the start.
    fn end_of(&self, text: &[u8]) -> usize {
        text.iter().fold(self.start as usize, |state, b| self.row(state)[*b as usize] as usize)
    }

    fn verify(&self, alphabet: Alphabet, kinds: u32) -> Result<(), String> {
        let n = self.states();
        let (plain, first_final) = (self.plain as usize, self.first_final as usize);
        verify_automaton_tables(&self.trans, &self.accept, plain, first_final, self.start, self.ways.len(), kinds).map_err(|e| match e {
            AutomatonVerifyError::BadSizes => "the tables are not of one size".to_string(),
            AutomatonVerifyError::BadDeadOrStart => "state 0 is not dead, or the start is".to_string(),
            AutomatonVerifyError::TargetOrKindOutOfRange => "a state or a kind is past the last".to_string(),
            AutomatonVerifyError::BadFinal { state } => format!("state {state} is final and does not accept, or leads on"),
        })?;
        let mut reaches: Vec<bool> = self.accept.iter().map(|kind| *kind != 0).collect();
        loop {
            let mut grew = false;
            for s in (1..n).rev() {
                if !reaches[s] && self.row(s).iter().any(|to| reaches[*to as usize]) {
                    reaches[s] = true;
                    grew = true;
                }
            }
            if !grew {
                break;
            }
        }
        if let Some(s) = (1..n).find(|s| !reaches[*s]) {
            return Err(format!("state {s} leads to no token: the automaton is not trimmed"));
        }
        // Text is skipped by whole characters, which is sound only of a
        // state the lexer is never left in inside one; and a token ends
        // between characters, the next starting where it ends.
        let inside = match alphabet {
            Alphabet::Utf8 => self.inside_a_character(),
            Alphabet::Raw => vec![false; n],
        };
        if let Some(s) = (1..n).find(|s| inside[*s] && self.accept[*s] != 0) {
            return Err(format!("state {s} ends a token inside a character"));
        }
        for (s, way) in (plain + 1..first_final).zip(&*self.ways) {
            let stays = |b: u8| self.row(s)[b as usize] as usize == s;
            // A way's own bounds, which its search reads as far as the
            // array it has.
            if let Way::Needles { needles, n, below, .. } = *way
                && (n > 3 || below > 0x80 || needles[..n as usize].iter().any(|&b| b >= 0x80))
            {
                return Err(format!("state {s} is not passed as it says: {way:?}"));
            }
            // The bytes past ASCII may be passed as whole characters
            // alone, which is sound only of text the state is not
            // inside a character in.
            let text_high = || alphabet == Alphabet::Utf8 && !inside[s] && self.utf8_closed(s);
            let ok = match way.search() {
                Search::Every => {
                    (0..0x80).all(|b| way.passes(b as u8) && stays(b)) && ((0x80..=0xFF).all(stays) || text_high())
                }
                Search::Needles { high, .. } => {
                    (0..0x80).all(|b| !way.passes(b as u8) || stays(b)) && (!high || (0x80..=0xFF).all(stays) || text_high())
                }
                Search::HighBit => (0..0x80).all(stays),
                Search::Range { lo, hi } => lo <= hi && (lo..=hi).all(stays),
                Search::Class(stay) => (0..=255u8).all(|b| !stay.contains(b) || stays(b)),
            };
            if !ok {
                return Err(format!("state {s} is not passed as it says: {way:?}"));
            }
        }
        Ok(())
    }
}

impl LexIr {
    /// The IR of a lexer of text.
    pub fn of_text(lexer: &Lexer<char>) -> Result<LexIr, NoIr> {
        let bytes = lexer.compile_bytes().ok_or(NoIr::States)?;
        let mut sep = [0u8; 4];
        let sep = lexer.separator().encode_utf8(&mut sep).as_bytes().to_vec();
        let total = lexer.regexes().len();
        Ok(LexIr {
            alphabet: Alphabet::Utf8,
            modes: vec![ModeIr::of(&bytes, Some(sep), 0, Vec::new(), Vec::new())?].into(),
            total_kinds: total as u32,
            then: vec![Transition::Stay; total].into(),
        })
    }

    /// The IR of a lexer of bytes.
    pub fn of_raw(lexer: &Lexer<u8>) -> Result<LexIr, NoIr> {
        let bytes = lexer.compile_bytes().ok_or(NoIr::States)?;
        let sep = vec![*lexer.separator()];
        let total = lexer.regexes().len();
        Ok(LexIr {
            alphabet: Alphabet::Raw,
            modes: vec![ModeIr::of(&bytes, Some(sep), 0, Vec::new(), Vec::new())?].into(),
            total_kinds: total as u32,
            then: vec![Transition::Stay; total].into(),
        })
    }

    /// The IR of a lexer of text with modes.
    pub fn of_modes(lexer: &ModedLexer<char>) -> Result<LexIr, NoIr> {
        let bytes: ModedByteLexer = lexer.compile_bytes().ok_or(NoIr::States)?;
        let (parts, total_kinds) = bytes.parts();
        let mut next_contig = 0usize;
        let is_shared = parts.iter().any(|(_, kinds, _)| {
            let ok = kinds.iter().enumerate().all(|(i, &k)| k == next_contig + i);
            next_contig += kinds.len();
            !ok
        }) || next_contig != total_kinds;
        let mut flat_then = if is_shared { Vec::new() } else { Vec::with_capacity(total_kinds) };
        let mut modes = Vec::with_capacity(parts.len());
        for ((bytes, kinds, mode_then), sep) in parts.iter().zip(lexer.separators()) {
            let mut utf8 = [0u8; 4];
            let sep_bytes = sep.map(|sep| sep.encode_utf8(&mut utf8).as_bytes().to_vec());
            if is_shared {
                let kind_map: Vec<u32> = kinds.iter().map(|&k| k as u32).collect();
                modes.push(ModeIr::of(bytes, sep_bytes, 0, kind_map, mode_then.clone())?);
            } else {
                let first_kind = kinds.first().copied().unwrap_or(0);
                flat_then.extend_from_slice(mode_then);
                modes.push(ModeIr::of(bytes, sep_bytes, first_kind, Vec::new(), mode_then.clone())?);
            }
        }
        Ok(LexIr {
            alphabet: Alphabet::Utf8,
            modes: modes.into(),
            total_kinds: total_kinds as u32,
            then: flat_then.into(),
        })
    }

    /// How many modes, and how many kinds across them.
    pub fn modes(&self) -> usize {
        self.modes.len()
    }

    pub fn kinds(&self) -> usize {
        self.total_kinds as usize
    }

    /// What a token of `kind` does to the stack of modes. Only valid when
    /// modes do not share token kinds; prefer [`LexIr::then_in`].
    pub fn then(&self, kind: usize) -> Transition {
        self.then[kind]
    }

    /// What a token of flat `kind` does to the stack of modes when lexed in
    /// `mode`.
    #[inline]
    pub fn then_in(&self, mode: usize, kind: usize) -> Transition {
        let m = &self.modes[mode];
        if !m.then.is_empty() {
            m.local_kind(kind).map_or(Transition::Stay, |local| m.then[local])
        } else {
            self.then.get(kind).copied().unwrap_or(Transition::Stay)
        }
    }

    #[inline]
    fn then_local(&self, mode: usize, local: usize, flat: usize) -> Transition {
        let m = &self.modes[mode];
        if !m.then.is_empty() {
            m.then[local]
        } else {
            self.then.get(flat).copied().unwrap_or(Transition::Stay)
        }
    }

    /// Of all the modes: the states, and of them the ones with a way and
    /// the final ones.
    pub fn census(&self) -> [usize; 3] {
        self.modes.iter().fold([0; 3], |[states, passed, finals], mode| {
            mode.automaton.all().iter().fold([states, passed, finals], |[states, passed, finals], a| {
                [states + a.states() - 1, passed + a.ways.len(), finals + a.states() - a.first_final as usize]
            })
        })
    }

    /// Holds every way to its state's row, every final state to
    /// accepting and leading nowhere, and the tables to their sizes. An
    /// IR one of the constructors gave passes; this is for one that was
    /// made another way.
    pub fn verify(&self) -> Result<(), String> {
        if self.modes.is_empty() {
            return Err("no mode".to_string());
        }
        let shared = self.modes.iter().any(|m| !m.kind_map.is_empty());
        let mut next: u32 = 0;
        for (at, mode) in self.modes.iter().enumerate() {
            if shared {
                if mode.kind_map.len() != mode.kinds as usize {
                    return Err(format!("mode {at}: kind map length does not match mode kinds"));
                }
                let mut seen = std::collections::BTreeSet::new();
                for &k in &*mode.kind_map {
                    if k >= self.total_kinds || !seen.insert(k) {
                        return Err(format!("mode {at}: invalid or duplicate kind {k} in kind map"));
                    }
                }
                if mode.then.len() != mode.kinds as usize {
                    return Err(format!("mode {at}: transitions length does not match mode kinds"));
                }
            } else {
                if mode.first_kind != next {
                    return Err(format!("mode {at}: its kinds do not follow the mode's before"));
                }
                let Some(after_mode) = next.checked_add(mode.kinds) else {
                    return Err(format!("mode {at}: kind count overflows u32"));
                };
                next = after_mode;
                if !mode.then.is_empty() && mode.then.len() != mode.kinds as usize {
                    return Err(format!("mode {at}: transitions length does not match mode kinds"));
                }
                if !mode.then.is_empty() {
                    let base = mode.first_kind as usize;
                    if base.checked_add(mode.kinds as usize).is_none_or(|end| end > self.then.len()) {
                        return Err(format!("mode {at}: transitions fall outside table"));
                    }
                    for local in 0..mode.kinds as usize {
                        if mode.then[local] != self.then[base + local] {
                            return Err(format!("mode {at}: transition mismatch at local kind {local}"));
                        }
                    }
                }
            }
            if let Some(then) = mode.then.iter().find(|then| matches!(then, Transition::Push(m) | Transition::Goto(m) if *m >= self.modes.len())) {
                return Err(format!("mode {at}: {then:?} is to no mode"));
            }
            match &mode.automaton {
                Tables::Merged(one) => one.verify(self.alphabet, mode.kinds).map_err(|e| format!("mode {at}: {e}"))?,
                Tables::Apart(all) => {
                    if all.len() != mode.kinds as usize {
                        return Err(format!("mode {at}: not an automaton a kind"));
                    }
                    for (kind, one) in all.iter().enumerate() {
                        one.verify(self.alphabet, 1).map_err(|e| format!("mode {at}, kind {kind}: {e}"))?;
                    }
                }
            }
            if let Some(gap) = &mode.gap {
                gap.verify(self.alphabet, 1).map_err(|e| format!("mode {at}, its whitespace: {e}"))?;
                if !mode.ws.is_empty() {
                    return Err(format!("mode {at}: whitespace both a set and an automaton"));
                }
            }
        }
        if !shared && (next != self.total_kinds || next as usize != self.then.len()) {
            return Err("the transitions are not one a kind".to_string());
        }
        match self.then.iter().find(|then| matches!(then, Transition::Push(mode) | Transition::Goto(mode) if *mode >= self.modes.len())) {
            Some(then) => Err(format!("{then:?} is to no mode")),
            None => Ok(()),
        }
    }

    /// The tokens of text to `sink`, the kind, where it starts and where
    /// it ends; then how many modes the input ends inside.
    #[inline]
    pub fn lex_str(&self, input: &str, sink: impl FnMut(usize, usize, usize)) -> Result<usize, ModedLexError> {
        self.lex(input.as_bytes(), true, sink)
    }

    /// `whole` is [`Automaton::token`]'s: the bytes are whole characters.
    #[inline(always)]
    fn lex(&self, bytes: &[u8], whole: bool, mut sink: impl FnMut(usize, usize, usize)) -> Result<usize, ModedLexError> {
        // A lexer of one mode with no kind remap and no stack transitions has no stack to keep.
        let mut failed = Failed::default();
        if let [mode] = &*self.modes
            && mode.kind_map.is_empty()
            && mode.first_kind == 0
            && mode.then.iter().all(|t| matches!(t, Transition::Stay | Transition::Goto(0)))
            && self.then.iter().all(|t| matches!(t, Transition::Stay | Transition::Goto(0)))
        {
            let mut pos = 0;
            loop {
                pos = mode.skip_with(bytes, pos, whole);
                if pos == bytes.len() {
                    return Ok(0);
                }
                let (_, Some((kind, end))) = mode.automaton.walk(bytes, pos, whole, Some((&mut failed, 0))) else {
                    return Err(ModedLexError::Stuck(mode.automaton.stuck(bytes, pos)));
                };
                sink(kind, pos, end);
                pos = end;
            }
        }
        let mut stack = ModeStack::new();
        let mut pos = 0;
        loop {
            let m = stack.current();
            let mode = &self.modes[m];
            pos = mode.skip_with(bytes, pos, whole);
            if pos == bytes.len() {
                return Ok(stack.depth());
            }
            let (_, Some((local, end))) = mode.automaton.walk(bytes, pos, whole, Some((&mut failed, m))) else {
                return Err(ModedLexError::Stuck(mode.automaton.stuck(bytes, pos)));
            };
            let kind = mode.flat_kind(local);
            stack.apply(self.then_local(m, local, kind)).map_err(|_| ModedLexError::PopAtBase { offset: pos })?;
            sink(kind, pos, end);
            pos = end;
        }
    }

    /// The tokens of text as spans, and how many modes it ends inside.
    pub fn spans_open(&self, input: &str) -> Result<(Vec<Spanned>, usize), ModedLexError> {
        let mut out = Vec::with_capacity(input.len() / 8 + 1);
        let open = self.lex(input.as_bytes(), true, |kind, start, end| out.push(Spanned { kind, start, len: end - start }))?;
        Ok((out, open))
    }

    /// Scans one token in the current mode of `stack`, advancing `pos` and
    /// updating `stack`; returns `Ok(None)` at the end of `bytes`.
    pub fn next_moded_span(
        &self,
        bytes: &[u8],
        pos: &mut usize,
        stack: &mut ModeStack,
        failed: &mut Failed,
    ) -> Result<Option<Spanned>, ModedLexError> {
        let m = stack.current();
        let mode = &self.modes[m];
        let whole = self.alphabet == Alphabet::Raw;
        if *pos >= bytes.len() {
            return Ok(None);
        }
        *pos = mode.skip_with(bytes, *pos, whole);
        if *pos >= bytes.len() {
            return Ok(None);
        }
        let start = *pos;
        let (_, Some((local, end))) = mode.automaton.walk(bytes, start, whole, Some((failed, m))) else {
            return Err(ModedLexError::Stuck(mode.automaton.stuck(bytes, start)));
        };
        let kind = mode.flat_kind(local);
        stack.apply(self.then_local(m, local, kind)).map_err(|_| ModedLexError::PopAtBase { offset: start })?;
        *pos = end;
        Ok(Some(Spanned { kind, start, len: end - start }))
    }

    /// The tokens of bytes as spans, which need not be UTF-8; an input
    /// that ends inside a mode is an error. Held by the crate's own
    /// tests; a caller outside reads the same bytes a token at a time
    /// by [`LexIr::next_span_at`] over [`LexIr::mode`]'s whitespace.
    #[cfg(test)]
    pub fn spans_bytes(&self, bytes: &[u8]) -> Result<Vec<Spanned>, ModedLexError> {
        let mut out = Vec::with_capacity(bytes.len() / 8 + 1);
        match self.lex(bytes, false, |kind, start, end| out.push(Spanned { kind, start, len: end - start }))? {
            0 => Ok(out),
            depth => Err(ModedLexError::Unclosed { depth }),
        }
    }

    /// The tokens of text as spans; an input that ends inside a mode is
    /// an error.
    pub fn spans(&self, input: &str) -> Result<Vec<Spanned>, ModedLexError> {
        match self.spans_open(input)? {
            (out, 0) => Ok(out),
            (_, depth) => Err(ModedLexError::Unclosed { depth }),
        }
    }

    /// The next token of a lexer of one mode: past the whitespace at
    /// `pos`, the token there, `pos` after it; `None` at the end.
    pub fn next_span(&self, input: &str, pos: &mut usize, failed: &mut Failed) -> Result<Option<Spanned>, LexError> {
        let (mode, bytes) = (&self.modes[0], input.as_bytes());
        if *pos >= bytes.len() {
            return Ok(None);
        }
        let whole = input.is_char_boundary(*pos);
        *pos = mode.skip_with(bytes, *pos, whole);
        if *pos >= bytes.len() {
            return Ok(None);
        }
        let start = *pos;
        let whole = input.is_char_boundary(start);
        match mode.automaton.walk(bytes, start, whole, Some((failed, 0))) {
            (_, Some((kind, end))) => {
                *pos = end;
                Ok(Some(Spanned { kind: mode.flat_kind(kind), start, len: end - start }))
            }
            _ => Err(mode.automaton.stuck(bytes, start)),
        }
    }

    /// The token of a lexer of one mode that starts at `at`, its kind
    /// and its length, no whitespace passed; `None` at the end. `failed`
    /// is what is learnt of `bytes`, where the walks of one input are
    /// asked one after another.
    pub fn next_span_at(&self, bytes: &[u8], at: usize, failed: Option<&mut Failed>) -> Result<Option<(usize, usize)>, LexError> {
        if at >= bytes.len() {
            return Ok(None);
        }
        let mode = &self.modes[0];
        match mode.automaton.walk(bytes, at, self.alphabet == Alphabet::Raw, failed.map(|failed| (failed, 0))) {
            (_, Some((kind, end))) => Ok(Some((mode.flat_kind(kind), end - at))),
            _ => Err(mode.automaton.stuck(bytes, at)),
        }
    }


    /// (docs/streaming.md), in `mode`, which is the caller's to keep:
    /// on [`Step::Token`] it applies [`LexIr::then_in`] of the current
    /// mode and kind to its own stack, and at [`Step::Done`] sees that
    /// the stack is at its base. `base` is where in the stream `chunk` starts, `pos` where
    /// the lexer is, inside the chunk, and `last` that nothing comes
    /// after the chunk.
    ///
    /// A token is given once no more input could make it longer: where
    /// the automaton is alive at the end of a chunk that is not the
    /// last, [`Step::NeedInput`] says from where to keep the bytes, to
    /// be asked again with more. The automaton is trimmed, alive only
    /// where a token can still be come to, so a token is not waited for
    /// that cannot be, and an error is the error of the whole input.
    ///
    /// Caller preconditions: `self` must satisfy [`LexIr::verify`],
    /// `mode < self.modes()`, `*pos >= base`, `(*pos - base) as usize <= chunk.len()`,
    /// and `base <= u64::MAX - chunk.len() as u64`.
    pub fn scan_step(&self, mode: usize, chunk: &[u8], base: u64, pos: &mut u64, last: bool) -> Step {
        debug_assert!(*pos >= base && (*pos - base) as usize <= chunk.len(), "the cursor must sit inside the chunk");
        let mode = &self.modes[mode];
        // A chunk may end inside a character: no way of whole characters.
        let whole = self.alphabet == Alphabet::Raw;
        if let Tables::Merged(aut) = &mode.automaton {
            let gap = mode.gap.as_ref().map(|g| (&*g.trans, &*g.accept, &*g.ways, g.plain as usize, g.first_final as usize, g.start));
            let exec_first = if mode.kind_map.is_empty() { mode.first_kind } else { 0 };
            return match scan_step_merged_exec(
                &mode.skips,
                gap,
                &aut.trans,
                &aut.accept,
                &aut.ways,
                aut.plain as usize,
                aut.first_final as usize,
                aut.start,
                exec_first,
                mode.kinds,
                Ghost::assume_new(),
                chunk,
                base,
                pos,
                last,
                whole,
            ) {
                ScanStepOutcome::NeedInput { carry_from } => Step::NeedInput { carry_from },
                ScanStepOutcome::Done => Step::Done,
                ScanStepOutcome::Token { kind, start, end } => {
                    let flat = if mode.kind_map.is_empty() { kind } else { mode.kind_map[kind] as usize };
                    Step::Token { kind: flat, start, end }
                }
                ScanStepOutcome::Stuck { offset, at } => Step::Stuck(LexError { offset: offset as usize, ..mode.automaton.stuck(chunk, at) }),
            };
        }
        let mut i = (*pos - base) as usize;
        match &mode.gap {
            None => {
                while i < chunk.len() && mode.skips[chunk[i] as usize] {
                    i += 1;
                }
            }
            // Whitespace that may go on past the chunk is kept whole.
            Some(gap) => loop {
                let (live, skipped) = gap.token(chunk, i, whole);
                if live && !last {
                    *pos = base + i as u64;
                    return Step::NeedInput { carry_from: *pos };
                }
                match skipped {
                    Some((_, end)) => i = end,
                    None => break,
                }
            },
        }
        *pos = base + i as u64;
        if i == chunk.len() {
            return if last { Step::Done } else { Step::NeedInput { carry_from: *pos } };
        }
        let (live, best) = mode.automaton.token(chunk, i, whole);
        if live && !last {
            return Step::NeedInput { carry_from: *pos };
        }
        match best {
            Some((local, end)) => {
                let start = *pos;
                *pos = base + end as u64;
                Step::Token { kind: mode.flat_kind(local), start, end: *pos }
            }
            None => Step::Stuck(LexError { offset: *pos as usize, ..mode.automaton.stuck(chunk, i) }),
        }
    }

    /// The text of tokens, each a kind and what it is spelled: a mode's
    /// separator before each token lexed in it but the first, the tokens
    /// of a raw mode abutting. `None` where a text is not of its kind, a
    /// kind is not of the mode the tokens before it lead to, the modes
    /// are not all left at the end, or the text does not lex back to the
    /// tokens.
    pub fn print(&self, tokens: &[(usize, &[u8])]) -> Option<Vec<u8>> {
        let mut stack = ModeStack::new();
        let mut out = Vec::new();
        for (index, (kind, text)) in tokens.iter().enumerate() {
            let m = stack.current();
            let mode = &self.modes[m];
            let local = mode.local_kind(*kind)?;
            if mode.automaton.kind_of(text) != Some(local) {
                return None;
            }
            if index > 0
                && let Some(sep) = &mode.sep
            {
                out.extend_from_slice(sep);
            }
            out.extend_from_slice(text);
            stack.apply(self.then_local(m, local, *kind)).ok()?;
        }
        if stack.depth() != 0 {
            return None;
        }
        let mut at = 0;
        let back = self.lex(&out, true, |kind, from, to| {
            if tokens.get(at).is_some_and(|(k, text)| *k == kind && **text == out[from..to]) {
                at += 1;
            } else {
                at = usize::MAX;
            }
        });
        (back == Ok(0) && at == tokens.len()).then_some(out)
    }

    /// The IR as text: each mode's sizes, a digest of its tables, and
    /// every state that has a way or is final.
    pub fn dump(&self) -> String {
        use std::fmt::Write;
        let bytes = |set: &ByteSet| set.ranges().iter().map(|(lo, hi)| if lo == hi { format!("{lo:02x}") } else { format!("{lo:02x}-{hi:02x}") }).collect::<Vec<_>>().join(" ");
        let mut out = format!("lexer ir: {}, {} kinds\n", if self.alphabet == Alphabet::Utf8 { "text" } else { "bytes" }, self.total_kinds);
        for (at, mode) in self.modes.iter().enumerate() {
            let digest = |a: &Automaton| a.trans.iter().chain(a.accept.iter()).fold(0xcbf2_9ce4_8422_2325u64, |hash, word| (hash ^ *word as u64).wrapping_mul(0x0100_0000_01b3));
            let sep = mode.sep.as_ref().map_or("none".to_string(), |sep| sep.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" "));
            let ws = match &mode.gap {
                Some(gap) => format!("an automaton of {} states", gap.states() - 1),
                None => bytes(&mode.ws),
            };
            if mode.kind_map.is_empty() {
                writeln!(out, "mode {at}: kinds {}..{}, sep {sep}, ws {ws}", mode.first_kind, mode.first_kind + mode.kinds).unwrap();
            } else {
                let mapped: Vec<String> = mode.kind_map.iter().map(u32::to_string).collect();
                writeln!(out, "mode {at}: kinds [{}], sep {sep}, ws {ws}", mapped.join(", ")).unwrap();
            }
            let a = match &mode.automaton {
                Tables::Merged(one) => one,
                Tables::Apart(all) => {
                    writeln!(out, "  past the cap of states, an automaton a kind:").unwrap();
                    for (kind, a) in all.iter().enumerate() {
                        writeln!(out, "  kind {}: {} states, {} passed; tables {:016x}", mode.flat_kind(kind), a.states() - 1, a.ways.len(), digest(a)).unwrap();
                    }
                    continue;
                }
            };
            writeln!(out, "  {} states: plain 1..={}, passed, final from {}; start {}; tables {:016x}", a.states() - 1, a.plain, a.first_final, a.start, digest(a)).unwrap();
            for (s, way) in (a.plain as usize + 1..).zip(&*a.ways) {
                let accept = if a.accept[s] == 0 { String::new() } else { format!(", ends kind {}", mode.flat_kind(a.accept[s] as usize - 1)) };
                match way {
                    Way::Needles { needles, n, below, high } => writeln!(
                        out,
                        "  {s}: needles {}{}{}{accept}",
                        needles[..*n as usize].iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" "),
                        if *below == 0 { String::new() } else { format!(" and below {below:02x}") },
                        if *high { "" } else { " and past ASCII" }
                    ),
                    Way::Loop(stay) => writeln!(out, "  {s}: loop {}{accept}", bytes(stay)),
                    Way::Range { lo, hi } => writeln!(out, "  {s}: loop {lo:02x}-{hi:02x}{accept}"),
                }
                .unwrap();
            }
            let finals: Vec<String> = (a.first_final as usize..a.states()).map(|s| mode.flat_kind(a.accept[s] as usize - 1).to_string()).collect();
            writeln!(out, "  final, of kinds: {}", finals.join(" ")).unwrap();
        }
        if self.then.is_empty() {
            for (at, mode) in self.modes.iter().enumerate() {
                for (local, then) in mode.then.iter().enumerate().filter(|(_, then)| **then != Transition::Stay) {
                    writeln!(out, "mode {at}, kind {}: {then:?}", mode.flat_kind(local)).unwrap();
                }
            }
        } else {
            for (kind, then) in self.then.iter().enumerate().filter(|(_, then)| **then != Transition::Stay) {
                writeln!(out, "kind {kind}: {then:?}").unwrap();
            }
        }
        out
    }
}

const fn skips_of(ws: ByteSet) -> [bool; 256] {
    let mut skips = [false; 256];
    let mut b = 0;
    while b < 256 {
        skips[b] = ws.contains(b as u8);
        b += 1;
    }
    skips
}

/// An IR as a constant, of the tables another IR printed
/// ([`LexIr::bake`]). The macros write these, of an IR they made of a
/// lexer they checked and held to [`LexIr::verify`] as they expanded;
/// nothing is checked here.
#[doc(hidden)]
pub mod baked {
    use super::*;

    pub const fn automaton(trans: &'static [u16], accept: &'static [u16], start: u16, plain: u16, first_final: u16, ways: &'static [Way]) -> Automaton {
        Automaton { trans: Cow::Borrowed(trans), accept: Cow::Borrowed(accept), start, plain, first_final, ways: Cow::Borrowed(ways) }
    }

    pub const fn apart(all: &'static [Automaton]) -> Tables {
        Tables::Apart(Cow::Borrowed(all))
    }

    pub const fn mode(sep: Option<&'static [u8]>, ws: ByteSet, gap: Option<Automaton>, first_kind: u32, kinds: u32, automaton: Tables) -> ModeIr {
        let sep = match sep {
            Some(sep) => Some(Cow::Borrowed(sep)),
            None => None,
        };
        ModeIr {
            sep,
            ws,
            skips: skips_of(ws),
            gap,
            first_kind,
            kinds,
            kind_map: Cow::Borrowed(&[]),
            then: Cow::Borrowed(&[]),
            automaton,
        }
    }

    pub const fn mode_mapped(
        sep: Option<&'static [u8]>,
        ws: ByteSet,
        gap: Option<Automaton>,
        first_kind: u32,
        kinds: u32,
        kind_map: &'static [u32],
        then: &'static [Transition],
        automaton: Tables,
    ) -> ModeIr {
        let sep = match sep {
            Some(sep) => Some(Cow::Borrowed(sep)),
            None => None,
        };
        ModeIr {
            sep,
            ws,
            skips: skips_of(ws),
            gap,
            first_kind,
            kinds,
            kind_map: Cow::Borrowed(kind_map),
            then: Cow::Borrowed(then),
            automaton,
        }
    }

    pub const fn ir(alphabet: Alphabet, modes: &'static [ModeIr], then: &'static [Transition]) -> LexIr {
        LexIr { alphabet, modes: Cow::Borrowed(modes), total_kinds: then.len() as u32, then: Cow::Borrowed(then) }
    }

    pub const fn ir_mapped(alphabet: Alphabet, modes: &'static [ModeIr], total_kinds: u32, then: &'static [Transition]) -> LexIr {
        LexIr { alphabet, modes: Cow::Borrowed(modes), total_kinds, then: Cow::Borrowed(then) }
    }
}

impl LexIr {
    /// The Rust of this IR as a constant, [`baked`] being at `core`'s
    /// `ir::baked`: an expression, equal to this IR.
    pub fn bake(&self, core: &str) -> String {
        use std::fmt::Write;
        let set = |set: &ByteSet| {
            let ranges: Vec<String> = set.ranges().iter().map(|(lo, hi)| format!(".union({core}::lex::ByteSet::range({lo}, {hi}))")).collect();
            format!("{core}::lex::ByteSet::empty(){}", ranges.concat())
        };
        let list = |items: &[u16]| items.iter().map(u16::to_string).collect::<Vec<_>>().join(",");
        // The modes in a static of their own: a value of them is not one
        // a constant may drop.
        let automaton = |a: &Automaton| {
            let ways: Vec<String> = a
                .ways
                .iter()
                .map(|way| match way {
                    Way::Needles { needles, n, below, high } => format!("{core}::ir::Way::Needles {{ needles: {needles:?}, n: {n}, below: {below}, high: {high} }}"),
                    Way::Loop(stay) => format!("{core}::ir::Way::Loop({})", set(stay)),
                    Way::Range { lo, hi } => format!("{core}::ir::Way::Range {{ lo: {lo}, hi: {hi} }}"),
                })
                .collect();
            format!("{core}::ir::baked::automaton(&[{}], &[{}], {}, {}, {}, &[{}])", list(&a.trans), list(&a.accept), a.start, a.plain, a.first_final, ways.join(","))
        };
        let mut out = "{ ".to_string();
        for (at, mode) in self.modes.iter().enumerate() {
            if let Tables::Apart(all) = &mode.automaton {
                let all: Vec<String> = all.iter().map(&automaton).collect();
                write!(out, "static APART_{at}: [{core}::ir::Automaton; {}] = [{}]; ", all.len(), all.join(",")).unwrap();
            }
        }
        let any_mapped = self.modes.iter().any(|m| !m.kind_map.is_empty() || !m.then.is_empty());
        write!(out, "static MODES: [{core}::ir::ModeIr; {}] = [", self.modes.len()).unwrap();
        for (at, mode) in self.modes.iter().enumerate() {
            let tables = match &mode.automaton {
                Tables::Merged(one) => format!("{core}::ir::Tables::Merged({})", automaton(one)),
                Tables::Apart(_) => format!("{core}::ir::baked::apart(&APART_{at})"),
            };
            let sep = mode.sep.as_ref().map_or("None".to_string(), |sep| format!("Some(&{:?})", &**sep));
            let gap = mode.gap.as_ref().map_or("None".to_string(), |gap| format!("Some({})", automaton(gap)));
            if mode.kind_map.is_empty() && mode.then.is_empty() {
                write!(out, "{core}::ir::baked::mode({sep}, {}, {gap}, {}, {}, {}),", set(&mode.ws), mode.first_kind, mode.kinds, tables).unwrap();
            } else {
                let kmap: Vec<String> = mode.kind_map.iter().map(u32::to_string).collect();
                let mthen: Vec<String> = mode.then.iter().map(|t| format!("{core}::modes::Transition::{t:?}")).collect();
                write!(
                    out,
                    "{core}::ir::baked::mode_mapped({sep}, {}, {gap}, {}, {}, &[{}], &[{}], {}),",
                    set(&mode.ws),
                    mode.first_kind,
                    mode.kinds,
                    kmap.join(","),
                    mthen.join(","),
                    tables
                )
                .unwrap();
            }
        }
        if any_mapped {
            write!(out, "]; {core}::ir::baked::ir_mapped({core}::ir::Alphabet::{:?}, &MODES, {}, &[", self.alphabet, self.total_kinds).unwrap();
        } else {
            write!(out, "]; {core}::ir::baked::ir({core}::ir::Alphabet::{:?}, &MODES, &[", self.alphabet).unwrap();
        }
        for then in &*self.then {
            write!(out, "{core}::modes::Transition::{then:?},").unwrap();
        }
        out.push_str("]) }");
        out
    }
}

/// The tokens of a text a grammar sees, by an IR and the kinds the
/// grammar ignores: what a back end makes of them
/// ([`crate::ir_walk::Backend::scan`]).
pub trait CompiledScan: Send + Sync {
    /// The kinds and the spans of `input`'s tokens after what the two
    /// have, the ignored ones left out; then how many modes the input
    /// ends inside and whether its last token is one ignored. Or the
    /// error [`LexIr::lex_str`] gives, said from where the scan stopped,
    /// and what was written is the caller's to drop.
    fn scan(&self, input: &str, kinds: &mut Vec<u32>, spans: &mut Vec<(u32, u32)>) -> Result<(usize, bool), ModedLexError>;
}

/// [`LexIr::lex_str`] as a [`CompiledScan`]: the interpreter.
pub(crate) struct Interpreted {
    pub(crate) ir: LexIr,
    pub(crate) ignored: Box<[bool]>,
}

impl CompiledScan for Interpreted {
    fn scan(&self, input: &str, kinds: &mut Vec<u32>, spans: &mut Vec<(u32, u32)>) -> Result<(usize, bool), ModedLexError> {
        let mut last_ignored = false;
        let open = self.ir.lex_str(input, |kind, from, to| {
            last_ignored = self.ignored[kind];
            if !last_ignored {
                kinds.push(kind as u32);
                spans.push((from as u32, to as u32));
            }
        })?;
        Ok((open, last_ignored))
    }
}

impl LexIr {
    /// A mode, as a back end reads it.
    pub fn mode(&self, at: usize) -> &ModeIr {
        &self.modes[at]
    }

    /// The longest token of `mode` that goes on from `state`, come to
    /// with the bytes before `at` read: its kind in the mode and where
    /// it ends, the state's own end among them. What code printed from
    /// the rows asks where it has no code for a state; a row a byte,
    /// no way taken.
    ///
    /// Beside it, where the walk stopped; a state `failed` knows stops
    /// it.
    #[doc(hidden)]
    pub fn resume(&self, mode: usize, state: usize, bytes: &[u8], at: usize, failed: &Failed) -> (Option<(usize, usize)>, usize) {
        // Nothing learnt, nothing asked a byte.
        match failed.0.is_empty() {
            true => self.resume_by::<false>(mode, state, bytes, at, failed),
            false => self.resume_by::<true>(mode, state, bytes, at, failed),
        }
    }

    #[inline(always)]
    fn resume_by<const ASK: bool>(&self, mode: usize, state: usize, bytes: &[u8], mut at: usize, failed: &Failed) -> (Option<(usize, usize)>, usize) {
        let Tables::Merged(a) = &self.modes[mode].automaton else { return (None, at) };
        let (mut state, mut best) = (state, None);
        loop {
            match a.accepts(state) {
                Some(kind) => best = Some((kind, at)),
                None if ASK && failed.has(mode, state, at) => return (best, at),
                None => {}
            }
            let Some(b) = bytes.get(at) else { return (best, at) };
            state = a.row(state)[*b as usize] as usize;
            if state == 0 {
                return (best, at);
            }
            at += 1;
        }
    }

    /// [`Failed::learn`] of `mode`'s automaton: what printed code says,
    /// cold, where a walk backed up far.
    #[doc(hidden)]
    #[cold]
    #[inline(never)]
    pub fn learn(&self, mode: usize, failed: &mut Failed, bytes: &[u8], start: usize, end: usize) {
        if let Tables::Merged(a) = &self.modes[mode].automaton {
            failed.learn(a, mode, bytes, start, end);
        }
    }

    /// Why no token of `mode` starts at `at`: what printed code says,
    /// cold, where it found none.
    #[doc(hidden)]
    #[cold]
    #[inline(never)]
    pub fn refusal(&self, mode: usize, bytes: &[u8], at: usize) -> LexError {
        self.modes[mode].automaton.stuck(bytes, at)
    }
}

impl ModeIr {
    /// The bytes skipped between tokens, where the whitespace is a set.
    pub fn whitespace(&self) -> &[bool; 256] {
        &self.skips
    }

    /// The whitespace as an automaton of one kind, where it is no set.
    pub fn gap(&self) -> Option<&Automaton> {
        self.gap.as_ref()
    }

    /// The flat kind of the mode's first token; a token's is its kind
    /// in the mode after it (when contiguous).
    pub fn first_kind(&self) -> usize {
        self.first_kind as usize
    }

    /// How many local tokens this mode defines.
    pub fn kinds(&self) -> usize {
        self.kinds as usize
    }

    /// The flat kind of local token `local` in this mode.
    #[inline]
    pub fn flat_kind(&self, local: usize) -> usize {
        if self.kind_map.is_empty() {
            self.first_kind as usize + local
        } else {
            self.kind_map[local] as usize
        }
    }

    /// The local token index of `flat` in this mode, if present.
    #[inline]
    pub fn local_kind(&self, flat: usize) -> Option<usize> {
        if self.kind_map.is_empty() {
            flat.checked_sub(self.first_kind as usize).filter(|&local| local < self.kinds as usize)
        } else {
            self.kind_map.iter().position(|&k| k as usize == flat)
        }
    }

    /// The optional explicit local→flat kind map (empty when contiguous).
    pub fn kind_map(&self) -> &[u32] {
        &self.kind_map
    }

    /// What local token `local` in this mode does to the mode stack.
    #[inline]
    pub fn then(&self, local: usize) -> Transition {
        self.then.get(local).copied().unwrap_or(Transition::Stay)
    }

    pub fn tables(&self) -> &Tables {
        &self.automaton
    }

    /// Past the whitespace at `pos`: its bytes, or its automaton where
    /// it is no set of them. Assumes raw bytes (`whole = false`); use
    /// [`ModeIr::skip_with`] with `whole = true` when `bytes` is known
    /// valid UTF-8.
    #[inline(always)]
    pub fn skip(&self, bytes: &[u8], pos: usize) -> usize {
        self.skip_with(bytes, pos, false)
    }

    /// Past the whitespace at `pos`: its bytes, or its automaton where
    /// it is no set of them, passing `whole` to the gap automaton.
    #[inline(always)]
    pub fn skip_with(&self, bytes: &[u8], mut pos: usize, whole: bool) -> usize {
        match &self.gap {
            None => {
                while pos < bytes.len() && self.skips[bytes[pos] as usize] {
                    pos += 1;
                }
            }
            Some(gap) => {
                while let (_, Some((_, end))) = gap.token(bytes, pos, whole) {
                    pos = end;
                }
            }
        }
        pos
    }

    fn of(bytes: &ByteLexer, sep: Option<Vec<u8>>, first_kind: usize, kind_map: Vec<u32>, then: Vec<Transition>) -> Result<ModeIr, NoIr> {
        let alphabet = if bytes.raw { Alphabet::Raw } else { Alphabet::Utf8 };
        let (ws, gap) = match (&bytes.ws_bytes, &sep) {
            (Some(ws), _) => (ws.iter().fold(ByteSet::empty(), |set, b| set.union(ByteSet::single(*b))), None),
            // A raw mode skips nothing.
            (None, None) => (ByteSet::empty(), None),
            // Whitespace that is no bytes at all, a counted lexer's
            // headers', which abut: nothing to skip.
            (None, Some(_)) if !bytes.ws.accepting.iter().any(|accepts| *accepts) => (ByteSet::empty(), None),
            (None, Some(_)) => {
                (ByteSet::empty(), Some(Automaton::of_one(&bytes.ws, alphabet).ok_or(NoIr::States)?))
            }
        };
        let automaton = match &bytes.merged {
            Some(merged) => Tables::Merged(Automaton::of(merged, alphabet)),
            None => Tables::Apart(bytes.tokens.iter().map(|token| Automaton::of_one(token, alphabet)).collect::<Option<Vec<_>>>().ok_or(NoIr::States)?.into()),
        };
        Ok(ModeIr {
            sep: sep.map(Cow::Owned),
            ws,
            skips: skips_of(ws),
            gap,
            first_kind: first_kind as u32,
            kinds: bytes.tokens.len() as u32,
            kind_map: kind_map.into(),
            then: then.into(),
            automaton,
        })
    }
}

#[cfg(kani)]
mod proofs;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modes::{Mode, ModeToken};
    use crate::re::Re;

    fn s(x: &str) -> Re<char> {
        Re::string(x.chars())
    }

    /// Names with keywords taken out, a string with escapes, numbers and
    /// two operators one of which starts the other.
    fn lexer() -> Lexer<char> {
        let letter = Re::set('a'..='z');
        let name = letter.clone().plus().inter(s("if").complement()).inter(s("in").complement());
        let string = Re::sym('"').concat(Re::not_set(['"', '\\']).union(Re::sym('\\').concat(Re::any())).star()).concat(Re::sym('"'));
        let number = Re::set('0'..='9').plus();
        Lexer::new(' ', Re::set([' ', '\n']), vec![s("if"), s("in"), name, string, number, s("<<"), s("<"), s("=")]).unwrap()
    }

    fn tokens(ir: &LexIr, input: &str) -> Result<(Vec<(usize, usize, usize)>, usize), ModedLexError> {
        let mut out = Vec::new();
        let open = ir.lex_str(input, |kind, from, to| out.push((kind, from, to)))?;
        Ok((out, open))
    }

    /// The reference's spans, in characters, as bytes of `input`; an
    /// error by where it is, the reference saying nothing more.
    pub(crate) fn in_bytes(input: &str, spans: Result<Vec<crate::lex::Spanned>, usize>) -> Result<Vec<(usize, usize, usize)>, usize> {
        let at = |nth: usize| input.char_indices().nth(nth).map_or(input.len(), |(at, _)| at);
        spans.map(|spans| spans.iter().map(|t| (t.kind, at(t.start), at(t.start + t.len))).collect()).map_err(at)
    }

    /// What the IR lexes against the reference: the same tokens, or a
    /// refusal at the same place.
    fn held(lexer: &Lexer<char>, ir: &LexIr, input: &str) {
        let want = in_bytes(input, lexer.lex_spans(input.chars()).map_err(|e| e.offset));
        match (tokens(ir, input), want) {
            (Ok((ours, 0)), Ok(theirs)) => assert_eq!(ours, theirs, "{input:?}"),
            (Err(ModedLexError::Stuck(ours)), Err(theirs)) => assert_eq!(ours.offset, theirs, "{input:?}"),
            (ours, theirs) => panic!("{input:?}: {ours:?} and {theirs:?}"),
        }
    }

    #[test]
    fn an_ir_lexes_what_the_reference_lexes() {
        let lexer = lexer();
        let ir = LexIr::of_text(&lexer).unwrap();
        ir.verify().unwrap();
        let [states, passed, finals] = ir.census();
        assert!(passed >= 3 && finals >= 2 && states > passed + finals, "{}", ir.dump());
        // A string takes characters past ASCII, so some states are inside
        // one, and none of those has a way or ends a token.
        let a = &ir.modes[0].automaton.all()[0];
        let inside = a.inside_a_character();
        assert!(inside.iter().any(|at| *at));
        assert!((1..a.states()).all(|s| !inside[s] || (s <= a.plain as usize && a.accept[s] == 0)));
        for input in ["if x << 12 = \"a\\\"b\" in\ny", "iff inn i", "\"żółw \\\\ ü\" < <<<", "", "  ", "x \"open", "x ?", "12ab", "\"\\", "ż"] {
            held(&lexer, &ir, input);
        }
    }

    /// A token that must end in `/` after names and dots, `a.b/`, beside
    /// names and a dot: in `a.a.a…` its walk from each name reads to the
    /// end and backs up. What is learnt of the input changes no token,
    /// and the walks are as long as the input once: 4,000 names cost
    /// what 64,000 do in a sixteenth of the bytes, where each name was a
    /// walk to the end.
    #[test]
    fn a_walk_that_backs_up_far_is_not_walked_again() {
        let name = Re::set('a'..='z').plus();
        let path = Re::set(('a'..='z').chain(['.'])).plus().concat(Re::sym('/'));
        let lexer = Lexer::new(' ', Re::sym(' '), vec![name, s("."), path]).unwrap();
        let ir = LexIr::of_text(&lexer).unwrap();
        for input in ["a.a.a", "a.a/a.a", "a.b.c/d", "a. a.b/", &"ab.".repeat(40), &format!("{}/", "a.".repeat(40)), &format!("{}a/ a", "a.".repeat(40))] {
            held(&lexer, &ir, input);
        }
        let time = |n: usize| {
            let text = format!("x{}", ".a".repeat(n));
            (0..3)
                .map(|_| {
                    let at = std::time::Instant::now();
                    assert_eq!(tokens(&ir, &text).unwrap().0.len(), 2 * n + 1);
                    at.elapsed()
                })
                .min()
                .unwrap()
        };
        let (n, sixteen) = (time(4_000), time(64_000));
        assert!(sixteen < n * 48, "{n:?} for 4,000, {sixteen:?} for 64,000");
    }

    /// Whitespace that is no set of bytes, a comment to the end of its
    /// line and a space past ASCII: an automaton of its own in the IR,
    /// lexed as the reference lexes it, baked or not.
    #[test]
    fn whitespace_that_is_an_automaton_is_skipped() {
        let comment = Re::sym('#').concat(Re::not_set(['\n']).star()).concat(Re::sym('\n'));
        let ws = Re::set([' ', '\n', '\u{a0}']).union(comment);
        let lexer = Lexer::new(' ', ws, vec![Re::set('a'..='z').plus(), Re::set('0'..='9').plus(), s("=")]).unwrap();
        assert!(lexer.compile_bytes().unwrap().ws_bytes.is_none());
        let ir = LexIr::of_text(&lexer).unwrap();
        ir.verify().unwrap();
        assert!(ir.modes[0].gap.is_some() && ir.dump().contains("ws an automaton of"), "{}", ir.dump());
        assert!(ir.bake("parso_core").contains("Some(parso_core::ir::baked::automaton("));
        for input in ["a = 1", "a\u{a0}=\u{a0}1 # one\nb=2", "# only\n", "#", "a # open", "a\u{a1}", "\u{a0}\u{a0}", "a #x\n#y\n\n b", "a ?"] {
            held(&lexer, &ir, input);
        }
        // The automaton of the whitespace damaged is refused.
        let mut bad = ir.clone();
        let gap = bad.modes.to_mut()[0].gap.as_mut().unwrap();
        gap.first_final -= 1;
        assert!(bad.verify().is_err());
    }

    /// A lexer whose tokens merged are past the cap of states: its IR is
    /// an automaton a token, and lexes as the reference does.
    #[test]
    fn a_mode_past_the_cap_is_an_automaton_a_token() {
        let ab = || Re::set(['a', 'b']);
        // An `a` thirteen from the end: 2^13 states to know it by.
        let late = (0..12).fold(ab().star().concat(Re::sym('a')), |re, _| re.concat(ab()));
        let string = Re::sym('"').concat(Re::not_set(['"']).star()).concat(Re::sym('"'));
        let lexer = Lexer::new(' ', Re::sym(' '), vec![late, Re::set('0'..='9').plus(), string, s("<<"), s("<")]).unwrap();
        assert!(lexer.compile_bytes().unwrap().merged.is_none());
        let ir = LexIr::of_text(&lexer).unwrap();
        ir.verify().unwrap();
        assert!(matches!(&ir.modes[0].automaton, Tables::Apart(all) if all.len() == 5));
        assert!(ir.dump().contains("past the cap of states") && ir.bake("parso_core").contains("parso_core::ir::baked::apart(&APART_0)"));
        let long = format!("{} 12 <<< \"é\" {}", "ab".repeat(20), "b".repeat(13));
        for input in [long.as_str(), "abbbbbbbbbbbb 7", "abbbbbbbbbbbbb", "bbbbbbbbbbbbb", "ab", "12 \"open", "<<<<", "12x", "", "  ", "?"] {
            held(&lexer, &ir, input);
        }
        // Tokens print to the text that lexes back, and one automaton fewer is refused.
        assert_eq!(ir.print(&[(1, b"12"), (4, b"<"), (3, b"<<")]).as_deref(), Some(&b"12 < <<"[..]));
        assert_eq!(ir.print(&[(1, b"<")]), None);
        let mut bad = ir.clone();
        let Tables::Apart(all) = &mut bad.modes.to_mut()[0].automaton else { unreachable!() };
        all.to_mut().pop();
        assert!(bad.verify().is_err());
    }

    #[test]
    fn a_way_that_is_not_its_row_is_refused() {
        let ir = LexIr::of_text(&lexer()).unwrap();
        let ways = ir.modes[0].automaton.all()[0].ways.len();
        let mut refused = 0;
        for at in 0..ways {
            for damage in 0..4 {
                let mut bad = ir.clone();
                let Tables::Merged(a) = &mut bad.modes.to_mut()[0].automaton else { unreachable!() };
                a.ways.to_mut()[at] = match (a.ways[at], damage) {
                    // A needle fewer: a byte that leaves is skipped.
                    (Way::Needles { needles, n, below, high }, 0) if n > 0 => Way::Needles { needles, n: n - 1, below, high },
                    // High bytes said to stay where they do not.
                    (Way::Needles { needles, n, below, high: false }, 1) => Way::Needles { needles, n, below, high: true },
                    (Way::Range { lo, hi }, 2) if hi < 255 => Way::Range { lo, hi: hi + 1 },
                    (Way::Range { lo, hi }, 3) if lo > 0 => Way::Range { lo: lo - 1, hi },
                    (Way::Loop(stay), 2) => Way::Loop(stay.union(ByteSet::single(b'"'))),
                    _ => continue,
                };
                assert!(bad.verify().is_err(), "way {at} damaged as {damage} is taken: {:?}", bad.modes[0].automaton.all()[0].ways[at]);
                refused += 1;
            }
        }
        assert!(refused >= 4, "{refused} of {ways} ways damaged");
        // A final state that leads on, a state past the last, a kind past
        // the last, and tables cut short.
        let a = &ir.modes[0].automaton.all()[0];
        let (last, start) = (a.states() - 1, a.start);
        let damaged: [&dyn Fn(&mut Automaton); 5] = [
            &|a| a.trans.to_mut()[last * 256 + b'x' as usize] = start,
            &|a| a.trans.to_mut()[start as usize * 256] = last as u16 + 1,
            &|a| a.accept.to_mut()[last] = 99,
            &|a| a.first_final -= 1,
            &|a| a.accept.to_mut()[last] = 0,
        ];
        for (at, damage) in damaged.iter().enumerate() {
            let mut bad = ir.clone();
            let Tables::Merged(a) = &mut bad.modes.to_mut()[0].automaton else { unreachable!() };
            damage(a);
            assert!(bad.verify().is_err(), "damage {at} is taken");
        }
    }

    #[test]
    fn tokens_print_to_the_text_that_lexes_back() {
        let ir = LexIr::of_text(&lexer()).unwrap();
        let spelled: [(usize, &[u8]); 5] = [(0, b"if"), (2, b"x"), (5, b"<<"), (4, b"12"), (3, "\"ż\"".as_bytes())];
        let text = ir.print(&spelled).unwrap();
        assert_eq!(text, "if x << 12 \"ż\"".as_bytes());
        // A keyword spelled as a name, a text of another kind, a kind
        // past the last.
        assert_eq!(ir.print(&[(2, b"if")]), None);
        assert_eq!(ir.print(&[(4, b"x")]), None);
        assert_eq!(ir.print(&[(9, b"x")]), None);
    }

    #[test]
    fn modes_are_followed_and_raw_tokens_abut() {
        // A string as tokens of a raw mode: its text, an escape, its end.
        let main = Mode {
            ws: Some((' ', Re::sym(' '))),
            tokens: vec![
                ModeToken { re: Re::set('a'..='z').plus(), then: Transition::Stay },
                ModeToken { re: Re::sym('"'), then: Transition::Push(1) },
            ],
        };
        let text = Mode {
            ws: None,
            tokens: vec![
                ModeToken { re: Re::not_set(['"', '\\']).plus(), then: Transition::Stay },
                ModeToken { re: Re::sym('\\').concat(Re::any()), then: Transition::Stay },
                ModeToken { re: Re::sym('"'), then: Transition::Pop },
            ],
        };
        let lexer = ModedLexer::new(vec![main, text]).unwrap();
        let ir = LexIr::of_modes(&lexer).unwrap();
        ir.verify().unwrap();
        for input in ["ab \"c d\\\"é\" e", "\"\"", "a \"open", "\"a\\", "a ? b"] {
            let at = |nth: usize| input.char_indices().nth(nth).map_or(input.len(), |(at, _)| at);
            let want = lexer.lex_spans(input.chars()).map(|spans| spans.iter().map(|t| (t.kind, at(t.start), at(t.start + t.len))).collect::<Vec<_>>());
            match (ir.spans(input), want) {
                (Ok(ours), Ok(theirs)) => assert_eq!(ours.iter().map(|t| (t.kind, t.start, t.start + t.len)).collect::<Vec<_>>(), theirs, "{input:?}"),
                (Err(ModedLexError::Stuck(ours)), Err(ModedLexError::Stuck(theirs))) => assert_eq!(ours.offset, at(theirs.offset), "{input:?}"),
                (Err(ours), Err(theirs)) => assert_eq!(ours, theirs, "{input:?}"),
                (ours, theirs) => panic!("{input:?}: {ours:?} and {theirs:?}"),
            }
        }
        let spelled: [(usize, &[u8]); 5] = [(0, b"ab"), (1, b"\""), (2, b"c d"), (4, b"\""), (0, b"e")];
        assert_eq!(ir.print(&spelled).unwrap(), b"ab \"c d\" e");
        // Two texts that abut are one when lexed back; a mode left open.
        assert_eq!(ir.print(&[(1, b"\""), (2, b"c"), (2, b"d"), (4, b"\"")]), None);
        assert_eq!(ir.print(&[(1, b"\""), (2, b"c")]), None);
        assert!(ir.dump().contains("kind 1: Push(1)"), "{}", ir.dump());
    }

    #[test]
    fn bytes_have_no_characters() {
        // High bytes are bytes: a body of anything but a quote.
        let quote = Re::sym(b'"');
        let string = quote.clone().concat(Re::not_set([b'"']).star()).concat(quote);
        let lexer = Lexer::<u8>::new(0xC1, Re::sym(0xC1), vec![string, Re::set(b'0'..=b'9').plus()]).unwrap();
        let ir = LexIr::of_raw(&lexer).unwrap();
        ir.verify().unwrap();
        let input = b"\"a\xff\xfe\"\xc112\xc1\"\"";
        let mut out = Vec::new();
        assert_eq!(ir.lex(input, false, |kind, from, to| out.push((kind, from, to))), Ok(0));
        let reference: Vec<_> = lexer.lex_spans(input.iter().copied()).unwrap().iter().map(|t| (t.kind, t.start, t.start + t.len)).collect();
        assert_eq!(out, reference);
        assert_eq!(ir.spans_bytes(input).unwrap().iter().map(|t| (t.kind, t.start, t.start + t.len)).collect::<Vec<_>>(), reference);
    }

    #[test]
    fn utf8_search_every_and_gap_reject_invalid_bytes() {
        // `Re::any().plus()` in a UTF-8 lexer lowers to `Search::Every` via `utf8_closed`.
        let lexer = Lexer::<char>::new(' ', Re::sym(' '), vec![Re::not_set([' ']).plus()]).unwrap();
        let ir = LexIr::of_text(&lexer).unwrap();
        ir.verify().unwrap();
        assert_eq!(ir.spans("aé").unwrap().len(), 1);
        assert!(ir.spans_bytes(b"a\xff").is_err());
        assert!(ir.spans_bytes(b"a\xc3").is_err());

        // Construct a UTF-8 automaton directly whose `Way::Needles` has `n=0, below=0, high=true` (`Search::Every`)
        // using valid UTF-8 continuation transitions (so `utf8_closed` holds while raw `0xFF`/`0xC3` do not stay in state 4).
        // Layout: 0 = dead, 1..=3 = plain (1 = start, 2/3 = UTF-8 continuation), 4 = way state (`plain = 3, first_final = 5`).
        let mut trans = vec![0u16; 5 * 256];
        // State 1 (start): 'a' -> 4 (accepts kind 0)
        trans[256 + b'a' as usize] = 4;
        // State 4 (accepts kind 0, Search::Every via utf8_closed): ASCII -> 4, 2-byte lead 0xC2..=0xDF -> 2, 3-byte -> 3 -> 2
        for b in 0u8..0x80 {
            trans[4 * 256 + b as usize] = 4;
        }
        for b in 0xC2u8..=0xDF {
            trans[4 * 256 + b as usize] = 2;
        }
        for b in 0xE0u8..=0xEF {
            trans[4 * 256 + b as usize] = 3;
        }
        for b in 0x80u8..=0xBF {
            trans[2 * 256 + b as usize] = 4;
            trans[3 * 256 + b as usize] = 2;
        }
        let raw_ir = baked::ir(
            Alphabet::Utf8,
            vec![baked::mode(
                None,
                ByteSet::empty(),
                None,
                0,
                1,
                Tables::Merged(baked::automaton(
                    trans.leak(),
                    vec![0u16, 0, 0, 0, 1].leak(),
                    1,
                    3,
                    5,
                    vec![Way::Needles { needles: [0; 3], n: 0, below: 0, high: true }].leak(),
                )),
            )]
            .leak(),
            vec![Transition::Stay].leak(),
        );
        // State 4 uses `Search::Every` via `utf8_closed`; verify `skip_way` respects `whole = false`.
        let Tables::Merged(a) = raw_ir.mode(0).tables() else { unreachable!() };
        assert_eq!(a.token(b"a\xc3\xa9", 0, false).1, Some((0, 3)));
        assert_eq!(a.token(b"a\xff", 0, false).1, Some((0, 1)));
        assert_eq!(a.token(b"a\xc3", 0, false).1, Some((0, 1)));
        assert!(raw_ir.spans_bytes(b"a\xff").is_err());
        assert!(raw_ir.spans_bytes(b"a\xc3").is_err());

        // A UTF-8 gap automaton (comment `#...` to newline) must also reject invalid bytes when `whole == false`.
        let ws = Re::union_all([
            Re::sym(' '),
            Re::sym('#').concat(Re::not_set(['\n']).star()).concat(Re::sym('\n')),
        ]);
        let lexer = Lexer::<char>::new(' ', ws, vec![Re::set('a'..='z').plus()]).unwrap();
        let ir = LexIr::of_text(&lexer).unwrap();
        ir.verify().unwrap();
        assert_eq!(ir.spans("#ok\nab").unwrap().len(), 1);
        assert!(ir.spans_bytes(b"#\xff\nab").is_err());
        assert!(ir.spans_bytes(b"#\xc3").is_err());
    }

    #[test]
    fn next_moded_span_rejects_invalid_utf8_bytes() {
        let mut trans = vec![0u16; 5 * 256];
        trans[256 + b'a' as usize] = 4;
        for b in 0u8..0x80 {
            trans[4 * 256 + b as usize] = 4;
        }
        for b in 0xC2u8..=0xDF {
            trans[4 * 256 + b as usize] = 2;
        }
        for b in 0xE0u8..=0xEF {
            trans[4 * 256 + b as usize] = 3;
        }
        for b in 0x80u8..=0xBF {
            trans[2 * 256 + b as usize] = 4;
            trans[3 * 256 + b as usize] = 2;
        }
        let raw_ir = baked::ir(
            Alphabet::Utf8,
            vec![baked::mode(
                None,
                ByteSet::empty(),
                None,
                0,
                1,
                Tables::Merged(baked::automaton(
                    trans.leak(),
                    vec![0u16, 0, 0, 0, 1].leak(),
                    1,
                    3,
                    5,
                    vec![Way::Needles { needles: [0; 3], n: 0, below: 0, high: true }].leak(),
                )),
            )]
            .leak(),
            vec![Transition::Stay].leak(),
        );
        let mut pos = 0;
        let mut stack = ModeStack::new();
        let mut failed = Failed::default();
        assert_eq!(raw_ir.next_moded_span(b"a\xff", &mut pos, &mut stack, &mut failed), Ok(Some(Spanned { kind: 0, start: 0, len: 1 })));
        assert!(raw_ir.next_moded_span(b"a\xff", &mut pos, &mut stack, &mut failed).is_err());
        pos = 0;
        failed = Failed::default();
        assert_eq!(raw_ir.next_moded_span(b"a\xc3", &mut pos, &mut stack, &mut failed), Ok(Some(Spanned { kind: 0, start: 0, len: 1 })));
        assert!(raw_ir.next_moded_span(b"a\xc3", &mut pos, &mut stack, &mut failed).is_err());
        // Mid-codepoint offset on valid UTF-8 must also fail rather than skip via Search::Every.
        pos = 2;
        failed = Failed::default();
        assert!(raw_ir.next_moded_span("a\u{00e9}".as_bytes(), &mut pos, &mut stack, &mut failed).is_err());
    }
}
