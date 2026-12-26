//! The native typed json reader (docs/readjson.md). Two tiers over one
//! pull protocol:
//!
//! * the **driver** (`JsonTyped`'s `begin_object`, `next_key`,
//!   `begin_array`, `next_element`) for hand readers, adapters and the
//!   generic container impls;
//! * the **raw tier** (`pull_raw`, `peek_raw`: one token in registers)
//!   that `#[derive(ReadJson)]` generates its walk over, in the user's
//!   crate, with the field list, the types and the dispatch all visible
//!   to rustc.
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

use crate::json_grammar::{self as g, Prod};
use crate::json_grammar::steps as st;
// What a writer puts out, as the lexer spells it.
use crate::json_grammar::spelling as sp;

/// A held token read by the position it stands at, or the error for it.
macro_rules! accept {
    ($cur:expr, $at:expr, $held:expr) => {
        match $at.accept($held) {
            Ok(next) => next,
            Err(refused) => return Err($cur.refused_held(refused)),
        }
    };
}

/// [`accept!`] in the driver tier's words.
macro_rules! driver_accept {
    ($cur:expr, $at:expr, $held:expr) => {
        match $at.accept($held) {
            Ok(next) => next,
            Err((refused, found)) => return Err($cur.not(found, refused.words)),
        }
    };
}
use crate::{Error, Spanned};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::hash::BuildHasher;

// ---------------------------------------------------------------------
// The source: raw protocol + pulls.

// The pull protocol lives in parso-core now — one source trait, every
// format's pull tier over it (json's four sources today, xml's token
// tier next); json re-exports the token record and binds the error
// parameter.
pub use parso_core::source::{Tok, TokSource, TK_END};

/// The json binding of the pull protocol: [`TokSource`] with the
/// crate's own error at its one touchpoint (`take_sticky`). A local
/// alias trait, blanket-implemented over the binding — bounds and
/// impls must name a trait, and `type` aliases cannot serve there —
/// carrying the historical name the derives emit
/// (`::parso_json::JsonSource<'i>`); the protocol itself is
/// format-blind.
pub trait JsonSource<'i>: TokSource<'i, Error> {}

impl<'i, S: TokSource<'i, Error>> JsonSource<'i> for S {}

/// The structural source: the simdjson-style stage 1 — spans and
/// kinds (`read_entries`' substrate).
pub struct StructuralSource<'a> {
    input: &'a str,
    spans: Vec<(u32, u32)>,
    kinds: Vec<u8>,
    i: usize,
}

impl<'a> StructuralSource<'a> {
    pub fn new(input: &'a str) -> Result<Self, Error> {
        let s = crate::scan_structural(input).map_err(Error::from_lex)?;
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
    use crate::jsontoken as tk;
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

/// The lex-batch source (the escape hatch when a reader wants the
/// full validated batch).
pub struct BatchSource<'a> {
    input: &'a str,
    pairs: Vec<(u32, u32)>,
    kinds: Vec<u8>,
    i: usize,
}

impl<'a> BatchSource<'a> {
    pub fn new(input: &'a str) -> Result<Self, Error> {
        let spans = crate::scan(input).map_err(Error::from_lex)?;
        let mut pairs = Vec::with_capacity(spans.len());
        let mut kinds = Vec::with_capacity(spans.len());
        for s in spans {
            pairs.push((s.start as u32, (s.start + s.len) as u32));
            kinds.push(s.kind as u8);
        }
        Ok(BatchSource { input, pairs, kinds, i: 0 })
    }
}

impl<'i, 'a: 'i> TokSource<'i, Error> for BatchSource<'a> {
    fn next_tok(&mut self) -> Tok {
        match self.pairs.get(self.i) {
            Some(&(s, e)) => {
                let kind = self.kinds[self.i];
                self.i += 1;
                Tok { kind, start: s, len: e - s }
            }
            None => Tok { kind: TK_END, start: 0, len: 0 },
        }
    }
    fn offset(&self) -> usize {
        self.pairs.get(self.i).map_or(self.input.len(), |&(s, _)| s as usize)
    }
    fn text(&self, span: Spanned) -> &str {
        &self.input[span.start..span.start + span.len]
    }
    fn pairs(&self) -> &[(u32, u32)] {
        &self.pairs
    }
    fn kinds(&self) -> &[u8] {
        &self.kinds
    }
    fn input(&self) -> &'i str {
        self.input
    }
    fn index(&self) -> usize {
        self.i
    }
    fn set_index(&mut self, i: usize) {
        self.i = i;
    }
    fn path_here(&self, at: usize) -> Vec<(String, Option<usize>)> {
        reconstruct_path(&self.pairs, &self.kinds, at, self.input)
    }
}

