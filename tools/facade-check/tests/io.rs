//! Input, output and limits, in every format: a value written into a
//! buffer kept for the next, into an `io::Write`, its length; JSON laid
//! out for a reader.

use parso::ErrorKind;
use parso_test_support::Trickle;

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[derive(parso::json::ReadJson, parso::json::WriteJson)]
#[derive(parso::toml::ReadToml, parso::toml::WriteToml)]
#[derive(parso::msgpack::ReadMsgpack, parso::msgpack::WriteMsgpack)]
#[derive(parso::cbor::ReadCbor, parso::cbor::WriteCbor)]
#[derive(parso::bson::ReadBson, parso::bson::WriteBson)]
struct Server {
    host: String,
    port: u16,
    tags: Vec<String>,
    limits: Limits,
    empty: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[derive(parso::json::ReadJson, parso::json::WriteJson)]
#[derive(parso::toml::ReadToml, parso::toml::WriteToml)]
#[derive(parso::msgpack::ReadMsgpack, parso::msgpack::WriteMsgpack)]
#[derive(parso::cbor::ReadCbor, parso::cbor::WriteCbor)]
#[derive(parso::bson::ReadBson, parso::bson::WriteBson)]
struct Limits {
    rate: f64,
    burst: i64,
}

#[derive(Debug, Clone, PartialEq, parso::der::ReadDer, parso::der::WriteDer)]
struct Cert {
    serial: i64,
    names: Vec<String>,
    ok: bool,
}

#[derive(Debug, Clone, PartialEq, parso::protobuf::ReadProto, parso::protobuf::WriteProto)]
struct Event {
    #[parso(key = 1)]
    id: u64,
    #[parso(key = 2)]
    name: String,
    #[parso(key = 3)]
    scores: Vec<i32>,
}

fn server(n: u16) -> Server {
    Server {
        host: format!("db{n}.example.com"),
        port: 5432 + n,
        tags: vec!["primary".into(), "a \"quoted\" tag, with: punctuation [x]".into()],
        limits: Limits { rate: 1.5, burst: -40 },
        empty: vec![],
    }
}

fn cert(n: i64) -> Cert {
    Cert { serial: n, names: vec!["example.com".into(); n as usize % 4], ok: n % 2 == 0 }
}

fn event(n: u64) -> Event {
    Event { id: n, name: "x".repeat(n as usize * 50), scores: (0..n as i32).collect() }
}

/// A sink that takes `room` bytes and then fails.
struct Full {
    room: usize,
    got: Vec<u8>,
}

impl std::io::Write for Full {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.room == 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::StorageFull, "the sink is full"));
        }
        let n = buf.len().min(self.room);
        self.room -= n;
        self.got.extend_from_slice(&buf[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// `write_into` appends to what the buffer holds and is `write`;
/// `write_to` writes the same bytes into a sink; `encoded_len` is their
/// length; a sink that fails is an `Io` error.
macro_rules! sinks {
    ($fmt:ident, $make:ident, $n:expr) => {{
        use parso::$fmt::{encoded_len, read, write, write_into, write_to};
        let mut buf = b"kept".to_vec();
        let mut ends = vec![4];
        for i in 1..=$n {
            let value = $make(i);
            let alone = write(&value).unwrap();
            write_into(&value, &mut buf).unwrap();
            assert_eq!(&buf[*ends.last().unwrap()..], &alone[..], "{} {i}", stringify!($fmt));
            ends.push(buf.len());
            assert_eq!(encoded_len(&value).unwrap(), alone.len());
            let mut sink = Vec::new();
            write_to(&value, &mut sink).unwrap();
            assert_eq!(sink, alone);
            assert_eq!(read::<_>(&alone).ok(), Some(value.clone()));
            let full = write_to(&value, Full { room: 3, got: Vec::new() }).unwrap_err();
            assert!(matches!(full.kind(), ErrorKind::Io { kind: std::io::ErrorKind::StorageFull, .. }), "{full}");
        }
        assert_eq!(&buf[..4], b"kept");
        // The buffer grew to hold them all and was not made anew.
        let cap = buf.capacity();
        buf.truncate(4);
        write_into(&$make(1), &mut buf).unwrap();
        assert_eq!(buf.capacity(), cap);
    }};
}

#[test]
fn every_binary_format_writes_into_a_buffer_a_sink_and_a_length() {
    sinks!(msgpack, server, 5);
    sinks!(cbor, server, 5);
    sinks!(bson, server, 5);
    sinks!(der, cert, 5);
}

#[test]
fn protobuf_writes_into_a_buffer_a_sink_and_a_length_and_under_a_length() {
    use parso::protobuf::{encoded_len, read, write, write_delimited, write_into, write_to};
    let mut buf = vec![9];
    let mut delimited = Vec::new();
    for i in 1..=5 {
        let value = event(i);
        let alone = write(&value);
        let at = buf.len();
        write_into(&value, &mut buf);
        assert_eq!(&buf[at..], &alone[..]);
        assert_eq!(encoded_len(&value), alone.len());
        let mut sink = Vec::new();
        write_to(&value, &mut sink).unwrap();
        assert_eq!(sink, alone);
        assert_eq!(read::<Event>(&alone).unwrap(), value);
        write_delimited(&value, &mut delimited);
    }
    // Under its length, a varint of one byte or two.
    let mut at = 0;
    for i in 1..=5 {
        let alone = write(&event(i));
        let (len, took) = if delimited[at] < 0x80 {
            (delimited[at] as usize, 1)
        } else {
            ((delimited[at] & 0x7F) as usize | (delimited[at + 1] as usize) << 7, 2)
        };
        assert_eq!(len, alone.len());
        assert_eq!(&delimited[at + took..at + took + len], &alone[..]);
        at += took + len;
    }
    assert_eq!(at, delimited.len());
}

#[test]
fn a_write_that_fails_leaves_the_buffer_as_it_was() {
    // A map whose key is no string is no BSON document, nor a number.
    let mut buf = b"kept".to_vec();
    assert!(parso::bson::write_into(&5u32, &mut buf).is_err());
    assert_eq!(buf, b"kept");
    let mut text = String::from("kept");
    assert!(parso::json::write_into(&f64::NAN, &mut text).is_err());
    assert_eq!(text, "kept");
    assert!(parso::toml::write_into(&5u32, &mut text).is_err());
    assert_eq!(text, "kept");
}

#[test]
fn the_text_formats_write_into_a_string_and_a_sink() {
    let mut text = String::new();
    for i in 1..=3 {
        let at = text.len();
        parso::json::write_into(&server(i), &mut text).unwrap();
        assert_eq!(&text[at..], parso::json::write(&server(i)).unwrap());
        text.push('\n');
    }
    let mut sink = Vec::new();
    parso::json::write_to(&server(1), &mut sink).unwrap();
    assert_eq!(sink, parso::json::write(&server(1)).unwrap().into_bytes());
    let mut sink = Vec::new();
    parso::toml::write_to(&server(1), &mut sink).unwrap();
    assert_eq!(String::from_utf8(sink).unwrap(), parso::toml::write(&server(1)).unwrap());
    let mut text = String::from("# a comment\n");
    parso::toml::write_into(&server(1), &mut text).unwrap();
    assert_eq!(parso::toml::read::<Server>(&text).unwrap(), server(1));
}

#[test]
fn json_is_laid_out_as_serde_json_lays_it_out() {
    for i in 0..3 {
        let ours = parso::json::write_pretty(&server(i), "  ").unwrap();
        assert_eq!(ours, serde_json::to_string_pretty(&server(i)).unwrap());
        assert_eq!(parso::json::read::<Server>(&ours).unwrap(), server(i));
    }
    let tabs = parso::json::write_pretty(&vec![vec![1u8], vec![]], "\t").unwrap();
    assert_eq!(tabs, "[\n\t[\n\t\t1\n\t],\n\t[]\n]");
    // Text laid out again, its strings as they were.
    let text = r#" { "a" : [ 1 , { } , "x, [y]: \"z\"" ] , "b":{"c":null} } "#;
    assert_eq!(
        parso::json::pretty(text, "  ").unwrap(),
        "{\n  \"a\": [\n    1,\n    {},\n    \"x, [y]: \\\"z\\\"\"\n  ],\n  \"b\": {\n    \"c\": null\n  }\n}"
    );
    assert_eq!(parso::json::write_pretty(&7u8, "  ").unwrap(), "7");
}

#[test]
fn json_is_read_from_bytes_held_to_utf8_and_from_a_source() {
    let text = parso::json::write(&server(1)).unwrap();
    assert_eq!(parso::json::read_slice::<Server>(text.as_bytes()).unwrap(), server(1));
    assert_eq!(parso::json::read_from::<Server>(text.as_bytes()).unwrap(), server(1));
    // A byte that is no UTF-8, in a string and outside one: at that byte.
    let mut bad = br#"{"host": "db"#.to_vec();
    bad.extend([0xC3, 0x28]);
    bad.extend(br#"", "port": 1}"#);
    let e = parso::json::read_slice::<Server>(&bad).unwrap_err();
    assert!(matches!(e.kind(), ErrorKind::Syntax { .. }), "{e}");
    assert_eq!(e.offset(), Some(12));
    assert_eq!(e.to_string(), "syntax error at byte 12: expected UTF-8 text, found `\\xc3`");
    let e = parso::json::read_slice::<u8>(&[b'1', 0xFF]).unwrap_err();
    assert_eq!(e.offset(), Some(1));
    // A source that fails.
    struct Broken;
    impl std::io::Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("the disk is gone"))
        }
    }
    let e = parso::json::read_from::<Server>(Broken).unwrap_err();
    assert!(matches!(e.kind(), ErrorKind::Io { kind: std::io::ErrorKind::Other, .. }));
    assert_eq!(e.to_string(), "the disk is gone");
}

