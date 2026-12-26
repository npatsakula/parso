//! LR(1) promotion engine for the CFG layer.
//!
//! When a grammar is conflict-free under canonical LR(1), parsing is a
//! table-driven O(n) loop instead of the cubic span-forest. Promotion is
//! *sound-only*: failure just falls back — LR(1)-conflict-free implies
//! unambiguous, so on any grammar where the tables build, every parse is
//! unique and identical to what the forest returns.
//!
//! Whether a grammar is LR(1) is decided on the canonical states. The
//! tables kept are fewer: states of one core, the same items but for
//! their lookaheads, are made one wherever that brings no conflict, as
//! LALR(1) has them where the grammar is LALR(1) and short of it where
//! not. Such tables take the same inputs to the same trees. What they
//! lose is a state's row saying what could stand there: a merged state
//! may reduce on a token that cannot follow and refuse it a step later,
//! at the same token. So an error is not read off a row: the input up
//! to it is walked again and each terminal asked whether the tables
//! would take it ([`Walk::expected`]), which is the canonical row.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::collections::BTreeSet;

use crate::cfg::{Ast, Checked, Sym, Tok};
use crate::tape::{Reduction, RuleShape, RuleSym};

/// Cap on automaton size; beyond this the grammar is simply not
/// LR-friendly enough and the forest engine takes over.
const STATE_LIMIT: usize = 8192;

/// A set of terminal columns, a bit each.
type Set = Vec<u64>;

/// A state as it is reached: (rule index, dot position) and the
/// lookaheads of each, in order.
type Kernel = Vec<((u32, u32), Set)>;

/// A terminal class: [`crate::cfg::Sym::Exact`]/[`crate::cfg::Sym::Payload`]
/// from the grammar, identified without knowing `convert` (classification
/// happens per token at parse time). The closed vocabulary of the
/// lexer↔parser bridge as well ([`crate::compat`]), one enum for both.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Term<Ex, Pn> {
    Exact(Ex),
    Payload(Pn),
}

impl<Ex: std::fmt::Display, Pn: std::fmt::Display> std::fmt::Display for Term<Ex, Pn> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Term::Exact(e) => write!(f, "'{e}'"),
            Term::Payload(p) => write!(f, "{p}"),
        }
    }
}

/// A terminal column of the tables: a terminal's number, or the
/// end-of-input's, one past the last terminal's.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Col(pub u32);

/// A nonterminal's number.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Nt(pub u32);

/// A rule's number, as a tape's reduction names it: [`crate::tape::Reduction`].
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RuleId(pub u16);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum LrSym {
    Term(u32),
    Nt(u32),
}

#[derive(Clone, Debug)]
pub(crate) struct LrRule<Pr> {
    pub lhs: u32,
    pub key: Option<Pr>,
    pub syms: Vec<LrSym>,
}

/// Why a grammar has no LR(1) tables.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal<Ex, Pn, Nt> {
    /// More states than the cap: this many were made.
    States(usize),
    /// One token does not decide.
    Conflict(Conflict<Ex, Pn, Nt>),
}

/// A place where the canonical construction has two things to do on
/// one token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict<Ex, Pn, Nt> {
    /// What is read from the start to where the two part.
    pub prefix: Vec<Sym<Ex, Pn, Nt>>,
    /// The token that does not decide.
    pub lookahead: ExpectedTerm<Ex, Pn>,
    pub moves: [Move<Ex, Pn, Nt>; 2],
}

/// One side of a [`Conflict`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Move<Ex, Pn, Nt> {
    /// Reading the token.
    Shift,
    /// Ending this production.
    Reduce { lhs: Nt, rhs: Vec<Sym<Ex, Pn, Nt>> },
    /// Ending the input.
    Accept,
}

/// One action-table cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Shift(u32),
    Reduce(u32),
    Accept,
    Error,
}

/// LR(1) parse tables for a grammar, with states merged by core where
/// that adds no conflict. Built by [`Lr::try_compile`] or
/// [`Lr::compile`]; [`Lr::parse_cols`] parses with them.
#[derive(Debug)]
pub struct Lr<Ex, Pn, Pr, Nd> {
    terms: Vec<Term<Ex, Pn>>,
    rules: Vec<LrRule<Pr>>,
    node_of: Vec<Nd>,
    cols: usize,
    eof_col: u32,
    actions: Vec<Action>,
    gotos: Vec<Option<u32>>,
    initial: u32,
}

/// A read-only view of the tables. Rule and state numbers are this
/// `Lr`'s own: they depend on the grammar's type parameters through their
/// ordering, so don't mix numbers across instantiations.
pub struct LrPlan<'a, Ex, Pn, Pr, Nd> {
    lr: &'a Lr<Ex, Pn, Pr, Nd>,
}

impl<Ex: Clone, Pn: Clone, Pr, Nd> LrPlan<'_, Ex, Pn, Pr, Nd> {
    pub fn states(&self) -> usize {
        self.lr.actions.len() / self.lr.cols
    }

    pub fn initial(&self) -> u32 {
        self.lr.initial
    }

    /// Column count, the end-of-input column included.
    pub fn cols(&self) -> usize {
        self.lr.cols
    }

    pub fn nonterminals(&self) -> usize {
        self.lr.node_of.len()
    }

    /// What a column accepts, which is what an error reports for it.
    pub fn term(&self, col: Col) -> ExpectedTerm<Ex, Pn> {
        if col.0 == self.lr.eof_col {
            return ExpectedTerm::Eof;
        }
        ExpectedTerm::Term(self.lr.terms[col.0 as usize].clone())
    }

    pub fn action(&self, state: usize, col: Col) -> Action {
        self.lr.actions[state * self.lr.cols + col.0 as usize]
    }

    pub fn goto(&self, state: usize, nt: Nt) -> Option<u32> {
        self.lr.gotos[state * self.lr.node_of.len() + nt.0 as usize]
    }

    pub fn rules(&self) -> usize {
        self.lr.rules.len()
    }

    pub fn rule_lhs(&self, rule: RuleId) -> Nt {
        Nt(self.lr.rules[rule.0 as usize].lhs)
    }

    pub fn rule_len(&self, rule: RuleId) -> usize {
        self.lr.rules[rule.0 as usize].syms.len()
    }

    pub fn rule_prod(&self, rule: RuleId) -> Option<&Pr> {
        self.lr.rules[rule.0 as usize].key.as_ref()
    }

    pub fn node(&self, nt: Nt) -> &Nd {
        &self.lr.node_of[nt.0 as usize]
    }

    /// A rule's symbols, as [`crate::tape::Tree::fold`] needs them.
    pub fn rule_syms(&self, rule: RuleId) -> Vec<RuleSym> {
        self.lr.rules[rule.0 as usize]
            .syms
            .iter()
            .map(|s| match s {
                LrSym::Nt(_) => RuleSym::Nt,
                LrSym::Term(t) => match self.lr.terms[*t as usize] {
                    Term::Exact(_) => RuleSym::Exact,
                    Term::Payload(_) => RuleSym::Payload,
                },
            })
            .collect()
    }

    /// The start nonterminal: what the augmented start rule is of.
    pub fn start(&self) -> Nt {
        match self.lr.rules[0].syms[..] {
            [LrSym::Nt(nt), ..] => Nt(nt),
            _ => unreachable!("the augmented start is the start rule"),
        }
    }

    /// Whether the rule is the augmented start, which is never reduced.
    pub fn rule_is_start(&self, rule: RuleId) -> bool {
        rule.0 == 0
    }

    /// The tables packed by rows: a state is its row of actions, low,
    /// and its row of gotos, from bit 16, each row there once — the
    /// states of canonical LR(1) differing in what they reduce on and
    /// little else. A state is then nothing but its two rows, and the
    /// walk keeps those and no number of it: an action or a goto says
    /// the rows of the state it leads to, the stack holds a state's row
    /// of gotos, which is all a reduction asks of what is under it, and
    /// an error is said by the row of actions it stopped in. So a step
    /// is two loads one after the other, the action and the goto, where
    /// a state's number would be looked up for its rows each time.
    ///
    /// `None` where a cell has no bits for the tables: more rows than
    /// fourteen bits, a rule longer than six of them, or more
    /// nonterminals or rules than a cell has bits for.
    pub fn rows(&self) -> Option<PackedRows> {
        let (states, cols, nts) = (self.states(), self.cols(), self.lr.node_of.len());
        fn rows(states: usize, width: usize, cell: &dyn Fn(usize, usize) -> u32) -> (Vec<u32>, Vec<usize>) {
            let mut seen: std::collections::BTreeMap<Vec<u32>, u32> = std::collections::BTreeMap::new();
            let (mut of_state, mut first) = (Vec::new(), Vec::new());
            for s in 0..states {
                let row: Vec<u32> = (0..width).map(|c| cell(s, c)).collect();
                let next = seen.len() as u32;
                let at = *seen.entry(row).or_insert_with(|| {
                    first.push(s);
                    next
                });
                of_state.push(at);
            }
            (of_state, first)
        }
        // The rows by what a cell is of: its kind and where it leads, the
        // rows it leads to filled in once both are numbered.
        let (action_row, action_first) = rows(states, cols, &|s, c| match self.action(s, Col(c as u32)) {
            Action::Error => 0,
            Action::Shift(next) => 1 | (next << 2),
            Action::Reduce(r) => 2 | (r << 2),
            Action::Accept => 3,
        });
        let (goto_row, goto_first) = rows(states, nts, &|s, nt| self.goto(s, Nt(nt as u32)).unwrap_or(u32::MAX));
        let longest = (0..self.rules()).map(|r| self.rule_len(RuleId(r as u16))).max().unwrap_or(0);
        if action_first.len() >= 1 << 14 || goto_first.len() >= 1 << 14 || longest >= 1 << 6 || nts >= 1 << 10 || self.rules() >= 1 << 14 {
            return None;
        }
        // Both rows of a state in one word: actions low, gotos high.
        let both = |state: u32| action_row[state as usize] | (goto_row[state as usize] << 16);
        let actions: Vec<u32> = action_first
            .iter()
            .flat_map(|&s| (0..cols).map(move |c| (s, c)))
            .map(|(s, c)| match self.action(s, Col(c as u32)) {
                Action::Error => 0,
                // Two bits of kind, then fourteen for each row.
                Action::Shift(next) => 1 | (action_row[next as usize] << 2) | (goto_row[next as usize] << 16),
                // Two bits of kind, the rule, how long it is, and whose it is.
                Action::Reduce(r) => {
                    let rule = RuleId(r as u16);
                    let lhs = if self.rule_is_start(rule) { 0 } else { self.rule_lhs(rule).0 };
                    2 | (r << 2) | ((self.rule_len(rule) as u32) << 16) | (lhs << 22)
                }
                Action::Accept => 3,
            })
            .collect();
        let gotos: Vec<u32> = goto_first
            .iter()
            .flat_map(|&s| (0..nts).map(move |nt| (s, nt)))
            .map(|(s, nt)| self.goto(s, Nt(nt as u32)).map_or(u32::MAX, both))
            .collect();
        Some(PackedRows { actions, gotos, initial: both(self.initial()), action_rows: action_first.len(), goto_rows: goto_first.len() })
    }
}

