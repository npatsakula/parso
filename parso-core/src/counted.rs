//! Tokens whose length is written in the input, and containers whose
//! item count is: `str16 <n> <n bytes>`, `array16 <n> <n values>`.
//!
//! A regular expression can't follow a length it has just read, and a
//! context-free grammar can't count to a number in a token. So both
//! stay as they are and the counting is done here, between them, the
//! way a moded lexer keeps a stack of modes:
//!
//! * a token is a **header**, a regular expression, and what follows
//!   it ([`Then`]): nothing, a number of bytes taken in one step, or a
//!   number of items;
//! * a token that opens items pushes a **frame**; every token read
//!   inside it counts one, a nested container counting when it closes;
//!   a full frame is popped and an **end** token of no bytes is
//!   emitted in its place.
//!
//! After that a counted container reads as a bracketed one, `Array
//! value* End`, and a grammar over these kinds is an ordinary one.
//!
//! A container may also say no count and be closed by a token of its
//! own, CBOR's break ([`Then::OPEN`], [`Then::CLOSE`]): its frame is
//! owed more items than any input has, and the closing token is the
//! end token, with bytes this once. It closes only such a frame; in a
//! counted one, or in none, it is an error.
//!
//! There is no whitespace and no separator, so the tokens must be a
//! prefix code: no header is the start of another. That is the one
//! construction check beyond non-emptiness, and it is what makes both
//! the lex and its reverse unique.
//!
//! This is the reference engine, on derivatives, as [`crate::lex::Lexer`]
//! is for separated tokens.

use std::fmt;

use crate::lex::{ByteLexer, ByteSet, Expected, LexError, Lexed, Lexer, Spanned, lang_empty};
use crate::read::Lookahead;
use crate::source::{Kinds, TK_END};
use crate::syntax::{Lexing, SyntaxError};
use crate::re::Probe;
use crate::re::Re;

/// Where in a header a count is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CountFrom {
    /// The header's first byte under this mask: `0x90 + n`.
    Tag(u8),
    /// The header's last 1, 2, 4 or 8 bytes, big-endian.
    Field(u8),
}

/// A count read from a header: the number written, times a constant,
/// plus a constant. A map of `n` pairs is `2 * n` items; an extension
/// of `n` bytes is `n + 1` with the byte of its type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Count {
    pub from: CountFrom,
    pub times: u8,
    pub plus: u8,
}

impl Count {
    pub const fn tag(mask: u8) -> Self {
        Count { from: CountFrom::Tag(mask), times: 1, plus: 0 }
    }

    pub const fn field(width: u8) -> Self {
        Count { from: CountFrom::Field(width), times: 1, plus: 0 }
    }

    pub const fn times(mut self, n: u8) -> Self {
        self.times = n;
        self
    }

    pub const fn plus(mut self, n: u8) -> Self {
        self.plus = n;
        self
    }

    /// The count a matched header holds. Wider than any field, so
    /// `times` and `plus` can't overflow it.
    #[inline]
    pub fn read(&self, header: &[u8]) -> u64 {
        let written = match self.from {
            CountFrom::Tag(mask) => u64::from(header[0] & mask),
            CountFrom::Field(width) => {
                let field = &header[header.len() - usize::from(width)..];
                // The widths formats have, each one load; any other by the byte.
                match *field {
                    [a] => u64::from(a),
                    [a, b] => u64::from(u16::from_be_bytes([a, b])),
                    [a, b, c, d] => u64::from(u32::from_be_bytes([a, b, c, d])),
                    // Eight bytes may say more than any input holds, which is
                    // all one: held under what `times` and `plus` could
                    // carry past a `u64`.
                    _ => field.iter().fold(0u64, |n, &b| n << 8 | u64::from(b)).min(u64::MAX >> 9),
                }
            }
        };
        written * u64::from(self.times) + u64::from(self.plus)
    }
}

/// What follows a header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Then {
    /// Nothing: the header is the token.
    Plain,
    /// That many bytes more, part of the token.
    Bytes(Count),
    /// That many items, then the end token.
    Items(Count),
}

impl Then {
    /// Items, as many as stand before a token that is [`Then::CLOSE`]:
    /// a container that says no count.
    ///
    /// Both are spelled as counts no form can have, one multiplied by
    /// zero, so that a lexer of counted containers alone, which is most
    /// of them, reads a token by the three cases above and no more.
    pub const OPEN: Then = Then::Items(Count { from: CountFrom::Tag(0), times: 0, plus: 0 });

