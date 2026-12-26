//! JSON read from what is not a `&str`: bytes, an [`std::io::Read`], and
//! a buffer of many values, one after another or one a line.

use crate::reader::Reader;
use crate::{Error, Found, Json};
use parso_format::Read;
use std::marker::PhantomData;

/// The bytes as text, or the error at the first byte that is not UTF-8.
pub(crate) fn text(input: &[u8]) -> Result<&str, Error> {
    std::str::from_utf8(input).map_err(|e| not_utf8(input, e.valid_up_to()))
}

#[cold]
fn not_utf8(input: &[u8], at: usize) -> Error {
    Error::syntax(at, "UTF-8 text", Found::Byte(input[at]))
}

/// [`read`](crate::read) of bytes, which are held to UTF-8 first: a
/// byte that is not is a syntax error at it.
pub fn read_slice<'i, T: Read<'i, Json>>(input: &'i [u8]) -> Result<T, Error> {
    crate::read(text(input)?)
}

/// [`read`](crate::read) of what `source` gives to its end. The value
/// owns what it holds, the bytes being gone when it is made; a failure
/// of the source is an [`ErrorKind::Io`](crate::ErrorKind::Io).
pub fn read_from<T: for<'i> Read<'i, Json>>(mut source: impl std::io::Read) -> Result<T, Error> {
    let mut bytes = Vec::new();
    source.read_to_end(&mut bytes).map_err(Error::io)?;
    read_slice(&bytes)
}

/// The values of `input` one after another, with or without whitespace
/// between them: `{"a":1} {"a":2}`, `[1][2]`, and lines of JSON, which
/// are that too. Each item is a value or the error that stopped it, and
/// nothing comes after an error, the bytes past it being no place to
/// start from. The input is held to UTF-8 and scanned whole when the
/// first is asked for; for lines that are read on past a bad one, [`lines`].
pub fn values<'i, T: Read<'i, Json>>(input: &'i (impl AsRef<[u8]> + ?Sized)) -> Values<'i, T> {
    Values { input: Some(input.as_ref()), cur: None, of: PhantomData }
}

/// What [`values`] gives.
pub struct Values<'i, T> {
    /// The input, until it is scanned.
    input: Option<&'i [u8]>,
    /// The cursor, or `None` once the values are all read or one failed.
    cur: Option<Reader<'i>>,
    of: PhantomData<fn() -> T>,
}

impl<'i, T: Read<'i, Json>> Iterator for Values<'i, T> {
    type Item = Result<T, Error>;

    fn next(&mut self) -> Option<Result<T, Error>> {
        if let Some(input) = self.input.take() {
            match text(input).and_then(Reader::new) {
                Ok(cur) => self.cur = Some(cur),
                Err(e) => return Some(Err(e)),
            }
        }
        let cur = self.cur.as_mut()?;
        if cur.peek_raw().is_end() {
            self.cur = None;
            return None;
        }
        let value = cur.value::<T>().map_err(|e| cur.placed(e));
        if value.is_err() {
            self.cur = None;
        }
        Some(value)
    }
}

/// The values of `input` a line each, newline-delimited JSON: a line
/// is read as [`read`](crate::read) reads, and an empty line or one of
/// whitespace is passed over. A line that is no value is an error,
/// said at its byte in the whole input, and the lines after it are read
/// on. Each line is held to UTF-8 alone.
pub fn lines<'i, T: Read<'i, Json>>(input: &'i (impl AsRef<[u8]> + ?Sized)) -> Lines<'i, T> {
    Lines { input: input.as_ref(), at: 0, of: PhantomData }
}

/// What [`lines`] gives.
pub struct Lines<'i, T> {
    input: &'i [u8],
    /// Where the next line starts.
    at: usize,
    of: PhantomData<fn() -> T>,
}

impl<'i, T> Lines<'i, T> {
    /// Where the line read next starts in the input: after an error,
    /// the line after the one it is in.
    pub fn offset(&self) -> usize {
        self.at
    }
}

impl<'i, T: Read<'i, Json>> Iterator for Lines<'i, T> {
    type Item = Result<T, Error>;

    fn next(&mut self) -> Option<Result<T, Error>> {
        loop {
            let rest = &self.input[self.at..];
            if rest.is_empty() {
                return None;
            }
            let start = self.at;
            let len = rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len());
            self.at += (len + 1).min(rest.len());
            let line = &rest[..len];
            if line.iter().all(|b| matches!(b, b' ' | b'\t' | b'\r')) {
                continue;
            }
            return Some(text(line).and_then(crate::read).map_err(|e| e.shifted(start)));
        }
    }
}
