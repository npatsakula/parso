//! The scan primitives — the byte-loop shapes every emitted scanner
//! walks (skip a whitespace run, scan a class run, skip to a needle),
//! as one stratum with two tiers.
//!
//! * the **fearless tier** (feature `simd`, off by default): one
//!   `dispatch!`-multiversioned kernel per primitive, one vector
//!   compare per needle byte, masks folded to one bitmask, the first
//!   relevant bit extracted (`trailing_zeros`/`trailing_ones`).
//!   Everything here is safe — that is the point of the dependency
//!   choice (`fearless_simd`, v1.x, stable, `#![forbid(unsafe_code)]`
//!   holds on our side of it);
//! * the **sub-width layers**: exactly the loops the emission inlined
//!   before this module existed (the class-table walk, the SWAR-8
//!   body skip, the scalar member walk) close every kernel's tail —
//!   zero regression risk by construction, and `#[inline]` entries so
//!   they inline back into the scanners the way the old loops did
//!   (the recorded extraction anti-result: a shared out-of-line
//!   `skip_ws` cost +23.4% on xml lex).
//!
//! The survey's regime boundary is baked into the tiering: nobody
//! vector-scans a tiny set over 0–1 byte gaps (simdjson's whitespace
//! is a classify set its stage 2 never sees; memchr goes scalar below
//! one vector width; regex-automata accelerates only ≤3-exit states).
//! The dense case is answered at the CALL SITES — inline heads that
//! cost exactly the old loop for the common gap and make zero calls —
//! so the kernels only ever see runs long enough to pay: a
//! `first_not_in_set` whose floor is branchless SWAR beats the old
//! table loop precisely where it is called, and is never invoked
//! where it would not be.
//!
//! Interiors are layered — width-vector chunks, then the 8-byte SWAR
//! (or the class-table walk, where the exit set is too wide for SWAR
//! to pay), then a ≤7-byte scalar tail. A plain vector-then-scalar
//! kernel would be SLOWER than the old inline SWAR-8 for bodies of
//! 8..width bytes (every json string, every xml attribute) — the
//! width cliff — and `class_run_end`'s old 16-deep `exits.contains`
//! scalar tail had the same disease (the R7 note).

use fearless_simd::{dispatch, Level, Simd, SimdBase, SimdMask};
use std::sync::OnceLock;

/// The most exit bytes one `class_run_end` call handles — the
/// compare-OR shape costs one vector compare per exit, so the cap is
/// a cost bound, not a correctness cliff (callers keep the table walk
/// for the residue).
pub const MAX_EXITS: usize = 16;

/// The detected level, resolved once — `Level::new()` is a cpuid
/// consultation, and the emitted code calls here once per run.
static LEVEL: OnceLock<Level> = OnceLock::new();

// ---------------------------------------------------------------------
// The SWAR helpers (the 8-byte middle layer; dependency-free).

const ONES: u64 = 0x0101_0101_0101_0101;
const HIGH: u64 = 0x8080_8080_8080_8080;

/// Whether `v` holds any zero byte (the classic zero-detect).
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
// class_run_end

/// Index of the first byte at/after `from` that ends the run: one of
/// `exits`, or any byte ≥ 0x80 when `!high_continues`. Returns
/// `bytes.len()` when the run reaches the end of input. `class` is
/// the run's baked 256-entry continuation table (high bytes already
/// folded in, exactly the table the group arms bake) — the floor and
/// the vector tier's tail walk it one load per byte; `exits` (≤
/// [`MAX_EXITS`], ASCII) drives the vector compares.
#[inline]
pub fn class_run_end(
    bytes: &[u8],
    from: usize,
    class: &[bool; 256],
    exits: &[u8],
    high_continues: bool,
) -> usize {
    debug_assert!(exits.len() <= MAX_EXITS);
    let level = *LEVEL.get_or_init(Level::new);
    dispatch!(level, simd =>
        class_run_end_vec(simd, bytes, from, class, exits, high_continues)
    )
}

/// The class-table walk — the floor, and the vector tier's tail (≤
/// width-1 bytes at one load per byte; SWAR over a wide exit set
/// would cost more than it saves).
#[inline(always)]
fn class_walk(bytes: &[u8], from: usize, class: &[bool; 256]) -> usize {
    let mut i = from;
    while i < bytes.len() && class[bytes[i] as usize] {
        i += 1;
    }
    i
}

