//! The one error type: a message, or one with the byte it is at.

use parso_core::counted::CountedError;

/// Why a read or a write failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    offset: Option<usize>,
    what: String,
}

/// `Result` with this crate's [`Error`].
pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    pub(crate) fn custom(what: impl Into<String>) -> Error {
        Error { offset: None, what: what.into() }
    }

    /// An error at a byte of the input, as [`crate::Reader::pos`] gives one.
    pub fn at(offset: usize, what: impl Into<String>) -> Error {
        Error { offset: Some(offset), what: what.into() }
    }

    pub(crate) fn from_lex(e: CountedError) -> Error {
        Error::at(e.offset(), e.detail())
    }

    /// The byte this error is at, when it has one.
    pub fn offset(&self) -> Option<usize> {
        self.offset
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.offset {
            Some(offset) => write!(f, "syntax error at byte {offset}: {}", self.what),
            None => f.write_str(&self.what),
        }
    }
}

impl std::error::Error for Error {}
