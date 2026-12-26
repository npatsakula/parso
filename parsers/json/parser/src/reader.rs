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
//! (docs/readers.md): each place inside a production is a type whose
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

use crate::grammar::json::grammar::steps as st;
use crate::{Error, ErrorKind, Json, Read};
use parso_core::syntax::Lexing;
use parso_core::lex::Spanned;
use parso_core::read::{Batch, Lookahead};
use parso_core::source::{Tok, TK_END};
use std::borrow::Cow;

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

/// Path reconstruction: the tokens before an error replayed, tracking
/// open containers — objects set key segments from their key tokens,
/// arrays count elements (rendered as `[i]` on the segment before them,
/// the field the array is the value of). Where it stands is kept, so a
/// replay can go on from it.
#[derive(Clone, Default)]
pub(crate) struct PathAt {
    /// The tokens replayed.
    at: usize,
    /// For each container open, whether it is an object.
    objects: Vec<bool>,
    segs: Vec<(String, Option<usize>)>,
    expect_key: bool,
}

impl PathAt {
    /// Replays the tokens from where it stands to `to`, and gives where
    /// it stood at `keep` if it passed it.
    fn replay(&mut self, spans: &[(u32, u32)], kinds: &[u8], to: usize, input: &str, keep: usize) -> Option<PathAt> {
        // Which tokens open, close and separate, by the scanner's names: this
        // is no reader, it replays a prefix the reader already took.
        use crate::grammar::json::token as tk;
        let mut kept = None;
        let to = to.min(spans.len());
        while self.at < to {
            if self.at == keep {
                kept = Some(self.clone());
            }
            let (s, e) = spans[self.at];
            match kinds[self.at] {
                tk::K_LBrace => {
                    self.objects.push(true);
                    self.segs.push((String::new(), None));
                    self.expect_key = true;
                }
                tk::K_LBracket => {
                    self.objects.push(false);
                    self.segs.push((String::new(), Some(0)));
                }
                tk::K_RBrace | tk::K_RBracket => {
                    self.objects.pop();
                    self.segs.pop();
                }
                tk::K_Str => {
                    if self.objects.last() == Some(&true) && self.expect_key {
                        let key = &input[s as usize + 1..e as usize - 1];
                        if let Some(last) = self.segs.last_mut() {
                            last.0 = key.to_string();
                        }
                        self.expect_key = false;
                    }
                }
                tk::K_Comma => {
                    if self.objects.last() == Some(&false) {
                        if let Some(last) = self.segs.last_mut() {
                            last.1 = Some(last.1.map_or(0, |i| i + 1));
                        }
                    } else {
                        if let Some(last) = self.segs.last_mut() {
                            last.0.clear();
                        }
                        self.expect_key = true;
                    }
                }
                _ => {}
            }
            self.at += 1;
        }
        if self.at == keep {
            kept = Some(self.clone());
        }
        kept
    }
}

/// The depth-error sentinel: err_at's path reconstruction runs at the
/// ERROR index — the driver never mutates the source for errors (all
/// error construction is `&self`; the index used for the path is the
/// one passed in).
pub struct Reader<'i> {
    /// The document's tokens, scanned whole, and the place among them.
    src: Batch<'i>,
    depth: u32,
    max_depth: u32,
    /// The skip recognizer's stack, kept so a skipped container costs no
    /// allocation after the first.
    skip_stack: Vec<u16>,
    /// Set by `begin_object` on an object with members and cleared by
    /// the `next_key` that takes the first: the two places a key may
    /// stand are different rules of the grammar.
    first_key: bool,
    /// What an untagged enum's tries have read again, kept across a rewind.
    rereads: parso_core::read::Rereads,
    /// A replay of the tokens for an error's path, kept where the last
    /// untagged enum's tries began (`floor`): the paths of the errors
    /// its tries throw away go on from it, and not from the first token.
    path: std::cell::RefCell<Option<Box<PathAt>>>,
    floor: usize,
}

// The token buffers of the last reader a thread dropped, for the next
// it makes: a document a line, a log's payloads or a file of them, is
// then read with no allocation after the first. Only buffers, and only
// small ones: nothing a reader decides is here.
thread_local! {
    static SPARE: std::cell::Cell<(Vec<(u32, u32)>, Vec<u8>)> = const { std::cell::Cell::new((Vec::new(), Vec::new())) };
}

/// The most tokens a thread keeps buffers for, nine bytes each.
const SPARE_TOKENS: usize = 1 << 14;