/// The vector tier: width chunks of compare-OR over the exits, then
/// the class walk for the tail. (One `pcmpeqb`-class compare per exit
/// per chunk — the shape the R7 microbench put at 15.2 GiB/s against
/// the table walk's 4.0 on the ideal single-run input.)
#[inline(always)]
fn class_run_end_vec<S: Simd>(
    simd: S,
    bytes: &[u8],
    from: usize,
    class: &[bool; 256],
    exits: &[u8],
    high_continues: bool,
) -> usize {
    let width = S::u8s::LEN;
    let mut i = from;
    while i + width <= bytes.len() {
        let chunk = S::u8s::from_slice(simd, &bytes[i..i + width]);
        let mut hit = 0u64;
        for &e in exits {
            hit |= chunk.simd_eq(S::u8s::splat(simd, e)).to_bitmask();
        }
        if !high_continues {
            hit |= chunk
                .simd_ge(S::u8s::splat(simd, 0x80))
                .to_bitmask();
        }
        if hit != 0 {
            return i + hit.trailing_zeros() as usize;
        }
        i += width;
    }
    class_walk(bytes, i, class)
}

// ---------------------------------------------------------------------
// range_run_end

/// Index of the first byte at/after `from` outside `lo..=hi`, or
/// `bytes.len()`: up to `HEAD` bytes singly, then a word at a time. How
/// many is the caller's choice: see `planner::RunWalk`.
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
) -> usize {
    debug_assert!(lo <= hi && hi < 0x80);
    let below = ONES * lo as u64;
    let above = ONES * (0x7F - hi) as u64;
    let mut i = from;
    let mut head = HEAD;
    while head > 0 && i < bytes.len() && (lo..=hi).contains(&bytes[i]) {
        i += 1;
        head -= 1;
    }
    if head > 0 {
        return i;
    }
    while i + 8 <= bytes.len() {
        let w = u64::from_le_bytes(bytes[i..i + 8].try_into().unwrap());
        let flags = (w | w.wrapping_sub(below) | w.wrapping_add(above)) & HIGH;
        if flags != 0 {
            return i + (flags.trailing_zeros() / 8) as usize;
        }
        i += 8;
    }
    while i < bytes.len() && (lo..=hi).contains(&bytes[i]) {
        i += 1;
    }
    i
}

// ---------------------------------------------------------------------
// span_run_end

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
pub fn span_run_end<const HEAD: usize>(bytes: &[u8], from: usize, class: &[bool; 256], lo: u8, hi: u8, holes: &[u8]) -> usize {
    debug_assert!(lo <= hi && hi < 0x80);
    let below = ONES * lo as u64;
    let above = ONES * (0x7F - hi) as u64;
    let mut i = from;
    for _ in 0..HEAD {
        if !(i < bytes.len() && class[bytes[i] as usize]) {
            return i;
        }
        i += 1;
    }
    while i + 8 <= bytes.len() {
        let w = u64::from_le_bytes(bytes[i..i + 8].try_into().unwrap());
        let mut flags = (w | w.wrapping_sub(below) | w.wrapping_add(above)) & HIGH;
        for &hole in holes {
            let x = w ^ (hole as u64).wrapping_mul(ONES);
            flags |= x.wrapping_sub(ONES) & !x & HIGH;
        }
        if flags == 0 {
            i += 8;
            continue;
        }
        i += (flags.trailing_zeros() / 8) as usize;
        if !class[bytes[i] as usize] {
            return i;
        }
        i += 1;
    }
    while i < bytes.len() && class[bytes[i] as usize] {
        i += 1;
    }
    i
}

// ---------------------------------------------------------------------
// find_any_of

