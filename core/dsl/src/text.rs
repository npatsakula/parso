//! A description read from text: what `lexer!`, `grammar!` and
//! `parser!` are given between their braces, as a `&str` and while a
//! program runs.
//!
//! The macros read their tokens here too, made [`Tree`]s: a reader of
//! trees, `lexer_in` and the others, is what a macro calls, its places
//! the spans of its tokens; one of text is the same over the trees of
//! the text, a position being a byte of it. `#[plan(…)]` and what a
//! visibility says are the macro's alone: the first is refused and the
//! second passed over.

use parso_core::counted::{Count, CountFrom, Written};

use crate::grammar::{Alt, Assoc, Choice, Grammar, Item, Named, Rule, Terminal, Tier};
use crate::lexer::{Expr, ExprKind, Then};
use crate::parser::{Extension, Parser, Tokens};
use crate::tree::{self, Cursor, Delim, Kind, Lit, number};
pub use crate::tree::Tree;
use crate::{Error, At, bytes, lexer};
use std::collections::HashSet;
use std::sync::Arc;

fn end(src: &str) -> At {
    At { at: src.len() as u32, source: 0 }
}

/// `Name { ws = …; Token = …; mode m { … } }`, a lexer over text.
pub fn lexer(src: &str) -> Result<lexer::Lexer, Error> {
    lexer_in(&tree::trees(src)?, end(src))
}

/// [`lexer`] of trees that end at `end`.
#[doc(hidden)]
pub fn lexer_in(trees: &[Tree], end: At) -> Result<lexer::Lexer, Error> {
    tree::read(trees, end, |input| {
        if input.peek("#") {
            return Err(input.error("`#[plan(…)]` is the macro's: a description read from text has none"));
        }
        visibility(input)?;
        let (name, at) = input.ident()?;
        if name == "ws" {
            return Err(Error::new(at, "`ws` is reserved"));
        }
        let (mut content, _) = input.group(Delim::Brace)?;
        lexer_body(&mut content, name, at, None)
    })
}

/// `bytes Name { Token = …; end End; }`, a lexer over bytes.
pub fn bytes(src: &str) -> Result<bytes::Lexer, Error> {
    bytes_in(&tree::trees(src)?, end(src))
}

/// [`bytes`] of trees that end at `end`.
#[doc(hidden)]
pub fn bytes_in(trees: &[Tree], end: At) -> Result<bytes::Lexer, Error> {
    tree::read(trees, end, |input| {
        visibility(input)?;
        let (marker, at) = input.ident()?;
        if marker != "bytes" {
            return Err(Error::new(at, "expected `bytes` and then the lexer's name"));
        }
        let (name, at) = input.ident()?;
        let (mut content, _) = input.group(Delim::Brace)?;
        bytes_body(&mut content, name, at, None)
    })
}

/// `name { tokens …; start …; rule … { … } }`, a grammar.
pub fn grammar(src: &str) -> Result<Grammar, Error> {
    grammar_in(&tree::trees(src)?, end(src))
}

/// [`grammar`] of trees that end at `end`.
#[doc(hidden)]
pub fn grammar_in(trees: &[Tree], end: At) -> Result<Grammar, Error> {
    tree::read(trees, end, |input| {
        let (name, at) = input.ident()?;
        let (mut content, _) = input.group(Delim::Brace)?;
        grammar_body(&mut content, name, at, Body::Grammar)
    })
}

/// `name { … }` or `bytes name { … }`, a parser: the statements of a
/// lexer and of a grammar in one body, a rule saying text as itself.
/// A `use path as d;` is refused: no parser is given for one —
/// [`parser_with`] reads a description that has them.
pub fn parser(src: &str) -> Result<Parser, Error> {
    parser_with(src, &|_| None)
}

/// [`parser`] whose `use path as d;` statements are resolved by
/// `resolve`: what it gives for `path` is included under `d` by
/// [`Parser::include`], its rules and tokens a sub-language of the
/// parser's, the whole checked as one parser is. What it gives nothing
/// for is refused, as [`parser`] refuses a `use` at all.
pub fn parser_with(src: &str, resolve: &dyn Fn(&str) -> Option<Parser>) -> Result<Parser, Error> {
    let mut parser = parser_in(&tree::trees(src)?, end(src), resolve)?;
    parser.text = Some(Arc::from(src));
    Ok(parser)
}

/// [`parser`] of trees that end at `end`, whose `use`s are resolved by
/// `resolve`. No API: the macros read a parser's trees here, and refuse
/// a `use` by giving no parser for one.
#[doc(hidden)]
pub fn parser_in(trees: &[Tree], end: At, resolve: &dyn Fn(&str) -> Option<Parser>) -> Result<Parser, Error> {
    halves(trees, end, |is_bytes, name, name_at, tokens, directives, uses, close, saw_ast| {
        let mut extras = TokenExtras::default();
        let tokens = tree::read(tokens, close, |content| {
            Ok(match is_bytes {
                true => Tokens::Bytes(bytes_body(content, "Token".to_string(), name_at, Some(&mut extras))?),
                false => Tokens::Text(lexer_body(content, "Token".to_string(), name_at, Some(&mut extras))?),
            })
        })?;
        let mut grammar = tree::read(directives, close, |content| grammar_body(content, name.to_string(), name_at, Body::Parser))?;
        if let (Some(ast_at), Some(_)) = (saw_ast, grammar.no_ast) {
            return Err(Error::new(ast_at, "`ast;` and `no_ast;` cannot both be written in the same `parser!`"));
        }
        merge_token_extras(&mut grammar, extras)?;
        let mut parser = Parser { tokens, grammar, uses: Vec::new(), text: None };
        for use_ in uses {
            let Some(inner) = resolve(&use_.path) else {
                return Err(Error::new(use_.at, format!("a use names no parser the reader gave: `{}` is not one of them", use_.path)));
            };
            parser = parser.include(&use_.alias, use_.at, &inner, use_.mode.as_deref())?;
        }
        Ok(parser)
    })
}

/// [`lexer_in`] with statement-level error recovery.
#[doc(hidden)]
pub fn lexer_recover(trees: &[Tree], end: At) -> (Option<lexer::Lexer>, Vec<Error>) {
    let mut errors = Vec::new();
    let head = tree::read(trees, end, |input| {
        if input.peek("#") {
            return Err(input.error("`#[plan(…)]` is the macro's: a description read from text has none"));
        }
        visibility(input)?;
        let (name, at) = input.ident()?;
        if name == "ws" {
            return Err(Error::new(at, "`ws` is reserved"));
        }
        let (mut content, _) = input.group(Delim::Brace)?;
        let mut errs = Vec::new();
        let model = lexer_body_inner(&mut content, name, at, None, Some(&mut errs));
        Ok((model, errs))
    });
    match head {
        Ok((model, errs)) => (Some(model), errs),
        Err(e) => {
            errors.push(e);
            (None, errors)
        }
    }
}

/// [`bytes_in`] with statement-level error recovery.
#[doc(hidden)]
pub fn bytes_recover(trees: &[Tree], end: At) -> (Option<bytes::Lexer>, Vec<Error>) {
    let mut errors = Vec::new();
    let head = tree::read(trees, end, |input| {
        visibility(input)?;
        let (marker, at) = input.ident()?;
        if marker != "bytes" {
            return Err(Error::new(at, "expected `bytes` and then the lexer's name"));
        }
        let (name, at) = input.ident()?;
        let (mut content, _) = input.group(Delim::Brace)?;
        let mut errs = Vec::new();
        let model = bytes_body_inner(&mut content, name, at, None, Some(&mut errs));
        Ok((model, errs))
    });
    match head {
        Ok((model, errs)) => (Some(model), errs),
        Err(e) => {
            errors.push(e);
            (None, errors)
        }
    }
}

/// [`grammar_in`] with statement-level error recovery.
#[doc(hidden)]
pub fn grammar_recover(trees: &[Tree], end: At) -> (Option<Grammar>, Vec<Error>) {
    let mut errors = Vec::new();
    let head = tree::read(trees, end, |input| {
        let (name, at) = input.ident()?;
        let (mut content, _) = input.group(Delim::Brace)?;
        let mut errs = Vec::new();
        let model = grammar_body_inner(&mut content, name, at, Body::Grammar, Some(&mut errs));
        Ok((model, errs))
    });
    match head {
        Ok((model, errs)) => (Some(model), errs),
        Err(e) => {
            errors.push(e);
            (None, errors)
        }
    }
}

