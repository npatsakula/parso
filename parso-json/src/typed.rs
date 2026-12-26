//! The native typed json reader (docs/readjson.md). Two tiers:
//!
//! * the **driver** (`JsonTyped`) — pull-based object/array machinery
//!   for hand readers, adapters, `Any`-style capture, and the derive's
//!   slow path;
//! * the **lowering target** — `JsonSource`'s raw protocol (the token
//!   array, the kind array, the input, the index): `#[derive(ReadJson)]`
//!   generates the WALK itself over these, index arithmetic in the
//!   user's crate — the same move `lexer!` made for scanning. rustc
//!   gets the field list, the types, the dispatch; nothing generic
//!   remains in the hot path.
//!
//! House rules carried from the xml round: key-dispatch (objects are
//! unordered), absent ≠ null at field positions, duplicates rejected,
//! depth as a layer, path+offset errors with the path reconstructed
//! on the error path only (the hot path carries no path state).

use crate::{Error, Spanned};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::hash::BuildHasher;

// ---------------------------------------------------------------------
// The source: raw protocol + pulls.

/// The end-of-input kind: `kind_at` past the last token — every
/// generated kind check fails against it; errors say "end of input".
pub const EOF_KIND: u8 = 11;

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
    #[inline]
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
            2 => {
                // '{'
                frames.push(Frame::Object);
                segs.push((String::new(), None));
                expect_key = true;
            }
            4 => {
                // '['
                frames.push(Frame::Array);
                segs.push((String::new(), Some(0)));
            }
            3 | 5 => {
                frames.pop();
                segs.pop();
            }
            0 => {
                if frames.last() == Some(&Frame::Object) && expect_key {
                    let key = &input[s as usize + 1..e as usize - 1];
                    if let Some(last) = segs.last_mut() {
                        last.0 = key.to_string();
                    }
                    expect_key = false;
                }
            }
            6 => {
                // ','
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
                out.push_str("null");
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
    out.push('{');
    for (i, (k, v)) in entries.enumerate() {
        if i > 0 {
            out.push(',');
        }
        k.write(out)?;
        out.push(':');
        v.write(out)?;
    }
    out.push('}');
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
        out.push('[');
        let mut first = true;
        for v in self {
            if !first {
                out.push(',');
            }
            first = false;
            v.write(out)?;
        }
        out.push(']');
        Ok(())
    }
}

// Tuples as ordinary types (composition: Option<(A, B)>,
// Vec<(K, V)>, …). The derive lowers direct tuple fields inline;
// these impls serve every other position. Arity 0..=8; the read
// side carries the same arity messages as the derive's inline arm
// (kinds as literals — the raw tier's Tok is u8).
#[allow(unused_assignments)]

impl<'i> ReadJson<'i> for () {
    fn read<S: JsonSource<'i>>(
        cur: &mut JsonTyped<'i, S>,
    ) -> Result<Self, Error> {
        let v = cur.pull_raw();
        if v.kind != 4 {
            return Err(cur.tok_err(v, "expected '['"));
        }
        let e = cur.pull_raw();
        if e.kind != 5 {
            return Err(cur.tok_err(e, "expected ']'"));
        }
        Ok(())
    }
}

impl WriteJson for () {
    fn write(&self, out: &mut String) -> Result<(), Error> {
        out.push_str("[]");
        Ok(())
    }
}

impl<'i, T0: ReadJson<'i>> ReadJson<'i> for (T0, ) {
    fn read<S: JsonSource<'i>>(
        cur: &mut JsonTyped<'i, S>,
    ) -> Result<Self, Error> {
        const N: usize = 1;
        let v = cur.pull_raw();
        if v.kind != 4 {
            return Err(cur.tok_err(v, "expected '['"));
        }
        cur.f_enter("")?;
        let mut first = true;
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 0, N,
                )));
            }
            cur.f_bump();
            let e0 = <T0 as ReadJson>::read(cur)?;
        let e = cur.pull_raw();
        if e.kind != 5 {
            return Err(cur.tok_err(e, "expected ']'"));
        }
        cur.f_exit();
        Ok((e0,))
    }
}

impl<T0: WriteJson> WriteJson for (T0, ) {
    fn write(&self, out: &mut String) -> Result<(), Error> {
        out.push('[');
        WriteJson::write(&self.0, out)?;
        out.push(']');
        Ok(())
    }
}

impl<'i, T0: ReadJson<'i>, T1: ReadJson<'i>> ReadJson<'i> for (T0, T1, ) {
    fn read<S: JsonSource<'i>>(
        cur: &mut JsonTyped<'i, S>,
    ) -> Result<Self, Error> {
        const N: usize = 2;
        let v = cur.pull_raw();
        if v.kind != 4 {
            return Err(cur.tok_err(v, "expected '['"));
        }
        cur.f_enter("")?;
        let mut first = true;
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 0, N,
                )));
            }
            cur.f_bump();
            let e0 = <T0 as ReadJson>::read(cur)?;
            if !first {
                let s = cur.pull_raw();
                match s.kind {
                    6 => {}
                    5 => {
                        return Err(cur.error_here(format!(
                            "invalid length {}, expected {} \
                             elements for a tuple", 1, N,
                        )));
                    }
                    _ => {
                        return Err(cur.tok_err(s, "expected ',' or ']'"));
                    }
                }
            }
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 1, N,
                )));
            }
            cur.f_bump();
            let e1 = <T1 as ReadJson>::read(cur)?;
        let e = cur.pull_raw();
        if e.kind != 5 {
            return Err(cur.tok_err(e, "expected ']'"));
        }
        cur.f_exit();
        Ok((e0, e1,))
    }
}

