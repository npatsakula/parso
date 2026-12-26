//! The token-pull protocol (the source trait): one token at a time in
//! registers, or the recorded failure — the sticky-error protocol
//! (simdjson's validate-at-read, our spelling). Format-agnostic by
//! construction: every method is grammar-blind mechanics (the token,
//! the spans, the input, the index, the frame hooks); the ONE error
//! touchpoint is [`TokSource::take_sticky`], so the error type rides
//! as a parameter — parso-json binds it as
//! `type JsonSource<'i> = TokSource<'i, Error>`, parso-xml with its
//! own, and the generic pull sources (the compiled scan core, the
//! simd mask tier) serve every format through thin format-side
//! wrappers.
//!
//! The protocol's law: `next_tok` never crosses a `Result` — end of
//! input and scanner failure both return [`TK_END`], the failure is
//! recorded, and the walk surfaces it exactly once (idempotently)
//! with the same `LexError` data the batch paths report.

use crate::lex::{LexError, Spanned};
use crate::scanner::Scanner;
use std::marker::PhantomData;

/// The register token: kind + span, 12 bytes, `Copy` — the hot pull
/// protocol. `kind == TK_END` means no token (end of input, or the
/// source recorded the lexer's own error —
/// [`TokSource::take_sticky`] hands it up). Small enough to return in
/// registers: no sret memory round-trip, no per-pull `Result`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Tok {
    pub kind: u8,
    pub start: u32,
    pub len: u32,
}

/// No token: end of input or a stuck byte (the construction gate caps
/// kinds at 254, so 255 is a total sentinel — the same argument as
/// the scanner's `FIRST_KIND`).
pub const TK_END: u8 = 255;

impl Tok {
    #[inline]
    pub fn is_end(self) -> bool {
        self.kind == TK_END
    }
}

/// One token in registers, or the recorded failure — the source side
/// of the pull tier. `'i` is the INPUT lifetime: borrowing reads
/// (`&'i str`, `Cow<'i, str>`) are sound exactly as long as the
/// source's input — the residency contract, encoded in the types. A
/// streaming driver's window gives a shorter `'i`, and a borrowing
/// struct simply will not compile held across refills.
///
/// `E` is the format's error type, touched by exactly one method
/// ([`take_sticky`](Self::take_sticky)) — the parameter keeps the
/// protocol one trait while each format's wrappers map the engine's
/// `LexError` into their own error at the boundary.
pub trait TokSource<'i, E> {
    /// Pulls one token. Infallible on the hot path: end-of-input and
    /// lexer failure both return [`TK_END`]; the failure is recorded
    /// and fetched via [`Self::take_sticky`].
    fn next_tok(&mut self) -> Tok;
    /// The recorded lexer failure, when the last [`Self::next_tok`]
    /// returned `TK_END` because the scanner got stuck. Idempotent.
    fn take_sticky(&mut self) -> Option<E> {
        None
    }
    /// Clears a recorded failure (the untagged tier's rewind: a
    /// failed variant try must not poison the retry). No-ops on the
    /// batch sources (they never stick).
    fn clear_sticky(&mut self) {}
    /// The maintained path stack's depth (a rewind checkpoint).
    fn frame_mark(&self) -> usize {
        0
    }
    /// Truncates the maintained path stack to a checkpoint (and the
    /// depth with it). No-ops on the batch sources.
    fn frame_truncate(&mut self, _len: usize) {}
    fn offset(&self) -> usize;
    fn text(&self, span: Spanned) -> &str;
    /// The raw protocol the lowering targets: when a source holds its
    /// tokens as arrays it serves them here — PARALLEL and
    /// equal-length, one `(start, end)` pair and one kind per token.
    /// A consumer may index them directly (the batch fast path; json's
    /// index-mode derives and xml's event cursor both do). Empty —
    /// the pull tier's answer — means pull-only: `next_tok` is the
    /// whole truth.
    fn pairs(&self) -> &[(u32, u32)];
    fn kinds(&self) -> &[u8];
    fn input(&self) -> &'i str;
    fn index(&self) -> usize;
    fn set_index(&mut self, i: usize);
    /// The raw arrays as ONE view (the batch fast path's combined
    /// read — one accessor, one discriminant check per token instead
    /// of a `pairs()`+`kinds()` pair). Same contract as the two
    /// accessors above: parallel, equal-length, `None` = pull-only.
    /// Once `Some`, always `Some` with the same arrays — a consumer
    /// may cache its index against them.
    fn raw(&self) -> Option<(&[(u32, u32)], &[u8])> {
        let k = self.kinds();
        (!k.is_empty()).then(|| (self.pairs(), k))
    }
    /// The path at `at`, reconstructed by walking the spans up to it
    /// — the cold side of the lazy-path rule.
    fn path_here(&self, at: usize) -> Vec<(String, Option<usize>)> {
        let _ = at;
        Vec::new()
    }
    // --- frame hooks (the maintained-path sources; the batch sources
    // reconstruct instead and take the no-ops). The keys are
    // `&'static str` by construction — the lowering's every call site
    // is a field-name literal — so the maintained path is
    // allocation-free. ---
    fn push_frame(&mut self, _key: &'static str) {}
    fn pop_frame(&mut self) {}
    fn set_frame_key(&mut self, _key: &'static str) {}
    /// The runtime-key twin (a DOM's keys are not literals; the batch
    /// sources ignore it — they reconstruct paths from spans).
    fn set_frame_key_dyn(&mut self, _key: &str) {}
    fn bump_frame(&mut self) {}
}

/// The compiled pull core over any baked scanner: ws skip, then one
/// `Scanner::scan_one` per pull — maximal munch WITH grammar
/// validation in the single walk, the engine's own `LexError` riding
/// the sticky protocol. Nothing here knows a grammar; `Sc` supplies
/// the tables (the `lexer!` emission implements the trait). The
/// format's wrapper binds the error and owns its path state.
pub struct ScanSource<'a, Sc: Scanner> {
    input: &'a str,
    pos: usize,
    /// The recorded scanner failure: set when a pull hits a stuck
    /// byte, surfaced once by the wrapper — the same `LexError` data
    /// the batch paths report, kept idempotent.
    sticky: Option<LexError>,
    _sc: PhantomData<fn() -> Sc>,
}

