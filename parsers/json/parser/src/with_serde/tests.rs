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

/// The read is the bridge's now; the write still streams. This pins
/// the two writers byte-for-byte on everything the suite holds them
/// to — so that taking the bridge in `Json::to_string` (one line:
/// `crate::write(&Serde(value))`) is a perf question alone. A `Content`
/// keeps an `f32`'s own width (`Content::F32`, `write_f32`'s text):
/// the bridge once widened `0.1f32` to `0.10000000149011612`, and the
/// `f32` rows below are what that cost; the streaming path stays the
/// one in use by measurement — the bridge's two intermediate trees
/// cost it 3.8-5.3× the streaming writer, which the two being
/// byte-equal does not change.
#[test]
fn the_bridge_writes_what_the_streaming_path_writes() {
    fn both<T: ?Sized + Serialize>(v: &T) -> (String, String) {
        let mut streaming = String::new();
        v.serialize(ser::Ser { out: &mut streaming, depth: 0, max_depth: <crate::Json as parso_format::Format>::LIMITS.depth }).unwrap();
        let bridged = crate::write(&Serde(v)).unwrap();
        (streaming, bridged)
    }
    for (streaming, bridged) in [
        both(&Shape::Circle(2.5)),
        both(&Shape::Rect { w: 3, h: 4 }),
        both(&Shape::Unit),
        both(&Shape::Pair(-1, "x\"y\\".to_string())),
        both(&serde_json::json!({"a": 1.0, "b": [0.5, 2.0, -0.0, 1e-3, f64::MAX]})),
        both(&serde_json::json!([true, false, null, 1, -1, 3.25, "a\nb", [], {}, {"k": [null]}])),
        both(&vec![0u64; 64]),
        both("a\"b\\c\nd"),
        both(&Option::<String>::None),
        both(&(1i64, -2.5f64, true)),
        both(&serde_json::json!("é中😀")),
        both(&0.1f32),
        both(&vec![0.1f32, 2.0f32, -0.0f32, f32::MAX]),
    ] {
        assert_eq!(streaming, bridged);
    }
}