impl<T0: WriteJson, T1: WriteJson> WriteJson for (T0, T1, ) {
    fn write(&self, out: &mut String) -> Result<(), Error> {
        out.push('[');
        WriteJson::write(&self.0, out)?;
        out.push(',');
        WriteJson::write(&self.1, out)?;
        out.push(']');
        Ok(())
    }
}

impl<'i, T0: ReadJson<'i>, T1: ReadJson<'i>, T2: ReadJson<'i>> ReadJson<'i> for (T0, T1, T2, ) {
    fn read<S: JsonSource<'i>>(
        cur: &mut JsonTyped<'i, S>,
    ) -> Result<Self, Error> {
        const N: usize = 3;
        let v = cur.pull_raw();
        if v.kind != 4 {
            return Err(cur.tok_err(v, "expected '['"));
        }
        cur.f_enter("")?;
        let mut first = true;
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 0, N,
                )));
            }
            cur.f_bump();
            let e0 = <T0 as ReadJson>::read(cur)?;
            if !first {
                let s = cur.pull_raw();
                match s.kind {
                    6 => {}
                    5 => {
                        return Err(cur.error_here(format!(
                            "invalid length {}, expected {} \
                             elements for a tuple", 1, N,
                        )));
                    }
                    _ => {
                        return Err(cur.tok_err(s, "expected ',' or ']'"));
                    }
                }
            }
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 1, N,
                )));
            }
            cur.f_bump();
            let e1 = <T1 as ReadJson>::read(cur)?;
            if !first {
                let s = cur.pull_raw();
                match s.kind {
                    6 => {}
                    5 => {
                        return Err(cur.error_here(format!(
                            "invalid length {}, expected {} \
                             elements for a tuple", 2, N,
                        )));
                    }
                    _ => {
                        return Err(cur.tok_err(s, "expected ',' or ']'"));
                    }
                }
            }
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 2, N,
                )));
            }
            cur.f_bump();
            let e2 = <T2 as ReadJson>::read(cur)?;
        let e = cur.pull_raw();
        if e.kind != 5 {
            return Err(cur.tok_err(e, "expected ']'"));
        }
        cur.f_exit();
        Ok((e0, e1, e2,))
    }
}

impl<T0: WriteJson, T1: WriteJson, T2: WriteJson> WriteJson for (T0, T1, T2, ) {
    fn write(&self, out: &mut String) -> Result<(), Error> {
        out.push('[');
        WriteJson::write(&self.0, out)?;
        out.push(',');
        WriteJson::write(&self.1, out)?;
        out.push(',');
        WriteJson::write(&self.2, out)?;
        out.push(']');
        Ok(())
    }
}

impl<'i, T0: ReadJson<'i>, T1: ReadJson<'i>, T2: ReadJson<'i>, T3: ReadJson<'i>> ReadJson<'i> for (T0, T1, T2, T3, ) {
    fn read<S: JsonSource<'i>>(
        cur: &mut JsonTyped<'i, S>,
    ) -> Result<Self, Error> {
        const N: usize = 4;
        let v = cur.pull_raw();
        if v.kind != 4 {
            return Err(cur.tok_err(v, "expected '['"));
        }
        cur.f_enter("")?;
        let mut first = true;
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 0, N,
                )));
            }
            cur.f_bump();
            let e0 = <T0 as ReadJson>::read(cur)?;
            if !first {
                let s = cur.pull_raw();
                match s.kind {
                    6 => {}
                    5 => {
                        return Err(cur.error_here(format!(
                            "invalid length {}, expected {} \
                             elements for a tuple", 1, N,
                        )));
                    }
                    _ => {
                        return Err(cur.tok_err(s, "expected ',' or ']'"));
                    }
                }
            }
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 1, N,
                )));
            }
            cur.f_bump();
            let e1 = <T1 as ReadJson>::read(cur)?;
            if !first {
                let s = cur.pull_raw();
                match s.kind {
                    6 => {}
                    5 => {
                        return Err(cur.error_here(format!(
                            "invalid length {}, expected {} \
                             elements for a tuple", 2, N,
                        )));
                    }
                    _ => {
                        return Err(cur.tok_err(s, "expected ',' or ']'"));
                    }
                }
            }
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 2, N,
                )));
            }
            cur.f_bump();
            let e2 = <T2 as ReadJson>::read(cur)?;
            if !first {
                let s = cur.pull_raw();
                match s.kind {
                    6 => {}
                    5 => {
                        return Err(cur.error_here(format!(
                            "invalid length {}, expected {} \
                             elements for a tuple", 3, N,
                        )));
                    }
                    _ => {
                        return Err(cur.tok_err(s, "expected ',' or ']'"));
                    }
                }
            }
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 3, N,
                )));
            }
            cur.f_bump();
            let e3 = <T3 as ReadJson>::read(cur)?;
        let e = cur.pull_raw();
        if e.kind != 5 {
            return Err(cur.tok_err(e, "expected ']'"));
        }
        cur.f_exit();
        Ok((e0, e1, e2, e3,))
    }
}

