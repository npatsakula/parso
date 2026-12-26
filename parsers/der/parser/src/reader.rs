//! [`Reader`]: the cursor a [`Read<'_, Der>`](crate::Read) reads from.
//!
//! Inside it is the reader `parser!` makes of the grammar, a token
//! lexed ahead and the grammar's choice of what it begins. What is
//! here is DER's words over it: a primitive value under a tag, a
//! constructed one and its end, and a tag that stands in place of the
//! next value's own.

use crate::grammar::der::grammar::Prod;
use crate::grammar::der::token::K_End;
use crate::grammar::{tag, Tag};
use crate::Error;
use std::fmt::Display;

/// A cursor over one DER input.
///
/// A read by hand: [`Reader::value`] for a type that reads itself, or
/// [`Reader::primitive`] for a value's bytes under its tag, or
/// [`Reader::begin`], the values in it one after another, optional ones
/// by [`Reader::at`], and [`Reader::end`].
pub struct Reader<'i> {
    cur: crate::grammar::der::Reader<'i>,
    /// The tag the next value stands under in place of its own.
    implicit: Option<Tag>,
}

impl<'i> Reader<'i> {
    pub fn new(input: &'i [u8]) -> Self {
        Reader { cur: crate::grammar::der::Reader::new(input), implicit: None }
    }

    /// The same cursor under `limits`: values nest as deep as
    /// `limits.depth`. Asked before the first read.
    pub fn with_limits(mut self, limits: parso_format::Limits) -> Self {
        self.cur.lexer_mut().set_max_depth(limits.depth);
        self
    }

    /// Reads one value of `T`.
    #[inline]
    pub fn value<T: crate::Read<'i, crate::Der>>(&mut self) -> Result<T, Error> {
        T::read(self)
    }

    /// The whole input, for the bytes of a value read between two of
    /// [`Reader::pos`]: a `SET OF`'s values, held to their order.
    #[inline]
    pub fn input(&self) -> &'i [u8] {
        self.cur.lexer().input()
    }

    /// Where the value ahead starts.
    #[inline]
    pub fn pos(&self) -> usize {
        self.cur.pos()
    }

    /// The input's bytes from `at` to the cursor: what a value read
    /// since `at` stood on, as a text's place is taken.
    #[doc(hidden)]
    #[inline]
    pub fn raw_since(&self, at: usize) -> &'i [u8] {
        &self.cur.lexer().input()[at..self.pos()]
    }

    #[inline]
    pub(crate) fn lexer_mut(&mut self) -> &mut parso_core::counted::Ahead<'i, crate::grammar::der::token::Scanner> {
        self.cur.lexer_mut()
    }

    /// Whether a value was asked for where the input had run out: see
    /// [`parso_core::read::Reader::ran_out`].
    pub fn ran_out(&self) -> bool {
        self.cur.ran_out()
    }

    /// An error at the value ahead: `expected` where `found` stands.
    pub fn error_here(&self, expected: impl Into<crate::Expected>, found: impl Into<crate::Found>) -> Error {
        self.cur.error_here(expected, found)
    }

    /// Whether the input is read to its end.
    pub fn is_done(&self) -> Result<bool, Error> {
        self.cur.is_done()
    }

    /// The tag of the value ahead and whether it is constructed;
    /// `None` where no value is, at a container's end or the input's.
    #[inline]
    pub fn peek_tag(&self) -> Option<(Tag, bool)> {
        let prod = self.cur.peek_value()?;
        let token = self.cur.peek()?;
        Some((tag(self.cur.lexer().bytes(token)), prod == Prod::constructed))
    }

    /// Whether the value ahead is under `tag`, or under the tag that
    /// stands in place of it, [`Reader::implicit`].
    #[inline]
    pub fn at(&self, tag: Tag) -> bool {
        let want = self.implicit.unwrap_or(tag);
        self.peek_tag().is_some_and(|(found, _)| found == want)
    }

    /// The tag the next value stands under in place of its own, if one.
    #[inline]
    pub(crate) fn implicit_tag(&self) -> Option<Tag> {
        self.implicit
    }

    /// The next value read is under `tag` in place of its own: an
    /// `IMPLICIT` one. The outermost such tag is the one in the input.
    #[inline]
    pub fn implicit(&mut self, tag: Tag) {
        self.implicit.get_or_insert(tag);
    }

    /// Takes a primitive value under `tag` and gives its bytes.
    #[inline]
    pub fn primitive(&mut self, tag: Tag) -> Result<&'i [u8], Error> {
        let want = self.implicit.take().unwrap_or(tag);
        if self.cur.peek_value() == Some(Prod::primitive)
            && let Some(token) = self.cur.peek()
            && crate::grammar::tag(self.cur.lexer().bytes(token)) == want
        {
            let token = self.cur.next("a value")?;
            return Ok(self.cur.lexer().body(token));
        }
        Err(self.mismatch(want, false))
    }

    /// Takes the opening of a constructed value under `tag`; the
    /// values in it are the caller's to read, and then [`Reader::end`].
    #[inline]
    pub fn begin(&mut self, tag: Tag) -> Result<(), Error> {
        let want = self.implicit.take().unwrap_or(tag);
        if self.cur.peek_value() == Some(Prod::constructed)
            && let Some(token) = self.cur.peek()
            && crate::grammar::tag(self.cur.lexer().bytes(token)) == want
        {
            return self.cur.next("a value").map(|_| ());
        }
        Err(self.mismatch(want, true))
    }

    /// Whether the constructed value being read has one more in it.
    #[inline]
    pub fn more(&self) -> bool {
        self.cur.peek_value().is_some()
    }

    /// Takes the end of a constructed value, everything in it read.
    #[inline]
    pub fn end(&mut self) -> Result<(), Error> {
        if self.more() {
            return Err(self.error_here("the end of a value's bytes", "more in it"));
        }
        self.cur.expect(K_End, "the end of a value's bytes").map(|_| ())
    }

    /// Passes over one value, whatever it is.
    pub fn skip_value(&mut self) -> Result<(), Error> {
        self.implicit = None;
        self.cur.skip_value()
    }

    /// Passes over one value and gives all its bytes, identifier and
    /// length included.
    pub fn raw(&mut self) -> Result<&'i [u8], Error> {
        if self.implicit.is_some() {
            return Err(Error::custom("a value of any kind has no tag of its own for another to stand in place of").with_span(self.cur.pos()..self.cur.pos()));
        }
        let Some(token) = self.cur.peek().filter(|_| self.more()) else {
            return Err(self.cur.refused("a value"));
        };
        let (start, len) = (token.start(), token.header() + token.count());
        self.cur.skip_value()?;
        Ok(&self.cur.lexer().input()[start..start + len])
    }

    /// The refusal of the value ahead, which is not `want`.
    pub fn refuse(&self, want: impl Display) -> Error {
        match self.peek_tag() {
            Some((found, _)) => Error::mismatch(self.cur.pos(), want.to_string(), found.to_string()),
            None => self.cur.refused(&want.to_string()),
        }
    }

    #[cold]
    fn mismatch(&self, want: Tag, constructed: bool) -> Error {
        let form = |constructed| if constructed { "constructed" } else { "primitive" };
        match self.peek_tag() {
            Some((found, is)) if found == want => {
                Error::mismatch(self.cur.pos(), format!("{want} {}", form(constructed)), format!("it {}", form(is)))
            }
            _ => self.refuse(want),
        }
    }
}
