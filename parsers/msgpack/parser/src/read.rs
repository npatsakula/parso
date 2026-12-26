//! [`read`], and `Read<'_, Msgpack>` for the std types.

use crate::grammar::msgpack::grammar::Prod;
use crate::reader::{Reader, Token};
use crate::{Error, Msgpack};
use parso_format::{kind, Read};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher, Hash};

parso_format::read_entry_points!(Msgpack, Reader);

/// An integer token's number: the format has two ranges, and a number
/// is in the unsigned one unless it is negative.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Int {
    Unsigned(u64),
    Negative(i64),
}

impl std::fmt::Display for Int {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Int::Unsigned(n) => n.fmt(f),
            Int::Negative(n) => n.fmt(f),
        }
    }
}

impl Int {
    pub(crate) fn signed(n: i64) -> Int {
        if n < 0 { Int::Negative(n) } else { Int::Unsigned(n as u64) }
    }

    pub(crate) fn as_f64(self) -> f64 {
        match self {
            Int::Unsigned(n) => n as f64,
            Int::Negative(n) => n as f64,
        }
    }

    pub(crate) fn as_i128(self) -> i128 {
        match self {
            Int::Unsigned(n) => i128::from(n),
            Int::Negative(n) => i128::from(n),
        }
    }

    /// Whether `f`, its `as_f64`, is it exactly: all to 2^53 are, the
    /// test of the rest out of the way of the many that are small.
    #[inline]
    fn exactly(self, f: f64) -> bool {
        match self {
            Int::Unsigned(n) => n <= 1 << 53 || (f < 18_446_744_073_709_551_616.0 && f as u64 == n),
            Int::Negative(n) => n >= -(1 << 53) || f as i64 == n,
        }
    }
}

/// An integer token's number, or `None` for a token that is not one.
#[inline]
pub(crate) fn integer(cur: &Reader<'_>, prod: &Prod, token: Token) -> Option<Int> {
    integer_inline(cur, prod, token)
}

/// [`integer`] always inlined, for `Value::read`, which asks it of every
/// value first. Measured: left to the inliner it became a call a value
/// in that read, and inlined everywhere it slows the typed reads.
#[inline(always)]
pub(crate) fn integer_inline(cur: &Reader<'_>, prod: &Prod, token: Token) -> Option<Int> {
    let body = cur.lexer().after_tag(token);
    macro_rules! be {
        ($t:ty) => {
            <$t>::from_be_bytes(body.try_into().expect("its width by the lexer")).into()
        };
    }
    Some(match prod {
        Prod::pos_fix => Int::Unsigned(u64::from(cur.lexer().bytes(token)[0])),
        Prod::neg_fix => Int::Negative(i64::from(cur.lexer().bytes(token)[0] as i8)),
        Prod::u8 => Int::Unsigned(be!(u8)),
        Prod::u16 => Int::Unsigned(be!(u16)),
        Prod::u32 => Int::Unsigned(be!(u32)),
        Prod::u64 => Int::Unsigned(be!(u64)),
        Prod::i8 => Int::signed(be!(i8)),
        Prod::i16 => Int::signed(be!(i16)),
        Prod::i32 => Int::signed(be!(i32)),
        Prod::i64 => Int::signed(be!(i64)),
        _ => return None,
    })
}

/// A float token's number, the narrower widened.
#[inline]
pub(crate) fn float(cur: &Reader<'_>, prod: &Prod, token: Token) -> Option<f64> {
    let body = cur.lexer().after_tag(token);
    Some(match prod {
        Prod::f32 => f64::from(f32::from_be_bytes(body.try_into().expect("four bytes by the lexer"))),
        Prod::f64 => f64::from_be_bytes(body.try_into().expect("eight bytes by the lexer")),
        _ => return None,
    })
}

// `Read<Msgpack>` for the std types, each value's own words one closure
// in `std_reads!`'s order: the integer's number (its `Int` an enum of
// two ranges, each tried as it is), the number, the `f32`, the
// boolean, the string, `Option`'s nil, and the array read by its
// count, a `for` over as many.
parso_format::std_reads! {
    #[inline]
    Msgpack, Reader, next_value,
    (arms Int::Unsigned, Int::Negative, integer),
    |cur: &mut Reader<'_>| {
        let (prod, token) = cur.next_value("a number")?;
        match float(cur, &prod, token) {
            Some(f) => Ok(f),
            None => whole_as_float(cur, prod, token),
        }
    },
    |cur: &mut Reader<'_>| {
        let at = cur.pos();
        let wide = f64::read(cur)?;
        let narrow = wide as f32;
        if f64::from(narrow) == wide || wide.is_nan() {
            Ok(narrow)
        } else {
            Err(not_f32(at, wide))
        }
    },
    |cur: &mut Reader<'_>| match cur.next_value("a boolean")? {
        (Prod::r#true, _) => Ok(true),
        (Prod::r#false, _) => Ok(false),
        (_, token) => Err(cur.mismatch(token, "a boolean")),
    },
    Prod::nil, "nil",
    text_of,
    |cur: &mut Reader<'_>| <&str>::read(cur).map(str::to_owned),
    borrowed,
    |cur: &mut Reader<'_>| cur.peek_value() == Some(Prod::nil),
    |cur: &mut Reader<'_>| cur.next("nil"),
    counted,
    bytes_of,
}

