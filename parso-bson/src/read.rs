//! [`ReadBson`], [`read`], and the trait for the std types.

use crate::grammar::bson::grammar::Prod;
use crate::grammar::{fixed, string};
use crate::reader::{Reader, Token};
use crate::Error;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher, Hash};

/// A type that reads itself from one value. `'i` is the input's
/// lifetime: a `&'i str` field borrows from it.
pub trait ReadBson<'i>: Sized {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error>;
}

/// Reads one document as `T` and requires the input to end there.
pub fn read<'i, T: ReadBson<'i>>(input: &'i [u8]) -> Result<T, Error> {
    let mut cur = Reader::new(input);
    let value = cur.value::<T>()?;
    // Whatever is after it, a document or less than one.
    let at = cur.pos();
    if cur.is_done().ok() != Some(true) {
        return Err(Error::at(at, "trailing bytes after the document"));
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
pub fn read_prefix<'i, T: ReadBson<'i>>(input: &'i [u8]) -> Result<Option<(T, usize)>, Error> {
    let mut cur = Reader::new(input);
    match cur.value::<T>() {
        Ok(value) => Ok(Some((value, cur.pos()))),
        Err(_) if cur.ran_out() => Ok(None),
        Err(e) => Err(e),
    }
}

/// An integer element's number, or `None` for one that is not one.
#[inline]
pub(crate) fn integer(cur: &Reader<'_>, prod: &Prod, token: Token) -> Option<i64> {
    match prod {
        Prod::int32 => Some(i64::from(i32::from_le_bytes(fixed(cur.lexer().bytes(token))))),
        Prod::int64 => Some(i64::from_le_bytes(fixed(cur.lexer().bytes(token)))),
        _ => None,
    }
}

/// The text of an element that is a string under a length.
#[inline]
pub(crate) fn text<'i>(cur: &Reader<'i>, token: Token) -> Result<&'i str, Error> {
    let Some(bytes) = string(cur.lexer().body(token)) else {
        return Err(Error::at(token.start(), "a string's length counts a zero byte after it, which is not there"));
    };
    std::str::from_utf8(bytes)
        .map_err(|e| Error::at(token.start() + token.header() + e.valid_up_to(), "the string is not UTF-8"))
}

macro_rules! integers {
    ($($t:ty),*) => {$(
        impl<'i> ReadBson<'i> for $t {
            #[inline]
            fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
                let (prod, token) = cur.next_element("an integer")?;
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
impl<'i> ReadBson<'i> for f64 {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let (prod, token) = cur.next_element("a number")?;
        match prod {
            Prod::double => Ok(f64::from_le_bytes(fixed(cur.lexer().bytes(token)))),
            _ => match integer(cur, &prod, token) {
                Some(n) => Ok(n as f64),
                None => Err(cur.unexpected(token, "a number")),
            },
        }
    }
}

impl<'i> ReadBson<'i> for f32 {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        f64::read(cur).map(|value| value as f32)
    }
}

impl<'i> ReadBson<'i> for bool {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.next_element("a boolean")? {
            (Prod::bool, token) => Ok(fixed::<1>(cur.lexer().bytes(token)) == [1]),
            (_, token) => Err(cur.unexpected(token, "a boolean")),
        }
    }
}

impl<'i> ReadBson<'i> for () {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.next_element("null")? {
            (Prod::null, _) => Ok(()),
            (_, token) => Err(cur.unexpected(token, "null")),
        }
    }
}

impl<'i> ReadBson<'i> for &'i str {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.next_element("a string")? {
            (Prod::string, token) => text(cur, token),
            (_, token) => Err(cur.unexpected(token, "a string")),
        }
    }
}

impl<'i> ReadBson<'i> for String {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        <&str>::read(cur).map(str::to_owned)
    }
}

impl<'i> ReadBson<'i> for Cow<'i, str> {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        <&str>::read(cur).map(Cow::Borrowed)
    }
}

impl<'i, T: ReadBson<'i>> ReadBson<'i> for Box<T> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        T::read(cur).map(Box::new)
    }
}

/// Null is `None`.
impl<'i, T: ReadBson<'i>> ReadBson<'i> for Option<T> {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        if cur.peek_element() == Some(Prod::null) {
            cur.next_element("null")?;
            return Ok(None);
        }
        T::read(cur).map(Some)
    }
}

impl<'i, T: ReadBson<'i>> ReadBson<'i> for Vec<T> {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let mut items = cur.begin_array()?;
        let mut out = Vec::new();
        while cur.more(&mut items)? {
            out.push(T::read(cur)?);
        }
        Ok(out)
    }
}

/// A document, its names the keys.
impl<'i, K: From<&'i str> + Ord, V: ReadBson<'i>> ReadBson<'i> for BTreeMap<K, V> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let mut items = cur.begin_document()?;
        let mut out = BTreeMap::new();
        while cur.more(&mut items)? {
            let key = K::from(cur.key_str()?);
            out.insert(key, V::read(cur)?);
        }
        Ok(out)
    }
}

impl<'i, K: From<&'i str> + Eq + Hash, V: ReadBson<'i>, S: BuildHasher + Default> ReadBson<'i> for HashMap<K, V, S> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let mut items = cur.begin_document()?;
        let mut out = HashMap::default();
        while cur.more(&mut items)? {
            let key = K::from(cur.key_str()?);
            out.insert(key, V::read(cur)?);
        }
        Ok(out)
    }
}

macro_rules! tuples {
    ($(($len:literal; $($name:ident),+))*) => {$(
        impl<'i, $($name: ReadBson<'i>),+> ReadBson<'i> for ($($name,)+) {
            fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
                cur.begin_array_of($len)?;
                let read = ($($name::read(cur)?,)+);
                cur.end_array_of($len)?;
                Ok(read)
            }
        }
    )*};
}
tuples! {
    (1; A)
    (2; A, B)
    (3; A, B, C)
    (4; A, B, C, D)
}