// ---------------------------------------------------------------------
// The reader trait.

/// A type that reads itself from one value position — hand readers
/// use the driver machinery; the derive generates the walk itself.
/// `'i` is the input lifetime: fields of `&'i str` / `Cow<'i, str>`
/// borrow from the source's input (zero copy when the content is
/// clean; escaped content owns through `Cow`, and `&'i str` rejects
/// it — the xml tier lesson, one grammar over).
pub trait ReadJson<'i>: Sized {
    fn read<S: JsonSource<'i>>(
        cur: &mut JsonTyped<'i, S>,
    ) -> Result<Self, Error>;
}

/// The writer twin (docs/writejson.md): a type that writes itself to
/// one value position by direct text emission — the derive lowers
/// structs the same way [`ReadJson`]'s does, over the shared helpers
/// (`write_u64`, `write_f64`, the derived escaper), no serde
/// dispatch, no tree.
///
/// **The reversibility contract** (the original's `print`): the law
/// is totality-plus-section — `read::<T>(write(v)) == v` for every
/// `v: T` this tier reads. Its one forced consequence: `Option`
/// *fields* in the derive write `None` as **absent** (read's Option
/// fields are null-rejecting, so emitting `null` would break the
/// section law); `Option<T>` at *value* positions writes `null`,
/// mirroring read.
pub trait WriteJson {
    fn write(&self, out: &mut String) -> Result<(), Error>;
}

/// Writes one value to a fresh string (the `read` twin).
pub fn write<T: WriteJson + ?Sized>(value: &T) -> Result<String, Error> {
    let mut out = String::new();
    value.write(&mut out)?;
    Ok(out)
}

macro_rules! write_int {
    ($($t:ty => $w:ident),*) => {$(
        impl WriteJson for $t {
            #[inline]
            fn write(&self, out: &mut String) -> Result<(), Error> {
                crate::$w(out, *self as _);
                Ok(())
            }
        }
    )*};
}
write_int!(u8 => write_u64, u16 => write_u64, u32 => write_u64,
    u64 => write_u64, usize => write_u64,
    i8 => write_i64, i16 => write_i64, i32 => write_i64,
    i64 => write_i64, isize => write_i64);

impl WriteJson for f32 {
    #[inline]
    fn write(&self, out: &mut String) -> Result<(), Error> {
        crate::write_f64(out, *self as f64)
    }
}
impl WriteJson for f64 {
    #[inline]
    fn write(&self, out: &mut String) -> Result<(), Error> {
        crate::write_f64(out, *self)
    }
}

impl WriteJson for bool {
    #[inline]
    fn write(&self, out: &mut String) -> Result<(), Error> {
        out.push_str(if *self { "true" } else { "false" });
        Ok(())
    }
}

impl WriteJson for str {
    #[inline]
    fn write(&self, out: &mut String) -> Result<(), Error> {
        crate::write_json_string(self, out);
        Ok(())
    }
}
impl WriteJson for String {
    #[inline]
    fn write(&self, out: &mut String) -> Result<(), Error> {
        crate::write_json_string(self, out);
        Ok(())
    }
}
impl<'a> WriteJson for std::borrow::Cow<'a, str> {
    #[inline]
    fn write(&self, out: &mut String) -> Result<(), Error> {
        crate::write_json_string(self, out);
        Ok(())
    }
}
impl<'a, T: WriteJson + ?Sized> WriteJson for &'a T {
    #[inline]
    fn write(&self, out: &mut String) -> Result<(), Error> {
        (**self).write(out)
    }
}

impl<T: WriteJson> WriteJson for Option<T> {
    fn write(&self, out: &mut String) -> Result<(), Error> {
        match self {
            // null at VALUE positions (mirrors read: None reads back
            // from null inside arrays and nested values).
            ::core::option::Option::None => {
                crate::spell!(out, sp::Null);
            }
            ::core::option::Option::Some(v) => v.write(out)?,
        }
        Ok(())
    }
}

fn write_map<'a, V: WriteJson + 'a>(
    entries: impl Iterator<Item = (&'a String, &'a V)>,
    out: &mut String,
) -> Result<(), Error> {
    crate::spell!(out, sp::LBrace);
    for (i, (k, v)) in entries.enumerate() {
        if i > 0 {
            crate::spell!(out, sp::Comma);
        }
        k.write(out)?;
        crate::spell!(out, sp::Colon);
        v.write(out)?;
    }
    crate::spell!(out, sp::RBrace);
    Ok(())
}

