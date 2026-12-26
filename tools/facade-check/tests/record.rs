//! One record of every shape the shared derive takes, written and read
//! in MessagePack, CBOR and BSON against each format's serde crate: the
//! same bytes (CBOR's made deterministic), each side reading what the
//! other wrote, and a record damaged anywhere read or refused as the
//! serde crate reads or refuses it.

use parso::cbor::{canonical, read_canonical, write_canonical};
use proptest::prelude::*;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

fn cases() -> u32 {
    std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(4096)
}

/// The three byte formats' derives, and serde's.
macro_rules! maps {
    ($($item:item)*) => {$(
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[derive(parso::msgpack::ReadMsgpack, parso::msgpack::WriteMsgpack)]
        #[derive(parso::cbor::ReadCbor, parso::cbor::WriteCbor)]
        #[derive(parso::bson::ReadBson, parso::bson::WriteBson)]
        $item
    )*};
}

maps! {
    struct Point {
        x: i32,
        y: i32,
    }

    enum Shape {
        Empty,
        Dot(Point),
        Line(Point, Point),
        Rect { at: Point, w: u32, #[serde(skip_serializing_if = "Option::is_none")] h: Option<u32> },
        Nested(Box<Shape>),
    }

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
}

/// The same shapes with `Point` written by position, as MessagePack's
/// `rmp_serde::to_vec` writes a struct. `array` on the enum is refused
/// (an enum has no fields of its own to write in order — the record
/// derive alone wrote each struct variant's fields as an array under
/// it, where JSON ignored the key), so a variant's fields are a map's.
mod compact {
    use super::*;

    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[derive(parso::msgpack::ReadMsgpack, parso::msgpack::WriteMsgpack)]
    #[parso(array)]
    pub struct Point {
        pub x: i32,
        pub y: i32,
    }

    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[derive(parso::msgpack::ReadMsgpack, parso::msgpack::WriteMsgpack)]
    pub enum Shape {
        Empty,
        Dot(Point),
        Line(Point, Point),
        Rect { at: Point, w: u32, h: Option<u32> },
    }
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

/// A record; its id may be past what BSON holds and its keys may hold a
/// NUL, which BSON's names cannot.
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

fn compacted(shape: &Shape) -> Option<compact::Shape> {
    let p = |p: &Point| compact::Point { x: p.x, y: p.y };
    Some(match shape {
        Shape::Empty => compact::Shape::Empty,
        Shape::Dot(a) => compact::Shape::Dot(p(a)),
        Shape::Line(a, b) => compact::Shape::Line(p(a), p(b)),
        Shape::Rect { at, w, h } => compact::Shape::Rect { at: p(at), w: *w, h: *h },
        Shape::Nested(_) => return None,
    })
}

fn ciborium_written<T: Serialize>(value: &T) -> Vec<u8> {
    let mut out = Vec::new();
    ciborium::into_writer(value, &mut out).expect("writes");
    out
}

fn ciborium_read<T: DeserializeOwned>(input: &[u8]) -> Option<T> {
    ciborium::from_reader(input).ok()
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

/// `$bytes` cut at `$at` is refused, and hit there with `$byte` is read
/// or refused, a record read only out of what the grammar takes and
/// read as the serde crate reads it.
macro_rules! damaged {
    ($fmt:ident, $bytes:expr, $at:expr, $byte:expr, $theirs:expr) => {{
        let mut bytes: Vec<u8> = $bytes;
        let at = $at.index(bytes.len());
        prop_assert!(parso::$fmt::read::<Record>(&bytes[..at]).is_err(), "a record read out of a cut");
        bytes[at] = $byte;
        if let Ok(ours) = parso::$fmt::read::<Record>(&bytes) {
            prop_assert!(parso::$fmt::grammar::$fmt::parse(&bytes).is_ok(), "a record read out of what the grammar refuses: {:02x?}", bytes);
            if let Some(theirs) = $theirs(&bytes) {
                prop_assert_eq!(format!("{ours:?}"), format!("{theirs:?}"));
            }
        }
    }};
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    #[test]
    fn a_record_is_what_each_serde_crate_writes(rec in record(), open in proptest::collection::vec(any::<bool>(), 1..30)) {
        // MessagePack: a struct as a map is `to_vec_named`'s bytes.
        let ours = parso::msgpack::write(&rec).expect("writes");
        prop_assert_eq!(&ours, &rmp_serde::to_vec_named(&rec).expect("writes"));
        prop_assert_eq!(&parso::msgpack::read::<Record>(&ours).expect("reads"), &rec);
        prop_assert_eq!(&rmp_serde::from_slice::<Record>(&ours).expect("reads"), &rec);
        // By position, as `rmp-serde` writes by default: refused, a struct
        // read from an array only under `array` (the review's pb-B1;
        // `a_shape_is_what_each_serde_crate_writes` below holds the
        // other side, `compact::Shape`'s fields a map's and its
        // `Point` positional, which `rmp-serde` reads).
        let placed = rmp_serde::to_vec(&rec).expect("writes");
        prop_assert!(parso::msgpack::read::<Record>(&placed).is_err());

        // CBOR: the same pairs, ours in the order of their keys' bytes (RFC
        // 8949 §4.2.1), sorted at expansion, `ciborium`'s in the fields'
        // order; made deterministic, the same bytes.
        let ours = parso::cbor::write(&rec).expect("writes");
        let theirs = ciborium_written(&rec);
        prop_assert_eq!(&canonical(&ours).expect("one item"), &canonical(&theirs).expect("one item"));
        prop_assert_eq!(&write_canonical(&rec).expect("writes"), &canonical(&theirs).expect("one item"));
        prop_assert_eq!(&parso::cbor::read::<Record>(&ours).expect("reads"), &rec);
        prop_assert_eq!(&parso::cbor::read::<Record>(&theirs).expect("reads"), &rec);
        prop_assert_eq!(&ciborium_read::<Record>(&ours).expect("reads"), &rec);
        // With maps and arrays that say no count it is the same record,
        // but for a tuple and a variant, which say theirs.
        let loose = opened(&ours, &mut open.iter().copied().cycle());
        match parso::cbor::read::<Record>(&loose) {
            Ok(read) => {
                prop_assert_eq!(&read, &rec);
                prop_assert_eq!(&ciborium_read::<Record>(&loose).expect("reads"), &rec);
            }
            Err(e) => prop_assert!(e.to_string().contains("that says its count"), "{e}"),
        }

        // BSON: the document `bson` writes, or refused where it refuses (an
        // id past `i64`, a NUL in a name).
        let ours = parso::bson::write(&rec);
        let theirs = bson::serialize_to_vec(&rec);
        prop_assert_eq!(ours.as_ref().ok(), theirs.as_ref().ok());
        if let Ok(ours) = ours {
            prop_assert_eq!(&parso::bson::read::<Record>(&ours).expect("reads"), &rec);
            prop_assert_eq!(&bson::deserialize_from_slice::<Record>(&ours).expect("reads"), &rec);
        }
    }

    #[test]
    fn a_shape_is_what_each_serde_crate_writes(shape in shape()) {
        // CBOR: a shape holds no map whose order is its own: written, it
        // is deterministic already, `ciborium`'s bytes so made.
        let ours = parso::cbor::write(&shape).expect("writes");
        prop_assert_eq!(&ours, &canonical(&ciborium_written(&shape)).expect("one item"));
        prop_assert_eq!(&read_canonical::<Shape>(&ours).expect("reads"), &shape);
        prop_assert_eq!(&parso::cbor::read::<Shape>(&ours).expect("reads"), &shape);
        prop_assert_eq!(&ciborium_read::<Shape>(&ours).expect("reads"), &shape);
        // MessagePack: each variant's fields are a map's and `Point`,
        // under `array`, is positional — `rmp-serde` reads it back. Before,
        // `array` on the enum wrote the struct variant's fields as an
        // array too, matching `rmp_serde::to_vec` byte for byte, and read
        // its named form; the key is refused on an enum now, so a
        // variant's fields are always a map's.
        let Some(shape) = compacted(&shape) else { return Ok(()) };
        let ours = parso::msgpack::write(&shape).expect("writes");
        prop_assert_eq!(&parso::msgpack::read::<compact::Shape>(&ours).expect("reads"), &shape);
        prop_assert_eq!(&rmp_serde::from_slice::<compact::Shape>(&ours).expect("reads"), &shape);
    }

    /// Cut anywhere or hit anywhere, a record is read or refused and
    /// nothing else; what is read is what the serde crate reads.
    #[test]
    fn a_damaged_record_is_read_or_refused(rec in record(), at in any::<prop::sample::Index>(), byte in any::<u8>()) {
        damaged!(msgpack, parso::msgpack::write(&rec).expect("writes"), at, byte, |b: &[u8]| rmp_serde::from_slice::<Record>(b).ok());
        // A text key's head made a byte string's of the same length is a
        // key of another type, which RFC 8949 tells apart and a struct
        // skips; serde's field names take it as the text, so `ciborium`
        // reads the field. Only there may the two differ.
        let bytes = parso::cbor::write(&rec).expect("writes");
        let hit = at.index(bytes.len());
        let text_to_bytes = bytes[hit] & 0xe0 == 0x60 && byte == bytes[hit] - 0x20;
        damaged!(cbor, bytes, at, byte, |b: &[u8]| if text_to_bytes { None } else { ciborium_read::<Record>(b) });
        if let Ok(bytes) = parso::bson::write(&rec) {
            damaged!(bson, bytes, at, byte, |b: &[u8]| bson::deserialize_from_slice::<Record>(b).ok());
        }
    }
}
