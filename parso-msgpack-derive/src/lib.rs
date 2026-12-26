//! `#[derive(ReadMsgpack)]` and `#[derive(WriteMsgpack)]`, which
//! `parso_msgpack` re-exports beside its traits: depend on that crate
//! and not on this.
//!
//! What is read off the type is `parso_derive`'s, the model JSON's
//! derives read too; what is here is what MessagePack emits from it.

use proc_macro::TokenStream;
use quote::quote;

mod derive;

/// `#[derive(ReadMsgpack)]`: a struct from a map by its fields' names
/// or an array by their places, an enum as `rmp-serde` writes one
/// (attribute syntax in `derive.rs`).
#[proc_macro_derive(ReadMsgpack, attributes(field, rename_all, deny_unknown, default, alias, array))]
pub fn derive_read_msgpack(input: TokenStream) -> TokenStream {
    parso_derive::with_stand_in(input.into(), |input| derive::expand_read(input.into()).into(), read_stand_in).into()
}

/// `#[derive(WriteMsgpack)]`: a struct as a map of its fields by name,
/// or under `#[array]` an array of them.
#[proc_macro_derive(WriteMsgpack, attributes(field, rename_all, array))]
pub fn derive_write_msgpack(input: TokenStream) -> TokenStream {
    parso_derive::with_stand_in(input.into(), |input| derive::expand_write(input.into()).into(), write_stand_in).into()
}

/// What a refused `ReadMsgpack` still implements, by a body never reached.
fn read_stand_in(input: &syn::DeriveInput) -> proc_macro2::TokenStream {
    let (name, params) = (&input.ident, &input.generics.params);
    let (_, ty_generics, where_clause) = input.generics.split_for_impl();
    quote! {
        impl<'__parso_i, #params> ::parso_msgpack::ReadMsgpack<'__parso_i> for #name #ty_generics #where_clause {
            fn read(_: &mut ::parso_msgpack::Reader<'__parso_i>) -> ::core::result::Result<Self, ::parso_msgpack::Error> {
                ::core::unimplemented!()
            }
        }
    }
}

fn write_stand_in(input: &syn::DeriveInput) -> proc_macro2::TokenStream {
    let name = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    quote! {
        impl #impl_generics ::parso_msgpack::WriteMsgpack for #name #ty_generics #where_clause {
            fn write(&self, _: &mut ::std::vec::Vec<u8>) -> ::core::result::Result<(), ::parso_msgpack::Error> {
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
        assert!(r.contains("impl < '__parso_i , 'a , T : Clone > :: parso_msgpack :: ReadMsgpack < '__parso_i > for P < 'a , T > where T : Copy"), "{r}");
        let w = flat(write_stand_in(&ty));
        assert!(w.contains("impl < 'a , T : Clone > :: parso_msgpack :: WriteMsgpack for P < 'a , T > where T : Copy"), "{w}");
    }
}
