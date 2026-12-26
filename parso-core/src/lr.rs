//! LR(1) promotion engine for the CFG layer.
//!
//! When a grammar is conflict-free under canonical LR(1), parsing is a
//! table-driven O(n) loop instead of the cubic span-forest. Promotion is
//! *sound-only*: failure just falls back — LR(1)-conflict-free implies
//! unambiguous, so on any grammar where the tables build, every parse is
//! unique and identical to what the forest returns.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::collections::BTreeSet;

use crate::cfg::{Ast, Grammar, Sym, Tok};
use crate::tape::{Reduction, RuleShape, RuleSym};

/// Cap on automaton size; beyond this the grammar is simply not
/// LR-friendly enough and the forest engine takes over.
const STATE_LIMIT: usize = 8192;

/// (rule index, dot position, lookahead terminal column).
type Item = (u32, u32, u32);

/// A terminal class: `Sym::Exact`/`Sym::Payload` from the grammar,
/// identified without knowing `convert` (classification happens per
/// token at parse time).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum LrTerm<Ex, Pn> {
    Exact(Ex),
    Payload(Pn),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum LrSym {
    Term(u32),
    Nt(u32),
}

#[derive(Clone)]
pub(crate) struct LrRule<Pr> {
    pub lhs: u32,
    pub key: Option<Pr>,
    pub syms: Vec<LrSym>,
}

/// One action-table cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Shift(u32),
    Reduce(u32),
    Accept,
    Error,
}

pub struct Lr<Ex, Pn, Pr, Nd> {
    terms: Vec<LrTerm<Ex, Pn>>,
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
    pub fn term(&self, col: usize) -> ExpectedTerm<Ex, Pn> {
        if col as u32 == self.lr.eof_col {
            return ExpectedTerm::Eof;
        }
        match self.lr.terms[col].clone() {
            LrTerm::Exact(e) => ExpectedTerm::Exact(e),
            LrTerm::Payload(p) => ExpectedTerm::Payload(p),
        }
    }

    pub fn action(&self, state: usize, col: usize) -> Action {
        self.lr.actions[state * self.lr.cols + col]
    }

    pub fn goto(&self, state: usize, nt: usize) -> Option<u32> {
        self.lr.gotos[state * self.lr.node_of.len() + nt]
    }

    pub fn rules(&self) -> usize {
        self.lr.rules.len()
    }

    pub fn rule_lhs(&self, rule: usize) -> usize {
        self.lr.rules[rule].lhs as usize
    }

    pub fn rule_len(&self, rule: usize) -> usize {
        self.lr.rules[rule].syms.len()
    }

    pub fn rule_prod(&self, rule: usize) -> Option<&Pr> {
        self.lr.rules[rule].key.as_ref()
    }

    pub fn node(&self, nt: usize) -> &Nd {
        &self.lr.node_of[nt]
    }

    /// A rule's symbols, as [`crate::tape::Tree::fold`] needs them.
    pub fn rule_syms(&self, rule: usize) -> Vec<RuleSym> {
        self.lr.rules[rule]
            .syms
            .iter()
            .map(|s| match s {
                LrSym::Nt(_) => RuleSym::Nt,
                LrSym::Term(t) => match self.lr.terms[*t as usize] {
                    LrTerm::Exact(_) => RuleSym::Exact,
                    LrTerm::Payload(_) => RuleSym::Payload,
                },
            })
            .collect()
    }

    /// Whether the rule is the augmented start, which is never reduced.
    pub fn rule_is_start(&self, rule: usize) -> bool {
        rule == 0
    }
}

