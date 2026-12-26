//! Escape-table pins (the derived set vs the hand policy).

use super::*;

/// The derived set ≡ the hand set it replaced, byte for byte:
/// the body-exit needles (from the token's own shape) joined
/// with the control policy.
#[test]
fn escape_set_is_the_derived_union() {
    for b in 0..=255u8 {
        assert_eq!(
            STR_ESCAPE.needs(b),
            b < 0x20 || b == b'"' || b == b'\\',
            "byte {b:#04x}"
        );
    }
    assert_eq!(jsontoken::ESCAPE_NEEDLES_Str, [b'"', b'\\']);
}

/// The mapping table, both directions: every `emit` row escapes
/// to `\` + escapee; `/` decodes but is NEVER emitted (the
/// writer's canonical form keeps it raw).
#[test]
fn escape_table_rows_round_trip() {
    for &(escapee, plain, emit) in SIMPLE_ESCAPES.iter() {
        assert_eq!(PLAIN[escapee as usize], Some(plain));
        if emit {
            let mut out = String::new();
            escape_into(&(plain as char).to_string(), &mut out);
            assert_eq!(out, format!("\\{}", escapee as char));
        }
    }
    let mut out = String::new();
    escape_into("/", &mut out);
    assert_eq!(out, "/");
}