/// Index of the first byte at/after `from` that is one of `needles`,
/// or `bytes.len()`. The delimited-body skip (quote and escape bytes,
/// close-sequence first bytes); the SWAR floor is byte-identical in
/// behavior to the inline body skip the emission carried (a hit chunk
/// breaks the fast path, ≤7 scalar bytes resolve it).
///
/// `HEAD` SWAR words run inline, before the level load and the dispatch.
/// How many is the caller's choice: see `planner::BodySkip`.
#[inline]
pub fn find_any_of<const HEAD: usize>(
    bytes: &[u8],
    from: usize,
    needles: &[u8],
) -> usize {
    debug_assert!(!needles.is_empty());
    let mut i = from;
    for _ in 0..HEAD {
        let Some(word) = bytes.get(i..i + 8) else {
            return find_any_of_swar(bytes, i, needles);
        };
        let v = u64::from_le_bytes(word.try_into().unwrap());
        let mut marks = 0;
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
    let level = *LEVEL.get_or_init(Level::new);
    dispatch!(level, simd =>
        find_any_of_vec(simd, bytes, i, needles)
    )
}

/// The SWAR-8 tier: chunks while no needle appears, then the scalar
/// resolve (≤7 bytes) — today's body-skip shape, moved inside.
#[inline(always)]
fn find_any_of_swar(bytes: &[u8], from: usize, needles: &[u8]) -> usize {
    let mut i = from;
    'chunks: while i + 8 <= bytes.len() {
        let v = u64::from_le_bytes(bytes[i..i + 8].try_into().unwrap());
        for &n in needles {
            if has_zero(v ^ (n as u64).wrapping_mul(ONES)) {
                break 'chunks;
            }
        }
        i += 8;
    }
    while i < bytes.len() && !needles.contains(&bytes[i]) {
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
) -> usize {
    let width = S::u8s::LEN;
    let mut i = from;
    while i + width <= bytes.len() {
        let chunk = S::u8s::from_slice(simd, &bytes[i..i + width]);
        let mut hit = 0u64;
        for &n in needles {
            hit |= chunk.simd_eq(S::u8s::splat(simd, n)).to_bitmask();
        }
        if hit != 0 {
            return i + hit.trailing_zeros() as usize;
        }
        i += width;
    }
    find_any_of_swar(bytes, i, needles)
}

// ---------------------------------------------------------------------
// first_not_in_set

/// Index of the first byte at/after `from` that is NOT one of
/// `members`, or `bytes.len()`. The whitespace skip: `members` is the
/// ws set (tiny — both facades' ws is four bytes). The call sites'
/// inline heads already consumed the 0–2 byte gaps at the old loop's
/// cost before calling, so this only sees runs long enough for the
/// branchless SWAR floor to beat a mispredicting byte loop.
#[inline]
pub fn first_not_in_set(bytes: &[u8], from: usize, members: &[u8]) -> usize {
    debug_assert!(!members.is_empty());
    let level = *LEVEL.get_or_init(Level::new);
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

// ---------------------------------------------------------------------
// Tests: edge ladders per kernel, plus proptest differentials against
// obvious scalar references (pinning the fearless tier and the floors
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

    const EXITS: &[u8] = b"<>&/='\"\t\n\r ";

    fn class_of(exits: &[u8], high_continues: bool) -> [bool; 256] {
        let mut t = [false; 256];
        for b in 0..256usize {
            t[b] = (b < 128 && !exits.contains(&(b as u8)))
                || (high_continues && b >= 128);
        }
        t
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

    #[test]
    fn class_run_finds_every_edge() {
        let class = class_of(EXITS, true);
        for pos in [0usize, 1, 7, 8, 9, 15, 16, 17, 31, 32, 33, 47, 63, 64]
        {
            let mut v = vec![b'x'; pos];
            v.push(b'<');
            v.extend(std::iter::repeat(b'y').take(70));
            assert_eq!(
                class_run_end(&v, 0, &class, EXITS, true),
                pos,
                "exit at {pos}"
            );
        }
    }

    #[test]
    fn class_run_high_follows_the_flag() {
        // é mid-run: 0xC3 0xA9 continue only under high_continues.
        let v: Vec<u8> = vec![b'a', 0xC3, 0xA9, b'b'];
        let hi = class_of(EXITS, true);
        let lo = class_of(EXITS, false);
        assert_eq!(class_run_end(&v, 0, &hi, EXITS, true), 4);
        assert_eq!(class_run_end(&v, 0, &lo, EXITS, false), 1);
    }

    #[test]
    fn class_run_empty_and_full() {
        let class = class_of(EXITS, true);
        assert_eq!(class_run_end(&[], 0, &class, EXITS, true), 0);
        let v = vec![b'z'; 100];
        assert_eq!(class_run_end(&v, 0, &class, EXITS, true), 100);
        assert_eq!(class_run_end(&v, 37, &class, EXITS, true), 100);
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

    fn ref_class_run(
        bytes: &[u8],
        from: usize,
        class: &[bool; 256],
    ) -> usize {
        let mut i = from;
        while i < bytes.len() && class[bytes[i] as usize] {
            i += 1;
        }
        i
    }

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
        fn class_run_matches_reference(
            bytes in proptest::collection::vec(0u8..=255, 0..200),
            from in 0usize..40,
            exit_count in 1usize..=8,
        ) {
            // A random small ASCII exit set (the kernel's contract:
            // exits are ASCII — high bytes answer to `high_continues`
            // alone, exactly how the emission bakes them).
            let exits: Vec<u8> = (0..exit_count)
                .map(|k| ((k * 37 + 5) % 128) as u8)
                .collect();
            let high = k_hash(&bytes) % 2 == 0;
            let mut class = [false; 256];
            for b in 0..256usize {
                class[b] = (b < 128 && !exits.contains(&(b as u8)))
                    || (high && b >= 128);
            }
            let from = from % (bytes.len() + 1);
            prop_assert_eq!(
                class_run_end(&bytes, from, &class, &exits, high),
                ref_class_run(&bytes, from, &class),
            );
        }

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

    fn k_hash(bytes: &[u8]) -> u64 {
        bytes.iter().fold(0u64, |a, &b| a.wrapping_mul(31) + b as u64)
    }
}