    /// The end of the innermost container, which must be one that
    /// [`Then::OPEN`] opened: the end token, here with bytes of its own.
    /// The form's kind is the end token's.
    pub const CLOSE: Then = Then::Items(Count { from: CountFrom::Field(0), times: 0, plus: 0 });
}

/// One spelling of a token. A kind may have several: an array's count
/// in its tag, in two bytes or in four.
#[derive(Clone, Debug)]
pub struct Form {
    pub kind: usize,
    pub header: Re<u8>,
    pub then: Then,
}

/// Why a [`CountedLexer`] could not be constructed. Indices are forms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CountedCtorError {
    /// A header matches the empty string.
    Nullable(usize),
    /// Two forms share a header.
    Overlapping(usize, usize),
    /// A header of the first form is the start of a header of the
    /// second, so where the first token ends depends on what follows.
    NotPrefixFree(usize, usize),
    /// A count field is not 1, 2, 4 or 8 bytes, or a header can be
    /// shorter than its field.
    FieldOutsideHeader(usize),
    /// A count is multiplied by zero.
    ZeroTimes(usize),
    /// A form's kind is not below the number of kinds, or a closing
    /// form's is not the end token's.
    UnknownKind(usize),
    /// A form opens a container of no count and no form closes one.
    NothingCloses(usize),
}

impl fmt::Display for CountedCtorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Nullable(i) => write!(f, "the header of form {i} matches the empty string"),
            Self::Overlapping(i, j) => write!(f, "forms {i} and {j} share a header"),
            Self::NotPrefixFree(i, j) => {
                write!(f, "a header of form {i} is the start of a header of form {j}")
            }
            Self::FieldOutsideHeader(i) => {
                write!(f, "the count field of form {i} does not fit its header")
            }
            Self::ZeroTimes(i) => write!(f, "the count of form {i} is multiplied by zero"),
            Self::UnknownKind(i) => write!(f, "form {i} names a kind that does not exist"),
            Self::NothingCloses(i) => write!(f, "form {i} opens a container that no form closes"),
        }
    }
}

impl std::error::Error for CountedCtorError {}

/// Why lexing stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CountedError {
    /// No header matches here. The byte engine says which bytes could
    /// have gone on; the reference engine says only where.
    Stuck(LexError),
    /// The token at `offset` says more bytes follow than the input has.
    TruncatedBytes { offset: usize, missing: u64 },
    /// The container opened at `offset` says more items follow than
    /// the input has: an item is at least a byte.
    TruncatedItems { offset: usize, missing: u64 },
    /// The container opened at `offset` says no count, and the input
    /// ends before the token that closes it.
    Unclosed { offset: usize },
    /// The closing token at `offset` stands where the innermost
    /// container counts its items, or where none is open.
    StrayClose { offset: usize },
    /// The container at `offset` is nested deeper than the limit.
    TooDeep { offset: usize },
    /// The input is over four gigabytes, more than a span can say.
    TooLong,
}

impl CountedError {
    pub fn offset(&self) -> usize {
        match *self {
            Self::Stuck(LexError { offset, .. })
            | Self::TruncatedBytes { offset, .. }
            | Self::TruncatedItems { offset, .. }
            | Self::Unclosed { offset }
            | Self::StrayClose { offset }
            | Self::TooDeep { offset } => offset,
            Self::TooLong => 0,
        }
    }
}

impl CountedError {
    /// The message without its `syntax error at byte N: `.
    pub fn detail(&self) -> String {
        match self {
            Self::Stuck(error) => error.detail(),
            Self::TruncatedBytes { missing, .. } => {
                format!("the input ends {missing} bytes short of this token's length")
            }
            Self::TruncatedItems { missing, .. } => {
                format!("the input ends {missing} items short of this container's count")
            }
            Self::Unclosed { .. } => "the input ends before this container is closed".to_string(),
            Self::StrayClose { .. } => "closes nothing that is open".to_string(),
            Self::TooDeep { .. } => "nested too deep".to_string(),
            Self::TooLong => "the input is longer than four gigabytes".to_string(),
        }
    }
}

