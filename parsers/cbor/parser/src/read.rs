//! [`read`], and `Read<'_, Cbor>` for the std types.

use crate::grammar::cbor::grammar::Prod;
use crate::grammar::{argument, half};
use crate::reader::{utf8, Items, Reader, Token};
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

// `Read<Cbor>` for the std types, each value's own words one closure in
// `std_reads!`'s order: the integer's number, the number, the `f32`,
// the boolean, the string, `Option`'s null, and how many an array says
// it holds (an indefinite one none), the room made for them.
parso_format::std_reads! {
    #[inline]
    Cbor, Reader, item,
    integer,
    |cur: &mut Reader<'_>| {
        let (prod, token) = cur.item("a number")?;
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
    |cur: &mut Reader<'_>| match cur.item("a boolean")? {
        (Prod::r#true, _) => Ok(true),
        (Prod::r#false, _) => Ok(false),
        (_, token) => Err(cur.mismatch(token, "a boolean")),
    },
    Prod::null, "null",
    text_of,
    |cur: &mut Reader<'_>| cur.text().map(Cow::into_owned),
    borrowed,
    |cur: &mut Reader<'_>| matches!(cur.peek_value(), Some(Prod::null | Prod::undefined)),
    |cur: &mut Reader<'_>| cur.next("null"),
    (cap |items: &Items| items.count().unwrap_or(0)),
    Reader::bytes_next,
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

#[cold]
fn not_f32(at: usize, wide: f64) -> Error {
    Error::range(at, wide, "an f32 exactly")
}

/// A string's text, borrowed: one that says its length. A string in
/// chunks has no bytes in the input that are its text, and is read by
/// `String` or `Cow<str>`.
fn text_of<'i>(cur: &mut Reader<'i>) -> Result<&'i str, Error> {
    match cur.item("a string")? {
        (Prod::text, token) => utf8(cur.lexer().body(token), token),
        (Prod::text_chunks, token) => Err(Error::custom("a string in chunks, which is borrowed: make the field a `Cow<str>` or a `String`").with_span(token.start()..token.start())),
        (_, token) => Err(cur.mismatch(token, "a string")),
    }
}

/// A string, whole or in chunks.
fn borrowed<'i>(cur: &mut Reader<'i>) -> Result<Cow<'i, str>, Error> {
    cur.text()
}

/// A byte string's bytes, borrowed: one that says its length. One in
/// chunks is joined by a `Cow<[u8]>` or a `Vec<u8>`, which read both.
impl<'i> Read<'i, Cbor> for &'i [u8] {
    const KINDS: u16 = kind::BYTES;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.item("bytes")? {
            (Prod::bytes, token) => Ok(cur.lexer().body(token)),
            (Prod::bytes_chunks, token) => Err(Error::custom("bytes in chunks, which are borrowed: make the field a `Cow<[u8]>` or a `Vec<u8>`").with_span(token.start()..token.start())),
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
        cur.untag();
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
    while let Some(&head) = raw.get(i).filter(|&b| *b != 0xff) {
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
