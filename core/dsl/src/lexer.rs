//! A lexer over text: its tokens as expressions, whitespace, modes.

use crate::{Error, At};
use parso_core::ir::{LexIr, NoIr};
use parso_core::lex::{LexCtorError, Lexer as Checked};
use parso_core::modes::{Mode as CheckedMode, ModeToken, ModedCtorError, ModedLexer, Transition};
use parso_core::re::{Re, REPEAT_LIMIT};
use std::collections::BTreeSet;

/// The most tokens a lexer `lexer!` emits declares: an emitted kind is
/// a byte, and 255 is none. A lexer built while a program runs (a
/// `Handle`) counts its kinds in `u32` and has no such bound.
pub const MAX_TOKENS: usize = 254;

/// A token's expression, or a part of one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expr {
    pub pos: At,
    pub kind: ExprKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExprKind {
    Sym(char),
    Str(String),
    /// `"select"i`: the text with each ASCII letter in either case.
    Fold(String),
    /// Character class: ranges, negated or not.
    Class(Vec<(char, char)>, bool),
    Concat(Vec<Expr>),
    Alt(Vec<Expr>),
    /// Language subtraction, left-associated: `a - b - c`.
    Diff(Vec<Expr>),
    Star(Box<Expr>),
    Plus(Box<Expr>),
    Opt(Box<Expr>),
    /// What a `let` named, by its name. Only a model has these: lowering
    /// puts what was named in their place.
    Named(String),
    /// Any single character (`any`).
    Any,
    /// Exact repetition (`e{n}`).
    Times(Box<Expr>, u32),
    /// Bounded inclusive repetition (`e{lo..=hi}`).
    Range(Box<Expr>, u32, u32),
}

impl Expr {
    /// How tightly it holds together: an atom, a postfix, a sequence, a
    /// difference, a choice.
    fn level(&self) -> u8 {
        match self.kind {
            ExprKind::Sym(_)
            | ExprKind::Str(_)
            | ExprKind::Fold(_)
            | ExprKind::Class(..)
            | ExprKind::Named(_)
            | ExprKind::Any => 0,
            ExprKind::Star(_)
            | ExprKind::Plus(_)
            | ExprKind::Opt(_)
            | ExprKind::Times(..)
            | ExprKind::Range(..) => 1,
            ExprKind::Concat(_) => 2,
            ExprKind::Diff(_) => 3,
            ExprKind::Alt(_) => 4,
        }
    }

    /// The expression printed, in parentheses where it holds no tighter
    /// than `under` (5: bare), its atoms by `atom`: the description's
    /// text and EBNF say only those apart.
    pub(crate) fn print(&self, under: u8, out: &mut String, atom: &dyn Fn(&ExprKind, &mut String)) {
        let open = self.level() >= under;
        if open {
            out.push('(');
        }
        // A part of its own kind is in parentheses: bare, it would be
        // more parts of this one.
        let joined = |parts: &[Expr], between: &str, under: u8, out: &mut String| {
            for (i, part) in parts.iter().enumerate() {
                if i > 0 {
                    out.push_str(between);
                }
                part.print(under, out, atom);
            }
        };
        match &self.kind {
            ExprKind::Concat(parts) => joined(parts, " ", 2, out),
            ExprKind::Diff(parts) => joined(parts, " - ", 3, out),
            ExprKind::Alt(parts) => joined(parts, " | ", 4, out),
            ExprKind::Star(inner) | ExprKind::Plus(inner) | ExprKind::Opt(inner) => {
                inner.print(2, out, atom);
                out.push(match self.kind {
                    ExprKind::Star(_) => '*',
                    ExprKind::Plus(_) => '+',
                    _ => '?',
                });
            }
            ExprKind::Times(inner, n) => {
                use std::fmt::Write as _;
                inner.print(2, out, atom);
                write!(out, "{{{n}}}").unwrap();
            }
            ExprKind::Range(inner, lo, hi) => {
                use std::fmt::Write as _;
                inner.print(2, out, atom);
                write!(out, "{{{lo}..={hi}}}").unwrap();
            }
            leaf => atom(leaf, out),
        }
        if open {
            out.push(')');
        }
    }
}

/// A token's `=> push x`, `=> goto x` or `=> pop`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Then {
    Stay,
    Push(String, At),
    Goto(String, At),
    Pop,
}

/// `Name = expr => then;`
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub name: String,
    pub pos: At,
    pub expr: Expr,
    pub then: Then,
}

/// How deep an expression nests, how many parts it comes to with its
/// names put in, and the largest count in it, `{n}`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Size {
    pub(crate) depth: usize,
    pub(crate) parts: u64,
    pub(crate) count: usize,
}

impl Size {
    pub(crate) const ONE: Size = Size { depth: 0, parts: 1, count: 0 };

    /// This and another part side by side, under one node.
    pub(crate) fn beside(self, other: Size) -> Size {
        Size { depth: self.depth.max(other.depth + 1), parts: self.parts.saturating_add(other.parts), count: self.count.max(other.count) }
    }

