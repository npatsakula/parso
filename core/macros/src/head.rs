//! What stands before a description, the macro's alone: the `#[plan]`
//! attribute, the visibility and the name, read off tokens that a parse
//! may yet refuse.

use proc_macro2::{Delimiter, Ident, TokenStream as TokenStream2, TokenTree};
use syn::parse::ParseStream;
use syn::Token;

/// `#[plan(states = N)]` before a lexer: how many states of a mode its
/// scanner has as code, the rest walked by the IR's tables, where the
/// macro would decide. For testing and measurement: the tokens and the
/// errors are the same of any. Inside the braces any `ident = expr` is a
/// token, so options can't live there.
fn parse_plan_attr(input: ParseStream) -> syn::Result<Option<usize>> {
    if !input.peek(Token![#]) {
        return Ok(None);
    }
    input.parse::<Token![#]>()?;
    let attr;
    syn::bracketed!(attr in input);
    let name: Ident = attr.parse()?;
    if name != "plan" {
        return Err(syn::Error::new(name.span(), "the only attribute here is `#[plan(...)]`"));
    }
    let items;
    syn::parenthesized!(items in attr);
    let key: Ident = items.parse()?;
    if key != "states" {
        return Err(syn::Error::new(key.span(), "`#[plan]` has one key, `states`"));
    }
    items.parse::<Token![=]>()?;
    let states = items.parse::<syn::LitInt>()?.base10_parse::<usize>()?;
    if !items.is_empty() {
        items.parse::<Token![,]>()?;
    }
    Ok(Some(states))
}

/// What stands before a description, the macro's alone: `#[plan(…)]`
/// for a lexer of text, and the visibility; and the rest.
pub(crate) fn macro_head(input: TokenStream2, plan: bool) -> syn::Result<(Option<usize>, syn::Visibility, TokenStream2)> {
    use syn::parse::Parser as _;
    (|input: ParseStream| {
        let overrides = if plan { parse_plan_attr(input)? } else { None };
        Ok((overrides, input.parse()?, input.parse()?))
    })
    .parse2(input)
}

/// Lowers a lexer/grammar name to a module identifier, escaping Rust
/// keywords as raw identifiers and rejecting un-escapable keywords.
pub(crate) fn module_ident(name: &Ident, lowercase: bool) -> syn::Result<Ident> {
    let raw_name = name.to_string();
    let stripped = raw_name.strip_prefix("r#").unwrap_or(&raw_name);
    let text = if lowercase { stripped.to_lowercase() } else { stripped.to_string() };
    if text.is_empty() || matches!(text.as_str(), "self" | "Self" | "super" | "crate" | "_") {
        return Err(syn::Error::new(name.span(), format!("`{raw_name}` cannot name a module")));
    }
    if syn::parse_str::<Ident>(&text).is_ok() {
        Ok(Ident::new(&text, name.span()))
    } else if syn::parse_str::<Ident>(&format!("r#{text}")).is_ok() {
        Ok(Ident::new_raw(&text, name.span()))
    } else {
        Err(syn::Error::new(name.span(), format!("`{raw_name}` is not a valid module identifier")))
    }
}

/// Builds an identifier from `name`, raw-escaping Rust keywords.
pub(crate) fn raw_safe_ident(name: &str, span: proc_macro2::Span) -> Ident {
    let raw = name.strip_prefix("r#").unwrap_or(name);
    if syn::parse_str::<Ident>(raw).is_ok() {
        Ident::new(raw, span)
    } else {
        Ident::new_raw(raw, span)
    }
}

/// Strips a leading `r#` from an identifier's spelling for prefixing.
pub(crate) fn strip_raw(name: &Ident) -> String {
    let s = name.to_string();
    s.strip_prefix("r#").unwrap_or(&s).to_string()
}

/// The visibility written before the name, the name, and the body in
/// braces: `pub Name { … }` or `name { … }`, attributes passed over.
pub(crate) fn head(input: TokenStream2) -> Option<(TokenStream2, Ident, TokenStream2)> {
    let tokens: Vec<TokenTree> = input.into_iter().collect();
    let at = tokens.windows(2).position(|w| {
        matches!(&w[0], TokenTree::Ident(i) if i != "pub")
            && matches!(&w[1], TokenTree::Group(g) if g.delimiter() == Delimiter::Brace)
    })?;
    let vis_from = tokens[..at].iter().position(|t| matches!(t, TokenTree::Ident(i) if i == "pub")).unwrap_or(at);
    // `bytes` before the name marks a byte lexer and is no part of the visibility.
    let marked = at > 0 && matches!(&tokens[at - 1], TokenTree::Ident(i) if i == "bytes");
    let vis_from = vis_from.min(at - usize::from(marked));
    let vis = tokens[vis_from..at - usize::from(marked)].iter().cloned().collect();
    let (TokenTree::Ident(name), TokenTree::Group(body)) = (&tokens[at], &tokens[at + 1]) else { return None };
    Some((vis, name.clone(), body.stream()))
}
