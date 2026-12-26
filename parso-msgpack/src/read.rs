//! [`ReadMsgpack`], [`read`], and the trait for the std types.

use crate::grammar::msgpack::grammar::Prod;
use crate::reader::{Reader, Token};
use crate::Error;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher, Hash};

/// A type that reads itself from one value. `'i` is the input's
/// lifetime: a `&'i str` or `&'i [u8]` field borrows from it.
pub trait ReadMsgpack<'i>: Sized {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error>;
}

/// Reads one value of `T` and requires the input to end there.
pub fn read<'i, T: ReadMsgpack<'i>>(input: &'i [u8]) -> Result<T, Error> {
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
/// (`parso_stream::Buffered`).
pub fn read_prefix<'i, T: ReadMsgpack<'i>>(input: &'i [u8]) -> Result<Option<(T, usize)>, Error> {
    let mut cur = Reader::new(input);
    match cur.value::<T>() {
        Ok(value) => Ok(Some((value, cur.pos()))),
        Err(_) if cur.ran_out() => Ok(None),
        Err(e) => Err(e),
    }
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
}

/// An integer token's number, or `None` for a token that is not one.
#[inline]
pub(crate) fn integer(cur: &Reader<'_>, prod: &Prod, token: Token) -> Option<Int> {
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
        impl<'i> ReadMsgpack<'i> for $t {
            #[inline]
            fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
                let (prod, token) = cur.next_value("an integer")?;
                let Some(n) = integer(cur, &prod, token) else {
                    return Err(cur.unexpected(token, "an integer"));
                };
                let fits = match n {
                    Int::Unsigned(n) => <$t>::try_from(n).ok(),
                    Int::Negative(n) => <$t>::try_from(n).ok(),
                };
                match fits {
                    Some(n) => Ok(n),
                    None => Err(Error::at(token.start(), format!("{n} does not fit {}", stringify!($t)))),
                }
            }
        }
    )*};
}
integers!(u8, u16, u32, u64, usize, i8, i16, i32, i64, isize);

/// A float, or an integer as the float nearest it.
impl<'i> ReadMsgpack<'i> for f64 {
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
        Some(n) => Ok(n.as_f64()),
        None => Err(cur.unexpected(token, "a number")),
    }
}

impl<'i> ReadMsgpack<'i> for f32 {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        f64::read(cur).map(|f| f as f32)
    }
}

impl<'i> ReadMsgpack<'i> for bool {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.next_value("a boolean")? {
            (Prod::r#true, _) => Ok(true),
            (Prod::r#false, _) => Ok(false),
            (_, token) => Err(cur.unexpected(token, "a boolean")),
        }
    }
}

/// Nil.
impl<'i> ReadMsgpack<'i> for () {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.next_value("nil")? {
            (Prod::nil, _) => Ok(()),
            (_, token) => Err(cur.unexpected(token, "nil")),
        }
    }
}

/// A string's text, borrowed. MessagePack does not hold a string to
/// UTF-8; a Rust `str` is, so one that is not is refused here.
impl<'i> ReadMsgpack<'i> for &'i str {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.next_value("a string")? {
            (Prod::str, token) => std::str::from_utf8(cur.lexer().body(token))
                .map_err(|e| Error::at(token.start() + token.header() + e.valid_up_to(), "the string is not UTF-8")),
            (_, token) => Err(cur.unexpected(token, "a string")),
        }
    }
}

impl<'i> ReadMsgpack<'i> for String {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        <&str>::read(cur).map(str::to_owned)
    }
}

impl<'i> ReadMsgpack<'i> for Cow<'i, str> {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        <&str>::read(cur).map(Cow::Borrowed)
    }
}

/// A `bin` token's bytes, borrowed. A `Vec<u8>` is an array of
/// integers, as every `Vec` is an array.
impl<'i> ReadMsgpack<'i> for &'i [u8] {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.next_value("bytes")? {
            (Prod::bin, token) => Ok(cur.lexer().body(token)),
            (_, token) => Err(cur.unexpected(token, "bytes")),
        }
    }
}

/// Nil is `None`; anything else is `T`.
impl<'i, T: ReadMsgpack<'i>> ReadMsgpack<'i> for Option<T> {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        if cur.peek_value() == Some(Prod::nil) {
            cur.next("nil")?;
            return Ok(None);
        }
        T::read(cur).map(Some)
    }
}

impl<'i, T: ReadMsgpack<'i>> ReadMsgpack<'i> for Box<T> {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        T::read(cur).map(Box::new)
    }
}

impl<'i, T: ReadMsgpack<'i>> ReadMsgpack<'i> for Vec<T> {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let len = cur.begin_array()?;
        let mut out = Vec::with_capacity(cur.lexer().room_for(len));
        for _ in 0..len {
            out.push(T::read(cur)?);
        }
        Ok(out)
    }
}

/// A later pair of the same key replaces an earlier one.
impl<'i, K: ReadMsgpack<'i> + Ord, V: ReadMsgpack<'i>> ReadMsgpack<'i> for BTreeMap<K, V> {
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

impl<'i, K, V, S> ReadMsgpack<'i> for HashMap<K, V, S>
where
    K: ReadMsgpack<'i> + Eq + Hash,
    V: ReadMsgpack<'i>,
    S: BuildHasher + Default,
{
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
        impl<'i, $($t: ReadMsgpack<'i>),+> ReadMsgpack<'i> for ($($t,)+) {
            #[inline]
            fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
                cur.begin_array_of(tuples!(@len $($t)+))?;
                Ok(($($t::read(cur)?,)+))
            }
        }
    )*};
}
tuples! { (A) (A, B) (A, B, C) (A, B, C, D) }
