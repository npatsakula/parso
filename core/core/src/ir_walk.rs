//! The parser's IR: LR tables packed one 64-bit cell per state and
//! column, for a parser built while a program runs.
//!
//! A table-driven parse waits on its loads: the state is read from a
//! cell, the next cell from the state. So a cell holds everything its
//! step needs, and a step costs as few loads as the tables allow:
//!
//! - a reduction's cell has the rule, its length and its nonterminal;
//! - a row is a power of two wide, so a state is shifted to its row;
//! - if a state always reduces by the same one-symbol rule, whatever the
//!   next token, the walk writes that rule and moves to the goto target
//!   at once, with no load, and so on down a chain of such rules. A
//!   shift's cell and a goto's carry the chain's rules and the state it
//!   ends in.
//!
//! That last step reduces without looking at the next token, where
//! the tables reduce on some tokens only. So on an error the walk may
//! have written reductions the tables would not; it still fails at the
//! same token, since it never shifts a token the tables reject. A
//! failed walk therefore returns only the position of the failing
//! token. The expected tokens are computed afterwards, off the hot
//! path: [`refused`] walks the input again up to that token and returns
//! the stack, which equals the tables' stack except for the rules the
//! last shift reduced through.
//!
//! A [`Backend`] is a way of running the walk: [`Interp`], the walk of
//! the cells here, or one that compiles them. A handle is given one and
//! keeps the [`CompiledWalk`] it makes; a back end that declines leaves
//! the handle with the interpreter. A back end reads an IR by
//! [`ParseIr::cell`] and [`ParseIr::goto`], and may hold it to
//! [`ParseIr::verify`] first: that every state, rule and nonterminal a
//! cell names is one the IR has.

use crate::ir::{CompiledScan, LexIr};
use crate::lr::{Action, Col, Lr, Nt, ParseError, RuleId};
use crate::tape::Reduction;
use std::borrow::Cow;
use std::sync::Arc;

const KIND: u64 = 3;
const SHIFT: u64 = 1;
const REDUCE: u64 = 2;
const ACCEPT: u64 = 3;

/// The states, the rules after a step and a rule's length that a cell
/// has bits for.
const STATES: usize = 1 << 21;
const AFTER: usize = 255;
const LEN: usize = 1 << 13;

/// LR tables packed for a walk: one 64-bit cell per state and column.
/// Built from [`Lr`] tables by [`ParseIr::of`]; run by
/// [`ParseIr::walk`] or by a [`Backend`] that compiles it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseIr {
    /// `[state << col_bits | col]`. A shift is a [`landing`]; a
    /// reduction the rule from bit 2, its length from bit 19, its
    /// nonterminal from bit 32.
    cells: Cow<'static, [u64]>,
    /// `[state << nt_bits | nt]`, a [`landing`] marked as a shift is,
    /// or nothing.
    gotos: Cow<'static, [u64]>,
    /// The rules of the landings, one's after another's.
    after: Cow<'static, [u16]>,
    col_bits: u32,
    nt_bits: u32,
    eof: usize,
    nts: usize,
    rules: usize,
    initial: u32,
}

/// Where a shift or a goto ends: the state, and the rules of one symbol
/// written on the way to it, each with the state under it unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Landing<'a> {
    pub state: usize,
    pub rules: &'a [u16],
}

/// What a state does at a column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cell<'a> {
    Refuse,
    /// The token is taken.
    Shift(Landing<'a>),
    /// `len` states come off, and the state under them is gone on from
    /// by `nt`.
    Reduce { rule: RuleId, len: usize, nt: Nt },
    Accept,
}

/// A walk made of an IR and a table from a kind to its column: the
/// reductions of `kinds` after what `tape` has, or the token refused,
/// `kinds.len()` where it is the end. What is written to a tape that is
/// refused is nothing the tables say, and is the caller's to drop.
pub trait CompiledWalk: Send + Sync {
    fn walk(&self, kinds: &[u32], tape: &mut Vec<Reduction>) -> Result<(), usize>;

