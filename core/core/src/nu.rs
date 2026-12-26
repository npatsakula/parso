//! A static unambiguity proof stronger than LR(1): the noncanonical
//! unambiguity test of Schmitz, "Conservative Ambiguity Detection in
//! Context-Free Grammars" (ICALP 2007).
//!
//! Two parse trees of one sentence are two bracketed sentences that
//! agree once the brackets are erased. The test walks PAIRS of grammar
//! positions reachable by reading a common prefix, over a finite
//! automaton of positions (LR items, optionally with one symbol of
//! lookahead). A nonterminal is crossed in one step — both trees spell
//! the same nonterminal, so they spell its language exactly, rather
//! than a regular approximation of it — and a reduction is followed
//! only where the trees conflict. If no pair path through a conflict
//! reaches the end of the sentence, no two trees exist (Theorem 2).
//!
//! The answer is conservative in one direction: `Proven` is a proof;
//! anything else is only "could not prove". Theorem 5 gives LR(k) ⇒
//! NU(item_k), and the inclusion is strict: `S → A | Bₙ` with `A → A a a
//! | a` and `Bₙ` spelling `a^(2^n)` needs LR(2ⁿ) yet passes with item_0,
//! and `S → A C | B C b; A → a; B → a; C → c C b | c b` is not even
//! LR-Regular yet passes too. Palindromes are the known false positive.
//!
//! This is a proof only. Grammars it clears still parse on the forest
//! engine; no deterministic parser comes out of it.
//!
//! Two deliberate departures from `mac`, the conflict move, as published:
//!
//! * The text restricts the concurrent side to reading a terminal next,
//!   which on its face misses reduce/reduce conflicts (`S → B | C; B →
//!   a; C → a`), though the proof of Lemma 2 needs them. Here a different
//!   reduction next also counts, which is what the companion tool paper's
//!   prose says. More conflicts can only add false positives.
//! * With lookahead, a conflict must agree on it: the reducing side's
//!   next terminal is its item's lookahead, and both sides spell one
//!   sentence, so the other side's next move has to expect the same
//!   terminal. This removes only paths no two trees can take, and it
//!   makes Theorem 5 hold by construction for k = 1: before any conflict
//!   a pair's items share an LR(1) state, so a conflict here IS an LR(1)
//!   table conflict, and conflict-free tables mean no conflicted pair.
//!
//! `tests/ambiguity.rs` checks the result against the parser and against
//! Theorem 5 on random grammars.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::collections::VecDeque;
use std::fmt;

use crate::cfg::{Ambiguity, Checked, Grammar, NodeNts, Prods, Sym, Tok};
use crate::lr::{Lowered, LrSym, Term, lower};
use crate::re::spend;

/// Cap on visited position pairs. Past it the answer is "not proven",
/// never "proven".
const PAIR_CAP: usize = 2_000_000;

/// How long a counterexample [`Checked::certify`](crate::cfg::Checked::certify)
/// searches for once the
/// proofs decline, in terminals.
pub(crate) const CERTIFY_SEARCH_LIMIT: usize = 8;

/// A grammar position: `lhs → before • after`. `lhs` is `None` for the
/// augmented start rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Position<Ex, Pn, Nt> {
    pub lhs: Option<Nt>,
    pub rhs: Vec<Sym<Ex, Pn, Nt>>,
    pub dot: usize,
}

impl<Ex: fmt::Debug, Pn: fmt::Debug, Nt: fmt::Debug> fmt::Display for Position<Ex, Pn, Nt> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.lhs {
            Some(nt) => write!(f, "{nt:?} →")?,
            None => write!(f, "start →")?,
        }
        for (i, sym) in self.rhs.iter().enumerate() {
            if i == self.dot {
                write!(f, " •")?;
            }
            match sym {
                Sym::Exact(e) => write!(f, " {e:?}")?,
                Sym::Payload(p) => write!(f, " {p:?}")?,
                Sym::NonTerm(n) => write!(f, " {n:?}")?,
            }
        }
        if self.dot >= self.rhs.len() {
            write!(f, " •")?;
        }
        Ok(())
    }
}

/// The outcome of one run of the test.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NuVerdict<Ex, Pn, Nt> {
    /// No two parse trees of one sentence exist.
    Proven,
    /// The test reached the end of a sentence through this conflict:
    /// the two positions may be two trees of one sentence, or the
    /// approximation may be too coarse to tell.
    Unproven {
        conflict: (Position<Ex, Pn, Nt>, Position<Ex, Pn, Nt>),
    },
    /// The pair cap ran out.
    OverBudget,
}

