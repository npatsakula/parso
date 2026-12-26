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

use crate::grammar::{number, put, varint_of, wire};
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
#[repr(u64)]
pub enum Value<'i> {
    Varint(u64),
    Fixed32([u8; 4]),
    Fixed64([u8; 8]),
    Bytes(Cow<'i, [u8]>),
    Group(Vec<Field<'i>>),
}

impl Drop for Value<'_> {
    fn drop(&mut self) {
        let mut stack: Vec<Value<'_>> = Vec::new();
        if let Value::Group(fields) = self {
            for f in std::mem::take(fields) {
                stack.push(f.value);
            }
        }
        while let Some(mut v) = stack.pop() {
            if let Value::Group(fields) = &mut v {
                for f in std::mem::take(fields) {
                    stack.push(f.value);
                }
            }
        }
    }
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

impl<'i> Read<'i, Proto> for Vec<Field<'i>> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        use crate::grammar::proto::semantics;
        use parso_core::read::Lookahead as _;
        let mut builder = MessageBuilder {
            group_depth: 0,
            max_groups: GROUPS.min(cur.lexer().max_depth().saturating_sub(cur.lexer().depth())),
        };
        match semantics::parse_cursor(cur.lexer_mut(), &mut builder) {
            Ok(fields) => Ok(fields),
            Err(semantics::Error::Semantic(e)) => Err(e),
            Err(semantics::Error::Syntax(e)) => {
                if cur.lexer().kind() == parso_core::source::TK_END && cur.lexer().starved() {
                    let want = if builder.group_depth > 0 { "a group's end" } else { "a field" };
                    return Err(cur.refused(want));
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
fn wrong_group_end(at: usize) -> Error {
    Error::syntax(at, "a group's end under the number of its start", "one under another")
}

struct MessageBuilder {
    group_depth: usize,
    max_groups: usize,
}

impl<'i> crate::grammar::proto::semantics::Semantics<'i> for MessageBuilder {
    type Error = Error;
    type Message = Vec<Field<'i>>;
    type Field = Field<'i>;
    type EnterGroup = u32;

    #[inline(always)]
    fn message_message(&mut self, _: parso_core::span::Span, fields: Vec<Field<'i>>) -> Result<Vec<Field<'i>>, Error> {
        Ok(fields)
    }

    #[inline(always)]
    fn field_varint(&mut self, _: parso_core::span::Span, b: &'i [u8]) -> Result<Field<'i>, Error> {
        let (num, hlen) = number(b);
        Ok(Field { number: num, value: Value::Varint(varint_of(&b[hlen..]).0) })
    }

    #[inline(always)]
    fn field_fixed64(&mut self, _: parso_core::span::Span, b: &'i [u8]) -> Result<Field<'i>, Error> {
        let num = number(b).0;
        let &[.., b0, b1, b2, b3, b4, b5, b6, b7] = b else { bad_len() };
        Ok(Field { number: num, value: Value::Fixed64([b0, b1, b2, b3, b4, b5, b6, b7]) })
    }

    #[inline(always)]
    fn field_len(&mut self, _: parso_core::span::Span, b: &'i [u8]) -> Result<Field<'i>, Error> {
        let (num, hlen) = number(b);
        let (_, vlen) = varint_of(&b[hlen..]);
        Ok(Field { number: num, value: Value::Bytes(Cow::Borrowed(&b[hlen + vlen..])) })
    }

    #[inline(always)]
    fn field_fixed32(&mut self, _: parso_core::span::Span, b: &'i [u8]) -> Result<Field<'i>, Error> {
        let num = number(b).0;
        let &[.., b0, b1, b2, b3] = b else { bad_len() };
        Ok(Field { number: num, value: Value::Fixed32([b0, b1, b2, b3]) })
    }

    #[inline(always)]
    fn enter_group(&mut self, span: parso_core::span::Span, start_b: &'i [u8]) -> Result<u32, Error> {
        if self.group_depth >= self.max_groups {
            return Err(Error::limit(span.start as usize, "nesting of groups", self.max_groups));
        }
        self.group_depth += 1;
        Ok(number(start_b).0)
    }

    #[inline(always)]
    fn field_group(&mut self, span: parso_core::span::Span, start_num: u32, fields: Vec<Field<'i>>, stop_b: &'i [u8]) -> Result<Field<'i>, Error> {
        self.group_depth -= 1;
        if number(stop_b).0 != start_num {
            return Err(wrong_group_end(span.end as usize - stop_b.len()));
        }
        Ok(Field { number: start_num, value: Value::Group(fields) })
    }
}

/// Fields that stand twice are each kept, as written.
impl<'i> Merge<'i> for Vec<Field<'i>> {
    fn merge(&mut self, cur: &mut Reader<'i>) -> Result<(), Error> {
        self.extend(<Self as Read<'i, Proto>>::read(cur)?);
        Ok(())
    }
}

impl Write<Proto> for [Field<'_>] {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Infallible> {
        enum Frame<'a, 'i> {
            Fields(&'a [Field<'i>]),
            Stop(u32),
        }
        let mut stack: Vec<Frame<'_, '_>> = vec![Frame::Fields(self)];
        while let Some(frame) = stack.pop() {
            match frame {
                Frame::Stop(number) => put::tag(out, number, wire::STOP),
                Frame::Fields(fields) => {
                    for (idx, Field { number, value }) in fields.iter().enumerate() {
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
                            Value::Group(inner) => {
                                put::tag(out, *number, wire::START);
                                if idx + 1 < fields.len() {
                                    stack.push(Frame::Fields(&fields[idx + 1..]));
                                }
                                stack.push(Frame::Stop(*number));
                                stack.push(Frame::Fields(inner.as_slice()));
                                break;
                            }
                        }
                    }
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