impl fmt::Display for CountedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "syntax error at byte {}: {}", self.offset(), self.detail())
    }
}

impl std::error::Error for CountedError {}

/// A lexer of count-prefixed tokens over bytes.
#[derive(Debug)]
pub struct CountedLexer {
    forms: Vec<Form>,
    kinds: usize,
}

impl CountedLexer {
    /// The nesting [`CountedLexer::lex`] allows.
    pub const DEFAULT_MAX_DEPTH: usize = 512;

    /// Constructs a lexer of `kinds` token kinds from their forms,
    /// checking that the headers are a prefix code and every count
    /// lies in its header.
    pub fn new(kinds: usize, forms: Vec<Form>) -> Result<Self, CountedCtorError> {
        for (i, form) in forms.iter().enumerate() {
            let closes = form.then == Then::CLOSE;
            if form.kind > kinds || closes != (form.kind == kinds) {
                return Err(CountedCtorError::UnknownKind(i));
            }
            if form.then == Then::OPEN && !forms.iter().any(|form| form.then == Then::CLOSE) {
                return Err(CountedCtorError::NothingCloses(i));
            }
            if matches!(form.then, Then::OPEN | Then::CLOSE) {
                continue;
            }
            if form.header.nullable() {
                return Err(CountedCtorError::Nullable(i));
            }
            let (Then::Bytes(count) | Then::Items(count)) = form.then else {
                continue;
            };
            if count.times == 0 {
                return Err(CountedCtorError::ZeroTimes(i));
            }
            if let CountFrom::Field(width) = count.from {
                let shorter = Re::any().repeat(0, usize::from(width).saturating_sub(1));
                if !matches!(width, 1 | 2 | 4 | 8)
                    || !lang_empty(&form.header.clone().inter(shorter))
                {
                    return Err(CountedCtorError::FieldOutsideHeader(i));
                }
            }
        }
        for (i, a) in forms.iter().enumerate() {
            for (j, b) in forms.iter().enumerate() {
                if i < j && !lang_empty(&a.header.clone().inter(b.header.clone())) {
                    return Err(CountedCtorError::Overlapping(i, j));
                }
                let longer = a.header.clone().concat(Re::any().plus());
                if !lang_empty(&longer.inter(b.header.clone())) {
                    return Err(CountedCtorError::NotPrefixFree(i, j));
                }
            }
        }
        Ok(CountedLexer { forms, kinds })
    }

    /// The forms, in order.
    pub fn forms(&self) -> &[Form] {
        &self.forms
    }

    /// The kind of the end token, one past the declared kinds.
    pub fn end_kind(&self) -> usize {
        self.kinds
    }

    /// Lexes the whole input. A container's end is a token of
    /// [`CountedLexer::end_kind`] and no bytes, where the container's
    /// last item stops.
    pub fn lex(&self, input: &[u8]) -> Result<Vec<Spanned>, CountedError> {
        self.lex_within(input, Self::DEFAULT_MAX_DEPTH)
    }

    /// [`CountedLexer::lex`] with its own limit on nesting.
    pub fn lex_within(
        &self,
        input: &[u8],
        max_depth: usize,
    ) -> Result<Vec<Spanned>, CountedError> {
        Cursor::new(self, input, max_depth).collect()
    }

    /// Compiles the headers to byte tables, for [`CountedEngine`].
    /// `None` if an automaton exceeds the state limit.
    pub fn compile(&self) -> Option<CountedEngine> {
        let headers = self.forms.iter().map(|form| form.header.clone()).collect();
        // No whitespace: the engine is asked for one token at a place.
        let headers = Lexer::new_unchecked(0, Re::Empty, headers).compile_bytes()?;
        Some(CountedEngine {
            headers,
            first: self.first_bytes().map(Box::new),
            forms: self.thens(),
            end: self.kinds,
        })
    }

    /// Kind and what follows, by form: the forms without their headers.
    pub fn thens(&self) -> Vec<(usize, Then)> {
        self.forms.iter().map(|form| (form.kind, form.then)).collect()
    }

