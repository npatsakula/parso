//! The `lexer!` DSL: compile-time-checked grammars, emitted enum and
//! byte-span lexing.

#![cfg(feature = "macros")]

use parso::lexer;

/// A lexer of one mode by its IR, its refusal the one such a lexer gives.
fn by_ir(ir: &parso::ir::LexIr, input: &str) -> Result<Vec<parso::lex::Spanned>, parso::lex::LexError> {
    ir.spans(input).map_err(|e| match e {
        parso::modes::ModedLexError::Stuck(e) => e,
        e => panic!("{e}"),
    })
}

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
    let kinds: Vec<kind::Kind> =
        toks.kinds.iter().map(|&k| kind::kind_of(k as usize)).collect();
    let text = |i: usize| {
        let (s, e) = toks.spans[i];
        &"let x1 == 42 in"[s as usize..e as usize]
    };
    assert_eq!(toks.spans.len(), 5);
    assert_eq!(kinds[0], kind::Kind::Let);
    assert_eq!(text(0), "let");
    assert_eq!(kinds[1], kind::Kind::Ident);
    assert_eq!(kinds[2], kind::Kind::Eq);
    assert_eq!(kinds[3], kind::Kind::Int);
    assert_eq!(kinds[4], kind::Kind::In);
}

#[test]
fn dsl_lexer_string_and_word() {
    let toks = kind::lex(r#" "a b" word "#).unwrap();
    assert_eq!(kind::kind_of(toks.kinds[0] as usize), kind::Kind::Str);
    assert_eq!(kind::kind_of(toks.kinds[1] as usize), kind::Kind::Ident);

    // `let` alone is the keyword, not a Word.
    let toks = kind::lex("let").unwrap();
    assert_eq!(kind::kind_of(toks.kinds[0] as usize), kind::Kind::Let);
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
    assert_eq!(other::kind_of(toks.kinds[0] as usize), other::Other::A);
    assert_eq!(other::kind_of(toks.kinds[1] as usize), other::Other::B);
}

// ---------------------------------------------------------------------
// Phase 1 differential: the emitted specialized lexer against the
// table engine over the same grammar.

mod core_mirror {
    use parso::lex::{LexError, Lexer};
    use parso_core::re::Re;

    pub fn build() -> (Lexer<char>, parso::ir::LexIr) {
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
        let bytes = parso::ir::LexIr::of_text(&lexer).ok().unwrap();
        (lexer, bytes)
    }

    pub fn lex(input: &str) -> Result<Vec<(usize, std::ops::Range<usize>)>, LexError> {
        let (_, bytes) = build();
        crate::by_ir(&bytes, input).map(|spans| {
            spans
                .into_iter()
                .map(|s| (s.kind, s.start..s.start + s.len))
                .collect()
        })
    }
}

#[test]
fn emitted_lexer_agrees_with_tables() {
    let corpus = [
        "let", "in", "letx", "inlet", "x1", "_a", "Z_9", "42", "0", "007", "==", "=",
        "===", "\"\"", "\"a b\"", "\"a\\\"b\"", "\"unterminated", "let in", "a=b==c",
        "  \n\t let x_1 == 42", "l", "i", "n", "le", "inn", "letter", "innn",
        "let==in= x", "\"\"\"\"", "\\\\", "@", "a @", "@@", "é", "aé", "éa",
        "", " ", "\t\n", "================",
    ];
    for doc in corpus {
        let emitted = kind::lex(doc).map(|s| {
            s.spans
                .iter()
                .zip(&s.kinds)
                .map(|(&(start, end), &k)| {
                    (k as usize, start as usize..end as usize)
                })
                .collect::<Vec<_>>()
        });
        let tables = core_mirror::lex(doc);
        match (emitted, tables) {
            (Ok(a), Ok(b)) => assert_eq!(a, b, "token divergence on {doc:?}"),
            (Err(e1), Err(e2)) => assert_eq!(e1, e2, "error divergence on {doc:?}"),
            (a, b) => panic!("verdict divergence on {doc:?}: {a:?} vs {b:?}"),
        }
    }
}

// ---------------------------------------------------------------------
// The named kind ABI (the scanner↔parser bridge, rung 1): the
// declaration-order indices `structural`'s kinds carry, spelled as
// consts — and the runtime `Lexer<char>` emitted from the same
// parsed rules (one source for the rule list, never a hand mirror).
#[test]
fn kind_abi_is_declaration_order() {
    assert_eq!(kind::K_Ident, 0);
    assert_eq!(kind::K_Int, 1);
    assert_eq!(kind::K_Let, 2);
    assert_eq!(kind::K_In, 3);
    assert_eq!(kind::K_Eq, 4);
    assert_eq!(kind::K_Assign, 5);
    assert_eq!(kind::K_Str, 6);
    assert_eq!(kind::KIND_COUNT, 7);
    // the enum's inverse rides the same consts
    assert_eq!(kind::Kind::Eq.kind_index(), kind::K_Eq);
    // a second coexisting lexer carries its own ABI
    assert_eq!(other::K_A, 0);
    assert_eq!(other::K_B, 1);
}

#[test]
fn emitted_lexer_equals_the_mirror() {
    let emitted = kind::lexer(); // built on the call
    let (mirror, _) = core_mirror::build();
    // `Re: PartialEq` — rule for rule, order for order
    assert_eq!(emitted.regexes(), mirror.regexes());
    assert_eq!(emitted.whitespace(), mirror.whitespace());
    // and its compiled byte engine over the differential corpus
    let ebytes = parso::ir::LexIr::of_text(&emitted).ok().expect("compiles");
    for doc in [
        "let x1 == 42 in", "a=b==c", "\"a b\" 007 ==", "@", "é", "",
    ] {
        let a = crate::by_ir(&ebytes, doc).map(|s| {
            s.iter()
                .map(|t| (t.kind, t.start, t.len))
                .collect::<Vec<_>>()
        });
        let b = kind::lex(doc).map(|s| {
            s.spans
                .iter()
                .zip(&s.kinds)
                .map(|(&(start, end), &k)| {
                    (k as usize, start as usize, (end - start) as usize)
                })
                .collect::<Vec<_>>()
        });
        match (a, b) {
            (Ok(x), Ok(y)) => assert_eq!(x, y, "{doc}"),
            (Err(x), Err(y)) => assert_eq!(x.offset, y.offset, "{doc}"),
            (x, y) => panic!("verdict divergence on {doc}: {x:?} vs {y:?}"),
        }
    }
}



#[cfg(test)]
mod differential_props {
    use super::core_mirror;
    use super::kind;
    use proptest::prelude::*;

    fn as_indices(
        r: &Result<kind::Structural, parso::lex::LexError>,
    ) -> Result<Vec<(usize, std::ops::Range<usize>)>, usize> {
        // The emitted `lex` carries the kind indices natively; only
        // the span pairs widen into ranges here.
        match r {
            Ok(s) => Ok(s
                .spans
                .iter()
                .zip(&s.kinds)
                .map(|(&(start, end), &k)| {
                    (k as usize, start as usize..end as usize)
                })
                .collect()),
            Err(e) => Err(e.offset),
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
    assert_eq!(toks.spans.len(), 2);
    assert_eq!(outer::vis::kind_of(toks.kinds[0] as usize), outer::vis::Vis::Tok);
    // `pub(crate)` on the module makes these reachable from here.
    let v: outer::vis::Vis = outer::vis::kind_of(toks.kinds[0] as usize);
    assert_eq!(v, outer::vis::Vis::Tok);
}

// ---------------------------------------------------------------------
// The Delimited template: strings with escapes, emitted vs tables.

parso::lexer! {
    Strs {
        ws    = [' '];
        Ident = ['a'..='z']+;
        Str   = '"' ( [^'"' '\\'] | '\\' ['"' '\\' '/' 'b' 'f' 'n' 'r' 't'] | '\\' 'u' ['0'..='9' 'a'..='f' 'A'..='F'] ['0'..='9' 'a'..='f' 'A'..='F'] ['0'..='9' 'a'..='f' 'A'..='F'] ['0'..='9' 'a'..='f' 'A'..='F'] )* '"';
    }
}

mod strs_mirror {
    use parso::lex::{LexError, Lexer};
    use parso_core::re::Re;

    pub fn lex(input: &str) -> Result<Vec<(usize, std::ops::Range<usize>)>, LexError> {
        let hex = Re::set(('0'..='9').chain('a'..='f').chain('A'..='F'));
        let body = Re::not_set(['"', '\\']);
        let simple = Re::sym('\\').concat(Re::set(['"', '\\', '/', 'b', 'f', 'n', 'r', 't']));
        let uni = Re::sym('\\')
            .concat(Re::sym('u'))
            .concat(hex.clone())
            .concat(hex.clone())
            .concat(hex.clone())
            .concat(hex);
        let string = Re::sym('"')
            .concat(body.union(simple).union(uni).star())
            .concat(Re::sym('"'));
        let lexer =
            Lexer::new(' ', Re::set([' ']), vec![Re::set('a'..='z').plus(), string]).unwrap();
        let bytes = parso::ir::LexIr::of_text(&lexer).ok().unwrap();
        crate::by_ir(&bytes, input).map(|spans| {
            spans
                .into_iter()
                .map(|s| (s.kind, s.start..s.start + s.len))
                .collect()
        })
    }
}

#[test]
fn strs_corpus_agrees() {
    let corpus = [
        r#""""#,
        r#""abc""#,
        r#""a b""#,
        r#""a\nb""#,
        r#""a\\b""#,
        r#""\/""#,
        r#""A""#,
        r#""😀""#,
        r#""\u00g4""#,
        r#""\u004""#,
        r#""\qb""#,
        r#""unterminated"#,
        r#""abc\"#,
        "\"é中😀\"",
        "a b",
        r#" "a" "b" "#,
        r#""a"a"#,
        "@",
        "\"",
    ];
    for doc in corpus {
        let emitted = strs::lex(doc).map(|v| {
            v.spans
                    .iter()
                    .zip(&v.kinds)
                    .map(|(&(start, end), &k)| (k as usize, start as usize..end as usize))
                    .collect::<Vec<_>>()
        });
        let tables = strs_mirror::lex(doc);
        match (emitted, tables) {
            (Ok(a), Ok(b)) => assert_eq!(a, b, "tokens on {doc:?}"),
            (Err(e1), Err(e2)) => assert_eq!(e1, e2, "errors on {doc:?}"),
            (a, b) => panic!("verdict on {doc:?}: {a:?} vs {b:?}"),
        }
    }
}


#[cfg(test)]
mod delimited_props {
    use super::strs;
    use super::strs_mirror;
    use proptest::collection;
    use proptest::prelude::*;

    /// One string-body piece, with an escape-density knob.
    fn piece(dense: bool) -> impl Strategy<Value = String> {
        prop_oneof![
            4 => "[a-z]{1,4}".prop_map(|s| s),
            2 => Just(" ".to_string()),
            1 => Just("é".to_string()),
            if dense { 6 } else { 1 } => prop_oneof![
                Just("\\\\".to_string()),
                Just("\\\"".to_string()),
                Just("\\n".to_string()),
                Just("\\u0041".to_string()),
                Just("\\uD83D".to_string()),
            ],
            if dense { 2 } else { 1 } => prop_oneof![
                Just("\\q".to_string()),
                Just("\\u00".to_string()),
                Just("\\uZZZZ".to_string()),
            ],
        ]
    }

    fn document(dense: bool) -> impl Strategy<Value = String> {
        (0..6, collection::vec(piece(dense), 0..12)).prop_map(move |(idents, parts)| {
            let mut doc = String::new();
            for _ in 0..idents {
                doc.push_str("abc ");
            }
            doc.push('"');
            doc.extend(parts);
            doc.push('"');
            doc
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(400))]

        #[test]
        fn emitted_agrees_sparse(doc in document(false)) {
            check(&doc)?;
        }

        #[test]
        fn emitted_agrees_dense(doc in document(true)) {
            check(&doc)?;
        }
    }

    fn check(doc: &str) -> proptest::test_runner::TestCaseResult {
        let emitted = strs::lex(doc).map(|v| {
            v.spans
                    .iter()
                    .zip(&v.kinds)
                    .map(|(&(start, end), &k)| (k as usize, start as usize..end as usize))
                    .collect::<Vec<_>>()
        });
        let tables = strs_mirror::lex(doc);
        proptest::prop_assert_eq!(emitted, tables, "divergence");
        Ok(())
    }
}

// ---------------------------------------------------------------------
// The Staged template: numbers, emitted vs tables.

parso::lexer! {
    Nums {
        ws    = [' '];
        Num   = '-'? ('0' | ['1'..='9'] ['0'..='9']*) ('.' ['0'..='9']+)? (('e' | 'E') ('+' | '-')? ['0'..='9']+)?;
        Ident = ['a'..='z']+;
        Comma = ',';
    }
}

mod nums_mirror {
    use parso::lex::{LexError, Lexer};
    use parso_core::re::Re;

    fn num() -> Re<char> {
        let d = Re::set('0'..='9');
        let int = Re::sym('0').union(Re::set('1'..='9').concat(d.clone().star()));
        let frac = Re::sym('.').concat(d.clone().plus()).opt();
        let exp = Re::set(['e', 'E'])
            .concat(Re::set(['+', '-']).opt())
            .concat(d.plus())
            .opt();
        Re::sym('-').opt().concat(int).concat(frac).concat(exp)
    }

    pub fn lex(input: &str) -> Result<Vec<(usize, std::ops::Range<usize>)>, LexError> {
        let lexer = Lexer::new(
            ' ',
            Re::set([' ']),
            vec![num(), Re::set('a'..='z').plus(), Re::sym(',')],
        )
        .unwrap();
        let bytes = parso::ir::LexIr::of_text(&lexer).ok().unwrap();
        crate::by_ir(&bytes, input).map(|spans| {
            spans
                .into_iter()
                .map(|s| (s.kind, s.start..s.start + s.len))
                .collect()
        })
    }
}

#[test]
fn nums_corpus_agrees() {
    let corpus = [
        "0", "1", "123", "-0", "-17", "3.25", "-2.5e10", "1e-3", "0.1", "1E+3",
        "007", "0 0 7", "1.", "1e", "1e+", "-.", ".5", "1.e3", "-", "--", "1-2",
        "0.", "00.1", "1e00", "123abc", "a1", "abc", ",", "1, 2, 3", "- 1",
        "1.2.3", "1e2e3", "9", "e3", "+1", "", " ", "@", "1a2b",
    ];
    for doc in corpus {
        let emitted = nums::lex(doc).map(|v| {
            v.spans
                    .iter()
                    .zip(&v.kinds)
                    .map(|(&(start, end), &k)| (k as usize, start as usize..end as usize))
                    .collect::<Vec<_>>()
        });
        let tables = nums_mirror::lex(doc);
        match (emitted, tables) {
            (Ok(a), Ok(b)) => assert_eq!(a, b, "tokens on {doc:?}"),
            (Err(e1), Err(e2)) => assert_eq!(e1, e2, "errors on {doc:?}"),
            (a, b) => panic!("verdict on {doc:?}: {a:?} vs {b:?}"),
        }
    }
}


#[cfg(test)]
mod staged_props {
    use super::nums;
    use super::nums_mirror;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(800))]

        /// Numeric soup: digits, signs, dots, exponents, letters — the
        /// trial-commit and first-digit machinery gets every shape.
        #[test]
        fn emitted_agrees_on_numeric_soup(
            input in proptest::collection::vec(
                prop_oneof![
                    Just('0'), Just('1'), Just('9'), Just('-'), Just('.'),
                    Just('e'), Just('E'), Just('+'), Just('a'), Just(' '),
                    Just(','),
                ], 0..48)
        ) {
            let doc: String = input.into_iter().collect();
            let emitted = nums::lex(&doc).map(|v| {
                v.spans
                        .iter()
                        .zip(&v.kinds)
                        .map(|(&(start, end), &k)| (k as usize, start as usize..end as usize))
                        .collect::<Vec<_>>()
            });
            let tables = nums_mirror::lex(&doc);
            prop_assert_eq!(
                emitted,
                tables,
                "divergence on {:?}",
                doc
            );
        }
    }
}

