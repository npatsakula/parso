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

pub mod grammar;

/// The tree, a type a rule: [`Expr`], [`Bind`](syntax::Bind),
/// [`Attr`](syntax::Attr), [`Part`](syntax::Part), a [`String`](syntax::String)
/// and the rest, as [`grammar`]'s `parser!` makes them. A module of its
/// own, as the rule `string` gives a type `String` that is no `std`'s.
pub mod syntax {
    pub use crate::grammar::nix::*;
}

pub use parso_core::diagnostic::Diagnostics;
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

/// The tokens the rules see, by kind and span; `None` where the lexer
/// refuses `text` or it ends inside a mode a comment is not.
fn seen(text: &str) -> Option<(Vec<u8>, Vec<(u32, u32)>, grammar::nix::token::Structural)> {
    use grammar::nix::token;
    let (scan, open) = token::structural_open(text).ok()?;
    if open > 1 || (open == 1 && !scan.kinds.last().is_some_and(|k| ignored(*k))) {
        return None;
    }
    let (kinds, spans) = scan.kinds.iter().zip(&scan.spans).filter(|(k, _)| !ignored(**k)).map(|(k, s)| (*k, *s)).unzip();
    Some((kinds, spans, scan))
}

fn ignored(kind: u8) -> bool {
    use grammar::nix::token;
    [token::K_Hash, token::K_Words, token::K_EndLine, token::K_Block].contains(&kind)
}

/// The catalogue's help for the state `text` is refused in, if any.
#[cold]
fn said(text: &str, e: Error) -> Error {
    if !matches!(e.kind(), ErrorKind::Syntax { .. } | ErrorKind::Eof { .. }) {
        return e;
    }
    let Some((kinds, _, _)) = seen(text) else { return e };
    let tables = grammar::nix::grammar::__parso_tables();
    match tables.refused(&kinds).and_then(|(_, state)| messages::catalogue().message(state)) {
        Some(help) => e.with_help(help),
        None => e,
    }
}

pub mod messages;

/// What [`parse_recovering`] makes of a text: the tree, where every error
/// was repaired, and an error for each.
pub struct Recovered<'i> {
    /// The tree of the text as repaired: a token a repair put in is
    /// there as text of no bytes where it would stand (an `Id` of `""`),
    /// one it left out is not. `None` where an error had no repair.
    pub tree: Option<Expr<'i>>,
    /// The lossless tree of the text as repaired, every byte of the text
    /// in it: a token put in is [`missing`](parso_core::lossless::Lossless::missing),
    /// one left out a [`skipped`](parso_core::lossless::Piece::skipped) piece of trivia.
    pub lossless: Option<Lossless<'i>>,
    /// The errors, in order, each with its help: the catalogue's message
    /// for its state, or the repair.
    pub errors: Diagnostics<Error>,
}

