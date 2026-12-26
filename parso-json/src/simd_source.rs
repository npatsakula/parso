//! The SIMD structural source (feature `simd`): `classify_sets` in
//! (simdjson's stage-1 shape, uniform engagement), the **data-driven
//! bridge** out — every decision below comes from
//! [`BridgeFacts`], derived from the same token description the
//! checks and the emission consumed. Nothing in this file knows the
//! json grammar:
//!
//! * boundary marks = the facts' single-char literal tokens;
//! * quote/escape = the delimited tokens' open/escape lead bytes;
//! * value tokens between boundaries = dispatch on the facts' exact
//!   first-kind table, **verified by walking the token's own byte
//!   DFA** to its longest accepting prefix — recognition by the
//!   proven automaton, the D5 rule applied to this tier;
//! * string escapes = the Str token's DFA verifies the whole token
//!   span the same way (an invalid escape kills the walk).
//!
//! The first draft of this file hand-wrote the number grammar, the
//! escape grammar, and the keyword table — a second, unprovable
//! grammar shadowing the DSL. The maintainer caught it; the rewrite
//! is this file, and the rule it leaves behind: **hand-written
//! mechanism is fine, hand-written grammar is not.**

use crate::typed::{reconstruct_path, JsonSource};
use crate::{Error, Spanned};
use parso_core::simd::classify_sets;
use parso_core::simd_bridge::{bridge_facts, BridgeFacts};
use std::sync::OnceLock;

/// The bridge facts, built once per process from the DSL description
/// (`lexer!` emits `__parso_simd_facts` for exactly this).
static FACTS: OnceLock<Option<BridgeFacts>> = OnceLock::new();

fn facts() -> Option<&'static BridgeFacts> {
    FACTS
        .get_or_init(|| crate::jsontok::__parso_simd_facts())
        .as_ref()
}

/// The SIMD structural source: masks in, `JsonSource` out — the same
/// interface [`StructuralSource`](crate::typed::StructuralSource)
/// serves, so nothing downstream moves.
pub struct SimdStructuralSource<'a> {
    input: &'a str,
    spans: Vec<(u32, u32)>,
    kinds: Vec<u8>,
    i: usize,
}

