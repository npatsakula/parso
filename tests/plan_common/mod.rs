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

/// json's eleven tokens (the jsontok DSL order).
pub fn json() -> Vec<Re<char>> {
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
        Re::string(['\\', 'u']).concat(
            Re::set(chars(&['0'..='9', 'a'..='f', 'A'..='F'])).repeat(4, 4),
        ),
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