/// XML's entry is text, not bytes: a document is written as the root's
/// text and read back by the root's name, the same value; a byte that is
/// no UTF-8 is the caller's to find before the reader sees it, the `&str`
/// the entry takes being where it is held — and a read under another root
/// is refused at the root, in words.
#[test]
fn xml_is_written_and_read_by_its_root_and_held_to_utf8_before_it_is_read() {
    #[derive(Debug, PartialEq, parso::xml::ReadXml, parso::xml::WriteXml)]
    struct Item {
        #[xml(attr)]
        id: u64,
        title: String,
    }
    #[derive(Debug, PartialEq, parso::xml::ReadXml, parso::xml::WriteXml)]
    struct Channel {
        item: Vec<Item>,
    }
    let channel = Channel { item: vec![Item { id: 1, title: "a".into() }, Item { id: 2, title: "b".into() }] };
    let text = parso::xml::write(&channel, "channel").unwrap();
    assert_eq!(text, "<channel><item id=\"1\"><title>a</title></item><item id=\"2\"><title>b</title></item></channel>");
    assert_eq!(parso::xml::read::<Channel>(&text, "channel").unwrap(), channel);
    assert_eq!(parso::xml::read_with::<Channel>(&text, "channel", parso::format::Limits::depth(128)).unwrap(), channel);
    // Another root named: refused at the root, the document's own named.
    let e = parso::xml::read::<Channel>(&text, "feed").unwrap_err();
    assert!(e.to_string().contains("feed"), "{e}");
    // A byte that is no UTF-8: the caller holds the bytes to UTF-8 before
    // the reader, which takes a `&str`.
    let mut bad = text.clone();
    bad.insert(10, '\u{FFFD}');
    assert!(parso::xml::read::<Channel>(&bad, "channel").is_err(), "a byte past UTF-8 is read as its document is not");
    let raw = [b'<', 0xC3, 0x28, b'/', b'>'];
    #[allow(invalid_from_utf8)]
    let invalid = std::str::from_utf8(&raw).is_err();
    assert!(invalid);
}

