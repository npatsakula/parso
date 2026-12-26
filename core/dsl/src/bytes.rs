//! A lexer over bytes: tokens that abut, each a header and what the
//! header counts.

use crate::lexer::{Budget, Size};
use crate::{Error, At};
use parso_core::counted::{Count, CountFrom, CountedCtorError, CountedLexer, Form as CheckedForm, Then, Written};
use parso_core::re::Re;

/// The most tokens a byte lexer declares, the end token not among them.
pub const MAX_TOKENS: usize = 253;

/// A regular expression over bytes, as written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Bytes {
    /// One of these ranges, or with `true` none of them.
    Class(Vec<(u8, u8)>, bool),
    Text(Vec<u8>),
    Any,
    Concat(Vec<Bytes>),
    Alt(Vec<Bytes>),
    Star(Box<Bytes>),
    Plus(Box<Bytes>),
    Opt(Box<Bytes>),
    Times(Box<Bytes>, usize),
    /// From none to that many.
    Upto(Box<Bytes>, usize),
    /// What a `let` named, by its name. Only a model has these: lowering
    /// puts what was named in their place.
    Named(String),
}

/// What is said of a second `let` of one name.
pub fn named_twice(name: &str) -> String {
    format!("`{name}` is named twice")
}

/// What is said of a word that is no bytes and that no `let` gave.
pub fn unnamed(word: &str) -> String {
    format!(
        "expected bytes, found `{word}`: a byte lexer's tokens are `0xC0`, `b\"text\"`, `[0x00..=0x7F]`, `any` \
         and a part named on a line before this one, `let {word} = …;`"
    )
}

impl Bytes {
    /// The language of a lowered expression.
    pub fn re(&self) -> Re<u8> {
        match self {
            Bytes::Class(ranges, negated) => {
                let members = ranges.iter().flat_map(|&(lo, hi)| lo..=hi);
                if *negated { Re::not_set(members) } else { Re::set(members) }
            }
            Bytes::Text(text) => Re::string(text.iter().copied()),
            Bytes::Any => Re::any(),
            Bytes::Concat(parts) => Re::concat_all(parts.iter().map(Bytes::re)),
            Bytes::Alt(parts) => Re::union_all(parts.iter().map(Bytes::re)),
            Bytes::Star(inner) => inner.re().star(),
            Bytes::Plus(inner) => inner.re().plus(),
            Bytes::Opt(inner) => inner.re().opt(),
            Bytes::Times(inner, n) => inner.re().repeat(*n, *n),
            Bytes::Upto(inner, n) => inner.re().repeat(0, *n),
            Bytes::Named(name) => unreachable!("`{name}` in a lowered expression"),
        }
    }

    /// The bytes, if the expression is one string of them.
    pub fn literal(&self) -> Option<Vec<u8>> {
        match self {
            Bytes::Text(text) => Some(text.clone()),
            Bytes::Class(ranges, false) => match ranges[..] {
                [(lo, hi)] if lo == hi => Some(vec![lo]),
                _ => None,
            },
            Bytes::Concat(parts) => {
                let mut out = Vec::new();
                for part in parts {
                    out.extend(part.literal()?);
                }
                Some(out)
            }
            _ => None,
        }
    }

    /// The expression with what each name stands for in the name's place.
    /// How deep it nests and how many parts it is, each name counted as
    /// what it stands for (`sizes`, beside `lets`), each count as as many.
    pub(crate) fn measure(&self, lets: &[Let], sizes: &[Size]) -> Size {
        match self {
            Bytes::Concat(parts) | Bytes::Alt(parts) => parts.iter().map(|part| part.measure(lets, sizes)).fold(Size::ONE, Size::beside),
            Bytes::Star(inner) | Bytes::Plus(inner) | Bytes::Opt(inner) => inner.measure(lets, sizes).under(1),
            Bytes::Times(inner, n) | Bytes::Upto(inner, n) => inner.measure(lets, sizes).under(*n),
            Bytes::Named(name) => lets.iter().position(|named| named.name == *name).map_or(Size::ONE, |i| sizes[i]),
            Bytes::Text(text) => Size { depth: 0, parts: text.len() as u64, count: 0 },
            Bytes::Class(ranges, _) => Size { depth: 0, parts: ranges.len() as u64, count: 0 },
            Bytes::Any => Size::ONE,
        }
    }

