//! `#[derive(ReadBson)]` and `#[derive(WriteBson)]`, which
//! `parso_bson` re-exports beside its format: depend on that crate
//! and not on this.
//!
//! Both are `parso_derive::record`'s, the derive of a format whose
//! structs are maps or arrays; what is here is BSON's name, a struct
//! being a document of its fields.

use parso_derive::record::{self, Format};
use proc_macro::TokenStream;

fn format() -> Format {
    Format { krate: parso_derive::runtime("parso-bson", "bson"), name: "Bson", fmt: parso_derive::model::Fmt::Bson }
}

/// `#[derive(ReadBson)]`: a struct from a map by its fields' names
/// or an array by their places, an enum as the `bson` crate writes one
/// (attribute syntax in `parso_derive::record`).
#[proc_macro_derive(ReadBson, attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto))]
pub fn derive_read_bson(input: TokenStream) -> TokenStream {
    record::derive_read(input.into(), &format()).into()
}

/// `#[derive(WriteBson)]`: a struct as a map of its fields by name,
/// or under `#[array]` an array of them.
#[proc_macro_derive(WriteBson, attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto))]
pub fn derive_write_bson(input: TokenStream) -> TokenStream {
    record::derive_write(input.into(), &format()).into()
}
