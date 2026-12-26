//! BSON, read into Rust types and written from them.
//!
//! ```
//! use parso_bson::{ReadBson, WriteBson};
//!
//! #[derive(ReadBson, WriteBson, Debug, PartialEq)]
//! struct User<'a> {
//!     name: &'a str,
//!     logins: Vec<u32>,
//!     email: Option<String>,
//! }
//!
//! let user = User { name: "ada", logins: vec![3, 9], email: None };
//! let bytes = parso_bson::write(&user)?;
//! assert_eq!(parso_bson::read::<User>(&bytes)?, user);
//! # Ok::<(), parso_bson::Error>(())
//! ```
//!
//! A document is the one value that stands by itself, so what is read
//! and written at the top is a struct, a map, or a [`Value`].
//!
//! A struct is a document of its fields by name, and is read from one
//! with its elements in any order; an enum is written as `serde` writes
//! one, a variant of no fields as its name and any other as a document
//! of one element. The attributes, `#[parso(...)]` and BSON's own
//! `#[bson(...)]`, are in `docs/derive.md`, rendered as
//! `parso::guide::derive`.
//!
//! An integer is 32 bits where the type is at most that and 64 where it
//! is wider, and is read from either; one that does not fit 64 bits
//! with a sign is refused when it is written. `None` is null. A `Vec` is
//! an array, its elements' names the numbers of their places, which are
//! written and not looked at when read.
//!
//! What else is here:
//!
//! * [`Value`] is any value, its text and bytes borrowed from the input,
//!   a document its elements in their order, code with a scope
//!   [`JavaScriptWithScope::new`] holds to one document.
//! * [`ObjectId`], [`DateTime`], [`Timestamp`], [`Binary`],
//!   [`Decimal128`], [`Regex`] and [`Uuid`] are the values that are
//!   BSON's own, as fields of a struct: an id made (`ObjectId::new`, laid
//!   out as the spec has it) and read for its time and hex, a date to and
//!   from `SystemTime` and RFC 3339, a decimal to and from its text as the
//!   spec has it, a UUID as bytes of subtype 4. An id or a UUID made here
//!   is unique and not unguessable: its bits are not from a generator
//!   made for secrets, so neither is a token, a session id or a key.
//! * [`doc!`] and [`bson!`] write a [`Value`] as JSON is written.
//! * [`project`] reads some fields of a document, borrowed from it as
//!   [`read`] borrows, the rest passed over by their lengths and the walk
//!   ended where every field asked for is found.
//! * `extjson` (the feature of that name) is MongoDB's Extended JSON, both
//!   forms, written and read through `parso-json`.
//! * [`Reader`] is the cursor a [`Read<'_, Bson>`](crate::Read) written by hand reads from,
//!   and [`Writer`] what a [`Write<Bson>`](crate::Write) writes into.
//! * [`grammar`] is BSON's definition, the tokens and the rules in one
//!   macro call. A length in the input is followed by the lexer made
//!   from it, and every reader here goes by its kinds, so bytes the
//!   grammar refuses are refused by all of them.
//!
//! Not here: a decimal's arithmetic; the scope of code with a scope,
//! which is held to being a document and is read when asked for; bytes
//! of kind 2, whose inner length is not looked at; Extended JSON's legacy
//! forms of version 1.
#![forbid(unsafe_code)]

// The README's example, compiled as a doctest.
#[cfg(doctest)]
#[doc = include_str!("../../README.md")]
struct Readme;

pub use parso_core::error::{Context, Error, ErrorKind, Expected, Found, LineCol, Open, Result, Segment};
pub use parso_record_derive::{ReadBson, WriteBson};
pub use parso_format::{Format, Key, Limits, Read, Record, Spanned, Write};
pub use parso_format::{As, ByFromStr, Got, Parsed, ReadAs, Text, TextAdapter, TextAt, WriteAs};
pub use read::{read, read_prefix, read_prefix_with, read_with};
pub use parso_core::stream::{Buffered, Prefix};
pub use reader::{Items, Reader, Token};
pub use own::Uuid;
pub use project::project;
pub use value::{Binary, DateTime, Decimal128, Document, JavaScriptWithScope, ObjectId, Regex, Timestamp, Value};
pub use write::{encoded_len, write, write_into, write_to, Container, Writer};

/// BSON as a [`Format`]: a value is read from a [`Reader`] and written
/// into a [`Writer`]. A type is read by [`Read<'_, Bson>`] and written
/// by [`Write<Bson>`], which `#[derive(ReadBson)]` and
/// `#[derive(WriteBson)]` write.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bson;

impl Format for Bson {
    const LIMITS: parso_format::Limits = parso_format::Limits::COUNTED;
    type Reader<'i> = Reader<'i>;
    type Writer = Writer;
    type WriteError = Error;
}

/// What derived code names and nothing else should.
#[doc(hidden)]
pub mod __private {
    pub use parso_format::{kind, Fields, FromBytes, Keys, Rest, ToBytes, WriteFields};
    use crate::{Error, Reader};

    /// A byte string, binary of the generic subtype, or a null where
    /// the type has one.
    pub fn read_bytes<'i, T: FromBytes<'i>>(cur: &mut Reader<'i>) -> Result<T, Error> {
        let at = cur.pos();
        let bin: Option<crate::Binary<'i>> = match T::from_null() {
            Some(_) => cur.value()?,
            None => Some(cur.value()?),
        };
        match bin {
            None => Ok(T::from_null().expect("a null read where the type has one")),
            Some(b) => T::from_bytes(b.bytes).ok_or_else(|| Error::mismatch(at, T::wanted(), "bytes of another length")),
        }
    }

    pub fn write_bytes(out: &mut crate::Writer, bytes: Option<&[u8]>) -> Result<(), Error> {
        match bytes {
            Some(b) => crate::grammar::put::binary(out, 0, b),
            None => crate::Write::<crate::Bson>::write(&(), out),
        }
    }

    /// A kept element's bytes, written back as they were.
    #[inline]
    pub fn write_raw(out: &mut crate::Writer, raw: &[u8]) -> Result<(), Error> {
        out.raw_element(raw)
    }
}

mod doc;
#[cfg(feature = "extjson")]
pub mod extjson;
pub mod grammar;
mod own;
mod project;
mod read;
mod reader;
mod value;
mod write;
