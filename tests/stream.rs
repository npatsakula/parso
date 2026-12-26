//! `stream::Buffered`: values read from a source that gives its bytes in
//! pieces, held to the same values read from the bytes whole.

use parso::stream::{Buffered, Error};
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

/// A value is a length in two bytes and that many bytes, none of them
/// `0xFF`.
fn frame(bytes: &[u8]) -> Result<Option<(Vec<u8>, usize)>, &'static str> {
    let Some(head) = bytes.get(..2) else { return Ok(None) };
    let len = u16::from_be_bytes([head[0], head[1]]) as usize;
    let have = &bytes[2..bytes.len().min(2 + len)];
    if have.contains(&0xFF) {
        return Err("0xFF in a frame");
    }
    Ok((have.len() == len).then(|| (have.to_vec(), 2 + len)))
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
        while let Some(v) = stream.next(frame).unwrap() {
            got.push(v);
        }
        assert!(got == values, "{step} bytes a read");
        assert_eq!(stream.next(frame).unwrap(), None);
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
            Err(Error::Truncated(n)) => assert_eq!(n, cut - whole, "cut at {cut}"),
            other => panic!("cut at {cut}: {other:?}"),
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
    assert!(matches!(stream.next(frame), Err(Error::Read("0xFF in a frame"))));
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
    match stream.next(frame) {
        Err(Error::Io(e)) => assert_eq!(e.kind(), io::ErrorKind::ConnectionReset),
        other => panic!("{other:?}"),
    }
}