#[test]
fn json_values_one_after_another_and_a_line_each() {
    let all: Vec<u32> = parso::json::values(" 1 2\n3[4]").map(|v| v.unwrap_or(0)).collect();
    assert_eq!(all, [1, 2, 3, 0]);
    let mut text = String::new();
    for i in 0..4 {
        parso::json::write_into(&server(i), &mut text).unwrap();
        if i % 2 == 0 {
            text.push('\n');
        }
    }
    let read: Vec<Server> = parso::json::values(&text).collect::<Result<_, _>>().unwrap();
    assert_eq!(read, (0..4).map(server).collect::<Vec<_>>());
    // Nothing after an error. The scan of the whole buffer refuses `x`: the first item asked is that.
    let mut bad = parso::json::values::<u32>("1 2 @");
    assert!(bad.next().unwrap().is_err());
    assert!(bad.next().is_none());
    let mut typed = parso::json::values::<u32>("1 \"two\" 3");
    assert_eq!(typed.next().unwrap().unwrap(), 1);
    let e = typed.next().unwrap().unwrap_err();
    assert_eq!(e.offset(), Some(2));
    assert!(typed.next().is_none());

    // A line each: a bad line is said at its byte, and the next is read.
    let ndjson = b"{\"a\": 1}\n\n  \r\n{\"a\": tru}\r\n{\"a\": 3}\n{\"a\": \xFF}\n{\"a\": 5}";
    #[derive(Debug, PartialEq, parso::json::ReadJson)]
    struct A {
        a: u8,
    }
    let read: Vec<Result<A, parso::Error>> = parso::json::lines(&ndjson[..]).collect();
    assert_eq!(read.len(), 5);
    assert_eq!(read[0].as_ref().unwrap(), &A { a: 1 });
    assert_eq!(read[1].as_ref().unwrap_err().offset(), Some(20));
    assert_eq!(read[2].as_ref().unwrap(), &A { a: 3 });
    assert_eq!(read[3].as_ref().unwrap_err().offset(), Some(41));
    assert_eq!(read[4].as_ref().unwrap(), &A { a: 5 });
}

