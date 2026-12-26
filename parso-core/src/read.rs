//! What a reader of a grammar stands on: a lexer with one token lexed
//! ahead ([`Lookahead`]) and the cursor over it ([`Reader`]).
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

use crate::scanner::Scanner;
use crate::source::{Kinds, ScanSource, Tok, TK_END};
use crate::syntax::{Found, Lexing, SyntaxError};
use std::fmt::Display;
use std::marker::PhantomData;
use std::ops::{Deref, DerefMut};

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

    /// A token's text, borrowed from the input.
    fn text(&self, token: Self::Token) -> &'i Self::Text;

    /// The lexer's error, where that is why no token is ahead.
    fn failure(&self) -> Option<SyntaxError>;

    /// How an error shows a token it didn't expect; `words` is what the
    /// grammar calls its kind.
    fn found(&self, token: Self::Token, words: &str) -> String;
}

/// A cursor over a [`Lookahead`]: tokens taken one at a time, and the
/// errors for the ones that were not what was wanted. `E` is the error
/// a read returns, made from a [`SyntaxError`] where one arises.
///
/// What the lexer has of its own, a token's parts or a container's
/// count, is reached through it: it derefs to the lexer.
pub struct Reader<'i, A, E = SyntaxError> {
    ahead: A,
    /// A recognizer's scratch space, kept so that skipping allocates once.
    skip_stack: Vec<u16>,
    marker: PhantomData<(&'i (), fn() -> E)>,
}

impl<'i, A: Lookahead<'i>, E: From<SyntaxError>> Reader<'i, A, E> {
    pub fn over(ahead: A) -> Self {
        Reader { ahead, skip_stack: Vec::new(), marker: PhantomData }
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
    pub fn next(&mut self, what: &str) -> Result<A::Token, E> {
        let token = self.ahead.token();
        if A::kind_of(token) == TK_END {
            return Err(self.refused(what, ""));
        }
        self.ahead.bump();
        Ok(token)
    }

    /// Whether the input is read to its end. A lexing error is not the end.
    pub fn is_done(&self) -> Result<bool, E> {
        match self.ahead.failure() {
            Some(lexing) if self.ahead.kind() == TK_END => Err(lexing.into()),
            _ => Ok(self.ahead.kind() == TK_END),
        }
    }

    /// A token's text, borrowed from the input.
    #[inline]
    pub fn text(&self, token: A::Token) -> &'i A::Text {
        self.ahead.text(token)
    }

    /// An error at a byte of the input.
    #[cold]
    pub fn error_at(&self, offset: usize, what: impl Display) -> E {
        SyntaxError { offset, message: what.to_string() }.into()
    }

    /// An error at the next token.
    #[cold]
    pub fn error_here(&self, what: impl Display) -> E {
        self.error_at(self.pos(), what)
    }

    /// The error for a token that is not `what`: `expected <what>,
    /// found <the token>`, at the token. `words` is what the grammar
    /// calls the token's kind.
    #[doc(hidden)]
    #[cold]
    pub fn unexpected(&self, token: A::Token, what: &str, words: &str) -> E {
        let found = self.ahead.found(token, words);
        self.error_at(A::start_of(token), format_args!("expected {what}, found {found}"))
    }

    /// [`Reader::unexpected`] for the token ahead: the lexer's own error
    /// where it failed there, and the end of input said as such.
    #[doc(hidden)]
    #[cold]
    pub fn refused(&self, what: &str, words: &str) -> E {
        if self.ahead.kind() != TK_END {
            return self.unexpected(self.ahead.token(), what, words);
        }
        match self.ahead.failure() {
            Some(lexing) => lexing.into(),
            None => self.error_here(format_args!("expected {what}, found end of input")),
        }
    }

    /// The token ahead, of kind [`TK_END`] where there is none.
    #[doc(hidden)]
    #[inline(always)]
    pub fn ahead_token(&self) -> A::Token {
        self.ahead.token()
    }

    #[doc(hidden)]
    #[inline(always)]
    pub fn ahead_kind(&self) -> u8 {
        self.ahead.kind()
    }

    /// Takes the token ahead, which is one.
    #[doc(hidden)]
    #[inline(always)]
    pub fn take(&mut self) {
        self.ahead.bump();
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

impl<A, E> Deref for Reader<'_, A, E> {
    type Target = A;

    #[inline(always)]
    fn deref(&self) -> &A {
        &self.ahead
    }
}

impl<A, E> DerefMut for Reader<'_, A, E> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut A {
        &mut self.ahead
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

    #[inline]
    fn text(&self, token: Tok) -> &'i str {
        &self.source.input()[token.start as usize..(token.start + token.len) as usize]
    }

    #[cold]
    fn failure(&self) -> Option<SyntaxError> {
        let end = self.source.input().len();
        self.source.sticky().map(|lexing| lexing.clone().into_syntax(end))
    }

    /// Text is shown as it is written, whatever its kind is called.
    fn found(&self, token: Tok, _words: &str) -> String {
        self.text(token).found()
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

    fn text(&self, _token: Tok) -> &'i T {
        unreachable!("a refused lexer has no tokens")
    }

    fn failure(&self) -> Option<SyntaxError> {
        None
    }

    fn found(&self, _token: Tok, words: &str) -> String {
        words.to_string()
    }
}

impl<'i, T: ?Sized> Refused<'i, T> {
    pub fn new(_input: &'i T) -> Self {
        Refused(PhantomData)
    }
}
