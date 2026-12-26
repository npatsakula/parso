//! A lexer with a stack of modes: nested comments, string interpolation,
//! anything a single regular token set cannot follow.
//!
//! Each mode has its own tokens and either its own whitespace or none (a
//! RAW mode, whose tokens abut, like a string body). A token may push a
//! mode, pop back to whichever mode pushed this one, or go to another mode
//! in place. Kinds stay one
//! flat space across all modes, so a moded lexer meets a grammar through
//! the same [`crate::compat::Bridge`] a plain one does.
//!
//! The reversibility laws hold for a moded lexer too; docs/dsl.md says why.
//!
//! * `print(ts) = Some(s)` ⟹ `lex(s) = Ok(ts)`
//! * `lex(s) = Ok(ts)` ⟹ `print(ts) = Some(s′)`, and `s′` lexes to `ts`
//!
//! Streaming keeps the engine's purity: [`LexIr::scan_step`](crate::ir::LexIr::scan_step)
//! reads a mode and returns a step, and the caller owns the
//! [`ModeStack`] and applies each token's transition to it.

use std::collections::BTreeSet;
use std::fmt;

use crate::bytes::compile_without_ws;
use crate::bytes::ByteLexer;
use crate::lex::{
    Advance, LexCtorError, LexError, Lexed, Lexer, Scanner, Spanned, advance,
    begins_like, crosses, crosses_through, disjoint, lang_empty, langs,
};
use crate::re::{Lang, Probe, Re};

/// What a token does to the mode stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transition {
    Stay,
    /// Enter this mode, returning here on its [`Transition::Pop`].
    Push(usize),
    /// Return to the mode that pushed this one.
    Pop,
    /// Replace this mode with that one. A later pop returns where this
    /// mode would have, so the stack doesn't grow.
    Goto(usize),
}

/// One token of a mode.
#[derive(Clone, Debug)]
pub struct ModeToken<T> {
    pub re: Re<T>,
    pub then: Transition,
}

/// One mode. `ws` is the printed separator and the whitespace language;
/// `None` makes the mode raw.
#[derive(Clone, Debug)]
pub struct Mode<T> {
    pub ws: Option<(T, Re<T>)>,
    pub tokens: Vec<ModeToken<T>>,
}

/// Why a [`ModedLexer`] could not be constructed. Token indices in `Check`
/// and `UnknownMode` are declaration-slot indices across modes; indices in
/// `SharedMismatch` are flat kinds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModedCtorError {
    /// There are no modes; mode 0 is where lexing starts.
    NoModes,
    /// A mode declares no tokens.
    EmptyMode { mode: usize },
    /// A transition names a mode that does not exist.
    UnknownMode { kind: usize, mode: usize },
    /// A construction check failed in this mode. Only
    /// [`LexCtorError::AdjacentTokensConflict`] looks across modes.
    Check { mode: usize, error: LexCtorError },
    /// The supplied per-mode kind mapping is invalid (wrong length,
    /// out-of-range kind, duplicate kind within a mode, or uncovered kind).
    BadKindMap,
    /// A kind shared across modes was given non-equivalent languages.
    SharedMismatch { mode: usize, kind: usize },
    /// The checks would do more than [`WORK_LIMIT`](crate::re::WORK_LIMIT):
    /// the languages' automata are too large.
    TooLarge,
}

impl fmt::Display for ModedCtorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ModedCtorError::NoModes => write!(f, "a moded lexer needs a mode to start in"),
            ModedCtorError::EmptyMode { mode } => write!(f, "mode {mode} has no tokens"),
            ModedCtorError::UnknownMode { kind, mode } => {
                write!(f, "token {kind} pushes mode {mode}, which does not exist")
            }
            ModedCtorError::Check { mode, error } => write!(f, "in mode {mode}: {error}"),
            ModedCtorError::BadKindMap => write!(f, "invalid per-mode token kind mapping"),
            ModedCtorError::SharedMismatch { mode, kind } => {
                write!(f, "in mode {mode}: shared token kind {kind} does not match its earlier language")
            }
            ModedCtorError::TooLarge => write!(f, "the tokens' automata are past the checks' limit of work"),
        }
    }
}

impl std::error::Error for ModedCtorError {}