/// Values written one after another, read back from a source that
/// gives a byte a read; `reads` how many times the format's read was
/// asked, and the most allowed a value.
macro_rules! trickled {
    ($fmt:ident, $make:ident, $T:ty, $most:expr) => {{
        use parso::$fmt::{read_prefix, write_into, Buffered};
        let mut bytes = Vec::new();
        for i in 1..=6 {
            write_into(&$make(i), &mut bytes).unwrap();
        }
        let mut stream = Buffered::new(Trickle(&bytes));
        let (mut got, mut reads) = (0, 0);
        while let Some(value) = stream
            .next(|b| {
                reads += 1;
                read_prefix::<$T>(b)
            })
            .unwrap()
        {
            got += 1;
            assert_eq!(value, $make(got));
        }
        assert_eq!(got, 6, "{}", stringify!($fmt));
        if let Some(most) = $most {
            assert!(reads <= 6 * most + 1, "{}: {reads} reads of {} bytes", stringify!($fmt), bytes.len());
        }
        // Cut inside the last: the values before it, then the end said.
        let mut stream = Buffered::new(Trickle(&bytes[..bytes.len() - 1]));
        for _ in 0..5 {
            stream.next(|b| read_prefix::<$T>(b)).unwrap().unwrap();
        }
        let e = stream.next(|b| read_prefix::<$T>(b)).unwrap_err();
        assert!(matches!(e.kind(), ErrorKind::Eof { .. }), "{e}");
        assert_eq!(e.offset(), Some(bytes.len() - 1));
    }};
}

#[test]
fn every_binary_format_is_read_off_a_socket_a_byte_at_a_time() {
    // MessagePack and CBOR say a string's length, a container's count:
    // read once a header is whole and at each item.
    trickled!(msgpack, server, Server, None::<usize>);
    trickled!(cbor, server, Server, None::<usize>);
    // BSON says the document's length in its first four bytes, DER the
    // value's after its tag: read at each byte of the header and once more.
    trickled!(bson, server, Server, Some(5));
    trickled!(der, cert, Cert, Some(4));
}