    /// The states on the stack once every token of `kinds` is taken,
    /// with no end of input after them; `None` where one is refused.
    /// What an error at `kinds.len()` is said from, by [`refused`].
    fn stack(&self, kinds: &[u32]) -> Option<Vec<u32>>;
}

/// Why a back end makes no walk of an IR: the machine is not one it
/// compiles for, or the IR is past what it takes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declined(pub String);

impl std::fmt::Display for Declined {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Declined {}

/// A way of running an IR.
pub trait Backend: Send + Sync {
    /// The walk of `ir`, a kind's column by `col_of`, a kind with none
    /// or past the table being a token no rule takes.
    fn walk(&self, ir: &ParseIr, col_of: &[u32]) -> Result<Arc<dyn CompiledWalk>, Declined>;

    /// The scan of `ir` with the kinds `ignored` says left out, which
    /// may keep the IR, shared. A back end that has none of its own
    /// gives the interpreter's.
    fn scan(&self, ir: &Arc<LexIr>, ignored: &[bool]) -> Result<Arc<dyn CompiledScan>, Declined> {
        Ok(Arc::new(crate::ir::Interpreted { ir: (**ir).clone(), ignored: ignored.into() }))
    }
}

/// The back end that is always there: [`ParseIr::walk`].
pub struct Interp;

struct Interpreted {
    ir: ParseIr,
    col_of: Box<[u32]>,
}

impl CompiledWalk for Interpreted {
    fn walk(&self, kinds: &[u32], tape: &mut Vec<Reduction>) -> Result<(), usize> {
        self.ir.walk(kinds, &self.col_of, tape)
    }

    fn stack(&self, kinds: &[u32]) -> Option<Vec<u32>> {
        self.ir.stack(kinds, &self.col_of)
    }
}

/// The error of a walk refused at token `pos`, `lr` being the tables its
/// IR was made of, `stack` the walk's once the tokens before `pos` are
/// taken ([`CompiledWalk::stack`]) and `last` the column of the one
/// before it. That stack is the tables' but at its top: where a shift
/// landed in a state left by one rule alone, of one symbol, the walk
/// wrote the rule and went on with no token looked at, where the tables
/// reduce only by the tokens that may follow. So the top is put back to
/// the state the shift led to, under which the tables ask each column.
#[cold]
pub fn refused<Ex: Ord + Clone, Pn: Ord + Clone, Pr: Ord + Clone, Nd: Ord + Clone>(
    lr: &Lr<Ex, Pn, Pr, Nd>,
    stack: &[u32],
    last: Option<u32>,
    pos: usize,
) -> crate::lr::ParseError<Ex, Pn> {
    use crate::lr::Walk;
    let mut stack = stack.to_vec();
    if let (Some(last), [.., under, top]) = (last, &mut stack[..])
        && let Action::Shift(to) = lr.plan().action(*under as usize, Col(last))
    {
        *top = to;
    }
    let plan = lr.plan();
    ParseError { pos, expected: lr.expected_over(plan.cols(), &stack).into_iter().map(|col| plan.term(Col(col as u32))).collect() }
}

impl Backend for Interp {
    fn walk(&self, ir: &ParseIr, col_of: &[u32]) -> Result<Arc<dyn CompiledWalk>, Declined> {
        Ok(Arc::new(Interpreted { ir: ir.clone(), col_of: col_of.into() }))
    }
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
        if states > STATES || plan.rules() > 1 << 16 || (0..plan.rules()).any(|rule| plan.rule_len(RuleId(rule as u16)) >= LEN) {
            return None;
        }
        // The rule a state is left by whatever comes next, of one symbol.
        let alone: Vec<Option<u32>> = (0..states)
            .map(|state| {
                let mut rules = (0..cols).filter_map(|col| match plan.action(state, Col(col as u32)) {
                    Action::Error => None,
                    Action::Reduce(rule) => Some(Some(rule)),
                    _ => Some(None),
                });
                let first = rules.next()??;
                (rules.all(|rule| rule == Some(first)) && plan.rule_len(RuleId(first as u16)) == 1).then_some(first)
            })
            .collect();
        let mut after = Vec::new();
        // From `under`, gone on to `next`: the rules that follow of themselves.
        let mut land = |under: usize, mut next: u32| {
            let mut rules = Vec::new();
            while let Some(rule) = alone[next as usize] {
                // The augmented start is no nonterminal of the gotos.
                let nt = plan.rule_lhs(RuleId(rule as u16));
                let Some(on) = ((nt.0 as usize) < nts).then(|| plan.goto(under, nt)).flatten() else { break };
                if rules.len() == AFTER {
                    break;
                }
                rules.push(rule as u16);
                next = on;
            }
            landing(next, &rules, &mut after)
        };
        let (col_bits, nt_bits) = (cols.next_power_of_two().trailing_zeros(), nts.max(1).next_power_of_two().trailing_zeros());
        let mut cells = vec![0; states << col_bits];
        let mut gotos = vec![0; states << nt_bits];
        for state in 0..states {
            for col in 0..cols {
                cells[state << col_bits | col] = match plan.action(state, Col(col as u32)) {
                    Action::Error => 0,
                    Action::Shift(next) => land(state, next) | SHIFT,
                    Action::Reduce(rule) => {
                        let rule = rule as usize;
                        (rule as u64) << 2 | (plan.rule_len(RuleId(rule as u16)) as u64) << 19 | (plan.rule_lhs(RuleId(rule as u16)).0 as u64) << 32 | REDUCE
                    }
                    Action::Accept => ACCEPT,
                };
            }
            for nt in 0..nts {
                if let Some(next) = plan.goto(state, Nt(nt as u32)) {
                    gotos[state << nt_bits | nt] = land(state, next) | SHIFT;
                }
            }
        }
        Some(ParseIr { cells: cells.into(), gotos: gotos.into(), after: after.into(), col_bits, nt_bits, eof: cols - 1, nts, rules: plan.rules(), initial: plan.initial() })
    }