impl<T0: WriteJson, T1: WriteJson, T2: WriteJson, T3: WriteJson> WriteJson for (T0, T1, T2, T3, ) {
    fn write(&self, out: &mut String) -> Result<(), Error> {
        out.push('[');
        WriteJson::write(&self.0, out)?;
        out.push(',');
        WriteJson::write(&self.1, out)?;
        out.push(',');
        WriteJson::write(&self.2, out)?;
        out.push(',');
        WriteJson::write(&self.3, out)?;
        out.push(']');
        Ok(())
    }
}

impl<'i, T0: ReadJson<'i>, T1: ReadJson<'i>, T2: ReadJson<'i>, T3: ReadJson<'i>, T4: ReadJson<'i>> ReadJson<'i> for (T0, T1, T2, T3, T4, ) {
    fn read<S: JsonSource<'i>>(
        cur: &mut JsonTyped<'i, S>,
    ) -> Result<Self, Error> {
        const N: usize = 5;
        let v = cur.pull_raw();
        if v.kind != 4 {
            return Err(cur.tok_err(v, "expected '['"));
        }
        cur.f_enter("")?;
        let mut first = true;
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 0, N,
                )));
            }
            cur.f_bump();
            let e0 = <T0 as ReadJson>::read(cur)?;
            if !first {
                let s = cur.pull_raw();
                match s.kind {
                    6 => {}
                    5 => {
                        return Err(cur.error_here(format!(
                            "invalid length {}, expected {} \
                             elements for a tuple", 1, N,
                        )));
                    }
                    _ => {
                        return Err(cur.tok_err(s, "expected ',' or ']'"));
                    }
                }
            }
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 1, N,
                )));
            }
            cur.f_bump();
            let e1 = <T1 as ReadJson>::read(cur)?;
            if !first {
                let s = cur.pull_raw();
                match s.kind {
                    6 => {}
                    5 => {
                        return Err(cur.error_here(format!(
                            "invalid length {}, expected {} \
                             elements for a tuple", 2, N,
                        )));
                    }
                    _ => {
                        return Err(cur.tok_err(s, "expected ',' or ']'"));
                    }
                }
            }
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 2, N,
                )));
            }
            cur.f_bump();
            let e2 = <T2 as ReadJson>::read(cur)?;
            if !first {
                let s = cur.pull_raw();
                match s.kind {
                    6 => {}
                    5 => {
                        return Err(cur.error_here(format!(
                            "invalid length {}, expected {} \
                             elements for a tuple", 3, N,
                        )));
                    }
                    _ => {
                        return Err(cur.tok_err(s, "expected ',' or ']'"));
                    }
                }
            }
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 3, N,
                )));
            }
            cur.f_bump();
            let e3 = <T3 as ReadJson>::read(cur)?;
            if !first {
                let s = cur.pull_raw();
                match s.kind {
                    6 => {}
                    5 => {
                        return Err(cur.error_here(format!(
                            "invalid length {}, expected {} \
                             elements for a tuple", 4, N,
                        )));
                    }
                    _ => {
                        return Err(cur.tok_err(s, "expected ',' or ']'"));
                    }
                }
            }
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 4, N,
                )));
            }
            cur.f_bump();
            let e4 = <T4 as ReadJson>::read(cur)?;
        let e = cur.pull_raw();
        if e.kind != 5 {
            return Err(cur.tok_err(e, "expected ']'"));
        }
        cur.f_exit();
        Ok((e0, e1, e2, e3, e4,))
    }
}

impl<T0: WriteJson, T1: WriteJson, T2: WriteJson, T3: WriteJson, T4: WriteJson> WriteJson for (T0, T1, T2, T3, T4, ) {
    fn write(&self, out: &mut String) -> Result<(), Error> {
        out.push('[');
        WriteJson::write(&self.0, out)?;
        out.push(',');
        WriteJson::write(&self.1, out)?;
        out.push(',');
        WriteJson::write(&self.2, out)?;
        out.push(',');
        WriteJson::write(&self.3, out)?;
        out.push(',');
        WriteJson::write(&self.4, out)?;
        out.push(']');
        Ok(())
    }
}

