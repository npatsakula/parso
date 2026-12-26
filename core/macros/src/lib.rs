//! The procedural macros of parso: `lexer!`, `grammar!`, `parser!`, and
//! `derive(Scan)` and `derive(Print)` for records. Use them through the
//! `parso` facade, whose `parso::guide::language` is their language with
//! examples that run.

use proc_macro::TokenStream;

mod ast;
mod bridge;
mod bytes;
mod descent;
mod dump;
mod file;
mod grammar;
mod handle;
mod head;
mod ir_arms;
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
