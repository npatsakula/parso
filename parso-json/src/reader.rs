//! The reader's cursor: the document's tokens, the nesting depth, and
//! errors that say where in the document they stand.
//!
//! Two tiers over it. The **driver** (`begin_object`, `next_key`,
//! `begin_array`, `next_element`, `value`, `skip_value`) is for a
//! `ReadJson` written by hand. The **raw tier** (`pull_raw`, `peek_raw`,
//! one token in registers) is what `#[derive(ReadJson)]` generates its
//! walk over, in the user's crate.
//!
//! Neither tier decides syntax, and neither keeps the order of a
//! production by hand. An object, an array and a pair are read through
//! `json_grammar::steps`, which `grammar!` emits from the parse plan
//! (docs/parser-plan.md): each place inside a production is a type whose
//! one method reads what stands there, so a reader takes every bracket,
//! comma and colon once and in order or doesn't compile, and what it says
//! was expected is the grammar's text. The driver's calls return between
//! tokens, so each reads its own tokens through steps and the place
//! across calls is the caller's: `first_key` is all of it that is kept.
//! A reader of one token asks `choose_value`. A value nobody reads goes
//! through the grammar's `skip_value`.
//!
//! House rules carried from the xml round: key-dispatch (objects are
//! unordered), absent ≠ null at field positions, duplicates rejected,
//! depth as a layer, path+offset errors with the path reconstructed
//! on the error path only (the hot path carries no path state).

use crate::grammar::json_grammar::steps as st;
use crate::{Error, ReadJson};
use parso_core::lex::Spanned;
use parso_core::source::{Tok, TokSource, TK_END};

/// A held token read by the position it stands at, or the error for it.
macro_rules! accept {
    ($cur:expr, $at:expr, $held:expr) => {
        match $at.accept($held) {
            Ok(next) => next,
            Err(refused) => return Err($cur.refused_held(refused)),
        }
    };
}
pub(crate) use accept;

/// [`accept!`] in the driver tier's words.
macro_rules! driver_accept {
    ($cur:expr, $at:expr, $held:expr) => {
        match $at.accept($held) {
            Ok(next) => next,
            Err((refused, found)) => return Err($cur.not(found, refused.words)),
        }
    };
}

/// The document's tokens, scanned whole: a span and a kind each.
pub(crate) struct StructuralSource<'a> {
    input: &'a str,
    spans: Vec<(u32, u32)>,
    kinds: Vec<u8>,
    i: usize,
}

impl<'a> StructuralSource<'a> {
    pub(crate) fn new(input: &'a str) -> Result<Self, Error> {
        let s = crate::grammar::jsontoken::structural(input).map_err(Error::from_lex)?;
        Ok(StructuralSource {
            input,
            spans: s.spans,
            kinds: s.kinds,
            i: 0,
        })
    }
}

impl<'i, 'a: 'i> TokSource<'i, Error> for StructuralSource<'a> {
    // Always, not when the inliner agrees: this is an index check and two
    // loads, and a reader that calls it per token instead reads numbers
    // 4% to 6% slower. Left to the heuristic, the derived readers on steps
    // had it out of line in their loops where the same loops before had it
    // in.
    #[inline(always)]
    fn next_tok(&mut self) -> Tok {
        match self.spans.get(self.i) {
            Some(&(start, end)) => {
                let kind = self.kinds[self.i];
                self.i += 1;
                Tok { kind, start, len: end - start }
            }
            None => Tok { kind: TK_END, start: 0, len: 0 },
        }
    }
    #[inline]
    fn offset(&self) -> usize {
        self.spans
            .get(self.i)
            .map_or(self.input.len(), |&(s, _)| s as usize)
    }
    #[inline]
    fn text(&self, span: Spanned) -> &str {
        &self.input[span.start..span.start + span.len]
    }
    #[inline]
    fn pairs(&self) -> &[(u32, u32)] {
        &self.spans
    }
    #[inline]
    fn kinds(&self) -> &[u8] {
        &self.kinds
    }
    #[inline]
    fn input(&self) -> &'i str {
        self.input
    }
    #[inline]
    fn index(&self) -> usize {
        self.i
    }
    #[inline]
    fn set_index(&mut self, i: usize) {
        self.i = i;
    }
    fn path_here(&self, at: usize) -> Vec<(String, Option<usize>)> {
        reconstruct_path(&self.spans, &self.kinds, at, self.input)
    }
}