impl Drop for Reader<'_> {
    fn drop(&mut self) {
        let (spans, kinds) = self.src.take_buffers();
        if kinds.capacity() <= SPARE_TOKENS && spans.capacity() <= SPARE_TOKENS {
            // A thread being torn down has nowhere to keep them.
            let _ = SPARE.try_with(|spare| spare.set((spans, kinds)));
        }
    }
}

impl<'i> Reader<'i> {
    /// A reader over `input`, scanned whole here: a byte no token
    /// begins with is this call's error.
    pub fn new(input: &'i str) -> Result<Self, Error> {
        // The buffers of the reader this thread dropped last, if it kept them.
        let (mut spans, mut kinds) = SPARE.take();
        crate::grammar::json::token::structural_into(input, &mut spans, &mut kinds).map_err(|e| e.into_syntax(input.len()))?;
        Ok(Reader {
            src: Batch::new(input, spans, kinds),
            depth: 0,
            max_depth: <crate::Json as crate::Format>::LIMITS.depth_u32(),
            skip_stack: Vec::new(),
            first_key: false,
            rereads: Default::default(),
            path: Default::default(),
            floor: 0,
        })
    }

    /// A reader over `input` read as JSONC ([`crate::jsonc`]): its
    /// comments and trailing commas are gone from the tokens it gives,
    /// which are then JSON's, and any reader of JSON reads them.
    pub fn jsonc(input: &'i str) -> Result<Self, Error> {
        let (spans, kinds) = crate::jsonc::scan(input)?;
        Ok(Reader {
            src: Batch::new(input, spans, kinds),
            depth: 0,
            max_depth: <crate::Json as crate::Format>::LIMITS.depth_u32(),
            skip_stack: Vec::new(),
            first_key: false,
            rereads: Default::default(),
            path: Default::default(),
            floor: 0,
        })
    }

    /// The same cursor under `limits`: containers nest as deep as
    /// `limits.depth`.
    pub fn with_limits(mut self, limits: parso_format::Limits) -> Self {
        self.max_depth = limits.depth_u32();
        self
    }

    // --- errors (all &self: coexist with text borrows) -----------

    /// The containers open before the token `to`, each its key or index:
    /// replayed from the kept replay where it is not past `to`, which then
    /// is kept where the tries of the last untagged enum began.
    #[cold]
    fn path_to(&self, to: usize) -> Vec<(String, Option<usize>)> {
        let mut slot = self.path.borrow_mut();
        let kept = slot.get_or_insert_with(|| Box::new(PathAt::default()));
        let mut walk = if kept.at <= to { (**kept).clone() } else { PathAt::default() };
        if let Some(at_floor) = walk.replay(self.src.spans(), self.src.kinds(), to, self.src.input(), self.floor) {
            **kept = at_floor;
        }
        walk.segs
    }

    /// The error renderer: the path is reconstructed here (cold) —
    /// from the source's CURRENT index (driver flows) — the lowering
    /// passes its own index through [`Self::err_at`].
    #[cold]
    fn render_err(&self, kind: ErrorKind, index_for_path: usize, offset: usize) -> Error {
        Self::in_path(Error::at(offset, kind), self.path_to(index_for_path))
    }

    fn in_path(mut e: Error, segs: Vec<(String, Option<usize>)>) -> Error {
        for (key, idx) in segs.into_iter().rev() {
            e = match (key.is_empty(), idx) {
                (true, Some(i)) => e.in_index(i),
                (true, None) => e,
                (false, _) => e.in_field(key),
            };
        }
        e
    }

    /// An error made outside the reader, a conversion's (`try_from`, an
    /// adapter's), given the path to where it stands, as the
    /// reader's own are: ``at `listeners[1].port` ``.
    #[cold]
    pub(crate) fn placed(&self, e: Error) -> Error {
        match e.offset() {
            Some(at) if e.path().is_empty() && matches!(e.kind(), ErrorKind::Custom { .. }) => Self::in_path(e, self.path_to(self.tok_index(at))),
            // One of a string's text, an adapter's: past the token's first byte.
            Some(at) if e.path().is_empty() => match self.tok_index(at).checked_sub(1) {
                Some(i) if at < self.src.spans()[i].1 as usize => Self::in_path(e, self.path_to(i)),
                _ => e,
            },
            _ => e,
        }
    }

