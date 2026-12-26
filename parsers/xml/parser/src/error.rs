//! The modal scan's failures as the one error type, parso-core's.

use parso_core::error::{Error, ErrorKind, Expected, Open};
use parso_core::modes::ModedLexError;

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
