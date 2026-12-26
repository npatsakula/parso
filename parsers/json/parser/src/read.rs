//! [`read`], and [`Read`] in JSON for the std types. A type reads itself
//! from one value position; `'i` is the input's lifetime, which fields of
//! `&'i str` and `Cow<'i, str>` borrow (zero copy where the text has no
//! escape; `Cow` owns exactly the escaped ones, and `&'i str` refuses
//! them) — a map's key too.

use crate::grammar::json_grammar::{self as g, steps as st, Prod};
use crate::reader::{accept, Reader};
use crate::string::unescape;
use crate::{Error, ErrorKind, Json};
use parso_format::{kind, Read};
use parso_format::FromTextKey;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::hash::BuildHasher;

/// Reads one json value of `T` and requires the input to end there.
pub fn read<'i, T: Read<'i, Json>>(input: &'i str) -> Result<T, Error> {
    let mut cur = Reader::new(input)?;
    let v = cur.value::<T>().map_err(|e| cur.placed(e))?;
    if let Some(t) = cur.next_token()? {
        return Err(Error::syntax(t.start, "the end of the input", "more after the value"));
    }
    Ok(v)
}

/// [`read`] under `limits` in place of [`Json`]'s, nesting 128 deep:
/// `read_with::<T>(text, Limits { depth: 16, ..Json::LIMITS })`.
pub fn read_with<'i, T: Read<'i, Json>>(input: &'i str, limits: parso_format::Limits) -> Result<T, Error> {
    let mut cur = Reader::new(input)?.with_limits(limits);
    let v = cur.value::<T>().map_err(|e| cur.placed(e))?;
    if let Some(t) = cur.next_token()? {
        return Err(Error::syntax(t.start, "the end of the input", "more after the value"));
    }
    Ok(v)
}

/// The value of `T` a reader stands before, and the end of the input
/// after it: the read of a dialect whose reader is made otherwise.
pub(crate) fn read_whole<'i, T: Read<'i, Json>>(mut cur: Reader<'i>) -> Result<T, Error> {
    let v = cur.value::<T>().map_err(|e| cur.placed(e))?;
    if let Some(t) = cur.next_token()? {
        return Err(Error::syntax(t.start, "the end of the input", "more after the value"));
    }
    Ok(v)
}

/// The number at `t` does not fit `target`.
#[cold]
#[inline(never)]
fn out_of_range(cur: &Reader<'_>, t: parso_core::lex::Spanned, target: &'static str) -> Error {
    cur.err_tok(t.start, ErrorKind::Range { value: cur.text_at(t).to_string(), target: target.into() })
}

/// The value at `t` is of another kind than `expected`, or `t` is no
/// value at all, which is a syntax error of what the grammar could have
/// read there.
#[cold]
fn mistyped(cur: &Reader<'_>, t: parso_core::lex::Spanned, expected: &'static str) -> Error {
    let text = crate::reader::shown(cur.text_at(t));
    let kind = match g::choose_value(t.kind as u8) {
        Some(_) => ErrorKind::Type { expected: expected.into(), found: format!("`{text}`").into() },
        None => ErrorKind::Syntax {
            expected: crate::Expected::Names(vec![g::choose_value_expected_text().into()]),
            found: crate::Found::Text(text),
            contexts: Vec::new(),
        },
    };
    cur.err_tok(t.start, kind)
}

macro_rules! number_via_parse {
    ($($t:ty),*) => {$(
        impl<'i> Read<'i, Json> for $t {
            const KINDS: u16 = kind::INT;
            fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
                let t = cur.pull_value()?;
                if g::choose_value(t.kind as u8) != Some(Prod::number) {
                    return Err(mistyped(cur, t, "a number"));
                }
                match cur.span_text(t).parse::<$t>() {
                    Ok(v) => Ok(v),
                    Err(_) => Err(out_of_range(cur, t, stringify!($t))),
                }
            }
        }
    )*};
}
number_via_parse!(u8, u16, u32, u64, usize, u128, i8, i16, i32, i64, isize, i128);

/// A moment as RFC 3339 text, `"2012-12-24T12:15:30.501Z"`, any offset.
impl<'i> Read<'i, Json> for std::time::SystemTime {
    const KINDS: u16 = kind::TEXT;
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let parso_format::Spanned { value, span } = parso_format::Spanned::<Cow<'i, str>>::read(cur)?;
        parso_format::time::system_time_of(&value).map_err(|e| Error::custom(e).with_span(span))
    }
}