/// Path reconstruction: walk the spans up to `at`, tracking open
/// containers — objects set key segments from their key tokens,
/// arrays count elements (rendered as `[i]` on the segment before
/// them, the field the array is the value of).
pub(crate) fn reconstruct_path(
    spans: &[(u32, u32)],
    kinds: &[u8],
    at: usize,
    input: &str,
) -> Vec<(String, Option<usize>)> {
    // Which tokens open, close and separate, by the scanner's names: this
    // is no reader, it replays a prefix the reader already took.
    use crate::grammar::jsontoken as tk;
    #[derive(PartialEq, Eq)]
    enum Frame {
        Object,
        Array,
    }
    let mut frames: Vec<Frame> = Vec::new();
    let mut segs: Vec<(String, Option<usize>)> = Vec::new();
    let mut expect_key = false;
    for i in 0..at.min(spans.len()) {
        let (s, e) = spans[i];
        match kinds[i] {
            tk::K_LBrace => {
                frames.push(Frame::Object);
                segs.push((String::new(), None));
                expect_key = true;
            }
            tk::K_LBracket => {
                frames.push(Frame::Array);
                segs.push((String::new(), Some(0)));
            }
            tk::K_RBrace | tk::K_RBracket => {
                frames.pop();
                segs.pop();
            }
            tk::K_Str => {
                if frames.last() == Some(&Frame::Object) && expect_key {
                    let key = &input[s as usize + 1..e as usize - 1];
                    if let Some(last) = segs.last_mut() {
                        last.0 = key.to_string();
                    }
                    expect_key = false;
                }
            }
            tk::K_Comma => {
                if frames.last() == Some(&Frame::Array) {
                    if let Some(last) = segs.last_mut() {
                        last.1 = Some(last.1.map_or(0, |i| i + 1));
                    }
                } else {
                    expect_key = true;
                }
            }
            _ => {}
        }
    }
    segs
}

/// The depth-error sentinel: err_at's path reconstruction runs at the
/// ERROR index — the driver never mutates the source for errors (all
/// error construction is `&self`; the index used for the path is the
/// one passed in).
pub struct Reader<'i> {
    src: StructuralSource<'i>,
    pending: Option<Tok>,
    depth: u32,
    max_depth: u32,
    /// The skip recognizer's stack, kept so a skipped container costs no
    /// allocation after the first.
    skip_stack: Vec<u16>,
    /// Set by `begin_object` on an object with members and cleared by
    /// the `next_key` that takes the first: the two places a key may
    /// stand are different rules of the grammar.
    first_key: bool,
    /// The input-lifetime marker (borrowing reads flow through
    /// `borrow_range`/`text_at`, both returning `&'i str`).
    _marker: std::marker::PhantomData<&'i ()>,
}

impl<'i> Reader<'i> {
    /// A reader over `input`, scanned whole here: a byte no token
    /// begins with is this call's error.
    pub fn new(input: &'i str) -> Result<Self, Error> {
        Ok(Reader {
            src: StructuralSource::new(input)?,
            pending: None,
            depth: 0,
            max_depth: 128,
            skip_stack: Vec::new(),
            first_key: false,
            _marker: std::marker::PhantomData,
        })
    }

    pub fn with_max_depth(mut self, max: u32) -> Self {
        self.max_depth = max;
        self
    }

    // --- errors (all &self: coexist with text borrows) -----------

