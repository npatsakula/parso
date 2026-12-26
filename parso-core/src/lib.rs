//! parso — runtime-constructible, provably reversible lexers and CFG parsers.
//!
//! A Rust port of the ideas in Askar Safin's Haskell `Lex.hs`:
//!
//! * [`re`] — extended regular expressions (with intersection and complement)
//!   built on Brzozowski derivatives with canonicalizing smart constructors.

#![forbid(unsafe_code)]

pub mod base64;
pub mod cfg;
pub mod compat;
pub mod diagnostic;
pub mod error;
pub mod escape;
pub mod facts;
pub mod format;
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