impl<'i> Read<'i, Json> for f64 {
    const KINDS: u16 = kind::NUMBER;
    const WRITTEN: u16 = kind::FLOAT;
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let t = cur.pull_value()?;
        if g::choose_value(t.kind as u8) != Some(Prod::number) {
            return Err(mistyped(cur, t, "a number"));
        }
        match crate::number::parse_f64(cur.span_text(t)) {
            Some(v) => Ok(v),
            None => Err(out_of_range(cur, t, "f64")),
        }
    }
}

/// The `f32` nearest the number's text, rounded once from the text and
/// not by way of an `f64`, as `f64`'s is the `f64` nearest it.
impl<'i> Read<'i, Json> for f32 {
    const KINDS: u16 = kind::NUMBER;
    const WRITTEN: u16 = kind::FLOAT;
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let t = cur.pull_value()?;
        if g::choose_value(t.kind as u8) != Some(Prod::number) {
            return Err(mistyped(cur, t, "a number"));
        }
        match cur.span_text(t).parse::<f32>() {
            Ok(v) if v.is_finite() => Ok(v),
            _ => Err(out_of_range(cur, t, "f32")),
        }
    }
}

impl<'i> Read<'i, Json> for bool {
    const KINDS: u16 = kind::BOOL;
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let t = cur.pull_value()?;
        match g::choose_value(t.kind as u8) {
            Some(Prod::r#true) => Ok(true),
            Some(Prod::r#false) => Ok(false),
            _ => Err(mistyped(cur, t, "a boolean")),
        }
    }
}

impl<'i> Read<'i, Json> for String {
    const KINDS: u16 = kind::TEXT;
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let t = cur.pull_value()?;
        if g::choose_value(t.kind as u8) != Some(Prod::string) {
            return Err(mistyped(cur, t, "a string"));
        }
        let raw = cur.span_text(t);
        let decoded = match unescape(&raw[1..raw.len() - 1]) {
            Ok(d) => d.into_owned(),
            Err(e) => return Err(e.with_span(t.start + 1..t.start + 1)),
        };
        Ok(decoded)
    }
}

/// `null` reads `None` at value positions (inside arrays); a derived
/// struct's `Option` field is `None` where absent and where `null`.
impl<'i, T: Read<'i, Json>> Read<'i, Json> for Option<T> {
    const KINDS: u16 = kind::NULL | T::KINDS;
    const WRITTEN: u16 = kind::NULL | T::WRITTEN;
    const TEXT: parso_format::lang::Lang = T::TEXT;
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        if g::choose_value(cur.peek_kind()?.0 as u8) == Some(Prod::null) {
            cur.consume_peeked();
            return Ok(None);
        }
        T::read(cur).map(Some)
    }
}

/// Repeated elements.
impl<'i, T: Read<'i, Json>> Read<'i, Json> for Vec<T> {
    const KINDS: u16 = kind::ARRAY;
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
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

/// A fixed-length array, bounded to at most `N` elements read.
impl<'i, T: Read<'i, Json>, const N: usize> Read<'i, Json> for [T; N] {
    const KINDS: u16 = kind::ARRAY;
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.byte_pos() as usize;
        if !cur.begin_array()? {
            return Vec::<T>::new().try_into().map_err(|_| {
                Error::custom(format!("expected {N} items, found 0")).with_span(at..cur.byte_pos() as usize)
            });
        }
        let mut out = Vec::with_capacity(N.min(1024));
        loop {
            if out.len() == N {
                return Err(Error::custom(format!("expected {N} items, found more")).with_span(at..cur.byte_pos() as usize));
            }
            out.push(cur.value::<T>()?);
            if !cur.next_element()? {
                let end = cur.byte_pos() as usize;
                return out.try_into().map_err(|items: Vec<T>| {
                    Error::custom(format!("expected {N} items, found {}", items.len())).with_span(at..end)
                });
            }
        }
    }
}

