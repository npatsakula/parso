//! `#[derive(ReadToml)]` and `#[derive(WriteToml)]`, which `parso_toml`
//! re-exports beside its format: depend on that crate and not on this.
//!
//! Both are `parso_derive::record`'s, the derive of a format whose
//! structs are maps or arrays; what is here is TOML's name.

use parso_derive::record::{self, Format};
use proc_macro::TokenStream;

fn format() -> Format {
    Format { krate: parso_derive::runtime("parso-toml", "toml"), name: "Toml", fmt: parso_derive::model::Fmt::Toml }
}

/// `#[derive(ReadToml)]`: a struct from a table by its fields' names, an
/// enum as `serde` has one, a variant of no fields its name and any
/// other a table of one key (attribute syntax in `parso_derive::record`).
#[proc_macro_derive(ReadToml, attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto))]
pub fn derive_read_toml(input: TokenStream) -> TokenStream {
    record::derive_read(input.into(), &format()).into()
}

/// `#[derive(WriteToml)]`: a struct as a table of its fields by name.
#[proc_macro_derive(WriteToml, attributes(parso, json, toml, msgpack, cbor, bson, xml, der, proto))]
pub fn derive_write_toml(input: TokenStream) -> TokenStream {
    record::derive_write(input.into(), &format()).into()
}
