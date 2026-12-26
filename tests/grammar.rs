//! The `grammar!` DSL: rules over `lexer!` token names, lowered to the
//! same `Grammar` rows a hand-built twin uses, checked at compile time.

#![cfg(feature = "macros")]

use parso_core::cfg::{Ast, Grammar, Sym, Tok};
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

/// The typed vocabulary forced the mirrors through a projection: the
/// hand twins stay STRING grammars (the independent restatement — the
/// whole point), the DSL side renders through `Display` (which spells
/// the original names, `$` included), and the row lists compare.
fn rows_of<Ex: std::fmt::Display, Pn, Nt, Pr, Nd>(
    g: &Grammar<Ex, Pn, Nt, Pr, Nd>,
) -> Vec<String>
where
    Pn: std::fmt::Display,
    Nt: std::fmt::Display + Ord,
    Pr: std::fmt::Display + Ord,
    Nd: std::fmt::Display + Ord,
{
    let mut out = Vec::new();
    for (node, nts) in &g.nodes {
        for (nt, prods) in nts {
            for (prod, syms) in prods {
                let syms: Vec<String> = syms
                    .iter()
                    .map(|s| match s {
                        Sym::Exact(c) => format!("'{c}'"),
                        Sym::Payload(p) => p.to_string(),
                        Sym::NonTerm(n) => n.to_string(),
                    })
                    .collect();
                out.push(format!(
                    "{node} / {nt} / {} / {}",
                    prod.as_ref().map_or("-".to_string(), |p| p.to_string()),
                    syms.join(" "),
                ));
            }
        }
    }
    // The typed vocabulary's `Ord` is declaration order; the string
    // twin's is alphabetical — the projection exists for EQUALITY,
    // so it canonicalizes.
    out.sort();
    out
}

/// The Ast twin of [`rows_of`] — node/prod through `Display`.
fn show<Pl: std::fmt::Debug, Nd: std::fmt::Display, Pr: std::fmt::Display>(
    a: &Ast<Pl, Nd, Pr>,
) -> String {
    match a {
        Ast::Terminal(p) => format!("T:{p:?}"),
        Ast::NonTerminal { node, prod, children } => format!(
            "N:{node}/{prod}[{}]",
            children.iter().map(show).collect::<Vec<_>>().join(",")
        ),
    }
}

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
    assert_eq!(rows_of(&calc::grammar()), rows_of(&hand_calc()));
    assert_eq!(calc::START.to_string(), "expr");
}

