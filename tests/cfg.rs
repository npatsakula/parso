//! The CFG layer on the `Lex.hs` doc grammar, `term ( (+|*) term )*`
//! with parens: the port of the `contextFree` contract from `Lex.hs:324`,
//!
//! * `ast ∈ parse(tokens)`  ⟹ `print(ast) = Ok(tokens')` and
//!   `ast ∈ parse(tokens')`
//! * `print(ast) = Ok(tokens)` ⟹ `ast ∈ parse(tokens)`
//!
//! exercised in both directions, random token streams and random
//! well-typed ASTs; the LR tables against the span forest; what a parse
//! failure says; and that `Lr::parse` moves subtrees through links
//! without cloning them.

use parso::lr::{ExpectedTerm, Term};
use parso_core::cfg::{Ast, Grammar, Sym, Tok};
use proptest::collection;
use proptest::prelude::*;
use std::cell::Cell;

type G = Grammar<&'static str, &'static str, &'static str, &'static str, &'static str>;
type A = Ast<char, &'static str, &'static str>;
type T = Tok<&'static str, char>;

fn doc_grammar() -> G {
    use Sym::{Exact as e, NonTerm as n, Payload as p};
    G::from_prods([
        ("expr", "term", Some("id"), vec![p("id")]),
        ("expr", "term", None, vec![e("("), n("expr"), e(")")]),
        ("expr", "product", None, vec![n("term")]),
        ("expr", "product", Some("times"), vec![n("product"), e("*"), n("term")]),
        ("expr", "expr", None, vec![n("product")]),
        ("expr", "expr", Some("plus"), vec![n("expr"), e("+"), n("product")]),
    ])
    .unwrap()
}

fn id(payload: char) -> A {
    Ast::NonTerminal { node: "expr", prod: "id", children: vec![Ast::Terminal(payload)] }
}
fn nd(prod: &'static str, children: Vec<A>) -> A {
    Ast::NonTerminal { node: "expr", prod, children }
}

/// Random well-typed ASTs over the doc grammar.
fn ast_strat() -> impl Strategy<Value = A> {
    (any::<char>().prop_map(|c| char::from(b'a' + (c as u32 % 3) as u8)))
        .prop_map(id)
        .prop_recursive(3, 64, 16, |inner| {
            prop_oneof![
                3 => inner.clone(),
                3 => (inner.clone(), inner.clone()).prop_map(|(l, r)| nd("times", vec![l, r])),
                3 => (inner.clone(), inner.clone()).prop_map(|(l, r)| nd("plus", vec![l, r])),
            ]
        })
}