/// Reads `text` going on past its errors, 32 at most: each repaired by
/// the fewest tokens put in or left out where it was found, after which
/// the parse goes on (see [`parso_core::recover`]). The first error is
/// the one [`parse`] gives. A text [`parse`] takes is read as it reads
/// it, with no errors.
///
/// ```
/// let r = parso_nix::parse_recovering("{ a = 1 b = 2; c = ; }");
/// assert_eq!(r.errors.len(), 2);
/// assert!(r.tree.is_some());
/// assert_eq!(r.lossless.unwrap().print(), b"{ a = 1 b = 2; c = ; }");
/// ```
pub fn parse_recovering(text: &str) -> Recovered<'_> {
    use grammar::nix::grammar as g;
    use parso_core::lossless::Role;
    let mut errors = Diagnostics::new();
    let first = match parse(text) {
        Ok(tree) => {
            let lossless = lossless(text).ok();
            return Recovered { tree: Some(tree), lossless, errors };
        }
        Err(e) => e,
    };
    let Some((kinds, spans, scan)) = seen(text) else {
        errors.push(first);
        return Recovered { tree: None, lossless: None, errors };
    };
    let tables = g::__parso_tables();
    let recovered = tables.recover(&kinds, 32);
    let catalogue = messages::catalogue();
    let said = |c: &usize| g::describe_expected(&tables.terms[*c]);
    for (i, repair) in recovered.repairs.iter().enumerate() {
        let (offset, found) = match spans.get(repair.at) {
            Some(&(from, to)) => (from as usize, Some(parso_core::error::Found::Text(text[from as usize..to as usize].to_string()))),
            None => (text.len(), None),
        };
        let error = if i == 0 { first.clone() } else { Error::unexpected(offset, repair.expected.iter().map(said), found) };
        let help = match catalogue.message(repair.state) {
            Some(message) => Some(std::borrow::Cow::Borrowed(message)),
            None if repair.edits.is_empty() => None,
            None => Some(std::borrow::Cow::Owned(repair_said(&repair.edits, |c| said(&c), spans.get(repair.at).map(|&(f, t)| &text[f as usize..t as usize])))),
        };
        errors.push(match (help, error.help_text()) {
            (Some(help), None) => error.with_help(help),
            _ => error,
        });
    }
    if !recovered.whole {
        return Recovered { tree: None, lossless: None, errors };
    }
    // The repaired tokens' spans: one put in stands, of no bytes, where
    // the next token kept starts, or at the end.
    let mut next = text.len() as u32;
    let mut at = vec![0u32; recovered.from.len()];
    for (i, from) in recovered.from.iter().enumerate().rev() {
        at[i] = match from {
            Some(j) => {
                next = spans[*j as usize].0;
                next
            }
            None => next,
        };
    }
    let repaired: Vec<(u32, u32)> = recovered.from.iter().zip(&at).map(|(from, &a)| from.map_or((a, a), |j| spans[j as usize])).collect();
    let tree = g::ast::parse_tokens(text, &repaired, &recovered.kinds).ok();
    // The whole scan with the repairs in it, for the lossless tree.
    let mut all: Vec<(u8, (u32, u32), Role)> = Vec::with_capacity(scan.kinds.len() + 4);
    let mut kept = recovered.from.iter().zip(&recovered.kinds).zip(&repaired).peekable();
    let mut j = 0u32;
    for (&kind, &span) in scan.kinds.iter().zip(&scan.spans) {
        if ignored(kind) {
            all.push((kind, span, Role::Trivia));
            continue;
        }
        while let Some(((None, &k), &s)) = kept.peek().map(|((f, k), s)| ((**f, *k), *s)) {
            all.push((k, s, Role::Token));
            kept.next();
        }
        if recovered.deleted.contains(&j) {
            all.push((kind, span, Role::Skipped));
        } else {
            all.push((kind, span, Role::Token));
            kept.next();
        }
        j += 1;
    }
    for ((_, &k), &s) in kept {
        all.push((k, s, Role::Token));
    }
    let lossless = {
        let (kinds, rest): (Vec<u8>, Vec<((u32, u32), Role)>) = all.into_iter().map(|(k, s, r)| (k, (s, r))).unzip();
        let (spans, roles): (Vec<(u32, u32)>, Vec<Role>) = rest.into_iter().unzip();
        let mut tape = Vec::new();
        g::parse_kinds(&recovered.kinds, &mut tape).ok().and_then(|()| {
            parso_core::lossless::Lossless::build(text.as_bytes(), &kinds, &spans, |i, _| roles[i], &tape, g::rule_shape).ok()
        })
    };
    Recovered { tree, lossless, errors }
}

/// A repair as a help says it: `insert `;``, `delete `)``.
fn repair_said(edits: &[parso_core::recover::Edit], said: impl Fn(usize) -> String, found: Option<&str>) -> String {
    use parso_core::recover::Edit;
    let mut out = Vec::new();
    let inserted: Vec<String> = edits.iter().filter_map(|e| match e { Edit::Insert(c) => Some(said(*c)), Edit::Delete => None }).collect();
    if !inserted.is_empty() {
        out.push(format!("insert {} here", inserted.join(", ")));
    }
    let deleted = edits.iter().filter(|e| matches!(e, Edit::Delete)).count();
    if deleted > 0 {
        out.push(match (deleted, found) {
            (1, Some(found)) => format!("delete `{found}`"),
            (n, _) => format!("delete {n} tokens from here"),
        });
    }
    format!("the parse went on as if: {}", out.join(", then "))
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
    use grammar::nix::grammar as g;
    use parso_core::lossless::Role;
    let built = (|| {
        let (kinds, _, scan) = seen(text)?;
        let mut tape = Vec::new();
        g::parse_kinds(&kinds, &mut tape).ok()?;
        let role = |_, k| if ignored(k) { Role::Trivia } else { Role::Token };
        parso_core::lossless::Lossless::build(text.as_bytes(), &scan.kinds, &scan.spans, role, &tape, g::rule_shape).ok()
    })();
    // Refused, the error is said as `parse` says it, the input read again.
    // Past the typed tree's nesting the lossless one is still built: its
    // walks do not recurse.
    built.ok_or_else(|| parse(text).err().unwrap_or_else(|| Error::custom("the lossless tree is not the typed tree's")))
}
