//! `#[derive(ReadBson)]` and `#[derive(WriteBson)]`, which
//! `parso_bson` re-exports beside its traits: depend on that crate
//! and not on this.
//!
//! Both are `parso_derive::record`'s, the derive of a format whose
//! structs are maps or arrays; what is here is BSON's name, a struct
//! being a document of its fields.

use parso_derive::record::{self, Format};
use proc_macro::TokenStream;
use quote::quote;

fn format() -> Format {
    Format { krate: quote! { ::parso_bson }, read: "ReadBson", write: "WriteBson", out: quote! { ::parso_bson::Writer } }
}

/// `#[derive(ReadBson)]`: a struct from a map by its fields' names
/// or an array by their places, an enum as the `bson` crate writes one
/// (attribute syntax in `parso_derive::record`).
#[proc_macro_derive(ReadBson, attributes(field, rename_all, deny_unknown, default, alias, array))]
pub fn derive_read_bson(input: TokenStream) -> TokenStream {
    let format = format();
    parso_derive::with_stand_in(
        input.into(),
        |input| record::expand_read(input, &format),
        |input| record::read_stand_in(input, &format),
    )
    .into()
}

/// `#[derive(WriteBson)]`: a struct as a map of its fields by name,
/// or under `#[array]` an array of them.
#[proc_macro_derive(WriteBson, attributes(field, rename_all, array))]
pub fn derive_write_bson(input: TokenStream) -> TokenStream {
    let format = format();
    parso_derive::with_stand_in(
        input.into(),
        |input| record::expand_write(input, &format),
        |input| record::write_stand_in(input, &format),
    )
    .into()
}