    /// The headers as a table by first byte, if a first byte settles
    /// the form and the header's length, whatever the bytes after it:
    /// a tag, then a fixed number of bytes of any value. `None` if
    /// some first byte doesn't, `1 2` beside `1 3`.
    pub fn first_bytes(&self) -> Option<FirstBytes> {
        let mut table = [FirstByte::NONE; 256];
        for b in 0..=255u8 {
            let mut started = self.forms.iter().enumerate().filter_map(|(i, form)| {
                let rest = form.header.derive(&b);
                (!lang_empty(&rest)).then_some((i, rest))
            });
            let Some((form, rest)) = started.next() else { continue };
            if started.next().is_some() {
                return None;
            }
            // The shortest string of `rest`, by any one path; `rest`
            // must then be every string of that length.
            let mut more = 0usize;
            let mut at = rest.clone();
            while !at.nullable() {
                at = at.derive(&0);
                more += 1;
                if more > 254 || at == Re::Empty {
                    return None;
                }
            }
            let every = Re::any().repeat(more, more);
            let mut used = rest.leaves();
            used.extend(every.leaves());
            if !rest.equivalent_over(&every, u8::fresh_not_in(&used).as_ref()) {
                return None;
            }
            let form = &self.forms[form];
            table[usize::from(b)] =
                FirstByte { kind: u8::try_from(form.kind).ok()?, header: 1 + more as u8, then: form.then };
        }
        Some(table)
    }

    /// Prints tokens one after another, end tokens being no bytes.
    /// `None` unless the bytes lex back to these tokens, which is when
    /// every text is its kind's and every count is the number of items
    /// before its end.
    pub fn print(&self, tokens: &[Lexed<u8>]) -> Option<Vec<u8>> {
        let out: Vec<u8> = tokens.iter().flat_map(|(_, text)| text.iter().copied()).collect();
        let back = self.lex_within(&out, usize::MAX).ok()?;
        let same = back.len() == tokens.len()
            && back.iter().zip(tokens).all(|(span, (kind, text))| {
                span.kind == *kind && out[span.start..span.start + span.len] == text[..]
            });
        same.then_some(out)
    }
}

/// A [`CountedLexer`] with its headers found by table: the execution
/// tier, giving the reference's tokens and errors.
pub struct CountedEngine {
    headers: ByteLexer,
    /// The headers by first byte, where that settles them.
    first: Option<Box<FirstBytes>>,
    /// Kind and what follows, by form.
    forms: Vec<(usize, Then)>,
    end: usize,
}

/// What a first byte settles, in one row so that a token is one
/// lookup: the kind of the form it starts, the length of that form's
/// header, zero for a byte that starts none, and what follows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FirstByte {
    pub kind: u8,
    pub header: u8,
    pub then: Then,
}

impl FirstByte {
    /// A byte no token starts with.
    pub const NONE: FirstByte = FirstByte { kind: 0, header: 0, then: Then::Plain };
}

/// [`CountedLexer::first_bytes`]: a row a byte.
pub type FirstBytes = [FirstByte; 256];

/// The header at `input[at..]` by its first byte.
#[inline(always)]
fn header_by_first(
    first: &FirstBytes,
    input: &[u8],
    at: usize,
) -> Result<(usize, Then, usize), LexError> {
    let row = first[usize::from(input[at])];
    let len = usize::from(row.header);
    if len == 0 || input.len() - at < len {
        return Err(cut_or_unknown(first, input, at));
    }
    Ok((usize::from(row.kind), row.then, len))
}

/// A byte that starts nothing, or a header the input ends inside.
#[cold]
fn cut_or_unknown(first: &FirstBytes, input: &[u8], at: usize) -> LexError {
    if first[usize::from(input[at])].header != 0 {
        return LexError { offset: at, expected: Expected::Bytes(ByteSet::full()), found: None };
    }
    let mut starts = ByteSet::empty();
    for b in 0..=255u8 {
        if first[usize::from(b)].header != 0 {
            starts = starts.union(ByteSet::single(b));
        }
    }
    LexError { offset: at, expected: Expected::Bytes(starts), found: Some(input[at]) }
}

/// A counted lexer whose headers a first byte settles, as one table:
/// what `lexer!` emits for one, with nothing built at run time.
#[derive(Clone, Copy, Debug)]
pub struct Tabled {
    pub first: &'static FirstBytes,
    /// The kind of the end token.
    pub end: usize,
}

impl Tabled {
    /// Lexes the whole input, as [`CountedLexer::lex`] does.
    pub fn lex(&self, input: &[u8]) -> Result<Vec<Spanned>, CountedError> {
        self.cursor(input).collect()
    }

