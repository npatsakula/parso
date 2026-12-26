//! [`Reader`]: the cursor a [`crate::ReadMsgpack`] reads from.
//!
//! It pulls tokens from the lexer one at a time and says what each is
//! by the grammar's production for it, so nothing here knows a tag.

use crate::grammar::msgpack::grammar::{self as g, Prod};
use crate::grammar::msgpack::token::{self, Scanner};
use crate::Error;
use parso_core::counted::Cursor;
use parso_core::source::{Kinds, TK_END};

/// One token and where it is. Sixteen bytes: every place fits `u32`,
/// the lexer refusing input past four gigabytes, and so does a count,
/// the lexer refusing one the input can't hold.
#[derive(Clone, Copy, Debug)]
pub struct Token {
    start: u32,
    len: u32,
    count: u32,
    header: u8,
    /// The token's kind, one of the lexer's.
    pub kind: u8,
}

impl Token {
    fn none(at: usize) -> Token {
        Token { start: at as u32, len: 0, count: 0, header: 0, kind: TK_END }
    }

    /// Where the token starts.
    #[inline]
    pub fn start(self) -> usize {
        self.start as usize
    }

    /// How many bytes it is, the tag and all.
    #[inline]
    pub fn len(self) -> usize {
        self.len as usize
    }

    /// The length of the tag and any count: what stands before the bytes.
    #[inline]
    pub fn header(self) -> usize {
        usize::from(self.header)
    }

    /// The count the header held: bytes after it, or items.
    #[inline]
    pub fn count(self) -> usize {
        self.count as usize
    }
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
/// [`Reader::begin_map`], which give a count, and then that many
/// values or pairs. Nothing closes a container: its count does.
pub struct Reader<'i> {
    input: &'i [u8],
    cursor: Cursor<'i, Scanner>,
    /// The next token, lexed ahead. Its kind is [`TK_END`] past the
    /// last one and where the lexer failed.
    ahead: Token,
    /// The lexer's error, for whoever asks for the token it has not got.
    failed: Option<Error>,
    skip_stack: Vec<u16>,
}

impl<'i> Reader<'i> {
    pub fn new(input: &'i [u8]) -> Reader<'i> {
        let ahead = Token::none(0);
        let mut reader =
            Reader { input, cursor: token::cursor(input), ahead, failed: None, skip_stack: Vec::new() };
        reader.bump();
        reader
    }

    /// Lexes the token after the one ahead: in place for the tokens
    /// there are most of, by one call for the rest.
    #[inline(always)]
    fn bump(&mut self) {
        match self.cursor.next_plain() {
            Some(span) => self.ahead = self.token(span),
            None => self.bump_any(),
        }
    }

    #[inline(never)]
    fn bump_any(&mut self) {
        match self.cursor.next_token() {
            Ok(Some(span)) => self.ahead = self.token(span),
            ended => self.ended(ended.err()),
        }
    }

    /// The cursor's last token as the reader keeps one.
    #[inline(always)]
    fn token(&self, span: parso_core::lex::Spanned) -> Token {
        Token {
            start: span.start as u32,
            len: span.len as u32,
            count: self.cursor.counted() as u32,
            header: self.cursor.header() as u8,
            kind: span.kind as u8,
        }
    }

    #[cold]
    fn ended(&mut self, failed: Option<parso_core::counted::CountedError>) {
        self.ahead = Token::none(self.cursor.pos());
        self.failed = failed.map(Error::from_lex);
    }

    /// Why there is no token ahead.
    #[cold]
    fn no_token(&self) -> Error {
        match &self.failed {
            Some(lexing) => lexing.clone(),
            None => Error::at(self.input.len(), "expected a value, found end of input"),
        }
    }

    /// Where the next token starts.
    #[inline]
    pub fn pos(&self) -> usize {
        self.ahead.start()
    }

    /// An error at the next token.
    pub fn error_here(&self, what: impl std::fmt::Display) -> Error {
        Error::at(self.pos(), what.to_string())
    }

    /// The next token without taking it, or `None` at the end of input.
    #[inline]
    pub fn peek(&mut self) -> Result<Option<Token>, Error> {
        match (self.ahead.kind, &self.failed) {
            (TK_END, Some(lexing)) => Err(lexing.clone()),
            (TK_END, None) => Ok(None),
            _ => Ok(Some(self.ahead)),
        }
    }

    /// Takes the next token of a value. The end of input is an error.
    #[inline(always)]
    pub fn next(&mut self) -> Result<Token, Error> {
        let token = self.ahead;
        if token.kind == TK_END {
            return Err(self.no_token());
        }
        self.bump();
        Ok(token)
    }

    /// Whether anything is left. For [`crate::read`], which wants one
    /// value and then nothing.
    pub fn is_done(&mut self) -> Result<bool, Error> {
        Ok(self.peek()?.is_none())
    }

    /// The production of `value` the next token begins, taken; `what`
    /// is said of a token that begins none, the end of a container.
    #[inline(always)]
    pub fn next_value(&mut self, what: &str) -> Result<(Prod, Token), Error> {
        let token = self.next()?;
        match g::choose_value(token.kind) {
            Some(prod) => Ok((prod, token)),
            None => Err(self.unexpected(token, what)),
        }
    }

    /// The production the next token begins, not taken: `None` at the
    /// end of a container or of the input.
    #[inline]
    pub fn peek_value(&mut self) -> Result<Option<Prod>, Error> {
        match g::choose_value(self.ahead.kind) {
            None if self.failed.is_some() => Err(self.no_token()),
            prod => Ok(prod),
        }
    }

    /// `expected <what>, found <the token>`, at the token.
    #[cold]
    pub fn unexpected(&self, token: Token, what: &str) -> Error {
        let found = match g::choose_value(token.kind) {
            None => "the end of a container".to_string(),
            Some(prod) => describe(prod).to_string(),
        };
        Error::at(token.start(), format!("expected {what}, found {found}"))
    }

    /// A token's bytes after its header, the tag and any count: a
    /// string's text, an extension's type and data. Nothing for a token
    /// of fixed width, whose header is all of it; see [`Reader::after_tag`].
    #[inline]
    pub fn body(&self, token: Token) -> &'i [u8] {
        &self.input[token.start() + token.header()..token.start() + token.len()]
    }

