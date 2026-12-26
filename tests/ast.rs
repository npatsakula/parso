//! The typed tree `ast;` emits, against the tokens it was parsed from.
//!
//! A tree in a grammar's own types has no second implementation to be
//! compared with, so it is held to the input instead: its leaves, the
//! exact terminals it doesn't keep included, have to be the sentence, in
//! order, with every payload's own text. A list built the wrong way
//! round, a text taken from the wrong token, an option that lost its
//! body or a box around the wrong field all show there or fail to
//! compile here, where the trees are also written out by hand.

#![cfg(feature = "macros")]

use parso::tape::Reduction;
use parso_core::compat::Term;
use proptest::prelude::*;

parso::lexer! {
    Words {
        ws = [' '];
        Id = ['a'..='z']+;
        Num = ['0'..='9']+;
        Plus = "+";
        Minus = "-";
        Star = "*";
        Open = "(";
        Close = ")";
        LBr = "[";
        RBr = "]";
        Comma = ",";
        Colon = ":";
        Semi = ";";
        Bang = "!";
    }
}

// Left recursion, which only the LR tier reads: the typed tree is not a
// top-down parser's privilege.
parso::grammar! {
    calc {
        tokens words;
        start expr;
        terminal '+' = Plus;
        terminal '-' = Minus;
        terminal '*' = Star;
        terminal '(' = Open;
        terminal ')' = Close;
        ast;
        rule expr {
            expr '+' term = "add",
            expr '-' term = "sub",
            term = "term",
        }
        rule term {
            term '*' atom = "mul",
            atom = "atom",
        }
        rule atom {
            Num = "num",
            Id = "id",
            '(' expr ')' = "paren",
            '-' atom = "neg",
        }
    }
}

// The calculator from tables, with the typed reduction sink hiding the
// tabled tier's local tape.
parso::grammar! {
    tabled_calc {
        tokens words;
        start expr;
        tables;
        terminal '+' = Plus;
        terminal '-' = Minus;
        terminal '*' = Star;
        terminal '(' = Open;
        terminal ')' = Close;
        ast;
        rule expr {
            expr '+' term = "add",
            expr '-' term = "sub",
            term = "term",
        }
        rule term {
            term '*' atom = "mul",
            atom = "atom",
        }
        rule atom {
            Num = "num",
            Id = "id",
            '(' expr ')' = "paren",
            '-' atom = "neg",
        }
    }
}

// A nesting limit counted while the direct LR walk builds the tree.
parso::grammar! {
    bounded {
        tokens words;
        start expr;
        terminal '(' = Open;
        terminal ')' = Close;
        ast;
        nesting 8;
        rule expr {
            '(' expr ')' = "paren",
            Id = "id",
        }
    }
}

// Lists with separators, one that may be empty and one that may not, an
// optional exact terminal, and rules that hold each other only through a
// `Vec`.
parso::grammar! {
    data {
        tokens words;
        start value;
        terminal '[' = LBr;
        terminal ']' = RBr;
        terminal '(' = Open;
        terminal ')' = Close;
        terminal ',' = Comma;
        terminal ':' = Colon;
        terminal '!' = Bang;
        ast;
        rule value {
            '[' sep(value, ',') ']' = "list",
            '(' sep1(pair, ',') ')' = "record",
            Num '!'? = "num",
            Id = "id",
        }
        rule pair {
            Id ':' value = "pair",
        }
    }
}

// Every other shape sugar lowers to: a group whose alternatives carry
// nothing, one thing and another; a count; an optional payload; a
// repetition of pairs; an option that holds its own rule; a repetition
// inside a repetition; a separated list of exact terminals, which is a
// count with separators to put back; and one of payloads, which is pushed
// and turned round where a list of rules is taken as a slice.
parso::grammar! {
    zoo {
        tokens words;
        start doc;
        terminal '+' = Plus;
        terminal '-' = Minus;
        terminal '*' = Star;
        terminal '(' = Open;
        terminal ')' = Close;
        terminal '[' = LBr;
        terminal ']' = RBr;
        terminal ',' = Comma;
        terminal ':' = Colon;
        terminal ';' = Semi;
        terminal '!' = Bang;
        ast;
        rule doc {
            stmt* = "doc",
        }
        rule stmt {
            Id ( '+' | '-' Num | Id ) ';' = "op",
            '!'+ Id? ';' = "bangs",
            '(' ( Id ':' Num )* ')' ';' = "pairs",
            '[' [ stmt ] ']' = "nest",
            '*' ( ','* Num )+ ';' = "stars",
            '+' sep1('!', ',') ';' = "marks",
            '-' sep(Id, ',') ';' = "names",
        }
    }
}

