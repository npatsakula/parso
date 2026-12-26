//! The one error type of every reader: what went wrong, as data, where
//! in the input, and in which field.
//!
//! An [`Error`] is a pointer wide, so that `Result<(), Error>` is one
//! word and `Result<u64, Error>` two, and a read that succeeds carries
//! nothing of it. What it says is its [`ErrorKind`], and each kind holds
//! its evidence: a syntax error what could have stood there, as the
//! grammar's names or as the lexer's set of bytes, and what stood there
//! instead; a range error the value and what it did not fit; an unknown
//! name the name. The message is computed from that, and only
//! [`ErrorKind::Custom`] holds text of its own. The errors of *building*
//! a parser, a lexer's or a grammar's, are their own types and not this
//! one, which is about the input.
//!
//! Everything an error says is built where it is made, on the error's
//! own path: a derive names the field a value was read into only when
//! that read failed, by [`Error::in_field`] in a `map_err`.
//!
//! ```
//! use parso_core::error::{Error, ErrorKind};
//!
//! let e = Error::range(19, 70000, "u16").in_field("port").in_index(2).in_field("servers");
//! assert!(matches!(e.kind(), ErrorKind::Range { value, target } if value == "70000" && target == "u16"));
//! assert_eq!(e.to_string(), "at `servers[2].port`: 70000 does not fit u16 (byte 19)");
//! let src = b"[[servers]]\nport = 70000\n";
//! assert_eq!(e.line_col(src).map(|at| (at.line, at.column)), Some((2, 8)));
//! ```

use crate::lex::ByteSet;
use std::borrow::Cow;
use std::fmt;
use std::ops::Range;

/// What went wrong, with what shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    /// The input is not in the format: `expected` could have stood
    /// where `found` does, `contexts` the rules in progress there,
    /// innermost first, where a grammar's reader says.
    Syntax { expected: Expected, found: Found, contexts: Vec<Context> },
    /// The input ends where `expected` was still to come, inside `open`
    /// where the reader knows what is open: more of it might have read.
    Eof { expected: Expected, open: Option<Open> },
    /// A value of another kind than the one asked for: `expected` a
    /// string, `found` a number.
    Type { expected: Cow<'static, str>, found: Cow<'static, str> },
    /// A value of the right kind that does not fit: `value` 300 into the
    /// `target` u8.
    Range { value: String, target: Cow<'static, str> },
    /// A field a struct must have is absent.
    Missing { field: Cow<'static, str> },
    /// A `what` (field, variant, element, ...) of a `name` the type has
    /// none of, `nearest` the one it may have meant; of a variant, `of`
    /// the enum and the names of its variants.
    Unknown { what: &'static str, name: String, nearest: Option<Cow<'static, str>>, of: Option<(&'static str, &'static [&'static str])> },
    /// A `what` of `name` given twice, `first` where the first one is
    /// when the reader knows.
    Duplicate { what: &'static str, name: String, first: Option<Range<usize>> },
    /// A limit of the reader's: `what` past `limit`.
    Limit { what: &'static str, limit: usize },
    /// The source read from or the sink written to failed: `kind` is
    /// its [`std::io::ErrorKind`], `message` what it said.
    Io { kind: std::io::ErrorKind, message: String },
    /// What a hand-written read or write says, or a writer's refusal.
    Custom { message: String },
}

/// What is still open where the input ends: `element `a``, and where it
/// opened when the reader knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Open {
    pub what: Cow<'static, str>,
    pub at: Option<Range<usize>>,
}

/// A rule in progress where a syntax error is: its name in the
/// grammar, and the byte it started at when the reader knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Context {
    pub rule: Cow<'static, str>,
    pub at: Option<usize>,
    /// Which of the rule's productions, by its label in the grammar,
    /// where the reader knows: `list`, a production of `expr`.
    pub production: Option<Cow<'static, str>>,
    /// Whether the rule began where the input does and nothing holds
    /// it: the input as a whole, which a message leaves unsaid.
    pub whole: bool,
}

impl Context {
    /// `rule` in progress from the byte `at`.
    pub fn new(rule: impl Into<Cow<'static, str>>, at: Option<usize>) -> Context {
        Context { rule: rule.into(), at, production: None, whole: false }
    }

    /// The rule as a message names it: `` `list` (`expr`) `` where its
    /// production has a label of another name, and `` `expr` `` else.
    pub fn named(&self) -> String {
        match &self.production {
            Some(p) if *p != self.rule => format!("`{p}` (`{}`)", self.rule),
            _ => format!("`{}`", self.rule),
        }
    }
}

/// What could have stood where an error is.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Expected {
    /// What the grammar names: tokens and rules, `',' or ']'`; all of
    /// them, where a message shows six.
    Names(Vec<Cow<'static, str>>),
    /// The bytes the lexer could have gone on with; a full set is any
    /// byte.
    Bytes(ByteSet),
    /// A token, where a lexer that reads characters does not say which.
    Token,
    /// `count` more `unit`s of `of`: 2 more bytes of a token's length.
    More { count: usize, unit: &'static str, of: &'static str },
    /// What the format's encoding asks for, as its reader says it: `a
    /// BOOLEAN of one byte, 0x00 or 0xFF`.
    Rule(Cow<'static, str>),
    /// What a grammar names: the `rules` that could begin there, by
    /// their names, and the `tokens` none of them begins with: `` `expr`
    /// or ']' ``.
    Rules { rules: Vec<Cow<'static, str>>, tokens: Vec<Cow<'static, str>> },
}

/// What stood where an error is.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Found {
    /// The end of the input.
    End,
    /// The byte the lexer stopped at.
    Byte(u8),
    /// The input's text, shown as it is (bytes in hex): `` `}` ``.
    Text(String),
    /// What stands there, named: `a string`, `the end of a container`.
    Named(Cow<'static, str>),
}

impl From<&'static str> for Expected {
    fn from(name: &'static str) -> Expected {
        Expected::Rule(Cow::Borrowed(name))
    }
}

impl From<String> for Expected {
    fn from(name: String) -> Expected {
        Expected::Rule(Cow::Owned(name))
    }
}

impl From<&'static str> for Found {
    fn from(name: &'static str) -> Found {
        Found::Named(Cow::Borrowed(name))
    }
}

impl From<String> for Found {
    fn from(name: String) -> Found {
        Found::Named(Cow::Owned(name))
    }
}

impl fmt::Display for Expected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Expected::Names(names) => f.write_str(&list(names)),
            Expected::Bytes(set) if set.is_full() => f.write_str("any byte"),
            Expected::Bytes(set) => f.write_str(&list(&crate::lex::byte_ranges(set))),
            Expected::Token => f.write_str("a token"),
            Expected::More { count, unit, of } => write!(f, "{} more of {of}", crate::counted::count(*count as u64, unit)),
            Expected::Rule(rule) => f.write_str(rule),
            Expected::Rules { rules, tokens } => {
                let named: Vec<Cow<'_, str>> = rules.iter().map(|r| Cow::Owned(format!("`{r}`"))).chain(tokens.iter().map(|t| Cow::Borrowed(&**t))).collect();
                f.write_str(&list(&named))
            }
        }
    }
}