impl<'a, Sc: Scanner> ScanSource<'a, Sc> {
    pub fn new(input: &'a str) -> Self {
        ScanSource {
            input,
            pos: 0,
            sticky: None,
            _sc: PhantomData,
        }
    }

    /// Scans the next token from the cursor — the register protocol:
    /// one 12-byte [`Tok`], no `Result` on the hot path; a stuck byte
    /// returns [`TK_END`] and records the error for
    /// [`Self::take_sticky`].
    #[inline]
    pub fn next_tok(&mut self) -> Tok {
        let b = self.input.as_bytes();
        let mut p = self.pos;
        // The same hoisted-countdown shape the emission rides: near
        // the end the plain loop; past eight whitespace bytes, the
        // kernel (a per-gap call for the 2–6 byte indents measurably
        // loses — the countdown rides the old bounds-check train and
        // the kernel engages only where vector width pays). An empty
        // `ws_bytes` (non-ASCII whitespace) never passes the first
        // check.
        if p < b.len() && Sc::is_ws(b[p]) {
            if b.len() - p >= 9 {
                p += 1;
                let mut n = 7usize;
                while n > 0 && Sc::is_ws(b[p]) {
                    p += 1;
                    n -= 1;
                }
                if n == 0 {
                    p = crate::scan::first_not_in_set(
                        b,
                        p,
                        Sc::ws_bytes(),
                    );
                }
            } else {
                while p < b.len() && Sc::is_ws(b[p]) {
                    p += 1;
                }
            }
        }
        self.pos = p;
        if p >= b.len() {
            return Tok { kind: TK_END, start: 0, len: 0 };
        }
        match Sc::scan_one(b, p) {
            Ok((kind, len)) => {
                self.pos = p + len;
                Tok {
                    kind,
                    start: p as u32,
                    len: len as u32,
                }
            }
            Err(e) => {
                self.sticky = Some(e);
                Tok { kind: TK_END, start: 0, len: 0 }
            }
        }
    }

    /// The recorded scanner failure, when the last pull stuck
    /// (idempotent — a clone).
    pub fn take_sticky(&mut self) -> Option<LexError> {
        self.sticky.clone()
    }

    /// The recorded scanner failure, in place.
    pub fn sticky(&self) -> Option<&LexError> {
        self.sticky.as_ref()
    }

    /// Takes the recorded failure outright (the skip paths consume
    /// it).
    pub fn drain_sticky(&mut self) -> Option<LexError> {
        self.sticky.take()
    }

