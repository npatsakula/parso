//! JSON with comments, JSONC, as VS Code's settings and `tsconfig.json`
//! are written: `// to the line's end` and `/* to its closing */` wherever
//! whitespace may stand, and a comma after an object's last member or an
//! array's last value.
//!
//! ```
//! use parso_json::ReadJson;
//!
//! #[derive(ReadJson, Debug, PartialEq)]
//! struct Settings { tab: u32, words: Vec<String> }
//!
//! let text = r#"{
//!     // spaces a tab is
//!     "tab": 4,
//!     "words": ["a", "b",], /* the last comma is JSONC's */
//! }"#;
//! let s: Settings = parso_json::jsonc::read(text)?;
//! assert_eq!(s, Settings { tab: 4, words: vec!["a".into(), "b".into()] });
//!
//! // JSON's own reader refuses both.
//! assert!(parso_json::read::<Settings>(text).is_err());
//! # Ok::<(), parso_json::Error>(())
//! ```
//!
//! JSONC is a lexer of its own and JSON's grammar: [`JsoncToken`] is
//! JSON's tokens and two comments (`comment "//"; comment "/*" "*/";`), and a comment no rule sees and a
//! trailing comma are taken out of the tokens before a reader is given
//! them, so what is left is JSON's tokens, read by the same readers —
//! every `#[derive(ReadJson)]` type, [`Value`](crate::Value), a
//! [`Read<'_, Json>`](crate::Read) written by hand — and nothing of
//! JSON's own reading is asked whether it reads JSONC. Errors are at
//! their bytes in the text as it was, comments and all.
//!
//! A comma is trailing where it stands between a value and the `]` or
//! `}` that closes it: `[1,]` and `{"a":1,}` are read, `[,]`, `[1,,]` and
//! `{,}` are not, as VS Code's `jsonc-parser` has it. Comments do not
//! nest, and one left open is refused where it starts.

use crate::grammar::jsontoken as json;
use crate::{Error, Json, Read, Reader};
use parso_macros::lexer;

lexer! {
    pub JsoncToken {
        ws     = [' ' '\t' '\n' '\r'];
        Str    = '"' ( [^'"' '\\' '\u{0}'..='\u{1f}'] | '\\' ['"' '\\' '/' 'b' 'f' 'n' 'r' 't'] | '\\' 'u' ['0'..='9' 'a'..='f' 'A'..='F'] ['0'..='9' 'a'..='f' 'A'..='F'] ['0'..='9' 'a'..='f' 'A'..='F'] ['0'..='9' 'a'..='f' 'A'..='F'] )* '"';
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
        comment "//";
        comment "/*" "*/";
    }
}

pub use jsonctoken::JsoncToken;

// JSON's tokens are JSONC's first, at the same kinds: what is left of a
// JSONC scan is a JSON scan, with no kind mapped.
const _: () = {
    assert!(jsonctoken::K_Str == json::K_Str);
    assert!(jsonctoken::K_Num == json::K_Num);
    assert!(jsonctoken::K_LBrace == json::K_LBrace);
    assert!(jsonctoken::K_RBrace == json::K_RBrace);
    assert!(jsonctoken::K_LBracket == json::K_LBracket);
    assert!(jsonctoken::K_RBracket == json::K_RBracket);
    assert!(jsonctoken::K_Comma == json::K_Comma);
    assert!(jsonctoken::K_Colon == json::K_Colon);
    assert!(jsonctoken::K_True == json::K_True);
    assert!(jsonctoken::K_False == json::K_False);
    assert!(jsonctoken::K_Null == json::K_Null);
    // JSON's last token: a kind past it is a comment's.
    let all = [json::K_Str, json::K_Num, json::K_LBrace, json::K_RBrace, json::K_LBracket, json::K_RBracket, json::K_Comma, json::K_Colon, json::K_True, json::K_False];
    let mut i = 0;
    while i < all.len() {
        assert!(all[i] < json::K_Null);
        i += 1;
    }
    assert!(jsonctoken::K_Comment > json::K_Null && jsonctoken::K_Comment1 > json::K_Null);
};

/// `input` scanned as JSONC into JSON's tokens: the comments taken out,
/// and every comma that stands between the end of a value and a closing
/// bracket. An input may end in a line comment with no line end after it.
pub(crate) fn scan(input: &str) -> Result<(Vec<(u32, u32)>, Vec<u8>), Error> {
    use parso_core::modes::ModedLexError;
    let (jsonctoken::Structural { mut spans, mut kinds }, _in_line_comment) =
        jsonctoken::structural_open(input).map_err(|e| match e {
            ModedLexError::Stuck(e) => parso_core::syntax::Lexing::into_syntax(e, input.len()),
            other => Error::custom(other),
        })?;
    let ends_value = |k: u8| {
        matches!(k, json::K_Str | json::K_Num | json::K_True | json::K_False | json::K_Null | json::K_RBrace | json::K_RBracket)
    };
    let mut kept = 0;
    for at in 0..kinds.len() {
        let kind = kinds[at];
        // A comment's tokens, its opening, text and line end, are JSONC's
        // own, numbered after JSON's.
        if kind > json::K_Null {
            continue;
        }
        if (kind == json::K_RBrace || kind == json::K_RBracket)
            && kept >= 2
            && kinds[kept - 1] == json::K_Comma
            && ends_value(kinds[kept - 2])
        {
            kept -= 1;
        }
        kinds[kept] = kind;
        spans[kept] = spans[at];
        kept += 1;
    }
    kinds.truncate(kept);
    spans.truncate(kept);
    Ok((spans, kinds))
}

/// [`crate::read`] of JSONC: one value of `T`, and the input ends there
/// but for whitespace and comments.
pub fn read<'i, T: Read<'i, Json>>(input: &'i str) -> Result<T, Error> {
    crate::read::read_whole(Reader::jsonc(input)?)
}

/// [`read`] under `limits`, as [`crate::read_with`].
pub fn read_with<'i, T: Read<'i, Json>>(input: &'i str, limits: parso_core::format::Limits) -> Result<T, Error> {
    crate::read::read_whole(Reader::jsonc(input)?.with_limits(limits))
}

/// [`read`] of bytes, held to UTF-8 first.
pub fn read_slice<'i, T: Read<'i, Json>>(input: &'i [u8]) -> Result<T, Error> {
    read(crate::input::text(input)?)
}

/// [`crate::at`] of JSONC: the value `pointer` names, or `None`.
pub fn at<'i, T: Read<'i, Json>>(input: &'i str, pointer: &str) -> Result<Option<T>, Error> {
    crate::pointer::at_in(Reader::jsonc(input)?, &crate::Pointer::parse(pointer)?)
}
