//! MessagePack on parso.
//!
//! [`read`] and [`write`] go between bytes and the types that implement
//! [`ReadMsgpack`] and [`WriteMsgpack`]: numbers, strings, `Option`,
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
//! assert_eq!(e.to_string(), "syntax error at byte 5: the input ends 1 items short of this container's count");
//! # Ok::<(), parso_msgpack::Error>(())
//! ```
//!
//! What else is here:
//!
//! * [`Value`] borrows its strings and bytes from the input.
//! * [`Reader`] is the cursor a [`ReadMsgpack`] written by hand reads from.
//! * [`grammar`] is MessagePack's definition, the tokens and the rules
//!   in one macro call. A length or a count in the input is followed by
//!   the lexer made from it, and every reader here goes by its kinds, so
//!   bytes the grammar refuses are refused by all of them.

#![forbid(unsafe_code)]

pub use error::{Error, Result};
pub use read::{read, ReadMsgpack};
pub use reader::{Reader, Token};
pub use value::Value;
pub use write::{write, WriteMsgpack};

mod error;
pub mod grammar;
mod read;
mod reader;
mod value;
mod write;
