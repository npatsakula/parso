//! The reversible lexer — a port of `intLexer` from Askar Safin's `Lex.hs`.
//!
//! [`Lexer::new`] validates, at construction time and with *decidable*
//! regular-language operations, that lexing is deterministic (maximal munch
//! with a unique longest match) and that printing the lexed tokens with a
//! single separator re-lexes to the same tokens. If construction succeeds,
//! `lex` and `print` are inverses:
//!
//! * `lex(s) = Ok(ts)` ⟹ `print(&ts) = Some(s′)` and `lex(s′) = Ok(ts)`
//! * `print(ts) = Some(s)` ⟹ `lex(s) = Ok(ts)`
//!
//! Inputs are consumed one symbol at a time (streaming-friendly): memory is
//! bounded by the longest single token plus the lookahead a regex needs to
//! die — not by the whole input. Pathological regexes that stay alive for a
//! long time without matching (e.g. an unterminated comment) buffer their
//! lookahead; that is inherent to maximal munch.

use std::collections::VecDeque;
use std::fmt;

use crate::re::compile_merged_dfas;
use crate::re::Dfa;
use crate::re::MergedDfa;
use crate::re::Re;

/// A token lexed from input: index of the regex that matched, and the
/// matched symbols.
pub type Lexed<T> = (usize, Vec<T>);

/// Why a [`Lexer`] could not be constructed. Variant names mirror
/// `LexCtorError` in `Lex.hs`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LexCtorError {
    /// `LexCtorNullable` — whitespace or a token regex matches the empty
    /// string; lexing could not terminate.
    Nullable,
    /// `LexCtorIntersect` — two token regexes share a string, so the
    /// longest match might not be unique.
    OverlappingTokens(usize, usize),
    /// `LexCtorMatchesWS` — a token and the whitespace are prefix-compatible,
    /// so a whitespace match could swallow a token or vice versa.
    TokenWhitespaceOverlap(usize),
    /// `LexCtorWSIsNotWS` — whitespace does not match the separator symbol
    /// that printing inserts between tokens.
    WhitespaceIsNotSeparator,
    /// `LexCtorAnotherWSProblem` — some token `short`, printed with the
    /// separator after it, can be extended into a prefix of token `long`;
    /// re-lexing printed output could merge two tokens into one.
    AdjacentTokensConflict(usize, usize),
    /// `LexCtorWSTooLong` — whitespace can match a separator followed by
    /// more symbols, so a printed separator could eat into the next token.
    WhitespaceTooLong,
}

impl fmt::Display for LexCtorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LexCtorError::Nullable => write!(f, "whitespace or token regex is nullable"),
            LexCtorError::OverlappingTokens(i, j) => {
                write!(f, "token regexes {i} and {j} share a string")
            }
            LexCtorError::TokenWhitespaceOverlap(i) => {
                write!(f, "token regex {i} is prefix-compatible with whitespace")
            }
            LexCtorError::WhitespaceIsNotSeparator => {
                write!(f, "whitespace does not match the separator")
            }
            LexCtorError::AdjacentTokensConflict(short, long) => write!(
                f,
                "token {short} plus separator extends into token {long}"
            ),
            LexCtorError::WhitespaceTooLong => {
                write!(f, "whitespace can reach past a separator")
            }
        }
    }
}

impl std::error::Error for LexCtorError {}

/// Lexing failed: no token regex (nor whitespace) matches at `offset`,
/// counted in consumed symbols from the start of input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LexError {
    pub offset: usize,
}

/// Knows how to find a symbol outside a given finite set — see
/// [`Probe`](crate::re::Probe); re-exported here for convenience.
pub use crate::re::Probe;

/// A token as a span into the caller's input, zero-copy: `kind` is the
/// token-regex index, `start`/`len` are in symbols from the start of
/// input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spanned {
    pub kind: usize,
    pub start: usize,
    pub len: usize,
}

/// Matching engine inside a [`Lexer`]: compiled automata (the default),
/// or the derivative reference implementation (always available, and
/// used as the differential-testing oracle).
#[derive(Debug)]
enum Engine<T> {
    Dfa {
        ws: Dfa<T>,
        tokens: Vec<Dfa<T>>,
        /// The merged product automaton over `tokens` (one lookup per
        /// symbol); `None` past the state cap — the per-token scan then.
        merged: Option<MergedDfa<T>>,
    },
    Reference,
}

