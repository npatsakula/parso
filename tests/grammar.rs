//! The `grammar!` DSL: rules over `lexer!` token names, lowered to the
//! same `Grammar` rows a hand-built twin uses, checked at compile time.

#![cfg(feature = "macros")]

use parso::cfg::{Grammar, Sym, Tok};
use parso::lr::ExpectedTerm;

parso::lexer! {
    Vocab {
        ws  = [' '];
        Id  = ['a'..='z']+;
        Int = ['0'..='9']+;
    }
}

parso::grammar! {
    calc {
        tokens vocab;
        start expr;
        label Id = "an identifier";
        label Int = "a number";

        rule expr {
            term '+' expr = "add",
            term          = "one",
        }
        rule term {
            factor '*' term = "mul",
            factor          = "one",
        }
        rule factor {
            Id                  = "id",
            Int                 = "int",
            '(' expr ')'        = "paren",
        }
    }
}

type G = Grammar<char, &'static str, &'static str, &'static str, &'static str>;

fn hand_calc() -> G {
    use Sym::{Exact as e, NonTerm as n, Payload as p};
    G::from_prods([
        ("expr", "expr", Some("add"), vec![n("term"), e('+'), n("expr")]),
        ("expr", "expr", Some("one"), vec![n("term")]),
        ("term", "term", Some("mul"), vec![n("factor"), e('*'), n("term")]),
        ("term", "term", Some("one"), vec![n("factor")]),
        ("factor", "factor", Some("id"), vec![p("Id")]),
        ("factor", "factor", Some("int"), vec![p("Int")]),
        ("factor", "factor", Some("paren"), vec![e('('), n("expr"), e(')')]),
    ])
    .unwrap()
}

fn tokens(text: &str) -> Vec<Tok<char, char>> {
    let mut out = Vec::new();
    for c in text.chars() {
        match c {
            '+' | '*' | '(' | ')' | ';' => out.push(Tok::Exact(c)),
            ' ' => {}
            other => out.push(Tok::Payload(other)),
        }
    }
    out
}

fn convert(c: &char) -> &'static str {
    if c.is_ascii_digit() { "Int" } else { "Id" }
}

#[test]
fn lowers_to_the_hand_built_grammar_exactly() {
    assert_eq!(calc::grammar(), hand_calc());
    assert_eq!(calc::START, "expr");
}

#[test]
fn parses_and_prints_like_the_twin() {
    let dsl_grammar = calc::grammar();
    let dsl = dsl_grammar.compile(&calc::START).unwrap();
    let hand_grammar = hand_calc();
    let hand = hand_grammar.compile(&"expr").unwrap();
    assert!(dsl.uses_lr() && hand.uses_lr());
    for text in ["a + b * c", "a", "( a + b ) * c", "1 + ( 2 * x ) + y"] {
        let toks = tokens(text);
        let a = dsl.parse(convert, &toks);
        let b = hand.parse(convert, &toks);
        assert_eq!(a, b, "ast divergence on {text}");
        assert_eq!(a.len(), 1, "one parse on {text}");
        // And the printer closes the loop.
        let printed = dsl.print(convert, &a[0]).unwrap();
        assert_eq!(printed, toks, "print round trip on {text}");
    }
}

#[test]
fn failures_name_the_expected_tokens() {
    let dsl_grammar = calc::grammar();
    let dsl = dsl_grammar.compile(&calc::START).unwrap();
    let lr = parso::lr::Lr::try_compile(&calc::grammar(), &calc::START).unwrap();
    let _ = dsl;
    // `a + ` — a factor was required at the end.
    let err = lr.parse(&convert, &tokens("a + ")).unwrap_err();
    assert_eq!(err.pos, 2, "past the last token");
    assert!(err.expected.contains(&ExpectedTerm::Payload("Id")));
    assert!(err.expected.contains(&ExpectedTerm::Payload("Int")));
    assert!(err.expected.contains(&ExpectedTerm::Exact('(')));
    // Labels render through the DSL declarations.
    let names: Vec<String> = err
        .expected
        .iter()
        .map(calc::describe_expected)
        .collect();
    assert!(names.contains(&"an identifier".to_string()), "{names:?}");
    assert!(names.contains(&"a number".to_string()), "{names:?}");
    assert!(names.contains(&"'('".to_string()), "{names:?}");
}

// ---------------------------------------------------------------------
// Sugar

parso::grammar! {
    lists {
        start list;
        rule list {
            [ ';' ] Id ( ';' Id )* = "list",
        }
    }
}

#[test]
fn sugar_lowers_to_its_desugared_twin() {
    use Sym::{Exact as e, NonTerm as n, Payload as p};
    let hand: G = G::from_prods([
        ("list", "list", Some("list"), vec![n("list$opt1"), p("Id"), n("list$rep2")]),
        ("list$opt1", "list$opt1", Some("empty"), vec![]),
        ("list$opt1", "list$opt1", Some("some"), vec![e(';')]),
        ("list$rep2", "list$rep2", Some("empty"), vec![]),
        ("list$rep2", "list$rep2", Some("more"), vec![e(';'), p("Id"), n("list$rep2")]),
    ])
    .unwrap();
    assert_eq!(lists::grammar(), hand);
    // The sugar stays LR(1)-clean: the construction-time ambiguity
    // stance costs these grammars nothing (promotion is the proof).
    assert!(
        lists::grammar().compile(&lists::START).unwrap().uses_lr(),
        "the sugar grammar must stay LR(1)-promotable"
    );
    // And it parses what the sugar promises.
    let lists_grammar = lists::grammar();
    let parser = lists_grammar.compile(&lists::START).unwrap();
    let conv = |_: &char| "Id";
    let toks = |t: &str| tokens(t);
    assert_eq!(parser.parse(conv, &toks("x")).len(), 1);
    assert_eq!(parser.parse(conv, &toks("; x")).len(), 1);
    assert_eq!(parser.parse(conv, &toks("x ; y ; z")).len(), 1);
    assert!(parser.parse(conv, &toks("x ;")).is_empty(), "no trailing separator");
}

parso::grammar! {
    grouped {
        start item;
        rule item {
            ( 'a' | 'b' ) '!' = "bang",
        }
    }
}

#[test]
fn groups_become_fresh_nonterminals() {
    // The core model keys productions by (node, prod), so a group's
    // alternatives cannot share the enclosing prod name — they wrap in
    // a fresh nonterminal instead.
    use Sym::{Exact as e, NonTerm as n};
    let hand: G = G::from_prods([
        (
            "item",
            "item",
            Some("bang"),
            vec![n("item$grp1"), e('!')],
        ),
        ("item$grp1", "item$grp1", Some("alt0"), vec![e('a')]),
        ("item$grp1", "item$grp1", Some("alt1"), vec![e('b')]),
    ])
    .unwrap();
    assert_eq!(grouped::grammar(), hand);
    // Same stance pin as `lists`: promotion proves unambiguity.
    assert!(
        grouped::grammar().compile(&grouped::START).unwrap().uses_lr(),
        "the group grammar must stay LR(1)-promotable"
    );
}
