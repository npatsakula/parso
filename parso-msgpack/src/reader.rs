//! [`Reader`]: the cursor a [`crate::ReadMsgpack`] reads from.
//!
//! It pulls tokens from the lexer one at a time and says what each is
//! by the grammar's production for it, so nothing here knows a tag.

use crate::grammar::msgpack::grammar::{self as g, Prod};
use crate::grammar::msgpack::token::{self, Scanner};
use crate::Error;
use parso_core::counted::Cursor;
use parso_core::source::{Kinds, TK_END};

/// One token and where it is.
#[derive(Clone, Copy, Debug)]
pub struct Token {
    /// The token's kind, one of the lexer's.
    pub kind: u8,
    pub start: usize,
    pub len: usize,
    /// The length of the tag and any count: what stands before the bytes.
    pub header: usize,
    /// The count the header held: bytes after it, or items.
    pub count: u64,
}

/// How a struct's fields stand in the input: by name or by place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Record {
    Map,
    Array,
}

/// A cursor over one MessagePack input.
///
/// A read by hand goes value by value: [`Reader::value`] for a type
/// that reads itself, or [`Reader::begin_array`] and
/// [`Reader::begin_map`], then values until [`Reader::at_end`], then
/// [`Reader::end`].
pub struct Reader<'i> {
    input: &'i [u8],
    cursor: Cursor<'i, Scanner>,
    peeked: Option<Token>,
    /// The lexer's error, kept for a caller that only saw a kind.
    failed: Option<Error>,
    skip_stack: Vec<u16>,
}

impl<'i> Reader<'i> {
    pub fn new(input: &'i [u8]) -> Reader<'i> {
        Reader { input, cursor: token::cursor(input), peeked: None, failed: None, skip_stack: Vec::new() }
    }

    /// Where the next token starts.
    pub fn pos(&self) -> usize {
        self.peeked.map_or(self.cursor.pos(), |t| t.start)
    }

    /// An error at the next token.
    pub fn error_here(&self, what: impl std::fmt::Display) -> Error {
        Error::at(self.pos(), what.to_string())
    }

    /// The next token without taking it, or `None` at the end of input.
    pub fn peek(&mut self) -> Result<Option<Token>, Error> {
        if self.peeked.is_none() {
            let Some(span) = self.cursor.next_token().map_err(Error::from_lex)? else {
                return Ok(None);
            };
            self.peeked = Some(Token {
                kind: span.kind as u8,
                start: span.start,
                len: span.len,
                header: self.cursor.header(),
                count: self.cursor.counted(),
            });
        }
        Ok(self.peeked)
    }

    /// Takes the next token of a value. The end of input is an error.
    pub fn next(&mut self) -> Result<Token, Error> {
        match self.peek()? {
            Some(token) => {
                self.peeked = None;
                Ok(token)
            }
            None => Err(Error::at(self.input.len(), "expected a value, found end of input")),
        }
    }

    /// Whether anything is left. For [`crate::read`], which wants one
    /// value and then nothing.
    pub fn is_done(&mut self) -> Result<bool, Error> {
        Ok(self.peek()?.is_none())
    }

    /// The production of `value` the next token begins, taken; `what`
    /// is said of a token that begins none, the end of a container.
    pub fn next_value(&mut self, what: &str) -> Result<(Prod, Token), Error> {
        let token = self.next()?;
        match g::choose_value(token.kind) {
            Some(prod) => Ok((prod, token)),
            None => Err(self.unexpected(token, what)),
        }
    }

    /// The production the next token begins, not taken: `None` at the
    /// end of a container or of the input.
    pub fn peek_value(&mut self) -> Result<Option<Prod>, Error> {
        Ok(self.peek()?.and_then(|token| g::choose_value(token.kind)))
    }

    /// `expected <what>, found <the token>`, at the token.
    pub fn unexpected(&self, token: Token, what: &str) -> Error {
        let found = match g::choose_value(token.kind) {
            None => "the end of a container".to_string(),
            Some(prod) => describe(prod).to_string(),
        };
        Error::at(token.start, format!("expected {what}, found {found}"))
    }

    /// A token's bytes after its header, the tag and any count: a
    /// string's text, an extension's type and data. Nothing for a token
    /// of fixed width, whose header is all of it; see [`Reader::after_tag`].
    pub fn body(&self, token: Token) -> &'i [u8] {
        &self.input[token.start + token.header..token.start + token.len]
    }

