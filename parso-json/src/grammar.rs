//! JSON as parso sees it: the tokens in `lexer!`, the rules in `grammar!`,
//! and the grammar run as a parser ([`JsonGrammar`]).
//!
//! Nothing here is needed to read or write JSON. [`read`](crate::read),
//! [`write`](crate::write) and [`Json`](crate::Json) are built on what the
//! two macros emit when this crate compiles. The module is public as the
//! worked example of a format on parso, and for the tests and benches that
//! hold the readers to the grammar.

use parso_core::lex::{LexError, Spanned};
use parso_macros::{grammar, lexer};

mod ast;
pub use ast::{JsonGrammar, JsonTok};

lexer! {
    pub JsonToken {
        ws     = [' ' '\t' '\n' '\r'];
        Str    = '"' ( [^'"' '\\'] | '\\' ['"' '\\' '/' 'b' 'f' 'n' 'r' 't'] | '\\' 'u' ['0'..='9' 'a'..='f' 'A'..='F'] ['0'..='9' 'a'..='f' 'A'..='F'] ['0'..='9' 'a'..='f' 'A'..='F'] ['0'..='9' 'a'..='f' 'A'..='F'] )* '"';
        Num    = '-'? ('0' | ['1'..='9'] ['0'..='9']*) ('.' ['0'..='9']+)? (('e' | 'E') ('+' | '-')? ['0'..='9']+)?;
        LBrace = "{";
        RBrace = "}";
        LBracket = "[";
        RBracket = "]";
        Comma  = ",";
        Colon  = ":";
        True   = "true";
        False  = "false";
        Null   = "null";
    }
}

/// The generated scanner's kinds, mapped through the emitted kind
/// ABI (`kind_index` — the declaration-order indices, single-sourced
/// from the DSL; the emitted `lex` carries them natively in its
/// struct-of-arrays shape, zipped here into `Spanned`s).
pub fn scan(input: &str) -> Result<Vec<Spanned>, LexError> {
    jsontoken::lex(input).map(|s| {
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

// The JSON grammar, written in the `grammar!` DSL: one node per
// semantic type, lists in an explicit nil/cons/rest shape
// (ε-productions are fine in both engines), payload terminals the
// token names (`Str`/`Num`). Constructed and validated at compile
// time.
grammar! {
    json_grammar {
        tokens jsontoken;
        start value;
        label Str = "a string";
        label Num = "a number";
        label 't' = "true";
        label 'f' = "false";
        label 'n' = "null";
        // The scanner↔parser bridge (C1): every exact terminal
        // linked to the token that produces it — the mapping is
        // declared here once, proved closed at construction
        // (parso_core::compat::Bridge), and never hand-mirrored.
        terminal '{' = LBrace;
        terminal '}' = RBrace;
        terminal '[' = LBracket;
        terminal ']' = RBracket;
        terminal ',' = Comma;
        terminal ':' = Colon;
        terminal 't' = True;
        terminal 'f' = False;
        terminal 'n' = Null;
        // A value nobody reads is still read by the grammar: the
        // recognizer the typed readers skip with.
        skip value;
        // What one token decides at each rule, for the readers that map
        // productions onto types: they ask here and keep no separator
        // logic of their own. A rule's label is what a reader says it
        // expected where the rule may start.
        choose value, members, members_rest, pair, elements, elements_rest;
        label value = "a value";
        label pair = "a string key";
        label members = "a string key or '}'";
        label elements = "']' or a value";
        // The same rules as positions: a reader moves through a production
        // by the one method each place has, so it reads every token of it,
        // once and in order, or doesn't compile. After a comma an item has
        // to come, and these are the words for what didn't.
        steps;
        label members1 = "a string key";
        label elements1 = "a value";

        rule value {
            '{' members '}' = "object",
            '[' elements ']' = "array",
            Str              = "string",
            Num              = "number",
            't'              = "true",
            'f'              = "false",
            'n'              = "null",
        }
        rule members {
                              = "nil",
            pair members_rest = "cons",
        }
        rule members_rest {
                     = "nil",
            // A comma is always followed by a *non-empty* list: no
            // trailing commas, which JSON forbids.
            ',' members1 = "more",
        }
        rule members1 {
            pair members_rest = "cons",
        }
        rule pair {
            Str ':' value = "pair",
        }
        rule elements {
                                = "nil",
            value elements_rest = "cons",
        }
        rule elements_rest {
                     = "nil",
            ',' elements1 = "more",
        }
        rule elements1 {
            value elements_rest = "cons",
        }
    }
}

/// An expected set in words, through the grammar's `label`s: `a`, `a or
/// b`, `a, b or c`, cut at six.
pub(crate) fn expected_list(
    expected: &[parso_core::lr::ExpectedTerm<char, &'static str>],
) -> String {
    let mut parts: Vec<String> = expected.iter().map(json_grammar::describe_expected).collect();
    if parts.len() > 6 {
        parts.truncate(6);
        parts.push("...".to_string());
    }
    parts.iter().enumerate().fold(String::new(), |acc, (i, p)| {
        if i == 0 {
            p.clone()
        } else if i + 1 == parts.len() {
            format!("{acc} or {p}")
        } else {
            format!("{acc}, {p}")
        }
    })
}