impl<Ex: Clone + std::fmt::Debug, Pn: Clone + std::fmt::Debug, Pr, Nd> LrPlan<'_, Ex, Pn, Pr, Nd> {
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
                match self.action(s, c) {
                    Action::Error => {}
                    Action::Shift(n) => write!(out, " {:?}=s{n}", self.term(c)).unwrap(),
                    Action::Reduce(r) => write!(out, " {:?}=r{r}", self.term(c)).unwrap(),
                    Action::Accept => write!(out, " {:?}=acc", self.term(c)).unwrap(),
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

/// A terminal the parser could have accepted where it failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExpectedTerm<Ex, Pn> {
    Exact(Ex),
    Payload(Pn),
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



impl<Ex: std::fmt::Debug, Pn: std::fmt::Debug> std::fmt::Display for ParseError<Ex, Pn> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "parse error at token {}: expected ", self.pos)?;
        let parts: Vec<String> = self
            .expected
            .iter()
            .map(|t| match t {
                ExpectedTerm::Exact(e) => format!("{e:?}"),
                ExpectedTerm::Payload(p) => format!("{p:?}"),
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

/// A grammar lowered to dense indices, with its nullable and FIRST
/// facts — what both the LR(1) tables and the noncanonical unambiguity
/// test ([`crate::nu`]) walk.
pub(crate) struct Lowered<Ex, Pn, Pr> {
    pub terms: Vec<LrTerm<Ex, Pn>>,
    /// Rule 0 is the augmented start rule.
    pub rules: Vec<LrRule<Pr>>,
    pub n_nts: usize,
    /// The end-of-input column, one past the last terminal.
    pub eof_col: u32,
    pub nullable: Vec<bool>,
    pub first: Vec<BTreeSet<u32>>,
}

pub(crate) fn lower<Ex, Pn, Nt, Pr, Nd>(
    grammar: &Grammar<Ex, Pn, Nt, Pr, Nd>,
    start: &Nt,
) -> Lowered<Ex, Pn, Pr>
where
    Ex: Ord + Clone,
    Pn: Ord + Clone,
    Nt: Ord + Clone,
    Pr: Ord + Clone,
    Nd: Ord + Clone,
{
    // Nonterminal indices, sorted for determinism.
    let nts: Vec<Nt> = grammar.all_nts().into_iter().cloned().collect();
    let nt_idx: BTreeMap<&Nt, u32> = nts
        .iter()
        .enumerate()
        .map(|(i, nt)| (nt, i as u32))
        .collect();
    let n_nts = nts.len();

    // Terminal classes occurring in the grammar.
    let mut term_set: BTreeSet<LrTerm<Ex, Pn>> = BTreeSet::new();
    for syms in grammar
        .nodes
        .values()
        .flat_map(|nts_of_node| nts_of_node.values())
        .flat_map(|prods| prods.values())
    {
        for sym in syms {
            match sym {
                Sym::Exact(e) => {
                    term_set.insert(LrTerm::Exact(e.clone()));
                }
                Sym::Payload(p) => {
                    term_set.insert(LrTerm::Payload(p.clone()));
                }
                Sym::NonTerm(_) => {}
            }
        }
    }
    let terms: Vec<LrTerm<Ex, Pn>> = term_set.into_iter().collect();
    let term_idx: BTreeMap<&LrTerm<Ex, Pn>, u32> = terms
        .iter()
        .enumerate()
        .map(|(i, t)| (t, i as u32))
        .collect();
    let eof_col = terms.len() as u32;

    // Rules. Rule 0 is the augmented start rule; its reduction is
    // reported as `Accept`, never taken as a normal reduce.
    let mut rules: Vec<LrRule<Pr>> = vec![LrRule {
        lhs: n_nts as u32,
        key: None,
        syms: vec![LrSym::Nt(nt_idx[start])],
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
                    Sym::Exact(e) => LrSym::Term(term_idx[&LrTerm::Exact(e.clone())]),
                    Sym::Payload(p) => LrSym::Term(term_idx[&LrTerm::Payload(p.clone())]),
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

    // Nullable and FIRST over the real nonterminals.
    let mut nullable = vec![false; n_nts];
    let mut first: Vec<BTreeSet<u32>> = (0..n_nts).map(|_| BTreeSet::new()).collect();
    loop {
        let mut changed = false;
        for rule in &rules[1..] {
            let lhs = rule.lhs as usize;
            let mut all_nullable = true;
            for sym in &rule.syms {
                match sym {
                    LrSym::Term(t) => {
                        if first[lhs].insert(*t) {
                            changed = true;
                        }
                        all_nullable = false;
                        break;
                    }
                    LrSym::Nt(n) => {
                        let n = *n as usize;
                        for t in first[n].iter().copied().collect::<Vec<_>>() {
                            if first[lhs].insert(t) {
                                changed = true;
                            }
                        }
                        if !nullable[n] {
                            all_nullable = false;
                            break;
                        }
                    }
                }
            }
            if all_nullable && !nullable[lhs] {
                nullable[lhs] = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    Lowered {
        terms,
        rules,
        n_nts,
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
    /// Builds canonical LR(1) tables, or `None` on any conflict or size
    /// blow-up (the caller falls back to the span-forest engine).
    pub fn try_compile<Nt: Ord + Clone>(
        grammar: &Grammar<Ex, Pn, Nt, Pr, Nd>,
        start: &Nt,
    ) -> Option<Lr<Ex, Pn, Pr, Nd>> {
        let Lowered {
            terms,
            rules,
            n_nts,
            eof_col,
            nullable,
            first,
        } = lower(grammar, start);
        let node_of: Vec<Nd> = grammar
            .all_nts()
            .into_iter()
            .map(|nt| grammar.node_and_prods_of(nt).0.clone())
            .collect();
        let cols = terms.len() + 1;

        // States via BFS over item sets.
        let initial = closure(
            BTreeSet::from([(0u32, 0u32, eof_col)]),
            &rules,
            &nullable,
            &first,
        );
        let mut states: Vec<BTreeSet<Item>> = vec![initial];
        let mut state_idx: BTreeMap<BTreeSet<Item>, u32> =
            BTreeMap::from_iter([(states[0].clone(), 0u32)]);
        let mut action_rows: Vec<Vec<Action>> = Vec::new();
        let mut goto_rows: Vec<Vec<Option<u32>>> = Vec::new();
        let mut cursor = 0usize;
        while cursor < states.len() {
            if states.len() > STATE_LIMIT {
                return None;
            }
            let mut row = vec![Action::Error; cols];
            let mut grows = vec![None; n_nts];
            let mut by_sym: BTreeMap<LrSym, BTreeSet<Item>> = BTreeMap::new();
            for &(r, dot, la) in &states[cursor] {
                match rules[r as usize].syms.get(dot as usize) {
                    Some(sym) => {
                        by_sym
                            .entry(sym.clone())
                            .or_default()
                            .insert((r, dot + 1, la));
                    }
                    None => {
                        let action = if r == 0 {
                            Action::Accept
                        } else {
                            Action::Reduce(r)
                        };
                        let cell = &mut row[la as usize];
                        if *cell != Action::Error && *cell != action {
                            return None; // conflict
                        }
                        *cell = action;
                    }
                }
            }
            for (sym, advanced) in by_sym {
                let target_items =
                    closure(advanced, &rules, &nullable, &first);
                let target = match state_idx.get(&target_items) {
                    Some(&t) => t,
                    None => {
                        let t = states.len() as u32;
                        states.push(target_items.clone());
                        state_idx.insert(target_items, t);
                        t
                    }
                };
                match sym {
                    LrSym::Term(t) => {
                        let cell = &mut row[t as usize];
                        if matches!(cell, Action::Error) {
                            *cell = Action::Shift(target);
                        } else if *cell != Action::Shift(target) {
                            return None; // conflict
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

        Some(Lr {
            terms,
            rules,
            node_of,
            cols,
            eof_col,
            actions: action_rows.into_iter().flatten().collect(),
            gotos: goto_rows.into_iter().flatten().collect(),
            initial: 0,
        })
    }

    /// The tables as data, for emission and for `PARSO_DUMP`.
    pub fn plan(&self) -> LrPlan<'_, Ex, Pn, Pr, Nd> {
        LrPlan { lr: self }
    }

    /// The table tier of the reduce tape: the same decisions as
    /// [`Lr::parse`] with no tree built. The grammar-specific tier is the
    /// `parse_kinds` that `grammar!` emits.
    pub fn parse_tape<Pl>(
        &self,
        convert: &impl Fn(&Pl) -> Pn,
        tokens: &[Tok<Ex, Pl>],
        tape: &mut Vec<Reduction>,
    ) -> Result<(), ParseError<Ex, Pn>> {
        let mut state_stack = Vec::with_capacity(64);
        state_stack.push(self.initial);
        let mut pos = 0usize;
        loop {
            let col = if pos < tokens.len() {
                match &tokens[pos] {
                    Tok::Exact(e) => self.classify_exact(e),
                    Tok::Payload(pl) => self.classify_payload(&convert(pl)),
                }
            } else {
                Some(self.eof_col)
            };
            let state = *state_stack.last().expect("non-empty state stack");
            let Some(col) = col else {
                return Err(self.error_at(state, pos));
            };
            match self.actions[state as usize * self.cols + col as usize] {
                Action::Error => return Err(self.error_at(state, pos)),
                Action::Shift(next) => {
                    state_stack.push(next);
                    pos += 1;
                }
                Action::Accept => return Ok(()),
                Action::Reduce(r) => {
                    let rule = &self.rules[r as usize];
                    tape.push(Reduction {
                        rule: r as u16,
                        end: pos as u32,
                    });
                    state_stack.truncate(state_stack.len() - rule.syms.len());
                    let top = *state_stack.last().expect("non-empty state stack");
                    let next = self.gotos[top as usize * self.node_of.len() + rule.lhs as usize]
                        .expect("goto exists for reachable reduction");
                    state_stack.push(next);
                }
            }
        }
    }

    /// The failure for `state`/`pos`: the action row in terminal
    /// (column) order (cold path).
    fn error_at(&self, state: u32, pos: usize) -> ParseError<Ex, Pn> {
        let mut expected = Vec::new();
        for c in 0..self.cols {
            if matches!(self.actions[state as usize * self.cols + c], Action::Error) {
                continue;
            }
            if c as u32 == self.eof_col {
                expected.push(ExpectedTerm::Eof);
            } else {
                expected.push(match self.terms[c].clone() {
                    LrTerm::Exact(e) => ExpectedTerm::Exact(e),
                    LrTerm::Payload(p) => ExpectedTerm::Payload(p),
                });
            }
        }
        ParseError { pos, expected }
    }

    /// The single AST if the input parses (an LR(1) table without
    /// conflicts admits exactly one parse), or the failure position
    /// with the exact expected-terminal set.
    pub fn parse<Pl: Clone>(
        &self,
        convert: &impl Fn(&Pl) -> Pn,
        tokens: &[Tok<Ex, Pl>],
    ) -> Result<Ast<Pl, Nd, Pr>, ParseError<Ex, Pn>> {
        let mut state_stack = Vec::with_capacity(tokens.len() + 8);
        state_stack.push(self.initial);
        let mut values: Vec<Option<Ast<Pl, Nd, Pr>>> = Vec::with_capacity(tokens.len() + 8);
        let mut pos = 0usize;
        loop {
            let (col, payload) = if pos < tokens.len() {
                match &tokens[pos] {
                    Tok::Exact(e) => (self.classify_exact(e), None),
                    Tok::Payload(pl) => (
                        self.classify_payload(&convert(pl)),
                        Some(Ast::Terminal(pl.clone())),
                    ),
                }
            } else {
                (Some(self.eof_col), None)
            };
            let Some(col) = col else {
                // Token outside the grammar's terminals: the row says
                // what the grammar wanted instead. (Cold: the state
                // loads here so the hot path keeps its original order —
                // keeping `state` live across classification measured
                // seven percent slower on 40k tokens.)
                let state = *state_stack.last().expect("non-empty state stack");
                return Err(self.error_at(state, pos));
            };
            let state = *state_stack.last().expect("non-empty state stack");
            match self.actions[state as usize * self.cols + col as usize] {
                Action::Error => return Err(self.error_at(state, pos)),
                Action::Shift(next) => {
                    state_stack.push(next);
                    values.push(payload);
                    pos += 1;
                }
                Action::Accept => {
                    let ast = values
                        .pop()
                        .flatten()
                        .expect("start nonterminal value on accept");
                    return Ok(ast);
                }
                Action::Reduce(r) => {
                    let rule = &self.rules[r as usize];
                    let n = rule.syms.len();
                    let base = values.len() - n;
                    let mut children = Vec::with_capacity(n);
                    for (i, sym) in rule.syms.iter().enumerate() {
                        match sym {
                            LrSym::Term(t) => {
                                if matches!(self.terms[*t as usize], LrTerm::Payload(_)) {
                                    children.push(
                                        values[base + i]
                                            .take()
                                            .expect("payload terminal value"),
                                    );
                                }
                            }
                            LrSym::Nt(_) => {
                                children.push(
                                    values[base + i].take().expect("nonterminal value"),
                                );
                            }
                        }
                    }
                    let value = match &rule.key {
                        Some(prod) => Ast::NonTerminal {
                            node: self.node_of[rule.lhs as usize].clone(),
                            prod: prod.clone(),
                            children,
                        },
                        None => {
                            // Transparent link: exactly one child.
                            debug_assert_eq!(children.len(), 1);
                            children
                                .pop()
                                .expect("validated links carry exactly one nonterminal")
                        }
                    };
                    values.truncate(base);
                    state_stack.truncate(state_stack.len() - n);
                    let top = *state_stack.last().expect("non-empty state stack");
                    let next = self.gotos[top as usize * self.node_of.len() + rule.lhs as usize]
                        .expect("goto exists for reachable reduction");
                    state_stack.push(next);
                    values.push(Some(value));
                }
            }
        }
    }

    /// Terminal column of an exact token — compares by reference, no
    /// clone. `LrTerm::Exact` sorts before `LrTerm::Payload` (variant
    /// declaration order), which the comparators mirror.
    fn classify_exact(&self, e: &Ex) -> Option<u32> {
        self.terms
            .binary_search_by(|t| match t {
                LrTerm::Exact(x) => x.cmp(e),
                LrTerm::Payload(_) => Ordering::Greater,
            })
            .ok()
            .map(|i| i as u32)
    }

    fn classify_payload(&self, p: &Pn) -> Option<u32> {
        self.terms
            .binary_search_by(|t| match t {
                LrTerm::Exact(_) => Ordering::Less,
                LrTerm::Payload(x) => x.cmp(p),
            })
            .ok()
            .map(|i| i as u32)
    }
}

/// FIRST of a symbol sequence with a lookahead fallback; returns whether
/// the whole sequence is nullable.
fn first_seq(
    syms: &[LrSym],
    la: u32,
    nullable: &[bool],
    first: &[BTreeSet<u32>],
    out: &mut BTreeSet<u32>,
) -> bool {
    for sym in syms {
        match sym {
            LrSym::Term(t) => {
                out.insert(*t);
                return false;
            }
            LrSym::Nt(n) => {
                let n = *n as usize;
                out.extend(first[n].iter().copied());
                if !nullable[n] {
                    return false;
                }
            }
        }
    }
    out.insert(la);
    true
}

/// LR(1) closure.
fn closure<Pr>(
    mut items: BTreeSet<Item>,
    rules: &[LrRule<Pr>],
    nullable: &[bool],
    first: &[BTreeSet<u32>],
) -> BTreeSet<Item> {
    let mut work: Vec<Item> = items.iter().copied().collect();
    while let Some((r, dot, la)) = work.pop() {
        let Some(LrSym::Nt(n)) = rules[r as usize].syms.get(dot as usize) else {
            continue;
        };
        let mut lookaheads = BTreeSet::new();
        first_seq(
            &rules[r as usize].syms[dot as usize + 1..],
            la,
            nullable,
            first,
            &mut lookaheads,
        );
        for (ri, rule) in rules.iter().enumerate() {
            if rule.lhs != *n {
                continue;
            }
            for t in &lookaheads {
                let item = (ri as u32, 0, *t);
                if items.insert(item) {
                    work.push(item);
                }
            }
        }
    }
    items
}
