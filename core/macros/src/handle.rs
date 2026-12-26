//! `handle()` of a `parser!` module: the parser as a run-time
//! `parso::dsl::handle::Handle`, made of what the macro already has —
//! the description's text, the lexer's `IR` and the grammar's LR(1)
//! tables written out — so nothing is built or proved again when a
//! program asks for it.

use proc_macro2::TokenStream as TokenStream2;
use quote::quote;

/// The items of `handle()`: `ir` whether the lexer is one of text with
/// its `IR`, which is then the handle's.
pub(crate) fn emit(dsl: &TokenStream2, tables: &str, ir: bool) -> TokenStream2 {
    let ir = match ir {
        true => quote! { ::core::option::Option::Some(&self::token::IR) },
        false => quote! { ::core::option::Option::None },
    };
    quote! {
        /// This parser as a run-time handle, `parso::dsl::handle::Handle`:
        /// built of what the macro baked — its description, the lexer's
        /// `IR` and the grammar's tables — on the first call, and nothing
        /// proved or built again. It parses as `parse` does, to an
        /// untyped tree, and is what `extend` adds to.
        pub fn handle() -> &'static #dsl::handle::Handle {
            static TABLES: &str = #tables;
            static HANDLE: ::std::sync::OnceLock<#dsl::handle::Handle> = ::std::sync::OnceLock::new();
            HANDLE.get_or_init(|| #dsl::handle::Handle::from_baked(DSL, #ir, TABLES))
        }
    }
}