    fn resolved(&self, lets: &[Let], at: At) -> Result<Bytes, Error> {
        let all = |parts: &[Bytes]| parts.iter().map(|part| part.resolved(lets, at)).collect::<Result<Vec<_>, _>>();
        let one = |inner: &Bytes| inner.resolved(lets, at).map(Box::new);
        Ok(match self {
            Bytes::Named(name) => match lets.iter().find(|named| named.name == *name) {
                Some(named) => named.bytes.clone(),
                None => return Err(Error::new(at, unnamed(name))),
            },
            Bytes::Concat(parts) => Bytes::Concat(all(parts)?),
            Bytes::Alt(parts) => Bytes::Alt(all(parts)?),
            Bytes::Star(inner) => Bytes::Star(one(inner)?),
            Bytes::Plus(inner) => Bytes::Plus(one(inner)?),
            Bytes::Opt(inner) => Bytes::Opt(one(inner)?),
            Bytes::Times(inner, n) => Bytes::Times(one(inner)?, *n),
            Bytes::Upto(inner, n) => Bytes::Upto(one(inner)?, *n),
            leaf @ (Bytes::Class(..) | Bytes::Text(_) | Bytes::Any) => leaf.clone(),
        })
    }
}

/// `let name = bytes;`: a name for a part of a token, known from its
/// line on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Let {
    pub name: String,
    pub pos: At,
    pub bytes: Bytes,
}

/// What a form's header counts: `bytes(…)`, `items(…)`, `extent(…)`.
/// The flag is `last`: the count's field is in the bytes the header was
/// written with, where without it the field is bytes more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Nothing: the token is its header.
    Plain,
    /// `items(..)`: items up to the end token's own bytes.
    Open,
    Bytes(Count, bool),
    Items(Count, bool),
    /// A container that says its length in bytes.
    Extent(Count, bool),
}

/// One form of a token: `header [bytes(…) | items(…) | extent(…)]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Form {
    pub pos: At,
    /// As written: with no field of a count in it, and nothing at all
    /// where the form is its count's field alone.
    pub header: Bytes,
    pub action: Action,
    /// Where the action's word stands.
    pub action_pos: At,
}

/// A form as the engine is built from it: the header with its count's
/// field, and what follows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoweredForm {
    pub pos: At,
    pub header: Bytes,
    pub then: Then,
}

impl Form {
    pub fn lowered(&self, lets: &[Let]) -> Result<LoweredForm, Error> {
        let mut header = self.header.resolved(lets, self.pos)?;
        let (count, last) = match self.action {
            Action::Plain => return Ok(LoweredForm { pos: self.pos, header, then: Then::Plain }),
            Action::Open => return Ok(LoweredForm { pos: self.pos, header, then: Then::OPEN }),
            Action::Bytes(count, last) | Action::Items(count, last) | Action::Extent(count, last) => (count, last),
        };
        // A field is the bytes the header ends with, and so is a varint.
        let field = match count.from.written() {
            _ if last => None,
            Written::Tag(_) => None,
            Written::Big(width) | Written::Little(width) => Some(Bytes::Times(Box::new(Bytes::Any), usize::from(width))),
            // At most ten bytes, the last with no high bit.
            Written::Varint => Some(Bytes::Concat(vec![
                Bytes::Upto(Box::new(Bytes::Class(vec![(0x80, 0xFF)], false)), 9),
                Bytes::Class(vec![(0x00, 0x7F)], false),
            ])),
        };
        if let Some(field) = field {
            header = match header {
                Bytes::Concat(mut parts) => {
                    parts.push(field);
                    Bytes::Concat(parts)
                }
                one => Bytes::Concat(vec![one, field]),
            };
        }
        let then = match self.action {
            Action::Bytes(..) => Then::Bytes(count),
            Action::Items(..) => Then::Items(count),
            _ if count.times != 1 => return Err(Error::new(self.action_pos, "a length in bytes is not multiplied")),
            _ if count == (Count { from: CountFrom::Tag(0), times: 1, plus: 0 }) => {
                return Err(Error::new(self.action_pos, "a container of no bytes holds nothing"));
            }
            _ => Then::extent(count),
        };
        Ok(LoweredForm { pos: self.pos, header, then })
    }
}

