//! The standard library's types read and written as another type a
//! format has, for every format that has it: `Rc` and `Arc` as what
//! they hold, and `Box<str>` or `Rc<[T]>` as a string or an array;
//! `VecDeque`, `BTreeSet`, `HashSet` and `[T; N]` as an
//! array; `char` as a string of one character; the `NonZero` integers
//! as their integer, and `Wrapping`, `Saturating`, `Reverse` and a `Cell`
//! as what they hold; `PhantomData` as `()`; `Duration` as the array
//! `[secs, nanos]`, a `Range` or `RangeInclusive` as `[start, end]`; the
//! `std::net` addresses and `PathBuf` as text.
//! A value the other type reads that is not one of these, an array of
//! the wrong length or a `0` for a `NonZeroU32`, is an error at its
//! span.

use parso_core::error::Error;
use crate::{kind, Format, Read, Spanned, Write};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashSet, VecDeque};
use std::hash::{BuildHasher, Hash};
use std::marker::PhantomData;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};
use std::num::{NonZeroI16, NonZeroI32, NonZeroI64, NonZeroI8, NonZeroIsize, NonZeroU16, NonZeroU32, NonZeroU64, NonZeroU8, NonZeroUsize};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// `T` read and made a `U` by `make`, whose refusal is said at the span
/// `T` was read from.
fn via<'i, F: Format, T, U>(cur: &mut F::Reader<'i>, make: impl FnOnce(T) -> Result<U, String>) -> Result<U, Error>
where
    Spanned<T>: Read<'i, F>,
{
    let Spanned { value, span } = Spanned::<T>::read(cur)?;
    make(value).map_err(|e| Error::custom(e).with_span(span))
}

macro_rules! shared {
    ($($p:ident),*) => {$(
        impl<'i, F: Format, T: Read<'i, F>> Read<'i, F> for $p<T> {
            const KINDS: u16 = T::KINDS;
            const WRITTEN: u16 = T::WRITTEN;
            fn read(cur: &mut F::Reader<'i>) -> Result<Self, Error> {
                T::read(cur).map($p::new)
            }
        }

        impl<F: Format, T: Write<F> + ?Sized> Write<F> for $p<T> {
            fn write(&self, out: &mut F::Writer) -> Result<(), F::WriteError> {
                (**self).write(out)
            }
        }
    )*};
}
shared!(Rc, Arc);

/// A wrapper read and written as what it holds: `make` it of that, `get`
/// it back.
macro_rules! held {
    ($($p:ty, $t:ident $(: $b:path)?, |$v:ident| $make:expr, |$s:ident| $get:expr;)*) => {$(
        impl<'i, F: Format, $t: Read<'i, F> $(+ $b)?> Read<'i, F> for $p {
            const KINDS: u16 = $t::KINDS;
            const WRITTEN: u16 = $t::WRITTEN;
            fn read(cur: &mut F::Reader<'i>) -> Result<Self, Error> {
                $t::read(cur).map(|$v| $make)
            }
        }

        impl<F: Format, $t: Write<F> $(+ $b)?> Write<F> for $p {
            fn write(&self, out: &mut F::Writer) -> Result<(), F::WriteError> {
                let $s = self;
                $get.write(out)
            }
        }
    )*};
}
held! {
    std::num::Wrapping<T>, T, |v| std::num::Wrapping(v), |s| &s.0;
    std::num::Saturating<T>, T, |v| std::num::Saturating(v), |s| &s.0;
    std::cmp::Reverse<T>, T, |v| std::cmp::Reverse(v), |s| &s.0;
    std::cell::Cell<T>, T: Copy, |v| std::cell::Cell::new(v), |s| &s.get();
}

/// A shared or boxed string read as text, a shared or boxed slice as an
/// array; each is written as what it holds, by `Write` of `str` or `[T]`.
macro_rules! unsized_of {
    ($($p:ident),*) => {$(
        impl<'i, F: Format> Read<'i, F> for $p<str>
        where
            Cow<'i, str>: Read<'i, F>,
        {
            const KINDS: u16 = kind::TEXT;
            const WRITTEN: u16 = kind::TEXT;
            fn read(cur: &mut F::Reader<'i>) -> Result<Self, Error> {
                Cow::<str>::read(cur).map(|text| $p::from(&*text))
            }
        }

        impl<'i, F: Format, T> Read<'i, F> for $p<[T]>
        where
            Vec<T>: Read<'i, F>,
        {
            const KINDS: u16 = <Vec<T> as Read<'i, F>>::KINDS;
            const WRITTEN: u16 = <Vec<T> as Read<'i, F>>::WRITTEN;
            fn read(cur: &mut F::Reader<'i>) -> Result<Self, Error> {
                Vec::<T>::read(cur).map($p::from)
            }
        }
    )*};
}
unsized_of!(Box, Rc, Arc);

