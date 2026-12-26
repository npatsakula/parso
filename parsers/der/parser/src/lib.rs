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
//! there, by its tag. `#[der(default)]` (or `default = <expr>`) is
//! `DEFAULT`: left out of the bytes where it has that value, and
//! refused where it is written with it (X.690 §11.5).
//!
//! An enum whose variants say `#[der(oid = "1.2.840.10045.2.1")]` is a
//! choice by object identifier, `SEQUENCE { OBJECT IDENTIFIER, … }` as an
//! `AlgorithmIdentifier` is: each variant its identifier and what follows
//! it, none or one value, a last variant `(Oid, T)` taking any other.
//! [`oid!`] is an identifier made at compile time, a constant.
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
//!   tag as a type, for where there is no field to put it on. A
//!   `SetOf` is written in the order of its elements' bytes and refused
//!   where it is read in another (X.690 §11.6).
//! * The character strings, each under its own tag and held to its
//!   alphabet: [`Utf8String`], [`PrintableString`], [`Ia5String`],
//!   [`NumericString`], [`VisibleString`] borrowed as text, and
//!   [`BmpString`], [`UniversalString`], [`TeletexString`] as bytes made
//!   text on asking.
//! * [`x509`]: certificates as RFC 5280 has them, read borrowed and
//!   written back to their bytes — the names, the validity as
//!   `SystemTime`, the key, the extensions with `basicConstraints`,
//!   `keyUsage` and `subjectAltName` decoded — and PEM.
//! * [`Raw`] is one value of any kind, whole, its bytes: `ANY`, a
//!   string that may be of several kinds, and what a signature is made
//!   over. [`Value`] is any value as a tree.
//! * [`Reader`] is the cursor a [`Read<'_, Der>`](Read) written by hand
//!   reads from, and [`Writer`] what a [`Write<Der>`](Write) writes into.
//!   [`At`] is DER's own beside them: the tags a value of a type stands
//!   under, [`Tags`], which an `Option` and a choice go by.
//! * [`grammar`] is DER's definition, the tokens and the rule in one
//!   macro call. The lexer made from it follows a value's length, and
//!   takes a length and a tag's number written the one way DER has
//!   them, the shortest, so BER that is not DER is refused by every
//!   reader here.
//!
//! Not here: a signature's or a chain's checking; the other
//! extensions decoded (each is its bytes, [`x509::Extension::value_as`]
//! reads them as a type of one's own); BER, the encodings DER is one of.
#![forbid(unsafe_code)]

// The README's example, compiled as a doctest.
#[cfg(doctest)]
#[doc = include_str!("../../README.md")]
struct Readme;

// The derives name the crate by its name, as its users do, here too.
extern crate self as parso_der;

pub use parso_core::error::{Context, Error, ErrorKind, Expected, Found, LineCol, Open, Result, Segment};
pub use grammar::{Class, Tag};
pub use parso_format::{As, ByFromStr, Got, Parsed, ReadAs, Text, TextAdapter, TextAt, WriteAs};
pub use parso_format::{Format, Limits, Raw, Read, Spanned, WithRaw, Write};
pub use parso_der_derive::{ReadDer, WriteDer};
pub use read::{read, read_prefix, read_prefix_with, read_with, At, OwnTag, Tags};
pub use parso_core::stream::{Buffered, Prefix};
pub use reader::Reader;
pub use strings::{BmpString, Ia5String, NumericString, PrintableString, TeletexString, UniversalString, Utf8String, VisibleString};
pub use types::{BitString, Explicit, GeneralizedTime, Implicit, Integer, OctetString, Oid, SetOf, UtcTime, Value};
pub use write::{encoded_len, write, write_into, write_to, Writer};

/// DER as a [`Format`]: a value is read from a [`Reader`] and written
/// into a [`Writer`]. A type is read by [`Read<'_, Der>`] and, to be
/// `OPTIONAL` or a choice's variant, [`At`]; it is written by
/// [`Write<Der>`]. `#[derive(ReadDer)]` writes the first two and
/// `#[derive(WriteDer)]` the last.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Der;

impl Format for Der {
    const LIMITS: parso_format::Limits = parso_format::Limits::COUNTED;
    type Reader<'i> = Reader<'i>;
    type Writer = Writer;
    type WriteError = Error;
}

/// What derived code names and nothing else should.
#[doc(hidden)]
pub mod __private {
    use crate::{Error, ErrorKind, Oid, Tags};
    pub use crate::read::Context;
    pub use crate::types::{oid_encode, oid_len};

    /// Compile-time assertion that `T` carries its own ASN.1 tag (not a
    /// `CHOICE` or `ANY`), required for `IMPLICIT` tagging.
    #[inline(always)]
    pub fn assert_own_tag<T: crate::OwnTag>() {}

    /// A field written with its `DEFAULT` value, which DER leaves out.
    #[cold]
    pub fn written_default(at: usize) -> Error {
        Error::syntax(at, "no value equal to the field's DEFAULT, which DER leaves out (X.690 §11.5)", "that value written")
    }

    /// Whether the `k`th of a struct's fields (`sequence`) or a choice's
    /// variants is any value and not the last: an optional field's, or a
    /// variant's, would take what comes after it.
    pub const fn any_before_end(tags: &[Tags], k: usize, sequence: bool) -> bool {
        tags[k].is_any() && k + 1 < tags.len() && (!sequence || tags[k].may_be_absent())
    }

    /// Whether a value of the `k`th could be read as one before it: in a
    /// struct, an OPTIONAL or DEFAULT field of the run right before it;
    /// in a choice, any variant before it but one of any value, said at
    /// itself, and a last one of any value, which takes the others' rest.
    pub const fn meets_before(tags: &[Tags], k: usize, sequence: bool) -> bool {
        let mut i = k;
        while i > 0 && (!sequence || tags[i - 1].may_be_absent()) {
            i -= 1;
            if !tags[i].is_any() && (sequence || !tags[k].is_any()) && tags[i].meet(&tags[k]) {
                return true;
            }
        }
        false
    }

    /// An identifier no variant of a choice by one has.
    #[cold]
    pub fn unknown_oid(at: usize, oid: &Oid<'_>) -> Error {
        Error::at(at, ErrorKind::Unknown { what: "object identifier", name: oid.to_string(), nearest: None, of: None })
    }
}

pub mod grammar;
mod read;
mod reader;
mod strings;
mod types;
mod write;
pub mod x509;
