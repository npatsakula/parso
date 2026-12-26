//! The middle-end's canonical analysis: everything downstream — the
//! planner, the arm emitters, the reference scanner, the error sets —
//! derives from [`TokenFacts`], not from the syntax of the `Re` trees.
//!
//! The division of labor (the redesign's core principle): **recognizers
//! propose, the DFA disposes.** `shape`'s syntactic recognizers stay —
//! the `Re` tree is more informative than any determinized table — but
//! their proposals are verified against these automata before any
//! emission trusts them, replacing soundness conditions that used to
//! live in prose.
//!
//! [`TokenFacts`] is byte-canonical: one [`bytes::ByteDfa`] per token
//! (the same compilation `compile_bytes` performs), the merged product
//! when it fits the cap, and the properties the planner dispatches on,
//! computed once here:
//!
//! * `firsts` — the **exact** productive first-byte set per token:
//!   the start row filtered by acceptance-reachability. Strictly
//!   tighter than [`shape::first_ascii`], which over-approximates
//!   wherever exactness is expensive (`Complement` ⇒ all bytes,
//!   `Inter` ⇒ intersection of over-approximations) — an
//!   over-approximation is safe for grouping (it only adds failing
//!   matchers) but the planner wants the truth.
//! * `runs` — the one run concept ([`bytes::RunSkip`], pure table
//!   reasoning: self-loop everywhere except the exit set) applied per
//!   token, alongside the merged-table run detection the engine
//!   already performs.
//!
//! Construction shares `compile_bytes`' path: `analyze` returns `None`
//! exactly when byte compilation fails (state caps). An `Alphabet::Raw`
//! fork for `Re<u8>` token sets (binary formats, no UTF-8 decoder
//! dimension) is planned to live here as well.

use crate::bytes::{
    detect_run, reaches, ByteDfa, ByteLexer, MergedByteDfa, RunSkip,
};
use crate::lex::{ByteSet, Lexer};
use crate::re::Re;

/// Everything the planner needs about a constructed lexer's token set,
/// computed once. Built from a [`Lexer`] that already passed the six
/// construction checks (this module adds no gating of its own — it is
/// analysis, not enforcement).
#[derive(Debug, Clone)]
pub struct TokenFacts {
    /// One byte DFA per token, kind order = declaration order (the
    /// ABI the walkers' `K_*` constants pin). The per-token DFAs are
    /// the recognizers the simd bridge disposes with (a candidate
    /// span is verified by walking the token's own automaton — no
    /// grammar is ever re-described by hand).
    pub tokens: Vec<ByteDfa>,
    /// The merged product automaton over `tokens`, when it fit the
    /// state cap; `None` means the planner's table tiers are off the
    /// table (same condition as the runtime engine's fallback).
    pub(crate) merged: Option<MergedByteDfa>,
    /// Exact productive first bytes per token (see the module docs).
    pub firsts: Vec<ByteSet>,
    /// Per-token run detection over the token's own automaton: the
    /// first state (by id, skipping the dead sink) whose row is a run
    /// under [`detect_run`] — self-loop on all but ≤ 3 low exit bytes,
    /// high bytes uniform. `None` where no state qualifies (XML's
    /// `Word`: 11 exits, the needle cap doing its job).
    pub runs: Vec<Option<RunSkip>>,
    /// Whitespace as a plain byte set when the SWAR run skip applies
    /// (`lex_str`/`next_span`'s fast path), `None` for the ws-DFA walk.
    pub ws_bytes: Option<Vec<u8>>,
}

impl TokenFacts {
    /// The merged automaton's tables for inline emission — the same
    /// view [`ByteLexer::merged_automaton_data`] gives, so the macro's
    /// ONE analysis feeds the fallback consts, both plans, and the
    /// scanner statics alike.
    pub fn merged_automaton_data(
        &self,
    ) -> Option<crate::bytes::MergedAutomatonData> {
        Some(self.merged.as_ref()?.automaton_data())
    }

    /// The exact firsts projected to the ASCII view the dispatch
    /// tables are built over.
    pub fn ascii_firsts(&self) -> Vec<[bool; 128]> {
        self.firsts
            .iter()
            .map(|s| {
                let mut t = [false; 128];
                for b in 0..128u8 {
                    t[b as usize] = s.contains(b);
                }
                t
            })
            .collect()
    }

    /// Analyzes a constructed lexer. `None` exactly when byte
    /// compilation fails (per-token or ws DFA over the state cap) —
    /// the same `None` [`Lexer::compile_bytes`] returns.
    /// Facts over a raw token description (the DSL order). The six
    /// construction checks are the `lexer!` macro's job at expansion
    /// time; this is analysis, not enforcement.
    pub fn of_regexes(
        ws: &Re<char>,
        tokens: &[Re<char>],
    ) -> Option<TokenFacts> {
        let engine = crate::bytes::compile_raw_lexer(ws, tokens)?;
        Self::from_engine(engine)
    }

    /// Facts over the tokens of a mode that skips nothing between them.
    pub fn of_tokens(tokens: &[Re<char>]) -> Option<TokenFacts> {
        Self::from_engine(crate::bytes::compile_without_ws(tokens)?)
    }

    pub fn analyze(lexer: &Lexer<char>) -> Option<TokenFacts> {
        Self::from_engine(crate::bytes::compile(lexer)?)
    }

    /// The raw-alphabet twin (`Re<u8>` token sets): the same facts,
    /// the same planner, no UTF-8 dimension.
    pub fn analyze_raw(lexer: &Lexer<u8>) -> Option<TokenFacts> {
        Self::from_engine(crate::bytes::compile_raw(lexer)?)
    }