pub use crate::bytes::ByteLexer;
pub use crate::bytes::MergedAutomatonData;
pub use crate::bytes::RunSkip;

/// A reversible lexer over `T` symbols, built from a whitespace regex, the
/// separator symbol used when printing, and token regexes.
#[derive(Debug)]
pub struct Lexer<T> {
    ws: Re<T>,
    ws_out: T,
    regexes: Vec<Re<T>>,
    engine: Engine<T>,
}

impl<T: Probe> Lexer<T> {
    /// Constructs a lexer, running the six construction-time checks
    /// (in the same order as `Lex.hs`, so error priorities match), then
    /// compiles each regex to a [`Dfa`] for table-driven matching.
    /// If compilation exceeds the state limit, the lexer silently
    /// falls back to the derivative reference engine — same results,
    /// slower scanning.
    pub fn new(ws_out: T, ws: Re<T>, regexes: Vec<Re<T>>) -> Result<Self, LexCtorError> {
        Self::check(&ws_out, &ws, &regexes)?;
        let engine = match (ws.compile_dfa(), compile_all(&regexes)) {
            (Ok(ws), Ok(tokens)) => {
                let merged = compile_merged_dfas(&tokens);
                Engine::Dfa { ws, tokens, merged }
            }
            _ => Engine::Reference,
        };
        Ok(Lexer {
            ws,
            ws_out,
            regexes,
            engine,
        })
    }

    /// Like [`Lexer::new`], but always uses the derivative reference
    /// engine. Same checks, same results, slower scanning — useful as
    /// the oracle in differential tests and benchmarks.
    pub fn new_reference(
        ws_out: T,
        ws: Re<T>,
        regexes: Vec<Re<T>>,
    ) -> Result<Self, LexCtorError> {
        Self::check(&ws_out, &ws, &regexes)?;
        Ok(Lexer {
            ws,
            ws_out,
            regexes,
            engine: Engine::Reference,
        })
    }

    /// The six construction-time checks, in `Lex.hs` order.
    fn check(ws_out: &T, ws: &Re<T>, regexes: &[Re<T>]) -> Result<(), LexCtorError> {
        // 1. Nothing matches the empty string.
        if ws.nullable() {
            return Err(LexCtorError::Nullable);
        }
        for re in regexes {
            if re.nullable() {
                return Err(LexCtorError::Nullable);
            }
        }

        // 2. Token regexes are pairwise disjoint (unique longest match).
        for i in 0..regexes.len() {
            for j in i + 1..regexes.len() {
                if !disjoint(&regexes[i], &regexes[j]) {
                    return Err(LexCtorError::OverlappingTokens(i, j));
                }
            }
        }

        // 3. No token is prefix-compatible with whitespace.
        for (i, re) in regexes.iter().enumerate() {
            let overlap =
                re.clone().concat(Re::everything()).inter(ws.clone().concat(Re::everything()));
            if !lang_empty(&overlap) {
                return Err(LexCtorError::TokenWhitespaceOverlap(i));
            }
        }

        // 4. Whitespace matches the separator.
        if !ws.matches([ws_out.clone()]) {
            return Err(LexCtorError::WhitespaceIsNotSeparator);
        }

        // 5. No `short`+separator+… can be extended into a `long` token.
        let sep = Re::Sym(ws_out.clone());
        for (i, short) in regexes.iter().enumerate() {
            for (j, long) in regexes.iter().enumerate() {
                let overlap = short
                    .clone()
                    .concat(sep.clone())
                    .concat(Re::everything())
                    .inter(long.clone());
                if !lang_empty(&overlap) {
                    return Err(LexCtorError::AdjacentTokensConflict(i, j));
                }
            }
        }

        // 6. Whitespace never matches separator + more:
        //    D_sep(ws) ∩ Σ⁺ = ∅.
        let past_sep = ws.derive(ws_out).inter(Re::Eps.complement());
        if !lang_empty(&past_sep) {
            return Err(LexCtorError::WhitespaceTooLong);
        }

        Ok(())
    }

