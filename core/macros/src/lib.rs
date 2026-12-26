//! The procedural macros of parso: `lexer!`, `grammar!` and `parser!`. Use
//! them through the `parso` facade, whose `parso::guide::language` is their
//! language with examples that run. (`derive(Scan)` and `derive(Print)`
//! for records are `parso-record-derive`'s.)

#![forbid(unsafe_code)]

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;

mod abi;
mod ast;
mod bridge;
mod bytes;
mod descent;
mod dump;
mod file;
mod grammar;
mod handle;
mod head;
mod hover;
mod include;
mod ir_arms;
mod lang;
mod lexer;
mod lexer_moded;
mod lr_arms;
mod parser;
mod paths;
mod reader;
mod semantics;
mod spans;
mod steps;
mod stub;
mod walk_kinds;

#[cfg(test)]
mod tests;

/// What an expansion was refused for, and what stays of it: the errors
/// as the entry emits them, each where what was refused stands, and
/// the same with the errors taken out — the names a refused half
/// keeps (see `stub`), which `file` says over a description's own
/// text instead.
///
/// An expansion says a refusal by returning this and not its module:
/// no looking into what was emitted for one (`compile_error!`), which
/// is what `is_only_error` did — the refusal is the value.
#[derive(Debug)]
pub(crate) struct Refused {
    /// The refusal as the entry emits it: the errors where they go,
    /// beside what stays of the names.
    pub(crate) out: TokenStream2,
    /// `out` with the errors taken out: the names alone.
    pub(crate) stayed: TokenStream2,
}

impl From<syn::Error> for Refused {
    fn from(e: syn::Error) -> Refused {
        Refused {
            out: e.to_compile_error(),
            stayed: TokenStream2::new(),
        }
    }
}

/// What a core `bake` wrote, as tokens: the value expression a macro
/// interpolates of a value it already built and checked. The one place
/// the baked text is read back — `Re::bake`, `Then::bake` — where the
/// printers of those values stood before, one per shape.
pub(crate) fn baked(text: &str) -> TokenStream2 {
    text.parse().expect("a bake writes an expression")
}

#[proc_macro]
pub fn lexer(input: TokenStream) -> TokenStream {
    lexer::lexer_tokens(input.into()).into()
}

#[proc_macro]
pub fn grammar(input: TokenStream) -> TokenStream {
    grammar::grammar_tokens(input.into()).into()
}

#[proc_macro]
pub fn parser(input: TokenStream) -> TokenStream {
    parser::parser_tokens(input.into()).into()
}
