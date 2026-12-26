//! [`read`], and `Read<'_, Msgpack>` for the std types.

use crate::grammar::msgpack::grammar::Prod;
use crate::reader::{Reader, Token};
use crate::{Error, Msgpack};
use parso_core::format::{kind, Read};
use parso_core::stream::Prefix;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher, Hash};

/// Reads one value of `T` and requires the input to end there.
pub fn read<'i, T: Read<'i, Msgpack>>(input: &'i [u8]) -> Result<T, Error> {
    let mut cur = Reader::new(input);
    let value = cur.value::<T>()?;
    if !cur.is_done()? {
        return Err(cur.error_here("the end of the input", "more bytes"));
    }
    Ok(value)
}

/// [`read`] under `limits` in place of [`Msgpack`]'s, [`Format::LIMITS`](crate::Format::LIMITS):
/// `read_with::<T>(bytes, Limits { depth: 16, ..Msgpack::LIMITS })`.
pub fn read_with<'i, T: Read<'i, Msgpack>>(input: &'i [u8], limits: crate::Limits) -> Result<T, Error> {
    let mut cur = Reader::new(input).with_limits(limits);
    let value = cur.value::<T>()?;
    if !cur.is_done()? {
        return Err(cur.error_here("the end of the input", "more bytes"));
    }
    Ok(value)
}

/// Reads one value off the front of `input`, which may hold more after
/// it or not yet all of it: the value and how many bytes it took, or
/// [`Prefix::Needed`] where the input ends before the value does, at its
/// end or inside a token, which more bytes may mend, with how many bytes
/// the value needs at least: exactly as many where the header cut says
/// a length. An error is of the bytes that are there. What a stream of
/// values is read by, [`Buffered`](crate::Buffered).
pub fn read_prefix<'i, T: Read<'i, Msgpack>>(input: &'i [u8]) -> Result<Prefix<T>, Error> {
    read_prefix_with(input, <Msgpack as crate::Format>::LIMITS)
}

/// [`read_prefix`] under `limits`.
pub fn read_prefix_with<'i, T: Read<'i, Msgpack>>(input: &'i [u8], limits: crate::Limits) -> Result<Prefix<T>, Error> {
    let mut cur = Reader::new(input).with_limits(limits);
    let read = cur.value::<T>().map(|value| (value, cur.pos()));
    Prefix::of_read(read, cur.ran_out(), input.len())
}

/// An integer token's number: the format has two ranges, and a number
/// is in the unsigned one unless it is negative.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    fn signed(n: i64) -> Int {
        if n < 0 { Int::Negative(n) } else { Int::Unsigned(n as u64) }
    }

    pub(crate) fn as_f64(self) -> f64 {
        match self {
            Int::Unsigned(n) => n as f64,
            Int::Negative(n) => n as f64,
        }
    }

    fn as_i128(self) -> i128 {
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
/// value first: left to itself the inliner took it out of that read as
/// the crate's other code grew, a call a value (`instruments.msgpack`
/// DOM 38.16 instructions a byte to 39.56), and inlined everywhere it
/// costs the typed reads (`github_events.msgpack` 7.11 to 7.28).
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

macro_rules! integers {
    ($($t:ty),*) => {$(
        impl<'i> Read<'i, Msgpack> for $t {
            const KINDS: u16 = kind::NUMBER;
            #[inline]
            fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
                let (prod, token) = cur.next_value("an integer")?;
                let Some(n) = integer(cur, &prod, token) else {
                    return Err(cur.mismatch(token, "an integer"));
                };
                let fits = match n {
                    Int::Unsigned(n) => <$t>::try_from(n).ok(),
                    Int::Negative(n) => <$t>::try_from(n).ok(),
                };
                match fits {
                    Some(n) => Ok(n),
                    None => Err(Error::range(token.start(), n, stringify!($t))),
                }
            }
        }
    )*};
}
integers!(u8, u16, u32, u64, usize, i8, i16, i32, i64, isize);

/// A float, or an integer as the float nearest it.
impl<'i> Read<'i, Msgpack> for f64 {
    const KINDS: u16 = kind::NUMBER;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let (prod, token) = cur.next_value("a number")?;
        match float(cur, &prod, token) {
            Some(f) => Ok(f),
            None => whole_as_float(cur, prod, token),
        }
    }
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

/// A float or an integer that an `f32` holds exactly; one it would
/// round, or take to infinity, is refused, as CBOR refuses it.
impl<'i> Read<'i, Msgpack> for f32 {
    const KINDS: u16 = kind::NUMBER;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.pos();
        let wide = f64::read(cur)?;
        let narrow = wide as f32;
        if f64::from(narrow) == wide || wide.is_nan() {
            Ok(narrow)
        } else {
            Err(not_f32(at, wide))
        }
    }
}

#[cold]
fn not_f32(at: usize, wide: f64) -> Error {
    Error::range(at, wide, "an f32 exactly")
}

