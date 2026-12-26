//! The one error type, parso-core's: its kind, the bytes it is at, what
//! was expected and found there, and the path of fields to it.

pub use parso_core::error::{Context, Error, ErrorKind, Expected, Found, LineCol, Open, Result, Segment};