    pub fn states(&self) -> usize {
        self.cells.len() >> self.col_bits
    }

    /// The columns, the last the end of input.
    pub fn cols(&self) -> usize {
        self.eof + 1
    }

    pub fn nonterminals(&self) -> usize {
        self.nts
    }

    pub fn initial(&self) -> usize {
        self.initial as usize
    }

    fn landed(&self, landing: u64) -> Landing<'_> {
        let (start, rules) = ((landing >> 32) as usize, (landing >> 24 & 0xFF) as usize);
        Landing { state: (landing >> 2) as usize & (STATES - 1), rules: &self.after[start..start + rules] }
    }

    pub fn cell(&self, state: usize, col: Col) -> Cell<'_> {
        // A column past the end of input, or a state or a column the
        // cells have not, is refused and not read past its row.
        let Some(cell) = (col.0 as usize <= self.eof)
            .then(|| self.cells.get(state << self.col_bits | col.0 as usize))
            .flatten()
            .copied()
        else {
            return Cell::Refuse;
        };
        match cell & KIND {
            SHIFT => Cell::Shift(self.landed(cell)),
            REDUCE => Cell::Reduce { rule: RuleId((cell >> 2) as u16), len: (cell >> 19 & (LEN as u64 - 1)) as usize, nt: Nt((cell >> 32) as u32) },
            ACCEPT => Cell::Accept,
            _ => Cell::Refuse,
        }
    }

    /// Where `state` goes on to by a nonterminal, if it does: `None`
    /// for one the gotos have not, as for a state they have not.
    pub fn goto(&self, state: usize, nt: Nt) -> Option<Landing<'_>> {
        let cell = *self
            .gotos
            .get(state << self.nt_bits | nt.0 as usize)
            .filter(|_| (nt.0 as usize) < self.nts)?;
        (cell & KIND == SHIFT).then(|| self.landed(cell))
    }

    /// That every state, rule and nonterminal a cell names is one the IR
    /// has, and the rules of a landing are in their table: what a back
    /// end reads without asking again. An IR [`ParseIr::of`] gave
    /// passes.
    pub fn verify(&self) -> Result<(), String> {
        let states = self.states();
        if states == 0 || states > STATES || self.cells.len() != states << self.col_bits || self.gotos.len() != states << self.nt_bits {
            return Err("the tables are not a row a state".to_string());
        }
        if self.eof >= 1 << self.col_bits || self.nts > 1 << self.nt_bits || self.initial as usize >= states || self.rules > 1 << 16 {
            return Err("a row is narrower than its columns, or the start is no state".to_string());
        }
        let landing = |cell: u64, what: &str| {
            let (start, rules) = ((cell >> 32) as usize, (cell >> 24 & 0xFF) as usize);
            match self.after.get(start..start + rules) {
                Some(after) if (cell >> 2) as usize & (STATES - 1) < states && after.iter().all(|rule| (*rule as usize) < self.rules) => Ok(()),
                _ => Err(format!("{what} lands at no state or by no rule")),
            }
        };
        for (at, cell) in self.cells.iter().enumerate() {
            let (state, col) = (at >> self.col_bits, at & ((1 << self.col_bits) - 1));
            match cell & KIND {
                _ if col > self.eof && *cell != 0 => return Err(format!("state {state} has a cell past its columns")),
                SHIFT => landing(*cell, &format!("state {state} at column {col}"))?,
                REDUCE if ((cell >> 2) & 0xFFFF) as usize >= self.rules || (cell >> 32) as usize >= self.nts => {
                    return Err(format!("state {state} at column {col} reduces by no rule or to no nonterminal"));
                }
                _ => {}
            }
        }
        for (at, cell) in self.gotos.iter().enumerate() {
            let (state, nt) = (at >> self.nt_bits, at & ((1 << self.nt_bits) - 1));
            match cell & KIND {
                0 if *cell == 0 => {}
                SHIFT if nt < self.nts => landing(*cell, &format!("state {state} by nonterminal {nt}"))?,
                _ => return Err(format!("state {state} by nonterminal {nt} is no landing")),
            }
        }
        Ok(())
    }

    /// How many shifts and gotos there are, and how many of them go on
    /// through a rule with no load.
    pub fn census(&self) -> (usize, usize) {
        let steps = self.cells.iter().chain(self.gotos.iter()).filter(|cell| *cell & KIND == SHIFT);
        steps.fold((0, 0), |(all, on), cell| (all + 1, on + usize::from(cell >> 24 & 0xFF != 0)))
    }

    /// The reductions of `kinds`, each kind's column by `col_of`, a kind
    /// with none being a token no rule takes; or the token the tables
    /// refuse, `kinds.len()` where it is the end they refuse. What is
    /// written to a tape that is refused is not the tables' own.
    pub fn walk<K: Copy + Into<u32>, C: Copy + Into<u32>>(&self, kinds: &[K], col_of: &[C], tape: &mut Vec<Reduction>) -> Result<(), usize> {
        self.run(kinds, col_of, tape, true).map(drop)
    }

    /// [`CompiledWalk::stack`] of the interpreter: the walk run again
    /// with no end of input after the kinds, its tape thrown away, cold
    /// — a refusal's stack, asked only where one is said.
    #[cold]
    pub(crate) fn stack(&self, kinds: &[u32], col_of: &[u32]) -> Option<Vec<u32>> {
        self.run(kinds, col_of, &mut Vec::new(), false).ok()
    }

    /// One walk of `kinds`, each kind's column by `col_of`:
    /// [`ParseIr::walk`] where `end` is set — the end of input taken
    /// after the kinds — and [`ParseIr::stack`] where it is not, which
    /// stops with the stack once every kind is taken. What it writes to
    /// `tape` is the walk's; `stack`'s is nothing it says.
    fn run<K: Copy + Into<u32>, C: Copy + Into<u32>>(&self, kinds: &[K], col_of: &[C], tape: &mut Vec<Reduction>, end: bool) -> Result<Vec<u32>, usize> {
        let mut stack: Vec<u32> = Vec::with_capacity(64);
        stack.push(self.initial);
        let mut state = self.initial as usize;
        let mut pos = 0;
        loop {
            let col = match kinds.get(pos) {
                Some(kind) => match col_of.get((*kind).into() as usize).map(|col| (*col).into() as usize) {
                    Some(col) if col < self.eof => col,
                    _ => return Err(pos),
                },
                None if end => self.eof,
                None => return Ok(stack),
            };
            let mut cell = self.cells[state << self.col_bits | col];
            while cell & KIND == REDUCE {
                tape.push(Reduction { rule: RuleId((cell >> 2) as u16), end: pos as u32 });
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
                ACCEPT => return Ok(stack),
                _ => return Err(pos),
            }
        }
    }

    #[inline(always)]
    fn land(&self, landing: u64, pos: usize, tape: &mut Vec<Reduction>) -> usize {
        let rules = (landing >> 24 & 0xFF) as usize;
        if rules != 0 {
            let start = (landing >> 32) as usize;
            tape.extend(self.after[start..start + rules].iter().map(|rule| Reduction { rule: RuleId(*rule), end: pos as u32 }));
        }
        (landing >> 2) as usize & (STATES - 1)
    }
}

