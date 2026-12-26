//! The lazy mask source (feature `simd`): `classify_sets` once at
//! construction, then tokens pulled from the masks on demand — the
//! simdjson stage-1/stage-2 split with the sticky-error contract
//! making stage 2 honest. Nothing in this file knows the json
//! grammar: the structural set, the quote/escape pair, the
//! first-kind table and the O(1) boundary license all come from
//! [`BridgeFacts`] (`lexer!` emits `__parso_facts`), and every token
//! the masks cannot prove is delegated to the **compiled** one-token
//! core (`Scanner::scan_one`) — canonical semantics and canonical
//! errors by construction, never a second grammar.
//!
//! Per token kind:
//!
//! * **pure-structural bytes** (`{`, `,`, … where the facts prove the
//!   byte's only token is the 1-char literal) — the mark IS the
//!   token: O(1), no walk at all;
//! * **strings** — the span runs open-quote to the closing quote by
//!   mask parity (escaped quotes skipped by the escape marks, odd
//!   runs honored); the body is **not walked** — validation is
//!   read-time (below);
//! * **everything else** (numbers, keywords, any ambiguous start) —
//!   the compiled `scan_one`, exactly the fused cursor's path.
//!
//! **The contract decision, explicit** (simdjson's, feature-gated):
//! string bodies are validated when *read*, not when scanned. An
//! invalid escape in a field the walk skips never surfaces; in a read
//! field it surfaces through the read's own unescape (its message
//! family, not the scanner's). Everything else keeps full scanner
//! parity — spans, kinds, verdicts and messages — pinned by the
//! differentials below.
//!
//! History: the first draft hand-wrote the grammar (caught by the
//! maintainer — "hand-written mechanism is fine, hand-written grammar
//! is not"); the second draft was data-driven but EAGER — classify,
//! then DFA-verify every token up front, the double walk that
//! measured 2.6 ms against the scanner's 538 µs and was refused. This
//! is the third: lazy, with the register protocol.

use crate::fused::PathFrames;
use crate::typed::{Tok, TokSource, TK_END};
use crate::{Error, Spanned};
use parso_core::scanner::Scanner;
use parso_core::simd::{classify_sets, ClassifyChunk};
use parso_core::simd_bridge::BridgeFacts;
use std::sync::OnceLock;

/// The grammar's baked scanner (the compiled one-token core).
use crate::jsontoken::JsonToken as Sc;

/// The bridge facts, built once per process from the DSL description
/// (`lexer!` emits `__parso_facts` for exactly this).
static FACTS: OnceLock<Option<BridgeFacts>> = OnceLock::new();

fn facts() -> Option<&'static BridgeFacts> {
    FACTS
        .get_or_init(|| crate::jsontoken::__parso_facts())
        .as_ref()
}

/// The lazy mask source: classify once, pull from the masks. The same
/// [`JsonSource`] interface the other sources serve; the maintained
/// path rides [`PathFrames`] (the fused source's hooks).
pub struct MaskSource<'a> {
    input: &'a str,
    /// Stage 1: one chunk per classify width, the tail last. All
    /// non-tail chunks are exactly `width` wide, so byte → chunk/bit
    /// is a div/rem.
    chunks: Vec<ClassifyChunk>,
    width: usize,
    quote: u8,
    /// The string token's kind (the quote's first-kind).
    str_kind: u8,
    pos: usize,
    sticky: Option<Error>,
    path: PathFrames,
}

impl<'a> MaskSource<'a> {
    pub fn new(input: &'a str) -> Result<Self, Error> {
        let Some(f) = facts() else {
            // the byte compilation hit its cap — unreachable for json
            return Err(Error::custom(
                "mask source unavailable for this grammar",
            ));
        };
        let (quote, escape) =
            f.quote_pairs().first().copied().ok_or_else(|| {
                Error::custom(
                    "mask source needs a delimited token (the quote)",
                )
            })?;
        let Some(str_kind) = f.first_kind(quote) else {
            return Err(Error::custom(
                "mask source: the quote starts no token",
            ));
        };
        let chunks =
            classify_sets(input.as_bytes(), &f.structural, quote, escape);
        let width = chunks.first().map_or(1, |c| c.len.max(1));
        Ok(MaskSource {
            input,
            chunks,
            width,
            quote,
            str_kind,
            pos: 0,
            sticky: None,
            path: PathFrames::new(),
        })
    }

    /// The token count (walking the stream — the stage benches' unit).
    pub fn count(&mut self) -> usize {
        let mut n = 0;
        while !self.next_tok().is_end() {
            n += 1;
        }
        n
    }

