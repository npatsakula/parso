//! D5 — the proposer-verifier differential: every planned structural
//! arm's reference scan must agree with its token's own language
//! matcher (`Re::longest_prefix`). The recognizers propose shapes;
//! this is what makes the automaton dispose of them — a recognition
//! that accepts a shape not equal to the token's language cannot ship
//! silently, the prose soundness conditions become a test.

mod plan_common;

use parso::planner::{plan, Mode, Planned};
use parso::re::Re;
use parso::shape::scan_arm;
use plan_common::{json, sql, ws_bytes, xml};
use proptest::prelude::*;

fn grammars() -> Vec<(&'static str, Vec<Re<char>>, Vec<char>)> {
    vec![
        ("json", json(), vec![' ']),
        ("xml", xml(), vec![' ', '\t', '\n', '\r']),
        ("sql", sql(), vec![' ']),
    ]
}

/// The shape-relevant alphabet: every structural byte of the three
/// grammars plus digits, letters, and one two-byte char (the run's
/// high-continues path).
fn shape_char() -> impl Strategy<Value = char> {
    prop_oneof![
        (0u8..16).prop_map(|i| "<>/&='\"!?-[] \t\r\n.;+#x".chars().nth(i as usize).unwrap()),
        (0u8..6).prop_map(|i| "0159ez".chars().nth(i as usize).unwrap()),
        (0u8..6).prop_map(|i| "abLTfn".chars().nth(i as usize).unwrap()),
        Just('é'),
    ]
}

fn shape_string() -> impl Strategy<Value = String> {
    prop::collection::vec(shape_char(), 0..24)
        .prop_map(|cs| cs.into_iter().collect())
}

fn check_all(regexes: &[Re<char>], ws: &[u8], s: &str) -> Result<(), proptest::test_runner::TestCaseError> {
    let Some(Planned::Structural { arms, .. }) = plan(regexes, ws, Mode::Structural)
    else {
        return Ok(()); // gate declined; nothing planned to verify
    };
    let chars: Vec<char> = s.chars().collect();
    for (k, re) in regexes.iter().enumerate() {
        let by_shape = scan_arm(&arms[k], s.as_bytes(), 0);
        // `longest_prefix` counts chars; the arm counts bytes —
        // compare in bytes (the emitted contract).
        let by_language: Option<usize> = re
            .longest_prefix(&chars)
            .map(|n| chars[..n].iter().map(|c| c.len_utf8()).sum());
        prop_assert_eq!(
            by_shape, by_language,
            "arm {} ({:?}) disagrees with the token's language",
            k, &arms[k],
        );
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(200))]
    #[test]
    fn arms_scan_their_tokens_language(s in shape_string()) {
        for (name, regexes, ws_chars) in grammars() {
            let ws = ws_bytes(&ws_chars);
            check_all(&regexes, &ws, &s)
                .unwrap_or_else(|e| panic!("{name} on {s:?}: {e}"));
        }
    }
}

/// The deterministic traps: near-misses of every shape family, EOF
/// cases, and the SQL `''` ladder — the corpus the emitted
/// differentials use, now asked of the recognizer itself.
#[test]
fn arms_scan_their_tokens_language_on_the_traps() {
    let traps = [
        "", "<", "</", "/>", "<!--", "<!---", "<!--a--->", "<!x", "<![CDATA[",
        "<![CDATA[arr[1]]]>", "<![CDATA[]]]]>", "<?", "<?x?>", "<?a???>", "&",
        "&a", "&amp;", "&#38;", "&#x26;", "a", "abc ", "'", "''", "'''",
        "'a''b'", "'a", "\"", "\"a\\\"", "0", "01", "0.5e3", "-17.25E-3",
        "1e", "-", "1.", "true", "truu", "null", "nul", "é", "é<x>", "a/b",
        "]>", "]]>", "?", "?>",
    ];
    for s in traps {
        for (name, regexes, ws_chars) in grammars() {
            let ws = ws_bytes(&ws_chars);
            if let Err(e) = check_all(&regexes, &ws, s) {
                panic!("{name} on {s:?}: {e}");
            }
        }
    }
}