impl<V: WriteJson> WriteJson for BTreeMap<String, V> {
    fn write(&self, out: &mut String) -> Result<(), Error> {
        write_map(self.iter(), out)
    }
}

/// In the map's own iteration order, so not stable across runs.
impl<V: WriteJson, H> WriteJson for HashMap<String, V, H> {
    fn write(&self, out: &mut String) -> Result<(), Error> {
        write_map(self.iter(), out)
    }
}

impl<T: WriteJson> WriteJson for Vec<T> {
    fn write(&self, out: &mut String) -> Result<(), Error> {
        out.reserve(self.len().saturating_mul(crate::RECORD_HINT));
        crate::spell!(out, sp::LBracket);
        let mut first = true;
        for v in self {
            if !first {
                crate::spell!(out, sp::Comma);
            }
            first = false;
            v.write(out)?;
        }
        crate::spell!(out, sp::RBracket);
        Ok(())
    }
}

// Tuples as ordinary types (composition: Option<(A, B)>,
// Vec<(K, V)>, …). The derive lowers direct tuple fields inline;
// these impls serve every other position. Arity 0..=8; the read
// side carries the same arity messages as the derive's inline arm,
// and like it asks the grammar what each separator decides.
impl<'i> ReadJson<'i> for () {
    fn read<S: JsonSource<'i>>(
        cur: &mut JsonTyped<'i, S>,
    ) -> Result<Self, Error> {
        let v = st::pull(cur);
        let Ok(st::Choice_value::array(open)) = st::begin_value().choose(v.kind()) else {
            return Err(cur.tok_err(v.tok(), "expected '['"));
        };
        let elements = accept!(cur, open, v).enter();
        let e = st::pull(cur);
        let Ok(st::Choice_elements::nil(close)) = elements.choose(e.kind()) else {
            return Err(cur.tok_err(e.tok(), "expected ']'"));
        };
        Ok(accept!(cur, close, e).give(()))
    }
}

impl WriteJson for () {
    fn write(&self, out: &mut String) -> Result<(), Error> {
        crate::spell!(out, sp::LBracket); crate::spell!(out, sp::RBracket);
        Ok(())
    }
}

#[cold]
fn tuple_short<'i, S: JsonSource<'i>>(cur: &JsonTyped<'i, S>, have: usize, want: usize) -> Error {
    cur.error_here(format!("invalid length {have}, expected {want} elements for a tuple"))
}

macro_rules! tuple_json {
    ($n:literal; $T0:ident $e0:ident 0 $(, $T:ident $e:ident $i:tt)*) => {
        impl<'i, $T0: ReadJson<'i> $(, $T: ReadJson<'i>)*> ReadJson<'i> for ($T0, $($T,)*) {
            fn read<S: JsonSource<'i>>(
                cur: &mut JsonTyped<'i, S>,
            ) -> Result<Self, Error> {
                let v = st::pull(cur);
                {
                    let Ok(st::Choice_value::array(open)) = st::begin_value().choose(v.kind()) else {
                        return Err(cur.tok_err(v.tok(), "expected '['"));
                    };
                    let elements = accept!(cur, open, v).enter();
                    cur.f_enter("")?;
                    // The first element is looked at and not pulled, another
                    // reader being the one to take it, and to refuse a token
                    // no value starts with.
                    let before = match elements.unless_empty(cur.peek_raw().kind) {
                        st::Choice_elements::cons(before) => before,
                        st::Choice_elements::nil(_) => return Err(tuple_short(cur, 0, $n)),
                    };
                    cur.f_bump();
                    let $e0 = <$T0 as ReadJson>::read(cur)?;
                    let rest = before.delegated().enter();
                    $(
                        let s = st::pull(cur);
                        let before = match rest.choose(s.kind()) {
                            Ok(st::Choice_elements_rest::more(comma)) => accept!(cur, comma, s).enter().only(),
                            Ok(st::Choice_elements_rest::nil(_)) => return Err(tuple_short(cur, $i, $n)),
                            Err(refused) => return Err(cur.refused_held((refused, s.tok()))),
                        };
                        if matches!(g::choose_elements(cur.peek_raw().kind), Some(Prod::nil)) {
                            return Err(tuple_short(cur, $i, $n));
                        }
                        cur.f_bump();
                        let $e = <$T as ReadJson>::read(cur)?;
                        let rest = before.delegated().enter();
                    )*
                    let e = st::pull(cur);
                    let Ok(st::Choice_elements_rest::nil(close)) = rest.choose(e.kind()) else {
                        return Err(cur.tok_err(e.tok(), "expected ']'"));
                    };
                    let done = accept!(cur, close, e);
                    cur.f_exit();
                    Ok(done.give(($e0, $($e,)*)))
                }
            }
        }

        impl<$T0: WriteJson $(, $T: WriteJson)*> WriteJson for ($T0, $($T,)*) {
            fn write(&self, out: &mut String) -> Result<(), Error> {
                crate::spell!(out, sp::LBracket);
                WriteJson::write(&self.0, out)?;
                $(
                    crate::spell!(out, sp::Comma);
                    WriteJson::write(&self.$i, out)?;
                )*
                crate::spell!(out, sp::RBracket);
                Ok(())
            }
        }
    };
}
tuple_json!(1; T0 e0 0);
tuple_json!(2; T0 e0 0, T1 e1 1);
tuple_json!(3; T0 e0 0, T1 e1 1, T2 e2 2);
tuple_json!(4; T0 e0 0, T1 e1 1, T2 e2 2, T3 e3 3);
tuple_json!(5; T0 e0 0, T1 e1 1, T2 e2 2, T3 e3 3, T4 e4 4);
tuple_json!(6; T0 e0 0, T1 e1 1, T2 e2 2, T3 e3 3, T4 e4 4, T5 e5 5);
tuple_json!(7; T0 e0 0, T1 e1 1, T2 e2 2, T3 e3 3, T4 e4 4, T5 e5 5, T6 e6 6);
tuple_json!(8; T0 e0 0, T1 e1 1, T2 e2 2, T3 e3 3, T4 e4 4, T5 e5 5, T6 e6 6, T7 e7 7);

