//! [`Reader`]: the cursor a [`Read<'_, Msgpack>`](crate::Read) reads from.
//!
//! The cursor is the one `parser!` makes of the grammar: a token lexed
//! ahead, `next_value` and `peek_value` by the grammar's choice of
//! production, `skip_value` by its recognizer. What is here is
//! MessagePack's words over it, an array, a map, a key, a struct's
//! fields, an enum's variant, none of which knows a tag.

use crate::grammar::msgpack::grammar::Prod;
use crate::Error;
use parso_format::{kind, Key, Record};

pub use parso_core::counted::Token;

/// A cursor over one MessagePack input.
///
/// A read by hand goes value by value: [`Reader::value`] for a type
/// that reads itself, or [`Reader::begin_array`] and
/// [`Reader::begin_map`], which give a count, and then that many
/// values or pairs. Nothing closes a container: its count does.
pub type Reader<'i> = crate::grammar::msgpack::Reader<'i>;


impl<'i> Reader<'i> {
    /// The same cursor under `limits`: containers nest as deep as
    /// `limits.depth`. Asked before the first read.
    pub fn with_limits(mut self, limits: parso_format::Limits) -> Self {
        self.lexer_mut().set_max_depth(limits.depth);
        self
    }

    /// Remaining nesting depth before the token currently ahead.
    #[doc(hidden)]
    #[inline]
    pub fn remaining_depth(&self) -> usize {
        self.lexer().max_depth().saturating_sub(self.lexer().depth_before())
    }

    /// Lightweight base snapshot holding the whole input with empty stacks.
    #[doc(hidden)]
    #[inline]
    pub fn base_snapshot(&self) -> Self {
        Reader::from_ahead(self.lexer().base_snapshot())
    }

    /// Lightweight zero-frame reader over `input[start..end]` with `max_depth`.
    #[doc(hidden)]
    #[inline]
    pub fn slice_value(&self, start: usize, end: usize, max_depth: usize) -> Self {
        Reader::from_ahead(self.lexer().slice_at(start, end, max_depth))
    }

    /// Marks the pending value ahead for replay.
    #[doc(hidden)]
    #[inline]
    pub fn save_pending(&self) -> usize {
        self.pos()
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
    pub fn value<T: crate::Read<'i, crate::Msgpack>>(&mut self) -> Result<T, Error> {
        T::read(self)
    }

    /// Takes an array's opening and gives the number of its values,
    /// which the caller then reads, every one.
    #[inline]
    pub fn begin_array(&mut self) -> Result<usize, Error> {
        match self.peek_value() {
            Some(Prod::array) => Ok(self.lexer_mut().open()),
            _ => Err(self.mistyped("an array")),
        }
    }

    /// Takes the opening of an array of exactly `len` values, a tuple.
    pub fn begin_array_of(&mut self, len: usize) -> Result<(), Error> {
        let at = self.pos();
        match self.begin_array()? {
            found if found == len => Ok(()),
            found => Err(Error::mismatch(at, format!("an array of {len}"), format!("one of {found}"))),
        }
    }

    /// Takes a map's opening and gives the number of its pairs, which
    /// the caller then reads, a key and a value each.
    #[inline]
    pub fn begin_map(&mut self) -> Result<usize, Error> {
        match self.peek_value() {
            Some(Prod::map) => Ok(self.lexer_mut().open() / 2),
            _ => Err(self.mistyped("a map")),
        }
    }

    /// Takes the place of one of the `left` items a container was
    /// opened with, and says whether there was one: what a derived read
    /// goes through a container by.
    #[inline(always)]
    pub fn more(&mut self, left: &mut usize) -> Result<bool, Error> {
        let more = *left > 0;
        *left -= usize::from(more);
        Ok(more)
    }

    /// Where the key read at `at` is drawn in an error about it: the
    /// key's own bytes start there, and a point is enough.
    #[cold]
    pub fn key_span(&self, at: usize, _key: &Key<'_>) -> std::ops::Range<usize> {
        at..at
    }

