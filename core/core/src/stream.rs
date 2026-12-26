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
//! Pass a format's `read_prefix` in a closure: its type parameter
//! borrows from one buffer, so it cannot be passed as a plain function:
//! `stream.next(|bytes| parso_msgpack::read_prefix::<Event>(bytes))`.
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

/// What says where a value ends as its bytes come, walked once, so
/// that a value is read once it is whole and not at each read of the
/// source: a format's `ends()`.
pub trait Ends {
    /// Of a value's first `bytes`, those of the last call and more
    /// after them: where it ends, or how many bytes it needs at least,
    /// or the error of the bytes there.
    fn walk(&mut self, bytes: &[u8]) -> Result<Prefix<()>, Error>;
    /// The next value starts: nothing is walked.
    fn clear(&mut self);
}

use vstd::prelude::*;

verus! {

pub(crate) open spec fn buffered_inv(buf_len: usize, start: usize, end: usize) -> bool {
    start <= end && end <= buf_len
}

#[inline(always)]
#[allow(unused_variables)]
pub(crate) fn buffered_consume_step(
    buf_len: usize,
    start: usize,
    end: usize,
    taken: usize,
    n: usize,
) -> (res: (usize, usize))
    requires
        buffered_inv(buf_len, start, end),
        n <= end - start,
        taken <= usize::MAX - n,
    ensures
        buffered_inv(buf_len, res.0, end),
        res.0 == start + n,
        res.1 == taken + n,
        end - res.0 == (end - start) - n,
    no_unwind
{
    (start + n, taken + n)
}

#[inline(always)]
#[allow(unused_variables)]
pub(crate) fn buffered_read_step(
    buf_len: usize,
    start: usize,
    end: usize,
    read_n: usize,
) -> (new_end: usize)
    requires
        buffered_inv(buf_len, start, end),
        read_n <= buf_len - end,
    ensures
        buffered_inv(buf_len, start, new_end),
        new_end == end + read_n,
    no_unwind
{
    end + read_n
}

} // verus!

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
    ends: Option<Box<dyn Ends + Send>>,
}

impl<R> Buffered<R> {
    /// Over `source`, a value refused past [`MAX_MESSAGE`] bytes.
    pub fn new(source: R) -> Self {
        Buffered { source, buf: Vec::new(), start: 0, end: 0, ended: false, taken: 0, max_message: MAX_MESSAGE, ends: None }
    }

    /// The same, a value read when `ends` says it is whole, and not
    /// each time more bytes of it come: a format whose values count
    /// their items and not their bytes is read in time linear in a
    /// value's bytes however they come. A format's `buffered` sets it.
    pub fn with_ends(mut self, ends: impl Ends + Send + 'static) -> Self {
        self.ends = Some(Box::new(ends));
        self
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
        if let Some(ends) = &mut self.ends {
            ends.clear();
        }
        let (new_start, new_taken) = buffered_consume_step(self.buf.len(), self.start, self.end, self.taken, n);
        self.start = new_start;
        self.taken = new_taken;
    }

    /// The source, and the bytes read from it that no value took.
    pub fn into_parts(self) -> (R, Vec<u8>) {
        let mut buf = self.buf;
        buf.truncate(self.end);
        buf.drain(..self.start);
        (self.source, buf)
    }

    /// Makes room past what is kept: what is kept moves to the buffer's
    /// front, so nothing may be borrowed of it across this. The buffer
    /// grows by doubling what came, never to what a header says is
    /// coming, so a header that says more than comes costs what came.
    fn room(&mut self) {
        if self.start > 0 {
            self.buf.copy_within(self.start..self.end, 0);
            self.end -= self.start;
            self.start = 0;
        }
        if self.end == self.buf.len() {
            let grown = (self.end * 2).max(CHUNK).min(self.max_message.max(CHUNK)).max(self.end + 1);
            self.buf.resize(grown, 0);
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
            if let Some(done) = self.turn(&mut want, &mut read_prefix) {
                return done;
            }
            while self.end - self.start < want {
                if self.more_for(want)? == 0 {
                    return self.ended(want);
                }
            }
        }
    }

    /// A read of what is kept, if it has as many bytes as `want`: the
    /// value, or the error, or `None` and `want` what is needed now.
    fn turn<T>(&mut self, want: &mut usize, read_prefix: &mut impl FnMut(&[u8]) -> Result<Prefix<T>, Error>) -> Option<Result<Option<T>, Error>> {
        let have = self.end - self.start;
        if have < *want {
            return None;
        }
        if let Some(ends) = &mut self.ends {
            // An error is said by the format's read, which says it better.
            if let Ok(Prefix::Needed(n)) = ends.walk(&self.buf[self.start..self.end]) {
                *want = n.max(have + 1);
                return self.past_max(*want);
            }
            ends.clear();
        }
        match read_prefix(self.bytes()) {
            Ok(Prefix::Value(value, took)) => {
                self.consume(took);
                return Some(Ok(Some(value)));
            }
            Ok(Prefix::Needed(n)) => *want = n.max(have + 1),
            Err(e) => return Some(Err(e.shifted(self.taken))),
        }
        self.past_max(*want)
    }

