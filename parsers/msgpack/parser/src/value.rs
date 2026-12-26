//! [`Value`]: a document of no particular type.

use crate::grammar::msgpack::grammar::Prod;
use crate::grammar::put;
use crate::read::{float, integer_inline, Int};
use crate::{Error, Format, Msgpack, Read, Reader, Write};
use parso_format::nest;
#[cfg(feature = "serde")]
use parso_format::serde::{Content, Dynamic};
#[cfg(feature = "serde")]
use std::borrow::Cow;

/// Any MessagePack value. Strings, bytes and extension data borrow
/// from the input.
#[derive(Clone, Debug, PartialEq)]
pub enum Value<'i> {
    Nil,
    Bool(bool),
    /// An integer, whatever form it was written in.
    Int(Integer),
    F32(f32),
    F64(f64),
    Str(&'i str),
    Bin(&'i [u8]),
    Array(Vec<Value<'i>>),
    /// The pairs in the order written, a repeated key kept.
    Map(Vec<(Value<'i>, Value<'i>)>),
    /// An extension: its type and its data.
    Ext(i8, &'i [u8]),
}

/// A MessagePack integer: from `-2^63` to `2^64 - 1`, the format's
/// range, and only that, so a write of one is never refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Integer(Int);

impl Integer {
    pub fn as_i64(self) -> Option<i64> {
        match self.0 {
            Int::Negative(n) => Some(n),
            Int::Unsigned(n) => i64::try_from(n).ok(),
        }
    }

    pub fn as_u64(self) -> Option<u64> {
        match self.0 {
            Int::Unsigned(n) => Some(n),
            Int::Negative(_) => None,
        }
    }

    pub fn to_i128(self) -> i128 {
        self.0.as_i128()
    }
}

impl std::fmt::Display for Integer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

macro_rules! integer_from {
    ($($signed:ty),* ; $($unsigned:ty),*) => {
        $(impl From<$signed> for Integer {
            fn from(n: $signed) -> Integer {
                Integer(Int::signed(i64::from(n)))
            }
        })*
        $(impl From<$unsigned> for Integer {
            fn from(n: $unsigned) -> Integer {
                Integer(Int::Unsigned(u64::from(n)))
            }
        })*
    };
}
integer_from!(i8, i16, i32, i64; u8, u16, u32, u64);

/// `None` past the format's range.
impl TryFrom<i128> for Integer {
    type Error = std::num::TryFromIntError;
    fn try_from(n: i128) -> Result<Integer, Self::Error> {
        match u64::try_from(n) {
            Ok(n) => Ok(Integer(Int::Unsigned(n))),
            Err(_) => i64::try_from(n).map(|n| Integer(Int::Negative(n))),
        }
    }
}

/// Reads as deep as the lexer lets a document nest, which is 512.
impl<'i> Read<'i, Msgpack> for Value<'i> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.peek_value() {
            Some(Prod::str) => return <&str>::read(cur).map(Value::Str),
            Some(Prod::array) => {
                let len = cur.begin_array()?;
                let mut items = Vec::with_capacity(cur.lexer().room_for::<Value>(len));
                for _ in 0..len {
                    items.push(Value::read(cur)?);
                }
                return Ok(Value::Array(items));
            }
            Some(Prod::map) => {
                let len = cur.begin_map()?;
                let mut pairs = Vec::with_capacity(cur.lexer().room_for::<(Value, Value)>(len));
                for _ in 0..len {
                    let key = Value::read(cur)?;
                    pairs.push((key, Value::read(cur)?));
                }
                return Ok(Value::Map(pairs));
            }
            _ => {}
        }
        let (prod, token) = cur.next_value("a value")?;
        if let Some(n) = integer_inline(cur, &prod, token) {
            return Ok(Value::Int(Integer(n)));
        }
        let body = cur.lexer().body(token);
        Ok(match prod {
            Prod::nil => Value::Nil,
            Prod::r#false => Value::Bool(false),
            Prod::r#true => Value::Bool(true),
            Prod::f32 => Value::F32(float(cur, &prod, token).expect("a float") as f32),
            Prod::f64 => Value::F64(float(cur, &prod, token).expect("a float")),
            Prod::bin => Value::Bin(body),
            Prod::fix_ext | Prod::ext => {
                let body = if matches!(prod, Prod::ext) { body } else { cur.lexer().after_tag(token) };
                Value::Ext(body[0] as i8, &body[1..])
            }
            _ => unreachable!("every other production of `value` is read above"),
        })
    }
}