impl<Ex: Clone + std::fmt::Debug, Pn: Clone + std::fmt::Debug, Pr, Nd> LrPlan<'_, Ex, Pn, Pr, Nd> {
    /// A column as the dump writes it: the term said as the enum's own
/// Debug had it before one terminal enum folded into `ExpectedTerm` —
/// what the goldens were made of, so a table that did not move does not
/// move its golden.
    fn said(&self, col: Col) -> String {
        match self.term(col) {
            ExpectedTerm::Term(Term::Exact(e)) => format!("Exact({e:?})"),
            ExpectedTerm::Term(Term::Payload(p)) => format!("Payload({p:?})"),
            ExpectedTerm::Eof => "Eof".to_string(),
        }
    }

    /// One line per state, for `PARSO_DUMP=plan` and the goldens.
    pub fn dump(&self) -> String {
        use std::fmt::Write;
        let mut out = format!(
            "lr: {} states, {} rules, {} cols\n",
            self.states(),
            self.rules(),
            self.cols()
        );
        for s in 0..self.states() {
            write!(out, "{s}:").unwrap();
            for c in 0..self.cols() {
                match self.action(s, Col(c as u32)) {
                    Action::Error => {}
                    Action::Shift(n) => write!(out, " {}=s{n}", self.said(Col(c as u32))).unwrap(),
                    Action::Reduce(r) => write!(out, " {}=r{}", self.said(Col(c as u32)), r).unwrap(),
                    Action::Accept => write!(out, " {}=acc", self.said(Col(c as u32))).unwrap(),
                }
            }
            out.push('\n');
        }
        out
    }
}

impl<'a, Ex: Clone, Pn: Clone, Pr, Nd> LrPlan<'a, Ex, Pn, Pr, Nd> {
    /// The rule shapes a fold needs, borrowed from the tables. `syms`
    /// holds the storage, one `Vec` per rule: build it with
    /// [`LrPlan::rule_syms`].
    pub fn shapes<'s>(&self, syms: &'s [Vec<RuleSym>]) -> Vec<RuleShape<'s, Nd, Pr>>
    where
        'a: 's,
    {
        let lr: &'a Lr<Ex, Pn, Pr, Nd> = self.lr;
        lr.rules
            .iter()
            .zip(syms)
            .map(|(r, s)| RuleShape {
                node: if (r.lhs as usize) < lr.node_of.len() {
                    &lr.node_of[r.lhs as usize]
                } else {
                    // The augmented start has a synthetic left side and
                    // is never reduced, so its node is never read.
                    &lr.node_of[0]
                },
                prod: r.key.as_ref(),
                syms: s,
            })
            .collect()
    }
}

/// A terminal the parser could have accepted where it failed: one the
/// grammar names, or the end of the input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExpectedTerm<Ex, Pn> {
    Term(Term<Ex, Pn>),
    Eof,
}

/// LR(1) parse failure. `pos` is the offending token index —
/// `tokens.len()` when the input ended before the grammar was
/// satisfied — and `expected` is the exact set of continuations the
/// grammar admits there, read straight off the action-table row.
/// Free: no extra analysis, the table already knows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError<Ex, Pn> {
    pub pos: usize,
    pub expected: Vec<ExpectedTerm<Ex, Pn>>,
}

/// A rule in progress where a parse was refused: its nonterminal, the
/// token it started at, and the rule of it the parse was finished by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    pub nt: usize,
    pub pos: usize,
    pub rule: usize,
}

impl<Ex: std::fmt::Debug, Pn: std::fmt::Debug> std::fmt::Display for ParseError<Ex, Pn> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "parse error at token {}: expected ", self.pos)?;
        let parts: Vec<String> = self
            .expected
            .iter()
            .map(|t| match t {
                ExpectedTerm::Term(Term::Exact(e)) => format!("{e:?}"),
                ExpectedTerm::Term(Term::Payload(p)) => format!("{p:?}"),
                ExpectedTerm::Eof => "end of input".to_string(),
            })
            .collect();
        for (i, part) in parts.iter().enumerate() {
            if i > 0 {
                if i + 1 == parts.len() {
                    f.write_str(" or ")?;
                } else {
                    f.write_str(", ")?;
                }
            }
            f.write_str(part)?;
        }
        Ok(())
    }
}

impl<Ex: std::fmt::Debug, Pn: std::fmt::Debug> std::error::Error for ParseError<Ex, Pn> {}

/// Whether an error names a nonterminal of this name: a rule as
/// written, `expr`, or a tier of its precedence, `expr$lvl2`, which is
/// named as its rule; not a helper the grammar made of a `*`, `?` or
/// group, `expr$rep3`.
pub fn said_rule(name: &str) -> bool {
    name.split_once('$').is_none_or(|(_, tier)| tier.starts_with("lvl"))
}

/// The rule a nonterminal is of, by its name: a nonterminal a grammar
/// made of a rule, a tier or a helper, is named `rule$what`, as
/// `parso-dsl` lowers one, and is said as the rule.
pub fn rule_of(name: &str) -> &str {
    name.split_once('$').map_or(name, |(rule, _)| rule)
}

/// Whether the outermost frame, of the nonterminal `name` from the token
/// `pos`, is the input as a whole, which an error leaves unsaid: of the
/// start rule `start`, or a tier of it, from the first token.
pub fn whole(name: &str, pos: usize, start: &str) -> bool {
    pos == 0 && rule_of(name) == rule_of(start)
}

/// One step of tables, as [`Walk`] reads it: `S` is whatever names a
/// state.
#[derive(Clone, Copy, Debug)]
pub enum Step<S> {
    Shift(S),
    /// The rule reduced, how many states come off, and the nonterminal
    /// gone on by.
    Reduce { rule: RuleId, len: usize, nt: Nt },
    Accept,
    Error,
}

/// The hashing of the small keys a walk for an error keeps, a word at a
/// time (FxHash): the default's is the most of what the walk costs.
type Fx = std::hash::BuildHasherDefault<FxHasher>;

#[derive(Default)]
struct FxHasher(u64);

impl std::hash::Hasher for FxHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        bytes.iter().for_each(|&b| self.write_u64(b.into()));
    }

    fn write_u32(&mut self, n: u32) {
        self.write_u64(n.into());
    }

    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }

    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0.rotate_left(5) ^ n).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

/// What an error says, found by [`Walk::explain`]: the columns that
/// could have stood where it is, the rules said in place of some of
/// them, each with the columns it covers, and the rules in progress,
/// innermost first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Explained {
    pub expected: Vec<usize>,
    pub rules: Vec<(usize, Vec<usize>)>,
    pub frames: Vec<Frame>,
}