parso::lexer! {
    Data {
        ws     = [' ' '\t' '\n' '\r'];
        Str    = '"' ( [^'"' '\\'] | '\\' ['"' '\\' '/' 'b' 'f' 'n' 'r' 't'] | '\\' 'u' ['0'..='9' 'a'..='f' 'A'..='F'] ['0'..='9' 'a'..='f' 'A'..='F'] ['0'..='9' 'a'..='f' 'A'..='F'] ['0'..='9' 'a'..='f' 'A'..='F'] )* '"';
        Num    = '-'? ('0' | ['1'..='9'] ['0'..='9']*) ('.' ['0'..='9']+)? (('e' | 'E') ('+' | '-')? ['0'..='9']+)?;
        Ident  = ['A'..='Z'] ['A'..='Z' '0'..='9']*;
        LBrace = "{";
        RBrace = "}";
        Comma  = ",";
        True   = "true";
        Null   = "null";
    }
}

#[test]
fn structural_scan_matches_lex() {
    // A grammar using every structural arm — delimited, staged, run,
    // literals — with pairwise-disjoint first bytes. The emitted
    // structural pass must agree with the emitted `lex` exactly:
    // spans, kinds, verdicts and error offsets.

    let docs = [
        "0", "-17", "3.25", "-2.5e10", "1e-3", "1E+3", "1e00",
        r#""\"q\"""#,
        r#""A\u00e9""#,
        r#""\u00e9\u4e2d""#,
        "\u{e9}\u{4e2d} \u{1f600}",
        r#""\ud83d\ude00""#,
        r#"{ "k" : 1 , "j" : [ true , null ] }"#,
        "ABC A12",
        "12ABC 0.5e3 -7",
        r#""a\qb""#,
    ];
    let traps = [
        "1e", "1e+", "1.", "0.5e", "01", "0x1", "-", "- 1", "1e5x",
        "1.x", "tru", "truu", "nul", "t", "fals", r#""abc"#,
        r#""abc\"#, r#"""#, r#""a\qb""#, "{ } extra", "@", "AB@",
        "{}@",
    ];
    for doc in docs.iter().chain(traps.iter()) {
        match (data::structural(doc), data::lex(doc)) {
            (Ok(a), Ok(b)) => {
                assert_eq!(a.spans, b.spans, "spans on {doc:?}");
                assert_eq!(a.kinds, b.kinds, "kinds on {doc:?}");
            }
            (Err(e1), Err(e2)) => {
                assert_eq!(e1, e2, "error offset on {doc:?}");
            }
            (a, b) => panic!("verdict divergence on {doc:?}: {a:?} vs {b:?}"),
        }
    }
}

