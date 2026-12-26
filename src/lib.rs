//! parso — runtime-constructible, provably reversible lexers and CFG
//! parsers, a Rust port of Askar Safin's Haskell `Lex.hs`.
//!
//! # A parser from a grammar
//!
//! With the `macros` feature, [`parser!`] takes tokens and rules and
//! gives a module with the tree's types and `parse`:
//!
//! ```
//! # #[cfg(feature = "macros")] {
//! parso::parser! {
//!     list {
//!         ws  = [' '];
//!         Num = ['0'..='9']+;
//!         label Num = "a number";
//!         start list;
//!         rule list {
//!             "[" items:sep(item, ",") "]"
//!         }
//!         rule item {
//!             Num  = "num",
//!             list = "nested",
//!         }
//!     }
//! }
//!
//! use list::ItemKind;
//! let text = "[1, [2, 3]]";
//! // `list`, of one production with no label, is a struct of what its
//! // production names; `item` is a struct of where it stood and its
//! // `kind`, an enum of its productions.
//! let tree = list::parse(text).unwrap();
//! assert_eq!(tree.items[0].kind, ItemKind::Num("1"));
//! assert!(matches!(tree.items[1].kind, ItemKind::Nested(_)));
//! assert_eq!(&text[tree.items[1].span().range()], "[2, 3]");
//!
//! let error = list::parse("[1, ]").unwrap_err();
//! // What could stand there is a rule, `item`; the `list` that is the
//! // whole input goes unsaid.
//! assert_eq!(error.to_string(), "syntax error at byte 4: expected `item`, found `]`");
//! # }
//! ```
//!
//! `examples/calc.rs` is the same for a calculator, with the tree
//! evaluated. `parser!` is [`lexer!`] and [`grammar!`] written as one;
//! the two apart are for a lexer with modes, a grammar read by a typed
//! walk and not into a tree, or tokens that several grammars share.
//!
//! # A reader written by hand
//!
//! A tree is not always what is wanted. For a rule the grammar has
//! `choose` and `skip` for, the module's `Reader` is a cursor that asks
//! the grammar what the next token begins, and passes over what nobody
//! reads by the grammar's own recognizer:
//!
//! ```
//! # #[cfg(feature = "macros")] {
//! parso::parser! {
//!     nums {
//!         ws  = [' '];
//!         Num = ['0'..='9']+;
//!         start item;
//!         choose item;
//!         skip item;
//!         rule item {
//!             Num           = "num",
//!             "[" item* "]" = "list",
//!         }
//!     }
//! }
//! use nums::grammar::Prod;
//! use parso::Error;
//!
//! /// The numbers of an item, added up.
//! fn sum(cur: &mut nums::Reader) -> Result<u64, Error> {
//!     let at = cur.pos();
//!     match cur.next_item("a number or a list")? {
//!         (Prod::num, token) => cur.text(token).parse().map_err(|_| cur.error_at(at, "a number of 64 bits", "one too long")),
//!         (Prod::list, _) => {
//!             let mut total = 0;
//!             while cur.peek_item().is_some() {
//!                 total += sum(cur)?;
//!             }
//!             cur.expect(nums::token::K_RBracket, "a number, a list or ']'")?;
//!             Ok(total)
//!         }
//!         _ => unreachable!("`item` has two productions"),
//!     }
//! }
//!
//! let mut cur = nums::Reader::new("[1 [2 3] 4]");
//! assert_eq!(sum(&mut cur), Ok(10));
//! let mut cur = nums::Reader::new("[1 [2");
//! assert_eq!(
//!     sum(&mut cur).unwrap_err().to_string(),
//!     "expected a number, a list or ']', found end of input at byte 5"
//! );
//! # }
//! ```
//!
//! The typed readers of [`msgpack`], [`cbor`] and [`bson`] are written on the same cursor;
//! [`read`] is what it stands on.
//!
//! # The parts
//!
//! The engine lives in [`parso_core`]; this crate is the facade. The
//! grammar's compiler (regular expressions, grammars and their checks)
//! and the scanners' kernels are what the macros' expansions name, by
//! the hidden `__private`, and are no API here:
//!
//! * [`dsl`] — lexers and grammars built at run time, from text;
//! * [`format`] — `Read<'i, F>` and `Write<F>`, the traits every
//!   format's typed reader and writer is, and [`record`], the record
//!   tier the derives stand on;
//! * [`lex`], [`modes`], [`counted`], [`lr`], [`syntax`], [`read`],
//!   [`source`], [`tape`] — the types a generated lexer, parser or
//!   reader has in its signatures and errors: tokens, spans, a parse
//!   error and what it expected, the cursor a reader takes;
//! * [`ir`], [`ir_walk`] — the IR of a lexer and of a grammar, what
//!   every back end runs (and `jit`, feature `jit`, the Cranelift one);
//! * [`stream`] — values read one after another from a source that
//!   gives its bytes in pieces;
//! * [`json`] (feature `json`) — serde JSON on the whole stack, the
//!   `parso-json` member re-exported;
//! * [`msgpack`] (feature `msgpack`) — MessagePack, the `parso-msgpack`
//!   member re-exported;
//! * [`cbor`] (feature `cbor`) — CBOR, the `parso-cbor` member
//!   re-exported;
//! * [`toml`] (feature `toml`) — TOML, the `parso-toml` member
//!   re-exported;
//! * [`nix`] (feature `nix`) — the Nix expression language, the
//!   `parso-nix` member re-exported;
//! * [`bson`] (feature `bson`) — BSON, the `parso-bson` member
//!   re-exported;
//! * [`der`] (feature `der`) — ASN.1 DER, the `parso-der` member
//!   re-exported;
//! * [`protobuf`] (feature `protobuf`) — the protobuf wire format, the
//!   `parso-protobuf` member re-exported;
//! * [`xml`] (feature `xml`) — XML, the `parso-xml` member re-exported;
//! * [`http`] (feature `http`) — HTTP/1 heads, strict or by profile, the
//!   length of the body after one and a chunked body read, the
//!   `parso-http` member re-exported;
//! * [`lexer!`] (feature `macros`) — a DSL whose grammars are checked
//!   at compile time;
//! * [`grammar!`] (feature `macros`) — cfg rules over `lexer!` token
//!   names, validated at compile time, with labels for parse errors.
//! * [`parser!`] (feature `macros`) — the two as one, rules naming
//!   punctuation and keywords by their text.