/// A collection read from an array as a `Vec` is, and written as one of
/// references to its items, in its order.
macro_rules! array_of {
    ($([$($gen:tt)*] $ty:ty;)*) => {$(
        impl<'i, F: Format, $($gen)*> Read<'i, F> for $ty
        where
            Vec<T>: Read<'i, F>,
        {
            const KINDS: u16 = <Vec<T> as Read<'i, F>>::KINDS;
            /// Its write is an array of its items, references to them,
            /// which no byte string is: not what it reads, where a
            /// sequence of `u8` is one by its type.
            const WRITTEN: u16 = kind::ARRAY;
            fn read(cur: &mut F::Reader<'i>) -> Result<Self, Error> {
                Vec::<T>::read(cur).map(|items| items.into_iter().collect())
            }
        }

        impl<F: Format, $($gen)*> Write<F> for $ty
        where
            for<'a> Vec<&'a T>: Write<F>,
        {
            fn write(&self, out: &mut F::Writer) -> Result<(), F::WriteError> {
                self.iter().collect::<Vec<&T>>().write(out)
            }
        }
    )*};
}
array_of! {
    [T] VecDeque<T>;
    [T: Ord] BTreeSet<T>;
    [T: Hash + Eq, S: BuildHasher + Default] HashSet<T, S>;
}

impl<'i, F: Format, T, const N: usize> Read<'i, F> for [T; N]
where
    Vec<T>: Read<'i, F>,
    Spanned<Vec<T>>: Read<'i, F>,
{
    const KINDS: u16 = <Vec<T> as Read<'i, F>>::KINDS;
    fn read(cur: &mut F::Reader<'i>) -> Result<Self, Error> {
        via::<F, Vec<T>, _>(cur, |items| items.try_into().map_err(|items: Vec<T>| format!("expected {N} items, found {}", items.len())))
    }
}

/// An array is written by its slice: a sequence of `u8` the format's
/// byte string, as its `Read` is by its `Vec`.
impl<F: Format, T, const N: usize> Write<F> for [T; N]
where
    [T]: Write<F>,
{
    fn write(&self, out: &mut F::Writer) -> Result<(), F::WriteError> {
        self[..].write(out)
    }
}

impl<'i, F: Format> Read<'i, F> for char
where
    Spanned<Cow<'i, str>>: Read<'i, F>,
{
    const KINDS: u16 = kind::TEXT;
    fn read(cur: &mut F::Reader<'i>) -> Result<Self, Error> {
        via::<F, Cow<'i, str>, _>(cur, |text| {
            let mut chars = text.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => Ok(c),
                _ => Err(format!("expected one character, found {text:?}")),
            }
        })
    }
}

impl<F: Format> Write<F> for char
where
    str: Write<F>,
{
    fn write(&self, out: &mut F::Writer) -> Result<(), F::WriteError> {
        (*self.encode_utf8(&mut [0; 4])).write(out)
    }
}

macro_rules! nonzero {
    ($($nz:ty: $int:ty),*) => {$(
        impl<'i, F: Format> Read<'i, F> for $nz
        where
            Spanned<$int>: Read<'i, F>,
        {
            const KINDS: u16 = kind::INT;
            fn read(cur: &mut F::Reader<'i>) -> Result<Self, Error> {
                via::<F, $int, _>(cur, |n| <$nz>::new(n).ok_or_else(|| "expected a number other than 0".to_string()))
            }
        }

        impl<F: Format> Write<F> for $nz
        where
            $int: Write<F>,
        {
            fn write(&self, out: &mut F::Writer) -> Result<(), F::WriteError> {
                self.get().write(out)
            }
        }
    )*};
}
nonzero!(NonZeroU8: u8, NonZeroU16: u16, NonZeroU32: u32, NonZeroU64: u64, NonZeroUsize: usize,
    NonZeroI8: i8, NonZeroI16: i16, NonZeroI32: i32, NonZeroI64: i64, NonZeroIsize: isize);

