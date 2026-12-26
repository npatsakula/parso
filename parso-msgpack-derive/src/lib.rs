//! `#[derive(ReadMsgpack)]` and `#[derive(WriteMsgpack)]`, which
//! `parso_msgpack` re-exports beside its format: depend on that crate
//! and not on this.
//!
//! Both are `parso_derive::record`'s, the derive of a format whose
//! structs are maps or arrays; what is here is MessagePack's name.

use parso_derive::record::{self, Format};
use proc_macro::TokenStream;

fn format() -> Format {
    Format { krate: parso_derive::runtime("parso-msgpack", "msgpack"), name: "Msgpack", fmt: parso_derive::model::Fmt::Msgpack }
}

/// `#[derive(ReadMsgpack)]`: a struct from a map by its fields' names
/// or an array by their places, an enum as `rmp-serde` writes one
/// (attribute syntax in `parso_derive::record`).
#[proc_macro_derive(ReadMsgpack, attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto))]
pub fn derive_read_msgpack(input: TokenStream) -> TokenStream {
    record::derive_read(input.into(), &format()).into()
}

/// `#[derive(WriteMsgpack)]`: a struct as a map of its fields by name,
/// or under `#[array]` an array of them.
#[proc_macro_derive(WriteMsgpack, attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto))]
pub fn derive_write_msgpack(input: TokenStream) -> TokenStream {
    record::derive_write(input.into(), &format()).into()
}
