//! [`write`](fn@write), the [`Writer`], and `Write<Bson>` for the std types.

use crate::grammar::put;
use crate::{Bson, Error};
use parso_format::Write;
use std::collections::{BTreeMap, HashMap};

/// [`write`](fn@write) appended to `out`, a buffer kept for the next document: a
/// loop of writes into one buffer allocates no more after the first.
/// Where the write fails, `out` is as it was.
pub fn write_into<T: Write<Bson> + ?Sized>(value: &T, out: &mut Vec<u8>) -> Result<(), Error> {
    let at = out.len();
    let mut writer = Writer::over(std::mem::take(out));
    let written = value.write(&mut writer);
    let (bytes, whole) = writer.finish();
    *out = bytes;
    match written.and(whole) {
        Ok(()) => Ok(()),
        Err(e) => {
            out.truncate(at);
            Err(e)
        }
    }
}

parso_format::write_entry_points! {
    /// Writes one document. The failures are a value that is no document
    /// at the top, a name that is no string or holds a zero byte, an
    /// integer past 64 bits with a sign, and a length past 31 bits.
    own Bson
}

/// What a [`Write<Bson>`](crate::Write) writes into: the bytes so far, and for each
/// document and array still open where its length is to be written.
///
/// A value in a document comes after its name and one in an array
/// under the number of its place, and either way after the byte of its
/// type, which is known only when the value is. So a name is written
/// with a byte kept before it, and the value that follows says what
/// the byte is.
pub struct Writer {
    out: Vec<u8>,
    open: Vec<Open>,
    /// Where the byte of a type is owed, a name having been written
    /// after it: [`NOWHERE`] where none is.
    owed: usize,
    started: bool,
}

const NOWHERE: usize = usize::MAX;

/// What a [`Writer`] opens: a document of values under names, or an
/// array of values under the numbers of their places — one thing, and
/// not a kind byte beside a flag, so the byte a container is written
/// with and the way its values are counted cannot disagree.
pub enum Container {
    /// A document, `0x03`.
    Document,
    /// An array, `0x04`.
    Array,
}

/// A document or an array being written.
struct Open {
    /// Where its length goes.
    length_at: usize,
    /// How many values it was opened for and has not had.
    left: usize,
    array: bool,
    /// In an array, the place of the next value.
    place: usize,
}

impl Writer {
    /// A writer appending to `out`.
    fn over(out: Vec<u8>) -> Self {
        Writer { out, open: Vec::new(), owed: NOWHERE, started: false }
    }

    /// The bytes, and whether a whole document was written into them.
    fn finish(self) -> (Vec<u8>, Result<(), Error>) {
        match self.open.is_empty() && self.started {
            true => (self.out, Ok(())),
            false => (self.out, Err(Error::custom("a document was opened for more than was written into it"))),
        }
    }

    /// The start of an element whose type is the byte `kind`: in a
    /// document that byte where the name before it left room, in an
    /// array the byte and the place's number as the name. `what` is
    /// what an error calls the value.
    pub fn element(&mut self, kind: u8, what: &str) -> Result<(), Error> {
        let Some(open) = self.open.last_mut() else {
            return Err(Error::custom(format!("a document is a struct or a map, and this is {what}")));
        };
        if open.array {
            self.out.push(kind);
            let place = open.place;
            open.place += 1;
            // The numbers there are most of, without the formatter.
            match place {
                0..=9 => self.out.push(b'0' + place as u8),
                _ => {
                    // Its digits, last first, on the stack.
                    let (mut digits, mut at, mut n) = ([0u8; 20], 20, place);
                    while n > 0 {
                        at -= 1;
                        digits[at] = b'0' + (n % 10) as u8;
                        n /= 10;
                    }
                    self.out.extend_from_slice(&digits[at..]);
                }
            }
            self.out.push(0);
        } else if self.owed == NOWHERE {
            return Err(Error::custom(format!("a document's names are strings, and this is {what}")));
        } else {
            self.out[self.owed] = kind;
            self.owed = NOWHERE;
        }
        Ok(())
    }

