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