    /// The error of a value that needs `want` bytes, past what a value
    /// may take.
    fn past_max<T>(&self, want: usize) -> Option<Result<Option<T>, Error>> {
        (want > self.max_message).then(|| Err(Error::limit(self.taken, "bytes in a message", self.max_message)))
    }

    /// The source ended where `want` bytes were needed: no value where
    /// none was begun, and the end inside one where one was.
    fn ended<T>(&self, want: usize) -> Result<Option<T>, Error> {
        match self.end - self.start {
            0 => Ok(None),
            // As many as a header said, one where none did.
            have => Err(Error::eof(self.taken + have, Expected::More { count: want - have, unit: "byte", of: "the value" })),
        }
    }

    /// Where an error of the source is said: past what is kept.
    fn io_error(&self, e: io::Error) -> Error {
        let at = self.taken + self.end - self.start;
        Error::io(e).with_span(at..at)
    }

    /// The slice of the buffer a read of the source fills, room made
    /// for `want` kept and no more than a value may take.
    fn space(&mut self, want: usize) -> std::ops::Range<usize> {
        self.room();
        self.end..self.buf.len().min(self.start.saturating_add(self.max_message.max(want)))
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
        self.fill(want).map_err(|e| self.io_error(e))
    }

    fn fill(&mut self, want: usize) -> io::Result<usize>
    where
        R: Read,
    {
        if self.ended {
            return Ok(0);
        }
        let space = self.space(want);
        loop {
            match self.source.read(&mut self.buf[space.clone()]) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                read => return self.came(read),
            }
        }
    }

    /// What a read of the source gave, kept.
    fn came(&mut self, read: io::Result<usize>) -> io::Result<usize> {
        let n = read?;
        match n {
            0 => self.ended = true,
            n => self.end = buffered_read_step(self.buf.len(), self.start, self.end, n),
        }
        Ok(n)
    }
}

#[cfg(kani)]
mod proofs {
    use super::*;

    #[kani::proof]
    fn buffered_step_helpers_preserve_invariant() {
        let buf_len: usize = kani::any();
        let start: usize = kani::any();
        let end: usize = kani::any();
        let taken: usize = kani::any();
        kani::assume(start <= end && end <= buf_len);

        let n: usize = kani::any();
        kani::assume(n <= end - start && taken <= usize::MAX - n);
        let (new_start, new_taken) = buffered_consume_step(buf_len, start, end, taken, n);
        assert!(new_start <= end && end <= buf_len);
        assert_eq!(new_start, start + n);
        assert_eq!(new_taken, taken + n);
        assert_eq!(end - new_start, (end - start) - n);

        let read_n: usize = kani::any();
        kani::assume(read_n <= buf_len - end);
        let new_end = buffered_read_step(buf_len, start, end, read_n);
        assert!(start <= new_end && new_end <= buf_len);
        assert_eq!(new_end, end + read_n);
    }

    #[kani::proof]
    #[kani::unwind(6)]
    fn buffered_room_and_consume_preserve_slice_bounds() {
        let cap: usize = kani::any();
        kani::assume(cap <= 8);
        let start: usize = kani::any();
        let end: usize = kani::any();
        kani::assume(start <= end && end <= cap);
        let mut b = Buffered {
            source: (),
            buf: vec![0u8; cap],
            start,
            end,
            ended: false,
            taken: 0,
            max_message: 8,
            ends: None,
        };
        let take: usize = kani::any();
        kani::assume(take <= end - start);
        b.consume(take);
        assert!(b.start <= b.end && b.end <= b.buf.len());
        assert_eq!(b.end - b.start, (end - start) - take);
        if b.start > 0 {
            b.buf.copy_within(b.start..b.end, 0);
            b.end -= b.start;
            b.start = 0;
        }
        assert!(b.start <= b.end && b.end <= b.buf.len());
        assert_eq!(b.end - b.start, (end - start) - take);
    }
}

/// The same loop over a tokio [`AsyncRead`](tokio::io::AsyncRead): a
/// socket read in a task. Feature `tokio`, off by default.
#[cfg(feature = "tokio")]
impl<R: tokio::io::AsyncRead + Unpin> Buffered<R> {
    /// [`Buffered::next`], the source awaited for its bytes: the next
    /// value, or `None` at the source's end. Nothing is lost where the
    /// future is dropped between two reads of the source: the bytes
    /// that came are kept, and the next call reads from them.
    pub async fn next_async<T>(&mut self, mut read_prefix: impl FnMut(&[u8]) -> Result<Prefix<T>, Error>) -> Result<Option<T>, Error> {
        let mut want = 1;
        loop {
            if let Some(done) = self.turn(&mut want, &mut read_prefix) {
                return done;
            }
            while self.end - self.start < want {
                if self.more_async_for(want).await.map_err(|e| self.io_error(e))? == 0 {
                    return self.ended(want);
                }
            }
        }
    }

