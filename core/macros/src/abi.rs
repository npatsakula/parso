//! The kind ABI a lexer's expansion emits, and the one place it is
//! made: the tokens' names, which a grammar's vocabulary is held to,
//! and the items that spell them — `K_*` by name, the count, what the
//! lexer reads, and `kind_index` back. Every lexer has them however
//! else its expansion differs, and a refused one keeps the names with
//! the ABI's held-to side left out (see `stub`).

use proc_macro2::{Ident, TokenStream as TokenStream2};
use quote::{format_ident, quote};

/// The kind ABI a lexer's expansion emitted: the tokens' names, which
/// a grammar's vocabulary is held to — `K_*` by name (see `bridge`) —
/// and the items that spell them, each module putting them where it
/// puts the rest of its own.
pub(crate) struct KindAbi {
    /// The tokens' names, in declaration order.
    pub(crate) names: Vec<String>,
    /// `K_X`, one a token: `X as u8`, sourced from the enum.
    pub(crate) consts: TokenStream2,
    /// The kind count, `K_*` spanning `0 .. KIND_COUNT`.
    pub(crate) count: TokenStream2,
    /// What the lexer reads, `str` or `[u8]`.
    pub(crate) text: TokenStream2,
    /// `impl Name { kind_index }`, a variant's kind back.
    pub(crate) index: TokenStream2,
}

impl KindAbi {
    /// The ABI of a lexer whose expansion is not to be had: its names
    /// alone, none of the items — what a `parser!`'s split says of a
    /// lexer half that was refused, which the grammar's vocabulary is
    /// held to all the same (see `parser`).
    pub(crate) fn named(names: Vec<String>) -> KindAbi {
        KindAbi {
            names,
            consts: TokenStream2::new(),
            count: TokenStream2::new(),
            text: TokenStream2::new(),
            index: TokenStream2::new(),
        }
    }
}

/// The kind ABI of a lexer named `name` with the tokens `variants`:
/// the `K_*` constants, the count, what the lexer reads, and
/// `kind_index` — the items every lexer emits however else its
/// expansion differs.
///
/// `text` says the lexer reads text (`str`) and not bytes (`[u8]`):
/// a byte lexer's module already allows the constants' case, a text
/// lexer's does not, so each of its constants carries its own. `index`
/// says whether the ABI's held-to side is emitted at all — a refused
/// lexer's stub is names alone, for an editor to complete from, and
/// holds nothing to the kinds.
///
/// The named kind ABI is the enum's own discriminants, spelled —
/// `K_X` IS `X as u8`, sourced from the enum (declaration order),
/// never an agreeing literal. Patterns cannot contain casts, so const
/// paths are how raw kinds match names; every other use takes the
/// enum directly.
pub(crate) fn kind_abi(name: &Ident, variants: &[&Ident], text: bool, index: bool) -> KindAbi {
    let allowed = if text {
        quote! { #[allow(dead_code, non_upper_case_globals)] }
    } else {
        quote! { #[allow(dead_code)] }
    };
    let consts = variants
        .iter()
        .map(|v| {
            let k = format_ident!("K_{}", v);
            quote! {
                #[doc(hidden)]
                #allowed
                pub const #k: u8 = #name::#v as u8;
            }
        })
        .collect();
    let count = index.then(|| {
        let kind_count = variants.len();
        quote! {
            /// The kind count (declaration order — `K_*` spans
            /// `0 .. KIND_COUNT`).
            #[doc(hidden)]
            #[allow(dead_code)]
            pub const KIND_COUNT: usize = #kind_count;
        }
    });
    let text = if text {
        quote! { str }
    } else {
        quote! { [u8] }
    };
    let text = quote! {
        /// What this lexer reads.
        #[allow(dead_code)]
        pub type Text = #text;
    };
    let index = index.then(|| {
        quote! {
            impl #name {
                /// The variant's kind index (declaration order — the
                /// ABI the `K_*` constants spell).
                #[allow(dead_code)]
                pub const fn kind_index(self) -> u8 {
                    self as u8
                }
            }
        }
    });
    KindAbi {
        names: variants.iter().map(|v| v.to_string()).collect(),
        consts,
        count: count.unwrap_or_default(),
        text,
        index: index.unwrap_or_default(),
    }
}