    /// A syntax error at the next token, with the path to it:
    /// `expected` where `found` stands.
    #[cold]
    pub fn error_here(&self, expected: impl Into<crate::Expected>, found: impl Into<crate::Found>) -> Error {
        let e = Error::syntax(0, expected, found);
        self.error_of(e.kind().clone())
    }

    /// An error of `kind` at the next token, with the path to it.
    #[cold]
    pub fn error_of(&self, kind: ErrorKind) -> Error {
        let offset = self.src.pos();
        self.render_err(kind, self.src.index(), offset)
    }

    /// The index of the token that starts at the byte `start`: the one a
    /// reader just pulled, whose error is about it and not the next. A
    /// path is the one to that token, so a `,` refused where an item
    /// should be is in the item it stands for and not the one after it.
    #[cold]
    fn tok_index(&self, start: usize) -> usize {
        self.src.spans().partition_point(|&(s, _)| (s as usize) < start)
    }

    /// An error of `kind` about the key token at `start`, `len` bytes of
    /// it with its quotes: drawn under the key, the path the one to the
    /// object it is in.
    #[cold]
    pub fn error_at_key(&self, start: usize, len: usize, kind: ErrorKind) -> Error {
        let mut segs = self.path_to(self.tok_index(start));
        // The innermost is the object's own, still at the key before
        // this one: the key is no place inside the object, it is the
        // object's.
        segs.pop();
        let mut e = Error::new(kind).with_span(start..start + len);
        for (key, idx) in segs.into_iter().rev() {
            e = match (key.is_empty(), idx) {
                (true, Some(i)) => e.in_index(i),
                (true, None) => e,
                (false, _) => e.in_field(key),
            };
        }
        e
    }

    /// An error of `kind` at the token that starts at `start`, with the
    /// path to it.
    #[cold]
    pub(crate) fn err_tok(&self, start: usize, kind: ErrorKind) -> Error {
        self.render_err(kind, self.tok_index(start), start)
    }

    /// An error at token index `p` (the lowering's channel): the
    /// offset is the token's start, the path reconstructed at `p`.
    pub(crate) fn err_at(&self, p: usize, kind: ErrorKind) -> Error {
        let offset = self
            .src
            .spans()
            .get(p)
            .map_or(self.src.input().len(), |&(s, _)| s as usize);
        self.render_err(kind, p, offset)
    }

    // --- the raw protocol (the lowering's data) -------------------

    #[inline]
    pub fn pos(&self) -> usize {
        self.src.index()
    }

    #[inline]
    pub(crate) fn set_pos(&mut self, p: usize) {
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
    /// The input from the byte `start` to the end of the last token
    /// taken: what was read since a token that started there.
    #[inline]
    pub fn raw_since(&self, start: u32) -> &'i str {
        let end = match self.src.index() {
            0 => start,
            i => self.src.spans()[i - 1].1,
        };
        &self.src.input()[start as usize..end as usize]
    }