    /// Whitespace regex.
    pub fn whitespace(&self) -> &Re<T> {
        &self.ws
    }

    /// Separator symbol inserted between tokens when printing.
    pub fn separator(&self) -> &T {
        &self.ws_out
    }

    /// Token regexes, in order (token indices refer to positions here).
    pub fn regexes(&self) -> &[Re<T>] {
        &self.regexes
    }

    /// One lexing step: skips whitespace (committing it), then finds the
    /// longest token match without committing it.
    fn advance<I: Iterator<Item = T>>(&self, scanner: &mut Scanner<T, I>) -> Advance {
        // Skip whitespace: repeatedly take the longest ws match.
        loop {
            if scanner.at_end() {
                break;
            }
            let matched = match &self.engine {
                Engine::Dfa { ws, .. } => scan_longest_dfa(ws, scanner),
                Engine::Reference => scan_longest_re(&self.ws, scanner),
            };
            match matched {
                Some(n) if n > 0 => {
                    scanner.commit(n);
                }
                _ => break,
            }
        }
        if scanner.at_end() {
            return Advance::End;
        }
        // Maximal munch over tokens; the unique longest is guaranteed
        // by construction (check 2). The DFA engine scans all automata
        // in a single pass over the symbols.
        let best = match &self.engine {
            Engine::Dfa { tokens: _, merged: Some(m), .. } => scan_merged(m, scanner),
            Engine::Dfa { tokens, merged: None, .. } => scan_tokens(tokens, scanner),
            Engine::Reference => {
                let mut best: Option<(usize, usize)> = None;
                for (i, re) in self.regexes.iter().enumerate() {
                    if let Some(n) = scan_longest_re(re, scanner)
                        && best.is_none_or(|(_, bn)| n > bn)
                    {
                        best = Some((i, n));
                    }
                }
                best
            }
        };
        match best {
            Some((kind, len)) => Advance::Token { kind, len },
            None => Advance::Stuck {
                offset: scanner.offset,
            },
        }
    }

    /// Lexes a stream of symbols, yielding tokens as they are recognized.
    /// The first item that is `Err` carries the offset (in symbols from the
    /// start of input) at which no whitespace and no token regex matches.
    pub fn lex_iter<I>(
        &self,
        input: I,
    ) -> impl Iterator<Item = Result<Lexed<T>, LexError>> + use<'_, T, I>
    where
        I: IntoIterator<Item = T>,
    {
        let mut scanner = Scanner::new(input.into_iter());
        std::iter::from_fn(move || match self.advance(&mut scanner) {
            Advance::End => None,
            Advance::Token { kind, len } => Some(Ok((kind, scanner.commit(len)))),
            Advance::Stuck { offset } => Some(Err(LexError { offset })),
        })
    }

    /// Lexes the whole input, or fails at the first stuck position.
    pub fn lex(&self, input: impl IntoIterator<Item = T>) -> Result<Vec<Lexed<T>>, LexError> {
        self.lex_iter(input).collect()
    }

    /// Lexes a stream of symbols into zero-copy [`Spanned`]s — no token
    /// text is collected; map `start..start + len` into your own buffer.
    pub fn lex_spans_iter<I>(
        &self,
        input: I,
    ) -> impl Iterator<Item = Result<Spanned, LexError>> + use<'_, T, I>
    where
        I: IntoIterator<Item = T>,
    {
        let mut scanner = Scanner::new(input.into_iter());
        std::iter::from_fn(move || match self.advance(&mut scanner) {
            Advance::End => None,
            Advance::Token { kind, len } => {
                let start = scanner.offset;
                scanner.skip(len);
                Some(Ok(Spanned { kind, start, len }))
            }
            Advance::Stuck { offset } => Some(Err(LexError { offset })),
        })
    }

    /// Whole-input zero-copy span lexing.
    pub fn lex_spans(
        &self,
        input: impl IntoIterator<Item = T>,
    ) -> Result<Vec<Spanned>, LexError> {
        self.lex_spans_iter(input).collect()
    }

