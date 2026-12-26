//! The one error type: a message, or one with the byte it is at.

use parso_core::syntax::SyntaxError;

/// Why a read or a write failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(Box<Inner>);

/// Boxed, so that a `Result` of a small value is small: every read
/// returns one.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Inner {
    offset: Option<usize>,
    what: String,
}

/// `Result` with this crate's [`Error`].
pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    /// An error of no byte of the input, as a hand-written `Read`
    /// refuses a value it was given whole: one that is out of its range.
    pub fn custom(what: impl Into<String>) -> Error {
        Error(Box::new(Inner { offset: None, what: what.into() }))
    }

    /// An error at a byte of the input, as [`crate::Reader::pos`] gives one.
    #[cold]
    pub fn at(offset: usize, what: impl Into<String>) -> Error {
        Error(Box::new(Inner { offset: Some(offset), what: what.into() }))
    }

    /// The byte this error is at, when it has one.
    pub fn offset(&self) -> Option<usize> {
        self.0.offset
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0.offset {
            Some(offset) => write!(f, "syntax error at byte {offset}: {}", self.0.what),
            None => f.write_str(&self.0.what),
        }
    }
}

impl std::error::Error for Error {}

/// What the grammar's reader says of a token it didn't expect, and the
/// lexer of bytes that are no token.
impl From<SyntaxError> for Error {
    #[cold]
    fn from(e: SyntaxError) -> Error {
        Error::at(e.offset, e.message)
    }
}
