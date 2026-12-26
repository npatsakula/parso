//! What a reader of a grammar stands on: a lexer with one token lexed
//! ahead ([`Lookahead`]) and the cursor over it ([`Reader`]). The lexer
//! is one that pulls, [`TextAhead`] and
//! [`counted::Ahead`](crate::counted::Ahead), or a whole input lexed at
//! once, [`Batch`].
//!
//! `grammar!` wraps the cursor in a type of the grammar's own, with a
//! `next_<rule>`, a `peek_<rule>` and a `skip_<rule>` for the rules it
//! is asked them for, so a reader written by hand asks the grammar what
//! a token begins and keeps nothing of the lexer's.
//!
//! One token ahead is what makes "what is next" a field's read: a
//! reader that dispatches on the kind of a value, and most do, reads it
//! with no call and no `Result`. A lexing error waits with the token it
//! didn't produce, for whoever asks for that token.

use crate::lex::Step;
use crate::modes::{ModeStack, ModedLexError};
use crate::scanner::Scanner;
use crate::source::{Kinds, ScanSource, Tok, TK_END};
use crate::error::{Error, Expected, Found};
use crate::syntax::{Found as _, Lexing};
use std::cell::Cell;
use std::marker::PhantomData;

/// A lexer with one token lexed ahead.
pub trait Lookahead<'i>: Kinds {
    /// What it lexes: `str`, or `[u8]`.
    type Text: ?Sized + 'i;
    /// A token and where it is.
    type Token: Copy;

    /// The token ahead. Its kind is [`TK_END`] past the last token and
    /// where the lexer failed.
    fn token(&self) -> Self::Token;

    /// The kind of the token ahead.
    fn kind(&self) -> u8;

    /// Lexes the token after the one ahead. Nothing past the end.
    fn bump(&mut self);

    /// Where the token ahead starts: the end of the input past the
    /// last token, and where the lexer failed.
    fn pos(&self) -> usize;

    fn kind_of(token: Self::Token) -> u8;

    fn start_of(token: Self::Token) -> usize;

    /// Where `token` ends in the input, in bytes.
    fn end_of(token: Self::Token) -> usize;

    /// Count carried by a counted-items container-opening token (`0` for
    /// `extent(...)`, `bytes(...)`, uncounted containers, or plain tokens).
    #[inline(always)]
    fn item_count_hint(&self) -> usize {
        0
    }

    /// Bounded pre-allocation capacity for a list of `count` elements of type `T` (`0` when unknown).
    #[inline(always)]
    fn list_capacity<T>(&self, _count: usize) -> usize {
        0
    }

    /// A token's text, borrowed from the input.
    fn text(&self, token: Self::Token) -> &'i Self::Text;

    /// The lexer's error, where that is why no token is ahead.
    fn failure(&self) -> Option<Error>;

    /// Whether no token is ahead because the input ran out: at its end,
    /// or inside a token that more bytes could finish. A lexer of an
    /// input that is always whole says no.
    fn starved(&self) -> bool {
        false
    }

    /// How an error shows a token it didn't expect; `words` is what the
    /// grammar calls its kind.
    fn found(&self, token: Self::Token, words: &str) -> crate::error::Found;
}

/// What the variants an untagged enum tries have read again, or a
/// tagged enum after the search for its tag, kept across the rewinds:
/// each try that failed, or each search, is the bytes from its start to
/// where it stopped, read once more by what follows. Past
/// [`Rereads::TIMES`] the bytes read, or that times
/// [`Rereads::FLOOR`] for a short input, the read is refused, so a
/// value whose variants hold one another costs time in proportion to
/// its length and not to two to the power of its depth.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Rereads {
    bytes: usize,
    furthest: usize,
}

impl Rereads {
    pub const TIMES: usize = 32;
    pub const FLOOR: usize = 1 << 16;

    /// A try from `from` that failed at `to`: an
    /// [`ErrorKind::Limit`](crate::error::ErrorKind::Limit) there where
    /// the tries are past the budget.
    #[cold]
    pub fn charge(&mut self, from: usize, to: usize) -> Result<(), Error> {
        self.furthest = self.furthest.max(to);
        self.bytes = self.bytes.saturating_add(to.saturating_sub(from).saturating_add(1));
        let most = Self::TIMES.saturating_mul(self.furthest.max(Self::FLOOR));
        match self.bytes > most {
            true => Err(Error::limit(to, "bytes read again by an enum's variant tries or tag search", most)),
            false => Ok(()),
        }
    }
}

