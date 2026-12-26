//! What a format's derive is built from, before it knows the format.
//!
//! A derive for a format on parso, `ReadJson`, `WriteMsgpack` or one of
//! your own, is a proc-macro crate of its own, and this crate is what it
//! stands on: an ordinary library, so that a format outside this
//! repository derives the way the ones inside it do.
//!
//! - [`model`] reads a type: the container, its fields or variants, and
//!   what `#[parso(...)]` and the format's own `#[json(...)]`,
//!   `#[cbor(...)]` … say of each, in one shape. A derive emits from
//!   that and parses nothing; a mistake in an attribute is a compile
//!   error under it, in the same words for every format.
//! - [`emit`] is what every derive emits from a model, the pieces the
//!   record derive and a format's own derive both say: said once,
//!   with a parameter where the formats' emissions differ — the
//!   untagged order check's consts and checks among them,
//!   [`emit::Order`], and a type's text as a map's key where it says
//!   `text_key`, [`emit::text_key`].
//! - [`fields`] is a derived struct's hidden `Fields` and `WriteFields` —
//!   what a struct that has it `flatten`ed reads and writes through — and
//!   an enum's with a `tag`, emitted once for the record derive and
//!   JSON's, a [`fields::Dialect`] saying where they differ.
//! - [`names`] is `rename_all = "camelCase"` and its conventions.
//! - [`untagged`] is the untagged order check's structure: the pairs of
//!   an untagged enum's variants a format must tell apart, and where
//!   their payloads meet.
//! - [`with_stand_in`] keeps a refused derive to one error.
//!
//! The whole derive of the keyed family — MessagePack's, CBOR's, BSON's
//! and TOML's — is `parso-keyed-derive`'s own, built on this crate;
//! JSON's is its derive crate's.
//!
//! A format's derive crate is then its emission and little else:
//!
//! ```
//! use parso_derive::model::{self, Direction, Spec};
//! use quote::quote;
//!
//! // The format, said as its derive owns it: what the model asks of
//! // it, answered here, so that the model names no format by name —
//! // a format no crate here is, one of its own. What
//! // `#[proc_macro_derive(ReadIni, attributes(parso, ini))]` would
//! // call with its input.
//! const INI: Spec = Spec {
//!     ns: "ini",
//!     shown: "INI",
//!     null: false,
//!     int_keys: false,
//!     int_tag: false,
//!     sorted_keys: false,
//!     keeps_rest: false,
//!     nests_on_thread: false,
//!     by_name: true,
//!     empty_enum: false,
//!     own_keys: &[],
//!     refuses: &[],
//!     passes: &[],
//! };
//!
//! fn expand(input: proc_macro2::TokenStream) -> proc_macro2::TokenStream {
//!     let input: syn::DeriveInput = match syn::parse2(input) {
//!         Ok(input) => input,
//!         Err(e) => return e.to_compile_error(),
//!     };
//!     let c = match model::parse(&input, &INI, Direction::Read) {
//!         Ok(c) => c,
//!         Err(e) => return e.to_compile_error(),
//!     };
//!     let name = &c.ident;
//!     let (members, keys): (Vec<_>, Vec<_>) = c.fields().iter().map(|f| (&f.member, &f.name)).unzip();
//!     quote! {
//!         impl ::my_ini::ReadIni for #name {
//!             fn read(section: &::my_ini::Section) -> ::core::result::Result<Self, ::my_ini::Error> {
//!                 ::core::result::Result::Ok(#name { #( #members: section.get(#keys)?, )* })
//!             }
//!         }
//!     }
//! }
//!
//! let out = expand(quote! {
//!     #[parso(rename_all = "kebab-case")]
//!     struct Server { listen_on: String, #[ini(name = "max")] max_clients: u32 }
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

