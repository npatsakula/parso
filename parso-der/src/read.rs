//! [`read`], [`At`], and `Read<'_, Der>` for the std types.
//!
//! A type reads itself from one value by [`Read<'_, Der>`](crate::Read);
//! `'i` is the input's lifetime, and a `&'i str` field borrows from it.

use crate::grammar::{signed, unsigned, Tag};
use crate::{Der, Error, Reader};
use parso_core::format::Read;
use parso_core::stream::Prefix;
use std::borrow::Cow;

/// Whether a value of this type stands at the cursor: what an `Option`
/// of it goes by, and a choice between it and another. DER's own, beside
/// [`Read<'_, Der>`](crate::Read), which every type read has; a type has
/// this as well to be `OPTIONAL` or a `CHOICE`'s variant, and both
/// derives give it.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot say whether it stands at the cursor",
    label = "this type has no `At<'_>`",
    note = "an `Option` of a type and a choice's variant ask `At`: derive `ReadDer`, or implement `At<'_>` beside `Read<'_, Der>`"
)]
pub trait At<'i>: Read<'i, Der> {
    fn at(cur: &Reader<'i>) -> bool;
}

/// A type whose values have a tag of their own, which `[n] IMPLICIT`
/// may stand in place of: every type read but a `CHOICE`, an enum,
/// and `ANY`, [`Raw`](crate::Raw) and [`Value`](crate::Value), which
/// are any of several tags. An `IMPLICIT` tag on one of those would put
/// a tag in place of no tag, and the first variant would read whatever
/// stood under it, so [`Implicit`](crate::Implicit) asks this of what it
/// holds. A derived struct has it; a derived enum does not.
#[diagnostic::on_unimplemented(
    message = "`{Self}` has no tag of its own for `IMPLICIT` to replace",
    label = "a CHOICE, or ANY",
    note = "a CHOICE or an ANY is tagged `#[der(explicit = N)]`, a tag around it, and not `#[der(implicit = N)]`"
)]
pub trait OwnTag {}

/// Reads one value as `T` and requires the input to end there.
pub fn read<'i, T: Read<'i, Der>>(input: &'i [u8]) -> Result<T, Error> {
    let mut cur = Reader::new(input);
    let value = cur.value::<T>()?;
    let at = cur.pos();
    if cur.is_done().ok() != Some(true) {
        return Err(Error::syntax(at, "the end of the input", "more bytes"));
    }
    Ok(value)
}

/// [`read`] under `limits` in place of [`Der`]'s, [`Format::LIMITS`](crate::Format::LIMITS):
/// `read_with::<T>(bytes, Limits { depth: 16, ..Der::LIMITS })`.
pub fn read_with<'i, T: Read<'i, Der>>(input: &'i [u8], limits: crate::Limits) -> Result<T, Error> {
    let mut cur = Reader::new(input).with_limits(limits);
    let value = cur.value::<T>()?;
    let at = cur.pos();
    if cur.is_done().ok() != Some(true) {
        return Err(Error::syntax(at, "the end of the input", "more bytes"));
    }
    Ok(value)
}

/// Reads one value off the front of `input`, which may hold more after
/// it or not yet all of it: the value and how many bytes it took, or
/// [`Prefix::Needed`] where the input ends before the value does, at its
/// end or inside a token, which more bytes may mend, with how many bytes
/// the value needs at least: exactly as many where the header cut says
/// a length. An error is of the bytes that are there. What a stream of
/// values is read by, [`Buffered`](crate::Buffered).
pub fn read_prefix<'i, T: Read<'i, Der>>(input: &'i [u8]) -> Result<Prefix<T>, Error> {
    read_prefix_with(input, <Der as crate::Format>::LIMITS)
}

/// [`read_prefix`] under `limits`.
pub fn read_prefix_with<'i, T: Read<'i, Der>>(input: &'i [u8], limits: crate::Limits) -> Result<Prefix<T>, Error> {
    let mut cur = Reader::new(input).with_limits(limits);
    let read = cur.value::<T>().map(|value| (value, cur.pos()));
    Prefix::of_read(read, cur.ran_out(), input.len())
}

macro_rules! integers {
    ($($t:ty: $wide:ident),*) => {$(
        impl<'i> Read<'i, Der> for $t {
            #[inline]
            fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
                let at = cur.pos();
                let n = $wide(cur.primitive(Tag::INTEGER)?).map_err(|e| e.at(at))?;
                <$t>::try_from(n).map_err(|_| Error::range(at, n, stringify!($t)))
            }
        }

        impl<'i> At<'i> for $t {
            #[inline]
            fn at(cur: &Reader<'i>) -> bool {
                cur.at(Tag::INTEGER)
            }
        }

        impl OwnTag for $t {}
    )*};
}
integers!(i8: signed, i16: signed, i32: signed, i64: signed, isize: signed, i128: signed);
integers!(u8: signed, u16: signed, u32: signed, u64: signed, usize: signed, u128: unsigned);

