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
const KRATE: parso_derive::Runtime = parso_derive::Runtime { package: "parso-json", module: "json" };

/// `#[derive(ReadJson)]` — docs/readjson.md: key-dispatch, token-level
/// skips, duplicates rejected, absent ≠ null (attribute syntax in
/// `read.rs`).
#[proc_macro_derive(ReadJson, attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto))]
pub fn derive_read_json(input: TokenStream) -> TokenStream {
    parso_derive::with_stand_in(input.into(), |input| read::expand(input.into()).into(), read_stand_in).into()
}

/// `#[derive(WriteJson)]` — docs/writejson.md: the write twin of the
/// ReadJson lowering — direct text emission over the shared helpers,
/// no serde dispatch, no tree (attribute syntax in `write.rs`; shares
/// `#[parso(name = "…")]` renames with ReadJson).
#[proc_macro_derive(WriteJson, attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto))]
pub fn derive_write_json(input: TokenStream) -> TokenStream {
    parso_derive::with_stand_in(input.into(), |input| write::expand(input.into()).into(), write_stand_in).into()
}

/// What a refused `ReadJson` still implements, by a body never reached.
fn read_stand_in(input: &syn::DeriveInput) -> proc_macro2::TokenStream {
    parso_derive::read_stand_in(input, &KRATE, "Json")
}

fn write_stand_in(input: &syn::DeriveInput) -> proc_macro2::TokenStream {
    parso_derive::write_stand_in(input, &KRATE, "Json", quote! { ::std::string::String }, quote! { #KRATE::Error })
}
