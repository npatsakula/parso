//! [`ReadDer`], [`read`], and the trait for the std types.

use crate::grammar::{signed, unsigned, Tag};
use crate::{Error, Reader};
use std::borrow::Cow;

/// A type that reads itself from one value. `'i` is the input's
/// lifetime: a `&'i str` field borrows from it.
pub trait ReadDer<'i>: Sized {
    /// Whether a value of this type stands at the cursor: what an
    /// `Option` of it goes by, and a choice between it and another.
    fn at(cur: &Reader<'i>) -> bool;

    fn read(cur: &mut Reader<'i>) -> Result<Self, Error>;
}

/// Reads one value as `T` and requires the input to end there.
pub fn read<'i, T: ReadDer<'i>>(input: &'i [u8]) -> Result<T, Error> {
    let mut cur = Reader::new(input);
    let value = cur.value::<T>()?;
    let at = cur.pos();
    if cur.is_done().ok() != Some(true) {
        return Err(Error::at(at, "trailing bytes after the value"));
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
pub fn read_prefix<'i, T: ReadDer<'i>>(input: &'i [u8]) -> Result<Option<(T, usize)>, Error> {
    let mut cur = Reader::new(input);
    match cur.value::<T>() {
        Ok(value) => Ok(Some((value, cur.pos()))),
        Err(_) if cur.ran_out() => Ok(None),
        Err(e) => Err(e),
    }
}

macro_rules! integers {
    ($($t:ty: $wide:ident),*) => {$(
        impl<'i> ReadDer<'i> for $t {
            #[inline]
            fn at(cur: &Reader<'i>) -> bool {
                cur.at(Tag::INTEGER)
            }

            #[inline]
            fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
                let at = cur.pos();
                let n = $wide(cur.primitive(Tag::INTEGER)?).map_err(|what| Error::at(at, what))?;
                <$t>::try_from(n).map_err(|_| Error::at(at, format!("{n} does not fit {}", stringify!($t))))
            }
        }
    )*};
}
integers!(i8: signed, i16: signed, i32: signed, i64: signed, isize: signed, i128: signed);
integers!(u8: signed, u16: signed, u32: signed, u64: signed, usize: signed, u128: unsigned);

/// `0xFF` is true and zero false, and no other byte is either.
impl<'i> ReadDer<'i> for bool {
    fn at(cur: &Reader<'i>) -> bool {
        cur.at(Tag::BOOLEAN)
    }

    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.pos();
        match cur.primitive(Tag::BOOLEAN)? {
            [0x00] => Ok(false),
            [0xFF] => Ok(true),
            _ => Err(Error::at(at, "a BOOLEAN is one byte, 0x00 or 0xFF")),
        }
    }
}

/// `NULL`.
impl<'i> ReadDer<'i> for () {
    fn at(cur: &Reader<'i>) -> bool {
        cur.at(Tag::NULL)
    }

    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.pos();
        match cur.primitive(Tag::NULL)? {
            [] => Ok(()),
            _ => Err(Error::at(at, "a NULL has no bytes")),
        }
    }
}

/// The strings whose bytes are their text as UTF-8 reads it.
const TEXT: [Tag; 3] = [Tag::UTF8_STRING, Tag::PRINTABLE_STRING, Tag::IA5_STRING];

/// A `UTF8String`, or a `PrintableString` or an `IA5String`, which are
/// ASCII.
impl<'i> ReadDer<'i> for &'i str {
    fn at(cur: &Reader<'i>) -> bool {
        TEXT.iter().any(|tag| cur.at(*tag))
    }

    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.pos();
        let tag = TEXT.into_iter().find(|tag| cur.at(*tag)).unwrap_or(Tag::UTF8_STRING);
        let body = cur.primitive(tag)?;
        if tag != Tag::UTF8_STRING && !body.is_ascii() {
            return Err(Error::at(at, format!("a {tag} is ASCII")));
        }
        std::str::from_utf8(body).map_err(|_| Error::at(at, "the string is not UTF-8"))
    }
}

impl<'i> ReadDer<'i> for String {
    fn at(cur: &Reader<'i>) -> bool {
        <&str>::at(cur)
    }

    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        <&str>::read(cur).map(str::to_owned)
    }
}

impl<'i> ReadDer<'i> for Cow<'i, str> {
    fn at(cur: &Reader<'i>) -> bool {
        <&str>::at(cur)
    }

    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        <&str>::read(cur).map(Cow::Borrowed)
    }
}

impl<'i, T: ReadDer<'i>> ReadDer<'i> for Box<T> {
    fn at(cur: &Reader<'i>) -> bool {
        T::at(cur)
    }

    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        T::read(cur).map(Box::new)
    }
}

/// `OPTIONAL`: there if a value of the type stands here.
impl<'i, T: ReadDer<'i>> ReadDer<'i> for Option<T> {
    fn at(cur: &Reader<'i>) -> bool {
        T::at(cur)
    }

    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        if T::at(cur) { T::read(cur).map(Some) } else { Ok(None) }
    }
}

/// `SEQUENCE OF`.
impl<'i, T: ReadDer<'i>> ReadDer<'i> for Vec<T> {
    fn at(cur: &Reader<'i>) -> bool {
        cur.at(Tag::SEQUENCE)
    }

    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        cur.begin(Tag::SEQUENCE)?;
        let mut out = Vec::new();
        while cur.more() {
            out.push(T::read(cur)?);
        }
        cur.end()?;
        Ok(out)
    }
}

macro_rules! tuples {
    ($(($($name:ident),+))*) => {$(
        /// A `SEQUENCE` of these in their order.
        impl<'i, $($name: ReadDer<'i>),+> ReadDer<'i> for ($($name,)+) {
            fn at(cur: &Reader<'i>) -> bool {
                cur.at(Tag::SEQUENCE)
            }

            fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
                cur.begin(Tag::SEQUENCE)?;
                let read = ($($name::read(cur)?,)+);
                cur.end()?;
                Ok(read)
            }
        }
    )*};
}
tuples! {
    (A)
    (A, B)
    (A, B, C)
    (A, B, C, D)
}
