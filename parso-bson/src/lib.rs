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
//! of one element. The attributes are the other formats': `#[field =
//! "name"]`, `#[alias = "old"]`, `#[default]`, on the type `#[rename_all
//! = "camelCase"]`, `#[deny_unknown]` and `#[array]`.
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
//!   a document its elements in their order.
//! * [`ObjectId`], [`DateTime`], [`Timestamp`], [`Binary`],
//!   [`Decimal128`] and [`Regex`] are the values that are BSON's own, as
//!   fields of a struct.
//! * [`Reader`] is the cursor a [`Read<'_, Bson>`](crate::Read) written by hand reads from,
//!   and [`Writer`] what a [`Write<Bson>`](crate::Write) writes into.
//! * [`grammar`] is BSON's definition, the tokens and the rules in one
//!   macro call. A length in the input is followed by the lexer made
//!   from it, and every reader here goes by its kinds, so bytes the
//!   grammar refuses are refused by all of them.
//!
//! Not here: a decimal's value, which is its sixteen bytes; the scope
//! of code with a scope, which is held to being a document and is read
//! when asked for; bytes of kind 2, whose inner length is not looked at.
#![forbid(unsafe_code)]

pub use error::{Context, Error, ErrorKind, Expected, Found, LineCol, Open, Result, Segment};
pub use parso_bson_derive::{ReadBson, WriteBson};
pub use parso_core::format::{Format, Key, Read, Write};
pub use read::{read, read_prefix};
pub use reader::{Items, Reader, Record, Token};
pub use value::{Binary, DateTime, Decimal128, Document, ObjectId, Regex, Timestamp, Value};
pub use write::{write, Writer};

/// BSON as a [`Format`]: a value is read from a [`Reader`] and written
/// into a [`Writer`]. A type is read by [`Read<'_, Bson>`] and written
/// by [`Write<Bson>`], which `#[derive(ReadBson)]` and
/// `#[derive(WriteBson)]` write.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bson;

impl Format for Bson {
    type Reader<'i> = Reader<'i>;
    type Writer = Writer;
    type Error = Error;
    type WriteError = Error;
}

mod error;
pub mod grammar;
mod read;
mod reader;
mod value;
mod write;
