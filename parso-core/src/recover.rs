//! A parse that goes on past its errors, and the messages said of the
//! states errors happen in.
//!
//! **Repairs.** Where the tables refuse a token, the repair is the
//! fewest edits there, each inserting a token the state takes or
//! deleting the one refused, after which the next [`AHEAD`] tokens are
//! taken (or the input ends, taken whole): the search of CPCT+ (Diekmann
//! and Tratt, *Don't Panic!*, 2020) cut to edits at the error and no
//! shifts between them, breadth first over the tables alone, at most
//! [`MOST_EDITS`] edits and [`MOST_TRIED`] ways tried. Of repairs of as
//! many edits the first found is taken, inserting before deleting and
//! inserting by column. Where none is found the parse stops there.
//!
//! None of it runs for an input the tables take: a parse runs it after
//! it was refused, and it walks the tables as data from the start.
//!
//! **The catalogue.** A grammar's error messages keyed by example
//! sentences, as Menhir's `.messages` are: each sentence is refused at
//! its end, and its message is said of every input refused in the state
//! the sentence is. [`Tables::catalogue`] checks every entry still
//! reaches an error at its end, and that no two reach one state.

use crate::lr::{ExpectedTerm, Rows, Step, Walk};

/// Tokens taken after a repair for it to be one.
pub const AHEAD: usize = 3;
/// Edits a repair makes at most.
pub const MOST_EDITS: usize = 3;
/// Ways a search for a repair tries at most.
pub const MOST_TRIED: usize = 20_000;

/// A grammar's tables as an emitted parser has them, with the lexer's
/// kinds as their columns (255 a kind no rule names) and each column as
/// an error says it.
pub struct Tables<'a> {
    pub rows: Rows<'a>,
    pub col: &'a [u8; 256],
    pub terms: &'a [ExpectedTerm<char, &'static str>],
}

/// One edit of a repair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    /// A token of this column put in, before the token at the error.
    Insert(usize),
    /// The token at the error left out.
    Delete,
}

/// Where the tables refused a token, and how the parse went on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repair {
    /// The index, into the kinds parsed, of the token refused; their
    /// count where the input ended too soon.
    pub at: usize,
    /// The state refused in, as the catalogue keys it.
    pub state: u32,
    /// The columns that state takes.
    pub expected: Vec<usize>,
    /// The edits, in order; empty where none was found and the parse
    /// stopped.
    pub edits: Vec<Edit>,
}

/// What a parse that went on past its errors made of the kinds.
#[derive(Clone, Debug, Default)]
pub struct Recovered {
    /// The kinds as repaired, which the tables take whole if `whole`.
    pub kinds: Vec<u8>,
    /// For each of `kinds`, its index in the kinds parsed; `None` for a
    /// token a repair put in.
    pub from: Vec<Option<u32>>,
    /// The kinds parsed that repairs left out, by index.
    pub deleted: Vec<u32>,
    /// Each error found, in order.
    pub repairs: Vec<Repair>,
    /// Whether every error was repaired, so that `kinds` parse.
    pub whole: bool,
}

enum Drove {
    Shifted,
    Accepted,
    /// By this state, after the reductions the look set off.
    Refused(u32),
}

