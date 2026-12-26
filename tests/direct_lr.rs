//! The direct-coded tier against the reference: `parse_kinds`, the tape
//! and the tree must agree with `Lr::parse` on trees and on errors. Token
//! streams are walked from `Lr::parse`'s own expected sets, so nearly all
//! of them are valid, then some get one token broken.
//!
//! The emitted tier exists per `grammar!`, so random grammars can't reach
//! it here. These grammars cover the shapes that change the emitted code.
//! The tape and tree alone are tested on random grammars below, which is
//! also where transparent links are covered: only the runtime `Grammar`
//! can write them, because every `grammar!` alternative names a production.
//!
//! The same grammars are read again by a `Parser`, a token at a time with
//! every reduction taken by a callback: it must say what the batch says,
//! and must stop and go on at any reduction the callback pauses at without
//! saying one twice or losing one. The grammars walked from their tables
//! have the same `Parser`, and are checked the same way; `tabled` and
//! `nested` being one grammar, their sessions must say the same thing.

#![cfg(feature = "macros")]

use parso_core::cfg::{Ast, CfgError, Grammar, Sym, Tok};
use parso::lr::{ExpectedTerm, Lr, ParseError, RuleId, Term};
use parso::tape::{Child, Reduction, RuleShape, RuleSym, Tree};
use proptest::prelude::*;
use parso_test_support::Rng;

parso::lexer! {
    Words {
        ws = [' '];
        Id = ['a'..='z']+;
        Num = ['0'..='9']+;
        Plus = "+";
        Star = "*";
        Open = "(";
        Close = ")";
        Comma = ",";
        Bang = "!";
    }
}

parso::grammar! {
    nested {
        tokens words;
        start expr;
        terminal '+' = Plus;
        terminal '*' = Star;
        terminal '(' = Open;
        terminal ')' = Close;
        rule atom {
            Id = "id",
            Num = "num",
            '(' expr ')' = "paren",
        }
        rule product {
            atom = "one",
            product '*' atom = "times",
        }
        rule expr {
            product = "one",
            expr '+' product = "plus",
        }
    }
}

parso::grammar! {
    lists {
        tokens words;
        start list;
        terminal '(' = Open;
        terminal ')' = Close;
        terminal ',' = Comma;
        rule list {
            '(' items ')' = "list",
            Id = "id",
        }
        rule items {
            = "nil",
            list rest = "cons",
        }
        rule rest {
            = "nil",
            ',' list rest = "more",
        }
    }
}

// The same, walked from its tables: what a grammar of thousands of
// states is, asked for.
parso::grammar! {
    tabled {
        tokens words;
        start expr;
        tables;
        terminal '+' = Plus;
        terminal '*' = Star;
        terminal '(' = Open;
        terminal ')' = Close;
        rule atom {
            Id = "id",
            Num = "num",
            '(' expr ')' = "paren",
        }
        rule product {
            atom = "one",
            product '*' atom = "times",
        }
        rule expr {
            product = "one",
            expr '+' product = "plus",
        }
    }
}

// Tiers, whose steps from one to the next the tables take in no
// reduction, as code and from tables.
parso::grammar! {
    tiers {
        tokens words;
        start expr;
        terminal '+' = Plus;
        terminal '*' = Star;
        terminal '(' = Open;
        terminal ')' = Close;
        terminal ',' = Comma;
        terminal '!' = Bang;
        rule expr {
            right { Id ',' expr = "then" }
            left { expr '+' expr = "plus" }
            left { expr '*' expr = "times" }
            right { '!' expr = "not" }
            left { expr atom = "apply" }
            right atom { expr '!' = "sure" }
            Id = "id",
            Num = "num",
            '(' expr ')' = "paren",
        }
    }
}

parso::grammar! {
    tiers_tabled {
        tokens words;
        start expr;
        tables;
        terminal '+' = Plus;
        terminal '*' = Star;
        terminal '(' = Open;
        terminal ')' = Close;
        terminal ',' = Comma;
        terminal '!' = Bang;
        rule expr {
            right { Id ',' expr = "then" }
            left { expr '+' expr = "plus" }
            left { expr '*' expr = "times" }
            right { '!' expr = "not" }
            left { expr atom = "apply" }
            right atom { expr '!' = "sure" }
            Id = "id",
            Num = "num",
            '(' expr ')' = "paren",
        }
    }
}

// Right recursion: the stack grows with the input before any reduction.
parso::grammar! {
    right {
        tokens words;
        start seq;
        terminal '!' = Bang;
        rule seq {
            Id = "end",
            Id '!' seq = "more",
        }
    }
}

// Needs LR(1) lookahead to choose the reduction, and has a rule of only
// exact terminals.
parso::grammar! {
    lookahead {
        tokens words;
        start s;
        terminal '+' = Plus;
        terminal '*' = Star;
        terminal '!' = Bang;
        rule s {
            a '+' = "first",
            b '*' = "second",
            '!' '!' = "bangs",
        }
        rule a { Id = "a", }
        rule b { Id = "b", }
    }
}

// A start that can be empty: the empty input is a reduction of nothing.
parso::grammar! {
    empty {
        tokens words;
        start opt;
        terminal '!' = Bang;
        rule opt {
            = "none",
            '!' = "some",
        }
    }
}

// The same, walked from its tables.
parso::grammar! {
    empty_tabled {
        tokens words;
        start opt;
        tables;
        terminal '!' = Bang;
        rule opt {
            = "none",
            '!' = "some",
        }
    }
}

const KIND_COUNT: u8 = words::K_Bang + 2;

/// Choices proptest drew, taken in turn, the first once they run out:
/// a failing walk shrinks to the fewest and smallest.
struct Draws<'a>(std::slice::Iter<'a, usize>);

impl Draws<'_> {
    fn below(&mut self, n: usize) -> usize {
        self.0.next().map_or(0, |d| d % n)
    }
}

/// The session's check of a module with a `Parser`: the same kinds given a
/// token at a time, every reduction taken by a callback that goes on,
/// must give the walk's verdict and, where it accepts, its tape, as the
/// reductions come.
macro_rules! session_check {
    ($m:ident, $kinds:ident, $got:ident, $tape:ident) => {{
        let mut session = $m::Parser::new();
        let mut stepped: Vec<Reduction> = Vec::new();
        let mut input = match $kinds.first() {
            Some(&k) => $m::Input::Token(k),
            None => $m::Input::Eof,
        };
        let stepped_verdict = loop {
            match session.advance(input, &mut |rule, end| {
                stepped.push(Reduction { rule, end });
                $m::Control::Continue
            }) {
                $m::Progress::Output => panic!("a callback that goes on paused the walk on {:?}", $kinds),
                $m::Progress::NeedInput => {
                    input = match $kinds.get(session.position()) {
                        Some(&k) => $m::Input::Token(k),
                        None => $m::Input::Eof,
                    }
                }
                $m::Progress::Finished => break Ok(()),
                $m::Progress::Error(e) => break Err(e),
            }
        };
        prop_assert_eq!(&stepped_verdict, &$got, "the session's verdict on {:?}", $kinds);
        if $got.is_ok() {
            prop_assert_eq!(&stepped, &$tape, "the session's reductions on {:?}", $kinds);
        }
    }};
}

