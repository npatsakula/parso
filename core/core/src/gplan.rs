//! The parse plan: what one token of lookahead decides in a grammar, and
//! where it doesn't.
//!
//! The grammar twin of [`crate::facts`]. Tokens
//! get an analysis and a plan before any scanner is emitted; this is the
//! same for rules. From the lowered grammar (`lr::lower`, shared
//! with the LR(1) tables and the noncanonical test, so all three number
//! rules alike) it computes FOLLOW, and for every nonterminal the set of
//! next tokens that selects each production. Where those sets are
//! disjoint the choice is a `match` on one kind, and a walk can be written
//! top-down: it knows which production it is in before reading it, which
//! is what a typed reader needs and a reduce tape can't give.
//!
//! A nonterminal is *predictive* when it and everything it reaches is
//! decided that way. That is LL(1), per nonterminal rather than per
//! grammar: a grammar with a left-recursive expression rule can still
//! have predictive lists and literals beside it, and the rest stays with
//! the LR tier.
//!
//! [`ParsePlan::parse_reference`] is the plan run as a table. It produces
//! the reduce tape [`crate::lr::Lr::parse_tape`] produces and fails where
//! it fails with the same expected set, so it is the oracle for whatever
//! gets emitted from the plan. `tests/gplan.rs` holds the two together on
//! random grammars.

use std::collections::BTreeSet;
use std::fmt;

use crate::cfg::{Checked, Tok};
use crate::lr::{Col, ExpectedTerm, Lowered, LrSym, ParseError, RuleId, Term, lower};
use crate::tape::Reduction;

/// No production: the lookahead can't start this nonterminal here.
const NONE: u32 = u32::MAX;

/// Why a nonterminal is not decided by one token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Conflict {
    /// Two productions can both start with the terminal in `col`.
    FirstFirst { nt: u32, col: u32, rules: (u32, u32) },
    /// One production can start with the terminal in `col`, and another
    /// can be empty where that terminal may follow.
    FirstFollow { nt: u32, col: u32, rules: (u32, u32) },
    /// The nonterminal can begin with itself.
    LeftRecursive { nt: u32 },
}

impl Conflict {
    fn nt(&self) -> u32 {
        match self {
            Conflict::FirstFirst { nt, .. }
            | Conflict::FirstFollow { nt, .. }
            | Conflict::LeftRecursive { nt } => *nt,
        }
    }
}

/// One right-hand-side symbol, by index: a terminal's column or a
/// nonterminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanSym {
    Term(u32),
    Nt(u32),
}

/// A grammar's lookahead facts and the decisions they allow.
pub struct ParsePlan<Ex, Pn, Nt, Pr> {
    lowered: Lowered<Ex, Pn, Pr>,
    nts: Vec<Nt>,
    start: u32,
    /// `predict[nt * cols + col]`: the production to take, or [`NONE`].
    /// On a conflict the lower-numbered rule stays, and the nonterminal is
    /// not predictive, so nothing reads the entry.
    predict: Vec<u32>,
    cols: usize,
    conflicts: Vec<Conflict>,
    predictive: Vec<bool>,
}

impl<'g, Ex, Pn, Nt, Pr, Nd> Checked<'g, Ex, Pn, Nt, Pr, Nd>
where
    Ex: Ord + Clone,
    Pn: Ord + Clone,
    Nt: Ord + Clone,
    Pr: Ord + Clone,
    Nd: Ord + Clone,
{
    /// The parse plan of the checked grammar: what one token of
    /// lookahead decides in it, and where it doesn't.
    pub fn plan(&self) -> ParsePlan<Ex, Pn, Nt, Pr> {
        let nts: Vec<Nt> = self.grammar().all_nts().into_iter().cloned().collect();
        ParsePlan::new(lower(self), nts)
    }
}

