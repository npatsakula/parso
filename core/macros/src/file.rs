//! `parser!(pub file = "lang.parso")`, and `lexer!` and `grammar!`
//! alike: the description read from a file, relative to the crate's
//! `CARGO_MANIFEST_DIR`, in the text `parso::dsl::text` reads — what an
//! expansion's `DSL` holds, without a visibility, which is written
//! before `file` as it is before a name.
//!
//! The text is tokenized and expanded as if written in the braces. A
//! span cannot point into another file, so where the description is
//! refused the refusal is said again by `parso-dsl` over the file's
//! text, `path:line:col` and drawn, at the macro. The file is
//! `include_str!`ed, so cargo builds again when it changes.

use proc_macro2::{Delimiter, Group, Span, TokenStream as TokenStream2, TokenTree};
use quote::quote;

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Lexer,
    Grammar,
    Parser,
}

/// `[vis] file = "path"`: the visibility's tokens and the path's
/// literal, or `None` for any other input.
fn read(input: &TokenStream2) -> Option<(TokenStream2, syn::LitStr)> {
    let trees: Vec<TokenTree> = input.clone().into_iter().collect();
    let at = trees.iter().position(|tree| matches!(tree, TokenTree::Ident(i) if i == "file"))?;
    // Before it a visibility, `pub` and its parenthesis.
    let vis = &trees[..at];
    let is_vis = match vis {
        [] => true,
        [TokenTree::Ident(p)] => p == "pub",
        [TokenTree::Ident(p), TokenTree::Group(g)] => p == "pub" && g.delimiter() == Delimiter::Parenthesis,
        _ => false,
    };
    if !is_vis {
        return None;
    }
    let rest = &trees[at + 1..];
    let (TokenTree::Punct(eq), TokenTree::Literal(lit)) = (rest.first()?, rest.get(1)?) else { return None };
    if eq.as_char() != '=' {
        return None;
    }
    match &rest[2..] {
        [] => {}
        [TokenTree::Punct(p)] if matches!(p.as_char(), ',' | ';') => {}
        _ => return None,
    }
    let lit: syn::LitStr = syn::parse2(TokenTree::Literal(lit.clone()).into()).ok()?;
    Some((vis.iter().cloned().collect(), lit))
}

/// Whether `input` is `[vis] file = "…"`.
#[cfg(test)]
pub(crate) fn is_file_form(input: &TokenStream2) -> bool {
    read(input).is_some()
}