#[test]
fn parses_and_prints_like_the_twin() {
    let dsl_grammar = calc::grammar();
    let dsl = dsl_grammar.compile(&calc::START).unwrap();
    let hand_grammar = hand_calc();
    let hand = hand_grammar.compile(&"expr").unwrap();
    assert!(dsl.uses_lr() && hand.uses_lr());
    // Theorem 5 on a real grammar: LR(1) ⟹ NU(item_1).
    assert_eq!(
        calc::grammar().noncanonically_unambiguous(&calc::START, 1),
        parso_core::nu::NuVerdict::Proven
    );
    for text in ["a + b * c", "a", "( a + b ) * c", "1 + ( 2 * x ) + y"] {
        let toks = tokens(text);
        let a = dsl.parse(convert, &toks);
        let b = hand.parse(convert, &toks);
        let sa: Vec<_> = a.iter().map(show).collect();
        let sb: Vec<_> = b.iter().map(show).collect();
        assert_eq!(sa, sb, "ast divergence on {text}");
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
    let lr = parso::lr::Lr::try_compile(&calc::grammar().checked(&calc::START).unwrap()).unwrap();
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
    assert_eq!(rows_of(&lists::grammar()), rows_of(&hand));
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
    separated {
        start doc;
        rule doc {
            '(' sep(item, '+') ')' Id* Int? = "doc",
        }
        rule item {
            Id = "id",
            '(' sep1(Int, '*') ')' = "ints",
        }
    }
}

/// Postfix on a bare symbol and the separated lists lower to rows a
/// reader could have written: the list behind one nonterminal, what
/// follows the first item behind another.
#[test]
fn postfix_and_separated_lists_lower_to_their_twin() {
    use Sym::{Exact as e, NonTerm as n, Payload as p};
    let hand: G = G::from_prods([
        ("doc", "doc", Some("doc"), vec![e('('), n("doc$sep1"), e(')'), n("doc$rep2"), n("doc$opt3")]),
        ("doc$sep1", "doc$sep1", Some("empty"), vec![]),
        ("doc$sep1", "doc$sep1", Some("some"), vec![n("item"), n("doc$tail1")]),
        ("doc$tail1", "doc$tail1", Some("empty"), vec![]),
        ("doc$tail1", "doc$tail1", Some("more"), vec![e('+'), n("item"), n("doc$tail1")]),
        ("doc$rep2", "doc$rep2", Some("empty"), vec![]),
        ("doc$rep2", "doc$rep2", Some("more"), vec![p("Id"), n("doc$rep2")]),
        ("doc$opt3", "doc$opt3", Some("empty"), vec![]),
        ("doc$opt3", "doc$opt3", Some("some"), vec![p("Int")]),
        ("item", "item", Some("id"), vec![p("Id")]),
        ("item", "item", Some("ints"), vec![e('('), n("item$sep4"), e(')')]),
        ("item$sep4", "item$sep4", Some("some"), vec![p("Int"), n("item$tail4")]),
        ("item$tail4", "item$tail4", Some("empty"), vec![]),
        ("item$tail4", "item$tail4", Some("more"), vec![e('*'), p("Int"), n("item$tail4")]),
    ])
    .unwrap();
    assert_eq!(rows_of(&separated::grammar()), rows_of(&hand));
    let grammar = separated::grammar();
    let parser = grammar.compile(&separated::START).unwrap();
    assert!(parser.uses_lr(), "the lists must stay LR(1)-promotable");
    let reads = |t: &str| parser.parse(convert, &tokens(t)).len();
    for ok in ["()", "(a)", "(a + b + c)", "(a) x y", "(a) 1", "() x 1", "((1))", "((1 * 2 * 3) + a)"] {
        assert_eq!(reads(ok), 1, "{ok}");
    }
    for (bad, why) in [
        ("(a +)", "a separator and then nothing"),
        ("(+ a)", "a separator first"),
        ("(a + + b)", "two separators"),
        ("(a b)", "no separator"),
        ("(())", "sep1 needs an item"),
        ("((1 *))", "sep1 takes no trailing separator either"),
        ("() 1 x", "the optional comes last"),
        ("() 1 2", "an optional is one at most"),
    ] {
        assert_eq!(reads(bad), 0, "{bad}: {why}");
    }
}

parso::grammar! {
    spelled {
        start doc;
        rule doc {
            ( Id ( ';' Id )* )? ( Int | '+' )? = "doc",
        }
    }
}
parso::grammar! {
    bracketed {
        start doc;
        rule doc {
            [ Id ( ';' Id )* ] [ ( Int | '+' ) ] = "doc",
        }
    }
}

/// `( … )?` is `[ … ]` under another spelling.
#[test]
fn an_optional_group_is_the_bracket_form() {
    assert_eq!(rows_of(&spelled::grammar()), rows_of(&bracketed::grammar()));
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
    assert_eq!(rows_of(&grouped::grammar()), rows_of(&hand));
    // Same stance pin as `lists`: promotion proves unambiguity.
    assert!(
        grouped::grammar().compile(&grouped::START).unwrap().uses_lr(),
        "the group grammar must stay LR(1)-promotable"
    );
}

/// The typed vocabulary's variants keep the DSL's spelling — `$`
/// sanitized to `_`, `Display` rendering the ORIGINAL (the mirrors
/// above compare through it; this pins the sanitizer itself).
#[test]
fn sugar_variants_render_the_original_spelling() {
    assert_eq!(lists::Node::list_opt1.to_string(), "list$opt1");
    assert_eq!(lists::Node::list_rep2.to_string(), "list$rep2");
    assert_eq!(lists::Prod::empty.to_string(), "empty");
    assert_eq!(grouped::Node::item_grp1.to_string(), "item$grp1");
    assert_eq!(grouped::Prod::alt0.to_string(), "alt0");
}
