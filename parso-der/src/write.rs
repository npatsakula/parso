//! [`write`], [`Writer`], and `Write<Der>` for the std types.

use crate::grammar::{put, Tag};
use crate::{Der, Error};
use parso_core::format::Write;

/// `value` as DER.
pub fn write<T: Write<Der> + ?Sized>(value: &T) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    write_into(value, &mut out)?;
    Ok(out)
}

/// [`write`] appended to `out`, a buffer kept for the next value: a
/// loop of writes into one buffer allocates no more after the first.
/// Where the write fails, `out` is as it was.
pub fn write_into<T: Write<Der> + ?Sized>(value: &T, out: &mut Vec<u8>) -> Result<(), Error> {
    let at = out.len();
    let mut writer = Writer { out: std::mem::take(out), implicit: None };
    let written = value.write(&mut writer);
    *out = writer.out;
    if written.is_err() {
        out.truncate(at);
    }
    written
}

/// [`write`] into `sink`, an [`std::io::Write`]: the value is written
/// into a buffer the thread keeps, its lengths filled in, and the
/// buffer into the sink, whole. A failure of the sink is an
/// [`ErrorKind::Io`](crate::ErrorKind::Io).
pub fn write_to<T: Write<Der> + ?Sized>(value: &T, mut sink: impl std::io::Write) -> Result<(), Error> {
    parso_core::format::sink::to_io(&mut sink, |out| write_into(value, out))
}

/// How many bytes [`write`] makes of `value`: it writes them, into a
/// buffer the thread keeps, and costs what a write costs.
pub fn encoded_len<T: Write<Der> + ?Sized>(value: &T) -> Result<usize, Error> {
    parso_core::format::sink::measure(|out| write_into(value, out))
}

/// What a [`Write<Der>`](crate::Write) writes into: the bytes so far, and the tag the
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
        impl Write<Der> for $t {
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

impl Write<Der> for bool {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        out.primitive(Tag::BOOLEAN, &[if *self { 0xFF } else { 0x00 }])
    }
}

impl Write<Der> for () {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        out.primitive(Tag::NULL, &[])
    }
}

/// A `UTF8String`.
impl Write<Der> for str {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        out.primitive(Tag::UTF8_STRING, self.as_bytes())
    }
}

impl Write<Der> for String {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        self.as_str().write(out)
    }
}

/// `OPTIONAL`: nothing is written for `None`.
impl<T: Write<Der>> Write<Der> for Option<T> {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        match self {
            Some(value) => value.write(out),
            None => Ok(()),
        }
    }
}

/// `SEQUENCE OF`.
impl<T: Write<Der>> Write<Der> for [T] {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        out.constructed(Tag::SEQUENCE, |out| self.iter().try_for_each(|value| value.write(out)))
    }
}

impl<T: Write<Der>> Write<Der> for Vec<T> {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        self.as_slice().write(out)
    }
}

macro_rules! tuples {
    ($(($($name:ident $at:tt),+))*) => {$(
        impl<$($name: Write<Der>),+> Write<Der> for ($($name,)+) {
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
