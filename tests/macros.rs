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
// The emitted lexer against the IR of its rules, built while the test
// runs; its pull form (`next_token`, the same plan one token at a time)
// and its structural pass against its `lex`. Tokens, verdicts, and the
// whole error: offset, expected set and found byte.

/// The rules of `Kind` written by hand: the one check that the DSL
/// lowers to the regexes it should. The other lexers are held to the
/// IR of `lexer()`, the rules the macro read.
mod core_mirror {
    use parso::lex::Lexer;
    use parso_core::re::Re;

    pub fn build() -> Lexer<char> {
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
        Lexer::new(' ', Re::set([' ', '\n', '\t']), regexes).unwrap()
    }
}

#[test]
fn emitted_lexer_equals_the_mirror() {
    let (emitted, mirror) = (kind::lexer(), core_mirror::build());
    // `Re: PartialEq` — rule for rule, order for order
    assert_eq!(emitted.regexes(), mirror.regexes());
    assert_eq!(emitted.whitespace(), mirror.whitespace());
}

// ---------------------------------------------------------------------
// The named kind ABI (the scanner↔parser bridge): the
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

use parso::ir::LexIr;
use parso::lex::LexError;
use std::ops::Range;
use std::sync::LazyLock;

type Tokens = Result<Vec<(usize, Range<usize>)>, LexError>;

/// The kinds and ranges of an emitted `lex` or `structural`.
macro_rules! tokens {
    ($lexed:expr) => {
        $lexed.map(|s| s.spans.iter().zip(&s.kinds).map(|(&(a, b), &k)| (k as usize, a as usize..b as usize)).collect::<Vec<_>>())
    };
}

/// A lexer of one mode by its IR, its refusal the one such a lexer gives.
fn by_ir(ir: &LexIr, input: &str) -> Tokens {
    match ir.spans(input) {
        Ok(spans) => Ok(spans.into_iter().map(|s| (s.kind, s.start..s.start + s.len)).collect()),
        Err(parso::modes::ModedLexError::Stuck(e)) => Err(e),
        Err(e) => panic!("{e}"),
    }
}

fn pull_walk(doc: &str, pull: fn(&[u8], &mut usize, &mut parso::ir::Failed) -> Result<Option<(u8, usize, usize)>, LexError>) -> Tokens {
    let (bytes, mut out, mut pos, mut failed) = (doc.as_bytes(), Vec::new(), 0usize, Default::default());
    while let Some((k, s, l)) = pull(bytes, &mut pos, &mut failed)? {
        out.push((k as usize, s..s + l));
    }
    Ok(out)
}

/// `$lexer` on `$doc`: its `lex` is the IR's, and its `next_token` and
/// `structural` are its `lex`.
macro_rules! agrees {
    ($lexer:ident, $ir:expr, $doc:expr) => {{
        let doc: &str = $doc;
        let lexed = tokens!($lexer::lex(doc));
        assert_eq!(lexed, by_ir($ir, doc), "lex against the IR on {doc:?}");
        assert_eq!(lexed, pull_walk(doc, $lexer::next_token), "next_token on {doc:?}");
        assert_eq!(lexed, tokens!($lexer::structural(doc)), "structural on {doc:?}");
    }};
}

fn ir_of(lexer: parso::lex::Lexer<char>) -> LexIr {
    LexIr::of_text(&lexer).unwrap()
}

static KIND: LazyLock<LexIr> = LazyLock::new(|| ir_of(core_mirror::build()));
static STRS: LazyLock<LexIr> = LazyLock::new(|| ir_of(strs::lexer()));
static NUMS: LazyLock<LexIr> = LazyLock::new(|| ir_of(nums::lexer()));
static DATA: LazyLock<LexIr> = LazyLock::new(|| ir_of(data::lexer()));
static APART: LazyLock<LexIr> = LazyLock::new(|| ir_of(apart::lexer()));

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
// Each part of the plan a lexer of its own: strings with escapes (the
// delimited template), numbers (staged), every structural arm with
// pairwise-disjoint first bytes, and one past the cap of states.