    #[doc(hidden)]
    /// Where the next token starts, in bytes.
    #[inline]
    pub fn byte_pos(&self) -> u32 {
        self.src.token().start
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
            return Err(self.too_deep());
        }
        Ok(())
    }

    /// Past the nesting limit: the error, its kind made here and not in
    /// the caller's frame.
    #[cold]
    #[inline(never)]
    fn too_deep(&self) -> Error {
        self.error_of(ErrorKind::Limit { what: "nesting", limit: self.max_depth as usize })
    }

    #[doc(hidden)]
    #[inline]
    pub fn exit(&mut self) {
        self.depth -= 1;
    }

    /// The kind of the value ahead, `parso_format::kind`'s bits:
    /// what an untagged enum tries its variants by. Any where none is.
    #[doc(hidden)]
    pub fn value_kind(&self) -> u16 {
        use crate::grammar::json::grammar::{choose_value, Prod};
        use parso_format::kind;
        match choose_value(self.src.token().kind) {
            Some(Prod::null) => kind::NULL,
            Some(Prod::r#true | Prod::r#false) => kind::BOOL,
            Some(Prod::number) => kind::NUMBER,
            Some(Prod::string) => kind::TEXT,
            Some(Prod::array) => kind::ARRAY,
            Some(Prod::object) => kind::MAP,
            _ => kind::ANY,
        }
    }

    /// After an untagged enum's variant failed with `e`: back to `mark`,
    /// a [`Self::checkpoint`], for the next to try; but not past a
    /// limit, and what the tries read again charged
    /// (`parso_core::read::Rereads`, here in tokens).
    #[doc(hidden)]
    #[cold]
    pub fn retry(&mut self, mark: (usize, u32), e: Error) -> Result<(), Error> {
        if matches!(e.kind(), ErrorKind::Limit { .. }) {
            return Err(e);
        }
        self.rereads.charge(mark.0, self.pos()).map_err(|e| e.with_span(self.byte_pos() as usize..self.byte_pos() as usize))?;
        self.floor = mark.0;
        self.rewind(mark);
        Ok(())
    }

    /// Back to `mark` to read again what a tagged enum's search for its
    /// tag passed over, charged as [`Self::retry`] charges.
    #[doc(hidden)]
    #[cold]
    pub fn reread(&mut self, mark: (usize, u32)) -> Result<(), Error> {
        self.rereads.charge(mark.0, self.pos()).map_err(|e| e.with_span(self.byte_pos() as usize..self.byte_pos() as usize))?;
        self.rewind(mark);
        Ok(())
    }

    #[doc(hidden)]
    /// Content-bounds key comparison (pull mode's convention: the
    /// caller computed the inside-the-quotes range already).
    #[inline]
    pub fn key_content_is(&self, ks: u32, ke: u32, lit: &str) -> bool {
        self.text_range(ks, ke) == lit
    }

    #[doc(hidden)]
    /// The bytes of a key after its first, from `ks` its first: the rest
    /// of a field's name, where its first byte and its length are already
    /// the field's. A rest of a known length is compared as a few loads.
    #[inline(always)]
    pub fn key_rest_is<const N: usize>(&self, ks: u32, rest: &[u8; N]) -> bool {
        let at = ks as usize + 1;
        match self.src.input().as_bytes().get(at..at + N) {
            Some(key) => key == rest,
            None => false,
        }
    }

    #[doc(hidden)]
    /// [`Self::key_rest_is`] for a name of eight bytes or fewer, whose
    /// first byte and length are already the key's: the eight bytes from
    /// `ks` under `mask` are the name's `word`, one load where the input
    /// goes on that far, as it does but for a key at its very end.
    #[inline(always)]
    pub fn key_word_is<const N: usize>(&self, ks: u32, word: u64, mask: u64, rest: &[u8; N]) -> bool {
        let at = ks as usize;
        match self.src.input().as_bytes().get(at..at + 8) {
            Some(eight) => u64::from_le_bytes(eight.try_into().unwrap()) & mask == word,
            None => self.key_rest_is(ks, rest),
        }
    }

    // --- pulls ------------------------------------------------------
    // Two tiers over one protocol: the RAW tier (register tokens, no
    // Result — the derive's hot path) and the driver tier (Result<Option<Spanned>>,
    // hand readers and the derive's slow twin).

    #[doc(hidden)]
    /// One token in registers — the walk's heartbeat. Infallible:
    /// [`TK_END`] means end-of-input or a stuck byte, and the walk's
    /// next check flows into [`Self::tok_err`], which surfaces the
    /// recorded lexer error (or the EOF message) exactly as a
    /// `Result`-returning pull would have.
    #[inline]
    pub fn pull_raw(&mut self) -> Tok {
        let t = self.src.token();
        self.src.bump();
        t
    }

    #[doc(hidden)]
    /// Peeks the next token without consuming (register tier).
    #[inline]
    pub fn peek_raw(&mut self) -> Tok {
        self.src.token()
    }

    #[doc(hidden)]
    /// The mismatch/end error for a raw-pulled token: the lexer's own
    /// error when the pull stuck, the EOF message at end of input,
    /// otherwise `expected <what>, found `<tok>`` — message-identical
    /// to the `Result` tier, pinned by the traps.
    #[cold]
    #[inline(never)]
    pub fn tok_err(&mut self, t: Tok, what: &str) -> Error {
        self.tok_err_expected(t, names(what))
    }

    #[cold]
    fn tok_err_expected(&mut self, t: Tok, expected: crate::Expected) -> Error {
        if t.is_end() {
            return self.value_eof_err();
        }
        let found = crate::Found::Text(shown(self.text_i(t)));
        let kind = ErrorKind::Syntax { expected, found, contexts: Vec::new() };
        self.err_tok(t.start as usize, kind)
    }

    #[doc(hidden)]
    /// The error where a value of `what` should be and `t` stands: an
    /// [`ErrorKind::Type`] if `t` begins a value of another kind, and a
    /// syntax error of what the grammar could have read there, a value,
    /// if it begins none: `[1, 2,, 3]`'s second comma is no number
    /// because it is no value.
    #[cold]
    pub fn type_err(&mut self, t: Tok, what: &str) -> Error {
        use crate::grammar::json::grammar as g;
        match g::choose_value(t.kind as u8) {
            Some(_) if !t.is_end() => {
                let found = format!("`{}`", shown(self.text_i(t)));
                let kind = ErrorKind::Type { expected: what.to_string().into(), found: found.into() };
                self.err_tok(t.start as usize, kind)
            }
            _ => self.tok_err(t, g::choose_value_expected_text()),
        }
    }

    #[doc(hidden)]
    /// [`Self::tok_err`] for what the grammar says could have been there.
    /// Not `#[cold]`, which `tok_err` isn't either: marked cold, the
    /// derived walks that call it read number arrays slower (measured;
    /// BENCHMARKS.md history, "Readers on the grammar's choices").
    #[cold]
    #[inline(never)]
    pub fn expected_err(&mut self, t: Tok, what: &str) -> Error {
        self.tok_err(t, what)
    }

    #[doc(hidden)]
    /// The error for a step of `json_grammar::steps` that refused the
    /// token standing next: the lexer's own if the scan stuck there, and
    /// otherwise what the grammar wanted, in its words, and what it found.
    pub fn refused(&mut self, r: &crate::grammar::json::grammar::steps::Refused) -> Error {
        let t = self.peek_raw();
        self.expected_err(t, r.words)
    }

    #[doc(hidden)]
    /// [`Self::refused`] for a step that was handed a token already
    /// pulled and refused it.
    #[cold]
    #[inline(never)]
    pub fn refused_held(&mut self, (r, t): (&crate::grammar::json::grammar::steps::Refused, Tok)) -> Error {
        self.expected_err(t, r.words)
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
    #[cold]
    #[inline(never)]
    fn not(&mut self, t: Tok, what: &str) -> Error {
        if t.is_end() {
            return self.error_of(ErrorKind::Eof { expected: names(what), open: None });
        }
        self.found(Spanned { kind: t.kind as usize, start: t.start as usize, len: t.len as usize }, what)
    }

    /// [`Self::not`] at a value's place: a value of another kind is an
    /// [`ErrorKind::Type`].
    #[cold]
    fn not_value(&mut self, t: Tok, what: &str) -> Error {
        match crate::grammar::json::grammar::choose_value(t.kind as u8) {
            Some(_) if !t.is_end() => self.type_err(t, what),
            _ => self.not(t, what),
        }
    }

    /// [`Self::not`] where the end of input has words of its own.
    #[cold]
    #[inline(never)]
    fn not_or_end(&mut self, t: Tok, what: &str, at_end: &str) -> Error {
        if t.is_end() {
            return self.error_of(ErrorKind::Eof { expected: names(at_end), open: None });
        }
        self.not(t, what)
    }

    #[cold]
    fn found(&self, t: Spanned, what: &str) -> Error {
        let found = crate::Found::Text(shown(self.text_at(t)));
        self.err_tok(t.start, ErrorKind::Syntax { expected: names(what), found, contexts: Vec::new() })
    }

    /// Consumes `{`; `false` when the object is empty (`}` consumed,
    /// depth released). A non-`}` lookahead token is pushed back.
    pub fn begin_object(&mut self) -> Result<bool, Error> {
        self.enter()?;
        let t = st::pull(self);
        let Ok(st::Choice_value::object(open)) = st::begin_value().choose(t.kind()) else {
            return Err(self.not_value(t.tok(), "'{'"));
        };
        let members = driver_accept!(self, open, t).enter();
        let t = st::pull(self);
        match members.choose(t.kind()) {
            Ok(st::Choice_members::nil(close)) => {
                driver_accept!(self, close, t);
                self.depth -= 1;
                Ok(false)
            }
            _ if t.kind() == TK_END => Err(self.not_or_end(t.tok(), "", "'}' or a key")),
            // A key, or what `next_key` will refuse as none, given back.
            _ => {
                self.src.set_index(self.src.index() - 1);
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
        let raw = self.text_at(span);
        raw.len() >= 2
            && crate::string::backslash(raw.as_bytes(), 0).is_none()
            && &raw[1..raw.len() - 1] == lit
    }

    /// The key's text: borrowed from the input where it has no escape,
    /// owned where it has — the `Cow` [`unescape`](crate::string::unescape)
    /// gives — so a `&str` key borrows what a `&str` value does.
    pub fn decode_key(&self, span: Spanned) -> Result<Cow<'i, str>, Error> {
        let raw = self.text_at(span);
        crate::string::unescape(&raw[1..raw.len() - 1]).map_err(|e| e.with_span(span.start + 1..span.start + 1))
    }

    /// Consumes `[`; `false` when the array is empty.
    pub fn begin_array(&mut self) -> Result<bool, Error> {
        self.enter()?;
        let t = st::pull(self);
        let Ok(st::Choice_value::array(open)) = st::begin_value().choose(t.kind()) else {
            return Err(self.not_value(t.tok(), "'['"));
        };
        let elements = driver_accept!(self, open, t).enter();
        let t = st::pull(self);
        match elements.choose(t.kind()) {
            Ok(st::Choice_elements::nil(close)) => {
                driver_accept!(self, close, t);
                self.depth -= 1;
                Ok(false)
            }
            _ if t.kind() == TK_END => Err(self.not_or_end(t.tok(), "", "']' or a value")),
            // A value's first token, or what its reader will refuse, given back.
            _ => {
                self.src.set_index(self.src.index() - 1);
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
                Err(self.not_or_end(s.tok(), refused.words, "']' or a value"))
            }
        }
    }

    pub fn value<T: Read<'i, Json>>(&mut self) -> Result<T, Error> {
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
        self.error_of(ErrorKind::Eof { expected: names("a value"), open: None })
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
    #[cold]
    pub fn err_span(&self, t: Tok, kind: ErrorKind) -> Error {
        self.err_tok(t.start as usize, kind)
    }

    #[doc(hidden)]
    pub fn consume_peeked(&mut self) {
        self.src.bump();
    }

    pub(crate) fn span_text(&mut self, span: Spanned) -> &str {
        self.text_at(span)
    }

    /// Skips one value: the grammar's own recognizer for `value`, emitted
    /// by `grammar!` from the parse plan, so a value nobody reads is held
    /// to the same syntax as one somebody does. It reads the kinds alone.
    pub fn skip_value(&mut self) -> Result<(), Error> {
        use crate::grammar::json::grammar::{skip_value, skip_value_expected};
        use crate::grammar::json::token as tk;
        struct BoundedKinds<'k> {
            kinds: &'k [u8],
            at: usize,
            depth: u32,
            max_depth: u32,
            too_deep: bool,
        }
        impl parso_core::source::Kinds for BoundedKinds<'_> {
            #[inline(always)]
            fn peek_kind(&mut self) -> u8 {
                if self.too_deep {
                    return TK_END;
                }
                self.kinds.get(self.at).copied().unwrap_or(TK_END)
            }
            #[inline(always)]
            fn advance(&mut self) {
                let Some(&k) = self.kinds.get(self.at) else { return };
                if k == tk::K_LBrace || k == tk::K_LBracket {
                    match self.depth.checked_add(1) {
                        Some(next) if next <= self.max_depth => self.depth = next,
                        _ => {
                            self.too_deep = true;
                            return;
                        }
                    }
                } else if k == tk::K_RBrace || k == tk::K_RBracket {
                    self.depth = self.depth.saturating_sub(1);
                }
                self.at += 1;
            }
        }
        let mut s = BoundedKinds {
            kinds: self.src.kinds(),
            at: self.src.index(),
            depth: self.depth,
            max_depth: self.max_depth,
            too_deep: false,
        };
        let failed = skip_value(&mut s, &mut self.skip_stack);
        let at = s.at;
        let too_deep = s.too_deep;
        self.src.set_index(at);
        if too_deep {
            return Err(self.too_deep());
        }
        match failed {
            Ok(()) => Ok(()),
            Err(state) => {
                let t = self.pull_raw();
                let names = crate::grammar::expected_names(skip_value_expected(state));
                Err(self.tok_err_expected(t, crate::Expected::Names(names.into_iter().map(Into::into).collect())))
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
        self.src.bump();
    }
}

impl<'i> parso_core::source::Toks for Reader<'i> {
    #[inline(always)]
    fn take(&mut self) -> Tok {
        self.pull_raw()
    }
}

/// What the grammar or a reader names as expected, as the error keeps it.
/// A token's text as an error shows it: as it is, a control character
/// escaped.
pub(crate) fn shown(text: &str) -> String {
    text.chars().fold(String::new(), |mut out, c| {
        match c.is_control() {
            true => out.extend(c.escape_debug()),
            false => out.push(c),
        }
        out
    })
}

fn names(what: &str) -> crate::Expected {
    crate::Expected::Names(vec![what.to_string().into()])
}