/// What [`Checked::certify`](crate::cfg::Checked) established about a grammar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Certificate<Ex, Pn, Nt, Pr> {
    /// A nonterminal derives itself again, `a ⇒+ a`, through these
    /// productions, each with its nonterminal: a step is a production
    /// with the next nonterminal where all around it derives the empty
    /// text. A sentence of it has trees without number, and no table
    /// serves it; said first, as what no proof could clear and no
    /// search would find.
    Cyclic(Vec<(Nt, Option<Pr>)>),
    /// `start` derives no terminal string.
    EmptyLanguage,
    /// Proven unambiguous: canonical LR(1) tables build, and the O(n)
    /// parser serves it.
    Lr1,
    /// Proven unambiguous by the noncanonical test with this much
    /// lookahead; the forest engine serves it.
    Noncanonical { lookahead: usize },
    /// Disproven: this string has two or more trees.
    Ambiguous(Vec<Tok<Ex, Pn>>),
    /// Neither. It may be unambiguous, but nothing here shows that.
    Unproven {
        /// The conflict the test could not clear (`None` if it ran out
        /// of budget before finding one).
        conflict: Option<(Position<Ex, Pn, Nt>, Position<Ex, Pn, Nt>)>,
        /// Every string of at most this many terminals was checked and
        /// has one tree.
        searched: usize,
    },
}