    /// The tokens one at a time.
    pub fn cursor<'a>(&'a self, input: &'a [u8]) -> Cursor<'a, Tabled> {
        Cursor::new(self, input, CountedLexer::DEFAULT_MAX_DEPTH)
    }
}

impl Headers for Tabled {
    fn end(&self) -> usize {
        self.end
    }

    #[inline(always)]
    fn header(&self, input: &[u8], at: usize) -> Result<(usize, Then, usize), LexError> {
        header_by_first(self.first, input, at)
    }
}

impl CountedEngine {
    /// The same lexer with every header found by the automaton, the
    /// tier a first byte doesn't settle: what the table is held to.
    pub fn by_automaton(mut self) -> Self {
        self.first = None;
        self
    }

    /// The kind of the end token.
    pub fn end_kind(&self) -> usize {
        self.end
    }

    /// Lexes the whole input, as [`CountedLexer::lex`] does.
    pub fn lex(&self, input: &[u8]) -> Result<Vec<Spanned>, CountedError> {
        self.cursor(input).collect()
    }

    /// The tokens one at a time, nothing kept but the open containers.
    pub fn cursor<'a>(&'a self, input: &'a [u8]) -> Cursor<'a, CountedEngine> {
        Cursor::new(self, input, CountedLexer::DEFAULT_MAX_DEPTH)
    }
}

/// Finds the header at a place: the one thing the two engines do
/// differently.
pub trait Headers {
    /// The kind of the end token.
    fn end(&self) -> usize;

    /// Kind, what follows and the header's length, for the form whose
    /// header starts `input[at..]`, which is not empty.
    fn header(&self, input: &[u8], at: usize) -> Result<(usize, Then, usize), LexError>;
}

impl Headers for CountedLexer {
    fn end(&self) -> usize {
        self.kinds
    }

    fn header(&self, input: &[u8], at: usize) -> Result<(usize, Then, usize), LexError> {
        self.forms
            .iter()
            .find_map(|form| {
                Some((form.kind, form.then, form.header.longest_prefix(&input[at..])?))
            })
            .ok_or(LexError::at(at))
    }
}

impl Headers for CountedEngine {
    fn end(&self) -> usize {
        self.end
    }

    #[inline]
    fn header(&self, input: &[u8], at: usize) -> Result<(usize, Then, usize), LexError> {
        if let Some(first) = &self.first {
            return header_by_first(first, input, at);
        }
        let (form, len) = self.headers.next_span_at(input, at)?.expect("not at the end");
        let (kind, then) = self.forms[form];
        Ok((kind, then, len))
    }
}

/// In a frame's place of opening: its end is waived, [`Cursor::waive_end`].
/// A place fits `u32`, so the bit is free.
const WAIVED: usize = 1 << (usize::BITS - 1);

/// What a container of no count is owed, [`Then::OPEN`]: more items
/// than any input has, as outside every container, so an item in it is
/// counted like any other and never fills it.
const UNCOUNTED: u64 = u64::MAX;

/// The most a container that counts is owed: a count is refused past
/// the bytes left. Above it a frame is one of no count.
const COUNTED_MOST: u64 = u64::MAX >> 1;

/// The tokens of an input, pulled. Holds the frames: for each open
/// container the items it is still owed and where it opened.
pub struct Cursor<'a, H> {
    headers: &'a H,
    input: &'a [u8],
    pos: usize,
    /// The innermost open container: the items it is still owed and
    /// where it opened. Outside every container, more items than any
    /// input has, so one test serves both.
    owed: u64,
    opened: usize,
    /// The same of each container around it, outermost first.
    frames: Vec<(u64, usize)>,
    /// Containers that have filled and whose end is yet to be handed out.
    ends: usize,
    /// Of the last token: its header's length and the count it held.
    header: usize,
    count: u64,
    max_depth: usize,
    failed: bool,
}

impl<'a, H: Headers> Cursor<'a, H> {
    pub fn new(headers: &'a H, input: &'a [u8], max_depth: usize) -> Self {
        Cursor {
            headers,
            input,
            pos: 0,
            owed: u64::MAX,
            opened: 0,
            frames: Vec::new(),
            ends: 0,
            header: 0,
            count: 0,
            max_depth,
            failed: false,
        }
    }