/// LR tables as a walk needs them, for what an error says.
pub trait Walk {
    type State: Copy + Eq + std::hash::Hash;
    fn initial(&self) -> Self::State;
    fn step(&self, state: Self::State, col: usize) -> Step<Self::State>;
    /// The state reached by `nt` over `under`.
    fn goto(&self, under: Self::State, nt: usize) -> Self::State;
    /// Whether `under` goes on by `nt`: whether `nt` can stand there.
    fn goes(&self, under: Self::State, nt: usize) -> bool;

    /// The columns the tables take after the first `pos` tokens, whose
    /// columns `col` gives, in order: what could have stood at `pos`.
    /// The tokens before `pos` must be ones the tables take.
    ///
    /// The tokens are walked again, a parse not having kept the stack
    /// it had when it first looked at the one it refused, and from there
    /// each column is tried: it is taken if the reductions it sets off
    /// end in its shift.
    fn expected(&self, cols: usize, pos: usize, col: impl Fn(usize) -> usize) -> Vec<usize> {
        match self.replay(pos, col) {
            Some(stack) => self.expected_over(cols, &stack.iter().map(|e| e.0).collect::<Vec<_>>()),
            None => Vec::new(),
        }
    }

    /// The states after the first `pos` tokens, whose columns `col`
    /// gives, have been shifted, each with the token its symbol starts
    /// at; `None` if the tables refuse one.
    fn replay(&self, pos: usize, col: impl Fn(usize) -> usize) -> Option<Vec<(Self::State, usize)>> {
        let mut stack = vec![(self.initial(), 0usize)];
        for i in 0..pos {
            let c = col(i);
            loop {
                let top = stack.last().expect("a state").0;
                match self.step(top, c) {
                    Step::Shift(next) => {
                        stack.push((next, i));
                        break;
                    }
                    Step::Reduce { len, nt, .. } => {
                        let start = if len == 0 { i } else { stack[stack.len() - len].1 };
                        stack.truncate(stack.len() - len);
                        stack.push((self.goto(stack.last().expect("a state").0, nt.0 as usize), start));
                    }
                    Step::Accept | Step::Error => return None,
                }
            }
        }
        Some(stack)
    }

    /// Where `col` comes to by the reductions it sets off over `stack`,
    /// which is left as it is: they take it down to `stack[..left]` and
    /// put `above` on that. Returned are the step it ends in, a shift,
    /// the end or a refusal, the state on top that steps so, and `left`.
    fn settle(&self, stack: &[Self::State], above: &mut Vec<Self::State>, col: usize) -> (Step<Self::State>, Self::State, usize) {
        let mut left = stack.len();
        above.clear();
        loop {
            let top = *above.last().unwrap_or(&stack[left - 1]);
            match self.step(top, col) {
                Step::Reduce { len, nt, .. } => {
                    let off = len.min(above.len());
                    above.truncate(above.len() - off);
                    left -= len - off;
                    let under = *above.last().unwrap_or(&stack[left - 1]);
                    above.push(self.goto(under, nt.0 as usize));
                }
                end => return (end, top, left),
            }
        }
    }

    /// What an error at `pos` says, of one walk of the tokens before it,
    /// whose columns `col` gives: the columns that could have stood
    /// there ([`Walk::expected`]), the rules said in place of some of
    /// them ([`Walk::expected_rules`], by `first` and `rank`) and the
    /// rules in progress ([`Walk::frames`]); `None` if the tables refuse
    /// a token before `pos`. Cold: asked only where an error is said.
    fn explain<F: AsRef<[u16]>>(&self, cols: usize, pos: usize, col: impl Fn(usize) -> usize, first: &[F], rank: &[u16]) -> Option<Explained> {
        let stack = self.replay(pos, col)?;
        let states: Vec<Self::State> = stack.iter().map(|e| e.0).collect();
        let expected = self.expected_over(cols, &states);
        let rules = self.expected_rules(&states, &expected, first, rank);
        Some(Explained { frames: self.frames(cols, &stack), expected, rules })
    }

    /// Of the columns `expected` that could stand over `stack`, those a
    /// rule stands for, each rule with the columns it covers: what an
    /// error names as `expr` and not as its tokens.
    ///
    /// A column is followed through the reductions it sets off to the
    /// state that shifts it. There a rule can stand if the state goes
    /// on by it, and it is said for its tokens if `first[rule]`, the
    /// columns it can begin with, two or more, are all columns that
    /// state shifts of `expected`. Of rules that cover the same, the
    /// one of most columns, then of least `rank` (the outermost by
    /// left corners) is said; a `rank` of `u16::MAX` is a rule never
    /// said, a helper the grammar made.
    fn expected_rules<F: AsRef<[u16]>>(&self, stack: &[Self::State], expected: &[usize], first: &[F], rank: &[u16]) -> Vec<(usize, Vec<usize>)> {
        // The state each column is shifted in, and the columns of each.
        let mut shifted_in: Vec<(Self::State, Vec<usize>)> = Vec::new();
        let mut above = Vec::new();
        for &c in expected {
            if let (Step::Shift(_), at, _) = self.settle(stack, &mut above, c) {
                match shifted_in.iter_mut().find(|(s, _)| *s == at) {
                    Some((_, cs)) => cs.push(c),
                    None => shifted_in.push((at, vec![c])),
                }
            }
        }
        let mut said = Vec::new();
        for (state, shifted) in shifted_in {
            let mut can: Vec<usize> = (0..first.len())
                .filter(|&nt| rank[nt] != u16::MAX && first[nt].as_ref().len() >= 2 && self.goes(state, nt))
                .filter(|&nt| first[nt].as_ref().iter().all(|&c| shifted.contains(&(c as usize))))
                .collect();
            can.sort_by_key(|&nt| (std::cmp::Reverse(first[nt].as_ref().len()), rank[nt], nt));
            let mut covered: Vec<usize> = Vec::new();
            for nt in can {
                let cs: Vec<usize> = first[nt].as_ref().iter().map(|&c| c as usize).collect();
                if cs.iter().any(|c| !covered.contains(c)) {
                    covered.extend(&cs);
                    said.push((nt, cs));
                }
            }
        }
        said
    }

    /// The rules in progress over `stack`, as [`Walk::replay`] leaves
    /// it, innermost first, each with the token it started at: what an
    /// error says it was parsing.
    ///
    /// The tables keep no items, so the parse is finished instead: the
    /// shortest way on to an accept, by fewest tokens shifted, found
    /// breadth first over the tables alone: a state that reduces alike
    /// whatever comes is reduced at once, and of two ways as deep into
    /// the stack as it was, as high above it and in the same state, the
    /// first is kept, for every way can be finished and the first is the
    /// shorter (16384 ways at most, else none is said). A column that
    /// the tables refuse once its reductions are made, or that leads to
    /// a way kept already, is passed by before its way is copied. Each
    /// reduction on that way of two symbols or more that takes in tokens
    /// both from before the error and from the way on is a rule those
    /// were in and had not finished.
    fn frames(&self, cols: usize, stack: &[(Self::State, usize)]) -> Vec<Frame> {
        // A way on: how much of the stack as it was is `left`, the states
        // above it, and the frames so far. Each state above says whether
        // it holds a token of the way on, and where it starts if it holds
        // one from before the error (a rule made again of those holds no
        // new token, and starts where they did). The frames are a chain in
        // `said`, each its frame and the one before, shared by the ways
        // that go on from it.
        #[derive(Clone)]
        struct Way<S> {
            left: usize,
            above: Vec<(S, bool, Option<usize>)>,
            frames: Option<usize>,
        }
        let said = std::cell::RefCell::new(Vec::<(Frame, Option<usize>)>::new());
        let reduce = |way: &mut Way<Self::State>, len: usize, nt: Nt, rule: RuleId| {
            let off = len.min(way.above.len());
            let cut = way.above.len() - off;
            let fresh = way.above[cut..].iter().any(|e| e.1);
            let start = if len > off {
                way.left -= len - off;
                Some(stack[way.left].1)
            } else {
                way.above.get(cut).and_then(|e| e.2)
            };
            way.above.truncate(cut);
            // A rule of old symbols and new is one the input was in and
            // had not finished; a rule of one symbol is only its child.
            if let (true, Some(at), true) = (fresh, start, len > 1) {
                let mut said = said.borrow_mut();
                if way.frames.is_none_or(|last| (said[last].0.nt, said[last].0.pos) != (nt.0 as usize, at)) {
                    said.push((Frame { nt: nt.0 as usize, pos: at, rule: rule.0 as usize }, way.frames));
                    way.frames = Some(said.len() - 1);
                }
            }
            let under = way.above.last().map_or(stack[way.left - 1].0, |e| e.0);
            way.above.push((self.goto(under, nt.0 as usize), fresh, start));
        };
        let top = |way: &Way<Self::State>| way.above.last().map_or(stack[way.left - 1].0, |e| e.0);
        // Of a state, the one reduction it makes whatever comes, if it is
        // so, and the columns it does not refuse; each found once.
        let mut known: std::collections::HashMap<Self::State, (Option<(usize, Nt, RuleId)>, std::rc::Rc<[usize]>), Fx> = Default::default();
        let mut of = |state: Self::State| {
            known
                .entry(state)
                .or_insert_with(|| {
                    let (mut one, mut many, mut live) = (None, false, Vec::new());
                    for c in 0..cols {
                        match self.step(state, c) {
                            Step::Error => continue,
                            Step::Reduce { len, nt, rule } if one.is_none_or(|(l, n, _)| (l, n) == (len, nt)) => {
                                one = one.or(Some((len, nt, rule)))
                            }
                            _ => many = true,
                        }
                        live.push(c);
                    }
                    (if many { None } else { one }, live.into())
                })
                .clone()
        };
        let unwind = |mut at: Option<usize>| {
            let said = said.borrow();
            let mut out = Vec::new();
            while let Some(i) = at {
                out.push(said[i].0);
                at = said[i].1;
            }
            out.reverse();
            out
        };
        const MOST: usize = 1 << 14;
        let mut seen: std::collections::HashSet<_, Fx> = [(stack.len(), 0, stack[stack.len() - 1].0)].into_iter().collect();
        let mut queue = std::collections::VecDeque::from([Way { left: stack.len(), above: Vec::new(), frames: None }]);
        // A way's states as one stack, and a column's reductions over it,
        // its shift and the reductions that follow it: what tells a column
        // refused, or its way one kept already, before the way is copied.
        let (mut states, mut over) = (Vec::new(), Vec::new());
        while let Some(from) = queue.pop_front() {
            states.clear();
            states.extend(stack[..from.left].iter().map(|e| e.0).chain(from.above.iter().map(|e| e.0)));
            for &c in of(top(&from)).1.iter() {
                match self.settle(&states, &mut over, c) {
                    (Step::Error, ..) => continue,
                    (Step::Shift(next), _, mut left) => {
                        over.push(next);
                        while let (Some((len, nt, _)), _) = of(*over.last().expect("a state")) {
                            let off = len.min(over.len());
                            over.truncate(over.len() - off);
                            left -= len - off;
                            let under = *over.last().unwrap_or(&states[left - 1]);
                            over.push(self.goto(under, nt.0 as usize));
                        }
                        let kept = left.min(from.left);
                        if seen.len() >= MOST || seen.contains(&(kept, left - kept + over.len(), *over.last().expect("a state"))) {
                            continue;
                        }
                    }
                    _ => {}
                }
                let mut way = from.clone();
                loop {
                    match self.step(top(&way), c) {
                        Step::Accept => return unwind(way.frames),
                        Step::Error => break,
                        Step::Reduce { len, nt, rule } => reduce(&mut way, len, nt, rule),
                        Step::Shift(next) => {
                            way.above.push((next, true, None));
                            while let (Some((len, nt, rule)), _) = of(top(&way)) {
                                reduce(&mut way, len, nt, rule);
                            }
                            let key = (way.left, way.above.len(), top(&way));
                            if seen.len() < MOST && seen.insert(key) {
                                queue.push_back(way);
                            }
                            break;
                        }
                    }
                }
            }
        }
        Vec::new()
    }

