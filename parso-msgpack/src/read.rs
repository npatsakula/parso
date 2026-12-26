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

/// An integer token's number, or `None` for a token that is not one.
/// Wide enough for both of the format's ranges.
pub(crate) fn integer(cur: &Reader<'_>, prod: &Prod, token: Token) -> Option<i128> {
    let whole = cur.bytes(token);
    let body = cur.after_tag(token);
    let unsigned = || body.iter().fold(0u64, |n, &b| n << 8 | u64::from(b));
    Some(match prod {
        Prod::pos_fix => i128::from(whole[0]),
        Prod::neg_fix => i128::from(whole[0] as i8),
        Prod::u8 | Prod::u16 | Prod::u32 | Prod::u64 => i128::from(unsigned()),
        Prod::i8 => i128::from(body[0] as i8),
        Prod::i16 => i128::from(unsigned() as u16 as i16),
        Prod::i32 => i128::from(unsigned() as u32 as i32),
        Prod::i64 => i128::from(unsigned() as i64),
        _ => return None,
    })
}

/// A float token's number, the narrower widened.
pub(crate) fn float(cur: &Reader<'_>, prod: &Prod, token: Token) -> Option<f64> {
    let body = cur.after_tag(token);
    Some(match prod {
        Prod::f32 => f64::from(f32::from_be_bytes(body.try_into().expect("four bytes by the lexer"))),
        Prod::f64 => f64::from_be_bytes(body.try_into().expect("eight bytes by the lexer")),
        _ => return None,
    })
}

macro_rules! integers {
    ($($t:ty),*) => {$(
        impl<'i> ReadMsgpack<'i> for $t {
            fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
                let (prod, token) = cur.next_value("an integer")?;
                let Some(n) = integer(cur, &prod, token) else {
                    return Err(cur.unexpected(token, "an integer"));
                };
                <$t>::try_from(n).map_err(|_| {
                    Error::at(token.start, format!("{n} does not fit {}", stringify!($t)))
                })
            }
        }
    )*};
}
integers!(u8, u16, u32, u64, usize, i8, i16, i32, i64, isize);

/// A float, or an integer as the float nearest it.
impl<'i> ReadMsgpack<'i> for f64 {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let (prod, token) = cur.next_value("a number")?;
        match (float(cur, &prod, token), integer(cur, &prod, token)) {
            (Some(f), _) => Ok(f),
            (None, Some(n)) => Ok(n as f64),
            (None, None) => Err(cur.unexpected(token, "a number")),
        }
    }
}

impl<'i> ReadMsgpack<'i> for f32 {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        f64::read(cur).map(|f| f as f32)
    }
}

impl<'i> ReadMsgpack<'i> for bool {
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
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.next_value("a string")? {
            (Prod::str, token) => std::str::from_utf8(cur.body(token))
                .map_err(|e| Error::at(token.start + token.header + e.valid_up_to(), "the string is not UTF-8")),
            (_, token) => Err(cur.unexpected(token, "a string")),
        }
    }
}

impl<'i> ReadMsgpack<'i> for String {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        <&str>::read(cur).map(str::to_owned)
    }
}

impl<'i> ReadMsgpack<'i> for Cow<'i, str> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        <&str>::read(cur).map(Cow::Borrowed)
    }
}

/// A `bin` token's bytes, borrowed. A `Vec<u8>` is an array of
/// integers, as every `Vec` is an array.
impl<'i> ReadMsgpack<'i> for &'i [u8] {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.next_value("bytes")? {
            (Prod::bin, token) => Ok(cur.body(token)),
            (_, token) => Err(cur.unexpected(token, "bytes")),
        }
    }
}

/// Nil is `None`; anything else is `T`.
impl<'i, T: ReadMsgpack<'i>> ReadMsgpack<'i> for Option<T> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        if cur.peek_value()? == Some(Prod::nil) {
            cur.next()?;
            return Ok(None);
        }
        T::read(cur).map(Some)
    }
}

impl<'i, T: ReadMsgpack<'i>> ReadMsgpack<'i> for Box<T> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        T::read(cur).map(Box::new)
    }
}

impl<'i, T: ReadMsgpack<'i>> ReadMsgpack<'i> for Vec<T> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let len = cur.begin_array()?;
        let mut out = Vec::with_capacity(cur.room_for(len));
        while !cur.at_end()? {
            out.push(T::read(cur)?);
        }
        cur.end("the array")?;
        Ok(out)
    }
}

/// A later pair of the same key replaces an earlier one.
impl<'i, K: ReadMsgpack<'i> + Ord, V: ReadMsgpack<'i>> ReadMsgpack<'i> for BTreeMap<K, V> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        cur.begin_map()?;
        let mut out = BTreeMap::new();
        while !cur.at_end()? {
            let key = K::read(cur)?;
            out.insert(key, V::read(cur)?);
        }
        cur.end("the map")?;
        Ok(out)
    }
}

impl<'i, K, V, S> ReadMsgpack<'i> for HashMap<K, V, S>
where
    K: ReadMsgpack<'i> + Eq + Hash,
    V: ReadMsgpack<'i>,
    S: BuildHasher + Default,
{
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let len = cur.begin_map()?;
        let mut out = HashMap::with_capacity_and_hasher(cur.room_for(len), S::default());
        while !cur.at_end()? {
            let key = K::read(cur)?;
            out.insert(key, V::read(cur)?);
        }
        cur.end("the map")?;
        Ok(out)
    }
}

/// A tuple is an array of exactly its length.
macro_rules! tuples {
    ($(($($t:ident),+))*) => {$(
        impl<'i, $($t: ReadMsgpack<'i>),+> ReadMsgpack<'i> for ($($t,)+) {
            fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
                cur.begin_array()?;
                let out = ($(
                    {
                        if cur.at_end()? {
                            return Err(cur.error_here("the array is shorter than the tuple"));
                        }
                        $t::read(cur)?
                    },
                )+);
                cur.end("the array")?;
                Ok(out)
            }
        }
    )*};
}
tuples! { (A) (A, B) (A, B, C) (A, B, C, D) }
