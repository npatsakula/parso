//! [`Value`]: a document of no particular type.

use crate::document::What;
use crate::{Datetime, Error, Read, Reader, Toml, Write, Writer};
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