impl<Ex, Pn, Nt, Pr, Nd> Grammar<Ex, Pn, Nt, Pr, Nd>
where
    Ex: Ord + Clone,
    Pn: Ord + Clone,
    Nt: Ord + Clone + fmt::Debug,
    Pr: Ord + Clone,
    Nd: Ord + Clone,
{
    /// Runs the noncanonical unambiguity test with `lookahead` symbols
    /// of position lookahead (0 or 1; anything larger is treated as 1),
    /// of the grammar `checked` holds.
    pub fn noncanonically_unambiguous(
        &self,
        checked: &Checked<'_, Ex, Pn, Nt, Pr, Nd>,
        lookahead: usize,
    ) -> NuVerdict<Ex, Pn, Nt> {
        let lowered = lower(checked);
        let nts: Vec<Nt> = self.all_nts().into_iter().cloned().collect();
        run(&lowered, &nts, lookahead > 0)
    }

    /// Tries to settle the grammar's ambiguity, strongest answers first:
    /// a cycle ([`Grammar::cycle`]), emptiness, the LR(1) tables, the
    /// noncanonical test without and then with lookahead, and finally a
    /// search for a counterexample.
    ///
    /// Only [`Certificate::Lr1`] and [`Certificate::Noncanonical`] are
    /// proofs. A clean search is not one, which is exactly the point:
    /// it is what makes a grammar ambiguous at nine tokens look fine at
    /// eight.
    ///
    /// The full proof as one call; the crate's own tests use it. A
    /// caller that ran the LR(1) construction itself passes what it
    /// found to
    /// [`Checked::certify`](crate::cfg::Checked::certify).
    #[cfg(test)]
    pub fn certify(checked: &Checked<'_, Ex, Pn, Nt, Pr, Nd>) -> Certificate<Ex, Pn, Nt, Pr>
    where
        Pn: PartialEq,
    {
        checked.certify(crate::lr::Lr::diagnose(checked).is_none())
    }
}

/// Every nonterminal of the grammar with its productions, over the
/// nodes in their order.
fn prods_of<Nd: Ord, Nt: Ord, Ex, Pn, Pr>(nodes: &BTreeMap<Nd, NodeNts<Ex, Pn, Nt, Pr>>) -> impl Iterator<Item = (&Nt, &Prods<Ex, Pn, Nt, Pr>)> {
    nodes.values().flat_map(|nts| nts.iter())
}

impl<Ex, Pn, Nt, Pr, Nd> Grammar<Ex, Pn, Nt, Pr, Nd>
where
    Ex: Ord + Clone,
    Pn: Ord + Clone,
    Nt: Ord + Clone,
    Pr: Ord + Clone,
    Nd: Ord + Clone,
{
    /// A cycle of the grammar: a nonterminal derived of itself again,
    /// `a ⇒+ a`, as the productions it goes through, each with its
    /// nonterminal, the first found among the nonterminals in the
    /// grammar's order. A step is a production with the next
    /// nonterminal where all around it derives the empty text — `a → a`
    /// as `a → b, b → a`, and `a → a a | ε` with the other `a` nothing —
    /// so a cycle is a sentence with trees without number, and no LR
    /// table serves a grammar with one. `None` where there is none.
    pub fn cycle(&self) -> Option<Vec<(Nt, Option<Pr>)>> {
        // What derives the empty text: a production of it whose symbols
        // all do.
        let mut nullable: BTreeSet<&Nt> = BTreeSet::new();
        let mut grew = true;
        while grew {
            grew = false;
            for (nt, prods) in prods_of(&self.nodes) {
                if !nullable.contains(nt)
                    && prods.values().any(|syms| syms.iter().all(|sym| matches!(sym, Sym::NonTerm(n) if nullable.contains(n))))
                {
                    nullable.insert(nt);
                    grew = true;
                }
            }
        }
        // A step from a nonterminal to one in its productions with
        // nothing but what derives the empty text around it.
        let mut steps: BTreeMap<&Nt, Vec<(&Nt, &Option<Pr>)>> = BTreeMap::new();
        for (nt, prods) in prods_of(&self.nodes) {
            for (prod, syms) in prods {
                for (at, sym) in syms.iter().enumerate() {
                    let Sym::NonTerm(next) = sym else { continue };
                    let mut around = syms[..at].iter().chain(&syms[at + 1..]);
                    if around.all(|sym| matches!(sym, Sym::NonTerm(n) if nullable.contains(n)))
                        && !steps.get(nt).is_some_and(|took| took.contains(&(next, prod)))
                    {
                        steps.entry(nt).or_default().push((next, prod));
                    }
                }
            }
        }
        // Depth first from each nonterminal, the edges taken in a path
        // whose nonterminals are distinct; one walked whole with no
        // cycle under it is not walked again. The path is the edges by
        // which `from` was reached, so a step back to `from` itself is
        // a cycle of one, and one to a nonterminal of the path the
        // path's from there.
        fn walk<'g, Nt: Ord, Pr: Clone>(steps: &BTreeMap<&'g Nt, Vec<(&'g Nt, &'g Option<Pr>)>>, from: &'g Nt, path: &mut Vec<(&'g Nt, &'g Option<Pr>)>, done: &mut BTreeSet<&'g Nt>) -> Option<Vec<(&'g Nt, Option<Pr>)>> {
            let taken = |edges: &[(&'g Nt, &'g Option<Pr>)]| edges.iter().map(|(nt, prod)| (*nt, (**prod).clone())).collect::<Vec<(&'g Nt, Option<Pr>)>>();
            for (next, prod) in steps.get(from).into_iter().flatten() {
                if next == &from {
                    return Some(taken(&[(from, *prod)]));
                }
                if let Some(at) = path.iter().position(|(nt, _)| *nt == *next) {
                    path.push((from, *prod));
                    return Some(taken(&path[at..]));
                }
                if done.contains(*next) {
                    continue;
                }
                path.push((from, *prod));
                if let Some(cycle) = walk(steps, next, path, done) {
                    return Some(cycle);
                }
                path.pop();
            }
            done.insert(from);
            None
        }
        let (mut path, mut done) = (Vec::new(), BTreeSet::new());
        self.all_nts().into_iter().find_map(|nt| walk(&steps, nt, &mut path, &mut done)).map(|cycle| cycle.into_iter().map(|(nt, prod)| (nt.clone(), prod)).collect())
    }
}

impl<'g, Ex, Pn, Nt, Pr, Nd> Checked<'g, Ex, Pn, Nt, Pr, Nd>
where
    Ex: Ord + Clone,
    Pn: Ord + Clone,
    Nt: Ord + Clone + fmt::Debug,
    Pr: Ord + Clone,
    Nd: Ord + Clone,
{
    /// The certificate of a grammar whose LR(1) construction was
    /// run already, by the caller that keeps the tables: `lr1` is
    /// whether it gave them.
    pub fn certify(&self, lr1: bool) -> Certificate<Ex, Pn, Nt, Pr>
    where
        Pn: PartialEq,
    {
        let grammar = self.grammar();
        let start = self.start();
        if let Some(cycle) = grammar.cycle() {
            return Certificate::Cyclic(cycle);
        }
        if grammar.language_is_empty(start) {
            return Certificate::EmptyLanguage;
        }
        if lr1 {
            return Certificate::Lr1;
        }
        let mut conflict = None;
        for lookahead in 0..=1 {
            match grammar.noncanonically_unambiguous(self, lookahead) {
                NuVerdict::Proven => return Certificate::Noncanonical { lookahead },
                // The later, finer run's conflict is the sharper report.
                NuVerdict::Unproven { conflict: c } => conflict = Some(c),
                NuVerdict::OverBudget => {}
            }
        }
        let searched = match grammar.check_ambiguity(start, CERTIFY_SEARCH_LIMIT) {
            Ok(Ambiguity::Ambiguous(witness)) => return Certificate::Ambiguous(witness),
            Ok(Ambiguity::Inconclusive { reached }) => reached,
            _ => CERTIFY_SEARCH_LIMIT,
        };
        Certificate::Unproven { conflict, searched }
    }
}

/// (rule, dot, lookahead column; 0 when the run has no lookahead).
type Item = (u32, u32, u32);

/// What a state's next step reads.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Next {
    Sym(Label),
    Reduce(u32),
    Done,
}

/// A shift label: terminal or nonterminal index.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Label {
    Term(u32),
    Nt(u32),
}

