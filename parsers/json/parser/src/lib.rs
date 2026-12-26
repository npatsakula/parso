//! JSON on parso.
//!
//! Derive [`ReadJson`] and [`WriteJson`] on your types and call [`read`]
//! and [`write`](fn@write):
//!
//! ```
//! use parso_json::{ReadJson, WriteJson};
//!
//! #[derive(ReadJson, WriteJson, Debug, PartialEq)]
//! struct Point {
//!     x: f64,
//!     y: f64,
//!     label: Option<String>,
//! }
//!
//! let p: Point = parso_json::read(r#"{"x": 1.5, "y": -2.0}"#)?;
//! assert_eq!(p, Point { x: 1.5, y: -2.0, label: None });
//! assert_eq!(parso_json::write(&p)?, r#"{"x":1.5,"y":-2.0}"#);
//!
//! // An error says where it is, in bytes and in the document.
//! let e = parso_json::read::<Point>(r#"{"x": 1.5, "y": tru}"#).unwrap_err();
//! assert_eq!(e.offset(), Some(16));
//! # Ok::<(), parso_json::Error>(())
//! ```
//!
//! What else is here:
//!
//! * [`Value`] is a document of no particular type. It borrows from the
//!   input and keeps a number as it was written ([`NumText`]).
//! * [`read_slice`] reads bytes, held to UTF-8, and [`read_from`] an
//!   [`std::io::Read`]; [`values`] the values of a buffer one after
//!   another and [`lines`] one a line (NDJSON), read on past a bad one.
//! * [`write_into`] appends to a string kept for the next value,
//!   [`write_to`] writes into an [`std::io::Write`], and
//!   [`write_pretty`] lays the text out for a reader.
//! * [`at`] reads the value a JSON Pointer names (`"/users/0/name"`)
//!   and builds nothing else, and [`Value::pointer`] finds one in a
//!   value; [`Value`] has `get`, `as_*` and indexing besides.
//! * [`jsonc`] reads JSON with comments and trailing commas into the
//!   same types.
//! * [`Json`] is the serde bridge, its `parse` and `to_string` behind
//!   the crate's `serde` feature, off by default.
//! * [`Reader`] is the cursor a [`Read<'_, Json>`](crate::Read) written by hand reads from.
//! * [`grammar`] is JSON's definition: the tokens and the rules, each a
//!   macro call. Every reader above is derived from it when this crate
//!   compiles, so nothing is built at run time, and text the grammar
//!   refuses (`01`, `"a\q"`, a trailing comma) is refused by all of them.

// The README's example, compiled as a doctest.
#![forbid(unsafe_code)]

#[cfg(doctest)]
#[doc = include_str!("../../README.md")]
struct Readme;

pub use parso_core::error::{Context, Error, ErrorKind, Expected, Found, LineCol, Open, Result, Segment};
pub use inline::Inline;
pub use input::{lines, read_from, read_slice, values, Lines, Values};
pub use parso_format::{Format, Limits, Raw, Read, Spanned, WithRaw, Write};
pub use parso_format::{As, ByFromStr, Got, Parsed, ReadAs, Text, TextAdapter, TextAt, WriteAs};
#[cfg(feature = "serde")]
pub use parso_format::serde::{Content, Dynamic, Serde, from_content, to_content};
pub use parso_json_derive::{ReadJson, WriteJson};
pub use pointer::{at, at_in, Pointer};
pub use read::{read, read_with};
pub use reader::Reader;
pub use value::{NumText, Value};
pub use write::{pretty, write, write_into, write_pretty, write_to};

/// JSON through serde: `Json::parse` reads any `Deserialize` type and
/// `Json::to_string` writes any `Serialize` one (both behind the
/// `serde` feature, off by default); it is also the format that
/// [`Read`] and [`Write`] are of. For types of your own without serde,
/// derive [`ReadJson`] and [`WriteJson`] and call [`read`] and
/// [`write`](fn@write).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Json;

/// JSON as a [`parso_format::Format`]: a value is read from a
/// [`Reader`] and written into a `String`.
impl parso_format::Format for Json {
    type Reader<'i> = Reader<'i>;
    type Writer = String;
    type WriteError = Error;
}

pub mod grammar;
mod inline;
mod input;
pub mod jsonc;
pub mod pointer;
mod number;
mod read;
mod reader;
mod string;
mod value;
#[cfg(feature = "serde")]
mod with_serde;
mod write;

/// What `#[derive(ReadJson)]` and `#[derive(WriteJson)]` expand to calls
/// of. Not an API: it changes with the derives.
#[doc(hidden)]
pub mod __private {
    pub use crate::grammar::json::grammar as json_grammar;
    pub use crate::number::{parse_f64, write_f32, write_f64, write_i64, write_u64};
    pub use crate::string::{unescape, write_json_string};
    pub use crate::write::room;
    pub use parso_core::error::nearest;
    pub use parso_format::{kind, lang, nest, Fields, FromTextKey, Key, Keys, Rest, TextKey, WriteFields};

    /// A kept pair, `"key": value` as it stood, written back after the
    /// comma it is owed.
    pub fn write_raw(out: &mut String, raw: &[u8]) -> Result<(), crate::Error> {
        let text = std::str::from_utf8(raw)
            .map_err(|_| crate::Error::custom("a kept pair is not UTF-8"))?;
        if !out.ends_with('{') {
            out.push(',');
        }
        out.push_str(text);
        Ok(())
    }

    /// The comma before a pair, where the object has one before it.
    #[inline]
    pub fn comma(out: &mut String) {
        if !out.ends_with('{') {
            out.push(',');
        }
    }
}