/// A cursor over a [`Lookahead`]: tokens taken one at a time, and the
/// errors for the ones that were not what was wanted.
///
/// What the lexer has of its own, a token's parts or a container's
/// count, is [`Reader::lexer`]'s.
#[derive(Clone)]
pub struct Reader<'i, A> {
    ahead: A,
    /// A recognizer's scratch space, kept so that skipping allocates once.
    skip_stack: Vec<u16>,
    /// Whether a token was asked for where the input had run out.
    ran_out: Cell<bool>,
    /// What an untagged enum's tries have read again, kept across a rewind.
    rereads: Rereads,
    /// The untagged enums being read, each a level of nesting.
    nest: usize,
    marker: PhantomData<&'i ()>,
}

impl<'i, A: Lookahead<'i>> Reader<'i, A> {
    pub fn over(ahead: A) -> Self {
        Reader { ahead, skip_stack: Vec::new(), ran_out: Cell::new(false), rereads: Default::default(), nest: 0, marker: PhantomData }
    }

    /// Where the next token starts.
    #[inline]
    pub fn pos(&self) -> usize {
        self.ahead.pos()
    }

    /// The next token without taking it, or `None` where there is none:
    /// at the end of the input, and where the lexer failed, which
    /// [`Reader::next`] then says.
    #[inline]
    pub fn peek(&self) -> Option<A::Token> {
        (self.ahead.kind() != TK_END).then(|| self.ahead.token())
    }

    /// Takes the next token, whatever it is. `what` is said where there
    /// is none: `expected <what>, found end of input`.
    #[inline(always)]
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self, what: &str) -> Result<A::Token, Error> {
        let token = self.ahead.token();
        if A::kind_of(token) == TK_END {
            return Err(self.refused(what, ""));
        }
        self.ahead.bump();
        Ok(token)
    }

    /// Whether the input is read to its end. A lexing error is not the end.
    pub fn is_done(&self) -> Result<bool, Error> {
        match self.ahead.failure() {
            Some(lexing) if self.ahead.kind() == TK_END => Err(lexing),
            _ => Ok(self.ahead.kind() == TK_END),
        }
    }

    /// A token's text, borrowed from the input.
    #[inline]
    pub fn text(&self, token: A::Token) -> &'i A::Text {
        self.ahead.text(token)
    }

    /// Input not in the format at a byte of it: `expected`, where
    /// `found` stands.
    #[cold]
    pub fn error_at(&self, offset: usize, expected: impl Into<Expected>, found: impl Into<Found>) -> Error {
        Error::syntax(offset, expected, found)
    }

    /// [`Reader::error_at`] the next token.
    #[cold]
    pub fn error_here(&self, expected: impl Into<Expected>, found: impl Into<Found>) -> Error {
        self.error_at(self.pos(), expected, found)
    }

    /// The error for a token that is not `what`: `expected <what>,
    /// found <the token>`, at the token. `words` is what the grammar
    /// calls the token's kind, which a lexer of bytes shows a token by.
    #[cold]
    pub fn unexpected(&self, token: A::Token, what: &str, words: &str) -> Error {
        let found = self.ahead.found(token, words);
        Error::unexpected(A::start_of(token), [what.to_owned()], Some(found))
    }

    /// [`Reader::unexpected`] of a value of another kind than a typed
    /// read asked for: an [`ErrorKind::Type`](crate::error::ErrorKind::Type).
    #[cold]
    pub fn mismatch(&self, token: A::Token, what: &str, words: &str) -> Error {
        let found = self.ahead.found(token, words);
        Error::mismatch(A::start_of(token), what.to_owned(), found.to_string())
    }

    /// [`Reader::unexpected`] for the token ahead: the lexer's own error
    /// where it failed there, and the end of input said as such.
    #[cold]
    pub fn refused(&self, what: &str, words: &str) -> Error {
        if self.ahead.kind() != TK_END {
            return self.unexpected(self.ahead.token(), what, words);
        }
        if self.ahead.starved() {
            self.ran_out.set(true);
        }
        match self.ahead.failure() {
            Some(lexing) => lexing,
            None => Error::unexpected(self.pos(), [what.to_owned()], None),
        }
    }

    /// [`Reader::refused`] of a typed read: the token ahead, there, is a
    /// value of another kind than `what`, an
    /// [`ErrorKind::Type`](crate::error::ErrorKind::Type).
    #[cold]
    pub fn mistyped(&self, what: &str, words: &str) -> Error {
        match self.ahead.kind() != TK_END {
            true => self.mismatch(self.ahead.token(), what, words),
            false => self.refused(what, words),
        }
    }

    /// Whether a read asked for a token where the input had run out, at
    /// its end or inside a token: its error is then of an input that is
    /// not all there yet, which more bytes may mend, and not of what is
    /// there. What a read of a value off the front of a buffer goes by
    /// (docs/streaming.md).
    pub fn ran_out(&self) -> bool {
        self.ran_out.get()
    }

    /// Takes the token ahead, the one [`Reader::peek`] gave. Nothing
    /// where there is none.
    #[inline(always)]
    pub fn bump(&mut self) {
        self.ahead.bump();
    }

    /// The lexer, for what it has of its own: a token's parts, a
    /// container's count, the tokens further on.
    #[inline(always)]
    pub fn lexer(&self) -> &A {
        &self.ahead
    }

    #[inline(always)]
    pub fn lexer_mut(&mut self) -> &mut A {
        &mut self.ahead
    }

    /// Runs a recognizer `grammar!` emitted over the kinds from here,
    /// with the scratch space it wants. On a failure the token that
    /// didn't fit is the one ahead.
    #[doc(hidden)]
    pub fn recognize(
        &mut self,
        recognizer: fn(&mut A, &mut Vec<u16>) -> Result<(), u16>,
    ) -> Result<(), u16> {
        recognizer(&mut self.ahead, &mut self.skip_stack)
    }
}

