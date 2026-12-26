//! parso — runtime-constructible, provably reversible lexers and CFG parsers.
//!
//! A Rust port of the ideas in Askar Safin's Haskell `Lex.hs`:
//!
//! * [`re`] — extended regular expressions (with intersection and complement)
//!   built on Brzozowski derivatives with canonicalizing smart constructors.

#![forbid(unsafe_code)]

pub mod cfg;
pub mod compat;
pub mod escape;
pub mod facts;
pub mod gplan;
pub mod planner;
pub mod re;
pub mod shape;

mod bytes;
pub mod scan;
#[cfg(feature = "simd")]
pub mod simd;
pub mod scanner;
pub mod simd_bridge;
#[cfg(feature = "simd")]
pub mod mask_source;
pub mod source;
pub mod lr;
pub mod tape;
pub mod nu;
pub mod lex;
pub mod modes;
pub mod counted;
pub mod read;
pub mod record;
pub mod stream;
pub mod syntax;
#[doc(hidden)]
pub mod shape_dbg {
    pub use crate::shape::{delimited, literal, run};
}
