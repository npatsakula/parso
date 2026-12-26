//! Nix, the expression language, read into a tree. Nothing is evaluated.
//!
//! ```
//! use parso_nix::{Expr, parse};
//! use parso_nix::syntax::{BindKind, ExprKind, ParamKind};
//!
//! let text = "{ pkgs, ... }: { name = \"hello-${pkgs.version}\"; }";
//! let tree = parse(text).unwrap();
//! let ExprKind::Lambda { param, body } = tree.kind else { panic!() };
//! assert!(matches!(param.kind, ParamKind::Pattern { .. }));
//! let ExprKind::Set(binds) = body.kind else { panic!() };
//! let BindKind::Set { path, value } = &binds[0].kind else { panic!() };
//! assert_eq!(path.attrs.len(), 1);
//! assert!(matches!(value.kind, ExprKind::String(_)));
//! // Every node says where it stood.
//! assert_eq!(&text[binds[0].span().range()], "name = \"hello-${pkgs.version}\";");
//!
//! let error = parse("{ a = 1 }").unwrap_err();
//! assert_eq!(error.offset(), Some(8));
//! assert!(matches!(error.kind(), parso_nix::ErrorKind::Syntax { .. }));
//! ```
//!
//! The whole of it is [`grammar`], one `parser!`: the tokens, in modes, a
//! string and an indented string being modes of their own that `${`
//! leaves and `}` comes back to, and the rules. An expression is one
//! rule, [`Expr`], its operators in tiers from the loosest, a function, to
//! the tightest, a selection, each tier `left`, `right` or `none` by how
//! its operators group; every other rule is a type of its own, in
//! [`syntax`]: [`Param`](syntax::Param), [`Pattern`](syntax::Pattern),
//! [`Bind`](syntax::Bind), [`Attr`](syntax::Attr), [`Part`](syntax::Part),
//! and of one production the structs [`Formal`](syntax::Formal),
//! [`Attrpath`](syntax::Attrpath) and [`String`](syntax::String). Each is
//! a struct of its [`Span`](syntax::Span) and, where the rule has several
//! productions, its `kind`; what a production names is a field:
//! `ExprKind::If { cond, then, r#else }`, `ExprKind::Lambda { param, body
//! }` whatever the function takes. Text is kept as it is written, an escape as its two
//! characters and an indented string's lines with their indentation:
//! what they mean is for whoever evaluates.
//!
//! It is held to `rnix`: every file of nixpkgs is taken by both, and of
//! damaged ones what one takes the other does but where `rnix` takes
//! what the language's own grammar refuses, a function with no
//! parentheses as an operand, `a ? b` applied or asked of again.
//!
//! What is not as the language has it:
//!
//! - A path with `${` in it is its first part and the interpolation,
//!   [`ExprKind::PathInterp`](syntax::ExprKind::PathInterp), and what follows the closing brace is read as
//!   what it would be alone, `./a${b}.c` a selection of `c`.
//! - A tree nests no deeper than 2,048, counting every rule on the way
//!   down: it is dropped and printed that deep, and past that a parse is
//!   refused, `nested too deep`.
//! - Comments and layout are not in the typed tree; [`lossless`] gives
//!   the tree with every token, comment and space, which prints back to
//!   the input byte for byte.
#![forbid(unsafe_code)]

// The README's example, compiled as a doctest.
#[cfg(doctest)]
#[doc = include_str!("../../README.md")]
struct Readme;

pub mod grammar;

/// The tree, a type a rule: [`Expr`], [`Bind`](syntax::Bind),
/// [`Attr`](syntax::Attr), [`Part`](syntax::Part), a [`String`](syntax::String)
/// and the rest, as [`grammar`]'s `parser!` makes them. A module of its
/// own, as the rule `string` gives a type `String` that is no `std`'s.
pub mod syntax {
    pub use crate::grammar::nix::*;
}

pub use parso_core::error::{Context, Error, ErrorKind, Expected, Found, LineCol, Open, Result, Segment};
pub use syntax::Expr;

/// Reads `text` into its tree, [`Expr`]: the lexer, then the rules. The
/// error says where, in bytes, what could have stood there, and what the
/// grammar was in; where the catalogue of messages has one for the state
/// it was found in, the error's [`help_text`](Error::help_text) says it.
///
/// ```
/// let e = parso_nix::parse("let a = 1; a").unwrap_err();
/// assert_eq!(e.help_text(), Some("a `let` ends with `in` and the body its bindings are for: `let a = 1; in a`"));
/// ```
pub fn parse(text: &str) -> Result<Expr<'_>, Error> {
    syntax::parse(text).map_err(|e| said(text, e))
}

/// The catalogue's help for the state `text` is refused in, if any.
#[cold]
fn said(text: &str, e: Error) -> Error {
    syntax::RECOVER.said(text, messages::catalogue(), e)
}

pub mod messages;

/// What [`parse_recovering`] makes of a text: the tree, where every error
/// was repaired, and an error for each (see [`Repaired`](parso_core::recover::Repaired)).
pub type Recovered<'i> = parso_core::recover::Repaired<'i, Expr<'i>, grammar::nix::grammar::Node, grammar::nix::grammar::Prod>;

/// Reads `text` going on past its errors, 32 at most: each repaired by
/// the fewest tokens put in or left out where it was found, after which
/// the parse goes on (see [`parso_core::recover`]). The first error is
/// the one [`parse`] gives, and each says the catalogue's message for its
/// state or else the repair. A text [`parse`] takes is read as it reads
/// it, with no errors.
///
/// ```
/// let r = parso_nix::parse_recovering("{ a = 1 b = 2; c = ; }");
/// assert_eq!(r.errors.len(), 2);
/// assert!(r.tree.is_some());
/// assert_eq!(r.lossless.unwrap().print(), b"{ a = 1 b = 2; c = ; }");
/// ```
pub fn parse_recovering(text: &str) -> Recovered<'_> {
    let tree = |spans: &[(u32, u32)], kinds: &[u8]| syntax::parse_tokens(text, spans, kinds).ok();
    syntax::RECOVER.recovering(text, parse(text), Some(messages::catalogue()), tree)
}

/// The lossless tree of a Nix text: a node a production of [`grammar`]
/// as it was lowered (see [`Node`](grammar::nix::grammar::Node)), every
/// token in it, each comment and space the leading trivia of the token
/// after it and what follows the last token the tree's trailing trivia.
pub type Lossless<'i> = parso_core::lossless::Lossless<'i, grammar::nix::grammar::Node, grammar::nix::grammar::Prod>;

/// Reads `text` into its [`Lossless`] tree; refused as [`parse`] refuses.
///
/// ```
/// let text = "# a set\n{ a = 1; /* one */ b = a; }\n";
/// let tree = parso_nix::lossless(text).unwrap();
/// assert_eq!(tree.print(), text.as_bytes());
/// ```
pub fn lossless(text: &str) -> Result<Lossless<'_>, Error> {
    syntax::lossless(text).map_err(|e| said(text, e))
}
