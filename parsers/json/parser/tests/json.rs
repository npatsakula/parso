//! JSON-on-parso against serde_json as the oracle: same documents in,
//! equal values out, and round trips through the reversible printer.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde::Serialize;

/// A lexer of one mode by its IR, its refusal the one such a lexer gives.
fn by_ir(ir: &parso_core::ir::LexIr, input: &str) -> Result<Vec<parso_core::lex::Spanned>, parso_core::lex::LexError> {
    ir.spans(input).map_err(|e| match e {
        parso_core::modes::ModedLexError::Stuck(e) => e,
        e => panic!("{e}"),
    })
}

fn json() -> parso_json::Json {
    parso_json::Json
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Point {
    x: i64,
    y: i64,
    tag: Option<String>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize, parso_json::WriteJson)]
enum Shape {
    Circle(f64),
    Rect { w: u64, h: u64 },
    Unit,
    Pair(i32, String),
}

/// The grammar rides the LR tables, not the span forest.
#[test]
fn the_grammar_is_lr() {
    assert!(parso_json::grammar::json::grammar::grammar().checked(&parso_json::grammar::json::grammar::START).unwrap().lr().is_some());
}

const DOCS: &[&str] = &[
    "null",
    "true",
    "false",
    "0",
    "-0",
    "42",
    "-17",
    "3.25",
    "-2.5e10",
    "1e-3",
    "0.1",
    "\"\"",
    "\"hello\"",
    "\"a\\nb\\t\\\"\\\\\\/\"",
    "\"\\u0041\\u00e9\\u4e2d\"",
    "\"\\uD83D\\uDE00\"", // surrogate pair
    "[]",
    "[1,2,3]",
    "[1,[2,[3,[]]],null]",
    "{}",
    "{\"a\":1}",
    "{\"a\": {\"b\": [true, false, null]}}",
    " { \"x\" : 1 , \"y\" : [ 2 , 3.5 ] } ",
    "\"é中😀\"", // raw non-ASCII, no escapes
];

#[test]
fn typed_deserialization() {
    let p: Point = json().parse(
        "{ \"x\" : 1 , \"y\" : -2 , \"tag\" : \"hi\" , \"extra\" : null }",
    )
    .unwrap();
    assert_eq!(
        p,
        Point { x: 1, y: -2, tag: Some("hi".to_string()) }
    );

    let nums: Vec<f64> = json().parse("[1.5, 2, -3e0]").unwrap();
    assert_eq!(nums, vec![1.5, 2.0, -3.0]);

    let mut map: BTreeMap<String, u64> =
        json().parse("{\"one\": 1, \"two\": 2}").unwrap();
    assert_eq!(map.remove("two"), Some(2));

    let s: Option<String> = json().parse("null").unwrap();
    assert_eq!(s, None);
}

#[test]
fn enums_round_trip() {
    for shape in [
        Shape::Circle(2.5),
        Shape::Rect { w: 3, h: 4 },
        Shape::Unit,
    ] {
        let text = json().to_string(&shape).unwrap();
        let back: Shape = json().parse(&text).unwrap();
        assert_eq!(back, shape, "via {text}");
    }
    // serde_json-compatible externally tagged forms parse too.
    let c: Shape = json().parse("{ \"Circle\" : 1.5 }").unwrap();
    assert_eq!(c, Shape::Circle(1.5));
    let u: Shape = json().parse("\"Unit\"").unwrap();
    assert_eq!(u, Shape::Unit);
}

#[test]
fn floats_keep_floatness() {
    let text = json().to_string(&serde_json::json!({"a": 1.0, "b": [0.5, 2.0]})).unwrap();
    let back: serde_json::Value = json().parse(&text).unwrap();
    assert!(back["a"].is_f64());
    assert!(back["b"][1].is_f64());
    assert_eq!(back["a"], serde_json::json!(1.0));
}

#[test]
fn syntax_errors_carry_byte_offsets() {
    // Invalid escape: fails at LEX time. The offset is where the failed
    // token *started* (the string opens at 0 and dies at the `q`).
    let err = json().parse::<serde_json::Value>("\"a\\q\"").unwrap_err();
    assert!(err.to_string().contains("byte 0"), "got: {err}");

    // Bare minus is not a token: '[' is consumed, then stuck at byte 1.
    let err = json().parse::<serde_json::Value>("[-]").unwrap_err();
    assert!(err.to_string().contains("byte 1"), "got: {err}");

    // Leading zeros lex as two numbers and fail structurally.
    assert!(json().parse::<serde_json::Value>("[01]").is_err());

    // Structural errors: no parse.
    assert!(json().parse::<serde_json::Value>("[1,]").is_err());
    assert!(json().parse::<serde_json::Value>("{\"a\":}").is_err());
    assert!(json().parse::<serde_json::Value>("[1] 2").is_err());
    assert!(json().parse::<serde_json::Value>("").is_err());
}

#[test]
fn ast_path_names_what_was_expected() {
    let by_grammar = parso_json::grammar::JsonGrammar::new().unwrap();
    // The LR failures render from the action-table row: friendly names
    // for the JSON vocabulary, the offending byte, capped lists.
    let err = by_grammar.parse_ast("[1,]").unwrap_err().to_string();
    assert!(
        err.contains("syntax error at byte 3: expected") && err.contains("found `]`"),
        "got: {err}"
    );
    let err = by_grammar.parse_ast("[1] 2").unwrap_err().to_string();
    assert!(
        err.contains("expected end of input, found `2`"),
        "got: {err}"
    );
    let err = by_grammar.parse_ast("{\"a\" 1}").unwrap_err().to_string();
    assert!(
        err.contains("byte 5: expected ':', found `1`"),
        "got: {err}"
    );
    let err = by_grammar.parse_ast("[1,2").unwrap_err().to_string();
    assert!(
        err.contains("expected ',' or ']', found end of input"),
        "got: {err}"
    );
}

/// The grammar's tree nests no deeper than the readers read, and a
/// document past that is refused on a small stack; 100,000 levels made
/// a tree whose drop took the main thread's stack down.
#[test]
fn ast_path_holds_to_the_nesting_limit() {
    let by_grammar = parso_json::grammar::JsonGrammar::new().unwrap();
    let deep = |n: usize| format!("{}{}", "[".repeat(n), "]".repeat(n));
    let max = <parso_json::Json as parso_json::Format>::LIMITS.depth;
    assert!(by_grammar.parse_ast(&deep(max)).is_ok());
    assert_eq!(by_grammar.parse_ast(&deep(max + 1)).unwrap_err().to_string(), format!("nesting past the limit of {max} at byte {max}"));
    std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(move || assert!(by_grammar.parse_ast(&deep(100_000)).is_err()))
        .unwrap()
        .join()
        .unwrap();
}

