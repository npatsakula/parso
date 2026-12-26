//! `#[derive(ReadXml)]` and `#[derive(WriteXml)]`, which `parso_xml`
//! re-exports beside its traits: depend on that crate and not on this.

use proc_macro::TokenStream;
use quote::quote;

mod read;
mod write;

/// Where emitted code finds `parso_xml`: by its name where the user
/// depends on it, as `parso::xml` through the facade otherwise — or
/// the type's own `#[xml(crate = path)]`, which `read` and `write`
/// thread through what they emit.
fn krate() -> proc_macro2::TokenStream {
    parso_derive::runtime("parso-xml", "xml")
}

/// Implements `ReadXml`: a struct from one element, `#[xml(attr)]`
/// fields from its attributes, an `#[xml(text)]` field from its text and
/// every other field from the child elements of its name, in any order
/// (a `Vec` takes every such child, an `Option` may be missing); an enum
/// from the element of one of its variants. The rules and attributes are
/// in `docs/derive.md`, rendered as `parso::guide::derive`.
#[proc_macro_derive(
    ReadXml,
    attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto)
)]
pub fn derive_read_xml(input: TokenStream) -> TokenStream {
    parso_derive::with_stand_in(
        input.into(),
        |input| read::expand(input.into()).into(),
        stand_in,
    )
    .into()
}

/// Implements `WriteXml`: the element `ReadXml` reads back to the same
/// value, under the same attributes.
#[proc_macro_derive(
    WriteXml,
    attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto)
)]
pub fn derive_write_xml(input: TokenStream) -> TokenStream {
    parso_derive::with_stand_in(input.into(), |input| write::expand(input), write_stand_in).into()
}

/// What a refused `WriteXml` still implements, by a body never reached.
fn write_stand_in(input: &syn::DeriveInput) -> proc_macro2::TokenStream {
    let krate = krate();
    let name = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    quote! {
        impl #impl_generics #krate::WriteXml for #name #ty_generics #where_clause {
            fn write(&self, _: &str, _: &mut #krate::Writer) -> ::core::result::Result<(), #krate::Error> {
                ::core::unimplemented!()
            }
        }
    }
}

/// What a refused `ReadXml` still implements, by bodies never reached.
fn stand_in(input: &syn::DeriveInput) -> proc_macro2::TokenStream {
    let krate = krate();
    let name = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    quote! {
        impl #impl_generics #krate::ReadXml for #name #ty_generics #where_clause {
            type State = ();
            fn head(_: &#krate::ElementHead<'_>) -> ::core::result::Result<(), #krate::Error> {
                ::core::unimplemented!()
            }
            fn body<__S: #krate::EventSource>(
                _: &mut #krate::Typed<__S>,
                _: (),
                _: bool,
            ) -> ::core::result::Result<Self, #krate::Error> {
                ::core::unimplemented!()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_derive_still_implements_its_trait() {
        let ty: syn::DeriveInput =
            syn::parse2(quote! { struct P<'a, T: Clone> where T: Copy { x: &'a T } }).unwrap();
        let x = stand_in(&ty)
            .to_string()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            x.contains(
                ":: parso_xml :: ReadXml for P < 'a , T > where T : Copy { type State = () ;"
            ),
            "{x}"
        );
    }
}
