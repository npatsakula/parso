//! [`Value`]: a document of no particular type, and [`Tagged`].

use crate::grammar::cbor::grammar::Prod;
use crate::grammar::{argument, put};
use crate::{Cbor, Error, Format, Read, Reader, Write};
use parso_format::nest;
#[cfg(feature = "serde")]
use parso_format::serde::{Content, Dynamic};
use std::borrow::Cow;

/// Any CBOR value. Strings and bytes borrow from the input where they
/// are whole there, and are owned where they were in chunks.
#[derive(Clone, Debug, PartialEq)]
#[repr(u64)]
pub enum Value<'i> {
    Null,
    Undefined,
    Bool(bool),
    /// An integer, whichever of the two ranges it was written in:
    /// `-2^64` to `2^64 - 1`.
    Int(i128),
    /// A float, whatever width it was written in.
    Float(f64),
    Text(Cow<'i, str>),
    Bytes(Cow<'i, [u8]>),
    Array(Vec<Value<'i>>),
    /// The pairs in the order written, a repeated key kept.
    Map(Vec<(Value<'i>, Value<'i>)>),
    /// A tag's number and the value it is of.
    Tag(u64, Box<Value<'i>>),
    /// A simple value other than the four that have names.
    Simple(u8),
}

impl Drop for Value<'_> {
    fn drop(&mut self) {
        fn take<'i>(v: &mut Value<'i>, stack: &mut Vec<Value<'i>>) {
            match v {
                Value::Array(items) => stack.extend(std::mem::take(items)),
                Value::Map(entries) => {
                    for (k, val) in std::mem::take(entries) {
                        stack.push(k);
                        stack.push(val);
                    }
                }
                Value::Tag(_, inner) => {
                    let moved = std::mem::replace(inner.as_mut(), Value::Null);
                    stack.push(moved);
                }
                _ => {}
            }
        }
        let mut stack = Vec::new();
        take(self, &mut stack);
        while let Some(mut v) = stack.pop() {
            take(&mut v, &mut stack);
        }
    }
}

/// Reads as deep as the lexer lets a document nest, which is 512. A
/// container that said no count is one that says it when written back.
impl<'i> Read<'i, Cbor> for Value<'i> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        use crate::grammar::cbor::semantics;
        use parso_core::read::Lookahead as _;
        let mut builder = ValueBuilder::default();
        match semantics::parse_one(cur.lexer_mut(), &mut builder) {
            Ok(v) => Ok(v),
            Err(semantics::Error::Semantic(e)) => Err(e),
            Err(semantics::Error::Syntax(e)) => {
                if cur.lexer().kind() == parso_core::source::TK_END && cur.lexer().starved() {
                    return Err(cur.refused("a value"));
                }
                if cur.lexer().failure().is_none()
                    && let Some(token) = cur.peek()
                {
                    if let Some(what) = builder.chunk_expected() {
                        return Err(cur.mismatch(token, what));
                    }
                }
                Err(e)
            }
        }
    }
}

#[inline(always)]
fn split_body(b: &[u8]) -> (usize, &[u8]) {
    let hdr = match b[0] & 0x1F {
        0..=23 => 1,
        24 => 2,
        25 => 3,
        26 => 5,
        _ => 9,
    };
    (hdr, &b[hdr..])
}

#[cold]
#[inline(never)]
fn bad_len() -> ! {
    unreachable!("length checked by lexer")
}

#[cold]
#[inline(never)]
fn bad_utf8(at: usize) -> Error {
    Error::syntax(at, "UTF-8 text", "bytes that are not UTF-8")
}

#[derive(Default)]
struct ValueBuilder {
    chunk_err: Option<&'static str>,
}

impl ValueBuilder {
    fn chunk_expected(&self) -> Option<&'static str> {
        self.chunk_err
    }
}

impl<'i> crate::grammar::cbor::semantics::Semantics<'i> for ValueBuilder {
    type Error = Error;
    type Value = Value<'i>;
    type Pair = (Value<'i>, Value<'i>);
    type EnterBytesChunks = ();
    type EnterTextChunks = ();

