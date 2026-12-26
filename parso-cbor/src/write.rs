//! [`WriteCbor`], [`write`], and the trait for the std types.

use crate::grammar::put;
use crate::Error;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};

/// A type that writes itself as one value, in the shortest form the
/// format has for it: an integer or a length in the fewest bytes, a
/// float in the narrowest width that holds it, a container with its
/// count. That is the format's preferred serialization.
///
/// The law: `read::<T>(&write(&v)?)? == v`.
pub trait WriteCbor {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error>;
}

/// Writes one value. The only failures are a type's own: an integer
/// of 128 bits outside what the format holds, a simple value it keeps
/// for itself.
pub fn write<T: WriteCbor + ?Sized>(value: &T) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    value.write(&mut out)?;
    Ok(out)
}

macro_rules! unsigned {
    ($($t:ty),*) => {$(
        impl WriteCbor for $t {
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
        impl WriteCbor for $t {
            fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
                put::int(out, *self as i64);
                Ok(())
            }
        }
    )*};
}
signed!(i8, i16, i32, i64, isize);

impl WriteCbor for f32 {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::float(out, f64::from(*self));
        Ok(())
    }
}

impl WriteCbor for f64 {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::float(out, *self);
        Ok(())
    }
}

impl WriteCbor for bool {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::bool(out, *self);
        Ok(())
    }
}

impl WriteCbor for () {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::null(out);
        Ok(())
    }
}

impl WriteCbor for str {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::str(out, self)
    }
}

impl WriteCbor for String {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::str(out, self)
    }
}

impl WriteCbor for Cow<'_, str> {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::str(out, self)
    }
}

/// A slice of bytes is a byte string, as [`crate::ReadCbor`] reads
/// one. A `Vec<u8>` is an array of integers.
impl WriteCbor for &[u8] {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::bytes(out, self)
    }
}

impl WriteCbor for Cow<'_, [u8]> {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::bytes(out, self)
    }
}

impl WriteCbor for i128 {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::integer(out, *self)
    }
}

impl WriteCbor for u128 {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        // What does not fit `i128` is refused as what does and is too large is.
        put::integer(out, i128::try_from(*self).unwrap_or(i128::MAX))
    }
}

impl WriteCbor for &str {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::str(out, self)
    }
}

impl<T: WriteCbor> WriteCbor for Option<T> {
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

impl<T: WriteCbor + ?Sized> WriteCbor for Box<T> {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        (**self).write(out)
    }
}

impl<T: WriteCbor> WriteCbor for Vec<T> {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::array(out, self.len())?;
        self.iter().try_for_each(|item| item.write(out))
    }
}

impl<K: WriteCbor, V: WriteCbor> WriteCbor for BTreeMap<K, V> {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::map(out, self.len())?;
        self.iter().try_for_each(|(key, value)| {
            key.write(out)?;
            value.write(out)
        })
    }
}

impl<K: WriteCbor, V: WriteCbor, S> WriteCbor for HashMap<K, V, S> {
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
        impl<$($t: WriteCbor),+> WriteCbor for ($($t,)+) {
            fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
                put::array(out, $n)?;
                $(self.$i.write(out)?;)+
                Ok(())
            }
        }
    )*};
}
tuples! { (1: A 0) (2: A 0, B 1) (3: A 0, B 1, C 2) (4: A 0, B 1, C 2, D 3) }
