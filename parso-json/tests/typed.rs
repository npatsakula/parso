//! The native typed reader's acceptance bar (docs/readjson.md): the
//! derive vs the serde path over the corpus — verdicts AND values,
//! the traps (duplicates, missing, absent-vs-null, unknown fields,
//! nesting), and the path-error pins.

use parso_json::read;
// the trait methods ride the core protocol now — the defining trait
// must be in scope for calls on the concrete sources
use parso_json::TokSource;
use parso_json::{Json, ReadJson};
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
fn native_reads_match_serde_values() {
    let json = Json::new();
    for doc in DOCS {
        let native: Result<Entry, _> = read(doc);
        let serde_path: Result<Entry, _> = json.parse(doc);
        match (&native, &serde_path) {
            (Ok(a), Ok(b)) => assert_eq!(a, b, "{doc}"),
            (Err(_), Err(_)) => {}
            (a, b) => panic!("verdict divergence on {doc}: {a:?} vs {b:?}"),
        }
    }
}

#[test]
fn traps_are_rejected_with_reasons() {
    // duplicate key
    let e = read::<Entry>(r#"{"id": 1, "id": 2, "name": "a"}"#).unwrap_err();
    assert!(e.to_string().contains("duplicate field `id`"), "{e}");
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
        assert!(e.to_string().contains("duplicate field `score`"), "{e}");
    }
    // a required field still refuses null
    assert!(read::<Entry>(r#"{"id": null, "name": "a"}"#).is_err());
    // type mismatch carries the path
    let e = read::<Entry>(r#"{"id": "x", "name": "a"}"#).unwrap_err();
    let msg = e.to_string();
    assert!(msg.contains("expected a number"), "{msg}");
    assert!(msg.contains("(path: .id)"), "{msg}");
    // trailing characters
    let e = read::<Entry>(r#"{"id": 1, "name": "a"} null"#).unwrap_err();
    assert!(e.to_string().contains("trailing"), "{e}");
    // malformed json passes the lexer error through
    let e = read::<Entry>(r#"{"id": }"#).unwrap_err();
    assert!(e.offset().is_some(), "{e}");
    // nesting limit is a layer — a recursive value type to go deep
    #[derive(Debug)]
    enum Node {
        Arr(Vec<Node>),
        Num(f64),
        Nul,
    }
    impl<'i> ReadJson<'i> for Node {
        fn read<S: parso_json::JsonSource<'i>>(
            cur: &mut parso_json::JsonTyped<'i, S>,
        ) -> Result<Node, parso_json::Error> {
            // A hand reader asks the grammar which production it is looking at.
            use parso_json::json_grammar::{Prod, choose_value};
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
    assert!(e.to_string().contains("nesting limit"), "{e}");
}

#[test]
fn array_paths_carry_indices() {
    #[derive(ReadJson)]
    #[derive(Debug)]
    struct Wrapper {
        items: Vec<Entry>,
    }
    let e = read::<Wrapper>(
        r#"{"items": [{"id": 1, "name": "a"}, {"id": "x", "name": "b"}]}"#,
    )
    .unwrap_err();
    let msg = e.to_string();
    assert!(msg.contains("expected a number"), "{msg}");
    assert!(msg.contains("(path: .items[1].id)"), "{msg}");
}

#[test]
fn unknown_fields_skip_at_the_token_level() {
    #[derive(Debug, PartialEq, ReadJson)]
    struct Small {
        #[field = "the_id"]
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
// The simd differential (feature-gated): the data-driven source vs
// the emitted scanner — spans and kinds equal on valid documents,
// verdicts equal on traps, BECAUSE both derive from the same token
// automata (the bridge verifies with the facts' DFAs; the scanner IS
// them). No grammar is re-described on either side.
#[cfg(feature = "simd")]
mod mask {
    use parso_json::{JsonSource, MaskSource, StructuralSource};

    fn stream<S: JsonSource<'static>>(
        mut s: S,
    ) -> Result<Vec<(u8, u32, u32)>, parso_json::Error> {
        let mut out = Vec::new();
        loop {
            let t = s.next_tok();
            if t.is_end() {
                if let Some(e) = s.take_sticky() {
                    return Err(e);
                }
                return Ok(out);
            }
            out.push((t.kind, t.start, t.start + t.len));
        }
    }

    #[test]
    fn mask_source_matches_the_scanner() {
        // The lazy mask source vs the compiled batch, stream-level:
        // spans and kinds equal on the corpus, full error equality on
        // every trap EXCEPT string bodies (the contract — see below).
        let corpus = [
            r#"{"id": 1, "name": "a", "tags": ["x", "y"], "active": true, "score": 1.5}"#,
            r#"[1, -2.5e3, "a\u00e9b", true, null, {"nested": [1, {"deep": false}]}]"#,
            r#""top-level scalar""#,
            "42",
            "[]",
            "{}",
            r#"[[],{},[{}]]"#,
            r#""\u00e0""#,
            r#"[0, -0, 0.0, 1e-3, 1E+3]"#,
            // escaped quotes: the parity math skips them
            r#"{"a": "x \"y\" z", "b": "tail\\"}"#,
        ];
        for doc in corpus {
            let a = stream(StructuralSource::new(doc).unwrap());
            let b = stream(MaskSource::new(doc).unwrap());
            assert_eq!(a.unwrap(), b.unwrap(), "{doc}");
        }

        // Traps the contract keeps at scan-time: values ride the
        // compiled core, so verdicts AND error text match exactly.
        // (Lex-level traps — `{"id": }` is a WALK-level rejection and
        // streams fine on both.)
        let traps = [
            r#"{ "id": 1. }"#,
            r#"{ "id": 1e }"#,
            r#"{"a": tru}"#,
            r#""unterminated"#,
            "1.",
            "1e",
            "@",
        ];
        for doc in traps {
            // The batch source lexes at CONSTRUCTION — its errors and
            // the mask stream's must agree.
            let a = StructuralSource::new(doc).and_then(stream);
            let b = MaskSource::new(doc).and_then(stream);
            match (a, b) {
                (Err(x), Err(y)) => {
                    assert_eq!(x.to_string(), y.to_string(), "{doc}");
                }
                r => panic!("divergence on {doc}: {r:?}"),
            }
        }

        // `01` is a WALK-level rejection on both paths (the mask's
        // value munch is the compiled core's — maximal munch parity).
        for doc in [r#"{ "id": 01 }"#, r#"[01]"#] {
            let a = StructuralSource::new(doc).and_then(stream).unwrap();
            let b = MaskSource::new(doc).and_then(stream).unwrap();
            assert_eq!(a, b, "{doc}");
        }
    }

    #[test]
    fn mask_source_contract_string_bodies_validate_at_read() {
        // THE CONTRACT (feature `simd`, documented on MaskSource):
        // string bodies are validated when read, not when scanned.
        // - an invalid escape in a READ field: still an error (the
        //   read's own unescape message family, not the scanner's);
        // - an invalid escape in a SKIPPED field: parses fine —
        //   simdjson's unread-fields-are-unvalidated, explicit.
        #[derive(parso_json::ReadJson, Debug, PartialEq)]
        struct A {
            a: String,
        }
        #[derive(parso_json::ReadJson, Debug, PartialEq)]
        struct B {
            b: String,
        }

        // read field, invalid escape: both sources reject...
        let doc = r#"{ "a": "\q" }"#;
        let batch = parso_json::read::<A>(doc).unwrap_err().to_string();
        let mut cur = parso_json::JsonTyped::new(
            MaskSource::new(doc).unwrap(),
        );
        let mask = cur.value::<A>().unwrap_err().to_string();
        assert!(batch.starts_with("syntax error at byte 7"), "{batch}");
        assert_ne!(batch, mask, "the message families differ by contract");
        assert!(mask.contains("escape") || mask.contains('\\'), "{mask}");

        // skipped field, invalid escape: the contract's payoff side.
        let doc = r#"{ "a": "ok", "b": "\q" }"#;
        assert!(
            parso_json::read::<A>(doc).is_err(),
            "the batch validates every string"
        );
        let mut cur =
            parso_json::JsonTyped::new(MaskSource::new(doc).unwrap());
        let mask = cur.value::<A>();
        assert_eq!(
            mask.unwrap(),
            A { a: "ok".into() },
            "the mask source never walks the skipped body"
        );
        let _ = B { b: String::new() };
    }
}

// ---------------------------------------------------------------------
// The fused cursor's differential (docs/fused-walk.md rung 1): the
// pull token stream must equal the emitted scanner's — spans, kinds,
// verdicts — because both derive from the same automata. Since rung
// (b) the fused path rides the COMPILED pull form (the same plan the
// batch `lex` walks), so this is the compiled-pull-vs-compiled-batch
// differential — and the traps pin full error equality (offset +
// rendered text), the pull form carrying the batch's error guarantee.
#[test]
fn fused_cursor_matches_the_scanner() {
    use parso_json::{FusedSource, JsonSource, StructuralSource};

    fn stream_scanner(doc: &str) -> Result<Vec<(u8, u32, u32)>, parso_json::Error> {
        let mut s = StructuralSource::new(doc)?;
        let mut out = Vec::new();
        loop {
            let t = s.next_tok();
            if t.is_end() {
                if let Some(e) = s.take_sticky() {
                    return Err(e);
                }
                return Ok(out);
            }
            out.push((t.kind, t.start, t.start + t.len));
        }
    }
    fn stream_fused(doc: &str) -> Result<Vec<(u8, u32, u32)>, parso_json::Error> {
        let mut s = FusedSource::new(doc)?;
        let mut out = Vec::new();
        loop {
            let t = s.next_tok();
            if t.is_end() {
                if let Some(e) = s.take_sticky() {
                    return Err(e);
                }
                return Ok(out);
            }
            out.push((t.kind, t.start, t.start + t.len));
        }
    }

    let corpus = [
        r#"{"id": 1, "name": "a", "tags": ["x", "y"], "active": true, "score": 1.5}"#,
        r#"[1, -2.5e3, "a\tb", true, null, {"nested": [1, {"deep": false}]}]"#,
        r#""top""#,
        "42",
        "[]",
        "{}",
        r#"[[],{},[{}]]"#,
        r#""😀""#,
        r#"[0, -0, 0.0, 1e-3, 1E+3]"#,
        r#"{ "id": 01 }"#, // walk-level rejection on both (two Num tokens)
    ];
    for doc in corpus {
        assert_eq!(
            stream_scanner(doc).unwrap(),
            stream_fused(doc).unwrap(),
            "{doc}"
        );
    }

    // traps: full error equality — the compiled pull form reports the
    // engine's own LexError through the same mapping the batch paths
    // use, so text and offset must match token for token.
    let traps = [
        r#"{"id": }"#,
        r#"{ "id": 1. }"#,
        r#"{ "id": 1e }"#,
        r#"{"a": tru}"#,
        r#""unterminated"#,
        r#"{ "a": "\q" }"#,
        "@",
    ];
    for doc in traps {
        let a = stream_scanner(doc);
        let b = stream_fused(doc);
        match (&a, &b) {
            (Ok(x), Ok(y)) => assert_eq!(x, y, "{doc}"),
            (Err(x), Err(y)) => {
                assert_eq!(x.offset(), y.offset(), "offset on {doc}");
                assert_eq!(x.to_string(), y.to_string(), "text on {doc}");
            }
            _ => panic!("verdict divergence on {doc}: {a:?} vs {b:?}"),
        }
    }
}

// ---------------------------------------------------------------------
// The reversibility law (docs/writejson.md — the original's print
// contract): totality plus section — for every value the tier reads,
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
    #[tag = "kind"]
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
    let json = parso_json::Json::new();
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
    let json = parso_json::Json::new();
    // (doc, expected substring of OUR message)
    let traps: &[(&str, &str)] = &[
        ("42", "expected an enum"),
        ("[1]", "expected an enum"),
        ("", "expected a value, found end of input"),
        ("{}", "expected a variant name"),
        (r#"{"Circle"}"#, "expected ':' after variant name"),
        // non-unit name in the bare-string form
        (r#""Circle""#, "expected a unit variant"),
        (r#""Rect""#, "expected a unit variant"),
        // unit name in the object form
        (r#"{"Unit":null}"#, "expected a newtype variant"),
        // multi-entry objects die at the comma
        (
            r#"{"Circle":1,"Rect":{"w":1,"h":2}}"#,
            "expected '}'",
        ),
        // tuple payload kind and arity
        (r#"{"Pair":1}"#, "expected '['"),
        (r#"{"Pair":[]}"#, "invalid length 0, expected 2 elements"),
        (r#"{"Pair":[1]}"#, "invalid length 1, expected 2 elements"),
        (r#"{"Pair":[1 2]}"#, "expected ',' or ']'"),
        (r#"{"Pair":[1,"x",3]}"#, "expected ']'"),
        // struct payload kind
        (r#"{"Rect":[]}"#, "expected '{'"),
        // unknown variants, both forms
        (r#""Nope""#, "unknown variant `Nope`"),
        (
            r#"{"Nope":1}"#,
            "unknown variant `Nope`, expected one of",
        ),
        // struct-variant body traps ride the shared walk
        (r#"{"Rect":{"w":1}}"#, "missing field `h`"),
        (r#"{"Rect":{"w":1,"w":2,"h":3}}"#, "duplicate field `w`"),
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
            "unknown variant `Nope`"
                | "unknown variant `Nope`, expected one of"
                | "invalid length 0, expected 2 elements"
                | "invalid length 1, expected 2 elements"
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
    enum Deep {
        N(Box<Deep>),
    }
    let doc = format!("{}{}", "{\"N\":".repeat(200), "1".repeat(0));
    let doc = format!("{doc}{}", "}".repeat(200));
    let err = parso_json::read::<Deep>(&doc).unwrap_err().to_string();
    assert!(
        err.contains("nesting limit"),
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
    assert!(err.contains("nesting limit"), "tree depth: {err}");
}

#[test]
fn enum_variant_names_carry_in_paths() {
    // The tag frame keys the path: `.shape.Rect.w` — the maintained
    // (fused) and reconstructed (batch) paths agree.
    #[derive(parso_json::ReadJson, Debug)]
    struct Holder {
        shape: Shape,
    }
    let err = parso_json::read::<Holder>(
        r#"{"shape": {"Rect": {"w": "x", "h": 1}}}"#,
    )
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("(path: .shape.Rect.w)"),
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
         "invalid length 1, expected 2 elements"),
        (r#"{"pair":[7,"x",9],"zero":[],"nested":[],"opt":null}"#,
         "expected ']'"),
        (
            r#"{"pair":[7,"x"],"zero":[],"nested":[["a"]],"opt":null}"#,
            "invalid length 1, expected 2 elements",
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
}

// ---------------------------------------------------------------------
// Untagged enums (serde's semantics, json-specific by construction:
// self-delimiting values + exact re-scan from a start offset — the
// format properties binary formats may lack; recorded in the docs).
// The rewind (position, depth, frames, sticky) is what the protocol
// needed: checkpoint/rewind on JsonTyped, clear_sticky and
// frame-truncate on the maintained-frame sources.
#[derive(
    parso_json::ReadJson,
    parso_json::WriteJson,
    Clone,
    Debug,
    PartialEq,
)]
#[untagged]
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
// `Nested` is opaque to the derive-time analysis (one macro cannot
// see another's payloads) — the user knows `{"k":9}` never reads as
// f64 or a Vec, so the opt-out carries that knowledge explicitly.
#[untagged]
#[allow_undecided]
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
        // the fused source: same values, same verdicts
        let mut cur = parso_json::JsonTyped::new(
            parso_json::FusedSource::new(doc).unwrap(),
        );
        let fused: Event = cur.value().unwrap();
        assert_eq!(fused.payload, want, "fused on {doc}");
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
            "no variant of untagged enum `IntOrStr` matched (tried 2)"
        ),
        "{err}"
    );
    let err = parso_json::read::<Many>(r#"[{"k":1}]"#)
        .unwrap_err()
        .to_string();
    assert!(err.contains("no variant of untagged enum `Many` matched"), "{err}");

    // write: the payload alone, no tag
    assert_eq!(parso_json::write(&IntOrStr::Int(5)).unwrap(), "5");
    assert_eq!(
        parso_json::write(&IntOrStr::Text("x".into())).unwrap(),
        r#""x""#
    );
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
    #[rename_all = "camelCase"]
    struct Image {
        image_url: String,
        created_at: u64,
        #[default]
        cache_tag: String,
        #[alias = "legacyName"]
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
    // (underscore-only segmentation: `content_type` → content-type;
    // `ContentType` would lowercase to `contenttype` — serde's
    // documented rule, ours for determinism)
    #[rename_all = "kebab-case"]
    enum Header {
        Content_type(String),
        #[field = "empty"]
        Nothing {},
    }
    let h = Header::Content_type("json".into());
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
    #[deny_unknown]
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
// #[tag = "…"] internally tagged enums: the tag key names the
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
    #[tag = "type"]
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
    let mut cur = parso_json::JsonTyped::new(
        parso_json::FusedSource::new(doc).unwrap(),
    );
    let fused: Drawing = cur.value().unwrap();
    assert_eq!(fused, d, "the fused source rewinds exactly");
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
    #[tag = "kind"]
    #[rename_all = "kebab-case"]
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
    #[tag = "t"]
    enum Cfg {
        Old {
            #[alias = "legacy"]
            v: u8,
            #[default]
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
    #[deny_unknown]
    #[tag = "t"]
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
    assert!(err.contains("duplicate field `type`"), "{err}");
    let err = parso_json::read::<Figure>(r#"{"w":3}"#)
        .unwrap_err()
        .to_string();
    assert!(err.contains("missing field `type`"), "{err}");
    let err = parso_json::read::<Figure>(r#"{"type":"Tri"}"#)
        .unwrap_err()
        .to_string();
    assert!(err.contains("unknown variant `Tri`"), "{err}");
    assert!(err.contains("`Rect`, `Circle`, `Point`"), "{err}");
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
    // the traps hold through the fused source too (the lazy cursor
    // surfaces the same sticky/rewind state) — strings equal, except
    // the trailing-comma row: there the error fires AFTER the `}`
    // token was pulled, so the batch's index-one-past reconstruction
    // has already popped the object while the maintained frame still
    // holds it — a preexisting source-mechanics divergence (the
    // object walk's own trailing-comma trap has the same shape);
    // verdicts still agree
    for doc in [
        r#"{"type":"Rect","w":3,"h":4,"type":"Circle"}"#,
        r#"{"w":3}"#,
        r#"{"type":"Tri"}"#,
        r#"{"type":3}"#,
        r#""Rect""#,
        r#"{"type":"Rect","w":3,"h":4,"type":"Circle","r":1}"#,
    ] {
        let structural = parso_json::read::<Figure>(doc)
            .unwrap_err()
            .to_string();
        let mut cur = parso_json::JsonTyped::new(
            parso_json::FusedSource::new(doc).unwrap(),
        );
        let fused: Result<Figure, _> = cur.value();
        assert_eq!(fused.unwrap_err().to_string(), structural, "{doc}");
    }
    let structural = parso_json::read::<Figure>(r#"{"type":"Rect",}"#)
        .unwrap_err()
        .to_string();
    let mut cur = parso_json::JsonTyped::new(
        parso_json::FusedSource::new(r#"{"type":"Rect",}"#).unwrap(),
    );
    let fused: Result<Figure, _> = cur.value();
    assert!(
        fused.unwrap_err().to_string().starts_with(
            &structural.split(" (path").next().unwrap().to_string()
        ),
        "verdict parity on the trailing comma"
    );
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
        assert!(e.contains("duplicate key `a`"), "{e}");
        let e = read::<HashMap<String, u32>>(doc).unwrap_err().to_string();
        assert!(e.contains("duplicate key `a`"), "{e}");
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
        let ours: Nullable = read(doc).unwrap();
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
    let by_grammar = parso_json::JsonGrammar::new().unwrap();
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
    use parso_json::{JsonTyped, StructuralSource};
    fn keys(doc: &str) -> Result<Vec<String>, parso_json::Error> {
        let mut cur = JsonTyped::new(StructuralSource::new(doc)?);
        let mut out = Vec::new();
        if cur.begin_object()? {
            while let Some(k) = cur.next_key()? {
                out.push(cur.decode_key(k)?);
                cur.skip_value()?;
            }
        }
        match cur.next_token()? {
            None => Ok(out),
            Some(_) => Err(cur.error_here("trailing")),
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
    fn msg<T: for<'i> ReadJson<'i> + std::fmt::Debug>(doc: &str) -> String {
        read::<T>(doc).unwrap_err().to_string()
    }
    for (doc, want) in [
        (r#"{1}"#, "expected a string key or '}', found `1`"),
        (r#"{"id":1,}"#, "expected a string key, found `}`"),
        (r#"{"id":1,2}"#, "expected a string key, found `2`"),
        (r#"{"id":1 "tags":[]}"#, "expected ',' or '}', found `\\\"tags\\\"`"),
        (r#"{"id" 1}"#, "expected ':', found `1`"),
        (r#"{"tags":[1 2]}"#, "expected ',' or ']', found `2`"),
        (r#"{"tags":[1,]}"#, "expected a number, found `]`"),
        (r#"{"pair":[1 2]}"#, "expected ',' or ']', found `2`"),
        (r#"{"x":[1 2]}"#, "expected ',' or ']'"),
    ] {
        let got = msg::<P>(doc);
        assert!(got.contains(want), "{doc}: {got}");
    }
    for (doc, want) in [
        (r#"{1}"#, "expected a string key or '}', found `1`"),
        (r#"{"a":1,}"#, "expected a string key, found `}`"),
        (r#"{"a":1 "b":2}"#, "expected ',' or '}', found `\\\"b\\\"`"),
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
        (r#"{"a":1 "b":2}"#, "expected ',' or '}', found `\\\"b\\\"`"),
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