// ---------------------------------------------------------------------
// Rung (b): the compiled pull form — `next_token` walks the SAME plan
// `lex` walks (dispatch, group arms, fallback), one token at a time.
// Differential: tokens, verdicts, and FULL LexError equality (offset +
// expected set + found byte) against the batch emission — the pull
// form carries the batch's error guarantee by construction, and this
// is what pins that.

use parso::lex::LexError;

fn pull_walk(
    doc: &str,
    pull: fn(&[u8], &mut usize) -> Result<Option<(u8, usize, usize)>, LexError>,
) -> Result<Vec<(usize, std::ops::Range<usize>)>, LexError> {
    let bytes = doc.as_bytes();
    let mut out = Vec::new();
    let mut pos = 0usize;
    loop {
        match pull(bytes, &mut pos) {
            Ok(Some((k, s, l))) => out.push((k as usize, s..s + l)),
            Ok(None) => return Ok(out),
            Err(e) => return Err(e),
        }
    }
}

fn pull_matches_lex(
    docs: &[&str],
    lex: impl Fn(&str) -> Result<Vec<(usize, std::ops::Range<usize>)>, LexError>,
    pull: fn(&[u8], &mut usize) -> Result<Option<(u8, usize, usize)>, LexError>,
) {
    for doc in docs {
        let pulled = pull_walk(doc, pull);
        match (lex(doc), pulled) {
            (Ok(a), Ok(b)) => assert_eq!(a, b, "tokens on {doc:?}"),
            (Err(e1), Err(e2)) => {
                assert_eq!(e1, e2, "error on {doc:?}");
            }
            (a, b) => panic!("verdict divergence on {doc:?}: {a:?} vs {b:?}"),
        }
    }
}