    /// Writes `text` as a name if a document is owed one here, and
    /// says whether it was.
    pub fn name(&mut self, text: &str) -> Result<bool, Error> {
        match self.open.last() {
            Some(open) if !open.array && self.owed == NOWHERE => {
                if text.contains('\0') {
                    return Err(Error::custom(format!("the name {text:?} holds a zero byte, where a name ends")));
                }
                self.owed = self.out.len();
                self.out.push(0);
                self.out.extend_from_slice(text.as_bytes());
                self.out.push(0);
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// A whole element, its type, name and value, as it was read: what a
    /// struct's `rest` keeps and writes back.
    pub fn raw_element(&mut self, bytes: &[u8]) -> Result<(), Error> {
        match self.open.last() {
            Some(open) if !open.array && self.owed == NOWHERE => {}
            _ => return Err(Error::custom("an element's bytes are written where a document is owed a name")),
        }
        self.out.extend_from_slice(bytes);
        self.done()
    }

    /// Bytes of the value being written.
    #[inline]
    pub fn push(&mut self, bytes: &[u8]) {
        self.out.extend_from_slice(bytes);
    }

    /// The end of a value: one fewer owed to the container it is in,
    /// which is closed if that was its last. A value ended where no
    /// container is open is refused.
    pub fn done(&mut self) -> Result<(), Error> {
        let open = self.open.last_mut().ok_or_else(|| Error::custom("a value is ended where no container is open"))?;
        match open.left {
            0 => Err(Error::custom("more was written into a container than it was opened for")),
            1 => self.close(),
            _ => {
                open.left -= 1;
                Ok(())
            }
        }
    }

    /// Opens a document or an array of `len` values, an element of its
    /// kind unless it is the document everything is in.
    pub fn open(&mut self, container: Container, len: usize) -> Result<(), Error> {
        let limit = <Bson as parso_format::Format>::LIMITS.depth;
        if self.open.len() >= limit {
            return Err(parso_format::nest::too_deep(limit));
        }
        let (kind, array) = match container {
            Container::Document => (0x03, false),
            Container::Array => (0x04, true),
        };
        let what = if array { "an array" } else { "a document" };
        if !self.open.is_empty() || array || self.started {
            self.element(kind, what)?;
        }
        self.started = true;
        self.open.push(Open { length_at: self.out.len(), left: len, array, place: 0 });
        self.out.extend_from_slice(&[0; 4]);
        match len {
            0 => self.close(),
            _ => Ok(()),
        }
    }

    /// Closes the innermost container, its values all written, and
    /// every one around it that it was the last value of.
    fn close(&mut self) -> Result<(), Error> {
        while let Some(open) = self.open.pop() {
            self.out.push(0);
            let len = i32::try_from(self.out.len() - open.length_at)
                .map_err(|_| Error::custom("a document is longer than its length can say, two gigabytes"))?;
            self.out[open.length_at..open.length_at + 4].copy_from_slice(&len.to_le_bytes());
            match self.open.last_mut() {
                Some(around) if around.left > 1 => {
                    around.left -= 1;
                    break;
                }
                Some(_) => {}
                None => break,
            }
        }
        Ok(())
    }
}

macro_rules! narrow {
    ($($t:ty),*) => {$(
        impl Write<Bson> for $t {
            fn write(&self, out: &mut Writer) -> Result<(), Error> {
                put::int32(out, i32::from(*self))
            }
        }
    )*};
}
narrow!(i8, i16, i32, u16);

/// The byte: an integer, and a sequence of it BSON's binary of the
/// generic subtype, by its type.
impl Write<Bson> for u8 {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        put::int32(out, i32::from(*self))
    }
    fn as_bytes(bytes: &[Self]) -> Option<&[u8]> {
        Some(bytes)
    }
}

macro_rules! wide {
    ($($t:ty),*) => {$(
        impl Write<Bson> for $t {
            fn write(&self, out: &mut Writer) -> Result<(), Error> {
                match i64::try_from(*self) {
                    Ok(n) => put::int64(out, n),
                    Err(_) => Err(Error::custom(format!(
                        "{self} does not fit a 64-bit integer with a sign, the format's widest"
                    ))),
                }
            }
        }
    )*};
}
wide!(i64, isize, u32, u64, usize, i128, u128);

impl Write<Bson> for f32 {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        put::double(out, f64::from(*self))
    }
}

impl Write<Bson> for f64 {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        put::double(out, *self)
    }
}

impl Write<Bson> for bool {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        put::bool(out, *self)
    }
}

impl Write<Bson> for () {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        put::null(out)
    }
}

impl Write<Bson> for str {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        put::str(out, self)
    }
}

impl Write<Bson> for String {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        put::str(out, self)
    }
}

/// `None` is null.
impl<T: Write<Bson>> Write<Bson> for Option<T> {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        match self {
            Some(value) => value.write(out),
            None => put::null(out),
        }
    }
}

/// A slice is an array of its items — a sequence of `u8` binary of the
/// generic subtype, `as_bytes` saying the bytes a sequence of it is —
/// and a `Vec` is written by its slice, a `&[u8]` and a `Cow<[u8]>`
/// by what is behind them.
impl<T: Write<Bson>> Write<Bson> for [T] {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        match T::as_bytes(self) {
            Some(bytes) => put::binary(out, 0, bytes),
            None => {
                put::array(out, self.len())?;
                self.iter().try_for_each(|item| item.write(out))
            }
        }
    }
}

impl<T: Write<Bson>> Write<Bson> for Vec<T> {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        self[..].write(out)
    }
}

impl<K: parso_format::TextKey, V: Write<Bson>> Write<Bson> for BTreeMap<K, V> {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        put::map(out, self.len())?;
        self.iter().try_for_each(|(key, value)| {
            Write::<Bson>::write(&*key.to_text(), out)?;
            value.write(out)
        })
    }
}

impl<K: parso_format::TextKey, V: Write<Bson>, S> Write<Bson> for HashMap<K, V, S> {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        put::map(out, self.len())?;
        self.iter().try_for_each(|(key, value)| {
            Write::<Bson>::write(&*key.to_text(), out)?;
            value.write(out)
        })
    }
}

macro_rules! tuples {
    ($(($len:literal; $($name:ident $index:tt),+))*) => {$(
        impl<$($name: Write<Bson>),+> Write<Bson> for ($($name,)+) {
            fn write(&self, out: &mut Writer) -> Result<(), Error> {
                put::array(out, $len)?;
                $( self.$index.write(out)?; )+
                Ok(())
            }
        }
    )*};
}
tuples! {
    (1; A 0)
    (2; A 0, B 1)
    (3; A 0, B 1, C 2)
    (4; A 0, B 1, C 2, D 3)
    (5; A 0, B 1, C 2, D 3, E 4)
    (6; A 0, B 1, C 2, D 3, E 4, F 5)
    (7; A 0, B 1, C 2, D 3, E 4, F 5, G 6)
    (8; A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7)
    (9; A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8)
    (10; A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9)
    (11; A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10)
    (12; A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10, L 11)
}

// A flattened map writes its pairs among the struct's own.
parso_format::write_fields_of_maps!(crate::Bson, crate::grammar::put::str);