impl ParseIr {
    /// The Rust of this IR as a constant, [`baked`] being at `core`'s
    /// `ir_walk::baked`: an expression, equal to this IR.
    pub fn bake(&self, core: &str) -> String {
        let list = |items: &mut dyn Iterator<Item = String>| items.collect::<Vec<_>>().join(",");
        format!(
            "{core}::ir_walk::baked::parse_ir(&[{}], &[{}], &[{}], {}, {}, {}, {}, {}, {})",
            list(&mut self.cells.iter().map(u64::to_string)),
            list(&mut self.gotos.iter().map(u64::to_string)),
            list(&mut self.after.iter().map(u16::to_string)),
            self.col_bits,
            self.nt_bits,
            self.eof,
            self.nts,
            self.rules,
            self.initial,
        )
    }
}

/// What a baked [`ParseIr`] is made of, for the macros: the tables
/// borrowed, nothing checked, the macro having made them of tables it
/// checked.
#[doc(hidden)]
pub mod baked {
    use super::*;

    #[allow(clippy::too_many_arguments)]
    pub const fn parse_ir(cells: &'static [u64], gotos: &'static [u64], after: &'static [u16], col_bits: u32, nt_bits: u32, eof: usize, nts: usize, rules: usize, initial: u32) -> ParseIr {
        ParseIr { cells: Cow::Borrowed(cells), gotos: Cow::Borrowed(gotos), after: Cow::Borrowed(after), col_bits, nt_bits, eof, nts, rules, initial }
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
        Lr::try_compile(&g.checked(&"sum").unwrap()).expect("LR(1)")
    }

