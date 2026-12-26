//! The derives of the formats whose structs are maps or arrays, which
//! each format's crate re-exports beside it: `ReadMsgpack` and
//! `WriteMsgpack` from `parso_msgpack`, and so on for CBOR, BSON and TOML.
//! Depend on those crates and not on this.
//!
//! Each is `parso_derive::record`'s, said the format's crate, its marker
//! and its namespace; MessagePack's adds `ext = N` on a newtype of bytes,
//! an extension of type `N` whose data they are.

use parso_derive::model::{self, echoed_params, trait_lifetime, Body, Container, Direction, Shape, Spec, Value};
use parso_derive::record::{self, Format};
use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;

/// MessagePack, as its derive says it: the model's every question of
/// the format answered here, and what the record emission asks.
const MSGPACK: Spec = Spec {
    ns: "msgpack",
    shown: "MessagePack",
    null: true,
    int_keys: true,
    int_tag: false,
    sorted_keys: false,
    bytes: true,
    keeps_rest: true,
    nests_on_thread: true,
    by_name: true,
    empty_enum: false,
    own_keys: &[],
    refuses: &[],
    // `ext = N`, the one shared key that is this format's alone: the
    // other formats' specs pass it over where `#[parso(...)]` says it.
    passes: &[],
};

/// CBOR, as `MSGPACK` says MessagePack: its keys sorted as its
/// deterministic profile writes them (RFC 8949 §4.2.1).
const CBOR: Spec = Spec {
    ns: "cbor",
    shown: "CBOR",
    null: true,
    int_keys: true,
    int_tag: false,
    sorted_keys: true,
    bytes: true,
    keeps_rest: true,
    nests_on_thread: true,
    by_name: true,
    empty_enum: false,
    own_keys: &[],
    refuses: &[],
    passes: &[("ext", "MessagePack", "msgpack")],
};

/// BSON, as `MSGPACK` says MessagePack: no integer keys, a write
/// that counts its own nesting.
const BSON: Spec = Spec {
    ns: "bson",
    shown: "BSON",
    null: true,
    int_keys: false,
    int_tag: false,
    sorted_keys: false,
    bytes: true,
    keeps_rest: true,
    nests_on_thread: false,
    by_name: true,
    empty_enum: false,
    own_keys: &[],
    refuses: &[(&[model::Place::Variant], &["index"], ": a variant is named by an integer in MessagePack and CBOR, and under a `tag` in JSON")],
    passes: &[("ext", "MessagePack", "msgpack")],
};

/// TOML, as `MSGPACK` says MessagePack: no null, no byte string, no
/// fields kept as their bytes.
const TOML: Spec = Spec {
    ns: "toml",
    shown: "TOML",
    null: false,
    int_keys: false,
    int_tag: false,
    sorted_keys: false,
    bytes: false,
    keeps_rest: false,
    nests_on_thread: false,
    by_name: true,
    empty_enum: false,
    own_keys: &[],
    refuses: &[
        (&[model::Place::Field], &["bytes"], ", which has no byte string: `bytes` is for MessagePack, CBOR and BSON"),
        (&[model::Place::Variant], &["index"], ": a variant is named by an integer in MessagePack and CBOR, and under a `tag` in JSON"),
    ],
    passes: &[("ext", "MessagePack", "msgpack")],
};

fn format(package: &'static str, module: &'static str, name: &'static str, spec: &'static Spec) -> Format {
    Format { package, module, krate: parso_derive::runtime(package, module), name, spec }
}

fn msgpack() -> Format {
    format("parso-msgpack", "msgpack", "Msgpack", &MSGPACK)
}

/// `#[derive(ReadCbor)]`: a struct from a map by its fields' names
/// or an array by their places, an enum as `ciborium` writes one
/// (the attributes: `docs/derive.md`, `parso::guide::derive`).
#[proc_macro_derive(ReadCbor, attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto))]
pub fn derive_read_cbor(input: TokenStream) -> TokenStream {
    record::derive_read(input.into(), &format("parso-cbor", "cbor", "Cbor", &CBOR)).into()
}

/// `#[derive(WriteCbor)]`: a struct as a map of its fields by name,
/// or under `#[parso(array)]` an array of them.
#[proc_macro_derive(WriteCbor, attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto))]
pub fn derive_write_cbor(input: TokenStream) -> TokenStream {
    record::derive_write(input.into(), &format("parso-cbor", "cbor", "Cbor", &CBOR)).into()
}

/// `#[derive(ReadBson)]`: a struct from a document by its fields' names
/// or an array by their places, an enum as the `bson` crate writes one
/// (the attributes: `docs/derive.md`, `parso::guide::derive`).
#[proc_macro_derive(ReadBson, attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto))]
pub fn derive_read_bson(input: TokenStream) -> TokenStream {
    record::derive_read(input.into(), &format("parso-bson", "bson", "Bson", &BSON)).into()
}

/// `#[derive(WriteBson)]`: a struct as a document of its fields by
/// name, or under `#[parso(array)]` an array of them.
#[proc_macro_derive(WriteBson, attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto))]
pub fn derive_write_bson(input: TokenStream) -> TokenStream {
    record::derive_write(input.into(), &format("parso-bson", "bson", "Bson", &BSON)).into()
}

