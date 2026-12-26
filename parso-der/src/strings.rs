//! ASN.1's character strings, each under its own tag and held to its own
//! alphabet: what a `DirectoryString` (RFC 5280 §4.1.2.4) is one of, and
//! the `IA5String` of an e-mail address or a DNS name.
//!
//! The ones whose characters are ASCII or UTF-8 are their text,
//! borrowed: [`Utf8String`], [`PrintableString`], [`Ia5String`],
//! [`NumericString`], [`VisibleString`]. The others are their bytes, read
//! into text by what they are: [`BmpString`] two bytes a character
//! (UCS-2, X.690 §8.23.8), [`UniversalString`] four (UCS-4),
//! [`TeletexString`] one, as Latin-1 (T.61 is not that, but what
//! certificates hold under it is, as OpenSSL and others read it).
//!
//! A plain `&str` or `String` field reads a `UTF8String`, a
//! `PrintableString` or an `IA5String` alike; a field of one of these
//! reads its own and no other, as a `CHOICE` between them must.

use crate::grammar::Tag;
use crate::{At, Der, Error, OwnTag, Read, Reader, Write, Writer};
use std::borrow::Cow;
use std::fmt;

/// Whether `c` is one of a `PrintableString`'s (X.680 §41.4, table 10).
pub(crate) fn printable(c: u8) -> bool {
    c.is_ascii_alphanumeric() || b" '()+,-./:=?".contains(&c)
}

macro_rules! texts {
    ($($(#[$doc:meta])* $t:ident $tag:ident $what:literal |$c:ident| $ok:expr;)*) => {$(
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $t<'i>(&'i str);

        impl<'i> $t<'i> {
            #[doc = concat!("`text` as one, or `None` where a character of it is not ", $what, ".")]
            pub fn new(text: &'i str) -> Option<Self> {
                text.bytes().all(|$c| $ok).then_some($t(text))
            }

            pub fn as_str(&self) -> &'i str {
                self.0
            }
        }

        impl fmt::Display for $t<'_> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.0)
            }
        }

        impl fmt::Debug for $t<'_> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({:?})", stringify!($t), self.0)
            }
        }

        impl<'i> Read<'i, Der> for $t<'i> {
            fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
                let at = cur.pos();
                let body = cur.primitive(Tag::$tag)?;
                match std::str::from_utf8(body).ok().and_then($t::new) {
                    Some(text) => Ok(text),
                    None => Err(Error::syntax(at, concat!("a ", stringify!($t), " of ", $what), "a character that is not")),
                }
            }
        }

        impl<'i> At<'i> for $t<'i> {
            fn at(cur: &Reader<'i>) -> bool {
                cur.at(Tag::$tag)
            }
        }

        impl OwnTag for $t<'_> {}

        impl Write<Der> for $t<'_> {
            fn write(&self, out: &mut Writer) -> Result<(), Error> {
                out.primitive(Tag::$tag, self.0.as_bytes())
            }
        }
    )*};
}

texts! {
    /// A `UTF8String`: any text.
    Utf8String UTF8_STRING "UTF-8" |c| { let _ = c; true };
    /// A `PrintableString`: letters, digits, space and `'()+,-./:=?`.
    PrintableString PRINTABLE_STRING "letters, digits, space and '()+,-./:=?" |c| printable(c);
    /// An `IA5String`: ASCII.
    Ia5String IA5_STRING "ASCII" |c| c.is_ascii();
    /// A `NumericString`: digits and space.
    NumericString NUMERIC_STRING "digits and space" |c| c.is_ascii_digit() || c == b' ';
    /// A `VisibleString`: ASCII that prints, space to `~`.
    VisibleString VISIBLE_STRING "ASCII that prints" |c| (0x20..=0x7E).contains(&c);
}

/// A `BMPString`: two bytes a character, high first, each in the Basic
/// Multilingual Plane (UCS-2, so no surrogates).
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BmpString<'i>(Cow<'i, [u8]>);