pub mod emit;
pub mod fields;
pub mod model;
pub mod names;
pub mod untagged;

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
/// its own name, `::parso_bson`, as the crate's own tests see it. A
/// `module` of `""` is the crate itself and not a module of it in the
/// facade — `::parso` there, `::parso_bson` by its name — which is
/// how the runtime and the record tier name theirs.
///
/// Finding it reads the manifests, so the answer is kept for the crate
/// being compiled and every later expansion in it takes it from there.
pub fn runtime(package: &str, module: &str) -> TokenStream {
    use proc_macro_crate::{crate_name, FoundCrate};
    use std::cell::RefCell;
    thread_local! {
        /// The path of each `package` found, by the manifest it was found for.
        static FOUND: RefCell<Vec<(String, String, Vec<String>)>> = const { RefCell::new(Vec::new()) };
    }
    let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    let kept = FOUND.with_borrow(|f| f.iter().find(|(m, p, _)| *m == manifest && p == package).map(|(.., path)| path.clone()));
    let path = kept.unwrap_or_else(|| {
        // The facade's `module` of the crate, where it is reached
        // through the facade and not by its own name.
        let through = |facade: String| match module {
            "" => vec![facade],
            _ => vec![facade, module.to_owned()],
        };
        let path = if let Ok(FoundCrate::Name(name)) = crate_name(package) {
            vec![name]
        } else if let Ok(FoundCrate::Name(name)) = crate_name("parso") {
            through(name)
        } else {
            vec![package.replace('-', "_")]
        };
        FOUND.with_borrow_mut(|f| f.push((manifest, package.to_owned(), path.clone())));
        path
    });
    let path = path.iter().map(|name| proc_macro2::Ident::new(name, proc_macro2::Span::call_site()));
    quote::quote! { #(::#path)* }
}

/// What a refused `Read` derive still implements, by a body never
/// reached, for [`with_stand_in`]: `#krate::Read<'_, #krate::#marker>`
/// over the format's `Reader`.
pub fn read_stand_in(input: &syn::DeriveInput, krate: &dyn quote::ToTokens, marker: &str) -> TokenStream {
    let marker = proc_macro2::Ident::new(marker, proc_macro2::Span::call_site());
    let name = &input.ident;
    let params = input.generics.params.iter().map(|p| match p {
        syn::GenericParam::Type(t) => {
            let (id, bounds) = (&t.ident, &t.bounds);
            if bounds.is_empty() { quote::quote! { #id } } else { quote::quote! { #id: #bounds } }
        }
        syn::GenericParam::Const(c) => {
            let (id, ty) = (&c.ident, &c.ty);
            quote::quote! { const #id: #ty }
        }
        syn::GenericParam::Lifetime(l) => quote::quote! { #l },
    });
    let (_, ty_generics, where_clause) = input.generics.split_for_impl();
    quote::quote! {
        impl<'__parso_i #(, #params)*> #krate::Read<'__parso_i, #krate::#marker> for #name #ty_generics #where_clause {
            fn read(_: &mut #krate::Reader<'__parso_i>) -> ::core::result::Result<Self, #krate::Error> {
                ::core::unimplemented!()
            }
        }
    }
}

/// [`read_stand_in`] for the `Write` derive: `#krate::Write<#krate::#marker>`
/// into `out`, refused with `error`.
pub fn write_stand_in(input: &syn::DeriveInput, krate: &dyn quote::ToTokens, marker: &str, out: TokenStream, error: TokenStream) -> TokenStream {
    let marker = proc_macro2::Ident::new(marker, proc_macro2::Span::call_site());
    let name = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    quote::quote! {
        impl #impl_generics #krate::Write<#krate::#marker> for #name #ty_generics #where_clause {
            fn write(&self, _: &mut #out) -> ::core::result::Result<(), #error> {
                ::core::unimplemented!()
            }
        }
    }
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

    #[test]
    fn a_stand_in_keeps_the_type_s_generics() {
        let flat = |ts: TokenStream| ts.to_string().split_whitespace().collect::<Vec<_>>().join(" ");
        let ty: syn::DeriveInput = syn::parse2(quote! { struct P<'a, T: Clone> where T: Copy { x: &'a T } }).unwrap();
        let krate = quote! { ::parso_json };
        let r = flat(read_stand_in(&ty, &krate, "Json"));
        assert!(r.contains("impl < '__parso_i , 'a , T : Clone > :: parso_json :: Read < '__parso_i , :: parso_json :: Json > for P < 'a , T > where T : Copy"), "{r}");
        let w = flat(write_stand_in(&ty, &krate, "Json", quote! { String }, quote! { E }));
        assert!(w.contains("impl < 'a , T : Clone > :: parso_json :: Write < :: parso_json :: Json > for P < 'a , T > where T : Copy { fn write (& self , _ : & mut String) -> :: core :: result :: Result < () , E >"), "{w}");
    }
}
