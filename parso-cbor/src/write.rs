//! [`write`], and `Write<Cbor>` for the std types.

use crate::grammar::put;
use crate::{Cbor, Error};
use parso_core::format::Write;
use std::collections::{BTreeMap, HashMap};

/// Writes one value. The only failures are a type's own: an integer
/// of 128 bits outside what the format holds, a simple value it keeps
/// for itself.
pub fn write<T: Write<Cbor> + ?Sized>(value: &T) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    value.write(&mut out)?;
    Ok(out)
}

/// [`write`] appended to `out`, a buffer kept for the next value: a
/// loop of writes into one buffer allocates no more after the first.
/// Where the write fails, `out` is as it was.
pub fn write_into<T: Write<Cbor> + ?Sized>(value: &T, out: &mut Vec<u8>) -> Result<(), Error> {
    parso_core::format::sink::append(out, |out| value.write(out))
}

/// [`write`] into `sink`, an [`std::io::Write`]: the value is written
/// into a buffer the thread keeps and the buffer into the sink, whole.
/// A failure of the sink is an [`ErrorKind::Io`](crate::ErrorKind::Io).
pub fn write_to<T: Write<Cbor> + ?Sized>(value: &T, mut sink: impl std::io::Write) -> Result<(), Error> {
    parso_core::format::sink::to_io(&mut sink, |out| value.write(out))
}

/// How many bytes [`write`] makes of `value`: it writes them, into a
/// buffer the thread keeps, and costs what a write costs.
pub fn encoded_len<T: Write<Cbor> + ?Sized>(value: &T) -> Result<usize, Error> {
    parso_core::format::sink::measure(|out| value.write(out))
}

macro_rules! unsigned {
    ($($t:ty),*) => {$(
        impl Write<Cbor> for $t {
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
        impl Write<Cbor> for $t {
            fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
                put::int(out, *self as i64);
                Ok(())
            }
        }
    )*};
}
signed!(i8, i16, i32, i64, isize);

impl Write<Cbor> for f32 {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::float(out, f64::from(*self));
        Ok(())
    }
}

impl Write<Cbor> for f64 {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::float(out, *self);
        Ok(())
    }
}

impl Write<Cbor> for bool {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::bool(out, *self);
        Ok(())
    }
}

impl Write<Cbor> for () {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::null(out);
        Ok(())
    }
}

impl Write<Cbor> for str {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::str(out, self)
    }
}

impl Write<Cbor> for String {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::str(out, self)
    }
}

/// A slice of bytes is a byte string, as `&[u8]` is read from one; so
/// are a `&[u8]` and a `Cow<[u8]>`, by what it is behind them. A
/// `Vec<u8>` is an array of integers.
impl Write<Cbor> for [u8] {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::bytes(out, self)
    }
}

impl Write<Cbor> for i128 {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::integer(out, *self)
    }
}

impl Write<Cbor> for u128 {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        // What does not fit `i128` is refused as what does and is too large is.
        put::integer(out, i128::try_from(*self).unwrap_or(i128::MAX))
    }
}

impl<T: Write<Cbor>> Write<Cbor> for Option<T> {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        match self {
            Some(value) => value.write(out),
            None => {
                put::null(out);
                Ok(())
            }
        }
    }
}

impl<T: Write<Cbor>> Write<Cbor> for Vec<T> {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::array(out, self.len())?;
        self.iter().try_for_each(|item| item.write(out))
    }
}

impl<K: Write<Cbor>, V: Write<Cbor>> Write<Cbor> for BTreeMap<K, V> {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::map(out, self.len())?;
        self.iter().try_for_each(|(key, value)| {
            key.write(out)?;
            value.write(out)
        })
    }
}

impl<K: Write<Cbor>, V: Write<Cbor>, S> Write<Cbor> for HashMap<K, V, S> {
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
        impl<$($t: Write<Cbor>),+> Write<Cbor> for ($($t,)+) {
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
impl Write<Cbor> for parso_core::format::Raw<'_> {
    #[inline]
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        out.extend_from_slice(self.0);
        Ok(())
    }
}
