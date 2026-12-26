//! `stream::Buffered`: values read from a source that gives its bytes in
//! pieces, held to the same values read from the bytes whole.

use parso::stream::{Buffered, Prefix};
use parso::{Error, ErrorKind};
use std::cell::Cell;
use std::io::{self, Read};

/// A source that gives `step` bytes a read, and is interrupted before
/// each.
struct Pieces<'a> {
    bytes: &'a [u8],
    step: usize,
    interrupt: bool,
}

impl Read for Pieces<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.interrupt = !self.interrupt;
        if self.interrupt {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let n = self.step.min(buf.len()).min(self.bytes.len());
        buf[..n].copy_from_slice(&self.bytes[..n]);
        self.bytes = &self.bytes[n..];
        Ok(n)
    }
}

thread_local! {
    /// How many times `frame` was asked.
    static READS: Cell<usize> = const { Cell::new(0) };
}

/// A value is a length in two bytes and that many bytes, none of them
/// `0xFF`.
fn frame(bytes: &[u8]) -> Result<Prefix<Vec<u8>>, Error> {
    READS.set(READS.get() + 1);
    let Some(head) = bytes.get(..2) else { return Ok(Prefix::Needed(bytes.len() + 1)) };
    let len = u16::from_be_bytes([head[0], head[1]]) as usize;
    let have = &bytes[2..bytes.len().min(2 + len)];
    if let Some(at) = have.iter().position(|&b| b == 0xFF) {
        return Err(Error::syntax(2 + at, "a byte of a frame", "0xFF"));
    }
    Ok(match have.len() == len {
        true => Prefix::Value(have.to_vec(), 2 + len),
        false => Prefix::Needed(2 + len),
    })
}

fn frames(lens: &[usize]) -> (Vec<Vec<u8>>, Vec<u8>) {
    let values: Vec<Vec<u8>> = lens.iter().enumerate().map(|(i, &n)| (0..n).map(|j| ((i * 31 + j) % 251) as u8).collect()).collect();
    let mut bytes = Vec::new();
    for v in &values {
        bytes.extend((v.len() as u16).to_be_bytes());
        bytes.extend(v);
    }
    (values, bytes)
}

#[test]
fn values_come_whole_whatever_the_pieces() {
    let (values, bytes) = frames(&[0, 1, 5, 40_000, 0, 9_000, 3, 20_000, 65_535, 2]);
    for step in [1, 2, 3, 7, 100, 8_191, 8_192, 8_193, 50_000, usize::MAX] {
        let mut stream = Buffered::new(Pieces { bytes: &bytes, step, interrupt: false });
        let mut got = Vec::new();
        READS.set(0);
        while let Some(v) = stream.next(frame).unwrap() {
            got.push(v);
        }
        assert!(got == values, "{step} bytes a read");
        assert_eq!(stream.next(frame).unwrap(), None);
        // Each frame is read at its first byte, at its second, which
        // ends its length, and once its bytes are there, however many
        // pieces they came in.
        assert!(READS.get() <= 3 * values.len() + 1, "{step} bytes a read: {} reads", READS.get());
    }
}

#[test]
fn a_source_that_ends_inside_a_value_is_truncated() {
    let (values, bytes) = frames(&[3, 10]);
    for cut in 0..bytes.len() {
        let mut stream = Buffered::new(Pieces { bytes: &bytes[..cut], step: 4, interrupt: false });
        let mut got = 0;
        let end = loop {
            match stream.next(frame) {
                Ok(Some(v)) => {
                    assert_eq!(v, values[got]);
                    got += 1;
                }
                other => break other,
            }
        };
        let whole = if cut >= 5 { 5 } else { 0 };
        match end {
            Ok(None) => assert_eq!(cut, whole, "cut at {cut}"),
            // Its bytes counted from the stream's first, and how many
            // short where the length was there to say.
            Err(e) => {
                assert_eq!(e.offset(), Some(cut), "cut at {cut}");
                let short = match cut - whole {
                    1 => 1,
                    _ if cut < 5 => 5 - cut,
                    _ => 17 - cut,
                };
                match e.kind() {
                    ErrorKind::Eof { expected: parso::error::Expected::More { count, .. }, .. } => assert_eq!(*count, short, "cut at {cut}"),
                    _ => panic!("cut at {cut}: {e}"),
                }
            }
            Ok(Some(_)) => unreachable!("the loop ran past every value"),
        }
        assert_eq!(got, (cut >= 5) as usize);
    }
}

#[test]
fn an_error_is_the_formats_and_the_bytes_stay() {
    let mut bytes = frames(&[2]).1;
    bytes.extend([0, 3, 1, 0xFF, 1, 0, 0]);
    let mut stream = Buffered::new(&bytes[..]);
    assert_eq!(stream.next(frame).unwrap().unwrap().len(), 2);
    let e = stream.next(frame).unwrap_err();
    // At its byte in the stream, past the frame before it.
    assert_eq!((e.offset(), e.to_string()), (Some(7), "syntax error at byte 7: expected a byte of a frame, found 0xFF".to_string()));
    assert_eq!(stream.bytes(), &bytes[4..]);
    // By hand: pass the bad frame and go on.
    stream.consume(5);
    assert_eq!(stream.next(frame).unwrap(), Some(vec![]));
    let (_, left) = stream.into_parts();
    assert!(left.is_empty());
}

#[test]
fn a_failing_source_is_its_error() {
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::ErrorKind::ConnectionReset.into())
        }
    }
    let mut stream = Buffered::new(Broken);
    let e = stream.next(frame).unwrap_err();
    assert!(matches!(e.kind(), ErrorKind::Io { kind: io::ErrorKind::ConnectionReset, .. }), "{e}");
}

#[test]
fn a_value_past_the_limit_is_refused_and_not_read_for() {
    // A length that says more than the limit: refused once it is read,
    // the source not asked for the rest.
    let (_, bytes) = frames(&[3, 600, 3]);
    let mut stream = Buffered::new(Pieces { bytes: &bytes, step: 1, interrupt: false }).with_max_message(100);
    assert_eq!(stream.next(frame).unwrap(), Some(vec![0, 1, 2]));
    let e = stream.next(frame).unwrap_err();
    assert!(matches!(e.kind(), ErrorKind::Limit { what: "bytes in a message", limit: 100 }), "{e}");
    assert_eq!(e.offset(), Some(5));
    assert_eq!(stream.bytes(), &bytes[5..7]);
    // A value whose length no header says: refused when its bytes reach the limit.
    fn line(bytes: &[u8]) -> Result<Prefix<usize>, Error> {
        Ok(match bytes.iter().position(|&b| b == b'\n') {
            Some(end) => Prefix::Value(end, end + 1),
            None => Prefix::Needed(bytes.len() + 1),
        })
    }
    let mut text = b"short\n".to_vec();
    text.extend([b'x'; 5000]);
    let mut stream = Buffered::new(Pieces { bytes: &text, step: 7, interrupt: false }).with_max_message(1000);
    assert_eq!(stream.next(line).unwrap(), Some(5));
    let e = stream.next(line).unwrap_err();
    assert!(matches!(e.kind(), ErrorKind::Limit { limit: 1000, .. }), "{e}");
    assert!(stream.bytes().len() <= 1000);
}