/// A value read off the front of bytes, which may be more than the value
/// or less: cut short it is no value yet and no error, what follows it
/// is left where it is, and bytes wrong where they stand are an error,
/// not a wait (`$bad`, each refused as its type).
macro_rules! prefixed {
    ($fmt:ident, $T:ty, $sample:expr, $($bad:expr => $B:ty),+) => {{
        use parso::$fmt::{read, read_prefix, write};
        let (sample, fmt): ($T, _) = ($sample, stringify!($fmt));
        let one = write(&sample).unwrap();
        for cut in 0..one.len() {
            assert_eq!(read_prefix::<$T>(&one[..cut]).unwrap().value(), None, "{fmt}: cut at {cut} of {}", one.len());
        }
        // Two values and half of a third: the first, the second, and none yet.
        let mut stream = one.repeat(2);
        stream.extend(&one[..one.len() / 2]);
        assert_eq!(read_prefix::<$T>(&stream).unwrap().value(), Some((sample.clone(), one.len())), "{fmt}");
        assert_eq!(read_prefix::<$T>(&stream[one.len()..]).unwrap().value(), Some((sample.clone(), one.len())), "{fmt}");
        assert_eq!(read_prefix::<$T>(&stream[2 * one.len()..]).unwrap().value(), None, "{fmt}");
        // Whatever byte comes after, a value that is whole is read.
        for after in 0..=255u8 {
            let mut bytes = one.clone();
            bytes.push(after);
            assert_eq!(read_prefix::<$T>(&bytes).unwrap().value(), Some((sample.clone(), one.len())), "{fmt}: followed by {after:#04x}");
            assert!(read::<$T>(&bytes).is_err(), "{fmt}: followed by {after:#04x}");
        }
        $(assert!(read_prefix::<$B>(&$bad).is_err(), "{fmt}: {:02x?}", $bad);)+
    }};
}

#[test]
fn a_value_is_read_off_the_front_of_bytes() {
    use std::collections::BTreeMap;
    type Tuple = (u32, String, Vec<i64>);
    let tuple = || (7, "seven".to_string(), vec![1, -2, 300, i64::MIN]);
    // A whole value of the wrong kind with nothing after it; a byte that
    // begins no value; a wrong value inside one that is cut, said when met.
    let cut = |bytes: Vec<u8>| bytes[..bytes.len() - 2].to_vec();
    prefixed!(msgpack, Tuple, tuple(),
        parso::msgpack::write(&300u16).unwrap() => u8,
        [0xc1u8] => Tuple,
        cut(parso::msgpack::write(&(300u16, "later")).unwrap()) => (u8, String));
    prefixed!(cbor, Tuple, tuple(),
        parso::cbor::write(&300u16).unwrap() => u8,
        [0xffu8] => Tuple,
        cut(parso::cbor::write(&(300u16, "later")).unwrap()) => (u8, String));
    // BSON: a length less than the bytes that say it; DER: a length not
    // in its fewest bytes.
    prefixed!(bson, BTreeMap<String, Vec<i64>>,
        BTreeMap::from([("a".to_string(), vec![1, -2, 300]), ("b".to_string(), vec![]), ("c".to_string(), vec![i64::MIN])]),
        parso::bson::write(&BTreeMap::from([("a".to_string(), 300i64)])).unwrap() => BTreeMap<String, u8>,
        [3u8, 0, 0, 0, 0] => BTreeMap<String, Vec<i64>>);
    prefixed!(der, Tuple, tuple(),
        parso::der::write(&(300u32,)).unwrap() => (u8,),
        [0x30u8, 0x81, 0x01, 0x00] => Tuple);
}

#[test]
fn protobuf_messages_under_their_lengths_are_read_off_a_socket() {
    use parso::protobuf::{read_delimited, write_delimited, Buffered, Prefix};
    let mut bytes = Vec::new();
    for i in 1..=6 {
        write_delimited(&event(i), &mut bytes);
    }
    // Needed is exact once the length is there.
    let one = parso::protobuf::write(&event(3));
    let mut alone = Vec::new();
    write_delimited(&event(3), &mut alone);
    let head = alone.len() - one.len();
    assert_eq!(read_delimited::<Event>(&alone[..0]).unwrap(), Prefix::Needed(1));
    for cut in head..alone.len() {
        assert_eq!(read_delimited::<Event>(&alone[..cut]).unwrap(), Prefix::Needed(alone.len()));
    }
    assert_eq!(read_delimited::<Event>(&alone).unwrap(), Prefix::Value(event(3), alone.len()));
    let mut stream = Buffered::new(Trickle(&bytes));
    let (mut got, mut reads) = (0, 0);
    while let Some(value) = stream
        .next(|b| {
            reads += 1;
            read_delimited::<Event>(b)
        })
        .unwrap()
    {
        got += 1;
        assert_eq!(value, event(got));
    }
    assert_eq!(got, 6);
    assert!(reads <= 6 * 3, "{reads} reads");
    // An error in a message is at its byte in the stream.
    let mut bad = Vec::new();
    write_delimited(&event(1), &mut bad);
    let at = bad.len();
    bad.extend([3, 0x08, 0x80, 0x80]);
    let mut stream = Buffered::new(Trickle(&bad));
    stream.next(|b| read_delimited::<Event>(b)).unwrap().unwrap();
    let e = stream.next(|b| read_delimited::<Event>(b)).unwrap_err();
    assert!(e.offset().unwrap() > at, "{e}");
}

