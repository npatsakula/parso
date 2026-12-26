//! [`read`], and `Read<'_, Bson>` for the std types.

use crate::grammar::bson::grammar::Prod;
use crate::grammar::{binary, fixed, string};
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

// `Read<Bson>` for the std types, each value's own words one closure in
// `std_reads!`'s order: the integer's number, the number, the `f32`,
// the boolean, the string, `Option`'s null, and the array read as its
// items end, no room made.
parso_format::std_reads! {
    Bson, Reader, next_element,
    integer,
    |cur: &mut Reader<'_>| {
        let (prod, token) = cur.next_element("a number")?;
        match prod {
            Prod::double => Ok(f64::from_le_bytes(fixed(cur.lexer().bytes(token)))),
            _ => match integer(cur, &prod, token) {
                Some(n) => Ok(n as f64),
                None => Err(cur.mismatch(token, "a number")),
            },
        }
    },
    |cur: &mut Reader<'_>| {
        // The format's one float is an `f64`: one no finite `f32` holds
        // is an error where it stood, and not the `inf` the cast makes.
        let at = cur.pos();
        <f64 as Read<'_, Bson>>::read(cur).and_then(|wide| parso_format::narrow(wide).map_err(|e| e.with_span(at..at)))
    },
    |cur: &mut Reader<'_>| match cur.next_element("a boolean")? {
        (Prod::bool, token) => Ok(fixed::<1>(cur.lexer().bytes(token)) == [1]),
        (_, token) => Err(cur.mismatch(token, "a boolean")),
    },
    Prod::null, "null",
    text_of,
    |cur: &mut Reader<'_>| <&str as Read<'_, Bson>>::read(cur).map(str::to_owned),
    borrowed,
    |cur: &mut Reader<'_>| cur.peek_element() == Some(Prod::null),
    |cur: &mut Reader<'_>| cur.next_element("null"),
    bare,
    bytes_of,
}

/// The text of the string element ahead.
fn text_of<'i>(cur: &mut Reader<'i>) -> Result<&'i str, Error> {
    match cur.next_element("a string")? {
        (Prod::string, token) => text(cur, token),
        (_, token) => Err(cur.mismatch(token, "a string")),
    }
}

fn borrowed<'i>(cur: &mut Reader<'i>) -> Result<Cow<'i, str>, Error> {
    text_of(cur).map(Cow::Borrowed)
}

/// A binary element's bytes, borrowed, whatever its subtype: what a
/// `Vec<u8>` reads by its type, its `OF_BYTES` hook, as a `Cow<[u8]>`
/// is.
fn bytes_of<'i>(cur: &mut Reader<'i>) -> Result<Cow<'i, [u8]>, Error> {
    match cur.next_element("bytes")? {
        (Prod::binary, token) => {
            let (_, bytes) = binary(cur.lexer().body(token));
            Ok(Cow::Borrowed(bytes))
        }
        (_, token) => Err(cur.mismatch(token, "bytes")),
    }
}

/// A binary element's bytes, borrowed, whatever its subtype.
impl<'i> Read<'i, Bson> for &'i [u8] {
    const KINDS: u16 = kind::BYTES;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.next_element("bytes")? {
            (Prod::binary, token) => Ok(binary(cur.lexer().body(token)).1),
            (_, token) => Err(cur.mismatch(token, "bytes")),
        }
    }
}

/// A binary element's bytes, whatever its subtype.
impl<'i> Read<'i, Bson> for Cow<'i, [u8]> {
    const KINDS: u16 = kind::BYTES;
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        bytes_of(cur)
    }
}

/// A document, its names the keys; a name the document has twice is
/// refused, at the later, as CBOR's is — before, the later took the
/// earlier's place.
impl<'i, K: parso_format::FromTextKey<'i> + Ord, V: Read<'i, Bson>> Read<'i, Bson> for BTreeMap<K, V> {
    const KINDS: u16 = kind::MAP;
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let mut items = cur.begin_document()?;
        let mut out = BTreeMap::new();
        while cur.more(&mut items)? {
            let at = cur.pos();
            let name = cur.key_str()?;
            let value = V::read(cur).map_err(|e| e.in_field(name.to_owned()))?;
            let key = K::from_text(Cow::Borrowed(name)).map_err(|e| Error::custom(e).with_span(at..at))?;
            if out.insert(key, value).is_some() {
                return Err(Error::duplicate(at, "key", name));
            }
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
            let key = K::from_text(Cow::Borrowed(name)).map_err(|e| Error::custom(e).with_span(at..at))?;
            if out.insert(key, value).is_some() {
                return Err(Error::duplicate(at, "key", name));
            }
        }
        Ok(out)
    }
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
