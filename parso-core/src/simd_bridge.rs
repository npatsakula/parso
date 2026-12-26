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
//! * the **mask-licensed** quote pairs ([`MaskPair`]) — the delimited
//!   tokens whose span the classify kernel's parity walk provably
//!   draws (the license below); everything else about a delimited
//!   token stays the emitted scan's business;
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
    /// The mask-licensed quote pairs (see [`MaskPair`]) — empty when
    /// no delimited token holds the license.
    mask_pairs: Vec<MaskPair>,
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
    let mut first_kind = [None; 256];
    for (kind, set) in facts.firsts.iter().enumerate() {
        for b in 0..=255u8 {
            if set.contains(b) && first_kind[b as usize].is_none() {
                first_kind[b as usize] = Some(kind as u8);
            }
        }
    }
    let mut structural = Vec::new();
    let mut structural_kinds: Vec<(u8, u8)> = Vec::new();
    let mut mask_pairs = Vec::new();
    for (kind, re) in tokens.iter().enumerate() {
        if let Some(lit) = shape::literal(re)
            && lit.len() == 1
        {
            let b = lit[0] as u32 as u8;
            structural.push(b);
            structural_kinds.push((b, kind as u8));
        }
        if let Some(d) = shape::delimited(re)
            && let Some(pair) = mask_license(&d, kind, &facts, &first_kind)
        {
            mask_pairs.push(pair);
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
        mask_pairs,
        first_kind,
        pure,
        facts,
        ws: ws_bytes,
    })
}

/// A mask-licensed quote pair: the parity walk's soundness, as data.
/// [`bridge_facts`] licenses a delimited token for the classify
/// kernel iff the span the masks would draw IS the span the DFA
/// draws:
///
/// * single-byte open AND close, the SAME byte (`"…"`), ASCII — the
///   mask marks one byte and parity scans for its twin;
/// * a real escape mark — the kernel's escape mask needs a byte, and
///   `0` is its none-sentinel, so a no-escape or NUL-escape token
///   rides the compiled core;
/// * the plain body with needles exactly `{quote, escape}` — every
///   other byte munches as body, so the next unshielded quote IS the
///   close. A NARROW body (xml's AttrDq also excludes `<`, `>`, `&`)
///   would let the mask cross bytes the scanner rejects at scan —
///   bytes the format's read path would never see — and a derived
///   body (Comment's `--` rule) has its own law; both stay
///   unlicensed;
/// * the quote byte starts exactly this one token — maximal munch
///   has no competitor at the open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MaskPair {
    pub quote: u8,
    pub escape: u8,
    pub kind: u8,
}

