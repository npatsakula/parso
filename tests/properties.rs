//! Property-based tests for the ERE algebra — the Rust counterpart of the
//! QuickCheck laws in Askar Safin's `Lex.hs` (there they cover the whole
//! lexer; here they pin down the regex foundation first).

use parso_core::re::Re;
use proptest::collection;
use proptest::prelude::*;

/// Small alphabet keeps generated regexes meaningful and equivalence
/// checks fast — same trick as `CharForTest` (8 symbols) in `Lex.hs`.
fn leaf() -> impl Strategy<Value = Re<char>> {
    let symbols = prop_oneof![Just('a'), Just('b'), Just('c')];
    prop_oneof![
        3 => Just(Re::sym('a')),
        3 => Just(Re::sym('b')),
        2 => Just(Re::sym('c')),
        1 => Just(Re::any()),
        2 => collection::vec(symbols.clone(), 0..3).prop_map(Re::set),
        2 => collection::vec(symbols, 0..3).prop_map(Re::not_set),
    ]
}

fn re_strat() -> impl Strategy<Value = Re<char>> {
    leaf().prop_recursive(4, 48, 8, |inner| {
        prop_oneof![
            4 => inner.clone().prop_map(Re::star),
            4 => (inner.clone(), inner.clone()).prop_map(|(a, b)| a.union(b)),
            3 => (inner.clone(), inner.clone()).prop_map(|(a, b)| a.inter(b)),
            4 => (inner.clone(), inner.clone()).prop_map(|(a, b)| a.concat(b)),
            2 => inner.prop_map(Re::complement),
        ]
    })
}

fn input_strat() -> impl Strategy<Value = Vec<char>> {
    collection::vec(prop_oneof![Just('a'), Just('b')], 0..8)
}

proptest! {
    /// The fundamental derivative law:
    /// `c·w ∈ L(r)`  ⟺  `w ∈ L(D_c(r))`.
    #[test]
    fn derive_soundness(r in re_strat(), rest in input_strat(), c in prop_oneof![Just('a'), Just('b')]) {
        let via_full = r.matches(std::iter::once(c).clone().chain(rest.iter().cloned()));
        let via_derive = r.derive(&c).matches(rest.iter().cloned());
        prop_assert_eq!(via_full, via_derive);
    }

    /// `nullable(r)` ⟺ `ε ∈ L(r)`.
    #[test]
    fn nullable_matches_empty(r in re_strat()) {
        prop_assert_eq!(r.nullable(), r.matches(std::iter::empty()));
    }

    /// Equivalence is reflexive.
    #[test]
    fn equivalence_reflexive(r in re_strat()) {
        prop_assert!(r.equivalent(&r.clone()));
    }

    /// Union is commutative (semantically).
    #[test]
    fn union_commutative(a in re_strat(), b in re_strat()) {
        prop_assert!(a.clone().union(b.clone()).equivalent(&b.union(a)));
    }

    /// Union with ∅ is identity.
    #[test]
    fn union_empty_identity(r in re_strat()) {
        prop_assert!(r.clone().union(Re::Empty).equivalent(&r));
        prop_assert!(Re::Empty.union(r.clone()).equivalent(&r));
    }

    /// Intersection with ∅ is ∅.
    #[test]
    fn intersection_empty_absorbs(r in re_strat()) {
        assert!(r.inter(Re::Empty).denotes_empty_language());
    }

    /// Double complement is identity.
    #[test]
    fn double_complement(a in re_strat()) {
        prop_assert!(a.clone().complement().complement().equivalent(&a));
    }

    /// De Morgan: ¬(a|b) = ¬a & ¬b.
    #[test]
    fn de_morgan_union(a in re_strat(), b in re_strat()) {
        let lhs = a.clone().union(b.clone()).complement();
        let rhs = a.complement().inter(b.complement());
        prop_assert!(lhs.equivalent(&rhs));
    }

    /// `r* = ε | r·r*`.
    #[test]
    fn star_unrolling(r in re_strat()) {
        let star = r.clone().star();
        let unrolled = Re::Eps.union(r.clone().concat(star.clone()));
        prop_assert!(star.equivalent(&unrolled));
    }

    /// A full match is the longest possible prefix of the whole input.
    #[test]
    fn full_match_is_longest_prefix(r in re_strat(), input in input_strat()) {
        if r.matches(input.iter().cloned()) {
            prop_assert_eq!(r.longest_prefix(&input), Some(input.len()));
        }
    }

    /// `longest_prefix` really is a prefix that matches.
    #[test]
    fn longest_prefix_matches(r in re_strat(), input in input_strat()) {
        if let Some(len) = r.longest_prefix(&input) {
            prop_assert!(r.matches(input[..len].iter().cloned()));
            prop_assert!(len <= input.len());
        }
    }

    /// Equivalence agrees with matching on sample inputs.
    #[test]
    fn equivalence_implies_same_matches(
        a in re_strat(), b in re_strat(), input in input_strat(),
    ) {
        if a.equivalent(&b) {
            prop_assert_eq!(
                a.matches(input.iter().cloned()),
                b.matches(input.iter().cloned())
            );
        }
    }
}
