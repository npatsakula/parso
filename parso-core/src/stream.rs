//! Values read one after another from a source that gives its bytes in
//! pieces: a file, a socket, a pipe.
//!
//! No parser here keeps anything between two calls. What a format has
//! for a stream is a read of one value off the front of a buffer,
//! `read_prefix`: the value and the bytes it took, or
//! [`Prefix::Needed`] where the buffer ends before the value does, with
//! how many bytes the value needs at least, which a header that says a
//! length makes exact. [`Buffered`] is the loop around it: it keeps the
//! bytes, asks the source for more until there are as many as were
//! needed, refuses a value past [`Buffered::max_message`], and drops what
//! a value took.
//!
//! ```
//! use parso_core::error::Error;
//! use parso_core::stream::{Buffered, Prefix};
//!
//! // A value here is a line; any `read_prefix` has this shape.
//! fn line(bytes: &[u8]) -> Result<Prefix<String>, Error> {
//!     let Some(end) = bytes.iter().position(|&b| b == b'\n') else { return Ok(Prefix::Needed(bytes.len() + 1)) };
//!     let text = std::str::from_utf8(&bytes[..end]).map_err(Error::custom)?;
//!     Ok(Prefix::Value(text.to_string(), end + 1))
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
//! come, and not before as many bytes as it was said to need have: one
//! whose header says its length (a BSON document, a DER value, a
//! protobuf message under its length, a MessagePack or CBOR string) is
//! read once more when it is all there, however many pieces it came in.
//! One whose length no header says is read again at each piece.
//!
//! The errors are [`Error`]s, their bytes counted from the stream's
//! first: a read's own, the source's as [`ErrorKind::Io`], a value past
//! the limit as [`ErrorKind::Limit`], a source that ends inside a value
//! as [`ErrorKind::Eof`].


use crate::error::{Error, Expected};
#[cfg(doc)]
use crate::error::ErrorKind;
use std::io::{self, Read};

/// The least a buffer grows by.
const CHUNK: usize = 8 * 1024;

/// The most bytes a value may take by default: 64 MiB.
pub const MAX_MESSAGE: usize = 64 << 20;

/// What a read of one value off the front of a buffer gives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Prefix<T> {
    /// The value and how many bytes it took.
    Value(T, usize),
    /// The buffer ends inside the value, which needs at least this many
    /// bytes from the buffer's first, more than it has: exactly as many
    /// where a header said the value's length, and one more than the
    /// buffer has where none did.
    Needed(usize),
}

impl<T> Prefix<T> {
    /// The value and the bytes it took, `None` where more are needed.
    pub fn value(self) -> Option<(T, usize)> {
        match self {
            Prefix::Value(value, took) => Some((value, took)),
            Prefix::Needed(_) => None,
        }
    }

    /// The same of another value.
    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> Prefix<U> {
        match self {
            Prefix::Value(value, took) => Prefix::Value(f(value), took),
            Prefix::Needed(n) => Prefix::Needed(n),
        }
    }

    /// What a format's `read_prefix` says of a read of `len` bytes:
    /// its value and where it stopped, or, where the read ran out of
    /// bytes (`ran_out`), how many it needs. Of an input that ran out,
    /// the error says how many bytes or items a token or a container
    /// was short ([`Expected::More`]); each item is a byte at least.
    pub fn of_read(read: Result<(T, usize), Error>, ran_out: bool, len: usize) -> Result<Prefix<T>, Error> {
        match read {
            Ok((value, took)) => Ok(Prefix::Value(value, took)),
            Err(e) if ran_out => Ok(Prefix::Needed(needed(&e, len))),
            Err(e) => Err(e),
        }
    }
}

/// How many bytes an input of `len` that ran out needs, by its error.
fn needed(e: &Error, len: usize) -> usize {
    match e.expected() {
        Some(Expected::More { count, .. }) => len.saturating_add((*count).max(1)),
        _ => len + 1,
    }
}

/// A source's bytes kept until values are read of them.
pub struct Buffered<R> {
    source: R,
    /// `buf[start..end]` is what was read and not yet taken.
    buf: Vec<u8>,
    start: usize,
    end: usize,
    ended: bool,
    /// The bytes the values before took: where `buf[start]` is in the stream.
    taken: usize,
    max_message: usize,
}

