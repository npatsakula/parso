//! The protobuf wire format, read into Rust types and written from
//! them, with no `.proto` file and no code made from one: a message
//! is a struct.
//!
//! ```
//! use parso_protobuf::{ReadProto, WriteProto};
//! use std::collections::BTreeMap;
//!
//! // message Person {
//! //   string name = 1; int32 age = 2; repeated string emails = 3;
//! //   Address home = 4; map<string, uint64> visits = 7;
//! // }
//! #[derive(ReadProto, WriteProto, Debug, PartialEq)]
//! struct Person<'a> {
//!     #[parso(key = 1)]
//!     name: &'a str,
//!     #[parso(key = 2)]
//!     age: i32,
//!     #[parso(key = 3)]
//!     emails: Vec<&'a str>,
//!     #[parso(key = 4)]
//!     home: Option<Address<'a>>,
//!     #[parso(key = 7)]
//!     visits: BTreeMap<&'a str, u64>,
//! }
//!
//! #[derive(ReadProto, WriteProto, Debug, PartialEq)]
//! struct Address<'a> {
//!     city: &'a str,
//!     zip: u32,
//! }
//!
//! let ada = Person {
//!     name: "ada",
//!     age: 36,
//!     emails: vec!["ada@example.org"],
//!     home: Some(Address { city: "London", zip: 0 }),
//!     visits: BTreeMap::from([("library", 3)]),
//! };
//! let bytes = parso_protobuf::write(&ada);
//! assert_eq!(bytes[..7], [0x0A, 3, b'a', b'd', b'a', 0x10, 36]);
//! assert_eq!(parso_protobuf::read::<Person>(&bytes)?, ada);
//! # Ok::<(), parso_protobuf::Error>(())
//! ```
//!
//! A field's number is `#[parso(key = 7)]` on every field, or on none and
//! then its place, the first 1, as `Address`'s are. What a field is
//! written as is its type's to say:
//!
//! | a field of | is |
//! |---|---|
//! | `i32`, `i64`, `u32`, `u64`, `bool` | `int32`, `int64`, `uint32`, `uint64`, `bool` |
//! | [`Sint<i32>`](Sint), `Sint<i64>` | `sint32`, `sint64` |
//! | [`Fixed<u32>`](Fixed), `Fixed<u64>`, `Fixed<i32>`, `Fixed<i64>` | `fixed32`, `fixed64`, `sfixed32`, `sfixed64` |
//! | `f32`, `f64` | `float`, `double` |
//! | `String`, `&str`, `Cow<str>` | `string` |
//! | `Vec<u8>`, `&[u8]` | `bytes` |
//! | a struct that derives, in an `Option` or a `Box` in one | a message |
//! | an enum of names that derives | an `enum`, each variant its discriminant; open with a variant `Unknown(i32)` |
//! | `Option<T>` | `optional`: written where it is `Some`, a zero too |
//! | `Vec<T>` | `repeated`, numbers packed |
//! | `HashMap<K, V>`, `BTreeMap<K, V>` | `map<K, V>` |
//! | `Option` of an enum whose variants hold a value each, under `#[proto(oneof)]` | `oneof` |
//!
//! A field that is not an `Option` is written where it is not zero or
//! empty, and read as that where it is not there. A number the struct
//! has no field for is passed over. A `&str` and a `&[u8]` borrow the
//! input.
//!
//! What else is here:
//!
//! * [`Field`] and [`Value`] are a message read with no schema, a
//!   `Vec<Field>`: each field's number and what its bytes say it is.
//! * [`Reader`] is the cursor a [`Read<'_, Proto>`](Read) and a
//!   [`Merge`] written by hand read
//!   from, and [`ReadField`], [`ReadValue`], [`WriteField`] and
//!   [`WriteValue`] what a type of your own is a field by.
//! * [`grammar`] is the format's definition, the tokens and the rule
//!   in one macro call. A field is one token; a field of bytes that
//!   the struct says is a message is entered, and its bytes are then
//!   lexed as fields.
//!
//! Not here: a `.proto` file read, the types being the schema; a
//! group as a type, which is passed over, each end held to its start;
//! the fields a struct has no place for, which are not kept; an
//! enum's number that is no variant, which is refused; a default
//! other than zero; a message of a `oneof` that stands twice is the
//! second, where a message field that stands twice is the fields of
//! both.
#![forbid(unsafe_code)]

pub use error::{Context, Error, ErrorKind, Expected, Found, LineCol, Open, Result, Segment};
pub use parso_core::format::{Format, Limits, Read, Write};
pub use parso_protobuf_derive::{ReadProto, WriteProto};
pub use parso_core::stream::{Buffered, Prefix};
pub use read::{read, read_delimited, read_delimited_with, read_with, Merge, ReadField, ReadOneof, ReadValue};
pub use reader::Reader;
pub use types::{Field, Fixed, Sint, Value};
pub use write::{encoded_len, write, write_delimited, write_into, write_to, WriteField, WriteOneof, WriteValue};

/// Protocol Buffers as a [`Format`]: a message is read from a [`Reader`]
/// and written into bytes. A message is read by [`Read<'_, Proto>`] and,
/// to be a field's value, [`Merge`]; it is written by [`Write<Proto>`],
/// which does not fail. `#[derive(ReadProto)]` writes the first two and
/// `#[derive(WriteProto)]` the last. A field's type is read and written
/// by [`ReadField`], [`ReadValue`], [`WriteField`] and [`WriteValue`],
/// which are this format's alone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Proto;

impl Format for Proto {
    /// Containers nest 512 deep, the counted lexer's default.
    const LIMITS: parso_core::format::Limits = parso_core::format::Limits { depth: parso_core::counted::CountedLexer::DEFAULT_MAX_DEPTH };
    type Reader<'i> = Reader<'i>;
    type Writer = Vec<u8>;
    type Error = Error;
    type WriteError = std::convert::Infallible;
}

mod error;
pub mod grammar;
mod read;
mod reader;
mod types;
mod write;

/// What the derives' code calls.
#[doc(hidden)]
pub mod __private {
    pub use crate::read::{merge_message, message as read_message, oneof as read_oneof};
    pub use crate::write::{always, message as write_message, oneof as write_oneof};
}