    /// The columns the tables take with `stack` the states a parse has
    /// once it has shifted a token, before it looks at the next: what
    /// [`Walk::expected`] asks after its replay, for a caller that has
    /// the stack.
    fn expected_over(&self, cols: usize, stack: &[Self::State]) -> Vec<usize> {
        let mut above = Vec::new();
        (0..cols).filter(|&c| matches!(self.settle(stack, &mut above, c).0, Step::Shift(_) | Step::Accept)).collect()
    }
}

impl<Ex, Pn, Pr, Nd> Walk for Lr<Ex, Pn, Pr, Nd> {
    type State = u32;

    fn initial(&self) -> u32 {
        self.initial
    }

    fn step(&self, state: u32, col: usize) -> Step<u32> {
        match self.actions[state as usize * self.cols + col] {
            Action::Shift(next) => Step::Shift(next),
            Action::Reduce(r) => {
                let rule = &self.rules[r as usize];
                Step::Reduce { rule: RuleId(r as u16), len: rule.syms.len(), nt: Nt(rule.lhs) }
            }
            Action::Accept => Step::Accept,
            Action::Error => Step::Error,
        }
    }

    fn goto(&self, under: u32, nt: usize) -> u32 {
        self.gotos[under as usize * self.node_of.len() + nt].expect("goto exists for reachable reduction")
    }

    fn goes(&self, under: u32, nt: usize) -> bool {
        self.gotos[under as usize * self.node_of.len() + nt].is_some()
    }
}

/// The tables as `grammar!` writes them out: a state is its row of
/// actions, low, and its row of gotos, from bit 16, each row there
/// once. A cell of `actions` is its kind in two bits, nothing, a shift,
/// a reduction, the end; a shift then has the state it leads to, and a
/// reduction its rule, from bit 16 how long it is and from bit 22 the
/// nonterminal. A cell of `gotos` is a state.
///
/// Built by [`LrPlan::rows`] and [`Rows::baked`]; the fields are the
/// rows' and no one else's.
#[derive(Clone, Copy)]
pub struct Rows<'a> {
    actions: &'a [u32],
    gotos: &'a [u32],
    cols: usize,
    nts: usize,
    initial: u32,
}

impl Rows<'_> {
    pub(crate) const ROW: u32 = 0x3FFF;

    /// A shift's cell or a state, as the two rows.
    #[inline(always)]
    pub(crate) fn state(cell: u32) -> u32 {
        (cell >> 2) & Self::ROW | (cell >> 16) << 16
    }

    /// The columns, the end-of-input's the last.
    pub(crate) fn cols(&self) -> usize {
        self.cols
    }
}

impl Rows<'static> {
    /// The tables of what was written out: the rows as statics and the
    /// word of the state they start in, as [`LrPlan::rows`] packed
    /// them. The rows' widths are their lengths over their counts —
    /// every row is as wide as the table — so the numbers the macro
    /// wrote beside the rows are all it needs to say.
    pub const fn baked(actions: &'static [u32], gotos: &'static [u32], initial: u32, action_rows: usize, goto_rows: usize) -> Self {
        Rows { actions, gotos, cols: actions.len() / action_rows, nts: gotos.len() / goto_rows, initial }
    }
}

/// The tables as `grammar!` writes them out, owned: each distinct row
/// of actions and of gotos once, and the word of the state they start
/// in. What [`LrPlan::rows`] packs and [`Rows::baked`] reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackedRows {
    pub actions: Vec<u32>,
    pub gotos: Vec<u32>,
    pub initial: u32,
    /// How many rows of actions there are, each `cols` wide.
    pub action_rows: usize,
    /// How many rows of gotos there are, each `nts` wide.
    pub goto_rows: usize,
}

impl Walk for Rows<'_> {
    type State = u32;

    fn initial(&self) -> u32 {
        self.initial
    }

    fn step(&self, state: u32, col: usize) -> Step<u32> {
        let cell = self.actions[(state & Self::ROW) as usize * self.cols + col];
        match cell & 3 {
            1 => Step::Shift(Self::state(cell)),
            2 => Step::Reduce { rule: RuleId(((cell >> 2) & Self::ROW) as u16), len: ((cell >> 16) & 0x3F) as usize, nt: Nt(cell >> 22) },
            3 => Step::Accept,
            _ => Step::Error,
        }
    }

    fn goto(&self, under: u32, nt: usize) -> u32 {
        self.gotos[(under >> 16) as usize * self.nts + nt]
    }

    fn goes(&self, under: u32, nt: usize) -> bool {
        self.gotos[(under >> 16) as usize * self.nts + nt] != u32::MAX
    }
}

/// A grammar lowered to dense indices, with its nullable and FIRST
/// facts — what both the LR(1) tables and the noncanonical unambiguity
/// test ([`crate::nu`]) walk. `start` is the start nonterminal's
/// index, what rule 0's one symbol is.
pub(crate) struct Lowered<Ex, Pn, Pr> {
    pub terms: Vec<Term<Ex, Pn>>,
    /// Rule 0 is the augmented start rule.
    pub rules: Vec<LrRule<Pr>>,
    pub n_nts: usize,
    /// The start nonterminal's index among `n_nts`.
    pub start: u32,
    /// The end-of-input column, one past the last terminal.
    pub eof_col: u32,
    pub nullable: Vec<bool>,
    pub first: Vec<BTreeSet<u32>>,
}

/// Of each of `nts` nonterminals, whether it can be empty and the
/// columns it can begin with, by `rules`.
fn nullable_first<Pr>(rules: &[LrRule<Pr>], nts: usize) -> (Vec<bool>, Vec<BTreeSet<u32>>) {
    let mut nullable = vec![false; nts];
    let mut first: Vec<BTreeSet<u32>> = vec![BTreeSet::new(); nts];
    let mut changed = true;
    while changed {
        changed = false;
        for rule in rules {
            let lhs = rule.lhs as usize;
            let mut all = true;
            for sym in &rule.syms {
                match *sym {
                    LrSym::Term(t) => {
                        changed |= first[lhs].insert(t);
                        all = false;
                    }
                    LrSym::Nt(n) if n as usize == lhs => all = nullable[lhs],
                    LrSym::Nt(n) => {
                        let [to, from] = first.get_disjoint_mut([lhs, n as usize]).expect("two nonterminals");
                        let before = to.len();
                        to.extend(from.iter().copied());
                        changed |= to.len() != before;
                        all = nullable[n as usize];
                    }
                }
                if !all {
                    break;
                }
            }
            if all && !nullable[lhs] {
                nullable[lhs] = true;
                changed = true;
            }
        }
    }
    (nullable, first)
}