/// `pretty` lays text out no deeper than the readers read: an indent a
/// level made 16,000 opening brackets into 16,000 lines of up to 16,000
/// indents each.
#[test]
fn pretty_holds_to_the_nesting_limit() {
    let max = <parso_json::Json as parso_json::Format>::LIMITS.depth;
    assert!(parso_json::pretty(&"[".repeat(max), "  ").is_ok());
    for n in [1_000, 4_000, 16_000] {
        let err = parso_json::pretty(&"[".repeat(n), "  ").unwrap_err();
        assert_eq!(err.to_string(), format!("nesting past the limit of {max} at byte {max}"));
    }
}

#[test]
fn serialization_rejects_non_json() {
    assert!(json().to_string(&f64::NAN).is_err());
    assert!(json().to_string(&f64::INFINITY).is_err());
}

#[test]
fn streaming_agrees_with_the_ast_path() {
    let by_grammar = parso_json::grammar::JsonGrammar::new().unwrap();
    // The streaming deserializer and the LR/AST parser are the same
    // language: every document (and every malformed one) must get the
    // same accept/reject verdict from both.
    let json = parso_json::Json;
    let mut inputs: Vec<&str> = DOCS.to_vec();
    inputs.extend_from_slice(&[
        "[1,]", "{\"a\":}", "[1] 2", "", "[-]", "\"a\\q\"", "{", "}", "[",
        "{\"a\" 1}", "{\"a\":1,}", "tru", "01", "   ", "[[[]]]",
        // Number maximal-munch traps: partial exponents and fractions
        // backtrack to the longest valid number and then fail on the
        // remainder, exactly like the per-byte engine.
        "[1e]", "[1e+]", "[1.]", "[0.5e]", "[01]", "[1e5x]", "[- 1]",
        "[1.x]", "[0x1]", "[1__2]",
        // String traps: unterminated, trailing escape, lone quotes.
        "[\"abc", "[\"abc\\", "\"", "[\"a\\qb\"]", "[\"\"]",
        // Keyword near-misses.
        "[truu]", "[falsee]", "[nul]",
    ]);
    for input in inputs {
        let ast_ok = by_grammar.parse_ast(input).is_ok();
        let stream_ok = json.parse::<serde_json::Value>(input).is_ok();
        assert_eq!(
            ast_ok, stream_ok,
            "accept/reject divergence on {input:?}"
        );
    }
}

#[test]
fn nesting_limit_guards_untrusted_input() {
    let json = parso_json::Json;
    // 100 deep parses; 200 exceeds the default limit of 128 — an
    // error, not a stack overflow.
    let ok = format!("{}{}", "[".repeat(100), "]".repeat(100));
    assert!(json.parse::<serde_json::Value>(&ok).is_ok());
    let deep = format!("{}{}", "[".repeat(200), "]".repeat(200));
    let err = json.parse::<serde_json::Value>(&deep).unwrap_err();
    assert!(err.to_string().contains("nesting past the limit of 128"), "got: {err}");

    // Object-form enums nest through deserialize_enum too.
    let mut enum_deep = String::new();
    for _ in 0..200 {
        enum_deep.push_str("{ \"V\" : ");
    }
    enum_deep.push('1');
    for _ in 0..200 {
        enum_deep.push('}');
    }
    assert!(json.parse::<serde_json::Value>(&enum_deep).is_err());

    // Configurable.
    let generous = parso_json::Limits::depth(300);
    assert!(parso_json::Json.parse_with::<serde_json::Value>(&deep, generous).is_ok());
}

#[test]
fn borrowed_fields_parse_zero_copy() {
    // The one allocation bucket the engine doesn't require: owned
    // `String` fields are the target type's choice. `&'de str` fields
    // borrow straight from the input when escape-free (and this
    // document is), so a record with three strings allocates nothing.
    #[derive(Deserialize)]
    #[allow(dead_code)]
    struct Borrowed<'a> {
        name: &'a str,
        a: &'a str,
        b: &'a str,
    }

    let doc = r#"[{"name":"user1","a":"x","b":"y"}]"#;
    let json = json();
    let v: Vec<Borrowed<'_>> = json.parse(doc).unwrap();
    // Point into the input: zero-copy.
    assert!(v[0].name.as_ptr() >= doc.as_ptr(), "borrowed from input");
    assert!(v[0].name.as_ptr() < doc.as_ptr().wrapping_add(doc.len()), "borrowed from input");
    assert_eq!(v[0].name, "user1");
}


#[test]
fn generated_scanner_agrees_with_checked_engine() {
    // The lexer!-generated scanner must agree byte-for-byte with the
    // runtime table engine (spans, kinds, error offsets).
    let engine = parso_core::ir::LexIr::of_text(&parso_json::grammar::json::token::lexer()).unwrap();
    let mut docs: Vec<&str> = DOCS.to_vec();
    docs.extend_from_slice(&[
        "[1,]", "{\"a\":}", "[1] 2", "", "[-]", "\"a\\q\"", "{", "}",
        "[", "{\"a\" 1}", "{\"a\":1,}", "tru", "01", "   ", "[[[]]]",
    ]);
    for doc in &docs {
        let generated = parso_json::grammar::scan(doc);
        let runtime = by_ir(&engine, doc);
        match (generated, runtime) {
            (Ok(a), Ok(b)) => {
                assert_eq!(a.len(), b.len(), "count on {doc:?}");
                for (x, y) in a.iter().zip(b.iter()) {
                    assert_eq!((x.kind, x.start, x.len), (y.kind, y.start, y.len), "span on {doc:?}");
                }
            }
            (Err(e1), Err(e2)) => assert_eq!(e1, e2, "error on {doc:?}"),
            (a, b) => panic!("verdict on {doc:?}: {a:?} vs {b:?}"),
        }
    }
}

// ---------------------------------------------------------------------
// The decode table pinned to the DSL's own recognizer: `unescape`
// doubles as the read-time validator under the mask tier's lazy
// contract (feature `simd` — string bodies validate when READ), so
// the escape set must agree with the Str automaton the DSL describes.
// For every escape byte: `"\X"` lexes as one token IFF unescape
// accepts `\X`. No hand-written list on either side — the automaton
// drives the whole enumeration.
#[test]
fn unescape_agrees_with_the_str_automaton() {
    let engine = parso_core::ir::LexIr::of_text(&parso_json::grammar::json::token::lexer()).unwrap();

    let lexes_one = |doc: &str| -> bool {
        by_ir(&engine, doc)
            .map(|t| t.len() == 1)
            .unwrap_or(false)
    };

    // every ASCII byte as the escape continuation
    for b in 0u8..0x80 {
        let c = char::from_u32(b as u32).unwrap();
        let doc = format!("\"\\{c}\"");
        let body = format!("\\{c}");
        let dfa_ok = lexes_one(&doc);
        let dec = parso_json::__private::unescape(&body);
        assert_eq!(
            dfa_ok,
            dec.is_ok(),
            "escape \\{c:?}: automaton={dfa_ok}, decode={dec:?}"
        );
    }

    // the \u form: hex accepted by both, truncated/non-hex by neither
    // — EXCEPT the deliberate layering below (form vs character), so
    // the table carries the two verdicts separately.
    for (form, dfa_ok, dec_ok) in [
        ("\\u0041", true, true),
        ("\\u00e9", true, true),
        ("\\ud83d", true, false), // lone leading surrogate: form yes, character no
        ("\\u00g0", false, false),
        ("\\u0", false, false),
    ] {
        assert_eq!(
            lexes_one(&format!("\"{form}\"")),
            dfa_ok,
            "automaton on {form}"
        );
        assert_eq!(
            parso_json::__private::unescape(form).is_ok(),
            dec_ok,
            "decode on {form}"
        );
    }

    // The one deliberate layering, documented: the automaton validates
    // the FORM (4 hex digits — `\ud800` scans on every source); the
    // decode layer validates the CHARACTER (a lone leading surrogate
    // is not a scalar value) — at READ, on every source, because the
    // batch read path unescapes too. Not a divergence between sources.
    assert!(lexes_one("\"\\ud800\""));
    assert!(parso_json::__private::unescape("\\ud800").is_err());
    assert!(parso_json::__private::unescape("\\ud800\\udc00").is_ok());
}