    /// Under a postfix taken `times` times.
    pub(crate) fn under(self, times: usize) -> Size {
        let parts = self.parts.saturating_mul(times.max(1) as u64).saturating_add(1);
        Size { depth: self.depth + 1, parts, count: self.count.max(times) }
    }
}

/// What a lexer's expressions may come to, their names put in: a
/// description may come from anyone, and a name written twice in a line
/// is twice what it names. Built, each part is a node of an expression,
/// and a token's automaton has a cap of its own in the checks.
pub(crate) struct Budget(std::cell::Cell<u64>);

/// How deep an expression may nest with its names put in.
const DEPTH: usize = 256;
/// How many parts a lexer's expressions may come to.
const PARTS: u64 = 1 << 18;

impl Budget {
    pub(crate) fn new() -> Budget {
        Budget(std::cell::Cell::new(PARTS))
    }

    /// Takes an expression's parts, refused past a limit.
    pub(crate) fn take(&self, at: At, size: Size) -> Result<Size, Error> {
        let what = if size.depth > DEPTH {
            format!("the expression nests past the limit of {DEPTH}, its names put in")
        } else if size.count > REPEAT_LIMIT {
            format!("a count past the limit of {REPEAT_LIMIT}")
        } else if size.parts > self.0.get() {
            format!("the lexer's expressions come to more than {PARTS} parts, their names put in")
        } else {
            self.0.set(self.0.get() - size.parts);
            return Ok(size);
        };
        Err(Error::new(at, what))
    }
}

/// The work building a lexer from a description may do, its checks and
/// its automata: ten times what the largest lexer of this workspace's
/// formats does, twice what its test of a token of 2¹³ states does. A
/// description may come from anyone.
const WORK: u64 = 1 << 20;

/// `build` with no more than [`WORK`] done, refused at `at` past it.
pub(crate) fn bounded<R>(at: At, build: impl FnOnce() -> Result<R, Error>) -> Result<R, Error> {
    parso_core::re::bounded_by(WORK, build)
        .unwrap_or_else(|| Err(Error::new(at, format!("building the lexer is past the limit of work ({WORK} nodes of its automata)"))))
}

/// `let name = expr;`: a name for a part of a token, known from its line
/// on, in every mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Let {
    pub name: String,
    pub pos: At,
    pub expr: Expr,
}

/// A `mode x { … }` block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mode {
    pub name: String,
    pub pos: At,
    /// `None` is a raw mode: nothing is skipped, its tokens abut.
    pub ws: Option<Expr>,
    pub tokens: Vec<Token>,
}

/// A lexer as it is written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lexer {
    pub name: String,
    pub pos: At,
    /// Every `let`, in the order written, wherever it stands.
    pub lets: Vec<Let>,
    pub ws: Expr,
    /// The tokens of the top level, which is the mode `main`.
    pub tokens: Vec<Token>,
    pub modes: Vec<Mode>,
    /// `keywords;`: a token that is one piece of text is taken out of
    /// every other token of its mode that matches it.
    pub keywords: bool,
    /// `lang;`: the lexer's language as a `pub const LANG` — where it
    /// is said.
    pub lang: Option<At>,
    /// `comment …;`, in the order written: tokens of the top level after
    /// its own, and a mode after the others.
    pub comments: Vec<Comment>,
}

/// `comment "#";` or `comment "/*" "*/";`: text no rule sees, said by
/// how it opens and, for a block, how it closes.
///
/// A line comment is what the long form is: a token of the opening that
/// pushes the mode `comment`, where `CommentText = [^'\n']+;` and
/// `CommentEnd = '\n' => pop;` take the rest of the line, every line
/// comment of the lexer sharing the mode. A block comment is one token:
/// the opening, text with no closing in it, the closing; one inside
/// another is not nested. The first comment's token is `Comment`, the
/// next `Comment1`, and so on. `parser!` ignores them all.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comment {
    pub pos: At,
    pub open: String,
    /// `None` for a comment to the end of its line.
    pub close: Option<String>,
}

/// The mode every line comment's opening pushes.
pub const COMMENT_MODE: &str = "comment";
/// The tokens of the mode [`COMMENT_MODE`]: the line's text, and its end.
pub const COMMENT_TEXT: &str = "CommentText";
pub const COMMENT_END: &str = "CommentEnd";

impl Comment {
    /// The name of the token of the `n`th comment's opening, or of the
    /// whole of it for a block.
    pub fn token(n: usize) -> String {
        match n {
            0 => "Comment".to_string(),
            n => format!("Comment{n}"),
        }
    }

    /// The tokens `comments` make, in the order their kinds are: each
    /// opening, then the line comments' mode's two where there is one.
    pub fn tokens(comments: &[Comment]) -> Vec<(String, At)> {
        let mut out: Vec<(String, At)> = comments.iter().enumerate().map(|(n, c)| (Comment::token(n), c.pos)).collect();
        if let Some(line) = comments.iter().find(|c| c.close.is_none()) {
            out.push((COMMENT_TEXT.to_string(), line.pos));
            out.push((COMMENT_END.to_string(), line.pos));
        }
        out
    }