impl fmt::Display for Found {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Found::End => f.write_str("end of input"),
            Found::Byte(b) => write!(f, "`{}`", crate::lex::escape_byte(*b)),
            Found::Text(text) => write!(f, "`{}`", clip(text)),
            Found::Named(name) => f.write_str(&clip(name)),
        }
    }
}

/// One step of the path to a value: a field or key by name, or an item
/// of a sequence by its index.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Segment {
    Field(Cow<'static, str>),
    Index(usize),
}

/// Why a read or a write failed. See the [module](self).
#[derive(Clone, PartialEq, Eq)]
pub struct Error(Box<Inner>);

#[derive(Debug, Clone, PartialEq, Eq)]
struct Inner {
    kind: ErrorKind,
    span: Option<Range<usize>>,
    /// Outermost first.
    path: Vec<Segment>,
    /// What to do about it, where a grammar's catalogue of messages
    /// says: [`Error::with_help`].
    help: Option<Cow<'static, str>>,
}

/// `Result` with [`Error`].
pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    /// An error of `kind` at no byte of the input.
    #[cold]
    pub fn new(kind: ErrorKind) -> Error {
        Error(Box::new(Inner { kind, span: None, path: Vec::new(), help: None }))
    }

    /// An error of `kind` at the byte `offset`.
    #[cold]
    pub fn at(offset: usize, kind: ErrorKind) -> Error {
        Error::new(kind).with_span(offset..offset)
    }

    /// An error at no byte of the input, as a hand-written `Read`
    /// refuses a value it was given whole, or a writer what it was given.
    #[cold]
    pub fn custom(what: impl fmt::Display) -> Error {
        Error::new(ErrorKind::Custom { message: what.to_string() })
    }

    /// Input not in the format at `offset`: `expected`, as the reader
    /// says what the format asks for, where `found` stands. A `found` of
    /// [`Found::End`] makes it [`ErrorKind::Eof`].
    #[cold]
    pub fn syntax(offset: usize, expected: impl Into<Expected>, found: impl Into<Found>) -> Error {
        let (expected, found) = (expected.into(), found.into());
        Error::at(offset, match found {
            Found::End => ErrorKind::Eof { expected, open: None },
            found => ErrorKind::Syntax { expected, found, contexts: Vec::new() },
        })
    }

    /// A token the grammar refuses at `offset`, `found` being its text,
    /// and `None` at the end of input, which is [`ErrorKind::Eof`]:
    /// `expected a, b or c, found `x``.
    #[cold]
    pub fn unexpected<S: Into<Cow<'static, str>>>(
        offset: usize,
        expected: impl IntoIterator<Item = S>,
        found: Option<Found>,
    ) -> Error {
        let expected = Expected::Names(expected.into_iter().map(Into::into).collect());
        Error::syntax(offset, expected, found.unwrap_or(Found::End))
    }

    /// The input ends at `offset` where `expected` was to come.
    #[cold]
    pub fn eof(offset: usize, expected: impl Into<Expected>) -> Error {
        Error::at(offset, ErrorKind::Eof { expected: expected.into(), open: None })
    }

    /// The input ends at `offset` inside `what`, which opened at `at`
    /// when the reader knows: `the input ends inside element `a``.
    #[cold]
    pub fn unclosed(offset: usize, what: impl Into<Cow<'static, str>>, at: Option<Range<usize>>) -> Error {
        let open = Some(Open { what: what.into(), at });
        Error::at(offset, ErrorKind::Eof { expected: Expected::Names(Vec::new()), open })
    }

    /// The same syntax error with the rules in progress where it is,
    /// innermost first.
    #[cold]
    pub fn with_contexts(mut self, rules: Vec<Context>) -> Error {
        // A tier of precedence, `expr$lvl2`, is its rule; and a rule in
        // itself, tier in tier, one rule from where the outermost began.
        let mut kept: Vec<Context> = Vec::with_capacity(rules.len());
        for mut c in rules {
            let cut = crate::lr::rule_of(&c.rule).len();
            match &mut c.rule {
                Cow::Borrowed(s) => *s = &s[..cut],
                Cow::Owned(s) => s.truncate(cut),
            }
            match kept.last_mut() {
                Some(last) if last.rule == c.rule => {
                    last.at = c.at;
                    last.whole = c.whole;
                }
                _ => kept.push(c),
            }
        }
        let rules = kept;
        match &mut self.0.kind {
            ErrorKind::Syntax { contexts, .. } => *contexts = rules,
            // At the end of input the innermost is what is still open,
            // the input as a whole too: an unclosed `(` of it is said.
            ErrorKind::Eof { open: open @ None, .. } => {
                *open = rules.into_iter().next().map(|c| Open { what: format!("`{}`", c.rule).into(), at: c.at.map(|at| at..at) });
            }
            _ => {}
        }
        self
    }

    /// A value of another kind than `expected`, at `offset`:
    /// `expected a string, found a number`.
    #[cold]
    pub fn mismatch(offset: usize, expected: impl Into<Cow<'static, str>>, found: impl Into<Cow<'static, str>>) -> Error {
        Error::at(offset, ErrorKind::Type { expected: expected.into(), found: found.into() })
    }

    /// `value` at `offset`, which does not fit `target`: `300 does not fit u8`.
    #[cold]
    pub fn range(offset: usize, value: impl fmt::Display, target: impl Into<Cow<'static, str>>) -> Error {
        Error::at(offset, ErrorKind::Range { value: value.to_string(), target: target.into() })
    }

    /// A struct read without its `field`: `missing field `name``.
    #[cold]
    pub fn missing(offset: usize, field: impl Into<Cow<'static, str>>) -> Error {
        Error::at(offset, ErrorKind::Missing { field: field.into() })
    }

    /// As [`missing`](Self::missing), of a field read after `prefix`,
    /// a flattened one's: the name said is the prefixed one.
    #[cold]
    #[inline(never)]
    pub fn missing_after(offset: usize, prefix: &str, field: &'static str) -> Error {
        if prefix.is_empty() {
            Error::missing(offset, field)
        } else {
            Error::missing(offset, format!("{prefix}{field}"))
        }
    }

    /// A `what` of a `name` the type has none of: `unknown field `x``.
    #[cold]
    pub fn unknown(offset: usize, what: &'static str, name: impl fmt::Display) -> Error {
        Error::at(offset, ErrorKind::Unknown { what, name: name.to_string(), nearest: None, of: None })
    }

    /// As [`unknown`](Self::unknown), with the name of `among` nearest
    /// to `name`, if one is near enough to be what was meant.
    #[cold]
    pub fn unknown_among(offset: usize, what: &'static str, name: &str, among: &[&'static str]) -> Error {
        Error::at(offset, ErrorKind::Unknown { what, name: name.to_string(), nearest: nearest(name, among).map(Cow::Borrowed), of: None })
    }

    /// A variant of `name` the enum `of` has none of, `among` its
    /// variants': said with the one nearest, or else with every one.
    #[cold]
    pub fn unknown_variant(offset: usize, name: &str, of: &'static str, among: &'static [&'static str]) -> Error {
        Error::at(offset, ErrorKind::unknown_variant(name, of, among))
    }

    /// As [`unknown_among`](Self::unknown_among), among names made
    /// while reading: a flattened field's, after its prefix.
    #[cold]
    pub fn unknown_near(offset: usize, what: &'static str, name: &str, among: &[String]) -> Error {
        let among: Vec<&str> = among.iter().map(String::as_str).collect();
        let near = nearest(name, &among).map(|n| Cow::Owned(n.to_owned()));
        Error::at(offset, ErrorKind::Unknown { what, name: name.to_string(), nearest: near, of: None })
    }

    /// A `what` of `name` given a second time at `offset`.
    #[cold]
    pub fn duplicate(offset: usize, what: &'static str, name: impl fmt::Display) -> Error {
        Error::at(offset, ErrorKind::Duplicate { what, name: name.to_string(), first: None })
    }

    /// `what` past the reader's `limit` at `offset`: nesting past 128.
    #[cold]
    pub fn limit(offset: usize, what: &'static str, limit: usize) -> Error {
        Error::at(offset, ErrorKind::Limit { what, limit })
    }

    /// The source or the sink failed.
    #[cold]
    pub fn io(e: std::io::Error) -> Error {
        Error::new(ErrorKind::Io { kind: e.kind(), message: e.to_string() })
    }

    /// The error with `help`, what a person would do about it: a
    /// grammar's catalogue says it of the state the error was found in.
    /// [`Display`](fmt::Display) puts it after the message.
    #[cold]
    pub fn with_help(mut self, help: impl Into<Cow<'static, str>>) -> Error {
        self.0.help = Some(help.into());
        self
    }

    /// What [`Error::with_help`] gave; [`Diagnostic::help`](crate::diagnostic::Diagnostic::help)
    /// says it, or else a help of the kind's own.
    pub fn help_text(&self) -> Option<&str> {
        self.0.help.as_deref()
    }

    /// The error said with `what` as what was expected, where it is of
    /// a value of another kind or another syntax than the type reads:
    /// a derived type's `expecting = "a point"`. Others are as they were.
    #[cold]
    pub fn expecting(mut self, what: &'static str) -> Error {
        match &mut self.0.kind {
            ErrorKind::Type { expected, .. } => *expected = Cow::Borrowed(what),
            ErrorKind::Syntax { expected, .. } => *expected = Expected::Rule(Cow::Borrowed(what)),
            _ => {}
        }
        self
    }

    /// The same error with `span` for where it is.
    #[cold]
    pub fn with_span(mut self, span: Range<usize>) -> Error {
        self.0.span = Some(span);
        self
    }

    /// The same error inside the field or key `name`: what a derive says
    /// of the field it read when that read failed.
    #[cold]
    #[inline(never)]
    pub fn in_field(mut self, name: impl Into<Cow<'static, str>>) -> Error {
        self.0.path.insert(0, Segment::Field(name.into()));
        self
    }

    /// The same error inside the item `index` of a sequence.
    #[cold]
    #[inline(never)]
    pub fn in_index(mut self, index: usize) -> Error {
        self.0.path.insert(0, Segment::Index(index));
        self
    }

    /// The same error of a text `by` bytes further on, for an input that
    /// was read from past its start.
    #[cold]
    pub fn shifted(self, by: usize) -> Error {
        self.moved(|at| at.start + by..at.end + by)
    }

    /// The same error of a text read from inside another input, for an
    /// adapter that reads a text out of a value — a string's of a
    /// document — and reads the text as its own input: each place it
    /// says, bytes of the text, is where `outer` says they stand in the
    /// input, and one that says none is at `whole`, where the text
    /// stood. What it says is kept.
    #[cold]
    pub fn within(self, whole: Range<usize>, outer: impl Fn(Range<usize>) -> Range<usize>) -> Error {
        match self.0.span {
            Some(_) => self.moved(outer),
            None => self.with_span(whole),
        }
    }

    fn moved(mut self, to: impl Fn(Range<usize>) -> Range<usize>) -> Error {
        if let Some(span) = &mut self.0.span {
            *span = to(span.clone());
        }
        match &mut self.0.kind {
            ErrorKind::Duplicate { first: Some(first), .. } | ErrorKind::Eof { open: Some(Open { at: Some(first), .. }), .. } => {
                *first = to(first.clone());
            }
            ErrorKind::Syntax { contexts, .. } => {
                for at in contexts.iter_mut().filter_map(|c| c.at.as_mut()) {
                    *at = to(*at..*at).start;
                }
            }
            _ => {}
        }
        self
    }

    /// What went wrong, with what shows it.
    pub fn kind(&self) -> &ErrorKind {
        &self.0.kind
    }

    /// What went wrong, to change: a reader that knows more than the one
    /// that made the error says it here, as where a duplicate's first is.
    pub fn kind_mut(&mut self) -> &mut ErrorKind {
        &mut self.0.kind
    }

    /// The bytes of the input the error is at, a point where `start ==
    /// end`; `None` for one of no byte.
    pub fn span(&self) -> Option<Range<usize>> {
        self.0.span.clone()
    }

    /// The byte the error is at, when it has one.
    pub fn offset(&self) -> Option<usize> {
        self.0.span.as_ref().map(|span| span.start)
    }

    /// What could have stood where a syntax error is, or was still to
    /// come where the input ends.
    pub fn expected(&self) -> Option<&Expected> {
        match &self.0.kind {
            ErrorKind::Syntax { expected, .. } | ErrorKind::Eof { expected, .. } => Some(expected),
            _ => None,
        }
    }

    /// What stood there instead, for a syntax error, and [`Found::End`]
    /// where the input ends.
    pub fn found(&self) -> Option<&Found> {
        match &self.0.kind {
            ErrorKind::Syntax { found, .. } => Some(found),
            ErrorKind::Eof { .. } => Some(&Found::End),
            _ => None,
        }
    }

    /// The fields and indexes to the value the error is in, outermost
    /// first; empty where no reader said.
    pub fn path(&self) -> &[Segment] {
        &self.0.path
    }

    /// The path as written: `servers[2].port`.
    pub fn path_text(&self) -> String {
        Self::written(&self.0.path)
    }

    /// The path as an error says it: [`path_text`](Self::path_text), but
    /// for an unknown key whose path ends in that key, which is said
    /// already, the path to where it stands: `server` of an unknown
    /// `db_prot` there, and nothing at the top.
    pub fn path_said(&self) -> String {
        let path = match (&self.0.kind, self.0.path.split_last()) {
            (ErrorKind::Unknown { name, .. }, Some((Segment::Field(last), before))) if last == name => before,
            _ => &self.0.path[..],
        };
        Self::written(path)
    }

    fn written(path: &[Segment]) -> String {
        let mut out = String::new();
        for segment in path {
            match segment {
                Segment::Field(name) => {
                    if !out.is_empty() {
                        out.push('.');
                    }
                    out.push_str(name);
                }
                Segment::Index(i) => {
                    use fmt::Write;
                    let _ = write!(out, "[{i}]");
                }
            }
        }
        out
    }

    /// What is wrong, without where, in words made of the kind's
    /// evidence.
    pub fn message(&self) -> String {
        let mut out = self.message_alone();
        if let Some(said) = self.parsing(3) {
            out.push(' ');
            out.push_str(&said);
        }
        out
    }

    /// The rules a syntax error was in as a message says them: `while
    /// parsing `list` (`expr`) in `bind``, `most` at most, a rule in
    /// itself once and the input as a whole not at all; `None` where
    /// there are none to say.
    pub fn parsing(&self, most: usize) -> Option<String> {
        let ErrorKind::Syntax { contexts, .. } = &self.0.kind else { return None };
        let mut rules: Vec<&Context> = contexts.iter().filter(|c| !c.whole).collect();
        rules.dedup_by(|a, b| a.rule == b.rule);
        if rules.is_empty() {
            return None;
        }
        let mut out = String::from("while parsing ");
        for (i, c) in rules.iter().take(most).enumerate() {
            if i > 0 {
                out.push_str(" in ");
            }
            out.push_str(&if i == 0 { c.named() } else { format!("`{}`", c.rule) });
        }
        if rules.len() > most {
            out.push_str(" in ...");
        }
        Some(out)
    }

    /// [`message`](Self::message) without the rules it was in, which a
    /// diagnostic says apart.
    pub fn message_alone(&self) -> String {
        match &self.0.kind {
            ErrorKind::Syntax { expected, found, .. } => match expected {
                Expected::Token => format!("no token starts with {found}"),
                expected => format!("expected {expected}, found {found}"),
            },
            ErrorKind::Eof { expected: Expected::More { count, unit, of }, .. } => {
                format!("the input ends {} short of {of}", crate::counted::count(*count as u64, unit))
            }
            ErrorKind::Eof { expected: Expected::Names(names), open: Some(open) } if names.is_empty() => {
                format!("the input ends inside {}", open.what)
            }
            ErrorKind::Eof { expected, open: Some(open) } => {
                format!("expected {expected}, found end of input inside {}", open.what)
            }
            ErrorKind::Eof { expected, open: None } => format!("expected {expected}, found end of input"),
            ErrorKind::Type { expected, found } => format!("expected {expected}, found {found}"),
            ErrorKind::Range { value, target } => format!("{value} does not fit {target}"),
            ErrorKind::Missing { field } => format!("missing field `{field}`"),
            ErrorKind::Unknown { what, name, nearest, of } => {
                let of_enum = of.filter(|(e, _)| !e.is_empty()).map(|(e, _)| format!(" of `{e}`")).unwrap_or_default();
                let name = clip(name);
                match (nearest, of) {
                    (Some(near), _) => format!("unknown {what} `{name}`{of_enum}, perhaps `{near}`"),
                    (None, Some((_, among @ [_, ..]))) => format!("unknown {what} `{name}`{of_enum}, expected {}", listed(among)),
                    (None, _) => format!("unknown {what} `{name}`{of_enum}"),
                }
            }
            ErrorKind::Duplicate { what, name, .. } => format!("{what} `{}` given twice", clip(name)),
            ErrorKind::Limit { what, limit } => format!("{what} past the limit of {limit}"),
            ErrorKind::Io { message, .. } => message.clone(),
            ErrorKind::Custom { message } => message.clone(),
        }
    }

    /// The line and columns of the error's first byte in `src`, the input
    /// it was read from; `None` for an error at no byte.
    pub fn line_col(&self, src: &[u8]) -> Option<LineCol> {
        self.offset().map(|offset| line_col(src, offset))
    }

    /// The error drawn over `src`, the input it was read from, named
    /// `input`: [`diagnostic::render_bytes`](crate::diagnostic::render_bytes)
    /// in ASCII, without colour.
    pub fn render(&self, src: &[u8]) -> String {
        crate::diagnostic::render_bytes(self, src, "input", &crate::diagnostic::Config::ascii())
    }
}

