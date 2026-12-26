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

use crate::lex::{ByteSet, Expected, LexError, Lexed, Lexer, Spanned, lang_empty};
use crate::read::Lookahead;
use crate::source::{Kinds, TK_END};
use crate::error::Error;
use crate::syntax::Lexing;
use crate::re::{Lang, Probe};
use crate::re::Re;

/// Where in a header a count is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CountFrom {
    /// The header's first byte under this mask: `0x90 + n`.
    Tag(u8),
    /// The header's last 1 to 8 bytes, big-endian. Or, by
    /// [`CountFrom::little`] and [`CountFrom::VARINT`], a number that is
    /// no width: two more ways to write a count, spelled so that a
    /// lexer with neither reads a count by these two cases and no more.
    Field(u8),
}

/// A count's source, the two that are spelled as widths told apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Written {
    Tag(u8),
    Big(u8),
    Little(u8),
    Varint,
}

impl CountFrom {
    /// The header's last 1 to 8 bytes, little-endian.
    pub const fn little(width: u8) -> Self {
        CountFrom::Field(0x10 | width)
    }

    /// The varint the header ends with: seven bits a byte, the low
    /// ones first, every byte but the last with its high bit set.
    pub const VARINT: Self = CountFrom::Field(0x20);

    /// Which of the four it is.
    pub const fn written(self) -> Written {
        match self {
            CountFrom::Tag(mask) => Written::Tag(mask),
            CountFrom::Field(0x20) => Written::Varint,
            CountFrom::Field(how) if how >= 0x10 => Written::Little(how & 0x0F),
            CountFrom::Field(width) => Written::Big(width),
        }
    }
}

/// A count read from a header: the number written, times a constant,
/// plus a constant. A map of `n` pairs is `2 * n` items; an extension
/// of `n` bytes is `n + 1` with the byte of its type; a length that
/// counts the four bytes it is written in is `n - 4` after them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Count {
    pub from: CountFrom,
    pub times: u8,
    /// A byte, with `times`, so that a row of a table of headers stays
    /// eight: a wider one is a wider load a token.
    pub plus: i8,
}

/// The most a count is read as: more than any input holds, and under
/// what `times` and `plus` could carry past a `u64`.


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

    pub const fn little(width: u8) -> Self {
        Count { from: CountFrom::little(width), times: 1, plus: 0 }
    }

    pub const fn varint() -> Self {
        Count { from: CountFrom::VARINT, times: 1, plus: 0 }
    }

    pub const fn plus(mut self, n: i8) -> Self {
        self.plus = n;
        self
    }

    /// The count a matched header holds. Wider than any field, so
    /// `times` and `plus` can't overflow it; a count that `plus` takes
    /// below nothing is more than [`COUNTED_MOST`], which no input holds.
    #[inline]
    pub(crate) fn read(&self, header: &[u8]) -> u64 {
        let written = match self.from.written() {
            Written::Tag(_) | Written::Big(_) => return self.read_plain(header),
            Written::Little(width) => {
                let field = &header[header.len() - usize::from(width)..];
                match *field {
                    [a, b, c, d] => u64::from(u32::from_le_bytes([a, b, c, d])),
                    _ => field.iter().rfold(0u64, |n, &b| n << 8 | u64::from(b)).min(WRITTEN_MOST),
                }
            }
            Written::Varint => varint(header),
        };
        (written * u64::from(self.times)).wrapping_add(self.plus as i64 as u64)
    }

    /// [`Count::read`] of a lexer whose counts are all a tag's bits or a
    /// big-endian field, [`Headers::RICH`] not said: the two cases, and
    /// the code a token is read by is no longer for the rest.
    #[inline]
    pub(crate) fn read_plain(&self, header: &[u8]) -> u64 {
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
                    // all one.
                    _ => field.iter().fold(0u64, |n, &b| n << 8 | u64::from(b)).min(WRITTEN_MOST),
                }
            }
        };
        (written * u64::from(self.times)).wrapping_add(self.plus as i64 as u64)
    }
}

use vstd::prelude::*;

verus! {

const WRITTEN_MOST: u64 = 0x007F_FFFF_FFFF_FFFFu64;

/// The varint `header` ends with, read from its last byte back to the
/// byte before its first, which has no high bit, or to the header's start.
#[inline]
fn varint(header: &[u8]) -> (res: u64)
    requires
        header@.len() >= 1,
    ensures
        res <= WRITTEN_MOST,
    no_unwind
{
    let mut i = header.len() - 1;
    let mut n: u64 = header[i] as u64;
    while i > 0
        invariant
            0 <= i < header@.len(),
        decreases i,
    {
        i -= 1;
        let b = header[i];
        if b < 0x80 {
            break;
        }
        if n > WRITTEN_MOST >> 7 {
            return WRITTEN_MOST;
        }
        proof {
            assert((n << 7u64) | ((b & 0x7Fu8) as u64) <= u64::MAX) by (bit_vector)
                requires
                    n <= (WRITTEN_MOST >> 7u64);
        }
        n = (n << 7) | ((b & 0x7F) as u64);
    }
    if n < WRITTEN_MOST { n } else { WRITTEN_MOST }
}

} // verus!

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

    /// Tokens for `count` bytes, then the end token: a container that
    /// says how long it is and not how many things are in it. Spelled
    /// as the two above are, for the same reason; `count` is not
    /// multiplied, and is not the constant nothing.
    pub const fn extent(count: Count) -> Then {
        Then::Items(Count { times: 0, ..count })
    }

    /// The count of bytes, if this is [`Then::extent`].
    pub fn as_extent(self) -> Option<Count> {
        match self {
            Then::OPEN | Then::CLOSE => None,
            Then::Items(count) if count.times == 0 => Some(Count { times: 1, ..count }),
            _ => None,
        }
    }

    /// The Rust of this `Then` as a value, `core` the path of this
    /// crate: what a macro writes of the form it already checked, so
    /// that what it emits of what follows a header is this value and
    /// not the constructors said again per shape. A `Count` is written
    /// as it is, all its parts public.
    pub fn bake(&self, core: &str) -> String {
        // A count's parts are written with their suffixes, as the
        // literals of their types: what a table of them in a static
        // is held to.
        let written = |Count { from, times, plus }: &Count| {
            let from = match from {
                CountFrom::Tag(mask) => format!("{core}::counted::CountFrom::Tag({mask}u8)"),
                CountFrom::Field(width) => format!("{core}::counted::CountFrom::Field({width}u8)"),
            };
            format!("{core}::counted::Count {{ from: {from}, times: {times}u8, plus: {plus}i8 }}")
        };
        match *self {
            Then::OPEN => format!("{core}::counted::Then::OPEN"),
            Then::CLOSE => format!("{core}::counted::Then::CLOSE"),
            Then::Plain => format!("{core}::counted::Then::Plain"),
            Then::Bytes(count) => format!("{core}::counted::Then::Bytes({})", written(&count)),
            Then::Items(count) => format!("{core}::counted::Then::Items({})", written(&count)),
        }
    }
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
    /// A count field is not 1 to 8 bytes, or a header can be shorter
    /// than its field, or one read as a varint can end in a byte with
    /// its high bit set.
    FieldOutsideHeader(usize),
    /// A count is multiplied by zero.
    ZeroTimes(usize),
    /// A form's kind is not below the number of kinds, or a closing
    /// form's is not the end token's.
    UnknownKind(usize),
    /// A form opens a container of no count and no form closes one.
    NothingCloses(usize),
    /// The top form, [`CountedLexer::with_top`], is no container that
    /// says its length in bytes.
    TopIsNoContainer,
    /// More token kinds than fit in a byte below `TK_END` (`255`).
    TooManyKinds,
    /// The checks would do more than [`WORK_LIMIT`](crate::re::WORK_LIMIT):
    /// the headers' automata are too large.
    TooLarge,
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
            Self::TopIsNoContainer => write!(f, "the top form is no container that says its length in bytes"),
            Self::TooManyKinds => write!(f, "more than 254 token kinds cannot be represented without colliding with TK_END (255)"),
            Self::TooLarge => write!(f, "the headers' automata are past the checks' limit of work"),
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
    /// The token at `offset` runs past the end of the container it is
    /// in, one that says its length in bytes; or, a container that
    /// counts its items, it is owed more where that one ends.
    Overrun { offset: usize },
    /// The token at `offset` says a length less than the bytes that
    /// say it.
    TooShort { offset: usize },
    /// The container at `offset` is nested deeper than the limit.
    TooDeep { offset: usize, limit: usize },
    /// The token at `offset` has a header longer than [`HEADER_MOST`]
    /// bytes, more than a [`Token`] can say: a BSON name of 64 KiB.
    /// [`Ahead`]'s; a cursor's spans say any length.
    HeaderTooLong { offset: usize },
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
            | Self::Overrun { offset }
            | Self::TooShort { offset }
            | Self::HeaderTooLong { offset }
            | Self::TooDeep { offset, .. } => offset,
            Self::TooLong => 0,
        }
    }
}