    /// Where the next token starts.
    #[inline]
    pub fn pos(&self) -> usize {
        self.pos
    }

    /// The length of the last token's header: what stands before the
    /// bytes it counted. Zero for an end.
    #[inline]
    pub fn header(&self) -> usize {
        self.header
    }

    /// The count the last token's header held, the bytes after it or
    /// the items it opened. Zero for a token that counts nothing, one
    /// that opens a container of no count among them.
    #[inline]
    pub fn counted(&self) -> u64 {
        self.count
    }

    /// How many containers are open.
    pub fn depth(&self) -> usize {
        self.frames.len()
    }

    /// Waives the end of the container the last token opened: no end
    /// token is handed out for it. For a reader that takes the count
    /// from the opening, [`Cursor::counted`], and reads that many
    /// items. The container is counted as before, so its depth, what
    /// it is to the one around it and every error are what they were.
    ///
    /// `false`, with nothing changed, where the last token opened
    /// nothing, where its end is waived already, and where it opened a
    /// container of no items: that one's end is the next token, for
    /// whoever would waive it to take.
    #[inline(always)]
    pub fn waive_end(&mut self) -> bool {
        // An opening and nothing after it: what it counted is all owed,
        // from where it stands. A token of bytes ends past its header.
        let opened_last = self.count != 0
            && self.owed == self.count
            && self.opened == self.pos - self.header;
        if opened_last {
            self.opened |= WAIVED;
        }
        opened_last
    }

    /// The next token, an end among them, or `None` after the last.
    /// Input that stops inside a container is an error at the
    /// innermost one open.
    #[inline]
    pub fn next_token(&mut self) -> Result<Option<Spanned>, CountedError> {
        if self.ends > 0 {
            self.ends -= 1;
            (self.header, self.count) = (0, 0);
            return Ok(Some(Spanned { kind: self.headers.end(), start: self.pos, len: 0 }));
        }
        let start = self.pos;
        if start == self.input.len() {
            return self.at_the_end();
        }
        let (kind, then, header) =
            self.headers.header(self.input, start).map_err(CountedError::Stuck)?;
        let left = (self.input.len() - start - header) as u64;
        let mut len = header;
        (self.header, self.count) = (header, 0);
        match then {
            Then::Plain => self.item_done(),
            Then::Bytes(count) => {
                let n = count.read(&self.input[start..start + header]);
                if n > left {
                    return Err(CountedError::TruncatedBytes { offset: start, missing: n - left });
                }
                self.count = n;
                len += n as usize;
                self.item_done();
            }
            Then::Items(count) => {
                let n = count.read(&self.input[start..start + header]);
                if n > left {
                    return Err(CountedError::TruncatedItems { offset: start, missing: n - left });
                }
                self.count = n;
                if n == 0 {
                    self.no_items(then, start)?;
                } else if self.frames.len() == self.max_depth {
                    return Err(CountedError::TooDeep { offset: start });
                } else {
                    self.frames.push((self.owed, self.opened));
                    (self.owed, self.opened) = (n, start);
                }
            }
        }
        self.pos = start + len;
        Ok(Some(Spanned { kind, start, len }))
    }

    /// A token at `start` that opens no items by a count: an empty
    /// container, or one of the two that are no count at all.
    fn no_items(&mut self, then: Then, start: usize) -> Result<(), CountedError> {
        match then {
            Then::OPEN => {
                if self.frames.len() == self.max_depth {
                    return Err(CountedError::TooDeep { offset: start });
                }
                self.frames.push((self.owed, self.opened));
                (self.owed, self.opened) = (UNCOUNTED, start);
            }
            Then::CLOSE => {
                if self.frames.is_empty() || self.owed <= COUNTED_MOST {
                    return Err(CountedError::StrayClose { offset: start });
                }
                (self.owed, self.opened) = self.frames.pop().expect("not empty");
                self.item_done();
            }
            _ => {
                self.ends += 1;
                self.item_done();
            }
        }
        Ok(())
    }

    #[cold]
    fn at_the_end(&self) -> Result<Option<Spanned>, CountedError> {
        if self.frames.is_empty() {
            return Ok(None);
        }
        if self.owed > COUNTED_MOST {
            return Err(CountedError::Unclosed { offset: self.opened & !WAIVED });
        }
        Err(CountedError::TruncatedItems { offset: self.opened & !WAIVED, missing: self.owed })
    }