    #[inline(always)]
    fn value_uint(&mut self, _: parso_core::span::Span, b: &'i [u8]) -> Result<Value<'i>, Error> {
        Ok(Value::Int(i128::from(argument(b))))
    }

    #[inline(always)]
    fn value_nint(&mut self, _: parso_core::span::Span, b: &'i [u8]) -> Result<Value<'i>, Error> {
        Ok(Value::Int(-1 - i128::from(argument(b))))
    }

    #[inline(always)]
    fn value_bytes(&mut self, _: parso_core::span::Span, b: &'i [u8]) -> Result<Value<'i>, Error> {
        Ok(Value::Bytes(Cow::Borrowed(split_body(b).1)))
    }

    #[inline(always)]
    fn value_text(&mut self, span: parso_core::span::Span, b: &'i [u8]) -> Result<Value<'i>, Error> {
        let (hdr, body) = split_body(b);
        let text = std::str::from_utf8(body).map_err(|e| bad_utf8(span.start as usize + hdr + e.valid_up_to()))?;
        Ok(Value::Text(Cow::Borrowed(text)))
    }

    #[inline(always)]
    fn value_array(&mut self, _: parso_core::span::Span, _hdr: &'i [u8], items: Vec<Value<'i>>) -> Result<Value<'i>, Error> {
        Ok(Value::Array(items))
    }

    #[inline(always)]
    fn value_map(&mut self, _: parso_core::span::Span, _hdr: &'i [u8], pairs: Vec<(Value<'i>, Value<'i>)>) -> Result<Value<'i>, Error> {
        Ok(Value::Map(pairs))
    }

    #[inline(always)]
    fn value_tag(&mut self, _: parso_core::span::Span, hdr: &'i [u8], inner: Value<'i>) -> Result<Value<'i>, Error> {
        Ok(Value::Tag(argument(hdr), Box::new(inner)))
    }

    #[inline(always)]
    fn value_simple(&mut self, _: parso_core::span::Span, b: &'i [u8]) -> Result<Value<'i>, Error> {
        Ok(Value::Simple(argument(b) as u8))
    }

    #[inline(always)]
    fn value_false(&mut self, _: parso_core::span::Span) -> Result<Value<'i>, Error> {
        Ok(Value::Bool(false))
    }

    #[inline(always)]
    fn value_true(&mut self, _: parso_core::span::Span) -> Result<Value<'i>, Error> {
        Ok(Value::Bool(true))
    }

    #[inline(always)]
    fn value_null(&mut self, _: parso_core::span::Span) -> Result<Value<'i>, Error> {
        Ok(Value::Null)
    }

    #[inline(always)]
    fn value_undefined(&mut self, _: parso_core::span::Span) -> Result<Value<'i>, Error> {
        Ok(Value::Undefined)
    }