/// `Name = form | form;`, or `top Name = form;`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub name: String,
    pub pos: At,
    pub forms: Vec<Form>,
    /// The token that stands outside every container: its one form is
    /// no form of the lexer's.
    pub top: bool,
}

/// `end Name;` or `end Name = bytes;`
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct End {
    pub name: String,
    pub pos: At,
    /// The end token's own bytes, which close a container of
    /// `items(..)`, and where they stand.
    pub close: Option<(At, Bytes)>,
}

/// A byte lexer as it is written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lexer {
    pub name: String,
    pub pos: At,
    /// Every `let`, in the order written.
    pub lets: Vec<Let>,
    pub tokens: Vec<Token>,
    pub end: Option<End>,
}

/// A token of a lowered lexer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoweredToken {
    pub name: String,
    pub pos: At,
    /// None for the top token.
    pub forms: Vec<LoweredForm>,
}

/// A byte lexer as the engine is built from it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lowered {
    pub name: String,
    pub pos: At,
    pub tokens: Vec<LoweredToken>,
    /// The end token's name and where it is declared.
    pub end: Option<(String, At)>,
    pub close: Option<LoweredForm>,
    /// The top token, by its place among `tokens`, and its form.
    pub top: Option<(usize, LoweredForm)>,
}

impl Lexer {
    pub fn lower(&self) -> Result<Lowered, Error> {
        // A name is known from its line on, so to no `let` before it.
        let (mut lets, mut sizes, budget) = (Vec::with_capacity(self.lets.len()), Vec::new(), Budget::new());
        for named in &self.lets {
            if named.name == "any" || lets.iter().any(|before: &Let| before.name == named.name) {
                return Err(Error::new(named.pos, named_twice(&named.name)));
            }
            sizes.push(budget.take(named.pos, named.bytes.measure(&lets, &sizes))?);
            let bytes = named.bytes.resolved(&lets, named.pos)?;
            lets.push(Let { name: named.name.clone(), pos: named.pos, bytes });
        }
        let (mut tokens, mut top) = (Vec::with_capacity(self.tokens.len()), None);
        for token in &self.tokens {
            for form in &token.forms {
                budget.take(form.pos, form.header.measure(&lets, &sizes))?;
            }
            let mut forms = token.forms.iter().map(|form| form.lowered(&lets)).collect::<Result<Vec<_>, _>>()?;
            if token.top {
                top = Some((tokens.len(), forms.pop().expect("the top token has a form")));
            }
            tokens.push(LoweredToken { name: token.name.clone(), pos: token.pos, forms });
        }
        let close = match self.end.as_ref().and_then(|end| end.close.as_ref()) {
            Some((pos, bytes)) => {
                budget.take(*pos, bytes.measure(&lets, &sizes))?;
                Some(LoweredForm { pos: *pos, header: bytes.resolved(&lets, *pos)?, then: Then::CLOSE })
            }
            None => None,
        };
        if tokens.iter().all(|token| token.forms.is_empty()) {
            return Err(Error::new(self.pos, "the lexer has no tokens"));
        }
        let has = |then: fn(&Then) -> bool| {
            tokens.iter().flat_map(|token| &token.forms).chain(top.iter().map(|(_, form)| form)).find(|f| then(&f.then))
        };
        let uncounted = has(|then| *then == Then::OPEN);
        match (has(|then| matches!(then, Then::Items(_))), &self.end) {
            (Some(form), None) => {
                return Err(Error::new(form.pos, "a container closes with an end token: name it with `end End;`"));
            }
            (None, Some(end)) => {
                return Err(Error::new(end.pos, "no token has `items(…)` or `extent(…)`, so nothing ends"));
            }
            _ => {}
        }
        match (uncounted, &close) {
            (Some(form), None) => {
                return Err(Error::new(form.pos, "`items(..)` runs to the end token's own bytes: say them, `end End = 0xFF;`"));
            }
            (None, Some(close)) => {
                return Err(Error::new(close.pos, "no token has `items(..)`, so the end token is no bytes"));
            }
            _ => {}
        }
        let end = self.end.as_ref().map(|end| (end.name.clone(), end.pos));
        Ok(Lowered { name: self.name.clone(), pos: self.pos, tokens, end, close, top })
    }
}

