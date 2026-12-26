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
    impl ReadJson for Node {
        fn read<S: parso_json::JsonSource>(
            cur: &mut parso_json::JsonTyped<S>,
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
