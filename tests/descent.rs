//! The predictive tier against the LR tables: a recognizer `grammar!`
//! emits for a `skip` rule must pass over exactly what the tables call
//! that rule, and stop where they stop.
//!
//! The emitted tier exists per `grammar!`, so random grammars can't reach
//! it here; the plan it is emitted from is tested on those in
//! `tests/gplan.rs`. These grammars cover what changes the emitted code:
//! lists that loop in place, nesting that has to come back, productions
//! that can be empty, a choice taken on what follows, and a recognizer
//! for a rule that isn't the start.

#![cfg(feature = "macros")]

use parso::source::{KindSlice, Kinds, TK_END};
use proptest::prelude::*;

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

// Separated lists inside brackets, nested to any depth, with the sugar.
parso::grammar! {
    tuples {
        tokens words;
        start item;
        terminal '(' = Open;
        terminal ')' = Close;
        terminal ',' = Comma;
        terminal '!' = Bang;
        skip item;
        rule item {
            Id = "id",
            Num '!'? = "num",
            '(' sep(item, ',') ')' = "tuple",
        }
    }
}

// Empty productions decided by what follows, an optional in the middle of
// a production, a repetition with no separator, and a second recognizer
// for a rule below the start.
parso::grammar! {
    lines {
        tokens words;
        start doc;
        terminal '+' = Plus;
        terminal '*' = Star;
        terminal '(' = Open;
        terminal ')' = Close;
        terminal ',' = Comma;
        terminal '!' = Bang;
        skip doc;
        skip line;
        rule doc {
            line* '!' = "doc",
        }
        rule line {
            Id [ '+' Num ] words ',' = "set",
            '(' doc ')' = "block",
            '*' = "star",
        }
        rule words {
            = "none",
            Num words = "more",
        }
    }
}

// An empty production is taken on any kind that may follow its rule
// somewhere. Here `x` is followed by `+` in one place and `,` in the
// other, so `( +` passes `x` as empty and then has to be refused at the
// `,` it doesn't find: the terminal after an empty production is checked
// against a kind already read.
parso::grammar! {
    follows {
        tokens words;
        start s;
        terminal '+' = Plus;
        terminal '(' = Open;
        terminal ')' = Close;
        terminal ',' = Comma;
        skip s;
        choose s, x;
        label x = "a name, or nothing";
        rule s {
            x '+' = "plus",
            '(' x ',' s ')' = "paren",
        }
        rule x {
            = "none",
            Id = "id",
        }
    }
}

fn kind() -> impl Strategy<Value = u8> {
    use words::*;
    prop_oneof![
        3 => Just(K_Id),
        3 => Just(K_Num),
        1 => Just(K_Plus),
        1 => Just(K_Star),
        3 => Just(K_Open),
        3 => Just(K_Close),
        3 => Just(K_Comma),
        2 => Just(K_Bang),
    ]
}