    /// The next set bit of a mask at or after `from`.
    fn next_quote(&self, from: usize) -> Option<usize> {
        let w = self.width;
        let mut ci = from / w;
        let mut bit = from % w;
        while ci < self.chunks.len() {
            let m = self.chunks[ci].quote >> bit;
            if m != 0 {
                return Some(ci * w + bit + m.trailing_zeros() as usize);
            }
            ci += 1;
            bit = 0;
        }
        None
    }

    #[inline]
    fn escape_at(&self, pos: usize) -> bool {
        let c = &self.chunks[pos / self.width];
        c.escape >> (pos % self.width) & 1 == 1
    }

    /// The closing quote for the string opened at `open`: the next
    /// quote mark not shielded by an odd escape run. Escapes are rare
    /// on real documents; the common path is one mask scan.
    fn find_close(&self, open: usize) -> Option<usize> {
        let mut q = self.next_quote(open + 1)?;
        loop {
            // the escape run immediately before q (its length's
            // parity decides — an odd run escapes the quote)
            let mut run = 0usize;
            while run < q && self.escape_at(q - 1 - run) {
                run += 1;
            }
            if run % 2 == 0 {
                return Some(q);
            }
            q = self.next_quote(q + 1)?;
        }
    }

    fn end() -> Tok {
        Tok { kind: TK_END, start: 0, len: 0 }
    }

    fn fail(&mut self, e: parso_core::lex::LexError) -> Tok {
        self.sticky = Some(Error::from_lex(e));
        Self::end()
    }
}

impl<'a> TokSource<'a, Error> for MaskSource<'a> {
    fn next_tok(&mut self) -> Tok {
        let b = self.input.as_bytes();
        // ws skip — the baked table, inline per site.
        while self.pos < b.len() && Sc::is_ws(b[self.pos]) {
            self.pos += 1;
        }
        let p = self.pos;
        if p >= b.len() {
            return Self::end();
        }
        let c = b[p];
        // 1. Pure-structural: the mark names the token outright.
        if let Some(kind) =
            facts().and_then(|f| f.pure_structural(c))
        {
            self.pos = p + 1;
            return Tok { kind, start: p as u32, len: 1 };
        }
        // 2. The string open: the span by mask parity (the body is
        //    validated at read — the contract). Parity failure falls
        //    to the compiled core for the canonical unterminated
        //    error.
        if c == self.quote {
            if let Some(close) = self.find_close(p) {
                self.pos = close + 1;
                return Tok {
                    kind: self.str_kind,
                    start: p as u32,
                    len: (close + 1 - p) as u32,
                };
            }
        }
        // 3. Values (and any parity failure): the compiled one-token
        //    core — maximal munch, grammar validation, the engine's
        //    own error data.
        match Sc::scan_one(b, p) {
            Ok((kind, len)) => {
                self.pos = p + len;
                Tok {
                    kind,
                    start: p as u32,
                    len: len as u32,
                }
            }
            Err(e) => self.fail(e),
        }
    }

    fn take_sticky(&mut self) -> Option<Error> {
        self.sticky.clone()
    }
    fn clear_sticky(&mut self) {
        self.sticky = None;
    }
    fn frame_mark(&self) -> usize {
        self.path.mark()
    }
    fn frame_truncate(&mut self, len: usize) {
        self.path.truncate(len);
    }
    fn offset(&self) -> usize {
        self.pos
    }
    fn text(&self, span: Spanned) -> &str {
        &self.input[span.start..span.start + span.len]
    }
    // No raw arrays (the pull tier; the driver tier never calls).
    fn pairs(&self) -> &[(u32, u32)] {
        &[]
    }
    fn kinds(&self) -> &[u8] {
        &[]
    }
    fn input(&self) -> &'a str {
        self.input
    }
    fn index(&self) -> usize {
        self.pos
    }
    fn set_index(&mut self, i: usize) {
        self.pos = i;
    }
    fn push_frame(&mut self, key: &'static str) {
        let _ = self.path.push(key, self.pos);
    }
    fn pop_frame(&mut self) {
        self.path.pop();
    }
    fn set_frame_key(&mut self, key: &'static str) {
        self.path.set_key(key);
    }
    fn bump_frame(&mut self) {
        self.path.bump();
    }
    fn path_here(&self, at: usize) -> Vec<(String, Option<usize>)> {
        // The maintained stack IS the path (errors happen at the
        // walk's current frames).
        let _ = at;
        self.path
            .frames()
            .iter()
            .map(|f| (f.key.as_str().to_owned(), f.index))
            .collect()
    }
}
