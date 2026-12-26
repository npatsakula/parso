//! The noncanonical unambiguity test against the two things it must
//! agree with: the parser (a proof means no sentence has two trees) and
//! the theorems relating it to LR(1) and to its own lookahead.

use parso_core::cfg::{Ambiguity, Grammar, Sym, Tok};
use parso::lr::Lr;
use parso_core::nu::NuVerdict;
use proptest::prelude::*;
use proptest::strategy::ValueTree;

type G = Grammar<char, char, char, String, char>;

const NTS: [char; 3] = ['S', 'A', 'B'];

fn symbol() -> impl Strategy<Value = Sym<char, char, char>> {
    prop_oneof![
        3 => prop_oneof![Just('a'), Just('b')].prop_map(Sym::Exact),
        2 => (0..NTS.len()).prop_map(|i| Sym::NonTerm(NTS[i])),
    ]
}

/// Small grammars over `S`, `A`, `B` and two terminals; every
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

fn proven(g: &G, k: usize) -> bool {
    matches!(g.noncanonically_unambiguous(&'S', k), NuVerdict::Proven)
}

/// Does a nonterminal derive itself without reading a token: `A → α B β`
/// with `α`, `β` nullable steps from `A` to `B`, and some step returns.
fn cycles_without_a_token(g: &G) -> bool {
    let rules: Vec<(char, &[Sym<char, char, char>])> =
        g.nodes.values().flat_map(|nts| nts.iter()).flat_map(|(nt, prods)| prods.values().map(|syms| (*nt, syms.as_slice()))).collect();
    let mut nullable = std::collections::BTreeSet::new();
    while let Some((nt, _)) = rules.iter().find(|(nt, syms)| {
        !nullable.contains(nt) && syms.iter().all(|s| matches!(s, Sym::NonTerm(n) if nullable.contains(n)))
    }) {
        nullable.insert(*nt);
    }
    let null = |s: &Sym<char, char, char>| matches!(s, Sym::NonTerm(n) if nullable.contains(n));
    let steps: Vec<(char, char)> = rules
        .iter()
        .flat_map(|(nt, syms)| (0..syms.len()).filter_map(move |i| match syms[i] {
            Sym::NonTerm(b) if syms[..i].iter().all(null) && syms[i + 1..].iter().all(null) => Some((*nt, b)),
            _ => None,
        }))
        .collect();
    NTS.iter().any(|&a| {
        let mut seen = vec![a];
        let mut at = 0;
        while at < seen.len() {
            let from = seen[at];
            at += 1;
            for &(x, b) in &steps {
                if x == from && b == a {
                    return true;
                }
                if x == from && !seen.contains(&b) {
                    seen.push(b);
                }
            }
        }
        false
    })
}

/// `PROPTEST_CASES` for a long soak.
fn cases() -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1024)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    /// Theorem 2, checked against the parser: a proof means no string
    /// the search can reach has two trees.
    #[test]
    fn a_proof_means_one_tree(g in grammar()) {
        if proven(&g, 0) || proven(&g, 1) {
            let verdict = g.check_ambiguity(&'S', 8).unwrap();
            prop_assert!(!matches!(verdict, Ambiguity::Ambiguous(_)), "{verdict:?}");
        }
    }

    /// Theorem 5 at k = 1: the test covers LR(1).
    #[test]
    fn lr1_implies_noncanonical_with_lookahead(g in grammar()) {
        if Lr::try_compile(&g.checked(&'S').unwrap()).is_some() && !g.language_is_empty(&'S') {
            prop_assert!(proven(&g, 1));
        }
    }

    /// The first trees are found without the rest, the first of more
    /// (all of them, where there are fewer than 64), on every string of up
    /// to four terminals, of a grammar where no nonterminal derives itself
    /// without a token. (Where one does, the walk cuts the cycle where it
    /// meets it, and what is met first moves with where the walk stops.
    /// All the trees are not the reference: `S → A S | ε | ε`, `A → S S a`
    /// gives `aaaa` more than a test waits for.)
    #[test]
    fn the_first_trees_are_the_parsers_first(g in grammar()) {
        if !cycles_without_a_token(&g) {
            let strings = (0..=4u32).flat_map(|len| (0..1u32 << len).map(move |bits| {
                (0..len).map(|i| Tok::Exact(if bits >> i & 1 == 0 { 'a' } else { 'b' })).collect::<Vec<Tok<char, char>>>()
            }));
            for string in strings {
                let all = g.parse_up_to(&'S', |c: &char| *c, &string, 64);
                for limit in [1, 2, 3] {
                    let first = g.parse_up_to(&'S', |c: &char| *c, &string, limit);
                    prop_assert_eq!(&first[..], &all[..all.len().min(limit)], "{:?} up to {}", string, limit);
                }
            }
        }
    }

    /// A finer position equivalence can only remove pairs.
    #[test]
    fn lookahead_only_helps(g in grammar()) {
        if proven(&g, 0) {
            prop_assert!(proven(&g, 1));
        }
    }

    /// The search is monotonic: a witness survives every longer limit.
    #[test]
    fn the_search_is_monotonic(g in grammar()) {
        let mut seen = None;
        for limit in 1..=6 {
            match g.check_ambiguity(&'S', limit).unwrap() {
                Ambiguity::Ambiguous(w) => {
                    prop_assert!(seen.is_none() || seen.as_ref() == Some(&w));
                    seen = Some(w);
                }
                other => prop_assert!(seen.is_none(), "{other:?} after {seen:?}"),
            }
        }
    }
}

/// The properties above say nothing unless the generator reaches the
/// interesting classes, so count them: proofs LR(1) could not give, and
/// real ambiguity for the proofs to steer clear of.
#[test]
fn the_generator_is_not_vacuous() {
    let mut runner = proptest::test_runner::TestRunner::deterministic();
    let (mut beyond_lr1, mut ambiguous) = (0, 0);
    for _ in 0..2000 {
        let g = grammar().new_tree(&mut runner).unwrap().current();
        if g.language_is_empty(&'S') {
            continue;
        }
        if Lr::try_compile(&g.checked(&'S').unwrap()).is_none() && proven(&g, 1) {
            beyond_lr1 += 1;
        }
        if matches!(g.check_ambiguity(&'S', 6), Ok(Ambiguity::Ambiguous(_))) {
            ambiguous += 1;
        }
    }
    eprintln!("beyond LR(1): {beyond_lr1}, ambiguous: {ambiguous}");
    assert!(beyond_lr1 >= 10, "{beyond_lr1}");
    assert!(ambiguous >= 100, "{ambiguous}");
}
