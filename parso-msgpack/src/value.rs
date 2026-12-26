//! [`Value`]: a document of no particular type.

use crate::grammar::msgpack::grammar::Prod;
use crate::grammar::put;
use crate::read::{float, integer_inline, Int};
use crate::{Error, Msgpack, Read, Reader, Write};

/// Any MessagePack value. Strings, bytes and extension data borrow
/// from the input.
#[derive(Clone, Debug, PartialEq)]
pub enum Value<'i> {
    Nil,
    Bool(bool),
    /// An integer that fits `i64`, whatever form it was written in.
    Int(i64),
    /// An integer above `i64::MAX`.
    UInt(u64),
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

/// Reads as deep as the lexer lets a document nest, which is 512.
impl<'i> Read<'i, Msgpack> for Value<'i> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.peek_value() {
            Some(Prod::str) => return <&str>::read(cur).map(Value::Str),
            Some(Prod::array) => {
                let len = cur.begin_array()?;
                let mut items = Vec::with_capacity(cur.lexer().room_for(len));
                for _ in 0..len {
                    items.push(Value::read(cur)?);
                }
                return Ok(Value::Array(items));
            }
            Some(Prod::map) => {
                let len = cur.begin_map()?;
                let mut pairs = Vec::with_capacity(cur.lexer().room_for(len));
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
            return Ok(match n {
                Int::Negative(n) => Value::Int(n),
                Int::Unsigned(n) => i64::try_from(n).map_or(Value::UInt(n), Value::Int),
            });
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

impl Write<Msgpack> for Value<'_> {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        match self {
            Value::Nil => put::null(out),
            Value::Bool(b) => put::bool(out, *b),
            Value::Int(n) => put::int(out, *n),
            Value::UInt(n) => put::uint(out, *n),
            Value::F32(f) => put::f32(out, *f),
            Value::F64(f) => put::f64(out, *f),
            Value::Str(s) => put::str(out, s)?,
            Value::Bin(b) => put::bytes(out, b)?,
            Value::Ext(ty, data) => put::ext(out, *ty, data)?,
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