//!
//! `grammar!` accepts only what it can prove unambiguous. This one has
//! two trees for `a + a + a`, so it does not compile:
//!
//! ```compile_fail
//! parso::lexer! { Words { ws = [' ']; Id = ['a'..='z']+; } }
//! parso::grammar! {
//!     sum {
//!         tokens words;
//!         start e;
//!         rule e {
//!             e '+' e = "add",
//!             Id      = "id",
//!         }
//!     }
//! }
//! # fn main() {}
//! ```

#![forbid(unsafe_code)]

// What a user names: the types a generated lexer, parser or reader
// has in its signatures and errors, and the format traits.
pub use parso_core::counted;
pub use parso_dsl as dsl;
pub use parso_core::diagnostic;
pub use parso_core::diagnostic::Diagnostic;
pub use parso_core::error;
pub use parso_core::error::{Error, ErrorKind};
pub use parso_core::format;
pub use parso_core::ir;
pub use parso_core::ir_walk;
pub use parso_core::lex;
pub use parso_core::lr;
pub use parso_core::modes;
pub use parso_core::read;
pub use parso_core::recover;
pub mod record;
pub use parso_core::source;
pub use parso_core::lossless;
pub use parso_core::span;
pub use parso_core::span::Span;
pub use parso_core::stream;
pub use parso_core::syntax;
pub use parso_core::tape;

/// What the macros' expansions name and no user does: the grammar
/// and its compiler, the scanners' kernels. Not an API.
#[doc(hidden)]
pub use parso_core::__private;

#[cfg(feature = "json")]
pub use parso_json as json;

#[cfg(feature = "msgpack")]
pub use parso_msgpack as msgpack;

#[cfg(feature = "cbor")]
pub use parso_cbor as cbor;

#[cfg(feature = "toml")]
pub use parso_toml as toml;

#[cfg(feature = "nix")]
pub use parso_nix as nix;

#[cfg(feature = "http")]
pub use parso_http as http;

#[cfg(feature = "bson")]
pub use parso_bson as bson;

#[cfg(feature = "der")]
pub use parso_der as der;

#[cfg(feature = "protobuf")]
pub use parso_protobuf as protobuf;

#[cfg(feature = "xml")]
pub use parso_xml as xml;

#[cfg(feature = "jit")]
pub use parso_jit_cranelift as jit;

#[cfg(feature = "macros")]
pub use parso_macros::{grammar, lexer, parser};

/// Guides to the macros' language and to the derives, each example in
/// them compiled and run as a test of this crate.
#[cfg(feature = "macros")]
pub mod guide {
    #[doc = include_str!("../docs/dsl.md")]
    pub mod language {}
}

// What `steps;` refuses at compile time, kept as doctests that must fail.
#[cfg(all(doctest, feature = "macros"))]
mod steps_refusals;