impl Tables<'_> {
    /// The column of the end of input.
    pub fn eof(&self) -> usize {
        self.terms.iter().position(|t| matches!(t, ExpectedTerm::Eof)).unwrap_or(self.rows.cols - 1)
    }

    /// The column of a kind; past the columns for a kind no rule names.
    #[inline]
    pub fn column(&self, kind: u8) -> usize {
        self.col[kind as usize] as usize
    }

    /// A kind of a column, as a repair puts one in: the first kind of it.
    pub fn kind_of(&self, col: usize) -> Option<u8> {
        (0..=255u8).find(|&k| self.column(k) == col)
    }

    /// Reduces on `col` and shifts it, or accepts or refuses it; the
    /// reductions are made on `above`, beside `stack`, which they change
    /// only once the column is shifted.
    fn drive(&self, stack: &mut Vec<u32>, above: &mut Vec<u32>, col: usize) -> Drove {
        if col >= self.rows.cols {
            return Drove::Refused(*stack.last().expect("a state"));
        }
        match self.rows.settle(stack, above, col) {
            (Step::Shift(next), _, left) => {
                stack.truncate(left);
                stack.extend_from_slice(above);
                stack.push(next);
                Drove::Shifted
            }
            (Step::Accept, ..) => Drove::Accepted,
            (_, top, _) => Drove::Refused(top),
        }
    }

    /// The state `kinds` are refused in and where: `None` if the tables
    /// take them whole.
    pub fn refused(&self, kinds: &[u8]) -> Option<(usize, u32)> {
        let (mut stack, mut above) = (vec![self.rows.initial], Vec::new());
        let eof = self.eof();
        for at in 0..=kinds.len() {
            let col = kinds.get(at).map_or(eof, |&k| self.column(k));
            match self.drive(&mut stack, &mut above, col) {
                Drove::Shifted => {}
                Drove::Accepted => return None,
                Drove::Refused(top) => return Some((at, Self::key(top))),
            }
        }
        None
    }

    /// The state an error is keyed by: the row of actions of the state
    /// that refused the token, after the reductions its look set off.
    fn key(top: u32) -> u32 {
        top & Rows::ROW
    }

    /// Parses `kinds`, repairing each error it meets, `most` at most.
    pub fn recover(&self, kinds: &[u8], most: usize) -> Recovered {
        let eof = self.eof();
        let col = |at: usize| kinds.get(at).map_or(eof, |&k| self.column(k));
        let mut out = Recovered { kinds: Vec::with_capacity(kinds.len()), from: Vec::with_capacity(kinds.len()), ..Recovered::default() };
        // A repair puts in the first kind of a column.
        let kind_of: Vec<Option<u8>> = (0..self.rows.cols).map(|c| self.kind_of(c)).collect();
        let (mut stack, mut above) = (vec![self.rows.initial], Vec::new());
        let mut at = 0usize;
        loop {
            match self.drive(&mut stack, &mut above, col(at)) {
                Drove::Shifted => {
                    out.kinds.push(kinds[at]);
                    out.from.push(Some(at as u32));
                    at += 1;
                }
                Drove::Accepted => {
                    out.whole = true;
                    return out;
                }
                Drove::Refused(top) => {
                    let state = Self::key(top);
                    let expected = self.rows.expected_over(self.rows.cols, &stack);
                    let edits = if out.repairs.len() < most { self.search(&stack, at, kinds, &kind_of) } else { None };
                    let found = edits.is_some();
                    out.repairs.push(Repair { at, state, expected, edits: edits.clone().unwrap_or_default() });
                    if !found {
                        return out;
                    }
                    for edit in edits.unwrap_or_default() {
                        match edit {
                            Edit::Insert(c) => {
                                let shifted = matches!(self.drive(&mut stack, &mut above, c), Drove::Shifted);
                                debug_assert!(shifted, "a repair's insertion is shifted");
                                out.kinds.push(kind_of[c].expect("a column of a kind"));
                                out.from.push(None);
                            }
                            Edit::Delete => {
                                out.deleted.push(at as u32);
                                at += 1;
                            }
                        }
                    }
                }
            }
        }
    }

    /// The fewest edits at `at` after which the parse goes on.
    fn search(&self, stack: &[u32], at: usize, kinds: &[u8], kind_of: &[Option<u8>]) -> Option<Vec<Edit>> {
        let eof = self.eof();
        let col = |i: usize| kinds.get(i).map_or(eof, |&k| self.column(k));
        let (mut probe, mut above) = (Vec::new(), Vec::new());
        // Whether the parse takes `AHEAD` tokens from `i`, or the rest.
        let mut goes = |stack: &[u32], i: usize| {
            probe.clear();
            probe.extend_from_slice(stack);
            for j in i..i + AHEAD {
                match self.drive(&mut probe, &mut above, col(j)) {
                    Drove::Shifted => {}
                    Drove::Accepted => return true,
                    Drove::Refused(_) => return false,
                }
            }
            true
        };
        let mut over = Vec::new();
        let mut level: Vec<(Vec<u32>, usize, Vec<Edit>)> = vec![(stack.to_vec(), at, Vec::new())];
        let mut tried = 0usize;
        let mut seen = std::collections::HashSet::new();
        for _ in 0..MOST_EDITS {
            let mut next = Vec::new();
            for (stack, i, edits) in &level {
                let mut ways: Vec<(Vec<u32>, usize, Edit)> = Vec::new();
                for c in self.rows.expected_over(self.rows.cols, stack) {
                    if c == eof || kind_of[c].is_none() {
                        continue;
                    }
                    let mut s = stack.clone();
                    if let Drove::Shifted = self.drive(&mut s, &mut over, c) {
                        ways.push((s, *i, Edit::Insert(c)));
                    }
                }
                if *i < kinds.len() {
                    ways.push((stack.clone(), i + 1, Edit::Delete));
                }
                for (s, j, edit) in ways {
                    tried += 1;
                    if tried > MOST_TRIED {
                        return None;
                    }
                    let mut edits = edits.clone();
                    edits.push(edit);
                    if goes(&s, j) {
                        return Some(edits);
                    }
                    if seen.insert((s.clone(), j)) {
                        next.push((s, j, edits));
                    }
                }
            }
            level = next;
        }
        None
    }

    /// The catalogue of `entries`, each the kinds of an example sentence
    /// and its message, and what is wrong with it: each entry not
    /// refused at its end, or refused in the state of one before it,
    /// said and left out.
    pub fn catalogue<'m>(&self, entries: &[(Vec<u8>, &'m str)]) -> (Catalogue<'m>, Vec<String>) {
        let mut keyed: Vec<(u32, &'m str)> = Vec::new();
        let mut wrong = Vec::new();
        for (i, (kinds, message)) in entries.iter().enumerate() {
            match self.refused(kinds) {
                None => wrong.push(format!("entry {i} ({message:?}) is taken whole: it is no error")),
                Some((at, _)) if at + 1 < kinds.len() => {
                    wrong.push(format!("entry {i} ({message:?}) is refused at its token {at} and not at its end"))
                }
                Some((_, state)) => match keyed.iter().position(|(s, _)| *s == state) {
                    Some(other) => wrong.push(format!("entry {i} ({message:?}) is refused in the state entry {other} is")),
                    None => keyed.push((state, message)),
                },
            }
        }
        (Catalogue { keyed }, wrong)
    }
}

/// Messages by the state an error is found in. See the [module](self).
#[derive(Clone, Debug, Default)]
pub struct Catalogue<'m> {
    keyed: Vec<(u32, &'m str)>,
}

impl<'m> Catalogue<'m> {
    /// The message of `state`, if the catalogue has one.
    pub fn message(&self, state: u32) -> Option<&'m str> {
        self.keyed.iter().find(|(s, _)| *s == state).map(|(_, m)| *m)
    }

    pub fn len(&self) -> usize {
        self.keyed.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keyed.is_empty()
    }
}