// ---------------------------------------------------------------------
// The write side's escape pins: every escaped string relexes to one
// Str token and decodes back to the payload (the payload-level
// print∘lex law), and no raw control byte ever ships (the policy
// half — the body class admits them, the writer must not emit them).
#[test]
fn escaped_strings_relex_and_decode_back() {
    let json = json();
    let mut payloads: Vec<String> = vec![
        String::new(),
        "clean".into(),
        "with \"quotes\"".into(),
        "back\\slash".into(),
        "slash/kept raw".into(),
        "é中😀".into(),
        "mixed \" \\ / é".into(),
    ];
    for b in 0..0x20u8 {
        payloads.push((b as char).to_string());
    }
    // a couple of pseudo-random soups
    let mut v = 0x9e37_79b9_7f4a_7c15u64;
    for _ in 0..4 {
        let mut s = String::new();
        for _ in 0..24 {
            v = v.wrapping_mul(6364136223846793005).wrapping_add(1);
            let c = char::from_u32(((v >> 33) % 0x300) as u32)
                .unwrap_or('x');
            s.push(c);
        }
        payloads.push(s);
    }
    for p in &payloads {
        let doc = json.to_string(p).unwrap();
        // one Str token
        let toks = parso_json::grammar::scan(&doc).unwrap();
        assert_eq!(toks.len(), 1, "token count for {p:?} -> {doc}");
        assert_eq!(toks[0].kind, 0, "the Str kind for {p:?}");
        // no raw control bytes anywhere in the output
        for &b in doc.as_bytes() {
            assert!(
                b >= 0x20,
                "raw control {b:#04x} in output for {p:?}: {doc:?}"
            );
        }
        // decode back to the payload
        let body = &doc[1..doc.len() - 1];
        let back = parso_json::__private::unescape(body).unwrap();
        assert_eq!(back, p.as_str(), "round trip for {p:?}");
    }
}

// ---------------------------------------------------------------------
// The write tier's byte pin: the `WriteJson` derive == the serde `Ser`
// over the derive's surface (bench-shaped records, floats, error
// parity, the None-field skip). Composed with the in-crate
// `streaming_matches_print_reference` (Ser == the grammar reference
// path), this is the three-way pin: derive == Ser == reference.
#[test]
fn writejson_derive_matches_the_serde_path() {
    use std::borrow::Cow;

    #[derive(serde::Serialize, parso_json::WriteJson, Clone, Debug)]
    struct Rec {
        id: u64,
        name: String,
        note: Option<String>,
        tags: Vec<String>,
        active: bool,
        score: f64,
        small: i32,
        cow: Cow<'static, str>,
    }

    let recs = |note: Option<String>| vec![
        Rec {
            id: 7,
            name: "a\"b\\c\nd".into(),
            note: note.clone(),
            tags: vec!["x".into(), "é中".into(), String::new()],
            active: true,
            score: 1.5,
            small: -17,
            cow: Cow::Borrowed("borrowed"),
        },
        Rec {
            id: 0,
            name: String::new(),
            note,
            tags: Vec::new(),
            active: false,
            score: -2.5e10,
            small: 0,
            cow: Cow::Owned("owned".into()),
        },
    ];

    let json = json();
    // Byte-equality on the SHARED surface: Some fields (and every
    // non-Option field) — both paths spell them identically.
    for note in [Some("n".to_string()), Some("a\"b".into())] {
        let v = recs(note.clone());
        assert_eq!(
            parso_json::write(&v).unwrap(),
            json.to_string(&v).unwrap(),
            "derive vs serde path (note={note:?})"
        );
    }
    // None: the documented contract divergence — serde emits null,
    // the derive writes ABSENT (the section law; pinned below).
    let v = recs(None);
    let ser = json.to_string(&v).unwrap();
    assert!(ser.contains("\"note\":null"), "serde keeps null: {ser}");

    // floats: the .0 rule and the extremes share ONE write_f64
    for f in [0.0, -0.0, 3.25, -2.5e10, 1e-3, 5e-324, f64::MAX, 1.0] {
        assert_eq!(
            parso_json::write(&f).unwrap(),
            json.to_string(&f).unwrap(),
            "float {f}"
        );
    }
    // error parity: non-finite rejected with the same message
    assert_eq!(
        parso_json::write(&f64::NAN).unwrap_err().to_string(),
        json.to_string(&f64::NAN).unwrap_err().to_string(),
    );

    // The Option-field asymmetry, byte-level: None writes ABSENT
    // (read takes absent and null alike as None; the serde path keeps
    // null and is pinned equal above on Some).
    let none = parso_json::write(&recs(None)).unwrap();
    assert!(!none.contains("null"), "None fields write absent: {none}");
    assert!(!none.contains("note"), "None fields write absent: {none}");

    // Enums: all four externally tagged forms, byte-equal to the
    // serde Ser (and transitively to the grammar-reference print).
    let shapes = vec![
        Shape::Unit,
        Shape::Circle(2.5),
        Shape::Circle(-0.0),
        Shape::Pair(-1, "x\"y\\".to_string()),
        Shape::Pair(0, String::new()),
        Shape::Rect { w: 3, h: 4 },
    ];
    for s in &shapes {
        assert_eq!(
            parso_json::write(s).unwrap(),
            json.to_string(s).unwrap(),
            "enum byte form for {s:?}"
        );
    }
    assert_eq!(
        parso_json::write(&shapes).unwrap(),
        json.to_string(&shapes).unwrap(),
        "enum Vec composition"
    );
    assert_eq!(
        parso_json::write(&Some(Shape::Unit)).unwrap(),
        json.to_string(&Some(Shape::Unit)).unwrap(),
        "Option<enum> value position"
    );

    // Tuples as ordinary field types: `[a, b, …]` positionally,
    // byte-equal to serde (which writes the same shape).
    // NOTE: `()` is deliberately absent — serde writes unit as
    // `null`, our section law forces the arity-0 tuple to write
    // `[]` (read expects `[`), pinned below.
    #[derive(
        serde::Serialize, parso_json::WriteJson, Debug, PartialEq,
    )]
    struct Tup {
        pair: (u64, String),
        three: (i32, f64, bool),
        nested: Vec<(String, u8)>,
        list: Vec<Option<(u8, u8)>>,
    }
    let t = Tup {
        pair: (7, "x\"y".to_string()),
        three: (-1, 2.5, true),
        nested: vec![("a".to_string(), 1), ("b".to_string(), 2)],
        list: vec![Some((3, 4)), None],
    };
    assert_eq!(
        parso_json::write(&t).unwrap(),
        json.to_string(&t).unwrap(),
        "tuple byte forms"
    );
    assert_eq!(parso_json::write(&()).unwrap(), "[]");
    assert_eq!(parso_json::read::<()>(&parso_json::write(&()).unwrap()).unwrap(), ());

    // degenerate variants: arity-0 tuple and zero-field struct
    #[derive(
        serde::Serialize, parso_json::WriteJson, Debug, PartialEq,
    )]
    enum Degenerate {
        Nil(),
        Empty {},
    }
    for d in [Degenerate::Nil(), Degenerate::Empty {}] {
        assert_eq!(
            parso_json::write(&d).unwrap(),
            json.to_string(&d).unwrap(),
            "degenerate form for {d:?}"
        );
    }

    // variant renames ride `name` like field renames (serde
    // ignores the attribute, so the expected bytes are pinned
    // literally — the escaped name goes through the shared escaper).
    #[derive(parso_json::WriteJson, Debug, PartialEq)]
    enum Renamed {
        #[parso(name = "a\"b")]
        V(u8),
    }
    let r = Renamed::V(1);
    assert_eq!(
        parso_json::write(&r).unwrap(),
        r#"{"a\"b":1}"#,
        "renamed variant"
    );
}