impl<'i, A: Lookahead<'i> + Clone> Reader<'i, A> {
    /// After an untagged enum's variant failed with `e`: back to `mark`,
    /// where the try began, for the next variant to try. Not where the
    /// input ran out, which more bytes may mend and the next variant
    /// must not read past, nor past a limit: `e` is then the read's.
    /// What the tries have read again is charged, [`Rereads`].
    #[cold]
    /// Rewinds to `mark` for a second pass (e.g., after scanning a tagged
    /// enum's tag), charging [`Rereads`] against the bytes rescanned.
    pub fn reread(&mut self, mark: &Self) -> Result<(), Error> {
        let mut rereads = self.rereads;
        rereads.charge(mark.pos().min(self.pos()), mark.pos().max(self.pos()))?;
        self.clone_from(mark);
        self.rereads = rereads;
        Ok(())
    }

    pub fn retry(&mut self, mark: &Self, e: Error) -> Result<(), Error> {
        if self.ran_out() || matches!(e.kind(), crate::error::ErrorKind::Limit { .. }) {
            return Err(e);
        }
        let mut rereads = self.rereads;
        rereads.charge(mark.pos(), self.pos())?;
        self.clone_from(mark);
        self.rereads = rereads;
        Ok(())
    }
}

impl<'i, H: crate::counted::Headers> Reader<'i, crate::counted::Ahead<'i, H>> {
    /// An untagged enum's read begins: one level of nesting less for
    /// what it reads, so a variant that holds the enum, read where no
    /// container opens, ends at the depth limit as containers do: the
    /// lexer fails at the token ahead where it is one level too deep.
    pub fn enter_untagged(&mut self) -> Result<(), Error> {
        let max = self.ahead.max_depth();
        if max == 0 {
            return Err(Error::limit(self.pos(), "nesting", self.nest));
        }
        self.nest += 1;
        self.ahead.set_max_depth(max - 1);
        Ok(())
    }

    /// The level [`Reader::enter_untagged`] took, back after a variant read.
    pub fn exit_untagged(&mut self) {
        let max = self.ahead.max_depth();
        self.nest -= 1;
        self.ahead.set_max_depth(max + 1);
    }
}

/// A `lexer!` of text with one token lexed ahead.
pub struct TextAhead<'i, Sc: Scanner> {
    source: ScanSource<'i, Sc>,
    ahead: Tok,
}

impl<'i, Sc: Scanner> TextAhead<'i, Sc> {
    pub fn new(input: &'i str) -> Self {
        let mut source = ScanSource::new(input);
        let ahead = source.next_tok();
        TextAhead { source, ahead }
    }
}