/// Why moded lexing failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModedLexError {
    /// No whitespace and no token of the current mode matches here.
    Stuck(LexError),
    /// A popping token at `offset`, with nothing to return to.
    PopAtBase { offset: usize },
    /// The input ended `depth` modes deep: an unclosed comment or string.
    Unclosed { depth: usize },
}

impl fmt::Display for ModedLexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ModedLexError::Stuck(e) => write!(f, "{e}"),
            ModedLexError::PopAtBase { offset } => {
                write!(f, "syntax error at byte {offset}: closes nothing that is open")
            }
            ModedLexError::Unclosed { depth } => {
                write!(f, "input ended with {depth} unclosed nesting levels")
            }
        }
    }
}

impl std::error::Error for ModedLexError {}

const INLINE_MODES: usize = 16;

/// The mode stack, which the caller owns when streaming. Uses an inline
/// fixed buffer for common nesting depths (zero heap allocations up to
/// depth 16) and spills to a heap `Vec` beyond that, with no recursion,
/// so hostile nesting costs memory linear in the input and cannot
/// overflow the call stack.
#[derive(Clone)]
pub struct ModeStack {
    cur: u16,
    inline: [u16; INLINE_MODES],
    inline_len: usize,
    overflow: Vec<u16>,
}

impl PartialEq for ModeStack {
    fn eq(&self, other: &Self) -> bool {
        self.cur == other.cur
            && self.inline_len == other.inline_len
            && self.inline[..self.inline_len] == other.inline[..other.inline_len]
            && self.overflow == other.overflow
    }
}

impl Eq for ModeStack {}

impl fmt::Debug for ModeStack {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(
                self.inline[..self.inline_len]
                    .iter()
                    .chain(self.overflow.iter())
                    .chain(std::iter::once(&self.cur)),
            )
            .finish()
    }
}

impl Default for ModeStack {
    fn default() -> Self {
        Self::new()
    }
}

impl ModeStack {
    /// At the base, in mode 0.
    #[inline]
    pub fn new() -> Self {
        ModeStack {
            cur: 0,
            inline: [0; INLINE_MODES],
            inline_len: 0,
            overflow: Vec::new(),
        }
    }

    /// The mode the next token is lexed in.
    #[inline]
    pub fn current(&self) -> usize {
        self.cur as usize
    }

    /// How many modes are open above the base.
    #[inline]
    pub fn depth(&self) -> usize {
        self.inline_len + self.overflow.len()
    }

    /// Replaces the current mode without changing stack depth.
    #[inline]
    pub fn set_current(&mut self, mode: usize) {
        self.cur = mode as u16;
    }

    /// Pushes the current mode and switches to `mode`.
    #[inline]
    pub fn push_mode(&mut self, mode: usize) {
        if self.inline_len < INLINE_MODES {
            self.inline[self.inline_len] = self.cur;
            self.inline_len += 1;
        } else {
            self.overflow.push(self.cur);
        }
        self.cur = mode as u16;
    }

    /// Pops back to the previous mode, returning it; `Err` at the base.
    #[inline]
    pub fn pop_mode(&mut self) -> Result<usize, PoppedBase> {
        if let Some(prev) = self.overflow.pop() {
            self.cur = prev;
            Ok(prev as usize)
        } else if self.inline_len > 0 {
            self.inline_len -= 1;
            let prev = self.inline[self.inline_len];
            self.cur = prev;
            Ok(prev as usize)
        } else {
            Err(PoppedBase)
        }
    }

    /// Becomes a copy of `other`, keeping this stack's overflow allocation:
    /// a streaming caller checkpoints here before an event it may have to restart.
    pub fn copy_from(&mut self, other: &ModeStack) {
        self.cur = other.cur;
        self.inline_len = other.inline_len;
        self.inline[..other.inline_len].copy_from_slice(&other.inline[..other.inline_len]);
        self.overflow.clone_from(&other.overflow);
    }

    /// Applies a token's transition; `Err` on a pop at the base.
    #[inline]
    pub fn apply(&mut self, then: Transition) -> Result<(), PoppedBase> {
        match then {
            Transition::Stay => {}
            Transition::Push(mode) => self.push_mode(mode),
            Transition::Goto(mode) => self.set_current(mode),
            Transition::Pop => {
                self.pop_mode()?;
            }
        }
        Ok(())
    }
}

/// A pop with nothing to return to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoppedBase;