impl<'i, F: Format, T: ?Sized> Read<'i, F> for PhantomData<T>
where
    (): Read<'i, F>,
{
    const KINDS: u16 = <() as Read<'i, F>>::KINDS;
    const WRITTEN: u16 = <() as Read<'i, F>>::WRITTEN;
    fn read(cur: &mut F::Reader<'i>) -> Result<Self, Error> {
        <()>::read(cur).map(|()| PhantomData)
    }
}

impl<F: Format, T: ?Sized> Write<F> for PhantomData<T>
where
    (): Write<F>,
{
    fn write(&self, out: &mut F::Writer) -> Result<(), F::WriteError> {
        ().write(out)
    }
}

impl<'i, F: Format> Read<'i, F> for Duration
where
    Spanned<(u64, u32)>: Read<'i, F>,
{
    const KINDS: u16 = kind::ARRAY;
    fn read(cur: &mut F::Reader<'i>) -> Result<Self, Error> {
        via::<F, (u64, u32), _>(cur, |(secs, nanos)| match nanos {
            0..1_000_000_000 => Ok(Duration::new(secs, nanos)),
            _ => Err(format!("expected fewer than 1000000000 nanoseconds, found {nanos}")),
        })
    }
}

impl<F: Format> Write<F> for Duration
where
    (u64, u32): Write<F>,
{
    fn write(&self, out: &mut F::Writer) -> Result<(), F::WriteError> {
        (self.as_secs(), self.subsec_nanos()).write(out)
    }
}

/// A range read and written as the array `[start, end]`.
macro_rules! range {
    ($($r:ident, |$a:ident, $b:ident| $make:expr, |$s:ident| $ends:expr;)*) => {$(
        impl<'i, F: Format, T> Read<'i, F> for std::ops::$r<T>
        where
            (T, T): Read<'i, F>,
        {
            const KINDS: u16 = kind::ARRAY;
            fn read(cur: &mut F::Reader<'i>) -> Result<Self, Error> {
                <(T, T)>::read(cur).map(|($a, $b)| $make)
            }
        }

        impl<F: Format, T> Write<F> for std::ops::$r<T>
        where
            T: Write<F>,
            for<'a> (&'a T, &'a T): Write<F>,
        {
            fn write(&self, out: &mut F::Writer) -> Result<(), F::WriteError> {
                let $s = self;
                $ends.write(out)
            }
        }
    )*};
}
range! {
    Range, |a, b| a..b, |s| (&s.start, &s.end);
    RangeInclusive, |a, b| a..=b, |s| (s.start(), s.end());
}

/// A type read from its text by `FromStr` and written by `Display`.
macro_rules! text {
    ($($t:ty: $what:literal),*) => {$(
        impl<'i, F: Format> Read<'i, F> for $t
        where
            Spanned<Cow<'i, str>>: Read<'i, F>,
        {
            const KINDS: u16 = kind::TEXT;
            fn read(cur: &mut F::Reader<'i>) -> Result<Self, Error> {
                via::<F, Cow<'i, str>, _>(cur, |text| text.parse().map_err(|_| format!("expected {}, found {text:?}", $what)))
            }
        }

        impl<F: Format> Write<F> for $t
        where
            str: Write<F>,
        {
            fn write(&self, out: &mut F::Writer) -> Result<(), F::WriteError> {
                self.to_string().as_str().write(out)
            }
        }
    )*};
}
text!(IpAddr: "an IP address", Ipv4Addr: "an IPv4 address", Ipv6Addr: "an IPv6 address",
    SocketAddr: "a socket address", SocketAddrV4: "an IPv4 socket address", SocketAddrV6: "an IPv6 socket address");

/// A path is its text, which is to be UTF-8 to be written.
impl<'i, F: Format> Read<'i, F> for PathBuf
where
    Cow<'i, str>: Read<'i, F>,
{
    const KINDS: u16 = kind::TEXT;
    fn read(cur: &mut F::Reader<'i>) -> Result<Self, Error> {
        Cow::<str>::read(cur).map(|text| PathBuf::from(&*text))
    }
}

impl<F: Format> Write<F> for PathBuf
where
    str: Write<F>,
    F::WriteError: From<Error>,
{
    fn write(&self, out: &mut F::Writer) -> Result<(), F::WriteError> {
        match self.to_str() {
            Some(text) => text.write(out),
            None => Err(Error::custom(format!("the path {self:?} is not UTF-8, which is written as text")).into()),
        }
    }
}