    fn from_engine(engine: ByteLexer) -> Option<TokenFacts> {
        let firsts = engine
            .tokens
            .iter()
            .map(|dfa| {
                productive_row(&dfa.transitions, &dfa.accepting, dfa.start)
            })
            .collect();
        let runs = engine.tokens.iter().map(run_of).collect();
        let crate::bytes::ByteLexer {
            ws_bytes,
            ws: _,
            tokens,
            merged,
            ..
        } = engine;
        Some(TokenFacts { tokens, merged, firsts, runs, ws_bytes })
    }
}

/// The live, productive transitions of one row as a byte set — the
/// same live-row computation the error paths report as expected sets;
/// here it answers "which bytes can start this token".
fn productive_row(
    transitions: &[u32],
    accepting: &[bool],
    state: u32,
) -> ByteSet {
    let is_acc = |s: u32| accepting[s as usize];
    let mut set = ByteSet::empty();
    let row = state as usize * 256;
    for b in 0..=255u8 {
        let next = transitions[row + b as usize];
        if next != 0 && reaches(transitions, is_acc, next) {
            set = set.union(ByteSet::single(b));
        }
    }
    set
}

/// The token's dominant run state, if its own automaton has one.
fn run_of(dfa: &ByteDfa) -> Option<RunSkip> {
    (1..dfa.accepting.len() as u32).find_map(|s| {
        detect_run(&dfa.transitions, s as usize * 256, s)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::re::Re;

    fn facts_of(regexes: Vec<Re<char>>) -> TokenFacts {
        let ws = Re::set([' ']);
        TokenFacts::analyze(&Lexer::new(' ', ws.clone(), regexes).unwrap())
            .expect("the test grammars compile")
    }

    #[test]
    fn firsts_equal_the_merged_start_row() {
        // The merged product's live start row is the union of the
        // per-token productive firsts — if the product construction
        // ever dropped a component's live start transition, this
        // catches it. The grammar must pass the checks (they teach it
        // fast: the word must exclude the literal's and the accented
        // leaf's first chars, or the tokens overlap).
        let word = Re::not_set(['<', '>', '/', 'l', 'é', ' ']).plus();
        let regexes = vec![
            word,
            Re::sym('é').plus(),
            Re::string(['<', '/']),
        ];
        let f = facts_of(regexes);
        let merged = f.merged.as_ref().expect("the test grammar merges");
        let acc: Vec<u32> = merged
            .accepting
            .iter()
            .map(|a| a.map_or(0, |k| k as u32 + 1))
            .collect();
        let row = productive_row_u32(&merged.transitions, &acc, merged.start);
        let mut union = ByteSet::empty();
        for s in &f.firsts {
            union = union.union(*s);
        }
        assert_eq!(union, row);
    }

    /// [`productive_row`] over `u32`-tagged accepting (the merged
    /// tables' format) — the test mirror of the same computation.
    fn productive_row_u32(
        transitions: &[u32],
        accepting: &[u32],
        state: u32,
    ) -> ByteSet {
        let is_acc = |s: u32| accepting[s as usize] != 0;
        let mut set = ByteSet::empty();
        let row = state as usize * 256;
        for b in 0..=255u8 {
            let next = transitions[row + b as usize];
            if next != 0 && reaches(transitions, is_acc, next) {
                set = set.union(ByteSet::single(b));
            }
        }
        set
    }

    #[test]
    fn firsts_are_exact_not_overapproximated() {
        // The discriminating case is Inter (keyword subtraction): a
        // run minus a keyword over-approximates under `first_ascii`
        // wherever Inter meets Complement; the exact firsts equal the
        // raw run's — subtracting a *language* never removes a first
        // byte unless the whole class dies. (The checks forbid the
        // word and its subtraction as ONE token set — they overlap —
        // so each is analyzed alone.)
        let word = Re::set('a'..='z').plus();
        let sub = word
            .clone()
            .inter(Re::string(['l', 'e', 't']).complement());
        let expect = ByteSet::empty().union(ByteSet::range(b'a', b'z'));
        assert_eq!(facts_of(vec![word]).firsts[0], expect);
        assert_eq!(facts_of(vec![sub]).firsts[0], expect);
    }

    #[test]
    fn runs_follow_the_needle_cap() {
        // The run shape detect_run targets is the OPEN class — self-
        // loop on all but few exit bytes (string bodies). A negated
        // class with three exits (the close quote, the escape mark,
        // and the separator — check 3 teaches the third) qualifies at
        // the cap; XML's Word (10 ASCII exits) must be declined — the
        // cap of three is where SWAR stops paying (the needle-cap
        // probe). A compact class like `[a-z]+` is the measured-and-
        // rejected complementary shape and never qualifies either.
        let body = Re::not_set(['"', '\\', ' ']).plus();
        let f = facts_of(vec![body]);
        let r = f.runs[0].expect("a string body is a run state");
        assert_eq!(r.n, 3);
        // High bytes lead out of the body row uniformly — through
        // the UTF-8 decoder states — so the chunk test treats any
        // high byte as an exit and the byte walk steps the decode;
        // ASCII stretches still skip.
        assert!(r.high_exits);

        let word = Re::not_set([
            '<', '>', '/', '&', '=', '"', '\'', ' ', '\t', '\n', '\r',
        ])
        .plus();
        assert!(
            facts_of(vec![word]).runs[0].is_none(),
            "10 ASCII exits must not qualify as a run (needle cap)"
        );

        let id = Re::set('a'..='z').plus();
        assert!(
            facts_of(vec![id]).runs[0].is_none(),
            "a compact class is not the run shape (measured, rejected)"
        );
    }
}
