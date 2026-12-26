//! [`read`], and `Read<'_, Bson>` for the std types.

use crate::grammar::bson::grammar::Prod;
use crate::grammar::{fixed, string};
use crate::reader::{Reader, Token};
use crate::{Bson, Error};
use parso_format::{kind, Read};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher, Hash};

parso_format::read_entry_points!(Bson, Reader);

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
        return Err(Error::syntax(token.start(), "a zero byte after a string, which its length counts", "another byte"));
    };
    std::str::from_utf8(bytes)
        .map_err(|e| Error::syntax(token.start() + token.header() + e.valid_up_to(), "UTF-8 text", "bytes that are not UTF-8"))
}

macro_rules! integers {
    ($($t:ty),*) => {$(
        impl<'i> Read<'i, Bson> for $t {
            const KINDS: u16 = kind::INT;
            #[inline]
            fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
                let (prod, token) = cur.next_element("an integer")?;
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
impl<'i> Read<'i, Bson> for f64 {
    const KINDS: u16 = kind::NUMBER;
    const WRITTEN: u16 = kind::FLOAT;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let (prod, token) = cur.next_element("a number")?;
        match prod {
            Prod::double => Ok(f64::from_le_bytes(fixed(cur.lexer().bytes(token)))),
            _ => match integer(cur, &prod, token) {
                Some(n) => Ok(n as f64),
                None => Err(cur.mismatch(token, "a number")),
            },
        }
    }
}

impl<'i> Read<'i, Bson> for f32 {
    const KINDS: u16 = kind::NUMBER;
    const WRITTEN: u16 = kind::FLOAT;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        <f64 as Read<'i, Bson>>::read(cur).map(|value| value as f32)
    }
}

impl<'i> Read<'i, Bson> for bool {
    const KINDS: u16 = kind::BOOL;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.next_element("a boolean")? {
            (Prod::bool, token) => Ok(fixed::<1>(cur.lexer().bytes(token)) == [1]),
            (_, token) => Err(cur.mismatch(token, "a boolean")),
        }
    }
}

impl<'i> Read<'i, Bson> for () {
    const KINDS: u16 = kind::NULL;
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.next_element("null")? {
            (Prod::null, _) => Ok(()),
            (_, token) => Err(cur.mismatch(token, "null")),
        }
    }
}

impl<'i> Read<'i, Bson> for &'i str {
    const KINDS: u16 = kind::TEXT;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.next_element("a string")? {
            (Prod::string, token) => text(cur, token),
            (_, token) => Err(cur.mismatch(token, "a string")),
        }
    }
}

impl<'i> Read<'i, Bson> for String {
    const KINDS: u16 = kind::TEXT;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        <&'i str as Read<'i, Bson>>::read(cur).map(str::to_owned)
    }
}

impl<'i> Read<'i, Bson> for Cow<'i, str> {
    const KINDS: u16 = kind::TEXT;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        <&'i str as Read<'i, Bson>>::read(cur).map(Cow::Borrowed)
    }
}

/// Null is `None`.
impl<'i, T: Read<'i, Bson>> Read<'i, Bson> for Option<T> {
    const KINDS: u16 = kind::NULL | T::KINDS;
    const WRITTEN: u16 = kind::NULL | T::WRITTEN;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        if cur.peek_element() == Some(Prod::null) {
            cur.next_element("null")?;
            return Ok(None);
        }
        T::read(cur).map(Some)
    }
}

impl<'i, T: Read<'i, Bson>> Read<'i, Bson> for Vec<T> {
    const KINDS: u16 = kind::ARRAY;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let mut items = cur.begin_array()?;
        let mut out = Vec::new();
        while cur.more(&mut items)? {
            match T::read(cur) {
                Ok(item) => out.push(item),
                Err(e) => return Err(e.in_index(out.len())),
            }
        }
        Ok(out)
    }
}

/// A document, its names the keys.
impl<'i, K: parso_format::FromTextKey<'i> + Ord, V: Read<'i, Bson>> Read<'i, Bson> for BTreeMap<K, V> {
    const KINDS: u16 = kind::MAP;
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let mut items = cur.begin_document()?;
        let mut out = BTreeMap::new();
        while cur.more(&mut items)? {
            let at = cur.pos();
            let name = cur.key_str()?;
            let value = V::read(cur).map_err(|e| e.in_field(name.to_owned()))?;
            out.insert(K::from_text(std::borrow::Cow::Borrowed(name)).map_err(|e| Error::custom(e).with_span(at..at))?, value);
        }
        Ok(out)
    }
}

impl<'i, K: parso_format::FromTextKey<'i> + Eq + Hash, V: Read<'i, Bson>, S: BuildHasher + Default> Read<'i, Bson> for HashMap<K, V, S> {
    const KINDS: u16 = kind::MAP;
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let mut items = cur.begin_document()?;
        let mut out = HashMap::default();
        while cur.more(&mut items)? {
            let at = cur.pos();
            let name = cur.key_str()?;
            let value = V::read(cur).map_err(|e| e.in_field(name.to_owned()))?;
            out.insert(K::from_text(std::borrow::Cow::Borrowed(name)).map_err(|e| Error::custom(e).with_span(at..at))?, value);
        }
        Ok(out)
    }
}

macro_rules! tuples {
    ($(($len:literal; $($name:ident),+))*) => {$(
        impl<'i, $($name: Read<'i, Bson>),+> Read<'i, Bson> for ($($name,)+) {
            const KINDS: u16 = kind::ARRAY;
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

/// Where a value stood: `Spanned`. (A value's bytes alone are no
/// element, which wants its type and name, so `Raw` is not BSON's.)
impl<'i, T: Read<'i, Bson>> Read<'i, Bson> for parso_format::Spanned<T> {
    const KINDS: u16 = T::KINDS;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.pos();
        let value = T::read(cur)?;
        Ok(parso_format::Spanned { value, span: at..cur.pos() })
    }
}

parso_format::text_at!(Bson, Reader);