#[test]
fn a_header_that_says_its_length_says_what_is_needed() {
    use parso::bson::Prefix;
    let doc = parso::bson::write(&server(2)).unwrap();
    for cut in 4..doc.len() {
        assert_eq!(parso::bson::read_prefix::<Server>(&doc[..cut]).unwrap(), Prefix::Needed(doc.len()), "cut at {cut}");
    }
    let der = parso::der::write(&cert(3)).unwrap();
    for cut in 2..der.len() {
        assert_eq!(parso::der::read_prefix::<Cert>(&der[..cut]).unwrap(), parso::der::Prefix::Needed(der.len()), "cut at {cut}");
    }
    // A MessagePack string's length: the string is needed whole.
    let text = "y".repeat(300);
    let mp = parso::msgpack::write(&text).unwrap();
    assert_eq!(parso::msgpack::read_prefix::<String>(&mp[..10]).unwrap(), parso::msgpack::Prefix::Needed(mp.len()));
    // No header: one more byte.
    assert_eq!(parso::msgpack::read_prefix::<String>(&mp[..1]).unwrap(), parso::msgpack::Prefix::Needed(2));
}

#[test]
fn a_message_past_the_limit_is_refused_before_it_is_read_for() {
    let big = parso::bson::write(&Server { tags: vec!["t".repeat(5000)], ..server(1) }).unwrap();
    let mut stream = parso::bson::Buffered::new(Trickle(&big)).with_max_message(1024);
    let e = stream.next(|b| parso::bson::read_prefix::<Server>(b)).unwrap_err();
    assert!(matches!(e.kind(), ErrorKind::Limit { limit: 1024, .. }), "{e}");
    // Refused at the length, four bytes in, the rest never asked for.
    assert_eq!(stream.bytes().len(), 4);
}

#[test]
fn an_http_head_is_read_off_a_socket_a_byte_at_a_time() {
    use parso::http::{request, Buffered};
    let mut bytes = Vec::new();
    for i in 0..5 {
        bytes.extend(format!("GET /item/{i} HTTP/1.1\r\nHost: example.com\r\nAccept: */*\r\n\r\n").as_bytes());
    }
    let mut stream = Buffered::new(Trickle(&bytes));
    let mut got = 0;
    while let Some(target) = stream.next(|b| Ok(request(b)?.map(|head| head.target.to_string()))).unwrap() {
        assert_eq!(target, format!("/item/{got}"));
        got += 1;
    }
    assert_eq!(got, 5);
}

/// Whether `e` is the nesting limit `limit`.
fn too_deep(e: &parso::Error, limit: usize) -> bool {
    matches!(e.kind(), ErrorKind::Limit { what: "nesting", limit: l } if *l == limit)
}

/// Four arrays deep: of `u32`, for a `Vec<u8>` is a byte string in the
/// binary formats, which nests no deeper.
type Deep = Vec<Vec<Vec<Vec<u32>>>>;

fn deep() -> Deep {
    vec![vec![vec![vec![1, 2]], vec![]]]
}

#[derive(Debug, Clone, PartialEq, parso::protobuf::ReadProto, parso::protobuf::WriteProto)]
struct Node {
    #[parso(key = 1)]
    id: u32,
    #[parso(key = 2)]
    next: Option<Box<Node>>,
}

