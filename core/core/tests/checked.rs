//! A checked grammar is a type: `Grammar::checked` is the only way to
//! the tables and the proofs, and the grammars it refuses — a symbol
//! naming no nonterminal, a start that is none — are refused there,
//! not panicked at in the construction.

use parso_core::cfg::{CfgError, Grammar, Sym};

type G = Grammar<&'static str, &'static str, &'static str, &'static str, &'static str>;

fn e(x: &'static str) -> Sym<&'static str, &'static str, &'static str> {
    Sym::Exact(x)
}
fn n(x: &'static str) -> Sym<&'static str, &'static str, &'static str> {
    Sym::NonTerm(x)
}

/// A rule whose one symbol names a nonterminal the grammar lacks.
#[test]
fn a_dangling_nonterminal_is_refused() {
    let g: G = Grammar::from_prods([("e", "e", Some("x"), vec![n("missing")])]).unwrap();
    let err = g.checked(&"e").unwrap_err();
    assert_eq!(err, CfgError::NtNotFound("missing"));
}

/// A start that is no nonterminal of the grammar.
#[test]
fn an_unknown_start_is_refused() {
    let g: G = Grammar::from_prods([("e", "e", Some("x"), vec![e("x")])]).unwrap();
    let err = g.checked(&"nope").unwrap_err();
    assert_eq!(err, CfgError::StartNotFound("nope"));
}

/// What a checked grammar gives: the parse plan and the LR(1) tables,
/// of the grammar and its start it holds. On the parent these two
/// grammars reach the construction — `Grammar::parse_plan(&start)` —
/// and panic: a dangling nonterminal at the `nt_idx` of `lr::lower`
/// (`no entry found for key`), an unknown start at the plan's own
/// expect (`the start is a nonterminal`). Here there is nothing to
/// panic: nothing is built of a grammar that is not checked.
#[test]
fn a_checked_grammar_gives_its_plan_and_tables() {
    let g: G = Grammar::from_prods([("e", "e", Some("x"), vec![e("x")])]).unwrap();
    let checked = g.checked(&"e").unwrap();
    assert_eq!(checked.start(), &"e");
    assert_eq!(checked.plan().conflicts(), &[]);
    assert!(checked.lr().is_some(), "the one-terminal grammar is LR(1)");
    assert!(checked.diagnose().is_none());
    assert_eq!(checked.certify(true), parso_core::nu::Certificate::Lr1);
}
