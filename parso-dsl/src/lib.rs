//! A lexer and a grammar as they are written, as values: what `lexer!`,
//! `grammar!` and `parser!` read out of their tokens, and what a program
//! may build or load from text while it runs.
//!
//! A description is at two levels. The model is what was written, names
//! kept and nothing worked out, and is what is printed. What it lowers
//! to is what the engine in `parso-core` is built from, and the macros
//! emit code from the same.

#![forbid(unsafe_code)]

pub mod bytes;
pub mod ebnf;
pub mod grammar;
pub mod handle;
pub mod lexer;
pub mod parser;
pub mod print;
pub mod report;
pub mod text;
mod tree;

/// Where in its source a part of a description stands. What the number
/// means is its maker's: a byte of the text for a description loaded
/// from text, the place of a span in a table for one a macro read.
///
/// Any two are equal: descriptions are compared by what they say, and
/// not by where it was said.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pos(pub u32);

impl PartialEq for Pos {
    fn eq(&self, _: &Pos) -> bool {
        true
    }
}

impl Eq for Pos {}

/// Why a description is refused, and the part it is refused at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub at: Pos,
    pub message: String,
}

impl Error {
    pub fn new(at: Pos, message: impl Into<String>) -> Error {
        Error { at, message: message.into() }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}
