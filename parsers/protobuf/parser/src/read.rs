//! [`read`], [`Merge`], and what a field's type is to a read.
//!
//! A message reads itself from fields, to where they stop, by
//! [`Read<'_, Proto>`](crate::Read); `'i` is the input's lifetime, and a
//! `&'i str` field borrows from it.

use crate::grammar::{unzigzag, varint};
use crate::{Error, Fixed, Proto, Reader, Sint};
use parso_format::Read;
use parso_core::stream::Prefix;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher, Hash};

/// A message read into one there is already: a field of a message that
/// stands twice is one message, the format has it, of the fields of
/// both. Protobuf's own, beside [`Read<'_, Proto>`](crate::Read), which
/// every message has; a message has this as well to be the value of a
/// field, and `#[derive(ReadProto)]` gives it. What is here, for a
/// message written by hand, takes the second.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be read into a message there is already",
    label = "this type has no `Merge<'_>`",
    note = "a message that is a field's value is merged: derive `ReadProto`, or implement `Merge<'_>` beside `Read<'_, Proto>`"
)]
pub trait Merge<'i>: Read<'i, Proto> {
    fn merge(&mut self, cur: &mut Reader<'i>) -> Result<(), Error> {
        *self = Self::read(cur)?;
        Ok(())
    }
}

/// Reads the input as one message of `T`.
pub fn read<'i, T: Read<'i, Proto>>(input: &'i [u8]) -> Result<T, Error> {
    read_with(input, <Proto as crate::Format>::LIMITS)
}

/// [`read`] under `limits` in place of [`Proto`]'s: messages in
/// messages nest as deep as `limits.depth`.
pub fn read_with<'i, T: Read<'i, Proto>>(input: &'i [u8], limits: crate::Limits) -> Result<T, Error> {
    let mut cur = Reader::new(input).with_limits(limits);
    let message = T::read(&mut cur)?;
    match cur.is_done()? {
        true => Ok(message),
        false => Err(cur.refused("a field")),
    }
}

/// Reads a message under its length, a varint, off the front of
/// `input`: the message and how many bytes the two took, or
/// [`Prefix::Needed`] where the input ends before the message does, with
/// how many bytes it needs, exactly once the length is there. What
/// [`write_delimited`](crate::write_delimited) writes, and a stream of
/// messages is: [`Buffered`](crate::Buffered) reads it.
pub fn read_delimited<'i, T: Read<'i, Proto>>(input: &'i [u8]) -> Result<Prefix<T>, Error> {
    read_delimited_with(input, <Proto as crate::Format>::LIMITS)
}

/// [`read_delimited`] under `limits`.
pub fn read_delimited_with<'i, T: Read<'i, Proto>>(input: &'i [u8], limits: crate::Limits) -> Result<Prefix<T>, Error> {
    let Some(end) = input.iter().take(10).position(|&b| b < 0x80) else {
        return match input.len() {
            0..10 => Ok(Prefix::Needed(input.len() + 1)),
            _ => Err(Error::syntax(9, "a varint of ten bytes at most", "a longer one")),
        };
    };
    let Some((len, took)) = crate::grammar::varint(&input[..=end]) else {
        return Err(Error::syntax(end, "a length of 64 bits", "a varint past them"));
    };
    let Some(whole) = usize::try_from(len).ok().and_then(|len| len.checked_add(took)) else {
        return Err(Error::limit(0, "bytes in a message", usize::MAX));
    };
    match input.get(took..whole) {
        Some(message) => read_with(message, limits).map(|message| Prefix::Value(message, whole)).map_err(|e| e.shifted(took)),
        None => Ok(Prefix::Needed(whole)),
    }
}

/// What a field of a message is declared as: how one occurrence of it
/// in the input is taken into what the field holds so far. A number, a
/// string and an `Option` keep the last, a `Vec` and a map all.
pub trait ReadField<'i> {
    fn merge(&mut self, cur: &mut Reader<'i>) -> Result<(), Error>;
}

/// One value of a field: a number, a string, a message.
pub trait ReadValue<'i>: Sized {
    /// Whether a list of these may stand packed, all in one field of
    /// bytes: numbers do, strings and messages don't.
    const PACKED: bool = false;

    /// Takes the field ahead as one value.
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error>;

    /// Takes the field ahead directly into a heap-allocated `Box<Self>`.
    #[inline]
    fn read_boxed(cur: &mut Reader<'i>) -> Result<Box<Self>, Error> {
        Self::read(cur).map(Box::new)
    }

    /// Takes the field ahead into a value there is already: the value
    /// read, but for a message, which is the fields of both.
    #[inline]
    fn merge(&mut self, cur: &mut Reader<'i>) -> Result<(), Error> {
        *self = Self::read(cur)?;
        Ok(())
    }

    /// Takes one value off the front of a packed field's bytes.
    ///
    /// An error is placed at the packed field by the caller, its offset
    /// here none.
    fn unpack(_packed: &mut &'i [u8]) -> Result<Self, Error> {
        Err(Error::mismatch(0, "a value that is packed", "one that is never packed"))
    }
}

