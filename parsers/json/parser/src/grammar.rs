//! JSON as parso sees it, one `parser!`: the tokens and the rules in
//! one description, and the grammar run as a parser ([`JsonGrammar`]).
//!
//! Nothing here is needed to read or write JSON. [`read`](crate::read),
//! [`write`](crate::write) and [`Json`](crate::Json) are built on what the
//! macro emits when this crate compiles. The module is public as the
//! worked example of a format on parso, and for the tests and benches that
//! hold the readers to the grammar.

use parso_core::lex::{LexError, Spanned};
use parso_macros::parser;

mod ast;
pub use ast::{JsonGrammar, JsonTok};

parser! {
    pub json {
        let hex = ['0'..='9' 'a'..='f' 'A'..='F'];
        ws       = [' ' '\t' '\n' '\r'];
        Str "a string" = '"' ( [^'"' '\\' '\u{0}'..='\u{1f}'] | '\\' ['"' '\\' '/' 'b' 'f' 'n' 'r' 't'] | '\\' 'u' hex{4} )* '"';
        Num "a number" = '-'? ('0' | ['1'..='9'] ['0'..='9']*) ('.' ['0'..='9']+)? (('e' | 'E') ('+' | '-')? ['0'..='9']+)?;
        LBrace   = '{';
        RBrace   = '}';
        LBracket = '[';
        RBracket = ']';
        Comma    = ',';
        Colon    = ':';
        True "true"   = "true";
        False "false" = "false";
        Null "null"   = "null";

        start value;
        no_ast;
        nesting unlimited;
        steps;
        semantics;

        // A value nobody reads is still read by the grammar: the
        // recognizer the typed readers skip with.
        skip choose rule value "a value" {
            '{' members '}'  = "object",
            '[' elements ']' = "array",
            Str              = "string",
            Num              = "number",
            "true"           = "true",
            "false"          = "false",
            "null"           = "null",
        }
        choose rule members "a string key or '}'" {
                              = "nil",
            pair members_rest = "cons",
        }
        choose rule members_rest {
                         = "nil",
            // A comma is always followed by a *non-empty* list: no
            // trailing commas, which JSON forbids.
            ',' members1 = "more",
        }
        rule members1 "a string key" {
            pair members_rest = "cons",
        }
        choose rule pair "a string key" {
            Str ':' value = "pair",
        }
        choose rule elements "']' or a value" {
                                = "nil",
            value elements_rest = "cons",
        }
        choose rule elements_rest {
                          = "nil",
            ',' elements1 = "more",
        }
        rule elements1 "a value" {
            value elements_rest = "cons",
        }
    }
}

/// The generated scanner's kinds, mapped through the emitted kind
/// ABI (`kind_index` — the declaration-order indices, single-sourced
/// from the DSL; the emitted `lex` carries them natively in its
/// struct-of-arrays shape, zipped here into `Spanned`s).
pub fn scan(input: &str) -> Result<Vec<Spanned>, LexError> {
    json::token::lex(input).map(|s| {
        s.spans
            .iter()
            .zip(&s.kinds)
            .map(|(&(start, end), &k)| Spanned {
                kind: k as usize,
                start: start as usize,
                len: (end - start) as usize,
            })
            .collect()
    })
}

/// An expected set in words, through the grammar's `label`s: `a`, `a or
/// b`, `a, b or c`, cut at six.
pub(crate) fn expected_names(expected: &[parso_core::lr::ExpectedTerm<char, &'static str>]) -> Vec<String> {
    expected.iter().map(json::grammar::describe_expected).collect()
}

