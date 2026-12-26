//! The `lexer!` DSL: compile-time-checked grammars, emitted enum and
//! byte-span lexing.

#![cfg(feature = "macros")]

use parso::lexer;

lexer! {
    Kind {
        ws     = [' ' '\n' '\t'];
        Ident  = ['a'..='z' 'A'..='Z' '_'] ['a'..='z' 'A'..='Z' '0'..='9' '_']* - "let" - "in";
        Int    = ['0'..='9']+;
        Let    = "let";
        In     = "in";
        Eq     = "==";
        Assign = "=";
        // Language subtraction carves the keywords out of Ident.
        Str    = '"' [^'"' '\\']* '"';
    }
}

#[test]
fn dsl_lexer_lexes() {
    let toks = kind::lex("let x1 == 42 in").expect("lexes");
    assert_eq!(toks.len(), 5);
    assert_eq!(toks[0].0, kind::Kind::Let);
    assert_eq!(&"let x1 == 42 in"[toks[0].1.clone()], "let");
    assert_eq!(toks[1].0, kind::Kind::Ident);
    assert_eq!(toks[2].0, kind::Kind::Eq);
    assert_eq!(toks[3].0, kind::Kind::Int);
    assert_eq!(toks[4].0, kind::Kind::In);
}

#[test]
fn dsl_lexer_string_and_word() {
    let toks = kind::lex(r#" "a b" word "#).unwrap();
    assert_eq!(toks[0].0, kind::Kind::Str);
    assert_eq!(toks[1].0, kind::Kind::Ident);

    // `let` alone is the keyword, not a Word.
    let toks = kind::lex("let").unwrap();
    assert_eq!(toks[0].0, kind::Kind::Let);
}

#[test]
fn dsl_lexer_reports_stuck_offsets() {
    let err = kind::lex("let @").unwrap_err();
    assert_eq!(err.offset, 4);
}

#[test]
fn dsl_lexer_utf8_offsets() {
    // Ident is ASCII-only, so é sticks at byte 1.
    let err = kind::lex("aé").unwrap_err();
    assert_eq!(err.offset, 1);
}

// A second lexer in the same crate: emitted modules do not collide.
lexer! {
    Other {
        ws = [' '];
        A = "a";
        B = 'b' 'b';
    }
}

#[test]
fn second_lexer_coexists() {
    let toks = other::lex("a bb").unwrap();
    assert_eq!(toks[0].0, other::Other::A);
    assert_eq!(toks[1].0, other::Other::B);
}

// ---------------------------------------------------------------------
// Phase 1 differential: the emitted specialized lexer against the
// table engine over the same grammar.

mod core_mirror {
    use parso::lex::{ByteLexer, LexError, Lexer, Spanned};
    use parso::re::Re;

    fn build() -> (Lexer<char>, ByteLexer) {
        let ident_first: Vec<char> = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ_"
            .chars()
            .collect();
        let ident_rest: Vec<char> =
            "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_"
                .chars()
                .collect();
        let ident = Re::set(ident_first)
            .concat(Re::set(ident_rest).star())
            .inter(Re::string("let".chars()).complement())
            .inter(Re::string("in".chars()).complement());
        let regexes = vec![
            ident,
            Re::set('0'..='9').plus(),
            Re::string("let".chars()),
            Re::string("in".chars()),
            Re::string("==".chars()),
            Re::string("=".chars()),
            Re::sym('"')
                .concat(
                    Re::not_set(['"', '\\'])
                        .star(),
                )
                .concat(Re::sym('"')),
        ];
        let lexer = Lexer::new(' ', Re::set([' ', '\n', '\t']), regexes).unwrap();
        let bytes = lexer.compile_bytes().unwrap();
        (lexer, bytes)
    }

    pub fn lex(input: &str) -> Result<Vec<(usize, std::ops::Range<usize>)>, LexError> {
        let (_, bytes) = build();
        bytes.lex_str(input).map(|spans| {
            spans
                .into_iter()
                .map(|s| (s.kind, s.start..s.start + s.len))
                .collect()
        })
    }
}

#[test]
fn emitted_lexer_agrees_with_tables() {
    use kind::Kind;
    fn index_of(k: Kind) -> usize {
        match k {
            Kind::Ident => 0,
            Kind::Int => 1,
            Kind::Let => 2,
            Kind::In => 3,
            Kind::Eq => 4,
            Kind::Assign => 5,
            Kind::Str => 6,
        }
    }
    let corpus = [
        "let", "in", "letx", "inlet", "x1", "_a", "Z_9", "42", "0", "007", "==", "=",
        "===", "\"\"", "\"a b\"", "\"a\\\"b\"", "\"unterminated", "let in", "a=b==c",
        "  \n\t let x_1 == 42", "l", "i", "n", "le", "inn", "letter", "innn",
        "let==in= x", "\"\"\"\"", "\\\\", "@", "a @", "@@", "é", "aé", "éa",
        "", " ", "\t\n", "================",
    ];
    for doc in corpus {
        let emitted = kind::lex(doc).map(|v| {
            v.into_iter().map(|(k, r)| (index_of(k), r)).collect::<Vec<_>>()
        });
        let tables = core_mirror::lex(doc);
        match (emitted, tables) {
            (Ok(a), Ok(b)) => assert_eq!(a, b, "token divergence on {doc:?}"),
            (Err(e1), Err(e2)) => assert_eq!(e1, e2, "error divergence on {doc:?}"),
            (a, b) => panic!("verdict divergence on {doc:?}: {a:?} vs {b:?}"),
        }
    }
}

#[cfg(test)]
mod differential_props {
    use super::kind;
    use super::core_mirror;
    use proptest::prelude::*;


#[cfg(test)]
mod differential_props {
    use super::core_mirror;
    use super::kind;
    use proptest::prelude::*;

    fn as_indices(
        r: &Result<Vec<(kind::Kind, std::ops::Range<usize>)>, parso::lex::LexError>,
    ) -> Result<Vec<(usize, std::ops::Range<usize>)>, usize> {
        match r {
            Ok(v) => Ok(v
                .iter()
                .map(|(k, range)| (index_of(*k), range.clone()))
                .collect()),
            Err(e) => Err(e.offset),
        }
    }

    fn index_of(k: kind::Kind) -> usize {
        use kind::Kind::*;
        match k {
            Ident => 0,
            Int => 1,
            Let => 2,
            In => 3,
            Eq => 4,
            Assign => 5,
            Str => 6,
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(500))]

        /// Random byte soup over the grammar's interesting bytes: the
        /// emitted codegen and the table engine must agree exactly.
        #[test]
        fn emitted_agrees_with_tables(
            input in proptest::collection::vec(
                prop_oneof![
                    Just('a'), Just('l'), Just('e'), Just('t'), Just('i'), Just('n'),
                    Just('x'), Just('Z'), Just('_'), Just('0'), Just('9'),
                    Just('='), Just('"'), Just('\\'), Just(' '), Just('\n'), Just('\t'),
                    Just('é'),
                ], 0..32)
        ) {
            let doc: String = input.into_iter().collect();
            let emitted = as_indices(&kind::lex(&doc));
            let tables = core_mirror::lex(&doc).map_err(|e| e.offset);
            prop_assert_eq!(
                emitted,
                tables,
                "divergence on {:?}",
                doc
            );
        }
    }
}
}

// ---------------------------------------------------------------------
// Visibility: the emitted module respects the user's qualifier.

mod outer {
    parso::lexer! {
        pub(crate) Vis {
            ws = [' '];
            Tok = ['a'..='c']+;
        }
    }
}

#[test]
fn pub_visibility_controls_emission() {
    let toks = outer::vis::lex("abc ab").unwrap();
    assert_eq!(toks.len(), 2);
    assert_eq!(toks[0].0, outer::vis::Vis::Tok);
    // `pub(crate)` on the module makes these reachable from here.
    let v: outer::vis::Vis = toks[0].0;
    assert_eq!(v, outer::vis::Vis::Tok);
}
