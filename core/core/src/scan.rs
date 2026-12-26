//! The scan primitives — the byte-loop shapes every emitted scanner
//! walks (skip a whitespace run, scan a range or a span, skip to a
//! needle), in two layers.
//!
//! * the **vector layer**: one
//!   `dispatch!`-multiversioned kernel per primitive, one vector
//!   compare per needle byte, masks folded to one bitmask, the first
//!   relevant bit extracted (`trailing_zeros`/`trailing_ones`).
//!   Everything here is safe — that is the point of the dependency
//!   choice (`fearless_simd`, v1.x, stable, `#![forbid(unsafe_code)]`
//!   holds on our side of it). The level is `Level::new()` at each
//!   call, which is a constant off x86 and cached by the crate on it;
//! * the **sub-width layer**: plain byte loops (the class-table walk,
//!   the SWAR-8 body skip, the scalar member walk) close every
//!   kernel's tail, and their `#[inline]` entries inline into the
//!   scanners that call them (a shared out-of-line `skip_ws` measured
//!   slower).
//!
//! The layers follow where vector scanning pays, as other scanners find: nobody
//! vector-scans a tiny set over 0–1 byte gaps (simdjson's whitespace
//! is a classify set its stage 2 never sees; memchr goes scalar below
//! one vector width; regex-automata accelerates only ≤3-exit states).
//! The dense case is answered at the call sites, by inline heads that
//! take the common short gap in a byte loop and make no call, so the
//! kernels see only runs long enough to pay: `first_not_in_set`, whose
//! floor is branchless SWAR, beats a table loop where it is called,
//! and is not called where it would not.
//!
//! Interiors are layered — width-vector chunks, then the 8-byte SWAR
//! (or the class-table walk, where the exit set is too wide for SWAR
//! to pay), then a ≤7-byte scalar tail. A plain vector-then-scalar
//! kernel would be slower than an inline SWAR-8 for bodies of
//! 8..width bytes (every JSON string, every XML attribute).

use fearless_simd::{dispatch, Level, Simd, SimdBase, SimdMask};
use vstd::prelude::*;

// ---------------------------------------------------------------------
// The SWAR helpers (the 8-byte middle layer; dependency-free).

