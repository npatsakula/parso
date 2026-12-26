//! Golden plans: the planner's rendering pinned byte-for-byte for the
//! three real grammars (json's twelve tokens, xml's thirteen, sql's
//! two). The planner's internals will change (exact firsts, verified
//! proposals); these snapshots are the no-move gate — the plan itself
//! moves only with a recorded reason.

use parso::re::Re;
use std::ops::RangeInclusive;

/// Ranges spelled as one set: the DSL's `'0'..='9'` sugar, expanded.
fn chars(ranges: &[RangeInclusive<char>]) -> Vec<char> {
    ranges.iter().flat_map(Clone::clone).collect()
}

fn entity() -> Re<char> {
    // `& ( '#' d+ | '#' x h+ | "lt" | "gt" | "amp" | "quot" | "apos" ) ';'`
    let name = |n: &[char]| Re::string(n.iter().copied());
    let num = Re::sym('#').concat(Re::set('0'..='9').plus());
    let hex = Re::string(['#', 'x'])
        .concat(Re::set(chars(&['0'..='9', 'a'..='f', 'A'..='F'])).plus());
    let names = Re::union_all([
        name(&['l', 't']),
        name(&['g', 't']),
        name(&['a', 'm', 'p']),
        name(&['q', 'u', 'o', 't']),
        name(&['a', 'p', 'o', 's']),
    ]);
    Re::sym('&')
        .concat(Re::union_all([num, hex, names]))
        .concat(Re::sym(';'))
}

/// json's twelve tokens (the jsontok DSL order).
fn json() -> Vec<Re<char>> {
    let ws_body = Re::not_set([
        '"', '\\', ' ', '\t', '\n', '\r',
    ])
    .union(Re::string(['\\', '\\']))
    .union(Re::string(['\\', '/']))
    .union(Re::string(['\\', 'b']))
    .union(Re::string(['\\', 'f']))
    .union(Re::string(['\\', 'n']))
    .union(Re::string(['\\', 'r']))
    .union(Re::string(['\\', 't']));
    let str_esc = ws_body.clone().union(
        Re::string(['\\', 'u'])
            .concat(Re::set(chars(&['0'..='9', 'a'..='f', 'A'..='F'])).repeat(4, 4)),
    );
    let frac = Re::sym('.').concat(Re::set('0'..='9').plus());
    let exp = Re::set(['e', 'E'])
        .concat(Re::set(['+', '-']).opt())
        .concat(Re::set('0'..='9').plus());
    let num_tail = frac.opt().concat(exp).opt();
    let leading_zero = Re::sym('0').concat(num_tail.clone());
    let leading_digit = Re::set('1'..='9')
        .concat(Re::set('0'..='9').star())
        .concat(num_tail.clone());
    let negative = Re::sym('-').concat(leading_zero.clone())
        .union(Re::sym('-').concat(leading_digit.clone()));
    vec![
        Re::sym('"').concat(str_esc).concat(Re::sym('"')),
        leading_zero.union(leading_digit).union(negative),
        Re::sym('{'),
        Re::sym('}'),
        Re::sym('['),
        Re::sym(']'),
        Re::sym(','),
        Re::sym(':'),
        Re::string(['t', 'r', 'u', 'e']),
        Re::string(['f', 'a', 'l', 's', 'e']),
        Re::string(['n', 'u', 'l', 'l']),
    ]
    .into_iter()
    .take(11)
    .collect()
}