impl<T: WriteJson + ?Sized> WriteJson for Box<T> {
    #[inline]
    fn write(&self, out: &mut String) -> Result<(), Error> {
        (**self).write(out)
    }
}

// ---------------------------------------------------------------------
// The driver: pulls for hand readers + raw accessors for the lowering.

/// The depth-error sentinel: err_at's path reconstruction runs at the
/// ERROR index — the driver never mutates the source for errors (all
/// error construction is `&self`; the index used for the path is the
/// one passed in).
pub struct JsonTyped<'i, S: JsonSource<'i>> {
    src: S,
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

impl<'i, S: JsonSource<'i>> JsonTyped<'i, S> {
    pub fn new(src: S) -> Self {
        JsonTyped {
            src,
            pending: None,
            depth: 0,
            max_depth: 128,
            skip_stack: Vec::new(),
            first_key: false,
            _marker: std::marker::PhantomData,
        }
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
    pub fn err_at(&self, p: usize, what: impl std::fmt::Display) -> Error {
        let offset = self
            .src
            .pairs()
            .get(p)
            .map_or(self.src.input().len(), |&(s, _)| s as usize);
        self.render_err(p, offset, what)
    }

    /// `what, found <token at p>` — the value-read error shape.
    pub fn value_err(&self, p: usize, what: &str) -> Error {
        match self.src.pairs().get(p) {
            Some(&(s, e)) => {
                let found = &self.src.input()[s as usize..e as usize];
                self.err_at(
                    p,
                    format!("{what}, found `{}`", found.escape_debug()),
                )
            }
            None => {
                self.err_at(p, format!("{what}, found end of input"))
            }
        }
    }

    // --- the raw protocol (the lowering's data) -------------------

    #[inline]
    pub fn pos(&self) -> usize {
        // A pushed-back token occupies the index space one before
        // the source's — the lowering's arithmetic stays true.
        self.src.index() - usize::from(self.pending.is_some())
    }

    #[inline]
    pub fn set_pos(&mut self, p: usize) {
        self.pending = None;
        self.src.set_index(p);
    }

    #[inline]
    pub fn text_range(&self, s: u32, e: u32) -> &str {
        &self.src.input()[s as usize..e as usize]
    }

    #[inline]
    pub fn byte_at(&self, s: u32) -> u8 {
        self.src.input().as_bytes()[s as usize]
    }

    /// A range of the input, borrowed for `'i` — the zero-copy reads.
    #[inline]
    pub fn borrow_range(&self, s: u32, e: u32) -> &'i str {
        &self.src.input()[s as usize..e as usize]
    }

