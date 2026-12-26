//! The parse plan against the LR(1) tables it must agree with: a grammar
//! one token decides top-down is one the tables accept, and the plan run
//! as a table writes the same reduce tape and fails the same way.

use parso_core::cfg::{Grammar, Sym, Tok};
use parso_core::gplan::Conflict;
use parso::lr::Lr;
use proptest::prelude::*;
use proptest::strategy::ValueTree;

type G = Grammar<char, char, char, String, char>;

const NTS: [char; 3] = ['S', 'A', 'B'];

fn symbol() -> impl Strategy<Value = Sym<char, char, char>> {
    prop_oneof![
        3 => prop_oneof![Just('a'), Just('b'), Just('c')].prop_map(Sym::Exact),
        2 => (0..NTS.len()).prop_map(|i| Sym::NonTerm(NTS[i])),
    ]
}

/// Small grammars over `S`, `A`, `B` and three terminals; every
/// nonterminal has at least one production, so all references resolve.
fn grammar() -> impl Strategy<Value = G> {
    let body = || proptest::collection::vec(symbol(), 0..4);
    (
        proptest::collection::vec(body(), 1..4),
        proptest::collection::vec(body(), 1..3),
        proptest::collection::vec(body(), 1..3),
    )
        .prop_map(|(s, a, b)| {
            let rows = [('S', s), ('A', a), ('B', b)].into_iter().flat_map(|(nt, bodies)| {
                bodies
                    .into_iter()
                    .enumerate()
                    .map(move |(i, body)| (nt, nt, Some(format!("p{i}")), body))
            });
            G::from_prods(rows).expect("every reference resolves")
        })
}

fn sentence() -> impl Strategy<Value = Vec<Tok<char, char>>> {
    proptest::collection::vec(
        prop_oneof![Just('a'), Just('b'), Just('c'), Just('z')].prop_map(Tok::Exact),
        0..9,
    )
}

fn convert(c: &char) -> char {
    *c
}

/// `PROPTEST_CASES` for a long soak.
fn cases() -> u32 {
    std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(1024)
}

/// Both parsers on one input: the verdict, the tape, the error.
fn same(g: &G, tokens: &[Tok<char, char>]) -> Result<bool, TestCaseError> {
    let plan = g.checked(&'S').unwrap().plan();
    let lr = Lr::try_compile(&g.checked(&'S').unwrap()).expect("LL(1) grammars are LR(1)");
    let (mut ours, mut theirs) = (Vec::new(), Vec::new());
    let a = plan.parse_reference(&convert, tokens, &mut ours);
    let b = lr.parse_tape(&convert, tokens, &mut theirs);
    prop_assert_eq!(&a, &b);
    if a.is_ok() {
        prop_assert_eq!(ours, theirs);
    }
    Ok(a.is_ok())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    /// LL(1) is inside LR(1), so a plan that calls the grammar predictive
    /// has tables to be checked against.
    #[test]
    fn predictive_implies_lr1(g in grammar()) {
        if g.checked(&'S').unwrap().plan().is_ll1() && !g.language_is_empty(&'S') {
            prop_assert!(Lr::try_compile(&g.checked(&'S').unwrap()).is_some());
        }
    }

    /// The plan as a table is the LR parse: same tape, rule numbers
    /// included, and the same position and expected set on a failure.
    #[test]
    fn the_reference_parse_is_the_lr_parse(g in grammar(), tokens in sentence()) {
        if g.checked(&'S').unwrap().plan().is_ll1() && !g.language_is_empty(&'S') {
            same(&g, &tokens)?;
        }
    }

    /// No conflicts and predictive are the same thing at the start, when
    /// the start reaches every nonterminal that has one.
    #[test]
    fn conflicts_are_why_a_grammar_is_not_predictive(g in grammar()) {
        let plan = g.checked(&'S').unwrap().plan();
        if plan.conflicts().is_empty() {
            prop_assert!(plan.is_ll1());
        }
        if !plan.is_ll1() {
            prop_assert!(!plan.conflicts().is_empty());
        }
    }
}