/// Random token sequences over the doc grammar's token alphabet.
fn tokens_strat() -> impl Strategy<Value = Vec<T>> {
    collection::vec(
        prop_oneof![
            4 => any::<char>().prop_map(|c| Tok::Payload(char::from(b'a' + (c as u32 % 3) as u8))),
            2 => Just(Tok::Exact("+")),
            2 => Just(Tok::Exact("*")),
            1 => Just(Tok::Exact("(")),
            1 => Just(Tok::Exact(")")),
        ],
        0..12,
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Whatever parses, prints, and re-parses to itself, by the grammar
    /// and by the tables.
    #[test]
    fn parses_round_trip(tokens in tokens_strat()) {
        let g = doc_grammar();
        let lr = g.checked(&"expr").unwrap().lr().unwrap();
        let conv = |_: &char| "id";
        for ast in g.parse(&"expr", conv, &tokens) {
            let printed = g.print(&"expr", conv, &ast).expect("parsed AST must print");
            let reparsed = g.parse(&"expr", conv, &printed);
            prop_assert!(reparsed.contains(&ast), "re-parse lost the AST");
            prop_assert_eq!(lr.parse(&conv, &printed), Ok(ast));
        }
    }

    /// Whatever prints (from a well-typed AST), parses back — and on this
    /// unambiguous grammar, to exactly that AST.
    #[test]
    fn printed_asts_reparse_to_themselves(ast in ast_strat()) {
        let g = doc_grammar();
        let conv = |_: &char| "id";
        let printed = g.print(&"expr", conv, &ast).expect("well-typed AST must print");
        let reparsed = g.parse(&"expr", conv, &printed);
        prop_assert_eq!(reparsed, vec![ast]);
    }

    /// Printing is injective up to parsing: distinct ASTs (of this
    /// grammar) print to distinct token streams.
    #[test]
    fn printing_is_injective(a in ast_strat(), b in ast_strat()) {
        if a != b {
            let g = doc_grammar();
            let conv = |_: &char| "id";
            let pa = g.print(&"expr", conv, &a).unwrap();
            let pb = g.print(&"expr", conv, &b).unwrap();
            prop_assert_ne!(pa, pb);
        }
    }

    /// The LR(1) tables return exactly what the span-forest returns, on
    /// random token streams (valid or not).
    #[test]
    fn lr_engine_matches_forest(tokens in tokens_strat()) {
        let g = doc_grammar();
        let conv = |_: &char| "id";
        let lr = g.checked(&"expr").unwrap().lr().expect("doc grammar should promote");
        prop_assert_eq!(
            match lr.parse(&conv, &tokens) {
                Ok(ast) => vec![ast],
                Err(_) => Vec::new(),
            },
            g.parse(&"expr", conv, &tokens)
        );
    }
}

fn lr() -> parso::lr::Lr<&'static str, &'static str, &'static str, &'static str> {
    doc_grammar().checked(&"expr").unwrap().lr().unwrap()
}

#[test]
fn expected_sets_come_from_the_action_row() {
    let lr = lr();
    let id = |c: char| T::Payload(c);
    let op = |o: &'static str| T::Exact(o);

    // `a +` — input ends where a term was required: expected exactly
    // `id` or `(`, at the position past the end.
    let err = lr.parse(&|_: &char| "id", &[id('a'), op("+")]).unwrap_err();
    assert_eq!(err.pos, 2);
    assert!(err.expected.contains(&ExpectedTerm::Term(Term::Payload("id"))));
    assert!(err.expected.contains(&ExpectedTerm::Term(Term::Exact("("))));

    // `a a` — a second id where an operator or end was required.
    let err = lr.parse(&|_: &char| "id", &[id('a'), id('b')]).unwrap_err();
    assert_eq!(err.pos, 1);
    assert!(err.expected.contains(&ExpectedTerm::Term(Term::Exact("+"))));
    assert!(err.expected.contains(&ExpectedTerm::Term(Term::Exact("*"))));
    assert!(err.expected.contains(&ExpectedTerm::Eof));

    // A token outside the grammar's terminals: the row still says what
    // the grammar wanted instead.
    let err = lr.parse(&|_: &char| "id", &[id('a'), op("%")]).unwrap_err();
    assert_eq!(err.pos, 1);
    assert!(err.expected.contains(&ExpectedTerm::Eof));

    // Success is success.
    assert!(lr.parse(&|_: &char| "id", &[id('a'), op("+"), id('b')]).is_ok());

    // The display names the position and the expected set.
    let text = err.to_string();
    assert!(text.contains("token 1"), "{text}");
    assert!(text.contains("\"+\""), "{text}");
}

#[test]
fn forest_fallback_keeps_no_parse() {
    // A grammar the LR tables reject (the classic ambiguous dangling
    // else) still parses through the span forest: empty Vec = no parse,
    // no error channel there — documented limitation.
    use Sym::{Exact as e, NonTerm as n, Payload as p};
    let grammar: G = G::from_prods([
        ("s", "s", Some("a"), vec![p("a")]),
        ("s", "s", Some("if"), vec![e("if"), n("s")]),
        ("s", "s", Some("ifelse"), vec![e("if"), n("s"), e("else"), n("s")]),
    ])
    .unwrap();
    assert!(grammar.checked(&"s").unwrap().lr().is_none());
    let parsed = grammar.parse(&"s", |_: &char| "a", &[T::Payload('x')]);
    assert_eq!(parsed.len(), 1);
    let empty = grammar.parse(&"s", |_: &char| "a", &[T::Exact("if")]);
    assert!(empty.is_empty(), "no parse stays the forest contract");
}

// `Lr::parse` moves subtrees through transparent link rules. A clone
// there is quadratic on nested input, and periodic benchmark documents
// hide it because their subtrees stay tiny. Counting payload clones pins
// this without a timing test.

thread_local! {
    static CLONES: Cell<usize> = const { Cell::new(0) };
}

#[derive(Debug, PartialEq)]
struct Counted;

impl Clone for Counted {
    fn clone(&self) -> Self {
        CLONES.with(|c| c.set(c.get() + 1));
        Counted
    }
}

/// `(((a+a)+a)+a)`: each level's subtree holds every token below it, and
/// crosses three links on its way up.
fn nested(depth: usize) -> Vec<Tok<&'static str, Counted>> {
    let mut tokens = Vec::new();
    for _ in 0..depth {
        tokens.push(Tok::Exact("("));
    }
    tokens.push(Tok::Payload(Counted));
    for _ in 0..depth {
        tokens.push(Tok::Exact("+"));
        tokens.push(Tok::Payload(Counted));
        tokens.push(Tok::Exact(")"));
    }
    tokens
}

fn plus_count(ast: &Ast<Counted, &str, &str>) -> usize {
    match ast {
        Ast::Terminal(_) => 0,
        Ast::NonTerminal { prod, children, .. } => {
            usize::from(*prod == "plus") + children.iter().map(plus_count).sum::<usize>()
        }
    }
}

#[test]
fn links_move_subtrees_without_cloning() {
    let lr = doc_grammar().checked(&"expr").unwrap().lr().unwrap();
    for depth in [1, 10, 100, 1000] {
        let tokens = nested(depth);
        CLONES.with(|c| c.set(0));
        let ast = lr.parse(&|_: &Counted| "id", &tokens).unwrap();
        // One clone per payload token, the one leaving the input slice.
        assert_eq!(CLONES.with(Cell::get), depth + 1, "depth {depth}");
        assert_eq!(plus_count(&ast), depth);
    }
}