    /// [`Buffered::more`], awaited.
    async fn more_async_for(&mut self, want: usize) -> io::Result<usize> {
        use tokio::io::AsyncReadExt;
        if self.ended {
            return Ok(0);
        }
        let space = self.space(want);
        loop {
            match self.source.read(&mut self.buf[space.clone()]).await {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                read => return self.came(read),
            }
        }
    }
}

#[cfg(test)]
mod bounds {
    use super::*;

    /// A header that says 64 MiB are coming, and five bytes that come:
    /// the buffer holds what came, not what was said.
    #[test]
    fn a_header_is_not_taken_at_its_word() {
        let said = |b: &[u8]| -> Result<Prefix<()>, Error> { Ok(Prefix::Needed(if b.is_empty() { 5 } else { 64 << 20 })) };
        let mut stream = Buffered::new(&[0xdb, 0x03, 0xff, 0xff, 0xff][..]);
        let e = stream.next(said).unwrap_err();
        assert!(matches!(e.kind(), crate::error::ErrorKind::Eof { .. }), "{e}");
        assert!(stream.buf.len() <= CHUNK, "{} bytes held", stream.buf.len());
        // Bytes that do come are all kept, the buffer doubling for them.
        let bytes = vec![7u8; 3 << 20];
        let mut stream = Buffered::new(&bytes[..]);
        let e = stream.next(said).unwrap_err();
        assert!(matches!(e.kind(), crate::error::ErrorKind::Eof { .. }), "{e}");
        assert_eq!(stream.bytes().len(), 3 << 20);
        assert!(stream.buf.len() <= 2 * (3 << 20), "{} bytes held", stream.buf.len());
    }
}

#[cfg(all(test, feature = "tokio"))]
mod tests {
    use super::*;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    /// A socket that gives a byte a read, and is not ready before each.
    struct Trickle {
        bytes: Vec<u8>,
        at: usize,
        ready: bool,
    }

    impl tokio::io::AsyncRead for Trickle {
        fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut tokio::io::ReadBuf<'_>) -> Poll<io::Result<()>> {
            self.ready = !self.ready;
            if !self.ready {
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            if self.at < self.bytes.len() && buf.remaining() > 0 {
                buf.put_slice(&[self.bytes[self.at]]);
                self.at += 1;
            }
            Poll::Ready(Ok(()))
        }
    }

    /// A length in a byte and that many bytes.
    fn frame(bytes: &[u8]) -> Result<Prefix<Vec<u8>>, Error> {
        let Some(&len) = bytes.first() else { return Ok(Prefix::Needed(1)) };
        let whole = 1 + len as usize;
        Ok(match bytes.get(1..whole) {
            Some(body) => Prefix::Value(body.to_vec(), whole),
            None => Prefix::Needed(whole),
        })
    }

    fn run<T>(f: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(f)
    }

    #[test]
    fn values_are_read_off_an_async_socket_a_byte_at_a_time() {
        let mut bytes = Vec::new();
        for n in 0..20u8 {
            bytes.push(n);
            bytes.extend(0..n);
        }
        let mut stream = Buffered::new(Trickle { bytes: bytes.clone(), at: 0, ready: false });
        let (got, reads) = run(async {
            let (mut got, mut reads) = (Vec::new(), 0);
            while let Some(v) = stream
                .next_async(|b| {
                    reads += 1;
                    frame(b)
                })
                .await
                .unwrap()
            {
                got.push(v);
            }
            (got, reads)
        });
        assert_eq!(got, (0..20u8).map(|n| (0..n).collect::<Vec<u8>>()).collect::<Vec<_>>());
        // Once at the length, once whole.
        assert!(reads <= 2 * 20 + 1, "{reads} reads");
        // Cut inside the last, and past the limit.
        let mut stream = Buffered::new(Trickle { bytes: bytes[..bytes.len() - 3].to_vec(), at: 0, ready: false });
        let e = run(async {
            loop {
                match stream.next_async(frame).await {
                    Ok(Some(_)) => {}
                    other => break other.unwrap_err(),
                }
            }
        });
        assert!(matches!(e.kind(), crate::error::ErrorKind::Eof { expected: Expected::More { count: 3, .. }, .. }), "{e}");
        let mut stream = Buffered::new(Trickle { bytes, at: 0, ready: false }).with_max_message(10);
        let e = run(async {
            loop {
                match stream.next_async(frame).await {
                    Ok(Some(_)) => {}
                    other => break other.unwrap_err(),
                }
            }
        });
        assert!(matches!(e.kind(), crate::error::ErrorKind::Limit { limit: 10, .. }), "{e}");
        assert_eq!(e.offset(), Some((0..10).map(|n| 1 + n).sum::<usize>()));
    }
}