/// [`parser_in`] with statement-level error recovery.
///
/// If a `use` names a parser `resolve` has not returned yet, recovery stops
/// immediately after calling `resolve` so the macro include lane's fetch round
/// runs identically to `parser_in`.
#[doc(hidden)]
pub fn parser_recover(trees: &[Tree], end: At, resolve: &dyn Fn(&str) -> Option<Parser>) -> (Option<Parser>, Vec<Error>) {
    let mut errors = Vec::new();
    let shape = || Error::new(end, "expected `name { … }` or `pub name { … }`");
    let Some(at) = trees.iter().position(|tree| matches!(tree.kind, Kind::Group(Delim::Brace, ..))).filter(|at| *at > 0 && *at + 1 == trees.len()) else {
        return (None, vec![shape()]);
    };
    let (Kind::Ident(name), Kind::Group(_, body, close)) = (&trees[at - 1].kind, &trees[at].kind) else {
        return (None, vec![shape()]);
    };
    let name_at = trees[at - 1].at;
    let is_bytes = at >= 2 && matches!(&trees[at - 2].kind, Kind::Ident(word) if word == "bytes");
    if tree::read(&trees[..at - 1 - usize::from(is_bytes)], end, visibility).is_err() {
        return (None, vec![shape()]);
    }

    let (mut statements, mut current): (Vec<&[Tree]>, usize) = (Vec::new(), 0);
    for (i, tree) in body.iter().enumerate() {
        let first = |word: &str| matches!(&body[current].kind, Kind::Ident(kw) if kw == word);
        let braced = is_rule_head(&body[current..]) || (first("mode") && i - current == 2);
        let ends = match &tree.kind {
            Kind::Punct(';', _) => true,
            Kind::Group(Delim::Brace, ..) => braced,
            _ => false,
        };
        if ends {
            statements.push(&body[current..=i]);
            current = i + 1;
        }
    }
    if let Some(stray) = body.get(current) {
        errors.push(Error::new(stray.at, "this statement has no `;` to end it"));
    }

    let (mut tokens_ts, mut directives, mut rules, mut uses) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut saw_ast: Option<At> = None;
    for statement in statements {
        let first = &statement[0];
        let Kind::Ident(kw) = &first.kind else {
            errors.push(Error::new(first.at, "expected a token `Name = …;` or one of `start`, `rule`, `label`, `skip`, `choose`, `steps`"));
            continue;
        };
        if is_rule_head(statement) {
            rules.extend_from_slice(statement);
            continue;
        }
        match kw.as_str() {
            "mode" if !is_bytes => tokens_ts.extend_from_slice(statement),
            "use" if !is_bytes => match said_use(statement) {
                Ok(u) => uses.push(u),
                Err(e) => errors.push(e),
            },
            "ignore" if statement.iter().any(|t| matches!(t.kind, Kind::Punct('=', _))) => {
                tokens_ts.extend_from_slice(statement);
            }
            "lang" if is_bytes => {
                errors.push(Error::new(first.at, "`lang;` says a language of text: a lexer over bytes has none"));
            }
            _ => match Directive::of(kw) {
                Some(Directive::Ast) => {
                    if saw_ast.replace(first.at).is_some() {
                        errors.push(Error::new(first.at, "`ast` is declared twice"));
                    }
                    match statement {
                        [_, Tree { kind: Kind::Punct(';', _), .. }] => {}
                        [_, Tree { kind: Kind::Ident(w), .. }, Tree { kind: Kind::Punct(';', _), .. }] if w == "spans" => {}
                        _ => errors.push(Error::new(first.at, "expected `;` or `spans`: `ast;` or `ast spans;`")),
                    }
                }
                Some(Directive::Reader) => directives.extend_from_slice(statement),
                Some(Directive::Tokens | Directive::Terminal) => {
                    errors.push(Error::new(first.at, format!("`{kw}` is `grammar!`'s: here a rule names a token by its name or by its text")));
                }
                Some(_) => directives.extend_from_slice(statement),
                None => tokens_ts.extend_from_slice(statement),
            },
        }
    }
    directives.extend(rules);

    let mut extras = TokenExtras::default();
    let tokens = tree::read_partial(&tokens_ts, *close, |content| match is_bytes {
        true => Tokens::Bytes(bytes_body_inner(content, "Token".to_string(), name_at, Some(&mut extras), Some(&mut errors))),
        false => Tokens::Text(lexer_body_inner(content, "Token".to_string(), name_at, Some(&mut extras), Some(&mut errors))),
    });
    let mut grammar = tree::read_partial(&directives, *close, |content| {
        grammar_body_inner(content, name.to_string(), name_at, Body::Parser, Some(&mut errors))
    });
    if let (Some(ast_at), Some(_)) = (saw_ast, grammar.no_ast) {
        errors.push(Error::new(ast_at, "`ast;` and `no_ast;` cannot both be written in the same `parser!`"));
    }
    if let Err(e) = merge_token_extras(&mut grammar, extras) {
        errors.push(e);
    }
    let mut parser = Parser { tokens, grammar, uses: Vec::new(), text: None };
    for use_ in uses {
        let Some(inner) = resolve(&use_.path) else {
            // Stop immediately so `parser.rs` can fetch missing `use` targets.
            return (None, vec![Error::new(use_.at, format!("a use names no parser the reader gave: `{}` is not one of them", use_.path))]);
        };
        match parser.include(&use_.alias, use_.at, &inner, use_.mode.as_deref()) {
            Ok(merged) => parser = merged,
            Err(e) => errors.push(e),
        }
    }
    (Some(parser), errors)
}

/// What a position of an [`Extension`] is counted from, a byte of its
/// text being that many past it: so that what a parser extended is
/// refused for is known to be the extension's or the parser's own.
pub const EXTENSION: u32 = 1 << 31;

/// `name { … }`, statements to add to a parser: tokens, `let`s, modes,
/// `keywords`, labels, `ignore`, and rules, as [`parser`] reads them.
/// It says no `ws` and no `start`, which are the parser's, and no
/// `use`, which is read by a parser's own reader.
pub fn extension(src: &str) -> Result<Extension, Error> {
    let trees = tree::trees_from(src, EXTENSION)?;
    halves(&trees, At { at: EXTENSION + src.len() as u32, source: 0 }, |is_bytes, name, name_at, tokens, directives, uses, close, _saw_ast| {
        if let Some(use_) = uses.first() {
            return Err(Error::new(use_.at, "an extension says no `use`: it is the parser's"));
        }
        if let (true, Some(first)) = (is_bytes, tokens.first()) {
            return Err(Error::new(first.at, "a lexer over bytes is not extended: an extension of one is rules alone"));
        }
        let mut extras = TokenExtras::default();
        let LexerParts { lets, ws, tokens, modes, keywords, comments, .. } = tree::read(tokens, close, |c| lexer_parts(c, Some(&mut extras)))?;
        if let Some(ws) = ws {
            return Err(Error::new(ws.pos, "an extension says no `ws`: it is the parser's"));
        }
        let mut grammar = tree::read(directives, close, |content| grammar_body(content, name.to_string(), name_at, Body::Extension))?;
        merge_token_extras(&mut grammar, extras)?;
        Ok(Extension { pos: name_at, lets, tokens, modes, keywords, comments, grammar })
    })
}

/// `use path as d;` or `use path as d in mode;`: what a `use` says, the
/// parser it names — a path, `inner::date`, whose last segment is the
/// parser and the rest where it is — resolved by whoever read the
/// description ([`parser_with`]), included under the alias, in the
/// mode.
struct Said {
    path: String,
    alias: String,
    mode: Option<String>,
    /// Where the alias is: the parser is included there, and a refusal
    /// in it is drawn there.
    at: At,
}

/// One `use` statement, its `;` and all: `use`, the path, `as`, the
/// alias, and `in mode` or `;`. The path is as many segments as it is
/// written with, `inner::date` or `::inner::date`.
fn said_use(statement: &[Tree]) -> Result<Said, Error> {
    let shape = || Error::new(statement[0].at, "expected `use path as d;` or `use path as d in mode;`");
    let end = statement[statement.len() - 1].at;
    tree::read(statement, end, |input| {
        if input.word(0) != Some("use") {
            return Err(shape());
        }
        input.skip(1);
        let path = path(input)?;
        if input.word(0) != Some("as") {
            return Err(Error::new(input.pos(), "expected `as` and then the alias the parser is included under"));
        }
        input.skip(1);
        let at = input.pos();
        let Some(alias) = input.name(0) else {
            return Err(Error::new(at, "expected the alias the parser is included under"));
        };
        input.skip(1);
        let mode = match input.word(0) {
            Some("in") => {
                input.skip(1);
                let at = input.pos();
                let Some(mode) = input.name(0) else {
                    return Err(Error::new(at, "expected the mode the parser is included in"));
                };
                input.skip(1);
                Some(mode.to_string())
            }
            _ => None,
        };
        input.punct(";")?;
        Ok(Said { path, alias: alias.to_string(), mode, at })
    })
}

/// Inline token modifiers (`ignore`, `"label"`) gathered from the lexer
/// half of a `parser!`.
#[derive(Default)]
struct TokenExtras {
    ignores: Vec<Named>,
    ignore_flags: Vec<(String, bool, At)>,
    labels: Vec<(String, String, At)>,
}

fn record_token_ignore(extras: &mut TokenExtras, name: &str, ignored: bool, at: At) -> Result<(), Error> {
    if let Some((_, prev, _)) = extras.ignore_flags.iter().find(|(n, _, _)| n == name) {
        if *prev != ignored {
            return Err(Error::new(
                at,
                format!("token `{name}` is marked `ignore` in one mode and not in another"),
            ));
        }
        return Ok(());
    }
    extras.ignore_flags.push((name.to_string(), ignored, at));
    if ignored {
        extras.ignores.push(Named { name: name.to_string(), pos: at });
    }
    Ok(())
}

fn record_token_label(extras: &mut TokenExtras, name: String, label: String, at: At) -> Result<(), Error> {
    if let Some((_, existing, _)) = extras.labels.iter().find(|(n, _, _)| n == &name) {
        if existing != &label {
            return Err(Error::new(
                at,
                format!("token `{name}` has conflicting labels: `{existing}` and `{label}`"),
            ));
        }
        return Ok(());
    }
    extras.labels.push((name, label, at));
    Ok(())
}

fn merge_token_extras(grammar: &mut Grammar, extras: TokenExtras) -> Result<(), Error> {
    for ign in extras.ignores {
        if !grammar.ignores.iter().any(|existing| existing.name == ign.name) {
            grammar.ignores.push(ign);
        }
    }
    for (name, label, at) in extras.labels {
        if let Some((_, existing)) = grammar.token_labels.iter().find(|(n, _)| n == &name) {
            if existing != &label {
                return Err(Error::new(
                    at,
                    format!("token `{name}` has conflicting labels: `{existing}` and `{label}`"),
                ));
            }
            continue;
        }
        grammar.token_labels.push((name, label));
    }
    Ok(())
}

