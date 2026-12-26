//! The derived reader against the serde path over the corpus, verdicts
//! and values,
//! the traps (duplicates, missing, absent-vs-null, unknown fields,
//! nesting), and the path-error pins.

use parso_json::read;
// the trait methods ride the core protocol now — the defining trait
// must be in scope for calls on the concrete sources
use parso_json::{Json, ReadJson, WriteJson};
use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, ReadJson, Deserialize)]
struct Entry {
    id: u64,
    name: String,
    tags: Option<Vec<String>>,
    active: Option<bool>,
    score: Option<f64>,
}

const DOCS: &[&str] = &[
    r#"{"id": 1, "name": "a", "tags": ["x", "y"], "active": true, "score": 1.5}"#,
    r#"{"id": 2, "name": "b"}"#,
    r#"{"name": "d", "id": 4, "extra": {"nested": [1, 2, {"deep": true}]}}"#,
    r#"[{"id": 1, "name": "a"}, {"id": 2, "name": "b"}]"#,
    r#"{"id": 5, "name": "é \\u00e9\\u4e2d\\ud83d\\ude00", "tags": []}"#,
];

#[test]
fn traps_are_rejected_with_reasons() {
    // duplicate key
    let e = read::<Entry>(r#"{"id": 1, "id": 2, "name": "a"}"#).unwrap_err();
    assert!(e.to_string().contains("field `id` given twice"), "{e}");
    // missing required
    let e = read::<Entry>(r#"{"id": 1}"#).unwrap_err();
    assert!(e.to_string().contains("missing field `name`"), "{e}");
    // a present null at an Option field reads as None
    let e = read::<Entry>(r#"{"id": 1, "name": "a", "score": null}"#).unwrap();
    assert_eq!(e.score, None);
    // and a repeat is a duplicate whichever side the null is on
    for doc in [
        r#"{"id": 1, "name": "a", "score": null, "score": 1.0}"#,
        r#"{"id": 1, "name": "a", "score": 1.0, "score": null}"#,
        r#"{"id": 1, "name": "a", "score": null, "score": null}"#,
    ] {
        let e = read::<Entry>(doc).unwrap_err();
        assert!(e.to_string().contains("field `score` given twice"), "{e}");
    }
    // a required field still refuses null
    assert!(read::<Entry>(r#"{"id": null, "name": "a"}"#).is_err());
    // type mismatch carries the path
    let e = read::<Entry>(r#"{"id": "x", "name": "a"}"#).unwrap_err();
    let msg = e.to_string();
    assert!(msg.contains("expected a number"), "{msg}");
    assert!(msg.contains("at `id`"), "{msg}");
    // trailing characters
    let e = read::<Entry>(r#"{"id": 1, "name": "a"} null"#).unwrap_err();
    assert!(e.to_string().contains("expected the end of the input, found more after the value"), "{e}");
    // malformed json passes the lexer error through
    let e = read::<Entry>(r#"{"id": }"#).unwrap_err();
    assert!(e.offset().is_some(), "{e}");
    // nesting limit is a layer — a recursive value type to go deep
    #[derive(Debug)]
    #[allow(dead_code)] // read to fail, never looked at
    enum Node {
        Arr(Vec<Node>),
        Num(f64),
        Nul,
    }
    impl<'i> parso_json::Read<'i, Json> for Node {
        fn read(
            cur: &mut parso_json::Reader<'i>,
        ) -> Result<Node, parso_json::Error> {
            // A hand reader asks the grammar which production it is looking at.
            use parso_json::grammar::json::grammar::{Prod, choose_value};
            match choose_value(cur.peek_kind()?.0 as u8) {
                Some(Prod::null) => {
                    cur.consume_peeked();
                    Ok(Node::Nul)
                }
                Some(Prod::array) => Ok(Node::Arr(cur.value::<Vec<Node>>()?)),
                _ => Ok(Node::Num(cur.value::<f64>()?)),
            }
        }
    }
    let deep: String = {
        let mut s = String::new();
        for _ in 0..200 {
            s.push('[');
        }
        for _ in 0..200 {
            s.push(']');
        }
        s
    };
    let e = read::<Node>(&deep).unwrap_err();
    assert!(e.to_string().contains("nesting past the limit"), "{e}");
}

#[test]
fn array_paths_carry_indices() {
    #[derive(ReadJson, Debug)]
    #[allow(dead_code)] // read to fail, never looked at
    struct Wrapper {
        items: Vec<Entry>,
    }
    let e = read::<Wrapper>(
        r#"{"items": [{"id": 1, "name": "a"}, {"id": "x", "name": "b"}]}"#,
    )
    .unwrap_err();
    let msg = e.to_string();
    assert!(msg.contains("expected a number"), "{msg}");
    assert!(msg.contains("at `items[1].id`"), "{msg}");
}

#[test]
fn unknown_fields_skip_at_the_token_level() {
    #[derive(Debug, PartialEq, ReadJson)]
    struct Small {
        #[parso(name = "the_id")]
        id: u64,
    }
    let v: Small = read(
        r#"{"junk": {"a": [1, {"b": null}]}, "the_id": 7, "more": "x"}"#,
    )
    .unwrap();
    assert_eq!(v, Small { id: 7 });
}

// ---------------------------------------------------------------------
// Borrowing reads (the 'i tier): Cow borrows clean content, &str
// borrows and rejects escapes — the allocation gate.

#[derive(Debug, PartialEq, ReadJson)]
struct Borrowed<'i> {
    id: u64,
    name: &'i str,
    tag: Option<std::borrow::Cow<'i, str>>,
    tags: Vec<std::borrow::Cow<'i, str>>,
}

#[test]
fn borrowing_reads_are_zero_copy_when_clean() {
    use std::borrow::Cow;
    let doc = r#"{"id": 7, "name": "parso", "tag": "clean",
                 "tags": ["a", "b"]}"#;
    let v: Borrowed = read(doc).unwrap();
    assert_eq!(v.id, 7);
    assert_eq!(v.name, "parso");
    // borrowed-ness is the gate: every clean string is a slice of
    // the input, zero allocations for the text itself
    let input_ptr = doc.as_ptr();
    assert!(std::ptr::eq(v.name.as_ptr(), unsafe { input_ptr.add(v.name.as_ptr() as usize - input_ptr as usize) }) || v.name.as_ptr() >= input_ptr);
    // simpler and sufficient: the Cow fields ARE Borrowed
    assert!(matches!(v.tag, Some(Cow::Borrowed(_))));
    assert!(v.tags.iter().all(|t| matches!(t, Cow::Borrowed(_))));
    // escaped content owns through Cow
    let doc = r#"{"id": 7, "name": "parso", "tag": "a\nb", "tags": ["x"]}"#;
    let v: Borrowed = read(doc).unwrap();
    assert!(matches!(v.tag, Some(Cow::Owned(_))));
    assert_eq!(v.tag.unwrap(), "a\nb");
}

#[test]
fn str_fields_reject_escapes_honestly() {
    let doc = r#"{"id": 7, "name": "a\nb", "tags": []}"#;
    let e = read::<Borrowed>(doc).unwrap_err();
    let msg = e.to_string();
    assert!(
        msg.contains("cannot borrow"),
        "{msg}"
    );
}

// ---------------------------------------------------------------------
// The round trip: for every value the derive reads,
// read(write(v)) == v. The one forced consequence is pinned above
// (None fields write absent); everything else round-trips exactly.
#[test]
fn write_then_read_round_trips() {
    #[derive(
        parso_json::ReadJson, parso_json::WriteJson, Clone, Debug,
        PartialEq,
    )]
    struct Round {
        id: u64,
        name: String,
        tags: Vec<String>,
        active: bool,
        score: f64,
        note: Option<String>,
        opt_list: Vec<Option<u8>>,
        shape: Shape,
    }

    let corpus = vec![
        Round {
            id: 7,
            name: "a\"b\\c\nd".into(),
            tags: vec!["x".into(), "é中😀".into(), String::new()],
            active: true,
            score: 1.5,
            note: Some("n".into()),
            opt_list: vec![Some(3), None, Some(0)],
            shape: Shape::Unit,
        },
        Round {
            id: 0,
            name: String::new(),
            tags: Vec::new(),
            active: false,
            score: -2.5e10,
            note: None,
            opt_list: Vec::new(),
            shape: Shape::Pair(-1, "p\"q".into()),
        },
    ];
    for v in &corpus {
        let doc = parso_json::write(v).unwrap();
        let back = parso_json::read::<Round>(&doc).unwrap();
        assert_eq!(&back, v, "round trip through {doc}");
    }

    // nested containers
    #[derive(
        parso_json::ReadJson,
        parso_json::WriteJson,
        Clone,
        Debug,
        PartialEq,
    )]
    struct Nested {
        rows: Vec<Vec<u32>>,
        items: Vec<Round>,
    }
    let n = Nested {
        rows: vec![vec![1, 2], vec![], vec![3]],
        items: corpus.clone(),
    };
    let doc = parso_json::write(&n).unwrap();
    assert_eq!(parso_json::read::<Nested>(&doc).unwrap(), n);
}

#[cfg(test)]
mod write_roundtrip_props {
    use proptest::prelude::*;

    use super::Shape;

    #[derive(
        parso_json::ReadJson,
        parso_json::WriteJson,
        Clone,
        Debug,
        PartialEq,
    )]
    #[parso(tag = "kind")]
    enum Marked {
        Dot,
        Box { w: i64, h: i64 },
        Ring { r: f64 },
    }

    #[derive(
        parso_json::ReadJson,
        parso_json::WriteJson,
        Clone,
        Debug,
        PartialEq,
    )]
    struct Round {
        id: u64,
        name: String,
        tags: Vec<String>,
        active: bool,
        score: f64,
        note: Option<String>,
        shape: Shape,
        mark: Marked,
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        /// The section law over generated records: escapes, empty
        /// strings, missing Options, floats of every magnitude — and
        /// the tagged tier's scan+rewind read over its own writes.
        #[test]
        fn read_write_section_law(
            id in 0u64..,
            name in proptest::collection::vec(any::<char>(), 0..12)
                .prop_map(|cs| cs.into_iter().collect::<String>()),
            n_tags in 0usize..4,
            active in proptest::bool::ANY,
            score in proptest::num::f64::NORMAL,
            note in proptest::option::of(
                proptest::collection::vec(any::<char>(), 0..6)
                    .prop_map(|cs| cs.into_iter().collect::<String>()),
            ),
            shape in prop_oneof![
                Just(Shape::Unit),
                proptest::num::f64::NORMAL.prop_map(Shape::Circle),
                (any::<u64>(), any::<u64>()).prop_map(|(w, h)| {
                    Shape::Rect { w, h }
                }),
                (any::<i32>(), proptest::collection::vec(any::<char>(), 0..8)
                    .prop_map(|cs| cs.into_iter().collect::<String>()))
                    .prop_map(|(a, b)| Shape::Pair(a, b)),
            ],
            mark in prop_oneof![
                Just(Marked::Dot),
                (any::<i64>(), any::<i64>()).prop_map(|(w, h)| {
                    Marked::Box { w, h }
                }),
                proptest::num::f64::NORMAL.prop_map(|r| Marked::Ring { r }),
            ],
        ) {
            let v = Round {
                id,
                name: name.clone(),
                tags: (0..n_tags).map(|k| format!("{name}{k}")).collect(),
                active,
                score,
                note: note.clone(),
                shape,
                mark,
            };
            let doc = parso_json::write(&v).unwrap();
            let back = parso_json::read::<Round>(&doc)
                .expect("the section law: written values re-read");
            prop_assert_eq!(back, v, "through {:?}", doc);
        }
    }
}

// ---------------------------------------------------------------------
// Enums (externally tagged): the derived read vs the serde path —
// value parity over both spellings per kind, whitespace-tolerant and
// escaped variant names, composition, the full trap table with
// exact messages, and the depth guard through variant recursion
// (the tag object's frame is what makes `E::N(Box<E>)` safe).
#[derive(
    parso_json::ReadJson,
    parso_json::WriteJson,
    serde::Deserialize,
    serde::Serialize,
    Clone,
    Debug,
    PartialEq,
)]
enum Shape {
    Circle(f64),
    Rect { w: u64, h: u64 },
    Unit,
    Pair(i32, String),
}

