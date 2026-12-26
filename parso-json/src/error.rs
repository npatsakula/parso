//! The one error type: a message, or a syntax error with its byte offset.

use parso_core::lex::LexError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    kind: ErrorKind,
}

/// One of two shapes: free-form text (serde contract messages,
/// escapes, duplicate and missing fields) or an engine-backed syntax
/// error carrying its byte offset.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ErrorKind {
    Message(String),
    Syntax { offset: usize, what: String },
}

impl Error {
    /// An error of no byte of the input, as a hand-written `Read`
    /// refuses a value it was given whole: one that is out of its range.
    pub fn custom(msg: impl Into<String>) -> Error {
        Error {
            kind: ErrorKind::Message(msg.into()),
        }
    }

    /// A syntax error at `offset`, rendered in the house format.
    pub(crate) fn syntax(offset: usize, what: impl std::fmt::Display) -> Error {
        Error {
            kind: ErrorKind::Syntax {
                offset,
                what: what.to_string(),
            },
        }
    }

    /// A lexing failure, carrying the engine's expected set and found
    /// byte.
    pub(crate) fn from_lex(e: LexError) -> Error {
        Error {
            kind: ErrorKind::Syntax {
                offset: e.offset,
                what: e.detail(),
            },
        }
    }

    /// The byte offset this error points at, when it has one.
    pub fn offset(&self) -> Option<usize> {
        match &self.kind {
            ErrorKind::Message(_) => None,
            ErrorKind::Syntax { offset, .. } => Some(*offset),
        }
    }
}

impl Error {
    /// What is wrong, without where.
    pub(crate) fn what(&self) -> &str {
        match &self.kind {
            ErrorKind::Message(what) | ErrorKind::Syntax { what, .. } => what,
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.kind {
            ErrorKind::Message(msg) => f.write_str(msg),
            ErrorKind::Syntax { offset, what } => {
                write!(f, "syntax error at byte {offset}: {what}")
            }
        }
    }
}

impl std::error::Error for Error {}

impl serde::de::Error for Error {
    fn custom<T: std::fmt::Display>(msg: T) -> Self {
        Error::custom(msg.to_string())
    }
}

impl serde::ser::Error for Error {
    fn custom<T: std::fmt::Display>(msg: T) -> Self {
        Error::custom(msg.to_string())
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_kinds_render_in_the_house_format() {
        assert_eq!(
            Error::syntax(7, "expected ','").to_string(),
            "syntax error at byte 7: expected ','"
        );
        assert_eq!(Error::custom("duplicate field `id`").to_string(), "duplicate field `id`");
        assert_eq!(Error::syntax(7, "expected ','").offset(), Some(7));
        assert_eq!(Error::custom("boom").offset(), None);
    }
}
