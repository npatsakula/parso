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
//!     #[explicit = 0]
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
//! variant `#[explicit = 0]` is `[0] EXPLICIT`, a tag around the value,
//! and `#[implicit = 0]` is `[0] IMPLICIT`, a tag in place of its own.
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
//! * [`Reader`] is the cursor a [`ReadDer`] written by hand reads from,
//!   and [`Writer`] what a [`WriteDer`] writes into.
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

pub use error::{Error, Result};
pub use grammar::{Class, Tag};
pub use parso_der_derive::{ReadDer, WriteDer};
pub use read::{read, read_prefix, ReadDer};
pub use reader::Reader;
pub use types::{BitString, Explicit, GeneralizedTime, Implicit, Integer, OctetString, Oid, Raw, SetOf, UtcTime, Value};
pub use write::{write, WriteDer, Writer};

mod error;
pub mod grammar;
mod read;
mod reader;
mod types;
mod write;
