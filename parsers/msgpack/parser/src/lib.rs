//! MessagePack on parso.
//!
//! [`read`] and [`write`](fn@write) go between bytes and the types that implement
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
//! name, or under `#[parso(array)]` an array of them in order, and is read
//! from either; an enum is a variant's name and what it holds.
//!
//! ```
//! use parso_msgpack::{ReadMsgpack, WriteMsgpack};
//!
//! #[derive(Debug, PartialEq, ReadMsgpack, WriteMsgpack)]
//! struct Player<'a> {
//!     name: &'a str,
//!     #[parso(name = "pts")]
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
//! The attributes, `#[parso(...)]` and MessagePack's own
//! `#[msgpack(...)]`, are in `docs/derive.md`, rendered as
//! `parso::guide::derive`; MessagePack's alone is `ext = n`, below.
//!
//! What else is here:
//!
//! * [`Value`] borrows its strings and bytes from the input.
//! * [`Ext`] is an extension, its type and its data borrowed;
//!   [`Timestamp`] the spec's, type -1, in the narrowest of its three
//!   widths, and a `SystemTime` reads and writes as one. A newtype of
//!   bytes under `#[msgpack(ext = 7)]` (or `#[parso(ext = 7)]`, which
//!   the other formats' derives pass over, the newtype being its bytes
//!   there) is an extension of its type:
//!
//! ```
//! use parso_msgpack::{ReadMsgpack, WriteMsgpack};
//!
//! #[derive(ReadMsgpack, WriteMsgpack, Debug, PartialEq)]
//! #[msgpack(ext = 7)]
//! struct Point(Vec<u8>);
//!
//! let bytes = parso_msgpack::write(&Point(vec![1, 2]))?;
//! assert_eq!(bytes, b"\xd5\x07\x01\x02");
//! assert_eq!(parso_msgpack::read::<Point>(&bytes)?, Point(vec![1, 2]));
//!
//! let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1);
//! assert_eq!(parso_msgpack::write(&at)?, b"\xd6\xff\x00\x00\x00\x01");
//! # Ok::<(), parso_msgpack::Error>(())
//! ```
//! * [`Reader`] is the cursor a [`Read<'_, Msgpack>`](crate::Read) written by hand reads from.
//! * [`grammar`] is MessagePack's definition, the tokens and the rules
//!   in one macro call. A length or a count in the input is followed by
//!   the lexer made from it, and every reader here goes by its kinds, so
//!   bytes the grammar refuses are refused by all of them.

#![forbid(unsafe_code)]

// The README's example, compiled as a doctest.
#[cfg(doctest)]
#[doc = include_str!("../../README.md")]
struct Readme;

pub use parso_core::error::{Context, Error, ErrorKind, Expected, Found, LineCol, Open, Result, Segment};
pub use parso_format::{Format, Key, Limits, Raw, Read, Record, Spanned, WithRaw, Write};
pub use parso_format::{As, ByFromStr, Got, Parsed, ReadAs, Text, TextAdapter, TextAt, WriteAs};
pub use parso_record_derive::{ReadMsgpack, WriteMsgpack};
pub use read::{read, read_prefix, read_prefix_with, read_with};
pub use parso_core::stream::{Buffered, Ends, Prefix};

/// What says where a MessagePack value ends as its bytes come, for
/// [`Buffered::with_ends`]: a value is then read once, when it is whole,
/// however slowly its bytes come.
pub fn ends() -> impl Ends + Send {
    parso_core::counted::Walk::new(grammar::msgpack::token::scanner())
}

/// `source`'s bytes kept until values are read of them, each value's
/// end found by [`ends`] as they come: the way to read MessagePack values
/// off a stream, a value read once, when it is whole.
pub fn buffered<R>(source: R) -> Buffered<R> {
    Buffered::new(source).with_ends(ends())
}
pub use reader::{Reader, Token};
pub use ext::{Ext, Timestamp};
pub use value::{Integer, Value};
pub use write::{encoded_len, write, write_into, write_to};

/// MessagePack as a [`Format`]: a value is read from a [`Reader`] and
/// written into bytes. A type is read by [`Read<'_, Msgpack>`] and
/// written by [`Write<Msgpack>`], which `#[derive(ReadMsgpack)]` and
/// `#[derive(WriteMsgpack)]` write.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Msgpack;

impl Format for Msgpack {
    const LIMITS: parso_format::Limits = parso_format::Limits::COUNTED;
    type Reader<'i> = Reader<'i>;
    type Writer = Vec<u8>;
    type WriteError = Error;
}

/// What derived code names and nothing else should.
#[doc(hidden)]
pub mod __private {
    pub use parso_format::{kind, nest, Fields, FromBytes, Keys, Rest, ToBytes, WriteFields};
    use crate::{Error, Reader};

    /// A byte string, or a null where the type has one.
    pub fn read_bytes<'i, T: FromBytes<'i>>(cur: &mut Reader<'i>) -> Result<T, Error> {
        let at = cur.pos();
        let bytes: Option<&'i [u8]> = match T::from_null() {
            Some(_) => cur.value()?,
            None => Some(cur.value()?),
        };
        match bytes {
            None => Ok(T::from_null().expect("a null read where the type has one")),
            Some(b) => T::from_bytes(std::borrow::Cow::Borrowed(b)).ok_or_else(|| Error::mismatch(at, T::wanted(), "bytes of another length")),
        }
    }

    pub fn write_bytes(out: &mut Vec<u8>, bytes: Option<&[u8]>) -> Result<(), Error> {
        match bytes {
            Some(b) => crate::grammar::put::bytes(out, b),
            None => crate::Write::<crate::Msgpack>::write(&(), out),
        }
    }

    /// The data of an extension of type `kind`, as a newtype under
    /// `ext = kind` holds it.
    pub fn read_ext<'i, T: FromBytes<'i>>(cur: &mut Reader<'i>, kind: i8) -> Result<T, Error> {
        let (at, found, data) = crate::ext::next_ext(cur, "an extension")?;
        if found != kind {
            return Err(Error::mismatch(at, format!("an extension of type {kind}"), format!("one of type {found}")));
        }
        T::from_bytes(std::borrow::Cow::Borrowed(data)).ok_or_else(|| Error::mismatch(at, T::wanted(), "data of another length"))
    }

    pub fn write_ext(out: &mut Vec<u8>, kind: i8, data: Option<&[u8]>) -> Result<(), Error> {
        match data {
            Some(d) => crate::grammar::put::ext(out, kind, d),
            None => Err(Error::custom("an extension's data is bytes, and this is none")),
        }
    }

    /// A kept pair's bytes, written back as they were.
    #[inline]
    pub fn write_raw(out: &mut Vec<u8>, raw: &[u8]) -> Result<(), Error> {
        out.extend_from_slice(raw);
        Ok(())
    }
}

mod ext;
pub mod grammar;
mod read;
mod reader;
mod value;
mod write;
