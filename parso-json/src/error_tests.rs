//! Error rendering pins.

use super::*;

#[test]
fn error_kinds_render_in_the_house_format() {
    assert_eq!(
        Error::syntax(7, "expected ','").to_string(),
        "syntax error at byte 7: expected ','"
    );
    assert_eq!(Error::custom("duplicate field `id`").to_string(), "duplicate field `id`");
    assert_eq!(Error::syntax(7, "expected ','").offset(), Some(7));
    assert_eq!(Error::custom("boom").offset(), None);
}

#[test]
fn lex_failures_carry_the_engine_expected_set() {
    // The facade no longer flattens a lex error into "invalid
    // token": the engine's set and found byte flow through.
    let json = crate::Json::new().unwrap();
    let err = json.parse::<serde_json::Value>("\"a\\q\"").unwrap_err();
    let text = err.to_string();
    assert!(
        text.contains("byte 0") && text.contains("found `q`"),
        "got: {text}"
    );
    assert!(text.contains("expected"), "got: {text}");
    assert_eq!(err.offset(), Some(0));
}