/// xml's thirteen tokens (the xmllex DSL order).
fn xml() -> Vec<Re<char>> {
    let word = Re::not_set([
        '<', '>', '/', '&', '=', '"', '\'', ' ', '\t', '\n', '\r',
    ])
    .plus();
    let eq = Re::sym('=');
    let slash = Re::sym('/');
    let lt = Re::sym('<');
    let lt_slash = Re::string(['<', '/']);
    let gt = Re::sym('>');
    let slash_gt = Re::string(['/', '>']);
    let attr_dq = Re::sym('"')
        .concat(
            Re::not_set(['"', '<', '>', '&'])
                .union(entity())
                .star(),
        )
        .concat(Re::sym('"'));
    let attr_sq = Re::sym('\'')
        .concat(
            Re::not_set(['\'', '<', '>', '&'])
                .union(entity())
                .star(),
        )
        .concat(Re::sym('\''));
    let comment = Re::string(['<', '!', '-', '-'])
        .concat(
            Re::not_set(['-'])
                .union(Re::sym('-').concat(Re::not_set(['-'])))
                .star(),
        )
        .concat(Re::sym('-').opt())
        .concat(Re::string(['-', '-', '>']));
    let cdata_body = Re::not_set([']'])
        .union(Re::sym(']').concat(Re::not_set([']'])))
        .union(
            Re::string([']', ']'])
                .concat(Re::sym(']').star())
                .concat(Re::not_set(['>', ']'])),
        );
    let cdata = Re::string(['<', '!', '['])
        .concat(Re::string(['C', 'D', 'A', 'T', 'A']))
        .concat(Re::sym('['))
        .concat(cdata_body.star())
        .concat(Re::sym(']').opt())
        .concat(Re::sym(']').star())
        .concat(Re::string([']', ']', '>']));
    let pi = Re::string(['<', '?'])
        .concat(
            Re::not_set(['?'])
                .union(
                    Re::sym('?')
                        .plus()
                        .concat(Re::not_set(['?', '>'])),
                )
                .star(),
        )
        .concat(Re::sym('?').star())
        .concat(Re::string(['?', '>']));
    vec![
        word,
        entity(),
        eq,
        slash,
        lt,
        lt_slash,
        gt,
        slash_gt,
        attr_dq,
        attr_sq,
        comment,
        cdata,
        pi,
    ]
}

/// sql's block-comment strings (the `''` escape/close trap).
fn sql() -> Vec<Re<char>> {
    let body = Re::not_set(['\'']);
    let string = Re::sym('\'')
        .concat(Re::string(['\'', '\'']).union(body).star())
        .concat(Re::sym('\''));
    vec![string, Re::set('a'..='z').plus()]
}

use parso::lex::Lexer;
use parso::planner::{plan, plan_verified, Mode};

fn checked(regexes: &[Re<char>], ws_chars: &[char]) -> Lexer<char> {
    let mut sorted = ws_chars.to_vec();
    sorted.sort_unstable();
    Lexer::new(sorted[0], Re::set(ws_chars.iter().copied()), regexes.to_vec())
        .expect("the transcriptions construct")
}

fn dump(grammar: &str, regexes: &[Re<char>], ws_chars: &[char]) -> String {
    let lexer = checked(regexes, ws_chars);
    let ws: Vec<u8> = ws_chars.iter().map(|c| *c as u32 as u8).collect();
    let mut out = String::new();
    for mode in [Mode::Lex, Mode::Structural] {
        // The route the macro takes: exact firsts, syntactic fallback.
        let p = plan_verified(&lexer, regexes, &ws, mode)
            .or_else(|| plan(regexes, &ws, mode));
        match p {
            Some(p) => out.push_str(&p.dump()),
            None => out.push_str(&format!("plan: {mode:?} declined\n")),
        }
    }
    let _ = grammar;
    out
}

/// The no-move gate, structural form: over the real grammars the
/// exact-firsts route and the syntactic route plan identically — the
/// goldens pin the dump, this pins the equivalence of the routes.
#[test]
fn verified_route_matches_syntactic_on_the_real_grammars() {
    let cases: Vec<(&str, Vec<Re<char>>, Vec<char>)> = vec![
        ("json", json(), vec![' ']),
        ("xml", xml(), vec![' ', '\t', '\n', '\r']),
        ("sql", sql(), vec![' ']),
    ];
    for (name, regexes, ws_chars) in &cases {
        let lexer = checked(regexes, ws_chars);
        let ws: Vec<u8> = ws_chars.iter().map(|c| *c as u32 as u8).collect();
        for mode in [Mode::Lex, Mode::Structural] {
            let a = plan(regexes, &ws, mode).map(|p| p.dump());
            let b = plan_verified(&lexer, regexes, &ws, mode).map(|p| p.dump());
            assert_eq!(a, b, "{name} {mode:?} routes must agree");
        }
    }
}

fn golden(name: &str) -> &'static str {
    match name {
        "json" => include_str!("plan_golden/json.txt"),
        "xml" => include_str!("plan_golden/xml.txt"),
        "sql" => include_str!("plan_golden/sql.txt"),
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

#[test]
fn golden_json() {
    check_or_update("json", &dump("json", &json(), &[' ']));
}

#[test]
fn golden_xml() {
    check_or_update("xml", &dump("xml", &xml(), &[' ', '\t', '\n', '\r']));
}

#[test]
fn golden_sql() {
    check_or_update("sql", &dump("sql", &sql(), &[' ']));
}
