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
//!             "[" sep(item, ",") "]" = "list",
//!         }
//!         rule item {
//!             Num  = "num",
//!             list = "nested",
//!         }
//!     }
//! }
//!
//! use list::{Item, List};
//! let List::List(items) = list::parse("[1, [2, 3]]").unwrap();
//! assert_eq!(items[0], Item::Num("1"));
//! assert!(matches!(items[1], Item::Nested(_)));
//!
//! let error = list::parse("[1, ]").unwrap_err();
//! assert_eq!(error.to_string(), "syntax error at byte 4: expected '[' or a number, found `]`");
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
//! use parso::syntax::SyntaxError;
//!
//! /// The numbers of an item, added up.
//! fn sum(cur: &mut nums::Reader) -> Result<u64, SyntaxError> {
//!     let at = cur.pos();
//!     match cur.next_item("a number or a list")? {
//!         (Prod::num, token) => cur.text(token).parse().map_err(|_| cur.error_at(at, "a number too long")),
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
//!     "syntax error at byte 5: expected a number, a list or ']', found end of input"
//! );
//! # }
//! ```
//!
//! The typed readers of [`msgpack`], [`cbor`] and [`bson`] are written on the same cursor;
//! [`read`] is what it stands on.
//!
//! # The parts
//!
//! The engine lives in [`parso_core`]; this crate is the facade:
//!
//! * [`re`] — extended regular expressions (intersection, complement)
//!   on Brzozowski derivatives, DFAs and merged product automata;
//! * [`lex`] — the reversible lexer: six decidable construction
//!   checks, byte-level UTF-8 automata, run-state SWAR skipping;
//! * [`cfg`] — grammar IR, validation, an LR(1)-promoting parser, a
//!   minimal-parenthesization reversible printer, ambiguity checking;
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
//! * [`http`] (feature `http`) — HTTP/1 request and response heads, the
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

pub use parso_core::cfg;
pub use parso_core::compat;
pub use parso_core::counted;
pub use parso_dsl as dsl;
pub use parso_core::facts;
pub use parso_core::gplan;
pub use parso_core::ir;
pub use parso_core::ir_walk;
pub use parso_core::lex;
pub use parso_core::lr;
pub use parso_core::modes;
pub use parso_core::nu;
pub use parso_core::planner;
pub use parso_core::re;
pub use parso_core::read;
pub mod record;
pub use parso_core::scan;
pub use parso_core::scanner;
pub use parso_core::shape;
pub use parso_core::simd_bridge;
pub use parso_core::source;
pub use parso_stream as stream;
pub use parso_core::syntax;
pub use parso_core::tape;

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

#[cfg(feature = "jit")]
pub use parso_jit_cranelift as jit;

#[cfg(feature = "macros")]
pub use parso_macros::{grammar, lexer, parser};

// What `steps;` refuses at compile time, kept as doctests that must fail.
#[cfg(all(doctest, feature = "macros"))]
mod steps_refusals;
