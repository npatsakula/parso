//! [`Value`]: a document of no particular type.

use crate::grammar::put;
use crate::read::Int;
use crate::{Error, Format, Msgpack, Read, Reader, Write};
use parso_format::nest;
#[cfg(feature = "serde")]
use parso_format::serde::{Content, Dynamic};
#[cfg(feature = "serde")]
use std::borrow::Cow;

/// Any MessagePack value. Strings, bytes and extension data borrow
/// from the input.
#[derive(Clone, Debug, PartialEq)]
#[repr(u64)]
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
        use crate::grammar::msgpack::semantics;
        use parso_core::read::Lookahead as _;
        match semantics::parse_one(cur.lexer_mut(), &mut ValueBuilder) {
            Ok(v) => Ok(v),
            Err(semantics::Error::Semantic(e)) => Err(e),
            Err(semantics::Error::Syntax(e)) => {
                if cur.lexer().kind() == parso_core::source::TK_END && cur.lexer().starved() {
                    return Err(cur.refused("a value"));
                }
                Err(e)
            }
        }
    }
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

struct ValueBuilder;

impl<'i> crate::grammar::msgpack::semantics::Semantics<'i> for ValueBuilder {
    type Error = Error;
    type Value = Value<'i>;
    type Pair = (Value<'i>, Value<'i>);

