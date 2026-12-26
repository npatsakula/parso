//! The unified scanner interface: a trait stating the *semantics* of
//! token pulling — which kind starts at a byte, whitespace
//! membership, scan one token — with every implementation owning its
//! static layout (compiled dispatch arms, 256-wide rows, byte-class
//! compressed, u16 alphabet: the representation is not part of the
//! contract). `lexer!` emits the impl for a grammar's kind enum at
//! expansion from the same plan the batch `lex` emission walks; the
//! fused walk, the simd bridge, and any future consumer are all just
//! `S: Scanner` consumers.
//!
//! Two rules this module encodes: scanning code/data is **emitted or
//! static, never runtime-constructed** (the OnceLock interpreter is
//! the anti-pattern the fused rung caught — receipts in
//! BENCHMARKS.md); and the alphabet's representation is the
//! implementation's business. A third, since the pull form went
//! compiled: **the error guarantee rides the trait** — `scan_one`
//! returns the engine's own `LexError` (expected set, found byte),
//! the same data the batch scanner reports, so no consumer has to
//! degrade a stuck byte to a generic message.

use crate::lex::LexError;

/// A scanner over raw bytes. All accessors are associated functions
/// over static data — monomorphized and inlined, the layout behind
/// them free per implementation.
pub trait Scanner {
    /// The kind that can start at `b`, or `None` when no token can.
    /// (Implementations back this with a table — a `[u8; 256]` with
    /// the 255 sentinel is the natural baked form: the construction
    /// gate caps kinds at 254, so 255 is a total "none".)
    fn first_kind(b: u8) -> Option<u8>;

    /// Whitespace membership.
    fn is_ws(b: u8) -> bool;

    /// The whitespace byte set — the kernel form of `is_ws` (the
    /// scan primitives compare vector-wide over exactly these
    /// members). Empty (the default) means the byte set cannot be
    /// named (non-ASCII whitespace): consumers keep the `is_ws` loop.
    fn ws_bytes() -> &'static [u8] {
        &[]
    }

    /// Scans one token starting at `from`: first-kind dispatch, then
    /// the token's matcher to its longest accepting prefix — maximal
    /// munch with grammar validation in the single walk. Returns the
    /// kind and the token's length; the error is the engine's own
    /// `LexError` — expected set and found byte, exactly what the
    /// batch scanner would report at the same byte.
    ///
    /// The caller owns whitespace and the end of input: `from` names
    /// a byte position already established to be inside the input and
    /// not whitespace (a whitespace byte is reported as stuck —
    /// well-defined, honest; past-the-end yields a position-only
    /// error rather than a panic).
    fn scan_one(b: &[u8], from: usize) -> Result<(u8, usize), LexError>;
}
