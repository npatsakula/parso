//! DER, ASN.1's distinguished encoding, read into Rust types and
//! written from them: certificates, keys, signatures.
//!
//! ```
//! use parso_der::{Oid, ReadDer, WriteDer};
//!
//! // AlgorithmIdentifier ::= SEQUENCE { algorithm OBJECT IDENTIFIER, parameters ANY OPTIONAL }
//! #[derive(ReadDer, WriteDer, Debug, PartialEq)]
//! struct Algorithm<'a> {
//!     algorithm: Oid<'a>,
//!     parameters: Option<()>,
//! }
//!
//! // Signed ::= SEQUENCE { version [0] EXPLICIT INTEGER OPTIONAL, serial INTEGER, by Algorithm }
//! #[derive(ReadDer, WriteDer, Debug, PartialEq)]
//! struct Signed<'a> {
//!     #[der(explicit = 0)]
//!     version: Option<u8>,
//!     serial: u64,
//!     by: Algorithm<'a>,
//! }
//!
//! let sha256_with_rsa = Oid::new(&[1, 2, 840, 113549, 1, 1, 11]).unwrap();
//! let signed = Signed { version: Some(2), serial: 77, by: Algorithm { algorithm: sha256_with_rsa, parameters: Some(()) } };
//! let bytes = parso_der::write(&signed)?;
//! assert_eq!(bytes[..7], [0x30, 0x17, 0xA0, 0x03, 0x02, 0x01, 0x02]);
//! assert_eq!(parso_der::read::<Signed>(&bytes)?, signed);
//! assert_eq!(signed.by.algorithm.to_string(), "1.2.840.113549.1.1.11");
//! # Ok::<(), parso_der::Error>(())
//! ```
//!
//! A struct is a `SEQUENCE` of its fields in the order written, and
//! an enum a `CHOICE`, each variant holding one value. On a field or a
//! variant `#[der(explicit = 0)]` is `[0] EXPLICIT`, a tag around the value,
//! and `#[der(implicit = 0)]` is `[0] IMPLICIT`, a tag in place of its own.
//! An `Option` is `OPTIONAL`: there if a value of its type stands
//! there, by its tag.
//!
//! The std types: an integer is an `INTEGER` of any width up to 128
//! bits, a `bool` a `BOOLEAN`, `()` is `NULL`, a `String` and a `&str`
//! a `UTF8String`, read from a `PrintableString` and an `IA5String`
//! too, a `Vec` a `SEQUENCE OF`, a tuple a `SEQUENCE`.
//!
//! What else is here:
//!
//! * [`Integer`], [`OctetString`], [`BitString`], [`Oid`], [`UtcTime`],
//!   [`GeneralizedTime`] and [`SetOf`] are the values that are ASN.1's
//!   own, borrowed from the input; [`Explicit`] and [`Implicit`] are a
//!   tag as a type, for where there is no field to put it on.
//! * [`Raw`] is one value of any kind, whole, its bytes: `ANY`, a
//!   string that may be of several kinds, and what a signature is made
//!   over. [`Value`] is any value as a tree.
//! * [`Reader`] is the cursor a [`Read<'_, Der>`](Read) written by hand
//!   reads from, and [`Writer`] what a [`Write<Der>`](Write) writes into.
//!   [`At`] is DER's own beside them: whether a value of a type stands
//!   at the cursor, which an `Option` and a choice go by.
//! * [`grammar`] is DER's definition, the tokens and the rule in one
//!   macro call. The lexer made from it follows a value's length, and
//!   takes a length and a tag's number written the one way DER has
//!   them, the shortest, so BER that is not DER is refused by every
//!   reader here.
//!
//! Not here: a default, a field left out when it has the value the
//! type says, which is an `Option` to this crate; a set's order, which
//! is written and not required of what is read; a time's date, which
//! is its text; the strings that are not ASCII or UTF-8.
#![forbid(unsafe_code)]

pub use error::{Context, Error, ErrorKind, Expected, Found, LineCol, Open, Result, Segment};
pub use grammar::{Class, Tag};
pub use parso_core::format::{Format, Limits, Read, Write};
pub use parso_der_derive::{ReadDer, WriteDer};
pub use read::{read, read_prefix, read_prefix_with, read_with, At, OwnTag};
pub use parso_core::stream::{Buffered, Prefix};
pub use reader::Reader;
pub use types::{BitString, Explicit, GeneralizedTime, Implicit, Integer, OctetString, Oid, Raw, SetOf, UtcTime, Value};
pub use write::{encoded_len, write, write_into, write_to, Writer};

/// DER as a [`Format`]: a value is read from a [`Reader`] and written
/// into a [`Writer`]. A type is read by [`Read<'_, Der>`] and, to be
/// `OPTIONAL` or a choice's variant, [`At`]; it is written by
/// [`Write<Der>`]. `#[derive(ReadDer)]` writes the first two and
/// `#[derive(WriteDer)]` the last.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Der;

impl Format for Der {
    /// Containers nest 512 deep, the counted lexer's default.
    const LIMITS: parso_core::format::Limits = parso_core::format::Limits { depth: parso_core::counted::CountedLexer::DEFAULT_MAX_DEPTH };
    type Reader<'i> = Reader<'i>;
    type Writer = Writer;
    type Error = Error;
    type WriteError = Error;
}

mod error;
pub mod grammar;
mod read;
mod reader;
mod types;
mod write;