    /// The `n`th comment's token of the top level.
    fn opening(&self, n: usize) -> Result<Token, Error> {
        let at = |kind| Expr { pos: self.pos, kind };
        if self.open.is_empty() || self.close.as_ref().is_some_and(String::is_empty) {
            return Err(Error::new(self.pos, "a comment opens with some text, and a block comment closes with some"));
        }
        let (expr, then) = match &self.close {
            None => (at(ExprKind::Str(self.open.clone())), Then::Push(COMMENT_MODE.to_string(), self.pos)),
            Some(close) => {
                // Any text with no closing in it, between the two.
                let any = at(ExprKind::Alt(vec![at(ExprKind::Class(vec![('\0', '\0')], true)), at(ExprKind::Sym('\0'))]));
                let anything = at(ExprKind::Star(Box::new(any)));
                let closing = at(ExprKind::Str(close.clone()));
                let containing = at(ExprKind::Concat(vec![anything.clone(), closing.clone(), anything.clone()]));
                let body = at(ExprKind::Diff(vec![anything, containing]));
                (at(ExprKind::Concat(vec![at(ExprKind::Str(self.open.clone())), body, closing])), Then::Stay)
            }
        };
        Ok(Token { name: Comment::token(n), pos: self.pos, expr, then })
    }

    /// The mode a line comment pushes, the rest of the line in it.
    fn mode(pos: At) -> Mode {
        let at = |kind| Expr { pos, kind };
        let line = at(ExprKind::Plus(Box::new(at(ExprKind::Class(vec![('\n', '\n')], true)))));
        let text = Token { name: COMMENT_TEXT.to_string(), pos, expr: line, then: Then::Stay };
        let end = Token { name: COMMENT_END.to_string(), pos, expr: at(ExprKind::Sym('\n')), then: Then::Pop };
        Mode { name: COMMENT_MODE.to_string(), pos, ws: None, tokens: vec![text, end] }
    }
}

/// What is said of `"select"i` in a rule.
pub const FOLDED_IN_RULE: &str = "a rule says text as it is: a word in any case is a token, `Select = \"select\"i;`, \
                                  which a rule says by its name or as `\"select\"`";

/// What is said of a name no `let` gave.
pub fn unnamed(name: &str) -> String {
    format!("nothing is named `{name}`: say `let {name} = …;` on a line before this one")
}

/// What is said of a second `let` of one name.
pub fn named_twice(name: &str) -> String {
    format!("`{name}` is named twice")
}

impl Expr {
    /// The expression with what each name stands for in the name's
    /// place, at the name's position.
    /// How deep it nests and how many parts it is, each name counted as
    /// what it stands for (`sizes`, beside `lets`).
    fn measure(&self, lets: &[Let], sizes: &[Size]) -> Size {
        match &self.kind {
            ExprKind::Concat(parts) | ExprKind::Alt(parts) | ExprKind::Diff(parts) => {
                parts.iter().map(|part| part.measure(lets, sizes)).fold(Size::ONE, Size::beside)
            }
            ExprKind::Star(inner) | ExprKind::Plus(inner) | ExprKind::Opt(inner) => inner.measure(lets, sizes).under(1),
            ExprKind::Times(inner, n) => inner.measure(lets, sizes).under(*n as usize),
            ExprKind::Range(inner, _, hi) => inner.measure(lets, sizes).under(*hi as usize),
            ExprKind::Named(name) => lets.iter().position(|named| named.name == *name).map_or(Size::ONE, |i| sizes[i]),
            ExprKind::Str(text) | ExprKind::Fold(text) => Size { depth: 0, parts: text.len() as u64, count: 0 },
            // Built, a class is a set of every character it names.
            ExprKind::Class(ranges, _) => {
                let chars: u64 = ranges.iter().map(|&(lo, hi)| u64::from(hi as u32).saturating_sub(u64::from(lo as u32)) + 1).sum();
                Size { depth: 0, parts: 1 + chars / 8, count: 0 }
            }
            ExprKind::Sym(_) | ExprKind::Any => Size::ONE,
        }
    }

    fn resolved(&self, lets: &[Let]) -> Result<Expr, Error> {
        let all = |parts: &[Expr]| parts.iter().map(|part| part.resolved(lets)).collect::<Result<Vec<_>, _>>();
        let one = |inner: &Expr| inner.resolved(lets).map(Box::new);
        let kind = match &self.kind {
            ExprKind::Named(name) => match lets.iter().find(|named| named.name == *name) {
                Some(named) => named.expr.kind.clone(),
                None => return Err(Error::new(self.pos, unnamed(name))),
            },
            ExprKind::Concat(parts) => ExprKind::Concat(all(parts)?),
            ExprKind::Alt(parts) => ExprKind::Alt(all(parts)?),
            ExprKind::Diff(parts) => ExprKind::Diff(all(parts)?),
            ExprKind::Star(inner) => ExprKind::Star(one(inner)?),
            ExprKind::Plus(inner) => ExprKind::Plus(one(inner)?),
            ExprKind::Opt(inner) => ExprKind::Opt(one(inner)?),
            ExprKind::Times(inner, n) => ExprKind::Times(one(inner)?, *n),
            ExprKind::Range(inner, lo, hi) => ExprKind::Range(one(inner)?, *lo, *hi),
            leaf @ (ExprKind::Sym(_) | ExprKind::Str(_) | ExprKind::Fold(_) | ExprKind::Class(..) | ExprKind::Any) => leaf.clone(),
        };
        Ok(Expr { pos: self.pos, kind })
    }