macro_rules! differential {
    ($test:ident, $m:ident, session) => {
        differential!($test, $m, session_check);
    };
    ($test:ident, $m:ident, $check:ident) => {
        proptest! {
            #![proptest_config(ProptestConfig::with_cases(512))]
            #[test]
            fn $test(draws in proptest::collection::vec(any::<usize>(), 0..64), len in 0usize..48, breaks in any::<bool>()) {
                let kinds_of = |t: &ExpectedTerm<char, &'static str>| -> Option<u8> {
                    let term = match t {
                        ExpectedTerm::Eof => return None,
                        ExpectedTerm::Term(Term::Exact(c)) => parso_core::compat::Term::Exact(*c),
                        ExpectedTerm::Term(Term::Payload(p)) => parso_core::compat::Term::Payload(*p),
                    };
                    let i = $m::TERMINALS.iter().position(|x| *x == term)?;
                    Some($m::TERMINAL_KINDS[i])
                };
                let to_tok = |i: usize, k: u8| -> Tok<char, (u32, &'static str)> {
                    let i2 = $m::TERMINAL_KINDS.iter().position(|x| *x == k);
                    match i2.map(|i2| &$m::TERMINALS[i2]) {
                        Some(parso_core::compat::Term::Exact(c)) => Tok::Exact(*c),
                        Some(parso_core::compat::Term::Payload(p)) => Tok::Payload((i as u32, *p)),
                        None => Tok::Payload((i as u32, "unused")),
                    }
                };
                let convert = |p: &(u32, &'static str)| p.1;
                let grammar = $m::grammar();
                // As `grammar!` has them: a tier's step to the next taken out.
                let lr = Lr::try_compile(&grammar.checked(&$m::START).unwrap())
                    .unwrap()
                    .without_units(|prod| prod.is_some_and(|p| p.to_string() == "$next"));
                let mut rng = Draws(draws.iter());
                let mut kinds: Vec<u8> = Vec::new();
                loop {
                    let toks: Vec<_> =
                        kinds.iter().enumerate().map(|(i, k)| to_tok(i, *k)).collect();
                    let expected: Vec<_> = match lr.parse(&convert, &toks) {
                        Ok(_) if kinds.len() >= len => break,
                        Ok(_) => {
                            // Complete but short: extend it, if some
                            // terminal can follow.
                            let mut more = Vec::new();
                            for k in 0..KIND_COUNT {
                                let mut t = toks.clone();
                                t.push(to_tok(toks.len(), k));
                                if let Err(ParseError { pos, expected }) = lr.parse(&convert, &t) {
                                    if pos == toks.len() {
                                        more = expected;
                                        break;
                                    }
                                }
                            }
                            more
                        }
                        Err(ParseError { expected, .. }) => expected,
                    };
                    let choices: Vec<u8> = expected.iter().filter_map(kinds_of).collect();
                    if choices.is_empty() {
                        break;
                    }
                    kinds.push(choices[rng.below(choices.len())]);
                    if kinds.len() > 400 {
                        break;
                    }
                }
                if breaks && !kinds.is_empty() {
                    let at = rng.below(kinds.len());
                    kinds[at] = rng.below(KIND_COUNT as usize) as u8;
                }

                let toks: Vec<_> = kinds.iter().enumerate().map(|(i, k)| to_tok(i, *k)).collect();
                let want = lr.parse(&convert, &toks);
                let mut tape: Vec<Reduction> = Vec::new();
                let got = $m::parse_kinds(&kinds, &mut tape);
                match (&want, &got) {
                    (Ok(ast), Ok(())) => {
                        let shapes = $m::rule_shapes();
                        let mut tree = Tree::new();
                        tree.fold(&shapes, &tape);
                        let rebuilt = tree.to_ast(&shapes, |t| match toks[t as usize] {
                            Tok::Payload(p) => p,
                            Tok::Exact(_) => panic!("exact terminals are not children"),
                        });
                        prop_assert_eq!(&rebuilt, ast);
                    }
                    (Err(a), Err(b)) => prop_assert_eq!(a, b),
                    _ => prop_assert!(false, "verdicts differ on {:?}: {:?} vs {:?}", kinds, want.is_ok(), got),
                }

                $check!($m, kinds, got, tape);
            }
        }
    };
}

differential!(nested_agrees, nested, session);
differential!(lists_agree, lists, session);
differential!(right_recursion_agrees, right, session);
differential!(lookahead_agrees, lookahead, session);
differential!(empty_agrees, empty, session);
differential!(empty_from_tables_agree, empty_tabled, session);
differential!(tables_agree, tabled, session);
differential!(tiers_agree, tiers, session);
differential!(tiers_from_tables_agree, tiers_tabled, session);

/// The tables are built of a checked grammar only: a symbol naming no
/// nonterminal, or a start that is none, is refused where it is checked
/// and never reaches the construction (which indexed by both).
#[test]
fn tables_are_built_only_from_a_checked_grammar() {
    type G = Grammar<char, char, &'static str, &'static str, &'static str>;
    let dangling = G::from_prods([("n", "s", Some("p"), vec![Sym::NonTerm("missing")])]).unwrap();
    assert_eq!(dangling.checked(&"s").err(), Some(CfgError::NtNotFound("missing")));
    let one = G::from_prods([("n", "s", Some("p"), vec![Sym::Exact('a')])]).unwrap();
    assert_eq!(one.checked(&"nostart").err(), Some(CfgError::StartNotFound("nostart")));
    assert!(Lr::try_compile(&one.checked(&"s").unwrap()).is_some());
}

#[test]
fn a_kind_outside_the_grammar_is_an_error_not_end_of_input() {
    let mut tape = Vec::new();
    // `seq` is complete after an Id, so treating 255 as the end of input
    // would accept here.
    let err = right::parse_kinds(&[words::K_Id, 255], &mut tape).unwrap_err();
    assert_eq!(err.pos, 1);
}

// ---- the session: a `Parser` the caller keeps, a token at a time

/// What a session said, in the order it said it: each reduction as the
/// callback took it, and what each step ended in.
#[derive(Debug, PartialEq, Eq)]
enum Said {
    Reduced(Reduction),
    NeedInput,
    Output,
    Finished,
    Error(ParseError<char, &'static str>),
}

/// The session of the parser `$parser`, of the module `$m`, over `$kinds`:
/// a token at a time, the end of input after them, and all it said in
/// order. The callback pauses the walk at the reduction for which
/// `$pause(index, rule, end)` holds, if any; it goes on from there with
/// `Input::Pending`, as a caller would.
macro_rules! session_with {
    ($parser:expr, $m:ident, $kinds:expr, $pause:expr) => {{
        let parser: &mut $m::Parser = $parser;
        let mut said = Vec::new();
        let mut nth = 0usize;
        let mut input = match $kinds.first() {
            Some(&k) => $m::Input::Token(k),
            None => $m::Input::Eof,
        };
        loop {
            match parser.advance(input, &mut |rule, end| {
                said.push(Said::Reduced(Reduction { rule, end }));
                let i = nth;
                nth += 1;
                if $pause(i, rule, end) {
                    $m::Control::Pause
                } else {
                    $m::Control::Continue
                }
            }) {
                $m::Progress::NeedInput => {
                    said.push(Said::NeedInput);
                    input = match $kinds.get(parser.position()) {
                        Some(&k) => $m::Input::Token(k),
                        None => $m::Input::Eof,
                    };
                }
                $m::Progress::Output => {
                    said.push(Said::Output);
                    input = $m::Input::Pending;
                }
                $m::Progress::Finished => {
                    said.push(Said::Finished);
                    break;
                }
                $m::Progress::Error(e) => {
                    said.push(Said::Error(e));
                    break;
                }
            }
        }
        said
    }};
}

/// A session of a new parser of the module `$m` over `$kinds`: all it
/// said in order, and the parser as it is left.
macro_rules! session {
    ($m:ident, $kinds:expr) => {
        session!($m, $kinds, |_, _, _| false)
    };
    ($m:ident, $kinds:expr, $pause:expr) => {{
        let mut parser = $m::Parser::new();
        let said = session_with!(&mut parser, $m, $kinds, $pause);
        (parser, said)
    }};
}

/// The rule of `$m` of node `$n` by production `$p`, as a tape and a
/// session name a reduction.
macro_rules! rule_of {
    ($m:ident, $n:ident, $p:ident) => {{
        let shapes = $m::rule_shapes();
        (0..shapes.len())
            .find(|&r| shapes[r].node == &$m::Node::$n && shapes[r].prod == Some(&$m::Prod::$p))
            .unwrap()
    }};
}

/// The reductions of what a session said.
fn reduced_of(said: &[Said]) -> Vec<Reduction> {
    said.iter()
        .filter_map(|s| match s {
            Said::Reduced(r) => Some(*r),
            _ => None,
        })
        .collect()
}

#[test]
fn a_session_takes_a_token_at_a_time_and_says_what_the_tape_says() {
    let kinds = [words::K_Open, words::K_Id, words::K_Comma, words::K_Id, words::K_Close];
    let mut tape = Vec::new();
    lists::parse_kinds(&kinds, &mut tape).unwrap();
    let (parser, said) = session!(lists, kinds);
    // Each token is asked for and then taken: once per token, and the
    // position moves with the taking.
    assert_eq!(said.iter().filter(|s| **s == Said::NeedInput).count(), kinds.len());
    assert_eq!(said.last(), Some(&Said::Finished));
    assert_eq!(parser.position(), kinds.len());
    // The reductions are the tape's, in its order, each said once, and
    // each before the step it was made in ended.
    assert_eq!(reduced_of(&said), tape);
    // The list's own reduction comes only once the end of input is seen,
    // after the last token was taken; the `)` took the `rest` and `items`
    // reductions with it, before it was shifted.
    let list = rule_of!(lists, list, list);
    let items = rule_of!(lists, items, cons);
    let (rest_nil, rest_more) = (rule_of!(lists, rest, nil), rule_of!(lists, rest, more));
    assert_eq!(said[said.len() - 2], Said::Reduced(Reduction { rule: RuleId(list as u16), end: 5 }));
    // `)`: the `rest` of `b` is nothing, then the `, b` rest, then the items.
    let close = said.iter().position(|s| *s == Said::Reduced(Reduction { rule: RuleId(items as u16), end: 4 })).unwrap();
    assert_eq!(said[close - 2], Said::Reduced(Reduction { rule: RuleId(rest_nil as u16), end: 4 }));
    assert_eq!(said[close - 1], Said::Reduced(Reduction { rule: RuleId(rest_more as u16), end: 4 }));
    assert_eq!(said[close + 1], Said::NeedInput);
}

/// What `parse_kinds` from the tables says of each input, which the
/// session from code must say exactly: position and expected set.
fn refused_by_tables(kinds: &[u8]) -> ParseError<char, &'static str> {
    tabled::parse_kinds(kinds, &mut Vec::new()).unwrap_err()
}