/// The expansion of a description in a file, or `None` where `input` is
/// no `file = "…"`. `again` is the macro, given the file's tokens.
pub(crate) fn expand(input: &TokenStream2, kind: Kind, again: fn(TokenStream2) -> TokenStream2) -> Option<TokenStream2> {
    let (vis, lit) = read(input)?;
    let Some(dir) = std::env::var_os("CARGO_MANIFEST_DIR") else {
        return Some(syn::Error::new(lit.span(), "`file = …` is read from CARGO_MANIFEST_DIR, which is not set").to_compile_error());
    };
    let path = std::path::Path::new(&dir).join(lit.value());
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) => return Some(syn::Error::new(lit.span(), format!("cannot read `{}`: {e}", path.display())).to_compile_error()),
    };
    let full = path.to_string_lossy().into_owned();
    // Cargo builds again when the file changes.
    let include = quote! { const _: &str = ::core::include_str!(#full); };
    let shown = lit.value();
    let out = match text.parse::<TokenStream2>() {
        Ok(tokens) => {
            let out = again(quote! { #vis #tokens });
            if !has_error(&out) {
                return Some(quote! { #include #out });
            }
            out
        }
        // Text that is no Rust tokens: what the reader says of it below.
        Err(_) => TokenStream2::new(),
    };
    // Refused: said over the file, where `parso-dsl` finds it; else the
    // macro's own words, which have no place in the file to point at.
    let message = match refusal(&text, kind) {
        Some(e) => {
            let (line, col) = line_col(&text, e.at.at as usize);
            let drawn = e.render(&text, &shown, &parso_core::diagnostic::Config::ascii());
            format!("{shown}:{line}:{col}: {}\n{drawn}", e.message)
        }
        None if out.is_empty() => format!("{shown}: the description is no Rust tokens"),
        None => return Some(quote! { #include #out }),
    };
    let error = syn::Error::new(Span::call_site(), message).to_compile_error();
    let out = without_errors(out);
    Some(quote! { #include #error #out })
}

/// What `parso-dsl` refuses the text for, as the macro would.
#[allow(clippy::result_large_err)]
fn refusal(text: &str, kind: Kind) -> Option<parso_dsl::Error> {
    use parso_dsl::{report, text as read};
    match kind {
        Kind::Parser => read::parser(text).and_then(|parser| parso_dsl::handle::Handle::build(&parser).map(drop)).err(),
        Kind::Grammar => read::grammar(text).and_then(|grammar| report::grammar(&grammar, &[]).map(drop)).err(),
        Kind::Lexer if is_bytes(text) => read::bytes(text).and_then(|lexer| report::bytes(&lexer).map(drop)).err(),
        Kind::Lexer => read::lexer(text).and_then(|lexer| report::lexer(&lexer).map(drop)).err(),
    }
}

fn is_bytes(text: &str) -> bool {
    text.split_whitespace().take(3).any(|word| word == "bytes")
}

/// The line and the column, from 1, of byte `at`.
fn line_col(text: &str, at: usize) -> (usize, usize) {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    let before = &text[..at];
    let line = before.matches('\n').count() + 1;
    let col = before.rsplit('\n').next().map_or(0, |last| last.chars().count()) + 1;
    (line, col)
}

fn is_compile_error(trees: &[TokenTree], at: usize) -> bool {
    matches!(&trees[at], TokenTree::Ident(i) if i == "compile_error")
        && matches!(trees.get(at + 1), Some(TokenTree::Punct(p)) if p.as_char() == '!')
        && matches!(trees.get(at + 2), Some(TokenTree::Group(_)))
}

fn has_error(out: &TokenStream2) -> bool {
    let trees: Vec<TokenTree> = out.clone().into_iter().collect();
    (0..trees.len()).any(|at| match &trees[at] {
        TokenTree::Group(g) => has_error(&g.stream()),
        _ => is_compile_error(&trees, at),
    })
}

/// `out` with each `::core::compile_error! { … }` taken out, at any depth.
fn without_errors(out: TokenStream2) -> TokenStream2 {
    let trees: Vec<TokenTree> = out.into_iter().collect();
    let mut kept: Vec<TokenTree> = Vec::with_capacity(trees.len());
    let mut at = 0;
    while at < trees.len() {
        if is_compile_error(&trees, at) {
            // The path before it, `::core::`.
            let path = |kept: &[TokenTree]| match kept {
                [.., TokenTree::Punct(a), TokenTree::Punct(b), TokenTree::Ident(core), TokenTree::Punct(c), TokenTree::Punct(d)] => {
                    [a, b, c, d].iter().all(|p| p.as_char() == ':') && (core == "core" || core == "std")
                }
                _ => false,
            };
            if path(&kept) {
                kept.truncate(kept.len() - 5);
            }
            at += 3;
            // A `;` after a parenthesized invocation.
            if matches!(trees.get(at), Some(TokenTree::Punct(p)) if p.as_char() == ';') {
                at += 1;
            }
            continue;
        }
        kept.push(match &trees[at] {
            TokenTree::Group(g) => {
                let mut inner = Group::new(g.delimiter(), without_errors(g.stream()));
                inner.set_span(g.span());
                TokenTree::Group(inner)
            }
            tree => tree.clone(),
        });
        at += 1;
    }
    kept.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_form_is_a_visibility_and_a_path() {
        let read = |ts: TokenStream2| read(&ts).map(|(vis, lit)| (vis.to_string(), lit.value()));
        assert_eq!(read(quote! { file = "a.parso" }), Some((String::new(), "a.parso".into())));
        assert_eq!(read(quote! { pub file = "a.parso" }), Some(("pub".into(), "a.parso".into())));
        assert_eq!(read(quote! { pub(crate) file = "a.parso", }), Some(("pub (crate)".into(), "a.parso".into())));
        // A description whose name is `file` is no path.
        assert_eq!(read(quote! { pub file { start x; } }), None);
        assert_eq!(read(quote! { calc { file = "x"; } }), None);
    }

    #[test]
    fn errors_are_taken_out_at_any_depth() {
        let out = quote! { pub mod m { ::core::compile_error! { "no" } pub fn f() {} } ::core::compile_error!("no"); struct S; };
        assert!(has_error(&out));
        let left = without_errors(out);
        assert!(!has_error(&left));
        assert_eq!(left.to_string(), quote! { pub mod m { pub fn f() {} } struct S; }.to_string());
    }

    #[test]
    fn a_place_is_its_line_and_column() {
        assert_eq!(line_col("ab\ncd", 0), (1, 1));
        assert_eq!(line_col("ab\ncd", 4), (2, 2));
    }
}