/// The license check itself (the bullet list on [`MaskPair`]).
fn mask_license(
    d: &shape::Delimited,
    kind: usize,
    facts: &TokenFacts,
    first_kind: &[Option<u8>; 256],
) -> Option<MaskPair> {
    if d.open.len() != 1 || d.close.len() != 1 || d.open[0] != d.close[0] {
        return None; // one marked byte, one closed byte — and the same
    }
    if (d.open[0] as u32) >= 128 {
        return None;
    }
    let quote = d.open[0] as u32 as u8;
    let escape = d
        .escapes
        .as_ref()
        .map(|(e0, _)| *e0 as u32 as u8)?;
    if escape == 0 || escape == quote {
        return None; // the kernel's none-sentinel / a degenerate shield
    }
    if !matches!(d.body, shape::BodyScan::Plain) {
        return None; // derived bodies carry their own automaton
    }
    if d.needles.len() != 2
        || !d.needles.contains(&quote)
        || !d.needles.contains(&escape)
    {
        return None; // the body is narrower than the pair — not our span
    }
    let owners = facts.firsts.iter().filter(|s| s.contains(quote)).count();
    if owners != 1 || first_kind[quote as usize] != Some(kind as u8) {
        return None; // a competitor token starts at the quote
    }
    Some(MaskPair { quote, escape, kind: kind as u8 })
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

    /// The mask-licensed quote pairs (the classify kernel's
    /// parameters; [`MaskPair`] carries the license's why). Empty
    /// when no delimited token holds it — the common case off json.
    pub fn mask_pairs(&self) -> &[MaskPair] {
        &self.mask_pairs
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::re::Re;

    /// json's `Str`, faithfully: `" ( [^"\] | \SET | \uHEX×4 )* "`.
    fn json_str() -> Re<char> {
        let hex = || {
            Re::set(
                ('0'..='9')
                    .chain('a'..='f')
                    .chain('A'..='F'),
            )
        };
        let body = Re::not_set(['"', '\\']);
        let esc_simple = Re::concat_all([
            Re::sym('\\'),
            Re::set(['"', '\\', '/', 'b', 'f', 'n', 'r', 't']),
        ]);
        let esc_hex = Re::concat_all([
            Re::sym('\\'),
            Re::sym('u'),
            hex(),
            hex(),
            hex(),
            hex(),
        ]);
        Re::concat_all([
            Re::sym('"'),
            Re::union_all([body, esc_simple, esc_hex]).star(),
            Re::sym('"'),
        ])
    }

    fn pairs(ws: &str, tokens: &[Re<char>]) -> Vec<MaskPair> {
        bridge_facts(&Re::set(ws.chars()), tokens)
            .expect("under the state cap")
            .mask_pairs()
            .to_vec()
    }

    /// The acceptance: json's string shape is licensed exactly as the
    /// mask tier has always consumed it.
    #[test]
    fn json_shaped_string_is_licensed() {
        assert_eq!(
            pairs(" ", &[json_str()]),
            vec![MaskPair { quote: b'"', escape: b'\\', kind: 0 }],
        );
    }

    /// xml's AttrDq shape: a NARROW body (also excludes `<`, `>`,
    /// `&`) — the mask span would cross bytes the scanner rejects at
    /// scan. Not licensed, ever.
    #[test]
    fn narrow_body_is_not_licensed() {
        let attr_dq = Re::concat_all([
            Re::sym('"'),
            Re::union_all([
                Re::not_set(['"', '<', '>', '&']),
                Re::concat_all([Re::sym('&'), Re::sym('x'), Re::sym(';')]),
            ])
            .star(),
            Re::sym('"'),
        ]);
        assert_eq!(pairs(" ", &[attr_dq]), Vec::new());
    }

    /// xml's Comment shape: a multi-byte opener (and a derived body)
    /// — the mask marks one byte; `<` opens five xml tokens.
    #[test]
    fn multibyte_opener_is_not_licensed() {
        let comment = Re::concat_all([
            Re::sym('<'),
            Re::sym('!'),
            Re::not_set(['!']).star(),
            Re::sym('!'),
            Re::sym('>'),
        ]);
        assert_eq!(pairs(" ", &[comment]), Vec::new());
    }

    /// `(` … `)`: single-byte open and close, but different bytes —
    /// the parity walk scans for the quote's twin, not a partner.
    #[test]
    fn asymmetric_pair_is_not_licensed() {
        let paren = Re::concat_all([
            Re::sym('('),
            Re::not_set(['(', ')']).star(),
            Re::sym(')'),
        ]);
        assert_eq!(pairs(" ", &[paren]), Vec::new());
    }

    /// An escape lead the body also admits: the parity shield would
    /// engage on ordinary body bytes.
    #[test]
    fn escape_outside_the_needles_is_not_licensed() {
        let str_e = Re::concat_all([
            Re::sym('"'),
            Re::union_all([
                Re::not_set(['"']),
                Re::concat_all([Re::sym('e'), Re::sym('x')]),
            ])
            .star(),
            Re::sym('"'),
        ]);
        assert_eq!(pairs(" ", &[str_e]), Vec::new());
    }

    /// No escape at all: sound in principle, but the kernel's escape
    /// mask has no none-sentinel to express it — tier 3.
    #[test]
    fn escapeless_pair_is_not_licensed() {
        let plain = Re::concat_all([
            Re::sym('"'),
            Re::not_set(['"']).star(),
            Re::sym('"'),
        ]);
        assert_eq!(pairs(" ", &[plain]), Vec::new());
    }

    /// A second token starting at the quote (a `"\x` literal —
    /// disjoint languages, so the construction gate admits it, but
    /// maximal munch has a competitor at the open): the pair is not
    /// licensed. (Two full string tokens cannot test this — they
    /// overlap on `""` and the gate itself rejects them.)
    #[test]
    fn contested_quote_is_not_licensed() {
        let other = Re::concat_all([Re::sym('"'), Re::sym('\\'), Re::sym('x')]);
        let p = pairs(" ", &[json_str(), other]);
        assert_eq!(p, Vec::new());
    }
}
