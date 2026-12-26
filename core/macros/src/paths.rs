//! Where the crates the emitted code names are, each resolved from what
//! the user's crate depends on: the runtime, the record tier, and
//! `parso_dsl`.

use proc_macro2::{Ident, Span, TokenStream as TokenStream2};
use quote::quote;

// ---------------------------------------------------------------------
// The macro

/// Resolves where the runtime's modules are for emitted code: the
/// facade's hidden `__private` (the user may have renamed the `parso`
/// dependency), or `parso-core` itself.
///
/// Inside our own workspace the facade is `Itself`, where `::parso`
/// does not resolve — but `parso-core` is always a dependency there,
/// so fall through to it.
pub(crate) fn resolve_runtime() -> Result<TokenStream2, syn::Error> {
    let parso_lookup = proc_macro_crate::crate_name("parso");
    let core_lookup = proc_macro_crate::crate_name("parso-core");
    match (&parso_lookup, &core_lookup) {
        (Ok(proc_macro_crate::FoundCrate::Name(name)), _)
        | (_, Ok(proc_macro_crate::FoundCrate::Name(name))) => {
            let ident = Ident::new(name, proc_macro2::Span::call_site());
            Ok(quote! { ::#ident::__private })
        }
        _ => Err(syn::Error::new(
            proc_macro2::Span::call_site(),
            format!(
                "parso: cannot resolve the runtime crate \
                 (parso: {parso_lookup:?}, parso-core: {core_lookup:?})"
            ),
        )),
    }
}

/// Where the record tier is for what `derive(Scan)` and `derive(Print)`
/// emit: `record` of the facade where the user names that, the crate
/// itself in our own workspace.
pub(crate) fn resolve_record() -> Result<TokenStream2, syn::Error> {
    use proc_macro_crate::FoundCrate;
    if let Ok(FoundCrate::Name(name)) = proc_macro_crate::crate_name("parso") {
        let ident = Ident::new(&name, proc_macro2::Span::call_site());
        return Ok(quote! { ::#ident::record::__private });
    }
    match proc_macro_crate::crate_name("parso-record") {
        Ok(FoundCrate::Name(name)) => {
            let ident = Ident::new(&name, proc_macro2::Span::call_site());
            Ok(quote! { ::#ident::__private })
        }
        // Its own tests and examples, which see it by its name.
        Ok(FoundCrate::Itself) => Ok(quote! { ::parso_record::__private }),
        Err(e) => Err(syn::Error::new(
            proc_macro2::Span::call_site(),
            format!("parso: cannot resolve the record tier's crate, `parso` or `parso-record` ({e})"),
        )),
    }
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
