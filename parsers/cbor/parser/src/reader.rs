//! [`Reader`]: the cursor a [`Read<'_, Cbor>`](crate::Read) reads from.
//!
//! The cursor is the one `parser!` makes of the grammar: a token lexed
//! ahead, `next_value` and `peek_value` by the grammar's choice of
//! production, `skip_value` by its recognizer. What is here is CBOR's
//! words over it, an array, a map, a key, a string whole or in chunks,
//! a tag, a struct's fields, an enum's variant, none of which knows a
//! byte of the format.

use crate::grammar::argument;
use crate::grammar::cbor::grammar::Prod;
use crate::Error;
use parso_format::{kind, Key, Record};
use std::borrow::Cow;

pub use parso_core::counted::Token;

/// A cursor over one CBOR input.
///
/// A read by hand goes value by value: [`Reader::value`] for a type
/// that reads itself, or [`Reader::begin_array`] and
/// [`Reader::begin_map`], which give the container's [`Items`], and
/// then a value or a pair for as long as [`Reader::more`] says so.
///
/// A tag before a value is passed over by every read here but
/// [`Reader::tag`], which gives its number.
pub type Reader<'i> = crate::grammar::cbor::Reader<'i>;


/// What is left of a container being read: a count, or for one that
/// says none, that it runs to its break. Read through by
/// [`Reader::more`].
#[derive(Debug)]
pub struct Items(usize);

/// In [`Items`]: no count. No container that says one has as many, an
/// item being a byte at least.
const UNCOUNTED: usize = usize::MAX;

