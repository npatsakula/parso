//! [`read`], and `Read<'_, Cbor>` for the std types.

use crate::grammar::cbor::grammar::Prod;
use crate::grammar::{argument, half};
use crate::reader::{utf8, Reader, Token};
use crate::{Cbor, Error};
use parso_core::format::Read;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher, Hash};

/// Reads one value of `T` and requires the input to end there.
pub fn read<'i, T: Read<'i, Cbor>>(input: &'i [u8]) -> Result<T, Error> {
    let mut cur = Reader::new(input);
    let value = cur.value::<T>()?;
    if !cur.is_done()? {
        return Err(cur.error_here("trailing bytes after the value"));
    }
    Ok(value)
}

/// Reads one value off the front of `input`, which may hold more after
/// it or not yet all of it: the value and how many bytes it took, or
/// `None` where the input ends before the value does, at its end or
/// inside a token, which more bytes may mend. An error is of the bytes
/// that are there. What a stream of values is read by: keep the bytes,
/// ask again when there are more, drop the ones a value took
/// (`parso::stream::Buffered`).
pub fn read_prefix<'i, T: Read<'i, Cbor>>(input: &'i [u8]) -> Result<Option<(T, usize)>, Error> {
    let mut cur = Reader::new(input);
    match cur.value::<T>() {
        Ok(value) => Ok(Some((value, cur.pos()))),
        Err(_) if cur.ran_out() => Ok(None),
        Err(e) => Err(e),
    }
}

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
            #[inline]
            fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
                let (prod, token) = cur.item("an integer")?;
                let Some(n) = integer(cur, &prod, token) else {
                    return Err(cur.unexpected(token, "an integer"));
                };
                match <$t>::try_from(n) {
                    Ok(n) => Ok(n),
                    Err(_) => Err(Error::at(token.start(), format!("{n} does not fit {}", stringify!($t)))),
                }
            }
        }
    )*};
}
integers!(u8, u16, u32, u64, usize, u128, i8, i16, i32, i64, isize, i128);

/// A float, or an integer as the float nearest it.
impl<'i> Read<'i, Cbor> for f64 {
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
        Some(n) => Err(Error::at(token.start(), format!("{n} is not exactly an f64"))),
        None => Err(cur.unexpected(token, "a number")),
    }
}

/// A float or an integer that an `f32` holds exactly; one it would
/// round, or take to infinity, is refused, as an integer is that does
/// not fit.
impl<'i> Read<'i, Cbor> for f32 {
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
    Error::at(at, format!("{wide} is not exactly an f32"))
}

impl<'i> Read<'i, Cbor> for bool {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.item("a boolean")? {
            (Prod::r#true, _) => Ok(true),
            (Prod::r#false, _) => Ok(false),
            (_, token) => Err(cur.unexpected(token, "a boolean")),
        }
    }
}

/// Null.
impl<'i> Read<'i, Cbor> for () {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.item("null")? {
            (Prod::null, _) => Ok(()),
            (_, token) => Err(cur.unexpected(token, "null")),
        }
    }
}

/// A string's text, borrowed: one that says its length. A string in
/// chunks has no bytes in the input that are its text, and is read by
/// `String` or `Cow<str>`.
impl<'i> Read<'i, Cbor> for &'i str {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.item("a string")? {
            (Prod::text, token) => utf8(cur.lexer().body(token), token),
            (Prod::text_chunks, token) => Err(Error::at(
                token.start(),
                "a string in chunks, which is borrowed: make the field a `Cow<str>` or a `String`",
            )),
            (_, token) => Err(cur.unexpected(token, "a string")),
        }
    }
}

impl<'i> Read<'i, Cbor> for String {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        cur.text().map(Cow::into_owned)
    }
}

impl<'i> Read<'i, Cbor> for Cow<'i, str> {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        cur.text()
    }
}

/// A byte string's bytes, borrowed: one that says its length. A
/// `Vec<u8>` is an array of integers, as every `Vec` is an array.
impl<'i> Read<'i, Cbor> for &'i [u8] {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.item("bytes")? {
            (Prod::bytes, token) => Ok(cur.lexer().body(token)),
            (Prod::bytes_chunks, token) => Err(Error::at(
                token.start(),
                "bytes in chunks, which are borrowed: make the field a `Cow<[u8]>`",
            )),
            (_, token) => Err(cur.unexpected(token, "bytes")),
        }
    }
}

/// A byte string, whole or in chunks.
impl<'i> Read<'i, Cbor> for Cow<'i, [u8]> {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        cur.bytes()
    }
}

/// Null and undefined are `None`; anything else is `T`.
impl<'i, T: Read<'i, Cbor>> Read<'i, Cbor> for Option<T> {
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
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let mut items = cur.begin_array()?;
        let mut out = Vec::with_capacity(cur.lexer().room_for(items.count().unwrap_or(0)));
        while cur.more(&mut items)? {
            out.push(T::read(cur)?);
        }
        Ok(out)
    }
}

/// A key the map has twice is refused, as the format says a map with
/// one is not valid.
impl<'i, K: Read<'i, Cbor> + Ord, V: Read<'i, Cbor>> Read<'i, Cbor> for BTreeMap<K, V> {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let mut out = BTreeMap::new();
        let mut pairs = cur.begin_map()?;
        while cur.more(&mut pairs)? {
            let at = cur.pos();
            let key = K::read(cur)?;
            if out.insert(key, V::read(cur)?).is_some() {
                return Err(twice(at));
            }
        }
        Ok(out)
    }
}

#[cold]
fn twice(at: usize) -> Error {
    Error::at(at, "the map has this key twice")
}

impl<'i, K, V, S> Read<'i, Cbor> for HashMap<K, V, S>
where
    K: Read<'i, Cbor> + Eq + Hash,
    V: Read<'i, Cbor>,
    S: BuildHasher + Default,
{
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let mut pairs = cur.begin_map()?;
        let room = cur.lexer().room_for(pairs.count().unwrap_or(0));
        let mut out = HashMap::with_capacity_and_hasher(room, S::default());
        while cur.more(&mut pairs)? {
            let at = cur.pos();
            let key = K::read(cur)?;
            if out.insert(key, V::read(cur)?).is_some() {
                return Err(twice(at));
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
            #[inline]
            fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
                cur.begin_array_of(tuples!(@len $($t)+))?;
                Ok(($($t::read(cur)?,)+))
            }
        }
    )*};
}
tuples! { (A) (A, B) (A, B, C) (A, B, C, D) }