/// The recognizer for a start rule against `parse_kinds` on the same
/// kinds: it passes over the whole input exactly when the tables accept
/// it, and otherwise stops, one way or the other, at the token they
/// refuse. The scratch stack comes back as it went in.
macro_rules! against_the_tables {
    ($grammar:ident, $skip:ident, $expected:ident, $kinds:expr) => {{
        let kinds: &[u8] = $kinds;
        let tables = $grammar::parse_kinds(kinds, &mut Vec::new());
        let mut s = KindSlice { kinds, at: 0 };
        let mut stack = vec![7u16, 9];
        let ours = $grammar::$skip(&mut s, &mut stack);
        prop_assert_eq!(&stack, &vec![7u16, 9]);
        match (&tables, ours) {
            (Ok(()), r) => prop_assert!(r.is_ok() && s.at == kinds.len(), "{:?} at {}", r, s.at),
            (Err(e), Ok(())) => prop_assert_eq!(s.at, e.pos, "passed over a prefix"),
            (Err(e), Err(state)) => {
                prop_assert_eq!(s.at, e.pos);
                // What it says it expected there is something the grammar
                // has, and never the whole of what the tables list when an
                // empty production was passed on the way: `7` in a tuple
                // may be followed by `!`, and the state that fails is the
                // one after the optional gave up on it.
                let said = $grammar::$expected(state);
                prop_assert!(!said.is_empty());
                prop_assert!(e.expected.iter().any(|want| said.contains(want)), "{:?} vs {:?}", said, e.expected);
            }
        }
        tables.is_ok()
    }};
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(20_000))]

    #[test]
    fn tuples_skip_what_the_tables_parse(kinds in proptest::collection::vec(kind(), 0..14)) {
        let _ = against_the_tables!(tuples, skip_item, skip_item_expected, &kinds);
    }

    #[test]
    fn follows_skip_what_the_tables_parse(kinds in proptest::collection::vec(
        prop_oneof![Just(words::K_Id), Just(words::K_Plus), Just(words::K_Open), Just(words::K_Close), Just(words::K_Comma)],
        0..10,
    )) {
        let _ = against_the_tables!(follows, skip_s, skip_s_expected, &kinds);
    }

    #[test]
    fn lines_skip_what_the_tables_parse(kinds in proptest::collection::vec(kind(), 0..14)) {
        let _ = against_the_tables!(lines, skip_doc, skip_doc_expected, &kinds);
    }
}

fn kinds_of(text: &str) -> Vec<u8> {
    words::structural(text).unwrap().kinds
}

/// Sentences written out, so the properties above aren't only about
/// refusals: each is accepted by both, and each with one token dropped
/// is judged the same by both.
#[test]
fn written_sentences_and_their_damage() {
    let run = |tuples: bool, text: &str| -> Result<bool, TestCaseError> {
        let kinds = kinds_of(text);
        let mut accepted = false;
        for drop in 0..=kinds.len() {
            let mut k = kinds.clone();
            if drop < k.len() {
                k.remove(drop);
            }
            let ok = if tuples {
                against_the_tables!(tuples, skip_item, skip_item_expected, &k)
            } else {
                against_the_tables!(lines, skip_doc, skip_doc_expected, &k)
            };
            accepted |= ok && drop == kinds.len();
        }
        Ok(accepted)
    };
    for text in ["a", "7", "7 !", "()", "(a)", "(a, 7 !, (), ((b)), 1)", "((((a))))", "(1, 2, 3, 4, 5, 6, 7, 8)"] {
        assert!(run(true, text).unwrap(), "{text}");
    }
    for text in ["!", "* !", "a , !", "a + 1 2 3 , !", "a 1 , b , * ( * ! ) !", "( ( ( ! ) ! ) ! ) !", "a + 1 , a 2 2 , !"] {
        assert!(run(false, text).unwrap(), "{text}");
    }
}

/// A kind that selected an empty production still has to be the terminal
/// that comes next.
#[test]
fn a_kind_that_follows_elsewhere_is_refused_here() {
    for (text, stops) in [("( + + )", 1), ("( a + + )", 2), (", +", 0), ("( , ) +", 2)] {
        let kinds = kinds_of(text);
        let mut s = KindSlice { kinds: &kinds, at: 0 };
        assert!(follows::skip_s(&mut s, &mut Vec::new()).is_err(), "{text}");
        assert_eq!(s.at, stops, "{text}");
    }
    for text in ["+", "a +", "( , + )", "( a , ( , a + ) )"] {
        let kinds = kinds_of(text);
        let mut s = KindSlice { kinds: &kinds, at: 0 };
        assert_eq!(follows::skip_s(&mut s, &mut Vec::new()), Ok(()), "{text}");
        assert_eq!(s.at, kinds.len(), "{text}");
    }
}