parso::lexer! {
    Strs {
        ws    = [' '];
        Ident = ['a'..='z']+;
        Str   = '"' ( [^'"' '\\'] | '\\' ['"' '\\' '/' 'b' 'f' 'n' 'r' 't'] | '\\' 'u' ['0'..='9' 'a'..='f' 'A'..='F'] ['0'..='9' 'a'..='f' 'A'..='F'] ['0'..='9' 'a'..='f' 'A'..='F'] ['0'..='9' 'a'..='f' 'A'..='F'] )* '"';
    }
}

parso::lexer! {
    Nums {
        ws    = [' '];
        Num   = '-'? ('0' | ['1'..='9'] ['0'..='9']*) ('.' ['0'..='9']+)? (('e' | 'E') ('+' | '-')? ['0'..='9']+)?;
        Ident = ['a'..='z']+;
        Comma = ',';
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

// A lexer the emitted code cannot print: its tokens are small, but
// merged they count `a`s modulo 5, 7, 11 and 13, 5005 states, past the
// cap, so its IR keeps an automaton a token and the emitted `lex` and
// `next_token` are the IR's `next_span` and `next_span_at`.
parso::lexer! {
    Apart {
        ws = [' '];
        Five = ("aaaaa")+ "v";
        Seven = ("aaaaaaa")+ "w";
        Eleven = ("aaaaaaaaaaa")+ "x";
        Thirteen = ("aaaaaaaaaaaaa")+ "y";
        Num = ['0'..='9']+;
    }
}
#[test]
fn written_documents_agree() {
    for doc in [
        "let", "in", "letx", "inlet", "x1", "_a", "Z_9", "42", "0", "007", "==", "=",
        "===", "\"\"", "\"a b\"", "\"a\\\"b\"", "\"unterminated", "let in", "a=b==c",
        "  \n\t let x_1 == 42", "l", "i", "n", "le", "inn", "letter", "innn",
        "let==in= x", "\"\"\"\"", "\\\\", "@", "a @", "@@", "é", "aé", "éa",
        "", " ", "\t\n", "================",
    ] {
        agrees!(kind, &KIND, doc);
    }
    for doc in [
        r#""""#, r#""abc""#, r#""a b""#, r#""a\nb""#, r#""a\\b""#,
        r#""\/""#, r#""A""#, r#""😀""#, r#""\u00g4""#, r#""\u004""#,
        r#""\qb""#, r#""unterminated"#, r#""abc\"#, "\"é中😀\"",
        "a b", r#" "a" "b" "#, r#""a"a"#, "@", "\"",
    ] {
        agrees!(strs, &STRS, doc);
    }
    for doc in [
        "0", "1", "123", "-0", "-17", "3.25", "-2.5e10", "1e-3", "0.1", "1E+3",
        "007", "0 0 7", "1.", "1e", "1e+", "-.", ".5", "1.e3", "-", "--", "1-2",
        "0.", "00.1", "1e00", "123abc", "a1", "abc", ",", "1, 2, 3", "- 1",
        "1.2.3", "1e2e3", "9", "e3", "+1", "", " ", "@", "1a2b",
    ] {
        agrees!(nums, &NUMS, doc);
    }
    for doc in [
        "0", "-17", "3.25", "-2.5e10", "1e-3", "1E+3", "1e00",
        r#""\"q\"""#, r#""A\u00e9""#, r#""\u00e9\u4e2d""#, "\u{e9}\u{4e2d} \u{1f600}", r#""\ud83d\ude00""#, r#""Aé""#, r#""é中""#, r#""😀""#,
        r#"{ "k" : 1 , "j" : [ true , null ] }"#, "ABC A12", "12ABC 0.5e3 -7", r#""a\qb""#,
        "1e", "1e+", "1.", "0.5e", "01", "0x1", "-", "- 1", "1e5x",
        "1.x", "tru", "truu", "nul", "t", "fals", r#""abc"#,
        r#""abc\"#, r#"""#, "{ } extra", "@", "AB@", "{}@",
    ] {
        agrees!(data, &DATA, doc);
    }
    assert!(matches!(apart::IR.mode(0).tables(), parso::ir::Tables::Apart(all) if all.len() == 5));
    let a = |n: usize| "a".repeat(n);
    for doc in [
        String::new(), " ".into(), "\u{3000}".into(), "@".into(), "12".into(), "1 2 3".into(),
        format!("{}v", a(5)), format!("{}v", a(10)), format!("{}w", a(7)), format!("{}x 7", a(22)),
        format!("{}y {}v", a(13), a(5)), format!("{}v", a(7)), a(5), format!("{}y", a(65)),
        format!("{}z", a(5)), format!("{}y 9", a(65)),
    ] {
        agrees!(apart, &APART, &doc);
    }
    assert_eq!(apart::lex(&format!("{}y 9", a(65))).unwrap().kinds, [3, 4]);
    for doc in ["", " ", "\u{3000}", "a\u{3000}b", " a \u{3000} bc\u{3000}", "a\u{3001}", "\u{3000}\u{3000}é"] {
        agrees!(wide, &WIDE, doc);
        assert_eq!(by_ir(&WIDE, doc).map_err(|e| e.offset), ahead_walk(wide::ahead(doc)), "ahead on {doc:?}");
    }
}

// Whitespace that is no set of bytes: `lex` passes it by the IR, and
// so must the pull and the lookahead.
parso::lexer! {
    Wide {
        ws = [' ' '\u{3000}'];
        Word = ['a'..='z']+;
    }
}
static WIDE: LazyLock<LexIr> = LazyLock::new(|| ir_of(wide::lexer()));

fn ahead_walk(mut ahead: wide::Ahead<'_>) -> Result<Vec<(usize, Range<usize>)>, usize> {
    use parso::read::Lookahead;
    let mut out = Vec::new();
    while ahead.kind() != 255 {
        let token = ahead.token();
        let start = wide::Ahead::start_of(token);
        out.push((ahead.kind() as usize, start..start + ahead.text(token).len()));
        ahead.bump();
    }
    match ahead.failure() {
        Some(_) => Err(ahead.pos()),
        None => Ok(out),
    }
}

mod props {
    use super::*;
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
        #![proptest_config(ProptestConfig::with_cases(800))]

        /// Soup over the bytes `Kind`'s tokens turn on.
        #[test]
        fn kind_agrees_on_soup(
            input in collection::vec(
                prop_oneof![
                    Just('a'), Just('l'), Just('e'), Just('t'), Just('i'), Just('n'),
                    Just('x'), Just('Z'), Just('_'), Just('0'), Just('9'),
                    Just('='), Just('"'), Just('\\'), Just(' '), Just('\n'), Just('\t'),
                    Just('é'),
                ], 0..32)
        ) {
            agrees!(kind, &KIND, &input.into_iter().collect::<String>());
        }

        /// Strings, now and then thick with escapes good and bad.
        #[test]
        fn strs_agree(doc in prop_oneof![document(false), document(true)]) {
            agrees!(strs, &STRS, &doc);
        }

        /// Numeric soup: digits, signs, dots, exponents, letters — the
        /// trial-commit and first-digit machinery gets every shape.
        #[test]
        fn nums_agree_on_numeric_soup(
            input in collection::vec(
                prop_oneof![
                    Just('0'), Just('1'), Just('9'), Just('-'), Just('.'),
                    Just('e'), Just('E'), Just('+'), Just('a'), Just(' '),
                    Just(','),
                ], 0..48)
        ) {
            agrees!(nums, &NUMS, &input.into_iter().collect::<String>());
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
    // The escape is the closing quote doubled (SQL `''`). Whatever paths the shape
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

lexer! {
    Paths {
        ws = [' '];
        Name = ['a'..='z']+;
        Dot = ".";
        Path = ['a'..='z' '.']+ '/';
    }
}

// ---------------------------------------------------------------------
// `lang;`: the language a description reads, emitted as `LANG` — the
// byte DFA a const holds, for the check that walks two of them. Held
// here against what the descriptions say: a stamp and an IPv4 address
// are told apart by what they read, in a const; a recursive grammar's
// language is the regular superset of what it reads; a lexer's is the
// texts it scans.

use parso::format::lang::{Lang, Verdict, shared};

parso::parser! {
    stamp {
        ws    = [' '];
        Num   = ['0'..='9'];
        Minus = "-";
        T     = "T";
        Colon = ":";
        Z     = "Z";
        lang;
        start stamp;
        rule stamp {
            Num Num Num Num Minus Num Num Minus Num Num
            T Num Num Colon Num Num Colon Num Num Z = "stamp",
        }
    }
}

parso::parser! {
    v4 {
        ws  = [' '];
        Num = ['0'..='9']+;
        Dot = ".";
        lang;
        start v4;
        rule v4 {
            a: Num Dot b: Num Dot c: Num Dot d: Num = "v4",
        }
    }
}

// A grammar that is recursive: its language is context-free, and what
// `lang;` says of it is the star of its tokens — a superset, `exact`
// false.
parso::parser! {
    list {
        ws    = [' '];
        Num   = ['0'..='9']+;
        Comma = ",";
        lang;
        start list;
        rule list {
            Num = "one",
            list Comma Num = "more",
        }
    }
}

// The walk of two languages runs in const evaluation, as a check a
// derive spells: a stamp and an IPv4 address are told apart by what
// they read.
const _: () = match shared(&stamp::LANG, &v4::LANG) {
    Verdict::Disjoint => (),
    Verdict::Shared(_) => panic!("a stamp and an IPv4 address share a text"),
    Verdict::TooLarge => panic!("a stamp and an IPv4 address are too large to compare"),
};

// The exact language of a parser that is not recursive: the texts it
// reads, the whitespace allowed around them and between its tokens.
const _: () = assert!(stamp::LANG.has("2026-11-22T10:00:00Z"));

#[test]
fn lang_of_a_parser_holds_what_it_reads() {
    // The exact concatenation, with the gaps: leading and trailing
    // whitespace, and any between two tokens.
    assert!(stamp::LANG.exact);
    assert!(stamp::LANG.has("2026-11-22T10:00:00Z"));
    assert!(stamp::LANG.has(" 2026-11-22T10:00:00Z "));
    assert!(stamp::LANG.has("2026- 11-22T10: 00:00Z"));
    assert!(!stamp::LANG.has("2026-11-22T10:00:00"));
    assert!(!stamp::LANG.has("0000-00-00"));
    assert!(!stamp::LANG.has(""));
    assert!(v4::LANG.exact);
    assert!(v4::LANG.has("127.0.0.1"));
    assert!(v4::LANG.has(" 1.2.3.4 "));
    assert!(!v4::LANG.has("1.2.3"));
    // A recursive grammar: the star of its tokens, no more exact.
    assert!(!list::LANG.exact);
    assert!(list::LANG.has("1, 2, 3"));
    assert!(list::LANG.has(""));
    assert!(!list::LANG.has("1;"));
    // And the two are told apart, as the const above holds too.
    assert!(matches!(shared(&stamp::LANG, &v4::LANG), Verdict::Disjoint));
    // The shortest text two languages share, against what any text is:
    // an IPv4 address of one digit each.
    match shared(&Lang::ANY, &v4::LANG) {
        Verdict::Shared(w) => assert_eq!(&w.bytes[..w.len as usize], b"0.0.0.0"),
        _ => panic!("an IPv4 address is a text"),
    }
    // The LANG the macros emit is the Lang of the format runtime.
    let _: &Lang = &stamp::LANG;
}

// A lexer's language: the texts it scans, its tokens and its
// whitespace in any order — exactly, a lexer of one mode scanning any
// such text whole.
parso::lexer! {
    Words {
        ws   = [' '];
        Word = ['a'..='z']+;
        Semi = ";";
        lang;
    }
}

#[test]
fn lang_of_a_lexer_is_what_it_scans() {
    assert!(words::LANG.exact);
    assert!(words::LANG.has(""));
    assert!(words::LANG.has("abc"));
    assert!(words::LANG.has("abc ; def"));
    assert!(words::LANG.has("abc;def;"));
    assert!(!words::LANG.has("1"));
    // The texts the lexer scans as tokens, the same verdict.
    assert_eq!(words::LANG.has("abc ; def"), words::lex("abc ; def").is_ok());
    assert_eq!(words::LANG.has("abc;def;"), words::lex("abc;def;").is_ok());
    assert_eq!(words::LANG.has("1"), words::lex("1").is_ok());
}

// A lexer of modes: the star of the tokens of every mode is a superset
// of what its mode stack allows, `exact` false.
parso::lexer! {
    Quoted {
        ws    = [' '];
        Word  = ['a'..='z']+;
        Quote = '"' => push text;
        mode text { Chars = ['a'..='z' '0'..='9']+; End = '"' => pop; }
        lang;
    }
}

#[test]
fn lang_of_a_lexer_of_modes_is_a_superset() {
    assert!(!quoted::LANG.exact);
    assert!(quoted::LANG.has("word \"ab\""));
    assert!(quoted::LANG.has(""));
    assert!(!quoted::LANG.has("1;"));
}


/// A token that must end in `/` after names and dots, beside names and a
/// dot: in `a.a.a…` the walk of a path from each name reads to the end
/// and backs up. Each scan gives the tokens the IR built on the call
/// does, learning as it goes where walks lead nowhere, and the walks are
/// as long as the input once: 64,000 names cost about sixteen times
/// what 4,000 do, where each name was a walk to the end.
#[test]
fn a_walk_that_backs_up_far_is_walked_once() {
    let ir = ir_of(paths::lexer());
    for doc in ["a.a.a", "a.a/a.a", "a.b.c/d", "a. a.b/", &"ab.".repeat(40), &format!("{}/", "a.".repeat(40)), &format!("{}a/ a", "a.".repeat(40)), &format!("{}a.{}/", "a.".repeat(40), "b.".repeat(40))] {
        agrees!(paths, &ir, doc);
    }
    let time = |n: usize, scan: &dyn Fn(&str) -> usize| {
        let text = format!("x{}", ".a".repeat(n));
        (0..3)
            .map(|_| {
                let at = std::time::Instant::now();
                assert_eq!(scan(&text), 2 * n + 1);
                at.elapsed()
            })
            .min()
            .unwrap()
    };
    let scans: [(&str, &dyn Fn(&str) -> usize); 2] = [
        ("structural", &|text| paths::structural(text).unwrap().kinds.len()),
        ("next_token", &|text| pull_walk(text, paths::next_token).unwrap().len()),
    ];
    for (name, scan) in scans {
        let (n, sixteen) = (time(4_000, scan), time(64_000, scan));
        assert!(sixteen < n * 48, "{name}: {n:?} for 4,000, {sixteen:?} for 64,000");
    }
}

// ---------------------------------------------------------------------
// The chunked source: `structural_open`'s tokens, depth and errors, a
// bounded chunk at a time into the caller's buffer, which it reuses.

/// The chunk sizes the sources are cut at: around the default's 64 and
/// past it.
const CHUNK_SIZES: [usize; 13] = [1, 2, 3, 7, 31, 32, 63, 64, 65, 127, 128, 200, 1000];

/// `$lexer` on `$doc`, read in chunks of `$size` tokens into one buffer
/// and collected to the end: the tokens of every chunk and the depth the
/// last one ended at — or the error a chunk gave, as `structural_open`
/// gives it with the tokens it had scanned dropped.
macro_rules! chunked {
    ($lexer:ident, $doc:expr, $size:expr) => {{
        let mut src = $lexer::TokenSource::new($doc);
        let mut out = $lexer::Structural { spans: vec![], kinds: vec![] };
        let (mut spans, mut kinds) = (vec![], vec![]);
        loop {
            match src.next_chunk_with_limit(&mut out, $size) {
                Ok($lexer::Chunk::More) => {
                    assert!(!out.spans.is_empty() && out.spans.len() <= $size, "a chunk before the end has one token at least and {} at most", $size);
                    spans.extend_from_slice(&out.spans);
                    kinds.extend_from_slice(&out.kinds);
                }
                Ok($lexer::Chunk::End(depth)) => {
                    assert!(out.spans.len() <= $size);
                    spans.extend_from_slice(&out.spans);
                    kinds.extend_from_slice(&out.kinds);
                    break Ok((spans, kinds, depth));
                }
                Err(e) => break Err(e),
            }
        }
    }};
}

/// `$lexer` on `$doc` in chunks of every size in `$sizes` is
/// `structural_open` on it, tokens, depth and error.
macro_rules! chunks_agree {
    ($lexer:ident, $doc:expr, $sizes:expr) => {{
        let doc: &str = $doc;
        let whole = $lexer::structural_open(doc).map(|(s, depth)| (s.spans, s.kinds, depth));
        for size in $sizes {
            assert_eq!(chunked!($lexer, doc, size), whole, "{} on {doc:?} in chunks of {size}", stringify!($lexer));
        }
    }};
}

/// Every surface's documents, errors among them, at every chunk size; and
/// every size to one past a document's token count, so every place a
/// chunk's bound can fall on does.
#[test]
fn plain_chunks_agree_with_structural_open_at_every_size() {
    for doc in [
        "let", "in", "letx", "inlet", "x1", "_a", "Z_9", "42", "0", "007", "==", "=",
        "===", "\"\"", "\"a b\"", "\"a\\\"b\"", "\"unterminated", "let in", "a=b==c",
        "  \n\t let x_1 == 42", "l", "i", "n", "le", "inn", "letter", "innn",
        "let==in= x", "\"\"\"\"", "\\\\", "@", "a @", "@@", "é", "aé", "éa",
        "", " ", "\t\n", "================",
    ] {
        chunks_agree!(kind, doc, CHUNK_SIZES);
    }
    for doc in ["a bb", "a", "bb", "ab", "", " a b ", "c"] {
        chunks_agree!(other, doc, CHUNK_SIZES);
    }
    for doc in [
        r#""""#, r#""abc""#, r#""a b""#, r#""a\nb""#, r#""a\\b""#,
        r#""\/""#, r#""A""#, r#""😀""#, r#""\u00g4""#, r#""\u004""#,
        r#""\qb""#, r#""unterminated"#, r#""abc\"#, "\"é中😀\"",
        "a b", r#" "a" "b" "#, r#""a"a"#, "@", "\"",
    ] {
        chunks_agree!(strs, doc, CHUNK_SIZES);
    }
    for doc in [
        "0", "1", "123", "-0", "-17", "3.25", "-2.5e10", "1e-3", "0.1", "1E+3",
        "007", "0 0 7", "1.", "1e", "1e+", "-.", ".5", "1.e3", "-", "--", "1-2",
        "0.", "00.1", "1e00", "123abc", "a1", "abc", ",", "1, 2, 3", "- 1",
        "1.2.3", "1e2e3", "9", "e3", "+1", "", " ", "@", "1a2b",
    ] {
        chunks_agree!(nums, doc, CHUNK_SIZES);
    }
    for doc in [
        "0", "-17", "3.25", "-2.5e10", "1e-3", "1E+3", "1e00",
        r#""\"q""#, r#""A\u00e9""#, r#""\u00e9\u4e2d""#, "\u{e9}\u{4e2d} \u{1f600}", r#""\ud83d\ude00""#, r#""Aé""#, r#""é中""#, r#""😀""#,
        r#"{ "k" : 1 , "j" : [ true , null ] }"#, "ABC A12", "12ABC 0.5e3 -7", r#""a\qb""#,
        "1e", "1e+", "1.", "0.5e", "01", "0x1", "-", "- 1", "1e5x",
        "1.x", "tru", "truu", "nul", "t", "fals", r#""abc"#,
        r#""abc\"#, r#"""#, "{ } extra", "@", "AB@", "{}@",
    ] {
        chunks_agree!(data, doc, CHUNK_SIZES);
    }
    let a = |n: usize| "a".repeat(n);
    for doc in [
        String::new(), " ".into(), "\u{3000}".into(), "@".into(), "12".into(), "1 2 3".into(),
        format!("{}v", a(5)), format!("{}v", a(10)), format!("{}w", a(7)), format!("{}x 7", a(22)),
        format!("{}y {}v", a(13), a(5)), format!("{}v", a(7)), a(5), format!("{}y", a(65)),
        format!("{}z", a(5)), format!("{}y 9", a(65)),
    ] {
        chunks_agree!(apart, &doc, CHUNK_SIZES);
    }
    for doc in ["", " ", "\u{3000}", "a\u{3000}b", " a \u{3000} bc\u{3000}", "a\u{3001}", "\u{3000}\u{3000}é"] {
        chunks_agree!(wide, doc, CHUNK_SIZES);
    }
    for doc in ["a.a.a", "a.a/a.a", "a.b.c/d", "a. a.b/", "a", "a.", "/", &"ab.".repeat(40), &format!("{}/", "a.".repeat(40))] {
        chunks_agree!(paths, doc, CHUNK_SIZES);
    }
    for doc in ["let x1 == 42 in", "\"a b\" x", "1, 2, 3", "a.a/a.a a", "{ k : [ true ] }"] {
        for size in 1..=18 {
            chunks_agree!(kind, doc, [size]);
            chunks_agree!(strs, doc, [size]);
            chunks_agree!(nums, doc, [size]);
            chunks_agree!(paths, doc, [size]);
            chunks_agree!(data, doc, [size]);
        }
    }
}

/// An error after the chunk's tokens gives them first with `More`, the error
/// on the next call, the same one on every call after and no tokens with
/// it; one before any token is the call's own.
#[test]
fn a_plain_error_is_sticky_and_follows_its_tokens() {
    let mut src = kind::TokenSource::new("let @ x");
    let mut out = kind::Structural { spans: vec![], kinds: vec![] };
    let stuck = kind::lex("let @ x").unwrap_err();
    assert_eq!(src.next_chunk(&mut out), Ok(kind::Chunk::More));
    assert_eq!((out.spans.clone(), out.kinds.clone()), (vec![(0, 3)], vec![kind::K_Let]));
    assert_eq!(src.next_chunk(&mut out), Err(stuck.clone()));
    assert!(out.spans.is_empty() && out.kinds.is_empty(), "no tokens with the error");
    assert_eq!(src.next_chunk(&mut out), Err(stuck));
    assert!(out.spans.is_empty());
    // Cut so the error is a chunk's first byte: no token before it.
    let mut src = kind::TokenSource::new("@ let");
    assert_eq!(src.next_chunk(&mut out), Err(kind::lex("@ let").unwrap_err()));
    assert!(out.spans.is_empty());
    assert_eq!(src.next_chunk(&mut out), Err(kind::lex("@ let").unwrap_err()));
    // The error of a walk that read on and found no end: the unterminated
    // string is an error at its own first byte, so the chunk's own, at any size.
    let mut src = strs::TokenSource::new("a \"x");
    let mut out = strs::Structural { spans: vec![], kinds: vec![] };
    assert_eq!(src.next_chunk_with_limit(&mut out, 1), Ok(strs::Chunk::More));
    assert_eq!(out.spans.clone(), vec![(0, 1)]);
    let unterminated = strs::structural_open("a \"x").unwrap_err();
    assert_eq!(unterminated.offset, 2);
    assert_eq!(src.next_chunk_with_limit(&mut out, 1), Err(unterminated.clone()));
    assert!(out.spans.is_empty());
    assert_eq!(src.next_chunk_with_limit(&mut out, 1), Err(unterminated));
    // One token inside the string, then its bad escape: the chunk gives
    // the token with `More`, the error the next call's.
    let mut src = data::TokenSource::new("\"a\\qb\"");
    let mut out = data::Structural { spans: vec![], kinds: vec![] };
    assert_eq!(src.next_chunk(&mut out), Err(data::structural_open("\"a\\qb\"").unwrap_err()), "the string is one token, so nothing precedes its error");
    let mut src = data::TokenSource::new("true \"a\\qb\"");
    assert_eq!(src.next_chunk(&mut out), Ok(data::Chunk::More));
    assert_eq!(out.kinds.clone(), vec![data::K_True]);
    assert_eq!(src.next_chunk(&mut out), Err(data::structural_open("true \"a\\qb\"").unwrap_err()));
    assert_eq!(src.next_chunk(&mut out), Err(data::structural_open("true \"a\\qb\"").unwrap_err()));
}

/// One source and one buffer, input after input: `reset` is the start of
/// the next input with nothing of the last left in it, the buffer's
/// capacity kept; an empty input ends at once, and so does one of
/// whitespace; the default bound holds, and a full chunk that used the
/// input up is the end in that call.
#[test]
fn a_plain_source_resets_onto_the_next_input() {
    let mut src = kind::TokenSource::new("let @");
    let mut out = kind::Structural { spans: vec![], kinds: vec![] };
    assert_eq!(src.next_chunk(&mut out), Ok(kind::Chunk::More));
    assert!(src.next_chunk(&mut out).is_err());
    let long = "x ".repeat(300);
    src.reset(&long);
    let (mut calls, mut total) = (0, 0);
    loop {
        match src.next_chunk(&mut out).unwrap() {
            kind::Chunk::More => {
                assert_eq!(out.spans.len(), kind::TokenSource::CHUNK);
                calls += 1;
            }
            kind::Chunk::End(depth) => {
                assert_eq!(depth, 0);
                break;
            }
        }
        total += out.spans.len();
    }
    total += out.spans.len();
    assert_eq!((calls, total), (4, 300));
    let (cap_spans, cap_kinds) = (out.spans.capacity(), out.kinds.capacity());
    assert!(cap_spans >= kind::TokenSource::CHUNK && cap_kinds >= kind::TokenSource::CHUNK);
    for (doc, status) in [("", kind::Chunk::End(0)), (" \t\n ", kind::Chunk::End(0)), ("x in y", kind::Chunk::End(0))] {
        src.reset(doc);
        assert_eq!(src.next_chunk(&mut out), Ok(status), "{doc:?}");
        let (whole, _) = kind::structural_open(doc).unwrap();
        assert_eq!((out.spans.clone(), out.kinds.clone()), (whole.spans, whole.kinds));
        assert!(out.spans.capacity() >= cap_spans && out.kinds.capacity() >= cap_kinds, "the capacity is kept");
        assert_eq!(src.next_chunk(&mut out), Ok(kind::Chunk::End(0)));
        assert!(out.spans.is_empty() && out.kinds.is_empty(), "the end has no tokens the second time");
    }
    // After a sticky error too.
    src.reset("@");
    assert!(src.next_chunk(&mut out).is_err());
    src.reset("x");
    assert_eq!(src.next_chunk(&mut out), Ok(kind::Chunk::End(0)));
    assert_eq!((out.spans.clone(), out.kinds.clone()), (vec![(0, 1)], vec![kind::K_Ident]));
    // A full last chunk is the end in that call, not a call later.
    let full = format!("{}x", "x ".repeat(127));
    src.reset(&full);
    assert_eq!(src.next_chunk(&mut out), Ok(kind::Chunk::More));
    assert_eq!(out.spans.len(), 64);
    assert_eq!(src.next_chunk(&mut out), Ok(kind::Chunk::End(0)));
    assert_eq!(out.spans.len(), 64);
    let spaced = "x ".repeat(64);
    src.reset(&spaced);
    assert_eq!(src.next_chunk(&mut out), Ok(kind::Chunk::End(0)), "the whitespace after the last token is passed");
    assert_eq!(out.spans.len(), 64);
}
