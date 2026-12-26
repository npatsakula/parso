//! `skip_value` is the grammar's recognizer for `value`, emitted by `grammar!`, reading
//! the scan's kinds alone. It must be the grammar: what it passes over is a value by the
//! LR tables, and a document that is a value is passed over whole.

use parso_json::Reader;
use proptest::prelude::*;

/// The skip against the LR tables on the same kinds.
fn is_the_grammar(doc: &str) {
    let kinds = parso_json::grammar::json::token::structural(doc).unwrap().kinds;
    let is_value = |k: &[u8]| parso_json::grammar::json::grammar::parse_kinds(k, &mut Vec::new()).is_ok();
    let mut cur = Reader::new(doc).unwrap();
    match cur.skip_value() {
        Ok(()) => assert!(is_value(&kinds[..cur.pos()]), "skipped {} tokens of {doc:?}", cur.pos()),
        // A value is never the proper prefix of another, so a refusal means the
        // document isn't one either, nor is any prefix of it.
        Err(e) => {
            for n in 0..=kinds.len() {
                assert!(!is_value(&kinds[..n]), "refused {doc:?} ({e}), and {n} tokens are a value");
            }
        }
    }
    if is_value(&kinds) {
        let mut cur = Reader::new(doc).unwrap();
        assert!(cur.skip_value().is_ok() && cur.pos() == kinds.len(), "{doc:?} is a value");
    }
}

fn agree(doc: &str) {
    if parso_json::grammar::json::token::structural(doc).is_ok() {
        is_the_grammar(doc);
    }
}

#[test]
fn malformed_sequences() {
    for doc in [
        "", " ", "1", "null", "\"a\"", "[", "]", "{", "}", ",", ":", "[]", "{}", "[[]", "[]]",
        "[1 2 :]", "}", "{\"a\":1}}", "[1,]", ",,1", ":[]", ",]", "[}", "{]", "[1}2", "{\"a\" 1",
        "true false", "[[[[", "]]]]",
    ] {
        agree(doc);
    }
}

/// Long lists at every depth, closed right, closed wrong, cut short and followed by more.
#[test]
fn closes_around_every_chunk_boundary() {
    for depth in 1..=20 {
        for filler in 0..=70 {
            let doc = format!("{}{}{}{}", "[".repeat(depth), "1,".repeat(filler), "2", "]".repeat(depth));
            agree(&doc);
            agree(&format!("{doc} 7"));
            agree(&format!("{doc}]"));
            agree(&doc[..doc.len() - 1]);
            let mixed = format!("{}{}{}", "[".repeat(depth), "[],".repeat(filler), "]".repeat(depth));
            agree(&mixed);
            let swapped = format!("{}{}{}", "{".repeat(depth), "\"k\":1,".repeat(filler), "]".repeat(depth));
            agree(&swapped);
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4096))]

    #[test]
    fn any_token_sequence(toks in proptest::collection::vec(
        prop_oneof![
            4 => Just("["), 4 => Just("]"), 2 => Just("{"), 2 => Just("}"),
            3 => Just(","), 1 => Just(":"), 3 => Just("1"), 2 => Just("\"s\""),
            1 => Just("true"), 1 => Just("null"), 1 => Just("false"),
        ],
        0..120,
    )) {
        agree(&toks.join(" "));
    }

    #[test]
    fn a_lex_error_after_a_prefix(n in 0usize..80, close in 0usize..40) {
        let doc = format!("[{}{}@", "1,".repeat(n), "]".repeat(close));
        agree(&doc);
    }
}

#[test]
fn skip_value_enforces_depth_limit() {
    let limits = parso_json::Limits { depth: 2, ..parso_json::Limits::DEFAULT };
    let mut ok_cur = parso_json::Reader::new("[[1]]").unwrap().with_limits(limits);
    ok_cur.skip_value().unwrap();

    let mut deep_cur = parso_json::Reader::new("[[[1]]]").unwrap().with_limits(limits);
    let err = deep_cur.skip_value().unwrap_err();
    assert!(matches!(err.kind(), parso_json::ErrorKind::Limit { what: "nesting", limit: 2 }), "{err}");
}
