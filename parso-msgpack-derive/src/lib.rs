//! `#[derive(ReadMsgpack)]` and `#[derive(WriteMsgpack)]`, which
//! `parso_msgpack` re-exports beside its traits: depend on that crate
//! and not on this.
//!
//! Both are `parso_derive::record`'s, the derive of a format whose
//! structs are maps or arrays; what is here is MessagePack's name.

use parso_derive::record::{self, Format};
use proc_macro::TokenStream;
use quote::quote;

fn format() -> Format {
    Format { krate: quote! { ::parso_msgpack }, read: "ReadMsgpack", write: "WriteMsgpack", out: quote! { ::std::vec::Vec<u8> } }
}

/// `#[derive(ReadMsgpack)]`: a struct from a map by its fields' names
/// or an array by their places, an enum as `rmp-serde` writes one
/// (attribute syntax in `parso_derive::record`).
#[proc_macro_derive(ReadMsgpack, attributes(field, rename_all, deny_unknown, default, alias, array))]
pub fn derive_read_msgpack(input: TokenStream) -> TokenStream {
    let format = format();
    parso_derive::with_stand_in(
        input.into(),
        |input| record::expand_read(input, &format),
        |input| record::read_stand_in(input, &format),
    )
    .into()
}

/// `#[derive(WriteMsgpack)]`: a struct as a map of its fields by name,
/// or under `#[array]` an array of them.
#[proc_macro_derive(WriteMsgpack, attributes(field, rename_all, array))]
pub fn derive_write_msgpack(input: TokenStream) -> TokenStream {
    let format = format();
    parso_derive::with_stand_in(
        input.into(),
        |input| record::expand_write(input, &format),
        |input| record::write_stand_in(input, &format),
    )
    .into()
}
