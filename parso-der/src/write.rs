//! [`WriteDer`], [`write`], [`Writer`], and the trait for the std types.

use crate::grammar::{put, Tag};
use crate::Error;
use std::borrow::Cow;

/// A type that writes itself as one value.
pub trait WriteDer {
    fn write(&self, out: &mut Writer) -> Result<(), Error>;
}

/// `value` as DER.
pub fn write<T: WriteDer + ?Sized>(value: &T) -> Result<Vec<u8>, Error> {
    let mut out = Writer::new();
    value.write(&mut out)?;
    Ok(out.into_bytes())
}

/// What a [`WriteDer`] writes into: the bytes so far, and the tag the
/// next value is to stand under in place of its own.
#[derive(Default)]
pub struct Writer {
    out: Vec<u8>,
    implicit: Option<Tag>,
}

impl Writer {
    pub fn new() -> Self {
        Writer::default()
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.out
    }

    /// The next value written is under `tag` in place of its own: an
    /// `IMPLICIT` one. The outermost such tag is the one written.
    pub fn implicit(&mut self, tag: Tag) {
        self.implicit.get_or_insert(tag);
    }

    /// A primitive value: its identifier, its length and `body`.
    pub fn primitive(&mut self, tag: Tag, body: &[u8]) -> Result<(), Error> {
        let tag = self.implicit.take().unwrap_or(tag);
        put::identifier(&mut self.out, tag, false);
        put::length(&mut self.out, body.len())?;
        self.out.extend_from_slice(body);
        Ok(())
    }

    /// A constructed value: its identifier, what `body` writes, and
    /// the length of that before it.
    pub fn constructed(&mut self, tag: Tag, body: impl FnOnce(&mut Writer) -> Result<(), Error>) -> Result<(), Error> {
        let tag = self.implicit.take().unwrap_or(tag);
        put::identifier(&mut self.out, tag, true);
        // One byte for a length under 128, the common one; a longer
        // one is put in when it is known, and what was written moves.
        let mark = self.out.len();
        self.out.push(0);
        body(self)?;
        let len = self.out.len() - mark - 1;
        if len < 0x80 {
            self.out[mark] = len as u8;
        } else {
            let mut length = Vec::with_capacity(5);
            put::length(&mut length, len)?;
            self.out.splice(mark..=mark, length);
        }
        Ok(())
    }

    /// A value's bytes as they are, identifier and all.
    pub fn raw(&mut self, value: &[u8]) -> Result<(), Error> {
        if self.implicit.is_some() {
            return Err(Error::custom("a value of any kind has no tag of its own for another to stand in place of"));
        }
        self.out.extend_from_slice(value);
        Ok(())
    }
}

macro_rules! integers {
    ($($t:ty: $wide:ident as $to:ty),*) => {$(
        impl WriteDer for $t {
            #[inline]
            fn write(&self, out: &mut Writer) -> Result<(), Error> {
                let (bytes, from) = put::$wide(*self as $to);
                out.primitive(Tag::INTEGER, &bytes[from..])
            }
        }
    )*};
}
integers!(i8: signed as i128, i16: signed as i128, i32: signed as i128, i64: signed as i128, isize: signed as i128, i128: signed as i128);
integers!(u8: unsigned as u128, u16: unsigned as u128, u32: unsigned as u128, u64: unsigned as u128, usize: unsigned as u128, u128: unsigned as u128);

impl WriteDer for bool {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        out.primitive(Tag::BOOLEAN, &[if *self { 0xFF } else { 0x00 }])
    }
}

impl WriteDer for () {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        out.primitive(Tag::NULL, &[])
    }
}

/// A `UTF8String`.
impl WriteDer for str {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        out.primitive(Tag::UTF8_STRING, self.as_bytes())
    }
}

impl WriteDer for String {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        self.as_str().write(out)
    }
}

impl<T: WriteDer + ?Sized> WriteDer for &T {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        (**self).write(out)
    }
}

impl<T: WriteDer + ?Sized> WriteDer for Box<T> {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        (**self).write(out)
    }
}

impl<T: WriteDer + ToOwned + ?Sized> WriteDer for Cow<'_, T> {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        (**self).write(out)
    }
}

/// `OPTIONAL`: nothing is written for `None`.
impl<T: WriteDer> WriteDer for Option<T> {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        match self {
            Some(value) => value.write(out),
            None => Ok(()),
        }
    }
}

/// `SEQUENCE OF`.
impl<T: WriteDer> WriteDer for [T] {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        out.constructed(Tag::SEQUENCE, |out| self.iter().try_for_each(|value| value.write(out)))
    }
}

impl<T: WriteDer> WriteDer for Vec<T> {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        self.as_slice().write(out)
    }
}

macro_rules! tuples {
    ($(($($name:ident $at:tt),+))*) => {$(
        impl<$($name: WriteDer),+> WriteDer for ($($name,)+) {
            fn write(&self, out: &mut Writer) -> Result<(), Error> {
                out.constructed(Tag::SEQUENCE, |out| {
                    $(self.$at.write(out)?;)+
                    Ok(())
                })
            }
        }
    )*};
}
tuples! {
    (A 0)
    (A 0, B 1)
    (A 0, B 1, C 2)
    (A 0, B 1, C 2, D 3)
}