/// The properties say nothing unless the generator reaches predictive
/// grammars with something in them, and inputs they accept.
#[test]
fn the_generator_is_not_vacuous() {
    let mut runner = proptest::test_runner::TestRunner::deterministic();
    let (mut predictive, mut accepted, mut refused) = (0, 0, 0);
    for _ in 0..2000 {
        let g = grammar().new_tree(&mut runner).unwrap().current();
        if g.language_is_empty(&'S') || !g.checked(&'S').unwrap().plan().is_ll1() {
            continue;
        }
        predictive += 1;
        for _ in 0..8 {
            let tokens = sentence().new_tree(&mut runner).unwrap().current();
            if same(&g, &tokens).unwrap() { accepted += 1 } else { refused += 1 }
        }
    }
    eprintln!("predictive: {predictive}, accepted: {accepted}, refused: {refused}");
    assert!(predictive >= 100, "{predictive}");
    assert!(accepted >= 100, "{accepted}");
    assert!(refused >= 100, "{refused}");
}

fn g(rows: &[(char, &str, &str)]) -> G {
    G::from_prods(rows.iter().map(|(nt, prod, body)| {
        let syms = body
            .chars()
            .map(|c| if c.is_ascii_uppercase() { Sym::NonTerm(c) } else { Sym::Exact(c) })
            .collect();
        (*nt, *nt, Some(prod.to_string()), syms)
    }))
    .unwrap()
}

/// Each reason a nonterminal isn't decided by one token, by name.
#[test]
fn conflicts_name_their_reason() {
    // Two productions starting with the same token.
    let plan = g(&[('S', "one", "ab"), ('S', "two", "ac")]).checked(&'S').unwrap().plan();
    assert!(matches!(plan.conflicts(), [Conflict::FirstFirst { .. }]), "{}", plan.dump());
    // An empty production where its own first token may follow.
    let plan = g(&[('S', "s", "Aa"), ('A', "some", "a"), ('A', "none", "")]).checked(&'S').unwrap().plan();
    assert!(matches!(plan.conflicts(), [Conflict::FirstFollow { .. }]), "{}", plan.dump());
    // Left recursion, which the tables take and a descent can't.
    let left = g(&[('S', "more", "Sa"), ('S', "one", "a")]);
    let plan = left.checked(&'S').unwrap().plan();
    assert!(plan.conflicts().iter().any(|c| matches!(c, Conflict::LeftRecursive { .. })), "{}", plan.dump());
    assert!(!plan.is_ll1());
    assert!(Lr::try_compile(&left.checked(&'S').unwrap()).is_some());
    // The same list written the other way round is predictive.
    let plan = g(&[('S', "more", "aS"), ('S', "none", "")]).checked(&'S').unwrap().plan();
    assert!(plan.is_ll1(), "{}", plan.dump());
}

/// Predictive is per nonterminal: a conflict above doesn't spoil what
/// is clean below it, and one below spoils everything that reaches it.
#[test]
fn predictive_is_per_nonterminal() {
    let grammar = g(&[
        ('S', "more", "SaA"),
        ('S', "one", "A"),
        ('A', "list", "bB"),
        ('B', "more", "cB"),
        ('B', "none", ""),
    ]);
    let plan = grammar.checked(&'S').unwrap().plan();
    let at = |nt: char| plan.nonterminals().iter().position(|n| *n == nt).unwrap() as u32;
    assert!(!plan.predictive(at('S')));
    assert!(plan.predictive(at('A')));
    assert!(plan.predictive(at('B')));
    assert_eq!(
        plan.dump(),
        "parse plan: start 'S', not predictive\n\
         \x20 'A': predictive\n\
         \x20   'b' -> \"list\"\n\
         \x20 'B': predictive\n\
         \x20   'c' -> \"more\"\n\
         \x20   'a' end -> \"none\"\n\
         \x20 'S': lr\n\
         \x20   'b' -> \"more\"\n\
         \x20 conflicts\n\
         \x20   'S': 'b' starts both \"more\" and \"one\"\n\
         \x20   'S': begins with itself\n"
    );
}
