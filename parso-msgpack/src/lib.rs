//! MessagePack on parso.
//!
//! [`read`] and [`write`] go between bytes and the types that implement
//! [`Read`] and [`Write`] for [`Msgpack`]: numbers, strings, `Option`,
//! `Vec`, maps, tuples, and [`Value`] for a document of no particular
//! type.
//!
//! ```
//! use std::collections::BTreeMap;
//!
//! let scores = BTreeMap::from([("ada", vec![9u32, 8]), ("bob", vec![7])]);
//! let bytes = parso_msgpack::write(&scores)?;
//! assert_eq!(bytes, b"\x82\xa3ada\x92\x09\x08\xa3bob\x91\x07");
//!
//! let back: BTreeMap<&str, Vec<u32>> = parso_msgpack::read(&bytes)?;
//! assert_eq!(back, scores);
//!
//! // An error says where it is: the second score is cut off.
//! let e = parso_msgpack::read::<BTreeMap<&str, Vec<u32>>>(&bytes[..7]).unwrap_err();
//! assert_eq!(e.to_string(), "the input ends 1 item short of this container's count at byte 5");
//! # Ok::<(), parso_msgpack::Error>(())
//! ```
//!
//! A type of your own derives both. A struct is a map of its fields by
//! name, or under `#[array]` an array of them in order, and is read
//! from either; an enum is a variant's name and what it holds.
//!
//! ```
//! use parso_msgpack::{ReadMsgpack, WriteMsgpack};
//!
//! #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
//! struct Player<'a> {
//!     name: &'a str,
//!     #[field = "pts"]
//!     points: u32,
//!     team: Option<Team>,
//! }
//!
//! #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
//! enum Team {
//!     Red,
//!     Other { colour: String },
//! }
//!
//! let ada = Player { name: "ada", points: 9, team: Some(Team::Red) };
//! let bytes = parso_msgpack::write(&ada)?;
//! assert_eq!(bytes, b"\x83\xa4name\xa3ada\xa3pts\x09\xa4team\xa3Red");
//! assert_eq!(parso_msgpack::read::<Player>(&bytes)?, ada);
//! # Ok::<(), parso_msgpack::Error>(())
//! ```
//!
//! The attributes: `#[field = "name"]` on a field or a variant,
//! `#[alias = "name"]` for another name a field is read by, `#[default]`
//! for a field that may be absent, and on the type `#[rename_all =
//! "camelCase"]`, `#[array]` and `#[deny_unknown]`.
//!
//! What else is here:
//!
//! * [`Value`] borrows its strings and bytes from the input.
//! * [`Reader`] is the cursor a [`Read<'_, Msgpack>`](crate::Read) written by hand reads from.
//! * [`grammar`] is MessagePack's definition, the tokens and the rules
//!   in one macro call. A length or a count in the input is followed by
//!   the lexer made from it, and every reader here goes by its kinds, so
//!   bytes the grammar refuses are refused by all of them.

#![forbid(unsafe_code)]

pub use error::{Context, Error, ErrorKind, Expected, Found, LineCol, Open, Result, Segment};
pub use parso_core::format::{Format, Key, Read, Write};
pub use parso_msgpack_derive::{ReadMsgpack, WriteMsgpack};
pub use read::{read, read_prefix};
pub use reader::{Reader, Record, Token};
pub use value::Value;
pub use write::write;

/// MessagePack as a [`Format`]: a value is read from a [`Reader`] and
/// written into bytes. A type is read by [`Read<'_, Msgpack>`] and
/// written by [`Write<Msgpack>`], which `#[derive(ReadMsgpack)]` and
/// `#[derive(WriteMsgpack)]` write.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Msgpack;

impl Format for Msgpack {
    type Reader<'i> = Reader<'i>;
    type Writer = Vec<u8>;
    type Error = Error;
    type WriteError = Error;
}

mod error;
pub mod grammar;
mod read;
mod reader;
mod value;
mod write;
