//! A `.proto` file read by a parso parser, its names looked up, and the
//! Rust it stands for: what `parso_protobuf::include_proto!` expands to.
//!
//! `syntax` is the reading, one `parser!`; `schema` what the files
//! say, every type a field names found; `emit` the structs and enums,
//! which derive `parso_protobuf`'s `ReadProto` and `WriteProto`.

#![forbid(unsafe_code)]

mod emit;
mod schema;
mod syntax;
#[cfg(test)]
mod tests;

use proc_macro2::{Span, TokenStream};
use std::path::PathBuf;

/// What `include_proto!` is given: `"path.proto"`, then any of
/// `include = "dir"`, `include = ["dir", …]`, `owned`, each after a comma.
struct Input {
    path: syn::LitStr,
    include: Vec<syn::LitStr>,
    owned: bool,
}

impl syn::parse::Parse for Input {
    fn parse(input: syn::parse::ParseStream<'_>) -> syn::Result<Self> {
        let path: syn::LitStr = input.parse()?;
        let mut out = Input { path, include: Vec::new(), owned: false };
        while !input.is_empty() {
            input.parse::<syn::Token![,]>()?;
            if input.is_empty() {
                break;
            }
            let key: syn::Ident = input.parse()?;
            match key.to_string().as_str() {
                "owned" => out.owned = true,
                "include" => {
                    input.parse::<syn::Token![=]>()?;
                    if input.peek(syn::token::Bracket) {
                        let list;
                        syn::bracketed!(list in input);
                        let dirs = list.parse_terminated(|i| i.parse::<syn::LitStr>(), syn::Token![,])?;
                        out.include.extend(dirs);
                    } else {
                        out.include.push(input.parse()?);
                    }
                }
                other => {
                    return Err(syn::Error::new(key.span(), format!("expected `include = \"dir\"` or `owned`, not `{other}`")));
                }
            }
        }
        Ok(out)
    }
}

/// `include_proto!`'s expansion, `krate` the path of `parso_protobuf`.
pub fn include_proto(input: TokenStream, krate: TokenStream) -> TokenStream {
    let input: Input = match syn::parse2(input) {
        Ok(input) => input,
        Err(e) => return e.to_compile_error(),
    };
    let Some(dir) = std::env::var_os("CARGO_MANIFEST_DIR") else {
        return syn::Error::new(input.path.span(), "a `.proto` is read from CARGO_MANIFEST_DIR, which is not set").to_compile_error();
    };
    let dir = PathBuf::from(dir);
    let root = dir.join(input.path.value());
    let paths = schema::Paths { include: input.include.iter().map(|d| dir.join(d.value())).collect() };
    match schema::Schema::load(&root, &input.path.value(), &paths) {
        Ok(schema) => emit::emit(&schema, &emit::Options { owned: input.owned, krate, well_known_here: false }),
        Err(e) => refused(&e, input.path.span()),
    }
}

/// The well-known types, as `parso_protobuf::wkt` has them: `owned`
/// for its module `owned`, nothing for its root.
pub fn well_known(input: TokenStream, krate: TokenStream) -> TokenStream {
    let owned = match input.to_string().as_str() {
        "" => false,
        "owned" => true,
        _ => return syn::Error::new(Span::call_site(), "the well-known types are made `owned` or as they are").to_compile_error(),
    };
    match schema::Schema::well_known() {
        Ok(schema) => emit::emit(&schema, &emit::Options { owned, krate, well_known_here: true }),
        Err(e) => refused(&e, Span::call_site()),
    }
}

/// A refusal at the macro: the file, line and column in its words, and
/// the line drawn, a span having no place in another file to point at.
fn refused(error: &schema::Error, at: Span) -> TokenStream {
    syn::Error::new(at, error.render()).to_compile_error()
}
