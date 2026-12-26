//! `#[derive(ReadJson)]` and `#[derive(WriteJson)]`, which `parso_json`
//! re-exports beside its traits: depend on that crate and not on this.
//!
//! What is read off the type is `parso_derive`'s; what is here is what
//! JSON emits from it.

use proc_macro::TokenStream;
use quote::quote;

mod read;
mod write;

/// Where emitted code finds `parso_json`: by its name where the user
/// depends on it, as `parso::json` through the facade otherwise.
#[derive(Clone, Copy)]
struct Krate;

impl quote::ToTokens for Krate {
    fn to_tokens(&self, tokens: &mut proc_macro2::TokenStream) {
        tokens.extend(parso_derive::runtime("parso-json", "json"));
    }
}

const KRATE: Krate = Krate;


/// `#[derive(ReadJson)]` — docs/readjson.md: key-dispatch, token-level
/// skips, duplicates rejected, absent ≠ null (attribute syntax in
/// `read.rs`).
#[proc_macro_derive(ReadJson, attributes(field, untagged, allow_undecided, rename_all, deny_unknown, default, alias, tag))]
pub fn derive_read_json(input: TokenStream) -> TokenStream {
    parso_derive::with_stand_in(input.into(), |input| read::expand(input.into()).into(), read_stand_in).into()
}

/// `#[derive(WriteJson)]` — docs/writejson.md: the write twin of the
/// ReadJson lowering — direct text emission over the shared helpers,
/// no serde dispatch, no tree (attribute syntax in `write.rs`; shares
/// `#[field]` renames with ReadJson).
#[proc_macro_derive(WriteJson, attributes(field, untagged, allow_undecided, rename_all, deny_unknown, default, alias, tag))]
pub fn derive_write_json(input: TokenStream) -> TokenStream {
    parso_derive::with_stand_in(input.into(), |input| write::expand(input.into()).into(), write_stand_in).into()
}

/// What a refused `ReadJson` still implements, by a body never reached.
fn read_stand_in(input: &syn::DeriveInput) -> proc_macro2::TokenStream {
    let (name, params) = (&input.ident, &input.generics.params);
    let (_, ty_generics, where_clause) = input.generics.split_for_impl();
    quote! {
        impl<'__parso_i, #params> #KRATE::Read<'__parso_i, #KRATE::Json> for #name #ty_generics #where_clause {
            fn read(_: &mut #KRATE::Reader<'__parso_i>) -> ::core::result::Result<Self, #KRATE::Error> {
                ::core::unimplemented!()
            }
        }
    }
}

fn write_stand_in(input: &syn::DeriveInput) -> proc_macro2::TokenStream {
    let name = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    quote! {
        impl #impl_generics #KRATE::Write<#KRATE::Json> for #name #ty_generics #where_clause {
            fn write(&self, _: &mut ::std::string::String) -> ::core::result::Result<(), #KRATE::Error> {
                ::core::unimplemented!()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(ts: proc_macro2::TokenStream) -> String {
        ts.to_string().split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn a_refused_derive_still_implements_its_trait() {
        let ty: syn::DeriveInput = syn::parse2(quote! { struct P<'a, T: Clone> where T: Copy { x: &'a T } }).unwrap();
        let r = flat(read_stand_in(&ty));
        assert!(r.contains("impl < '__parso_i , 'a , T : Clone > :: parso_json :: Read < '__parso_i , :: parso_json :: Json > for P < 'a , T > where T : Copy"), "{r}");
        let w = flat(write_stand_in(&ty));
        assert!(w.contains("impl < 'a , T : Clone > :: parso_json :: Write < :: parso_json :: Json > for P < 'a , T > where T : Copy"), "{w}");
    }
}