impl<'i, T0: ReadJson<'i>, T1: ReadJson<'i>, T2: ReadJson<'i>, T3: ReadJson<'i>, T4: ReadJson<'i>, T5: ReadJson<'i>> ReadJson<'i> for (T0, T1, T2, T3, T4, T5, ) {
    fn read<S: JsonSource<'i>>(
        cur: &mut JsonTyped<'i, S>,
    ) -> Result<Self, Error> {
        const N: usize = 6;
        let v = cur.pull_raw();
        if v.kind != 4 {
            return Err(cur.tok_err(v, "expected '['"));
        }
        cur.f_enter("")?;
        let mut first = true;
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 0, N,
                )));
            }
            cur.f_bump();
            let e0 = <T0 as ReadJson>::read(cur)?;
            if !first {
                let s = cur.pull_raw();
                match s.kind {
                    6 => {}
                    5 => {
                        return Err(cur.error_here(format!(
                            "invalid length {}, expected {} \
                             elements for a tuple", 1, N,
                        )));
                    }
                    _ => {
                        return Err(cur.tok_err(s, "expected ',' or ']'"));
                    }
                }
            }
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 1, N,
                )));
            }
            cur.f_bump();
            let e1 = <T1 as ReadJson>::read(cur)?;
            if !first {
                let s = cur.pull_raw();
                match s.kind {
                    6 => {}
                    5 => {
                        return Err(cur.error_here(format!(
                            "invalid length {}, expected {} \
                             elements for a tuple", 2, N,
                        )));
                    }
                    _ => {
                        return Err(cur.tok_err(s, "expected ',' or ']'"));
                    }
                }
            }
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 2, N,
                )));
            }
            cur.f_bump();
            let e2 = <T2 as ReadJson>::read(cur)?;
            if !first {
                let s = cur.pull_raw();
                match s.kind {
                    6 => {}
                    5 => {
                        return Err(cur.error_here(format!(
                            "invalid length {}, expected {} \
                             elements for a tuple", 3, N,
                        )));
                    }
                    _ => {
                        return Err(cur.tok_err(s, "expected ',' or ']'"));
                    }
                }
            }
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 3, N,
                )));
            }
            cur.f_bump();
            let e3 = <T3 as ReadJson>::read(cur)?;
            if !first {
                let s = cur.pull_raw();
                match s.kind {
                    6 => {}
                    5 => {
                        return Err(cur.error_here(format!(
                            "invalid length {}, expected {} \
                             elements for a tuple", 4, N,
                        )));
                    }
                    _ => {
                        return Err(cur.tok_err(s, "expected ',' or ']'"));
                    }
                }
            }
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 4, N,
                )));
            }
            cur.f_bump();
            let e4 = <T4 as ReadJson>::read(cur)?;
            if !first {
                let s = cur.pull_raw();
                match s.kind {
                    6 => {}
                    5 => {
                        return Err(cur.error_here(format!(
                            "invalid length {}, expected {} \
                             elements for a tuple", 5, N,
                        )));
                    }
                    _ => {
                        return Err(cur.tok_err(s, "expected ',' or ']'"));
                    }
                }
            }
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 5, N,
                )));
            }
            cur.f_bump();
            let e5 = <T5 as ReadJson>::read(cur)?;
        let e = cur.pull_raw();
        if e.kind != 5 {
            return Err(cur.tok_err(e, "expected ']'"));
        }
        cur.f_exit();
        Ok((e0, e1, e2, e3, e4, e5,))
    }
}

impl<T0: WriteJson, T1: WriteJson, T2: WriteJson, T3: WriteJson, T4: WriteJson, T5: WriteJson> WriteJson for (T0, T1, T2, T3, T4, T5, ) {
    fn write(&self, out: &mut String) -> Result<(), Error> {
        out.push('[');
        WriteJson::write(&self.0, out)?;
        out.push(',');
        WriteJson::write(&self.1, out)?;
        out.push(',');
        WriteJson::write(&self.2, out)?;
        out.push(',');
        WriteJson::write(&self.3, out)?;
        out.push(',');
        WriteJson::write(&self.4, out)?;
        out.push(',');
        WriteJson::write(&self.5, out)?;
        out.push(']');
        Ok(())
    }
}

impl<'i, T0: ReadJson<'i>, T1: ReadJson<'i>, T2: ReadJson<'i>, T3: ReadJson<'i>, T4: ReadJson<'i>, T5: ReadJson<'i>, T6: ReadJson<'i>> ReadJson<'i> for (T0, T1, T2, T3, T4, T5, T6, ) {
    fn read<S: JsonSource<'i>>(
        cur: &mut JsonTyped<'i, S>,
    ) -> Result<Self, Error> {
        const N: usize = 7;
        let v = cur.pull_raw();
        if v.kind != 4 {
            return Err(cur.tok_err(v, "expected '['"));
        }
        cur.f_enter("")?;
        let mut first = true;
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 0, N,
                )));
            }
            cur.f_bump();
            let e0 = <T0 as ReadJson>::read(cur)?;
            if !first {
                let s = cur.pull_raw();
                match s.kind {
                    6 => {}
                    5 => {
                        return Err(cur.error_here(format!(
                            "invalid length {}, expected {} \
                             elements for a tuple", 1, N,
                        )));
                    }
                    _ => {
                        return Err(cur.tok_err(s, "expected ',' or ']'"));
                    }
                }
            }
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 1, N,
                )));
            }
            cur.f_bump();
            let e1 = <T1 as ReadJson>::read(cur)?;
            if !first {
                let s = cur.pull_raw();
                match s.kind {
                    6 => {}
                    5 => {
                        return Err(cur.error_here(format!(
                            "invalid length {}, expected {} \
                             elements for a tuple", 2, N,
                        )));
                    }
                    _ => {
                        return Err(cur.tok_err(s, "expected ',' or ']'"));
                    }
                }
            }
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 2, N,
                )));
            }
            cur.f_bump();
            let e2 = <T2 as ReadJson>::read(cur)?;
            if !first {
                let s = cur.pull_raw();
                match s.kind {
                    6 => {}
                    5 => {
                        return Err(cur.error_here(format!(
                            "invalid length {}, expected {} \
                             elements for a tuple", 3, N,
                        )));
                    }
                    _ => {
                        return Err(cur.tok_err(s, "expected ',' or ']'"));
                    }
                }
            }
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 3, N,
                )));
            }
            cur.f_bump();
            let e3 = <T3 as ReadJson>::read(cur)?;
            if !first {
                let s = cur.pull_raw();
                match s.kind {
                    6 => {}
                    5 => {
                        return Err(cur.error_here(format!(
                            "invalid length {}, expected {} \
                             elements for a tuple", 4, N,
                        )));
                    }
                    _ => {
                        return Err(cur.tok_err(s, "expected ',' or ']'"));
                    }
                }
            }
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 4, N,
                )));
            }
            cur.f_bump();
            let e4 = <T4 as ReadJson>::read(cur)?;
            if !first {
                let s = cur.pull_raw();
                match s.kind {
                    6 => {}
                    5 => {
                        return Err(cur.error_here(format!(
                            "invalid length {}, expected {} \
                             elements for a tuple", 5, N,
                        )));
                    }
                    _ => {
                        return Err(cur.tok_err(s, "expected ',' or ']'"));
                    }
                }
            }
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 5, N,
                )));
            }
            cur.f_bump();
            let e5 = <T5 as ReadJson>::read(cur)?;
            if !first {
                let s = cur.pull_raw();
                match s.kind {
                    6 => {}
                    5 => {
                        return Err(cur.error_here(format!(
                            "invalid length {}, expected {} \
                             elements for a tuple", 6, N,
                        )));
                    }
                    _ => {
                        return Err(cur.tok_err(s, "expected ',' or ']'"));
                    }
                }
            }
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 6, N,
                )));
            }
            cur.f_bump();
            let e6 = <T6 as ReadJson>::read(cur)?;
        let e = cur.pull_raw();
        if e.kind != 5 {
            return Err(cur.tok_err(e, "expected ']'"));
        }
        cur.f_exit();
        Ok((e0, e1, e2, e3, e4, e5, e6,))
    }
}

