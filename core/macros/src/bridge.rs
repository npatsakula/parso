//! The lexer↔grammar bridge: how a grammar asks a lexer it cannot see
//! for the kind of each token it names, and what a lexer answers with.

use proc_macro2::{Ident, Span, TokenStream as TokenStream2};
use quote::{format_ident, quote};

/// The key a lexer's `IsToken` knows a token's name by: FNV-1a over
/// the name, 128 bits wide.
fn token_key(name: &str) -> u128 {
    let name = name.strip_prefix("r#").unwrap_or(name);
    name.bytes().fold(0x6c62_272e_07bb_0142_62b8_2175_6295_c58d_u128, |hash, byte| {
        (hash ^ u128::from(byte)).wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b)
    })
}

/// What a lexer answers a grammar with of its tokens: `IsToken<key>`,
/// a token's kind by a key of its name, for anything. A proc macro sees
/// nothing of another's output, so a grammar asks for each token it
/// names, and a name the lexer has none of is an error, in words:
/// "`Number` is no token of the lexer `Vocab`", under the name.
pub(crate) fn token_trait(lexer: &Ident, variants: &[&Ident]) -> TokenStream2 {
    let message = format!("`{{Self}}` is no token of the lexer `{lexer}`");
    let label = format!("no token of `{lexer}`");
    let names: Vec<String> = variants.iter().map(|v| format!("`{}`", v.to_string().trim_start_matches("r#"))).collect();
    let note = match names.as_slice() {
        [] => format!("the lexer `{lexer}` makes no token"),
        [one] => format!("the lexer `{lexer}` makes {one}"),
        [init @ .., last] => format!("the lexer `{lexer}` makes {} and {last}", init.join(", ")),
    };
    let keys = variants.iter().map(|v| proc_macro2::Literal::u128_unsuffixed(token_key(&v.to_string())));
    let kinds = variants.iter().map(|v| format_ident!("K_{}", v));
    quote! {
        /// A token's kind by a key of its name, which a grammar asks for
        /// each token it names.
        #[doc(hidden)]
        #[diagnostic::on_unimplemented(message = #message, label = #label, note = #note)]
        pub trait IsToken<const KEY: u128> {
            const KIND: u8;
        }
        #(impl<T: ?::core::marker::Sized> IsToken<#keys> for T {
            const KIND: u8 = #kinds;
        })*
    }
}

/// The kind of the token `name` the grammar asks its lexer for, by
/// the constant [`token_queries`] makes of it.
pub(crate) fn token_kind(name: &str, span: Span) -> TokenStream2 {
    let name = format_ident!("__TOKEN_{}", name.trim_start_matches("r#"), span = span);
    quote! { #name }
}

/// What a grammar asks the lexer at `path` of each token it names: a
/// constant of its kind, by the lexer's `IsToken`, and so an error under
/// the name where the lexer has no token of it, once a token. The type
/// asked about is a unit struct of the token's name, in a module of the
/// grammar's.
pub(crate) fn token_queries(path: &syn::Path, names: &[(String, Span)]) -> TokenStream2 {
    // Not the first name of the path, which it would hide.
    let first = path.segments.first().map(|segment| segment.ident.to_string());
    let holder = format_ident!("{}", if first.as_deref() == Some("tokens") { "tokens_named" } else { "tokens" });
    let structs = names.iter().map(|(name, span)| {
        let named = match name.strip_prefix("r#") {
            Some(raw) => Ident::new_raw(raw, *span),
            None => Ident::new(name, *span),
        };
        quote::quote_spanned! {*span=> pub struct #named; }
    });
    let consts = names.iter().map(|(name, span)| {
        let key = proc_macro2::Literal::u128_unsuffixed(token_key(name));
        let constant = token_kind(name, *span);
        let named = match name.strip_prefix("r#") {
            Some(raw) => Ident::new_raw(raw, *span),
            None => Ident::new(name, *span),
        };
        // Every token of what is asked under the name, so that the error
        // is there and not at the whole macro.
        let (holder, trait_) = (Ident::new(&holder.to_string(), *span), Ident::new("__IsToken", *span));
        let asked = quote::quote_spanned! {*span=> <#holder::#named as #trait_<#key>>::KIND };
        quote! {
            #[doc(hidden)]
            #[allow(non_upper_case_globals, dead_code)]
            const #constant: u8 = {
                #[allow(unused_imports)]
                use super::*;
                use #path::IsToken as #trait_;
                #asked
            };
        }
    });
    quote! {
        #[doc(hidden)]
        #[allow(non_camel_case_types, dead_code)]
        mod #holder {
            #(#structs)*
        }
        #(#consts)*
    }
}
