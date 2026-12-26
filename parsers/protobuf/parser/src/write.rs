//! [`write`](fn@write), and what a field's type is to a write.
//!
//! A message writes its fields by [`Write<Proto>`](crate::Write), which
//! does not fail: [`Proto`]'s `WriteError` is `Infallible`.

use crate::grammar::{put, wire, zigzag};
use crate::{Fixed, Proto, Sint};
use parso_core::format::Write;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};

/// The bytes of one message.
pub fn write<T: Write<Proto> + ?Sized>(message: &T) -> Vec<u8> {
    let mut out = Vec::new();
    let Ok(()) = message.write(&mut out);
    out
}

/// [`write`](fn@write) appended to `out`, a buffer kept for the next message: a
/// loop of writes into one buffer allocates no more after the first.
pub fn write_into<T: Write<Proto> + ?Sized>(message: &T, out: &mut Vec<u8>) {
    let Ok(()) = message.write(out);
}

/// [`write`](fn@write) into `sink`, an [`std::io::Write`]: the message is written
/// into a buffer the thread keeps and the buffer into the sink, whole.
/// The only failure is the sink's, an [`ErrorKind::Io`](crate::ErrorKind::Io).
pub fn write_to<T: Write<Proto> + ?Sized>(message: &T, mut sink: impl std::io::Write) -> Result<(), crate::Error> {
    parso_core::format::sink::to_io(&mut sink, |out| {
        write_into(message, out);
        Ok::<(), crate::Error>(())
    })
}

/// How many bytes [`write`](fn@write) makes of `message`: it writes them, into a
/// buffer the thread keeps, and costs what a write costs.
pub fn encoded_len<T: Write<Proto> + ?Sized>(message: &T) -> usize {
    let Ok(len) = parso_core::format::sink::measure(|out| message.write(out));
    len
}

/// A message under its length, a varint, appended to `out`: what a
/// stream of messages is, the length saying where each ends, read back
/// by [`read_delimited`](crate::read_delimited).
pub fn write_delimited<T: Write<Proto> + ?Sized>(message: &T, out: &mut Vec<u8>) {
    self::message(message, out);
}

/// What a field of a message is declared as: how it is written under
/// its number. A number that is zero and a string that is empty are
/// not written, nor an `Option` that is `None`.
pub trait WriteField {
    fn write(&self, number: u32, out: &mut Vec<u8>);
}

/// One value of a field.
pub trait WriteValue {
    /// The kind of field it is written as, one of [`wire`]'s.
    const KIND: u8;

    /// Whether it is what a field left out is read as: zero, empty.
    fn is_default(&self) -> bool;

    /// The value after its tag: a field of bytes with its length.
    fn write(&self, out: &mut Vec<u8>);

    /// The value as it stands packed. The same but for bytes, which
    /// are never packed.
    #[inline]
    fn pack(&self, out: &mut Vec<u8>) {
        self.write(out)
    }
}

/// The tag and the value.
#[inline]
fn field<T: WriteValue + ?Sized>(value: &T, number: u32, out: &mut Vec<u8>) {
    put::tag(out, number, T::KIND);
    value.write(out);
}

macro_rules! field_of_value {
    ($(impl[$($params:tt)*] $t:ty;)*) => {$(
        impl<$($params)*> WriteField for $t {
            #[inline]
            fn write(&self, number: u32, out: &mut Vec<u8>) {
                if !WriteValue::is_default(self) {
                    field(self, number, out);
                }
            }
        }
    )*};
}

macro_rules! varints {
    ($($t:ty: $zero:expr, $of:expr),*) => {$(
        impl WriteValue for $t {
            const KIND: u8 = wire::VARINT;

            #[inline]
            fn is_default(&self) -> bool {
                *self == $zero
            }

            #[inline]
            fn write(&self, out: &mut Vec<u8>) {
                put::varint(out, $of(*self));
            }
        }
        field_of_value! { impl[] $t; }
    )*};
}
varints!(
    i32: 0, |n| n as i64 as u64, i64: 0, |n| n as u64, u32: 0, u64::from, u64: 0, |n| n,
    bool: false, u64::from,
    Sint<i32>: Sint(0), |n: Sint<i32>| zigzag(i64::from(n.0)) & 0xFFFF_FFFF, Sint<i64>: Sint(0), |n: Sint<i64>| zigzag(n.0)
);

macro_rules! fixeds {
    ($($t:ty: $kind:ident, $bits:expr),*) => {$(
        impl WriteValue for $t {
            const KIND: u8 = wire::$kind;

            /// By its bits: a negative zero is written.
            #[inline]
            fn is_default(&self) -> bool {
                $bits(*self) == 0
            }

            #[inline]
            fn write(&self, out: &mut Vec<u8>) {
                out.extend_from_slice(&$bits(*self).to_le_bytes());
            }
        }
        field_of_value! { impl[] $t; }
    )*};
}
fixeds!(
    f32: FIXED32, f32::to_bits, f64: FIXED64, f64::to_bits,
    Fixed<u32>: FIXED32, |n: Fixed<u32>| n.0, Fixed<i32>: FIXED32, |n: Fixed<i32>| n.0,
    Fixed<u64>: FIXED64, |n: Fixed<u64>| n.0, Fixed<i64>: FIXED64, |n: Fixed<i64>| n.0
);