/// The per-mode runtime shape both engines share.
#[derive(Clone, Debug)]
struct CheckedMode<T> {
    /// `None` for a raw mode.
    sep: Option<T>,
    /// The whitespace language; [`Re::Empty`] for a raw mode.
    ws: Re<T>,
    /// The mode's token languages, in order.
    regexes: Vec<Re<T>>,
    /// The flat kind of each local token in this mode.
    kinds: Vec<usize>,
    /// Each local token's transition.
    then: Vec<Transition>,
    /// Declaration slot base across all modes (for error indices).
    slot_base: usize,
}

/// A checked moded lexer on the derivative engine, the reference for
/// `ModedByteLexer`.
#[derive(Clone, Debug)]
pub struct ModedLexer<T> {
    modes: Vec<CheckedMode<T>>,
    /// All token languages by flat kind.
    rules: Vec<Re<T>>,
    has_raw: bool,
}

impl<T: Probe> ModedLexer<T> {
    /// Runs the construction checks with contiguous flat kinds across modes:
    /// nullable, disjoint, and for modes with whitespace token-vs-ws,
    /// separator-in-ws and ws-too-long, each per mode; then adjacency across
    /// transitions.
    pub fn new(modes: Vec<Mode<T>>) -> Result<Self, ModedCtorError> {
        let mut next = 0usize;
        let kinds = modes
            .iter()
            .map(|mode| {
                let start = next;
                next += mode.tokens.len();
                (start..next).collect()
            })
            .collect();
        Self::with_kinds(modes, kinds, next)
    }

    /// Runs the construction checks with explicit per-mode flat kind IDs so
    /// distinct modes may share a token kind (each with its own transition)
    /// while matching the same language.
    pub fn with_kinds(
        mut modes: Vec<Mode<T>>,
        mode_kinds: Vec<Vec<usize>>,
        num_kinds: usize,
    ) -> Result<Self, ModedCtorError> {
        crate::re::share_classes(modes.iter_mut().flat_map(|mode| mode.ws.iter_mut().map(|(_, ws)| ws).chain(mode.tokens.iter_mut().map(|t| &mut t.re))));
        if modes.is_empty() {
            return Err(ModedCtorError::NoModes);
        }
        if mode_kinds.len() != modes.len() {
            return Err(ModedCtorError::BadKindMap);
        }
        if modes.len() > u16::MAX as usize + 1 {
            return Err(ModedCtorError::BadKindMap);
        }
        let total_tokens: usize = modes.iter().map(|m| m.tokens.len()).sum();
        if num_kinds > total_tokens {
            return Err(ModedCtorError::BadKindMap);
        }
        let mut rules: Vec<Option<Re<T>>> = vec![None; num_kinds];
        let mut slot = 0usize;
        let mut checked = Vec::with_capacity(modes.len());
        let mut mismatches: Vec<(usize, usize)> = Vec::new();
        for (m, (mode, kinds)) in modes.iter().zip(mode_kinds).enumerate() {
            if mode.tokens.is_empty() {
                return Err(ModedCtorError::EmptyMode { mode: m });
            }
            if kinds.len() != mode.tokens.len() {
                return Err(ModedCtorError::BadKindMap);
            }
            let mut seen_in_mode = BTreeSet::new();
            let mut then = Vec::with_capacity(mode.tokens.len());
            let mut regexes = Vec::with_capacity(mode.tokens.len());
            for (local, (token, &kind)) in mode.tokens.iter().zip(&kinds).enumerate() {
                if kind >= num_kinds || !seen_in_mode.insert(kind) {
                    return Err(ModedCtorError::BadKindMap);
                }
                if let Transition::Push(target) | Transition::Goto(target) = token.then
                    && target >= modes.len()
                {
                    return Err(ModedCtorError::UnknownMode {
                        kind: slot + local,
                        mode: target,
                    });
                }
                if rules[kind].is_none() {
                    rules[kind] = Some(token.re.clone());
                } else {
                    mismatches.push((m, local));
                }
                then.push(token.then);
                regexes.push(token.re.clone());
            }
            let (sep, ws) = match &mode.ws {
                Some((sep, ws)) => (Some(sep.clone()), ws.clone()),
                None => (None, Re::Empty),
            };
            checked.push(CheckedMode { sep, ws, regexes, kinds, then, slot_base: slot });
            slot += mode.tokens.len();
        }
        if rules.iter().any(Option::is_none) {
            return Err(ModedCtorError::BadKindMap);
        }
        let rules: Vec<Re<T>> = rules.into_iter().map(Option::unwrap).collect();
        let lexer = ModedLexer {
            has_raw: checked.iter().any(|m| m.sep.is_none()),
            modes: checked,
            rules,
        };
        crate::re::bounded(|| {
            for (m, local) in mismatches {
                let kind = lexer.modes[m].kinds[local];
                let a = &lexer.modes[m].regexes[local];
                let b = &lexer.rules[kind];
                let equiv = a == b
                    || (lang_empty(&a.clone().inter(b.clone().complement()))
                        && lang_empty(&b.clone().inter(a.clone().complement())));
                if !equiv {
                    return Err(ModedCtorError::SharedMismatch { mode: m, kind });
                }
            }
            // Each mode's tokens as automata, made once for its pairs.
            let langs: Vec<Vec<Option<Lang<T>>>> = lexer.modes.iter().map(|mode| langs(&mode.regexes)).collect();
            for m in 0..lexer.modes.len() {
                lexer.check_mode(m, &langs[m]).map_err(|error| ModedCtorError::Check { mode: m, error })?;
            }
            for m in 0..lexer.modes.len() {
                lexer.check_adjacent(m, &langs[m]).map_err(|error| ModedCtorError::Check { mode: m, error })?;
            }
            Ok(())
        })
        .unwrap_or(Err(ModedCtorError::TooLarge))?;
        Ok(lexer)
    }

