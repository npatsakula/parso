//! The procedural macros of parso: `lexer!`, `grammar!`, `parser!`, and
//! `derive(Scan)` and `derive(Print)` for records. Use them through the
//! `parso` facade, whose `parso::guide::language` is their language with
//! examples that run.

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
mod include;
mod ir_arms;
mod lang;
mod lexer;
mod lexer_moded;
mod lr_arms;
mod parser;
mod paths;
mod reader;
mod spans;
mod steps;
mod stub;

mod derive_scan;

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

/// `#[derive(Scan)]`: a record, a line of fields, read by the pattern
/// in `#[scan("{ip} - {user} [{time}] {status}")]` on the type. A field
/// that is text is ended by what follows it; any other type ends itself
/// and is a `Scan`; what would let a record be read two ways is refused
/// where the type is compiled (attribute syntax in `derive_scan.rs`).
#[proc_macro_derive(Scan, attributes(scan))]
pub fn derive_scan(input: TokenStream) -> TokenStream {
    derive_scan::expand_scan(input.into()).into()
}

/// `#[derive(Print)]`: a record written by the pattern `#[derive(Scan)]`
/// reads it by, a space of the pattern as one space.
#[proc_macro_derive(Print, attributes(scan))]
pub fn derive_print(input: TokenStream) -> TokenStream {
    derive_scan::expand_print(input.into()).into()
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
