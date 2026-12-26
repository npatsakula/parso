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
//! A language is written the same way (docs/dsl.md): `mode`s for
//! strings with expressions in them, `ignore` for comments, a keyword as
//! the word it is beside the token for names, and a rule's operators in
//! `left`, `right` and `none` tiers.

use proc_macro2::{Ident, Span, TokenStream as TokenStream2};
use quote::{quote, quote_spanned};

use crate::bytes;
use crate::file;
use crate::grammar::{expand_grammar, GrammarInput};
use crate::handle;
use crate::head::head;
use crate::lexer::{expand_lexer, LexerSource};
use crate::paths::resolve_runtime;
use crate::spans::Spans;
use crate::stub;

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
    let dsl = dsl.map(|text| crate::lexer::dsl_const("parser", text));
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
/// `parser!` on tokens, which a test can make: the description read
/// and split by `parso-dsl`, and each half expanded as its own macro
/// expands it. Where anything is refused, the refusal, and beside it the
/// names a refused half has (see `stub`).
pub(crate) fn parser_tokens(input: TokenStream2) -> TokenStream2 {
    use parso_dsl::parser::{Split, Tokens};
    if let Some(out) = file::expand(&input, file::Kind::Parser, parser_tokens) {
        return out;
    }
    let head = head(input.clone());
    let bytes = bytes::is_byte_lexer(&input);
    let mut spans = Spans::default();
    let read = spans.read(input, |trees, end| parso_dsl::text::parser_in(trees, end, &|_| None)).and_then(|written| {
        let split = parso_dsl::parser::split(&written).map_err(|e| spans.error(&e))?;
        Ok((written, split))
    });
    let (written, Split { tokens, grammar: split, spelling }) = match read {
        Ok(read) => read,
        Err(e) => {
            // Nothing read: the names are what the tokens say.
            let mut out = e.to_compile_error();
            if let Some((vis, name, body)) = head {
                let lexer = stub::lexer(quote! { pub Token { #body } }, resolve_runtime().ok());
                let grammar = stub::grammar(quote! { grammar { #body } });
                out.extend(wrap(&vis, &name, lexer, grammar, false, false, None));
            }
            return out;
        }
    };
    let (vis, name, _) = head.expect("a parser read has a name and a body");
    let dsl = parso_dsl::print::parser(&written);

    // The grammar: what `split` made of it, said again for the emission.
    let here = Span::call_site();
    let mut grammar = GrammarInput::of(split, spans.clone());
    grammar.ast = Some(here);
    grammar.by_parser = true;
    grammar.reader = grammar.reader.map(|_| here);
    grammar.spelling = spelling;
    let known: Vec<String> = match &tokens {
        Tokens::Text(lexer) => {
            let made = parso_dsl::lexer::Comment::tokens(&lexer.comments).into_iter().map(|(name, _)| name);
            lexer.tokens.iter().chain(lexer.modes.iter().flat_map(|mode| &mode.tokens)).map(|token| token.name.clone()).chain(made).collect()
        }
        Tokens::Bytes(lexer) => lexer.tokens.iter().map(|token| token.name.clone()).chain(lexer.end.iter().map(|end| end.name.clone())).collect(),
    };
    grammar.known = Some(known.clone());
    let reader = grammar.reader.is_some();
    let (nodes, prods) = stub::grammar_names(&grammar.model);

    let token_enum = Ident::new("Token", name.span());
    let mut lexer = match tokens {
        Tokens::Text(model) => {
            let source = LexerSource { overrides: None, vis: syn::parse_quote!(pub), name: token_enum.clone(), model, spans };
            source.input().map_or_else(|e| e.to_compile_error(), expand_lexer)
        }
        Tokens::Bytes(model) => {
            let source = bytes::ByteSource { vis: syn::parse_quote!(pub), name: token_enum.clone(), model, spans };
            match (source.input(), resolve_runtime()) {
                (Ok(parsed), Ok(runtime)) => bytes::expand(parsed, &runtime),
                (Err(e), _) | (_, Err(e)) => e.to_compile_error(),
            }
        }
    };
    let dsl_path = crate::paths::resolve_dsl();
    let (mut grammar, tables) = handle::keeping(dsl_path.is_some(), || expand_grammar(grammar));
    let (lexer_refused, grammar_refused) = (stub::is_only_error(&lexer), stub::is_only_error(&grammar));
    if lexer_refused || grammar_refused {
        // A half refused keeps its names, and the other, whole, would
        // stand on what is refused: it is its names too.
        let names: Vec<Ident> = known.iter().map(|name| Ident::new(name, here)).collect();
        let token_names = || stub::lexer_module(&quote! { pub }, &token_enum, &names, resolve_runtime().ok());
        let grammar_names = || stub::grammar_module(&Ident::new("grammar", here), &nodes, &prods);
        match lexer_refused {
            true => lexer.extend(token_names()),
            false if grammar_refused => {}
            false => lexer = token_names(),
        }
        match grammar_refused {
            true => grammar.extend(grammar_names()),
            false => grammar = grammar_names(),
        }
        return wrap(&vis, &name, lexer, grammar, false, false, None);
    }
    // `handle()`, where the crate sees `parso::dsl` and the grammar has
    // its tables: a lexer of text by its `IR`, which one has where a
    // handle can be had of it at all.
    let ir = !bytes && handle::has_ir(&lexer);
    let handle = match (dsl_path, tables) {
        (Some(path), Some(tables)) if bytes || ir => handle::emit(&path, &tables, ir),
        _ => TokenStream2::new(),
    };
    wrap(&vis, &name, lexer, quote! { #grammar #handle }, true, reader, Some(&dsl))
}
