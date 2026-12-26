//! The derives against the same types through the `bson` crate: a
//! struct is a document of its fields by name, as `serde` has it, an
//! enum a variant's name and what it holds, and each crate reads what
//! the other wrote.

use parso_bson::{read, write, Bson, Read, ReadBson, Value, Write, WriteBson};
use proptest::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

fn cases() -> u32 {
    std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(4096)
}

#[derive(Debug, Clone, PartialEq, ReadBson, WriteBson, Serialize, Deserialize)]
struct Point {
    x: i32,
    y: i32,
}

#[derive(Debug, Clone, PartialEq, ReadBson, WriteBson, Serialize, Deserialize)]
enum Shape {
    Empty,
    Dot(Point),
    Line(Point, Point),
    Rect { at: Point, w: u32, #[serde(skip_serializing_if = "Option::is_none")] h: Option<u32> },
    Nested(Box<Shape>),
}

#[derive(Debug, Clone, PartialEq, ReadBson, WriteBson, Serialize, Deserialize)]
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
        0..=i64::MAX as u64,
        ".{0,40}",
        proptest::option::of(any::<f64>().prop_filter("NaN", |f| !f.is_nan())),
        proptest::collection::vec(".{0,8}", 0..6),
        proptest::collection::vec(shape(), 0..6),
        proptest::collection::btree_map("[a-z é]{0,6}", point(), 0..6),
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

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    #[test]
    fn a_struct_is_the_document_bson_writes(rec in record()) {
        let ours = write(&rec).expect("writes");
        prop_assert_eq!(&ours, &bson::serialize_to_vec(&rec).expect("writes"));
        prop_assert_eq!(&read::<Record>(&ours).expect("reads"), &rec);
        prop_assert_eq!(&bson::deserialize_from_slice::<Record>(&ours).expect("reads"), &rec);
    }

    /// Cut anywhere or hit anywhere, a record is read or refused and
    /// nothing else; what is read is what `bson` reads.
    #[test]
    fn a_damaged_record_is_read_or_refused(rec in record(), at in any::<prop::sample::Index>(), byte in any::<u8>()) {
        let mut bytes = write(&rec).expect("writes");
        let at = at.index(bytes.len());
        prop_assert!(read::<Record>(&bytes[..at]).is_err());
        bytes[at] = byte;
        if read::<Record>(&bytes).is_ok() {
            prop_assert!(parso_bson::grammar::bson::parse(&bytes).is_ok(), "a record read out of what the grammar refuses: {:02x?}", bytes);
        }
        if let (Ok(ours), Ok(theirs)) = (read::<Record>(&bytes), bson::deserialize_from_slice::<Record>(&bytes)) {
            prop_assert_eq!(format!("{ours:?}"), format!("{theirs:?}"));
        }
    }
}

fn refusal<'i, T: Read<'i, Bson> + std::fmt::Debug>(bytes: &'i [u8]) -> String {
    read::<T>(bytes).unwrap_err().to_string()
}

/// A document of these elements.
fn doc(elements: &[(&'static str, Value<'static>)]) -> Vec<u8> {
    write(&Value::Document(elements.iter().map(|(name, value)| ((*name).into(), value.clone())).collect())).unwrap()
}

