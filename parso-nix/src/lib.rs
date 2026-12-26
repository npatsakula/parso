//! Nix, the expression language, read into a tree. Nothing is evaluated.
//!
//! ```
//! use parso_nix::{Expr, parse};
//! use parso_nix::syntax::{BindKind, ExprKind};
//!
//! let text = "{ pkgs, ... }: { name = \"hello-${pkgs.version}\"; }";
//! let tree = parse(text).unwrap();
//! let ExprKind::LambdaSet(_, body) = tree.kind else { panic!() };
//! let ExprKind::Set(binds) = body.kind else { panic!() };
//! assert!(matches!(binds[0].kind, BindKind::Set(..)));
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
//! its operators group; every other rule is an enum of its own, in
//! [`syntax`]: [`Bind`](syntax::Bind), [`Attr`](syntax::Attr),
//! [`Part`](syntax::Part). Text is kept as it is written, an escape as its two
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
//! - Comments and layout are not kept.
#![forbid(unsafe_code)]

pub mod grammar;

/// The tree, a type a rule: [`Expr`], [`Bind`](syntax::Bind),
/// [`Attr`](syntax::Attr), [`Part`](syntax::Part), a [`String`](syntax::String)
/// and the rest, as [`grammar`]'s `parser!` makes them. A module of its
/// own, as the rule `string` gives a type `String` that is no `std`'s.
pub mod syntax {
    pub use crate::grammar::nix::*;
}

pub use parso_core::error::{Error, ErrorKind};
pub use syntax::{parse, Expr};
