//! The derives against the same types through `ciborium`: a struct is
//! a map of its fields by name, as `serde` has it, an enum a variant's
//! name and what it holds, and each crate reads what the other wrote.

use parso_cbor::{canonical, read, read_canonical, write, write_canonical, Cbor, Read, ReadCbor, Write, WriteCbor};
use proptest::prelude::*;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::collections::BTreeMap;

fn cases() -> u32 {
    std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(4096)
}

fn theirs_written<T: Serialize>(value: &T) -> Vec<u8> {
    let mut out = Vec::new();
    ciborium::into_writer(value, &mut out).expect("writes");
    out
}

fn theirs_read<T: DeserializeOwned>(input: &[u8]) -> Option<T> {
    ciborium::from_reader(input).ok()
}

#[derive(Debug, Clone, PartialEq, ReadCbor, WriteCbor, Serialize, Deserialize)]
struct Point {
    x: i32,
    y: i32,
}

#[derive(Debug, Clone, PartialEq, ReadCbor, WriteCbor, Serialize, Deserialize)]
enum Shape {
    Empty,
    Dot(Point),
    Line(Point, Point),
    Rect { at: Point, w: u32, #[serde(skip_serializing_if = "Option::is_none")] h: Option<u32> },
    Nested(Box<Shape>),
}

#[derive(Debug, Clone, PartialEq, ReadCbor, WriteCbor, Serialize, Deserialize)]
#[parso(rename_all = "camelCase")]
#[serde(rename_all = "camelCase")]
struct Record {
    record_id: u64,
    #[parso(name = "title")]
    #[serde(rename = "title")]
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    score: Option<f64>,
    tags: Vec<String>,
    shapes: Vec<Shape>,
    by_name: BTreeMap<String, Point>,
    pair: (u8, bool),
    r#type: i8,
}

fn point() -> impl Strategy<Value = Point> {
    (any::<i32>(), any::<i32>()).prop_map(|(x, y)| Point { x, y })
}

fn shape() -> impl Strategy<Value = Shape> {
    let leaf = prop_oneof![
        Just(Shape::Empty),
        point().prop_map(Shape::Dot),
        (point(), point()).prop_map(|(a, b)| Shape::Line(a, b)),
        (point(), any::<u32>(), proptest::option::of(any::<u32>())).prop_map(|(at, w, h)| Shape::Rect { at, w, h }),
    ];
    leaf.prop_recursive(4, 8, 1, |inner| inner.prop_map(|s| Shape::Nested(Box::new(s))))
}

fn record() -> impl Strategy<Value = Record> {
    (
        any::<u64>(),
        ".{0,40}",
        proptest::option::of(any::<f64>().prop_filter("NaN", |f| !f.is_nan())),
        proptest::collection::vec(".{0,8}", 0..6),
        proptest::collection::vec(shape(), 0..6),
        proptest::collection::btree_map(".{0,6}", point(), 0..6),
        any::<(u8, bool)>(),
        any::<i8>(),
    )
        .prop_map(|(record_id, name, score, tags, shapes, by_name, pair, r#type)| Record {
            record_id,
            name,
            score,
            tags,
            shapes,
            by_name,
            pair,
            r#type,
        })
}

/// `bytes` with each map and array that says a count below 24 made
/// one that says none, where `open` says so: a count in the first byte
/// is the only one these records have outside their strings, whose
/// lengths `skip` passes over.
fn opened(bytes: &[u8], open: &mut impl Iterator<Item = bool>) -> Vec<u8> {
    fn item(bytes: &[u8], at: &mut usize, open: &mut impl Iterator<Item = bool>, out: &mut Vec<u8>) {
        let first = bytes[*at];
        let argument = usize::from(first & 0x1F);
        *at += 1;
        match first >> 5 {
            4 | 5 if argument < 24 => {
                let opened = open.next().expect("endless");
                out.push(if opened { first | 0x1F } else { first });
                for _ in 0..if first >> 5 == 5 { 2 * argument } else { argument } {
                    item(bytes, at, open, out);
                }
                out.extend(opened.then_some(0xFF));
            }
            major => {
                // A scalar or a string: its header, and a string's bytes.
                let wide = match argument {
                    0..=23 => 0,
                    24 => 1,
                    25 => 2,
                    26 => 4,
                    _ => 8,
                };
                let header = &bytes[*at - 1..*at + wide];
                let length = match (major, wide) {
                    (2 | 3, 0) => argument,
                    (2 | 3, _) => header[1..].iter().fold(0usize, |n, &b| n << 8 | usize::from(b)),
                    _ => 0,
                };
                out.extend_from_slice(&bytes[*at - 1..*at + wide + length]);
                *at += wide + length;
            }
        }
    }
    let (mut at, mut out) = (0, Vec::new());
    item(bytes, &mut at, open, &mut out);
    assert_eq!(at, bytes.len());
    out
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    #[test]
    fn a_struct_is_the_map_ciborium_writes(rec in record(), open in proptest::collection::vec(any::<bool>(), 1..30)) {
        // The same pairs, ours in the order of their keys' bytes (RFC 8949
        // §4.2.1), sorted at expansion, `ciborium`'s in the fields' order;
        // made deterministic, the same bytes.
        let ours = write(&rec).expect("writes");
        let theirs = theirs_written(&rec);
        prop_assert_eq!(&canonical(&ours).expect("one item"), &canonical(&theirs).expect("one item"));
        prop_assert_eq!(&write_canonical(&rec).expect("writes"), &canonical(&theirs).expect("one item"));
        prop_assert_eq!(&read::<Record>(&ours).expect("reads"), &rec);
        prop_assert_eq!(&read::<Record>(&theirs).expect("reads"), &rec);
        prop_assert_eq!(&theirs_read::<Record>(&ours).expect("reads"), &rec);
        // With maps and arrays that say no count it is the same record,
        // but for a tuple and a variant, which say theirs.
        let loose = opened(&ours, &mut open.iter().copied().cycle());
        match read::<Record>(&loose) {
            Ok(read) => {
                prop_assert_eq!(&read, &rec);
                prop_assert_eq!(&theirs_read::<Record>(&loose).expect("reads"), &rec);
            }
            Err(e) => prop_assert!(e.to_string().contains("that says its count"), "{e}"),
        }
    }

    #[test]
    fn a_shape_is_what_ciborium_writes(shape in shape()) {
        // A shape holds no map whose order is its own: written, it is
        // deterministic already, `ciborium`'s bytes so made.
        let ours = write(&shape).expect("writes");
        prop_assert_eq!(&ours, &canonical(&theirs_written(&shape)).expect("one item"));
        prop_assert_eq!(&read_canonical::<Shape>(&ours).expect("reads"), &shape);
        prop_assert_eq!(&read::<Shape>(&ours).expect("reads"), &shape);
        prop_assert_eq!(&theirs_read::<Shape>(&ours).expect("reads"), &shape);
    }

    /// Cut anywhere or hit anywhere, a record is read or refused and
    /// nothing else; what is read is what `ciborium` reads.
    #[test]
    fn a_damaged_record_is_read_or_refused(rec in record(), at in any::<prop::sample::Index>(), byte in any::<u8>()) {
        let mut bytes = write(&rec).expect("writes");
        let at = at.index(bytes.len());
        prop_assert!(read::<Record>(&bytes[..at]).is_err());
        // A text key's head made a byte string's of the same length is a
        // key of another type, which RFC 8949 tells apart and a struct
        // skips; serde's field names take it as the text, so `ciborium`
        // reads the field. Only there may the two differ.
        let text_to_bytes = bytes[at] & 0xe0 == 0x60 && byte == bytes[at] - 0x20;
        bytes[at] = byte;
        if text_to_bytes {
            return Ok(());
        }
        if read::<Record>(&bytes).is_ok() {
            prop_assert!(parso_cbor::grammar::cbor::parse(&bytes).is_ok(), "a record read out of what the grammar refuses: {:02x?}", bytes);
        }
        if let (Ok(ours), Some(theirs)) = (read::<Record>(&bytes), theirs_read::<Record>(&bytes)) {
            prop_assert_eq!(format!("{ours:?}"), format!("{theirs:?}"));
        }
    }
}

fn refusal<'i, T: Read<'i, Cbor> + std::fmt::Debug>(bytes: &'i [u8]) -> String {
    read::<T>(bytes).unwrap_err().to_string()
}

#[test]
fn fields_absent_unknown_and_twice() {
    #[derive(Debug, PartialEq, ReadCbor, WriteCbor, Serialize)]
    struct Loose<'a> {
        #[parso(alias = "identifier")]
        #[parso(alias = "ID")]
        id: u32,
        name: &'a str,
        #[parso(default)]
        count: u8,
        #[parso(default = Three::default())]
        level: u8,
        #[serde(skip_serializing_if = "Option::is_none")]
        note: Option<&'a str>,
    }
    struct Three;
    impl Three {
        fn default() -> u8 {
            3
        }
    }
    #[derive(Serialize)]
    struct Sent<'a> {
        extra: Vec<(u8, &'a str)>,
        identifier: u32,
        name: &'a str,
    }
    let bytes = theirs_written(&Sent { extra: vec![(1, "skipped")], identifier: 7, name: "n" });
    let got: Loose<'_> = read(&bytes).unwrap();
    assert_eq!(got, Loose { id: 7, name: "n", count: 0, level: 3, note: None });
    // What is written is the field's own name, and borrowed back.
    let back = write(&got).unwrap();
    assert_eq!(back, theirs_written(&got));
    assert_eq!(read::<Loose<'_>>(&back).unwrap(), got);
    // By place: a short array leaves the rest absent; a long one is
    // skipped; and so with no count.
    assert_eq!(read::<Loose<'_>>(&[0x82, 7, 0x61, b'n']).unwrap(), got);
    assert_eq!(read::<Loose<'_>>(&[0x9f, 7, 0x61, b'n', 0xff]).unwrap(), got);
    let long = Loose { id: 7, name: "n", count: 1, level: 2, note: None };
    assert_eq!(read::<Loose<'_>>(&[0x86, 7, 0x61, b'n', 1, 2, 0xf6, 0x81, 0xf5]).unwrap(), long);
    assert_eq!(read::<Loose<'_>>(&[0x9f, 7, 0x61, b'n', 1, 2, 0xf6, 0x9f, 0xf5, 0xff, 0xff]).unwrap(), long);
    // A tag before the record or a field's value is passed over.
    assert_eq!(read::<Loose<'_>>(&[0xc1, 0xa2, 0x62, b'i', b'd', 0xc2, 7, 0x64, b'n', b'a', b'm', b'e', 0x61, b'n']).unwrap(), got);
    assert_eq!(refusal::<Loose<'_>>(&[0xa1, 0x62, b'i', b'd', 7]), "missing field `name` at byte 0");
    assert_eq!(refusal::<Loose<'_>>(&[0xbf, 0x62, b'i', b'd', 7, 0xff]), "missing field `name` at byte 0");
    assert_eq!(refusal::<Loose<'_>>(&[0x81, 7]), "missing field `name` at byte 0");
    assert_eq!(
        refusal::<Loose<'_>>(&[0xa2, 0x62, b'i', b'd', 7, 0x62, b'I', b'D', 8]),
        "field `id` given twice at byte 5"
    );
    // A key that is no string names no field, and is skipped with its
    // value as an unknown name is: an integer, an array, a tagged one.
    assert_eq!(refusal::<Loose<'_>>(&[0xa1, 1, 2]), "missing field `id` at byte 0");
    assert_eq!(
        read::<Loose<'_>>(&[0xa4, 0x62, b'i', b'd', 7, 1, 2, 0x82, 1, 2, 0xc1, 0x80, 0x64, b'n', b'a', b'm', b'e', 0x61, b'n']).unwrap(),
        Loose { id: 7, name: "n", count: 0, level: 3, note: None }
    );
    // A key in chunks is refused: it may be a field's name.
    assert_eq!(refusal::<Loose<'_>>(&[0xa1, 0x7f, 0x61, b'i', 0xff, 7]), "expected a key that says its length, found a string at byte 1");
    assert_eq!(refusal::<Loose<'_>>(&[0x07]), "expected a map or an array, found an integer at byte 0");

    #[derive(Debug, PartialEq, ReadCbor)]
    #[parso(deny_unknown)]
    struct Strict {
        a: u8,
    }
    assert_eq!(read::<Strict>(&[0xa1, 0x61, b'a', 1]).unwrap(), Strict { a: 1 });
    assert_eq!(read::<Strict>(&[0x9f, 1, 0xff]).unwrap(), Strict { a: 1 });
    assert_eq!(
        refusal::<Strict>(&[0xa2, 0x61, b'a', 1, 0x61, b'b', 2]),
        "unknown field `b`, perhaps `a` at byte 4"
    );
    assert_eq!(
        refusal::<Strict>(&[0xa2, 0x61, b'a', 1, 5, 2]),
        "unknown field `5` at byte 4"
    );
    assert_eq!(refusal::<Strict>(&[0x82, 1, 2]), "expected an array of 1 for `Strict`, found a longer one at byte 2");
    assert_eq!(refusal::<Strict>(&[0x9f, 1, 2, 0xff]), "expected an array of 1 for `Strict`, found a longer one at byte 2");
}

#[test]
fn under_array_a_struct_is_its_fields_in_order() {
    #[derive(Debug, PartialEq, ReadCbor, WriteCbor)]
    #[parso(array)]
    struct Placed<'a> {
        id: u32,
        name: &'a str,
        at: Point,
    }
    let placed = Placed { id: 7, name: "n", at: Point { x: 1, y: -2 } };
    let bytes = write(&placed).unwrap();
    // What `serde` writes for the tuple of them.
    assert_eq!(bytes, theirs_written(&(7u32, "n", Point { x: 1, y: -2 })));
    assert_eq!(read::<Placed<'_>>(&bytes).unwrap(), placed);
    // And it is read from a map by name all the same.
    assert_eq!(read::<Placed<'_>>(b"\xa3\x62at\x82\x01\x21\x64name\x61n\x62id\x07").unwrap(), placed);
}

#[test]
fn variants_by_their_names() {
    assert_eq!(read::<Shape>(b"\x65Empty").unwrap(), Shape::Empty);
    assert_eq!(refusal::<Shape>(b"\x64Oval"), "unknown variant `Oval` at byte 0");
    assert_eq!(
        refusal::<Shape>(b"\x63Dot"),
        "expected a map of `Shape::Dot`'s name to its value, found its name alone at byte 0"
    );
    assert_eq!(
        refusal::<Shape>(b"\xa1\x65Empty\xf6"),
        "expected `Shape::Empty`'s name alone, found a map of its name to a value at byte 0"
    );
    assert_eq!(
        refusal::<Shape>(b"\xa2\x65Empty\xf6\x65Empty\xf6"),
        "expected a map of one pair, a variant, found one of 2 at byte 0"
    );
    assert_eq!(
        refusal::<Shape>(b"\xbf\x63Dot\x82\x01\x02\xff"),
        "expected a map of one pair, a variant, that says its count, found one that does not at byte 0"
    );
    assert_eq!(refusal::<Shape>(&[0x01]), "unknown variant `1` at byte 0");
    // A tuple variant is an array of its length.
    let line = write(&Shape::Line(Point { x: 1, y: 2 }, Point { x: 3, y: 4 })).unwrap();
    assert_eq!(line, b"\xa1\x64Line\x82\xa2\x61x\x01\x61y\x02\xa2\x61x\x03\x61y\x04");
    assert_eq!(
        refusal::<Shape>(b"\xa1\x64Line\x81\x82\x01\x02"),
        "expected an array of 2, found one of 1 at byte 6"
    );

    #[derive(Debug, PartialEq, ReadCbor, WriteCbor, Serialize, Deserialize)]
    #[parso(rename_all = "lowercase")]
    #[serde(rename_all = "lowercase")]
    enum Event {
        PageView,
        #[parso(name = "click")]
        #[serde(rename = "click")]
        ButtonPress { id: u8 },
    }
    for event in [Event::PageView, Event::ButtonPress { id: 9 }] {
        let bytes = write(&event).unwrap();
        assert_eq!(bytes, theirs_written(&event));
        assert_eq!(read::<Event>(&bytes).unwrap(), event);
    }
    assert_eq!(write(&Event::ButtonPress { id: 9 }).unwrap(), b"\xa1\x65click\xa1\x62id\x09");
}

/// A type with parameters of its own derives both.
#[test]
fn a_generic_type_derives() {
    #[derive(Debug, PartialEq, ReadCbor, WriteCbor)]
    struct Page<'a, T: Write<Cbor> + Read<'a, Cbor>> {
        title: &'a str,
        items: Vec<T>,
    }
    let page = Page { title: "t", items: vec![Point { x: 1, y: 2 }] };
    let bytes = write(&page).unwrap();
    assert_eq!(read::<Page<'_, Point>>(&bytes).unwrap(), page);
}

/// A type that derives `WriteCbor` alone may carry the attributes its
/// read twin takes; they were not registered and it did not compile.
#[test]
fn write_alone_takes_the_read_attributes() {
    #[derive(WriteCbor)]
    #[parso(deny_unknown)]
    struct OnlyWritten {
        #[parso(default)]
        #[parso(alias = "n")]
        name: String,
    }
    #[derive(Debug, PartialEq, ReadCbor)]
    struct Back {
        name: String,
    }
    let bytes = write(&OnlyWritten { name: "a".into() }).unwrap();
    assert_eq!(read::<Back>(&bytes).unwrap(), Back { name: "a".into() });
}

/// A COSE-style header: integer keys beside text ones, in the order of
/// their encodings' bytes, fixed at expansion: `1`, `4`, `24` (`18 18`),
/// `-1` (`20`), `"b"`, `"zz"`.
#[derive(Debug, PartialEq, ReadCbor, WriteCbor)]
struct Header {
    zz: i32,
    #[cbor(key = -1)]
    crv: u8,
    b: u8,
    #[cbor(key = 24)]
    big: u8,
    #[cbor(key = 4)]
    kid: Option<String>,
    #[cbor(key = 1)]
    alg: i8,
}

#[derive(Debug, PartialEq, ReadCbor, WriteCbor)]
#[parso(tag = "t")]
enum Msg {
    Ping { id: u8 },
    Data { zz: u8, a: u8 },
}

#[derive(Debug, PartialEq, ReadCbor, WriteCbor)]
struct Inner {
    a: u8,
}

#[derive(Debug, PartialEq, ReadCbor, WriteCbor)]
struct Outer {
    z: u8,
    #[parso(flatten)]
    inner: Inner,
}

#[test]
fn a_struct_s_keys_are_in_the_order_of_their_bytes() {
    let h = Header { zz: -2, crv: 1, b: 2, big: 3, kid: Some("k".into()), alg: -7 };
    let bytes = write(&h).unwrap();
    assert_eq!(bytes, b"\xa6\x01\x26\x04\x61k\x18\x18\x03\x20\x01\x61b\x02\x62zz\x21");
    assert_eq!(read_canonical::<Header>(&bytes).unwrap(), h);
    // A `None` left out keeps the rest in order.
    let h = Header { kid: None, ..h };
    assert_eq!(write(&h).unwrap(), b"\xa5\x01\x26\x18\x18\x03\x20\x01\x61b\x02\x62zz\x21");
    // The internal tag's key among the fields'.
    for (m, bytes) in [
        (Msg::Ping { id: 1 }, &b"\xa2\x61t\x64Ping\x62id\x01"[..]),
        (Msg::Data { zz: 1, a: 2 }, b"\xa3\x61a\x02\x61t\x64Data\x62zz\x01"),
    ] {
        assert_eq!(write(&m).unwrap(), bytes);
        assert_eq!(read_canonical::<Msg>(bytes).unwrap(), m);
    }
    // A flattened struct's keys after the struct's own: deterministic by
    // `write_canonical` alone.
    let o = Outer { z: 1, inner: Inner { a: 2 } };
    assert_eq!(write(&o).unwrap(), b"\xa2\x61z\x01\x61a\x02");
    assert_eq!(write_canonical(&o).unwrap(), b"\xa2\x61a\x02\x61z\x01");
    assert!(read_canonical::<Outer>(&write(&o).unwrap()).is_err());
    assert_eq!(read_canonical::<Outer>(&write_canonical(&o).unwrap()).unwrap(), o);
}

/// The internal tag in chunks, `(_ "A")`, as CBOR may write text: read
/// as the variant it names, as any `String` is.
#[test]
fn an_internal_tag_in_chunks_is_read() {
    let bytes = b"\xa2\x61t\x7f\x62Pi\x62ng\xff\x62id\x01";
    assert_eq!(read::<Msg>(bytes).unwrap(), Msg::Ping { id: 1 });
}
