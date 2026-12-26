//! The laws of the regular expressions and of the lexer, as properties:
//! the Rust counterpart of the QuickCheck laws in Askar Safin's `Lex.hs`.
//! The lexer's are the port of its `lexer_prop`,
//!
//! * `lex(s) = Ok(ts)`     ⟹ `print(&ts) = Some(s′)` and `lex(s′) = Ok(ts)`
//! * `print(ts) = Some(s)` ⟹ `lex(s) = Ok(ts)`
//!
//! and its engines agree: the DFA with the derivatives, the IR's bytes
//! with both.

use parso::lex::Lexer;
use parso_core::re::Re;
use proptest::collection;
use proptest::prelude::*;

/// A small alphabet keeps the regexes meaningful and equivalence checks
/// fast, as `CharForTest` does in `Lex.hs`; two letters past ASCII hold
/// the byte engine to the char ones where a char is more than a byte.
fn symbol() -> impl Strategy<Value = char> {
    prop_oneof![4 => Just('a'), 4 => Just('b'), 2 => Just('c'), 1 => Just('é'), 1 => Just('汉')]
}

fn re(depth: u32, size: u32, items: u32) -> impl Strategy<Value = Re<char>> {
    let leaf = prop_oneof![
        8 => symbol().prop_map(Re::sym),
        1 => Just(Re::any()),
        2 => collection::vec(symbol(), 0..3).prop_map(Re::set),
        2 => collection::vec(symbol(), 0..3).prop_map(Re::not_set),
    ];
    leaf.prop_recursive(depth, size, items, |inner| {
        prop_oneof![
            4 => inner.clone().prop_map(Re::star),
            4 => (inner.clone(), inner.clone()).prop_map(|(a, b)| a.union(b)),
            3 => (inner.clone(), inner.clone()).prop_map(|(a, b)| a.inter(b)),
            4 => (inner.clone(), inner.clone()).prop_map(|(a, b)| a.concat(b)),
            2 => inner.prop_map(Re::complement),
        ]
    })
}

fn re_strat() -> impl Strategy<Value = Re<char>> {
    re(4, 48, 8)
}

/// The regexes of a lexer: smaller, so that more of them make one.
fn token_re() -> impl Strategy<Value = Re<char>> {
    re(3, 24, 6)
}

fn input_strat() -> impl Strategy<Value = Vec<char>> {
    collection::vec(symbol(), 0..8)
}