    /// Checks 1, 2, 3, 4 and 6 of [`Lexer::new`], with declaration-slot indices.
    fn check_mode(&self, m: usize, langs: &[Option<Lang<T>>]) -> Result<(), LexCtorError> {
        let mode = &self.modes[m];
        let at = mode.slot_base;
        if mode.regexes.iter().any(Re::nullable) {
            return Err(LexCtorError::Nullable);
        }
        for i in 0..mode.regexes.len() {
            for j in i + 1..mode.regexes.len() {
                if !disjoint(&mode.regexes[i], &mode.regexes[j], (&langs[i], &langs[j])) {
                    return Err(LexCtorError::OverlappingTokens(at + i, at + j));
                }
            }
        }
        let Some(sep) = &mode.sep else {
            return Ok(());
        };
        if mode.ws.nullable() {
            return Err(LexCtorError::Nullable);
        }
        for (i, re) in mode.regexes.iter().enumerate() {
            if begins_like(re, &mode.ws) {
                return Err(LexCtorError::TokenWhitespaceOverlap(at + i));
            }
        }
        if !mode.ws.matches([sep.clone()]) {
            return Err(LexCtorError::WhitespaceIsNotSeparator);
        }
        let past_sep = mode.ws.derive(sep).inter(Re::Eps.complement());
        if !lang_empty(&past_sep) {
            return Err(LexCtorError::WhitespaceTooLong);
        }
        Ok(())
    }

    /// Check 5 across transitions. Re-lexing printed output first differs
    /// from the original at the first separator print inserted, so a
    /// token's longest match can change only by crossing that separator.
    /// For `short` and `long` in mode `m`, that separator comes either
    /// straight after `short`, or after a run of abutting tokens through
    /// raw modes ending in a token `e` whose successor has whitespace.
    /// With no raw modes this is exactly [`Lexer::new`]'s check 5.
    fn check_adjacent(&self, m: usize, langs: &[Option<Lang<T>>]) -> Result<(), LexCtorError> {
        let mode = &self.modes[m];
        for (i, short) in mode.regexes.iter().enumerate() {
            let mut direct: BTreeSet<usize> = BTreeSet::new();
            let mut raw: BTreeSet<usize> = BTreeSet::new();
            for next in self.after(m, i) {
                if self.modes[next].sep.is_some() {
                    direct.insert(next);
                } else {
                    raw.insert(next);
                }
            }
            let exits = self.raw_exits(raw);
            for (j, long) in mode.regexes.iter().enumerate() {
                let conflict = LexCtorError::AdjacentTokensConflict(
                    mode.slot_base + i,
                    mode.slot_base + j,
                );
                for &next in &direct {
                    if crosses(short, self.modes[next].sep.as_ref().expect("direct means ws"), long, (&langs[i], &langs[j])) {
                        return Err(conflict);
                    }
                }
                for (em, el, sep) in &exits {
                    if crosses_through(short, &self.modes[*em].regexes[*el], sep, long) {
                        return Err(conflict);
                    }
                }
            }
        }
        Ok(())
    }