/// A length and the bytes.
#[inline]
fn bytes(bytes: &[u8], out: &mut Vec<u8>) {
    put::varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

macro_rules! strings {
    ($($t:ty: $bytes:ident),*) => {$(
        impl WriteValue for $t {
            const KIND: u8 = wire::LEN;

            #[inline]
            fn is_default(&self) -> bool {
                self.is_empty()
            }

            #[inline]
            fn write(&self, out: &mut Vec<u8>) {
                bytes(self.$bytes(), out);
            }
        }
        field_of_value! { impl[] $t; }
    )*};
}
strings!(str: as_bytes, String: as_bytes, Cow<'_, str>: as_bytes, [u8]: as_ref, Vec<u8>: as_slice);

impl<T: WriteValue + ?Sized> WriteValue for &T {
    const KIND: u8 = T::KIND;

    #[inline]
    fn is_default(&self) -> bool {
        T::is_default(self)
    }

    #[inline]
    fn write(&self, out: &mut Vec<u8>) {
        T::write(self, out)
    }
}

impl<T: WriteValue + ?Sized> WriteValue for Box<T> {
    const KIND: u8 = T::KIND;

    #[inline]
    fn is_default(&self) -> bool {
        T::is_default(self)
    }

    #[inline]
    fn write(&self, out: &mut Vec<u8>) {
        T::write(self, out)
    }
}

field_of_value! {
    impl[T: WriteValue + ?Sized] &T;
}

/// Written where it is `Some`, a zero too.
impl<T: WriteValue> WriteField for Option<T> {
    #[inline]
    fn write(&self, number: u32, out: &mut Vec<u8>) {
        if let Some(value) = self {
            field(value, number, out);
        }
    }
}

/// A repeated field: numbers packed in one field of bytes, anything
/// else a field each.
fn repeated<T: WriteValue>(values: &[T], number: u32, out: &mut Vec<u8>) {
    if T::KIND == wire::LEN {
        values.iter().for_each(|value| field(value, number, out));
    } else if !values.is_empty() {
        put::delimited(out, number, |out| values.iter().for_each(|value| value.pack(out)));
    }
}

/// A repeated field under `#[proto(unpacked)]`: a field each, numbers
/// too, as proto2 writes them unless `[packed = true]`.
#[inline]
pub fn unpacked<T: WriteValue>(values: &[T], number: u32, out: &mut Vec<u8>) {
    values.iter().for_each(|value| field(value, number, out));
}

impl<T: WriteValue> WriteField for Vec<T> {
    #[inline]
    fn write(&self, number: u32, out: &mut Vec<u8>) {
        repeated(self, number, out)
    }
}

impl<T: WriteValue> WriteField for [T] {
    #[inline]
    fn write(&self, number: u32, out: &mut Vec<u8>) {
        repeated(self, number, out)
    }
}

/// An entry of a map: a message of the key as field 1 and the value
/// as field 2.
fn entry<K: WriteValue, V: WriteValue>(key: &K, value: &V, number: u32, out: &mut Vec<u8>) {
    put::delimited(out, number, |out| {
        if !key.is_default() {
            field(key, 1, out);
        }
        let at = out.len();
        if !value.is_default() {
            field(value, 2, out);
        }
        // A message with nothing to write is left out as a zero is.
        if V::KIND == wire::LEN && out.len() == at + 2 {
            out.truncate(at);
        }
    });
}

/// In the map's own order, which for a `HashMap` is none.
impl<K: WriteValue, V: WriteValue, S> WriteField for HashMap<K, V, S> {
    fn write(&self, number: u32, out: &mut Vec<u8>) {
        self.iter().for_each(|(key, value)| entry(key, value, number, out));
    }
}

impl<K: WriteValue, V: WriteValue> WriteField for BTreeMap<K, V> {
    fn write(&self, number: u32, out: &mut Vec<u8>) {
        self.iter().for_each(|(key, value)| entry(key, value, number, out));
    }
}

/// A message as the value of a field: its length and its fields. What
/// `#[derive(WriteProto)]` makes a message's [`WriteValue`] of.
#[inline]
pub fn message<T: Write<Proto> + ?Sized>(message: &T, out: &mut Vec<u8>) {
    let at = out.len();
    out.push(0);
    let Ok(()) = message.write(out);
    put::length(out, at);
}

/// The fields of a message that are one of several, an enum of them:
/// writes the one it is, under its number.
pub trait WriteOneof {
    fn write(&self, out: &mut Vec<u8>);
}

/// The field `held`, if any.
#[inline]
pub fn oneof<T: WriteOneof>(held: &Option<T>, out: &mut Vec<u8>) {
    if let Some(one) = held {
        one.write(out);
    }
}

/// The tag and the value, a zero too: a field of a [`WriteOneof`].
#[inline]
pub fn always<T: WriteValue + ?Sized>(value: &T, number: u32, out: &mut Vec<u8>) {
    field(value, number, out)
}
