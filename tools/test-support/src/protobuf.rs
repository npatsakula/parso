//! What protobuf's tests share with the other formats': the refusal a
//! read's error is said by, and the reference lexer.

use parso_core::counted::CountedLexer;
use parso_protobuf::{read, Proto, Read};
use std::fmt::Debug;

/// `read::<T>` of `bytes`, refused: the error, said.
pub fn refusal<'i, T: Read<'i, Proto> + Debug>(bytes: &'i [u8]) -> String {
    read::<T>(bytes).unwrap_err().to_string()
}

/// The reference lexer, built once: `token::lexer()` builds and checks it
/// on each call.
pub fn reference_lexer() -> &'static CountedLexer {
    static LEXER: std::sync::LazyLock<CountedLexer> = std::sync::LazyLock::new(parso_protobuf::grammar::proto::token::lexer);
    &LEXER
}