struct State {
    item: Item,
    next: Next,
    /// The `next` shift's target.
    shift: Option<u32>,
    /// `d_j` moves into the rules of the nonterminal after the dot.
    derive: Vec<u32>,
    /// `r_i` moves out to the parents, when the dot is at the end.
    reduce: Vec<u32>,
    /// Through `d*`, these terminals come next.
    sees_terminals: BTreeSet<u32>,
    /// Through `d*`, these reductions come next, with their lookaheads.
    sees_reductions: BTreeSet<(u32, u32)>,
}

impl State {
    /// `mac`'s side condition: taking reduction `rule` with lookahead
    /// `la` on the other side conflicts with something this state does
    /// next.
    fn conflicts_with(&self, rule: u32, la: u32, look: bool) -> bool {
        if look {
            self.sees_terminals.contains(&la)
                || self.sees_reductions.iter().any(|&(j, l)| j != rule && l == la)
        } else {
            !self.sees_terminals.is_empty()
                || self.sees_reductions.iter().any(|&(j, _)| j != rule)
        }
    }
}

/// One side of a pair: state, and whether it may skip a reduction (it
/// followed a `d` since the last conflict).
type Side = (u32, bool);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Pair {
    a: Side,
    b: Side,
    conflicted: bool,
}

impl Pair {
    /// The relations are symmetric, so a pair and its mirror are one.
    fn new(a: Side, b: Side, conflicted: bool) -> Self {
        if a <= b {
            Pair { a, b, conflicted }
        } else {
            Pair { a: b, b: a, conflicted }
        }
    }
}

/// FIRST of `beta` followed by the column `follow`.
fn first_of<Ex, Pn, Pr>(lowered: &Lowered<Ex, Pn, Pr>, beta: &[LrSym], follow: u32) -> BTreeSet<u32> {
    let (mut out, empty) = lowered.first_of(beta);
    if empty {
        out.insert(follow);
    }
    out
}

/// `None` once the work given is spent (see [`crate::re::bounded_by`]):
/// an item, a state and a step of the closure each cost one.
fn build_states<Ex, Pn, Pr>(lowered: &Lowered<Ex, Pn, Pr>, look: bool) -> Option<(Vec<State>, u32, u32)> {
    let rules = &lowered.rules;
    // The extended grammar: S' → S $. The `$` is the end-of-input column.
    let syms_of = |r: u32| -> Vec<LrSym> {
        let mut syms = rules[r as usize].syms.clone();
        if r == 0 {
            syms.push(LrSym::Term(lowered.eof_col));
        }
        syms
    };
    let rule_syms: Vec<Vec<LrSym>> = (0..rules.len() as u32).map(syms_of).collect();

    let mut rules_of: Vec<Vec<u32>> = vec![Vec::new(); lowered.n_nts];
    for (r, rule) in rules.iter().enumerate().skip(1) {
        rules_of[rule.lhs as usize].push(r as u32);
    }

    let derive_targets = |item: Item| -> Vec<Item> {
        let (r, dot, la) = item;
        let syms = &rule_syms[r as usize];
        let Some(LrSym::Nt(b)) = syms.get(dot as usize) else {
            return Vec::new();
        };
        let looks: Vec<u32> = if look {
            first_of(lowered, &syms[dot as usize + 1..], la)
                .into_iter()
                .collect()
        } else {
            vec![0]
        };
        let mut out = Vec::new();
        for &j in &rules_of[*b as usize] {
            for &l in &looks {
                out.push((j, 0, l));
            }
        }
        out
    };

    // The forward-reachable items: a reduction may only return to a
    // position some derivation could have descended from.
    let start_item: Item = (0, 0, if look { lowered.eof_col } else { 0 });
    let end_item: Item = (0, rule_syms[0].len() as u32, start_item.2);
    let mut index: BTreeMap<Item, u32> = BTreeMap::from([(start_item, 0)]);
    let mut items = vec![start_item];
    let mut cursor = 0;
    while cursor < items.len() {
        let item = items[cursor];
        cursor += 1;
        // An item is a state and its entries: some sixteen words held.
        if !spend(16) {
            return None;
        }
        let (r, dot, la) = item;
        let mut succ = derive_targets(item);
        if (dot as usize) < rule_syms[r as usize].len() {
            succ.push((r, dot + 1, la));
        }
        for s in succ {
            index.entry(s).or_insert_with(|| {
                items.push(s);
                (items.len() - 1) as u32
            });
        }
    }

    // parents[nt] = the items with the dot just before nt.
    let mut parents: Vec<Vec<Item>> = vec![Vec::new(); lowered.n_nts];
    for &(r, dot, la) in &items {
        if let Some(LrSym::Nt(b)) = rule_syms[r as usize].get(dot as usize) {
            parents[*b as usize].push((r, dot, la));
        }
    }

    let mut states: Vec<State> = items
        .iter()
        .map(|&item| {
            let (r, dot, la) = item;
            let syms = &rule_syms[r as usize];
            let (next, shift) = match syms.get(dot as usize) {
                Some(sym) => {
                    let label = match sym {
                        LrSym::Term(t) => Label::Term(*t),
                        LrSym::Nt(n) => Label::Nt(*n),
                    };
                    (Next::Sym(label), Some(index[&(r, dot + 1, la)]))
                }
                None if r == 0 => (Next::Done, None),
                None => (Next::Reduce(r), None),
            };
            let derive: Vec<u32> = derive_targets(item).iter().map(|t| index[t]).collect();
            let reduce = match next {
                Next::Reduce(_) => {
                    let lhs = rules[r as usize].lhs as usize;
                    // Each parent's lookahead is worked out again here.
                    if !spend(1 + derive.len() as u64 + parents[lhs].len() as u64) {
                        return None;
                    }
                    parents[lhs]
                        .iter()
                        .filter(|&&(p, d, pl)| {
                            !look
                                || first_of(lowered, &rule_syms[p as usize][d as usize + 1..], pl).contains(&la)
                        })
                        .map(|&(p, d, pl)| index[&(p, d + 1, pl)])
                        .collect()
                }
                _ => Vec::new(),
            };
            let sees_terminals = match next {
                Next::Sym(Label::Term(t)) => BTreeSet::from([t]),
                _ => BTreeSet::new(),
            };
            let sees_reductions = match next {
                Next::Reduce(r) => BTreeSet::from([(r, la)]),
                _ => BTreeSet::new(),
            };
            Some(State { item, next, shift, derive, reduce, sees_terminals, sees_reductions })
        })
        .collect::<Option<_>>()?;

    // The `d*` closure of what comes next.
    loop {
        let mut grew = false;
        for i in 0..states.len() {
            let derive = states[i].derive.clone();
            if !spend(1 + derive.len() as u64) {
                return None;
            }
            for t in derive {
                let t = t as usize;
                if t == i {
                    continue;
                }
                let terminals = states[t].sees_terminals.clone();
                let reductions = states[t].sees_reductions.clone();
                spend((terminals.len() + reductions.len()) as u64);
                let s = &mut states[i];
                for x in terminals {
                    grew |= s.sees_terminals.insert(x);
                }
                for r in reductions {
                    grew |= s.sees_reductions.insert(r);
                }
            }
        }
        if !grew {
            break;
        }
    }

    let end = index
        .get(&end_item)
        .copied()
        .expect("the augmented rule's end is reachable by shifting");
    Some((states, 0, end))
}