#[test]
fn fields_absent_unknown_and_twice() {
    #[derive(Debug, PartialEq, ReadBson, WriteBson, Serialize)]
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
    let bytes = bson::serialize_to_vec(&Sent { extra: vec![(1, "skipped")], identifier: 7, name: "n" }).unwrap();
    let got: Loose<'_> = read(&bytes).unwrap();
    assert_eq!(got, Loose { id: 7, name: "n", count: 0, level: 3, note: None });
    // What is written is the field's own name, and borrowed back.
    let back = write(&got).unwrap();
    assert_eq!(back, bson::serialize_to_vec(&got).unwrap());
    assert_eq!(read::<Loose<'_>>(&back).unwrap(), got);

    let (seven, n) = (Value::Int64(7), Value::String("n".into()));
    assert_eq!(refusal::<Loose<'_>>(&doc(&[("id", seven.clone())])), "missing field `name` at byte 0");
    assert_eq!(
        refusal::<Loose<'_>>(&doc(&[("id", seven.clone()), ("ID", seven.clone())])),
        "field `id` given twice at byte 16"
    );
    assert_eq!(refusal::<Loose<'_>>(&[]), "expected a document or an array, found end of input at byte 0");

    #[derive(Debug, PartialEq, ReadBson)]
    #[parso(deny_unknown)]
    struct Strict {
        a: u8,
    }
    assert_eq!(read::<Strict>(&doc(&[("a", Value::Int32(1))])).unwrap(), Strict { a: 1 });
    assert_eq!(
        refusal::<Strict>(&doc(&[("a", Value::Int32(1)), ("b", n.clone())])),
        "unknown field `b`, perhaps `a` at byte 11"
    );

    // As an element a struct is read from an array too, by place: a
    // short one leaves the rest absent and a long one is passed over.
    #[derive(Debug, PartialEq, ReadBson)]
    struct Holder<'a> {
        #[parso(name = "in")]
        held: Loose<'a>,
    }
    let short = doc(&[("in", Value::Array(vec![seven.clone(), n.clone()]))]);
    assert_eq!(read::<Holder<'_>>(&short).unwrap().held, got);
    let long = doc(&[("in", Value::Array(vec![seven.clone(), n.clone(), Value::Int32(1), Value::Int32(2), Value::Null, Value::Array(vec![])]))]);
    assert_eq!(read::<Holder<'_>>(&long).unwrap().held, Loose { id: 7, name: "n", count: 1, level: 2, note: None });
    assert_eq!(
        refusal::<Holder<'_>>(&doc(&[("in", Value::Array(vec![seven]))])),
        "at `in`: missing field `name` (byte 4)"
    );
    assert_eq!(
        refusal::<Holder<'_>>(&doc(&[("in", n)])),
        "at `in`: expected a document or an array, found a string (byte 4)"
    );
}

#[test]
fn under_array_a_struct_is_its_fields_in_order() {
    #[derive(Debug, PartialEq, ReadBson, WriteBson)]
    #[parso(array)]
    struct Placed<'a> {
        id: u32,
        name: &'a str,
        at: Point,
    }
    #[derive(Debug, PartialEq, ReadBson, WriteBson)]
    struct Holder<'a> {
        placed: Placed<'a>,
    }
    #[derive(Serialize)]
    struct Theirs<'a> {
        placed: (u32, &'a str, Point),
    }
    let holder = Holder { placed: Placed { id: 7, name: "n", at: Point { x: 1, y: -2 } } };
    let bytes = write(&holder).unwrap();
    // What `serde` writes for the tuple of them.
    assert_eq!(bytes, bson::serialize_to_vec(&Theirs { placed: (7, "n", Point { x: 1, y: -2 }) }).unwrap());
    assert_eq!(read::<Holder<'_>>(&bytes).unwrap(), holder);
    // And it is read from a document by name all the same.
    let named = doc(&[(
        "placed",
        Value::Document(vec![
            ("at".into(), Value::Array(vec![Value::Int32(1), Value::Int32(-2)])),
            ("name".into(), Value::String("n".into())),
            ("id".into(), Value::Int32(7)),
        ]),
    )]);
    assert_eq!(read::<Holder<'_>>(&named).unwrap(), holder);
    // By itself it is no document.
    assert_eq!(write(&holder.placed).unwrap_err().to_string(), "a document is a struct or a map, and this is an array");
}

#[test]
fn variants_by_their_names() {
    #[derive(Debug, PartialEq, ReadBson, WriteBson, Serialize, Deserialize)]
    struct Has {
        shape: Shape,
    }
    let has = |shape: Value<'static>| doc(&[("shape", shape)]);
    let named = |name: &'static str, held: Value<'static>| has(Value::Document(vec![(name.into(), held)]));
    assert_eq!(read::<Has>(&has(Value::String("Empty".into()))).unwrap(), Has { shape: Shape::Empty });
    assert_eq!(
        refusal::<Has>(&has(Value::String("Oval".into()))),
        "at `shape`: unknown variant `Oval` (byte 4)"
    );
    assert_eq!(
        refusal::<Has>(&has(Value::String("Dot".into()))),
        "at `shape`: expected a map of `Shape::Dot`'s name to its value, found its name alone (byte 4)"
    );
    assert_eq!(
        refusal::<Has>(&named("Empty", Value::Null)),
        "at `shape`: expected `Shape::Empty`'s name alone, found a map of its name to a value (byte 4)"
    );
    assert_eq!(
        refusal::<Has>(&has(Value::Document(vec![]))),
        "at `shape`: expected a document of one element, a variant, found one of none (byte 4)"
    );
    let two = Value::Document(vec![("x".into(), Value::Int32(1)), ("y".into(), Value::Int32(2))]);
    assert_eq!(
        refusal::<Has>(&has(Value::Document(vec![("Dot".into(), two.clone()), ("Dot".into(), two.clone())]))),
        "at `shape`: expected a document of one element, a variant, found one of more (byte 39)"
    );
    assert_eq!(refusal::<Has>(&has(Value::Int32(1))), "at `shape`: expected a string, found an integer (byte 4)");
    // A tuple variant is an array of its length.
    assert_eq!(
        refusal::<Has>(&named("Line", Value::Array(vec![two.clone()]))),
        "at `shape`: expected a document or an array, found the end of a document (byte 47)"
    );
    assert_eq!(
        refusal::<Has>(&named("Line", Value::Array(vec![two.clone(), two.clone(), two.clone()]))),
        "at `shape`: expected an array of 2, found a longer one (byte 69)"
    );
    // An enum by itself is no document, a variant of no fields being a string.
    assert_eq!(write(&Shape::Empty).unwrap_err().to_string(), "a document is a struct or a map, and this is a string");

    #[derive(Debug, PartialEq, ReadBson, WriteBson, Serialize, Deserialize)]
    #[parso(rename_all = "lowercase")]
    #[serde(rename_all = "lowercase")]
    enum Event {
        PageView,
        #[parso(name = "click")]
        #[serde(rename = "click")]
        ButtonPress { id: u8 },
    }
    #[derive(Debug, PartialEq, ReadBson, WriteBson, Serialize, Deserialize)]
    struct Log {
        events: Vec<Event>,
    }
    let log = Log { events: vec![Event::PageView, Event::ButtonPress { id: 9 }] };
    let bytes = write(&log).unwrap();
    assert_eq!(bytes, bson::serialize_to_vec(&log).unwrap());
    assert_eq!(read::<Log>(&bytes).unwrap(), log);
    assert_eq!(bson::deserialize_from_slice::<Log>(&bytes).unwrap(), log);
    // A variant that holds something is a document, and stands by itself.
    let click = write(&Event::ButtonPress { id: 9 }).unwrap();
    assert_eq!(click, bson::serialize_to_vec(&Event::ButtonPress { id: 9 }).unwrap());
    assert_eq!(read::<Event>(&click).unwrap(), Event::ButtonPress { id: 9 });
}

/// A type with parameters of its own derives both.
#[test]
fn a_generic_type_derives() {
    #[derive(Debug, PartialEq, ReadBson, WriteBson)]
    struct Page<'a, T: Write<Bson> + Read<'a, Bson>> {
        title: &'a str,
        items: Vec<T>,
    }
    let page = Page { title: "t", items: vec![Point { x: 1, y: 2 }] };
    let bytes = write(&page).unwrap();
    assert_eq!(read::<Page<'_, Point>>(&bytes).unwrap(), page);
}

/// A type that derives `WriteBson` alone may carry the attributes its
/// read twin takes; they were not registered and it did not compile.
#[test]
fn write_alone_takes_the_read_attributes() {
    #[derive(WriteBson)]
    #[parso(deny_unknown)]
    struct OnlyWritten {
        #[parso(default)]
        #[parso(alias = "n")]
        name: String,
    }
    #[derive(Debug, PartialEq, ReadBson)]
    struct Back {
        name: String,
    }
    let bytes = write(&OnlyWritten { name: "a".into() }).unwrap();
    assert_eq!(read::<Back>(&bytes).unwrap(), Back { name: "a".into() });
}