// `zoo` is not decided by one token, `x+` lowering to two productions
// that start alike, so it is built from the tape. This is `zoo` with no
// `+`, which one token decides throughout: every other shape of sugar,
// built in one pass.
parso::grammar! {
    park {
        tokens words;
        start doc;
        terminal '+' = Plus;
        terminal '-' = Minus;
        terminal '*' = Star;
        terminal '(' = Open;
        terminal ')' = Close;
        terminal '[' = LBr;
        terminal ']' = RBr;
        terminal ',' = Comma;
        terminal ':' = Colon;
        terminal ';' = Semi;
        terminal '!' = Bang;
        ast;
        rule doc {
            stmt* = "doc",
        }
        rule stmt {
            Id ( '+' | '-' Num | Id ) ';' = "op",
            '!' Id? ';' = "bang",
            '(' ( Id ':' Num )* ')' ';' = "pairs",
            '[' [ stmt ] ']' = "nest",
            '*' ( ','* Num )* ';' = "stars",
            '+' sep1('!', ',') ';' = "marks",
            '-' sep(Id, ',') ';' = "names",
        }
    }
}

/// The tokens of `text` as the grammar spells them, through the bridge's
/// own tables: what a tree's leaves have to be.
macro_rules! sentence {
    ($g:ident, $text:expr, $scan:expr) => {{
        let (text, scan): (&str, &words::Structural) = ($text, $scan);
        scan.kinds
            .iter()
            .zip(&scan.spans)
            .map(|(k, &(s, e))| {
                let at = $g::TERMINAL_KINDS.iter().position(|x| x == k).expect("a kind the grammar uses");
                match $g::TERMINALS[at] {
                    Term::Exact(c) => $g::ast::Leaf::Exact(c),
                    Term::Payload(p) => $g::ast::Leaf::Payload(p, &text[s as usize..e as usize]),
                }
            })
            .collect::<Vec<_>>()
    }};
}

/// Parses `text` and holds the tree to it. `Some` where the grammar
/// takes the sentence, and the typed parse refuses exactly what the tape
/// parse refuses, with its error.
macro_rules! tree_of {
    ($g:ident, $text:expr) => {{
        let text: &str = $text;
        let scan = words::structural(text).expect("lexes");
        let tree = $g::ast::parse_tokens(text, &scan.spans, &scan.kinds);
        let mut reductions = Vec::new();
        let tape = $g::parse_kinds(&scan.kinds, &mut reductions);
        match (tree, tape) {
            (Ok(tree), Ok(())) => {
                // However it was built, in one pass where one token
                // decides or by the typed reduction sink, it is the tape's fold.
                assert_eq!(tree, $g::ast::fold(text, &scan.spans, &reductions), "{text}");
                let mut leaves = Vec::new();
                $g::ast::leaves(&tree, &mut |l| leaves.push(l));
                assert_eq!(leaves, sentence!($g, text, &scan), "{text}");
                Some(tree)
            }
            (Err(a), Err(b)) => {
                assert_eq!(a, b, "{text}");
                None
            }
            (tree, tape) => panic!("{text}: typed {:?}, tape {:?}", tree.is_ok(), tape.is_ok()),
        }
    }};
}

/// The reusable reduction sink sees exactly the entries `parse_kinds`
/// appends, including those a shift lands on and those before an error.
macro_rules! sink_matches {
    ($g:ident, $text:expr) => {{
        let text: &str = $text;
        let scan = words::structural(text).expect("lexes");
        let mut tape = Vec::new();
        let expected = $g::parse_kinds(&scan.kinds, &mut tape);
        let mut reduced = Vec::new();
        let got = $g::__parso_reduce_kinds(&scan.kinds, &mut |rule, end| {
            reduced.push(Reduction { rule, end });
        });
        assert_eq!(got, expected, "{text}");
        assert_eq!(reduced, tape, "{text}");
    }};
}