    #[inline(always)]
    fn value_f16(&mut self, _: parso_core::span::Span, b: &'i [u8]) -> Result<Value<'i>, Error> {
        let &[_, b1, b2] = b else { bad_len() };
        Ok(Value::Float(crate::grammar::half(u16::from_be_bytes([b1, b2]))))
    }

    #[inline(always)]
    fn value_f32(&mut self, _: parso_core::span::Span, b: &'i [u8]) -> Result<Value<'i>, Error> {
        let &[_, b1, b2, b3, b4] = b else { bad_len() };
        Ok(Value::Float(f64::from(f32::from_be_bytes([b1, b2, b3, b4]))))
    }

    #[inline(always)]
    fn value_f64(&mut self, _: parso_core::span::Span, b: &'i [u8]) -> Result<Value<'i>, Error> {
        let &[_, b1, b2, b3, b4, b5, b6, b7, b8] = b else { bad_len() };
        Ok(Value::Float(f64::from_be_bytes([b1, b2, b3, b4, b5, b6, b7, b8])))
    }

    #[cold]
    fn enter_bytes_chunks(&mut self, _: parso_core::span::Span, _open: &'i [u8]) -> Result<(), Error> {
        self.chunk_err = Some("a chunk of bytes");
        Ok(())
    }

    #[cold]
    fn enter_text_chunks(&mut self, _: parso_core::span::Span, _open: &'i [u8]) -> Result<(), Error> {
        self.chunk_err = Some("a string's chunk");
        Ok(())
    }

    #[cold]
    fn value_bytes_chunks(&mut self, _: parso_core::span::Span, _open: (), chunks: Vec<&'i [u8]>) -> Result<Value<'i>, Error> {
        self.chunk_err = None;
        let total = chunks.iter().map(|c| split_body(c).1.len()).sum();
        let mut joined = Vec::with_capacity(total);
        for c in chunks {
            joined.extend_from_slice(split_body(c).1);
        }
        Ok(Value::Bytes(Cow::Owned(joined)))
    }

    #[cold]
    fn value_text_chunks(&mut self, span: parso_core::span::Span, _open: (), chunks: Vec<&'i [u8]>) -> Result<Value<'i>, Error> {
        self.chunk_err = None;
        let total = chunks.iter().map(|c| split_body(c).1.len()).sum();
        let mut joined = String::with_capacity(total);
        let mut at = span.start as usize + 1;
        for c in chunks {
            let (hdr, body) = split_body(c);
            let s = std::str::from_utf8(body).map_err(|e| bad_utf8(at + hdr + e.valid_up_to()))?;
            joined.push_str(s);
            at += c.len();
        }
        Ok(Value::Text(Cow::Owned(joined)))
    }

    #[inline(always)]
    fn value_array_open(&mut self, _: parso_core::span::Span, _open: &'i [u8], items: Vec<Value<'i>>) -> Result<Value<'i>, Error> {
        Ok(Value::Array(items))
    }

    #[inline(always)]
    fn value_map_open(&mut self, _: parso_core::span::Span, _open: &'i [u8], pairs: Vec<(Value<'i>, Value<'i>)>) -> Result<Value<'i>, Error> {
        Ok(Value::Map(pairs))
    }

    #[inline(always)]
    fn pair_pair(&mut self, _: parso_core::span::Span, k: Value<'i>, v: Value<'i>) -> Result<(Value<'i>, Value<'i>), Error> {
        Ok((k, v))
    }
}

/// Nests as deep as the reader reads, [`Cbor::LIMITS`], a tag a level
/// as the reader counts one; deeper is refused.
impl Write<Cbor> for Value<'_> {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        self.write_in(out, Cbor::LIMITS.depth)
    }
}

impl Value<'_> {
    /// The value written with `left` levels of nesting to go.
    fn write_in(&self, out: &mut Vec<u8>, left: usize) -> Result<(), Error> {
        let deeper = || left.checked_sub(1).ok_or_else(|| nest::too_deep(Cbor::LIMITS.depth));
        match self {
            Value::Null => put::null(out),
            Value::Undefined => put::undefined(out),
            Value::Bool(b) => put::bool(out, *b),
            Value::Int(n) => put::integer(out, *n)?,
            Value::Float(f) => put::f64(out, *f),
            Value::Text(s) => put::str(out, s)?,
            Value::Bytes(b) => put::bytes(out, b)?,
            Value::Simple(n) => put::simple(out, *n)?,
            Value::Tag(number, value) => {
                let left = deeper()?;
                put::tag(out, *number);
                value.write_in(out, left)?;
            }
            Value::Array(items) => {
                let left = deeper()?;
                put::array(out, items.len())?;
                items.iter().try_for_each(|item| item.write_in(out, left))?;
            }
            Value::Map(pairs) => {
                let left = deeper()?;
                put::map(out, pairs.len())?;
                for (key, value) in pairs {
                    key.write_in(out, left)?;
                    value.write_in(out, left)?;
                }
            }
        }
        Ok(())
    }
}

/// A value under a tag, which every other read passes over: the tag's
/// number and the value. Read where a tag must stand, written with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Tagged<T>(pub u64, pub T);

impl<'i, T: Read<'i, Cbor>> Read<'i, Cbor> for Tagged<T> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.tag() {
            Some(number) => Ok(Tagged(number, T::read(cur)?)),
            None => Err(cur.refused("a tag")),
        }
    }
}

impl<T: Write<Cbor>> Write<Cbor> for Tagged<T> {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::tag(out, self.0);
        self.1.write(out)
    }
}