proptest! {
    /// The fundamental derivative law:
    /// `c·w ∈ L(r)`  ⟺  `w ∈ L(D_c(r))`.
    #[test]
    fn derive_soundness(r in re_strat(), rest in input_strat(), c in symbol()) {
        let via_full = r.matches(std::iter::once(c).chain(rest.iter().cloned()));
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

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// Whatever lexes, prints; the print lexes back to the same tokens;
    /// and the tokens' spans are where their texts are.
    #[test]
    fn lexed_tokens_print_and_relex(ws in token_re(), regexes in collection::vec(token_re(), 0..4), input in input_strat()) {
        let Ok(lexer) = Lexer::new('a', ws, regexes) else { return Ok(()) };
        let spans = lexer.lex_spans(input.iter().cloned());
        match lexer.lex(input.iter().cloned()) {
            Ok(ts) => {
                let spanned: Vec<(usize, Vec<char>)> =
                    spans.unwrap().iter().map(|s| (s.kind, input[s.start..s.start + s.len].to_vec())).collect();
                prop_assert_eq!(&spanned, &ts);
                let printed = lexer.print(&ts).expect("lexed tokens must print");
                let relexed = lexer.lex(printed.iter().cloned()).expect("printed text must re-lex");
                prop_assert_eq!(relexed, ts);
            }
            Err(e) => prop_assert_eq!(spans, Err(e)),
        }
    }

    /// Whatever prints, lexes back to exactly the same tokens.
    #[test]
    fn printed_tokens_relex_to_themselves(
        ws in token_re(),
        regexes in collection::vec(token_re(), 0..4),
        tokens in collection::vec((0..4usize, collection::vec(symbol(), 0..4)), 0..4),
    ) {
        let Ok(lexer) = Lexer::new('a', ws, regexes) else { return Ok(()) };
        if let Some(printed) = lexer.print(&tokens) {
            let relexed = lexer.lex(printed.iter().cloned()).expect("printed text must re-lex");
            prop_assert_eq!(relexed, tokens);
        }
    }

    /// The compiled-DFA engine is observationally identical to the
    /// derivative reference engine: same construction result, same
    /// tokens, same spans, same stuck offsets.
    #[test]
    fn dfa_engine_agrees_with_reference(
        ws in token_re(), regexes in collection::vec(token_re(), 0..4), input in input_strat(),
    ) {
        let dfa = Lexer::new('a', ws.clone(), regexes.clone());
        let reference = Lexer::new_reference('a', ws, regexes);
        match (&dfa, &reference) {
            (Err(e1), Err(e2)) => prop_assert_eq!(e1, e2),
            (Ok(l1), Ok(l2)) => {
                prop_assert_eq!(l1.lex(input.iter().cloned()), l2.lex(input.iter().cloned()));
                prop_assert_eq!(l1.lex_spans(input.iter().cloned()), l2.lex_spans(input.iter().cloned()));
            }
            _ => panic!("construction results diverge between engines"),
        }
    }

    /// The IR lexes the text's bytes as the char engines lex its chars:
    /// the same tokens at the same places, counted in bytes, and a stuck
    /// lexer stuck at the same byte. Its error says more, which bytes
    /// were wanted, and the char engines' says only where.
    #[test]
    fn byte_engine_agrees_with_char_engines(
        ws in token_re(), regexes in collection::vec(token_re(), 0..4), input in input_strat(),
    ) {
        let Ok(lexer) = Lexer::new('a', ws, regexes) else { return Ok(()) };
        let byte = parso::ir::LexIr::of_text(&lexer).expect("every lexer of text has an IR");
        let text: String = input.iter().collect();
        let at = |chars: usize| input[..chars].iter().map(|c| c.len_utf8()).sum::<usize>();
        let by_chars = lexer
            .lex_spans(input.iter().cloned())
            .map(|v| v.iter().map(|t| (t.kind, at(t.start), at(t.start + t.len))).collect::<Vec<_>>())
            .map_err(|e| at(e.offset));
        let by_bytes = byte
            .spans(&text)
            .map(|v| v.iter().map(|t| (t.kind, t.start, t.start + t.len)).collect::<Vec<_>>())
            .map_err(|e| match e {
                parso::modes::ModedLexError::Stuck(e) => e.offset,
                e => panic!("{e}"),
            });
        prop_assert_eq!(by_chars, by_bytes);
    }
}

/// Realistic token sets exercise the group fast path (runs with
/// keyword subtraction, shared first bytes) far more than random
/// regexes do: fixed grammars × random soup.
fn realistic_prop_body(
    regexes: Vec<parso_core::re::Re<char>>,
    ws: parso_core::re::Re<char>,
    input: &[char],
) -> Result<(), proptest::test_runner::TestCaseError> {
    let byte = parso::lex::Lexer::new(' ', ws, regexes).unwrap();
    let reference = parso::lex::Lexer::new_reference(' ', byte.whitespace().clone(), byte.regexes().to_vec()).unwrap();
    let text: String = input.iter().collect();
    let a = byte.lex_spans(text.chars());
    let b = reference.lex_spans(text.chars());
    prop_assert_eq!(a, b, "divergence");
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(500))]

    #[test]
    fn byte_groups_agree_on_realistic_grammars(
        which in 0..3usize,
        input in proptest::collection::vec(
            prop_oneof![
                Just('a'), Just('b'), Just('e'), Just('i'), Just('l'), Just('n'),
                Just('t'), Just('x'), Just('z'), Just('0'), Just('4'), Just('9'),
                Just('='), Just(';'), Just(' '), Just('λ'),
            ], 0..40)
    ) {
        use parso_core::re::Re;
        let s = |k: &str| Re::string(k.chars());
        let letters = Re::set('a'..='z');
        let mk_ident = |kws: &[&str]| {
            let mut id = letters.clone().concat(
                Re::set(('a'..='z').chain('0'..='9')).star());
            for k in kws {
                id = id.inter(s(k).complement());
            }
            id
        };
        let (regexes, ws) = match which {
            0 => (vec![
                    mk_ident(&["let", "in"]),
                    Re::set('0'..='9').plus(),
                    s("let"), s("in"), s("=="), s("="), s(";"),
                 ], Re::set([' ', '\n'])),
            1 => (vec![
                    mk_ident(&["if", "else", "while"]),
                    Re::set('0'..='9').plus(),
                    s("if"), s("else"), s("while"),
                    s("<="), s("<"), s("<>"),
                 ], Re::set([' '])),
            _ => (vec![
                    mk_ident(&[]),
                    Re::set('0'..='9').plus(),
                    s(":"), s("::"), s("::="),
                 ], Re::set([' ', '\t'])),
        };
        realistic_prop_body(regexes, ws, &input)?
    }
}
