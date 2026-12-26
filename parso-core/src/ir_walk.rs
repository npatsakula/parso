//! The parser's IR as a walk needs it: the LR tables in cells of one
//! word, for a parser built while a program runs.
//!
//! A walk of tables waits on its loads: the state is read from a cell,
//! the cell from the state. So a cell says all of its step, and a step
//! is as few loads as the tables allow:
//!
//! - a reduction's cell has the rule, its length and its nonterminal;
//! - a row is a power of two wide, so a state is shifted to its row;
//! - where a state is left by one rule alone, whatever comes next, and
//!   the rule is of one symbol, the state under it is the one the walk
//!   is in already: the rule is written and the state gone on to with
//!   no load, and so for the rule after it. A shift's cell and a goto's
//!   have these rules and the state they end in.
//!
//! The last reduces before it has looked at the next token, which a
//! state left by one rule does on some tokens only. No token is shifted
//! that the tables refuse, a shift being of a token that may follow
//! what is on the stack; the walk is refused at the same token, having
//! written rules more. So where it is refused it says only at which
//! token, and what could have stood there is asked of the tables it was
//! made of, cold.

use crate::lr::{Action, Lr};
use crate::tape::Reduction;

const KIND: u64 = 3;
const SHIFT: u64 = 1;
const REDUCE: u64 = 2;
const ACCEPT: u64 = 3;

/// The states, the rules after a step and a rule's length that a cell
/// has bits for.
const STATES: usize = 1 << 21;
const AFTER: usize = 255;
const LEN: usize = 1 << 13;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseIr {
    /// `[state << col_bits | col]`. A shift is a [`landing`]; a
    /// reduction the rule from bit 2, its length from bit 19, its
    /// nonterminal from bit 32.
    cells: Box<[u64]>,
    /// `[state << nt_bits | nt]`, a [`landing`].
    gotos: Box<[u64]>,
    /// The rules of the landings, one's after another's.
    after: Box<[u16]>,
    col_bits: u32,
    nt_bits: u32,
    eof: usize,
    initial: u32,
}

/// The state a step ends in from bit 2, how many rules are written on
/// the way to it from bit 24, and where in `after` they are from bit 32.
fn landing(state: u32, rules: &[u16], after: &mut Vec<u16>) -> u64 {
    let start = after.len() as u64;
    after.extend_from_slice(rules);
    (state as u64) << 2 | (rules.len() as u64) << 24 | start << 32
}

impl ParseIr {
    /// The IR of tables, or `None` where a cell has no bits for them.
    pub fn of<Ex: Ord + Clone, Pn: Ord + Clone, Pr: Ord + Clone, Nd: Ord + Clone>(lr: &Lr<Ex, Pn, Pr, Nd>) -> Option<ParseIr> {
        let plan = lr.plan();
        let (states, cols, nts) = (plan.states(), plan.cols(), plan.nonterminals());
        if states > STATES || plan.rules() > 1 << 16 || (0..plan.rules()).any(|rule| plan.rule_len(rule) >= LEN) {
            return None;
        }
        // The rule a state is left by whatever comes next, of one symbol.
        let alone: Vec<Option<u32>> = (0..states)
            .map(|state| {
                let mut rules = (0..cols).filter_map(|col| match plan.action(state, col) {
                    Action::Error => None,
                    Action::Reduce(rule) => Some(Some(rule)),
                    _ => Some(None),
                });
                let first = rules.next()??;
                (rules.all(|rule| rule == Some(first)) && plan.rule_len(first as usize) == 1).then_some(first)
            })
            .collect();
        let mut after = Vec::new();
        // From `under`, gone on to `next`: the rules that follow of themselves.
        let mut land = |under: usize, mut next: u32| {
            let mut rules = Vec::new();
            while let Some(rule) = alone[next as usize] {
                // The augmented start is no nonterminal of the gotos.
                let nt = plan.rule_lhs(rule as usize);
                let Some(on) = (nt < nts).then(|| plan.goto(under, nt)).flatten() else { break };
                if rules.len() == AFTER {
                    break;
                }
                rules.push(rule as u16);
                next = on;
            }
            landing(next, &rules, &mut after)
        };
        let (col_bits, nt_bits) = (cols.next_power_of_two().trailing_zeros(), nts.max(1).next_power_of_two().trailing_zeros());
        let mut cells = vec![0; states << col_bits].into_boxed_slice();
        let mut gotos = vec![0; states << nt_bits].into_boxed_slice();
        for state in 0..states {
            for col in 0..cols {
                cells[state << col_bits | col] = match plan.action(state, col) {
                    Action::Error => 0,
                    Action::Shift(next) => land(state, next) | SHIFT,
                    Action::Reduce(rule) => {
                        let rule = rule as usize;
                        (rule as u64) << 2 | (plan.rule_len(rule) as u64) << 19 | (plan.rule_lhs(rule) as u64) << 32 | REDUCE
                    }
                    Action::Accept => ACCEPT,
                };
            }
            for nt in 0..nts {
                if let Some(next) = plan.goto(state, nt) {
                    gotos[state << nt_bits | nt] = land(state, next);
                }
            }
        }
        Some(ParseIr { cells, gotos, after: after.into(), col_bits, nt_bits, eof: cols - 1, initial: plan.initial() })
    }