impl<Ex, Pn, Pr> Lowered<Ex, Pn, Pr> {
    /// The columns `syms` can begin with, and whether they can be empty.
    pub(crate) fn first_of(&self, syms: &[LrSym]) -> (BTreeSet<u32>, bool) {
        let mut out = BTreeSet::new();
        for sym in syms {
            match *sym {
                LrSym::Term(t) => {
                    out.insert(t);
                    return (out, false);
                }
                LrSym::Nt(n) => {
                    out.extend(self.first[n as usize].iter().copied());
                    if !self.nullable[n as usize] {
                        return (out, false);
                    }
                }
            }
        }
        (out, true)
    }
}

pub(crate) fn lower<Ex, Pn, Nt, Pr, Nd>(
    checked: &Checked<'_, Ex, Pn, Nt, Pr, Nd>,
) -> Lowered<Ex, Pn, Pr>
where
    Ex: Ord + Clone,
    Pn: Ord + Clone,
    Nt: Ord + Clone,
    Pr: Ord + Clone,
    Nd: Ord + Clone,
{
    let (grammar, start) = (checked.grammar(), checked.start());
    // Nonterminal indices, sorted for determinism.
    let nts: Vec<Nt> = grammar.all_nts().into_iter().cloned().collect();
    let nt_idx: BTreeMap<&Nt, u32> = nts
        .iter()
        .enumerate()
        .map(|(i, nt)| (nt, i as u32))
        .collect();
    let n_nts = nts.len();

    // Terminal classes occurring in the grammar.
    let mut term_set: BTreeSet<Term<Ex, Pn>> = BTreeSet::new();
    for syms in grammar
        .nodes
        .values()
        .flat_map(|nts_of_node| nts_of_node.values())
        .flat_map(|prods| prods.values())
    {
        for sym in syms {
            match sym {
                Sym::Exact(e) => {
                    term_set.insert(Term::Exact(e.clone()));
                }
                Sym::Payload(p) => {
                    term_set.insert(Term::Payload(p.clone()));
                }
                Sym::NonTerm(_) => {}
            }
        }
    }
    let terms: Vec<Term<Ex, Pn>> = term_set.into_iter().collect();
    let term_idx: BTreeMap<&Term<Ex, Pn>, u32> = terms
        .iter()
        .enumerate()
        .map(|(i, t)| (t, i as u32))
        .collect();
    let eof_col = terms.len() as u32;

    // Rules. Rule 0 is the augmented start rule; its reduction is
    // reported as `Accept`, never taken as a normal reduce.
    let start = nt_idx[start];
    let mut rules: Vec<LrRule<Pr>> = vec![LrRule {
        lhs: n_nts as u32,
        key: None,
        syms: vec![LrSym::Nt(start)],
    }];
    for (nt, prods) in grammar
        .nodes
        .values()
        .flat_map(|nts_of_node| nts_of_node.iter())
    {
        for (key, syms) in prods {
            let mapped = syms
                .iter()
                .map(|sym| match sym {
                    Sym::Exact(e) => LrSym::Term(term_idx[&Term::Exact(e.clone())]),
                    Sym::Payload(p) => LrSym::Term(term_idx[&Term::Payload(p.clone())]),
                    Sym::NonTerm(n) => LrSym::Nt(nt_idx[n]),
                })
                .collect();
            rules.push(LrRule {
                lhs: nt_idx[nt],
                key: key.clone(),
                syms: mapped,
            });
        }
    }

    let (nullable, first) = nullable_first(&rules[1..], n_nts);

    Lowered {
        terms,
        rules,
        n_nts,
        start,
        eof_col,
        nullable,
        first,
    }
}

impl<Ex, Pn, Pr, Nd> Lr<Ex, Pn, Pr, Nd>
where
    Ex: Ord + Clone,
    Pn: Ord + Clone,
    Pr: Ord + Clone,
    Nd: Ord + Clone,
{
    /// Builds LR(1) tables, or `None` on any conflict of the canonical
    /// construction or size blow-up (the caller falls back to the
    /// span-forest engine). The states are the canonical ones merged
    /// by core where that is free of conflict.
    pub fn try_compile<Nt: Ord + Clone>(checked: &Checked<'_, Ex, Pn, Nt, Pr, Nd>) -> Option<Lr<Ex, Pn, Pr, Nd>> {
        Self::compile(checked).ok().map(|(lr, _)| lr)
    }

    /// [`Lr::try_compile`]'s tables and the number of canonical states
    /// they are merged from, or [`Lr::diagnose`]'s refusal: the
    /// construction run once for all three.
    pub fn compile<Nt: Ord + Clone>(
        checked: &Checked<'_, Ex, Pn, Nt, Pr, Nd>,
    ) -> Result<(Lr<Ex, Pn, Pr, Nd>, usize), Refusal<Ex, Pn, Nt>> {
        let (mut lr, cores) = Self::canonical(checked)?;
        lr.merge(&cores);
        Ok((lr, cores.len()))
    }

    /// Why [`Lr::try_compile`] gives no tables, where it gives none:
    /// the conflict the construction stops at first, with what is read
    /// to reach it.
    pub fn diagnose<Nt: Ord + Clone>(checked: &Checked<'_, Ex, Pn, Nt, Pr, Nd>) -> Option<Refusal<Ex, Pn, Nt>> {
        Self::canonical(checked).err()
    }

    /// The canonical tables, a state an item set: what [`Lr::try_compile`]
    /// decides on and is held to.
    pub fn try_compile_canonical<Nt: Ord + Clone>(checked: &Checked<'_, Ex, Pn, Nt, Pr, Nd>) -> Option<Lr<Ex, Pn, Pr, Nd>> {
        Self::canonical(checked).ok().map(|(lr, _)| lr)
    }

    /// The tables over other names: the payload, production and node
    /// names mapped, every number and cell as it was. A handle holds
    /// its tables over owned names, of a grammar whose rows borrow.
    pub fn map_names<Pn2, Pr2, Nd2>(
        &self,
        pn: impl FnMut(&Pn) -> Pn2,
        pr: impl FnMut(&Pr) -> Pr2,
        mut nd: impl FnMut(&Nd) -> Nd2,
    ) -> Lr<Ex, Pn2, Pr2, Nd2>
    where
        Pn: Clone,
        Pr: Clone,
        Nd: Clone,
    {
        let Lr { terms, rules, node_of, cols, eof_col, actions, gotos, initial } = self;
        let mut map_pn = pn;
        let mut map_pr = pr;
        let terms: Vec<Term<Ex, Pn2>> = terms
            .iter()
            .map(|term| match term {
                Term::Exact(e) => Term::Exact(e.clone()),
                Term::Payload(p) => Term::Payload(map_pn(p)),
            })
            .collect();
        let rules: Vec<LrRule<Pr2>> = rules
            .iter()
            .map(|rule| LrRule { lhs: rule.lhs, key: rule.key.as_ref().map(&mut map_pr), syms: rule.syms.clone() })
            .collect();
        let node_of: Vec<Nd2> = node_of.iter().map(&mut nd).collect();
        Lr { terms, rules, node_of, cols: *cols, eof_col: *eof_col, actions: actions.clone(), gotos: gotos.clone(), initial: *initial }
    }
}

impl<'g, Ex, Pn, Nt, Pr, Nd> Checked<'g, Ex, Pn, Nt, Pr, Nd>
where
    Ex: Ord + Clone,
    Pn: Ord + Clone,
    Nt: Ord + Clone,
    Pr: Ord + Clone,
    Nd: Ord + Clone,
{
    /// The LR(1) tables, where the canonical construction gives them
    /// ([`Lr::try_compile`]): the states the canonical ones merged by
    /// core.
    pub fn lr(&self) -> Option<Lr<Ex, Pn, Pr, Nd>> {
        Lr::try_compile(self)
    }

    /// The canonical tables, a state an item set
    /// ([`Lr::try_compile_canonical`]): what [`Checked::lr`] decides
    /// on and is held to.
    pub fn lr_canonical(&self) -> Option<Lr<Ex, Pn, Pr, Nd>> {
        Lr::try_compile_canonical(self)
    }

    /// Why [`Checked::lr`] gives no tables, where it gives none
    /// ([`Lr::diagnose`]): the conflict the construction stops at
    /// first, with what is read to reach it.
    pub fn diagnose(&self) -> Option<Refusal<Ex, Pn, Nt>> {
        Lr::diagnose(self)
    }
}