    /// The modes a token `(own, local)` can leave the lexer in. A pop returns
    /// to any mode that pushes this one, or that pushes a mode gotos lead
    /// here from.
    fn after(&self, own: usize, local: usize) -> BTreeSet<usize> {
        match self.modes[own].then[local] {
            Transition::Stay => BTreeSet::from([own]),
            Transition::Push(target) | Transition::Goto(target) => BTreeSet::from([target]),
            Transition::Pop => {
                let mut entered_as = BTreeSet::from([own]);
                let mut work = vec![own];
                while let Some(m) = work.pop() {
                    for (src, mode) in self.modes.iter().enumerate() {
                        if mode.then.contains(&Transition::Goto(m)) && entered_as.insert(src) {
                            work.push(src);
                        }
                    }
                }
                let mut out = BTreeSet::new();
                for (src, mode) in self.modes.iter().enumerate() {
                    if mode.then.iter().any(|t| matches!(t, Transition::Push(dst) if entered_as.contains(dst))) {
                        out.insert(src);
                    }
                }
                out
            }
        }
    }

    /// Starting in these raw modes, every `(mode, local)` token reachable
    /// through raw modes whose successor has whitespace, with that separator.
    fn raw_exits(&self, start: BTreeSet<usize>) -> Vec<(usize, usize, T)> {
        let mut seen = start.clone();
        let mut work: Vec<usize> = start.into_iter().collect();
        let mut out: Vec<(usize, usize, T)> = Vec::new();
        while let Some(m) = work.pop() {
            let mode = &self.modes[m];
            for local in 0..mode.regexes.len() {
                for next in self.after(m, local) {
                    match &self.modes[next].sep {
                        Some(sep) => {
                            if !out.iter().any(|(em, el, s)| *em == m && *el == local && s == sep) {
                                out.push((m, local, sep.clone()));
                            }
                        }
                        None => {
                            if seen.insert(next) {
                                work.push(next);
                            }
                        }
                    }
                }
            }
        }
        out
    }

    /// All token languages by flat kind, the [`crate::compat::Bridge`]'s
    /// `regexes`.
    pub fn regexes(&self) -> &[Re<T>] {
        &self.rules
    }

    /// Each mode's separator, none for a raw mode.
    pub(crate) fn separators(&self) -> impl Iterator<Item = Option<T>> + '_ {
        self.modes.iter().map(|mode| mode.sep.clone())
    }

    /// Lexes the whole input.
    pub fn lex(&self, input: impl IntoIterator<Item = T>) -> Result<Vec<Lexed<T>>, ModedLexError> {
        let mut out = Vec::new();
        self.walk(input, |kind, len, scanner| out.push((kind, scanner.commit(len))))?;
        Ok(out)
    }

    /// Lexes the whole input into zero-copy spans with flat kinds.
    pub fn lex_spans(
        &self,
        input: impl IntoIterator<Item = T>,
    ) -> Result<Vec<Spanned>, ModedLexError> {
        let mut out = Vec::new();
        self.walk(input, |kind, len, scanner| {
            out.push(Spanned { kind, start: scanner.offset, len });
            scanner.skip(len);
        })?;
        Ok(out)
    }

    /// The mode-following loop; `token` must consume the token it is
    /// given.
    fn walk<I: IntoIterator<Item = T>>(
        &self,
        input: I,
        mut token: impl FnMut(usize, usize, &mut Scanner<T, I::IntoIter>),
    ) -> Result<(), ModedLexError> {
        let mut scanner = Scanner::new(input.into_iter());
        let mut stack = ModeStack::new();
        loop {
            let mode = &self.modes[stack.current()];
            match advance(&mode.ws, &mode.regexes, &mut scanner) {
                Advance::End => break,
                Advance::Stuck { offset } => {
                    return Err(ModedLexError::Stuck(LexError::at(offset)));
                }
                Advance::Token { kind: local, len } => {
                    let kind = mode.kinds[local];
                    stack.apply(mode.then[local]).map_err(|_| ModedLexError::PopAtBase {
                        offset: scanner.offset,
                    })?;
                    token(kind, len, &mut scanner);
                }
            }
        }
        match stack.depth() {
            0 => Ok(()),
            depth => Err(ModedLexError::Unclosed { depth }),
        }
    }

    /// Prints tokens: each token lexed in a mode with whitespace is
    /// preceded by that mode's separator, unless it is the first; raw
    /// modes abut.
    ///
    /// `None` if a kind is out of range, a text is not in its token's
    /// language, a token is illegal in the mode reached by replaying the
    /// transitions, the stack does not balance, or abutting raw tokens
    /// would not lex back (`Text("a") Text("b")` spells one `Text`, and
    /// no check could forbid that without forbidding the token).
    pub fn print(&self, tokens: &[Lexed<T>]) -> Option<Vec<T>> {
        let mut stack = ModeStack::new();
        let mut out = Vec::new();
        for (index, (kind, text)) in tokens.iter().enumerate() {
            let mode = &self.modes[stack.current()];
            let local = mode.kinds.iter().position(|&k| k == *kind)?;
            if !mode.regexes[local].matches(text.iter().cloned()) {
                return None;
            }
            if index > 0
                && let Some(sep) = &mode.sep
            {
                out.push(sep.clone());
            }
            out.extend(text.iter().cloned());
            stack.apply(mode.then[local]).ok()?;
        }
        if stack.depth() != 0 {
            return None;
        }
        if self.has_raw && self.lex(out.iter().cloned()).ok()?.as_slice() != tokens {
            return None;
        }
        Some(out)
    }
}

