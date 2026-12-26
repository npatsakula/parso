//! Tokens whose length is written in the input, and containers whose
//! item count is: `str16 <n> <n bytes>`, `array16 <n> <n values>`.
//!
//! A regular expression can't follow a length it has just read, and a
//! context-free grammar can't count to a number in a token. So both
//! stay as they are and the counting is done here, between them, the
//! way a moded lexer keeps a stack of modes:
//!
//! * a token is a **header**, a regular expression, and what follows
//!   it ([`Then`]): nothing, a number of bytes taken in one step, or a
//!   number of items;
//! * a token that opens items pushes a **frame**; every token read
//!   inside it counts one, a nested container counting when it closes;
//!   a full frame is popped and an **end** token of no bytes is
//!   emitted in its place.
//!
//! After that a counted container reads as a bracketed one, `Array
//! value* End`, and a grammar over these kinds is an ordinary one.
//!
//! There is no whitespace and no separator, so the tokens must be a
//! prefix code: no header is the start of another. That is the one
//! construction check beyond non-emptiness, and it is what makes both
//! the lex and its reverse unique.
//!
//! This is the reference engine, on derivatives, as [`crate::lex::Lexer`]
//! is for separated tokens.

use std::fmt;

use crate::lex::{Lexed, Spanned, lang_empty};
use crate::re::Re;

/// Where in a header a count is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CountFrom {
    /// The header's first byte under this mask: `0x90 + n`.
    Tag(u8),
    /// The header's last 1, 2 or 4 bytes, big-endian.
    Field(u8),
}

/// A count read from a header: the number written, times a constant,
/// plus a constant. A map of `n` pairs is `2 * n` items; an extension
/// of `n` bytes is `n + 1` with the byte of its type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Count {
    pub from: CountFrom,
    pub times: u8,
    pub plus: u8,
}

impl Count {
    pub const fn tag(mask: u8) -> Self {
        Count { from: CountFrom::Tag(mask), times: 1, plus: 0 }
    }

    pub const fn field(width: u8) -> Self {
        Count { from: CountFrom::Field(width), times: 1, plus: 0 }
    }

    pub const fn times(mut self, n: u8) -> Self {
        self.times = n;
        self
    }

    pub const fn plus(mut self, n: u8) -> Self {
        self.plus = n;
        self
    }

    /// The count a matched header holds. Wider than any field, so
    /// `times` and `plus` can't overflow it.
    pub fn read(&self, header: &[u8]) -> u64 {
        let written = match self.from {
            CountFrom::Tag(mask) => u64::from(header[0] & mask),
            CountFrom::Field(width) => header[header.len() - usize::from(width)..]
                .iter()
                .fold(0u64, |n, &b| n << 8 | u64::from(b)),
        };
        written * u64::from(self.times) + u64::from(self.plus)
    }
}

/// What follows a header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Then {
    /// Nothing: the header is the token.
    Plain,
    /// That many bytes more, part of the token.
    Bytes(Count),
    /// That many items, then the end token.
    Items(Count),
}

/// One spelling of a token. A kind may have several: an array's count
/// in its tag, in two bytes or in four.
#[derive(Clone, Debug)]
pub struct Form {
    pub kind: usize,
    pub header: Re<u8>,
    pub then: Then,
}

/// Why a [`CountedLexer`] could not be constructed. Indices are forms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CountedCtorError {
    /// A header matches the empty string.
    Nullable(usize),
    /// Two forms share a header.
    Overlapping(usize, usize),
    /// A header of the first form is the start of a header of the
    /// second, so where the first token ends depends on what follows.
    NotPrefixFree(usize, usize),
    /// A count field is not 1, 2 or 4 bytes, or a header can be
    /// shorter than its field.
    FieldOutsideHeader(usize),
    /// A count is multiplied by zero.
    ZeroTimes(usize),
    /// A form's kind is not below the number of kinds.
    UnknownKind(usize),
}

impl fmt::Display for CountedCtorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Nullable(i) => write!(f, "the header of form {i} matches the empty string"),
            Self::Overlapping(i, j) => write!(f, "forms {i} and {j} share a header"),
            Self::NotPrefixFree(i, j) => {
                write!(f, "a header of form {i} is the start of a header of form {j}")
            }
            Self::FieldOutsideHeader(i) => {
                write!(f, "the count field of form {i} does not fit its header")
            }
            Self::ZeroTimes(i) => write!(f, "the count of form {i} is multiplied by zero"),
            Self::UnknownKind(i) => write!(f, "form {i} names a kind that does not exist"),
        }
    }
}

impl std::error::Error for CountedCtorError {}

/// Why lexing stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CountedError {
    /// No header matches at `offset`.
    Stuck { offset: usize },
    /// The token at `offset` says more bytes follow than the input has.
    TruncatedBytes { offset: usize, missing: u64 },
    /// The container opened at `offset` says more items follow than
    /// the input has: an item is at least a byte.
    TruncatedItems { offset: usize, missing: u64 },
    /// The container at `offset` is nested deeper than the limit.
    TooDeep { offset: usize },
}

impl CountedError {
    pub fn offset(&self) -> usize {
        match *self {
            Self::Stuck { offset }
            | Self::TruncatedBytes { offset, .. }
            | Self::TruncatedItems { offset, .. }
            | Self::TooDeep { offset } => offset,
        }
    }
}

impl fmt::Display for CountedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "syntax error at byte {}: ", self.offset())?;
        match self {
            Self::Stuck { .. } => write!(f, "invalid token"),
            Self::TruncatedBytes { missing, .. } => {
                write!(f, "the input ends {missing} bytes short of this token's length")
            }
            Self::TruncatedItems { missing, .. } => {
                write!(f, "the input ends {missing} items short of this container's count")
            }
            Self::TooDeep { .. } => write!(f, "nested too deep"),
        }
    }
}

