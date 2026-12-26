//! `lang;`: the language a description reads, emitted as the tables a
//! `pub const LANG` holds — three constants the tables' rows, and the
//! `Lang` of the format runtime's crate over them.

use proc_macro2::TokenStream as TokenStream2;
use quote::quote;

use crate::paths::resolve_format;
use crate::Refused;
use parso_dsl::lang::Lang;

/// The tables and the `pub const LANG` that `lang;` asks of a
/// description: the constants the rows of [`Lang`]'s tables are, and
/// the `Lang` of the format runtime's crate, `#krate::lang::Lang`,
/// holding them. `what` says what the description is, for the const's
/// doc.
///
/// The rows are constants, not statics: a `Lang` is read in const
/// evaluation — a leaf told apart by what it reads is checked there —
/// and a constant cannot refer to a static.
pub(crate) fn items(lang: &Lang, what: &str) -> Result<TokenStream2, Refused> {
    let krate = resolve_format()?;
    let tables = &lang.tables;
    let (classes, trans, width, accept, exact) = (&tables.classes, &tables.trans, tables.width, &tables.accept, lang.exact);
    let (n_trans, n_accept) = (trans.len(), accept.len());
    let doc = format!(
        " The language this {what} reads, as a constant: a superset of every text it \
         accepts — exactly them where `exact` is true, a regular approximation where it \
         is not — for a check that runs in const evaluation, a leaf told apart by what it \
         reads (`parso_format::lang`)."
    );
    Ok(quote! {
        #[doc(hidden)]
        #[allow(non_upper_case_globals)]
        const __PARSO_LANG_CLASSES: [u8; 256] = [#(#classes),*];

        #[doc(hidden)]
        #[allow(non_upper_case_globals)]
        const __PARSO_LANG_TRANS: [u16; #n_trans] = [#(#trans),*];

        #[doc(hidden)]
        #[allow(non_upper_case_globals)]
        const __PARSO_LANG_ACCEPT: [bool; #n_accept] = [#(#accept),*];

        #[doc = #doc]
        pub const LANG: #krate::Lang = #krate::Lang {
            classes: &__PARSO_LANG_CLASSES,
            trans: &__PARSO_LANG_TRANS,
            width: #width,
            accept: &__PARSO_LANG_ACCEPT,
            exact: #exact,
        };
    })
}
