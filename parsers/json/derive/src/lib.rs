//! `#[derive(ReadJson)]` and `#[derive(WriteJson)]`, which `parso_json`
//! re-exports beside its traits: depend on that crate and not on this.
//!
//! What is read off the type is `parso_derive`'s; what is here is what
//! JSON emits from it — a struct's and an enum's `Fields` and `WriteFields`
//! among it from `parso_derive::fields`, the one emitter, as the record
//! derive's are, `dialect` saying where JSON differs; an untagged enum's
//! order check from `parso_derive::emit`, the record derive's own.

#![forbid(unsafe_code)]

use proc_macro::TokenStream;
use quote::quote;

mod dialect;
mod read;
mod write;

/// JSON, as its derive says it: every question the model asks of the
/// format answered here, so that the model names no format by name.
/// A format whose keys are text but whose tag is a number where a
/// variant has an `index`.
const SPEC: parso_derive::model::Spec = parso_derive::model::Spec {
    ns: "json",
    shown: "JSON",
    null: true,
    int_keys: false,
    int_tag: true,
    sorted_keys: false,
    keeps_rest: true,
    nests_on_thread: true,
    by_name: true,
    empty_enum: false,
    // `text_key`: the type is a map's key, its `TextKey` and
    // `FromTextKey` said by `ReadJson` beside its read.
    own_keys: &[parso_derive::model::OwnKey { key: "text_key", places: &[parso_derive::model::Place::Container], valued: false }],
    refuses: &[],
    // `ext = N` is MessagePack's alone: passed over where
    // `#[parso(...)]` says it, refused here.
    passes: &[("ext", "MessagePack", "msgpack")],
};

/// Where emitted code finds `parso_json`: by its name where the user
/// depends on it, as `parso::json` through the facade otherwise — or
/// the type's own `#[json(crate = path)]`, which `read` and `write`
/// thread through what they emit.
fn krate() -> proc_macro2::TokenStream {
    parso_derive::runtime("parso-json", "json")
}

/// Implements `Read<'_, Json>`: a struct from an object, its fields by
/// name in any order, an unknown key skipped and a repeated one refused,
/// an absent `Option` field `None`; an enum externally tagged as serde
/// writes it, or as `#[parso(tag = "…")]` or `#[parso(untagged)]` say.
/// The attributes are in `docs/derive.md`, rendered as
/// `parso::guide::derive`.
#[proc_macro_derive(
    ReadJson,
    attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto)
)]
pub fn derive_read_json(input: TokenStream) -> TokenStream {
    parso_derive::with_stand_in(
        input.into(),
        |input| read::expand(input.into()).into(),
        read_stand_in,
    )
    .into()
}

/// Implements `Write<Json>`: compact text that `ReadJson` reads back
/// to the same value, fields in declaration order and a `None` field
/// left out. The attributes are `ReadJson`'s (`docs/derive.md`).
#[proc_macro_derive(
    WriteJson,
    attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto)
)]
pub fn derive_write_json(input: TokenStream) -> TokenStream {
    parso_derive::with_stand_in(
        input.into(),
        |input| write::expand(input.into()).into(),
        write_stand_in,
    )
    .into()
}

/// What a refused `ReadJson` still implements, by a body never reached.
fn read_stand_in(input: &syn::DeriveInput) -> proc_macro2::TokenStream {
    parso_derive::read_stand_in(input, &krate(), "Json")
}

fn write_stand_in(input: &syn::DeriveInput) -> proc_macro2::TokenStream {
    let krate = krate();
    parso_derive::write_stand_in(
        input,
        &krate,
        "Json",
        quote! { ::std::string::String },
        quote! { #krate::Error },
    )
}