/// One object into a map, each key made by [`FromTextKey`]: `"7"` is the
/// key `7` of a `HashMap<u32, V>`, and a `&str` key borrows the input
/// where the key has no escape. A repeated key is an error, the same
/// as a repeated field in a derived struct, where `serde_json` keeps the
/// last one. `insert` hands a repeated key back.
fn read_map<'i, K: FromTextKey<'i> + parso_format::TextKey, V: Read<'i, Json>>(
    cur: &mut Reader<'i>,
    mut insert: impl FnMut(K, V) -> Option<K>,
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
        let key = K::from_text(cur.decode_key(t)?).map_err(|message| cur.err_at(at, ErrorKind::Custom { message }))?;
        let value = cur.value::<V>()?;
        if let Some(key) = insert(key, value) {
            let (first, name) = (None, key.to_text().into_owned());
            return Err(cur.err_at(at, ErrorKind::Duplicate { what: "key", name, first }));
        }
    }
}

impl<'i, K: FromTextKey<'i> + parso_format::TextKey + Ord, V: Read<'i, Json>> Read<'i, Json> for BTreeMap<K, V> {
    const KINDS: u16 = kind::MAP;
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        use std::collections::btree_map::Entry;
        let mut out = BTreeMap::new();
        read_map(cur, |k, v| match out.entry(k) {
            Entry::Occupied(e) => Some(e.remove_entry().0),
            Entry::Vacant(e) => {
                e.insert(v);
                None
            }
        })?;
        Ok(out)
    }
}

impl<'i, K: FromTextKey<'i> + parso_format::TextKey + Eq + std::hash::Hash, V: Read<'i, Json>, H: BuildHasher + Default> Read<'i, Json> for HashMap<K, V, H> {
    const KINDS: u16 = kind::MAP;
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        use std::collections::hash_map::Entry;
        let mut out = HashMap::default();
        read_map(cur, |k, v| match out.entry(k) {
            Entry::Occupied(e) => Some(e.remove_entry().0),
            Entry::Vacant(e) => {
                e.insert(v);
                None
            }
        })?;
        Ok(out)
    }
}

/// `&'i str`: the zero-copy read — borrowed when the content is
/// clean, an honest error when it carries escapes (decoded escapes
/// cannot borrow; `Cow` owns exactly those).
impl<'i> Read<'i, Json> for &'i str {
    const KINDS: u16 = kind::TEXT;
    fn read(
        cur: &mut Reader<'i>,
    ) -> Result<Self, Error> {
        let t = cur.pull_value()?;
        if g::choose_value(t.kind as u8) != Some(Prod::string) {
            return Err(mistyped(cur, t, "a string"));
        }
        let raw = cur.text_at(t);
        if raw.as_bytes().contains(&b'\\') {
            return Err(Error::custom("a string with escapes, which a `&str` cannot borrow: read a `Cow<str>` or a `String`")
                .with_span(t.start..t.start));
        }
        Ok(&raw[1..raw.len() - 1])
    }
}

/// `Cow<'i, str>`: borrows when clean, owns exactly the escapes —
/// tier-two borrowing, json's spelling of the xml lesson.
impl<'i> Read<'i, Json> for Cow<'i, str> {
    const KINDS: u16 = kind::TEXT;
    fn read(
        cur: &mut Reader<'i>,
    ) -> Result<Self, Error> {
        let t = cur.pull_value()?;
        if g::choose_value(t.kind as u8) != Some(Prod::string) {
            return Err(mistyped(cur, t, "a string"));
        }
        let raw = cur.text_at(t);
        if !raw.as_bytes().contains(&b'\\') {
            return Ok(Cow::Borrowed(&raw[1..raw.len() - 1]));
        }
        Ok(unescape(&raw[1..raw.len() - 1]).map_err(|e| e.with_span(t.start + 1..t.start + 1))?)
    }
}

// Tuples as ordinary types (composition: Option<(A, B)>,
// Vec<(K, V)>, …). The derive lowers direct tuple fields inline;
// these impls serve every other position. Arity 0..=12; the read
// side carries the same arity messages as the derive's inline arm,
// and like it asks the grammar what each separator decides.
impl<'i> Read<'i, Json> for () {
    const KINDS: u16 = kind::ARRAY;
    fn read(
        cur: &mut Reader<'i>,
    ) -> Result<Self, Error> {
        let v = st::pull(cur);
        let Ok(st::Choice_value::array(open)) = st::begin_value().choose(v.kind()) else {
            return Err(cur.type_err(v.tok(), "'['"));
        };
        let elements = accept!(cur, open, v).enter();
        let e = st::pull(cur);
        let Ok(st::Choice_elements::nil(close)) = elements.choose(e.kind()) else {
            return Err(cur.tok_err(e.tok(), "']'"));
        };
        Ok(accept!(cur, close, e).give(()))
    }
}