// ---------------------------------------------------------------------
// `Value`: the DOM whose read and
// write ride the raw primitives. Its laws on generated documents are
// `a_document_reads_and_writes_as_serde_json_does` below; here, verdict
// parity on the trap corpus and the number-spelling pin.
#[test]
fn parso_value_matches_serde_on_traps_and_keeps_number_spelling() {
    // verdict parity on traps
    for bad in [
        r#"{"a":}"#, r#"{"a" 1}"#, "[1,]", r#"{"a":1,}"#, "@",
        r#""unterminated"#, r#"{"a":"\q"}"#, "tru", "{", "[1 2]",
    ] {
        let ours = parso_json::read::<parso_json::Value>(bad);
        let theirs = serde_json::from_str::<serde_json::Value>(bad);
        assert_eq!(
            ours.is_err(),
            theirs.is_err(),
            "verdict on {bad}: ours {ours:?}"
        );
    }

    // the number-spelling pin: what a f64-backed DOM would lose
    let v = parso_json::read::<parso_json::Value>("1e3").unwrap();
    assert_eq!(parso_json::write(&v).unwrap(), "1e3");
    assert_eq!(v.as_f64(), Some(1000.0));
}


// ---------------------------------------------------------------------
// NumText: the number text is VALIDATED BY CONSTRUCTION — the
// grammar's own recognizer at the door (scan_one, the compiled
// one-token core), never a hand-written number grammar. The public
// surface cannot hold garbage: there is no unchecked way in.
#[test]
fn numtext_validates_through_the_grammar_itself() {
    // accepted: exactly one Num token covering the whole text
    for ok in [
        "0", "-0", "42", "-17", "3.25", "-2.5e10", "1e-3", "1E+3",
        "1e3", "0.25",
    ] {
        assert!(
            parso_json::NumText::new(ok).is_some(),
            "{ok:?} must lex as one Num token"
        );
    }
    // rejected: not the grammar's numbers
    for bad in [
        "", "abc", "1.", "1e", "01", ".5", "+1", "1.2.3", " 1", "1 ",
        "0x1", "-", "1e+", "tru",
    ] {
        assert!(
            parso_json::NumText::new(bad).is_none(),
            "{bad:?} must not construct"
        );
    }
    // maximal-munch alignment: "01" lexes Num("0") Num("1") — two
    // tokens — so it rejects exactly like the walk-level two-Num pin
    assert!(parso_json::NumText::new("01").is_none());

    // the DOM round-trip keeps spellings (the read path's texts come
    // pre-proven by the scanner — the internal constructor)
    let v = parso_json::read::<parso_json::Value>("1e3").unwrap();
    let parso_json::Value::Number(t) = &v else { panic!() };
    assert_eq!(t.as_str(), "1e3");

    // the checked float constructor is grammar-valid by construction
    // (write_f64's own spelling — the .0 rule included)
    let n = parso_json::Value::num(-2.5e10).unwrap();
    assert_eq!(
        parso_json::write(&n).unwrap(),
        parso_json::write(&-2.5e10f64).unwrap()
    );
    assert_eq!(
        parso_json::NumText::new(&parso_json::write(&n).unwrap())
            .is_some(),
        true,
        "write_f64's output is grammar-valid by construction"
    );
}

/// The LR tables behind `grammar!`'s direct-coded tier. Regenerate with
/// `UPDATE_GOLDEN=1 cargo test -p parso-json --test json`; a table moves
/// only with a recorded reason.
#[test]
fn golden_lr_plan() {
    let grammar = parso_json::grammar::json::grammar::grammar();
    let lr = parso_core::lr::Lr::try_compile(&grammar.checked(&parso_json::grammar::json::grammar::START).unwrap()).unwrap();
    let dump = lr.plan().dump();
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write("tests/plan_golden_lr.txt", &dump).unwrap();
        return;
    }
    assert_eq!(dump, include_str!("plan_golden_lr.txt"));
}