fn run<Ex, Pn, Nt, Pr>(
    lowered: &Lowered<Ex, Pn, Pr>,
    nts: &[Nt],
    look: bool,
) -> NuVerdict<Ex, Pn, Nt>
where
    Ex: Clone,
    Pn: Clone,
    Nt: Clone,
{
    let Some((states, start, end)) = build_states(lowered, look) else {
        return NuVerdict::OverBudget;
    };

    let start_pair = Pair::new((start, true), (start, true), false);
    let mut parent: HashMap<Pair, Pair> = HashMap::new();
    parent.insert(start_pair, start_pair);
    let mut queue = VecDeque::from([start_pair]);

    while let Some(pair) = queue.pop_front() {
        if parent.len() > PAIR_CAP || !spend(1) {
            return NuVerdict::OverBudget;
        }
        let (a, ab) = pair.a;
        let (b, bb) = pair.b;
        if pair.conflicted && a == end && b == end {
            return NuVerdict::Unproven {
                conflict: conflict_on_path(&parent, pair, &states, lowered, nts),
            };
        }
        let mut push = |x: Side, y: Side, conflicted: bool| {
            spend(1);
            let p = Pair::new(x, y, conflicted);
            if let std::collections::hash_map::Entry::Vacant(v) = parent.entry(p) {
                spend(8);
                v.insert(pair);
                queue.push_back(p);
            }
        };
        let (sa, sb) = (&states[a as usize], &states[b as usize]);

        // mas: both sides read the same symbol.
        if let (Next::Sym(x), Next::Sym(y)) = (sa.next, sb.next)
            && x == y
        {
            let (ta, tb) = (
                sa.shift.expect("a Sym has a shift"),
                sb.shift.expect("a Sym has a shift"),
            );
            push((ta, ab), (tb, bb), pair.conflicted);
        }
        // mae: one side descends and may then skip reductions.
        for &t in &sa.derive {
            push((t, true), (b, bb), pair.conflicted);
        }
        for &t in &sb.derive {
            push((a, ab), (t, true), pair.conflicted);
        }
        // mar: both take the same reduction, once a side has lost the
        // right to skip it.
        if let (Next::Reduce(x), Next::Reduce(y)) = (sa.next, sb.next)
            && x == y
            && (!ab || !bb)
        {
            for &ta in &sa.reduce {
                for &tb in &sb.reduce {
                    push((ta, false), (tb, false), pair.conflicted);
                }
            }
        }
        // mac: one side reduces while the other does something else.
        if let Next::Reduce(i) = sa.next
            && sb.conflicts_with(i, sa.item.2, look)
        {
            for &t in &sa.reduce {
                push((t, false), (b, bb), true);
            }
        }
        if let Next::Reduce(i) = sb.next
            && sa.conflicts_with(i, sb.item.2, look)
        {
            for &t in &sb.reduce {
                push((a, ab), (t, false), true);
            }
        }
    }
    NuVerdict::Proven
}