verus! {

pub(crate) const ONES: u64 = 0x0101_0101_0101_0101;
pub(crate) const HIGH: u64 = 0x8080_8080_8080_8080;

pub open spec fn byte_in_range(byte: u8, lo: u8, hi: u8) -> bool {
    lo <= byte && byte <= hi
}

pub open spec fn span_class_ok(class: &[bool; 256], lo: u8, hi: u8, holes: &[u8]) -> bool {
    forall|byte: u8|
        byte_in_range(byte, lo, hi) && !holes@.contains(byte) ==> #[trigger] class@[byte as int]
}

pub(crate) open spec fn range_word_flags(w: u64, lo: u8, hi: u8) -> u64 {
    let below: u64 = mul(ONES, lo as u64);
    let above: u64 = mul(ONES, (0x7F - hi) as u64);
    (w | w.wrapping_sub(below) | w.wrapping_add(above)) & HIGH
}

pub(crate) open spec fn range_word_first(flags: u64) -> int {
    (vstd::std_specs::bits::u64_trailing_zeros(flags) / 8) as int
}

/// The exhaustive counterpart is `scan::proofs::range_flags_find_the_first_exit_for_every_word`.
#[verifier::external_body]
proof fn range_word_correct(w: u64, word: [u8; 8], lo: u8, hi: u8)
    requires
        w == vstd::bytes::spec_u64_from_le_bytes(word@),
        lo <= hi,
        hi < 0x80,
    ensures
        range_word_flags(w, lo, hi) == 0 ==> forall|lane: int|
            0 <= lane < 8 ==> byte_in_range(#[trigger] word@[lane], lo, hi),
        range_word_flags(w, lo, hi) != 0 ==> {
            let first = range_word_first(range_word_flags(w, lo, hi));
            &&& 0 <= first < 8
            &&& !byte_in_range(word@[first], lo, hi)
            &&& forall|lane: int| 0 <= lane < first ==> byte_in_range(#[trigger] word@[lane], lo, hi)
        },
{
}

pub(crate) open spec fn zero_word_flags(v: u64) -> u64 {
    v.wrapping_sub(ONES) & !v & HIGH
}

pub(crate) open spec fn hole_word_flags(w: u64, holes: Seq<u8>) -> u64
    decreases holes.len(),
{
    if holes.len() == 0 {
        0
    } else {
        let x = w ^ mul(holes[0] as u64, ONES);
        zero_word_flags(x) | hole_word_flags(w, holes.drop_first())
    }
}

pub(crate) open spec fn span_word_flags(w: u64, lo: u8, hi: u8, holes: Seq<u8>) -> u64 {
    range_word_flags(w, lo, hi) | hole_word_flags(w, holes)
}

#[inline(always)]
#[verifier::external_body]
fn span_flags(w: u64, lo: u8, hi: u8, holes: &[u8]) -> (result: u64)
    requires
        lo <= hi,
        hi < 0x80,
        holes.len() <= 8,
    ensures
        result == span_word_flags(w, lo, hi, holes@)
    no_unwind
{
    let below = ONES * lo as u64;
    let above = ONES * (0x7F - hi) as u64;
    let mut flags = (w | w.wrapping_sub(below) | w.wrapping_add(above)) & HIGH;
    for &hole in holes {
        let x = w ^ (hole as u64).wrapping_mul(ONES);
        flags |= x.wrapping_sub(ONES) & !x & HIGH;
    }
    flags
}

/// The exhaustive counterparts are the `span_flags_*` Kani harnesses.
#[verifier::external_body]
proof fn span_word_correct(w: u64, word: [u8; 8], holes: &[u8], lo: u8, hi: u8)
    requires
        w == vstd::bytes::spec_u64_from_le_bytes(word@),
        holes.len() <= 8,
        lo <= hi,
        hi < 0x80,
    ensures
        span_word_flags(w, lo, hi, holes@) == 0 ==> forall|lane: int|
            0 <= lane < 8 ==> {
                &&& byte_in_range(#[trigger] word@[lane], lo, hi)
                &&& !holes@.contains(word@[lane])
            },
        span_word_flags(w, lo, hi, holes@) != 0 ==> {
            let first = range_word_first(span_word_flags(w, lo, hi, holes@));
            &&& 0 <= first < 8
            &&& (!byte_in_range(word@[first], lo, hi) || holes@.contains(word@[first]))
            &&& forall|lane: int| 0 <= lane < first ==> {
                &&& byte_in_range(#[trigger] word@[lane], lo, hi)
                &&& !holes@.contains(word@[lane])
            }
        },
{
}

#[inline(always)]
#[verifier::external_body]
fn word_at(bytes: &[u8], i: usize) -> (word: [u8; 8])
    requires
        i + 8 <= bytes.len(),
    ensures
        word@ == bytes@.subrange(i as int, (i + 8) as int)
    no_unwind
{
    bytes[i..i + 8].try_into().unwrap()
}

#[inline(always)]
#[verifier::external_body]
fn span_head<const HEAD: usize>(
    bytes: &[u8],
    from: usize,
    class: &[bool; 256],
) -> (result: (usize, bool))
    requires
        from <= bytes.len(),
    ensures
        from <= result.0 <= bytes.len(),
        forall|j: int| from <= j < result.0 ==> class@[#[trigger] bytes@[j] as int],
        result.1 && result.0 < bytes.len() ==> !class@[bytes@[result.0 as int] as int]
    no_unwind
{
    let mut i = from;
    for _ in 0..HEAD {
        if !(i < bytes.len() && class[bytes[i] as usize]) {
            return (i, true);
        }
        i += 1;
    }
    (i, false)
}

#[inline(always)]
#[verifier::external_body]
fn in_range(byte: u8, lo: u8, hi: u8) -> (result: bool)
    ensures
        result == byte_in_range(byte, lo, hi)
    no_unwind
{
    (lo..=hi).contains(&byte)
}

#[inline(always)]
#[verifier::external_body]
fn trailing_zeros(v: u64) -> (result: u32)
    ensures
        result == vstd::std_specs::bits::u64_trailing_zeros(v)
    no_unwind
{
    v.trailing_zeros()
}

} // verus!

/// Whether `v` holds any zero byte (the classic zero-detect).
#[cfg(kani)]
#[inline(always)]
fn has_zero(v: u64) -> bool {
    v.wrapping_sub(ONES) & !v & HIGH != 0
}

/// The high bits set at every member byte of `v`, LANE-EXACT. This is
/// NOT the borrow-based zero-detect (`(v - ONES) & !v & HIGH`) — that
/// one is sound only as a word-level boolean: a borrow chain marks
/// spurious lanes above a true zero (why the emission's
/// `__PARSO_HAS_ZERO` uses it only to decide a needle is in the chunk,
/// never where). The exact form masks low bits before the add so
/// carries cannot cross lanes: per byte, `(x & 0x7F) + 0x7F` sets the
/// high bit iff any low bit was set, and the complement leaves 0x80
/// exactly at zero bytes.
#[inline(always)]
fn member_marks(v: u64, members: &[u8]) -> u64 {
    const LOW: u64 = 0x7F7F_7F7F_7F7F_7F7F;
    let mut marks = 0;
    for &m in members {
        let x = v ^ (m as u64).wrapping_mul(ONES);
        marks |= !(((x & LOW).wrapping_add(LOW)) | x | LOW);
    }
    marks
}

// ---------------------------------------------------------------------
// range_run_end

verus! {

/// Index of the first byte at/after `from` outside `lo..=hi`, or
/// `bytes.len()`: up to `HEAD` bytes singly, then a word at a time. How
/// many is the caller's choice.
///
/// A byte is flagged if it is high, below `lo` (the subtraction wraps to
/// a high byte) or above `hi` (the addition reaches one). Only a flagged
/// byte can carry or borrow into the next, so the lowest flag is exact
/// even where later ones aren't. `hi` must be ASCII.
#[inline(always)]
pub fn range_run_end<const HEAD: usize>(
    bytes: &[u8],
    from: usize,
    lo: u8,
    hi: u8,
) -> (result: usize)
    requires
        from <= bytes.len(),
        bytes.len() <= usize::MAX - 8,
        lo <= hi,
        hi < 0x80,
    ensures
        from <= result <= bytes.len(),
        forall|j: int| from <= j < result ==> byte_in_range(#[trigger] bytes@[j], lo, hi),
        result < bytes.len() ==> !byte_in_range(bytes@[result as int], lo, hi)
    no_unwind
{
    debug_assert!(lo <= hi && hi < 0x80);
    let below = ONES * lo as u64;
    let above = ONES * (0x7F - hi) as u64;
    let mut i = from;
    let mut head = HEAD;
    while head > 0 && i < bytes.len() && in_range(bytes[i], lo, hi)
        invariant
            from <= i <= bytes.len(),
            head <= HEAD,
            i == from + (HEAD - head),
            forall|j: int| from <= j < i ==> byte_in_range(#[trigger] bytes@[j], lo, hi),
        decreases head,
    {
        i += 1;
        head -= 1;
    }
    if head > 0 {
        return i;
    }
    while i + 8 <= bytes.len()
        invariant
            from <= i <= bytes.len(),
            i <= usize::MAX - 8,
            bytes.len() <= usize::MAX - 8,
            lo <= hi,
            hi < 0x80,
            below == mul(ONES, lo as u64),
            above == mul(ONES, (0x7F - hi) as u64),
            forall|j: int| from <= j < i ==> byte_in_range(#[trigger] bytes@[j], lo, hi),
        decreases bytes.len() - i,
    {
        let word = word_at(bytes, i);
        let w = u64::from_le_bytes(word);
        let flags = (w | w.wrapping_sub(below) | w.wrapping_add(above)) & HIGH;
        proof {
            range_word_correct(w, word, lo, hi);
            assert(flags == range_word_flags(w, lo, hi));
            assert(w == vstd::bytes::spec_u64_from_le_bytes(word@));
            assert(word@ =~= bytes@.subrange(i as int, (i + 8) as int));
            assert(forall|lane: int| 0 <= lane < 8 ==> word@[lane] == bytes@[i + lane]);
        }
        if flags != 0 {
            let first = (trailing_zeros(flags) / 8) as usize;
            proof {
                assert(first as int == range_word_first(flags));
                assert forall|j: int| from <= j < i + first
                    implies byte_in_range(#[trigger] bytes@[j], lo, hi) by {
                    if j >= i {
                        let lane = j - i;
                        assert(0 <= lane < first);
                        assert(byte_in_range(word@[lane], lo, hi));
                        assert(word@[lane] == bytes@[j]);
                    }
                }
            }
            return i + first;
        }
        proof {
            assert forall|j: int| from <= j < i + 8
                implies byte_in_range(#[trigger] bytes@[j], lo, hi) by {
                if j >= i {
                    let lane = j - i;
                    assert(0 <= lane < 8);
                    assert(byte_in_range(word@[lane], lo, hi));
                    assert(word@[lane] == bytes@[j]);
                }
            }
        }
        i += 8;
    }
    while i < bytes.len() && in_range(bytes[i], lo, hi)
        invariant
            from <= i <= bytes.len(),
            forall|j: int| from <= j < i ==> byte_in_range(#[trigger] bytes@[j], lo, hi),
        decreases bytes.len() - i,
    {
        i += 1;
    }
    i
}

} // verus!

// ---------------------------------------------------------------------
// span_run_end

verus! {

/// Index of the first byte at/after `from` that `class` has not, or
/// `bytes.len()`: the body of a string that may hold nearly any
/// printable byte. Up to `HEAD` bytes singly, then words while every
/// byte is in `lo..=hi` and none is one of `holes`; the byte a word is
/// stopped at is asked of the table, and the words go on past one the
/// class has, a tab among printable bytes.
///
/// The marks are [`range_run_end`]'s and [`find_any_of`]'s together,
/// each exact at its lowest, so the lowest of both is. `hi` must be
/// ASCII, and `class` must have every byte of `lo..=hi` that is no hole.
#[inline]
pub fn span_run_end<const HEAD: usize>(
    bytes: &[u8],
    from: usize,
    class: &[bool; 256],
    lo: u8,
    hi: u8,
    holes: &[u8],
) -> (result: usize)
    requires
        from <= bytes.len(),
        bytes.len() <= usize::MAX - 8,
        lo <= hi,
        hi < 0x80,
        holes.len() <= 8,
        span_class_ok(class, lo, hi, holes),
    ensures
        from <= result <= bytes.len(),
        forall|j: int| from <= j < result ==> class@[#[trigger] bytes@[j] as int],
        result < bytes.len() ==> !class@[bytes@[result as int] as int]
    no_unwind
{
    debug_assert!(lo <= hi && hi < 0x80);
    let (mut i, stopped) = span_head::<HEAD>(bytes, from, class);
    if stopped {
        return i;
    }
    while i + 8 <= bytes.len()
        invariant
            from <= i <= bytes.len(),
            i <= usize::MAX - 8,
            bytes.len() <= usize::MAX - 8,
            lo <= hi,
            hi < 0x80,
            holes.len() <= 8,
            span_class_ok(class, lo, hi, holes),
            forall|j: int| from <= j < i ==> class@[#[trigger] bytes@[j] as int],
        decreases bytes.len() - i,
    {
        let word = word_at(bytes, i);
        let w = u64::from_le_bytes(word);
        let flags = span_flags(w, lo, hi, holes);
        proof {
            span_word_correct(w, word, holes, lo, hi);
            assert(flags == span_word_flags(w, lo, hi, holes@));
            assert(w == vstd::bytes::spec_u64_from_le_bytes(word@));
            assert(word@ =~= bytes@.subrange(i as int, (i + 8) as int));
            assert(forall|lane: int| 0 <= lane < 8 ==> word@[lane] == bytes@[i + lane]);
        }
        if flags == 0 {
            proof {
                assert forall|j: int| from <= j < i + 8
                    implies class@[#[trigger] bytes@[j] as int] by {
                    if j >= i {
                        let lane = j - i;
                        assert(0 <= lane < 8);
                        assert(byte_in_range(word@[lane], lo, hi));
                        assert(!holes@.contains(word@[lane]));
                        assert(class@[word@[lane] as int]);
                        assert(word@[lane] == bytes@[j]);
                    }
                }
            }
            i += 8;
            continue;
        }
        let first = (trailing_zeros(flags) / 8) as usize;
        proof {
            assert(first as int == range_word_first(flags));
            assert forall|j: int| from <= j < i + first
                implies class@[#[trigger] bytes@[j] as int] by {
                if j >= i {
                    let lane = j - i;
                    assert(0 <= lane < first);
                    assert(byte_in_range(word@[lane], lo, hi));
                    assert(!holes@.contains(word@[lane]));
                    assert(class@[word@[lane] as int]);
                    assert(word@[lane] == bytes@[j]);
                }
            }
        }
        i += first;
        if !class[bytes[i] as usize] {
            return i;
        }
        i += 1;
    }
    while i < bytes.len() && class[bytes[i] as usize]
        invariant
            from <= i <= bytes.len(),
            forall|j: int| from <= j < i ==> class@[#[trigger] bytes@[j] as int],
        decreases bytes.len() - i,
    {
        i += 1;
    }
    i
}

} // verus!

// ---------------------------------------------------------------------
// find_any_of

/// Index of the first byte at/after `from` that is one of `needles`,
/// or `bytes.len()`. The delimited-body skip (quote and escape bytes,
/// close-sequence first bytes); the SWAR floor is byte-identical in
/// behavior to the inline body skip the emission carried (a hit chunk
/// breaks the fast path, ≤7 scalar bytes resolve it).
///
/// `HEAD` SWAR words run inline, before the level load and the dispatch.
/// How many is the caller's choice.
#[inline]
pub fn find_any_of<const HEAD: usize>(
    bytes: &[u8],
    from: usize,
    needles: &[u8],
) -> usize {
    debug_assert!(!needles.is_empty());
    find_any_of_below::<HEAD>(bytes, from, needles, 0)
}

/// [`find_any_of`], or the first byte below `below` (at most 0x80): a
/// body that refuses the control characters, a JSON string's.
#[inline]
pub fn find_any_of_below<const HEAD: usize>(
    bytes: &[u8],
    from: usize,
    needles: &[u8],
    below: u8,
) -> usize {
    let mut i = from;
    for _ in 0..HEAD {
        let Some(word) = bytes.get(i..i + 8) else {
            return find_any_of_swar(bytes, i, needles, below);
        };
        let v = u64::from_le_bytes(word.try_into().unwrap());
        // As exact as a needle's: a borrow marks only above a byte below.
        let mut marks = v.wrapping_sub((below as u64).wrapping_mul(ONES)) & !v & HIGH;
        for &n in needles {
            let x = v ^ (n as u64).wrapping_mul(ONES);
            marks |= x.wrapping_sub(ONES) & !x & HIGH;
        }
        if marks != 0 {
            // Borrows only mark lanes above a true zero, so the lowest
            // mark is exact even though the word as a whole isn't.
            return i + (marks.trailing_zeros() as usize) / 8;
        }
        i += 8;
    }
    let level = Level::new();
    dispatch!(level, simd =>
        find_any_of_vec(simd, bytes, i, needles, below)
    )
}

/// The SWAR-8 tier: chunks while no needle appears, then the scalar
/// resolve (≤7 bytes) — today's body-skip shape, moved inside.
#[inline(always)]
fn find_any_of_swar(bytes: &[u8], from: usize, needles: &[u8], below: u8) -> usize {
    let mut i = from;
    while i + 8 <= bytes.len() {
        let v = u64::from_le_bytes(bytes[i..i + 8].try_into().unwrap());
        let mut marks = v.wrapping_sub((below as u64).wrapping_mul(ONES)) & !v & HIGH;
        for &n in needles {
            let x = v ^ (n as u64).wrapping_mul(ONES);
            marks |= x.wrapping_sub(ONES) & !x & HIGH;
        }
        if marks != 0 {
            return i + (marks.trailing_zeros() as usize) / 8;
        }
        i += 8;
    }
    while i < bytes.len() && bytes[i] >= below && !needles.contains(&bytes[i]) {
        i += 1;
    }
    i
}

/// The vector tier: width chunks, then the SWAR tier below one width.
#[inline(always)]
fn find_any_of_vec<S: Simd>(
    simd: S,
    bytes: &[u8],
    from: usize,
    needles: &[u8],
    below: u8,
) -> usize {
    let width = S::u8s::LEN;
    let mut i = from;
    while i + width <= bytes.len() {
        let chunk = S::u8s::from_slice(simd, &bytes[i..i + width]);
        // The lanes joined before they are made bits, once a chunk.
        let mut hit = chunk.simd_lt(S::u8s::splat(simd, below));
        for &n in needles {
            hit = hit | chunk.simd_eq(S::u8s::splat(simd, n));
        }
        let hit = hit.to_bitmask();
        if hit != 0 {
            return i + hit.trailing_zeros() as usize;
        }
        i += width;
    }
    find_any_of_swar(bytes, i, needles, below)
}

// ---------------------------------------------------------------------
// first_not_in_set

/// Index of the first byte at/after `from` that is NOT one of
/// `members`, or `bytes.len()`. The whitespace skip: `members` is the
/// ws set (tiny: JSON's and XML's are four bytes). The call sites'
/// inline heads take the 0–2 byte gaps in a byte loop before calling,
/// so this sees only runs long enough for the branchless SWAR floor to
/// beat a mispredicting byte loop.
#[inline]
pub(crate) fn first_not_in_set(bytes: &[u8], from: usize, members: &[u8]) -> usize {
    debug_assert!(!members.is_empty());
    let level = Level::new();
    dispatch!(level, simd =>
        first_not_in_set_vec(simd, bytes, from, members)
    )
}

/// The SWAR-8 tier: member high-marks per chunk, the first clear one
/// resolves; a ≤7-byte scalar tail.
#[inline(always)]
fn first_not_in_set_swar(
    bytes: &[u8],
    from: usize,
    members: &[u8],
) -> usize {
    let mut i = from;
    while i + 8 <= bytes.len() {
        let v = u64::from_le_bytes(bytes[i..i + 8].try_into().unwrap());
        let inv = !member_marks(v, members) & HIGH;
        if inv != 0 {
            return i + (inv.trailing_zeros() as usize) / 8;
        }
        i += 8;
    }
    while i < bytes.len() && members.contains(&bytes[i]) {
        i += 1;
    }
    i
}

/// The vector tier: OR of the member eq-masks, the first CLEAR bit
/// (`trailing_ones` — a full-member chunk yields `width` and falls
/// through), then the SWAR tier below one width.
#[inline(always)]
fn first_not_in_set_vec<S: Simd>(
    simd: S,
    bytes: &[u8],
    from: usize,
    members: &[u8],
) -> usize {
    let width = S::u8s::LEN;
    let mut i = from;
    while i + width <= bytes.len() {
        let chunk = S::u8s::from_slice(simd, &bytes[i..i + width]);
        let mut hit = 0u64;
        for &m in members {
            hit |= chunk.simd_eq(S::u8s::splat(simd, m)).to_bitmask();
        }
        let first_clear = hit.trailing_ones() as usize;
        if first_clear < width {
            return i + first_clear;
        }
        i += width;
    }
    first_not_in_set_swar(bytes, i, members)
}

/// Skips a whitespace run starting at `i` where `i < bytes.len() && ws[bytes[i] as usize]`.
/// Uses identical-byte SWAR-8 (`w ^ (b * ONES)`) to tear through indentation runs of spaces/tabs
/// without SIMD dispatch overhead, strictly advancing `i` on every iteration.
#[inline]
pub fn skip_ws_run(bytes: &[u8], mut i: usize, ws: &[bool; 256]) -> usize {
    loop {
        if i + 8 <= bytes.len() {
            let b = bytes[i];
            let rep = (b as u64).wrapping_mul(ONES);
            loop {
                let w = u64::from_le_bytes(bytes[i..i + 8].try_into().unwrap());
                let diff = w ^ rep;
                if diff != 0 {
                    i += (diff.trailing_zeros() as usize) / 8;
                    break;
                }
                i += 8;
                if i + 8 > bytes.len() {
                    break;
                }
            }
        } else {
            i += 1;
        }
        if i >= bytes.len() || !ws[bytes[i] as usize] {
            return i;
        }
    }
}

#[cfg(kani)]
mod proofs;

// ---------------------------------------------------------------------
// Tests: edge ladders per kernel, plus proptest differentials against
// obvious scalar references (pinning the vector layer and the floors
// to the same answers across builds).

#[cfg(test)]
mod tests {
    use super::*;

    /// `span_run_end` is the table's own walk, from every start, of
    /// texts with every kind of byte at every place in a word.
    #[test]
    fn span_run_end_is_the_table_walk() {
        let class: [bool; 256] = std::array::from_fn(|b| b == 9 || ((0x20..=0x7e).contains(&b) && b != 0x22 && b != 0x5c));
        let pieces: [&[u8]; 8] = [b"a", b"\t", b"\"", b"\\", b"\x1f", b"\x7f", "é".as_bytes(), b"~ "];
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        for round in 0..4000 {
            let mut text = Vec::new();
            for _ in 0..(round % 40) {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                // Mostly bytes the class has, so that words are read.
                let pick = (seed % 64) as usize;
                text.extend_from_slice(if pick < 8 { pieces[pick] } else { b"a" });
            }
            for from in 0..=text.len() {
                let want = (from..text.len()).find(|at| !class[text[*at] as usize]).unwrap_or(text.len());
                assert_eq!(span_run_end::<0>(&text, from, &class, 0x20, 0x7e, b"\"\\"), want, "{text:?} from {from}");
                assert_eq!(span_run_end::<4>(&text, from, &class, 0x20, 0x7e, b"\"\\"), want, "{text:?} from {from}");
            }
        }
    }

    /// Every byte value, in every position of a word, against every range
    /// shape that matters, with bytes above the stop that could carry.
    #[test]
    fn range_run_end_is_exact_on_every_byte() {
        for &(lo, hi) in &[
            (b'0', b'9'), (b'a', b'z'), (0, 0x7F), (0, 0), (0x7F, 0x7F),
            (b'x', b'x'), (1, 0x7E),
        ] {
            for stop in 0..=255u8 {
                for at in 0..24 {
                    for &after in &[0u8, b'5', 0x7F, 0x80, 0xFF] {
                        let mut doc = vec![lo; at];
                        doc.push(stop);
                        doc.extend_from_slice(&[after; 9]);
                        let mut want = 0;
                        while want < doc.len()
                            && (lo..=hi).contains(&doc[want])
                        {
                            want += 1;
                        }
                        let ctx = (lo, hi, stop, at, after);
                        assert_eq!(range_run_end::<0>(&doc, 0, lo, hi), want, "{ctx:?}");
                        assert_eq!(range_run_end::<2>(&doc, 0, lo, hi), want, "{ctx:?}");
                        assert_eq!(range_run_end::<4>(&doc, 0, lo, hi), want, "{ctx:?}");
                        assert_eq!(range_run_end::<8>(&doc, 0, lo, hi), want, "{ctx:?}");
                    }
                }
            }
        }
    }

    const WS: &[u8] = b" \t\n\r";

    #[test]
    fn first_not_in_set_edges() {
        for pos in [0usize, 1, 7, 8, 9, 15, 16, 17, 31, 32, 33, 47, 63, 64]
        {
            let mut v = vec![b' '; pos];
            v.push(b'x');
            v.extend(std::iter::repeat(b' ').take(70));
            assert_eq!(
                first_not_in_set(&v, 0, WS),
                pos,
                "non-member at {pos}"
            );
        }
    }

    #[test]
    fn first_not_in_set_all_members() {
        let v = vec![b'\t'; 100];
        assert_eq!(first_not_in_set(&v, 0, WS), 100);
        assert_eq!(first_not_in_set(&v, 62, WS), 100);
        assert_eq!(first_not_in_set(&[], 0, WS), 0);
    }

    #[test]
    fn find_any_of_edges() {
        for pos in [0usize, 1, 7, 8, 9, 15, 16, 17, 31, 32, 33, 47, 63, 64]
        {
            let mut v = vec![b'a'; pos];
            v.push(b'"');
            v.extend(std::iter::repeat(b'b').take(70));
            assert_eq!(find_any_of::<0>(&v, 0, b"\""), pos, "needle at {pos}");
            assert_eq!(find_any_of::<1>(&v, 0, b"\""), pos, "needle at {pos}");
            assert_eq!(find_any_of::<2>(&v, 0, b"\""), pos, "needle at {pos}");
            assert_eq!(find_any_of::<4>(&v, 0, b"\""), pos, "needle at {pos}");
            assert_eq!(
                find_any_of::<2>(&v, 0, &[b'"', b'\\']),
                pos,
                "two needles at {pos}"
            );
        }
    }
}

#[cfg(test)]
mod proptests {
    use super::*;

    fn ref_find_any_of(bytes: &[u8], from: usize, needles: &[u8]) -> usize {
        let mut i = from;
        while i < bytes.len() && !needles.contains(&bytes[i]) {
            i += 1;
        }
        i
    }

    fn ref_first_not_in_set(
        bytes: &[u8],
        from: usize,
        members: &[u8],
    ) -> usize {
        let mut i = from;
        while i < bytes.len() && members.contains(&bytes[i]) {
            i += 1;
        }
        i
    }

    use proptest::prelude::*;

    fn range_walk(bytes: &[u8], from: usize, lo: u8, hi: u8) -> usize {
        let mut i = from;
        while i < bytes.len() && (lo..=hi).contains(&bytes[i]) {
            i += 1;
        }
        i
    }

    proptest! {
        #[test]
        fn range_run_end_matches_the_walk(
            bytes in proptest::collection::vec(any::<u8>(), 0..64),
            members in proptest::collection::vec(0x30u8..=0x39, 0..64),
            from in any::<usize>(),
            a in 0u8..0x80,
            b in 0u8..0x80,
        ) {
            // Mostly-member runs first, so word boundaries get hit.
            let mut doc = members;
            doc.extend_from_slice(&bytes);
            let from = from % (doc.len() + 1);
            for (lo, hi) in [(a.min(b), a.max(b)), (b'0', b'9')] {
                let want = range_walk(&doc, from, lo, hi);
                prop_assert_eq!(range_run_end::<0>(&doc, from, lo, hi), want);
                prop_assert_eq!(range_run_end::<2>(&doc, from, lo, hi), want);
                prop_assert_eq!(range_run_end::<4>(&doc, from, lo, hi), want);
                prop_assert_eq!(range_run_end::<8>(&doc, from, lo, hi), want);
            }
        }
    }

    proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(512))]

        #[test]
        fn find_any_of_matches_reference(
            bytes in proptest::collection::vec(
                proptest::arbitrary::any::<u8>().prop_map(|b| b % 8),
                0..200,
            ),
            from in 0usize..40,
        ) {
            let from = from % (bytes.len() + 1);
            prop_assert_eq!(
                find_any_of::<2>(&bytes, from, &[1, 4]),
                ref_find_any_of(&bytes, from, &[1, 4]),
            );
            prop_assert_eq!(
                find_any_of::<0>(&bytes, from, &[1, 4]),
                ref_find_any_of(&bytes, from, &[1, 4]),
            );
            prop_assert_eq!(
                find_any_of::<4>(&bytes, from, &[1, 4]),
                ref_find_any_of(&bytes, from, &[1, 4]),
            );
        }

        /// Below a byte too, over bytes of every value: a high one is
        /// not below 0x20, and borrows from one below mark only above it.
        #[test]
        fn find_any_of_below_matches_reference(
            bytes in proptest::collection::vec(
                proptest::prop_oneof![0x20u8..0x80, proptest::arbitrary::any::<u8>()],
                0..200,
            ),
            from in 0usize..40,
        ) {
            let from = from % (bytes.len() + 1);
            let want = (from..bytes.len()).find(|i| bytes[*i] < 0x20 || b"\"\\".contains(&bytes[*i])).unwrap_or(bytes.len());
            for got in [
                find_any_of_below::<0>(&bytes, from, b"\"\\", 0x20),
                find_any_of_below::<2>(&bytes, from, b"\"\\", 0x20),
                find_any_of_below::<4>(&bytes, from, b"\"\\", 0x20),
            ] {
                prop_assert_eq!(got, want);
            }
        }

        #[test]
        fn first_not_in_set_matches_reference(
            bytes in proptest::collection::vec(
                proptest::arbitrary::any::<u8>().prop_map(|b| b % 4),
                0..200,
            ),
            from in 0usize..40,
        ) {
            let from = from % (bytes.len() + 1);
            prop_assert_eq!(
                first_not_in_set(&bytes, from, &[0, 1, 2]),
                ref_first_not_in_set(&bytes, from, &[0, 1, 2]),
            );
        }
    }

    #[test]
    fn skip_ws_run_matches_scalar() {
        let mut ws = [false; 256];
        for &b in b" \t\r\n" {
            ws[b as usize] = true;
        }
        let samples: &[&[u8]] = &[
            b" ",
            b"  ",
            b"       ",
            b"        ",
            b"         ",
            b"                x",
            b"        \t\t\t\t\t\t\t\t\r\n\r\n   !rest",
            b"\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t\t",
            b"\r\n \t\r\n \t \n\r\tx",
            b" x",
            b"        a",
        ];
        for s in samples {
            for i in 0..s.len() {
                if ws[s[i] as usize] {
                    let mut want = i;
                    while want < s.len() && ws[s[want] as usize] {
                        want += 1;
                    }
                    assert_eq!(skip_ws_run(s, i, &ws), want, "sample={s:?} i={i}");
                }
            }
        }
    }
}