    pub fn clear_sticky(&mut self) {
        self.sticky = None;
    }

    /// The next pull's byte offset (errors).
    pub fn offset(&self) -> usize {
        self.pos
    }

    pub fn index(&self) -> usize {
        self.pos
    }

    pub fn set_index(&mut self, i: usize) {
        self.pos = i;
    }

    pub fn input(&self) -> &'a str {
        self.input
    }

    pub fn text(&self, span: Spanned) -> &str {
        &self.input[span.start..span.start + span.len]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The minimal batch-style source: the trait's defaults must
    /// leave exactly the seven required methods.
    struct Ones<'i> {
        input: &'i str,
        i: usize,
    }

    impl<'i> TokSource<'i, ()> for Ones<'i> {
        fn next_tok(&mut self) -> Tok {
            if self.i < self.input.len() {
                self.i += 1;
                Tok { kind: 1, start: (self.i - 1) as u32, len: 1 }
            } else {
                Tok { kind: TK_END, start: 0, len: 0 }
            }
        }
        fn offset(&self) -> usize {
            self.i
        }
        fn text(&self, span: Spanned) -> &str {
            &self.input[span.start..span.start + span.len]
        }
        fn pairs(&self) -> &[(u32, u32)] {
            &[]
        }
        fn kinds(&self) -> &[u8] {
            &[]
        }
        fn input(&self) -> &'i str {
            self.input
        }
        fn index(&self) -> usize {
            self.i
        }
        fn set_index(&mut self, i: usize) {
            self.i = i;
        }
    }

    /// The optional surface is no-ops out of the box (a source that
    /// neither sticks nor maintains paths implements only the
    /// required seven).
    #[test]
    fn the_defaults_are_the_noop_surface() {
        let mut s = Ones { input: "ab", i: 0 };
        assert_eq!(s.take_sticky(), None);
        s.clear_sticky();
        assert_eq!(s.frame_mark(), 0);
        s.frame_truncate(3);
        s.push_frame("k");
        s.pop_frame();
        s.set_frame_key("k");
        s.set_frame_key_dyn("k");
        s.bump_frame();
        assert_eq!(s.path_here(0), Vec::new());
    }

    /// The construction gate caps kinds at 254, so 255 is total —
    /// nothing a grammar can grow will ever collide with it.
    #[test]
    fn the_end_sentinel_is_total() {
        assert_eq!(TK_END, 255);
        assert!(Tok { kind: TK_END, start: 0, len: 0 }.is_end());
        assert!(!Tok { kind: 254, start: 0, len: 0 }.is_end());
    }

    /// The pull is plain data — kind and span, no more.
    #[test]
    fn pulls_are_plain_data() {
        let mut s = Ones { input: "ab", i: 0 };
        let t = s.next_tok();
        assert_eq!((t.kind, t.start, t.len), (1, 0, 1));
        assert_eq!(
            s.text(Spanned { kind: 0, start: 0, len: 1 }),
            "a"
        );
    }
}

/// Token kinds one at a time with one of lookahead: what a recognizer
/// emitted from a parse plan reads. Nothing but kinds, so skipping over a
/// batch touches no spans.
pub trait Kinds {
    /// The next kind without consuming it; [`TK_END`] at the end of
    /// input or at a byte the scanner stuck on.
    fn peek_kind(&mut self) -> u8;
    /// Consumes the kind just peeked.
    fn advance(&mut self);
}

/// [`Kinds`] with the tokens behind them: what a reader that keeps what it
/// reads walks, where a recognizer needs kinds alone.
pub trait Toks: Kinds {
    /// Consumes the next token and hands it over: the one whose kind
    /// [`Kinds::peek_kind`] gave if it was asked, and a token of kind
    /// [`TK_END`] where there is none.
    fn take(&mut self) -> Tok;
}

/// A batch's kinds from a position: the cheapest [`Kinds`].
pub struct KindSlice<'a> {
    pub kinds: &'a [u8],
    pub at: usize,
}

impl Kinds for KindSlice<'_> {
    #[inline(always)]
    fn peek_kind(&mut self) -> u8 {
        match self.kinds.get(self.at) {
            Some(&k) => k,
            None => TK_END,
        }
    }

    #[inline(always)]
    fn advance(&mut self) {
        self.at += 1;
    }
}