    /// A token's bytes after its tag, the first: a number's big-endian
    /// bytes, a fixed extension's type and data.
    #[inline]
    pub fn after_tag(&self, token: Token) -> &'i [u8] {
        &self.bytes(token)[1..]
    }

    /// A token's whole bytes, tag included.
    #[inline]
    pub fn bytes(&self, token: Token) -> &'i [u8] {
        &self.input[token.start()..token.start() + token.len()]
    }

    /// Reads one value of `T`.
    #[inline]
    pub fn value<T: crate::ReadMsgpack<'i>>(&mut self) -> Result<T, Error> {
        T::read(self)
    }

    /// Takes the opening ahead, an array's or a map's, and gives its
    /// count. The lexer's end for it is waived: whoever asked reads
    /// that many items, and the lexer counts them all the same.
    #[inline(always)]
    fn open(&mut self) -> usize {
        let count = self.ahead.count();
        if !self.cursor.waive_end() {
            // No items: the end is the next token.
            self.bump();
        }
        self.bump();
        count
    }

    /// What stands where `what` was expected, as an error.
    #[cold]
    fn not(&mut self, what: &str) -> Error {
        match self.next() {
            Ok(token) => self.unexpected(token, what),
            Err(none) => none,
        }
    }

    /// Takes an array's opening and gives the number of its values,
    /// which the caller then reads, every one.
    #[inline]
    pub fn begin_array(&mut self) -> Result<usize, Error> {
        match g::choose_value(self.ahead.kind) {
            Some(Prod::array) => Ok(self.open()),
            _ => Err(self.not("an array")),
        }
    }

    /// Takes the opening of an array of exactly `len` values, a tuple.
    pub fn begin_array_of(&mut self, len: usize) -> Result<(), Error> {
        let at = self.pos();
        match self.begin_array()? {
            found if found == len => Ok(()),
            found => Err(Error::at(at, format!("expected an array of {len}, found one of {found}"))),
        }
    }

    /// Takes a map's opening and gives the number of its pairs, which
    /// the caller then reads, a key and a value each.
    #[inline]
    pub fn begin_map(&mut self) -> Result<usize, Error> {
        match g::choose_value(self.ahead.kind) {
            Some(Prod::map) => Ok(self.open() / 2),
            _ => Err(self.not("a map")),
        }
    }

    /// Takes a string and gives its bytes as they are, not held to
    /// UTF-8: a key, to be matched against names that are.
    #[inline]
    pub fn key(&mut self) -> Result<&'i [u8], Error> {
        match self.next_value("a string")? {
            (Prod::str, token) => Ok(self.body(token)),
            (_, token) => Err(self.unexpected(token, "a string")),
        }
    }

    /// Takes the opening of a struct's fields, a map of them by name or
    /// an array of them in order, and says which and how many: pairs
    /// or values, for the caller to read.
    #[inline]
    pub fn begin_record(&mut self) -> Result<(Record, usize), Error> {
        match g::choose_value(self.ahead.kind) {
            Some(Prod::map) => Ok((Record::Map, self.open() / 2)),
            Some(Prod::array) => Ok((Record::Array, self.open())),
            _ => Err(self.not("a map or an array")),
        }
    }

    /// Takes the name of an enum's variant and says whether a value
    /// follows it, for the caller to read: a string alone is a variant
    /// that holds nothing, and a map of one pair is a name and what
    /// the variant holds.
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
        match skipped {
            Ok(()) => Ok(()),
            Err(_) if self.ahead.kind == TK_END => Err(self.no_token()),
            Err(_) => Err(self.unexpected(self.ahead, "a value")),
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

/// The kinds alone, for the grammar's recognizers: the token ahead,
/// which is [`TK_END`] where there is none.
impl Kinds for Reader<'_> {
    #[inline]
    fn peek_kind(&mut self) -> u8 {
        self.ahead.kind
    }

    #[inline]
    fn advance(&mut self) {
        if self.ahead.kind != TK_END {
            self.bump();
        }
    }
}
