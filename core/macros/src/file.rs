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

use proc_macro2::{Delimiter, Span, TokenStream as TokenStream2, TokenTree};
use quote::quote;

use crate::Refused;

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Lexer,
    Grammar,
    Parser,
}

/// `[vis] file = "path"`: the visibility's tokens, the `file` keyword span,
/// and the path's literal, or `None` for any other input.
fn read(input: &TokenStream2) -> Option<(TokenStream2, Span, syn::LitStr)> {
    let trees: Vec<TokenTree> = input.clone().into_iter().collect();
    let at = trees.iter().position(|tree| matches!(tree, TokenTree::Ident(i) if i == "file"))?;
    let file_span = trees[at].span();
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
    Some((vis.iter().cloned().collect(), file_span, lit))
}

/// Whether `input` is `[vis] file = "…"`.
#[cfg(test)]
pub(crate) fn is_file_form(input: &TokenStream2) -> bool {
    read(input).is_some()
}

/// The expansion of a description in a file, or `None` where `input` is
/// no `file = "…"`. `again` is the macro's expansion, given the file's
/// tokens: what it gave, or its refusal — the errors as the entry
/// emits them, and the same with them taken out (see `stub`).
pub(crate) fn expand(
    input: &TokenStream2,
    kind: Kind,
    again: fn(TokenStream2, bool) -> Result<TokenStream2, Refused>,
) -> Option<TokenStream2> {
    let (vis, file_span, lit) = read(input)?;
    let hover = crate::paths::resolve_runtime()
        .ok()
        .map(|rt| crate::hover::file_keyword(file_span, &rt))
        .unwrap_or_default();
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
    let include = quote! { const _: &str = ::core::include_str!(#full); #hover };
    let shown = lit.value();
    let (out, stayed) = match text.parse::<TokenStream2>() {
        Ok(tokens) => match again(quote! { #vis #tokens }, false) {
            Ok(out) => return Some(quote! { #include #out }),
            Err(refused) => (refused.out, refused.stayed),
        },
        // Text that is no Rust tokens: what the reader says of it below.
        Err(_) => (TokenStream2::new(), TokenStream2::new()),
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
    Some(quote! { #include #error #stayed })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_form_is_a_visibility_and_a_path() {
        let read = |ts: TokenStream2| read(&ts).map(|(vis, _, lit)| (vis.to_string(), lit.value()));
        assert_eq!(read(quote! { file = "a.parso" }), Some((String::new(), "a.parso".into())));
        assert_eq!(read(quote! { pub file = "a.parso" }), Some(("pub".into(), "a.parso".into())));
        assert_eq!(read(quote! { pub(crate) file = "a.parso", }), Some(("pub (crate)".into(), "a.parso".into())));
        // A description whose name is `file` is no path.
        assert_eq!(read(quote! { pub file { start x; } }), None);
        assert_eq!(read(quote! { calc { file = "x"; } }), None);
    }

    #[test]
    fn a_place_is_its_line_and_column() {
        assert_eq!(line_col("ab\ncd", 0), (1, 1));
        assert_eq!(line_col("ab\ncd", 4), (2, 2));
    }

    /// What a refused description in a file says: the dsl's error over
    /// the file's text, `path:line:col` and drawn, at the macro — and
    /// beside it the names that stay of what was refused, not the
    /// macro's own words.
    #[test]
    fn a_refused_description_in_a_file_is_said_over_the_file() {
        let input = quote! { file = "src/refused.parso" };
        let out = expand(&input, Kind::Parser, crate::parser::parser_stayed_in).expect("a file form");
        let out = out.to_string();
        assert!(out.contains("compile_error"), "{out}");
        assert!(out.contains("src/refused.parso:8:19: the grammar is ambiguous"), "{out}");
        assert!(out.contains("Error[parso::refused]: the grammar is ambiguous"), "{out}");
        // The names that stay: the lexer half, whole, its own module —
        // and the grammar's, refused, its stub names.
        assert!(out.contains("mod calc") && out.contains("pub enum Token { Plus , Num }"), "{out}");
        assert!(out.contains("pub enum Node { e }") && out.contains("pub enum Prod { add , num }"), "{out}");
    }
}
