//! A lexer over text: its tokens as expressions, whitespace, modes.

use crate::{Error, Pos};
use parso_core::ir::{LexIr, NoIr};
use parso_core::lex::{LexCtorError, Lexer as Checked};
use parso_core::modes::{Mode as CheckedMode, ModeToken, ModedLexer, Transition};
use parso_core::re::Re;

/// The most tokens a lexer `lexer!` emits declares: an emitted kind is
/// a byte, and 255 is none. A lexer built while a program runs (a
/// `Handle`) counts its kinds in `u32` and has no such bound.
pub const MAX_TOKENS: usize = 254;

/// A token's expression, or a part of one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expr {
    pub pos: Pos,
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
}

/// A token's `=> push x`, `=> goto x` or `=> pop`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Then {
    Stay,
    Push(String, Pos),
    Goto(String, Pos),
    Pop,
}

/// `Name = expr => then;`
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub name: String,
    pub pos: Pos,
    pub expr: Expr,
    pub then: Then,
}

/// `let name = expr;`: a name for a part of a token, known from its line
/// on, in every mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Let {
    pub name: String,
    pub pos: Pos,
    pub expr: Expr,
}

/// A `mode x { … }` block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mode {
    pub name: String,
    pub pos: Pos,
    /// `None` is a raw mode: nothing is skipped, its tokens abut.
    pub ws: Option<Expr>,
    pub tokens: Vec<Token>,
}

/// A lexer as it is written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lexer {
    pub name: String,
    pub pos: Pos,
    /// Every `let`, in the order written, wherever it stands.
    pub lets: Vec<Let>,
    pub ws: Expr,
    /// The tokens of the top level, which is the mode `main`.
    pub tokens: Vec<Token>,
    pub modes: Vec<Mode>,
    /// `keywords;`: a token that is one piece of text is taken out of
    /// every other token of its mode that matches it.
    pub keywords: bool,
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
    pub pos: Pos,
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
    pub fn tokens(comments: &[Comment]) -> Vec<(String, Pos)> {
        let mut out: Vec<(String, Pos)> = comments.iter().enumerate().map(|(n, c)| (Comment::token(n), c.pos)).collect();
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
    fn mode(pos: Pos) -> Mode {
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
            leaf @ (ExprKind::Sym(_) | ExprKind::Str(_) | ExprKind::Fold(_) | ExprKind::Class(..)) => leaf.clone(),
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
    // A word in any case, `"select"i`, is taken out where the token
    // matches it in one case or another.
    let spellings = |expr: &Expr| -> Option<Vec<String>> {
        match &expr.kind {
            ExprKind::Fold(s) => Some(vec![s.clone(), s.to_ascii_lowercase(), s.to_ascii_uppercase()]),
            _ => expr.text().map(|text| vec![text]),
        }
    };
    let words: Vec<(Vec<String>, Expr)> = tokens.iter().filter_map(|t| Some((spellings(&t.expr)?, t.expr.clone()))).collect();
    for token in tokens.iter_mut().filter(|t| spellings(&t.expr).is_none()) {
        let re = token.expr.re();
        let taken: Vec<Expr> =
            words.iter().filter(|(word, _)| word.iter().any(|word| re.matches(word.chars()))).map(|(_, e)| e.clone()).collect();
        if !taken.is_empty() {
            let mut terms = vec![token.expr.clone()];
            terms.extend(taken);
            token.expr = Expr { pos: token.expr.pos, kind: ExprKind::Diff(terms) };
        }
    }
}

/// A mode of a lowered lexer: no name stands for anything any more, and
/// the keywords are taken out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoweredMode {
    pub name: String,
    pub pos: Pos,
    pub ws: Option<Expr>,
    pub tokens: Vec<Token>,
}

/// A lexer as the engine is built from it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lowered {
    pub name: String,
    pub pos: Pos,
    /// The top level first, named `main`, then the modes as declared.
    pub modes: Vec<LoweredMode>,
}

/// A lexer with no modes, checked.
pub struct Plain {
    /// The characters of whitespace, as written.
    pub ws_chars: Vec<char>,
    /// The tokens' languages, in their order.
    pub regexes: Vec<Re<char>>,
    pub checked: Checked<char>,
}

/// A lexer with modes, checked.
pub struct Moded {
    /// The separator of each mode that skips whitespace.
    pub seps: Vec<Option<char>>,
    /// What each token does, the tokens counted across the modes.
    pub transitions: Vec<Transition>,
    pub checked: ModedLexer<char>,
}

impl Lexer {
    pub fn lower(&self) -> Result<Lowered, Error> {
        // A name is known from its line on, so to no `let` before it.
        let mut lets: Vec<Let> = Vec::with_capacity(self.lets.len());
        for named in &self.lets {
            if lets.iter().any(|before| before.name == named.name) {
                return Err(Error::new(named.pos, named_twice(&named.name)));
            }
            let expr = named.expr.resolved(&lets)?;
            lets.push(Let { name: named.name.clone(), pos: named.pos, expr });
        }
        let tokens = |tokens: &[Token]| -> Result<Vec<Token>, Error> {
            let mut out = Vec::with_capacity(tokens.len());
            for token in tokens {
                out.push(Token { expr: token.expr.resolved(&lets)?, ..token.clone() });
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
            ws: Some(self.ws.resolved(&lets)?),
            tokens: tokens(&main)?,
        }];
        for mode in &written {
            let ws = mode.ws.as_ref().map(|ws| ws.resolved(&lets)).transpose()?;
            modes.push(LoweredMode { name: mode.name.clone(), pos: mode.pos, ws, tokens: tokens(&mode.tokens)? });
        }
        Ok(Lowered { name: self.name.clone(), pos: self.pos, modes })
    }
}