/// Whether `slice` begins with zero or more rule modifiers (`silent`,
/// `choose`, `skip`) followed by `rule`.
fn is_rule_head(slice: &[Tree]) -> bool {
    let mut k = 0;
    while let Some(Tree { kind: Kind::Ident(w), .. }) = slice.get(k) {
        if matches!(w.as_str(), "silent" | "choose" | "skip") {
            k += 1;
        } else {
            return w == "rule";
        }
    }
    false
}

/// A parser's body by its halves: whether it is over bytes, its name
/// and where, the statements of the lexer and those of the grammar, the
/// rules last, its `use`s, where the body closes, and whether `ast;`
/// was written.
fn halves<T>(
    trees: &[Tree],
    whole: At,
    read: impl FnOnce(bool, &str, At, &[Tree], &[Tree], Vec<Said>, At, Option<At>) -> Result<T, Error>,
) -> Result<T, Error> {
    let shape = || Error::new(whole, "expected `name { … }` or `pub name { … }`");
    let at = trees.iter().position(|tree| matches!(tree.kind, Kind::Group(Delim::Brace, ..)));
    let at = at.filter(|at| *at > 0 && *at + 1 == trees.len()).ok_or_else(shape)?;
    let (Kind::Ident(name), Kind::Group(_, body, close)) = (&trees[at - 1].kind, &trees[at].kind) else { return Err(shape()) };
    let name_at = trees[at - 1].at;
    let is_bytes = at >= 2 && matches!(&trees[at - 2].kind, Kind::Ident(word) if word == "bytes");
    // Before the name a visibility and nothing else.
    tree::read(&trees[..at - 1 - usize::from(is_bytes)], whole, visibility).map_err(|_| shape())?;

    // A statement ends at `;`, but a rule (with optional modifiers) and
    // a mode at their braces.
    let (mut statements, mut current): (Vec<&[Tree]>, usize) = (Vec::new(), 0);
    for (i, tree) in body.iter().enumerate() {
        let first = |word: &str| matches!(&body[current].kind, Kind::Ident(kw) if kw == word);
        let braced = is_rule_head(&body[current..]) || (first("mode") && i - current == 2);
        let ends = match &tree.kind {
            Kind::Punct(';', _) => true,
            Kind::Group(Delim::Brace, ..) => braced,
            _ => false,
        };
        if ends {
            statements.push(&body[current..=i]);
            current = i + 1;
        }
    }
    if let Some(stray) = body.get(current) {
        return Err(Error::new(stray.at, "this statement has no `;` to end it"));
    }

    let (mut tokens, mut directives, mut rules, mut uses) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut saw_ast: Option<At> = None;
    for statement in statements {
        let first = &statement[0];
        let Kind::Ident(kw) = &first.kind else {
            return Err(Error::new(first.at, "expected a token `Name = …;` or one of `start`, `rule`, `label`, `skip`, `choose`, `steps`"));
        };
        if is_rule_head(statement) {
            rules.extend_from_slice(statement);
            continue;
        }
        match kw.as_str() {
            "mode" if !is_bytes => tokens.extend_from_slice(statement),
            "use" if !is_bytes => uses.push(said_use(statement)?),
            "ignore" if statement.iter().any(|t| matches!(t.kind, Kind::Punct('=', _))) => {
                tokens.extend_from_slice(statement);
            }
            // A language of text, which a lexer over bytes does not read.
            "lang" if is_bytes => {
                return Err(Error::new(first.at, "`lang;` says a language of text: a lexer over bytes has none"));
            }
            // Both are always on, and may be written.
            _ => match Directive::of(kw) {
                Some(Directive::Ast) => {
                    if saw_ast.replace(first.at).is_some() {
                        return Err(Error::new(first.at, "`ast` is declared twice"));
                    }
                    match statement {
                        [_, Tree { kind: Kind::Punct(';', _), .. }] => {}
                        [_, Tree { kind: Kind::Ident(w), .. }, Tree { kind: Kind::Punct(';', _), .. }] if w == "spans" => {}
                        _ => return Err(Error::new(first.at, "expected `;` or `spans`: `ast;` or `ast spans;`")),
                    }
                }
                Some(Directive::Reader) => directives.extend_from_slice(statement),
                Some(Directive::Tokens | Directive::Terminal) => {
                    return Err(Error::new(first.at, format!("`{kw}` is `grammar!`'s: here a rule names a token by its name or by its text")));
                }
                Some(_) => directives.extend_from_slice(statement),
                None => tokens.extend_from_slice(statement),
            },
        }
    }
    directives.extend(rules);
    read(is_bytes, name, name_at, &tokens, &directives, uses, *close, saw_ast)
}