    /// [`Cursor::next_token`] for the tokens there are most of, short
    /// enough to be inlined where a token is taken: an end already
    /// owed, a token that opens nothing, an empty container, and a
    /// container opened where the frames have room. The item may fill its container, not the
    /// one around that. `None`, with nothing changed, for any other,
    /// an error among them, which `next_token` then gives.
    #[inline(always)]
    pub fn next_plain(&mut self) -> Option<Spanned> {
        let start = self.pos;
        if self.ends > 0 {
            self.ends -= 1;
            (self.header, self.count) = (0, 0);
            return Some(Spanned { kind: self.headers.end(), start, len: 0 });
        }
        if start == self.input.len() {
            return None;
        }
        let (kind, then, header) = self.headers.header(self.input, start).ok()?;
        let left = (self.input.len() - start - header) as u64;
        let mut len = header;
        let (mut counted, mut ends) = (0, 0);
        match then {
            Then::Plain => {}
            Then::Bytes(count) => {
                counted = count.read(&self.input[start..start + header]);
                if counted > left {
                    return None;
                }
                len += counted as usize;
            }
            Then::Items(count) => {
                counted = count.read(&self.input[start..start + header]);
                if counted == 0 {
                    // A container of no count and what closes one are the rare ones.
                    if count.times == 0 {
                        return None;
                    }
                    // Open and full at once: an item like any other, its end owed.
                    ends = 1;
                } else {
                    let depth = self.frames.len();
                    if counted > left || depth == self.frames.capacity() || depth == self.max_depth {
                        return None;
                    }
                    self.frames.push((self.owed, self.opened));
                    (self.owed, self.opened) = (counted, start);
                    (self.header, self.count) = (header, counted);
                    self.pos = start + header;
                    return Some(Spanned { kind, start, len: header });
                }
            }
        }
        if self.owed == 1 {
            // The container fills: it is an item of the one around it.
            match self.frames.last() {
                Some(&(around, opened)) if around > 1 => {
                    ends += usize::from(self.opened & WAIVED == 0);
                    self.frames.pop();
                    (self.owed, self.opened) = (around, opened);
                }
                _ => return None,
            }
        }
        self.ends = ends;
        (self.header, self.count) = (header, counted);
        self.pos = start + len;
        self.owed -= 1;
        Some(Spanned { kind, start, len })
    }

    /// One item is complete; so is every container it was the last of.
    #[inline]
    fn item_done(&mut self) {
        self.owed -= 1;
        while self.owed == 0 {
            self.ends += usize::from(self.opened & WAIVED == 0);
            (self.owed, self.opened) = self.frames.pop().expect("a container that filled was open");
            self.owed -= 1;
        }
    }
}

impl<H: Headers> Iterator for Cursor<'_, H> {
    type Item = Result<Spanned, CountedError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.failed {
            return None;
        }
        if let Some(token) = self.next_plain() {
            return Some(Ok(token));
        }
        let token = self.next_token().transpose();
        self.failed = matches!(token, Some(Err(_)));
        token
    }
}

/// One token of a counted lexer and where it is. Sixteen bytes: every
/// place fits `u32`, input past four gigabytes being refused, and so
/// does a count, one the input can't hold being refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token {
    start: u32,
    len: u32,
    count: u32,
    header: u8,
    /// The token's kind, one of the lexer's; [`TK_END`] for none.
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

    /// How many bytes it is, header and all.
    #[inline]
    #[allow(clippy::len_without_is_empty)]
    pub fn len(self) -> usize {
        self.len as usize
    }

    /// The length of its header, the tag and any count: what stands
    /// before the bytes it counted.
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

/// A counted lexer with one token lexed ahead: what a reader stands
/// on, [`crate::read::Reader`]. A lexing error waits in it for whoever
/// asks for the token that was not lexed.
pub struct Ahead<'i, H> {
    input: &'i [u8],
    cursor: Cursor<'i, H>,
    ahead: Token,
    failed: Option<CountedError>,
}

impl<'i, H: Headers> Ahead<'i, H> {
    pub fn new(headers: &'i H, input: &'i [u8]) -> Self {
        let cursor = Cursor::new(headers, input, CountedLexer::DEFAULT_MAX_DEPTH);
        let mut ahead = Ahead { input, cursor, ahead: Token::none(0), failed: None };
        if input.len() > u32::MAX as usize {
            ahead.failed = Some(CountedError::TooLong);
        } else {
            ahead.bump_any();
        }
        ahead
    }

