//! The one error type, parso-core's: its kind, the bytes it is at, what
//! was expected and found there, and the path of elements to it, which
//! the typed reader keeps as it goes.

use parso_core::modes::ModedLexError;

pub use parso_core::error::{Context, Error, ErrorKind, Expected, Found, LineCol, Open, Result, Segment};

/// A failure of the modal scan. An input that ends with an element open
/// is said at no byte: the walk that finds it says where.
#[cold]
pub(crate) fn moded(e: ModedLexError) -> Error {
    match e {
        ModedLexError::Stuck(e) => parso_core::syntax::Lexing::into_syntax(e, 0),
        ModedLexError::PopAtBase { offset } => Error::syntax(offset, "a token", "a close of nothing open"),
        ModedLexError::Unclosed { depth } => Error::new(ErrorKind::Eof {
            expected: Expected::Names(Vec::new()),
            open: Some(Open { what: format!("{depth} modes").into(), at: None }),
        }),
    }
}