    #[inline(always)]
    fn value_nil(&mut self, _: parso_core::span::Span) -> Result<Value<'i>, Error> {
        Ok(Value::Nil)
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
    fn value_pos_fix(&mut self, _: parso_core::span::Span, b: &'i [u8]) -> Result<Value<'i>, Error> {
        let &[b0] = b else { bad_len() };
        Ok(Value::Int(Integer(Int::Unsigned(u64::from(b0)))))
    }

    #[inline(always)]
    fn value_neg_fix(&mut self, _: parso_core::span::Span, b: &'i [u8]) -> Result<Value<'i>, Error> {
        let &[b0] = b else { bad_len() };
        Ok(Value::Int(Integer(Int::Negative(i64::from(b0 as i8)))))
    }

    #[inline(always)]
    fn value_u8(&mut self, _: parso_core::span::Span, b: &'i [u8]) -> Result<Value<'i>, Error> {
        let &[_, b1] = b else { bad_len() };
        Ok(Value::Int(Integer(Int::Unsigned(u64::from(b1)))))
    }

    #[inline(always)]
    fn value_u16(&mut self, _: parso_core::span::Span, b: &'i [u8]) -> Result<Value<'i>, Error> {
        let &[_, b1, b2] = b else { bad_len() };
        Ok(Value::Int(Integer(Int::Unsigned(u64::from(u16::from_be_bytes([b1, b2]))))))
    }

    #[inline(always)]
    fn value_u32(&mut self, _: parso_core::span::Span, b: &'i [u8]) -> Result<Value<'i>, Error> {
        let &[_, b1, b2, b3, b4] = b else { bad_len() };
        Ok(Value::Int(Integer(Int::Unsigned(u64::from(u32::from_be_bytes([b1, b2, b3, b4]))))))
    }

    #[inline(always)]
    fn value_u64(&mut self, _: parso_core::span::Span, b: &'i [u8]) -> Result<Value<'i>, Error> {
        let &[_, b1, b2, b3, b4, b5, b6, b7, b8] = b else { bad_len() };
        Ok(Value::Int(Integer(Int::Unsigned(u64::from_be_bytes([b1, b2, b3, b4, b5, b6, b7, b8])))))
    }

    #[inline(always)]
    fn value_i8(&mut self, _: parso_core::span::Span, b: &'i [u8]) -> Result<Value<'i>, Error> {
        let &[_, b1] = b else { bad_len() };
        Ok(Value::Int(Integer(Int::signed(i64::from(b1 as i8)))))
    }

    #[inline(always)]
    fn value_i16(&mut self, _: parso_core::span::Span, b: &'i [u8]) -> Result<Value<'i>, Error> {
        let &[_, b1, b2] = b else { bad_len() };
        Ok(Value::Int(Integer(Int::signed(i64::from(i16::from_be_bytes([b1, b2]))))))
    }

    #[inline(always)]
    fn value_i32(&mut self, _: parso_core::span::Span, b: &'i [u8]) -> Result<Value<'i>, Error> {
        let &[_, b1, b2, b3, b4] = b else { bad_len() };
        Ok(Value::Int(Integer(Int::signed(i64::from(i32::from_be_bytes([b1, b2, b3, b4]))))))
    }

    #[inline(always)]
    fn value_i64(&mut self, _: parso_core::span::Span, b: &'i [u8]) -> Result<Value<'i>, Error> {
        let &[_, b1, b2, b3, b4, b5, b6, b7, b8] = b else { bad_len() };
        Ok(Value::Int(Integer(Int::signed(i64::from_be_bytes([b1, b2, b3, b4, b5, b6, b7, b8])))))
    }

    #[inline(always)]
    fn value_f32(&mut self, _: parso_core::span::Span, b: &'i [u8]) -> Result<Value<'i>, Error> {
        let &[_, b1, b2, b3, b4] = b else { bad_len() };
        Ok(Value::F32(f32::from_be_bytes([b1, b2, b3, b4])))
    }

    #[inline(always)]
    fn value_f64(&mut self, _: parso_core::span::Span, b: &'i [u8]) -> Result<Value<'i>, Error> {
        let &[_, b1, b2, b3, b4, b5, b6, b7, b8] = b else { bad_len() };
        Ok(Value::F64(f64::from_be_bytes([b1, b2, b3, b4, b5, b6, b7, b8])))
    }

    #[inline(always)]
    fn value_str(&mut self, span: parso_core::span::Span, b: &'i [u8]) -> Result<Value<'i>, Error> {
        let hdr = match b[0] {
            0xD9 => 2,
            0xDA => 3,
            0xDB => 5,
            _ => 1,
        };
        let text = std::str::from_utf8(&b[hdr..]).map_err(|e| bad_utf8(span.start as usize + hdr + e.valid_up_to()))?;
        Ok(Value::Str(text))
    }

    #[inline(always)]
    fn value_bin(&mut self, _: parso_core::span::Span, b: &'i [u8]) -> Result<Value<'i>, Error> {
        let hdr = match b[0] {
            0xC4 => 2,
            0xC5 => 3,
            _ => 5,
        };
        Ok(Value::Bin(&b[hdr..]))
    }

    #[inline(always)]
    fn value_fix_ext(&mut self, _: parso_core::span::Span, b: &'i [u8]) -> Result<Value<'i>, Error> {
        let &[_, ty, ref rest @ ..] = b else { bad_len() };
        Ok(Value::Ext(ty as i8, rest))
    }

    #[inline(always)]
    fn value_ext(&mut self, _: parso_core::span::Span, b: &'i [u8]) -> Result<Value<'i>, Error> {
        let hdr = match b[0] {
            0xC7 => 2,
            0xC8 => 3,
            _ => 5,
        };
        Ok(Value::Ext(b[hdr] as i8, &b[hdr + 1..]))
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
    fn pair_pair(&mut self, _: parso_core::span::Span, k: Value<'i>, v: Value<'i>) -> Result<(Value<'i>, Value<'i>), Error> {
        Ok((k, v))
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

    fn content<'i>(mut v: Self::Value<'i>) -> Result<Content<'i>, Error> {
        let of = <Self as Dynamic>::content;
        Ok(match &mut v {
            Value::Nil => Content::Null,
            Value::Bool(b) => Content::Bool(*b),
            Value::Int(n) => Content::Int(n.to_i128()),
            Value::F32(f) => Content::F32(*f),
            Value::F64(f) => Content::Float(*f),
            Value::Str(s) => Content::Text(Cow::Borrowed(*s)),
            Value::Bin(b) => Content::Bytes(Cow::Borrowed(*b)),
            Value::Array(items) => Content::Seq(std::mem::take(items).into_iter().map(of).collect::<Result<_, _>>()?),
            Value::Map(pairs) => {
                let pairs = std::mem::take(pairs);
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