#[test]
fn a_session_refuses_before_any_shift_as_the_tables_do() {
    for kinds in [&[words::K_Close][..], &[words::K_Plus], &[words::K_Star], &[words::K_Comma]] {
        let mut tape = Vec::new();
        let direct = nested::parse_kinds(kinds, &mut tape).unwrap_err();
        let (_, said) = session!(nested, kinds);
        assert_eq!(said, [Said::Error(direct.clone())], "{kinds:?}");
        assert_eq!(said, [Said::Error(refused_by_tables(kinds))], "{kinds:?}");
        assert_eq!(direct.pos, 0);
        assert_eq!(
            direct.expected,
            [
                ExpectedTerm::Term(Term::Exact('(')),
                ExpectedTerm::Term(Term::Payload("Id")),
                ExpectedTerm::Term(Term::Payload("Num")),
            ],
            "{kinds:?}"
        );
    }
}

/// After shifts, through a landing chain (an `Id` is an `atom`, a
/// `product` and an `expr` by rules of one symbol, said with the shift),
/// the refusal is where the tables have it, with what they say could
/// stand there: a token refused, the end refused, and an unknown kind.
#[test]
fn a_session_refuses_after_shifts_as_the_tables_do() {
    let inputs: [&[u8]; 7] = [
        // A `*` after `a *`: an atom was needed.
        &[words::K_Id, words::K_Star, words::K_Star],
        // The end after `a +`, after `a *`, and inside a parenthesis.
        &[words::K_Id, words::K_Plus],
        &[words::K_Id, words::K_Star],
        &[words::K_Open, words::K_Id, words::K_Plus],
        // Too many closes, and a kind no rule names after a complete `a`.
        &[words::K_Id, words::K_Close],
        &[words::K_Id, 255],
        // The end inside a parenthesis, after a complete `a`.
        &[words::K_Open, words::K_Id, words::K_Close, words::K_Id],
    ];
    for kinds in inputs {
        let mut tape = Vec::new();
        let direct = nested::parse_kinds(kinds, &mut tape).unwrap_err();
        assert!(direct.pos > 0, "{kinds:?} is refused at once");
        let (_, said) = session!(nested, kinds);
        assert_eq!(said.last(), Some(&Said::Error(direct.clone())), "{kinds:?}");
        assert_eq!(said.last(), Some(&Said::Error(refused_by_tables(kinds))), "{kinds:?}");
        // The reductions before the refusal are the walk's, as the tape
        // has them: callbacks before an error.
        assert_eq!(reduced_of(&said), tape, "{kinds:?}");
    }
    // The tier steps are landings through the `$next` units: the same
    // verdict, error and tape from code as from tables, and the session
    // the same again.
    let tiers: [&[u8]; 7] = [
        // `a , a` needs a `!` after the tier step.
        &[words::K_Id, words::K_Comma, words::K_Id, words::K_Comma],
        &[words::K_Id, words::K_Comma, words::K_Id, words::K_Bang, words::K_Bang],
        &[words::K_Bang, words::K_Bang],
        &[words::K_Id, words::K_Plus, words::K_Star],
        &[words::K_Open, words::K_Id, words::K_Bang, words::K_Close, words::K_Bang, words::K_Bang],
        &[words::K_Id, words::K_Id],
        &[words::K_Id, words::K_Bang, words::K_Close],
    ];
    let (mut accepted, mut refused) = (0, 0);
    for kinds in tiers {
        let mut tape = Vec::new();
        let direct = tiers::parse_kinds(kinds, &mut tape);
        let mut tabled_tape = Vec::new();
        let from_tables = tiers_tabled::parse_kinds(kinds, &mut tabled_tape);
        let (_, said) = session!(tiers, kinds);
        match (&direct, &from_tables) {
            (Err(a), Err(b)) => {
                assert_eq!(a, b, "{kinds:?}");
                assert_eq!(said.last(), Some(&Said::Error(a.clone())), "{kinds:?}");
                refused += 1;
            }
            (Ok(()), Ok(())) => {
                assert_eq!(tape, tabled_tape, "{kinds:?}");
                assert_eq!(said.last(), Some(&Said::Finished), "{kinds:?}");
                assert_eq!(reduced_of(&said), tape, "{kinds:?}");
                accepted += 1;
            }
            _ => panic!("the tiers' walk from code and from tables differ on {kinds:?}"),
        }
    }
    assert!(accepted > 0 && refused > 0, "{accepted} accepted, {refused} refused");
}

#[test]
fn a_session_says_the_reductions_the_end_of_input_makes() {
    // `seq` is complete after an Id, and only the end of input says so.
    let end = rule_of!(right, seq, end);
    let more = rule_of!(right, seq, more);
    let (parser, said) = session!(right, [words::K_Id]);
    assert_eq!(said, [Said::NeedInput, Said::Reduced(Reduction { rule: RuleId(end as u16), end: 1 }), Said::Finished]);
    assert_eq!(parser.position(), 1);
    // Right recursion: the stack grows with the input and the reductions
    // come back down it at the end.
    let (parser, said) = session!(right, [words::K_Id, words::K_Bang, words::K_Id, words::K_Bang, words::K_Id]);
    assert_eq!(
        said,
        [
            Said::NeedInput,
            Said::NeedInput,
            Said::NeedInput,
            Said::NeedInput,
            Said::NeedInput,
            Said::Reduced(Reduction { rule: RuleId(end as u16), end: 5 }),
            Said::Reduced(Reduction { rule: RuleId(more as u16), end: 5 }),
            Said::Reduced(Reduction { rule: RuleId(more as u16), end: 5 }),
            Said::Finished,
        ]
    );
    assert_eq!(parser.position(), 5);
}