    #[test]
    fn the_walk_writes_the_tapes_of_the_tables() {
        let lr = sums();
        let ir = ParseIr::of(&lr).expect("cells hold it");
        let (steps, on) = ir.census();
        assert!(on > 0 && on < steps, "{on} of {steps}");
        let plan = lr.plan();
        let col = |c: char| (0..plan.cols() - 1).find(|col| match plan.term(Col(*col as u32)) {
            crate::lr::ExpectedTerm::Term(crate::lr::Term::Exact(e)) => e == c,
            crate::lr::ExpectedTerm::Term(crate::lr::Term::Payload(_)) => c == 'n',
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
                        // Said from the walk's stack as the tables say it.
                        let stack = ir.stack(&kinds[..pos], &col_of).expect("taken to the token refused");
                        assert_eq!(super::refused(&lr, &stack, pos.checked_sub(1).map(|at| cols[at]), pos), e, "{kinds:?}");
                        refused += 1;
                    }
                    (tables, ir) => panic!("{kinds:?}: the tables {tables:?}, the IR {ir:?}"),
                }
            }
        }
        assert!(taken > 30 && refused > 100_000, "{taken} taken, {refused} refused");
        // A kind past the table is a token no rule takes.
        assert_eq!(ir.walk(&[99u32], &col_of, &mut Vec::new()), Err(0));
        // The interpreter as a back end is that walk.
        let by_backend = Interp.walk(&ir, &col_of).unwrap();
        let (n, plus) = (col('n').unwrap() as u32, col('+').unwrap() as u32);
        let (mut a, mut b) = (Vec::new(), Vec::new());
        assert_eq!(by_backend.walk(&[n, plus, n], &mut a), ir.walk(&[n, plus, n], &col_of, &mut b));
        assert_eq!(a, b);
        assert_eq!(by_backend.walk(&[n, plus], &mut a), Err(2));
    }

    #[test]
    fn an_ir_that_names_what_it_has_not_is_refused() {
        let ir = ParseIr::of(&sums()).expect("cells hold it");
        ir.verify().unwrap();
        // What a back end reads: every cell and goto is of the IR's own.
        for state in 0..ir.states() {
            for col in 0..ir.cols() {
                match ir.cell(state, Col(col as u32)) {
                    Cell::Shift(to) => assert!(to.state < ir.states() && to.rules.iter().all(|rule| (*rule as usize) < ir.rules)),
                    Cell::Reduce { rule, nt, .. } => assert!((rule.0 as usize) < ir.rules && ir.nonterminals() > nt.0 as usize),
                    Cell::Accept | Cell::Refuse => {}
                }
            }
        }
        let shift = ir.cells.iter().position(|cell| cell & KIND == SHIFT).unwrap();
        let reduce = ir.cells.iter().position(|cell| cell & KIND == REDUCE).unwrap();
        let goto = ir.gotos.iter().position(|cell| *cell != 0).unwrap();
        let damaged: [&dyn Fn(&mut ParseIr); 7] = [
            // A shift to a state past the last.
            &|ir| ir.cells.to_mut()[shift] = (ir.states() as u64) << 2 | SHIFT,
            // A landing by rules that are not in the table.
            &|ir| ir.cells.to_mut()[shift] |= 0xFF << 24 | 0xFFFF_FFFF << 32,
            // A reduction by a rule past the last, and to no nonterminal.
            &|ir| ir.cells.to_mut()[reduce] |= 0xFFFF << 2,
            &|ir| ir.cells.to_mut()[reduce] |= 0xFFFF << 32,
            &|ir| ir.gotos.to_mut()[goto] = (ir.states() as u64) << 2 | SHIFT,
            &|ir| ir.gotos.to_mut()[goto] = REDUCE,
            &|ir| ir.initial = ir.states() as u32,
        ];
        for (at, damage) in damaged.iter().enumerate() {
            let mut bad = ir.clone();
            damage(&mut bad);
            assert!(bad.verify().is_err(), "damage {at} is taken");
        }
    }

    #[test]
    fn what_a_reader_has_not_is_refused_not_panicked_on() {
        let ir = ParseIr::of(&sums()).expect("cells hold it");
        // A column past the end of input, a state or a column past the
        // cells, a nonterminal past the gotos: a refusal and no read
        // past a row.
        let past = ir.cols() as u32;
        assert_eq!(ir.cell(0, Col(past)), Cell::Refuse);
        assert_eq!(ir.cell(ir.states(), Col(0)), Cell::Refuse);
        assert_eq!(ir.cell(ir.states(), Col(past)), Cell::Refuse);
        assert_eq!(ir.goto(0, Nt(ir.nonterminals() as u32)), None);
        assert_eq!(ir.goto(ir.states(), Nt(u32::MAX)), None);
    }
}
