//! [`read`], and `Read<'_, Cbor>` for the std types.

use crate::grammar::cbor::grammar::Prod;
use crate::grammar::{argument, half};
use crate::reader::{utf8, Reader, Token};
use crate::{Cbor, Error};
use parso_format::{kind, Read};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher, Hash};

parso_format::read_entry_points!(Cbor, Reader);

/// An integer token's number, from `-2^64` to `2^64 - 1`, or `None` for
/// a token that is not one.
#[inline]
pub(crate) fn integer(cur: &Reader<'_>, prod: &Prod, token: Token) -> Option<i128> {
    // Asked of an integer's token alone: any other is not a header only.
    let written = || i128::from(argument(cur.lexer().bytes(token)));
    match prod {
        Prod::uint => Some(written()),
        Prod::nint => Some(-1 - written()),
        _ => None,
    }
}

/// A float token's number, the narrower widened.
#[inline]
pub(crate) fn float(cur: &Reader<'_>, prod: &Prod, token: Token) -> Option<f64> {
    let body = cur.lexer().after_tag(token);
    Some(match prod {
        Prod::f16 => half(u16::from_be_bytes(body.try_into().expect("two bytes by the lexer"))),
        Prod::f32 => f64::from(f32::from_be_bytes(body.try_into().expect("four bytes by the lexer"))),
        Prod::f64 => f64::from_be_bytes(body.try_into().expect("eight bytes by the lexer")),
        _ => return None,
    })
}

macro_rules! integers {
    ($($t:ty),*) => {$(
        impl<'i> Read<'i, Cbor> for $t {
            const KINDS: u16 = kind::INT;
            #[inline]
            fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
                let (prod, token) = cur.item("an integer")?;
                let Some(n) = integer(cur, &prod, token) else {
                    return Err(cur.mismatch(token, "an integer"));
                };
                match <$t>::try_from(n) {
                    Ok(n) => Ok(n),
                    Err(_) => Err(Error::range(token.start(), n, stringify!($t))),
                }
            }
        }
    )*};
}
integers!(u8, u16, u32, u64, usize, u128, i8, i16, i32, i64, isize, i128);

/// A float, or an integer as the float nearest it.
impl<'i> Read<'i, Cbor> for f64 {
    const KINDS: u16 = kind::NUMBER;
    const WRITTEN: u16 = kind::FLOAT;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let (prod, token) = cur.item("a number")?;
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
        // read as a neighbour.
        Some(n) if n as f64 as i128 == n => Ok(n as f64),
        Some(n) => Err(Error::range(token.start(), n, "an f64 exactly")),
        None => Err(cur.mismatch(token, "a number")),
    }
}

/// A float or an integer that an `f32` holds exactly; one it would
/// round, or take to infinity, is refused, as an integer is that does
/// not fit.
impl<'i> Read<'i, Cbor> for f32 {
    const KINDS: u16 = kind::NUMBER;
    const WRITTEN: u16 = kind::FLOAT;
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

impl<'i> Read<'i, Cbor> for bool {
    const KINDS: u16 = kind::BOOL;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.item("a boolean")? {
            (Prod::r#true, _) => Ok(true),
            (Prod::r#false, _) => Ok(false),
            (_, token) => Err(cur.mismatch(token, "a boolean")),
        }
    }
}

/// Null.
impl<'i> Read<'i, Cbor> for () {
    const KINDS: u16 = kind::NULL;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.item("null")? {
            (Prod::null, _) => Ok(()),
            (_, token) => Err(cur.mismatch(token, "null")),
        }
    }
}

/// A string's text, borrowed: one that says its length. A string in
/// chunks has no bytes in the input that are its text, and is read by
/// `String` or `Cow<str>`.
impl<'i> Read<'i, Cbor> for &'i str {
    const KINDS: u16 = kind::TEXT;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.item("a string")? {
            (Prod::text, token) => utf8(cur.lexer().body(token), token),
            (Prod::text_chunks, token) => Err(Error::custom("a string in chunks, which is borrowed: make the field a `Cow<str>` or a `String`").with_span(token.start()..token.start())),
            (_, token) => Err(cur.mismatch(token, "a string")),
        }
    }
}

impl<'i> Read<'i, Cbor> for String {
    const KINDS: u16 = kind::TEXT;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        cur.text().map(Cow::into_owned)
    }
}

impl<'i> Read<'i, Cbor> for Cow<'i, str> {
    const KINDS: u16 = kind::TEXT;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        cur.text()
    }
}

/// A byte string's bytes, borrowed: one that says its length. A
/// `Vec<u8>` is an array of integers, as every `Vec` is an array.
impl<'i> Read<'i, Cbor> for &'i [u8] {
    const KINDS: u16 = kind::BYTES;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.item("bytes")? {
            (Prod::bytes, token) => Ok(cur.lexer().body(token)),
            (Prod::bytes_chunks, token) => Err(Error::custom("bytes in chunks, which are borrowed: make the field a `Cow<[u8]>`").with_span(token.start()..token.start())),
            (_, token) => Err(cur.mismatch(token, "bytes")),
        }
    }
}