/// `0xFF` is true and zero false, and no other byte is either.
impl<'i> Read<'i, Der> for bool {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.pos();
        match cur.primitive(Tag::BOOLEAN)? {
            [0x00] => Ok(false),
            [0xFF] => Ok(true),
            _ => Err(Error::syntax(at, "a BOOLEAN of one byte, 0x00 or 0xFF", "another")),
        }
    }
}

impl<'i> At<'i> for bool {
    fn at(cur: &Reader<'i>) -> bool {
        cur.at(Tag::BOOLEAN)
    }
}

/// `NULL`.
impl<'i> Read<'i, Der> for () {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.pos();
        match cur.primitive(Tag::NULL)? {
            [] => Ok(()),
            _ => Err(Error::syntax(at, "a NULL of no bytes", "one of bytes")),
        }
    }
}

impl<'i> At<'i> for () {
    fn at(cur: &Reader<'i>) -> bool {
        cur.at(Tag::NULL)
    }
}

/// The strings whose bytes are their text as UTF-8 reads it.
const TEXT: [Tag; 3] = [Tag::UTF8_STRING, Tag::PRINTABLE_STRING, Tag::IA5_STRING];

/// A `UTF8String`, or a `PrintableString` of its characters (X.680
/// §41.4), or an `IA5String`, which is ASCII.
impl<'i> Read<'i, Der> for &'i str {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.pos();
        let tag = TEXT.into_iter().find(|tag| cur.at(*tag)).unwrap_or(Tag::UTF8_STRING);
        let body = cur.primitive(tag)?;
        if tag == Tag::PRINTABLE_STRING && !body.iter().all(|c| crate::strings::printable(*c)) {
            return Err(Error::syntax(at, "a PrintableString: letters, digits, space and ' ( ) + , - . / : = ? (X.680 §41.4)", "another character"));
        }
        if tag == Tag::IA5_STRING && !body.is_ascii() {
            return Err(Error::syntax(at, format!("a {tag} in ASCII"), "bytes that are not ASCII"));
        }
        std::str::from_utf8(body).map_err(|_| Error::syntax(at, "UTF-8 text", "bytes that are not UTF-8"))
    }
}

impl<'i> At<'i> for &'i str {
    fn at(cur: &Reader<'i>) -> bool {
        TEXT.iter().any(|tag| cur.at(*tag))
    }
}

impl<'i> Read<'i, Der> for String {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        <&str as Read<'_, Der>>::read(cur).map(str::to_owned)
    }
}

impl<'i> At<'i> for String {
    fn at(cur: &Reader<'i>) -> bool {
        <&str>::at(cur)
    }
}

impl<'i> Read<'i, Der> for Cow<'i, str> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        <&str as Read<'_, Der>>::read(cur).map(Cow::Borrowed)
    }
}

impl<'i> At<'i> for Cow<'i, str> {
    fn at(cur: &Reader<'i>) -> bool {
        <&str>::at(cur)
    }
}

impl OwnTag for bool {}
impl OwnTag for () {}
impl OwnTag for &str {}
impl OwnTag for String {}
impl OwnTag for Cow<'_, str> {}
impl<T: OwnTag> OwnTag for Box<T> {}
impl<T> OwnTag for Vec<T> {}

/// A `Box` is read as what it holds, by `parso_core::format`.
impl<'i, T: At<'i>> At<'i> for Box<T> {
    fn at(cur: &Reader<'i>) -> bool {
        T::at(cur)
    }
}

/// `OPTIONAL`: there if a value of the type stands here.
impl<'i, T: At<'i>> Read<'i, Der> for Option<T> {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        if T::at(cur) { T::read(cur).map(Some) } else { Ok(None) }
    }
}

impl<'i, T: At<'i>> At<'i> for Option<T> {
    fn at(cur: &Reader<'i>) -> bool {
        T::at(cur)
    }
}

/// `SEQUENCE OF`.
impl<'i, T: Read<'i, Der>> Read<'i, Der> for Vec<T> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        cur.begin(Tag::SEQUENCE)?;
        let mut out = Vec::new();
        while cur.more() {
            let item = T::read(cur).map_err(|e| e.in_index(out.len()))?;
            out.push(item);
        }
        cur.end()?;
        Ok(out)
    }
}

impl<'i, T: Read<'i, Der>> At<'i> for Vec<T> {
    fn at(cur: &Reader<'i>) -> bool {
        cur.at(Tag::SEQUENCE)
    }
}

macro_rules! tuples {
    ($(($($name:ident),+))*) => {$(
        /// A `SEQUENCE` of these in their order.
        impl<'i, $($name: Read<'i, Der>),+> Read<'i, Der> for ($($name,)+) {
            fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
                cur.begin(Tag::SEQUENCE)?;
                let read = ($($name::read(cur)?,)+);
                cur.end()?;
                Ok(read)
            }
        }

        impl<'i, $($name: Read<'i, Der>),+> At<'i> for ($($name,)+) {
            fn at(cur: &Reader<'i>) -> bool {
                cur.at(Tag::SEQUENCE)
            }
        }

        impl<$($name),+> OwnTag for ($($name,)+) {}
    )*};
}
tuples! {
    (A)
    (A, B)
    (A, B, C)
    (A, B, C, D)
}