#[cold]
fn tuple_short<'i>(cur: &Reader<'i>, have: usize, want: usize) -> Error {
    cur.error_of(ErrorKind::Type { expected: format!("an array of {want}").into(), found: format!("one of {have}").into() })
}

macro_rules! tuple_json {
    ($n:literal; $T0:ident $e0:ident 0 $(, $T:ident $e:ident $i:tt)*) => {
        impl<'i, $T0: Read<'i, Json> $(, $T: Read<'i, Json>)*> Read<'i, Json> for ($T0, $($T,)*) {
            const KINDS: u16 = kind::ARRAY;
            fn read(
                cur: &mut Reader<'i>,
            ) -> Result<Self, Error> {
                let v = st::pull(cur);
                {
                    let Ok(st::Choice_value::array(open)) = st::begin_value().choose(v.kind()) else {
                        return Err(cur.type_err(v.tok(), "'['"));
                    };
                    let elements = accept!(cur, open, v).enter();
                    cur.enter()?;
                    // The first element is looked at and not pulled, another
                    // reader being the one to take it, and to refuse a token
                    // no value starts with.
                    let before = match elements.unless_empty(cur.peek_raw().kind) {
                        st::Choice_elements::cons(before) => before,
                        st::Choice_elements::nil(_) => return Err(tuple_short(cur, 0, $n)),
                    };
                    let $e0 = <$T0 as Read<'_, Json>>::read(cur)?;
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
                        let $e = <$T as Read<'_, Json>>::read(cur)?;
                        let rest = before.delegated().enter();
                    )*
                    let e = st::pull(cur);
                    let Ok(st::Choice_elements_rest::nil(close)) = rest.choose(e.kind()) else {
                        return Err(cur.tok_err(e.tok(), "']'"));
                    };
                    let done = accept!(cur, close, e);
                    cur.exit();
                    Ok(done.give(($e0, $($e,)*)))
                }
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
tuple_json!(9; T0 e0 0, T1 e1 1, T2 e2 2, T3 e3 3, T4 e4 4, T5 e5 5, T6 e6 6, T7 e7 7, T8 e8 8);
tuple_json!(10; T0 e0 0, T1 e1 1, T2 e2 2, T3 e3 3, T4 e4 4, T5 e5 5, T6 e6 6, T7 e7 7, T8 e8 8, T9 e9 9);
tuple_json!(11; T0 e0 0, T1 e1 1, T2 e2 2, T3 e3 3, T4 e4 4, T5 e5 5, T6 e6 6, T7 e7 7, T8 e8 8, T9 e9 9, T10 e10 10);
tuple_json!(12; T0 e0 0, T1 e1 1, T2 e2 2, T3 e3 3, T4 e4 4, T5 e5 5, T6 e6 6, T7 e7 7, T8 e8 8, T9 e9 9, T10 e10 10, T11 e11 11);

/// A value's text as it stood, unread: `Raw`, `Spanned` and `WithRaw`.
impl<'i> Read<'i, Json> for parso_format::Raw<'i> {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.byte_pos();
        cur.skip_value()?;
        Ok(parso_format::Raw(cur.raw_since(at).as_bytes()))
    }
}

impl<'i, T: Read<'i, Json>> Read<'i, Json> for parso_format::Spanned<T> {
    const KINDS: u16 = T::KINDS;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.byte_pos();
        let value = T::read(cur)?;
        let end = at as usize + cur.raw_since(at).len();
        Ok(parso_format::Spanned { value, span: at as usize..end })
    }
}

impl<'i, T: Read<'i, Json>> Read<'i, Json> for parso_format::WithRaw<'i, T> {
    const KINDS: u16 = T::KINDS;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.byte_pos();
        let value = T::read(cur)?;
        Ok(parso_format::WithRaw { value, raw: parso_format::Raw(cur.raw_since(at).as_bytes()) })
    }
}

/// A string and where it stood, for a text parsed further: `Text<P>`.
impl<'i> Read<'i, Json> for parso_format::TextAt<'i> {
    const KINDS: u16 = kind::TEXT;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.byte_pos();
        let text = <Cow<'i, str>>::read(cur)?;
        let raw = cur.raw_since(at).as_bytes();
        Ok(parso_format::TextAt::new(text, at as usize..at as usize + raw.len(), raw, crate::string::escaped))
    }
}
