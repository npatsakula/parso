//! `#[derive(ReadXml)]`, which `parso_xml` re-exports beside its trait:
//! depend on that crate and not on this.

use proc_macro::TokenStream;
use quote::quote;

mod read;
mod write;

/// Where emitted code finds `parso_xml`: by its name where the user
/// depends on it, as `parso::xml` through the facade otherwise.
#[derive(Clone, Copy)]
struct Krate;

impl quote::ToTokens for Krate {
    fn to_tokens(&self, tokens: &mut proc_macro2::TokenStream) {
        tokens.extend(parso_derive::runtime("parso-xml", "xml"));
    }
}

const KRATE: Krate = Krate;

/// `#[derive(ReadXml)]` — docs/typed.md rung 4: the ceremony-hider,
/// generating straight-line monomorphized reads on the `Typed`
/// cursor (attribute syntax in `read.rs`).
#[proc_macro_derive(ReadXml, attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto))]
pub fn derive_read_xml(input: TokenStream) -> TokenStream {
    parso_derive::with_stand_in(input.into(), |input| read::expand(input.into()).into(), stand_in).into()
}

/// `#[derive(WriteXml)]`, the twin of `ReadXml`'s: the same attributes,
/// and what it writes the read derive reads back (`write.rs`).
#[proc_macro_derive(WriteXml, attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto))]
pub fn derive_write_xml(input: TokenStream) -> TokenStream {
    parso_derive::with_stand_in(input.into(), |input| write::expand(input), write_stand_in).into()
}

/// What a refused `WriteXml` still implements, by a body never reached.
fn write_stand_in(input: &syn::DeriveInput) -> proc_macro2::TokenStream {
    let name = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    quote! {
        impl #impl_generics #KRATE::WriteXml for #name #ty_generics #where_clause {
            fn write(&self, _: &str, _: &mut #KRATE::Writer) -> ::core::result::Result<(), #KRATE::Error> {
                ::core::unimplemented!()
            }
        }
    }
}

/// What a refused `ReadXml` still implements, by bodies never reached.
fn stand_in(input: &syn::DeriveInput) -> proc_macro2::TokenStream {
    let name = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    quote! {
        impl #impl_generics #KRATE::ReadXml for #name #ty_generics #where_clause {
            type State = ();
            fn head(_: &#KRATE::ElementHead<'_>) -> ::core::result::Result<(), #KRATE::Error> {
                ::core::unimplemented!()
            }
            fn body<S: #KRATE::EventSource>(
                _: &mut #KRATE::Typed<S>,
                _: (),
                _: bool,
            ) -> ::core::result::Result<Self, #KRATE::Error> {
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
        let ty: syn::DeriveInput = syn::parse2(quote! { struct P<'a, T: Clone> where T: Copy { x: &'a T } }).unwrap();
        let x = stand_in(&ty).to_string().split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(x.contains(":: parso_xml :: ReadXml for P < 'a , T > where T : Copy { type State = () ;"), "{x}");
    }
}
