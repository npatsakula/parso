//! `"select"i`: a token that is a word in any case, as SQL's keywords
//! are, beside a name that would match it.

#![cfg(feature = "macros")]

use parso::dsl::{print, text};

parso::lexer! {
    Words {
        keywords;
        ws = [' ' '\n'];
        Let = "let"i;
        Q = 'q'i;
        Id = ['a'..='z' 'A'..='Z']+;
        Eq = '=';
    }
}

parso::parser! {
    pub sql {
        keywords;
        ws = [' ' '\n'];
        Select = "select"i;
        From = "from"i;
        Id = ['a'..='z' 'A'..='Z' '_']+;
        start query;
        rule query { "select" cols:sep(Id, ",") From table:Id }
    }
}

fn kinds(input: &str) -> Vec<u8> {
    words::structural(input).unwrap().kinds
}

/// The word in each of its cases is the keyword, and the name has it
/// taken out in each; a longer word is a name.
#[test]
fn a_word_in_any_case_is_its_token() {
    for word in ["let", "LET", "Let", "lEt"] {
        assert_eq!(kinds(&format!("{word} x = y")), [words::K_Let, words::K_Id, words::K_Eq, words::K_Id], "{word}");
    }
    assert_eq!(kinds("lets Q q"), [words::K_Id, words::K_Q, words::K_Q]);
    assert_eq!(kinds("letter"), [words::K_Id]);
    // Written as it was declared.
    assert_eq!(words::S_Let, "let");
    assert_eq!(words::LITERALS[words::K_Let as usize], None);
}

/// A parser's rule says the word as it was declared, `"select"`, or by
/// its token's name, and takes it in any case.
#[test]
fn a_parser_reads_keywords_in_any_case() {
    let q = sql::parse("SELECT a, b FROM t").unwrap();
    assert_eq!(q.cols.len(), 2);
    assert!(sql::parse("select a from t").is_ok());
    assert!(sql::parse("Select a FrOm t").is_ok());
    // `selected` is a name, and no query begins with one.
    assert!(sql::parse("selected a from t").is_err());
    let e = sql::parse("a from t").unwrap_err().to_string();
    assert!(e.contains("'select'"), "{e}");
}

/// `"let"i` is printed as it was written and read back.
#[test]
fn a_word_in_any_case_says_what_it_was_written_as() {
    assert!(words::DSL.contains("    Let = \"let\"i;\n    Q = \"q\"i;\n"), "{}", words::DSL);
    assert_eq!(print::lexer(&text::lexer(words::DSL).unwrap()), words::DSL);
    assert!(sql::DSL.contains("Select = \"select\"i;"), "{}", sql::DSL);
    assert_eq!(print::parser(&text::parser(sql::DSL).unwrap()), sql::DSL);
}
