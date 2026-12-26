//! What CBOR's derive reads, refuses and writes, byte for byte; a record
//! of every shape against `ciborium` is parso-facade-check's
//! tests/record.rs.

use parso_cbor::{read, read_canonical, write, write_canonical, Cbor, Read, ReadCbor, WriteCbor};
use serde::{Deserialize, Serialize};

mod common;
use common::*;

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
    // An array is a struct's only under `array` — before, a short one
    // left the rest absent and a long one was skipped, with or without
    // a count (the review's pb-B1).
    assert_eq!(refusal::<Loose<'_>>(&[0x82, 7, 0x61, b'n']), "expected a map, found an array at byte 0");
    assert_eq!(refusal::<Loose<'_>>(&[0x9f, 7, 0x61, b'n', 0xff]), "expected a map, found an array at byte 0");
    assert_eq!(refusal::<Loose<'_>>(&[0x86, 7, 0x61, b'n', 1, 2, 0xf6, 0x81, 0xf5]), "expected a map, found an array at byte 0");
    assert_eq!(refusal::<Loose<'_>>(&[0x9f, 7, 0x61, b'n', 1, 2, 0xf6, 0x9f, 0xf5, 0xff, 0xff]), "expected a map, found an array at byte 0");
    // A tag before the record or a field's value is passed over.
    assert_eq!(read::<Loose<'_>>(&[0xc1, 0xa2, 0x62, b'i', b'd', 0xc2, 7, 0x64, b'n', b'a', b'm', b'e', 0x61, b'n']).unwrap(), got);
    assert_eq!(refusal::<Loose<'_>>(&[0xa1, 0x62, b'i', b'd', 7]), "missing field `name` at byte 0");
    assert_eq!(refusal::<Loose<'_>>(&[0xbf, 0x62, b'i', b'd', 7, 0xff]), "missing field `name` at byte 0");
    assert_eq!(refusal::<Loose<'_>>(&[0x81, 7]), "expected a map, found an array at byte 0");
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
    assert_eq!(
        refusal::<Strict>(&[0xa2, 0x61, b'a', 1, 0x61, b'b', 2]),
        "unknown field `b`, perhaps `a` at byte 4"
    );
    assert_eq!(
        refusal::<Strict>(&[0xa2, 0x61, b'a', 1, 5, 2]),
        "unknown field `5` at byte 4"
    );
    assert_eq!(refusal::<Strict>(&[0x9f, 1, 0xff]), "expected a map, found an array at byte 0");
    assert_eq!(refusal::<Strict>(&[0x82, 1, 2]), "expected a map, found an array at byte 0");
    assert_eq!(refusal::<Strict>(&[0x9f, 1, 2, 0xff]), "expected a map, found an array at byte 0");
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
    // And it is read from a map by name all the same, its `at` the map
    // a `Point` is written as.
    assert_eq!(read::<Placed<'_>>(b"\xa3\x62at\xa2\x61x\x01\x61y\x21\x64name\x61n\x62id\x07").unwrap(), placed);
}

#[test]
fn variants_by_their_names() {
    assert_eq!(read::<Shape>(b"\x65Empty").unwrap(), Shape::Empty);
    assert_eq!(refusal::<Shape>(b"\x64Oval"), "unknown variant `Oval` of `Shape`, expected `Empty`, `Dot` or `Line` at byte 0");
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
    assert_eq!(refusal::<Shape>(&[0x01]), "unknown variant `1` of `Shape`, expected `Empty`, `Dot` or `Line` at byte 0");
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

#[derive(ReadCbor, WriteCbor, Debug, PartialEq)]
#[parso(tag = "v")]
enum Versioned {
    #[cbor(index = 1)]
    V1 { text: String },
}

/// Under `tag`, a variant's `index` is its tag's value.
#[test]
fn an_index_is_the_tag_under_tag() {
    let one = Versioned::V1 { text: "t".into() };
    let bytes = write(&one).unwrap();
    assert_eq!(&bytes[..4], [0xa2, 0x61, b'v', 0x01]);
    assert_eq!(read::<Versioned>(&bytes).unwrap(), one);
}

/// A `u128` past what CBOR holds is said as itself; it was said as
/// `i128::MAX`.
#[test]
fn a_u128_too_large_is_said_as_itself() {
    assert_eq!(write(&u128::MAX).unwrap_err().to_string(), format!("{} is outside what a CBOR integer holds, -2^64 to 2^64 - 1", u128::MAX));
    assert_eq!(read::<u128>(&write(&(u64::MAX as u128)).unwrap()).unwrap(), u64::MAX as u128);
}

/// `Option<Option<T>>` tells a field left out, `None`, from a null,
/// `Some(None)`, both ways; `required` makes a left-out `Option` an
/// error — before, a null was read as `None`.
#[test]
fn a_null_is_some_none_and_a_field_left_out_none() {
    #[derive(Debug, PartialEq, ReadCbor, WriteCbor)]
    struct Patch {
        name: Option<Option<String>>,
        #[parso(required)]
        age: Option<u8>,
    }
    for name in [None, Some(None), Some(Some("a".to_string()))] {
        let patch = Patch { name, age: None };
        let bytes = write(&patch).unwrap();
        assert_eq!(read::<Patch>(&bytes).unwrap(), patch);
    }
    #[derive(Debug, PartialEq, ReadCbor, WriteCbor)]
    struct Without {
        name: Option<String>,
    }
    let bytes = write(&Without { name: None }).unwrap();
    assert!(read::<Patch>(&bytes).unwrap_err().to_string().contains("age"));
}

/// An adjacently tagged enum is written with its two keys in canonical
/// order, and read back by the canonical reader (the review's j10).
#[test]
fn an_adjacently_tagged_enum_is_canonical() {
    #[derive(Debug, PartialEq, ReadCbor, WriteCbor)]
    #[parso(tag = "type", content = "c")]
    enum Msg {
        Ping,
        Count(u32),
    }
    for m in [Msg::Ping, Msg::Count(7)] {
        assert_eq!(read_canonical::<Msg>(&write_canonical(&m).unwrap()).unwrap(), m);
        assert_eq!(read::<Msg>(&write(&m).unwrap()).unwrap(), m);
    }
}

/// A sequence of `u8` is a byte string by its type (the wire break):
/// every spelling — `Vec<u8>`, `Cow<'_, [u8]>`, `[u8; N]`, `&[u8]`, a
/// `Box<[u8]>`, an `Option` of one, and a derived field of one with no
/// `bytes` key, which is gone — writes `43 01 02 03`, the byte string
/// of the bytes `[1, 2, 3]`, and reads it back, whole or in chunks.
/// Before, only the key made one, every bare spelling an array of
/// integers.
#[test]
fn a_sequence_of_bytes_is_a_byte_string_by_its_type() {
    use std::borrow::Cow;
    let whole: &[u8] = &[0x43, 0x01, 0x02, 0x03];
    assert_eq!(write(&vec![1u8, 2, 3]).unwrap(), whole);
    assert_eq!(write(&Cow::<[u8]>::Borrowed(&[1u8, 2, 3])).unwrap(), whole);
    assert_eq!(write(&[1u8, 2, 3]).unwrap(), whole);
    assert_eq!(write(&&[1u8, 2, 3][..]).unwrap(), whole);
    assert_eq!(write(&Box::<[u8]>::from(&[1u8, 2, 3][..])).unwrap(), whole);
    assert_eq!(write(&Some(vec![1u8, 2, 3])).unwrap(), whole);
    assert_eq!(write(&Option::<Vec<u8>>::None).unwrap(), b"\xf6");
    assert_eq!(read::<Vec<u8>>(whole).unwrap(), vec![1, 2, 3]);
    assert_eq!(read::<Cow<'_, [u8]>>(whole).unwrap(), Cow::Borrowed(&[1u8, 2, 3][..]));
    assert_eq!(read::<[u8; 3]>(whole).unwrap(), [1, 2, 3]);
    assert_eq!(read::<&[u8]>(whole).unwrap(), &[1u8, 2, 3][..]);
    assert_eq!(read::<Box<[u8]>>(whole).unwrap(), Box::<[u8]>::from(&[1u8, 2, 3][..]));
    assert_eq!(read::<Option<Vec<u8>>>(whole).unwrap(), Some(vec![1, 2, 3]));
    assert_eq!(read::<Option<Vec<u8>>>(b"\xf6").unwrap(), None);
    // The same bytes in chunks: `[_ 1, 2, 3]`, joined by what reads
    // whole bytes, borrowed only by a `Cow`.
    let chunks: &[u8] = &[0x5f, 0x41, 0x01, 0x42, 0x02, 0x03, 0xff];
    assert_eq!(read::<Vec<u8>>(chunks).unwrap(), vec![1, 2, 3]);
    assert_eq!(read::<Cow<'_, [u8]>>(chunks).unwrap(), Cow::<[u8]>::Owned(vec![1, 2, 3]));
    assert!(read::<&[u8]>(chunks).unwrap_err().to_string().contains("in chunks"));
    // An array of integers is no longer one, and the `bytes` key is no
    // longer said: the type says it.
    assert_eq!(refusal::<Vec<u8>>(&[0x83, 0x01, 0x02, 0x03]), "expected bytes, found an array at byte 0");

    #[derive(Debug, PartialEq, ReadCbor, WriteCbor)]
    struct Blob<'a> {
        raw: &'a [u8],
        more: Vec<u8>,
        held: Cow<'a, [u8]>,
        three: [u8; 3],
        maybe: Option<Vec<u8>>,
    }
    let blob = Blob { raw: &[1, 2, 3], more: vec![4, 5], held: Cow::Borrowed(&[6]), three: [7, 8, 9], maybe: Some(vec![10]) };
    // The keys in CBOR's deterministic order: `raw`, three bytes,
    // before the four of `held` and `more`, before the five.
    let bytes = write(&blob).unwrap();
    assert_eq!(
        bytes,
        [
            0xa5, 0x63, b'r', b'a', b'w', 0x43, 0x01, 0x02, 0x03,
            0x64, b'h', b'e', b'l', b'd', 0x41, 0x06,
            0x64, b'm', b'o', b'r', b'e', 0x42, 0x04, 0x05,
            0x65, b'm', b'a', b'y', b'b', b'e', 0x41, 0x0a,
            0x65, b't', b'h', b'r', b'e', b'e', 0x43, 0x07, 0x08, 0x09,
        ]
    );
    assert_eq!(read::<Blob<'_>>(&bytes).unwrap(), blob);
    let without = Blob { maybe: None, ..blob };
    let bytes = write(&without).unwrap();
    assert_eq!(bytes[0], 0xa4);
    assert_eq!(read::<Blob<'_>>(&bytes).unwrap(), without);
}