impl ErrorKind {
    /// [`Error::unknown_variant`]'s kind, without a place.
    pub fn unknown_variant(name: &str, of: &'static str, among: &'static [&'static str]) -> ErrorKind {
        ErrorKind::Unknown { what: "variant", name: name.to_string(), nearest: nearest(name, among).map(Cow::Borrowed), of: Some((of, among)) }
    }
}

/// Text from the input as a message quotes it: a character a terminal
/// would act on as `\u{FFFD}`, and past 64 characters the first 64, `…`
/// and the length. The error keeps the text whole.
fn clip(text: &str) -> Cow<'_, str> {
    let long = text.chars().nth(64).is_some();
    if !long && !text.chars().any(hidden) {
        return Cow::Borrowed(text);
    }
    let mut out: String = text.chars().take(64).map(|c| if hidden(c) { '\u{FFFD}' } else { c }).collect();
    if long {
        out += &format!("… ({} bytes)", text.len());
    }
    Cow::Owned(out)
}

/// A character a terminal would act on rather than draw: a control
/// character but tab, or a bidi embedding, override or isolate.
pub(crate) fn hidden(c: char) -> bool {
    (c.is_control() && c != '\t') || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Names as a list says them: `` `a`, `b` or `c` ``, the first eight of
/// more and how many are left.
fn listed(names: &[&str]) -> String {
    let shown: Vec<String> = names.iter().take(8).map(|n| format!("`{n}`")).collect();
    match (names.len(), &shown[..]) {
        (n, _) if n > 8 => format!("{}, or one of {} more", shown.join(", "), n - 8),
        (_, [one]) => one.clone(),
        (_, [rest @ .., last]) => format!("{} or {last}", rest.join(", ")),
        _ => String::new(),
    }
}

/// The name of `among` nearest to `name` by edits, if it is near enough
/// to be what was meant: a third of its letters at most, and one at least.
/// A name past 64 bytes was meant as none, and a name whose length is
/// already too far is not compared, so the search costs a bounded amount.
pub fn nearest<'a>(name: &str, among: &[&'a str]) -> Option<&'a str> {
    if name.len() > 64 {
        return None;
    }
    let count = name.chars().count();
    let most = (count / 3).max(1);
    among
        .iter()
        .filter(|near| near.chars().count().abs_diff(count) <= most)
        .map(|&near| (edits(name, near), near))
        .filter(|&(d, _)| d <= most)
        .min_by_key(|&(d, _)| d)
        .map(|(_, near)| near)
}

