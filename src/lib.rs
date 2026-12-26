//! parso builds lexers and LR(1) parsers from a grammar, at compile time
//! with a macro or while a program runs from text. Each grammar is checked
//! as it is built: tokens that could be read two ways, or a grammar that is
//! ambiguous, are refused with an input that shows the problem. On that
//! engine sit readers and writers of data formats, derived for your types.
//!
//! Where to start:
//!
//! * `guide::language` (feature `macros`): the language of `lexer!`,
//!   `grammar!` and `parser!`, every example compiled and run;
//! * `guide::derive` (the formats' features): every `#[parso(…)]`
//!   attribute of the derives;
//! * `guide::readers` (feature `macros`): a typed reader written by hand
//!   on what a grammar emits;
//! * [`dsl`]: lexers and parsers built while a program runs, from text;
//! * [`format`](mod@format): `Read` and `Write`, the traits every format's reader and
//!   writer implements, and [`Error`], the one error every reader returns;
//! * [`record`]: lines of text read into types by a pattern
//!   (`derive(Scan)`).
//!
//! Each data format is its own crate, re-exported here under its feature:
//! `json`, `xml`, `toml`, `msgpack`, `cbor`, `bson`, `der`, `protobuf`,
//! `http`, `nix`; `jit` adds a Cranelift back end for [`dsl`]. The other
//! modules are the types generated code uses in its signatures and errors.

#![forbid(unsafe_code)]

// What a user names: the types a generated lexer, parser or reader
// has in its signatures and errors, and the format traits.
pub use parso_core::counted;
pub use parso_dsl as dsl;
pub use parso_core::diagnostic;
pub use parso_core::diagnostic::Diagnostic;
pub use parso_core::error;
pub use parso_core::error::{Error, ErrorKind};
pub use parso_format as format;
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
pub use parso_core::walk_ir;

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

/// A lexer from token definitions, checked at compile time.
///
/// `lexer! { Name { … } }` emits the module `name` with the enum `Name`, a
/// variant a token, and `lex`, every token of an input as kinds and byte
/// spans. The tokens, modes and checks are in [`guide::language`].
///
/// ```
/// parso::lexer! {
///     Words {
///         ws    = [' '];
///         Ident = ['a'..='z']+;
///         Int   = ['0'..='9']+;
///     }
/// }
///
/// let tokens = words::lex("abc 42").unwrap();
/// assert_eq!(tokens.spans, [(0, 3), (4, 6)]);
/// assert_eq!(words::kind_of(tokens.kinds[1] as usize), words::Words::Int);
/// ```
#[cfg(feature = "macros")]
#[doc(inline)]
pub use parso_macros::lexer;

/// An LR(1) parser over the tokens of a [`lexer!`], checked at compile
/// time: a grammar that is ambiguous or not LR(1) is a compile error.
///
/// `tokens words;` names the lexer's module, and `terminal ',' = Comma;`
/// gives a punctuation token the character a rule writes it as. With
/// `ast;` the grammar has a typed tree; without, `parse_kinds` writes the
/// reductions to a tape. See [`guide::language`].
///
/// ```
/// parso::lexer! {
///     Words {
///         ws    = [' '];
///         Id    = ['a'..='z']+;
///         Comma = ",";
///     }
/// }
///
/// parso::grammar! {
///     names {
///         tokens words;
///         start list;
///         terminal ',' = Comma;
///         ast;
///         rule list { items:sep1(Id, ',') }
///     }
/// }
///
/// fn main() {
///     let text = "a, bc";
///     let tokens = words::lex(text).unwrap();
///     let tree = names::ast::parse_tokens(text, &tokens.spans, &tokens.kinds).unwrap();
///     assert_eq!(tree.items, ["a", "bc"]);
/// }
/// ```
#[cfg(feature = "macros")]
#[doc(inline)]
pub use parso_macros::grammar;

/// A lexer and a parser written as one, with a typed tree: rules write
/// punctuation and keywords as their text.
///
/// `parser! { name { … } }` emits the module `name` with a type for each
/// rule, `parse`, `parse_recovering`, `lossless` (unless `no_ast;` is
/// given), a `Reader` for hand-written readers (for unmoded grammars),
/// the description's text as `DSL`, and `handle()`, the same parser as a
/// run-time [`dsl::handle::Handle`]. See [`guide::language`].
///
/// ```
/// parso::parser! {
///     calc {
///         ws  = [' '];
///         Num = ['0'..='9']+;
///         start expr;
///         rule expr {
///             left { expr "+" expr = "add" }
///             Num          = "num",
///             "(" expr ")" = "paren",
///         }
///     }
/// }
///
/// use calc::ExprKind;
/// let tree = calc::parse("1 + (2 + 3)").unwrap();
/// assert!(matches!(tree.kind, ExprKind::Add(..)));
/// assert_eq!(
///     calc::parse("1 +").unwrap_err().to_string(),
///     "expected `expr`, found end of input inside `expr` at byte 3",
/// );
/// ```
#[cfg(feature = "macros")]
#[doc(inline)]
pub use parso_macros::parser;

/// Guides, each example in them compiled and run as a test of this crate.
#[cfg(feature = "macros")]
pub mod guide {
    #[doc = include_str!("../docs/dsl.md")]
    pub mod language {}

    #[doc = include_str!("../docs/readers.md")]
    pub mod readers {}

    #[cfg(all(feature = "json", feature = "msgpack", feature = "cbor", feature = "toml", feature = "bson", feature = "xml"))]
    #[doc = include_str!("../docs/derive.md")]
    pub mod derive {}
}

// What `steps;` refuses at compile time, kept as doctests that must fail.
#[cfg(all(doctest, feature = "macros"))]
mod steps_refusals;