    /// The text of an expression that is one piece of text.
    pub fn text(&self) -> Option<String> {
        match &self.kind {
            ExprKind::Sym(c) => Some(c.to_string()),
            ExprKind::Str(s) => Some(s.clone()),
            _ => None,
        }
    }

    /// The one text the expression is, where every part of it is a
    /// literal: `"a" "b"` the text `"ab"`, `'a'` and `"ab"` themselves.
    /// `None` where a class, a choice, a repetition or a word in any
    /// case is in it — no one spelling. What a token's spelling const
    /// is written for, and what the core [`Re::literal`] says of the
    /// language the expression is.
    pub fn literal(&self) -> Option<String> {
        match &self.kind {
            ExprKind::Sym(c) => Some(c.to_string()),
            ExprKind::Str(s) => Some(s.clone()),
            ExprKind::Concat(parts) => parts.iter().map(Expr::literal).collect(),
            ExprKind::Times(inner, n) => inner.literal().map(|s| s.repeat(*n as usize)),
            ExprKind::Range(inner, lo, hi) if lo == hi => inner.literal().map(|s| s.repeat(*lo as usize)),
            _ => None,
        }
    }

    /// The language of a lowered expression.
    pub fn re(&self) -> Re<char> {
        match &self.kind {
            ExprKind::Sym(c) => Re::sym(*c),
            ExprKind::Str(s) => Re::string(s.chars()),
            ExprKind::Fold(s) => Re::string_ci(s.chars()),
            ExprKind::Class(ranges, false) => Re::set(expand_ranges(ranges)),
            ExprKind::Class(ranges, true) => Re::not_set(expand_ranges(ranges)),
            ExprKind::Concat(parts) => Re::concat_all(parts.iter().map(Expr::re)),
            ExprKind::Alt(parts) => Re::union_all(parts.iter().map(Expr::re)),
            ExprKind::Diff(parts) => {
                let mut iter = parts.iter().map(Expr::re);
                let mut acc = iter.next().expect("nonempty");
                for sub in iter {
                    acc = acc.inter(sub.complement());
                }
                acc
            }
            ExprKind::Star(inner) => inner.re().star(),
            ExprKind::Plus(inner) => inner.re().plus(),
            ExprKind::Opt(inner) => inner.re().opt(),
            ExprKind::Any => Re::any(),
            ExprKind::Times(inner, n) => {
                if *n == 0 {
                    Re::Eps
                } else {
                    let r = inner.re();
                    Re::concat_all(std::iter::repeat_n(r, *n as usize))
                }
            }
            ExprKind::Range(inner, lo, hi) => {
                if *lo > *hi {
                    Re::Empty
                } else if *hi == 0 {
                    Re::Eps
                } else {
                    let r = inner.re();
                    Re::concat_all(
                        std::iter::repeat_n(r.clone(), *lo as usize)
                            .chain(std::iter::repeat_n(r.opt(), (*hi - *lo) as usize)),
                    )
                }
            }
            ExprKind::Named(name) => unreachable!("`{name}` in a lowered expression"),
        }
    }

    /// The characters of whitespace, which must be a plain set of them;
    /// the smallest is the separator the construction checks need.
    pub fn ws_chars(&self) -> Result<Vec<char>, Error> {
        fn collect(expr: &Expr, out: &mut Vec<char>) -> bool {
            match &expr.kind {
                ExprKind::Sym(c) => {
                    out.push(*c);
                    true
                }
                ExprKind::Class(ranges, false) => {
                    out.extend(expand_ranges(ranges));
                    true
                }
                ExprKind::Alt(parts) => parts.iter().all(|p| collect(p, out)),
                _ => false,
            }
        }
        let mut chars = Vec::new();
        if !collect(self, &mut chars) || chars.is_empty() {
            return Err(Error::new(self.pos, "`ws` must be a plain character set (literals, classes, `|`)"));
        }
        Ok(chars)
    }
}

/// Every character of the ranges, in their order.
pub fn expand_ranges(ranges: &[(char, char)]) -> Vec<char> {
    let mut out = Vec::new();
    for &(lo, hi) in ranges {
        let mut c = lo as u32;
        while c <= hi as u32 {
            if let Some(ch) = char::from_u32(c) {
                out.push(ch);
            }
            c += 1;
        }
    }
    out
}

