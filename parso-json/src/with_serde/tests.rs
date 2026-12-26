//! The streaming path vs the reference printer, byte-equal.

use super::*;
use serde::Serialize;

#[derive(Serialize)]
enum Shape {
    Circle(f64),
    Rect { w: u64, h: u64 },
    Unit,
    Pair(i32, String),
}

#[test]
fn streaming_matches_print_reference() {
    let values = vec![
        serde_json::json!(null),
        serde_json::json!(true),
        serde_json::json!(false),
        serde_json::json!(0),
        serde_json::json!(-0.0),
        serde_json::json!(42),
        serde_json::json!(-17),
        serde_json::json!(3.25),
        serde_json::json!(-2.5e10),
        serde_json::json!(1e-3),
        serde_json::json!(1.0),
        serde_json::json!(""),
        serde_json::json!("hello"),
        serde_json::json!("a\nb\t\"\\/\u{1F600}"),
        serde_json::json!("é中"),
        serde_json::json!([]),
        serde_json::json!([1, 2, 3]),
        serde_json::json!([1, [2, [3, []]], null]),
        serde_json::json!({}),
        serde_json::json!({"a": 1}),
        serde_json::json!({"a": {"b": [true, false, null]}}),
    ];
    let json = Json::new();
    for v in values {
        assert_eq!(
            json.to_string(&v).unwrap(),
            reference::to_string_reference(&v).unwrap(),
            "divergence on {v}"
        );
    }
    for shape in [
        Shape::Circle(2.5),
        Shape::Rect { w: 3, h: 4 },
        Shape::Unit,
        Shape::Pair(-1, "x".to_string()),
    ] {
        assert_eq!(
            json.to_string(&shape).unwrap(),
            reference::to_string_reference(&shape).unwrap()
        );
    }
}

#[test]
fn lex_failures_carry_the_engine_expected_set() {
    // The facade no longer flattens a lex error into "invalid
    // token": the engine's set and found byte flow through.
    let json = crate::Json::new();
    let err = json.parse::<serde_json::Value>("\"a\\q\"").unwrap_err();
    let text = err.to_string();
    assert!(
        text.contains("byte 0") && text.contains("found `q`"),
        "got: {text}"
    );
    assert!(text.contains("expected"), "got: {text}");
    assert_eq!(err.offset(), Some(0));
}
