//! The SIMD run-scan kernel (feature `simd`, off by default).
//!
//! The calibration oracle (docs/middle-end.md) put the remaining scan
//! headroom in the negated-class run — XML's `Word`, ten ASCII exits,
//! walked today one byte per table load. This module is the
//! compare-OR kernel: a native-width chunk is equality-tested against
//! every exit byte at once (one `pcmpeqb` per exit, masks folded to
//! one bitmask), the first set bit is the run's end. `dispatch!`
//! multiversions it; `Level::new()` is consulted per call, which is
//! the shape emitted code calls it in (once per token).
//!
//! Everything here is safe — that is the point of the dependency
//! choice (`fearless_simd`, v1.x, stable, `#![forbid(unsafe_code)]`
//! holds on our side of it).

use fearless_simd::{dispatch, Level, Simd, SimdBase, SimdMask};
use std::sync::OnceLock;

/// The detected level, resolved once — `Level::new()` is a cpuid
/// consultation, and the emitted code calls here once per token.
static LEVEL: OnceLock<Level> = OnceLock::new();

/// Whether the SIMD tier is compiled in (the emission reads the
/// feature at macro time through `CARGO_FEATURE_SIMD`; this const is
/// for runtime branches such as future engine use).
pub const SIMD: bool = cfg!(feature = "simd");

/// The most exit bytes one kernel call handles — the compare-OR shape
/// costs one vector compare per exit, so the cap is a cost bound, not
/// a correctness cliff (the scalar walk takes the residue).
pub const MAX_EXITS: usize = 16;

/// Index of the first byte at or after `from` that ends the run:
/// one of `exits`, or any byte ≥ 0x80 when `!high_continues`.
/// Returns `bytes.len()` when the run reaches the end of input.
/// Exits beyond [`MAX_EXITS`] are ignored — callers bake the set.
pub fn class_run_end(
    bytes: &[u8],
    from: usize,
    exits: &[u8],
    high_continues: bool,
) -> usize {
    debug_assert!(exits.len() <= MAX_EXITS);
    let level = *LEVEL.get_or_init(Level::new);
    dispatch!(level, simd => run_end(simd, bytes, from, exits, high_continues))
}

/// The kernel, generic over the SIMD token (`#[inline(always)]` —
/// the attribute crate is deliberately not a dependency; the manual
/// inlining guide's shape).
#[inline(always)]
fn run_end<S: Simd>(
    simd: S,
    bytes: &[u8],
    from: usize,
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
    // Tail: scalar, at most `width - 1` bytes.
    while i < bytes.len() {
        let b = bytes[i];
        if exits.contains(&b) || (!high_continues && b >= 0x80) {
            return i;
        }
        i += 1;
    }
    bytes.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXITS: &[u8] = b"<>&/='\"\t\n\r ";

    #[test]
    fn finds_every_exit_shape() {
        // Exits at chunk boundaries, mid-chunk, and in the tail.
        for pos in [0usize, 1, 15, 16, 17, 31, 32, 33, 47, 63, 64] {
            let mut v = vec![b'x'; pos];
            v.push(b'<');
            v.extend(std::iter::repeat(b'y').take(70));
            assert_eq!(
                class_run_end(&v, 0, EXITS, true),
                pos,
                "exit at {pos}"
            );
        }
    }

    #[test]
    fn high_bytes_follow_the_flag() {
        let v: Vec<u8> = vec![b'a', 0xC3, 0xA9, b'b']; // é mid-run
        assert_eq!(class_run_end(&v, 0, EXITS, true), 4);
        assert_eq!(class_run_end(&v, 0, EXITS, false), 1);
    }

    #[test]
    fn empty_and_full_runs() {
        assert_eq!(class_run_end(&[], 0, EXITS, true), 0);
        let v = vec![b'z'; 100];
        assert_eq!(class_run_end(&v, 0, EXITS, true), 100);
        assert_eq!(class_run_end(&v, 37, EXITS, true), 100);
    }
}