    /// A token's text, borrowed for `'i` (the driver tier's borrowing
    /// channel).
    #[inline]
    pub fn text_at(&self, span: Spanned) -> &'i str {
        &self.src.input()[span.start..span.start + span.len]
    }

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

    #[inline]
    pub fn exit(&mut self) {
        self.depth -= 1;
    }

    /// Content-bounds key comparison (pull mode's convention: the
    /// caller computed the inside-the-quotes range already).
    #[inline]
    pub fn key_content_is(&self, ks: u32, ke: u32, lit: &str) -> bool {
        self.text_range(ks, ke) == lit
    }

    /// Whether the raw key carries escapes (the slow-path trigger).
    #[inline]
    pub fn key_is_escaped(&self, ks: u32, ke: u32) -> bool {
        self.text_range(ks, ke).as_bytes().contains(&b'\\')
    }

    // --- pulls ------------------------------------------------------
    // Two tiers over one protocol: the RAW tier (register tokens, no
    // Result — the derive's hot path; the ABI receipts in
    // BENCHMARKS.md) and the driver tier (Result<Option<Spanned>>,
    // hand readers and the derive's slow twin).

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

    /// The recorded failure, if the last raw pull hit a stuck byte
    /// (idempotent — the source keeps it; errors surface once).
    #[inline]
    pub fn sticky(&mut self) -> Option<Error> {
        self.src.take_sticky()
    }

    /// The mismatch/end error for a raw-pulled token: the lexer's own
    /// error when the pull stuck, the EOF message at end of input,
    /// otherwise `what, found `<tok>`` — message-identical to the
    /// `Result` tier, pinned by the traps.
    pub fn tok_err(&mut self, t: Tok, what: &str) -> Error {
        if t.is_end() {
            if let Some(e) = self.src.take_sticky() {
                return e;
            }
            return self.error_here("expected a value, found end of input");
        }
        let found = self.text_i(t);
        self.err_tok(
            t,
            format!("{what}, found `{}`", found.escape_debug()),
        )
    }

    /// [`Self::tok_err`] for what the grammar says could have been there.
    /// Not `#[cold]`, which `tok_err` isn't either: marked cold, the
    /// derived walks that call it read number arrays about a tenth slower
    /// (BENCHMARKS.md, "Readers on the grammar's choices").
    pub fn expected_err(&mut self, t: Tok, what: &str) -> Error {
        self.tok_err(t, &format!("expected {what}"))
    }

    /// The error for a step of `json_grammar::steps` that refused the
    /// token standing next: the lexer's own if the scan stuck there, and
    /// otherwise what the grammar wanted, in its words, and what it found.
    pub fn refused(&mut self, r: &crate::json_grammar::steps::Refused) -> Error {
        let t = self.peek_raw();
        self.expected_err(t, r.words)
    }

    /// [`Self::refused`] for a step that was handed a token already
    /// pulled and refused it.
    pub fn refused_held(&mut self, (r, t): (&crate::json_grammar::steps::Refused, Tok)) -> Error {
        self.expected_err(t, r.words)
    }

    /// An error at a raw token's position (custom message — the
    /// number-parse failure path).
    pub fn err_tok(&self, t: Tok, what: impl std::fmt::Display) -> Error {
        self.render_err(self.src.index(), t.start as usize, what)
    }

    /// A rewind checkpoint for the untagged tier: the cursor
    /// position, the walk's depth, and the maintained path stack's
    /// length — everything a failed variant try may have advanced.
    #[inline]
    pub fn checkpoint(&self) -> (usize, u32, usize) {
        (self.pos(), self.depth, self.src.frame_mark())
    }

    /// Rewinds to a [`Self::checkpoint`]: position, depth, frames,
    /// and any sticky failure from the aborted try.
    #[inline]
    pub fn rewind(&mut self, mark: (usize, u32, usize)) {
        self.set_pos(mark.0);
        self.depth = mark.1;
        self.src.frame_truncate(mark.2);
        self.src.clear_sticky();
    }

    /// The driver tier's pull, over the same protocol.
    #[inline]
    fn pull_opt(&mut self) -> Result<Option<Spanned>, Error> {
        let t = self.pull_raw();
        if t.is_end() {
            if let Some(e) = self.src.take_sticky() {
                return Err(e);
            }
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
            if let Some(e) = self.src.take_sticky() {
                return e;
            }
            return self.error_here(format!("expected {what}, found end of input"));
        }
        self.found(Spanned { kind: t.kind as usize, start: t.start as usize, len: t.len as usize }, what)
    }

    /// [`Self::not`] where the end of input has words of its own.
    fn not_or_end(&mut self, t: Tok, what: &str, at_end: &str) -> Error {
        if t.is_end() && self.src.take_sticky().is_none() {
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

    pub fn key_has_escape(&self, span: Spanned) -> bool {
        self.src.text(span).as_bytes().contains(&b'\\')
    }

    pub fn decode_key(&self, span: Spanned) -> Result<String, Error> {
        let raw = self.src.text(span);
        crate::unescape(&raw[1..raw.len() - 1])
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
            if let Some(e) = self.src.take_sticky() {
                return Err(e);
            }
            return Err(self.value_eof_err());
        }
        Ok((t.kind as usize, Spanned {
            kind: t.kind as usize,
            start: t.start as usize,
            len: t.len as usize,
        }))
    }

    /// A token's text borrowed for `'i` (the raw-tier reads).
    #[inline]
    pub fn text_i(&self, t: Tok) -> &'i str {
        &self.src.input()[t.start as usize..(t.start + t.len) as usize]
    }

    /// Pulls one token as [`Spanned`] (hand readers; the walk rides
    /// [`Self::pull_raw`]).
    #[inline]
    pub fn pull(&mut self) -> Result<Spanned, Error> {
        self.pull_value()
    }

    /// Frame hooks (depth here, path frames on the source).
    #[inline]
    pub fn f_enter(&mut self, key: &'static str) -> Result<(), Error> {
        self.depth += 1;
        if self.depth > self.max_depth {
            return Err(self.error_here("nesting limit exceeded"));
        }
        self.src.push_frame(key);
        Ok(())
    }
    #[inline]
    pub fn f_exit(&mut self) {
        self.depth -= 1;
        self.src.pop_frame();
    }
    #[inline]
    pub fn f_key(&mut self, key: &'static str) {
        self.src.set_frame_key(key);
    }
    /// [`Self::f_key`] for runtime keys (the DOM's object keys).
    #[inline]
    pub fn f_key_dyn(&mut self, key: &str) {
        self.src.set_frame_key_dyn(key);
    }
    #[inline]
    pub fn f_bump(&mut self) {
        self.src.bump_frame();
    }

    /// An error at a pulled token's position (the raw-tier channel:
    /// the offset is the token's start; the path from the source).
    #[inline]
    pub fn err_span(&self, t: Tok, what: impl std::fmt::Display) -> Error {
        self.render_err(self.src.index(), t.start as usize, what)
    }

    pub fn consume_peeked(&mut self) {
        self.pending = None;
    }

    pub fn span_text(&mut self, span: Spanned) -> &str {
        self.src.text(span)
    }

    /// Skips one value: the grammar's own recognizer for `value`, emitted
    /// by `grammar!` from the parse plan, so a value nobody reads is held
    /// to the same syntax as one somebody does. Over a batch it reads the
    /// kinds alone.
    pub fn skip_value(&mut self) -> Result<(), Error> {
        use crate::json_grammar::{skip_value, skip_value_expected};
        let failed = if self.pending.is_none()
            && let Some((_, kinds)) = self.src.raw()
        {
            let mut s = parso_core::source::KindSlice { kinds, at: self.src.index() };
            let r = skip_value(&mut s, &mut self.skip_stack);
            let at = s.at;
            self.src.set_index(at);
            r
        } else {
            let mut stack = std::mem::take(&mut self.skip_stack);
            let r = skip_value(self, &mut stack);
            self.skip_stack = stack;
            r
        };
        match failed {
            Ok(()) => Ok(()),
            Err(state) => {
                let t = self.pull_raw();
                let what = format!("expected {}", crate::expected_list(skip_value_expected(state)));
                Err(self.tok_err(t, &what))
            }
        }
    }
}