/// Nests as deep as the reader reads, [`Msgpack::LIMITS`]; deeper is
/// refused.
impl Write<Msgpack> for Value<'_> {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        self.write_in(out, Msgpack::LIMITS.depth)
    }
}

impl Value<'_> {
    /// The value written with `left` levels of nesting to go.
    fn write_in(&self, out: &mut Vec<u8>, left: usize) -> Result<(), Error> {
        match self {
            Value::Nil => put::null(out),
            Value::Bool(b) => put::bool(out, *b),
            Value::Int(Integer(Int::Unsigned(n))) => put::uint(out, *n),
            Value::Int(Integer(Int::Negative(n))) => put::int(out, *n),
            Value::F32(f) => put::f32(out, *f),
            Value::F64(f) => put::f64(out, *f),
            Value::Str(s) => put::str(out, s)?,
            Value::Bin(b) => put::bytes(out, b)?,
            Value::Ext(ty, data) => put::ext(out, *ty, data)?,
            Value::Array(items) => {
                let left = left.checked_sub(1).ok_or_else(|| nest::too_deep(Msgpack::LIMITS.depth))?;
                put::array(out, items.len())?;
                items.iter().try_for_each(|item| item.write_in(out, left))?;
            }
            Value::Map(pairs) => {
                let left = left.checked_sub(1).ok_or_else(|| nest::too_deep(Msgpack::LIMITS.depth))?;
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

/// MessagePack for serde: the DOM is [`Content`] and back, an ext
/// refused — it has no serde form.
#[cfg(feature = "serde")]
impl Dynamic for Msgpack {
    type Value<'i> = Value<'i>;

    fn at(cur: &Reader<'_>) -> usize {
        cur.pos()
    }

    fn content<'i>(v: Self::Value<'i>) -> Result<Content<'i>, Error> {
        let of = <Self as Dynamic>::content;
        Ok(match v {
            Value::Nil => Content::Null,
            Value::Bool(b) => Content::Bool(b),
            Value::Int(n) => Content::Int(n.to_i128()),
            Value::F32(f) => Content::F32(f),
            Value::F64(f) => Content::Float(f),
            Value::Str(s) => Content::Text(Cow::Borrowed(s)),
            Value::Bin(b) => Content::Bytes(Cow::Borrowed(b)),
            Value::Array(items) => Content::Seq(items.into_iter().map(of).collect::<Result<_, _>>()?),
            Value::Map(pairs) => {
                let mut out = Vec::with_capacity(pairs.len());
                for (k, v) in pairs {
                    out.push((of(k)?, of(v)?));
                }
                Content::Map(out)
            }
            Value::Ext(_, _) => return Err(Error::custom("MessagePack ext has no serde form")),
        })
    }

    fn value<'a>(c: &'a Content<'a>) -> Result<Self::Value<'a>, Error> {
        let of = <Self as Dynamic>::value;
        Ok(match c {
            Content::Null => Value::Nil,
            Content::Bool(b) => Value::Bool(*b),
            Content::Int(n) => Value::Int(Integer::try_from(*n).map_err(|_| Error::custom(format!("{n} is past what a MessagePack integer holds")))?),
            Content::F32(f) => Value::F32(*f),
            Content::Float(f) => Value::F64(*f),
            Content::Text(s) => Value::Str(match s {
                Cow::Borrowed(b) => b,
                Cow::Owned(o) => o.as_str(),
            }),
            Content::Bytes(b) => Value::Bin(match b {
                Cow::Borrowed(b) => b,
                Cow::Owned(o) => o.as_slice(),
            }),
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