    /// The cursor's last token as it is kept here.
    #[inline(always)]
    fn lexed(&self, span: Spanned) -> Token {
        Token {
            start: span.start as u32,
            len: span.len as u32,
            count: self.cursor.counted() as u32,
            header: self.cursor.header() as u8,
            kind: span.kind as u8,
        }
    }

    /// What [`Lookahead::bump`] calls for the tokens
    /// [`Cursor::next_plain`] leaves, and for the end and every error.
    #[inline(never)]
    fn bump_any(&mut self) {
        match self.cursor.next_token() {
            Ok(Some(span)) => self.ahead = self.lexed(span),
            ended => {
                self.ahead = Token::none(self.cursor.pos());
                self.failed = ended.err();
            }
        }
    }

    /// A token's whole bytes, header included.
    #[inline]
    pub fn bytes(&self, token: Token) -> &'i [u8] {
        &self.input[token.start()..token.start() + token.len()]
    }

    /// A token's bytes after its header, the tag and any count: the
    /// bytes it counted. Nothing for a token of fixed width, whose
    /// header is all of it; see [`Ahead::after_tag`].
    #[inline]
    pub fn body(&self, token: Token) -> &'i [u8] {
        &self.input[token.start() + token.header()..token.start() + token.len()]
    }

    /// A token's bytes after its first, the tag.
    #[inline]
    pub fn after_tag(&self, token: Token) -> &'i [u8] {
        &self.bytes(token)[1..]
    }

    /// How many items to make room for when a container says `count`:
    /// never more than the bytes left, an item being at least one.
    #[inline]
    pub fn room_for(&self, count: usize) -> usize {
        count.min(self.input.len() - self.cursor.pos())
    }

    /// Takes the token ahead, which opens a container, and gives its
    /// count. No end is handed out for the container: whoever asked
    /// reads that many items, and the lexer counts them all the same,
    /// [`Cursor::waive_end`].
    ///
    /// Only for a token that opens counted items. Any other is taken as
    /// it is and the token after it too: a container of no count is
    /// read to its end token, there being no count to read it by.
    #[inline(always)]
    pub fn open(&mut self) -> usize {
        let count = self.ahead.count();
        if !self.cursor.waive_end() {
            // No items: the end is the next token.
            self.bump();
        }
        self.bump();
        count
    }
}

impl<H: Headers> Kinds for Ahead<'_, H> {
    #[inline(always)]
    fn peek_kind(&mut self) -> u8 {
        self.ahead.kind
    }

    /// A call, where [`Lookahead::bump`] is in line: a recognizer
    /// advances in hundreds of places, and a token's lexing in each
    /// is minutes of compiling for nothing a skip gains.
    #[inline(never)]
    fn advance(&mut self) {
        self.bump();
    }
}

impl<'i, H: Headers> Lookahead<'i> for Ahead<'i, H> {
    type Text = [u8];
    type Token = Token;

    #[inline(always)]
    fn token(&self) -> Token {
        self.ahead
    }

    #[inline(always)]
    fn kind(&self) -> u8 {
        self.ahead.kind
    }

    /// In place for the tokens there are most of, by one call for the rest.
    #[inline(always)]
    fn bump(&mut self) {
        match self.cursor.next_plain() {
            Some(span) => self.ahead = self.lexed(span),
            None if self.ahead.kind == TK_END => {}
            None => self.bump_any(),
        }
    }

    #[inline(always)]
    fn pos(&self) -> usize {
        self.ahead.start()
    }

    #[inline(always)]
    fn kind_of(token: Token) -> u8 {
        token.kind
    }

    #[inline(always)]
    fn start_of(token: Token) -> usize {
        token.start()
    }

    #[inline]
    fn text(&self, token: Token) -> &'i [u8] {
        self.bytes(token)
    }

    #[cold]
    fn failure(&self) -> Option<SyntaxError> {
        self.failed.clone().map(|lexing| lexing.into_syntax(self.input.len()))
    }

    /// Bytes are shown by what the grammar calls them.
    fn found(&self, _token: Token, words: &str) -> String {
        words.to_string()
    }
}
