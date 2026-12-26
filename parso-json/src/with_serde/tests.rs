//! The serde path's enums as serde_json writes them, and its errors.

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
fn an_enum_is_written_as_serde_json_writes_it() {
    for shape in [Shape::Circle(2.5), Shape::Rect { w: 3, h: 4 }, Shape::Unit, Shape::Pair(-1, "x".to_string())] {
        assert_eq!(Json.to_string(&shape).unwrap(), serde_json::to_string(&shape).unwrap());
    }
}

#[test]
fn lex_failures_carry_the_engine_expected_set() {
    // The facade no longer flattens a lex error into "invalid
    // token": the engine's set and found byte flow through.
    let json = crate::Json;
    let err = json.parse::<serde_json::Value>("\"a\\q\"").unwrap_err();
    let text = err.to_string();
    assert!(
        text.contains("byte 0") && text.contains("found `q`"),
        "got: {text}"
    );
    assert!(text.contains("expected"), "got: {text}");
    assert_eq!(err.offset(), Some(0));
}