impl std::error::Error for CountedError {}

/// A lexer of count-prefixed tokens over bytes.
#[derive(Debug)]
pub struct CountedLexer {
    forms: Vec<Form>,
    kinds: usize,
}

impl CountedLexer {
    /// The nesting [`CountedLexer::lex`] allows.
    pub const DEFAULT_MAX_DEPTH: usize = 512;

    /// Constructs a lexer of `kinds` token kinds from their forms,
    /// checking that the headers are a prefix code and every count
    /// lies in its header.
    pub fn new(kinds: usize, forms: Vec<Form>) -> Result<Self, CountedCtorError> {
        for (i, form) in forms.iter().enumerate() {
            if form.kind >= kinds {
                return Err(CountedCtorError::UnknownKind(i));
            }
            if form.header.nullable() {
                return Err(CountedCtorError::Nullable(i));
            }
            let (Then::Bytes(count) | Then::Items(count)) = form.then else {
                continue;
            };
            if count.times == 0 {
                return Err(CountedCtorError::ZeroTimes(i));
            }
            if let CountFrom::Field(width) = count.from {
                let shorter = Re::any().repeat(0, usize::from(width).saturating_sub(1));
                if !matches!(width, 1 | 2 | 4)
                    || !lang_empty(&form.header.clone().inter(shorter))
                {
                    return Err(CountedCtorError::FieldOutsideHeader(i));
                }
            }
        }
        for (i, a) in forms.iter().enumerate() {
            for (j, b) in forms.iter().enumerate() {
                if i < j && !lang_empty(&a.header.clone().inter(b.header.clone())) {
                    return Err(CountedCtorError::Overlapping(i, j));
                }
                let longer = a.header.clone().concat(Re::any().plus());
                if !lang_empty(&longer.inter(b.header.clone())) {
                    return Err(CountedCtorError::NotPrefixFree(i, j));
                }
            }
        }
        Ok(CountedLexer { forms, kinds })
    }

    /// The forms, in order.
    pub fn forms(&self) -> &[Form] {
        &self.forms
    }

    /// The kind of the end token, one past the declared kinds.
    pub fn end_kind(&self) -> usize {
        self.kinds
    }

    /// Lexes the whole input. A container's end is a token of
    /// [`CountedLexer::end_kind`] and no bytes, where the container's
    /// last item stops.
    pub fn lex(&self, input: &[u8]) -> Result<Vec<Spanned>, CountedError> {
        self.lex_within(input, Self::DEFAULT_MAX_DEPTH)
    }

    /// [`CountedLexer::lex`] with its own limit on nesting.
    pub fn lex_within(
        &self,
        input: &[u8],
        max_depth: usize,
    ) -> Result<Vec<Spanned>, CountedError> {
        let mut out = Vec::new();
        // Items still owed, and where the container opened.
        let mut frames: Vec<(u64, usize)> = Vec::new();
        let mut pos = 0;
        while pos < input.len() {
            let rest = &input[pos..];
            let matched = self
                .forms
                .iter()
                .find_map(|form| Some((form, form.header.longest_prefix(rest)?)));
            let Some((form, header)) = matched else {
                return Err(CountedError::Stuck { offset: pos });
            };
            let left = (rest.len() - header) as u64;
            let mut len = header;
            let mut opened = None;
            match form.then {
                Then::Plain => {}
                Then::Bytes(count) => {
                    let n = count.read(&rest[..header]);
                    if n > left {
                        return Err(CountedError::TruncatedBytes { offset: pos, missing: n - left });
                    }
                    len += n as usize;
                }
                Then::Items(count) => {
                    let n = count.read(&rest[..header]);
                    if n > left {
                        return Err(CountedError::TruncatedItems { offset: pos, missing: n - left });
                    }
                    opened = Some(n);
                }
            }
            out.push(Spanned { kind: form.kind, start: pos, len });
            pos += len;
            match opened {
                Some(n) if n > 0 => {
                    if frames.len() == max_depth {
                        return Err(CountedError::TooDeep { offset: pos - len });
                    }
                    frames.push((n, pos - len));
                    continue;
                }
                Some(_) => out.push(Spanned { kind: self.kinds, start: pos, len: 0 }),
                None => {}
            }
            // One item is complete; so is every container it was last in.
            while let Some((owed, _)) = frames.last_mut() {
                *owed -= 1;
                if *owed > 0 {
                    break;
                }
                frames.pop();
                out.push(Spanned { kind: self.kinds, start: pos, len: 0 });
            }
        }
        match frames.last() {
            Some(&(missing, offset)) => Err(CountedError::TruncatedItems { offset, missing }),
            None => Ok(out),
        }
    }

    /// Prints tokens one after another, end tokens being no bytes.
    /// `None` unless the bytes lex back to these tokens, which is when
    /// every text is its kind's and every count is the number of items
    /// before its end.
    pub fn print(&self, tokens: &[Lexed<u8>]) -> Option<Vec<u8>> {
        let out: Vec<u8> = tokens.iter().flat_map(|(_, text)| text.iter().copied()).collect();
        let back = self.lex_within(&out, usize::MAX).ok()?;
        let same = back.len() == tokens.len()
            && back.iter().zip(tokens).all(|(span, (kind, text))| {
                span.kind == *kind && out[span.start..span.start + span.len] == text[..]
            });
        same.then_some(out)
    }
}
