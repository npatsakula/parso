//! The one error type: a message, or a syntax error with its byte offset.

use parso_core::lex::LexError;
use parso_core::modes::ModedLexError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub(crate) kind: ErrorKind,
}

/// One of two shapes: free-form contract texts or an engine-backed
/// syntax error carrying its byte offset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ErrorKind {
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

    /// Whether this error already carries a byte offset (the typed
    /// layer anchors its head-phase errors only when not).
    pub(crate) fn is_syntax(&self) -> bool {
        matches!(self.kind, ErrorKind::Syntax { .. })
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

    /// A failure of the modal scan.
    pub(crate) fn from_moded(e: ModedLexError) -> Error {
        match e {
            ModedLexError::Stuck(e) => Error::from_lex(e),
            ModedLexError::PopAtBase { offset } => {
                Error::syntax(offset, "closes nothing that is open")
            }
            ModedLexError::Unclosed { .. } => Error::custom(e.to_string()),
        }
    }

    /// The same error of a text `by` bytes further on, for an input
    /// that was read from past its start.
    pub(crate) fn shifted(mut self, by: usize) -> Error {
        if let ErrorKind::Syntax { offset, .. } = &mut self.kind {
            *offset += by;
        }
        self
    }

    /// The byte offset this error points at, when it has one.
    pub fn offset(&self) -> Option<usize> {
        match &self.kind {
            ErrorKind::Message(_) => None,
            ErrorKind::Syntax { offset, .. } => Some(*offset),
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

/// The lexer's error, where the event walk meets it.
impl From<parso_core::syntax::SyntaxError> for Error {
    fn from(e: parso_core::syntax::SyntaxError) -> Error {
        Error::syntax(e.offset, e.message)
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_render_in_the_house_format() {
        assert_eq!(
            Error::syntax(7, "expected '>'").to_string(),
            "syntax error at byte 7: expected '>'"
        );
        assert_eq!(Error::custom("duplicate attribute `id`").to_string(), "duplicate attribute `id`");
        assert_eq!(Error::syntax(7, "expected '>'").offset(), Some(7));
        assert_eq!(Error::custom("boom").offset(), None);
    }

}