#[test]
fn pull_matches_lex_kind() {
    let docs = [
        "let", "in", "letx", "inlet", "x1", "_a", "Z_9", "42", "0", "007", "==", "=",
        "===", "\"\"", "\"a b\"", "\"a\\\"b\"", "\"unterminated", "let in", "a=b==c",
        "  \n\t let x_1 == 42", "l", "i", "n", "le", "inn", "letter", "innn",
        "let==in= x", "\"\"\"\"", "\\\\", "@", "a @", "@@", "é", "aé", "éa",
        "", " ", "\t\n", "================",
    ];
    pull_matches_lex(
        &docs,
        |doc| {
            kind::lex(doc).map(|v| {
                v.spans
                    .iter()
                    .zip(&v.kinds)
                    .map(|(&(start, end), &k)| (k as usize, start as usize..end as usize))
                    .collect::<Vec<_>>()
            })
        },
        kind::next_token,
    );
}

#[test]
fn pull_matches_lex_strs() {
    let docs = [
        r#""""#, r#""abc""#, r#""a b""#, r#""a\nb""#, r#""a\\b""#,
        r#""\/""#, r#""A""#, r#""😀""#, r#""\u00g4""#, r#""\u004""#,
        r#""\qb""#, r#""unterminated"#, r#""abc\"#, "\"é中😀\"",
        "a b", r#" "a" "b" "#, r#""a"a"#, "@", "\"",
    ];
    pull_matches_lex(
        &docs,
        |doc| {
            strs::lex(doc).map(|v| {
                v.spans
                        .iter()
                        .zip(&v.kinds)
                        .map(|(&(start, end), &k)| (k as usize, start as usize..end as usize))
                        .collect::<Vec<_>>()
            })
        },
        strs::next_token,
    );
}