/// `#[derive(ReadToml)]`: a struct from a table by its fields' names, an
/// enum as `serde` has one, a variant of no fields its name and any
/// other a table of one key (the attributes: `docs/derive.md`, `parso::guide::derive`).
#[proc_macro_derive(ReadToml, attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto))]
pub fn derive_read_toml(input: TokenStream) -> TokenStream {
    record::derive_read(input.into(), &format("parso-toml", "toml", "Toml", &TOML)).into()
}

/// `#[derive(WriteToml)]`: a struct as a table of its fields by name.
#[proc_macro_derive(WriteToml, attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto))]
pub fn derive_write_toml(input: TokenStream) -> TokenStream {
    record::derive_write(input.into(), &format("parso-toml", "toml", "Toml", &TOML)).into()
}

/// `#[derive(ReadMsgpack)]`: a struct from a map by its fields' names
/// or an array by their places, an enum as `rmp-serde` writes one
/// (the attributes: `docs/derive.md`, `parso::guide::derive`); a newtype of bytes under
/// `#[msgpack(ext = N)]` from an extension of type `N`.
#[proc_macro_derive(ReadMsgpack, attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto))]
pub fn derive_read_msgpack(input: TokenStream) -> TokenStream {
    let f = msgpack();
    parso_derive::with_stand_in(input.into(), |input| expand_msgpack(input, true), |input| record::read_stand_in(input, &f)).into()
}

/// `#[derive(WriteMsgpack)]`: a struct as a map of its fields by name,
/// or under `#[parso(array)]` an array of them; a newtype of bytes under
/// `#[msgpack(ext = N)]` as an extension of type `N`.
#[proc_macro_derive(WriteMsgpack, attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto))]
pub fn derive_write_msgpack(input: TokenStream) -> TokenStream {
    let f = msgpack();
    parso_derive::with_stand_in(input.into(), |input| expand_msgpack(input, false), |input| record::write_stand_in(input, &f)).into()
}

/// MessagePack's derive: an extension's newtype where `ext` is said,
/// the record derive's otherwise.
fn expand_msgpack(input: TokenStream2, read: bool) -> TokenStream2 {
    let f = msgpack();
    let dir = match read {
        true => Direction::Read,
        false => Direction::Write,
    };
    let c = syn::parse2(input).and_then(|input| model::parse(&input, &MSGPACK, dir));
    let made = c.and_then(|c| {
        Ok(match ext(&c)? {
            Some(kind) if read => ext_read(&c, &f.krate, kind),
            Some(kind) => ext_write(&c, &f.krate, kind),
            None if read => record::read_of(&c, &f),
            None => record::write_of(&c, &f),
        })
    });
    made.unwrap_or_else(|e| e.to_compile_error())
}

/// The type of `ext = N`, where it is said: alone, of a struct of one
/// unnamed field.
fn ext(c: &Container) -> syn::Result<Option<i8>> {
    let Some(said) = c.said.get("ext") else { return Ok(None) };
    let Value::Int(n, at) = said.value else { unreachable!("`ext` is read as an integer") };
    let kind = i8::try_from(n).map_err(|_| syn::Error::new(at, "`ext` is a number, -128 to 127"))?;
    if c.said.0.iter().any(|s| s.key != "ext") {
        return Err(syn::Error::new(at, "`ext = N` is said alone: the type is an extension's data and nothing else"));
    }
    match &c.body {
        Body::Struct { shape: Shape::Tuple(f), .. } if f.len() == 1 => Ok(Some(kind)),
        _ => Err(syn::Error::new(c.ident.span(), "`ext = N` is said of a struct of one unnamed field, its bytes: `struct Point(Vec<u8>)`")),
    }
}

fn ext_read(c: &Container, krate: &TokenStream2, kind: i8) -> TokenStream2 {
    let (name, ty) = (&c.ident, &c.fields()[0].ty);
    let (life, echoed) = (trait_lifetime(&c.input.generics), echoed_params(&c.input.generics));
    let (_, ty_generics, where_clause) = c.input.generics.split_for_impl();
    let mut preds: Vec<TokenStream2> = where_clause.map(|w| w.predicates.iter().map(|p| quote! { #p }).collect()).unwrap_or_default();
    preds.push(quote! { #ty: #krate::__private::FromBytes<#life> });
    quote! {
        impl<#life #(, #echoed)*> #krate::Read<#life, #krate::Msgpack> for #name #ty_generics where #(#preds),* {
            fn read(cur: &mut #krate::Reader<#life>) -> ::core::result::Result<Self, #krate::Error> {
                #krate::__private::read_ext::<#ty>(cur, #kind).map(#name)
            }
        }
    }
}

fn ext_write(c: &Container, krate: &TokenStream2, kind: i8) -> TokenStream2 {
    let (name, ty) = (&c.ident, &c.fields()[0].ty);
    let (impl_generics, ty_generics, where_clause) = c.input.generics.split_for_impl();
    let mut preds: Vec<TokenStream2> = where_clause.map(|w| w.predicates.iter().map(|p| quote! { #p }).collect()).unwrap_or_default();
    preds.push(quote! { #ty: #krate::__private::ToBytes });
    quote! {
        impl #impl_generics #krate::Write<#krate::Msgpack> for #name #ty_generics where #(#preds),* {
            fn write(&self, out: &mut ::std::vec::Vec<u8>) -> ::core::result::Result<(), #krate::Error> {
                #krate::__private::write_ext(out, #kind, #krate::__private::ToBytes::to_bytes(&self.0))
            }
        }
    }
}