/// Edits from `a` to `b` in characters: a letter put in, taken out,
/// changed, or two side by side swapped.
fn edits(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for j in 0..=b.len() {
        d[0][j] = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let changed = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + changed);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

/// `a, b or c`, cut at six: `a, b, c, d, e, f, ...`.
fn list<S: AsRef<str>>(items: &[S]) -> String {
    let mut out = String::new();
    let shown = &items[..items.len().min(6)];
    for (i, part) in shown.iter().enumerate() {
        let last = i + 1 == shown.len() && shown.len() == items.len();
        out.push_str(match i {
            0 => "",
            _ if last => " or ",
            _ => ", ",
        });
        out.push_str(part.as_ref());
    }
    if shown.len() < items.len() {
        out.push_str(", ...");
    }
    out
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let path = self.path_said();
        let pathed = !path.is_empty();
        if pathed {
            write!(f, "at `{path}`: ")?;
        }
        let message = self.message();
        match (&self.0.kind, self.offset()) {
            (ErrorKind::Syntax { .. }, Some(at)) => write!(f, "syntax error at byte {at}: {message}"),
            (_, Some(at)) if pathed => write!(f, "{message} (byte {at})"),
            (_, Some(at)) => write!(f, "{message} at byte {at}"),
            (_, None) => f.write_str(&message),
        }?;
        match &self.0.help {
            Some(help) => write!(f, "; {help}"),
            None => Ok(()),
        }
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut d = f.debug_struct("Error");
        d.field("kind", &self.0.kind).field("span", &self.0.span);
        if !self.0.path.is_empty() {
            d.field("path", &self.path_text());
        }
        if let Some(help) = &self.0.help {
            d.field("help", help);
        }
        d.finish()
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    #[cold]
    fn from(e: std::io::Error) -> Error {
        Error::io(e)
    }
}

/// Where a byte of a text is, for a person: its line from 1, its column
/// from 1 in characters, and from 0 in UTF-8 bytes and in UTF-16 code
/// units, as an editor's protocol counts them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineCol {
    pub line: usize,
    /// In characters, from 1.
    pub column: usize,
    /// In UTF-8 bytes from the line's start, from 0.
    pub utf8: usize,
    /// In UTF-16 code units from the line's start, from 0.
    pub utf16: usize,
}