impl<Ex, Pn, Pr, Nd> Lr<Ex, Pn, Pr, Nd>
where
    Ex: Ord + Clone,
    Pn: Ord + Clone,
    Pr: Ord + Clone,
    Nd: Ord + Clone,
{
    /// The canonical tables and each state's core, its items without
    /// their lookaheads.
    #[allow(clippy::type_complexity)]
    fn canonical<Nt: Ord + Clone>(
        checked: &Checked<'_, Ex, Pn, Nt, Pr, Nd>,
    ) -> Result<(Lr<Ex, Pn, Pr, Nd>, Vec<Vec<(u32, u32)>>), Refusal<Ex, Pn, Nt>> {
        let grammar = checked.grammar();
        let Lowered {
            terms,
            rules,
            n_nts,
            eof_col,
            nullable,
            first,
            ..
        } = lower(checked);
        // The nonterminals, each with its node, in the order the
        // indices number them (`all_nts` order: the names sorted).
        let mut with_node: Vec<(&Nt, &Nd)> = grammar
            .nodes
            .iter()
            .flat_map(|(nd, nts)| nts.keys().map(move |nt| (nt, nd)))
            .collect();
        with_node.sort_by_key(|(nt, _)| *nt);
        let node_of: Vec<Nd> = with_node.into_iter().map(|(_, nd)| nd.clone()).collect();
        let cols = terms.len() + 1;

        // States via BFS. A state is its kernel, the items it was
        // reached with, each with the set of its lookaheads: the rest of
        // its items follow from those, so two states are one when their
        // kernels are.
        let words = cols.div_ceil(64);
        let rules_of: Vec<Vec<u32>> = {
            let mut of = vec![Vec::new(); n_nts + 1];
            for (r, rule) in rules.iter().enumerate() {
                of[rule.lhs as usize].push(r as u32);
            }
            of
        };
        // What can begin the rest of a rule after the symbol at the dot,
        // and whether that rest can be nothing.
        let after: Vec<Vec<(Set, bool)>> = rules
            .iter()
            .map(|rule| {
                (0..rule.syms.len())
                    .map(|dot| {
                        let mut begins = vec![0u64; words];
                        let mut nothing = true;
                        for sym in &rule.syms[dot + 1..] {
                            match sym {
                                LrSym::Term(t) => {
                                    begins[*t as usize / 64] |= 1 << (t % 64);
                                    nothing = false;
                                }
                                LrSym::Nt(n) => {
                                    for t in &first[*n as usize] {
                                        begins[*t as usize / 64] |= 1 << (t % 64);
                                    }
                                    nothing = nullable[*n as usize];
                                }
                            }
                            if !nothing {
                                break;
                            }
                        }
                        (begins, nothing)
                    })
                    .collect()
            })
            .collect();
        let mut eof = vec![0u64; words];
        eof[eof_col as usize / 64] |= 1 << (eof_col % 64);
        let mut states: Vec<Kernel> = vec![vec![((0, 0), eof)]];
        // The state each was first reached from, and by which symbol.
        let mut reached: Vec<(u32, LrSym)> = vec![(0, LrSym::Nt(0))];
        // Said only where the construction stops: the two moves of
        // `state` on `la`, and the symbols read to it.
        let conflict = |reached: &[(u32, LrSym)], state: usize, la: usize, moves: [Action; 2]| {
            let nts: Vec<Nt> = grammar.all_nts().into_iter().cloned().collect();
            let sym = |sym: &LrSym| match sym {
                LrSym::Term(t) => match &terms[*t as usize] {
                    Term::Exact(e) => Sym::Exact(e.clone()),
                    Term::Payload(p) => Sym::Payload(p.clone()),
                },
                LrSym::Nt(n) => Sym::NonTerm(nts[*n as usize].clone()),
            };
            let mut prefix = Vec::new();
            let mut at = state;
            while at != 0 {
                let (from, by) = &reached[at];
                prefix.push(sym(by));
                at = *from as usize;
            }
            prefix.reverse();
            let lookahead = match terms.get(la) {
                Some(term) => ExpectedTerm::Term(term.clone()),
                None => ExpectedTerm::Eof,
            };
            let moves = moves.map(|action| match action {
                Action::Reduce(r) => {
                    let rule = &rules[r as usize];
                    Move::Reduce { lhs: nts[rule.lhs as usize].clone(), rhs: rule.syms.iter().map(sym).collect() }
                }
                Action::Accept => Move::Accept,
                _ => Move::Shift,
            });
            Refusal::Conflict(Conflict { prefix, lookahead, moves })
        };
        let mut state_idx: BTreeMap<Kernel, u32> = BTreeMap::from_iter([(states[0].clone(), 0u32)]);
        let mut action_rows: Vec<Vec<Action>> = Vec::new();
        let mut goto_rows: Vec<Vec<Option<u32>>> = Vec::new();
        let mut cursor = 0usize;
        // The items a kernel brings in, a rule at its start: its lookaheads.
        let mut begun: Vec<Set> = vec![vec![0u64; words]; rules.len()];
        let mut is_begun = vec![false; rules.len()];
        while cursor < states.len() {
            // A state costs the words its kernel and its rows hold, and
            // each step of its closure one, from an enclosing budget.
            if states.len() > STATE_LIMIT || !crate::re::spend((states[cursor].len() * (words + 2) + cols + n_nts) as u64) {
                return Err(Refusal::States(states.len()));
            }
            let mut touched: Vec<u32> = Vec::new();
            // An item before a nonterminal gives that one's rules what
            // can follow it; a rule given more gives on in turn.
            let mut work: Vec<(u32, u32, Set)> =
                states[cursor].iter().map(|((r, dot), set)| (*r, *dot, set.clone())).collect();
            while let Some((r, dot, set)) = work.pop() {
                crate::re::spend(1);
                let Some(LrSym::Nt(n)) = rules[r as usize].syms.get(dot as usize) else {
                    continue;
                };
                let (begins, nothing) = &after[r as usize][dot as usize];
                for &ri in &rules_of[*n as usize] {
                    let into = &mut begun[ri as usize];
                    let mut more = vec![0u64; words];
                    let mut any = false;
                    for w in 0..words {
                        let give = begins[w] | if *nothing { set[w] } else { 0 };
                        more[w] = give & !into[w];
                        into[w] |= give;
                        any |= more[w] != 0;
                    }
                    if !is_begun[ri as usize] {
                        is_begun[ri as usize] = true;
                        touched.push(ri);
                    }
                    if any {
                        work.push((ri, 0, more));
                    }
                }
            }
            touched.sort_unstable();
            let mut row = vec![Action::Error; cols];
            let mut grows = vec![None; n_nts];
            let mut by_sym: BTreeMap<LrSym, Kernel> = BTreeMap::new();
            let kernel = states[cursor].iter().map(|((r, dot), set)| (*r, *dot, set));
            let brought = touched.iter().map(|&r| (r, 0, &begun[r as usize]));
            for (r, dot, set) in kernel.chain(brought) {
                match rules[r as usize].syms.get(dot as usize) {
                    Some(sym) => by_sym.entry(sym.clone()).or_default().push(((r, dot + 1), set.clone())),
                    None => {
                        let action = if r == 0 { Action::Accept } else { Action::Reduce(r) };
                        for la in (0..cols).filter(|la| set[la / 64] >> (la % 64) & 1 == 1) {
                            let cell = &mut row[la];
                            if *cell != Action::Error && *cell != action {
                                return Err(conflict(&reached, cursor, la, [*cell, action]));
                            }
                            *cell = action;
                        }
                    }
                }
            }
            for r in touched {
                begun[r as usize].fill(0);
                is_begun[r as usize] = false;
            }
            for (sym, mut advanced) in by_sym {
                // An item is in a state once: by the kernel or brought
                // in, never both, the dot being past the start in one
                // and at it in the other.
                advanced.sort_unstable();
                let target = match state_idx.get(&advanced) {
                    Some(&t) => t,
                    None => {
                        let t = states.len() as u32;
                        reached.push((cursor as u32, sym.clone()));
                        states.push(advanced.clone());
                        state_idx.insert(advanced, t);
                        t
                    }
                };
                match sym {
                    LrSym::Term(t) => {
                        let cell = &mut row[t as usize];
                        if matches!(cell, Action::Error) {
                            *cell = Action::Shift(target);
                        } else if *cell != Action::Shift(target) {
                            return Err(conflict(&reached, cursor, t as usize, [*cell, Action::Shift(target)]));
                        }
                    }
                    LrSym::Nt(n) => {
                        grows[n as usize] = Some(target);
                    }
                }
            }
            action_rows.push(row);
            goto_rows.push(grows);
            cursor += 1;
        }

        // A state's core is its kernel without the lookaheads: the items
        // brought in follow from it.
        let cores = states.iter().map(|kernel| kernel.iter().map(|(item, _)| *item).collect()).collect();
        let lr = Lr {
            terms,
            rules,
            node_of,
            cols,
            eof_col,
            actions: action_rows.into_iter().flatten().collect(),
            gotos: goto_rows.into_iter().flatten().collect(),
            initial: 0,
        };
        Ok((lr, cores))
    }

    /// Makes states of one core one state wherever no conflict comes of
    /// it. Two states merged, the states they lead to by each symbol
    /// are merged too, those having one core as well; if any state so
    /// made would reduce by two rules on one terminal, none of it is
    /// done. A state keeps the least number among those it was made
    /// of, so tables with nothing to merge are left as they are.
    fn merge(&mut self, cores: &[Vec<(u32, u32)>]) {
        let (n, cols, nts) = (cores.len(), self.cols, self.node_of.len());
        let mut groups: BTreeMap<&[(u32, u32)], Vec<u32>> = BTreeMap::new();
        for (s, core) in cores.iter().enumerate() {
            groups.entry(core).or_default().push(s as u32);
        }
        if groups.len() == n {
            return;
        }
        // A class is named by its least state, whose shifts and gotos
        // stand for the class's; what it reduces by is the union.
        let mut class: Vec<u32> = (0..n as u32).collect();
        let mut reduces: Vec<Vec<Action>> = (0..n)
            .map(|s| {
                self.actions[s * cols..(s + 1) * cols]
                    .iter()
                    .map(|a| if matches!(a, Action::Shift(_)) { Action::Error } else { *a })
                    .collect()
            })
            .collect();
        fn find(class: &[u32], mut s: u32) -> u32 {
            while class[s as usize] != s {
                s = class[s as usize];
            }
            s
        }
        for group in groups.values() {
            let mut kept: Vec<u32> = Vec::new();
            for &s in group {
                let s = find(&class, s);
                if kept.contains(&s) {
                    continue;
                }
                let mut merged = false;
                for &into in &kept {
                    let into = find(&class, into);
                    if into == s {
                        merged = true;
                        break;
                    }
                    // What was changed, to put back if a conflict is met.
                    let mut undo: Vec<(u32, Vec<Action>)> = Vec::new();
                    let mut work = vec![(into, s)];
                    let mut clean = true;
                    'pairs: while let Some((a, b)) = work.pop() {
                        let (a, b) = (find(&class, a), find(&class, b));
                        if a == b {
                            continue;
                        }
                        let (a, b) = (a.min(b), a.max(b));
                        let mut row = reduces[a as usize].clone();
                        for (cell, other) in row.iter_mut().zip(&reduces[b as usize]) {
                            if *cell == Action::Error {
                                *cell = *other;
                            } else if *other != Action::Error && cell != other {
                                clean = false;
                                break 'pairs;
                            }
                        }
                        undo.push((b, std::mem::replace(&mut reduces[a as usize], row)));
                        class[b as usize] = a;
                        for c in 0..cols {
                            if let (Action::Shift(x), Action::Shift(y)) =
                                (self.actions[a as usize * cols + c], self.actions[b as usize * cols + c])
                            {
                                work.push((x, y));
                            }
                        }
                        for nt in 0..nts {
                            if let (Some(x), Some(y)) = (self.gotos[a as usize * nts + nt], self.gotos[b as usize * nts + nt]) {
                                work.push((x, y));
                            }
                        }
                    }
                    if clean {
                        merged = true;
                        break;
                    }
                    for (b, row) in undo.into_iter().rev() {
                        let a = class[b as usize];
                        class[b as usize] = b;
                        reduces[a as usize] = row;
                    }
                }
                if !merged {
                    kept.push(s);
                }
            }
        }
        // The classes in the order of their least states.
        let mut number = vec![u32::MAX; n];
        let mut count = 0u32;
        for s in 0..n {
            if class[s] == s as u32 {
                number[s] = count;
                count += 1;
            }
        }
        let of = |s: u32| number[find(&class, s) as usize];
        let (mut actions, mut gotos) = (Vec::new(), Vec::new());
        for s in (0..n).filter(|&s| class[s] == s as u32) {
            for c in 0..cols {
                actions.push(match self.actions[s * cols + c] {
                    Action::Shift(next) => Action::Shift(of(next)),
                    _ => reduces[s][c],
                });
            }
            gotos.extend(self.gotos[s * nts..(s + 1) * nts].iter().map(|g| g.map(of)));
        }
        self.initial = of(self.initial);
        self.actions = actions;
        self.gotos = gotos;
    }

    /// The tables with the reductions by unit rules taken out: a rule
    /// of one nonterminal and nothing else, of those `unit` says make
    /// nothing, a tier's step to the next. Where a state reached by a
    /// nonterminal would reduce by such a rule, it does at once what the
    /// state the reduction leads to does, and so on down the chain; such
    /// a state stands for the states it acts as, and is left as it was
    /// if two of them go on by one nonterminal. The trees are the same
    /// but for those rules' nodes, and the errors are the same.
    pub fn without_units(self, unit: impl Fn(Option<&Pr>) -> bool) -> Self {
        let (cols, nts) = (self.cols, self.node_of.len());
        let is_unit: Vec<bool> = self
            .rules
            .iter()
            .enumerate()
            .map(|(r, rule)| r != 0 && matches!(rule.syms[..], [LrSym::Nt(_)]) && unit(rule.key.as_ref()))
            .collect();
        if !is_unit.contains(&true) {
            return self;
        }
        let action = |s: u32, c: usize| self.actions[s as usize * cols + c];
        let goto = |s: u32, nt: usize| self.gotos[s as usize * nts + nt];
        // A state of the new tables: which old state acts for each
        // terminal. An old state as it was acts for all of them.
        let plain = |s: u32| vec![s; cols];
        // The state reached from `under` by `nt`.
        let reached = |under: u32, nt: usize| -> Option<Vec<u32>> {
            let first = goto(under, nt)?;
            let mut acts = Vec::with_capacity(cols);
            for c in 0..cols {
                let (mut at, mut steps) = (first, 0);
                while let Action::Reduce(r) = action(at, c) {
                    if !is_unit[r as usize] {
                        break;
                    }
                    let (Some(next), true) = (goto(under, self.rules[r as usize].lhs as usize), steps <= nts) else {
                        return Some(plain(first));
                    };
                    at = next;
                    steps += 1;
                }
                acts.push(at);
            }
            // Each nonterminal is gone on by from one of them at most.
            for nt in 0..nts {
                let mut from = None;
                for &s in &acts {
                    if goto(s, nt).is_some() && from.replace(s).is_some_and(|other| other != s) {
                        return Some(plain(first));
                    }
                }
            }
            Some(acts)
        };
        let mut number: BTreeMap<Vec<u32>, u32> = BTreeMap::from([(plain(self.initial), 0)]);
        let mut states = vec![plain(self.initial)];
        let (mut actions, mut gotos) = (Vec::new(), Vec::new());
        let mut cursor = 0;
        while cursor < states.len() {
            let acts = states[cursor].clone();
            let mut intern = |key: Vec<u32>| {
                let next = states.len() as u32;
                *number.entry(key.clone()).or_insert_with(|| {
                    states.push(key);
                    next
                })
            };
            for (c, &s) in acts.iter().enumerate() {
                actions.push(match action(s, c) {
                    Action::Shift(next) => Action::Shift(intern(plain(next))),
                    other => other,
                });
            }
            for nt in 0..nts {
                let from = acts.iter().find(|&&s| goto(s, nt).is_some());
                gotos.push(from.and_then(|&s| reached(s, nt)).map(&mut intern));
            }
            cursor += 1;
        }
        Lr { actions, gotos, initial: 0, ..self }
    }

    /// What an error says of each nonterminal, for
    /// [`Walk::expected_rules`]: the columns it can begin with, and its
    /// rank, how many left corners down it is from a rule that is no
    /// other's left corner (`expr` 0, `term` 1, `atom` 2), `u16::MAX`
    /// where `said` is false, a rule never named.
    pub fn rule_facts(&self, said: impl Fn(&Nd) -> bool) -> (Vec<Vec<u16>>, Vec<u16>) {
        let nts = self.node_of.len();
        let (nullable, first) = nullable_first(&self.rules[1..], nts);
        // Left corners: `m` has `n` first in a rule, after what may be empty.
        let mut under: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); nts];
        let mut over = vec![false; nts];
        for rule in &self.rules[1..] {
            for sym in &rule.syms {
                let LrSym::Nt(n) = *sym else { break };
                if n != rule.lhs {
                    under[rule.lhs as usize].insert(n as usize);
                    over[n as usize] = true;
                }
                if !nullable[n as usize] {
                    break;
                }
            }
        }
        let mut rank = vec![u16::MAX - 1; nts];
        let mut queue: std::collections::VecDeque<usize> = (0..nts).filter(|&n| !over[n]).collect();
        for &n in &queue {
            rank[n] = 0;
        }
        while let Some(m) = queue.pop_front() {
            for &n in &under[m] {
                if rank[n] == u16::MAX - 1 {
                    rank[n] = rank[m] + 1;
                    queue.push_back(n);
                }
            }
        }
        for (n, r) in rank.iter_mut().enumerate() {
            if !said(&self.node_of[n]) {
                *r = u16::MAX;
            }
        }
        (first.into_iter().map(|set| set.into_iter().map(|t| t as u16).collect()).collect(), rank)
    }

    /// The tables as data, for emission and for `PARSO_DUMP`.
    pub fn plan(&self) -> LrPlan<'_, Ex, Pn, Pr, Nd> {
        LrPlan { lr: self }
    }

    /// The tables walked step by step, a column asked of each state as it
    /// stands: the walk every other walk is held to, the reference, run
    /// over the [`Walk`] the tables themselves are. The tokens are their
    /// columns, as [`LrPlan::term`] numbers them, one that is no
    /// terminal's being an error where it stands. `step` is told each
    /// token taken, `None` and its position, and each rule reduced by,
    /// `Some(rule)` and the position it ends at.
    fn steps(&self, cols: &[u32], mut step: impl FnMut(Option<RuleId>, usize)) -> Result<(), ParseError<Ex, Pn>> {
        let mut state_stack = Vec::with_capacity(64);
        state_stack.push(self.initial);
        let mut pos = 0usize;
        loop {
            let col = match cols.get(pos) {
                Some(&col) if col < self.eof_col => col,
                Some(_) => return Err(self.refused_at(cols, pos)),
                None => self.eof_col,
            };
            let state = *state_stack.last().expect("non-empty state stack");
            match self.step(state, col as usize) {
                Step::Error => return Err(self.refused_at(cols, pos)),
                Step::Shift(next) => {
                    state_stack.push(next);
                    step(None, pos);
                    pos += 1;
                }
                Step::Accept => return Ok(()),
                Step::Reduce { rule, len, nt } => {
                    step(Some(rule), pos);
                    state_stack.truncate(state_stack.len() - len);
                    let top = *state_stack.last().expect("non-empty state stack");
                    state_stack.push(self.goto(top, nt.0 as usize));
                }
            }
        }
    }

    /// The error of a walk at token `pos`, or at the end where it is
    /// `cols.len()`: what could have stood there, the tokens before it
    /// walked again, cold.
    #[cold]
    fn refused_at(&self, cols: &[u32], pos: usize) -> ParseError<Ex, Pn> {
        ParseError {
            pos,
            expected: self.expected(self.cols, pos, |i| cols[i] as usize).into_iter().map(|c| self.plan().term(Col(c as u32))).collect(),
        }
    }

    /// Each token's column, `u32::MAX` for one no terminal is.
    fn columns<Pl>(&self, convert: &impl Fn(&Pl) -> Pn, tokens: &[Tok<Ex, Pl>]) -> Vec<u32> {
        tokens
            .iter()
            .map(|token| match token {
                Tok::Exact(e) => self.classify_exact(e),
                Tok::Payload(pl) => self.classify_payload(&convert(pl)),
            }.unwrap_or(u32::MAX))
            .collect()
    }

    /// The reductions of `tokens`, appended to `tape`: the reference
    /// walk with no tree built, which the emitted `parse_kinds` and a
    /// handle's walk are held to.
    pub fn parse_tape<Pl>(
        &self,
        convert: &impl Fn(&Pl) -> Pn,
        tokens: &[Tok<Ex, Pl>],
        tape: &mut Vec<Reduction>,
    ) -> Result<(), ParseError<Ex, Pn>> {
        self.parse_cols(&self.columns(convert, tokens), tape)
    }

    /// [`Lr::parse_tape`] of tokens that are already their columns, as
    /// [`LrPlan::term`] numbers them: for a caller that keeps a table
    /// from its lexer's kinds to them. A column that is none of a
    /// terminal's is a token no rule takes, an error where it stands.
    pub fn parse_cols(&self, cols: &[u32], tape: &mut Vec<Reduction>) -> Result<(), ParseError<Ex, Pn>> {
        self.steps(cols, |rule, pos| {
            if let Some(rule) = rule {
                tape.push(Reduction { rule, end: pos as u32 });
            }
        })
    }

    /// The single AST if the input parses (an LR(1) table without
    /// conflicts admits exactly one parse), or the failure position
    /// with the exact expected-terminal set. The tree is built here, by
    /// the reference walk, and not folded from a tape: what
    /// [`crate::tape::Tree::fold`] is held to.
    pub fn parse<Pl: Clone>(
        &self,
        convert: &impl Fn(&Pl) -> Pn,
        tokens: &[Tok<Ex, Pl>],
    ) -> Result<Ast<Pl, Nd, Pr>, ParseError<Ex, Pn>> {
        let mut values: Vec<Option<Ast<Pl, Nd, Pr>>> = Vec::with_capacity(tokens.len() + 8);
        self.steps(&self.columns(convert, tokens), |rule, pos| {
            let Some(r) = rule else {
                values.push(match &tokens[pos] {
                    Tok::Exact(_) => None,
                    Tok::Payload(pl) => Some(Ast::Terminal(pl.clone())),
                });
                return;
            };
            let rule = &self.rules[r.0 as usize];
            let n = rule.syms.len();
            let base = values.len() - n;
            let mut children = Vec::with_capacity(n);
            for (i, sym) in rule.syms.iter().enumerate() {
                match sym {
                    LrSym::Term(t) => {
                        if matches!(self.terms[*t as usize], Term::Payload(_)) {
                            children.push(values[base + i].take().expect("payload terminal value"));
                        }
                    }
                    LrSym::Nt(_) => children.push(values[base + i].take().expect("nonterminal value")),
                }
            }
            let value = match &rule.key {
                Some(prod) => Ast::NonTerminal { node: self.node_of[rule.lhs as usize].clone(), prod: prod.clone(), children },
                None => {
                    // Transparent link: exactly one child.
                    debug_assert_eq!(children.len(), 1);
                    children.pop().expect("validated links carry exactly one nonterminal")
                }
            };
            values.truncate(base);
            values.push(Some(value));
        })?;
        Ok(values.pop().flatten().expect("start nonterminal value on accept"))
    }

    /// Terminal column of an exact token — compares by reference, no
    /// clone. `Term::Exact` sorts before `Term::Payload` (variant
    /// declaration order), which the comparators mirror.
    fn classify_exact(&self, e: &Ex) -> Option<u32> {
        self.terms
            .binary_search_by(|t| match t {
                Term::Exact(x) => x.cmp(e),
                Term::Payload(_) => Ordering::Greater,
            })
            .ok()
            .map(|i| i as u32)
    }

    fn classify_payload(&self, p: &Pn) -> Option<u32> {
        self.terms
            .binary_search_by(|t| match t {
                Term::Exact(_) => Ordering::Less,
                Term::Payload(x) => x.cmp(p),
            })
            .ok()
            .map(|i| i as u32)
    }
}

