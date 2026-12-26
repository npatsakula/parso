//! Golden plans: the planner's rendering pinned byte-for-byte for the
//! three real grammars (json's eleven tokens, xml's thirteen, sql's
//! two). The planner's internals will change (exact firsts, verified
//! proposals); these snapshots are the no-move gate — the plan itself
//! moves only with a recorded reason.

mod plan_common;

use parso::planner::{plan, plan_verified, Mode};
use plan_common::{checked, dump, json, sql, ws_bytes, xml};

fn golden(name: &str) -> &'static str {
    match name {
        "json" => include_str!("plan_golden/json.txt"),
        "xml" => include_str!("plan_golden/xml.txt"),
        "sql" => include_str!("plan_golden/sql.txt"),
        "decisions_json" => include_str!("plan_golden/decisions_json.txt"),
        "decisions_xml" => include_str!("plan_golden/decisions_xml.txt"),
        "decisions_sql" => include_str!("plan_golden/decisions_sql.txt"),
        _ => unreachable!("known grammars only"),
    }
}

/// Regenerate with `UPDATE_GOLDEN=1 cargo test --test plan`; review
/// the diff — a golden moves only with a recorded reason.
fn check_or_update(name: &str, d: &str) {
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(format!("tests/plan_golden/{name}.txt"), d).unwrap();
        return;
    }
    assert_eq!(d, golden(name), "{name} golden drift");
}

/// The default speed choices. Separate from the plan goldens, which stay the
/// no-move gate for what the planner proposes.
fn decisions(regexes: &[parso::re::Re<char>], ws_chars: &[char]) -> String {
    let ws = ws_bytes(ws_chars);
    let Some(parso::planner::Planned::Groups(lex)) = plan(regexes, &ws, Mode::Lex) else {
        panic!("lex always plans")
    };
    let structural = plan(regexes, &ws, Mode::Structural);
    parso::planner::decide(&lex, structural.as_ref(), &Default::default())
        .expect("no overrides, nothing to refuse")
        .dump()
}

#[test]
fn golden_decisions() {
    check_or_update("decisions_json", &decisions(&json(), &[' ']));
    check_or_update("decisions_xml", &decisions(&xml(), &[' ', '\t', '\n', '\r']));
    check_or_update("decisions_sql", &decisions(&sql(), &[' ']));
}

#[test]
fn golden_json() {
    check_or_update("json", &dump(&json(), &[' ']));
}

#[test]
fn golden_xml() {
    check_or_update("xml", &dump(&xml(), &[' ', '\t', '\n', '\r']));
}

#[test]
fn golden_sql() {
    check_or_update("sql", &dump(&sql(), &[' ']));
}

/// The no-move gate, structural form: over the real grammars the
/// exact-firsts route and the syntactic route plan identically — the
/// goldens pin the dump, this pins the equivalence of the routes.
#[test]
fn verified_route_matches_syntactic_on_the_real_grammars() {
    let cases: Vec<(&str, Vec<parso::re::Re<char>>, Vec<char>)> = vec![
        ("json", json(), vec![' ']),
        ("xml", xml(), vec![' ', '\t', '\n', '\r']),
        ("sql", sql(), vec![' ']),
    ];
    for (name, regexes, ws_chars) in &cases {
        let lexer = checked(regexes, ws_chars);
        let ws = ws_bytes(ws_chars);
        for mode in [Mode::Lex, Mode::Structural] {
            let a = plan(regexes, &ws, mode).map(|p| p.dump());
            let b =
                plan_verified(&lexer, regexes, &ws, mode).map(|p| p.dump());
            assert_eq!(a, b, "{name} {mode:?} routes must agree");
        }
    }
}

/// The fixture transcription is a CHECKED mirror now: `plan_common::json`
/// (the de-facto seventh copy of the rule list) must equal the DSL's own
/// emitted lexer rule-for-rule (`Re: PartialEq`) — the bridge round's
/// closing differential; a DSL edit that forgets the fixture fails here
/// instead of silently planning a different grammar than the scanner
/// scans.
#[cfg(feature = "json")]
#[test]
fn plan_fixture_matches_the_emitted_lexer() {
    let emitted = parso::json::grammar::jsontoken::lexer();
    assert_eq!(emitted.regexes(), plan_common::json());
}
