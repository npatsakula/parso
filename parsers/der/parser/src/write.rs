//! [`write`](fn@write), [`Writer`], and `Write<Der>` for the std types.

use crate::grammar::{put, Tag};
use crate::{Der, Error};
use parso_format::Write;

/// [`write`](fn@write) appended to `out`, a buffer kept for the next value: a
/// loop of writes into one buffer allocates no more after the first.
/// Where the write fails, `out` is as it was.
pub fn write_into<T: Write<Der> + ?Sized>(value: &T, out: &mut Vec<u8>) -> Result<(), Error> {
    write_into_at(value, out, 0)
}

pub(crate) fn write_into_at<T: Write<Der> + ?Sized>(value: &T, out: &mut Vec<u8>, depth: usize) -> Result<(), Error> {
    let at = out.len();
    let mut writer = Writer { out: std::mem::take(out), implicit: None, depth };
    let written = value.write(&mut writer);
    *out = writer.out;
    if written.is_err() {
        out.truncate(at);
    }
    written
}

parso_format::write_entry_points! {
    /// `value` as DER.
    own Der
}

/// What a [`Write<Der>`](crate::Write) writes into: the bytes so far, the tag the
/// next value is to stand under in place of its own, and how many
/// constructed values are open.
#[derive(Default)]
pub struct Writer {
    out: Vec<u8>,
    implicit: Option<Tag>,
    depth: usize,
}

impl Writer {
    pub fn new() -> Self {
        Writer::default()
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.out
    }

    pub(crate) fn depth(&self) -> usize {
        self.depth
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

    /// A primitive value whose body begins with a single prefix byte.
    pub fn primitive_prefixed(&mut self, tag: Tag, prefix: u8, body: &[u8]) -> Result<(), Error> {
        let tag = self.implicit.take().unwrap_or(tag);
        put::identifier(&mut self.out, tag, false);
        let len = 1usize.checked_add(body.len()).ok_or_else(|| Error::custom("a value of more than 4 GiB"))?;
        put::length(&mut self.out, len)?;
        self.out.reserve(len);
        self.out.push(prefix);
        self.out.extend_from_slice(body);
        Ok(())
    }

    /// A constructed value: its identifier, what `body` writes, and
    /// the length of that before it. One past the depth the reader
    /// reads is refused.
    pub fn constructed(&mut self, tag: Tag, body: impl FnOnce(&mut Writer) -> Result<(), Error>) -> Result<(), Error> {
        let limit = <crate::Der as crate::Format>::LIMITS.depth;
        if self.depth >= limit {
            return Err(parso_format::nest::too_deep(limit));
        }
        let tag = self.implicit.take().unwrap_or(tag);
        put::identifier(&mut self.out, tag, true);
        // One byte for a length under 128, the common one; a longer
        // one is put in when it is known, and what was written moves.
        let mark = self.out.len();
        self.out.push(0);
        self.depth += 1;
        let body = body(self);
        self.depth -= 1;
        body?;
        let len = self.out.len() - mark - 1;
        if len < 0x80 {
            self.out[mark] = len as u8;
        } else {
            let (said, n) = put::length_bytes(len)?;
            let old_len = self.out.len();
            self.out.resize(old_len + n - 1, 0);
            self.out.copy_within(mark + 1..old_len, mark + n);
            self.out[mark..mark + n].copy_from_slice(&said[..n]);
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
    (A 0, B 1, C 2, D 3, E 4)
    (A 0, B 1, C 2, D 3, E 4, F 5)
    (A 0, B 1, C 2, D 3, E 4, F 5, G 6)
    (A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7)
    (A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8)
    (A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9)
    (A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10)
    (A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10, L 11)
}