    /// The error renderer: the path is reconstructed here (cold) —
    /// from the source's CURRENT index (driver flows) — the lowering
    /// passes its own index through [`Self::err_at`].
    fn render_err(
        &self,
        index_for_path: usize,
        offset: usize,
        what: impl std::fmt::Display,
    ) -> Error {
        let segs = self.src.path_here(index_for_path);
        let mut p = String::new();
        for (key, idx) in &segs {
            if key.is_empty() {
                if let Some(i) = idx {
                    p.push_str(&format!("[{i}]"));
                }
                continue;
            }
            if !p.is_empty() {
                p.push('.');
            }
            p.push_str(key);
        }
        if p.is_empty() {
            Error::syntax(offset, what)
        } else {
            Error::syntax(offset, format!("{what} (path: .{p})"))
        }
    }

    pub fn error_here(&self, what: impl std::fmt::Display) -> Error {
        let offset = self.src.offset();
        self.render_err(self.src.index(), offset, what)
    }

    /// An error at token index `p` (the lowering's channel): the
    /// offset is the token's start, the path reconstructed at `p`.
    pub(crate) fn err_at(&self, p: usize, what: impl std::fmt::Display) -> Error {
        let offset = self
            .src
            .pairs()
            .get(p)
            .map_or(self.src.input().len(), |&(s, _)| s as usize);
        self.render_err(p, offset, what)
    }

    // --- the raw protocol (the lowering's data) -------------------

    #[inline]
    pub fn pos(&self) -> usize {
        // A pushed-back token occupies the index space one before
        // the source's — the lowering's arithmetic stays true.
        self.src.index() - usize::from(self.pending.is_some())
    }

    #[inline]
    pub(crate) fn set_pos(&mut self, p: usize) {
        self.pending = None;
        self.src.set_index(p);
    }

    #[inline]
    pub(crate) fn text_range(&self, s: u32, e: u32) -> &str {
        &self.src.input()[s as usize..e as usize]
    }

    #[doc(hidden)]
    #[inline]
    pub fn byte_at(&self, s: u32) -> u8 {
        self.src.input().as_bytes()[s as usize]
    }