/// `keywords;`: a token that is one piece of text, or one in any case
/// (`"select"i`), is taken out of every
/// other token of its mode that matches it, `Name = ['a'..='z']+` beside
/// `Let = "let"` being `['a'..='z']+ - "let"`. The tokens are then
/// disjoint as the checks want them, and no order decides anything.
fn without_keywords(tokens: &mut [Token]) {
    let taken = taken_out(tokens, &|_| true);
    subtract(tokens, taken);
}

/// For each of `tokens`, whose names stand for nothing, the words it is
/// to have taken out: those of the tokens that are one piece of text and
/// `word`, which it matches. A word in any case, `"select"i`, is taken
/// out where the token matches it in one case or another.
fn taken_out(tokens: &[Token], word: &dyn Fn(&Token) -> bool) -> Vec<Vec<Expr>> {
    enum Word {
        Exact(String),
        Fold(Re<char>),
    }
    let as_word = |expr: &Expr| -> Option<Word> {
        if let Some(text) = expr.text() {
            Some(Word::Exact(text))
        } else if matches!(&expr.kind, ExprKind::Fold(_)) {
            Some(Word::Fold(expr.re()))
        } else {
            None
        }
    };
    let words: Vec<(Word, Expr)> = tokens
        .iter()
        .filter(|t| word(t))
        .filter_map(|t| Some((as_word(&t.expr)?, t.expr.clone())))
        .collect();
    tokens
        .iter()
        .map(|token| {
            if token.expr.text().is_some() || matches!(&token.expr.kind, ExprKind::Fold(_)) {
                Vec::new()
            } else {
                let re = token.expr.re();
                words
                    .iter()
                    .filter(|(w, _)| match w {
                        Word::Exact(s) => re.matches(s.chars()),
                        Word::Fold(word_re) => re.clone().inter(word_re.clone()).shortest().is_some(),
                    })
                    .map(|(_, e)| e.clone())
                    .collect()
            }
        })
        .collect()
}

fn subtract(tokens: &mut [Token], taken: Vec<Vec<Expr>>) {
    for (token, taken) in tokens.iter_mut().zip(taken) {
        if !taken.is_empty() {
            let mut terms = vec![token.expr.clone()];
            terms.extend(taken);
            token.expr = Expr { pos: token.expr.pos, kind: ExprKind::Diff(terms) };
        }
    }
}

/// Takes the tokens that are one piece of text and `word` out of the
/// other tokens of their mode that match them, in `lexer` as written:
/// what each matches is known of the lexer lowered, and what is taken
/// out is text, which the lexer printed says as `Id - "if"`.
pub(crate) fn take_out(lexer: &mut Lexer, word: &dyn Fn(&Token) -> bool) -> Result<(), Error> {
    let lowered = Lexer { keywords: false, ..lexer.clone() }.lower()?;
    let main = taken_out(&lowered.modes[0].tokens, word);
    let comments = lowered.modes[0].tokens.len() - lexer.tokens.len();
    subtract(&mut lexer.tokens, main[..main.len() - comments].to_vec());
    for (mode, low) in lexer.modes.iter_mut().zip(&lowered.modes[1..]) {
        subtract(&mut mode.tokens, taken_out(&low.tokens, word));
    }
    Ok(())
}

/// A mode of a lowered lexer: no name stands for anything any more, and
/// the keywords are taken out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoweredMode {
    pub name: String,
    pub pos: At,
    pub ws: Option<Expr>,
    pub tokens: Vec<Token>,
}

/// A lexer as the engine is built from it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lowered {
    pub name: String,
    pub pos: At,
    /// The top level first, named `main`, then the modes as declared.
    pub modes: Vec<LoweredMode>,
}

/// A lexer built of its description and held to the construction
/// checks: one with no modes, or one with modes or a token that changes
/// one.
pub enum Built {
    Plain(Plain),
    Moded(Moded),
}

/// A lexer with no modes, checked.
pub struct Plain {
    /// The characters of whitespace, as written.
    pub ws_chars: Vec<char>,
    pub checked: Checked<char>,
}

/// A lexer with modes, checked.
pub struct Moded {
    /// The separator of each mode that skips whitespace.
    pub seps: Vec<Option<char>>,
    /// Per-mode, per-local token transitions.
    pub mode_transitions: Vec<Vec<Transition>>,
    /// Per-mode, per-local flat kind assignments.
    pub mode_kinds: Vec<Vec<usize>>,
    /// True when at least one token name is shared across multiple modes.
    pub shared: bool,
    /// Total count of unique flat kinds.
    pub num_kinds: usize,
    pub checked: ModedLexer<char>,
}

