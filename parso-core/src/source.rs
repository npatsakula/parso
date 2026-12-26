//! A token in registers and the two things that hand tokens out one at
//! a time: [`ScanSource`], the compiled scanner pulled a token at a
//! call, and the [`Kinds`] and [`Toks`] a recognizer and a step read
//! from. `next_tok` never crosses a `Result`: the end of the input and
//! a scanner's failure both give [`TK_END`], and the failure is kept
//! for whoever asks why. What a reader stands on is in
//! [`crate::read`].

use crate::lex::{LexError, Spanned};
use crate::scanner::Scanner;
use std::marker::PhantomData;

/// The register token: kind + span, 12 bytes, `Copy` — the hot pull
/// protocol. `kind == TK_END` means no token (end of input, or the
/// source recorded the lexer's own error). Small enough to return in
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

    /// The construction gate caps kinds at 254, so 255 is total —
    /// nothing a grammar can grow will ever collide with it.
    #[test]
    fn the_end_sentinel_is_total() {
        assert_eq!(TK_END, 255);
        assert!(Tok { kind: TK_END, start: 0, len: 0 }.is_end());
        assert!(!Tok { kind: 254, start: 0, len: 0 }.is_end());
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