impl<T0: WriteJson, T1: WriteJson, T2: WriteJson, T3: WriteJson, T4: WriteJson, T5: WriteJson, T6: WriteJson> WriteJson for (T0, T1, T2, T3, T4, T5, T6, ) {
    fn write(&self, out: &mut String) -> Result<(), Error> {
        out.push('[');
        WriteJson::write(&self.0, out)?;
        out.push(',');
        WriteJson::write(&self.1, out)?;
        out.push(',');
        WriteJson::write(&self.2, out)?;
        out.push(',');
        WriteJson::write(&self.3, out)?;
        out.push(',');
        WriteJson::write(&self.4, out)?;
        out.push(',');
        WriteJson::write(&self.5, out)?;
        out.push(',');
        WriteJson::write(&self.6, out)?;
        out.push(']');
        Ok(())
    }
}

impl<'i, T0: ReadJson<'i>, T1: ReadJson<'i>, T2: ReadJson<'i>, T3: ReadJson<'i>, T4: ReadJson<'i>, T5: ReadJson<'i>, T6: ReadJson<'i>, T7: ReadJson<'i>> ReadJson<'i> for (T0, T1, T2, T3, T4, T5, T6, T7, ) {
    fn read<S: JsonSource<'i>>(
        cur: &mut JsonTyped<'i, S>,
    ) -> Result<Self, Error> {
        const N: usize = 8;
        let v = cur.pull_raw();
        if v.kind != 4 {
            return Err(cur.tok_err(v, "expected '['"));
        }
        cur.f_enter("")?;
        let mut first = true;
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 0, N,
                )));
            }
            cur.f_bump();
            let e0 = <T0 as ReadJson>::read(cur)?;
            if !first {
                let s = cur.pull_raw();
                match s.kind {
                    6 => {}
                    5 => {
                        return Err(cur.error_here(format!(
                            "invalid length {}, expected {} \
                             elements for a tuple", 1, N,
                        )));
                    }
                    _ => {
                        return Err(cur.tok_err(s, "expected ',' or ']'"));
                    }
                }
            }
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 1, N,
                )));
            }
            cur.f_bump();
            let e1 = <T1 as ReadJson>::read(cur)?;
            if !first {
                let s = cur.pull_raw();
                match s.kind {
                    6 => {}
                    5 => {
                        return Err(cur.error_here(format!(
                            "invalid length {}, expected {} \
                             elements for a tuple", 2, N,
                        )));
                    }
                    _ => {
                        return Err(cur.tok_err(s, "expected ',' or ']'"));
                    }
                }
            }
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 2, N,
                )));
            }
            cur.f_bump();
            let e2 = <T2 as ReadJson>::read(cur)?;
            if !first {
                let s = cur.pull_raw();
                match s.kind {
                    6 => {}
                    5 => {
                        return Err(cur.error_here(format!(
                            "invalid length {}, expected {} \
                             elements for a tuple", 3, N,
                        )));
                    }
                    _ => {
                        return Err(cur.tok_err(s, "expected ',' or ']'"));
                    }
                }
            }
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 3, N,
                )));
            }
            cur.f_bump();
            let e3 = <T3 as ReadJson>::read(cur)?;
            if !first {
                let s = cur.pull_raw();
                match s.kind {
                    6 => {}
                    5 => {
                        return Err(cur.error_here(format!(
                            "invalid length {}, expected {} \
                             elements for a tuple", 4, N,
                        )));
                    }
                    _ => {
                        return Err(cur.tok_err(s, "expected ',' or ']'"));
                    }
                }
            }
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 4, N,
                )));
            }
            cur.f_bump();
            let e4 = <T4 as ReadJson>::read(cur)?;
            if !first {
                let s = cur.pull_raw();
                match s.kind {
                    6 => {}
                    5 => {
                        return Err(cur.error_here(format!(
                            "invalid length {}, expected {} \
                             elements for a tuple", 5, N,
                        )));
                    }
                    _ => {
                        return Err(cur.tok_err(s, "expected ',' or ']'"));
                    }
                }
            }
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 5, N,
                )));
            }
            cur.f_bump();
            let e5 = <T5 as ReadJson>::read(cur)?;
            if !first {
                let s = cur.pull_raw();
                match s.kind {
                    6 => {}
                    5 => {
                        return Err(cur.error_here(format!(
                            "invalid length {}, expected {} \
                             elements for a tuple", 6, N,
                        )));
                    }
                    _ => {
                        return Err(cur.tok_err(s, "expected ',' or ']'"));
                    }
                }
            }
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 6, N,
                )));
            }
            cur.f_bump();
            let e6 = <T6 as ReadJson>::read(cur)?;
            if !first {
                let s = cur.pull_raw();
                match s.kind {
                    6 => {}
                    5 => {
                        return Err(cur.error_here(format!(
                            "invalid length {}, expected {} \
                             elements for a tuple", 7, N,
                        )));
                    }
                    _ => {
                        return Err(cur.tok_err(s, "expected ',' or ']'"));
                    }
                }
            }
            first = false;
            if cur.peek_raw().kind == 5 {
                return Err(cur.error_here(format!(
                    "invalid length {}, expected {} elements \
                     for a tuple", 7, N,
                )));
            }
            cur.f_bump();
            let e7 = <T7 as ReadJson>::read(cur)?;
        let e = cur.pull_raw();
        if e.kind != 5 {
            return Err(cur.tok_err(e, "expected ']'"));
        }
        cur.f_exit();
        Ok((e0, e1, e2, e3, e4, e5, e6, e7,))
    }
}

