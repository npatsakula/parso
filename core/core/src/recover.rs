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
//!
//! **A parser's.** What `parser!` emits a grammar with a tree as,
//! `RECOVER`, is a [`Grammar`]: its `parse_recovering` and `lossless`
//! are [`Grammar::recovering`] and [`Grammar::lossless`], and with a
//! catalogue of its own a format says its errors by [`Grammar::said`].

use crate::error::{Error, ErrorKind, Found as Shown};
use crate::lossless::{Lossless, Role};
use crate::lr::{ExpectedTerm, ParseError, Rows, Step, Walk};
use crate::syntax::Found;
use crate::tape::{Reduction, RuleShape};
use std::borrow::Cow;
use std::ops::{Index, Range};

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

/// A stack a repair's search tries: how many states of the stack at
/// the error it keeps, and its own above them.
type Way = (usize, Vec<u32>);

/// One stack the ways are loaded on: `work[..same]` is `base[..same]`,
/// `same` brought down by what drives it.
struct On<'b> {
    base: &'b [u32],
    work: Vec<u32>,
    same: usize,
}

impl On<'_> {
    /// `work` is the stack `way` is.
    fn load(&mut self, (keep, own): &Way) {
        if self.same < *keep {
            self.work.truncate(self.same);
            self.work.extend_from_slice(&self.base[self.same..*keep]);
        } else {
            self.work.truncate(*keep);
        }
        self.same = *keep;
        self.work.extend_from_slice(own);
    }

    /// The way `work` is now: what it keeps of `base` is as much as it
    /// has the same, so a stack is one way however it was come to.
    fn way(&mut self) -> Way {
        let mut kept = self.same.min(self.work.len());
        while kept < self.work.len().min(self.base.len()) && self.work[kept] == self.base[kept] {
            kept += 1;
        }
        self.same = kept;
        (kept, self.work[kept..].to_vec())
    }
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
        self.terms.iter().position(|t| matches!(t, ExpectedTerm::Eof)).unwrap_or(self.rows.cols() - 1)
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
        let mut low = usize::MAX;
        self.drive_low(stack, above, col, &mut low)
    }

    /// [`Tables::drive`], `low` brought down to the fewest states the
    /// stack was taken down to.
    fn drive_low(&self, stack: &mut Vec<u32>, above: &mut Vec<u32>, col: usize, low: &mut usize) -> Drove {
        if col >= self.rows.cols() {
            return Drove::Refused(*stack.last().expect("a state"));
        }
        match self.rows.settle(stack, above, col) {
            (Step::Shift(next), _, left) => {
                *low = (*low).min(left);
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
        let (mut stack, mut above) = (vec![self.rows.initial()], Vec::new());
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
        let kind_of: Vec<Option<u8>> = (0..self.rows.cols()).map(|c| self.kind_of(c)).collect();
        let (mut stack, mut above) = (vec![self.rows.initial()], Vec::new());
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
                    let expected = self.rows.expected_over(self.rows.cols(), &stack);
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

    /// The fewest edits at `at` after which the parse goes on. A way
    /// tried is the stack at the error up to a point and its own states
    /// above that, loaded on one stack, so a way costs its own states and
    /// not the stack's depth.
    fn search(&self, stack: &[u32], at: usize, kinds: &[u8], kind_of: &[Option<u8>]) -> Option<Vec<Edit>> {
        let eof = self.eof();
        let col = |i: usize| kinds.get(i).map_or(eof, |&k| self.column(k));
        let mut on = On { base: stack, work: stack.to_vec(), same: stack.len() };
        let mut above = Vec::new();
        let mut level: Vec<(Way, usize, Vec<Edit>)> = vec![((stack.len(), Vec::new()), at, Vec::new())];
        let mut tried = 0usize;
        let mut seen = std::collections::HashSet::new();
        for _ in 0..MOST_EDITS {
            let mut next = Vec::new();
            for (way, i, edits) in &level {
                let mut ways: Vec<(Way, usize, Edit)> = Vec::new();
                on.load(way);
                for c in self.rows.expected_over(self.rows.cols(), &on.work) {
                    if c == eof || kind_of[c].is_none() {
                        continue;
                    }
                    on.load(way);
                    if let Drove::Shifted = self.drive_low(&mut on.work, &mut above, c, &mut on.same) {
                        ways.push((on.way(), *i, Edit::Insert(c)));
                    }
                }
                if *i < kinds.len() {
                    ways.push((way.clone(), i + 1, Edit::Delete));
                }
                for (way, j, edit) in ways {
                    tried += 1;
                    if tried > MOST_TRIED {
                        return None;
                    }
                    let mut edits = edits.clone();
                    edits.push(edit);
                    // Whether the parse takes `AHEAD` tokens from `j`, or the rest.
                    on.load(&way);
                    let goes = (j..j + AHEAD).try_for_each(|k| match self.drive_low(&mut on.work, &mut above, col(k), &mut on.same) {
                        Drove::Shifted => Ok(()),
                        Drove::Accepted => Err(true),
                        Drove::Refused(_) => Err(false),
                    });
                    on.way();
                    if goes.err().unwrap_or(true) {
                        return Some(edits);
                    }
                    if seen.insert((way.clone(), j)) {
                        next.push((way, j, edits));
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

/// What a parser's tree is read with past its errors and kept whole by,
/// as `parser!` emits it for a lexer of a text `X`, `str` or `[u8]`: its
/// tables and its walk, its rules' shapes, and its lexer's tokens with
/// the kinds no rule sees among them. Its `parse_recovering` and
/// `lossless` are [`Grammar::recovering`] and [`Grammar::lossless`].
pub struct Grammar<X: ?Sized + 'static, Nd: 'static, Pr: 'static> {
    pub tables: fn() -> Tables<'static>,
    /// A column as an error says it.
    pub term: fn(&ExpectedTerm<char, &'static str>) -> String,
    pub parse_kinds: fn(&[u8], &mut Vec<Reduction>) -> Result<(), ParseError<char, &'static str>>,
    pub rule_shape: fn(crate::lr::RuleId) -> RuleShape<'static, Nd, Pr>,
    /// Every token of a text, kinds and spans; `None` where the lexer
    /// refuses it, or it ends inside a mode its last token, one no rule
    /// sees, does not end.
    pub tokens: fn(&X) -> Option<(Vec<u8>, Vec<(u32, u32)>)>,
    /// The kinds no rule sees.
    pub ignored: &'static [u8],
}

/// What [`Grammar::recovering`] makes of a text: the tree, where every
/// error was repaired, and an error for each.
pub struct Repaired<'i, T, Nd: 'static, Pr: 'static> {
    /// The tree of the text as repaired: a token a repair put in is
    /// there as text of no bytes where it would stand, one it left out
    /// is not. `None` where an error had no repair.
    pub tree: Option<T>,
    /// The lossless tree of the text as repaired, every byte of the text
    /// in it: a token put in is [`missing`](Lossless::missing), one left
    /// out a [`skipped`](crate::lossless::Piece::skipped) piece of trivia.
    pub lossless: Option<Lossless<'i, Nd, Pr>>,
    /// The errors, in order, each with its help: the catalogue's message
    /// for its state, or the repair.
    pub errors: Vec<Error>,
}

impl<X, Nd, Pr> Grammar<X, Nd, Pr>
where
    X: ?Sized + AsRef<[u8]> + Found + Index<Range<usize>, Output = X>,
{
    /// The kinds of `input` the rules see.
    pub fn kinds(&self, input: &X) -> Option<Vec<u8>> {
        let (kinds, _) = (self.tokens)(input)?;
        Some(kinds.into_iter().filter(|k| !self.ignored.contains(k)).collect())
    }

    /// The lossless tree of `input`: a node a production as the grammar
    /// was lowered, every token in it, each piece the rules don't see
    /// the leading trivia of the token after it, and what follows the
    /// last token the tree's trailing trivia. Refused, the error is
    /// `parse`'s, the input read again.
    pub fn lossless<'i>(&self, input: &'i X, parse: impl FnOnce() -> Option<Error>) -> Result<Lossless<'i, Nd, Pr>, Error> {
        let built = (|| {
            let (kinds, spans) = (self.tokens)(input)?;
            let seen: Vec<u8> = kinds.iter().copied().filter(|k| !self.ignored.contains(k)).collect();
            let mut tape = Vec::new();
            (self.parse_kinds)(&seen, &mut tape).ok()?;
            // A parser's kinds are a byte's, so the kind is the byte back.
            let role = |_, k| if self.ignored.contains(&(k as u8)) { Role::Trivia } else { Role::Token };
            Lossless::build(input.as_ref(), &kinds, &spans, role, &tape, self.rule_shape).ok()
        })();
        // Past a typed tree's nesting the lossless one is still built:
        // its walks do not recurse.
        built.ok_or_else(|| parse().unwrap_or_else(|| Error::custom("the lossless tree is not the typed tree's")))
    }

    /// `e`, a parse's error of `input`, with `catalogue`'s message for
    /// the state it was refused in as its help, if it has one.
    #[cold]
    pub fn said(&self, input: &X, catalogue: &Catalogue<'static>, e: Error) -> Error {
        if !matches!(e.kind(), ErrorKind::Syntax { .. } | ErrorKind::Eof { .. }) {
            return e;
        }
        let Some(kinds) = self.kinds(input) else { return e };
        match (self.tables)().refused(&kinds).and_then(|(_, state)| catalogue.message(state)) {
            Some(help) => e.with_help(help),
            None => e,
        }
    }

    /// Reads `input` going on past its errors, 32 at most: each repaired
    /// by the fewest tokens put in or left out where it was found, after
    /// which the parse goes on. `parsed` is the parse of `input`, its
    /// error the first, and `tree` the tree of tokens, by their spans and
    /// kinds; the help of an error is `catalogue`'s message for its state
    /// or else the repair. A text `parsed` takes is read as it is, with
    /// no errors.
    pub fn recovering<'i, T>(
        &self,
        input: &'i X,
        parsed: Result<T, Error>,
        catalogue: Option<&Catalogue<'static>>,
        tree: impl FnOnce(&[(u32, u32)], &[u8]) -> Option<T>,
    ) -> Repaired<'i, T, Nd, Pr> {
        let mut errors = Vec::new();
        let first = match parsed {
            Ok(tree) => {
                let lossless = self.lossless(input, || None).ok();
                return Repaired { tree: Some(tree), lossless, errors };
            }
            Err(e) => e,
        };
        let Some((all_kinds, all_spans)) = (self.tokens)(input) else {
            errors.push(first);
            return Repaired { tree: None, lossless: None, errors };
        };
        let ignored = |k: u8| self.ignored.contains(&k);
        let (kinds, spans): (Vec<u8>, Vec<(u32, u32)>) =
            all_kinds.iter().zip(&all_spans).filter(|(k, _)| !ignored(**k)).map(|(k, s)| (*k, *s)).unzip();
        let tables = (self.tables)();
        let recovered = tables.recover(&kinds, 32);
        let said = |c: usize| (self.term)(&tables.terms[c]);
        let text = |at: usize| spans.get(at).map(|&(from, to)| &input[from as usize..to as usize]);
        for (i, repair) in recovered.repairs.iter().enumerate() {
            let offset = spans.get(repair.at).map_or(input.as_ref().len(), |&(from, _)| from as usize);
            let error = match i {
                0 => first.clone(),
                _ => crate::syntax::unexpected(offset, repair.expected.iter().map(|c| said(*c)).collect(), text(repair.at)),
            };
            let help = match catalogue.and_then(|c| c.message(repair.state)) {
                Some(message) => Some(Cow::Borrowed(message)),
                None if repair.edits.is_empty() => None,
                None => Some(Cow::Owned(repair_said(&repair.edits, said, text(repair.at)))),
            };
            errors.push(match (help, error.help_text()) {
                (Some(help), None) => error.with_help(help),
                _ => error,
            });
        }
        // No repair where the parse failed: its error is not one of
        // syntax (nesting past the limit), and stands, with no tree.
        if errors.is_empty() {
            errors.push(first);
        }
        if !recovered.whole || recovered.repairs.is_empty() {
            return Repaired { tree: None, lossless: None, errors };
        }
        // The repaired tokens' spans: one put in stands, of no bytes,
        // where the next token kept starts, or at the end.
        let mut next = input.as_ref().len() as u32;
        let mut at = vec![0u32; recovered.from.len()];
        for (i, from) in recovered.from.iter().enumerate().rev() {
            at[i] = match from {
                Some(j) => {
                    next = spans[*j as usize].0;
                    next
                }
                None => next,
            };
        }
        let repaired: Vec<(u32, u32)> = recovered.from.iter().zip(&at).map(|(from, &a)| from.map_or((a, a), |j| spans[j as usize])).collect();
        let tree = tree(&repaired, &recovered.kinds);
        // The whole scan with the repairs in it, for the lossless tree.
        let mut all: Vec<(u8, (u32, u32), Role)> = Vec::with_capacity(all_kinds.len() + 4);
        let mut kept = recovered.from.iter().zip(&recovered.kinds).zip(&repaired).peekable();
        let mut j = 0u32;
        for (&kind, &span) in all_kinds.iter().zip(&all_spans) {
            if ignored(kind) {
                all.push((kind, span, Role::Trivia));
                continue;
            }
            while let Some(((None, &k), &s)) = kept.peek().map(|((f, k), s)| ((**f, *k), *s)) {
                if recovered.deleted.contains(&j) && span.0 < s.0 {
                    break;
                }
                all.push((k, s, Role::Token));
                kept.next();
            }
            if recovered.deleted.contains(&j) {
                all.push((kind, span, Role::Skipped));
            } else {
                all.push((kind, span, Role::Token));
                kept.next();
            }
            j += 1;
        }
        for ((_, &k), &s) in kept {
            all.push((k, s, Role::Token));
        }
        let lossless = {
            let (kinds, rest): (Vec<u8>, Vec<((u32, u32), Role)>) = all.into_iter().map(|(k, s, r)| (k, (s, r))).unzip();
            let (spans, roles): (Vec<(u32, u32)>, Vec<Role>) = rest.into_iter().unzip();
            let mut tape = Vec::new();
            (self.parse_kinds)(&recovered.kinds, &mut tape).ok().and_then(|()| {
                Lossless::build(input.as_ref(), &kinds, &spans, |i, _| roles[i], &tape, self.rule_shape).ok()
            })
        };
        Repaired { tree, lossless, errors }
    }
}

/// A repair as a help says it: `insert `;``, `delete `)``.
fn repair_said<X: ?Sized + Found>(edits: &[Edit], said: impl Fn(usize) -> String, found: Option<&X>) -> String {
    let mut out = Vec::new();
    let inserted: Vec<String> = edits.iter().filter_map(|e| match e { Edit::Insert(c) => Some(said(*c)), Edit::Delete => None }).collect();
    if !inserted.is_empty() {
        out.push(format!("insert {} here", inserted.join(", ")));
    }
    let deleted = edits.iter().filter(|e| matches!(e, Edit::Delete)).count();
    if deleted > 0 {
        out.push(match (deleted, found.map(Found::found)) {
            (1, Some(Shown::Text(found))) => format!("delete `{found}`"),
            (n, _) => format!("delete {n} tokens from here"),
        });
    }
    format!("the parse went on as if: {}", out.join(", then "))
}
