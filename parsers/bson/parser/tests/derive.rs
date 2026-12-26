//! What BSON's derive reads, refuses and writes, byte for byte; a record
//! of every shape against the `bson` crate is parso-facade-check's
//! tests/record.rs.

use parso_bson::{read, write, Bson, Read, ReadBson, Value, WriteBson};
use serde::{Deserialize, Serialize};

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

    // As an element a struct is read from an array only under `array`;
    // before, any array held its fields by place, a short one leaving
    // the rest absent and a long one passed over (the review's pb-B1).
    #[derive(Debug, PartialEq, ReadBson)]
    struct Holder<'a> {
        #[parso(name = "in")]
        held: Loose<'a>,
    }
    let short = doc(&[("in", Value::Array(vec![seven.clone(), n.clone()]))]);
    assert_eq!(refusal::<Holder<'_>>(&short), "at `in`: expected a map, found an array (byte 4)");
    let long = doc(&[("in", Value::Array(vec![seven.clone(), n.clone(), Value::Int32(1), Value::Int32(2), Value::Null, Value::Array(vec![])]))]);
    assert_eq!(refusal::<Holder<'_>>(&long), "at `in`: expected a map, found an array (byte 4)");
    assert_eq!(
        refusal::<Holder<'_>>(&doc(&[("in", Value::Array(vec![seven]))])),
        "at `in`: expected a map, found an array (byte 4)"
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
    // And it is read from a document by name all the same, its `at` the
    // document a `Point` is written as.
    let named = doc(&[(
        "placed",
        Value::Document(vec![
            ("at".into(), Value::Document(vec![("x".into(), Value::Int32(1)), ("y".into(), Value::Int32(-2))])),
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
        "at `shape`: unknown variant `Oval` of `Shape`, expected `Empty`, `Dot` or `Line` (byte 4)"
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


/// `Option<Option<T>>` tells a field left out, `None`, from a null,
/// `Some(None)`, both ways; `required` makes a left-out `Option` an
/// error — before, a null was read as `None`.
#[test]
fn a_null_is_some_none_and_a_field_left_out_none() {
    #[derive(Debug, PartialEq, ReadBson, WriteBson)]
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
    #[derive(Debug, PartialEq, ReadBson, WriteBson)]
    struct Without {
        name: Option<String>,
    }
    let bytes = write(&Without { name: None }).unwrap();
    assert!(read::<Patch>(&bytes).unwrap_err().to_string().contains("age"));
}

/// A sequence of `u8` is a byte string by its type (the wire break):
/// every spelling — `Vec<u8>`, `&[u8]`, `Cow<[u8]>`, `[u8; N]`, an
/// `Option` of one, and a derived field of one with no `bytes` key,
/// which is gone — is binary of the generic subtype, and reads back.
/// Before, only the key made one, every bare spelling an array of
/// integers.
#[test]
fn a_sequence_of_bytes_is_a_byte_string_by_its_type() {
    use parso_bson::Binary;
    use std::borrow::Cow;
    #[derive(Debug, PartialEq, ReadBson, WriteBson)]
    struct Blob<'a> {
        raw: &'a [u8],
        more: Vec<u8>,
        held: Cow<'a, [u8]>,
        three: [u8; 3],
        maybe: Option<Vec<u8>>,
    }
    let bin = |bytes: &'static [u8]| Value::Binary(Binary { subtype: 0, bytes: Cow::Borrowed(bytes) });
    let blob = Blob { raw: &[1, 2, 3], more: vec![4, 5], held: Cow::Borrowed(&[6]), three: [7, 8, 9], maybe: Some(vec![10]) };
    // What a document of binary elements is, written the same by the
    // `Value` of them.
    let bytes = write(&blob).unwrap();
    assert_eq!(
        bytes,
        doc(&[
            ("raw", bin(&[1, 2, 3])),
            ("more", bin(&[4, 5])),
            ("held", bin(&[6])),
            ("three", bin(&[7, 8, 9])),
            ("maybe", bin(&[10])),
        ])
    );
    assert_eq!(read::<Blob<'_>>(&bytes).unwrap(), blob);
    // A `None` is left out of a document, and a null element of one
    // reads back `None`.
    let without = Blob { maybe: None, ..blob };
    let bytes = write(&without).unwrap();
    assert_eq!(bytes, doc(&[("raw", bin(&[1, 2, 3])), ("more", bin(&[4, 5])), ("held", bin(&[6])), ("three", bin(&[7, 8, 9]))]));
    assert_eq!(read::<Blob<'_>>(&bytes).unwrap(), without);
    let nulled = doc(&[("raw", bin(&[1, 2, 3])), ("more", bin(&[4, 5])), ("held", bin(&[6])), ("three", bin(&[7, 8, 9])), ("maybe", Value::Null)]);
    assert_eq!(read::<Blob<'_>>(&nulled).unwrap(), without);
}