/// The tables as plain parts, every number as the tables have it: what a
/// macro writes out of the tables it built, and what a handle is made of
/// again with nothing built. No API.
#[doc(hidden)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LrParts<Ex, Pn, Pr, Nd> {
    /// Each column's terminal but the end of input's, which is last.
    pub terms: Vec<Term<Ex, Pn>>,
    /// Each rule's nonterminal, its production and its symbols, a
    /// terminal's column or, with `true`, a nonterminal's number.
    pub rules: Vec<(u32, Option<Pr>, Vec<(bool, u32)>)>,
    pub nodes: Vec<Nd>,
    pub cols: usize,
    pub actions: Vec<Action>,
    pub gotos: Vec<Option<u32>>,
    pub initial: u32,
}

#[doc(hidden)]
impl<Ex: Clone, Pn: Clone, Pr: Clone, Nd: Clone> Lr<Ex, Pn, Pr, Nd> {
    /// The tables as their parts.
    pub fn to_parts(&self) -> LrParts<Ex, Pn, Pr, Nd> {
        let rules = self
            .rules
            .iter()
            .map(|rule| {
                let syms = rule.syms.iter().map(|sym| match sym {
                    LrSym::Term(c) => (false, *c),
                    LrSym::Nt(nt) => (true, *nt),
                });
                (rule.lhs, rule.key.clone(), syms.collect())
            })
            .collect();
        let (actions, gotos) = (self.actions.clone(), self.gotos.clone());
        LrParts { terms: self.terms.clone(), rules, nodes: self.node_of.clone(), cols: self.cols, actions, gotos, initial: self.initial }
    }

    /// The tables of their parts, as [`Lr::to_parts`] gave them: taken
    /// as they are, nothing checked.
    pub fn from_parts(parts: LrParts<Ex, Pn, Pr, Nd>) -> Self {
        let LrParts { terms, rules, nodes, cols, actions, gotos, initial } = parts;
        let rules = rules
            .into_iter()
            .map(|(lhs, key, syms)| {
                let syms = syms.into_iter().map(|(nt, at)| if nt { LrSym::Nt(at) } else { LrSym::Term(at) });
                LrRule { lhs, key, syms: syms.collect() }
            })
            .collect();
        let eof_col = terms.len() as u32;
        Lr { terms, rules, node_of: nodes, cols, eof_col, actions, gotos, initial }
    }
}
