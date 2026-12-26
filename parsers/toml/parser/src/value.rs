//! [`Value`]: a document of no particular type.

use crate::document::What;
use crate::{Datetime, Error, Read, Reader, Toml, Write, Writer};
#[cfg(feature = "serde")]
use parso_format::serde::{Content, Dynamic};
use std::borrow::Cow;

/// Any TOML value. A string borrows from the document it was read from.
#[derive(Clone, Debug, PartialEq)]
pub enum Value<'t> {
    String(Cow<'t, str>),
    Integer(i64),
    Float(f64),
    Boolean(bool),
    Datetime(Datetime),
    Array(Vec<Value<'t>>),
    /// The keys in the order the document has them, each once: a list,
    /// as every format's map is, which a table of few keys costs least.
    Table(Vec<(Cow<'t, str>, Value<'t>)>),
}

/// Reads as deep as a document nests, which is [`Format::LIMITS`](crate::Format::LIMITS)
/// arrays and inline tables and a table for each part of a key.
impl<'t> Read<'t, Toml> for Value<'t> {
    fn read(cur: &mut Reader<'t>) -> Result<Self, Error> {
        let node = cur.take()?;
        Ok(match &node.what {
            What::String(text) => Value::String(Cow::Borrowed(text)),
            What::Integer(n) => Value::Integer(*n),
            What::Float(f) => Value::Float(*f),
            What::Boolean(b) => Value::Boolean(*b),
            What::Datetime(datetime) => Value::Datetime(*datetime),
            What::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(Reader::new(item).value()?);
                }
                Value::Array(out)
            }
            What::Table(table) => {
                let mut out = Vec::with_capacity(table.len());
                for (key, node) in table {
                    out.push((Cow::Borrowed(&**key), Reader::new(node).value()?));
                }
                Value::Table(out)
            }
        })
    }
}

impl Write<Toml> for Value<'_> {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        match self {
            Value::String(text) => out.string(text),
            Value::Integer(n) => out.integer(*n),
            Value::Float(f) => out.float(*f),
            Value::Boolean(b) => out.boolean(*b),
            Value::Datetime(datetime) => out.datetime(datetime),
            Value::Array(items) => items.write(out),
            Value::Table(table) => {
                out.table(table.len())?;
                table.iter().try_for_each(|(key, value)| {
                    out.string(key)?;
                    value.write(out)
                })
            }
        }
    }
}

/// TOML for serde: the DOM is [`Content`] and back — a datetime its
/// text, RFC 3339 where it carries an offset, the format's own words
/// where it does not — null and bytes refused: TOML has neither.
#[cfg(feature = "serde")]
impl Dynamic for Toml {
    type Value<'t> = Value<'t>;

    fn at(cur: &Reader<'_>) -> usize {
        cur.pos()
    }

    fn content<'t>(v: Self::Value<'t>) -> Result<Content<'t>, Error> {
        let of = <Self as Dynamic>::content;
        Ok(match v {
            Value::String(s) => Content::Text(s),
            Value::Integer(n) => Content::Int(i128::from(n)),
            Value::Float(f) => Content::Float(f),
            Value::Boolean(b) => Content::Bool(b),
            Value::Datetime(datetime) => Content::Text(Cow::Owned(datetime.to_string())),
            Value::Array(items) => Content::Seq(items.into_iter().map(of).collect::<Result<_, _>>()?),
            Value::Table(table) => {
                let mut out = Vec::with_capacity(table.len());
                for (k, v) in table {
                    out.push((Content::Text(k), of(v)?));
                }
                Content::Map(out)
            }
        })
    }

    fn value<'a>(c: &'a Content<'a>) -> Result<Self::Value<'a>, Error> {
        let of = <Self as Dynamic>::value;
        Ok(match c {
            Content::Null => return Err(Error::custom("TOML has no null")),
            Content::Bool(b) => Value::Boolean(*b),
            Content::Int(n) => match i64::try_from(*n) {
                Ok(n) => Value::Integer(n),
                Err(_) => return Err(Error::custom(format!("{n} is past what a TOML integer holds"))),
            },
            // widened: TOML's float is an `f64`, as its own `f32` write
            // has it
            Content::F32(f) => Value::Float(f64::from(*f)),
            Content::Float(f) => Value::Float(*f),
            Content::Text(s) => Value::String(s.clone()),
            Content::Bytes(_) => return Err(Error::custom("TOML has no bytes")),
            Content::Seq(items) => Value::Array(items.iter().map(of).collect::<Result<_, _>>()?),
            Content::Map(table) => {
                let mut out = Vec::with_capacity(table.len());
                for (k, v) in table {
                    out.push((key(k)?, of(v)?));
                }
                Value::Table(out)
            }
        })
    }
}

/// A table's key: text, or an integer's digits.
#[cfg(feature = "serde")]
fn key(k: &Content<'_>) -> Result<Cow<'static, str>, Error> {
    match k {
        Content::Text(t) => Ok(Cow::Owned(t.to_string())),
        Content::Int(n) => Ok(Cow::Owned(n.to_string())),
        _ => Err(Error::custom("a table key is text, or an integer's digits")),
    }
}