#[test]
fn pull_matches_lex_nums() {
    let docs = [
        "0", "1", "123", "-0", "-17", "3.25", "-2.5e10", "1e-3", "0.1", "1E+3",
        "007", "0 0 7", "1.", "1e", "1e+", "-.", ".5", "1.e3", "-", "--", "1-2",
        "0.", "00.1", "1e00", "123abc", "a1", "abc", ",", "1, 2, 3", "- 1",
        "1.2.3", "1e2e3", "9", "e3", "+1", "", " ", "@", "1a2b",
    ];
    pull_matches_lex(
        &docs,
        |doc| {
            nums::lex(doc).map(|v| {
                v.spans
                        .iter()
                        .zip(&v.kinds)
                        .map(|(&(start, end), &k)| (k as usize, start as usize..end as usize))
                        .collect::<Vec<_>>()
            })
        },
        nums::next_token,
    );
}

#[test]
fn pull_matches_lex_data() {
    let docs = [
        "0", "-17", "3.25", "-2.5e10", "1e-3", "1E+3", "1e00",
        r#""\"q\"""#,
        r#""Aé""#,
        r#""é中""#,
        "\u{e9}\u{4e2d} \u{1f600}",
        r#""😀""#,
        r#"{ "k" : 1 , "j" : [ true , null ] }"#,
        "ABC A12",
        "12ABC 0.5e3 -7",
        r#""a\qb""#,
        "1e", "1e+", "1.", "0.5e", "01", "0x1", "-", "- 1", "1e5x",
        "1.x", "tru", "truu", "nul", "t", "fals", r#""abc"#,
        r#""abc\"#, r#"""#, r#""a\qb""#, "{ } extra", "@", "AB@",
        "{}@",
    ];
    pull_matches_lex(
        &docs,
        |doc| {
            data::lex(doc).map(|v| {
                v.spans
                        .iter()
                        .zip(&v.kinds)
                        .map(|(&(start, end), &k)| (k as usize, start as usize..end as usize))
                        .collect::<Vec<_>>()
            })
        },
        data::next_token,
    );
}


