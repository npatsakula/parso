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
//! | `Vec<T>` under `#[proto(unpacked)]` | `repeated`, numbers a field each, as proto2 has them |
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
//! # A `.proto` file
//!
//! [`include_proto!`] reads one at compile time, with what it imports,
//! by a parso `parser!` (no `protoc`, no build script), and makes its
//! types: a struct a message, deriving the two above, in a module a
//! package.
//!
//! ```
//! mod api {
//!     // The path is from the crate's root; `include = ["vendor"]` adds
//!     // directories to look for imports in.
//!     parso_protobuf::include_proto!("tests/proto/api.proto");
//! }
//! use api::shop::v1::{order, Order};
//!
//! // `id = 1` ("o1") and `status = 7` (STATUS_OPEN).
//! let bytes = [0x0A, 2, b'o', b'1', 0x38, 1];
//! let order: Order = parso_protobuf::read(&bytes)?;
//! assert_eq!((order.id, order.status), ("o1", order::Status::Open));
//! assert_eq!(parso_protobuf::write(&order), bytes);
//! # Ok::<(), parso_protobuf::Error>(())
//! ```
//!
//! | `.proto` | Rust |
//! |---|---|
//! | `message Order { … }` | `pub struct Order<'a>`, `'a` where it holds text at any depth |
//! | `string`, `bytes` | `&'a str`, `&'a [u8]`; `String`, `Vec<u8>` with `owned` |
//! | proto3 `int32 n = 1;` | `pub n: i32`, written where it is not zero |
//! | `optional`, proto2 `required` | `Option<T>` |
//! | a message field | `Option<T>`, a `Box` where `T` would hold itself |
//! | `repeated` | `Vec<T>`, numbers packed in proto3, a field each in proto2 unless `[packed = true]` |
//! | `map<K, V>` | `BTreeMap<K, V>` |
//! | `oneof kind { … }` | `pub kind: Option<order::Kind>`, an enum in the message's module |
//! | `enum Status { STATUS_OPEN = 1; }` | `Status::Open`, the enum's prefix taken off; proto3's open, `Unrecognized(i32)` |
//! | a nested message or enum | in the module of its message, `order::Item` |
//! | `service S { rpc Get … }` | `s::GET`, the call's gRPC path |
//! | `google/protobuf/*.proto` | [`wkt`] |
//!
//! Fields are written in the order of their numbers, as protobuf's own
//! runtimes write them, a `oneof` at its least. A refused file is said at
//! the macro as `file:line:col` and the line drawn. Not read: groups,
//! editions; options are read and passed over but for `packed`;
//! `extend` and extensions are read and make nothing; a default other
//! than zero is the `Option`'s to say; an import is not held to what a
//! file may see.
//!
//! `tonic::ProtoCodec` is a gRPC codec of these, behind the
//! feature `tonic`.
//!
//! Not here: a group as a type, which is passed over, each end held to its start;
//! the fields a struct has no place for, which are not kept; an
//! enum's number that is no variant, refused where the enum is closed
//! (an enum with a variant that holds an `i32` keeps it there); a default
//! other than zero; a message of a `oneof` that stands twice is the
//! second, where a message field that stands twice is the fields of
//! both.
#![forbid(unsafe_code)]

// The README's example, compiled as a doctest.
#[cfg(doctest)]
#[doc = include_str!("../../README.md")]
struct Readme;

// What `include_proto!` and the derives name this crate by, here too.
extern crate self as parso_protobuf;

pub use parso_core::error::{Context, Error, ErrorKind, Expected, Found, LineCol, Open, Result, Segment};
pub use parso_core::format::{Format, Limits, Read, Write};
pub use parso_protobuf_derive::{include_proto, ReadProto, WriteProto};
#[doc(hidden)]
pub use parso_protobuf_derive::__well_known;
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
    const LIMITS: parso_core::format::Limits = parso_core::format::Limits::COUNTED;
    type Reader<'i> = Reader<'i>;
    type Writer = Vec<u8>;
    type WriteError = std::convert::Infallible;
}

pub mod grammar;
mod read;
mod reader;
mod types;
pub mod wkt;
#[cfg(feature = "tonic")]
pub mod tonic;
mod write;

/// What the derives' code calls.
#[doc(hidden)]
pub mod __private {
    pub use crate::read::{has, meet, merge_message, message as read_message, oneof as read_oneof};
    pub use crate::write::{always, message as write_message, oneof as write_oneof, unpacked};
}