/// The tables as `Rows` pack them — a state its row of actions and its
/// row of gotos, each row there once, the two the state's number — walk
/// as the tables do. From the initial, each pair of a packed state and
/// the state it stands for takes the same step on every column and goes
/// on by the same nonterminal, in lockstep; the tables being built from
/// their initial by just those moves, that reaches every state there is.
#[test]
fn rows_round_trip() {
    use parso_core::lr::{Lr, Rows, Step, Walk};
    use std::collections::{HashSet, VecDeque};

    fn round_trip<Ex: Clone + Ord, Pn: Clone + Ord, Pr: Clone + Ord, Nd: Clone + Ord>(lr: &Lr<Ex, Pn, Pr, Nd>) {
        let plan = lr.plan();
        let packed = plan.rows().expect("the tables pack into rows");
        let rows = Rows::baked(
            Box::leak(packed.actions.clone().into_boxed_slice()),
            Box::leak(packed.gotos.clone().into_boxed_slice()),
            packed.initial,
            packed.action_rows,
            packed.goto_rows,
        );
        let first = (Walk::initial(&rows), Walk::initial(lr));
        let mut seen: HashSet<(u32, u32)> = HashSet::from([first]);
        let mut queue: VecDeque<(u32, u32)> = VecDeque::from([first]);
        while let Some((packed, state)) = queue.pop_front() {
            for col in 0..plan.cols() {
                match (Walk::step(&rows, packed, col), Walk::step(lr, state, col)) {
                    (Step::Shift(one), Step::Shift(two)) => {
                        if seen.insert((one, two)) {
                            queue.push_back((one, two));
                        }
                    }
                    (
                        Step::Reduce { rule, len, nt },
                        Step::Reduce { rule: by, len: long, nt: of },
                    ) => assert_eq!((rule, len, nt), (by, long, of), "state {state}, column {col}"),
                    (Step::Accept, Step::Accept) | (Step::Error, Step::Error) => {}
                    (by_rows, by_tables) => {
                        panic!("state {state}, column {col}: {by_rows:?} against {by_tables:?}")
                    }
                }
            }
            for nt in 0..plan.nonterminals() {
                assert_eq!(Walk::goes(&rows, packed, nt), Walk::goes(lr, state, nt), "state {state}, nonterminal {nt}");
                if Walk::goes(&rows, packed, nt) {
                    let pair = (Walk::goto(&rows, packed, nt), Walk::goto(lr, state, nt));
                    if seen.insert(pair) {
                        queue.push_back(pair);
                    }
                }
            }
        }
        let held: HashSet<u32> = seen.iter().map(|pair| pair.1).collect();
        assert_eq!(held.len(), plan.states(), "every state is walked as its rows");
    }

    let grammar = parso_json::grammar::json::grammar::grammar();
    let checked = grammar.checked(&parso_json::grammar::json::grammar::START).unwrap();
    round_trip(&parso_core::lr::Lr::try_compile(&checked).unwrap());
}

/// What one token of lookahead decides in the grammar, and where it
/// doesn't: the plan a top-down walk is emitted from. Regenerate with
/// `UPDATE_GOLDEN=1 cargo test -p parso-json --test json`; it moves only
/// with a recorded reason.
#[test]
fn golden_parse_plan() {
    let grammar = parso_json::grammar::json::grammar::grammar();
    let dump = grammar.checked(&parso_json::grammar::json::grammar::START).unwrap().plan().dump();
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write("tests/plan_golden_parse.txt", &dump).unwrap();
        return;
    }
    assert_eq!(dump, include_str!("plan_golden_parse.txt"));
}

/// What the writers put out for a terminal is the lexer's text for its
/// token, taken from the grammar's `spelling` at compile time: a
/// document with every terminal in it, written and read back, round
/// trips. (The bridge derives the same text from the rules at run
/// time; that derivation is held in core, in compat's tests.)
#[test]
fn writers_spell_as_the_lexer_reads() {
    use parso_json::grammar::json::grammar::spelling as sp;
    let v = parso_json::read::<parso_json::Value>(
        "{\"a\": [true, false, null], \"b\": {\"c\": []}}",
    )
    .unwrap();
    let written = parso_json::write(&v).unwrap();
    assert_eq!(parso_json::read::<parso_json::Value>(&written).unwrap(), v);
    assert_eq!((sp::True, sp::False, sp::Null), ("true", "false", "null"));
}

/// A small generator for the two properties below.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) as usize) % n
    }
}

/// `parse_f64` is `str::parse` to the bit, on numbers in and out of the case it reads
/// itself: digits up to and past nineteen, integers around 2^53, powers of ten around
/// 22 either way, zeros in front and behind, and text that is no JSON number; but for
/// a number past `f64::MAX`, which it refuses where `str::parse` says infinity.
#[test]
fn floats_read_as_str_parse_reads_them() {
    let same = |text: &str| {
        let (ours, std) = (parso_json::__private::parse_f64(text), text.parse::<f64>().ok().filter(|v| v.is_finite()));
        assert_eq!(ours.map(f64::to_bits), std.map(f64::to_bits), "{text}: {ours:?} and {std:?}");
    };
    for text in [
        "0", "-0", "0.0", "-0.0", "1", "-1", "9007199254740992", "9007199254740993", "9007199254740991",
        "-9007199254740993", "1e22", "1e23", "1e-22", "1e-23", "9007199254740992e22", "9007199254740992e-22",
        "0.1", "0.3", "2.5e-3", "1E5", "1e+5", "123456789012345678", "1234567890123456789", "12345678901234567890",
        "0.000000000000000000001", "0.0000000000000000001", "1.7976931348623157e308", "1e309", "5e-324", "1e-400",
        "4.35", "0.000001", "100000000000000000000000", "-65.613616999999977", "0.9999999999999999", "1e1000000",
        "1e-1000000", "1e99999999999999999999", "0e99999999999999999999",
        // What the lexer never hands over, and `str::parse` has its own word on.
        "", "-", ".", ".5", "1.", "1e", "1e+", "+1", "01", "1.e3", "inf", "NaN", "1 ", " 1", "0x10", "1_0", "--1", "1e5.0",
    ] {
        same(text);
    }
    let mut r = Lcg(0xf10a7);
    let mut exact = 0;
    for _ in 0..400_000 {
        let mut text = String::new();
        if r.next(3) == 0 {
            text.push('-');
        }
        // An integer part: zero, or digits with no zero in front.
        let whole = [0, 1, 1, 2, 3, 5, 8, 15, 16, 17, 19, 20, 25][r.next(13)];
        if whole == 0 {
            text.push('0');
        }
        for d in 0..whole {
            text.push((b'0' + if d == 0 { 1 + r.next(9) } else { r.next(10) } as u8) as char);
        }
        if r.next(4) != 0 {
            text.push('.');
            for _ in 0..r.next(8) {
                text.push('0');
            }
            for _ in 0..1 + [0, 1, 2, 6, 11, 12, 15, 17, 22][r.next(9)] {
                text.push((b'0' + r.next(10) as u8) as char);
            }
        }
        if r.next(3) == 0 {
            text.push(['e', 'E'][r.next(2)]);
            text.push_str(["", "+", "-"][r.next(3)]);
            text.push_str(&[0, 1, 5, 21, 22, 23, 40, 300, 330][r.next(9)].to_string());
        }
        same(&text);
        let digits = text.bytes().take_while(|b| !matches!(b, b'e' | b'E')).filter(u8::is_ascii_digit).count();
        exact += (digits <= 15) as usize;
    }
    // The generator did reach the case that is read here and the one that isn't.
    assert!(exact > 100_000 && exact < 300_000, "{exact}");
}