    /// How many shifts and gotos there are, and how many of them go on
    /// through a rule with no load.
    pub fn census(&self) -> (usize, usize) {
        let steps = self.cells.iter().filter(|cell| *cell & KIND == SHIFT).chain(self.gotos.iter().filter(|cell| **cell != 0));
        steps.fold((0, 0), |(all, on), cell| (all + 1, on + usize::from(cell >> 24 & 0xFF != 0)))
    }

    /// The reductions of `kinds`, each kind's column by `col_of`, a kind
    /// with none being a token no rule takes; or the token the tables
    /// refuse, `kinds.len()` where it is the end they refuse. What is
    /// written to a tape that is refused is not the tables' own.
    pub fn walk(&self, kinds: &[u32], col_of: &[u32], tape: &mut Vec<Reduction>) -> Result<(), usize> {
        let mut stack: Vec<u32> = Vec::with_capacity(64);
        stack.push(self.initial);
        let mut state = self.initial as usize;
        let mut pos = 0;
        loop {
            let col = match kinds.get(pos) {
                Some(kind) => match col_of.get(*kind as usize) {
                    Some(col) if (*col as usize) < self.eof => *col as usize,
                    _ => return Err(pos),
                },
                None => self.eof,
            };
            let mut cell = self.cells[state << self.col_bits | col];
            while cell & KIND == REDUCE {
                tape.push(Reduction { rule: (cell >> 2) as u16, end: pos as u32 });
                stack.truncate(stack.len() - (cell >> 19 & (LEN as u64 - 1)) as usize);
                let under = *stack.last().expect("the start is under every rule") as usize;
                state = self.land(self.gotos[under << self.nt_bits | (cell >> 32) as usize], pos, tape);
                stack.push(state as u32);
                cell = self.cells[state << self.col_bits | col];
            }
            match cell & KIND {
                SHIFT => {
                    pos += 1;
                    state = self.land(cell, pos, tape);
                    stack.push(state as u32);
                }
                ACCEPT => return Ok(()),
                _ => return Err(pos),
            }
        }
    }

    #[inline(always)]
    fn land(&self, landing: u64, pos: usize, tape: &mut Vec<Reduction>) -> usize {
        let rules = (landing >> 24 & 0xFF) as usize;
        if rules != 0 {
            let start = (landing >> 32) as usize;
            tape.extend(self.after[start..start + rules].iter().map(|rule| Reduction { rule: *rule, end: pos as u32 }));
        }
        (landing >> 2) as usize & (STATES - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cfg::{Grammar, Sym};

    /// Sums of products with brackets: rules of one symbol down the
    /// tiers, and rules of three.
    fn sums() -> Lr<char, &'static str, u8, &'static str> {
        use Sym::{Exact as E, NonTerm as N, Payload as P};
        let g = Grammar::from_prods([
            ("sum", "sum", Some(0), vec![N("sum"), E('+'), N("product")]),
            ("sum", "sum", Some(1), vec![N("product")]),
            ("product", "product", Some(2), vec![N("product"), E('*'), N("atom")]),
            ("product", "product", Some(3), vec![N("atom")]),
            ("atom", "atom", Some(4), vec![P("n")]),
            ("atom", "atom", Some(5), vec![E('('), N("sum"), E(')')]),
        ])
        .expect("a grammar");
        Lr::try_compile(&g, &"sum").expect("LR(1)")
    }

    #[test]
    fn the_walk_writes_the_tapes_of_the_tables() {
        let lr = sums();
        let ir = ParseIr::of(&lr).expect("cells hold it");
        let (steps, on) = ir.census();
        assert!(on > 0 && on < steps, "{on} of {steps}");
        let plan = lr.plan();
        let col = |c: char| (0..plan.cols() - 1).find(|col| match plan.term(*col) {
            crate::lr::ExpectedTerm::Exact(e) => e == c,
            crate::lr::ExpectedTerm::Payload(_) => c == 'n',
            crate::lr::ExpectedTerm::Eof => false,
        });
        // A kind is its column; one kind more has none.
        let col_of: Vec<u32> = (0..plan.cols() as u32 - 1).chain([u32::MAX]).collect();
        let none = plan.cols() as u32 - 1;
        // Every text of seven of these, so every refusal a short text has.
        let alphabet = ['n', '+', '*', '(', ')', '?'];
        let (mut taken, mut refused) = (0, 0);
        for len in 0..=7u32 {
            for mut code in 0..alphabet.len().pow(len) {
                let kinds: Vec<u32> = (0..len)
                    .map(|_| {
                        let c = alphabet[code % alphabet.len()];
                        code /= alphabet.len();
                        col(c).map_or(none, |col| col as u32)
                    })
                    .collect();
                let cols: Vec<u32> = kinds.iter().map(|kind| col_of[*kind as usize]).collect();
                let (mut by_tables, mut by_ir) = (Vec::new(), Vec::new());
                match (lr.parse_cols(&cols, &mut by_tables), ir.walk(&kinds, &col_of, &mut by_ir)) {
                    (Ok(()), Ok(())) => {
                        assert_eq!(by_tables, by_ir, "{kinds:?}");
                        taken += 1;
                    }
                    (Err(e), Err(pos)) => {
                        assert_eq!(e.pos, pos, "{kinds:?}");
                        refused += 1;
                    }
                    (tables, ir) => panic!("{kinds:?}: the tables {tables:?}, the IR {ir:?}"),
                }
            }
        }
        assert!(taken > 30 && refused > 100_000, "{taken} taken, {refused} refused");
        // A kind past the table is a token no rule takes.
        assert_eq!(ir.walk(&[99], &col_of, &mut Vec::new()), Err(0));
    }
}
