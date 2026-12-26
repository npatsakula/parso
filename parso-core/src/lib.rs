//! parso — runtime-constructible, provably reversible lexers and CFG parsers.
//!
//! A Rust port of the ideas in Askar Safin's Haskell `Lex.hs`:
//!
//! * [`re`] — extended regular expressions (with intersection and complement)
//!   built on Brzozowski derivatives with canonicalizing smart constructors.

#![forbid(unsafe_code)]

pub mod cfg;
pub mod re;
pub mod shape;

#[cfg(feature = "serde")]
pub mod json;
mod bytes;
mod lr;
pub mod lex;
