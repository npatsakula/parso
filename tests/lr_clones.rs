//! `Lr::parse` moves subtrees through transparent link rules. A clone
//! there is quadratic on nested input, and periodic benchmark documents
//! hide it because their subtrees stay tiny. Counting payload clones
//! pins this without a timing test.

use parso_core::cfg::{Ast, Grammar, Sym, Tok};
use std::cell::Cell;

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

type G = Grammar<&'static str, &'static str, &'static str, &'static str, &'static str>;
type T = Tok<&'static str, Counted>;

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

/// `(((a+a)+a)+a)`: each level's subtree holds every token below it, and
/// crosses three links on its way up.
fn nested(depth: usize) -> Vec<T> {
    let mut tokens = Vec::new();
    for _ in 0..depth {
        tokens.push(T::Exact("("));
    }
    tokens.push(T::Payload(Counted));
    for _ in 0..depth {
        tokens.push(T::Exact("+"));
        tokens.push(T::Payload(Counted));
        tokens.push(T::Exact(")"));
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
    let lr = parso::lr::Lr::try_compile(&doc_grammar(), &"expr").unwrap();
    for depth in [1, 10, 100, 1000] {
        let tokens = nested(depth);
        CLONES.with(|c| c.set(0));
        let ast = lr.parse(&|_: &Counted| "id", &tokens).unwrap();
        // One clone per payload token, the one leaving the input slice.
        assert_eq!(CLONES.with(Cell::get), depth + 1, "depth {depth}");
        assert_eq!(plus_count(&ast), depth);
    }
}