    /// Takes a map's key, to be matched against names: a string as its
    /// bytes, not held to UTF-8, an integer as [`Key::Int`], and a key
    /// of any other kind taken whole, [`Key::Other`].
    #[inline]
    pub fn key(&mut self) -> Result<Key<'i>, Error> {
        if self.peek_value() == Some(Prod::str) {
            let (_, token) = self.next_value("a string")?;
            return Ok(Key::Text(self.lexer().body(token)));
        }
        self.other_key()
    }

    #[cold]
    fn other_key(&mut self) -> Result<Key<'i>, Error> {
        match self.peek_value() {
            Some(
                Prod::pos_fix | Prod::neg_fix | Prod::u8 | Prod::u16 | Prod::u32 | Prod::u64 | Prod::i8 | Prod::i16 | Prod::i32 | Prod::i64,
            ) => {
                let (prod, token) = self.next_value("a key")?;
                Ok(match crate::read::integer(self, &prod, token) {
                    Some(crate::read::Int::Negative(n)) => Key::Int(n),
                    Some(crate::read::Int::Unsigned(n)) => i64::try_from(n).map_or(Key::Other, Key::Int),
                    None => Key::Other,
                })
            }
            Some(_) => self.skip_value().map(|()| Key::Other),
            None => Err(self.mistyped("a key")),
        }
    }

    /// Takes the opening of a struct's fields, a map of them by name or
    /// an array of them in order, and says which and how many: pairs
    /// or values, for the caller to read.
    #[inline]
    pub fn begin_record(&mut self) -> Result<(Record, usize), Error> {
        match self.peek_value() {
            Some(Prod::map) => Ok((Record::Map, self.lexer_mut().open() / 2)),
            Some(Prod::array) => Ok((Record::Array, self.lexer_mut().open())),
            _ => Err(self.mistyped("a map or an array")),
        }
    }

    /// Takes the name of an enum's variant and says whether a value
    /// follows it, for the caller to read: a string alone is a variant
    /// that holds nothing, and a map of one pair is a name and what
    /// the variant holds.
    pub fn begin_variant(&mut self) -> Result<(Key<'i>, bool), Error> {
        let at = self.pos();
        match self.peek_value() {
            Some(Prod::map) => match self.begin_map()? {
                1 => Ok((self.key()?, true)),
                pairs => Err(Error::mismatch(at, format!("a map of one pair, a variant"), format!("one of {pairs}"))),
            },
            _ => Ok((self.key()?, false)),
        }
    }

    /// The kind of the value ahead, [`kind`]'s bits: what an untagged
    /// enum tries its variants by. Any where none is ahead. A number is
    /// the integer kind or the float kind, what writes it says.
    pub fn value_kind(&self) -> u16 {
        match self.peek_value() {
            Some(Prod::nil) => kind::NULL,
            Some(Prod::r#true | Prod::r#false) => kind::BOOL,
            Some(Prod::str) => kind::TEXT,
            Some(Prod::bin) => kind::BYTES,
            Some(Prod::array) => kind::ARRAY,
            Some(Prod::map) => kind::MAP,
            Some(Prod::fix_ext | Prod::ext) => kind::OTHER,
            Some(Prod::f32 | Prod::f64) => kind::FLOAT,
            Some(_) => kind::INT,
            None => kind::ANY,
        }
    }

    /// Consumes a `nil` value if one stands next.
    #[doc(hidden)]
    pub fn take_null(&mut self) -> Result<bool, Error> {
        if self.peek_value() == Some(Prod::nil) {
            self.next("nil")?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// After the values of [`Reader::begin_array_of`]: nothing, the
    /// array having said its count.
    #[inline(always)]
    pub fn end_array_of(&mut self, _len: usize) -> Result<(), Error> {
        Ok(())
    }

    /// After what a variant holds: nothing, its map having said its count.
    #[inline(always)]
    pub fn end_variant(&mut self, _held: bool) -> Result<(), Error> {
        Ok(())
    }
}

/// The reader's words for `parso_format::find_tag`, which a tagged
/// enum's read finds its tag by: each the inherent one above.
impl<'i> parso_format::RecordReader<'i> for Reader<'i> {
    type Items = usize;
    #[inline]
    fn pos(&self) -> usize {
        // Through the `Deref`: `self.pos()` would be this one, again.
        (**self).pos()
    }
    #[inline]
    fn begin_record(&mut self) -> Result<(Record, usize), Error> {
        self.begin_record()
    }
    #[inline]
    fn more(&mut self, items: &mut usize) -> Result<bool, Error> {
        self.more(items)
    }
    #[inline]
    fn key(&mut self) -> Result<Key<'i>, Error> {
        self.key()
    }
    #[inline]
    fn skip_value(&mut self) -> Result<(), Error> {
        self.skip_value()
    }
}
