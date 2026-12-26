//! CBOR on parso.
//!
//! [`read`] and [`write`] go between bytes and the types that implement
//! [`Read`] and [`Write`] for [`Cbor`]: numbers, strings, `Option`, `Vec`,
//! maps, tuples, and [`Value`] for a document of no particular type.
//!
//! ```
//! use std::collections::BTreeMap;
//!
//! let scores = BTreeMap::from([("ada", vec![9u32, 8]), ("bob", vec![7])]);
//! let bytes = parso_cbor::write(&scores)?;
//! assert_eq!(bytes, b"\xa2\x63ada\x82\x09\x08\x63bob\x81\x07");
//!
//! let back: BTreeMap<&str, Vec<u32>> = parso_cbor::read(&bytes)?;
//! assert_eq!(back, scores);
//!
//! // The same map as a stream would send it, saying no counts: each
//! // container runs to a break, `0xff`.
//! let streamed = b"\xbf\x63ada\x9f\x09\x08\xff\x63bob\x9f\x07\xff\xff";
//! assert_eq!(parso_cbor::read::<BTreeMap<&str, Vec<u32>>>(streamed)?, scores);
//!
//! // An error says where it is: the second score is cut off.
//! let e = parso_cbor::read::<BTreeMap<&str, Vec<u32>>>(&bytes[..7]).unwrap_err();
//! assert_eq!(e.to_string(), "the input ends 1 item short of this container's count at byte 5");
//! # Ok::<(), parso_cbor::Error>(())
//! ```
//!
//! A type of your own derives both. A struct is a map of its fields by
//! name, or under `#[array]` an array of them in order, and is read
//! from either; an enum is a variant's name and what it holds. That is
//! how `serde` has them, so a type that derives both ways reads what
//! `ciborium` wrote and writes what it reads.
//!
//! ```
//! use parso_cbor::{ReadCbor, WriteCbor};
//!
//! #[derive(Debug, PartialEq, ReadCbor, WriteCbor)]
//! struct Player<'a> {
//!     name: &'a str,
//!     #[field = "pts"]
//!     points: u32,
//!     team: Option<Team>,
//! }
//!
//! #[derive(Debug, PartialEq, ReadCbor, WriteCbor)]
//! enum Team {
//!     Red,
//!     Other { colour: String },
//! }
//!
//! let ada = Player { name: "ada", points: 9, team: Some(Team::Red) };
//! let bytes = parso_cbor::write(&ada)?;
//! assert_eq!(bytes, b"\xa3\x64name\x63ada\x63pts\x09\x64team\x63Red");
//! assert_eq!(parso_cbor::read::<Player>(&bytes)?, ada);
//! # Ok::<(), parso_cbor::Error>(())
//! ```
//!
//! The attributes: `#[field = "name"]` on a field or a variant,
//! `#[alias = "name"]` for another name a field is read by, `#[default]`
//! for a field that may be absent, and on the type `#[rename_all =
//! "camelCase"]`, `#[array]` and `#[deny_unknown]`.
//!
//! What is written is the format's preferred form: an integer or a
//! length in the fewest bytes, a float in the narrowest of the three
//! widths that holds it, every container with its count. What is read
//! is any form: a wider count, a container that says none, a string in
//! chunks, which a `String` or a `Cow` joins and a `&str` can't be.
//!
//! A tag before a value is passed over, so a time under tag 1 reads as
//! its number; [`Tagged`] reads and writes the tag with it.
//!
//! ```
//! use parso_cbor::Tagged;
//!
//! let time = b"\xc1\x1a\x51\x4b\x67\xb0";
//! assert_eq!(parso_cbor::read::<u32>(time)?, 1_363_896_240);
//! assert_eq!(parso_cbor::read::<Tagged<u32>>(time)?, Tagged(1, 1_363_896_240));
//! assert_eq!(parso_cbor::write(&Tagged(1, 1_363_896_240u32))?, time);
//! # Ok::<(), parso_cbor::Error>(())
//! ```
//!
//! What else is here:
//!
//! * [`Value`] borrows its strings and bytes from the input where they
//!   stand whole in it.
//! * [`Reader`] is the cursor a [`Read<'_, Cbor>`](crate::Read) written by hand reads from.
//! * [`grammar`] is CBOR's definition, the tokens and the rules in one
//!   macro call. A length or a count in the input is followed by the
//!   lexer made from it, and every reader here goes by its kinds, so
//!   bytes the grammar refuses are refused by all of them.
//!
//! Not here: a tuple or an enum's variant that says no count, which is
//! refused; big numbers, tags 2 and 3, which are a tag and bytes like
//! any other; a simple value written in two bytes that one would hold,
//! which is read as it stands; the order of a map's keys, which is the
//! writer's.
#![forbid(unsafe_code)]

pub use error::{Context, Error, ErrorKind, Expected, Found, LineCol, Open, Result, Segment};
pub use parso_cbor_derive::{ReadCbor, WriteCbor};
pub use parso_core::format::{Format, Key, Read, Write};
pub use read::{read, read_prefix};
pub use reader::{Items, Reader, Record, Token};
pub use value::{Tagged, Value};
pub use write::write;

/// CBOR as a [`Format`]: a value is read from a [`Reader`] and written
/// into bytes. A type is read by [`Read<'_, Cbor>`] and written by
/// [`Write<Cbor>`], which `#[derive(ReadCbor)]` and
/// `#[derive(WriteCbor)]` write.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cbor;

impl Format for Cbor {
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