/// A `UniversalString`: four bytes a character, high first (UCS-4).
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct UniversalString<'i>(Cow<'i, [u8]>);

/// A `TeletexString` (`T61String`): a byte a character, read as Latin-1.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TeletexString<'i>(Cow<'i, [u8]>);

impl BmpString<'_> {
    /// `text` as one, or `None` where a character of it is past the
    /// Basic Multilingual Plane.
    pub fn new(text: &str) -> Option<BmpString<'static>> {
        let mut out = Vec::with_capacity(2 * text.len());
        for c in text.chars() {
            out.extend(u16::try_from(u32::from(c)).ok()?.to_be_bytes());
        }
        Some(BmpString(Cow::Owned(out)))
    }

    fn chars(bytes: &[u8]) -> impl Iterator<Item = Option<char>> + '_ {
        bytes.chunks(2).map(|p| match p {
            [a, b] => char::from_u32(u32::from(u16::from_be_bytes([*a, *b]))),
            _ => None,
        })
    }

    /// Its text.
    pub fn to_text(&self) -> String {
        Self::chars(&self.0).map(|c| c.expect("held to UCS-2 when made")).collect()
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl UniversalString<'_> {
    /// `text` as one.
    pub fn new(text: &str) -> UniversalString<'static> {
        UniversalString(Cow::Owned(text.chars().flat_map(|c| u32::from(c).to_be_bytes()).collect()))
    }

    fn chars(bytes: &[u8]) -> impl Iterator<Item = Option<char>> + '_ {
        bytes.chunks(4).map(|p| match p {
            [a, b, c, d] => char::from_u32(u32::from_be_bytes([*a, *b, *c, *d])),
            _ => None,
        })
    }

    /// Its text.
    pub fn to_text(&self) -> String {
        Self::chars(&self.0).map(|c| c.expect("held to UCS-4 when made")).collect()
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl TeletexString<'_> {
    /// `text` as one, or `None` where a character of it is past Latin-1.
    pub fn new(text: &str) -> Option<TeletexString<'static>> {
        text.chars().map(|c| u8::try_from(u32::from(c)).ok()).collect::<Option<Vec<u8>>>().map(|b| TeletexString(Cow::Owned(b)))
    }

    /// Its text, each byte the Latin-1 character it is.
    pub fn to_text(&self) -> String {
        self.0.iter().map(|&b| char::from(b)).collect()
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

macro_rules! wide {
    ($($t:ident $tag:ident $what:literal |$b:ident| $ok:expr;)*) => {$(
        impl fmt::Display for $t<'_> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.to_text())
            }
        }

        impl fmt::Debug for $t<'_> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({:?})", stringify!($t), self.to_text())
            }
        }

        impl<'i> Read<'i, Der> for $t<'i> {
            fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
                let at = cur.pos();
                let $b = cur.primitive(Tag::$tag)?;
                if !$ok {
                    return Err(Error::syntax(at, concat!("a ", stringify!($t), " of ", $what), "bytes that are not"));
                }
                Ok($t(Cow::Borrowed($b)))
            }
        }

        impl<'i> At<'i> for $t<'i> {
            fn at(cur: &Reader<'i>) -> bool {
                cur.at(Tag::$tag)
            }
        }

        impl OwnTag for $t<'_> {}

        impl Write<Der> for $t<'_> {
            fn write(&self, out: &mut Writer) -> Result<(), Error> {
                out.primitive(Tag::$tag, &self.0)
            }
        }
    )*};
}

wide! {
    BmpString BMP_STRING "characters of two bytes each in the Basic Multilingual Plane"
        |b| BmpString::chars(b).all(|c| c.is_some());
    UniversalString UNIVERSAL_STRING "characters of four bytes each"
        |b| UniversalString::chars(b).all(|c| c.is_some());
    TeletexString TELETEX_STRING "bytes" |b| { let _ = b; true };
}