/// A varint off the front of a packed field's bytes.
#[inline]
fn unpack_varint(packed: &mut &[u8]) -> Result<u64, Error> {
    let (n, len) = varint(packed).ok_or_else(|| Error::syntax(0, "a varint of at most ten bytes", "a packed field that ends inside one, or one longer"))?;
    *packed = &packed[len..];
    Ok(n)
}

/// `N` bytes off the front of a packed field's bytes.
#[inline]
fn unpack_fixed<const N: usize>(packed: &mut &[u8]) -> Result<[u8; N], Error> {
    let (bytes, rest) = packed.split_first_chunk::<N>().ok_or_else(|| Error::syntax(0, "a number of its bytes", "a packed field that ends inside one"))?;
    *packed = rest;
    Ok(*bytes)
}

/// A value is a field too, the last of it read.
macro_rules! field_of_value {
    ($(impl[$($params:tt)*] $t:ty;)*) => {$(
        impl<'i, $($params)*> ReadField<'i> for $t {
            #[inline]
            fn merge(&mut self, cur: &mut Reader<'i>) -> Result<(), Error> {
                *self = <$t as ReadValue<'i>>::read(cur)?;
                Ok(())
            }
        }
    )*};
}

/// A varint is read as 64 bits and cut to the type's width, as the
/// format has it: a negative `int32` is ten bytes.
macro_rules! varints {
    ($($t:ty: $of:expr),*) => {$(
        impl<'i> ReadValue<'i> for $t {
            const PACKED: bool = true;

            #[inline]
            fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
                cur.varint().map($of)
            }

            #[inline]
            fn unpack(packed: &mut &'i [u8]) -> Result<Self, Error> {
                unpack_varint(packed).map($of)
            }
        }
        field_of_value! { impl[] $t; }
    )*};
}
varints!(
    i32: |n| n as i32, i64: |n| n as i64, u32: |n| n as u32, u64: |n| n,
    bool: |n| n != 0,
    Sint<i32>: |n| Sint(unzigzag(n & 0xFFFF_FFFF) as i32), Sint<i64>: |n| Sint(unzigzag(n))
);

macro_rules! fixeds {
    ($($t:ty: $take:ident, $n:literal, $of:expr),*) => {$(
        impl<'i> ReadValue<'i> for $t {
            const PACKED: bool = true;

            #[inline]
            fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
                cur.$take().map($of)
            }

            #[inline]
            fn unpack(packed: &mut &'i [u8]) -> Result<Self, Error> {
                unpack_fixed::<$n>(packed).map($of)
            }
        }
        field_of_value! { impl[] $t; }
    )*};
}
fixeds!(
    f32: fixed32, 4, f32::from_le_bytes, f64: fixed64, 8, f64::from_le_bytes,
    Fixed<u32>: fixed32, 4, |b| Fixed(u32::from_le_bytes(b)), Fixed<i32>: fixed32, 4, |b| Fixed(i32::from_le_bytes(b)),
    Fixed<u64>: fixed64, 8, |b| Fixed(u64::from_le_bytes(b)), Fixed<i64>: fixed64, 8, |b| Fixed(i64::from_le_bytes(b))
);

impl<'i> ReadValue<'i> for &'i str {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        cur.string()
    }
}

impl<'i> ReadValue<'i> for String {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        cur.string().map(str::to_owned)
    }
}

impl<'i> ReadValue<'i> for Cow<'i, str> {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        cur.string().map(Cow::Borrowed)
    }
}

/// `bytes`.
impl<'i> ReadValue<'i> for &'i [u8] {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        cur.bytes()
    }
}

/// `bytes`: a `Vec<u8>` is no list of numbers, there being no number
/// of eight bits in the format.
impl<'i> ReadValue<'i> for Vec<u8> {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        cur.bytes().map(<[u8]>::to_vec)
    }
}

impl<'i, T: ReadValue<'i>> ReadValue<'i> for Box<T> {
    #[inline]
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        T::read_boxed(cur)
    }

    #[inline]
    fn merge(&mut self, cur: &mut Reader<'i>) -> Result<(), Error> {
        T::merge(self, cur)
    }
}

field_of_value! {
    impl[] &'i str;
    impl[] String;
    impl[] Cow<'i, str>;
    impl[] &'i [u8];
    impl[] Vec<u8>;
}

