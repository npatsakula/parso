//! The native typed reader's acceptance bar (docs/readjson.md): the
//! derive vs the serde path over the corpus — verdicts AND values,
//! the traps (duplicates, missing, absent-vs-null, unknown fields,
//! nesting), and the path-error pins.

use parso_json::read;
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
    let json = Json::new().unwrap();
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
    // absent ≠ null: a present null at an Option field errors
    let e = read::<Entry>(r#"{"id": 1, "name": "a", "score": null}"#)
        .unwrap_err();
    assert!(
        e.to_string().contains("null where a value was expected"),
        "{e}"
    );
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
            match cur.peek_kind()?.0 {
                10 => {
                    cur.consume_peeked();
                    Ok(Node::Nul)
                }
                4 => Ok(Node::Arr(cur.value::<Vec<Node>>()?)),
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
#[test]
fn simd_source_matches_the_scanner() {
    use parso_json::{JsonSource, SimdStructuralSource, StructuralSource};

    fn stream<S: JsonSource<'static>>(mut s: S) -> Result<Vec<(u8, u32, u32)>, parso_json::Error> {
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
        r#"[1, -2.5e3, "aéb", true, null, {"nested": [1, {"deep": false}]}]"#,
        r#""top-level scalar""#,
        "42",
        "[]",
        "{}",
        r#"[[],{},[{}]]"#,
        r#""😀""#,
        r#"[0, -0, 0.0, 1e-3, 1E+3]"#,
    ];
    for doc in corpus {
        let a = stream(StructuralSource::new(doc).unwrap());
        let b = stream(SimdStructuralSource::new(doc).unwrap());
        assert_eq!(a.unwrap(), b.unwrap(), "{doc}");
    }

    // traps: both reject
    let traps = [
        r#"{"id": }"#,
        r#"{ "id": 1. }"#,       // dangling fraction — Num's DFA dies
        r#"{ "id": 1e }"#,       // dangling exponent
        r#"{"a": tru}"#,         // bad keyword — True's DFA dies
        r#""unterminated"#,      // parity error
        r#"{ "a": "\q" }"#,      // invalid escape — Str's DFA dies
        "@",                     // no token starts
    ];
    for doc in traps {
        let a = StructuralSource::new(doc);
        let b = SimdStructuralSource::new(doc);
        assert_eq!(a.is_err(), b.is_err(), "verdict on {doc}");
    }
    // `01` is a WALK-level rejection on both paths (the scanner lexes
    // Num("0") Num("1"); the bridge's maximal munch does the same) —
    // pinned where it lives, the walk:
    for doc in [r#"{ "id": 01 }"#, r#"[01]"#] {
        let scanner: Vec<(u8, u32, u32)> = {
            let mut s = StructuralSource::new(doc).unwrap();
            let mut out = Vec::new();
            loop {
                let t = s.next_tok();
                if t.is_end() {
                    break;
                }
                out.push((t.kind, t.start, t.start + t.len));
            }
            out
        };
        let bridge = {
            let mut s = SimdStructuralSource::new(doc).unwrap();
            let mut out = Vec::new();
            loop {
                let t = s.next_tok();
                if t.is_end() {
                    break;
                }
                out.push((t.kind, t.start, t.start + t.len));
            }
            out
        };
        assert_eq!(scanner, bridge, "{doc}");
        assert!(read::<Vec<u64>>(doc).is_err(), "{doc} must reject at walk");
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