/// A map's key in a format whose keys are text, JSON's, TOML's and
/// BSON's, as it is written: a string as itself; an integer, a `bool`
/// or a `char` as its text, `"7"`, so that `HashMap<u32, V>` is read and
/// written there. [`FromTextKey`] reads it back. A type of one's own is
/// a key where its `Read` derive says `text_key` in such a format's
/// namespace and it is a newtype of a key type or an enum of unit
/// variants alone; any other says the two traits itself.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a map's text key",
    label = "no `TextKey` for `{Self}`: it is not written as a key's text",
    note = "a newtype of a key type or an enum of unit variants alone is one where its `Read` derive says `text_key` in a format's namespace: `#[json(text_key)]`, `#[toml(text_key)]` or `#[bson(text_key)]`, said once; any other type implements `TextKey` and `FromTextKey` itself"
)]
pub trait TextKey {
    /// The text it is written as.
    fn to_text(&self) -> Cow<'_, str>;
}

/// A map's key made of its text, where [`TextKey`] wrote it.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not made of a map's text key",
    label = "no `FromTextKey` for `{Self}`: it is not read from a key's text",
    note = "a newtype of a key type or an enum of unit variants alone is one where its `Read` derive says `text_key` in a format's namespace: `#[json(text_key)]`, `#[toml(text_key)]` or `#[bson(text_key)]`, said once; any other type implements `TextKey` and `FromTextKey` itself"
)]
pub trait FromTextKey<'i>: Sized {
    /// The key made of its text, or why it cannot be.
    fn from_text(text: Cow<'i, str>) -> Result<Self, String>;
}

macro_rules! text_key {
    ($($t:ty => |$text:ident| $from:expr;)*) => {$(
        impl TextKey for $t {
            fn to_text(&self) -> Cow<'_, str> {
                Cow::Borrowed(self)
            }
        }

        impl<'i> FromTextKey<'i> for $t {
            fn from_text($text: Cow<'i, str>) -> Result<Self, String> {
                $from
            }
        }
    )*};
}
text_key! {
    String => |text| Ok(text.into_owned());
    Box<str> => |text| Ok(Box::from(&*text));
    Rc<str> => |text| Ok(Rc::from(&*text));
    Arc<str> => |text| Ok(Arc::from(&*text));
}

impl TextKey for Cow<'_, str> {
    fn to_text(&self) -> Cow<'_, str> {
        Cow::Borrowed(self)
    }
}

impl<'i> FromTextKey<'i> for Cow<'i, str> {
    fn from_text(text: Cow<'i, str>) -> Result<Self, String> {
        Ok(text)
    }
}

impl TextKey for str {
    fn to_text(&self) -> Cow<'_, str> {
        Cow::Borrowed(self)
    }
}

/// A reference to a key is the key's text: what a map of `&K` writes,
/// as the adapter of a map does, its pairs borrowed.
impl<T: TextKey + ?Sized> TextKey for &T {
    fn to_text(&self) -> Cow<'_, str> {
        (**self).to_text()
    }
}

impl<'i> FromTextKey<'i> for &'i str {
    fn from_text(text: Cow<'i, str>) -> Result<Self, String> {
        match text {
            Cow::Borrowed(text) => Ok(text),
            Cow::Owned(_) => Err("a key that is not borrowed from the input, as a `&str` is: read a `String` or a `Cow<str>`".to_string()),
        }
    }
}

macro_rules! parsed_key {
    ($($t:ty: $what:literal),*) => {$(
        impl TextKey for $t {
            fn to_text(&self) -> Cow<'_, str> {
                Cow::Owned(self.to_string())
            }
        }

        impl<'i> FromTextKey<'i> for $t {
            fn from_text(text: Cow<'i, str>) -> Result<Self, String> {
                text.parse().map_err(|_| format!("expected {} as a key, found {text:?}", $what))
            }
        }
    )*};
}
parsed_key!(u8: "an integer", u16: "an integer", u32: "an integer", u64: "an integer", u128: "an integer", usize: "an integer",
    i8: "an integer", i16: "an integer", i32: "an integer", i64: "an integer", i128: "an integer", isize: "an integer",
    bool: "`true` or `false`", char: "one character");