/// `choose` is the plan's row for a rule: the production a kind begins,
/// the empty one where the kind may follow, and nothing anywhere else.
#[test]
fn choose_is_the_plans_row() {
    use follows::Prod;
    let all = [words::K_Id, words::K_Num, words::K_Plus, words::K_Star, words::K_Open, words::K_Close, words::K_Comma, words::K_Bang, TK_END];
    for k in all {
        let s = match k {
            words::K_Id | words::K_Plus => Some(Prod::plus),
            words::K_Open => Some(Prod::paren),
            _ => None,
        };
        let x = match k {
            words::K_Id => Some(Prod::id),
            words::K_Plus | words::K_Comma => Some(Prod::none),
            _ => None,
        };
        let no_s = s.is_none();
        assert_eq!((follows::choose_s(k), follows::choose_x(k)), (s, x), "kind {k}");
        // A rule a kind doesn't start is where its recognizer fails on that kind.
        let kinds = [k];
        let mut at = KindSlice { kinds: &kinds, at: 0 };
        let refused_at_once = follows::skip_s(&mut at, &mut Vec::new()).is_err() && at.at == 0;
        assert_eq!(no_s, refused_at_once || k == TK_END, "kind {k}");
    }
    use parso::lr::ExpectedTerm::{Exact, Payload};
    assert_eq!(follows::choose_s_expected(), [Exact('('), Exact('+'), Payload("Id")]);
    assert_eq!(follows::choose_x_expected(), [Exact('+'), Exact(','), Payload("Id")]);
    assert_eq!(follows::choose_s_expected_text(), "'(', '+' or Id");
    assert_eq!(follows::choose_x_expected_text(), "a name, or nothing");
}

/// A recognizer for a rule below the start takes one of it and stops,
/// wherever the stream goes next.
#[test]
fn a_rule_below_the_start_is_skipped_alone() {
    let kinds = kinds_of("a + 1 2 , ( * ! ) * !");
    let mut s = KindSlice { kinds: &kinds, at: 0 };
    let mut stack = Vec::new();
    let mut stops = Vec::new();
    while lines::skip_line(&mut s, &mut stack).is_ok() {
        stops.push(s.at);
    }
    // `a + 1 2 ,` then `( * ! )` then `*`, and `!` starts no line.
    assert_eq!(stops, [5, 9, 10]);
    assert_eq!(s.at, 10);
    assert!(stack.is_empty());
}

/// Nesting is on the heap: a recognizer goes as deep as the input does.
#[test]
fn nesting_is_on_the_heap() {
    let depth = 200_000;
    let mut kinds = vec![words::K_Open; depth];
    kinds.push(words::K_Id);
    kinds.extend(std::iter::repeat_n(words::K_Close, depth));
    let mut s = KindSlice { kinds: &kinds, at: 0 };
    assert_eq!(tuples::skip_item(&mut s, &mut Vec::new()), Ok(()));
    assert_eq!(s.at, kinds.len());
    // One close short: refused at the end of input.
    kinds.pop();
    let mut s = KindSlice { kinds: &kinds, at: 0 };
    assert!(tuples::skip_item(&mut s, &mut Vec::new()).is_err());
    assert_eq!((s.at, s.peek_kind()), (kinds.len(), TK_END));
}

/// A kind the grammar never mentions is refused where it stands, not
/// taken for the end of input.
#[test]
fn a_kind_outside_the_grammar_is_refused() {
    let kinds = [words::K_Open, words::K_Plus, words::K_Close];
    let mut s = KindSlice { kinds: &kinds, at: 0 };
    assert!(tuples::skip_item(&mut s, &mut Vec::new()).is_err());
    assert_eq!(s.at, 1);
    let kinds = [words::K_Id, 200];
    let mut s = KindSlice { kinds: &kinds, at: 0 };
    assert_eq!(tuples::skip_item(&mut s, &mut Vec::new()), Ok(()));
    assert_eq!(s.at, 1);
}
