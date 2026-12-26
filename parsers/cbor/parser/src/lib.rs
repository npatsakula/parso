//! CBOR on parso.
//!
//! [`read`] and [`write`](fn@write) go between bytes and the types that implement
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
//! name, or under `#[parso(array)]` an array of them in order, and is read
//! from either; an enum is a variant's name and what it holds. That is
//! how `serde` has them, so a type that derives both ways reads what
//! `ciborium` wrote and writes what it reads. A struct's keys are
//! written in the order of their encodings' bytes, sorted when the
//! derive is expanded, which is CBOR's deterministic order (RFC 8949
//! §4.2.1) and costs nothing; `serde` writes them in the fields' order.
//!
//! ```
//! use parso_cbor::{ReadCbor, WriteCbor};
//!
//! #[derive(Debug, PartialEq, ReadCbor, WriteCbor)]
//! struct Player<'a> {
//!     name: &'a str,
//!     #[parso(name = "pts")]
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
//! // The fields in the order of their keys' bytes, CBOR's deterministic
//! // one: `pts`, three bytes, before `name` and `team`, four.
//! assert_eq!(bytes, b"\xa3\x63pts\x09\x64name\x63ada\x64team\x63Red");
//! assert_eq!(parso_cbor::read::<Player>(&bytes)?, ada);
//! # Ok::<(), parso_cbor::Error>(())
//! ```
//!
//! The attributes, `#[parso(...)]` and CBOR's own `#[cbor(...)]`, are in
//! `docs/derive.md`, rendered as `parso::guide::derive`; `#[cbor(key = 1)]`
//! makes a field's key an integer, as COSE and CWT have them.
//!
//! What is written is the format's preferred form: an integer or a
//! length in the fewest bytes, a float in the narrowest of the three
//! widths that holds it, every container with its count. What is read
//! is any form: a wider count, a container that says none, a string in
//! chunks, which a `String` or a `Cow` joins and a `&str` can't be.
//!
//! The core deterministic encoding (RFC 8949 §4.2.1), for bytes to be
//! signed or hashed, is a separate entry, so `write` and `read` cost
//! what they cost: [`write_canonical`] writes a value with every map's
//! keys in the order of their bytes, a `HashMap`'s and a `Value`'s
//! too, and [`read_canonical`] refuses input that is not in it, at the
//! byte that is not; [`canonical`] makes any item's bytes so.
//!
//! ```
//! use std::collections::BTreeMap;
//!
//! // `Ord` puts "aa" first; its encoding, `62 61 61`, is after `61 62`.
//! let m = BTreeMap::from([("aa", 1u8), ("b", 2)]);
//! let bytes = parso_cbor::write_canonical(&m)?;
//! assert_eq!(bytes, b"\xa2\x61b\x02\x62aa\x01");
//! assert_eq!(parso_cbor::read_canonical::<BTreeMap<&str, u8>>(&bytes)?, m);
//! assert!(parso_cbor::read_canonical::<BTreeMap<&str, u8>>(&parso_cbor::write(&m)?).is_err());
//! # Ok::<(), parso_cbor::Error>(())
//! ```
//!
//! A tag before a value is passed over, so a time under tag 1 reads as
//! its number; [`Tagged`] reads and writes the tag with it, [`Required`]
//! is a value that must stand under one tag, and [`Embedded`] an item
//! encoded in a byte string under tag 24.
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
//! which is read as it stands (and refused by [`read_canonical`]); the
//! length-first order of RFC 7049 §3.9 (RFC 8949 §4.2.3), which some
//! protocols ask for in place of the bytewise one.
#![forbid(unsafe_code)]

// The README's example, compiled as a doctest.
#[cfg(doctest)]
#[doc = include_str!("../../README.md")]
struct Readme;

pub use parso_core::error::{Context, Error, ErrorKind, Expected, Found, LineCol, Open, Result, Segment};
pub use parso_record_derive::{ReadCbor, WriteCbor};
pub use parso_format::{Format, Key, Limits, Raw, Read, Record, Spanned, WithRaw, Write};
pub use parso_format::{As, ByFromStr, Got, Parsed, ReadAs, Text, TextAdapter, TextAt, WriteAs};
pub use read::{read, read_prefix, read_prefix_with, read_with};
pub use parso_core::stream::{Buffered, Ends, Prefix};

/// What says where a CBOR value ends as its bytes come, for
/// [`Buffered::with_ends`]: a value is then read once, when it is whole,
/// however slowly its bytes come.
pub fn ends() -> impl Ends + Send {
    parso_core::counted::Walk::new(grammar::cbor::token::scanner())
}

/// `source`'s bytes kept until values are read of them, each value's
/// end found by [`ends`] as they come: the way to read CBOR values
/// off a stream, a value read once, when it is whole.
pub fn buffered<R>(source: R) -> Buffered<R> {
    Buffered::new(source).with_ends(ends())
}
pub use reader::{Items, Reader, Token};
pub use canonical::{canonical, read_canonical, write_canonical};
pub use value::{Embedded, Required, Tagged, Value};
pub use write::{encoded_len, write, write_into, write_to};

/// CBOR as a [`Format`]: a value is read from a [`Reader`] and written
/// into bytes. A type is read by [`Read<'_, Cbor>`] and written by
/// [`Write<Cbor>`], which `#[derive(ReadCbor)]` and
/// `#[derive(WriteCbor)]` write.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cbor;

impl Format for Cbor {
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
        if T::from_null().is_some() && cur.null_next() {
            cur.value::<Option<()>>()?;
            return Ok(T::from_null().expect("checked"));
        }
        let b = cur.bytes()?;
        T::from_bytes(b).ok_or_else(|| Error::mismatch(at, T::wanted(), "bytes of another length, or in chunks"))
    }

    pub fn write_bytes(out: &mut Vec<u8>, bytes: Option<&[u8]>) -> Result<(), Error> {
        match bytes {
            Some(b) => crate::grammar::put::bytes(out, b),
            None => crate::Write::<crate::Cbor>::write(&(), out),
        }
    }

    /// A kept pair's bytes, written back as they were.
    #[inline]
    pub fn write_raw(out: &mut Vec<u8>, raw: &[u8]) -> Result<(), Error> {
        out.extend_from_slice(raw);
        Ok(())
    }
}

mod canonical;
pub mod grammar;
mod read;
mod reader;
mod value;
mod write;