/// A string body decodes as serde_json decodes it between quotes, or is refused where
/// serde_json refuses it: plain runs of every length around the eight bytes looked at
/// at once, every simple escape, `\u` with pairs, lone halves and bad digits, and
/// escapes cut off by the end.
#[test]
fn string_bodies_decode_as_serde_json_decodes_them() {
    let pieces = [
        "a", "bc", "defghij", "klmnopqrs", "é", "日本", "😀", " ", "/",
        "\\\"", "\\\\", "\\/", "\\b", "\\f", "\\n", "\\r", "\\t",
        "\\u0041", "\\u00e9", "\\u65E5", "\\ud83d\\ude00", "\\uD83D\\uDE00", "\\u0000", "\\uffff",
        // What is refused.
        "\\ud83d", "\\ude00", "\\ud83d\\u0041", "\\ud83dx", "\\u12", "\\u12g4", "\\x", "\\", "\\u", "\\é", "\\U0041",
    ];
    let mut r = Lcg(0x57f1);
    let (mut decoded, mut refused, mut borrowed) = (0, 0, 0);
    for case in 0..200_000 {
        let mut body = String::new();
        let count = r.next(7);
        for at in 0..count {
            // Mostly what decodes, so that long bodies do.
            let p = if r.next(40) == 0 { 24 + r.next(pieces.len() - 24) } else { r.next(24) };
            // A backslash or a `\u` cut off is cut off by the end: before another piece
            // it would take that piece's first byte for its own, and before `\"` leave a
            // bare quote, which no body has.
            if matches!(pieces[p], "\\" | "\\u" | "\\u12" | "\\ud83d") && at + 1 != count {
                continue;
            }
            body.push_str(pieces[p]);
        }
        let ours = parso_json::__private::unescape(&body);
        let serde = serde_json::from_str::<String>(&format!("\"{body}\""));
        match (ours, serde) {
            (Ok(ours), Ok(serde)) => {
                assert_eq!(*ours, serde, "case {case}: {body}");
                assert_eq!(matches!(ours, std::borrow::Cow::Borrowed(_)), !body.contains('\\'), "case {case}: {body}");
                borrowed += matches!(ours, std::borrow::Cow::Borrowed(_)) as usize;
                decoded += 1;
            }
            (Err(_), Err(_)) => refused += 1,
            (ours, serde) => panic!("case {case}: {body}: {ours:?} and {serde:?}"),
        }
    }
    assert!(decoded > 100_000 && refused > 10_000 && borrowed > 5_000, "{decoded} {refused} {borrowed}");
    // What a refusal says.
    for (body, why) in [
        ("a\\ud83d", "expected an escape, found a leading surrogate alone"),
        ("a\\ud83dx", "expected an escape, found a leading surrogate alone"),
        ("\\ud83d\\u0041", "expected an escape, found a leading surrogate before no trailing one"),
        ("\\ude00", "expected an escape, found a trailing surrogate alone"),
        ("\\u12g4", "expected an escape, found a `\\u` of no four hex digits"),
        ("\\u12", "expected an escape, found a `\\u` of no four hex digits"),
        ("\\x", "expected an escape, found an escape no character has"),
        ("abc\\", "expected an escape, found an escape no character has"),
        ("\\é", "expected an escape, found an escape no character has"),
    ] {
        assert_eq!(parso_json::__private::unescape(body).unwrap_err().to_string(), why, "{body}");
    }
}

/// The batch scan is the table engine's, on token soup of a kilobyte: indents of nothing
/// to forty spaces, tabs and `\r\n` among them, strings whose escapes follow one another,
/// escapes that are wrong and escapes cut by the end, which is left anywhere past the
/// first kilobyte. Each soup is read behind two heads of one length, one indented by
/// spaces and one by a tab, and the two must give the same tokens.
#[test]
fn the_scan_is_the_table_engines() {
    let engine = parso_core::ir::LexIr::of_text(&parso_json::grammar::json::token::lexer()).unwrap();
    let mut rng = Lcg(0x5eed_1de7);
    let (mut indented, mut refused) = (0, 0);
    for case in 0..6_000 {
        let mut body = String::new();
        while body.len() < 1_100 {
            match rng.next(12) {
                0..=2 => {
                    body.push('\n');
                    for _ in 0..rng.next(41) {
                        body.push(' ');
                    }
                    match rng.next(8) {
                        0 => body.push('\t'),
                        1 => body.push_str("\r\n"),
                        _ => {}
                    }
                }
                3 => body.push(' '),
                4..=6 => body.push_str(["{", "}", "[", "]", ",", ":"][rng.next(6)]),
                7 if rng.next(300) == 0 => body.push_str(["1e", "tru", "-", "?"][rng.next(4)]),
                7 => body.push_str(["true", "false", "null", "0", "-12.5e3", "17"][rng.next(6)]),
                _ => {
                    body.push('"');
                    for _ in 0..rng.next(6) {
                        match rng.next(10) {
                            0..=3 => body.push_str(["a", "indent", "é", "  ", "x y z, w"][rng.next(5)]),
                            4..=5 => body.push_str(["\\n", "\\\\", "\\\"", "\\/", "\\t"][rng.next(5)]),
                            6..=8 => {
                                for _ in 0..1 + rng.next(4) {
                                    body.push_str(["\\u00e9", "\\uD83D", "\\uDE00", "\\uffff"][rng.next(4)]);
                                }
                            }
                            _ if rng.next(60) == 0 => body.push_str(["\\q", "\\u12G4", "\\u12", "\\", "\n"][rng.next(5)]),
                            _ => {}
                        }
                    }
                    body.push('"');
                }
            }
        }
        if case % 3 == 0 {
            let mut cut = 1_024 + rng.next(body.len() - 1_024);
            while !body.is_char_boundary(cut) {
                cut += 1;
            }
            body.truncate(cut);
        }
        let mut verdicts = Vec::new();
        for head in ["[\n  ", "[\n\t "] {
            let doc = format!("{head}{body}");
            let (ours, theirs) = (parso_json::grammar::json::token::structural(&doc), by_ir(&engine, &doc));
            match (&ours, &theirs) {
                (Ok(a), Ok(b)) => {
                    assert_eq!(a.kinds.len(), b.len(), "count on {doc:?}");
                    for ((&(start, end), &kind), y) in a.spans.iter().zip(&a.kinds).zip(b) {
                        assert_eq!((kind as usize, start as usize, (end - start) as usize), (y.kind, y.start, y.len), "{doc:?}");
                    }
                }
                (Err(a), Err(b)) => assert_eq!(a, b, "error on {doc:?}"),
                _ => panic!("verdict on {doc:?}: {:?} and {:?}", ours.as_ref().map(|s| s.kinds.len()), theirs.as_ref().map(Vec::len)),
            }
            verdicts.push(ours.map(|s| (s.spans, s.kinds)).map_err(|e| e.offset));
        }
        assert_eq!(verdicts[0], verdicts[1], "the two heads on {body:?}");
        indented += 1;
        refused += verdicts[0].is_err() as usize;
    }
    assert!(indented == 6_000 && refused > 1_000 && refused < 5_000, "{refused} refused");
}