fn words_of(kinds: impl Strategy<Value = &'static str>, max: usize) -> impl Strategy<Value = String> {
    proptest::collection::vec(kinds, 0..max).prop_map(|w| w.join(" "))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(20_000))]

    #[test]
    fn calc_trees_are_their_sentences(text in words_of(prop_oneof![
        3 => Just("7"), 3 => Just("x"), 2 => Just("+"), 1 => Just("-"), 2 => Just("*"), 2 => Just("("), 2 => Just(")"),
    ], 14)) {
        tree_of!(calc, &text);
    }

    #[test]
    fn data_trees_are_their_sentences(text in words_of(prop_oneof![
        3 => Just("7"), 3 => Just("x"), 3 => Just("["), 3 => Just("]"), 2 => Just("("), 2 => Just(")"),
        3 => Just(","), 2 => Just(":"), 1 => Just("!"),
    ], 14)) {
        tree_of!(data, &text);
    }

    #[test]
    fn zoo_trees_are_their_sentences(text in words_of(prop_oneof![
        3 => Just("7"), 3 => Just("x"), 1 => Just("+"), 1 => Just("-"), 1 => Just("*"), 1 => Just("("), 1 => Just(")"),
        2 => Just("["), 2 => Just("]"), 2 => Just(","), 1 => Just(":"), 4 => Just(";"), 2 => Just("!"),
    ], 16)) {
        tree_of!(zoo, &text);
    }

    #[test]
    fn park_trees_are_their_sentences(text in words_of(prop_oneof![
        3 => Just("7"), 3 => Just("x"), 1 => Just("+"), 1 => Just("-"), 1 => Just("*"), 1 => Just("("), 1 => Just(")"),
        2 => Just("["), 2 => Just("]"), 2 => Just(","), 1 => Just(":"), 4 => Just(";"), 2 => Just("!"),
    ], 16)) {
        tree_of!(park, &text);
    }
}

/// Random tokens are mostly refused, so the properties above say little
/// about trees. These sentences are generated from the grammars, and each
/// has to parse.
fn calc_sentence() -> impl Strategy<Value = String> {
    let leaf = prop_oneof![Just("7".to_string()), Just("x".to_string()), Just("42".to_string())];
    leaf.prop_recursive(6, 48, 3, |inner| {
        prop_oneof![
            (inner.clone(), inner.clone()).prop_map(|(a, b)| format!("{a} + {b}")),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| format!("{a} - {b}")),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| format!("( {a} ) * {b}")),
            inner.clone().prop_map(|a| format!("- ( {a} )")),
            inner.prop_map(|a| format!("( {a} )")),
        ]
    })
}

fn data_sentence() -> impl Strategy<Value = String> {
    let leaf = prop_oneof![Just("7".to_string()), Just("7 !".to_string()), Just("x".to_string())];
    leaf.prop_recursive(6, 48, 4, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..4).prop_map(|v| format!("[ {} ]", v.join(" , "))),
            proptest::collection::vec(inner, 1..4)
                .prop_map(|v| format!("( {} )", v.iter().map(|x| format!("k : {x}")).collect::<Vec<_>>().join(" , "))),
        ]
    })
}

fn zoo_sentence() -> impl Strategy<Value = String> {
    let stmt = prop_oneof![
        Just("x + ;".to_string()),
        Just("x - 7 ;".to_string()),
        Just("x y ;".to_string()),
        (1usize..4, any::<bool>()).prop_map(|(n, id)| format!("{}{} ;", "! ".repeat(n), if id { "x" } else { "" })),
        (0usize..4).prop_map(|n| format!("( {}) ;", "k : 7 ".repeat(n))),
        proptest::collection::vec(0usize..3, 1..4)
            .prop_map(|v| format!("* {};", v.iter().map(|&c| format!("{}7 ", ", ".repeat(c))).collect::<String>())),
        (1usize..5).prop_map(|n| format!("+ {} ;", vec!["!"; n].join(" , "))),
        (0usize..5).prop_map(|n| format!("- {} ;", vec!["k"; n].join(" , "))),
    ];
    let nested = stmt.prop_recursive(4, 8, 1, |inner| {
        prop_oneof![Just("[ ]".to_string()), inner.prop_map(|s| format!("[ {s} ]"))]
    });
    proptest::collection::vec(nested, 0..5).prop_map(|v| v.join(" "))
}

