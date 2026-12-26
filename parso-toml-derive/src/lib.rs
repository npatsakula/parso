//! `#[derive(ReadToml)]` and `#[derive(WriteToml)]`, which `parso_toml`
//! re-exports beside its traits: depend on that crate and not on this.
//!
//! Both are `parso_derive::record`'s, the derive of a format whose
//! structs are maps or arrays; what is here is TOML's name, and that a
//! value is written into a `Writer` and not into bytes.

use parso_derive::record::{self, Format};
use proc_macro::TokenStream;
use quote::quote;

fn format() -> Format {
    Format {
        krate: quote! { ::parso_toml },
        read: "ReadToml",
        write: "WriteToml",
        out: quote! { ::parso_toml::Writer },
    }
}

/// `#[derive(ReadToml)]`: a struct from a table by its fields' names, an
/// enum as `serde` has one, a variant of no fields its name and any
/// other a table of one key (attribute syntax in `parso_derive::record`).
#[proc_macro_derive(ReadToml, attributes(field, rename_all, deny_unknown, default, alias, array))]
pub fn derive_read_toml(input: TokenStream) -> TokenStream {
    let format = format();
    parso_derive::with_stand_in(
        input.into(),
        |input| record::expand_read(input, &format),
        |input| record::read_stand_in(input, &format),
    )
    .into()
}

/// `#[derive(WriteToml)]`: a struct as a table of its fields by name.
#[proc_macro_derive(WriteToml, attributes(field, rename_all, array))]
pub fn derive_write_toml(input: TokenStream) -> TokenStream {
    let format = format();
    parso_derive::with_stand_in(
        input.into(),
        |input| record::expand_write(input, &format),
        |input| record::write_stand_in(input, &format),
    )
    .into()
}