/// The lexer's `IR` is a constant the macro wrote: the IR made of the
/// lexer while the program runs.
#[test]
fn the_baked_ir_is_the_ir_of_the_lexer() {
    use parso_json::grammar::json::token as jsontoken;
    let ir = parso_core::ir::LexIr::of_text(&jsontoken::lexer()).unwrap();
    assert_eq!(jsontoken::IR, ir);
    jsontoken::IR.verify().unwrap();
}

// ---------------------------------------------------------------------
// Generated documents and damage, against serde_json.

use proptest::prelude::*;

/// A JSON value of any kind: integers of both signs past `i64`, finite
/// floats, text with escapes and past ASCII, arrays and objects nested.
fn document() -> impl Strategy<Value = serde_json::Value> {
    use serde_json::Value as V;
    let text = prop_oneof!["\\PC{0,8}", "[\\x00-\\x1f\"\\\\/a\u{e9}\u{1F600}]{0,6}"];
    let leaf = prop_oneof![
        Just(V::Null),
        any::<bool>().prop_map(V::Bool),
        any::<i64>().prop_map(V::from),
        any::<u64>().prop_map(V::from),
        any::<f64>().prop_filter("finite", |f| f.is_finite()).prop_map(V::from),
        text.clone().prop_map(V::String),
    ];
    leaf.prop_recursive(4, 48, 6, move |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..6).prop_map(V::Array),
            prop::collection::vec((text.clone(), inner), 0..6).prop_map(|kv| V::Object(kv.into_iter().collect())),
        ]
    })
}

/// Whether the reader skips one value and finds the end after it.
fn skips(text: &str) -> bool {
    let Ok(mut cur) = parso_json::Reader::new(text) else { return false };
    cur.skip_value().is_ok() && matches!(cur.next_token(), Ok(None))
}

/// RFC 8259 §7: a control character in a string is escaped, and one
/// raw is refused by every path, as serde_json refuses it.
#[test]
fn a_raw_control_character_in_a_string_is_refused() {
    for text in ["\"a\u{0}b\"", "{\"\n\":1}", "[\"\u{1f}\"]", "\"tab\there\""] {
        assert!(serde_json::from_str::<serde_json::Value>(text).is_err(), "{text:?}");
        assert!(json().parse::<serde_json::Value>(text).is_err(), "{text:?}");
        assert!(parso_json::read::<parso_json::Value>(text).is_err(), "{text:?}");
        assert!(parso_json::read::<String>(text).is_err() || !text.starts_with('"'), "{text:?}");
        assert!(parso_json::grammar::JsonGrammar::new().unwrap().parse_ast(text).is_err(), "{text:?}");
        assert!(!skips(text), "{text:?}");
    }
    assert!(parso_json::read::<String>("\"\\u0000 \x7f\"").is_ok());
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 2048, ..ProptestConfig::default() })]

    /// A document serde_json writes, compact or spaced, is read as the
    /// value it is by the serde path and by `Value`, written back to
    /// text serde_json reads as it, by both compact, and skipped whole.
    #[test]
    fn a_document_reads_and_writes_as_serde_json_does(doc in document(), pretty in any::<bool>()) {
        let text = if pretty { serde_json::to_string_pretty(&doc) } else { serde_json::to_string(&doc) }.unwrap();
        prop_assert_eq!(&json().parse::<serde_json::Value>(&text).expect("the serde path reads"), &doc);
        let value = parso_json::read::<parso_json::Value>(&text).expect("`Value` reads");
        let out = parso_json::write(&value).unwrap();
        prop_assert_eq!(&serde_json::from_str::<serde_json::Value>(&out).unwrap(), &doc);
        // The section law, byte-exact: `Value` keeps its spellings.
        prop_assert_eq!(parso_json::write(&parso_json::read::<parso_json::Value>(&out).unwrap()).unwrap(), out);
        // The serde writer's text is the value, compact, as `Value` writes it.
        let written = json().to_string(&doc).unwrap();
        prop_assert_eq!(&serde_json::from_str::<serde_json::Value>(&written).unwrap(), &doc);
        prop_assert_eq!(parso_json::write(&parso_json::read::<parso_json::Value>(&written).unwrap()).unwrap(), written);
        prop_assert!(skips(&text));
    }

    /// Overwritten, inserted or cut, a document is read where serde_json
    /// reads it, by the serde path, by `Value`, by the grammar and by a
    /// skip, and refused where it refuses it.
    #[test]
    fn damage_is_refused_where_serde_json_refuses_it(
        doc in document(),
        hits in prop::collection::vec((any::<prop::sample::Index>(), prop_oneof![prop::sample::select(b"{}[],:\"\\-+.eE0119tfnul ".to_vec()), any::<u8>()], 0u8..3), 1..4),
    ) {
        let mut bytes = serde_json::to_vec(&doc).unwrap();
        for (at, byte, how) in hits {
            if bytes.is_empty() {
                break;
            }
            let at = at.index(bytes.len());
            match how {
                0 => bytes[at] = byte,
                1 => bytes.insert(at, byte),
                _ => bytes.truncate(at),
            }
        }
        let theirs = serde_json::from_slice::<serde_json::Value>(&bytes);
        let Ok(text) = std::str::from_utf8(&bytes) else {
            // Not text, which is no JSON.
            prop_assert!(theirs.is_err());
            return Ok(());
        };
        let shown = format!("{text:?}");
        let passed = serde_json::from_slice::<serde::de::IgnoredAny>(&bytes);
        prop_assert_eq!(json().parse::<serde_json::Value>(text).ok(), theirs.as_ref().ok().cloned(), "{}", shown);
        // `Value`, the grammar and a skip keep a number's text and read
        // no number out of it, so a number past `f64` (`-1e88306`) is
        // theirs, as RFC 8259 §6 lets it be: they are held to serde_json
        // passing over a value, which reads none either.
        let syntax = passed.is_ok();
        prop_assert_eq!(parso_json::read::<parso_json::Value>(text).is_ok(), syntax, "{}", shown);
        prop_assert_eq!(parso_json::grammar::JsonGrammar::new().unwrap().parse_ast(text).is_ok(), syntax, "{}", shown);
        prop_assert_eq!(skips(text), syntax, "{}", shown);
    }
}