impl Items {
    /// How many there are still, where the container said: what to
    /// make room for. Nothing for a container that runs to its break.
    #[inline]
    pub fn count(&self) -> Option<usize> {
        (self.0 != UNCOUNTED).then_some(self.0)
    }
}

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

    /// Reconstructs a zero-frame reader over `input[start..end]` with `max_depth`.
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

    /// Whether a null or an undefined stands next.
    #[doc(hidden)]
    pub fn null_next(&mut self) -> bool {
        self.untag();
        matches!(self.peek_value(), Some(Prod::null | Prod::undefined))
    }

    /// Consumes a `null` or `undefined` (untagging first) if one stands next.
    #[doc(hidden)]
    pub fn take_null(&mut self) -> Result<bool, Error> {
        if self.null_next() {
            self.next("null")?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Reads one value of `T`.
    #[inline]
    pub fn value<T: crate::Read<'i, crate::Cbor>>(&mut self) -> Result<T, Error> {
        T::read(self)
    }

    /// Takes a tag, if one stands here, and gives its number; the
    /// value it is of is the next read.
    #[inline]
    pub fn tag(&mut self) -> Option<u64> {
        if self.peek_value() != Some(Prod::tag) {
            return None;
        }
        let token = self.peek()?;
        let number = argument(self.lexer().bytes(token));
        self.lexer_mut().open();
        Some(number)
    }

    /// Takes the token of a value that is one token, any tags before it
    /// passed over, and says which production it is.
    #[inline]
    pub fn item(&mut self, what: &'static str) -> Result<(Prod, Token), Error> {
        self.untag();
        self.next_value(what)
    }

    /// Passes over the tags that stand here.
    #[inline]
    pub fn untag(&mut self) {
        if self.peek_value() == Some(Prod::tag) {
            self.untag_all();
        }
    }

    #[cold]
    fn untag_all(&mut self) {
        while self.tag().is_some() {}
    }

    /// Whether the container `items` are of has one more, whose place
    /// is then taken: the caller reads it. `false` at the container's
    /// end, which for one that says no count takes its break, and
    /// `false` from then on.
    #[inline]
    pub fn more(&mut self, items: &mut Items) -> Result<bool, Error> {
        match items.0 {
            0 => Ok(false),
            UNCOUNTED => self.more_before_break(items),
            _ => {
                items.0 -= 1;
                Ok(true)
            }
        }
    }

    fn more_before_break(&mut self, items: &mut Items) -> Result<bool, Error> {
        if self.peek_value().is_some() {
            return Ok(true);
        }
        // What begins no value is the end token, or the input's own end.
        self.next("a value")?;
        items.0 = 0;
        Ok(false)
    }

    /// Takes an array's opening and gives its items, which the caller
    /// then reads, every one.
    #[inline]
    pub fn begin_array(&mut self) -> Result<Items, Error> {
        self.untag();
        match self.peek_value() {
            Some(Prod::array) => Ok(Items(self.lexer_mut().open())),
            Some(Prod::array_open) => self.next("an array").map(|_| Items(UNCOUNTED)),
            _ => Err(self.mistyped("an array")),
        }
    }

    /// Takes the opening of an array of exactly `len` values, a tuple,
    /// which says its count.
    pub fn begin_array_of(&mut self, len: usize) -> Result<(), Error> {
        let at = self.pos();
        match self.begin_array()?.count() {
            Some(found) if found == len => Ok(()),
            Some(found) => Err(Error::mismatch(at, format!("an array of {len}"), format!("one of {found}"))),
            None => Err(Error::mismatch(at, format!("an array of {len} that says its count"), "one that does not")),
        }
    }

    /// Takes a map's opening and gives its pairs, which the caller then
    /// reads, a key and a value each.
    #[inline]
    pub fn begin_map(&mut self) -> Result<Items, Error> {
        self.untag();
        match self.peek_value() {
            Some(Prod::map) => Ok(Items(self.lexer_mut().open() / 2)),
            Some(Prod::map_open) => self.next("a map").map(|_| Items(UNCOUNTED)),
            _ => Err(self.mistyped("a map")),
        }
    }

    /// Where the key read at `at` is drawn in an error about it: the
    /// key's own bytes start there, and a point is enough.
    #[cold]
    pub fn key_span(&self, at: usize, _key: &Key<'_>) -> std::ops::Range<usize> {
        at..at
    }

    /// Takes a map's key, to be matched against names: any enclosing
    /// tag is unwrapped, a text string is validated as UTF-8, and a key
    /// of any other kind is taken whole as [`Key::Other`]. A string in
    /// chunks is refused.
    #[inline]
    pub fn key(&mut self) -> Result<Key<'i>, Error> {
        self.untag();
        if self.peek_value() == Some(Prod::text) {
            let (_, token) = self.next_value("a string")?;
            let text = utf8(self.lexer().body(token), token)?;
            return Ok(Key::Text(text.as_bytes()));
        }
        self.other_key()
    }

    #[cold]
    fn other_key(&mut self) -> Result<Key<'i>, Error> {
        match self.peek_value() {
            Some(Prod::text_chunks) => Err(self.mistyped("a key that says its length")),
            Some(Prod::uint | Prod::nint) => {
                let (prod, token) = self.next_value("a key")?;
                Ok(crate::read::integer(self, &prod, token).and_then(|n| i64::try_from(n).ok()).map_or(Key::Other, Key::Int))
            }
            Some(_) => self.skip_value().map(|()| Key::Other),
            None => Err(self.mistyped("a key")),
        }
    }

    /// Takes a text string, borrowed where it is whole and joined where
    /// it is in chunks. A Rust `str` is UTF-8, so one that is not is
    /// refused here, as the format says of it too.
    #[inline]
    pub fn text(&mut self) -> Result<Cow<'i, str>, Error> {
        match self.item("a string")? {
            (Prod::text, token) => utf8(self.lexer().body(token), token).map(Cow::Borrowed),
            (Prod::text_chunks, _) => {
                let joined = self.chunks(Prod::text, "a string's chunk")?;
                Ok(Cow::Owned(String::from_utf8(joined).expect("each chunk was UTF-8")))
            }
            (_, token) => Err(self.mismatch(token, "a string")),
        }
    }

    /// Takes a byte string, borrowed where it is whole and joined where
    /// it is in chunks.
    #[inline]
    pub fn bytes(&mut self) -> Result<Cow<'i, [u8]>, Error> {
        match self.item("bytes")? {
            (Prod::bytes, token) => Ok(Cow::Borrowed(self.lexer().body(token))),
            (Prod::bytes_chunks, _) => self.chunks(Prod::bytes, "a chunk of bytes").map(Cow::Owned),
            (_, token) => Err(self.mismatch(token, "bytes")),
        }
    }

    /// [`Reader::bytes`] as a function, what a `Vec<u8>` reads by its
    /// type through its `OF_BYTES` hook: the input's lifetime is what
    /// the bytes hold, which a closure cannot say of what it returns.
    #[inline]
    pub fn bytes_next<'a>(cur: &mut Reader<'a>) -> Result<Cow<'a, [u8]>, Error> {
        cur.bytes()
    }

    /// The chunks of a string whose opening is taken, up to its break:
    /// strings of the production `whole`, and nothing else.
    #[cold]
    fn chunks(&mut self, whole: Prod, what: &'static str) -> Result<Vec<u8>, Error> {
        let mut joined = Vec::new();
        while let Some(found) = self.peek_value() {
            let (_, token) = self.next_value(what)?;
            if found != whole {
                return Err(self.mismatch(token, what));
            }
            let chunk = self.lexer().body(token);
            if whole == Prod::text {
                utf8(chunk, token)?;
            }
            joined.extend_from_slice(chunk);
        }
        self.next(what)?;
        Ok(joined)
    }

    /// Takes the opening of a struct's fields, a map of them by name or
    /// an array of them in order, and says which and gives its items:
    /// pairs or values, for the caller to read.
    #[inline]
    pub fn begin_record(&mut self) -> Result<(Record, Items), Error> {
        self.untag();
        match self.peek_value() {
            Some(Prod::map | Prod::map_open) => Ok((Record::Map, self.begin_map()?)),
            Some(Prod::array | Prod::array_open) => Ok((Record::Array, self.begin_array()?)),
            _ => Err(self.mistyped("a map or an array")),
        }
    }

    /// Takes the name of an enum's variant and says whether a value
    /// follows it, for the caller to read: a string alone is a variant
    /// that holds nothing, and a map of one pair, which says its count,
    /// is a name and what the variant holds.
    pub fn begin_variant(&mut self) -> Result<(Key<'i>, bool), Error> {
        self.untag();
        let at = self.pos();
        match self.peek_value() {
            Some(Prod::map | Prod::map_open) => match self.begin_map()?.count() {
                Some(1) => Ok((self.key()?, true)),
                Some(pairs) => {
                    Err(Error::mismatch(at, format!("a map of one pair, a variant"), format!("one of {pairs}")))
                }
                None => Err(Error::mismatch(at, "a map of one pair, a variant, that says its count", "one that does not")),
            },
            _ => Ok((self.key()?, false)),
        }
    }

    /// After the values of [`Reader::begin_array_of`]: nothing, the
    /// array having said its count.
    #[inline(always)]
    pub fn end_array_of(&mut self, _len: usize) -> Result<(), Error> {
        Ok(())
    }

    /// The kind of the value ahead, [`kind`]'s bits: what an untagged
    /// enum tries its variants by. Any where a tag or nothing is ahead.
    /// A number is the integer kind or the float kind, what writes it
    /// says.
    pub fn value_kind(&self) -> u16 {
        match self.peek_value() {
            Some(Prod::null | Prod::undefined) => kind::NULL,
            Some(Prod::r#true | Prod::r#false) => kind::BOOL,
            Some(Prod::uint | Prod::nint) => kind::INT,
            Some(Prod::f16 | Prod::f32 | Prod::f64) => kind::FLOAT,
            Some(Prod::text | Prod::text_chunks) => kind::TEXT,
            Some(Prod::bytes | Prod::bytes_chunks) => kind::BYTES,
            Some(Prod::array | Prod::array_open) => kind::ARRAY,
            Some(Prod::map | Prod::map_open) => kind::MAP,
            Some(Prod::simple) => kind::OTHER,
            _ => kind::ANY,
        }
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
    type Items = Items;
    #[inline]
    fn pos(&self) -> usize {
        // Through the `Deref`: `self.pos()` would be this one, again.
        (**self).pos()
    }
    #[inline]
    fn begin_record(&mut self) -> Result<(Record, Items), Error> {
        self.begin_record()
    }
    #[inline]
    fn more(&mut self, items: &mut Items) -> Result<bool, Error> {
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

/// A string token's body as text, an error at the byte that is not.
#[inline]
pub(crate) fn utf8(body: &[u8], token: Token) -> Result<&str, Error> {
    std::str::from_utf8(body)
        .map_err(|e| Error::syntax(token.start() + token.header() + e.valid_up_to(), "UTF-8 text", "bytes that are not UTF-8"))
}
