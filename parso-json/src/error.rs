//! The one error type, parso-core's: its kind, the bytes it is at, what
//! was expected and found there, and the path of keys and indexes to it,
//! which the reader rebuilds from the tokens it took, on the error's
//! path only.

pub use parso_core::error::{Context, Error, ErrorKind, Expected, Found, LineCol, Open, Result, Segment};
