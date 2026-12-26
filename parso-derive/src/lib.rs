//! What a format's derive is built from, before it knows the format.
//!
//! A derive for a format on parso, `ReadJson`, `WriteMsgpack` or one of
//! your own, is a proc-macro crate of its own, and this crate is what it
//! stands on: an ordinary library, so that a format outside this
//! repository derives the way the ones inside it do.
//!
//! - [`model`] reads a type: a field's name, aliases and default, a
//!   variant's name and kind, the container's attributes, `#[field]`,
//!   `#[alias]`, `#[default]`, `#[tag]`, `#[untagged]`, `#[deny_unknown]`.
//!   A derive emits from that and parses nothing.
//! - [`names`] is `#[rename_all = "camelCase"]` and its conventions.
//! - [`with_stand_in`] keeps a refused derive to one error.
//! - [`record`] is a whole derive, for a format whose structs are maps
//!   or arrays as MessagePack's and CBOR's are: say the crate and its
//!   traits' names, [`record::Format`].
//!
//! A format's derive crate is then its emission and little else:
//!
//! ```
//! use parso_derive::model::{parse_fields, trait_lifetime};
//! use parso_derive::names::parse_rename_all;
//! use quote::quote;
//!
//! // What `#[proc_macro_derive(ReadIni, attributes(field, rename_all))]`
//! // would call with its input.
//! fn expand(input: proc_macro2::TokenStream) -> proc_macro2::TokenStream {
//!     let input: syn::DeriveInput = match syn::parse2(input) {
//!         Ok(input) => input,
//!         Err(e) => return e.to_compile_error(),
//!     };
//!     let syn::Data::Struct(syn::DataStruct { fields: syn::Fields::Named(named), .. }) = &input.data else {
//!         return syn::Error::new_spanned(&input.ident, "ReadIni is for structs of named fields").to_compile_error();
//!     };
//!     let fields = match parse_rename_all(&input.attrs).and_then(|case| parse_fields(named, case)) {
//!         Ok(fields) => fields,
//!         Err(e) => return e.to_compile_error(),
//!     };
//!     let (name, life) = (&input.ident, trait_lifetime(&input.generics));
//!     let (idents, keys): (Vec<_>, Vec<_>) = fields.iter().map(|f| (&f.ident, &f.name)).unzip();
//!     quote! {
//!         impl<#life> ::my_ini::ReadIni<#life> for #name {
//!             fn read(section: &::my_ini::Section<#life>) -> ::core::result::Result<Self, ::my_ini::Error> {
//!                 ::core::result::Result::Ok(#name { #( #idents: section.get(#keys)?, )* })
//!             }
//!         }
//!     }
//! }
//!
//! let out = expand(quote! {
//!     #[rename_all = "kebab-case"]
//!     struct Server { listen_on: String, #[field = "max"] max_clients: u32 }
//! });
//! let out = out.to_string();
//! assert!(out.contains("\"listen-on\"") && out.contains("\"max\""));
//! ```
//!
//! The emitted code names the format's own crate by an absolute path,
//! `::my_ini::…`, as the derives here name `::parso_json::…`; the format
//! crate re-exports the derive beside its trait, so a user writes
//! `#[derive(my_ini::ReadIni)]` and never names the derive crate. A
//! format re-exported by a facade crate, as `parso` re-exports
//! `parso_bson` as `parso::bson`, finds its path by [`runtime`].

#![forbid(unsafe_code)]

pub mod model;
pub mod names;
pub mod record;

use proc_macro2::{TokenStream, TokenTree};

/// Whether `out` is nothing but a `compile_error!`, as a refusal made by
/// `syn::Error::to_compile_error` is.
pub fn is_only_error(out: &TokenStream) -> bool {
    let mut names = out.clone().into_iter().filter_map(|t| match t {
        TokenTree::Ident(i) => Some(i.to_string()),
        _ => None,
    });
    matches!((names.next().as_deref(), names.next().as_deref()), (Some("core"), Some("compile_error")) | (Some("compile_error"), _))
}

/// A derive that keeps its trait when it refuses the type.
///
/// An error alone leaves the type without the trait, and then every use
/// of it as one elsewhere in the file is an error of its own, for one
/// mistake in an attribute. So where `expand` gives nothing but an
/// error, `stand_in` is asked for an `impl` of the trait whose body is
/// never reached, `::core::unimplemented!()`, and it is emitted beside
/// the error. An input that is no type at all gets the error alone.
pub fn with_stand_in(
    input: TokenStream,
    expand: impl FnOnce(TokenStream) -> TokenStream,
    stand_in: impl FnOnce(&syn::DeriveInput) -> TokenStream,
) -> TokenStream {
    let mut out = expand(input.clone());
    if is_only_error(&out) && let Ok(input) = syn::parse2::<syn::DeriveInput>(input) {
        out.extend(stand_in(&input));
    }
    out
}

/// Where emitted code finds the format's crate `package` (its name in
/// Cargo, `parso-bson`): by that name where the user depends on it,
/// renamed or not; through the facade, `::parso::bson` for `module`
/// `bson`, where the user depends on `parso` alone; and otherwise by
/// its own name, `::parso_bson`, as the crate's own tests see it.
pub fn runtime(package: &str, module: &str) -> TokenStream {
    use proc_macro_crate::{crate_name, FoundCrate};
    let ident = |name: &str| proc_macro2::Ident::new(name, proc_macro2::Span::call_site());
    if let Ok(FoundCrate::Name(name)) = crate_name(package) {
        let name = ident(&name);
        return quote::quote! { ::#name };
    }
    if let Ok(FoundCrate::Name(name)) = crate_name("parso") {
        let (name, module) = (ident(&name), ident(module));
        return quote::quote! { ::#name::#module };
    }
    let name = ident(&package.replace('-', "_"));
    quote::quote! { ::#name }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quote::quote;

    #[test]
    fn a_refusal_is_told_from_an_emission() {
        let refusal = syn::Error::new(proc_macro2::Span::call_site(), "no").to_compile_error();
        assert!(is_only_error(&refusal));
        assert!(is_only_error(&quote! { compile_error!("no"); }));
        assert!(!is_only_error(&quote! { pub mod m { ::core::compile_error!("inside"); } }));
        assert!(!is_only_error(&TokenStream::new()));
    }

    #[test]
    fn a_refused_derive_gets_its_stand_in_and_one_that_reads_does_not() {
        let refuse = |_| quote! { compile_error!("no"); };
        let stand_in = |input: &syn::DeriveInput| {
            let name = &input.ident;
            quote! { impl T for #name {} }
        };
        let out = with_stand_in(quote! { struct P; }, refuse, stand_in).to_string();
        assert!(out.contains("compile_error") && out.contains("impl T for P"), "{out}");
        let out = with_stand_in(quote! { not a type }, refuse, stand_in).to_string();
        assert!(!out.contains("impl"), "{out}");
        let out = with_stand_in(quote! { struct P; }, |_| quote! { impl T for P { fn f() {} } }, stand_in).to_string();
        assert_eq!(out.matches("impl").count(), 1, "{out}");
    }
}
