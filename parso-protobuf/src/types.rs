//! The two ways of writing a number that a Rust type doesn't say.

/// A signed number written with its sign in the low bit, `sint32` and
/// `sint64`: a small negative one is a byte, where as `int32` it is
/// ten.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Sint<T>(pub T);

/// A number written in its four or eight bytes, `fixed32`, `fixed64`,
/// `sfixed32` and `sfixed64`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Fixed<T>(pub T);

use crate::grammar::proto::grammar::Prod;
use crate::grammar::{put, wire};
use crate::{Error, Merge, Proto, Read, Reader, Write};
use std::convert::Infallible;
use std::borrow::Cow;

/// One field of a message as its bytes have it, read with no schema:
/// a `Vec` of these is any message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field<'i> {
    pub number: u32,
    pub value: Value<'i>,
}

/// What a field's bytes say of its value, which is its kind and no
/// more: a varint may be any of the integers or a `bool`, and bytes a
/// string, a message, [`Value::message`], or numbers packed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Value<'i> {
    Varint(u64),
    Fixed32([u8; 4]),
    Fixed64([u8; 8]),
    Bytes(Cow<'i, [u8]>),
    Group(Vec<Field<'i>>),
}

impl Value<'_> {
    /// The fields of bytes that are a message.
    pub fn message(&self) -> Result<Vec<Field<'_>>, Error> {
        match self {
            Value::Bytes(bytes) => crate::read(bytes),
            _ => Err(Error::custom("a message is a field of bytes")),
        }
    }
}

/// How deep groups are read into groups.
const GROUPS: usize = 100;

fn field<'i>(cur: &mut Reader<'i>, depth: usize) -> Result<Field<'i>, Error> {
    let Some(number) = cur.field() else {
        return Err(cur.refused("a field"));
    };
    let value = match cur.peek_field() {
        Some(Prod::varint) => Value::Varint(cur.varint()?),
        Some(Prod::fixed32) => Value::Fixed32(cur.fixed32()?),
        Some(Prod::fixed64) => Value::Fixed64(cur.fixed64()?),
        Some(Prod::len) => Value::Bytes(Cow::Borrowed(cur.bytes()?)),
        _ if depth == GROUPS => return Err(Error::limit(cur.pos(), "nesting of groups", GROUPS)),
        _ => {
            cur.begin_group()?;
            let mut fields = Vec::new();
            while cur.field().is_some() {
                fields.push(field(cur, depth + 1)?);
            }
            cur.end_group(number)?;
            Value::Group(fields)
        }
    };
    Ok(Field { number, value })
}

impl<'i> Read<'i, Proto> for Vec<Field<'i>> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let mut fields = Vec::new();
        while cur.field().is_some() {
            fields.push(field(cur, 0)?);
        }
        Ok(fields)
    }
}

/// Fields that stand twice are each kept, as written.
impl<'i> Merge<'i> for Vec<Field<'i>> {}

impl Write<Proto> for [Field<'_>] {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Infallible> {
        for Field { number, value } in self {
            match value {
                Value::Varint(n) => {
                    put::tag(out, *number, wire::VARINT);
                    put::varint(out, *n);
                }
                Value::Fixed32(bytes) => {
                    put::tag(out, *number, wire::FIXED32);
                    out.extend_from_slice(bytes);
                }
                Value::Fixed64(bytes) => {
                    put::tag(out, *number, wire::FIXED64);
                    out.extend_from_slice(bytes);
                }
                Value::Bytes(bytes) => put::delimited(out, *number, |out| out.extend_from_slice(bytes)),
                Value::Group(fields) => {
                    put::tag(out, *number, wire::START);
                    fields.as_slice().write(out)?;
                    put::tag(out, *number, wire::STOP);
                }
            }
        }
        Ok(())
    }
}

impl Write<Proto> for Vec<Field<'_>> {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Infallible> {
        self.as_slice().write(out)
    }
}