/// Where the byte `offset` of `src` is. A line ends after `\n`; an
/// offset past the end is at the end. Bytes that are not UTF-8 count a
/// character each.
pub fn line_col(src: &[u8], offset: usize) -> LineCol {
    let offset = offset.min(src.len());
    let before = &src[..offset];
    let line_start = before.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    let line = 1 + before.iter().filter(|&&b| b == b'\n').count();
    let (chars, utf16) = widths(&src[line_start..offset]);
    LineCol { line, column: chars + 1, utf8: offset - line_start, utf16 }
}

/// The characters and UTF-16 code units of `bytes`, a byte that is not
/// UTF-8 one of each.
fn widths(bytes: &[u8]) -> (usize, usize) {
    let (mut chars, mut utf16) = (0, 0);
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            chars += 1;
            utf16 += c.len_utf16();
        }
        chars += chunk.invalid().len();
        utf16 += chunk.invalid().len();
    }
    (chars, utf16)
}

#[cfg(feature = "serde")]
mod with_serde {
    use super::{nearest, Cow, Error, ErrorKind};
    use std::fmt::Display;

    impl serde::de::Error for Error {
        #[cold]
        fn custom<T: Display>(msg: T) -> Self {
            Error::custom(msg)
        }

        #[cold]
        fn invalid_type(unexp: serde::de::Unexpected<'_>, exp: &dyn serde::de::Expected) -> Self {
            Error::new(ErrorKind::Type { expected: exp.to_string().into(), found: unexp.to_string().into() })
        }

