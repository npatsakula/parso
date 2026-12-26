//! [`Reader`]: the cursor a [`Read<'_, Proto>`](crate::Read) reads from.
//!
//! The cursor is the one `parser!` makes of the grammar: a token lexed
//! ahead, `peek_field` by the grammar's choice of production. What is
//! here is protobuf's words over it: the number of the field ahead,
//! its value as the kind of field it is, and a field of bytes entered
//! as the message it holds.

use crate::grammar::proto::grammar::Prod;
use crate::grammar::proto::token::{K_Start, K_Stop};
use crate::grammar::{number, varint_of};
use crate::Error;

/// A cursor over one message.
///
/// A read by hand: for as long as [`Reader::field`] gives a number,
/// the value of that field by what the schema says it is,
/// [`Reader::varint`], [`Reader::fixed32`], [`Reader::fixed64`],
/// [`Reader::bytes`], or [`Reader::begin_message`], its fields and
/// [`Reader::end_message`]; and [`Reader::skip`] for a number the
/// schema has not.
pub type Reader<'i> = crate::grammar::proto::Reader<'i>;

impl<'i> Reader<'i> {
    /// The same cursor under `limits`: containers nest as deep as
    /// `limits.depth`. Asked before the first read.
    pub fn with_limits(mut self, limits: parso_format::Limits) -> Self {
        self.lexer_mut().set_max_depth(limits.depth);
        self
    }

    /// The number of the field ahead, or `None` where the message
    /// ends, and where what stands there is no field.
    #[inline]
    pub fn field(&self) -> Option<u32> {
        self.peek_field()?;
        Some(number(self.lexer().bytes(self.peek()?)).0)
    }

    /// Takes a varint field and gives its number.
    #[inline]
    pub fn varint(&mut self) -> Result<u64, Error> {
        if self.peek_field() != Some(Prod::varint) {
            return Err(self.mistyped("a varint field"));
        }
        let token = self.next("a varint field")?;
        let bytes = self.lexer().bytes(token);
        Ok(varint_of(&bytes[number(bytes).1..]).0)
    }

    /// Takes a field of four bytes and gives them.
    #[inline]
    pub fn fixed32(&mut self) -> Result<[u8; 4], Error> {
        if self.peek_field() != Some(Prod::fixed32) {
            return Err(self.mistyped("a field of four bytes"));
        }
        let token = self.next("a field of four bytes")?;
        Ok(self.lexer().body(token).try_into().expect("four by the lexer"))
    }

    /// Takes a field of eight bytes and gives them.
    #[inline]
    pub fn fixed64(&mut self) -> Result<[u8; 8], Error> {
        if self.peek_field() != Some(Prod::fixed64) {
            return Err(self.mistyped("a field of eight bytes"));
        }
        let token = self.next("a field of eight bytes")?;
        Ok(self.lexer().body(token).try_into().expect("eight by the lexer"))
    }

    /// Whether the field ahead is bytes under a length: a string, a
    /// message, or numbers packed.
    #[inline]
    pub fn at_bytes(&self) -> bool {
        self.peek_field() == Some(Prod::len)
    }

    /// Takes a field of bytes under a length and gives them.
    #[inline]
    pub fn bytes(&mut self) -> Result<&'i [u8], Error> {
        if !self.at_bytes() {
            return Err(self.mistyped("a field of bytes under a length"));
        }
        let token = self.next("a field of bytes under a length")?;
        Ok(self.lexer().body(token))
    }

    /// [`Reader::bytes`] as text.
    #[inline]
    pub fn string(&mut self) -> Result<&'i str, Error> {
        let at = self.pos();
        std::str::from_utf8(self.bytes()?).map_err(|_| Error::syntax(at, "UTF-8 text", "bytes that are not UTF-8"))
    }

    /// Enters a field of bytes as the message it holds: its fields are
    /// the caller's to read, for as long as [`Reader::field`] gives
    /// one, and then [`Reader::end_message`].
    #[inline]
    pub fn begin_message(&mut self) -> Result<(), Error> {
        if !self.at_bytes() {
            return Err(self.mistyped("a message"));
        }
        self.lexer_mut().enter();
        Ok(())
    }

    /// Leaves the message entered, every field of it read.
    #[inline]
    pub fn end_message(&mut self) -> Result<(), Error> {
        match self.lexer_mut().leave() {
            true => Ok(()),
            false => Err(self.refused("a field")),
        }
    }

    /// Takes a group's start and gives its number; the fields in it
    /// are the caller's to read, and then [`Reader::end_group`].
    pub fn begin_group(&mut self) -> Result<u32, Error> {
        match self.peek().filter(|token| token.kind == K_Start) {
            Some(token) => {
                self.bump();
                Ok(number(self.lexer().bytes(token)).0)
            }
            None => Err(self.refused("a group's start")),
        }
    }

    /// Takes the end of the group that started under `started`.
    pub fn end_group(&mut self, started: u32) -> Result<(), Error> {
        let at = self.pos();
        match self.peek().filter(|token| token.kind == K_Stop) {
            Some(token) if number(self.lexer().bytes(token)).0 == started => {
                self.bump();
                Ok(())
            }
            Some(_) => Err(Error::syntax(at, "a group's end under the number of its start", "one under another")),
            None => Err(self.refused("a group's end")),
        }
    }

    /// Passes over the field ahead, whatever it is. A group is passed
    /// over whole, each end in it held to the number of its start.
    pub fn skip(&mut self) -> Result<(), Error> {
        if self.peek_field() != Some(Prod::group) {
            return self.skip_field();
        }
        let mut open: Vec<u32> = Vec::new();
        loop {
            let Some(token) = self.peek() else {
                return Err(self.refused("a group's end"));
            };
            let (at, found) = (self.pos(), number(self.lexer().bytes(token)).0);
            if token.kind == K_Start {
                let limit = self.lexer().max_depth();
                if self.lexer().depth().saturating_add(open.len()) >= limit {
                    return Err(Error::limit(at, "nesting of groups", limit));
                }
                open.push(found);
                self.bump();
            } else if token.kind != K_Stop {
                self.skip_field()?;
            } else if open.pop() != Some(found) {
                return Err(Error::syntax(at, "a group's end under the number of its start", "one under another"));
            } else {
                self.bump();
                if open.is_empty() {
                    return Ok(());
                }
            }
        }
    }
}