// The tier-2 grammar: eight ~600-byte literals with distinct first
// bytes blow the merged-state cap (~4800 > 4096), so the fallback is
// the lexer's `IR`, an automaton a token, in BOTH tails — the only
// grammar in the tree whose pull path exercises `next_span_at` (and
// whose literals exercise the compiled group arms beside it). Num is
// staged, so its successes go through the IR too, not just its errors.
parso::lexer! {
    Big {
        ws    = [' '];
        A = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        B = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        C = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
        D = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
        E = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
        F = "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff";
        G = "ggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggggg";
        H = "hhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhhh";
        Num  = '-'? ('0' | ['1'..='9'] ['0'..='9']*) ('.' ['0'..='9']+)? (('e' | 'E') ('+' | '-')? ['0'..='9']+)?;
        Ident = ['m'..='z']+;
    }
}

#[test]
fn pull_matches_lex_big() {
    let a600 = "a".repeat(600);
    let b600 = "b".repeat(600);
    let mut a599 = a600.clone();
    a599.pop();
    let mut docs: Vec<String> = vec![
        String::new(), " ".into(), "@".into(), "0".into(),
        "-1.5e10".into(), "1.".into(), "01".into(), "mmmm".into(),
        "m".into(), "z z".into(), "9".into(), "1 2 3".into(),
        "i".into(),
    ];
    docs.push(a600.clone());
    docs.push(a599);
    docs.push(b600.clone());
    // Longest-wins: the literal then an identifier and a number.
    docs.push(format!("{a600} m2 42"));
    let docs: Vec<&str> = docs.iter().map(|s| s.as_str()).collect();
    pull_matches_lex(
        &docs,
        |doc| {
            big::lex(doc).map(|v| {
                v.spans
                        .iter()
                        .zip(&v.kinds)
                        .map(|(&(start, end), &k)| (k as usize, start as usize..end as usize))
                        .collect::<Vec<_>>()
            })
        },
        big::next_token,
    );
}