/// A value that must stand under the tag `N`, which it is written with:
/// `Required<1, u64>` is a time in seconds as RFC 8949 §3.4.2 has it,
/// and nothing else is. Read where another tag or none stands is an
/// error that names both; a tag after `N` is passed over by `T`'s read,
/// as any is.
///
/// ```
/// use parso_cbor::Required;
///
/// let time = b"\xc1\x1a\x51\x4b\x67\xb0";
/// assert_eq!(parso_cbor::read::<Required<1, u32>>(time)?, Required(1_363_896_240));
/// assert_eq!(parso_cbor::write(&Required::<1, u32>(1_363_896_240))?, time);
/// let e = parso_cbor::read::<Required<0, u32>>(time).unwrap_err();
/// assert_eq!(e.to_string(), "expected tag 0, found tag 1 at byte 0");
/// # Ok::<(), parso_cbor::Error>(())
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Required<const N: u64, T>(pub T);

impl<'i, const N: u64, T: Read<'i, Cbor>> Read<'i, Cbor> for Required<N, T> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.pos();
        match cur.tag() {
            Some(number) if number == N => T::read(cur).map(Required),
            found => Err(wrong_tag(at, N, found)),
        }
    }
}

#[cold]
fn wrong_tag(at: usize, want: u64, found: Option<u64>) -> Error {
    let found = match found {
        Some(n) => Cow::Owned(format!("tag {n}")),
        None => Cow::Borrowed("no tag"),
    };
    Error::mismatch(at, format!("tag {want}"), found)
}

impl<const N: u64, T: Write<Cbor>> Write<Cbor> for Required<N, T> {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::tag(out, N);
        self.0.write(out)
    }
}

/// A CBOR data item carried encoded in a byte string under tag 24,
/// RFC 8949 §3.4.5.1 ("Encoded CBOR Data Item"): read from the bytes,
/// which it borrows from as any value does from its input, and written
/// into them. The bytes are one item whole, a string that says its
/// length (one in chunks is refused, its item having no bytes of its
/// own to borrow from); an error inside is at its byte in the outer
/// input. It is read under the depth the containers around it leave,
/// less one for itself.
///
/// ```
/// use parso_cbor::Embedded;
///
/// let bytes = parso_cbor::write(&Embedded(("ada", 9u8)))?;
/// assert_eq!(bytes, b"\xd8\x18\x46\x82\x63ada\x09");
/// assert_eq!(parso_cbor::read::<Embedded<(&str, u8)>>(&bytes)?, Embedded(("ada", 9)));
/// # Ok::<(), parso_cbor::Error>(())
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Embedded<T>(pub T);

#[inline(never)]
fn read_embedded<'i, T: Read<'i, Cbor>>(body: &'i [u8], left: usize) -> Result<T, Error> {
    let mut inner = Box::new(Reader::new(body).with_limits(crate::Limits::depth(left)));
    let value = T::read(&mut inner)?;
    match inner.is_done()? {
        true => Ok(value),
        false => Err(inner.refused("the end of the input")),
    }
}

impl<'i, T: Read<'i, Cbor>> Read<'i, Cbor> for Embedded<T> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        // Read depth BEFORE consuming `tag(24)`: `cur.tag()` calls `open()`,
        // and once `next_value("bytes")` completes, `item_done()` pops both
        // tag 24 and any enclosing containers that ended with it.
        let (max, depth) = (cur.lexer().max_depth(), cur.lexer().depth());
        let at = cur.pos();
        match cur.tag() {
            Some(24) => {}
            // Nothing ahead: the input's end, or where the lexer failed.
            None if cur.peek().is_none() => return Err(cur.refused("tag 24, an encoded item")),
            found => return Err(wrong_tag(at, 24, found)),
        }
        let (prod, token) = cur.next_value("bytes")?;
        if prod != Prod::bytes {
            return Err(cur.mismatch(token, "bytes that say their length, an encoded item"));
        }
        // Under the depth left, the embedding a level of its own: each
        // is a frame of reading, containers in it or not.
        let left = max.saturating_sub(depth + 1);
        if left == 0 {
            return Err(Error::limit(token.start(), "nesting", max));
        }
        let body = cur.lexer().body(token);
        read_embedded::<T>(body, left).map(Embedded).map_err(|e| e.shifted(token.start() + token.header()))
    }
}