impl<T0: WriteJson, T1: WriteJson, T2: WriteJson, T3: WriteJson, T4: WriteJson, T5: WriteJson, T6: WriteJson, T7: WriteJson> WriteJson for (T0, T1, T2, T3, T4, T5, T6, T7, ) {
    fn write(&self, out: &mut String) -> Result<(), Error> {
        out.push('[');
        WriteJson::write(&self.0, out)?;
        out.push(',');
        WriteJson::write(&self.1, out)?;
        out.push(',');
        WriteJson::write(&self.2, out)?;
        out.push(',');
        WriteJson::write(&self.3, out)?;
        out.push(',');
        WriteJson::write(&self.4, out)?;
        out.push(',');
        WriteJson::write(&self.5, out)?;
        out.push(',');
        WriteJson::write(&self.6, out)?;
        out.push(',');
        WriteJson::write(&self.7, out)?;
        out.push(']');
        Ok(())
    }
}

impl<T: WriteJson + ?Sized> WriteJson for Box<T> {
    #[inline]
    fn write(&self, out: &mut String) -> Result<(), Error> {
        (**self).write(out)
    }
}

// ---------------------------------------------------------------------
// The driver: pulls for hand readers + raw accessors for the lowering.

// The kind ABI, single-sourced from the DSL's emission (rung 1's
// named consts) — patterns need const paths, so the cast lives in
// each item; never a hand number.
pub(crate) const K_STRING: usize = crate::jsontoken::K_Str as usize;
pub(crate) const K_NUMBER: usize = crate::jsontoken::K_Num as usize;
pub(crate) const K_LBRACE: usize = crate::jsontoken::K_LBrace as usize;
pub(crate) const K_RBRACE: usize = crate::jsontoken::K_RBrace as usize;
pub(crate) const K_LBRACKET: usize =
    crate::jsontoken::K_LBracket as usize;
pub(crate) const K_RBRACKET: usize =
    crate::jsontoken::K_RBracket as usize;
pub(crate) const K_COMMA: usize = crate::jsontoken::K_Comma as usize;
pub(crate) const K_COLON: usize = crate::jsontoken::K_Colon as usize;
pub(crate) const K_TRUE: usize = crate::jsontoken::K_True as usize;
pub(crate) const K_FALSE: usize = crate::jsontoken::K_False as usize;
pub(crate) const K_NULL: usize = crate::jsontoken::K_Null as usize;

const SKIP_OTHER: u8 = 0;
const SKIP_OPEN: u8 = 1;
const SKIP_CLOSE: u8 = 2;
const SKIP_VALUE: u8 = 3;
const SKIP_SEPARATOR: u8 = 4;
const SKIP_CHUNK: usize = 16;
const SKIP_MAX_KIND: usize = {
    let mut k = 255;
    while SKIP_CLASS[k] == SKIP_OTHER {
        k -= 1;
    }
    k
};
/// What `skip_value` does with each kind.
const SKIP_CLASS: [u8; 256] = {
    let mut t = [SKIP_OTHER; 256];
    t[K_LBRACE] = SKIP_OPEN;
    t[K_LBRACKET] = SKIP_OPEN;
    t[K_RBRACE] = SKIP_CLOSE;
    t[K_RBRACKET] = SKIP_CLOSE;
    t[K_STRING] = SKIP_VALUE;
    t[K_NUMBER] = SKIP_VALUE;
    t[K_TRUE] = SKIP_VALUE;
    t[K_FALSE] = SKIP_VALUE;
    t[K_NULL] = SKIP_VALUE;
    t[K_COMMA] = SKIP_SEPARATOR;
    t[K_COLON] = SKIP_SEPARATOR;
    t
};