impl Lowered {
    /// The forms in declaration order, with the token each is of; the
    /// end token's own bytes last, as a form of the kind past the tokens.
    pub fn forms(&self) -> Vec<(usize, &LoweredForm)> {
        self.tokens
            .iter()
            .enumerate()
            .flat_map(|(kind, token)| token.forms.iter().map(move |form| (kind, form)))
            .chain(self.close.iter().map(|form| (self.tokens.len(), form)))
            .collect()
    }

    /// The lexer built, and so held to the construction checks.
    pub fn checked(&self) -> Result<CountedLexer, Error> {
        if self.tokens.len() > MAX_TOKENS {
            return Err(Error::new(self.pos, "a byte lexer declares at most 253 tokens: a kind is a byte, and 255 is none"));
        }
        crate::lexer::bounded(self.pos, || {
            let form = |kind: usize, form: &LoweredForm| CheckedForm { kind, header: form.header.re(), then: form.then };
            let checked = CountedLexer::new(self.tokens.len(), self.forms().iter().map(|&(kind, f)| form(kind, f)).collect());
            let checked = checked.and_then(|lexer| match &self.top {
                Some((kind, top)) => lexer.with_top(form(*kind, top)),
                None => Ok(lexer),
            });
            checked.map_err(|e| self.ctor_error(&e))
        })
    }

    /// A refusal of the counted lexer's checks, by the tokens' names and
    /// under the later form of the two.
    fn ctor_error(&self, e: &CountedCtorError) -> Error {
        use CountedCtorError as E;
        // The top form is said as the form one past the last.
        let mut forms = self.forms();
        forms.extend(self.top.iter().map(|(kind, form)| (*kind, form)));
        let name = |form: usize| match self.tokens.get(forms[form].0) {
            Some(token) => &token.name,
            None => &self.end.as_ref().expect("a form past the tokens is the end's").0,
        };
        if *e == E::TopIsNoContainer {
            let (_, form) = self.top.as_ref().expect("an error of the top form");
            return Error::new(form.pos, format!("the lexer fails construction: {e}"));
        }
        if *e == E::TooLarge || *e == E::TooManyKinds {
            return Error::new(self.pos, format!("the lexer fails construction: {e}"));
        }
        let (at, what) = match *e {
            E::Nullable(i) => (i, format!("token `{}` can be no bytes at all", name(i))),
            E::Overlapping(i, j) if forms[i].0 == forms[j].0 => (j, format!("two forms of `{}` match the same bytes", name(i))),
            E::Overlapping(i, j) => (j, format!("tokens `{}` and `{}` both match some bytes", name(i), name(j))),
            E::NotPrefixFree(i, j) => (
                i.max(j),
                format!(
                    "a `{}` can be the start of a `{}`, and nothing stands between a byte lexer's tokens, \
                     so where the first ends would depend on what follows it",
                    name(i),
                    name(j)
                ),
            ),
            E::FieldOutsideHeader(i) | E::UnknownKind(i) | E::NothingCloses(i) => (i, e.to_string()),
            E::TopIsNoContainer | E::TooLarge | E::TooManyKinds => unreachable!("said above"),
            E::ZeroTimes(i) => (i, format!("a count of `{}` is multiplied by zero", name(i))),
        };
        Error::new(forms[at].1.pos, format!("the lexer fails construction: {what}"))
    }
}