impl<T: Write<Cbor>> Write<Cbor> for Embedded<T> {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::tag(out, 24);
        let inner = nest::deeper(Cbor::LIMITS.depth, || crate::write(&self.0))?;
        put::bytes(out, &inner)
    }
}

/// A moment: written as RFC 3339 text under tag 0, to the nanosecond;
/// read from that, or from seconds since 1970 under tag 1, an integer or
/// a float.
impl<'i> Read<'i, Cbor> for std::time::SystemTime {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        use parso_format::Spanned;
        let at = cur.pos();
        match cur.tag() {
            Some(0) => {
                let Spanned { value, span } = Spanned::<Cow<'i, str>>::read(cur)?;
                parso_format::time::system_time_of(&value).map_err(|e| Error::custom(e).with_span(span))
            }
            Some(1) => {
                let Spanned { value, span } = Spanned::<f64>::read(cur)?;
                let (secs, frac) = (value.floor(), value - value.floor());
                let at = (secs.is_finite() && secs.abs() < 9.2e18)
                    .then(|| parso_format::time::from_unix(secs as i64, ((frac * 1e9) as u32).min(999_999_999)))
                    .flatten();
                at.ok_or_else(|| Error::custom(format!("{value} seconds since 1970 is past what a `SystemTime` holds")).with_span(span))
            }
            Some(n) => Err(Error::mismatch(at, "a time, under tag 0 or 1", format!("tag {n}"))),
            None => Err(cur.refused("a time, under tag 0 or 1")),
        }
    }
}

impl Write<Cbor> for std::time::SystemTime {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        let text = parso_format::time::system_time_text(*self).map_err(Error::custom)?;
        put::tag(out, 0);
        put::str(out, &text)
    }
}

/// CBOR for serde: the DOM is [`Content`] and back — a tag what it
/// holds, `undefined` a null — a simple value refused: it has no serde
/// form.
#[cfg(feature = "serde")]
impl Dynamic for Cbor {
    type Value<'i> = Value<'i>;

    fn at(cur: &Reader<'_>) -> usize {
        cur.pos()
    }

    fn content<'i>(mut v: Self::Value<'i>) -> Result<Content<'i>, Error> {
        let of = <Self as Dynamic>::content;
        Ok(match &mut v {
            Value::Null | Value::Undefined => Content::Null,
            Value::Bool(b) => Content::Bool(*b),
            Value::Int(n) => Content::Int(*n),
            Value::Float(f) => Content::Float(*f),
            Value::Text(s) => Content::Text(std::mem::take(s)),
            Value::Bytes(b) => Content::Bytes(std::mem::take(b)),
            Value::Array(items) => Content::Seq(std::mem::take(items).into_iter().map(of).collect::<Result<_, _>>()?),
            Value::Map(pairs) => {
                let pairs = std::mem::take(pairs);
                let mut out = Vec::with_capacity(pairs.len());
                for (k, v) in pairs {
                    out.push((of(k)?, of(v)?));
                }
                Content::Map(out)
            }
            Value::Tag(_, held) => of(std::mem::replace(held.as_mut(), Value::Null))?,
            Value::Simple(_) => return Err(Error::custom("a CBOR simple value has no serde form")),
        })
    }

    fn value<'a>(c: &'a Content<'a>) -> Result<Self::Value<'a>, Error> {
        let of = <Self as Dynamic>::value;
        Ok(match c {
            Content::Null => Value::Null,
            Content::Bool(b) => Value::Bool(*b),
            Content::Int(n) => Value::Int(*n),
            // widened, as CBOR's own `f32` write is: the shortest width
            // holding the value, a `0.1f32` the five-byte one
            Content::F32(f) => Value::Float(f64::from(*f)),
            Content::Float(f) => Value::Float(*f),
            Content::Text(s) => Value::Text(s.clone()),
            Content::Bytes(b) => Value::Bytes(b.clone()),
            Content::Seq(items) => Value::Array(items.iter().map(of).collect::<Result<_, _>>()?),
            Content::Map(pairs) => {
                let mut out = Vec::with_capacity(pairs.len());
                for (k, v) in pairs {
                    out.push((of(k)?, of(v)?));
                }
                Value::Map(out)
            }
        })
    }
}