impl Lexer {
    pub fn lower(&self) -> Result<Lowered, Error> {
        // A lexer is tokens: one with none reads nothing, and is said so
        // at its name, as a `lexer!` says it.
        if self.tokens.is_empty() {
            return Err(Error::new(self.pos, "the lexer has no tokens"));
        }
        // A name is known from its line on, so to no `let` before it.
        let (mut lets, mut sizes, budget) = (Vec::with_capacity(self.lets.len()), Vec::new(), Budget::new());
        for named in &self.lets {
            if lets.iter().any(|before: &Let| before.name == named.name) {
                return Err(Error::new(named.pos, named_twice(&named.name)));
            }
            sizes.push(budget.take(named.pos, named.expr.measure(&lets, &sizes))?);
            let expr = named.expr.resolved(&lets)?;
            lets.push(Let { name: named.name.clone(), pos: named.pos, expr });
        }
        let resolved = |expr: &Expr| {
            fn check_ranges(e: &Expr) -> Result<(), Error> {
                match &e.kind {
                    ExprKind::Range(inner, lo, hi) => {
                        if lo > hi {
                            return Err(Error::new(e.pos, format!("repetition range `{lo}..={hi}` is empty")));
                        }
                        check_ranges(inner)
                    }
                    ExprKind::Star(i) | ExprKind::Plus(i) | ExprKind::Opt(i) | ExprKind::Times(i, _) => check_ranges(i),
                    ExprKind::Concat(ps) | ExprKind::Alt(ps) | ExprKind::Diff(ps) => ps.iter().try_for_each(check_ranges),
                    _ => Ok(()),
                }
            }
            check_ranges(expr)?;
            budget.take(expr.pos, expr.measure(&lets, &sizes)).and_then(|_| expr.resolved(&lets))
        };
        let tokens = |tokens: &[Token]| -> Result<Vec<Token>, Error> {
            let mut out = Vec::with_capacity(tokens.len());
            for token in tokens {
                out.push(Token { expr: resolved(&token.expr)?, ..token.clone() });
            }
            if self.keywords {
                without_keywords(&mut out);
            }
            Ok(out)
        };
        // A comment is the tokens and the mode its long form is, whose
        // names no token and no mode of the lexer may have.
        let made = Comment::tokens(&self.comments);
        for token in self.tokens.iter().chain(self.modes.iter().flat_map(|mode| &mode.tokens)) {
            if made.iter().any(|(name, _)| *name == token.name) {
                return Err(Error::new(token.pos, format!("`{}` is a comment's token: name this one otherwise", token.name)));
            }
        }
        if self.comments.iter().any(|c| c.close.is_none())
            && let Some(mode) = self.modes.iter().find(|mode| mode.name == COMMENT_MODE)
        {
            return Err(Error::new(mode.pos, format!("`{COMMENT_MODE}` is the mode of a line comment: name this one otherwise")));
        }
        let mut main = self.tokens.clone();
        for (n, comment) in self.comments.iter().enumerate() {
            main.push(comment.opening(n)?);
        }
        let mut written = self.modes.clone();
        if let Some(line) = self.comments.iter().find(|c| c.close.is_none()) {
            written.push(Comment::mode(line.pos));
        }
        let mut modes = vec![LoweredMode {
            name: "main".to_string(),
            pos: self.pos,
            ws: Some(resolved(&self.ws)?),
            tokens: tokens(&main)?,
        }];
        for mode in &written {
            let ws = mode.ws.as_ref().map(resolved).transpose()?;
            modes.push(LoweredMode { name: mode.name.clone(), pos: mode.pos, ws, tokens: tokens(&mode.tokens)? });
        }
        Ok(Lowered { name: self.name.clone(), pos: self.pos, modes })
    }
}

impl Lowered {
    /// The lexer built, and so held to the construction checks: an
    /// error of one with no modes under the later of the two tokens it
    /// is about.
    pub fn build(&self) -> Result<Built, Error> {
        bounded(self.pos, || match self.modes.len() > 1 || self.modes[0].tokens.iter().any(|t| t.then != Then::Stay) {
            false => self.plain().map(Built::Plain),
            true => self.moded().map(Built::Moded),
        })
    }

    /// The lexer's IR, of the lexer built; or why it has none, the
    /// lexer being sound.
    pub fn ir(&self) -> Result<Result<LexIr, NoIr>, Error> {
        bounded(self.pos, || {
            Ok(match self.build()? {
                Built::Plain(plain) => LexIr::of_text(&plain.checked),
                Built::Moded(moded) => LexIr::of_modes(&moded.checked),
            })
        })
    }

    /// Unique tokens across all modes in first-appearance (flat-kind) order.
    pub fn unique_tokens(&self) -> Vec<&Token> {
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for mode in &self.modes {
            for token in &mode.tokens {
                if seen.insert(token.name.as_str()) {
                    out.push(token);
                }
            }
        }
        out
    }

    /// The tokens that are one piece of text, each by name and text:
    /// what a `terminal '<char>' = <Token>;` says of a character the
    /// lexer spells as one of them.
    pub fn spelled(&self) -> Vec<(String, String)> {
        self.unique_tokens()
            .into_iter()
            .filter_map(|token| token.expr.literal().map(|text| (token.name.clone(), text)))
            .collect()
    }

