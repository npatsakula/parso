//! Records: lines of fields, read into types.
//!
//! For logs and other text that is a line a record, where `sed` and a
//! regex are what one reaches for. A record is a struct and a pattern,
//! the line as it is written with a `{field}` where each field stands:
//!
//! ```
//! # #[cfg(feature = "macros")] {
//! use parso::record::{records, Print, Scan};
//! use std::net::Ipv4Addr;
//!
//! #[derive(Scan, Print, Debug, PartialEq)]
//! #[scan("{ip} - {user} [{time}] \"{request}\" {status} {bytes}")]
//! struct Access<'a> {
//!     ip: Ipv4Addr,
//!     user: &'a str,
//!     time: &'a str,
//!     request: &'a str,
//!     status: u16,
//!     #[scan(none = "-")]
//!     bytes: Option<u64>,
//! }
//!
//! let log = b"203.0.113.9 - alice [14/Nov/2026:10:02:31 +0000] \"GET /items?id=7 HTTP/1.1\" 200 5123\n\
//!             203.0.113.9 - -     [14/Nov/2026:10:02:32 +0000] \"GET /favicon.ico HTTP/1.1\" 404 -\n\
//!             203.0.113.9 - bob   [14/Nov/2026:10:02:33 +0000] \"GET /items HTTP/1.1\" OK 12\n";
//! let mut lines = records::<Access>(log);
//! let first = lines.next().unwrap().unwrap();
//! assert_eq!((first.ip, first.user, first.status, first.bytes), (Ipv4Addr::new(203, 0, 113, 9), "alice", 200, Some(5123)));
//! assert_eq!(lines.next().unwrap().unwrap().bytes, None);
//! // A line that doesn't read is its own error, and the next line is read.
//! let error = lines.next().unwrap().unwrap_err();
//! assert_eq!(error.to_string(), "syntax error at byte 239: expected a number, found `OK 12` in `status`");
//! assert!(lines.next().is_none());
//!
//! let mut out = Vec::new();
//! first.print(&mut out);
//! assert_eq!(out, &log[..log.iter().position(|&b| b == b'\n').unwrap()]);
//! # }
//! ```
//!
//! # The pattern
//!
//! - A **space** is one or more spaces or tabs, so columns padded for
//!   the eye read without saying so. It is written back as one space.
//! - Anything else outside braces is a **literal**, taken exactly. A
//!   brace itself is `{{` or `}}`.
//! - `{name}` is the **field** of that name. Every field of the struct
//!   is in the pattern once.
//!
//! # A field
//!
//! How a field is read is its type's to say, and there are two ways.
//!
//! **Text is ended by what follows it.** A `&str`, a `&[u8]` or a
//! `String` runs to the space after it in the pattern, to the literal
//! after it, `[{time}]` taking everything up to the `]`, or as the last
//! thing in the pattern to the end of the line. Under
//! `#[scan(with = path)]` a field of any type is ended the same way,
//! and `path` is called with its text: `str::parse`, a function of
//! one's own, `parso::json::read` for a payload that is JSON. Its error
//! is the record's, at the field.
//!
//! **Any other type ends itself**, and is a [`Scan`]: the integers,
//! `Ipv4Addr`, another record. `Option<T>` needs the literal that
//! stands for `None`, `#[scan(none = "-")]`.
//!
//! # What is refused
//!
//! A record can't be read two ways, and one that could is refused where
//! it is compiled, with the field named. Two numbers side by side:
//!
//! ```compile_fail
//! #[derive(parso::record::Scan)]
//! #[scan("{hours}{minutes}")]
//! struct Time { hours: u8, minutes: u8 }
//! ```
//!
//! ```text
//! error[E0080]: evaluation panicked: `hours` can run into what follows it, `minutes`:
//!               put between them a literal no `hours` goes on with
//! ```
//!
//! The rule is one, [`apart`]: what follows a field that ends itself
//! begins with no byte the field could go on with. It is asked of the
//! types by their [`Scan::FIRST`] and [`Scan::CONTINUE`], so it holds
//! for a type of one's own and for a record inside a record. Text with
//! nothing after it to end it is refused too:
//!
//! ```compile_fail
//! #[derive(parso::record::Scan)]
//! #[scan("{key}{value}")]
//! struct Pair<'a> { key: &'a str, value: &'a str }
//! ```
//!
//! and a `none` a value could begin as:
//!
//! ```compile_fail
//! #[derive(parso::record::Scan)]
//! #[scan("{size}")]
//! struct Size { #[scan(none = "0")] size: Option<u64> }
//! ```
//!
//! # Reading
//!
//! [`scan`] reads one record, a line. [`records`] reads a buffer of
//! them, a file read whole or mapped, one at a time and keeping
//! nothing, and [`Records::split`] cuts it at line ends for as many
//! threads.

pub use parso_core::record::*;
#[cfg(feature = "macros")]
pub use parso_macros::{Print, Scan};