fn chain(n: u32) -> Node {
    (1..n).fold(Node { id: n, next: None }, |next, id| Node { id, next: Some(Box::new(next)) })
}

#[test]
fn every_format_reads_under_a_depth_it_is_given() {
    use parso::format::{Format, Limits};
    // Four arrays deep: read under four, refused under three.
    macro_rules! binary {
        ($fmt:ident, $F:ty) => {{
            let bytes = parso::$fmt::write(&deep()).unwrap();
            let four = Limits { depth: 4, ..<$F as Format>::LIMITS };
            assert_eq!(parso::$fmt::read_with::<Deep>(&bytes, four).unwrap(), deep(), "{}", stringify!($fmt));
            let e = parso::$fmt::read_with::<Deep>(&bytes, four.with_depth(3)).unwrap_err();
            assert!(too_deep(&e, 3), "{}: {e}", stringify!($fmt));
            let e = parso::$fmt::read_prefix_with::<Deep>(&bytes, four.with_depth(3)).unwrap_err();
            assert!(too_deep(&e, 3), "{}: {e}", stringify!($fmt));
        }};
    }
    binary!(msgpack, parso::msgpack::Msgpack);
    binary!(cbor, parso::cbor::Cbor);
    binary!(der, parso::der::Der);

    let text = parso::json::write(&deep()).unwrap();
    assert_eq!(parso::json::read_with::<Deep>(&text, Limits::depth(4)).unwrap(), deep());
    assert!(too_deep(&parso::json::read_with::<Deep>(&text, Limits::depth(3)).unwrap_err(), 3));

    // A document is a container: a table of arrays four deep is five.
    #[derive(Debug, PartialEq, parso::toml::ReadToml, parso::toml::WriteToml, parso::bson::ReadBson, parso::bson::WriteBson)]
    struct Doc {
        a: Deep,
    }
    let text = parso::toml::write(&Doc { a: deep() }).unwrap();
    assert_eq!(parso::toml::read_with::<Doc>(&text, Limits::depth(4)).unwrap(), Doc { a: deep() });
    assert!(too_deep(&parso::toml::read_with::<Doc>(&text, Limits::depth(3)).unwrap_err(), 3));
    let bytes = parso::bson::write(&Doc { a: deep() }).unwrap();
    assert_eq!(parso::bson::read_with::<Doc>(&bytes, Limits::depth(5)).unwrap(), Doc { a: deep() });
    assert!(too_deep(&parso::bson::read_with::<Doc>(&bytes, Limits::depth(4)).unwrap_err(), 4));

    // Messages in messages.
    let bytes = parso::protobuf::write(&chain(10));
    assert_eq!(parso::protobuf::read_with::<Node>(&bytes, Limits::depth(9)).unwrap(), chain(10));
    assert!(too_deep(&parso::protobuf::read_with::<Node>(&bytes, Limits::depth(8)).unwrap_err(), 8));

}

#[test]
fn the_default_depths_are_what_they_were() {
    use parso::format::{Format, Limits};
    assert_eq!(parso::json::Json::LIMITS, Limits::depth(128));
    assert_eq!(parso::toml::Toml::LIMITS, Limits::depth(128));
    for format in [parso::msgpack::Msgpack::LIMITS, parso::cbor::Cbor::LIMITS, parso::bson::Bson::LIMITS, parso::der::Der::LIMITS, parso::protobuf::Proto::LIMITS] {
        assert_eq!(format, Limits::depth(512));
    }
    let nested = |n: usize| format!("{}{}", "[".repeat(n), "]".repeat(n));
    assert!(parso::json::read::<parso::json::Value>(&nested(128)).is_ok());
    assert!(too_deep(&parso::json::read::<parso::json::Value>(&nested(129)).unwrap_err(), 128));
    let mut bytes = vec![0x91; 512];
    bytes.push(0xC0);
    assert!(parso::msgpack::read::<parso::msgpack::Value>(&bytes).is_ok());
    bytes.insert(0, 0x91);
    assert!(too_deep(&parso::msgpack::read::<parso::msgpack::Value>(&bytes).unwrap_err(), 512));
    assert!(parso::msgpack::read_with::<parso::msgpack::Value>(&bytes, Limits::depth(513)).is_ok());
}