    /// Whether the lexer's kinds fit the byte an emitted lexer holds a
    /// kind in: at most `MAX_TOKENS`, across its modes, 255 being none.
    /// `lexer!` and `parser!` ask it; a lexer built while a program runs
    /// does not, its kinds being `u32`.
    pub fn fits_a_byte(&self) -> Result<(), Error> {
        let count = self.unique_tokens().len();
        if count > MAX_TOKENS {
            let across = if self.modes.len() > 1 { " across its modes" } else { "" };
            return Err(Error::new(
                self.pos,
                format!(
                    "an emitted lexer declares at most 254 tokens{across}, this one {count} — kind 255 is the none \
                     sentinel (FIRST_KIND/TK_END); a lexer built while a program runs (`parso::dsl::Handle`) has no such bound"
                ),
            ));
        }
        Ok(())
    }

    fn plain(&self) -> Result<Plain, Error> {
        let main = &self.modes[0];
        let ws = main.ws.as_ref().expect("the top level has whitespace");
        let regexes: Vec<Re<char>> = main.tokens.iter().map(|t| t.expr.re()).collect();
        let ws_chars = ws.ws_chars()?;
        let ws_out = *ws_chars.iter().min().expect("ws_chars is nonempty");
        match Checked::new(ws_out, ws.re(), regexes) {
            Ok(checked) => Ok(Plain { ws_chars, checked }),
            Err(e) => Err(self.ctor_error(&e, None)),
        }
    }

    /// Why the lexer was refused, in mode `mode` (`None` for one
    /// without modes): the tokens by their names, a text that shows it
    /// where one is found, under the later of two tokens — and the
    /// earlier of the two marked too, where it is declared. A check's
    /// kinds count across the modes in the order they are written.
    fn ctor_error(&self, e: &LexCtorError, mode: Option<usize>) -> Error {
        use LexCtorError as E;
        let all: Vec<(&Token, usize)> =
            self.modes.iter().enumerate().flat_map(|(m, mode)| mode.tokens.iter().map(move |t| (t, m))).collect();
        let token = |i: usize| all.get(i).map(|&(t, _)| t);
        let within = match mode {
            Some(m) if m > 0 => format!("in mode `{}`, ", self.modes[m].name),
            _ => String::new(),
        };
        // The separator a mode's printing puts after a token.
        let sep = |m: usize| self.modes[m].ws.as_ref().and_then(|ws| ws.ws_chars().ok()).and_then(|c| c.into_iter().min());
        let shown = |text: Option<String>| text.map(|t| format!("`{}`", t.escape_debug()));
        // The modes the lexer can be in after a token: its own, the one
        // it enters, or for a pop any that pushes its own. The separator
        // printed after the token is one of theirs, which is not the
        // token's own where a transition stands after it.
        let mode_of = |target: &str| self.modes.iter().position(|m| m.name == target);
        let after = |kind: usize| -> BTreeSet<usize> {
            let own = all[kind].1;
            match &all[kind].0.then {
                Then::Stay => BTreeSet::from([own]),
                Then::Push(target, _) | Then::Goto(target, _) => mode_of(target).into_iter().collect(),
                Then::Pop => (0..all.len()).filter(|&k| matches!(&all[k].0.then, Then::Push(t, _) if mode_of(t) == Some(own))).map(|k| all[k].1).collect(),
            }
        };
        // The refusal's place and words, and what to say at the other
        // token, where two are the refusal's.
        let (at, what, other) = match e {
            E::Nullable => {
                let m = mode.unwrap_or(0);
                match self.modes[m].tokens.iter().find(|t| t.expr.re().nullable()) {
                    Some(t) => (t.pos, format!("token `{}` matches the empty text, so a lexer reading it would not move on", t.name), None),
                    None => (self.modes[m].pos, "whitespace matches the empty text, so a lexer reading it would not move on".to_string(), None),
                }
            }
            E::OverlappingTokens(i, j) => match (token(*i), token(*j)) {
                (Some(a), Some(b)) => {
                    let both = shown(a.expr.re().inter(b.expr.re()).shortest()).unwrap_or_else(|| "some text".to_string());
                    (
                        b.pos,
                        format!(
                            "tokens `{}` and `{}` both match {both}, and no order decides between tokens: \
                             make them disjoint (a keyword that is also a name is read as the name and told apart after)",
                            a.name, b.name
                        ),
                        Some((a.pos, format!("`{}` matches {both} too", a.name))),
                    )
                }
                _ => (self.pos, e.to_string(), None),
            },
            E::TokenWhitespaceOverlap(i) => match token(*i) {
                Some(a) => (a.pos, format!("token `{}` and whitespace can each be read as the start of the other", a.name), None),
                None => (self.pos, e.to_string(), None),
            },
            E::AdjacentTokensConflict(i, j) => match (token(*i), token(*j)) {
                (Some(a), Some(b)) => {
                    // A text of the longer token that is the shorter, the
                    // separator of a mode the lexer is in after it, and
                    // more.
                    let text = after(*i).into_iter().filter_map(|m| sep(m)).find_map(|sep| {
                        let printed = a.expr.re().concat(Re::sym(sep)).concat(Re::any().star());
                        b.expr.re().inter(printed).shortest()
                    });
                    let read = shown(text).map(|t| format!(": {t} is read as one `{}`", b.name)).unwrap_or_default();
                    (
                        b.pos,
                        format!("token `{}` with whitespace after it can be read as the start of token `{}`{read}", a.name, b.name),
                        Some((a.pos, format!("`{}` with whitespace after it begins `{}`", a.name, b.name))),
                    )
                }
                _ => (self.pos, e.to_string(), None),
            },
            _ => (self.pos, e.to_string(), None),
        };
        let mut error = Error::new(at, format!("the lexer fails construction: {within}{what}"));
        error.labels.extend(other.map(|(at, said)| (at.into(), said)));
        error
    }