impl<'i, S: JsonSource<'i>> parso_core::source::Kinds for JsonTyped<'i, S> {
    #[inline(always)]
    fn peek_kind(&mut self) -> u8 {
        self.peek_raw().kind
    }

    #[inline(always)]
    fn advance(&mut self) {
        self.pending = None;
    }
}

impl<'i, S: JsonSource<'i>> parso_core::source::Toks for JsonTyped<'i, S> {
    #[inline(always)]
    fn take(&mut self) -> Tok {
        self.pull_raw()
    }
}

/// String unescape for generated reads (the crate fn, published for
/// the lowering).
pub fn unescape_value(raw: &str) -> Result<Cow<'_, str>, Error> {
    crate::unescape(raw)
}

// ---------------------------------------------------------------------
// Primitives and adapters (the driver tier — the derive inlines these
// shapes directly; hand readers and containers compose through them).

macro_rules! number_via_parse {
    ($($t:ty),*) => {$(
        impl<'i> ReadJson<'i> for $t {
            fn read<S: JsonSource<'i>>(cur: &mut JsonTyped<'i, S>) -> Result<Self, Error> {
                let t = cur.pull_value()?;
                if g::choose_value(t.kind as u8) != Some(Prod::number) {
                    let found = cur.span_text(t);
                    let msg = format!(
                        "expected a number, found `{}`",
                        found.escape_debug()
                    );
                    return Err(cur.error_here(msg));
                }
                match cur.span_text(t).parse::<$t>() {
                    Ok(v) => Ok(v),
                    Err(_) => {
                        let msg = format!(
                            "invalid number `{}`",
                            cur.span_text(t)
                        );
                        Err(cur.error_here(msg))
                    }
                }
            }
        }
    )*};
}
number_via_parse!(u8, u16, u32, u64, usize, i8, i16, i32, i64, isize);

