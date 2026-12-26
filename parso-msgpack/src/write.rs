//! [`write`], and `Write<Msgpack>` for the std types.

use crate::grammar::put;
use crate::{Error, Msgpack};
use parso_core::format::Write;
use std::collections::{BTreeMap, HashMap};

/// Writes one value. The only failure is a string, a byte string or a
/// container longer than four gigabytes or items, which the format
/// cannot say.
pub fn write<T: Write<Msgpack> + ?Sized>(value: &T) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    value.write(&mut out)?;
    Ok(out)
}

/// [`write`] appended to `out`, a buffer kept for the next value: a
/// loop of writes into one buffer allocates no more after the first.
/// Where the write fails, `out` is as it was.
pub fn write_into<T: Write<Msgpack> + ?Sized>(value: &T, out: &mut Vec<u8>) -> Result<(), Error> {
    parso_core::format::sink::append(out, |out| value.write(out))
}

/// [`write`] into `sink`, an [`std::io::Write`]: the value is written
/// into a buffer the thread keeps and the buffer into the sink, whole.
/// A failure of the sink is an [`ErrorKind::Io`](crate::ErrorKind::Io).
pub fn write_to<T: Write<Msgpack> + ?Sized>(value: &T, mut sink: impl std::io::Write) -> Result<(), Error> {
    parso_core::format::sink::to_io(&mut sink, |out| value.write(out))
}

/// How many bytes [`write`] makes of `value`: it writes them, into a
/// buffer the thread keeps, and costs what a write costs.
pub fn encoded_len<T: Write<Msgpack> + ?Sized>(value: &T) -> Result<usize, Error> {
    parso_core::format::sink::measure(|out| value.write(out))
}

macro_rules! unsigned {
    ($($t:ty),*) => {$(
        impl Write<Msgpack> for $t {
            fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
                put::uint(out, *self as u64);
                Ok(())
            }
        }
    )*};
}
unsigned!(u8, u16, u32, u64, usize);

macro_rules! signed {
    ($($t:ty),*) => {$(
        impl Write<Msgpack> for $t {
            fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
                put::int(out, *self as i64);
                Ok(())
            }
        }
    )*};
}
signed!(i8, i16, i32, i64, isize);

impl Write<Msgpack> for f32 {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::f32(out, *self);
        Ok(())
    }
}

impl Write<Msgpack> for f64 {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::f64(out, *self);
        Ok(())
    }
}

impl Write<Msgpack> for bool {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::bool(out, *self);
        Ok(())
    }
}

impl Write<Msgpack> for () {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::nil(out);
        Ok(())
    }
}

impl Write<Msgpack> for str {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::str(out, self)
    }
}

impl Write<Msgpack> for String {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::str(out, self)
    }
}

/// A slice of bytes is a `bin`, as `&[u8]` is read from one; so are a
/// `&[u8]` and a `Cow<[u8]>`, by what it is behind them. A `Vec<u8>` is
/// an array of integers.
impl Write<Msgpack> for [u8] {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::bin(out, self)
    }
}

impl<T: Write<Msgpack>> Write<Msgpack> for Option<T> {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        match self {
            Some(value) => value.write(out),
            None => {
                put::nil(out);
                Ok(())
            }
        }
    }
}

impl<T: Write<Msgpack>> Write<Msgpack> for Vec<T> {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::array(out, self.len())?;
        self.iter().try_for_each(|item| item.write(out))
    }
}

impl<K: Write<Msgpack>, V: Write<Msgpack>> Write<Msgpack> for BTreeMap<K, V> {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::map(out, self.len())?;
        self.iter().try_for_each(|(key, value)| {
            key.write(out)?;
            value.write(out)
        })
    }
}

impl<K: Write<Msgpack>, V: Write<Msgpack>, S> Write<Msgpack> for HashMap<K, V, S> {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::map(out, self.len())?;
        self.iter().try_for_each(|(key, value)| {
            key.write(out)?;
            value.write(out)
        })
    }
}

macro_rules! tuples {
    ($(($n:literal: $($t:ident $i:tt),+))*) => {$(
        impl<$($t: Write<Msgpack>),+> Write<Msgpack> for ($($t,)+) {
            fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
                put::array(out, $n)?;
                $(self.$i.write(out)?;)+
                Ok(())
            }
        }
    )*};
}
tuples! { (1: A 0) (2: A 0, B 1) (3: A 0, B 1, C 2) (4: A 0, B 1, C 2, D 3) }

/// A value's bytes as they were read, written as they stood.
impl Write<Msgpack> for parso_core::format::Raw<'_> {
    #[inline]
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        out.extend_from_slice(self.0);
        Ok(())
    }
}