    fn moded(&self) -> Result<Moded, Error> {
        for (i, mode) in self.modes.iter().enumerate().skip(1) {
            if self.modes[..i].iter().any(|before| before.name == mode.name) {
                return Err(Error::new(
                    mode.pos,
                    format!("mode `{}` is declared twice (`main` is the top level)", mode.name),
                ));
            }
        }
        // Reject duplicate token names within the same mode; allow sharing a
        // token name across distinct modes (verified language-equivalent below).
        let mut kind_by_name: std::collections::BTreeMap<&str, (usize, &Token, &str)> = std::collections::BTreeMap::new();
        let mut mode_kinds: Vec<Vec<usize>> = Vec::with_capacity(self.modes.len());
        let mut shared = false;
        let mut num_kinds = 0usize;
        for mode in &self.modes {
            let mut seen_here: BTreeSet<&str> = BTreeSet::new();
            let mut kinds = Vec::with_capacity(mode.tokens.len());
            for token in &mode.tokens {
                if !seen_here.insert(token.name.as_str()) {
                    return Err(Error::new(
                        token.pos,
                        format!("token `{}` is declared twice in mode `{}`", token.name, mode.name),
                    ));
                }
                if let Some(&(k, _, _)) = kind_by_name.get(token.name.as_str()) {
                    shared = true;
                    kinds.push(k);
                } else {
                    let k = num_kinds;
                    num_kinds += 1;
                    kind_by_name.insert(token.name.as_str(), (k, token, mode.name.as_str()));
                    kinds.push(k);
                }
            }
            mode_kinds.push(kinds);
        }
        let (mut seps, mut mode_transitions, mut modes) = (Vec::new(), Vec::new(), Vec::new());
        for mode in &self.modes {
            let ws = match &mode.ws {
                None => None,
                Some(expr) => Some((expr.ws_chars()?.into_iter().min().expect("ws_chars is nonempty"), expr)),
            };
            let mut tokens = Vec::with_capacity(mode.tokens.len());
            let mut thens = Vec::with_capacity(mode.tokens.len());
            for token in &mode.tokens {
                let index = |target: &str, at: At| {
                    self.modes
                        .iter()
                        .position(|m| m.name == target)
                        .ok_or_else(|| Error::new(at, format!("no mode is named `{target}`")))
                };
                let then = match &token.then {
                    Then::Stay => Transition::Stay,
                    Then::Pop => Transition::Pop,
                    Then::Push(target, at) => Transition::Push(index(target, *at)?),
                    Then::Goto(target, at) => Transition::Goto(index(target, *at)?),
                };
                thens.push(then);
                tokens.push(ModeToken { re: token.expr.re(), then });
            }
            mode_transitions.push(thens);
            seps.push(ws.map(|(sep, _)| sep));
            modes.push(CheckedMode { ws: ws.map(|(sep, expr)| (sep, expr.re())), tokens });
        }
        let built = if shared {
            ModedLexer::with_kinds(modes, mode_kinds.clone(), num_kinds)
        } else {
            ModedLexer::new(modes)
        };
        match built {
            Ok(checked) => Ok(Moded { seps, mode_transitions, mode_kinds, shared, num_kinds, checked }),
            Err(ModedCtorError::SharedMismatch { mode, kind }) => {
                let (first_tok, first_mode) = kind_by_name
                    .values()
                    .find(|(k, _, _)| *k == kind)
                    .map(|(_, tok, m)| (*tok, *m))
                    .expect("shared kind exists");
                let bad_tok = self.modes[mode]
                    .tokens
                    .iter()
                    .find(|t| t.name == first_tok.name)
                    .expect("mismatched token in mode");
                let mut err = Error::new(
                    bad_tok.pos,
                    format!(
                        "token `{}` in mode `{}` does not match `{}` in mode `{first_mode}`: tokens shared across modes must match the same language",
                        bad_tok.name, self.modes[mode].name, first_tok.name
                    ),
                );
                err.labels.push((first_tok.pos.into(), format!("first declared in mode `{first_mode}`")));
                Err(err)
            }
            Err(ModedCtorError::Check { mode, error }) => Err(self.ctor_error(&error, Some(mode))),
            Err(ModedCtorError::EmptyMode { mode }) => {
                Err(Error::new(self.modes[mode].pos, format!("the lexer fails construction: mode `{}` has no tokens", self.modes[mode].name)))
            }
            Err(e) => Err(Error::new(self.pos, format!("the lexer fails construction: {e}"))),
        }
    }
}