impl<'i> ReadJson<'i> for f64 {
    fn read<S: JsonSource<'i>>(cur: &mut JsonTyped<'i, S>) -> Result<Self, Error> {
        let t = cur.pull_value()?;
        if g::choose_value(t.kind as u8) != Some(Prod::number) {
            let found = cur.span_text(t);
            let msg = format!(
                "expected a number, found `{}`",
                found.escape_debug()
            );
            return Err(cur.error_here(msg));
        }
        match crate::parse_f64(cur.span_text(t)) {
            Some(v) => Ok(v),
            None => {
                let msg = format!("invalid number `{}`", cur.span_text(t));
                Err(cur.error_here(msg))
            }
        }
    }
}

impl<'i> ReadJson<'i> for bool {
    fn read<S: JsonSource<'i>>(cur: &mut JsonTyped<'i, S>) -> Result<Self, Error> {
        let t = cur.pull_value()?;
        match g::choose_value(t.kind as u8) {
            Some(Prod::r#true) => Ok(true),
            Some(Prod::r#false) => Ok(false),
            _ => Err(cur.error_here("expected a boolean")),
        }
    }
}

impl<'i> ReadJson<'i> for String {
    fn read<S: JsonSource<'i>>(cur: &mut JsonTyped<'i, S>) -> Result<Self, Error> {
        let t = cur.pull_value()?;
        if g::choose_value(t.kind as u8) != Some(Prod::string) {
            let found = cur.span_text(t);
            let msg = format!(
                "expected a string, found `{}`",
                found.escape_debug()
            );
            return Err(cur.error_here(msg));
        }
        let raw = cur.span_text(t);
        let decoded = match crate::unescape(&raw[1..raw.len() - 1]) {
            Ok(d) => d.into_owned(),
            Err(e) => return Err(Error::syntax(t.start + 1, e.to_string())),
        };
        Ok(decoded)
    }
}

/// `null` reads `None` at value positions (inside arrays); object
/// fields are absent-tolerant and null-rejecting through the derive.
impl<'i, T: ReadJson<'i>> ReadJson<'i> for Option<T> {
    fn read<S: JsonSource<'i>>(cur: &mut JsonTyped<'i, S>) -> Result<Self, Error> {
        if g::choose_value(cur.peek_kind()?.0 as u8) == Some(Prod::null) {
            cur.consume_peeked();
            return Ok(None);
        }
        T::read(cur).map(Some)
    }
}

/// Repeated elements.
impl<'i, T: ReadJson<'i>> ReadJson<'i> for Vec<T> {
    fn read<S: JsonSource<'i>>(cur: &mut JsonTyped<'i, S>) -> Result<Self, Error> {
        if !cur.begin_array()? {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        loop {
            out.push(cur.value::<T>()?);
            if !cur.next_element()? {
                return Ok(out);
            }
        }
    }
}

/// One object into a map. A repeated key is an error, the same as a repeated field in
/// a derived struct, where `serde_json` keeps the last one. `insert` hands a repeated
/// key back.
fn read_map<'i, S: JsonSource<'i>, V: ReadJson<'i>>(
    cur: &mut JsonTyped<'i, S>,
    mut insert: impl FnMut(String, V) -> Option<String>,
) -> Result<(), Error> {
    if !cur.begin_object()? {
        return Ok(());
    }
    loop {
        let Some(t) = cur.next_key()? else {
            return Ok(());
        };
        // The key's own index: it and its `:` are what was just taken.
        let at = cur.pos() - 2;
        let key = cur.decode_key(t)?;
        let value = cur.value::<V>()?;
        if let Some(key) = insert(key, value) {
            return Err(cur.err_at(at, format!("duplicate key `{key}`")));
        }
    }
}