impl<'i> Read<'i, Msgpack> for bool {
    const KINDS: u16 = kind::BOOL;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.next_value("a boolean")? {
            (Prod::r#true, _) => Ok(true),
            (Prod::r#false, _) => Ok(false),
            (_, token) => Err(cur.mismatch(token, "a boolean")),
        }
    }
}

/// Nil.
impl<'i> Read<'i, Msgpack> for () {
    const KINDS: u16 = kind::NULL;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.next_value("nil")? {
            (Prod::nil, _) => Ok(()),
            (_, token) => Err(cur.mismatch(token, "nil")),
        }
    }
}

/// A string's text, borrowed. MessagePack does not hold a string to
/// UTF-8; a Rust `str` is, so one that is not is refused here.
impl<'i> Read<'i, Msgpack> for &'i str {
    const KINDS: u16 = kind::TEXT;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.next_value("a string")? {
            (Prod::str, token) => std::str::from_utf8(cur.lexer().body(token))
                .map_err(|e| Error::syntax(token.start() + token.header() + e.valid_up_to(), "UTF-8 text", "bytes that are not UTF-8")),
            (_, token) => Err(cur.mismatch(token, "a string")),
        }
    }
}

impl<'i> Read<'i, Msgpack> for String {
    const KINDS: u16 = kind::TEXT;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        <&str>::read(cur).map(str::to_owned)
    }
}

impl<'i> Read<'i, Msgpack> for Cow<'i, str> {
    const KINDS: u16 = kind::TEXT;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        <&str>::read(cur).map(Cow::Borrowed)
    }
}

/// A `bin` token's bytes, borrowed. A `Vec<u8>` is an array of
/// integers, as every `Vec` is an array.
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

/// Nil is `None`; anything else is `T`.
impl<'i, T: Read<'i, Msgpack>> Read<'i, Msgpack> for Option<T> {
    const KINDS: u16 = kind::NULL | T::KINDS;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        if cur.peek_value() == Some(Prod::nil) {
            cur.next("nil")?;
            return Ok(None);
        }
        T::read(cur).map(Some)
    }
}

impl<'i, T: Read<'i, Msgpack>> Read<'i, Msgpack> for Vec<T> {
    const KINDS: u16 = kind::ARRAY;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let len = cur.begin_array()?;
        let mut out = Vec::with_capacity(cur.lexer().room_for(len));
        for _ in 0..len {
            match T::read(cur) {
                Ok(item) => out.push(item),
                Err(e) => return Err(e.in_index(out.len())),
            }
        }
        Ok(out)
    }
}

/// A later pair of the same key replaces an earlier one.
impl<'i, K: Read<'i, Msgpack> + Ord, V: Read<'i, Msgpack>> Read<'i, Msgpack> for BTreeMap<K, V> {
    const KINDS: u16 = kind::MAP;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let mut out = BTreeMap::new();
        for _ in 0..cur.begin_map()? {
            let key = K::read(cur)?;
            out.insert(key, V::read(cur)?);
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
        let mut out = HashMap::with_capacity_and_hasher(cur.lexer().room_for(len), S::default());
        for _ in 0..len {
            let key = K::read(cur)?;
            out.insert(key, V::read(cur)?);
        }
        Ok(out)
    }
}

/// A tuple is an array of exactly its length.
macro_rules! tuples {
    (@len $($t:ident)+) => { [$(stringify!($t)),+].len() };
    ($(($($t:ident),+))*) => {$(
        impl<'i, $($t: Read<'i, Msgpack>),+> Read<'i, Msgpack> for ($($t,)+) {
            const KINDS: u16 = kind::ARRAY;
            #[inline]
            fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
                cur.begin_array_of(tuples!(@len $($t)+))?;
                Ok(($($t::read(cur)?,)+))
            }
        }
    )*};
}
tuples! { (A) (A, B) (A, B, C) (A, B, C, D) }

/// A value's bytes as they stood, unread: `Raw`, `Spanned` and `WithRaw`.
impl<'i> Read<'i, Msgpack> for parso_core::format::Raw<'i> {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.pos();
        cur.skip_value()?;
        Ok(parso_core::format::Raw(cur.raw_since(at)))
    }
}

impl<'i, T: Read<'i, Msgpack>> Read<'i, Msgpack> for parso_core::format::Spanned<T> {
    const KINDS: u16 = T::KINDS;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.pos();
        let value = T::read(cur)?;
        Ok(parso_core::format::Spanned { value, span: at..cur.pos() })
    }
}

impl<'i, T: Read<'i, Msgpack>> Read<'i, Msgpack> for parso_core::format::WithRaw<'i, T> {
    const KINDS: u16 = T::KINDS;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.pos();
        let value = T::read(cur)?;
        Ok(parso_core::format::WithRaw { value, raw: parso_core::format::Raw(cur.raw_since(at)) })
    }
}