/// Out of line, so that a float read is small where it is inlined.
#[inline(never)]
fn whole_as_float(cur: &Reader<'_>, prod: Prod, token: Token) -> Result<f64, Error> {
    match integer(cur, &prod, token) {
        // An integer past 2^53 has no f64 of its own; it is refused, not
        // read as a neighbour, as CBOR refuses it.
        Some(n) => match n.as_f64() {
            f if n.exactly(f) => Ok(f),
            _ => Err(Error::range(token.start(), n.as_i128(), "an f64 exactly")),
        },
        None => Err(cur.mismatch(token, "a number")),
    }
}

#[cold]
fn not_f32(at: usize, wide: f64) -> Error {
    Error::range(at, wide, "an f32 exactly")
}

/// A string's text, borrowed. MessagePack does not hold a string to
/// UTF-8; a Rust `str` is, so one that is not is refused here.
fn text_of<'i>(cur: &mut Reader<'i>) -> Result<&'i str, Error> {
    match cur.next_value("a string")? {
        (Prod::str, token) => std::str::from_utf8(cur.lexer().body(token))
            .map_err(|e| Error::syntax(token.start() + token.header() + e.valid_up_to(), "UTF-8 text", "bytes that are not UTF-8")),
        (_, token) => Err(cur.mismatch(token, "a string")),
    }
}

fn borrowed<'i>(cur: &mut Reader<'i>) -> Result<Cow<'i, str>, Error> {
    text_of(cur).map(Cow::Borrowed)
}

/// A `bin` token's bytes, borrowed: what a `Vec<u8>` reads by its
/// type, its `OF_BYTES` hook, as a `Cow<[u8]>` is.
fn bytes_of<'i>(cur: &mut Reader<'i>) -> Result<Cow<'i, [u8]>, Error> {
    match cur.next_value("bytes")? {
        (Prod::bin, token) => Ok(Cow::Borrowed(cur.lexer().body(token))),
        (_, token) => Err(cur.mismatch(token, "bytes")),
    }
}

/// A byte string's bytes, borrowed.
impl<'i> Read<'i, Msgpack> for &'i [u8] {
    const KINDS: u16 = kind::BYTES;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.next_value("bytes")? {
            (Prod::bin, token) => Ok(cur.lexer().body(token)),
            (_, token) => Err(cur.mismatch(token, "bytes")),
        }
    }
}

/// A byte string, borrowed.
impl<'i> Read<'i, Msgpack> for Cow<'i, [u8]> {
    const KINDS: u16 = kind::BYTES;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        bytes_of(cur)
    }
}

/// A key the map has twice is refused, at the later, as CBOR's and
/// BSON's are — before, the later pair took the earlier's place.
impl<'i, K: Read<'i, Msgpack> + Ord, V: Read<'i, Msgpack>> Read<'i, Msgpack> for BTreeMap<K, V> {
    const KINDS: u16 = kind::MAP;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let mut out = BTreeMap::new();
        for _ in 0..cur.begin_map()? {
            let at = cur.pos();
            let key = K::read(cur)?;
            let end = cur.pos();
            if out.insert(key, V::read(cur)?).is_some() {
                return Err(twice(at, &cur.lexer().input()[at..end]));
            }
        }
        Ok(out)
    }
}

impl<'i, K, V, S> Read<'i, Msgpack> for HashMap<K, V, S>
where
    K: Read<'i, Msgpack> + Eq + Hash,
    V: Read<'i, Msgpack>,
    S: BuildHasher + Default,
{
    const KINDS: u16 = kind::MAP;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let len = cur.begin_map()?;
        let mut out = HashMap::with_capacity_and_hasher(cur.lexer().room_for::<(K, V)>(len), S::default());
        for _ in 0..len {
            let at = cur.pos();
            let key = K::read(cur)?;
            let end = cur.pos();
            if out.insert(key, V::read(cur)?).is_some() {
                return Err(twice(at, &cur.lexer().input()[at..end]));
            }
        }
        Ok(out)
    }
}

#[cold]
fn twice(at: usize, key: &[u8]) -> Error {
    use parso_core::syntax::Found;
    Error::duplicate(at, "key", key.found())
}

/// A value's bytes as they stood, unread: `Raw`, `Spanned` and `WithRaw`.
impl<'i> Read<'i, Msgpack> for parso_format::Raw<'i> {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.pos();
        cur.skip_value()?;
        Ok(parso_format::Raw(cur.raw_since(at)))
    }
}

impl<'i, T: Read<'i, Msgpack>> Read<'i, Msgpack> for parso_format::Spanned<T> {
    const KINDS: u16 = T::KINDS;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.pos();
        let value = T::read(cur)?;
        Ok(parso_format::Spanned { value, span: at..cur.pos() })
    }
}

impl<'i, T: Read<'i, Msgpack>> Read<'i, Msgpack> for parso_format::WithRaw<'i, T> {
    const KINDS: u16 = T::KINDS;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.pos();
        let value = T::read(cur)?;
        Ok(parso_format::WithRaw { value, raw: parso_format::Raw(cur.raw_since(at)) })
    }
}

parso_format::text_at!(Msgpack, Reader);