impl<Ex, Pn, Nt, Pr> ParsePlan<Ex, Pn, Nt, Pr>
where
    Ex: Ord + Clone,
    Pn: Ord + Clone,
{
    fn new(lowered: Lowered<Ex, Pn, Pr>, nts: Vec<Nt>) -> Self {
        let start = lowered.start;
        let n = lowered.n_nts;
        let eof = lowered.eof_col;
        let cols = eof as usize + 1;

        // FOLLOW: what may come after each nonterminal. The end of input
        // follows the start.
        let mut follow: Vec<BTreeSet<u32>> = vec![BTreeSet::new(); n];
        follow[start as usize].insert(eof);
        loop {
            let mut changed = false;
            for rule in &lowered.rules[1..] {
                for (i, sym) in rule.syms.iter().enumerate() {
                    let LrSym::Nt(a) = sym else { continue };
                    let (rest, rest_nullable) = lowered.first_of(&rule.syms[i + 1..]);
                    let mut add = rest;
                    if rest_nullable {
                        add.extend(follow[rule.lhs as usize].iter().copied());
                    }
                    for t in add {
                        changed |= follow[*a as usize].insert(t);
                    }
                }
            }
            if !changed {
                break;
            }
        }

        // The prediction table, and every place two productions claim one
        // lookahead.
        let mut predict = vec![NONE; n * cols];
        let mut conflicts = Vec::new();
        for (r, rule) in lowered.rules.iter().enumerate().skip(1) {
            let nt = rule.lhs;
            let (first, nullable) = lowered.first_of(&rule.syms);
            let mut claim = |col: u32, by_follow: bool, conflicts: &mut Vec<Conflict>| {
                let cell = &mut predict[nt as usize * cols + col as usize];
                if *cell == NONE {
                    *cell = r as u32;
                } else if *cell != r as u32 {
                    let rules = (*cell, r as u32);
                    let (other, _) = lowered.first_of(&lowered.rules[*cell as usize].syms);
                    conflicts.push(if by_follow || !other.contains(&col) {
                        Conflict::FirstFollow { nt, col, rules }
                    } else {
                        Conflict::FirstFirst { nt, col, rules }
                    });
                }
            };
            for &col in &first {
                claim(col, false, &mut conflicts);
            }
            if nullable {
                for &col in &follow[nt as usize] {
                    if !first.contains(&col) {
                        claim(col, true, &mut conflicts);
                    }
                }
            }
        }

        // Left recursion: a nonterminal reachable from itself through
        // leftmost positions, nullable prefixes skipped. It always shows
        // up as a conflict too when the nonterminal derives anything, but
        // this is the reason worth naming.
        let mut left: Vec<BTreeSet<u32>> = vec![BTreeSet::new(); n];
        for rule in &lowered.rules[1..] {
            for sym in &rule.syms {
                match sym {
                    LrSym::Term(_) => break,
                    LrSym::Nt(b) => {
                        left[rule.lhs as usize].insert(*b);
                        if !lowered.nullable[*b as usize] {
                            break;
                        }
                    }
                }
            }
        }
        close(&mut left);
        for (a, reach) in left.iter().enumerate() {
            if reach.contains(&(a as u32)) {
                conflicts.push(Conflict::LeftRecursive { nt: a as u32 });
            }
        }
        conflicts.sort_by_key(|c| (c.nt(), matches!(c, Conflict::LeftRecursive { .. })));

        // Predictive: no conflict here or in anything reachable.
        let mut reach: Vec<BTreeSet<u32>> = vec![BTreeSet::new(); n];
        for rule in &lowered.rules[1..] {
            for sym in &rule.syms {
                if let LrSym::Nt(b) = sym {
                    reach[rule.lhs as usize].insert(*b);
                }
            }
        }
        close(&mut reach);
        let mut clean = vec![true; n];
        for c in &conflicts {
            clean[c.nt() as usize] = false;
        }
        let predictive = (0..n)
            .map(|a| clean[a] && reach[a].iter().all(|&b| clean[b as usize]))
            .collect();

        ParsePlan { lowered, nts, start, predict, cols, conflicts, predictive }
    }

    /// Whether the whole grammar is decided by one token of lookahead,
    /// top-down: LL(1).
    pub fn is_ll1(&self) -> bool {
        self.predictive[self.start as usize]
    }

    /// Every place one token doesn't decide, in nonterminal order.
    pub fn conflicts(&self) -> &[Conflict] {
        &self.conflicts
    }

    /// The nonterminals, in the order their indices number them.
    pub fn nonterminals(&self) -> &[Nt] {
        &self.nts
    }

    /// Whether `nt` and everything it reaches is decided by one token.
    pub fn predictive(&self, nt: u32) -> bool {
        self.predictive[nt as usize]
    }

    /// The production `nt` takes when the next terminal is in `col`,
    /// by the numbers the tables and a tape share.
    pub fn predicted(&self, nt: crate::lr::Nt, col: Col) -> Option<RuleId> {
        let r = self.predict[nt.0 as usize * self.cols + col.0 as usize];
        (r != NONE).then_some(RuleId(r as u16))
    }

    /// The column that stands for the end of input.
    pub fn eof_col(&self) -> u32 {
        self.lowered.eof_col
    }

    /// The terminal a column stands for.
    pub fn term(&self, col: u32) -> ExpectedTerm<Ex, Pn> {
        self.expected(col)
    }

    /// How many rules there are. Rule 0 is the augmented start and
    /// belongs to no nonterminal.
    pub fn rules(&self) -> usize {
        self.lowered.rules.len()
    }

    /// The nonterminal a rule belongs to.
    pub fn rule_lhs(&self, rule: u32) -> u32 {
        self.lowered.rules[rule as usize].lhs
    }

    /// The production a rule completes; `None` for the augmented start.
    pub fn rule_prod(&self, rule: u32) -> Option<&Pr> {
        self.lowered.rules[rule as usize].key.as_ref()
    }

    /// A rule's right-hand side.
    pub fn rule_syms(&self, rule: u32) -> Vec<PlanSym> {
        self.lowered.rules[rule as usize]
            .syms
            .iter()
            .map(|s| match s {
                LrSym::Term(t) => PlanSym::Term(*t),
                LrSym::Nt(a) => PlanSym::Nt(*a),
            })
            .collect()
    }

    /// The lookaheads that select some production of `nt`, in column
    /// order: what a reader may say it expected there.
    pub fn starts(&self, nt: u32) -> Vec<u32> {
        (0..self.cols as u32).filter(|&c| self.predicted(crate::lr::Nt(nt), Col(c)).is_some()).collect()
    }

    fn col_of<Pl>(&self, tok: &Tok<Ex, Pl>, convert: &impl Fn(&Pl) -> Pn) -> Option<u32> {
        let term = match tok {
            Tok::Exact(e) => Term::Exact(e.clone()),
            Tok::Payload(p) => Term::Payload(convert(p)),
        };
        self.lowered.terms.binary_search(&term).ok().map(|i| i as u32)
    }

    fn expected(&self, col: u32) -> ExpectedTerm<Ex, Pn> {
        if col == self.lowered.eof_col {
            return ExpectedTerm::Eof;
        }
        ExpectedTerm::Term(self.lowered.terms[col as usize].clone())
    }

    /// Runs `stack` against the lookahead `col` until it takes the token
    /// (`true`) or can't (`false`). Reductions go to `tape` when given.
    /// The stack is left where the run stopped.
    fn advance(
        &self,
        stack: &mut Vec<Frame>,
        col: u32,
        pos: usize,
        mut tape: Option<&mut Vec<Reduction>>,
    ) -> bool {
        loop {
            match stack.pop() {
                // Nothing left to read: only the end of input fits, and
                // it is taken by stopping.
                None => return col == self.lowered.eof_col,
                Some(Frame::Done(rule)) => {
                    if let Some(tape) = tape.as_deref_mut() {
                        tape.push(Reduction { rule, end: pos as u32 });
                    }
                }
                Some(Frame::Sym(LrSym::Term(t))) => return t == col,
                Some(Frame::Sym(LrSym::Nt(a))) => {
                    let Some(rule) = self.predicted(crate::lr::Nt(a), Col(col)) else { return false };
                    stack.push(Frame::Done(rule));
                    let syms = &self.lowered.rules[rule.0 as usize].syms;
                    stack.extend(syms.iter().rev().cloned().map(Frame::Sym));
                }
            }
        }
    }

    /// The plan run as a table: a predictive parse of `tokens` that writes
    /// each rule to `tape` as its production completes. That is the order
    /// an LR parser reduces in, so the tape is [`crate::lr::Lr::parse_tape`]'s,
    /// rule numbers included, and a failure is the same position and
    /// expected set.
    ///
    /// Panics unless the grammar is LL(1) ([`ParsePlan::is_ll1`]).
    pub fn parse_reference<Pl>(
        &self,
        convert: &impl Fn(&Pl) -> Pn,
        tokens: &[Tok<Ex, Pl>],
        tape: &mut Vec<Reduction>,
    ) -> Result<(), ParseError<Ex, Pn>> {
        assert!(self.is_ll1(), "parse_reference needs a predictive start");
        let mut stack = vec![Frame::Sym(LrSym::Nt(self.start))];
        for pos in 0..=tokens.len() {
            let col = match tokens.get(pos) {
                Some(tok) => self.col_of(tok, convert),
                None => Some(self.lowered.eof_col),
            };
            // One lookahead can expand several empty productions before
            // it turns out not to fit, so the expected set is asked of the
            // stack as it stood when the last token was taken.
            let before = stack.clone();
            if !col.is_some_and(|col| self.advance(&mut stack, col, pos, Some(tape))) {
                let expected = (0..self.cols as u32)
                    .filter(|&c| self.advance(&mut before.clone(), c, pos, None))
                    .map(|c| self.expected(c))
                    .collect();
                return Err(ParseError { pos, expected });
            }
        }
        Ok(())
    }
}

