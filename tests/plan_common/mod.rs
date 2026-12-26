//! The three real grammars transcribed — json's eleven tokens, xml's
//! thirteen (both families), sql's block strings — plus the planning
//! helpers around them. Shared by the golden-plan tests and the D5
//! verifier so the fixtures cannot drift apart between them.
#![allow(dead_code)]

use parso::lex::Lexer;
use parso::planner::{plan, plan_verified, Mode};
use parso::re::Re;
use std::ops::RangeInclusive;

/// Ranges spelled as one set: the DSL's `'0'..='9'` sugar, expanded.
pub fn chars(ranges: &[RangeInclusive<char>]) -> Vec<char> {
    ranges.iter().flat_map(Clone::clone).collect()
}

pub fn entity() -> Re<char> {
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

/// json's eleven tokens (the jsontok DSL order) — a faithful
/// transcription, rule for rule, PINNED equal to the emitted lexer
/// by `plan_fixture_matches_the_emitted_lexer` (this fixture feeds
/// the plan goldens, so a transcription drift means the goldens
/// describe a different grammar than the scanner scans — the first
/// run of that pin caught exactly this: the old fixture's string
/// body excluded the raw whitespace the DSL accepts, and its number
/// was a sign-cased union the DSL lowers differently).
pub fn json() -> Vec<Re<char>> {
    let digit = Re::set('0'..='9');
    let hex = Re::set(chars(&['0'..='9', 'a'..='f', 'A'..='F']));
    let str_body = Re::not_set(['"', '\\'])
        .union(
            Re::sym('\\').concat(Re::set([
                '"', '\\', '/', 'b', 'f', 'n', 'r', 't',
            ])),
        )
        .union(
            Re::sym('\\')
                .concat(Re::sym('u'))
                .concat(hex.clone())
                .concat(hex.clone())
                .concat(hex.clone())
                .concat(hex),
        )
        .star();
    let str_tok =
        Re::sym('"').concat(str_body).concat(Re::sym('"'));
    let int = Re::sym('0')
        .union(Re::set('1'..='9').concat(digit.clone().star()));
    let num_tok = Re::sym('-')
        .opt()
        .concat(int)
        .concat(
            (Re::sym('.').concat(digit.clone().plus())).opt(),
        )
        .concat(
            (Re::sym('e')
                .union(Re::sym('E'))
                .concat(
                    Re::sym('+').union(Re::sym('-')).opt(),
                )
                .concat(digit.clone().plus()))
            .opt(),
        );
    vec![
        str_tok,
        num_tok,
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
}

/// xml's thirteen tokens (the xmllex DSL order).
pub fn xml() -> Vec<Re<char>> {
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
pub fn sql() -> Vec<Re<char>> {
    let body = Re::not_set(['\'']);
    let string = Re::sym('\'')
        .concat(Re::string(['\'', '\'']).union(body).star())
        .concat(Re::sym('\''));
    vec![string, Re::set('a'..='z').plus()]
}

/// The checked lexer over a transcription (the six checks pass).
pub fn checked(regexes: &[Re<char>], ws_chars: &[char]) -> Lexer<char> {
    let mut sorted = ws_chars.to_vec();
    sorted.sort_unstable();
    Lexer::new(sorted[0], Re::set(ws_chars.iter().copied()), regexes.to_vec())
        .expect("the transcriptions construct")
}

pub fn ws_bytes(ws_chars: &[char]) -> Vec<u8> {
    ws_chars.iter().map(|c| *c as u32 as u8).collect()
}

/// Both modes' plans, verified route with syntactic fallback — the
/// route the macro takes.
pub fn dump(regexes: &[Re<char>], ws_chars: &[char]) -> String {
    let lexer = checked(regexes, ws_chars);
    let ws = ws_bytes(ws_chars);
    let mut out = String::new();
    for mode in [Mode::Lex, Mode::Structural] {
        let p = plan_verified(&lexer, regexes, &ws, mode)
            .or_else(|| plan(regexes, &ws, mode));
        match p {
            Some(p) => out.push_str(&p.dump()),
            None => out.push_str(&format!("plan: {mode:?} declined\n")),
        }
    }
    out
}
