//! End-to-end reversibility of the CFG layer — the port of the
//! `contextFree` contract from `Lex.hs:324`:
//!
//! * `ast ∈ parse(tokens)`  ⟹ `print(ast) = Ok(tokens')` and
//!   `ast ∈ parse(tokens')`
//! * `print(ast) = Ok(tokens)` ⟹ `ast ∈ parse(tokens)`
//!
//! exercised in both directions: random token streams, and random
//! well-typed ASTs.

use parso_core::cfg::{Ast, Grammar, Sym, Tok};
use proptest::collection;
use proptest::prelude::*;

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

    /// Whatever parses, prints, and re-parses to itself.
    #[test]
    fn parses_round_trip(tokens in tokens_strat()) {
        let g = doc_grammar();
        let conv = |_: &char| "id";
        for ast in g.parse(&"expr", conv, &tokens) {
            let printed = g.print(&"expr", conv, &ast).expect("parsed AST must print");
            let reparsed = g.parse(&"expr", conv, &printed);
            prop_assert!(reparsed.contains(&ast), "re-parse lost the AST");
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

    /// The compiled LR(1) engine returns exactly what the span-forest
    /// returns, on random token streams (valid or not).
    #[test]
    fn lr_engine_matches_forest(tokens in tokens_strat()) {
        let g = doc_grammar();
        let conv = |_: &char| "id";
        let compiled = g.compile(&"expr").unwrap();
        prop_assert!(compiled.uses_lr(), "doc grammar should promote");
        prop_assert_eq!(
            compiled.parse(conv, &tokens),
            g.parse(&"expr", conv, &tokens)
        );
    }
}
