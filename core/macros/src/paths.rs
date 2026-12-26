//! Where the crates the emitted code names are, each resolved from
//! what the user's crate depends on: the runtime, the record tier,
//! and `parso_dsl` — all by `parso_derive::runtime`, the one
//! resolver, a package first and the `parso` facade after it, each of
//! these saying only what it adds to what that found.

use proc_macro2::TokenStream as TokenStream2;
use quote::quote;

/// Whether the crate being compiled depends on `package`, or on the
/// facade `parso` that stands for it — the two ways `runtime`
/// resolves a crate — and, where it has neither, how each search said
/// so, for the words of a refusal: a crate with `parso-macros`
/// itself, and not through `parso`, has nothing of the three to name.
fn neither(package: &str) -> Option<String> {
    use proc_macro_crate::{FoundCrate, crate_name};
    let (of_package, of_facade) = (crate_name(package), crate_name("parso"));
    let found = |found: &Result<FoundCrate, proc_macro_crate::Error>| {
        matches!(found, Ok(FoundCrate::Name(_) | FoundCrate::Itself))
    };
    (!found(&of_package) && !found(&of_facade))
        .then(|| format!("(parso: {of_facade:?}, {package}: {of_package:?})"))
}

/// Where the runtime's modules are for emitted code: the facade's
/// hidden `__private` (the user may have renamed the `parso`
/// dependency), or `parso-core` itself where the crate depends on that
/// alone, as the workspace's own crates do.
pub(crate) fn resolve_runtime() -> Result<TokenStream2, syn::Error> {
    // The package first, then the facade: `runtime`, the one resolver.
    // The runtime's modules live in `__private` whichever was found.
    let krate = parso_derive::runtime("parso-core", "");
    match neither("parso-core") {
        Some(neither) => Err(syn::Error::new(
            proc_macro2::Span::call_site(),
            format!("parso: cannot resolve the runtime crate {neither}"),
        )),
        None => Ok(quote! { #krate::__private }),
    }
}

/// Where the record tier is for what `derive(Scan)` and `derive(Print)`
/// emit: `record` of the facade where the user names that, the crate
/// itself in our own workspace.
pub(crate) fn resolve_record() -> Result<TokenStream2, syn::Error> {
    // The crate, and its `__private` within: as the runtime's.
    let krate = parso_derive::runtime("parso-record", "record");
    match neither("parso-record") {
        Some(neither) => Err(syn::Error::new(
            proc_macro2::Span::call_site(),
            format!(
                "parso: cannot resolve the record tier's crate, `parso` or `parso-record` {neither}"
            ),
        )),
        None => Ok(quote! { #krate::__private }),
    }
}

/// Where `parso_dsl` is for emitted code: the facade's `dsl`, or the
/// crate itself where it is a dependency. `None` for a crate that has
/// neither, which then has no `handle()`.
pub(crate) fn resolve_dsl() -> Option<TokenStream2> {
    (neither("parso-dsl").is_none()).then(|| parso_derive::runtime("parso-dsl", "dsl"))
}

/// Where `Lang` is, for what `lang;` emits: the format runtime's own
/// crate — `parso-format` where the crate depends on it, the facade's
/// `format` where it depends on `parso` alone.
pub(crate) fn resolve_format() -> Result<TokenStream2, syn::Error> {
    let krate = parso_derive::runtime("parso-format", "format");
    match neither("parso-format") {
        Some(neither) => Err(syn::Error::new(
            proc_macro2::Span::call_site(),
            format!("parso: `lang;` says a `Lang` of the format runtime, and this crate depends on neither `parso` nor `parso-format` {neither}"),
        )),
        None => Ok(quote! { #krate::lang }),
    }
}

/// Where `parser!` is for the include lane's fetch round: the callback
/// a `description!` is invoked with, which the export feeds the
/// description it fetched back into. `parso-macros` where the crate
/// being compiled depends on it, the `parso` facade where it has that
/// — either way the macro at a path the invocation can name, as
/// `runtime` finds a crate.
pub(crate) fn resolve_parser() -> TokenStream2 {
    parso_derive::runtime("parso-macros", "")
}