/// `pub`, `pub(crate)`, `pub(in path)`, or nothing: passed over.
fn visibility(input: &mut Cursor<'_>) -> Result<(), Error> {
    if input.word(0) != Some("pub") {
        return Ok(());
    }
    input.skip(1);
    if let Some(inner) = input.inside(0, Delim::Paren) {
        let restricted = match inner.first().map(|tree| &tree.kind) {
            Some(Kind::Ident(word)) if matches!(word.as_str(), "crate" | "self" | "super") => inner.len() == 1,
            Some(Kind::Ident(word)) => word == "in",
            _ => false,
        };
        if restricted {
            input.skip(1);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------
// A lexer over text.

struct LexerReader {
    lets: Vec<lexer::Let>,
    broken_lets: HashSet<String>,
}

fn lexer_body(content: &mut Cursor<'_>, name: String, at: At, extras: Option<&mut TokenExtras>) -> Result<lexer::Lexer, Error> {
    let LexerParts { lets, ws, tokens, modes, keywords, lang, comments } = lexer_parts(content, extras)?;
    let Some(ws) = ws else {
        return Err(Error::new(at, "the lexer must define `ws = …` (whitespace)"));
    };
    Ok(lexer::Lexer { name, pos: at, lets, ws, tokens, modes, keywords, lang, comments })
}

fn lexer_body_inner(
    content: &mut Cursor<'_>,
    name: String,
    at: At,
    extras: Option<&mut TokenExtras>,
    errors: Option<&mut Vec<Error>>,
) -> lexer::Lexer {
    let mut errs_buf = Vec::new();
    let errs = errors.unwrap_or(&mut errs_buf);
    let mut saw_broken_ws = false;
    let LexerParts { lets, ws, tokens, modes, keywords, lang, comments } =
        lexer_parts_inner(content, extras, Some(errs), Some(&mut saw_broken_ws));
    let ws = match ws {
        Some(ws) => ws,
        None => {
            if !saw_broken_ws {
                errs.push(Error::new(at, "the lexer must define `ws = …` (whitespace)"));
            }
            Expr { pos: at, kind: ExprKind::Sym(' ') }
        }
    };
    lexer::Lexer { name, pos: at, lets, ws, tokens, modes, keywords, lang, comments }
}

/// The statements of a lexer: its `let`s, `ws` if it is said, the
/// tokens of the top level, the modes, whether `keywords` is said,
/// whether `lang` is said, and the comments.
struct LexerParts {
    lets: Vec<lexer::Let>,
    ws: Option<Expr>,
    tokens: Vec<lexer::Token>,
    modes: Vec<lexer::Mode>,
    keywords: bool,
    lang: Option<At>,
    comments: Vec<lexer::Comment>,
}

fn lexer_parts(content: &mut Cursor<'_>, extras: Option<&mut TokenExtras>) -> Result<LexerParts, Error> {
    let mut errs = Vec::new();
    let parts = lexer_parts_inner(content, extras, Some(&mut errs), None);
    match errs.into_iter().next() {
        Some(e) => Err(e),
        None => Ok(parts),
    }
}

fn lexer_parts_inner(
    content: &mut Cursor<'_>,
    mut extras: Option<&mut TokenExtras>,
    mut errors: Option<&mut Vec<Error>>,
    mut saw_broken_ws: Option<&mut bool>,
) -> LexerParts {
    let mut cx = LexerReader { lets: Vec::new(), broken_lets: HashSet::new() };
    let mut ws: Option<Expr> = None;
    let mut tokens: Vec<lexer::Token> = Vec::new();
    let mut modes = Vec::new();
    let mut keywords = false;
    let mut lang: Option<At> = None;
    let mut comments = Vec::new();
    while !content.is_empty() {
        let start = content.save();
        let head_word = content.word(0).map(str::to_string);
        let second_word = content.word(1).map(str::to_string);
        let braced = head_word.as_deref() == Some("mode");
        let res: Result<(), Error> = (|| {
            if cx.named(content)? {
                return Ok(());
            }
            let (mut ident, mut ident_at) = content.ident()?;
            if ident == "lang" && content.peek(";") {
                content.punct(";")?;
                if lang.replace(ident_at).is_some() {
                    return Err(Error::new(ident_at, "`lang` is declared twice"));
                }
                return Ok(());
            }
            if ident == "keywords" && content.peek(";") {
                content.punct(";")?;
                keywords = true;
                return Ok(());
            }
            // `comment "#";`, `comment "/*" "*/";`
            if ident == "comment" && content.peek_str() {
                let (open, _) = content.string()?;
                let close = match content.peek_str() {
                    true => Some(content.string()?.0),
                    false => None,
                };
                content.punct(";")?;
                comments.push(lexer::Comment { pos: ident_at, open, close });
                return Ok(());
            }
            if ident == "mode" && content.name(0).is_some() {
                let (mode, mode_at) = content.ident()?;
                let (mut body, _) = content.group(Delim::Brace)?;
                modes.push(cx.mode_body(mode, mode_at, &mut body, extras.as_deref_mut())?);
                return Ok(());
            }
            let ignored = ident == "ignore" && !content.peek("=") && !content.peek(";");
            if ignored {
                let Some(_ext) = extras.as_deref_mut() else {
                    return Err(Error::new(ident_at, "`ignore` on a token belongs in `parser!`, not a standalone `lexer!`"));
                };
                let (tok, tok_at) = content.ident()?;
                ident = tok;
                ident_at = tok_at;
                if ident == "ws" {
                    return Err(Error::new(ident_at, "`ws` is already skipped and cannot be marked `ignore`"));
                }
            }
            if ident == "any" {
                return Err(Error::new(ident_at, "`any` is reserved for any single character"));
            }
            if ident != "ws"
                && let Some(ext) = extras.as_deref_mut()
            {
                record_token_ignore(ext, &ident, ignored, ident_at)?;
            }
            let inline_label = if content.peek_str() {
                let (label, label_at) = content.string()?;
                if ident == "ws" {
                    return Err(Error::new(label_at, "`ws` cannot have a label"));
                }
                Some((label, label_at))
            } else {
                None
            };
            if let Some((label, label_at)) = inline_label {
                let Some(ext) = extras.as_deref_mut() else {
                    return Err(Error::new(label_at, "inline token labels belong in `parser!`, not a standalone `lexer!`"));
                };
                record_token_label(ext, ident.clone(), label, label_at)?;
            }
            if ident != "ws" && tokens.iter().any(|token| ident == token.name) {
                return Err(Error::new(ident_at, "duplicate token name in mode `main`"));
            }
            content.punct("=")?;
            let expr = cx.top(content)?;
            if ident == "ws" {
                content.punct(";")?;
                ws = Some(expr);
            } else {
                let then = cx.then(content)?;
                content.punct(";")?;
                tokens.push(lexer::Token { name: ident, pos: ident_at, expr, then });
            }
            Ok(())
        })();
        if let Err(e) = res {
            if let Some(errs) = errors.as_deref_mut() {
                errs.push(e);
                if head_word.as_deref() == Some("let")
                    && let Some(name) = second_word
                {
                    cx.broken_lets.insert(name);
                }
                if head_word.as_deref() == Some("ws")
                    && let Some(flag) = saw_broken_ws.as_deref_mut()
                {
                    *flag = true;
                }
                content.skip_statement(start, braced);
            }
        }
    }
    LexerParts { lets: cx.lets, ws, tokens, modes, keywords, lang, comments }
}

impl LexerReader {
    /// The optional `=> push x` / `=> goto x` / `=> pop` after a token's expression.
    fn then(&mut self, input: &mut Cursor<'_>) -> Result<Then, Error> {
        if input.eat("=>").is_none() {
            return Ok(Then::Stay);
        }
        let (word, at) = input.ident()?;
        match word.as_str() {
            "pop" => Ok(Then::Pop),
            "push" => input.ident().map(|(mode, at)| Then::Push(mode, at)),
            "goto" => input.ident().map(|(mode, at)| Then::Goto(mode, at)),
            _ => Err(Error::new(at, "expected `push <mode>`, `goto <mode>` or `pop`")),
        }
    }

    /// `let name = expr;`
    fn named(&mut self, input: &mut Cursor<'_>) -> Result<bool, Error> {
        if input.word(0) != Some("let") {
            return Ok(false);
        }
        input.skip(1);
        let (name, at) = input.ident()?;
        if name == "any" {
            return Err(Error::new(at, "`any` is reserved for any single character"));
        }
        input.punct("=")?;
        let expr = self.top(input)?;
        input.punct(";")?;
        if self.lets.iter().any(|named| name == named.name) {
            return Err(Error::new(at, lexer::named_twice(&name)));
        }
        self.lets.push(lexer::Let { name, pos: at, expr });
        Ok(true)
    }

    /// A `mode` block's body, with its braces already open.
    fn mode_body(
        &mut self,
        name: String,
        at: At,
        body: &mut Cursor<'_>,
        mut extras: Option<&mut TokenExtras>,
    ) -> Result<lexer::Mode, Error> {
        let mut ws = None;
        let mut tokens: Vec<lexer::Token> = Vec::new();
        while !body.is_empty() {
            if self.named(body)? {
                continue;
            }
            let (mut ident, mut ident_at) = body.ident()?;
            let ignored = ident == "ignore" && !body.peek("=") && !body.peek(";");
            if ignored {
                let Some(_ext) = extras.as_deref_mut() else {
                    return Err(Error::new(ident_at, "`ignore` on a token belongs in `parser!`, not a standalone `lexer!`"));
                };
                let (tok, tok_at) = body.ident()?;
                ident = tok;
                ident_at = tok_at;
                if ident == "ws" {
                    return Err(Error::new(ident_at, "`ws` is already skipped and cannot be marked `ignore`"));
                }
            }
            if ident == "any" {
                return Err(Error::new(ident_at, "`any` is reserved for any single character"));
            }
            if ident != "ws"
                && let Some(ext) = extras.as_deref_mut()
            {
                record_token_ignore(ext, &ident, ignored, ident_at)?;
            }
            let inline_label = if body.peek_str() {
                let (label, label_at) = body.string()?;
                if ident == "ws" {
                    return Err(Error::new(label_at, "`ws` cannot have a label"));
                }
                Some((label, label_at))
            } else {
                None
            };
            if let Some((label, label_at)) = inline_label {
                let Some(ext) = extras.as_deref_mut() else {
                    return Err(Error::new(label_at, "inline token labels belong in `parser!`, not a standalone `lexer!`"));
                };
                record_token_label(ext, ident.clone(), label, label_at)?;
            }
            if ident != "ws" && tokens.iter().any(|token| ident == token.name) {
                return Err(Error::new(ident_at, format!("token `{ident}` is declared twice in mode `{name}`")));
            }
            body.punct("=")?;
            let expr = self.top(body)?;
            if ident == "ws" {
                body.punct(";")?;
                ws = Some(expr);
            } else {
                let then = self.then(body)?;
                body.punct(";")?;
                tokens.push(lexer::Token { name: ident, pos: ident_at, expr, then });
            }
        }
        Ok(lexer::Mode { name, pos: at, ws, tokens })
    }

    /// Alternation level: `diff | diff | …`.
    fn top(&mut self, input: &mut Cursor<'_>) -> Result<Expr, Error> {
        let mut branches = vec![self.diff(input)?];
        while input.eat("|").is_some() {
            branches.push(self.diff(input)?);
        }
        Ok(match branches.len() {
            1 => branches.remove(0),
            _ => Expr { pos: branches[0].pos, kind: ExprKind::Alt(branches) },
        })
    }

    /// Difference level: `seq - seq - …`.
    fn diff(&mut self, input: &mut Cursor<'_>) -> Result<Expr, Error> {
        let first = self.seq(input)?;
        if !input.peek("-") {
            return Ok(first);
        }
        let mut terms = vec![first];
        while input.eat("-").is_some() {
            terms.push(self.seq(input)?);
        }
        Ok(Expr { pos: terms[0].pos, kind: ExprKind::Diff(terms) })
    }

    /// Sequence level: juxtaposed postfix atoms.
    fn seq(&mut self, input: &mut Cursor<'_>) -> Result<Expr, Error> {
        let mut parts = Vec::new();
        while !(input.is_empty() || input.peek(";") || input.peek("|") || input.peek("-") || input.peek("=>")) {
            parts.push(self.postfix(input)?);
        }
        match parts.len() {
            0 => Err(input.error("expected an expression")),
            1 => Ok(parts.remove(0)),
            _ => Ok(Expr { pos: parts[0].pos, kind: ExprKind::Concat(parts) }),
        }
    }

    fn postfix(&mut self, input: &mut Cursor<'_>) -> Result<Expr, Error> {
        let mut atom = self.atom(input)?;
        for _ in 0..=POSTFIXES {
            if input.eat("*").is_some() {
                atom = Expr { pos: atom.pos, kind: ExprKind::Star(Box::new(atom)) };
            } else if input.eat("+").is_some() {
                atom = Expr { pos: atom.pos, kind: ExprKind::Plus(Box::new(atom)) };
            } else if input.eat("?").is_some() {
                atom = Expr { pos: atom.pos, kind: ExprKind::Opt(Box::new(atom)) };
            } else if input.peek_group(Delim::Brace) {
                let (mut inner, brace_at) = input.group(Delim::Brace)?;
                if inner.is_empty() {
                    return Err(Error::new(brace_at, "expected a count `{n}` or range `{m..=n}`"));
                }
                if inner.eat("..").is_some() {
                    return Err(Error::new(brace_at, "repetition must have a lower and upper bound: `{n}` or `{m..=n}`"));
                }
                let (lo_str, lo_at) = inner.int()?;
                let lo = number(& (lo_str, lo_at))?;
                let pos = atom.pos;
                let kind = if inner.eat("..=").is_some() {
                    if inner.is_empty() {
                        return Err(Error::new(brace_at, "repetition must have an upper bound"));
                    }
                    let hi = number(&inner.int()?)?;
                    if lo > hi {
                        return Err(Error::new(brace_at, format!("repetition range `{lo}..={hi}` is empty")));
                    }
                    if hi as usize > parso_core::re::REPEAT_LIMIT {
                        return Err(Error::new(brace_at, format!("a count past the limit of {}", parso_core::re::REPEAT_LIMIT)));
                    }
                    ExprKind::Range(Box::new(atom), lo, hi)
                } else if inner.eat("..").is_some() {
                    if inner.is_empty() {
                        return Err(Error::new(brace_at, "repetition must have an upper bound"));
                    }
                    let hi_excl = number(&inner.int()?)?;
                    if lo >= hi_excl {
                        return Err(Error::new(brace_at, format!("repetition range `{lo}..{hi_excl}` is empty")));
                    }
                    let hi = hi_excl - 1;
                    if hi as usize > parso_core::re::REPEAT_LIMIT {
                        return Err(Error::new(brace_at, format!("a count past the limit of {}", parso_core::re::REPEAT_LIMIT)));
                    }
                    ExprKind::Range(Box::new(atom), lo, hi)
                } else {
                    if lo as usize > parso_core::re::REPEAT_LIMIT {
                        return Err(Error::new(lo_at, format!("a count past the limit of {}", parso_core::re::REPEAT_LIMIT)));
                    }
                    ExprKind::Times(Box::new(atom), lo)
                };
                if !inner.is_empty() {
                    return Err(inner.error("unexpected input inside repetition braces"));
                }
                atom = Expr { pos, kind };
            } else {
                return Ok(atom);
            }
        }
        Err(too_many_postfixes(input.pos()))
    }

    fn atom(&mut self, input: &mut Cursor<'_>) -> Result<Expr, Error> {
        if input.peek_group(Delim::Bracket) {
            let (mut inner, at) = input.group(Delim::Bracket)?;
            let mut expr = self.class(&mut inner)?;
            expr.pos = at;
            return Ok(expr);
        }
        if input.peek_group(Delim::Paren) {
            let (mut inner, _) = input.group(Delim::Paren)?;
            return self.top(&mut inner);
        }
        if input.name(0).is_some() {
            let (name, at) = input.ident()?;
            if name == "any" {
                return Ok(Expr { pos: at, kind: ExprKind::Any });
            }
            if !self.lets.iter().any(|named| name == named.name) {
                if self.broken_lets.contains(&name) {
                    return Ok(Expr { pos: at, kind: ExprKind::Sym('a') });
                }
                return Err(Error::new(at, lexer::unnamed(&name)));
            }
            return Ok(Expr { pos: at, kind: ExprKind::Named(name) });
        }
        match input.lit()? {
            (Lit::Str(text), at) => Ok(Expr { pos: at, kind: ExprKind::Str(text) }),
            (Lit::Char(c), at) => Ok(Expr { pos: at, kind: ExprKind::Sym(c) }),
            (Lit::Folded(text), at) => Ok(Expr { pos: at, kind: ExprKind::Fold(text) }),
            (_, at) => Err(Error::new(at, "expected a literal, class or group")),
        }
    }

    fn class(&mut self, input: &mut Cursor<'_>) -> Result<Expr, Error> {
        let at = input.pos();
        let negated = input.eat("^").is_some();
        let mut ranges = Vec::new();
        while !input.is_empty() {
            let lo = match input.lit()? {
                (Lit::Char(lo), _) => lo,
                (_, at) => return Err(Error::new(at, "classes contain character literals")),
            };
            let hi = if input.eat("..=").is_some() {
                let (hi, hi_at) = input.lit()?;
                let Lit::Char(hi) = hi else { return Err(Error::new(hi_at, "range end must be a character")) };
                if hi < lo {
                    return Err(Error::new(hi_at, "range end precedes its start"));
                }
                hi
            } else if let Some(dots_at) = input.eat("..") {
                return Err(Error::new(dots_at, "character ranges are inclusive: write `'a'..='z'`"));
            } else {
                lo
            };
            ranges.push((lo, hi));
        }
        if ranges.is_empty() {
            return Err(Error::new(at, "empty character class"));
        }
        Ok(Expr { pos: at, kind: ExprKind::Class(ranges, negated) })
    }
}

// ---------------------------------------------------------------------
// A lexer over bytes.

struct BytesReader {
    lets: Vec<bytes::Let>,
    broken_lets: HashSet<String>,
}

fn bytes_body(content: &mut Cursor<'_>, name: String, at: At, extras: Option<&mut TokenExtras>) -> Result<bytes::Lexer, Error> {
    let mut errs = Vec::new();
    let model = bytes_body_inner(content, name, at, extras, Some(&mut errs));
    match errs.into_iter().next() {
        Some(e) => Err(e),
        None => Ok(model),
    }
}

fn bytes_body_inner(
    content: &mut Cursor<'_>,
    name: String,
    at: At,
    mut extras: Option<&mut TokenExtras>,
    mut errors: Option<&mut Vec<Error>>,
) -> bytes::Lexer {
    let mut cx = BytesReader { lets: Vec::new(), broken_lets: HashSet::new() };
    let mut tokens: Vec<bytes::Token> = Vec::new();
    let mut end: Option<bytes::End> = None;
    let mut top = false;
    let taken = |name: &str, tokens: &[bytes::Token], end: &Option<bytes::End>| {
        tokens.iter().any(|token| name == token.name) || end.as_ref().is_some_and(|end| name == end.name)
    };
    while !content.is_empty() {
        let start = content.save();
        let head_word = content.word(0).map(str::to_string);
        let second_word = content.word(1).map(str::to_string);
        let res: Result<(), Error> = (|| {
            // `let name = …;`: a part of a token and no token.
            if content.word(0) == Some("let") {
                content.skip(1);
                let (named, named_at) = content.ident()?;
                content.punct("=")?;
                let bytes = cx.alternatives(content)?;
                content.punct(";")?;
                if named == "any" || cx.lets.iter().any(|before| named == before.name) {
                    return Err(Error::new(named_at, bytes::named_twice(&named)));
                }
                cx.lets.push(bytes::Let { name: named, pos: named_at, bytes });
                return Ok(());
            }
            let (mut ident, mut ident_at) = content.ident()?;
            if ident == "lang" && content.peek(";") {
                return Err(Error::new(ident_at, "`lang;` says a language of text: a lexer over bytes has none"));
            }
            if ident == "end" && content.name(0).is_some() {
                let (named, named_at) = content.ident()?;
                if content.peek_str() {
                    let (label, label_at) = content.string()?;
                    let Some(ext) = extras.as_deref_mut() else {
                        return Err(Error::new(label_at, "inline token labels belong in `parser!`, not a standalone `lexer!`"));
                    };
                    record_token_label(ext, named.clone(), label, label_at)?;
                }
                let mut close = None;
                if content.eat("=").is_some() {
                    let at = content.pos();
                    close = Some((at, cx.sequence(content)?));
                }
                content.punct(";")?;
                if end.is_some() {
                    return Err(Error::new(ident_at, "the end token is declared twice"));
                }
                if taken(&named, &tokens, &end) {
                    return Err(Error::new(named_at, "duplicate token name"));
                }
                end = Some(bytes::End { name: named, pos: named_at, close });
                return Ok(());
            }
            if ident == "top" && content.name(0).is_some() {
                let (named, named_at) = content.ident()?;
                if content.peek_str() {
                    let (label, label_at) = content.string()?;
                    let Some(ext) = extras.as_deref_mut() else {
                        return Err(Error::new(label_at, "inline token labels belong in `parser!`, not a standalone `lexer!`"));
                    };
                    record_token_label(ext, named.clone(), label, label_at)?;
                }
                content.punct("=")?;
                let form = cx.form(content)?;
                content.punct(";")?;
                if top {
                    return Err(Error::new(ident_at, "the top token is declared twice"));
                }
                if taken(&named, &tokens, &end) {
                    return Err(Error::new(named_at, "duplicate token name"));
                }
                if !matches!(form.action, bytes::Action::Extent(..)) {
                    return Err(Error::new(
                        form.pos,
                        "the top token is a container that says its length in bytes: `top Doc = extent(u32le - 4);`",
                    ));
                }
                top = true;
                tokens.push(bytes::Token { name: named, pos: named_at, forms: vec![form], top: true });
                return Ok(());
            }
            let ignored = ident == "ignore" && !content.peek("=") && !content.peek(";");
            if ignored {
                let Some(ext) = extras.as_deref_mut() else {
                    return Err(Error::new(ident_at, "`ignore` on a token belongs in `parser!`, not a standalone `lexer!`"));
                };
                let (tok, tok_at) = content.ident()?;
                ident = tok;
                ident_at = tok_at;
                ext.ignores.push(Named { name: ident.clone(), pos: ident_at });
            }
            if content.peek_str() {
                let (label, label_at) = content.string()?;
                let Some(ext) = extras.as_deref_mut() else {
                    return Err(Error::new(label_at, "inline token labels belong in `parser!`, not a standalone `lexer!`"));
                };
                record_token_label(ext, ident.clone(), label, label_at)?;
            }
            if ident == "ws" || ident == "mode" {
                return Err(Error::new(
                    ident_at,
                    format!("a byte lexer has no `{ident}`: its tokens abut and nothing is skipped between them"),
                ));
            }
            if taken(&ident, &tokens, &end) {
                return Err(Error::new(ident_at, "duplicate token name"));
            }
            content.punct("=")?;
            let mut forms = vec![cx.form(content)?];
            while content.eat("|").is_some() {
                forms.push(cx.form(content)?);
            }
            content.punct(";")?;
            tokens.push(bytes::Token { name: ident, pos: ident_at, forms, top: false });
            Ok(())
        })();
        if let Err(e) = res {
            if let Some(errs) = errors.as_deref_mut() {
                errs.push(e);
                if head_word.as_deref() == Some("let")
                    && let Some(name) = second_word
                {
                    cx.broken_lets.insert(name);
                }
                content.skip_statement(start, false);
            }
        }
    }
    bytes::Lexer { name, pos: at, lets: cx.lets, tokens, end }
}

/// The most postfixes one part takes: each is a level the expression
/// nests, and no more are needed to say anything.
const POSTFIXES: usize = 4;

#[cold]
fn too_many_postfixes(at: At) -> Error {
    Error::new(at, format!("more than {POSTFIXES} postfixes on one part"))
}

fn byte(input: &mut Cursor<'_>) -> Result<u8, Error> {
    match input.lit()? {
        (Lit::Byte(b), _) => Ok(b),
        (Lit::Int(digits), at) => digits.parse().map_err(|_| Error::new(at, "a byte is 0 to 255")),
        (_, at) => Err(Error::new(at, "expected a byte: `0xC0` or `b'a'`")),
    }
}

fn is_action(input: &Cursor<'_>) -> bool {
    matches!(input.name(0), Some("bytes" | "items" | "extent")) && input.inside(1, Delim::Paren).is_some()
}

/// `[k *] source [+ k]` or `[k *] source - k`, or a constant alone; and
/// whether the field is still to be added to the header.
fn count(input: &mut Cursor<'_>) -> Result<(Count, bool), Error> {
    let small = |n: (String, At)| n.0.parse::<u8>().map_err(|_| Error::new(n.1, "a constant in a count is 0 to 255"));
    let signed = |n: (String, At)| n.0.parse::<i8>().map_err(|_| Error::new(n.1, "a count has 0 to 127 added to it or taken off it"));
    let times = if input.peek_int() {
        let n = small(input.int()?)?;
        if input.is_empty() {
            let plus = i8::try_from(n).map_err(|_| Error::new(input.pos(), "a count that is a constant is 0 to 127"))?;
            return Ok((Count { from: CountFrom::Tag(0), times: 1, plus }, false));
        }
        let star = input.punct("*")?;
        if n == 0 {
            return Err(Error::new(star, "a count is multiplied by zero"));
        }
        Some(n)
    } else {
        None
    };
    let source = |input: &mut Cursor<'_>| -> Result<(CountFrom, bool), Error> {
        let (mut word, mut at) = input.ident()?;
        let last = word == "last";
        if last {
            if input.name(0).is_none() {
                return Ok((CountFrom::Field(1), false));
            }
            (word, at) = input.ident()?;
            if word == "tag" || word == "varint" {
                return Err(Error::new(at, "`last` is before a field, `last u16`, or alone for the header's last byte"));
            }
        }
        let from = match word.as_str() {
            "tag" => {
                input.punct("&")?;
                CountFrom::Tag(small(input.int()?)?)
            }
            "u8" => CountFrom::Field(1),
            "varint" => CountFrom::VARINT,
            field => {
                let (bits, little) = match field.strip_suffix("le") {
                    Some(bits) => (bits, true),
                    None => (field, false),
                };
                let width = bits.strip_prefix('u').and_then(|bits| bits.parse::<u8>().ok());
                match width {
                    Some(bits) if bits % 8 == 0 && (16..=64).contains(&bits) => match little {
                        true => CountFrom::little(bits / 8),
                        false => CountFrom::Field(bits / 8),
                    },
                    _ => {
                        return Err(Error::new(
                            at,
                            "a count is read from `tag & mask`, the header's first byte, from a field the header ends with, \
                             `u8`, `u16`, `u24`, `u32` … `u64` big-endian or `u16le` … `u64le` little, from the `varint` it ends with, \
                             or after `last` from such a field in the bytes the header already has",
                        ));
                    }
                }
            }
        };
        Ok((from, !last))
    };
    let (from, add) = if input.peek_group(Delim::Paren) {
        let (mut inner, _) = input.group(Delim::Paren)?;
        source(&mut inner)?
    } else {
        source(input)?
    };
    let plus = if input.eat("+").is_some() {
        signed(input.int()?)?
    } else if input.eat("-").is_some() {
        -signed(input.int()?)?
    } else {
        0
    };
    Ok((Count { from, times: times.unwrap_or(1), plus }, add))
}

impl BytesReader {
    fn atom(&self, input: &mut Cursor<'_>) -> Result<bytes::Bytes, Error> {
        use bytes::Bytes;
        if input.peek_group(Delim::Paren) {
            let (mut inner, _) = input.group(Delim::Paren)?;
            let expr = self.alternatives(&mut inner)?;
            if !inner.is_empty() {
                return Err(inner.error("unexpected input in the group"));
            }
            return Ok(expr);
        }
        if input.peek_group(Delim::Bracket) {
            let (mut inner, _) = input.group(Delim::Bracket)?;
            let negated = inner.eat("^").is_some();
            let mut ranges = Vec::new();
            while !inner.is_empty() {
                let lo = byte(&mut inner)?;
                let hi = match inner.eat("..=") {
                    Some(dots) => {
                        let hi = byte(&mut inner)?;
                        if hi < lo {
                            return Err(Error::new(dots, "the range is empty"));
                        }
                        hi
                    }
                    None => lo,
                };
                ranges.push((lo, hi));
            }
            if ranges.is_empty() {
                return Err(Error::new(inner.pos(), "the class is empty"));
            }
            return Ok(Bytes::Class(ranges, negated));
        }
        if input.name(0).is_some() {
            let (word, at) = input.ident()?;
            if word == "any" {
                return Ok(Bytes::Any);
            }
            if !self.lets.iter().any(|named| word == named.name) {
                if self.broken_lets.contains(&word) {
                    return Ok(Bytes::Any);
                }
                return Err(Error::new(at, bytes::unnamed(&word)));
            }
            return Ok(Bytes::Named(word));
        }
        match input.lit()? {
            (Lit::Byte(b), _) => Ok(Bytes::Text(vec![b])),
            (Lit::ByteStr(text), _) if !text.is_empty() => Ok(Bytes::Text(text)),
            (Lit::Int(digits), at) => {
                let b = digits.parse::<u8>().map_err(|_| Error::new(at, "a byte is 0 to 255"))?;
                Ok(Bytes::Text(vec![b]))
            }
            (_, at) => Err(Error::new(
                at,
                "expected bytes: `0xC0`, `b'a'`, `b\"text\"`, a class in `[…]` or `any`; text in quotes is a char lexer's",
            )),
        }
    }

    fn postfixed(&self, input: &mut Cursor<'_>) -> Result<bytes::Bytes, Error> {
        use bytes::Bytes;
        let mut expr = self.atom(input)?;
        for _ in 0..=POSTFIXES {
            if input.eat("*").is_some() {
                expr = Bytes::Star(Box::new(expr));
            } else if input.eat("+").is_some() {
                expr = Bytes::Plus(Box::new(expr));
            } else if input.eat("?").is_some() {
                expr = Bytes::Opt(Box::new(expr));
            } else if input.peek_group(Delim::Brace) {
                let (mut inner, _) = input.group(Delim::Brace)?;
                // `{n}` is that many, `{..n}` any number up to it.
                let upto = inner.eat("..").is_some();
                let n = number(&inner.int()?)?;
                expr = match upto {
                    true => Bytes::Upto(Box::new(expr), n),
                    false => Bytes::Times(Box::new(expr), n),
                };
            } else {
                return Ok(expr);
            }
        }
        Err(too_many_postfixes(input.pos()))
    }

    fn sequence(&self, input: &mut Cursor<'_>) -> Result<bytes::Bytes, Error> {
        let mut parts = Vec::new();
        while !input.is_empty() && !input.peek("|") && !input.peek(";") && !is_action(input) {
            parts.push(self.postfixed(input)?);
        }
        match parts.len() {
            0 => Err(input.error("expected bytes")),
            1 => Ok(parts.remove(0)),
            _ => Ok(bytes::Bytes::Concat(parts)),
        }
    }

    fn alternatives(&self, input: &mut Cursor<'_>) -> Result<bytes::Bytes, Error> {
        let mut parts = vec![self.sequence(input)?];
        while input.eat("|").is_some() {
            parts.push(self.sequence(input)?);
        }
        Ok(if parts.len() == 1 { parts.remove(0) } else { bytes::Bytes::Alt(parts) })
    }

    fn form(&mut self, input: &mut Cursor<'_>) -> Result<bytes::Form, Error> {
        use bytes::{Action, Form};
        let pos = input.pos();
        // A header may be its count's field and nothing before it.
        let header = if is_action(input) { bytes::Bytes::Concat(Vec::new()) } else { self.sequence(input)? };
        let (mut action, mut action_pos) = (Action::Plain, pos);
        if is_action(input) {
            let (word, at) = input.ident()?;
            action_pos = at;
            let (mut inner, _) = input.group(Delim::Paren)?;
            if let Some(dots) = inner.eat("..") {
                if word != "items" || !inner.is_empty() {
                    return Err(Error::new(dots, "`items(..)` is items up to the end token's own bytes; nothing else is uncounted"));
                }
                return Ok(Form { pos, header, action: Action::Open, action_pos });
            }
            let (count, add) = count(&mut inner)?;
            if !inner.is_empty() {
                return Err(inner.error("unexpected input after the count"));
            }
            // `last` is said of a field: a tag is in the header as it is.
            let last = !add && !matches!(count.from.written(), Written::Tag(_));
            action = match word.as_str() {
                "bytes" => Action::Bytes(count, last),
                "items" => Action::Items(count, last),
                _ => Action::Extent(count, last),
            };
        }
        let form = Form { pos, header, action, action_pos };
        // What a form is refused for is said here, where it is read.
        form.lowered(&self.lets)?;
        Ok(form)
    }
}

// ---------------------------------------------------------------------
// A grammar.

/// `left`, `right` or `none`, a name or none, and braces: a tier next.
fn peek_tier(input: &Cursor<'_>) -> Option<Assoc> {
    let assoc = match input.name(0)? {
        "left" => Assoc::Left,
        "right" => Assoc::Right,
        "none" => Assoc::None,
        _ => return None,
    };
    let named = usize::from(input.name(1).is_some());
    input.inside(1 + named, Delim::Brace).is_some().then_some(assoc)
}

/// The productions of a rule's body or of a tier's: `seq = "label",`.
fn alts(body: &mut Cursor<'_>, text: bool) -> Result<Vec<Alt>, Error> {
    let mut alts = Vec::new();
    while !body.is_empty() && peek_tier(body).is_none() {
        let at = body.pos();
        let items = seq(body, text)?;
        // A rule's only production may go without a label.
        let (label, pos) = match body.eat("=") {
            Some(_) => body.string()?,
            None if body.is_empty() || body.peek(",") => (String::new(), at),
            None => {
                body.punct("=")?;
                unreachable!("there is no `=`")
            }
        };
        body.eat(",");
        alts.push(Alt { items, label, pos });
    }
    Ok(alts)
}

/// `sep(`, `sep1(`, `sep_trailing(` or `sep1_trailing(` next: a
/// separated list, whether it needs an item, and whether a separator may
/// end it.
fn peek_sep(input: &Cursor<'_>) -> Option<(bool, bool)> {
    let word = input.name(0)?;
    if input.inside(1, Delim::Paren).is_none() {
        return None;
    }
    match word {
        "sep" => Some((false, false)),
        "sep1" => Some((true, false)),
        "sep_trailing" => Some((false, true)),
        "sep1_trailing" => Some((true, true)),
        _ => None,
    }
}

/// One symbol with its postfix, if any: `x*`, `x+`, `x?`.
fn postfix(input: &mut Cursor<'_>, item: Item) -> Item {
    if input.eat("*").is_some() {
        Item::Rep { items: vec![item], plus: false }
    } else if input.eat("+").is_some() {
        Item::Rep { items: vec![item], plus: true }
    } else if input.eat("?").is_some() {
        Item::Opt(vec![item])
    } else {
        item
    }
}

fn seq(input: &mut Cursor<'_>, text: bool) -> Result<Vec<Item>, Error> {
    let mut items = Vec::new();
    while !(input.is_empty() || input.peek("=") || input.peek(",") || input.peek("|")) {
        // `name:item`: the next symbol, named.
        let field = match input.peek_field() {
            true => {
                let (name, pos) = (input.word(0).expect("peeked").to_string(), input.pos());
                input.skip(2);
                Some(Named { name, pos })
            }
            false => None,
        };
        let before = items.len();
        seq_one(input, text, &mut items)?;
        if let Some(name) = field {
            if items.len() != before + 1 {
                return Err(Error::new(name.pos, format!("`{}:` names one symbol", name.name)));
            }
            let item = items.pop().expect("one");
            items.push(Item::Named(name, Box::new(item)));
        }
    }
    Ok(items)
}

/// One symbol and its postfix onto `items`; a group of one alternative
/// with no postfix is its items.
fn seq_one(input: &mut Cursor<'_>, text: bool, items: &mut Vec<Item>) -> Result<(), Error> {
    {
        if input.is_empty() || input.peek("=") || input.peek(",") || input.peek("|") {
            return Err(input.error("expected a symbol"));
        }
        if input.eat("@").is_some() {
            let (name, at) = input.ident()?;
            items.push(Item::Action(Named { name, pos: at }));
            return Ok(());
        }
        if input.peek_group(Delim::Bracket) {
            let (mut content, _) = input.group(Delim::Bracket)?;
            items.push(Item::Opt(seq(&mut content, text)?));
        } else if input.peek_group(Delim::Paren) {
            let (mut content, _) = input.group(Delim::Paren)?;
            let mut alts: Vec<Choice> = vec![Choice::new(Vec::new())];
            while !content.is_empty() {
                if content.eat("|").is_some() {
                    alts.push(Choice::new(Vec::new()));
                    continue;
                }
                // `a = "label"`: the alternative's name in the group's enum.
                if content.eat("=").is_some() {
                    let (name, pos) = content.string()?;
                    alts.last_mut().expect("one at least").label = Some(Named { name, pos });
                    continue;
                }
                let part = seq(&mut content, text)?;
                if part.is_empty() {
                    return Err(content.error("expected a symbol, `|` or `)`"));
                }
                alts.last_mut().expect("one at least").items.extend(part);
            }
            let labelled = alts.iter().any(|alt| alt.label.is_some());
            if input.peek("*") || input.peek("+") {
                let plus = input.eat("+").is_some();
                if !plus {
                    input.punct("*")?;
                }
                if alts.len() > 1 || labelled {
                    return Err(Error::new(input.pos(), "repetition groups cannot contain `|`"));
                }
                items.push(Item::Rep { items: alts.remove(0).items, plus });
            } else if input.eat("?").is_some() {
                items.push(Item::Opt(if alts.len() > 1 || labelled { vec![Item::Group(alts)] } else { alts.remove(0).items }));
            } else if alts.len() > 1 || labelled {
                items.push(Item::Group(alts));
            } else {
                items.extend(alts.remove(0).items);
            }
        } else if text && input.peek_folded() {
            return Err(Error::new(input.pos(), crate::lexer::FOLDED_IN_RULE));
        } else if text && (input.peek_char() || input.peek_str()) {
            // A parser's rule says text as itself, in either quotes.
            let (said, at) = match input.lit()? {
                (Lit::Str(text), at) => (text, at),
                (Lit::Char(c), at) => (c.to_string(), at),
                _ => unreachable!("peeked"),
            };
            let item = postfix(input, Item::Text(said, at));
            items.push(item);
        } else if input.peek_char() {
            let (c, at) = input.char()?;
            let item = postfix(input, Item::Char(c, at));
            items.push(item);
        } else if let Some((plus, trailing)) = peek_sep(input) {
            input.skip(1);
            let (mut content, _) = input.group(Delim::Paren)?;
            let item = seq(&mut content, text)?;
            if item.is_empty() {
                return Err(content.error("a separated list needs an item before the `,`"));
            }
            if content.eat(",").is_none() {
                return Err(content.error("expected `,` and then the separator"));
            }
            let sep = seq(&mut content, text)?;
            if sep.is_empty() {
                return Err(content.error("a separated list needs a separator; for none, write `x*` or `x+`"));
            }
            if !content.is_empty() {
                return Err(content.error("expected `)` after the separator"));
            }
            items.push(Item::Sep { item, sep, plus, trailing });
        } else {
            let (name, at) = input.ident()?;
            let item = postfix(input, Item::Ref(name, at));
            items.push(item);
        }
    }
    Ok(())
}

/// `a::b::C`, as it is written with no blanks.
fn path(input: &mut Cursor<'_>) -> Result<String, Error> {
    let mut out = String::new();
    if input.eat("::").is_some() {
        out.push_str("::");
    }
    loop {
        match input.word(0) {
            Some(word @ ("super" | "self" | "crate" | "Self")) => {
                out.push_str(word);
                input.skip(1);
            }
            _ => out.push_str(&input.ident()?.0),
        }
        if input.eat("::").is_none() {
            return Ok(out);
        }
        out.push_str("::");
    }
}

/// Whose statements a grammar's body is: a grammar's, a parser's, whose
/// rules may say text as itself, or an extension's, whose rule may be
/// tiers alone, more of a rule there already is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Body {
    Grammar,
    Parser,
    Extension,
}

/// A directive a grammar's or a parser's body says, `tokens path;` to
/// `ast spans;`: the words the halves' dispatch and the body's own
/// reader both read, and the body's refusal says — one table of them,
/// and not a list of words in each of its readers.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Directive {
    Tokens,
    Start,
    Label,
    Terminal,
    Skip,
    Choose,
    Ignore,
    Nesting,
    Tables,
    Steps,
    Reader,
    Ast,
    NoAst,
    Semantics,
    Output,
    Silent,
    Lang,
}

