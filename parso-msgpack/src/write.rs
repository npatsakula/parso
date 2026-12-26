//! [`WriteMsgpack`], [`write`], and the trait for the std types.

use crate::grammar::put;
use crate::Error;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};

/// A type that writes itself as one value, in the narrowest form the
/// format has for it.
///
/// The law: `read::<T>(&write(&v)?)? == v`.
pub trait WriteMsgpack {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error>;
}

/// Writes one value. The only failure is a string, a byte string or a
/// container longer than four gigabytes or items, which the format
/// cannot say.
pub fn write<T: WriteMsgpack + ?Sized>(value: &T) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    value.write(&mut out)?;
    Ok(out)
}

macro_rules! unsigned {
    ($($t:ty),*) => {$(
        impl WriteMsgpack for $t {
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
        impl WriteMsgpack for $t {
            fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
                put::int(out, *self as i64);
                Ok(())
            }
        }
    )*};
}
signed!(i8, i16, i32, i64, isize);

impl WriteMsgpack for f32 {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::f32(out, *self);
        Ok(())
    }
}

impl WriteMsgpack for f64 {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::f64(out, *self);
        Ok(())
    }
}

impl WriteMsgpack for bool {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::bool(out, *self);
        Ok(())
    }
}

impl WriteMsgpack for () {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::nil(out);
        Ok(())
    }
}

impl WriteMsgpack for str {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::str(out, self)
    }
}

impl WriteMsgpack for String {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::str(out, self)
    }
}

impl WriteMsgpack for Cow<'_, str> {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::str(out, self)
    }
}

/// A slice of bytes is a `bin`, as [`crate::ReadMsgpack`] reads one. A
/// `Vec<u8>` is an array of integers.
impl WriteMsgpack for &[u8] {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::bin(out, self)
    }
}

impl WriteMsgpack for &str {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::str(out, self)
    }
}

impl<T: WriteMsgpack> WriteMsgpack for Option<T> {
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

impl<T: WriteMsgpack + ?Sized> WriteMsgpack for Box<T> {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        (**self).write(out)
    }
}

impl<T: WriteMsgpack> WriteMsgpack for Vec<T> {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::array(out, self.len())?;
        self.iter().try_for_each(|item| item.write(out))
    }
}

impl<K: WriteMsgpack, V: WriteMsgpack> WriteMsgpack for BTreeMap<K, V> {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::map(out, self.len())?;
        self.iter().try_for_each(|(key, value)| {
            key.write(out)?;
            value.write(out)
        })
    }
}

impl<K: WriteMsgpack, V: WriteMsgpack, S> WriteMsgpack for HashMap<K, V, S> {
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
        impl<$($t: WriteMsgpack),+> WriteMsgpack for ($($t,)+) {
            fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
                put::array(out, $n)?;
                $(self.$i.write(out)?;)+
                Ok(())
            }
        }
    )*};
}
tuples! { (1: A 0) (2: A 0, B 1) (3: A 0, B 1, C 2) (4: A 0, B 1, C 2, D 3) }