    /// Prints tokens joined by single separators; `None` if a token index
    /// is out of range or its text is not in that regex's language.
    pub fn print(&self, tokens: &[Lexed<T>]) -> Option<Vec<T>> {
        let mut out = Vec::new();
        let mut first = true;
        for (i, text) in tokens {
            let re = self.regexes.get(*i)?;
            if !re.matches(text.iter().cloned()) {
                return None;
            }
            if !first {
                out.push(self.ws_out.clone());
            }
            first = false;
            out.extend(text.iter().cloned());
        }
        Some(out)
    }
}

impl Lexer<char> {
    /// Compiles a byte-level fast lexer over UTF-8 input
    /// ([`ByteLexer::lex_str`]), for *any* token set — non-ASCII
    /// symbols included (their UTF-8 encodings are baked into the
    /// automata). Returns `None` only if an automaton exceeds the
    /// state limit.
    pub fn compile_bytes(&self) -> Option<ByteLexer> {
        crate::bytes::compile(self)
    }
}

/// Is the language of `r` empty?
fn lang_empty<T: Probe>(r: &Re<T>) -> bool {
    let fresh = T::fresh_not_in(&r.leaves());
    r.denotes_empty_language_over(fresh.as_ref())
}

/// Are `a` and `b` disjoint languages?
fn disjoint<T: Probe>(a: &Re<T>, b: &Re<T>) -> bool {
    let mut used = a.leaves();
    used.extend(b.leaves());
    let fresh = T::fresh_not_in(&used);
    a.clone().inter(b.clone()).denotes_empty_language_over(fresh.as_ref())
}

/// Outcome of one [`Lexer::advance`] step.
enum Advance {
    End,
    Token { kind: usize, len: usize },
    Stuck { offset: usize },
}

/// Pull-based symbol source with an unbounded pushback buffer.
/// `offset` counts *committed* symbols only.
struct Scanner<T, I: Iterator<Item = T>> {
    src: I,
    buf: VecDeque<T>,
    offset: usize,
    /// Reused per-scan scratch: symbols read by the current scan.
    scratch_syms: Vec<T>,
    /// Reused per-scan scratch: one automaton state per token DFA.
    scratch_states: Vec<u32>,
}

impl<T, I: Iterator<Item = T>> Scanner<T, I> {
    fn new(src: I) -> Self {
        Scanner {
            src,
            buf: VecDeque::new(),
            offset: 0,
            scratch_syms: Vec::new(),
            scratch_states: Vec::new(),
        }
    }

    /// Pushes everything from `scratch_syms` back to the front of the
    /// buffer, in order, and clears the scratch.
    fn unread_scratch(&mut self) {
        for t in self.scratch_syms.drain(..).rev() {
            self.buf.push_front(t);
        }
    }

    /// Pulls one symbol (buffer first, then source).
    fn pull(&mut self) -> Option<T> {
        match self.buf.pop_front() {
            Some(t) => Some(t),
            None => self.src.next(),
        }
    }

    /// Puts symbols back, preserving order: `unread([a, b])` makes `a`
    /// the next symbol returned by `pull`.
    fn unread(&mut self, symbols: impl IntoIterator<Item = T>) {
        let symbols: Vec<T> = symbols.into_iter().collect();
        for t in symbols.into_iter().rev() {
            self.buf.push_front(t);
        }
    }

    /// True iff no buffered and no further source symbols exist.
    fn at_end(&mut self) -> bool {
        if !self.buf.is_empty() {
            return false;
        }
        match self.src.next() {
            Some(t) => {
                self.buf.push_back(t);
                false
            }
            None => true,
        }
    }

    /// Permanently consumes `n` buffered symbols.
    fn commit(&mut self, n: usize) -> Vec<T> {
        self.offset += n;
        (0..n)
            .map(|_| self.buf.pop_front().expect("commit within lookahead"))
            .collect()
    }

    /// Permanently consumes `n` buffered symbols without collecting
    /// them (the zero-copy path).
    fn skip(&mut self, n: usize) {
        self.offset += n;
        for _ in 0..n {
            self.buf.pop_front().expect("skip within lookahead");
        }
    }
}