impl ModedLexer<char> {
    /// Compiles the byte engine, or `None` if an automaton exceeds the
    /// state limit.
    pub(crate) fn compile_bytes(&self) -> Option<ModedByteLexer> {
        let mut modes = Vec::with_capacity(self.modes.len());
        for mode in &self.modes {
            let bytes = match mode.sep {
                Some(sep) => {
                    Lexer::new_unchecked(sep, mode.ws.clone(), mode.regexes.clone()).compile_bytes()
                }
                None => compile_without_ws(&mode.regexes),
            }?;
            modes.push((bytes, mode.kinds.clone(), mode.then.clone()));
        }
        Some(ModedByteLexer { modes, total_kinds: self.rules.len() })
    }
}

/// The byte automata of a [`ModedLexer<char>`], one [`ByteLexer`] per mode,
/// which [`LexIr::of_modes`](crate::ir::LexIr::of_modes) is made of.
pub(crate) struct ModedByteLexer {
    modes: Vec<(ByteLexer, Vec<usize>, Vec<Transition>)>,
    total_kinds: usize,
}

impl ModedByteLexer {
    /// Each mode's engine with its per-local flat kind map and transitions,
    /// and the total count of unique flat kinds.
    pub(crate) fn parts(&self) -> (&[(ByteLexer, Vec<usize>, Vec<Transition>)], usize) {
        (&self.modes, self.total_kinds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_stack_inline_and_overflow() {
        let mut s = ModeStack::new();
        let base = ModeStack::new();
        assert_eq!(s.current(), 0);
        assert_eq!(s.depth(), 0);
        assert_eq!(s.pop_mode(), Err(PoppedBase));
        assert_eq!(s.apply(Transition::Pop), Err(PoppedBase));

        // Push across the inline boundary (depth 1..=32)
        for m in 1..=32usize {
            s.push_mode(m);
            assert_eq!(s.current(), m);
            assert_eq!(s.depth(), m);
        }
        // Goto at overflow depth
        s.apply(Transition::Goto(99)).unwrap();
        assert_eq!(s.current(), 99);
        assert_eq!(s.depth(), 32);

        // copy_from preserves exact state and overflow
        let mut copy = ModeStack::new();
        copy.copy_from(&s);
        assert_eq!(copy, s);

        // Pop all the way back to base
        for m in (1..=32usize).rev() {
            let prev = s.pop_mode().unwrap();
            assert_eq!(prev, m - 1);
            assert_eq!(s.current(), m - 1);
            assert_eq!(s.depth(), m - 1);
        }
        assert_eq!(s.pop_mode(), Err(PoppedBase));
        // Unused inline slots after push+pop must not affect PartialEq
        assert_eq!(s, base);

        // copy_from back to smaller stack clears overflow cleanly
        copy.copy_from(&base);
        assert_eq!(copy, base);
        assert_eq!(copy.depth(), 0);
        assert_eq!(copy.current(), 0);
        assert_eq!(format!("{copy:?}"), "[0]");
    }
}
