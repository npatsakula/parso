//! `parser!`: a lexer and a grammar written as one, for whoever wants a
//! parser and not the two halves of one.
//!
//! ```text
//! parser! {
//!     pub calc {
//!         ws  = [' ' '\n'];
//!         Num = ['0'..='9']+;
//!         start expr;
//!         rule expr {
//!             expr "+" Num = "add",
//!             Num          = "num",
//!         }
//!     }
//! }
//! ```
//!
//! It is `lexer!` and `grammar!` and nothing of its own beyond what they
//! can't do apart, neither seeing the other: a rule writes punctuation
//! and keywords as the text they are, `"+"`, `"true"`, and the token for
//! each, the `terminal` line that ties it to the grammar and the words an
//! error calls it by are made by `parso_dsl::parser::split`. The
//! statements are split by how they begin, `Name = …;` to the lexer and a
//! keyword to the grammar, and each half is then expanded as the macro it
//! belongs to expands it, so every check and every tier is theirs. `ast;`
//! is always on, and with it `parse`.
//!
//! A language is written the same way (docs/languages.md): `mode`s for
//! strings with expressions in them, `ignore` for comments, a keyword as
//! the word it is beside the token for names, and a rule's operators in
//! `left`, `right` and `none` tiers.

use proc_macro2::{Ident, TokenStream as TokenStream2};
use quote::{quote, quote_spanned};

/// The module both halves go in, with the tree and `parse` at its top.
pub(crate) fn wrap(
    vis: &TokenStream2,
    name: &Ident,
    lexer: TokenStream2,
    grammar: TokenStream2,
    whole: bool,
    reader: bool,
    dsl: Option<&str>,
) -> TokenStream2 {
    let dsl = dsl.map(|text| crate::dsl_const("parser", text));
    let module = Ident::new(&name.to_string(), name.span());
    let uses = if whole {
        let reader = reader.then(|| quote_spanned! { name.span() =>
            #[doc(inline)]
            #[allow(unused_imports)]
            pub use self::grammar::Reader;
        });
        quote_spanned! { name.span() =>
            #[doc(inline)]
            #[allow(unused_imports)]
            pub use self::grammar::ast::*;
            #reader
        }
    } else {
        TokenStream2::new()
    };
    quote! {
        #vis mod #module {
            #dsl
            #lexer
            #grammar
            #uses
        }
    }
}