/// A byte string, whole or in chunks.
impl<'i> Read<'i, Cbor> for Cow<'i, [u8]> {
    const KINDS: u16 = kind::BYTES;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        cur.bytes()
    }
}

/// Null and undefined are `None`; anything else is `T`.
impl<'i, T: Read<'i, Cbor>> Read<'i, Cbor> for Option<T> {
    const KINDS: u16 = kind::NULL | T::KINDS;
    const WRITTEN: u16 = kind::NULL | T::WRITTEN;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        if let Some(Prod::null | Prod::undefined) = cur.peek_value() {
            cur.next("null")?;
            return Ok(None);
        }
        T::read(cur).map(Some)
    }
}

impl<'i, T: Read<'i, Cbor>> Read<'i, Cbor> for Vec<T> {
    const KINDS: u16 = kind::ARRAY;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let mut items = cur.begin_array()?;
        let mut out = Vec::with_capacity(cur.lexer().room_for::<T>(items.count().unwrap_or(0)));
        while cur.more(&mut items)? {
            match T::read(cur) {
                Ok(item) => out.push(item),
                Err(e) => return Err(e.in_index(out.len())),
            }
        }
        Ok(out)
    }
}

/// A key the map has twice is refused, as the format says a map with
/// one is not valid.
impl<'i, K: Read<'i, Cbor> + Ord, V: Read<'i, Cbor>> Read<'i, Cbor> for BTreeMap<K, V> {
    const KINDS: u16 = kind::MAP;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let mut out = BTreeMap::new();
        let mut pairs = cur.begin_map()?;
        while cur.more(&mut pairs)? {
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

impl<'i, K, V, S> Read<'i, Cbor> for HashMap<K, V, S>
where
    K: Read<'i, Cbor> + Eq + Hash,
    V: Read<'i, Cbor>,
    S: BuildHasher + Default,
{
    const KINDS: u16 = kind::MAP;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let mut pairs = cur.begin_map()?;
        let room = cur.lexer().room_for::<(K, V)>(pairs.count().unwrap_or(0));
        let mut out = HashMap::with_capacity_and_hasher(room, S::default());
        while cur.more(&mut pairs)? {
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

/// A tuple is an array of exactly its length.
macro_rules! tuples {
    (@len $($t:ident)+) => { [$(stringify!($t)),+].len() };
    ($(($($t:ident),+))*) => {$(
        impl<'i, $($t: Read<'i, Cbor>),+> Read<'i, Cbor> for ($($t,)+) {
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
impl<'i> Read<'i, Cbor> for parso_format::Raw<'i> {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.pos();
        cur.skip_value()?;
        Ok(parso_format::Raw(cur.raw_since(at)))
    }
}

impl<'i, T: Read<'i, Cbor>> Read<'i, Cbor> for parso_format::Spanned<T> {
    const KINDS: u16 = T::KINDS;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.pos();
        let value = T::read(cur)?;
        Ok(parso_format::Spanned { value, span: at..cur.pos() })
    }
}

impl<'i, T: Read<'i, Cbor>> Read<'i, Cbor> for parso_format::WithRaw<'i, T> {
    const KINDS: u16 = T::KINDS;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.pos();
        let value = T::read(cur)?;
        Ok(parso_format::WithRaw { value, raw: parso_format::Raw(cur.raw_since(at)) })
    }
}

/// A string and where it stood. One that says its length is a piece of
/// the input; of one in chunks, `chunked` below says where a byte is.
impl<'i> Read<'i, Cbor> for parso_format::TextAt<'i> {
    const KINDS: u16 = kind::TEXT;
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.pos();
        let text = cur.text()?;
        Ok(parso_format::TextAt::new(text, at..cur.pos(), cur.raw_since(at), chunked))
    }
}

/// Where byte `n` of a string in chunks stands in `raw`, its bytes from
/// the opening `0x7f`: past each chunk's header, which says its length
/// in its low five bits or in the one, two, four or eight bytes after.
#[cold]
fn chunked(raw: &[u8], mut n: usize) -> std::ops::Range<usize> {
    let mut i = 1;
    while let Some(&head) = raw.get(i).filter(|&&b| b != 0xff) {
        let wide = match head & 0x1f {
            24..=27 => 1usize << ((head & 0x1f) - 24),
            _ => 0,
        };
        let Some(be) = raw.get(i + 1..i + 1 + wide) else { break };
        let len = be.iter().fold((head & 0x1f) as usize * usize::from(wide == 0), |len, &b| len << 8 | b as usize);
        if n < len {
            return i + 1 + wide + n..i + 2 + wide + n;
        }
        n -= len;
        i = (i + 1 + wide).saturating_add(len);
    }
    i..i
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_byte_of_a_string_in_chunks_is_past_the_headers_before_it() {
        let mut raw = vec![0x7f, 0x62, b'a', b'b', 0x78, 0x03, b'c', b'd', b'e', 0x60, 0xff];
        let at: Vec<_> = (0..=5).map(|n| super::chunked(&raw, n)).collect();
        assert_eq!(at, [2..3, 3..4, 6..7, 7..8, 8..9, 10..10]);
        raw.truncate(5);
        assert_eq!((super::chunked(&raw, 3), super::chunked(&[0x7f, 0x7b], 0)), (4..4, 1..1));
    }
}