impl<'a> SimdStructuralSource<'a> {
    pub fn new(input: &'a str) -> Result<Self, Error> {
        let Some(f) = facts() else {
            // the byte compilation hit its cap — the scanner source
            // is the path; reachable only by direct construction
            return Err(Error::custom(
                "simd source unavailable for this grammar",
            ));
        };
        let bytes = input.as_bytes();
        let (quote, escape) =
            f.quote_pairs().first().copied().unwrap_or((b'"', b'\\'));
        let ws = &f.ws;
        let is_ws = |b: u8| ws.contains(&b);

        // classify (stage 1) — structural set, quote, escape
        let chunks = classify_sets(bytes, &f.structural, quote, escape);

        // Pass 1: boundary marks with roles. Parity carries across
        // chunks via the running in_string (the per-bit toggles —
        // re-deriving it from chunk parity would reset to the
        // chunk-start state and never carry a string across a
        // boundary); escape-carrying chunks re-derive their quotes
        // bytewise (cold; an odd backslash run escapes the next
        // byte).
        #[derive(Clone, Copy)]
        enum Mark {
            Boundary(usize),
            Open(usize, usize),
            Close(usize),
        }
        let mut marks: Vec<Mark> = Vec::with_capacity(bytes.len() / 6);
        let mut in_string = false;
        let mut open_start = 0usize;
        let mut off = 0usize;
        for c in &chunks {
            let (structural, mut qmask) = (c.structural, c.quote);
            if c.escape != 0 {
                qmask = 0;
                let base = off;
                let mut k = 0usize;
                while k < c.len {
                    if bytes[base + k] == escape {
                        let mut run = 1usize;
                        while base + k + run < base + c.len
                            && bytes[base + k + run] == escape
                        {
                            run += 1;
                        }
                        k += run;
                        if run % 2 == 1 {
                            k += 1; // the escaped byte
                        }
                        continue;
                    }
                    if bytes[base + k] == quote {
                        qmask |= 1 << k;
                    }
                    k += 1;
                }
            }
            let mut parity = qmask;
            parity ^= parity << 32;
            parity ^= parity << 16;
            parity ^= parity << 8;
            parity ^= parity << 4;
            parity ^= parity << 2;
            parity ^= parity << 1;
            let inside = if in_string { !parity } else { parity };
            let real = structural & !inside;
            let all = real | qmask;
            let mut m = all;
            while m != 0 {
                let k = m.trailing_zeros() as usize;
                m &= m - 1;
                let pos = off + k;
                if qmask >> k & 1 == 1 {
                    if in_string {
                        // the Open mark carries the paired close (the
                        // first draft dropped it and strings vanished
                        // from the stream)
                        marks.push(Mark::Open(open_start, pos));
                        in_string = false;
                    } else {
                        open_start = pos;
                        in_string = true;
                    }
                } else {
                    marks.push(Mark::Boundary(pos));
                }
            }
            off += c.len;
        }
        if in_string {
            return Err(Error::syntax(bytes.len(), "unterminated string"));
        }

        // Pass 2: tokens. Every token — boundary literal, string
        // span, or value between marks — dispatches on the facts'
        // first-kind table and is verified by walking that token's
        // DFA to its longest accepting prefix: maximal munch by
        // construction, escape sequences validated by the Str
        // automaton itself, full scanner parity with zero grammar in
        // this file.
        let mut spans: Vec<(u32, u32)> = Vec::with_capacity(marks.len() + 16);
        let mut kinds: Vec<u8> = Vec::with_capacity(marks.len() + 16);
        let n = bytes.len();
        let mut prev = 0usize;

        fn emit_dfa(
            f: &BridgeFacts,
            from: usize,
            to: usize,
            spans: &mut Vec<(u32, u32)>,
            kinds: &mut Vec<u8>,
            bytes: &[u8],
        ) -> Result<usize, Error> {
            let Some(kind) = f.first_kind(bytes[from]) else {
                return Err(Error::syntax(
                    from,
                    format!("unexpected byte `{}`", bytes[from] as char),
                ));
            };
            let slice = &bytes[from..to];
            match f.verify(kind as usize, slice) {
                // maximal munch: the DFA's longest accepting prefix —
                // `01` lexes Num("0") Num("1") exactly like the
                // scanner (a walk-level rejection, not a lex one; the
                // differential pinned the parity)
                Some(len) if len > 0 => {
                    spans.push((from as u32, (from + len) as u32));
                    kinds.push(kind);
                    Ok(len)
                }
                _ => Err(Error::syntax(
                    from,
                    format!(
                        "invalid token `{}`",
                        String::from_utf8_lossy(slice)
                    ),
                )),
            }
        }

        for mk in &marks {
            let b = match mk {
                Mark::Boundary(p) | Mark::Open(p, _) | Mark::Close(p) => *p,
            };
            // the value (if any) between the previous token and this
            // mark (a quote byte here is a string's open, not a
            // value — the Open arm emits it)
            let mut v = prev;
            while v < n && is_ws(bytes[v]) {
                v += 1;
            }
            while v < b && bytes[v] != quote {
                if is_ws(bytes[v]) {
                    v += 1; // whitespace between munched tokens
                    continue;
                }
                let len =
                    emit_dfa(f, v, b, &mut spans, &mut kinds, bytes)?;
                v += len;
            }
            match mk {
                Mark::Boundary(p) => {
                    let len =
                        emit_dfa(f, *p, *p + 1, &mut spans, &mut kinds, bytes)?;
                    debug_assert_eq!(len, 1);
                }
                Mark::Open(p, close) => {
                    let len = emit_dfa(
                        f,
                        *p,
                        *close + 1,
                        &mut spans,
                        &mut kinds,
                        bytes,
                    )?;
                    debug_assert_eq!(len, *close + 1 - *p);
                }
                Mark::Close(_) => {}
            }
            // prev advances past the TOKEN: an Open quote's token
            // ends at its close (the first draft advanced from the
            // open position, leaving the string body to be treated
            // as inter-mark content — `{` then `:` with no Str
            // between)
            prev = match mk {
                Mark::Open(_, close) => *close + 1,
                _ => b + 1,
            };
        }
        // a trailing value after the last mark (top-level scalar)
        let mut v = prev;
        while v < n && is_ws(bytes[v]) {
            v += 1;
        }
        while v < n {
            if is_ws(bytes[v]) {
                v += 1;
                continue;
            }
            let len = emit_dfa(f, v, n, &mut spans, &mut kinds, bytes)?;
            v += len;
        }
        Ok(SimdStructuralSource { input, spans, kinds, i: 0 })
    }

    /// The token count (the stage-1 bench's unit).
    pub fn count(&self) -> usize {
        self.spans.len()
    }
}

impl<'a> JsonSource<'a> for SimdStructuralSource<'a> {
    fn next_token(&mut self) -> Result<Option<Spanned>, Error> {
        match self.spans.get(self.i) {
            Some(&(start, end)) => {
                let s = Spanned {
                    kind: self.kinds[self.i] as usize,
                    start: start as usize,
                    len: (end - start) as usize,
                };
                self.i += 1;
                Ok(Some(s))
            }
            None => Ok(None),
        }
    }
    fn offset(&self) -> usize {
        self.spans
            .get(self.i)
            .map_or(self.input.len(), |&(s, _)| s as usize)
    }
    fn text(&self, span: Spanned) -> &str {
        &self.input[span.start..span.start + span.len]
    }
    fn pairs(&self) -> &[(u32, u32)] {
        &self.spans
    }
    fn kinds(&self) -> &[u8] {
        &self.kinds
    }
    fn input(&self) -> &'a str {
        self.input
    }
    fn index(&self) -> usize {
        self.i
    }
    fn set_index(&mut self, i: usize) {
        self.i = i;
    }
    fn path_here(&self, at: usize) -> Vec<(String, Option<usize>)> {
        reconstruct_path(&self.spans, &self.kinds, at, self.input)
    }
}