/// A value read borrowing its input is the same value owned, and
/// outlives the input.
#[test]
fn a_value_owned_outlives_its_input() {
    let owned = {
        let text = String::from(r#"{"a\n":[1.5,"x",null,true],"b":{"c":"d"}}"#);
        let read: parso_json::Value<'_> = parso_json::read(&text).unwrap();
        let owned = read.clone().into_owned();
        assert_eq!(owned, read);
        owned
    };
    assert_eq!(parso_json::write(&owned).unwrap(), r#"{"a\n":[1.5,"x",null,true],"b":{"c":"d"}}"#);
}

#[test]
fn json_grammar_semantics_matches_value_and_lr() {
    use parso_json::grammar::json::semantics;
    use std::borrow::Cow;

    struct JBuilder;
    impl<'i> semantics::Semantics<'i> for JBuilder {
        type Error = parso_json::Error;
        type Value = parso_json::Value<'i>;
        type Members = Vec<(Cow<'i, str>, parso_json::Value<'i>)>;
        type MembersRest = Vec<(Cow<'i, str>, parso_json::Value<'i>)>;
        type Members1 = Vec<(Cow<'i, str>, parso_json::Value<'i>)>;
        type Pair = (Cow<'i, str>, parso_json::Value<'i>);
        type Elements = Vec<parso_json::Value<'i>>;
        type ElementsRest = Vec<parso_json::Value<'i>>;
        type Elements1 = Vec<parso_json::Value<'i>>;

        fn value_object(&mut self, _: semantics::Span, m: Self::Members) -> Result<Self::Value, Self::Error> {
            Ok(parso_json::Value::Object(m))
        }
        fn value_array(&mut self, _: semantics::Span, e: Self::Elements) -> Result<Self::Value, Self::Error> {
            Ok(parso_json::Value::Array(e))
        }
        fn value_string(&mut self, _: semantics::Span, s: &'i str) -> Result<Self::Value, Self::Error> {
            Ok(parso_json::Value::String(Cow::Borrowed(&s[1..s.len() - 1])))
        }
        fn value_number(&mut self, _: semantics::Span, n: &'i str) -> Result<Self::Value, Self::Error> {
            Ok(parso_json::Value::Number(parso_json::NumText::new(n).unwrap()))
        }
        fn value_true(&mut self, _: semantics::Span) -> Result<Self::Value, Self::Error> {
            Ok(parso_json::Value::Bool(true))
        }
        fn value_false(&mut self, _: semantics::Span) -> Result<Self::Value, Self::Error> {
            Ok(parso_json::Value::Bool(false))
        }
        fn value_null(&mut self, _: semantics::Span) -> Result<Self::Value, Self::Error> {
            Ok(parso_json::Value::Null)
        }
        fn members_nil(&mut self, _: semantics::Span) -> Result<Self::Members, Self::Error> {
            Ok(Vec::new())
        }
        fn members_cons(&mut self, _: semantics::Span, p: Self::Pair, mut rest: Self::MembersRest) -> Result<Self::Members, Self::Error> {
            rest.insert(0, p);
            Ok(rest)
        }
        fn members_rest_nil(&mut self, _: semantics::Span) -> Result<Self::MembersRest, Self::Error> {
            Ok(Vec::new())
        }
        fn members_rest_more(&mut self, _: semantics::Span, rest: Self::Members1) -> Result<Self::MembersRest, Self::Error> {
            Ok(rest)
        }
        fn members1_cons(&mut self, _: semantics::Span, p: Self::Pair, mut rest: Self::MembersRest) -> Result<Self::Members1, Self::Error> {
            rest.insert(0, p);
            Ok(rest)
        }
        fn pair_pair(&mut self, _: semantics::Span, k: &'i str, v: Self::Value) -> Result<Self::Pair, Self::Error> {
            Ok((Cow::Borrowed(&k[1..k.len() - 1]), v))
        }
        fn elements_nil(&mut self, _: semantics::Span) -> Result<Self::Elements, Self::Error> {
            Ok(Vec::new())
        }
        fn elements_cons(&mut self, _: semantics::Span, v: Self::Value, mut rest: Self::ElementsRest) -> Result<Self::Elements, Self::Error> {
            rest.insert(0, v);
            Ok(rest)
        }
        fn elements_rest_nil(&mut self, _: semantics::Span) -> Result<Self::ElementsRest, Self::Error> {
            Ok(Vec::new())
        }
        fn elements_rest_more(&mut self, _: semantics::Span, rest: Self::Elements1) -> Result<Self::ElementsRest, Self::Error> {
            Ok(rest)
        }
        fn elements1_cons(&mut self, _: semantics::Span, v: Self::Value, mut rest: Self::ElementsRest) -> Result<Self::Elements1, Self::Error> {
            rest.insert(0, v);
            Ok(rest)
        }
    }

    for doc in [
        "null",
        "true",
        "[1, 2, [3, {}], {\"a\": \"b\", \"c\": false}]",
        "{}",
        "[]",
    ] {
        let want: parso_json::Value<'_> = parso_json::read(doc).unwrap();
        let scan = parso_json::grammar::json::token::structural(doc).unwrap();
        let got_parse = semantics::parse(doc, &mut JBuilder).unwrap();
        let got_tok = semantics::parse_tokens(doc, &scan.spans, &scan.kinds, &mut JBuilder).unwrap();
        let got_lr = semantics::__parso_parse_tokens_lr(doc, &scan.spans, &scan.kinds, &mut JBuilder).unwrap();
        let mut ahead = parso_json::grammar::json::token::ahead(doc);
        let got_cur = semantics::parse_cursor(&mut ahead, &mut JBuilder).unwrap();
        let mut batch = parso_core::read::Batch::new(doc, scan.spans.clone(), scan.kinds.clone());
        let got_one = semantics::parse_one(&mut batch, &mut JBuilder).unwrap();
        assert_eq!(got_parse, want, "{doc}");
        assert_eq!(got_tok, want, "{doc}");
        assert_eq!(got_lr, want, "{doc}");
        assert_eq!(got_cur, want, "{doc}");
        assert_eq!(got_one, want, "{doc}");
    }
}

#[test]
fn write_raw_placed_errors_and_bounded_arrays() {
    let mut out = String::from("{");
    assert!(parso_json::__private::write_raw(&mut out, b"\"a\":\xff").is_err());

    let e = parso_json::values::<u32>(r#"{"x": "bad"}"#).next().unwrap().unwrap_err();
    assert_eq!(e.offset(), Some(0), "{e}");

    let cur = parso_json::Reader::new(r#"{"a": {"b": true}}"#).unwrap();
    let e = parso_json::at_in::<u32>(cur, &parso_json::Pointer::parse("/a/b").unwrap()).unwrap_err();
    assert!(e.path_text().contains("b"), "{e}");

    let cur = parso_json::Reader::new(r#"{"\uD800": 1}"#).unwrap();
    let e = parso_json::at_in::<u32>(cur, &parso_json::Pointer::parse("/x").unwrap()).unwrap_err();
    assert_eq!(e.offset(), Some(2), "{e}");

    // Bounded [T; N] stops at element N without reading/failing on element 4 ("bad").
    let e = parso_json::read::<[u8; 2]>(r#"[1, 2, 3, "bad"]"#).unwrap_err();
    assert!(e.to_string().contains("expected 2 items, found more"), "{e}");
}
