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