impl Lowered {
    /// Whether the lexer has modes, or a token that changes one.
    /// The lexer's IR, of the lexer built and so held to the
    /// construction checks; or why it has none, the lexer being sound.
    pub fn ir(&self) -> Result<Result<LexIr, NoIr>, Error> {
        Ok(match self.is_moded() {
            false => LexIr::of_text(&self.plain()?.checked),
            true => LexIr::of_modes(&self.moded()?.checked),
        })
    }

    /// Whether the lexer's kinds fit the byte an emitted lexer holds a
    /// kind in: at most `MAX_TOKENS`, across its modes, 255 being none.
    /// `lexer!` and `parser!` ask it; a lexer built while a program runs
    /// does not, its kinds being `u32`.
    pub fn fits_a_byte(&self) -> Result<(), Error> {
        let count: usize = self.modes.iter().map(|m| m.tokens.len()).sum();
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

    pub fn is_moded(&self) -> bool {
        self.modes.len() > 1 || self.modes[0].tokens.iter().any(|t| t.then != Then::Stay)
    }

    /// The lexer with no modes, built and so held to the construction
    /// checks, an error under the later of the two tokens it is about.
    pub fn plain(&self) -> Result<Plain, Error> {
        let main = &self.modes[0];
        let ws = main.ws.as_ref().expect("the top level has whitespace");
        let regexes: Vec<Re<char>> = main.tokens.iter().map(|t| t.expr.re()).collect();
        let ws_chars = ws.ws_chars()?;
        let ws_out = *ws_chars.iter().min().expect("ws_chars is nonempty");
        match Checked::new(ws_out, ws.re(), regexes.clone()) {
            Ok(checked) => Ok(Plain { ws_chars, regexes, checked }),
            Err(e) => Err(self.ctor_error(&e)),
        }
    }

    /// Why a lexer without modes was refused, with the tokens by their
    /// names.
    fn ctor_error(&self, e: &LexCtorError) -> Error {
        use LexCtorError as E;
        let token = |i: usize| self.modes[0].tokens.get(i);
        let (at, what) = match e {
            E::OverlappingTokens(i, j) => match (token(*i), token(*j)) {
                (Some(a), Some(b)) => (
                    b.pos,
                    format!(
                        "tokens `{}` and `{}` both match some text, and no order decides between tokens: \
                         make them disjoint (a keyword that is also a name is read as the name and told apart after)",
                        a.name, b.name
                    ),
                ),
                _ => (self.pos, e.to_string()),
            },
            E::TokenWhitespaceOverlap(i) => match token(*i) {
                Some(a) => (a.pos, format!("token `{}` and whitespace can each be read as the start of the other", a.name)),
                None => (self.pos, e.to_string()),
            },
            E::AdjacentTokensConflict(i, j) => match (token(*i), token(*j)) {
                (Some(a), Some(b)) => (
                    b.pos,
                    format!("token `{}` with whitespace after it can be read as the start of token `{}`", a.name, b.name),
                ),
                _ => (self.pos, e.to_string()),
            },
            _ => (self.pos, e.to_string()),
        };
        Error::new(at, format!("the lexer fails construction: {what}"))
    }

    /// The lexer with modes, built and so held to the construction
    /// checks.
    pub fn moded(&self) -> Result<Moded, Error> {
        for (i, mode) in self.modes.iter().enumerate().skip(1) {
            if self.modes[..i].iter().any(|before| before.name == mode.name) {
                return Err(Error::new(
                    mode.pos,
                    format!("mode `{}` is declared twice (`main` is the top level)", mode.name),
                ));
            }
        }
        let all: Vec<&Token> = self.modes.iter().flat_map(|m| &m.tokens).collect();
        for (i, token) in all.iter().enumerate() {
            if all[..i].iter().any(|before| before.name == token.name) {
                return Err(Error::new(token.pos, "duplicate token name: a token belongs to exactly one mode"));
            }
        }
        let (mut seps, mut transitions, mut modes) = (Vec::new(), Vec::new(), Vec::new());
        for mode in &self.modes {
            let ws = match &mode.ws {
                None => None,
                Some(expr) => Some((expr.ws_chars()?.into_iter().min().expect("ws_chars is nonempty"), expr)),
            };
            let mut tokens = Vec::with_capacity(mode.tokens.len());
            for token in &mode.tokens {
                let index = |target: &str, at: Pos| {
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
                transitions.push(then);
                tokens.push(ModeToken { re: token.expr.re(), then });
            }
            seps.push(ws.map(|(sep, _)| sep));
            modes.push(CheckedMode { ws: ws.map(|(sep, expr)| (sep, expr.re())), tokens });
        }
        match ModedLexer::new(modes) {
            Ok(checked) => Ok(Moded { seps, transitions, checked }),
            Err(e) => Err(Error::new(
                self.pos,
                format!(
                    "the lexer fails construction: {e} (modes count from 0, the top level; \
                     tokens count across modes in declaration order)"
                ),
            )),
        }
    }
}
