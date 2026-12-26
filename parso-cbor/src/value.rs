//! [`Value`]: a document of no particular type, and [`Tagged`].

use crate::grammar::cbor::grammar::Prod;
use crate::grammar::{argument, put};
use crate::read::{float, integer};
use crate::{Cbor, Error, Read, Reader, Write};
use std::borrow::Cow;

/// Any CBOR value. Strings and bytes borrow from the input where they
/// are whole there, and are owned where they were in chunks.
#[derive(Clone, Debug, PartialEq)]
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

/// Reads as deep as the lexer lets a document nest, which is 512. A
/// container that said no count is one that says it when written back.
impl<'i> Read<'i, Cbor> for Value<'i> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.peek_value() {
            Some(Prod::tag) => {
                let number = cur.tag().expect("a tag is ahead");
                return Ok(Value::Tag(number, Box::new(Value::read(cur)?)));
            }
            Some(Prod::text | Prod::text_chunks) => return cur.text().map(Value::Text),
            Some(Prod::bytes | Prod::bytes_chunks) => return cur.bytes().map(Value::Bytes),
            Some(Prod::array | Prod::array_open) => {
                let mut left = cur.begin_array()?;
                let mut items = Vec::with_capacity(cur.lexer().room_for(left.count().unwrap_or(0)));
                while cur.more(&mut left)? {
                    items.push(Value::read(cur)?);
                }
                return Ok(Value::Array(items));
            }
            Some(Prod::map | Prod::map_open) => {
                let mut left = cur.begin_map()?;
                let mut pairs = Vec::with_capacity(cur.lexer().room_for(left.count().unwrap_or(0)));
                while cur.more(&mut left)? {
                    let key = Value::read(cur)?;
                    pairs.push((key, Value::read(cur)?));
                }
                return Ok(Value::Map(pairs));
            }
            _ => {}
        }
        let (prod, token) = cur.next_value("a value")?;
        if let Some(n) = integer(cur, &prod, token) {
            return Ok(Value::Int(n));
        }
        if let Some(f) = float(cur, &prod, token) {
            return Ok(Value::Float(f));
        }
        Ok(match prod {
            Prod::null => Value::Null,
            Prod::undefined => Value::Undefined,
            Prod::r#false => Value::Bool(false),
            Prod::r#true => Value::Bool(true),
            Prod::simple => Value::Simple(argument(cur.lexer().bytes(token)) as u8),
            _ => unreachable!("every other production of `value` is read above"),
        })
    }
}

impl Write<Cbor> for Value<'_> {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        match self {
            Value::Null => put::null(out),
            Value::Undefined => put::undefined(out),
            Value::Bool(b) => put::bool(out, *b),
            Value::Int(n) => put::integer(out, *n)?,
            Value::Float(f) => put::float(out, *f),
            Value::Text(s) => put::str(out, s)?,
            Value::Bytes(b) => put::bytes(out, b)?,
            Value::Simple(n) => put::simple(out, *n)?,
            Value::Tag(number, value) => {
                put::tag(out, *number);
                value.write(out)?;
            }
            Value::Array(items) => {
                put::array(out, items.len())?;
                items.iter().try_for_each(|item| item.write(out))?;
            }
            Value::Map(pairs) => {
                put::map(out, pairs.len())?;
                for (key, value) in pairs {
                    key.write(out)?;
                    value.write(out)?;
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
/// `Required<u64, 1>` is a time in seconds as RFC 8949 §3.4.2 has it,
/// and nothing else is. Read where another tag or none stands is an
/// error that names both; a tag after `N` is passed over by `T`'s read,
/// as any is.
///
/// ```
/// use parso_cbor::Required;
///
/// let time = b"\xc1\x1a\x51\x4b\x67\xb0";
/// assert_eq!(parso_cbor::read::<Required<u32, 1>>(time)?, Required(1_363_896_240));
/// assert_eq!(parso_cbor::write(&Required::<u32, 1>(1_363_896_240))?, time);
/// let e = parso_cbor::read::<Required<u32, 0>>(time).unwrap_err();
/// assert_eq!(e.to_string(), "expected tag 0, found tag 1 at byte 0");
/// # Ok::<(), parso_cbor::Error>(())
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Required<T, const N: u64>(pub T);

impl<'i, T: Read<'i, Cbor>, const N: u64> Read<'i, Cbor> for Required<T, N> {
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

impl<T: Write<Cbor>, const N: u64> Write<Cbor> for Required<T, N> {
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
/// input.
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

impl<'i, T: Read<'i, Cbor>> Read<'i, Cbor> for Embedded<T> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.pos();
        match cur.tag() {
            Some(24) => {}
            found => return Err(wrong_tag(at, 24, found)),
        }
        let (prod, token) = cur.next_value("bytes")?;
        if prod != Prod::bytes {
            return Err(cur.mismatch(token, "bytes that say their length, an encoded item"));
        }
        let body = cur.lexer().body(token);
        crate::read::<T>(body).map(Embedded).map_err(|e| e.shifted(token.start() + token.header()))
    }
}

impl<T: Write<Cbor>> Write<Cbor> for Embedded<T> {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::tag(out, 24);
        let inner = crate::write(&self.0)?;
        put::bytes(out, &inner)
    }
}