impl<Sc: Scanner> Kinds for TextAhead<'_, Sc> {
    #[inline(always)]
    fn peek_kind(&mut self) -> u8 {
        self.ahead.kind
    }

    #[inline(always)]
    fn advance(&mut self) {
        self.bump();
    }
}

impl<'i, Sc: Scanner> Lookahead<'i> for TextAhead<'i, Sc> {
    type Text = str;
    type Token = Tok;

    #[inline(always)]
    fn token(&self) -> Tok {
        self.ahead
    }

    #[inline(always)]
    fn kind(&self) -> u8 {
        self.ahead.kind
    }

    #[inline(always)]
    fn bump(&mut self) {
        if self.ahead.kind != TK_END {
            self.ahead = self.source.next_tok();
        }
    }

    #[inline]
    fn pos(&self) -> usize {
        match self.ahead.kind {
            TK_END => self.source.sticky().map_or(self.source.input().len(), |lexing| lexing.offset),
            _ => self.ahead.start as usize,
        }
    }

    #[inline(always)]
    fn kind_of(token: Tok) -> u8 {
        token.kind
    }

    #[inline(always)]
    fn start_of(token: Tok) -> usize {
        token.start as usize
    }

    #[inline(always)]
    fn end_of(token: Tok) -> usize {
        (token.start + token.len) as usize
    }

    #[inline]
    fn text(&self, token: Tok) -> &'i str {
        &self.source.input()[token.start as usize..(token.start + token.len) as usize]
    }

    #[cold]
    fn failure(&self) -> Option<Error> {
        let end = self.source.input().len();
        self.source.sticky().map(|lexing| lexing.clone().into_syntax(end))
    }

    /// Text is shown as it is written, whatever its kind is called.
    fn found(&self, token: Tok, _words: &str) -> crate::error::Found {
        self.text(token).found()
    }
}

/// A whole input's tokens, lexed at once, and a place among them: what
/// a reader stands on where lexing everything first is the faster way,
/// and where it looks more than one token ahead, [`Batch::after`].
///
/// A lexer of any kind fills it, one with modes among them. Where the
/// lexer failed, the tokens before that are still here to be read, and
/// the failure waits after the last of them.
pub struct Batch<'i> {
    input: &'i str,
    /// Each token's start and end; after the last, the place there is
    /// no token at, twice, so that every place has a span.
    spans: Vec<(u32, u32)>,
    /// Each token's kind, and [`TK_END`] after the last.
    kinds: Vec<u8>,
    at: usize,
    failure: Option<Error>,
}

impl<'i> Batch<'i> {
    /// The tokens of an input that lexed whole, as a `structural` of
    /// `lexer!` gives them.
    pub fn new(input: &'i str, spans: Vec<(u32, u32)>, kinds: Vec<u8>) -> Self {
        Batch::ending(input, spans, kinds, None)
    }

    fn ending(input: &'i str, mut spans: Vec<(u32, u32)>, mut kinds: Vec<u8>, failure: Option<Error>) -> Self {
        let end = failure.as_ref().map_or(input.len(), |lexing| lexing.offset().unwrap_or(input.len())) as u32;
        spans.push((end, end));
        kinds.push(TK_END);
        Batch { input, spans, kinds, at: 0, failure }
    }

    /// The tokens a moded lexer's IR gives one at a time, up
    /// to where it fails if it does. An input that ends inside a mode
    /// is not a failure here: the reader can say what was left open.
    ///
    /// The slow way to fill a batch, for an input the emitted scanner
    /// refused whole.
    #[cold]
    pub fn lexed_by(input: &'i str, engine: &crate::ir::LexIr) -> Self {
        Batch::lexed_from(input, engine, 0)
    }