#[cfg(test)]
mod pull_props {
    use super::{kind, pull_walk};
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(500))]

        /// Random byte soup: the compiled pull form and the batch
        /// emission agree exactly — tokens, verdicts, full errors.
        #[test]
        fn pull_agrees_with_lex(
            input in proptest::collection::vec(
                prop_oneof![
                    Just('a'), Just('l'), Just('e'), Just('t'), Just('i'), Just('n'),
                    Just('x'), Just('Z'), Just('_'), Just('0'), Just('9'),
                    Just('='), Just('"'), Just('\\'), Just(' '), Just('\n'), Just('\t'),
                    Just('é'),
                ], 0..32)
        ) {
            let doc: String = input.into_iter().collect();
            let lex = kind::lex(&doc).map(|v| {
                v.spans
                    .iter()
                    .zip(&v.kinds)
                    .map(|(&(start, end), &k)| (k as usize, start as usize..end as usize))
                    .collect::<Vec<_>>()
            });
            prop_assert_eq!(lex, pull_walk(&doc, kind::next_token), "divergence on {:?}", doc);
        }
    }
}

#[test]
fn expected_sets_are_exact() {
    // The baked sets carry real content: pinned by structure on the
    // traps that exercise every failing site kind.
    use parso::lex::Expected;

    let bytes = |e: &parso::lex::LexError| match &e.expected {
        Expected::Bytes(s) => *s,
        Expected::Unknown => panic!("emitted errors must carry sets"),
    };

    // Wildcard: expected = every token start byte, found the byte.
    let e = data::lex("@").unwrap_err();
    assert_eq!(e.found, Some(b'@'));
    let s = bytes(&e);
    assert!(s.contains(b'"') && s.contains(b't') && s.contains(b'{'));
    assert!(!s.contains(b'@') && !s.contains(b' '));

    // Literal mismatch mid-keyword: expected the next byte only.
    let e = data::lex("tru").unwrap_err();
    assert_eq!((e.found, bytes(&e).contains(b'u'), bytes(&e).contains(b'e')), (None, false, true));

    // Delimited escape failure: the escape continuations, found `q`.
    let e = data::lex(r#""a\qb""#).unwrap_err();
    assert_eq!(e.found, Some(b'q'));
    let s = bytes(&e);
    for b in [b'"', b'\\', b'/', b'b', b'f', b'n', b'r', b't', b'u'] {
        assert!(s.contains(b), "escape set must contain {}", b as char);
    }

    // Delimited EOF: body continues on every ASCII byte and lead.
    let e = data::lex(r#""abc"#).unwrap_err();
    assert_eq!(e.found, None);
    let s = bytes(&e);
    assert!(s.contains(b'x') && s.contains(b'"') && s.contains(b'\\'));
    assert!(!s.contains(0x80) && s.contains(0xc2) && s.contains(0xf4));

    // Staged FirstDigit: digits after a bare minus.
    let e = data::lex("-").unwrap_err();
    assert_eq!(e.found, None);
    let s = bytes(&e);
    assert!(s.contains(b'0') && s.contains(b'9') && !s.contains(b'-'));

    // A hex-run grammar pins the Stage::Run failure site.
    parso::lexer! {
        Hexes {
            ws  = [' '];
            Hex = '#' ['0'..='9' 'a'..='f']+;
            Ident = ['g'..='z']+;
        }
    }
    let e = hexes::lex("#g").unwrap_err();
    assert_eq!(e.found, Some(b'g'));
    let s = bytes(&e);
    assert!(s.contains(b'0') && s.contains(b'9') && s.contains(b'a') && s.contains(b'f'));
    assert!(!s.contains(b'g') && !s.contains(b'#'));
    let e = hexes::lex("#").unwrap_err();
    assert_eq!(e.found, None);
    assert!(bytes(&e).contains(b'0'));
    // The structural pass agrees on these too.
    assert_eq!(hexes::structural("#g").unwrap_err(), hexes::lex("#g").unwrap_err());
    assert_eq!(hexes::structural("#").unwrap_err(), hexes::lex("#").unwrap_err());
}

#[test]
fn sql_quote_escapes_agree_across_paths() {
    // The R1 trap: esc0 == close0 (SQL `''`). Whatever paths the shape
    // machinery picks, every consumer of the input must produce the
    // identical error — engine, emitted lex, emitted structural.
    parso::lexer! {
        Sql {
            ws    = [' '];
            Str   = "'" ( "''" | [^'\''] )* "'";
            Ident = ['a'..='z']+;
        }
    }
    use parso::lex::Lexer;
    use parso_core::re::Re;
    let s = |k: &str| Re::string(k.chars());
    let body = Re::not_set(['\'']);
    let string = Re::sym('\'')
        .concat(s("''").union(body).star())
        .concat(Re::sym('\''));
    let engine = parso::ir::LexIr::of_text(&Lexer::new(' ', Re::set([' ']), vec![string, Re::set('a'..='z').plus()]).unwrap()).unwrap();
    let docs = [
        "''", "'a'", "'a''b'", "'''", "''''", "'abc", "'ab'", "a", "'a' 'b'",
        "'", "'x''", "a b", "''a", "g",
    ];
    for doc in docs {
        let a = by_ir(&engine, doc);
        let b = sql::lex(doc);
        let c = sql::structural(doc);
        match (&a, &b) {
            (Ok(x), Ok(y)) => {
                assert_eq!(x.len(), y.spans.len(), "verdict on {doc:?}")
            }
            (Err(e1), Err(e2)) => assert_eq!(e1, e2, "lex vs engine on {doc:?}"),
            (x, y) => panic!("verdict divergence on {doc:?}: {x:?} vs {y:?}"),
        }
        match (&b, &c) {
            (Ok(x), Ok(y)) => {
                assert_eq!(x.spans.len(), y.spans.len(), "count on {doc:?}")
            }
            (Err(e1), Err(e2)) => {
                assert_eq!(e1, e2, "lex vs structural on {doc:?}")
            }
            (x, y) => panic!("verdict divergence on {doc:?}: {x:?} vs {y:?}"),
        }
    }
}