fn park_sentence() -> impl Strategy<Value = String> {
    let stmt = prop_oneof![
        Just("x + ;".to_string()),
        Just("x - 7 ;".to_string()),
        Just("x y ;".to_string()),
        any::<bool>().prop_map(|id| format!("! {};", if id { "x " } else { "" })),
        (0usize..4).prop_map(|n| format!("( {}) ;", "k : 7 ".repeat(n))),
        proptest::collection::vec(0usize..3, 0..4)
            .prop_map(|v| format!("* {};", v.iter().map(|&c| format!("{}7 ", ", ".repeat(c))).collect::<String>())),
        (1usize..5).prop_map(|n| format!("+ {} ;", vec!["!"; n].join(" , "))),
        (0usize..5).prop_map(|n| format!("- {} ;", vec!["k"; n].join(" , "))),
    ];
    let nested = stmt.prop_recursive(4, 8, 1, |inner| {
        prop_oneof![Just("[ ]".to_string()), inner.prop_map(|s| format!("[ {s} ]"))]
    });
    proptest::collection::vec(nested, 0..5).prop_map(|v| v.join(" "))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(5_000))]

    #[test]
    fn park_sentences_parse_to_themselves(text in park_sentence()) {
        prop_assert!(tree_of!(park, &text).is_some(), "{}", text);
    }

    #[test]
    fn calc_sentences_parse_to_themselves(text in calc_sentence()) {
        prop_assert!(tree_of!(calc, &text).is_some(), "{}", text);
    }

    #[test]
    fn data_sentences_parse_to_themselves(text in data_sentence()) {
        prop_assert!(tree_of!(data, &text).is_some(), "{}", text);
    }

    #[test]
    fn zoo_sentences_parse_to_themselves(text in zoo_sentence()) {
        prop_assert!(tree_of!(zoo, &text).is_some(), "{}", text);
    }
}

#[test]
fn the_reduction_sink_matches_the_tape_on_success_and_error() {
    for text in ["1 + 2 * (x - 3)", "", "1 + * 2", "((7))"] {
        sink_matches!(calc, text);
    }
    for text in ["[1, (a: 2!)]", "[ ]", "[ 1 , ]", "( )"] {
        sink_matches!(data, text);
    }
    for text in ["x + ; [ [ ] ]", "", "] ;", "* ;"] {
        sink_matches!(zoo, text);
        sink_matches!(park, text);
    }
    for text in ["1 + 2 * (x - 3)", "", "1 + * 2", "((7))"] {
        sink_matches!(tabled_calc, text);
        let scan = words::structural(text).expect("lexes");
        assert_eq!(
            tabled_calc::ast::parse_tokens(text, &scan.spans, &scan.kinds),
            tabled_calc::ast::parse_tokens_by_tape(text, &scan.spans, &scan.kinds),
            "{text}"
        );
    }
}

#[test]
fn nesting_limits_and_syntax_errors_match_the_tape_fold() {
    for depth in 0..=12 {
        let text = format!("{}x{}", "(".repeat(depth), ")".repeat(depth));
        let scan = words::structural(&text).expect("lexes");
        let direct = bounded::ast::parse_tokens(&text, &scan.spans, &scan.kinds);
        let taped = bounded::ast::parse_tokens_by_tape(&text, &scan.spans, &scan.kinds);
        assert_eq!(direct, taped, "depth {depth}");
        assert_eq!(direct.is_ok(), depth < 8, "depth {depth}");
    }
    // The LR error wins while the tape still parses, before the fold can
    // find the limit; the direct sink has the same priority.
    let text = format!("{}*", "(".repeat(20));
    let scan = words::structural(&text).expect("lexes");
    let direct = bounded::ast::parse_tokens(&text, &scan.spans, &scan.kinds);
    let taped = bounded::ast::parse_tokens_by_tape(&text, &scan.spans, &scan.kinds);
    assert_eq!(direct, taped);
    assert_eq!(direct.unwrap_err().pos, 20);
}

