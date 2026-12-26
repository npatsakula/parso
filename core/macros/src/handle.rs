//! `handle()` of a `parser!` module: the parser as a run-time
//! `parso::dsl::handle::Handle`, made of what the macro already has —
//! the description's text, the lexer's `IR` and the grammar's LR(1)
//! tables written out — so nothing is built or proved again when a
//! program asks for it.

use parso_core::lr::Lr;
use proc_macro2::{Ident, Span, TokenStream as TokenStream2, TokenTree};
use quote::quote;
use std::cell::RefCell;

thread_local! {
    /// `Some` while a `parser!` that will have a `handle()` expands its
    /// grammar: the tables, written out, once the grammar has them.
    static TABLES: RefCell<Option<Option<String>>> = const { RefCell::new(None) };
}

/// The grammar's tables, as `grammar!` built them, kept for the
/// `parser!` expanding them where it asked.
pub(crate) fn stash(lr: &Lr<char, &str, &str, &str>) {
    TABLES.with(|tables| {
        if let Some(slot) = tables.borrow_mut().as_mut() {
            *slot = Some(parso_dsl::baked::encode(&lr.to_parts()));
        }
    });
}

/// `expand` with the grammar's tables kept, where `want`: what
/// `expand` gave and the tables, written out, if its grammar had them.
pub(crate) fn keeping<T>(want: bool, expand: impl FnOnce() -> T) -> (T, Option<String>) {
    if !want {
        return (expand(), None);
    }
    TABLES.with(|tables| *tables.borrow_mut() = Some(None));
    let out = expand();
    let kept = TABLES.with(|tables| tables.borrow_mut().take().flatten());
    (out, kept)
}

/// Where `parso_dsl` is for emitted code: the facade's `dsl`, or the
/// crate itself where it is a dependency. `None` for a crate that has
/// neither, which then has no `handle()`.
pub(crate) fn resolve_dsl() -> Option<TokenStream2> {
    use proc_macro_crate::FoundCrate;
    if let Ok(FoundCrate::Name(name)) = proc_macro_crate::crate_name("parso") {
        let ident = Ident::new(&name, Span::call_site());
        return Some(quote! { ::#ident::dsl });
    }
    match proc_macro_crate::crate_name("parso-dsl") {
        Ok(FoundCrate::Name(name)) => {
            let ident = Ident::new(&name, Span::call_site());
            Some(quote! { ::#ident })
        }
        _ => None,
    }
}

/// Whether the lexer's expansion, `pub mod token { … }`, has an `IR`.
pub(crate) fn has_ir(lexer: &TokenStream2) -> bool {
    lexer.clone().into_iter().any(|tree| match tree {
        TokenTree::Group(module) => {
            let trees: Vec<TokenTree> = module.stream().into_iter().collect();
            trees.windows(2).any(|pair| matches!(pair, [TokenTree::Ident(s), TokenTree::Ident(ir)] if s == "static" && ir == "IR"))
        }
        _ => false,
    })
}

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