impl Directive {
    /// Every directive, in the order the body's refusal says them.
    const ALL: [Directive; 17] = [
        Directive::Tokens,
        Directive::Start,
        Directive::Label,
        Directive::Terminal,
        Directive::Skip,
        Directive::Choose,
        Directive::Ignore,
        Directive::Nesting,
        Directive::Tables,
        Directive::Steps,
        Directive::Reader,
        Directive::Ast,
        Directive::NoAst,
        Directive::Semantics,
        Directive::Output,
        Directive::Silent,
        Directive::Lang,
    ];

    /// The word it is said by.
    fn word(self) -> &'static str {
        match self {
            Directive::Tokens => "tokens",
            Directive::Start => "start",
            Directive::Label => "label",
            Directive::Terminal => "terminal",
            Directive::Skip => "skip",
            Directive::Choose => "choose",
            Directive::Ignore => "ignore",
            Directive::Nesting => "nesting",
            Directive::Tables => "tables",
            Directive::Steps => "steps",
            Directive::Reader => "reader",
            Directive::Ast => "ast",
            Directive::NoAst => "no_ast",
            Directive::Semantics => "semantics",
            Directive::Output => "output",
            Directive::Silent => "silent",
            Directive::Lang => "lang",
        }
    }

    /// The directive a word says, `None` where it says none.
    fn of(word: &str) -> Option<Directive> {
        Self::ALL.into_iter().find(|directive| directive.word() == word)
    }

    /// Every directive's word, in the order the body's refusal says
    /// them, each quoted: what `expected …` lists.
    fn words() -> String {
        Self::ALL.iter().map(|directive| format!("`{}`", directive.word())).collect::<Vec<_>>().join(", ")
    }
}