/// The pair at which the path to the end of the sentence first
/// conflicted.
fn conflict_on_path<Ex, Pn, Nt, Pr>(
    parent: &HashMap<Pair, Pair>,
    end: Pair,
    states: &[State],
    lowered: &Lowered<Ex, Pn, Pr>,
    nts: &[Nt],
) -> (Position<Ex, Pn, Nt>, Position<Ex, Pn, Nt>)
where
    Ex: Clone,
    Pn: Clone,
    Nt: Clone,
{
    let mut cur = end;
    loop {
        let prev = parent[&cur];
        if !prev.conflicted {
            return (
                position(states[prev.a.0 as usize].item, lowered, nts),
                position(states[prev.b.0 as usize].item, lowered, nts),
            );
        }
        cur = prev;
    }
}

fn position<Ex, Pn, Nt, Pr>(
    (r, dot, _): Item,
    lowered: &Lowered<Ex, Pn, Pr>,
    nts: &[Nt],
) -> Position<Ex, Pn, Nt>
where
    Ex: Clone,
    Pn: Clone,
    Nt: Clone,
{
    let rule = &lowered.rules[r as usize];
    let rhs = rule
        .syms
        .iter()
        .map(|s| match s {
            LrSym::Term(t) => match &lowered.terms[*t as usize] {
                Term::Exact(e) => Sym::Exact(e.clone()),
                Term::Payload(p) => Sym::Payload(p.clone()),
            },
            LrSym::Nt(n) => Sym::NonTerm(nts[*n as usize].clone()),
        })
        .collect();
    Position {
        lhs: (r != 0).then(|| nts[rule.lhs as usize].clone()),
        rhs,
        dot: dot as usize,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lr::Lr;
    type G = Grammar<&'static str, &'static str, &'static str, String, &'static str>;

    /// `S = a B | c` — an uppercase word is a nonterminal, anything else
    /// a terminal. Every nonterminal is its own node.
    fn g(rules: &[(&'static str, &[&'static str])]) -> G {
        let mut count: BTreeMap<&str, usize> = BTreeMap::new();
        G::from_prods(rules.iter().map(|&(nt, syms)| {
            let i = count.entry(nt).or_default();
            *i += 1;
            let body = syms
                .iter()
                .map(|&s| {
                    if s.chars().next().is_some_and(char::is_uppercase) {
                        Sym::NonTerm(s)
                    } else {
                        Sym::Exact(s)
                    }
                })
                .collect();
            (nt, nt, Some(format!("p{i}")), body)
        }))
        .expect("valid grammar")
    }

    fn proven(g: &G, k: usize) -> bool {
        matches!(g.noncanonically_unambiguous(&g.checked(&"S").unwrap(), k), NuVerdict::Proven)
    }

    fn g3(n: usize) -> G {
        // S → A | B_n, A → A a a | a, B_1 → a a, B_i → B_{i-1} B_{i-1}.
        const NAMES: [&str; 4] = ["B", "C", "D", "E"];
        let mut rules: Vec<(&'static str, &[&'static str])> = vec![
            ("S", &["A"]),
            ("A", &["A", "a", "a"]),
            ("A", &["a"]),
            ("B", &["a", "a"]),
        ];
        rules.push(("S", std::slice::from_ref(&NAMES[n - 1])));
        const PAIRS: [[&str; 2]; 3] = [["B", "B"], ["C", "C"], ["D", "D"]];
        for i in 1..n {
            rules.push((NAMES[i], &PAIRS[i - 1]));
        }
        g(&rules)
    }

    fn g4(n: usize) -> G {
        // G3 with `S → B_n a`: an odd-length B sentence is also an A one.
        const NAMES: [&str; 4] = ["B", "C", "D", "E"];
        const TAILS: [[&str; 2]; 4] = [["B", "a"], ["C", "a"], ["D", "a"], ["E", "a"]];
        let mut rules: Vec<(&'static str, &[&'static str])> = vec![
            ("S", &["A"]),
            ("A", &["A", "a", "a"]),
            ("A", &["a"]),
            ("B", &["a", "a"]),
        ];
        rules.push(("S", &TAILS[n - 1]));
        const PAIRS: [[&str; 2]; 3] = [["B", "B"], ["C", "C"], ["D", "D"]];
        for i in 1..n {
            rules.push((NAMES[i], &PAIRS[i - 1]));
        }
        g(&rules)
    }

    // ---- the paper's Table 1 and its running grammars ----

    #[test]
    fn lr0_grammars_pass() {
        let g2 = g(&[("S", &["a", "A", "a"]), ("S", &["b", "A", "a"]), ("A", &["c"])]);
        assert!(proven(&g2, 0));
        let g7 = g(&[("S", &["A", "A"]), ("A", &["a", "A", "a"]), ("A", &["b"])]);
        assert!(proven(&g7, 0));
    }

    #[test]
    fn g3_needs_exponential_lr_but_passes_with_no_lookahead() {
        for n in 1..=3 {
            let grammar = g3(n);
            assert!(Lr::try_compile(&grammar.checked(&"S").unwrap()).is_none(), "n = {n}");
            assert!(proven(&grammar, 0), "n = {n}");
        }
    }

    #[test]
    fn g4_is_ambiguous_and_not_proven() {
        for n in 1..=3 {
            let grammar = g4(n);
            assert!(!proven(&grammar, 0), "n = {n}");
            assert!(!proven(&grammar, 1), "n = {n}");
            assert!(
                matches!(
                    grammar.check_ambiguity(&"S", 1 + (1usize << n)),
                    Ok(Ambiguity::Ambiguous(_))
                ),
                "n = {n}"
            );
        }
    }

    #[test]
    fn g5_is_not_lr_regular_but_passes() {
        let g5 = g(&[
            ("S", &["A", "C"]),
            ("S", &["B", "C", "b"]),
            ("A", &["a"]),
            ("B", &["a"]),
            ("C", &["c", "C", "b"]),
            ("C", &["c", "b"]),
        ]);
        assert!(Lr::try_compile(&g5.checked(&"S").unwrap()).is_none());
        assert!(proven(&g5, 0));
    }

    /// The paper's named false positive, and the price of a conservative
    /// test: palindromes are unambiguous, and not provably so here.
    #[test]
    fn palindromes_are_the_known_false_positive() {
        let g6 = g(&[
            ("S", &["a", "S", "a"]),
            ("S", &["b", "S", "b"]),
            ("S", &["a"]),
            ("S", &["b"]),
            ("S", &[]),
        ]);
        assert!(!proven(&g6, 0));
        assert!(!proven(&g6, 1));
        assert!(matches!(
            g6.check_ambiguity(&"S", 8),
            Ok(Ambiguity::SeemsUnambiguous)
        ));
    }

    #[test]
    fn g8_is_ambiguous_and_not_proven() {
        let g8 = g(&[
            ("S", &["a", "B", "c"]),
            ("S", &["a", "a", "B", "c"]),
            ("B", &["a", "b"]),
            ("B", &["b"]),
        ]);
        assert!(!proven(&g8, 0));
        assert!(!proven(&g8, 1));
    }

    /// The paper's English grammar: "she saw the man with a telescope".
    #[test]
    fn g1_is_ambiguous_and_not_proven() {
        let g1 = g(&[
            ("S", &["N", "V"]),
            ("N", &["d", "n"]),
            ("N", &["pn"]),
            ("N", &["N", "P"]),
            ("V", &["v", "N"]),
            ("V", &["V", "P"]),
            ("P", &["pr", "N"]),
        ]);
        assert!(!proven(&g1, 0));
        assert!(!proven(&g1, 1));
    }

    /// The tool paper's Standard ML subset: an unbounded-lookahead
    /// conflict that is fine, tangled with a dangling match that is not.
    #[test]
    fn the_sml_subset_is_not_proven() {
        let sml = g(&[
            ("S", &["fun", "F"]),
            ("F", &["W"]),
            ("F", &["F", "|", "W"]),
            ("W", &["vid", "T", "=", "E"]),
            ("T", &["O"]),
            ("T", &["T", "O"]),
            ("E", &["case", "E", "of", "M"]),
            ("E", &["vid"]),
            ("M", &["R"]),
            ("M", &["M", "|", "R"]),
            ("R", &["L", "=>", "E"]),
            ("L", &["vid", "O"]),
            ("O", &["vid"]),
        ]);
        assert!(!proven(&sml, 0));
        assert!(!proven(&sml, 1));
    }

    // ---- past the paper ----

    /// The widened conflict: a reduce/reduce on identical spellings.
    #[test]
    fn reduce_reduce_is_a_conflict() {
        let rr = g(&[("S", &["B"]), ("S", &["C"]), ("B", &["a"]), ("C", &["a"])]);
        assert!(!proven(&rr, 0));
        assert!(!proven(&rr, 1));
    }

    #[test]
    fn lr2_passes() {
        let lr2 = g(&[
            ("S", &["A", "x", "y"]),
            ("S", &["B", "x", "z"]),
            ("A", &["a"]),
            ("B", &["a"]),
        ]);
        assert!(Lr::try_compile(&lr2.checked(&"S").unwrap()).is_none());
        assert!(proven(&lr2, 0));
        assert_eq!(Grammar::certify(&lr2.checked(&"S").unwrap()), Certificate::Noncanonical { lookahead: 0 });
    }

    /// `parse` deduplicates over the least fixed point and calls this
    /// clean; a derivation-counting proof rightly declines it.
    #[test]
    fn tokenless_cycles_are_not_proven() {
        let cycle = g(&[("S", &[]), ("S", &["S", "S"])]);
        assert!(!proven(&cycle, 0));
        assert!(!proven(&cycle, 1));
    }

    /// A cycle is certified as one, before the rest of the ladder: a
    /// rule that is itself through an empty production, `S → S S | ε`,
    /// and through another rule — the productions it goes through; a
    /// rule that only recurses after a token is none, nor is a node's
    /// round of links with text between.
    #[test]
    fn a_cycle_is_certified_as_one() {
        let again = g(&[("S", &[]), ("S", &["S", "S"])]);
        let through = vec![("S", Some("p2".to_string()))];
        assert_eq!(again.cycle(), Some(through.clone()));
        assert_eq!(Grammar::certify(&again.checked(&"S").unwrap()), Certificate::Cyclic(through));
        let round = g(&[("S", &["A"]), ("A", &["S"]), ("A", &["a"])]);
        // From the first nonterminal of the grammar's order, `A` before `S`.
        assert_eq!(round.cycle(), Some(vec![("A", Some("p1".to_string())), ("S", Some("p1".to_string()))]));
        assert_eq!(g(&[("S", &["a"]), ("S", &["S", "a"])]).cycle(), None);
        assert_eq!(g(&[("S", &["A"]), ("A", &[]), ("A", &["a", "A"])]).cycle(), None);
        let linked = G::from_prods([
            ("X", "X", Some("x".to_string()), vec![Sym::Exact("x")]),
            ("A", "A1", Some("0".to_string()), vec![Sym::NonTerm("X")]),
            ("A", "A1", None, vec![Sym::Exact("("), Sym::NonTerm("A0"), Sym::Exact(")")]),
            ("A", "A0", None, vec![Sym::NonTerm("A1")]),
            ("A", "A0", Some("1".to_string()), vec![Sym::NonTerm("A1"), Sym::Exact("->"), Sym::NonTerm("A0")]),
        ])
        .unwrap();
        assert_eq!(linked.cycle(), None);
        assert_eq!(Grammar::certify(&linked.checked(&"A0").unwrap()), Certificate::Lr1);
    }

    // ---- the certificate ladder ----

    #[test]
    fn certify_walks_the_ladder() {
        let lr1 = g(&[("S", &["a", "S"]), ("S", &["b"])]);
        assert_eq!(Grammar::certify(&lr1.checked(&"S").unwrap()), Certificate::Lr1);

        let empty = g(&[("S", &["a", "S"])]);
        assert_eq!(Grammar::certify(&empty.checked(&"S").unwrap()), Certificate::EmptyLanguage);

        let assoc = g(&[("S", &["S", "+", "S"]), ("S", &["id"])]);
        assert_eq!(
            Grammar::certify(&assoc.checked(&"S").unwrap()),
            Certificate::Ambiguous(vec![
                Tok::Exact("id"),
                Tok::Exact("+"),
                Tok::Exact("id"),
                Tok::Exact("+"),
                Tok::Exact("id"),
            ])
        );

        let pal = g(&[
            ("S", &["a", "S", "a"]),
            ("S", &["b", "S", "b"]),
            ("S", &["a"]),
            ("S", &["b"]),
            ("S", &[]),
        ]);
        let Certificate::Unproven { conflict, searched } = Grammar::certify(&pal.checked(&"S").unwrap()) else {
            panic!("palindromes have no proof and no witness");
        };
        assert_eq!(searched, CERTIFY_SEARCH_LIMIT);
        let (x, y) = conflict.expect("the test found a conflict");
        assert!(x.dot >= x.rhs.len() || y.dot >= y.rhs.len(), "{x} / {y}");
    }

    #[test]
    fn positions_render_with_the_dot() {
        let rr = g(&[("S", &["B"]), ("S", &["C"]), ("B", &["a"]), ("C", &["a"])]);
        let NuVerdict::Unproven { conflict: (x, y) } = rr.noncanonically_unambiguous(&rr.checked(&"S").unwrap(), 0)
        else {
            panic!("reduce/reduce");
        };
        let shown = [x.to_string(), y.to_string()];
        assert!(shown.contains(&"\"B\" → \"a\" •".to_string()), "{shown:?}");
        assert!(shown.contains(&"\"C\" → \"a\" •".to_string()), "{shown:?}");
    }
}
