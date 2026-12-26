//! [`Reader`]: the cursor a [`Read<'_, Bson>`](crate::Read) reads from.
//!
//! The cursor is the one `parser!` makes of the grammar: a token lexed
//! ahead, `next_element` and `peek_element` by the grammar's choice of
//! production, `skip_element` by its recognizer. What is here is BSON's
//! words over it, a document, an array, an element's name, a struct's
//! fields, an enum's variant, none of which knows a byte of the format.
//!
//! An element is its name and its value in one token, so a name is
//! read off the token ahead and the value's read takes the token.

use crate::grammar::bson::grammar::Prod;
use crate::grammar::bson::token::{K_Doc, K_End, K_Stop};
use crate::grammar::name;
use crate::Error;
use parso_core::format::Key;

pub use parso_core::counted::Token;

/// A cursor over one BSON input.
///
/// A read by hand goes value by value: [`Reader::value`] for a type
/// that reads itself, or [`Reader::begin_document`] and
/// [`Reader::begin_array`], and then for as long as [`Reader::more`]
/// says so an element, its name by [`Reader::key`] before its value.
pub type Reader<'i> = crate::grammar::bson::Reader<'i, Error>;

/// How a struct's fields stand in the input: by name in a document, or
/// by place in an array.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Record {
    Map,
    Array,
}

/// A document or an array being read: whether its end has been taken.
/// Read through by [`Reader::more`]; neither says how many elements it
/// has.
#[derive(Debug)]
pub struct Items(bool);

impl<'i> Reader<'i> {
    /// The same cursor under `limits`: containers nest as deep as
    /// `limits.depth`. Asked before the first read.
    pub fn with_limits(mut self, limits: parso_core::format::Limits) -> Self {
        self.lexer_mut().set_max_depth(limits.depth);
        self
    }

    /// The input's bytes from `at` to the next token: what a value read
    /// since `at` stood on, as a kept field's raw bytes are taken.
    #[doc(hidden)]
    #[inline]
    pub fn raw_since(&self, at: usize) -> &'i [u8] {
        &self.lexer().input()[at..self.pos()]
    }

    /// Reads one value of `T`.
    #[inline]
    pub fn value<T: crate::Read<'i, crate::Bson>>(&mut self) -> Result<T, Error> {
        T::read(self)
    }

    /// Whether a document stands here: the outermost one, or an
    /// element that is one.
    #[inline]
    pub fn at_document(&self) -> bool {
        self.peek_element() == Some(Prod::sub) || self.peek().is_some_and(|token| token.kind == K_Doc)
    }

    /// Passes over one value, the outermost document or an element.
    pub fn skip_value(&mut self) -> Result<(), Error> {
        if self.peek_element().is_some() {
            return self.skip_element();
        }
        let mut items = self.begin_document()?;
        while self.more(&mut items)? {
            self.skip_element()?;
        }
        Ok(())
    }

    /// Takes a document's opening; its elements are the caller's to
    /// read, for as long as [`Reader::more`] says there is one.
    #[inline]
    pub fn begin_document(&mut self) -> Result<Items, Error> {
        if !self.at_document() {
            return Err(self.mistyped("a document"));
        }
        self.next("a document")?;
        Ok(Items(false))
    }

    /// Takes an array's opening; its values are the caller's to read,
    /// for as long as [`Reader::more`] says there is one.
    #[inline]
    pub fn begin_array(&mut self) -> Result<Items, Error> {
        if self.peek_element() != Some(Prod::array) {
            return Err(self.mistyped("an array"));
        }
        self.next("an array")?;
        Ok(Items(false))
    }

    /// Whether the container `items` are of has one more element,
    /// which the caller then reads. `false` at the container's end,
    /// which is taken, and `false` from then on.
    #[inline]
    pub fn more(&mut self, items: &mut Items) -> Result<bool, Error> {
        if items.0 {
            return Ok(false);
        }
        if self.peek_element().is_some() {
            return Ok(true);
        }
        self.close()?;
        items.0 = true;
        Ok(false)
    }

    /// Takes a container's end: the zero byte after its last element,
    /// and the end of the bytes its length counted.
    fn close(&mut self) -> Result<(), Error> {
        self.expect(K_Stop, "an element")?;
        self.expect(K_End, "the end of a document's bytes")?;
        Ok(())
    }

    /// Where the key read at `at` is drawn in an error about it: the
    /// key's own bytes start there, and a point is enough.
    #[cold]
    pub fn key_span(&self, at: usize, _key: &Key<'_>) -> std::ops::Range<usize> {
        at..at
    }

    /// The name of the element that stands here, its bytes as they
    /// are, not held to UTF-8: to be matched against names that are.
    /// The element is not taken: its value's read takes it.
    #[inline]
    pub fn key(&mut self) -> Result<Key<'i>, Error> {
        self.name().map(Key::Text)
    }

    /// The element's name, as [`Reader::key`] gives it.
    #[inline]
    fn name(&mut self) -> Result<&'i [u8], Error> {
        match self.peek() {
            Some(token) if self.peek_element().is_some() => Ok(name(self.lexer().bytes(token))),
            _ => Err(self.mistyped("an element")),
        }
    }

    /// [`Reader::key`] as text, an error where it is not UTF-8.
    pub fn key_str(&mut self) -> Result<&'i str, Error> {
        let at = self.pos() + 1;
        let name = self.name()?;
        std::str::from_utf8(name).map_err(|e| Error::syntax(at + e.valid_up_to(), "UTF-8 text", "bytes that are not UTF-8"))
    }

    /// Takes the opening of a struct's fields, a document of them by
    /// name or an array of them in order, and says which.
    #[inline]
    pub fn begin_record(&mut self) -> Result<(Record, Items), Error> {
        match self.peek_element() {
            Some(Prod::array) => Ok((Record::Array, self.begin_array()?)),
            _ if self.at_document() => Ok((Record::Map, self.begin_document()?)),
            _ => Err(self.mistyped("a document or an array")),
        }
    }

    /// Takes the opening of an array that is to have exactly `len`
    /// values, a tuple; [`Reader::end_array_of`] after them.
    pub fn begin_array_of(&mut self, _len: usize) -> Result<(), Error> {
        self.begin_array().map(|_| ())
    }

    /// Takes the end of an array of `len` values, all read.
    pub fn end_array_of(&mut self, len: usize) -> Result<(), Error> {
        if self.peek_element().is_some() {
            return Err(Error::mismatch(self.pos(), format!("an array of {len}"), "a longer one"));
        }
        self.close()
    }

    /// Takes the name of an enum's variant and says whether a value
    /// follows it, for the caller to read: a string alone is a variant
    /// that holds nothing, and a document of one element is a name and
    /// what the variant holds. [`Reader::end_variant`] after it.
    pub fn begin_variant(&mut self) -> Result<(Key<'i>, bool), Error> {
        if !self.at_document() {
            return Ok((Key::Text(self.value::<&'i str>()?.as_bytes()), false));
        }
        let at = self.pos();
        let mut items = self.begin_document()?;
        if !self.more(&mut items)? {
            return Err(Error::mismatch(at, "a document of one element, a variant", "one of none"));
        }
        Ok((Key::Text(self.key_str()?.as_bytes()), true))
    }

    /// Takes the end of a variant's document, what it holds read.
    pub fn end_variant(&mut self, held: bool) -> Result<(), Error> {
        if !held {
            return Ok(());
        }
        if self.peek_element().is_some() {
            return Err(Error::mismatch(self.pos(), "a document of one element, a variant", "one of more"));
        }
        self.close()
    }
}
