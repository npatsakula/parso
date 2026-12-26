//! The lazy mask source (feature `simd`): `classify_sets` once at
//! construction, then tokens pulled from the masks on demand — the
//! simdjson stage-1/stage-2 split with the sticky-error contract
//! making stage 2 honest. Nothing in this file knows a grammar: the
//! structural set, the licensed quote pairs (and the license's WHY —
//! [`simd_bridge::MaskPair`]), the first-kind table and the O(1)
//! boundary license all come from [`BridgeFacts`] (`lexer!` emits
//! `__parso_facts` for exactly this), and every token the masks
//! cannot prove is delegated to the **compiled** one-token core
//! (`Scanner::scan_one`) — canonical semantics and canonical errors
//! by construction, never a second grammar.
//!
//! Per token kind:
//!
//! * **pure-structural bytes** (`{`, `,`, … where the facts prove the
//!   byte's only token is the 1-char literal) — the mark IS the
//!   token: O(1), no walk at all;
//! * **licensed strings** — the span runs open-quote to the closing
//!   quote by mask parity (escaped quotes skipped by the escape
//!   marks, odd runs honored); the body is **not walked** —
//!   validation is read-time (the simdjson contract, the format's
//!   decision to honor; parso-json's contract test pins its shape);
//! * **everything else** (numbers, keywords, any ambiguous start,
//!   every unlicensed delimited token) — the compiled `scan_one`,
//!   exactly the scan source's path.
//!
//! History: the first draft hand-wrote the grammar (caught by the
//! maintainer — "hand-written mechanism is fine, hand-written grammar
//! is not"); the second draft was data-driven but EAGER — classify,
//! then DFA-verify every token up front, the double walk that
//! measured 2.6 ms against the scanner's 538 µs and was refused. This
//! is the third: lazy, with the register protocol.

use crate::lex::{LexError, Spanned};
use crate::scanner::Scanner;
use crate::simd::{classify_sets, ClassifyChunk};
use crate::simd_bridge::{BridgeFacts, MaskPair};
use crate::source::{Tok, TK_END};
use std::marker::PhantomData;

/// One licensed pair's own classify pass: the quote and escape masks
/// its parity walk reads. Pairs are few (the license is strict — one
/// per grammar today), so each classifies alone and looks itself up
/// by its quote byte at pull time.
struct PairMasks {
    pair: MaskPair,
    /// Stage 1: one chunk per classify width, the tail last. All
    /// non-tail chunks are exactly `width` wide, so byte → chunk/bit
    /// is a div/rem.
    chunks: Vec<ClassifyChunk>,
    width: usize,
}

impl PairMasks {
    fn new(input: &[u8], facts: &BridgeFacts, pair: MaskPair) -> Self {
        let chunks =
            classify_sets(input, &facts.structural, pair.quote, pair.escape);
        let width = chunks.first().map_or(1, |c| c.len.max(1));
        PairMasks { pair, chunks, width }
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
}

/// The lazy mask source over any baked scanner: classify once, pull
/// from the masks. The [`TokSource`](crate::source::TokSource)
/// adapters (format-side) bind the error and own the path state.
pub struct MaskSource<'a, Sc: Scanner> {
    input: &'a str,
    facts: &'static BridgeFacts,
    pairs: Vec<PairMasks>,
    pos: usize,
    sticky: Option<LexError>,
    _sc: PhantomData<fn() -> Sc>,
}

impl<'a, Sc: Scanner> MaskSource<'a, Sc> {
    /// Zero licensed pairs is legal — the tier-2 fast path is simply
    /// vacuous and every token rides the pure-structural license or
    /// the compiled core (a facts-less grammar should use
    /// [`ScanSource`](crate::source::ScanSource) instead).
    pub fn new(input: &'a str, facts: &'static BridgeFacts) -> Self {
        let pairs = facts
            .mask_pairs()
            .iter()
            .map(|&p| PairMasks::new(input.as_bytes(), facts, p))
            .collect();
        MaskSource {
            input,
            facts,
            pairs,
            pos: 0,
            sticky: None,
            _sc: PhantomData,
        }
    }

    /// The token count (walking the stream — the stage benches' unit).
    pub fn count(&mut self) -> usize {
        let mut n = 0;
        while !self.next_tok().is_end() {
            n += 1;
        }
        n
    }

    pub fn take_sticky(&mut self) -> Option<LexError> {
        self.sticky.clone()
    }

    pub fn clear_sticky(&mut self) {
        self.sticky = None;
    }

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

    /// The next token — the three tiers, in license order.
    #[inline]
    pub fn next_tok(&mut self) -> Tok {
        let b = self.input.as_bytes();
        // ws skip — the baked table, inline per site.
        while self.pos < b.len() && Sc::is_ws(b[self.pos]) {
            self.pos += 1;
        }
        let p = self.pos;
        if p >= b.len() {
            return Tok { kind: TK_END, start: 0, len: 0 };
        }
        let c = b[p];
        // 1. Pure-structural: the mark names the token outright.
        if let Some(kind) = self.facts.pure_structural(c) {
            self.pos = p + 1;
            return Tok { kind, start: p as u32, len: 1 };
        }
        // 2. A licensed quote: the span by mask parity (the body is
        //    validated at read — the contract). Parity failure falls
        //    to the compiled core for the canonical unterminated
        //    error.
        if let Some(m) = self.pairs.iter().find(|m| m.pair.quote == c) {
            if let Some(close) = m.find_close(p) {
                self.pos = close + 1;
                return Tok {
                    kind: m.pair.kind,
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
            Err(e) => {
                self.sticky = Some(e);
                Tok { kind: TK_END, start: 0, len: 0 }
            }
        }
    }
}
