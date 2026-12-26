//! TOML on parso: version 1.1.0 of the format, read and written.
//!
//! [`read`] and [`write`] go between a document and the types that
//! implement [`Read`] and [`Write`] for [`Toml`]: numbers, strings, `Option`,
//! `Vec`, maps, tuples, [`Datetime`], and [`Value`] for a document of no
//! particular type. A type of your own derives both: a struct is a
//! table of its fields by name, an enum a variant's name and what it
//! holds, as `serde` has them.
//!
//! ```
//! use parso_toml::{ReadToml, WriteToml};
//!
//! #[derive(Debug, PartialEq, ReadToml, WriteToml)]
//! #[parso(rename_all = "kebab-case")]
//! struct Package {
//!     name: String,
//!     edition: Option<u16>,
//!     #[parso(default)]
//!     default_features: bool,
//!     bin: Vec<Target>,
//! }
//!
//! #[derive(Debug, PartialEq, ReadToml, WriteToml)]
//! struct Target {
//!     name: String,
//!     path: String,
//! }
//!
//! let text = r#"
//! name = "parso"
//! default-features = true
//!
//! [[bin]]
//! name = "lab"
//! path = "src/bin/lab.rs"
//! "#;
//! let package: Package = parso_toml::read(text)?;
//! assert_eq!(package.bin[0].path, "src/bin/lab.rs");
//! assert_eq!(package.edition, None);
//!
//! // Written, a table's plain values come first and each table in it
//! // under its own header; a key that holds `None` is not written.
//! assert_eq!(parso_toml::write(&package)?.trim(), text.trim());
//!
//! // An error says where it is, and what is wrong in the format's words.
//! let e = parso_toml::read::<Package>("name = parso").unwrap_err();
//! assert_eq!(e.to_string(), "syntax error at byte 7: expected a value, found `parso`");
//! let e = parso_toml::read::<Package>("name = 'a'\n[[bin]]\nname = 'b'\n").unwrap_err();
//! assert!(matches!(e.kind(), parso_toml::ErrorKind::Missing { .. }));
//! assert_eq!(e.to_string(), "at `bin[0]`: missing field `path` (byte 11)");
//! # Ok::<(), parso_toml::Error>(())
//! ```
//!
//! The attributes are every format's, `#[parso(...)]`, and the format's
//! own beside them, `#[toml(...)]`, which wins: `name = "…"`,
//! `alias = "…"`, `default` or `default = <expr>`, `skip`, `skip_if`,
//! `keep_none`, `with = module`, `flatten` with `prefix = "…"`,
//! `key = 1`, on a field; `rename_all`, `deny_unknown`, `array`,
//! `transparent`, `from`, `into`, `tag`, `untagged` on the type; see
//! `parso_derive::model` for the whole list.
//!
//! A document's tables are written in pieces a file apart, so it is put
//! together before anything is read from it. [`read`] does both and
//! gives a type that keeps nothing of the document; [`Document`] is the
//! document put together, to read more than one type from, or one that
//! borrows its strings:
//!
//! ```
//! #[derive(parso_toml::ReadToml)]
//! struct Server<'a> {
//!     host: &'a str,
//!     ports: Vec<u16>,
//! }
//!
//! let doc = parso_toml::Document::parse("[server]\nhost = 'localhost'\nports = [80, 443]")?;
//! let server: Server = doc.get("server")?;
//! assert_eq!((server.host, server.ports), ("localhost", vec![80, 443]));
//! let whole: parso_toml::Value = doc.read()?;
//! assert!(matches!(whole, parso_toml::Value::Table(table) if table.contains_key("server")));
//! # Ok::<(), parso_toml::Error>(())
//! ```
//!
//! What else is here:
//!
//! * [`Editor`] edits a document where it stands: `set("server.port",
//!   &8080)`, `insert`, `remove`, and every byte an edit does not touch,
//!   comments, blank lines, the keys' order, written back as it was.
//! * [`Overlay`] is a document with environment variables over it,
//!   `APP_SERVER__PORT=8080`, and says of each value whether the file
//!   ([`Source::File`], with its span) or a variable gave it.
//! * [`Value`] is any value, and a table's keys in order.
//! * [`Datetime`] is the format's four kinds of date and time.
//! * [`Reader`] is the cursor a [`Read<'_, Toml>`](crate::Read) written by hand reads
//!   from, and [`Writer`] what a [`Write<Toml>`](crate::Write) writes into.
//! * [`grammar`] is TOML's definition: the tokens, in the four modes a
//!   key, a value, an array and a comment are read in, and the rules
//!   over them. What no grammar holds, that a table is defined once and
//!   what may add to one, is the document's when it is put together.
//!
//! Held to the format's own test suite, `toml-test`, and to the `toml`
//! crate: what one reads the other reads, to the same values, but for a
//! line's end beside the `=` of an inline table's key, which the
//! format's grammar has no place for and that crate takes.
//!
//! Not here: a table's keys in the order written, read into a type or a
//! [`Value`] (the [`Editor`] keeps them, being the text); an integer past
//! 64 bits.
#![forbid(unsafe_code)]

pub use datetime::{Date, Datetime, Offset, Time};
pub use document::MAX_DEPTH;
pub use edit::{Editor, Overlay, Source};
pub use error::{Context, Error, ErrorKind, Expected, Found, LineCol, Open, Result, Segment};
pub use parso_core::format::{Format, Key, Limits, Read, Write};
pub use parso_toml_derive::{ReadToml, WriteToml};
pub use read::{read, read_with, Document};
pub use reader::{Items, Reader, Record};
pub use value::Value;
pub use write::{write, write_into, write_to, Writer};

/// TOML as a [`Format`]: a value is read from a [`Reader`] over a
/// [`Document`] and written into a [`Writer`]. A type is read by
/// [`Read<'_, Toml>`] and written by [`Write<Toml>`], which
/// `#[derive(ReadToml)]` and `#[derive(WriteToml)]` write.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Toml;

impl Format for Toml {
    /// Arrays and inline tables nest [`MAX_DEPTH`] deep.
    const LIMITS: Limits = Limits { depth: MAX_DEPTH };
    type Reader<'t> = Reader<'t>;
    type Writer = Writer;
    type Error = Error;
    type WriteError = Error;
}

/// What derived code names and nothing else should.
#[doc(hidden)]
pub mod __private {
    pub use parso_core::format::{kind, Fields, FromBytes, Keys, Rest, ToBytes, WriteFields};
}

mod datetime;
mod document;
mod edit;
mod error;
pub mod grammar;
mod read;
mod reader;
mod text;
mod value;
mod write;