        #[cold]
        fn invalid_value(unexp: serde::de::Unexpected<'_>, exp: &dyn serde::de::Expected) -> Self {
            Error::new(ErrorKind::Range { value: unexp.to_string(), target: exp.to_string().into() })
        }

        #[cold]
        fn invalid_length(len: usize, exp: &dyn serde::de::Expected) -> Self {
            Error::new(ErrorKind::Type { expected: exp.to_string().into(), found: format!("{len} items").into() })
        }

        #[cold]
        fn unknown_variant(variant: &str, expected: &'static [&'static str]) -> Self {
            Error::new(ErrorKind::Unknown { what: "variant", name: variant.to_string(), nearest: nearest(variant, expected).map(Cow::Borrowed), of: Some(("", expected)) })
        }

        #[cold]
        fn unknown_field(field: &str, expected: &'static [&'static str]) -> Self {
            Error::new(ErrorKind::Unknown { what: "field", name: field.to_string(), nearest: nearest(field, expected).map(Cow::Borrowed), of: None })
        }

        #[cold]
        fn missing_field(field: &'static str) -> Self {
            Error::new(ErrorKind::Missing { field: field.into() })
        }

        #[cold]
        fn duplicate_field(field: &'static str) -> Self {
            Error::new(ErrorKind::Duplicate { what: "field", name: field.to_string(), first: None })
        }
    }

    impl serde::ser::Error for Error {
        #[cold]
        fn custom<T: Display>(msg: T) -> Self {
            Error::custom(msg)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_is_one_pointer_wide() {
        assert_eq!(std::mem::size_of::<Error>(), 8);
        assert_eq!(std::mem::size_of::<Result<()>>(), 8);
        assert_eq!(std::mem::size_of::<Result<u8>>(), 16);
        assert_eq!(std::mem::size_of::<Result<u64>>(), 16);
    }

    #[test]
    fn the_nearest_name_is_searched_only_near_its_length() {
        assert_eq!(nearest("Circl", &["Circle", "Square"]), Some("Circle"));
        assert_eq!(nearest("Cle", &["Circle"]), None);
        let (long, longer) = ("a".repeat(64), "a".repeat(65));
        assert_eq!(nearest(&long, &[&longer]), Some(&*longer));
        assert_eq!(nearest(&longer, &[&long]), None);
    }

    #[test]
    fn an_expected_list_reads_as_a_sentence() {
        let s = |n: usize| -> Vec<String> { (0..n).map(|i| format!("t{i}")).collect() };
        let say = |n: usize, found: Option<&str>| Error::unexpected(3, s(n), found.map(|f| Found::Text(f.into()))).to_string();
        assert_eq!(say(1, Some("x")), "syntax error at byte 3: expected t0, found `x`");
        assert_eq!(say(2, None), "expected t0 or t1, found end of input at byte 3");
        assert_eq!(say(3, Some("x")), "syntax error at byte 3: expected t0, t1 or t2, found `x`");
        assert_eq!(say(6, Some("x")), "syntax error at byte 3: expected t0, t1, t2, t3, t4 or t5, found `x`");
        assert_eq!(say(7, Some("x")), "syntax error at byte 3: expected t0, t1, t2, t3, t4, t5, ..., found `x`");
        let seven = Error::unexpected(3, s(7), None);
        let ErrorKind::Eof { expected: Expected::Names(names), open: None } = seven.kind() else { panic!("{seven:?}") };
        assert_eq!((names.len(), &*names[6]), (7, "t6"));
        assert_eq!(seven.found(), Some(&Found::End));
    }

    #[test]
    fn a_tier_is_its_rule_and_a_rule_in_itself_is_said_once() {
        let c = |rule: &'static str, at| Context::new(rule, Some(at));
        let e = Error::syntax(9, Expected::Rule("a term".into()), Found::Text(")".into()))
            .with_contexts(vec![c("expr$lvl2", 8), c("expr$lvl1", 5), c("atom", 4), c("expr", 0)]);
        let ErrorKind::Syntax { contexts, .. } = e.kind() else { panic!("{e:?}") };
        assert_eq!(contexts.iter().map(|c| (&*c.rule, c.at)).collect::<Vec<_>>(), [("expr", Some(5)), ("atom", Some(4)), ("expr", Some(0))]);
        assert!(e.message().ends_with("while parsing `expr` in `atom` in `expr`"), "{e}");
        // At the end of input, the innermost is what is open.
        let e = Error::syntax(3, Expected::Rule("a term".into()), Found::End).with_contexts(vec![c("expr$lvl1", 1)]);
        let ErrorKind::Eof { open: Some(open), .. } = e.kind() else { panic!("{e:?}") };
        assert_eq!((&*open.what, open.at.clone()), ("`expr`", Some(1..1)));
    }

    #[test]
    fn the_input_as_a_whole_goes_unsaid_and_the_innermost_names_its_production() {
        let at = |rule: &'static str, at, production: Option<&'static str>, whole| Context {
            rule: rule.into(),
            at: Some(at),
            production: production.map(Into::into),
            whole,
        };
        let expected = Expected::Rules { rules: vec!["expr".into()], tokens: vec!["']'".into()] };
        let e = Error::syntax(10, expected.clone(), Found::Text("*".into()))
            .with_contexts(vec![at("expr$lvl5", 6, Some("list"), false), at("bind", 2, Some("set"), false), at("expr", 0, Some("set"), true)]);
        assert_eq!(e.message(), "expected `expr` or ']', found `*` while parsing `list` (`expr`) in `bind`");
        assert_eq!(e.message_alone(), "expected `expr` or ']', found `*`");
        // Kept in the data, all three.
        let ErrorKind::Syntax { contexts, .. } = e.kind() else { panic!("{e:?}") };
        assert_eq!(contexts.len(), 3);
        // The start rule alone is said as nothing.
        let e = Error::syntax(4, expected, Found::Text("*".into())).with_contexts(vec![at("expr", 0, None, true)]);
        assert_eq!(e.message(), "expected `expr` or ']', found `*`");
        assert_eq!(e.parsing(3), None);
        // At the end of input what is open is said, the start rule too.
        let e = Error::syntax(2, Expected::Names(vec!["')'".into()]), Found::End).with_contexts(vec![at("expr", 0, Some("paren"), true)]);
        assert_eq!(e.message(), "expected ')', found end of input inside `expr`");
    }

    #[test]
    fn each_kind_says_itself_from_its_evidence() {
        let said = |e: Error| e.to_string();
        assert_eq!(said(Error::mismatch(12, "a string", "a number")), "expected a string, found a number at byte 12");
        assert_eq!(said(Error::missing(0, "host")), "missing field `host` at byte 0");
        assert_eq!(said(Error::range(5, 300, "u8")), "300 does not fit u8 at byte 5");
        assert_eq!(said(Error::unknown(1, "field", "hots")), "unknown field `hots` at byte 1");
        assert_eq!(said(Error::unknown_among(1, "field", "hots", &["host", "port"])), "unknown field `hots`, perhaps `host` at byte 1");
        assert_eq!(Error::unknown_among(1, "field", "zzzz", &["host", "port"]).kind(), &ErrorKind::Unknown { what: "field", name: "zzzz".into(), nearest: None, of: None });
        assert_eq!(said(Error::unknown_variant(0, "quic", "Listener", &["unix", "tcp", "stop"])), "unknown variant `quic` of `Listener`, expected `unix`, `tcp` or `stop` at byte 0");
        assert_eq!(said(Error::unknown_variant(0, "tpc", "Listener", &["unix", "tcp"])), "unknown variant `tpc` of `Listener`, perhaps `tcp` at byte 0");
        assert_eq!(said(Error::duplicate(9, "key", "id")), "key `id` given twice at byte 9");
        assert_eq!(said(Error::limit(4, "nesting", 128)), "nesting past the limit of 128 at byte 4");
        assert_eq!(said(Error::eof(4, Expected::More { count: 1, unit: "byte", of: "this token's length" })), "the input ends 1 byte short of this token's length at byte 4");
        assert_eq!(said(Error::unclosed(4, "element `a`", Some(0..3))), "the input ends inside element `a` at byte 4");
        let context = |rule: &'static str, at| Context::new(rule, Some(at));
        let inner = Error::unexpected(9, ["')'"], Some(Found::Text(";".into()))).with_contexts(vec![context("call", 4), context("expr", 0)]);
        assert_eq!(said(inner.clone()), "syntax error at byte 9: expected ')', found `;` while parsing `call` in `expr`");
        assert_eq!(inner.shifted(1).kind(), Error::unexpected(10, ["')'"], Some(Found::Text(";".into()))).with_contexts(vec![context("call", 5), context("expr", 1)]).kind());
        assert_eq!(said(Error::syntax(7, Expected::Bytes(ByteSet::single(b',').union(ByteSet::single(b']'))), Found::Byte(b'x'))), "syntax error at byte 7: expected ',' or ']', found `x`");
        assert_eq!(said(Error::syntax(7, Expected::Token, Found::Byte(0xff))), "syntax error at byte 7: no token starts with `\\xff`");
        assert_eq!(said(Error::syntax(7, "a NULL of no bytes", "bytes")), "syntax error at byte 7: expected a NULL of no bytes, found bytes");
        assert!(matches!(Error::syntax(7, "a value", Found::End).kind(), ErrorKind::Eof { .. }));
        assert_eq!(Error::custom("boom").offset(), None);
        assert_eq!(said(Error::custom("boom")), "boom");
        assert_eq!(Error::range(7, 1, "u8").shifted(3).span(), Some(10..10));
    }

    #[test]
    fn an_inner_error_is_placed_in_the_outer_input() {
        // A text read out of bytes 10..17 of the whole, read as an input
        // of its own: its error says places in the text's bytes.
        let outer = |at: Range<usize>| 10 + at.start..10 + at.end;
        let e = Error::unexpected(5, ["')'"], Some(Found::Text(";".into())))
            .with_contexts(vec![Context::new("call", Some(4)), Context::new("expr", None)]);
        let placed = e.within(10..17, outer);
        assert_eq!(placed.span(), Some(15..15));
        let ErrorKind::Syntax { contexts, .. } = placed.kind() else { panic!("{placed:?}") };
        assert_eq!(contexts.iter().map(|c| (&*c.rule, c.at)).collect::<Vec<_>>(), [("call", Some(14)), ("expr", None)]);
        let e = Error::at(6, ErrorKind::Duplicate { what: "key", name: "id".into(), first: Some(2..5) });
        let placed = e.within(10..17, outer);
        assert_eq!(placed.span(), Some(16..16));
        let ErrorKind::Duplicate { first, .. } = placed.kind() else { panic!("{placed:?}") };
        assert_eq!(first.clone(), Some(12..15));
        let placed = Error::unclosed(7, "element `a`", Some(1..3)).within(10..17, outer);
        assert_eq!(placed.span(), Some(17..17));
        let ErrorKind::Eof { open: Some(open), .. } = placed.kind() else { panic!("{placed:?}") };
        assert_eq!(open.at.clone(), Some(11..13));
        assert_eq!(Error::custom("not a number").within(10..17, outer).span(), Some(10..17));
    }

    #[test]
    fn a_path_is_outermost_first_and_printed_before() {
        let e = Error::range(41, 70000, "u16").in_field("port").in_index(2).in_field("servers");
        assert_eq!(e.path(), &[Segment::Field("servers".into()), Segment::Index(2), Segment::Field("port".into())]);
        assert_eq!(e.to_string(), "at `servers[2].port`: 70000 does not fit u16 (byte 41)");
        assert_eq!(Error::custom("x").in_index(0).to_string(), "at `[0]`: x");
    }

    #[test]
    fn lines_and_columns_count_characters_and_utf16_units() {
        let src = "a = 1\nnamé = \"𝄞\" x\n".as_bytes();
        let x = src.iter().position(|&b| b == b'x').unwrap();
        let at = line_col(src, x);
        // `namé = "𝄞" ` is 11 characters, 15 bytes, 12 UTF-16 units.
        assert_eq!(at, LineCol { line: 2, column: 12, utf8: 15, utf16: 12 });
        assert_eq!(line_col(src, 0), LineCol { line: 1, column: 1, utf8: 0, utf16: 0 });
        assert_eq!(line_col(src, 6), LineCol { line: 2, column: 1, utf8: 0, utf16: 0 });
        assert_eq!(line_col(src, 999).line, 3);
        assert_eq!(line_col(b"\xff\xfex", 2), LineCol { line: 1, column: 3, utf8: 2, utf16: 2 });
    }

    #[test]
    fn a_rendered_error_is_drawn_as_a_diagnostic() {
        let src = "[server]\nnamé = 70000\n".as_bytes();
        let start = src.windows(5).position(|w| w == b"70000").unwrap();
        let e = Error::range(start, 70000, "u16").with_span(start..start + 5).in_field("port");
        assert_eq!(
            e.render(src),
            "Error[parso::range]: 70000 does not fit u16\n   ,-[input:2:8]\n   |\n 2 | namé = 70000\n   |        --^--\n   |          `-- does not fit u16\n   |\n   | Note: in `port`\n---'\n"
        );
        assert_eq!(Error::custom("x").render(src), "Error[parso::custom]: x\n");
    }
}
