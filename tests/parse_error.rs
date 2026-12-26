//! LR parse failures carry position and the exact expected-terminal
//! row, read off the action table.

use parso_core::cfg::{Grammar, Sym, Tok};
use parso::lr::ExpectedTerm;

type G = Grammar<&'static str, &'static str, &'static str, &'static str, &'static str>;
type T = Tok<&'static str, char>;

fn doc_grammar() -> G {
    // The `Lex.hs` doc grammar: `term ( (+|*) term )*` with parens.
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

fn lr() -> parso::lr::Lr<&'static str, &'static str, &'static str, &'static str> {
    parso::lr::Lr::try_compile(&doc_grammar(), &"expr").unwrap()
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
    assert!(err.expected.contains(&ExpectedTerm::Payload("id")));
    assert!(err.expected.contains(&ExpectedTerm::Exact("(")));

    // `a a` — a second id where an operator or end was required.
    let err = lr.parse(&|_: &char| "id", &[id('a'), id('b')]).unwrap_err();
    assert_eq!(err.pos, 1);
    assert!(err.expected.contains(&ExpectedTerm::Exact("+")));
    assert!(err.expected.contains(&ExpectedTerm::Exact("*")));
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
    let parser = grammar.compile(&"s").unwrap();
    let parsed = parser.parse(|_: &char| "a", &[T::Payload('x')]);
    assert_eq!(parsed.len(), 1);
    let empty = parser.parse(|_: &char| "a", &[T::Exact("if")]);
    assert!(empty.is_empty(), "no parse stays the forest contract");
}