    /// [`Batch::lexed_by`] from the byte `from` on, what is before it
    /// not lexed: a mark the format passes over, as XML's byte order
    /// mark.
    #[cold]
    pub fn lexed_from(input: &'i str, engine: &crate::ir::LexIr, from: usize) -> Self {
        let (mut spans, mut kinds) = (Vec::new(), Vec::new());
        let (mut modes, mut pos) = (ModeStack::new(), from as u64);
        let failure = loop {
            match engine.scan_step(modes.current(), input.as_bytes(), 0, &mut pos, true) {
                Step::Token { kind, start, end } => {
                    if modes.apply(engine.then_in(modes.current(), kind)).is_err() {
                        break Some(ModedLexError::PopAtBase { offset: start as usize });
                    }
                    spans.push((start as u32, end as u32));
                    kinds.push(kind as u8);
                }
                Step::Stuck(stuck) => break Some(ModedLexError::Stuck(stuck)),
                Step::Done | Step::NeedInput { .. } => break None,
            }
        };
        Batch::ending(input, spans, kinds, failure.map(|lexing| lexing.into_syntax(input.len())))
    }

    #[inline(always)]
    fn tok(&self, at: usize) -> Tok {
        let (start, end) = self.spans[at];
        Tok { kind: self.kinds[at], start, len: end - start }
    }

    /// The token `n` after the one ahead, or `None` where the tokens
    /// end before it.
    #[inline]
    pub fn after(&self, n: usize) -> Option<Tok> {
        // The last entry is the end's, which is no token.
        let at = self.at.checked_add(n)?;
        (at.checked_add(1)? < self.kinds.len()).then(|| self.tok(at))
    }

    /// The input the tokens are of.
    #[inline(always)]
    pub fn input(&self) -> &'i str {
        self.input
    }

    /// The two buffers the tokens are in, taken for the next batch to
    /// be filled into. For a batch that is done with, where it is
    /// dropped: nothing can be read from it after.
    pub fn take_buffers(&mut self) -> (Vec<(u32, u32)>, Vec<u8>) {
        (std::mem::take(&mut self.spans), std::mem::take(&mut self.kinds))
    }

    /// Every token's start and end, in order.
    #[inline(always)]
    pub fn spans(&self) -> &[(u32, u32)] {
        &self.spans[..self.spans.len() - 1]
    }

    /// Every token's kind, in order.
    #[inline(always)]
    pub fn kinds(&self) -> &[u8] {
        &self.kinds[..self.kinds.len() - 1]
    }

    /// Which token is ahead, counted from the first: a place to come
    /// back to by [`Batch::set_index`].
    #[inline(always)]
    pub fn index(&self) -> usize {
        self.at
    }

    /// Stands at the token of that index again, or at the end where
    /// there are not that many.
    #[inline(always)]
    pub fn set_index(&mut self, index: usize) {
        self.at = index.min(self.kinds.len() - 1);
    }

    /// The tokens from the one ahead on, none of them taken.
    pub fn upcoming(&self) -> impl Iterator<Item = Tok> + '_ {
        (self.at..self.kinds.len() - 1).map(|at| self.tok(at))
    }
}

impl Kinds for Batch<'_> {
    #[inline(always)]
    fn peek_kind(&mut self) -> u8 {
        self.kinds[self.at]
    }

    #[inline(always)]
    fn advance(&mut self) {
        self.bump();
    }
}

impl<'i> Lookahead<'i> for Batch<'i> {
    type Text = str;
    type Token = Tok;

    #[inline(always)]
    fn token(&self) -> Tok {
        self.tok(self.at)
    }

    #[inline(always)]
    fn kind(&self) -> u8 {
        self.kinds[self.at]
    }

    #[inline(always)]
    fn bump(&mut self) {
        self.at += (self.kinds[self.at] != TK_END) as usize;
    }

    #[inline(always)]
    fn pos(&self) -> usize {
        self.spans[self.at].0 as usize
    }

    #[inline(always)]
    fn kind_of(token: Tok) -> u8 {
        token.kind
    }

    #[inline(always)]
    fn start_of(token: Tok) -> usize {
        token.start as usize
    }

    #[inline(always)]
    fn end_of(token: Tok) -> usize {
        (token.start + token.len) as usize
    }

    #[inline]
    fn text(&self, token: Tok) -> &'i str {
        &self.input[token.start as usize..(token.start + token.len) as usize]
    }

    #[cold]
    fn failure(&self) -> Option<Error> {
        self.failure.clone()
    }

    fn found(&self, token: Tok, _words: &str) -> crate::error::Found {
        self.text(token).found()
    }
}