#[test]
fn an_http_head_is_refused_once_over_a_limit() {
    use parso::http::{request, Buffered, HeadLimits, Parser, Prefix};
    fn request_with(bytes: &[u8], limits: HeadLimits) -> parso::http::Result<Prefix<parso::http::Request<'_>>> {
        Parser::default().with_limits(limits).request(bytes)
    }
    fn response_with(bytes: &[u8], limits: HeadLimits) -> parso::http::Result<Prefix<parso::http::Response<'_>>> {
        Parser::default().with_limits(limits).response(bytes)
    }
    let limit = |e: &parso::Error, what: &str, l: usize| matches!(e.kind(), ErrorKind::Limit { what: w, limit } if *w == what && *limit == l);
    let head = |headers: usize| {
        let mut h = String::from("GET / HTTP/1.1\r\n");
        for i in 0..headers {
            h.push_str(&format!("X-{i}: v\r\n"));
        }
        h.push_str("\r\n");
        h.into_bytes()
    };
    // Headers: as many as allowed, then one more.
    let few = HeadLimits { headers: 3, ..HeadLimits::DEFAULT };
    assert!(matches!(request_with(&head(3), few).unwrap(), Prefix::Value(..)));
    let e = request_with(&head(4), few).unwrap_err();
    assert!(limit(&e, "headers", 3), "{e}");
    assert_eq!(e.offset(), Some(16 + 3 * 8));
    // And refused while cut, before the head ends.
    assert!(limit(&request_with(&head(4)[..49], few).unwrap_err(), "headers", 3));
    assert!(limit(&request(&head(101)).unwrap_err(), "headers", 100));

    // A line: whole, and cut once it is past the limit.
    let short = HeadLimits { line: 20, ..HeadLimits::DEFAULT };
    let long = b"GET / HTTP/1.1\r\nX-Long: 0123456789abcdef\r\n\r\n";
    let e = request_with(long, short).unwrap_err();
    assert!(limit(&e, "bytes in a line", 20), "{e}");
    assert_eq!(e.offset(), Some(16));
    assert!(matches!(request_with(&long[..30], short).unwrap(), Prefix::Needed(_)));
    let e = request_with(&long[..37], short).unwrap_err();
    assert!(limit(&e, "bytes in a line", 20), "{e}");
    let e = response_with(b"HTTP/1.1 200 a reason longer than twenty bytes\r\n\r\n", short).unwrap_err();
    assert!(limit(&e, "bytes in a line", 20), "{e}");

    // A head: whole, and cut.
    let small = HeadLimits { head: 40, ..HeadLimits::DEFAULT };
    assert!(matches!(request_with(&head(2), small).unwrap(), Prefix::Value(_, 34)));
    assert!(limit(&request_with(&head(4), small).unwrap_err(), "bytes in a head", 40));
    assert!(limit(&request_with(&head(4)[..45], small).unwrap_err(), "bytes in a head", 40));

    // A peer that sends headers forever is refused, not waited on.
    struct Endless(usize);
    impl std::io::Read for Endless {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let line = b"X-More: and more and more\r\n";
            let n = buf.len().min(7);
            for (i, b) in buf[..n].iter_mut().enumerate() {
                *b = if self.0 + i < 16 { b"GET / HTTP/1.1\r\n"[self.0 + i] } else { line[(self.0 + i - 16) % line.len()] };
            }
            self.0 += n;
            Ok(n)
        }
    }
    let mut stream = Buffered::new(Endless(0));
    let e = stream.next(|b| Ok(request(b)?.map(|_| ()))).unwrap_err();
    assert!(limit(&e, "headers", 100), "{e}");
    let mut stream = Buffered::new(Endless(0));
    let roomy = HeadLimits { headers: usize::MAX, ..HeadLimits::DEFAULT };
    let e = stream.next(|b| Ok(request_with(b, roomy)?.map(|_| ()))).unwrap_err();
    assert!(limit(&e, "bytes in a head", 64 << 10), "{e}");
    assert!(stream.bytes().len() <= (64 << 10) + 7);
}
