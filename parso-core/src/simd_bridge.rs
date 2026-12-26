//! The simd bridge (feature `simd`): the *data-driven* contract
//! between the classify kernel and a token stream — the answer to
//! "the grammar is never re-described by hand."
//!
//! [`BridgeFacts`] is derived from the same token description the
//! checks and the emission consumed (`facts::of_regexes` — the
//! per-token byte DFAs, the exact productive first bytes). The
//! bridge's consumers receive:
//!
//! * `structural` — the single-char literal tokens' bytes (boundary
//!   marks);
//! * per-delimited-token `open`/`escape` lead bytes (the quote and
//!   the escape mark, from the `Delimited` shape);
//! * `first_kind(b)` — the facts' exact first-byte→kind table (which
//!   token *can* start at a byte — `None` when none);
//! * `verify(kind, bytes)` — walk the token's OWN byte DFA over a
//!   candidate span: recognition by the automaton the checks proved,
//!   the D5 rule applied to the simd tier. No grammar lives here.

use crate::facts::TokenFacts;
use crate::re::Re;
use crate::shape;

/// The bridge data, all derived — nothing hand-written downstream.
pub struct BridgeFacts {
    /// Boundary-mark bytes: single-char literal tokens (`{`, `,`, …).
    pub structural: Vec<u8>,
    /// (open lead byte, escape mark byte) per delimited token — the
    /// quote and the escape for the classify kernel. `escape` 0 when
    /// the token has none.
    pub delimiters: Vec<(u8, u8)>,
    /// Exact productive first-byte→kind table from the facts.
    first_kind: [Option<u8>; 256],
    /// Per-byte: the kind of the single-char literal that is the ONLY
    /// token starting at that byte (`None` otherwise) — the mask
    /// tier's O(1) boundary license: a structural mark at such a byte
    /// IS the token, no recognizer walk needed.
    pure: [Option<u8>; 256],
    /// Per-token byte DFAs (facts order) — the recognizers.
    facts: TokenFacts,
    /// Whitespace bytes (the bridge's ws skip).
    pub ws: Vec<u8>,
}

/// Builds the bridge data from the raw description (DSL order): the
/// same `facts` analysis the planner uses, plus the delimited-shape
/// extraction the emission uses. `None` when the byte compilation
/// hits its state cap (the caller falls back to the scanner source).
pub fn bridge_facts(ws: &Re<char>, tokens: &[Re<char>]) -> Option<BridgeFacts> {
    let facts = TokenFacts::of_regexes(ws, tokens)?;
    let mut structural = Vec::new();
    let mut structural_kinds: Vec<(u8, u8)> = Vec::new();
    let mut delimiters = Vec::new();
    for (kind, re) in tokens.iter().enumerate() {
        if let Some(lit) = shape::literal(re)
            && lit.len() == 1
        {
            let b = lit[0] as u32 as u8;
            structural.push(b);
            structural_kinds.push((b, kind as u8));
        }
        if let Some(d) = shape::delimited(re) {
            let esc = d
                .escapes
                .as_ref()
                .map_or(0, |(e0, _)| *e0 as u32 as u8);
            delimiters.push((d.open[0] as u32 as u8, esc));
        }
    }
    let mut first_kind = [None; 256];
    for (kind, set) in facts.firsts.iter().enumerate() {
        for b in 0..=255u8 {
            if set.contains(b) && first_kind[b as usize].is_none() {
                first_kind[b as usize] = Some(kind as u8);
            }
        }
    }
    // The O(1) boundary license: byte b is pure when EXACTLY ONE
    // token starts at b and that token is the single-char literal b
    // (whose language is exactly {b} by construction) — a structural
    // mark there names the token outright.
    let mut pure = [None; 256];
    for &(b, kind) in &structural_kinds {
        let owners = facts
            .firsts
            .iter()
            .enumerate()
            .filter(|(_, s)| s.contains(b))
            .count();
        if owners == 1 && first_kind[b as usize] == Some(kind) {
            pure[b as usize] = Some(kind);
        }
    }
    let ws_bytes: Vec<u8> = (0..=255u8)
        .filter(|&b| facts.ws_bytes.as_ref().is_some_and(|w| w.contains(&b)))
        .collect();
    Some(BridgeFacts {
        structural,
        delimiters,
        first_kind,
        pure,
        facts,
        ws: ws_bytes,
    })
}

impl BridgeFacts {
    /// Which token can start at `b` (facts' exact productive firsts;
    /// `None` when none can).
    #[inline]
    pub fn first_kind(&self, b: u8) -> Option<u8> {
        self.first_kind[b as usize]
    }

    /// The O(1) boundary license: `Some(kind)` when `b`'s only
    /// starting token is the single-char literal `b` itself — a
    /// structural mark at `b` names the token, no walk needed.
    #[inline]
    pub fn pure_structural(&self, b: u8) -> Option<u8> {
        self.pure[b as usize]
    }

    /// The quote/escape pair for the string-like tokens (the classify
    /// kernel's parameters). Multiple delimited tokens with distinct
    /// opens each pair their own; the common case is one.
    pub fn quote_pairs(&self) -> &[(u8, u8)] {
        &self.delimiters
    }

    /// Verifies a candidate span by walking the token's OWN byte DFA
    /// — recognition by the proven automaton, maximal munch over the
    /// slice: the accepted length, `None` when the slice is not in
    /// the token's language.
    pub fn verify(&self, kind: usize, bytes: &[u8]) -> Option<usize> {
        let dfa = self.facts.tokens.get(kind)?;
        let mut state = dfa.start;
        let mut best = None;
        if dfa.accepting[state as usize] {
            best = Some(0);
        }
        for (i, &b) in bytes.iter().enumerate() {
            state = dfa.transitions[state as usize * 256 + b as usize];
            if state == 0 {
                break;
            }
            if dfa.accepting[state as usize] {
                best = Some(i + 1);
            }
        }
        best
    }

    /// Whether `kind`'s token language contains exactly the empty-ish
    /// single char at the boundary — for boundary tokens themselves.
    #[inline]
    pub fn kind_of_byte(&self, b: u8) -> Option<u8> {
        self.first_kind(b)
    }

    /// Scans one token of `kind` starting AT `from`: walks the
    /// token's DFA until it dies, returning the longest accepting
    /// length — maximal munch with grammar validation in the single
    /// walk (the fused cursor's one scanning primitive; structural
    /// literals, strings, numbers, keywords all scan by it
    /// uniformly — a literal's DFA accepts at 1).
    pub fn scan_dfa(&self, kind: usize, bytes: &[u8], from: usize) -> Option<usize> {
        let dfa = self.facts.tokens.get(kind)?;
        let mut state = dfa.start;
        let mut best = usize::from(dfa.accepting[state as usize]);
        let mut i = from;
        while i < bytes.len() {
            let next = dfa.transitions[state as usize * 256 + bytes[i] as usize];
            if next == 0 {
                break;
            }
            state = next;
            i += 1;
            if dfa.accepting[state as usize] {
                best = i - from;
            }
        }
        (best > 0).then_some(best)
    }
}