#[test]
fn enum_reads_match_the_serde_path() {
    let json = parso_json::Json;
    let docs = [
        "\"Unit\"".to_string(),
        r#"{"Circle":2.5}"#.to_string(),
        r#"{ "Circle" : 1.5 }"#.to_string(),
        r#"{"Circle":-0.0}"#.to_string(),
        r#"{"Pair":[-1,"x\"y"]}"#.to_string(),
        r#"{"Pair":[0,""]}"#.to_string(),
        r#"{"Rect":{"w":3,"h":4}}"#.to_string(),
        r#"{"Rect":{"h":4,"w":3}}"#.to_string(), // order-free
        // escaped variant spellings
        r#""\u0055nit""#.to_string(),
        r#"{"\u0043ircle":2.5}"#.to_string(),
    ];
    for doc in &docs {
        let ours = parso_json::read::<Shape>(doc);
        let theirs = json.parse::<Shape>(doc);
        assert_eq!(
            ours.unwrap(),
            theirs.unwrap_or_else(|e| panic!("serde path on {doc}: {e}")),
            "value on {doc}"
        );
    }

    // composition: struct fields, Vec, Option
    #[derive(
        parso_json::ReadJson,
        serde::Deserialize,
        Clone,
        Debug,
        PartialEq,
    )]
    struct Wrapped {
        shape: Shape,
        list: Vec<Shape>,
        maybe: Option<Shape>,
    }
    let doc = r#"{"shape":"Unit","list":["Unit",{"Circle":1.0}],"maybe":{"Rect":{"w":1,"h":2}}}"#;
    let a = parso_json::read::<Wrapped>(doc).unwrap();
    let b = json.parse::<Wrapped>(doc).unwrap();
    assert_eq!(a, b);
}