/// `n` of `what`, the word plural but for one: `1 byte`, `2 bytes`.
pub(crate) fn count(n: u64, what: &str) -> String {
    if n == 1 { format!("1 {what}") } else { format!("{n} {what}s") }
}

impl CountedError {
    /// The message without its `syntax error at byte N: `.
    pub(crate) fn detail(&self) -> String {
        match self {
            Self::Stuck(error) => error.detail(),
            Self::TruncatedBytes { missing, .. } => {
                format!("the input ends {} short of this token's length", count(*missing, "byte"))
            }
            Self::TruncatedItems { missing, .. } => {
                format!("the input ends {} short of this container's count", count(*missing, "item"))
            }
            Self::Unclosed { .. } => "the input ends before this container is closed".to_string(),
            Self::StrayClose { .. } => "closes nothing that is open".to_string(),
            Self::Overrun { .. } => "runs past the end of the container it is in".to_string(),
            Self::TooShort { .. } => "says a length less than the bytes that say it".to_string(),
            Self::TooDeep { .. } => "nested too deep".to_string(),
            Self::HeaderTooLong { .. } => format!("a token's header is longer than {HEADER_MOST} bytes"),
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
    /// What stands outside every container, if not the forms.
    top: Option<Form>,
}

/// Whether a count's field can lie outside a string of `header`, its
/// automaton `lang` where it has one.
fn outside(header: &Re<u8>, lang: Option<&Lang<u8>>, count: Count) -> bool {
    let meets = |other: Re<u8>| match (lang, Lang::of(&other)) {
        (Some(x), Some(y)) => x.meets(&y, |p, q| x.accepts(p) && y.accepts(q)),
        _ => !lang_empty(&header.clone().inter(other)),
    };
    match count.from.written() {
        Written::Tag(_) => false,
        Written::Big(width) | Written::Little(width) => {
            !matches!(width, 1..=8) || meets(Re::any().repeat(0, usize::from(width).saturating_sub(1)))
        }
        Written::Varint => meets(Re::any().star().concat(Re::set(0x80..=0xFF))),
    }
}

impl CountedLexer {
    /// The nesting [`CountedLexer::lex`] allows.
    pub const DEFAULT_MAX_DEPTH: usize = 512;

    /// Constructs a lexer of `kinds` token kinds from their forms,
    /// checking that the headers are a prefix code and every count
    /// lies in its header.
    pub fn new(kinds: usize, forms: Vec<Form>) -> Result<Self, CountedCtorError> {
        crate::re::bounded(|| Self::checked(kinds, forms)).unwrap_or(Err(CountedCtorError::TooLarge))
    }

    fn checked(kinds: usize, forms: Vec<Form>) -> Result<Self, CountedCtorError> {
        if kinds >= 255 {
            return Err(CountedCtorError::TooManyKinds);
        }
        // The headers as automata, made once for the checks of each and
        // of every pair of them.
        let langs: Vec<Option<Lang<u8>>> = forms.iter().map(|form| Lang::of(&form.header)).collect();
        for (i, form) in forms.iter().enumerate() {
            let closes = form.then == Then::CLOSE;
            if form.kind > kinds || closes != (form.kind == kinds) {
                return Err(CountedCtorError::UnknownKind(i));
            }
            if form.then == Then::OPEN && !forms.iter().any(|form| form.then == Then::CLOSE) {
                return Err(CountedCtorError::NothingCloses(i));
            }
            if form.header.nullable() {
                return Err(CountedCtorError::Nullable(i));
            }
            if matches!(form.then, Then::OPEN | Then::CLOSE) {
                continue;
            }
            let (Then::Bytes(count) | Then::Items(count)) = form.then else {
                continue;
            };
            let count = form.then.as_extent().unwrap_or(count);
            if count.times == 0 {
                return Err(CountedCtorError::ZeroTimes(i));
            }
            if outside(&form.header, langs[i].as_ref(), count) {
                return Err(CountedCtorError::FieldOutsideHeader(i));
            }
        }
        for (i, a) in forms.iter().enumerate() {
            for (j, b) in forms.iter().enumerate() {
                let (overlap, extends) = match (&langs[i], &langs[j]) {
                    (Some(x), Some(y)) => (
                        i < j && x.meets(y, |p, q| x.accepts(p) && y.accepts(q)),
                        x.meets(y, |p, q| x.accepts(p) && y.goes_on(q)),
                    ),
                    _ => (
                        i < j && !lang_empty(&a.header.clone().inter(b.header.clone())),
                        !lang_empty(&a.header.clone().concat(Re::any().plus()).inter(b.header.clone())),
                    ),
                };
                if overlap {
                    return Err(CountedCtorError::Overlapping(i, j));
                }
                if extends {
                    return Err(CountedCtorError::NotPrefixFree(i, j));
                }
            }
        }
        Ok(CountedLexer { forms, kinds, top: None })
    }

    /// The same lexer with `top` what stands outside every container,
    /// and the forms what stands inside one: a format whose document is
    /// a length and then its elements, the length under no tag that
    /// would tell it from an element. `top` is a container that says
    /// its length in bytes, [`Then::extent`], and the input is such
    /// containers one after another.
    ///
    /// An error about `top` says the form one past the last.
    pub fn with_top(mut self, top: Form) -> Result<Self, CountedCtorError> {
        let i = self.forms.len();
        let Some(count) = top.then.as_extent() else {
            return Err(CountedCtorError::TopIsNoContainer);
        };
        if top.kind >= self.kinds {
            return Err(CountedCtorError::UnknownKind(i));
        }
        if top.header.nullable() {
            return Err(CountedCtorError::Nullable(i));
        }
        let longer = top.header.clone().concat(Re::any().plus());
        let checked = crate::re::bounded(|| {
            if outside(&top.header, None, count) {
                return Err(CountedCtorError::FieldOutsideHeader(i));
            }
            match lang_empty(&longer.inter(top.header.clone())) {
                true => Ok(()),
                false => Err(CountedCtorError::NotPrefixFree(i, i)),
            }
        });
        checked.unwrap_or(Err(CountedCtorError::TooLarge))?;
        self.top = Some(top);
        Ok(self)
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
    pub(crate) fn lex_within(
        &self,
        input: &[u8],
        max_depth: usize,
    ) -> Result<Vec<Spanned>, CountedError> {
        Cursor::new(self, input, max_depth).collect()
    }

    /// A bound on the length of a header, the top form's among them:
    /// `None` where one may be any length, [`Re::longest`].
    pub fn longest_header(&self) -> Option<usize> {
        self.forms.iter().chain(&self.top).try_fold(0, |n, form| Some(n.max(form.header.longest()?)))
    }

    /// The headers as their IR, for [`CountedEngine`]. `None` if an
    /// automaton exceeds the state limit.
    pub fn compile(&self) -> Option<CountedEngine> {
        let headers = self.headers_ir()?;
        let top = match &self.top {
            Some(top) => Some((self.top_ir()?, top.kind, top.then)),
            None => None,
        };
        Some(CountedEngine {
            headers,
            first: self.first_bytes().map(Box::new),
            forms: self.thens(),
            end: self.kinds,
            top,
        })
    }

    /// The headers as an IR, the form the kind: what `lexer!` prints as
    /// code where a first byte doesn't settle a header, and walks by its
    /// tables, the tokens' automata apart, where it is past the cap of
    /// states. `None` if a header has no automaton.
    ///
    /// Headers abut: the IR's whitespace is none.
    pub fn headers_ir(&self) -> Option<crate::ir::LexIr> {
        let headers = self.forms.iter().map(|form| form.header.clone()).collect();
        crate::ir::LexIr::of_raw(&Lexer::new_unchecked(0, Re::Empty, headers)).ok()
    }

    /// The top form's header as an IR, as [`CountedLexer::headers_ir`].
    pub fn top_ir(&self) -> Option<crate::ir::LexIr> {
        let top = self.top.as_ref()?;
        crate::ir::LexIr::of_raw(&Lexer::new_unchecked(0, Re::Empty, vec![top.header.clone()])).ok()
    }

    /// Kind and what follows, by form: the forms without their headers.
    pub(crate) fn thens(&self) -> Vec<(usize, Then)> {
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

/// A [`CountedLexer`] with its headers found by table or by their IR,
/// built while a program runs: [`ByIr`] with what it is made of owned.
pub struct CountedEngine {
    headers: crate::ir::LexIr,
    /// The headers by first byte, where that settles them.
    first: Option<Box<FirstBytes>>,
    /// Kind and what follows, by form.
    forms: Vec<(usize, Then)>,
    end: usize,
    /// The top form: its header, kind and what follows.
    top: Option<(crate::ir::LexIr, usize, Then)>,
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
    pub(crate) const NONE: FirstByte = FirstByte { kind: 0, header: 0, then: Then::Plain };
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
///
/// `RICH` is [`Headers::RICH`], which `lexer!` says of the lexer.
#[derive(Clone, Copy, Debug)]
pub struct Tabled<const RICH: bool = false> {
    pub first: &'static FirstBytes,
    /// The kind of the end token.
    pub end: usize,
}

impl<const RICH: bool> Tabled<RICH> {
    /// Lexes the whole input, as [`CountedLexer::lex`] does.
    pub fn lex(&self, input: &[u8]) -> Result<Vec<Spanned>, CountedError> {
        self.cursor(input).collect()
    }

    /// The tokens one at a time.
    pub(crate) fn cursor<'a>(&'a self, input: &'a [u8]) -> Cursor<'a, Self> {
        Cursor::new(self, input, CountedLexer::DEFAULT_MAX_DEPTH)
    }
}

impl<const RICH: bool> Headers for Tabled<RICH> {
    const RICH: bool = RICH;
    const LONG: bool = false;

    fn end(&self) -> usize {
        self.end
    }

    #[inline(always)]
    fn header(&self, input: &[u8], at: usize) -> Result<(usize, Then, usize), LexError> {
        header_by_first(self.first, input, at)
    }

    #[inline(always)]
    fn header_opt(&self, input: &[u8], at: usize) -> Option<(usize, Then, usize)> {
        let row = self.first[usize::from(input[at])];
        let len = usize::from(row.header);
        if len == 0 || input.len() - at < len {
            return None;
        }
        Some((usize::from(row.kind), row.then, len))
    }
}

/// A counted lexer whose headers are found by their IR, a constant:
/// what `lexer!` emits where the headers' automaton is past the tables
/// it writes out, with nothing built at run time.
#[derive(Clone, Copy, Debug)]
pub struct ByIr {
    pub headers: &'static crate::ir::LexIr,
    /// Kind and what follows, by form.
    pub forms: &'static [(usize, Then)],
    /// The kind of the end token.
    pub end: usize,
    /// The top form: its header, kind and what follows.
    pub top: Option<(&'static crate::ir::LexIr, usize, Then)>,
}

/// The header at `input[at..]` by the headers' IR, the form its kind.
#[inline]
fn header_by_ir(headers: &crate::ir::LexIr, forms: &[(usize, Then)], input: &[u8], at: usize) -> Result<(usize, Then, usize), LexError> {
    let (form, len) = headers.next_span_at(input, at, None)?.expect("not at the end");
    let (kind, then) = forms[form];
    Ok((kind, then, len))
}

/// The top form's header at `input[at..]` by its IR.
fn top_by_ir(header: &crate::ir::LexIr, kind: usize, then: Then, input: &[u8], at: usize) -> Result<(usize, Then, usize), LexError> {
    header.next_span_at(input, at, None).map(|found| {
        let (_, len) = found.expect("not at the end");
        (kind, then, len)
    })
}

impl Headers for ByIr {
    const RICH: bool = true;

    fn end(&self) -> usize {
        self.end
    }

    #[inline]
    fn header(&self, input: &[u8], at: usize) -> Result<(usize, Then, usize), LexError> {
        header_by_ir(self.headers, self.forms, input, at)
    }

    fn top(&self, input: &[u8], at: usize) -> Option<Result<(usize, Then, usize), LexError>> {
        let (header, kind, then) = self.top?;
        Some(top_by_ir(header, kind, then, input, at))
    }
}

impl CountedEngine {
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
    /// Whether some form is a container that says its length in bytes,
    /// [`Then::extent`], or reads a count from a little-endian field or
    /// a varint, [`CountFrom::little`], [`CountFrom::VARINT`]. A lexer
    /// that says `false` and has one reads it wrong; one that says
    /// `true` and has none is slower for nothing.
    const RICH: bool;

    /// Whether a header can be longer than [`HEADER_MOST`], so that
    /// [`Ahead`] checks each: `false` only where a table of one byte's
    /// rows says every header's length.
    const LONG: bool = true;

    /// The kind of the end token.
    fn end(&self) -> usize;

    /// The count a header holds.
    #[inline(always)]
    fn count(count: Count, header: &[u8]) -> u64 {
        if Self::RICH { count.read(header) } else { count.read_plain(header) }
    }

    /// Kind, what follows and the header's length, for the form whose
    /// header starts `input[at..]`, which is not empty.
    fn header(&self, input: &[u8], at: usize) -> Result<(usize, Then, usize), LexError>;

    /// Like [`Headers::header`], returning `None` on failure without
    /// constructing a [`LexError`].
    #[inline(always)]
    fn header_opt(&self, input: &[u8], at: usize) -> Option<(usize, Then, usize)> {
        self.header(input, at).ok()
    }

    /// The same for the top form, [`CountedLexer::with_top`]: `None`
    /// for a lexer that has none, whose forms stand at the top too.
    fn top(&self, _input: &[u8], _at: usize) -> Option<Result<(usize, Then, usize), LexError>> {
        None
    }
}

impl Headers for CountedLexer {
    const RICH: bool = true;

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

    fn top(&self, input: &[u8], at: usize) -> Option<Result<(usize, Then, usize), LexError>> {
        let top = self.top.as_ref()?;
        Some(match top.header.longest_prefix(&input[at..]) {
            Some(len) => Ok((top.kind, top.then, len)),
            None => Err(LexError::at(at)),
        })
    }
}

impl Headers for CountedEngine {
    const RICH: bool = true;

    fn end(&self) -> usize {
        self.end
    }

    #[inline]
    fn header(&self, input: &[u8], at: usize) -> Result<(usize, Then, usize), LexError> {
        match &self.first {
            Some(first) => header_by_first(first, input, at),
            None => header_by_ir(&self.headers, &self.forms, input, at),
        }
    }

    fn top(&self, input: &[u8], at: usize) -> Option<Result<(usize, Then, usize), LexError>> {
        let (header, kind, then) = self.top.as_ref()?;
        Some(top_by_ir(header, *kind, *then, input, at))
    }
}

/// In a frame's place of opening: its end is waived, [`Cursor::waive_end`].
/// A place fits `u32`, so the bit is free.
const WAIVED: usize = 1 << (usize::BITS - 1);

/// In a frame's place of opening: the container says its length in
/// bytes, [`Then::Extent`], and closes where they stop.
const EXTENT: usize = 1 << (usize::BITS - 2);

/// A frame's place of opening without the two bits above.
const PLACE: usize = EXTENT - 1;

/// What a container of no count is owed, [`Then::OPEN`]: more items
/// than any input has, as outside every container, so an item in it is
/// counted like any other and never fills it.
const UNCOUNTED: u64 = u64::MAX;

/// The most a container that counts is owed: a count is refused past
/// the bytes left. Above it a frame is one of no count.
const COUNTED_MOST: u64 = u64::MAX >> 1;

/// The most bytes [`Ahead::room_for`] makes room for at once.
pub const ROOM: usize = 4 << 20;

/// The longest header a token may have: what [`Token::header`] holds.
pub const HEADER_MOST: usize = u16::MAX as usize;

/// The tokens of an input, pulled. Holds the frames: for each open
/// container the items it is still owed and where it opened.
#[derive(Clone)]
pub struct Cursor<'a, H> {
    headers: &'a H,
    /// The input up to where the innermost container that says its
    /// length in bytes stops, all of it outside every such one: no
    /// token is looked for or let run past it, so such a container
    /// costs the reading of a token nothing.
    input: &'a [u8],
    /// All of it.
    whole: &'a [u8],
    /// Where `input` stopped before each such container that is open.
    limits: Vec<usize>,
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
        // Under a top form the top level holds nothing of the forms': it
        // is a container of no bytes, and stopping at it is the one test
        // there was, so the top form costs the reading of a token nothing.
        let topped = !input.is_empty() && headers.top(input, 0).is_some();
        Cursor {
            headers,
            input: if topped { &input[..0] } else { input },
            whole: input,
            limits: Vec::new(),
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
    pub(crate) fn header(&self) -> usize {
        self.header
    }

    /// The count the last token's header held, the bytes after it or
    /// the items it opened. Zero for a token that counts nothing, one
    /// that opens a container of no count among them.
    #[inline]
    pub fn counted(&self) -> u64 {
        self.count
    }

    /// Containers nest as deep as `max` from here on: one opened past it
    /// is [`CountedError::TooDeep`].
    pub fn set_max_depth(&mut self, max: usize) {
        self.max_depth = max;
    }

    /// Returns the whole underlying input slice.
    #[inline]
    pub fn whole(&self) -> &'a [u8] {
        self.whole
    }

    /// Creates a lightweight cursor over `whole[..end]` starting at `start`
    /// with empty frame/limit stacks and `max_depth`.
    #[inline]
    pub fn slice_at(headers: &'a H, whole: &'a [u8], start: usize, end: usize, max_depth: usize) -> Self {
        let clamped_end = end.min(whole.len());
        let clamped_start = start.min(clamped_end);
        let slice = &whole[..clamped_end];
        Cursor {
            headers,
            input: slice,
            whole: slice,
            limits: Vec::new(),
            pos: clamped_start,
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

    /// If the last lexed token opened a counted-items container (`items(n)`),
    /// returns `n`; otherwise `0` (rejects `extent(n)`, `items(..)`, `bytes(n)`,
    /// and plain tokens).
    #[inline(always)]
    pub(crate) fn opened_item_count(&self) -> usize {
        if self.count != 0
            && self.owed == self.count
            && self.opened == self.pos - self.header
        {
            self.count as usize
        } else {
            0
        }
    }

    /// Enters the last token, one of bytes: the cursor goes back to
    /// where its bytes start and they are the input, with its end
    /// where they stop, until [`Cursor::leave`]. For a format in which
    /// what a string of bytes holds is known to its reader and not
    /// said in its header, a protobuf field that is a message.
    ///
    /// The token is one of bytes, [`Then::Bytes`], and not the last
    /// item of a container that counts its items, whose end is owed
    /// then and comes first.
    pub fn enter(&mut self) -> Result<(), CountedError> {
        debug_assert!(self.ends == 0, "the token filled a container that counts");
        let bytes = self.count as usize;
        let start = self.pos - bytes - self.header;
        if self.frames.len() >= self.max_depth {
            return Err(CountedError::TooDeep { offset: start, limit: self.max_depth });
        }
        self.frames.push((self.owed, self.opened));
        self.limits.push(self.input.len());
        // A container of bytes with no end to hand out: the token was
        // an item where it stood, and is counted.
        (self.owed, self.opened) = (UNCOUNTED, start | EXTENT | WAIVED);
        self.input = &self.input[..self.pos];
        self.pos -= bytes;
        Ok(())
    }

    /// Whether the cursor is at the end of bytes entered, with nothing
    /// in them open: where [`Cursor::next_token`] gives `None` and
    /// [`Cursor::leave`] leaves.
    #[inline]
    pub(crate) fn at_entered_end(&self) -> bool {
        self.opened & (EXTENT | WAIVED) == EXTENT | WAIVED && self.pos == self.input.len() && self.ends == 0
    }

    /// Passes over what is left of an open container that says its
    /// length in bytes, the one `depth` containers deep ([`Cursor::depth`]
    /// once it opened): every container opened in it since is closed
    /// unread, and the cursor stands `keep` bytes short of where its
    /// bytes stop, the next token looked for there — a format's closing
    /// byte, where it has one. Nothing between is lexed. For a reader
    /// that has what it wants of a container: a projection.
    ///
    /// `false`, with nothing changed, where that container is not open,
    /// or it or one opened in it since does not say its length in bytes
    /// or is bytes entered, or an end is owed, or the cursor is past
    /// that point already.
    pub fn pass_rest(&mut self, depth: usize, keep: usize) -> bool {
        let open = self.frames.len();
        if depth == 0 || depth > open || self.ends != 0 {
            return false;
        }
        // The innermost container's frame is the cursor's own; the k-th's,
        // under it, is `frames[k]`, which is where the (k+1)-th pushed it.
        let opened = |k: usize| if k == open { self.opened } else { self.frames[k].1 };
        if (depth..=open).any(|k| opened(k) & (EXTENT | WAIVED) != EXTENT) {
            return false;
        }
        // Each container closed pushed where the input stopped before it.
        let closed = open - depth;
        let end = if closed == 0 { self.input.len() } else { self.limits[self.limits.len() - closed] };
        let Some(to) = end.checked_sub(keep).filter(|&to| to >= self.pos) else {
            return false;
        };
        for _ in 0..closed {
            let limit = self.limits.pop().expect("a container of bytes kept where the input stopped");
            self.input = &self.whole[..limit];
            (self.owed, self.opened) = self.frames.pop().expect("not empty");
        }
        self.pos = to;
        (self.header, self.count) = (0, 0);
        self.failed = false;
        true
    }

    /// Leaves the bytes entered, read to their end: the input is what
    /// it was, from where they stop. `false`, with nothing changed,
    /// where bytes of them are left, or a container in them is open,
    /// or none were entered.
    pub fn leave(&mut self) -> bool {
        if !self.at_entered_end() {
            return false;
        }
        let limit = self.limits.pop().expect("a container of bytes kept where the input stopped");
        self.input = &self.whole[..limit];
        (self.owed, self.opened) = self.frames.pop().expect("not empty");
        true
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
        let (kind, then, header) = match self.headers.header(self.input, start) {
            Ok(found) => found,
            Err(stuck) => return Err(self.cut(stuck)),
        };
        let left = (self.input.len() - start - header) as u64;
        let mut len = header;
        (self.header, self.count) = (header, 0);
        match then {
            Then::Plain => self.item_done(),
            Then::Bytes(count) => {
                let n = H::count(count, &self.input[start..start + header]);
                if n > left {
                    return Err(self.short(start, n - left, false));
                }
                self.count = n;
                len += n as usize;
                self.item_done();
            }
            Then::Items(_) if H::RICH && then.as_extent().is_some() => {
                let count = then.as_extent().expect("just asked");
                let n = count.read(&self.input[start..start + header]);
                if n > left {
                    return Err(self.short(start, n - left, false));
                }
                if self.frames.len() >= self.max_depth {
                    return Err(CountedError::TooDeep { offset: start, limit: self.max_depth });
                }
                self.count = n;
                self.frames.push((self.owed, self.opened));
                self.limits.push(self.input.len());
                (self.owed, self.opened) = (UNCOUNTED, start | EXTENT);
                self.input = &self.input[..start + header + n as usize];
            }
            Then::Items(count) => {
                let n = H::count(count, &self.input[start..start + header]);
                if n > left {
                    return Err(self.short(start, n - left, true));
                }
                self.count = n;
                if n == 0 {
                    self.no_items(then, start)?;
                } else if self.frames.len() >= self.max_depth {
                    return Err(CountedError::TooDeep { offset: start, limit: self.max_depth });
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
                if self.frames.len() >= self.max_depth {
                    return Err(CountedError::TooDeep { offset: start, limit: self.max_depth });
                }
                self.frames.push((self.owed, self.opened));
                (self.owed, self.opened) = (UNCOUNTED, start);
            }
            Then::CLOSE => {
                if self.frames.is_empty() || self.owed <= COUNTED_MOST || self.opened & EXTENT != 0 {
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

    /// Where `input` stops: the end of everything, or of the innermost
    /// container that says its length in bytes, which closes here if
    /// nothing in it is still open.
    #[cold]
    fn at_the_end(&mut self) -> Result<Option<Spanned>, CountedError> {
        if self.frames.is_empty() {
            let start = self.pos;
            if start == self.whole.len() {
                return Ok(None);
            }
            // Short of the end with nothing open: the top form is next.
            let (kind, then, header) = match self.headers.top(self.whole, start).expect("only a top form stops short") {
                Ok(found) => found,
                Err(stuck) => return Err(CountedError::Stuck(stuck)),
            };
            let count = then.as_extent().expect("a top form is a container of bytes");
            let n = count.read(&self.whole[start..start + header]);
            let left = (self.whole.len() - start - header) as u64;
            if n > left {
                return Err(match n > COUNTED_MOST {
                    true => CountedError::TooShort { offset: start },
                    false => CountedError::TruncatedBytes { offset: start, missing: n - left },
                });
            }
            if self.max_depth == 0 {
                return Err(CountedError::TooDeep { offset: start, limit: self.max_depth });
            }
            (self.header, self.count) = (header, n);
            self.frames.push((self.owed, self.opened));
            self.limits.push(start);
            (self.owed, self.opened) = (UNCOUNTED, start | EXTENT);
            self.input = &self.whole[..start + header + n as usize];
            self.pos = start + header;
            return Ok(Some(Spanned { kind, start, len: header }));
        }
        // Bytes a reader entered end as the input does, until it leaves.
        if self.opened & (EXTENT | WAIVED) == EXTENT | WAIVED {
            return Ok(None);
        }
        if self.opened & EXTENT != 0 {
            let limit = self.limits.pop().expect("a container of bytes kept where the input stopped");
            // The top form's own stops here, where the next one starts.
            self.input = &self.whole[..limit.max(self.pos)];
            (self.owed, self.opened) = self.frames.pop().expect("not empty");
            self.item_done();
            (self.header, self.count) = (0, 0);
            return Ok(Some(Spanned { kind: self.headers.end(), start: self.pos, len: 0 }));
        }
        let offset = self.opened & PLACE;
        if self.input.len() < self.whole.len() {
            return Err(CountedError::Overrun { offset });
        }
        if self.owed > COUNTED_MOST {
            return Err(CountedError::Unclosed { offset });
        }
        Err(CountedError::TruncatedItems { offset, missing: self.owed })
    }

    /// A count at `start` that what is left can't hold, by `missing`.
    #[cold]
    fn short(&self, start: usize, missing: u64, items: bool) -> CountedError {
        if missing > COUNTED_MOST {
            return CountedError::TooShort { offset: start };
        }
        if self.input.len() < self.whole.len() {
            return CountedError::Overrun { offset: start };
        }
        match items {
            true => CountedError::TruncatedItems { offset: start, missing },
            false => CountedError::TruncatedBytes { offset: start, missing },
        }
    }

    /// No header where one is looked for: one that the end of a
    /// container of bytes cuts short runs past it.
    #[cold]
    fn cut(&self, stuck: LexError) -> CountedError {
        if self.input.len() < self.whole.len() && self.headers.header(self.whole, self.pos).is_ok() {
            return CountedError::Overrun { offset: self.pos };
        }
        CountedError::Stuck(stuck)
    }

    /// [`Cursor::next_token`] for the tokens there are most of, short
    /// enough to be inlined where a token is taken: an end already
    /// owed, a token that opens nothing, an empty container, and a
    /// container opened where the frames have room. The item may fill its container, not the
    /// one around that. `None`, with nothing changed, for any other,
    /// an error among them, which `next_token` then gives.
    #[inline]
    pub fn next_plain(&mut self) -> Option<Spanned> {
        let start = self.pos;
        if self.ends > 0 {
            self.ends -= 1;
            (self.header, self.count) = (0, 0);
            return Some(Spanned { kind: self.headers.end(), start, len: 0 });
        }
        if start >= self.input.len() {
            return None;
        }
        let (kind, then, header) = self.headers.header_opt(self.input, start)?;

        let mut len = header;
        let (mut counted, mut ends) = (0, 0);
        match then {
            Then::Plain => {}
            Then::Bytes(count) => {
                let left = (self.input.len() - start - header) as u64;
                counted = H::count(count, &self.input[start..start + header]);
                if counted > left {
                    return None;
                }
                len += counted as usize;
            }
            // A container of bytes is opened where the errors are.
            Then::Items(count) if H::RICH && count.times == 0 => return None,
            Then::Items(count) => {
                let left = (self.input.len() - start - header) as u64;
                counted = H::count(count, &self.input[start..start + header]);
                if counted == 0 {
                    // A container of no count and what closes one are the rare ones.
                    if count.times == 0 {
                        return None;
                    }
                    // Open and full at once: an item like any other, its end owed.
                    ends = 1;
                } else {
                    let depth = self.frames.len();
                    if counted > left || depth == self.frames.capacity() || depth >= self.max_depth {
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
            // The container fills (possibly closing outer containers with it).
            let mut owed = 0u64;
            while owed == 0 {
                ends += usize::from(self.opened & WAIVED == 0);
                let (around, opened) = self.frames.pop().expect("a container that filled was open");
                self.opened = opened;
                owed = around - 1;
            }
            self.owed = owed;
        } else {
            self.owed -= 1;
        }
        self.ends = ends;
        (self.header, self.count) = (header, counted);
        self.pos = start + len;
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

/// Where a [`Cursor`] stood, its input let go: what [`Walk`] keeps
/// between two reads of a source.
#[derive(Clone, Debug)]
struct Place {
    pos: usize,
    owed: u64,
    opened: usize,
    frames: Vec<(u64, usize)>,
    limits: Vec<usize>,
    ends: usize,
    /// Where the input stopped short of all of it: inside a container
    /// of bytes, or before a top form.
    stop: Option<usize>,
}

impl<'a, H: Headers> Cursor<'a, H> {
    fn park(self) -> Place {
        let stop = (self.input.len() < self.whole.len() || !self.limits.is_empty()).then_some(self.input.len());
        let Cursor { pos, owed, opened, frames, limits, ends, .. } = self;
        Place { pos, owed, opened, frames, limits, ends, stop }
    }

    /// The cursor at `place` over `whole`, the bytes it stood on and
    /// more after them.
    fn resume(headers: &'a H, whole: &'a [u8], place: Place, max_depth: usize) -> Self {
        let Place { pos, owed, opened, frames, limits, ends, stop } = place;
        let input = &whole[..stop.unwrap_or(whole.len())];
        Cursor { input, pos, owed, opened, frames, limits, ends, ..Cursor::new(headers, whole, max_depth) }
    }
}

/// One value's tokens walked as its bytes come, where it stopped kept
/// between reads: what tells [`crate::stream::Buffered`] that a value
/// of a format which counts items and not bytes, MessagePack's or
/// CBOR's, is whole, each byte walked once, so the value is read once.
pub struct Walk<H: 'static> {
    headers: &'static H,
    max_depth: usize,
    place: Option<Place>,
}

impl<H: Headers> Walk<H> {
    pub fn new(headers: &'static H) -> Self {
        Walk { headers, max_depth: CountedLexer::DEFAULT_MAX_DEPTH, place: None }
    }

    pub fn with_max_depth(mut self, max_depth: usize) -> Self {
        self.max_depth = max_depth;
        self
    }
}

impl<H: Headers + Sync> crate::stream::Ends for Walk<H> {
    fn walk(&mut self, bytes: &[u8]) -> Result<crate::stream::Prefix<()>, Error> {
        use crate::stream::Prefix;
        if bytes.is_empty() && self.place.is_none() {
            return Ok(Prefix::Needed(1));
        }
        let mut cursor = match self.place.take() {
            Some(place) => Cursor::resume(self.headers, bytes, place, self.max_depth),
            None => Cursor::new(self.headers, bytes, self.max_depth),
        };
        let len = bytes.len();
        let needed = loop {
            match cursor.next_token() {
                // A value at the top, whole: nothing open, one item had.
                Ok(Some(_)) if cursor.frames.is_empty() && cursor.owed != UNCOUNTED => return Ok(Prefix::Value((), cursor.pos)),
                Ok(Some(_)) => {}
                Ok(None) => break len + 1,
                Err(CountedError::Stuck(LexError { found: None, .. }) | CountedError::Unclosed { .. }) => break len + 1,
                Err(CountedError::TruncatedBytes { missing, .. } | CountedError::TruncatedItems { missing, .. }) => {
                    break len.saturating_add(missing.try_into().unwrap_or(usize::MAX))
                }
                Err(e) => return Err(e.into_syntax(len)),
            }
        };
        self.place = Some(cursor.park());
        Ok(Prefix::Needed(needed))
    }

    fn clear(&mut self) {
        self.place = None;
    }
}

impl<H: Headers> Iterator for Cursor<'_, H> {
    type Item = Result<Spanned, CountedError>;

    #[inline]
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
    header: u16,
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
#[derive(Clone)]
pub struct Ahead<'i, H> {
    input: &'i [u8],
    cursor: Cursor<'i, H>,
    ahead: Token,
    depth_before: u32,
    failed: Option<CountedError>,
}

impl<'i, H: Headers> Ahead<'i, H> {
    pub fn new(headers: &'i H, input: &'i [u8]) -> Self {
        let cursor = Cursor::new(headers, input, CountedLexer::DEFAULT_MAX_DEPTH);
        let mut ahead = Ahead { input, cursor, ahead: Token::none(0), depth_before: 0, failed: None };
        if input.len() > PLACE.min(u32::MAX as usize) {
            ahead.failed = Some(CountedError::TooLong);
        } else {
            ahead.bump_any();
        }
        ahead
    }

    /// Depth before the token currently sitting in `self.ahead`.
    #[inline]
    pub fn depth_before(&self) -> usize {
        self.depth_before as usize
    }

    /// Lightweight base snapshot holding the whole input slice with empty
    /// frame/limit stacks.
    #[inline]
    pub fn base_snapshot(&self) -> Self {
        let cursor = Cursor::slice_at(self.cursor.headers, self.cursor.whole, 0, 0, self.cursor.max_depth);
        Ahead {
            input: self.cursor.whole,
            cursor,
            ahead: Token::none(0),
            depth_before: 0,
            failed: None,
        }
    }

    /// Creates a lightweight zero-frame `Ahead` over `self.input[start..end]`,
    /// preserving exact byte offsets relative to `self.input`.
    #[inline]
    pub fn slice_at(&self, start: usize, end: usize, max_depth: usize) -> Self {
        let whole = self.input;
        let cursor = Cursor::slice_at(self.cursor.headers, whole, start, end, max_depth);
        let mut ahead = Ahead {
            input: whole,
            cursor,
            ahead: Token::none(start.min(end.min(whole.len()))),
            depth_before: 0,
            failed: None,
        };
        if end.min(whole.len()) > PLACE.min(u32::MAX as usize) {
            ahead.failed = Some(CountedError::TooLong);
        } else {
            ahead.bump_any();
        }
        ahead
    }

    /// How deep containers may nest, [`Ahead::set_max_depth`].
    pub fn max_depth(&self) -> usize {
        self.cursor.max_depth
    }

    /// Containers nest as deep as `max`: what a format's `read_with`
    /// sets before the first read. Where the token ahead already opened
    /// more, as one container opened by the first token past a `max` of
    /// zero, the lexer fails there.
    pub fn set_max_depth(&mut self, max: usize) {
        self.cursor.set_max_depth(max);
        if self.cursor.depth() > max && self.failed.is_none() {
            let start = self.ahead.start as usize;
            self.ahead = Token::none(start);
            self.failed = Some(CountedError::TooDeep { offset: start, limit: max });
        }
    }

    /// The cursor's last token, kept ahead: a header past what a token
    /// holds is the lexer's failure there.
    #[inline]
    fn lexed(&mut self, span: Spanned) -> Token {
        if H::LONG && self.cursor.header() > HEADER_MOST {
            return self.too_long(span.start);
        }
        Token {
            start: span.start as u32,
            len: span.len as u32,
            count: self.cursor.counted() as u32,
            header: self.cursor.header() as u16,
            kind: span.kind as u8,
        }
    }

    #[cold]
    #[inline(never)]
    fn too_long(&mut self, start: usize) -> Token {
        self.failed = Some(CountedError::HeaderTooLong { offset: start });
        Token::none(start)
    }

    /// What [`Lookahead::bump`] calls for the tokens
    /// [`Cursor::next_plain`] leaves, and for the end and every error.
    #[inline(never)]
    fn bump_any(&mut self) {
        self.depth_before = self.cursor.depth() as u32;
        // The end of bytes entered is no token, and no error.
        if self.cursor.at_entered_end() {
            self.ahead = Token::none(self.cursor.pos());
            return;
        }
        match self.cursor.next_token() {
            Ok(Some(span)) => self.ahead = self.lexed(span),
            ended => {
                self.ahead = Token::none(self.cursor.pos());
                self.failed = ended.err();
            }
        }
    }

    /// The whole input: for what a token's own bytes are not, a
    /// container with everything in it.
    #[inline]
    pub fn input(&self) -> &'i [u8] {
        self.input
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

    /// How many items of `T` to make room for when a container says
    /// `count`: never more than the bytes left, an item being at least
    /// one, nor more than [`ROOM`] bytes of them, so that containers
    /// nested in containers that each claim the input reserve no more
    /// than that a level. More items than that grow as pushed.
    #[inline]
    pub fn room_for<T>(&self, count: usize) -> usize {
        count.min(self.input.len().saturating_sub(self.ahead.start())).min(ROOM / size_of::<T>().max(1))
    }

    /// Enters the token ahead, one of bytes: what is ahead is then the
    /// first token of those bytes, and where they stop there is none,
    /// as at the input's end, until [`Ahead::leave`]. Nesting past the
    /// limit is the error of whatever is read next. [`Cursor::enter`].
    ///
    /// A call, and so is [`Ahead::leave`]: a token's lexing is in each
    /// once, and not in every type that is a message.
    #[inline(never)]
    pub fn enter(&mut self) {
        match self.cursor.enter() {
            Ok(()) => self.bump_past(),
            Err(deep) => {
                self.ahead = Token::none(self.ahead.start());
                self.failed = Some(deep);
            }
        }
    }

    /// Leaves the bytes entered, at their end: what is ahead is the
    /// token after them. `false`, with nothing changed, where they are
    /// not read to their end.
    #[inline(never)]
    pub fn leave(&mut self) -> bool {
        let left = self.ahead.kind == TK_END && self.failed.is_none() && self.cursor.leave();
        if left {
            self.bump_past();
        }
        left
    }

    /// How many containers are open, the one the token ahead opens
    /// among them: [`Cursor::depth`].
    #[inline]
    pub fn depth(&self) -> usize {
        self.cursor.depth()
    }

    /// Passes over the rest of the container `depth` deep, the token
    /// ahead and whatever it failed on among it: what is ahead is then
    /// the token `keep` bytes short of where its bytes stop.
    /// [`Cursor::pass_rest`], whose `false` this is, nothing changed.
    #[inline(never)]
    pub fn pass_rest(&mut self, depth: usize, keep: usize) -> bool {
        if !self.cursor.pass_rest(depth, keep) {
            return false;
        }
        self.failed = None;
        self.bump_any();
        true
    }

    /// [`Lookahead::bump`] where what is ahead is not what was lexed
    /// last: after an entering and a leaving.
    #[inline]
    fn bump_past(&mut self) {
        self.depth_before = self.cursor.depth() as u32;
        match self.cursor.next_plain() {
            Some(span) => self.ahead = self.lexed(span),
            None => self.bump_any(),
        }
    }

    /// Takes the token ahead, which opens a container, and gives its
    /// count. No end is handed out for the container: whoever asked
    /// reads that many items, and the lexer counts them all the same,
    /// [`Cursor::waive_end`].
    ///
    /// Only for a token that opens counted items. Any other is taken as
    /// it is and the token after it too: a container of no count is
    /// read to its end token, there being no count to read it by.
    #[inline]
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
    #[inline]
    fn bump(&mut self) {
        let before = self.cursor.depth() as u32;
        match self.cursor.next_plain() {
            Some(span) => {
                self.depth_before = before;
                self.ahead = self.lexed(span);
            }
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

    #[inline(always)]
    fn end_of(token: Token) -> usize {
        token.start() + token.len()
    }

    #[inline(always)]
    fn item_count_hint(&self) -> usize {
        self.cursor.opened_item_count()
    }

    #[inline(always)]
    fn list_capacity<T>(&self, count: usize) -> usize {
        self.room_for::<T>(count)
    }

    #[inline]
    fn text(&self, token: Token) -> &'i [u8] {
        self.bytes(token)
    }

    #[cold]
    fn failure(&self) -> Option<Error> {
        self.failed.clone().map(|lexing| lexing.into_syntax(self.input.len()))
    }

    /// Bytes are shown by what the grammar calls them.
    fn found(&self, _token: Token, words: &str) -> crate::error::Found {
        crate::error::Found::Named(words.to_string().into())
    }

    /// The input's end, or a token it cuts: a header, a token's bytes,
    /// a container's items. The end of bytes a reader entered is not
    /// the input's.
    fn starved(&self) -> bool {
        self.ahead.kind == TK_END
            && match &self.failed {
                None => !self.cursor.at_entered_end(),
                Some(CountedError::Stuck(stuck)) => stuck.found.is_none(),
                Some(CountedError::TruncatedBytes { .. } | CountedError::TruncatedItems { .. } | CountedError::Unclosed { .. }) => true,
                Some(_) => false,
            }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_tabled() -> &'static FirstBytes {
        // 0: single-byte plain item
        // 1: 1-item array header (mask 0 => count = 1)
        // 2: 0-item array header (mask 0 => count = 0)
        // 3: end kind
        static TABLE: FirstBytes = {
            let mut t = [FirstByte::NONE; 256];
            t[b'x' as usize] = FirstByte { kind: 0, header: 1, then: Then::Plain };
            t[b'[' as usize] = FirstByte { kind: 1, header: 1, then: Then::Items(Count { from: CountFrom::Tag(0), times: 1, plus: 1 }) };
            t[b'e' as usize] = FirstByte { kind: 1, header: 1, then: Then::Items(Count { from: CountFrom::Tag(0), times: 1, plus: 0 }) };
            t
        };
        &TABLE
    }

    #[test]
    fn next_plain_handles_nested_container_close() {
        let tabled = Tabled::<false> { first: test_tabled(), end: 2 };
        // Counted headers have no closing byte; ends are synthetic.
        for input in [b"x".as_slice(), b"[x", b"[[x", b"[[[x", b"[[[e"] {
            let mut c_plain = tabled.cursor(input);
            c_plain.frames.reserve(8);
            let mut c_ref = tabled.cursor(input);
            let mut got_plain = Vec::new();
            let mut got_ref = Vec::new();
            while let Some(tok) = c_plain.next_plain() {
                got_plain.push(tok);
            }
            while let Some(tok) = c_ref.next_token().unwrap() {
                got_ref.push(tok);
            }
            assert_eq!(got_plain, got_ref, "input={input:?}");
        }
    }

    #[test]
    fn ahead_room_for_uses_ahead_start() {
        let tabled = Tabled::<false> { first: test_tabled(), end: 2 };
        // `[x]` has length 3; after creating `Ahead`, `ahead` is `[` at start 0
        // while `cursor.pos()` has already advanced to 1.
        let input = b"[x]";
        let ahead = Ahead::new(&tabled, input);
        assert_eq!(ahead.token().start(), 0);
        assert_eq!(ahead.token().count(), 1);
        assert_eq!(ahead.room_for::<u8>(1), 1);
        // On `b"[x"` (len 2, `ahead.start() == 0`, `cursor.pos() == 1`),
        // `room_for::<u8>(2)` must not clamp to `input.len() - cursor.pos() == 1`.
        let ahead_short = Ahead::new(&tabled, b"[x");
        assert_eq!(ahead_short.room_for::<u8>(2), 2);
    }

    #[test]
    fn walk_enforces_default_depth_limit() {
        use crate::stream::Ends;
        // Static leaked header table matching `[` (open), `]` (close), `x` (plain).
        let tabled: &'static Tabled<false> = Box::leak(Box::new(Tabled { first: test_tabled(), end: 2 }));
        let mut walk = Walk::new(tabled);
        let deep = vec![b'['; CountedLexer::DEFAULT_MAX_DEPTH + 10];
        assert!(walk.walk(&deep).is_err());
    }

    #[test]
    fn checked_rejects_nullable_open_close_and_too_many_kinds() {
        assert_eq!(
            CountedLexer::new(
                1,
                vec![
                    Form { kind: 0, header: Re::sym(b'[').opt(), then: Then::OPEN },
                    Form { kind: 1, header: Re::sym(b']'), then: Then::CLOSE },
                ],
            )
            .unwrap_err(),
            CountedCtorError::Nullable(0),
        );
        assert_eq!(
            CountedLexer::new(
                1,
                vec![
                    Form { kind: 0, header: Re::sym(b'['), then: Then::OPEN },
                    Form { kind: 1, header: Re::sym(b']').opt(), then: Then::CLOSE },
                ],
            )
            .unwrap_err(),
            CountedCtorError::Nullable(1),
        );
        assert_eq!(CountedLexer::new(255, vec![]).unwrap_err(), CountedCtorError::TooManyKinds);
    }

    #[test]
    fn walk_on_empty_input_requests_one_byte() {
        use crate::stream::Ends;
        let lexer: &'static CountedLexer = Box::leak(Box::new(
            CountedLexer::new(
                1,
                vec![Form { kind: 0, header: Re::sym(b'a'), then: Then::Plain }],
            )
            .unwrap(),
        ));
        let mut walk = Walk::new(lexer);
        assert_eq!(walk.walk(b""), Ok(crate::stream::Prefix::Needed(1)));
    }

    #[test]
    fn set_max_depth_below_current_depth_refuses_nesting() {
        let lexer = CountedLexer::new(
            1,
            vec![
                Form { kind: 0, header: Re::sym(b'['), then: Then::OPEN },
                Form { kind: 1, header: Re::sym(b']'), then: Then::CLOSE },
            ],
        )
        .unwrap();
        let mut cur = Cursor::new(&lexer, b"[[[]]]", CountedLexer::DEFAULT_MAX_DEPTH);
        assert!(cur.next_token().unwrap().is_some()); // depth 1
        assert!(cur.next_token().unwrap().is_some()); // depth 2
        assert_eq!(cur.depth(), 2);
        cur.set_max_depth(1);
        assert!(matches!(cur.next_token(), Err(CountedError::TooDeep { limit: 1, .. })));
    }

    #[test]
    fn extent_overrun_vs_truncated_at_whole_end() {
        let lexer = CountedLexer::new(
            3,
            vec![
                Form { kind: 0, header: Re::sym(b'E').concat(Re::set(0..=9)), then: Then::extent(Count::field(1)) },
                Form { kind: 1, header: Re::sym(b'B').concat(Re::set(0..=9)), then: Then::Bytes(Count::field(1)) },
                Form { kind: 2, header: Re::sym(b'['), then: Then::OPEN },
                Form { kind: 3, header: Re::sym(b']'), then: Then::CLOSE },
            ],
        )
        .unwrap();
        let engine = lexer.compile().unwrap();

        // Extent ends at exact `whole.len()`: truncated stream errors (`TruncatedBytes` / `Unclosed`).
        let mut cur = Cursor::new(&lexer, b"E\x02B\x05", CountedLexer::DEFAULT_MAX_DEPTH);
        assert!(cur.next_token().unwrap().is_some());
        assert_eq!(cur.next_token(), Err(CountedError::TruncatedBytes { offset: 2, missing: 5 }));
        let mut cur = Cursor::new(&engine, b"E\x02B\x05", CountedLexer::DEFAULT_MAX_DEPTH);
        assert!(cur.next_token().unwrap().is_some());
        assert_eq!(cur.next_token(), Err(CountedError::TruncatedBytes { offset: 2, missing: 5 }));

        let mut cur = Cursor::new(&lexer, b"E\x01[", CountedLexer::DEFAULT_MAX_DEPTH);
        assert!(cur.next_token().unwrap().is_some());
        assert!(cur.next_token().unwrap().is_some());
        assert_eq!(cur.next_token(), Err(CountedError::Unclosed { offset: 2 }));
        let mut cur = Cursor::new(&engine, b"E\x01[", CountedLexer::DEFAULT_MAX_DEPTH);
        assert!(cur.next_token().unwrap().is_some());
        assert!(cur.next_token().unwrap().is_some());
        assert_eq!(cur.next_token(), Err(CountedError::Unclosed { offset: 2 }));

        // Extent ends strictly before `whole.len()`: container overrun (`Overrun`).
        let mut cur = Cursor::new(&lexer, b"E\x02B\x05Z", CountedLexer::DEFAULT_MAX_DEPTH);
        assert!(cur.next_token().unwrap().is_some());
        assert_eq!(cur.next_token(), Err(CountedError::Overrun { offset: 2 }));
        let mut cur = Cursor::new(&engine, b"E\x02B\x05Z", CountedLexer::DEFAULT_MAX_DEPTH);
        assert!(cur.next_token().unwrap().is_some());
        assert_eq!(cur.next_token(), Err(CountedError::Overrun { offset: 2 }));

        let mut cur = Cursor::new(&lexer, b"E\x01[Z", CountedLexer::DEFAULT_MAX_DEPTH);
        assert!(cur.next_token().unwrap().is_some());
        assert!(cur.next_token().unwrap().is_some());
        assert_eq!(cur.next_token(), Err(CountedError::Overrun { offset: 2 }));
        let mut cur = Cursor::new(&engine, b"E\x01[Z", CountedLexer::DEFAULT_MAX_DEPTH);
        assert!(cur.next_token().unwrap().is_some());
        assert!(cur.next_token().unwrap().is_some());
        assert_eq!(cur.next_token(), Err(CountedError::Overrun { offset: 2 }));

        // Invalid byte inside an extent stays `Stuck` in both engines either way.
        for input in [&b"E\x01\xff"[..], &b"E\x01\xffZ"[..]] {
            let mut cur = Cursor::new(&lexer, input, CountedLexer::DEFAULT_MAX_DEPTH);
            assert!(cur.next_token().unwrap().is_some());
            assert!(matches!(cur.next_token(), Err(CountedError::Stuck(_))));
            let mut cur = Cursor::new(&engine, input, CountedLexer::DEFAULT_MAX_DEPTH);
            assert!(cur.next_token().unwrap().is_some());
            assert!(matches!(cur.next_token(), Err(CountedError::Stuck(_))));
        }
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    #[kani::proof]
    #[kani::unwind(10)]
    fn varint_never_panics_and_stays_bounded() {
        let len: usize = kani::any();
        kani::assume(len >= 1 && len <= 9);
        let buf: [u8; 9] = kani::any();
        let header = &buf[..len];
        let got = varint(header);
        assert!(got <= WRITTEN_MOST);

        // Reference big-endian 7-bit decode from the tail back to the first
        // byte without the high bit (or index 0).
        let mut i = len - 1;
        let mut expected = header[i] as u64;
        let mut capped = false;
        while i > 0 {
            i -= 1;
            let b = header[i];
            if b < 0x80 {
                break;
            }
            if expected > WRITTEN_MOST >> 7 {
                capped = true;
                break;
            }
            expected = (expected << 7) | ((b & 0x7F) as u64);
        }
        if capped || expected >= WRITTEN_MOST {
            assert_eq!(got, WRITTEN_MOST);
        } else {
            assert_eq!(got, expected);
        }
    }
}