/// Longest prefix of the remaining input matched by `re`, without
/// committing anything: everything read is pushed back, whether the scan
/// succeeded, failed, or hit end of input. Derivative reference
/// implementation.
fn scan_longest_re<T, I>(re: &Re<T>, scanner: &mut Scanner<T, I>) -> Option<usize>
where
    T: Clone + Ord,
    I: Iterator<Item = T>,
{
    let mut current = re.clone();
    if current == Re::Empty {
        return None;
    }
    let mut best = if current.nullable() { Some(0) } else { None };
    let mut read: Vec<T> = Vec::new();
    loop {
        let Some(c) = scanner.pull() else {
            break; // end of input
        };
        read.push(c.clone());
        current = current.derive(&c);
        if current == Re::Empty {
            break; // no extension of the read so far can match
        }
        if current.nullable() {
            best = Some(read.len());
        }
    }
    scanner.unread(read);
    best
}

/// [`scan_longest_re`], table-driven: one lookup per symbol. Uses the
/// scanner's scratch buffer — no allocation in the steady state.
fn scan_longest_dfa<T, I>(dfa: &Dfa<T>, scanner: &mut Scanner<T, I>) -> Option<usize>
where
    T: Clone + Ord,
    I: Iterator<Item = T>,
{
    let mut state = dfa.start();
    let mut best = if dfa.is_accepting(state) { Some(0) } else { None };
    loop {
        let Some(c) = scanner.pull() else {
            break; // end of input
        };
        scanner.scratch_syms.push(c.clone());
        state = dfa.step_sym(state, &c);
        if state == dfa.dead() {
            break; // no extension of the read so far can match
        }
        if dfa.is_accepting(state) {
            best = Some(scanner.scratch_syms.len());
        }
    }
    scanner.unread_scratch();
    best
}

/// Single-pass maximal munch across *all* token DFAs at once: each
/// symbol is pulled once and stepped through every automaton, instead
/// of re-scanning the buffer once per regex. Tracks each automaton's
/// last accepting position; construction guarantees the longest match
/// is unique.
fn scan_tokens<T, I>(dfas: &[Dfa<T>], scanner: &mut Scanner<T, I>) -> Option<(usize, usize)>
where
    T: Clone + Ord,
    I: Iterator<Item = T>,
{
    if dfas.is_empty() {
        return None;
    }
    scanner.scratch_states.clear();
    scanner.scratch_states.extend(dfas.iter().map(Dfa::start));
    let mut best: Option<(usize, usize)> = None; // (kind, len)
    loop {
        let Some(c) = scanner.pull() else {
            break; // end of input
        };
        scanner.scratch_syms.push(c.clone());
        let read = scanner.scratch_syms.len();
        let mut any_alive = false;
        for (i, dfa) in dfas.iter().enumerate() {
            let state = scanner.scratch_states[i];
            if state == dfa.dead() {
                continue;
            }
            let next = dfa.step_sym(state, &c);
            scanner.scratch_states[i] = next;
            if next != dfa.dead() {
                any_alive = true;
                if dfa.is_accepting(next) {
                    best = Some((i, read));
                }
            }
        }
        if !any_alive {
            break;
        }
    }
    scanner.unread_scratch();
    best
}

/// [`scan_tokens`], merged: one automaton, one lookup per symbol.
fn scan_merged<T, I>(merged: &MergedDfa<T>, scanner: &mut Scanner<T, I>) -> Option<(usize, usize)>
where
    T: Clone + Ord,
    I: Iterator<Item = T>,
{
    let mut state = merged.start();
    let mut best: Option<(usize, usize)> = None; // (kind, len)
    loop {
        let Some(c) = scanner.pull() else {
            break; // end of input
        };
        scanner.scratch_syms.push(c.clone());
        state = merged.step_sym(state, &c);
        if state == merged.dead() {
            break; // no extension of the read so far can match
        }
        if let Some(kind) = merged.accepting_kind(state) {
            best = Some((kind, scanner.scratch_syms.len()));
        }
    }
    scanner.unread_scratch();
    best
}

/// Compiles every regex, or fails with the first failure.
fn compile_all<T: Probe>(
    regexes: &[Re<T>],
) -> Result<Vec<Dfa<T>>, crate::re::DfaCompileError> {
    regexes.iter().map(Re::compile_dfa).collect()
}