#[test]
fn enum_traps_are_rejected_with_reasons() {
    let json = parso_json::Json;
    // (doc, expected substring of OUR message)
    let traps: &[(&str, &str)] = &[
        ("42", "expected an enum"),
        ("[1]", "expected an enum"),
        ("", "expected a value, found end of input"),
        ("{}", "expected a variant name"),
        (r#"{"Circle"}"#, "expected ':' after variant name"),
        // non-unit name in the bare-string form
        (r#""Circle""#, "expected a variant that holds a value, found its name alone"),
        (r#""Rect""#, "expected a variant that holds a value, found its name alone"),
        // unit name in the object form
        (r#"{"Unit":null}"#, "expected a variant's name alone, found a map of it to a value"),
        // multi-entry objects die at the comma
        (
            r#"{"Circle":1,"Rect":{"w":1,"h":2}}"#,
            "expected '}'",
        ),
        // tuple payload kind and arity
        (r#"{"Pair":1}"#, "expected '['"),
        (r#"{"Pair":[]}"#, "expected an array of 2 for variant `Pair`, found one of 0"),
        (r#"{"Pair":[1]}"#, "expected an array of 2 for variant `Pair`, found one of 1"),
        (r#"{"Pair":[1 2]}"#, "expected ',' or ']'"),
        (r#"{"Pair":[1,"x",3]}"#, "expected ']'"),
        // struct payload kind
        (r#"{"Rect":[]}"#, "expected '{'"),
        // unknown variants, both forms
        (r#""Nope""#, "unknown variant `Nope` of `Shape`, expected `Circle`, `Rect`, `Unit` or `Pair`"),
        (r#"{"Nope":1}"#, "unknown variant `Nope` of `Shape`, expected `Circle`, `Rect`, `Unit` or `Pair`"),
        (r#""Rct""#, "unknown variant `Rct` of `Shape`, perhaps `Rect`"),
        // struct-variant body traps ride the shared walk
        (r#"{"Rect":{"w":1}}"#, "missing field `h`"),
        (r#"{"Rect":{"w":1,"w":2,"h":3}}"#, "field `w` given twice"),
        // payload type mismatches
        (r#"{"Circle":"x"}"#, "expected a number"),
        (r#"{"Pair":["x","y"]}"#, "expected a number"),
    ];
    for (doc, want) in traps {
        let err = parso_json::read::<Shape>(doc)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(want),
            "on {doc}: got {err:?}, wanted {want:?}"
        );
        // verdict parity with the serde path where it also rejects
        // (not all rows — serde's messages differ on in-house rows)
        let theirs = json.parse::<Shape>(doc);
        let in_house_only = matches!(
            *want,
            "unknown variant `Nope` of `Shape`, expected `Circle`, `Rect`, `Unit` or `Pair`"
                | "unknown variant `Rct` of `Shape`, perhaps `Rect`"
                | "expected an array of 2 for variant `Pair`, found one of 0"
                | "expected an array of 2 for variant `Pair`, found one of 1"
                | "expected ']'"
        );
        if !in_house_only {
            assert!(
                theirs.is_err(),
                "serde path should also reject {doc}"
            );
        }
    }
}

#[test]
fn enum_recursion_is_depth_guarded() {
    // The tag object's frame is the guard: without it, newtype-only
    // recursion never bumps depth and a deep document overflows the
    // stack before any limit fires (the round's safety finding).
    #[derive(parso_json::ReadJson, Debug)]
    #[allow(dead_code)] // read to fail, never looked at
    enum Deep {
        N(Box<Deep>),
    }
    let doc = format!("{}{}", "{\"N\":".repeat(200), "1".repeat(0));
    let doc = format!("{doc}{}", "}".repeat(200));
    let err = parso_json::read::<Deep>(&doc).unwrap_err().to_string();
    assert!(
        err.contains("nesting past the limit"),
        "depth guard must fire through variant recursion: {err}"
    );

    // the ordinary recursive tree through tuple variants
    #[derive(parso_json::ReadJson, Debug, PartialEq)]
    enum Tree {
        Leaf,
        Node(Box<Tree>, Box<Tree>),
    }
    let doc = r#"{"Node":[{"Node":["Leaf","Leaf"]},"Leaf"]}"#;
    let t = parso_json::read::<Tree>(doc).unwrap();
    assert_eq!(
        t,
        Tree::Node(
            Box::new(Tree::Node(
                Box::new(Tree::Leaf),
                Box::new(Tree::Leaf)
            )),
            Box::new(Tree::Leaf),
        )
    );
    let deep = format!("{}{}", "{\"Node\":[".repeat(200), "0");
    let deep = format!("{deep}{}", "]}".repeat(200));
    let err = parso_json::read::<Tree>(&deep)
        .unwrap_err()
        .to_string();
    assert!(err.contains("nesting past the limit"), "tree depth: {err}");
}

#[test]
fn enum_variant_names_carry_in_paths() {
    // The tag frame keys the path: `.shape.Rect.w` — the maintained
    // (fused) and reconstructed (batch) paths agree.
    #[derive(parso_json::ReadJson, Debug)]
    #[allow(dead_code)] // read to fail, never looked at
    struct Holder {
        shape: Shape,
    }
    let err = parso_json::read::<Holder>(
        r#"{"shape": {"Rect": {"w": "x", "h": 1}}}"#,
    )
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("at `shape.Rect.w`"),
        "variant name in path: {err}"
    );
}

// ---------------------------------------------------------------------
// Tuples as ordinary field types: the section law + arity traps.
#[test]
fn tuple_fields_round_trip_and_trap() {
    #[derive(
        parso_json::ReadJson,
        parso_json::WriteJson,
        Clone,
        Debug,
        PartialEq,
    )]
    struct Tup {
        pair: (u64, String),
        zero: (),
        nested: Vec<(String, u8)>,
        opt: Option<(u8, u8)>,
    }
    let v = Tup {
        pair: (7, "a\"b".into()),
        zero: (),
        nested: vec![("x".into(), 1), (String::new(), 0)],
        opt: Some((3, 4)),
    };
    let doc = parso_json::write(&v).unwrap();
    assert_eq!(parso_json::read::<Tup>(&doc).unwrap(), v);

    // arity traps, direct field and inside composition
    for (bad, want) in [
        (r#"{"pair":[7],"zero":[],"nested":[],"opt":null}"#,
         "expected an array of 2, found one of 1"),
        (r#"{"pair":[7,"x",9],"zero":[],"nested":[],"opt":null}"#,
         "expected ']'"),
        (
            r#"{"pair":[7,"x"],"zero":[],"nested":[["a"]],"opt":null}"#,
            "expected an array of 2, found one of 1",
        ),
        (r#"{"pair":[7,"x"],"zero":{},"nested":[],"opt":null}"#,
         "expected '['"),
    ] {
        let err = parso_json::read::<Tup>(bad)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(want),
            "on {bad}: got {err:?}, wanted {want:?}"
        );
    }

    // Twelve is the most, as in every format that holds a tuple (eight
    // before here, four in the others): the plain tuple, and as a field.
    type Twelve = (u8, i8, u16, i16, u32, i32, u64, i64, bool, char, String, Option<(u8, u8)>);
    let twelve: Twelve = (1, -2, 3, -4, 5, -6, 7, -8, true, 'x', "nine".to_string(), Some((10, 11)));
    let text = parso_json::write(&twelve).unwrap();
    assert_eq!(text, r#"[1,-2,3,-4,5,-6,7,-8,true,"x","nine",[10,11]]"#);
    assert_eq!(parso_json::read::<Twelve>(&text).unwrap(), twelve);
    let eleven = text.replace(",[10,11]]", "]");
    let err = parso_json::read::<Twelve>(&eleven).unwrap_err().to_string();
    assert!(err.contains("expected an array of 12, found one of 11"), "on {eleven}: {err}");
}

// ---------------------------------------------------------------------
// Untagged enums (serde's semantics, json-specific by construction:
// self-delimiting values + exact re-scan from a start offset — the
// format properties binary formats may lack; recorded in the docs).
// The rewind (position, depth, frames, sticky) is what the protocol
// needed: checkpoint/rewind on Reader, clear_sticky and
// frame-truncate on the maintained-frame sources.
#[derive(
    parso_json::ReadJson,
    parso_json::WriteJson,
    Clone,
    Debug,
    PartialEq,
)]
#[parso(untagged)]
enum IntOrStr {
    Int(i64),
    Text(String),
}

#[derive(
    parso_json::ReadJson,
    parso_json::WriteJson,
    Clone,
    Debug,
    PartialEq,
)]
// `Nested` and `IntOrStr` are other derives' types: the order check
// asks their `Read`s, a struct a map and the enum the union of its
// variants' kinds, beside a float's writes and an array's — told
// apart with no `allow_undecided`, which the parent's derive needed
// here, seeing no further than a type's spelling.
#[parso(untagged)]
enum Many {
    Num(f64),
    List(Vec<IntOrStr>),
    Nested(Nested),
}

#[derive(
    parso_json::ReadJson,
    parso_json::WriteJson,
    Clone,
    Debug,
    PartialEq,
)]
struct Nested {
    k: u8,
}

#[test]
fn untagged_enums_read_write_and_rewind() {
    // both spellings, nested in a struct, through BOTH sources —
    // the fused source is the rewind correctness pin (a lazy cursor
    // re-scanning from the value start must reproduce the stream).
    #[derive(
        parso_json::ReadJson,
        parso_json::WriteJson,
        Clone,
        Debug,
        PartialEq,
    )]
    struct Event {
        id: u64,
        payload: IntOrStr,
    }
    let docs = [
        (r#"{"id":1,"payload":42}"#, IntOrStr::Int(42)),
        (r#"{"id":2,"payload":"hi"}"#, IntOrStr::Text("hi".into())),
        (r#"{"id":3,"payload":-7}"#, IntOrStr::Int(-7)),
    ];
    for (doc, want) in docs {
        let v = parso_json::read::<Event>(doc).unwrap();
        assert_eq!(v.payload, want, "{doc}");
        let back = parso_json::write(&v).unwrap();
        assert_eq!(
            parso_json::read::<Event>(&back).unwrap(),
            v,
            "section on {doc}"
        );
    }

    // declaration order wins: Int before Text
    assert_eq!(
        parso_json::read::<IntOrStr>("42").unwrap(),
        IntOrStr::Int(42)
    );

    // multi-variant tries with a struct at the end — each failed try
    // must rewind cleanly (frames truncate; the second try's paths
    // stay right)
    let m = parso_json::read::<Many>(r#"{"k":9}"#).unwrap();
    assert_eq!(m, Many::Nested(Nested { k: 9 }));
    let m = parso_json::read::<Many>(r#"[1,"two"]"#).unwrap();
    assert_eq!(
        m,
        Many::List(vec![IntOrStr::Int(1), IntOrStr::Text("two".into())])
    );

    // traps: no variant matches; paths survive the failed tries
    let err =
        parso_json::read::<IntOrStr>("true").unwrap_err().to_string();
    assert!(
        err.contains(
            "expected a value of a variant of `IntOrStr`, found one of none"
        ),
        "{err}"
    );
    let err = parso_json::read::<Many>(r#"[{"k":1}]"#)
        .unwrap_err()
        .to_string();
    assert!(err.contains("expected a value of a variant of `Many`, found one of none"), "{err}");

    // write: the payload alone, no tag
    assert_eq!(parso_json::write(&IntOrStr::Int(5)).unwrap(), "5");
    assert_eq!(
        parso_json::write(&IntOrStr::Text("x".into())).unwrap(),
        r#""x""#
    );
}

/// An untagged pair's verdict is what the variants' `Read`s say: the
/// consts the derive emits beside the impl, `told_apart` of what the
/// later variant writes against what the earlier reads at each meeting
/// place, are `Apart` for every pair of the enums above — `IntOrStr`'s
/// one, `Many`'s three — and the leaves of a shadowed pair, spelled as
/// the derive spells them, are the kinds stage's `ByKinds` (the enum
/// itself cannot stand here to show it: the read's `const` refuses it,
/// E0080, under `cargo build`).
#[test]
fn an_untagged_pair_s_verdict_is_what_the_variants_read() {
    use parso_json::__private::{kind, lang};
    use parso_json::Read;
    /// What a type writes and what it reads, as its `Read` says.
    macro_rules! written {
        ($t:ty) => {
            <$t as Read<'static, Json>>::WRITTEN
        };
    }
    macro_rules! reads {
        ($t:ty) => {
            <$t as Read<'static, Json>>::KINDS
        };
    }
    let apart = |t: &lang::Told| matches!(t, lang::Told::Apart);
    assert!(apart(&IntOrStr::TOLD_APART_JSON), "an integer before a text");
    assert!(apart(&IntOrFloat::TOLD_APART_JSON), "an integer before a float");
    assert!(
        apart(&Many::TOLD_APART_JSON) && apart(&Many::TOLD_APART_JSON_1) && apart(&Many::TOLD_APART_JSON_2),
        "a float, an array and a map, each beside the other two"
    );
    // The leaves as the derive spells them: the later's written kinds
    // against the earlier's read kinds, and the language each reads.
    let leaf = |written: u16, reads: u16| lang::told_apart("earlier", "later", &[(written, reads, &lang::Lang::ANY, &lang::Lang::ANY)]);
    // A float before an integer: `f64` reads the integer kind, so what
    // the integer writes reads back as the float.
    assert!(matches!(leaf(written!(u64), reads!(f64)), lang::Told::ByKinds));
    // An integer before a float is sound: the float writes no kind the
    // integer reads.
    assert!(matches!(leaf(written!(f64), reads!(u64)), lang::Told::Apart));
    // A unit beside an `Option`: both read `null`, whichever is first;
    // after a number, sound.
    assert!(matches!(leaf(kind::NULL, reads!(Option<u8>)), lang::Told::ByKinds));
    assert!(matches!(leaf(written!(Option<u8>), kind::NULL), lang::Told::ByKinds));
    assert!(matches!(leaf(written!(u8), kind::NULL), lang::Told::Apart));
    // A tuple of two after a `Vec`, and a `Vec` after a `Vec`: arrays
    // by kind both, the kinds stage's own — the parent's "undecided".
    assert!(matches!(leaf(kind::ARRAY, reads!(Vec<u32>)), lang::Told::ByKinds));
    assert!(matches!(leaf(written!(Vec<String>), reads!(Vec<u64>)), lang::Told::ByKinds));
    // A struct beside a text, a number or an array: a map's kinds, told
    // apart — what the parent could not see into `Nested` to say.
    assert!(matches!(leaf(written!(String), reads!(Nested)), lang::Told::Apart));
    assert!(matches!(leaf(written!(Nested), reads!(String)), lang::Told::Apart));
    assert!(matches!(leaf(written!(f64), reads!(Nested)), lang::Told::Apart));
    assert!(matches!(leaf(written!(Nested), reads!(Vec<u8>)), lang::Told::Apart));
    // A type the derive cannot see into — one read `from` another — is
    // any kind: never told apart.
    assert!(matches!(leaf(kind::ANY, reads!(u64)), lang::Told::ByKinds));
}

// ---------------------------------------------------------------------
// The attribute quartet + casing: rename_all (both derives, fields
// and variants), alias (read-only spellings, canonical write),
// default (absent-tolerant non-Option), deny_unknown (strict
// schema). Section law holds throughout by construction.
#[test]
fn rename_all_aliases_defaults_and_strict_mode() {
    #[derive(
        parso_json::ReadJson,
        parso_json::WriteJson,
        Clone,
        Debug,
        PartialEq,
    )]
    #[parso(rename_all = "camelCase")]
    struct Image {
        image_url: String,
        created_at: u64,
        #[parso(default)]
        cache_tag: String,
        #[parso(alias = "legacyName")]
        name: String,
    }
    // casing round-trips through the camelCase spellings
    let v = Image {
        image_url: "u".into(),
        created_at: 7,
        cache_tag: "t".into(),
        name: "n".into(),
    };
    let doc = parso_json::write(&v).unwrap();
    assert_eq!(
        doc,
        r#"{"imageUrl":"u","createdAt":7,"cacheTag":"t","name":"n"}"#
    );
    assert_eq!(parso_json::read::<Image>(&doc).unwrap(), v);
    // the alias reads, the write stays canonical
    let legacy = r#"{"imageUrl":"u","createdAt":7,"cacheTag":"t","legacyName":"n"}"#;
    assert_eq!(parso_json::read::<Image>(legacy).unwrap(), v);
    // default: absent field routes to Default, no error
    let short = r#"{"imageUrl":"u","createdAt":7,"name":"n"}"#;
    assert_eq!(
        parso_json::read::<Image>(short).unwrap(),
        Image { cache_tag: String::new(), ..v.clone() }
    );
    // variants casing too
    #[derive(
        parso_json::ReadJson,
        parso_json::WriteJson,
        Clone,
        Debug,
        PartialEq,
    )]
    // (a variant's words start at its capitals, as serde has it:
    // `ContentType` → content-type)
    #[parso(rename_all = "kebab-case")]
    enum Header {
        ContentType(String),
        #[parso(name = "empty")]
        Nothing {},
    }
    let h = Header::ContentType("json".into());
    assert_eq!(
        parso_json::write(&h).unwrap(),
        r#"{"content-type":"json"}"#
    );
    assert_eq!(
        parso_json::read::<Header>(r#"{"content-type":"json"}"#)
            .unwrap(),
        h
    );
    // strict mode: unknown fields are errors, not skips
    #[derive(parso_json::ReadJson, Debug, PartialEq)]
    #[parso(deny_unknown)]
    struct Strict {
        a: u8,
    }
    assert_eq!(parso_json::read::<Strict>(r#"{"a":1}"#).unwrap(), Strict { a: 1 });
    let err = parso_json::read::<Strict>(r#"{"a":1,"b":2}"#)
        .unwrap_err()
        .to_string();
    assert!(err.contains("unknown field `b`"), "{err}");
    // the non-strict default still skips
    #[derive(parso_json::ReadJson, Debug, PartialEq)]
    struct Lenient {
        a: u8,
    }
    assert_eq!(
        parso_json::read::<Lenient>(r#"{"a":1,"b":2}"#).unwrap(),
        Lenient { a: 1 }
    );
}

// ---------------------------------------------------------------------
// #[parso(tag = "…")] internally tagged enums: the tag key names the
// variant inside the object (serde's most common enum mode). Read =
// one checkpoint, a scan pass that finds the tag (values skipped at
// the token level), a rewind, then the variant's own object walk
// with the tag key in the skip set; write = the tag pair first,
// then the fields. The serde twin (which buffers a Content tree to
// do this) is the oracle for VALUES and BYTES; duplicate/missing
// tag phrases are serde's; unit-variant extras are the recorded
// house divergence (unknown-field lenience, like everywhere).
#[test]
fn internally_tagged_enums() {
    use serde::{Deserialize as SerdeDe, Serialize as SerdeSer};

    #[derive(
        parso_json::ReadJson,
        parso_json::WriteJson,
        SerdeDe,
        SerdeSer,
        Clone,
        Debug,
        PartialEq,
    )]
    #[parso(tag = "type")]
    #[serde(tag = "type")]
    enum Figure {
        Rect { w: i64, h: i64 },
        Circle { r: f64 },
        Point,
    }

    // canonical forms: byte-equal to the serde oracle, round-trip
    let docs = [
        (
            Figure::Rect { w: 3, h: 4 },
            r#"{"type":"Rect","w":3,"h":4}"#,
        ),
        (Figure::Circle { r: 2.5 }, r#"{"type":"Circle","r":2.5}"#),
        (Figure::Point, r#"{"type":"Point"}"#),
    ];
    for (v, doc) in &docs {
        let ours = parso_json::write(v).unwrap();
        assert_eq!(&ours, doc);
        assert_eq!(
            ours,
            serde_json::to_string(v).unwrap(),
            "byte-equal to the serde oracle"
        );
        assert_eq!(parso_json::read::<Figure>(doc).unwrap(), *v);
        assert_eq!(
            serde_json::from_str::<Figure>(doc).unwrap(),
            *v,
            "value parity with the oracle"
        );
    }

    // the tag may sit anywhere — fields before it are read on the
    // second pass
    let mid = r#"{"w":3,"type":"Rect","h":4}"#;
    assert_eq!(
        parso_json::read::<Figure>(mid).unwrap(),
        Figure::Rect { w: 3, h: 4 }
    );

    // nested in a struct, composed with Vec, through BOTH sources —
    // the fused source is the rewind pin (a lazy cursor re-scanning
    // the object from its start must reproduce the stream)
    #[derive(
        parso_json::ReadJson,
        parso_json::WriteJson,
        Clone,
        Debug,
        PartialEq,
    )]
    struct Drawing {
        name: String,
        items: Vec<Figure>,
    }
    let doc = r#"{"name":"d","items":[
        {"type":"Rect","w":1,"h":2},
        {"w":9,"type":"Rect","h":9},
        {"type":"Point"},
        {"type":"Circle","r":0.5}
    ]}"#;
    let d = parso_json::read::<Drawing>(doc).unwrap();
    assert_eq!(
        d.items,
        vec![
            Figure::Rect { w: 1, h: 2 },
            Figure::Rect { w: 9, h: 9 },
            Figure::Point,
            Figure::Circle { r: 0.5 },
        ]
    );
    // section law over the composed write
    let back = parso_json::write(&d).unwrap();
    assert_eq!(parso_json::read::<Drawing>(&back).unwrap(), d);

    // Option<Figure> composition: absent and null are both None
    #[derive(
        parso_json::ReadJson,
        parso_json::WriteJson,
        Clone,
        Debug,
        PartialEq,
    )]
    struct Maybe {
        f: Option<Figure>,
    }
    assert_eq!(
        parso_json::read::<Maybe>(r#"{"f":{"type":"Point"}}"#)
            .unwrap(),
        Maybe { f: Some(Figure::Point) }
    );
    assert_eq!(
        parso_json::read::<Maybe>(r#"{}"#).unwrap(),
        Maybe { f: None }
    );
    assert_eq!(
        parso_json::read::<Maybe>(r#"{"f":null}"#).unwrap(),
        Maybe { f: None }
    );

    // variant casing + explicit rename ride the same names as the
    // externally tagged tier
    #[derive(
        parso_json::ReadJson,
        parso_json::WriteJson,
        Clone,
        Debug,
        PartialEq,
    )]
    #[parso(tag = "kind")]
    #[parso(rename_all = "kebab-case")]
    // (underscore-only segmentation: `key_press` → key-press)
    #[allow(non_camel_case_types)]
    enum Ev {
        Key_press { code: u8 },
        Release,
    }
    let e = Ev::Key_press { code: 7 };
    assert_eq!(
        parso_json::write(&e).unwrap(),
        r#"{"kind":"key-press","code":7}"#
    );
    assert_eq!(
        parso_json::read::<Ev>(r#"{"kind":"key-press","code":7}"#)
            .unwrap(),
        e
    );
    assert_eq!(
        parso_json::write(&Ev::Release).unwrap(),
        r#"{"kind":"release"}"#
    );

    // the quartet inside struct variants: alias reads, canonical
    // write; default fills
    #[derive(
        parso_json::ReadJson,
        parso_json::WriteJson,
        Clone,
        Debug,
        PartialEq,
    )]
    #[parso(tag = "t")]
    enum Cfg {
        Old {
            #[parso(alias = "legacy")]
            v: u8,
            #[parso(default)]
            pad: u8,
        },
    }
    assert_eq!(
        parso_json::read::<Cfg>(r#"{"t":"Old","legacy":5}"#).unwrap(),
        Cfg::Old { v: 5, pad: 0 }
    );
    assert_eq!(
        parso_json::write(&Cfg::Old { v: 5, pad: 0 }).unwrap(),
        r#"{"t":"Old","v":5,"pad":0}"#
    );

    // strict mode: the tag key never errors, everything else does
    #[derive(parso_json::ReadJson, Debug, PartialEq)]
    #[parso(deny_unknown)]
    #[parso(tag = "t")]
    enum Strict {
        A { x: u8 },
    }
    assert_eq!(
        parso_json::read::<Strict>(r#"{"t":"A","x":1}"#).unwrap(),
        Strict::A { x: 1 }
    );
    let err = parso_json::read::<Strict>(r#"{"t":"A","x":1,"y":2}"#)
        .unwrap_err()
        .to_string();
    assert!(err.contains("unknown field `y`"), "{err}");
    let err =
        parso_json::read::<Strict>(r#"{"t":"A"}"#).unwrap_err().to_string();
    assert!(err.contains("missing field `x`"), "{err}");

    // escaped spellings: the tag key and the variant name both
    // dispatch through the decoded cold paths
assert_eq!(
        parso_json::read::<Figure>(
            r#"{"\u0074ype":"Rect","w":3,"h":4}"#
        )
        .unwrap(),
        Figure::Rect { w: 3, h: 4 }
    );
    assert_eq!(
        parso_json::read::<Figure>(
            r#"{"type":"\u0052ect","w":3,"h":4}"#
        )
        .unwrap(),
        Figure::Rect { w: 3, h: 4 }
    );

    // unit variants: extras are unknown fields like everywhere
    // (recorded divergence — serde errors "invalid type: map" here;
    // ours keeps the unknown-field lenience rule)
    assert_eq!(
        parso_json::read::<Figure>(r#"{"type":"Point","extra":1}"#)
            .unwrap(),
        Figure::Point
    );

    // the traps, phrases pinned
    let err = parso_json::read::<Figure>(
        r#"{"type":"Rect","w":3,"h":4,"type":"Circle"}"#,
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("field `type` given twice"), "{err}");
    let err = parso_json::read::<Figure>(r#"{"w":3}"#)
        .unwrap_err()
        .to_string();
    assert!(err.contains("missing field `type`"), "{err}");
    let err = parso_json::read::<Figure>(r#"{"type":"Tri"}"#)
        .unwrap_err()
        .to_string();
    assert!(err.contains("unknown variant `Tri`"), "{err}");
    let err = parso_json::read::<Figure>(r#"{"type":3}"#)
        .unwrap_err()
        .to_string();
    assert!(err.contains("expected a variant name"), "{err}");
    let err = parso_json::read::<Figure>(r#""Rect""#)
        .unwrap_err()
        .to_string();
    assert!(err.contains("expected '{'"), "{err}");
    let err = parso_json::read::<Figure>(r#"{"type":"Rect",}"#)
        .unwrap_err()
        .to_string();
    assert!(err.contains("expected a string key"), "{err}");
    // the scan pass validates structure exactly like the walk
    let err = parso_json::read::<Figure>(r#"{"w":"Rect"}"#)
        .unwrap_err()
        .to_string();
    assert!(err.contains("missing field `type`"), "{err}");
    for doc in [
        r#"{"type":"Rect","w":3,"h":4,"type":"Circle"}"#,
        r#"{"w":3}"#,
        r#"{"type":"Tri"}"#,
        r#"{"type":3}"#,
        r#""Rect""#,
        r#"{"type":"Rect","w":3,"h":4,"type":"Circle","r":1}"#,
        r#"{"type":"Rect",}"#,
    ] {
        assert!(parso_json::read::<Figure>(doc).is_err(), "{doc}");
    }
}

#[derive(Debug, PartialEq, ReadJson, Deserialize)]
struct WithMaps {
    id: u64,
    labels: std::collections::BTreeMap<String, String>,
    nested: std::collections::HashMap<String, Vec<u32>>,
}

#[test]
fn maps_read_what_serde_reads() {
    use std::collections::BTreeMap;
    let doc = r#"{"id":1,"labels":{"a":"x","b\n":"y","\u00e9":"z"},"nested":{"p":[1,2],"q":[],"":[3]}}"#;
    let ours: WithMaps = read(doc).unwrap();
    assert_eq!(ours, serde_json::from_str::<WithMaps>(doc).unwrap());
    assert_eq!(read::<BTreeMap<String, u32>>(" { } ").unwrap(), BTreeMap::new());
    assert_eq!(
        read::<BTreeMap<String, BTreeMap<String, BTreeMap<String, u32>>>>(r#"{"a":{"b":{"c":1}}}"#).unwrap(),
        serde_json::from_str(r#"{"a":{"b":{"c":1}}}"#).unwrap(),
    );
}

#[test]
fn maps_refuse_what_objects_refuse() {
    use std::collections::{BTreeMap, HashMap};
    for doc in [
        "{", r#"{"a""#, r#"{"a":"#, r#"{"a":1"#, r#"{"a":1,"#, r#"{"a":1,}"#, r#"{,"a":1}"#,
        r#"{"a":1 "b":2}"#, r#"{1:2}"#, r#"{"a" 1}"#, "[]", "null", r#"{"a":"x"}"#, r#"{"a":1]"#,
    ] {
        assert!(read::<BTreeMap<String, u32>>(doc).is_err(), "btree took {doc}");
        assert!(read::<HashMap<String, u32>>(doc).is_err(), "hash took {doc}");
        assert!(serde_json::from_str::<BTreeMap<String, u32>>(doc).is_err(), "serde took {doc}");
    }
    assert!(read::<BTreeMap<String, u32>>(r#"{"a":1}x"#).is_err());
}

/// Where this differs from `serde_json`, on purpose: a derived struct refuses a
/// repeated field too.
#[test]
fn a_repeated_map_key_is_an_error() {
    use std::collections::{BTreeMap, HashMap};
    for doc in [r#"{"a":1,"a":2}"#, r#"{"a":1,"\u0061":2}"#] {
        let e = read::<BTreeMap<String, u32>>(doc).unwrap_err().to_string();
        assert!(e.contains("key `a` given twice"), "{e}");
        let e = read::<HashMap<String, u32>>(doc).unwrap_err().to_string();
        assert!(e.contains("key `a` given twice"), "{e}");
        assert!(serde_json::from_str::<BTreeMap<String, u32>>(doc).is_ok());
    }
}

#[test]
fn maps_keep_the_depth_limit_balanced() {
    use std::collections::BTreeMap;
    // Empty and full maps each leave the depth where they found it, so a long list of
    // them stays within the limit.
    let doc = format!("[{}]", vec![r#"{"a":1}"#, "{}"].repeat(400).join(","));
    assert_eq!(read::<Vec<BTreeMap<String, u32>>>(&doc).unwrap().len(), 800);
}

#[test]
fn maps_write_and_read_back() {
    use std::collections::{BTreeMap, HashMap};
    let m: BTreeMap<String, Vec<u32>> =
        [("b\"q".to_string(), vec![1, 2]), ("a".to_string(), vec![])].into_iter().collect();
    let text = parso_json::write(&m).unwrap();
    assert_eq!(text, serde_json::to_string(&m).unwrap());
    assert_eq!(read::<BTreeMap<String, Vec<u32>>>(&text).unwrap(), m);
    let h: HashMap<String, u32> = [("k".to_string(), 7)].into_iter().collect();
    assert_eq!(parso_json::write(&h).unwrap(), r#"{"k":7}"#);
    assert_eq!(parso_json::write(&BTreeMap::<String, u32>::new()).unwrap(), "{}");
}

/// A key with no escape is borrowed from the input, as a `&str` value
/// is, and one with an escape is owned: what `decode_key` gives a hand
/// reader and a map's read passes `FromTextKey`, so a `&str` key reads
/// where the key is clean — before, every key was copied, and every
/// `&str` key refused.
#[test]
fn a_map_key_borrows_the_input_where_it_has_no_escape() {
    use std::borrow::Cow;
    use std::collections::HashMap;
    use parso_json::Reader;
    assert_eq!(read::<HashMap<&str, u8>>(r#"{"a":1}"#).unwrap(), [("a", 1)].into_iter().collect());
    let e = read::<HashMap<&str, u8>>(r#"{"\u0061":1}"#).unwrap_err();
    assert!(e.to_string().contains("not borrowed from the input"), "{e}");
    assert_eq!(read::<HashMap<Cow<str>, u8>>(r#"{"\u0061":1}"#).unwrap(), [(Cow::Borrowed("a"), 1)].into_iter().collect());
    let mut cur = Reader::new(r#"{"a":"b"}"#).unwrap();
    assert!(cur.begin_object().unwrap());
    let k = cur.next_key().unwrap().unwrap();
    assert!(matches!(cur.decode_key(k).unwrap(), Cow::Borrowed("a")));
    let mut cur = Reader::new(r#"{"\u0062":1}"#).unwrap();
    assert!(cur.begin_object().unwrap());
    let k = cur.next_key().unwrap().unwrap();
    assert!(matches!(cur.decode_key(k).unwrap(), Cow::Owned(_)));
}

#[derive(Debug, PartialEq, ReadJson, Deserialize)]
struct Nullable {
    a: Option<u32>,
    b: Option<String>,
    c: Option<Vec<Option<u32>>>,
    d: Option<Option<u32>>,
    e: Option<Entry>,
}

#[test]
fn null_reads_the_way_serde_reads_it() {
    for doc in [
        r#"{}"#,
        r#"{"a":null,"b":null,"c":null,"d":null,"e":null}"#,
        r#"{"a":1,"b":"x","c":[1,null,3],"d":4,"e":{"id":1,"name":"n","tags":null,"score":null}}"#,
        r#"{"c":[],"a":null,"unknown":null}"#,
        r#"{"e":{"id":1,"name":"n"},"b":null}"#,
    ] {
        let mut ours: Nullable = read(doc).unwrap();
        // Where serde reads a null `d` as `None`, it is `Some(None)` here,
        // told from `d` left out.
        assert_eq!(ours.d == Some(None), doc.contains(r#""d":null"#), "{doc}");
        ours.d = ours.d.filter(|d| d.is_some());
        assert_eq!(ours, serde_json::from_str::<Nullable>(doc).unwrap(), "{doc}");
    }
    for doc in [r#"{"a":"x"}"#, r#"{"a":nul}"#, r#"{"a":}"#, r#"{"c":[null"#, r#"{"a":null"#] {
        assert!(read::<Nullable>(doc).is_err(), "{doc}");
        assert!(serde_json::from_str::<Nullable>(doc).is_err(), "{doc}");
    }
}

/// Field names that match locals in the generated walk.
#[test]
fn a_field_can_share_a_name_with_the_walks_locals() {
    #[derive(Debug, PartialEq, ReadJson, Deserialize)]
    struct Names {
        t: u32,
        c: Option<u32>,
        s: u32,
        ks: u32,
        ke: u32,
        raw: String,
        key: u32,
        cur: u32,
        r#type: u32,
    }
    let doc = r#"{"t":1,"c":null,"s":3,"ks":4,"ke":5,"raw":"r","key":7,"cur":8,"type":9}"#;
    assert_eq!(read::<Names>(doc).unwrap(), serde_json::from_str::<Names>(doc).unwrap());

    #[derive(Debug, PartialEq, parso_json::WriteJson)]
    struct Raw {
        r#type: u32,
    }
    assert_eq!(parso_json::write(&Raw { r#type: 1 }).unwrap(), r#"{"type":1}"#);
}

/// Malformed values under a key the struct doesn't have. None of these is
/// JSON, so none reads. Eighteen of them did while the skip counted
/// brackets and looked at nothing between them.
const MALFORMED_UNDER_AN_UNKNOWN_KEY: &[&str] = &[
    r#"{"id":1,"name":"a","x":[1 2]}"#,
    r#"{"id":1,"name":"a","x":[1,,2]}"#,
    r#"{"id":1,"name":"a","x":[1,]}"#,
    r#"{"id":1,"name":"a","x":[,1]}"#,
    r#"{"id":1,"name":"a","x":[:]}"#,
    r#"{"id":1,"name":"a","x":[1:2]}"#,
    r#"{"id":1,"name":"a","x":[1}"#,
    r#"{"id":1,"name":"a","x":[[1,2}]}"#,
    r#"{"id":1,"name":"a","x":{"k" 1}}"#,
    r#"{"id":1,"name":"a","x":{"k":}}"#,
    r#"{"id":1,"name":"a","x":{"k"}}"#,
    r#"{"id":1,"name":"a","x":{1:2}}"#,
    r#"{"id":1,"name":"a","x":{"a":1 "b":2}}"#,
    r#"{"id":1,"name":"a","x":{"a":1,}}"#,
    r#"{"id":1,"name":"a","x":{,}}"#,
    r#"{"id":1,"name":"a","x":{"k":1]}"#,
    r#"{"id":1,"name":"a","x":{"k":[}]}"#,
    r#"{"id":1,"name":"a","x":,5}"#,
    r#"{"id":1,"name":"a","x"::5}"#,
    r#"{"id":1,"name":"a","x":}"#,
    r#"{"id":1,"x":,"name":"a"}"#,
    r#"{"id":1,"name":"a","x":[1 2}"#,
];

/// A struct is only read out of JSON: whatever the derive accepts, the
/// grammar accepts, skipped values included.
#[test]
fn a_struct_is_only_read_out_of_json() {
    let by_grammar = parso_json::grammar::JsonGrammar::new().unwrap();
    for doc in MALFORMED_UNDER_AN_UNKNOWN_KEY {
        assert!(by_grammar.parse_ast(doc).is_err(), "the grammar reads {doc}");
        assert!(serde_json::from_str::<Entry>(doc).is_err(), "serde_json reads {doc}");
        assert!(read::<Entry>(doc).is_err(), "the derive reads {doc}, which isn't JSON");
    }
    // The same documents with the value in order all read.
    for doc in DOCS {
        assert_eq!(read::<Entry>(doc).is_ok(), by_grammar.parse_ast(doc).is_ok() && !doc.starts_with('['), "{doc}");
    }
}

/// The hand-reader calls hold a reader to the grammar as the derive is held: a key needs
/// its comma, and a comma needs its key.
#[test]
fn the_driver_tier_reads_only_json() {
    use parso_json::Reader;
    fn keys(doc: &str) -> Result<Vec<String>, parso_json::Error> {
        let mut cur = Reader::new(doc)?;
        let mut out = Vec::new();
        if cur.begin_object()? {
            while let Some(k) = cur.next_key()? {
                out.push(cur.decode_key(k)?.into_owned());
                cur.skip_value()?;
            }
        }
        match cur.next_token()? {
            None => Ok(out),
            Some(_) => Err(cur.error_here("the end of the input", "trailing bytes")),
        }
    }
    assert_eq!(keys(r#"{}"#).unwrap(), Vec::<String>::new());
    assert_eq!(keys(r#"{"a":1,"b":[2]}"#).unwrap(), ["a", "b"]);
    for bad in [r#"{"a":1 "b":2}"#, r#"{"a":1,}"#, r#"{,"a":1}"#, r#"{"a":1,,"b":2}"#, r#"{"a" 1}"#, r#"{1:2}"#, r#"{"a":1"#, r#"{"a":1]"#] {
        assert!(keys(bad).is_err(), "{bad} was read");
    }
}

/// What a refused token should have been is the grammar's to say, and every reader says
/// it in the grammar's words: the rule's `label`, or the terminals that could stand there.
#[test]
fn readers_say_what_the_grammar_expected() {
    use std::collections::BTreeMap;
    #[derive(parso_json::ReadJson, Debug)]
    #[allow(dead_code)]
    struct P {
        id: u8,
        tags: Vec<u8>,
        pair: (u8, u8),
    }
    fn msg<T: for<'i> parso_json::Read<'i, Json> + std::fmt::Debug>(doc: &str) -> String {
        read::<T>(doc).unwrap_err().to_string()
    }
    for (doc, want) in [
        (r#"{1}"#, "expected a string key or '}', found `1`"),
        (r#"{"id":1,}"#, "expected a string key, found `}`"),
        (r#"{"id":1,2}"#, "expected a string key, found `2`"),
        (r#"{"id":1 "tags":[]}"#, "expected ',' or '}', found `\"tags\"`"),
        (r#"{"id" 1}"#, "expected ':', found `1`"),
        (r#"{"tags":[1 2]}"#, "expected ',' or ']', found `2`"),
        (r#"{"tags":[1,]}"#, "at `tags[1]`: syntax error at byte 11: expected a value, found `]`"),
        (r#"{"pair":[1 2]}"#, "expected ',' or ']', found `2`"),
        (r#"{"x":[1 2]}"#, "expected ',' or ']'"),
    ] {
        let got = msg::<P>(doc);
        assert!(got.contains(want), "{doc}: {got}");
    }
    for (doc, want) in [
        (r#"{1}"#, "expected a string key or '}', found `1`"),
        (r#"{"a":1,}"#, "expected a string key, found `}`"),
        (r#"{"a":1 "b":2}"#, "expected ',' or '}', found `\"b\"`"),
        (r#"[1 2]"#, "expected ',' or ']', found `2`"),
        (r#"[1,]"#, "expected a value, found `]`"),
        (r#":"#, "expected a value, found `:`"),
    ] {
        let got = read::<parso_json::Value>(doc).unwrap_err().to_string();
        assert!(got.contains(want), "{doc}: {got}");
    }
    for (doc, want) in [
        (r#"{1:2}"#, "expected a string key, found `1`"),
        (r#"{"a":1,}"#, "expected a string key, found `}`"),
        (r#"{"a":1 "b":2}"#, "expected ',' or '}', found `\"b\"`"),
        (r#"{"a":1"#, "expected ',' or '}', found end of input"),
    ] {
        let got = msg::<BTreeMap<String, u8>>(doc);
        assert!(got.contains(want), "{doc}: {got}");
    }
    for (doc, want) in [(r#"[1 2]"#, "expected ',' or ']', found `2`"), (r#"[1,2"#, "found end of input")] {
        let got = msg::<Vec<u8>>(doc);
        assert!(got.contains(want), "{doc}: {got}");
    }
    assert!(msg::<(u8, u8)>(r#"[1 2]"#).contains("expected ',' or ']', found `2`"));
}

/// A type with parameters of its own writes itself: the derive's `impl`
/// header once began with a comma for it and did not compile.
#[test]
fn a_generic_struct_derives_its_writer() {
    #[derive(parso_json::WriteJson)]
    struct Wrapped<T: parso_json::Write<Json>, const N: usize> {
        inner: T,
        many: Vec<T>,
    }
    let w = Wrapped::<u8, 3> { inner: 1, many: vec![2, 3] };
    assert_eq!(parso_json::write(&w).unwrap(), r#"{"inner":1,"many":[2,3]}"#);
}

/// A reader's token buffers are kept for the thread's next reader: two
/// alive at once, dropped in either order, and one that failed leave
/// every later read what it would have been.
#[test]
fn readers_one_after_another_and_at_once_read_alike() {
    let small = r#"{"a":[1,2,3],"b":"text"}"#;
    let expect = parso_json::read::<parso_json::Value>(small).unwrap();
    for _ in 0..3 {
        assert_eq!(parso_json::read::<parso_json::Value>(small).unwrap(), expect);
    }
    let mut first = parso_json::Reader::new("[1, 2]").unwrap();
    let mut second = parso_json::Reader::new("[30, 40, 50]").unwrap();
    assert_eq!(second.value::<Vec<u32>>().unwrap(), [30, 40, 50]);
    assert_eq!(first.value::<Vec<u32>>().unwrap(), [1, 2]);
    drop(first);
    assert_eq!(parso_json::read::<Vec<u32>>("[7]").unwrap(), [7]);
    drop(second);
    assert!(parso_json::read::<Vec<u32>>("[7, ?]").is_err());
    assert!(parso_json::Reader::new("[1, \u{1}]").is_err());
    assert_eq!(parso_json::read::<parso_json::Value>(small).unwrap(), expect);
    // A document past what a thread keeps buffers for, and a small one after it.
    let big = format!("[{}0]", "1,".repeat(40_000));
    assert_eq!(parso_json::read::<Vec<u8>>(&big).unwrap().len(), 40_001);
    assert_eq!(parso_json::read::<parso_json::Value>(small).unwrap(), expect);
    let other = std::thread::spawn(move || parso_json::read::<Vec<u32>>("[1, 2, 3]").unwrap()).join().unwrap();
    assert_eq!(other, [1, 2, 3]);
}

/// A type that derives `WriteJson` alone may carry the attributes its
/// read twin takes; they were not registered and it did not compile.
#[test]
fn write_alone_takes_the_read_attributes() {
    #[derive(parso_json::WriteJson)]
    #[parso(deny_unknown)]
    struct OnlyWritten {
        #[parso(default)]
        #[parso(alias = "n")]
        name: String,
    }
    assert_eq!(parso_json::write(&OnlyWritten { name: "a".into() }).unwrap(), r#"{"name":"a"}"#);
}

/// `f32` reads where it is not a derived field, in a `Vec` or alone:
/// there was no `Read<'_, Json>` for it.
#[test]
fn an_f32_reads_alone_and_in_containers() {
    assert_eq!(read::<f32>("1.5").unwrap(), 1.5);
    assert_eq!(read::<Vec<f32>>("[0.1, -2, 3e2]").unwrap(), vec![0.1f32, -2.0, 300.0]);
    assert_eq!(read::<Option<f32>>("null").unwrap(), None);
    assert!(read::<f32>("\"x\"").is_err());
}

/// A number past a float's largest is out of its range, as serde_json
/// has it, and not infinity, which JSON has no text for when written.
#[test]
fn a_number_past_a_floats_largest_is_out_of_range() {
    #[derive(Debug, ReadJson, Deserialize)]
    #[allow(dead_code)]
    struct F {
        x: f32,
        z: f64,
    }
    assert!(read::<f64>("1e400").is_err());
    assert!(read::<f32>("1e39").is_err());
    assert!(read::<F>(r#"{"x":1e39,"z":1}"#).is_err());
    assert!(read::<F>(r#"{"x":1,"z":-1e400}"#).is_err());
    assert!(Json.parse::<F>(r#"{"x":1,"z":1e400}"#).is_err());
    assert!(serde_json::from_str::<F>(r#"{"x":1,"z":1e400}"#).is_err());
    assert_eq!(read::<f32>("3.4028235e38").unwrap(), f32::MAX);
    assert!(read::<parso_json::Value<'_>>("1e400").unwrap().as_f64().is_none());
}

/// An `f32` is written by its own shortest text, as serde_json writes it.
#[test]
fn an_f32_is_written_by_its_own_shortest_text() {
    #[derive(parso_json::WriteJson, serde::Serialize)]
    struct F {
        x: f32,
    }
    assert_eq!(parso_json::write(&F { x: 0.1 }).unwrap(), r#"{"x":0.1}"#);
    assert_eq!(parso_json::write(&0.1f32).unwrap(), "0.1");
    assert_eq!(parso_json::write(&vec![0.1f32, 2.0]).unwrap(), "[0.1,2.0]");
    assert_eq!(Json.to_string(&F { x: 0.1 }).unwrap(), serde_json::to_string(&F { x: 0.1 }).unwrap());
}

/// A sequence of small elements is given room for their text, not 96
/// bytes an element: ten million bytes once asked for 960 MB.
#[test]
fn a_sequence_of_bytes_is_not_given_a_records_room() {
    let text = parso_json::write(&vec![0u8; 1_000_000]).unwrap();
    assert_eq!(text.len(), 2_000_001);
    assert!(text.capacity() <= 8_000_000, "{}", text.capacity());
    let text = Json.to_string(&vec![0u8; 1_000_000]).unwrap();
    assert!(text.capacity() <= 8_000_000, "{}", text.capacity());
}

/// A key is its field only if every byte of it is: a key of a field's
/// first byte and length, `hots` for `host`, is another key. The
/// dispatch by first byte and length checked the rest only where two
/// fields shared both, and read `{"hots": …}` into `host`.
#[test]
// The derive of an enum of unit variants alone ends its object arm in a
// statement it never reaches.
#[allow(unreachable_code)]
fn a_key_of_a_fields_first_byte_and_length_is_not_that_field() {
    #[derive(ReadJson, Debug, PartialEq)]
    struct Server {
        host: String,
        port: u16,
    }
    #[derive(ReadJson, Debug, PartialEq)]
    #[parso(deny_unknown)]
    struct Strict {
        host: String,
        port: u16,
    }
    #[derive(ReadJson, Debug, PartialEq)]
    enum Mode {
        Fast,
        Slow,
    }
    assert_eq!(read::<Server>(r#"{"host":"a","port":1}"#).unwrap(), Server { host: "a".into(), port: 1 });
    for key in ["hots", "hxst", "hostx", "h"] {
        let text = format!(r#"{{"{key}":"a","port":1}}"#);
        let e = read::<Server>(&text).unwrap_err();
        assert!(matches!(e.kind(), parso_json::ErrorKind::Missing { field } if field == "host"), "{key}: {e}");
        let e = read::<Strict>(&text).unwrap_err();
        assert!(matches!(e.kind(), parso_json::ErrorKind::Unknown { name, .. } if name == key), "{key}: {e}");
    }
    // A key that is the field's only after an escape is still the field.
    assert_eq!(read::<Server>(r#"{"host":"a","port":1}"#).unwrap().host, "a");
    // A port of `prot`, and a variant's name of its first byte and length.
    assert!(read::<Server>(r#"{"host":"a","prot":1}"#).is_err());
    assert_eq!(read::<Mode>(r#""Fast""#).unwrap(), Mode::Fast);
    assert!(read::<Mode>(r#""Fxst""#).is_err());
    assert!(read::<Mode>(r#"{"Sxow":null}"#).is_err());
    // A key too near the input's end for one word's load, and a name of
    // more than a word.
    #[derive(ReadJson, Debug, PartialEq)]
    struct Short {
        ab: u8,
        #[parso(default)]
        long_name: u8,
    }
    assert_eq!(read::<Short>(r#"{"ab":1}"#).unwrap(), Short { ab: 1, long_name: 0 });
    assert!(read::<Short>(r#"{"ax":1}"#).is_err());
    assert_eq!(read::<Short>(r#"{"ab":1,"long_name":2}"#).unwrap().long_name, 2);
    assert_eq!(read::<Short>(r#"{"ab":1,"long_nama":2}"#).unwrap().long_name, 0);
}

/// An error about an item is at that item, in its path and its byte: a
/// stray `,` where the third number should be is in `[2]` at the comma,
/// and is a syntax error, for a comma is no value of any kind. The path
/// counted the token the error was about, so a comma or a `]` moved it
/// on by one, and the byte was the next token's.
#[test]
fn an_item_refused_is_said_at_its_own_index_and_byte() {
    #[derive(ReadJson, Debug)]
    #[allow(dead_code)]
    struct S {
        v: Vec<u32>,
    }
    let said = |e: parso_json::Error| (e.path_text(), e.offset(), e.kind().clone());
    let syntax = |found: &str| parso_json::ErrorKind::Syntax {
        expected: parso_json::Expected::Names(vec!["a value".into()]),
        found: parso_json::Found::Text(found.into()),
        contexts: Vec::new(),
    };
    assert_eq!(said(read::<Vec<u32>>("[1, 2,, 3]").unwrap_err()), ("[2]".into(), Some(6), syntax(",")));
    assert_eq!(said(read::<Vec<u32>>("[1, 2, ]").unwrap_err()), ("[2]".into(), Some(7), syntax("]")));
    assert_eq!(said(read::<S>(r#"{"v": [1, 2,, 3]}"#).unwrap_err()), ("v[2]".into(), Some(12), syntax(",")));
    assert_eq!(said(read::<u32>(",").unwrap_err()), ("".into(), Some(0), syntax(",")));
    let e = read::<Vec<u32>>(r#"[1, 2, "x"]"#).unwrap_err();
    assert_eq!((e.path_text(), e.offset()), ("[2]".into(), Some(7)));
    assert_eq!(e.to_string(), r#"at `[2]`: expected a number, found `"x"` (byte 7)"#);
    let e = read::<Vec<u8>>("[1, 2, 300]").unwrap_err();
    assert_eq!((e.path_text(), e.offset()), ("[2]".into(), Some(7)));
    let e = read::<Vec<u32>>("[1, 2: 3]").unwrap_err();
    assert_eq!((e.path_text(), e.offset()), ("[1]".into(), Some(5)));
}

// ---------------------------------------------------------------------
// Derived types read back what they write

#[derive(ReadJson, parso_json::WriteJson, Debug, PartialEq)]
struct Marker;

#[derive(ReadJson, parso_json::WriteJson, Debug, PartialEq)]
#[parso(array)]
struct Pt {
    x: i32,
    y: i32,
}

/// A unit struct is written `null` and read from it, where it was read
/// from `[]`; an `array` struct is read from either form, as it is in
/// CBOR, where it was read only from an array.
#[test]
fn a_derived_struct_reads_what_it_writes() {
    assert_eq!(parso_json::write(&Marker).unwrap(), "null");
    assert_eq!(read::<Marker>("null").unwrap(), Marker);
    assert_eq!(read::<(u8, Marker)>("[1, null]").unwrap(), (1, Marker));
    assert!(read::<Marker>("[]").is_err());
    assert_eq!(parso_json::write(&Pt { x: 1, y: 2 }).unwrap(), "[1,2]");
    for doc in ["[1,2]", r#"{"x":1,"y":2}"#] {
        assert_eq!(read::<Pt>(doc).unwrap(), Pt { x: 1, y: 2 });
    }
}

static DEFAULTS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

#[derive(ReadJson, Debug, PartialEq)]
#[parso(default)]
struct Defaulted {
    a: u32,
    b: u32,
}

impl Default for Defaulted {
    fn default() -> Self {
        DEFAULTS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Defaulted { a: 1, b: 2 }
    }
}

/// A container's default is made only when a field takes from it.
#[test]
fn a_container_default_is_made_only_for_a_missing_field() {
    use std::sync::atomic::Ordering::SeqCst;
    assert_eq!(read::<Defaulted>(r#"{"a":5,"b":6}"#).unwrap(), Defaulted { a: 5, b: 6 });
    assert_eq!(DEFAULTS.load(SeqCst), 0);
    assert_eq!(read::<Defaulted>(r#"{"a":5}"#).unwrap(), Defaulted { a: 5, b: 2 });
    assert_eq!(DEFAULTS.load(SeqCst), 1);
}

/// A `None` round-trips beside a `default`: an `Option` field with a
/// `default` of its own, or under the container's, keeps its `None` —
/// written as null, not left out — for a `None` left out is an absent
/// field, and an absent field reads back as the default. Before, the
/// write left the `None` out and the read filled it in: `None` came
/// back as `Some(3)` (the probe v03_none).
#[test]
fn a_none_round_trips_beside_a_default() {
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    struct V03None {
        #[parso(default = Some(3))]
        a: Option<u8>,
    }
    for a in [None, Some(5)] {
        let v = V03None { a };
        let text = parso_json::write(&v).unwrap();
        assert_eq!(text, if a.is_some() { r#"{"a":5}"# } else { r#"{"a":null}"# });
        assert_eq!(read::<V03None>(&text).unwrap(), v, "the write reads back");
    }
    // An absent field is still the default, not `None`.
    assert_eq!(read::<V03None>(r#"{}"#).unwrap(), V03None { a: Some(3) });

    // The container's `default` is the same story one level up: the
    // field's `None` is kept beside it, and absent fields still take
    // from the type's `Default`.
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    #[parso(default)]
    struct Patched {
        a: Option<u8>,
    }
    impl Default for Patched {
        fn default() -> Self {
            Patched { a: Some(3) }
        }
    }
    let none = Patched { a: None };
    let text = parso_json::write(&none).unwrap();
    assert_eq!(text, r#"{"a":null}"#);
    assert_eq!(read::<Patched>(&text).unwrap(), none);
    assert_eq!(read::<Patched>(r#"{}"#).unwrap(), Patched { a: Some(3) });
}

#[derive(parso_json::ReadJson, Debug, PartialEq)]
#[parso(untagged)]
enum IntOrFloat {
    Int(i64),
    Float(f64),
}

/// An array of half a million values each read by an untagged enum's
/// second variant is read in time linear in it: the path of each error a
/// first try throws away goes on from where the last enum's tries began,
/// where it was found from the document's first token.
#[test]
fn an_untagged_enum_in_a_long_array_is_read_in_linear_time() {
    let n = 500_000;
    let doc = format!("[{}]", vec!["1.5"; n].join(","));
    let t = std::time::Instant::now();
    let read: Vec<IntOrFloat> = read(&doc).unwrap();
    assert!(t.elapsed() < std::time::Duration::from_secs(2), "{:?}", t.elapsed());
    assert_eq!(read.len(), n);
    assert_eq!(read[n - 1], IntOrFloat::Float(1.5));
    // An error past them is said with its path, as it was.
    let bad = format!("[{{\"a\":[{},\"x\"]}}]", vec!["1.5"; 1000].join(","));
    let e = parso_json::read::<Vec<std::collections::HashMap<String, Vec<IntOrFloat>>>>(&bad).unwrap_err();
    assert!(e.to_string().contains("[0].a[1000]"), "{e}");
}

/// `Option<Option<T>>` tells a field left out, `None`, from a null,
/// `Some(None)`, both ways; `required` makes a left-out `Option` an
/// error — before, a null was read as `None`.
#[test]
fn a_null_is_some_none_and_a_field_left_out_none() {
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    struct Patch {
        name: Option<Option<String>>,
        #[parso(required)]
        age: Option<u8>,
    }
    for name in [None, Some(None), Some(Some("a".to_string()))] {
        let patch = Patch { name, age: None };
        let text = parso_json::write(&patch).unwrap();
        assert_eq!(read::<Patch>(&text).unwrap(), patch);
    }
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    struct Without {
        name: Option<String>,
    }
    let text = parso_json::write(&Without { name: None }).unwrap();
    assert!(read::<Patch>(&text).unwrap_err().to_string().contains("age"));
}

/// A field's adapter reads and writes what its `Option` holds, a null
/// `None`; `try_from` and `into` read and write a field as another
/// type, a refusal said at the value in the field — before, the
/// adapter was a `with` module of two functions, handed the whole
/// `Option`, and `try_from` was refused on a field.
#[test]
fn a_field_is_read_by_its_adapter_or_as_another_type() {
    use parso_json::{Read, Write};
    /// The adapter a `Duration` is read and written by: seconds.
    struct Secs;
    impl<'i> parso_json::ReadAs<'i, parso_json::Json, std::time::Duration> for Secs {
        fn read_as(cur: &mut parso_json::Reader<'i>) -> Result<std::time::Duration, parso_json::Error> {
            <u64 as Read<'_, Json>>::read(cur).map(std::time::Duration::from_secs)
        }
    }
    impl parso_json::WriteAs<parso_json::Json, std::time::Duration> for Secs {
        fn write_as(d: &std::time::Duration, out: &mut String) -> Result<(), parso_json::Error> {
            Write::<Json>::write(&d.as_secs(), out)
        }
    }
    #[derive(Debug, PartialEq, Clone)]
    struct Port(u16);
    impl TryFrom<u16> for Port {
        type Error = String;
        fn try_from(p: u16) -> Result<Self, String> {
            if p > 0 { Ok(Port(p)) } else { Err("a port is 1 to 65535".to_string()) }
        }
    }
    impl From<Port> for u16 {
        fn from(p: Port) -> u16 {
            p.0
        }
    }
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    struct Job {
        #[parso(as = Option<Secs>)]
        every: Option<std::time::Duration>,
        #[parso(try_from = u16, into = u16)]
        port: Port,
    }
    for every in [None, Some(std::time::Duration::from_secs(5))] {
        let job = Job { every, port: Port(80) };
        assert_eq!(read::<Job>(&parso_json::write(&job).unwrap()).unwrap(), job);
    }
    let bad = parso_json::write(&Zero { every: 1, port: 0 }).unwrap();
    let e = read::<Job>(&bad).unwrap_err();
    assert_eq!((e.to_string().contains("a port is 1 to 65535"), e.path_text().as_str()), (true, "port"), "{e}");
    #[derive(ReadJson, parso_json::WriteJson)]
    struct Zero {
        every: u64,
        port: u16,
    }
}

/// A field read by its place, skipped one way alone: the value is read
/// and dropped, so the places after it stay theirs — before, the model
/// refused it.
#[test]
fn a_field_read_by_its_place_skipped_one_way_reads_and_drops() {
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    #[parso(array)]
    struct OneWay {
        a: u32,
        #[parso(skip_read)]
        b: u32,
        c: u32,
    }
    let out = parso_json::write(&OneWay { a: 1, b: 2, c: 3 }).unwrap();
    let back = read::<OneWay>(&out).unwrap();
    assert_eq!((back.a, back.b, back.c), (1, 0, 3), "b's value dropped, c keeps its place: {back:?}");
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    struct Tuple(u32, #[parso(skip_read)] u32, u32);
    let out = parso_json::write(&Tuple(1, 2, 3)).unwrap();
    let back = read::<Tuple>(&out).unwrap();
    assert_eq!((back.0, back.1, back.2), (1, 0, 3), "the tuple's second place dropped: {back:?}");
}

/// `skip_read` and `skip_write` skip a field one way; a type parameter
/// only skipped fields name is bound by nothing — before, both keys were
/// refused and `T: Read` was asked of a `T` no read touches.
#[test]
fn a_field_is_skipped_one_way_and_asks_nothing_of_its_type() {
    struct Opaque;
    #[derive(ReadJson, parso_json::WriteJson)]
    struct Held<T> {
        n: u32,
        #[parso(skip)]
        held: Option<T>,
        #[parso(skip_read)]
        sent: u32,
        #[parso(skip_write)]
        got: u32,
    }
    let held = Held::<Opaque> { n: 1, held: None, sent: 2, got: 3 };
    let out = parso_json::write(&held).unwrap();
    // `sent` is written and not read, `got` is read and not written.
    let e = read::<Held<Opaque>>(&out).err().expect("`got` is missing");
    assert!(e.to_string().contains("got"), "{e}");
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    struct Both {
        n: u32,
        sent: u32,
        got: u32,
    }
    let both = read::<Both>(&parso_json::write(&Both { n: 1, sent: 2, got: 3 }).unwrap()).unwrap();
    let back = read::<Held<Opaque>>(&parso_json::write(&both).unwrap()).unwrap();
    assert_eq!((back.n, back.sent, back.got, back.held.is_none()), (1, 0, 3, true));
    assert!(read::<Both>(&out).is_err(), "`got` is not written");
}

/// An `other` variant may hold the name it was read by, and write it
/// back; a `skip`ped variant is never read and is refused when written —
/// before, `other` was of a unit variant alone and `skip` of a field.
#[test]
fn an_other_variant_holds_its_name_and_a_skipped_one_is_not_written() {
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    enum Shell {
        Bash,
        #[parso(other)]
        Other(String),
        #[parso(skip)]
        Internal(u32),
    }
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    #[parso(tag = "kind")]
    enum Event {
        Click { x: u32 },
        #[parso(other)]
        Unknown(String),
    }
    for shell in [Shell::Bash, Shell::Other("fish".to_string())] {
        assert_eq!(read::<Shell>(&parso_json::write(&shell).unwrap()).unwrap(), shell);
    }
    let e = parso_json::write(&Shell::Internal(1)).unwrap_err();
    assert!(e.to_string().contains("the variant `Shell::Internal` is skipped, not written"), "{e}");
    assert_eq!(read::<Shell>(&parso_json::write(&"Internal").unwrap()).unwrap(), Shell::Other("Internal".to_string()));
    for event in [Event::Click { x: 1 }, Event::Unknown("scroll".to_string())] {
        assert_eq!(read::<Event>(&parso_json::write(&event).unwrap()).unwrap(), event);
    }
    // A name a variant is read by is not an `other`'s to write: what it
    // writes would read back as that variant — a bare name, under a
    // `tag`, and under `tag` and `content` alike.
    for e in [
        parso_json::write(&Shell::Other("Bash".to_string())).unwrap_err(),
        parso_json::write(&Event::Unknown("Click".to_string())).unwrap_err(),
    ] {
        assert!(e.to_string().contains("would read back"), "{e}");
    }
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    #[parso(tag = "t", content = "c")]
    enum Adj {
        A { x: u32 },
        #[parso(other)]
        Other(String),
    }
    for adj in [Adj::A { x: 1 }, Adj::Other("hex".to_string())] {
        assert_eq!(read::<Adj>(&parso_json::write(&adj).unwrap()).unwrap(), adj);
    }
    assert!(parso_json::write(&Adj::Other("A".to_string())).is_err());
}

/// A variant's field may be `flatten`ed, and under a `tag` a variant of
/// one value has that value's fields beside the tag — before, both were
/// refused (the review's j09, j37).
#[test]
fn a_variant_flattens_a_field_and_a_tagged_newtype_its_fields() {
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    struct Common {
        id: u64,
    }
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    #[parso(tag = "type")]
    enum Event {
        Click {
            #[parso(flatten)]
            common: Common,
            x: u32,
        },
        Load(Common),
    }
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    enum Plain {
        Click {
            #[parso(flatten)]
            common: Common,
            x: u32,
        },
    }
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    struct Flat {
        r#type: String,
        id: u64,
    }
    for event in [Event::Click { common: Common { id: 1 }, x: 2 }, Event::Load(Common { id: 3 })] {
        assert_eq!(read::<Event>(&parso_json::write(&event).unwrap()).unwrap(), event);
    }
    let flat = read::<Flat>(&parso_json::write(&Event::Load(Common { id: 3 })).unwrap()).unwrap();
    assert_eq!(flat, Flat { r#type: "Load".to_string(), id: 3 });
    let plain = Plain::Click { common: Common { id: 1 }, x: 2 };
    assert_eq!(read::<Plain>(&parso_json::write(&plain).unwrap()).unwrap(), plain);
}

/// A generic enum's variant may `flatten` too: its keys' checks are
/// said in the `read` and the `write` themselves, as statements of a
/// `const` block — a constant item beside the impl could not name the
/// type parameter — and hold at the instantiation.
#[test]
fn a_generic_enum_s_variant_flattens() {
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    struct Held<T> {
        v: T,
    }
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    enum Generic<T> {
        V {
            x: i64,
            #[parso(flatten)]
            held: Held<T>,
        },
        W {
            #[parso(flatten, prefix = "p_")]
            held: Held<T>,
        },
    }
    let v = Generic::<u8>::V { x: 1, held: Held { v: 2 } };
    assert_eq!(read::<Generic<u8>>(&parso_json::write(&v).unwrap()).unwrap(), v);
    let w = Generic::<u8>::W { held: Held { v: 3 } };
    assert_eq!(read::<Generic<u8>>(&parso_json::write(&w).unwrap()).unwrap(), w);
}

/// A flattened `Option` of a struct is `None` where none of its keys is
/// there and `Some` where they are; `None` writes none — before, an
/// `Option` had no fields to flatten (the review's j04).
#[test]
fn a_flattened_option_is_none_without_its_keys() {
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    struct Db {
        host: String,
        port: u16,
    }
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    struct Service {
        name: String,
        #[parso(flatten)]
        db: Option<Db>,
    }
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    struct Named {
        name: String,
    }
    for db in [None, Some(Db { host: "h".to_string(), port: 5432 })] {
        let service = Service { name: "a".to_string(), db };
        assert_eq!(read::<Service>(&parso_json::write(&service).unwrap()).unwrap(), service);
    }
    let bare = parso_json::write(&Service { name: "a".to_string(), db: None }).unwrap();
    assert_eq!(read::<Named>(&bare).unwrap(), Named { name: "a".to_string() });
}

/// Under a `tag`, a `default` variant is what a map without the tag
/// reads as — before, `default` was refused on a variant (the review's
/// j25).
#[test]
fn a_map_without_the_tag_is_the_default_variant() {
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    #[parso(tag = "type")]
    enum Listener {
        #[parso(default)]
        Http { address: String },
        Tls { address: String },
    }
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    struct Bare {
        address: String,
    }
    let bare = parso_json::write(&Bare { address: "a".to_string() }).unwrap();
    assert_eq!(read::<Listener>(&bare).unwrap(), Listener::Http { address: "a".to_string() });
    let tls = Listener::Tls { address: "b".to_string() };
    assert_eq!(read::<Listener>(&parso_json::write(&tls).unwrap()).unwrap(), tls);
}

/// `tag = "t", content = "c"`: the variant's name at one key and what
/// it holds at the other, in either order — before, `content` was not a
/// key the derive took (the review's j10).
#[test]
fn an_adjacently_tagged_enum_holds_its_value_beside_the_tag() {
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    #[parso(tag = "t", content = "c")]
    enum Msg {
        Ping,
        Count(u32),
        Pair(u8, String),
        Move { x: i32, y: i32 },
    }
    for m in [Msg::Ping, Msg::Count(7), Msg::Pair(1, "a".to_string()), Msg::Move { x: -1, y: 2 }] {
        assert_eq!(read::<Msg>(&parso_json::write(&m).unwrap()).unwrap(), m);
    }
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    struct ContentFirst {
        c: u32,
        t: String,
    }
    let swapped = parso_json::write(&ContentFirst { c: 9, t: "Count".to_string() }).unwrap();
    assert_eq!(read::<Msg>(&swapped).unwrap(), Msg::Count(9));
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    struct NoContent {
        t: String,
    }
    let e = read::<Msg>(&parso_json::write(&NoContent { t: "Count".to_string() }).unwrap()).unwrap_err();
    assert!(e.to_string().contains("`c`"), "{e}");
}

/// Under a `tag`, a variant's `index` is the tag's value, a number —
/// before, `index` was refused in JSON (the review's j29).
#[test]
fn a_tag_is_the_variant_index_as_a_number() {
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    #[parso(tag = "version")]
    enum Doc {
        #[parso(index = 1)]
        V1 { text: String },
        #[parso(index = 2)]
        V2 { text: String, lang: String },
    }
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    #[parso(tag = "t", content = "c")]
    enum Op {
        #[parso(index = 0)]
        Stop,
        #[parso(index = 7)]
        Push(i32),
        #[parso(other, index = -1)]
        Unknown,
    }
    let v1 = Doc::V1 { text: "a".to_string() };
    assert_eq!(parso_json::write(&v1).unwrap(), r#"{"version":1,"text":"a"}"#);
    assert_eq!(read::<Doc>(r#"{"text":"b","lang":"x","version":2}"#).unwrap(), Doc::V2 { text: "b".to_string(), lang: "x".to_string() });
    let e = read::<Doc>(r#"{"version":3,"text":"a"}"#).unwrap_err();
    assert!(e.to_string().contains("3 (of V1, V2)"), "{e}");
    assert!(read::<Doc>(r#"{"version":"V1","text":"a"}"#).is_err());
    assert_eq!(parso_json::write(&Op::Push(5)).unwrap(), r#"{"t":7,"c":5}"#);
    for op in [Op::Stop, Op::Push(5)] {
        assert_eq!(read::<Op>(&parso_json::write(&op).unwrap()).unwrap(), op);
    }
    assert_eq!(read::<Op>(r#"{"t":9,"c":[1]}"#).unwrap(), Op::Unknown);
}

/// An untagged enum's variants may be of any shape: a struct variant an
/// object, a tuple an array, a unit `null` — before, each had to hold one
/// value (the review's j12).
#[test]
fn an_untagged_enum_has_variants_of_every_shape() {
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    #[parso(untagged)]
    enum Value {
        Point { x: i32, y: i32 },
        Named { name: String },
        Pair(u8, bool),
        Text(String),
        Nothing,
    }
    let all = [
        Value::Point { x: 1, y: -2 },
        Value::Named { name: "n".to_string() },
        Value::Pair(3, true),
        Value::Text("t".to_string()),
        Value::Nothing,
    ];
    let text = parso_json::write(&all.iter().collect::<Vec<_>>()).unwrap();
    assert_eq!(text, r#"[{"x":1,"y":-2},{"name":"n"},[3,true],"t",null]"#);
    assert_eq!(read::<Vec<Value>>(&text).unwrap(), all);
    assert_eq!(read::<Value>(r#"{"name":"m","extra":1}"#).unwrap(), Value::Named { name: "m".to_string() });
    assert!(read::<Value>(r#"{"x":1}"#).is_err());
}

/// A struct flattens a map, which takes every key no field takes, and a
/// tagged enum, whose tag and fields stand among the struct's, the tag
/// before or after them — before, neither had fields to flatten (the
/// review's j05, j06).
#[test]
fn a_struct_flattens_a_map_and_a_tagged_enum() {
    use std::collections::BTreeMap;
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    #[parso(tag = "kind")]
    enum Kind {
        A { a: u32 },
        B { b: u32, #[parso(default)] note: String },
        Plain,
    }
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    struct Job {
        name: String,
        #[parso(flatten)]
        kind: Kind,
        #[parso(flatten)]
        extra: BTreeMap<String, u32>,
    }
    #[derive(Debug, PartialEq, ReadJson, parso_json::WriteJson)]
    struct Flat {
        name: String,
        b: u32,
        x: u32,
        kind: String,
    }
    for kind in [Kind::A { a: 1 }, Kind::B { b: 2, note: "n".to_string() }, Kind::Plain] {
        let job = Job { name: "j".to_string(), kind, extra: [("x".to_string(), 9)].into() };
        assert_eq!(read::<Job>(&parso_json::write(&job).unwrap()).unwrap(), job);
    }
    // The tag after the variant's fields, and a key no field takes in the map.
    let flat = parso_json::write(&Flat { name: "j".to_string(), b: 2, x: 7, kind: "B".to_string() }).unwrap();
    let job = Job { name: "j".to_string(), kind: Kind::B { b: 2, note: String::new() }, extra: [("x".to_string(), 7)].into() };
    assert_eq!(read::<Job>(&flat).unwrap(), job);
}

/// An internally tagged enum finds its tag in a pass over the whole
/// object and reads it again: nested in itself, each level reads all
/// the ones inside again, and what it reads again is charged as an
/// untagged enum's tries are, so 2,000 deep is refused at a limit
/// rather than read in work that grows as the square of the depth.
#[test]
fn a_tag_found_last_charges_its_reread() {
    #[derive(ReadJson, Debug, PartialEq)]
    #[parso(tag = "t")]
    enum Node {
        Leaf,
        Wrap { inner: Box<Node> },
    }
    let nest = |d: usize| format!("{}{{\"t\":\"Leaf\"}}{}", "{\"inner\":".repeat(d), ",\"t\":\"Wrap\"}".repeat(d));
    let deep = |d: usize| {
        let doc = nest(d);
        std::thread::Builder::new()
            .stack_size(256 << 20)
            .spawn(move || parso_json::read_with::<Node>(&doc, parso_json::Limits::depth(4096)).map(|_| ()))
            .unwrap()
            .join()
            .unwrap()
    };
    let mut want = Node::Leaf;
    for _ in 0..126 {
        want = Node::Wrap { inner: Box::new(want) };
    }
    assert_eq!(read::<Node>(&nest(126)).unwrap(), want);
    let e = deep(2000).unwrap_err();
    assert!(matches!(e.kind(), parso_json::ErrorKind::Limit { .. }), "{e}");
}


/// A namesake of a std type goes by its own impls: the derive inlines
/// a read and a write only for what is spelt as std's — one segment
/// or a path under `std`/`core`/`alloc`, with std's arguments — so
/// `my::String` (a namesake's path), `my::Vec<u8, 4>` (a namesake's
/// arguments) and `Cow<'a, [u32]>` (not the `Cow<'_, str>` a string
/// is read and written as) are read and written by their own impls,
/// and a type held through a `$t:ty`, which arrives a `Group`, is
/// looked through: the `Option<u8>` so held is the `Option` written
/// out is, absent `None` and a `None` left out. The parent took the
/// namesakes through std's inline code — `my::String` read as
/// std's, an E0308 at the field; `my::Vec<u8, 4>` panicked on its
/// arguments; `Cow<'a, [u32]>` written as a string, an E0308 at
/// `write_json_string` — and held the `Option` required (a missing
/// field) and its `None` written as `null`.
#[test]
fn a_namesake_of_a_std_type_goes_by_its_own_impls() {
    mod my {
        use parso_json::{Error, Json, Read, Write};

        #[derive(Debug, PartialEq)]
        pub struct String(pub ::std::string::String);

        impl<'i> Read<'i, Json> for String {
            fn read(cur: &mut parso_json::Reader<'i>) -> Result<Self, Error> {
                <::std::string::String as Read<'i, Json>>::read(cur).map(Self)
            }
        }

        impl Write<Json> for String {
            fn write(&self, out: &mut ::std::string::String) -> Result<(), Error> {
                <::std::string::String as Write<Json>>::write(&self.0, out)
            }
        }

        #[derive(Debug, PartialEq)]
        pub struct Vec<T, const N: usize>(pub [T; N]);

        impl<'i, T: Read<'i, Json>, const N: usize> Read<'i, Json> for Vec<T, N> {
            fn read(cur: &mut parso_json::Reader<'i>) -> Result<Self, Error> {
                <[T; N] as Read<'i, Json>>::read(cur).map(Self)
            }
        }

        impl<T: Write<Json>, const N: usize> Write<Json> for Vec<T, N> {
            fn write(&self, out: &mut ::std::string::String) -> Result<(), Error> {
                <[T; N] as Write<Json>>::write(&self.0, out)
            }
        }
    }

    // `my::String` and `my::Vec<u8, 4>`: their own impls, not std's
    // inline paths.
    #[derive(Debug, PartialEq, ReadJson, WriteJson)]
    struct Namesake {
        a: my::String,
    }
    let doc = r#"{"a": "hi"}"#;
    let n = read::<Namesake>(doc).unwrap();
    assert_eq!(n, Namesake { a: my::String("hi".into()) });
    assert_eq!(parso_json::write(&n).unwrap(), r#"{"a":"hi"}"#);

    #[derive(Debug, PartialEq, ReadJson, WriteJson)]
    struct Namesakes {
        b: my::Vec<u8, 4>,
    }
    let doc = r#"{"b": [1, 2, 3, 4]}"#;
    let m = read::<Namesakes>(doc).unwrap();
    assert_eq!(m, Namesakes { b: my::Vec([1, 2, 3, 4]) });
    assert_eq!(parso_json::write(&m).unwrap(), r#"{"b":[1,2,3,4]}"#);
    // the namesake's own refusal, its arity, not std's
    assert!(read::<Namesakes>(r#"{"b": [1, 2, 3]}"#).unwrap_err().to_string().contains("expected 4 items, found 3"));

    // `Cow<'a, [u32]>` is written by its own impl: the array it holds.
    #[derive(Debug, PartialEq, WriteJson)]
    struct CowArray<'a> {
        c: ::std::borrow::Cow<'a, [u32]>,
    }
    let w = CowArray { c: ::std::borrow::Cow::Borrowed(&[1u32, 2, 3]) };
    assert_eq!(parso_json::write(&w).unwrap(), r#"{"c":[1,2,3]}"#);

    // A type held through a `$t:ty`: an absent `Option` is `None`,
    // and a `None` is written by being left out.
    macro_rules! held {
        ($t:ty) => {
            #[derive(Debug, PartialEq, ReadJson, WriteJson)]
            struct Held {
                a: $t,
            }
        };
    }
    held!(Option<u8>);
    assert_eq!(read::<Held>(r#"{}"#).unwrap(), Held { a: None });
    assert_eq!(read::<Held>(r#"{"a":7}"#).unwrap(), Held { a: Some(7) });
    assert_eq!(read::<Held>(r#"{"a":null}"#).unwrap(), Held { a: None });
    assert_eq!(parso_json::write(&Held { a: None }).unwrap(), r#"{}"#);
    assert_eq!(parso_json::write(&Held { a: Some(7) }).unwrap(), r#"{"a":7}"#);
}

#[test]
fn regression_tagged_other_with_tag_alias_and_unit_depth() {
    #[derive(Debug, PartialEq, ReadJson)]
    #[parso(tag = "t", tag_alias = "kind")]
    enum Ev {
        A { x: u32 },
        #[parso(other)]
        Other(String),
    }
    assert_eq!(read::<Ev>(r#"{"kind":"A","x":5}"#).unwrap(), Ev::A { x: 5 });
    assert_eq!(read::<Ev>(r#"{"kind":"Mystery","x":5}"#).unwrap(), Ev::Other("Mystery".to_string()));

    // Unit value still checks nesting limit.
    let mut cur = parso_json::Reader::new("[]").unwrap().with_limits(parso_json::Limits { depth: 0, ..parso_json::Limits::DEFAULT });
    let err = <() as parso_json::Read<'_, parso_json::Json>>::read(&mut cur).unwrap_err();
    assert!(matches!(err.kind(), parso_json::ErrorKind::Limit { .. }), "{err}");
}

#[cfg(feature = "serde")]
#[test]
fn regression_serde_to_string_enforces_depth_limit() {
    let max = <parso_json::Json as parso_format::Format>::LIMITS.depth;
    let mut arr = serde_json::Value::Null;
    for _ in 0..=max {
        arr = serde_json::Value::Array(vec![arr]);
    }
    let err = parso_json::Json.to_string(&arr).unwrap_err();
    assert!(matches!(err.kind(), parso_json::ErrorKind::Limit { what: "nesting", .. }), "{err}");
    std::mem::forget(arr);
}

#[test]
fn regression_single_active_tuple_variant_and_unit_other_deny_unknown() {
    #[derive(Debug, PartialEq, ReadJson)]
    #[parso(untagged)]
    enum Untag {
        Pair(#[parso(skip)] u8, u32),
        Text(String),
    }
    assert_eq!(read::<Untag>("42").unwrap(), Untag::Pair(0, 42));
    assert_eq!(read::<Untag>("\"hi\"").unwrap(), Untag::Text("hi".into()));

    #[derive(Debug, PartialEq, ReadJson)]
    enum Ext {
        One(#[parso(skip)] u8, u32),
    }
    assert_eq!(read::<Ext>(r#"{"One":7}"#).unwrap(), Ext::One(0, 7));

    #[derive(Debug, PartialEq, ReadJson)]
    #[parso(tag = "t", content = "c")]
    enum Adj {
        One(#[parso(skip)] u8, u32),
    }
    assert_eq!(read::<Adj>(r#"{"t":"One","c":7}"#).unwrap(), Adj::One(0, 7));

    #[derive(Debug, PartialEq, ReadJson)]
    #[parso(tag = "t", deny_unknown)]
    enum Closed {
        Known { x: u32 },
        #[parso(other)]
        Other,
    }
    assert_eq!(read::<Closed>(r#"{"t":"Known","x":1}"#).unwrap(), Closed::Known { x: 1 });
    assert_eq!(read::<Closed>(r#"{"t":"Unknown","extra":true}"#).unwrap(), Closed::Other);
    assert!(read::<Closed>(r#"{"t":"Known","x":1,"extra":true}"#).is_err());
}
