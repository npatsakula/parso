//! A value read off the front of a buffer: what a stream of values is
//! read by. The bytes may be more than the value or less.

use parso_msgpack::{read, read_prefix, write};

type Value = (u32, String, Vec<i64>);

fn sample() -> Value {
    (7, "seven".to_string(), vec![1, -2, 300, i64::MIN])
}

#[test]
fn an_input_cut_short_is_no_value_yet_and_no_error() {
    let bytes = write(&sample()).unwrap();
    for cut in 0..bytes.len() {
        assert_eq!(read_prefix::<Value>(&bytes[..cut]).unwrap().value(), None, "cut at {cut} of {}", bytes.len());
    }
    assert_eq!(read_prefix::<Value>(&bytes).unwrap().value(), Some((sample(), bytes.len())));
}

#[test]
fn what_follows_a_value_is_left_where_it_is() {
    let one = write(&sample()).unwrap();
    // Two values and half of a third: the first, the second, and none yet.
    let mut stream = one.repeat(2);
    stream.extend(&one[..one.len() / 2]);
    let (first, took) = read_prefix::<Value>(&stream).unwrap().value().expect("a whole value");
    assert_eq!((first, took), (sample(), one.len()));
    let (second, took) = read_prefix::<Value>(&stream[one.len()..]).unwrap().value().expect("a whole value");
    assert_eq!((second, took), (sample(), one.len()));
    assert_eq!(read_prefix::<Value>(&stream[2 * one.len()..]).unwrap().value(), None);
    // Whatever byte comes after, a value that is whole is read.
    for after in 0..=255u8 {
        let mut bytes = one.clone();
        bytes.push(after);
        assert_eq!(read_prefix::<Value>(&bytes).unwrap().value(), Some((sample(), one.len())), "followed by {after:#04x}");
        assert!(read::<Value>(&bytes).is_err());
    }
}

#[test]
fn what_is_wrong_with_the_bytes_there_is_an_error_and_not_a_wait() {
    // A whole value of the wrong kind, with nothing after it.
    let bytes = write(&300u16).unwrap();
    assert!(read_prefix::<u8>(&bytes).is_err());
    // A byte that begins no value.
    assert!(read_prefix::<Value>(&[0xc1]).is_err());
    // A wrong value inside one that is cut: said when it is met.
    let bytes = write(&(300u16, "later".to_string())).unwrap();
    assert!(read_prefix::<(u8, String)>(&bytes[..bytes.len() - 2]).is_err());
}

#[test]
fn a_stream_of_values_a_byte_at_a_time() {
    use parso_msgpack::Buffered;
    struct Slow<'a>(&'a [u8]);
    impl std::io::Read for Slow<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.0.len().min(1).min(buf.len());
            buf[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }
    let one = write(&sample()).unwrap();
    let bytes = one.repeat(50);
    let mut stream = Buffered::new(Slow(&bytes));
    let mut count = 0;
    while let Some(value) = stream.next(|bytes| read_prefix::<Value>(bytes)).unwrap() {
        assert_eq!(value, sample());
        count += 1;
    }
    assert_eq!(count, 50);
    // Cut inside the last: the values before it, then truncated.
    let mut stream = Buffered::new(Slow(&bytes[..bytes.len() - 1]));
    for _ in 0..49 {
        assert_eq!(stream.next(|bytes| read_prefix::<Value>(bytes)).unwrap(), Some(sample()));
    }
    let e = stream.next(|bytes| read_prefix::<Value>(bytes)).unwrap_err();
    assert!(matches!(e.kind(), parso_msgpack::ErrorKind::Eof { .. }), "{e}");
    assert_eq!(e.offset(), Some(bytes.len() - 1));
}