#[test]
fn a_session_accepts_the_empty_input_by_a_reduction_of_nothing() {
    let none = rule_of!(empty, opt, none);
    let some = rule_of!(empty, opt, some);
    let (parser, said) = session!(empty, []);
    assert_eq!(said, [Said::Reduced(Reduction { rule: RuleId(none as u16), end: 0 }), Said::Finished]);
    assert_eq!(parser.position(), 0);
    let mut tape = Vec::new();
    empty::parse_kinds(&[], &mut tape).unwrap();
    assert_eq!(tape, [Reduction { rule: RuleId(none as u16), end: 0 }]);
    // The other way: `!` is shifted, and its rule, of one symbol, is said
    // with the shift whatever comes next, before the end is asked for.
    let (parser, said) = session!(empty, [words::K_Bang]);
    assert_eq!(
        said,
        [
            Said::Reduced(Reduction { rule: RuleId(some as u16), end: 1 }),
            Said::NeedInput,
            Said::Finished
        ]
    );
    assert_eq!(parser.position(), 1);
    // Any other token is refused at once, as the tables refuse it.
    let (_, said) = session!(empty, [words::K_Id]);
    let err = lr_refuses_empty(&[words::K_Id]);
    assert_eq!(said, [Said::Error(err)]);
}

/// `empty` has no twin walked from tables: the reference is `Lr::parse`.
fn lr_refuses_empty(kinds: &[u8]) -> ParseError<char, &'static str> {
    let convert = |p: &(u32, &'static str)| p.1;
    let lr = Lr::try_compile(&empty::grammar().checked(&empty::START).unwrap()).unwrap();
    let toks: Vec<Tok<char, (u32, &'static str)>> = kinds
        .iter()
        .enumerate()
        .map(|(i, k)| match empty::TERMINAL_KINDS.iter().position(|x| x == k) {
            Some(j) => match empty::TERMINALS[j] {
                parso_core::compat::Term::Exact(c) => Tok::Exact(c),
                parso_core::compat::Term::Payload(p) => Tok::Payload((i as u32, p)),
            },
            None => Tok::Payload((i as u32, "unused")),
        })
        .collect();
    lr.parse(&convert, &toks).unwrap_err()
}

#[test]
fn a_session_is_reset_and_reused() {
    let end = rule_of!(right, seq, end);
    let more = rule_of!(right, seq, more);
    let mut parser = right::Parser::new();
    let run = |parser: &mut right::Parser, kinds: &[u8]| -> Vec<Reduction> {
        let mut tape = Vec::new();
        let mut input = match kinds.first() {
            Some(&k) => right::Input::Token(k),
            None => right::Input::Eof,
        };
        loop {
            match parser.advance(input, &mut |rule, end| {
                tape.push(Reduction { rule, end });
                right::Control::Continue
            }) {
                right::Progress::Output => panic!("a callback that goes on paused the walk on {kinds:?}"),
                right::Progress::NeedInput => {
                    input = match kinds.get(parser.position()) {
                        Some(&k) => right::Input::Token(k),
                        None => right::Input::Eof,
                    }
                }
                right::Progress::Finished => break,
                right::Progress::Error(e) => panic!("accepted {kinds:?}: {e:?}"),
            }
        }
        tape
    };
    let going = &mut |_: RuleId, _: u32| right::Control::Continue;
    // To the end, then back to the start.
    let kinds = [words::K_Id, words::K_Bang, words::K_Id];
    assert_eq!(
        run(&mut parser, &kinds),
        [
            Reduction { rule: RuleId(end as u16), end: 3 },
            Reduction { rule: RuleId(more as u16), end: 3 }
        ]
    );
    assert_eq!(parser.position(), 3);
    parser.reset();
    assert_eq!(parser.position(), 0);
    assert_eq!(run(&mut parser, &[words::K_Id]), [Reduction { rule: RuleId(end as u16), end: 1 }]);
    // A refusal, then back to the start too.
    parser.reset();
    assert_eq!(parser.advance(right::Input::Token(words::K_Id), going), right::Progress::NeedInput);
    assert_eq!(
        parser.advance(right::Input::Token(words::K_Id), going),
        right::Progress::Error(ParseError { pos: 1, expected: vec![ExpectedTerm::Term(Term::Exact('!')), ExpectedTerm::Eof] })
    );
    parser.reset();
    assert_eq!(run(&mut parser, &kinds).len(), 2);
}

#[test]
fn a_session_after_the_end_and_after_a_refusal_says_it_again() {
    // Finished: whatever it is given, the end is said again, and nothing
    // is taken, no reduction made.
    let (mut parser, said) = session!(right, [words::K_Id]);
    assert_eq!(said.last(), Some(&Said::Finished));
    let mut made = 0;
    let counting = &mut |_: RuleId, _: u32| {
        made += 1;
        right::Control::Continue
    };
    for input in [right::Input::Pending, right::Input::Eof, right::Input::Token(words::K_Bang)] {
        assert_eq!(parser.advance(input, counting), right::Progress::Finished);
    }
    assert_eq!((made, parser.position()), (0, 1));
    // Refused: the same error again, with the stack as it stood.
    let (mut parser, said) = session!(nested, [words::K_Id, words::K_Star, words::K_Star]);
    let Said::Error(err) = said.last().unwrap() else { panic!("refused: {said:?}") };
    let counting = &mut |_: RuleId, _: u32| {
        made += 1;
        nested::Control::Continue
    };
    for input in [
        nested::Input::Pending,
        nested::Input::Eof,
        nested::Input::Token(words::K_Id),
        nested::Input::Token(words::K_Open),
    ] {
        assert_eq!(parser.advance(input, counting), nested::Progress::Error(err.clone()));
    }
    assert_eq!((made, parser.position()), (0, 2));
}

#[test]
#[should_panic(expected = "a token is given only once the parser has asked for input")]
fn a_session_is_given_a_token_only_when_it_asks_for_one() {
    let mut parser = nested::Parser::new();
    let pausing = &mut |_: RuleId, _: u32| nested::Control::Pause;
    // `a` is an atom: said with the shift, and the walk pauses there, before
    // the shift's step is done asking for the next token.
    let said = parser.advance(nested::Input::Token(words::K_Id), pausing);
    assert_eq!(said, nested::Progress::Output);
    // The rest of the landing (`a` is a product) waits for the step after.
    assert_eq!(parser.advance(nested::Input::Pending, pausing), nested::Progress::Output);
    assert_eq!(parser.advance(nested::Input::Pending, pausing), nested::Progress::NeedInput);
    // `a +` reduces `expr → product` by the `+`, which is kept: paused
    // there, a token now would be a second one for the same position.
    let said = parser.advance(nested::Input::Token(words::K_Plus), pausing);
    assert_eq!(said, nested::Progress::Output);
    parser.advance(nested::Input::Token(words::K_Id), pausing);
}

#[test]
#[should_panic(expected = "the end of input is given only once the parser has asked for input")]
fn a_session_is_given_the_end_only_when_it_asks_for_input() {
    let mut parser = nested::Parser::new();
    let pausing = &mut |_: RuleId, _: u32| nested::Control::Pause;
    assert_eq!(parser.advance(nested::Input::Token(words::K_Id), pausing), nested::Progress::Output);
    assert_eq!(parser.advance(nested::Input::Pending, pausing), nested::Progress::Output);
    assert_eq!(parser.advance(nested::Input::Pending, pausing), nested::Progress::NeedInput);
    // The end of input reduces `expr → product` too: paused there, it is kept.
    assert_eq!(parser.advance(nested::Input::Eof, pausing), nested::Progress::Output);
    parser.advance(nested::Input::Eof, pausing);
}

/// Pausing in the rules a shift lands by, and in a rule the token looked
/// at makes before it is shifted: exactly what waits for the step after,
/// and nothing said twice.
#[test]
fn a_session_paused_in_a_landing_or_before_a_shift_says_the_rest_and_goes_on() {
    let (id, one, expr_one) = (rule_of!(nested, atom, id), rule_of!(nested, product, one), rule_of!(nested, expr, one));
    let reduced = |r: usize, end: u32| Said::Reduced(Reduction { rule: RuleId(r as u16), end });
    // Paused after the first rule of the landing: the second is the next
    // step's first word, then the token is asked for.
    let (parser, said) = session!(nested, [words::K_Id], |i, _, _| i == 0);
    assert_eq!(said, [reduced(id, 1), Said::Output, reduced(one, 1), Said::NeedInput, reduced(expr_one, 1), Said::Finished]);
    assert_eq!(parser.position(), 1);
    // Paused after the second: nothing waits, and the next step asks.
    let (_, said) = session!(nested, [words::K_Id], |i, _, _| i == 1);
    assert_eq!(said, [reduced(id, 1), reduced(one, 1), Said::Output, Said::NeedInput, reduced(expr_one, 1), Said::Finished]);
    // `a +`: the `+` makes `expr → product` before it is shifted. Paused
    // there, the shift waits for the step after, with the `+` kept; then
    // the `a` after it lands as the first did.
    let (parser, said) = session!(nested, [words::K_Id, words::K_Plus, words::K_Id], |i, _, _| i == 2);
    assert_eq!(
        said,
        [
            reduced(id, 1),
            reduced(one, 1),
            Said::NeedInput,
            reduced(expr_one, 1),
            Said::Output,
            Said::NeedInput,
            // The `a` after the `+` lands as the first did, into the rule
            // it is the product of; the end makes that rule, and no other.
            reduced(id, 3),
            reduced(one, 3),
            Said::NeedInput,
            reduced(rule_of!(nested, expr, plus), 3),
            Said::Finished,
        ]
    );
    assert_eq!(parser.position(), 3);
    // Paused at the rule the end of input makes, the last: the step after
    // finishes the input with nothing more to say.
    let (_, said) = session!(nested, [words::K_Id, words::K_Plus, words::K_Id], |i, _, _| i == 5);
    assert_eq!(said.last(), Some(&Said::Finished));
    assert_eq!(said[said.len() - 2], Said::Output);
}

/// Every way there is to pause: at each reduction of an input in turn,
/// the walk stops once, right after that reduction and its effect, and
/// goes on from there when asked. Every reduction is said exactly once,
/// in the tape's order, and the verdict is the batch's.
macro_rules! pause_check {
    ($m:ident, $kinds:expr) => {{
        let kinds: &[u8] = &$kinds[..];
        let mut tape: Vec<Reduction> = Vec::new();
        let want = $m::parse_kinds(kinds, &mut tape);
        assert!(!tape.is_empty(), "{kinds:?} makes no reduction to pause at");
        let mut outputs = 0usize;
        for pause_at in 0..tape.len() {
            let (parser, said) = session!($m, kinds, |i, _, _| i == pause_at);
            assert_eq!(reduced_of(&said), tape, "{kinds:?}: paused at {pause_at}");
            let at = said.iter().position(|s| *s == Said::Output).unwrap_or_else(|| panic!("{kinds:?}: no output paused at {pause_at}"));
            assert_eq!(said.iter().filter(|s| **s == Said::Output).count(), 1, "{kinds:?}: paused at {pause_at}");
            assert_eq!(said[at - 1], Said::Reduced(tape[pause_at]), "{kinds:?}: paused at {pause_at}");
            match &want {
                Ok(()) => assert_eq!(said.last(), Some(&Said::Finished), "{kinds:?}: paused at {pause_at}"),
                Err(e) => assert_eq!(said.last(), Some(&Said::Error(e.clone())), "{kinds:?}: paused at {pause_at}"),
            }
            assert!(outputs <= tape.len());
            outputs += 1;
            drop(parser);
        }
        assert_eq!(outputs, tape.len());
    }};
}

#[test]
fn a_session_pauses_at_any_reduction_and_goes_on_without_loss() {
    // A landing chain after a shift, a rule by the token before its shift,
    // an end-of-input reduction, a parenthesis' landing, and the tiers'
    // `$next` units, which a goto lands by.
    pause_check!(nested, [words::K_Id, words::K_Plus, words::K_Id, words::K_Star, words::K_Num]);
    pause_check!(nested, [words::K_Open, words::K_Id, words::K_Plus, words::K_Id, words::K_Close, words::K_Star, words::K_Id]);
    pause_check!(nested, [words::K_Id, words::K_Star, words::K_Star]);
    pause_check!(lists, [words::K_Open, words::K_Id, words::K_Comma, words::K_Id, words::K_Close]);
    pause_check!(right, [words::K_Id, words::K_Bang, words::K_Id, words::K_Bang, words::K_Id]);
    pause_check!(empty, [words::K_Bang]);
    pause_check!(empty, []);
    pause_check!(lookahead, [words::K_Id, words::K_Plus]);
    pause_check!(tiers, [words::K_Id, words::K_Comma, words::K_Id, words::K_Bang, words::K_Bang]);
    pause_check!(tiers, [words::K_Open, words::K_Id, words::K_Bang, words::K_Close, words::K_Bang, words::K_Bang]);
    // A pause in a rule the walk makes right before refusing: the error
    // is said by the step after, the same.
    pause_check!(nested, [words::K_Id, words::K_Plus, words::K_Star]);
}

#[test]
fn a_session_keeps_a_deep_stack_off_the_call_stack() {
    let depth = 200_000;
    let mut kinds = vec![words::K_Id, words::K_Bang].repeat(depth);
    kinds.push(words::K_Id);
    let mut tape = Vec::new();
    right::parse_kinds(&kinds, &mut tape).unwrap();
    // A token at a time through the same input: the same reductions.
    let (parser, said) = session!(right, kinds);
    assert_eq!(parser.position(), kinds.len());
    assert_eq!(reduced_of(&said), tape);
    assert_eq!(said.iter().filter(|s| **s == Said::NeedInput).count(), kinds.len());
}

// ---- the same sessions from tables

/// One grammar, direct-coded as `$direct` and walked from its tables as
/// `$tabled`: of `$kinds`, the two batches say the same verdict and the
/// same tape, and a session of the one says all a session of the other
/// does, step for step, pausing at every reduction in turn and at none.
macro_rules! tables_say_as_code {
    ($direct:ident, $tabled:ident, $kinds:expr) => {{
        let kinds: &[u8] = &$kinds[..];
        let mut tape = Vec::new();
        let want = $direct::parse_kinds(kinds, &mut tape);
        let mut from_tables = Vec::new();
        assert_eq!($tabled::parse_kinds(kinds, &mut from_tables), want, "{kinds:?}");
        assert_eq!(from_tables, tape, "{kinds:?}");
        let (_, said) = session!($direct, kinds);
        let (_, from_tables_said) = session!($tabled, kinds);
        assert_eq!(from_tables_said, said, "{kinds:?}");
        for pause_at in 0..tape.len() {
            let (_, said) = session!($direct, kinds, |i, _, _| i == pause_at);
            let (_, from_tables_said) = session!($tabled, kinds, |i, _, _| i == pause_at);
            assert_eq!(from_tables_said, said, "{kinds:?}: paused at {pause_at}");
            assert!(from_tables_said.iter().filter(|s| **s == Said::Output).count() == 1, "{kinds:?}: paused at {pause_at}");
        }
    }};
}

/// Accepted and refused inputs, the empty one and the end-of-input
/// reduction, landing chains after shifts and through the tiers' `$next`
/// units, and an unknown kind: all the same from tables as from code.
#[test]
fn a_session_from_tables_says_what_the_direct_one_does() {
    // The sum grammar: an `Id` lands by an atom and a product, a paren
    // closes onto landings, and the end makes the last rule.
    tables_say_as_code!(nested, tabled, []);
    tables_say_as_code!(nested, tabled, [words::K_Id]);
    tables_say_as_code!(nested, tabled, [words::K_Num]);
    tables_say_as_code!(nested, tabled, [words::K_Id, words::K_Plus, words::K_Num]);
    tables_say_as_code!(nested, tabled, [words::K_Open, words::K_Id, words::K_Star, words::K_Num, words::K_Close]);
    tables_say_as_code!(nested, tabled, [words::K_Open, words::K_Open, words::K_Num, words::K_Close, words::K_Plus, words::K_Id]);
    tables_say_as_code!(nested, tabled, [words::K_Close]);
    tables_say_as_code!(nested, tabled, [words::K_Id, words::K_Star, words::K_Star]);
    tables_say_as_code!(nested, tabled, [words::K_Id, words::K_Plus]);
    tables_say_as_code!(nested, tabled, [words::K_Id, 255]);
    // A start that can be empty: the empty input is one reduction, made
    // by the end of input alone; a `!` is said with its shift.
    tables_say_as_code!(empty, empty_tabled, []);
    tables_say_as_code!(empty, empty_tabled, [words::K_Bang]);
    tables_say_as_code!(empty, empty_tabled, [words::K_Id]);
    // Lists: nils before a `)`, and the end of input after.
    tables_say_as_code!(nested, tabled, [words::K_Open, words::K_Close]);
    // The tiers: `$next` is taken in no reduction, so the tables land by
    // it through a goto, where the walk was paused at the rule before.
    tables_say_as_code!(tiers, tiers_tabled, [words::K_Id]);
    tables_say_as_code!(tiers, tiers_tabled, [words::K_Id, words::K_Comma, words::K_Id, words::K_Bang, words::K_Bang]);
    tables_say_as_code!(tiers, tiers_tabled, [words::K_Open, words::K_Id, words::K_Bang, words::K_Close, words::K_Bang, words::K_Bang]);
    tables_say_as_code!(tiers, tiers_tabled, [words::K_Id, words::K_Comma, words::K_Id, words::K_Comma]);
    tables_say_as_code!(tiers, tiers_tabled, [words::K_Id, words::K_Plus, words::K_Star]);
}

/// The refusal of a session from tables, before any shift and after some,
/// is the tables' own: position and expected set, as `parse_kinds` says
/// them, with the walk's reductions before it.
#[test]
fn a_session_from_tables_refuses_as_the_tables_do() {
    let inputs: [&[u8]; 6] = [
        &[words::K_Close],
        &[words::K_Plus],
        &[words::K_Id, words::K_Star, words::K_Star],
        &[words::K_Id, words::K_Plus],
        &[words::K_Open, words::K_Id, words::K_Plus],
        &[words::K_Id, 255],
    ];
    for kinds in inputs {
        let mut tape = Vec::new();
        let err = tabled::parse_kinds(kinds, &mut tape).unwrap_err();
        let (parser, said) = session!(tabled, kinds);
        assert_eq!(said.last(), Some(&Said::Error(err.clone())), "{kinds:?}");
        assert_eq!(reduced_of(&said), tape, "{kinds:?}");
        assert_eq!(parser.position(), err.pos, "{kinds:?}");
        // Paused at the last reduction before the refusal, the error is
        // still the step after's, the same.
        if !tape.is_empty() {
            let (_, said) = session!(tabled, kinds, |i, _, _| i == tape.len() - 1);
            assert_eq!(said.last(), Some(&Said::Error(err.clone())), "{kinds:?}");
        }
    }
    // The words of the first: what could start a sum, and only that.
    let (parser, said) = session!(tabled, [words::K_Close]);
    let Said::Error(err) = &said[0] else { panic!("{said:?}") };
    assert_eq!(err.pos, 0);
    assert_eq!(
        err.expected,
        [
            ExpectedTerm::Term(Term::Exact('(')),
            ExpectedTerm::Term(Term::Payload("Id")),
            ExpectedTerm::Term(Term::Payload("Num")),
        ]
    );
    assert_eq!(parser.position(), 0);
    // A kind no rule names after a complete `a`: refused there, with what
    // could follow it, the end among it, as `Lr::parse` says.
    let mut tape = Vec::new();
    let err = tabled::parse_kinds(&[words::K_Id, 255], &mut tape).unwrap_err();
    assert_eq!(err.pos, 1);
    assert_eq!(err.expected, [ExpectedTerm::Term(Term::Exact('*')), ExpectedTerm::Term(Term::Exact('+')), ExpectedTerm::Eof]);
    let (parser, said) = session!(tabled, [255]);
    let Said::Error(first) = &said[0] else { panic!("{said:?}") };
    assert_eq!(first.pos, 0);
    assert_eq!(first.expected.len(), 3);
    assert_eq!(parser.position(), 0);
}

/// A parser of `$m` is reset and reused: each of `$taken` in turn and
/// `$refused` among them, each from the start, the same as the batch says
/// it; and after the end and after a refusal, whatever it is given, it
/// says so again and makes nothing.
macro_rules! reuse_check {
    ($m:ident, $taken:expr, $refused:expr) => {{
        let mut parser = $m::Parser::new();
        let mut first = true;
        for kinds in $taken.iter().map(|k| &k[..]).chain([&$refused[..]]).chain([&$taken[0][..]]) {
            if !first {
                parser.reset();
                assert_eq!(parser.position(), 0);
            }
            first = false;
            let mut tape = Vec::new();
            let want = $m::parse_kinds(kinds, &mut tape);
            let said = session_with!(&mut parser, $m, kinds, |_, _, _| false);
            assert_eq!(reduced_of(&said), tape, "{kinds:?}");
            let again = match &want {
                Ok(()) => {
                    assert_eq!(said.last(), Some(&Said::Finished), "{kinds:?}");
                    assert_eq!(parser.position(), kinds.len(), "{kinds:?}");
                    $m::Progress::Finished
                }
                Err(e) => {
                    assert_eq!(said.last(), Some(&Said::Error(e.clone())), "{kinds:?}");
                    assert_eq!(parser.position(), e.pos, "{kinds:?}");
                    $m::Progress::Error(e.clone())
                }
            };
            let mut made = 0;
            let counting = &mut |_: RuleId, _: u32| {
                made += 1;
                $m::Control::Continue
            };
            for input in [$m::Input::Pending, $m::Input::Eof, $m::Input::Token(words::K_Id)] {
                assert_eq!(parser.advance(input, counting), again, "{kinds:?}");
            }
            assert_eq!(made, 0, "{kinds:?}");
        }
    }};
}

#[test]
fn a_parser_from_tables_is_reset_and_reused_and_says_its_end_again() {
    // Inputs of different lengths, so the reuse is across shapes too.
    let (sum, one, paren) = (&[words::K_Id, words::K_Plus, words::K_Num][..], &[words::K_Id][..], &[words::K_Open, words::K_Id, words::K_Close][..]);
    reuse_check!(tabled, [sum, one, paren], &[words::K_Id, words::K_Star, words::K_Star]);
    reuse_check!(empty_tabled, [&[][..], &[words::K_Bang][..]], &[words::K_Id]);
    reuse_check!(tiers_tabled, [&[words::K_Id, words::K_Comma, words::K_Id, words::K_Bang, words::K_Bang][..], &[words::K_Id][..]], &[words::K_Id, words::K_Id]);
    // The direct-coded one, the same way.
    reuse_check!(right, [&[words::K_Id, words::K_Bang, words::K_Id][..], &[words::K_Id][..]], &[words::K_Id, words::K_Id]);
}

#[test]
fn a_session_from_tables_pauses_at_any_reduction_and_goes_on_without_loss() {
    pause_check!(tabled, [words::K_Id, words::K_Plus, words::K_Id, words::K_Star, words::K_Num]);
    pause_check!(tabled, [words::K_Open, words::K_Id, words::K_Plus, words::K_Id, words::K_Close, words::K_Star, words::K_Id]);
    pause_check!(tabled, [words::K_Id, words::K_Plus, words::K_Star]);
    pause_check!(empty_tabled, []);
    pause_check!(empty_tabled, [words::K_Bang]);
    pause_check!(tiers_tabled, [words::K_Id, words::K_Comma, words::K_Id, words::K_Bang, words::K_Bang]);
    pause_check!(tiers_tabled, [words::K_Open, words::K_Id, words::K_Bang, words::K_Close, words::K_Bang, words::K_Bang]);
    // The same pausing said the same as from code.
    let kinds = [words::K_Id, words::K_Plus, words::K_Num];
    let mut tape = Vec::new();
    nested::parse_kinds(&kinds, &mut tape).unwrap();
    for pause_at in 0..tape.len() {
        let (_, said) = session!(nested, kinds, |i, _, _| i == pause_at);
        let (_, from_tables) = session!(tabled, kinds, |i, _, _| i == pause_at);
        assert_eq!(from_tables, said, "paused at {pause_at}");
    }
}

/// The stack the session from tables keeps is on the heap: a nesting of
/// two hundred thousand parentheses is walked a token at a time, and says
/// the batch's reductions.
#[test]
fn a_session_from_tables_keeps_a_deep_stack_off_the_call_stack() {
    let depth = 200_000;
    let mut kinds = vec![words::K_Open].repeat(depth);
    kinds.push(words::K_Id);
    kinds.extend(vec![words::K_Close].repeat(depth));
    let mut tape = Vec::new();
    tabled::parse_kinds(&kinds, &mut tape).unwrap();
    // Each parenthesis closes onto three rules, and the `a` is three.
    assert_eq!(tape.len(), 3 * (depth + 1));
    let (parser, said) = session!(tabled, kinds);
    assert_eq!(parser.position(), kinds.len());
    assert_eq!(reduced_of(&said), tape);
    assert_eq!(said.iter().filter(|s| **s == Said::NeedInput).count(), kinds.len());
    // Paused at each rule of the landing after the `a` and after a `)`,
    // among two hundred thousand: the same again.
    let (_, said) = session!(tabled, kinds, |i, _, _| i == 1 || i == 2 || i == 4);
    assert_eq!(reduced_of(&said), tape);
    assert_eq!(said.iter().filter(|s| **s == Said::Output).count(), 3);
}

/// A session from tables takes a token or the end only when it has asked.
#[test]
#[should_panic(expected = "a token is given only once the parser has asked for input")]
fn a_session_from_tables_is_given_a_token_only_when_it_asks_for_one() {
    let mut parser = tabled::Parser::new();
    let pausing = &mut |_: RuleId, _: u32| tabled::Control::Pause;
    // `a` is an atom, said with the shift: paused there before the step
    // is done asking for the next token.
    assert_eq!(parser.advance(tabled::Input::Token(words::K_Id), pausing), tabled::Progress::Output);
    assert_eq!(parser.advance(tabled::Input::Pending, pausing), tabled::Progress::Output);
    assert_eq!(parser.advance(tabled::Input::Pending, pausing), tabled::Progress::NeedInput);
    // The end reduces `expr → product`: paused there, it is kept, and a
    // token now would be a second one for the same position.
    assert_eq!(parser.advance(tabled::Input::Eof, pausing), tabled::Progress::Output);
    parser.advance(tabled::Input::Token(words::K_Plus), pausing);
}

#[test]
fn deep_nesting_stays_off_the_call_stack() {
    let depth = 200_000;
    let mut kinds = vec![words::K_Id, words::K_Bang].repeat(depth);
    kinds.push(words::K_Id);
    let mut tape = Vec::new();
    right::parse_kinds(&kinds, &mut tape).unwrap();
    let shapes = right::rule_shapes();
    let mut tree = Tree::new();
    tree.fold(&shapes, &tape);
    assert_eq!(tree.len(), depth + 1);
    // A value computed through `visit` needs no recursion either.
    let count = tree.visit(|_| 0usize, |_, args: &mut Vec<usize>| 1 + args.iter().sum::<usize>());
    assert_eq!(count, depth + 1);
}

/// The tree as a check reads it that walks no recursion: from the root,
/// every node's rule through its shape and its children left to right,
/// right to left and counted (a nil's none, and no exact terminal), and
/// an index past the nodes `None` from either, not a panic.
#[test]
fn the_tree_is_walked_from_its_root() {
    let kinds = [words::K_Open, words::K_Id, words::K_Comma, words::K_Id, words::K_Close];
    let mut tape = Vec::new();
    lists::parse_kinds(&kinds, &mut tape).unwrap();
    let shapes = lists::rule_shapes();
    let mut tree = Tree::new();
    tree.fold(&shapes, &tape);
    let rule = |n: u32| tree.rule(n).map(|r| (shapes[r.0 as usize].node, shapes[r.0 as usize].prod));
    let children = |n: u32| tree.children(n).map(|c| c.collect::<Vec<_>>());
    // `(a,b)`, in post-order: `a` and `b` as lists, the nil the second
    // `rest` ends in, the `,` rest, the items, and the list, the root.
    assert_eq!(tree.len(), 6);
    assert_eq!(tree.root(), Child::Node(5));
    assert_eq!(
        (0..6u32).map(rule).collect::<Vec<_>>(),
        [
            Some((&lists::Node::list, Some(&lists::Prod::id))),
            Some((&lists::Node::list, Some(&lists::Prod::id))),
            Some((&lists::Node::rest, Some(&lists::Prod::nil))),
            Some((&lists::Node::rest, Some(&lists::Prod::more))),
            Some((&lists::Node::items, Some(&lists::Prod::cons))),
            Some((&lists::Node::list, Some(&lists::Prod::list))),
        ]
    );
    // The nil has none; the parentheses and the comma, exact terminals,
    // are no child of theirs.
    assert_eq!(children(0), Some(vec![Child::Token(1)]));
    assert_eq!(children(1), Some(vec![Child::Token(3)]));
    assert_eq!(children(2), Some(vec![]));
    assert_eq!(children(3), Some(vec![Child::Node(1), Child::Node(2)]));
    assert_eq!(children(4), Some(vec![Child::Node(0), Child::Node(3)]));
    assert_eq!(children(5), Some(vec![Child::Node(4)]));
    // Right to left, and counted.
    assert_eq!(tree.children(4).unwrap().rev().collect::<Vec<_>>(), [Child::Node(3), Child::Node(0)]);
    assert_eq!(tree.children(5).unwrap().len(), 1);
    assert_eq!(tree.children(2).unwrap().len(), 0);
    // Past the nodes: `None` from both.
    for past in [tree.len() as u32, tree.len() as u32 + 1, u32::MAX] {
        assert_eq!(tree.rule(past), None);
        assert!(tree.children(past).is_none());
    }
}

// ---- the tape and tree on random grammars, through the table tier ----

type G = Grammar<u8, u8, u8, u8, u8>;

/// A random grammar: a few nonterminals with exact, payload and
/// nonterminal symbols, where a third of the rules that can be
/// transparent links are. Many aren't valid or LR(1), and are skipped.
fn random_grammar(r: &mut Rng) -> Option<G> {
    let mut rows = Vec::new();
    // Half start from a chain of links, which pure chance rarely builds.
    if r.below_usize(2) == 0 {
        rows.push((0, 0, None, vec![Sym::NonTerm(1)]));
        rows.push((0, 1, None, vec![Sym::Exact(0), Sym::NonTerm(0), Sym::Exact(1)]));
        rows.push((0, 1, Some(100), vec![Sym::Payload(0)]));
    }
    for key in 0..1 + r.below_usize(6) as u8 {
        let nt = r.below_usize(4) as u8;
        let mut syms = Vec::new();
        for _ in 0..r.below_usize(4) {
            syms.push(match r.below_usize(3) {
                0 => Sym::Exact(r.below_usize(3) as u8),
                1 => Sym::Payload(r.below_usize(2) as u8),
                _ => Sym::NonTerm(r.below_usize(4) as u8),
            });
        }
        let nts = syms.iter().filter(|s| matches!(s, Sym::NonTerm(_))).count();
        let payloads = syms.iter().filter(|s| matches!(s, Sym::Payload(_))).count();
        let link = nts == 1 && payloads == 0 && r.below_usize(3) > 0;
        // One node for all: a link has to stay inside its node.
        rows.push((0, nt, (!link).then_some(key), syms));
    }
    let g = G::from_prods(rows).ok()?;
    g.validate(&0).is_ok().then_some(g)
}

#[test]
fn the_tree_rebuilds_lr_parse_on_random_grammars() {
    let (mut parsed, mut links, mut errors) = (0usize, 0usize, 0usize);
    let convert = |p: &(u32, u8)| p.1;
    let mut r = Rng(0x9E37_79B9_7F4A_7C15);
    for _ in 0..200_000 {
        let Some(g) = random_grammar(&mut r) else { continue };
        let Some(lr) = Lr::try_compile(&g.checked(&0).unwrap()) else { continue };
        let mut toks: Vec<Tok<u8, (u32, u8)>> = Vec::new();
        // Walk the expected sets, stopping at a complete parse.
        while let Err(e) = lr.parse(&convert, &toks) {
            let choices: Vec<_> = e
                .expected
                .iter()
                .filter(|t| !matches!(t, ExpectedTerm::Eof))
                .collect();
            if choices.is_empty() || toks.len() > 200 {
                break;
            }
            let pos = toks.len() as u32;
            toks.push(match choices[r.below_usize(choices.len())] {
                ExpectedTerm::Term(Term::Exact(e)) => Tok::Exact(*e),
                ExpectedTerm::Term(Term::Payload(p)) => Tok::Payload((pos, *p)),
                ExpectedTerm::Eof => unreachable!(),
            });
        }
        // Some inputs get one extra token, so errors are compared too.
        if r.below_usize(4) == 0 {
            toks.push(Tok::Exact(r.below_usize(3) as u8));
        }
        let mut tape = Vec::new();
        match (lr.parse(&convert, &toks), lr.parse_tape(&convert, &toks, &mut tape)) {
            (Ok(ast), Ok(())) => {
                let plan = lr.plan();
                let syms: Vec<Vec<RuleSym>> =
                    (0..plan.rules()).map(|r| plan.rule_syms(RuleId(r as u16))).collect();
                let shapes: Vec<RuleShape<'_, u8, u8>> = plan.shapes(&syms);
                let mut tree = Tree::new();
                tree.fold(&shapes, &tape);
                let rebuilt: Ast<(u32, u8), u8, u8> =
                    tree.to_ast(&shapes, |t| match toks[t as usize] {
                        Tok::Payload(p) => p,
                        Tok::Exact(_) => panic!("exact terminals are not children"),
                    });
                assert_eq!(rebuilt, ast);
                parsed += 1;
                links += usize::from(tape.iter().any(|x| shapes[x.rule.0 as usize].prod.is_none()));
            }
            (Err(a), Err(b)) => {
                assert_eq!(a, b);
                errors += 1;
            }
            (a, b) => panic!("verdicts differ: {:?} vs {:?}", a.is_ok(), b.is_ok()),
        }
    }
    // Not vacuous: all three outcomes must actually occur.
    assert!(parsed > 1000 && links > 100 && errors > 100, "{parsed} {links} {errors}");
    eprintln!("{parsed} parsed, {links} through links, {errors} errors");
}

/// The tables kept are not the canonical ones: states of one core are
/// merged, and a link's reduction can be taken out. Both are held to the
/// canonical tables, tree for tree and error for error.
#[test]
fn merged_tables_and_tables_without_units_are_the_canonical_ones() {
    let (mut fewer, mut elided, mut parsed, mut errors) = (0usize, 0usize, 0usize, 0usize);
    let convert = |p: &(u32, u8)| p.1;
    let mut r = Rng(0x2545_F491_4F6C_DD1D);
    for _ in 0..200_000 {
        let Some(g) = random_grammar(&mut r) else { continue };
        let Some(canonical) = g.checked(&0).unwrap().lr_canonical() else {
            assert!(Lr::try_compile(&g.checked(&0).unwrap()).is_none());
            continue;
        };
        let merged = Lr::try_compile(&g.checked(&0).unwrap()).expect("LR(1) by the canonical states");
        let units = Lr::try_compile(&g.checked(&0).unwrap()).unwrap().without_units(|prod| prod.is_none());
        assert!(merged.plan().states() <= canonical.plan().states());
        fewer += usize::from(merged.plan().states() < canonical.plan().states());
        for _ in 0..4 {
            let mut toks: Vec<Tok<u8, (u32, u8)>> = Vec::new();
            while let Err(e) = canonical.parse(&convert, &toks) {
                let choices: Vec<_> = e.expected.iter().filter(|t| !matches!(t, ExpectedTerm::Eof)).collect();
                if choices.is_empty() || toks.len() > 60 {
                    break;
                }
                let pos = toks.len() as u32;
                toks.push(match choices[r.below_usize(choices.len())] {
                    ExpectedTerm::Term(Term::Exact(e)) => Tok::Exact(*e),
                    ExpectedTerm::Term(Term::Payload(p)) => Tok::Payload((pos, *p)),
                    ExpectedTerm::Eof => unreachable!(),
                });
            }
            // Damage: a token put in, taken out or changed, some of the time.
            if !toks.is_empty() && r.below_usize(2) == 0 {
                let at = r.below_usize(toks.len());
                match r.below_usize(3) {
                    0 => drop(toks.remove(at)),
                    1 => toks.insert(at, Tok::Exact(r.below_usize(4) as u8)),
                    _ => toks[at] = Tok::Payload((at as u32, r.below_usize(4) as u8)),
                }
            }
            let want = canonical.parse(&convert, &toks);
            assert_eq!(merged.parse(&convert, &toks), want);
            assert_eq!(units.parse(&convert, &toks), want);
            let (mut all, mut some) = (Vec::new(), Vec::new());
            let (a, b) = (merged.parse_tape(&convert, &toks, &mut all), units.parse_tape(&convert, &toks, &mut some));
            assert_eq!(a.is_ok(), want.is_ok());
            assert_eq!(b.is_ok(), want.is_ok());
            if want.is_ok() {
                parsed += 1;
                elided += usize::from(some.len() < all.len());
            } else {
                errors += 1;
            }
        }
    }
    assert!(fewer > 100 && elided > 100 && parsed > 1000 && errors > 1000, "{fewer} merged, {elided} elided, {parsed} parsed, {errors} errors");
    eprintln!("{fewer} grammars merged, {elided} parses with units elided, {parsed} parsed, {errors} errors");
}

/// LR(1) and not LALR(1): `c` is an `A` before `d` after `a` and before
/// `e` after `b`, and a `B` the other way, so the two states that hold
/// `A → c ·` and `B → c ·` have one core and cannot be one state. The
/// merge leaves them two and merges what it can.
#[test]
fn states_that_would_conflict_are_not_merged() {
    let (a, b, c, d, e) = (Sym::Exact(0u8), Sym::Exact(1), Sym::Exact(2), Sym::Exact(3), Sym::Exact(4));
    let (big_a, big_b) = (Sym::NonTerm(1u8), Sym::NonTerm(2));
    let g: G = Grammar::from_prods([
        (0, 0, Some(0), vec![a.clone(), big_a.clone(), d.clone()]),
        (0, 0, Some(1), vec![b.clone(), big_b.clone(), d.clone()]),
        (0, 0, Some(2), vec![a.clone(), big_b.clone(), e.clone()]),
        (0, 0, Some(3), vec![b.clone(), big_a.clone(), e.clone()]),
        (1, 1, Some(4), vec![c.clone()]),
        (2, 2, Some(5), vec![c.clone()]),
    ])
    .unwrap();
    let canonical = g.checked(&0).unwrap().lr_canonical().expect("LR(1)");
    let merged = Lr::try_compile(&g.checked(&0).unwrap()).expect("LR(1)");
    assert_eq!(merged.plan().states(), canonical.plan().states());
    let convert = |p: &(u32, u8)| p.1;
    for text in [&[0u8, 2, 3][..], &[1, 2, 3], &[0, 2, 4], &[1, 2, 4], &[0, 2], &[2, 3], &[0, 2, 2], &[]] {
        let toks: Vec<Tok<u8, (u32, u8)>> = text.iter().map(|t| Tok::Exact(*t)).collect();
        assert_eq!(merged.parse(&convert, &toks), canonical.parse(&convert, &toks), "{text:?}");
    }
    assert!(merged.parse(&convert, &[Tok::Exact(1), Tok::Exact(2), Tok::Exact(4)]).is_ok());
}