    /// A token's bytes after its tag, the first: a number's big-endian
    /// bytes, a fixed extension's type and data.
    pub fn after_tag(&self, token: Token) -> &'i [u8] {
        &self.bytes(token)[1..]
    }

    /// A token's whole bytes, tag included.
    pub fn bytes(&self, token: Token) -> &'i [u8] {
        &self.input[token.start..token.start + token.len]
    }

    /// Reads one value of `T`.
    pub fn value<T: crate::ReadMsgpack<'i>>(&mut self) -> Result<T, Error> {
        T::read(self)
    }

    /// Takes an array's opening and gives the number of its values.
    pub fn begin_array(&mut self) -> Result<usize, Error> {
        match self.next_value("an array")? {
            (Prod::array, token) => Ok(token.count as usize),
            (_, token) => Err(self.unexpected(token, "an array")),
        }
    }

    /// Takes a map's opening and gives the number of its pairs.
    pub fn begin_map(&mut self) -> Result<usize, Error> {
        match self.next_value("a map")? {
            (Prod::map, token) => Ok(token.count as usize / 2),
            (_, token) => Err(self.unexpected(token, "a map")),
        }
    }

    /// Takes the opening of a struct's fields, a map of them by name or
    /// an array of them in order, and says which.
    pub fn begin_record(&mut self) -> Result<Record, Error> {
        match self.next_value("a map or an array")? {
            (Prod::map, _) => Ok(Record::Map),
            (Prod::array, _) => Ok(Record::Array),
            (_, token) => Err(self.unexpected(token, "a map or an array")),
        }
    }

    /// Takes the name of an enum's variant and says whether a value
    /// follows it: a string alone is a variant that holds nothing, and a
    /// map of one pair is a name and what the variant holds, after which
    /// the caller takes the map's [`Reader::end`].
    pub fn begin_variant(&mut self) -> Result<(&'i str, bool), Error> {
        let at = self.pos();
        match self.peek_value()? {
            Some(Prod::map) => match self.begin_map()? {
                1 => Ok((self.value()?, true)),
                pairs => Err(Error::at(at, format!("expected a map of one pair, a variant, found one of {pairs}"))),
            },
            _ => Ok((self.value()?, false)),
        }
    }

    /// Whether the container being read has no more values.
    pub fn at_end(&mut self) -> Result<bool, Error> {
        Ok(matches!(self.peek()?, Some(token) if token.kind == token::K_End))
    }

    /// Takes the end of the container being read. A value still there
    /// is an error: the container is longer than what read it expects.
    pub fn end(&mut self, what: &str) -> Result<(), Error> {
        let token = self.next()?;
        if token.kind == token::K_End {
            return Ok(());
        }
        Err(Error::at(token.start, format!("{what} has more in it than was expected")))
    }

    /// How many values to make room for when a container says `count`:
    /// never more than the bytes left, each value being at least one.
    pub fn room_for(&self, count: usize) -> usize {
        count.min(self.input.len() - self.cursor.pos())
    }

    /// Skips one value by the grammar's recognizer for `value`, so what
    /// nobody reads is held to the same rules as what somebody does.
    pub fn skip_value(&mut self) -> Result<(), Error> {
        let mut stack = std::mem::take(&mut self.skip_stack);
        let skipped = g::skip_value(self, &mut stack);
        self.skip_stack = stack;
        match (skipped, self.failed.take()) {
            (Ok(()), None) => Ok(()),
            (_, Some(lexing)) => Err(lexing),
            (Err(_), None) => match self.peek()? {
                Some(token) => Err(self.unexpected(token, "a value")),
                None => Err(Error::at(self.input.len(), "expected a value, found end of input")),
            },
        }
    }
}

/// What an error calls a value by.
fn describe(prod: Prod) -> &'static str {
    match prod {
        Prod::nil => "nil",
        Prod::r#false | Prod::r#true => "a boolean",
        Prod::pos_fix | Prod::neg_fix | Prod::u8 | Prod::u16 | Prod::u32 | Prod::u64 => "an integer",
        Prod::i8 | Prod::i16 | Prod::i32 | Prod::i64 => "an integer",
        Prod::f32 | Prod::f64 => "a float",
        Prod::str => "a string",
        Prod::bin => "bytes",
        Prod::fix_ext | Prod::ext => "an extension",
        Prod::array => "an array",
        Prod::map => "a map",
        _ => "a value",
    }
}

/// The kinds alone, for the grammar's recognizers. A lexing error ends
/// them and is kept in the reader.
impl Kinds for Reader<'_> {
    #[inline]
    fn peek_kind(&mut self) -> u8 {
        match self.peek() {
            Ok(Some(token)) => token.kind,
            Ok(None) => TK_END,
            Err(e) => {
                self.failed.get_or_insert(e);
                TK_END
            }
        }
    }

    #[inline]
    fn advance(&mut self) {
        self.peeked = None;
    }
}
