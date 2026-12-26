//! `#[derive(ReadCbor)]` and `#[derive(WriteCbor)]`, which
//! `parso_cbor` re-exports beside its format: depend on that crate
//! and not on this.
//!
//! Both are `parso_derive::record`'s, the derive of a format whose
//! structs are maps or arrays; what is here is CBOR's name.

use parso_derive::record::{self, Format};
use proc_macro::TokenStream;

fn format() -> Format {
    Format { krate: parso_derive::runtime("parso-cbor", "cbor"), name: "Cbor", fmt: parso_derive::model::Fmt::Cbor }
}

/// `#[derive(ReadCbor)]`: a struct from a map by its fields' names
/// or an array by their places, an enum as `ciborium` writes one
/// (attribute syntax in `parso_derive::record`).
#[proc_macro_derive(ReadCbor, attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto))]
pub fn derive_read_cbor(input: TokenStream) -> TokenStream {
    record::derive_read(input.into(), &format()).into()
}

/// `#[derive(WriteCbor)]`: a struct as a map of its fields by name,
/// or under `#[array]` an array of them.
#[proc_macro_derive(WriteCbor, attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto))]
pub fn derive_write_cbor(input: TokenStream) -> TokenStream {
    record::derive_write(input.into(), &format()).into()
}