fn grammar_body(content: &mut Cursor<'_>, name: String, at: At, body: Body) -> Result<Grammar, Error> {
    let mut errs = Vec::new();
    let model = grammar_body_inner(content, name, at, body, Some(&mut errs));
    match errs.into_iter().next() {
        Some(e) => Err(e),
        None => Ok(model),
    }
}

fn grammar_body_inner(
    content: &mut Cursor<'_>,
    name: String,
    at: At,
    body: Body,
    mut errors: Option<&mut Vec<Error>>,
) -> Grammar {
    let (text, partial) = (body != Body::Grammar, body == Body::Extension);
    let mut out = Grammar {
        name,
        pos: at,
        tokens: None,
        start: None,
        labels: Vec::new(),
        token_labels: Vec::new(),
        terminals: Vec::new(),
        ignores: Vec::new(),
        nesting: crate::grammar::Nesting::Default,
        rules: Vec::new(),
        skips: Vec::new(),
        chooses: Vec::new(),
        tables: false,
        ast: None,
        ast_spans: false,
        no_ast: None,
        semantics: None,
        output: None,
        silents: Vec::new(),
        steps: None,
        reader: None,
        lang: None,
    };
    let named = |input: &mut Cursor<'_>| input.ident().map(|(name, pos)| Named { name, pos });
    while !content.is_empty() {
        let start = content.save();
        let is_rule_stmt = {
            let mut k = 0;
            loop {
                match content.word(k) {
                    Some("silent" | "choose" | "skip") => k += 1,
                    Some("rule") => break true,
                    _ => break false,
                }
            }
        };
        let res: Result<(), Error> = (|| {
            let (kw, kw_at) = content.ident()?;
            // Check for `rule ...` or `<modifiers...> rule ...`.
            let rule_ahead = if kw == "rule" {
                true
            } else if matches!(kw.as_str(), "silent" | "choose" | "skip") {
                let mut k = 0;
                loop {
                    match content.word(k) {
                        Some("silent" | "choose" | "skip") => k += 1,
                        Some("rule") => break true,
                        _ => break false,
                    }
                }
            } else {
                false
            };
            if rule_ahead {
                let (mut is_silent, mut is_choose, mut is_skip) = (false, false, false);
                let mut apply_mod = |m: &str, m_at: At| -> Result<(), Error> {
                    let flag = match m {
                        "silent" => &mut is_silent,
                        "choose" => &mut is_choose,
                        _ => &mut is_skip,
                    };
                    if *flag {
                        return Err(Error::new(m_at, format!("`{m}` modifier is repeated on this rule")));
                    }
                    *flag = true;
                    Ok(())
                };
                if kw != "rule" {
                    apply_mod(&kw, kw_at)?;
                    loop {
                        let (next, next_at) = content.ident()?;
                        if next == "rule" {
                            break;
                        }
                        apply_mod(&next, next_at)?;
                    }
                }
                let (rule, rule_at) = content.ident()?;
                if content.peek_str() {
                    let (label, label_at) = content.string()?;
                    if let Some((_, existing)) = out.token_labels.iter().find(|(n, _)| n == &rule) {
                        if existing != &label {
                            return Err(Error::new(label_at, format!("rule `{rule}` has conflicting labels: `{existing}` and `{label}`")));
                        }
                    } else {
                        out.token_labels.push((rule.clone(), label));
                    }
                }
                if is_silent {
                    if partial {
                        return Err(Error::new(rule_at, "`silent` is the parser's: an extension adds rules to a parser whose semantics are its own"));
                    }
                    out.silents.push(Named { name: rule.clone(), pos: rule_at });
                }
                if is_choose {
                    if partial {
                        return Err(Error::new(rule_at, "`choose` is the parser's: an extension adds rules to a parser whose entry points are its own"));
                    }
                    out.chooses.push(Named { name: rule.clone(), pos: rule_at });
                }
                if is_skip {
                    if partial {
                        return Err(Error::new(rule_at, "`skip` is the parser's: an extension adds rules to a parser whose recognizers are its own"));
                    }
                    out.skips.push(Named { name: rule.clone(), pos: rule_at });
                }
                let (mut body, _) = content.group(Delim::Brace)?;
                let mut tiers: Vec<Tier> = Vec::new();
                while let Some(assoc) = peek_tier(&body) {
                    body.skip(1);
                    let name = match body.name(0) {
                        Some(_) => Some(named(&mut body)?),
                        None => None,
                    };
                    let (mut tier, brace) = body.group(Delim::Brace)?;
                    let alts = alts(&mut tier, text)?;
                    if alts.is_empty() || !tier.is_empty() {
                        return Err(Error::new(brace, "a tier is productions, at least one, and no tier"));
                    }
                    tiers.push(Tier { assoc, name, alts });
                }
                let alts = alts(&mut body, text)?;
                if !body.is_empty() {
                    return Err(body.error("tiers stand before the productions that are in none"));
                }
                if alts.is_empty() && !(partial && !tiers.is_empty()) {
                    return Err(Error::new(
                        rule_at,
                        match tiers.is_empty() {
                            true => "a rule needs at least one alternative",
                            false => "after its tiers a rule needs the productions that are in none: what an operand is at its tightest",
                        },
                    ));
                }
                out.rules.push(Rule { name: rule, pos: rule_at, tiers, alts });
                return Ok(());
            }
            let directive = match Directive::of(&kw) {
                Some(directive) => directive,
                None => {
                    return Err(Error::new(kw_at, format!("expected {} or `rule`, got `{kw}`", Directive::words())));
                }
            };
            match directive {
                Directive::Tokens => {
                    let pos = content.pos();
                    out.tokens = Some(Named { name: path(content)?, pos });
                }
                Directive::Start => out.start = Some(named(content)?),
                Directive::Label => {
                    if content.peek_char() {
                        let (c, c_at) = content.char()?;
                        content.punct("=")?;
                        let (label, label_at) = content.string()?;
                        if let Some((_, existing)) = out.labels.iter().find(|(ch, _)| *ch == c) {
                            if existing != &label {
                                return Err(Error::new(label_at, format!("terminal `{c}` has conflicting labels: `{existing}` and `{label}`")));
                            }
                        } else {
                            let _ = c_at;
                            out.labels.push((c, label));
                        }
                    } else {
                        let (token, _) = content.ident()?;
                        content.punct("=")?;
                        let (label, label_at) = content.string()?;
                        if let Some((_, existing)) = out.token_labels.iter().find(|(n, _)| n == &token) {
                            if existing != &label {
                                return Err(Error::new(label_at, format!("token `{token}` has conflicting labels: `{existing}` and `{label}`")));
                            }
                        } else {
                            out.token_labels.push((token, label));
                        }
                    }
                }
                Directive::Terminal => {
                    let (exact, _) = content.char()?;
                    content.punct("=")?;
                    out.terminals.push(Terminal { exact, token: named(content)? });
                }
                Directive::Skip => {
                    if partial {
                        return Err(Error::new(kw_at, "`skip` is the parser's: an extension adds rules to a parser whose recognizers are its own"));
                    }
                    out.skips.push(named(content)?);
                }
                Directive::Ast | Directive::Semantics | Directive::Steps | Directive::Reader => {
                    let flag = match directive {
                        Directive::Ast => &mut out.ast,
                        Directive::Semantics => &mut out.semantics,
                        Directive::Steps => &mut out.steps,
                        _ => &mut out.reader,
                    };
                    if flag.replace(kw_at).is_some() {
                        return Err(Error::new(kw_at, format!("`{kw}` is declared twice")));
                    }
                    if directive == Directive::Semantics && partial {
                        return Err(Error::new(kw_at, "`semantics;` is the parser's: an extension adds rules to a parser whose semantics are its own"));
                    }
                    if directive == Directive::Ast
                        && let Some((word, at)) = content.name(0).map(|w| (w.to_string(), content.pos()))
                    {
                        if word != "spans" {
                            return Err(Error::new(at, "expected `;` or `spans`: `ast;` or `ast spans;`"));
                        }
                        content.skip(1);
                        out.ast_spans = true;
                    }
                }
                Directive::Lang => {
                    if !text || partial {
                        let whose = match body {
                            Body::Grammar => "a `grammar!`'s tokens are a `lexer!`'s, whose languages it does not have",
                            _ => "an extension adds rules to a parser whose `lang;` is its own",
                        };
                        return Err(Error::new(kw_at, format!("`lang;` is a `lexer!`'s and a `parser!`'s: {whose}")));
                    }
                    if out.lang.replace(kw_at).is_some() {
                        return Err(Error::new(kw_at, "`lang` is declared twice"));
                    }
                }
                Directive::Output => {
                    let mut names = Vec::new();
                    loop {
                        names.push(named(content)?);
                        if content.eat(",").is_none() {
                            break;
                        }
                    }
                    if out.output.replace((kw_at, names)).is_some() {
                        return Err(Error::new(kw_at, "`output` is declared twice"));
                    }
                    if partial {
                        return Err(Error::new(kw_at, "`output;` is the parser's: an extension adds rules to a parser whose stops are its own"));
                    }
                }
                Directive::Silent => {
                    if partial {
                        return Err(Error::new(kw_at, "`silent` is the parser's: an extension adds rules to a parser whose semantics are its own"));
                    }
                    loop {
                        out.silents.push(named(content)?);
                        if content.eat(",").is_none() {
                            break;
                        }
                    }
                }
                Directive::NoAst => {
                    if !text {
                        return Err(Error::new(kw_at, "standalone `grammar!` already omits AST unless `ast;` is written; `no_ast;` is for `parser!`"));
                    }
                    if partial {
                        return Err(Error::new(kw_at, "`no_ast;` is the parser's: an extension adds rules to a parser whose AST setting is its own"));
                    }
                    if out.no_ast.replace(kw_at).is_some() {
                        return Err(Error::new(kw_at, "`no_ast` is declared twice"));
                    }
                }
                Directive::Tables => out.tables = true,
                Directive::Nesting => {
                    if out.nesting != crate::grammar::Nesting::Default {
                        return Err(Error::new(kw_at, "`nesting` is declared twice"));
                    }
                    if content.word(0) == Some("unlimited") {
                        content.skip(1);
                        out.nesting = crate::grammar::Nesting::Unlimited;
                    } else {
                        out.nesting = crate::grammar::Nesting::Limit(number(&content.int()?)?);
                    }
                }
                Directive::Ignore | Directive::Choose => {
                    if directive == Directive::Choose && partial {
                        return Err(Error::new(kw_at, "`choose` is the parser's: an extension adds rules to a parser whose entry points are its own"));
                    }
                    loop {
                        let name = named(content)?;
                        match directive {
                            Directive::Ignore => {
                                if !out.ignores.iter().any(|existing| existing.name == name.name) {
                                    out.ignores.push(name);
                                }
                            }
                            _ => out.chooses.push(name),
                        }
                        if content.eat(",").is_none() {
                            break;
                        }
                    }
                }
            }
            content.punct(";")?;
            Ok(())
        })();
        if let Err(e) = res {
            if let Some(errs) = errors.as_deref_mut() {
                errs.push(e);
                content.skip_statement(start, is_rule_stmt);
            }
        }
    }
    out
}