#[derive(Clone)]
enum Frame {
    Sym(LrSym),
    /// The production whose symbols were pushed above this is complete.
    Done(RuleId),
}

/// Transitive closure of a relation over dense indices.
fn close(rel: &mut [BTreeSet<u32>]) {
    loop {
        let mut changed = false;
        for a in 0..rel.len() {
            for b in rel[a].clone() {
                for c in rel[b as usize].clone() {
                    changed |= rel[a].insert(c);
                }
            }
        }
        if !changed {
            break;
        }
    }
}

impl<Ex, Pn, Nt, Pr> ParsePlan<Ex, Pn, Nt, Pr>
where
    Ex: Ord + Clone + fmt::Debug,
    Pn: Ord + Clone + fmt::Debug,
    Nt: fmt::Debug,
    Pr: fmt::Debug,
{
    fn show_term(&self, col: u32) -> String {
        match self.expected(col) {
            ExpectedTerm::Term(Term::Exact(e)) => format!("{e:?}"),
            ExpectedTerm::Term(Term::Payload(p)) => format!("{p:?}"),
            ExpectedTerm::Eof => "end".to_string(),
        }
    }

    fn rule(&self, rule: u32) -> String {
        match &self.lowered.rules[rule as usize].key {
            Some(p) => format!("{p:?}"),
            None => "link".to_string(),
        }
    }

    /// A stable, readable rendering, pinned by the golden tests: per
    /// nonterminal its tier and which lookahead takes which production,
    /// then the conflicts.
    pub fn dump(&self) -> String {
        let mut out = format!(
            "parse plan: start {:?}, {}\n",
            self.nts[self.start as usize],
            if self.is_ll1() { "predictive" } else { "not predictive" }
        );
        for (a, nt) in self.nts.iter().enumerate() {
            let tier = if self.predictive[a] { "predictive" } else { "lr" };
            out.push_str(&format!("  {nt:?}: {tier}\n"));
            // Lookaheads grouped by the production they select, in rule order.
            let mut by_rule: Vec<(RuleId, Vec<String>)> = Vec::new();
            for col in 0..self.cols as u32 {
                let Some(r) = self.predicted(crate::lr::Nt(a as u32), Col(col)) else { continue };
                match by_rule.iter_mut().find(|(rule, _)| *rule == r) {
                    Some((_, cols)) => cols.push(self.show_term(col)),
                    None => by_rule.push((r, vec![self.show_term(col)])),
                }
            }
            by_rule.sort_by_key(|(r, _)| *r);
            for (r, cols) in by_rule {
                out.push_str(&format!("    {} -> {}\n", cols.join(" "), self.rule(r.0 as u32)));
            }
        }
        if !self.conflicts.is_empty() {
            out.push_str("  conflicts\n");
        }
        for c in &self.conflicts {
            let line = match c {
                Conflict::FirstFirst { nt, col, rules } => format!(
                    "{:?}: {} starts both {} and {}",
                    self.nts[*nt as usize],
                    self.show_term(*col),
                    self.rule(rules.0),
                    self.rule(rules.1)
                ),
                Conflict::FirstFollow { nt, col, rules } => format!(
                    "{:?}: {} starts or follows both {} and {}",
                    self.nts[*nt as usize],
                    self.show_term(*col),
                    self.rule(rules.0),
                    self.rule(rules.1)
                ),
                Conflict::LeftRecursive { nt } => {
                    format!("{:?}: begins with itself", self.nts[*nt as usize])
                }
            };
            out.push_str(&format!("    {line}\n"));
        }
        out
    }
}