impl<'i, V: ReadJson<'i>> ReadJson<'i> for BTreeMap<String, V> {
    fn read<S: JsonSource<'i>>(cur: &mut JsonTyped<'i, S>) -> Result<Self, Error> {
        use std::collections::btree_map::Entry;
        let mut out = BTreeMap::new();
        read_map(cur, |k, v| match out.entry(k) {
            Entry::Occupied(e) => Some(e.key().clone()),
            Entry::Vacant(e) => {
                e.insert(v);
                None
            }
        })?;
        Ok(out)
    }
}

impl<'i, V: ReadJson<'i>, H: BuildHasher + Default> ReadJson<'i> for HashMap<String, V, H> {
    fn read<S: JsonSource<'i>>(cur: &mut JsonTyped<'i, S>) -> Result<Self, Error> {
        use std::collections::hash_map::Entry;
        let mut out = HashMap::default();
        read_map(cur, |k, v| match out.entry(k) {
            Entry::Occupied(e) => Some(e.key().clone()),
            Entry::Vacant(e) => {
                e.insert(v);
                None
            }
        })?;
        Ok(out)
    }
}

/// Recursive types need indirection; `Box` is transparent (serde
/// treats it the same way).
impl<'i, T: ReadJson<'i> + ?Sized> ReadJson<'i> for Box<T> {
    fn read<S: JsonSource<'i>>(
        cur: &mut JsonTyped<'i, S>,
    ) -> Result<Self, Error> {
        Ok(Box::new(T::read(cur)?))
    }
}

/// `&'i str`: the zero-copy read — borrowed when the content is
/// clean, an honest error when it carries escapes (decoded escapes
/// cannot borrow; `Cow` owns exactly those).
impl<'i> ReadJson<'i> for &'i str {
    fn read<S: JsonSource<'i>>(
        cur: &mut JsonTyped<'i, S>,
    ) -> Result<Self, Error> {
        let t = cur.pull_value()?;
        if g::choose_value(t.kind as u8) != Some(Prod::string) {
            let found = cur.span_text(t);
            let msg = format!(
                "expected a string, found `{}`",
                found.escape_debug()
            );
            return Err(cur.error_here(msg));
        }
        let raw = cur.text_at(t);
        if raw.as_bytes().contains(&b'\\') {
            return Err(cur.error_here(
                "string contains escapes and cannot borrow — use Cow or String",
            ));
        }
        Ok(&raw[1..raw.len() - 1])
    }
}

/// `Cow<'i, str>`: borrows when clean, owns exactly the escapes —
/// tier-two borrowing, json's spelling of the xml lesson.
impl<'i> ReadJson<'i> for Cow<'i, str> {
    fn read<S: JsonSource<'i>>(
        cur: &mut JsonTyped<'i, S>,
    ) -> Result<Self, Error> {
        let t = cur.pull_value()?;
        if g::choose_value(t.kind as u8) != Some(Prod::string) {
            let found = cur.span_text(t);
            let msg = format!(
                "expected a string, found `{}`",
                found.escape_debug()
            );
            return Err(cur.error_here(msg));
        }
        let raw = cur.text_at(t);
        if !raw.as_bytes().contains(&b'\\') {
            return Ok(Cow::Borrowed(&raw[1..raw.len() - 1]));
        }
        Ok(crate::unescape(&raw[1..raw.len() - 1])?)
    }
}

/// Reads one json value of `T` and requires the input to end there.
pub fn read<'i, T: ReadJson<'i>>(input: &'i str) -> Result<T, Error> {
    // The fused tier: the baked Scanner's static tables under the
    // pull-mode walk — one pass, no batch.
    // The shipped pairing: the emitted scanner's compiled batch under
    // the pull-mode walk (the fused tier over baked statics measures
    // 5.2 ms — per-byte table walks are interpretation speed however
    // the tables are stored; compiled emission is rung (b)).
    let mut cur = JsonTyped::new(StructuralSource::new(input)?);
    let v = cur.value::<T>()?;
    if let Some(t) = cur.next_token()? {
        return Err(Error::syntax(
            t.start,
            "trailing characters after the value",
        ));
    }
    Ok(v)
}