/// A field that says whether it was there.
impl<'i, T: ReadValue<'i>> ReadField<'i> for Option<T> {
    #[inline]
    fn merge(&mut self, cur: &mut Reader<'i>) -> Result<(), Error> {
        match self {
            Some(held) => held.merge(cur),
            None => {
                *self = Some(T::read(cur)?);
                Ok(())
            }
        }
    }
}

/// A repeated field: one value an occurrence, or, of numbers, any
/// number of them packed in one.
impl<'i, T: ReadValue<'i>> ReadField<'i> for Vec<T> {
    #[inline]
    fn merge(&mut self, cur: &mut Reader<'i>) -> Result<(), Error> {
        if !(T::PACKED && cur.at_bytes()) {
            let item = T::read(cur).map_err(|e| e.in_index(self.len()))?;
            self.push(item);
            return Ok(());
        }
        let at = cur.pos();
        let mut packed = cur.bytes()?;
        // What the tag and the length were is not kept: the place of a
        // number that is no number is its field's.
        while !packed.is_empty() {
            let item = T::unpack(&mut packed).map_err(|e| e.with_span(at..at).in_index(self.len()))?;
            self.push(item);
        }
        Ok(())
    }
}

/// One entry of a map, a message of the key as field 1 and the value
/// as field 2, either left out where it is zero or empty.
fn entry<'i, K, V>(cur: &mut Reader<'i>) -> Result<(K, V), Error>
where
    K: ReadValue<'i> + Default,
    V: ReadValue<'i> + Default,
{
    let (mut key, mut value) = (K::default(), None::<V>);
    cur.begin_message()?;
    while let Some(number) = cur.field() {
        match number {
            1 => key = K::read(cur)?,
            2 => match &mut value {
                Some(v) => v.merge(cur)?,
                None => value = Some(V::read(cur)?),
            },
            _ => cur.skip()?,
        }
    }
    cur.end_message()?;
    Ok((key, value.unwrap_or_default()))
}

impl<'i, K, V, S> ReadField<'i> for HashMap<K, V, S>
where
    K: ReadValue<'i> + Default + Eq + Hash,
    V: ReadValue<'i> + Default,
    S: BuildHasher,
{
    fn merge(&mut self, cur: &mut Reader<'i>) -> Result<(), Error> {
        let (key, value) = entry(cur)?;
        self.insert(key, value);
        Ok(())
    }
}

impl<'i, K, V> ReadField<'i> for BTreeMap<K, V>
where
    K: ReadValue<'i> + Default + Ord,
    V: ReadValue<'i> + Default,
{
    fn merge(&mut self, cur: &mut Reader<'i>) -> Result<(), Error> {
        let (key, value) = entry(cur)?;
        self.insert(key, value);
        Ok(())
    }
}

/// A message as the value of a field: the field's bytes entered, the
/// message read, and the bytes left. What `#[derive(ReadProto)]`
/// makes a message's [`ReadValue`] of.
#[inline]
pub fn message<'i, T: Read<'i, Proto>>(cur: &mut Reader<'i>) -> Result<T, Error> {
    cur.begin_message()?;
    let message = T::read(cur)?;
    cur.end_message()?;
    Ok(message)
}

/// [`message`] into a message there is already.
#[inline]
pub fn merge_message<'i, T: Merge<'i>>(held: &mut T, cur: &mut Reader<'i>) -> Result<(), Error> {
    cur.begin_message()?;
    held.merge(cur)?;
    cur.end_message()
}

/// The fields of a message that are one of several, an enum of them:
/// reads the field ahead if its number is one of the enum's.
pub trait ReadOneof<'i>: Sized {
    /// Its variants' numbers, which no other field of a message that
    /// holds it has.
    const NUMBERS: &'static [u32];

    fn read(number: u32, cur: &mut Reader<'i>) -> Result<Option<Self>, Error>;
}

/// Whether `numbers` has `n`, at compile time.
#[doc(hidden)]
pub const fn has(numbers: &[u32], n: u32) -> bool {
    let mut i = 0;
    while i < numbers.len() {
        if numbers[i] == n {
            return true;
        }
        i += 1;
    }
    false
}

/// Whether `a` and `b` have a number in common, at compile time.
#[doc(hidden)]
pub const fn meet(a: &[u32], b: &[u32]) -> bool {
    let mut i = 0;
    while i < a.len() {
        if has(b, a[i]) {
            return true;
        }
        i += 1;
    }
    false
}

/// The field ahead into `held` if it is one of `T`'s: whether it was.
#[inline]
pub fn oneof<'i, T: ReadOneof<'i>>(held: &mut Option<T>, number: u32, cur: &mut Reader<'i>) -> Result<bool, Error> {
    Ok(match T::read(number, cur)? {
        Some(one) => {
            *held = Some(one);
            true
        }
        None => false,
    })
}
