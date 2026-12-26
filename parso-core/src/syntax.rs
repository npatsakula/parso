//! The error a generated `parse` returns: where in the input, and what
//! was expected there in the grammar's own words.

use crate::lex::LexError;
use crate::modes::ModedLexError;
use std::fmt;

/// A piece of input that is not in the language, by its byte offset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxError {
    /// The byte the error is at; the input's length for one at its end.
    pub offset: usize,
    /// What was expected and what was found.
    pub message: String,
}

impl SyntaxError {
    /// A token the grammar refuses: `expected a, b or c, found `x``,
    /// the list cut at six, `found` being `None` at the end of input.
    pub fn unexpected(offset: usize, expected: &[String], found: Option<&str>) -> SyntaxError {
        let shown = &expected[..expected.len().min(6)];
        let mut list = String::new();
        for (i, part) in shown.iter().enumerate() {
            let last = i + 1 == shown.len() && shown.len() == expected.len();
            list.push_str(match i {
                0 => "",
                _ if last => " or ",
                _ => ", ",
            });
            list.push_str(part);
        }
        if shown.len() < expected.len() {
            list.push_str(", ...");
        }
        let found = match found {
            Some(text) => format!("`{text}`"),
            None => "end of input".to_string(),
        };
        SyntaxError { offset, message: format!("expected {list}, found {found}") }
    }
}

impl fmt::Display for SyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "syntax error at byte {}: {}", self.offset, self.message)
    }
}

impl std::error::Error for SyntaxError {}

/// A lexer's error as a [`SyntaxError`]; `end` is the input's length,
/// where an error that has no offset of its own is.
pub trait Lexing {
    fn into_syntax(self, end: usize) -> SyntaxError;
}

impl Lexing for LexError {
    fn into_syntax(self, _end: usize) -> SyntaxError {
        SyntaxError { offset: self.offset, message: self.detail() }
    }
}

impl Lexing for ModedLexError {
    fn into_syntax(self, end: usize) -> SyntaxError {
        match self {
            ModedLexError::Stuck(e) => e.into_syntax(end),
            ModedLexError::PopAtBase { offset } => {
                SyntaxError { offset, message: "closes nothing that is open".to_string() }
            }
            ModedLexError::Unclosed { depth } => SyntaxError {
                offset: end,
                message: format!("the input ends with {depth} still open"),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_expected_list_reads_as_a_sentence() {
        let s = |n: usize| -> Vec<String> { (0..n).map(|i| format!("t{i}")).collect() };
        let say = |n: usize, found: Option<&str>| SyntaxError::unexpected(3, &s(n), found).to_string();
        assert_eq!(say(1, Some("x")), "syntax error at byte 3: expected t0, found `x`");
        assert_eq!(say(2, None), "syntax error at byte 3: expected t0 or t1, found end of input");
        assert_eq!(say(3, Some("x")), "syntax error at byte 3: expected t0, t1 or t2, found `x`");
        assert_eq!(say(6, Some("x")), "syntax error at byte 3: expected t0, t1, t2, t3, t4 or t5, found `x`");
        assert_eq!(say(7, Some("x")), "syntax error at byte 3: expected t0, t1, t2, t3, t4, t5, ..., found `x`");
    }

    #[test]
    fn lexer_errors_keep_their_offset() {
        assert_eq!(LexError::at(4).into_syntax(9).offset, 4);
        assert_eq!(ModedLexError::PopAtBase { offset: 2 }.into_syntax(9).offset, 2);
        let open = ModedLexError::Unclosed { depth: 2 }.into_syntax(9);
        assert_eq!((open.offset, open.message.as_str()), (9, "the input ends with 2 still open"));
    }
}
