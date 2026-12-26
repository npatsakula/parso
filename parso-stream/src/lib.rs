//! Values read one after another from a source that gives its bytes in
//! pieces: a file, a socket, a pipe.
//!
//! No parser here keeps anything between two calls. What a format has
//! for a stream is a read of one value off the front of a buffer,
//! `read_prefix`: the value and the bytes it took, or `None` where the
//! buffer ends before the value does. [`Buffered`] is the loop around
//! it: it keeps the bytes, asks the source for more when a read says
//! `None`, and drops what a value took.
//!
//! ```
//! use parso_stream::Buffered;
//!
//! // A value here is a line; any `read_prefix` has this shape.
//! fn line(bytes: &[u8]) -> Result<Option<(String, usize)>, std::str::Utf8Error> {
//!     let Some(end) = bytes.iter().position(|&b| b == b'\n') else { return Ok(None) };
//!     Ok(Some((std::str::from_utf8(&bytes[..end])?.to_string(), end + 1)))
//! }
//!
//! let mut lines = Buffered::new(&b"one\ntwo\n"[..]);
//! assert_eq!(lines.next(line).unwrap().as_deref(), Some("one"));
//! assert_eq!(lines.next(line).unwrap().as_deref(), Some("two"));
//! assert_eq!(lines.next(line).unwrap(), None);
//! ```
//!
//! A format's is passed as a closure, its type being of one input's
//! lifetime: `stream.next(|bytes| parso_msgpack::read_prefix::<Event>(bytes))`.
//!
//! A value [`Buffered::next`] gives owns what it holds, the buffer
//! moving under it. One that borrows is read by hand with
//! [`Buffered::bytes`], [`Buffered::more`] and [`Buffered::consume`],
//! which are all `next` is.
//!
//! A value is read again from its first byte each time more of it has
//! come, so one that arrives in many small pieces costs its length
//! times their number.

#![forbid(unsafe_code)]

use std::io::{self, Read};

/// The least a buffer grows by.
const CHUNK: usize = 8 * 1024;

/// Why a stream gave no value.
#[derive(Debug)]
pub enum Error<E> {
    /// The source failed.
    Io(io::Error),
    /// The bytes are no value: the format's own error.
    Read(E),
    /// The source ended inside a value, this many bytes into it.
    Truncated(usize),
}

impl<E: std::fmt::Display> std::fmt::Display for Error<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Read(e) => write!(f, "{e}"),
            Error::Truncated(n) => write!(f, "the input ended {n} bytes into a value"),
        }
    }
}

impl<E: std::fmt::Debug + std::fmt::Display> std::error::Error for Error<E> {}

/// A source's bytes kept until values are read of them.
pub struct Buffered<R> {
    source: R,
    /// `buf[start..end]` is what was read and not yet taken.
    buf: Vec<u8>,
    start: usize,
    end: usize,
    ended: bool,
}

impl<R: Read> Buffered<R> {
    pub fn new(source: R) -> Self {
        Buffered { source, buf: Vec::new(), start: 0, end: 0, ended: false }
    }

    /// The bytes read from the source and not yet consumed.
    pub fn bytes(&self) -> &[u8] {
        &self.buf[self.start..self.end]
    }

    /// Drops the first `n` of [`Buffered::bytes`], a value's.
    pub fn consume(&mut self, n: usize) {
        assert!(n <= self.end - self.start, "consumed more than is kept");
        self.start += n;
    }

    /// Asks the source once for more: how many bytes came, none at its
    /// end. What is kept moves to the buffer's front, so nothing may be
    /// borrowed of it across this.
    pub fn more(&mut self) -> io::Result<usize> {
        if self.ended {
            return Ok(0);
        }
        if self.start > 0 {
            self.buf.copy_within(self.start..self.end, 0);
            self.end -= self.start;
            self.start = 0;
        }
        if self.end == self.buf.len() {
            self.buf.resize((self.end * 2).max(CHUNK), 0);
        }
        loop {
            match self.source.read(&mut self.buf[self.end..]) {
                Ok(0) => {
                    self.ended = true;
                    return Ok(0);
                }
                Ok(n) => {
                    self.end += n;
                    return Ok(n);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }

    /// The next value, by a format's `read_prefix`, or `None` at the
    /// source's end. After an error the bytes are where they were.
    pub fn next<T, E>(
        &mut self,
        mut read_prefix: impl FnMut(&[u8]) -> Result<Option<(T, usize)>, E>,
    ) -> Result<Option<T>, Error<E>> {
        loop {
            if self.start < self.end {
                if let Some((value, took)) = read_prefix(self.bytes()).map_err(Error::Read)? {
                    self.consume(took);
                    return Ok(Some(value));
                }
            }
            if self.more().map_err(Error::Io)? == 0 {
                return match self.end - self.start {
                    0 => Ok(None),
                    n => Err(Error::Truncated(n)),
                };
            }
        }
    }

    /// The source, and the bytes read from it that no value took.
    pub fn into_parts(self) -> (R, Vec<u8>) {
        let mut buf = self.buf;
        buf.truncate(self.end);
        buf.drain(..self.start);
        (self.source, buf)
    }
}
