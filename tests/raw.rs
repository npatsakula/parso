//! The raw alphabet (`Re<u8>`): symbols are bytes, no UTF-8 decoder,
//! high bytes are ordinary citizens — MessagePack's world, where the
//! reserved `0xC1` is exactly the free separator byte the six checks
//! demand. These tests are the D1 variant for u8: the derivative
//! oracle against the raw byte engine, plus the check-5 teaching pin.

use parso::ir::{Failed, LexIr};
use parso::lex::Lexer;
use parso::lex::Spanned;
use parso_core::re::Re;

/// A MessagePack-flavored slice: fixed tags as classes, one counted
/// body, the reserved byte as separator (excluded from every body —
/// the checks' own teaching).
fn msgpack_slice() -> Vec<Re<u8>> {
    let fixstr1 = Re::sym(0xa1).concat(Re::not_set([0xC1]));
    vec![
        Re::set(0x00..=0x7f),          // pos fixint
        Re::set(0x80..=0x8f),          // fixmap tag
        Re::set(0x90..=0x9f),          // fixarr tag
        Re::sym(0xa0),                 // fixstr, length 0
        fixstr1,                       // fixstr, length 1
        Re::sym(0xc2),                 // false
        Re::sym(0xc3),                 // true
        Re::set(0xe0..=0xff),          // neg fixint
    ]
}

fn raw_lexer() -> Lexer<u8> {
    let ws = Re::sym(0xC1);
    Lexer::new(0xC1, ws, msgpack_slice()).expect("the raw grammar constructs")
}

/// The IR's tokens of bytes, read the public way: the whitespace
/// skipped, then one token at a time, `next_span_at` — what
/// `spans_bytes` does, held from outside the crate.
fn spans(ir: &LexIr, bytes: &[u8]) -> Result<Vec<Spanned>, parso::lex::LexError> {
    let mut failed = Failed::default();
    let mut out = Vec::new();
    let mut pos = 0;
    loop {
        pos = ir.mode(0).skip(bytes, pos);
        match ir.next_span_at(bytes, pos, Some(&mut failed))? {
            Some((kind, len)) => {
                out.push(Spanned { kind, start: pos, len });
                pos += len;
            }
            None => return Ok(out),
        }
    }
}

#[test]
fn raw_grammar_compiles_to_the_byte_tier() {
    let engine = LexIr::of_raw(&raw_lexer()).expect("has an IR");
    assert!(spans(&engine, &[0x01, 0xC1, 0xC1, 0xa1, 0x05]).is_ok());
    let got = spans(&engine, &[0x01, 0xC1, 0xC1, 0xa1, 0x05]).unwrap();
    assert_eq!(
        got,
        vec![
            Spanned { kind: 0, start: 0, len: 1 },
            Spanned { kind: 4, start: 3, len: 2 },
        ]
    );
}

/// The separator may not continue a token toward a longer one —
/// check 5's `short·sep·Σ* ∩ long ≠ ∅`: a two-byte token whose
/// separator-padded extension IS a three-byte token's prefix makes
/// maximal munch ambiguous, and construction refuses.
#[test]
fn separator_continuing_a_token_is_check_five() {
    let short = Re::sym(0xa2).concat(Re::sym(0x05));
    let long = Re::sym(0xa2).concat(Re::sym(0x05)).concat(Re::sym(0xC1)).concat(Re::any());
    let err = Lexer::new(0xC1, Re::sym(0xC1), vec![short, long]).unwrap_err();
    assert!(
        matches!(err, parso::lex::LexCtorError::AdjacentTokensConflict { .. }),
        "check 5 owns the separator-continuing token, got {err:?}"
    );
}

/// D1 for the raw alphabet: the derivative oracle (generic over the
/// symbol type all along) against the byte tables — kinds and spans
/// everywhere, offsets on errors.
mod differential {
    use super::*;

    #[test]
    fn raw_engine_agrees_with_the_derivative_oracle() {
        use parso::lex::LexCtorError;
        let _ = LexCtorError::Nullable; // import check
        let lexer = raw_lexer();
        let engine = LexIr::of_raw(&lexer).expect("has an IR");
        // Deterministic corpus: separator runs, tag soup, traps.
        let corpus: Vec<Vec<u8>> = vec![
            vec![],
            vec![0xC1],
            vec![0x01, 0xC1, 0x02],
            vec![0xa1, 0xC1],
            vec![0xa1, 0x00, 0xa0],
            vec![0x90, 0x80, 0xe0],
            vec![0xC0],
            vec![0xC1, 0xC1, 0xC1],
            vec![0xa1, 0xff, 0xff],
        ];
        // Pseudo-random soup (deterministic LCG — no proptest dep
        // needed for a byte alphabet this small).
        let mut seed = 0x2545F4914F6CDD1Du64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut inputs = corpus;
        for _ in 0..500 {
            let len = (next() % 8) as usize;
            inputs.push((0..len).map(|_| (next() & 0xff) as u8).collect());
        }
        for input in inputs {
            let by_engine = spans(&engine, &input);
            let by_oracle = lexer.lex(input.iter().copied());
            match (&by_engine, &by_oracle) {
                (Ok(a), Ok(b)) => {
                    // The oracle yields token texts only (ws is
                    // committed silently); spans re-derive by walking
                    // the input: skip separators, expect the text.
                    let mut pos = 0usize;
                    let mut spans_b = Vec::new();
                    for (k, text) in b {
                        while pos < input.len() && input[pos] == 0xC1 {
                            pos += 1;
                        }
                        assert_eq!(
                            &input[pos..pos + text.len()],
                            text.as_slice(),
                            "{input:?}"
                        );
                        spans_b.push((*k, pos, text.len()));
                        pos += text.len();
                    }
                    assert_eq!(a.len(), spans_b.len(), "{input:?}");
                    for (sa, sb) in a.iter().zip(spans_b.iter()) {
                        assert_eq!((sa.kind, sa.start, sa.len), *sb, "{input:?}");
                    }
                }
                (Err(parso::lex::LexError { offset: e1, .. }), Err(e2)) => {
                    assert_eq!(*e1, e2.offset, "{input:?}");
                }
                (a, b) => panic!("verdict divergence on {input:?}: {a:?} vs {b:?}"),
            }
        }
    }
}