impl<R> Buffered<R> {
    /// Over `source`, a value refused past [`MAX_MESSAGE`] bytes.
    pub fn new(source: R) -> Self {
        Buffered { source, buf: Vec::new(), start: 0, end: 0, ended: false, taken: 0, max_message: MAX_MESSAGE }
    }

    /// The same, a value refused past `max` bytes: one whose header
    /// says more, or whose bytes reach `max` with no end of it, is an
    /// [`ErrorKind::Limit`] at its first byte, and is not read for.
    pub fn with_max_message(mut self, max: usize) -> Self {
        self.max_message = max;
        self
    }

    /// The most bytes a value may take.
    pub fn max_message(&self) -> usize {
        self.max_message
    }

    /// The bytes read from the source and not yet consumed.
    pub fn bytes(&self) -> &[u8] {
        &self.buf[self.start..self.end]
    }

    /// Where [`Buffered::bytes`] begin in the stream: the bytes the
    /// values before took.
    pub fn offset(&self) -> usize {
        self.taken
    }

    /// Drops the first `n` of [`Buffered::bytes`], a value's.
    pub fn consume(&mut self, n: usize) {
        assert!(n <= self.end - self.start, "consumed more than is kept");
        self.start += n;
        self.taken += n;
    }

    /// The source, and the bytes read from it that no value took.
    pub fn into_parts(self) -> (R, Vec<u8>) {
        let mut buf = self.buf;
        buf.truncate(self.end);
        buf.drain(..self.start);
        (self.source, buf)
    }

    /// Makes room for `want` bytes kept, past what is: what is kept
    /// moves to the buffer's front, so nothing may be borrowed of it
    /// across this.
    fn room(&mut self, want: usize) {
        if self.start > 0 {
            self.buf.copy_within(self.start..self.end, 0);
            self.end -= self.start;
            self.start = 0;
        }
        if self.end == self.buf.len() || want > self.buf.len() {
            let grown = (self.end * 2).max(CHUNK).min(self.max_message.max(CHUNK));
            self.buf.resize(grown.max(want).max(self.buf.len()), 0);
        }
    }

    /// The next value, by a format's `read_prefix`, or `None` at the
    /// source's end. The source is asked for bytes until the value has
    /// as many as it said it needs, and it is read again then. After an
    /// error the bytes are where they were.
    pub fn next<T>(&mut self, mut read_prefix: impl FnMut(&[u8]) -> Result<Prefix<T>, Error>) -> Result<Option<T>, Error>
    where
        R: Read,
    {
        // How many bytes to have before a read; a header may say more.
        let mut want = 1;
        loop {
            let have = self.end - self.start;
            if have >= want {
                match read_prefix(self.bytes()) {
                    Ok(Prefix::Value(value, took)) => {
                        self.consume(took);
                        return Ok(Some(value));
                    }
                    Ok(Prefix::Needed(n)) => want = n.max(have + 1),
                    Err(e) => return Err(e.shifted(self.taken)),
                }
                if want > self.max_message {
                    return Err(Error::limit(self.taken, "bytes in a message", self.max_message));
                }
            }
            while self.end - self.start < want {
                if self.more_for(want)? == 0 {
                    let have = self.end - self.start;
                    return match have {
                        0 => Ok(None),
                        // As many as a header said, one where none did.
                        _ => Err(Error::eof(self.taken + have, Expected::More { count: want - have, unit: "byte", of: "the value" })),
                    };
                }
            }
        }
    }

    /// Asks the source once for more: how many bytes came, none at its
    /// end. What is kept moves to the buffer's front, so nothing may be
    /// borrowed of it across this.
    pub fn more(&mut self) -> io::Result<usize>
    where
        R: Read,
    {
        let want = self.end - self.start + 1;
        self.fill(want)
    }

    /// [`Buffered::more`] toward `want` kept, an error of the source an
    /// [`Error`].
    fn more_for(&mut self, want: usize) -> Result<usize, Error>
    where
        R: Read,
    {
        self.fill(want).map_err(|e| Error::io(e).with_span(self.taken + self.end - self.start..self.taken + self.end - self.start))
    }

    fn fill(&mut self, want: usize) -> io::Result<usize>
    where
        R: Read,
    {
        if self.ended {
            return Ok(0);
        }
        self.room(want);
        // No more than a value may take is kept.
        let most = self.buf.len().min(self.start.saturating_add(self.max_message.max(want)));
        loop {
            match self.source.read(&mut self.buf[self.end..most]) {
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
}