    #[doc(hidden)]
    /// A range of the input, borrowed for `'i` — the zero-copy reads.
    #[inline]
    pub fn borrow_range(&self, s: u32, e: u32) -> &'i str {
        &self.src.input()[s as usize..e as usize]
    }

    /// A token's text, borrowed for `'i` (the driver tier's borrowing
    /// channel).
    #[inline]
    pub(crate) fn text_at(&self, span: Spanned) -> &'i str {
        &self.src.input()[span.start..span.start + span.len]
    }

    #[doc(hidden)]
    /// Container depth bookkeeping for generated loops (a driver call
    /// per CONTAINER, not per token).
    #[inline]
    pub fn enter(&mut self) -> Result<(), Error> {
        self.depth += 1;
        if self.depth > self.max_depth {
            return Err(self.error_here("nesting limit exceeded"));
        }
        Ok(())
    }

    #[doc(hidden)]
    #[inline]
    pub fn exit(&mut self) {
        self.depth -= 1;
    }

    #[doc(hidden)]
    /// Content-bounds key comparison (pull mode's convention: the
    /// caller computed the inside-the-quotes range already).
    #[inline]
    pub fn key_content_is(&self, ks: u32, ke: u32, lit: &str) -> bool {
        self.text_range(ks, ke) == lit
    }

    // --- pulls ------------------------------------------------------
    // Two tiers over one protocol: the RAW tier (register tokens, no
    // Result — the derive's hot path; the ABI receipts in
    // BENCHMARKS.md) and the driver tier (Result<Option<Spanned>>,
    // hand readers and the derive's slow twin).

    #[doc(hidden)]
    /// One token in registers — the walk's heartbeat. Infallible:
    /// [`TK_END`] means end-of-input or a stuck byte, and the walk's
    /// next check flows into [`Self::tok_err`], which surfaces the
    /// recorded lexer error (or the EOF message) exactly as a
    /// `Result`-returning pull would have.
    #[inline]
    pub fn pull_raw(&mut self) -> Tok {
        match self.pending.take() {
            Some(t) => t,
            None => self.src.next_tok(),
        }
    }

    #[doc(hidden)]
    /// Peeks the next token without consuming (register tier).
    #[inline]
    pub fn peek_raw(&mut self) -> Tok {
        match self.pending {
            Some(t) => t,
            None => {
                let t = self.src.next_tok();
                if !t.is_end() {
                    self.pending = Some(t);
                }
                t
            }
        }
    }

    #[doc(hidden)]
    /// The mismatch/end error for a raw-pulled token: the lexer's own
    /// error when the pull stuck, the EOF message at end of input,
    /// otherwise `what, found `<tok>`` — message-identical to the
    /// `Result` tier, pinned by the traps.
    pub fn tok_err(&mut self, t: Tok, what: &str) -> Error {
        if t.is_end() {
            return self.error_here("expected a value, found end of input");
        }
        let found = self.text_i(t);
        self.err_tok(
            t,
            format!("{what}, found `{}`", found.escape_debug()),
        )
    }

    #[doc(hidden)]
    /// [`Self::tok_err`] for what the grammar says could have been there.
    /// Not `#[cold]`, which `tok_err` isn't either: marked cold, the
    /// derived walks that call it read number arrays about a tenth slower
    /// (BENCHMARKS.md, "Readers on the grammar's choices").
    pub fn expected_err(&mut self, t: Tok, what: &str) -> Error {
        self.tok_err(t, &format!("expected {what}"))
    }

    #[doc(hidden)]
    /// The error for a step of `json_grammar::steps` that refused the
    /// token standing next: the lexer's own if the scan stuck there, and
    /// otherwise what the grammar wanted, in its words, and what it found.
    pub fn refused(&mut self, r: &crate::grammar::json_grammar::steps::Refused) -> Error {
        let t = self.peek_raw();
        self.expected_err(t, r.words)
    }

    #[doc(hidden)]
    /// [`Self::refused`] for a step that was handed a token already
    /// pulled and refused it.
    pub fn refused_held(&mut self, (r, t): (&crate::grammar::json_grammar::steps::Refused, Tok)) -> Error {
        self.expected_err(t, r.words)
    }

    /// An error at a raw token's position (custom message — the
    /// number-parse failure path).
    pub(crate) fn err_tok(&self, t: Tok, what: impl std::fmt::Display) -> Error {
        self.render_err(self.src.index(), t.start as usize, what)
    }

    #[doc(hidden)]
    /// A rewind checkpoint for the untagged tier: the cursor
    /// position, the walk's depth, and the maintained path stack's
    /// length — everything a failed variant try may have advanced.
    #[inline]
    pub fn checkpoint(&self) -> (usize, u32) {
        (self.pos(), self.depth)
    }

    #[doc(hidden)]
    /// Rewinds to a [`Self::checkpoint`]: position and depth.
    #[inline]
    pub fn rewind(&mut self, mark: (usize, u32)) {
        self.set_pos(mark.0);
        self.depth = mark.1;
    }

    /// The driver tier's pull, over the same protocol.
    #[inline]
    fn pull_opt(&mut self) -> Result<Option<Spanned>, Error> {
        let t = self.pull_raw();
        if t.is_end() {
            return Ok(None);
        }
        Ok(Some(Spanned {
            kind: t.kind as usize,
            start: t.start as usize,
            len: t.len as usize,
        }))
    }

    pub fn next_token(&mut self) -> Result<Option<Spanned>, Error> {
        self.pull_opt()
    }

    /// The driver tier's error for a token that isn't `what`: the lexer's
    /// own where the scan stuck, the end of input said as such.
    fn not(&mut self, t: Tok, what: &str) -> Error {
        if t.is_end() {
            return self.error_here(format!("expected {what}, found end of input"));
        }
        self.found(Spanned { kind: t.kind as usize, start: t.start as usize, len: t.len as usize }, what)
    }

    /// [`Self::not`] where the end of input has words of its own.
    fn not_or_end(&mut self, t: Tok, what: &str, at_end: &str) -> Error {
        if t.is_end() {
            return self.error_here(at_end);
        }
        self.not(t, what)
    }

    #[cold]
    fn found(&self, t: Spanned, what: &str) -> Error {
        let found = self.src.text(t);
        self.error_here(format!("expected {what}, found `{}`", found.escape_debug()))
    }

    /// Consumes `{`; `false` when the object is empty (`}` consumed,
    /// depth released). A non-`}` lookahead token is pushed back.
    pub fn begin_object(&mut self) -> Result<bool, Error> {
        self.enter()?;
        let t = st::pull(self);
        let Ok(st::Choice_value::object(open)) = st::begin_value().choose(t.kind()) else {
            return Err(self.not(t.tok(), "'{'"));
        };
        let members = driver_accept!(self, open, t).enter();
        let t = st::pull(self);
        match members.choose(t.kind()) {
            Ok(st::Choice_members::nil(close)) => {
                driver_accept!(self, close, t);
                self.depth -= 1;
                Ok(false)
            }
            _ if t.kind() == TK_END => Err(self.not_or_end(t.tok(), "", "expected '}' or a key")),
            // A key, or what `next_key` will refuse as none.
            _ => {
                self.pending = Some(t.tok());
                self.first_key = true;
                Ok(true)
            }
        }
    }

    /// The next key's raw token (the `:` consumed), or `None` at `}`.
    /// After [`Self::begin_object`] it is the first member; after a value
    /// it is what the grammar allows after a member, a `,` and then a key
    /// or the `}`. Either way it then stands before a pair with the rest
    /// of the members to come, and reads the key and the colon from there.
    pub fn next_key(&mut self) -> Result<Option<Spanned>, Error> {
        let before = if std::mem::take(&mut self.first_key) {
            st::begin_members1().only()
        } else {
            let s = st::pull(self);
            match st::begin_members_rest().choose(s.kind()) {
                Ok(st::Choice_members_rest::more(comma)) => driver_accept!(self, comma, s).enter().only(),
                // The `}` is the object's, which is read across calls and
                // has no position here to take it.
                Ok(st::Choice_members_rest::nil(_)) => {
                    self.depth -= 1;
                    return Ok(None);
                }
                Err(refused) => return Err(self.not(s.tok(), refused.words)),
            }
        };
        let t = st::pull(self);
        let st::Choice_pair::pair(key) = match before.enter().choose(t.kind()) {
            Ok(pair) => pair,
            Err(refused) => return Err(self.not(t.tok(), refused.words)),
        };
        let (t, colon) = driver_accept!(self, key, t);
        // What follows is the value, and the caller's to read.
        let _value = driver_accept!(self, colon, st::pull(self));
        Ok(Some(Spanned { kind: t.kind as usize, start: t.start as usize, len: t.len as usize }))
    }

    pub fn key_is(&self, span: Spanned, lit: &str) -> bool {
        let raw = self.src.text(span);
        raw.len() >= 2
            && !raw.as_bytes().contains(&b'\\')
            && &raw[1..raw.len() - 1] == lit
    }

    pub fn decode_key(&self, span: Spanned) -> Result<String, Error> {
        let raw = self.src.text(span);
        crate::string::unescape(&raw[1..raw.len() - 1])
            .map(|k| k.into_owned())
            .map_err(|e| Error::syntax(span.start + 1, e.to_string()))
    }

    /// Consumes `[`; `false` when the array is empty.
    pub fn begin_array(&mut self) -> Result<bool, Error> {
        self.enter()?;
        let t = st::pull(self);
        let Ok(st::Choice_value::array(open)) = st::begin_value().choose(t.kind()) else {
            return Err(self.not(t.tok(), "'['"));
        };
        let elements = driver_accept!(self, open, t).enter();
        let t = st::pull(self);
        match elements.choose(t.kind()) {
            Ok(st::Choice_elements::nil(close)) => {
                driver_accept!(self, close, t);
                self.depth -= 1;
                Ok(false)
            }
            _ if t.kind() == TK_END => Err(self.not_or_end(t.tok(), "", "expected ']' or a value")),
            // A value's first token, or what its reader will refuse.
            _ => {
                self.pending = Some(t.tok());
                Ok(true)
            }
        }
    }

    /// `true` when another element follows (the `,` consumed).
    pub fn next_element(&mut self) -> Result<bool, Error> {
        let s = st::pull(self);
        match st::begin_elements_rest().choose(s.kind()) {
            Ok(st::Choice_elements_rest::more(comma)) => {
                // Before a value, the caller's to read.
                let _value = driver_accept!(self, comma, s);
                Ok(true)
            }
            Ok(st::Choice_elements_rest::nil(_)) => {
                self.depth -= 1;
                Ok(false)
            }
            Err(refused) => {
                Err(self.not_or_end(s.tok(), refused.words, "expected ']' or a value, found end of input"))
            }
        }
    }

    pub fn value<T: ReadJson<'i>>(&mut self) -> Result<T, Error> {
        T::read(self)
    }

    /// Pulls one token for a scalar read — consumed on success (the
    /// driver tier; the derive rides [`Self::pull_raw`]).
    #[inline]
    pub fn pull_value(&mut self) -> Result<Spanned, Error> {
        match self.pull_opt() {
            Ok(Some(t)) => Ok(t),
            Ok(None) => Err(self.value_eof_err()),
            Err(e) => Err(e),
        }
    }

    #[cold]
    fn value_eof_err(&self) -> Error {
        self.error_here("expected a value, found end of input")
    }

    /// Peeks the next token's kind and span WITHOUT consuming it (the
    /// driver tier; the derive rides [`Self::peek_raw`]).
    pub fn peek_kind(&mut self) -> Result<(usize, Spanned), Error> {
        let t = self.peek_raw();
        if t.is_end() {
            return Err(self.value_eof_err());
        }
        Ok((t.kind as usize, Spanned {
            kind: t.kind as usize,
            start: t.start as usize,
            len: t.len as usize,
        }))
    }

    #[doc(hidden)]
    /// A token's text borrowed for `'i` (the raw-tier reads).
    #[inline]
    pub fn text_i(&self, t: Tok) -> &'i str {
        &self.src.input()[t.start as usize..(t.start + t.len) as usize]
    }

    #[doc(hidden)]
    /// Pulls one token as [`Spanned`] (hand readers; the walk rides
    /// [`Self::pull_raw`]).
    #[inline]
    pub fn pull(&mut self) -> Result<Spanned, Error> {
        self.pull_value()
    }

    #[doc(hidden)]
    /// An error at a pulled token's position (the raw-tier channel:
    /// the offset is the token's start; the path from the source).
    #[inline]
    pub fn err_span(&self, t: Tok, what: impl std::fmt::Display) -> Error {
        self.render_err(self.src.index(), t.start as usize, what)
    }

    #[doc(hidden)]
    pub fn consume_peeked(&mut self) {
        self.pending = None;
    }

    pub(crate) fn span_text(&mut self, span: Spanned) -> &str {
        self.src.text(span)
    }

    /// Skips one value: the grammar's own recognizer for `value`, emitted
    /// by `grammar!` from the parse plan, so a value nobody reads is held
    /// to the same syntax as one somebody does. It reads the kinds alone.
    pub fn skip_value(&mut self) -> Result<(), Error> {
        use crate::grammar::json_grammar::{skip_value, skip_value_expected};
        // A peeked token is given back: the recognizer reads kinds from
        // where the reader stands.
        let at = self.pos();
        self.pending = None;
        let mut s = parso_core::source::KindSlice { kinds: &self.src.kinds, at };
        let failed = skip_value(&mut s, &mut self.skip_stack);
        self.src.i = s.at;
        match failed {
            Ok(()) => Ok(()),
            Err(state) => {
                let t = self.pull_raw();
                let what = format!("expected {}", crate::grammar::expected_list(skip_value_expected(state)));
                Err(self.tok_err(t, &what))
            }
        }
    }
}

impl<'i> parso_core::source::Kinds for Reader<'i> {
    #[inline(always)]
    fn peek_kind(&mut self) -> u8 {
        self.peek_raw().kind
    }

    #[inline(always)]
    fn advance(&mut self) {
        self.pending = None;
    }
}

impl<'i> parso_core::source::Toks for Reader<'i> {
    #[inline(always)]
    fn take(&mut self) -> Tok {
        self.pull_raw()
    }
}
