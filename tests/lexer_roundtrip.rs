//! The reversibility laws of the lexer, as properties — port of
//! `lexer_prop` in `Lex.hs`:
//!
//! * `lex(s) = Ok(ts)`            ⟹ `print(&ts) = Some(s′)`
//! * `print(ts) = Some(s)`        ⟹ `lex(s) = Ok(ts)`
//!
//! (The first law's second half — `lex(s′) = Ok(ts)` — follows by
//! chaining both directions, which the second test does explicitly.)

use parso::lex::Lexer;
use parso_core::re::Re;
use proptest::collection;
use proptest::prelude::*;

/// A lexer of one mode by its IR, its refusal the one such a lexer gives.
fn by_ir(ir: &parso::ir::LexIr, input: &str) -> Result<Vec<parso::lex::Spanned>, parso::lex::LexError> {
    ir.spans(input).map_err(|e| match e {
        parso::modes::ModedLexError::Stuck(e) => e,
        e => panic!("{e}"),
    })
}

fn leaf() -> impl Strategy<Value = Re<char>> {
    prop_oneof![
        3 => Just(Re::sym('a')),
        3 => Just(Re::sym('b')),
        2 => Just(Re::sym('c')),
        1 => Just(Re::any()),
    ]
}

fn re_strat() -> impl Strategy<Value = Re<char>> {
    leaf().prop_recursive(3, 24, 6, |inner| {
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
    collection::vec(prop_oneof![Just('a'), Just('b'), Just('c')], 0..8)
}

fn token_strat(max_kind: usize) -> impl Strategy<Value = Vec<(usize, Vec<char>)>> {
    collection::vec(
        (
            0..max_kind,
            collection::vec(prop_oneof![Just('a'), Just('b'), Just('c')], 0..4),
        ),
        0..4,
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// Whatever lexes, prints; and the print round-trips back through lex.
    #[test]
    fn lexed_tokens_print_and_relex(ws in re_strat(), regexes in collection::vec(re_strat(), 0..4), input in input_strat()) {
        let sep = 'a';
        match Lexer::new(sep, ws, regexes) {
            Err(_) => {}
            Ok(lexer) => {
                if let Ok(ts) = lexer.lex(input.iter().cloned()) {
                    let printed = lexer.print(&ts).expect("lexed tokens must print");
                    let relexed = lexer.lex(printed.iter().cloned())
                        .expect("printed text must re-lex");
                    prop_assert_eq!(relexed, ts);
                }
            }
        }
    }

    /// Whatever prints, lexes back to exactly the same tokens.
    #[test]
    fn printed_tokens_relex_to_themselves(
        ws in re_strat(), regexes in collection::vec(re_strat(), 0..4), tokens in token_strat(4),
    ) {
        let sep = 'a';
        match Lexer::new(sep, ws, regexes) {
            Err(_) => {}
            Ok(lexer) => {
                if let Some(printed) = lexer.print(&tokens) {
                    let relexed = lexer.lex(printed.iter().cloned())
                        .expect("printed text must re-lex");
                    prop_assert_eq!(relexed, tokens);
                }
            }
        }
    }

    /// The compiled-DFA engine is observationally identical to the
    /// derivative reference engine: same construction result, same
    /// tokens, same spans, same stuck offsets.
    #[test]
    fn dfa_engine_agrees_with_reference(
        ws in re_strat(), regexes in collection::vec(re_strat(), 0..4), input in input_strat(),
    ) {
        let sep = 'a';
        let dfa = Lexer::new(sep, ws.clone(), regexes.clone());
        let reference = Lexer::new_reference(sep, ws, regexes);
        match (&dfa, &reference) {
            (Err(e1), Err(e2)) => prop_assert_eq!(e1, e2),
            (Ok(l1), Ok(l2)) => {
                prop_assert_eq!(
                    l1.lex(input.iter().cloned()),
                    l2.lex(input.iter().cloned())
                );
                prop_assert_eq!(
                    l1.lex_spans(input.iter().cloned()),
                    l2.lex_spans(input.iter().cloned())
                );
            }
            _ => panic!("construction results diverge between engines"),
        }
    }

    /// The byte-level fast path agrees with both char engines on random
    /// configurations (our regex strategies use ASCII leaves only, so
    /// `compile_bytes` is always licensed).
    #[test]
    fn byte_engine_agrees_with_char_engines(
        ws in re_strat(), regexes in collection::vec(re_strat(), 0..4), input in input_strat(),
    ) {
        let sep = 'a';
        let Ok(lexer) = Lexer::new(sep, ws, regexes) else { return Ok(()) };
        let Some(byte) = parso::ir::LexIr::of_text(&lexer).ok() else {
            panic!("no IR of an all-ASCII configuration")
        };
        // Errors are pinned by offset: the byte engine computes an
        // expected set, the char engines report position only.
        let char_r = lexer.lex_spans(input.iter().cloned());
        let byte_r = by_ir(&byte, &input.into_iter().collect::<String>());
        match (char_r, byte_r) {
            (Ok(a), Ok(b)) => prop_assert_eq!(a, b),
            (Err(a), Err(b)) => prop_assert_eq!(a.offset, b.offset),
            (a, b) => panic!("verdict divergence: {a:?} vs {b:?}"),
        }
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