/// Zero-allocation [`Lookahead`] over already-lexed byte tokens
/// `(input, spans, kinds)`, allowing byte parsers' `parse_tokens` to reuse
/// `__parso_walk_cursor_inner` instead of emitting a duplicate batch engine.
pub struct ByteSliceAhead<'i, 'a> {
    input: &'i [u8],
    spans: &'a [(u32, u32)],
    kinds: &'a [u8],
    pos: usize,
}

impl<'i, 'a> ByteSliceAhead<'i, 'a> {
    #[inline(always)]
    pub fn new(input: &'i [u8], spans: &'a [(u32, u32)], kinds: &'a [u8]) -> Self {
        ByteSliceAhead { input, spans, kinds, pos: 0 }
    }

    #[inline(always)]
    pub fn index(&self) -> usize {
        self.pos
    }
}

impl Kinds for ByteSliceAhead<'_, '_> {
    #[inline(always)]
    fn peek_kind(&mut self) -> u8 {
        self.kinds.get(self.pos).copied().unwrap_or(TK_END)
    }

    #[inline(always)]
    fn advance(&mut self) {
        if self.pos < self.kinds.len() {
            self.pos += 1;
        }
    }
}

impl<'i> Lookahead<'i> for ByteSliceAhead<'i, '_> {
    type Text = [u8];
    type Token = Tok;

    #[inline(always)]
    fn token(&self) -> Tok {
        if self.pos < self.kinds.len() {
            let (s, e) = self.spans.get(self.pos).copied().unwrap_or((0, 0));
            Tok { kind: self.kinds[self.pos], start: s, len: e.saturating_sub(s) }
        } else {
            Tok { kind: TK_END, start: self.input.len() as u32, len: 0 }
        }
    }

    #[inline(always)]
    fn kind(&self) -> u8 {
        self.kinds.get(self.pos).copied().unwrap_or(TK_END)
    }

    #[inline(always)]
    fn bump(&mut self) {
        if self.pos < self.kinds.len() {
            self.pos += 1;
        }
    }

    #[inline(always)]
    fn pos(&self) -> usize {
        self.spans.get(self.pos).map_or(self.input.len(), |&(s, _)| s as usize)
    }

    #[inline(always)]
    fn kind_of(token: Tok) -> u8 {
        token.kind
    }

    #[inline(always)]
    fn start_of(token: Tok) -> usize {
        token.start as usize
    }

    #[inline(always)]
    fn end_of(token: Tok) -> usize {
        (token.start + token.len) as usize
    }

    #[inline(always)]
    fn text(&self, token: Tok) -> &'i [u8] {
        let s = token.start as usize;
        let e = (token.start + token.len) as usize;
        self.input.get(s..e).unwrap_or_default()
    }

    #[inline(always)]
    fn failure(&self) -> Option<Error> {
        None
    }

    #[inline(always)]
    fn found(&self, _token: Tok, words: &str) -> crate::error::Found {
        crate::error::Found::Named(words.to_string().into())
    }
}

/// What a refused `lexer!` leaves in place of its lexer, so that a
/// grammar over it has one error, the lexer's, and not two.
pub struct Refused<'i, T: ?Sized>(PhantomData<&'i T>);

impl<T: ?Sized> Kinds for Refused<'_, T> {
    fn peek_kind(&mut self) -> u8 {
        TK_END
    }

    fn advance(&mut self) {}
}

impl<'i, T: ?Sized + 'i> Lookahead<'i> for Refused<'i, T> {
    type Text = T;
    type Token = Tok;

    fn token(&self) -> Tok {
        Tok { kind: TK_END, start: 0, len: 0 }
    }

    fn kind(&self) -> u8 {
        TK_END
    }

    fn bump(&mut self) {}

    fn pos(&self) -> usize {
        0
    }

    fn kind_of(token: Tok) -> u8 {
        token.kind
    }

    fn start_of(token: Tok) -> usize {
        token.start as usize
    }

    fn end_of(token: Tok) -> usize {
        (token.start + token.len) as usize
    }

    fn text(&self, _token: Tok) -> &'i T {
        unreachable!("a refused lexer has no tokens")
    }

    fn failure(&self) -> Option<Error> {
        None
    }

    fn found(&self, _token: Tok, words: &str) -> crate::error::Found {
        crate::error::Found::Named(words.to_string().into())
    }
}

impl<'i, T: ?Sized> Refused<'i, T> {
    pub fn new(_input: &'i T) -> Self {
        Refused(PhantomData)
    }
}