/// The types, written out: this compiling is the claim about what each
/// symbol becomes and where the boxes are.
#[test]
fn the_types_are_the_grammar() {
    use calc::ast::{Atom, Expr, Term as T};
    // A rule that holds itself is boxed there; `term` in `expr` and
    // `atom` in `term` are not, since one box in a ring is enough.
    let want = Expr::Sub(
        Box::new(Expr::Add(
            Box::new(Expr::Term(T::Atom(Atom::Num("1")))),
            T::Mul(Box::new(T::Atom(Atom::Num("2"))), Atom::Id("x")),
        )),
        T::Atom(Atom::Paren(Box::new(Expr::Term(T::Atom(Atom::Neg(Box::new(Atom::Num("3")))))))),
    );
    assert_eq!(tree_of!(calc, "1 + 2 * x - ( - 3 )"), Some(want));

    use data::ast::{Pair, Value};
    // Rules that meet only through a `Vec` hold each other with no box,
    // an optional exact terminal is a flag, and a list is in input order.
    let want = Value::List(vec![
        Value::Num("1", false),
        Value::Num("2", true),
        Value::Record(vec![Pair::Pair("a", Value::Id("b")), Pair::Pair("c", Value::List(vec![]))]),
        Value::Id("z"),
    ]);
    assert_eq!(tree_of!(data, "[ 1 , 2 ! , ( a : b , c : [ ] ) , z ]"), Some(want));

    use zoo::ast::{Doc, Stmt};
    let Some(Doc::Doc(stmts)) = tree_of!(zoo, "x + ; x - 7 ; x y ; ! ! ! ; ! q ; ( a : 1 b : 2 ) ; [ [ ] ] * 1 , , 2 ; + ! , ! , ! ; - a , b , c ; - ;") else {
        panic!("parses")
    };
    let [Stmt::Op("x", plus), Stmt::Op("x", minus), Stmt::Op("x", id), bangs, bang_q, pairs, nest, stars, marks, names, none] =
        &stmts[..]
    else {
        panic!("eleven statements: {stmts:?}")
    };
    // A group is an enum of its alternatives.
    assert_eq!(format!("{plus:?} {minus:?} {id:?}"), r#"Alt0 Alt1("7") Alt2("y")"#);
    // A repetition of exact terminals is a count, an optional payload an
    // `Option`, a repetition of several things a `Vec` of tuples.
    assert_eq!(bangs, &Stmt::Bangs(3, None));
    assert_eq!(bang_q, &Stmt::Bangs(1, Some("q")));
    assert_eq!(pairs, &Stmt::Pairs(vec![("a", "1"), ("b", "2")]));
    // An option that holds its own rule is where the box is.
    assert_eq!(nest, &Stmt::Nest(Some(Box::new(Stmt::Nest(None)))));
    // A repetition inside a repetition keeps both in order.
    assert_eq!(stars, &Stmt::Stars(vec![(0, "1"), (2, "2")]));
    // A separated list of exact terminals is how many there were, and one
    // of payloads their texts in order.
    assert_eq!(marks, &Stmt::Marks(3));
    assert_eq!(names, &Stmt::Names(vec!["a", "b", "c"]));
    assert_eq!(none, &Stmt::Names(vec![]));
}

/// The fold is a loop: a tree as deep as this is built without the call
/// stack. Dropping it is not, so it is leaked here; the module's docs say
/// which is which.
#[test]
fn building_does_not_recurse() {
    let depth = 200_000;
    let text = format!("{}x{}", "( ".repeat(depth), " )".repeat(depth));
    let scan = words::structural(&text).expect("lexes");
    let tree = calc::ast::parse_tokens(&text, &scan.spans, &scan.kinds).expect("parses");
    std::mem::forget(tree);
}

/// Which grammar builds how. `data` and `park` are decided by one token
/// throughout and build in one pass; `calc` and `zoo` build during LR
/// reductions. Every grammar has the two-pass parse beside it to be held
/// to, including the tabled tier through its local tape.
#[test]
fn one_pass_where_one_token_decides() {
    for text in ["[ 1 ! , ( a : [ ] , b : x ) ]", "[ 1 , ]", "( )", "", "[ ] ]", "x y"] {
        let scan = words::structural(text).expect("lexes");
        assert_eq!(
            data::ast::parse_tokens(text, &scan.spans, &scan.kinds),
            data::ast::parse_tokens_by_tape(text, &scan.spans, &scan.kinds),
            "{text}"
        );
    }
    for text in ["a + ; ! b ; ( a : 1 b : 2 ) ; [ a - 3 ; ] * , , 4 5 ; + ! , ! ; - a , b ;", "a + ; ]", "[ ; ]", "* ;"] {
        let scan = words::structural(text).expect("lexes");
        assert_eq!(
            park::ast::parse_tokens(text, &scan.spans, &scan.kinds),
            park::ast::parse_tokens_by_tape(text, &scan.spans, &scan.kinds),
            "{text}"
        );
    }
    // The one pass holds what it comes back to on the heap, as the fold
    // holds values: nesting this deep builds off the call stack.
    let depth = 200_000;
    let text = format!("{}{}", "[ ".repeat(depth), "] ".repeat(depth));
    let scan = words::structural(&text).expect("lexes");
    let tree = data::ast::parse_tokens(&text, &scan.spans, &scan.kinds).expect("parses");
    std::mem::forget(tree);
    // And a list this long, each item a state held until the list's end.
    let text = format!("[ {} 1 ]", "1 , ".repeat(depth));
    let scan = words::structural(&text).expect("lexes");
    let Ok(data::ast::Value::List(items)) = data::ast::parse_tokens(&text, &scan.spans, &scan.kinds) else {
        panic!("a list")
    };
    assert_eq!(items.len(), depth + 1);
}

/// A tape from a failed parse is not a tree, and an error is the LR
/// tier's own, at the token that didn't fit.
#[test]
fn an_error_is_the_tape_parsers() {
    let text = "1 + * 2";
    let scan = words::structural(text).expect("lexes");
    let err = calc::ast::parse_tokens(text, &scan.spans, &scan.kinds).unwrap_err();
    assert_eq!(err.pos, 2);
    assert!(tree_of!(calc, "").is_none());
    assert!(tree_of!(data, "[ 1 , ]").is_none());
    assert!(tree_of!(data, "( )").is_none());
}

/// `parse` is the lexer and `parse_tokens` in one call, and its error is
/// in bytes and in the grammar's words, whichever of the two refused.
#[test]
fn parse_is_the_lexer_and_the_tree_in_one_call() {
    for text in ["1 + 2 * (x - 3)", "-a", "((7))"] {
        let scan = words::structural(text).expect("lexes");
        let by_hand = calc::ast::parse_tokens(text, &scan.spans, &scan.kinds).expect("parses");
        assert_eq!(calc::parse(text).expect("parses"), by_hand, "{text}");
    }
    let said = |text: &str| calc::parse(text).unwrap_err().to_string();
    // The grammar refused a token, at its first byte.
    // What could stand there is a rule, said by its name; the input as a
    // whole is the `expr` it was parsing, which goes unsaid.
    assert_eq!(said("1 + * 2"), "syntax error at byte 4: expected `term`, found `*`");
    // It wanted more, inside a rule it had begun.
    assert_eq!(said("(1 + 2"), "expected ')', '*', '+' or '-', found end of input inside `atom` at byte 6");
    // A refusal inside a rule names the rules in progress, innermost first.
    assert_eq!(
        said("(1 + * 2)"),
        "syntax error at byte 5: expected `term`, found `*` while parsing `add` (`expr`) in `atom`"
    );
    let e = calc::parse("(1 + * 2)").unwrap_err();
    let parso::ErrorKind::Syntax { contexts, .. } = e.kind() else { panic!("{e}") };
    assert_eq!(contexts.iter().map(|c| (&*c.rule, c.at)).collect::<Vec<_>>(), [("expr", Some(1)), ("atom", Some(0))]);
    // The lexer refused a byte.
    let e = calc::parse("1 + $").unwrap_err();
    assert_eq!(e.offset(), Some(4));
    assert!(e.message().contains("found `$`"), "{e}");
    // A tree that borrows nothing has no lifetime to name, and parses the same way.
    assert!(data::parse("[1, (a: 2!)]").is_ok());
}
