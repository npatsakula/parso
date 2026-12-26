//! The unified scanner interface: a trait stating the *semantics* of
//! token pulling — which kind starts at a byte, whitespace
//! membership, scan one token — with every implementation owning its
//! static layout (compiled dispatch arms, 256-wide rows, byte-class
//! compressed, u16 alphabet: the representation is not part of the
//! contract). `lexer!` emits the impl for a grammar's kind enum at
//! expansion from the same plan the batch `lex` emission walks; the
//! readers ([`crate::read::TextAhead`]) consume any `S: Scanner`.
//!
//! Three rules this module encodes: an implementation's code and data
//! are **emitted or static** (one that built its tables at run time, in
//! a `OnceLock`, measured slower; a lexer built at run time is run
//! through [`crate::ir`] instead); the alphabet's representation is the
//! implementation's business; and **the error guarantee rides the
//! trait** — `scan_one` returns the engine's own `LexError` (expected set, found byte),
//! the same data the batch scanner reports, so no consumer has to
//! degrade a stuck byte to a generic message.

use crate::lex::LexError;

/// A scanner over raw bytes. All accessors are associated functions
/// over static data — monomorphized and inlined, the layout behind
/// them free per implementation.
pub trait Scanner {
    /// Whitespace membership.
    fn is_ws(b: u8) -> bool;

    /// The whitespace byte set — the kernel form of `is_ws` (the
    /// scan primitives compare vector-wide over exactly these
    /// members). Empty (the default) means the byte set cannot be
    /// named (non-ASCII whitespace): consumers keep the `is_ws` loop.
    fn ws_bytes() -> &'static [u8] {
        &[]
    }

    /// Past the whitespace at `p`. The default is the byte loop of
    /// [`Self::is_ws`], the kernel of [`Self::ws_bytes`] past eight
    /// bytes; whitespace that is no set of bytes (a character of more
    /// than one) is skipped here and not by `is_ws`.
    #[inline(always)]
    fn skip_ws(b: &[u8], mut p: usize) -> usize {
        // A countdown: near the end the plain loop; up to eight
        // whitespace bytes a loop with no bounds check; past them the
        // kernel (a call per gap loses on the 2–6 byte indents, so the
        // kernel is called only where vector width pays). An empty `ws_bytes`
        // never passes the first check.
        if p < b.len() && Self::is_ws(b[p]) {
            if !Self::ws_bytes().is_empty() && b.len() - p >= 9 {
                p += 1;
                let mut n = 7usize;
                while n > 0 && Self::is_ws(b[p]) {
                    p += 1;
                    n -= 1;
                }
                if n == 0 {
                    p = crate::scan::first_not_in_set(b, p, Self::ws_bytes());
                }
            } else {
                while p < b.len() && Self::is_ws(b[p]) {
                    p += 1;
                }
            }
        }
        p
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
    ///
    /// `failed` is what the scans of `b` so far learnt of it, which a
    /// caller asking for its tokens one after another keeps: see
    /// [`Failed`](crate::ir::Failed).
    fn scan_one(b: &[u8], from: usize, failed: &mut crate::ir::Failed) -> Result<(u8, usize), LexError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NonAsciiWs;

    impl Scanner for NonAsciiWs {
        fn is_ws(b: u8) -> bool {
            b == b' ' || b == b'\t'
        }
        fn scan_one(_b: &[u8], _from: usize, _failed: &mut crate::ir::Failed) -> Result<(u8, usize), LexError> {
            unreachable!()
        }
    }

    #[test]
    fn default_skip_ws_handles_empty_ws_bytes_on_long_run() {
        assert!(NonAsciiWs::ws_bytes().is_empty());
        let input = b"            x";
        assert_eq!(NonAsciiWs::skip_ws(input, 0), 12);
    }
}