/// The depth-error sentinel: err_at's path reconstruction runs at the
/// ERROR index — the driver never mutates the source for errors (all
/// error construction is `&self`; the index used for the path is the
/// one passed in).
pub struct JsonTyped<'i, S: JsonSource<'i>> {
    src: S,
    pending: Option<Tok>,
    depth: u32,
    max_depth: u32,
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
    pub fn kind_at(&self, p: usize) -> u8 {
        self.src.kinds().get(p).copied().unwrap_or(EOF_KIND)
    }

    #[inline]
    pub fn pair_at(&self, p: usize) -> (u32, u32) {
        self.src.pairs().get(p).copied().unwrap_or((0, 0))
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

    /// Raw-key comparison against a literal (the guard for signature
    /// collisions).
    #[inline]
    pub fn key_matches(&self, ks: u32, ke: u32, lit: &str) -> bool {
        self.text_range(ks + 1, ke - 1) == lit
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

    /// Skips one value starting at token index `p`; the index after.
    pub fn skip_from(&self, mut p: usize) -> Result<usize, Error> {
        let mut depth = 0i64;
        loop {
            match self.kind_at(p) {
                2 | 4 => depth += 1,
                3 | 5 => {
                    depth -= 1;
                    if depth <= 0 {
                        if depth < 0 {
                            return Err(self.value_err(
                                p,
                                "unexpected closing brace",
                            ));
                        }
                        return Ok(p + 1);
                    }
                }
                0 | 1 | 8 | 9 | 10 => {
                    if depth == 0 {
                        return Ok(p + 1);
                    }
                }
                7 | 6 => {}
                _ => return Err(self.value_err(p, "expected a value")),
            }
            p += 1;
        }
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

    /// Spanned → Tok (the driver tier's push-backs).
    #[inline]
    fn spanned_tok(t: Spanned) -> Tok {
        Tok {
            kind: t.kind as u8,
            start: t.start as u32,
            len: t.len as u32,
        }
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

    fn expect(&mut self, want: usize, what: &str) -> Result<Spanned, Error> {
        let t = match self.pull_opt()? {
            Some(t) => t,
            None => {
                return Err(self.error_here(format!(
                    "expected {what}, found end of input"
                )))
            }
        };
        if t.kind != want {
            let found = self.src.text(t);
            return Err(self.error_here(format!(
                "expected {what}, found `{}`",
                found.escape_debug()
            )));
        }
        Ok(t)
    }

    /// Consumes `{`; `false` when the object is empty (`}` consumed,
    /// depth released). A non-`}` lookahead token is pushed back.
    pub fn begin_object(&mut self) -> Result<bool, Error> {
        self.enter()?;
        self.expect(K_LBRACE, "'{'")?;
        match self.pull_opt()? {
            Some(t) if t.kind == K_RBRACE => {
                self.depth -= 1;
                Ok(false)
            }
            Some(t) => {
                self.pending = Some(Self::spanned_tok(t));
                Ok(true)
            }
            None => Err(self.error_here("expected '}' or a key")),
        }
    }

    /// The next key's raw token (the `:` consumed), or `None` at `}`.
    pub fn next_key(&mut self) -> Result<Option<Spanned>, Error> {
        let t = match self.pull_opt()? {
            Some(t) => t,
            None => {
                return Err(
                    self.error_here("expected a key, found end of input")
                )
            }
        };
        let t = match t.kind {
            K_RBRACE => {
                self.depth -= 1;
                return Ok(None);
            }
            K_STRING => t,
            K_COMMA => self.expect(K_STRING, "a string key")?,
            _ => {
                let found = self.src.text(t);
                return Err(self.error_here(format!(
                    "expected a string key, found `{}`",
                    found.escape_debug()
                )));
            }
        };
        self.expect(K_COLON, "':'")?;
        Ok(Some(t))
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
        self.expect(K_LBRACKET, "'['")?;
        match self.pull_opt()? {
            Some(t) if t.kind == K_RBRACKET => {
                self.depth -= 1;
                Ok(false)
            }
            Some(t) => {
                self.pending = Some(Self::spanned_tok(t));
                Ok(true)
            }
            None => Err(self.error_here("expected ']' or a value")),
        }
    }

    /// `true` when another element follows (the `,` consumed).
    pub fn next_element(&mut self) -> Result<bool, Error> {
        let t = match self.pull_opt()? {
            Some(t) => t,
            None => {
                return Err(self.error_here(
                    "expected ']' or a value, found end of input",
                ))
            }
        };
        match t.kind {
            K_RBRACKET => {
                self.depth -= 1;
                Ok(false)
            }
            K_COMMA => Ok(true),
            _ => {
                let found = self.src.text(t);
                Err(self.error_here(format!(
                    "expected ',' or ']', found `{}`",
                    found.escape_debug()
                )))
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

    /// Skips one value (the driver-based readers' unknown-field walk).
    pub fn skip_value(&mut self) -> Result<(), Error> {
        let mut depth = 0i64;
        // Over a batch, walk the kinds alone. It stops short of anything that needs
        // an answer, which the loop below then gives, so the two can't disagree.
        if self.pending.is_none()
            && let Some((_, kinds)) = self.src.raw()
        {
            let mut i = self.src.index();
            let mut done = false;
            'walk: while !done {
                // Whole chunks, for as long as no close in one can reach the depth
                // the value started at and every kind in it is a known one.
                while depth > 0
                    && let Some(c) = kinds.get(i..).and_then(|r| r.first_chunk::<SKIP_CHUNK>())
                {
                    let (mut opens, mut closes, mut known) = (0i64, 0i64, true);
                    for &k in c {
                        opens += (k as usize == K_LBRACE || k as usize == K_LBRACKET) as i64;
                        closes += (k as usize == K_RBRACE || k as usize == K_RBRACKET) as i64;
                        known &= (k as usize) <= SKIP_MAX_KIND;
                    }
                    if !known || closes >= depth {
                        break;
                    }
                    depth += opens - closes;
                    i += SKIP_CHUNK;
                }
                let rest = kinds.get(i..).unwrap_or(&[]);
                if rest.is_empty() {
                    break;
                }
                for &k in rest.iter().take(SKIP_CHUNK) {
                    match SKIP_CLASS[k as usize] {
                        SKIP_OPEN => depth += 1,
                        SKIP_CLOSE => {
                            if depth <= 1 {
                                done = depth == 1;
                                i += done as usize;
                                break 'walk;
                            }
                            depth -= 1;
                        }
                        SKIP_VALUE => {
                            if depth == 0 {
                                done = true;
                                i += 1;
                                break 'walk;
                            }
                        }
                        SKIP_SEPARATOR => {}
                        _ => break 'walk,
                    }
                    i += 1;
                    // Opening a value is where a chunk can start.
                    if depth > 0 && SKIP_CLASS[k as usize] == SKIP_OPEN {
                        break;
                    }
                }
            }
            self.src.set_index(i);
            if done {
                return Ok(());
            }
        }
        loop {
            let t = match self.pull_opt()? {
                Some(t) => t,
                None => {
                    return Err(self.error_here(
                        "expected a value, found end of input",
                    ))
                }
            };
            match t.kind {
                K_LBRACE | K_LBRACKET => depth += 1,
                K_RBRACE | K_RBRACKET => {
                    depth -= 1;
                    if depth <= 0 {
                        if depth < 0 {
                            return Err(self.error_here(
                                "unexpected closing brace",
                            ));
                        }
                        return Ok(());
                    }
                }
                K_STRING | K_NUMBER | K_TRUE | K_FALSE | K_NULL => {
                    if depth == 0 {
                        return Ok(());
                    }
                }
                K_COLON | K_COMMA => {}
                _ => {
                    let found = self.src.text(t);
                    return Err(self.error_here(format!(
                        "expected a value, found `{}`",
                        found.escape_debug()
                    )));
                }
            }
        }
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
                if t.kind != K_NUMBER {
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
        if t.kind != K_NUMBER {
            let found = cur.span_text(t);
            let msg = format!(
                "expected a number, found `{}`",
                found.escape_debug()
            );
            return Err(cur.error_here(msg));
        }
        match cur.span_text(t).parse::<f64>() {
            Ok(v) => Ok(v),
            Err(_) => {
                let msg = format!("invalid number `{}`", cur.span_text(t));
                Err(cur.error_here(msg))
            }
        }
    }
}

impl<'i> ReadJson<'i> for bool {
    fn read<S: JsonSource<'i>>(cur: &mut JsonTyped<'i, S>) -> Result<Self, Error> {
        let t = cur.pull_value()?;
        match t.kind {
            K_TRUE => Ok(true),
            K_FALSE => Ok(false),
            _ => Err(cur.error_here("expected a boolean")),
        }
    }
}

impl<'i> ReadJson<'i> for String {
    fn read<S: JsonSource<'i>>(cur: &mut JsonTyped<'i, S>) -> Result<Self, Error> {
        let t = cur.pull_value()?;
        if t.kind != K_STRING {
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
        if cur.peek_kind()?.0 == K_NULL {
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
        let at = cur.pos();
        let t = cur.expect(K_STRING, "a string key")?;
        let key = cur.decode_key(t)?;
        cur.expect(K_COLON, "':'")?;
        let value = cur.value::<V>()?;
        if let Some(key) = insert(key, value) {
            return Err(cur.err_at(at, format!("duplicate key `{key}`")));
        }
        let Some(t) = cur.pull_opt()? else {
            return Err(cur.error_here("expected ',' or '}', found end of input"));
        };
        match t.kind {
            K_RBRACE => {
                cur.depth -= 1;
                return Ok(());
            }
            K_COMMA => {}
            _ => {
                let found = cur.src.text(t);
                return Err(cur.error_here(format!(
                    "expected ',' or '}}', found `{}`",
                    found.escape_debug()
                )));
            }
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
        if t.kind != K_STRING {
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
        if t.kind != K_STRING {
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
