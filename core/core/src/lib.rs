//! The engine under parso: lexers and context-free parsers built from a
//! grammar at run time, checked when built, and reversible (tokens print
//! back to text that lexes to them). The macros and the format crates
//! are built on it. The ideas come from Askar Safin's Haskell `Lex.hs`.
//!
//! * Lexing: [`re`] (regular expressions with intersection and
//!   complement), [`lex`] (a token set and its construction checks),
//!   [`modes`] (a stack of modes), [`counted`] (lengths written in the
//!   input), [`ir`] (the lexer's tables, which every back end runs).
//! * Parsing: [`cfg`](mod@cfg) (grammars), [`lr`] (LR(1) tables), [`nu`] (an
//!   ambiguity check beyond LR(1)), [`gplan`] (what one token of
//!   lookahead decides), [`tape`] (the reductions a parse returns and the
//!   tree folded from them), [`ir_walk`] (the LR tables as a walk runs
//!   them), [`compat`] (lexer kinds matched to grammar terminals).
//! * Reading: [`read`] and [`source`] (a lexer with lookahead, for
//!   hand-written and generated readers), [`syntax`] (a parse failure as
//!   an [`error::Error`]), [`stream`] (values from a source that gives
//!   bytes in pieces), [`format`](mod@format) (the `Format` trait every format
//!   implements).
//! * Errors: [`error`] (the one error type), [`diagnostic`] (an error
//!   drawn under its source line), [`recover`] (a parse that continues
//!   past errors), [`lossless`] (a tree that keeps layout and comments).
//! * Helpers the formats share: [`escape`], [`base64`], [`time`],
//!   [`span`], [`scan`], [`scanner`], [`facts`].

#![forbid(unsafe_code)]

pub mod base64;
pub mod cfg;
pub mod compat;
pub mod diagnostic;
pub mod error;
pub mod escape;
pub mod facts;
pub mod format;
pub(crate) mod via;
pub mod gplan;
pub mod ir;
pub mod ir_walk;
pub mod re;

mod bytes;
pub mod scan;
pub mod scanner;
pub mod source;
pub mod span;
pub mod lossless;
pub mod recover;
pub mod lr;
pub mod tape;
pub mod time;
pub mod nu;
pub mod lex;
pub mod modes;
pub mod counted;
pub mod read;
pub mod stream;
pub mod syntax;

/// Every module, under the one path the macros' expansions name:
/// `::parso::__private::…` through the facade, `::parso_core::__private::…`
/// in a crate of this workspace. Not an API.
#[doc(hidden)]
pub mod __private {
    pub use crate::{
        cfg, compat, counted, error, escape, facts, format, gplan, ir, ir_walk, lex, lossless, lr, modes, nu, re,
        read, recover, scan, scanner, source, span, stream, syntax, tape,
    };
}
