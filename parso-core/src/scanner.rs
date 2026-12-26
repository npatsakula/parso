//! The unified scanner interface: a trait stating the *semantics* of
//! token pulling — which kind starts at a byte, whitespace
//! membership, scan one token — with every implementation owning its
//! static layout (256-wide rows, byte-class compressed, u16
//! alphabet: the width is not part of the contract). `lexer!` emits
//! the impl for a grammar's kind enum at expansion from the same
//! analysis the batch emission consumes; the fused walk, the simd
//! bridge, and the future compiled pull form are all just
//! `S: Scanner` consumers.
//!
//! Two rules this module encodes: scanning data is **static**, never
//! runtime-constructed (the OnceLock interpreter is the anti-pattern
//! the fused rung caught — receipts in BENCHMARKS.md); and the
//! alphabet's representation is the implementation's business.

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

    /// Pulls one token starting at `from`: first-kind dispatch, then
    /// the token's DFA to its longest accepting prefix — maximal
    /// munch with grammar validation in the single walk. Returns the
    /// kind and the token's length; `None` when no token starts
    /// there or the walk never accepts (the caller reports, with its
    /// own message).
    fn scan_one(b: &[u8], from: usize) -> Option<(u8, usize)>;
}

/// The default table walk shared by baked implementations: a flat
/// `[state][byte]` u32 table with state 0 as the dead sink. The
/// macro emits statics in exactly this layout and its `scan_one`
/// delegates here.
#[inline]
pub fn scan_flat(
    transitions: &[u32],
    accepting: &[bool],
    start: u32,
    b: &[u8],
    from: usize,
) -> Option<usize> {
    let mut state = start;
    let mut best = usize::from(accepting[state as usize]);
    let mut i = from;
    while i < b.len() {
        let next = transitions[state as usize * 256 + b[i] as usize];
        if next == 0 {
            break;
        }
        state = next;
        i += 1;
        if accepting[state as usize] {
            best = i - from;
        }
    }
    (best > 0).then_some(best)
}
